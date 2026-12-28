//! Looks for what puts a SQL database at risk, wastes its space or slows it
//! down. The checkup only reads, and only the server's own catalogs and
//! statistics, never a table of the user's. It reports numbers; the interface
//! puts them into words.
//!
//! Each check is a query of its own. One this user may not run, or that takes
//! too long, ends up in `missing` and the others go on.
//!
//! This file knows no SQL. A database's own module asks the questions and
//! hands the answers over as rows; what counts as a finding is decided here,
//! so it's the same for every database.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use serde::Serialize;

use crate::doctor::Progress;
use crate::sql::{SqlError, Trouble};

/// An index under this share of the database isn't worth anyone's time…
const WORTH: f64 = 0.01;
/// …but never ask for less than this, or for more than that.
const SMALL: u64 = 1024 * 1024;
const PLENTY: u64 = 100 * 1024 * 1024;
/// Statistics younger than this say little about what is never used.
const STATS_DAYS: i64 = 7;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// PostgreSQL has this many transaction ids before old rows must be frozen.
pub(crate) const XIDS: u64 = 2_147_483_647;
/// Autovacuum steps in at 200 million by default. This far, it isn't keeping up.
const XIDS_LATE: u64 = 1_000_000_000;
const CROWDED: f64 = 0.9;
/// The share of its numbers a sequence has used.
pub(crate) const ENDING: f64 = 0.75;
pub(crate) const IDLE_SLOT: u64 = 1024 * 1024 * 1024;
const LONG_TRANSACTION: f64 = 300.0;
const LONG_WAIT: f64 = 30.0;
pub(crate) const DEAD_SHARE: f64 = 0.2;
pub(crate) const DEAD_ROWS: f64 = 10_000.0;
/// A foreign key without an index only hurts when its table is this big.
pub(crate) const BIG_CHILD: f64 = 10_000.0;
pub(crate) const SLOW_MS: f64 = 100.0;
/// Fewer calls than this is someone trying things out, not an app.
pub(crate) const SLOW_CALLS: f64 = 5.0;
pub(crate) const SLOWEST: usize = 6;
/// A log this full that can't be cleared is on its way to stopping every write…
const LOG_FULL: f64 = 0.8;
/// …unless it's so small that it has hardly been used.
const LOG_WORTH: u64 = 100 * 1024 * 1024;
const LOG_BACKUP_HOURS: f64 = 24.0;
/// An index the server asks for counts when this many queries wanted it, and
/// it would take this share off their cost.
pub(crate) const SUGGESTED_USES: i64 = 100;
pub(crate) const SUGGESTED_IMPACT: i64 = 50;
/// How many findings of one kind are shown.
pub(crate) const LISTED: usize = 5;
const UNUSED_LISTED: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Name {
    pub schema: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SqlFinding {
    /// Transaction ids run out: at the end the server stops taking writes.
    Wraparound { database: String, age: u64, limit: u64 },
    ConnectionsFull { used: u32, limit: u32 },
    /// A sequence is near the end of its numbers, or of its column's.
    SequenceEnding { sequence: Name, column: Option<SequenceColumn>, last: i64, limit: i64 },
    /// A replication slot nobody reads from, and the log it holds back.
    IdleSlot { slot: String, bytes: u64 },
    /// Oldest first.
    LongTransactions { sessions: Vec<Session> },
    /// Longest wait first.
    Blocked { sessions: Vec<Waiting> },
    /// Its build failed or was stopped: written to, never read.
    BrokenIndex { table: Name, index: String, bytes: u64, definition: String },
    /// `since`: when the statistics began, if the server says.
    UnusedIndex { table: Name, index: String, bytes: u64, since: Option<i64>, definition: String },
    DuplicateIndex { table: Name, index: String, same_as: String, bytes: u64, definition: String },
    /// A foreign key no index starts with.
    UnindexedLink { table: Name, columns: Vec<String>, to: Name, rows: f64 },
    DeadRows { table: Name, live: f64, dead: f64, bytes: u64, vacuumed: Option<i64> },
    /// Slow on average, biggest share of the time first.
    Slow { queries: Vec<SlowQuery> },
    AutovacuumOff { everywhere: bool, tables: Vec<Name> },
    /// SQL Server's log is filling up and can't be cleared. `waits` is the
    /// server's own word for what holds it, like `ACTIVE_TRANSACTION`.
    LogFull { used: u64, size: u64, waits: String },
    /// The log is kept until a log backup, and there was none for this long, or ever.
    NoLogBackup { hours: Option<f64> },
    /// An identity column near the end of its type.
    IdentityEnding { table: Name, column: String, #[serde(rename = "type")] kind: String, last: i64, limit: i64 },
    /// An index SQL Server itself asks for. The columns come as it writes them: `[a], [b]`.
    SuggestedIndex { table: Name, equality: String, inequality: String, included: String, uses: f64, impact: f64 },
    AutoShrink,
    AutoClose,
    /// Foreign keys nobody checked the existing rows against.
    UntrustedLinks { links: Vec<UntrustedLink> },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UntrustedLink {
    pub table: Name,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SequenceColumn {
    pub table: Name,
    pub column: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Session {
    pub pid: i32,
    pub user: String,
    pub app: String,
    /// In a transaction, and doing nothing.
    pub idle: bool,
    /// How long its transaction has been open.
    pub seconds: f64,
    /// The statement it runs or ran last, cut short.
    pub query: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Waiting {
    pub pid: i32,
    pub user: String,
    pub app: String,
    /// Since the statement that waits began.
    pub seconds: f64,
    pub query: String,
    /// None when what it waits for isn't a session of this database.
    pub blocker: Option<Session>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlowQuery {
    pub query: String,
    pub calls: f64,
    pub total_ms: f64,
    pub mean_ms: f64,
    /// Of all the time this database spent on statements.
    pub share: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlCheckup {
    pub at: i64,
    pub server: &'static str,
    pub version: String,
    /// The whole database, on disk.
    pub bytes: u64,
    pub findings: Vec<SqlFinding>,
    /// What couldn't be checked, and why.
    pub missing: Vec<String>,
}

/// What a server says about itself.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    pub version: String,
    pub bytes: u64,
    /// It only counts its own reads.
    pub replica: bool,
    /// The database with the oldest transaction id, and how old.
    pub oldest: String,
    pub xids: u64,
    pub connections: u32,
    pub max_connections: u32,
    /// When the statistics began, in milliseconds.
    pub since: Option<i64>,
    pub autovacuum: bool,
    /// This user sees the sessions and statements of others.
    pub sees_all: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct IndexRow {
    pub table: Name,
    pub index: String,
    pub bytes: u64,
    /// Times it was read.
    pub scans: i64,
    pub valid: bool,
    pub unique: bool,
    /// A constraint depends on it.
    pub backs: bool,
    /// Equal for indexes on the same table that work alike.
    pub shape: String,
    pub definition: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SessionRow {
    pub pid: i32,
    pub user: String,
    pub app: String,
    pub state: String,
    /// Seconds its transaction has been open.
    pub in_transaction: Option<f64>,
    /// Seconds since its statement began.
    pub running: Option<f64>,
    pub waits: bool,
    pub blockers: Vec<i32>,
    pub query: String,
}

/// Null when `stop` ended it.
pub async fn check_up(address: &str, stop: &AtomicBool, on_progress: impl FnMut(Progress) + Send) -> Result<Option<SqlCheckup>, SqlError> {
    if crate::address::is_postgres(address) {
        crate::postgres_doctor::check_up(address, stop, on_progress).await
    } else {
        crate::sqlserver_doctor::check_up(address, stop, on_progress).await
    }
}

/// Why a check gave no answer.
pub(crate) enum Problem {
    Stopped,
    /// The connection is gone, and the checkup with it.
    Lost(SqlError),
    Denied,
    Slow,
    Failed(String),
}

/// The answer, or nothing and a line that says what is missing and why.
pub(crate) fn or_missing<T: Default>(r: Result<T, Problem>, source: &str, what: &str, missing: &mut Vec<String>) -> Result<T, Problem> {
    let why = match r {
        Ok(v) => return Ok(v),
        Err(e @ (Problem::Stopped | Problem::Lost(_))) => return Err(e),
        Err(Problem::Denied) => format!("This user may not read {source}, so {what} are missing."),
        Err(Problem::Slow) => format!("Reading {source} took too long, so {what} are missing."),
        Err(Problem::Failed(m)) => format!("Reading {source} failed, so {what} are missing: {m}"),
    };
    missing.push(why);
    Ok(T::default())
}

/// What a checkup that ended early turns into. Without the server's first
/// answers there's nothing to check.
pub(crate) fn ended(r: Result<SqlCheckup, Problem>) -> Result<Option<SqlCheckup>, SqlError> {
    match r {
        Ok(checkup) => Ok(Some(checkup)),
        Err(Problem::Stopped) => Ok(None),
        Err(Problem::Lost(e)) => Err(e),
        Err(Problem::Denied) => Err(SqlError::new(Trouble::Failed, "This user may not read the server’s own settings, so there’s nothing to check.")),
        Err(Problem::Slow) => Err(SqlError::new(Trouble::Failed, "The server took too long to say anything about itself.")),
        Err(Problem::Failed(m)) => Err(SqlError::new(Trouble::Failed, m)),
    }
}

/// SQL Server's log, when it's filling up behind something that keeps it from being cleared.
pub(crate) fn log_finding(used: u64, size: u64, waits: &str) -> Option<SqlFinding> {
    (used >= LOG_WORTH && used as f64 >= size as f64 * LOG_FULL && waits != "NOTHING").then(|| SqlFinding::LogFull { used, size, waits: waits.into() })
}

/// A database that keeps its whole log (`simple` being the model that doesn't),
/// has been backed up in full, and whose log nobody takes off its hands.
/// Before the first full backup SQL Server clears the log by itself.
pub(crate) fn log_backup_finding(recovery: &str, has_full: bool, hours: Option<f64>) -> Option<SqlFinding> {
    (recovery != "SIMPLE" && has_full && hours.is_none_or(|h| h >= LOG_BACKUP_HOURS)).then_some(SqlFinding::NoLogBackup { hours })
}

pub(crate) fn worth(database: u64) -> u64 {
    ((database as f64 * WORTH) as u64).clamp(SMALL, PLENTY)
}

/// What threatens the whole server.
pub(crate) fn server_findings(f: &Facts) -> Vec<SqlFinding> {
    let mut out = Vec::new();
    if f.xids >= XIDS_LATE {
        out.push(SqlFinding::Wraparound { database: f.oldest.clone(), age: f.xids, limit: XIDS });
    }
    if f.max_connections > 0 && f64::from(f.connections) >= f64::from(f.max_connections) * CROWDED {
        out.push(SqlFinding::ConnectionsFull { used: f.connections, limit: f.max_connections });
    }
    out
}

/// Broken, duplicate and unused indexes, biggest first, and what couldn't be said.
pub(crate) fn index_findings(rows: &[IndexRow], facts: &Facts, now: i64) -> (Vec<SqlFinding>, Vec<String>) {
    let (mut broken, mut double, mut unused, mut missing) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut alike: HashMap<&str, Vec<&IndexRow>> = HashMap::new();
    for r in rows {
        if r.valid {
            alike.entry(&r.shape).or_default().push(r);
        } else {
            broken.push((r.bytes, SqlFinding::BrokenIndex { table: r.table.clone(), index: r.index.clone(), bytes: r.bytes, definition: r.definition.clone() }));
        }
    }
    let mut spare: Vec<&str> = Vec::new();
    for group in alike.values_mut().filter(|g| g.len() > 1) {
        // The one to keep: what a constraint needs, then what also keeps values apart.
        group.sort_by(|a, b| (b.backs, b.unique, &a.index).cmp(&(a.backs, a.unique, &b.index)));
        let keep = group[0];
        for r in group.iter().skip(1).filter(|r| !r.backs && r.bytes >= SMALL) {
            spare.push(&r.index);
            double.push((r.bytes, SqlFinding::DuplicateIndex { table: r.table.clone(), index: r.index.clone(), same_as: keep.index.clone(), bytes: r.bytes, definition: r.definition.clone() }));
        }
    }
    let young = facts.since.is_some_and(|s| now - s < STATS_DAYS * DAY_MS);
    if facts.replica {
        missing.push("This server is a replica, which counts only its own reads, so unused indexes are missing. Check the primary for those.".into());
    } else if young {
        missing.push(format!("This database’s statistics are less than {STATS_DAYS} days old, which is too short to say an index is unused."));
    } else {
        let least = worth(facts.bytes);
        // One that keeps values apart works without ever being read.
        for r in rows.iter().filter(|r| r.valid && !r.unique && !r.backs && r.scans == 0 && r.bytes >= least && !spare.contains(&r.index.as_str())) {
            unused.push((r.bytes, SqlFinding::UnusedIndex { table: r.table.clone(), index: r.index.clone(), bytes: r.bytes, since: facts.since, definition: r.definition.clone() }));
        }
    }
    let mut all = Vec::new();
    for (mut list, most) in [(broken, LISTED), (double, LISTED), (unused, UNUSED_LISTED)] {
        list.sort_by_key(|f| std::cmp::Reverse(f.0));
        all.extend(list.into_iter().take(most));
    }
    all.sort_by_key(|f| std::cmp::Reverse(f.0));
    (all.into_iter().map(|(_, f)| f).collect(), missing)
}

/// Transactions left open, and sessions that wait for someone's lock.
pub(crate) fn session_findings(rows: &[SessionRow]) -> Vec<SqlFinding> {
    let session = |r: &SessionRow| Session { pid: r.pid, user: r.user.clone(), app: r.app.clone(), idle: r.state.starts_with("idle in transaction"), seconds: r.in_transaction.unwrap_or(0.0), query: r.query.clone() };
    let mut out = Vec::new();
    let mut long: Vec<&SessionRow> = rows.iter().filter(|r| r.in_transaction.is_some_and(|s| s >= LONG_TRANSACTION)).collect();
    long.sort_by(|a, b| b.in_transaction.partial_cmp(&a.in_transaction).unwrap_or(std::cmp::Ordering::Equal));
    if !long.is_empty() {
        out.push(SqlFinding::LongTransactions { sessions: long.into_iter().take(LISTED).map(session).collect() });
    }
    let mut waiting: Vec<&SessionRow> = rows.iter().filter(|r| r.waits && r.running.is_some_and(|s| s >= LONG_WAIT)).collect();
    waiting.sort_by(|a, b| b.running.partial_cmp(&a.running).unwrap_or(std::cmp::Ordering::Equal));
    if !waiting.is_empty() {
        let sessions = waiting
            .into_iter()
            .take(LISTED)
            .map(|r| {
                // The one at the head of the queue, if it's among them: the others wait too.
                let by: Vec<&SessionRow> = r.blockers.iter().filter_map(|pid| rows.iter().find(|b| b.pid == *pid)).collect();
                let blocker = by.iter().find(|b| !b.waits).or(by.first()).map(|b| session(b));
                Waiting { pid: r.pid, user: r.user.clone(), app: r.app.clone(), seconds: r.running.unwrap_or(0.0), query: r.query.clone(), blocker }
            })
            .collect();
        out.push(SqlFinding::Blocked { sessions });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn index(name: &str, mb: u64, scans: i64) -> IndexRow {
        IndexRow { table: Name { schema: "public".into(), name: "orders".into() }, index: name.into(), bytes: mb * 1024 * 1024, scans, valid: true, shape: name.into(), ..IndexRow::default() }
    }

    fn told(found: &[SqlFinding]) -> Vec<(&str, &str)> {
        found
            .iter()
            .map(|f| match f {
                SqlFinding::BrokenIndex { index, .. } => ("broken", index.as_str()),
                SqlFinding::DuplicateIndex { index, .. } => ("double", index.as_str()),
                SqlFinding::UnusedIndex { index, .. } => ("unused", index.as_str()),
                f => panic!("{f:?}"),
            })
            .collect()
    }

    #[test]
    fn finds_indexes_that_do_no_work() {
        let facts = Facts { bytes: 1 << 30, since: Some(NOW - 30 * DAY_MS), ..Facts::default() };
        let rows = [
            index("read_often", 400, 9000),
            index("never_read", 300, 0),
            // Too small to matter in a database of 1 GB.
            index("crumb", 5, 0),
            // These work without being read.
            IndexRow { unique: true, ..index("one_of_each", 200, 0) },
            IndexRow { backs: true, unique: true, ..index("orders_pkey", 200, 0) },
            IndexRow { valid: false, ..index("half_built", 2, 0) },
            // Three alike: the one a constraint needs stays, whatever its name.
            IndexRow { shape: "same".into(), ..index("a_copy", 50, 12) },
            IndexRow { shape: "same".into(), backs: true, unique: true, ..index("z_constraint", 50, 0) },
            IndexRow { shape: "same".into(), ..index("b_copy", 60, 0) },
        ];
        let (found, missing) = index_findings(&rows, &facts, NOW);
        assert_eq!(told(&found), [("unused", "never_read"), ("double", "b_copy"), ("double", "a_copy"), ("broken", "half_built")], "biggest first, and a duplicate isn't told twice");
        assert!(missing.is_empty());
        let same: Vec<_> = found.iter().filter_map(|f| if let SqlFinding::DuplicateIndex { same_as, .. } = f { Some(same_as.as_str()) } else { None }).collect();
        assert_eq!(same, ["z_constraint", "z_constraint"]);
    }

    #[test]
    fn says_nothing_is_unused_without_knowing() {
        let rows = [index("never_read", 300, 0), IndexRow { valid: false, ..index("half_built", 2, 0) }];
        let young = Facts { bytes: 1 << 30, since: Some(NOW - 2 * DAY_MS), ..Facts::default() };
        let (found, missing) = index_findings(&rows, &young, NOW);
        assert_eq!(told(&found), [("broken", "half_built")]);
        assert!(missing[0].contains("less than 7 days old"), "{missing:?}");

        let replica = Facts { bytes: 1 << 30, replica: true, ..Facts::default() };
        let (found, missing) = index_findings(&rows, &replica, NOW);
        assert_eq!(told(&found), [("broken", "half_built")]);
        assert!(missing[0].contains("replica"), "{missing:?}");

        // No date at all: the statistics are as old as the database.
        let (found, missing) = index_findings(&rows, &Facts { bytes: 1 << 30, ..Facts::default() }, NOW);
        assert_eq!((told(&found)[0], missing.len()), (("unused", "never_read"), 0));
    }

    #[test]
    fn what_is_worth_telling_follows_the_database() {
        assert_eq!(worth(0), SMALL);
        assert_eq!(worth(1 << 30), (1 << 30) / 100);
        assert_eq!(worth(1 << 40), PLENTY);
    }

    #[test]
    fn a_full_log_only_counts_when_it_cannot_be_cleared() {
        let gb = 1u64 << 30;
        assert_eq!(log_finding(9 * gb, 10 * gb, "ACTIVE_TRANSACTION"), Some(SqlFinding::LogFull { used: 9 * gb, size: 10 * gb, waits: "ACTIVE_TRANSACTION".into() }));
        assert_eq!(log_finding(9 * gb, 10 * gb, "NOTHING"), None, "the next checkpoint clears it");
        assert_eq!(log_finding(5 * gb, 10 * gb, "LOG_BACKUP"), None);
        assert_eq!(log_finding(7 << 20, 8 << 20, "LOG_BACKUP"), None, "a log of a few megabytes has hardly begun");

        assert_eq!(log_backup_finding("FULL", true, None), Some(SqlFinding::NoLogBackup { hours: None }));
        assert_eq!(log_backup_finding("BULK_LOGGED", true, Some(80.0)), Some(SqlFinding::NoLogBackup { hours: Some(80.0) }));
        assert_eq!(log_backup_finding("FULL", true, Some(0.2)), None);
        assert_eq!(log_backup_finding("SIMPLE", true, None), None);
        assert_eq!(log_backup_finding("FULL", false, None), None, "never backed up in full, it doesn't keep its log yet");
    }

    #[test]
    fn finds_what_threatens_the_server() {
        let calm = Facts { xids: 150_000_000, connections: 20, max_connections: 100, ..Facts::default() };
        assert!(server_findings(&calm).is_empty());
        let f = Facts { oldest: "shop".into(), xids: 1_600_000_000, connections: 91, max_connections: 100, ..Facts::default() };
        assert_eq!(server_findings(&f), [SqlFinding::Wraparound { database: "shop".into(), age: 1_600_000_000, limit: XIDS }, SqlFinding::ConnectionsFull { used: 91, limit: 100 }]);
    }

    #[test]
    fn finds_open_transactions_and_who_blocks_whom() {
        let s = |pid, state: &str, open: Option<f64>, running: Option<f64>, waits, blockers: &[i32]| SessionRow { pid, state: state.into(), in_transaction: open, running, waits, blockers: blockers.to_vec(), ..SessionRow::default() };
        let rows = [
            s(1, "idle in transaction", Some(4000.0), Some(4000.0), false, &[]),
            s(2, "active", Some(90.0), Some(90.0), true, &[3, 1]),
            // Waits itself, so it isn't the one to look at.
            s(3, "active", Some(100.0), Some(100.0), true, &[1]),
            s(4, "active", Some(2.0), Some(2.0), true, &[1]),
            s(5, "idle", None, Some(9000.0), false, &[]),
            s(6, "active", Some(40.0), Some(40.0), true, &[777]),
        ];
        let found = session_findings(&rows);
        let [SqlFinding::LongTransactions { sessions: long }, SqlFinding::Blocked { sessions: waiting }] = found.as_slice() else { panic!("{found:?}") };
        assert_eq!(long.iter().map(|s| (s.pid, s.idle)).collect::<Vec<_>>(), [(1, true)]);
        assert_eq!(waiting.iter().map(|w| (w.pid, w.blocker.as_ref().map(|b| b.pid))).collect::<Vec<_>>(), [(3, Some(1)), (2, Some(1)), (6, None)], "short waits are left out");
        assert!(session_findings(&rows[3..5]).is_empty());
    }
}
