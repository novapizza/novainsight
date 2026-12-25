//! Past values of Redis keys, kept in a local SQLite file. Redis keeps none, so
//! this holds only what NovaInsight saw: keys being watched, and every key it
//! wrote to, before and after.
//!
//! Values and copies are encrypted, and server and key names are stored only as
//! keyed hashes. What stays readable is when a version was made, by whom ("You"
//! or "Another client"), how many rows changed and how long the value is.
//!
//! Saved queries and unfinished SQL are in the same file, because SQL can hold
//! values too, and so is the list of connections. Of those, only their number
//! and length can be read.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::aead::{Aead, Generate, Key, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::doctor::Fix;
use crate::redis_keys::KeyView;

/// Versions kept per key. The oldest go first.
const KEEP: usize = 200;

/// One moment of a key: its value and, unless it was too big, a full copy
/// Redis can restore. No value means the key didn't exist.
#[derive(Clone, Debug, Default)]
pub struct Moment {
    pub view: Option<KeyView>,
    pub dump: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub id: i64,
    /// Milliseconds since 1970.
    pub at: i64,
    pub by: String,
    /// Rows that differ from the version before.
    pub changes: usize,
    /// The key didn't exist at this point.
    pub gone: bool,
    pub can_restore: bool,
}

/// The secret a history file is encrypted with.
pub type Secret = [u8; 32];

pub fn new_secret() -> Secret {
    Key::<XChaCha20Poly1305>::generate().into()
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("What NovaInsight saved on this computer can’t be decrypted.")]
    Locked,
    #[error("{0}")]
    Refused(&'static str),
}

pub(crate) type Result<T> = std::result::Result<T, StoreError>;

const NONCE: usize = 24;

pub(crate) struct Seal {
    cipher: XChaCha20Poly1305,
    names: Secret,
}

impl Seal {
    fn new(secret: &Secret) -> Self {
        let contents = blake3::derive_key("NovaInsight 2026 history contents", secret);
        Self { cipher: XChaCha20Poly1305::new(&contents.into()), names: blake3::derive_key("NovaInsight 2026 history names", secret) }
    }

    /// Finds a key's versions without storing its name.
    pub(crate) fn slot(&self, server: &str, key: &str) -> Vec<u8> {
        let mut h = blake3::Hasher::new_keyed(&self.names);
        h.update(&(server.len() as u64).to_le_bytes()).update(server.as_bytes()).update(key.as_bytes());
        h.finalize().as_bytes().to_vec()
    }

    /// `place` says where the data belongs, so it can't be read from anywhere else.
    pub(crate) fn close(&self, place: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        let nonce = XNonce::generate();
        let mut out = nonce.to_vec();
        out.extend(self.cipher.encrypt(&nonce, Payload { msg: data, aad: place }).map_err(|_| StoreError::Locked)?);
        Ok(out)
    }

    pub(crate) fn open(&self, place: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        let (nonce, data) = sealed.split_at_checked(NONCE).ok_or(StoreError::Locked)?;
        let nonce = XNonce::try_from(nonce).map_err(|_| StoreError::Locked)?;
        self.cipher.decrypt(&nonce, Payload { msg: data, aad: place }).map_err(|_| StoreError::Locked)
    }

    fn close_moment(&self, slot: &[u8], at: i64, view: Option<&[u8]>, dump: Option<&[u8]>) -> Result<(Blob, Blob)> {
        Ok((view.map(|v| self.close(&place(slot, at, b'v'), v)).transpose()?, dump.map(|d| self.close(&place(slot, at, b'd'), d)).transpose()?))
    }

    fn open_moment(&self, slot: &[u8], (at, view, dump): Sealed) -> Result<Moment> {
        let view = view.map(|v| self.open(&place(slot, at, b'v'), &v)).transpose()?;
        let view = view.map(|v| serde_json::from_slice(&v).map_err(|_| StoreError::Locked)).transpose()?;
        Ok(Moment { view, dump: dump.map(|d| self.open(&place(slot, at, b'd'), &d)).transpose()? })
    }
}

type Blob = Option<Vec<u8>>;

/// When it was, the encrypted view and the encrypted copy.
type Sealed = (i64, Blob, Blob);

fn sealed(r: &rusqlite::Row) -> rusqlite::Result<Sealed> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}

fn place(slot: &[u8], at: i64, part: u8) -> Vec<u8> {
    [slot, &at.to_le_bytes(), &[part]].concat()
}

pub struct Store {
    pub(crate) db: Mutex<Connection>,
    pub(crate) seal: Seal,
}

impl Store {
    /// Opens or creates a history file. `Locked` means another secret made it.
    pub fn open(path: &Path, secret: &Secret) -> Result<Self> {
        Self::with(Connection::open(path)?, secret)
    }

    pub fn in_memory() -> Result<Self> {
        Self::with(Connection::open_in_memory()?, &new_secret())
    }

    fn with(mut db: Connection, secret: &Secret) -> Result<Self> {
        let seal = Seal::new(secret);
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        // Deleted versions are overwritten, not just unlinked.
        db.execute_batch(
            "pragma journal_mode = wal; pragma secure_delete = on;
             create table if not exists about (name text primary key, value blob not null);
             create table if not exists sealed (
               id integer primary key autoincrement, slot blob not null,
               at integer not null, by text not null, changes integer not null, view blob, dump blob);
             create table if not exists queries (id integer primary key autoincrement, query blob not null);
             create table if not exists drafts (slot blob primary key, draft blob not null);
             create table if not exists fixes (id integer primary key autoincrement, slot blob not null, fix blob not null);
             create index if not exists sealed_slot on sealed (slot, id);",
        )?;
        // Written with the first secret, and proof of it ever after.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match tx.query_row("select value from about where name = 'proof'", [], |r| r.get::<_, Vec<u8>>(0)).optional()? {
            Some(proof) => drop(seal.open(b"proof", &proof)?),
            None => drop(tx.execute("insert into about values ('proof', ?)", [seal.close(b"proof", b"NovaInsight")?])?),
        }
        let converted = convert(&tx, &seal)?;
        tx.commit()?;
        // The write-ahead log may hold old plain pages until it's emptied.
        db.execute_batch(if converted { "vacuum; pragma wal_checkpoint(truncate);" } else { "pragma wal_checkpoint(truncate);" })?;
        Ok(Self { db: Mutex::new(db), seal })
    }

    /// Records what the key looks like now, if that's news. Returns whether it was.
    pub fn saw(&self, server: &str, key: &str, now: &Moment) -> Result<bool> {
        self.record(server, key, None, now)
    }

    /// Records the result of the user's own action.
    pub fn did(&self, server: &str, key: &str, by: &str, now: &Moment) -> Result<bool> {
        self.record(server, key, Some(by), now)
    }

    fn record(&self, server: &str, key: &str, by: Option<&str>, now: &Moment) -> Result<bool> {
        let slot = self.seal.slot(server, key);
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let last = tx
            .query_row("select at, view, dump from sealed where slot = ? order by id desc limit 1", [&slot], sealed)
            .optional()?
            .map(|s| self.seal.open_moment(&slot, s))
            .transpose()?;
        let changes = match &last {
            // Nothing to remember about a key that was never there.
            None if now.view.is_none() => return Ok(false),
            None => 0,
            Some(last) => {
                let n = changes(last, now);
                if n == 0 {
                    return Ok(false);
                }
                n
            }
        };
        let by = by.unwrap_or(if last.is_none() { "First seen" } else { "Another client" });
        let at = now_ms();
        let view = now.view.as_ref().map(|v| serde_json::to_vec(v).expect("a view is plain data"));
        let (view, dump) = self.seal.close_moment(&slot, at, view.as_deref(), now.dump.as_deref())?;
        tx.execute("insert into sealed (slot, at, by, changes, view, dump) values (?, ?, ?, ?, ?, ?)", params![slot, at, by, changes as i64, view, dump])?;
        tx.execute("delete from sealed where slot = ?1 and id not in (select id from sealed where slot = ?1 order by id desc limit ?2)", params![slot, KEEP as i64])?;
        tx.commit()?;
        Ok(true)
    }

    /// Every version of a key, oldest first.
    pub fn versions(&self, server: &str, key: &str) -> Result<Vec<Version>> {
        let db = self.db.lock().unwrap();
        let mut q = db.prepare("select id, at, by, changes, view is null, dump is not null from sealed where slot = ? order by id")?;
        let rows = q.query_map([self.seal.slot(server, key)], |r| Ok(Version { id: r.get(0)?, at: r.get(1)?, by: r.get(2)?, changes: r.get::<_, i64>(3)? as usize, gone: r.get(4)?, can_restore: r.get(5)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One version, if it belongs to this key.
    pub fn moment(&self, server: &str, key: &str, id: i64) -> Result<Option<Moment>> {
        let slot = self.seal.slot(server, key);
        let found = self.db.lock().unwrap().query_row("select at, view, dump from sealed where id = ? and slot = ?", params![id, slot], sealed).optional()?;
        found.map(|s| self.seal.open_moment(&slot, s)).transpose()
    }

    pub fn clear(&self, server: &str, key: &str) -> Result<()> {
        self.db.lock().unwrap().execute("delete from sealed where slot = ?", [self.seal.slot(server, key)])?;
        Ok(())
    }
}

/// Single pieces of data under a name, encrypted.
impl Store {
    pub fn keep(&self, name: &str, data: &[u8]) -> Result<()> {
        let place = format!("kept {name}");
        let sealed = self.seal.close(place.as_bytes(), data)?;
        self.db.lock().unwrap().execute("insert or replace into about values (?, ?)", params![place, sealed])?;
        Ok(())
    }

    pub fn kept(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let place = format!("kept {name}");
        let found: Option<Vec<u8>> = self.db.lock().unwrap().query_row("select value from about where name = ?", [&place], |r| r.get(0)).optional()?;
        found.map(|sealed| self.seal.open(place.as_bytes(), &sealed)).transpose()
    }
}

/// What Doctor changed, so it can be undone later. Encrypted like the rest.
impl Store {
    fn seal_fix(&self, slot: &[u8], fix: &Fix) -> Result<Vec<u8>> {
        self.seal.close(&place(slot, 0, b'f'), &serde_json::to_vec(fix).expect("a fix is plain data"))
    }

    pub fn add_fix(&self, server: &str, fix: &Fix) -> Result<i64> {
        // No key is called this: names are hashed with the server's length in front.
        let slot = self.seal.slot("doctor", server);
        let sealed = self.seal_fix(&slot, fix)?;
        let db = self.db.lock().unwrap();
        db.execute("insert into fixes (slot, fix) values (?, ?)", params![slot, sealed])?;
        Ok(db.last_insert_rowid())
    }

    pub fn update_fix(&self, fix: &Fix) -> Result<()> {
        let db = self.db.lock().unwrap();
        let slot: Vec<u8> = db.query_row("select slot from fixes where id = ?", [fix.id], |r| r.get(0))?;
        db.execute("update fixes set fix = ? where id = ?", params![self.seal_fix(&slot, fix)?, fix.id])?;
        Ok(())
    }

    pub fn drop_fix(&self, id: i64) -> Result<()> {
        self.db.lock().unwrap().execute("delete from fixes where id = ?", [id])?;
        Ok(())
    }

    /// Fixes that can still be undone, newest first.
    pub fn fixes(&self, server: &str) -> Result<Vec<Fix>> {
        let slot = self.seal.slot("doctor", server);
        let db = self.db.lock().unwrap();
        let mut q = db.prepare("select id, fix from fixes where slot = ? order by id desc")?;
        let rows: Vec<(i64, Vec<u8>)> = q.query_map([&slot], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (id, sealed) in rows {
            let fix: Fix = serde_json::from_slice(&self.seal.open(&place(&slot, 0, b'f'), &sealed)?).map_err(|_| StoreError::Locked)?;
            // Once the last key is gone there's nothing left to undo.
            if fix.from + fix.spread > now_ms() {
                out.push(Fix { id, ..fix });
            }
        }
        Ok(out)
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

/// Encrypts what versions before 2026-12-25 kept as plain text.
fn convert(tx: &Transaction, seal: &Seal) -> Result<bool> {
    if !tx.prepare("select 1 from sqlite_master where type = 'table' and name = 'versions'")?.exists([])? {
        return Ok(false);
    }
    {
        let mut old = tx.prepare("select server, key, at, by, changes, view, dump from versions order by id")?;
        let mut rows = old.query([])?;
        while let Some(r) = rows.next()? {
            let (server, key, at, by, changes): (String, String, i64, String, i64) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            let (view, dump): (Option<String>, Option<Vec<u8>>) = (r.get(5)?, r.get(6)?);
            let slot = seal.slot(&server, &key);
            let (view, dump) = seal.close_moment(&slot, at, view.as_deref().map(str::as_bytes), dump.as_deref())?;
            tx.execute("insert into sealed (slot, at, by, changes, view, dump) values (?, ?, ?, ?, ?, ?)", params![slot, at, by, changes, view, dump])?;
        }
    }
    tx.execute_batch("drop table versions")?;
    Ok(true)
}

/// Rows that differ. When only part of a big key is in view, a difference
/// elsewhere still counts as one.
fn changes(a: &Moment, b: &Moment) -> usize {
    match (&a.view, &b.view) {
        (None, None) => 0,
        (Some(v), None) | (None, Some(v)) => v.rows.len().max(1),
        (Some(x), Some(y)) => match x.differences(y) {
            0 if (x.truncated || y.truncated || x.kind == "stream") && a.dump != b.dump => 1,
            n => n,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redis_keys::Row;

    fn moment(rows: &[(&str, &str)]) -> Moment {
        let rows = rows.iter().map(|(id, value)| Row { id: (*id).into(), value: (*value).into(), locked: None }).collect();
        Moment { view: Some(KeyView { key: "k".into(), kind: "hash".into(), rows, ..KeyView::default() }), dump: Some(vec![1]) }
    }

    #[test]
    fn records_only_news_and_counts_changes() {
        let s = Store::in_memory().unwrap();
        assert!(!s.saw("a", "k", &Moment::default()).unwrap(), "a key that never existed");
        assert!(s.saw("a", "k", &moment(&[("x", "1"), ("y", "2")])).unwrap());
        assert!(!s.saw("a", "k", &moment(&[("y", "2"), ("x", "1")])).unwrap(), "same fields in another order");
        assert!(s.saw("a", "k", &moment(&[("x", "9"), ("z", "3")])).unwrap());
        assert!(s.did("a", "k", "You", &Moment::default()).unwrap());
        let v = s.versions("a", "k").unwrap();
        let seen: Vec<_> = v.iter().map(|v| (v.by.as_str(), v.changes, v.gone)).collect();
        assert_eq!(seen, [("First seen", 0, false), ("Another client", 3, false), ("You", 2, true)]);
        assert!(s.versions("b", "k").unwrap().is_empty(), "servers don't share history");
        assert!(s.moment("b", "k", v[0].id).unwrap().is_none());
        assert_eq!(s.moment("a", "k", v[0].id).unwrap().unwrap().view.unwrap().rows[0].value, "1");
        s.clear("a", "k").unwrap();
        assert!(s.versions("a", "k").unwrap().is_empty());
    }

    /// Every byte the history left on disk, the write-ahead log included.
    fn on_disk(dir: &Path) -> Vec<u8> {
        std::fs::read_dir(dir).unwrap().flat_map(|f| std::fs::read(f.unwrap().path()).unwrap()).collect()
    }

    fn has(bytes: &[u8], text: &str) -> bool {
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nova-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn nothing_readable_reaches_the_disk() {
        let (dir, secret) = (folder("sealed"), new_secret());
        let mut m = moment(&[("email", "ada@example.com")]);
        m.dump = Some(b"dump-of-ada".to_vec());
        let s = Store::open(&dir.join("h.db"), &secret).unwrap();
        s.saw("prod.example:6379/0", "user:ada", &m).unwrap();
        let bytes = on_disk(&dir);
        for text in ["ada@example.com", "email", "dump-of-ada", "user:ada", "prod.example"] {
            assert!(!has(&bytes, text), "{text} is readable");
        }
        drop(s);
        let s = Store::open(&dir.join("h.db"), &secret).unwrap();
        let v = s.versions("prod.example:6379/0", "user:ada").unwrap();
        let back = s.moment("prod.example:6379/0", "user:ada", v[0].id).unwrap().unwrap();
        assert_eq!((back.view.unwrap().rows[0].value.as_str(), back.dump), ("ada@example.com", m.dump));
        drop(s);
        assert!(matches!(Store::open(&dir.join("h.db"), &new_secret()), Err(StoreError::Locked)), "another secret");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn plain_history_is_converted_and_wiped() {
        let (dir, secret) = (folder("convert"), new_secret());
        let old = Connection::open(dir.join("h.db")).unwrap();
        old.execute_batch(
            "pragma journal_mode = wal;
             create table versions (id integer primary key autoincrement, server text not null, key text not null,
               at integer not null, by text not null, changes integer not null, view text, dump blob);
             create index versions_key on versions (server, key, id);",
        )
        .unwrap();
        for (at, value) in [(1, "plain-one"), (2, "plain-two")] {
            let view = serde_json::to_string(&moment(&[("x", value)]).view).unwrap();
            old.execute("insert into versions (server, key, at, by, changes, view, dump) values ('srv-plain', 'key-plain', ?, 'You', 1, ?, ?)", params![at, view, b"dump-plain".to_vec()]).unwrap();
        }
        old.execute("insert into versions (server, key, at, by, changes) values ('srv-plain', 'key-plain', 3, 'You', 1)", []).unwrap();
        assert!(has(&on_disk(&dir), "plain-one"));
        drop(old);
        let s = Store::open(&dir.join("h.db"), &secret).unwrap();
        assert!(!has(&on_disk(&dir), "plain"), "old text is still there");
        let v = s.versions("srv-plain", "key-plain").unwrap();
        assert_eq!(v.iter().map(|v| (v.at, v.gone, v.can_restore)).collect::<Vec<_>>(), [(1, false, true), (2, false, true), (3, true, false)]);
        let two = s.moment("srv-plain", "key-plain", v[1].id).unwrap().unwrap();
        assert_eq!((two.view.unwrap().rows[0].value.as_str(), two.dump.unwrap().as_slice()), ("plain-two", b"dump-plain".as_slice()));
        drop(s);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_the_newest_versions() {
        let s = Store::in_memory().unwrap();
        for i in 0..KEEP + 5 {
            s.saw("a", "k", &moment(&[("x", &i.to_string())])).unwrap();
        }
        let v = s.versions("a", "k").unwrap();
        assert_eq!(v.len(), KEEP);
        assert_eq!(s.moment("a", "k", v[0].id).unwrap().unwrap().view.unwrap().rows[0].value, "5");
    }
}
