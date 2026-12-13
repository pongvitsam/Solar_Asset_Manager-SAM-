//! STUB — port of notifications.go
use crate::error::Res;
use crate::state::{App, Ctx};
use serde_json::Value;
use std::sync::Arc;

pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> { None }
/// Go: startNotificationScheduler (spawn a std::thread; loop forever)
pub fn start_scheduler(_app: Arc<App>) {}
