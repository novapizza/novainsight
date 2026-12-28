//! NovaInsight's engine: talks to databases, knows nothing about the UI.
pub mod address;
pub mod doctor;
pub mod export;
pub mod history;
pub mod postgres;
mod postgres_doctor;
pub mod product;
pub mod queries;
pub mod redis_keys;
pub mod sql;
pub mod sql_doctor;
pub mod sqlserver;
mod sqlserver_doctor;
pub mod status;
pub mod redis_map;
mod tls;
