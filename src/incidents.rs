//! Port of incidents.go
use crate::auth::{get_user_record, log_action, log_audit_record};
use crate::departments::{project_dept_id, user_can_edit_project_dept, user_has_dept_access};
use crate::error::{Res, R};
use crate::state::{Ctx, UserRecord};
use crate::util::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub const INCIDENT_LIST_RECENT_LIMIT: i64 = 500;

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "saveProjectIncident" | "deleteProjectIncident" | "searchProjectIncidents" => {}
        _ => return None,
    }
    Some((|| -> Res {
        let conn = ctx.db()?;
        let conn: &Connection = &conn;
        match method {
            "saveProjectIncident" => save_project_incident(ctx, conn, &arg_map(args, 0), &arg_str(args, 1)),
            "deleteProjectIncident" => delete_project_incident(ctx, conn, &arg_str(args, 0), &arg_str(args, 1)),
            _ => search_project_incidents(conn, &arg_map(args, 0), &arg_str(args, 1)),
        }
    })())
}

pub fn incident_schema_stmts() -> Vec<&'static str> {
    vec![
        "CREATE TABLE IF NOT EXISTS project_incidents (
			id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			scope_type TEXT NOT NULL DEFAULT 'site',
			scope_key TEXT DEFAULT '',
			target_project_ids TEXT DEFAULT '',
			event_type TEXT NOT NULL DEFAULT 'other',
			event_date TEXT NOT NULL,
			letter_no TEXT DEFAULT '',
			letter_date TEXT DEFAULT '',
			case_title TEXT DEFAULT '',
			title TEXT NOT NULL,
			description TEXT DEFAULT '',
			status TEXT NOT NULL DEFAULT 'open',
			files TEXT DEFAULT '[]',
			created_by TEXT DEFAULT '',
			created_at TEXT DEFAULT '',
			updated_by TEXT DEFAULT '',
			updated_at TEXT DEFAULT ''
		);",
        "CREATE INDEX IF NOT EXISTS idx_project_incidents_project_date ON project_incidents(project_id, event_date DESC);",
        "CREATE INDEX IF NOT EXISTS idx_project_incidents_scope_date ON project_incidents(scope_key, event_date DESC);",
        "CREATE INDEX IF NOT EXISTS idx_project_incidents_letter_no ON project_incidents(letter_no);",
    ]
}

/// Go: incident part of migrateSchema (DDL + party_letters/case_title columns + mock seed reconcile).
pub fn ensure_schema(conn: &Connection) -> R<()> {
    for st in incident_schema_stmts() {
        conn.execute(st, [])?;
    }
    for col in ["party_letters TEXT DEFAULT ''", "case_title TEXT DEFAULT ''", "recorder_name TEXT DEFAULT ''", "category TEXT DEFAULT 'problem'", "category_label TEXT DEFAULT ''"] {
        if let Err(e) = conn.execute(&format!("ALTER TABLE project_incidents ADD COLUMN {}", col), []) {
            if !e.to_string().to_lowercase().contains("duplicate column") {
                return Err(e.into());
            }
        }
    }
    let _ = conn.execute("UPDATE project_incidents SET case_title=title WHERE COALESCE(TRIM(case_title),'')='' AND COALESCE(TRIM(title),'')!=''", []);
    let _ = conn.execute("CREATE INDEX IF NOT EXISTS idx_project_incidents_case ON project_incidents(project_id, case_title)", []);
    reconcile_incident_mock_seed(conn)
}

#[allow(clippy::too_many_arguments)]
pub fn map_project_incident_row(
    id: &str, project_id: &str, scope_type: &str, scope_key: &str, target_project_ids: &str, event_type: &str,
    event_date: &str, letter_no: &str, letter_date: &str, case_title: &str, title: &str, description: &str,
    status: &str, files: &str, created_by: &str, created_at: &str, updated_by: &str, updated_at: &str,
) -> JMap {
    let case_title = if case_title.trim().is_empty() { title } else { case_title };
    let mut m = JMap::new();
    for (k, v) in [
        ("ID", id), ("id", id),
        ("ProjectID", project_id), ("projectId", project_id),
        ("ScopeType", scope_type), ("scopeType", scope_type),
        ("ScopeKey", scope_key), ("scopeKey", scope_key),
        ("TargetProjectIds", target_project_ids), ("targetProjectIds", target_project_ids),
        ("EventType", event_type), ("eventType", event_type),
        ("EventDate", event_date), ("eventDate", event_date),
        ("LetterNo", letter_no), ("letterNo", letter_no),
        ("LetterDate", letter_date), ("letterDate", letter_date),
        ("CaseTitle", case_title), ("caseTitle", case_title),
        ("Title", title), ("title", title),
        ("Description", description), ("description", description),
        ("Status", status), ("status", status),
        ("Files", files), ("files", files),
        ("PartyLetters", ""), ("partyLetters", ""),
        ("CreatedBy", created_by), ("createdBy", created_by),
        ("CreatedAt", created_at), ("createdAt", created_at),
        ("UpdatedBy", updated_by), ("updatedBy", updated_by),
        ("UpdatedAt", updated_at), ("updatedAt", updated_at),
    ] {
        m.insert(k.into(), json!(v));
    }
    m
}

const INCIDENT_SELECT: &str = "SELECT id,project_id,scope_type,scope_key,target_project_ids,event_type,event_date,letter_no,letter_date,COALESCE(case_title,''),title,description,status,files,created_by,created_at,updated_by,updated_at,COALESCE(party_letters,''),COALESCE(recorder_name,''),COALESCE(NULLIF(category,''),'problem'),COALESCE(category_label,'') FROM project_incidents";

fn scan_incident(r: &rusqlite::Row) -> rusqlite::Result<JMap> {
    let g = |i: usize| r.get::<_, Option<String>>(i).map(|o| o.unwrap_or_default());
    let mut row = map_project_incident_row(
        &g(0)?, &g(1)?, &g(2)?, &g(3)?, &g(4)?, &g(5)?, &g(6)?, &g(7)?, &g(8)?, &g(9)?, &g(10)?, &g(11)?, &g(12)?,
        &g(13)?, &g(14)?, &g(15)?, &g(16)?, &g(17)?,
    );
    let pl = g(18)?;
    row.insert("PartyLetters".into(), json!(pl));
    row.insert("partyLetters".into(), json!(pl));
    let rn = g(19)?;
    row.insert("RecorderName".into(), json!(rn));
    row.insert("recorderName".into(), json!(rn));
    let cat = g(20)?;
    let cat_label = g(21)?;
    row.insert("Category".into(), json!(cat));
    row.insert("category".into(), json!(cat));
    row.insert("CategoryLabel".into(), json!(cat_label));
    row.insert("categoryLabel".into(), json!(cat_label));
    Ok(row)
}

/// Go: listProjectIncidentsRecent (Go nil slice => JSON null when empty)
pub fn list_project_incidents_recent(conn: &Connection, limit: i64) -> R<Vec<JMap>> {
    let limit = if limit <= 0 { INCIDENT_LIST_RECENT_LIMIT } else { limit };
    let mut st = conn.prepare(&format!("{} ORDER BY event_date DESC, updated_at DESC LIMIT ?", INCIDENT_SELECT))?;
    let v = st.query_map(params![limit], scan_incident)?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

pub fn incident_matches_dept(user: Option<&UserRecord>, project: &JMap) -> bool {
    let Some(user) = user else { return false };
    let role = normalize_user_role(&user.role);
    if role == "admin" || role == "viewer" {
        return true;
    }
    user_has_dept_access(&user.effective_dept_ids(), &project_dept_id(project))
}

pub fn incident_search_text(row: &JMap) -> String {
    let keys = [
        "CaseTitle", "caseTitle", "Title", "title", "Description", "description", "LetterNo", "letterNo", "PartyLetters",
        "partyLetters", "CategoryLabel",
    ];
    keys.iter().map(|k| row.get(*k).map(to_string).unwrap_or_default()).collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Go: normalizePartyLetters
pub fn normalize_party_letters(raw: &Value) -> String {
    let src: Option<JMap> = match raw {
        Value::Object(m) => Some(m.clone()),
        other => {
            let s = to_string(other).trim().to_string();
            if !s.is_empty() && s != "{}" {
                serde_json::from_str::<Value>(&s).ok().and_then(|v| if let Value::Object(m) = v { Some(m) } else { None })
            } else {
                None
            }
        }
    };
    if let Some(Value::Array(arr)) = src.as_ref().and_then(|m| m.get("letters")) {
        return normalize_letters_v2(arr);
    }
    let mut out = JMap::new();
    for key in ["vendor", "pea", "customer"] {
        let mut slot = json!({"letterNo":"","letterDate":"","detail":""});
        if let Some(Value::Object(s)) = src.as_ref().and_then(|m| m.get(key)) {
            slot["letterNo"] = json!(to_string(&any_first(s, &["letterNo", "LetterNo"])).trim());
            slot["letterDate"] = json!(to_string(&any_first(s, &["letterDate", "LetterDate"])).trim());
            slot["detail"] = json!(to_string(&any_first(s, &["detail", "Detail"])).trim());
        }
        out.insert(key.into(), slot);
    }
    Value::Object(out).to_string()
}

/// หนังสือแบบรายการ (v2): {"v":2,"letters":[{id,from,to,fromName,toName,letterNo,letterDate,subject,detail}]}
fn normalize_letters_v2(arr: &[Value]) -> String {
    let allowed = ["company", "pea", "customer", "other"];
    let mut out: Vec<Value> = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    for item in arr.iter().take(200) {
        let Value::Object(m) = item else { continue };
        let t = |keys: &[&str], max: usize| -> String { to_string(&any_first(m, keys)).trim().chars().take(max).collect() };
        let letter_no = t(&["letterNo", "LetterNo"], 120);
        let letter_date = t(&["letterDate", "LetterDate"], 40);
        let subject = t(&["subject", "Subject"], 300);
        let detail = t(&["detail", "Detail"], 4000);
        if letter_no.is_empty() && letter_date.is_empty() && subject.is_empty() && detail.is_empty() {
            continue;
        }
        let pick = |keys: &[&str]| -> String {
            let v = t(keys, 20);
            if allowed.contains(&v.as_str()) { v } else { "other".to_string() }
        };
        let mut id = t(&["id", "ID"], 40);
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            id = format!("L{}", out.len() + 1);
        }
        let base = id.clone();
        let mut n = 2;
        while seen.contains(&id) {
            id = format!("{}-{}", base, n);
            n += 1;
        }
        seen.insert(id.clone());
        out.push(json!({
            "id": id, "from": pick(&["from"]), "to": pick(&["to"]),
            "fromName": t(&["fromName"], 120), "toName": t(&["toName"], 120),
            "letterNo": letter_no, "letterDate": letter_date, "subject": subject, "detail": detail
        }));
    }
    json!({"v": 2, "letters": out}).to_string()
}

fn letters_v2(letters_json: &str) -> Option<Vec<Value>> {
    let v: Value = serde_json::from_str(letters_json).ok()?;
    match v.get("letters")? {
        Value::Array(a) => Some(a.clone()),
        _ => None,
    }
}

/// ทิศทางตามผู้ส่ง/ผู้รับ → รหัส event_type เดิม (ใช้กรอง/แสดงผลย้อนหลัง)
fn letter_flow(l: &Value) -> &'static str {
    let f = l.get("from").and_then(|x| x.as_str()).unwrap_or("");
    let t = l.get("to").and_then(|x| x.as_str()).unwrap_or("");
    match (f, t) {
        ("company", "pea") => "vendor_report",
        ("pea", "customer") => "pea_to_customer",
        ("customer", "pea") => "customer_to_pea",
        ("pea", "pea") => "pea_internal",
        _ => "other",
    }
}

fn party_slot(letters_json: &str, slot: &str) -> Option<HashMap<String, String>> {
    let v: Value = serde_json::from_str(letters_json).ok()?;
    let item = v.get(slot)?.as_object()?;
    Some(item.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
}

pub fn party_slot_filled(letters_json: &str, slot: &str) -> bool {
    let Some(item) = party_slot(letters_json, slot) else { return false };
    ["letterNo", "letterDate", "detail"].iter().any(|k| !item.get(*k).map(|s| s.trim()).unwrap_or("").is_empty())
}

pub fn incident_matches_event_type(row: &JMap, type_f: &str) -> bool {
    if type_f.is_empty() || type_f == "all" {
        return true;
    }
    let et = row.get("EventType").map(to_string).unwrap_or_default();
    if et == type_f {
        return true;
    }
    let letters = to_string(&any_first(row, &["PartyLetters", "partyLetters"]));
    if let Some(ls) = letters_v2(&letters) {
        return ls.iter().any(|l| letter_flow(l) == type_f);
    }
    match type_f {
        "vendor_report" => party_slot_filled(&letters, "vendor"),
        "pea_to_customer" => party_slot_filled(&letters, "pea"),
        "customer_to_pea" => party_slot_filled(&letters, "customer"),
        "site_bundle" => et == "site_bundle",
        _ => false,
    }
}

/// Go: parseDateOnlyLicense -> year of date (UTC / offset-local as parsed)
fn parse_year(s: &str) -> Option<i32> {
    use chrono::Datelike;
    let s = s.trim();
    if s.len() == 10 {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            return Some(d.year());
        }
    }
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.year())
}

pub fn incident_event_year_be(event_date: &str) -> i64 {
    let e = event_date.trim();
    if e.is_empty() {
        return 0;
    }
    parse_year(e).map(|y| y as i64 + 543).unwrap_or(0)
}

fn int_from_any(v: &Value) -> i64 {
    match v {
        Value::Number(_) | Value::String(_) => to_int(v),
        _ => 0,
    }
}

pub fn search_project_incidents(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let user = match user {
        Some(u) if normalize_user_role(&u.role) != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let get = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let mut page = int_from_any(&get("page"));
    if page < 1 {
        page = 1;
    }
    let mut page_size = int_from_any(&get("pageSize"));
    if page_size < 1 {
        page_size = 50;
    }
    if page_size > 5000 {
        page_size = 5000;
    }
    let q = to_string(&get("q")).trim().to_lowercase();
    let dept_f = to_string(&get("deptFilter")).trim().to_string();
    let project_f = to_string(&any_first(data, &["projectId", "projectID"])).trim().to_string();
    let type_f = to_string(&get("eventTypeFilter")).trim().to_string();
    let status_f = to_string(&get("statusFilter")).trim().to_string();
    let category_f = to_string(&get("categoryFilter")).trim().to_string();
    let year_f = int_from_any(&any_first(data, &["eventYearBE", "eventYear", "contractYear"]));

    let projects = crate::projects::list_projects_maps(conn)?;
    let mut proj_map: HashMap<String, JMap> = HashMap::new();
    for p in projects {
        let pid = to_string(p.get("ID").unwrap_or(&Value::Null));
        if !incident_matches_dept(Some(&user), &p) {
            continue;
        }
        if !dept_f.is_empty() && dept_f != "all" {
            let p_dept = project_dept_id(&p);
            let p_dept_name = to_string(&any_first(&p, &["Department", "department"])).trim().to_string();
            if p_dept != dept_f && p_dept_name != dept_f {
                continue;
            }
        }
        proj_map.insert(pid, p);
    }

    let mut st = conn.prepare(&format!("{} ORDER BY event_date DESC, updated_at DESC", INCIDENT_SELECT))?;
    let rows = st.query_map([], scan_incident)?;
    let mut year_set: HashSet<i64> = HashSet::new();
    let mut filtered: Vec<JMap> = vec![];
    for row in rows {
        let row = row?;
        let gs = |k: &str| row.get(k).map(to_string).unwrap_or_default();
        let pid = gs("ProjectID");
        let mut p = proj_map.get(&pid);
        if p.is_none() {
            if project_f.is_empty() {
                continue;
            }
            let mut found = None;
            for tid in gs("TargetProjectIds").split(',') {
                let tid = tid.trim();
                if !tid.is_empty() {
                    if let Some(pp) = proj_map.get(tid) {
                        found = Some(pp);
                        break;
                    }
                }
            }
            match found {
                Some(pp) => p = Some(pp),
                None => continue,
            }
        }
        let p = p.unwrap();
        let ye = incident_event_year_be(&gs("EventDate"));
        if ye > 0 {
            year_set.insert(ye);
        }
        if !project_f.is_empty() {
            let mut m = pid == project_f;
            if !m {
                m = gs("TargetProjectIds").split(',').any(|t| t.trim() == project_f);
            }
            if !m {
                continue;
            }
        }
        if !incident_matches_event_type(&row, &type_f) {
            continue;
        }
        if !status_f.is_empty() && status_f != "all" && gs("Status") != status_f {
            continue;
        }
        if !category_f.is_empty() && category_f != "all" && gs("Category") != category_f {
            continue;
        }
        if year_f > 0 && incident_event_year_be(&gs("EventDate")) != year_f {
            continue;
        }
        if !q.is_empty() {
            let text = incident_search_text(&row);
            // Nationwide incidents cover many branches (TargetProjectIds): search every branch's names,
            // not just the primary project, so a location name finds the incident.
            let tids = gs("TargetProjectIds");
            let mut hit = text.contains(&q);
            if !hit {
                let targets = tids.split(',').filter_map(|t| proj_map.get(t.trim()));
                'search: for pp in std::iter::once(p).chain(targets) {
                    for k in ["Company", "ProjectName", "ShortName", "MainProjectName", "Phase", "Region"] {
                        let v = to_string(&any_first(pp, &[k, &k.to_lowercase(), &format!("{}{}", k[..1].to_lowercase(), &k[1..])]));
                        if !v.is_empty() && v.to_lowercase().contains(&q) {
                            hit = true;
                            break 'search;
                        }
                    }
                }
            }
            if !hit {
                continue;
            }
        }
        filtered.push(row);
    }

    let mut years: Vec<i64> = year_set.into_iter().collect();
    years.sort_by(|a, b| b.cmp(a));

    let total = filtered.len() as i64;
    let mut start = (page - 1) * page_size;
    if start > total {
        start = total;
    }
    let mut end = start + page_size;
    if end > total {
        end = total;
    }
    // Go: filtered is a nil slice when nothing matched => "items": null
    let items = if filtered.is_empty() {
        Value::Null
    } else {
        Value::Array(filtered[start as usize..end as usize].iter().cloned().map(Value::Object).collect())
    };
    Ok(json!({"status":"success","items":items,"total":total,"page":page,"pageSize":page_size,"eventYearsBE":years}))
}

fn now_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn save_project_incident(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = match get_user_record(conn, user_name)? {
        Some(u) if normalize_user_role(&u.role) != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let g = |keys: &[&str]| to_string(&any_first(data, keys)).trim().to_string();
    let project_id = g(&["projectId", "ProjectID"]);
    if project_id.is_empty() {
        return Ok(denied("กรุณาเลือกโครงการ"));
    }
    let Some(project) = crate::projects::get_project_by_id(conn, &project_id)? else {
        return Ok(denied("ไม่พบโครงการ"));
    };
    if !user_can_edit_project_dept(Some(&user), &project_dept_id(&project)) {
        return Ok(denied("ไม่มีสิทธิ์"));
    }

    let event_date = g(&["eventDate", "EventDate"]);
    let mut case_title = g(&["caseTitle", "CaseTitle", "title", "Title"]);
    let mut title = g(&["title", "Title"]);
    if case_title.is_empty() {
        case_title = title.clone();
    }
    if title.is_empty() {
        title = case_title.clone();
    }
    if event_date.is_empty() {
        return Ok(denied("กรุณาระบุวันที่เกิดเหตุ"));
    }
    if case_title.is_empty() {
        return Ok(denied("กรุณาระบุชื่อเรื่องที่มีปัญหา"));
    }

    let mut scope_type = g(&["scopeType", "ScopeType"]);
    if scope_type != "site" && scope_type != "phase" {
        scope_type = "site".into();
    }
    let mut scope_key = g(&["scopeKey", "ScopeKey"]);
    let mut target_project_ids = g(&["targetProjectIds", "TargetProjectIds"]);
    if scope_type == "site" {
        scope_key = format!("INDIV::{}", project_id);
        target_project_ids = project_id.clone();
    }

    let mut event_type = g(&["eventType", "EventType"]);
    if event_type.is_empty() {
        event_type = "other".into();
    }
    let mut letter_no = g(&["letterNo", "LetterNo"]);
    let mut letter_date = g(&["letterDate", "LetterDate"]);
    let description = g(&["description", "Description"]);
    let recorder_name: String = g(&["recorderName", "RecorderName"]).trim().chars().take(120).collect();
    let mut status = g(&["status", "Status"]);
    if status.is_empty() {
        status = "open".into();
    }
    let mut files = json_string(&any_first(data, &["files", "Files"]));
    if files.is_empty() {
        files = "[]".into();
    }
    let party_letters = normalize_party_letters(&any_first(data, &["partyLetters", "PartyLetters"]));
    let mut category = g(&["category", "Category"]);
    if !["problem", "holder_change", "insurance", "contract_change", "other"].contains(&category.as_str()) {
        category = "problem".into();
    }
    let category_label: String = g(&["categoryLabel", "CategoryLabel"]).trim().chars().take(120).collect();
    if let Some(ls) = letters_v2(&party_letters) {
        for l in &ls {
            if letter_no.is_empty() {
                letter_no = l.get("letterNo").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            }
            if letter_date.is_empty() {
                letter_date = l.get("letterDate").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            }
        }
        if ls.len() > 1 {
            event_type = "site_bundle".into();
        } else if ls.len() == 1 {
            event_type = letter_flow(&ls[0]).into();
        }
    } else {
    if letter_no.is_empty() || letter_date.is_empty() {
        for key in ["vendor", "pea", "customer"] {
            if let Some(slot) = party_slot(&party_letters, key) {
                if letter_no.is_empty() {
                    letter_no = slot.get("letterNo").map(|s| s.trim().to_string()).unwrap_or_default();
                }
                if letter_date.is_empty() {
                    letter_date = slot.get("letterDate").map(|s| s.trim().to_string()).unwrap_or_default();
                }
            }
        }
    }
    let filled = ["vendor", "pea", "customer"].iter().filter(|k| party_slot_filled(&party_letters, k)).count();
    if filled > 1 {
        event_type = "site_bundle".into();
    } else if filled == 1 {
        if party_slot_filled(&party_letters, "vendor") {
            event_type = "vendor_report".into();
        } else if party_slot_filled(&party_letters, "pea") {
            event_type = "pea_to_customer".into();
        } else if party_slot_filled(&party_letters, "customer") {
            event_type = "customer_to_pea".into();
        }
    }
    }

    let now = now_utc();
    let mut id = g(&["id", "ID"]);
    let mut exists = false;
    if !id.is_empty() {
        exists = conn
            .query_row("SELECT id FROM project_incidents WHERE id=?", params![id], |r| r.get::<_, String>(0))
            .optional()?
            .is_some();
    }
    if id.is_empty() {
        id = format!("INC-{}", uuid::Uuid::new_v4().to_string().to_uppercase()[..12].to_string());
    }
    let is_new = !exists;
    if is_new {
        conn.execute(
            "INSERT INTO project_incidents(id,project_id,scope_type,scope_key,target_project_ids,event_type,event_date,letter_no,letter_date,case_title,title,description,status,files,party_letters,created_by,created_at,updated_by,updated_at,recorder_name,category,category_label) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![id, project_id, scope_type, scope_key, target_project_ids, event_type, event_date, letter_no, letter_date, case_title, title, description, status, files, party_letters, user_name, now, user_name, now, recorder_name, category, category_label],
        )?;
    } else {
        let existing_pid: Option<String> = conn
            .query_row("SELECT project_id FROM project_incidents WHERE id=?", params![id], |r| r.get(0))
            .optional()?;
        let Some(existing_pid) = existing_pid else { return Ok(denied("ไม่พบรายการ")) };
        let existing_project = crate::projects::get_project_by_id(conn, &existing_pid)?;
        match existing_project {
            Some(p) if user_can_edit_project_dept(Some(&user), &project_dept_id(&p)) => {}
            _ => return Ok(denied("ไม่มีสิทธิ์")),
        }
        conn.execute(
            "UPDATE project_incidents SET project_id=?,scope_type=?,scope_key=?,target_project_ids=?,event_type=?,event_date=?,letter_no=?,letter_date=?,case_title=?,title=?,description=?,status=?,files=?,party_letters=?,updated_by=?,updated_at=?,recorder_name=?,category=?,category_label=? WHERE id=?",
            params![project_id, scope_type, scope_key, target_project_ids, event_type, event_date, letter_no, letter_date, case_title, title, description, status, files, party_letters, user_name, now, recorder_name, category, category_label, id],
        )?;
        let _ = crate::files::relocate_incident_files(conn, &project_id, &id);
    }
    let action = if is_new { "CREATE" } else { "UPDATE" };
    log_action(conn, "บันทึกเหตุการณ์", &format!("{} โครงการ {}: {}", action, project_id, case_title), user_name);
    log_audit_record(conn, user_name, "PROJECT_INCIDENT", &id, action, &format!("projectId={}", project_id));
    Ok(json!({"status":"success","id":id}))
}

pub fn delete_project_incident(ctx: &Ctx, conn: &Connection, id: &str, user_name: &str) -> Res {
    let user = match get_user_record(conn, user_name)? {
        Some(u) if normalize_user_role(&u.role) != "guest" => u,
        _ => return Ok(denied("กรุณาเข้าสู่ระบบ")),
    };
    let id = id.trim();
    if id.is_empty() {
        return Ok(denied("ไม่พบรายการ"));
    }
    let row: Option<(String, String)> = conn
        .query_row("SELECT project_id,title FROM project_incidents WHERE id=?", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((project_id, title)) = row else { return Ok(denied("ไม่พบรายการ")) };
    match crate::projects::get_project_by_id(conn, &project_id)? {
        Some(p) if user_can_edit_project_dept(Some(&user), &project_dept_id(&p)) => {}
        _ => return Ok(denied("ไม่มีสิทธิ์")),
    }
    let _ = crate::files::delete_incident_files(conn, &project_id, id, user_name);
    conn.execute("DELETE FROM project_incidents WHERE id=?", params![id])?;
    log_action(conn, "ลบเหตุการณ์", &format!("ลบ {} โครงการ {}", title, project_id), user_name);
    log_audit_record(conn, user_name, "PROJECT_INCIDENT", id, "DELETE", &format!("projectId={}", project_id));
    Ok(json!({"status":"success"}))
}

// ---------- demo seed (PEA_SEED_INCIDENT_DEMO=1) ----------

pub fn reconcile_incident_mock_seed(conn: &Connection) -> R<()> {
    if std::env::var("PEA_SEED_INCIDENT_DEMO").map(|v| v == "1").unwrap_or(false) {
        seed_incident_mock_data(conn)
    } else {
        remove_incident_mock_seed(conn)
    }
}

pub fn remove_incident_mock_seed(conn: &Connection) -> R<()> {
    const MOCK_COMPANY: &str = "บริษัท ตัวอย่าง NEXUS จำกัด";
    for id in ["INC-DEMO-001", "INC-DEMO-002", "INC-DEMO-003", "INC-DEMO-004", "INC-DEMO-005"] {
        conn.execute("DELETE FROM project_incidents WHERE id=?", params![id])?;
    }
    for id in ["DEMO-INC-SITE-A", "DEMO-INC-SITE-B", "DEMO-INC-SITE-C"] {
        for stmt in [
            "DELETE FROM maintenance WHERE project_id=?",
            "DELETE FROM project_licenses WHERE project_id=?",
            "DELETE FROM project_license_history WHERE project_id=?",
            "DELETE FROM project_file_meta WHERE project_id=?",
            "DELETE FROM project_custom_folders WHERE project_id=?",
            "DELETE FROM project_incidents WHERE project_id=?",
        ] {
            conn.execute(stmt, params![id])?;
        }
        conn.execute("DELETE FROM projects WHERE id=? AND company=?", params![id, MOCK_COMPANY])?;
    }
    Ok(())
}

pub fn seed_incident_mock_data(conn: &Connection) -> R<()> {
    let (dept_id, dept_name, dept_code) = ("DEPT-001", "แผนกจัดการธุรกิจพลังงานทดแทน 2", "ผธท.2");
    let (main_name, phase) = ("โครงการตัวอย่างเหตุการณ์ NEXUS", "เฟส 1");
    let pids = ["DEMO-INC-SITE-A", "DEMO-INC-SITE-B", "DEMO-INC-SITE-C"];
    let _ = conn.execute(
        "INSERT OR IGNORE INTO departments(id,code,name,short_name,active) VALUES(?,?,?,?,1)",
        params![dept_id, dept_code, dept_name, dept_code],
    );
    let remark = "ข้อมูล mock สำหรับทดสอบโมดูลเหตุการณ์/หนังสือ (ผธท.2)";
    let sites = [
        (pids[0], "อาคาร A", "กฟน.1", "M-INC-A"),
        (pids[1], "อาคาร B", "กฟน.1", "M-INC-B"),
        (pids[2], "อาคาร C", "กฟน.2", "M-INC-C"),
    ];
    for (id, short, region, meter) in sites {
        conn.execute(
            "INSERT OR IGNORE INTO projects(
			id,company,project_name,project_type,main_project_name,short_name,phase,department,department_id,
			start_date,kwp,pea_region,duration_years,duration_cycles,maint_freq,lat,lng,meter_no,
			rule_type,rule_value,vendor_contract,vendor_files,owner_contract,owner_files,default_inspector,project_files,remarks,trial_period
		) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id, "บริษัท ตัวอย่าง NEXUS จำกัด", short, "nationwide", main_name, short, phase, dept_name, dept_id,
                "2024-01-01", "250", region, "20", "240", "quarterly", "13.7563", "100.5018", meter,
                "first_day", "1", "", "[]", "", "[]", "", "[]", remark, 0
            ],
        )?;
        let _ = conn.execute(
            "UPDATE projects SET department=?, department_id=?, remarks=? WHERE id=?",
            params![dept_name, dept_id, remark, id],
        );
    }
    let _ = conn.execute(
        "DELETE FROM departments WHERE id='DEPT-INC-MOCK' AND NOT EXISTS (SELECT 1 FROM projects WHERE department_id='DEPT-INC-MOCK')",
        [],
    );

    let now = now_utc();
    let anchor = pids[0];
    let all_ids = pids.join(",");
    let phase_key = format!("NW::{}::{}", main_name, phase);
    let case_storm = "แผงเสียหายจากพายุ";
    let case_inv = "ความผิดปกติของอินเวอร์เตอร์ อาคาร B";
    let site_a = format!("INDIV::{}", anchor);
    let site_b = format!("INDIV::{}", pids[1]);
    // id, project, scopeType, scopeKey, targets, eventType, eventDate, letterNo, letterDate, caseTitle, title, description, status
    let rows: Vec<[&str; 13]> = vec![
        ["INC-DEMO-001", anchor, "site", &site_a, anchor, "vendor_report", "2024-03-15", "Vendor-001/2567", "2024-03-16", case_storm, "แจ้งเหตุแผงเสียหาย", "Vendor แจ้งว่าแผงโซลาร์บางส่วนเสียหายจากพายุฤดูร้อน ขอเข้าตรวจสอบ", "monitoring"],
        ["INC-DEMO-002", anchor, "phase", &phase_key, &all_ids, "pea_to_customer", "2024-03-22", "กฟภ. 456/2567", "2024-03-22", case_storm, "แจ้งลูกค้าเรื่องเหตุแผงเสียหาย", "กฟภ. มีหนังสือแจ้งลูกค้าให้ทราบความคืบหน้าและแผนซ่อม", "open"],
        ["INC-DEMO-003", anchor, "site", &site_a, anchor, "customer_to_pea", "2024-04-01", "CUST-78/2567", "2024-04-01", case_storm, "ลูกค้าขอเลื่อนวันเข้าซ่อม", "ลูกค้าขอเลื่อนวันปฏิบัติงานเป็นสัปดาห์ถัดไป", "resolved"],
        ["INC-DEMO-004", anchor, "phase", &phase_key, &all_ids, "pea_internal", "2024-04-10", "กฟภ.ภายใน 12/2567", "2024-04-10", case_storm, "บันทึกภายในเรื่องแผนบำรุงรักษาพิเศษ", "บันทึกภายในเพื่อประสานแผนก O&M หลังเหตุพายุ", "closed"],
        ["INC-DEMO-005", pids[1], "site", &site_b, pids[1], "other", "2025-01-20", "กฟภ. 89/2568", "2025-01-21", case_inv, "ตรวจพบความผิดปกติของอินเวอร์เตอร์", "พบ error code ชั่วคราวที่อินเวอร์เตอร์อาคาร B — ติดตามผล", "open"],
    ];
    for r in rows {
        conn.execute(
            "INSERT OR IGNORE INTO project_incidents(
			id,project_id,scope_type,scope_key,target_project_ids,event_type,event_date,letter_no,letter_date,case_title,title,description,status,files,created_by,created_at,updated_by,updated_at
		) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7], r[8], r[9], r[10], r[11], r[12], "[]", "admin", now, "admin", now],
        )?;
        let _ = conn.execute(
            "UPDATE project_incidents SET case_title=?, title=?, description=?, event_type=?, letter_no=?, letter_date=?, status=? WHERE id=?",
            params![r[9], r[10], r[11], r[5], r[7], r[8], r[12], r[0]],
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn party_letters() {
        let s = normalize_party_letters(&json!({"vendor":{"letterNo":" V1 ","detail":"x"}}));
        assert!(party_slot_filled(&s, "vendor"));
        assert!(!party_slot_filled(&s, "pea"));
        assert_eq!(
            s,
            r#"{"customer":{"detail":"","letterDate":"","letterNo":""},"pea":{"detail":"","letterDate":"","letterNo":""},"vendor":{"detail":"x","letterDate":"","letterNo":"V1"}}"#
        );
        let s2 = normalize_party_letters(&Value::String(s.clone()));
        assert_eq!(s, s2);
    }

    #[test]
    fn years() {
        assert_eq!(incident_event_year_be("2024-03-15"), 2567);
        assert_eq!(incident_event_year_be("2024-03-15T10:00:00Z"), 2567);
        assert_eq!(incident_event_year_be("bad"), 0);
    }

    #[test]
    fn event_type_match() {
        let mut row = map_project_incident_row("1", "p", "site", "", "", "other", "2024-01-01", "", "", "", "t", "", "open", "[]", "", "", "", "");
        let pl = normalize_party_letters(&json!({"pea":{"letterNo":"1"}}));
        row.insert("PartyLetters".into(), json!(pl));
        assert!(incident_matches_event_type(&row, "pea_to_customer"));
        assert!(!incident_matches_event_type(&row, "vendor_report"));
        assert!(incident_matches_event_type(&row, "other"));
        assert!(incident_matches_event_type(&row, "all"));
        assert_eq!(row["CaseTitle"], json!("t"));
    }

    #[test]
    fn schema_ok() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE projects(id TEXT, company TEXT); CREATE TABLE maintenance(project_id TEXT); CREATE TABLE project_licenses(project_id TEXT); CREATE TABLE project_license_history(project_id TEXT); CREATE TABLE project_file_meta(project_id TEXT); CREATE TABLE project_custom_folders(project_id TEXT);").unwrap();
        ensure_schema(&c).unwrap();
        ensure_schema(&c).unwrap();
        assert!(list_project_incidents_recent(&c, 0).unwrap().is_empty());
    }
}
