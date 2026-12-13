//! STUB — port of backup.go
use crate::error::Res;
use crate::state::{App, Ctx};
use serde_json::Value;
use std::sync::Arc;

pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> { None }
/// Go: startAutoBackupScheduler (spawn a std::thread; loop forever)
pub fn start_scheduler(_app: Arc<App>) {}
/// Go: handleBackupRestore (POST /backup/restore)
pub async fn restore(axum::extract::State(_app): axum::extract::State<Arc<App>>) -> axum::response::Response {
    axum::response::IntoResponse::into_response(axum::http::StatusCode::NOT_IMPLEMENTED)
}
/// Go: handleBackupDownload (GET /backup/download)
pub async fn download(axum::extract::State(_app): axum::extract::State<Arc<App>>) -> axum::response::Response {
    axum::response::IntoResponse::into_response(axum::http::StatusCode::NOT_IMPLEMENTED)
}
