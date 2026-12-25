//! Against the local Redis, in database 10, which this test owns.
use std::sync::atomic::AtomicBool;

use nova_engine::doctor::Finding;
use nova_engine::history::Store;
use nova_engine::redis_keys::{KeyError, Server};
use redis::cmd;

const URL: &str = "redis://127.0.0.1:16379/10";
const MONTHS: u64 = 60 * 24 * 3600;

// One test: they'd share the database.
#[tokio::test]
#[ignore = "needs the local test servers"]
async fn checks_fixes_and_undoes() {
    let mut con = redis::Client::open(URL).unwrap().get_multiplexed_async_connection().await.unwrap();
    cmd("FLUSHDB").exec_async(&mut con).await.unwrap();
    let mut p = redis::pipe();
    for i in 0..3000 {
        p.cmd("SET").arg(format!("cache:meta:hero:{i:08}")).arg("x".repeat(80));
        p.cmd("SET").arg(format!("cache:page:{i:08}")).arg("x".repeat(80)).arg("EX").arg(5000);
        p.cmd("SET").arg(format!("user:{i}")).arg("x".repeat(80));
        // Close to a prefix that gets fixed, but not under it.
        p.cmd("SET").arg(format!("cartoon:{i}")).arg("x".repeat(80));
    }
    p.exec_async(&mut con).await.unwrap();
    // Old carts, and some that are in use.
    let dump: Vec<u8> = cmd("DUMP").arg("user:1").query_async(&mut con).await.unwrap();
    let mut p = redis::pipe();
    for i in 0..1000 {
        p.cmd("RESTORE").arg(format!("cart:{i}")).arg(0).arg(&dump).arg("IDLETIME").arg(if i < 900 { MONTHS } else { 5 });
    }
    p.exec_async(&mut con).await.unwrap();
    cmd("SETRANGE").arg("report").arg(3_000_000).arg("x").exec_async(&mut con).await.unwrap();

    let (s, h, go) = (Server::open(URL, true).await.unwrap(), Store::in_memory().unwrap(), AtomicBool::new(false));
    let c = s.check_up(&go, |_| {}).await.unwrap().unwrap();
    assert!(c.measured_all && c.can_fix && c.keys == 13_001);
    let expiry: Vec<_> = c.findings.iter().filter_map(|f| match f {
        Finding::NeverExpires { path, passing, never, stale, .. } => Some((path.join(":"), *passing, *never, *stale)),
        _ => None,
    }).collect();
    // The big report makes the rest a small share, but still worth it.
    assert_eq!(expiry, [("cart".into(), false, 1000.0, 900.0), ("cache:meta".into(), true, 3000.0, 0.0)]);
    assert!(c.findings.iter().any(|f| matches!(f, Finding::BigKey { key, length: 3_000_001, .. } if key == "report")), "{:?}", c.findings);

    // Read only holds for fixes too.
    assert!(matches!(s.expire_under(&h, vec!["cart".into()], 7, true, &go, |_| {}).await, Err(KeyError::ReadOnly)));
    assert!(h.fixes(&s.name).unwrap().is_empty());
    s.set_read_only(false);

    let cart = s.expire_under(&h, vec!["cart".into()], 7, true, &go, |_| {}).await.unwrap();
    assert_eq!(cart.changed, 900);
    let ttl = async |con: &mut redis::aio::MultiplexedConnection, k: &str| cmd("TTL").arg(k).query_async::<i64>(con).await.unwrap();
    let day = 24 * 3600;
    assert!((7 * day - 5..8 * day).contains(&ttl(&mut con, "cart:1").await));
    assert_eq!((ttl(&mut con, "cart:950").await, ttl(&mut con, "cartoon:1").await, ttl(&mut con, "user:1").await), (-1, -1, -1), "in use, or not under it");

    let meta = s.expire_under(&h, vec!["cache".into(), "meta".into()], 1, false, &go, |_| {}).await.unwrap();
    assert_eq!(meta.changed, 3000);
    assert_eq!(h.fixes(&s.name).unwrap().iter().map(|f| f.changed).collect::<Vec<_>>(), [3000, 900]);
    assert!(h.fixes("other:6379/0").unwrap().is_empty());
    let again = s.expire_under(&h, vec!["cache".into(), "meta".into()], 30, false, &go, |_| {}).await.unwrap();
    assert_eq!((again.changed, h.fixes(&s.name).unwrap().len()), (0, 2), "nothing to do leaves nothing to undo");

    // Undo spares an expiry somebody else set since.
    cmd("EXPIRE").arg("cart:2").arg(100).exec_async(&mut con).await.unwrap();
    assert_eq!(s.undo_expire(&h, cart.id, &go, |_| {}).await.unwrap(), 899);
    assert_eq!(ttl(&mut con, "cart:1").await, -1);
    assert!(ttl(&mut con, "cart:2").await > 0 && ttl(&mut con, "cache:meta:hero:00000001").await > 0 && ttl(&mut con, "cache:page:00000001").await > 0);

    // Stopped halfway, a fix can still be undone in full.
    let stopped = AtomicBool::new(false);
    let part = s.expire_under(&h, vec!["user".into()], 7, false, &stopped, |p| stopped.store(p.changed > 0, std::sync::atomic::Ordering::Relaxed)).await.unwrap();
    assert!(part.changed > 0 && part.changed < 3000);
    assert_eq!(s.undo_expire(&h, part.id, &go, |_| {}).await.unwrap(), part.changed);
    assert_eq!(s.undo_expire(&h, meta.id, &go, |_| {}).await.unwrap(), 3000);
    assert!(h.fixes(&s.name).unwrap().is_empty());
    cmd("FLUSHDB").exec_async(&mut con).await.unwrap();
}
