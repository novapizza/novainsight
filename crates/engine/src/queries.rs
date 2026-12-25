//! SQL the user saved, and what's still in the editor. Encrypted, in the history file.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::history::{Result, Store, StoreError};

/// The window holds all saved queries, so there's an end to them.
const MOST: i64 = 1000;
const LONGEST: usize = 64 * 1024;
const LONGEST_NAME: usize = 100;
const LONGEST_DRAFT: usize = 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Query {
    /// The row's number, which isn't in what's encrypted.
    #[serde(default)]
    pub id: i64,
    /// Which connection it's for, by whatever name the window has for it.
    pub connection: String,
    pub name: String,
    pub sql: String,
}

fn place(id: i64) -> Vec<u8> {
    [b"query".as_slice(), &id.to_le_bytes()].concat()
}

impl Store {
    /// All saved queries, by name.
    pub fn queries(&self) -> Result<Vec<Query>> {
        let rows = {
            let db = self.db.lock().unwrap();
            let mut q = db.prepare("select id, query from queries")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<(i64, Vec<u8>)>>>()?
        };
        let mut all = rows.into_iter().map(|(id, sealed)| self.open_query(id, &sealed)).collect::<Result<Vec<_>>>()?;
        all.sort_by_cached_key(|q| (q.name.to_lowercase(), q.id));
        Ok(all)
    }

    fn open_query(&self, id: i64, sealed: &[u8]) -> Result<Query> {
        let text = self.seal.open(&place(id), sealed)?;
        let query: Query = serde_json::from_slice(&text).map_err(|_| StoreError::Locked)?;
        Ok(Query { id, ..query })
    }

    /// Saves a new query, or changes the one with this `id`.
    pub fn save_query(&self, id: Option<i64>, connection: &str, name: &str, sql: &str) -> Result<Query> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StoreError::Refused("Give the query a name."));
        }
        if name.chars().count() > LONGEST_NAME {
            return Err(StoreError::Refused("This name is too long. Use at most 100 characters."));
        }
        if sql.len() > LONGEST {
            return Err(StoreError::Refused("This query is too long to save. The most is 64 KB."));
        }
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let id = if let Some(id) = id {
            id
        } else {
            if tx.query_row("select count(*) from queries", [], |r| r.get::<_, i64>(0))? >= MOST {
                return Err(StoreError::Refused("There are 1,000 saved queries already. Delete some first."));
            }
            // Its number is part of what's encrypted with it.
            tx.execute("insert into queries (query) values (x'')", [])?;
            tx.last_insert_rowid()
        };
        let query = Query { id, connection: connection.into(), name: name.into(), sql: sql.into() };
        let text = serde_json::to_vec(&query).expect("plain data");
        if tx.execute("update queries set query = ? where id = ?", params![self.seal.close(&place(id), &text)?, id])? == 0 {
            return Err(StoreError::Refused("This query was deleted."));
        }
        tx.commit()?;
        Ok(query)
    }

    pub fn delete_query(&self, id: i64) -> Result<()> {
        self.db.lock().unwrap().execute("delete from queries where id = ?", [id])?;
        Ok(())
    }

    /// What was in the editor of a connection.
    pub fn draft(&self, connection: &str) -> Result<Option<String>> {
        let slot = self.seal.slot("draft", connection);
        let sealed = self.db.lock().unwrap().query_row("select draft from drafts where slot = ?", [&slot], |r| r.get::<_, Vec<u8>>(0)).optional()?;
        sealed.map(|s| String::from_utf8(self.seal.open(&slot, &s)?).map_err(|_| StoreError::Locked)).transpose()
    }

    pub fn save_draft(&self, connection: &str, text: &str) -> Result<()> {
        if text.len() > LONGEST_DRAFT {
            return Err(StoreError::Refused("Over 1 MB of SQL is only kept until you close the app."));
        }
        let slot = self.seal.slot("draft", connection);
        let db = self.db.lock().unwrap();
        if text.trim().is_empty() {
            db.execute("delete from drafts where slot = ?", [&slot])?;
        } else {
            db.execute("insert into drafts (slot, draft) values (?1, ?2) on conflict (slot) do update set draft = ?2", params![slot, self.seal.close(&slot, text.as_bytes())?])?;
        }
        Ok(())
    }

    /// Deletes a connection's saved queries and draft.
    pub fn forget(&self, connection: &str) -> Result<()> {
        for q in self.queries()?.iter().filter(|q| q.connection == connection) {
            self.delete_query(q.id)?;
        }
        self.save_draft(connection, "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::new_secret;

    #[test]
    fn queries_and_drafts_survive_and_stay_secret() {
        let path = std::env::temp_dir().join(format!("nova-queries-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let secret = new_secret();
        let s = Store::open(&path, &secret).unwrap();
        let b = s.save_query(None, "saved:1", " big spenders ", "select 'marzipan'").unwrap();
        let a = s.save_query(None, "saved:2", "Anna", "select 2").unwrap();
        s.save_draft("saved:1", "select 'nougat'").unwrap();
        s.save_draft("saved:1", "select 'praline'").unwrap();
        s.save_draft("saved:2", "x").unwrap();
        drop(s);
        for end in ["", "-wal"] {
            let raw = std::fs::read(format!("{}{end}", path.display())).unwrap_or_default();
            for word in ["marzipan", "praline", "nougat", "spenders", "saved:1"] {
                assert!(!raw.windows(word.len()).any(|w| w == word.as_bytes()), "{word} is readable");
            }
        }

        let s = Store::open(&path, &secret).unwrap();
        assert_eq!(s.queries().unwrap(), [a.clone(), b.clone()]);
        assert_eq!(b.name, "big spenders");
        assert_eq!(s.draft("saved:1").unwrap().as_deref(), Some("select 'praline'"));
        let b = s.save_query(Some(b.id), "saved:1", "big spenders", "select 3").unwrap();
        assert_eq!(s.queries().unwrap()[1], b);
        s.forget("saved:1").unwrap();
        assert_eq!((s.queries().unwrap(), s.draft("saved:1").unwrap()), (vec![a], None));
        assert_eq!(s.draft("saved:2").unwrap().as_deref(), Some("x"));
        assert!(s.save_query(Some(b.id), "saved:1", "back", "select 3").is_err(), "it's gone");
        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn has_limits() {
        let s = Store::in_memory().unwrap();
        assert!(s.save_query(None, "c", "  ", "select 1").is_err());
        assert!(s.save_query(None, "c", &"n".repeat(101), "select 1").is_err());
        assert!(s.save_query(None, "c", "n", &"x".repeat(LONGEST + 1)).is_err());
        assert!(s.queries().unwrap().is_empty(), "nothing half saved");
        s.save_draft("c", "kept").unwrap();
        assert!(s.save_draft("c", &"x".repeat(LONGEST_DRAFT + 1)).is_err());
        assert_eq!(s.draft("c").unwrap().as_deref(), Some("kept"));
    }
}
