//! Which server answers: Redis, or Valkey, the open-source fork of it.
//!
//! Valkey speaks the same protocol and reports `redis_version` too, frozen at
//! the Redis it forked from (7.2.4), so old clients keep working. Its own name
//! and version are in `server_name` and `valkey_version`. ElastiCache and
//! MemoryDB run either one behind the same kind of address.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum Product {
    Redis,
    Valkey,
}

/// The server and its own version, as the user would name them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Found {
    pub product: Product,
    pub version: String,
}

/// One field of an INFO reply.
pub(crate) fn field<'a>(info: &'a str, name: &str) -> &'a str {
    info.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':')).unwrap_or("").trim()
}

/// Tells Redis and Valkey apart from an INFO reply.
pub fn detect(info: &str) -> Found {
    let valkey = field(info, "valkey_version");
    if !valkey.is_empty() || field(info, "server_name").eq_ignore_ascii_case("valkey") {
        let version = if valkey.is_empty() { field(info, "redis_version") } else { valkey };
        return Found { product: Product::Valkey, version: version.into() };
    }
    Found { product: Product::Redis, version: field(info, "redis_version").into() }
}

/// The Redis release a server can do what of: Valkey's `redis_version`, or
/// Redis's own. Every Valkey can do what Redis 7.2 can.
pub(crate) fn redis_major(info: &str) -> u32 {
    field(info, "redis_version").split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(info: &str) -> (Product, String) {
        let f = detect(info);
        (f.product, f.version)
    }

    #[test]
    fn tells_redis_and_valkey_apart() {
        assert_eq!(found("# Server\r\nredis_version:8.2.1\r\nredis_mode:standalone\r\n"), (Product::Redis, "8.2.1".into()));
        assert_eq!(found("# Server\r\nredis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:8.1.1\r\n"), (Product::Valkey, "8.1.1".into()));
        // Some builds give only one of the two.
        assert_eq!(found("redis_version:7.2.5\r\nserver_name:valkey\r\n"), (Product::Valkey, "7.2.5".into()));
        assert_eq!(found("redis_version:7.2.4\r\nvalkey_version:9.0.0\r\n"), (Product::Valkey, "9.0.0".into()));
        assert_eq!(found(""), (Product::Redis, String::new()));
    }

    #[test]
    fn valkey_counts_as_the_redis_it_forked_from() {
        assert_eq!(redis_major("redis_version:7.2.4\r\nvalkey_version:8.1.1\r\n"), 7);
        assert_eq!(redis_major("redis_version:6.2.14\r\n"), 6);
        assert_eq!(redis_major("nothing"), 0);
    }
}
