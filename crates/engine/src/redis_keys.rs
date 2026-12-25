//! Finding, reading and safely changing single Redis keys.
//!
//! Every write goes through [`Server::change`]: it WATCHes the key, checks that
//! what the user saw is still there, saves the old value to the history, and
//! only then runs the whole change as one transaction. If anyone touches the
//! key in between, Redis refuses the transaction and nothing is written.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use redis::aio::MultiplexedConnection;
use redis::{AsyncConnectionConfig, Client, Pipeline, cmd, pipe};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::sync::Mutex;

use crate::history::{Moment, Store};
use crate::redis_map::{CONNECT_TIMEOUT, REPLY_TIMEOUT};

/// Rows read from one key. Bigger keys are shown in part.
const ROWS: usize = 500;
const JSON_ROWS: usize = 2000;
const ENTRIES: usize = 100;
/// Longer values are cut for display and can't be edited.
const LONG: usize = 256 * 1024;
/// Keys above this are never copied or read whole: Redis serves nobody else meanwhile.
const BIG: u64 = 4 * 1024 * 1024;
const FIND_PAGE: usize = 200;
const FIND_TIME: Duration = Duration::from_millis(1500);
const WATCH_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("This address can’t be used. Enter one like redis://host:6379/0, postgres://user@host/database or sqlserver://user@host/database.")]
    Address,
    #[error("Couldn’t reach Redis. {0}")]
    Redis(#[from] redis::RedisError),
    #[error("Couldn’t save to the history, so nothing was written. {0}")]
    History(#[from] crate::history::StoreError),
    #[error("This connection is read only. Allow edits first.")]
    ReadOnly,
    #[error("Another client changed this key since you opened it. Nothing was written. Check the new value, then write again.")]
    Conflict,
    #[error("This key no longer exists.")]
    Gone,
    #[error("{0}")]
    Invalid(String),
}

type Result<T> = std::result::Result<T, KeyError>;

/// One field, member, item or JSON value, whatever the key's type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Hash field, set or sorted set member, list index, JSON path. Empty for a string.
    pub id: String,
    /// The value, or a sorted set's score. JSON values are JSON text. Empty for a set.
    pub value: String,
    /// Why the row can't be edited.
    #[serde(default)]
    pub locked: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    pub key: String,
    /// `string`, `hash`, `set`, `zset`, `list`, `json`, `stream` or a module's own name.
    pub kind: String,
    /// Milliseconds left, none when it never expires.
    pub ttl: Option<i64>,
    pub bytes: Option<u64>,
    /// Rows the key really has.
    pub length: u64,
    /// Only part of the key is in `rows`.
    pub truncated: bool,
    /// Too big to copy, so it can't be watched, restored or deleted here.
    pub big: bool,
    pub rows: Vec<Row>,
    pub stream: Option<Stream>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stream {
    /// Newest first.
    pub entries: Vec<Entry>,
    pub groups: Vec<Group>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub fields: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub consumers: u64,
    pub pending: u64,
    /// Entries not yet delivered. Redis can't always tell.
    pub lag: Option<u64>,
}

/// One edit. `was` is what the user saw and `now` what they want; none means
/// the row isn't there, so adding and removing are edits too. Swap the two to undo.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub id: String,
    pub was: Option<String>,
    pub now: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub keys: Vec<FoundKey>,
    /// Where to go on, none when the whole database was searched.
    pub next: Option<String>,
}

/// One group of keys, as the map colours them: a place in `Node::types`,
/// `Node::ttl` or `Node::idle`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(tag = "mode", content = "index", rename_all = "camelCase")]
pub enum Filter {
    Types(usize),
    Ttl(usize),
    Idle(usize),
}

#[derive(Debug, Serialize)]
pub struct FoundKey {
    pub key: String,
    pub kind: String,
}

impl KeyView {
    pub(crate) fn differences(&self, other: &KeyView) -> usize {
        if self.kind != other.kind {
            return self.rows.len().max(other.rows.len()).max(1);
        }
        let mine: HashMap<_, _> = self.rows.iter().map(|r| (&r.id, &r.value)).collect();
        let theirs: HashMap<_, _> = other.rows.iter().map(|r| (&r.id, &r.value)).collect();
        let rows = mine.iter().filter(|(k, v)| theirs.get(*k) != Some(v)).count() + theirs.keys().filter(|k| !mine.contains_key(*k)).count();
        rows + (self.stream.as_ref().map(|s| &s.entries) != other.stream.as_ref().map(|s| &s.entries)) as usize
    }
}

/// One Redis database and what we may do to it.
pub struct Server {
    client: Client,
    /// Host, port and database, without the password. Names the server in the history.
    pub name: String,
    read_only: AtomicBool,
    con: Mutex<Option<MultiplexedConnection>>,
}

/// What a guarded change does once the key is locked and saved.
enum Act<'a> {
    Edit(&'a [Change]),
    Delete,
    Restore(&'a [u8], Option<i64>),
}

impl Server {
    pub async fn open(url: &str, read_only: bool) -> Result<Self> {
        let client = crate::tls::redis(url)?;
        let info = client.get_connection_info();
        let name = format!("{}/{}", info.addr(), info.redis_settings().db());
        let server = Self { client, name, read_only: read_only.into(), con: Mutex::default() };
        server.shared().await?;
        Ok(server)
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Ordering::Relaxed);
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::Relaxed)
    }

    pub(crate) async fn connect(&self) -> Result<MultiplexedConnection> {
        let config = AsyncConnectionConfig::new().set_connection_timeout(Some(CONNECT_TIMEOUT)).set_response_timeout(Some(REPLY_TIMEOUT));
        Ok(self.client.get_multiplexed_async_connection_with_config(&config).await?)
    }

    /// The connection all reads share.
    async fn shared(&self) -> Result<MultiplexedConnection> {
        let mut con = self.con.lock().await;
        if con.is_none() {
            *con = Some(self.connect().await?);
        }
        Ok(con.clone().expect("just set"))
    }

    /// Whether `r` failed on a lost connection. The next read then opens a new one.
    async fn lost<T>(&self, r: &Result<T>) -> bool {
        let lost = matches!(r, Err(KeyError::Redis(e)) if e.is_io_error() || e.is_connection_dropped());
        if lost {
            self.con.lock().await.take();
        }
        lost
    }

    pub async fn read(&self, key: &str) -> Result<Option<KeyView>> {
        let r = async { view(&mut self.shared().await?, key).await }.await;
        if self.lost(&r).await { view(&mut self.shared().await?, key).await } else { r }
    }

    /// Keys whose name matches: part of a name, or a pattern when it has `*` or `?`,
    /// and that are in `filter`'s group when there is one.
    /// Stops after a page or a moment, whichever is first; pass `next` to go on.
    pub async fn find(&self, text: &str, from: Option<&str>, filter: Option<Filter>) -> Result<Found> {
        let r = self.find_once(text, from, filter).await;
        if self.lost(&r).await { self.find_once(text, from, filter).await } else { r }
    }

    async fn find_once(&self, text: &str, from: Option<&str>, filter: Option<Filter>) -> Result<Found> {
        let mut con = self.shared().await?;
        let mut keys: Vec<FoundKey> = Vec::new();
        // A name typed in full is found at once, however big the database.
        let whole = from.is_none() && !text.is_empty() && cmd("EXISTS").arg(text).query_async::<bool>(&mut con).await?;
        if whole {
            keys.extend(kept(&mut con, vec![text.into()], filter).await?);
        }
        let pattern = if text.contains(['*', '?']) { text.to_owned() } else { format!("*{}*", literal(text)) };
        let started = Instant::now();
        let mut cursor = from.unwrap_or("0").to_owned();
        loop {
            let (next, page): (String, Vec<Vec<u8>>) = cmd("SCAN").arg(&cursor).arg("MATCH").arg(&pattern).arg("COUNT").arg(500).query_async(&mut con).await?;
            let page = page.into_iter().filter(|k| !(whole && k == text.as_bytes())).collect();
            keys.extend(kept(&mut con, page, filter).await?);
            cursor = next;
            if cursor == "0" || keys.len() >= FIND_PAGE || started.elapsed() > FIND_TIME {
                break;
            }
        }
        Ok(Found { keys, next: (cursor != "0").then_some(cursor) })
    }

    pub async fn edit(&self, history: &Store, key: &str, changes: &[Change]) -> Result<Option<KeyView>> {
        self.change(history, key, Act::Edit(changes), "You").await
    }

    pub async fn delete(&self, history: &Store, key: &str) -> Result<()> {
        self.change(history, key, Act::Delete, "You, deleted").await.map(drop)
    }

    /// Puts back a whole earlier version. It keeps the time the key has left now.
    pub async fn restore(&self, history: &Store, key: &str, version: i64) -> Result<Option<KeyView>> {
        let old = history.moment(&self.name, key, version)?.ok_or(KeyError::Gone)?;
        let Some(dump) = old.dump else {
            return Err(KeyError::Invalid("There is no full copy of this version, so it can’t be restored.".into()));
        };
        self.change(history, key, Act::Restore(&dump, old.view.and_then(|v| v.ttl)), "You, restored").await
    }

    /// Seconds until the key expires, none to keep it for good.
    pub async fn set_expiry(&self, key: &str, seconds: Option<i64>) -> Result<Option<KeyView>> {
        self.guard()?;
        if seconds.is_some_and(|s| !(1..=10_000_000_000).contains(&s)) {
            return Err(KeyError::Invalid("Expiry must be at least 1 second.".into()));
        }
        let mut con = self.shared().await?;
        let exists: bool = match seconds {
            Some(s) => cmd("EXPIRE").arg(key).arg(s).query_async(&mut con).await?,
            None => {
                let _: bool = cmd("PERSIST").arg(key).query_async(&mut con).await?;
                cmd("EXISTS").arg(key).query_async(&mut con).await?
            }
        };
        if exists { view(&mut con, key).await } else { Err(KeyError::Gone) }
    }

    pub(crate) fn guard(&self) -> Result<()> {
        if self.is_read_only() { Err(KeyError::ReadOnly) } else { Ok(()) }
    }

    async fn change(&self, history: &Store, key: &str, act: Act<'_>, by: &str) -> Result<Option<KeyView>> {
        self.guard()?;
        // WATCH belongs to a connection, so a write never shares one.
        let mut con = self.connect().await?;
        cmd("WATCH").arg(key).exec_async(&mut con).await?;
        let before = moment(&mut con, key).await?;
        let mut p = pipe();
        p.atomic();
        match act {
            Act::Edit(changes) => {
                let now = before.view.as_ref().ok_or(KeyError::Gone)?;
                for c in changes {
                    if current(&mut con, key, &now.kind, &c.id).await? != normal(&now.kind, &c.was) {
                        return Err(KeyError::Conflict);
                    }
                    queue(&mut p, key, &now.kind, c)?;
                }
            }
            Act::Delete => {
                if before.view.is_none() {
                    return Err(KeyError::Gone);
                }
                if before.dump.is_none() {
                    return Err(KeyError::Invalid("This key is too big to keep a copy of, so it can’t be deleted here.".into()));
                }
                p.cmd("UNLINK").arg(key);
            }
            Act::Restore(dump, ttl) => {
                if before.view.as_ref().is_some_and(|v| v.big) {
                    return Err(KeyError::Invalid("The key has grown too big to keep a copy of, so it can’t be replaced here.".into()));
                }
                let ttl = before.view.as_ref().map_or(ttl, |v| v.ttl).unwrap_or(0);
                p.cmd("RESTORE").arg(key).arg(ttl).arg(dump).arg("REPLACE");
            }
        }
        if p.is_empty() {
            return Ok(before.view);
        }
        // The old value is on disk before the write is sent.
        history.saw(&self.name, key, &before)?;
        let done: Option<Vec<redis::Value>> = p.query_async(&mut con).await?;
        if done.is_none() {
            return Err(KeyError::Conflict);
        }
        // The write is done: trouble recording the new value must not look like a failed write.
        let after = moment(&mut con, key).await?;
        let _ = history.did(&self.name, key, by, &after);
        Ok(after.view)
    }

    /// Records the key whenever it changes, checking once a second, until `stop`.
    /// Changes in between two checks are recorded as one.
    pub async fn watch(&self, history: &Store, key: &str, stop: &AtomicBool, on_change: impl Fn() + Send) -> Result<()> {
        let look = async || -> Result<Moment> { moment(&mut self.shared().await?, key).await };
        let first = look().await?;
        if first.view.as_ref().is_some_and(|v| v.big) {
            return Err(KeyError::Invalid("This key is too big to watch.".into()));
        }
        if history.saw(&self.name, key, &first)? {
            on_change();
        }
        while !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(WATCH_EVERY).await;
            let now = look().await;
            // A lost connection comes back by itself: keep trying.
            self.lost(&now).await;
            if let Ok(now) = now
                && !stop.load(Ordering::Relaxed)
                && history.saw(&self.name, key, &now)?
            {
                on_change();
            }
        }
        Ok(())
    }
}

async fn moment(con: &mut MultiplexedConnection, key: &str) -> Result<Moment> {
    let view = view(con, key).await?;
    let dump = match &view {
        Some(v) if !v.big => cmd("DUMP").arg(key).query_async::<Option<Vec<u8>>>(con).await?,
        _ => None,
    };
    Ok(Moment { view, dump })
}

/// The keys that still exist and are in `filter`'s group, with their types.
async fn kept(con: &mut MultiplexedConnection, keys: Vec<Vec<u8>>, filter: Option<Filter>) -> Result<Vec<FoundKey>> {
    use crate::redis_map::{idle_group, kind_of, ttl_group};
    use redis::aio::ConnectionLike;
    let mut out = Vec::with_capacity(keys.len());
    for batch in keys.chunks(100) {
        let mut p = pipe();
        for k in batch {
            p.cmd("TYPE").arg(k);
            match filter {
                Some(Filter::Ttl(_)) => drop(p.cmd("PTTL").arg(k)),
                Some(Filter::Idle(_)) => drop(p.cmd("OBJECT").arg("IDLETIME").arg(k)),
                _ => {}
            }
        }
        let per = 1 + matches!(filter, Some(Filter::Ttl(_) | Filter::Idle(_))) as usize;
        // Raw replies: a server that refuses OBJECT keeps the other answers.
        let replies = con.req_packed_commands(&p, 0, batch.len() * per).await?;
        for (k, r) in batch.iter().zip(replies.chunks(per)) {
            let Some(redis::Value::SimpleString(kind)) = r.first() else { continue };
            let Some(index) = kind_of(&kind[..]) else { continue };
            let number = || match r.get(1) {
                Some(redis::Value::Int(n)) => Some(*n),
                _ => None,
            };
            let keep = match filter {
                None => true,
                Some(Filter::Types(i)) => index == i,
                Some(Filter::Ttl(i)) => number().and_then(ttl_group) == Some(i),
                Some(Filter::Idle(i)) => number().map(idle_group) == Some(i),
            };
            // A key whose name isn't text can't make the trip to the window and back.
            if let (true, Ok(key)) = (keep, String::from_utf8(k.clone())) {
                out.push(FoundKey { key, kind: plain_kind(kind.clone()) });
            }
        }
    }
    Ok(out)
}

fn plain_kind(kind: String) -> String {
    if kind == "ReJSON-RL" { "json".into() } else { kind }
}

async fn view(con: &mut MultiplexedConnection, key: &str) -> Result<Option<KeyView>> {
    let (kind, ttl): (String, i64) = pipe().cmd("TYPE").arg(key).cmd("PTTL").arg(key).query_async(con).await?;
    if kind == "none" {
        return Ok(None);
    }
    // Some servers or users don't run MEMORY USAGE. Then the length of the
    // key, measured on the server, stands in: see `KEY_SIZE`. Unknown counts as big.
    let bytes: Option<u64> = match cmd("MEMORY").arg("USAGE").arg(key).query_async(con).await {
        Ok(bytes) => bytes,
        Err(_) => cmd("EVAL_RO").arg(crate::redis_map::KEY_SIZE).arg(1).arg(key).query_async::<i64>(con).await.ok().and_then(|n| u64::try_from(n).ok()),
    };
    let mut v = KeyView { key: key.into(), kind: plain_kind(kind), ttl: (ttl >= 0).then_some(ttl), bytes, big: bytes.is_none_or(|b| b > BIG), ..KeyView::default() };
    let len = |c: &str| {
        let mut c = cmd(c);
        c.arg(key);
        c
    };
    let fits = |length: u64, most: usize| fitting(bytes, length, most);
    match v.kind.as_str() {
        "string" => {
            v.length = 1;
            let size: usize = len("STRLEN").query_async(con).await?;
            let text: Vec<u8> = cmd("GETRANGE").arg(key).arg(0).arg(LONG as i64 - 1).query_async(con).await?;
            v.truncated = size > LONG;
            let mut row = row(Vec::new(), text);
            if v.truncated {
                row.locked = Some("Too long to edit".into());
            }
            v.rows.push(row);
        }
        "hash" => {
            v.length = len("HLEN").query_async(con).await?;
            v.rows = pairs(scan_part(con, "HSCAN", key, fits(v.length, ROWS), 2).await?);
        }
        "set" => {
            v.length = len("SCARD").query_async(con).await?;
            v.rows = scan_part(con, "SSCAN", key, fits(v.length, ROWS), 1).await?.into_iter().map(|m| row(m, Vec::new())).collect();
        }
        "zset" => {
            v.length = len("ZCARD").query_async(con).await?;
            let flat: Vec<Vec<u8>> = cmd("ZREVRANGE").arg(key).arg(0).arg(fits(v.length, ROWS) as i64 - 1).arg("WITHSCORES").query_async(con).await?;
            v.rows = pairs(flat);
        }
        "list" => {
            v.length = len("LLEN").query_async(con).await?;
            let items: Vec<Vec<u8>> = cmd("LRANGE").arg(key).arg(0).arg(fits(v.length, ROWS) as i64 - 1).query_async(con).await?;
            v.rows = items.into_iter().enumerate().map(|(i, item)| row(i.to_string().into(), item)).collect();
        }
        "json" if !v.big => {
            let text: String = cmd("JSON.GET").arg(key).arg("$").query_async(con).await?;
            let all: Vec<&RawValue> = serde_json::from_str(&text).unwrap_or_default();
            if let Some(doc) = all.first() {
                flatten("$".into(), doc, &mut v.rows, &mut v.length);
            }
        }
        "stream" => {
            v.length = len("XLEN").query_async(con).await?;
            v.stream = Some(stream(con, key, fits(v.length, ENTRIES)).await?);
        }
        _ => {}
    }
    v.truncated |= v.kind != "stream" && (v.rows.len() as u64) < v.length || v.kind == "json" && v.big;
    if v.kind != "zset" && v.kind != "list" && v.kind != "json" {
        // HSCAN's order means nothing and changes as the key grows.
        v.rows.sort_by(|a, b| a.id.cmp(&b.id));
    }
    Ok(Some(v))
}

/// How many rows to read, so that a reply stays around [`BIG`] at most even when
/// single rows are huge. Goes by the average row, which is all Redis tells.
fn fitting(bytes: Option<u64>, length: u64, most: usize) -> usize {
    let most = most.min(length.max(1) as usize);
    match bytes {
        Some(b) => most.min((BIG / (b / length.max(1)).max(1)).max(1) as usize),
        // The size is a secret to this user: be careful.
        None => most.min(50),
    }
}

/// The first `rows` rows of a hash or set; all of them when it's small.
async fn scan_part(con: &mut MultiplexedConnection, scan: &str, key: &str, rows: usize, width: usize) -> Result<Vec<Vec<u8>>> {
    let want = rows * width;
    let mut out: Vec<Vec<u8>> = Vec::with_capacity(want);
    let mut seen = std::collections::HashSet::new();
    let mut cursor = "0".to_owned();
    loop {
        let (next, part): (String, Vec<Vec<u8>>) = cmd(scan).arg(key).arg(&cursor).arg("COUNT").arg(rows).query_async(con).await?;
        // A scan may return a field twice while the key is being resized.
        for item in part.chunks_exact(width) {
            if out.len() < want && seen.insert(item[0].clone()) {
                out.extend_from_slice(item);
            }
        }
        cursor = next;
        if cursor == "0" || out.len() >= want {
            return Ok(out);
        }
    }
}

fn pairs(flat: Vec<Vec<u8>>) -> Vec<Row> {
    let mut it = flat.into_iter();
    std::iter::from_fn(|| Some(row(it.next()?, it.next()?))).collect()
}

fn row(id: Vec<u8>, value: Vec<u8>) -> Row {
    let (id, id_ok) = shown(id);
    let (mut value, value_ok) = shown(value);
    let mut locked = (!id_ok || !value_ok).then(|| "Not text, shown with \\x codes".to_owned());
    if value.len() > LONG {
        let cut = (0..=LONG).rev().find(|i| value.is_char_boundary(*i)).unwrap_or(0);
        value.truncate(cut);
        locked = Some("Too long to edit".into());
    }
    Row { id, value, locked }
}

/// Text as it is; other bytes with escapes, and false: it can't be written back.
fn shown(bytes: Vec<u8>) -> (String, bool) {
    match String::from_utf8(bytes) {
        Ok(s) => (s, true),
        Err(e) => (e.as_bytes().iter().flat_map(|b| std::ascii::escape_default(*b)).map(char::from).collect(), false),
    }
}

/// One row per value that isn't an object or array, in the document's order.
/// Raw text throughout, so a long number keeps every digit.
fn flatten(path: String, v: &RawValue, rows: &mut Vec<Row>, length: &mut u64) {
    let text = v.get();
    match text.as_bytes().first() {
        Some(b'{') if text != "{}" => {
            let map: IndexMap<String, &RawValue> = serde_json::from_str(text).unwrap_or_default();
            for (k, v) in map {
                flatten(format!("{path}[{}]", serde_json::Value::String(k)), v, rows, length);
            }
        }
        Some(b'[') if text != "[]" => {
            let items: Vec<&RawValue> = serde_json::from_str(text).unwrap_or_default();
            for (i, v) in items.into_iter().enumerate() {
                flatten(format!("{path}[{i}]"), v, rows, length);
            }
        }
        _ => {
            *length += 1;
            if rows.len() < JSON_ROWS {
                rows.push(Row { id: path, value: text.to_owned(), locked: None });
            }
        }
    }
}

async fn stream(con: &mut MultiplexedConnection, key: &str, most: usize) -> Result<Stream> {
    let entries: Vec<(String, Vec<Vec<u8>>)> = cmd("XREVRANGE").arg(key).arg("+").arg("-").arg("COUNT").arg(most).query_async(con).await?;
    let groups: Vec<HashMap<String, redis::Value>> = cmd("XINFO").arg("GROUPS").arg(key).query_async(con).await?;
    let entries = entries.into_iter().map(|(id, f)| Entry { id, fields: pairs(f).into_iter().map(|r| (r.id, r.value)).collect() }).collect();
    let int = |g: &HashMap<String, redis::Value>, k: &str| match g.get(k) {
        Some(redis::Value::Int(n)) => Some(*n as u64),
        _ => None,
    };
    let text = |g: &HashMap<String, redis::Value>, k: &str| match g.get(k) {
        Some(redis::Value::BulkString(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    };
    let groups = groups.iter().map(|g| Group { name: text(g, "name"), consumers: int(g, "consumers").unwrap_or(0), pending: int(g, "pending").unwrap_or(0), lag: int(g, "lag") }).collect();
    Ok(Stream { entries, groups })
}

/// What a row holds right now, in the form [`normal`] gives.
async fn current(con: &mut MultiplexedConnection, key: &str, kind: &str, id: &str) -> Result<Option<String>> {
    let c = match kind {
        "string" => cmd("GET").arg(key).to_owned(),
        "hash" => cmd("HGET").arg(key).arg(id).to_owned(),
        "zset" => cmd("ZSCORE").arg(key).arg(id).to_owned(),
        "list" => cmd("LINDEX").arg(key).arg(id).to_owned(),
        "set" => {
            let there: bool = cmd("SISMEMBER").arg(key).arg(id).query_async(con).await?;
            return Ok(there.then(String::new));
        }
        "json" => {
            let text: Option<String> = cmd("JSON.GET").arg(key).arg(id).query_async(con).await?;
            let found: Vec<&RawValue> = text.as_deref().map(|t| serde_json::from_str(t).unwrap_or_default()).unwrap_or_default();
            return Ok(found.first().map(|v| v.get().to_owned()));
        }
        _ => return Err(KeyError::Invalid("This kind of key can’t be edited here.".into())),
    };
    let v: Option<Vec<u8>> = c.query_async(con).await?;
    Ok(normal(kind, &v.map(|v| shown(v).0)))
}

/// Scores compare as numbers: Redis may write 1e3 where the user saw 1000.
fn normal(kind: &str, v: &Option<String>) -> Option<String> {
    match (kind, v) {
        ("zset", Some(s)) => Some(s.parse::<f64>().map_or_else(|_| s.clone(), |n| n.to_string())),
        _ => v.clone(),
    }
}

fn queue(p: &mut Pipeline, key: &str, kind: &str, c: &Change) -> Result<()> {
    let invalid = |m: &str| Err(KeyError::Invalid(m.into()));
    match (kind, &c.was, &c.now) {
        (_, None, None) => {}
        (_, was, now) if was == now => {}
        // KEEPTTL: a plain SET would drop the key's expiry.
        ("string", Some(_), Some(v)) => {
            p.cmd("SET").arg(key).arg(v).arg("KEEPTTL");
        }
        ("hash", _, Some(v)) => {
            p.cmd("HSET").arg(key).arg(&c.id).arg(v);
        }
        ("hash", _, None) => {
            p.cmd("HDEL").arg(key).arg(&c.id);
        }
        ("set", _, Some(_)) => {
            p.cmd("SADD").arg(key).arg(&c.id);
        }
        ("set", _, None) => {
            p.cmd("SREM").arg(key).arg(&c.id);
        }
        ("zset", _, Some(v)) => match v.trim().parse::<f64>() {
            Ok(n) if !n.is_nan() => {
            p.cmd("ZADD").arg(key).arg(v.trim()).arg(&c.id);
        }
            _ => return invalid("A score must be a number."),
        },
        ("zset", _, None) => {
            p.cmd("ZREM").arg(key).arg(&c.id);
        }
        ("list", Some(_), Some(v)) => {
            p.cmd("LSET").arg(key).arg(&c.id).arg(v);
        }
        ("json", Some(_), Some(v)) => {
            if serde_json::from_str::<&RawValue>(v).is_err() {
                return invalid("This isn’t valid JSON. Text needs double quotes around it.");
            }
            p.cmd("JSON.SET").arg(key).arg(&c.id).arg(v);
        }
        _ => return invalid("Rows can’t be added to or removed from this kind of key here."),
    }
    Ok(())
}

/// Escapes what Redis reads as a pattern.
pub(crate) fn literal(text: &str) -> String {
    text.chars().flat_map(|c| if matches!(c, '*' | '?' | '[' | ']' | '\\' | '^') { vec!['\\', c] } else { vec![c] }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_rows_are_read_a_few_at_a_time() {
        assert_eq!(fitting(Some(3000), 100, ROWS), 100, "small keys are read whole");
        assert_eq!(fitting(Some(50_000_000), 1_000_000, ROWS), ROWS, "many small rows");
        assert_eq!(fitting(Some(100 << 20), 100, ROWS), 4, "1 MB each");
        assert_eq!(fitting(Some(500 << 20), 2, ROWS), 1);
        assert_eq!(fitting(None, 9000, ROWS), 50);
        assert_eq!(fitting(Some(0), 0, ROWS), 1);
    }

    #[test]
    fn json_keeps_order_paths_and_digits() {
        let doc: &RawValue = serde_json::from_str(r#"{"z":12345678901234567890,"a b":{"c\"d":[true,null,{}]},"p":18.50}"#).unwrap();
        let (mut rows, mut n) = (Vec::new(), 0);
        flatten("$".into(), doc, &mut rows, &mut n);
        let got: Vec<_> = rows.iter().map(|r| (r.id.as_str(), r.value.as_str())).collect();
        assert_eq!(got, [(r#"$["z"]"#, "12345678901234567890"), (r#"$["a b"]["c\"d"][0]"#, "true"), (r#"$["a b"]["c\"d"][1]"#, "null"), (r#"$["a b"]["c\"d"][2]"#, "{}"), (r#"$["p"]"#, "18.50")]);
        assert_eq!(n, 5);
    }

    #[test]
    fn bytes_that_are_not_text_are_locked() {
        assert_eq!(row("f".into(), "Hà Nội".into()).locked, None);
        let r = row("f".into(), vec![0xff, b'a']);
        assert_eq!(r.value, "\\xffa");
        assert!(r.locked.is_some());
    }

    #[test]
    fn patterns_escape_only_what_redis_reads_as_one() {
        assert_eq!(literal("a[1]:b*"), "a\\[1\\]:b\\*");
        assert_eq!(literal("Hà:1"), "Hà:1");
    }

    #[test]
    fn scores_compare_as_numbers() {
        assert_eq!(normal("zset", &Some("1e3".into())), normal("zset", &Some("1000".into())));
        assert_ne!(normal("hash", &Some("1e3".into())), normal("hash", &Some("1000".into())));
    }
}
