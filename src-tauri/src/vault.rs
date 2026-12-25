//! The system's own store for secrets: Credential Manager on Windows, Keychain
//! on Mac, Secret Service on Linux.

use keyring::{Entry, Error};

type Result<T> = std::result::Result<T, String>;

pub trait Vault: Send + Sync {
    /// `None` when there's no such secret. An error means the store can't tell.
    fn get(&self, name: &str) -> Result<Option<String>>;
    fn set(&self, name: &str, secret: &str) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
}

pub struct Keychain(pub &'static str);

impl Keychain {
    fn entry(&self, name: &str) -> Result<Entry> {
        if let Err(e) = Entry::store_status() {
            return Err(e.to_string());
        }
        Entry::new(self.0, name).map_err(|e| e.to_string())
    }
}

impl Vault for Keychain {
    fn get(&self, name: &str) -> Result<Option<String>> {
        match self.entry(name)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, name: &str, secret: &str) -> Result<()> {
        self.entry(name)?.set_password(secret).map_err(|e| e.to_string())
    }

    fn delete(&self, name: &str) -> Result<()> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Keeps secrets in memory. `broken` makes every call fail.
    #[derive(Default)]
    pub struct Fake {
        pub secrets: Mutex<HashMap<String, String>>,
        pub broken: bool,
    }

    impl Fake {
        fn open(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, String>>> {
            if self.broken { Err("no keychain here".into()) } else { Ok(self.secrets.lock().unwrap()) }
        }
    }

    impl Vault for std::sync::Arc<Fake> {
        fn get(&self, name: &str) -> Result<Option<String>> {
            (**self).get(name)
        }
        fn set(&self, name: &str, secret: &str) -> Result<()> {
            (**self).set(name, secret)
        }
        fn delete(&self, name: &str) -> Result<()> {
            (**self).delete(name)
        }
    }

    impl Vault for Fake {
        fn get(&self, name: &str) -> Result<Option<String>> {
            Ok(self.open()?.get(name).cloned())
        }
        fn set(&self, name: &str, secret: &str) -> Result<()> {
            self.open()?.insert(name.into(), secret.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<()> {
            self.open()?.remove(name);
            Ok(())
        }
    }

    #[test]
    #[ignore = "uses this computer's real keychain"]
    fn the_real_keychain_keeps_a_secret() {
        let k = Keychain("NovaInsight test");
        k.set("round trip", "p@ss é").unwrap();
        assert_eq!(k.get("round trip").unwrap().as_deref(), Some("p@ss é"));
        k.delete("round trip").unwrap();
        assert_eq!(k.get("round trip").unwrap(), None);
        k.delete("round trip").unwrap();
    }
}
