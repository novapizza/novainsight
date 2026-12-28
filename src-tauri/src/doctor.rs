//! The commands behind the Doctor screen.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nova_engine::doctor::{Checkup, Fix, Progress};
use nova_engine::sql_doctor::SqlCheckup;
use tauri::State;
use tauri::ipc::Channel;

use crate::connections::Book;
use crate::keys::Keys;

type Result<T> = std::result::Result<T, String>;

/// Stop flags of what's running, by the number the window gave it.
#[derive(Default)]
pub struct Jobs(Mutex<HashMap<u64, Arc<AtomicBool>>>);

impl Jobs {
    /// The same flag whether starting or stopping comes first: calls can
    /// arrive out of order.
    fn flag(&self, run: u64) -> Arc<AtomicBool> {
        self.0.lock().unwrap().entry(run).or_default().clone()
    }

    fn end(&self, run: u64) {
        self.0.lock().unwrap().remove(&run);
    }
}

fn tell(channel: Channel<Progress>) -> impl FnMut(Progress) {
    // A closed window has no one to tell; the work itself goes on.
    move |p| drop(channel.send(p))
}

#[tauri::command]
pub fn stop_job(run: u64, jobs: State<'_, Jobs>) {
    jobs.flag(run).store(true, Ordering::Relaxed);
}

/// Null when it was stopped.
#[tauri::command]
pub async fn check_up(id: u32, run: u64, on_progress: Channel<Progress>, keys: State<'_, Keys>, jobs: State<'_, Jobs>) -> Result<Option<Checkup>> {
    let r = keys.server(id)?.check_up(&jobs.flag(run), tell(on_progress)).await;
    jobs.end(run);
    r.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fixes(id: u32, keys: State<'_, Keys>) -> Result<Vec<Fix>> {
    keys.store.fixes(&keys.server(id)?.name).map_err(|e| e.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments, reason = "the window's arguments and the app's state")]
pub async fn expire_under(id: u32, run: u64, path: Vec<String>, days: i64, stale_only: bool, on_progress: Channel<Progress>, keys: State<'_, Keys>, jobs: State<'_, Jobs>) -> Result<Fix> {
    let r = keys.server(id)?.expire_under(&keys.store, path, days, stale_only, &jobs.flag(run), tell(on_progress)).await;
    jobs.end(run);
    r.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn undo_expire(id: u32, run: u64, fix: i64, on_progress: Channel<Progress>, keys: State<'_, Keys>, jobs: State<'_, Jobs>) -> Result<u64> {
    let r = keys.server(id)?.undo_expire(&keys.store, fix, &jobs.flag(run), tell(on_progress)).await;
    jobs.end(run);
    r.map_err(|e| e.to_string())
}

/// Checks the database in the address, or `database` on the same server, on a
/// connection of its own, which closes when it's done. Null when it was stopped.
#[tauri::command]
pub async fn sql_check_up(url: String, database: Option<String>, run: u64, on_progress: Channel<Progress>, book: State<'_, Book>, jobs: State<'_, Jobs>) -> Result<Option<SqlCheckup>> {
    let (address, _) = book.resolve(&url)?;
    let address = crate::sql::placed(address, database)?;
    let r = nova_engine::sql_doctor::check_up(&address, &jobs.flag(run), tell(on_progress)).await;
    jobs.end(run);
    r.map_err(|e| e.help.map_or(e.message.clone(), |h| format!("{} {h}", e.message)))
}
