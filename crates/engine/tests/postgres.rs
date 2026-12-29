//! Against the local PostgreSQL. Each test makes and drops a schema of its own.
use std::sync::Arc;
use std::time::Duration;

use nova_engine::address::in_database;
use nova_engine::postgres::{Event, LookUp, Outcome, Postgres, Row, SqlError, Transaction, Trouble};

const URL: &str = "postgres://nova:nova-dev@127.0.0.1:15432/shop";
const LIMIT: Duration = Duration::from_secs(60);

async fn run(db: &Postgres, sql: &str) -> Result<(Outcome, Vec<Row>), SqlError> {
    let mut rows = Vec::new();
    let o = db.run(sql, false, LIMIT, |e| if let Event::Rows(r) = e { rows.extend(r) }).await?;
    Ok((o, rows))
}

fn first(rows: &[Row]) -> &str {
    rows[0][0].as_deref().unwrap()
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn shows_values_as_postgres_writes_them() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    let mut columns = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let sql = "select o.id, o.total, null::text as nothing, array[1,2] as list, '{\"a\": 1}'::jsonb as j, 'NaN'::numeric as n, o.customer_id + 1 as sum from orders o where id = 90412";
    db.run(sql, false, LIMIT, |e| match e {
        Event::Columns(c) => columns = c,
        Event::Rows(r) => rows.extend(r),
    })
    .await
    .unwrap();
    let text = |i: usize| rows[0][i].as_deref();
    assert_eq!((text(0), text(2), text(3), text(4), text(5)), (Some("90412"), None, Some("{1,2}"), Some("{\"a\": 1}"), Some("NaN")));
    let schema = db.schema().await.unwrap();
    let orders = schema.tables.iter().find(|t| t.name == "orders").unwrap();
    assert_eq!((columns[0].table, columns[0].num, columns[0].numeric), (Some(orders.id), Some(orders.key[0]), true));
    assert_eq!((columns[6].name.as_str(), columns[6].table), ("sum", None));

    let e = run(&db, "select nope from orders").await.unwrap_err();
    assert_eq!((e.kind, e.position), (Trouble::Failed, Some(8)));
    assert!(run(&db, "select 1; select 2").await.unwrap_err().message.contains("multiple commands"));
    assert!(run(&db, "select $1::int").await.unwrap_err().message.contains("parameters"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn long_results_end_early_and_leave_the_connection_well() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    for _ in 0..3 {
        let (o, rows) = run(&db, "select a.order_id, repeat('x', 100) from order_items a cross join order_items b").await.unwrap();
        assert!(o.truncated && rows.len() == 10_000 && o.elapsed_ms < 3000.0, "{o:?}");
        assert_eq!(first(&run(&db, "select 7").await.unwrap().1), "7", "the next query isn't hit");
    }
    let (o, rows) = run(&db, "select * from generate_series(1, 10000)").await.unwrap();
    assert_eq!((o.truncated, rows.len()), (false, 10_000));
    let (o, rows) = run(&db, "select repeat('é', 100000)").await.unwrap();
    assert!(o.cut && first(&rows).ends_with("é…"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn a_cancel_that_comes_late_hits_nothing() {
    // One row over the limit: the query is done before its cancel arrives.
    for read_only in [false, true] {
        let db = Postgres::open(URL, false, read_only).await.unwrap();
        for _ in 0..20 {
            let (o, rows) = run(&db, "select * from generate_series(1, 10001)").await.unwrap();
            assert_eq!((o.truncated, rows.len(), o.transaction), (true, 10_000, Transaction::None));
            let (o, rows) = run(&db, "select 7").await.unwrap();
            assert_eq!((first(&rows), o.transaction), ("7", Transaction::None));
        }
    }
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn a_with_ends_early_unless_it_may_write() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    run(&db, "drop schema if exists t_with cascade").await.unwrap();
    run(&db, "create schema t_with").await.unwrap();
    run(&db, "create table t_with.t (n int)").await.unwrap();
    // Billions of rows: it only comes back in time when it's ended.
    let long = "with x as (select a.order_id from order_items a cross join order_items b) select * from x";
    for read_only in [false, true] {
        let db = Postgres::open(URL, false, read_only).await.unwrap();
        for _ in 0..3 {
            let (o, rows) = run(&db, long).await.unwrap();
            assert!(o.truncated && rows.len() == 10_000 && o.elapsed_ms < 3000.0, "{o:?}");
            let (o, rows) = run(&db, "select 7").await.unwrap();
            assert_eq!((first(&rows), o.transaction), ("7", Transaction::None), "the next query isn't hit");
        }
    }
    // One that writes runs to its end, whatever is shown of it.
    let (o, rows) = run(&db, "with x as (insert into t_with.t select generate_series(1, 30000) returning n) select * from x").await.unwrap();
    assert!(o.truncated && rows.len() == 10_000, "{o:?}");
    assert_eq!(first(&run(&db, "select count(*) from t_with.t").await.unwrap().1), "30000");
    // So does one that only says so.
    let (o, rows) = run(&db, "with x as (select 'delete' as word, g from generate_series(1, 30000) g) select * from x").await.unwrap();
    assert!(o.truncated && rows.len() == 10_000, "{o:?}");
    run(&db, "drop schema t_with cascade").await.unwrap();
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn read_only_cannot_be_talked_around() {
    let admin = Postgres::open(URL, false, false).await.unwrap();
    run(&admin, "drop schema if exists t_ro cascade").await.unwrap();
    run(&admin, "create schema t_ro").await.unwrap();
    run(&admin, "create table t_ro.t (n int)").await.unwrap();
    run(&admin, "create function t_ro.sneak() returns int language sql as $$ insert into t_ro.t values (1) returning n $$").await.unwrap();

    let db = Postgres::open(URL, true, true).await.unwrap();
    for sql in [
        "insert into t_ro.t values (1)",
        "with x as (insert into t_ro.t values (1) returning n) select * from x",
        "select t_ro.sneak()",
        "/* select */ truncate t_ro.t",
        "do $$ begin insert into t_ro.t values (1); end $$",
        "vacuum t_ro.t",
        "do $$ begin set transaction read write; insert into t_ro.t values (1); end $$",
        "do $$ begin perform set_config('transaction_read_only', 'off', true); insert into t_ro.t values (1); end $$",
        "do $$ begin commit; insert into t_ro.t values (1); end $$",
        "begin",
    ] {
        let e = run(&db, sql).await.unwrap_err();
        assert!(e.kind == Trouble::ReadOnly || sql.starts_with("do $$"), "{sql}: {e}");
        assert_eq!(first(&run(&admin, "select count(*) from t_ro.t").await.unwrap().1), "0", "{sql}");
    }
    assert!(run(&db, "copy t_ro.t to stdout").await.unwrap_err().message.contains("COPY"));
    // Ways out of a read-only transaction.
    for sql in ["commit", "commit and chain", "rollback", "set default_transaction_read_only = off", "set session characteristics as transaction read write", "set transaction read write", "select set_config('transaction_read_only', 'off', false)", "reset all"] {
        let _ = run(&db, sql).await;
        assert_eq!(run(&db, "insert into t_ro.t values (2)").await.unwrap_err().kind, Trouble::ReadOnly, "after {sql}");
    }
    assert_eq!(first(&run(&db, "select count(*) from t_ro.t").await.unwrap().1), "0");

    // Unlocked, production still asks before a write, and only then.
    db.set_read_only(false).await.unwrap();
    assert_eq!(run(&db, "insert into t_ro.t values (3)").await.unwrap_err().kind, Trouble::Confirm);
    assert_eq!(run(&db, "select t_ro.sneak()").await.unwrap_err().kind, Trouble::Confirm);
    assert_eq!(first(&run(&db, "select count(*) from t_ro.t").await.unwrap().1), "0");
    assert_eq!(db.run("insert into t_ro.t values (3), (4)", true, LIMIT, |_| {}).await.unwrap().rows, 2);
    // Locking has to wait for an open transaction.
    assert_eq!(run(&db, "begin").await.unwrap().0.transaction, Transaction::Open);
    assert_eq!(run(&db, "delete from t_ro.t").await.unwrap_err().kind, Trouble::Confirm);
    // Reads stay free of questions, and what only looks like one doesn't get by.
    assert_eq!(first(&run(&db, "select count(*) from t_ro.t").await.unwrap().1), "2");
    for sql in ["select t_ro.sneak()", "explain analyze delete from t_ro.t", "with x as (delete from t_ro.t returning n) select * from x", "/* /* */ begin */ delete from t_ro.t"] {
        let e = run(&db, sql).await.unwrap_err();
        assert_eq!((e.kind, e.transaction), (Trouble::Confirm, Transaction::Open), "{sql}");
    }
    assert!(run(&db, "select set_config('transaction_read_only', 'off', true), t_ro.sneak()").await.is_err());
    assert_eq!(first(&run(&db, "select count(*) from t_ro.t").await.unwrap().1), "2");
    assert!(db.set_read_only(true).await.is_err());
    // Confirmed, the transaction can still write.
    assert_eq!(db.run("delete from t_ro.t", true, LIMIT, |_| {}).await.unwrap().rows, 2);
    assert_eq!(run(&db, "rollback").await.unwrap().0.transaction, Transaction::None);
    assert_eq!(run(&db, "/* /* */ begin */ delete from t_ro.t").await.unwrap_err().kind, Trouble::Confirm);
    db.set_read_only(true).await.unwrap();
    run(&admin, "drop schema t_ro cascade").await.unwrap();
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn keeps_track_of_transactions_and_stops() {
    let db = Arc::new(Postgres::open(URL, false, false).await.unwrap());
    assert_eq!(run(&db, "select 1").await.unwrap().0.transaction, Transaction::None);
    assert_eq!(run(&db, "begin").await.unwrap().0.transaction, Transaction::Open);
    assert_eq!(run(&db, "select 1/0").await.unwrap_err().transaction, Transaction::Failed);
    assert_eq!(run(&db, "rollback").await.unwrap().0.transaction, Transaction::None);
    assert_eq!(run(&db, "do $$ begin raise notice 'hello'; end $$").await.unwrap().0.notices, ["NOTICE: hello"]);

    let other = db.clone();
    let slow = tokio::spawn(async move { run(&other, "select pg_sleep(30)").await.map(|_| ()) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Looking things up doesn't wait for the running query.
    assert!(!db.schema().await.unwrap().tables.is_empty());
    db.stop();
    assert_eq!(slow.await.unwrap().unwrap_err().kind, Trouble::Stopped);
    // Stopping when nothing runs harms nothing.
    db.stop();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(first(&run(&db, "select 5").await.unwrap().1), "5");

    // A lost connection comes back; a lost transaction is said.
    run(&db, "begin").await.unwrap();
    let pid = first(&run(&db, "select pg_backend_pid()").await.unwrap().1).to_owned();
    let admin = Postgres::open(URL, false, false).await.unwrap();
    run(&admin, &format!("select pg_terminate_backend({pid})")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(run(&db, "select 1").await.unwrap_err().message.contains("transaction"));
    assert_eq!(first(&run(&db, "select 6").await.unwrap().1), "6");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn follows_foreign_keys() {
    let db = Postgres::open(URL, false, true).await.unwrap();
    let s = db.schema().await.unwrap();
    let table = |n: &str| s.tables.iter().find(|t| t.schema == "public" && t.name == n).unwrap();
    let (orders, customers, items) = (table("orders"), table("customers"), table("order_items"));
    assert_eq!((orders.rows, items.key.len()), (Some(212_000.0), 2));
    let link = |from: u32, to: u32| s.links.iter().find(|l| l.from == from && l.to == to).unwrap();
    assert!(link(orders.id, customers.id).indexed && link(items.id, orders.id).indexed);
    assert!(!link(table("refunds").id, orders.id).indexed);

    let look = |t: u32, columns: Vec<i16>, value: &str| LookUp { table: t, columns, values: vec![value.into()], limit: 5 };
    let names = db.names(customers.id, customers.key[0], customers.columns.iter().find(|c| c.name == "name").unwrap().num, vec!["1".into(), "2".into(), "-5".into()]).await.unwrap();
    assert!(names.len() == 2 && names.iter().all(|(_, n)| n.is_some()));
    let order = db.look_up(&look(orders.id, orders.key.clone(), "90412")).await.unwrap();
    let customer = order[0][1].clone().unwrap();
    let theirs = db.look_up(&look(orders.id, link(orders.id, customers.id).from_columns.clone(), &customer)).await.unwrap();
    assert!(!theirs.is_empty() && theirs.iter().all(|r| r[1].as_deref() == Some(&customer)));
    assert!(db.look_up(&look(customers.id, customers.key.clone(), "1 or true")).await.is_err(), "values are only values");
    assert!(db.look_up(&look(orders.id, vec![99], "1")).await.is_err());
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn says_why_it_cannot_connect() {
    let message = async |url: &str| Postgres::open(url, false, true).await.err().unwrap().message;
    assert!(message("postgres://nova:wrong@127.0.0.1:15432/shop").await.contains("password authentication failed"));
    assert!(message("postgres://nova:nova-dev@127.0.0.1:15432/nope").await.contains("does not exist"));
    assert!(message("postgres://nova:nova-dev@127.0.0.1:15432/shop?sslmode=verify-full").await.contains("TLS"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn names_schemas_without_tables_and_the_servers_own() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    run(&db, "drop schema if exists t_empty cascade").await.unwrap();
    run(&db, "create schema t_empty").await.unwrap();
    let s = db.schema().await.unwrap();
    run(&db, "drop schema t_empty").await.unwrap();
    assert_eq!(s.database, "shop");
    let system = |name: &str| s.schemas.iter().find(|n| n.name == name).map(|n| n.system);
    assert_eq!((system("t_empty"), system("public"), system("pg_catalog"), system("information_schema"), system("pg_toast")), (Some(false), Some(false), Some(true), Some(true), None));
    let order: Vec<(bool, &str)> = s.schemas.iter().map(|n| (n.system, n.name.as_str())).collect();
    assert!(order.is_sorted(), "{order:?}");
    assert!(s.tables.iter().all(|t| system(&t.schema) == Some(false)), "the catalogs stay out of the list");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn reads_the_tables_of_one_schema() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    run(&db, "drop schema if exists \"t_One's\" cascade").await.unwrap();
    run(&db, "create schema \"t_One's\"").await.unwrap();
    run(&db, "create table \"t_One's\".parted (n int, at date, primary key (at, n)) partition by range (at)").await.unwrap();
    run(&db, "create table \"t_One's\".part partition of \"t_One's\".parted default").await.unwrap();
    run(&db, "create materialized view \"t_One's\".seen as select 1.5::numeric(5,2) as n").await.unwrap();
    let s = db.schema().await.unwrap();
    for schema in ["t_One's", "public"] {
        let whole: Vec<_> = s.tables.iter().filter(|t| t.schema == schema).collect();
        assert!(!whole.is_empty());
        assert_eq!(format!("{whole:?}"), format!("{:?}", db.tables_in(schema).await.unwrap().iter().collect::<Vec<_>>()));
    }
    run(&db, "drop schema \"t_One's\" cascade").await.unwrap();
    assert!(db.tables_in("t_One's").await.unwrap().is_empty() && db.tables_in("' or true --").await.unwrap().is_empty());

    let catalog = db.tables_in("pg_catalog").await.unwrap();
    let class = catalog.iter().find(|t| t.name == "pg_class").unwrap();
    let num = |name: &str| class.columns.iter().find(|c| c.name == name).unwrap().num;
    assert_eq!((class.kind, catalog.iter().find(|t| t.name == "pg_tables").unwrap().kind), ("table", "view"));
    // Both what was just read and what was known before can be looked in.
    let look = LookUp { table: class.id, columns: vec![num("relname")], values: vec!["orders".into()], limit: 5 };
    assert!(!db.look_up(&look).await.unwrap().is_empty());
    let orders = s.tables.iter().find(|t| t.schema == "public" && t.name == "orders").unwrap();
    assert_eq!(db.look_up(&LookUp { table: orders.id, columns: vec![orders.key[0]], values: vec!["90412".into()], limit: 5 }).await.unwrap().len(), 1);
    assert_eq!(db.names(orders.id, 1, 1, vec!["90412".into()]).await.unwrap().len(), 1);
    assert!(!db.tables_in("information_schema").await.unwrap().is_empty());
    assert!(db.schema().await.unwrap().tables.iter().all(|t| t.schema != "pg_catalog"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn lists_databases_and_opens_another() {
    let db = Postgres::open(URL, false, true).await.unwrap();
    let all = db.databases().await.unwrap();
    let of = |name: &str| all.iter().find(|d| d.name == name).map(|d| (d.current, d.open, d.system));
    assert_eq!((of("shop"), of("postgres"), of("template0")), (Some((true, true, false)), Some((false, true, false)), None));

    let other = Postgres::open(&in_database(URL, "postgres").unwrap(), false, true).await.unwrap();
    let s = other.schema().await.unwrap();
    assert_eq!((s.database.as_str(), other.name.as_str()), ("postgres", "127.0.0.1:15432/postgres"));
    assert!(s.schemas.iter().any(|n| n.name == "public" && !n.system), "{:?}", s.schemas);
    assert_eq!(other.databases().await.unwrap().iter().filter(|d| d.current).map(|d| d.name.as_str()).collect::<Vec<_>>(), ["postgres"]);
}

/// What a table's tab relies on: it runs on a connection of its own. The server
/// says where columns come from, but rows can only be followed once the tables were read.
#[tokio::test]
#[ignore = "needs the local test servers"]
async fn a_second_connection_follows_rows_once_it_read_the_tables() {
    let first = Postgres::open(URL, false, false).await.unwrap();
    let known = first.schema().await.unwrap();
    let orders = known.tables.iter().find(|t| t.schema == "public" && t.name == "orders").unwrap();
    let second = Postgres::open(URL, false, true).await.unwrap();
    let mut columns = Vec::new();
    second.run("select * from orders limit 3", false, LIMIT, |e| if let Event::Columns(c) = e { columns = c }).await.unwrap();
    assert_eq!((columns[0].table, columns[1].num), (Some(orders.id), Some(2)));
    let look = LookUp { table: orders.id, columns: vec![1], values: vec!["90412".into()], limit: 5 };
    assert!(second.look_up(&look).await.is_err(), "nothing is known yet");
    second.schema().await.unwrap();
    assert_eq!(second.look_up(&look).await.unwrap().len(), 1);
    assert_eq!(second.names(orders.id, 1, 1, vec!["90412".into()]).await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn statements_of_a_script_run_one_after_the_other() {
    let db = Postgres::open(URL, false, false).await.unwrap();
    // As the editor sends them: one at a time, with the comments inside them.
    let script = [
        "SHOW shared_preload_libraries",
        "SELECT r.rolname,\n       r.rolconnlimit -- isn't it; so\n  FROM pg_roles r WHERE r.rolname = 'nova'",
        "BEGIN",
        "CREATE SCHEMA nova_script",
        "CREATE TABLE nova_script.t (n int)",
        "INSERT INTO nova_script.t VALUES (1), (2)",
        "SELECT count(*) /* both; */ FROM nova_script.t",
        "ROLLBACK",
    ];
    let mut got = Vec::new();
    for sql in script {
        let (o, rows) = run(&db, sql).await.unwrap();
        got.push((o.has_columns, o.rows, o.transaction, rows.first().and_then(|r| r[0].clone())));
    }
    assert!(got[0].0 && got[1].3.as_deref() == Some("nova"));
    assert_eq!((got[2].2, got[5].1, got[6].3.as_deref(), got[7].2), (Transaction::Open, 2, Some("2"), Transaction::None));
    assert_eq!(first(&run(&db, "select count(*) from pg_namespace where nspname = 'nova_script'").await.unwrap().1), "0");
}
