//! STUB — port of main.go exportAllForMigration / runImport / importPayload (lines ~3198-3822)
use crate::error::R;
use crate::state::App;
use serde_json::Value;
use std::sync::Arc;

/// Go: exportAllForMigration (GET /?action=export, admin only)
pub fn export_all_for_migration(_conn: &rusqlite::Connection, _user: &str) -> R<Value> { Ok(Value::Null) }
/// Go: runImport (CLI flags --import-url / --import-file / --import-user / --import-pass)
pub fn run_import(_app: &Arc<App>, _url: &str, _file: &str, _user: &str, _pass: &str) -> R<()> { Ok(()) }
