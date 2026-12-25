//! Exports from the local test servers.
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nova_engine::export::{Exported, Format, export};
use nova_engine::sql::{Database, SqlError, Transaction, Trouble};

const PG: &str = "postgres://nova:nova-dev@127.0.0.1:15432/shop";
const MS: &str = "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true";
const LIMIT: Duration = Duration::from_secs(60);
const CSV: Format = Format::Csv { safe: true };

/// A folder of its own, to see what's left in it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nova-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    async fn put(&self, db: &Database, sql: &str, format: Format, limit: Duration) -> Result<(Exported, String), SqlError> {
        let path = self.0.join("out");
        let done = export(db, sql, limit, &path, format, |_| {}).await?;
        Ok((done, std::fs::read_to_string(path).unwrap()))
    }
    fn files(&self) -> usize {
        std::fs::read_dir(&self.0).unwrap().count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn run(db: &Database, sql: &str) -> Transaction {
    db.run(sql, true, LIMIT, |_| {}).await.unwrap().transaction
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn exports_everything_in_little_memory() {
    let memory = || memory_stats::memory_stats().map_or(0, |m| if cfg!(windows) { m.virtual_mem } else { m.physical_mem });
    for (url, name) in [(PG, "pg"), (MS, "ms")] {
        let (db, dir) = (Database::open(url, true, true).await.unwrap(), Folder::new(name));
        let (before, mut most, mut told, t) = (memory(), 0, 0, Instant::now());
        let path = dir.0.join("all.csv");
        let done = export(&db, "select * from order_items", LIMIT, &path, CSV, |n| {
            most = most.max(memory());
            told = n;
        })
        .await
        .unwrap();
        let lines = std::fs::read_to_string(&path).unwrap().lines().count() as u64;
        println!("{name}: {} rows in {:?}, {} MB more memory", done.rows, t.elapsed(), most.saturating_sub(before) >> 20);
        assert!(done.rows > 500_000 && lines == done.rows + 1 && told == done.rows, "{lines} {told}");
        assert!(most < before + (48 << 20));
        assert_eq!(dir.files(), 1);
    }
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn writes_whole_values_and_their_types() {
    let dir = Folder::new("values");
    let db = Database::open(PG, false, false).await.unwrap();
    let (_, text) = dir.put(&db, "select repeat('é', 100000) as long, 1.50 as n, true as b, null as z, '{\"a\":1}'::jsonb as j, 'NaN'::float8 as f", Format::Json, LIMIT).await.unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v[0]["long"].as_str().unwrap().chars().count(), 100_000);
    assert!(text.contains("\"n\":1.50,\"b\":true,\"z\":null,\"j\":{\"a\": 1},\"f\":\"NaN\""), "{}", &text[text.len() - 120..]);

    let db = Database::open(MS, false, false).await.unwrap();
    let (_, text) = dir.put(&db, "select replicate(cast(N'é' as nvarchar(max)), 100000) as long, cast(0.5 as decimal(5,2)) as n, cast(1 as bit) as b, null as z, convert(varbinary(max), replicate(cast('a' as varchar(max)), 70000)) as x", Format::Json, LIMIT).await.unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!((v[0]["long"].as_str().unwrap().chars().count(), v[0]["x"].as_str().unwrap().len()), (100_000, 140_002));
    assert_eq!((v[0]["n"].as_f64(), &v[0]["b"], &v[0]["z"]), (Some(0.5), &true.into(), &serde_json::Value::Null));
    let e = dir.put(&db, "select 1 as a; select 2 as b", CSV, LIMIT).await.unwrap_err();
    assert!(e.message.contains("several results"), "{e}");
    assert_eq!(dir.put(&db, "select 1 as a", CSV, LIMIT).await.unwrap().1, "\u{feff}a\r\n1\r\n", "the connection still works");
    let mut size = None;
    db.run("select @@textsize", false, LIMIT, |e| if let nova_engine::sql::Event::Rows(r) = e { size.clone_from(&r[0][0]) }).await.unwrap();
    assert_eq!(size.as_deref(), Some("131074"), "results on screen stay small");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn never_writes_to_the_database() {
    let dir = Folder::new("writes");
    std::fs::write(dir.0.join("out"), "old").unwrap();
    let old = || std::fs::read(dir.0.join("out")).unwrap() == b"old" && dir.files() == 1;

    // Edits are allowed, and still.
    let db = Database::open(PG, false, false).await.unwrap();
    run(&db, "drop table if exists zz_export").await;
    run(&db, "create table zz_export (n int)").await;
    run(&db, "create or replace function zz_export_add() returns int language sql as 'insert into zz_export values (1) returning n'").await;
    for sql in ["insert into zz_export values (1) returning n", "select zz_export_add()", "with x as (insert into zz_export values (1) returning n) select * from x", "commit", "begin", "vacuum"] {
        assert!(dir.put(&db, sql, CSV, LIMIT).await.unwrap_err().message.contains("just read"), "{sql}");
        assert!(old(), "{sql}");
    }
    assert!(old());
    // What an open transaction did can be exported, and it stays open.
    assert_eq!(run(&db, "begin").await, Transaction::Open);
    run(&db, "insert into zz_export values (7)").await;
    let e = dir.put(&db, "select zz_export_add()", CSV, LIMIT).await.unwrap_err();
    assert_eq!(e.transaction, Transaction::Open);
    let (done, text) = dir.put(&db, "select n from zz_export", CSV, LIMIT).await.unwrap();
    assert_eq!((done.transaction, text.as_str()), (Transaction::Open, "\u{feff}n\r\n7\r\n"));
    run(&db, "rollback").await;
    run(&db, "drop function zz_export_add()").await;
    run(&db, "drop table zz_export").await;

    std::fs::write(dir.0.join("out"), "old").unwrap();
    let db = Database::open(MS, false, false).await.unwrap();
    run(&db, "drop table if exists dbo.zz_export; create table dbo.zz_export (n int)").await;
    for sql in ["insert dbo.zz_export output inserted.n values (1)", "select 1 insert dbo.zz_export values (1)", "exec sp_who", "declare @x int = 1"] {
        assert!(dir.put(&db, sql, CSV, LIMIT).await.is_err(), "{sql}");
        assert!(old(), "{sql}");
    }
    assert_eq!(run(&db, "begin tran").await, Transaction::Open);
    run(&db, "insert dbo.zz_export values (7)").await;
    let (done, text) = dir.put(&db, "select n from dbo.zz_export", CSV, LIMIT).await.unwrap();
    assert_eq!((done.transaction, text.as_str()), (Transaction::Open, "\u{feff}n\r\n7\r\n"));
    run(&db, "rollback").await;
    run(&db, "drop table dbo.zz_export").await;
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn leaves_nothing_behind_when_it_ends_early() {
    let endless = [(PG, "select g from generate_series(1, 2000000000) g"), (MS, "with n as (select 1 as g union all select g + 1 from n) select g from n option (maxrecursion 0)")];
    for (url, sql) in endless {
        let (db, dir) = (Database::open(url, false, false).await.unwrap(), Folder::new(&url[..2]));
        let e = dir.put(&db, sql, CSV, Duration::from_secs(1)).await.unwrap_err();
        assert_eq!((e.kind, dir.files()), (Trouble::TimedOut, 0));
        let (r, ()) = tokio::join!(dir.put(&db, sql, CSV, LIMIT), async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            db.stop();
        });
        assert_eq!((r.unwrap_err().kind, dir.files()), (Trouble::Stopped, 0));
        assert!(dir.put(&db, "select 1 as a", CSV, LIMIT).await.is_ok(), "{url}");
        let e = export(&db, "select 1 as a", LIMIT, &dir.0.join("missing/x.csv"), CSV, |_| {}).await.unwrap_err();
        assert!(e.message.contains("can’t be written"), "{e}");
    }
}
