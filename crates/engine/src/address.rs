//! Splits passwords out of server addresses, so the two can be stored apart.

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use redis::{ConnectionAddr, IntoConnectionInfo};
use serde::Serialize;
use url::Url;

use crate::redis_keys::KeyError;

/// An address that's safe to show and store, and the password that was in it.
#[derive(PartialEq)]
pub struct Address {
    pub url: String,
    pub password: Option<String>,
}

/// Without the password, so it can't end up in a log.
impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Address").field("url", &self.url).field("password", &hidden(&self.password)).finish()
    }
}

/// What `Debug` shows for a password: only whether there is one.
pub(crate) fn hidden(password: &Option<String>) -> Option<&'static str> {
    password.as_ref().map(|_| "<hidden>")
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
    // Redis calls it `pass`, but `password` is easily typed instead.
    let name = parameter(url.as_str());
    let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let named = |name: &str| query.iter().find(|(k, _)| k == name);
    if let Some((_, pass)) = named(name).or_else(|| named("password")) {
        password.get_or_insert_with(|| pass.clone());
        let rest: Vec<_> = query.iter().filter(|(k, _)| k != name && k != "password").collect();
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

/// The same server, signed in to another database.
pub fn in_database(url: &str, database: &str) -> Result<String, KeyError> {
    if !is_postgres(url) && !is_sql_server(url) {
        return Err(KeyError::Address);
    }
    let mut to = Url::parse(url).map_err(|_| KeyError::Address)?;
    let path = format!("/{}", utf8_percent_encode(database, NON_ALPHANUMERIC));
    to.set_path(&path);
    // A name like `..` means something else in a path. Better no database than another one.
    if to.path() != path {
        return Err(KeyError::Address);
    }
    // As a parameter it would win over the path. The others stay as they were written.
    if is_postgres(url) && to.query_pairs().any(|(k, _)| k == "dbname") {
        let rest: Vec<&str> = to.query().unwrap_or_default().split('&').filter(|p| url::form_urlencoded::parse(p.as_bytes()).all(|(k, _)| k != "dbname")).collect();
        let rest = rest.join("&");
        to.set_query((!rest.is_empty()).then_some(&rest));
    }
    Ok(to.into())
}

/// How far the way to a server can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Way {
    /// Not encrypted.
    Open,
    /// Encrypted if the server offers it.
    Maybe,
    /// Encrypted, without checking who the server is.
    Unchecked,
    Checked,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Safety {
    /// Every host in the address is this computer.
    pub local: bool,
    pub way: Way,
}

/// Judges an address by what connecting to it would do.
pub fn safety(text: &str) -> Result<Safety, KeyError> {
    let url = split(text)?.url;
    let (local, way) = if is_postgres(&url) {
        crate::postgres::safety(&url).map_err(|_| KeyError::Address)?
    } else if is_sql_server(&url) {
        crate::sqlserver::target(&url).map_err(|_| KeyError::Address)?.safety()
    } else {
        let info = crate::tls::without_root(&url)?.0.into_connection_info().map_err(|_| KeyError::Address)?;
        match info.addr() {
            ConnectionAddr::Tcp(host, _) => (is_local(host), Way::Open),
            ConnectionAddr::TcpTls { host, insecure, .. } => (is_local(host), if *insecure { Way::Unchecked } else { Way::Checked }),
            ConnectionAddr::Unix(_) => (true, Way::Open),
            _ => (false, Way::Open),
        }
    };
    Ok(Safety { local, way })
}

pub(crate) fn is_local(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judges_addresses_by_what_connecting_does() {
        for (text, local, way) in [
            ("redis://localhost:6379", true, Way::Open),
            ("redis://[::1]/0", true, Way::Open),
            ("redis://10.0.0.5", false, Way::Open),
            ("rediss://cache.example", false, Way::Checked),
            ("rediss://cache.example#insecure", false, Way::Unchecked),
            ("postgres://db.example/shop", false, Way::Checked),
            ("postgres://localhost/shop", true, Way::Maybe),
            ("postgres://db.example/shop?sslmode=prefer", false, Way::Maybe),
            ("postgres://db.example/shop?sslmode=require", false, Way::Unchecked),
            ("postgres://db.example/shop?sslmode=disable", false, Way::Open),
            ("postgres://db.example/shop?ssl%6Dode=disable", false, Way::Open),
            ("postgres://localhost/shop?host=db.example", false, Way::Checked),
            ("postgres://localhost/shop?hostaddr=10.0.0.5", false, Way::Checked),
            ("sqlserver://db.example", false, Way::Checked),
            ("sqlserver://db.example?encrypt=true&encrypt=false", false, Way::Open),
            ("sqlserver://db.example?trustServerCertificate=true", false, Way::Unchecked),
            ("Server=db.example;User Id=ada;Encrypt='no'", false, Way::Open),
            ("Server=localhost;Server=db.example;User Id=ada;Trust Server Certificate=True", false, Way::Unchecked),
            (r"Server=.\SQLEXPRESS;Database=x;User Id=ada", true, Way::Checked),
        ] {
            assert_eq!(safety(text).ok(), Some(Safety { local, way }), "{text}");
        }
        assert!(safety("half").is_err());
    }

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
    fn redis_passwords_come_out_of_either_parameter() {
        for (text, url, password) in [
            ("redis://h:1/0?password=s3cret", "redis://h:1/0", "s3cret"),
            ("redis://h:1/0?pass=s3cret", "redis://h:1/0", "s3cret"),
            ("redis://h:1/0?password=other&protocol=3&pass=s3cret", "redis://h:1/0?protocol=3", "s3cret"),
            ("redis://:s3cret@h:1/0?password=other", "redis://h:1/0", "s3cret"),
        ] {
            let a = split(text).unwrap();
            assert_eq!((a.url.as_str(), a.password.as_deref()), (url, Some(password)), "{text}");
        }
    }

    #[test]
    fn debug_output_hides_the_password() {
        let shown = format!("{:?}", split("redis://ada:s3cret@h:1/0").unwrap());
        assert!(!shown.contains("s3cret") && shown.contains("<hidden>"), "{shown}");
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
    fn goes_to_another_database_on_the_same_server() {
        let names = ["postgres", "My Shop", "a/b", "/a/", "a?b=c", "a#b", "100%", "%2F", "a+b&c", "a.b", "a\\b", "đơn hàng", "\"x\";"];
        for name in names {
            for url in ["postgres://ada:p%40ss@db.example:5433/shop?sslmode=require&application_name=x", "postgres://ada:p%40ss@db.example:5433?dbname=shop&sslmode=require&application_name=x", "postgresql:///shop?host=db.example&port=5433&user=ada&password=p%40ss&application_name=x"] {
                let (c, _) = crate::postgres::config(&in_database(url, name).unwrap()).unwrap();
                assert_eq!((c.get_dbname(), c.get_user(), c.get_password(), c.get_ports(), c.get_application_name()), (Some(name), Some("ada"), Some(b"p@ss".as_slice()), [5433].as_slice(), Some("x")), "{url}");
            }
            for path in ["", "/", "/Billing"] {
                let url = |path: &str| format!("sqlserver://sa:x%2Fy@db.example:1444{path}?trustServerCertificate=true");
                let to = in_database(&url(path), name).unwrap();
                assert!(format!("{:?}", crate::sqlserver::target(&to).unwrap()).contains(&format!("database: {name:?},")), "{to}");
                assert!(same_server(&to, &url("/x")), "{to}");
            }
        }
        assert_eq!(in_database("postgres://ada@h/shop?dbname=a&sslmode=require&d%62name=b", "x").unwrap(), "postgres://ada@h/x?sslmode=require");
        assert_eq!(in_database("postgres://ada@h/shop?dbname=a", "x").unwrap(), "postgres://ada@h/x");
        for (url, name) in [("redis://h:1/0", "1"), ("https://example.com", "x"), ("half", "x"), ("postgres://ada@h/shop", "..")] {
            assert!(matches!(in_database(url, name), Err(KeyError::Address)), "{url} {name}");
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
