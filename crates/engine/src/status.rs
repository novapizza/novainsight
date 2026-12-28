//! Whether a connection can be used right now: connects, signs in, asks the
//! server what it is, and leaves again. Nothing of the user's is read.

use std::time::{Duration, Instant};

use redis::aio::MultiplexedConnection;
use redis::{AsyncConnectionConfig, cmd};
use serde::Serialize;

use crate::address::{is_postgres, is_sql_server};
use crate::redis_map::{CONNECT_TIMEOUT, REPLY_TIMEOUT};
use crate::sql::SqlError;

/// Nobody waits longer for a status. The drivers' own limits are for opening a
/// connection to work with, and go up to 24 seconds.
const LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reached {
    /// The server and its version, as the user would name them: `PostgreSQL 17.2`.
    /// Only the name when the server keeps its version to itself.
    pub server: String,
    /// How long connecting, signing in and one answer took.
    pub ms: u64,
}

/// `address` is a whole one, password included. The error says why the
/// connection can't be used, in words for the user.
pub async fn reach(address: &str) -> Result<Reached, String> {
    let started = Instant::now();
    let asked = async {
        if is_postgres(address) {
            crate::postgres::version(address).await.map(|v| named("PostgreSQL", &v)).map_err(text)
        } else if is_sql_server(address) {
            crate::sqlserver::version(address).await.map(|v| named("SQL Server", &v)).map_err(text)
        } else {
            redis(address).await
        }
    };
    let server = tokio::time::timeout(LIMIT, asked).await.map_err(|_| "The server didn’t answer in time.")??;
    Ok(Reached { server, ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX) })
}

fn named(product: &str, version: &str) -> String {
    format!("{product} {version}").trim_end().into()
}

fn text(e: SqlError) -> String {
    e.help.map_or(e.message.clone(), |h| format!("{} {h}", e.message))
}

async fn redis(address: &str) -> Result<String, String> {
    let client = crate::tls::redis(address).map_err(|e| e.to_string())?;
    let config = AsyncConnectionConfig::new().set_connection_timeout(Some(CONNECT_TIMEOUT)).set_response_timeout(Some(REPLY_TIMEOUT));
    let failed = |e: redis::RedisError| format!("Couldn’t reach Redis. {e}");
    // Signs in and picks the database, so a wrong password fails here.
    let mut con: MultiplexedConnection = client.get_multiplexed_async_connection_with_config(&config).await.map_err(failed)?;
    match cmd("INFO").arg("server").query_async::<String>(&mut con).await {
        Ok(info) => {
            let found = crate::product::detect(&info);
            Ok(named(&format!("{:?}", found.product), &found.version))
        }
        Err(e) if e.is_io_error() || e.is_timeout() || e.is_connection_dropped() => Err(failed(e)),
        // It answered, to say this user may not ask: Redis and Valkey look alike then.
        Err(_) => Ok("Redis".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn says_why_a_server_cant_be_reached() {
        // Nothing listens on port 1.
        for address in ["redis://127.0.0.1:1/0", "postgres://nova@127.0.0.1:1/shop", "sqlserver://sa:pw@127.0.0.1:1/Billing"] {
            let e = reach(address).await.unwrap_err();
            assert!(!e.is_empty() && !e.contains("pw"), "{address}: {e}");
        }
        assert!(reach("nonsense").await.unwrap_err().contains("address"));
        assert!(reach("postgres://127.0.0.1:1/shop?sslmode=nope").await.unwrap_err().contains("sslmode"));
    }

    #[test]
    fn names_a_server_with_or_without_its_version() {
        assert_eq!((named("PostgreSQL", "17.2"), named("Redis", "")), ("PostgreSQL 17.2".into(), "Redis".into()));
    }
}
