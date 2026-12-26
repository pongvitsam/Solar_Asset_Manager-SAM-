//! Port of notifications.go: alert evaluation, notification settings, e-mail (SMTP via lettre)
//! and webhook (ureq) delivery, notification log and the weekly scheduler.
//!
//! Self-contained: the small license/maintenance/settings helpers used by the evaluation are
//! re-implemented here (private) so this module does not depend on other modules' internals.
use crate::auth::{log_audit_record, require_admin_user};
use crate::error::{Res, R};
use crate::state::{App, Ctx};
use crate::util::*;
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

const SETTING_NOTIFY_ENABLED: &str = "notifyEnabled";
const SETTING_NOTIFY_EMAIL_ENABLED: &str = "notifyEmailEnabled";
const SETTING_NOTIFY_WEBHOOK_ENABLED: &str = "notifyWebhookEnabled";
const SETTING_SMTP_HOST: &str = "smtpHost";
const SETTING_SMTP_PORT: &str = "smtpPort";
const SETTING_SMTP_USER: &str = "smtpUser";
const SETTING_SMTP_PASS: &str = "smtpPass";
const SETTING_SMTP_FROM: &str = "smtpFrom";
const SETTING_SMTP_TLS: &str = "smtpTls";
const SETTING_NOTIFY_GLOBAL_EMAILS: &str = "notifyGlobalEmails";
const SETTING_NOTIFY_GLOBAL_WEBHOOK: &str = "notifyGlobalWebhookUrl";
const SETTING_NOTIFY_WEEKLY_WEEKDAY: &str = "notifyWeeklyWeekday";
const SETTING_NOTIFY_WEEKLY_HOUR: &str = "notifyWeeklyHour";
const SETTING_NOTIFY_LAST_WEEKLY_RUN: &str = "notifyLastWeeklyRun";
const SETTING_APP_BASE_URL: &str = "appBaseUrl";

// ------------------------------------------------------------------ schema

/// Notification tables (Go: part of initSchema).
pub fn ensure_schema(conn: &Connection) -> R<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS notification_alerts (
			alert_key TEXT PRIMARY KEY,
			alert_type TEXT NOT NULL,
			dept_id TEXT DEFAULT '',
			title TEXT DEFAULT '',
			summary TEXT DEFAULT '',
			payload_json TEXT DEFAULT '{}',
			status TEXT NOT NULL DEFAULT 'open',
			first_sent_at TEXT DEFAULT '',
			last_sent_at TEXT DEFAULT '',
			next_remind_at TEXT DEFAULT '',
			created_at TEXT DEFAULT '',
			resolved_at TEXT DEFAULT ''
		);
		CREATE TABLE IF NOT EXISTS notification_log (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			sent_at TEXT NOT NULL,
			channel TEXT NOT NULL,
			alert_key TEXT DEFAULT '',
			alert_type TEXT DEFAULT '',
			dept_id TEXT DEFAULT '',
			recipient TEXT DEFAULT '',
			event TEXT DEFAULT '',
			status TEXT NOT NULL DEFAULT 'ok',
			detail TEXT DEFAULT ''
		);",
    )?;
    Ok(())
}

// ------------------------------------------------------------------ types

#[derive(Clone, Debug, Default)]
pub struct NotifySettings {
    pub enabled: bool,
    pub email_enabled: bool,
    pub webhook_enabled: bool,
    pub smtp_host: String,
    pub smtp_port: i64,
    pub smtp_user: String,
    pub smtp_pass: String,
    pub smtp_from: String,
    pub smtp_tls: bool,
    pub global_emails: Vec<String>,
    pub global_webhook: String,
    pub weekly_weekday: i64,
    pub weekly_hour: i64,
    pub app_base_url: String,
}

#[derive(Clone, Debug, Default)]
pub struct DeptNotifyInfo {
    pub id: String,
    pub name: String,
    pub emails: Vec<String>,
    pub webhook_url: String,
    pub contact_email: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EvaluatedAlert {
    pub key: String,
    pub typ: String,
    pub dept_id: String,
    pub dept: String,
    pub title: String,
    pub summary: String,
    /// (label, detail)
    pub items: Vec<(String, String)>,
}

impl EvaluatedAlert {
    fn items_json(&self) -> Value {
        Value::Array(self.items.iter().map(|(l, d)| json!({"label": l, "detail": d})).collect())
    }
}

#[derive(Clone, Debug)]
struct MeterDetail {
    rule_type: String,
    rule_value: i64,
}

#[derive(Clone, Debug, Default)]
pub struct EvalProject {
    pub id: String,
    pub department: String,
    pub department_id: String,
    pub start_date: String,
    pub main_project_name: String,
    pub phase: String,
    pub project_type: String,
    pub project_name: String,
    pub short_name: String,
    pub duration_cycles: String,
    pub duration_years: String,
    pub maint_freq: String,
    pub meter_no: String,
    pub rule_type: String,
    pub rule_value: String,
}

#[derive(Clone, Debug, Default)]
pub struct LicenseRow {
    pub id: String,
    pub project_id: String,
    pub type_id: String,
    pub custom_type_name: String,
    pub license_no: String,
    pub expiry_date: String,
    pub alert_override: Option<i64>,
    pub renewal_status: String,
}

#[derive(Clone, Debug, Default)]
pub struct LicenseType {
    pub id: String,
    pub name: String,
    pub alert_days: i64,
}

// ------------------------------------------------------------------ small helpers

/// Read any SQLite value as a string (Go's database/sql converts ints/floats to string on Scan).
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

/// Go parseIntDefault: n<=0 or parse failure -> default.
fn parse_int_default(s: &str, def: i64) -> i64 {
    match s.trim().parse::<i64>() {
        Ok(n) if n > 0 => n,
        _ => def,
    }
}

fn parse_float_default(s: &str, def: f64) -> f64 {
    let s = s.trim();
    if s.is_empty() {
        return def;
    }
    if let Ok(f) = s.parse::<f64>() {
        return f;
    }
    // Sscanf("%f") accepts a numeric prefix.
    let end = s
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        .last()
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let mut e = end;
    while e > 0 {
        if let Ok(f) = s[..e].parse::<f64>() {
            return f;
        }
        e -= 1;
    }
    def
}

fn read_setting(conn: &Connection, key: &str, fallback: &str) -> String {
    let v: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key=?", params![key], |r| Ok(cs(r, 0)))
        .optional()
        .ok()
        .flatten();
    match v {
        Some(s) if !s.trim().is_empty() => s,
        _ => fallback.to_string(),
    }
}

fn write_setting(conn: &Connection, key: &str, value: &str) -> R<()> {
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn rfc3339_utc(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn rfc3339_local() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// Go parseDateOnlyLicense: "2006-01-02" or RFC3339 (date part).
pub fn parse_date_only(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s.len() == 10 {
        if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            return Some(d);
        }
    }
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.naive_local().date())
}

/// Go time.AddDate(years,0,0): Feb 29 overflows into Mar 1.
fn add_years_go(d: NaiveDate, years: i32) -> NaiveDate {
    let y = d.year() + years;
    NaiveDate::from_ymd_opt(y, d.month(), d.day())
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(y, d.month() + 1, 1).unwrap())
}

fn last_day_of_month(year: i32, month1: u32) -> u32 {
    let (ny, nm) = if month1 == 12 { (year + 1, 1) } else { (year, month1 + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1).unwrap().pred_opt().unwrap().day()
}

pub fn parse_email_list(raw: &str) -> Vec<String> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    for p in raw.split(',') {
        let e = p.trim().to_lowercase();
        if e.is_empty() || seen.contains(&e) || !e.contains('@') {
            continue;
        }
        seen.insert(e.clone());
        out.push(e);
    }
    out
}

pub fn merge_emails(lists: &[&[String]]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for l in lists {
        for e in l.iter() {
            let e = e.trim().to_lowercase();
            if e.is_empty() || seen.contains(&e) {
                continue;
            }
            seen.insert(e.clone());
            out.push(e);
        }
    }
    out
}

pub fn load_notify_settings(conn: &Connection) -> NotifySettings {
    let mut s = NotifySettings {
        enabled: read_setting(conn, SETTING_NOTIFY_ENABLED, "false") == "true",
        email_enabled: read_setting(conn, SETTING_NOTIFY_EMAIL_ENABLED, "true") == "true",
        webhook_enabled: read_setting(conn, SETTING_NOTIFY_WEBHOOK_ENABLED, "true") == "true",
        smtp_host: read_setting(conn, SETTING_SMTP_HOST, "").trim().to_string(),
        smtp_port: parse_int_default(&read_setting(conn, SETTING_SMTP_PORT, "587"), 587),
        smtp_user: read_setting(conn, SETTING_SMTP_USER, "").trim().to_string(),
        smtp_pass: read_setting(conn, SETTING_SMTP_PASS, ""),
        smtp_from: read_setting(conn, SETTING_SMTP_FROM, "").trim().to_string(),
        smtp_tls: read_setting(conn, SETTING_SMTP_TLS, "true") == "true",
        global_emails: vec![],
        global_webhook: read_setting(conn, SETTING_NOTIFY_GLOBAL_WEBHOOK, "").trim().to_string(),
        weekly_weekday: parse_int_default(&read_setting(conn, SETTING_NOTIFY_WEEKLY_WEEKDAY, "1"), 1),
        weekly_hour: parse_int_default(&read_setting(conn, SETTING_NOTIFY_WEEKLY_HOUR, "8"), 8),
        app_base_url: read_setting(conn, SETTING_APP_BASE_URL, "http://localhost:8080").trim().to_string(),
    };
    s.global_emails = parse_email_list(&read_setting(conn, SETTING_NOTIFY_GLOBAL_EMAILS, ""));
    if s.smtp_from.is_empty() {
        s.smtp_from = s.smtp_user.clone();
    }
    if s.weekly_weekday < 0 || s.weekly_weekday > 6 {
        s.weekly_weekday = 1;
    }
    if s.weekly_hour < 0 || s.weekly_hour > 23 {
        s.weekly_hour = 8;
    }
    s
}

fn load_dept_notify_map(conn: &Connection) -> R<HashMap<String, DeptNotifyInfo>> {
    let mut st = conn.prepare("SELECT id, name, COALESCE(contact_email,''), COALESCE(notify_emails,''), COALESCE(notify_webhook_url,'') FROM departments WHERE COALESCE(active,1)=1")?;
    let rows = st.query_map([], |r| Ok((cs(r, 0), cs(r, 1), cs(r, 2), cs(r, 3), cs(r, 4))))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, name, contact_email, notify_emails, webhook) = row?;
        let mut emails = parse_email_list(&notify_emails);
        if emails.is_empty() && !contact_email.trim().is_empty() {
            emails = parse_email_list(&contact_email);
        }
        let info = DeptNotifyInfo { id: id.clone(), name: name.clone(), emails, webhook_url: webhook.trim().to_string(), contact_email };
        out.insert(id, info.clone());
        if !name.is_empty() {
            out.insert(name.trim().to_lowercase(), info);
        }
    }
    Ok(out)
}

fn dept_info_for(map: &HashMap<String, DeptNotifyInfo>, dept_id: &str, dept_name: &str) -> DeptNotifyInfo {
    if !dept_id.is_empty() {
        if let Some(d) = map.get(dept_id) {
            return d.clone();
        }
    }
    let key = dept_name.trim().to_lowercase();
    if let Some(d) = map.get(&key) {
        return d.clone();
    }
    DeptNotifyInfo { name: dept_name.to_string(), ..Default::default() }
}

// ------------------------------------------------------------------ scheduler / triggers

/// Go: triggerNotificationEval — fire-and-forget evaluation in a background thread.
/// Other modules call this after tracking/maintenance/license changes.
pub fn trigger_eval(app: &Arc<App>, trigger: &str) {
    let app = app.clone();
    let trigger = trigger.to_string();
    std::thread::spawn(move || match app.pool.get() {
        Ok(conn) => {
            if let Err(e) = evaluate_and_notify(&conn, &trigger) {
                log::warn!("notification eval ({}): {}", trigger, e);
            }
        }
        Err(e) => log::warn!("notification eval ({}): {}", trigger, e),
    });
}

/// Go: startNotificationScheduler (15 minute ticker; first tick after 15 minutes).
pub fn start_scheduler(app: Arc<App>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(15 * 60));
        match app.pool.get() {
            Ok(conn) => run_weekly_notification_if_due(&conn),
            Err(e) => log::warn!("weekly notification: {}", e),
        }
    });
}

fn run_weekly_notification_if_due(conn: &Connection) {
    let cfg = load_notify_settings(conn);
    if !cfg.enabled {
        return;
    }
    let now = Local::now();
    // Go Weekday(): Sunday=0
    let wd = now.weekday().num_days_from_sunday() as i64;
    let hour = chrono::Timelike::hour(&now) as i64;
    if wd != cfg.weekly_weekday || hour != cfg.weekly_hour {
        return;
    }
    let last = read_setting(conn, SETTING_NOTIFY_LAST_WEEKLY_RUN, "");
    if !last.is_empty() {
        if let Ok(t) = DateTime::parse_from_rfc3339(&last) {
            if t.year() == now.year() && t.ordinal() == now.ordinal() {
                return;
            }
        }
    }
    if let Err(e) = evaluate_and_notify(conn, "weekly") {
        log::warn!("weekly notification: {}", e);
        return;
    }
    let _ = write_setting(conn, SETTING_NOTIFY_LAST_WEEKLY_RUN, &now.format("%Y-%m-%dT%H:%M:%S%:z").to_string());
}

pub fn evaluate_and_notify(conn: &Connection, trigger: &str) -> R<()> {
    let cfg = load_notify_settings(conn);
    if !cfg.enabled {
        return Ok(());
    }
    let alerts = collect_open_alerts(conn)?;
    let dept_map = load_dept_notify_map(conn)?;
    let now = Utc::now();
    let mut active = HashSet::new();
    for al in &alerts {
        active.insert(al.key.clone());
        if let Err(e) = sync_alert_state(conn, al, now, trigger, &cfg, &dept_map) {
            log::warn!("sync alert {}: {}", al.key, e);
        }
    }
    resolve_stale_alerts(conn, &active, now)
}

fn collect_open_alerts(conn: &Connection) -> R<Vec<EvaluatedAlert>> {
    let mut out = vec![];
    out.extend(collect_tracking_alerts(conn)?);
    out.extend(collect_maintenance_alerts(conn)?);
    out.extend(collect_license_alerts(conn)?);
    Ok(out)
}

// ------------------------------------------------------------------ evaluation: data loading

fn load_eval_projects(conn: &Connection) -> R<Vec<EvalProject>> {
    let mut st = conn.prepare("SELECT id, COALESCE(department,''), COALESCE(department_id,''), COALESCE(start_date,''), COALESCE(main_project_name,''), COALESCE(phase,''), COALESCE(project_type,''), COALESCE(project_name,''), COALESCE(short_name,''), COALESCE(duration_cycles,''), COALESCE(duration_years,''), COALESCE(maint_freq,''), COALESCE(meter_no,''), COALESCE(rule_type,'first_day'), COALESCE(rule_value,'0') FROM projects")?;
    let rows = st.query_map([], |r| {
        Ok(EvalProject {
            id: cs(r, 0),
            department: cs(r, 1),
            department_id: cs(r, 2),
            start_date: cs(r, 3),
            main_project_name: cs(r, 4),
            phase: cs(r, 5),
            project_type: cs(r, 6),
            project_name: cs(r, 7),
            short_name: cs(r, 8),
            duration_cycles: cs(r, 9),
            duration_years: cs(r, 10),
            maint_freq: cs(r, 11),
            meter_no: cs(r, 12),
            rule_type: cs(r, 13),
            rule_value: cs(r, 14),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn load_status_map(conn: &Connection) -> R<HashMap<String, String>> {
    let mut st = conn.prepare("SELECT period_key, status FROM statuses")?;
    let rows = st.query_map([], |r| Ok((cs(r, 0), cs(r, 1))))?;
    Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
}

fn load_cycle_overrides(conn: &Connection) -> R<HashMap<String, i64>> {
    let mut st = conn.prepare("SELECT project_id, offset_val FROM cycle_overrides")?;
    let rows = st.query_map([], |r| Ok((cs(r, 0), cs(r, 1).parse::<i64>().unwrap_or(0))))?;
    Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
}

// ------------------------------------------------------------------ evaluation: tracking

fn project_meter_details(p: &EvalProject) -> Vec<MeterDetail> {
    if p.meter_no.trim().is_empty() && p.rule_type.trim().is_empty() {
        return vec![];
    }
    vec![MeterDetail { rule_type: p.rule_type.clone(), rule_value: parse_int_default(&p.rule_value, 0) }]
}

/// Go: calculateBillingCycleGo (targetMonth is 0-based).
fn calculate_billing_cycle(start_date: &str, target_year: i32, target_month: i32, meters: &[MeterDetail]) -> i64 {
    let Some(s) = parse_date_only(start_date) else { return 0 };
    let diff = (target_year as i64 - s.year() as i64) * 12 + (target_month as i64 + 1) - s.month() as i64;
    if meters.is_empty() {
        return if diff > 0 { diff } else { 0 };
    }
    let m = &meters[0];
    let mut cutoff = 1i64;
    match m.rule_type.as_str() {
        "end_minus_x" => cutoff = 30 - m.rule_value,
        "exact_day" => cutoff = m.rule_value,
        _ => {}
    }
    cutoff = cutoff.clamp(1, 31);
    let offset = if cutoff > s.day() as i64 { 1 } else { 0 };
    let cycle = diff + offset;
    if cycle < 0 {
        0
    } else {
        cycle
    }
}

fn inspection_day_for_meter(m: &MeterDetail, last_day: i64) -> i64 {
    let mut d = match m.rule_type.as_str() {
        "first_day" => 1,
        "exact_day" => m.rule_value,
        _ => last_day - m.rule_value,
    };
    if d > last_day {
        d = last_day;
    }
    if d < 1 {
        d = 1;
    }
    d
}

/// Go: resolveTrackingStatusGo (month is 0-based).
fn resolve_tracking_status(status: &str, year: i32, month: i32, day: i64, today: NaiveDate) -> &'static str {
    let mut s = status.trim();
    if s == "เลื่อนการส่ง" || s == "เลื่อน" {
        s = "เสร็จสิ้น";
    }
    if s == "พบปัญหา" {
        return "พบปัญหา";
    }
    if s == "เสร็จสิ้น" {
        return "เสร็จสิ้น";
    }
    let inspection = NaiveDate::from_ymd_opt(year, (month + 1) as u32, 1).and_then(|d| d.checked_add_days(chrono::Days::new((day - 1).max(0) as u64)));
    let before = inspection.map(|i| i < today).unwrap_or(false);
    let past_due = before || year < today.year() || (year == today.year() && month < today.month() as i32 - 1);
    if past_due {
        "เสร็จสิ้น"
    } else {
        "รอนำส่ง"
    }
}

fn collect_tracking_alerts(conn: &Connection) -> R<Vec<EvaluatedAlert>> {
    let projects = load_eval_projects(conn)?;
    let statuses = load_status_map(conn)?;
    let overrides = load_cycle_overrides(conn)?;
    Ok(tracking_alerts_at(&projects, &statuses, &overrides, Local::now().date_naive()))
}

pub fn tracking_alerts_at(projects: &[EvalProject], statuses: &HashMap<String, String>, overrides: &HashMap<String, i64>, today: NaiveDate) -> Vec<EvaluatedAlert> {
    let y = today.year();
    let m = today.month() as i32 - 1;
    let l_d = last_day_of_month(y, today.month()) as i64;
    let today_day = today.day() as i64;
    let mut seen = HashSet::new();
    let mut out = vec![];
    for p in projects {
        let meters = project_meter_details(p);
        if meters.is_empty() || p.start_date.trim().is_empty() {
            continue;
        }
        let c_c = calculate_billing_cycle(&p.start_date, y, m, &meters) + overrides.get(&p.id).copied().unwrap_or(0);
        let mut t_c = parse_int_default(&p.duration_cycles, 0);
        if t_c == 0 {
            let dy = parse_float_default(&p.duration_years, 0.0);
            if dy > 0.0 {
                t_c = (dy * 12.0) as i64;
            }
        }
        if c_c < 1 || c_c > t_c {
            continue;
        }
        for md in &meters {
            let d = inspection_day_for_meter(md, l_d);
            if d > today_day {
                continue;
            }
            let key_check = format!("{}_{}-{}", p.id, y, m + 1);
            let s_v = resolve_tracking_status(statuses.get(&key_check).map(|s| s.as_str()).unwrap_or(""), y, m, d, today);
            if s_v != "รอนำส่ง" && s_v != "พบปัญหา" {
                continue;
            }
            let alert_key = format!("tracking|{}", key_check);
            if !seen.insert(alert_key.clone()) {
                continue;
            }
            let title = if p.short_name.is_empty() { p.project_name.clone() } else { p.short_name.clone() };
            out.push(EvaluatedAlert {
                key: alert_key,
                typ: "tracking".into(),
                dept_id: p.department_id.clone(),
                dept: p.department.clone(),
                title: format!("แจ้งหน่วย: {}", title),
                summary: format!("สถานะ {} · งวด {}/{} · วันตรวจ {}/{}/{}", s_v, c_c, t_c, d, m + 1, y + 543),
                items: vec![(title.clone(), format!("{} · {}", p.department, s_v))],
            });
        }
    }
    out
}

// ------------------------------------------------------------------ evaluation: maintenance

fn is_nationwide_project(p: &EvalProject) -> bool {
    let pt = p.project_type.trim().to_lowercase();
    pt == "nationwide" || pt.contains("nation")
}

fn maint_group_key(p: &EvalProject) -> String {
    if is_nationwide_project(p) {
        format!("NW::{}::{}", p.main_project_name.trim(), p.phase.trim())
    } else {
        format!("INDIV::{}", p.id)
    }
}

fn collect_maintenance_alerts(conn: &Connection) -> R<Vec<EvaluatedAlert>> {
    let projects = load_eval_projects(conn)?;
    let mut st = conn.prepare("SELECT project_id,scheduled_date,actual_date FROM maintenance")?;
    let rows = st.query_map([], |r| Ok((cs(r, 0), cs(r, 1), cs(r, 2))))?;
    let maint: Vec<(String, String, String)> = rows.collect::<Result<_, _>>()?;
    Ok(maintenance_alerts_at(&projects, &maint, Local::now().date_naive()))
}

/// `maint` rows: (project_id, scheduled_date, actual_date)
pub fn maintenance_alerts_at(projects: &[EvalProject], maint: &[(String, String, String)], today: NaiveDate) -> Vec<EvaluatedAlert> {
    struct Group {
        dept: String,
        dept_id: String,
        title: String,
        projects: Vec<EvalProject>,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for p in projects {
        let gk = maint_group_key(p);
        let g = groups.entry(gk).or_insert_with(|| Group { dept: String::new(), dept_id: String::new(), title: String::new(), projects: vec![] });
        g.dept = p.department.clone();
        g.dept_id = p.department_id.clone();
        if g.title.is_empty() {
            if is_nationwide_project(p) {
                g.title = p.main_project_name.trim().to_string();
                if !p.phase.is_empty() {
                    g.title.push(' ');
                    g.title.push_str(&p.phase);
                }
            } else {
                g.title = if p.short_name.is_empty() { p.project_name.clone() } else { p.short_name.clone() };
            }
        }
        g.projects.push(p.clone());
    }
    let mut out = vec![];
    for (gk, g) in &groups {
        if g.projects.is_empty() {
            continue;
        }
        let p0 = &g.projects[0];
        let mut freq = parse_int_default(&p0.maint_freq, 2);
        if freq < 1 {
            freq = 2;
        }
        let Some(start_d) = parse_date_only(&p0.start_date) else { continue };
        let target_ids: HashSet<&str> = g.projects.iter().map(|p| p.id.as_str()).collect();
        let mut total = 0i64;
        let mut this_year = 0i64;
        let mut months_since = (today.year() as i64 - start_d.year() as i64) * 12 + today.month() as i64 - start_d.month() as i64;
        if today.day() < start_d.day() {
            months_since -= 1;
        }
        if months_since < 0 {
            months_since = 0;
        }
        let idx = months_since / 12;
        let year_start = add_years_go(start_d, idx as i32);
        let year_end = add_years_go(year_start, 1).pred_opt().unwrap();
        for (pid, sched, actual) in maint {
            if !target_ids.contains(pid.trim()) {
                continue;
            }
            let mut ad = actual.trim();
            if ad.is_empty() {
                ad = sched.trim();
            }
            let Some(md) = parse_date_only(ad) else { continue };
            total += 1;
            if md >= year_start && md <= year_end {
                this_year += 1;
            }
        }
        let backlog = (idx * freq - (total - this_year)).max(0);
        if backlog <= 0 {
            continue;
        }
        out.push(EvaluatedAlert {
            key: format!("maint|{}", gk),
            typ: "maintenance".into(),
            dept_id: g.dept_id.clone(),
            dept: g.dept.clone(),
            title: format!("บำรุงรักษาค้าง: {}", g.title),
            summary: format!("ค้าง {} รอบ · ความถี่ {} ครั้ง/ปี", backlog, freq),
            items: vec![(g.title.clone(), format!("ค้าง {} รอบ", backlog))],
        });
    }
    out
}

// ------------------------------------------------------------------ evaluation: licenses

fn days_until_expiry(expiry: &str, today: NaiveDate) -> i64 {
    match parse_date_only(expiry) {
        Some(e) => (e - today).num_days(),
        None => 99999,
    }
}

fn license_alert_days(lic: &LicenseRow, types: &HashMap<String, LicenseType>) -> i64 {
    if let Some(n) = lic.alert_override {
        if n > 0 {
            return n;
        }
    }
    if let Some(t) = types.get(lic.type_id.trim()) {
        if t.alert_days > 0 {
            return t.alert_days;
        }
    }
    90
}

fn license_status(lic: &LicenseRow, types: &HashMap<String, LicenseType>, today: NaiveDate) -> &'static str {
    let days = days_until_expiry(&lic.expiry_date, today);
    if days == 99999 {
        return "unknown";
    }
    if days < 0 {
        return "expired";
    }
    if days <= license_alert_days(lic, types) {
        return "alert";
    }
    "ok"
}

/// `hist`: renewed_at strings, newest first.
fn should_suppress_license_alert(lic: &LicenseRow, types: &HashMap<String, LicenseType>, hist: &[String], now: NaiveDateTime) -> bool {
    let today = now.date();
    let days = days_until_expiry(&lic.expiry_date, today);
    let alert_days = license_alert_days(lic, types);
    if days < 0 || days <= alert_days {
        return false;
    }
    if let Some(last) = hist.first() {
        let r = last.trim();
        if r.len() >= 10 && r.is_char_boundary(10) {
            if let Some(renew_at) = parse_date_only(&r[..10]) {
                let since = now - renew_at.and_hms_opt(0, 0, 0).unwrap();
                if since < chrono::Duration::days(14) {
                    return true;
                }
            }
        }
    }
    lic.renewal_status.trim() == "renewed" && days >= 0 && days > alert_days
}

fn collect_license_alerts(conn: &Connection) -> R<Vec<EvaluatedAlert>> {
    let mut st = conn.prepare("SELECT id,project_id,license_type_id,custom_type_name,license_no,expiry_date,alert_days_override,renewal_status FROM project_licenses ORDER BY expiry_date ASC")?;
    let licenses: Vec<LicenseRow> = st
        .query_map([], |r| {
            Ok(LicenseRow {
                id: cs(r, 0),
                project_id: cs(r, 1),
                type_id: cs(r, 2),
                custom_type_name: cs(r, 3),
                license_no: cs(r, 4),
                expiry_date: cs(r, 5),
                alert_override: r.get::<_, Option<i64>>(6).ok().flatten(),
                renewal_status: cs(r, 7),
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut st = conn.prepare("SELECT id,name,alert_days FROM license_types WHERE active=1 ORDER BY sort_order ASC, name ASC")?;
    let types: Vec<LicenseType> = st
        .query_map([], |r| Ok(LicenseType { id: cs(r, 0), name: cs(r, 1), alert_days: cs(r, 2).parse().unwrap_or(0) }))?
        .collect::<Result<_, _>>()?;
    let mut st = conn.prepare("SELECT license_id, renewed_at FROM project_license_history ORDER BY renewed_at DESC")?;
    let hist_rows: Vec<(String, String)> = st.query_map([], |r| Ok((cs(r, 0), cs(r, 1))))?.collect::<Result<_, _>>()?;
    let mut hist: HashMap<String, Vec<String>> = HashMap::new();
    for (lid, at) in hist_rows {
        hist.entry(lid.trim().to_string()).or_default().push(at);
    }
    let projects = load_eval_projects(conn).unwrap_or_default();
    Ok(license_alerts_at(&licenses, &types, &hist, &projects, Utc::now().naive_utc()))
}

pub fn license_alerts_at(licenses: &[LicenseRow], types: &[LicenseType], hist: &HashMap<String, Vec<String>>, projects: &[EvalProject], now: NaiveDateTime) -> Vec<EvaluatedAlert> {
    let type_map: HashMap<String, LicenseType> = types.iter().map(|t| (t.id.trim().to_string(), t.clone())).collect();
    let proj_by_id: HashMap<&str, &EvalProject> = projects.iter().map(|p| (p.id.as_str(), p)).collect();
    let today = now.date();
    let empty: Vec<String> = vec![];
    let mut out = vec![];
    for lic in licenses {
        let st = license_status(lic, &type_map, today);
        if st != "alert" && st != "expired" {
            continue;
        }
        let lid = lic.id.trim().to_string();
        if should_suppress_license_alert(lic, &type_map, hist.get(&lid).unwrap_or(&empty), now) {
            continue;
        }
        let p = proj_by_id.get(lic.project_id.trim()).copied();
        let (dept, dept_id) = p.map(|p| (p.department.clone(), p.department_id.clone())).unwrap_or_default();
        let mut type_name = type_map.get(lic.type_id.trim()).map(|t| t.name.clone()).unwrap_or_default();
        if type_name.is_empty() {
            type_name = lic.custom_type_name.clone();
        }
        let days = days_until_expiry(&lic.expiry_date, today);
        let days_txt = if days < 0 { "หมดแล้ว".to_string() } else { format!("{} วัน", days) };
        out.push(EvaluatedAlert {
            key: format!("license|{}", lid),
            typ: "license".into(),
            dept_id,
            dept,
            title: format!("ใบอนุญาต: {}", type_name),
            summary: format!("หมดอายุ {} · เหลือ {}", lic.expiry_date, days_txt),
            items: vec![(type_name.clone(), format!("เลขที่ {} · {}", lic.license_no, days_txt))],
        });
    }
    out
}

// ------------------------------------------------------------------ alert state

fn sync_alert_state(conn: &Connection, al: &EvaluatedAlert, now: DateTime<Utc>, trigger: &str, cfg: &NotifySettings, dept_map: &HashMap<String, DeptNotifyInfo>) -> R<()> {
    let payload = al.items_json().to_string();
    let row: Option<(String, String, String, String, String, String)> = conn
        .query_row(
            "SELECT status, COALESCE(first_sent_at,''), COALESCE(last_sent_at,''), COALESCE(next_remind_at,''), COALESCE(created_at,''), COALESCE(resolved_at,'') FROM notification_alerts WHERE alert_key=?",
            params![al.key],
            |r| Ok((cs(r, 0), cs(r, 1), cs(r, 2), cs(r, 3), cs(r, 4), cs(r, 5))),
        )
        .optional()?;
    let week = rfc3339_utc(now + chrono::Duration::days(7));
    let now_str = rfc3339_utc(now);
    let mut should_send = false;
    let mut event = "alert_new";
    let (mut first_sent, mut last_sent, mut next_remind, mut created_at);
    match row {
        None => {
            should_send = true;
            first_sent = String::new();
            last_sent = String::new();
            next_remind = week.clone();
            created_at = now_str.clone();
        }
        Some((status, f, l, n, c, _resolved)) => {
            first_sent = f;
            last_sent = l;
            next_remind = n;
            created_at = c;
            if status == "resolved" {
                should_send = true;
                event = "status_changed";
                next_remind = week.clone();
            } else if trigger == "weekly" || (!next_remind.is_empty() && rfc3339_before_eq(&next_remind, now)) {
                should_send = true;
                event = "weekly_reminder";
                next_remind = week.clone();
            } else {
                let _ = conn.execute(
                    "UPDATE notification_alerts SET alert_type=?, dept_id=?, title=?, summary=?, payload_json=?, status='open' WHERE alert_key=?",
                    params![al.typ, al.dept_id, al.title, al.summary, payload, al.key],
                );
                return Ok(());
            }
        }
    }
    let _ = &mut created_at;
    if should_send {
        let dept = dept_info_for(dept_map, &al.dept_id, &al.dept);
        if let Err(e) = dispatch_alert_notification(conn, cfg, &dept, al, event) {
            log::warn!("dispatch {}: {}", al.key, e);
        }
        if first_sent.is_empty() {
            first_sent = now_str.clone();
        }
        last_sent = now_str.clone();
    }
    conn.execute(
        "INSERT INTO notification_alerts(alert_key,alert_type,dept_id,title,summary,payload_json,status,first_sent_at,last_sent_at,next_remind_at,created_at,resolved_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)
		ON CONFLICT(alert_key) DO UPDATE SET alert_type=excluded.alert_type, dept_id=excluded.dept_id, title=excluded.title, summary=excluded.summary, payload_json=excluded.payload_json, status='open', first_sent_at=CASE WHEN notification_alerts.first_sent_at='' OR notification_alerts.first_sent_at IS NULL THEN excluded.first_sent_at ELSE notification_alerts.first_sent_at END, last_sent_at=excluded.last_sent_at, next_remind_at=excluded.next_remind_at, resolved_at=''",
        params![al.key, al.typ, al.dept_id, al.title, al.summary, payload, "open", first_sent, last_sent, next_remind, created_at, ""],
    )?;
    Ok(())
}

fn rfc3339_before_eq(ts: &str, now: DateTime<Utc>) -> bool {
    match DateTime::parse_from_rfc3339(ts) {
        Ok(t) => t.with_timezone(&Utc) <= now,
        Err(_) => false,
    }
}

fn resolve_stale_alerts(conn: &Connection, active: &HashSet<String>, now: DateTime<Utc>) -> R<()> {
    let keys: Vec<String> = {
        let mut st = conn.prepare("SELECT alert_key FROM notification_alerts WHERE status='open'")?;
        let rows = st.query_map([], |r| cs_ok(r, 0))?;
        rows.collect::<Result<_, _>>()?
    };
    for key in keys {
        if active.contains(&key) {
            continue;
        }
        conn.execute("UPDATE notification_alerts SET status='resolved', resolved_at=? WHERE alert_key=?", params![rfc3339_utc(now), key])?;
    }
    Ok(())
}

fn cs_ok(r: &Row, i: usize) -> rusqlite::Result<String> {
    Ok(cs(r, i))
}

// ------------------------------------------------------------------ delivery

fn dispatch_alert_notification(conn: &Connection, cfg: &NotifySettings, dept: &DeptNotifyInfo, al: &EvaluatedAlert, event: &str) -> R<()> {
    let emails = merge_emails(&[&cfg.global_emails, &dept.emails]);
    let mut webhooks: Vec<String> = vec![];
    if cfg.webhook_enabled && !cfg.global_webhook.is_empty() {
        webhooks.push(cfg.global_webhook.clone());
    }
    if cfg.webhook_enabled && !dept.webhook_url.is_empty() && dept.webhook_url != cfg.global_webhook {
        webhooks.push(dept.webhook_url.clone());
    }
    if emails.is_empty() && webhooks.is_empty() {
        log_notification(conn, "skip", &al.key, &al.typ, &al.dept_id, "", event, "warn", "no recipients configured");
        return Ok(());
    }
    let subject = if event == "weekly_reminder" { format!("[เตือนซ้ำ] {}", al.title) } else { al.title.clone() };
    let mut body = format!("{}\n\n", al.summary);
    for (label, detail) in &al.items {
        body.push_str("- ");
        body.push_str(label);
        if !detail.is_empty() {
            body.push_str(": ");
            body.push_str(detail);
        }
        body.push('\n');
    }
    if !cfg.app_base_url.is_empty() {
        body.push_str(&format!("\nเปิดระบบ: {}\n", cfg.app_base_url));
    }
    let mut last_err: Option<String> = None;
    if cfg.email_enabled && !emails.is_empty() && !cfg.smtp_host.is_empty() {
        let rcpt = emails.join(",");
        match send_notification_email(cfg, &emails, &subject, &body) {
            Err(e) => {
                log_notification(conn, "email", &al.key, &al.typ, &al.dept_id, &rcpt, event, "error", &e);
                last_err = Some(e);
            }
            Ok(()) => log_notification(conn, "email", &al.key, &al.typ, &al.dept_id, &rcpt, event, "ok", &subject),
        }
    }
    for wh in &webhooks {
        let payload = json!({
            "source": "pea-nexus-portable",
            "event": event,
            "type": al.typ,
            "dept": dept.name,
            "deptId": al.dept_id,
            "title": al.title,
            "message": al.summary,
            "items": al.items_json(),
            "appUrl": cfg.app_base_url,
            "sentAt": rfc3339_local(),
        });
        match send_notification_webhook(wh, &payload) {
            Err(e) => {
                log_notification(conn, "webhook", &al.key, &al.typ, &al.dept_id, wh, event, "error", &e);
                last_err = Some(e);
            }
            Ok(()) => log_notification(conn, "webhook", &al.key, &al.typ, &al.dept_id, wh, event, "ok", &al.title),
        }
    }
    match last_err {
        Some(e) => Err(e.into()),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn log_notification(conn: &Connection, channel: &str, alert_key: &str, alert_type: &str, dept_id: &str, recipient: &str, event: &str, status: &str, detail: &str) {
    let _ = conn.execute(
        "INSERT INTO notification_log(sent_at,channel,alert_key,alert_type,dept_id,recipient,event,status,detail) VALUES(?,?,?,?,?,?,?,?,?)",
        params![rfc3339_local(), channel, alert_key, alert_type, dept_id, recipient, event, status, detail],
    );
}

fn send_notification_email(cfg: &NotifySettings, to: &[String], subject: &str, body: &str) -> Result<(), String> {
    use lettre::message::{header::ContentType, Mailbox};
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::{Message, SmtpTransport, Transport};

    if cfg.smtp_host.is_empty() || to.is_empty() {
        return Err("smtp not configured".into());
    }
    let from = if cfg.smtp_from.is_empty() { cfg.smtp_user.clone() } else { cfg.smtp_from.clone() };
    let from_mb: Mailbox = from.parse().map_err(|e| format!("invalid From address {:?}: {}", from, e))?;
    let mut mb = Message::builder().from(from_mb).subject(subject);
    for t in to {
        let r: Mailbox = t.parse().map_err(|e| format!("invalid recipient {:?}: {}", t, e))?;
        mb = mb.to(r);
    }
    let msg = mb.header(ContentType::TEXT_PLAIN).body(body.to_string()).map_err(|e| e.to_string())?;
    let params = TlsParameters::new(cfg.smtp_host.clone()).map_err(|e| e.to_string())?;
    // Go: smtpTls=true -> implicit TLS (tls.Dial); false -> smtp.SendMail (STARTTLS when offered).
    let tls = if cfg.smtp_tls { Tls::Wrapper(params) } else { Tls::Opportunistic(params) };
    let mut b = SmtpTransport::builder_dangerous(cfg.smtp_host.clone()).port(cfg.smtp_port as u16).tls(tls).timeout(Some(Duration::from_secs(30)));
    if !cfg.smtp_user.is_empty() {
        b = b.credentials(Credentials::new(cfg.smtp_user.clone(), cfg.smtp_pass.clone()));
    }
    b.build().send(&msg).map(|_| ()).map_err(|e| e.to_string())
}

fn send_notification_webhook(url: &str, payload: &Value) -> Result<(), String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent.post(url).header("Content-Type", "application/json").send(body).map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    if status >= 300 {
        let text = resp.body_mut().with_config().limit(512).read_to_string().unwrap_or_default();
        return Err(format!("webhook HTTP {}: {}", status, text.trim()));
    }
    Ok(())
}

// ------------------------------------------------------------------ RPC

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    match method {
        "getNotificationSettings" => Some(get_notification_settings(ctx, &arg_str(args, 0))),
        "updateNotificationSettings" => Some(update_notification_settings(ctx, &arg_map(args, 0), &arg_str(args, 1))),
        "sendTestNotification" => Some(send_test_notification(ctx, &arg_str(args, 0))),
        "runNotificationCheckNow" => Some(run_notification_check_now(ctx, &arg_str(args, 0))),
        "listNotificationLog" => Some(list_notification_log(ctx, &arg_str(args, 0), &arg_map(args, 1))),
        _ => None,
    }
}

fn get_notification_settings(ctx: &Ctx, user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user)? {
        return Ok(d);
    }
    let cfg = load_notify_settings(&conn);
    Ok(json!({
        "status": "success",
        "enabled": cfg.enabled, "emailEnabled": cfg.email_enabled, "webhookEnabled": cfg.webhook_enabled,
        "smtpHost": cfg.smtp_host, "smtpPort": cfg.smtp_port, "smtpUser": cfg.smtp_user,
        "smtpPassSet": !cfg.smtp_pass.is_empty(), "smtpFrom": cfg.smtp_from, "smtpTls": cfg.smtp_tls,
        "globalEmails": cfg.global_emails.join(", "),
        "globalWebhookUrl": cfg.global_webhook,
        "weeklyWeekday": cfg.weekly_weekday, "weeklyHour": cfg.weekly_hour,
        "appBaseUrl": cfg.app_base_url,
        "lastWeeklyRun": read_setting(&conn, SETTING_NOTIFY_LAST_WEEKLY_RUN, ""),
    }))
}

fn update_notification_settings(ctx: &Ctx, data: &JMap, user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user)? {
        return Ok(d);
    }
    let set_bool = |key: &str, v: &Value| {
        let b = match v {
            Value::Bool(b) => *b,
            o => to_string(o).trim().eq_ignore_ascii_case("true"),
        };
        let _ = write_setting(&conn, key, if b { "true" } else { "false" });
    };
    if let Some(v) = data.get("enabled") {
        set_bool(SETTING_NOTIFY_ENABLED, v);
    }
    if let Some(v) = data.get("emailEnabled") {
        set_bool(SETTING_NOTIFY_EMAIL_ENABLED, v);
    }
    if let Some(v) = data.get("webhookEnabled") {
        set_bool(SETTING_NOTIFY_WEBHOOK_ENABLED, v);
    }
    if let Some(v) = data.get("smtpTls") {
        set_bool(SETTING_SMTP_TLS, v);
    }
    let str_fields = [
        ("smtpHost", SETTING_SMTP_HOST),
        ("smtpUser", SETTING_SMTP_USER),
        ("smtpFrom", SETTING_SMTP_FROM),
        ("globalEmails", SETTING_NOTIFY_GLOBAL_EMAILS),
        ("globalWebhookUrl", SETTING_NOTIFY_GLOBAL_WEBHOOK),
        ("appBaseUrl", SETTING_APP_BASE_URL),
    ];
    for (k, sk) in str_fields {
        if let Some(v) = data.get(k) {
            let _ = write_setting(&conn, sk, to_string(v).trim());
        }
    }
    if let Some(v) = data.get("smtpPort") {
        let port = parse_int_default(&to_string(v), 587);
        let _ = write_setting(&conn, SETTING_SMTP_PORT, &port.to_string());
    }
    if let Some(v) = data.get("smtpPass") {
        let pass = to_string(v);
        if !pass.trim().is_empty() {
            let _ = write_setting(&conn, SETTING_SMTP_PASS, &pass);
        }
    }
    if let Some(v) = data.get("weeklyWeekday") {
        let mut wd = parse_int_default(&to_string(v), 1);
        if !(0..=6).contains(&wd) {
            wd = 1;
        }
        let _ = write_setting(&conn, SETTING_NOTIFY_WEEKLY_WEEKDAY, &wd.to_string());
    }
    if let Some(v) = data.get("weeklyHour") {
        let mut h = parse_int_default(&to_string(v), 8);
        if !(0..=23).contains(&h) {
            h = 8;
        }
        let _ = write_setting(&conn, SETTING_NOTIFY_WEEKLY_HOUR, &h.to_string());
    }
    log_audit_record(&conn, user, "SETTINGS", "notification", "UPDATE", "notification settings updated");
    Ok(ok_status())
}

fn send_test_notification(ctx: &Ctx, user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user)? {
        return Ok(d);
    }
    let cfg = load_notify_settings(&conn);
    let al = EvaluatedAlert {
        key: format!("test|{}", Local::now().format("%Y%m%d%H%M%S")),
        typ: "test".into(),
        dept: "ระบบ".into(),
        title: "ทดสอบแจ้งเตือน PEA NEXUS".into(),
        summary: "นี่คือข้อความทดสอบจาก Portable server".into(),
        items: vec![("ทดสอบ".into(), "Email + Webhook".into())],
        ..Default::default()
    };
    let dept = DeptNotifyInfo { name: "ระบบ".into(), emails: cfg.global_emails.clone(), webhook_url: cfg.global_webhook.clone(), ..Default::default() };
    if let Err(e) = dispatch_alert_notification(&conn, &cfg, &dept, &al, "test") {
        return Ok(denied(&e.0));
    }
    Ok(json!({"status": "success", "message": "ส่งทดสอบแล้ว"}))
}

fn run_notification_check_now(ctx: &Ctx, user: &str) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user)? {
        return Ok(d);
    }
    if let Err(e) = evaluate_and_notify(&conn, "manual") {
        return Ok(denied(&e.0));
    }
    Ok(json!({"status": "success", "message": "ตรวจสอบและส่งแจ้งเตือนแล้ว"}))
}

fn list_notification_log(ctx: &Ctx, user: &str, opts: &JMap) -> Res {
    let conn = ctx.db()?;
    if let Err(d) = require_admin_user(ctx, &conn, user)? {
        return Ok(d);
    }
    let mut limit = parse_int_default(&opts.get("limit").map(to_string).unwrap_or_default(), 50);
    if limit > 200 {
        limit = 200;
    }
    let mut st = conn.prepare("SELECT sent_at,channel,alert_key,alert_type,dept_id,recipient,event,status,detail FROM notification_log ORDER BY id DESC LIMIT ?")?;
    let rows = st.query_map(params![limit], |r| {
        Ok(json!({
            "SentAt": cs(r, 0), "Channel": cs(r, 1), "AlertKey": cs(r, 2), "AlertType": cs(r, 3),
            "DeptID": cs(r, 4), "Recipient": cs(r, 5), "Event": cs(r, 6), "Status": cs(r, 7), "Detail": cs(r, 8),
        }))
    })?;
    let items: Vec<Value> = rows.collect::<Result<_, _>>()?;
    // Go: nil slice marshals to null when empty.
    let items = if items.is_empty() { Value::Null } else { Value::Array(items) };
    Ok(json!({"status": "success", "items": items}))
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn proj(id: &str) -> EvalProject {
        EvalProject {
            id: id.into(),
            department: "D1".into(),
            department_id: "DEP1".into(),
            start_date: "2024-01-10".into(),
            short_name: "Solar A".into(),
            duration_cycles: "12".into(),
            meter_no: "M1".into(),
            rule_type: "first_day".into(),
            rule_value: "0".into(),
            maint_freq: "2".into(),
            ..Default::default()
        }
    }

    #[test]
    fn email_lists() {
        assert_eq!(parse_email_list(" A@x.com, b@y.com,a@x.com,bad, "), vec!["a@x.com", "b@y.com"]);
        let a = vec!["a@x.com".to_string()];
        let b = vec!["A@x.com".to_string(), "c@z.com".to_string()];
        assert_eq!(merge_emails(&[&a, &b]), vec!["a@x.com", "c@z.com"]);
    }

    #[test]
    fn int_default_quirk() {
        assert_eq!(parse_int_default("0", 1), 1);
        assert_eq!(parse_int_default(" 25 ", 587), 25);
        assert_eq!(parse_int_default("x", 8), 8);
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date_only("2024-02-29"), Some(d(2024, 2, 29)));
        assert_eq!(parse_date_only("2024-02-29T10:00:00+07:00"), Some(d(2024, 2, 29)));
        assert_eq!(parse_date_only("garbage"), None);
        assert_eq!(add_years_go(d(2024, 2, 29), 1), d(2025, 3, 1));
        assert_eq!(last_day_of_month(2024, 2), 29);
        assert_eq!(last_day_of_month(2024, 12), 31);
    }

    #[test]
    fn billing_cycle() {
        let m = vec![MeterDetail { rule_type: "first_day".into(), rule_value: 0 }];
        // start 2024-01-10, target Mar 2024 (month idx 2): diff=2, cutoff 1 <= 10 -> 2
        assert_eq!(calculate_billing_cycle("2024-01-10", 2024, 2, &m), 2);
        let m2 = vec![MeterDetail { rule_type: "exact_day".into(), rule_value: 20 }];
        assert_eq!(calculate_billing_cycle("2024-01-10", 2024, 2, &m2), 3);
        assert_eq!(calculate_billing_cycle("2024-01-10", 2024, 2, &[]), 2);
        assert_eq!(calculate_billing_cycle("", 2024, 2, &m), 0);
    }

    #[test]
    fn tracking_alert_pending_today() {
        // today = 2024-03-15 -> cycle 2, inspection day 1 <= 15, no status -> pending (not past due? March 1 < today => past due => done)
        let p = proj("P1");
        let out = tracking_alerts_at(&[p.clone()], &HashMap::new(), &HashMap::new(), d(2024, 3, 15));
        // inspection date (Mar 1) is before today -> auto "เสร็จสิ้น" -> no alert
        assert!(out.is_empty());
        // today == inspection day -> still pending
        let out = tracking_alerts_at(&[p.clone()], &HashMap::new(), &HashMap::new(), d(2024, 3, 1));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, "tracking|P1_2024-3");
        assert_eq!(out[0].title, "แจ้งหน่วย: Solar A");
        assert_eq!(out[0].summary, "สถานะ รอนำส่ง · งวด 2/12 · วันตรวจ 1/3/2567");
        // problem status always alerts
        let mut st = HashMap::new();
        st.insert("P1_2024-3".to_string(), "พบปัญหา".to_string());
        let out = tracking_alerts_at(&[p.clone()], &st, &HashMap::new(), d(2024, 3, 15));
        assert_eq!(out.len(), 1);
        assert!(out[0].summary.starts_with("สถานะ พบปัญหา"));
        // done status: none
        st.insert("P1_2024-3".to_string(), "เลื่อน".to_string());
        assert!(tracking_alerts_at(&[p], &st, &HashMap::new(), d(2024, 3, 1)).is_empty());
    }

    #[test]
    fn tracking_out_of_range() {
        let mut p = proj("P1");
        p.duration_cycles = "1".into();
        assert!(tracking_alerts_at(&[p], &HashMap::new(), &HashMap::new(), d(2024, 3, 1)).is_empty());
    }

    #[test]
    fn maintenance_backlog() {
        let p = proj("P1");
        // start 2024-01-10, today 2026-02-01 -> monthsSince=24 -> idx=2, yearStart=2026-01-10
        // backlog = 2*2 - (total - thisYear); one past visit -> 4-1=3
        let maint = vec![("P1".to_string(), "2024-06-01".to_string(), "2024-06-02".to_string())];
        let out = maintenance_alerts_at(&[p.clone()], &maint, d(2026, 2, 1));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, "maint|INDIV::P1");
        assert_eq!(out[0].summary, "ค้าง 3 รอบ · ความถี่ 2 ครั้ง/ปี");
        // first contract year -> no backlog
        assert!(maintenance_alerts_at(&[p], &[], d(2024, 6, 1)).is_empty());
    }

    #[test]
    fn maintenance_nationwide_grouping() {
        let mut a = proj("A");
        a.project_type = "Nationwide".into();
        a.main_project_name = "Main".into();
        a.phase = "1".into();
        let mut b = a.clone();
        b.id = "B".into();
        let out = maintenance_alerts_at(&[a, b], &[], d(2026, 2, 1));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, "maint|NW::Main::1");
        assert_eq!(out[0].title, "บำรุงรักษาค้าง: Main 1");
    }

    fn lic(id: &str, exp: &str) -> LicenseRow {
        LicenseRow { id: id.into(), project_id: "P1".into(), type_id: "T1".into(), license_no: "L-1".into(), expiry_date: exp.into(), ..Default::default() }
    }

    #[test]
    fn license_alerts() {
        let now = d(2025, 1, 1).and_hms_opt(0, 0, 0).unwrap();
        let types = vec![LicenseType { id: "T1".into(), name: "ใบ ก".into(), alert_days: 30 }];
        let projects = vec![proj("P1")];
        let lics = vec![lic("A", "2025-01-20"), lic("B", "2025-06-01"), lic("C", "2024-12-01"), lic("D", "")];
        let out = license_alerts_at(&lics, &types, &HashMap::new(), &projects, now);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].key, "license|A");
        assert_eq!(out[0].summary, "หมดอายุ 2025-01-20 · เหลือ 19 วัน");
        assert_eq!(out[0].dept, "D1");
        assert_eq!(out[1].key, "license|C");
        assert!(out[1].summary.ends_with("หมดแล้ว"));
        assert_eq!(out[1].items[0].1, "เลขที่ L-1 · หมดแล้ว");
    }

    #[test]
    fn license_suppress_after_renewal() {
        let now = d(2025, 1, 10).and_hms_opt(12, 0, 0).unwrap();
        let types = vec![LicenseType { id: "T1".into(), name: "x".into(), alert_days: 30 }];
        let tm: HashMap<String, LicenseType> = types.iter().map(|t| (t.id.clone(), t.clone())).collect();
        // days to expiry 40 > 30 => not an alert state at all; suppression only matters if status alert,
        // so check the pure function directly.
        let l = lic("A", "2025-02-19");
        assert!(should_suppress_license_alert(&l, &tm, &["2025-01-05T00:00:00Z".to_string()], now));
        assert!(!should_suppress_license_alert(&l, &tm, &["2024-12-01".to_string()], now));
        let mut l2 = l.clone();
        l2.renewal_status = "renewed".into();
        assert!(should_suppress_license_alert(&l2, &tm, &[], now));
        // expired never suppressed
        let l3 = lic("A", "2025-01-01");
        assert!(!should_suppress_license_alert(&l3, &tm, &["2025-01-09".to_string()], now));
    }

    fn temp_db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);").unwrap();
        ensure_schema(&c).unwrap();
        c
    }

    #[test]
    fn settings_defaults_and_roundtrip() {
        let c = temp_db();
        let s = load_notify_settings(&c);
        assert!(!s.enabled && s.email_enabled && s.smtp_tls);
        assert_eq!((s.smtp_port, s.weekly_weekday, s.weekly_hour), (587, 1, 8));
        assert_eq!(s.app_base_url, "http://localhost:8080");
        write_setting(&c, SETTING_NOTIFY_ENABLED, "true").unwrap();
        write_setting(&c, SETTING_SMTP_USER, "u@x.com").unwrap();
        let s = load_notify_settings(&c);
        assert!(s.enabled);
        assert_eq!(s.smtp_from, "u@x.com");
    }

    #[test]
    fn sync_state_lifecycle() {
        let c = temp_db();
        let cfg = NotifySettings { enabled: true, ..Default::default() };
        let al = EvaluatedAlert { key: "k1".into(), typ: "tracking".into(), title: "T".into(), summary: "S".into(), items: vec![("a".into(), "b".into())], ..Default::default() };
        let now = Utc::now();
        let map = HashMap::new();
        sync_alert_state(&c, &al, now, "manual", &cfg, &map).unwrap();
        let (status, first, next): (String, String, String) = c.query_row("SELECT status,first_sent_at,next_remind_at FROM notification_alerts WHERE alert_key='k1'", [], |r| Ok((cs(r, 0), cs(r, 1), cs(r, 2)))).unwrap();
        assert_eq!(status, "open");
        assert!(!first.is_empty() && !next.is_empty());
        // no recipients => skip log entry
        let n: i64 = c.query_row("SELECT COUNT(*) FROM notification_log WHERE channel='skip' AND event='alert_new'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // second sync, not due -> no new log
        sync_alert_state(&c, &al, now, "manual", &cfg, &map).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM notification_log", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // resolve then reopen => status_changed
        resolve_stale_alerts(&c, &HashSet::new(), now).unwrap();
        let st: String = c.query_row("SELECT status FROM notification_alerts", [], |r| r.get(0)).unwrap();
        assert_eq!(st, "resolved");
        sync_alert_state(&c, &al, now, "manual", &cfg, &map).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM notification_log WHERE event='status_changed'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // weekly trigger => reminder
        sync_alert_state(&c, &al, now, "weekly", &cfg, &map).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM notification_log WHERE event='weekly_reminder'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn evaluate_against_copy_of_real_db() {
        let src = std::path::Path::new("../../data.sqlite");
        if !src.exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("notify-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("data.sqlite");
        std::fs::copy(src, &dst).unwrap();
        let c = Connection::open(&dst).unwrap();
        ensure_schema(&c).unwrap();
        write_setting(&c, SETTING_NOTIFY_ENABLED, "true").unwrap();
        let alerts = collect_open_alerts(&c).unwrap();
        eprintln!("real db: {} open alerts", alerts.len());
        evaluate_and_notify(&c, "manual").unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM notification_alerts WHERE status='open'", [], |r| r.get(0)).unwrap();
        assert_eq!(n as usize, alerts.len());
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Go: triggerNotificationEval (fire-and-forget) — adapter taking the request ctx.
pub fn trigger_notification_eval(ctx: &crate::state::Ctx, trigger: &str) {
    trigger_eval(&ctx.app, trigger);
}
