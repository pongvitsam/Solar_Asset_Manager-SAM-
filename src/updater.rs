use crate::error::Res;
use crate::state::{App, Ctx};
use serde_json::Value;
use std::sync::Arc;
pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> { None }
pub fn start_auto_update(_app: Arc<App>) {}
pub fn cli_update(_cfg: &crate::config::Config) -> anyhow::Result<()> { Ok(()) }
