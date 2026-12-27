//! Port of backup.go (+ the auto-backup settings/scheduler that live in features.go).
//!
//! Design notes (differences from Go, all deliberate):
//! * Backup: Go zipped the raw `data.sqlite` file (ignoring the WAL). Here the database is first
//!   snapshotted with `VACUUM INTO` (a consistent read transaction, safe while the app is writing)
//!   and the snapshot is zipped under the name `data.sqlite`. `-wal`/`-shm` siblings are skipped.
//! * Restore: Go closed the DB pool, overwrote the file and reopened it. On Windows the r2d2 pool
//!   keeps file handles open, so instead the uploaded database is copied *into the live database*
//!   with SQLite's online backup API (`rusqlite::backup`) through one pooled connection. Other pooled
//!   connections see the new content transparently (schema cookie changes). The uploaded file is
//!   checked with `PRAGMA quick_check` first so a corrupt/non-SQLite file never touches live data.
//!   Uploads are replaced by deleting and re-copying the uploads folder, exactly like Go.
//! * A full backup whose DB / uploads live outside the app root (DATA_DIR set) still includes them.
use crate::auth;
use crate::error::{Res, R};
use crate::files::{content_disposition, json_response, read_form, session_ctx, stream_file, TempDir};
use crate::state::{App, Ctx};
use crate::util::*;
use axum::{
    extract::{Multipart, Query, State},
    http::HeaderMap,
    response::Response,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SETTING_AUTO_BACKUP_ENABLED: &str = "autoBackupEnabled";
const SETTING_AUTO_BACKUP_INTERVAL_HOURS: &str = "autoBackupIntervalHours";
const SETTING_AUTO_BACKUP_MODE: &str = "autoBackupMode";
const SETTING_AUTO_BACKUP_DEST_DIR: &str = "autoBackupDestDir";
const SETTING_AUTO_BACKUP_KEEP_COUNT: &str = "autoBackupKeepCount";
const SETTING_AUTO_BACKUP_LAST_RUN: &str = "autoBackupLastRun";

static RESTORE_MU: Mutex<()> = Mutex::new(());

fn backup_mode_label(mode: &str) -> &'static str {
    if mode == "data" {
        "เฉพาะข้อมูล"
    } else {
        "ทั้งโฟลเดอร์"
    }
}

fn format_backup_bytes(n: i64) -> String {
    if n < 1024 {
        format!("{} B", n)
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

// ---------------------------------------------------------------------------------------------
// path safety
// ---------------------------------------------------------------------------------------------

/// Lexical path cleaning (Go: filepath.Clean): drops `.`, resolves `..` against earlier segments.
pub fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Go: assertPathUnderRoot (lexical, case-insensitive, separator-aware).
pub fn assert_path_under_root(target: &Path, root: &Path) -> Result<(), String> {
    let t = clean_path(target);
    let r = clean_path(root);
    if t == r {
        return Ok(());
    }
    let sep = std::path::MAIN_SEPARATOR;
    let ts = format!("{}{}", t.to_string_lossy().to_lowercase(), sep);
    let rs = format!("{}{}", r.to_string_lossy().to_lowercase(), sep);
    if !ts.starts_with(&rs) {
        return Err("ไม่อนุญาต path นอกโฟลเดอร์แอป".into());
    }
    Ok(())
}

/// Resolves a user supplied folder (empty = `{root}/backups`, relative = under root) and verifies it.
fn resolve_folder(dir: &str, app_root: &Path) -> Result<PathBuf, String> {
    let dir = dir.trim();
    let p = if dir.is_empty() {
        app_root.join("backups")
    } else if Path::new(dir).is_absolute() {
        PathBuf::from(dir)
    } else {
        app_root.join(dir)
    };
    let p = clean_path(&p);
    assert_path_under_root(&p, app_root)?;
    Ok(p)
}

/// Go: resolveBackupDestDir
pub fn resolve_backup_dest_dir(dest_dir: &str, app_root: &Path) -> R<PathBuf> {
    let p = resolve_folder(dest_dir, app_root)?;
    std::fs::create_dir_all(&p).map_err(|e| format!("สร้างโฟลเดอร์ปลายทางไม่สำเร็จ: {}", e))?;
    Ok(p)
}

/// Go: filepath.Base on a user-supplied file name (both separators), plus extra hardening
/// (drive prefixes / `..` rejected by the caller).
fn base_name(s: &str) -> String {
    let t = s.trim_end_matches(['/', '\\']);
    if t.is_empty() {
        return if s.is_empty() { ".".into() } else { "/".into() };
    }
    t.rsplit(['/', '\\']).next().unwrap_or(".").to_string()
}

/// Maps a zip entry name to a path under `dest`; Err on traversal / absolute / drive-prefixed names.
pub fn safe_zip_target(dest: &Path, name: &str) -> Result<PathBuf, String> {
    let unsafe_err = || "ไฟล์ zip ไม่ปลอดภัย (path traversal)".to_string();
    let n = name.replace('\\', "/");
    if n.starts_with('/') || n.contains('\0') {
        return Err(unsafe_err());
    }
    let mut out = dest.to_path_buf();
    for seg in n.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            return Err(unsafe_err());
        }
        out.push(seg);
    }
    if !out.starts_with(dest) {
        return Err(unsafe_err());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// zip helpers
// ---------------------------------------------------------------------------------------------

fn zip_add_disk_file<W: Write + Seek>(zw: &mut zip::ZipWriter<W>, disk: &Path, zip_name: &str) -> R<i64> {
    let meta = std::fs::metadata(disk)?;
    if meta.is_dir() {
        return Err(format!("{} is a directory", disk.display()).into());
    }
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(meta.len() >= 0xFFFF_FFFF);
    zw.start_file(zip_name.replace('\\', "/"), opts)?;
    let mut f = std::fs::File::open(disk)?;
    Ok(std::io::copy(&mut f, zw)? as i64)
}

/// Consistent snapshot of the live database into `dest` (must not exist).
fn snapshot_db(conn: &Connection, dest: &Path) -> R<()> {
    let _ = std::fs::remove_file(dest);
    conn.execute("VACUUM INTO ?1", params![dest.to_string_lossy()])?;
    Ok(())
}

fn walk_files(dir: &Path, f: &mut dyn FnMut(&Path) -> R<()>) -> R<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let ft = e.file_type()?;
        if ft.is_dir() {
            walk_files(&p, f)?;
        } else if ft.is_file() {
            f(&p)?;
        } else if ft.is_symlink() {
            // follow symlinks to regular files only; never recurse into linked directories
            if std::fs::metadata(&p).map(|m| m.is_file()).unwrap_or(false) {
                f(&p)?;
            }
        }
    }
    Ok(())
}

fn abs_lower(p: &Path) -> String {
    std::path::absolute(p).map(|a| clean_path(&a)).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase()
}

// ---------------------------------------------------------------------------------------------
// backup
// ---------------------------------------------------------------------------------------------

/// Go: runBackup(opts) — opts: mode ("data"|"full"), destDir.
pub fn run_backup(app: &App, mode: &str, dest_dir: &str) -> R<Value> {
    let mode = match mode.trim().to_lowercase().as_str() {
        "full" => "full",
        _ => "data",
    };
    let app_root = app.cfg.root.clone();
    let backup_dir = resolve_backup_dest_dir(dest_dir, &app_root)?;
    let prefix = if mode == "full" { "pea-nexus-full" } else { "pea-nexus-data" };
    let name = format!("{}-{}.zip", prefix, chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let dest = backup_dir.join(&name);

    let conn = app.pool.get()?;
    let snap = backup_dir.join(format!(".pea-snapshot-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = build_zip(app, &conn, mode, &app_root, &dest, &snap);
    let _ = std::fs::remove_file(&snap);
    let (db_bytes, upload_count, upload_bytes, file_count) = match result {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            return Err(e);
        }
    };

    let msg = if mode == "data" {
        format!("สำรอง data.sqlite ({})", format_backup_bytes(db_bytes))
    } else {
        format!("สำรองทั้งโฟลเดอร์ {} ไฟล์ (DB + uploads {} ไฟล์)", file_count, upload_count)
    };
    let _ = backup_mode_label(mode);
    Ok(json!({
        "status": "success",
        "path": dest.to_string_lossy(),
        "folder": backup_dir.to_string_lossy(),
        "file": name,
        "format": "zip",
        "mode": mode,
        "dbIncluded": true,
        "dbBytes": db_bytes,
        "uploadFileCount": upload_count,
        "uploadBytes": upload_bytes,
        "fileCount": file_count,
        "message": msg,
    }))
}

/// Returns (dbBytes, uploadCount, uploadBytes, fileCount).
fn build_zip(app: &App, conn: &Connection, mode: &str, app_root: &Path, dest: &Path, snap: &Path) -> R<(i64, i64, i64, i64)> {
    let out = std::fs::File::create(dest)?;
    let mut zw = zip::ZipWriter::new(out);
    let (mut db_bytes, mut upload_count, mut upload_bytes, mut file_count) = (0i64, 0i64, 0i64, 0i64);
    snapshot_db(conn, snap).map_err(|e| format!("backup database: {}", e))?;

    if mode == "data" {
        db_bytes = zip_add_disk_file(&mut zw, snap, "data.sqlite").map_err(|e| format!("backup database: {}", e))?;
        file_count = 1;
    } else {
        let dest_l = abs_lower(dest);
        let snap_l = abs_lower(snap);
        let db_l = abs_lower(&app.cfg.db_path);
        let db_name = app.cfg.db_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let db_dir_l = app.cfg.db_path.parent().map(abs_lower).unwrap_or_default();
        let mut db_done = false;
        let mut walked_uploads = false;
        let upload_root = app.upload_root.read().map(|r| r.clone()).unwrap_or_default();
        let upload_root_l = abs_lower(&upload_root);

        let mut visit = |path: &Path| -> R<()> {
            let pl = abs_lower(path);
            if pl == dest_l || pl == snap_l {
                return Ok(());
            }
            let rel = path.strip_prefix(app_root).map_err(|e| e.to_string())?;
            let rel_slash = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            // live DB sidecars are replaced by the consistent snapshot
            if let Some(parent) = path.parent() {
                if abs_lower(parent) == db_dir_l {
                    let fname = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    if fname == format!("{}-wal", db_name) || fname == format!("{}-shm", db_name) || fname == format!("{}-journal", db_name) {
                        return Ok(());
                    }
                }
            }
            let n = if pl == db_l {
                db_done = true;
                zip_add_disk_file(&mut zw, snap, &rel_slash)?
            } else {
                zip_add_disk_file(&mut zw, path, &rel_slash)?
            };
            file_count += 1;
            if pl == db_l || rel_slash == "data.sqlite" || rel_slash.ends_with("/data.sqlite") {
                db_bytes = n;
            }
            if rel_slash.starts_with("uploads/") {
                upload_count += 1;
                upload_bytes += n;
                if abs_lower(&upload_root).as_str() == upload_root_l.as_str() {
                    walked_uploads = true;
                }
            }
            Ok(())
        };

        // top-level "backups" is skipped (Go: backupSkipTopDirs)
        let mut top: Vec<_> = std::fs::read_dir(app_root)?.collect::<Result<_, _>>()?;
        top.sort_by_key(|e| e.file_name());
        for e in top {
            let p = e.path();
            let ft = e.file_type()?;
            if e.file_name().to_string_lossy() == "backups" {
                continue;
            }
            if ft.is_dir() {
                walk_files(&p, &mut visit).map_err(|e| format!("backup folder: {}", e))?;
            } else if ft.is_file() || (ft.is_symlink() && std::fs::metadata(&p).map(|m| m.is_file()).unwrap_or(false)) {
                visit(&p).map_err(|e| format!("backup folder: {}", e))?;
            }
        }
        drop(visit);

        if !db_done {
            db_bytes = zip_add_disk_file(&mut zw, snap, "data.sqlite")?;
            file_count += 1;
        }
        // uploads kept outside the app root (DATA_DIR) are still part of a full backup
        let uploads_inside = upload_root.starts_with(app_root);
        if !uploads_inside && upload_root.is_dir() && !walked_uploads {
            let root = upload_root.clone();
            walk_files(&root, &mut |p: &Path| {
                let rel = p.strip_prefix(&root).map_err(|e| e.to_string())?;
                let name = format!("uploads/{}", rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
                let n = zip_add_disk_file(&mut zw, p, &name)?;
                file_count += 1;
                upload_count += 1;
                upload_bytes += n;
                Ok(())
            })?;
        }
    }
    let mut out = zw.finish()?;
    out.flush()?;
    Ok((db_bytes, upload_count, upload_bytes, file_count))
}

// ---------------------------------------------------------------------------------------------
// restore
// ---------------------------------------------------------------------------------------------

/// Go: extractZipToTemp — extracts into a new temp dir next to the zip; traversal => error.
fn extract_zip_to_temp(zip_path: &Path) -> R<TempDir> {
    let parent = zip_path.parent().unwrap_or(Path::new("."));
    let tmp = TempDir::create_in(parent, "pea-extract-")?;
    let mut ar = zip::ZipArchive::new(std::fs::File::open(zip_path)?)?;
    for i in 0..ar.len() {
        let mut f = ar.by_index(i)?;
        let target = safe_zip_target(&tmp.0, &f.name()?)?;
        if f.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(mode) = f.unix_mode() {
            if mode & 0o170000 == 0o120000 {
                return Err("ไฟล์ zip ไม่ปลอดภัย (symlink)".into());
            }
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut f, &mut out)?;
    }
    Ok(tmp)
}

/// Go: locateBackupPayload -> (db, uploads dir)
fn locate_backup_payload(root: &Path) -> R<(PathBuf, Option<PathBuf>)> {
    let mut db_src = None;
    let cand = root.join("data.sqlite");
    if cand.is_file() {
        db_src = Some(cand);
    }
    let up = root.join("uploads");
    let uploads_src = if up.is_dir() { Some(up) } else { None };
    if db_src.is_none() {
        let mut entries: Vec<_> = std::fs::read_dir(root)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(true) {
                continue;
            }
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.ends_with(".sqlite") || n.ends_with(".db") {
                db_src = Some(e.path());
                break;
            }
        }
    }
    match db_src {
        Some(d) => Ok((d, uploads_src)),
        None => Err("ไม่พบ data.sqlite ในไฟล์ backup".into()),
    }
}

fn copy_dir_tree(src: &Path, dst: &Path) -> R<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let ft = e.file_type()?;
        let to = dst.join(e.file_name());
        if ft.is_dir() {
            copy_dir_tree(&e.path(), &to)?;
        } else if ft.is_file() {
            std::fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

/// ตารางที่ฐานข้อมูลของ SAM ทุกรุ่นต้องมี (ใช้แยกไฟล์ของโปรแกรมอื่นออก)
const REQUIRED_TABLES: [&str; 6] = ["projects", "departments", "maintenance", "statuses", "users", "settings"];

/// Checks that an uploaded database (a temp copy) is a healthy SAM database with a usable admin account,
/// then upgrades it to the current schema. Everything that can fail does so before live data is touched.
fn check_incoming_db(path: &Path) -> R<Connection> {
    let mut head = [0u8; 16];
    let read = std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head));
    if read.is_err() || &head != b"SQLite format 3\0" {
        return Err("ไฟล์นี้ไม่ใช่ฐานข้อมูล SQLite".into());
    }
    let src = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("เปิดไฟล์ฐานข้อมูลไม่ได้: {}", e))?;
    let chk: String = src.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).map_err(|e| format!("ไฟล์ฐานข้อมูลไม่ถูกต้อง: {}", e))?;
    if chk != "ok" {
        return Err(format!("ไฟล์ฐานข้อมูลเสียหายหรือคัดลอกมาไม่ครบ: {}", chk).into());
    }
    let has_table = |t: &str| src.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?", params![t], |r| r.get::<_, i64>(0));
    for t in REQUIRED_TABLES {
        if has_table(t)? == 0 {
            return Err(format!("ไฟล์นี้ไม่ใช่ฐานข้อมูลของ SAM (ไม่มีตาราง {})", t).into());
        }
    }
    // SAM ไม่เคยใช้ trigger/view: ถ้ามีแปลว่าไฟล์ถูกแก้จากภายนอก และ trigger จะทำงานกับข้อมูลจริงได้
    let code: i64 = src.query_row("SELECT count(*) FROM sqlite_master WHERE type IN ('trigger','view')", [], |r| r.get(0))?;
    if code > 0 {
        return Err("ไฟล์นี้มี trigger/view ที่ SAM ไม่ได้สร้าง จึงไม่รับไฟล์".into());
    }
    let roles: Vec<String> = src
        .prepare("SELECT COALESCE(role,'') FROM users")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    if !roles.iter().any(|r| normalize_user_role(r) == "admin") {
        return Err("ไฟล์นี้ไม่มีบัญชีผู้ดูแลระบบ ถ้าใช้จะเข้าระบบไม่ได้".into());
    }
    src.execute_batch("PRAGMA foreign_keys=ON")?;
    crate::schema::init(&src).map_err(|e| format!("ปรับไฟล์เป็นรุ่นปัจจุบันไม่ได้: {}", e))?;
    Ok(src)
}

/// ตัวเลขสรุปให้ผู้ใช้เทียบก่อนยืนยันว่าไฟล์ใดใหม่กว่า
fn db_summary(conn: &Connection) -> R<Value> {
    let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0));
    let last: Option<String> = conn.query_row(
        "SELECT MAX(t) FROM (SELECT MAX(timestamp) t FROM audit_log
         UNION ALL SELECT MAX(timestamp) FROM logs WHERE action NOT IN ('LOGIN','BACKUP','SYSTEM'))",
        [],
        |r| r.get(0),
    )?;
    Ok(json!({
        "projects": n("SELECT count(*) FROM projects")?,
        "maintenance": n("SELECT count(*) FROM maintenance")?,
        "statuses": n("SELECT count(*) FROM statuses")?,
        "licenses": n("SELECT count(*) FROM project_licenses")?,
        "incidents": n("SELECT count(*) FROM project_incidents")?,
        "files": n("SELECT count(*) FROM project_file_meta")?,
        "users": n("SELECT count(*) FROM users")?,
        "lastChange": last.unwrap_or_default(),
    }))
}

struct Incoming {
    db: PathBuf,
    uploads: Option<PathBuf>,
    summary: Value,
    _extracted: Option<TempDir>,
}

/// Unpacks (zip) or takes (.sqlite/.db) an uploaded backup and validates its database.
fn open_incoming(backup_path: &Path) -> R<Incoming> {
    let ext = backup_path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (db, uploads, extracted) = match ext.as_str() {
        "zip" => {
            let tmp = extract_zip_to_temp(backup_path).map_err(|e| format!("เปิดไฟล์ zip ไม่ได้: {}", e))?;
            let (db, uploads) = locate_backup_payload(&tmp.0)?;
            (db, uploads, Some(tmp))
        }
        "sqlite" | "db" => (backup_path.to_path_buf(), None, None),
        _ => return Err("รองรับเฉพาะไฟล์ .zip, .sqlite หรือ .db".into()),
    };
    let conn = check_incoming_db(&db)?;
    let summary = db_summary(&conn)?;
    Ok(Incoming { db, uploads, summary, _extracted: extracted })
}

/// เทียบไฟล์กับข้อมูลปัจจุบันโดยไม่เขียนอะไร
fn inspect_backup_file(app: &App, backup_path: &Path) -> R<Value> {
    let inc = open_incoming(backup_path)?;
    let current = db_summary(&*app.pool.get()?)?;
    Ok(json!({"status":"success","file":inc.summary,"current":current,"hasUploads":inc.uploads.is_some()}))
}

/// Copies `src_db` over the live database via the SQLite online backup API.
fn restore_db_into_live(live: &mut Connection, src_db: &Path) -> R<()> {
    let src = Connection::open_with_flags(src_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("เปิดไฟล์ฐานข้อมูลสำรองไม่ได้: {}", e))?;
    let chk: String = src
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(|e| format!("ไฟล์ฐานข้อมูลสำรองไม่ถูกต้อง: {}", e))?;
    if chk != "ok" {
        return Err(format!("ไฟล์ฐานข้อมูลสำรองเสียหาย: {}", chk).into());
    }
    let bk = rusqlite::backup::Backup::new(&src, live).map_err(|e| format!("restore database: {}", e))?;
    bk.run_to_completion(256, Duration::from_millis(5), None).map_err(|e| format!("restore database: {}", e))?;
    Ok(())
}

/// Go: applyBackupFile
pub fn apply_backup_file(app: &Arc<App>, backup_path: &Path, user_name: &str) -> R<Value> {
    let _g = RESTORE_MU.lock().unwrap_or_else(|p| p.into_inner());
    // validate and upgrade the copy before anything is touched
    let inc = open_incoming(backup_path)?;
    let (db_src, uploads_src) = (&inc.db, &inc.uploads);

    let previous = run_backup(app, "full", "").map_err(|e| format!("สำรองข้อมูลปัจจุบันก่อนกู้คืนไม่สำเร็จ: {}", e))?;

    let mut conn = app.pool.get()?;
    restore_db_into_live(&mut conn, db_src)?;
    if let Some(up) = uploads_src {
        let root = app.upload_root.read().map(|r| r.clone()).unwrap_or_default();
        if root.as_os_str().is_empty() {
            return Err("clear uploads: upload root not set".into());
        }
        match std::fs::remove_dir_all(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("clear uploads: {}", e).into()),
        }
        copy_dir_tree(up, &root).map_err(|e| format!("restore uploads: {}", e))?;
    }
    // older backups may predate newer tables/columns: bring the schema up to date (idempotent)
    if let Err(e) = crate::schema::init(&conn) {
        log::warn!("schema init after restore: {}", e);
    }
    auth::log_action(&conn, "BACKUP", "กู้คืนข้อมูลจาก backup", user_name);
    let msg = if uploads_src.is_some() { "กู้คืนข้อมูลสำเร็จ (data.sqlite + uploads)" } else { "กู้คืนข้อมูลสำเร็จ (data.sqlite)" };
    Ok(json!({"status":"success","message":msg,"reload":true,"previousBackup":previous["file"]}))
}

// ---------------------------------------------------------------------------------------------
// settings + scheduler (features.go)
// ---------------------------------------------------------------------------------------------

fn read_setting(conn: &Connection, key: &str, fallback: &str) -> String {
    match conn.query_row("SELECT value FROM settings WHERE key=?", params![key], |r| r.get::<_, String>(0)) {
        Ok(v) if !v.trim().is_empty() => v,
        _ => fallback.to_string(),
    }
}

fn write_setting(conn: &Connection, key: &str, value: &str) -> R<()> {
    conn.execute("INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
    Ok(())
}

fn parse_int_default(s: &str, def: i64) -> i64 {
    match s.trim().parse::<i64>() {
        Ok(n) if n > 0 => n,
        _ => def,
    }
}

fn get_auto_backup_settings(ctx: &Ctx, conn: &Connection, user_name: &str) -> Res {
    if let Err(d) = auth::require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    Ok(json!({
        "status": "success",
        "enabled": read_setting(conn, SETTING_AUTO_BACKUP_ENABLED, "false") == "true",
        "intervalHours": parse_int_default(&read_setting(conn, SETTING_AUTO_BACKUP_INTERVAL_HOURS, "24"), 24),
        "mode": read_setting(conn, SETTING_AUTO_BACKUP_MODE, "data"),
        "destDir": read_setting(conn, SETTING_AUTO_BACKUP_DEST_DIR, ""),
        "keepCount": parse_int_default(&read_setting(conn, SETTING_AUTO_BACKUP_KEEP_COUNT, "14"), 14),
        "lastRun": read_setting(conn, SETTING_AUTO_BACKUP_LAST_RUN, ""),
    }))
}

fn update_auto_backup_settings(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    if let Err(d) = auth::require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    let enabled = matches!(data.get("enabled"), Some(Value::Bool(true)));
    let interval = parse_int_default(&data.get("intervalHours").map(to_string).unwrap_or_default(), 24).clamp(1, 168);
    let mode = if data.get("mode").map(|v| to_string(v).trim().to_lowercase()).unwrap_or_default() == "full" { "full" } else { "data" };
    let dest_dir = data.get("destDir").map(|v| to_string(v).trim().to_string()).unwrap_or_default();
    let keep = parse_int_default(&data.get("keepCount").map(to_string).unwrap_or_default(), 14).clamp(1, 365);
    write_setting(conn, SETTING_AUTO_BACKUP_ENABLED, if enabled { "true" } else { "false" })?;
    write_setting(conn, SETTING_AUTO_BACKUP_INTERVAL_HOURS, &interval.to_string())?;
    write_setting(conn, SETTING_AUTO_BACKUP_MODE, mode)?;
    write_setting(conn, SETTING_AUTO_BACKUP_DEST_DIR, &dest_dir)?;
    write_setting(conn, SETTING_AUTO_BACKUP_KEEP_COUNT, &keep.to_string())?;
    auth::log_audit_record(conn, user_name, "SETTINGS", "autoBackup", "UPDATE", &format!("enabled={} interval={}h keep={}", enabled, interval, keep));
    Ok(ok_status())
}

/// Go: pruneOldBackups — keeps the newest `keep` `pea-nexus-*.zip` files.
pub fn prune_old_backups(dir: &Path, keep: usize) -> R<()> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = vec![];
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if e.file_type().map(|t| t.is_dir()).unwrap_or(true) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("pea-nexus-") || !name.to_lowercase().ends_with(".zip") {
            continue;
        }
        if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
            files.push((m, e.path()));
        }
    }
    if files.len() <= keep {
        return Ok(());
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

/// Go: runAutoBackupIfDue
pub fn run_auto_backup_if_due(app: &Arc<App>) {
    let Ok(conn) = app.pool.get() else { return };
    if read_setting(&conn, SETTING_AUTO_BACKUP_ENABLED, "false") != "true" {
        return;
    }
    let interval_h = parse_int_default(&read_setting(&conn, SETTING_AUTO_BACKUP_INTERVAL_HOURS, "24"), 24);
    let last_run = read_setting(&conn, SETTING_AUTO_BACKUP_LAST_RUN, "");
    if !last_run.is_empty() {
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(&last_run) {
            let elapsed = chrono::Local::now().signed_duration_since(t);
            if elapsed < chrono::Duration::hours(interval_h) {
                return;
            }
        }
    }
    let mode = read_setting(&conn, SETTING_AUTO_BACKUP_MODE, "data");
    let dest_dir = read_setting(&conn, SETTING_AUTO_BACKUP_DEST_DIR, "");
    let keep = parse_int_default(&read_setting(&conn, SETTING_AUTO_BACKUP_KEEP_COUNT, "14"), 14);
    drop(conn);

    let res = match run_backup(app, &mode, &dest_dir) {
        Ok(v) => v,
        Err(e) => {
            log::error!("auto backup failed: {}", e);
            return;
        }
    };
    let Ok(conn) = app.pool.get() else { return };
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let _ = write_setting(&conn, SETTING_AUTO_BACKUP_LAST_RUN, &now);
    auth::log_action(&conn, "BACKUP", &format!("สำรองอัตโนมัติ: {}", to_string(&res["message"])), "SYSTEM");
    if let Ok(dir) = resolve_backup_dest_dir(&dest_dir, &app.cfg.root) {
        if let Err(e) = prune_old_backups(&dir, keep as usize) {
            log::warn!("auto backup prune: {}", e);
        }
    }
    log::info!("auto backup OK: {}", to_string(&res["file"]));
}

/// Go: startAutoBackupScheduler — checks every 5 minutes on a background thread.
pub fn start_scheduler(app: Arc<App>) {
    let _ = std::thread::Builder::new().name("auto-backup".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(300));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_auto_backup_if_due(&app)));
    });
}

// ---------------------------------------------------------------------------------------------
// RPC
// ---------------------------------------------------------------------------------------------

fn open_backup_folder(ctx: &Ctx, conn: &Connection, user_name: &str, folder_path: &str) -> Res {
    if let Err(d) = auth::require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    let root = &ctx.app.cfg.root;
    let folder = match resolve_folder(folder_path, root) {
        Ok(f) => f,
        Err(m) => return Ok(denied(&m)),
    };
    if !folder.is_dir() {
        return Ok(denied(&format!("ไม่พบโฟลเดอร์: {}", folder.display())));
    }
    if cfg!(windows) {
        if let Err(e) = std::process::Command::new("explorer.exe").arg(&folder).spawn() {
            return Ok(denied(&e.to_string()));
        }
    } else {
        return Ok(denied("เปิดโฟลเดอร์รองรับบน Windows เท่านั้น"));
    }
    Ok(json!({"status":"success","path":folder.to_string_lossy()}))
}

/// ไฟล์สำรองที่เก็บไว้บนเซิร์ฟเวอร์ ใหม่ -> เก่า (ดาวน์โหลดผ่าน /backup/download)
fn list_backups(ctx: &Ctx, conn: &Connection, user_name: &str, folder: &str) -> Res {
    if let Err(d) = auth::require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    let folder = match resolve_folder(folder, &ctx.app.cfg.root) {
        Ok(f) => f,
        Err(m) => return Ok(denied(&m)),
    };
    let mut files: Vec<(std::time::SystemTime, String, u64)> = vec![];
    for e in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("pea-nexus-") || !name.to_lowercase().ends_with(".zip") {
            continue;
        }
        if let Ok(m) = e.metadata() {
            if m.is_file() {
                files.push((m.modified().unwrap_or(std::time::UNIX_EPOCH), name, m.len()));
            }
        }
    }
    files.sort_by(|a, b| b.cmp(a));
    let items: Vec<Value> = files
        .into_iter()
        .map(|(t, name, size)| json!({"file": name, "size": size, "modified": chrono::DateTime::<chrono::Local>::from(t).to_rfc3339()}))
        .collect();
    Ok(json!({"status":"success","folder":folder.to_string_lossy(),"items":items}))
}

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "createDatabaseBackup" | "listBackups" | "openBackupFolder" | "getAutoBackupSettings" | "updateAutoBackupSettings" => {}
        _ => return None,
    }
    let run = || -> Res {
        let conn = ctx.db()?;
        match method {
            "createDatabaseBackup" => {
                if args.is_empty() {
                    return Err("expected at least 1 arg".into());
                }
                if let Err(d) = auth::require_admin_user(ctx, &conn, &arg_str(args, 0))? {
                    return Ok(d);
                }
                let opts = arg_map(args, 1);
                let mode = opts.get("mode").and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or_else(|| "data".into());
                let dest = opts.get("destDir").and_then(|v| v.as_str()).unwrap_or("").to_string();
                drop(conn);
                let res = run_backup(&ctx.app, &mode, &dest)?;
                auth::log_action(&*ctx.db()?, "BACKUP", &to_string(&res["message"]), &arg_str(args, 0));
                Ok(res)
            }
            "listBackups" => list_backups(ctx, &conn, &arg_str(args, 0), &arg_str(args, 1)),
            "openBackupFolder" => open_backup_folder(ctx, &conn, &arg_str(args, 0), &arg_str(args, 1)),
            "getAutoBackupSettings" => get_auto_backup_settings(ctx, &conn, &arg_str(args, 0)),
            _ => update_auto_backup_settings(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1)),
        }
    };
    Some(run())
}

// ---------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------

/// Go: handleBackupRestore (POST /backup/restore, multipart: file, userName)
pub async fn restore(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, mp: Multipart) -> Response {
    receive_backup(app, headers, q, mp, |app, path, user, _| apply_backup_file(app, path, user)).await
}

/// POST /backup/inspect (same form as restore): validates the file and compares it with live data; writes nothing.
pub async fn inspect(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, mp: Multipart) -> Response {
    receive_backup(app, headers, q, mp, |app, path, _, _| inspect_backup_file(app, path)).await
}

/// POST /backup/merge-plan: เทียบทีละรายการ ไม่เขียนอะไร
pub async fn merge_plan(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, mp: Multipart) -> Response {
    receive_backup(app, headers, q, mp, |app, path, _, _| {
        let inc = open_incoming(path)?;
        crate::merge::plan(&*app.pool.get()?, &Connection::open(&inc.db)?, inc.uploads.as_deref())
    })
    .await
}

/// POST /backup/merge: ฟอร์มเดิม + `choices` (JSON {คีย์: "here"|"file"})
pub async fn merge(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, mp: Multipart) -> Response {
    receive_backup(app, headers, q, mp, merge_backup_file).await
}

fn merge_backup_file(app: &Arc<App>, backup_path: &Path, user_name: &str, form: &HashMap<String, String>) -> R<Value> {
    let _g = RESTORE_MU.lock().unwrap_or_else(|p| p.into_inner());
    let choices: JMap = serde_json::from_str(form.get("choices").map(|s| s.as_str()).unwrap_or("{}")).map_err(|_| "รายการที่เลือกไม่ถูกต้อง")?;
    let inc = open_incoming(backup_path)?;
    let src = Connection::open(&inc.db)?;
    let uploads = app.upload_root.read().map(|r| r.clone()).unwrap_or_default();
    // การรวมไม่ลบหรือทับไฟล์แนบ จึงสำรองเฉพาะฐานข้อมูลก็ย้อนกลับได้
    let previous = run_backup(app, "data", "").map_err(|e| format!("สำรองข้อมูลปัจจุบันก่อนรวมไม่สำเร็จ: {}", e))?;
    let mut conn = app.pool.get()?;
    let m = crate::merge::apply(&mut conn, &src, inc.uploads.as_deref(), &uploads, &choices, user_name)?;
    for (pid, dept) in &m.moved {
        if let Err(e) = crate::files::on_project_department_changed(&conn, pid, dept, user_name) {
            log::warn!("relocate project dept {}: {}", pid, e);
        }
    }
    let msg = format!("เพิ่มใหม่ {} รายการ · ใช้จากไฟล์ {} · คงของเดิม {}", m.added, m.replaced, m.kept);
    auth::log_action(&conn, "BACKUP", &format!("รวมข้อมูลจากไฟล์: {}", msg), user_name);
    Ok(json!({"status":"success","message":msg,"added":m.added,"replaced":m.replaced,"kept":m.kept,"previousBackup":previous["file"]}))
}

async fn receive_backup(app: Arc<App>, headers: HeaderMap, q: HashMap<String, String>, mp: Multipart, action: fn(&Arc<App>, &Path, &str, &HashMap<String, String>) -> R<Value>) -> Response {
    let parent = app.cfg.db_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| app.cfg.data_dir.clone());
    let Ok(tmp) = TempDir::create_in(&parent, "pea-restore-") else {
        return json_response(500, json!({"status":"error","message":"สร้างโฟลเดอร์ชั่วคราวไม่สำเร็จ"}));
    };
    let Ok((form, files)) = read_form(mp, &tmp.0).await else {
        return json_response(400, json!({"status":"error","message":"อ่านฟอร์มไม่สำเร็จ"}));
    };
    let ctx = session_ctx(app, &headers, &q, &form);
    let user_name = form.get("userName").or_else(|| q.get("userName")).map(|s| s.trim().to_string()).unwrap_or_default();
    let res = tokio::task::spawn_blocking(move || -> (u16, Value) {
        let _keep = tmp.0.clone();
        let conn = match ctx.db() {
            Ok(c) => c,
            Err(e) => return (500, json!({"status":"error","message":e.0})),
        };
        match auth::require_admin_user(&ctx, &conn, &user_name) {
            Err(e) => return (500, json!({"status":"error","message":e.0})),
            Ok(Err(d)) => return (403, d),
            Ok(Ok(_)) => {}
        }
        drop(conn);
        let Some(f) = files.into_iter().find(|f| f.field == "file") else {
            return (400, json!({"status":"error","message":"กรุณาเลือกไฟล์ backup"}));
        };
        let ext = Path::new(&f.file_name).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        let upload_path = f.path.with_file_name(format!("upload{}", ext));
        if let Err(e) = std::fs::rename(&f.path, &upload_path) {
            return (500, json!({"status":"error","message":e.to_string()}));
        }
        match action(&ctx.app, &upload_path, &user_name, &form) {
            Ok(v) => (200, v),
            Err(e) => (500, json!({"status":"error","message":e.0})),
        }
    })
    .await;
    match res {
        Ok((c, v)) => json_response(c, v),
        Err(_) => json_response(500, json!({"status":"error","message":"internal error"})),
    }
}

/// Go: handleBackupDownload (GET /backup/download?userName=&file=&folder=)
pub async fn download(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let g = |k: &str| q.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let (user_name, file_arg, folder_arg) = (g("userName"), g("file"), g("folder"));
    let ctx = session_ctx(app, &headers, &q, &HashMap::new());
    let res = tokio::task::spawn_blocking(move || -> Result<(PathBuf, String), (u16, Value)> {
        let conn = ctx.db().map_err(|e| (500, json!({"status":"error","message":e.0})))?;
        match auth::require_admin_user(&ctx, &conn, &user_name) {
            Err(e) => return Err((500, json!({"status":"error","message":e.0}))),
            Ok(Err(d)) => return Err((403, d)),
            Ok(Ok(_)) => {}
        }
        resolve_download_target(&ctx.app.cfg.root, &file_arg, &folder_arg)
    })
    .await;
    match res {
        Ok(Ok((path, name))) => stream_file(&path, "application/zip", content_disposition("attachment", &name)).await,
        Ok(Err((c, v))) => json_response(c, v),
        Err(_) => json_response(500, json!({"status":"error","message":"internal error"})),
    }
}

/// Validates `file`/`folder` query values for /backup/download; returns (full path, file name).
fn resolve_download_target(app_root: &Path, file_arg: &str, folder_arg: &str) -> Result<(PathBuf, String), (u16, Value)> {
    let bad = |c: u16, m: &str| (c, json!({"status":"error","message":m}));
    let file_name = base_name(file_arg.trim());
    if file_name.is_empty() || file_name == "." || file_name.contains("..") || file_name.contains([':', '\0']) {
        return Err(bad(400, "ชื่อไฟล์ไม่ถูกต้อง"));
    }
    let folder = resolve_folder(folder_arg, app_root).map_err(|m| bad(400, &m))?;
    let full = folder.join(&file_name);
    if clean_path(&full).parent().map(clean_path) != Some(folder.clone()) {
        return Err(bad(400, "path ไม่ถูกต้อง"));
    }
    match std::fs::metadata(&full) {
        Ok(m) if !m.is_dir() => Ok((full, file_name)),
        _ => Err(bad(404, "ไม่พบไฟล์")),
    }
}

// ---------------------------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn test_app(dir: &Path) -> Arc<App> {
        let cfg = Config {
            bind_addr: "127.0.0.1".into(),
            port: "0".into(),
            root: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            db_path: dir.join("data.sqlite"),
        };
        let pool = crate::db::open_pool(&cfg.db_path).unwrap();
        Arc::new(App { cfg, pool, upload_root: std::sync::RwLock::new(dir.join("uploads")), started_at: std::time::Instant::now() })
    }

    fn zip_names(p: &Path) -> Vec<String> {
        let mut ar = zip::ZipArchive::new(std::fs::File::open(p).unwrap()).unwrap();
        (0..ar.len()).map(|i| ar.by_index(i).unwrap().name().unwrap().to_string()).collect()
    }

    #[test]
    fn under_root_checks() {
        let root = Path::new("C:\\app");
        assert!(assert_path_under_root(Path::new("C:\\app"), root).is_ok());
        assert!(assert_path_under_root(Path::new("C:\\app\\backups"), root).is_ok());
        assert!(assert_path_under_root(Path::new("C:\\APP\\Backups"), root).is_ok());
        assert!(assert_path_under_root(Path::new("C:\\app\\..\\other"), root).is_err());
        assert!(assert_path_under_root(Path::new("C:\\app\\backups\\..\\..\\etc"), root).is_err());
        assert!(assert_path_under_root(Path::new("C:\\application"), root).is_err());
        assert!(assert_path_under_root(Path::new("D:\\app"), root).is_err());
    }

    #[test]
    fn download_target_rules() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        std::fs::create_dir_all(root.join("backups")).unwrap();
        std::fs::write(root.join("backups").join("a.zip"), b"zip").unwrap();
        std::fs::write(root.join("secret.txt"), b"s").unwrap();
        let ok = resolve_download_target(root, "a.zip", "").unwrap();
        assert_eq!(ok.1, "a.zip");
        // folder escape
        assert_eq!(resolve_download_target(root, "a.zip", "..").unwrap_err().0, 400);
        assert_eq!(resolve_download_target(root, "a.zip", "backups/../..").unwrap_err().0, 400);
        let outside = td.path().parent().unwrap().to_string_lossy().to_string();
        assert_eq!(resolve_download_target(root, "a.zip", &outside).unwrap_err().0, 400);
        // file name tricks are reduced to a base name or rejected
        assert_eq!(resolve_download_target(root, "../secret.txt", "").unwrap_err().0, 404); // base = secret.txt, not in backups/
        assert_eq!(resolve_download_target(root, "..", "").unwrap_err().0, 400);
        assert_eq!(resolve_download_target(root, "C:evil.zip", "").unwrap_err().0, 400);
        assert_eq!(resolve_download_target(root, "", "").unwrap_err().0, 400);
        assert_eq!(resolve_download_target(root, "missing.zip", "").unwrap_err().0, 404);
        assert_eq!(resolve_download_target(root, "backups", "").unwrap_err().0, 404);
    }

    #[test]
    fn zip_slip_rejected() {
        let dest = Path::new("C:\\tmp\\x");
        assert!(safe_zip_target(dest, "data.sqlite").is_ok());
        assert!(safe_zip_target(dest, "uploads/a/b.txt").is_ok());
        for bad in ["../evil.txt", "a/../../evil", "/abs/evil", "C:/evil", "C:\\evil", "a\\..\\..\\evil", "a/C:/x"] {
            assert!(safe_zip_target(dest, bad).is_err(), "{bad} accepted");
        }
    }

    #[test]
    fn malicious_zip_fails_restore() {
        let td = tempfile::tempdir().unwrap();
        let zp = td.path().join("evil.zip");
        {
            let mut zw = zip::ZipWriter::new(std::fs::File::create(&zp).unwrap());
            zw.start_file("../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(b"x").unwrap();
            zw.finish().unwrap();
        }
        assert!(extract_zip_to_temp(&zp).is_err());
        assert!(!td.path().parent().unwrap().join("evil.txt").exists());
    }

    fn make_data(app: &App) {
        let c = app.pool.get().unwrap();
        crate::schema::init(&c).unwrap();
        c.execute_batch("CREATE TABLE IF NOT EXISTS t(v TEXT); DELETE FROM t; INSERT INTO t VALUES('original');").unwrap();
        let up = app.upload_root.read().unwrap().clone();
        std::fs::create_dir_all(up.join("D/P")).unwrap();
        std::fs::write(up.join("D/P/file.txt"), b"original-file").unwrap();
    }

    #[test]
    fn data_backup_zip_round_trip_and_restore() {
        let td = tempfile::tempdir().unwrap();
        let app = test_app(td.path());
        make_data(&app);

        let r = run_backup(&app, "data", "").unwrap();
        assert_eq!(r["status"], "success");
        let zp = PathBuf::from(r["path"].as_str().unwrap());
        assert!(zp.starts_with(td.path().join("backups")));
        assert_eq!(zip_names(&zp), vec!["data.sqlite"]);
        // snapshot temp must be cleaned up
        let leftovers: Vec<_> = std::fs::read_dir(td.path().join("backups")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert!(leftovers.iter().all(|n| !n.contains("snapshot")), "{leftovers:?}");

        // mutate live DB, restore from the zip, original value must return
        {
            let c = app.pool.get().unwrap();
            c.execute("UPDATE t SET v='changed'", []).unwrap();
            c.execute("INSERT INTO t VALUES('extra')", []).unwrap();
        }
        let res = apply_backup_file(&app, &zp, "admin").unwrap();
        assert_eq!(res["status"], "success");
        assert_eq!(res["reload"], true);
        let c = app.pool.get().unwrap();
        let vals: Vec<String> = c.prepare("SELECT v FROM t").unwrap().query_map([], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(vals, vec!["original"]);
        // other pooled connections see it too
        let c2 = app.pool.get().unwrap();
        assert_eq!(c2.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        // pre-restore full backup was taken
        let n_full = std::fs::read_dir(td.path().join("backups")).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("pea-nexus-full")).count();
        assert_eq!(n_full, 1);
    }

    #[test]
    fn full_backup_round_trip_restores_uploads() {
        let td = tempfile::tempdir().unwrap();
        let app = test_app(td.path());
        make_data(&app);
        std::fs::create_dir_all(td.path().join("backups")).unwrap();
        std::fs::write(td.path().join("backups").join("old.zip"), b"x").unwrap();

        let r = run_backup(&app, "full", "").unwrap();
        let zp = PathBuf::from(r["path"].as_str().unwrap());
        let names = zip_names(&zp);
        assert!(names.contains(&"data.sqlite".to_string()), "{names:?}");
        assert!(names.contains(&"uploads/D/P/file.txt".to_string()), "{names:?}");
        assert!(names.iter().all(|n| !n.starts_with("backups/")), "{names:?}");
        assert!(names.iter().all(|n| !n.ends_with("-wal") && !n.ends_with("-shm")), "{names:?}");
        assert_eq!(r["uploadFileCount"], 1);

        // change uploads + db, then restore
        let up = app.upload_root.read().unwrap().clone();
        std::fs::write(up.join("D/P/file.txt"), b"changed").unwrap();
        std::fs::write(up.join("D/P/new.txt"), b"new").unwrap();
        app.pool.get().unwrap().execute("UPDATE t SET v='changed'", []).unwrap();
        apply_backup_file(&app, &zp, "admin").unwrap();
        assert_eq!(std::fs::read(up.join("D/P/file.txt")).unwrap(), b"original-file");
        assert!(!up.join("D/P/new.txt").exists());
        let v: String = app.pool.get().unwrap().query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "original");
    }

    #[test]
    fn restore_rejects_garbage_without_touching_data() {
        let td = tempfile::tempdir().unwrap();
        let app = test_app(td.path());
        make_data(&app);
        let sub = td.path().join("incoming");
        std::fs::create_dir_all(&sub).unwrap();
        let bad = sub.join("x.sqlite");
        std::fs::write(&bad, b"this is not a database at all, just text").unwrap();
        assert!(apply_backup_file(&app, &bad, "admin").is_err());
        let bad2 = sub.join("x.txt");
        std::fs::write(&bad2, b"x").unwrap();
        assert!(apply_backup_file(&app, &bad2, "admin").is_err());
        let v: String = app.pool.get().unwrap().query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "original");
    }

    #[test]
    fn dest_dir_must_stay_under_root() {
        let td = tempfile::tempdir().unwrap();
        assert!(resolve_backup_dest_dir("../outside", td.path()).is_err());
        assert!(resolve_backup_dest_dir("sub/dir", td.path()).unwrap().is_dir());
    }

    #[test]
    fn prune_keeps_newest() {
        let td = tempfile::tempdir().unwrap();
        for i in 0..5 {
            let p = td.path().join(format!("pea-nexus-data-{i}.zip"));
            std::fs::write(&p, b"x").unwrap();
            let t = std::time::SystemTime::now() - Duration::from_secs(1000 - i * 100);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        }
        std::fs::write(td.path().join("keep-me.txt"), b"x").unwrap();
        prune_old_backups(td.path(), 2).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(td.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        left.sort();
        assert_eq!(left, vec!["keep-me.txt", "pea-nexus-data-3.zip", "pea-nexus-data-4.zip"]);
    }

    #[test]
    fn auto_backup_runs_when_due() {
        let td = tempfile::tempdir().unwrap();
        let app = test_app(td.path());
        make_data(&app);
        {
            let c = app.pool.get().unwrap();
            write_setting(&c, SETTING_AUTO_BACKUP_ENABLED, "true").unwrap();
        }
        run_auto_backup_if_due(&app);
        let c = app.pool.get().unwrap();
        assert!(!read_setting(&c, SETTING_AUTO_BACKUP_LAST_RUN, "").is_empty());
        assert_eq!(std::fs::read_dir(td.path().join("backups")).unwrap().count(), 1);
        drop(c);
        run_auto_backup_if_due(&app); // not due again
        assert_eq!(std::fs::read_dir(td.path().join("backups")).unwrap().count(), 1);
    }

    /// Smoke test against a COPY of the real data.sqlite (skipped when it is not present).
    #[test]
    fn real_database_copy_backup_and_restore() {
        let orig = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data.sqlite");
        if !orig.exists() {
            return;
        }
        let td = tempfile::tempdir().unwrap();
        std::fs::copy(&orig, td.path().join("data.sqlite")).unwrap();
        let app = test_app(td.path());
        let count = |a: &App| -> i64 { a.pool.get().unwrap().query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0)).unwrap() };
        let before = count(&app);
        let r = run_backup(&app, "data", "").unwrap();
        let zp = PathBuf::from(r["path"].as_str().unwrap());
        assert!(r["dbBytes"].as_i64().unwrap() > 0);
        apply_backup_file(&app, &zp, "admin").unwrap();
        assert_eq!(count(&app), before);
        let ok: String = app.pool.get().unwrap().query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(ok, "ok");
    }
}
