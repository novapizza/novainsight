#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod connections;
mod doctor;
mod keys;
mod map;
mod past;
mod queries;
mod settings;
mod sql;
mod vault;

use std::sync::Arc;

use tauri::Manager;

/// What our entries are called in the system's keychain.
const SERVICE: &str = "NovaInsight";

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let (store, kept) = past::open(&dir, &vault::Keychain(SERVICE));
            let store = Arc::new(store);
            app.manage(queries::Queries(store.clone()));
            app.manage(connections::Book::new(store.clone(), kept.in_memory, dir.join("connections.json"), Box::new(vault::Keychain(SERVICE))).with_own(connections::own()));
            app.manage(keys::Keys::new(store, kept));
            app.manage(map::Running::default());
            app.manage(doctor::Jobs::default());
            app.manage(sql::Databases::default());
            app.manage(settings::Kept::open(dir.join("settings.json")));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            map::map_start,
            keys::connect,
            keys::disconnect,
            keys::set_read_only,
            keys::find_keys,
            keys::read_key,
            keys::edit_key,
            keys::delete_key,
            keys::set_expiry,
            keys::history,
            keys::version,
            keys::restore,
            keys::watch,
            keys::clear_history,
            keys::history_kept,
            doctor::check_up,
            doctor::fixes,
            doctor::expire_under,
            doctor::undo_expire,
            doctor::stop_job,
            doctor::sql_check_up,
            sql::sql_open,
            sql::sql_close,
            sql::sql_set_read_only,
            sql::sql_run,
            sql::sql_export,
            sql::sql_stop,
            sql::sql_schema,
            sql::sql_databases,
            sql::sql_tables_in,
            sql::sql_plan,
            sql::sql_look_up,
            sql::sql_names,
            queries::saved_queries,
            queries::save_query,
            queries::delete_query,
            queries::draft,
            queries::save_draft,
            settings::settings,
            settings::save_settings,
            connections::connections,
            connections::own_connections,
            connections::connection_status,
            connections::save_connection,
            connections::address_safety,
            connections::pick_certificate,
            connections::delete_connection,
        ])
        .run(tauri::generate_context!())
        .expect("NovaInsight couldn't start");
}
