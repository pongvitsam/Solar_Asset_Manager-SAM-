//! รวมข้อมูลจากฐานข้อมูลของเครื่องอื่นเข้าฐานข้อมูลนี้ (แนวเดียวกับ Billing Check)
//! * มีเฉพาะในไฟล์          -> เพิ่ม
//! * มีทั้งสองฝั่งและตรงกัน   -> ไม่ทำอะไร
//! * มีทั้งสองฝั่งแต่ไม่ตรง    -> ผู้ใช้ต้องเลือกก่อนเสมอ
//! * มีเฉพาะในระบบนี้        -> คงไว้ ไม่ลบ
//!
//! ไม่นำเข้าบัญชีผู้ใช้ ตั้งค่าระบบ ประวัติการใช้งาน และการแจ้งเตือน
use crate::auth;
use crate::error::R;
use crate::util::{to_string, JMap};
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{params_from_iter, Connection, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

type Row = BTreeMap<String, Sql>;

struct Table {
    name: &'static str,
    label: &'static str,
    pk: &'static [&'static str],
    /// คอลัมน์เวลาแก้ไข / ผู้แก้ไข (ว่าง = ดูจาก audit_log)
    at: &'static str,
    by: &'static str,
}
const fn t(name: &'static str, label: &'static str, pk: &'static [&'static str], at: &'static str, by: &'static str) -> Table {
    Table { name, label, pk, at, by }
}
/// เรียงให้ตารางที่ถูกอ้างอิงมาก่อน
const TABLES: [Table; 15] = [
    t("departments", "แผนก", &["id"], "", ""),
    t("license_types", "ประเภทใบอนุญาต", &["id"], "", ""),
    t("projects", "โครงการ", &["id"], "", ""),
    t("care_modes", "วิธีแบ่งกลุ่มดูแล", &["phase"], "", ""),
    t("care_owners", "ผู้ดูแลกลุ่ม", &["phase", "care_group"], "", ""),
    t("cycle_overrides", "การปรับรอบบิล", &["project_id"], "last_update", "update_by"),
    t("statuses", "สถานะรายงวด", &["period_key"], "last_updated", ""),
    t("maintenance", "บำรุงรักษา", &["row_id"], "", ""),
    t("maint_workflow", "ขั้นตอนงานบำรุงรักษา", &["workflow_id"], "", ""),
    t("project_licenses", "ใบอนุญาต", &["id"], "updated_at", "updated_by"),
    t("project_license_history", "ประวัติต่อใบอนุญาต", &["id"], "renewed_at", "renewed_by"),
    t("project_incidents", "เหตุการณ์/หนังสือ", &["id"], "updated_at", "updated_by"),
    t("dept_vault", "ข้อมูลแผนก", &["id"], "updated_at", "updated_by"),
    t("project_custom_folders", "โฟลเดอร์ไฟล์", &["id"], "created_at", "created_by"),
    t("project_file_meta", "ไฟล์แนบ", &["id"], "uploaded_at", "uploaded_by"),
];

/// คอลัมน์ที่ระบบจัดการเอง ไม่ใช่ข้อมูลที่ผู้ใช้กรอก จึงไม่นำมาเทียบ
const IGNORE: [&str; 20] = [
    "created_at", "created_by", "updated_at", "updated_by", "last_updated", "last_update", "update_by", "period_ym", "started_at", "started_by",
    "sort_order", "storage_name", "disk_rel_dir", "mime_type", "size_bytes", "uploaded_by", "uploaded_at", "renewed_at", "renewed_by", "maint_row_id",
];
/// คอลัมน์ผู้แก้/เวลาที่ตามไปด้วยเมื่อเลือกใช้ข้อมูลจากไฟล์
const FOLLOW: [&str; 6] = ["updated_at", "updated_by", "last_updated", "last_update", "update_by", "period_ym"];

fn column_label(c: &str) -> &str {
    match c {
        "code" => "รหัส", "name" => "ชื่อ", "short_name" => "ชื่อย่อ", "folder_link" => "ลิงก์โฟลเดอร์", "active" => "ใช้งาน", "notes" | "remarks" | "remark" | "note" => "หมายเหตุ",
        "contact_name" => "ผู้ติดต่อ", "contact_phone" => "โทรศัพท์", "contact_email" => "อีเมล", "contact_line" => "LINE", "notify_emails" => "อีเมลแจ้งเตือน", "notify_webhook_url" => "Webhook แจ้งเตือน",
        "alert_days" | "alert_days_override" => "แจ้งเตือนล่วงหน้า (วัน)", "is_other" => "ประเภทอื่นๆ",
        "company" => "บริษัท", "project_name" => "ชื่อโครงการ", "project_type" => "รูปแบบสัญญา", "main_project_name" => "โครงการหลัก", "phase" => "เฟส", "department_id" | "department" => "แผนก",
        "start_date" => "วันเริ่ม", "kwp" => "kWp", "actual_kwp" => "kWp ติดตั้งจริง", "pea_region" => "เขต กฟภ.", "duration_years" => "อายุ (ปี)", "duration_cycles" => "จำนวนงวด",
        "maint_freq" => "ความถี่บำรุงรักษา", "lat" => "ละติจูด", "lng" => "ลองจิจูด", "meter_no" => "หมายเลขมิเตอร์", "rule_type" => "กติกาวันตัดรอบ", "rule_value" => "ค่าวันตัดรอบ",
        "vendor_contract" => "เลขที่สัญญา PEA-Vendor", "vendor_files" => "ไฟล์สัญญา Vendor", "owner_contract" => "เลขที่สัญญา PEA-Owner", "owner_files" => "ไฟล์สัญญา Owner",
        "default_inspector" => "ผู้ตรวจประจำ", "project_files" => "ไฟล์โครงการ", "trial_period" => "ช่วงทดลอง", "care_group" => "กลุ่มดูแล", "account_no" => "หมายเลขผู้ใช้ไฟ", "address" => "ที่อยู่",
        "mode" => "วิธีแบ่งกลุ่ม", "owner" => "ผู้ดูแล", "offset_val" => "จำนวนที่ปรับ", "cycle_from" => "จากงวด", "cycle_to" => "ถึงงวด",
        "status" => "สถานะ", "inspector" => "ผู้ตรวจ", "exec_checked" => "ผู้บริหารตรวจแล้ว",
        "project_id" => "โครงการ", "visit_no" => "รอบที่", "scheduled_date" => "วันตามแผน", "actual_date" => "วันเข้างานจริง", "actual_date_start" => "วันเริ่มเข้างาน", "recorder_name" => "ผู้บันทึก",
        "files" => "ไฟล์แนบ", "cycle_matched" => "งวดที่ตรง", "site_actual_date" => "วันล้างจริงของสาขา", "site_actual_date_start" => "วันเริ่มล้างของสาขา", "site_remarks" => "หมายเหตุสาขา", "site_recorder" => "ผู้บันทึกสาขา",
        "group_key" => "กลุ่มงาน", "target_project_ids" => "สถานที่ในงาน", "current_step" => "ขั้นปัจจุบัน", "completed_at" => "เสร็จเมื่อ", "letter_no" => "เลขที่หนังสือ", "step_date" => "วันที่", "step_date_start" => "วันเริ่ม", "letters" => "หนังสือ",
        "license_type_id" => "ประเภทใบอนุญาต", "custom_type_name" => "ชื่อประเภท", "license_no" => "เลขที่ใบอนุญาต", "expiry_date" => "วันหมดอายุ", "renewal_status" => "สถานะการต่ออายุ", "license_id" => "ใบอนุญาต",
        "scope_type" | "scope" | "scope_key" => "ขอบเขต", "event_type" => "ประเภทเหตุการณ์", "event_date" => "วันที่เกิดเหตุ", "letter_date" => "วันที่หนังสือ", "case_title" => "เรื่อง", "title" => "หัวข้อ", "description" => "รายละเอียด",
        "party_letters" => "หนังสือแต่ละฝ่าย", "category" | "category_label" => "หมวด", "content" => "เนื้อหา", "url" => "ลิงก์", "username" => "ชื่อผู้ใช้", "password_enc" => "รหัสผ่าน", "tags" => "แท็ก", "is_public" => "เปิดให้ทุกแผนก",
        "display_name" => "ชื่อไฟล์", "context_id" | "folder_id" => "ตำแหน่งไฟล์",
        _ => c,
    }
}

fn text(v: &Sql) -> String {
    match v {
        Sql::Null | Sql::Blob(_) => String::new(),
        Sql::Integer(i) => i.to_string(),
        Sql::Real(f) => f.to_string(),
        Sql::Text(s) => s.trim().to_string(),
    }
}
fn s(r: &Row, c: &str) -> String {
    r.get(c).map(text).unwrap_or_default()
}
fn load(conn: &Connection, sql: &str) -> R<Vec<Row>> {
    let mut st = conn.prepare(sql)?;
    let cols: Vec<String> = st.column_names().iter().map(|c| c.to_string()).collect();
    let mut rows = st.query([])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let mut m = Row::new();
        for (i, c) in cols.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Text(b) => Sql::Text(String::from_utf8_lossy(b).into_owned()),
                other => other.into(),
            };
            m.insert(c.clone(), v);
        }
        out.push(m);
    }
    Ok(out)
}
fn columns(conn: &Connection, table: &str) -> R<Vec<String>> {
    Ok(conn.prepare(&format!("SELECT * FROM {table} LIMIT 0"))?.column_names().iter().map(|c| c.to_string()).collect())
}

/// (ชนิด, รหัส) -> (เวลา, ผู้แก้) ล่าสุด
type Edits = HashMap<(String, String), (String, String)>;
fn last_edits(conn: &Connection) -> R<Edits> {
    let mut out = Edits::new();
    for r in load(conn, "SELECT entity_type,entity_id,timestamp,user_name FROM audit_log WHERE action<>'DELETE' ORDER BY id")? {
        for id in s(&r, "entity_id").split(',') {
            out.insert((s(&r, "entity_type"), id.trim().to_string()), (s(&r, "timestamp"), s(&r, "user_name")));
        }
    }
    Ok(out)
}

struct Side {
    rows: HashMap<&'static str, Vec<Row>>,
    steps: HashMap<String, Vec<Row>>,
    edits: Edits,
}
fn load_side(conn: &Connection) -> R<Side> {
    let mut rows = HashMap::new();
    for t in &TABLES {
        rows.insert(t.name, load(conn, &format!("SELECT * FROM {} ORDER BY rowid", t.name))?);
    }
    let mut steps: HashMap<String, Vec<Row>> = HashMap::new();
    for r in load(conn, "SELECT * FROM maint_workflow_steps ORDER BY workflow_id,step_no")? {
        steps.entry(s(&r, "workflow_id")).or_default().push(r);
    }
    Ok(Side { rows, steps, edits: last_edits(conn)? })
}
impl Side {
    fn edited(&self, t: &Table, r: &Row) -> (String, String) {
        if !t.at.is_empty() {
            return (s(r, t.at), s(r, t.by));
        }
        if t.name == "maint_workflow" {
            let last = self.steps.get(&s(r, "workflow_id")).into_iter().flatten().max_by_key(|x| s(x, "updated_at"));
            return last.map(|x| (s(x, "updated_at"), s(x, "updated_by"))).unwrap_or((s(r, "started_at"), s(r, "started_by")));
        }
        let kind = match t.name {
            "projects" => "PROJECT",
            "maintenance" => "MAINTENANCE",
            _ => return Default::default(),
        };
        self.edits.get(&(kind.to_string(), s(r, t.pk[0]))).cloned().unwrap_or_default()
    }
}

/// โครงการที่ระบบนี้เคยลบไปแล้ว
fn deleted_projects(conn: &Connection) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    for r in load(
        conn,
        "SELECT CASE entity_type WHEN 'PROJECT' THEN entity_id ELSE detail END ids FROM audit_log
         WHERE (entity_type='PROJECT' AND action='DELETE') OR (entity_type='PROJECT_DELETE_REQUEST' AND action='APPROVE')",
    )? {
        out.extend(s(&r, "ids").split(',').map(|x| x.trim().to_string()));
    }
    Ok(out)
}

/// คีย์ที่บอกว่าเป็นรายการเดียวกันแม้รหัสต่างกัน (ใช้เฉพาะเมื่อไม่ซ้ำทั้งสองฝั่ง)
fn natural_keys(table: &str, r: &Row) -> Vec<String> {
    let join = |cols: &[&str]| {
        let v: Vec<String> = cols.iter().map(|c| s(r, c).to_lowercase()).collect();
        if v.iter().any(|x| x.is_empty()) { vec![] } else { vec![v.join("|")] }
    };
    match table {
        "departments" => vec![s(r, "code").to_lowercase(), s(r, "name").to_lowercase()],
        "license_types" => join(&["name"]),
        "maintenance" => join(&["project_id", "visit_no"]),
        "maint_workflow" => join(&["group_key", "visit_no"]),
        "project_licenses" => join(&["project_id", "license_type_id", "license_no"]),
        "project_custom_folders" => join(&["project_id", "name"]),
        _ => vec![],
    }
}

struct Op {
    table: &'static Table,
    row: Row,
    steps: Vec<Row>,
    here: Option<Row>,
    /// None = เพิ่มเลย, Some = ทำเมื่อผู้ใช้เลือก "ไฟล์"
    key: Option<String>,
    /// คอลัมน์ที่ต่างกัน
    changed: Vec<String>,
    /// โครงการของแถวใหม่
    pids: Vec<String>,
    file: Option<PathBuf>,
    title: String,
}

struct Plan {
    ops: Vec<Op>,
    keys: Vec<String>,
    new: usize,
    json: Value,
    /// โครงการที่เคยลบในระบบนี้ -> คีย์คำถาม
    deleted: HashMap<String, String>,
}

fn row_pids(table: &str, r: &Row) -> Vec<String> {
    match table {
        "statuses" => s(r, "period_key").rsplit_once('_').map(|(p, _)| p.to_string()).into_iter().collect(),
        "maint_workflow" => s(r, "target_project_ids").split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => Some(s(r, "project_id")).filter(|x| !x.is_empty()).into_iter().collect(),
    }
}

/// ชื่อสำหรับแสดงผลแทนรหัส
struct Names(HashMap<String, String>);
impl Names {
    fn of(&self, id: &str) -> String {
        self.0.get(id).cloned().unwrap_or_else(|| id.to_string())
    }
    fn show(&self, col: &str, v: &str) -> String {
        if v.is_empty() {
            return "(ว่าง)".into();
        }
        let out = match col {
            "password_enc" => "(ซ่อนไว้)".into(),
            "active" | "exec_checked" | "is_public" | "trial_period" | "is_other" => if v == "0" { "ไม่".into() } else { "ใช่".into() },
            "department_id" | "department" | "license_type_id" | "project_id" => self.of(v),
            "target_project_ids" => v.split(',').map(|x| self.of(x.trim())).collect::<Vec<_>>().join(", "),
            _ => match serde_json::from_str::<Value>(v) {
                Ok(Value::Array(a)) if a.is_empty() => "(ว่าง)".into(),
                Ok(Value::Array(a)) => a
                    .iter()
                    .map(|x| {
                        ["name", "displayName", "DisplayName", "fileName", "letterNo"]
                            .iter()
                            .find_map(|k| x[*k].as_str().filter(|t| !t.is_empty()).map(|t| t.to_string()))
                            .unwrap_or_else(|| x.as_str().map(|t| t.to_string()).unwrap_or_else(|| x.to_string()))
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => v.to_string(),
            },
        };
        if out.chars().count() > 300 { out.chars().take(300).collect::<String>() + "…" } else { out }
    }
    fn title(&self, table: &str, r: &Row) -> String {
        let p = || self.of(&s(r, "project_id"));
        match table {
            "projects" => self.of(&s(r, "id")),
            "departments" | "license_types" => s(r, "name"),
            "care_modes" => s(r, "phase"),
            "care_owners" => format!("{} · {}", s(r, "phase"), s(r, "care_group")),
            "cycle_overrides" => p(),
            "statuses" => match s(r, "period_key").rsplit_once('_') {
                Some((pid, ym)) => format!("{} · งวด {}", self.of(pid), ym),
                None => s(r, "period_key"),
            },
            "maintenance" => format!("{} · รอบที่ {}", p(), s(r, "visit_no")),
            "maint_workflow" => format!("{} · รอบที่ {}", row_pids(table, r).first().map(|x| self.of(x)).unwrap_or_else(|| s(r, "group_key")), s(r, "visit_no")),
            "project_licenses" | "project_license_history" => format!("{} · {} {}", p(), self.of(&s(r, "license_type_id")), s(r, "license_no")),
            "project_incidents" => format!("{} · {}", p(), s(r, "title")),
            "dept_vault" => format!("{} · {}", self.of(&s(r, "department_id")), s(r, "title")),
            "project_custom_folders" => format!("{} · {}", p(), s(r, "name")),
            _ => format!("{} · {}", p(), s(r, "display_name")),
        }
    }
}

fn next_dept_id(used: &HashSet<String>) -> String {
    let max = used.iter().filter_map(|x| x.strip_prefix("DEPT-")?.parse::<u32>().ok()).max().unwrap_or(0);
    format!("DEPT-{:03}", max + 1)
}

fn build_plan(live: &Connection, src: &Connection, src_uploads: Option<&Path>) -> R<Plan> {
    let here = load_side(live)?;
    let mut file = load_side(src)?;
    let deleted_ids = deleted_projects(live)?;
    let here_secret = auth::vault_secret(live)?;
    // ค่าของไฟล์เองมาก่อน VAULT_SECRET ของเครื่องนี้
    let file_secret = load(src, "SELECT value FROM settings WHERE key='VAULT_SECRET'")?.first().map(|r| s(r, "value")).filter(|x| !x.is_empty()).unwrap_or_else(|| here_secret.clone());

    let mut names = HashMap::new();
    let mut maps: HashMap<&str, HashMap<String, String>> = HashMap::new();
    let mut contexts: HashMap<String, String> = HashMap::new();
    let (mut ops, mut keys, mut groups, mut notices) = (vec![], vec![], vec![], vec![]);
    let (mut n_new, mut n_same, mut n_here, mut n_missing) = (0usize, 0usize, 0usize, 0usize);
    let mut deleted: HashMap<String, String> = HashMap::new();
    let mut deleted_children: HashMap<String, usize> = HashMap::new();
    let mut unknown_cols = vec![];

    for t in &TABLES {
        let cols = columns(live, t.name)?;
        for c in columns(src, t.name)? {
            if !cols.contains(&c) {
                unknown_cols.push(format!("{}.{}", t.name, c));
            }
        }
        let mine = &here.rows[t.name];
        let mut incoming = file.rows.remove(t.name).unwrap_or_default();

        // 1) แปลงรหัสอ้างอิงในแถวจากไฟล์ให้เป็นของระบบนี้
        for r in &mut incoming {
            let mut remap = |col: &str, m: Option<&HashMap<String, String>>| {
                if let Some(v) = m.and_then(|m| m.get(&s(r, col))) {
                    r.insert(col.to_string(), Sql::Text(v.clone()));
                }
            };
            match t.name {
                "projects" | "dept_vault" => remap("department_id", maps.get("departments")),
                "maint_workflow" => {
                    remap("department", maps.get("departments"));
                    remap("maint_row_id", maps.get("maintenance"));
                }
                "project_licenses" => remap("license_type_id", maps.get("license_types")),
                "project_license_history" => {
                    remap("license_type_id", maps.get("license_types"));
                    remap("license_id", maps.get("project_licenses"));
                }
                "project_file_meta" => {
                    remap("context_id", Some(&contexts));
                    remap("folder_id", maps.get("project_custom_folders"));
                }
                _ => {}
            }
            if t.name == "dept_vault" {
                let plain = auth::vault_decrypt(&s(r, "password_enc"), &file_secret);
                r.insert("password_enc".into(), Sql::Text(auth::vault_encrypt(&plain, &here_secret)));
            }
        }

        // 2) จับคู่: รหัสเดียวกันก่อน แล้วจึงดูชื่อ/คีย์ที่ไม่ซ้ำ (รหัสแผนกรันเลขเอง จึงเชื่อรหัสอย่างเดียวไม่ได้)
        let pk_of = |r: &Row| t.pk.iter().map(|c| s(r, c)).collect::<Vec<_>>().join("\u{1f}");
        let mut pair: Vec<Option<usize>> = vec![None; incoming.len()];
        let mut claimed: HashSet<usize> = HashSet::new();
        if t.name != "departments" {
            let index: HashMap<String, usize> = mine.iter().enumerate().map(|(i, r)| (pk_of(r), i)).collect();
            for (i, r) in incoming.iter().enumerate() {
                if let Some(&h) = index.get(&pk_of(r)) {
                    if claimed.insert(h) {
                        pair[i] = Some(h);
                    }
                }
            }
        }
        for n in 0..2 {
            let uniq = |rows: Vec<(usize, &Row)>| {
                let mut m: HashMap<String, Option<usize>> = HashMap::new();
                for (i, r) in rows {
                    if let Some(k) = natural_keys(t.name, r).get(n).filter(|k| !k.is_empty()) {
                        m.entry(k.clone()).and_modify(|x| *x = None).or_insert(Some(i));
                    }
                }
                m
            };
            let a = uniq(incoming.iter().enumerate().filter(|(i, _)| pair[*i].is_none()).collect());
            let b = uniq(mine.iter().enumerate().filter(|(i, _)| !claimed.contains(i)).collect());
            for (k, i) in a {
                if let (Some(i), Some(Some(h))) = (i, b.get(&k)) {
                    pair[i] = Some(*h);
                    claimed.insert(*h);
                }
            }
        }

        // 3) กำหนดรหัสปลายทาง
        if t.pk.len() == 1 {
            let col = t.pk[0];
            let mut used: HashSet<String> = mine.iter().map(|r| s(r, col)).collect();
            let map = maps.entry(t.name).or_default();
            for (i, r) in incoming.iter_mut().enumerate() {
                let old = s(r, col);
                let new = match pair[i] {
                    Some(h) => s(&mine[h], col),
                    None if t.name == "departments" && used.contains(&old) => next_dept_id(&used),
                    None => old.clone(),
                };
                used.insert(new.clone());
                if new != old {
                    r.insert(col.to_string(), Sql::Text(new.clone()));
                }
                if matches!(t.name, "maintenance" | "maint_workflow" | "project_licenses") {
                    contexts.insert(old.clone(), new.clone());
                }
                if t.name == "maint_workflow" && new != old {
                    if let Some(mut st) = file.steps.remove(&old) {
                        st.iter_mut().for_each(|x| {
                            x.insert("workflow_id".into(), Sql::Text(new.clone()));
                        });
                        file.steps.insert(new.clone(), st);
                    }
                }
                map.insert(old, new);
            }
        }
        for r in incoming.iter().chain(mine) {
            match t.name {
                "departments" | "license_types" => {
                    names.insert(s(r, "id"), s(r, "name"));
                }
                "projects" => {
                    let n = [s(r, "project_name"), s(r, "short_name"), s(r, "company")].into_iter().find(|x| !x.is_empty()).unwrap_or_else(|| s(r, "id"));
                    let phase = s(r, "phase");
                    names.insert(s(r, "id"), if phase.is_empty() { n } else { format!("{n} ({phase})") });
                }
                _ => {}
            }
        }
        let nm = Names(std::mem::take(&mut names));

        // 4) แยกเป็น เพิ่มใหม่ / ตรงกัน / ต้องเลือก
        let (mut new_titles, mut new_count, mut same, mut conflicts) = (vec![], 0usize, 0usize, vec![]);
        for (i, r) in incoming.into_iter().enumerate() {
            let title = nm.title(t.name, &r);
            let pk = pk_of(&r);
            let steps = if t.name == "maint_workflow" { file.steps.get(&pk).cloned().unwrap_or_default() } else { vec![] };
            let mut op = Op { table: t, row: r, steps, here: None, key: None, changed: vec![], pids: vec![], file: None, title: title.clone() };
            let mut fields: Vec<(String, String, String)> = vec![];
            if let Some(h) = pair[i] {
                let h = &mine[h];
                for c in &cols {
                    let skip = t.pk.contains(&c.as_str()) || IGNORE.contains(&c.as_str()) || !op.row.contains_key(c) || (c == "department" && op.row.contains_key("department_id"));
                    let (a, b) = (s(h, c), s(&op.row, c));
                    let blank = |x: &str| x.is_empty() || x == "[]";
                    if skip || a == b || (blank(&a) && blank(&b)) {
                        continue;
                    }
                    op.changed.push(c.clone());
                    fields.push((column_label(c).to_string(), nm.show(c, &a), nm.show(c, &b)));
                }
                if t.name == "maint_workflow" {
                    let empty = vec![];
                    let hs = here.steps.get(&s(h, "workflow_id")).unwrap_or(&empty);
                    let mut nos: Vec<String> = hs.iter().chain(&op.steps).map(|x| s(x, "step_no")).collect();
                    nos.sort_by_key(|x| x.parse::<i64>().unwrap_or(0));
                    nos.dedup();
                    for no in nos {
                        let get = |v: &[Row], c: &str| v.iter().find(|x| s(x, "step_no") == no).map(|x| s(x, c)).filter(|x| x != "[]").unwrap_or_default();
                        for c in ["letter_no", "step_date_start", "step_date", "note", "remark", "letters", "files"] {
                            let (a, b) = (get(hs, c), get(&op.steps, c));
                            if a != b {
                                fields.push((format!("ขั้นที่ {} {}", no, column_label(c)), nm.show(c, &a), nm.show(c, &b)));
                            }
                        }
                    }
                }
                if fields.is_empty() {
                    same += 1;
                    continue;
                }
                op.here = Some(h.clone());
            } else {
                op.pids = row_pids(t.name, &op.row);
                if t.name == "project_file_meta" {
                    op.file = src_uploads.and_then(|u| crate::files::incoming_file_path(src, u, &pk));
                    if op.file.is_none() {
                        n_missing += 1;
                        continue;
                    }
                }
                if t.name == "projects" && deleted_ids.contains(&pk) {
                    fields.push(("โครงการ".into(), "ลบไปแล้ว".into(), "ยังมีข้อมูล".into()));
                } else if !op.pids.is_empty() && op.pids.iter().all(|p| deleted.contains_key(p)) {
                    *deleted_children.entry(op.pids[0].clone()).or_default() += 1;
                    ops.push(op);
                    continue;
                } else {
                    new_count += 1;
                    if new_titles.len() < 200 {
                        new_titles.push(title);
                    }
                    ops.push(op);
                    continue;
                }
            }
            // คีย์ผูกกับค่าทั้งสองฝั่ง: ถ้าข้อมูลเปลี่ยนระหว่างที่เลือกอยู่ คำตอบเก่าจะใช้ไม่ได้
            let raw: Vec<_> = op.changed.iter().map(|c| (c, op.here.as_ref().map(|h| s(h, c)), s(&op.row, c))).collect();
            let mut hash = Sha256::new();
            hash.update(format!("{}|{}|{:?}|{:?}", t.name, pk, raw, fields).as_bytes());
            let key = hex::encode(&hash.finalize()[..10]);
            if op.here.is_none() {
                deleted.insert(pk, key.clone());
            }
            let (ha, hb) = op.here.as_ref().map(|h| here.edited(t, h)).unwrap_or_default();
            let (fa, fb) = file_edit(&file, t, &op);
            conflicts.push(json!({"key": key, "title": title, "hereAt": ha, "hereBy": hb, "fileAt": fa, "fileBy": fb, "fields": fields}));
            keys.push(key.clone());
            op.key = Some(key);
            ops.push(op);
        }
        names = nm.0;
        let here_only = mine.len() - claimed.len();
        n_new += new_count;
        n_same += same;
        n_here += here_only;
        if new_count + same + here_only + conflicts.len() > 0 {
            groups.push(json!({"label": t.label, "newCount": new_count, "new": new_titles, "same": same, "hereOnly": here_only, "conflicts": conflicts}));
        }
    }
    if n_missing > 0 {
        notices.push(format!("ข้ามไฟล์แนบ {} รายการ เพราะไฟล์ที่อัปโหลดไม่มีตัวไฟล์แนบมาด้วย (ถ้าต้องการ ให้ใช้ไฟล์ \"สำรองเต็ม\")", n_missing));
    }
    for (pid, n) in &deleted_children {
        notices.push(format!("ถ้าเลือกนำโครงการที่ลบไปแล้วกลับมา \"{}\" จะได้ข้อมูลย่อยกลับมาด้วย {} รายการ", Names(names.clone()).of(pid), n));
    }
    if !unknown_cols.is_empty() {
        notices.push(format!("ไฟล์มีช่องข้อมูลที่รุ่นนี้ไม่รู้จัก จะไม่ถูกนำเข้า: {}", unknown_cols.join(", ")));
    }
    let json = json!({
        "status": "success", "groups": groups, "notices": notices,
        "totals": {"new": n_new, "conflicts": keys.len(), "same": n_same, "hereOnly": n_here},
    });
    Ok(Plan { ops, keys, new: n_new, json, deleted })
}

fn file_edit(file: &Side, t: &Table, op: &Op) -> (String, String) {
    if t.name == "maint_workflow" {
        if let Some(x) = op.steps.iter().max_by_key(|x| s(x, "updated_at")) {
            return (s(x, "updated_at"), s(x, "updated_by"));
        }
    }
    file.edited(t, &op.row)
}

fn insert(conn: &Connection, table: &str, cols: &[String], r: &Row) -> R<()> {
    let used: Vec<&String> = cols.iter().filter(|c| r.contains_key(*c)).collect();
    let names = used.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(",");
    let marks = vec!["?"; used.len()].join(",");
    conn.execute(&format!("INSERT INTO {table}({names}) VALUES({marks})"), params_from_iter(used.iter().map(|c| &r[*c])))?;
    Ok(())
}

/// เทียบไฟล์กับข้อมูลในระบบ (ไม่เขียนอะไร)
pub fn plan(live: &Connection, src: &Connection, src_uploads: Option<&Path>) -> R<Value> {
    Ok(build_plan(live, src, src_uploads)?.json)
}

pub struct Merged {
    pub added: usize,
    pub replaced: usize,
    pub kept: usize,
    /// (โครงการ, แผนกใหม่) ที่ต้องย้ายโฟลเดอร์ไฟล์ตาม
    pub moved: Vec<(String, String)>,
}

/// บันทึกตามที่เลือก (`choices`: คีย์ -> "here" | "file") ใน transaction เดียว
/// เทียบใหม่ก่อนบันทึกเสมอ ถ้ามีรายการที่ยังไม่มีคำตอบจะไม่เขียนอะไรเลย
pub fn apply(live: &mut Connection, src: &Connection, src_uploads: Option<&Path>, live_uploads: &Path, choices: &JMap, user: &str) -> R<Merged> {
    let mut copied: Vec<PathBuf> = vec![];
    let res = apply_tx(live, src, src_uploads, live_uploads, choices, user, &mut copied);
    if res.is_err() {
        for p in copied {
            let _ = std::fs::remove_file(p);
        }
    }
    res
}

fn apply_tx(live: &mut Connection, src: &Connection, src_uploads: Option<&Path>, live_uploads: &Path, choices: &JMap, user: &str, copied: &mut Vec<PathBuf>) -> R<Merged> {
    let tx = live.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let plan = build_plan(&tx, src, src_uploads)?;
    let choice = |k: &str| choices.get(k).map(to_string).unwrap_or_default();
    if plan.keys.iter().any(|k| !matches!(choice(k).as_str(), "here" | "file")) {
        return Err("ยังมีรายการที่ไม่ตรงกันซึ่งยังไม่ได้เลือก หรือข้อมูลเปลี่ยนไประหว่างที่เลือก กรุณาตรวจไฟล์ใหม่อีกครั้ง".into());
    }
    let dropped = |pids: &[String]| !pids.is_empty() && pids.iter().all(|p| plan.deleted.get(p).is_some_and(|k| choice(k) != "file"));
    let replaced = plan.keys.iter().filter(|k| choice(k) == "file").count();
    let mut out = Merged { added: plan.new, replaced, kept: plan.keys.len() - replaced, moved: vec![] };

    let step_cols = columns(&tx, "maint_workflow_steps")?;
    for op in &plan.ops {
        if op.key.as_ref().is_some_and(|k| choice(k) != "file") || (op.here.is_none() && dropped(&op.pids)) {
            continue;
        }
        let t = op.table;
        let wrap = |e: crate::error::AppError| crate::error::AppError(format!("{} {}: {}", t.label, op.title, e));
        let cols = columns(&tx, t.name)?;
        if let Some(h) = &op.here {
            let set: Vec<&String> = cols.iter().filter(|c| op.row.contains_key(*c) && (op.changed.contains(c) || FOLLOW.contains(&c.as_str()))).collect();
            if !set.is_empty() {
                let sql = format!(
                    "UPDATE {} SET {} WHERE {}",
                    t.name,
                    set.iter().map(|c| format!("\"{c}\"=?")).collect::<Vec<_>>().join(","),
                    t.pk.iter().map(|c| format!("\"{c}\"=?")).collect::<Vec<_>>().join(" AND ")
                );
                let args = set.iter().map(|c| &op.row[*c]).chain(t.pk.iter().map(|c| &h[*c]));
                tx.execute(&sql, params_from_iter(args)).map_err(|e| wrap(e.into()))?;
            }
            if t.name == "projects" && op.changed.iter().any(|c| c == "department_id") {
                out.moved.push((s(h, "id"), s(&op.row, "department_id")));
            }
            let old: JMap = op.changed.iter().filter(|_| t.name != "dept_vault").map(|c| (c.clone(), json!(s(h, c)))).collect();
            auth::log_audit_record(&tx, user, "MERGE", &format!("{}:{}", t.name, s(h, t.pk[0])), "UPDATE", &format!("ใช้ข้อมูลจากไฟล์: {} ค่าเดิม {}", op.title, Value::Object(old)));
        } else {
            insert(&tx, t.name, &cols, &op.row).map_err(wrap)?;
            if let Some(path) = &op.file {
                copied.push(crate::files::store_incoming_file(&tx, live_uploads, &s(&op.row, "id"), path).map_err(wrap)?);
            }
        }
        if t.name == "maint_workflow" {
            tx.execute("DELETE FROM maint_workflow_steps WHERE workflow_id=?", [s(&op.row, "workflow_id")])?;
            for st in &op.steps {
                insert(&tx, "maint_workflow_steps", &step_cols, st).map_err(wrap)?;
            }
        }
    }
    // ประวัติการปรับรอบบิล: เพิ่มเฉพาะบรรทัดที่ยังไม่มี
    let id = |r: &Row| ["project_id", "offset_val", "cycle_display", "edited_at", "edited_by"].map(|c| s(r, c));
    let sql = "SELECT * FROM cycle_override_history ORDER BY id";
    let have: HashSet<_> = load(&tx, sql)?.iter().map(id).collect();
    let hist_cols: Vec<String> = columns(&tx, "cycle_override_history")?.into_iter().filter(|c| c != "id").collect();
    for r in load(src, sql)?.iter().filter(|r| !have.contains(&id(r)) && !dropped(&[s(r, "project_id")])) {
        insert(&tx, "cycle_override_history", &hist_cols, r)?;
    }
    // ชื่อแผนกที่เก็บซ้ำไว้ในตารางอื่นต้องตรงกับตารางแผนก
    for t in ["projects", "dept_vault"] {
        tx.execute_batch(&format!(
            "UPDATE {t} SET department=(SELECT name FROM departments d WHERE d.id={t}.department_id)
             WHERE EXISTS (SELECT 1 FROM departments d WHERE d.id={t}.department_id AND d.name<>COALESCE({t}.department,''))"
        ))?;
    }
    auth::log_audit_record(&tx, user, "MERGE", "database", "IMPORT", &format!("รวมข้อมูลจากไฟล์: เพิ่ม {} ใช้จากไฟล์ {} คงของเดิม {}", out.added, out.replaced, out.kept));
    tx.commit()?;
    Ok(out)
}
