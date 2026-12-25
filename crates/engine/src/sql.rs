//! What the SQL databases have in common: the shape of results, tables and
//! errors, and one type that is any of them.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::postgres::Postgres;
use crate::sqlserver::SqlServer;

/// Results stop here: nobody reads further, and the window has to hold them.
pub(crate) const MAX_ROWS: usize = 10_000;
pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;
/// Longer values are cut.
pub(crate) const LONG: usize = 64 * 1024;
pub(crate) const BATCH: usize = 500;
pub(crate) const LOOK_UP_LIMIT: i64 = 50;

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

    pub async fn stop(&self) -> Result<()> {
        either!(self, db => db.stop().await)
    }

    pub async fn run(&self, sql: &str, confirmed: bool, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        either!(self, db => db.run(sql, confirmed, on).await)
    }

    pub async fn schema(&self) -> Result<Arc<Schema>> {
        either!(self, db => db.schema().await)
    }

    pub async fn look_up(&self, l: &LookUp) -> Result<Vec<Row>> {
        either!(self, db => db.look_up(l).await)
    }

    pub async fn names(&self, table: u32, key: i16, show: i16, values: Vec<String>) -> Result<Vec<(String, Option<String>)>> {
        either!(self, db => db.names(table, key, show, values).await)
    }
}

pub(crate) fn cut(v: &str, any: &mut bool) -> String {
    if v.len() <= LONG {
        return v.into();
    }
    *any = true;
    let end = (0..=LONG).rev().find(|i| v.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &v[..end])
}
