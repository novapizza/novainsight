//! Saved queries and unfinished SQL, for the window.
use std::sync::Arc;

use nova_engine::history::Store;
use nova_engine::queries::Query;
use tauri::State;

pub struct Queries(pub Arc<Store>);

type Result<T> = std::result::Result<T, String>;

#[tauri::command]
pub async fn saved_queries(queries: State<'_, Queries>) -> Result<Vec<Query>> {
    queries.0.queries().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_query(id: Option<i64>, connection: String, name: String, sql: String, queries: State<'_, Queries>) -> Result<Query> {
    queries.0.save_query(id, &connection, &name, &sql).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_query(id: i64, queries: State<'_, Queries>) -> Result<()> {
    queries.0.delete_query(id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn draft(connection: String, queries: State<'_, Queries>) -> Result<Option<String>> {
    queries.0.draft(&connection).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_draft(connection: String, text: String, queries: State<'_, Queries>) -> Result<()> {
    queries.0.save_draft(&connection, &text).map_err(|e| e.to_string())
}
