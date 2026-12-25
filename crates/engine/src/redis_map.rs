//! The keyspace map: which key prefixes use the memory.
//!
//! SCAN walks hash buckets, so the keys it returns come in an order unrelated
//! to their names. Any part of a scan is therefore a fair sample of the whole,
//! and the map can show a picture early and sharpen it as the scan goes on:
//! a prefix's key count is its share of the keys seen so far times DBSIZE.
//!
//! Type, expiry, last use and size cost one command each per key, so they are
//! read for a sample only: the first keys of every prefix, then one in
//! `SAMPLE_STRIDE`. Everything here is read-only and leaves a key's last-used
//! time alone.
//!
//! Some servers, such as ElastiCache Serverless, don't run MEMORY USAGE at all.
//! There a short read-only script measures each key on the server, so the value
//! never crosses the network: a string's length, or the length of the DUMP of
//! anything else. That leaves out Redis's own overhead, and DUMP compresses.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use redis::aio::{ConnectionLike, MultiplexedConnection};
use redis::{AsyncConnectionConfig, Pipeline, Value, cmd, pipe};
use serde::Serialize;

const DEPTH: usize = 3;
/// Keys per SCAN call. Redis serves nobody else during a call, so this bounds
/// the delay the scan adds for other clients.
const SCAN_COUNT: usize = 500;
/// Keys whose details are read in one pipeline, for the same reason.
const DETAIL_BATCH: usize = 25;
/// The client library gives up after half a second by default, which a busy
/// server or a slow link can take for one honest reply.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
const SAMPLE_FIRST: u64 = 48;
const SAMPLE_STRIDE: u64 = 50;
/// Distinct names kept under one prefix. Later ones share a single entry, so a
/// keyspace of unique names can't grow the tree without bound.
const MAX_CHILDREN: usize = 400;
/// Children sent to the UI per prefix; the rest are added up into one.
const SHOWN_CHILDREN: usize = 40;
const EXAMPLES: usize = 6;
/// Example keys kept for each type, expiry and last-use group of a prefix.
const PICKS: usize = 3;
/// And this many in all. The limit per prefix alone would allow millions.
const MAX_BRANCHES: usize = 100_000;
const OVERFLOW: &str = "(other names)";

/// Order of `Node::types`. The UI's `TYPES` list matches it.
pub const TYPES: [&str; 8] = ["string", "hash", "json", "set", "zset", "list", "stream", "other"];

/// A string's length, the length of the DUMP of any other key, or -1 when
/// it's gone. DUMP would compress a string, which then looks far smaller.
pub(crate) const KEY_SIZE: &str = "local t = redis.call('TYPE', KEYS[1]).ok \
if t == 'none' then return -1 end \
if t == 'string' then return redis.call('STRLEN', KEYS[1]) end \
return #redis.call('DUMP', KEYS[1])";

#[derive(Debug, thiserror::Error)]
pub enum MapError {
    #[error(transparent)]
    Address(Box<crate::redis_keys::KeyError>),
    #[error("Couldn’t connect to Redis. {0}")]
    Connect(redis::RedisError),
    #[error("Redis stopped the scan: {0}")]
    Scan(#[from] redis::RedisError),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Redis or Valkey.
    pub server: crate::product::Product,
    /// The server's own version: Valkey's, not the Redis one it reports too.
    pub version: String,
    /// Memory the server reports for everything, all databases and overhead
    /// included. None when it doesn't say.
    pub used_memory: Option<u64>,
    /// How key sizes were found.
    pub sizes: Sizes,
    pub total_keys: u64,
    pub scanned: u64,
    pub elapsed_ms: u64,
    pub done: bool,
    /// Why part of the picture is missing (an ACL that forbids a command, …).
    pub missing: Vec<String>,
    pub root: Node,
    /// The biggest keys among those measured, biggest first.
    #[serde(skip)]
    pub biggest: Vec<Biggest>,
    /// The most used ones with Redis's counter. Only under an LFU policy.
    #[serde(skip)]
    pub busiest: Vec<(u64, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Sizes {
    /// With MEMORY USAGE.
    Measured,
    /// From the length of each string, and of each other key's DUMP where
    /// scripts may run. Without scripts, only strings have a size.
    Estimated,
    /// Not at all: every size is 0.
    None,
}

#[derive(Clone, Debug)]
pub struct Biggest {
    pub bytes: u64,
    pub key: String,
    pub kind: &'static str,
}

/// One prefix. Every number is an estimate for the whole database.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Node {
    pub name: String,
    pub keys: f64,
    pub bytes: f64,
    /// Keys per type, in the order of [`TYPES`].
    pub types: [f64; 8],
    /// Keys by time left: never expires, under an hour, under a day, longer.
    pub ttl: [f64; 4],
    /// Keys by last use: within an hour, a day, 30 days, longer ago.
    pub idle: [f64; 4],
    /// Keys that never expire and weren't used for 30 days, and their size.
    #[serde(skip)]
    pub stale: f64,
    #[serde(skip)]
    pub stale_bytes: f64,
    pub examples: Vec<String>,
    /// Example keys of each group, so the UI can show which keys a filter keeps.
    pub picks: Picks,
    pub children: Vec<Node>,
}

/// A few keys of each group, in the order of `types`, `ttl` and `idle`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Picks {
    pub types: [Vec<String>; 8],
    pub ttl: [Vec<String>; 4],
    pub idle: [Vec<String>; 4],
}

impl Picks {
    fn offer(&mut self, d: &Detail, key: &str) {
        let put = |list: &mut Vec<String>| {
            if list.len() < PICKS {
                list.push(key.to_owned());
            }
        };
        put(&mut self.types[d.kind]);
        put(&mut self.ttl[d.ttl]);
        if let Some(i) = d.idle {
            put(&mut self.idle[i]);
        }
    }

    fn merge(&mut self, other: &Picks) {
        fn fill<const N: usize>(a: &mut [Vec<String>; N], b: &[Vec<String>; N]) {
            for (a, b) in a.iter_mut().zip(b) {
                let room = PICKS.saturating_sub(a.len());
                a.extend(b.iter().take(room).cloned());
            }
        }
        fill(&mut self.types, &other.types);
        fill(&mut self.ttl, &other.ttl);
        fill(&mut self.idle, &other.idle);
    }
}

#[derive(Default)]
struct Branch {
    seen: u64,
    sampled: u64,
    bytes: u64,
    types: [u64; 8],
    ttl: [u64; 4],
    idle: [u64; 4],
    stale: u64,
    stale_bytes: u64,
    examples: Vec<String>,
    picks: Picks,
    children: HashMap<String, Branch>,
}

struct Detail {
    kind: usize,
    ttl: usize,
    idle: Option<usize>,
    uses: Option<u64>,
    bytes: u64,
}

/// What this server lets us read, checked once up front.
struct Can {
    memory: bool,
    /// Size from the DUMP script, when there's no MEMORY USAGE.
    dump: bool,
    /// Without either, STRLEN still sizes strings.
    strings: bool,
    idle: bool,
    /// Redis counts uses instead of keeping a last-used time.
    uses: bool,
}

/// Keeps the `N` highest entries.
struct Top<T>(Vec<(u64, T)>);

impl<T> Top<T> {
    const N: usize = 20;

    fn offer(&mut self, n: u64, item: impl FnOnce() -> T) {
        if self.0.len() == Self::N && self.0.last().is_some_and(|l| l.0 >= n) {
            return;
        }
        let at = self.0.partition_point(|e| e.0 >= n);
        self.0.insert(at, (n, item()));
        self.0.truncate(Self::N);
    }
}

/// Scan the database `url` points at. `on_snapshot` gets a picture about every
/// `every`, and a last one with `done` set unless `stop` ended the scan early.
pub async fn scan(url: &str, every: Duration, stop: &AtomicBool, on_snapshot: impl FnMut(Snapshot)) -> Result<(), MapError> {
    let client = crate::tls::redis(url).map_err(|e| MapError::Address(Box::new(e)))?;
    let config = AsyncConnectionConfig::new().set_connection_timeout(Some(CONNECT_TIMEOUT)).set_response_timeout(Some(REPLY_TIMEOUT));
    let mut con = client.get_multiplexed_async_connection_with_config(&config).await.map_err(MapError::Connect)?;
    scan_on(&mut con, every, stop, false, on_snapshot).await
}

/// The scan on an open connection. `all` measures every key instead of a sample.
pub(crate) async fn scan_on(con: &mut MultiplexedConnection, every: Duration, stop: &AtomicBool, all: bool, mut on_snapshot: impl FnMut(Snapshot)) -> Result<(), MapError> {
    let info: String = cmd("INFO").query_async(con).await?;
    let field = |name: &str| info.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':')).unwrap_or("").trim().to_owned();
    let found = crate::product::detect(&info);
    let used_memory = field("used_memory").parse().ok();
    let mut missing = Vec::new();
    let can = check(con, &field("maxmemory_policy"), &mut missing).await?;

    let started = Instant::now();
    let mut last = started;
    let mut first = true;
    let mut root = Branch::default();
    let mut room = MAX_BRANCHES;
    let (mut biggest, mut busiest) = (Top(Vec::new()), Top(Vec::new()));
    let (mut scanned, mut cursor) = (0u64, 0u64);
    // Keys whose details were asked for, and those the user may not read.
    let (mut asked, mut refused) = (0u64, 0u64);
    loop {
        let (next, keys): (u64, Vec<Vec<u8>>) = cmd("SCAN").arg(cursor).arg("COUNT").arg(SCAN_COUNT).query_async(con).await?;
        let mut picked: Vec<(Vec<u8>, Vec<String>)> = Vec::new();
        for key in keys {
            scanned += 1;
            let name = String::from_utf8_lossy(&key);
            let path = prefix(&name);
            let (branch, path) = root.at(path, &mut room);
            branch.seen += 1;
            if branch.examples.len() < EXAMPLES {
                branch.examples.push(name.into_owned());
            }
            if all || branch.seen <= SAMPLE_FIRST || branch.seen % SAMPLE_STRIDE == 0 {
                picked.push((key, path));
            }
        }
        for batch in picked.chunks(DETAIL_BATCH) {
            let (found, denied) = details(con, batch, &can).await?;
            (asked, refused) = (asked + batch.len() as u64, refused + denied);
            for ((key, path), detail) in batch.iter().zip(found) {
                // None: the key expired between SCAN and here.
                if let Some(d) = detail {
                    let name = || String::from_utf8_lossy(key).into_owned();
                    biggest.offer(d.bytes, || (name(), TYPES[d.kind]));
                    if let Some(uses) = d.uses {
                        busiest.offer(uses, name);
                    }
                    let branch = root.at(path.clone(), &mut room).0;
                    branch.add(&d);
                    branch.picks.offer(&d, &String::from_utf8_lossy(key));
                }
            }
        }
        cursor = next;
        let done = cursor == 0;
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The first picture comes sooner than the rest: an empty map helps nobody.
        if done || last.elapsed() >= if first { every / 2 } else { every } {
            let total_keys: u64 = cmd("DBSIZE").query_async(con).await?;
            let scale = if done || scanned == 0 { 1.0 } else { (total_keys as f64 / scanned as f64).max(1.0) };
            on_snapshot(Snapshot {
                server: found.product,
                version: found.version.clone(),
                used_memory,
                total_keys,
                scanned,
                elapsed_ms: started.elapsed().as_millis() as u64,
                done,
                missing: missing.iter().cloned().chain((refused > 0).then(|| unreadable(refused, asked))).collect(),
                sizes: if can.memory { Sizes::Measured } else if can.dump || can.strings { Sizes::Estimated } else { Sizes::None },
                root: root.node(String::new(), scale),
                biggest: biggest.0.iter().map(|(bytes, (key, kind))| Biggest { bytes: *bytes, key: key.clone(), kind }).collect(),
                busiest: busiest.0.clone(),
            });
            first = false;
            last = Instant::now();
        }
        if done {
            return Ok(());
        }
    }
}

/// Why a probe for a command failed, when it did.
#[derive(Debug, PartialEq)]
pub(crate) enum Refusal {
    /// The user's ACL forbids it.
    User,
    /// The server doesn't run it for anyone.
    Server,
}

pub(crate) fn refusal(error: &redis::RedisError) -> Refusal {
    let text = error.to_string().to_lowercase();
    if text.contains("noperm") || text.contains("no permissions") { Refusal::User } else { Refusal::Server }
}

async fn check(con: &mut MultiplexedConnection, policy: &str, missing: &mut Vec<String>) -> Result<Can, MapError> {
    const PROBE: &str = "novainsight:probe:no-such-key";
    async fn probe(con: &mut MultiplexedConnection, c: &mut redis::Cmd) -> Result<Option<Refusal>, MapError> {
        match c.query_async::<Value>(con).await {
            Ok(_) => Ok(None),
            // A refused command is an answer; a broken connection isn't.
            Err(e) if e.is_io_error() || e.is_connection_dropped() => Err(e.into()),
            // Redis 8 answers OBJECT on a missing key with an error of its own.
            // Valkey, like Redis 7, answers nil.
            Err(e) if e.to_string().to_lowercase().contains("no such key") => Ok(None),
            // The command is allowed, only not on the probe's key name.
            Err(e) if key_denied(&e.to_string()) => Ok(None),
            Err(e) => Ok(Some(refusal(&e))),
        }
    }
    let why = |refused: &Refusal, command: &str| match refused {
        Refusal::User => format!("This user may not run {command}"),
        Refusal::Server => format!("This server doesn’t run {command}"),
    };
    let memory = probe(con, cmd("MEMORY").arg("USAGE").arg(PROBE)).await?;
    // Why the script was refused, said in the server's words.
    let mut script_error = None;
    let dump = match memory {
        None => false,
        Some(_) => match cmd("EVAL_RO").arg(KEY_SIZE).arg(1).arg(PROBE).query_async::<Value>(con).await {
            Ok(_) => true,
            Err(e) if e.is_io_error() || e.is_connection_dropped() => return Err(e.into()),
            Err(e) if key_denied(&e.to_string()) => true,
            Err(e) => {
                script_error = Some(short(&e.to_string()));
                false
            }
        },
    };
    let strings = memory.is_some() && !dump && probe(con, cmd("STRLEN").arg(PROBE)).await?.is_none();
    // Under an LFU policy Redis counts uses and keeps no last-used time.
    let lfu = policy.contains("lfu");
    let idle = if lfu { None } else { probe(con, cmd("OBJECT").arg("IDLETIME").arg(PROBE)).await? };
    let uses = lfu && probe(con, cmd("OBJECT").arg("FREQ").arg(PROBE)).await?.is_none();
    if let Some(refused) = &memory {
        let without = why(refused, "MEMORY USAGE");
        missing.push(match (&script_error, strings) {
            (None, _) => format!("{without}, so sizes are estimated from the data in each key, without Redis’s own overhead."),
            (Some(e), true) => format!("{without} and refused the script that measures keys ({e}), so only strings have sizes."),
            (Some(e), false) => format!("{without} and refused the script that measures keys ({e}), so sizes are missing."),
        });
    }
    if lfu {
        missing.push("This server uses an LFU policy, which keeps no last-used time.".into());
    } else if let Some(refused) = &idle {
        missing.push(format!("{}, so last use is missing.", why(refused, "OBJECT IDLETIME")));
    }
    Ok(Can { memory: memory.is_none(), dump, strings, idle: !lfu && idle.is_none(), uses })
}

fn unreadable(refused: u64, asked: u64) -> String {
    let share = refused as f64 / asked.max(1) as f64 * 100.0;
    let share = if share < 1.0 { "under 1%".to_owned() } else { format!("about {share:.0}%") };
    format!("This user may not read {share} of the keys, so their type, expiry and size are missing.")
}

/// Whether an error says the user may not touch this key, which an ACL key
/// pattern does. The command itself is allowed then.
fn key_denied(error: &str) -> bool {
    error.to_lowercase().contains("access a key")
}

/// An error short enough for the status bar.
fn short(error: &str) -> String {
    let line = error.lines().next().unwrap_or("").trim();
    // The client's own prefix, and the script Redis quotes back, say nothing.
    let line = line.strip_prefix("ResponseError: ").unwrap_or(line);
    let line = line.split(", with args beginning with").next().unwrap_or(line);
    match line.char_indices().nth(120) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// Each key's details, and how many keys the user may not read.
async fn details(con: &mut MultiplexedConnection, batch: &[(Vec<u8>, Vec<String>)], can: &Can) -> Result<(Vec<Option<Detail>>, u64), MapError> {
    let mut p: Pipeline = pipe();
    for (key, _) in batch {
        p.cmd("TYPE").arg(key).cmd("PTTL").arg(key);
        if can.memory {
            p.cmd("MEMORY").arg("USAGE").arg(key);
        } else if can.dump {
            p.cmd("EVAL_RO").arg(KEY_SIZE).arg(1).arg(key);
        } else if can.strings {
            // An error for anything but a string, which leaves its size out.
            p.cmd("STRLEN").arg(key);
        }
        if can.idle {
            p.cmd("OBJECT").arg("IDLETIME").arg(key);
        }
        if can.uses {
            p.cmd("OBJECT").arg("FREQ").arg(key);
        }
    }
    let per = 2 + (can.memory || can.dump || can.strings) as usize + can.idle as usize + can.uses as usize;
    // Raw replies: one key's error must not lose the other keys' answers.
    let replies = con.req_packed_commands(&p, 0, batch.len() * per).await?;
    let denied = replies.chunks(per).filter(|r| matches!(r.first(), Some(Value::ServerError(e)) if key_denied(&e.to_string()))).count() as u64;
    Ok((replies.chunks(per).map(|r| read_detail(r, can)).collect(), denied))
}

/// A type as TYPE names it, as a place in [`TYPES`]. None for a key that's gone.
pub(crate) fn kind_of(name: &str) -> Option<usize> {
    match name {
        "none" => None,
        "ReJSON-RL" => Some(2),
        other => Some(TYPES.iter().position(|t| *t == other).unwrap_or(7)),
    }
}

const HOUR: i64 = 3600;

/// PTTL as a place in `Node::ttl`. None for a key that's gone.
pub(crate) fn ttl_group(ms: i64) -> Option<usize> {
    Some(match ms {
        -2 => return None,
        ms if ms < 0 => 0,
        ms if ms < HOUR * 1000 => 1,
        ms if ms < 24 * HOUR * 1000 => 2,
        _ => 3,
    })
}

/// OBJECT IDLETIME as a place in `Node::idle`.
pub(crate) fn idle_group(seconds: i64) -> usize {
    match seconds {
        s if s < HOUR => 0,
        s if s < 24 * HOUR => 1,
        s if s < 30 * 24 * HOUR => 2,
        _ => 3,
    }
}

fn read_detail(r: &[Value], can: &Can) -> Option<Detail> {
    let kind = match r.first()? {
        Value::SimpleString(s) => kind_of(s)?,
        _ => return None,
    };
    let int = |v: Option<&Value>| match v {
        Some(Value::Int(n)) => Some(*n),
        _ => None,
    };
    let ttl = ttl_group(int(r.get(1))?)?;
    let bytes = if can.memory {
        int(r.get(2))? as u64
    } else if can.dump || can.strings {
        // -1: the key went away after TYPE. An error leaves this key's size out.
        int(r.get(2)).unwrap_or(0).max(0) as u64
    } else {
        0
    };
    let idle = if can.idle { int(r.last()) } else { None }.map(idle_group);
    // Idle and uses never come together: the policy decides which one there is.
    let uses = if can.uses { int(r.last()).map(|n| n as u64) } else { None };
    Some(Detail { kind, ttl, idle, uses, bytes })
}

impl Branch {
    /// The branch for `path`, and the path it ended up at once full prefixes
    /// sent new names to the shared entry.
    fn at(&mut self, path: Vec<String>, room: &mut usize) -> (&mut Branch, Vec<String>) {
        let mut b = self;
        let mut taken = Vec::with_capacity(path.len());
        for part in path {
            let new = !b.children.contains_key(&part);
            if new && (b.children.len() >= MAX_CHILDREN || *room == 0) {
                taken.push(OVERFLOW.to_owned());
                return (b.children.entry(OVERFLOW.to_owned()).or_default(), taken);
            }
            *room -= usize::from(new);
            taken.push(part.clone());
            b = b.children.entry(part).or_default();
        }
        (b, taken)
    }

    fn add(&mut self, d: &Detail) {
        self.sampled += 1;
        self.bytes += d.bytes;
        self.types[d.kind] += 1;
        self.ttl[d.ttl] += 1;
        if let Some(i) = d.idle {
            self.idle[i] += 1;
        }
        if d.ttl == 0 && d.idle == Some(3) {
            self.stale += 1;
            self.stale_bytes += d.bytes;
        }
    }

    fn node(&self, name: String, scale: f64) -> Node {
        let keys = self.seen as f64 * scale;
        // Each sampled key stands for this many keys of its own prefix.
        let each = if self.sampled == 0 { 0.0 } else { keys / self.sampled as f64 };
        let mut own = Node {
            name,
            keys,
            bytes: self.bytes as f64 * each,
            types: self.types.map(|n| n as f64 * each),
            ttl: self.ttl.map(|n| n as f64 * each),
            idle: self.idle.map(|n| n as f64 * each),
            stale: self.stale as f64 * each,
            stale_bytes: self.stale_bytes as f64 * each,
            examples: self.examples.clone(),
            picks: self.picks.clone(),
            children: Vec::new(),
        };
        if self.children.is_empty() {
            return own;
        }
        let mut children: Vec<Node> = self.children.iter().map(|(n, b)| b.node(n.clone(), scale)).collect();
        if self.seen > 0 {
            children.push(Node { name: "(directly here)".into(), ..own.clone() });
        }
        own = Node { name: own.name, ..Node::default() };
        children.sort_by(|a, b| b.bytes.total_cmp(&a.bytes).then(b.keys.total_cmp(&a.keys)));
        if children.len() > SHOWN_CHILDREN {
            let rest = children.split_off(SHOWN_CHILDREN - 1);
            let mut more = Node { name: format!("({} smaller)", rest.len()), ..Node::default() };
            rest.iter().for_each(|n| more.merge(n));
            children.push(more);
        }
        children.iter().for_each(|n| own.merge(n));
        own.children = children;
        own
    }
}

impl Node {
    fn merge(&mut self, n: &Node) {
        fn sum<const N: usize>(a: &mut [f64; N], b: &[f64; N]) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
        self.keys += n.keys;
        self.bytes += n.bytes;
        self.stale += n.stale;
        self.stale_bytes += n.stale_bytes;
        sum(&mut self.types, &n.types);
        sum(&mut self.ttl, &n.ttl);
        sum(&mut self.idle, &n.idle);
        let room = EXAMPLES.saturating_sub(self.examples.len());
        self.examples.extend(n.examples.iter().take(room.min(2)).cloned());
        self.picks.merge(&n.picks);
    }
}

/// The prefix a key belongs to: up to [`DEPTH`] parts, with ids folded into `*`.
/// `user:4821:cart` → `user`, `*`, `cart`; `session:web:a91f07c2` → `session`, `web`.
pub(crate) fn prefix(key: &str) -> Vec<String> {
    let mut path: Vec<String> = key.split(':').take(DEPTH).map(|p| if is_id(p) { "*".to_owned() } else { p.to_owned() }).collect();
    while path.last().is_some_and(|p| p == "*") {
        path.pop();
    }
    path
}

/// Numbers, UUIDs and other hex strings long enough not to be words.
fn is_id(p: &str) -> bool {
    let digits = p.bytes().filter(u8::is_ascii_digit).count();
    !p.is_empty() && (digits == p.len() || (digits > 0 && p.len() >= 8 && p.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') && !looks_like_date(p)))
}

fn looks_like_date(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() == 10 && b[4] == b'-' && b[7] == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bad_address_says_what_a_good_one_looks_like() {
        let e = scan("hello", Duration::ZERO, &AtomicBool::new(false), |_| {}).await.unwrap_err();
        assert!(e.to_string().contains("redis://host:6379/0"));
    }

    fn path(key: &str) -> String {
        prefix(key).join("/")
    }

    #[test]
    fn tells_a_key_pattern_from_a_forbidden_command() {
        assert!(key_denied("NoPerm: No permissions to access a key"));
        assert!(key_denied("NOPERM No permissions to access a key"));
        assert!(!key_denied("NOPERM User x has no permissions to run the 'eval_ro' command"));
        assert_eq!(unreadable(30, 40), "This user may not read about 75% of the keys, so their type, expiry and size are missing.");
        assert!(unreadable(1, 1000).contains("under 1%"));
    }

    #[test]
    fn errors_fit_the_status_bar() {
        assert_eq!(short("NOPERM User dreemai has no permissions\nmore"), "NOPERM User dreemai has no permissions");
        assert_eq!(short(&"x".repeat(200)).chars().count(), 121);
        assert_eq!(short("ResponseError: unknown command 'EVAL_RO', with args beginning with: 'local t'"), "unknown command 'EVAL_RO'");
    }

    #[test]
    fn folds_ids_and_keeps_words() {
        assert_eq!(path("user:4821:cart"), "user/*/cart");
        assert_eq!(path("session:web:a91f07c2"), "session/web");
        assert_eq!(path("job:3f2b8c1e-9a4d-4c1b-8f0e-2d6a7b9c0d1e"), "job");
        assert_eq!(path("orders:stream"), "orders/stream");
        assert_eq!(path("cart:abandoned:2026-11:77"), "cart/abandoned/2026-11");
        assert_eq!(path("daily:2026-12-24"), "daily/2026-12-24");
        assert_eq!(path("feedback"), "feedback");
        assert_eq!(path("12345"), "");
        assert_eq!(path(""), "");
    }

    #[test]
    fn scales_a_sample_to_the_whole() {
        let mut root = Branch::default();
        let (b, _) = root.at(prefix("cache:page:1"), &mut 10);
        b.seen = 100;
        for bytes in [100, 300] {
            b.add(&Detail { kind: 0, ttl: 1, idle: Some(0), uses: None, bytes });
        }
        // A tenth of the keys were seen: 1000 keys of 200 bytes on average.
        let n = root.node(String::new(), 10.0);
        assert_eq!((n.keys, n.bytes), (1000.0, 200_000.0));
        assert_eq!(n.types[0], 1000.0);
        assert_eq!(n.children[0].children[0].name, "page");
    }

    #[test]
    fn a_flood_of_names_stays_bounded_and_loses_nothing() {
        let mut root = Branch::default();
        let mut room = 1000;
        for i in 0..5000 {
            root.at(prefix(&format!("user:name{i}x")), &mut room).0.seen += 1;
        }
        assert_eq!(root.children["user"].children.len(), MAX_CHILDREN + 1);
        let n = root.node(String::new(), 1.0);
        assert_eq!(n.keys, 5000.0);
        assert_eq!(n.children[0].children.len(), SHOWN_CHILDREN);
        for i in 0..5000 {
            root.at(vec![format!("g{}", i % 100), format!("n{i}")], &mut room).0.seen += 1;
        }
        fn all(b: &Branch) -> usize {
            1 + b.children.values().map(all).sum::<usize>()
        }
        assert!(all(&root) < 1200, "{}", all(&root));
        assert_eq!(root.node(String::new(), 1.0).keys, 10_000.0);
    }

    #[test]
    fn a_prefix_that_is_also_a_key_shows_both() {
        let mut root = Branch::default();
        root.at(prefix("cart"), &mut 10).0.seen = 2;
        root.at(prefix("cart:active"), &mut 10).0.seen = 3;
        let cart = &root.node(String::new(), 1.0).children[0];
        assert_eq!(cart.keys, 5.0);
        assert!(cart.children.iter().any(|c| c.name == "(directly here)" && c.keys == 2.0));
    }
}
