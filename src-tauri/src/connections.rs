//! Saved connections, encrypted in the same file as history. The passwords are
//! in the system's keychain instead, and never go back to the window.

use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use nova_engine::address::{Safety, join, safety, same_server, split};
use nova_engine::history::Store;
use nova_engine::status::{Reached, reach};
use serde::{Deserialize, Serialize};
use tauri::{State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::queries::Queries;
use crate::vault::Vault;

/// What the list is called in the store.
const NAME: &str = "connections";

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

/// Not `Debug`: it holds a password.
#[derive(Deserialize)]
pub struct Entry {
    /// None for a new connection.
    id: Option<String>,
    name: String,
    address: String,
    env: Environment,
    /// None keeps the password there is, an empty one removes it.
    password: Option<String>,
}

/// A connection from a file of the developer's own, `dev/connections.local.json`.
/// Only a build made for development reads it. The file isn't in Git and holds
/// whole addresses, passwords included, so nothing has to be typed or kept in
/// the keychain to get back to a server while working on the app.
#[derive(Clone, Debug, Deserialize)]
pub struct Own {
    name: String,
    address: String,
    /// Left out, it opens read only like any server that isn't yours to break.
    #[serde(default = "production")]
    env: Environment,
}

fn production() -> Environment {
    Environment::Production
}

/// What the window gets to know of one: no password.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Listed {
    /// What the engine opens: `own:` and the name.
    pub url: String,
    pub name: String,
    pub address: String,
    pub env: Environment,
}

/// The developer's own connections. A release build has none: it reads no
/// file, and doesn't know where one would be.
#[cfg(not(debug_assertions))]
pub fn own() -> Result<Vec<Own>> {
    Ok(Vec::new())
}

#[cfg(debug_assertions)]
pub fn own() -> Result<Vec<Own>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../dev/connections.local.json");
    match std::fs::read(path) {
        Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("dev/connections.local.json can’t be read: {e}")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("dev/connections.local.json can’t be read: {e}")),
    }
}

pub struct Book {
    store: Arc<Store>,
    in_memory: bool,
    /// From the developer's file, or why it couldn't be read.
    own: Result<Vec<Own>>,
    /// The plain file of earlier versions.
    old: PathBuf,
    vault: Box<dyn Vault>,
    /// Held while the list is read and written. True once the old file is dealt with.
    turn: Mutex<bool>,
}

fn secret(id: &str) -> String {
    format!("connection {id}")
}

impl Book {
    /// `in_memory` says the store forgets everything when the app closes.
    pub fn new(store: Arc<Store>, in_memory: bool, old: PathBuf, vault: Box<dyn Vault>) -> Self {
        Self { store, in_memory, own: Ok(Vec::new()), old, vault, turn: Mutex::default() }
    }

    pub fn with_own(mut self, own: Result<Vec<Own>>) -> Self {
        self.own = own;
        self
    }

    /// The developer's own connections, without their passwords.
    pub fn listed(&self) -> Result<Vec<Listed>> {
        let own = self.own.as_ref().map_err(Clone::clone)?;
        own.iter()
            .map(|c| {
                let address = split(&c.address).map_err(|e| format!("{} in dev/connections.local.json has an address that can’t be used: {e}", c.name))?;
                Ok(Listed { url: format!("own:{}", c.name), name: c.name.clone(), address: address.url, env: c.env })
            })
            .collect()
    }

    fn read(&self, moved: &mut bool) -> Result<Vec<Saved>> {
        let mut list: Vec<Saved> = match self.store.kept(NAME).map_err(|e| e.to_string())? {
            Some(json) => serde_json::from_slice(&json).map_err(|e| format!("Your saved connections are damaged: {e}"))?,
            None => Vec::new(),
        };
        if !*moved {
            self.move_old(&mut list)?;
            *moved = true;
        }
        Ok(list)
    }

    fn write(&self, list: &[Saved]) -> Result<()> {
        self.store.keep(NAME, &serde_json::to_vec(list).expect("plain data")).map_err(|e| format!("Your connections can’t be saved: {e}"))
    }

    /// Takes over the plain file that versions before 2026-12-26 kept, and
    /// deletes it once its connections are safely encrypted.
    fn move_old(&self, list: &mut Vec<Saved>) -> Result<()> {
        let old = self.old.display();
        match std::fs::read(&self.old) {
            Ok(text) => {
                // A damaged file is left alone, or what's in it would be lost.
                let found: Vec<Saved> = serde_json::from_slice(&text).map_err(|e| format!("{old} is damaged: {e}"))?;
                let new: Vec<Saved> = found.into_iter().filter(|f| list.iter().all(|c| c.id != f.id)).collect();
                if !new.is_empty() {
                    list.extend(new);
                    self.write(list)?;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{old} can’t be read: {e}")),
        }
        if self.in_memory {
            return Ok(());
        }
        // A crash while saving could leave the second one.
        for path in [&self.old, &self.old.with_extension("json.new")] {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(format!("Your connections are encrypted now, but the old readable file {} can’t be deleted: {e}", path.display())),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<Saved>> {
        let mut moved = self.turn.lock().unwrap();
        self.read(&mut moved)
    }

    pub fn save(&self, entry: Entry) -> Result<Saved> {
        let mut moved = self.turn.lock().unwrap();
        let mut list = self.read(&mut moved)?;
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
            // Put the keychain back to match the list.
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
        let mut moved = self.turn.lock().unwrap();
        let mut list = self.read(&mut moved)?;
        // The password goes first: a failure then leaves the connection to try again with.
        self.vault.delete(&secret(id)).map_err(|e| format!("Your system’s keychain didn’t remove the password: {e}"))?;
        list.retain(|c| c.id != id);
        self.write(&list)
    }

    /// The address to connect to, and whether it has to open read only.
    /// `target` is an address, `saved:` and the id of a saved connection, or
    /// `own:` and the name of one from the developer's file.
    pub fn resolve(&self, target: &str) -> Result<(String, bool)> {
        if let Some(name) = target.strip_prefix("own:") {
            let c = self.own.as_ref().map_err(Clone::clone)?.iter().find(|c| c.name == name).ok_or("This connection isn’t in dev/connections.local.json any more.")?;
            // Through the same door as a saved one, so both are read alike.
            let address = split(&c.address).map_err(|e| e.to_string())?;
            return Ok((join(&address.url, address.password.as_deref()).map_err(|e| e.to_string())?, c.env == Environment::Production));
        }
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

#[tauri::command]
pub async fn own_connections(book: State<'_, Book>) -> Result<Vec<Listed>> {
    book.listed()
}

/// Whether a connection's server answers now. It signs in and leaves again,
/// so the error is the one opening the connection would give.
#[tauri::command]
pub async fn connection_status(url: String, book: State<'_, Book>) -> Result<Reached> {
    let (address, _) = book.resolve(&url)?;
    reach(&address).await
}

/// None while the address isn't one yet.
#[tauri::command]
pub fn address_safety(address: String) -> Option<Safety> {
    safety(&address).ok()
}

/// Asks for a certificate file. Its full path, or None when the user doesn't pick one.
#[tauri::command]
pub async fn pick_certificate(window: WebviewWindow) -> Result<Option<String>> {
    let ask = window.dialog().file().set_parent(&window).set_title("Choose a certificate").add_filter("Certificate", &["pem", "crt", "cer"]);
    let picked = tauri::async_runtime::spawn_blocking(move || ask.blocking_pick_file()).await.map_err(|e| e.to_string())?;
    picked.map(|p| p.into_path().map(|p| p.display().to_string()).map_err(|e| e.to_string())).transpose()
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
    use std::path::Path;

    use crate::vault::tests::Fake;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nova-book-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn on_disk(dir: &Path, vault: impl Vault + 'static) -> Book {
        Book::new(Arc::new(Store::open(&dir.join("history.db"), &[7; 32]).unwrap()), false, dir.join("connections.json"), Box::new(vault))
    }

    /// Whether any file there holds this text.
    fn readable(dir: &Path, text: &str) -> bool {
        std::fs::read_dir(dir).unwrap().any(|f| std::fs::read(f.unwrap().path()).unwrap().windows(text.len()).any(|w| w == text.as_bytes()))
    }

    fn entry(id: Option<&str>, address: &str, password: Option<&str>) -> Entry {
        Entry { id: id.map(Into::into), name: String::new(), address: address.into(), env: Environment::Production, password: password.map(Into::into) }
    }

    #[test]
    fn the_developers_own_file_never_shows_a_password() {
        let dir = dir("own");
        let own: Vec<Own> = serde_json::from_str(r#"[{"name": "dev cache", "address": "rediss://ada:s3cret@cache.example:6380/2", "env": "Staging"}, {"name": "dev orders", "address": "Server=db.example;Database=Billing;User Id=sa;Password=s3cret"}]"#).unwrap();
        let b = on_disk(&dir, Fake::default()).with_own(Ok(own));
        let listed = b.listed().unwrap();
        assert_eq!(listed[0], Listed { url: "own:dev cache".into(), name: "dev cache".into(), address: "rediss://ada@cache.example:6380/2".into(), env: Environment::Staging });
        assert!(!format!("{listed:?}").contains("s3cret"));
        assert_eq!(b.resolve("own:dev cache").unwrap(), ("rediss://ada:s3cret@cache.example:6380/2".into(), false));
        // Without an environment it's taken for production, which opens read only.
        let (address, read_only) = b.resolve("own:dev orders").unwrap();
        assert!(address.starts_with("sqlserver://") && address.contains("s3cret") && read_only, "{address}");
        assert_eq!(listed[1].env, Environment::Production);
        assert!(b.resolve("own:gone").unwrap_err().contains("any more"));
        assert!(!readable(&dir, "s3cret"), "nothing of it is written anywhere");

        let broken = on_disk(&dir, Fake::default()).with_own(Err("dev/connections.local.json can’t be read: no".into()));
        assert!(broken.listed().unwrap_err().contains("can’t be read") && broken.resolve("own:dev cache").is_err());
        assert!(on_disk(&dir, Fake::default()).listed().unwrap().is_empty());
    }

    #[test]
    fn nothing_readable_is_saved() {
        let dir = dir("passwords");
        let b = on_disk(&dir, Fake::default());
        let c = b.save(entry(None, "redis://ada:s3cret@cache.example:6379/2", Some(""))).unwrap();
        assert_eq!((c.name.as_str(), c.address.as_str(), c.has_password), ("cache.example:6379/2", "redis://ada@cache.example:6379/2", true));
        for text in ["s3cret", "cache.example", "ada"] {
            assert!(!readable(&dir, text), "{text}");
        }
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
        drop(b);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_password_gone_from_the_keychain_is_asked_for() {
        let vault = std::sync::Arc::new(Fake::default());
        let dir = dir("gone");
        let b = on_disk(&dir, vault.clone());
        let c = b.save(entry(None, "redis://:pw@h:1/0", None)).unwrap();
        vault.secrets.lock().unwrap().clear();
        assert!(b.resolve(&format!("saved:{}", c.id)).unwrap_err().contains("Edit the connection"));
        drop(b);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_lost_when_something_breaks() {
        let dir = dir("broken");
        let b = on_disk(&dir, Fake { broken: true, ..Fake::default() });
        assert!(b.save(entry(None, "redis://:pw@h:1/0", None)).unwrap_err().contains("nothing was saved"));
        assert!(b.list().unwrap().is_empty());
        b.save(entry(None, "redis://h:1/0", None)).expect("no password, no keychain needed");
        drop(b);

        let old = dir.join("connections.json");
        std::fs::write(&old, "{half").unwrap();
        let b = on_disk(&dir, Fake::default());
        assert!(b.save(entry(None, "redis://h:1/0", None)).unwrap_err().contains("damaged"));
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "{half");
        drop(b);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_plain_file_of_earlier_versions_is_encrypted() {
        let dir = dir("old");
        let old = dir.join("connections.json");
        let plain = |id: &str, host: &str| format!(r#"[{{"id":"{id}","name":"Shop","address":"redis://ada@{host}:1/0","env":"Production","hasPassword":true}}]"#);
        std::fs::write(&old, plain("1", "first.example")).unwrap();
        std::fs::write(dir.join("connections.json.new"), plain("1", "half.example")).unwrap();
        let vault = Arc::new(Fake::default());
        vault.set(&secret("1"), "pw").unwrap();

        // Without a keychain nothing can be encrypted for good, so the file stays.
        let b = Book::new(Arc::new(Store::in_memory().unwrap()), true, old.clone(), Box::new(vault.clone()));
        assert_eq!(b.list().unwrap().len(), 1);
        b.delete("1").unwrap();
        assert!(b.list().unwrap().is_empty() && old.exists());
        vault.set(&secret("1"), "pw").unwrap();

        let b = on_disk(&dir, vault.clone());
        assert_eq!(b.resolve("saved:1").unwrap(), ("redis://ada:pw@first.example:1/0".into(), true));
        assert!(!old.exists() && !readable(&dir, "first.example") && !readable(&dir, "half.example"));
        drop(b);

        // An earlier version ran again: what it added comes along, what it changed doesn't.
        let more = plain("1", "changed.example").replace("}]", "},") + &plain("2", "second.example")[1..];
        std::fs::write(&old, more).unwrap();
        let b = on_disk(&dir, vault);
        let addresses: Vec<_> = b.list().unwrap().into_iter().map(|c| c.address).collect();
        assert_eq!(addresses, ["redis://ada@first.example:1/0", "redis://ada@second.example:1/0"]);
        assert!(!old.exists());
        drop(b);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
