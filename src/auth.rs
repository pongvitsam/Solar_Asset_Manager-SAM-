//! Port of main.go: password hashing, sessions, require_* guards, vault crypto, logAction/audit.
use crate::error::R;
use crate::state::{Ctx, UserRecord};
use crate::util::*;
use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
pub const SESSION_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
const BCRYPT_COST: u32 = 10;

pub fn is_bcrypt_hash(s: &str) -> bool {
    s.starts_with("$2a$") || s.starts_with("$2b$") || s.starts_with("$2y$")
}
pub fn is_sha256_hash(s: &str) -> bool {
    s.starts_with("sha256:")
}

fn verify_sha256_password(input: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split(':').collect();
    if parts.len() < 3 {
        return false;
    }
    let salt = parts[1];
    let expected = parts[2..].join(":");
    let mut h = Sha256::new();
    h.update(format!("{}{}", salt, input).as_bytes());
    B64.encode(h.finalize()) == expected
}

pub fn hash_password(password: &str) -> R<String> {
    Ok(bcrypt::hash(password, BCRYPT_COST)?)
}

pub fn verify_password(stored: &str, input: &str) -> bool {
    if is_bcrypt_hash(stored) {
        return bcrypt::verify(input, stored).unwrap_or(false);
    }
    if is_sha256_hash(stored) {
        return verify_sha256_password(input, stored);
    }
    stored.eq_ignore_ascii_case(input)
}

pub fn ensure_hashed_password(password: &str) -> R<String> {
    if is_bcrypt_hash(password) || is_sha256_hash(password) {
        Ok(password.to_string())
    } else {
        hash_password(password)
    }
}

// ---- vault crypto (XOR + base64, byte-compatible with data written by the Go version) ----
pub fn vault_secret(conn: &Connection) -> R<String> {
    if let Ok(env) = std::env::var("VAULT_SECRET") {
        if !env.trim().is_empty() {
            return Ok(env.trim().to_string());
        }
    }
    let v: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key='VAULT_SECRET'", [], |r| r.get(0))
        .optional()?;
    if let Some(v) = v {
        if !v.trim().is_empty() {
            return Ok(v);
        }
    }
    let secret = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let _ = conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('VAULT_SECRET',?)", params![secret]);
    Ok(secret)
}
pub fn vault_encrypt(plain: &str, secret: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let k = secret.as_bytes();
    let out: Vec<u8> = plain.as_bytes().iter().enumerate().map(|(i, b)| b ^ k[i % k.len()]).collect();
    format!("enc:{}", B64.encode(out))
}
pub fn vault_decrypt(enc: &str, secret: &str) -> String {
    let Some(rest) = enc.strip_prefix("enc:") else { return String::new() };
    let Ok(raw) = B64.decode(rest) else { return String::new() };
    let k = secret.as_bytes();
    let out: Vec<u8> = raw.iter().enumerate().map(|(i, b)| b ^ k[i % k.len()]).collect();
    String::from_utf8_lossy(&out).to_string()
}

// ---- logging ----
pub fn log_action(conn: &Connection, action: &str, detail: &str, user: &str) {
    let user = if user.trim().is_empty() { "SYSTEM" } else { user };
    let _ = conn.execute(
        "INSERT INTO logs(timestamp,user_name,action,detail) VALUES(?,?,?,?)",
        params![chrono::Local::now().to_rfc3339(), user, action, detail],
    );
}
pub fn log_audit_record(conn: &Connection, user: &str, entity_type: &str, entity_id: &str, action: &str, detail: &str) {
    let user = if user.trim().is_empty() { "SYSTEM" } else { user };
    let _ = conn.execute(
        "INSERT INTO audit_log(timestamp,user_name,entity_type,entity_id,action,detail) VALUES(?,?,?,?,?,?)",
        params![chrono::Local::now().to_rfc3339(), user, entity_type, entity_id, action, detail],
    );
}

// ---- sessions ----
pub fn prune_sessions(conn: &Connection) {
    let _ = conn.execute("DELETE FROM user_sessions WHERE expires_at < ?", params![now_ms()]);
}

pub fn create_user_session(conn: &Connection, username: &str) -> R<String> {
    prune_sessions(conn);
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    conn.execute(
        "INSERT INTO user_sessions(token,username,expires_at) VALUES(?,?,?)",
        params![token, username, now_ms() + SESSION_TTL_MS],
    )?;
    Ok(token)
}

pub fn get_user_record(conn: &Connection, user_name: &str) -> R<Option<UserRecord>> {
    let user_name = user_name.trim();
    if user_name.is_empty() {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT username,role,depts,COALESCE(dept_ids,''),COALESCE(show_tracking,'true') FROM users WHERE lower(username)=lower(?)",
            params![user_name],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)),
        )
        .optional()?;
    let Some((u, role, depts, mut dept_ids, st)) = row else { return Ok(None) };
    if dept_ids.trim().is_empty() {
        dept_ids = depts;
    }
    dept_ids = crate::departments::resolve_user_dept_ids(conn, &dept_ids);
    let role = normalize_user_role(&role);
    if role == "admin" || role == "viewer" {
        dept_ids = "ALL".into();
    }
    Ok(Some(UserRecord { username: u, role: role.into(), dept_ids: dept_ids.clone(), depts: dept_ids, show_tracking: parse_show_tracking(&st) }))
}

/// Go: requireValidSession. Ok(Some(denied_json)) = denied, Ok(None) = ok.
pub fn require_valid_session(ctx: &Ctx, conn: &Connection, user_name: &str) -> R<Option<Value>> {
    let user_name = user_name.trim();
    if user_name.is_empty() || user_name.eq_ignore_ascii_case("Guest") {
        return Ok(Some(denied("กรุณาเข้าสู่ระบบ")));
    }
    let token = ctx.token.trim();
    if token.is_empty() {
        return Ok(Some(denied("กรุณาเข้าสู่ระบบ (ไม่มี session)")));
    }
    prune_sessions(conn);
    let row: Option<(String, i64)> = conn
        .query_row("SELECT username,expires_at FROM user_sessions WHERE token=?", params![token], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((u, exp)) = row else { return Ok(Some(denied("session หมดอายุ กรุณาเข้าสู่ระบบใหม่"))) };
    if exp < now_ms() {
        let _ = conn.execute("DELETE FROM user_sessions WHERE token=?", params![token]);
        return Ok(Some(denied("session หมดอายุ กรุณาเข้าสู่ระบบใหม่")));
    }
    if !u.trim().eq_ignore_ascii_case(user_name) {
        return Ok(Some(denied("session ไม่ตรงกับผู้ใช้")));
    }
    Ok(None)
}

/// Go: requireAdminUser -> Ok(Ok(user)) or Ok(Err(denied_json))
pub fn require_admin_user(ctx: &Ctx, conn: &Connection, user_name: &str) -> R<Result<UserRecord, Value>> {
    if let Some(d) = require_valid_session(ctx, conn, user_name)? {
        return Ok(Err(d));
    }
    match get_user_record(conn, user_name)? {
        Some(u) if normalize_user_role(&u.role) == "admin" => Ok(Ok(u)),
        _ => Ok(Err(denied("ไม่มีสิทธิ์เข้าถึง"))),
    }
}

/// Go: requireMutatingUser (admin/editor only)
pub fn require_mutating_user(ctx: &Ctx, conn: &Connection, user_name: &str) -> R<Result<UserRecord, Value>> {
    if let Some(d) = require_valid_session(ctx, conn, user_name)? {
        return Ok(Err(d));
    }
    match get_user_record(conn, user_name)? {
        None => Ok(Err(denied("กรุณาเข้าสู่ระบบ"))),
        Some(u) => match normalize_user_role(&u.role) {
            "guest" => Ok(Err(denied("กรุณาเข้าสู่ระบบ"))),
            "viewer" => Ok(Err(denied("ไม่มีสิทธิ์แก้ไขข้อมูล"))),
            _ => Ok(Ok(u)),
        },
    }
}

pub fn authenticate_user(ctx: &Ctx, username: &str, password: &str) -> R<Value> {
    if username.trim().is_empty() || password.trim().is_empty() {
        return Ok(denied("กรุณากรอกชื่อผู้ใช้และรหัสผ่าน"));
    }
    if username.chars().count() > 100 || password.chars().count() > 200 {
        return Ok(denied("ข้อมูลที่กรอกยาวเกินกำหนด"));
    }
    if login_locked(username.trim()) {
        return Ok(denied("พยายามเข้าสู่ระบบผิดหลายครั้ง กรุณารอ 5 นาทีแล้วลองใหม่"));
    }
    let conn = ctx.db()?;
    let row = conn
        .query_row(
            "SELECT username,password,role,depts,COALESCE(dept_ids,''),COALESCE(show_tracking,'true') FROM users WHERE lower(username)=lower(?)",
            params![username.trim()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?;
    let bad = || { login_failed(username.trim()); Ok(denied("ชื่อผู้ใช้งาน หรือรหัสผ่านไม่ถูกต้อง")) };
    let Some((u, p, role, depts, mut dept_ids, st)) = row else { return bad() };
    if !verify_password(&p, password) {
        return bad();
    }
    login_ok(username.trim());
    if !is_bcrypt_hash(&p) {
        if let Ok(hp) = hash_password(password) {
            match vault_secret(&conn) {
                Ok(secret) => {
                    let pv = vault_encrypt(password, &secret);
                    let _ = conn.execute(
                        "UPDATE users SET password=?, password_view=CASE WHEN COALESCE(password_view,'')='' THEN ? ELSE password_view END WHERE username=?",
                        params![hp, pv, u],
                    );
                }
                Err(_) => {
                    let _ = conn.execute("UPDATE users SET password=? WHERE username=?", params![hp, u]);
                }
            }
        }
    } else {
        let existing: String = conn
            .query_row("SELECT COALESCE(password_view,'') FROM users WHERE username=?", params![u], |r| r.get(0))
            .unwrap_or_default();
        if existing.trim().is_empty() {
            if let Ok(secret) = vault_secret(&conn) {
                let _ = conn.execute("UPDATE users SET password_view=? WHERE username=?", params![vault_encrypt(password, &secret), u]);
            }
        }
    }
    let token = create_user_session(&conn, &u)?;
    if dept_ids.trim().is_empty() {
        dept_ids = depts;
    }
    dept_ids = crate::departments::resolve_user_dept_ids(&conn, &dept_ids);
    let nrole = normalize_user_role(&role);
    if nrole == "admin" || nrole == "viewer" {
        dept_ids = "ALL".into();
    }
    log_action(&conn, "LOGIN", "เข้าสู่ระบบสำเร็จ", &u);
    let mut out = json!({"status":"success","username":u,"role":nrole,"depts":dept_ids,"deptIds":dept_ids,"showTracking":parse_show_tracking(&st),"token":token});
    if password == "admin" {
        out["mustChangePassword"] = json!(true);
        out["message"] = json!("รหัสผ่านเริ่มต้นไม่ปลอดภัย — กรุณาเปลี่ยนรหัสผ่านทันที");
    }
    Ok(out)
}

/// Go: verifyUserCredentials (used by /?action=export). Err(message) on failure.
pub fn verify_user_credentials(conn: &Connection, username: &str, password: &str) -> Result<String, String> {
    let msg = "กรุณาเข้าสู่ระบบเพื่อส่งออกไฟล์";
    if username.trim().is_empty() || password.trim().is_empty() {
        return Err(msg.into());
    }
    if username.chars().count() > 100 || password.chars().count() > 200 {
        return Err("ข้อมูลที่กรอกยาวเกินกำหนด".into());
    }
    let row: Option<(String, String)> = conn
        .query_row("SELECT username,password FROM users WHERE lower(username)=lower(?)", params![username.trim()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| e.to_string())?;
    match row {
        Some((u, p)) if verify_password(&p, password) => Ok(u),
        _ => Err(msg.into()),
    }
}

pub fn restore_session(ctx: &Ctx, username: &str, token: &str) -> R<Value> {
    if username.trim().is_empty() || token.trim().is_empty() {
        return Ok(denied("ไม่พบ session"));
    }
    let conn = ctx.db()?;
    prune_sessions(&conn);
    let row: Option<(String, i64)> = conn
        .query_row("SELECT username,expires_at FROM user_sessions WHERE token=?", params![token], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((u, exp)) = row else { return Ok(denied("session หมดอายุ")) };
    if exp < now_ms() {
        let _ = conn.execute("DELETE FROM user_sessions WHERE token=?", params![token]);
        return Ok(denied("session หมดอายุ"));
    }
    if !u.trim().eq_ignore_ascii_case(username.trim()) {
        return Ok(denied("session ไม่ถูกต้อง"));
    }
    let Some(user) = get_user_record(&conn, username)? else { return Ok(denied("ไม่พบผู้ใช้")) };
    Ok(json!({"status":"success","username":user.username,"role":user.role,"depts":user.dept_ids,"deptIds":user.dept_ids,"showTracking":user.show_tracking,"token":token}))
}

pub fn invalidate_user_session(ctx: &Ctx, token: &str) {
    if token.trim().is_empty() {
        return;
    }
    if let Ok(conn) = ctx.db() {
        let _ = conn.execute("DELETE FROM user_sessions WHERE token=?", params![token]);
    }
}

// ---- brute-force guard (new in SAM 2.0): 10 failed logins per username => locked 5 minutes ----
static FAILS: std::sync::Mutex<Option<std::collections::HashMap<String, (u32, i64)>>> = std::sync::Mutex::new(None);
const MAX_FAILS: u32 = 10;
const LOCK_MS: i64 = 5 * 60 * 1000;

fn login_locked(user: &str) -> bool {
    let mut g = FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(Default::default);
    match m.get(&user.to_lowercase()) {
        Some((n, t)) if *n >= MAX_FAILS && now_ms() - *t < LOCK_MS => true,
        Some((n, t)) if *n >= MAX_FAILS && now_ms() - *t >= LOCK_MS => { m.remove(&user.to_lowercase()); false }
        _ => false,
    }
}
fn login_failed(user: &str) {
    let mut g = FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let e = g.get_or_insert_with(Default::default).entry(user.to_lowercase()).or_insert((0, 0));
    e.0 += 1;
    e.1 = now_ms();
}
fn login_ok(user: &str) {
    let mut g = FAILS.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(Default::default).remove(&user.to_lowercase());
}
