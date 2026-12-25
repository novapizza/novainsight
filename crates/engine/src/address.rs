//! Splits passwords out of server addresses, so the two can be stored apart.

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

use crate::redis_keys::KeyError;

/// An address that's safe to show and store, and the password that was in it.
#[derive(Debug, PartialEq)]
pub struct Address {
    pub url: String,
    pub password: Option<String>,
}

/// Which server an address is for.
pub fn is_postgres(url: &str) -> bool {
    url.starts_with("postgres://") || url.starts_with("postgresql://")
}

pub fn is_sql_server(url: &str) -> bool {
    url.starts_with("sqlserver://") || url.starts_with("mssql://")
}

/// The query parameter that can hold the password.
fn parameter(url: &str) -> &'static str {
    if is_postgres(url) || is_sql_server(url) { "password" } else { "pass" }
}

fn plain(text: &str) -> Result<String, KeyError> {
    percent_decode_str(text).decode_utf8().map(Into::into).map_err(|_| KeyError::Address)
}

pub fn split(text: &str) -> Result<Address, KeyError> {
    let text = text.trim();
    let converted = crate::sqlserver::from_connection_string(text);
    let mut url = Url::parse(converted.as_deref().unwrap_or(text)).map_err(|_| KeyError::Address)?;
    let mut password = url.password().map(plain).transpose()?;
    if password.is_some() {
        url.set_password(None).map_err(|()| KeyError::Address)?;
    }
    // It can also be a parameter, as in addresses of Unix sockets.
    let name = parameter(url.as_str());
    let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    if let Some((_, pass)) = query.iter().find(|(k, _)| k == name) {
        password.get_or_insert_with(|| pass.clone());
        let rest: Vec<_> = query.iter().filter(|(k, _)| k != name).collect();
        url.set_query(None);
        if !rest.is_empty() {
            url.query_pairs_mut().extend_pairs(rest);
        }
    }
    let url = url.to_string();
    if is_postgres(&url) {
        crate::postgres::config(&url).map_err(|_| KeyError::Address)?;
    } else if is_sql_server(&url) {
        crate::sqlserver::target(&url).map_err(|_| KeyError::Address)?;
    } else {
        redis::Client::open(crate::tls::without_root(&url)?.0).map_err(|_| KeyError::Address)?;
    }
    Ok(Address { url, password: password.filter(|p| !p.is_empty()) })
}

/// Whether both addresses send a password to the same place in the same way:
/// host, port, user, and encryption. The database may differ.
pub fn same_server(a: &str, b: &str) -> bool {
    let to = |text: &str| {
        let mut url = Url::parse(text).ok()?;
        // A Unix socket's path is the server; elsewhere it's the database.
        if url.has_host() {
            url.set_path("");
        }
        Some(url)
    };
    to(a).is_some_and(|a| Some(a) == to(b))
}

/// The address to connect with.
pub fn join(url: &str, password: Option<&str>) -> Result<String, KeyError> {
    let Some(password) = password else { return Ok(url.into()) };
    let mut url = Url::parse(url).map_err(|_| KeyError::Address)?;
    let name = parameter(url.as_str());
    if url.has_host() {
        let encoded = utf8_percent_encode(password, NON_ALPHANUMERIC).to_string();
        url.set_password(Some(&encoded)).map_err(|()| KeyError::Address)?;
    } else {
        url.query_pairs_mut().append_pair(name, password);
    }
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::IntoConnectionInfo;

    #[test]
    fn passwords_come_out_and_go_back_unchanged() {
        for (user, password) in [("", "secret"), ("ada", "p@ss%25/w:rd #?&é")] {
            let whole = join(&format!("rediss://{user}{}cache.example:6380/2", if user.is_empty() { "" } else { "@" }), Some(password)).unwrap();
            let a = split(&whole).unwrap();
            assert_eq!(a.password.as_deref(), Some(password));
            assert!(!a.url.contains("secret") && !a.url.contains("p%40"), "{}", a.url);
            let info = join(&a.url, a.password.as_deref()).unwrap().into_connection_info().unwrap();
            assert_eq!(info.redis_settings().password(), Some(password), "what Redis is sent");
            assert_eq!(info.redis_settings().db(), 2);
        }
    }

    #[test]
    fn postgres_passwords_too() {
        let a = split("postgres://ada:p%40ss@db.example/shop?sslmode=require").unwrap();
        assert_eq!((a.url.as_str(), a.password.as_deref()), ("postgres://ada@db.example/shop?sslmode=require", Some("p@ss")));
        let (c, _) = crate::postgres::config(&join(&a.url, Some("w/:%#é")).unwrap()).unwrap();
        assert_eq!(c.get_password(), Some("w/:%#é".as_bytes()));
        let a = split("postgresql://ada@db.example/shop?password=s3cret").unwrap();
        assert_eq!((a.url.as_str(), a.password.as_deref()), ("postgresql://ada@db.example/shop", Some("s3cret")));
        assert!(!same_server("postgres://ada@db.example/shop?sslmode=verify-full", "postgres://ada@db.example/shop"), "weaker encryption");
        assert!(!same_server("postgres://ada@db.example/shop", "postgres://ada@db.example/shop?host=evil.example"));
        assert!(split("postgres://ada@db.example/shop?sslmode=maybe").is_err());
    }

    #[test]
    fn sql_server_connection_strings_become_addresses() {
        let a = split("Server=tcp:db.example,1444;Initial Catalog=Billing;User Id=ada;Password='p;w=1';Encrypt=True;TrustServerCertificate=true;MultipleActiveResultSets=False").unwrap();
        assert_eq!((a.url.as_str(), a.password.as_deref()), ("sqlserver://ada@db.example:1444/Billing?encrypt=True&trustServerCertificate=true", Some("p;w=1")));
        let a = split(r"Data Source=.\SQLEXPRESS;Database=My Shop;Integrated Security=SSPI").unwrap();
        assert_eq!((a.url.as_str(), a.password), ("sqlserver://localhost/My%20Shop?instance=SQLEXPRESS", None));
        assert!(split("Server=db;Authentication=Active Directory Default").is_err(), "not something to drop in silence");
        let a = split("sqlserver://sa:x%2Fy@db.example/Billing").unwrap();
        assert_eq!((a.url.as_str(), a.password.as_deref()), ("sqlserver://sa@db.example/Billing", Some("x/y")));
        assert!(!same_server("sqlserver://sa@db.example/Billing", "sqlserver://sa@db.example/Billing?trustServerCertificate=true"));
        assert!(split("sqlserver://sa@db.example/Billing?encrypt=maybe").is_err() && split("sqlserver://sa@db.example/Billing?wat=1").is_err());
    }

    #[test]
    fn knows_when_a_password_would_go_elsewhere() {
        let old = "rediss://ada@cache.example:6380/2";
        assert!(same_server(old, "rediss://ada@cache.example:6380/5"));
        for other in ["redis://ada@cache.example:6380/2", "rediss://ada@evil.example:6380/2", "rediss://ada@cache.example:6381/2", "rediss://bob@cache.example:6380/2", "rediss://ada@cache.example:6380/2#insecure"] {
            assert!(!same_server(old, other), "{other}");
        }
    }

    #[test]
    fn an_address_without_a_password_stays_as_it_is() {
        assert_eq!(split(" redis://127.0.0.1:16379/9 ").unwrap(), Address { url: "redis://127.0.0.1:16379/9".into(), password: None });
        assert!(matches!(split("cache.example"), Err(KeyError::Address)));
        assert!(matches!(split("https://example.com"), Err(KeyError::Address)));
    }
}
