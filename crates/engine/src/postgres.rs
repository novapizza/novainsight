//! Runs SQL on PostgreSQL and walks its foreign keys.
//!
//! There are two connections. The first runs what the user writes, one
//! statement at a time. The second is for looking things up (tables, related
//! rows): it's always read only, gives up after a few seconds, and so never
//! gets in the way of a query or an open transaction.
//!
//! Read only isn't decided by reading the SQL. The statement runs inside a
//! read-only transaction, and PostgreSQL refuses whatever writes.

use std::collections::{HashMap, HashSet};
use std::error::Error as _;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, future, pin_mut};
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tokio_postgres::config::{Host, SslMode};
use tokio_postgres::error::ErrorPosition;
use tokio_postgres::types::{Format, FromSql, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{AsyncMessage, CancelToken, Client, Config, SimpleQueryMessage, SimpleQueryStream};
use tokio_postgres_rustls::MakeRustlsConnect;
use url::Url;

use crate::address::Way;
use crate::sql::{BATCH, BATCH_BYTES, Engine, How, LONG, LOOK_UP_LIMIT, MAX_BYTES, MAX_COLUMNS, MAX_ROWS, MAX_TABLES, Runner, cut, only_reads_export, size};
pub use crate::sql::{Column, DatabaseName, Event, Link, LookUp, Namespace, Outcome, Row, Schema, SqlError, Table, TableColumn, Transaction, Trouble};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
impl From<tokio_postgres::Error> for SqlError {
    fn from(e: tokio_postgres::Error) -> Self {
        let Some(db) = e.as_db_error() else {
            // The reason is in the sources: the top only says "error connecting to server".
            let mut message = e.to_string();
            let mut source = e.source();
            while let Some(s) = source {
                message = format!("{message}: {s}");
                source = s.source();
            }
            return Self::new(Trouble::Failed, message);
        };
        let help: Vec<&str> = [db.detail(), db.hint()].into_iter().flatten().collect();
        Self {
            message: db.message().into(),
            help: (!help.is_empty()).then(|| help.join(" ")),
            position: match db.position() {
                Some(ErrorPosition::Original(p)) => Some(*p),
                _ => None,
            },
            code: db.code().code().into(),
            ..Self::default()
        }
    }
}

type Result<T> = std::result::Result<T, SqlError>;

struct Session {
    client: Client,
    /// Reads from the server for `client`.
    task: AbortHandle,
    transaction: Transaction,
}

type Notices = Arc<std::sync::Mutex<Vec<String>>>;

pub struct Postgres {
    config: Config,
    tls: MakeRustlsConnect,
    /// Host, port and database.
    pub name: String,
    /// Writes need a yes from the user.
    production: bool,
    read_only: AtomicBool,
    main: Mutex<Session>,
    /// Stops what runs on `main`. Outside its lock, which a running query holds.
    cancel: std::sync::Mutex<CancelToken>,
    runner: Runner,
    side: Mutex<Option<Client>>,
    notices: Notices,
    schema: std::sync::Mutex<Arc<Schema>>,
}

/// Reads an address the way `psql` does, with one difference: without an
/// `sslmode`, a server that isn't this computer has to prove who it is. To
/// encrypt without that, `sslmode=require` has to be asked for. `sslrootcert`
/// names a file with certificates to trust besides the computer's own.
pub(crate) struct Tls {
    verify: bool,
    root: Option<String>,
}

pub(crate) fn config(address: &str) -> std::result::Result<(Config, Tls), String> {
    let mut url = Url::parse(address).map_err(|e| e.to_string())?;
    let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let get = |name: &str| query.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let (mode, root) = (get("sslmode"), get(crate::tls::ROOT));
    let rest: Vec<_> = query.iter().filter(|(k, _)| k != "sslmode" && k != crate::tls::ROOT).collect();
    url.set_query(None);
    if !rest.is_empty() {
        url.query_pairs_mut().extend_pairs(rest);
    }
    let mut c = Config::from_str(url.as_str()).map_err(|e| e.source().map_or_else(|| e.to_string(), ToString::to_string))?;
    let local = is_local(&c);
    let (ssl, verify) = match mode.as_deref() {
        None if local && root.is_none() => (SslMode::Prefer, false),
        None | Some("verify-ca" | "verify-full") => (SslMode::Require, true),
        Some("disable") => (SslMode::Disable, false),
        Some("allow" | "prefer") => (SslMode::Prefer, false),
        Some("require") => (SslMode::Require, false),
        Some(other) => return Err(format!("unknown sslmode {other}")),
    };
    c.ssl_mode(ssl).connect_timeout(CONNECT_TIMEOUT);
    if c.get_application_name().is_none() {
        c.application_name("NovaInsight");
    }
    if c.get_hosts().is_empty() {
        return Err("the host is missing".into());
    }
    if root.is_some() && !verify {
        return Err(format!("{} needs sslmode=verify-full", crate::tls::ROOT));
    }
    Ok((c, Tls { verify, root }))
}

fn is_local(c: &Config) -> bool {
    // Both can be given, and then the address is where it connects to.
    c.get_hostaddrs().iter().all(std::net::IpAddr::is_loopback)
        && c.get_hosts().iter().all(|h| match h {
            Host::Tcp(h) => crate::address::is_local(h),
            #[cfg(unix)]
            Host::Unix(_) => true,
        })
}

pub(crate) fn safety(address: &str) -> std::result::Result<(bool, Way), String> {
    let (c, tls) = config(address)?;
    let way = match c.get_ssl_mode() {
        SslMode::Disable => Way::Open,
        SslMode::Prefer => Way::Maybe,
        _ if tls.verify => Way::Checked,
        _ => Way::Unchecked,
    };
    Ok((is_local(&c), way))
}

fn name_of(c: &Config) -> String {
    let host = match c.get_hosts().first() {
        Some(Host::Tcp(h)) => h.clone(),
        #[cfg(unix)]
        Some(Host::Unix(p)) => p.display().to_string(),
        _ => String::new(),
    };
    let db = c.get_dbname().or(c.get_user()).unwrap_or_default();
    format!("{host}:{}/{db}", c.get_ports().first().copied().unwrap_or(5432))
}

async fn connect(config: &Config, tls: &MakeRustlsConnect, notices: Notices) -> Result<(Client, AbortHandle)> {
    let (client, mut connection) = tokio::time::timeout(CONNECT_TIMEOUT * 2, config.connect(tls.clone()))
        .await
        .map_err(|_| SqlError::new(Trouble::Failed, "The server didn’t answer in time."))??;
    let task = tokio::spawn(async move {
        while let Some(message) = future::poll_fn(|cx| connection.poll_message(cx)).await {
            match message {
                Ok(AsyncMessage::Notice(n)) => {
                    let mut list = notices.lock().unwrap();
                    if list.len() < 100 {
                        list.push(cut(&format!("{}: {}", n.severity(), n.message()), &mut false));
                    }
                }
                Ok(_) => {}
                // The client then reports itself closed.
                Err(_) => break,
            }
        }
    });
    Ok((client, task.abort_handle()))
}

impl Engine for Postgres {
    fn runner(&self) -> &Runner {
        &self.runner
    }

    async fn attempt(&self, sql: &str, how: How, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        self.attempt(sql, how, on).await
    }

    async fn cancel(&self) {
        let token = self.cancel.lock().unwrap().clone();
        let _ = token.cancel_query(self.tls.clone()).await;
    }

    async fn settle(&self) {
        absorb(&self.main.lock().await.client).await;
    }

    async fn abandon(&self) {
        let mut s = self.main.lock().await;
        s.task.abort();
        s.transaction = Transaction::None;
        while !s.client.is_closed() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

/// A cancel can arrive after its query is done. Lets it hit this instead of the next one.
async fn absorb(client: &Client) {
    let _ = client.batch_execute("select pg_sleep(0.05)").await;
}

/// Connects for the first time, which is when an address or a certificate turns out wrong.
async fn dial(address: &str, notices: Notices) -> Result<(Config, MakeRustlsConnect, Client, AbortHandle)> {
    let failed = |e: String| SqlError::new(Trouble::Failed, e);
    let (config, Tls { verify, root }) = config(address).map_err(|e| failed(format!("This address can’t be used: {e}.")))?;
    let tls = MakeRustlsConnect::new(crate::tls::client(verify, root.as_deref()).map_err(failed)?);
    let (client, task) = connect(&config, &tls, notices).await.map_err(|mut e| {
        if verify && e.message.starts_with("error performing TLS handshake") {
            e.help = Some(match &root {
                None => "If this server has no certificate your computer trusts, add ?sslrootcert= and the path of its CA certificate to the address. Or add ?sslmode=require: the connection is then encrypted, but nobody checks that it’s the right server.".into(),
                Some(path) => format!("The server’s certificate has to come from an authority in {path} or one your computer trusts, and name the host in the address."),
            });
        }
        e
    })?;
    Ok((config, tls, client, task))
}

/// A connection that belongs to nobody else, for Doctor. Ending `task` closes it.
pub(crate) async fn alone(address: &str) -> Result<(Client, AbortHandle, MakeRustlsConnect)> {
    let (_, tls, client, task) = dial(address, Notices::default()).await?;
    Ok((client, task, tls))
}

/// Signs in, asks which version the server is, and leaves again.
pub(crate) async fn version(address: &str) -> Result<String> {
    let (client, task, _) = alone(address).await?;
    let row = client.query_one("select split_part(current_setting('server_version'), ' ', 1)", &[]).await;
    task.abort();
    Ok(row?.get(0))
}

impl Postgres {
    pub async fn open(address: &str, production: bool, read_only: bool) -> Result<Self> {
        let notices = Notices::default();
        let (config, tls, client, task) = dial(address, notices.clone()).await?;
        Ok(Self {
            name: name_of(&config),
            cancel: client.cancel_token().into(),
            main: Session { client, task, transaction: Transaction::None }.into(),
            config,
            tls,
            production,
            read_only: read_only.into(),
            runner: Runner::default(),
            side: Mutex::default(),
            notices,
            schema: std::sync::Mutex::default(),
        })
    }

    /// Refuses while a transaction is open: it could go on writing.
    pub async fn set_read_only(&self, on: bool) -> Result<()> {
        let s = self.main.lock().await;
        if on && s.transaction != Transaction::None && !s.client.is_closed() {
            return Err(SqlError::new(Trouble::Failed, "A transaction is open. Commit it or roll it back first."));
        }
        self.read_only.store(on, Ordering::Relaxed);
        Ok(())
    }

    /// Stops the running query, if there is one.
    pub fn stop(&self) {
        self.runner.stop();
    }

    /// Runs one statement. Rows arrive through `on` while it runs.
    pub async fn run(&self, sql: &str, confirmed: bool, limit: Duration, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        crate::sql::run(self, sql, if confirmed { How::Confirmed } else { How::Show }, limit, on).await
    }

    async fn attempt(&self, sql: &str, how: How, mut on: impl FnMut(Event) + Send) -> Result<Outcome> {
        let mut s = self.main.lock().await;
        if s.client.is_closed() {
            let lost = s.transaction != Transaction::None;
            (s.client, s.task) = connect(&self.config, &self.tls, self.notices.clone()).await?;
            s.transaction = Transaction::None;
            *self.cancel.lock().unwrap() = s.client.cancel_token();
            if lost {
                return Err(SqlError::new(Trouble::Failed, "The connection was lost, and the open transaction with it. Nothing from that transaction was kept."));
            }
        }
        self.notices.lock().unwrap().clear();
        let word = first_word(sql);
        if word == "copy" {
            // It would switch the connection to another protocol, or have the server write files.
            return Err(SqlError { transaction: s.transaction, ..SqlError::new(Trouble::Failed, "COPY isn’t supported here.") });
        }
        let read_only = self.read_only.load(Ordering::Relaxed);
        let inside = s.transaction != Transaction::None;
        let begins = matches!(word.as_str(), "begin" | "start");
        if read_only && (inside || begins) {
            return Err(SqlError::new(Trouble::ReadOnly, "This connection is read only, so every query already runs in a transaction of its own."));
        }
        let export = how == How::Export;
        let ask = export || self.production && how == How::Show;
        let looks = matches!(word.as_str(), "select" | "table" | "values" | "show" | "explain" | "with");
        if export && !looks {
            return Err(SqlError { transaction: s.transaction, ..only_reads_export() });
        }
        if inside && ask && !looks && !matches!(word.as_str(), "commit" | "end" | "rollback" | "abort") {
            return Err(SqlError { transaction: s.transaction, ..SqlError::new(Trouble::Confirm, "This may write to production.") });
        }
        // Even a `select` can write, through a function. In a transaction it
        // runs read only up to a savepoint, so nothing gets by unasked.
        let trial = inside && ask && looks && s.transaction == Transaction::Open;
        let guarded = !inside && !begins && (read_only || ask);
        // Until a first query has run, a transaction may still be switched to
        // writing. The `select` closes that door.
        let first = if trial { Some("savepoint nova_look; set local transaction_read_only = on") } else if guarded { Some("begin read only; select 1") } else { None };
        let reads = read_only || matches!(word.as_str(), "select" | "table" | "values" | "show" | "explain") || word == "with" && !names_a_write(sql);
        let started = Instant::now();
        // Every wait for the server is a trip there and back, and far away
        // that is what a short query takes. So what can be sent without
        // waiting for an answer goes out together: here, what comes first and
        // the question about the columns.
        let columns = match first {
            Some(first) => {
                let (ready, columns) = future::join(s.client.batch_execute(first), describe(&s.client, sql)).await;
                ready?;
                columns
            }
            None => describe(&s.client, sql).await,
        };
        // What ends the query's turn follows it the same way. Each is `None`
        // when it wasn't sent.
        let (mut committed, mut open) = (None, None);
        // A cancel of ours that nothing has caught yet.
        let mut late = false;
        let r = match columns.and_then(|c| self.runner.go_on().map(|()| c)) {
            Ok(columns) => {
                let has_columns = !columns.is_empty();
                if has_columns {
                    on(Event::Columns(columns));
                }
                // The simple protocol gives every value as PostgreSQL itself writes it.
                match s.client.simple_query_raw(sql).await {
                    Ok(rows) => {
                        let rows = self.stream(&s.client, rows, has_columns, reads && !inside, export, on);
                        let r = if guarded {
                            // Committing a transaction that failed rolls it back.
                            let (r, c) = future::join(rows, s.client.batch_execute("commit")).await;
                            committed = Some(c);
                            r
                        } else if trial {
                            rows.await
                        } else {
                            let (r, o) = future::join(rows, s.client.simple_query(IS_OPEN)).await;
                            open = Some(o);
                            r
                        };
                        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                        r.map(|(o, uncaught)| {
                            late = uncaught;
                            Outcome { elapsed_ms, ..o }
                        })
                    }
                    Err(e) => Err(e.into()),
                }
            }
            Err(e) => Err(e),
        };
        if trial {
            s.client.batch_execute("rollback to savepoint nova_look; release savepoint nova_look").await?;
        }
        // The cancel was meant for the query, but what followed it can be what it stopped.
        let cancelled = |e: &tokio_postgres::Error| e.code().is_some_and(|c| c.code() == "57014");
        if guarded {
            if !matches!(committed, Some(Ok(()))) {
                late &= !committed.is_some_and(|c| c.is_err_and(|e| cancelled(&e)));
                s.client.batch_execute("rollback").await?;
            }
        } else {
            s.transaction = match open {
                Some(Err(e)) if cancelled(&e) => {
                    late = false;
                    transaction(&s.client).await
                }
                Some(answer) => state(answer),
                None => transaction(&s.client).await,
            };
        }
        if late {
            absorb(&s.client).await;
        }
        let notices = std::mem::take(&mut *self.notices.lock().unwrap());
        match r {
            Ok(o) => Ok(Outcome { notices, transaction: s.transaction, ..o }),
            Err(mut e) => {
                e.transaction = s.transaction;
                match e.code.as_str() {
                    "25006" | "25001" if export => e = SqlError { transaction: e.transaction, ..only_reads_export() },
                    // It writes, or it can't run inside a transaction at all, like VACUUM.
                    "25006" | "25001" if guarded && read_only => (e.kind, e.message, e.position) = (Trouble::ReadOnly, "This connection is read only. Allow edits first.".into(), None),
                    "25006" | "25001" if guarded || trial => (e.kind, e.message, e.position) = (Trouble::Confirm, "This writes to production.".into(), None),
                    _ => {}
                }
                Err(e)
            }
        }
    }

    /// Reads what a query sends. Also tells whether it asked the server to end
    /// the query for being too long without the query noticing: that cancel
    /// can still arrive.
    async fn stream(&self, client: &Client, stream: SimpleQueryStream, has_columns: bool, may_end: bool, all: bool, mut on: impl FnMut(Event) + Send) -> Result<(Outcome, bool)> {
        pin_mut!(stream);
        let mut out = Outcome::default();
        let (mut batch, mut sent, mut bytes, mut ended, mut noticed) = (Vec::new(), 0, 0, false, false);
        while let Some(message) = stream.next().await {
            match message {
                Ok(SimpleQueryMessage::Row(row)) => {
                    out.rows += 1;
                    if out.truncated {
                        continue;
                    }
                    if !all && (sent + batch.len() >= MAX_ROWS || bytes >= MAX_BYTES) {
                        out.truncated = true;
                        if may_end {
                            ended = true;
                            let _ = client.cancel_token().cancel_query(self.tls.clone()).await;
                        }
                        continue;
                    }
                    let cells: Row = (0..row.len()).map(|i| row.get(i).map(|v| if all { v.into() } else { cut(v, &mut out.cut) })).collect();
                    bytes += size(&cells);
                    batch.push(cells);
                    // The first rows go out right away.
                    if batch.len() >= if sent == 0 { 50 } else { BATCH } || all && bytes >= BATCH_BYTES {
                        sent += batch.len();
                        if all {
                            bytes = 0;
                        }
                        on(Event::Rows(std::mem::take(&mut batch)));
                    }
                }
                Ok(SimpleQueryMessage::CommandComplete(n)) if !has_columns => out.rows = n,
                Ok(_) => {}
                Err(e) if ended && e.code().is_some_and(|c| c.code() == "57014") => noticed = true,
                Err(e) => return Err(e.into()),
            }
        }
        if !batch.is_empty() {
            sent += batch.len();
            on(Event::Rows(batch));
        }
        if out.truncated {
            out.rows = sent as u64;
        }
        out.has_columns = has_columns;
        Ok((out, ended && !noticed))
    }

    async fn side(&self) -> Result<tokio::sync::MutexGuard<'_, Option<Client>>> {
        let mut side = self.side.lock().await;
        if side.as_ref().is_none_or(Client::is_closed) {
            let (c, _) = connect(&self.config, &self.tls, Notices::default()).await?;
            c.batch_execute("set default_transaction_read_only = on; set statement_timeout = '5s'").await?;
            *side = Some(c);
        }
        Ok(side)
    }

    /// Tables, views and foreign keys this user may see.
    pub async fn schema(&self) -> Result<Arc<Schema>> {
        let side = self.side().await?;
        let c = side.as_ref().expect("just connected");
        let (tables, columns) = tables_sql("n.nspname not in ('pg_catalog','information_schema') and n.nspname not like 'pg\\_%'");
        // Partitions repeat their parent's foreign keys, hence conparentid.
        let links = "select k.conrelid, k.conkey, k.confrelid, k.confkey, exists (select 1 from pg_index i where i.indrelid = k.conrelid and i.indisvalid and i.indpred is null and (i.indkey::int2[])[0:cardinality(k.conkey) - 1] @> k.conkey) from pg_constraint k where k.contype = 'f' and k.conparentid = 0 order by k.conname";
        // The server's version comes along: `show` would need the other protocol.
        let version = "select split_part(current_setting('server_version'), ' ', 1), current_database()::text";
        let schemas = "select n.nspname::text, n.nspname in ('pg_catalog','information_schema') from pg_namespace n where (n.nspname = 'pg_catalog' or n.nspname not like 'pg\\_%') and has_schema_privilege(n.oid, 'usage') order by 2, n.nspname";
        let known = future::try_join5(c.query(&tables, &[]), c.query(&columns, &[]), c.query(KEYS, &[]), c.query(links, &[]), c.query_one(version, &[]));
        let ((t, a, k, l, v), n) = future::try_join(known, c.query(schemas, &[])).await?;
        let more = t.len() > MAX_TABLES || a.len() > MAX_COLUMNS;
        let tables = tables_from(&t, &a, &k);
        let seen: HashSet<u32> = tables.iter().map(|t| t.id).collect();
        let links = l
            .iter()
            .map(|r| Link { from: r.get(0), from_columns: r.get(1), to: r.get(2), to_columns: r.get(3), indexed: r.get(4) })
            .filter(|l| seen.contains(&l.from) && seen.contains(&l.to))
            .collect();
        let schemas = n.iter().map(|r| Namespace { name: r.get(0), system: r.get(1) }).collect();
        let schema = Arc::new(Schema { version: v.get(0), database: v.get(1), schemas, tables, links, more });
        *self.schema.lock().unwrap() = schema.clone();
        Ok(schema)
    }

    /// Every database on this server, also those this user can't open.
    pub async fn databases(&self) -> Result<Vec<DatabaseName>> {
        let side = self.side().await?;
        // Templates are left out, unless this is one. A database dropped just now has no privileges to tell, hence coalesce.
        let sql = "select d.datname::text, d.datname = current_database(), d.datallowconn and coalesce(has_database_privilege(d.oid, 'connect'), false) from pg_database d where not d.datistemplate or d.datname = current_database() order by d.datname";
        let rows = side.as_ref().expect("just connected").query(sql, &[]).await?;
        Ok(rows.iter().map(|r| DatabaseName { name: r.get(0), current: r.get(1), open: r.get(2), system: false }).collect())
    }

    /// The tables and views of one schema, which can be the server's own.
    /// Afterwards [`Self::look_up`] and [`Self::names`] know them too.
    pub async fn tables_in(&self, schema: &str) -> Result<Vec<Table>> {
        let side = self.side().await?;
        let c = side.as_ref().expect("just connected");
        let (tables, columns) = tables_sql("n.nspname = $1");
        let (t, a, k) = future::try_join3(c.query(&tables, &[&schema]), c.query(&columns, &[&schema]), c.query(KEYS, &[])).await?;
        let mut tables = tables_from(&t, &a, &k);
        tables.truncate(MAX_TABLES);
        Arc::make_mut(&mut *self.schema.lock().unwrap()).replace(schema, &tables);
        Ok(tables)
    }

    /// Rows by the value of some columns, in the order of the table's columns.
    pub async fn look_up(&self, l: &LookUp) -> Result<Vec<Row>> {
        let schema = self.schema.lock().unwrap().clone();
        let gone = || SqlError::new(Trouble::Failed, "This table isn’t known any more. Refresh the tables.");
        let table = schema.tables.iter().find(|t| t.id == l.table).ok_or_else(gone)?;
        let column = |n: &i16| table.columns.iter().find(|c| c.num == *n).map(|c| quoted(&c.name)).ok_or_else(gone);
        if l.columns.is_empty() || l.columns.len() != l.values.len() {
            return Err(gone());
        }
        let list: Vec<String> = table.columns.iter().map(|c| format!("left({}::text, {LONG})", quoted(&c.name))).collect();
        let wanted: Vec<String> = l.columns.iter().enumerate().map(|(i, n)| Ok(format!("{} = ${}", column(n)?, i + 1))).collect::<Result<_>>()?;
        let sql = format!("select {} from {}.{} where {} limit {}", list.join(", "), quoted(&table.schema), quoted(&table.name), wanted.join(" and "), l.limit.clamp(1, LOOK_UP_LIMIT));
        let values: Vec<AsText> = l.values.iter().map(|v| AsText(v)).collect();
        let values: Vec<&(dyn ToSql + Sync)> = values.iter().map(|v| v as _).collect();
        let side = self.side().await?;
        let rows = side.as_ref().expect("just connected").query(&sql, &values).await.map_err(|e| {
            let e = SqlError::from(e);
            if e.code == "57014" { SqlError::new(Trouble::Failed, format!("Looking in {} took over 5 seconds. An index on these columns would help.", table.name)) } else { e }
        })?;
        Ok(rows.iter().map(|r| (0..r.len()).map(|i| r.get(i)).collect()).collect())
    }
}

/// Every primary key.
const KEYS: &str = "select conrelid, conkey from pg_constraint where contype = 'p'";

/// Asks for tables and for their columns, in the schemas `which` picks by `n.nspname`.
fn tables_sql(which: &str) -> (String, String) {
    let seen = format!("c.relkind in ('r','p','v','m','f') and {which} and has_schema_privilege(n.oid, 'usage') and not c.relispartition");
    (
        format!("select c.oid, n.nspname::text, c.relname::text, c.relkind::text, c.reltuples::float8 from pg_class c join pg_namespace n on n.oid = c.relnamespace where {seen} order by n.nspname, c.relname limit {}", MAX_TABLES + 1),
        format!("select a.attrelid, a.attnum, a.attname::text, format_type(a.atttypid, a.atttypmod) from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace where a.attnum > 0 and not a.attisdropped and {seen} order by a.attrelid, a.attnum limit {}", MAX_COLUMNS + 1),
    )
}

/// Tables from the answers to [`tables_sql`] and [`KEYS`].
fn tables_from(tables: &[tokio_postgres::Row], columns: &[tokio_postgres::Row], keys: &[tokio_postgres::Row]) -> Vec<Table> {
    let mut by: HashMap<u32, Vec<TableColumn>> = HashMap::new();
    for r in columns {
        by.entry(r.get(0)).or_default().push(TableColumn { num: r.get(1), name: r.get(2), kind: r.get(3) });
    }
    let mut keys: HashMap<u32, Vec<i16>> = keys.iter().map(|r| (r.get(0), r.get(1))).collect();
    tables
        .iter()
        .map(|r| {
            let (id, rows): (u32, f64) = (r.get(0), r.get(4));
            let kind = match r.get::<_, &str>(3) {
                "v" | "m" => "view",
                "f" => "foreign",
                _ => "table",
            };
            Table { id, schema: r.get(1), name: r.get(2), kind, rows: (rows >= 0.0 && kind != "view").then_some(rows), columns: by.remove(&id).unwrap_or_default(), key: keys.remove(&id).unwrap_or_default() }
        })
        .collect()
}

/// What `explain` goes in front of the statement, and how long that is in characters.
const EXPLAIN: &str = "explain (verbose, format json) ";
/// For a statement with `$1` in it, as `pg_stat_statements` keeps them. From PostgreSQL 16.
const EXPLAIN_GENERIC: &str = "explain (verbose, generic_plan, format json) ";

impl Postgres {
    /// How the server would run `sql`, as JSON, with the columns each step gives
    /// and the schema of each table. The statement isn't run: without `analyze`,
    /// `explain` only plans. It's asked on the side connection, which
    /// is read only and doesn't see what the user's own session set or made.
    pub async fn plan(&self, sql: &str) -> Result<String> {
        let side = self.side().await?;
        let client = side.as_ref().expect("just connected");
        let ours = |explain: &'static str| {
            move |e: tokio_postgres::Error| {
                let mut e = SqlError::from(e);
                if e.code == "57014" {
                    return SqlError::new(Trouble::Failed, "Planning this took over 5 seconds.");
                }
                // Counted in what was sent, which starts with our own words.
                e.position = e.position.and_then(|p| p.checked_sub(explain.chars().count() as u32)).filter(|p| *p > 0);
                e
            }
        };
        // Prepared, so a second statement behind the first is refused instead of run.
        let asked = client.prepare(&format!("{EXPLAIN}{sql}")).await.map_err(ours(EXPLAIN))?;
        if asked.params().is_empty() {
            let rows = client.query(&asked, &[]).await.map_err(ours(EXPLAIN))?;
            return Ok(rows.first().map(|r| r.get::<_, Sent>(0).0).unwrap_or_default());
        }
        // It has $1 in it, and no values to go there. Given empty ones, the server
        // would plan for those. So it's planned for any values, which can't be
        // prepared. It is one statement, or preparing it above would have failed.
        let rows = client.simple_query(&format!("{EXPLAIN_GENERIC}{sql}")).await.map_err(|e| {
            let e = ours(EXPLAIN_GENERIC)(e);
            let old = matches!(e.code.as_str(), "42601" | "22023");
            SqlError { help: Some(if old { "Put real values where it says $1, $2. Only PostgreSQL 16 and later can plan without them." } else { "Put real values where it says $1, $2." }.into()), ..e }
        })?;
        Ok(rows.iter().find_map(|m| if let SimpleQueryMessage::Row(r) = m { r.get(0).map(str::to_owned) } else { None }).unwrap_or_default())
    }

    /// The `show` column's text for rows whose `key` is one of these.
    pub async fn names(&self, table: u32, key: i16, show: i16, values: Vec<String>) -> Result<Vec<(String, Option<String>)>> {
        let schema = self.schema.lock().unwrap().clone();
        let gone = || SqlError::new(Trouble::Failed, "This table isn’t known any more. Refresh the tables.");
        let table = schema.tables.iter().find(|t| t.id == table).ok_or_else(gone)?;
        let column = |n: i16| table.columns.iter().find(|c| c.num == n).ok_or_else(gone);
        let (key, show) = (column(key)?, column(show)?);
        let sql = format!("select {k}::text, left({s}::text, 80) from {}.{} where {k} = any($1::text[]::{}[]) limit 1000", quoted(&table.schema), quoted(&table.name), key.kind, k = quoted(&key.name), s = quoted(&show.name));
        let side = self.side().await?;
        let rows = side.as_ref().expect("just connected").query(&sql, &[&values]).await?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }
}

/// The columns a query returns and where they come from. Preparing it also
/// makes sure there's only one statement, before any of it runs.
async fn describe(client: &Client, sql: &str) -> Result<Vec<Column>> {
    let statement = client.prepare(sql).await?;
    if !statement.params().is_empty() {
        return Err(SqlError::new(Trouble::Failed, "This query has parameters like $1. Put values in their place."));
    }
    Ok(statement.columns().iter().map(|c| Column { name: c.name().into(), kind: c.type_().name().into(), numeric: numeric(c.type_()), table: c.table_oid(), num: c.column_id() }).collect())
}

/// Whether a `with` may change something: it names a command that does. A
/// name or a string that reads like one counts too, which only costs time.
fn names_a_write(sql: &str) -> bool {
    sql.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| ["insert", "update", "delete", "merge"].iter().any(|k| w.eq_ignore_ascii_case(k)))
}

/// Outside a transaction `now()` is the time of the statement itself.
const IS_OPEN: &str = "select now() is distinct from statement_timestamp()";

async fn transaction(client: &Client) -> Transaction {
    state(client.simple_query(IS_OPEN).await)
}

/// What the answer to [`IS_OPEN`] says.
fn state(answer: std::result::Result<Vec<SimpleQueryMessage>, tokio_postgres::Error>) -> Transaction {
    match answer {
        Ok(m) => {
            let open = m.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t")));
            if open { Transaction::Open } else { Transaction::None }
        }
        Err(e) if e.code().is_some_and(|c| c.code() == "25P02") => Transaction::Failed,
        Err(_) => Transaction::None,
    }
}

/// A value in the form the user saw it. PostgreSQL turns it into the column's type.
/// A value as the bytes the server sent, for types whose bytes are their text, like `json`.
struct Sent(String);

impl FromSql<'_> for Sent {
    fn from_sql(_: &Type, raw: &[u8]) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(std::str::from_utf8(raw)?.to_owned()))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

#[derive(Debug)]
struct AsText<'a>(&'a str);

impl ToSql for AsText<'_> {
    fn to_sql(&self, _: &Type, out: &mut tokio_postgres::types::private::BytesMut) -> std::result::Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        out.extend_from_slice(self.0.as_bytes());
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

fn numeric(t: &Type) -> bool {
    [Type::INT2, Type::INT4, Type::INT8, Type::FLOAT4, Type::FLOAT8, Type::NUMERIC, Type::OID, Type::MONEY].contains(t)
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What follows a block comment. They nest, and one that doesn't end hides everything.
pub(crate) fn after_comment(s: &str) -> &str {
    let (mut depth, mut i, b) = (0, 0, s.as_bytes());
    while i < b.len() {
        match b.get(i..i + 2) {
            Some(b"/*") => (depth, i) = (depth + 1, i + 2),
            Some(b"*/") => (depth, i) = (depth - 1, i + 2),
            _ => i += 1,
        }
        if depth == 0 {
            return &s[i..];
        }
    }
    ""
}

/// The statement's first word, past comments and brackets, in lower case.
fn first_word(sql: &str) -> String {
    let mut s = sql.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    loop {
        s = if let Some(rest) = s.strip_prefix("--") {
            rest.split_once(['\n', '\r']).map_or("", |(_, r)| r)
        } else if s.starts_with("/*") {
            after_comment(s)
        } else {
            break;
        }
        .trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    }
    s.chars().take_while(|c| c.is_alphabetic()).collect::<String>().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses_like_psql() {
        let (c, verify) = config("postgres://ada:p%40ss@db.example:5433/shop?sslmode=verify-full").unwrap();
        assert_eq!((name_of(&c).as_str(), c.get_user(), c.get_password(), c.get_ssl_mode(), verify.verify), ("db.example:5433/shop", Some("ada"), Some(b"p@ss".as_slice()), SslMode::Require, true));
        let (c, verify) = config("postgresql://ada@localhost").unwrap();
        assert_eq!((name_of(&c).as_str(), c.get_ssl_mode(), verify.verify), ("localhost:5432/ada", SslMode::Prefer, false));
        let how = |a: &str| config(a).map(|(c, verify)| (c.get_ssl_mode(), verify.verify)).unwrap();
        assert_eq!(how("postgres://db.example/shop"), (SslMode::Require, true), "checked unless told otherwise");
        assert_eq!(how("postgres://localhost/shop?hostaddr=10.0.0.5"), (SslMode::Require, true));
        assert_eq!(how("postgres://db.example/shop?sslmode=require"), (SslMode::Require, false));
        assert_eq!(how("postgres://[::1]/shop"), (SslMode::Prefer, false));
        assert!(config("postgres://h/db?sslmode=maybe").is_err() && config("postgres://h/db?nonsense=1").is_err());
    }

    #[test]
    fn sees_what_a_with_may_write() {
        for sql in ["with x as (delete from t returning *) select * from x", "with x as (select 1) INSERT into t select * from x", "with x as (select 1) update t set n = 1", "with x as (select 1) merge into t using x on true when matched then do nothing", "with x as (select 'update') select * from x", "with x as (select 1) select * from x -- delete"] {
            assert!(names_a_write(sql), "{sql}");
        }
        for sql in ["with x as (select updated_at, last_update, deleted from t) select * from x", "with inserts as (select 1) select * from inserts", ""] {
            assert!(!names_a_write(sql), "{sql}");
        }
    }

    #[test]
    fn finds_the_first_word() {
        for (sql, word) in [("SELECT 1", "select"), ("-- x\n /* y */ (Update t", "update"), ("", ""), ("-- only", ""), ("/* /* */ begin */ delete", "delete"), ("-- begin\rdelete\nbegin", "delete"), ("/* begin", ""), ("/*/ begin */ drop", "drop")] {
            assert_eq!(first_word(sql), word, "{sql}");
        }
    }
}
