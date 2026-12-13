//! Port of project_delete_requests.go
use crate::auth::{get_user_record, log_action, log_audit_record};
use crate::departments::{project_dept_id, user_can_edit_project_dept};
use crate::error::{Res, R};
use crate::state::Ctx;
use crate::util::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "deleteProject" | "requestProjectDelete" | "listProjectDeleteRequests" | "resolveProjectDeleteRequest" => {}
        _ => return None,
    }
    Some((|| -> Res {
        let conn = ctx.db()?;
        let conn: &Connection = &conn;
        match method {
            "deleteProject" => delete_project(ctx, conn, &arg_str(args, 0), &arg_str(args, 1)),
            "requestProjectDelete" => request_project_delete(conn, &arg_map(args, 0), &arg_str(args, 1)),
            "listProjectDeleteRequests" => list_project_delete_requests(conn, &arg_str(args, 0)),
            _ => resolve_project_delete_request(
                ctx, conn, &arg_str(args, 0), &arg_str(args, 1), &arg_str(args, 2), &arg_str(args, 3),
            ),
        }
    })())
}

/// Go: ensureProjectDeleteRequestsSchema
pub fn ensure_schema(conn: &Connection) -> R<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS project_delete_requests (
		id TEXT PRIMARY KEY,
		project_ids TEXT NOT NULL,
		title TEXT NOT NULL DEFAULT '',
		phase_name TEXT NOT NULL DEFAULT '',
		scope TEXT NOT NULL DEFAULT 'single',
		reason TEXT NOT NULL DEFAULT '',
		status TEXT NOT NULL DEFAULT 'pending',
		requested_by TEXT NOT NULL DEFAULT '',
		requested_at TEXT NOT NULL DEFAULT '',
		reviewed_by TEXT NOT NULL DEFAULT '',
		reviewed_at TEXT NOT NULL DEFAULT '',
		review_note TEXT NOT NULL DEFAULT ''
	)",
        [],
    )?;
    Ok(())
}

fn dedup_trim<I: IntoIterator<Item = String>>(it: I) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for s in it {
        let id = s.trim().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        out.push(id);
    }
    out
}

/// Go: parseProjectIDList
pub fn parse_project_id_list(raw: &Value) -> Vec<String> {
    match raw {
        Value::Array(a) => dedup_trim(a.iter().map(to_string)),
        Value::Null => vec![],
        other => dedup_trim(to_string(other).trim().split(',').map(|s| s.to_string())),
    }
}

/// Go: truncateStr (byte-based; char-boundary safe)
fn truncate_str(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.len() > max {
        let mut e = max;
        while !s.is_char_boundary(e) {
            e -= 1;
        }
        return s[..e].to_string();
    }
    s.to_string()
}

#[allow(clippy::too_many_arguments)]
pub fn project_delete_request_row_to_map(
    id: &str, project_ids: &str, title: &str, phase_name: &str, scope: &str, reason: &str, status: &str,
    requested_by: &str, requested_at: &str, reviewed_by: &str, reviewed_at: &str, review_note: &str,
) -> Value {
    json!({
        "ID": id, "id": id,
        "ProjectIDs": project_ids, "projectIds": project_ids,
        "Title": title, "title": title,
        "PhaseName": phase_name, "phaseName": phase_name,
        "Scope": scope, "scope": scope,
        "Reason": reason, "reason": reason,
        "Status": status, "status": status,
        "RequestedBy": requested_by, "requestedBy": requested_by,
        "RequestedAt": requested_at, "requestedAt": requested_at,
        "ReviewedBy": reviewed_by, "reviewedBy": reviewed_by,
        "ReviewedAt": reviewed_at, "reviewedAt": reviewed_at,
        "ReviewNote": review_note, "reviewNote": review_note,
    })
}

/// Go: listPendingProjectDeleteRequests (Go: nil slice => JSON null when empty)
pub fn list_pending_project_delete_requests(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT id,project_ids,title,phase_name,scope,reason,status,requested_by,requested_at,reviewed_by,reviewed_at,review_note FROM project_delete_requests WHERE status='pending' ORDER BY requested_at ASC LIMIT 100")?;
    let rows = st.query_map([], |r| {
        let g = |i: usize| r.get::<_, Option<String>>(i).map(|o| o.unwrap_or_default());
        Ok(project_delete_request_row_to_map(
            &g(0)?, &g(1)?, &g(2)?, &g(3)?, &g(4)?, &g(5)?, &g(6)?, &g(7)?, &g(8)?, &g(9)?, &g(10)?, &g(11)?,
        ))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn pending_project_delete_request_overlaps(conn: &Connection, ids: &[String]) -> R<bool> {
    if ids.is_empty() {
        return Ok(false);
    }
    let want: HashSet<&String> = ids.iter().collect();
    let mut st = conn.prepare("SELECT project_ids FROM project_delete_requests WHERE status='pending'")?;
    for r in st.query_map([], |r| r.get::<_, String>(0))? {
        for id in parse_project_id_list(&Value::String(r?)) {
            if want.contains(&id) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Go: deleteProjectRecord
pub fn delete_project_record(ctx: &Ctx, conn: &Connection, id: &str, actor: &str, admin_bypass: bool) -> Res {
    let id = id.trim();
    if id.is_empty() {
        return Ok(denied("ไม่ได้ระบุรหัสโครงการ"));
    }
    let Some(user) = get_user_record(conn, actor)? else { return Ok(denied("กรุณาเข้าสู่ระบบ")) };
    if !admin_bypass && normalize_user_role(&user.role) != "admin" {
        return Ok(denied("เฉพาะผู้ดูแลระบบเท่านั้นที่ลบโครงการได้โดยตรง"));
    }
    let Some(project) = crate::projects::get_project_by_id(conn, id)? else {
        return Ok(denied("ไม่พบข้อมูลที่ต้องการลบ"));
    };
    if !admin_bypass && !user_can_edit_project_dept(Some(&user), &project_dept_id(&project)) {
        return Ok(denied("ไม่มีสิทธิ์ลบโครงการนี้"));
    }
    crate::files::remove_project_upload_artifacts(conn, id)?;
    let tx = conn.unchecked_transaction()?;
    crate::files::purge_project_related_data_tx(&tx, id)?;
    let n = tx.execute("DELETE FROM projects WHERE id=?", params![id])?;
    if n == 0 {
        return Ok(denied("ไม่พบข้อมูลที่ต้องการลบ"));
    }
    tx.commit()?;
    log_action(conn, "ลบโครงการ", &format!("ลบรหัส {}", id), actor);
    log_audit_record(conn, actor, "PROJECT", id, "DELETE", "deleteProject");
    Ok(json!({"status":"success"}))
}

pub fn delete_project(ctx: &Ctx, conn: &Connection, id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if user.map(|u| normalize_user_role(&u.role) != "admin").unwrap_or(true) {
        return Ok(denied("เฉพาะผู้ดูแลระบบเท่านั้นที่ลบโครงการได้ — กรุณาส่งคำขอลบ"));
    }
    delete_project_record(ctx, conn, id, user_name, true)
}

pub fn request_project_delete(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = match get_user_record(conn, user_name)? {
        Some(u) if normalize_user_role(&u.role) != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    if normalize_user_role(&user.role) == "admin" {
        return Ok(denied("ผู้ดูแลระบบสามารถลบโครงการได้โดยตรง"));
    }
    let ids = parse_project_id_list(&any_first(data, &["projectIds", "ProjectIDs", "project_ids"]));
    if ids.is_empty() {
        return Ok(denied("ไม่ได้ระบุโครงการที่ต้องการลบ"));
    }
    for id in &ids {
        let Some(project) = crate::projects::get_project_by_id(conn, id)? else {
            return Ok(denied(&format!("ไม่พบโครงการ: {}", id)));
        };
        if !user_can_edit_project_dept(Some(&user), &project_dept_id(&project)) {
            return Ok(denied("ไม่มีสิทธิ์ขอลบโครงการในแผนกนี้"));
        }
    }
    if pending_project_delete_request_overlaps(conn, &ids)? {
        return Ok(denied("มีคำขอลบโครงการนี้รอ Admin อยู่แล้ว"));
    }
    let mut title = to_string(&any_first(data, &["title", "Title"])).trim().to_string();
    if title.is_empty() {
        title = format!("ลบโครงการ {}", ids.join(", "));
        if title.len() > 180 {
            let mut e = 180;
            while !title.is_char_boundary(e) {
                e -= 1;
            }
            title = format!("{}…", &title[..e]);
        }
    }
    let phase_name = truncate_str(&to_string(&any_first(data, &["phaseName", "PhaseName", "phase_name"])), 120);
    let mut scope = to_string(&any_first(data, &["scope", "Scope"])).trim().to_lowercase();
    if scope != "phase" {
        scope = "single".into();
    }
    let reason = truncate_str(&to_string(&any_first(data, &["reason", "Reason"])), 500);
    let id = new_id("PDR");
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    conn.execute(
        "INSERT INTO project_delete_requests(id,project_ids,title,phase_name,scope,reason,status,requested_by,requested_at) VALUES(?,?,?,?,?,?,?,?,?)",
        params![id, ids.join(","), title, phase_name, scope, reason, "pending", user_name, now],
    )?;
    log_action(conn, "PROJECT_DEL_REQ", &format!("ขอลบโครงการ: {}", title), user_name);
    log_audit_record(conn, user_name, "PROJECT_DELETE_REQUEST", &id, "CREATE", &ids.join(","));
    Ok(json!({"status":"success","id":id,"message":"ส่งคำขอลบให้ Admin แล้ว"}))
}

pub fn list_project_delete_requests(conn: &Connection, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if user.map(|u| normalize_user_role(&u.role) != "admin").unwrap_or(true) {
        return Ok(denied("ไม่มีสิทธิ์"));
    }
    let items = list_pending_project_delete_requests(conn)?;
    let requests = if items.is_empty() { Value::Null } else { Value::Array(items) };
    Ok(json!({"status":"success","requests":requests}))
}

pub fn resolve_project_delete_request(
    ctx: &Ctx, conn: &Connection, request_id: &str, action: &str, review_note: &str, user_name: &str,
) -> Res {
    let user = get_user_record(conn, user_name)?;
    if user.map(|u| normalize_user_role(&u.role) != "admin").unwrap_or(true) {
        return Ok(denied("ไม่มีสิทธิ์"));
    }
    let request_id = request_id.trim();
    let action = action.trim().to_lowercase();
    if request_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุคำขอ"));
    }
    if action != "approve" && action != "reject" {
        return Ok(denied("การดำเนินการไม่ถูกต้อง"));
    }
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT project_ids,status,requested_by FROM project_delete_requests WHERE id=?",
            params![request_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((project_ids, status, requested_by)) = row else { return Ok(denied("ไม่พบคำขอ")) };
    if status != "pending" {
        return Ok(denied("คำขอนี้ดำเนินการแล้ว"));
    }
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let review_note = truncate_str(review_note, 500);
    if action == "reject" {
        conn.execute(
            "UPDATE project_delete_requests SET status='rejected',reviewed_by=?,reviewed_at=?,review_note=? WHERE id=?",
            params![user_name, now, review_note, request_id],
        )?;
        log_action(conn, "PROJECT_DEL_REQ", &format!("ปฏิเสธคำขอลบ {}", request_id), user_name);
        return Ok(json!({"status":"success","message":"ปฏิเสธคำขอแล้ว"}));
    }
    let ids = parse_project_id_list(&Value::String(project_ids));
    let mut failed: Vec<String> = vec![];
    for pid in &ids {
        let res = delete_project_record(ctx, conn, pid, user_name, true)?;
        if to_string(&res["status"]) != "success" {
            failed.push(format!("{}: {}", pid, to_string(&res["message"])));
        }
    }
    let (new_status, msg) = if failed.is_empty() {
        ("approved", "อนุมัติและลบโครงการแล้ว".to_string())
    } else {
        ("approved_partial", format!("ลบบางรายการไม่สำเร็จ: {}", failed.join("; ")))
    };
    conn.execute(
        "UPDATE project_delete_requests SET status=?,reviewed_by=?,reviewed_at=?,review_note=? WHERE id=?",
        params![new_status, user_name, now, review_note, request_id],
    )?;
    log_action(conn, "PROJECT_DEL_REQ", &format!("อนุมัติคำขอลบ {} โดย {}", request_id, requested_by), user_name);
    log_audit_record(conn, user_name, "PROJECT_DELETE_REQUEST", request_id, "APPROVE", &ids.join(","));
    let failed_v = if failed.is_empty() { Value::Null } else { json!(failed) };
    Ok(json!({"status":"success","message":msg,"failed":failed_v}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_list() {
        assert_eq!(parse_project_id_list(&json!(" a, b,a,,c ")), vec!["a", "b", "c"]);
        assert_eq!(parse_project_id_list(&json!(["x", " x ", 5])), vec!["x", "5"]);
        assert!(parse_project_id_list(&Value::Null).is_empty());
    }

    #[test]
    fn overlap_and_schema() {
        let c = Connection::open_in_memory().unwrap();
        ensure_schema(&c).unwrap();
        c.execute("INSERT INTO project_delete_requests(id,project_ids,status) VALUES('R','p1,p2','pending')", []).unwrap();
        assert!(pending_project_delete_request_overlaps(&c, &["p2".into()]).unwrap());
        assert!(!pending_project_delete_request_overlaps(&c, &["p3".into()]).unwrap());
        assert_eq!(list_pending_project_delete_requests(&c).unwrap().len(), 1);
    }
}
