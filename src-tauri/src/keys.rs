//! The commands behind the Keys screen. The rules (read only, conflicts,
//! history before every write) live in the engine; this only passes calls on.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nova_engine::history::{Store, Version};
use nova_engine::redis_keys::{Change, Filter, Found, KeyView, Server};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::connections::Book;
use crate::past::Kept;

type Result<T> = std::result::Result<T, String>;
type Watches = Arc<Mutex<HashMap<(String, String), Arc<AtomicBool>>>>;

pub struct Keys {
    pub store: Arc<Store>,
    kept: Kept,
    /// Open connections by the number the window knows them by.
    servers: Mutex<(u32, HashMap<u32, Arc<Server>>)>,
    /// Stop flags of the keys being watched, by server name and key.
    watches: Watches,
}

impl Keys {
    pub fn new(store: Arc<Store>, kept: Kept) -> Self {
        Self { store, kept, servers: Mutex::default(), watches: Arc::default() }
    }

    pub fn server(&self, id: u32) -> Result<Arc<Server>> {
        self.servers.lock().unwrap().1.get(&id).cloned().ok_or_else(|| "This connection is closed. Open it again.".into())
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize)]
pub struct Connected {
    pub id: u32,
    pub name: String,
}

#[tauri::command]
pub async fn connect(url: String, read_only: bool, keys: State<'_, Keys>, book: State<'_, Book>) -> Result<Connected> {
    let (url, locked) = book.resolve(&url)?;
    let server = Server::open(&url, read_only || locked).await.map_err(text)?;
    let name = server.name.clone();
    let mut servers = keys.servers.lock().unwrap();
    servers.0 += 1;
    let id = servers.0;
    servers.1.insert(id, Arc::new(server));
    Ok(Connected { id, name })
}

#[tauri::command]
pub fn disconnect(id: u32, keys: State<'_, Keys>) {
    keys.servers.lock().unwrap().1.remove(&id);
}

#[tauri::command]
pub fn set_read_only(id: u32, on: bool, keys: State<'_, Keys>) -> Result<()> {
    keys.server(id)?.set_read_only(on);
    Ok(())
}

#[tauri::command]
pub async fn find_keys(id: u32, text: String, from: Option<String>, filter: Option<Filter>, keys: State<'_, Keys>) -> Result<Found> {
    keys.server(id)?.find(&text, from.as_deref(), filter).await.map_err(self::text)
}

#[tauri::command]
pub async fn read_key(id: u32, key: String, keys: State<'_, Keys>) -> Result<Option<KeyView>> {
    keys.server(id)?.read(&key).await.map_err(text)
}

#[tauri::command]
pub async fn edit_key(id: u32, key: String, changes: Vec<Change>, keys: State<'_, Keys>) -> Result<Option<KeyView>> {
    keys.server(id)?.edit(&keys.store, &key, &changes).await.map_err(text)
}

#[tauri::command]
pub async fn delete_key(id: u32, key: String, keys: State<'_, Keys>) -> Result<()> {
    keys.server(id)?.delete(&keys.store, &key).await.map_err(text)
}

#[tauri::command]
pub async fn set_expiry(id: u32, key: String, seconds: Option<i64>, keys: State<'_, Keys>) -> Result<Option<KeyView>> {
    keys.server(id)?.set_expiry(&key, seconds).await.map_err(text)
}

#[derive(Serialize)]
pub struct History {
    versions: Vec<Version>,
    watching: bool,
}

#[tauri::command]
pub async fn history(id: u32, key: String, keys: State<'_, Keys>) -> Result<History> {
    let server = keys.server(id)?;
    let versions = keys.store.versions(&server.name, &key).map_err(text)?;
    let watching = keys.watches.lock().unwrap().contains_key(&(server.name.clone(), key));
    Ok(History { versions, watching })
}

/// The value a version holds, none when the key didn't exist then.
#[tauri::command]
pub async fn version(id: u32, key: String, version: i64, keys: State<'_, Keys>) -> Result<Option<KeyView>> {
    let server = keys.server(id)?;
    Ok(keys.store.moment(&server.name, &key, version).map_err(text)?.and_then(|m| m.view))
}

#[tauri::command]
pub async fn restore(id: u32, key: String, version: i64, keys: State<'_, Keys>) -> Result<Option<KeyView>> {
    keys.server(id)?.restore(&keys.store, &key, version).await.map_err(text)
}

#[tauri::command]
pub fn history_kept(keys: State<'_, Keys>) -> Kept {
    keys.kept.clone()
}

#[tauri::command]
pub async fn clear_history(id: u32, key: String, keys: State<'_, Keys>) -> Result<()> {
    let server = keys.server(id)?;
    keys.store.clear(&server.name, &key).map_err(text)
}

#[derive(Clone, Serialize)]
struct KeyChanged {
    server: String,
    key: String,
}

/// Starts or stops recording a key. It goes on while the app is open, whatever
/// the window shows, and says `key-changed` whenever there's news.
#[tauri::command]
pub async fn watch(id: u32, key: String, on: bool, app: AppHandle, keys: State<'_, Keys>) -> Result<()> {
    let server = keys.server(id)?;
    let name = (server.name.clone(), key.clone());
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut watches = keys.watches.lock().unwrap();
        if !on {
            if let Some(old) = watches.remove(&name) {
                old.store(true, Ordering::Relaxed);
            }
            return Ok(());
        }
        if watches.contains_key(&name) {
            return Ok(());
        }
        watches.insert(name.clone(), stop.clone());
    }
    let (store, watches) = (keys.store.clone(), keys.watches.clone());
    tauri::async_runtime::spawn(async move {
        let changed = || drop(app.emit("key-changed", KeyChanged { server: name.0.clone(), key: name.1.clone() }));
        let _ = server.watch(&store, &key, &stop, changed).await;
        // It ended by itself (the first look failed, or the history can't be written).
        if !stop.load(Ordering::Relaxed) {
            watches.lock().unwrap().remove(&name);
            changed();
        }
    });
    Ok(())
}
