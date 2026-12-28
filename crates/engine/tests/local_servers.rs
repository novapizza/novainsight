//! Against the local test servers: npm run db:up, npm run db:seed, npm run test:db.
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use nova_engine::redis_map::{Sizes, Snapshot, scan};

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn redis_map_matches_the_server() {
    let mut last: Option<Snapshot> = None;
    scan("redis://127.0.0.1:16379/0", Duration::from_millis(100), &AtomicBool::new(false), |s| last = Some(s)).await.unwrap();
    let s = last.unwrap();
    assert!(s.done);
    assert!(s.missing.is_empty(), "{:?}", s.missing);
    assert_eq!(s.scanned, s.total_keys);
    let top: Vec<_> = s.root.children.iter().map(|c| c.name.as_str()).collect();
    for name in ["cache", "session", "cart", "product", "orders", "leaderboard", "rate"] {
        assert!(top.contains(&name), "{name} missing from {top:?}. Its keys expire within the hour: npm run db:seed fills them again");
    }
    let find = |g: &str, c: &str| s.root.children.iter().find(|n| n.name == g).unwrap().children.iter().find(|n| n.name == c).unwrap().clone();
    // Types and expiry come through for each kind of key.
    for (g, c, kind) in [("cache", "page", 0), ("session", "web", 1), ("product", "detail", 2), ("product", "tags", 3), ("leaderboard", "alltime", 4), ("orders", "queue", 5), ("orders", "stream", 6)] {
        let n = find(g, c);
        assert!((n.types[kind] - n.keys).abs() < 0.01, "{g}:{c} {:?}", n.types);
        assert!(n.bytes > 0.0);
    }
    let never = find("cache", "image-meta");
    assert!((never.ttl[0] - never.keys).abs() < 0.01);
    assert_eq!(find("cache", "page").ttl[0], 0.0);
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn redis_map_estimates_sizes_without_memory_usage() {
    // Like ElastiCache Serverless, where nobody may run MEMORY or OBJECT.
    let (user, password) = ("novainsight-test-limited", "limited-pw");
    let mut con = redis::Client::open("redis://127.0.0.1:16379/0").unwrap().get_multiplexed_async_connection().await.unwrap();
    let acl = |args: &[&str]| redis::cmd("ACL").arg(args).to_owned();
    acl(&["SETUSER", user, "reset", "on", &format!(">{password}"), "~*", "+@all", "-memory", "-object"]).exec_async(&mut con).await.unwrap();
    let mut last: Option<Snapshot> = None;
    let scanned = scan(&format!("redis://{user}:{password}@127.0.0.1:16379/0"), Duration::from_millis(100), &AtomicBool::new(false), |s| last = Some(s)).await;
    acl(&["DELUSER", user]).exec_async(&mut con).await.unwrap();
    scanned.unwrap();
    let s = last.unwrap();
    assert_eq!(s.sizes, Sizes::Estimated);
    assert!(s.missing.iter().any(|m| m.starts_with("This user may not run MEMORY USAGE, so sizes are estimated")), "{:?}", s.missing);
    assert!(s.missing.iter().any(|m| m.starts_with("This user may not run OBJECT IDLETIME")), "{:?}", s.missing);
    assert!(s.root.bytes > 0.0);
    assert!(s.root.children.iter().all(|c| c.keys == 0.0 || c.bytes > 0.0));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn postgres_has_the_shop() {
    let (client, con) = tokio_postgres::connect("host=127.0.0.1 port=15432 user=nova password=nova-dev dbname=shop", tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(con);
    let row = client.query_one("select (select count(*) from orders), (select count(*) from order_items), (select count(*) from orders where total <= 0)", &[]).await.unwrap();
    assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1), row.get::<_, i64>(2)), (212_000, 530_000, 0));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn sql_server_has_the_shop() {
    use mssql_tds::connection::client_context::ClientContext;
    use mssql_tds::connection::tds_client::ResultSet;
    use mssql_tds::connection_provider::tds_connection_provider::TdsConnectionProvider;
    use mssql_tds::datatypes::column_values::ColumnValues;

    let mut ctx = ClientContext::default();
    ctx.user_name = "sa".into();
    ctx.password = "Nova-dev-2026".into();
    ctx.database = "Billing".into();
    // The container's certificate is self-signed.
    ctx.encryption_options.mode = mssql_tds::core::EncryptionSetting::On;
    ctx.encryption_options.trust_server_certificate = true;
    let mut client = TdsConnectionProvider {}.create_client(ctx, "tcp:127.0.0.1,11433", None).await.unwrap();
    client.execute("select count_big(*) from dbo.orders union all select count_big(*) from dbo.order_items union all select count_big(*) from dbo.customers where city = N'Hà Nội' and name like N'%Trần'".into(), ()).await.unwrap();
    let mut counts = Vec::new();
    while let Some(row) = client.next_row().await.unwrap() {
        match row[0] {
            ColumnValues::BigInt(n) => counts.push(n),
            ref other => panic!("{other:?}"),
        }
    }
    client.close_query().await.unwrap();
    assert_eq!(counts[..2], [212_000, 530_000]);
    assert!(counts[2] > 0, "accented text should survive the seed");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn every_server_says_what_it_is() {
    use nova_engine::status::reach;
    for (address, name) in [
        ("redis://127.0.0.1:16379/0", "Redis "),
        ("postgres://nova:nova-dev@127.0.0.1:15432/shop", "PostgreSQL "),
        ("sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true", "SQL Server "),
    ] {
        let r = reach(address).await.unwrap_or_else(|e| panic!("{address}: {e}"));
        let version = r.server.strip_prefix(name).unwrap_or_else(|| panic!("{address}: {}", r.server));
        assert!(version.starts_with(|c: char| c.is_ascii_digit()) && !version.contains(' '), "{}", r.server);
    }
    // The server is there, but not for this password.
    for address in ["postgres://nova:wrong@127.0.0.1:15432/shop", "sqlserver://sa:wrong@127.0.0.1:11433/Billing?trustServerCertificate=true"] {
        let e = reach(address).await.unwrap_err();
        assert!(!e.contains("wrong"), "{e}");
    }
}
