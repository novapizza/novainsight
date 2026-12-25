//! Encrypted connections to the local test servers. Their certificate comes from
//! an authority of its own (dev/certs.sh), so by itself this computer rejects it.
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use nova_engine::postgres::Postgres;
use nova_engine::redis_keys::Server;
use nova_engine::redis_map::scan;
use nova_engine::sql::{Event, SqlError};
use nova_engine::sqlserver::SqlServer;

const LIMIT: Duration = Duration::from_secs(20);

fn file(name: &str) -> String {
    let path = std::path::absolute(format!("{}/../../dev/tls/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    url::form_urlencoded::byte_serialize(path.to_str().unwrap().as_bytes()).collect()
}

fn refused<T>(r: Result<T, impl std::fmt::Display>) -> String {
    r.err().expect("an unknown certificate has to be refused").to_string()
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn redis() {
    let base = "rediss://127.0.0.1:16380/0";
    println!("{}", refused(Server::open(base, true).await));
    refused(scan(base, LIMIT, &AtomicBool::new(false), |_| {}).await);
    for url in [format!("{base}#insecure"), format!("{base}?sslrootcert={}", file("ca.crt")), format!("rediss://localhost:16380/0?sslrootcert={}", file("ca.crt"))] {
        let s = Server::open(&url, true).await.unwrap_or_else(|e| panic!("{url}: {e}"));
        s.find("", None, None).await.unwrap();
        scan(&url, LIMIT, &AtomicBool::new(false), |_| {}).await.unwrap();
    }
    assert!(Server::open("redis://127.0.0.1:16380/0", true).await.is_err(), "this port only takes TLS");
    let e = refused(Server::open(&format!("redis://127.0.0.1:16379/0?sslrootcert={}", file("ca.crt")), true).await);
    assert!(e.contains("rediss://"), "{e}");
    let e = refused(Server::open(&format!("{base}?sslrootcert={}", file("nope.crt")), true).await);
    assert!(e.contains("can’t be read"), "{e}");
    refused(Server::open(&format!("{base}?sslrootcert={}", file("server.key")), true).await);
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn postgres() {
    async fn encrypted(query: &str) -> Result<bool, SqlError> {
        let db = Postgres::open(&format!("postgres://nova:nova-dev@127.0.0.1:15432/shop?{query}"), false, true).await?;
        db.schema().await.expect("the second connection");
        let mut on = false;
        db.run("select ssl from pg_stat_ssl where pid = pg_backend_pid()", false, LIMIT, |e| if let Event::Rows(r) = e { on = r[0][0].as_deref() == Some("t") }).await?;
        Ok(on)
    }
    let e = encrypted("sslmode=verify-full").await.unwrap_err();
    println!("{e} {:?}", e.help);
    assert!(e.help.unwrap().contains("sslrootcert"));
    assert!(encrypted("").await.unwrap(), "on this computer without a check");
    assert!(encrypted("sslmode=require").await.unwrap());
    assert!(encrypted(&format!("sslrootcert={}", file("ca.crt"))).await.unwrap(), "naming an authority means checking");
    assert!(encrypted(&format!("sslmode=verify-full&sslrootcert={}", file("ca.crt"))).await.unwrap());
    assert!(!encrypted("sslmode=disable").await.unwrap());
    assert!(encrypted(&format!("sslmode=require&sslrootcert={}", file("ca.crt"))).await.is_err(), "not half a check in silence");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn sql_server() {
    async fn encrypted(query: &str) -> Result<String, SqlError> {
        let db = SqlServer::open(&format!("sqlserver://sa:Nova-dev-2026@localhost:11433/Billing{query}"), false, true).await?;
        let mut on = String::new();
        db.run("select encrypt_option from sys.dm_exec_connections where session_id = @@spid", false, LIMIT, |e| if let Event::Rows(r) = e { on = r[0][0].clone().unwrap() }).await?;
        Ok(on)
    }
    let e = encrypted("").await.unwrap_err();
    println!("{e} {:?}", e.help);
    assert!(e.help.unwrap().contains("serverCertificate"));
    assert_eq!(encrypted("?trustServerCertificate=true").await.unwrap(), "TRUE");
    assert_eq!(encrypted(&format!("?serverCertificate={}", file("server.crt"))).await.unwrap(), "TRUE");
    let e = encrypted(&format!("?serverCertificate={}", file("ca.crt"))).await.unwrap_err();
    println!("{e}");
    assert_eq!(encrypted("?encrypt=false").await.unwrap(), "FALSE");
}
