//! STUB — to be ported from Go (see docs/PORTING.md). Keep this signature.
use crate::error::Res;
use crate::state::Ctx;
use serde_json::Value;

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> {
    None
}

/// Go: initSchema + migrateSchema + repairMaintenanceKeys + seedDefaults + migrateUserPasswords (in that order).
/// Called once at startup. Must be idempotent and must never lose existing data.
pub fn init(_conn: &rusqlite::Connection) -> crate::error::R<()> {
    Ok(())
}
