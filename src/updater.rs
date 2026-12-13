//! Auto-update from GitHub Releases.
//!
//! Flow: check latest release -> download `sam-server-windows-x64.exe` -> verify SHA-256 against
//! `SHA256SUMS.txt` -> back up the database -> swap the running exe (rename: Windows allows renaming
//! a running exe) -> exit so the Windows Service recovery policy (or the console launcher) restarts
//! the new version. On first start of a new version a marker `update.pending` is kept for 90 s; if the
//! new version crashes before clearing it twice, the previous exe is restored (auto-rollback).
//!
//! Config (server.env / environment):
//!   UPDATE_REPO=pongvitsam/Solar_Asset_Manager-SAM-   (default)
//!   UPDATE_TOKEN=<GitHub fine-grained PAT, Contents: read-only>   (needed while the repo is private)
//!   AUTO_UPDATE=true|false         (default true)
//!   UPDATE_CHECK_HOURS=6           (default 6)
use crate::auth;
use crate::config::{Config, APP_VERSION};
use crate::error::{AppError, Res, R};
use crate::state::{App, Ctx};
use crate::util::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEFAULT_REPO: &str = "pongvitsam/Solar_Asset_Manager-SAM-";
pub const ASSET_NAME: &str = "sam-server-windows-x64.exe";
const SUMS_NAME: &str = "SHA256SUMS.txt";

#[derive(Clone, Debug)]
pub struct UpdateCfg {
    pub repo: String,
    pub token: String,
    pub enabled: bool,
    pub interval_hours: u64,
}

pub fn update_cfg() -> UpdateCfg {
    let env = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).unwrap_or_default();
    let repo = Some(env("UPDATE_REPO")).filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_REPO.to_string());
    let token = Some(env("UPDATE_TOKEN")).filter(|s| !s.is_empty()).unwrap_or_else(|| env("GITHUB_TOKEN"));
    let enabled = !matches!(env("AUTO_UPDATE").to_lowercase().as_str(), "false" | "0" | "no" | "off");
    let interval_hours = env("UPDATE_CHECK_HOURS").parse::<u64>().ok().filter(|h| *h > 0).unwrap_or(6);
    UpdateCfg { repo, token, enabled, interval_hours }
}

#[derive(Clone, Debug, Default)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub notes: String,
    pub exe_asset_api_url: String,
    pub sums_asset_api_url: String,
}

#[derive(Default, Clone)]
struct Status {
    last_check: String,
    last_error: String,
    latest: String,
    update_available: bool,
    updating: bool,
}
static STATUS: Mutex<Option<Status>> = Mutex::new(None);
fn with_status<T>(f: impl FnOnce(&mut Status) -> T) -> T {
    let mut g = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Status::default))
}

/// "v2.10.3" / "2.10.3-beta" -> (2,10,3)
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().unwrap_or("0").parse().ok()?;
    let c = it.next().unwrap_or("0").parse().ok()?;
    Some((a, b, c))
}
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(900)))
        .user_agent(format!("sam-server/{}", APP_VERSION))
        .build()
        .into()
}

fn gh_get(url: &str, token: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut req = agent().get(url).header("Accept", accept).header("X-GitHub-Api-Version", "2022-11-28");
    if !token.is_empty() {
        req = req.header("Authorization", &format!("Bearer {}", token));
    }
    req.call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => "ไม่พบ Release (404) — ถ้า repo เป็น private ให้ตั้ง UPDATE_TOKEN ใน server.env".to_string(),
        ureq::Error::StatusCode(401) | ureq::Error::StatusCode(403) => "GitHub ปฏิเสธการเข้าถึง (401/403) — ตรวจสอบ UPDATE_TOKEN".to_string(),
        other => other.to_string(),
    })
}

/// Fetch the latest published (non-draft, non-prerelease) release.
pub fn fetch_latest(cfg: &UpdateCfg) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", cfg.repo);
    let mut resp = gh_get(&url, &cfg.token, "application/vnd.github+json")?;
    let v: Value = resp.body_mut().read_json().map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or("").to_string();
    let mut rel = Release { version: tag.trim_start_matches(['v', 'V']).to_string(), tag, notes: v["body"].as_str().unwrap_or("").to_string(), ..Default::default() };
    for a in v["assets"].as_array().cloned().unwrap_or_default() {
        let name = a["name"].as_str().unwrap_or("");
        let api = a["url"].as_str().unwrap_or("").to_string();
        if name == ASSET_NAME {
            rel.exe_asset_api_url = api;
        } else if name == SUMS_NAME {
            rel.sums_asset_api_url = api;
        }
    }
    if rel.tag.is_empty() {
        return Err("รูปแบบ Release ไม่ถูกต้อง".into());
    }
    Ok(rel)
}

/// Check; returns Some(release) if newer than the running version.
pub fn check(cfg: &UpdateCfg) -> Result<Option<Release>, String> {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    match fetch_latest(cfg) {
        Ok(rel) => {
            let newer = is_newer(&rel.version, APP_VERSION);
            with_status(|s| {
                s.last_check = now;
                s.last_error.clear();
                s.latest = rel.version.clone();
                s.update_available = newer;
            });
            Ok(if newer { Some(rel) } else { None })
        }
        Err(e) => {
            with_status(|s| {
                s.last_check = now;
                s.last_error = e.clone();
            });
            Err(e)
        }
    }
}

fn exe_path() -> R<PathBuf> {
    Ok(std::env::current_exe()?)
}
fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut n = exe.file_name().unwrap_or_default().to_os_string();
    n.push(suffix);
    exe.with_file_name(n)
}

fn sha256_file(p: &Path) -> R<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let hash = it.next()?;
        let file = it.next()?.trim_start_matches('*');
        (file == name).then(|| hash.to_lowercase())
    })
}

/// Download + verify + swap. Does NOT restart. Returns the path of the previous exe (`.old`).
fn download_and_swap(cfg: &UpdateCfg, rel: &Release, app: &App) -> R<PathBuf> {
    if rel.exe_asset_api_url.is_empty() || rel.sums_asset_api_url.is_empty() {
        return Err(AppError(format!("Release {} ไม่มีไฟล์ {} / {}", rel.tag, ASSET_NAME, SUMS_NAME)));
    }
    let exe = exe_path()?;
    let new_path = sibling(&exe, ".new");
    let old_path = sibling(&exe, ".old");

    // 1) checksums
    let mut sums_resp = gh_get(&rel.sums_asset_api_url, &cfg.token, "application/octet-stream").map_err(AppError)?;
    let sums = sums_resp.body_mut().read_to_string().map_err(|e| AppError(e.to_string()))?;
    let want = expected_hash(&sums, ASSET_NAME).ok_or_else(|| AppError("ไม่พบ checksum ของไฟล์อัปเดต".into()))?;

    // 2) download
    log::info!("update: downloading {} ({})", rel.tag, ASSET_NAME);
    let mut resp = gh_get(&rel.exe_asset_api_url, &cfg.token, "application/octet-stream").map_err(AppError)?;
    {
        let mut out = std::fs::File::create(&new_path)?;
        let mut reader = resp.body_mut().as_reader();
        std::io::copy(&mut reader, &mut out).map_err(|e| AppError(format!("download failed: {}", e)))?;
        out.flush()?;
    }
    let got = sha256_file(&new_path)?;
    if got != want {
        let _ = std::fs::remove_file(&new_path);
        return Err(AppError("checksum ไม่ตรง — ยกเลิกการอัปเดต".into()));
    }
    let len = std::fs::metadata(&new_path)?.len();
    if len < 1_000_000 {
        let _ = std::fs::remove_file(&new_path);
        return Err(AppError("ไฟล์อัปเดตผิดปกติ (เล็กเกินไป)".into()));
    }

    // 3) safety backup of the database (consistent snapshot, ignored on failure of the optional dir)
    let _ = backup_before_update(app, &rel.version);

    // 4) swap (rename running exe -> .old, new -> exe)
    let _ = std::fs::remove_file(&old_path);
    std::fs::rename(&exe, &old_path)?;
    if let Err(e) = std::fs::rename(&new_path, &exe) {
        let _ = std::fs::rename(&old_path, &exe); // restore
        return Err(e.into());
    }
    let marker = json!({"from": APP_VERSION, "to": rel.version, "attempts": 0});
    let _ = std::fs::write(app.cfg.root.join("update.pending"), marker.to_string());
    log::info!("update: swapped to v{}", rel.version);
    Ok(old_path)
}

fn backup_before_update(app: &App, to_ver: &str) -> R<()> {
    let dir = app.cfg.data_dir.join("backups");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("pre-update-v{}-to-v{}-{}.sqlite", APP_VERSION, to_ver, chrono::Local::now().format("%Y%m%d-%H%M%S")));
    let conn = app.pool.get()?;
    conn.execute("VACUUM INTO ?", [file.to_string_lossy().to_string()])?;
    // keep the 5 newest pre-update snapshots
    let mut files: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("pre-update-")).collect();
    files.sort_by_key(|e| e.file_name());
    while files.len() > 5 {
        let f = files.remove(0);
        let _ = std::fs::remove_file(f.path());
    }
    Ok(())
}

/// Exit so the service manager restarts us (service: recovery policy; console: relaunch ourselves).
fn restart_self() -> ! {
    log::info!("update: restarting...");
    std::thread::sleep(Duration::from_millis(500));
    if std::env::var("SAM_SERVICE").is_ok() {
        std::process::exit(1); // non-zero => SCM failure actions restart the service
    }
    if let Ok(exe) = std::env::current_exe() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let _ = std::process::Command::new(exe).args(args).spawn();
    }
    std::process::exit(0);
}

pub fn apply(app: &Arc<App>, rel: &Release) -> R<()> {
    with_status(|s| s.updating = true);
    let cfg = update_cfg();
    let r = download_and_swap(&cfg, rel, app);
    with_status(|s| s.updating = false);
    match r {
        Ok(_) => restart_self(),
        Err(e) => {
            with_status(|s| s.last_error = e.0.clone());
            Err(e)
        }
    }
}

/// Called at startup: handles the post-update marker and auto-rollback.
pub fn on_startup(cfg: &Config) {
    let marker = cfg.root.join("update.pending");
    let Ok(s) = std::fs::read_to_string(&marker) else {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::remove_file(sibling(&exe, ".new"));
        }
        return;
    };
    let mut v: Value = serde_json::from_str(&s).unwrap_or(json!({}));
    let attempts = v["attempts"].as_i64().unwrap_or(0) + 1;
    v["attempts"] = json!(attempts);
    if attempts > 2 {
        // new version failed to stay up twice -> roll back to the previous exe
        if let Ok(exe) = std::env::current_exe() {
            let old = sibling(&exe, ".old");
            if old.exists() {
                log::error!("update: new version failed to start ({} attempts) — rolling back", attempts);
                let bad = sibling(&exe, ".bad");
                let _ = std::fs::remove_file(&bad);
                if std::fs::rename(&exe, &bad).is_ok() && std::fs::rename(&old, &exe).is_ok() {
                    let _ = std::fs::remove_file(&marker);
                    let _ = std::fs::write(cfg.root.join("update.rollback.txt"), format!("rolled back from v{} at {}", APP_VERSION, chrono::Local::now()));
                    restart_self();
                }
            }
        }
        let _ = std::fs::remove_file(&marker);
        return;
    }
    let _ = std::fs::write(&marker, v.to_string());
    // healthy for 90 s => the update is good
    let m = marker.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(90));
        let _ = std::fs::remove_file(&m);
        log::info!("update: v{} confirmed healthy", APP_VERSION);
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::remove_file(sibling(&exe, ".old"));
        }
    });
}

/// Background thread: check every N hours; apply automatically when AUTO_UPDATE is on.
pub fn start_auto_update(app: Arc<App>) {
    on_startup(&app.cfg);
    let cfg = update_cfg();
    if !cfg.enabled {
        log::info!("auto-update: disabled (AUTO_UPDATE=false)");
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(120));
        loop {
            let cfg = update_cfg();
            match check(&cfg) {
                Ok(Some(rel)) => {
                    log::info!("auto-update: new version {} available (current {})", rel.version, APP_VERSION);
                    if let Err(e) = apply(&app, &rel) {
                        log::warn!("auto-update failed: {}", e);
                    }
                }
                Ok(None) => log::info!("auto-update: up to date (v{})", APP_VERSION),
                Err(e) => log::warn!("auto-update check failed: {}", e),
            }
            std::thread::sleep(Duration::from_secs(cfg.interval_hours * 3600));
        }
    });
}

/// `sam-server update` (console): check now and apply if newer.
pub fn cli_update(cfg: &Config) -> anyhow::Result<()> {
    let ucfg = update_cfg();
    println!("เวอร์ชันปัจจุบัน: v{}", APP_VERSION);
    match check(&ucfg).map_err(|e| anyhow::anyhow!(e))? {
        None => println!("เป็นเวอร์ชันล่าสุดแล้ว"),
        Some(rel) => {
            println!("พบเวอร์ชันใหม่ {} — กำลังดาวน์โหลด...", rel.tag);
            let pool = crate::db::open_pool(&cfg.db_path)?;
            let app = Arc::new(App { cfg: cfg.clone(), pool, upload_root: Default::default(), started_at: std::time::Instant::now() });
            let _ = download_and_swap(&ucfg, &rel, &app).map_err(|e| anyhow::anyhow!(e.0))?;
            println!("อัปเดตเสร็จสิ้น → v{} (ถ้ารันเป็น Windows Service ให้ restart service: net stop SAMServer && net start SAMServer)", rel.version);
        }
    }
    Ok(())
}

// ---------- RPC (admin only) ----------
pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "getUpdateStatus" | "checkForUpdate" | "applyUpdateNow" => Some(rpc(ctx, method, args)),
        _ => None,
    }
}

fn rpc(ctx: &Ctx, method: &str, args: &[Value]) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = auth::require_admin_user(ctx, &conn, &arg_str(args, 0))? {
        return Ok(d);
    }
    drop(conn);
    let cfg = update_cfg();
    match method {
        "checkForUpdate" => {
            let _ = check(&cfg);
        }
        "applyUpdateNow" => {
            return match check(&cfg) {
                Ok(Some(rel)) => {
                    let app = ctx.app.clone();
                    let tag = rel.tag.clone();
                    // respond first, then update+restart in the background
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(800));
                        if let Err(e) = apply(&app, &rel) {
                            log::warn!("manual update failed: {}", e);
                        }
                    });
                    Ok(json!({"status":"success","message":format!("กำลังอัปเดตเป็น {} — ระบบจะรีสตาร์ทอัตโนมัติ", tag)}))
                }
                Ok(None) => Ok(json!({"status":"success","message":"เป็นเวอร์ชันล่าสุดแล้ว"})),
                Err(e) => Ok(denied(&e)),
            };
        }
        _ => {}
    }
    let s = with_status(|s| s.clone());
    Ok(json!({
        "status": "success",
        "currentVersion": APP_VERSION,
        "latestVersion": s.latest,
        "updateAvailable": s.update_available,
        "lastCheck": s.last_check,
        "lastError": s.last_error,
        "updating": s.updating,
        "autoUpdate": cfg.enabled,
        "repo": cfg.repo,
        "checkEveryHours": cfg.interval_hours,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(is_newer("v2.0.1", "2.0.0"));
        assert!(is_newer("2.10.0", "2.9.9"));
        assert!(!is_newer("2.0.0", "2.0.0"));
        assert!(!is_newer("1.9.9", "2.0.0"));
        assert!(!is_newer("garbage", "2.0.0"));
    }
    #[test]
    fn sums() {
        let s = "ABC123  sam-server-windows-x64.exe\ndef456 *other.zip\n";
        assert_eq!(expected_hash(s, "sam-server-windows-x64.exe").as_deref(), Some("abc123"));
        assert_eq!(expected_hash(s, "other.zip").as_deref(), Some("def456"));
        assert_eq!(expected_hash(s, "nope"), None);
    }
}
