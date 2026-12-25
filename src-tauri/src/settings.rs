//! What the user can set. Kept in a file, and enforced on this side.
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;

/// Seconds. There's always a limit.
const LONGEST: u64 = 3600;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Seconds a query may run.
    pub query_limit: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { query_limit: 60 }
    }
}

impl Settings {
    fn valid(self) -> Self {
        Self { query_limit: self.query_limit.clamp(1, LONGEST) }
    }
}

pub struct Kept {
    path: PathBuf,
    now: Mutex<Settings>,
}

impl Kept {
    /// A file that's missing or damaged gives the defaults.
    pub fn open(path: PathBuf) -> Self {
        let now = std::fs::read(&path).ok().and_then(|t| serde_json::from_slice::<Settings>(&t).ok()).unwrap_or_default().valid();
        Self { path, now: now.into() }
    }

    pub fn query_limit(&self) -> Duration {
        Duration::from_secs(self.now.lock().unwrap().query_limit)
    }

    fn save(&self, new: Settings) -> Result<Settings, String> {
        let new = new.valid();
        let mut now = self.now.lock().unwrap();
        let part = self.path.with_extension("json.new");
        std::fs::write(&part, serde_json::to_vec_pretty(&new).expect("plain data"))
            .and_then(|()| std::fs::rename(&part, &self.path))
            .map_err(|e| format!("{} can’t be written: {e}", self.path.display()))?;
        *now = new.clone();
        Ok(new)
    }
}

#[tauri::command]
pub fn settings(kept: State<'_, Kept>) -> Settings {
    kept.now.lock().unwrap().clone()
}

#[tauri::command]
pub async fn save_settings(settings: Settings, kept: State<'_, Kept>) -> Result<Settings, String> {
    kept.save(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_always_a_limit() {
        let path = std::env::temp_dir().join(format!("nova-settings-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(Kept::open(path.clone()).query_limit().as_secs(), 60);
        Kept::open(path.clone()).save(Settings { query_limit: 300 }).unwrap();
        assert_eq!(Kept::open(path.clone()).query_limit().as_secs(), 300);
        for (text, limit) in [("{\"queryLimit\": 0}", 1), ("{\"queryLimit\": 999999999}", LONGEST), ("{half", 60), ("{}", 60)] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(Kept::open(path.clone()).query_limit().as_secs(), limit, "{text}");
        }
        std::fs::remove_file(&path).unwrap();
    }
}
