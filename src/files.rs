//! STUB — port of files.go
use crate::error::{Res, R};
use crate::state::{App, Ctx};
use serde_json::Value;
use std::sync::Arc;

pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> { None }
/// Go: initUploadRoot(dataDir)
pub fn init_upload_root(_app: &App) {}
/// Go: migrateProjectFileDiskPaths
pub fn migrate_project_file_disk_paths(_app: &Arc<App>) -> R<()> { Ok(()) }
/// Go: handleFileUpload  (POST /files/upload)
pub async fn upload(axum::extract::State(_app): axum::extract::State<Arc<App>>) -> axum::response::Response {
    axum::response::IntoResponse::into_response(axum::http::StatusCode::NOT_IMPLEMENTED)
}
/// Go: handleFileDownload (GET /files/download)
pub async fn download(axum::extract::State(_app): axum::extract::State<Arc<App>>) -> axum::response::Response {
    axum::response::IntoResponse::into_response(axum::http::StatusCode::NOT_IMPLEMENTED)
}
