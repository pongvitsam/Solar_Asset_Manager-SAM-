//! STUB — to be ported from Go (see docs/PORTING.md). Keep this signature.
use crate::error::Res;
use crate::state::Ctx;
use serde_json::Value;

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> {
    None
}

/// Go: tools/resetadmin — `sam-server reset-password <user> <newpass>`
pub fn cli_reset_password(_app: &std::sync::Arc<crate::state::App>, _user: &str, _password: &str) -> anyhow::Result<()> {
    Ok(())
}
