//! Port of main.go 1666-2029 (getAllData & list*) and 2350-3197 (projects, bulk status,
//! maintenance visits, cycle overrides, phase bulk).
use crate::auth::{get_user_record, log_action, log_audit_record, require_mutating_user, require_valid_session};
use crate::error::{Res, R};
use crate::state::Ctx;
use crate::util::*;
use chrono::{Datelike, NaiveDate};
use rusqlite::types::ValueRef;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    Some(match method {
        "getAllData" => (|| {
            let opts = match args.first() {
                Some(Value::Object(m)) => m.clone(),
                _ => JMap::new(),
            };
            get_all_data(ctx, &opts)
        })(),
        "saveProject" => (|| {
            let data = arg_map(args, 0);
            let conn = ctx.db()?;
            save_project_bulk(ctx, &conn, split_by_meter(data))
        })(),
        "saveProjectBulk" => (|| {
            let projects: Vec<JMap> = match args.first() {
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|v| match v {
                        Value::Object(m) => m.clone(),
                        _ => JMap::new(),
                    })
                    .collect(),
                _ => vec![],
            };
            let conn = ctx.db()?;
            save_project_bulk(ctx, &conn, projects)
        })(),
        "updateFullProject" => (|| {
            let conn = ctx.db()?;
            update_full_project(ctx, &conn, &arg_str(args, 0), &arg_map(args, 1))
        })(),
        "applyImportUpdates" => (|| {
            let updates: Vec<JMap> = match args.first() {
                Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_object().cloned()).collect(),
                _ => vec![],
            };
            let conn = ctx.db()?;
            apply_import_updates(ctx, &conn, &updates, &arg_str(args, 1))
        })(),
        "deleteProject" => (|| {
            let conn = ctx.db()?;
            crate::delete_requests::delete_project(ctx, &conn, &arg_str(args, 0), &arg_str(args, 1))
        })(),
        "updateBulkStatus" => (|| {
            let updates: Vec<JMap> = match args.first() {
                Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_object().cloned()).collect(),
                _ => vec![],
            };
            let conn = ctx.db()?;
            update_bulk_status(ctx, &conn, &updates, &arg_str(args, 1))
        })(),
        "uploadFileToDrive" => Ok(upload_file_placeholder(&arg_str(args, 0), &arg_str(args, 1))),
        "updateMaintenanceVisit" => (|| {
            let conn = ctx.db()?;
            update_maintenance_visit(ctx, &conn, &arg_map(args, 0))
        })(),
        "bulkUpdateMaintenanceVisits" => (|| {
            let conn = ctx.db()?;
            bulk_update_maintenance_visits(ctx, &conn, &arg_map(args, 0))
        })(),
        "setCareGroup" => (|| {
            let conn = ctx.db()?;
            set_care_group(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1))
        })(),
        "setCareMode" => (|| {
            let conn = ctx.db()?;
            set_care_mode(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1))
        })(),
        "setCareOwner" => (|| {
            let conn = ctx.db()?;
            set_care_owner(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1))
        })(),
        "setMaintenanceSiteActual" => (|| {
            let conn = ctx.db()?;
            set_maintenance_site_actual(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1))
        })(),
        "deleteMaintenanceVisit" => (|| {
            let conn = ctx.db()?;
            delete_maintenance_visit(ctx, &conn, &arg_str(args, 0), &arg_str(args, 1), &arg_str(args, 2), &arg_str(args, 3))
        })(),
        "updateCycleOffset" => (|| {
            let conn = ctx.db()?;
            update_cycle_offset(ctx, &conn, &arg_str(args, 0), &arg_val(args, 1), &arg_str(args, 2), &arg_val(args, 3), &arg_val(args, 4))
        })(),
        "getCycleOverrideHistory" => (|| {
            let conn = ctx.db()?;
            get_cycle_override_history(ctx, &conn, &arg_str(args, 0), &arg_str(args, 1))
        })(),
        "updateProjectsPhaseBulk" => (|| {
            let conn = ctx.db()?;
            let strs = |i: usize| -> Vec<String> {
                match args.get(i) {
                    Some(Value::Array(a)) => a.iter().map(to_string).collect(),
                    _ => vec![],
                }
            };
            update_projects_phase_bulk(ctx, &conn, &arg_str(args, 0), &strs(1), &strs(2), &arg_str(args, 3))
        })(),
        _ => return None,
    })
}

// ------------------------------------------------------------------ helpers

/// Go: now.Format(time.RFC3339)
fn now_rfc3339() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// Read column as Go `Scan(&string)` would (numbers -> text, NULL -> "").
fn col_str(row: &Row, i: usize) -> rusqlite::Result<String> {
    Ok(match row.get_ref(i)? {
        ValueRef::Null => String::new(),
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).to_string(),
        ValueRef::Blob(b) => String::from_utf8_lossy(b).to_string(),
    })
}

fn col_int(row: &Row, i: usize) -> rusqlite::Result<i64> {
    Ok(match row.get_ref(i)? {
        ValueRef::Null => 0,
        ValueRef::Integer(n) => n,
        ValueRef::Real(f) => f as i64,
        ValueRef::Text(t) => String::from_utf8_lossy(t).trim().parse().unwrap_or(0),
        ValueRef::Blob(_) => 0,
    })
}

/// Go nil slice marshals to JSON null.
fn vec_or_null(v: Vec<Value>) -> Value {
    if v.is_empty() {
        Value::Null
    } else {
        Value::Array(v)
    }
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Go: statusPeriodRe `^(\d{4})-(\d{1,2})$`
fn match_status_period(s: &str) -> Option<(String, i64)> {
    let (y, m) = s.split_once('-')?;
    if y.len() == 4 && is_digits(y) && (1..=2).contains(&m.len()) && is_digits(m) {
        Some((y.to_string(), m.parse().ok()?))
    } else {
        None
    }
}

/// Go: yearMonthToInt
pub fn year_month_to_int(ym: &str) -> Option<i64> {
    let (y, m) = match_status_period(ym.trim())?;
    Some(y.parse::<i64>().ok()? * 100 + m)
}

/// Go: periodKeyToInt
pub fn period_key_to_int(period_key: &str) -> Option<i64> {
    let s = period_key.trim();
    let i = s.rfind('_')?;
    year_month_to_int(&s[i + 1..])
}

/// Go: trialPeriodInt
pub fn trial_period_int(v: &Value) -> i64 {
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

/// Go: applySettingsDefaults
pub fn apply_settings_defaults(out: &mut JMap) {
    let defs = [("phaseLabel", "เฟส"), ("sessionTimeoutMinutes", "480"), ("BannerText", ""), ("BannerActive", "false"), ("BannerColor", "gold")];
    for (k, v) in defs {
        out.entry(k.to_string()).or_insert_with(|| json!(v));
    }
}

/// Go: normalizeStatusPeriodKey (2024-01 -> 2024-1)
pub fn normalize_status_period_key(project_id: &str, period: &str) -> String {
    let id = project_id.trim();
    let mut p = period.trim().to_string();
    if id.is_empty() || p.is_empty() {
        return String::new();
    }
    if let Some((y, m)) = match_status_period(&p) {
        p = format!("{}-{}", y, m);
    }
    format!("{}_{}", id, p)
}

/// Go time.Parse with a layout made of three numeric fields separated by `sep`.
/// `order` = positions of (year, month, day); `fixed` = fixed two-digit month/day.
fn parse_numeric_date(s: &str, sep: char, order: [char; 3], fixed: bool) -> Option<NaiveDate> {
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() != 3 {
        return None;
    }
    let (mut y, mut m, mut d) = (0i32, 0u32, 0u32);
    for (part, kind) in parts.iter().zip(order) {
        if !is_digits(part) {
            return None;
        }
        match kind {
            'y' => {
                if part.len() != 4 {
                    return None;
                }
                y = part.parse().ok()?;
            }
            _ => {
                let ok = if fixed { part.len() == 2 } else { part.len() <= 2 };
                if !ok {
                    return None;
                }
                let n: u32 = part.parse().ok()?;
                if kind == 'm' {
                    m = n
                } else {
                    d = n
                }
            }
        }
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

fn fmt_date(d: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

/// Go: parseDateOnlyLicense
pub fn parse_date_only_license(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(d) = parse_numeric_date(s, '-', ['y', 'm', 'd'], true) {
        return Some(d);
    }
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(t.naive_local().date());
    }
    None
}

/// Go: parseProjectStartDate
pub fn parse_project_start_date(s: &str) -> Option<NaiveDate> {
    if let Some(d) = parse_date_only_license(s) {
        return Some(d);
    }
    let s = s.trim();
    parse_numeric_date(s, '/', ['d', 'm', 'y'], true)
        .or_else(|| parse_numeric_date(s, '/', ['d', 'm', 'y'], false))
        .or_else(|| parse_numeric_date(s, '/', ['y', 'm', 'd'], true))
        .or_else(|| parse_numeric_date(s, '-', ['d', 'm', 'y'], true))
        .or_else(|| parse_numeric_date(s, '-', ['d', 'm', 'y'], false))
}

/// Go: normalizeProjectStartDate / normalizeStartDateForStorage
pub fn normalize_project_start_date(s: &str) -> String {
    match parse_project_start_date(s) {
        Some(d) => fmt_date(d),
        None => s.trim().to_string(),
    }
}

/// Go: normalizeActualDateKey
pub fn normalize_actual_date_key(val: &str) -> String {
    let val = val.trim();
    if val.is_empty() {
        return String::new();
    }
    if val.contains('T') {
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(val) {
            let ict = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
            return t.with_timezone(&ict).format("%Y-%m-%d").to_string();
        }
    }
    // ^(\d{4})-(\d{2})-(\d{2})
    let b = val.as_bytes();
    if b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        return val[..10].to_string();
    }
    let nums: Vec<i64> = val
        .split(|c: char| c.is_whitespace() || c == '-' || c == '/')
        .filter_map(|p| {
            let p = p.trim();
            if p.is_empty() {
                None
            } else {
                p.parse::<i64>().ok()
            }
        })
        .collect();
    if nums.len() >= 3 {
        let (mut d, m, mut y) = (nums[0], nums[1], nums[2]);
        if d > 1000 {
            std::mem::swap(&mut d, &mut y);
        }
        if y > 2500 {
            y -= 543;
        } else if (50..=99).contains(&y) {
            y += 1957;
        }
        if (1..=12).contains(&m) && (1..=31).contains(&d) {
            return format!("{:04}-{:02}-{:02}", y, m, d);
        }
    }
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(val) {
        return t.naive_local().format("%Y-%m-%d").to_string();
    }
    if let Some(d) = parse_numeric_date(val, '-', ['y', 'm', 'd'], true) {
        return fmt_date(d);
    }
    val.to_string()
}

// ------------------------------------------------------------------ list*

pub fn list_projects(conn: &Connection) -> R<Value> {
    let mut st = conn.prepare("SELECT id,company,project_name,project_type,main_project_name,short_name,phase,department,COALESCE(department_id,''),start_date,kwp,COALESCE(actual_kwp,''),pea_region,duration_years,duration_cycles,maint_freq,lat,lng,meter_no,rule_type,rule_value,vendor_contract,vendor_files,owner_contract,owner_files,default_inspector,project_files,remarks,COALESCE(trial_period,0),COALESCE(care_group,''),COALESCE(account_no,''),COALESCE(address,'') FROM projects")?;
    let mut rows = st.query([])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let mut v: Vec<String> = Vec::with_capacity(28);
        for i in 0..28 {
            v.push(col_str(r, i)?);
        }
        let trial = col_int(r, 28)? == 1;
        out.push(json!({
            "ID": v[0], "Company": v[1], "ProjectName": v[2], "ProjectType": v[3], "MainProjectName": v[4],
            "ShortName": v[5], "Phase": v[6], "Department": v[7], "DepartmentID": v[8], "departmentId": v[8],
            "StartDate": v[9], "kWp": v[10], "kWpActual": v[11], "actualKwp": v[11], "PEARegion": v[12],
            "DurationYears": v[13], "DurationCycles": v[14], "MaintFreq": v[15], "Lat": v[16], "Lng": v[17],
            "MeterNo": v[18], "RuleType": v[19], "RuleValue": v[20], "VendorContract": v[21], "VendorFiles": v[22],
            "OwnerContract": v[23], "OwnerFiles": v[24], "DefaultInspector": v[25], "ProjectFiles": v[26],
            "Remarks": v[27], "TrialPeriod": trial, "trialPeriod": trial, "CareGroup": col_str(r, 29)?,
            "AccountNo": col_str(r, 30)?, "Address": col_str(r, 31)?,
        }));
    }
    Ok(vec_or_null(out))
}

pub fn list_maintenance(conn: &Connection) -> R<Value> {
    let mut st = conn.prepare("SELECT project_id,visit_no,scheduled_date,actual_date,remarks,row_id,files,cycle_matched,COALESCE(actual_date_start,''),COALESCE(recorder_name,''),COALESCE(site_actual_date,''),COALESCE(site_remarks,''),COALESCE(site_recorder,''),COALESCE(site_actual_date_start,'') FROM maintenance")?;
    let mut rows = st.query([])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        out.push(json!({
            "ProjectID": col_str(r, 0)?, "VisitNo": col_str(r, 1)?, "ScheduledDate": col_str(r, 2)?,
            "ActualDate": col_str(r, 3)?, "ActualDateStart": col_str(r, 8)?, "RecorderName": col_str(r, 9)?, "Remarks": col_str(r, 4)?,
            "RowId": col_str(r, 5)?, "Files": col_str(r, 6)?, "CycleMatched": col_str(r, 7)?,
            "SiteActualDate": col_str(r, 10)?, "SiteRemarks": col_str(r, 11)?, "SiteRecorder": col_str(r, 12)?, "SiteActualDateStart": col_str(r, 13)?,
        }));
    }
    Ok(vec_or_null(out))
}

pub fn list_logs(conn: &Connection, limit: i64) -> R<Value> {
    let mut st = conn.prepare("SELECT timestamp,user_name,action,detail FROM logs ORDER BY id DESC LIMIT ?")?;
    let mut rows = st.query(params![limit])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        out.push(json!({"Timestamp": col_str(r, 0)?, "User": col_str(r, 1)?, "Action": col_str(r, 2)?, "Detail": col_str(r, 3)?}));
    }
    Ok(vec_or_null(out))
}

fn read_statuses(conn: &Connection, sql: &str, args: Vec<i64>) -> R<Value> {
    let mut st = conn.prepare(sql)?;
    let mut rows = st.query(params_from_iter(args))?;
    let mut out = JMap::new();
    while let Some(r) = rows.next()? {
        out.insert(col_str(r, 0)?, json!({"status": col_str(r, 1)?, "inspector": col_str(r, 2)?, "execChecked": col_int(r, 3)? == 1}));
    }
    Ok(Value::Object(out))
}

pub fn list_statuses(conn: &Connection) -> R<Value> {
    read_statuses(conn, "SELECT period_key,status,inspector,exec_checked FROM statuses", vec![])
}

pub fn list_statuses_in_range(conn: &Connection, from: &str, to: &str) -> R<Value> {
    let from_ym = year_month_to_int(from);
    let to_ym = year_month_to_int(to);
    if from_ym.is_none() && to_ym.is_none() {
        return list_statuses(conn);
    }
    let mut wh = vec!["period_ym > 0"];
    let mut args = vec![];
    if let Some(f) = from_ym {
        wh.push("period_ym >= ?");
        args.push(f);
    }
    if let Some(t) = to_ym {
        wh.push("period_ym <= ?");
        args.push(t);
    }
    let q = format!("SELECT period_key,status,inspector,exec_checked FROM statuses WHERE {}", wh.join(" AND "));
    read_statuses(conn, &q, args)
}

/// Returns (offsets, meta)
pub fn list_cycle_override_data(conn: &Connection) -> R<(Value, Value)> {
    let mut st = conn.prepare("SELECT project_id,offset_val,COALESCE(cycle_from,0),COALESCE(cycle_to,0),COALESCE(last_update,''),COALESCE(update_by,'') FROM cycle_overrides WHERE offset_val != 0")?;
    let mut rows = st.query([])?;
    let mut offsets = JMap::new();
    let mut meta = JMap::new();
    while let Some(r) = rows.next()? {
        let p = col_str(r, 0)?;
        let item = json!({"offset": col_int(r, 1)?, "cycleFrom": col_int(r, 2)?, "cycleTo": col_int(r, 3)?, "lastUpdate": col_str(r, 4)?, "updateBy": col_str(r, 5)?});
        offsets.insert(p.clone(), item.clone());
        meta.insert(p, item);
    }
    Ok((Value::Object(offsets), Value::Object(meta)))
}

pub fn list_cycle_overrides(conn: &Connection) -> R<Value> {
    Ok(list_cycle_override_data(conn)?.0)
}

pub fn list_settings(conn: &Connection) -> R<JMap> {
    let mut st = conn.prepare("SELECT key,value FROM settings")?;
    let mut rows = st.query([])?;
    let mut out = JMap::new();
    while let Some(r) = rows.next()? {
        out.insert(col_str(r, 0)?, Value::String(col_str(r, 1)?));
    }
    Ok(out)
}

// ------------------------------------------------------------------ getAllData

pub fn get_all_data(ctx: &Ctx, opts: &JMap) -> Res {
    let conn = ctx.db()?;
    let conn = &*conn;
    let user_name = opts.get("userName").map(to_string).unwrap_or_default().trim().to_string();
    let is_guest = user_name.is_empty() || user_name.eq_ignore_ascii_case("Guest");

    let mut user = None;
    if !is_guest {
        user = get_user_record(conn, &user_name)?;
        match &user {
            None => return Ok(denied("กรุณาเข้าสู่ระบบ")),
            Some(u) if normalize_user_role(&u.role) == "guest" => return Ok(denied("กรุณาเข้าสู่ระบบ")),
            _ => {}
        }
        if let Some(d) = require_valid_session(ctx, conn, &user_name)? {
            return Ok(d);
        }
    }
    let skip_statuses = match opts.get("skipStatuses") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    };
    let status_from = opts.get("statusFrom").map(to_string).unwrap_or_default().trim().to_string();
    let status_to = opts.get("statusTo").map(to_string).unwrap_or_default().trim().to_string();
    let filter_statuses = !status_from.is_empty() || !status_to.is_empty();

    let projects = list_projects(conn)?;
    let maintenance = list_maintenance(conn)?;
    let mut logs = list_logs(conn, 100)?;
    if is_guest {
        logs = Value::Null;
    }
    let departments = null_if_empty(crate::departments::list_departments(conn)?);
    let statuses = if skip_statuses {
        json!({})
    } else if filter_statuses {
        list_statuses_in_range(conn, &status_from, &status_to)?
    } else {
        list_statuses(conn)?
    };
    let (cycle_overrides, cycle_override_meta) = list_cycle_override_data(conn)?;
    let mut settings = list_settings(conn)?;
    apply_settings_defaults(&mut settings);
    let mut companies: Vec<String> = vec![];
    if let Value::Array(ps) = &projects {
        let mut set = std::collections::BTreeSet::new();
        for p in ps {
            let c = p.get("Company").map(to_string).unwrap_or_default();
            if !c.is_empty() {
                set.insert(c);
            }
        }
        companies = set.into_iter().collect();
    }
    let maint_workflows = null_if_empty(crate::workflow::list_maint_workflows(conn)?);
    let license_types = null_if_empty(crate::license::list_license_types(conn)?);
    let project_licenses = null_if_empty(crate::license::list_project_licenses(conn)?);
    let project_license_history = null_if_empty(crate::license::list_project_license_history(conn)?);
    let project_incidents = null_if_empty(crate::incidents::list_project_incidents_recent(conn, crate::incidents::INCIDENT_LIST_RECENT_LIMIT)?);
    let mut audit_logs = null_if_empty(crate::users::list_audit_logs(conn, 100)?);
    if is_guest {
        audit_logs = Value::Null;
    }
    let mut out = JMap::new();
    out.insert("status".into(), json!("success"));
    out.insert("projects".into(), projects);
    out.insert("departments".into(), departments);
    out.insert("statuses".into(), statuses);
    out.insert("maintenance".into(), maintenance);
    out.insert("maintWorkflows".into(), maint_workflows);
    out.insert("companies".into(), json!(companies));
    out.insert("cycleOverrides".into(), cycle_overrides);
    out.insert("careOwners".into(), list_care_owners(conn)?);
    out.insert("careModes".into(), list_care_modes(conn)?);
    out.insert("cycleOverrideMeta".into(), cycle_override_meta);
    out.insert("settings".into(), Value::Object(settings));
    out.insert("licenseTypes".into(), license_types);
    out.insert("projectLicenses".into(), project_licenses);
    out.insert("projectLicenseHistory".into(), project_license_history);
    out.insert("projectIncidents".into(), project_incidents);
    out.insert("statusesPartial".into(), json!(filter_statuses));
    out.insert("publicReadOnly".into(), json!(is_guest));
    if !is_guest {
        out.insert("logs".into(), logs);
        out.insert("auditLogs".into(), audit_logs);
    }
    if let (false, Some(u)) = (is_guest, &user) {
        if normalize_user_role(&u.role) == "admin" {
            if let Ok(pending) = crate::delete_requests::list_pending_project_delete_requests(conn) {
                out.insert("projectDeleteRequests".into(), null_if_empty(pending));
            }
        }
    }
    Ok(Value::Object(out))
}

// ------------------------------------------------------------------ project save/update

pub fn clear_cycle_overrides_on_start_date_change(conn: &Connection, ids: &[String], new_start_date: &str) -> R<()> {
    let normalized_new = normalize_project_start_date(new_start_date);
    for id in ids {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let old: Option<String> = conn
            .query_row("SELECT COALESCE(start_date,'') FROM projects WHERE id=?", params![id], |r| col_str(r, 0))
            .optional()?;
        let Some(old) = old else { continue };
        let old_n = normalize_project_start_date(&old);
        if normalized_new.is_empty() {
            if old_n.is_empty() {
                continue;
            }
        } else if old_n == normalized_new {
            continue;
        }
        conn.execute("DELETE FROM cycle_overrides WHERE project_id=?", params![id])?;
    }
    Ok(())
}

fn first_str(m: &JMap, keys: &[&str]) -> String {
    to_string(&any_first(m, keys))
}

const UPSERT_PROJECT_SQL: &str = "INSERT INTO projects(id,company,project_name,project_type,main_project_name,short_name,phase,department,department_id,start_date,kwp,actual_kwp,pea_region,duration_years,duration_cycles,maint_freq,lat,lng,meter_no,rule_type,rule_value,vendor_contract,vendor_files,owner_contract,owner_files,default_inspector,project_files,remarks,trial_period)
	VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
	ON CONFLICT(id) DO UPDATE SET
		company=excluded.company, project_name=excluded.project_name, project_type=excluded.project_type,
		main_project_name=excluded.main_project_name, short_name=excluded.short_name, phase=excluded.phase,
		department=excluded.department, department_id=excluded.department_id, start_date=excluded.start_date, kwp=excluded.kwp,
		actual_kwp=excluded.actual_kwp,
		pea_region=excluded.pea_region, duration_years=excluded.duration_years, duration_cycles=excluded.duration_cycles,
		maint_freq=excluded.maint_freq, lat=excluded.lat, lng=excluded.lng, meter_no=excluded.meter_no,
		rule_type=excluded.rule_type, rule_value=excluded.rule_value, vendor_contract=excluded.vendor_contract,
		vendor_files=excluded.vendor_files, owner_contract=excluded.owner_contract, owner_files=excluded.owner_files,
		default_inspector=excluded.default_inspector, project_files=excluded.project_files, remarks=excluded.remarks,
		trial_period=excluded.trial_period";

pub fn save_project_bulk(ctx: &Ctx, conn: &Connection, mut projects: Vec<JMap>) -> Res {
    if projects.is_empty() {
        return Ok(denied("ไม่มีข้อมูลโครงการ"));
    }
    let user_name = first_str(&projects[0], &["userName"]);
    let user = match require_mutating_user(ctx, conn, &user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let tx = conn.unchecked_transaction()?;
    let mut relocate: Vec<(String, String)> = vec![];
    {
        let mut ins = tx.prepare(UPSERT_PROJECT_SQL)?;
        for p in projects.iter_mut() {
            let mut id = first_str(p, &["ID", "id"]).trim().to_string();
            if id.is_empty() {
                id = new_id("PRJ");
            }
            p.insert("ID".into(), json!(id));
            let (dept_id, dept_name) = crate::departments::resolve_project_dept_fields(&tx, p);
            let old_dept_id: String = tx
                .query_row("SELECT COALESCE(department_id,'') FROM projects WHERE id=?", params![id], |r| col_str(r, 0))
                .optional()?
                .unwrap_or_default();
            let dept_changed = !old_dept_id.is_empty() && !dept_id.is_empty() && old_dept_id.trim() != dept_id;
            for d in [old_dept_id.trim(), dept_id.trim()] {
                if !d.is_empty() && !crate::departments::user_can_edit_project_dept(Some(&user), d) {
                    return Ok(denied("ไม่มีสิทธิ์แก้ไขข้อมูลของแผนกนี้"));
                }
            }
            let new_start = normalize_project_start_date(&first_str(p, &["StartDate", "startDate"]));
            clear_cycle_overrides_on_start_date_change(&tx, &[id.clone()], &new_start)?;
            let s = |keys: &[&str]| first_str(p, keys);
            ins.execute(params![
                id,
                s(&["Company", "company"]),
                s(&["ProjectName", "projectName"]),
                s(&["ProjectType", "projectType"]),
                s(&["MainProjectName", "mainProjectName"]),
                s(&["ShortName", "shortName"]),
                s(&["Phase", "phase"]),
                dept_name,
                dept_id,
                new_start,
                s(&["kWp", "kwp"]),
                s(&["kWpActual", "kwpActual", "actualKwp", "actual_kwp"]),
                s(&["PEARegion", "peaRegion"]),
                s(&["DurationYears", "durationYear"]),
                s(&["DurationCycles", "durationCycle"]),
                s(&["MaintFreq", "maintFreq"]),
                s(&["Lat", "lat"]),
                s(&["Lng", "lng"]),
                s(&["MeterNo", "meterNo"]),
                s(&["RuleType", "ruleType"]),
                s(&["RuleValue", "ruleValue"]),
                s(&["VendorContract", "vendorContract"]),
                json_string(&any_first(p, &["VendorFiles", "vendorFiles"])),
                s(&["OwnerContract", "ownerContract"]),
                json_string(&any_first(p, &["OwnerFiles", "ownerFiles"])),
                s(&["DefaultInspector", "inspector"]),
                json_string(&any_first(p, &["ProjectFiles", "projectFiles"])),
                clamp_remarks(&s(&["Remarks", "remarks"])),
                trial_period_int(&any_first(p, &["TrialPeriod", "trialPeriod"])),
            ])?;
            // กลุ่มดูแลจากไฟล์นำเข้า (ว่าง = คงค่าเดิม)
            let care: String = s(&["CareGroup", "careGroup"]).trim().chars().take(80).collect();
            if !care.is_empty() {
                tx.execute("UPDATE projects SET care_group=? WHERE id=?", params![care, id])?;
            }
            // เลขบัญชีผู้ใช้ไฟ / ที่อยู่ (ว่าง = คงค่าเดิม)
            for (col, keys) in [("account_no", ["AccountNo", "accountNo"]), ("address", ["Address", "address"])] {
                let v: String = s(&keys).trim().chars().take(500).collect();
                if !v.is_empty() {
                    tx.execute(&format!("UPDATE projects SET {col}=? WHERE id=?"), params![v, id])?;
                }
            }
            if dept_changed {
                relocate.push((id, dept_id));
            }
        }
    }
    tx.commit()?;
    let user_name = first_str(&projects[0], &["userName"]);
    for (id, dept) in relocate {
        if let Err(e) = crate::files::on_project_department_changed(conn, id.trim(), &dept, &user_name) {
            log::warn!("relocate project dept {}: {}", id, e);
        }
    }
    log_action(conn, "เพิ่มโครงการ (Bulk)", &format!("เพิ่ม {} โครงการย่อย", projects.len()), &user_name);
    Ok(ok_status())
}

const UPDATE_ALLOWED: &[(&str, &str)] = &[
    ("Company", "company"),
    ("ProjectName", "project_name"),
    ("ProjectType", "project_type"),
    ("MainProjectName", "main_project_name"),
    ("ShortName", "short_name"),
    ("AccountNo", "account_no"),
    ("Address", "address"),
    ("Phase", "phase"),
    ("Department", "department"),
    ("StartDate", "start_date"),
    ("kWp", "kwp"),
    ("kWpActual", "actual_kwp"),
    ("PEARegion", "pea_region"),
    ("DurationYears", "duration_years"),
    ("DurationCycles", "duration_cycles"),
    ("MaintFreq", "maint_freq"),
    ("Lat", "lat"),
    ("Lng", "lng"),
    ("MeterNo", "meter_no"),
    ("RuleType", "rule_type"),
    ("RuleValue", "rule_value"),
    ("VendorContract", "vendor_contract"),
    ("VendorFiles", "vendor_files"),
    ("OwnerContract", "owner_contract"),
    ("OwnerFiles", "owner_files"),
    ("DefaultInspector", "default_inspector"),
    ("ProjectFiles", "project_files"),
    ("Remarks", "remarks"),
    ("TrialPeriod", "trial_period"),
];

pub fn update_full_project(ctx: &Ctx, conn: &Connection, sub_ids: &str, data: &JMap) -> Res {
    let ids = split_csv(sub_ids);
    if ids.is_empty() {
        return Ok(denied("ไม่ได้ระบุรหัสที่จะอัปเดต"));
    }
    if let Err(d) = require_mutating_user(ctx, conn, &first_str(data, &["userName"]))? {
        return Ok(d);
    }
    let mut pairs: Vec<String> = vec![];
    let mut args: Vec<rusqlite::types::Value> = vec![];
    let mut start_date_updating = false;
    let mut normalized_start = String::new();
    for (k, col) in UPDATE_ALLOWED {
        let mut v = data.get(*k);
        if v.is_none() {
            let mut lk = k.to_string();
            lk[..1].make_ascii_lowercase();
            v = data.get(&lk);
        }
        let Some(v) = v else { continue };
        pairs.push(format!("{}=?", col));
        use rusqlite::types::Value as SV;
        if col.ends_with("_files") || *col == "project_files" {
            args.push(SV::Text(json_string(v)));
        } else if *col == "remarks" {
            args.push(SV::Text(clamp_remarks(&to_string(v))));
        } else if *col == "trial_period" {
            args.push(SV::Integer(trial_period_int(v)));
        } else if *col == "start_date" {
            normalized_start = normalize_project_start_date(&to_string(v));
            args.push(SV::Text(normalized_start.clone()));
            start_date_updating = true;
        } else {
            args.push(SV::Text(to_string(v)));
        }
    }
    if pairs.is_empty() {
        return Ok(ok_status());
    }
    let dept_key = |k: &str| data.get(k).map(|v| to_string(v));
    let new_dept_id = if let Some(v) = dept_key("DepartmentID") {
        v.trim().to_string()
    } else if let Some(v) = dept_key("departmentId") {
        v.trim().to_string()
    } else if let Some(v) = dept_key("Department") {
        crate::departments::resolve_department_id(conn, &v)
    } else if let Some(v) = dept_key("department") {
        crate::departments::resolve_department_id(conn, &v)
    } else {
        String::new()
    };
    let new_dept_name = crate::departments::department_name_by_id(conn, &new_dept_id);
    if !new_dept_name.is_empty() {
        pairs.push("department=?".into());
        args.push(rusqlite::types::Value::Text(new_dept_name));
        pairs.push("department_id=?".into());
        args.push(rusqlite::types::Value::Text(new_dept_id.clone()));
    }
    let mut relocate_ids = vec![];
    if !new_dept_id.is_empty() {
        for id in &ids {
            let old: Option<String> = conn
                .query_row("SELECT COALESCE(department_id,'') FROM projects WHERE id=?", params![id], |r| col_str(r, 0))
                .optional()
                .unwrap_or(None);
            if let Some(old) = old {
                if old.trim() != new_dept_id {
                    relocate_ids.push(id.clone());
                }
            }
        }
    }
    let tx = conn.unchecked_transaction()?;
    if start_date_updating {
        clear_cycle_overrides_on_start_date_change(&tx, &ids, &normalized_start)?;
    }
    let ph = vec!["?"; ids.len()].join(",");
    let q = format!("UPDATE projects SET {} WHERE id IN ({})", pairs.join(","), ph);
    for id in &ids {
        args.push(rusqlite::types::Value::Text(id.clone()));
    }
    tx.execute(&q, params_from_iter(args))?;
    let kept = match data.get("MeterDetails") {
        Some(Value::Array(m)) => apply_meters(&tx, &ids, m)?,
        _ => vec![],
    };
    tx.commit()?;
    let user_name = first_str(data, &["userName"]);
    for id in relocate_ids {
        if let Err(e) = crate::files::on_project_department_changed(conn, &id, &new_dept_id, &user_name) {
            log::warn!("relocate project dept {}: {}", id, e);
        }
    }
    log_action(conn, "แก้ไขโครงการ", "แก้ไขข้อมูลโครงการแบบกลุ่ม", &user_name);
    log_audit_record(conn, &user_name, "PROJECT", &ids.join(","), "UPDATE", "updateFullProject");
    Ok(json!({"status": "success", "keptMeters": kept}))
}

/// ฟอร์มเพิ่มรายแห่งส่งมิเตอร์มาเป็นรายการ แต่ฐานข้อมูลเก็บหนึ่งแถวต่อมิเตอร์
fn split_by_meter(data: JMap) -> Vec<JMap> {
    let meters = match data.get("MeterDetails") {
        Some(Value::Array(m)) if !m.is_empty() && !data.contains_key("MeterNo") => m.clone(),
        _ => return vec![data],
    };
    meters
        .iter()
        .filter_map(|m| m.as_object())
        .map(|m| {
            let mut d = data.clone();
            for (to, from) in [("MeterNo", "meterNo"), ("RuleType", "ruleType"), ("RuleValue", "ruleValue")] {
                d.insert(to.into(), m.get(from).cloned().unwrap_or(Value::Null));
            }
            d
        })
        .collect()
}

/// ปรับมิเตอร์ของโครงการ (หนึ่งแถวต่อมิเตอร์): เลขเดิมคงแถวเดิม เลขใหม่ใช้แถวที่เหลือหรือเพิ่มแถว
/// แถวเดิมที่ไม่อยู่ในรายการจะไม่ถูกลบ เพราะมีประวัติผูกอยู่ — คืนเลขมิเตอร์เหล่านั้น
fn apply_meters(conn: &Connection, ids: &[String], meters: &[Value]) -> R<Vec<String>> {
    let wanted: Vec<(String, String, String)> = meters
        .iter()
        .filter_map(|m| m.as_object())
        .map(|m| (first_str(m, &["meterNo"]).trim().to_string(), first_str(m, &["ruleType"]), first_str(m, &["ruleValue"])))
        .collect();
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    let mut free: Vec<(String, String)> = vec![];
    for id in ids {
        let no: Option<String> = conn.query_row("SELECT COALESCE(meter_no,'') FROM projects WHERE id=?", params![id], |r| col_str(r, 0)).optional()?;
        if let Some(no) = no {
            free.push((id.clone(), no.trim().to_string()));
        }
    }
    let Some(template) = free.first().map(|f| f.0.clone()) else { return Ok(vec![]) };
    let mut put: Vec<(String, &(String, String, String))> = vec![];
    let mut rest = vec![];
    for w in &wanted {
        match free.iter().position(|f| f.1.eq_ignore_ascii_case(&w.0)) {
            Some(i) => put.push((free.remove(i).0, w)),
            None => rest.push(w),
        }
    }
    for w in rest {
        let id = if free.is_empty() { clone_project_row(conn, &template)? } else { free.remove(0).0 };
        put.push((id, w));
    }
    for (id, w) in put {
        conn.execute("UPDATE projects SET meter_no=?, rule_type=?, rule_value=? WHERE id=?", params![w.0, w.1, w.2, id])?;
    }
    Ok(free.into_iter().map(|f| f.1).filter(|m| !m.is_empty()).collect())
}

/// เพิ่มแถวโดยคัดลอกข้อมูลโครงการ (ไม่รวมไฟล์แนบ)
fn clone_project_row(conn: &Connection, id: &str) -> R<String> {
    let mut st = conn.prepare("SELECT name FROM pragma_table_info('projects')")?;
    let cols: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let vals: Vec<String> = cols
        .iter()
        .map(|c| match c.as_str() {
            "id" => "?1".to_string(),
            c if c.ends_with("_files") => "'[]'".to_string(),
            c => c.to_string(),
        })
        .collect();
    let new = new_id("PRJ");
    conn.execute(&format!("INSERT INTO projects({}) SELECT {} FROM projects WHERE id=?2", cols.join(","), vals.join(",")), params![new, id])?;
    Ok(new)
}

/// อัปเดตโครงการเดิมจากไฟล์ Excel เฉพาะช่องที่ผู้ใช้เลือก — ทั้งไฟล์สำเร็จหรือไม่เปลี่ยนเลย
/// updates: [{ids:[..], fields:{..คีย์ใน UPDATE_ALLOWED, DepartmentID, CareGroup}, meters:[..]}]
pub fn apply_import_updates(ctx: &Ctx, conn: &Connection, updates: &[JMap], user_name: &str) -> Res {
    use rusqlite::types::Value as SV;
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    if updates.is_empty() {
        return Ok(denied("ไม่ได้เลือกโครงการที่จะอัปเดต"));
    }
    let tx = conn.unchecked_transaction()?;
    let mut relocate: Vec<(String, String)> = vec![];
    let mut audit: Vec<(String, String)> = vec![];
    for u in updates {
        let ids: Vec<String> = match u.get("ids") {
            Some(Value::Array(a)) => a.iter().map(|v| to_string(v).trim().to_string()).filter(|v| !v.is_empty()).collect(),
            _ => vec![],
        };
        for id in &ids {
            if get_project_by_id(&tx, id)?.is_none() {
                return Ok(denied("มีโครงการในไฟล์ที่ถูกลบไปแล้ว กรุณารีเฟรชหน้าแล้วนำเข้าใหม่"));
            }
        }
        if ids.is_empty() {
            return Ok(denied("ไม่ได้ระบุโครงการที่จะอัปเดต"));
        }
        if let Some(d) = deny_if_not_dept_editor(&tx, &user, &ids)? {
            return Ok(d);
        }
        let empty = JMap::new();
        let fields = u.get("fields").and_then(|v| v.as_object()).unwrap_or(&empty);
        let mut sets: Vec<(&str, SV)> = vec![];
        for (k, col) in UPDATE_ALLOWED {
            let Some(v) = fields.get(*k) else { continue };
            if *col == "department" || col.ends_with("_files") {
                continue;
            }
            sets.push((
                col,
                match *col {
                    "start_date" => {
                        let d = normalize_project_start_date(&to_string(v));
                        clear_cycle_overrides_on_start_date_change(&tx, &ids, &d)?;
                        SV::Text(d)
                    }
                    "remarks" => SV::Text(clamp_remarks(&to_string(v))),
                    "trial_period" => SV::Integer(trial_period_int(v)),
                    _ => SV::Text(to_string(v).trim().chars().take(500).collect()),
                },
            ));
        }
        if let Some(v) = fields.get("CareGroup") {
            sets.push(("care_group", SV::Text(to_string(v).trim().chars().take(80).collect())));
        }
        if let Some(v) = fields.get("DepartmentID") {
            let dept = crate::departments::resolve_department_id(&tx, &to_string(v));
            let name = crate::departments::department_name_by_id(&tx, &dept);
            if name.is_empty() {
                return Ok(denied("ไม่พบแผนกในระบบ"));
            }
            if !crate::departments::user_can_edit_project_dept(Some(&user), &dept) {
                return Ok(denied("ไม่มีสิทธิ์ย้ายโครงการไปแผนกนี้"));
            }
            relocate.extend(ids.iter().map(|id| (id.clone(), dept.clone())));
            sets.push(("department", SV::Text(name)));
            sets.push(("department_id", SV::Text(dept)));
        }
        let mut changed: Vec<&str> = sets.iter().map(|s| s.0).collect();
        if !sets.is_empty() {
            let q = format!(
                "UPDATE projects SET {} WHERE id IN ({})",
                sets.iter().map(|s| format!("{}=?", s.0)).collect::<Vec<_>>().join(","),
                vec!["?"; ids.len()].join(",")
            );
            let args: Vec<SV> = sets.iter().map(|s| s.1.clone()).chain(ids.iter().map(|i| SV::Text(i.clone()))).collect();
            tx.execute(&q, params_from_iter(args))?;
        }
        if let Some(Value::Array(m)) = u.get("meters") {
            apply_meters(&tx, &ids, m)?;
            changed.push("meters");
        }
        audit.push((ids.join(","), format!("excelImport: {}", changed.join(","))));
    }
    tx.commit()?;
    for (id, dept) in relocate {
        if let Err(e) = crate::files::on_project_department_changed(conn, &id, &dept, user_name) {
            log::warn!("relocate project dept {}: {}", id, e);
        }
    }
    log_action(conn, "แก้ไขโครงการ", &format!("อัปเดต {} โครงการจากไฟล์ Excel", updates.len()), user_name);
    for (ids, detail) in audit {
        log_audit_record(conn, user_name, "PROJECT", &ids, "UPDATE", &detail);
    }
    Ok(json!({"status": "success", "count": updates.len()}))
}

pub fn update_bulk_status(ctx: &Ctx, conn: &Connection, updates: &[JMap], user_name: &str) -> Res {
    if updates.is_empty() {
        return Ok(denied("ไม่มีข้อมูลที่จะอัปเดต"));
    }
    if let Err(d) = require_mutating_user(ctx, conn, user_name)? {
        return Ok(d);
    }
    let tx = conn.unchecked_transaction()?;
    let mut patches = JMap::new();
    let now = now_rfc3339();
    {
        let mut upsert = tx.prepare("INSERT INTO statuses(period_key,status,inspector,exec_checked,last_updated,period_ym) VALUES(?,?,?,?,?,?) ON CONFLICT(period_key) DO UPDATE SET status=excluded.status, inspector=excluded.inspector, exec_checked=excluded.exec_checked, last_updated=excluded.last_updated, period_ym=excluded.period_ym")?;
        for u in updates {
            let g = |k: &str| u.get(k).map(to_string).unwrap_or_default();
            let id = g("id").trim().to_string();
            let period = g("period").trim().to_string();
            if id.is_empty() || period.is_empty() {
                continue;
            }
            let key = normalize_status_period_key(&id, &period);
            let mut status = g("status");
            if status.is_empty() {
                status = "รอนำส่ง".into();
            }
            let insp = g("inspector");
            let exec_checked = u.get("execChecked").map(to_bool).unwrap_or(false);
            let period_ym = period_key_to_int(&key).unwrap_or(0);
            upsert.execute(params![key, status, insp, bool_to_int(exec_checked), now, period_ym])?;
            patches.insert(key, json!({"status": status, "inspector": insp, "execChecked": exec_checked}));
        }
    }
    tx.commit()?;
    log_action(conn, "UPDATE STATUS", &format!("อัปเดตสถานะการตรวจ {} รายการ", updates.len()), user_name);
    crate::notifications::trigger_notification_eval(ctx, "tracking");
    Ok(json!({"status": "success", "statusPatches": Value::Object(patches)}))
}

pub fn upload_file_placeholder(base64_data: &str, file_name: &str) -> Value {
    if base64_data.trim().is_empty() {
        return denied("ไม่มีข้อมูลไฟล์");
    }
    let mut file_name = file_name;
    if file_name.trim().is_empty() {
        file_name = "upload.bin";
    }
    let safe = sanitize_file_name(file_name);
    // ^data:[^;]+;base64,(.*)$   ('.' does not match newline)
    let mut raw = base64_data;
    if let Some(rest) = base64_data.strip_prefix("data:") {
        if let Some(i) = rest.find(';') {
            if i > 0 {
                if let Some(payload) = rest[i..].strip_prefix(";base64,") {
                    if !payload.contains('\n') {
                        raw = payload;
                    }
                }
            }
        }
    }
    if raw.len() > 28 * 1024 * 1024 {
        return denied("ไฟล์ใหญ่เกินกำหนด (จำกัด ~20MB)");
    }
    json!({"status": "success", "url": format!("local://{}", safe)})
}

// ------------------------------------------------------------------ maintenance

pub fn has_duplicate_maint_actual_date(conn: &Connection, project_ids: &[String], actual_date: &str, exclude_row_id: &str) -> R<bool> {
    let date_key = normalize_actual_date_key(actual_date);
    if date_key.is_empty() {
        return Ok(false);
    }
    let exclude = exclude_row_id.trim();
    let ids: Vec<&str> = project_ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if ids.is_empty() {
        return Ok(false);
    }
    let q = format!("SELECT row_id, actual_date FROM maintenance WHERE project_id IN ({})", vec!["?"; ids.len()].join(","));
    let mut st = conn.prepare(&q)?;
    let mut rows = st.query(params_from_iter(ids))?;
    while let Some(r) = rows.next()? {
        let rid = col_str(r, 0)?;
        let ad = col_str(r, 1)?;
        if !exclude.is_empty() && rid.trim() == exclude {
            continue;
        }
        if normalize_actual_date_key(&ad) == date_key {
            return Ok(true);
        }
    }
    Ok(false)
}

fn target_ids(data: &JMap) -> Vec<String> {
    let mut t = data.get("targetProjectIds").map(to_string_slice).unwrap_or_default();
    if t.is_empty() {
        let pid = data.get("projectId").map(to_string).unwrap_or_default().trim().to_string();
        if !pid.is_empty() {
            t = vec![pid];
        }
    }
    t
}

/// Editors may only touch maintenance records of projects in their own departments (admins: all).
/// Unknown project ids are skipped here; the callers report "not found" themselves.
fn deny_if_not_dept_editor(conn: &Connection, user: &crate::state::UserRecord, project_ids: &[String]) -> R<Option<Value>> {
    for pid in project_ids {
        if let Some(p) = get_project_by_id(conn, pid)? {
            let dept = crate::departments::project_dept_id(&p);
            if !crate::departments::user_can_edit_project_dept(Some(user), &dept) {
                return Ok(Some(denied("ไม่มีสิทธิ์แก้ไขข้อมูลของแผนกนี้")));
            }
        }
    }
    Ok(None)
}

/// บันทึกวันบำรุงรักษาหลายสาขาพร้อมกัน (Nationwide) — แต่ละสาขาผ่านกฎเดียวกับ update_maintenance_visit
/// (สิทธิ์ตามแผนก, ตรวจวันซ้ำ) บันทึกได้บางส่วน: สาขาที่ไม่ผ่านจะถูกรายงานใน `failed`
pub fn bulk_update_maintenance_visits(ctx: &Ctx, conn: &Connection, data: &JMap) -> Res {
    let items: Vec<Value> = match data.get("items") {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![],
    };
    if items.is_empty() {
        return Ok(denied("ไม่มีรายการที่เลือก"));
    }
    if items.len() > 1000 {
        return Ok(denied("เลือกได้ครั้งละไม่เกิน 1000 สาขา"));
    }
    let top = |k: &str| data.get(k).map(to_string).unwrap_or_default();
    let mut saved = 0usize;
    let mut failed: Vec<Value> = vec![];
    for it in items {
        let Some(o) = it.as_object() else { continue };
        let og = |k: &str| o.get(k).map(to_string).unwrap_or_default();
        let pid = og("projectId").trim().to_string();
        let actual = og("actualDate").trim().to_string();
        if pid.is_empty() {
            continue;
        }
        let mut m = JMap::new();
        m.insert("projectId".into(), json!(pid));
        m.insert("targetProjectIds".into(), json!([pid]));
        m.insert("visitNo".into(), json!(og("visitNo")));
        m.insert("scheduledDate".into(), json!(if og("scheduledDate").trim().is_empty() { actual.clone() } else { og("scheduledDate") }));
        m.insert("actualDate".into(), json!(actual));
        m.insert("actualDateStart".into(), json!(og("actualDateStart")));
        m.insert("remarks".into(), json!(if og("remarks").is_empty() { top("remarks") } else { og("remarks") }));
        m.insert("recorderName".into(), json!(top("recorderName")));
        m.insert("cycleMatched".into(), json!(""));
        m.insert("files".into(), json!([]));
        m.insert("userName".into(), json!(top("userName")));
        match update_maintenance_visit(ctx, conn, &m) {
            Ok(v) if to_string(&v["status"]) == "error" => {
                failed.push(json!({"projectId": pid, "message": to_string(&v["message"])}));
            }
            Ok(_) => saved += 1,
            Err(e) => failed.push(json!({"projectId": pid, "message": format!("{}", e)})),
        }
    }
    Ok(json!({"status": "success", "saved": saved, "failed": failed}))
}

pub fn update_maintenance_visit(ctx: &Ctx, conn: &Connection, data: &JMap) -> Res {
    let g = |k: &str| data.get(k).map(to_string).unwrap_or_default();
    let user_name = g("userName");
    let user = match require_mutating_user(ctx, conn, &user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    {
        let mut ids = target_ids(data);
        let pid = g("projectId").trim().to_string();
        if !pid.is_empty() && !ids.contains(&pid) {
            ids.push(pid);
        }
        let rid = g("rowId").trim().to_string();
        if !rid.is_empty() {
            let owner: Option<String> = conn.query_row("SELECT project_id FROM maintenance WHERE row_id=?", params![rid], |r| col_str(r, 0)).optional()?;
            if let Some(o) = owner {
                let o = o.trim().to_string();
                if !o.is_empty() && !ids.contains(&o) {
                    ids.push(o);
                }
            }
        }
        if let Some(d) = deny_if_not_dept_editor(conn, &user, &ids)? {
            return Ok(d);
        }
    }
    let dup_msg = "วันเข้าปฏิบัติงานนี้มีการบันทึกไว้แล้ว ไม่สามารถบันทึกซ้ำได้";
    let actual_date = g("actualDate");
    if actual_date.trim().is_empty() {
        return Ok(denied("กรุณาระบุวันที่เข้าปฏิบัติงานจริง"));
    }
    let actual_date_start = g("actualDateStart").trim().to_string();
    let recorder_name: String = g("recorderName").trim().chars().take(120).collect();
    let start_key = normalize_actual_date_key(&actual_date_start);
    let end_key = normalize_actual_date_key(&actual_date);
    if !start_key.is_empty() && !end_key.is_empty() && start_key > end_key {
        return Ok(denied("วันสิ้นสุดต้องไม่ก่อนวันเริ่มต้น"));
    }
    let files = json_string(&data.get("files").cloned().unwrap_or(Value::Null));
    let mut row_id = g("rowId").trim().to_string();
    if row_id.is_empty() {
        let early = target_ids(data);
        if early.len() == 1 {
            let mut fb_pid = g("projectId").trim().to_string();
            if fb_pid.is_empty() {
                fb_pid = early[0].clone();
            }
            let fb_vno = g("visitNo").trim().to_string();
            if !fb_pid.is_empty() && !fb_vno.is_empty() {
                let r: Option<String> = conn
                    .query_row("SELECT row_id FROM maintenance WHERE project_id=? AND visit_no=? LIMIT 1", params![fb_pid, fb_vno], |r| col_str(r, 0))
                    .optional()?;
                row_id = r.unwrap_or_default().trim().to_string();
            }
        }
    }
    const INS: &str = "INSERT INTO maintenance(row_id,project_id,visit_no,scheduled_date,actual_date,remarks,files,cycle_matched,actual_date_start,recorder_name) VALUES(?,?,?,?,?,?,?,?,?,?)";

    // Insert-new path shared by "no rowId" and "rowId not found".
    let insert_new = |base_row_id: Option<&str>| -> Res {
        let targets = target_ids(data);
        if targets.is_empty() {
            return Ok(denied("ไม่พบ ProjectID สำหรับบันทึกประวัติ"));
        }
        for pid in &targets {
            if has_duplicate_maint_actual_date(conn, std::slice::from_ref(pid), &actual_date, "")? {
                return Ok(denied(dup_msg));
            }
        }
        let tx = conn.unchecked_transaction()?;
        for (i, pid) in targets.iter().enumerate() {
            let base = base_row_id.map(|s| s.to_string()).unwrap_or_else(|| new_id("M"));
            let rid = if i > 0 { format!("{}-{}", base, i) } else { base };
            tx.execute(INS, params![rid, pid, g("visitNo"), g("scheduledDate"), actual_date, g("remarks"), files, g("cycleMatched"), actual_date_start, recorder_name])?;
        }
        tx.commit()?;
        log_action(conn, "บันทึกบำรุงรักษา", &format!("เพิ่มรอบ {} จำนวน {} รายการ", g("visitNo"), targets.len()), &user_name);
        Ok(Value::Null)
    };
    // Note: Go generates a fresh newID("M") per target in the no-rowId path; keep that.
    if row_id.is_empty() {
        let targets = target_ids(data);
        if targets.is_empty() {
            return Ok(denied("ไม่พบ ProjectID สำหรับบันทึกประวัติ"));
        }
        for pid in &targets {
            if has_duplicate_maint_actual_date(conn, std::slice::from_ref(pid), &actual_date, "")? {
                return Ok(denied(dup_msg));
            }
        }
        let tx = conn.unchecked_transaction()?;
        for (i, pid) in targets.iter().enumerate() {
            let mut rid = new_id("M");
            if i > 0 {
                rid = format!("{}-{}", rid, i);
            }
            tx.execute(INS, params![rid, pid, g("visitNo"), g("scheduledDate"), actual_date, g("remarks"), files, g("cycleMatched"), actual_date_start, recorder_name])?;
        }
        tx.commit()?;
        log_action(conn, "บันทึกบำรุงรักษา", &format!("เพิ่มรอบ {} จำนวน {} รายการ", g("visitNo"), targets.len()), &user_name);
        log_audit_record(conn, &user_name, "MAINTENANCE", &g("projectId"), "CREATE", &format!("visitNo={}", g("visitNo")));
        crate::notifications::trigger_notification_eval(ctx, "maintenance");
        return Ok(ok_status());
    }
    let edit_pid: Option<String> = conn
        .query_row("SELECT project_id FROM maintenance WHERE row_id=?", params![row_id], |r| col_str(r, 0))
        .optional()?;
    let Some(edit_pid) = edit_pid else {
        let r = insert_new(Some(&row_id))?;
        if !r.is_null() {
            return Ok(r);
        }
        log_audit_record(conn, &user_name, "MAINTENANCE", &row_id, "CREATE", &format!("visitNo={}", g("visitNo")));
        return Ok(json!({"status": "success", "rowId": row_id}));
    };
    if has_duplicate_maint_actual_date(conn, &[edit_pid], &actual_date, &row_id)? {
        return Ok(denied(dup_msg));
    }
    let n = conn.execute(
        "UPDATE maintenance SET visit_no=?,scheduled_date=?,actual_date=?,remarks=?,files=?,cycle_matched=?,actual_date_start=?,recorder_name=? WHERE row_id=?",
        params![g("visitNo"), g("scheduledDate"), actual_date, g("remarks"), files, g("cycleMatched"), actual_date_start, recorder_name, row_id],
    )?;
    if n == 0 {
        return Ok(denied("ไม่พบเรคอร์ดที่จะอัปเดต"));
    }
    log_action(conn, "แก้ไขบำรุงรักษา", &format!("อัปเดตรอบ {}", g("visitNo")), &user_name);
    log_audit_record(conn, &user_name, "MAINTENANCE", &row_id, "UPDATE", &format!("visitNo={}", g("visitNo")));
    crate::notifications::trigger_notification_eval(ctx, "maintenance");
    Ok(ok_status())
}

/// ผู้ดูแลต่อกลุ่ม: { เฟส: { กลุ่ม: ชื่อ } }
pub fn list_care_owners(conn: &Connection) -> R<Value> {
    let mut st = conn.prepare("SELECT phase,care_group,owner FROM care_owners")?;
    let mut rows = st.query([])?;
    let mut out = JMap::new();
    while let Some(r) = rows.next()? {
        let phase = out.entry(col_str(r, 0)?).or_insert_with(|| json!({}));
        phase[col_str(r, 1)?] = json!(col_str(r, 2)?);
    }
    Ok(Value::Object(out))
}

/// วิธีแบ่งกลุ่มของแต่ละงาน: { เฟส: mode } — ไม่มีแถว = ตามภาค
pub fn list_care_modes(conn: &Connection) -> R<Value> {
    let mut st = conn.prepare("SELECT phase,mode FROM care_modes")?;
    let mut rows = st.query([])?;
    let mut out = JMap::new();
    while let Some(r) = rows.next()? {
        out.insert(col_str(r, 0)?, json!(col_str(r, 1)?));
    }
    Ok(Value::Object(out))
}

const CARE_MODES: [&str; 5] = ["region", "district", "dept", "manual", "none"];

pub fn set_care_mode(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let phase: String = data.get("phase").map(to_string).unwrap_or_default().trim().chars().take(200).collect();
    let mode = data.get("mode").map(to_string).unwrap_or_default();
    if !CARE_MODES.contains(&mode.as_str()) {
        return Ok(denied("วิธีแบ่งกลุ่มไม่ถูกต้อง"));
    }
    let mut st = conn.prepare("SELECT id FROM projects WHERE phase=?")?;
    let ids = st.query_map(params![phase], |r| col_str(r, 0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if phase.is_empty() || ids.is_empty() {
        return Ok(denied("ไม่พบโครงการในเฟสนี้"));
    }
    if let Some(d) = deny_if_not_dept_editor(conn, &user, &ids)? {
        return Ok(d);
    }
    conn.execute("INSERT INTO care_modes(phase,mode) VALUES(?,?) ON CONFLICT(phase) DO UPDATE SET mode=excluded.mode", params![phase, mode])?;
    log_action(conn, "กลุ่มดูแล", &format!("{} วิธีแบ่งกลุ่ม={}", phase, mode), user_name);
    Ok(ok_status())
}

/// ย้ายสาขาที่เลือกไปกลุ่มดูแล — ชื่อกลุ่มว่าง = กลับไปจัดตามเขต
pub fn set_care_group(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let ids: Vec<String> = match data.get("projectIds") {
        Some(Value::Array(a)) => a.iter().map(|v| to_string(v).trim().to_string()).filter(|v| !v.is_empty()).collect(),
        _ => vec![],
    };
    if ids.is_empty() {
        return Ok(denied("ไม่ได้เลือกสาขา"));
    }
    if let Some(d) = deny_if_not_dept_editor(conn, &user, &ids)? {
        return Ok(d);
    }
    let group: String = data.get("group").map(to_string).unwrap_or_default().trim().chars().take(80).collect();
    let tx = conn.unchecked_transaction()?;
    for id in &ids {
        tx.execute("UPDATE projects SET care_group=? WHERE id=?", params![group, id])?;
    }
    tx.commit()?;
    log_action(conn, "กลุ่มดูแล", &format!("ย้าย {} สาขา -> {}", ids.len(), if group.is_empty() { "ตามเขต" } else { &group }), user_name);
    log_audit_record(conn, user_name, "PROJECT", &ids.join(","), "UPDATE", "careGroup");
    Ok(ok_status())
}

/// ชื่อผู้ดูแลของ เฟส + กลุ่ม (ว่าง = ลบ)
pub fn set_care_owner(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let g = |k: &str, n: usize| -> String { data.get(k).map(to_string).unwrap_or_default().trim().chars().take(n).collect() };
    let (phase, group, owner) = (g("phase", 200), g("group", 80), g("owner", 120));
    if phase.is_empty() || group.is_empty() {
        return Ok(denied("ไม่ได้ระบุเฟสหรือกลุ่ม"));
    }
    let mut st = conn.prepare("SELECT id FROM projects WHERE phase=?")?;
    let ids = st.query_map(params![phase], |r| col_str(r, 0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Ok(denied("ไม่พบโครงการในเฟสนี้"));
    }
    if let Some(d) = deny_if_not_dept_editor(conn, &user, &ids)? {
        return Ok(d);
    }
    if owner.is_empty() {
        conn.execute("DELETE FROM care_owners WHERE phase=? AND care_group=?", params![phase, group])?;
    } else {
        conn.execute("INSERT INTO care_owners(phase,care_group,owner) VALUES(?,?,?) ON CONFLICT(phase,care_group) DO UPDATE SET owner=excluded.owner", params![phase, group, owner])?;
    }
    log_action(conn, "กลุ่มดูแล", &format!("{} / {} ผู้ดูแล={}", phase, group, owner), user_name);
    Ok(ok_status())
}

/// บันทึกวันล้างแผงจริงรายสาขา ลงในแถวรอบเดิม (ไม่สร้างแถว/รอบใหม่) — วันว่าง = ล้างค่า
pub fn set_maintenance_site_actual(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let g = |k: &str| data.get(k).map(to_string).unwrap_or_default();
    let row_id = g("rowId").trim().to_string();
    if row_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุรอบที่จะบันทึก"));
    }
    let owner: Option<(String, String)> = conn
        .query_row("SELECT project_id,visit_no FROM maintenance WHERE row_id=?", params![row_id], |r| Ok((col_str(r, 0)?, col_str(r, 1)?)))
        .optional()?;
    let Some((pid, visit_no)) = owner else { return Ok(denied("ไม่พบรอบที่จะบันทึก")) };
    if let Some(d) = deny_if_not_dept_editor(conn, &user, &[pid.trim().to_string()])? {
        return Ok(d);
    }
    let date = g("siteActualDate").trim().to_string();
    let start = g("siteActualDateStart").trim().to_string();
    // เก็บวันเริ่มเฉพาะกรณีเป็นช่วงจริง (รูปแบบ YYYY-MM-DD เทียบกันได้โดยตรง)
    let start = if date.is_empty() || start == date { String::new() } else { start };
    if !start.is_empty() && start > date {
        return Ok(denied("วันเริ่มต้องไม่อยู่หลังวันสิ้นสุด"));
    }
    let remarks: String = g("siteRemarks").trim().chars().take(500).collect();
    let recorder: String = g("siteRecorder").trim().chars().take(120).collect();
    conn.execute(
        "UPDATE maintenance SET site_actual_date=?,site_actual_date_start=?,site_remarks=?,site_recorder=? WHERE row_id=?",
        params![date, start, remarks, recorder, row_id],
    )?;
    log_action(conn, "วันล้างแผงจริงรายสาขา", &format!("รอบ {} ({}) วันจริง={}", visit_no, pid, if date.is_empty() { "ล้างค่า".to_string() } else if start.is_empty() { date.clone() } else { format!("{} ถึง {}", start, date) }), user_name);
    log_audit_record(conn, user_name, "MAINTENANCE", &row_id, "UPDATE", &format!("siteActual visitNo={}", visit_no));
    Ok(ok_status())
}

pub fn delete_maintenance_visit(ctx: &Ctx, conn: &Connection, row_id: &str, p_id: &str, visit_no: &str, user_name: &str) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let row_id = row_id.trim();
    if row_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุ RowId"));
    }
    let owner: Option<String> = conn.query_row("SELECT project_id FROM maintenance WHERE row_id=?", params![row_id], |r| col_str(r, 0)).optional()?;
    if let Some(o) = owner {
        if let Some(d) = deny_if_not_dept_editor(conn, &user, &[o.trim().to_string()])? {
            return Ok(d);
        }
    }
    let n = conn.execute("DELETE FROM maintenance WHERE row_id=?", params![row_id])?;
    if n == 0 {
        return Ok(denied("ไม่พบเรคอร์ดที่จะลบ"));
    }
    log_action(conn, "ลบประวัติบำรุงรักษา", &format!("ลบรอบที่ {} (รหัส: {})", visit_no, p_id), user_name);
    Ok(ok_status())
}

// ------------------------------------------------------------------ cycle overrides / phase

pub fn update_cycle_offset(ctx: &Ctx, conn: &Connection, project_id: &str, offset_raw: &Value, user_name: &str, cycle_display_raw: &Value, cycle_from_raw: &Value) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let project_id = project_id.trim();
    if project_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุรหัสโครงการ"));
    }
    if let Some(d) = deny_if_not_dept_editor(conn, &user, &[project_id.to_string()])? {
        return Ok(d);
    }
    let offset = to_int(offset_raw).clamp(-1200, 1200);
    let cycle_display = to_int(cycle_display_raw);
    let cycle_from = to_int(cycle_from_raw);
    let now = now_rfc3339();
    if offset == 0 {
        conn.execute("DELETE FROM cycle_overrides WHERE project_id=?", params![project_id])?;
        log_action(conn, "UPDATE CYCLE", &format!("คืนค่างวดอัตโนมัติ ID: {}", project_id), user_name);
        return Ok(json!({"status": "success", "cleared": true, "projectId": project_id}));
    }
    conn.execute(
        "INSERT INTO cycle_overrides(project_id,offset_val,cycle_from,cycle_to,last_update,update_by) VALUES(?,?,?,?,?,?) ON CONFLICT(project_id) DO UPDATE SET offset_val=excluded.offset_val,cycle_from=excluded.cycle_from,cycle_to=excluded.cycle_to,last_update=excluded.last_update,update_by=excluded.update_by",
        params![project_id, offset, cycle_from, cycle_display, now, user_name],
    )?;
    conn.execute(
        "INSERT INTO cycle_override_history(project_id,offset_val,cycle_display,cycle_from,edited_at,edited_by) VALUES(?,?,?,?,?,?)",
        params![project_id, offset, cycle_display, cycle_from, now, user_name],
    )?;
    log_action(
        conn,
        "UPDATE CYCLE",
        &format!("ปรับแก้เลขงวด ID: {} จากงวด={} เป็นงวด={} offset={}", project_id, cycle_from, cycle_display, offset),
        user_name,
    );
    Ok(json!({
        "status": "success", "projectId": project_id, "offset": offset, "cycleDisplay": cycle_display,
        "cycleFrom": cycle_from, "cycleTo": cycle_display, "lastUpdate": now, "updateBy": user_name,
    }))
}

pub fn get_cycle_override_history(ctx: &Ctx, conn: &Connection, project_id: &str, user_name: &str) -> Res {
    if let Some(d) = require_valid_session(ctx, conn, user_name)? {
        return Ok(d);
    }
    let project_id = project_id.trim();
    if project_id.is_empty() {
        return Ok(denied("ไม่ได้ระบุรหัสโครงการ"));
    }
    let mut st = conn.prepare("SELECT offset_val,cycle_display,COALESCE(cycle_from,0),edited_at,edited_by FROM cycle_override_history WHERE project_id=? ORDER BY id DESC LIMIT 50")?;
    let mut rows = st.query(params![project_id])?;
    let mut items = vec![];
    while let Some(r) = rows.next()? {
        let cd = col_int(r, 1)?;
        items.push(json!({"offset": col_int(r, 0)?, "cycleDisplay": cd, "cycleTo": cd, "cycleFrom": col_int(r, 2)?, "editedAt": col_str(r, 3)?, "editedBy": col_str(r, 4)?}));
    }
    Ok(json!({"status": "success", "items": vec_or_null(items)}))
}

pub fn exec_update_projects_phase(conn: &Connection, ids: &[String], phase: &str) -> R<()> {
    let clean: Vec<&str> = ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if clean.is_empty() {
        return Ok(());
    }
    let q = format!("UPDATE projects SET phase=? WHERE id IN ({})", vec!["?"; clean.len()].join(","));
    let mut args = vec![phase];
    args.extend(clean);
    conn.execute(&q, params_from_iter(args))?;
    Ok(())
}

pub fn update_projects_phase_bulk(ctx: &Ctx, conn: &Connection, target_phase: &str, checked: &[String], unchecked: &[String], user_name: &str) -> Res {
    let user = match require_mutating_user(ctx, conn, user_name)? {
        Ok(u) => u,
        Err(d) => return Ok(d),
    };
    let all_ids: Vec<String> = checked.iter().chain(unchecked.iter()).cloned().collect();
    if let Some(d) = deny_if_not_dept_editor(conn, &user, &all_ids)? {
        return Ok(d);
    }
    let tx = conn.unchecked_transaction()?;
    exec_update_projects_phase(&tx, checked, target_phase)?;
    exec_update_projects_phase(&tx, unchecked, "")?;
    tx.commit()?;
    log_action(conn, "อัปเดตกลุ่มโครงการ", &format!("อัปเดตสมาชิกเข้ากลุ่มเฟส: {}", target_phase), user_name);
    Ok(ok_status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_keys() {
        assert_eq!(normalize_status_period_key("P1", "2024-01"), "P1_2024-1");
        assert_eq!(normalize_status_period_key("P1", "2024-12"), "P1_2024-12");
        assert_eq!(normalize_status_period_key("", "2024-12"), "");
        assert_eq!(period_key_to_int("P_1_2024-3"), Some(202403));
        assert_eq!(year_month_to_int("2024-1"), Some(202401));
        assert_eq!(year_month_to_int("24-1"), None);
    }

    #[test]
    fn start_dates() {
        assert_eq!(normalize_project_start_date("2024-03-05"), "2024-03-05");
        assert_eq!(normalize_project_start_date("05/03/2024"), "2024-03-05");
        assert_eq!(normalize_project_start_date("5/3/2024"), "2024-03-05");
        assert_eq!(normalize_project_start_date("2024/03/05"), "2024-03-05");
        assert_eq!(normalize_project_start_date("05-03-2024"), "2024-03-05");
        assert_eq!(normalize_project_start_date("2024-03-05T10:00:00+07:00"), "2024-03-05");
        assert_eq!(normalize_project_start_date(" garbage "), "garbage");
        assert_eq!(normalize_project_start_date("30/02/2024"), "30/02/2024");
    }

    #[test]
    fn actual_dates() {
        assert_eq!(normalize_actual_date_key("2026-02-01T17:00:00Z"), "2026-02-02");
        assert_eq!(normalize_actual_date_key("2026-02-01"), "2026-02-01");
        assert_eq!(normalize_actual_date_key("1/2/2569"), "2026-02-01");
        assert_eq!(normalize_actual_date_key("2569-02-01x"), "2569-02-01");
        assert_eq!(normalize_actual_date_key("1 2 69"), "2026-02-01");
        assert_eq!(normalize_actual_date_key("abc"), "abc");
    }

    #[test]
    fn upload() {
        let r = upload_file_placeholder("data:image/png;base64,AAAA", "a/b.png");
        assert_eq!(r["url"], "local://a_b.png");
        assert_eq!(upload_file_placeholder("  ", "x")["status"], "error");
    }

    #[test]
    fn smoke_lists_on_db_copy() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data.sqlite");
        if !src.exists() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("sam_proj_smoke_{}.sqlite", std::process::id()));
        std::fs::copy(&src, &tmp).unwrap();
        let conn = Connection::open(&tmp).unwrap();
        let p = list_projects(&conn).unwrap();
        let m = list_maintenance(&conn).unwrap();
        list_logs(&conn, 100).unwrap();
        list_statuses(&conn).unwrap();
        list_statuses_in_range(&conn, "2024-1", "2025-12").unwrap();
        list_cycle_override_data(&conn).unwrap();
        let mut s = list_settings(&conn).unwrap();
        apply_settings_defaults(&mut s);
        assert!(s.contains_key("phaseLabel"));
        eprintln!("projects={} maint={}", p.as_array().map(|a| a.len()).unwrap_or(0), m.as_array().map(|a| a.len()).unwrap_or(0));
        drop(conn);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn trial() {
        assert_eq!(trial_period_int(&json!(true)), 1);
        assert_eq!(trial_period_int(&json!("Yes")), 1);
        assert_eq!(trial_period_int(&json!("no")), 0);
    }
}

// ---- cross-module adapters (integration) ----
/// Project list as Vec for modules that iterate (empty => empty vec).
pub fn list_projects_vec(conn: &Connection) -> R<Vec<Value>> {
    Ok(match list_projects(conn)? { Value::Array(a) => a, _ => vec![] })
}
pub fn list_projects_maps(conn: &Connection) -> R<Vec<JMap>> {
    Ok(list_projects_vec(conn)?.into_iter().filter_map(|v| if let Value::Object(m) = v { Some(m) } else { None }).collect())
}
/// Go: getProjectByID
pub fn get_project_by_id(conn: &Connection, id: &str) -> R<Option<JMap>> {
    Ok(match crate::license::get_project_by_id(conn, id)? { Some(Value::Object(m)) => Some(m), _ => None })
}
pub fn normalize_start_date_for_storage(s: &str) -> String { normalize_project_start_date(s) }
/// Go nil-slice semantics: empty list serialises as null.
pub fn null_if_empty<T: serde::Serialize>(v: T) -> Value {
    match serde_json::to_value(v).unwrap_or(Value::Null) { Value::Array(a) if a.is_empty() => Value::Null, o => o }
}
