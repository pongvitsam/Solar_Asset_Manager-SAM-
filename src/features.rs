//! Port of features.go (non-HTTP-handler parts): settings helpers, auto-backup settings RPCs,
//! searchAuditLogs, pruneOldBackups. manifest/favicon/tailwind/sw handlers live in web.rs.
//! (The auto-backup scheduler `runAutoBackupIfDue` needs runBackup and is part of backup.rs.)
use crate::auth::require_admin_user;
use crate::error::{Res, R};
use crate::schema::*;
use crate::state::Ctx;
use crate::util::*;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "getAutoBackupSettings" => Some(get_auto_backup_settings(ctx, &arg_str(args, 0))),
        "updateAutoBackupSettings" => Some(update_auto_backup_settings(ctx, &arg_map(args, 0), &arg_str(args, 1))),
        "searchAuditLogs" => Some(search_audit_logs(ctx, &arg_map(args, 0))),
        _ => None,
    }
}

/// Go: readSetting — fallback when missing or blank.
pub fn read_setting(conn: &Connection, key: &str, fallback: &str) -> String {
    let v: Option<Option<String>> = conn.query_row("SELECT value FROM settings WHERE key=?", params![key], |r| r.get(0)).optional().unwrap_or(None);
    match v.flatten() {
        Some(s) if !s.trim().is_empty() => s,
        _ => fallback.to_string(),
    }
}

/// Go: writeSetting
pub fn write_setting(conn: &Connection, key: &str, value: &str) -> R<()> {
    conn.execute("INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
    Ok(())
}

/// Go: parseIntDefault (n<=0 or parse error -> def)
pub fn parse_int_default(s: &str, def: i64) -> i64 {
    match s.trim().parse::<i64>() {
        Ok(n) if n > 0 => n,
        _ => def,
    }
}

pub fn bool_str(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

pub fn get_auto_backup_settings(ctx: &Ctx, user_name: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user_name)? {
        return Ok(d);
    }
    Ok(json!({
        "status": "success",
        "enabled": read_setting(&conn, SETTING_AUTO_BACKUP_ENABLED, "false") == "true",
        "intervalHours": parse_int_default(&read_setting(&conn, SETTING_AUTO_BACKUP_INTERVAL_HOURS, "24"), 24),
        "mode": read_setting(&conn, SETTING_AUTO_BACKUP_MODE, "data"),
        "destDir": read_setting(&conn, SETTING_AUTO_BACKUP_DEST_DIR, ""),
        "keepCount": parse_int_default(&read_setting(&conn, SETTING_AUTO_BACKUP_KEEP_COUNT, "14"), 14),
        "lastRun": read_setting(&conn, SETTING_AUTO_BACKUP_LAST_RUN, ""),
    }))
}

pub fn update_auto_backup_settings(ctx: &Ctx, data: &JMap, user_name: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user_name)? {
        return Ok(d);
    }
    let enabled = matches!(data.get("enabled"), Some(Value::Bool(true)));
    let interval = parse_int_default(&data.get("intervalHours").map(to_string).unwrap_or_default(), 24).clamp(1, 168);
    let mut mode = data.get("mode").map(to_string).unwrap_or_default().trim().to_lowercase();
    if mode != "full" {
        mode = "data".into();
    }
    let dest_dir = data.get("destDir").map(to_string).unwrap_or_default().trim().to_string();
    let keep = parse_int_default(&data.get("keepCount").map(to_string).unwrap_or_default(), 14).clamp(1, 365);
    write_setting(&conn, SETTING_AUTO_BACKUP_ENABLED, bool_str(enabled))?;
    write_setting(&conn, SETTING_AUTO_BACKUP_INTERVAL_HOURS, &interval.to_string())?;
    write_setting(&conn, SETTING_AUTO_BACKUP_MODE, &mode)?;
    write_setting(&conn, SETTING_AUTO_BACKUP_DEST_DIR, &dest_dir)?;
    write_setting(&conn, SETTING_AUTO_BACKUP_KEEP_COUNT, &keep.to_string())?;
    crate::auth::log_audit_record(&conn, user_name, "SETTINGS", "autoBackup", "UPDATE", &format!("enabled={} interval={}h keep={}", enabled, interval, keep));
    Ok(ok_status())
}

pub fn search_audit_logs(ctx: &Ctx, opts: &JMap) -> Res {
    let user_name = opts.get("userName").map(to_string).unwrap_or_default().trim().to_string();
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, &user_name)? {
        return Ok(d);
    }
    let mut limit: i64 = 200;
    let mut offset: i64 = 0;
    if let Some(Value::Number(n)) = opts.get("limit") {
        let v = n.as_f64().unwrap_or(0.0) as i64;
        if v > 0 { limit = v; }
    }
    if let Some(Value::Number(n)) = opts.get("offset") {
        let v = n.as_f64().unwrap_or(-1.0) as i64;
        if v >= 0 { offset = v; }
    }
    if limit > 500 {
        limit = 500;
    }
    let s = |k: &str| opts.get(k).map(to_string).unwrap_or_default().trim().to_string();
    let (q, user_f, entity_f, date_from, date_to) = (s("query"), s("user"), s("entityType"), s("dateFrom"), s("dateTo"));

    let mut wh: Vec<&str> = vec!["1=1"];
    let mut args: Vec<SqlValue> = vec![];
    if !q.is_empty() {
        wh.push("(action LIKE ? OR detail LIKE ? OR entity_id LIKE ? OR user_name LIKE ?)");
        let like = format!("%{}%", q);
        for _ in 0..4 { args.push(SqlValue::Text(like.clone())); }
    }
    if !user_f.is_empty() {
        wh.push("lower(user_name)=lower(?)");
        args.push(SqlValue::Text(user_f));
    }
    if !entity_f.is_empty() && entity_f != "all" {
        wh.push("entity_type=?");
        args.push(SqlValue::Text(entity_f));
    }
    if !date_from.is_empty() {
        wh.push("timestamp>=?");
        args.push(SqlValue::Text(date_from));
    }
    if !date_to.is_empty() {
        wh.push("timestamp<=?");
        args.push(SqlValue::Text(format!("{}T23:59:59", date_to)));
    }
    let wh = wh.join(" AND ");
    let total: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM audit_log WHERE {}", wh), params_from_iter(args.iter()), |r| r.get(0))?;
    let mut list_args = args.clone();
    list_args.push(SqlValue::Integer(limit));
    list_args.push(SqlValue::Integer(offset));
    let mut stmt = conn.prepare(&format!(
        "SELECT timestamp,user_name,entity_type,entity_id,action,detail FROM audit_log WHERE {} ORDER BY id DESC LIMIT ? OFFSET ?",
        wh
    ))?;
    let rows = stmt.query_map(params_from_iter(list_args.iter()), |r| {
        let g = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        Ok(json!({"Timestamp": g(0)?, "UserName": g(1)?, "EntityType": g(2)?, "EntityID": g(3)?, "Action": g(4)?, "Detail": g(5)?}))
    })?;
    let items: Vec<Value> = rows.collect::<Result<_, _>>()?;
    Ok(json!({"status":"success","items":items,"total":total,"limit":limit,"offset":offset}))
}

/// Go: pruneOldBackups — keep the newest `keep` files named pea-nexus-*.zip in `dir`.
pub fn prune_old_backups(dir: &std::path::Path, keep: usize) -> std::io::Result<()> {
    let mut files: Vec<(std::path::PathBuf, std::time::SystemTime)> = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("pea-nexus-") || !name.to_lowercase().ends_with(".zip") {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            continue;
        }
        files.push((e.path(), md.modified().unwrap_or(std::time::UNIX_EPOCH)));
    }
    if files.len() <= keep {
        return Ok(());
    }
    files.sort_by(|a, b| b.1.cmp(&a.1));
    for (p, _) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}
