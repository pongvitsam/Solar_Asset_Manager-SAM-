use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use std::path::Path;

pub type DbPool = Pool<SqliteConnectionManager>;
pub type Conn = r2d2::PooledConnection<SqliteConnectionManager>;

/// Equivalent of Go configureSQLite (WAL, busy_timeout 5000, foreign_keys ON ...)
pub fn open_pool(path: &Path) -> anyhow::Result<DbPool> {
    let mgr = SqliteConnectionManager::file(path).with_init(|c| {
        c.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
             PRAGMA cache_size=-64000; PRAGMA temp_store=MEMORY;",
        )
    });
    Ok(Pool::builder().max_size(32).connection_timeout(std::time::Duration::from_secs(20)).build(mgr)?)
}
