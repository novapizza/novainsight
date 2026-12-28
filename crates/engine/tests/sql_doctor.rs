//! Against the local PostgreSQL and SQL Server, in a schema and with a user these tests own.
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use nova_engine::postgres::{Event, Postgres};
use nova_engine::sql_doctor::{SqlCheckup, SqlFinding, check_up};
use nova_engine::sqlserver::SqlServer;

const URL: &str = "postgres://nova:nova-dev@127.0.0.1:15432/shop";
const LIMITED: &str = "postgres://t_doctor_limited:limited-pw@127.0.0.1:15432/shop";
const MS_URL: &str = "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true";
const MS_LIMITED: &str = "sqlserver://t_doctor_limited:Limited-pw-2026@127.0.0.1:11433/Billing?trustServerCertificate=true";

async fn run(db: &Postgres, sql: &str) -> Vec<Vec<Option<String>>> {
    let mut rows = Vec::new();
    db.run(sql, false, Duration::from_secs(60), |e| if let Event::Rows(r) = e { rows.extend(r) }).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows
}

async fn check(url: &str) -> SqlCheckup {
    check_up(url, &AtomicBool::new(false), |_| {}).await.unwrap().unwrap()
}

// One test: they'd share the schema.
#[tokio::test]
#[ignore = "needs the local test servers"]
async fn finds_what_is_wrong_and_changes_nothing() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    for sql in [
        "drop schema if exists t_doctor cascade",
        "create schema t_doctor",
        "create table t_doctor.parents (id bigint primary key, name text not null)",
        "create table t_doctor.children (id bigint primary key, parent_id bigint not null references t_doctor.parents, code text not null, note text not null)",
        "insert into t_doctor.parents select i, 'p' || i from generate_series(1, 1000) i",
        "insert into t_doctor.children select i, 1 + i % 1000, md5(i::text), md5('n' || i) from generate_series(1, 60000) i",
        "create index children_code on t_doctor.children (code)",
        "create index children_code_again on t_doctor.children (code)",
        "create index children_note on t_doctor.children (note)",
        "create unique index children_one_code on t_doctor.children (code, id)",
        // An integer column fed by a sequence that is almost at its end.
        "create table t_doctor.tickets (id serial primary key)",
        "select setval('t_doctor.tickets_id_seq', 2000000000)",
        "create table t_doctor.churn (id int, pad text) with (autovacuum_enabled = false)",
        "insert into t_doctor.churn select i, repeat(md5(i::text), 4) from generate_series(1, 50000) i",
        "analyze t_doctor.children",
        "analyze t_doctor.churn",
        "delete from t_doctor.churn where id % 2 = 0",
        // Or the server counts the dead rows up to ten seconds later.
        "select pg_stat_force_next_flush()",
    ] {
        run(&db, sql).await;
    }
    // Stopped by its own duplicates, which leaves a half-built index behind.
    let failed = db.run("create unique index concurrently children_broken on t_doctor.children ((id % 10))", false, Duration::from_secs(60), |_| {}).await;
    assert!(failed.is_err());
    let statements = !run(&db, "select 1 from pg_extension where extname = 'pg_stat_statements'").await.is_empty();
    if statements {
        // Only the six that took most time are told, and other tests run slow ones too.
        run(&db, "select pg_stat_statements_reset()").await;
        for _ in 0..5 {
            run(&db, "select pg_sleep(0.12)").await;
        }
    }

    // The server counts dead rows a moment after the delete.
    let mut c = check(URL).await;
    for _ in 0..20 {
        if c.findings.iter().any(|f| matches!(f, SqlFinding::DeadRows { .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        c = check(URL).await;
    }
    let ours = |f: &&SqlFinding| match f {
        SqlFinding::BrokenIndex { table, .. } | SqlFinding::UnusedIndex { table, .. } | SqlFinding::DuplicateIndex { table, .. } | SqlFinding::UnindexedLink { table, .. } | SqlFinding::DeadRows { table, .. } => table.schema == "t_doctor",
        SqlFinding::SequenceEnding { sequence, .. } => sequence.schema == "t_doctor",
        _ => false,
    };
    let told: Vec<String> = c
        .findings
        .iter()
        .filter(ours)
        .map(|f| match f {
            SqlFinding::SequenceEnding { sequence, column, last, limit } => format!("ending {} {} {last}/{limit}", sequence.name, column.as_ref().map_or(String::new(), |c| format!("{}.{} {}", c.table.name, c.column, c.kind))),
            // One that failed on its first double value has nothing in it yet.
            SqlFinding::BrokenIndex { index, definition, .. } => format!("broken {index} {}", definition.contains("children_broken")),
            SqlFinding::DuplicateIndex { index, same_as, .. } => format!("double {index} = {same_as}"),
            SqlFinding::UnusedIndex { index, .. } => format!("unused {index}"),
            SqlFinding::UnindexedLink { table, columns, to, rows } => format!("link {}({}) to {} {}", table.name, columns.join(","), to.name, *rows >= 50_000.0),
            SqlFinding::DeadRows { table, dead, bytes, .. } => format!("dead {} {}", table.name, *dead >= 20_000.0 && *bytes > 4_000_000),
            f => panic!("{f:?}"),
        })
        .collect();
    assert!(c.server == "PostgreSQL" && c.bytes > 1_000_000 && !c.version.is_empty(), "{c:?}");
    for wanted in ["ending tickets_id_seq tickets.id integer 2000000000/2147483647", "broken children_broken true", "double children_code_again = children_code", "link children(parent_id) to parents true", "dead churn true"] {
        assert!(told.iter().any(|t| t == wanted), "{wanted} missing from {told:?}, {:?}", c.missing);
    }
    // Whether it's unused can only be said of statistics that are old enough.
    let young = c.missing.iter().any(|m| m.contains("days old"));
    assert_eq!(told.contains(&"unused children_note".to_owned()), !young, "{told:?}, {:?}", c.missing);
    assert!(!told.iter().any(|t| t.contains("children_one_code") || t.contains("pkey") || t == "unused children_code"), "an index that keeps values apart, or has a twin, isn't unused: {told:?}");
    assert!(c.findings.iter().any(|f| matches!(f, SqlFinding::AutovacuumOff { everywhere: false, tables } if tables.iter().any(|t| t.name == "churn"))), "{:?}", c.findings);
    if statements {
        assert!(c.findings.iter().any(|f| matches!(f, SqlFinding::Slow { queries } if queries.iter().any(|q| q.query.contains("pg_sleep") && q.mean_ms >= 100.0 && q.calls >= 5.0))), "{:?}, {:?}", c.findings, c.missing);
    } else {
        assert!(c.missing.iter().any(|m| m.starts_with("pg_stat_statements isn’t set up")), "{:?}", c.missing);
    }
    assert!(!c.missing.iter().any(|m| m.contains("failed") || m.contains("may not") || m.contains("too long")), "every check answered: {:?}", c.missing);

    // Danger comes before what there is to win, and advice about the setup last.
    let place = |wanted: fn(&SqlFinding) -> bool| c.findings.iter().position(wanted).unwrap();
    assert!(place(|f| matches!(f, SqlFinding::SequenceEnding { .. })) < place(|f| matches!(f, SqlFinding::BrokenIndex { .. })));
    assert!(place(|f| matches!(f, SqlFinding::DeadRows { .. })) < place(|f| matches!(f, SqlFinding::AutovacuumOff { .. })));

    assert!(check_up(URL, &AtomicBool::new(true), |_| {}).await.unwrap().is_none(), "stopped before it began");
    let mut steps = Vec::new();
    check_up(URL, &AtomicBool::new(false), |p| steps.push((p.done, p.total))).await.unwrap();
    assert_eq!(steps, (1..=9).map(|n| (n, 9)).collect::<Vec<_>>());

    // A user with no rights to speak of still gets a checkup, and is told what it lacks.
    run(&db, "drop role if exists t_doctor_limited").await;
    run(&db, "create role t_doctor_limited login password 'limited-pw'").await;
    let limited = check(LIMITED).await;
    run(&db, "drop role t_doctor_limited").await;
    assert!(limited.missing.iter().any(|m| m.starts_with("This user sees only its own sessions")), "{:?}", limited.missing);
    assert!(limited.findings.iter().any(|f| matches!(f, SqlFinding::BrokenIndex { index, .. } if index == "children_broken")), "the catalog is open to everyone: {:?}", limited.findings);

    // Nothing was changed by looking.
    assert_eq!(run(&db, "select count(*) from pg_indexes where schemaname = 't_doctor'").await[0][0].as_deref(), Some("8"));
    run(&db, "drop schema t_doctor cascade").await;
}

async fn run_ms(db: &SqlServer, sql: &str) -> Vec<Vec<Option<String>>> {
    let mut rows = Vec::new();
    db.run(sql, false, Duration::from_secs(60), |e| match e {
        Event::Columns(_) => rows.clear(),
        Event::Rows(r) => rows.extend(r),
    })
    .await
    .unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn checks_sql_server_too() {
    let db = SqlServer::open(MS_URL, false, false).await.unwrap();
    for sql in [
        "drop table if exists t_doctor.children, t_doctor.parents, t_doctor.tickets",
        "drop function if exists t_doctor.burn",
        "drop schema if exists t_doctor",
        "create schema t_doctor",
        // Slow on any machine, and Query Store sees the whole of it.
        "create function t_doctor.burn() returns int as begin declare @i int = 0; while @i < 1000000 set @i += 1; return @i; end",
        "create table t_doctor.parents (id bigint primary key, name nvarchar(40) not null)",
        "create table t_doctor.children (id bigint primary key, parent_id bigint not null constraint fk_children_parent references t_doctor.parents, code char(32) not null, note char(32) not null)",
        "insert t_doctor.parents select value, concat('p', value) from generate_series(1, 1000)",
        "insert t_doctor.children select value, 1 + value % 1000, convert(char(32), hashbytes('MD5', cast(value as varchar(12))), 2), convert(char(32), hashbytes('MD5', concat('n', value)), 2) from generate_series(1, 60000)",
        "create index children_code on t_doctor.children (code)",
        "create index children_code_again on t_doctor.children (code)",
        "create index children_note on t_doctor.children (note desc) include (code) where id > 0",
        "create unique index children_one_code on t_doctor.children (code, id)",
        // Switched off and on again, which leaves the rows unchecked.
        "alter table t_doctor.children nocheck constraint fk_children_parent",
        "alter table t_doctor.children check constraint fk_children_parent",
        // An int that starts almost at its end.
        "create table t_doctor.tickets (id int identity(2000000000, 1) primary key, note char(1) not null)",
        "insert t_doctor.tickets (note) values ('x')",
    ] {
        run_ms(&db, sql).await;
    }
    // Left to itself, Query Store only keeps what runs often. The seed makes it keep everything.
    let store_on = run_ms(&db, "select concat(actual_state_desc, ' ', query_capture_mode_desc) from sys.database_query_store_options").await.first().is_some_and(|r| r[0].as_deref() == Some("READ_WRITE ALL"));
    if store_on {
        for _ in 0..5 {
            run_ms(&db, "select t_doctor.burn() as burnt").await;
        }
    }

    let c = check(MS_URL).await;
    let told: Vec<String> = c
        .findings
        .iter()
        .filter_map(|f| match f {
            SqlFinding::IdentityEnding { table, column, kind, last, limit } if table.schema == "t_doctor" => Some(format!("ending {}.{column} {kind} {last}/{limit}", table.name)),
            SqlFinding::DuplicateIndex { table, index, same_as, bytes, .. } if table.schema == "t_doctor" => Some(format!("double {index} = {same_as} {}", *bytes > 1_000_000)),
            SqlFinding::UnusedIndex { table, index, definition, .. } if table.schema == "t_doctor" => Some(format!("unused {index}: {definition}")),
            SqlFinding::UnindexedLink { table, columns, to, rows } if table.schema == "t_doctor" => Some(format!("link {}({}) to {} {rows}", table.name, columns.join(","), to.name)),
            SqlFinding::UntrustedLinks { links } => links.iter().find(|l| l.table.schema == "t_doctor").map(|l| format!("untrusted {}.{}", l.table.name, l.name)),
            _ => None,
        })
        .collect();
    assert!(c.server == "SQL Server" && c.bytes > 1_000_000 && c.version == "2022", "{c:?}");
    for wanted in ["ending tickets.id int 2000000000/2147483647", "double children_code_again = children_code true", "link children(parent_id) to parents 60000", "untrusted children.fk_children_parent"] {
        assert!(told.iter().any(|t| t == wanted), "{wanted} missing from {told:?}, {:?}", c.missing);
    }
    // How indexes are used is counted from the server's last start, which has to be a while ago.
    let young = c.missing.iter().any(|m| m.starts_with("This server started less than 7 days ago"));
    let unused = "unused children_note: create index [children_note] on [t_doctor].[children] ([note] desc) include ([code]) where ([id]>(0))";
    assert_eq!(told.iter().any(|t| t == unused), !young, "{told:?}, {:?}", c.missing);
    assert!(!told.iter().any(|t| t.contains("children_one_code") || t.contains("PK__")), "an index that keeps values apart isn't unused: {told:?}");
    if store_on {
        assert!(c.findings.iter().any(|f| matches!(f, SqlFinding::Slow { queries } if queries.iter().any(|q| q.query.contains("t_doctor.burn()") && q.mean_ms >= 100.0 && q.calls >= 5.0 && q.share > 0.0))), "{:?}, {:?}", c.findings, c.missing);
    } else {
        assert!(!c.missing.iter().any(|m| m.contains("Query Store") && !m.starts_with("Query Store is off")), "{:?}", c.missing);
    }
    assert!(!c.missing.iter().any(|m| m.contains("failed") || m.contains("may not") || m.contains("too long")), "every check answered: {:?}", c.missing);

    assert!(check_up(MS_URL, &AtomicBool::new(true), |_| {}).await.unwrap().is_none(), "stopped before it began");
    let mut steps = Vec::new();
    check_up(MS_URL, &AtomicBool::new(false), |p| steps.push((p.done, p.total))).await.unwrap();
    assert_eq!(steps, (1..=10).map(|n| (n, 10)).collect::<Vec<_>>());

    // A user who may not look at the server's state still gets a checkup, and is told what it lacks.
    for sql in ["if user_id('t_doctor_limited') is not null drop user t_doctor_limited", "if suser_id('t_doctor_limited') is not null drop login t_doctor_limited", "create login t_doctor_limited with password = 'Limited-pw-2026'", "create user t_doctor_limited for login t_doctor_limited"] {
        run_ms(&db, sql).await;
    }
    let limited = check_up(MS_LIMITED, &AtomicBool::new(false), |_| {}).await;
    run_ms(&db, "drop user t_doctor_limited").await;
    run_ms(&db, "drop login t_doctor_limited").await;
    let limited = limited.unwrap().unwrap();
    assert!(limited.missing.iter().any(|m| m == "This user may not read how indexes are used, so unused and duplicate indexes are missing."), "{:?}", limited.missing);
    assert!(limited.missing.iter().any(|m| m == "This user may not read the sessions, so long transactions and waits are missing."), "{:?}", limited.missing);

    // Nothing was changed by looking.
    assert_eq!(run_ms(&db, "select count(*) from sys.indexes i join sys.tables t on t.object_id = i.object_id where schema_name(t.schema_id) = 't_doctor'").await[0][0].as_deref(), Some("7"));
    for sql in ["drop table t_doctor.children, t_doctor.parents, t_doctor.tickets", "drop function t_doctor.burn", "drop schema t_doctor"] {
        run_ms(&db, sql).await;
    }
}
