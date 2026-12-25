//! What happens when a query runs too long or brings too much.
use std::time::{Duration, Instant};

use nova_engine::sql::{Database, Event, Outcome, Row, SqlError, Transaction, Trouble};

const PG: &str = "postgres://nova:nova-dev@127.0.0.1:15432/shop";
const MS: &str = "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true";
const LIMIT: Duration = Duration::from_secs(30);

async fn run(db: &Database, sql: &str, limit: Duration) -> Result<(Outcome, Vec<Row>), SqlError> {
    let mut rows = Vec::new();
    let o = db
        .run(sql, false, limit, |e| match e {
            Event::Columns(_) => rows.clear(),
            Event::Rows(r) => rows.extend(r),
        })
        .await?;
    Ok((o, rows))
}

fn memory() -> usize {
    let m = memory_stats::memory_stats().unwrap();
    if cfg!(windows) { m.virtual_mem } else { m.physical_mem }
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn queries_end_at_the_time_limit() {
    for (url, sleep, begin) in [(PG, "select pg_sleep(20)", "begin"), (MS, "waitfor delay '00:00:20'", "begin tran")] {
        let db = Database::open(url, false, false).await.unwrap();
        let t = Instant::now();
        let e = run(&db, sleep, Duration::from_secs(1)).await.unwrap_err();
        assert_eq!((e.kind, e.transaction), (Trouble::TimedOut, Transaction::None), "{url} {e}");
        assert!(t.elapsed() < Duration::from_secs(3), "{url} {:?}", t.elapsed());
        // The connection is fine, and nothing left over hits the next query.
        for _ in 0..5 {
            assert_eq!(run(&db, "select 1", LIMIT).await.unwrap().1[0][0].as_deref(), Some("1"));
        }
        run(&db, begin, LIMIT).await.unwrap();
        let e = run(&db, sleep, Duration::from_secs(1)).await.unwrap_err();
        assert_ne!(e.transaction, Transaction::None, "{url}: the transaction is still there");
        run(&db, "rollback", LIMIT).await.unwrap();
    }

    // Catches the request to stop, and goes on for half a minute.
    let db = Database::open(PG, false, false).await.unwrap();
    run(&db, "begin", LIMIT).await.unwrap();
    let t = Instant::now();
    let stubborn = "do $$ begin for i in 1..30 loop begin perform pg_sleep(1); exception when query_canceled then null; end; end loop; end $$";
    let e = run(&db, stubborn, Duration::from_secs(1)).await.unwrap_err();
    assert_eq!((e.kind, e.transaction), (Trouble::TimedOut, Transaction::None));
    assert!(t.elapsed() < Duration::from_secs(14) && e.help.unwrap().contains("closed"), "{:?}", t.elapsed());
    let (o, rows) = run(&db, "select 1", LIMIT).await.unwrap();
    assert_eq!((o.transaction, rows.len()), (Transaction::None, 1), "a new connection");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn results_stay_small() {
    let db = Database::open(PG, false, false).await.unwrap();
    let (o, rows) = run(&db, "select repeat('x', 50000000)", LIMIT).await.unwrap();
    assert!(o.cut && rows[0][0].as_ref().unwrap().len() < 70_000);

    // Many rows, long rows, wide rows.
    for (url, sql) in [
        (PG, "select repeat('x', 60000) from generate_series(1, 20000)".to_owned()),
        (PG, format!("select {} from generate_series(1, 10000)", vec!["null"; 1000].join(","))),
        (MS, "select replicate(cast('x' as varchar(max)), 60000) from (select top 20000 1 as n from dbo.order_items) t".to_owned()),
        (MS, "select replicate(cast('x' as varchar(max)), 200000000)".to_owned()),
        (MS, "select cast(replicate(cast('<a>xxxxxxxxxxxxxxxx</a>' as varchar(max)), 2000000) as xml)".to_owned()),
    ] {
        let db = Database::open(url, false, false).await.unwrap();
        let (t, before) = (Instant::now(), memory());
        let r = run(&db, &sql, LIMIT).await;
        let grew = memory().saturating_sub(before) >> 20;
        let what = r.as_ref().map(|(o, _)| (o.rows, o.truncated, o.cut)).map_err(|e| (e.kind, e.message.clone()));
        println!("{} {what:?} {grew} MB {:?}", &sql[..sql.len().min(70)], t.elapsed());
        assert!(grew < 300 && r.is_ok(), "{what:?}");
        let (o, rows) = r.unwrap();
        let size: usize = rows.iter().flatten().map(|v| 24 + v.as_ref().map_or(0, String::len)).sum();
        assert!(size < 34 << 20 && (o.truncated || o.cut));
    }

    // Messages without end.
    let db = Database::open(MS, false, false).await.unwrap();
    let before = memory();
    let e = run(&db, "while 1 = 1 print replicate('x', 8000)", Duration::from_secs(4)).await.unwrap_err();
    println!("SQL Server, endless print: {:?} {} MB more", e.kind, memory().saturating_sub(before) >> 20);
    assert!(matches!(e.kind, Trouble::TimedOut | Trouble::TooBig));
    run(&db, "select 1", LIMIT).await.unwrap();
}
