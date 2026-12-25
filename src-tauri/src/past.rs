//! Opens the history with its secret from the keychain. When that can't be
//! done, everything in it is kept in memory instead: never on disk unencrypted.

use std::path::Path;

use nova_engine::history::{Secret, Store, StoreError, new_secret};
use serde::Serialize;

use crate::vault::Vault;

const NAME: &str = "history";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    /// Kept only until the app closes.
    pub in_memory: bool,
    /// What the user should know about it.
    pub note: Option<String>,
}

pub fn open(dir: &Path, vault: &dyn Vault) -> (Store, Kept) {
    match on_disk(&dir.join("history.db"), vault) {
        Ok((store, note)) => (store, Kept { in_memory: false, note }),
        Err(reason) => {
            let store = Store::in_memory().expect("SQLite works without a disk");
            (store, Kept { in_memory: true, note: Some(format!("Connections, history and saved queries are only kept until you close the app. {reason}")) })
        }
    }
}

fn on_disk(path: &Path, vault: &dyn Vault) -> Result<(Store, Option<String>), String> {
    let secret = secret(vault).map_err(|e| format!("Your system’s keychain didn’t give the key that encrypts it: {e}"))?;
    match Store::open(path, &secret) {
        Ok(store) => Ok((store, None)),
        // Its secret is gone from the keychain. Keep the file in case it comes back.
        Err(StoreError::Locked) => {
            let aside = (1..).map(|n| path.with_file_name(format!("history-locked-{n}.db"))).find(|p| !p.exists()).expect("a free name");
            std::fs::rename(path, &aside).map_err(|e| format!("The old file can’t be decrypted or moved: {e}"))?;
            let store = Store::open(path, &secret).map_err(|e| e.to_string())?;
            Ok((store, Some(format!("The key to what you saved earlier isn’t in the keychain any more, so your connections, history and saved queries start empty. The old file was kept as {}.", aside.display()))))
        }
        Err(e) => Err(e.to_string()),
    }
}

fn secret(vault: &dyn Vault) -> Result<Secret, String> {
    if vault.get(NAME)?.is_none() {
        vault.set(NAME, &new_secret().iter().map(|b| format!("{b:02x}")).collect::<String>())?;
    }
    // Read back what's really stored before anything is encrypted with it.
    let hex = vault.get(NAME)?.ok_or("it didn’t keep the key")?;
    parse(&hex).ok_or_else(|| "the stored key is damaged".into())
}

fn parse(hex: &str) -> Option<Secret> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..64).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect();
    bytes?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::Fake;
    use nova_engine::history::Moment;
    use nova_engine::redis_keys::KeyView;

    #[test]
    fn survives_restarts_lost_keys_and_no_keychain() {
        let dir = std::env::temp_dir().join(format!("nova-past-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m = Moment { view: Some(KeyView::default()), dump: None };
        let vault = Fake::default();

        let (store, kept) = open(&dir, &vault);
        assert_eq!(kept, Kept::default());
        store.saw("s", "k", &m).unwrap();
        drop(store);
        let (store, kept) = open(&dir, &vault);
        assert_eq!((store.versions("s", "k").unwrap().len(), kept), (1, Kept::default()));
        drop(store);

        let (store, kept) = open(&dir, &Fake { broken: true, ..Fake::default() });
        assert!(kept.in_memory && store.versions("s", "k").unwrap().is_empty());
        drop(store);
        assert_eq!(open(&dir, &vault).0.versions("s", "k").unwrap().len(), 1, "a broken keychain harms nothing");

        let old = vault.secrets.lock().unwrap().remove(NAME).unwrap();
        let (store, kept) = open(&dir, &vault);
        assert!(!kept.in_memory && kept.note.is_some() && store.versions("s", "k").unwrap().is_empty());
        drop(store);
        let aside = Store::open(&dir.join("history-locked-1.db"), &parse(&old).unwrap()).unwrap();
        assert_eq!(aside.versions("s", "k").unwrap().len(), 1, "the old file opens with the old key");
        drop(aside);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
