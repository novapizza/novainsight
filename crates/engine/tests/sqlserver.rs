//! Against the local SQL Server. Each test makes and drops a schema of its own.
use std::sync::Arc;
use std::time::Duration;

use nova_engine::sql::{Column, Event, LookUp, Outcome, Row, SqlError, Transaction, Trouble};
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
    assert_eq!((first(&rows), o.notices.len(), o.notices[0].as_str()), ("4", 2, "hello"));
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
