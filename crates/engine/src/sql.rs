//! What the SQL databases have in common: the shape of results, tables and
//! errors, and one type that is any of them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};
use tokio::time::{sleep, timeout};

use crate::postgres::Postgres;
use crate::sqlserver::SqlServer;

/// Results stop here: nobody reads further, and the window has to hold them.
pub(crate) const MAX_ROWS: usize = 10_000;
pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;
/// Longer values are cut.
pub(crate) const LONG: usize = 64 * 1024;
pub(crate) const BATCH: usize = 500;
/// A batch for a file also ends here, since its values can be of any length.
pub(crate) const BATCH_BYTES: usize = 1024 * 1024;
pub(crate) const LOOK_UP_LIMIT: i64 = 50;
/// What a cell takes besides its text. Counted, or a table with a thousand
/// empty columns would look small.
const CELL: usize = 24;
/// A database can have more tables than anyone can use from a list.
pub(crate) const MAX_TABLES: usize = 20_000;
pub(crate) const MAX_COLUMNS: usize = 200_000;
/// How long the server gets to stop a query before its connection is closed.
const GRACE: Duration = Duration::from_secs(10);
/// A query may make the app grow by this much. Results stop far below it, but
/// the drivers read a whole row, however big, before we see it.
const MAX_GROWTH: usize = 256 * 1024 * 1024;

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
    /// It ran into the time limit.
    TimedOut,
    /// It took too much memory.
    TooBig,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlError {
    pub kind: Trouble,
    pub message: String,
    /// The server's own detail and hint.
    pub help: Option<String>,
    /// Where in what was run, in characters from 1.
    pub position: Option<u32>,
    pub transaction: Transaction,
    #[serde(skip)]
    pub(crate) code: String,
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
    /// It returned columns, even if no rows.
    pub has_columns: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Schema {
    pub version: String,
    /// The database these are in.
    pub database: String,
    /// Every schema this user may use, with or without tables.
    pub schemas: Vec<Namespace>,
    pub tables: Vec<Table>,
    pub links: Vec<Link>,
    /// There are more tables or columns than these.
    pub more: bool,
}

impl Schema {
    /// Puts these in place of the tables known for one schema.
    pub(crate) fn replace(&mut self, schema: &str, tables: &[Table]) {
        self.tables.retain(|t| t.schema != schema);
        self.tables.extend_from_slice(tables);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Namespace {
    pub name: String,
    /// The server's own, like `pg_catalog` or `sys`. Its tables are read when asked for.
    pub system: bool,
}

/// A database on the same server.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DatabaseName {
    pub name: String,
    /// The one this connection is in.
    pub current: bool,
    /// This user may connect to it.
    pub open: bool,
    /// The server's own, like `master`.
    pub system: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Table {
    pub id: u32,
    pub schema: String,
    pub name: String,
    /// `table`, `view` or `foreign`.
    pub kind: &'static str,
    /// The server's estimate, none when it has none yet.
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

type Result<T> = std::result::Result<T, SqlError>;

pub enum Database {
    Postgres(Box<Postgres>),
    SqlServer(Box<SqlServer>),
}

/// The same call on whichever it is.
macro_rules! either {
    ($self:ident, $db:ident => $call:expr) => {
        match $self {
            Database::Postgres($db) => $call,
            Database::SqlServer($db) => $call,
        }
    };
}

impl Database {
    pub async fn open(address: &str, production: bool, read_only: bool) -> Result<Self> {
        Ok(if crate::address::is_postgres(address) {
            Self::Postgres(Box::new(Postgres::open(address, production, read_only).await?))
        } else {
            Self::SqlServer(Box::new(SqlServer::open(address, production, read_only).await?))
        })
    }

    /// Host, port and database.
    pub fn name(&self) -> &str {
        either!(self, db => &db.name)
    }

    pub async fn set_read_only(&self, on: bool) -> Result<()> {
        either!(self, db => db.set_read_only(on).await)
    }

    /// Stops the running query, if there is one.
    pub fn stop(&self) {
        either!(self, db => db.stop());
    }

    pub async fn run(&self, sql: &str, confirmed: bool, limit: Duration, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        either!(self, db => db.run(sql, confirmed, limit, on).await)
    }

    /// Runs a query that only reads, without an end to its rows or values.
    pub(crate) async fn read_all(&self, sql: &str, limit: Duration, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        either!(self, db => run(&**db, sql, How::Export, limit, on).await)
    }

    pub async fn schema(&self) -> Result<Arc<Schema>> {
        either!(self, db => db.schema().await)
    }

    /// Every database on this server, also those this user can't open.
    pub async fn databases(&self) -> Result<Vec<DatabaseName>> {
        either!(self, db => db.databases().await)
    }

    /// The tables and views of one schema, which can be the server's own.
    pub async fn tables_in(&self, schema: &str) -> Result<Vec<Table>> {
        either!(self, db => db.tables_in(schema).await)
    }

    /// How the server would run `sql`, without running it: JSON from
    /// PostgreSQL, XML from SQL Server. The window reads both.
    pub async fn plan(&self, sql: &str) -> Result<String> {
        either!(self, db => db.plan(sql).await)
    }

    pub async fn look_up(&self, l: &LookUp) -> Result<Vec<Row>> {
        either!(self, db => db.look_up(l).await)
    }

    pub async fn names(&self, table: u32, key: i16, show: i16, values: Vec<String>) -> Result<Vec<(String, Option<String>)>> {
        either!(self, db => db.names(table, key, show, values).await)
    }
}

/// What a query is run for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum How {
    /// To show. What writes to production comes back as [`Trouble::Confirm`].
    Show,
    /// The same, after the user said yes.
    Confirmed,
    /// Every row and every value whole, for a file. It has run before, so it
    /// may only read, whatever the connection allows.
    Export,
}

pub(crate) fn only_reads_export() -> SqlError {
    SqlError { help: Some("An export runs the query again, so it can’t be one that changes something.".into()), ..SqlError::new(Trouble::Failed, "Only queries that just read can be exported.") }
}

/// What [`run`] needs from a database.
pub(crate) trait Engine {
    fn runner(&self) -> &Runner;
    async fn attempt(&self, sql: &str, how: How, on: impl FnMut(Event) + Send) -> Result<Outcome>;
    /// Asks the server to stop what `attempt` runs.
    async fn cancel(&self);
    /// Makes sure a cancel that's still on its way can't hit the next query.
    async fn settle(&self);
    /// Closes the connection. The next query opens a new one.
    async fn abandon(&self);
}

#[derive(Default)]
pub(crate) struct Runner {
    /// Held while something runs.
    turn: Mutex<()>,
    asked: AtomicBool,
    wake: Notify,
}

impl Runner {
    pub fn stop(&self) {
        self.asked.store(true, Ordering::Relaxed);
        self.wake.notify_waiters();
    }

    /// To ask right before something goes to the server.
    pub fn go_on(&self) -> Result<()> {
        if self.asked.load(Ordering::Relaxed) { Err(SqlError::new(Trouble::Stopped, "Stopped.")) } else { Ok(()) }
    }
}

/// Runs a query until it's done, the user stops it, or it hits a limit. It ends
/// then, whatever the server does.
pub(crate) async fn run<E: Engine>(db: &E, sql: &str, how: How, limit: Duration, on: impl FnMut(Event) + Send) -> Result<Outcome> {
    let runner = db.runner();
    let _turn = runner.turn.lock().await;
    runner.asked.store(false, Ordering::Relaxed);
    let mut wake = std::pin::pin!(runner.wake.notified());
    wake.as_mut().enable();
    let before = memory();
    let grown = async {
        while memory() < before + MAX_GROWTH {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let mut work = Box::pin(db.attempt(sql, how, on));
    let why = tokio::select! {
        r = &mut work => return r,
        () = wake => Trouble::Stopped,
        () = sleep(limit) => Trouble::TimedOut,
        () = grown => Trouble::TooBig,
    };
    runner.asked.store(true, Ordering::Relaxed);
    let message = match why {
        Trouble::TimedOut => "Stopped at the time limit.",
        Trouble::TooBig => "Stopped, because this took too much memory. Select fewer or shorter values.",
        _ => "Stopped.",
    };
    // With the memory full there's no time to be polite.
    if why != Trouble::TooBig {
        // Again and again: the first can come before the query does.
        let nag = async {
            loop {
                let _ = timeout(GRACE / 2, db.cancel()).await;
                sleep(Duration::from_secs(1)).await;
            }
        };
        let ended = tokio::select! {
            r = &mut work => Some(r),
            () = nag => None,
            () = sleep(GRACE) => None,
        };
        if let Some(r) = ended {
            drop(work);
            let _ = timeout(GRACE, db.settle()).await;
            return r.map_err(|e| if e.kind == Trouble::Failed { SqlError { transaction: e.transaction, ..SqlError::new(why, message) } } else { e });
        }
    }
    drop(work);
    db.abandon().await;
    let _ = timeout(Duration::from_secs(2), db.cancel()).await;
    Err(SqlError { help: Some("The connection was closed to do that. An open transaction is rolled back.".into()), ..SqlError::new(why, message) })
}

/// What this app takes of the computer's memory.
fn memory() -> usize {
    // On Windows the first number shrinks when the system is short of memory.
    memory_stats::memory_stats().map_or(0, |m| if cfg!(windows) { m.virtual_mem } else { m.physical_mem })
}

/// What a row counts towards [`MAX_BYTES`].
pub(crate) fn size(row: &Row) -> usize {
    row.iter().map(|v| CELL + v.as_ref().map_or(0, String::len)).sum()
}

pub(crate) fn cut(v: &str, any: &mut bool) -> String {
    if v.len() <= LONG {
        return v.into();
    }
    *any = true;
    let end = (0..=LONG).rev().find(|i| v.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &v[..end])
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// A server that sends without end and never listens.
    #[derive(Default)]
    struct Deaf {
        runner: Runner,
        sends: usize,
        /// Bytes a running `attempt` holds.
        held: AtomicUsize,
        abandoned: AtomicBool,
    }

    /// What `attempt` has read so far. It takes itself off the count when it's
    /// freed, so a test sees that without asking the system.
    struct Kept<'a>(Vec<Vec<u8>>, &'a AtomicUsize);

    impl Drop for Kept<'_> {
        fn drop(&mut self) {
            self.1.fetch_sub(self.0.iter().map(Vec::len).sum(), Ordering::Relaxed);
        }
    }

    impl Engine for Deaf {
        fn runner(&self) -> &Runner {
            &self.runner
        }

        async fn attempt(&self, _: &str, _: How, _: impl FnMut(Event) + Send) -> Result<Outcome> {
            let mut kept = Kept(Vec::new(), &self.held);
            loop {
                kept.0.push(vec![1u8; self.sends]);
                self.held.fetch_add(self.sends, Ordering::Relaxed);
                sleep(Duration::from_millis(20)).await;
            }
        }

        async fn cancel(&self) {}
        async fn settle(&self) {}
        async fn abandon(&self) {
            self.abandoned.store(true, Ordering::Relaxed);
        }
    }

    // One test, because memory is measured for the whole process.
    #[tokio::test]
    async fn ends_whatever_the_server_does() {
        let db = Deaf { sends: 16 << 20, ..Deaf::default() };
        let e = run(&db, "", How::Show, Duration::from_secs(30), |_| {}).await.unwrap_err();
        assert_eq!(e.kind, Trouble::TooBig);
        assert!(db.abandoned.load(Ordering::Relaxed));
        // Counted here, not measured: macOS keeps freed memory for the next
        // use, so the system's number stays up.
        assert_eq!(db.held.load(Ordering::Relaxed), 0, "it's let go");

        tokio::time::pause();
        let db = Deaf::default();
        let (r, ()) = tokio::join!(run(&db, "", How::Show, Duration::from_secs(300), |_| {}), async {
            sleep(Duration::from_secs(1)).await;
            db.runner.stop();
        });
        assert_eq!(r.unwrap_err().kind, Trouble::Stopped);
        assert!(db.abandoned.load(Ordering::Relaxed));
        let t = tokio::time::Instant::now();
        assert_eq!(run(&db, "", How::Show, Duration::from_secs(300), |_| {}).await.unwrap_err().kind, Trouble::TimedOut);
        assert_eq!(t.elapsed().as_secs(), 310);
    }
}
