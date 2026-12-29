//! Runs T-SQL on SQL Server and walks its foreign keys.
//!
//! Two connections, like for PostgreSQL. The second one looks things up. It
//! reads uncommitted data, so it never waits for locks, not even for those of
//! the user's own open transaction.
//!
//! SQL Server has no read-only transactions. What may run on a read-only
//! connection is decided by reading the SQL: only what is certain to just read.
//! It then runs in a transaction that's always rolled back, in case this file
//! is wrong about something.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mssql_tds::connection::client_context::{ClientContext, TdsAuthenticationMethod};
use mssql_tds::connection::tds_client::{ExecuteOptions, ResultSet, StatementResult, TdsClient};
use mssql_tds::connection_provider::tds_connection_provider::TdsConnectionProvider;
use mssql_tds::core::{CancelHandle, EncryptionSetting};
use mssql_tds::datatypes::column_values::{ColumnValues, SqlTime};
use mssql_tds::datatypes::sql_string::SqlString;
use mssql_tds::datatypes::sql_vector::VectorData;
use mssql_tds::datatypes::sqldatatypes::TdsDataType;
use mssql_tds::datatypes::sqltypes::SqlType;
use mssql_tds::error::Error;
use mssql_tds::message::parameters::rpc_parameters::{RpcParameter, StatusFlags};
use percent_encoding::percent_decode_str;
use tokio::sync::Mutex;
use url::Url;

use crate::address::Way;
use crate::sql::{BATCH, BATCH_BYTES, Column, DatabaseName, Engine, Event, How, LONG, LOOK_UP_LIMIT, Link, LookUp, MAX_BYTES, MAX_COLUMNS, MAX_ROWS, MAX_TABLES, Namespace, Outcome, Row, Runner, Schema, SqlError, Table, TableColumn, Transaction, Trouble, cut, only_reads_export, size};

type Result<T> = std::result::Result<T, SqlError>;

const LOOK_UP_SECONDS: u32 = 5;
/// A statement with many joins can take the server a while to plan.
const PLAN_SECONDS: u32 = 30;

impl From<Error> for SqlError {
    fn from(e: Error) -> Self {
        let message = match &e {
            // The first is the cause. Later ones say things like "The statement has been terminated."
            Error::SqlServerError { diagnostics } => match diagnostics.errors.first() {
                Some(e) => return Self { message: e.message.clone(), code: e.number.to_string(), ..Self::default() },
                None => e.to_string(),
            },
            _ => e.to_string(),
        };
        Self::new(Trouble::Failed, message)
    }
}

/// Where an address leads, and how to sign in there.
#[derive(PartialEq)]
pub(crate) struct Target {
    /// As the driver wants it.
    source: String,
    host: String,
    port: Option<u16>,
    user: Option<String>,
    password: Option<String>,
    database: String,
    encryption: EncryptionSetting,
    trust: bool,
    /// A file with the one certificate to accept.
    certificate: Option<String>,
}

/// Without the password, so it can't end up in a log.
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Taken apart, so a new field can't be forgotten here.
        let Self { source, host, port, user, password, database, encryption, trust, certificate } = self;
        f.debug_struct("Target")
            .field("source", source)
            .field("host", host)
            .field("port", port)
            .field("user", user)
            .field("password", &crate::address::hidden(password))
            .field("database", database)
            .field("encryption", encryption)
            .field("trust", trust)
            .field("certificate", certificate)
            .finish()
    }
}

impl Target {
    pub(crate) fn safety(&self) -> (bool, Way) {
        let way = match &self.encryption {
            EncryptionSetting::PreferOff => Way::Open,
            _ if self.trust => Way::Unchecked,
            _ => Way::Checked,
        };
        (crate::address::is_local(&self.host), way)
    }
}

/// `sqlserver://user:password@host:1433/database?encrypt=&trustServerCertificate=&serverCertificate=&instance=`.
/// Without a user, it signs in as whoever is signed in to this computer.
pub(crate) fn target(address: &str) -> std::result::Result<Target, String> {
    let url = Url::parse(address).map_err(|e| e.to_string())?;
    let plain = |t: &str| percent_decode_str(t).decode_utf8().map(|t| t.into_owned()).map_err(|_| "it holds characters that aren’t text".to_owned());
    let host = plain(url.host_str().filter(|h| !h.is_empty()).ok_or("the host is missing")?)?;
    let (mut encryption, mut trust, mut instance, mut certificate) = (EncryptionSetting::On, false, None, None);
    for (k, v) in url.query_pairs() {
        let v = v.trim();
        match (k.to_lowercase().as_str(), v.to_lowercase().as_str()) {
            ("encrypt", "true" | "yes" | "mandatory") => encryption = EncryptionSetting::On,
            ("encrypt", "strict") => encryption = EncryptionSetting::Strict,
            ("encrypt", "false" | "no" | "optional") => encryption = EncryptionSetting::PreferOff,
            ("trustservercertificate", "true" | "yes") => trust = true,
            ("trustservercertificate", "false" | "no") => trust = false,
            ("servercertificate", _) if !v.is_empty() => certificate = Some(v.to_owned()),
            ("instance", _) if !v.is_empty() => instance = Some(v.to_owned()),
            // Not its value, which could be a password.
            (k, _) => return Err(format!("the setting {k} isn’t known, or its value isn’t")),
        }
    }
    if host.contains([',', '\\', ';']) || instance.as_ref().is_some_and(|i| i.contains([',', '\\', ';'])) {
        return Err("the host isn’t valid".into());
    }
    let port = url.port();
    let bare = host.trim_matches(['[', ']']);
    let source = match (&instance, port) {
        // The server's browser service knows the port of a named instance.
        (Some(i), None) => format!("tcp:{bare}\\{i}"),
        (_, port) => format!("tcp:{bare},{}", port.unwrap_or(1433)),
    };
    let some = |t: &str| if t.is_empty() { Ok(None) } else { plain(t).map(Some) };
    Ok(Target { source, port, user: some(url.username())?, password: url.password().map(plain).transpose()?, database: plain(url.path().trim_matches('/'))?, encryption, trust, certificate, host })
}

/// Turns `Server=…;Database=…;User Id=…` into an address. None when it isn't one,
/// or when it asks for something that would be lost.
pub(crate) fn from_connection_string(text: &str) -> Option<String> {
    let mut parts: Vec<(String, String)> = Vec::new();
    let mut rest = text;
    while let Some((key, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let value;
        // A quoted value may hold semicolons. Its quotes are doubled inside.
        (value, rest) = if let Some(q) = after.chars().next().filter(|c| matches!(c, '\'' | '"')) {
            let mut v = String::new();
            let mut it = after.char_indices().skip(1).peekable();
            let end = loop {
                let (i, c) = it.next()?;
                if c != q {
                    v.push(c);
                } else if it.peek().is_some_and(|(_, c)| *c == q) {
                    it.next();
                    v.push(q);
                } else {
                    break i + 1;
                }
            };
            (v, after[end..].trim_start().strip_prefix(';').unwrap_or(&after[end..]))
        } else {
            let (v, r) = after.split_once(';').unwrap_or((after, ""));
            (v.trim().to_owned(), r)
        };
        parts.push((key.trim().to_lowercase(), value));
    }
    let get = |names: &[&str]| parts.iter().rev().find(|(k, _)| names.contains(&k.as_str())).map(|(_, v)| v.as_str());
    if text.contains("://") || get(&["authentication", "attachdbfilename"]).is_some() {
        return None;
    }
    let server = get(&["server", "data source", "address", "addr", "network address"])?;
    let server = server.strip_prefix("tcp:").unwrap_or(server);
    let (server, port) = server.split_once(',').map_or((server, None), |(s, p)| (s, Some(p.trim())));
    let (host, instance) = server.split_once('\\').map_or((server, None), |(h, i)| (h, Some(i)));
    let host = match host.trim() {
        "." | "(local)" => "localhost",
        h => h,
    };
    let mut url = Url::parse(&format!("sqlserver://{host}/")).ok()?;
    if let Some(p) = port {
        url.set_port(Some(p.parse().ok()?)).ok()?;
    }
    let windows = get(&["integrated security", "trusted_connection"]).is_some_and(|v| matches!(v.to_lowercase().as_str(), "true" | "yes" | "sspi"));
    if !windows {
        url.set_username(get(&["user id", "uid", "user"])?).ok()?;
        url.set_password(get(&["password", "pwd"])).ok()?;
    }
    url.set_path(get(&["database", "initial catalog"]).unwrap_or(""));
    for (name, value) in [("encrypt", get(&["encrypt"])), ("trustServerCertificate", get(&["trustservercertificate", "trust server certificate"])), ("serverCertificate", get(&["servercertificate", "server certificate"])), ("instance", instance)] {
        if let Some(v) = value {
            url.query_pairs_mut().append_pair(name, v);
        }
    }
    Some(url.into())
}

/// The server cuts longer values, before they take our memory.
fn shown_text() -> String {
    format!("set textsize {}", LONG * 2 + 2)
}

async fn connect(t: &Target) -> Result<TdsClient> {
    let mut c = ClientContext::default();
    c.application_name = "NovaInsight".into();
    c.database.clone_from(&t.database);
    match &t.user {
        Some(user) => {
            c.user_name.clone_from(user);
            c.password = t.password.clone().unwrap_or_default();
        }
        None => c.tds_authentication_method = TdsAuthenticationMethod::SSPI,
    }
    c.connect_timeout = 8;
    c.login_timeout = Some(16);
    // It would come back without the open transaction, and without saying so.
    c.connect_retry_count = 0;
    c.encryption_options.mode = t.encryption;
    c.encryption_options.trust_server_certificate = t.trust;
    if let Some(path) = &t.certificate {
        crate::tls::read(path).map_err(|e| SqlError::new(Trouble::Failed, e))?;
        c.encryption_options.server_certificate = Some(path.into());
    }
    let mut client = TdsConnectionProvider {}.create_client(c, &t.source, None).await.map_err(|e| {
        let tls = matches!(e, Error::TlsError(_) | Error::TlsHandshakeError { .. }) || e.to_string().to_lowercase().contains("certificate");
        let mut e = SqlError::from(e);
        if tls && !t.trust {
            e.help = Some("If this server has no certificate your computer trusts, add ?serverCertificate= and the path of its certificate to the address. Or add ?trustServerCertificate=true: the connection is then encrypted, but nobody checks that it’s the right server.".into());
        }
        e
    })?;
    // Long values stop just past where they would be cut.
    fetch(&mut client, shown_text(), &[], None).await?;
    Ok(client)
}

fn notices(client: &mut TdsClient, list: &mut Vec<String>) {
    // These two only say that the database or language changed.
    let new = client.take_info_messages().into_iter().filter(|m| !matches!(m.number, 5701 | 5703));
    list.extend(new.take(100 - list.len().min(100)).map(|m| m.message));
}

/// Runs something of our own and returns its rows. Values are `@p0`, `@p1` and so on.
async fn fetch(client: &mut TdsClient, sql: String, values: &[String], timeout: Option<u32>) -> std::result::Result<Vec<Row>, Error> {
    let options = ExecuteOptions { timeout, ..ExecuteOptions::default() };
    let mut at = if values.is_empty() {
        client.execute(sql, options).await?
    } else {
        let values = values.iter().enumerate().map(|(i, v)| RpcParameter::new(Some(format!("@p{i}")), StatusFlags::NONE, SqlType::NVarcharMax(Some(SqlString::from_utf8_string(v.clone()))))).collect();
        client.execute_sp_executesql(sql, values, options).await?
    };
    let mut rows = Vec::new();
    loop {
        match at {
            StatementResult::Rows => {
                while let Some(r) = client.next_row().await? {
                    rows.push(r.iter().map(|v| text(v, LONG).map(|v| cut(&v, &mut false))).collect());
                }
            }
            StatementResult::NoRows { .. } => {}
            StatementResult::End => break,
        }
        at = client.advance().await?;
    }
    client.close_query().await?;
    Ok(rows)
}

/// "SHOWPLAN permission denied in database", with what to do about it.
fn no_permission(e: Error) -> SqlError {
    let mut e = SqlError::from(e);
    if e.code == "262" {
        e.help = Some("Seeing plans is a permission of its own on SQL Server: grant showplan to this user.".into());
    }
    e
}

/// The first value of every row, whole however long: a plan can't be cut.
async fn first_cells(client: &mut TdsClient, sql: String, seconds: u32) -> std::result::Result<Vec<String>, Error> {
    let mut at = client.execute(sql, ExecuteOptions { timeout: Some(seconds), ..ExecuteOptions::default() }).await?;
    let mut cells = Vec::new();
    loop {
        match at {
            StatementResult::Rows => {
                while let Some(r) = client.next_row().await? {
                    cells.extend(r.first().and_then(|v| text(v, usize::MAX)));
                }
            }
            StatementResult::NoRows { .. } => {}
            StatementResult::End => break,
        }
        at = client.advance().await?;
    }
    client.close_query().await?;
    Ok(cells)
}

/// Signs in, asks which version the server is, and leaves again.
pub(crate) async fn version(address: &str) -> Result<String> {
    let target = target(address).map_err(|e| SqlError::new(Trouble::Failed, format!("This address can’t be used: {e}.")))?;
    let mut client = connect(&target).await?;
    let rows = fetch(&mut client, "select cast(serverproperty('ProductVersion') as nvarchar(40))".into(), &[], Some(5)).await?;
    Ok(rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()).unwrap_or_default())
}

/// A connection that belongs to nobody else, for Doctor. It reads uncommitted
/// data, waits two seconds for a lock at most and loses any deadlock, so it
/// holds nobody up.
pub(crate) struct Alone {
    target: Target,
    client: Option<TdsClient>,
}

/// Why `Alone` has no rows to give.
pub(crate) enum Refusal {
    /// The server's own error, by its number.
    Server { number: String, message: String },
    TookTooLong,
    Lost(SqlError),
}

impl Alone {
    pub(crate) async fn open(address: &str) -> Result<Self> {
        let target = target(address).map_err(|e| SqlError::new(Trouble::Failed, format!("This address can’t be used: {e}.")))?;
        let mut alone = Self { target, client: None };
        alone.client().await?;
        Ok(alone)
    }

    async fn client(&mut self) -> Result<&mut TdsClient> {
        if self.client.as_ref().is_none_or(TdsClient::is_connection_dead) {
            let mut c = connect(&self.target).await?;
            fetch(&mut c, "set transaction isolation level read uncommitted; set lock_timeout 2000; set deadlock_priority low".into(), &[], None).await?;
            self.client = Some(c);
        }
        Ok(self.client.as_mut().expect("just connected"))
    }

    /// Rows as text. The server stops it after `seconds`.
    pub(crate) async fn ask(&mut self, sql: &str, seconds: u32) -> std::result::Result<Vec<Row>, Refusal> {
        let r = match self.client().await {
            Ok(client) => fetch(client, sql.into(), &[], Some(seconds)).await,
            Err(e) => return Err(Refusal::Lost(e)),
        };
        match r {
            Ok(rows) => Ok(rows),
            Err(Error::SqlServerError { diagnostics }) if !diagnostics.errors.is_empty() => {
                let first = &diagnostics.errors[0];
                Err(Refusal::Server { number: first.number.to_string(), message: first.message.clone() })
            }
            Err(e) => {
                // It may still be in the middle of something: the next question gets a new connection.
                self.client = None;
                Err(if matches!(e, Error::TimeoutError(_)) { Refusal::TookTooLong } else { Refusal::Lost(e.into()) })
            }
        }
    }
}

struct Session {
    /// None once it had to be abandoned.
    client: Option<TdsClient>,
    transaction: Transaction,
}

pub struct SqlServer {
    target: Target,
    /// Host, port and database.
    pub name: String,
    database: String,
    production: bool,
    read_only: AtomicBool,
    main: Mutex<Session>,
    /// Stops what runs on `main`.
    cancel: std::sync::Mutex<Option<Arc<CancelHandle>>>,
    runner: Runner,
    side: Mutex<Option<TdsClient>>,
    /// Only plans what it's sent. Opened when the first plan is asked for.
    plans: Mutex<Option<TdsClient>>,
    schema: std::sync::Mutex<Arc<Schema>>,
}

impl Engine for SqlServer {
    fn runner(&self) -> &Runner {
        &self.runner
    }

    async fn attempt(&self, sql: &str, how: How, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        self.attempt(sql, how, on).await
    }

    async fn cancel(&self) {
        if let Some(c) = &*self.cancel.lock().unwrap() {
            c.cancel();
        }
    }

    /// The driver waits for the server's word that it stopped.
    async fn settle(&self) {}

    async fn abandon(&self) {
        *self.main.lock().await = Session { client: None, transaction: Transaction::None };
    }
}

impl SqlServer {
    pub async fn open(address: &str, production: bool, read_only: bool) -> Result<Self> {
        let target = target(address).map_err(|e| SqlError::new(Trouble::Failed, format!("This address can’t be used: {e}.")))?;
        let client = connect(&target).await?;
        let database = client.database().to_owned();
        let place = target.source.trim_start_matches("tcp:").replace(',', ":");
        Ok(Self {
            name: format!("{place}/{database}"),
            database,
            target,
            production,
            read_only: read_only.into(),
            main: Session { client: Some(client), transaction: Transaction::None }.into(),
            cancel: std::sync::Mutex::default(),
            runner: Runner::default(),
            side: Mutex::default(),
            plans: Mutex::default(),
            schema: std::sync::Mutex::default(),
        })
    }

    /// Refuses while a transaction is open: it could go on writing.
    pub async fn set_read_only(&self, on: bool) -> Result<()> {
        let s = self.main.lock().await;
        if on && s.transaction != Transaction::None && !s.client.as_ref().is_none_or(TdsClient::is_connection_dead) {
            return Err(SqlError::new(Trouble::Failed, "A transaction is open. Commit it or roll it back first."));
        }
        self.read_only.store(on, Ordering::Relaxed);
        Ok(())
    }

    /// Stops the running query, if there is one.
    pub fn stop(&self) {
        self.runner.stop();
    }

    /// Runs one batch. Rows arrive through `on` while it runs. When it returns
    /// several results, each starts with its own columns.
    pub async fn run(&self, sql: &str, confirmed: bool, limit: Duration, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        crate::sql::run(self, sql, if confirmed { How::Confirmed } else { How::Show }, limit, on).await
    }

    async fn attempt(&self, sql: &str, how: How, on: impl FnMut(Event) + Send) -> Result<Outcome> {
        let s = &mut *self.main.lock().await;
        if s.client.as_ref().is_none_or(TdsClient::is_connection_dead) {
            let lost = s.transaction != Transaction::None;
            s.client = Some(connect(&self.target).await?);
            s.transaction = Transaction::None;
            if lost {
                return Err(SqlError::new(Trouble::Failed, "The connection was lost, and the open transaction with it. Nothing from that transaction was kept."));
            }
        }
        let client = s.client.as_mut().expect("just connected");
        let words = words(sql);
        let reads = words.as_deref().is_some_and(only_reads);
        let read_only = self.read_only.load(Ordering::Relaxed);
        let export = how == How::Export;
        if export && !reads {
            return Err(SqlError { transaction: s.transaction, ..only_reads_export() });
        }
        if read_only && !reads {
            return Err(SqlError { help: Some("SQL Server can’t refuse writes by itself, so only plain SELECT statements run here.".into()), ..SqlError::new(Trouble::ReadOnly, "This connection is read only. Allow edits first.") });
        }
        if self.production && how == How::Show && !reads && !words.as_deref().is_some_and(only_transaction) {
            return Err(SqlError { transaction: s.transaction, ..SqlError::new(Trouble::Confirm, "This may write to production.") });
        }
        let cancel = Arc::new(CancelHandle::new());
        *self.cancel.lock().unwrap() = Some(cancel.clone());
        let sources = if reads && !export { self.sources(client, sql).await } else { Vec::new() };
        // Also on production, for what wasn't confirmed: should a write look like
        // a read to this file, it's undone.
        let undo = match s.transaction {
            _ if !reads || !(read_only || export || self.production && how == How::Show) => None,
            Transaction::None => Some(("begin tran", "if @@trancount > 0 rollback")),
            // What the user wrote before stays.
            Transaction::Open => Some(("save tran novainsight", "if xact_state() = 1 rollback tran novainsight")),
            Transaction::Failed => None,
        };
        if export {
            fetch(client, "set textsize -1".into(), &[], None).await?;
        }
        if let Some((begin, _)) = undo {
            fetch(client, begin.into(), &[], None).await?;
        }
        let r = match self.runner.go_on() {
            // Ended early, the statements that follow wouldn't run.
            Ok(()) => self.stream(client, sql, reads && words.as_deref().is_some_and(is_single), export, &sources, &cancel, on).await,
            Err(_) => Err(Error::OperationCancelledError("stopped".into())),
        };
        *self.cancel.lock().unwrap() = None;
        if let Some((_, end)) = undo.filter(|_| !client.is_connection_dead()) {
            fetch(client, end.into(), &[], None).await?;
        }
        if export && !client.is_connection_dead() {
            fetch(client, shown_text(), &[], None).await?;
        }
        if !client.is_connection_dead() {
            let state = fetch(client, "select @@trancount, xact_state()".into(), &[], None).await.unwrap_or_default();
            s.transaction = match state.first().map(Vec::as_slice) {
                Some([_, Some(x)]) if x == "-1" => Transaction::Failed,
                Some([Some(n), _]) if n != "0" => Transaction::Open,
                _ => Transaction::None,
            };
        }
        match r {
            Ok(o) => Ok(Outcome { transaction: s.transaction, ..o }),
            Err(e) => {
                let position = if let Error::SqlServerError { diagnostics } = &e { diagnostics.errors.first().filter(|e| e.proc_name.as_ref().is_none_or(String::is_empty)).and_then(|e| position(sql, e.line_number?, &e.message)) } else { None };
                Err(SqlError { transaction: s.transaction, position, ..SqlError::from(e) })
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    async fn stream(&self, client: &mut TdsClient, sql: &str, may_end: bool, all: bool, sources: &[Source], cancel: &CancelHandle, mut on: impl FnMut(Event) + Send) -> std::result::Result<Outcome, Error> {
        let started = Instant::now();
        // MERGE is the one statement that insists on its semicolon.
        let sql = if sql.to_lowercase().contains("merge") { format!("{sql}\n;") } else { sql.to_owned() };
        let mut at = client.execute(sql, ExecuteOptions { cancel: Some(cancel), ..ExecuteOptions::default() }).await?;
        let mut out = Outcome::default();
        let (mut results, mut changed, mut bytes) = (0, 0, 0);
        'batch: loop {
            match at {
                StatementResult::End => break,
                StatementResult::NoRows { rows_affected } => changed += rows_affected.unwrap_or(0),
                StatementResult::Rows => {
                    if out.truncated {
                        out.notices.push(format!("Result {results} has more rows than the {} shown.", out.rows));
                    }
                    results += 1;
                    (out.rows, out.truncated) = (0, false);
                    let meta = client.get_metadata();
                    let known = results == 1 && sources.len() == meta.len();
                    let columns = meta.iter().enumerate().map(|(i, m)| {
                        let (table, num) = if known { sources[i] } else { (None, None) };
                        Column { name: m.column_name.clone(), kind: format!("{:?}", m.data_type).to_lowercase(), numeric: numeric(m.data_type), table, num }
                    });
                    on(Event::Columns(columns.collect()));
                    let mut batch: Vec<Row> = Vec::new();
                    while let Some(r) = client.next_row().await? {
                        if out.truncated {
                            continue;
                        }
                        if !all && (out.rows as usize >= MAX_ROWS || bytes >= MAX_BYTES) {
                            out.truncated = true;
                            if may_end {
                                on(Event::Rows(std::mem::take(&mut batch)));
                                client.cancel_query(5).await?;
                                break 'batch;
                            }
                            continue;
                        }
                        let row: Row = r.iter().map(|v| if all { text(v, usize::MAX) } else { text(v, LONG).map(|v| cut(&v, &mut out.cut)) }).collect();
                        bytes += size(&row);
                        out.rows += 1;
                        batch.push(row);
                        // The first rows go out right away.
                        if batch.len() >= if out.rows <= 50 { 50 } else { BATCH } || all && bytes >= BATCH_BYTES {
                            if all {
                                bytes = 0;
                            }
                            on(Event::Rows(std::mem::take(&mut batch)));
                        }
                    }
                    if !batch.is_empty() {
                        on(Event::Rows(batch));
                    }
                }
            }
            // Taken as they come, or a loop that prints would pile them up.
            notices(client, &mut out.notices);
            at = client.advance().await?;
        }
        notices(client, &mut out.notices);
        client.close_query().await?;
        out.has_columns = results > 0;
        if results == 0 {
            out.rows = changed;
        }
        out.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok(out)
    }

    /// Which table and column each result column comes from. Empty when SQL
    /// Server can't tell, as with temporary tables.
    async fn sources(&self, client: &mut TdsClient, sql: &str) -> Vec<Source> {
        let schema = self.schema.lock().unwrap().clone();
        if schema.tables.is_empty() {
            return Vec::new();
        }
        let describe = "select source_database, source_schema, source_table, source_column from sys.dm_exec_describe_first_result_set(@p0, null, 1) where is_hidden = 0 order by column_ordinal";
        let rows = fetch(client, describe.into(), &[sql.to_owned()], Some(LOOK_UP_SECONDS)).await.unwrap_or_default();
        let find = |r: &Row| {
            let [db, Some(s), Some(t), Some(c)] = r.as_slice() else { return (None, None) };
            if db.as_ref().is_some_and(|db| !db.eq_ignore_ascii_case(&self.database)) {
                return (None, None);
            }
            let Some(table) = schema.tables.iter().find(|x| x.schema == *s && x.name == *t) else { return (None, None) };
            table.columns.iter().find(|x| x.name == *c).map_or((None, None), |x| (Some(table.id), Some(x.num)))
        };
        rows.iter().map(find).collect()
    }

    /// The connection for what we ask ourselves, next to whatever the user is doing.
    async fn side(&self) -> Result<tokio::sync::MutexGuard<'_, Option<TdsClient>>> {
        let mut side = self.side.lock().await;
        if side.as_ref().is_none_or(TdsClient::is_connection_dead) {
            let mut c = connect(&self.target).await?;
            fetch(&mut c, "set transaction isolation level read uncommitted; set lock_timeout 4000".into(), &[], None).await?;
            *side = Some(c);
        }
        Ok(side)
    }

    /// How the server would run `sql`, as its estimated plan in XML. Nothing is
    /// run: the connection this is asked on only ever plans. It doesn't see what
    /// the user's own session set or made.
    pub async fn plan(&self, sql: &str) -> Result<String> {
        let mut plans = self.plans.lock().await;
        if plans.as_ref().is_none_or(TdsClient::is_connection_dead) {
            let mut c = connect(&self.target).await?;
            // A plan comes as one value, however long. From the third on, the server plans what it's sent.
            for set in ["set textsize -1; set lock_timeout 4000", "set showplan_xml on"] {
                fetch(&mut c, set.into(), &[], None).await.map_err(no_permission)?;
            }
            *plans = Some(c);
        }
        let r = first_cells(plans.as_mut().expect("just connected"), sql.into(), PLAN_SECONDS).await;
        if r.as_ref().is_err_and(|e| !matches!(e, Error::SqlServerError { .. })) {
            // It may still be in the middle of something.
            *plans = None;
        }
        match r {
            Err(Error::TimeoutError(_)) => Err(SqlError::new(Trouble::Failed, format!("Planning this took over {PLAN_SECONDS} seconds."))),
            Err(e) => Err(no_permission(e)),
            Ok(plans) => Ok(plans.join("\n")),
        }
    }

    /// Runs a query of our own next to whatever the user is doing.
    async fn look(&self, sql: String, values: &[String]) -> Result<Vec<Row>> {
        let mut side = self.side().await?;
        let r = fetch(side.as_mut().expect("just connected"), sql, values, Some(LOOK_UP_SECONDS)).await;
        if r.as_ref().is_err_and(|e| !matches!(e, Error::SqlServerError { .. })) {
            // It may still be in the middle of something.
            *side = None;
        }
        match r {
            Err(Error::TimeoutError(_)) => Err(SqlError::new(Trouble::Failed, "Looking this up took over 5 seconds. An index on these columns would help.")),
            r => Ok(r?),
        }
    }

    /// Tables, views and foreign keys this user may see.
    pub async fn schema(&self) -> Result<Arc<Schema>> {
        // The first column says what each row is about. The fixed roles and
        // `guest` have schemas too, which only count when something is in them.
        let sql = format!("
{}
select 'f', f.object_id, f.parent_object_id, k.parent_column_id, f.referenced_object_id, k.referenced_column_id,
  iif(exists (select 1 from sys.indexes i where i.object_id = f.parent_object_id and i.type in (1, 2) and i.is_disabled = 0 and i.has_filter = 0
    and (select count(*) from sys.foreign_key_columns n where n.constraint_object_id = f.object_id)
      = (select count(*) from sys.index_columns ic join sys.foreign_key_columns n on n.constraint_object_id = f.object_id and n.parent_column_id = ic.column_id
         where ic.object_id = i.object_id and ic.index_id = i.index_id and ic.key_ordinal between 1 and (select count(*) from sys.foreign_key_columns m where m.constraint_object_id = f.object_id))), 1, 0)
from sys.foreign_keys f join sys.foreign_key_columns k on k.constraint_object_id = f.object_id order by f.name, f.object_id, k.constraint_column_id;
select 'v', cast(serverproperty('ProductVersion') as nvarchar(40)), null, null, null, null, null;
select 'n', s.name, iif(s.name in ('sys', 'INFORMATION_SCHEMA'), 1, 0), null, null, null, null
from sys.schemas s where s.schema_id < 16384 and s.name <> 'guest' or exists (select 1 from sys.objects o where o.schema_id = s.schema_id and o.type in ('U', 'V') and o.is_ms_shipped = 0) order by 3, s.name;", tables_sql("sys.objects", "sys.columns", "o.is_ms_shipped = 0"));
        let rows = self.look(sql, &[]).await?;
        let (tables, columns) = tables_from(&rows);
        let seen: HashSet<u32> = tables.iter().map(|t| t.id).collect();
        let more = tables.len() > MAX_TABLES || columns > MAX_COLUMNS;
        let mut schema = Schema { database: self.database.clone(), tables, more, ..Schema::default() };
        let mut last_link = String::new();
        for r in &rows {
            let s = |i: usize| r[i].clone().unwrap_or_default();
            match s(0).as_str() {
                "f" => {
                    if last_link != s(1) {
                        last_link = s(1);
                        schema.links.push(Link { from: id(r, 2), from_columns: Vec::new(), to: id(r, 4), to_columns: Vec::new(), indexed: s(6) == "1" });
                    }
                    let l = schema.links.last_mut().expect("just pushed");
                    l.from_columns.push(num(r, 3));
                    l.to_columns.push(num(r, 5));
                }
                "n" => schema.schemas.push(Namespace { name: s(1), system: s(2) == "1" }),
                "v" => schema.version = s(1),
                _ => {}
            }
        }
        schema.links.retain(|l| seen.contains(&l.from) && seen.contains(&l.to));
        let schema = Arc::new(schema);
        *self.schema.lock().unwrap() = schema.clone();
        Ok(schema)
    }

    /// Every database on this server, also those this user can't open.
    pub async fn databases(&self) -> Result<Vec<DatabaseName>> {
        let sql = "select d.name, iif(d.database_id = db_id(), 1, 0), iif(d.state = 0 and has_dbaccess(d.name) = 1, 1, 0), iif(d.database_id <= 4, 1, 0) from sys.databases d order by d.name";
        let rows = self.look(sql.into(), &[]).await?;
        let yes = |r: &Row, i: usize| r[i].as_deref() == Some("1");
        Ok(rows.iter().map(|r| DatabaseName { name: r[0].clone().unwrap_or_default(), current: yes(r, 1), open: yes(r, 2), system: yes(r, 3) }).collect())
    }

    /// The tables and views of one schema, which can be the server's own.
    /// Afterwards [`Self::look_up`] and [`Self::names`] know them too.
    pub async fn tables_in(&self, schema: &str) -> Result<Vec<Table>> {
        // `sys` and `INFORMATION_SCHEMA` always have these two numbers.
        let sql = tables_sql("sys.all_objects", "sys.all_columns", "o.schema_id = schema_id(@p0) and (o.is_ms_shipped = 0 or o.schema_id in (3, 4))");
        let (mut tables, _) = tables_from(&self.look(sql, &[schema.to_owned()]).await?);
        tables.truncate(MAX_TABLES);
        Arc::make_mut(&mut *self.schema.lock().unwrap()).replace(schema, &tables);
        Ok(tables)
    }

    /// Rows by the value of some columns, in the order of the table's columns.
    pub async fn look_up(&self, l: &LookUp) -> Result<Vec<Row>> {
        let schema = self.schema.lock().unwrap().clone();
        let table = schema.tables.iter().find(|t| t.id == l.table).ok_or_else(gone)?;
        if l.columns.is_empty() || l.columns.len() != l.values.len() {
            return Err(gone());
        }
        let list: Vec<String> = table.columns.iter().map(|c| quoted(&c.name)).collect();
        let wanted: Vec<String> = l.columns.iter().enumerate().map(|(i, n)| column(table, *n).map(|c| format!("{} = {}", quoted(&c.name), typed(c, i)))).collect::<Result<_>>()?;
        let sql = format!("select top ({}) {} from {}.{} where {}", l.limit.clamp(1, LOOK_UP_LIMIT), list.join(", "), quoted(&table.schema), quoted(&table.name), wanted.join(" and "));
        self.look(sql, &l.values).await
    }

    /// The `show` column's text for rows whose `key` is one of these.
    pub async fn names(&self, table: u32, key: i16, show: i16, values: Vec<String>) -> Result<Vec<(String, Option<String>)>> {
        let schema = self.schema.lock().unwrap().clone();
        let table = schema.tables.iter().find(|t| t.id == table).ok_or_else(gone)?;
        let (key, show) = (column(table, key)?, column(table, show)?);
        // A call takes at most 2,100 values.
        let values = &values[..values.len().min(1000)];
        if values.is_empty() {
            return Ok(Vec::new());
        }
        let list: Vec<String> = (0..values.len()).map(|i| typed(key, i)).collect();
        let sql = format!("select {k}, left({}, 80) from {}.{} where {k} in ({})", quoted(&show.name), quoted(&table.schema), quoted(&table.name), list.join(", "), k = quoted(&key.name));
        Ok(self.look(sql, values).await?.into_iter().filter_map(|mut r| Some((r[0].take()?, r[1].take()))).collect())
    }
}

/// Asks for tables, their columns and their primary keys, for [`tables_from`].
/// `which` picks among the objects `o`.
fn tables_sql(objects: &str, columns: &str, which: &str) -> String {
    format!("
select top ({}) 't', o.object_id, s.name, o.name, rtrim(o.type), (select sum(p.rows) from sys.partitions p where p.object_id = o.object_id and p.index_id in (0, 1)), null
from {objects} o join sys.schemas s on s.schema_id = o.schema_id where o.type in ('U', 'V') and {which} order by s.name, o.name;
select top ({}) 'c', c.object_id, c.column_id, c.name,
  coalesce(t.name, type_name(c.user_type_id)) + case
    when t.name in ('varchar', 'char', 'varbinary', 'binary') then '(' + iif(c.max_length = -1, 'max', cast(c.max_length as varchar(10))) + ')'
    when t.name in ('nvarchar', 'nchar') then '(' + iif(c.max_length = -1, 'max', cast(c.max_length / 2 as varchar(10))) + ')'
    when t.name in ('decimal', 'numeric') then '(' + cast(c.precision as varchar(10)) + ',' + cast(c.scale as varchar(10)) + ')'
    when t.name in ('time', 'datetime2', 'datetimeoffset') then '(' + cast(c.scale as varchar(10)) + ')'
    else '' end, null, null
from {columns} c join {objects} o on o.object_id = c.object_id left join sys.types t on t.user_type_id = c.system_type_id
where o.type in ('U', 'V') and {which} order by c.object_id, c.column_id;
select 'k', i.object_id, ic.column_id, null, null, null, null
from sys.indexes i join sys.index_columns ic on ic.object_id = i.object_id and ic.index_id = i.index_id where i.is_primary_key = 1 and ic.key_ordinal > 0 order by i.object_id, ic.key_ordinal;", MAX_TABLES + 1, MAX_COLUMNS + 1)
}

/// A table's number. The server's own tables have negative ones.
fn id(r: &Row, i: usize) -> u32 {
    r[i].as_ref().and_then(|v| v.parse::<i32>().ok()).unwrap_or(0).cast_unsigned()
}

fn num(r: &Row, i: usize) -> i16 {
    r[i].as_ref().and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// Tables from the answer to [`tables_sql`], and how many columns were in it.
fn tables_from(rows: &[Row]) -> (Vec<Table>, usize) {
    let mut tables: Vec<Table> = Vec::new();
    let mut at: HashMap<u32, usize> = HashMap::new();
    let mut columns = 0;
    for r in rows {
        let s = |i: usize| r[i].clone().unwrap_or_default();
        match s(0).as_str() {
            "t" => {
                at.insert(id(r, 1), tables.len());
                let kind = if s(4) == "V" { "view" } else { "table" };
                tables.push(Table { id: id(r, 1), schema: s(2), name: s(3), kind, rows: s(5).parse().ok().filter(|_| kind == "table"), columns: Vec::new(), key: Vec::new() });
            }
            "c" => {
                columns += 1;
                if let Some(t) = at.get(&id(r, 1)) {
                    tables[*t].columns.push(TableColumn { num: num(r, 2), name: s(3), kind: s(4) });
                }
            }
            "k" => {
                if let Some(t) = at.get(&id(r, 1)) {
                    tables[*t].key.push(num(r, 2));
                }
            }
            _ => {}
        }
    }
    (tables, columns)
}

/// The table and column behind a result column.
type Source = (Option<u32>, Option<i16>);

fn gone() -> SqlError {
    SqlError::new(Trouble::Failed, "This table isn’t known any more. Refresh the tables.")
}

fn column(table: &Table, num: i16) -> Result<&TableColumn> {
    table.columns.iter().find(|c| c.num == num).ok_or_else(gone)
}

/// The built-in types that can be compared.
const TYPES: &[&str] = &[
    "bigint", "int", "smallint", "tinyint", "bit", "decimal", "numeric", "money", "smallmoney", "float", "real", "date", "datetime", "datetime2", "datetimeoffset", "smalldatetime", "time", "char", "varchar", "nchar", "nvarchar", "binary", "varbinary", "timestamp", "uniqueidentifier",
];

/// Parameter `i` as this column's type, so an index on the column can be used.
fn typed(c: &TableColumn, i: usize) -> String {
    let (base, size) = c.kind.split_at(c.kind.find('(').unwrap_or(c.kind.len()));
    // A type made by someone else can have any name, SQL included.
    if !TYPES.contains(&base) || !(size.is_empty() || size == "(max)" || size.chars().all(|c| c.is_ascii_digit() || "(,)".contains(c))) {
        return format!("@p{i}");
    }
    let style = match base {
        "binary" | "varbinary" | "timestamp" => ", 1",
        // Year first, whatever the login's language.
        "date" | "datetime" | "datetime2" | "datetimeoffset" | "smalldatetime" => ", 121",
        _ => "",
    };
    format!("convert({}, @p{i}{style})", c.kind)
}

fn quoted(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// SQL Server only gives the line. Often the message quotes the name that's
/// wrong, and then that's where to look.
fn position(sql: &str, line: i32, message: &str) -> Option<u32> {
    let start: usize = sql.split_inclusive('\n').take(usize::try_from(line).ok()?.checked_sub(1)?).map(str::len).sum();
    let rest = sql.get(start..)?;
    let named = message.split('\'').nth(1).filter(|n| !n.is_empty()).and_then(|n| rest.to_ascii_lowercase().find(&n.to_ascii_lowercase()));
    let at = start + named.unwrap_or(rest.len() - rest.trim_start().len());
    u32::try_from(sql[..at].chars().count() + 1).ok()
}

/// A statement's words outside strings, quoted names and comments, in lower
/// case, with `;` as a word of its own. None when it's not certain what
/// SQL Server would make of it.
fn words(sql: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut s = sql;
    while let Some(c) = s.chars().next() {
        if s.starts_with("--") {
            let end = s.find('\n').unwrap_or(s.len());
            // Another kind of line break might end the comment, or might not.
            if s[..end].trim_end_matches('\r').contains(['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}', '\0']) {
                return None;
            }
            s = &s[end..];
        } else if s.starts_with("/*") {
            let rest = crate::postgres::after_comment(s);
            if rest.is_empty() && !s.ends_with("*/") {
                return None;
            }
            s = rest;
        } else if let Some(close) = match c {
            '\'' => Some('\''),
            '"' => Some('"'),
            '[' => Some(']'),
            _ => None,
        } {
            // Doubled, the closing character stands for itself.
            let mut rest = &s[1..];
            loop {
                rest = &rest[rest.find(close)? + close.len_utf8()..];
                match rest.strip_prefix(close) {
                    Some(r) => rest = r,
                    None => break,
                }
            }
            // Something stands here, though not a word.
            out.push("?".into());
            s = rest;
        } else if c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$') {
            let end = s.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$'))).unwrap_or(s.len());
            let word = s[..end].to_lowercase();
            // In `1delete` and `1.e0delete` SQL Server sees a number and a word,
            // so anything that isn't just a number is in doubt.
            let number = |c: char| c.is_ascii_digit() || c == '$';
            let after_number = sql[..sql.len() - s.len()].strip_suffix('.').is_some_and(|b| {
                let start = b.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$')).len();
                b[start..].starts_with(number)
            });
            if (number(c) || after_number) && !is_number(&word) {
                return None;
            }
            out.push(word);
            s = &s[end..];
        } else {
            if c == ';' {
                out.push(";".into());
            }
            s = &s[c.len_utf8()..];
        }
    }
    Some(out)
}

/// Digits, with an exponent or as hexadecimal. Also the part after a point, and
/// the names that start with a dollar sign.
fn is_number(word: &str) -> bool {
    if let Some(hex) = word.strip_prefix("0x") {
        return hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    if let Some(rest) = word.strip_prefix('$') {
        return rest.chars().all(|c| c.is_ascii_digit()) || matches!(rest, "action" | "identity" | "partition" | "rowguid");
    }
    let (whole, exponent) = word.split_once('e').unwrap_or((word, ""));
    whole.chars().chain(exponent.chars()).all(|c| c.is_ascii_digit())
}

/// Reserved words that start, or are part of, something that isn't just reading.
const WRITES: &[&str] = &[
    "insert", "update", "delete", "merge", "into", "create", "alter", "drop", "truncate", "exec", "execute", "grant", "revoke", "deny", "backup", "restore", "begin", "commit", "rollback", "save", "set", "use", "kill", "shutdown", "dbcc", "bulk", "reconfigure", "checkpoint", "writetext",
    "updatetext", "openquery", "openrowset", "opendatasource", "revert", "setuser", "raiserror", "dump", "load", "add", "receive",
];
/// The same, but these can also be names. With the word behind them they're a
/// statement, and T-SQL needs no semicolon in front of one.
const PAIRS: &[(&str, &str)] = &[("enable", "trigger"), ("disable", "trigger"), ("end", "conversation"), ("move", "conversation"), ("get", "conversation"), ("send", "on"), ("rename", "object")];

/// Whether a batch is certain to only read.
fn only_reads(words: &[String]) -> bool {
    let first = words.iter().find(|w| *w != ";").map_or("", String::as_str);
    if !matches!(first, "select" | "with" | "declare") {
        return false;
    }
    let at = |i: usize| words.get(i).map_or("", String::as_str);
    !words.iter().enumerate().any(|(i, w)| {
        let w = w.as_str();
        // `inner merge join` and `option (merge union)` are hints.
        (WRITES.contains(&w) && !(w == "merge" && matches!(at(i + 1), "join" | "union")))
            || PAIRS.contains(&(w, at(i + 1)))
            // Takes a number from a sequence, for good.
            || (w == "next" && at(i + 1) == "value")
    })
}

/// No semicolon has a statement on both sides.
fn is_single(words: &[String]) -> bool {
    words.split(|w| w == ";").filter(|s| !s.is_empty()).count() < 2
}

/// Only begins or ends a transaction. What was written in it has been confirmed.
fn only_transaction(words: &[String]) -> bool {
    let words: Vec<&str> = words.iter().map(String::as_str).filter(|w| *w != ";").collect();
    matches!(words.as_slice(), ["commit" | "rollback"] | ["commit" | "rollback" | "begin", "tran" | "transaction"] | ["commit" | "rollback", "work"])
}

fn numeric(t: TdsDataType) -> bool {
    use TdsDataType as T;
    matches!(t, T::IntN | T::Int1 | T::Int2 | T::Int4 | T::Int8 | T::Decimal | T::DecimalN | T::Numeric | T::NumericN | T::Flt4 | T::Flt8 | T::FltN | T::Money | T::Money4 | T::MoneyN)
}

/// Year, month and day of a day counted from 0001-01-01.
fn date(days: i64) -> String {
    // Counted from 0000-03-01, so the leap day comes last in a year.
    let z = days + 306;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{month:02}-{:02}", yoe + era * 400 + i64::from(month <= 2), doy - (153 * mp + 2) / 5 + 1)
}

/// Days between 0001-01-01 and 1900-01-01.
const TO_1900: i64 = 693_595;
/// Times come in units of 100 nanoseconds.
const DAY: i64 = 864_000_000_000;

fn time(units: i64, scale: u8) -> String {
    let s = units / 10_000_000;
    let whole = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    let fraction = format!("{:07}", units % 10_000_000);
    if scale == 0 { whole } else { format!("{whole}.{}", &fraction[..usize::from(scale.min(7))]) }
}

fn time_of(t: &SqlTime) -> String {
    time(t.time_nanoseconds as i64, t.scale)
}

fn float(shortest: String, size: f64, exponent: String) -> String {
    if size != 0.0 && !(1e-5..1e15).contains(&size) { exponent } else { shortest }
}

fn money(units: i64) -> String {
    let n = units.unsigned_abs();
    format!("{}{}.{:04}", if units < 0 { "-" } else { "" }, n / 10_000, n % 10_000)
}

/// A value the way SQL Server writes it, with the year first in dates.
/// As SQL Server Management Studio shows it. Of binary data, at most `most` bytes.
fn text(v: &ColumnValues, most: usize) -> Option<String> {
    use ColumnValues as V;
    let utf16 = |b: &[u8]| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units).trim_start_matches('\u{feff}').to_owned()
    };
    Some(match v {
        V::Null => return None,
        V::TinyInt(n) => n.to_string(),
        V::SmallInt(n) => n.to_string(),
        V::Int(n) => n.to_string(),
        V::BigInt(n) => n.to_string(),
        V::Real(n) => float(n.to_string(), f64::from(n.abs()), format!("{n:e}")),
        V::Float(n) => float(n.to_string(), n.abs(), format!("{n:e}")),
        V::Decimal(d) | V::Numeric(d) => d.to_string(),
        V::Bit(b) => u8::from(*b).to_string(),
        V::String(s) => s.to_utf8_string(),
        V::Date(d) => date(d.get_days().into()),
        V::Time(t) => time_of(t),
        V::DateTime2(d) => format!("{} {}", date(d.days.into()), time_of(&d.time)),
        V::DateTimeOffset(d) => {
            // It comes in UTC.
            let minutes = i64::from(d.offset);
            let at = i64::from(d.datetime2.days) * DAY + d.datetime2.time.time_nanoseconds as i64 + minutes * 600_000_000;
            let m = minutes.abs();
            format!("{} {} {}{:02}:{:02}", date(at.div_euclid(DAY)), time(at.rem_euclid(DAY), d.datetime2.time.scale), if minutes < 0 { '-' } else { '+' }, m / 60, m % 60)
        }
        // Counted in 300ths of a second, and shown to the nearest millisecond.
        V::DateTime(d) => format!("{} {}", date(TO_1900 + i64::from(d.days)), time((i64::from(d.time) * 10 + 1) / 3 * 10_000, 3)),
        V::SmallDateTime(d) => format!("{} {}", date(TO_1900 + i64::from(d.days)), time(i64::from(d.time) * 600_000_000, 0)),
        V::SmallMoney(m) => money(m.int_val.into()),
        V::Money(m) => money((i64::from(m.msb_part) << 32) | i64::from(m.lsb_part as u32)),
        V::Bytes(b) => {
            use std::fmt::Write;
            let mut s = String::from("0x");
            for b in &b[..b.len().min(most)] {
                let _ = write!(s, "{b:02X}");
            }
            s
        }
        V::Xml(x) => utf16(&x.bytes),
        V::Json(j) => String::from_utf8_lossy(&j.bytes).into_owned(),
        V::Uuid(u) => u.to_string().to_uppercase(),
        V::Vector(v) => match &v.data {
            VectorData::Float32(n) | VectorData::Float16(n) => format!("{n:?}"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses() {
        let t = target("sqlserver://sa:p%2Fw@db.example:1444/My%20Shop?trustServerCertificate=true").unwrap();
        assert_eq!((t.source.as_str(), t.user.as_deref(), t.password.as_deref(), t.database.as_str(), t.trust), ("tcp:db.example,1444", Some("sa"), Some("p/w"), "My Shop", true));
        assert_eq!(t.encryption, EncryptionSetting::On, "encrypted unless told otherwise");
        let t = target("mssql://localhost?instance=SQLEXPRESS").unwrap();
        assert_eq!((t.source.as_str(), t.user), ("tcp:localhost\\SQLEXPRESS", None));
        assert!(!target("sqlserver://db.example/x").unwrap().trust);
        assert!(target("sqlserver:///x").is_err() && target("sqlserver://h/x?wat=1").is_err());
    }

    #[test]
    fn passwords_stay_out_of_errors_and_debug_output() {
        let e = target("sqlserver://h/x?pwd=s3cret").unwrap_err();
        assert!(e.contains("pwd") && !e.contains("s3cret"), "{e}");
        let shown = format!("{:?}", target("sqlserver://sa:s3cret@h/x").unwrap());
        assert!(shown.contains("<hidden>") && !shown.contains("s3cret"), "{shown}");
    }

    #[test]
    fn only_lets_certain_reads_through() {
        let reads = |sql: &str| words(sql).as_deref().is_some_and(only_reads);
        for sql in [
            "select * from orders",
            "with x as (select 1 as a) select * from x;",
            "-- delete\nselect 'delete', [update], \"drop\" /* /* insert */ into */ from t",
            "select * from a inner merge join b on a.id = b.id option (merge join)",
            "select id from t order by id offset 5 rows fetch next 10 rows only",
            "declare @x int = 5; select @x",
            "select dateadd(day, 1, getdate()) as [set], end_date, updated from t",
            "select t1.last_update, [t].updated, db..updates.created, 1.5e3 from db..updates",
            "select case when 1 = 1 then 2 end; select 3",
            "select enable, [disable], move from t",
        ] {
            assert!(reads(sql), "{sql}");
        }
        for sql in [
            "",
            "delete from t",
            "select * into x from t",
            "select 1 delete from t",
            "select 1delete from t",
            "select $1delete from t",
            "select 1.delete from t",
            "select 1.e0delete from t",
            "select 1.edelete from t",
            "select 1.e+0delete from t",
            "select .5e0delete from t",
            "select 1.e0commit select 1.e0delete from t",
            "select 1\u{a0}delete from t",
            "with x as (select * from t) delete from x",
            "with x as (select 1) insert t select * from x",
            "sp_rename 'a', 'b'",
            "select 1; exec sp_who",
            "select 'it''s' drop table t --'",
            "select [a]]b] drop table t",
            "select 1 /* /* */ */ drop table t",
            "select 1 -- x\rdrop table t",
            "select 1 -- x\r' \ndrop table t --'",
            "select 'open drop table t",
            "select 1 /* drop",
            "select * from openquery(other, 'delete from t')",
            "select * from openrowset(bulk 'c:\\x', single_clob) x",
            "select next value for seq",
            "select 1; disable trigger t on x",
            "select 1 as a disable trigger t on x",
            "select 1 from x where 1=1disable trigger t on x",
            "select 1 where 1=1e5disable trigger t on x",
            "select 0x1fenable trigger t on x",
            "select 1next value for seq",
            "select $disable trigger t on x",
            "select 1 as a enable /* x */ trigger t on x",
            "select 1 as a add signature to p by certificate c",
            "select 1 as a end conversation @h",
            "select 1 as a receive * from q",
            "select 1 as a send on conversation @h ('x')",
            "select 1; receive top (1) * from q",
            "declare @t table (n int); insert @t values (1)",
            "SELECT 1 COMMIT DELETE FROM t",
            "select 1; set identity_insert t on",
            "merge t using s on 1 = 1 when matched then delete;",
        ] {
            assert!(!reads(sql), "{sql}");
        }
        let ends = |sql: &str| words(sql).as_deref().is_some_and(only_transaction);
        assert!(ends("COMMIT;") && ends("rollback tran") && ends("begin transaction"));
        assert!(!ends("commit delete from t") && !ends("begin tran delete from t") && !ends("begin"));
    }

    #[test]
    fn only_built_in_types_reach_the_sql() {
        let typed = |kind: &str| typed(&TableColumn { num: 1, name: "c".into(), kind: kind.into() }, 0);
        assert_eq!([typed("decimal(10,2)"), typed("nvarchar(max)"), typed("varbinary(8)"), typed("date")], ["convert(decimal(10,2), @p0)", "convert(nvarchar(max), @p0)", "convert(varbinary(8), @p0, 1)", "convert(date, @p0, 121)"]);
        for kind in ["int, 1); drop table t --", "int(1)); drop table t --", "geography", "", "Int"] {
            assert_eq!(typed(kind), "@p0", "{kind}");
        }
    }

    #[test]
    fn finds_where_an_error_is() {
        let sql = "select 'é',\n  nmae\nfrom t";
        assert_eq!(position(sql, 2, "Invalid column name 'NMAE'."), Some(15));
        assert_eq!(position(sql, 2, "Something else."), Some(15));
        assert_eq!(position(sql, 0, "x"), None);
        assert_eq!(position(sql, 1, "Incorrect syntax near 'zzz'."), Some(1));
    }

    #[test]
    fn writes_dates_and_money() {
        assert_eq!([0, 58, 59, 1460, 693_595, 730_178, 3_652_058].map(date), ["0001-01-01", "0001-02-28", "0001-03-01", "0004-12-31", "1900-01-01", "2000-02-29", "9999-12-31"]);
        assert_eq!([money(-1), money(12_345_678), money(i64::MIN)], ["-0.0001", "1234.5678", "-922337203685477.5808"]);
        assert_eq!([time(863_999_999_999, 7), time(0, 0), time(12_345_678, 3)], ["23:59:59.9999999", "00:00:00", "00:00:01.234"]);
    }
}
