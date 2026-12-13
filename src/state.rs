use crate::config::Config;
use crate::db::{Conn, DbPool};
use crate::error::R;
use std::sync::Arc;

/// Shared application state (Go: `app`).
pub struct App {
    pub cfg: Config,
    pub pool: DbPool,
    /// uploads root (Go: a.uploadRoot) — set by files::init_upload_root
    pub upload_root: std::sync::RwLock<std::path::PathBuf>,
    pub started_at: std::time::Instant,
}

/// Per-request context (Go: ctx with session token/user). All handlers are synchronous
/// and run inside tokio::task::spawn_blocking, so they can use rusqlite directly.
#[derive(Clone)]
pub struct Ctx {
    pub app: Arc<App>,
    pub token: String,
    pub header_user: String,
}

impl Ctx {
    pub fn db(&self) -> R<Conn> {
        Ok(self.app.pool.get()?)
    }
    /// Context for background jobs (schedulers) with no session.
    pub fn system(app: &Arc<App>) -> Ctx {
        Ctx { app: app.clone(), token: String::new(), header_user: String::new() }
    }
}

/// Go: userRecord
#[derive(Clone, Debug, Default)]
pub struct UserRecord {
    pub username: String,
    pub role: String,
    pub dept_ids: String,
    pub depts: String,
    pub show_tracking: bool,
}

impl UserRecord {
    /// Go: effectiveUserDeptIDs
    pub fn effective_dept_ids(&self) -> String {
        if !self.dept_ids.trim().is_empty() {
            self.dept_ids.clone()
        } else {
            self.depts.clone()
        }
    }
}
