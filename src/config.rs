use std::path::PathBuf;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MAX_BODY: usize = 32 << 20;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind_addr: String,
    pub port: String,
    /// folder of the exe (logs, backups, uploads default here)
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
}

/// Load `server.env` (KEY=VALUE lines) next to the exe into the process env (existing env wins).
pub fn load_env_file(root: &std::path::Path) {
    if let Ok(s) = std::fs::read_to_string(root.join("server.env")) {
        for line in s.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') { continue; }
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                if std::env::var_os(k).is_none() {
                    std::env::set_var(k, v.trim().trim_matches('"'));
                }
            }
        }
    }
}

impl Config {
    pub fn load() -> Config {
        // Root = folder containing the exe (so a Windows service started from System32 still works);
        // fall back to cwd in dev (cargo run) when ROOT_DIR is set or exe lives in target/.
        let root = std::env::var("ROOT_DIR").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from)
            .or_else(|| {
                let exe = std::env::current_exe().ok()?;
                let dir = exe.parent()?.to_path_buf();
                let p = dir.to_string_lossy().replace('\\', "/");
                if p.contains("/target/debug") || p.contains("/target/release") { std::env::current_dir().ok() } else { Some(dir) }
            })
            .unwrap_or_else(|| PathBuf::from("."));
        load_env_file(&root);
        let env = |k: &str, d: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| d.to_string());
        let data_dir = PathBuf::from(env("DATA_DIR", &root.to_string_lossy()));
        let db_path = std::env::var("DB_PATH").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| data_dir.join("data.sqlite"));
        Config { bind_addr: env("BIND_ADDR", "127.0.0.1"), port: env("PORT", "9081"), root, data_dir, db_path }
    }
}
