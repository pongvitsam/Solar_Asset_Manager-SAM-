//! STUB — to be ported from Go (see docs/PORTING.md). Keep this signature.
use crate::error::Res;
use crate::state::Ctx;
use serde_json::Value;

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> {
    None
}

/// Go: resolveUserDeptIDs
pub fn resolve_user_dept_ids(_conn: &rusqlite::Connection, raw: &str) -> String {
    raw.trim().to_string()
}
