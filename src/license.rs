//! Licenses (Go: main.go ~5057-5942).
use crate::auth::{get_user_record, log_action, log_audit_record};
use crate::departments::{project_dept_id, user_has_dept_access};
use crate::error::{Res, R};
use crate::state::{Ctx, UserRecord};
use crate::util::*;
use crate::vault::{col_f, col_i, col_s};
use chrono::{Datelike, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;

pub use crate::vault::user_can_view_dept;

fn now_utc() -> String { chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string() }
fn short_id(prefix: &str) -> String { format!("{}-{}", prefix, uuid::Uuid::new_v4().to_string()[..8].to_uppercase()) }
/// Go pattern: trim(data[k1]); if empty, trim(data[k2])
fn gs(data: &JMap, keys: &[&str]) -> String {
    for k in keys {
        let v = to_string(data.get(*k).unwrap_or(&Value::Null)).trim().to_string();
        if !v.is_empty() { return v; }
    }
    String::new()
}
fn gi(data: &JMap, keys: &[&str]) -> i64 {
    for k in keys {
        let v = to_int(data.get(*k).unwrap_or(&Value::Null));
        if v != 0 { return v; }
    }
    0
}

/// Go: parseDateOnlyLicense
pub fn parse_date_only_license(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.is_empty() { return None; }
    if s.len() == 10 {
        if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") { return Some(d); }
    }
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) { return Some(t.naive_local().date()); }
    None
}

fn fmt_date(d: NaiveDate) -> String { d.format("%Y-%m-%d").to_string() }

/// Go: computeLicenseExpiryDate (Go AddDate normalisation: Feb 29 + n years -> Mar 1)
pub fn compute_license_expiry_date(start_date: &str, duration_years: f64) -> String {
    let Some(start) = parse_date_only_license(start_date) else { return String::new() };
    if duration_years <= 0.0 { return String::new(); }
    let years = (duration_years + 0.5) as i32;
    let y = start.year() + years;
    let d = NaiveDate::from_ymd_opt(y, start.month(), start.day())
        .or_else(|| NaiveDate::from_ymd_opt(y, 3, 1))
        .unwrap_or(start);
    fmt_date(d)
}

/// Go: computeLicenseDurationYears
pub fn compute_license_duration_years(start_date: &str, expiry_date: &str) -> f64 {
    let Some(start) = parse_date_only_license(start_date) else { return 0.0 };
    let Some(exp) = parse_date_only_license(expiry_date) else { return 0.0 };
    if exp <= start { return 0.0; }
    let hours = (exp - start).num_days() as f64 * 24.0;
    let years = hours / (365.25 * 24.0);
    (years * 10.0).round() / 10.0
}

/// Go: userCanEditProjectDept
pub fn user_can_edit_project_dept(user: Option<&UserRecord>, dept_id: &str) -> bool {
    let Some(u) = user else { return false };
    match normalize_user_role(&u.role) {
        "admin" => true,
        "editor" => user_has_dept_access(&u.effective_dept_ids(), dept_id),
        _ => false,
    }
}

const PROJECT_COLS: &str = "id,company,project_name,project_type,main_project_name,short_name,phase,department,COALESCE(department_id,''),start_date,kwp,COALESCE(actual_kwp,''),pea_region,duration_years,duration_cycles,maint_freq,lat,lng,meter_no,rule_type,rule_value,vendor_contract,vendor_files,owner_contract,owner_files,default_inspector,project_files,remarks,COALESCE(trial_period,0)";

/// Go: getProjectByID
pub fn get_project_by_id(conn: &Connection, project_id: &str) -> R<Option<Value>> {
    let pid = project_id.trim();
    if pid.is_empty() { return Ok(None); }
    let row = conn
        .query_row(&format!("SELECT {} FROM projects WHERE id=?", PROJECT_COLS), [pid], |r| {
            let mut v: Vec<String> = Vec::with_capacity(28);
            for i in 0..28 { v.push(col_s(r, i)?); }
            Ok((v, col_i(r, 28)?))
        })
        .optional()?;
    let Some((v, trial)) = row else { return Ok(None) };
    Ok(Some(json!({
        "ID": v[0], "Company": v[1], "ProjectName": v[2], "ProjectType": v[3],
        "MainProjectName": v[4], "ShortName": v[5], "Phase": v[6], "Department": v[7],
        "DepartmentID": v[8], "departmentId": v[8], "StartDate": v[9], "kWp": v[10],
        "kWpActual": v[11], "actualKwp": v[11],
        "PEARegion": v[12], "DurationYears": v[13], "DurationCycles": v[14], "MaintFreq": v[15],
        "Lat": v[16], "Lng": v[17], "MeterNo": v[18], "RuleType": v[19], "RuleValue": v[20],
        "VendorContract": v[21], "VendorFiles": v[22], "OwnerContract": v[23], "OwnerFiles": v[24],
        "DefaultInspector": v[25], "ProjectFiles": v[26], "Remarks": v[27],
        "TrialPeriod": trial == 1, "trialPeriod": trial == 1,
    })))
}

/// Go: listLicenseTypes
pub fn list_license_types(conn: &Connection) -> R<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT id,name,alert_days,is_other,sort_order,active FROM license_types WHERE active=1 ORDER BY sort_order ASC, name ASC")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({
                "ID": col_s(r, 0)?, "Name": col_s(r, 1)?, "AlertDays": col_i(r, 2)?,
                "IsOther": col_i(r, 3)? == 1, "SortOrder": col_i(r, 4)?, "Active": col_i(r, 5)? == 1,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Go: listProjectLicenses
pub fn list_project_licenses(conn: &Connection) -> R<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT id,project_id,license_type_id,custom_type_name,license_no,start_date,duration_years,expiry_date,alert_days_override,notes,renewal_status,updated_by,updated_at FROM project_licenses ORDER BY expiry_date ASC")?;
    let rows = stmt
        .query_map([], |r| {
            let mut m = json!({
                "ID": col_s(r, 0)?, "ProjectID": col_s(r, 1)?, "LicenseTypeID": col_s(r, 2)?,
                "CustomTypeName": col_s(r, 3)?, "LicenseNo": col_s(r, 4)?, "StartDate": col_s(r, 5)?,
                "DurationYears": col_f(r, 6)?, "ExpiryDate": col_s(r, 7)?, "Notes": col_s(r, 9)?,
                "RenewalStatus": col_s(r, 10)?, "UpdatedBy": col_s(r, 11)?, "UpdatedAt": col_s(r, 12)?,
            });
            if !matches!(r.get_ref(8)?, rusqlite::types::ValueRef::Null) {
                m["AlertDaysOverride"] = json!(col_i(r, 8)?);
            }
            Ok(m)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Go: listProjectLicenseHistory
pub fn list_project_license_history(conn: &Connection) -> R<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT id,license_id,project_id,license_type_id,license_no,start_date,expiry_date,duration_years,notes,renewed_by,renewed_at FROM project_license_history ORDER BY renewed_at DESC")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({
                "ID": col_s(r, 0)?, "LicenseID": col_s(r, 1)?, "ProjectID": col_s(r, 2)?, "LicenseTypeID": col_s(r, 3)?,
                "LicenseNo": col_s(r, 4)?, "StartDate": col_s(r, 5)?, "ExpiryDate": col_s(r, 6)?,
                "DurationYears": col_f(r, 7)?, "Notes": col_s(r, 8)?, "RenewedBy": col_s(r, 9)?, "RenewedAt": col_s(r, 10)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn is_admin(user: &Option<UserRecord>) -> bool {
    user.as_ref().map(|u| normalize_user_role(&u.role) == "admin").unwrap_or(false)
}
fn is_guest_or_none(user: &Option<UserRecord>) -> bool {
    user.as_ref().map(|u| normalize_user_role(&u.role) == "guest").unwrap_or(true)
}

/// Go: saveLicenseType
pub fn save_license_type(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if !is_admin(&user) { return Ok(denied("ไม่มีสิทธิ์")); }
    let name = gs(data, &["name", "Name"]);
    if name.is_empty() { return Ok(denied("กรุณาระบุชื่อประเภท")); }
    let alert_days = gi(data, &["alertDays", "AlertDays"]);
    if alert_days < 1 { return Ok(denied("กรุณาระบุจำนวนวันแจ้งเตือน")); }
    let mut sort_order = gi(data, &["sortOrder", "SortOrder"]);
    if sort_order == 0 { sort_order = 100; }
    let mut id = gs(data, &["id", "ID"]);
    if id.is_empty() {
        id = short_id("LT");
        conn.execute("INSERT INTO license_types(id,name,alert_days,is_other,sort_order,active) VALUES(?,?,?,?,?,1)", params![id, name, alert_days, 0, sort_order])?;
    } else {
        conn.execute("UPDATE license_types SET name=?,alert_days=?,is_other=?,sort_order=? WHERE id=?", params![name, alert_days, 0, sort_order, id])?;
    }
    log_action(conn, "LICENSE_TYPE", &format!("บันทึกประเภท {}", name), user_name);
    Ok(json!({"status":"success","id":id}))
}

/// Go: deleteLicenseType
pub fn delete_license_type(conn: &Connection, id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if !is_admin(&user) { return Ok(denied("ไม่มีสิทธิ์")); }
    let id = id.trim();
    if id == "LT-OTHER" { return Ok(denied("ไม่สามารถลบประเภท Other ได้")); }
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM project_licenses WHERE license_type_id=?", [id], |r| r.get(0)).unwrap_or(0);
    if n > 0 { return Ok(denied("มีโครงการใช้ประเภทนี้อยู่")); }
    conn.execute("UPDATE license_types SET active=0 WHERE id=?", [id])?;
    log_action(conn, "LICENSE_TYPE", &format!("ปิดใช้งานประเภท {}", id), user_name);
    Ok(ok_status())
}

fn valid_renewal(s: &str) -> bool { matches!(s.trim(), "" | "pending" | "in_progress" | "renewed" | "deferred") }

/// Go: validLicenseRenewalStatus
pub fn valid_license_renewal_status(s: &str) -> bool { valid_renewal(s) }

/// Returns true when the user may edit the project's department.
fn can_edit_project(conn: &Connection, user: &Option<UserRecord>, project_id: &str) -> R<bool> {
    Ok(match get_project_by_id(conn, project_id)? {
        Some(p) => user_can_edit_project_dept(user.as_ref(), &project_dept_id(&p)),
        None => false,
    })
}

/// Go: saveProjectLicense
pub fn save_project_license(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if is_guest_or_none(&user) { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let project_id = gs(data, &["projectId", "ProjectID"]);
    let Some(project) = get_project_by_id(conn, &project_id)? else { return Ok(denied("ไม่พบโครงการ")) };
    if !user_can_edit_project_dept(user.as_ref(), &project_dept_id(&project)) { return Ok(denied("ไม่มีสิทธิ์แก้ไขแผนกนี้")); }
    let type_id = gs(data, &["licenseTypeId", "LicenseTypeID"]);
    let mut id = gs(data, &["id", "ID"]);
    let mut existing_type = String::new();
    if !id.is_empty() {
        existing_type = conn.query_row("SELECT license_type_id FROM project_licenses WHERE id=?", [&id], |r| col_s(r, 0)).unwrap_or_default().trim().to_string();
    }
    let t: Option<i64> = conn.query_row("SELECT active FROM license_types WHERE id=?", [&type_id], |r| col_i(r, 0)).optional()?;
    let Some(type_active) = t else { return Ok(denied("กรุณาเลือกประเภทใบอนุญาต")) };
    if type_active != 1 && type_id != existing_type { return Ok(denied("กรุณาเลือกประเภทใบอนุญาต")); }
    let start = gs(data, &["startDate", "StartDate"]);
    if start.is_empty() { return Ok(denied("กรุณาระบุวันเริ่ม")); }
    let Some(sp) = parse_date_only_license(&start) else { return Ok(denied("วันเริ่มไม่ถูกต้อง")) };
    let start = fmt_date(sp);
    let expiry = gs(data, &["expiryDate", "ExpiryDate"]);
    if expiry.is_empty() { return Ok(denied("กรุณาระบุวันหมดอายุ")); }
    let Some(ep) = parse_date_only_license(&expiry) else { return Ok(denied("วันหมดอายุไม่ถูกต้อง")) };
    let expiry = fmt_date(ep);
    let duration = compute_license_duration_years(&start, &expiry);
    if duration <= 0.0 { return Ok(denied("วันหมดอายุต้องหลังวันเริ่ม")); }
    let lic_no = gs(data, &["licenseNo", "LicenseNo"]);
    let notes = gs(data, &["notes", "Notes"]);
    let mut alert_override: Option<i64> = None;
    if let Some(v) = data.get("alertDaysOverride") {
        if !v.is_null() && !to_string(v).trim().is_empty() {
            let n = to_int(v);
            if n < 1 { return Ok(denied("วันแจ้งเตือนไม่ถูกต้อง")); }
            alert_override = Some(n);
        }
    }
    let renewal = gs(data, &["renewalStatus", "RenewalStatus"]);
    if !renewal.is_empty() && !valid_renewal(&renewal) { return Ok(denied("สถานะ workflow ไม่ถูกต้อง")); }
    let now = now_utc();
    let insert = |id: &str| {
        conn.execute("INSERT INTO project_licenses(id,project_id,license_type_id,custom_type_name,license_no,start_date,duration_years,expiry_date,alert_days_override,notes,renewal_status,updated_by,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![id, project_id, type_id, "", lic_no, start, duration, expiry, alert_override, notes, renewal, user_name, now])
    };
    if !id.is_empty() {
        let n = conn.execute("UPDATE project_licenses SET project_id=?,license_type_id=?,custom_type_name=?,license_no=?,start_date=?,duration_years=?,expiry_date=?,alert_days_override=?,notes=?,renewal_status=?,updated_by=?,updated_at=? WHERE id=?",
            params![project_id, type_id, "", lic_no, start, duration, expiry, alert_override, notes, renewal, user_name, now, id])?;
        if n == 0 { insert(&id)?; }
    } else {
        id = short_id("PL");
        insert(&id)?;
    }
    log_action(conn, "PROJECT_LICENSE", &format!("บันทึกใบอนุญาต {}", project_id), user_name);
    log_audit_record(conn, user_name, "PROJECT_LICENSE", &id, "SAVE", &format!("projectId={}", project_id));
    crate::notifications::trigger_notification_eval(ctx, "license");
    Ok(json!({"status":"success","id":id}))
}

fn license_project_id(conn: &Connection, id: &str) -> Option<String> {
    conn.query_row("SELECT project_id FROM project_licenses WHERE id=?", [id], |r| col_s(r, 0)).ok()
}

/// Go: deleteProjectLicense
pub fn delete_project_license(conn: &Connection, id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if is_guest_or_none(&user) { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let id = id.trim();
    let Some(pid) = license_project_id(conn, id) else { return Ok(denied("ไม่พบรายการ")) };
    if !can_edit_project(conn, &user, &pid)? { return Ok(denied("ไม่มีสิทธิ์")); }
    conn.execute("DELETE FROM project_license_history WHERE license_id=?", [id])?;
    conn.execute("DELETE FROM project_licenses WHERE id=?", [id])?;
    log_action(conn, "PROJECT_LICENSE", &format!("ลบใบอนุญาต {}", id), user_name);
    Ok(ok_status())
}

/// Go: updateLicenseRenewalStatus
pub fn update_license_renewal_status(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if is_guest_or_none(&user) { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let id = gs(data, &["id", "ID"]);
    if id.is_empty() { return Ok(denied("ไม่พบรายการ")); }
    let status = gs(data, &["renewalStatus", "RenewalStatus"]);
    if !valid_renewal(&status) { return Ok(denied("สถานะ workflow ไม่ถูกต้อง")); }
    let Some(pid) = license_project_id(conn, &id) else { return Ok(denied("ไม่พบรายการ")) };
    if !can_edit_project(conn, &user, &pid)? { return Ok(denied("ไม่มีสิทธิ์")); }
    conn.execute("UPDATE project_licenses SET renewal_status=?,updated_by=?,updated_at=? WHERE id=?", params![status, user_name, now_utc(), id])?;
    log_action(conn, "PROJECT_LICENSE", &format!("อัปเดต workflow {} -> {}", id, status), user_name);
    crate::notifications::trigger_notification_eval(ctx, "license");
    Ok(ok_status())
}

/// Go: quickRenewLicense
pub fn quick_renew_license(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if is_guest_or_none(&user) { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let source_id = gs(data, &["sourceId", "SourceID"]);
    let start = gs(data, &["startDate", "StartDate"]);
    let expiry = gs(data, &["expiryDate", "ExpiryDate"]);
    if source_id.is_empty() || start.is_empty() || expiry.is_empty() { return Ok(denied("กรุณาระบุวันเริ่มและวันสิ้นสุดใหม่")); }
    let Some(sp) = parse_date_only_license(&start) else { return Ok(denied("วันเริ่มไม่ถูกต้อง")) };
    let start = fmt_date(sp);
    let Some(ep) = parse_date_only_license(&expiry) else { return Ok(denied("วันสิ้นสุดไม่ถูกต้อง")) };
    let expiry = fmt_date(ep);
    let new_dur = compute_license_duration_years(&start, &expiry);
    if new_dur <= 0.0 { return Ok(denied("วันสิ้นสุดต้องหลังวันเริ่ม")); }
    let new_no = gs(data, &["licenseNo", "LicenseNo"]);
    if new_no.is_empty() { return Ok(denied("กรุณาระบุเลขที่ใบอนุญาต")); }
    let row = conn
        .query_row("SELECT project_id,license_type_id,license_no,start_date,duration_years,expiry_date,notes FROM project_licenses WHERE id=?", [&source_id],
            |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?, col_s(r, 3)?, col_f(r, 4)?, col_s(r, 5)?, col_s(r, 6)?)))
        .optional()?;
    let Some((project_id, type_id, lic_no, old_start, old_dur, old_expiry, notes)) = row else { return Ok(denied("ไม่พบใบอนุญาตเดิม")) };
    if !can_edit_project(conn, &user, &project_id)? { return Ok(denied("ไม่มีสิทธิ์")); }
    let now = now_utc();
    let hist_id = short_id("PLH");
    conn.execute("INSERT INTO project_license_history(id,license_id,project_id,license_type_id,license_no,start_date,expiry_date,duration_years,notes,renewed_by,renewed_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        params![hist_id, source_id, project_id, type_id, lic_no, old_start, old_expiry, old_dur, notes, user_name, now])?;
    crate::files::migrate_license_files_to_history(conn, &project_id, &source_id, &hist_id)?;
    conn.execute("UPDATE project_licenses SET start_date=?,duration_years=?,expiry_date=?,license_no=?,renewal_status=?,updated_by=?,updated_at=? WHERE id=?",
        params![start, new_dur, expiry, new_no, "renewed", user_name, now, source_id])?;
    log_action(conn, "PROJECT_LICENSE", &format!("ต่ออายุใบ {} · เก็บประวัติ {} · เลขที่ {}", source_id, hist_id, new_no), user_name);
    crate::notifications::trigger_notification_eval(ctx, "license");
    Ok(json!({
        "status":"success","id":source_id,"sourceId":source_id,"licenseNo":new_no,"historyId":hist_id,
        "history": {
            "ID": hist_id, "LicenseID": source_id, "ProjectID": project_id, "LicenseTypeID": type_id,
            "LicenseNo": lic_no, "StartDate": old_start, "ExpiryDate": old_expiry,
            "DurationYears": old_dur, "Notes": notes, "RenewedBy": user_name, "RenewedAt": now,
        }
    }))
}

/// Go: saveLicenseHistoryEntry
pub fn save_license_history_entry(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if is_guest_or_none(&user) { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let mut id = gs(data, &["id", "ID"]);
    let mut license_id = gs(data, &["licenseId", "LicenseID"]);
    let lic_no = gs(data, &["licenseNo", "LicenseNo"]);
    if lic_no.is_empty() { return Ok(denied("กรุณาระบุเลขที่ใบอนุญาต")); }
    let start = gs(data, &["startDate", "StartDate"]);
    let expiry = gs(data, &["expiryDate", "ExpiryDate"]);
    if start.is_empty() || expiry.is_empty() { return Ok(denied("กรุณาระบุวันเริ่มและวันสิ้นสุด")); }
    let Some(sp) = parse_date_only_license(&start) else { return Ok(denied("วันเริ่มไม่ถูกต้อง")) };
    let start = fmt_date(sp);
    let Some(ep) = parse_date_only_license(&expiry) else { return Ok(denied("วันสิ้นสุดไม่ถูกต้อง")) };
    let expiry = fmt_date(ep);
    let dur = compute_license_duration_years(&start, &expiry);
    if dur <= 0.0 { return Ok(denied("วันสิ้นสุดต้องหลังวันเริ่ม")); }
    let notes = gs(data, &["notes", "Notes"]);
    let now = now_utc();
    let entry = |id: &str, license_id: &str, pid: &str, tid: &str| json!({
        "ID": id, "LicenseID": license_id, "ProjectID": pid, "LicenseTypeID": tid,
        "LicenseNo": lic_no, "StartDate": start, "ExpiryDate": expiry,
        "DurationYears": dur, "Notes": notes, "RenewedBy": user_name, "RenewedAt": now,
    });
    if id.starts_with("legacy-") {
        if license_id.is_empty() { return Ok(denied("ไม่พบใบอนุญาต")); }
        let row = conn.query_row("SELECT project_id,license_type_id FROM project_licenses WHERE id=?", [&license_id], |r| Ok((col_s(r, 0)?, col_s(r, 1)?))).optional()?;
        let Some((pid, tid)) = row else { return Ok(denied("ไม่พบใบอนุญาต")) };
        if !can_edit_project(conn, &user, &pid)? { return Ok(denied("ไม่มีสิทธิ์")); }
        id = short_id("PLH");
        conn.execute("INSERT INTO project_license_history(id,license_id,project_id,license_type_id,license_no,start_date,expiry_date,duration_years,notes,renewed_by,renewed_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![id, license_id, pid, tid, lic_no, start, expiry, dur, notes, user_name, now])?;
        log_action(conn, "PROJECT_LICENSE", &format!("บันทึกประวัติ {} (จากใบซ้ำเก่า)", id), user_name);
        return Ok(json!({"status":"success","id":id,"entry":entry(&id, &license_id, &pid, &tid)}));
    }
    if id.is_empty() { return Ok(denied("ไม่พบรายการประวัติ")); }
    let row = conn.query_row("SELECT license_id,project_id,license_type_id FROM project_license_history WHERE id=?", [&id], |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?))).optional()?;
    let Some((hist_license_id, pid, tid)) = row else { return Ok(denied("ไม่พบรายการประวัติ")) };
    if !license_id.is_empty() && license_id != hist_license_id { return Ok(denied("ข้อมูลไม่ตรงกัน")); }
    license_id = hist_license_id;
    if !can_edit_project(conn, &user, &pid)? { return Ok(denied("ไม่มีสิทธิ์")); }
    conn.execute("UPDATE project_license_history SET license_no=?,start_date=?,expiry_date=?,duration_years=?,notes=?,renewed_by=?,renewed_at=? WHERE id=?",
        params![lic_no, start, expiry, dur, notes, user_name, now, id])?;
    log_action(conn, "PROJECT_LICENSE", &format!("แก้ไขประวัติ {}", id), user_name);
    Ok(json!({"status":"success","id":id,"entry":entry(&id, &license_id, &pid, &tid)}))
}

/// Go: licenseDaysUntilExpiry (99999 when unparseable)
pub fn license_days_until_expiry(expiry_date: &str) -> i64 {
    license_days_until_expiry_at(expiry_date, chrono::Utc::now().date_naive())
}
pub fn license_days_until_expiry_at(expiry_date: &str, today: NaiveDate) -> i64 {
    match parse_date_only_license(expiry_date) { Some(e) => (e - today).num_days(), None => 99999 }
}

/// Go: licenseAlertDaysFromRow
pub fn license_alert_days_from_row(lic: &Value, type_map: &HashMap<String, Value>) -> i64 {
    if let Some(v) = lic.get("AlertDaysOverride") {
        if !v.is_null() && !to_string(v).trim().is_empty() {
            let n = to_int(v);
            if n > 0 { return n; }
        }
    }
    let tid = to_string(lic.get("LicenseTypeID").unwrap_or(&Value::Null)).trim().to_string();
    if let Some(t) = type_map.get(&tid) {
        let n = to_int(t.get("AlertDays").unwrap_or(&Value::Null));
        if n > 0 { return n; }
    }
    90
}

/// Go: licenseStatusFromRow -> "unknown" | "expired" | "alert" | "ok"
pub fn license_status_from_row(lic: &Value, type_map: &HashMap<String, Value>) -> &'static str {
    license_status_from_row_at(lic, type_map, chrono::Utc::now().date_naive())
}
pub fn license_status_from_row_at(lic: &Value, type_map: &HashMap<String, Value>, today: NaiveDate) -> &'static str {
    let days = license_days_until_expiry_at(&to_string(lic.get("ExpiryDate").unwrap_or(&Value::Null)), today);
    if days == 99999 { return "unknown"; }
    if days < 0 { return "expired"; }
    if days <= license_alert_days_from_row(lic, type_map) { return "alert"; }
    "ok"
}

/// Go: getLicenseRenewalPage
pub fn get_license_renewal_page(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    if is_guest_or_none(&user) { return Ok(denied("กรุณาเข้าสู่ระบบ")); }
    let g = |k: &str| data.get(k).unwrap_or(&Value::Null);
    let mut page = to_int(g("page"));
    if page < 1 { page = 1; }
    let mut page_size = to_int(g("pageSize"));
    if page_size < 1 { page_size = 50; }
    if page_size > 200 { page_size = 200; }
    let q = to_string(g("q")).trim().to_lowercase();
    let status_f = to_string(g("statusFilter")).trim().to_string();
    let type_f = to_string(g("typeFilter")).trim().to_string();
    let dept_f = to_string(g("deptFilter")).trim().to_string();
    let expiry_window = to_int(g("expiryWindow"));
    let renewal_f = to_string(g("renewalStatusFilter")).trim().to_string();

    let types = list_license_types(conn)?;
    let mut type_map: HashMap<String, Value> = HashMap::new();
    for t in types { type_map.insert(to_string(&t["ID"]), t); }
    let licenses = list_project_licenses(conn)?;
    let projects = crate::projects::list_projects_vec(conn)?;
    let mut proj_map: HashMap<String, &Value> = HashMap::new();
    for p in &projects { proj_map.insert(to_string(&p["ID"]), p); }
    let (mut s_exp, mut s_alert, mut s_ok, mut s_missing) = (0i64, 0i64, 0i64, 0i64);
    let mut with_lic = std::collections::HashSet::new();
    let mut rows: Vec<Value> = Vec::new();
    let user_ref = user.as_ref();

    for lic in &licenses {
        let pid = to_string(&lic["ProjectID"]);
        with_lic.insert(pid.clone());
        let Some(p) = proj_map.get(&pid) else { continue };
        let dept = project_dept_id(p);
        if !user_can_view_dept(user_ref, &dept) { continue; }
        let st = license_status_from_row(lic, &type_map);
        match st { "expired" => s_exp += 1, "alert" => s_alert += 1, "ok" => s_ok += 1, _ => {} }
        let days = license_days_until_expiry(&to_string(&lic["ExpiryDate"]));
        if !dept_f.is_empty() && dept_f != "all" && dept != dept_f { continue; }
        if !type_f.is_empty() && type_f != "all" && to_string(&lic["LicenseTypeID"]) != type_f { continue; }
        if status_f == "missing" { continue; }
        if status_f == "expired" && st != "expired" { continue; }
        if status_f == "alert" && st != "alert" && st != "expired" { continue; }
        if status_f == "ok" && st != "ok" { continue; }
        if expiry_window > 0 && (days < 0 || days > expiry_window) { continue; }
        let rs = to_string(&lic["RenewalStatus"]).trim().to_string();
        if renewal_f == "none" && !rs.is_empty() { continue; }
        if !renewal_f.is_empty() && renewal_f != "all" && renewal_f != "none" && rs != renewal_f { continue; }
        if !q.is_empty() {
            let hay = [to_string(&lic["LicenseNo"]), to_string(&lic["ExpiryDate"]), dept.clone(), to_string(&p["ProjectName"]), to_string(&p["MainProjectName"])].join(" ").to_lowercase();
            if !hay.contains(&q) { continue; }
        }
        rows.push(json!({"kind":"license","project":p,"status":st,"days":days,"department":dept,"license":lic}));
    }
    if status_f.is_empty() || status_f == "all" || status_f == "missing" {
        for p in &projects {
            let dept = project_dept_id(p);
            if !user_can_view_dept(user_ref, &dept) { continue; }
            let pid = to_string(&p["ID"]);
            if with_lic.contains(&pid) { continue; }
            s_missing += 1;
            if status_f != "missing" { continue; }
            if !dept_f.is_empty() && dept_f != "all" && dept != dept_f { continue; }
            if (!type_f.is_empty() && type_f != "all") || expiry_window > 0 || (!renewal_f.is_empty() && renewal_f != "all") { continue; }
            if !q.is_empty() {
                let hay = [dept.clone(), to_string(&p["ProjectName"]), to_string(&p["MainProjectName"]), pid.clone()].join(" ").to_lowercase();
                if !hay.contains(&q) { continue; }
            }
            rows.push(json!({"kind":"missing","project":p,"status":"missing","days":99998,"department":dept}));
        }
    }
    let total = rows.len();
    let mut start = ((page - 1) * page_size) as usize;
    if start > total { start = total; }
    let end = (start + page_size as usize).min(total);
    let out_rows: Vec<Value> = rows[start..end].to_vec();
    Ok(json!({
        "status":"success","rows":out_rows,"total":total,"page":page,"pageSize":page_size,
        "summary": {"expired":s_exp,"alert":s_alert,"ok":s_ok,"missing":s_missing},
    }))
}

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    if !matches!(method, "saveLicenseType" | "deleteLicenseType" | "saveProjectLicense" | "deleteProjectLicense"
        | "updateLicenseRenewalStatus" | "quickRenewLicense" | "saveLicenseHistoryEntry" | "getLicenseRenewalPage") {
        return None;
    }
    let run = || -> R<Value> {
        let conn = ctx.db()?;
        match method {
            "saveLicenseType" => save_license_type(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "deleteLicenseType" => delete_license_type(&conn, &arg_str(args, 0), &arg_str(args, 1)),
            "saveProjectLicense" => save_project_license(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1)),
            "deleteProjectLicense" => delete_project_license(&conn, &arg_str(args, 0), &arg_str(args, 1)),
            "updateLicenseRenewalStatus" => update_license_renewal_status(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1)),
            "quickRenewLicense" => quick_renew_license(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1)),
            "saveLicenseHistoryEntry" => save_license_history_entry(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            _ => get_license_renewal_page(&conn, &arg_map(args, 0), &arg_str(args, 1)),
        }
    };
    Some(run())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(s: &str) -> NaiveDate { NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap() }

    #[test]
    fn parse_dates() {
        assert_eq!(parse_date_only_license(" 2024-03-05 "), Some(d("2024-03-05")));
        assert_eq!(parse_date_only_license("2024-03-05T23:30:00+07:00"), Some(d("2024-03-05")));
        assert_eq!(parse_date_only_license("2024-3-5"), None);
        assert_eq!(parse_date_only_license(""), None);
        assert_eq!(parse_date_only_license("abc"), None);
    }
    #[test]
    fn expiry_and_duration() {
        assert_eq!(compute_license_expiry_date("2024-02-29", 1.0), "2025-03-01");
        assert_eq!(compute_license_expiry_date("2020-01-15", 5.0), "2025-01-15");
        assert_eq!(compute_license_expiry_date("2020-01-15", 0.0), "");
        assert_eq!(compute_license_duration_years("2020-01-01", "2025-01-01"), 5.0);
        assert_eq!(compute_license_duration_years("2020-01-01", "2020-01-01"), 0.0);
        assert_eq!(compute_license_duration_years("2020-01-01", "2020-07-01"), 0.5);
        assert_eq!(compute_license_duration_years("bad", "2020-07-01"), 0.0);
    }
    #[test]
    fn status() {
        let mut tm = HashMap::new();
        tm.insert("LT-1".to_string(), json!({"AlertDays": 30}));
        let today = d("2025-06-01");
        let lic = |e: &str| json!({"ExpiryDate": e, "LicenseTypeID": "LT-1"});
        assert_eq!(license_status_from_row_at(&lic("2025-05-31"), &tm, today), "expired");
        assert_eq!(license_status_from_row_at(&lic("2025-06-01"), &tm, today), "alert");
        assert_eq!(license_status_from_row_at(&lic("2025-07-01"), &tm, today), "alert");
        assert_eq!(license_status_from_row_at(&lic("2025-07-02"), &tm, today), "ok");
        assert_eq!(license_status_from_row_at(&lic("garbage"), &tm, today), "unknown");
        let o = json!({"ExpiryDate": "2025-07-02", "AlertDaysOverride": 60});
        assert_eq!(license_status_from_row_at(&o, &tm, today), "alert");
        assert_eq!(license_alert_days_from_row(&json!({"LicenseTypeID":"zz"}), &tm), 90);
    }
    #[test]
    fn edit_perms() {
        let u = |r: &str, d: &str| UserRecord { username: "x".into(), role: r.into(), dept_ids: d.into(), depts: d.into(), show_tracking: true };
        assert!(user_can_edit_project_dept(Some(&u("editor", "D1")), "d1"));
        assert!(!user_can_edit_project_dept(Some(&u("editor", "D1")), "D2"));
        assert!(!user_can_edit_project_dept(Some(&u("viewer", "ALL")), "D1"));
        assert!(user_can_edit_project_dept(Some(&u("admin", "")), "D1"));
        assert!(!user_can_edit_project_dept(None, "D1"));
    }

    /// Runs read paths + a vault round trip against a COPY of the real data.sqlite (skipped if absent).
    #[test]
    fn real_db_copy() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data.sqlite");
        if !src.exists() { eprintln!("data.sqlite not found, skipping"); return; }
        let tmp = std::env::temp_dir().join(format!("sam_lic_test_{}.sqlite", std::process::id()));
        std::fs::copy(&src, &tmp).unwrap();
        let conn = Connection::open(&tmp).unwrap();
        let admin: String = conn.query_row("SELECT username FROM users WHERE lower(role)='admin' LIMIT 1", [], |r| r.get(0)).unwrap();
        let types = list_license_types(&conn).unwrap();
        let lics = list_project_licenses(&conn).unwrap();
        let hist = list_project_license_history(&conn).unwrap();
        let wfs = crate::workflow::list_maint_workflows(&conn).unwrap();
        eprintln!("types={} licenses={} history={} workflows={}", types.len(), lics.len(), hist.len(), wfs.len());
        let r = get_license_renewal_page(&conn, &JMap::new(), &admin).unwrap();
        assert_eq!(r["status"], "success");
        let v = crate::vault::list_dept_vault(&conn, &admin).unwrap();
        assert_eq!(v["status"], "success");
        // vault round trip
        let dept: String = conn.query_row("SELECT id FROM departments LIMIT 1", [], |r| r.get(0)).unwrap_or_default();
        if !dept.is_empty() {
            let mut d = JMap::new();
            d.insert("departmentId".into(), json!(dept));
            d.insert("title".into(), json!("t1"));
            d.insert("password".into(), json!("s3cret"));
            let s = crate::vault::save_dept_vault_item(&conn, &d, &admin).unwrap();
            assert_eq!(s["status"], "success", "{}", s);
            let id = s["id"].as_str().unwrap().to_string();
            let rv = crate::vault::reveal_dept_vault_password(&conn, &id, &admin).unwrap();
            assert_eq!(rv["password"], "s3cret");
            let dl = crate::vault::delete_dept_vault_item(&conn, &id, &admin).unwrap();
            assert_eq!(dl["status"], "success");
        }
        // license type save/delete
        let mut t = JMap::new();
        t.insert("name".into(), json!("ZZ test"));
        t.insert("alertDays".into(), json!(45));
        let s = save_license_type(&conn, &t, &admin).unwrap();
        assert_eq!(s["status"], "success");
        let del = delete_license_type(&conn, s["id"].as_str().unwrap(), &admin).unwrap();
        assert_eq!(del["status"], "success");
        drop(conn);
        let _ = std::fs::remove_file(&tmp);
    }
}
