//! Doctor's questions to SQL Server. Each reads catalog and management views
//! only, on a connection of its own that reads uncommitted data and gives up
//! quickly, so a check never touches the user's tables and never holds anyone up.
//!
//! The driver hands values over as text, so every number is cast to a whole
//! one on the server and read back here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::sleep;

use crate::doctor::Progress;
use crate::history::now_ms;
use crate::sql::{Row, SqlError};
use crate::sql_doctor::{
    BIG_CHILD, ENDING, Facts, IndexRow, LISTED, Name, Problem, SLOW_CALLS, SLOW_MS, SLOWEST, SUGGESTED_IMPACT, SUGGESTED_USES, SessionRow, SlowQuery, SqlCheckup, SqlFinding, UntrustedLink, ended, index_findings, log_backup_finding,
    log_finding, or_missing, session_findings,
};
use crate::sqlserver::{Alone, Refusal};

type Result<T> = std::result::Result<T, Problem>;

/// The server stops a check after this many seconds.
const PATIENCE: u32 = 15;
const MOST_INDEXES: usize = 20_000;
const CHECKS: u64 = 10;
/// Between column names in one value. No name holds it.
const BETWEEN: char = '\u{1f}';
/// Whether an index starts with a foreign key's columns: the test the list of
/// tables uses. `f` is the key in sys.foreign_keys.
const INDEXED: &str = "exists (select 1 from sys.indexes i where i.object_id = f.parent_object_id and i.type in (1, 2) and i.is_disabled = 0 and i.has_filter = 0 \
    and (select count(*) from sys.foreign_key_columns n where n.constraint_object_id = f.object_id) \
      = (select count(*) from sys.index_columns ic join sys.foreign_key_columns n on n.constraint_object_id = f.object_id and n.parent_column_id = ic.column_id \
         where ic.object_id = i.object_id and ic.index_id = i.index_id and ic.key_ordinal between 1 and (select count(*) from sys.foreign_key_columns m where m.constraint_object_id = f.object_id)))";

/// What the database says about itself beyond the facts every server has.
struct Setup {
    /// 5 is Azure SQL Database, which backs itself up.
    edition: i64,
    auto_shrink: bool,
    auto_close: bool,
    recovery: String,
    /// What keeps the log from being cleared, in the server's word.
    log_waits: String,
}

struct Checker<'a> {
    db: Alone,
    stop: &'a AtomicBool,
}

fn text(row: &Row, column: usize) -> String {
    row.get(column).cloned().flatten().unwrap_or_default()
}

fn number(row: &Row, column: usize) -> Result<i64> {
    let value = text(row, column);
    value.parse().map_err(|_| Problem::Failed(format!("The server answered “{value}” where a number belongs.")))
}

fn maybe(row: &Row, column: usize) -> Result<Option<i64>> {
    if row.get(column).is_some_and(Option::is_some) { number(row, column).map(Some) } else { Ok(None) }
}

fn name(row: &Row, schema: usize) -> Name {
    Name { schema: text(row, schema), name: text(row, schema + 1) }
}

/// "16.0.4175.1" is SQL Server 2022.
fn version(product: &str, edition: i64) -> String {
    if edition == 5 {
        return "Azure SQL Database".into();
    }
    let year = match product.split('.').next() {
        Some("17") => "2025",
        Some("16") => "2022",
        Some("15") => "2019",
        Some("14") => "2017",
        Some("13") => "2016",
        _ => return product.into(),
    };
    year.into()
}

pub(crate) async fn check_up(address: &str, stop: &AtomicBool, mut on_progress: impl FnMut(Progress) + Send) -> std::result::Result<Option<SqlCheckup>, SqlError> {
    let mut c = Checker { db: Alone::open(address).await?, stop };
    ended(c.all(&mut on_progress).await)
}

impl Checker<'_> {
    async fn ask(&mut self, sql: &str) -> Result<Vec<Row>> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(Problem::Stopped);
        }
        let stop = self.stop;
        let stopped = async {
            while !stop.load(Ordering::Relaxed) {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let r = tokio::select! {
            r = self.db.ask(sql, PATIENCE) => r,
            // The connection goes with the checkup, and the query with the connection.
            () = stopped => return Err(Problem::Stopped),
        };
        r.map_err(|e| match e {
            Refusal::Lost(e) => Problem::Lost(e),
            Refusal::TookTooLong => Problem::Slow,
            // Not allowed to look: at the server's state, at an object, into a database.
            Refusal::Server { number, .. } if matches!(number.as_str(), "229" | "230" | "262" | "297" | "300" | "916" | "15562") => Problem::Denied,
            // Its wait for a lock ran out.
            Refusal::Server { number, .. } if number == "1222" => Problem::Slow,
            Refusal::Server { message, .. } => Problem::Failed(message),
        })
    }

    /// Every check in turn. One without an answer leaves a line in `missing`.
    async fn all(&mut self, on_progress: &mut (impl FnMut(Progress) + Send)) -> Result<SqlCheckup> {
        let mut done = 0;
        let mut step = || {
            done += 1;
            on_progress(Progress { done, total: CHECKS, changed: 0 });
        };
        let mut missing = Vec::new();
        // Nothing else makes sense without these.
        let (facts, setup) = self.facts().await?;
        step();

        // Danger first, then what there is to win, then advice about the setup.
        let mut findings: Vec<SqlFinding> = or_missing(self.log(&setup).await, "the log’s size", "warnings about a full log", &mut missing)?.into_iter().collect();
        step();
        findings.extend(or_missing(self.log_backup(&setup).await, "the list of backups", "warnings about log backups", &mut missing)?);
        step();
        findings.extend(or_missing(self.identities().await, "the identity columns", "identity columns that run out", &mut missing)?);
        step();
        findings.extend(session_findings(&or_missing(self.sessions().await, "the sessions", "long transactions and waits", &mut missing)?));
        step();
        if let Some(rows) = or_missing(self.indexes().await, "how indexes are used", "unused and duplicate indexes", &mut missing)? {
            let (found, unknown) = index_findings(&rows, &facts, now_ms());
            findings.extend(found);
            // SQL Server counts from its last start, not from a reset.
            missing.extend(unknown.into_iter().map(|m| if m.contains("days old") { m.replace("This database’s statistics are", "This server started").replace("days old", "days ago") } else { m }));
        }
        step();
        findings.extend(or_missing(self.links().await, "the foreign keys", "foreign keys without an index", &mut missing)?);
        step();
        findings.extend(or_missing(self.suggested().await, "the server’s list of missing indexes", "the indexes it asks for", &mut missing)?);
        step();
        match self.slow().await {
            Ok(None) => missing.push("Query Store is off for this database, so slow queries are missing.".into()),
            r => {
                let queries = or_missing(r.map(Option::unwrap_or_default), "Query Store", "slow queries", &mut missing)?;
                if !queries.is_empty() {
                    findings.push(SqlFinding::Slow { queries });
                }
            }
        }
        step();
        if setup.auto_shrink {
            findings.push(SqlFinding::AutoShrink);
        }
        if setup.auto_close {
            findings.push(SqlFinding::AutoClose);
        }
        let links = or_missing(self.untrusted().await, "the foreign keys", "foreign keys that aren’t trusted", &mut missing)?;
        if !links.is_empty() {
            findings.push(SqlFinding::UntrustedLinks { links });
        }
        step();
        Ok(SqlCheckup { at: now_ms(), server: "SQL Server", version: facts.version, bytes: facts.bytes, findings, missing })
    }

    async fn facts(&mut self) -> Result<(Facts, Setup)> {
        let sql = "select cast(serverproperty('ProductVersion') as nvarchar(40)), cast(serverproperty('EngineEdition') as int), (select cast(sum(cast(size as bigint)) * 8192 as bigint) from sys.database_files), \
            iif(databasepropertyex(db_name(), 'Updateability') = 'READ_ONLY', 1, 0), cast(d.is_auto_shrink_on as int), cast(d.is_auto_close_on as int), d.recovery_model_desc, d.log_reuse_wait_desc \
            from sys.databases d where d.database_id = db_id()";
        let rows = self.ask(sql).await?;
        let r = rows.first().ok_or_else(|| Problem::Failed("The server doesn’t list this database.".into()))?;
        let setup = Setup { edition: number(r, 1)?, auto_shrink: number(r, 4)? == 1, auto_close: number(r, 5)? == 1, recovery: text(r, 6), log_waits: text(r, 7) };
        // How indexes are used is counted from the server's last start. Only some may ask when that was.
        let up = match self.ask("select datediff_big(second, sqlserver_start_time, sysdatetime()) from sys.dm_os_sys_info").await {
            Ok(rows) => rows.first().map(|r| number(r, 0)).transpose()?,
            Err(e @ (Problem::Stopped | Problem::Lost(_))) => return Err(e),
            Err(_) => None,
        };
        let facts = Facts { version: version(&text(r, 0), setup.edition), bytes: maybe(r, 2)?.unwrap_or(0).max(0) as u64, replica: number(r, 3)? == 1, since: up.map(|s| now_ms() - s * 1000), autovacuum: true, sees_all: true, ..Facts::default() };
        Ok((facts, setup))
    }

    async fn log(&mut self, setup: &Setup) -> Result<Option<SqlFinding>> {
        let rows = self.ask("select cast(used_log_space_in_bytes as bigint), cast(total_log_size_in_bytes as bigint) from sys.dm_db_log_space_usage").await?;
        let Some(r) = rows.first() else { return Ok(None) };
        Ok(log_finding(number(r, 0)?.max(0) as u64, number(r, 1)?.max(0) as u64, &setup.log_waits))
    }

    async fn log_backup(&mut self, setup: &Setup) -> Result<Option<SqlFinding>> {
        if setup.edition == 5 || setup.recovery == "SIMPLE" {
            return Ok(None);
        }
        let sql = "select datediff(minute, max(iif(type = 'L', backup_finish_date, null)), getdate()), max(iif(type = 'D', 1, 0)) from msdb.dbo.backupset where database_name = db_name()";
        let rows = self.ask(sql).await?;
        let Some(r) = rows.first() else { return Ok(None) };
        Ok(log_backup_finding(&setup.recovery, maybe(r, 1)? == Some(1), maybe(r, 0)?.map(|minutes| minutes as f64 / 60.0)))
    }

    async fn identities(&mut self) -> Result<Vec<SqlFinding>> {
        let sql = format!(
            "select top ({LISTED}) * from (select schema_name(t.schema_id) as s, t.name as t, c.name as c, type_name(c.system_type_id) as kind, cast(c.last_value as bigint) as last, \
            cast(case type_name(c.system_type_id) when 'tinyint' then 255 when 'smallint' then 32767 when 'int' then 2147483647 else 9223372036854775807 end as bigint) as most \
            from sys.identity_columns c join sys.tables t on t.object_id = c.object_id \
            where c.last_value is not null and type_name(c.system_type_id) in ('tinyint', 'smallint', 'int', 'bigint') and cast(c.increment_value as bigint) > 0) x \
            where cast(last as float) >= {ENDING} * cast(most as float) order by cast(last as float) / cast(most as float) desc"
        );
        self.ask(&sql).await?.iter().map(|r| Ok(SqlFinding::IdentityEnding { table: name(r, 0), column: text(r, 2), kind: text(r, 3), last: number(r, 4)?, limit: number(r, 5)? })).collect()
    }

    async fn sessions(&mut self) -> Result<Vec<SessionRow>> {
        // A session that sleeps inside a transaction is what PostgreSQL calls idle in transaction.
        let sql = "select top (5000) s.session_id, s.login_name, isnull(s.program_name, ''), iif(s.status = 'sleeping' and s.open_transaction_count > 0, 'idle in transaction', s.status), \
            (select datediff_big(second, min(a.transaction_begin_time), getdate()) from sys.dm_tran_session_transactions st join sys.dm_tran_active_transactions a on a.transaction_id = st.transaction_id where st.session_id = s.session_id), \
            iif(r.blocking_session_id > 0, r.wait_time / 1000, datediff_big(second, r.start_time, getdate())), iif(r.blocking_session_id > 0, 1, 0), isnull(r.blocking_session_id, 0), \
            left(isnull((select t.text from sys.dm_exec_sql_text(isnull(r.sql_handle, (select top (1) c.most_recent_sql_handle from sys.dm_exec_connections c where c.session_id = s.session_id))) t), ''), 300) \
            from sys.dm_exec_sessions s left join sys.dm_exec_requests r on r.session_id = s.session_id \
            where s.is_user_process = 1 and s.session_id <> @@spid and s.database_id = db_id()";
        self.ask(sql)
            .await?
            .iter()
            .map(|r| {
                let by = number(r, 7)?;
                Ok(SessionRow {
                    pid: number(r, 0)? as i32,
                    user: text(r, 1),
                    app: text(r, 2),
                    state: text(r, 3),
                    in_transaction: maybe(r, 4)?.map(|s| s as f64),
                    running: maybe(r, 5)?.map(|s| s as f64),
                    waits: number(r, 6)? == 1,
                    blockers: if by > 0 { vec![by as i32] } else { Vec::new() },
                    query: text(r, 8),
                })
            })
            .collect()
    }

    /// Indexes besides the one a table is stored in: that one can't be done without.
    async fn indexes(&mut self) -> Result<Option<Vec<IndexRow>>> {
        let columns = "from sys.index_columns ic where ic.object_id = i.object_id and ic.index_id = i.index_id";
        let sql = format!(
            "select top ({MOST_INDEXES}) schema_name(t.schema_id), t.name, i.name, \
            isnull((select cast(sum(a.used_pages) as bigint) * 8192 from sys.partitions p join sys.allocation_units a on a.container_id = p.partition_id where p.object_id = i.object_id and p.index_id = i.index_id), 0) as bytes, \
            isnull((select cast(u.user_seeks + u.user_scans + u.user_lookups as bigint) from sys.dm_db_index_usage_stats u where u.database_id = db_id() and u.object_id = i.object_id and u.index_id = i.index_id), 0), \
            cast(i.is_unique as int), iif(i.is_primary_key = 1 or i.is_unique_constraint = 1, 1, 0), \
            concat(i.object_id, ' ', (select string_agg(concat(ic.column_id, iif(ic.is_descending_key = 1, 'd', 'a'), iif(ic.is_included_column = 1, 'i', 'k')), ',') within group (order by ic.is_included_column, iif(ic.is_included_column = 1, ic.column_id, ic.key_ordinal)) {columns}), ' ', i.filter_definition), \
            concat('create ', iif(i.is_unique = 1, 'unique ', ''), 'index ', quotename(i.name), ' on ', quotename(schema_name(t.schema_id)), '.', quotename(t.name), ' (', \
              (select string_agg(concat(quotename(col_name(ic.object_id, ic.column_id)), iif(ic.is_descending_key = 1, ' desc', '')), ', ') within group (order by ic.key_ordinal) {columns} and ic.is_included_column = 0), ')', \
              ' include (' + (select string_agg(quotename(col_name(ic.object_id, ic.column_id)), ', ') within group (order by ic.column_id) {columns} and ic.is_included_column = 1) + ')', ' where ' + i.filter_definition) \
            from sys.indexes i join sys.tables t on t.object_id = i.object_id where i.type = 2 and i.is_hypothetical = 0 and i.is_disabled = 0 and t.is_ms_shipped = 0 order by bytes desc"
        );
        let rows = self.ask(&sql).await?;
        let rows: Result<Vec<_>> = rows
            .iter()
            .map(|r| Ok(IndexRow { table: name(r, 0), index: text(r, 2), bytes: number(r, 3)?.max(0) as u64, scans: number(r, 4)?, valid: true, unique: number(r, 5)? == 1, backs: number(r, 6)? == 1, shape: text(r, 7), definition: text(r, 8) }))
            .collect();
        rows.map(Some)
    }

    async fn links(&mut self) -> Result<Vec<SqlFinding>> {
        let sql = format!(
            "select top ({LISTED}) * from (select schema_name(t.schema_id) as s, t.name as t, schema_name(rt.schema_id) as rs, rt.name as rt, \
            (select cast(sum(p.rows) as bigint) from sys.partitions p where p.object_id = t.object_id and p.index_id in (0, 1)) as rows, \
            (select string_agg(col_name(k.parent_object_id, k.parent_column_id), char(31)) within group (order by k.constraint_column_id) from sys.foreign_key_columns k where k.constraint_object_id = f.object_id) as columns \
            from sys.foreign_keys f join sys.tables t on t.object_id = f.parent_object_id join sys.tables rt on rt.object_id = f.referenced_object_id where not {INDEXED}) x \
            where rows >= {BIG_CHILD} order by rows desc"
        );
        self.ask(&sql).await?.iter().map(|r| Ok(SqlFinding::UnindexedLink { table: name(r, 0), to: name(r, 2), rows: number(r, 4)? as f64, columns: text(r, 5).split(BETWEEN).map(Into::into).collect() })).collect()
    }

    /// What the server itself would like to have, since it started.
    async fn suggested(&mut self) -> Result<Vec<SqlFinding>> {
        let sql = format!(
            "select top ({LISTED}) schema_name(o.schema_id), o.name, isnull(d.equality_columns, ''), isnull(d.inequality_columns, ''), isnull(d.included_columns, ''), cast(s.user_seeks + s.user_scans as bigint), cast(s.avg_user_impact as bigint) \
            from sys.dm_db_missing_index_details d join sys.dm_db_missing_index_groups g on g.index_handle = d.index_handle join sys.dm_db_missing_index_group_stats s on s.group_handle = g.index_group_handle \
            join sys.objects o on o.object_id = d.object_id \
            where d.database_id = db_id() and s.user_seeks + s.user_scans >= {SUGGESTED_USES} and s.avg_user_impact >= {SUGGESTED_IMPACT} order by s.avg_total_user_cost * s.avg_user_impact * (s.user_seeks + s.user_scans) desc"
        );
        self.ask(&sql)
            .await?
            .iter()
            .map(|r| Ok(SqlFinding::SuggestedIndex { table: name(r, 0), equality: text(r, 2), inequality: text(r, 3), included: text(r, 4), uses: number(r, 5)? as f64, impact: number(r, 6)? as f64 }))
            .collect()
    }

    /// From Query Store, over the last day. None when it's switched off.
    async fn slow(&mut self) -> Result<Option<Vec<SlowQuery>>> {
        let on = self.ask("select cast(actual_state as int) from sys.database_query_store_options").await?;
        if !on.first().map(|r| number(r, 0)).transpose()?.is_some_and(|state| state == 1 || state == 2) {
            return Ok(None);
        }
        // Durations are in microseconds, and the share comes back in millionths.
        let lately = "runtime_stats_interval_id in (select runtime_stats_interval_id from sys.query_store_runtime_stats_interval where end_time >= dateadd(hour, -24, sysdatetimeoffset()))";
        let (total, calls) = ("sum(rs.avg_duration * rs.count_executions)", "sum(rs.count_executions)");
        let sql = format!(
            "select top ({SLOWEST}) (select left(t.query_sql_text, 2000) from sys.query_store_query_text t where t.query_text_id = q.query_text_id), cast({calls} as bigint), cast({total} / 1000 as bigint), cast({total} / {calls} / 1000 as bigint), \
            cast(1000000 * {total} / nullif((select sum(x.avg_duration * x.count_executions) from sys.query_store_runtime_stats x where x.{lately}), 0) as bigint) \
            from sys.query_store_runtime_stats rs join sys.query_store_plan p on p.plan_id = rs.plan_id join sys.query_store_query q on q.query_id = p.query_id \
            where rs.{lately} and q.is_internal_query = 0 group by q.query_id, q.query_text_id \
            having {calls} >= {SLOW_CALLS} and {total} / {calls} >= {SLOW_MS} * 1000 order by {total} desc"
        );
        let rows = self.ask(&sql).await?;
        let queries: Result<Vec<_>> = rows
            .iter()
            .map(|r| Ok(SlowQuery { query: text(r, 0), calls: number(r, 1)? as f64, total_ms: number(r, 2)? as f64, mean_ms: number(r, 3)? as f64, share: maybe(r, 4)?.unwrap_or(0) as f64 / 1e6 }))
            .collect();
        queries.map(Some)
    }

    /// Foreign keys that are on, but whose rows were never checked.
    async fn untrusted(&mut self) -> Result<Vec<UntrustedLink>> {
        let sql = "select top (20) schema_name(t.schema_id), t.name, f.name from sys.foreign_keys f join sys.tables t on t.object_id = f.parent_object_id where f.is_not_trusted = 1 and f.is_disabled = 0 order by 1, 2, 3";
        Ok(self.ask(sql).await?.iter().map(|r| UntrustedLink { table: name(r, 0), name: text(r, 2) }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_server_writes() {
        let row: Row = vec![Some("42".into()), None, Some("dbo".into()), Some("orders".into()), Some("x".into())];
        assert_eq!((number(&row, 0).ok(), maybe(&row, 1).ok(), maybe(&row, 0).ok()), (Some(42), Some(None), Some(Some(42))));
        assert!(number(&row, 1).is_err() && number(&row, 4).is_err() && number(&row, 9).is_err());
        assert_eq!(name(&row, 2), Name { schema: "dbo".into(), name: "orders".into() });
        assert_eq!([version("16.0.4175.1", 3), version("12.0.2000.8", 5), version("11.0.7001.0", 2)], ["2022", "Azure SQL Database", "11.0.7001.0"]);
    }
}
