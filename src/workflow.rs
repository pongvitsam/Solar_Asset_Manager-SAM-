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
    let mut stmt = conn.prepare("SELECT workflow_id,step_no,letter_no,step_date,note,updated_by,updated_at,files,step_date_start,COALESCE(remark,'') FROM maint_workflow_steps WHERE workflow_id=? ORDER BY step_no")?;
    let rows = stmt
        .query_map([workflow_id], |r| {
            Ok(json!({
                "WorkflowID": col_s(r, 0)?, "StepNo": col_i(r, 1)?, "LetterNo": col_s(r, 2)?, "StepDate": col_s(r, 3)?,
                "Note": col_s(r, 4)?, "UpdatedBy": col_s(r, 5)?, "UpdatedAt": col_s(r, 6)?,
                "Files": col_s(r, 7)?, "StepDateStart": col_s(r, 8)?, "Remark": col_s(r, 9)?,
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
    if has_remark_key { set_maint_workflow_step_remark(conn, &wf_id, step_no, &remark, user_name)?; }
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
    let steps = list_maint_workflow_steps(conn, &wf_id)?;
    let mut wash_date = to_string(g("washDate")).trim().to_string();
    if wash_date.is_empty() {
        for s in &steps {
            if to_int(&s["StepNo"]) == 3 { wash_date = to_string(&s["StepDate"]).trim().to_string(); break; }
        }
    }
    if !wash_date.is_empty() && wash_date != actual_date {
        return Ok(denied("วันล้างแผง (ขั้น 3) ต้องตรงกับวันเข้าปฏิบัติงาน (วันสิ้นสุด)"));
    }
    if !wash_date.is_empty() {
        upsert_maint_workflow_step(conn, &wf_id, 3, "", &wash_date, "", "[]", "", user_name)?;
    }
    let mut step5_files = json_string(g("files"));
    if step5_files.is_empty() { step5_files = "[]".into(); }
    upsert_maint_workflow_step(conn, &wf_id, 5, &to_string(g("letterNo")), &actual_date, "", &step5_files, &actual_date_start, user_name)?;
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
    let res = crate::projects::update_maintenance_visit(ctx, conn, &m)?;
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

/// Go: cancelMaintWorkflow
pub fn cancel_maint_workflow(conn: &Connection, workflow_id: &str, user_name: &str) -> Res {
    let user = get_user_record(conn, user_name)?;
    let dept: Option<String> = conn.query_row("SELECT department FROM maint_workflow WHERE workflow_id=?", [workflow_id], |r| col_s(r, 0)).optional()?;
    let Some(dept) = dept else { return Ok(denied("ไม่พบ workflow")) };
    if !user_can_edit_maint_workflow(user.as_ref(), &dept) { return Ok(denied("ไม่มีสิทธิ์")); }
    conn.execute("UPDATE maint_workflow SET status='cancelled',completed_at=? WHERE workflow_id=?", params![now_utc(), workflow_id])?;
    log_action(conn, "MAINT_WORKFLOW", &format!("ยกเลิก workflow {}", workflow_id), user_name);
    Ok(ok_status())
}

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Option<Res> {
    if !matches!(method, "startMaintWorkflow" | "saveMaintWorkflowStep" | "completeMaintWorkflow" | "cancelMaintWorkflow") {
        return None;
    }
    let run = || -> R<Value> {
        let conn = ctx.db()?;
        match method {
            "startMaintWorkflow" => start_maint_workflow(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "saveMaintWorkflowStep" => save_maint_workflow_step(&conn, &arg_map(args, 0), &arg_str(args, 1)),
            "completeMaintWorkflow" => complete_maint_workflow(ctx, &conn, &arg_map(args, 0), &arg_str(args, 1)),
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
