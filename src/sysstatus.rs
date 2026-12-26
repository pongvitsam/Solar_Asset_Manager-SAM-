//! Port of main.go getSystemStatus + helpers (dirSizeBytes, formatByteSize, formatUptime) and disk_free_*.go.
use crate::auth::{get_user_record, require_valid_session};
use crate::error::Res;
use crate::state::Ctx;
use crate::util::*;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "getSystemStatus" => Some(get_system_status(ctx, &arg_str(args, 0))),
        "stopServer" => Some(stop_server(ctx, &arg_str(args, 0))),
        _ => None,
    }
}

/// หยุดเซิร์ฟเวอร์ (admin) — service รายงาน Stopped ด้วยรหัส 0 จึงไม่ถูก Windows เปิดกลับเอง
fn stop_server(ctx: &Ctx, user_name: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = crate::auth::require_admin_user(ctx, &conn, user_name)? {
        return Ok(d);
    }
    crate::auth::log_action(&conn, "หยุดเซิร์ฟเวอร์", "ผู้ดูแลระบบสั่งหยุดเซิร์ฟเวอร์จากหน้าเว็บ", user_name);
    // หน่วงเล็กน้อยให้คำตอบนี้ถึงเบราว์เซอร์ก่อน
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(700));
        crate::STOP_REQUEST.notify_one();
    });
    let folder = ctx.app.cfg.data_dir.to_string_lossy().to_string();
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    Ok(json!({"status":"success","folder":folder,"exe":exe}))
}

/// Go: dirSizeBytes
pub fn dir_size_bytes(root: &Path) -> i64 {
    let mut total: i64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                stack.push(e.path());
            } else {
                total += md.len() as i64;
            }
        }
    }
    total
}

/// Go: formatByteSize
pub fn format_byte_size(n: i64) -> String {
    let n = n.max(0);
    if n < 1024 {
        format!("{} B", n)
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.2} MB", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Go: formatUptime
pub fn format_uptime(sec: i64) -> String {
    let sec = sec.max(0);
    if sec < 60 {
        format!("{}s", sec)
    } else if sec < 3600 {
        format!("{}m {}s", sec / 60, sec % 60)
    } else {
        format!("{}h {}m", sec / 3600, (sec % 3600) / 60)
    }
}

#[cfg(windows)]
pub fn disk_free_bytes(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, free_to_caller: *mut u64, total: *mut u64, total_free: *mut u64) -> i32;
    }
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => path.to_path_buf(),
    };
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    // SAFETY: valid NUL-terminated wide string and valid out-pointers.
    let r = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) };
    if r == 0 { 0 } else { free }
}

#[cfg(not(windows))]
pub fn disk_free_bytes(_path: &Path) -> u64 {
    0
}

pub fn get_system_status(ctx: &Ctx, user_name: &str) -> Res {
    let conn = ctx.db()?;
    if let Some(d) = require_valid_session(ctx, &conn, user_name)? {
        return Ok(d);
    }
    let user = match get_user_record(&conn, user_name)? {
        Some(u) if normalize_user_role(&u.role) != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let count = |conn: &Connection, t: &str| -> i64 { conn.query_row(&format!("SELECT COUNT(*) FROM {}", t), [], |r| r.get(0)).unwrap_or(0) };
    let (project_count, maintenance_count, status_count, user_count) =
        (count(&conn, "projects"), count(&conn, "maintenance"), count(&conn, "statuses"), count(&conn, "users"));
    let db_path = &ctx.app.cfg.db_path;
    let db_size = std::fs::metadata(db_path).map(|m| m.len() as i64).unwrap_or(0);
    let upload_root = ctx.app.upload_root.read().map(|p| p.clone()).unwrap_or_default();
    let upload_bytes = dir_size_bytes(&upload_root);
    let free = disk_free_bytes(db_path);
    let uptime = ctx.app.started_at.elapsed().as_secs() as i64;
    let db_name = db_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut out = json!({
        "status": "success",
        "backend": "Local (Rust + SQLite)",
        "serverMode": "local",
        "mode": "local",
        "database": format!("{} · {}", db_name, format_byte_size(db_size)),
        "dbSizeBytes": db_size,
        "projectCount": project_count,
        "userCount": user_count,
        "maintenanceCount": maintenance_count,
        "statusCount": status_count,
        "uploadDirBytes": upload_bytes,
        "diskFreeBytes": free,
        "diskFree": format!("{} free", format_byte_size(free as i64)),
        "freeSpace": format!("{} free", format_byte_size(free as i64)),
        "version": crate::config::APP_VERSION,
        "uptime": format_uptime(uptime),
        "uptimeSeconds": uptime,
    });
    if normalize_user_role(&user.role) == "admin" {
        out["dbPath"] = json!(db_path.to_string_lossy());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats() {
        assert_eq!(format_byte_size(500), "500 B");
        assert_eq!(format_byte_size(1536), "1.5 KB");
        assert_eq!(format_byte_size(5 * 1024 * 1024), "5.00 MB");
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(125), "2m 5s");
        assert_eq!(format_uptime(3700), "1h 1m");
    }
    #[cfg(windows)]
    #[test]
    fn disk_free_nonzero() {
        assert!(disk_free_bytes(&std::env::current_dir().unwrap().join("x.sqlite")) > 0);
    }
}
