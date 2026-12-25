//! Maintenance workflow (Go: main.go ~4650-5056).
use crate::auth::{get_user_record, log_action};
use crate::error::{Res, R};
use crate::state::{Ctx, UserRecord};
use crate::util::*;
use crate::vault::{col_i, col_s, user_can_edit_dept_vault};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

fn now_utc() -> String { chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string() }

/// Go: userCanEditMaintWorkflow
pub fn user_can_edit_maint_workflow(user: Option<&UserRecord>, department: &str) -> bool {
    user_can_edit_dept_vault(user, department)
}

/// Go: listMaintWorkflows
pub fn list_maint_workflows(conn: &Connection) -> R<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT workflow_id,group_key,target_project_ids,visit_no,department,status,current_step,started_at,completed_at,started_by,maint_row_id,scheduled_date FROM maint_workflow ORDER BY started_at DESC")?;
    let raw: Vec<[String; 12]> = stmt
        .query_map([], |r| {
            let mut a: [String; 12] = Default::default();
            for i in 0..12 {
                a[i] = if i == 6 { col_i(r, i)?.to_string() } else { col_s(r, i)? };
            }
            Ok(a)
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for r in raw {
        let steps = list_maint_workflow_steps(conn, &r[0])?;
        out.push(json!({
            "WorkflowID": r[0], "GroupKey": r[1], "TargetProjectIds": r[2], "VisitNo": r[3], "Department": r[4],
            "Status": r[5], "CurrentStep": r[6].parse::<i64>().unwrap_or(0), "StartedAt": r[7], "CompletedAt": r[8],
            "StartedBy": r[9], "MaintRowId": r[10], "ScheduledDate": r[11], "Steps": crate::projects::null_if_empty(steps),
        }));
    }
    Ok(out)
}

/// Go: listMaintWorkflowSteps
pub fn list_maint_workflow_steps(conn: &Connection, workflow_id: &str) -> R<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT workflow_id,step_no,letter_no,step_date,note,updated_by,updated_at,files,step_date_start,COALESCE(remark,''),COALESCE(letters,'') FROM maint_workflow_steps WHERE workflow_id=? ORDER BY step_no")?;
    let rows = stmt
        .query_map([workflow_id], |r| {
            Ok(json!({
                "WorkflowID": col_s(r, 0)?, "StepNo": col_i(r, 1)?, "LetterNo": col_s(r, 2)?, "StepDate": col_s(r, 3)?,
                "Note": col_s(r, 4)?, "UpdatedBy": col_s(r, 5)?, "UpdatedAt": col_s(r, 6)?,
                "Files": col_s(r, 7)?, "StepDateStart": col_s(r, 8)?, "Remark": col_s(r, 9)?, "Letters": col_s(r, 10)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Go: findActiveMaintWorkflow
pub fn find_active_maint_workflow(conn: &Connection, group_key: &str, visit_no: &str) -> R<String> {
    Ok(conn
        .query_row("SELECT workflow_id FROM maint_workflow WHERE group_key=? AND visit_no=? AND status='in_progress' LIMIT 1", params![group_key, visit_no], |r| col_s(r, 0))
        .optional()?
        .unwrap_or_default())
}

/// Go: upsertMaintWorkflowStep
#[allow(clippy::too_many_arguments)]
pub fn upsert_maint_workflow_step(conn: &Connection, workflow_id: &str, step_no: i64, letter_no: &str, step_date: &str, note: &str, files: &str, step_date_start: &str, user_name: &str) -> R<()> {
    let now = now_utc();
    let mut files = json_string(&Value::String(files.to_string()));
    if files.is_empty() { files = "[]".into(); }
    conn.execute(
        "INSERT INTO maint_workflow_steps(workflow_id,step_no,letter_no,step_date,note,updated_by,updated_at,files,step_date_start) VALUES(?,?,?,?,?,?,?,?,?)
		ON CONFLICT(workflow_id,step_no) DO UPDATE SET letter_no=excluded.letter_no,step_date=excluded.step_date,note=excluded.note,updated_by=excluded.updated_by,updated_at=excluded.updated_at,files=excluded.files,step_date_start=excluded.step_date_start",
        params![workflow_id, step_no, letter_no, step_date, note, user_name, now, files, step_date_start],
    )?;
    Ok(())
}

/// รายการหนังสือหลายฉบับต่อขั้นตอน (JSON array) หรือ "skip" = ผู้ใช้กด "ไม่มีขั้นตอนนี้"
pub fn set_maint_workflow_step_letters(conn: &Connection, workflow_id: &str, step_no: i64, letters: &str) -> R<()> {
    conn.execute("UPDATE maint_workflow_steps SET letters=? WHERE workflow_id=? AND step_no=?", params![letters, workflow_id, step_no])?;
    Ok(())
}

fn is_true(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => s == "true" || s == "1",
        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

/// ผู้ใช้กด "ไม่มีขั้นตอนนี้ (ข้าม)": บันทึกเป็นข้ามพร้อมเหตุผล (ไม่มีผลต่อสถานะอื่น)
pub fn mark_maint_workflow_step_skipped(conn: &Connection, workflow_id: &str, step_no: i64, user_name: &str) -> R<()> {
    upsert_maint_workflow_step(conn, workflow_id, step_no, "-", "", "ข้ามขั้นตอน", "[]", "", user_name)?;
    set_maint_workflow_step_letters(conn, workflow_id, step_no, "skip")
}

/// ยกเลิกการข้ามที่ผู้ใช้กดเอง (ไม่แตะขั้นที่ระบบข้ามให้อัตโนมัติ)
pub fn unmark_maint_workflow_step_skipped(conn: &Connection, workflow_id: &str, step_no: i64) -> R<()> {
    conn.execute(
        "UPDATE maint_workflow_steps SET note='',letter_no='',letters='' WHERE workflow_id=? AND step_no=? AND letters='skip'",
        params![workflow_id, step_no],
    )?;
    Ok(())
}

/// หมายเหตุของแต่ละขั้นตอน (แยกจากคอลัมน์ note ที่ใช้เป็นตัวบอก "ข้ามขั้นตอน")
pub fn set_maint_workflow_step_remark(conn: &Connection, workflow_id: &str, step_no: i64, remark: &str, user_name: &str) -> R<()> {
    let now = now_utc();
    let changed = conn.execute(
        "UPDATE maint_workflow_steps SET remark=?,updated_by=?,updated_at=? WHERE workflow_id=? AND step_no=?",
        params![remark, user_name, now, workflow_id, step_no],
    )?;
    if changed == 0 && !remark.is_empty() {
        conn.execute(
            "INSERT INTO maint_workflow_steps(workflow_id,step_no,letter_no,step_date,note,updated_by,updated_at,files,step_date_start,remark) VALUES(?,?,'','','',?,?,'[]','',?)",
            params![workflow_id, step_no, user_name, now, remark],
        )?;
    }
    Ok(())
}

/// Go: startMaintWorkflow
pub fn start_maint_workflow(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let g = |k: &str| to_string(data.get(k).unwrap_or(&Value::Null));
    let dept = g("department");
    if !user_can_edit_maint_workflow(user.as_ref(), &dept) { return Ok(denied("ไม่มีสิทธิ์")); }
    let group_key = g("groupKey");
    let visit_no = g("visitNo");
    if group_key.is_empty() || visit_no.is_empty() { return Ok(denied("ข้อมูลไม่ครบ")); }
    if !find_active_maint_workflow(conn, &group_key, &visit_no)?.is_empty() {
        return Ok(denied("มี workflow กำลังดำเนินการอยู่แล้วสำหรับรอบนี้"));
    }
    let target_ids = to_string_slice(data.get("targetProjectIds").unwrap_or(&Value::Null)).join(",");
    let wf_id = new_id("WF");
    conn.execute(
        "INSERT INTO maint_workflow(workflow_id,group_key,target_project_ids,visit_no,department,status,current_step,started_at,started_by,scheduled_date) VALUES(?,?,?,?,?,?,?,?,?,?)",
        params![wf_id, group_key, target_ids, visit_no, dept, "in_progress", 1, now_utc(), user_name, g("scheduledDate")],
    )?;
    // เปิดแก้ไขรอบเก่าที่บันทึกด้วยฟอร์มเดี่ยว: ย้ายไฟล์ที่อัปโหลดไว้กับรอบนั้นมาเป็นไฟล์ของ workflow เพื่อให้เห็น/แก้ไขได้
    let from_row = g("fromMaintRowId").trim().to_string();
    if !from_row.is_empty() {
        if let Some(primary) = target_ids.split(',').map(|p| p.trim()).find(|p| !p.is_empty()) {
            let _ = crate::files::migrate_maint_disk_files_back_to_workflow(conn, &wf_id, &from_row, primary);
        }
    }
    log_action(conn, "MAINT_WORKFLOW", &format!("เริ่ม workflow {} รอบ {}", wf_id, visit_no), user_name);
    Ok(json!({"status":"success","workflowId":wf_id}))
}

/// Go: maintWorkflowStepHasData
pub fn maint_workflow_step_has_data(conn: &Connection, workflow_id: &str, step_no: i64) -> R<bool> {
    let row = conn
        .query_row("SELECT letter_no,step_date,note,files FROM maint_workflow_steps WHERE workflow_id=? AND step_no=?", params![workflow_id, step_no],
            |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?, col_s(r, 3)?)))
        .optional()?;
    let Some((letter_no, step_date, note, files)) = row else { return Ok(false) };
    if note.trim() == "ข้ามขั้นตอน" { return Ok(true); }
    let ln = letter_no.trim();
    if !ln.is_empty() && ln != "-" { return Ok(true); }
    if !step_date.trim().is_empty() { return Ok(true); }
    let f = files.trim();
    Ok(!f.is_empty() && f != "[]")
}

/// Go: autoSkipMaintWorkflowSteps
pub fn auto_skip_maint_workflow_steps(conn: &Connection, workflow_id: &str, target_step: i64, user_name: &str) -> R<()> {
    if target_step <= 1 { return Ok(()); }
    for s in 1..target_step {
        if !maint_workflow_step_has_data(conn, workflow_id, s)? {
            upsert_maint_workflow_step(conn, workflow_id, s, "-", "", "ข้ามขั้นตอน", "[]", "", user_name)?;
        }
    }
    let cur: i64 = conn.query_row("SELECT current_step FROM maint_workflow WHERE workflow_id=?", [workflow_id], |r| col_i(r, 0))?;
    if target_step > cur {
        conn.execute("UPDATE maint_workflow SET current_step=? WHERE workflow_id=?", params![target_step, workflow_id])?;
    }
    Ok(())
}

/// ทำความสะอาดรายการหนังสือ [{no,date,note}] -> JSON (ตัดแถวว่าง, จำกัดความยาว)
pub fn normalize_step_letters(v: &Value) -> String {
    let arr: Vec<Value> = match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => serde_json::from_str::<Value>(s).ok().and_then(|x| x.as_array().cloned()).unwrap_or_default(),
        _ => Vec::new(),
    };
    let cut = |x: &Value, k: &str, n: usize| -> String { to_string(x.get(k).unwrap_or(&Value::Null)).trim().chars().take(n).collect() };
    let out: Vec<Value> = arr
        .iter()
        .map(|x| json!({"no": cut(x, "no", 200), "date": cut(x, "date", 20), "note": cut(x, "note", 300)}))
        .filter(|x| !x["no"].as_str().unwrap_or("").is_empty() || !x["date"].as_str().unwrap_or("").is_empty() || !x["note"].as_str().unwrap_or("").is_empty())
        .take(200)
        .collect();
    if out.is_empty() { String::new() } else { serde_json::to_string(&out).unwrap_or_default() }
}

/// Go: saveMaintWorkflowStep
pub fn save_maint_workflow_step(conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let g = |k: &str| data.get(k).unwrap_or(&Value::Null);
    let wf_id = to_string(g("workflowId"));
    let step_no = to_int(g("stepNo"));
    if wf_id.is_empty() || step_no < 1 { return Ok(denied("ข้อมูลไม่ครบ")); }
    let row = conn
        .query_row("SELECT department,status FROM maint_workflow WHERE workflow_id=?", [&wf_id], |r| Ok((col_s(r, 0)?, col_s(r, 1)?)))
        .optional()?;
    let Some((dept, status)) = row else { return Ok(denied("ไม่พบ workflow")) };
    if !user_can_edit_maint_workflow(user.as_ref(), &dept) { return Ok(denied("ไม่มีสิทธิ์")); }
    if status != "in_progress" { return Ok(denied("workflow นี้ปิดแล้ว")); }
    if let Some(sk) = data.get("skipStep") {
        if is_true(sk) {
            mark_maint_workflow_step_skipped(conn, &wf_id, step_no, user_name)?;
            if data.contains_key("remark") { set_maint_workflow_step_remark(conn, &wf_id, step_no, to_string(g("remark")).trim(), user_name)?; }
            let ns = to_int(g("nextStep"));
            if (1..=5).contains(&ns) {
                conn.execute("UPDATE maint_workflow SET current_step=? WHERE workflow_id=?", params![ns, wf_id])?;
            }
            return Ok(json!({"status":"success","skipped":true,"nextStep":ns}));
        } else {
            unmark_maint_workflow_step_skipped(conn, &wf_id, step_no)?;
            let ns = to_int(g("nextStep"));
            if (1..=5).contains(&ns) {
                conn.execute("UPDATE maint_workflow SET current_step=? WHERE workflow_id=?", params![ns, wf_id])?;
            }
        }
    }
    let auto_skip_to = to_int(g("autoSkipToStep"));
    let auto_ok = (2..=5).contains(&auto_skip_to);
    if auto_ok { auto_skip_maint_workflow_steps(conn, &wf_id, auto_skip_to, user_name)?; }
    let letter_no = to_string(g("letterNo")).trim().to_string();
    let step_date = to_string(g("stepDate")).trim().to_string();
    let step_date_start = to_string(g("stepDateStart")).trim().to_string();
    let mut files = json_string(g("files"));
    if files.is_empty() { files = "[]".into(); }
    let has_files = !files.trim().is_empty() && files != "[]";
    let has_remark_key = data.contains_key("remark");
    let remark = to_string(g("remark")).trim().to_string();
    if letter_no.is_empty() && step_date.is_empty() && !has_files {
        if has_remark_key { set_maint_workflow_step_remark(conn, &wf_id, step_no, &remark, user_name)?; }
        let mut next_step = to_int(g("nextStep"));
        if auto_ok {
            if next_step < 1 || next_step < auto_skip_to { next_step = auto_skip_to; }
            return Ok(json!({"status":"success","autoSkipToStep":auto_skip_to,"nextStep":next_step}));
        }
        return Ok(json!({"status":"success","skipped":true}));
    }
    upsert_maint_workflow_step(conn, &wf_id, step_no, &letter_no, &step_date, "", &files, &step_date_start, user_name)?;
    set_maint_workflow_step_letters(conn, &wf_id, step_no, &normalize_step_letters(g("letters")))?;
    if has_remark_key { set_maint_workflow_step_remark(conn, &wf_id, step_no, &remark, user_name)?; }
    let sched_in = to_string(g("scheduledDate")).trim().to_string();
    if step_no == 3 && !sched_in.is_empty() {
        conn.execute("UPDATE maint_workflow SET scheduled_date=? WHERE workflow_id=?", params![sched_in, wf_id])?;
    }
    let next_step = to_int(g("nextStep"));
    if (1..=5).contains(&next_step) {
        conn.execute("UPDATE maint_workflow SET current_step=? WHERE workflow_id=?", params![next_step, wf_id])?;
    } else if auto_ok {
        let _ = auto_skip_maint_workflow_steps(conn, &wf_id, auto_skip_to, user_name);
    }
    Ok(json!({"status":"success","autoSkipToStep":auto_skip_to,"nextStep":next_step}))
}

/// Go: mergeMaintWorkflowUrlFiles
pub fn merge_maint_workflow_url_files(steps: &[Value], extra_json: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    let mut add_raw = |raw: &str| {
        let raw = raw.trim();
        if raw.is_empty() || raw == "[]" { return; }
        let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw) else { return };
        if !arr.iter().all(|f| f.is_object() || f.is_null()) { return; }
        for f in arr {
            let val = f.get("value").map(to_string).unwrap_or_default().trim().to_string();
            let key = format!("{}|{}", f.get("name").map(to_string).unwrap_or_default().trim(), val);
            if !val.is_empty() && seen.contains(&key) { continue; }
            if !val.is_empty() { seen.insert(key); }
            out.push(f);
        }
    };
    for s in steps { add_raw(&to_string(s.get("Files").unwrap_or(&Value::Null))); }
    add_raw(extra_json);
    if out.is_empty() { return "[]".into(); }
    serde_json::to_string(&out).unwrap_or_else(|_| "[]".into())
}

/// Go: completeMaintWorkflow
pub fn complete_maint_workflow(ctx: &Ctx, conn: &Connection, data: &JMap, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let g = |k: &str| data.get(k).unwrap_or(&Value::Null);
    let wf_id = to_string(g("workflowId"));
    let actual_date = to_string(g("actualDate")).trim().to_string();
    let actual_date_start = to_string(g("actualDateStart")).trim().to_string();
    if wf_id.is_empty() { return Ok(denied("ข้อมูลไม่ครบ")); }
    if actual_date.is_empty() { return Ok(denied("กรุณาระบุวันเข้าปฏิบัติงาน")); }
    let row = conn
        .query_row("SELECT department,status,target_project_ids,visit_no,scheduled_date FROM maint_workflow WHERE workflow_id=?", [&wf_id],
            |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?, col_s(r, 3)?, col_s(r, 4)?)))
        .optional()?;
    let Some((dept, status, target_ids, visit_no, mut sched)) = row else { return Ok(denied("ไม่พบ workflow")) };
    if !user_can_edit_maint_workflow(user.as_ref(), &dept) { return Ok(denied("ไม่มีสิทธิ์")); }
    if status != "in_progress" { return Ok(denied("workflow นี้ปิดแล้ว")); }
    let mut step5_files = json_string(g("files"));
    if step5_files.is_empty() { step5_files = "[]".into(); }
    if data.get("skipStep").map(is_true).unwrap_or(false) {
        mark_maint_workflow_step_skipped(conn, &wf_id, 5, user_name)?;
    } else {
        upsert_maint_workflow_step(conn, &wf_id, 5, &to_string(g("letterNo")), to_string(g("stepDate")).trim(), "", &step5_files, "", user_name)?;
        set_maint_workflow_step_letters(conn, &wf_id, 5, &normalize_step_letters(g("letters")))?;
    }
    if data.contains_key("remark") {
        set_maint_workflow_step_remark(conn, &wf_id, 5, to_string(g("remark")).trim(), user_name)?;
    }
    let steps = list_maint_workflow_steps(conn, &wf_id)?;
    let merged = merge_maint_workflow_url_files(&steps, &step5_files);
    if sched.is_empty() { sched = to_string(g("scheduledDate")); }
    let target_list: Vec<String> = target_ids.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    let primary = target_list.first().cloned().unwrap_or_default();
    let mut m = JMap::new();
    m.insert("projectId".into(), json!(primary));
    m.insert("targetProjectIds".into(), json!(target_list));
    m.insert("visitNo".into(), json!(visit_no));
    m.insert("scheduledDate".into(), json!(sched));
    m.insert("actualDate".into(), json!(actual_date));
    m.insert("actualDateStart".into(), json!(actual_date_start));
    m.insert("remarks".into(), json!(""));
    m.insert("files".into(), json!(merged));
    m.insert("cycleMatched".into(), json!(to_string(g("cycleMatched"))));
    m.insert("userName".into(), json!(user_name));
    // ปิดงานซ้ำหลังเปิดแก้ไข: รอบนี้มีแถวประวัติอยู่แล้ว ต้องอัปเดตแถวเดิมรายโครงการ (ถ้าส่งแบบไม่มี rowId จะถูกตีความเป็นการเพิ่มซ้ำ → "วันเข้าปฏิบัติงานนี้มีการบันทึกไว้แล้ว")
    let existing: Vec<(String, String)> = if target_list.len() > 1 && !visit_no.is_empty() {
        let mut out = Vec::new();
        for pid in &target_list {
            let r: Option<String> = conn
                .query_row("SELECT row_id FROM maintenance WHERE project_id=? AND visit_no=? ORDER BY row_id LIMIT 1", params![pid, visit_no], |r| col_s(r, 0))
                .optional()?;
            if let Some(rid) = r { if !rid.trim().is_empty() { out.push((pid.clone(), rid.trim().to_string())); } }
        }
        out
    } else { Vec::new() };
    let res = if existing.is_empty() {
        crate::projects::update_maintenance_visit(ctx, conn, &m)?
    } else {
        let mut last = ok_status();
        for pid in &target_list {
            let mut mm = m.clone();
            mm.insert("projectId".into(), json!(pid));
            mm.insert("targetProjectIds".into(), json!([pid]));
            if let Some((_, rid)) = existing.iter().find(|(p, _)| p == pid) { mm.insert("rowId".into(), json!(rid)); }
            let r = crate::projects::update_maintenance_visit(ctx, conn, &mm)?;
            if to_string(&r["status"]) == "error" { return Ok(r); }
            last = r;
        }
        last
    };
    if to_string(&res["status"]) == "error" { return Ok(res); }
    let mut maint_row_id = String::new();
    if !primary.is_empty() && !visit_no.is_empty() {
        maint_row_id = conn
            .query_row("SELECT row_id FROM maintenance WHERE project_id=? AND visit_no=? ORDER BY row_id LIMIT 1", params![primary, visit_no], |r| col_s(r, 0))
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    if !maint_row_id.is_empty() && !primary.is_empty() {
        let _ = crate::files::migrate_maint_workflow_disk_files(conn, &wf_id, &maint_row_id, &primary);
    }
    conn.execute(
        "UPDATE maint_workflow SET status='completed',current_step=5,completed_at=?,scheduled_date=?,maint_row_id=? WHERE workflow_id=?",
        params![now_utc(), sched, maint_row_id, wf_id],
    )?;
    log_action(conn, "MAINT_WORKFLOW", &format!("จบ workflow {} รอบ {}", wf_id, visit_no), user_name);
    crate::notifications::trigger_notification_eval(ctx, "maintenance");
    Ok(ok_status())
}

/// workflow นี้เคยปิดงานแล้ว และแถวประวัติของรอบยังอยู่
fn has_live_maint_row(conn: &Connection, maint_row_id: &str) -> R<bool> {
    let id = maint_row_id.trim();
    if id.is_empty() { return Ok(false); }
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM maintenance WHERE row_id=?)", [id], |r| r.get(0))?)
}

/// Go: cancelMaintWorkflow
pub fn cancel_maint_workflow(conn: &Connection, workflow_id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let row = conn
        .query_row("SELECT department,status,maint_row_id FROM maint_workflow WHERE workflow_id=?", [workflow_id], |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?)))
        .optional()?;
    let Some((dept, status, maint_row_id)) = row else { return Ok(denied("ไม่พบ workflow")) };
    if !user_can_edit_maint_workflow(user.as_ref(), &dept) { return Ok(denied("ไม่มีสิทธิ์")); }
    // ถ้ารอบนี้มีแถวประวัติอยู่แล้ว (เช่น เปิดแก้ไขรอบเดิมแล้วกดยกเลิก) ให้ย้ายไฟล์ของ workflow กลับไปผูกกับประวัติ ไม่ให้ไฟล์ค้างกับ workflow ที่ยกเลิก
    let wf_info: Option<(String, String)> = conn
        .query_row("SELECT target_project_ids,visit_no FROM maint_workflow WHERE workflow_id=?", [workflow_id], |r| Ok((col_s(r, 0)?, col_s(r, 1)?)))
        .optional()?;
    if let Some((targets, visit_no)) = wf_info {
        let primary = targets.split(',').next().unwrap_or("").trim().to_string();
        if !primary.is_empty() && !visit_no.trim().is_empty() {
            let row_id: Option<String> = conn
                .query_row("SELECT row_id FROM maintenance WHERE project_id=? AND visit_no=? ORDER BY row_id LIMIT 1", params![primary, visit_no], |r| col_s(r, 0))
                .optional()?;
            if let Some(rid) = row_id {
                if !rid.trim().is_empty() {
                    let _ = crate::files::migrate_maint_workflow_disk_files(conn, workflow_id, rid.trim(), &primary);
                }
            }
        }
    }
    // เปิดแก้ไขรอบที่ปิดงานแล้วแล้วกดยกเลิก = เลิกแก้ไข ไม่ใช่ทิ้ง workflow → กลับเป็นปิดงาน
    if status == "in_progress" && has_live_maint_row(conn, &maint_row_id)? {
        conn.execute("UPDATE maint_workflow SET status='completed',completed_at=? WHERE workflow_id=?", params![now_utc(), workflow_id])?;
        log_action(conn, "MAINT_WORKFLOW", &format!("ยกเลิกการแก้ไข workflow {}", workflow_id), user_name);
        return Ok(ok_status());
    }
    conn.execute("UPDATE maint_workflow SET status='cancelled',completed_at=? WHERE workflow_id=?", params![now_utc(), workflow_id])?;
    log_action(conn, "MAINT_WORKFLOW", &format!("ยกเลิก workflow {}", workflow_id), user_name);
    Ok(ok_status())
}

/// เปิด workflow ที่ปิดงานแล้วกลับมาแก้ไข (ข้อมูลทุกขั้นคงเดิม ต้องกด "บันทึกและปิดงาน" ใหม่เพื่ออัปเดตผลบำรุงรักษา)
pub fn reopen_maint_workflow(conn: &Connection, workflow_id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let row = conn
        .query_row("SELECT department,status,maint_row_id,group_key,visit_no FROM maint_workflow WHERE workflow_id=?", [workflow_id],
            |r| Ok((col_s(r, 0)?, col_s(r, 1)?, col_s(r, 2)?, col_s(r, 3)?, col_s(r, 4)?)))
        .optional()?;
    let Some((dept, status, maint_row_id, group_key, visit_no)) = row else { return Ok(denied("ไม่พบ workflow")) };
    if !user_can_edit_maint_workflow(user.as_ref(), &dept) { return Ok(denied("ไม่มีสิทธิ์")); }
    // กู้ workflow ที่เคยปิดงานแล้วถูกยกเลิกตอนเปิดแก้ไข (ประวัติของรอบยังอยู่ และไม่มี workflow อื่นแทนที่)
    let restorable = status == "cancelled" && has_live_maint_row(conn, &maint_row_id)? && {
        let replaced: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM maint_workflow WHERE group_key=? AND visit_no=? AND status<>'cancelled' AND workflow_id<>?)",
            params![group_key, visit_no, workflow_id], |r| r.get(0))?;
        !replaced
    };
    if status != "completed" && !restorable { return Ok(denied("workflow นี้ยังไม่ได้ปิดงาน")); }
    // ตอนปิดงาน ไฟล์ถูกย้ายไปผูกกับประวัติ (maintenance) → ย้ายกลับมาที่ workflow เพื่อให้เห็น/แก้ไข/ลบไฟล์ได้
    let wf_row: Option<(String, String)> = conn
        .query_row("SELECT target_project_ids,maint_row_id FROM maint_workflow WHERE workflow_id=?", [workflow_id], |r| Ok((col_s(r, 0)?, col_s(r, 1)?)))
        .optional()?;
    if let Some((targets, row_id)) = wf_row {
        let primary = targets.split(',').next().unwrap_or("").trim().to_string();
        if !primary.is_empty() && !row_id.trim().is_empty() {
            let _ = crate::files::migrate_maint_disk_files_back_to_workflow(conn, workflow_id, row_id.trim(), &primary);
        }
    }
    // ซ่อมไฟล์ที่ย้ายกลับมาแล้วแต่ไม่มีเลขขั้น (จะไม่ขึ้นในขั้นใดเลย) → ขั้น 3
    let _ = conn.execute("UPDATE project_file_meta SET folder_id='3' WHERE category='maint-workflow' AND context_id=? AND TRIM(COALESCE(folder_id,''))=''", params![workflow_id]);
    conn.execute("UPDATE maint_workflow SET status='in_progress',completed_at='' WHERE workflow_id=?", params![workflow_id])?;
    log_action(conn, "MAINT_WORKFLOW", &format!("เปิดแก้ไข workflow {}", workflow_id), user_name);
    Ok(ok_status())
}

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    if !matches!(method, "startMaintWorkflow" | "saveMaintWorkflowStep" | "completeMaintWorkflow" | "cancelMaintWorkflow" | "reopenMaintWorkflow") {
        return None;
    }
    let run = || -> R<Value> {
        let conn = ctx.db()?;
        match method {
            "startMaintWorkflow" => start_maint_workflow(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "saveMaintWorkflowStep" => save_maint_workflow_step(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "completeMaintWorkflow" => complete_maint_workflow(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1)),
            "reopenMaintWorkflow" => reopen_maint_workflow(&conn, &arg_str(args, 0), &arg_str(args, 1)),
            _ => cancel_maint_workflow(&conn, &arg_str(args, 0), &arg_str(args, 1)),
        }
    };
    Some(run())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merge_dedup() {
        let steps = vec![json!({"Files": r#"[{"name":"a","value":"u1"},{"name":"b","value":"u2"}]"#})];
        let out = merge_maint_workflow_url_files(&steps, r#"[{"name":"a","value":"u1"},{"name":"c","value":"u3"}]"#);
        let v: Vec<Value> = serde_json::from_str(&out).unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(merge_maint_workflow_url_files(&[], "[]"), "[]");
        assert_eq!(merge_maint_workflow_url_files(&[], "garbage"), "[]");
    }
}
