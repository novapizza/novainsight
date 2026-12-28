//! The commands behind the Query screen. The rules live in the engine.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nova_engine::export::{Exported, Format, export};
use nova_engine::sql::{Database, DatabaseName, Event, LookUp, Outcome, Row, Schema, SqlError, Table, Trouble};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::connections::Book;
use crate::keys::Connected;
use crate::settings::Kept;

type Result<T> = std::result::Result<T, String>;

/// Open databases by the number the window knows them by.
#[derive(Default)]
pub struct Databases(Mutex<(u32, HashMap<u32, Arc<Database>>)>);

impl Databases {
    fn get(&self, id: u32) -> Result<Arc<Database>> {
        self.0.lock().unwrap().1.get(&id).cloned().ok_or_else(|| "This connection is closed. Open it again.".into())
    }
}

fn text(e: SqlError) -> String {
    e.help.map_or(e.message.clone(), |h| format!("{} {h}", e.message))
}

/// The address in another database of its server, when one is named.
pub fn placed(url: String, database: Option<String>) -> Result<String> {
    match database.filter(|d| !d.is_empty()) {
        Some(d) => nova_engine::address::in_database(&url, &d).map_err(|e| e.to_string()),
        None => Ok(url),
    }
}

/// Opens the database in the address, or `database` on the same server.
#[tauri::command]
pub async fn sql_open(url: String, read_only: bool, database: Option<String>, open: State<'_, Databases>, book: State<'_, Book>) -> Result<Connected> {
    let (url, production) = book.resolve(&url)?;
    let url = placed(url, database)?;
    let db = Database::open(&url, production, read_only || production).await.map_err(text)?;
    let name = db.name().to_owned();
    let mut open = open.0.lock().unwrap();
    open.0 += 1;
    let id = open.0;
    open.1.insert(id, Arc::new(db));
    Ok(Connected { id, name })
}

/// Also stops what's running. An open transaction is rolled back by the server.
#[tauri::command]
pub async fn sql_close(id: u32, open: State<'_, Databases>) -> Result<()> {
    let db = open.0.lock().unwrap().1.remove(&id);
    if let Some(db) = db {
        db.stop();
    }
    Ok(())
}

#[tauri::command]
pub async fn sql_set_read_only(id: u32, on: bool, open: State<'_, Databases>) -> Result<()> {
    open.get(id)?.set_read_only(on).await.map_err(text)
}

#[tauri::command]
pub async fn sql_run(id: u32, sql: String, confirmed: bool, on_event: Channel<Event>, open: State<'_, Databases>, settings: State<'_, Kept>) -> std::result::Result<Outcome, SqlError> {
    let db = open.get(id).map_err(|m| SqlError::new(Trouble::Failed, m))?;
    db.run(&sql, confirmed, settings.query_limit(), move |e| drop(on_event.send(e))).await
}

#[derive(Deserialize)]
pub struct Wanted {
    sql: String,
    format: Format,
    /// The file's, without its ending.
    name: String,
}

#[derive(Serialize)]
pub struct Saved {
    path: String,
    #[serde(flatten)]
    done: Exported,
}

/// Asks where to, then writes everything the query returns there. The window
/// can suggest a name, but only the user picks the file. None when they don't.
#[tauri::command]
pub async fn sql_export(id: u32, wanted: Wanted, on_rows: Channel<u64>, window: WebviewWindow, open: State<'_, Databases>, settings: State<'_, Kept>) -> std::result::Result<Option<Saved>, SqlError> {
    let Wanted { sql, format, name } = wanted;
    let failed = |m: String| SqlError::new(Trouble::Failed, m);
    let db = open.get(id).map_err(failed)?;
    let (kind, end) = if format == Format::Json { ("JSON", "json") } else { ("CSV", "csv") };
    let ask = window.dialog().file().set_parent(&window).add_filter(kind, &[end]).set_file_name(format!("{name}.{end}"));
    let picked = tauri::async_runtime::spawn_blocking(move || ask.blocking_save_file()).await.map_err(|e| failed(e.to_string()))?;
    let Some(path) = picked else { return Ok(None) };
    let path = path.into_path().map_err(|e| failed(e.to_string()))?;
    let mut told = Instant::now();
    let done = export(&db, &sql, settings.query_limit(), &path, format, move |n| {
        if told.elapsed() > Duration::from_millis(100) {
            told = Instant::now();
            let _ = on_rows.send(n);
        }
    })
    .await?;
    Ok(Some(Saved { path: path.display().to_string(), done }))
}

#[tauri::command]
pub async fn sql_stop(id: u32, open: State<'_, Databases>) -> Result<()> {
    open.get(id)?.stop();
    Ok(())
}

#[tauri::command]
pub async fn sql_schema(id: u32, open: State<'_, Databases>) -> Result<Arc<Schema>> {
    open.get(id)?.schema().await.map_err(text)
}

#[tauri::command]
pub async fn sql_databases(id: u32, open: State<'_, Databases>) -> Result<Vec<DatabaseName>> {
    open.get(id)?.databases().await.map_err(text)
}

/// The tables of one schema, for those `sql_schema` only names.
#[tauri::command]
pub async fn sql_tables_in(id: u32, schema: String, open: State<'_, Databases>) -> Result<Vec<Table>> {
    open.get(id)?.tables_in(&schema).await.map_err(text)
}

/// How the server would run it. Nothing is run, so nothing has to be confirmed.
#[tauri::command]
pub async fn sql_plan(id: u32, sql: String, open: State<'_, Databases>) -> std::result::Result<String, SqlError> {
    open.get(id).map_err(|m| SqlError::new(Trouble::Failed, m))?.plan(&sql).await
}

#[tauri::command]
pub async fn sql_look_up(id: u32, look: LookUp, open: State<'_, Databases>) -> Result<Vec<Row>> {
    open.get(id)?.look_up(&look).await.map_err(text)
}

#[tauri::command]
pub async fn sql_names(id: u32, table: u32, key: i16, show: i16, values: Vec<String>, open: State<'_, Databases>) -> Result<Vec<(String, Option<String>)>> {
    open.get(id)?.names(table, key, show, values).await.map_err(text)
}
