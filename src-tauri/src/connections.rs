//! Saved connections. The file holds everything but the passwords, which are in
//! the system's keychain and never go back to the window.

use std::path::PathBuf;
use std::sync::Mutex;

use nova_engine::address::{Safety, join, safety, same_server, split};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::queries::Queries;
use crate::vault::Vault;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Environment {
    Local,
    Staging,
    Production,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub id: String,
    pub name: String,
    pub address: String,
    pub env: Environment,
    pub has_password: bool,
}

#[derive(Debug, Deserialize)]
pub struct Entry {
    /// None for a new connection.
    id: Option<String>,
    name: String,
    address: String,
    env: Environment,
    /// None keeps the password there is, an empty one removes it.
    password: Option<String>,
}

pub struct Book {
    path: PathBuf,
    vault: Box<dyn Vault>,
    /// Held while the file is read and written.
    turn: Mutex<()>,
}

fn secret(id: &str) -> String {
    format!("connection {id}")
}

impl Book {
    pub fn new(path: PathBuf, vault: Box<dyn Vault>) -> Self {
        Self { path, vault, turn: Mutex::default() }
    }

    fn read(&self) -> Result<Vec<Saved>> {
        match std::fs::read(&self.path) {
            // A damaged file is left alone, or saving would wipe what's in it.
            Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("{} is damaged: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("{} can’t be read: {e}", self.path.display())),
        }
    }

    fn write(&self, list: &[Saved]) -> Result<()> {
        // Swapped in whole, so a crash can't leave half a file.
        let new = self.path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(list).expect("plain data"))
            .and_then(|()| std::fs::rename(&new, &self.path))
            .map_err(|e| format!("{} can’t be written: {e}", self.path.display()))
    }

    pub fn list(&self) -> Result<Vec<Saved>> {
        let _turn = self.turn.lock().unwrap();
        self.read()
    }

    pub fn save(&self, entry: Entry) -> Result<Saved> {
        let _turn = self.turn.lock().unwrap();
        let mut list = self.read()?;
        let address = split(&entry.address).map_err(|e| e.to_string())?;
        // One typed in its own field wins over one inside the address.
        let password = entry.password.filter(|p| !p.is_empty() || address.password.is_none()).or(address.password);
        let at = match &entry.id {
            Some(id) => Some(list.iter().position(|c| c.id == *id).ok_or("This connection was deleted.")?),
            None => None,
        };
        let had = at.is_some_and(|i| list[i].has_password);
        // The saved password belongs to the server it was saved for.
        if had && password.is_none() && at.is_some_and(|i| !same_server(&list[i].address, &address.url)) {
            return Err("This address goes to another server, or signs in differently. Enter the password again, or remove it.".into());
        }
        let id = entry.id.unwrap_or_else(new_id);
        let name = entry.name.trim().to_owned();
        let saved = Saved {
            name: if name.is_empty() { address.url.split_once("://").map_or(address.url.clone(), |(_, rest)| rest.rsplit('@').next().unwrap_or(rest).to_owned()) } else { name },
            has_password: password.as_ref().map_or(had, |p| !p.is_empty()),
            address: address.url,
            env: entry.env,
            id,
        };
        let keychain = |e: String| format!("Your system’s keychain didn’t take the password, so nothing was saved: {e}");
        let before = if password.is_some() && had { self.vault.get(&secret(&saved.id)).map_err(keychain)? } else { None };
        match password.as_deref() {
            None => {}
            Some("") => self.vault.delete(&secret(&saved.id)).map_err(keychain)?,
            Some(p) => self.vault.set(&secret(&saved.id), p).map_err(keychain)?,
        }
        match at {
            Some(i) => list[i] = saved.clone(),
            None => list.push(saved.clone()),
        }
        if let Err(e) = self.write(&list) {
            // Put the keychain back to match the file.
            if password.is_some() {
                let _ = match before {
                    Some(p) => self.vault.set(&secret(&saved.id), &p),
                    None => self.vault.delete(&secret(&saved.id)),
                };
            }
            return Err(e);
        }
        Ok(saved)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let _turn = self.turn.lock().unwrap();
        let mut list = self.read()?;
        // The password goes first: a failure then leaves the connection to try again with.
        self.vault.delete(&secret(id)).map_err(|e| format!("Your system’s keychain didn’t remove the password: {e}"))?;
        list.retain(|c| c.id != id);
        self.write(&list)
    }

    /// The address to connect to, and whether it has to open read only.
    /// `target` is an address, or `saved:` and the id of a saved connection.
    pub fn resolve(&self, target: &str) -> Result<(String, bool)> {
        let Some(id) = target.strip_prefix("saved:") else { return Ok((target.into(), false)) };
        let c = self.list()?.into_iter().find(|c| c.id == id).ok_or("This connection was deleted.")?;
        let password = if c.has_password {
            let p = self.vault.get(&secret(id)).map_err(|e| format!("Your system’s keychain didn’t give the password: {e}"))?;
            Some(p.ok_or("The password isn’t in your system’s keychain any more. Edit the connection to enter it again.")?)
        } else {
            None
        };
        Ok((join(&c.address, password.as_deref()).map_err(|e| e.to_string())?, c.env == Environment::Production))
    }
}

fn new_id() -> String {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).expect("the system has randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tauri::command]
pub async fn connections(book: State<'_, Book>) -> Result<Vec<Saved>> {
    book.list()
}

/// None while the address isn't one yet.
#[tauri::command]
pub fn address_safety(address: String) -> Option<Safety> {
    safety(&address).ok()
}

#[tauri::command]
pub async fn save_connection(entry: Entry, book: State<'_, Book>) -> Result<Saved> {
    book.save(entry)
}

#[tauri::command]
pub async fn delete_connection(id: String, book: State<'_, Book>, queries: State<'_, Queries>) -> Result<()> {
    book.delete(&id)?;
    // Deleting again tries this again.
    queries.0.forget(&format!("saved:{id}")).map_err(|e| format!("The connection is deleted, but its saved queries aren’t: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::Fake;

    fn book(name: &str, vault: impl Vault + 'static) -> Book {
        let path = std::env::temp_dir().join(format!("nova-book-{name}-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Book::new(path, Box::new(vault))
    }

    fn entry(id: Option<&str>, address: &str, password: Option<&str>) -> Entry {
        Entry { id: id.map(Into::into), name: String::new(), address: address.into(), env: Environment::Production, password: password.map(Into::into) }
    }

    #[test]
    fn passwords_stay_out_of_the_file() {
        let b = book("passwords", Fake::default());
        let c = b.save(entry(None, "redis://ada:s3cret@cache.example:6379/2", Some(""))).unwrap();
        assert_eq!((c.name.as_str(), c.address.as_str(), c.has_password), ("cache.example:6379/2", "redis://ada@cache.example:6379/2", true));
        assert!(!std::fs::read_to_string(&b.path).unwrap().contains("s3cret"));
        let target = format!("saved:{}", c.id);
        assert_eq!(b.resolve(&target).unwrap(), ("redis://ada:s3cret@cache.example:6379/2".into(), true));
        // Editing keeps the password, replaces it, then removes it.
        assert!(b.save(entry(Some(&c.id), &c.address, None)).unwrap().has_password);
        assert!(b.save(entry(Some(&c.id), "redis://ada@cache.example:6379/7", None)).unwrap().has_password, "another database");
        assert!(b.save(entry(Some(&c.id), "redis://ada@evil.example:6379/2", None)).unwrap_err().contains("password again"));
        b.save(entry(Some(&c.id), &c.address, Some("new"))).unwrap();
        assert!(b.resolve(&target).unwrap().0.contains(":new@"));
        assert!(!b.save(entry(Some(&c.id), &c.address, Some(""))).unwrap().has_password);
        assert_eq!(b.list().unwrap().len(), 1);
        b.delete(&c.id).unwrap();
        assert!(b.list().unwrap().is_empty() && b.resolve(&target).is_err());
        std::fs::remove_file(&b.path).unwrap();
    }

    #[test]
    fn a_password_gone_from_the_keychain_is_asked_for() {
        let vault = std::sync::Arc::new(Fake::default());
        let b = book("gone", vault.clone());
        let c = b.save(entry(None, "redis://:pw@h:1/0", None)).unwrap();
        vault.secrets.lock().unwrap().clear();
        assert!(b.resolve(&format!("saved:{}", c.id)).unwrap_err().contains("Edit the connection"));
        std::fs::remove_file(&b.path).unwrap();
    }

    #[test]
    fn nothing_is_lost_when_something_breaks() {
        let b = book("broken", Fake { broken: true, ..Fake::default() });
        assert!(b.save(entry(None, "redis://:pw@h:1/0", None)).unwrap_err().contains("nothing was saved"));
        assert!(b.list().unwrap().is_empty());
        b.save(entry(None, "redis://h:1/0", None)).expect("no password, no keychain needed");
        std::fs::write(&b.path, "{half").unwrap();
        assert!(b.save(entry(None, "redis://h:1/0", None)).unwrap_err().contains("damaged"));
        assert_eq!(std::fs::read_to_string(&b.path).unwrap(), "{half");
        std::fs::remove_file(&b.path).unwrap();
    }
}
