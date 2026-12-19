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
    pub size: u64,
    pub published: String,
}

#[derive(Default, Clone)]
struct Status {
    last_check: String,
    last_error: String,
    latest: String,
    update_available: bool,
    updating: bool,
    phase: String, // idle | checking | downloading | verifying | installing | restarting | error
    message: String,
    percent: u64,
    done_bytes: u64,
    total_bytes: u64,
    target: String,
}
fn set_phase(phase: &str, msg: &str) {
    with_status(|s| {
        s.phase = phase.to_string();
        s.message = msg.to_string();
        if phase != "downloading" {
            s.done_bytes = 0;
        }
    });
}
fn set_progress(done: u64, total: u64) {
    with_status(|s| {
        s.done_bytes = done;
        s.total_bytes = total;
        s.percent = if total > 0 { (done * 100 / total).min(100) } else { 0 };
    });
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
    // ใช้ที่เก็บใบรับรองของ Windows (รวม CA ขององค์กรที่ตรวจ HTTPS/proxy) แทนชุด root ที่ฝังมากับโปรแกรม
    // — แก้ error "invalid peer certificate: UnknownIssuer" บนเครือข่าย กฟภ.
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(900)))
        .user_agent(format!("sam-server/{}", APP_VERSION))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into()
}

fn gh_get(url: &str, token: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    let ag: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(900)))
        .user_agent(format!("sam-server/{}", APP_VERSION))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .http_status_as_error(false)
        .build()
        .into();
    let mut req = ag.get(url).header("Accept", accept).header("X-GitHub-Api-Version", "2022-11-28");
    if !token.is_empty() {
        req = req.header("Authorization", &format!("Bearer {}", token));
    }
    let mut resp = req.call().map_err(|e| e.to_string())?;
    let code = resp.status().as_u16();
    if code < 400 {
        return Ok(resp);
    }
    let remaining = resp.headers().get("x-ratelimit-remaining").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let reset = resp.headers().get("x-ratelimit-reset").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<i64>().ok());
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    let gh_msg = serde_json::from_str::<Value>(&body).ok().and_then(|v| v["message"].as_str().map(|s| s.to_string())).unwrap_or_default();
    let has_token = !token.is_empty();
    Err(if remaining == "0" || gh_msg.to_lowercase().contains("rate limit") {
        let when = reset.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default();
        format!("GitHub จำกัดจำนวนการเรียก (rate limit, HTTP {}) — IP นี้ใช้เกินโควตา{}{}", code,
            if when.is_empty() { String::new() } else { format!(" รีเซ็ตเวลา {}", when) },
            if has_token { " (ลอง token ที่สิทธิ์ถูกต้อง)" } else { " — ตั้ง UPDATE_TOKEN ใน server.env เพื่อได้โควตา 5,000/ชม." })
    } else if code == 404 {
        "ไม่พบ Release (404) — ถ้า repo เป็น private ให้ตั้ง UPDATE_TOKEN ใน server.env".to_string()
    } else if code == 401 && has_token {
        format!("UPDATE_TOKEN ไม่ถูกต้องหรือหมดอายุ (HTTP 401{})", if gh_msg.is_empty() { String::new() } else { format!(": {}", gh_msg) })
    } else {
        format!("GitHub ปฏิเสธ (HTTP {}){}{}", code, if gh_msg.is_empty() { String::new() } else { format!(": {}", gh_msg) },
            if has_token { " — ตรวจสอบ UPDATE_TOKEN" } else { " — อาจถูกบล็อกโดยพร็อกซี/ไฟร์วอลล์ หรือตั้ง UPDATE_TOKEN" })
    })
}

fn parse_release(v: &Value) -> Release {
    let tag = v["tag_name"].as_str().unwrap_or("").to_string();
    let mut rel = Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        tag,
        notes: v["body"].as_str().unwrap_or("").to_string(),
        published: v["published_at"].as_str().unwrap_or("").to_string(),
        ..Default::default()
    };
    for a in v["assets"].as_array().cloned().unwrap_or_default() {
        let name = a["name"].as_str().unwrap_or("");
        let api = a["url"].as_str().unwrap_or("").to_string();
        if name == ASSET_NAME {
            rel.exe_asset_api_url = api;
            rel.size = a["size"].as_u64().unwrap_or(0);
        } else if name == SUMS_NAME {
            rel.sums_asset_api_url = api;
        }
    }
    rel
}

fn get_release_json(cfg: &UpdateCfg, path: &str) -> Result<Value, String> {
    // UPDATE_API_BASE is only for testing against a local mock; default is the real GitHub API
    let base = std::env::var("UPDATE_API_BASE").ok().map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "https://api.github.com".to_string());
    let url = format!("{}/repos/{}/{}", base, cfg.repo, path);
    let mut resp = gh_get(&url, &cfg.token, "application/vnd.github+json")?;
    resp.body_mut().read_json().map_err(|e| e.to_string())
}

/// Fetch the latest published (non-draft, non-prerelease) release.
pub fn fetch_latest(cfg: &UpdateCfg) -> Result<Release, String> {
    let rel = parse_release(&get_release_json(cfg, "releases/latest")?);
    if rel.tag.is_empty() {
        return Err("รูปแบบ Release ไม่ถูกต้อง".into());
    }
    Ok(rel)
}

pub fn fetch_tag(cfg: &UpdateCfg, tag: &str) -> Result<Release, String> {
    if !tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) || tag.is_empty() {
        return Err("ชื่อ tag ไม่ถูกต้อง".into());
    }
    let rel = parse_release(&get_release_json(cfg, &format!("releases/tags/{}", tag))?);
    if rel.tag.is_empty() {
        return Err("ไม่พบ Release นี้".into());
    }
    Ok(rel)
}

/// Recent published releases that carry the server exe (for the "install a version" picker).
pub fn list_releases(cfg: &UpdateCfg) -> Result<Vec<Value>, String> {
    let v = get_release_json(cfg, "releases?per_page=20")?;
    let mut out = vec![];
    for r in v.as_array().cloned().unwrap_or_default() {
        if r["draft"].as_bool().unwrap_or(false) || r["prerelease"].as_bool().unwrap_or(false) {
            continue;
        }
        let rel = parse_release(&r);
        if rel.exe_asset_api_url.is_empty() || rel.sums_asset_api_url.is_empty() {
            continue;
        }
        let notes: String = rel.notes.chars().take(300).collect();
        out.push(json!({
            "tag": rel.tag, "version": rel.version, "publishedAt": rel.published, "notes": notes,
            "current": rel.version == APP_VERSION,
            "newer": is_newer(&rel.version, APP_VERSION),
        }));
    }
    Ok(out)
}

/// Check; returns Some(release) if newer than the running version.
pub fn check(cfg: &UpdateCfg) -> Result<Option<Release>, String> {
    if with_status(|s| s.updating) {
        return Err("กำลังอัปเดตอยู่".into());
    }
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

    // 2) download (with progress)
    log::info!("update: downloading {} ({})", rel.tag, ASSET_NAME);
    set_phase("downloading", &format!("กำลังดาวน์โหลด {}", rel.tag));
    set_progress(0, rel.size);
    let mut resp = gh_get(&rel.exe_asset_api_url, &cfg.token, "application/octet-stream").map_err(AppError)?;
    {
        let total = if rel.size > 0 { rel.size } else { resp.body().content_length().unwrap_or(0) };
        let mut out = std::fs::File::create(&new_path)?;
        let mut reader = resp.body_mut().as_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let (mut done, mut last) = (0u64, std::time::Instant::now());
        loop {
            let n = reader.read(&mut buf).map_err(|e| AppError(format!("download failed: {}", e)))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            done += n as u64;
            if last.elapsed() >= Duration::from_millis(150) {
                set_progress(done, total);
                last = std::time::Instant::now();
            }
        }
        out.flush()?;
        set_progress(done, total.max(done));
    }
    set_phase("verifying", "กำลังตรวจสอบความถูกต้องของไฟล์ (checksum)");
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
    set_phase("installing", "กำลังสำรองฐานข้อมูลและติดตั้ง");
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
    set_phase("restarting", "กำลังรีสตาร์ทระบบ...");
    std::thread::sleep(Duration::from_millis(2500)); // let the admin page see the "restarting" phase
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
    if with_status(|s| std::mem::replace(&mut s.updating, true)) {
        return Err(AppError("กำลังอัปเดตอยู่แล้ว".into()));
    }
    with_status(|s| {
        s.target = rel.version.clone();
        s.percent = 0;
    });
    let cfg = update_cfg();
    let r = download_and_swap(&cfg, rel, app);
    match r {
        Ok(_) => {
            // a manual / newer install clears any "skip this version" hold unless we went backwards
            let latest = with_status(|s| s.latest.clone());
            if is_newer(&latest, &rel.version) {
                let _ = std::fs::write(app.cfg.root.join("update.skip"), &latest);
            } else {
                let _ = std::fs::remove_file(app.cfg.root.join("update.skip"));
            }
            restart_self()
        }
        Err(e) => {
            with_status(|s| {
                s.updating = false;
                s.last_error = e.0.clone();
            });
            set_phase("error", &e.0);
            Err(e)
        }
    }
}

fn skipped_version(root: &Path) -> String {
    std::fs::read_to_string(root.join("update.skip")).unwrap_or_default().trim().to_string()
}

/// Previous exe kept for rollback: (path, version).
fn prev_exe(root: &Path) -> Option<(PathBuf, String)> {
    let exe = std::env::current_exe().ok()?;
    let old = sibling(&exe, ".old");
    if old.exists() {
        let from = std::fs::read_to_string(root.join("update.pending")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["from"].as_str().map(String::from));
        return Some((old, from.unwrap_or_else(|| "?".into())));
    }
    let prev = sibling(&exe, ".prev");
    if prev.exists() {
        let ver = std::fs::read_to_string(root.join("update.prev.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["version"].as_str().map(String::from));
        return Some((prev, ver.unwrap_or_else(|| "?".into())));
    }
    None
}

/// Swap back to the previous exe and restart.
pub fn rollback(app: &Arc<App>) -> R<()> {
    let (prev, ver) = prev_exe(&app.cfg.root).ok_or_else(|| AppError("ไม่มีเวอร์ชันก่อนหน้าให้ย้อนกลับ".into()))?;
    if with_status(|s| std::mem::replace(&mut s.updating, true)) {
        return Err(AppError("กำลังอัปเดตอยู่แล้ว".into()));
    }
    let res = (|| -> R<()> {
        set_phase("installing", &format!("กำลังย้อนกลับเป็น v{}", ver));
        with_status(|s| s.target = ver.clone());
        let _ = backup_before_update(app, &ver);
        let exe = exe_path()?;
        let bad = sibling(&exe, ".bad");
        let _ = std::fs::remove_file(&bad);
        std::fs::rename(&exe, &bad)?;
        if let Err(e) = std::fs::rename(&prev, &exe) {
            let _ = std::fs::rename(&bad, &exe);
            return Err(e.into());
        }
        // don't let auto-update immediately re-install the version we just left
        let _ = std::fs::write(app.cfg.root.join("update.skip"), APP_VERSION);
        let _ = std::fs::remove_file(app.cfg.root.join("update.pending"));
        let _ = std::fs::write(app.cfg.root.join("update.rollback.txt"), format!("manual rollback from v{} to v{} at {}", APP_VERSION, ver, chrono::Local::now()));
        Ok(())
    })();
    match res {
        Ok(()) => restart_self(),
        Err(e) => {
            with_status(|s| {
                s.updating = false;
                s.last_error = e.0.clone();
            });
            set_phase("error", &e.0);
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
    let v = v.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(90));
        let _ = std::fs::remove_file(&m);
        log::info!("update: v{} confirmed healthy", APP_VERSION);
        if let Ok(exe) = std::env::current_exe() {
            // keep the previous version for one-click rollback
            let old = sibling(&exe, ".old");
            let prev = sibling(&exe, ".prev");
            if old.exists() {
                let _ = std::fs::remove_file(&prev);
                if std::fs::rename(&old, &prev).is_ok() {
                    let _ = std::fs::write(m.with_file_name("update.prev.json"), json!({"version": v["from"]}).to_string());
                }
            }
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
                Ok(Some(rel)) if skipped_version(&app.cfg.root) == rel.version => {
                    log::info!("auto-update: v{} is on hold (rolled back / skipped) — not installing automatically", rel.version);
                }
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
        "getUpdateStatus" | "checkForUpdate" | "applyUpdateNow" | "listReleases" | "installRelease" | "rollbackUpdate" => Some(rpc(ctx, method, args)),
        _ => None,
    }
}

fn spawn_job(name: &'static str, f: impl FnOnce() -> R<()> + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600)); // answer the HTTP request first
        if let Err(e) = f() {
            log::warn!("{} failed: {}", name, e);
        }
    });
}

fn status_json(cfg: &UpdateCfg, root: &Path) -> Value {
    let s = with_status(|s| s.clone());
    let prev = prev_exe(root);
    json!({
        "status": "success",
        "currentVersion": APP_VERSION,
        "latestVersion": s.latest,
        "updateAvailable": s.update_available,
        "lastCheck": s.last_check,
        "lastError": s.last_error,
        "updating": s.updating,
        "phase": if s.phase.is_empty() { "idle".to_string() } else { s.phase.clone() },
        "message": s.message,
        "percent": s.percent,
        "doneBytes": s.done_bytes,
        "totalBytes": s.total_bytes,
        "target": s.target,
        "autoUpdate": cfg.enabled,
        "repo": cfg.repo,
        "checkEveryHours": cfg.interval_hours,
        "canRollback": prev.is_some(),
        "previousVersion": prev.map(|p| p.1).unwrap_or_default(),
        "heldVersion": skipped_version(root),
    })
}

fn rpc(ctx: &Ctx, method: &str, args: &[Value]) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = auth::require_admin_user(ctx, &conn, &arg_str(args, 0))? {
        return Ok(d);
    }
    drop(conn);
    let cfg = update_cfg();
    let root = ctx.app.cfg.root.clone();
    let busy = with_status(|s| s.updating);
    match method {
        "checkForUpdate" => {
            if !busy {
                set_phase("checking", "กำลังตรวจสอบเวอร์ชันใหม่");
                let r = check(&cfg);
                set_phase("idle", "");
                if let Err(e) = r {
                    return Ok(denied(&e));
                }
            }
        }
        "listReleases" => {
            return Ok(match list_releases(&cfg) {
                Ok(list) => json!({"status":"success","releases":list,"currentVersion":APP_VERSION}),
                Err(e) => denied(&e),
            });
        }
        "applyUpdateNow" => {
            if busy {
                return Ok(denied("กำลังอัปเดตอยู่แล้ว"));
            }
            return match check(&cfg) {
                Ok(Some(rel)) => {
                    let app = ctx.app.clone();
                    let tag = rel.tag.clone();
                    spawn_job("manual update", move || apply(&app, &rel));
                    Ok(json!({"status":"success","message":format!("เริ่มอัปเดตเป็น {}", tag)}))
                }
                Ok(None) => Ok(json!({"status":"success","message":"เป็นเวอร์ชันล่าสุดแล้ว","upToDate":true})),
                Err(e) => Ok(denied(&e)),
            };
        }
        "installRelease" => {
            if busy {
                return Ok(denied("กำลังอัปเดตอยู่แล้ว"));
            }
            let tag = arg_str(args, 1);
            let rel = match fetch_tag(&cfg, &tag) {
                Ok(r) => r,
                Err(e) => return Ok(denied(&e)),
            };
            if rel.version == APP_VERSION {
                return Ok(denied("เป็นเวอร์ชันที่ใช้อยู่แล้ว"));
            }
            if rel.exe_asset_api_url.is_empty() || rel.sums_asset_api_url.is_empty() {
                return Ok(denied("Release นี้ไม่มีไฟล์สำหรับติดตั้ง"));
            }
            let app = ctx.app.clone();
            let t = rel.tag.clone();
            spawn_job("install release", move || apply(&app, &rel));
            return Ok(json!({"status":"success","message":format!("เริ่มติดตั้ง {}", t)}));
        }
        "rollbackUpdate" => {
            if busy {
                return Ok(denied("กำลังอัปเดตอยู่แล้ว"));
            }
            let Some((_, ver)) = prev_exe(&root) else {
                return Ok(denied("ไม่มีเวอร์ชันก่อนหน้าให้ย้อนกลับ"));
            };
            let app = ctx.app.clone();
            spawn_job("rollback", move || rollback(&app));
            return Ok(json!({"status":"success","message":format!("เริ่มย้อนกลับเป็น v{}", ver)}));
        }
        _ => {}
    }
    Ok(status_json(&cfg, &root))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("2.10.0", "2.9.9"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("garbage", "1.0.0"));
    }
    #[test]
    fn sums() {
        let s = "ABC123  sam-server-windows-x64.exe\ndef456 *other.zip\n";
        assert_eq!(expected_hash(s, "sam-server-windows-x64.exe").as_deref(), Some("abc123"));
        assert_eq!(expected_hash(s, "other.zip").as_deref(), Some("def456"));
        assert_eq!(expected_hash(s, "nope"), None);
    }
}
