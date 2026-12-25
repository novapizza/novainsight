//! Runs SQL on PostgreSQL and walks its foreign keys.
//!
//! There are two connections. The first runs what the user writes, one
//! statement at a time. The second is for looking things up (tables, related
//! rows): it's always read only, gives up after a few seconds, and so never
//! gets in the way of a query or an open transaction.
//!
//! Read only isn't decided by reading the SQL. The statement runs inside a
//! read-only transaction, and PostgreSQL refuses whatever writes.

use std::collections::HashMap;
use std::error::Error as _;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, future, pin_mut};
use native_tls::TlsConnector;
use postgres_native_tls::MakeTlsConnector;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_postgres::config::{Host, SslMode};
use tokio_postgres::error::ErrorPosition;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{AsyncMessage, CancelToken, Client, Config, SimpleQueryMessage};
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// Results stop here: nobody reads further, and the window has to hold them.
const MAX_ROWS: usize = 10_000;
const MAX_BYTES: usize = 32 * 1024 * 1024;
/// Longer values are cut.
const LONG: usize = 64 * 1024;
const BATCH: usize = 500;
const LOOK_UP_LIMIT: i64 = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Transaction {
    #[default]
    None,
    Open,
    /// A statement in it failed. It can only be rolled back.
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Trouble {
    #[default]
    Failed,
    ReadOnly,
    /// It writes to production: ask the user, then run it with `confirmed`.
    Confirm,
    Stopped,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlError {
    pub kind: Trouble,
    pub message: String,
    /// PostgreSQL's own detail and hint.
    pub help: Option<String>,
    /// Where in the statement, in characters from 1.
    pub position: Option<u32>,
    pub transaction: Transaction,
    #[serde(skip)]
    code: String,
}

impl std::fmt::Display for SqlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl SqlError {
    pub fn new(kind: Trouble, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), ..Self::default() }
    }
}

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

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub numeric: bool,
    /// The table and column it comes from, when it's not computed.
    pub table: Option<u32>,
    pub num: Option<i16>,
}

pub type Row = Vec<Option<String>>;

/// What a running query sends as it goes.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum Event {
    Columns(Vec<Column>),
    Rows(Vec<Row>),
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// Rows returned or changed.
    pub rows: u64,
    pub elapsed_ms: f64,
    /// There were more rows than are shown.
    pub truncated: bool,
    /// Some long values were cut.
    pub cut: bool,
    pub notices: Vec<String>,
    pub transaction: Transaction,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Schema {
    pub version: String,
    pub tables: Vec<Table>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Table {
    pub id: u32,
    pub schema: String,
    pub name: String,
    /// `table`, `view` or `foreign`.
    pub kind: &'static str,
    /// PostgreSQL's estimate, none before the table's first analyze.
    pub rows: Option<f64>,
    pub columns: Vec<TableColumn>,
    /// Numbers of the primary key's columns.
    pub key: Vec<i16>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TableColumn {
    pub num: i16,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// A foreign key.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub from: u32,
    pub from_columns: Vec<i16>,
    pub to: u32,
    pub to_columns: Vec<i16>,
    /// Finding the rows that point at one row is quick.
    pub indexed: bool,
}

/// Rows of `table` where these columns have these values.
#[derive(Clone, Debug, Deserialize)]
pub struct LookUp {
    pub table: u32,
    pub columns: Vec<i16>,
    pub values: Vec<String>,
    pub limit: i64,
}

struct Session {
    client: Client,
    transaction: Transaction,
}

type Notices = Arc<std::sync::Mutex<Vec<String>>>;

pub struct Postgres {
    config: Config,
    tls: MakeTlsConnector,
    /// Host, port and database.
    pub name: String,
    /// Writes need a yes from the user.
    production: bool,
    read_only: AtomicBool,
    main: Mutex<Session>,
    /// Stops what runs on `main`. Outside its lock, which a running query holds.
    cancel: std::sync::Mutex<CancelToken>,
    stopped: AtomicBool,
    side: Mutex<Option<Client>>,
    notices: Notices,
    schema: std::sync::Mutex<Arc<Schema>>,
}

/// Reads an address the way `psql` does. `require` and the default encrypt but
/// don't check who answers; `verify-ca` and `verify-full` do.
pub(crate) fn config(address: &str) -> std::result::Result<(Config, bool), String> {
    let mut url = Url::parse(address).map_err(|e| e.to_string())?;
    let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let mode = query.iter().find(|(k, _)| k == "sslmode").map_or("prefer", |(_, v)| v.as_str()).to_owned();
    let rest: Vec<_> = query.iter().filter(|(k, _)| k != "sslmode").collect();
    url.set_query(None);
    if !rest.is_empty() {
        url.query_pairs_mut().extend_pairs(rest);
    }
    let mut c = Config::from_str(url.as_str()).map_err(|e| e.source().map_or_else(|| e.to_string(), ToString::to_string))?;
    let (ssl, verify) = match mode.as_str() {
        "disable" => (SslMode::Disable, false),
        "allow" | "prefer" => (SslMode::Prefer, false),
        "require" => (SslMode::Require, false),
        "verify-ca" | "verify-full" => (SslMode::Require, true),
        other => return Err(format!("unknown sslmode {other}")),
    };
    c.ssl_mode(ssl).connect_timeout(CONNECT_TIMEOUT);
    if c.get_application_name().is_none() {
        c.application_name("NovaInsight");
    }
    if c.get_hosts().is_empty() {
        return Err("the host is missing".into());
    }
    Ok((c, verify))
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

async fn connect(config: &Config, tls: &MakeTlsConnector, notices: Notices) -> Result<Client> {
    let (client, mut connection) = tokio::time::timeout(CONNECT_TIMEOUT * 2, config.connect(tls.clone()))
        .await
        .map_err(|_| SqlError::new(Trouble::Failed, "The server didn’t answer in time."))??;
    tokio::spawn(async move {
        while let Some(message) = future::poll_fn(|cx| connection.poll_message(cx)).await {
            match message {
                Ok(AsyncMessage::Notice(n)) => {
                    let mut list = notices.lock().unwrap();
                    if list.len() < 100 {
                        list.push(format!("{}: {}", n.severity(), n.message()));
                    }
                }
                Ok(_) => {}
                // The client then reports itself closed.
                Err(_) => break,
            }
        }
    });
    Ok(client)
}

impl Postgres {
    pub async fn open(address: &str, production: bool, read_only: bool) -> Result<Self> {
        let (config, verify) = config(address).map_err(|e| SqlError::new(Trouble::Failed, format!("This address can’t be used: {e}.")))?;
        let tls = TlsConnector::builder().danger_accept_invalid_certs(!verify).danger_accept_invalid_hostnames(!verify).build().map_err(|e| SqlError::new(Trouble::Failed, e.to_string()))?;
        let tls = MakeTlsConnector::new(tls);
        let notices = Notices::default();
        let client = connect(&config, &tls, notices.clone()).await?;
        Ok(Self {
            name: name_of(&config),
            cancel: client.cancel_token().into(),
            main: Session { client, transaction: Transaction::None }.into(),
            config,
            tls,
            production,
            read_only: read_only.into(),
            stopped: false.into(),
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
    pub async fn stop(&self) -> Result<()> {
        self.stopped.store(true, Ordering::Relaxed);
        let token = self.cancel.lock().unwrap().clone();
        Ok(token.cancel_query(self.tls.clone()).await?)
    }

    /// Runs one statement. Rows arrive through `on` while it runs.
    pub async fn run(&self, sql: &str, confirmed: bool, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        let mut s = self.main.lock().await;
        self.stopped.store(false, Ordering::Relaxed);
        if s.client.is_closed() {
            let lost = s.transaction != Transaction::None;
            s.client = connect(&self.config, &self.tls, self.notices.clone()).await?;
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
        let ask = self.production && !confirmed;
        if inside && ask && !matches!(word.as_str(), "select" | "table" | "values" | "show" | "explain" | "commit" | "end" | "rollback" | "abort") {
            return Err(SqlError { transaction: s.transaction, ..SqlError::new(Trouble::Confirm, "This may write to production.") });
        }
        let guarded = !inside && !begins && (read_only || ask);
        if guarded {
            // Until a first query has run, a transaction may still be switched
            // to writing. The `select` closes that door.
            s.client.batch_execute("begin read only; select 1").await?;
        }
        let reads = read_only || matches!(word.as_str(), "select" | "table" | "values" | "show" | "explain");
        let r = self.stream(&s.client, sql, reads && !inside, on).await;
        if r.as_ref().is_ok_and(|(_, ended)| *ended) || self.stopped.load(Ordering::Relaxed) {
            // The cancel may arrive late. Let it hit this instead of the next query.
            let _ = s.client.batch_execute("select 1").await;
        }
        let r = r.map(|(outcome, _)| outcome);
        if guarded {
            s.client.batch_execute(if r.is_ok() { "commit" } else { "rollback" }).await?;
        } else {
            s.transaction = transaction(&s.client).await;
        }
        let notices = std::mem::take(&mut *self.notices.lock().unwrap());
        match r {
            Ok(o) => Ok(Outcome { notices, transaction: s.transaction, ..o }),
            Err(mut e) => {
                e.transaction = s.transaction;
                match e.code.as_str() {
                    // It writes, or it can't run inside a transaction at all, like VACUUM.
                    "25006" | "25001" if guarded && read_only => (e.kind, e.message, e.position) = (Trouble::ReadOnly, "This connection is read only. Allow edits first.".into(), None),
                    "25006" | "25001" if guarded => (e.kind, e.message, e.position) = (Trouble::Confirm, "This writes to production.".into(), None),
                    "57014" if self.stopped.load(Ordering::Relaxed) => (e.kind, e.message) = (Trouble::Stopped, "Stopped.".into()),
                    _ => {}
                }
                Err(e)
            }
        }
    }

    /// The result, and whether the query was ended early for being too long.
    async fn stream(&self, client: &Client, sql: &str, may_end: bool, mut on: impl FnMut(Event) + Send) -> Result<(Outcome, bool)> {
        let started = Instant::now();
        // Preparing tells the columns and where they come from. It also makes
        // sure there's only one statement.
        let statement = client.prepare(sql).await?;
        if !statement.params().is_empty() {
            return Err(SqlError::new(Trouble::Failed, "This query has parameters like $1. Put values in their place."));
        }
        let columns: Vec<Column> = statement
            .columns()
            .iter()
            .map(|c| Column { name: c.name().into(), kind: c.type_().name().into(), numeric: numeric(c.type_()), table: c.table_oid(), num: c.column_id() })
            .collect();
        if !columns.is_empty() {
            on(Event::Columns(columns.clone()));
        }
        // The simple protocol gives every value as PostgreSQL itself writes it.
        let stream = client.simple_query_raw(sql).await?;
        pin_mut!(stream);
        let mut out = Outcome::default();
        let (mut batch, mut sent, mut bytes, mut ended) = (Vec::new(), 0, 0, false);
        while let Some(message) = stream.next().await {
            match message {
                Ok(SimpleQueryMessage::Row(row)) => {
                    out.rows += 1;
                    if out.truncated {
                        continue;
                    }
                    if sent + batch.len() >= MAX_ROWS || bytes >= MAX_BYTES {
                        out.truncated = true;
                        if may_end {
                            ended = true;
                            let _ = client.cancel_token().cancel_query(self.tls.clone()).await;
                        }
                        continue;
                    }
                    let cells: Row = (0..row.len()).map(|i| row.get(i).map(|v| cut(v, &mut out.cut))).collect();
                    bytes += cells.iter().flatten().map(String::len).sum::<usize>();
                    batch.push(cells);
                    // The first rows go out right away.
                    if batch.len() >= if sent == 0 { 50 } else { BATCH } {
                        sent += batch.len();
                        on(Event::Rows(std::mem::take(&mut batch)));
                    }
                }
                Ok(SimpleQueryMessage::CommandComplete(n)) if columns.is_empty() => out.rows = n,
                Ok(_) => {}
                Err(e) if ended && e.code().is_some_and(|c| c.code() == "57014") => {}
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
        out.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok((out, ended))
    }

    async fn side(&self) -> Result<tokio::sync::MutexGuard<'_, Option<Client>>> {
        let mut side = self.side.lock().await;
        if side.as_ref().is_none_or(Client::is_closed) {
            let c = connect(&self.config, &self.tls, Notices::default()).await?;
            c.batch_execute("set default_transaction_read_only = on; set statement_timeout = '5s'").await?;
            *side = Some(c);
        }
        Ok(side)
    }

    /// Tables, views and foreign keys this user may see.
    pub async fn schema(&self) -> Result<Arc<Schema>> {
        let side = self.side().await?;
        let c = side.as_ref().expect("just connected");
        const SEEN: &str = "c.relkind in ('r','p','v','m','f') and n.nspname not in ('pg_catalog','information_schema') and n.nspname not like 'pg\\_%' and has_schema_privilege(n.oid, 'usage') and not c.relispartition";
        let (tables, columns, keys, links) = (
            format!("select c.oid, n.nspname::text, c.relname::text, c.relkind::text, c.reltuples::float8 from pg_class c join pg_namespace n on n.oid = c.relnamespace where {SEEN} order by n.nspname, c.relname"),
            format!("select a.attrelid, a.attnum, a.attname::text, format_type(a.atttypid, a.atttypmod) from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace where a.attnum > 0 and not a.attisdropped and {SEEN} order by a.attrelid, a.attnum"),
            "select conrelid, conkey from pg_constraint where contype = 'p'",
            // Partitions repeat their parent's foreign keys, hence conparentid.
            "select k.conrelid, k.conkey, k.confrelid, k.confkey, exists (select 1 from pg_index i where i.indrelid = k.conrelid and i.indisvalid and i.indpred is null and (i.indkey::int2[])[0:cardinality(k.conkey) - 1] @> k.conkey) from pg_constraint k where k.contype = 'f' and k.conparentid = 0 order by k.conname",
        );
        // The server's version comes along: `show` would need the other protocol.
        let version = "select split_part(current_setting('server_version'), ' ', 1)";
        let (t, a, k, l, v) = future::try_join5(c.query(&tables, &[]), c.query(&columns, &[]), c.query(keys, &[]), c.query(links, &[]), c.query_one(version, &[])).await?;
        let mut by: HashMap<u32, Vec<TableColumn>> = HashMap::new();
        for r in a {
            by.entry(r.get(0)).or_default().push(TableColumn { num: r.get(1), name: r.get(2), kind: r.get(3) });
        }
        let mut keys: HashMap<u32, Vec<i16>> = k.iter().map(|r| (r.get(0), r.get(1))).collect();
        let tables: Vec<Table> = t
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
            .collect();
        let seen = |id: u32| tables.iter().any(|t| t.id == id);
        let links = l
            .iter()
            .map(|r| Link { from: r.get(0), from_columns: r.get(1), to: r.get(2), to_columns: r.get(3), indexed: r.get(4) })
            .filter(|l| seen(l.from) && seen(l.to))
            .collect();
        let schema = Arc::new(Schema { version: v.get(0), tables, links });
        *self.schema.lock().unwrap() = schema.clone();
        Ok(schema)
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

impl Postgres {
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

/// Outside a transaction `now()` is the time of the statement itself.
async fn transaction(client: &Client) -> Transaction {
    match client.simple_query("select now() is distinct from statement_timestamp()").await {
        Ok(m) => {
            let open = m.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t")));
            if open { Transaction::Open } else { Transaction::None }
        }
        Err(e) if e.code().is_some_and(|c| c.code() == "25P02") => Transaction::Failed,
        Err(_) => Transaction::None,
    }
}

/// A value in the form the user saw it. PostgreSQL turns it into the column's type.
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

fn cut(v: &str, any: &mut bool) -> String {
    if v.len() <= LONG {
        return v.into();
    }
    *any = true;
    let end = (0..=LONG).rev().find(|i| v.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &v[..end])
}

/// The statement's first word, past comments and brackets, in lower case.
fn first_word(sql: &str) -> String {
    let mut s = sql.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    loop {
        s = if let Some(rest) = s.strip_prefix("--") {
            rest.split_once('\n').map_or("", |(_, r)| r)
        } else if let Some(rest) = s.strip_prefix("/*") {
            rest.split_once("*/").map_or("", |(_, r)| r)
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
        assert_eq!((name_of(&c).as_str(), c.get_user(), c.get_password(), c.get_ssl_mode(), verify), ("db.example:5433/shop", Some("ada"), Some(b"p@ss".as_slice()), SslMode::Require, true));
        let (c, verify) = config("postgresql://ada@localhost").unwrap();
        assert_eq!((name_of(&c).as_str(), c.get_ssl_mode(), verify), ("localhost:5432/ada", SslMode::Prefer, false));
        assert!(config("postgres://h/db?sslmode=maybe").is_err() && config("postgres://h/db?nonsense=1").is_err());
    }

    #[test]
    fn finds_the_first_word() {
        for (sql, word) in [("SELECT 1", "select"), ("-- x\n /* y */ (Update t", "update"), ("", ""), ("-- only", "")] {
            assert_eq!(first_word(sql), word, "{sql}");
        }
    }
}
