//! Splits passwords out of Redis addresses, so the two can be stored apart.

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

use crate::redis_keys::KeyError;

/// An address that's safe to show and store, and the password that was in it.
#[derive(Debug, PartialEq)]
pub struct Address {
    pub url: String,
    pub password: Option<String>,
}

fn plain(text: &str) -> Result<String, KeyError> {
    percent_decode_str(text).decode_utf8().map(Into::into).map_err(|_| KeyError::Address)
}

pub fn split(text: &str) -> Result<Address, KeyError> {
    let mut url = Url::parse(text.trim()).map_err(|_| KeyError::Address)?;
    let mut password = url.password().map(plain).transpose()?;
    if password.is_some() {
        url.set_password(None).map_err(|()| KeyError::Address)?;
    }
    // Addresses of Unix sockets carry it as `?pass=`.
    let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    if let Some((_, pass)) = query.iter().find(|(k, _)| k == "pass") {
        password.get_or_insert_with(|| pass.clone());
        url.query_pairs_mut().clear().extend_pairs(query.iter().filter(|(k, _)| k != "pass"));
    }
    let url = url.to_string();
    redis::Client::open(url.as_str()).map_err(|_| KeyError::Address)?;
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
    if url.has_host() {
        let encoded = utf8_percent_encode(password, NON_ALPHANUMERIC).to_string();
        url.set_password(Some(&encoded)).map_err(|()| KeyError::Address)?;
    } else {
        url.query_pairs_mut().append_pair("pass", password);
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
