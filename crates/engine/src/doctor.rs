//! Looks for what wastes memory or slows Redis down, and fixes what can be
//! fixed from here. The checkup only reads. It reports numbers; the interface
//! puts them into words.
//!
//! The one fix sets an expiry on keys that have none. Redis then deletes them,
//! so it has to be possible to take it back: every key gets a time worked out
//! from its own name, and undoing removes the expiry only where it's still
//! exactly that. An expiry someone else set is never touched.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use redis::aio::{ConnectionLike, MultiplexedConnection};
use redis::{Value, cmd, pipe};
use serde::{Deserialize, Serialize};

use crate::history::{Store, now_ms};
use crate::redis_keys::{KeyError, Server, literal};
use crate::redis_map::{Biggest, MapError, Node, Snapshot, prefix, scan_on};

type Result<T> = std::result::Result<T, KeyError>;

/// Up to this many keys, every one is measured instead of a sample.
const MEASURE_ALL: u64 = 200_000;
/// Findings about less than this share of the data aren't worth anyone's time.
const WORTH: f64 = 0.01;
const BIG_KEY: u64 = 1024 * 1024;
const BIG_KEYS: usize = 5;
const SLOW_US: i64 = 10_000;
const SLOW_WITHIN: i64 = 24 * 3600;
const FIX_BATCH: usize = 200;
const MONTH: i64 = 30 * 24 * 3600;
/// Parts of names that say the data is made to be thrown away.
const PASSING: [&str; 13] = ["cache", "caches", "cached", "session", "sessions", "tmp", "temp", "lock", "locks", "rate", "ratelimit", "otp", "token"];

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Finding {
    /// The last background save failed: a restart would lose data.
    SaveFailed,
    MemoryFull { used: u64, limit: u64, policy: String },
    NoLimit { used: u64 },
    Fragmented { ratio: f64, used: u64 },
    /// Keys under a prefix that never expire. `passing` when the name says they
    /// should, otherwise most of them haven't been used for a month.
    NeverExpires { path: Vec<String>, passing: bool, keys: f64, bytes: f64, never: f64, stale: f64, stale_bytes: f64, idle: [f64; 4] },
    BigKey { key: String, #[serde(rename = "type")] kind: String, bytes: u64, length: u64 },
    /// Commands from the slow log of the last day, slowest first.
    Slow { commands: Vec<SlowCommand> },
    Hot { keys: Vec<HotKey> },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlowCommand {
    pub command: String,
    /// The first argument of the slowest call.
    pub argument: Option<String>,
    pub count: u64,
    pub max_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HotKey {
    pub key: String,
    /// Redis's own counter, 0 to 255. It grows slower the higher it gets.
    pub uses: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkup {
    pub at: i64,
    pub keys: u64,
    /// Memory of all keys, estimated unless `measured_all`.
    pub bytes: f64,
    pub measured_all: bool,
    pub findings: Vec<Finding>,
    /// What couldn't be checked, and why.
    pub missing: Vec<String>,
    /// Whether this server has what the fix needs.
    pub can_fix: bool,
    /// Redis or Valkey.
    pub server: crate::product::Product,
}

/// An expiry set on many keys at once, and all that's needed to undo it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fix {
    #[serde(default)]
    pub id: i64,
    pub at: i64,
    pub path: Vec<String>,
    /// Only keys unused for a month.
    pub stale_only: bool,
    /// The first key goes at `from`, the last before `from + spread`.
    pub from: i64,
    pub spread: i64,
    pub changed: u64,
}

impl Fix {
    /// Spread out, so the keys don't all disappear in the same moment.
    fn time(&self, key: &[u8]) -> i64 {
        let h = blake3::hash(key);
        let n = u64::from_le_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"));
        self.from + (n % self.spread.max(1) as u64) as i64
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub changed: u64,
}

impl From<MapError> for KeyError {
    fn from(e: MapError) -> Self {
        match e {
            MapError::Address(e) => *e,
            MapError::Connect(e) | MapError::Scan(e) => KeyError::Redis(e),
        }
    }
}

impl Server {
    /// None when `stop` ended it.
    pub async fn check_up(&self, stop: &AtomicBool, mut on_progress: impl FnMut(Progress)) -> Result<Option<Checkup>> {
        let mut con = self.connect().await?;
        let total: u64 = cmd("DBSIZE").query_async(&mut con).await?;
        let measured_all = total <= MEASURE_ALL;
        let mut last: Option<Snapshot> = None;
        scan_on(&mut con, Duration::from_millis(400), stop, measured_all, |s| {
            on_progress(Progress { done: s.scanned, total: s.total_keys, changed: 0 });
            last = Some(s);
        })
        .await?;
        let Some(shot) = last.filter(|s| s.done) else { return Ok(None) };

        let info: String = cmd("INFO").query_async(&mut con).await?;
        let info = Info(&info);
        let mut missing = shot.missing.clone();
        // Danger first, then what there is to win, then advice about the setup.
        let (mut findings, setup): (Vec<_>, Vec<_>) = info.findings().into_iter().partition(|f| matches!(f, Finding::SaveFailed | Finding::MemoryFull { .. }));
        let mut waste = never_expires(&shot.root);
        waste.sort_by(|a, b| gain(b).total_cmp(&gain(a)));
        findings.extend(waste);
        findings.extend(big_keys(&mut con, &shot.biggest).await?);
        match cmd("SLOWLOG").arg("GET").arg(256).query_async::<Value>(&mut con).await {
            Ok(log) => {
                let (now, _): (i64, i64) = cmd("TIME").query_async(&mut con).await?;
                let commands = slow_commands(&log, now - SLOW_WITHIN);
                if !commands.is_empty() {
                    findings.push(Finding::Slow { commands });
                }
            }
            Err(e) if e.is_io_error() || e.is_connection_dropped() => return Err(e.into()),
            Err(e) => missing.push(match crate::redis_map::refusal(&e) {
                crate::redis_map::Refusal::User => "This user may not run SLOWLOG, so slow commands are missing.".into(),
                crate::redis_map::Refusal::Server => "This server doesn’t run SLOWLOG, so slow commands are missing.".into(),
            }),
        }
        if info.lfu() {
            if let Some(f) = hot(&shot.busiest) {
                findings.push(f);
            }
        } else {
            missing.push("Hot keys weren’t checked. Redis only counts how often keys are used under an LFU memory policy.".into());
        }
        findings.extend(setup);
        if !measured_all {
            missing.push("This database is big, so keys were sampled. A single huge key can be missed.".into());
        }
        Ok(Some(Checkup { at: now_ms(), keys: shot.total_keys, bytes: shot.root.bytes, measured_all, findings, missing, can_fix: info.major() >= 7, server: shot.server }))
    }

    /// Sets an expiry of about `days` on the keys under `path` that have none.
    /// The fix is on record before the first key changes, so stopping halfway,
    /// or crashing, still leaves something to undo.
    pub async fn expire_under(&self, history: &Store, path: Vec<String>, days: i64, stale_only: bool, stop: &AtomicBool, mut on_progress: impl FnMut(Progress)) -> Result<Fix> {
        self.guard()?;
        if path.is_empty() || !(1..=365).contains(&days) {
            return Err(KeyError::Invalid("Pick a prefix, and between 1 and 365 days.".into()));
        }
        let mut con = self.connect().await?;
        let info: String = cmd("INFO").arg("server").query_async(&mut con).await?;
        if Info(&info).major() < 7 {
            return Err(KeyError::Invalid("This needs Redis 7 or newer.".into()));
        }
        // The server's clock decides when keys go, so it sets the time too.
        let (secs, _): (i64, i64) = cmd("TIME").query_async(&mut con).await?;
        let length = days * 24 * 3600 * 1000;
        let mut fix = Fix { id: 0, at: now_ms(), path, stale_only, from: secs * 1000 + length, spread: length / 10, changed: 0 };
        fix.id = history.add_fix(&self.name, &fix)?;
        let r = self.each_under(&mut con, &fix, stop, &mut on_progress, async |con, keys, fix| {
            let keys = if fix.stale_only { stale(con, keys).await? } else { keys };
            if keys.is_empty() {
                return Ok(0);
            }
            let mut p = pipe();
            for k in &keys {
                p.cmd("PEXPIREAT").arg(k).arg(fix.time(k)).arg("NX");
            }
            Ok(p.query_async::<Vec<u64>>(con).await?.iter().sum())
        })
        .await;
        match r {
            Ok(n) | Err((n, _)) => fix.changed = n,
        }
        // Batches cut off by an error may have changed keys nobody counted.
        if r.is_ok() && fix.changed == 0 { history.drop_fix(fix.id)? } else { history.update_fix(&fix)? }
        r.map(|_| fix).map_err(|(_, e)| e)
    }

    /// Takes a fix back. Returns how many keys keep living because of it.
    pub async fn undo_expire(&self, history: &Store, id: i64, stop: &AtomicBool, mut on_progress: impl FnMut(Progress)) -> Result<u64> {
        self.guard()?;
        let fix = history.fixes(&self.name)?.into_iter().find(|f| f.id == id).ok_or(KeyError::Gone)?;
        let mut con = self.connect().await?;
        let n = self
            .each_under(&mut con, &fix, stop, &mut on_progress, async |con, keys, fix| {
                let mut p = pipe();
                for k in &keys {
                    p.cmd("PEXPIRETIME").arg(k);
                }
                let times: Vec<i64> = p.query_async(con).await?;
                let ours: Vec<_> = keys.iter().zip(times).filter(|(k, t)| *t == fix.time(k)).map(|(k, _)| k).collect();
                if ours.is_empty() {
                    return Ok(0);
                }
                let mut p = pipe();
                for k in ours {
                    p.cmd("PERSIST").arg(k);
                }
                Ok(p.query_async::<Vec<u64>>(con).await?.iter().sum())
            })
            .await
            .map_err(|(_, e)| e)?;
        // Stopped halfway, there's still something to undo.
        if !stop.load(Ordering::Relaxed) {
            history.drop_fix(id)?;
        }
        Ok(n)
    }

    /// Runs `act` on every key under the fix's prefix, a batch at a time, resting
    /// as long as each batch took so other clients get their turn. An error comes
    /// with the number of keys changed before it.
    async fn each_under(
        &self,
        con: &mut MultiplexedConnection,
        fix: &Fix,
        stop: &AtomicBool,
        on_progress: &mut impl FnMut(Progress),
        act: impl AsyncFn(&mut MultiplexedConnection, Vec<Vec<u8>>, &Fix) -> Result<u64>,
    ) -> std::result::Result<u64, (u64, KeyError)> {
        let mut changed = 0;
        let fail = |n: u64| move |e: redis::RedisError| (n, KeyError::Redis(e));
        let total: u64 = cmd("DBSIZE").query_async(con).await.map_err(fail(0))?;
        let (mut cursor, mut done) = ("0".to_owned(), 0);
        let pattern = pattern(&fix.path);
        while !stop.load(Ordering::Relaxed) {
            let started = std::time::Instant::now();
            let (next, keys): (String, Vec<Vec<u8>>) = cmd("SCAN").arg(&cursor).arg("MATCH").arg(&pattern).arg("COUNT").arg(500).query_async(con).await.map_err(fail(changed))?;
            // The pattern is only a first cut: the map's own rule decides.
            let keys: Vec<_> = keys.into_iter().filter(|k| prefix(&String::from_utf8_lossy(k)).starts_with(&fix.path)).collect();
            for batch in keys.chunks(FIX_BATCH) {
                // Someone may lock the connection while this runs.
                self.guard().map_err(|e| (changed, e))?;
                changed += act(con, batch.to_vec(), fix).await.map_err(|e| (changed, e))?;
            }
            done += 500;
            on_progress(Progress { done: done.min(total), total, changed });
            cursor = next;
            if cursor == "0" {
                break;
            }
            tokio::time::sleep(started.elapsed().min(Duration::from_millis(100))).await;
        }
        Ok(changed)
    }
}

/// Of these keys, the ones nobody has used for a month.
async fn stale(con: &mut MultiplexedConnection, keys: Vec<Vec<u8>>) -> Result<Vec<Vec<u8>>> {
    let mut p = pipe();
    for k in &keys {
        p.cmd("OBJECT").arg("IDLETIME").arg(k);
    }
    // Raw replies: a key that's gone answers with an error of its own.
    let idle = con.req_packed_commands(&p, 0, keys.len()).await?;
    if let Some(Value::ServerError(e)) = idle.iter().find(|v| matches!(v, Value::ServerError(e) if !e.to_string().to_lowercase().contains("no such key"))) {
        return Err(KeyError::Invalid(format!("Redis doesn’t say when keys were last used: {e}")));
    }
    Ok(keys.into_iter().zip(idle).filter(|(_, v)| matches!(v, Value::Int(s) if *s >= MONTH)).map(|(k, _)| k).collect())
}

fn pattern(path: &[String]) -> String {
    let parts: Vec<String> = path.iter().map(|p| if p == "*" { p.clone() } else { literal(p) }).collect();
    format!("{}*", parts.join(":"))
}

fn gain(f: &Finding) -> f64 {
    match f {
        Finding::NeverExpires { stale_bytes, bytes, passing, .. } => *stale_bytes + if *passing { bytes * 1e-6 } else { 0.0 },
        _ => 0.0,
    }
}

/// The widest prefixes whose keys never expire and either should by their name
/// or are mostly unused.
fn never_expires(root: &Node) -> Vec<Finding> {
    fn visit(n: &Node, path: &mut Vec<String>, worth: f64, out: &mut Vec<Finding>) {
        // "(3 smaller)" and the like aren't prefixes.
        if n.name.starts_with('(') || n.bytes < worth || n.keys < 1.0 {
            return;
        }
        path.push(n.name.clone());
        let never = n.ttl[0];
        let passing = path.iter().flat_map(|p| p.split(|c: char| !c.is_alphanumeric())).any(|w| PASSING.contains(&w.to_lowercase().as_str()));
        if never >= n.keys * 0.9 && (passing || n.stale >= n.keys * 0.5 && n.stale_bytes >= worth) {
            out.push(Finding::NeverExpires { path: path.clone(), passing, keys: n.keys, bytes: n.bytes, never, stale: n.stale, stale_bytes: n.stale_bytes, idle: n.idle });
        } else {
            n.children.iter().for_each(|c| visit(c, path, worth, out));
        }
        path.pop();
    }
    let mut out = Vec::new();
    root.children.iter().for_each(|c| visit(c, &mut Vec::new(), root.bytes * WORTH, &mut out));
    out
}

async fn big_keys(con: &mut MultiplexedConnection, biggest: &[Biggest]) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for b in biggest.iter().filter(|b| b.bytes >= BIG_KEY).take(BIG_KEYS) {
        let length = match b.kind {
            "string" => cmd("STRLEN"),
            "hash" => cmd("HLEN"),
            "set" => cmd("SCARD"),
            "zset" => cmd("ZCARD"),
            "list" => cmd("LLEN"),
            "stream" => cmd("XLEN"),
            _ => {
                out.push(Finding::BigKey { key: b.key.clone(), kind: b.kind.into(), bytes: b.bytes, length: 0 });
                continue;
            }
        }
        .arg(&b.key)
        .query_async(con)
        .await;
        // It may be gone or replaced by now.
        if let Ok(length) = length {
            out.push(Finding::BigKey { key: b.key.clone(), kind: b.kind.into(), bytes: b.bytes, length });
        }
    }
    Ok(out)
}

fn slow_commands(log: &Value, since: i64) -> Vec<SlowCommand> {
    fn text(v: &Value) -> String {
        match v {
            Value::BulkString(b) => String::from_utf8_lossy(b).into_owned(),
            Value::SimpleString(s) => s.clone(),
            _ => String::new(),
        }
    }
    let mut by: HashMap<String, SlowCommand> = HashMap::new();
    let Value::Array(entries) = log else { return Vec::new() };
    for e in entries {
        let Value::Array(e) = e else { continue };
        let [_, Value::Int(at), Value::Int(us), Value::Array(args), ..] = e.as_slice() else { continue };
        if *at < since || *us < SLOW_US || args.is_empty() {
            continue;
        }
        let command = text(&args[0]).to_uppercase();
        let argument = args.get(1).map(|a| text(a).chars().take(80).collect::<String>());
        let ms = *us as f64 / 1000.0;
        let c = by.entry(command.clone()).or_insert_with(|| SlowCommand { command, argument: None, count: 0, max_ms: 0.0 });
        c.count += 1;
        if ms > c.max_ms {
            (c.max_ms, c.argument) = (ms, argument);
        }
    }
    let mut list: Vec<_> = by.into_values().collect();
    list.sort_by(|a, b| b.max_ms.total_cmp(&a.max_ms));
    list.truncate(6);
    list
}

/// Keys used far more than most. The counter is logarithmic: by default it
/// takes tens of thousands of uses to reach 100.
fn hot(busiest: &[(u64, String)]) -> Option<Finding> {
    let keys: Vec<_> = busiest.iter().filter(|(uses, _)| *uses >= 100).take(5).map(|(uses, key)| HotKey { key: key.clone(), uses: *uses }).collect();
    (!keys.is_empty()).then_some(Finding::Hot { keys })
}

struct Info<'a>(&'a str);

impl Info<'_> {
    fn text(&self, name: &str) -> &str {
        self.0.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':')).unwrap_or("").trim()
    }

    fn number(&self, name: &str) -> f64 {
        self.text(name).parse().unwrap_or(0.0)
    }

    /// Valkey counts as the Redis it forked from.
    fn major(&self) -> u32 {
        crate::product::redis_major(self.0)
    }

    fn lfu(&self) -> bool {
        self.text("maxmemory_policy").contains("lfu")
    }

    fn findings(&self) -> Vec<Finding> {
        let (used, limit) = (self.number("used_memory"), self.number("maxmemory"));
        let mut out = Vec::new();
        if self.text("rdb_last_bgsave_status") == "err" {
            out.push(Finding::SaveFailed);
        }
        if limit > 0.0 && used >= limit * 0.9 {
            out.push(Finding::MemoryFull { used: used as u64, limit: limit as u64, policy: self.text("maxmemory_policy").into() });
        }
        // A user without access to these gets no such lines, which isn't a finding.
        if limit == 0.0 && !self.text("maxmemory").is_empty() {
            out.push(Finding::NoLimit { used: used as u64 });
        }
        let ratio = self.number("mem_fragmentation_ratio");
        // Below this size the ratio says little.
        if ratio >= 1.5 && used >= 100e6 {
            out.push(Finding::Fragmented { ratio, used: used as u64 });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, keys: f64, never: f64, stale: f64, children: Vec<Node>) -> Node {
        Node { name: name.into(), keys, bytes: keys * 100.0, ttl: [never, 0.0, 0.0, keys - never], stale, stale_bytes: stale * 100.0, children, ..Node::default() }
    }

    #[test]
    fn finds_the_widest_prefix_that_should_expire() {
        let root = node("", 1000.0, 0.0, 0.0, vec![
            node("cache", 400.0, 200.0, 0.0, vec![node("page", 200.0, 0.0, 0.0, vec![]), node("meta", 200.0, 200.0, 0.0, vec![node("hero", 200.0, 200.0, 0.0, vec![])])]),
            node("cart", 300.0, 300.0, 290.0, vec![node("(2 smaller)", 300.0, 300.0, 290.0, vec![])]),
            node("user", 295.0, 295.0, 0.0, vec![]),
            node("tmp", 5.0, 5.0, 5.0, vec![]),
        ]);
        let found: Vec<_> = never_expires(&root).into_iter().map(|f| match f {
            Finding::NeverExpires { path, passing, .. } => (path.join(":"), passing),
            f => panic!("{f:?}"),
        }).collect();
        assert_eq!(found, [("cache:meta".into(), true), ("cart".into(), false)], "in-use data and crumbs are left alone");
    }

    #[test]
    fn reads_the_slow_log() {
        let s = |t: &str| Value::BulkString(t.as_bytes().to_vec());
        let entry = |at, us, args: &[&str]| Value::Array(vec![Value::Int(1), Value::Int(at), Value::Int(us), Value::Array(args.iter().map(|a| s(a)).collect()), s("addr"), s("")]);
        let log = Value::Array(vec![entry(100, 12_000, &["hgetall", "a"]), entry(100, 412_000, &["KEYS", "session:*"]), entry(100, 90_000, &["keys", "x"]), entry(1, 900_000, &["DEL", "old"]), entry(100, 500, &["GET", "quick"])]);
        let got = slow_commands(&log, 50);
        assert_eq!(got.iter().map(|c| (c.command.as_str(), c.argument.as_deref().unwrap(), c.count, c.max_ms)).collect::<Vec<_>>(), [("KEYS", "session:*", 2, 412.0), ("HGETALL", "a", 1, 12.0)]);
    }

    #[test]
    fn reads_server_facts() {
        let kinds = |t: &str| Info(t).findings();
        assert_eq!(kinds("used_memory:950\r\nmaxmemory:1000\r\nmaxmemory_policy:noeviction\r\nrdb_last_bgsave_status:err\r\n"), [Finding::SaveFailed, Finding::MemoryFull { used: 950, limit: 1000, policy: "noeviction".into() }]);
        assert_eq!(kinds("used_memory:950\r\nmaxmemory:0\r\nrdb_last_bgsave_status:ok\r\nmem_fragmentation_ratio:9.1\r\n"), [Finding::NoLimit { used: 950 }]);
        assert!(kinds("redis_version:8.2.1\r\n").is_empty());
        assert_eq!(Info("redis_version:8.2.1").major(), 8);
    }

    #[test]
    fn expiry_times_are_spread_and_repeatable() {
        let f = Fix { id: 1, at: 0, path: vec!["a".into()], stale_only: false, from: 1000, spread: 100, changed: 0 };
        let times: std::collections::HashSet<i64> = (0..500).map(|i| f.time(format!("a:{i}").as_bytes())).collect();
        assert!(times.len() > 90 && times.iter().all(|t| (1000..1100).contains(t)));
        assert_eq!(f.time(b"a:1"), f.time(b"a:1"));
        assert_eq!(pattern(&["user".into(), "*".into(), "ca[r]t".into()]), "user:*:ca\\[r\\]t*");
    }

    #[test]
    fn hot_keys_need_a_high_count() {
        assert!(hot(&[(40, "a".into())]).is_none());
        assert_eq!(hot(&[(200, "a".into()), (9, "b".into())]), Some(Finding::Hot { keys: vec![HotKey { key: "a".into(), uses: 200 }] }));
    }
}
