//! Against the local SQL Server. Each test makes and drops a schema of its own.
use std::sync::Arc;
use std::time::Duration;

use nova_engine::address::in_database;
use nova_engine::sql::{Column, Event, LookUp, Outcome, Row, SqlError, Table, Transaction, Trouble};
use nova_engine::sqlserver::SqlServer;

const URL: &str = "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true";
const LIMIT: Duration = Duration::from_secs(60);

/// The rows of the last result.
async fn run(db: &SqlServer, sql: &str) -> Result<(Outcome, Vec<Row>), SqlError> {
    let mut rows = Vec::new();
    let o = db
        .run(sql, false, LIMIT, |e| match e {
            Event::Columns(_) => rows.clear(),
            Event::Rows(r) => rows.extend(r),
        })
        .await?;
    Ok((o, rows))
}

fn first(rows: &[Row]) -> &str {
    rows[0][0].as_deref().unwrap()
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn writes_values_like_the_server() {
    let db = SqlServer::open(URL, false, false).await.unwrap();
    // Each value next to the server's own text for it.
    let values = [
        ("cast(255 as tinyint)", ""),
        ("cast(-9223372036854775808 as bigint)", ""),
        ("cast(-1234.5600 as decimal(38,4))", ""),
        ("cast(-0.05 as money)", ", 2"),
        ("cast(922337203685477.5807 as money)", ", 2"),
        ("cast(-214748.3648 as smallmoney)", ", 2"),
        ("cast('2026-12-25T23:59:59.9999999' as datetime2)", ", 121"),
        ("cast('0001-01-01T00:00:01.5' as datetime2(1))", ", 121"),
        ("cast('2024-02-29T13:14:15' as datetime2(0))", ", 121"),
        ("cast('2026-12-25T10:11:12.997' as datetime)", ", 121"),
        ("cast('1753-01-01T00:00:00.003' as datetime)", ", 121"),
        ("cast('2026-12-25' as date)", ", 121"),
        ("cast('10:11:12.123' as time(3))", ", 121"),
        ("cast('2026-01-01 02:00:00.5 +05:30' as datetimeoffset(2))", ", 121"),
        ("cast('2026-01-01 22:00:00 -03:30' as datetimeoffset(0))", ", 121"),
        ("cast('6F9619FF-8B86-D011-B42D-00C04FC964FF' as uniqueidentifier)", ""),
        ("cast(0x00FF10 as varbinary(10))", ", 1"),
        ("cast(N'Hà Nội 👍' as nvarchar(50))", ""),
        ("cast('café' as varchar(50))", ""),
        ("cast(1 as bit)", ""),
        ("cast(0.1 as float)", ""),
        ("cast('<a>x</a>' as xml)", ""),
    ];
    let list: Vec<String> = values.iter().map(|(v, style)| format!("{v}, convert(nvarchar(100), {v}{style})")).collect();
    let (_, rows) = run(&db, &format!("select {}", list.join(", "))).await.unwrap();
    for (i, (v, _)) in values.iter().enumerate() {
        assert_eq!(rows[0][i * 2], rows[0][i * 2 + 1], "{v}");
    }
    let (_, rows) = run(&db, "select null, cast('2026-12-25T10:11:00' as smalldatetime), cast(1e300 as float), cast(cast(5 as int) as sql_variant)").await.unwrap();
    assert_eq!(rows[0], [None, Some("2026-12-25 10:11:00".into()), Some("1e300".into()), Some("5".into())]);
    let (o, rows) = run(&db, "select replicate(cast(N'é' as nvarchar(max)), 200000)").await.unwrap();
    assert!(o.cut && first(&rows).ends_with("é…"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn runs_batches() {
    let db = SqlServer::open(URL, false, false).await.unwrap();
    db.schema().await.unwrap();
    let mut columns: Vec<Column> = Vec::new();
    db.run("select o.id, o.customer_id + 1 as n, c.name from dbo.orders o join dbo.customers c on c.id = o.customer_id where o.id = 5", false, LIMIT, |e| if let Event::Columns(c) = e { columns = c }).await.unwrap();
    assert_eq!(columns.iter().map(|c| (c.name.as_str(), c.table.is_some(), c.num, c.numeric)).collect::<Vec<_>>(), [("id", true, Some(1), true), ("n", false, None, true), ("name", true, Some(2), false)]);

    let (o, rows) = run(&db, "declare @x int = 3; print 'hello'; select 1; select @x + 1").await.unwrap();
    assert_eq!((first(&rows), o.notices.len(), o.notices[0].as_str()), ("4", 1, "hello"));
    let (o, rows) = run(&db, "select * from dbo.orders where 1 = 0").await.unwrap();
    assert_eq!((o.has_columns, rows.len()), (true, 0));
    let e = run(&db, "select id,\n nmae from dbo.orders").await.unwrap_err();
    assert_eq!((e.message.as_str(), e.position), ("Invalid column name 'nmae'.", Some(13)));
    let o = run(&db, "create table #t (n int); insert #t values (1), (2); update #t set n = 5").await.unwrap().0;
    assert_eq!((o.rows, o.has_columns), (4, false));
    assert_eq!(run(&db, "merge #t t using (select 5 n) s on s.n = t.n when matched then delete").await.unwrap().0.rows, 2);

    for _ in 0..3 {
        let (o, rows) = run(&db, "select a.order_id from dbo.order_items a cross join dbo.order_items b").await.unwrap();
        assert!(o.truncated && rows.len() == 10_000 && o.rows == 10_000 && o.elapsed_ms < 3000.0, "{o:?}");
        assert_eq!(first(&run(&db, "select 7").await.unwrap().1), "7");
    }
    // A full result doesn't keep the next statement from running.
    let mut results: Vec<usize> = Vec::new();
    let o = db
        .run("select value from generate_series(1, 10001); select 2 -- done;", false, LIMIT, |e| match e {
            Event::Columns(_) => results.push(0),
            Event::Rows(r) => *results.last_mut().unwrap() += r.len(),
        })
        .await
        .unwrap();
    assert_eq!((results, o.truncated, o.notices), (vec![10_000, 1], false, vec!["Result 1 has more rows than the 10000 shown.".to_owned()]));
    let (o, rows) = run(&db, "select value from generate_series(1, 10000)").await.unwrap();
    assert_eq!((o.truncated, rows.len()), (false, 10_000));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn read_only_and_production() {
    let admin = SqlServer::open(URL, false, false).await.unwrap();
    run(&admin, "drop table if exists dbo.t_nova_ro; create table dbo.t_nova_ro (n int)").await.unwrap();
    let count = async || first(&run(&admin, "select count(*) from dbo.t_nova_ro").await.unwrap().1).to_owned();

    let db = SqlServer::open(URL, true, true).await.unwrap();
    for sql in ["insert dbo.t_nova_ro values (1)", "select 1 insert dbo.t_nova_ro values (1)", "select 1.e0insert dbo.t_nova_ro values (1)", "select 1.e0commit select 1.e0insert dbo.t_nova_ro values (1)", "begin tran", "exec sp_who", "select * into dbo.t_nova_x from dbo.t_nova_ro"] {
        assert_eq!(run(&db, sql).await.unwrap_err().kind, Trouble::ReadOnly, "{sql}");
    }
    let (o, _) = run(&db, "select top (3) * from dbo.orders").await.unwrap();
    assert_eq!((o.rows, o.transaction), (3, Transaction::None));

    db.set_read_only(false).await.unwrap();
    assert_eq!(run(&db, "insert dbo.t_nova_ro values (1)").await.unwrap_err().kind, Trouble::Confirm);
    assert_eq!(count().await, "0");
    assert_eq!(db.run("insert dbo.t_nova_ro values (1), (2)", true, LIMIT, |_| {}).await.unwrap().rows, 2);
    assert_eq!(run(&db, "begin tran").await.unwrap().0.transaction, Transaction::Open);
    assert_eq!(run(&db, "commit delete from dbo.t_nova_ro").await.unwrap_err().kind, Trouble::Confirm);
    // A read in it is undone to where it started, and what was written before stays.
    db.run("insert dbo.t_nova_ro values (3)", true, LIMIT, |_| {}).await.unwrap();
    let (o, events) = run(&db, "select count(*) from dbo.t_nova_ro").await.unwrap();
    assert_eq!((first(&events), o.transaction), ("3", Transaction::Open));
    assert_eq!(first(&run(&db, "select count(*) from dbo.t_nova_ro").await.unwrap().1), "3");
    assert!(db.set_read_only(true).await.is_err());
    assert_eq!(run(&db, "rollback").await.unwrap().0.transaction, Transaction::None);
    assert_eq!(count().await, "2");
    run(&admin, "drop table dbo.t_nova_ro").await.unwrap();
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn keeps_track_of_transactions_and_stops() {
    let db = Arc::new(SqlServer::open(URL, false, false).await.unwrap());
    run(&db, "begin tran").await.unwrap();
    assert_eq!(run(&db, "select 1/0").await.unwrap_err().transaction, Transaction::Open, "SQL Server carries on after most errors");
    assert_eq!(run(&db, "rollback").await.unwrap().0.transaction, Transaction::None);

    let other = db.clone();
    let slow = tokio::spawn(async move { run(&other, "waitfor delay '00:00:30'").await.map(|_| ()) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!db.schema().await.unwrap().tables.is_empty(), "doesn't wait for the running query");
    db.stop();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), slow).await.unwrap().unwrap().unwrap_err().kind, Trouble::Stopped);
    db.stop();
    assert_eq!(first(&run(&db, "select 5").await.unwrap().1), "5");

    run(&db, "begin tran").await.unwrap();
    let id = first(&run(&db, "select @@spid").await.unwrap().1).to_owned();
    let admin = SqlServer::open(URL, false, false).await.unwrap();
    run(&admin, &format!("kill {id}")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The first call may be the one that notices.
    let mut said = Vec::new();
    for _ in 0..2 {
        if let Err(e) = run(&db, "select 1").await {
            said.push(e.message);
        }
    }
    assert!(said.iter().any(|m| m.contains("open transaction")), "{said:?}");
    assert_eq!(first(&run(&db, "select 6").await.unwrap().1), "6");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn follows_foreign_keys() {
    let db = SqlServer::open(URL, false, true).await.unwrap();
    let s = db.schema().await.unwrap();
    let table = |n: &str| s.tables.iter().find(|t| t.schema == "dbo" && t.name == n).unwrap();
    let (orders, customers, items) = (table("orders"), table("customers"), table("order_items"));
    assert_eq!((orders.rows, items.key.as_slice(), orders.columns[3].kind.as_str()), (Some(212_000.0), [1, 2].as_slice(), "decimal(10,2)"));
    let link = |from: u32, to: u32| s.links.iter().find(|l| l.from == from && l.to == to).unwrap();
    assert!(link(orders.id, customers.id).indexed && link(items.id, orders.id).indexed && !link(table("refunds").id, orders.id).indexed);

    let look = |t: u32, columns: Vec<i16>, value: &str| LookUp { table: t, columns, values: vec![value.into()], limit: 5 };
    let order = db.look_up(&look(orders.id, vec![1], "90412")).await.unwrap();
    let customer = order[0][1].clone().unwrap();
    let theirs = db.look_up(&look(orders.id, vec![2], &customer)).await.unwrap();
    assert!(!theirs.is_empty() && theirs.iter().all(|r| r[1].as_deref() == Some(&customer)));
    let placed = order[0][4].clone().unwrap();
    assert_eq!(db.look_up(&look(orders.id, vec![5], &placed)).await.unwrap()[0][0].as_deref(), Some("90412"), "a date finds itself");
    assert!(db.look_up(&look(customers.id, vec![1], "1 or 1=1")).await.is_err(), "values are only values");
    let names = db.names(customers.id, 1, 2, vec!["1".into(), "2".into(), "-5".into()]).await.unwrap();
    assert!(names.len() == 2 && names.iter().all(|(_, n)| n.is_some()));

    // Its own open transaction doesn't block looking.
    let writer = SqlServer::open(URL, false, false).await.unwrap();
    writer.schema().await.unwrap();
    run(&writer, "begin tran").await.unwrap();
    run(&writer, "update dbo.customers set city = city where id = 1").await.unwrap();
    assert_eq!(writer.look_up(&look(customers.id, vec![1], "1")).await.unwrap().len(), 1);
    run(&writer, "rollback").await.unwrap();
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn says_why_it_cannot_connect() {
    let error = async |url: &str| SqlServer::open(url, false, true).await.err().unwrap();
    assert!(error("sqlserver://sa:wrong@127.0.0.1:11433/Billing?trustServerCertificate=true").await.message.contains("Login failed"));
    // The test server's certificate is its own.
    let e = error("sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing").await;
    assert!(e.help.is_some_and(|h| h.contains("trustServerCertificate")), "{}", e.message);
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn names_schemas_without_tables_and_the_servers_own() {
    let db = SqlServer::open(URL, false, false).await.unwrap();
    run(&db, "drop schema if exists t_nova_empty").await.unwrap();
    run(&db, "create schema t_nova_empty").await.unwrap();
    let s = db.schema().await.unwrap();
    run(&db, "drop schema t_nova_empty").await.unwrap();
    assert_eq!(s.database, "Billing");
    let system = |name: &str| s.schemas.iter().find(|n| n.name == name).map(|n| n.system);
    assert_eq!((system("t_nova_empty"), system("dbo"), system("sys"), system("INFORMATION_SCHEMA"), system("db_owner"), system("guest")), (Some(false), Some(false), Some(true), Some(true), None, None));
    assert!(s.schemas.is_sorted_by_key(|n| n.system), "{:?}", s.schemas);
    assert!(s.tables.iter().all(|t| system(&t.schema) == Some(false)), "the server's own stay out of the list");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn reads_the_tables_of_one_schema() {
    let db = SqlServer::open(URL, false, false).await.unwrap();
    let drop = "drop view if exists [t_nova One's].seen; drop table if exists [t_nova One's].t; drop schema if exists [t_nova One's]";
    run(&db, drop).await.unwrap();
    run(&db, "create schema [t_nova One's]").await.unwrap();
    run(&db, "create table [t_nova One's].t (a nvarchar(20), n decimal(9,3) not null, b int not null, primary key (b, n))").await.unwrap();
    run(&db, "create view [t_nova One's].seen as select n from [t_nova One's].t").await.unwrap();
    let s = db.schema().await.unwrap();
    for schema in ["t_nova One's", "dbo"] {
        // Another test makes and drops a table in `dbo` at the same time.
        let of = |tables: &[Table]| tables.iter().filter(|t| t.schema == schema && !t.name.starts_with("t_nova_")).map(|t| format!("{t:?}")).collect::<Vec<_>>();
        let whole = of(&s.tables);
        assert!(!whole.is_empty());
        assert_eq!(whole, of(&db.tables_in(schema).await.unwrap()));
    }
    run(&db, drop).await.unwrap();
    assert!(db.tables_in("t_nova One's").await.unwrap().is_empty() && db.tables_in("' or 1=1 --").await.unwrap().is_empty());

    let own = db.tables_in("sys").await.unwrap();
    let objects = own.iter().find(|t| t.name == "objects").unwrap();
    let num = |name: &str| objects.columns.iter().find(|c| c.name == name).unwrap().num;
    // Their numbers are negative on the server, and have to stay apart here.
    assert_eq!(own.iter().map(|t| t.id).collect::<std::collections::HashSet<_>>().len(), own.len());
    assert!(own.iter().all(|t| t.id != 0 && !t.columns.is_empty()));
    // Both what was just read and what was known before can be looked in.
    let look = LookUp { table: objects.id, columns: vec![num("name")], values: vec!["orders".into()], limit: 5 };
    assert_eq!(db.look_up(&look).await.unwrap().len(), 1);
    let orders = s.tables.iter().find(|t| t.schema == "dbo" && t.name == "orders").unwrap();
    assert_eq!(db.names(orders.id, 1, 1, vec!["5".into()]).await.unwrap().len(), 1);
    let mut columns: Vec<Column> = Vec::new();
    db.run("select o.id, s.name from dbo.orders o join sys.objects s on s.object_id = o.id", false, LIMIT, |e| if let Event::Columns(c) = e { columns = c }).await.unwrap();
    assert_eq!(columns[0].table, Some(orders.id));
    assert!(db.tables_in("INFORMATION_SCHEMA").await.unwrap().iter().any(|t| t.name == "TABLES" && t.kind == "view"));
    assert!(db.schema().await.unwrap().tables.iter().all(|t| t.schema != "sys"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn every_system_view_listed_can_be_selected_from() {
    let db = SqlServer::open(URL, false, true).await.unwrap();
    for schema in ["sys", "INFORMATION_SCHEMA"] {
        for t in db.tables_in(schema).await.unwrap() {
            let r = run(&db, &format!("select top (0) * from [{schema}].[{}]", t.name)).await;
            assert!(r.is_ok(), "{schema}.{}: {}", t.name, r.unwrap_err());
        }
    }
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn lists_databases_and_opens_another() {
    let db = SqlServer::open(URL, false, true).await.unwrap();
    let all = db.databases().await.unwrap();
    let of = |name: &str| all.iter().find(|d| d.name == name).map(|d| (d.current, d.open, d.system));
    assert_eq!((of("Billing"), of("master")), (Some((true, true, false)), Some((false, true, true))));

    let other = SqlServer::open(&in_database(URL, "master").unwrap(), false, true).await.unwrap();
    let s = other.schema().await.unwrap();
    assert_eq!((s.database.as_str(), other.name.as_str()), ("master", "127.0.0.1:11433/master"));
    assert!(s.schemas.iter().any(|n| n.name == "dbo" && !n.system), "{:?}", s.schemas);
}

/// What a table's tab relies on: it runs on a connection of its own, which has
/// to read the tables once before its columns and rows can be followed.
#[tokio::test]
#[ignore = "needs the local test servers"]
async fn a_second_connection_knows_tables_once_it_read_them() {
    let first = SqlServer::open(URL, false, false).await.unwrap();
    let known = first.schema().await.unwrap();
    let orders = known.tables.iter().find(|t| t.schema == "dbo" && t.name == "orders").unwrap();
    let second = SqlServer::open(URL, false, true).await.unwrap();
    async fn columns(db: &SqlServer) -> Vec<Column> {
        let mut columns = Vec::new();
        db.run("select top (3) * from dbo.orders", false, LIMIT, |e| if let Event::Columns(c) = e { columns = c }).await.unwrap();
        columns
    }
    let look = LookUp { table: orders.id, columns: vec![1], values: vec!["90412".into()], limit: 5 };
    assert!(columns(&second).await.iter().all(|c| c.table.is_none()), "nothing is known yet");
    assert!(second.look_up(&look).await.is_err());
    second.schema().await.unwrap();
    let now = columns(&second).await;
    // The same numbers as on the first connection, so the window's tables fit both.
    assert_eq!((now[0].table, now[1].num), (Some(orders.id), Some(2)));
    assert_eq!(second.look_up(&look).await.unwrap().len(), 1);
    assert_eq!(second.names(orders.id, 1, 1, vec!["90412".into()]).await.unwrap().len(), 1);
}
