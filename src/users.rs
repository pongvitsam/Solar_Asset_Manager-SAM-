//! Port of main.go 2030-2345: admin user management, system settings, audit-log list; plus
//! `cli_reset_password` (tools/resetadmin). getAdminDepartmentList lives in departments.go (departments.rs).
use crate::auth::*;
use crate::error::{Res, R};
use crate::state::Ctx;
use crate::util::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "getAdminUsersData" => Some(get_admin_users_data(ctx, &arg_str(args, 0))),
        "adminSaveUser" => Some(admin_save_user(ctx, &arg_map(args, 0), &arg_str(args, 1))),
        "adminDeleteUser" => Some(admin_delete_user(ctx, &arg_str(args, 0), &arg_str(args, 1))),
        "revealAllUserPasswords" => Some(reveal_all_user_passwords(ctx, &arg_str(args, 0))),
        "revealUserPassword" => Some(reveal_user_password(ctx, &arg_str(args, 0), &arg_str(args, 1))),
        "updateSystemSettings" => {
            let banner_color_provided = args.len() >= 6 && matches!(args[5], Value::String(_) | Value::Null);
            Some(update_system_settings(
                ctx,
                &arg_str(args, 0),
                &arg_val(args, 1),
                &arg_str(args, 2),
                &arg_str(args, 3),
                &arg_val(args, 4),
                &arg_str(args, 5),
                banner_color_provided,
            ))
        }
        _ => None,
    }
}

/// Go: listDepartments (private copy so this module does not depend on departments.rs)
fn list_departments(conn: &Connection) -> R<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT id, code, name, COALESCE(short_name,''), COALESCE(folder_link,''), sort_order, COALESCE(active,1), COALESCE(notes,''), COALESCE(contact_name,''), COALESCE(contact_phone,''), COALESCE(contact_email,''), COALESCE(notify_emails,''), COALESCE(notify_webhook_url,'') FROM departments ORDER BY sort_order ASC, name ASC")?;
    let rows = stmt.query_map([], |r| {
        let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        let active: i64 = r.get(6)?;
        Ok(json!({
            "id": s(0)?, "code": s(1)?, "name": s(2)?, "shortName": s(3)?, "link": s(4)?,
            "sortOrder": r.get::<_, i64>(5)?, "active": active == 1, "notes": s(7)?,
            "contactName": s(8)?, "contactPhone": s(9)?, "contactEmail": s(10)?,
            "notifyEmails": s(11)?, "notifyWebhookUrl": s(12)?,
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get_admin_users_data(ctx: &Ctx, requesting_user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, requesting_user)? {
        return Ok(d);
    }
    let departments = list_departments(&conn)?;
    let mut stmt = conn.prepare("SELECT username,password,role,depts,COALESCE(dept_ids,''),COALESCE(show_tracking,'true'),COALESCE(password_view,'') FROM users ORDER BY lower(username)")?;
    let rows = stmt.query_map([], |r| {
        let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        let (u, p, role, d, mut dept_ids, st, pv) = (s(0)?, s(1)?, s(2)?, s(3)?, s(4)?, s(5)?, s(6)?);
        if dept_ids.trim().is_empty() {
            dept_ids = d;
        }
        Ok(json!({
            "username": u,
            "hasPassword": !p.trim().is_empty(),
            "hasPasswordView": !pv.trim().is_empty(),
            "role": role,
            "depts": dept_ids,
            "deptIds": dept_ids,
            "showTracking": parse_show_tracking(&st),
        }))
    })?;
    let users: Vec<Value> = rows.collect::<Result<_, _>>()?;
    Ok(json!({"status":"success","users":users,"departments":departments}))
}

fn truncate_bytes(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut e = n;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    s[..e].to_string()
}

pub fn admin_save_user(ctx: &Ctx, user: &JMap, requesting_user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, requesting_user)? {
        return Ok(d);
    }
    let gs = |k: &str| user.get(k).map(to_string).unwrap_or_default();
    let mut u_name = gs("username").trim().to_string();
    if u_name.is_empty() {
        return Ok(denied("ข้อมูลผู้ใช้ไม่ครบถ้วน"));
    }
    if u_name.chars().count() > 100 {
        return Ok(denied("ชื่อผู้ใช้ยาวเกินไป"));
    }
    let p_word = gs("password");
    if p_word.chars().count() > 200 {
        return Ok(denied("รหัสผ่านยาวเกินไป"));
    }
    let mut role = normalize_user_role(&gs("role"));
    if role != "admin" && role != "editor" && role != "viewer" {
        role = "editor";
    }
    let mut dept_ids = to_string(&any_first(user, &["deptIds", "dept_ids", "depts"]));
    if role == "admin" || role == "viewer" || dept_ids.trim().is_empty() {
        dept_ids = "ALL".into();
    }
    if dept_ids.len() > 500 {
        dept_ids = truncate_bytes(&dept_ids, 500);
    }
    let show_tracking = format_show_tracking(parse_show_tracking_any(user.get("showTracking").unwrap_or(&Value::Null)));
    let existing: Option<(String, String, String)> = conn
        .query_row(
            "SELECT username, password, COALESCE(password_view,'') FROM users WHERE lower(username)=lower(?)",
            params![u_name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .unwrap_or(None);
    let is_edit = existing.is_some();
    let (existing_pass, existing_view) = match &existing {
        Some((canon, p, v)) => {
            if !canon.trim().is_empty() {
                u_name = canon.clone();
            }
            (p.clone(), v.clone())
        }
        None => (String::new(), String::new()),
    };
    let plain_input = p_word.trim().to_string();
    let (stored_pass, password_view);
    if is_edit && plain_input.is_empty() {
        stored_pass = existing_pass;
        password_view = existing_view;
    } else if !plain_input.is_empty() && !is_bcrypt_hash(&p_word) && !is_sha256_hash(&p_word) {
        stored_pass = hash_password(&plain_input)?;
        let secret = vault_secret(&conn)?;
        password_view = vault_encrypt(&plain_input, &secret);
    } else if !plain_input.is_empty() {
        stored_pass = p_word.clone();
        password_view = existing_view;
    } else {
        stored_pass = if is_bcrypt_hash(&p_word) || is_sha256_hash(&p_word) { p_word.clone() } else { hash_password(&p_word)? };
        password_view = existing_view;
    }
    if is_edit {
        conn.execute(
            "UPDATE users SET password=?, role=?, depts=?, dept_ids=?, show_tracking=?, password_view=? WHERE lower(username)=lower(?)",
            params![stored_pass, role, dept_ids, dept_ids, show_tracking, password_view, u_name],
        )?;
    } else {
        conn.execute(
            "INSERT INTO users(username,password,role,depts,dept_ids,show_tracking,password_view) VALUES(?,?,?,?,?,?,?)",
            params![u_name, stored_pass, role, dept_ids, dept_ids, show_tracking, password_view],
        )?;
    }
    let action = if is_edit { "UPDATE" } else { "CREATE" };
    log_action(&conn, "USER_MGT", &format!("บันทึกผู้ใช้: {}", u_name), requesting_user);
    log_audit_record(&conn, requesting_user, "USER", &u_name, action, &format!("role={} deptIds={} showTracking={}", role, dept_ids, show_tracking));
    Ok(ok_status())
}

pub fn admin_delete_user(ctx: &Ctx, username: &str, requesting_user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, requesting_user)? {
        return Ok(d);
    }
    let u = username.trim().to_lowercase();
    if u.is_empty() {
        return Ok(denied("ไม่ได้ระบุชื่อผู้ใช้"));
    }
    if u == "admin" {
        return Ok(denied("ไม่อนุญาตให้ลบบัญชี admin หลัก"));
    }
    if username.trim().eq_ignore_ascii_case(requesting_user) {
        return Ok(denied("ไม่สามารถลบบัญชีของตัวเองได้"));
    }
    let n = conn.execute("DELETE FROM users WHERE lower(username)=?", params![u])?;
    if n == 0 {
        return Ok(denied("ไม่พบชื่อผู้ใช้นี้"));
    }
    let _ = conn.execute("DELETE FROM user_sessions WHERE lower(username)=?", params![u]);
    log_action(&conn, "USER_MGT", &format!("ลบผู้ใช้งาน: {}", username), requesting_user);
    Ok(ok_status())
}

pub fn reveal_user_password(ctx: &Ctx, username: &str, requesting_user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, requesting_user)? {
        return Ok(d);
    }
    let u_name = username.trim();
    if u_name.is_empty() {
        return Ok(denied("ไม่ได้ระบุชื่อผู้ใช้"));
    }
    let row: Option<(String, String)> = conn
        .query_row("SELECT username, COALESCE(password_view,'') FROM users WHERE lower(username)=lower(?)", params![u_name], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((target, pass_view)) = row else { return Ok(denied("ไม่พบชื่อผู้ใช้นี้")) };
    if pass_view.trim().is_empty() {
        return Ok(denied("ยังไม่มีรหัสที่เปิดดูได้ — กรุณาแก้ไขผู้ใช้แล้วกรอกรหัสผ่าน (เดิมหรือใหม่) แล้วบันทึก"));
    }
    let secret = vault_secret(&conn)?;
    log_action(&conn, "USER_PASSWORD_REVEAL", &format!("เปิดดูรหัส: {}", target), requesting_user);
    log_audit_record(&conn, requesting_user, "USER", &target, "REVEAL_PASSWORD", "");
    Ok(json!({"status":"success","password":vault_decrypt(&pass_view, &secret)}))
}

/// Admin-only: every user's viewable password in one call (username -> password; "" when none stored).
pub fn reveal_all_user_passwords(ctx: &Ctx, requesting_user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, requesting_user)? {
        return Ok(d);
    }
    let secret = vault_secret(&conn)?;
    let mut stmt = conn.prepare("SELECT username, COALESCE(password_view,'') FROM users ORDER BY lower(username)")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut map = serde_json::Map::new();
    for r in rows {
        let (u, v) = r?;
        let pw = if v.trim().is_empty() { String::new() } else { vault_decrypt(&v, &secret) };
        map.insert(u.to_lowercase(), Value::String(pw));
    }
    log_action(&conn, "USER_PASSWORD_REVEAL", "เปิดดูรหัสผ่านผู้ใช้ทั้งหมด", requesting_user);
    log_audit_record(&conn, requesting_user, "USER", "*", "REVEAL_ALL_PASSWORDS", "");
    Ok(json!({"status":"success","passwords":Value::Object(map)}))
}

fn is_hex_color(s: &str) -> bool {
    let s = s.trim();
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

/// Go: normalizeBannerColor
pub fn normalize_banner_color(raw: &str) -> String {
    let raw = raw.trim().to_lowercase();
    if raw.is_empty() {
        return "gold".into();
    }
    if ["gold", "royal", "emerald", "rose", "violet", "slate", "teal", "amber"].contains(&raw.as_str()) {
        return raw;
    }
    if raw.starts_with("custom:") {
        let parts: Vec<&str> = raw.split(':').collect();
        if parts.len() == 3 && is_hex_color(parts[1]) && is_hex_color(parts[2]) {
            return format!("custom:{}:{}", parts[1].to_lowercase(), parts[2].to_lowercase());
        }
    }
    "gold".into()
}

#[allow(clippy::too_many_arguments)]
pub fn update_system_settings(
    ctx: &Ctx,
    banner_text: &str,
    banner_active: &Value,
    user_name: &str,
    phase_label: &str,
    session_timeout_minutes: &Value,
    banner_color: &str,
    banner_color_provided: bool,
) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user_name)? {
        return Ok(d);
    }
    let banner_text = truncate_bytes(banner_text, 2000);
    let active = match banner_active {
        Value::Bool(true) => "true",
        Value::String(s) if s.trim().eq_ignore_ascii_case("true") => "true",
        _ => "false",
    };
    let upsert = |k: &str, v: &str| -> R<()> {
        conn.execute("INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![k, v])?;
        Ok(())
    };
    upsert("BannerText", &banner_text)?;
    upsert("BannerActive", active)?;
    if banner_color_provided {
        upsert("BannerColor", &normalize_banner_color(banner_color))?;
    }
    let phase_label = phase_label.trim();
    if !phase_label.is_empty() {
        upsert("phaseLabel", &truncate_bytes(phase_label, 20))?;
    }
    if !session_timeout_minutes.is_null() {
        let mut mins = match session_timeout_minutes {
            Value::Number(n) => n.as_f64().unwrap_or(0.0) as i64,
            Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
            _ => 0,
        };
        if !(5..=1440).contains(&mins) {
            mins = 480;
        }
        upsert("sessionTimeoutMinutes", &mins.to_string())?;
    }
    log_action(&conn, "SYSTEM", "อัปเดตการตั้งค่าระบบ", user_name);
    let mut settings = crate::schema::list_settings(&conn)?;
    crate::schema::apply_settings_defaults(&mut settings);
    Ok(json!({"status":"success","settings":Value::Object(settings)}))
}

/// Go: listAuditLogs
pub fn list_audit_logs(conn: &Connection, limit: i64) -> R<Vec<Value>> {
    let limit = if limit <= 0 { 100 } else { limit };
    let mut stmt = conn.prepare("SELECT timestamp,user_name,entity_type,entity_id,action,detail FROM audit_log ORDER BY id DESC LIMIT ?")?;
    let rows = stmt.query_map(params![limit], |r| {
        let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        Ok(json!({"Timestamp": s(0)?, "UserName": s(1)?, "EntityType": s(2)?, "EntityID": s(3)?, "Action": s(4)?, "Detail": s(5)?}))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Go: tools/resetadmin — `sam-server reset-password <user> <newpass>`.
/// Updates the named user's bcrypt password (and the admin-viewable copy); creates `admin` if it does not exist.
pub fn cli_reset_password(app: &std::sync::Arc<crate::state::App>, user: &str, password: &str) -> anyhow::Result<()> {
    let user = user.trim();
    if user.is_empty() || password.is_empty() {
        anyhow::bail!("usage: reset-password <user> <newpass>");
    }
    let conn = app.pool.get()?;
    let hash = hash_password(password).map_err(|e| anyhow::anyhow!("{}", e))?;
    let view = vault_secret(&conn).map(|s| vault_encrypt(password, &s)).unwrap_or_default();
    let n = conn.execute("UPDATE users SET password=?, password_view=? WHERE lower(username)=lower(?)", params![hash, view, user])?;
    if n == 0 {
        if !user.eq_ignore_ascii_case("admin") {
            anyhow::bail!("user not found: {}", user);
        }
        conn.execute(
            "INSERT INTO users(username,password,role,depts,password_view) VALUES('admin',?,'admin','ALL',?)",
            params![hash, view],
        )?;
        println!("created admin user with new password");
    } else {
        println!("reset password for {} ({} row updated)", user, n);
    }
    println!("login: {} / {}", user, password);
    Ok(())
}
