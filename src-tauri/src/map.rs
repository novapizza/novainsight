//! The commands behind the Map screen.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nova_engine::redis_map::{Snapshot, scan};
use tauri::State;
use tauri::ipc::Channel;

use crate::connections::Book;

/// The newest scan's number and its stop flag. The window shows one map at a time.
#[derive(Default)]
pub struct Running(Mutex<(u64, Arc<AtomicBool>)>);

impl Running {
    /// Ends the scan that's running and returns the flag for scan `id`, or
    /// nothing when a newer one got here first: calls can arrive out of order.
    fn begin(&self, id: u64) -> Option<Arc<AtomicBool>> {
        let mut last = self.0.lock().unwrap();
        if id < last.0 {
            return None;
        }
        last.1.store(true, Ordering::Relaxed);
        *last = (id, Arc::default());
        Some(last.1.clone())
    }
}

#[tauri::command]
pub async fn map_start(id: u64, url: String, on_snapshot: Channel<Snapshot>, running: State<'_, Running>, book: State<'_, Book>) -> Result<(), String> {
    let Some(stop) = running.begin(id) else { return Ok(()) };
    let (url, _) = book.resolve(&url)?;
    let closed = stop.clone();
    scan(&url, Duration::from_millis(400), &stop, move |s| {
        // The window went away: no one is left to scan for.
        if on_snapshot.send(s).is_err() {
            closed.store(true, Ordering::Relaxed);
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_scan_wins_whatever_the_order() {
        let running = Running::default();
        let first = running.begin(1).unwrap();
        let third = running.begin(3).unwrap();
        assert!(first.load(Ordering::Relaxed));
        assert!(running.begin(2).is_none());
        assert!(!third.load(Ordering::Relaxed));
    }
}
