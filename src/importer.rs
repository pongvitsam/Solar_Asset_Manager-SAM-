//! Port of main.go exportAllForMigration / runImport / importPayload (lines ~3179-3822).
use crate::auth::{ensure_hashed_password, log_action};
use crate::error::{AppError, R};
use crate::state::App;
use crate::util::*;
use rusqlite::{params, Connection, Row};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const MAX_BODY_SIZE: u64 = 32 << 20;

/// Read any SQLite value as a string (Go's Scan converts numbers to string).
fn cs(r: &Row, i: usize) -> String {
    use rusqlite::types::ValueRef;
    match r.get_ref(i) {
        Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).into_owned(),
        Ok(ValueRef::Integer(n)) => n.to_string(),
        Ok(ValueRef::Real(f)) => f.to_string(),
        Ok(ValueRef::Blob(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    }
}

fn ci(r: &Row, i: usize) -> i64 {
    r.get::<_, Option<i64>>(i).ok().flatten().unwrap_or(0)
}

/// Go nil slice marshals as null.
fn list_or_null(v: Vec<Value>) -> Value {
    if v.is_empty() {
        Value::Null
    } else {
        Value::Array(v)
    }
}

/// Go: exportAllForMigration (GET /?action=export, admin only; the caller checks the role).
pub fn export_all_for_migration(conn: &Connection, user: &str) -> R<Value> {
    let projects = crate::projects::list_projects_vec(conn)?;
    let maintenance = list_maintenance(conn)?;
    let statuses = list_statuses_for_export(conn)?;
    let users = list_users_for_export(conn)?;
    let departments = list_departments_for_export(conn)?;
    let settings = list_settings_for_export(conn)?;
    let cycle_overrides = list_cycle_overrides_for_export(conn)?;
    let logs = list_logs_for_export(conn)?;
    log_action(conn, "EXPORT", "Migration export (?action=export)", user);
    Ok(json!({
        "status": "success",
        "exportedAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "projects": list_or_null(projects),
        "maintenance": list_or_null(maintenance),
        "statuses": list_or_null(statuses),
        "users": list_or_null(users),
        "departments": Value::Array(departments),
        "settings": list_or_null(settings),
        "cycleOverrides": list_or_null(cycle_overrides),
        "deptVault": Value::Null,
        "maintWorkflows": Value::Null,
        "licenseTypes": Value::Null,
        "projectLicenses": Value::Null,
        "logs": list_or_null(logs),
        "message": "",
    }))
}

fn list_maintenance(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT project_id,visit_no,scheduled_date,actual_date,remarks,row_id,files,cycle_matched,COALESCE(actual_date_start,''),COALESCE(recorder_name,'') FROM maintenance")?;
    let rows = st.query_map([], |r| {
        Ok(json!({
            "ProjectID": cs(r, 0), "VisitNo": cs(r, 1), "ScheduledDate": cs(r, 2), "ActualDate": cs(r, 3),
            "ActualDateStart": cs(r, 8), "RecorderName": cs(r, 9), "Remarks": cs(r, 4), "RowId": cs(r, 5), "Files": cs(r, 6), "CycleMatched": cs(r, 7),
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn list_statuses_for_export(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT period_key,status,inspector,exec_checked,last_updated FROM statuses")?;
    let rows = st.query_map([], |r| {
        Ok(json!({
            "PeriodKey": cs(r, 0), "Status": cs(r, 1), "Inspector": cs(r, 2),
            "ExecChecked": ci(r, 3) == 1, "LastUpdated": cs(r, 4),
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn list_users_for_export(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT username,password,role,depts,COALESCE(show_tracking,'true'),COALESCE(password_view,'') FROM users ORDER BY lower(username)")?;
    let rows = st.query_map([], |r| {
        Ok(json!({
            "Username": cs(r, 0), "Password": cs(r, 1), "Role": cs(r, 2), "Depts": cs(r, 3),
            "ShowTracking": cs(r, 4), "PasswordView": cs(r, 5),
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn list_departments_for_export(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT id, code, name, COALESCE(short_name,''), COALESCE(folder_link,''), sort_order, COALESCE(active,1), COALESCE(notes,''), COALESCE(contact_name,''), COALESCE(contact_phone,''), COALESCE(contact_email,'') FROM departments ORDER BY sort_order ASC, name ASC")?;
    let rows = st.query_map([], |r| {
        Ok(json!({
            "ID": cs(r, 0), "Code": cs(r, 1), "Name": cs(r, 2), "ShortName": cs(r, 3), "FolderLink": cs(r, 4),
            "SortOrder": ci(r, 5), "Active": ci(r, 6) == 1, "Notes": cs(r, 7),
            "ContactName": cs(r, 8), "ContactPhone": cs(r, 9), "ContactEmail": cs(r, 10),
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn list_settings_for_export(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT key,value FROM settings")?;
    let rows = st.query_map([], |r| Ok(json!({"Key": cs(r, 0), "Value": cs(r, 1)})))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn list_cycle_overrides_for_export(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT project_id,offset_val,COALESCE(cycle_from,0),COALESCE(cycle_to,0),last_update,update_by FROM cycle_overrides")?;
    let rows = st.query_map([], |r| {
        Ok(json!({
            "ProjectID": cs(r, 0), "Offset": ci(r, 1), "CycleFrom": ci(r, 2), "CycleTo": ci(r, 3),
            "LastUpdate": cs(r, 4), "UpdateBy": cs(r, 5),
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn list_logs_for_export(conn: &Connection) -> R<Vec<Value>> {
    let mut st = conn.prepare("SELECT timestamp,user_name,action,detail FROM logs ORDER BY id ASC")?;
    let rows = st.query_map([], |r| Ok(json!({"Timestamp": cs(r, 0), "User": cs(r, 1), "Action": cs(r, 2), "Detail": cs(r, 3)})))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

// ------------------------------------------------------------------ import

fn truncate_trim(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.len() <= n {
        return s.to_string();
    }
    let mut e = n;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    format!("{}...", &s[..e])
}

fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Go: url.Parse + q.Set("action","export") (+ username/password) + Encode.
fn build_export_url(raw: &str, user: &str, pass: &str) -> String {
    let raw = raw.trim();
    let raw = raw.split('#').next().unwrap_or(raw);
    let (base, query) = match raw.split_once('?') {
        Some((b, q)) => (b, q),
        None => (raw, ""),
    };
    let mut pairs: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter(|p| {
            let k = p.split('=').next().unwrap_or("");
            !(k == "action" || (!user.trim().is_empty() && (k == "username" || k == "password")))
        })
        .map(|p| p.to_string())
        .collect();
    pairs.push("action=export".into());
    if !user.trim().is_empty() {
        pairs.push(format!("username={}", pct_encode(user.trim())));
        pairs.push(format!("password={}", pct_encode(pass)));
    }
    format!("{}?{}", base, pairs.join("&"))
}

/// Go: runImport (CLI flags --import-url / --import-file / --import-user / --import-pass)
pub fn run_import(app: &Arc<App>, import_url: &str, import_file: &str, import_user: &str, import_pass: &str) -> R<()> {
    let raw: String;
    if !import_file.trim().is_empty() {
        let bytes = std::fs::read(import_file).map_err(|e| AppError(format!("อ่านไฟล์ import ไม่สำเร็จ: {}", e)))?;
        raw = String::from_utf8_lossy(&bytes).into_owned();
        log::info!("กำลัง import จากไฟล์: {}", import_file);
    } else {
        let u = build_export_url(import_url, import_user, import_pass);
        log::info!("กำลังดึงข้อมูลจาก GAS: {}", u);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(180)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut resp = agent.get(&u).call().map_err(|e| AppError(format!("เชื่อมต่อ GAS ไม่สำเร็จ: {}", e)))?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY_SIZE)
            .read_to_string()
            .map_err(|e| AppError(format!("อ่าน response ไม่สำเร็จ: {}", e)))?;
        if status != 200 {
            return Err(AppError(format!("GAS ตอบกลับ HTTP {}: {}", status, truncate_trim(&body, 300))));
        }
        raw = body;
    }
    let trimmed = raw.trim();
    if trimmed.starts_with('<') {
        return Err(AppError(format!(
            "ได้ HTML กลับมาแทน JSON (ตรวจสอบว่า doGet รองรับ ?action=export และ deploy เวอร์ชันล่าสุดแล้ว). หัวข้อมูล: {}",
            truncate_trim(trimmed, 200)
        )));
    }
    let payload: Value = serde_json::from_str(trimmed).map_err(|e| AppError(format!("แปลง JSON ไม่สำเร็จ: {} (หัวข้อมูล: {})", e, truncate_trim(trimmed, 200))))?;
    let status = payload_get(&payload, "status").map(to_string).unwrap_or_default();
    if !status.is_empty() && status != "success" {
        let msg = payload_get(&payload, "message").map(to_string).unwrap_or_default();
        return Err(AppError(format!("export endpoint แจ้งสถานะ: {} {}", status, msg)));
    }
    let conn = app.pool.get()?;
    import_payload(&conn, &payload)
}

/// Case-insensitive top-level lookup (Go's encoding/json matches struct fields case-insensitively).
fn payload_get<'a>(p: &'a Value, key: &str) -> Option<&'a Value> {
    let m = p.as_object()?;
    if let Some(v) = m.get(key) {
        return Some(v);
    }
    m.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

fn payload_list(p: &Value, key: &str) -> Vec<JMap> {
    match payload_get(p, key) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_object().cloned()).collect(),
        _ => vec![],
    }
}

fn trial_period_int(v: &Value) -> i64 {
    if to_bool(v) {
        return 1;
    }
    let s = to_string(v).trim().to_lowercase();
    if s == "1" || s == "yes" {
        1
    } else {
        0
    }
}

fn normalize_dept_vault_scope(s: &str) -> &'static str {
    match s.trim().to_lowercase().as_str() {
        "mainproject" | "main_project" | "nationwide" => "mainProject",
        "project" => "project",
        _ => "dept",
    }
}

/// Go: sanitizeDeptCode
fn dept_code_base(name: &str, seq: i32) -> String {
    let code: String = name.trim().chars().filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')).take(20).collect();
    if code.is_empty() {
        format!("D{:03}", seq + 1)
    } else {
        code
    }
}

fn s(r: &JMap, keys: &[&str]) -> String {
    to_string(&any_first(r, keys))
}

fn err(ctx: &str, e: rusqlite::Error) -> AppError {
    AppError(format!("{}: {}", ctx, e))
}

/// Go: importPayload (single transaction; rolled back on any error).
pub fn import_payload(conn: &Connection, p: &Value) -> R<()> {
    let tx = conn.unchecked_transaction()?;
    let mut counts: std::collections::BTreeMap<&str, i64> = Default::default();
    let mut bump = |k: &'static str| {
        *counts.entry(k).or_insert(0) += 1;
    };

    // Projects (upsert by ID)
    let proj_sql = "INSERT OR REPLACE INTO projects(id,company,project_name,project_type,main_project_name,short_name,phase,department,start_date,kwp,actual_kwp,pea_region,duration_years,duration_cycles,maint_freq,lat,lng,meter_no,rule_type,rule_value,vendor_contract,vendor_files,owner_contract,owner_files,default_inspector,project_files,remarks,trial_period) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)";
    for r in payload_list(p, "projects") {
        let mut id = s(&r, &["ID", "id"]).trim().to_string();
        if id.is_empty() {
            id = new_id("PRJ");
        }
        let new_start = crate::projects::normalize_start_date_for_storage(&s(&r, &["StartDate", "startDate"]));
        crate::projects::clear_cycle_overrides_on_start_date_change(&tx, &[id.clone()], &new_start).map_err(|e| AppError(format!("import projects clear cycle overrides: {}", e)))?;
        tx.execute(
            proj_sql,
            params![
                id,
                s(&r, &["Company", "company"]),
                s(&r, &["ProjectName", "projectName"]),
                s(&r, &["ProjectType", "projectType"]),
                s(&r, &["MainProjectName", "mainProjectName"]),
                s(&r, &["ShortName", "shortName"]),
                s(&r, &["Phase", "phase"]),
                s(&r, &["Department", "department"]),
                new_start,
                s(&r, &["kWp", "kwp"]),
                s(&r, &["kWpActual", "kwpActual", "actualKwp", "actual_kwp"]),
                s(&r, &["PEARegion", "peaRegion"]),
                s(&r, &["DurationYears", "durationYear"]),
                s(&r, &["DurationCycles", "durationCycle"]),
                s(&r, &["MaintFreq", "maintFreq"]),
                s(&r, &["Lat", "lat"]),
                s(&r, &["Lng", "lng"]),
                s(&r, &["MeterNo", "meterNo"]),
                s(&r, &["RuleType", "ruleType"]),
                s(&r, &["RuleValue", "ruleValue"]),
                s(&r, &["VendorContract", "vendorContract"]),
                json_string(&any_first(&r, &["VendorFiles", "vendorFiles"])),
                s(&r, &["OwnerContract", "ownerContract"]),
                json_string(&any_first(&r, &["OwnerFiles", "ownerFiles"])),
                s(&r, &["DefaultInspector", "inspector"]),
                json_string(&any_first(&r, &["ProjectFiles", "projectFiles"])),
                clamp_remarks(&s(&r, &["Remarks", "remarks"])),
                trial_period_int(&any_first(&r, &["TrialPeriod", "trialPeriod"])),
            ],
        )
        .map_err(|e| err("import projects", e))?;
        bump("projects");
    }

    // Maintenance (upsert by RowId; regenerate empty/malformed/duplicate ids)
    let mut seen_row_ids = std::collections::HashSet::new();
    let mut regen = 0;
    for r in payload_list(p, "maintenance") {
        let mut rid = s(&r, &["RowId", "rowId"]).trim().to_string();
        if rid.is_empty() || rid == "{}" || rid == "[]" || seen_row_ids.contains(&rid) {
            regen += 1;
            rid = format!("{}-IMP{}", new_id("M"), regen);
        }
        seen_row_ids.insert(rid.clone());
        let pid = s(&r, &["ProjectID", "projectId"]).trim().to_string();
        if pid.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO maintenance(row_id,project_id,visit_no,scheduled_date,actual_date,remarks,files,cycle_matched,actual_date_start,recorder_name) VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![
                rid,
                pid,
                s(&r, &["VisitNo", "visitNo"]),
                s(&r, &["ScheduledDate", "scheduledDate"]),
                s(&r, &["ActualDate", "actualDate"]),
                s(&r, &["Remarks", "remarks"]),
                json_string(&any_first(&r, &["Files", "files"])),
                s(&r, &["CycleMatched", "cycleMatched"]),
                s(&r, &["ActualDateStart", "actualDateStart"]),
                s(&r, &["RecorderName", "recorderName"]),
            ],
        )
        .map_err(|e| err("import maintenance", e))?;
        bump("maintenance");
    }

    // Statuses
    for r in payload_list(p, "statuses") {
        let key = s(&r, &["PeriodKey", "periodKey"]).trim().to_string();
        if key.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO statuses(period_key,status,inspector,exec_checked,last_updated) VALUES(?,?,?,?,?)",
            params![
                key,
                s(&r, &["Status", "status"]),
                s(&r, &["Inspector", "inspector"]),
                bool_to_int(to_bool(&any_first(&r, &["ExecChecked", "execChecked"]))),
                s(&r, &["LastUpdated", "lastUpdated"]),
            ],
        )
        .map_err(|e| err("import statuses", e))?;
        bump("statuses");
    }

    // Users
    for r in payload_list(p, "users") {
        let uname = s(&r, &["Username", "username"]).trim().to_string();
        if uname.is_empty() {
            continue;
        }
        let mut role = s(&r, &["Role", "role"]).trim().to_lowercase();
        if role != "admin" && role != "editor" {
            role = "editor".into();
        }
        let mut depts = s(&r, &["Depts", "depts"]);
        if depts.trim().is_empty() {
            depts = "ALL".into();
        }
        let show_tracking = format_show_tracking(parse_show_tracking_any(&any_first(&r, &["ShowTracking", "showTracking", "show_tracking"])));
        let pass = ensure_hashed_password(&s(&r, &["Password", "password"])).map_err(|e| AppError(format!("import users hash: {}", e)))?;
        let pv = s(&r, &["PasswordView", "passwordView", "password_view"]);
        tx.execute(
            "INSERT OR REPLACE INTO users(username,password,role,depts,show_tracking,password_view) VALUES(?,?,?,?,?,?)",
            params![uname, pass, role, depts, show_tracking, pv],
        )
        .map_err(|e| err("import users", e))?;
        bump("users");
    }

    // Departments (name is unique)
    for r in payload_list(p, "departments") {
        let name = s(&r, &["Name", "name"]).trim().to_string();
        if name.is_empty() {
            continue;
        }
        // Deviation: Go used ON CONFLICT(name), which fails on the current schema (name is not
        // UNIQUE; id/code are required). Emulate it: update by name, else insert with generated id/code.
        let link = s(&r, &["FolderLink", "folderLink", "link"]);
        let n = tx
            .execute("UPDATE departments SET folder_link=? WHERE name=?", params![link, name])
            .map_err(|e| err("import departments", e))?;
        if n == 0 {
            let base = dept_code_base(&name, 0);
            let mut code = base.clone();
            let mut i = 2;
            while tx.query_row("SELECT COUNT(1) FROM departments WHERE lower(code)=lower(?)", params![code], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0 {
                code = format!("{}{}", base, i);
                i += 1;
            }
            tx.execute(
                "INSERT INTO departments(id,code,name,folder_link) VALUES(?,?,?,?)",
                params![new_id("DEP"), code, name, link],
            )
            .map_err(|e| err("import departments", e))?;
        }
        bump("departments");
    }

    // Settings
    for r in payload_list(p, "settings") {
        let key = s(&r, &["Key", "key"]).trim().to_string();
        if key.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, s(&r, &["Value", "value"])],
        )
        .map_err(|e| err("import settings", e))?;
        bump("settings");
    }

    // CycleOverrides
    for r in payload_list(p, "cycleOverrides") {
        let pid = s(&r, &["ProjectID", "projectId"]).trim().to_string();
        if pid.is_empty() {
            continue;
        }
        let off = to_int(&any_first(&r, &["Offset", "offset"])).clamp(-1200, 1200);
        tx.execute(
            "INSERT INTO cycle_overrides(project_id,offset_val,cycle_from,cycle_to,last_update,update_by) VALUES(?,?,?,?,?,?) ON CONFLICT(project_id) DO UPDATE SET offset_val=excluded.offset_val,cycle_from=excluded.cycle_from,cycle_to=excluded.cycle_to,last_update=excluded.last_update,update_by=excluded.update_by",
            params![
                pid,
                off,
                to_int(&any_first(&r, &["CycleFrom", "cycleFrom"])),
                to_int(&any_first(&r, &["CycleTo", "cycleTo", "CycleDisplay", "cycleDisplay"])),
                s(&r, &["LastUpdate", "lastUpdate"]),
                s(&r, &["UpdateBy", "updateBy"]),
            ],
        )
        .map_err(|e| err("import cycle_overrides", e))?;
        bump("cycleOverrides");
    }

    if let Some(vs) = payload_get(p, "vaultSecret") {
        let vs = to_string(vs).trim().to_string();
        if !vs.is_empty() {
            tx.execute(
                "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params!["VAULT_SECRET", vs],
            )
            .map_err(|e| err("import vault secret", e))?;
        }
    }

    for r in payload_list(p, "deptVault") {
        let mut id = s(&r, &["ID", "id"]).trim().to_string();
        if id.is_empty() {
            id = new_id("DV");
        }
        tx.execute(
            "INSERT OR REPLACE INTO dept_vault(id,department,category,title,content,url,username,password_enc,contact_name,contact_phone,contact_email,contact_line,tags,scope,project_id,main_project_name,is_public,created_by,created_at,updated_by,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id,
                s(&r, &["Department", "department"]),
                s(&r, &["Category", "category"]),
                s(&r, &["Title", "title"]),
                s(&r, &["Content", "content"]),
                s(&r, &["URL", "url"]),
                s(&r, &["Username", "username"]),
                s(&r, &["PasswordEnc", "passwordEnc"]),
                s(&r, &["ContactName", "contactName"]),
                s(&r, &["ContactPhone", "contactPhone"]),
                s(&r, &["ContactEmail", "contactEmail"]),
                s(&r, &["ContactLine", "contactLine"]),
                s(&r, &["Tags", "tags"]),
                normalize_dept_vault_scope(&s(&r, &["Scope", "scope"])),
                s(&r, &["ProjectID", "projectId", "project_id"]),
                s(&r, &["MainProjectName", "mainProjectName", "main_project_name"]),
                bool_to_int(to_bool(&any_first(&r, &["IsPublic", "isPublic"]))),
                s(&r, &["CreatedBy", "createdBy"]),
                s(&r, &["CreatedAt", "createdAt"]),
                s(&r, &["UpdatedBy", "updatedBy"]),
                s(&r, &["UpdatedAt", "updatedAt"]),
            ],
        )
        .map_err(|e| err("import dept_vault", e))?;
        bump("deptVault");
    }

    for w in payload_list(p, "maintWorkflows") {
        let wf_id = s(&w, &["WorkflowID", "workflowId"]).trim().to_string();
        if wf_id.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO maint_workflow(workflow_id,group_key,target_project_ids,visit_no,department,status,current_step,started_at,completed_at,started_by,maint_row_id,scheduled_date) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                wf_id,
                s(&w, &["GroupKey", "groupKey"]),
                s(&w, &["TargetProjectIds", "targetProjectIds"]),
                s(&w, &["VisitNo", "visitNo"]),
                s(&w, &["Department", "department"]),
                s(&w, &["Status", "status"]),
                to_int(&any_first(&w, &["CurrentStep", "currentStep"])),
                s(&w, &["StartedAt", "startedAt"]),
                s(&w, &["CompletedAt", "completedAt"]),
                s(&w, &["StartedBy", "startedBy"]),
                s(&w, &["MaintRowId", "maintRowId"]),
                s(&w, &["ScheduledDate", "scheduledDate"]),
            ],
        )
        .map_err(|e| err("import maint_workflow", e))?;
        bump("maintWorkflows");
        let raw_steps = w.get("Steps").or_else(|| w.get("steps"));
        let steps: Vec<JMap> = match raw_steps {
            Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_object().cloned()).collect(),
            _ => vec![],
        };
        for sr in steps {
            let step_no = to_int(&any_first(&sr, &["StepNo", "stepNo"]));
            if step_no < 1 {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO maint_workflow_steps(workflow_id,step_no,letter_no,step_date,note,updated_by,updated_at,files,step_date_start) VALUES(?,?,?,?,?,?,?,?,?)",
                params![
                    wf_id,
                    step_no,
                    s(&sr, &["LetterNo", "letterNo"]),
                    s(&sr, &["StepDate", "stepDate"]),
                    s(&sr, &["Note", "note"]),
                    s(&sr, &["UpdatedBy", "updatedBy"]),
                    s(&sr, &["UpdatedAt", "updatedAt"]),
                    json_string(&any_first(&sr, &["Files", "files"])),
                    s(&sr, &["StepDateStart", "stepDateStart"]),
                ],
            )
            .map_err(|e| err("import maint_workflow_steps", e))?;
            bump("maintWorkflowSteps");
        }
    }

    for r in payload_list(p, "licenseTypes") {
        let id = s(&r, &["ID", "id"]).trim().to_string();
        if id.is_empty() {
            continue;
        }
        let mut active = 1;
        let av = any_first(&r, &["Active", "active"]);
        if !to_string(&av).trim().is_empty() && !to_bool(&av) {
            active = 0;
        }
        tx.execute(
            "INSERT OR REPLACE INTO license_types(id,name,alert_days,is_other,sort_order,active) VALUES(?,?,?,?,?,?)",
            params![
                id,
                s(&r, &["Name", "name"]),
                to_int(&any_first(&r, &["AlertDays", "alertDays"])),
                bool_to_int(to_bool(&any_first(&r, &["IsOther", "isOther"]))),
                to_int(&any_first(&r, &["SortOrder", "sortOrder"])),
                active,
            ],
        )
        .map_err(|e| err("import license_types", e))?;
        bump("licenseTypes");
    }

    for r in payload_list(p, "projectLicenses") {
        let mut id = s(&r, &["ID", "id"]).trim().to_string();
        if id.is_empty() {
            id = new_id("PL");
        }
        let alert_override = to_int(&any_first(&r, &["AlertDaysOverride", "alertDaysOverride"]));
        let ao: Option<i64> = if alert_override == 0 { None } else { Some(alert_override) };
        tx.execute(
            "INSERT OR REPLACE INTO project_licenses(id,project_id,license_type_id,custom_type_name,license_no,start_date,duration_years,expiry_date,alert_days_override,notes,updated_by,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id,
                s(&r, &["ProjectID", "projectId"]),
                s(&r, &["LicenseTypeID", "licenseTypeId"]),
                s(&r, &["CustomTypeName", "customTypeName"]),
                s(&r, &["LicenseNo", "licenseNo"]),
                s(&r, &["StartDate", "startDate"]),
                to_f64(&any_first(&r, &["DurationYears", "durationYears"])),
                s(&r, &["ExpiryDate", "expiryDate"]),
                ao,
                s(&r, &["Notes", "notes"]),
                s(&r, &["UpdatedBy", "updatedBy"]),
                s(&r, &["UpdatedAt", "updatedAt"]),
            ],
        )
        .map_err(|e| err("import project_licenses", e))?;
        bump("projectLicenses");
    }

    // Logs: only when the table is empty (avoid duplicates on re-run)
    let logs = payload_list(p, "logs");
    if !logs.is_empty() {
        let existing: i64 = tx.query_row("SELECT COUNT(1) FROM logs", [], |r| r.get(0)).unwrap_or(0);
        if existing == 0 {
            for r in logs {
                tx.execute(
                    "INSERT INTO logs(timestamp,user_name,action,detail) VALUES(?,?,?,?)",
                    params![
                        s(&r, &["Timestamp", "timestamp"]),
                        s(&r, &["User", "user", "User_name"]),
                        s(&r, &["Action", "action"]),
                        s(&r, &["Detail", "detail"]),
                    ],
                )
                .map_err(|e| err("import logs", e))?;
                bump("logs");
            }
        }
    }

    tx.commit()?;
    let c = |k: &str| counts.get(k).copied().unwrap_or(0);
    log::info!(
        "ย้ายข้อมูลสำเร็จ: projects={} maintenance={} statuses={} users={} departments={} settings={} cycleOverrides={} deptVault={} maintWorkflows={} maintWorkflowSteps={} licenseTypes={} projectLicenses={} logs={}",
        c("projects"), c("maintenance"), c("statuses"), c("users"), c("departments"), c("settings"), c("cycleOverrides"),
        c("deptVault"), c("maintWorkflows"), c("maintWorkflowSteps"), c("licenseTypes"), c("projectLicenses"), c("logs")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_building() {
        assert_eq!(build_export_url("https://x/exec", "", ""), "https://x/exec?action=export");
        assert_eq!(
            build_export_url("https://x/exec?a=1&action=foo#frag", " bob ", "p w&"),
            "https://x/exec?a=1&action=export&username=bob&password=p+w%26"
        );
    }

    #[test]
    fn scope_and_trial() {
        assert_eq!(normalize_dept_vault_scope("Nationwide"), "mainProject");
        assert_eq!(normalize_dept_vault_scope("x"), "dept");
        assert_eq!(trial_period_int(&json!("yes")), 1);
        assert_eq!(trial_period_int(&json!(true)), 1);
        assert_eq!(trial_period_int(&json!("no")), 0);
    }

    fn open_copy(tag: &str) -> Option<(Connection, std::path::PathBuf)> {
        let src = std::path::Path::new("../../data.sqlite");
        if !src.exists() {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("importer-test-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("data.sqlite");
        std::fs::copy(src, &dst).unwrap();
        Some((Connection::open(&dst).unwrap(), dir))
    }

    #[test]
    fn export_then_import_roundtrip_on_copy() {
        let Some((c, dir)) = open_copy("rt") else { return };
        let mut payload = export_all_for_migration(&c, "tester").unwrap();
        assert_eq!(payload["status"], "success");
        // list_projects is a stub in this worktree; inject one project to exercise the import path.
        payload["projects"] = json!([{"ID":"TST-1","ProjectName":"Test","StartDate":"2024-01-31","Department":"D","TrialPeriod":"yes"}]);
        payload["departments"] = json!([{"Name":"แผนกทดสอบ","FolderLink":"http://x"},{"Name":"แผนกทดสอบ","FolderLink":"http://y"}]);
        payload["maintenance"] = json!([{"RowId":"","ProjectID":"TST-1","VisitNo":"1"},{"RowId":"","ProjectID":"TST-1","VisitNo":"2"}]);
        payload["deptVault"] = json!([{"Department":"D","Title":"t","Scope":"nationwide","IsPublic":true}]);
        payload["maintWorkflows"] = json!([{"WorkflowID":"WF1","CurrentStep":2,"Steps":[{"StepNo":1,"Files":""}]}]);
        payload["licenseTypes"] = json!([{"ID":"LT1","Name":"n","AlertDays":30,"Active":false}]);
        payload["projectLicenses"] = json!([{"ID":"PLX","ProjectID":"TST-1","DurationYears":2.5,"AlertDaysOverride":0}]);
        let users_before: i64 = c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).unwrap();
        import_payload(&c, &payload).unwrap();
        let users_after: i64 = c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).unwrap();
        assert_eq!(users_before, users_after);
        let n: i64 = c.query_row("SELECT COUNT(*) FROM projects WHERE id='TST-1' AND trial_period=1", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        let n: i64 = c.query_row("SELECT COUNT(*) FROM maintenance WHERE project_id='TST-1'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let (cnt, link): (i64, String) = c.query_row("SELECT COUNT(*),MAX(folder_link) FROM departments WHERE name='แผนกทดสอบ'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((cnt, link.as_str()), (1, "http://y"));
        let n: i64 = c.query_row("SELECT active FROM license_types WHERE id='LT1'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        drop(c);
        let _ = std::fs::remove_dir_all(dir);
    }
}
