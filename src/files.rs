//! Port of files.go — project file listing/upload/download/rename/move/delete, custom folders,
//! upload root and disk-path migration.
//!
//! Layout on disk (same as Go):  uploads/{แผนก}/{ชื่อโครงการ [รหัส]}/{หมวดหมู่}/{รายละเอียด}/file
//!
//! Path safety: every directory derived from DB values goes through `abs_dir_from_rel_dir`
//! (rejects `..`, absolute/prefix segments and anything resolving outside the upload root);
//! every stored file name goes through `safe_storage_name` before being joined to a directory.
#![allow(dead_code)]
use crate::auth;
use crate::error::{Res, R};
use crate::state::{App, Ctx, UserRecord};
use crate::util::*;
use axum::{
    extract::{Multipart, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

pub const FILE_CAT_MAINTENANCE: &str = "maintenance";
pub const FILE_CAT_MAINT_WORKFLOW: &str = "maint-workflow";
pub const FILE_CAT_LICENSE: &str = "license";
pub const FILE_CAT_LICENSE_HISTORY: &str = "license-history";
pub const FILE_CAT_INCIDENT: &str = "incident";
pub const FILE_CAT_PERMISSION: &str = "permission";
pub const FILE_CAT_PROJECT_INFO: &str = "project-info";
pub const FILE_CAT_CUSTOM: &str = "custom";

/// Process-wide copy of the upload root (Go: a.uploadRoot) so helpers called from other modules
/// with only a `&Connection` (e.g. `remove_project_upload_artifacts`) can find it.
static UPLOAD_ROOT: RwLock<Option<PathBuf>> = RwLock::new(None);

fn global_root() -> PathBuf {
    UPLOAD_ROOT.read().ok().and_then(|g| g.clone()).unwrap_or_default()
}

/// Go: initUploadRoot(dataDir) — uploads root = {data_dir}/uploads
pub fn init_upload_root(app: &App) {
    let root = app.cfg.data_dir.join("uploads");
    let _ = std::fs::create_dir_all(&root);
    if let Ok(mut w) = app.upload_root.write() {
        *w = root.clone();
    }
    if let Ok(mut g) = UPLOAD_ROOT.write() {
        *g = Some(root);
    }
}

fn app_root(app: &App) -> PathBuf {
    app.upload_root.read().map(|r| r.clone()).unwrap_or_default()
}

/// Go: CREATE TABLE statements for project_custom_folders / project_file_meta (main.go initSchema).
pub fn ensure_schema(conn: &Connection) -> R<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_custom_folders (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            name TEXT NOT NULL,
            disk_rel_dir TEXT DEFAULT '',
            created_by TEXT DEFAULT '',
            created_at TEXT DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS project_file_meta (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            category TEXT NOT NULL,
            context_id TEXT DEFAULT '',
            folder_id TEXT DEFAULT '',
            display_name TEXT NOT NULL,
            storage_name TEXT NOT NULL,
            disk_rel_dir TEXT DEFAULT '',
            mime_type TEXT DEFAULT 'application/octet-stream',
            size_bytes INTEGER NOT NULL DEFAULT 0,
            uploaded_by TEXT DEFAULT '',
            uploaded_at TEXT DEFAULT ''
        );",
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// small helpers
// ---------------------------------------------------------------------------------------------

/// Text column; NULL -> Err (Go: Scan into string fails on NULL), INTEGER/REAL converted like the Go driver.
fn tx(r: &Row, i: usize) -> rusqlite::Result<String> {
    use rusqlite::types::{Type, ValueRef as V};
    Ok(match r.get_ref(i)? {
        V::Text(b) | V::Blob(b) => String::from_utf8_lossy(b).into_owned(),
        V::Integer(n) => n.to_string(),
        V::Real(f) => f.to_string(),
        V::Null => return Err(rusqlite::Error::InvalidColumnType(i, String::new(), Type::Null)),
    })
}

/// Text column; NULL -> "".
fn txo(r: &Row, i: usize) -> String {
    tx(r, i).unwrap_or_default()
}

fn floor_boundary(s: &str, mut n: usize) -> usize {
    if n >= s.len() {
        return s.len();
    }
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    n
}

fn ceil_boundary(s: &str, mut n: usize) -> usize {
    while n < s.len() && !s.is_char_boundary(n) {
        n += 1;
    }
    n
}

fn is_forbidden_path_char(c: char) -> bool {
    matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 0x20
}

/// Go: sanitizeFolderLabel
pub fn sanitize_folder_label(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return "ไม่ระบุชื่อ".into();
    }
    let replaced: String = s.chars().map(|c| if is_forbidden_path_char(c) { '_' } else { c }).collect();
    // collapse whitespace runs into a single space
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c| c == ' ' || c == '.').to_string();
    if trimmed.is_empty() {
        return "ไม่ระบุชื่อ".into();
    }
    if trimmed.len() > 80 {
        return trimmed[..floor_boundary(&trimmed, 80)].to_string();
    }
    trimmed
}

pub fn category_label_th(category: &str) -> String {
    match category {
        FILE_CAT_MAINTENANCE => "การบำรุงรักษา".into(),
        FILE_CAT_MAINT_WORKFLOW => "Workflowบำรุงรักษา".into(),
        FILE_CAT_LICENSE => "วันหมดอายุใบอนุญาต".into(),
        FILE_CAT_LICENSE_HISTORY => "ประวัติใบอนุญาต".into(),
        FILE_CAT_INCIDENT => "เหตุการณ์และหนังสือ".into(),
        FILE_CAT_PERMISSION => "การขออนุญาต".into(),
        FILE_CAT_PROJECT_INFO => "ไฟล์และสัญญาโครงการ".into(),
        FILE_CAT_CUSTOM => "โฟลเดอร์อื่นๆ".into(),
        other => sanitize_folder_label(other),
    }
}

/// Go: sanitizePathSegment (ASCII-only legacy segment)
pub fn sanitize_path_segment(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return "_".into();
    }
    let b: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let out = b.trim_matches(|c| c == '.' || c == '_').to_string();
    if out.is_empty() {
        "_".into()
    } else {
        out
    }
}

fn short_project_id(project_id: &str) -> String {
    let p = project_id.trim();
    if p.len() <= 8 {
        return sanitize_path_segment(p);
    }
    let start = ceil_boundary(p, p.len() - 8);
    sanitize_path_segment(&p[start..])
}

fn format_date_folder_label(d: &str) -> String {
    let d = d.trim();
    if d.is_empty() {
        return "ไม่ระบุวัน".into();
    }
    if d.len() >= 10 {
        return d[..floor_boundary(d, 10)].to_string();
    }
    d.to_string()
}

fn short_workflow_group_key(g: &str) -> String {
    let mut g = g.trim();
    for p in ["NW::", "PHASE::", "INDIV::"] {
        g = g.strip_prefix(p).unwrap_or(g);
    }
    if g.is_empty() {
        return "workflow".into();
    }
    sanitize_folder_label(g)
}

fn maint_workflow_step_title(n: i64) -> Option<&'static str> {
    match n {
        1 => Some("บริษัทส่งหนังสือล้างแผง"),
        2 => Some("PEAส่งหนังสือแจ้งลูกค้า"),
        3 => Some("ดำเนินการล้างแผง"),
        4 => Some("บริษัทรายงานผลการล้างแผง"),
        5 => Some("PEAจัดส่งให้ลูกค้า"),
        _ => None,
    }
}

/// Go: sanitizeDisplayName
pub fn sanitize_display_name(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return "file".into();
    }
    let mut n: String = name.chars().map(|c| if c == '/' || c == '\\' { '_' } else { c }).collect();
    if n.len() > 240 {
        n.truncate(floor_boundary(&n, 240));
    }
    n
}

/// Go: filepath.Ext (last '.' of the last element), then lowercased + validated (fileStorageExt)
fn go_ext(name: &str) -> &str {
    let last = name.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    match name[last..].rfind('.') {
        Some(i) => &name[last + i..],
        None => "",
    }
}

pub fn file_storage_ext(name: &str) -> String {
    let ext = go_ext(name).to_lowercase();
    if ext.is_empty() || ext.len() > 12 {
        return String::new();
    }
    if !ext[1..].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        return String::new();
    }
    ext
}

/// A stored storage_name must be a bare file name (no separators, drive prefix or `..`).
pub fn safe_storage_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && !name.contains(['/', '\\', ':', '\0'])
}

/// Go: filepath.Join(parts...) then ToSlash — Windows semantics (both `/` and `\` separate), lexical Clean.
fn go_join_slash(parts: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for p in parts {
        for seg in p.split(['/', '\\']) {
            match seg {
                "" | "." => {}
                ".." => {
                    if matches!(out.last(), Some(l) if *l != "..") {
                        out.pop();
                    } else {
                        out.push("..");
                    }
                }
                s => out.push(s),
            }
        }
    }
    out.join("/")
}

fn move_or_copy(old: &Path, new: &Path) -> std::io::Result<()> {
    if std::fs::rename(old, new).is_ok() {
        return Ok(());
    }
    std::fs::copy(old, new)?;
    let _ = std::fs::remove_file(old);
    Ok(())
}

/// ลบโฟลเดอร์ `dir` และโฟลเดอร์ชั้นบนที่ว่างตามกัน แต่ไม่แตะ `root` เอง
/// ใช้ remove_dir ซึ่งลบได้เฉพาะโฟลเดอร์ที่ว่างจริง จึงไม่มีทางลบไฟล์
fn prune_empty_dirs(root: &Path, dir: &Path) {
    let Ok(root) = abs_root(root) else { return };
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d == root || !d.starts_with(&root) || std::fs::remove_dir(d).is_err() {
            return;
        }
        cur = d.parent();
    }
}

/// เก็บกวาดโฟลเดอร์ว่างที่ค้างอยู่ใต้ `dir` (ไม่ลบ `dir` เอง ไม่ตามลิงก์)
fn sweep_empty_dirs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            sweep_empty_dirs(&e.path());
            let _ = std::fs::remove_dir(e.path());
        }
    }
}

fn now_utc_rfc3339() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

// ---------------------------------------------------------------------------------------------
// project / department lookups (direct SQL; equivalent of getProjectByID & department helpers)
// ---------------------------------------------------------------------------------------------

struct Proj {
    company: String,
    project_name: String,
    main_project_name: String,
    short_name: String,
    department: String,
    department_id: String,
}

fn get_project(conn: &Connection, project_id: &str) -> R<Option<Proj>> {
    let id = project_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT company,project_name,main_project_name,short_name,department,COALESCE(department_id,'') FROM projects WHERE id=?",
            params![id],
            |r| {
                Ok(Proj {
                    company: txo(r, 0),
                    project_name: txo(r, 1),
                    main_project_name: txo(r, 2),
                    short_name: txo(r, 3),
                    department: txo(r, 4),
                    department_id: txo(r, 5),
                })
            },
        )
        .optional()?)
}

/// Go: projectDeptID
fn project_dept_id(p: &Proj) -> String {
    let id = p.department_id.trim();
    if !id.is_empty() {
        return id.to_string();
    }
    p.department.trim().to_string()
}

fn department_code_by_id(conn: &Connection, dept_id: &str) -> String {
    let d = dept_id.trim();
    if d.is_empty() {
        return String::new();
    }
    conn.query_row("SELECT COALESCE(code,'') FROM departments WHERE id=?", params![d], |r| Ok(txo(r, 0))).unwrap_or_default()
}

fn department_name_by_id(conn: &Connection, dept_id: &str) -> String {
    let d = dept_id.trim();
    if d.is_empty() {
        return String::new();
    }
    conn.query_row("SELECT name FROM departments WHERE id=?", params![d], |r| Ok(txo(r, 0))).unwrap_or_default()
}

fn resolve_department_id(conn: &Connection, id_or_name: &str) -> String {
    let v = id_or_name.trim();
    if v.is_empty() {
        return String::new();
    }
    if v.to_uppercase().starts_with("DEPT-") {
        if conn.query_row("SELECT id FROM departments WHERE id=?", params![v], |r| r.get::<_, String>(0)).is_ok() {
            return v.to_string();
        }
    }
    conn.query_row(
        "SELECT id FROM departments WHERE lower(trim(name))=lower(?) OR lower(trim(code))=lower(?)",
        params![v, v],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_default()
}

fn user_has_dept_access(dept_ids: &str, dept_id: &str) -> bool {
    let d = dept_id.trim();
    if d.is_empty() {
        return false;
    }
    let want = d.to_lowercase();
    for id in split_csv(dept_ids) {
        if id.eq_ignore_ascii_case("ALL") || id.to_lowercase() == want {
            return true;
        }
    }
    false
}

fn user_can_edit_project_dept(u: &UserRecord, dept_id: &str) -> bool {
    match normalize_user_role(&u.role) {
        "admin" => true,
        "editor" => user_has_dept_access(&u.effective_dept_ids(), dept_id),
        _ => false,
    }
}

fn user_can_view_dept(u: &UserRecord, dept_id: &str) -> bool {
    match normalize_user_role(&u.role) {
        "guest" => false,
        "admin" | "viewer" => true,
        _ => user_has_dept_access(&u.effective_dept_ids(), dept_id),
    }
}

/// Go: assertProjectFileAccess. Ok(Err(json)) = denied.
fn assert_project_file_access(conn: &Connection, user_name: &str, project_id: &str, require_edit: bool) -> R<Result<UserRecord, Value>> {
    let user = match auth::get_user_record(conn, user_name)? {
        Some(u) if normalize_user_role(&u.role) != "guest" => u,
        _ => return Ok(Err(denied("กรุณาเข้าสู่ระบบ"))),
    };
    let Some(project) = get_project(conn, project_id)? else {
        return Ok(Err(denied("ไม่พบโครงการ")));
    };
    let mut dept_id = project.department_id.trim().to_string();
    if dept_id.is_empty() {
        dept_id = resolve_department_id(conn, &project.department);
    }
    let ok = if require_edit { user_can_edit_project_dept(&user, &dept_id) } else { user_can_view_dept(&user, &dept_id) };
    if !ok {
        return Ok(Err(denied("ไม่มีสิทธิ์")));
    }
    Ok(Ok(user))
}

// ---------------------------------------------------------------------------------------------
// folder label / disk path building
// ---------------------------------------------------------------------------------------------

fn department_label_for_file(conn: &Connection, project_id: &str, category: &str, context_id: &str) -> R<String> {
    let unspecified = || sanitize_folder_label("ไม่ระบุแผนก");
    if category == FILE_CAT_MAINT_WORKFLOW {
        let cid = context_id.trim();
        if cid.is_empty() {
            return Ok(unspecified());
        }
        let dept_id = conn
            .query_row("SELECT COALESCE(department_id,'') FROM maint_workflow WHERE workflow_id=?", params![cid], |r| tx(r, 0))
            .ok();
        match dept_id {
            Some(d) if !d.trim().is_empty() => {
                let code = department_code_by_id(conn, &d);
                if code.is_empty() {
                    let name = department_name_by_id(conn, &d);
                    if name.is_empty() {
                        return Ok(unspecified());
                    }
                    return Ok(sanitize_folder_label(&name));
                }
                return Ok(sanitize_folder_label(&code));
            }
            _ => {
                let dept = conn.query_row("SELECT department FROM maint_workflow WHERE workflow_id=?", params![cid], |r| tx(r, 0)).unwrap_or_default();
                if dept.trim().is_empty() {
                    return Ok(unspecified());
                }
                return Ok(sanitize_folder_label(&dept));
            }
        }
    }
    let Some(project) = get_project(conn, project_id)? else {
        return Ok(unspecified());
    };
    let dept_id = project_dept_id(&project);
    if !dept_id.is_empty() {
        let code = department_code_by_id(conn, &dept_id);
        if !code.is_empty() {
            return Ok(sanitize_folder_label(&code));
        }
    }
    let dept = project.department.trim();
    if dept.is_empty() {
        return Ok(unspecified());
    }
    Ok(sanitize_folder_label(dept))
}

fn project_folder_label(conn: &Connection, project_id: &str) -> R<String> {
    let Some(p) = get_project(conn, project_id)? else {
        return Ok(sanitize_folder_label(&format!("โครงการ [{}]", short_project_id(project_id))));
    };
    let mut label = p.project_name.trim().to_string();
    if label.is_empty() {
        label = p.main_project_name.trim().to_string();
    }
    if label.is_empty() {
        label = p.short_name.trim().to_string();
    }
    if label.is_empty() {
        label = p.company.trim().to_string();
    }
    if label.is_empty() {
        label = "โครงการ".into();
    }
    let company = p.company.trim();
    if !company.is_empty() && company.to_lowercase() != label.to_lowercase() {
        label = format!("{}_{}", label, sanitize_folder_label(company));
    }
    Ok(sanitize_folder_label(&format!("{} [{}]", label, short_project_id(project_id))))
}

fn incident_context_base(context_id: &str) -> (String, String) {
    let c = context_id.trim();
    // รูปแบบ <rowId>:<ตัวระบุหนังสือ> (หนังสือรุ่นเดิม: vendor/pea/customer, รุ่นใหม่: L...)
    if let Some((b, suffix)) = c.rsplit_once(':') {
        if !b.is_empty() && !suffix.is_empty() {
            return (b.to_string(), suffix.to_string());
        }
    }
    (c.to_string(), String::new())
}

fn resolve_incident_folder_parts(conn: &Connection, context_id: &str) -> (String, String) {
    let (base, party) = incident_context_base(context_id);
    if base.is_empty() {
        return ("ไม่ระบุวัน".into(), "เหตุการณ์".into());
    }
    let q = conn.query_row(
        "SELECT COALESCE(case_title,''), COALESCE(title,''), COALESCE(event_date,'') FROM project_incidents WHERE id=?",
        params![base],
        |r| Ok((tx(r, 0)?, tx(r, 1)?, tx(r, 2)?)),
    );
    let Ok((case_title, title, event_date)) = q else {
        return (format_date_folder_label(""), sanitize_folder_label(&format!("เหตุ_{}", short_project_id(&base))));
    };
    let mut content = case_title.trim().to_string();
    if content.is_empty() {
        content = title.trim().to_string();
    }
    if content.is_empty() {
        content = "เหตุการณ์".into();
    }
    match party.as_str() {
        "vendor" => content.push_str("_บริษัท"),
        "pea" => content.push_str("_กฟภ"),
        "customer" => content.push_str("_ลูกค้า"),
        "" => {}
        other => content.push_str(&format!("_หนังสือ{}", other)),
    }
    (format_date_folder_label(&event_date), sanitize_folder_label(&content))
}

fn visit_label(visit_no: &str) -> String {
    if visit_no.trim().is_empty() {
        "ครั้งที่ไม่ระบุ".into()
    } else {
        format!("ครั้งที่{}", visit_no.trim())
    }
}

fn resolve_context_folder_label(conn: &Connection, category: &str, context_id: &str, folder_id: &str) -> R<String> {
    Ok(match category {
        FILE_CAT_MAINTENANCE => {
            let cid = context_id.trim();
            if cid.is_empty() {
                return Ok("ครั้งที่ไม่ระบุ".into());
            }
            let q = conn.query_row("SELECT visit_no, actual_date FROM maintenance WHERE row_id=?", params![cid], |r| Ok((tx(r, 0)?, tx(r, 1)?)));
            match q {
                Err(_) => sanitize_folder_label(&format!("ครั้งที่ไม่ระบุ [{}]", short_project_id(cid))),
                Ok((visit_no, actual)) => sanitize_folder_label(&format!("{}_เข้างาน{}", visit_label(&visit_no), format_date_folder_label(&actual))),
            }
        }
        FILE_CAT_MAINT_WORKFLOW => {
            let cid = context_id.trim();
            let step_no = folder_id.trim().parse::<i64>().unwrap_or(0);
            let step_title = match maint_workflow_step_title(step_no) {
                Some(t) => format!("ขั้นที่{}_{}", step_no, t),
                None => format!("ขั้นที่{}", step_no),
            };
            if cid.is_empty() {
                return Ok(sanitize_folder_label(&step_title));
            }
            let q = conn.query_row("SELECT group_key, visit_no FROM maint_workflow WHERE workflow_id=?", params![cid], |r| Ok((tx(r, 0)?, tx(r, 1)?)));
            match q {
                Err(_) => sanitize_folder_label(&format!("WF[{}]_{}", short_project_id(cid), step_title)),
                Ok((group_key, visit_no)) => {
                    let vl = visit_label(&visit_no);
                    let gl = short_workflow_group_key(&group_key);
                    if !gl.is_empty() && gl != "workflow" {
                        sanitize_folder_label(&format!("{}_{}_{}", vl, gl, step_title))
                    } else {
                        sanitize_folder_label(&format!("{}_{}", vl, step_title))
                    }
                }
            }
        }
        FILE_CAT_LICENSE => {
            let cid = context_id.trim();
            if cid.is_empty() {
                return Ok("ใบอนุญาต".into());
            }
            let q = conn.query_row(
                "SELECT license_no, expiry_date, custom_type_name, license_type_id FROM project_licenses WHERE id=?",
                params![cid],
                |r| Ok((tx(r, 0)?, tx(r, 1)?, tx(r, 2)?, tx(r, 3)?)),
            );
            match q {
                Err(_) => sanitize_folder_label(&format!("ใบ_{}", cid)),
                Ok((lic_no, expiry, custom_name, type_id)) => {
                    let mut type_name = custom_name;
                    if type_name.is_empty() {
                        type_name = conn.query_row("SELECT name FROM license_types WHERE id=?", params![type_id], |r| tx(r, 0)).unwrap_or_default();
                    }
                    if !lic_no.trim().is_empty() {
                        sanitize_folder_label(&format!("{}_หมด{}", lic_no.trim(), format_date_folder_label(&expiry)))
                    } else if !type_name.trim().is_empty() {
                        sanitize_folder_label(&format!("{}_หมด{}", type_name.trim(), format_date_folder_label(&expiry)))
                    } else {
                        sanitize_folder_label(&format!("หมดอายุ_{}", format_date_folder_label(&expiry)))
                    }
                }
            }
        }
        FILE_CAT_INCIDENT => {
            let (d, c) = resolve_incident_folder_parts(conn, context_id);
            sanitize_folder_label(&format!("{}_{}", d, c))
        }
        FILE_CAT_LICENSE_HISTORY => {
            let cid = context_id.trim();
            if cid.is_empty() {
                return Ok("ประวัติใบอนุญาต".into());
            }
            let q = conn.query_row(
                "SELECT license_no, expiry_date, start_date FROM project_license_history WHERE id=?",
                params![cid],
                |r| Ok((tx(r, 0)?, tx(r, 1)?, tx(r, 2)?)),
            );
            match q {
                Err(_) => sanitize_folder_label(&format!("ประวัติ_{}", cid)),
                Ok((lic_no, expiry, start)) => {
                    if !lic_no.trim().is_empty() {
                        sanitize_folder_label(&format!("{}_{}ถึง{}", lic_no.trim(), format_date_folder_label(&start), format_date_folder_label(&expiry)))
                    } else {
                        sanitize_folder_label(&format!("รอบ_{}ถึง{}", format_date_folder_label(&start), format_date_folder_label(&expiry)))
                    }
                }
            }
        }
        FILE_CAT_CUSTOM => {
            let fid = folder_id.trim();
            if fid.is_empty() {
                return Ok("โฟลเดอร์".into());
            }
            match conn.query_row("SELECT name FROM project_custom_folders WHERE id=?", params![fid], |r| tx(r, 0)) {
                Err(_) => sanitize_folder_label(fid),
                Ok(name) => sanitize_folder_label(&name),
            }
        }
        FILE_CAT_PERMISSION => "เอกสารขออนุญาต".into(),
        FILE_CAT_PROJECT_INFO => "ไฟล์และสัญญา".into(),
        _ => "เอกสาร".into(),
    })
}

/// Go: buildFileDiskRelDir
pub fn build_file_disk_rel_dir(conn: &Connection, project_id: &str, category: &str, context_id: &str, folder_id: &str) -> R<String> {
    let dept = department_label_for_file(conn, project_id, category, context_id)?;
    let job = project_folder_label(conn, project_id)?;
    let cat = category_label_th(category);
    if category == FILE_CAT_INCIDENT {
        let (d, c) = resolve_incident_folder_parts(conn, context_id);
        return Ok(go_join_slash(&[&dept, &job, &cat, &d, &c]));
    }
    let ctx_label = resolve_context_folder_label(conn, category, context_id, folder_id)?;
    Ok(go_join_slash(&[&dept, &job, &cat, &ctx_label]))
}

fn file_path_label(conn: &Connection, pid: &str, cat: &str, ctx_id: &str, fld: &str) -> String {
    build_file_disk_rel_dir(conn, pid, cat, ctx_id, fld).map(|r| r.replace('/', " / ")).unwrap_or_default()
}

fn abs_root(root: &Path) -> R<PathBuf> {
    Ok(std::path::absolute(root)?)
}

/// Go: absDirFromRelDir — joins `rel_dir` under `root`, refusing anything that could leave it.
pub fn abs_dir_from_rel_dir(root: &Path, rel_dir: &str) -> R<PathBuf> {
    let rel = rel_dir.trim().replace('\\', "/");
    if rel.is_empty() || rel.contains("..") {
        return Err("invalid path".into());
    }
    let abs_root = abs_root(root)?;
    let mut dir = abs_root.clone();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        // a drive prefix ("C:"), NUL or stream marker would make PathBuf::push replace the whole path
        if seg.contains([':', '\0']) {
            return Err("path traversal blocked".into());
        }
        dir.push(seg);
    }
    if !dir.starts_with(&abs_root) {
        return Err("path traversal blocked".into());
    }
    Ok(dir)
}

fn file_disk_dir_legacy(root: &Path, project_id: &str, category: &str, context_id: &str, folder_id: &str) -> R<PathBuf> {
    let pid = sanitize_path_segment(project_id);
    let cat = sanitize_path_segment(category);
    if pid == "_" || cat == "_" {
        return Err("invalid path".into());
    }
    let abs_root = abs_root(root)?;
    let mut dir = abs_root.clone();
    dir.push(pid);
    dir.push(cat);
    match category {
        FILE_CAT_MAINTENANCE | FILE_CAT_LICENSE | FILE_CAT_LICENSE_HISTORY | FILE_CAT_INCIDENT => dir.push(sanitize_path_segment(context_id)),
        FILE_CAT_CUSTOM => dir.push(sanitize_path_segment(folder_id)),
        _ => dir.push("_"),
    }
    if !dir.starts_with(&abs_root) {
        return Err("path traversal blocked".into());
    }
    Ok(dir)
}

#[derive(Clone, Debug, Default)]
struct FileRec {
    id: String,
    project_id: String,
    category: String,
    context_id: String,
    folder_id: String,
    display_name: String,
    storage_name: String,
    disk_rel_dir: String,
    mime_type: String,
    size_bytes: i64,
    uploaded_by: String,
    uploaded_at: String,
}

const FILE_COLS: &str = "id,project_id,category,context_id,folder_id,display_name,storage_name,COALESCE(disk_rel_dir,''),mime_type,size_bytes,uploaded_by,uploaded_at";

fn rec_from_row(r: &Row) -> FileRec {
    FileRec {
        id: txo(r, 0),
        project_id: txo(r, 1),
        category: txo(r, 2),
        context_id: txo(r, 3),
        folder_id: txo(r, 4),
        display_name: txo(r, 5),
        storage_name: txo(r, 6),
        disk_rel_dir: txo(r, 7),
        mime_type: txo(r, 8),
        size_bytes: r.get::<_, i64>(9).unwrap_or(0),
        uploaded_by: txo(r, 10),
        uploaded_at: txo(r, 11),
    }
}

fn file_record_by_id(conn: &Connection, file_id: &str) -> R<Option<FileRec>> {
    let id = file_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    Ok(conn
        .query_row(&format!("SELECT {} FROM project_file_meta WHERE id=?", FILE_COLS), params![id], |r| Ok(rec_from_row(r)))
        .optional()?)
}

/// Go: fileRecordAbsDir
fn file_record_abs_dir(conn: &Connection, root: &Path, rec: &FileRec) -> R<PathBuf> {
    if !rec.disk_rel_dir.trim().is_empty() {
        return abs_dir_from_rel_dir(root, &rec.disk_rel_dir);
    }
    if let Ok(rel) = build_file_disk_rel_dir(conn, &rec.project_id, &rec.category, &rec.context_id, &rec.folder_id) {
        if let Ok(dir) = abs_dir_from_rel_dir(root, &rel) {
            if rec.storage_name.is_empty() {
                return Ok(dir);
            }
            if safe_storage_name(&rec.storage_name) && dir.join(&rec.storage_name).exists() {
                return Ok(dir);
            }
        }
    }
    file_disk_dir_legacy(root, &rec.project_id, &rec.category, &rec.context_id, &rec.folder_id)
}

/// ที่อยู่ไฟล์จริงของรายการ `file_id` ในโฟลเดอร์ uploads ที่มากับไฟล์สำรอง (None = ไม่มีตัวไฟล์)
pub fn incoming_file_path(src: &Connection, src_root: &Path, file_id: &str) -> Option<PathBuf> {
    let rec = file_record_by_id(src, file_id).ok()??;
    let p = disk_path_of(&file_record_abs_dir(src, src_root, &rec).ok()?, &rec.storage_name).ok()?;
    p.is_file().then_some(p)
}

/// คัดลอกไฟล์จากไฟล์สำรองเข้าโฟลเดอร์ปกติของรายการที่เพิ่งเพิ่ม โดยไม่ทับไฟล์ที่มีอยู่
pub fn store_incoming_file(conn: &Connection, root: &Path, file_id: &str, from: &Path) -> R<PathBuf> {
    let rec = file_record_by_id(conn, file_id)?.ok_or("ไม่พบรายการไฟล์")?;
    let rel = build_file_disk_rel_dir(conn, &rec.project_id, &rec.category, &rec.context_id, &rec.folder_id)?;
    let dir = abs_dir_from_rel_dir(root, &rel)?;
    std::fs::create_dir_all(&dir)?;
    let name = unique_readable_storage_name(&dir, &rec.display_name);
    let to = dir.join(&name);
    std::fs::copy(from, &to)?;
    conn.execute("UPDATE project_file_meta SET storage_name=?,disk_rel_dir=? WHERE id=?", params![name, rel, file_id])?;
    Ok(to)
}

fn disk_path_of(dir: &Path, storage_name: &str) -> R<PathBuf> {
    if !safe_storage_name(storage_name) {
        return Err("invalid storage name".into());
    }
    Ok(dir.join(storage_name))
}

fn unique_readable_storage_name(dir: &Path, display_name: &str) -> String {
    let ext = file_storage_ext(display_name);
    let base_name = display_name.strip_suffix(ext.as_str()).unwrap_or(display_name);
    let mut base = sanitize_folder_label(base_name);
    if base.is_empty() || base == "ไม่ระบุชื่อ" {
        base = "ไฟล์".into();
    }
    let mut candidate = format!("{}{}", base, ext);
    for i in 0..100 {
        if i > 0 {
            candidate = format!("{}_{}{}", base, i + 1, ext);
        }
        if let Err(e) = std::fs::metadata(dir.join(&candidate)) {
            if e.kind() == std::io::ErrorKind::NotFound {
                return candidate;
            }
        }
    }
    format!("{}_{}{}", base, &uuid::Uuid::new_v4().simple().to_string().to_uppercase()[..4], ext)
}

// ---------------------------------------------------------------------------------------------
// RPC operations
// ---------------------------------------------------------------------------------------------

fn list_project_files(conn: &Connection, query: &JMap, user_name: &str) -> Res {
    let g = |k: &str| query.get(k).map(|v| to_string(v).trim().to_string()).unwrap_or_default();
    let mut project_id = g("projectId");
    if project_id.is_empty() {
        project_id = g("ProjectID");
    }
    let category = g("category");
    let context_id = g("contextId");
    let folder_id = g("folderId");
    if let Err(d) = assert_project_file_access(conn, user_name, &project_id, false)? {
        return Ok(d);
    }
    let mut q = format!("SELECT {} FROM project_file_meta WHERE project_id=?", FILE_COLS);
    let mut args: Vec<String> = vec![project_id];
    if !category.is_empty() {
        q.push_str(" AND category=?");
        args.push(category);
    }
    if !context_id.is_empty() {
        q.push_str(" AND context_id=?");
        args.push(context_id);
    }
    if !folder_id.is_empty() {
        q.push_str(" AND folder_id=?");
        args.push(folder_id);
    }
    q.push_str(" ORDER BY uploaded_at DESC, display_name ASC");
    let mut stmt = conn.prepare(&q)?;
    let recs: Vec<FileRec> = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| Ok(rec_from_row(r)))?.collect::<Result<_, _>>()?;
    let files: Vec<Value> = recs
        .into_iter()
        .map(|f| {
            let path_label = file_path_label(conn, &f.project_id, &f.category, &f.context_id, &f.folder_id);
            json!({
                "ID": f.id, "ProjectID": f.project_id, "Category": f.category, "ContextID": f.context_id, "FolderID": f.folder_id,
                "DisplayName": f.display_name, "StorageName": f.storage_name, "DiskRelDir": f.disk_rel_dir, "PathLabel": path_label,
                "MimeType": f.mime_type, "SizeBytes": f.size_bytes, "UploadedBy": f.uploaded_by, "UploadedAt": f.uploaded_at
            })
        })
        .collect();
    Ok(json!({"status":"success","files":files}))
}

fn delete_project_file_at(conn: &Connection, root: &Path, file_id: &str, user_name: &str) -> Res {
    let Some(rec) = file_record_by_id(conn, file_id)? else {
        return Ok(denied("ไม่พบไฟล์"));
    };
    if let Err(d) = assert_project_file_access(conn, user_name, &rec.project_id, true)? {
        return Ok(d);
    }
    let dir = file_record_abs_dir(conn, root, &rec)?;
    if let Ok(p) = disk_path_of(&dir, &rec.storage_name) {
        if p.exists() {
            let _ = std::fs::remove_file(p);
        }
    }
    prune_empty_dirs(root, &dir);
    conn.execute("DELETE FROM project_file_meta WHERE id=?", params![file_id])?;
    auth::log_action(conn, "PROJECT_FILE", &format!("ลบไฟล์ {}", rec.display_name), user_name);
    Ok(ok_status())
}

/// Go: deleteProjectFile
pub fn delete_project_file(conn: &Connection, file_id: &str, user_name: &str) -> Res {
    delete_project_file_at(conn, &global_root(), file_id, user_name)
}

fn rename_project_file(conn: &Connection, root: &Path, file_id: &str, new_name: &str, user_name: &str) -> Res {
    let Some(rec) = file_record_by_id(conn, file_id)? else {
        return Ok(denied("ไม่พบไฟล์"));
    };
    if let Err(d) = assert_project_file_access(conn, user_name, &rec.project_id, true)? {
        return Ok(d);
    }
    let new_name = sanitize_display_name(new_name);
    if new_name.is_empty() {
        return Ok(denied("ชื่อไฟล์ไม่ถูกต้อง"));
    }
    let dir = file_record_abs_dir(conn, root, &rec)?;
    let old_path = disk_path_of(&dir, &rec.storage_name)?;
    let new_storage = unique_readable_storage_name(&dir, &new_name);
    let new_path = dir.join(&new_storage);
    if old_path != new_path && old_path.exists() {
        if std::fs::rename(&old_path, &new_path).is_err() {
            if std::fs::copy(&old_path, &new_path).is_err() {
                return Ok(denied("เปลี่ยนชื่อไฟล์บนดิสก์ไม่สำเร็จ"));
            }
            let _ = std::fs::remove_file(&old_path);
        }
    }
    conn.execute("UPDATE project_file_meta SET display_name=?, storage_name=? WHERE id=?", params![new_name, new_storage, file_id])?;
    Ok(json!({"status":"success","displayName":new_name,"storageName":new_storage}))
}

fn move_project_file(conn: &Connection, root: &Path, data: &JMap, user_name: &str) -> Res {
    let g = |k: &str| data.get(k).map(|v| to_string(v).trim().to_string()).unwrap_or_default();
    let mut file_id = g("fileId");
    if file_id.is_empty() {
        file_id = g("id");
    }
    let mut target_category = g("targetCategory");
    let mut target_context_id = g("targetContextId");
    let mut target_folder_id = g("targetFolderId");
    let Some(rec) = file_record_by_id(conn, &file_id)? else {
        return Ok(denied("ไม่พบไฟล์"));
    };
    let project_id = rec.project_id.clone();
    if let Err(d) = assert_project_file_access(conn, user_name, &project_id, true)? {
        return Ok(d);
    }
    if target_category.is_empty() {
        target_category = rec.category.clone();
    }
    match target_category.as_str() {
        FILE_CAT_MAINTENANCE | FILE_CAT_LICENSE | FILE_CAT_LICENSE_HISTORY | FILE_CAT_INCIDENT => {
            if target_context_id.is_empty() {
                return Ok(denied("ต้องระบุ context สำหรับหมวดนี้"));
            }
        }
        FILE_CAT_MAINT_WORKFLOW => {
            if target_context_id.is_empty() || target_folder_id.is_empty() {
                return Ok(denied("ต้องระบุ workflow และขั้นตอน"));
            }
        }
        FILE_CAT_CUSTOM => {
            if target_folder_id.is_empty() {
                return Ok(denied("ต้องระบุโฟลเดอร์"));
            }
            let fp = conn.query_row("SELECT project_id FROM project_custom_folders WHERE id=?", params![target_folder_id], |r| tx(r, 0));
            match fp {
                Err(_) => return Ok(denied("ไม่พบโฟลเดอร์")),
                Ok(p) if p != project_id => return Ok(denied("โฟลเดอร์ไม่ตรงกับโครงการ")),
                _ => {}
            }
        }
        _ => {
            target_context_id.clear();
            target_folder_id.clear();
        }
    }
    let old_dir = file_record_abs_dir(conn, root, &rec)?;
    let new_rel = build_file_disk_rel_dir(conn, &project_id, &target_category, &target_context_id, &target_folder_id)?;
    let new_dir = abs_dir_from_rel_dir(root, &new_rel)?;
    std::fs::create_dir_all(&new_dir)?;
    let old_path = disk_path_of(&old_dir, &rec.storage_name)?;
    let new_path = disk_path_of(&new_dir, &rec.storage_name)?;
    if old_path != new_path {
        if let Err(e) = move_or_copy(&old_path, &new_path) {
            prune_empty_dirs(root, &new_dir);
            return Ok(denied(&format!("ย้ายไฟล์ไม่สำเร็จ: {}", e)));
        }
    }
    conn.execute(
        "UPDATE project_file_meta SET category=?,context_id=?,folder_id=?,disk_rel_dir=? WHERE id=?",
        params![target_category, target_context_id, target_folder_id, new_rel, file_id],
    )?;
    prune_empty_dirs(root, &old_dir);
    Ok(ok_status())
}

/// Shared body of migrateMaintWorkflowDiskFiles / migrateLicenseFilesToHistory.
fn migrate_files_between_contexts(
    conn: &Connection,
    root: &Path,
    project_id: &str,
    from_cat: &str,
    from_ctx: &str,
    to_cat: &str,
    to_ctx: &str,
) -> R<()> {
    migrate_files_between_contexts_f(conn, root, project_id, from_cat, from_ctx, to_cat, to_ctx, false, "")
}

/// keep_folder=true: คง folder_id เดิม (เช่น เลขขั้นของ workflow) ถ้าว่างใช้ default_folder
#[allow(clippy::too_many_arguments)]
fn migrate_files_between_contexts_f(
    conn: &Connection,
    root: &Path,
    project_id: &str,
    from_cat: &str,
    from_ctx: &str,
    to_cat: &str,
    to_ctx: &str,
    keep_folder: bool,
    default_folder: &str,
) -> R<()> {
    let ids: Vec<String> = {
        let mut stmt = conn.prepare("SELECT id FROM project_file_meta WHERE project_id=? AND category=? AND context_id=?")?;
        let rows = stmt.query_map(params![project_id, from_cat, from_ctx], |r| tx(r, 0))?.collect::<Result<_, _>>()?;
        rows
    };
    for file_id in ids {
        let Ok(Some(rec)) = file_record_by_id(conn, &file_id) else { continue };
        let Ok(old_dir) = file_record_abs_dir(conn, root, &rec) else { continue };
        let new_folder: String = if keep_folder {
            let cur = rec.folder_id.trim();
            if cur.is_empty() { default_folder.to_string() } else { cur.to_string() }
        } else { String::new() };
        let Ok(new_rel) = build_file_disk_rel_dir(conn, project_id, to_cat, to_ctx, &new_folder) else { continue };
        let Ok(new_dir) = abs_dir_from_rel_dir(root, &new_rel) else { continue };
        if std::fs::create_dir_all(&new_dir).is_err() {
            continue;
        }
        let (Ok(old_path), Ok(new_path)) = (disk_path_of(&old_dir, &rec.storage_name), disk_path_of(&new_dir, &rec.storage_name)) else { continue };
        if old_path != new_path && move_or_copy(&old_path, &new_path).is_err() {
            prune_empty_dirs(root, &new_dir);
            continue;
        }
        prune_empty_dirs(root, &old_dir);
        let _ = conn.execute(
            "UPDATE project_file_meta SET category=?,context_id=?,folder_id=?,disk_rel_dir=? WHERE id=?",
            params![to_cat, to_ctx, new_folder, new_rel, file_id],
        );
    }
    Ok(())
}

/// Go: migrateMaintWorkflowDiskFiles
pub fn migrate_maint_workflow_disk_files(conn: &Connection, wf_id: &str, maint_row_id: &str, project_id: &str) -> R<()> {
    let (wf, row, pid) = (wf_id.trim(), maint_row_id.trim(), project_id.trim());
    if wf.is_empty() || row.is_empty() || pid.is_empty() {
        return Ok(());
    }
    // คง folder_id (= เลขขั้น) ไว้ เพื่อให้ย้ายกลับตอนเปิดแก้ไขแล้วไฟล์อยู่ขั้นเดิม
    migrate_files_between_contexts_f(conn, &global_root(), pid, FILE_CAT_MAINT_WORKFLOW, wf, FILE_CAT_MAINTENANCE, row, true, "")
}

/// ตัดช่องว่าง/เครื่องหมายออก ให้ "มท 5303.19/36533" ตรงกับ "มท5303.19-36533"
fn letter_key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// ชื่อไฟล์มีเลขหนังสือนี้อยู่ (ไม่นับกรณีเลขยาวกว่า เช่น 67 กับ 670)
fn name_has_letter(name_key: &str, key: &str) -> bool {
    key.chars().count() >= 6
        && name_key.match_indices(key).any(|(i, m)| !name_key[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// หาเลขขั้นของไฟล์ที่ข้อมูลขั้นหายไป (เวอร์ชันเก่าล้างค่านี้ตอนปิดงาน หรือเหมาเป็นขั้น 3)
/// files = (folder_id, ชื่อไฟล์, เวลาอัปโหลด) ; letters = (ขั้น, เลขหนังสือ) เรียงตามขั้น
/// 1) เทียบเลขหนังสือในชื่อไฟล์  2) ไฟล์ที่อัปโหลดห่างกันไม่เกิน 60 วินาทีถือเป็นชุดเดียวกัน
fn infer_file_steps(files: &[(String, String, String)], letters: &[(i64, String)]) -> Vec<Option<i64>> {
    let keys: Vec<(i64, String)> = letters
        .iter()
        .flat_map(|(n, l)| l.split(',').map(move |x| (*n, letter_key(x))))
        .collect();
    let by_name: Vec<Option<i64>> = files
        .iter()
        .map(|(folder, name, _)| {
            if !matches!(folder.trim(), "" | "3") {
                return None;
            }
            let nk = letter_key(name);
            keys.iter().find(|(_, k)| name_has_letter(&nk, k)).map(|(n, _)| *n)
        })
        .collect();
    let ts: Vec<Option<i64>> = files.iter().map(|f| chrono::DateTime::parse_from_rfc3339(f.2.trim()).ok().map(|t| t.timestamp())).collect();
    (0..files.len())
        .map(|i| {
            if by_name[i].is_some() || !matches!(files[i].0.trim(), "" | "3") {
                return by_name[i];
            }
            let t = ts[i]?;
            (0..files.len())
                .filter(|&j| files[j].0.trim() == files[i].0.trim())
                .filter_map(|j| Some(((ts[j]? - t).abs(), by_name[j]?)))
                .filter(|(d, _)| *d <= 60)
                .min_by_key(|(d, _)| *d)
                .map(|(_, n)| n)
        })
        .collect()
}

/// ใส่เลขขั้นให้ไฟล์ของประวัติก่อนย้ายกลับเข้า workflow (path ของหมวดบำรุงรักษาไม่ขึ้นกับ folder_id จึงไม่ต้องย้ายไฟล์)
fn restore_file_steps(conn: &Connection, wf: &str, row: &str, pid: &str) -> R<()> {
    let mut st = conn.prepare("SELECT step_no,letter_no FROM maint_workflow_steps WHERE workflow_id=? ORDER BY step_no")?;
    let letters: Vec<(i64, String)> = st.query_map([wf], |r| Ok((r.get(0)?, txo(r, 1))))?.collect::<Result<_, _>>()?;
    let mut st = conn.prepare("SELECT id,folder_id,display_name,uploaded_at FROM project_file_meta WHERE project_id=? AND category=? AND context_id=?")?;
    let rows: Vec<(String, (String, String, String))> = st
        .query_map(params![pid, FILE_CAT_MAINTENANCE, row], |r| Ok((txo(r, 0), (txo(r, 1), txo(r, 2), txo(r, 3)))))?
        .collect::<Result<_, _>>()?;
    let files: Vec<_> = rows.iter().map(|x| x.1.clone()).collect();
    for ((id, _), step) in rows.iter().zip(infer_file_steps(&files, &letters)) {
        if let Some(n) = step {
            conn.execute("UPDATE project_file_meta SET folder_id=? WHERE id=?", params![n.to_string(), id])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod step_tests {
    use super::infer_file_steps;
    fn f(folder: &str, name: &str, at: &str) -> (String, String, String) {
        (folder.into(), name.into(), format!("2026-12-24T12:{}Z", at))
    }
    #[test]
    fn infers_steps_from_letters_and_upload_batch() {
        let letters = vec![
            (1, "TC-PML-2026-670, TC-PML-2026-672".to_string()),
            (2, "มท 5303.19/34574".to_string()),
            (3, String::new()),
            (4, "TC-PML-2026-873, TC-PML-2026-672".to_string()),
        ];
        let files = vec![
            f("3", "TC-PML-2026-672 แผน.pdf", "21:48"),
            f("3", "TC-PML-2026-873 รายงาน.pdf", "24:44"),
            f("3", "TC-PML-2026-875 รายงาน.pdf", "24:44"),
            f("", "มท5303.19-34574 แจ้งแผน.pdf", "22:10"),
            f("", "รายชื่อ.pdf", "22:31"),
            f("3", "รูปล้างแผง.jpg", "40:00"),
            f("5", "TC-PML-2026-670.pdf", "21:48"),
            f("", "TC-PML-2026-6701.pdf", "50:00"),
        ];
        assert_eq!(infer_file_steps(&files, &letters), vec![Some(1), Some(4), Some(4), Some(2), Some(2), None, None, None]);
    }
}

/// ย้ายไฟล์ของประวัติบำรุงรักษากลับเป็นไฟล์ของ workflow (ใช้ตอนเปิดแก้ไข workflow ที่ปิดงานแล้ว)
pub fn migrate_maint_disk_files_back_to_workflow(conn: &Connection, wf_id: &str, maint_row_id: &str, project_id: &str) -> R<()> {
    let (wf, row, pid) = (wf_id.trim(), maint_row_id.trim(), project_id.trim());
    if wf.is_empty() || row.is_empty() || pid.is_empty() {
        return Ok(());
    }
    restore_file_steps(conn, wf, row, pid)?;
    // ไฟล์ที่ไม่รู้ว่าอยู่ขั้นไหน (ข้อมูลเก่า) ให้อยู่ขั้น 3 (ดำเนินการล้างแผง)
    migrate_files_between_contexts_f(conn, &global_root(), pid, FILE_CAT_MAINTENANCE, row, FILE_CAT_MAINT_WORKFLOW, wf, true, "3")
}

/// Go: migrateLicenseFilesToHistory
pub fn migrate_license_files_to_history(conn: &Connection, project_id: &str, license_id: &str, hist_id: &str) -> R<()> {
    let (pid, lic, hist) = (project_id.trim(), license_id.trim(), hist_id.trim());
    if pid.is_empty() || lic.is_empty() || hist.is_empty() {
        return Ok(());
    }
    migrate_files_between_contexts(conn, &global_root(), pid, FILE_CAT_LICENSE, lic, FILE_CAT_LICENSE_HISTORY, hist)
}

fn create_custom_folder(conn: &Connection, root: &Path, project_id: &str, name: &str, user_name: &str) -> Res {
    let project_id = project_id.trim();
    let mut name = name.trim().to_string();
    if project_id.is_empty() || name.is_empty() {
        return Ok(denied("ข้อมูลไม่ครบ"));
    }
    if name.len() > 120 {
        name.truncate(floor_boundary(&name, 120));
    }
    if let Err(d) = assert_project_file_access(conn, user_name, project_id, true)? {
        return Ok(d);
    }
    let id = new_id("CF");
    conn.execute(
        "INSERT INTO project_custom_folders(id,project_id,name,disk_rel_dir,created_by,created_at) VALUES(?,?,?,?,?,?)",
        params![id, project_id, name, "", user_name, now_utc_rfc3339()],
    )?;
    let rel = build_file_disk_rel_dir(conn, project_id, FILE_CAT_CUSTOM, "", &id)?;
    conn.execute("UPDATE project_custom_folders SET disk_rel_dir=? WHERE id=?", params![rel, id])?;
    let dir = abs_dir_from_rel_dir(root, &rel)?;
    std::fs::create_dir_all(&dir)?;
    Ok(json!({"status":"success","id":id,"name":name,"diskRelDir":rel}))
}

fn list_custom_folders(conn: &Connection, project_id: &str, user_name: &str) -> Res {
    let project_id = project_id.trim();
    if let Err(d) = assert_project_file_access(conn, user_name, project_id, false)? {
        return Ok(d);
    }
    let mut stmt = conn.prepare("SELECT id,project_id,name,created_by,created_at FROM project_custom_folders WHERE project_id=? ORDER BY name ASC")?;
    let folders: Vec<Value> = stmt
        .query_map(params![project_id], |r| Ok(json!({"ID":txo(r,0),"ProjectID":txo(r,1),"Name":txo(r,2),"CreatedBy":txo(r,3),"CreatedAt":txo(r,4)})))?
        .collect::<Result<_, _>>()?;
    Ok(json!({"status":"success","folders":folders}))
}

fn delete_custom_folder(conn: &Connection, root: &Path, folder_id: &str, user_name: &str) -> Res {
    let folder_id = folder_id.trim();
    let q = conn.query_row(
        "SELECT project_id,name,COALESCE(disk_rel_dir,'') FROM project_custom_folders WHERE id=?",
        params![folder_id],
        |r| Ok((tx(r, 0)?, tx(r, 1)?, tx(r, 2)?)),
    );
    let Ok((project_id, name, disk_rel_dir)) = q else {
        return Ok(denied("ไม่พบโฟลเดอร์"));
    };
    if let Err(d) = assert_project_file_access(conn, user_name, &project_id, true)? {
        return Ok(d);
    }
    let ids: Vec<String> = {
        let mut stmt = conn.prepare("SELECT id FROM project_file_meta WHERE folder_id=?")?;
        let v = stmt.query_map(params![folder_id], |r| tx(r, 0))?.collect::<Result<_, _>>()?;
        v
    };
    for fid in ids {
        delete_project_file_at(conn, root, &fid, user_name)?;
    }
    if !disk_rel_dir.is_empty() {
        if let Ok(dir) = abs_dir_from_rel_dir(root, &disk_rel_dir) {
            let _ = std::fs::remove_dir_all(&dir);
            if let Some(up) = dir.parent() {
                prune_empty_dirs(root, up);
            }
        }
    } else if let Ok(dir) = file_disk_dir_legacy(root, &project_id, FILE_CAT_CUSTOM, "", folder_id) {
        let _ = std::fs::remove_dir_all(dir);
    }
    conn.execute("DELETE FROM project_custom_folders WHERE id=?", params![folder_id])?;
    auth::log_action(conn, "PROJECT_FILE", &format!("ลบโฟลเดอร์ {}", name), user_name);
    Ok(ok_status())
}

/// Moves one file to the directory computed from its current DB context (Go: relocateSingleProjectFile).
fn relocate_single_project_file(conn: &Connection, root: &Path, f: &FileRec) -> R<()> {
    let new_rel = build_file_disk_rel_dir(conn, &f.project_id, &f.category, &f.context_id, &f.folder_id)?;
    if new_rel.trim().is_empty() {
        return Ok(());
    }
    let cur_dir = file_record_abs_dir(conn, root, f)?;
    let new_dir = abs_dir_from_rel_dir(root, &new_rel)?;
    if f.disk_rel_dir == new_rel && cur_dir == new_dir {
        return Ok(());
    }
    let src = disk_path_of(&cur_dir, &f.storage_name)?;
    if !src.exists() {
        return Ok(());
    }
    if cur_dir != new_dir {
        std::fs::create_dir_all(&new_dir)?;
        let dst = disk_path_of(&new_dir, &f.storage_name)?;
        move_or_copy(&src, &dst)?;
        prune_empty_dirs(root, &cur_dir);
    }
    conn.execute("UPDATE project_file_meta SET disk_rel_dir=? WHERE id=?", params![new_rel, f.id])?;
    Ok(())
}

fn select_recs(conn: &Connection, where_clause: &str, args: &[&dyn rusqlite::ToSql]) -> R<Vec<FileRec>> {
    let mut stmt = conn.prepare(&format!("SELECT {} FROM project_file_meta WHERE {}", FILE_COLS, where_clause))?;
    let v = stmt.query_map(args, |r| Ok(rec_from_row(r)))?.collect::<Result<_, _>>()?;
    Ok(v)
}

fn migrate_project_file_disk_paths_at(conn: &Connection, root: &Path) -> R<()> {
    if root.as_os_str().is_empty() {
        return Ok(());
    }
    for r in select_recs(conn, "1=1", &[])? {
        let Ok(new_rel) = build_file_disk_rel_dir(conn, &r.project_id, &r.category, &r.context_id, &r.folder_id) else { continue };
        if new_rel.trim().is_empty() {
            continue;
        }
        let Ok(cur_dir) = file_record_abs_dir(conn, root, &r) else { continue };
        let Ok(new_dir) = abs_dir_from_rel_dir(root, &new_rel) else { continue };
        if r.disk_rel_dir == new_rel && cur_dir == new_dir {
            continue;
        }
        let Ok(src) = disk_path_of(&cur_dir, &r.storage_name) else { continue };
        if !src.exists() {
            continue;
        }
        if cur_dir != new_dir {
            if std::fs::create_dir_all(&new_dir).is_err() {
                continue;
            }
            let Ok(dst) = disk_path_of(&new_dir, &r.storage_name) else { continue };
            if move_or_copy(&src, &dst).is_err() {
                continue;
            }
        }
        let _ = conn.execute("UPDATE project_file_meta SET disk_rel_dir=? WHERE id=?", params![new_rel, r.id]);
    }
    let folders: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT id,project_id,COALESCE(disk_rel_dir,'') FROM project_custom_folders")?;
        let v = stmt.query_map([], |r| Ok((txo(r, 0), txo(r, 1), txo(r, 2))))?.collect::<Result<_, _>>()?;
        v
    };
    for (fid, pid, stored) in folders {
        let Ok(new_rel) = build_file_disk_rel_dir(conn, &pid, FILE_CAT_CUSTOM, "", &fid) else { continue };
        if stored == new_rel {
            continue;
        }
        let _ = conn.execute("UPDATE project_custom_folders SET disk_rel_dir=? WHERE id=?", params![new_rel, fid]);
    }
    sweep_empty_dirs(root);
    Ok(())
}

/// Go: migrateProjectFileDiskPaths — startup: move files to the readable folder layout.
pub fn migrate_project_file_disk_paths(app: &Arc<App>) -> R<()> {
    let conn = app.pool.get()?;
    migrate_project_file_disk_paths_at(&conn, &app_root(app))
}

pub fn target_project_ids_contains(target_csv: &str, project_id: &str) -> bool {
    let p = project_id.trim();
    !p.is_empty() && target_csv.split(',').any(|x| x.trim() == p)
}

/// Go: removeProjectUploadArtifacts
pub fn remove_project_upload_artifacts(conn: &Connection, project_id: &str) -> R<()> {
    let root = global_root();
    let pid = project_id.trim();
    if pid.is_empty() {
        return Ok(());
    }
    for rec in select_recs(conn, "project_id=?", &[&pid])? {
        if let Ok(dir) = file_record_abs_dir(conn, &root, &rec) {
            if let Ok(p) = disk_path_of(&dir, &rec.storage_name) {
                let _ = std::fs::remove_file(p);
            }
            prune_empty_dirs(&root, &dir);
        }
    }
    conn.execute("DELETE FROM project_file_meta WHERE project_id=?", params![pid])?;
    let folders: Vec<String> = {
        let mut stmt = conn.prepare("SELECT COALESCE(disk_rel_dir,'') FROM project_custom_folders WHERE project_id=?")?;
        let v = stmt.query_map(params![pid], |r| Ok(txo(r, 0)))?.collect::<Result<_, _>>()?;
        v
    };
    for rel in folders {
        if !root.as_os_str().is_empty() && !rel.trim().is_empty() {
            if let Ok(abs) = abs_dir_from_rel_dir(&root, &rel) {
                let _ = std::fs::remove_dir_all(&abs);
                if let Some(up) = abs.parent() {
                    prune_empty_dirs(&root, up);
                }
            }
        }
    }
    conn.execute("DELETE FROM project_custom_folders WHERE project_id=?", params![pid])?;
    Ok(())
}

/// Go: purgeProjectRelatedDataTx (pass a `&Transaction` — it derefs to `&Connection`).
pub fn purge_project_related_data_tx(conn: &Connection, project_id: &str) -> R<()> {
    let pid = project_id.trim();
    if pid.is_empty() {
        return Ok(());
    }
    conn.execute("DELETE FROM maintenance WHERE project_id=?", params![pid])?;
    conn.execute("DELETE FROM project_licenses WHERE project_id=?", params![pid])?;
    conn.execute("DELETE FROM cycle_overrides WHERE project_id=?", params![pid])?;
    conn.execute("DELETE FROM cycle_override_history WHERE project_id=?", params![pid])?;
    conn.execute("DELETE FROM statuses WHERE period_key GLOB ?", params![format!("{}_*", pid)])?;
    conn.execute("DELETE FROM dept_vault WHERE project_id=? AND scope='project'", params![pid])?;
    let wf_ids: Vec<String> = {
        let mut stmt = conn.prepare("SELECT workflow_id, target_project_ids FROM maint_workflow")?;
        let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((tx(r, 0)?, tx(r, 1)?)))?.collect::<Result<_, _>>()?;
        rows.into_iter().filter(|(_, t)| target_project_ids_contains(t, pid)).map(|(w, _)| w).collect()
    };
    for wf in wf_ids {
        conn.execute("DELETE FROM maint_workflow_steps WHERE workflow_id=?", params![wf])?;
        conn.execute("DELETE FROM maint_workflow WHERE workflow_id=?", params![wf])?;
    }
    Ok(())
}

/// Go: relocateProjectFilesForProject
pub fn relocate_project_files_for_project(conn: &Connection, project_id: &str) -> R<()> {
    let root = global_root();
    let pid = project_id.trim();
    if root.as_os_str().is_empty() || pid.is_empty() {
        return Ok(());
    }
    for f in select_recs(conn, "project_id=?", &[&pid])? {
        relocate_single_project_file(conn, &root, &f)?;
    }
    let folders: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT id,project_id,COALESCE(disk_rel_dir,'') FROM project_custom_folders WHERE project_id=?")?;
        let v = stmt.query_map(params![pid], |r| Ok((txo(r, 0), txo(r, 1), txo(r, 2))))?.collect::<Result<_, _>>()?;
        v
    };
    for (fid, p, stored) in folders {
        let Ok(new_rel) = build_file_disk_rel_dir(conn, &p, FILE_CAT_CUSTOM, "", &fid) else { continue };
        if stored == new_rel {
            continue;
        }
        let _ = conn.execute("UPDATE project_custom_folders SET disk_rel_dir=? WHERE id=?", params![new_rel, fid]);
    }
    Ok(())
}

/// Go: syncMaintWorkflowDepartmentForProject
pub fn sync_maint_workflow_department_for_project(conn: &Connection, project_id: &str, new_dept_id: &str) -> R<Vec<String>> {
    let (pid, dept) = (project_id.trim(), new_dept_id.trim());
    if pid.is_empty() || dept.is_empty() {
        return Ok(vec![]);
    }
    let dept_name = department_name_by_id(conn, dept);
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT workflow_id,target_project_ids,COALESCE(department_id,''),department FROM maint_workflow")?;
        let v = stmt.query_map([], |r| Ok((tx(r, 0)?, tx(r, 1)?, tx(r, 2)?)))?.collect::<Result<_, _>>()?;
        v
    };
    let mut updated = vec![];
    for (wf_id, targets, cur_dept_id) in rows {
        if !target_project_ids_contains(&targets, pid) {
            continue;
        }
        if cur_dept_id.trim() == dept {
            updated.push(wf_id);
            continue;
        }
        conn.execute("UPDATE maint_workflow SET department_id=?, department=? WHERE workflow_id=?", params![dept, dept_name, wf_id])?;
        updated.push(wf_id);
    }
    Ok(updated)
}

/// Go: relocateIncidentFiles
pub fn relocate_incident_files(conn: &Connection, project_id: &str, incident_id: &str) -> R<()> {
    let root = global_root();
    let (pid, iid) = (project_id.trim(), incident_id.trim());
    if root.as_os_str().is_empty() || pid.is_empty() || iid.is_empty() {
        return Ok(());
    }
    let like = format!("{}:%", iid);
    for mut f in select_recs(conn, "category=? AND (context_id=? OR context_id LIKE ?)", &[&FILE_CAT_INCIDENT, &iid, &like])? {
        if f.project_id.is_empty() {
            f.project_id = pid.to_string();
        }
        relocate_single_project_file(conn, &root, &f)?;
    }
    Ok(())
}

/// Go: deleteIncidentFiles
pub fn delete_incident_files(conn: &Connection, _project_id: &str, incident_id: &str, user_name: &str) -> R<()> {
    let root = global_root();
    let iid = incident_id.trim();
    if iid.is_empty() {
        return Ok(());
    }
    let like = format!("{}:%", iid);
    for f in select_recs(conn, "category=? AND (context_id=? OR context_id LIKE ?)", &[&FILE_CAT_INCIDENT, &iid, &like])? {
        let _ = delete_project_file_at(conn, &root, &f.id, user_name);
    }
    Ok(())
}

/// Go: relocateMaintWorkflowFiles
pub fn relocate_maint_workflow_files(conn: &Connection, workflow_id: &str) -> R<()> {
    let root = global_root();
    let wf = workflow_id.trim();
    if root.as_os_str().is_empty() || wf.is_empty() {
        return Ok(());
    }
    for f in select_recs(conn, "category=? AND context_id=?", &[&FILE_CAT_MAINT_WORKFLOW, &wf])? {
        relocate_single_project_file(conn, &root, &f)?;
    }
    Ok(())
}

/// Go: onProjectDepartmentChanged
pub fn on_project_department_changed(conn: &Connection, project_id: &str, new_dept_id: &str, user_name: &str) -> R<()> {
    let (pid, dept) = (project_id.trim(), new_dept_id.trim());
    if pid.is_empty() || dept.is_empty() {
        return Ok(());
    }
    for wf in sync_maint_workflow_department_for_project(conn, pid, dept)? {
        relocate_maint_workflow_files(conn, &wf)?;
    }
    relocate_project_files_for_project(conn, pid)?;
    let mut label = department_name_by_id(conn, dept);
    if label.is_empty() {
        label = dept.to_string();
    }
    auth::log_action(conn, "PROJECT_DEPT_MOVE", &format!("ย้ายโครงการ {} ไปแผนก {} (ไฟล์+workflow)", pid, label), user_name);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// RPC dispatch
// ---------------------------------------------------------------------------------------------

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "listProjectFiles" | "deleteProjectFile" | "renameProjectFile" | "moveProjectFile" | "createCustomFolder" | "listCustomFolders"
        | "deleteCustomFolder" => {}
        _ => return None,
    }
    let run = || -> Res {
        let conn = ctx.db()?;
        let root = app_root(&ctx.app);
        // Hardening vs the Go version: data-changing file RPCs now require a valid session token
        // (Go only checked role/department of the claimed username).
        let user_idx = match method {
            "renameProjectFile" | "createCustomFolder" => Some(2),
            "deleteProjectFile" | "moveProjectFile" | "deleteCustomFolder" => Some(1),
            _ => None,
        };
        if let Some(i) = user_idx {
            if let Some(d) = auth::require_valid_session(ctx, &conn, &arg_str(args, i))? {
                return Ok(d);
            }
        }
        match method {
            "listProjectFiles" => list_project_files(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "deleteProjectFile" => delete_project_file_at(&conn, &root, &arg_str(args, 0), &arg_str(args, 1)),
            "renameProjectFile" => rename_project_file(&conn, &root, &arg_str(args, 0), &arg_str(args, 1), &arg_str(args, 2)),
            "moveProjectFile" => move_project_file(&conn, &root, &arg_map(args, 0), &arg_str(args, 1)),
            "createCustomFolder" => create_custom_folder(&conn, &root, &arg_str(args, 0), &arg_str(args, 1), &arg_str(args, 2)),
            "listCustomFolders" => list_custom_folders(&conn, &arg_str(args, 0), &arg_str(args, 1)),
            _ => delete_custom_folder(&conn, &root, &arg_str(args, 0), &arg_str(args, 1)),
        }
    };
    Some(run())
}

// ---------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------

pub(crate) fn json_response(status: u16, v: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        v.to_string(),
    )
        .into_response()
}

fn text_response(status: StatusCode, body: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response()
}

/// Go: withSessionContext (token: header, ?token, form sessionToken; user: header, ?userName, form userName).
pub(crate) fn session_ctx(app: Arc<App>, headers: &HeaderMap, q: &HashMap<String, String>, form: &HashMap<String, String>) -> Ctx {
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).unwrap_or_default();
    let pick = |m: &HashMap<String, String>, k: &str| m.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut token = h("x-session-token");
    let mut user = crate::util::percent_decode(&h("x-session-user"));
    if token.is_empty() {
        token = pick(q, "token");
    }
    if token.is_empty() {
        token = pick(form, "sessionToken");
    }
    if user.is_empty() {
        user = pick(q, "userName");
    }
    if user.is_empty() {
        user = pick(form, "userName");
    }
    Ctx { app, token, header_user: user }
}

/// Temp directory removed on drop.
pub(crate) struct TempDir(pub PathBuf);
impl TempDir {
    pub(crate) fn create_in(parent: &Path, prefix: &str) -> std::io::Result<TempDir> {
        std::fs::create_dir_all(parent)?;
        let p = parent.join(format!("{}{}", prefix, uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&p)?;
        Ok(TempDir(p))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct SpooledFile {
    pub field: String,
    pub file_name: String,
    pub content_type: String,
    pub path: PathBuf,
    pub size: i64,
}

/// Reads a multipart body: text fields into a map, file parts spooled to `tmp`.
pub(crate) async fn read_form(mut mp: Multipart, tmp: &Path) -> Result<(HashMap<String, String>, Vec<SpooledFile>), ()> {
    use tokio::io::AsyncWriteExt;
    let mut fields = HashMap::new();
    let mut files = Vec::new();
    let mut n = 0usize;
    while let Some(mut field) = mp.next_field().await.map_err(|_| ())? {
        let name = field.name().unwrap_or("").to_string();
        match field.file_name().map(|s| s.to_string()) {
            Some(file_name) => {
                n += 1;
                let path = tmp.join(format!("part-{}", n));
                let content_type = field.content_type().unwrap_or("").to_string();
                let mut f = tokio::fs::File::create(&path).await.map_err(|_| ())?;
                let mut size = 0i64;
                while let Some(chunk) = field.chunk().await.map_err(|_| ())? {
                    size += chunk.len() as i64;
                    f.write_all(&chunk).await.map_err(|_| ())?;
                }
                f.flush().await.map_err(|_| ())?;
                files.push(SpooledFile { field: name, file_name, content_type, path, size });
            }
            None => {
                let v = field.text().await.map_err(|_| ())?;
                fields.entry(name).or_insert(v);
            }
        }
    }
    Ok((fields, files))
}

fn mime_by_ext(ext: &str) -> &'static str {
    match ext {
        ".pdf" => "application/pdf",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".svg" => "image/svg+xml",
        ".avif" => "image/avif",
        ".css" => "text/css; charset=utf-8",
        ".htm" | ".html" => "text/html; charset=utf-8",
        ".js" | ".mjs" => "text/javascript; charset=utf-8",
        ".json" => "application/json",
        ".xml" => "text/xml; charset=utf-8",
        ".txt" => "text/plain; charset=utf-8",
        ".csv" => "text/csv; charset=utf-8",
        ".zip" => "application/zip",
        ".doc" => "application/msword",
        ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".xls" => "application/vnd.ms-excel",
        ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".ppt" => "application/vnd.ms-powerpoint",
        ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".wasm" => "application/wasm",
        _ => "",
    }
}

/// Go: handleFileUpload (POST /files/upload)
pub async fn upload(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, mp: Multipart) -> Response {
    let parent = app.cfg.db_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| app.cfg.data_dir.clone());
    let Ok(tmp) = TempDir::create_in(&parent, "pea-upload-") else {
        return json_response(500, json!({"status":"error","message":"สร้างโฟลเดอร์ชั่วคราวไม่สำเร็จ"}));
    };
    let Ok((form, files)) = read_form(mp, &tmp.0).await else {
        return json_response(400, json!({"status":"error","message":"อ่านฟอร์มไม่สำเร็จ"}));
    };
    let ctx = session_ctx(app, &headers, &q, &form);
    let res = tokio::task::spawn_blocking(move || {
        let _keep = tmp;
        upload_blocking(&ctx, &q, &form, files)
    })
    .await;
    match res {
        Ok((code, v)) => json_response(code, v),
        Err(_) => json_response(500, json!({"status":"error","message":"internal error"})),
    }
}

fn upload_blocking(ctx: &Ctx, q: &HashMap<String, String>, form: &HashMap<String, String>, files: Vec<SpooledFile>) -> (u16, Value) {
    // Go r.FormValue: body field first, then URL query
    let fv = |k: &str| form.get(k).or_else(|| q.get(k)).map(|s| s.trim().to_string()).unwrap_or_default();
    let (user_name, project_id, category, context_id, folder_id) = (fv("userName"), fv("projectId"), fv("category"), fv("contextId"), fv("folderId"));
    let err = |c: u16, m: &str| (c, json!({"status":"error","message":m}));
    if project_id.is_empty() || category.is_empty() {
        return err(400, "ข้อมูลไม่ครบ");
    }
    let conn = match ctx.db() {
        Ok(c) => c,
        Err(e) => return err(500, &e.0),
    };
    match auth::require_valid_session(ctx, &conn, &user_name) {
        Err(e) => return err(500, &e.0),
        Ok(Some(d)) => return (403, d),
        Ok(None) => {}
    }
    match assert_project_file_access(&conn, &user_name, &project_id, true) {
        Err(e) => return err(500, &e.0),
        Ok(Err(d)) => return (403, d),
        Ok(Ok(_)) => {}
    }
    match category.as_str() {
        FILE_CAT_MAINTENANCE | FILE_CAT_LICENSE | FILE_CAT_LICENSE_HISTORY | FILE_CAT_INCIDENT => {
            if context_id.is_empty() {
                return err(400, "ต้องบันทึกรายการก่อนอัปโหลดไฟล์");
            }
        }
        FILE_CAT_MAINT_WORKFLOW => {
            if context_id.is_empty() || folder_id.is_empty() {
                return err(400, "ต้องระบุ workflow และขั้นตอน");
            }
        }
        FILE_CAT_CUSTOM => {
            if folder_id.is_empty() {
                return err(400, "ต้องระบุโฟลเดอร์");
            }
        }
        _ => {}
    }
    let root = app_root(&ctx.app);
    let rel = match build_file_disk_rel_dir(&conn, &project_id, &category, &context_id, &folder_id) {
        Ok(r) => r,
        Err(e) => return err(400, &e.0),
    };
    let abs_dir = match abs_dir_from_rel_dir(&root, &rel) {
        Ok(d) => d,
        Err(e) => return err(400, &e.0),
    };
    if let Err(e) = std::fs::create_dir_all(&abs_dir) {
        return err(500, &e.to_string());
    }
    let mut uploaded: Vec<Value> = vec![];
    for f in files {
        let _ = &f.field;
        let display_name = sanitize_display_name(&f.file_name);
        let storage_name = unique_readable_storage_name(&abs_dir, &display_name);
        let disk_path = abs_dir.join(&storage_name);
        if move_or_copy(&f.path, &disk_path).is_err() {
            let _ = std::fs::remove_file(&disk_path);
            continue;
        }
        let mut mime_type = f.content_type.clone();
        if mime_type.is_empty() {
            mime_type = mime_by_ext(&file_storage_ext(&f.file_name)).to_string();
        }
        if mime_type.is_empty() {
            mime_type = "application/octet-stream".into();
        }
        let id = new_id("PF");
        let ins = conn.execute(
            "INSERT INTO project_file_meta(id,project_id,category,context_id,folder_id,display_name,storage_name,disk_rel_dir,mime_type,size_bytes,uploaded_by,uploaded_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            params![id, project_id, category, context_id, folder_id, display_name, storage_name, rel, mime_type, f.size, user_name, now_utc_rfc3339()],
        );
        if ins.is_err() {
            let _ = std::fs::remove_file(&disk_path);
            continue;
        }
        uploaded.push(json!({"ID":id,"DisplayName":display_name,"StorageName":storage_name,"DiskRelDir":rel,"MimeType":mime_type,"SizeBytes":f.size}));
    }
    if uploaded.is_empty() {
        return err(400, "ไม่มีไฟล์ที่อัปโหลดสำเร็จ");
    }
    auth::log_action(&conn, "PROJECT_FILE", &format!("อัปโหลด {} ไฟล์ ({})", uploaded.len(), category), &user_name);
    (200, json!({"status":"success","files":uploaded}))
}

pub(crate) fn content_disposition(kind: &str, name: &str) -> HeaderValue {
    HeaderValue::from_bytes(format!("{}; filename=\"{}\"", kind, name).as_bytes())
        .unwrap_or_else(|_| HeaderValue::from_str(&format!("{}; filename=\"file\"", kind)).unwrap())
}

/// Streams a file as the response body.
pub(crate) async fn stream_file(path: &Path, content_type: &str, disposition: HeaderValue) -> Response {
    let Ok(f) = tokio::fs::File::open(path).await else {
        return text_response(StatusCode::NOT_FOUND, "404 page not found\n");
    };
    let len = f.metadata().await.map(|m| m.len()).ok();
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(f));
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")));
    h.insert(header::CONTENT_DISPOSITION, disposition);
    if let Some(l) = len {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(l));
    }
    r
}

/// Go: handleFileDownload (GET /files/download?id=&userName=&preview=1&token=)
pub async fn download(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let file_id = q.get("id").map(|s| s.trim().to_string()).unwrap_or_default();
    let user_name = q.get("userName").map(|s| s.trim().to_string()).unwrap_or_default();
    let preview = q.get("preview").map(|s| s.as_str()) == Some("1");
    let ctx = session_ctx(app, &headers, &q, &HashMap::new());
    let found = tokio::task::spawn_blocking(move || -> Result<(PathBuf, String, String), StatusCode> {
        let conn = ctx.db().map_err(|_| StatusCode::FORBIDDEN)?;
        match auth::require_valid_session(&ctx, &conn, &user_name) {
            Ok(None) => {}
            _ => return Err(StatusCode::FORBIDDEN),
        }
        let rec = match file_record_by_id(&conn, &file_id) {
            Ok(Some(r)) => r,
            _ => return Err(StatusCode::NOT_FOUND),
        };
        match assert_project_file_access(&conn, &user_name, &rec.project_id, false) {
            Ok(Ok(_)) => {}
            _ => return Err(StatusCode::FORBIDDEN),
        }
        let root = app_root(&ctx.app);
        let dir = file_record_abs_dir(&conn, &root, &rec).map_err(|_| StatusCode::NOT_FOUND)?;
        let path = disk_path_of(&dir, &rec.storage_name).map_err(|_| StatusCode::NOT_FOUND)?;
        let mime = if rec.mime_type.is_empty() { "application/octet-stream".to_string() } else { rec.mime_type.clone() };
        Ok((path, mime, rec.display_name))
    })
    .await;
    match found {
        Ok(Ok((path, mime, name))) => stream_file(&path, &mime, content_disposition(if preview { "inline" } else { "attachment" }, &name)).await,
        Ok(Err(StatusCode::FORBIDDEN)) => text_response(StatusCode::FORBIDDEN, "forbidden\n"),
        _ => text_response(StatusCode::NOT_FOUND, "404 page not found\n"),
    }
}

// ---------------------------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_labels() {
        assert_eq!(sanitize_folder_label("  a/b\\c:d*e?f\"g<h>i|j  "), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(sanitize_folder_label(""), "ไม่ระบุชื่อ");
        assert_eq!(sanitize_folder_label(" .. "), "ไม่ระบุชื่อ");
        assert_eq!(sanitize_folder_label("a   b\t c"), "a b_ c"); // tab is a forbidden char in Go too
        assert_eq!(sanitize_folder_label("a   b  c"), "a b c");
        assert_eq!(sanitize_folder_label("..hidden.."), "hidden");
        let long = "ก".repeat(60); // 180 bytes -> cut to a char boundary <= 80
        let s = sanitize_folder_label(&long);
        assert!(s.len() <= 80 && s.chars().all(|c| c == 'ก'));
        assert_eq!(sanitize_path_segment("../../etc"), "etc");
        assert_eq!(sanitize_path_segment("ไทย"), "_");
        assert_eq!(sanitize_display_name("a/b\\c.pdf"), "a_b_c.pdf");
    }

    #[test]
    fn storage_ext_rules() {
        assert_eq!(file_storage_ext("x.PDF"), ".pdf");
        assert_eq!(file_storage_ext("x.tar.gz"), ".gz");
        assert_eq!(file_storage_ext("x"), "");
        assert_eq!(file_storage_ext("x.a-b"), "");
        assert_eq!(file_storage_ext("x.thirteenchars00"), "");
    }

    #[test]
    fn storage_name_safety() {
        assert!(safe_storage_name("report.pdf"));
        assert!(safe_storage_name("ไฟล์_2.pdf"));
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:evil", "C:\\x", "x..y", "a\0b"] {
            assert!(!safe_storage_name(bad), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn join_cleans_like_go() {
        assert_eq!(go_join_slash(&["a", "b", "c"]), "a/b/c");
        assert_eq!(go_join_slash(&["a", "2024/01/02", "x"]), "a/2024/01/02/x");
        assert_eq!(go_join_slash(&["a", "..", "b"]), "b");
    }

    #[test]
    fn path_traversal_blocked() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path().join("uploads");
        std::fs::create_dir_all(&root).unwrap();
        let ok = abs_dir_from_rel_dir(&root, "IT/โครงการ [P1]/การบำรุงรักษา/ครั้งที่1").unwrap();
        assert!(ok.starts_with(std::path::absolute(&root).unwrap()));
        for bad in ["", "..", "../x", "a/../../x", "a/..", "C:/Windows", "C:\\Windows", "/etc/passwd", "a/C:/b", "\\\\server\\share", "a\\..\\b"] {
            match abs_dir_from_rel_dir(&root, bad) {
                Err(_) => {}
                Ok(p) => assert!(p.starts_with(std::path::absolute(&root).unwrap()) && !bad.contains(".."), "{bad:?} -> {p:?} escaped"),
            }
        }
        // absolute-looking input is re-rooted, never honored
        let p = abs_dir_from_rel_dir(&root, "/etc/passwd").unwrap();
        assert!(p.starts_with(std::path::absolute(&root).unwrap()));
        assert!(file_disk_dir_legacy(&root, "../..", "custom", "", "").is_err());
        assert!(file_disk_dir_legacy(&root, "", "custom", "", "").is_err());
    }

    fn setup() -> (tempfile::TempDir, Connection, PathBuf) {
        let td = tempfile::tempdir().unwrap();
        let conn = Connection::open(td.path().join("t.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE users(username TEXT, role TEXT, depts TEXT, dept_ids TEXT, show_tracking TEXT);
             INSERT INTO users VALUES('admin','admin','','','true');
             INSERT INTO users VALUES('viewer1','viewer','','','true');
             CREATE TABLE logs(id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT, user_name TEXT, action TEXT, detail TEXT);
             CREATE TABLE departments(id TEXT, name TEXT, code TEXT);
             INSERT INTO departments VALUES('DEPT-1','ฝ่ายไอที','IT');
             CREATE TABLE projects(id TEXT, company TEXT, project_name TEXT, main_project_name TEXT, short_name TEXT, department TEXT, department_id TEXT);
             INSERT INTO projects VALUES('PRJ-12345678-ABCD','Acme','Solar A','','','ฝ่ายไอที','DEPT-1');",
        )
        .unwrap();
        ensure_schema(&conn).unwrap();
        let root = td.path().join("uploads");
        std::fs::create_dir_all(&root).unwrap();
        (td, conn, root)
    }

    fn put_file(conn: &Connection, root: &Path, name: &str, cat: &str, ctx_id: &str, fld: &str) -> String {
        let rel = build_file_disk_rel_dir(conn, "PRJ-12345678-ABCD", cat, ctx_id, fld).unwrap();
        let dir = abs_dir_from_rel_dir(root, &rel).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let storage = unique_readable_storage_name(&dir, name);
        std::fs::write(dir.join(&storage), b"hello").unwrap();
        let id = new_id("PF");
        conn.execute(
            "INSERT INTO project_file_meta(id,project_id,category,context_id,folder_id,display_name,storage_name,disk_rel_dir,mime_type,size_bytes,uploaded_by,uploaded_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            params![id, "PRJ-12345678-ABCD", cat, ctx_id, fld, name, storage, rel, "text/plain", 5, "admin", "2025-01-01T00:00:00Z"],
        )
        .unwrap();
        id
    }

    #[test]
    fn empty_folders_removed_after_last_file() {
        let (_td, conn, root) = setup();
        let a = put_file(&conn, &root, "a.pdf", FILE_CAT_LICENSE, "L1", "");
        let b = put_file(&conn, &root, "b.pdf", FILE_CAT_LICENSE, "L1", "");
        let rec = file_record_by_id(&conn, &a).unwrap().unwrap();
        let dir = file_record_abs_dir(&conn, &root, &rec).unwrap();
        delete_project_file_at(&conn, &root, &a, "admin").unwrap();
        assert!(dir.exists(), "ยังมีไฟล์อื่นอยู่ ต้องไม่ลบโฟลเดอร์");
        delete_project_file_at(&conn, &root, &b, "admin").unwrap();
        assert!(!dir.exists());
        assert!(root.exists());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "โฟลเดอร์ชั้นบนที่ว่างต้องถูกลบด้วย");

        std::fs::create_dir_all(root.join("x/y/z")).unwrap();
        std::fs::create_dir_all(root.join("k/empty")).unwrap();
        std::fs::write(root.join("k/keep.txt"), b"1").unwrap();
        sweep_empty_dirs(&root);
        assert!(!root.join("x").exists() && !root.join("k/empty").exists() && root.join("k/keep.txt").exists());
        // นอก root ห้ามแตะ
        let outside = root.parent().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        prune_empty_dirs(&root, &outside);
        prune_empty_dirs(&root, &root);
        assert!(outside.exists() && root.exists());
    }

    #[test]
    fn rel_dir_layout_and_file_lifecycle() {
        let (_td, conn, root) = setup();
        let rel = build_file_disk_rel_dir(&conn, "PRJ-12345678-ABCD", FILE_CAT_PERMISSION, "", "").unwrap();
        assert_eq!(rel, "IT/Solar A_Acme [678-ABCD]/การขออนุญาต/เอกสารขออนุญาต");

        // custom folder
        let r = create_custom_folder(&conn, &root, "PRJ-12345678-ABCD", "เอกสาร/พิเศษ", "admin").unwrap();
        assert_eq!(r["status"], "success");
        let fid = r["id"].as_str().unwrap().to_string();
        assert!(abs_dir_from_rel_dir(&root, r["diskRelDir"].as_str().unwrap()).unwrap().is_dir());
        let list = list_custom_folders(&conn, "PRJ-12345678-ABCD", "admin").unwrap();
        assert_eq!(list["folders"].as_array().unwrap().len(), 1);

        // file in project-info, rename, move into custom folder, delete
        let id = put_file(&conn, &root, "a.txt", FILE_CAT_PROJECT_INFO, "", "");
        let l = list_project_files(&conn, &serde_json::from_str::<JMap>(r#"{"projectId":"PRJ-12345678-ABCD"}"#).unwrap(), "admin").unwrap();
        assert_eq!(l["files"].as_array().unwrap().len(), 1);
        assert!(l["files"][0]["PathLabel"].as_str().unwrap().contains(" / "));

        let rn = rename_project_file(&conn, &root, &id, "b/c.txt", "admin").unwrap();
        assert_eq!(rn["displayName"], "b_c.txt");
        assert_eq!(rn["storageName"], "b_c.txt");

        let mv = move_project_file(&conn, &root, &serde_json::from_str::<JMap>(&format!(r#"{{"fileId":"{id}","targetCategory":"custom","targetFolderId":"{fid}"}}"#)).unwrap(), "admin").unwrap();
        assert_eq!(mv["status"], "success");
        let rec = file_record_by_id(&conn, &id).unwrap().unwrap();
        assert_eq!(rec.category, "custom");
        let p = abs_dir_from_rel_dir(&root, &rec.disk_rel_dir).unwrap().join(&rec.storage_name);
        assert!(p.exists());

        // viewer cannot edit
        let d = delete_project_file_at(&conn, &root, &id, "viewer1").unwrap();
        assert_eq!(d["status"], "error");
        assert!(p.exists());
        let d = delete_custom_folder(&conn, &root, &fid, "admin").unwrap();
        assert_eq!(d["status"], "success");
        assert!(!p.exists());
        assert!(file_record_by_id(&conn, &id).unwrap().is_none());
    }

    #[test]
    fn malicious_storage_name_is_not_deleted_outside() {
        let (td, conn, root) = setup();
        let victim = td.path().join("victim.txt");
        std::fs::write(&victim, b"x").unwrap();
        conn.execute(
            "INSERT INTO project_file_meta(id,project_id,category,context_id,folder_id,display_name,storage_name,disk_rel_dir) VALUES('PF-EVIL','PRJ-12345678-ABCD','permission','','','e','../victim.txt','IT/x')",
            [],
        )
        .unwrap();
        let _ = delete_project_file_at(&conn, &root, "PF-EVIL", "admin");
        assert!(victim.exists(), "file outside upload root must survive");
        // traversal in disk_rel_dir is rejected as an error, nothing removed
        conn.execute(
            "INSERT INTO project_file_meta(id,project_id,category,context_id,folder_id,display_name,storage_name,disk_rel_dir) VALUES('PF-EVIL2','PRJ-12345678-ABCD','permission','','','e','victim.txt','..')",
            [],
        )
        .unwrap();
        assert!(delete_project_file_at(&conn, &root, "PF-EVIL2", "admin").is_err());
        assert!(victim.exists());
    }

    #[test]
    fn migrate_moves_legacy_files() {
        let (_td, conn, root) = setup();
        let legacy = root.join("PRJ-12345678-ABCD").join("permission").join("_");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("old.pdf"), b"x").unwrap();
        conn.execute(
            "INSERT INTO project_file_meta(id,project_id,category,context_id,folder_id,display_name,storage_name,disk_rel_dir) VALUES('PF-1','PRJ-12345678-ABCD','permission','','','old.pdf','old.pdf','')",
            [],
        )
        .unwrap();
        migrate_project_file_disk_paths_at(&conn, &root).unwrap();
        let rec = file_record_by_id(&conn, "PF-1").unwrap().unwrap();
        assert!(!rec.disk_rel_dir.is_empty());
        assert!(abs_dir_from_rel_dir(&root, &rec.disk_rel_dir).unwrap().join("old.pdf").exists());
        assert!(!legacy.join("old.pdf").exists());
    }
}
