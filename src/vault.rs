//! Department vault (Go: main.go ~4206-4649).
use crate::auth::{get_user_record, log_action, vault_decrypt, vault_encrypt, vault_secret};
use crate::departments::{project_dept_id, resolve_department_id, resolve_dept_fields, user_has_dept_access};
use crate::error::{Res, R};
use crate::state::{Ctx, UserRecord};
use crate::util::*;
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

/// Read any column as String (Go's Scan into string converts ints/NULL leniently).
pub(crate) fn col_s(r: &Row, i: usize) -> rusqlite::Result<String> {
    Ok(match r.get_ref(i)? {
        ValueRef::Null => String::new(),
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
    })
}
pub(crate) fn col_i(r: &Row, i: usize) -> rusqlite::Result<i64> {
    Ok(match r.get_ref(i)? {
        ValueRef::Null => 0,
        ValueRef::Integer(n) => n,
        ValueRef::Real(f) => f as i64,
        ValueRef::Text(t) => String::from_utf8_lossy(t).trim().parse().unwrap_or(0),
        ValueRef::Blob(_) => 0,
    })
}
pub(crate) fn col_f(r: &Row, i: usize) -> rusqlite::Result<f64> {
    Ok(match r.get_ref(i)? {
        ValueRef::Null => 0.0,
        ValueRef::Integer(n) => n as f64,
        ValueRef::Real(f) => f,
        ValueRef::Text(t) => String::from_utf8_lossy(t).trim().parse().unwrap_or(0.0),
        ValueRef::Blob(_) => 0.0,
    })
}

/// Go: normalizeDeptVaultScope
pub fn normalize_dept_vault_scope(s: &str) -> &'static str {
    match s.trim().to_lowercase().as_str() {
        "mainproject" | "main_project" | "nationwide" => "mainProject",
        "project" => "project",
        _ => "dept",
    }
}

fn vstr(p: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = p.get(*k) { return to_string(v); }
    }
    String::new()
}

/// Go: projectMainName
pub fn project_main_name(p: &Value) -> String {
    let main = vstr(p, &["MainProjectName", "mainProjectName"]).trim().to_string();
    if !main.is_empty() { return main; }
    vstr(p, &["Company", "company"]).trim().to_string()
}

/// Go: userCanViewDeptVaultItem
pub fn user_can_view_dept_vault_item(
    user: Option<&UserRecord>, dept_id: &str, is_public: bool, scope: &str, project_id: &str,
    main_project_name: &str, projects: &[Value],
) -> bool {
    let Some(u) = user else { return false };
    let role = normalize_user_role(&u.role);
    if role == "guest" { return false; }
    if role == "admin" { return true; }
    if is_public && (role == "editor" || role == "viewer") { return true; }
    let scope_norm = normalize_dept_vault_scope(scope);
    if scope_norm == "project" {
        let pid = project_id.trim();
        for p in projects {
            if vstr(p, &["ID"]).trim() == pid {
                return user_can_view_dept(Some(u), &project_dept_id(p));
            }
        }
        return false;
    }
    if scope_norm == "mainProject" {
        let mpn = main_project_name.trim();
        if mpn.is_empty() { return false; }
        let lower = mpn.to_lowercase();
        return projects.iter().any(|p| project_main_name(p).to_lowercase() == lower && user_can_view_dept(Some(u), &project_dept_id(p)));
    }
    user_can_view_dept_vault(Some(u), dept_id, is_public)
}

/// Go: userCanViewDeptVault
pub fn user_can_view_dept_vault(user: Option<&UserRecord>, dept_id: &str, is_public: bool) -> bool {
    let Some(u) = user else { return false };
    let role = normalize_user_role(&u.role);
    if role == "guest" { return false; }
    if role == "admin" || role == "viewer" { return true; }
    if is_public { return role == "editor"; }
    if role != "editor" { return false; }
    user_has_dept_access(&u.effective_dept_ids(), dept_id)
}

/// Go: userCanEditDeptVault
pub fn user_can_edit_dept_vault(user: Option<&UserRecord>, dept_id: &str) -> bool {
    let Some(u) = user else { return false };
    let role = normalize_user_role(&u.role);
    if role == "guest" || role == "viewer" { return false; }
    if role == "admin" { return true; }
    if role != "editor" { return false; }
    user_has_dept_access(&u.effective_dept_ids(), dept_id)
}

/// Go: userCanViewDept (license.rs section of main.go; lives here too for vault use)
pub fn user_can_view_dept(user: Option<&UserRecord>, dept_id: &str) -> bool {
    let Some(u) = user else { return false };
    let role = normalize_user_role(&u.role);
    if role == "guest" { return false; }
    if role == "admin" || role == "viewer" { return true; }
    user_has_dept_access(&u.effective_dept_ids(), dept_id)
}

/// Go: truncateStr (trim, then cut at max bytes; char-boundary safe)
pub fn truncate_str(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.len() <= max { return s.to_string(); }
    let mut end = max;
    while !s.is_char_boundary(end) { end -= 1; }
    s[..end].to_string()
}

struct VaultRow {
    id: String, dept: String, dept_id: String, cat: String, title: String, content: String, url: String,
    username: String, pass_enc: String, c_name: String, c_phone: String, c_email: String, c_line: String,
    tags: String, scope: String, project_id: String, main_proj: String, is_public: i64,
    created_by: String, created_at: String, updated_by: String, updated_at: String,
}

/// Go: deptVaultSanitize
fn dept_vault_sanitize(r: &VaultRow) -> Value {
    let scope = normalize_dept_vault_scope(&r.scope);
    json!({
        "ID": r.id, "Department": r.dept, "DepartmentID": r.dept_id, "Category": r.cat, "Title": r.title,
        "Content": r.content, "URL": r.url, "Username": r.username, "hasPassword": !r.pass_enc.is_empty(),
        "ContactName": r.c_name, "ContactPhone": r.c_phone, "ContactEmail": r.c_email, "ContactLine": r.c_line,
        "Tags": r.tags, "Scope": scope, "ProjectID": r.project_id, "MainProjectName": r.main_proj,
        "IsPublic": r.is_public == 1, "CreatedBy": r.created_by, "CreatedAt": r.created_at,
        "UpdatedBy": r.updated_by, "UpdatedAt": r.updated_at,
    })
}

/// Go: listDeptVault
pub fn list_dept_vault(conn: &Connection, user_name: &str) -> Res {
    let user = match get_user_record(conn, user_name) {
        Ok(u) => u,
        Err(e) => return Ok(denied(&e.0)),
    };
    let Some(user) = user else { return Ok(denied("ไม่พบผู้ใช้ในระบบ — ลองออกจากระบบแล้วเข้าใหม่")) };
    if normalize_user_role(&user.role) == "guest" { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let projects = crate::projects::list_projects_vec(conn)?;
    let mut stmt = match conn.prepare("SELECT id,department,COALESCE(department_id,''),category,title,content,url,username,password_enc,contact_name,contact_phone,contact_email,contact_line,tags,scope,project_id,main_project_name,is_public,created_by,created_at,updated_by,updated_at FROM dept_vault ORDER BY updated_at DESC") {
        Ok(s) => s,
        Err(e) => return Ok(denied(&e.to_string())),
    };
    let rows: Vec<VaultRow> = stmt
        .query_map([], |r| {
            Ok(VaultRow {
                id: col_s(r, 0)?, dept: col_s(r, 1)?, dept_id: col_s(r, 2)?, cat: col_s(r, 3)?, title: col_s(r, 4)?,
                content: col_s(r, 5)?, url: col_s(r, 6)?, username: col_s(r, 7)?, pass_enc: col_s(r, 8)?,
                c_name: col_s(r, 9)?, c_phone: col_s(r, 10)?, c_email: col_s(r, 11)?, c_line: col_s(r, 12)?,
                tags: col_s(r, 13)?, scope: col_s(r, 14)?, project_id: col_s(r, 15)?, main_proj: col_s(r, 16)?,
                is_public: col_i(r, 17)?, created_by: col_s(r, 18)?, created_at: col_s(r, 19)?,
                updated_by: col_s(r, 20)?, updated_at: col_s(r, 21)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut items = Vec::new();
    for mut r in rows {
        if r.scope.is_empty() { r.scope = "dept".into(); }
        if r.dept_id.is_empty() { r.dept_id = resolve_department_id(conn, &r.dept); }
        if user_can_view_dept_vault_item(Some(&user), &r.dept_id, r.is_public == 1, &r.scope, &r.project_id, &r.main_proj, &projects) {
            items.push(dept_vault_sanitize(&r));
        }
    }
    Ok(json!({"status":"success","items": items}))
}

fn first_str(data: &JMap, keys: &[&str]) -> String { to_string(&any_first(data, keys)) }

/// Go: saveDeptVaultItem
pub fn save_dept_vault_item(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let user = match user {
        Some(u) if u.role != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let (dept_id, dept_name) = resolve_dept_fields(conn, data);
    let mut title = to_string(data.get("title").unwrap_or(&Value::Null)).trim().to_string();
    if title.is_empty() { title = to_string(data.get("Title").unwrap_or(&Value::Null)).trim().to_string(); }
    let mut category = to_string(data.get("category").unwrap_or(&Value::Null)).trim().to_lowercase();
    if category.is_empty() { category = to_string(data.get("Category").unwrap_or(&Value::Null)).trim().to_lowercase(); }
    if category.is_empty() { category = "note".into(); }
    if !["note", "credential", "link", "contact"].contains(&category.as_str()) { return Ok(denied("หมวดหมู่ไม่ถูกต้อง")); }
    if dept_id.is_empty() { return Ok(denied("กรุณาเลือกแผนก")); }
    if title.is_empty() { return Ok(denied("กรุณาระบุหัวข้อ")); }
    let mut id = to_string(data.get("id").unwrap_or(&Value::Null)).trim().to_string();
    if id.is_empty() { id = to_string(data.get("ID").unwrap_or(&Value::Null)).trim().to_string(); }
    let is_edit = !id.is_empty();
    if !user_can_edit_dept_vault(Some(&user), &dept_id) {
        return Ok(denied(if is_edit { "ไม่มีสิทธิ์แก้ไขรายการนี้" } else { "ไม่มีสิทธิ์เพิ่มรายการในแผนกนี้" }));
    }
    let secret = vault_secret(conn)?;
    let mut pass_enc = String::new();
    if is_edit {
        pass_enc = conn.query_row("SELECT password_enc FROM dept_vault WHERE id=?", [&id], |r| col_s(r, 0)).unwrap_or_default();
    }
    let new_pass = to_string(data.get("password").unwrap_or(&Value::Null));
    if !new_pass.is_empty() {
        pass_enc = vault_encrypt(&new_pass, &secret);
    } else if to_bool(data.get("clearPassword").unwrap_or(&Value::Null)) {
        pass_enc.clear();
    }
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let is_public = bool_to_int(to_bool(data.get("isPublic").unwrap_or(&Value::Null)));
    let mut scope = normalize_dept_vault_scope(&first_str(data, &["scope", "Scope"])).to_string();
    let mut project_id = first_str(data, &["projectId", "projectID", "ProjectID"]).trim().to_string();
    let mut main_project_name = first_str(data, &["mainProjectName", "MainProjectName"]).trim().to_string();
    if scope == "project" {
        if project_id.is_empty() { return Ok(denied("กรุณาเลือกโครงการ/สาขา")); }
        if get_project_by_id(conn, &project_id)?.is_none() { return Ok(denied("ไม่พบโครงการที่เลือก")); }
        main_project_name.clear();
    } else if scope == "mainProject" {
        if main_project_name.is_empty() { return Ok(denied("กรุณาเลือกโครงการหลัก (Nationwide)")); }
        let projects = crate::projects::list_projects_vec(conn)?;
        let lower = main_project_name.to_lowercase();
        if !projects.iter().any(|p| project_main_name(p).to_lowercase() == lower) {
            return Ok(denied("ไม่พบโครงการหลักในระบบ"));
        }
        project_id.clear();
    } else {
        scope = "dept".into();
        project_id.clear();
        main_project_name.clear();
    }
    let content = truncate_str(&first_str(data, &["content", "Content"]), 5000);
    let url_val = truncate_str(&first_str(data, &["url", "URL"]), 500);
    let user_val = truncate_str(&first_str(data, &["username", "Username"]), 200);
    let c_name = truncate_str(&first_str(data, &["contactName", "ContactName"]), 200);
    let c_phone = truncate_str(&first_str(data, &["contactPhone", "ContactPhone"]), 50);
    let c_email = truncate_str(&first_str(data, &["contactEmail", "ContactEmail"]), 200);
    let c_line = truncate_str(&first_str(data, &["contactLine", "ContactLine"]), 100);
    let tags_val = truncate_str(&first_str(data, &["tags", "Tags"]), 300);
    if is_edit {
        let owner: Option<String> = conn
            .query_row("SELECT COALESCE(department_id,'') FROM dept_vault WHERE id=?", [&id], |r| col_s(r, 0))
            .optional()?;
        let Some(mut owner_dept_id) = owner else { return Ok(denied("ไม่พบรายการ")) };
        if owner_dept_id.is_empty() {
            let name: String = conn.query_row("SELECT department FROM dept_vault WHERE id=?", [&id], |r| col_s(r, 0)).unwrap_or_default();
            owner_dept_id = resolve_department_id(conn, &name);
        }
        if !user_can_edit_dept_vault(Some(&user), &owner_dept_id) { return Ok(denied("ไม่มีสิทธิ์แก้ไขรายการนี้")); }
        conn.execute(
            "UPDATE dept_vault SET department=?,department_id=?,category=?,title=?,content=?,url=?,username=?,password_enc=?,contact_name=?,contact_phone=?,contact_email=?,contact_line=?,tags=?,scope=?,project_id=?,main_project_name=?,is_public=?,updated_by=?,updated_at=? WHERE id=?",
            params![truncate_str(&dept_name, 100), dept_id, category, truncate_str(&title, 200), content, url_val, user_val, pass_enc,
                c_name, c_phone, c_email, c_line, tags_val, scope, project_id, truncate_str(&main_project_name, 200),
                is_public, user_name, now, id],
        )?;
        log_action(conn, "DEPT_VAULT", &format!("แก้ไข: {}", title), user_name);
    } else {
        id = format!("DV-{}", uuid::Uuid::new_v4().to_string().split('-').next().unwrap_or("").to_uppercase());
        conn.execute(
            "INSERT INTO dept_vault(id,department,department_id,category,title,content,url,username,password_enc,contact_name,contact_phone,contact_email,contact_line,tags,scope,project_id,main_project_name,is_public,created_by,created_at,updated_by,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![id, truncate_str(&dept_name, 100), dept_id, category, truncate_str(&title, 200), content, url_val, user_val, pass_enc,
                c_name, c_phone, c_email, c_line, tags_val, scope, project_id, truncate_str(&main_project_name, 200),
                is_public, user_name, now, user_name, now],
        )?;
        log_action(conn, "DEPT_VAULT", &format!("เพิ่ม: {}", title), user_name);
    }
    Ok(json!({"status":"success","id":id}))
}

/// Go: deleteDeptVaultItem
pub fn delete_dept_vault_item(conn: &Connection, id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let user = match user {
        Some(u) if u.role != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let owner: Option<String> = conn
        .query_row("SELECT COALESCE(department_id,'') FROM dept_vault WHERE id=?", [id], |r| col_s(r, 0))
        .optional()?;
    let Some(mut dept_id) = owner else { return Ok(denied("ไม่พบรายการ")) };
    if dept_id.is_empty() {
        let name: String = conn.query_row("SELECT department FROM dept_vault WHERE id=?", [id], |r| col_s(r, 0)).unwrap_or_default();
        dept_id = resolve_department_id(conn, &name);
    }
    if !user_can_edit_dept_vault(Some(&user), &dept_id) { return Ok(denied("ไม่มีสิทธิ์ลบรายการนี้")); }
    conn.execute("DELETE FROM dept_vault WHERE id=?", [id])?;
    log_action(conn, "DEPT_VAULT", &format!("ลบ ID: {}", id), user_name);
    Ok(ok_status())
}

/// Go: revealDeptVaultPassword
pub fn reveal_dept_vault_password(conn: &Connection, id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let user = match user {
        Some(u) if u.role != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let row = conn
        .query_row(
            "SELECT department,title,password_enc,is_public,scope,project_id,main_project_name FROM dept_vault WHERE id=?",
            [id],
            |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?, col_i(r, 3)?, col_s(r, 4)?, col_s(r, 5)?, col_s(r, 6)?)),
        )
        .optional()?;
    let Some((dept, title, pass_enc, is_public, scope, project_id, main_proj)) = row else { return Ok(denied("ไม่พบรายการ")) };
    let projects = crate::projects::list_projects_vec(conn)?;
    if normalize_user_role(&user.role) != "admin"
        && !user_can_view_dept_vault_item(Some(&user), &dept, is_public == 1, &scope, &project_id, &main_proj, &projects)
    {
        return Ok(denied("ไม่มีสิทธิ์เข้าถึง"));
    }
    if pass_enc.is_empty() { return Ok(denied("ไม่มีรหัสผ่าน")); }
    let secret = vault_secret(conn)?;
    log_action(conn, "DEPT_VAULT_REVEAL", &format!("เปิดดูรหัส: {}", title), user_name);
    Ok(json!({"status":"success","password": vault_decrypt(&pass_enc, &secret)}))
}

// Re-export for sibling modules (defined in license.rs).
use crate::license::get_project_by_id;

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    if !matches!(method, "listDeptVault" | "saveDeptVaultItem" | "deleteDeptVaultItem" | "revealDeptVaultPassword") {
        return None;
    }
    let run = || -> R<Value> {
        let conn = ctx.db()?;
        match method {
            "listDeptVault" => list_dept_vault(&conn, &arg_str(args, 0)),
            "saveDeptVaultItem" => save_dept_vault_item(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "deleteDeptVaultItem" => delete_dept_vault_item(&conn, &arg_str(args, 0), &arg_str(args, 1)),
            _ => reveal_dept_vault_password(&conn, &arg_str(args, 0), &arg_str(args, 1)),
        }
    };
    Some(run())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(role: &str, d: &str) -> UserRecord {
        UserRecord { username: "x".into(), role: role.into(), dept_ids: d.into(), depts: d.into(), show_tracking: true }
    }
    #[test]
    fn scope_norm() {
        assert_eq!(normalize_dept_vault_scope(" Nationwide "), "mainProject");
        assert_eq!(normalize_dept_vault_scope("PROJECT"), "project");
        assert_eq!(normalize_dept_vault_scope(""), "dept");
    }
    #[test]
    fn perms() {
        let ed = u("editor", "DEPT-1");
        assert!(user_can_view_dept_vault(Some(&ed), "dept-1", false));
        assert!(!user_can_view_dept_vault(Some(&ed), "DEPT-2", false));
        assert!(user_can_view_dept_vault(Some(&ed), "DEPT-2", true));
        assert!(!user_can_edit_dept_vault(Some(&u("viewer", "ALL")), "DEPT-1"));
        assert!(user_can_edit_dept_vault(Some(&u("admin", "")), "DEPT-1"));
        assert!(!user_can_view_dept_vault(Some(&u("guest", "ALL")), "DEPT-1", true));
        assert_eq!(truncate_str("  abcdef ", 3), "abc");
    }
}
