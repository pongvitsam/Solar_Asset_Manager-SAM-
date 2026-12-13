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

/// Multi-device sync: bumped on every successful data-changing request. Clients poll
/// `getDataVersion` (and read the `X-Data-Version` response header) to refresh when another
/// device changed something. Seeded with the start time so a server restart/update also refreshes clients.
pub static DATA_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn data_version() -> u64 {
    use std::sync::atomic::Ordering::Relaxed;
    if DATA_VERSION.load(Relaxed) == 0 {
        let _ = DATA_VERSION.compare_exchange(0, crate::util::now_ms() as u64, Relaxed, Relaxed);
    }
    DATA_VERSION.load(Relaxed)
}
pub fn bump_data_version() {
    data_version();
    DATA_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
/// RPC methods that never change data.
pub fn is_read_only_method(m: &str) -> bool {
    ["get", "list", "search", "reveal", "restore", "authenticate", "check", "open", "send"].iter().any(|p| m.starts_with(p))
        || m == "invalidateUserSession"
}
