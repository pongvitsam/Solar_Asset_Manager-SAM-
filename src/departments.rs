//! Port of departments.go
use crate::auth::{log_action, require_admin_user};
use crate::error::{Res, R};
use crate::state::{Ctx, UserRecord};
use crate::util::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "getAdminDepartmentList" | "addDepartment" | "updateDepartmentLink" | "deleteDepartment" | "saveDepartment"
        | "getDepartmentUsage" => {}
        _ => return None,
    }
    Some((|| -> Res {
        let conn = ctx.db()?;
        let conn: &Connection = &conn;
        match method {
            "getAdminDepartmentList" => get_admin_department_list(ctx, conn, &arg_str(args, 0)),
            "addDepartment" => add_department(ctx, conn, &arg_str(args, 0), &arg_str(args, 1), &arg_str(args, 2)),
            "updateDepartmentLink" => update_department_link(ctx, conn, &arg_val(args, 0), &arg_str(args, 1), &arg_str(args, 2)),
            "deleteDepartment" => {
                let a0 = arg_val(args, 0);
                if let Value::String(s) = &a0 {
                    if s.trim().to_uppercase().starts_with("DEPT-") {
                        return delete_department_by_id(ctx, conn, s.trim(), &arg_str(args, 1));
                    }
                }
                delete_department(ctx, conn, &a0, &arg_str(args, 1))
            }
            "saveDepartment" => save_department(ctx, conn, &arg_map(args, 0), &arg_str(args, 1)),
            _ => get_department_usage(ctx, conn, &arg_str(args, 0), &arg_str(args, 1)),
        }
    })())
}

// ---------- pure helpers ----------

pub fn sanitize_dept_code(name: &str, seq: i64) -> String {
    let code: String = name
        .trim()
        .chars()
        .filter(|r| r.is_alphanumeric() || *r == '.' || *r == '-' || *r == '_')
        .collect();
    let code = code.trim().to_string();
    if code.is_empty() {
        return format!("D{:03}", seq);
    }
    code.chars().take(20).collect()
}

pub fn unique_dept_code(base: &str, used: &mut HashSet<String>) -> String {
    if !used.contains(base) {
        used.insert(base.to_string());
        return base.to_string();
    }
    for i in 2..1000 {
        let mut cand = format!("{}{}", base, i);
        if cand.chars().count() > 24 {
            cand = format!("D{:03}", i);
        }
        if !used.contains(&cand) {
            used.insert(cand.clone());
            return cand;
        }
    }
    format!("D{:03}", used.len() + 1)
}

#[allow(clippy::too_many_arguments)]
pub fn department_row_to_map(
    id: &str, code: &str, name: &str, short_name: &str, folder_link: &str, sort_order: i64, active: i64, notes: &str,
    contact_name: &str, contact_phone: &str, contact_email: &str, notify_emails: &str, notify_webhook: &str,
) -> JMap {
    let mut m = JMap::new();
    m.insert("id".into(), json!(id));
    m.insert("code".into(), json!(code));
    m.insert("name".into(), json!(name));
    m.insert("shortName".into(), json!(short_name));
    m.insert("link".into(), json!(folder_link));
    m.insert("sortOrder".into(), json!(sort_order));
    m.insert("active".into(), json!(active == 1));
    m.insert("notes".into(), json!(notes));
    m.insert("contactName".into(), json!(contact_name));
    m.insert("contactPhone".into(), json!(contact_phone));
    m.insert("contactEmail".into(), json!(contact_email));
    m.insert("notifyEmails".into(), json!(notify_emails));
    m.insert("notifyWebhookUrl".into(), json!(notify_webhook));
    m
}

pub fn user_dept_id_list(dept_ids: &str) -> Vec<String> {
    split_csv(dept_ids)
}

pub fn user_has_dept_access(dept_ids: &str, dept_id: &str) -> bool {
    let dept_id = dept_id.trim();
    if dept_id.is_empty() {
        return false;
    }
    for id in user_dept_id_list(dept_ids) {
        if id.eq_ignore_ascii_case("ALL") || id.to_lowercase() == dept_id.to_lowercase() {
            return true;
        }
    }
    false
}

pub trait ProjMap { fn pm_get(&self, k: &str) -> Option<&Value>; }
impl ProjMap for JMap { fn pm_get(&self, k: &str) -> Option<&Value> { self.get(k) } }
impl<T: ProjMap + ?Sized> ProjMap for &T { fn pm_get(&self, k: &str) -> Option<&Value> { (**self).pm_get(k) } }
impl ProjMap for Value { fn pm_get(&self, k: &str) -> Option<&Value> { self.get(k) } }

pub fn project_dept_id<M: ProjMap + ?Sized>(p: &M) -> String {
    let first = |keys: &[&str]| -> String { for k in keys { if let Some(v) = p.pm_get(k) { return to_string(v).trim().to_string(); } } String::new() };
    let id = first(&["DepartmentID", "departmentId", "department_id"]);
    if !id.is_empty() { return id; }
    first(&["Department", "department"])
}

pub fn resolve_project_dept_id(p: &JMap) -> String {
    project_dept_id(p)
}

/// Go: userCanEditProjectDept (main.go; not present in auth.rs, so provided here)
pub fn user_can_edit_project_dept(user: Option<&UserRecord>, dept_id: &str) -> bool {
    let Some(user) = user else { return false };
    match normalize_user_role(&user.role) {
        "admin" => true,
        "editor" => user_has_dept_access(&user.effective_dept_ids(), dept_id),
        _ => false,
    }
}

// ---------- schema / migration ----------

fn exec_ignore_dup(conn: &Connection, sql: &str) -> R<()> {
    if let Err(e) = conn.execute(sql, []) {
        if !e.to_string().to_lowercase().contains("duplicate column") {
            return Err(e.into());
        }
    }
    Ok(())
}

fn departments_has_text_id(conn: &Connection) -> R<bool> {
    let mut st = conn.prepare("PRAGMA table_info(departments)")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default())))?;
    let (mut has_code, mut id_type) = (false, String::new());
    for r in rows {
        let (name, ctype) = r?;
        if name.eq_ignore_ascii_case("id") {
            id_type = ctype.to_uppercase();
        }
        if name.eq_ignore_ascii_case("code") {
            has_code = true;
        }
    }
    Ok(has_code && id_type.contains("TEXT"))
}

fn ensure_department_fk_columns(conn: &Connection) -> R<()> {
    for (table, def) in [
        ("projects", "department_id TEXT DEFAULT ''"),
        ("users", "dept_ids TEXT DEFAULT ''"),
        ("dept_vault", "department_id TEXT DEFAULT ''"),
        ("maint_workflow", "department_id TEXT DEFAULT ''"),
    ] {
        exec_ignore_dup(conn, &format!("ALTER TABLE {} ADD COLUMN {}", table, def))?;
    }
    Ok(())
}

fn rebuild_departments_table(conn: &Connection) -> R<()> {
    let old: Vec<(String, String)> = {
        let mut st = conn.prepare("SELECT name, COALESCE(folder_link,'') FROM departments ORDER BY rowid ASC")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        v
    };
    conn.execute("DROP TABLE IF EXISTS departments_new", [])?;
    conn.execute(
        "CREATE TABLE departments_new (
		id TEXT PRIMARY KEY,
		code TEXT UNIQUE NOT NULL,
		name TEXT NOT NULL,
		short_name TEXT DEFAULT '',
		folder_link TEXT DEFAULT '',
		sort_order INTEGER NOT NULL DEFAULT 100,
		active INTEGER NOT NULL DEFAULT 1,
		notes TEXT DEFAULT '',
		contact_name TEXT DEFAULT '',
		contact_phone TEXT DEFAULT '',
		contact_email TEXT DEFAULT ''
	)",
        [],
    )?;
    let mut used = HashSet::new();
    for (i, (name, link)) in old.iter().enumerate() {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let n = i as i64 + 1;
        let id = format!("DEPT-{:03}", n);
        let code = unique_dept_code(&sanitize_dept_code(name, n), &mut used);
        conn.execute(
            "INSERT INTO departments_new(id,code,name,short_name,folder_link,sort_order,active) VALUES(?,?,?,?,?,?,1)",
            params![id, code, name, "", link, n * 10],
        )?;
    }
    conn.execute("DROP TABLE departments", [])?;
    conn.execute("ALTER TABLE departments_new RENAME TO departments", [])?;
    Ok(())
}

fn ensure_department_extra_columns(conn: &Connection) -> R<()> {
    for def in [
        "code TEXT DEFAULT ''",
        "short_name TEXT DEFAULT ''",
        "sort_order INTEGER NOT NULL DEFAULT 100",
        "active INTEGER NOT NULL DEFAULT 1",
        "notes TEXT DEFAULT ''",
        "contact_name TEXT DEFAULT ''",
        "contact_phone TEXT DEFAULT ''",
        "contact_email TEXT DEFAULT ''",
    ] {
        exec_ignore_dup(conn, &format!("ALTER TABLE departments ADD COLUMN {}", def))?;
    }
    Ok(())
}

fn backfill_department_codes(conn: &Connection) -> R<()> {
    let rows: Vec<(String, String, String)> = {
        let mut st = conn.prepare("SELECT id, COALESCE(code,''), name FROM departments ORDER BY sort_order ASC, id ASC")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
        v
    };
    let mut used = HashSet::new();
    let mut seq = 1;
    for (id, code, name) in rows {
        if !code.trim().is_empty() {
            used.insert(code);
            continue;
        }
        let code = unique_dept_code(&sanitize_dept_code(&name, seq), &mut used);
        seq += 1;
        conn.execute("UPDATE departments SET code=? WHERE id=?", params![code, id])?;
    }
    Ok(())
}

fn department_name_map(conn: &Connection) -> R<(HashMap<String, String>, HashMap<String, String>)> {
    let mut name_to_id = HashMap::new();
    let mut id_to_name = HashMap::new();
    let mut st = conn.prepare("SELECT id, lower(trim(name)), COALESCE(code,'') FROM departments")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
        let (id, lname, code) = r?;
        if !lname.is_empty() {
            name_to_id.insert(lname.clone(), id.clone());
        }
        if !code.is_empty() {
            name_to_id.insert(code.trim().to_lowercase(), id.clone());
        }
        id_to_name.insert(id, lname);
    }
    let mut st = conn.prepare("SELECT id, name FROM departments")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (id, name) = r?;
        id_to_name.insert(id, name);
    }
    Ok((name_to_id, id_to_name))
}

fn backfill_department_fks(conn: &Connection) -> R<()> {
    let (name_to_id, id_to_name) = department_name_map(conn)?;
    let resolve = |dept_id: &str, dept_name: &str| -> Option<(String, String)> {
        let mut did = dept_id.trim().to_string();
        let mut dname = dept_name.to_string();
        if did.is_empty() {
            if let Some(id) = name_to_id.get(&dept_name.trim().to_lowercase()) {
                did = id.clone();
            }
        }
        if did.is_empty() {
            return None;
        }
        if let Some(n) = id_to_name.get(&did) {
            if !n.is_empty() {
                dname = n.clone();
            }
        }
        Some((did, dname))
    };

    let projects: Vec<(String, String, String)> = {
        let mut st = conn.prepare("SELECT id, COALESCE(department_id,''), COALESCE(department,'') FROM projects")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
        v
    };
    for (id, did, dname) in projects {
        if let Some((d, n)) = resolve(&did, &dname) {
            let _ = conn.execute("UPDATE projects SET department_id=?, department=? WHERE id=?", params![d, n, id]);
        }
    }

    for (table, id_col, name_col) in [("dept_vault", "id", "department"), ("maint_workflow", "workflow_id", "department")] {
        let batch: Vec<(String, String, String)> = {
            let sql = format!("SELECT {}, COALESCE(department_id,''), COALESCE({},'') FROM {}", id_col, name_col, table);
            let mut st = conn.prepare(&sql)?;
            let v = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
            v
        };
        for (id, did, dname) in batch {
            if let Some((d, n)) = resolve(&did, &dname) {
                let _ = conn.execute(
                    &format!("UPDATE {} SET department_id=?, {}=? WHERE {}=?", table, name_col, id_col),
                    params![d, n, id],
                );
            }
        }
    }

    let users: Vec<(String, String, String)> = {
        let mut st = conn.prepare("SELECT username, COALESCE(dept_ids,''), COALESCE(depts,'') FROM users")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
        v
    };
    for (uname, dept_ids, depts) in users {
        let raw_ids = dept_ids.trim();
        let raw_depts = depts.trim();
        let source = if raw_ids.is_empty() { raw_depts } else { raw_ids };
        if source.is_empty() || source.eq_ignore_ascii_case("ALL") {
            if raw_ids.is_empty() {
                let _ = conn.execute("UPDATE users SET dept_ids='ALL' WHERE username=?", params![uname]);
            }
            continue;
        }
        let mut ids = vec![];
        for part in source.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if part.to_uppercase().starts_with("DEPT-") {
                ids.push(part.to_string());
                continue;
            }
            if let Some(id) = name_to_id.get(&part.to_lowercase()) {
                ids.push(id.clone());
            }
        }
        let resolved = ids.join(",");
        if resolved.is_empty() {
            continue;
        }
        if resolved != raw_ids {
            let _ = conn.execute("UPDATE users SET dept_ids=? WHERE username=?", params![resolved, uname]);
        }
    }
    Ok(())
}

/// Go: migrateDepartmentsToFK (+ departments DDL and notify columns from initSchema/migrateSchema).
/// Requires projects/users/settings/dept_vault/maint_workflow tables to exist already.
pub fn ensure_schema(conn: &Connection) -> R<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS departments (
			id TEXT PRIMARY KEY,
			code TEXT UNIQUE NOT NULL,
			name TEXT NOT NULL,
			short_name TEXT DEFAULT '',
			folder_link TEXT DEFAULT '',
			sort_order INTEGER NOT NULL DEFAULT 100,
			active INTEGER NOT NULL DEFAULT 1,
			notes TEXT DEFAULT '',
			contact_name TEXT DEFAULT '',
			contact_phone TEXT DEFAULT '',
			contact_email TEXT DEFAULT ''
		)",
        [],
    )?;
    let flag: Option<String> = conn
        .query_row("SELECT COALESCE(value,'') FROM settings WHERE key='deptFkMigrated'", [], |r| r.get(0))
        .optional()?;
    if flag.as_deref().unwrap_or("") != "1" {
        ensure_department_fk_columns(conn)?;
        if !departments_has_text_id(conn)? {
            rebuild_departments_table(conn)?;
        } else {
            ensure_department_extra_columns(conn)?;
        }
        backfill_department_codes(conn)?;
        let _ = conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('deptFkMigrated','1')", []);
    }
    exec_ignore_dup(conn, "ALTER TABLE departments ADD COLUMN notify_emails TEXT DEFAULT ''")?;
    exec_ignore_dup(conn, "ALTER TABLE departments ADD COLUMN notify_webhook_url TEXT DEFAULT ''")?;
    backfill_department_fks(conn)
}

// ---------- lookups ----------

/// Go: resolveUserDeptIDs
pub fn resolve_user_dept_ids(conn: &Connection, raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("ALL") {
        return raw.to_string();
    }
    let mut ids = vec![];
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part.to_uppercase().starts_with("DEPT-") {
            ids.push(part.to_string());
            continue;
        }
        let id = resolve_department_id(conn, part);
        ids.push(if id.is_empty() { part.to_string() } else { id });
    }
    ids.join(",")
}

const DEPT_SELECT: &str = "SELECT id, code, name, COALESCE(short_name,''), COALESCE(folder_link,''), sort_order, COALESCE(active,1), COALESCE(notes,''), COALESCE(contact_name,''), COALESCE(contact_phone,''), COALESCE(contact_email,''), COALESCE(notify_emails,''), COALESCE(notify_webhook_url,'') FROM departments";

fn row_to_dept(r: &rusqlite::Row) -> rusqlite::Result<JMap> {
    Ok(department_row_to_map(
        &r.get::<_, String>(0)?, &r.get::<_, String>(1)?, &r.get::<_, String>(2)?, &r.get::<_, String>(3)?,
        &r.get::<_, String>(4)?, r.get::<_, i64>(5)?, r.get::<_, i64>(6)?, &r.get::<_, String>(7)?,
        &r.get::<_, String>(8)?, &r.get::<_, String>(9)?, &r.get::<_, String>(10)?, &r.get::<_, String>(11)?,
        &r.get::<_, String>(12)?,
    ))
}

/// Go: listDepartments (Go returns a nil slice => JSON null when empty; callers may emit [] instead)
pub fn list_departments(conn: &Connection) -> R<Vec<JMap>> {
    let mut st = conn.prepare(&format!("{} ORDER BY sort_order ASC, name ASC", DEPT_SELECT))?;
    let v = st.query_map([], row_to_dept)?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

pub fn get_department_by_id(conn: &Connection, id: &str) -> R<Option<JMap>> {
    let id = id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    Ok(conn.query_row(&format!("{} WHERE id=?", DEPT_SELECT), params![id], row_to_dept).optional()?)
}

pub fn resolve_department_id(conn: &Connection, id_or_name: &str) -> String {
    let s = id_or_name.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.to_uppercase().starts_with("DEPT-")
        && conn.query_row("SELECT id FROM departments WHERE id=?", params![s], |r| r.get::<_, String>(0)).is_ok()
    {
        return s.to_string();
    }
    conn.query_row(
        "SELECT id FROM departments WHERE lower(trim(name))=lower(?) OR lower(trim(code))=lower(?)",
        params![s, s],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_default()
}

pub fn department_name_by_id(conn: &Connection, dept_id: &str) -> String {
    let d = dept_id.trim();
    if d.is_empty() {
        return String::new();
    }
    conn.query_row("SELECT name FROM departments WHERE id=?", params![d], |r| r.get::<_, String>(0)).unwrap_or_default()
}

pub fn department_code_by_id(conn: &Connection, dept_id: &str) -> String {
    let d = dept_id.trim();
    if d.is_empty() {
        return String::new();
    }
    conn.query_row("SELECT COALESCE(code,'') FROM departments WHERE id=?", params![d], |r| r.get::<_, String>(0)).unwrap_or_default()
}

pub fn next_department_id(conn: &Connection) -> R<String> {
    let mut max = 0i64;
    let mut st = conn.prepare("SELECT id FROM departments WHERE id LIKE 'DEPT-%'")?;
    for r in st.query_map([], |r| r.get::<_, String>(0))? {
        let id = r?.to_uppercase();
        let s = id.strip_prefix("DEPT-").unwrap_or(&id);
        let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<i64>() {
            if n > max {
                max = n;
            }
        }
    }
    Ok(format!("DEPT-{:03}", max + 1))
}

/// Go: resolveDeptFields -> (deptID, deptName)
pub fn resolve_dept_fields(conn: &Connection, data: &JMap) -> (String, String) {
    let mut dept_id = to_string(&any_first(data, &["departmentId", "DepartmentID", "department_id"])).trim().to_string();
    if dept_id.is_empty() {
        let raw = to_string(&any_first(data, &["department", "Department"])).trim().to_string();
        dept_id = resolve_department_id(conn, &raw);
        if dept_id.is_empty() && raw.to_uppercase().starts_with("DEPT-") {
            dept_id = raw;
        }
    }
    let mut name = department_name_by_id(conn, &dept_id);
    if name.is_empty() {
        name = to_string(&any_first(data, &["department", "Department"])).trim().to_string();
    }
    (dept_id, name)
}

pub fn resolve_project_dept_fields(conn: &Connection, p: &JMap) -> (String, String) {
    resolve_dept_fields(conn, p)
}

// ---------- handlers ----------

pub fn get_admin_department_list(ctx: &Ctx, conn: &Connection, requesting_user: &str) -> Res {
    if let Err(d) = require_admin_user(ctx, conn, requesting_user)? {
        return Ok(d);
    }
    let mut merged = list_departments(conn)?;
    let mut known: HashSet<String> = HashSet::new();
    for d in &merged {
        let id = to_string(&d["id"]).trim().to_string();
        if !id.is_empty() {
            known.insert(id.to_lowercase());
        }
    }
    if let Ok(projects) = crate::projects::list_projects_maps(conn) {
        for p in projects {
            let id = project_dept_id(&p);
            if id.is_empty() {
                continue;
            }
            let key = id.to_lowercase();
            if known.contains(&key) {
                continue;
            }
            known.insert(key);
            let mut name = to_string(&any_first(&p, &["Department", "department"])).trim().to_string();
            if name.is_empty() {
                name = id.clone();
            }
            merged.push(department_row_to_map(&id, &name, &name, "", "", 9999, 1, "", "", "", "", "", ""));
        }
    }
    merged.sort_by(|a, b| {
        let (si, sj) = (to_int(&a["sortOrder"]), to_int(&b["sortOrder"]));
        si.cmp(&sj).then_with(|| to_string(&a["name"]).to_lowercase().cmp(&to_string(&b["name"]).to_lowercase()))
    });
    let count = merged.len();
    Ok(json!({"status":"success","departments":merged,"count":count}))
}

pub fn save_department(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    if let Err(d) = require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    if data.is_empty() {
        return Ok(denied("ไม่มีข้อมูล"));
    }
    let g = |keys: &[&str]| to_string(&any_first(data, keys)).trim().to_string();
    let mut id = g(&["id", "ID"]);
    let name = g(&["name", "Name"]);
    let mut code = g(&["code", "Code"]);
    let short_name = g(&["shortName", "ShortName", "short_name"]);
    let link = to_string(&any_first(data, &["link", "folderLink", "FolderLink"]));
    let notes = to_string(&any_first(data, &["notes", "Notes"]));
    let c_name = g(&["contactName", "ContactName"]);
    let c_phone = g(&["contactPhone", "ContactPhone"]);
    let c_email = g(&["contactEmail", "ContactEmail"]);
    let notify_emails = g(&["notifyEmails", "NotifyEmails"]);
    let notify_webhook = g(&["notifyWebhookUrl", "NotifyWebhookUrl"]);
    let mut sort_order = to_int(&any_first(data, &["sortOrder", "SortOrder"]));
    if sort_order <= 0 {
        sort_order = 100;
    }
    let mut active = 1;
    if let Some(v) = data.get("active") {
        if !to_bool(v) {
            active = 0;
        }
    } else if let Some(v) = data.get("Active") {
        if !to_bool(v) {
            active = 0;
        }
    }

    if name.is_empty() {
        return Ok(denied("กรุณาระบุชื่อแผนก"));
    }
    if name.chars().count() > 100 {
        return Ok(denied("ชื่อแผนกยาวเกินไป"));
    }

    let is_edit = !id.is_empty();
    if !is_edit {
        id = next_department_id(conn)?;
        if code.is_empty() {
            let mut used = HashSet::new();
            if let Ok(mut st) = conn.prepare("SELECT code FROM departments") {
                if let Ok(rows) = st.query_map([], |r| r.get::<_, Option<String>>(0)) {
                    for c in rows.flatten().flatten() {
                        if !c.is_empty() {
                            used.insert(c);
                        }
                    }
                }
            }
            code = unique_dept_code(&sanitize_dept_code(&name, 1), &mut used);
        }
    } else {
        let existing: Option<String> =
            conn.query_row("SELECT COALESCE(code,'') FROM departments WHERE id=?", params![id], |r| r.get(0)).ok();
        let Some(existing) = existing else { return Ok(denied("ไม่พบแผนก")) };
        if code.is_empty() {
            code = existing;
        } else if !existing.is_empty() && !code.eq_ignore_ascii_case(&existing) {
            return Ok(denied("ไม่สามารถเปลี่ยนรหัสแผนกได้"));
        }
    }

    if code.is_empty() {
        return Ok(denied("กรุณาระบุรหัสแผนก"));
    }
    if code.chars().count() > 24 {
        return Ok(denied("รหัสแผนกยาวเกินไป"));
    }
    if conn
        .query_row("SELECT id FROM departments WHERE lower(code)=lower(?) AND id<>?", params![code, id], |r| r.get::<_, String>(0))
        .is_ok()
    {
        return Ok(denied("มีรหัสแผนกนี้อยู่แล้ว"));
    }

    if is_edit {
        conn.execute(
            "UPDATE departments SET name=?, short_name=?, folder_link=?, sort_order=?, active=?, notes=?, contact_name=?, contact_phone=?, contact_email=?, notify_emails=?, notify_webhook_url=? WHERE id=?",
            params![name, short_name, link, sort_order, active, notes, c_name, c_phone, c_email, notify_emails, notify_webhook, id],
        )?;
        let _ = conn.execute("UPDATE projects SET department=? WHERE department_id=?", params![name, id]);
        let _ = conn.execute("UPDATE dept_vault SET department=? WHERE department_id=?", params![name, id]);
        let _ = conn.execute("UPDATE maint_workflow SET department=? WHERE department_id=?", params![name, id]);
        log_action(conn, "DEPT", &format!("แก้ไขแผนก {} ({})", name, id), user_name);
    } else {
        if let Err(e) = conn.execute(
            "INSERT INTO departments(id,code,name,short_name,folder_link,sort_order,active,notes,contact_name,contact_phone,contact_email,notify_emails,notify_webhook_url) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![id, code, name, short_name, link, sort_order, active, notes, c_name, c_phone, c_email, notify_emails, notify_webhook],
        ) {
            if e.to_string().to_lowercase().contains("unique") {
                return Ok(denied("มีชื่อหรือรหัสแผนกนี้อยู่แล้ว"));
            }
            return Err(e.into());
        }
        log_action(conn, "DEPT", &format!("เพิ่มแผนก {} ({})", name, id), user_name);
    }
    Ok(json!({"status":"success","id":id}))
}

fn department_usage(conn: &Connection, dept_id: &str) -> JMap {
    let count = |q: &str| conn.query_row(q, params![dept_id], |r| r.get::<_, i64>(0)).unwrap_or(0);
    let mut m = JMap::new();
    m.insert("projects".into(), json!(count("SELECT COUNT(*) FROM projects WHERE department_id=?")));
    m.insert("vaultItems".into(), json!(count("SELECT COUNT(*) FROM dept_vault WHERE department_id=?")));
    m.insert("workflows".into(), json!(count("SELECT COUNT(*) FROM maint_workflow WHERE department_id=?")));
    m.insert(
        "users".into(),
        json!(count("SELECT COUNT(*) FROM users WHERE dept_ids LIKE '%'||?||'%' AND upper(dept_ids)<>'ALL'")),
    );
    m
}

pub fn get_department_usage(ctx: &Ctx, conn: &Connection, dept_id: &str, user_name: &str) -> Res {
    if let Err(d) = require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    let dept_id = dept_id.trim();
    if dept_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุแผนก"));
    }
    Ok(json!({"status":"success","usage":department_usage(conn, dept_id)}))
}

pub fn delete_department_by_id(ctx: &Ctx, conn: &Connection, dept_id: &str, user_name: &str) -> Res {
    if let Err(d) = require_admin_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    let dept_id = dept_id.trim();
    if dept_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุแผนก"));
    }
    let usage = department_usage(conn, dept_id);
    let total: i64 = usage.values().map(to_int).sum();
    if total > 0 {
        conn.execute("UPDATE departments SET active=0 WHERE id=?", params![dept_id])?;
        log_action(conn, "DEPT", &format!("ปิดใช้งานแผนก {}", dept_id), user_name);
        return Ok(json!({"status":"success","softDeleted":true,"usage":usage}));
    }
    conn.execute("DELETE FROM departments WHERE id=?", params![dept_id])?;
    log_action(conn, "DEPT", &format!("ลบแผนก {}", dept_id), user_name);
    Ok(json!({"status":"success","softDeleted":false}))
}

pub fn add_department(ctx: &Ctx, conn: &Connection, name: &str, link: &str, user_name: &str) -> Res {
    let mut m = JMap::new();
    m.insert("name".into(), json!(name));
    m.insert("link".into(), json!(link));
    save_department(ctx, conn, &m, user_name)
}

pub fn update_department_link(ctx: &Ctx, conn: &Connection, idx_raw: &Value, new_link: &str, user_name: &str) -> Res {
    let depts = list_departments(conn)?;
    let idx = to_int(idx_raw);
    if idx < 0 || idx as usize >= depts.len() {
        return Ok(denied("แถวเกินช่วงข้อมูล"));
    }
    let id = to_string(&depts[idx as usize]["id"]);
    let Some(mut row) = get_department_by_id(conn, &id)? else { return Ok(denied("ไม่พบแผนก")) };
    row.insert("link".into(), json!(new_link));
    save_department(ctx, conn, &row, user_name)
}

pub fn delete_department(ctx: &Ctx, conn: &Connection, idx_raw: &Value, user_name: &str) -> Res {
    let depts = list_departments(conn)?;
    let idx = to_int(idx_raw);
    if idx < 0 || idx as usize >= depts.len() {
        return Ok(denied("แถวเกินช่วงข้อมูล"));
    }
    delete_department_by_id(ctx, conn, &to_string(&depts[idx as usize]["id"]), user_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(sanitize_dept_code("  ", 3), "D003");
        assert_eq!(sanitize_dept_code("ผธท.2 x!", 1), "ผธท.2x");
        let mut u = HashSet::new();
        assert_eq!(unique_dept_code("A", &mut u), "A");
        assert_eq!(unique_dept_code("A", &mut u), "A2");
    }

    #[test]
    fn access() {
        assert!(user_has_dept_access("ALL", "DEPT-001"));
        assert!(user_has_dept_access("DEPT-001, dept-002", "DEPT-002"));
        assert!(!user_has_dept_access("DEPT-001", ""));
        assert!(!user_has_dept_access("DEPT-001", "DEPT-009"));
    }

    #[test]
    fn schema_and_resolve() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT); CREATE TABLE projects(id TEXT, department TEXT); CREATE TABLE users(username TEXT, depts TEXT);
            CREATE TABLE dept_vault(id TEXT, department TEXT); CREATE TABLE maint_workflow(workflow_id TEXT, department TEXT);
            CREATE TABLE departments(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE, folder_link TEXT DEFAULT '');
            INSERT INTO departments(name,folder_link) VALUES('Alpha Dept','x'),('Beta','');
            INSERT INTO projects VALUES('p1','alpha dept'); INSERT INTO users VALUES('u','Beta');",
        )
        .unwrap();
        ensure_schema(&c).unwrap();
        assert_eq!(resolve_department_id(&c, "alpha dept"), "DEPT-001");
        assert_eq!(resolve_user_dept_ids(&c, "Beta, zzz"), "DEPT-002,zzz");
        let d: String = c.query_row("SELECT department_id FROM projects", [], |r| r.get(0)).unwrap();
        assert_eq!(d, "DEPT-001");
        assert_eq!(next_department_id(&c).unwrap(), "DEPT-003");
        ensure_schema(&c).unwrap();
    }
}
