//! Doctor's questions to PostgreSQL. Each reads catalogs and statistics only,
//! on a connection of its own that is read only and gives up quickly, so a
//! check never touches the user's tables and never holds anyone up.
//!
//! Sizes come from the catalog (`relpages`), as of the last vacuum or analyze.
//! Asking the files would take a lock on each table. The one exception is an
//! index left half built, whose size the catalog never learned: its file is
//! asked, which waits only for someone who is dropping or rebuilding it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::time::{sleep, timeout};
use tokio_postgres::types::FromSql;
use tokio_postgres::{Client, Row};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::doctor::Progress;
use crate::history::now_ms;
use crate::sql::{SqlError, Trouble};
use crate::sql_doctor::{
    BIG_CHILD, DEAD_ROWS, DEAD_SHARE, ENDING, Facts, IDLE_SLOT, IndexRow, LISTED, Name, Problem, SLOW_CALLS, SLOW_MS, SLOWEST, SequenceColumn, SessionRow, SlowQuery, SqlCheckup, SqlFinding, ended, index_findings, or_missing,
    server_findings, session_findings, worth,
};

type Result<T> = std::result::Result<T, Problem>;

/// The server stops a check after 15 seconds. This is for one that doesn't listen.
const PATIENCE: Duration = Duration::from_secs(20);
const SETTINGS: &str = "set default_transaction_read_only = on; set statement_timeout = '15s'; set lock_timeout = '2s'";
/// Schemas that are the user's own. `n` is their pg_namespace.
const OWN: &str = "n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\\_%'";
const BLOCK: &str = "current_setting('block_size')::int8";
/// More than anyone could read, and enough to find the big ones.
const MOST_INDEXES: usize = 20_000;
const CHECKS: u64 = 9;

struct Checker<'a> {
    client: Client,
    tls: MakeRustlsConnect,
    stop: &'a AtomicBool,
}

fn get<'a, T: FromSql<'a>>(row: &'a Row, column: usize) -> Result<T> {
    row.try_get(column).map_err(|e| Problem::Failed(e.to_string()))
}

fn name(row: &Row, schema: usize) -> Result<Name> {
    Ok(Name { schema: get(row, schema)?, name: get(row, schema + 1)? })
}

pub(crate) async fn check_up(address: &str, stop: &AtomicBool, mut on_progress: impl FnMut(Progress) + Send) -> std::result::Result<Option<SqlCheckup>, SqlError> {
    let (client, task, tls) = crate::postgres::alone(address).await?;
    let c = Checker { client, tls, stop };
    let r = match c.client.batch_execute(SETTINGS).await {
        Ok(()) => c.all(&mut on_progress).await,
        Err(e) => Err(Problem::Lost(e.into())),
    };
    task.abort();
    ended(r)
}

impl Checker<'_> {
    async fn ask(&self, sql: &str) -> Result<Vec<Row>> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(Problem::Stopped);
        }
        let work = self.client.query(sql, &[]);
        tokio::pin!(work);
        let started = Instant::now();
        loop {
            tokio::select! {
                r = &mut work => return r.map_err(|e| self.problem(e)),
                () = sleep(Duration::from_millis(100)) => {}
            }
            let stopped = self.stop.load(Ordering::Relaxed);
            if stopped || started.elapsed() > PATIENCE {
                let _ = timeout(Duration::from_secs(2), self.client.cancel_token().cancel_query(self.tls.clone())).await;
                // Only once it has ended can the next check use the connection.
                return match timeout(Duration::from_secs(5), &mut work).await {
                    _ if stopped => Err(Problem::Stopped),
                    Ok(_) => Err(Problem::Slow),
                    Err(_) => Err(Problem::Lost(SqlError::new(Trouble::Failed, "The server stopped answering."))),
                };
            }
        }
    }

    fn problem(&self, e: tokio_postgres::Error) -> Problem {
        let code = e.code().map(|c| c.code().to_owned());
        match code.as_deref() {
            _ if self.client.is_closed() => Problem::Lost(e.into()),
            Some("42501") => Problem::Denied,
            // Stopped by the server's time limit, or by its limit on waiting for a lock.
            Some("57014" | "55P03") => Problem::Slow,
            Some(_) => Problem::Failed(e.as_db_error().map_or_else(|| e.to_string(), |d| d.message().to_owned())),
            None => Problem::Lost(e.into()),
        }
    }

    /// Every check in turn. One without an answer leaves a line in `missing`.
    async fn all(&self, on_progress: &mut (impl FnMut(Progress) + Send)) -> Result<SqlCheckup> {
        let mut done = 0;
        let mut step = || {
            done += 1;
            on_progress(Progress { done, total: CHECKS, changed: 0 });
        };
        let mut missing = Vec::new();
        // Nothing else makes sense without these.
        let facts = self.facts().await?;
        step();
        let mut findings = server_findings(&facts);
        if !facts.sees_all {
            missing.push("This user sees only its own sessions and statements, so long transactions, waits and slow queries of others are missing. A user in the pg_read_all_stats role sees them all.".into());
        }

        // Danger first, then what there is to win, then advice about the setup.
        findings.extend(or_missing(self.sequences().await, "the sequences", "sequences that run out", &mut missing)?);
        step();
        findings.extend(or_missing(self.slots().await, "the replication slots", "slots that hold back the log", &mut missing)?);
        step();
        findings.extend(session_findings(&or_missing(self.sessions().await, "the sessions", "long transactions and waits", &mut missing)?));
        step();
        let indexes = or_missing(self.indexes().await, "the indexes", "unused, duplicate and broken indexes", &mut missing)?;
        if let Some(rows) = indexes {
            let (found, unknown) = index_findings(&rows, &facts, now_ms());
            findings.extend(found);
            missing.extend(unknown);
        }
        step();
        findings.extend(or_missing(self.links().await, "the foreign keys", "foreign keys without an index", &mut missing)?);
        step();
        findings.extend(or_missing(self.dead_rows(&facts).await, "the table statistics", "tables full of dead rows", &mut missing)?);
        step();
        match self.slow(&facts).await {
            Ok(None) => missing.push("pg_stat_statements isn’t set up in this database, so slow queries are missing.".into()),
            r => {
                let queries = or_missing(r.map(Option::unwrap_or_default), "pg_stat_statements", "slow queries", &mut missing)?;
                if !queries.is_empty() {
                    findings.push(SqlFinding::Slow { queries });
                }
            }
        }
        step();
        let unvacuumed = or_missing(self.unvacuumed().await, "the table settings", "tables that are never vacuumed", &mut missing)?;
        if !facts.autovacuum || !unvacuumed.is_empty() {
            findings.push(SqlFinding::AutovacuumOff { everywhere: !facts.autovacuum, tables: unvacuumed });
        }
        step();
        Ok(SqlCheckup { at: now_ms(), server: "PostgreSQL", version: facts.version, bytes: facts.bytes, findings, missing })
    }

    async fn facts(&self) -> Result<Facts> {
        // Another user's sessions show their kind only to those who may see them.
        let sql = "select split_part(current_setting('server_version'), ' ', 1), pg_database_size(current_database()), pg_is_in_recovery(), d.datname::text, age(d.datfrozenxid)::int8, \
            (select count(*) from pg_stat_activity where backend_type = 'client backend' or backend_type is null and usesysid is not null)::int4, \
            current_setting('max_connections')::int4 - current_setting('superuser_reserved_connections')::int4, \
            (select extract(epoch from stats_reset)::float8 from pg_stat_database where datname = current_database()), \
            current_setting('autovacuum') = 'on' and current_setting('track_counts') = 'on', pg_has_role(current_user, 'pg_read_all_stats', 'member') \
            from pg_database d order by age(d.datfrozenxid) desc limit 1";
        let rows = self.ask(sql).await?;
        let r = rows.first().ok_or_else(|| Problem::Failed("The server lists no databases.".into()))?;
        let since: Option<f64> = match get(r, 7)? {
            Some(reset) => Some(reset),
            None => self.born().await?,
        };
        Ok(Facts {
            version: get(r, 0)?,
            bytes: get::<i64>(r, 1)?.max(0) as u64,
            replica: get(r, 2)?,
            oldest: get(r, 3)?,
            xids: get::<i64>(r, 4)?.max(0) as u64,
            connections: get::<i32>(r, 5)?.max(0) as u32,
            max_connections: get::<i32>(r, 6)?.max(0) as u32,
            since: since.map(|s| (s * 1000.0) as i64),
            autovacuum: get(r, 8)?,
            sees_all: get(r, 9)?,
        })
    }

    /// When this database was made, which is when its statistics began if nobody
    /// reset them. Only some users may ask, so no answer is fine.
    async fn born(&self) -> Result<Option<f64>> {
        match self.ask("select extract(epoch from (pg_stat_file(regexp_replace(pg_relation_filepath('pg_class'), '[^/]+$', 'PG_VERSION'))).modification)::float8").await {
            Ok(rows) => rows.first().map(|r| get(r, 0)).transpose(),
            Err(e @ (Problem::Stopped | Problem::Lost(_))) => Err(e),
            Err(_) => Ok(None),
        }
    }

    async fn sequences(&self) -> Result<Vec<SqlFinding>> {
        // A column can end before its sequence does: `serial` counts in bigint
        // for an integer column.
        let sql = format!(
            "select * from (select s.schemaname::text, s.sequencename::text, s.last_value, least(s.max_value, case a.atttypid when 21 then 32767 when 23 then 2147483647 else 9223372036854775807 end) as most, \
            tn.nspname::text, t.relname::text, a.attname::text, format_type(a.atttypid, null) \
            from pg_sequences s join pg_namespace n on n.nspname = s.schemaname join pg_class c on c.relnamespace = n.oid and c.relname = s.sequencename and c.relkind = 'S' \
            left join pg_depend d on d.classid = 'pg_class'::regclass and d.objid = c.oid and d.objsubid = 0 and d.refclassid = 'pg_class'::regclass and d.refobjsubid > 0 and d.deptype in ('a', 'i') \
            left join pg_class t on t.oid = d.refobjid left join pg_namespace tn on tn.oid = t.relnamespace left join pg_attribute a on a.attrelid = d.refobjid and a.attnum = d.refobjsubid \
            where s.last_value > 0 and s.increment_by > 0 and not s.cycle) x where last_value::float8 >= {ENDING} * most::float8 order by last_value::float8 / most::float8 desc limit {LISTED}"
        );
        self.ask(&sql)
            .await?
            .iter()
            .map(|r| {
                let column = match get::<Option<String>>(r, 6)? {
                    Some(column) => Some(SequenceColumn { table: name(r, 4)?, column, kind: get(r, 7)? }),
                    None => None,
                };
                Ok(SqlFinding::SequenceEnding { sequence: name(r, 0)?, column, last: get(r, 2)?, limit: get(r, 3)? })
            })
            .collect()
    }

    async fn slots(&self) -> Result<Vec<SqlFinding>> {
        let sql = "select slot_name::text, pg_wal_lsn_diff(case when pg_is_in_recovery() then pg_last_wal_replay_lsn() else pg_current_wal_lsn() end, restart_lsn)::float8 \
            from pg_replication_slots where not active and restart_lsn is not null order by 2 desc";
        let mut out = Vec::new();
        for r in self.ask(sql).await?.iter().take(LISTED) {
            let bytes = get::<f64>(r, 1)?.max(0.0) as u64;
            if bytes >= IDLE_SLOT {
                out.push(SqlFinding::IdleSlot { slot: get(r, 0)?, bytes });
            }
        }
        Ok(out)
    }

    async fn sessions(&self) -> Result<Vec<SessionRow>> {
        // Asking who blocks a session isn't free, so only for those that wait.
        let sql = "select pid, coalesce(usename::text, ''), coalesce(application_name, ''), coalesce(state, ''), extract(epoch from now() - xact_start)::float8, extract(epoch from now() - query_start)::float8, \
            coalesce(wait_event_type = 'Lock', false), case when wait_event_type = 'Lock' then pg_blocking_pids(pid) else '{}'::int4[] end, left(coalesce(query, ''), 300) \
            from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid() and usesysid is not null limit 5000";
        self.ask(sql)
            .await?
            .iter()
            .map(|r| Ok(SessionRow { pid: get(r, 0)?, user: get(r, 1)?, app: get(r, 2)?, state: get(r, 3)?, in_transaction: get(r, 4)?, running: get(r, 5)?, waits: get(r, 6)?, blockers: get(r, 7)?, query: get(r, 8)? }))
            .collect()
    }

    async fn indexes(&self) -> Result<Option<Vec<IndexRow>>> {
        // An index that is being built right now isn't a broken one. A part of a
        // partitioned index can't be dropped by itself, so those are left out.
        let sql = format!(
            "select n.nspname::text, t.relname::text, c.relname::text, case when i.indisvalid then c.relpages::int8 * {BLOCK} else pg_relation_size(c.oid) end, coalesce(s.idx_scan, 0)::int8, i.indisvalid, i.indisunique, \
            exists (select 1 from pg_constraint k where k.conindid = i.indexrelid), \
            concat_ws(' ', i.indrelid, c.relam, i.indnkeyatts, i.indkey::text, i.indclass::text, i.indoption::text, i.indcollation::text, pg_get_expr(i.indexprs, i.indrelid), '|', pg_get_expr(i.indpred, i.indrelid)), \
            pg_get_indexdef(i.indexrelid) \
            from pg_index i join pg_class c on c.oid = i.indexrelid join pg_class t on t.oid = i.indrelid join pg_namespace n on n.oid = t.relnamespace left join pg_stat_user_indexes s on s.indexrelid = i.indexrelid \
            where c.relkind = 'i' and not c.relispartition and t.relkind in ('r', 'm') and i.indislive and {OWN} \
            and (i.indisvalid or not exists (select 1 from pg_stat_progress_create_index p where p.index_relid = i.indexrelid)) \
            order by i.indisvalid, c.relpages desc limit {MOST_INDEXES}"
        );
        let rows = self.ask(&sql).await?;
        let rows: Result<Vec<_>> = rows
            .iter()
            .map(|r| Ok(IndexRow { table: name(r, 0)?, index: get(r, 2)?, bytes: get::<i64>(r, 3)?.max(0) as u64, scans: get(r, 4)?, valid: get(r, 5)?, unique: get(r, 6)?, backs: get(r, 7)?, shape: get(r, 8)?, definition: get(r, 9)? }))
            .collect();
        rows.map(Some)
    }

    async fn links(&self) -> Result<Vec<SqlFinding>> {
        // The same test as the list of tables uses. Partitions repeat their parent's foreign keys.
        let sql = format!(
            "select n.nspname::text, c.relname::text, fn.nspname::text, f.relname::text, c.reltuples::float8, \
            array(select a.attname::text from unnest(k.conkey) with ordinality x(num, place) join pg_attribute a on a.attrelid = k.conrelid and a.attnum = x.num order by x.place) \
            from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_namespace n on n.oid = c.relnamespace join pg_class f on f.oid = k.confrelid join pg_namespace fn on fn.oid = f.relnamespace \
            where k.contype = 'f' and k.conparentid = 0 and c.reltuples >= {BIG_CHILD} and {OWN} \
            and not exists (select 1 from pg_index i where i.indrelid = k.conrelid and i.indisvalid and i.indpred is null and (i.indkey::int2[])[0:cardinality(k.conkey) - 1] @> k.conkey) \
            order by c.reltuples desc limit {LISTED}"
        );
        self.ask(&sql).await?.iter().map(|r| Ok(SqlFinding::UnindexedLink { table: name(r, 0)?, to: name(r, 2)?, rows: get(r, 4)?, columns: get(r, 5)? })).collect()
    }

    async fn dead_rows(&self, facts: &Facts) -> Result<Vec<SqlFinding>> {
        let sql = format!(
            "select s.schemaname::text, s.relname::text, s.n_live_tup::float8, s.n_dead_tup::float8, c.relpages::int8 * {BLOCK}, extract(epoch from greatest(s.last_vacuum, s.last_autovacuum))::float8 \
            from pg_stat_user_tables s join pg_class c on c.oid = s.relid \
            where s.n_dead_tup >= {DEAD_ROWS} and s.n_dead_tup >= {DEAD_SHARE} * (s.n_live_tup + s.n_dead_tup) and c.relpages::int8 * {BLOCK} >= {} order by s.n_dead_tup desc limit {LISTED}",
            worth(facts.bytes)
        );
        self.ask(&sql)
            .await?
            .iter()
            .map(|r| Ok(SqlFinding::DeadRows { table: name(r, 0)?, live: get(r, 2)?, dead: get(r, 3)?, bytes: get::<i64>(r, 4)?.max(0) as u64, vacuumed: get::<Option<f64>>(r, 5)?.map(|s| (s * 1000.0) as i64) }))
            .collect()
    }

    /// None when the extension isn't there.
    async fn slow(&self, facts: &Facts) -> Result<Option<Vec<SlowQuery>>> {
        let found = self.ask("select quote_ident(n.nspname) from pg_extension e join pg_namespace n on n.oid = e.extnamespace where e.extname = 'pg_stat_statements'").await?;
        let Some(schema) = found.first().map(|r| get::<String>(r, 0)).transpose()? else { return Ok(None) };
        // The columns were renamed in PostgreSQL 13.
        let (total, mean) = if facts.version.split('.').next().and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v < 13) { ("total_time", "mean_time") } else { ("total_exec_time", "mean_exec_time") };
        let sql = format!(
            "select query, calls, total, mean, share from (select left(query, 2000) as query, calls::float8 as calls, {total}::float8 as total, {mean}::float8 as mean, \
            coalesce({total} / nullif(sum({total}) over (), 0), 0)::float8 as share \
            from {schema}.pg_stat_statements where dbid = (select oid from pg_database where datname = current_database())) x \
            where mean >= {SLOW_MS} and calls >= {SLOW_CALLS} and query <> '<insufficient privilege>' order by total desc limit {SLOWEST}"
        );
        let rows = self.ask(&sql).await?;
        let queries: Result<Vec<_>> = rows.iter().map(|r| Ok(SlowQuery { query: get(r, 0)?, calls: get(r, 1)?, total_ms: get(r, 2)?, mean_ms: get(r, 3)?, share: get(r, 4)? })).collect();
        queries.map(Some)
    }

    /// Tables someone took out of autovacuum's hands.
    async fn unvacuumed(&self) -> Result<Vec<Name>> {
        let sql = format!(
            "select n.nspname::text, c.relname::text from pg_class c join pg_namespace n on n.oid = c.relnamespace \
            where c.relkind in ('r', 'm') and {OWN} and exists (select 1 from unnest(c.reloptions) o where o ~* '^autovacuum_enabled=(false|off|no|f|0)$') order by c.relpages desc limit 20"
        );
        self.ask(&sql).await?.iter().map(|r| name(r, 0)).collect()
    }
}
