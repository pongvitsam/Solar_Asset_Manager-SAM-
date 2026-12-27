//! เทสกันฟังก์ชันเดิมพังเมื่ออัปเดต — เปิดเซิร์ฟเวอร์ตัวจริงแล้วใช้งานผ่าน HTTP แบบเดียวกับหน้าเว็บ
//! รัน: cargo test            (ทั้งหมด)
//!      cargo test --test regression files   (เฉพาะเทสที่ชื่อมีคำว่า files)
//!
//! ถ้าเทสตกหลังแก้โค้ด: แปลว่าพฤติกรรมเดิมเปลี่ยน ให้แก้โค้ดก่อน — แก้เทสเฉพาะเมื่อตั้งใจเปลี่ยนพฤติกรรมนั้นจริง
mod common;
use common::*;
use serde_json::{json, Value};

// ---------------------------------------------------------------- ผู้ใช้และสิทธิ์

#[test]
fn users_login_and_account_management() {
    let s = Server::start();
    s.denied(None, "authenticateUser", json!(["admin", "ผิด"]), "ไม่ถูกต้อง");
    let first = s.call(None, "authenticateUser", json!(["admin", "admin"]));
    assert_eq!(first["mustChangePassword"], true, "ต้องเตือนให้เปลี่ยนรหัสเริ่มต้น");
    let admin = s.admin();
    let dept = s.new_dept(&admin, "แผนกหนึ่ง", "D1");

    // ชื่อภาษาไทยต้องใช้ได้ทั้งใน header และข้อมูล
    let ed = s.new_user(&admin, "สมชาย", "editor", &dept);
    let r = s.call(None, "restoreSession", json!([ed.name, ed.token]));
    assert_eq!((&r["status"], &r["role"], &r["deptIds"]), (&json!("success"), &json!("editor"), &json!(dept)));

    // แก้ไขโดยไม่กรอกรหัส = รหัสเดิมต้องอยู่
    s.ok(&admin, "adminSaveUser", json!([{"username": "สมชาย", "role": "editor", "deptIds": dept, "showTracking": false}, "admin"]));
    s.login("สมชาย", "pw-editor-1");
    let list = s.ok(&admin, "getAdminUsersData", json!(["admin"]));
    let row = find(&list["users"], "username", "สมชาย").unwrap();
    assert_eq!(row["showTracking"], false);
    assert!(row.get("password").is_none(), "ห้ามส่งรหัสผ่านออกมาในรายชื่อ");
    assert_eq!(s.ok(&admin, "revealUserPassword", json!(["สมชาย", "admin"]))["password"], "pw-editor-1");
    assert_eq!(s.ok(&admin, "revealAllUserPasswords", json!(["admin"]))["passwords"]["สมชาย"], "pw-editor-1");

    // เปลี่ยนรหัส
    s.ok(&admin, "adminSaveUser", json!([{"username": "สมชาย", "password": "ใหม่-2", "role": "editor", "deptIds": dept}, "admin"]));
    s.denied(None, "authenticateUser", json!(["สมชาย", "pw-editor-1"]), "ไม่ถูกต้อง");
    s.login("สมชาย", "ใหม่-2");

    // ออกจากระบบแล้ว token ใช้ไม่ได้
    s.call(None, "invalidateUserSession", json!([ed.token]));
    s.denied(Some(&ed), "getAllData", json!([{"userName": ed.name}]), "session");

    s.denied(Some(&admin), "adminDeleteUser", json!(["admin", "admin"]), "admin");
    s.ok(&admin, "adminDeleteUser", json!(["สมชาย", "admin"]));
    s.denied(None, "authenticateUser", json!(["สมชาย", "ใหม่-2"]), "ไม่ถูกต้อง");
}

#[test]
fn users_lockout_after_failed_logins() {
    let s = Server::start();
    for _ in 0..10 {
        s.denied(None, "authenticateUser", json!(["nobody", "x"]), "ไม่ถูกต้อง");
    }
    s.denied(None, "authenticateUser", json!(["nobody", "x"]), "รอ 5 นาที");
    s.admin(); // บัญชีอื่นไม่ถูกล็อกไปด้วย
}

#[test]
fn permissions_by_role() {
    let s = Server::start();
    let admin = s.admin();
    let (d1, d2) = (s.new_dept(&admin, "แผนกหนึ่ง", "D1"), s.new_dept(&admin, "แผนกสอง", "D2"));
    s.new_project(&admin, "P1", &d1);
    s.new_project(&admin, "P2", &d2);
    let ed = s.new_user(&admin, "editor1", "editor", &d1);
    let vw = s.new_user(&admin, "viewer1", "viewer", "");

    // ผู้ไม่ล็อกอิน: ดูแบบ public ได้ แต่ไม่เห็น log และแก้ไขไม่ได้
    let guest = s.call(None, "getAllData", json!([{}]));
    assert_eq!((&guest["status"], &guest["publicReadOnly"]), (&json!("success"), &json!(true)));
    assert!(guest.get("logs").is_none() && guest.get("auditLogs").is_none());
    s.denied(None, "saveProject", json!([project("X", &d1, "admin")]), "session");
    s.denied(None, "updateMaintenanceVisit", json!([{"projectId": "P1", "actualDate": "2025-01-01", "userName": "admin"}]), "session");
    s.denied(None, "getAdminUsersData", json!(["admin"]), "session");
    // ใช้ token ของตัวเองแต่อ้างชื่อ admin
    s.denied(Some(&ed), "getAdminUsersData", json!(["admin"]), "ไม่ตรง");

    // viewer แก้ไม่ได้
    s.denied(Some(&vw), "saveProject", json!([project("X", &d1, "viewer1")]), "ไม่มีสิทธิ์");
    s.denied(Some(&vw), "updateBulkStatus", json!([[{"id": "P1", "period": "2025-1"}], "viewer1"]), "ไม่มีสิทธิ์");

    // editor แก้ได้เฉพาะแผนกตัวเอง
    let visit = |p: &str| json!([{"projectId": p, "visitNo": "1", "actualDate": "2025-01-01", "userName": "editor1"}]);
    s.ok(&ed, "updateMaintenanceVisit", visit("P1"));
    s.denied(Some(&ed), "updateMaintenanceVisit", visit("P2"), "แผนก");
    s.denied(Some(&ed), "saveProject", json!([project("P2", &d2, "editor1")]), "แผนก");
    s.denied(Some(&ed), "deleteProject", json!(["P2", "editor1"]), "ไม่มีสิทธิ์");
    s.denied(Some(&ed), "saveProjectIncident", json!([{"projectId": "P2", "eventDate": "2025-01-01", "title": "x"}, "editor1"]), "ไม่มีสิทธิ์");

    // เมนูผู้ดูแลระบบ
    for (m, args) in [
        ("getAdminUsersData", json!(["editor1"])),
        ("adminSaveUser", json!([{"username": "h", "password": "h", "role": "admin"}, "editor1"])),
        ("revealAllUserPasswords", json!(["editor1"])),
        ("saveDepartment", json!([{"name": "x"}, "editor1"])),
        ("updateSystemSettings", json!(["x", true, "editor1", "", null])),
        ("createDatabaseBackup", json!(["editor1", {}])),
        ("getNotificationSettings", json!(["editor1"])),
        ("searchAuditLogs", json!([{"userName": "editor1"}])),
        ("stopServer", json!(["editor1"])),
        ("applyUpdateNow", json!(["editor1"])),
    ] {
        s.denied(Some(&ed), m, args, "");
    }
    assert_eq!(s.row(&admin, "projects", "ID", "P2")["ProjectName"], "โครงการ P2");
}

// ---------------------------------------------------------------- โครงการ

#[test]
fn projects_create_edit_keep_values() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);

    let p = s.row(&a, "projects", "ID", "P1");
    let want = project("P1", &dept, "admin");
    for k in ["Company", "ProjectName", "ProjectType", "MainProjectName", "ShortName", "Phase", "DepartmentID", "StartDate", "kWp", "PEARegion",
        "DurationYears", "DurationCycles", "MaintFreq", "Lat", "Lng", "MeterNo", "RuleType", "RuleValue", "Remarks", "TrialPeriod"] {
        assert_eq!(p[k], want[k], "ช่อง {k}");
    }
    assert_eq!(p["Department"], "แผนกหนึ่ง");

    // แก้บางช่อง ช่องอื่นต้องคงเดิม
    s.ok(&a, "updateFullProject", json!(["P1", {"ProjectName": "ชื่อใหม่", "kWpActual": "240", "AccountNo": "0200", "Address": "ถนนงามวงศ์วาน", "userName": "admin"}]));
    let q = s.row(&a, "projects", "ID", "P1");
    assert_eq!((&q["ProjectName"], &q["kWpActual"], &q["AccountNo"], &q["Address"]), (&json!("ชื่อใหม่"), &json!("240"), &json!("0200"), &json!("ถนนงามวงศ์วาน")));
    for k in ["Company", "Phase", "DepartmentID", "StartDate", "kWp", "MeterNo", "Remarks"] {
        assert_eq!(q[k], p[k], "ช่อง {k} เปลี่ยนทั้งที่ไม่ได้แก้");
    }

    // หลายมิเตอร์ = หนึ่งแถวต่อมิเตอร์ และไม่ลบมิเตอร์เดิมที่มีประวัติ
    let r = s.ok(&a, "updateFullProject", json!(["P1", {"userName": "admin", "ProjectName": "ชื่อใหม่", "MeterDetails": [
        {"meterNo": "M-P1", "ruleType": "first_day", "ruleValue": "1"}, {"meterNo": "M-NEW", "ruleType": "last_day", "ruleValue": ""}]}]));
    assert_eq!(r["keptMeters"], json!([]));
    let all = s.all(&a);
    assert_eq!(len(&all["projects"]), 2);
    assert_eq!(find(&all["projects"], "MeterNo", "M-P1").unwrap()["ID"], "P1");
    assert_eq!(find(&all["projects"], "MeterNo", "M-NEW").unwrap()["ProjectName"], "ชื่อใหม่");
    let new_id = find(&all["projects"], "MeterNo", "M-NEW").unwrap()["ID"].as_str().unwrap().to_string();
    let r = s.ok(&a, "updateFullProject", json!([format!("P1,{new_id}"), {"userName": "admin", "ProjectName": "ชื่อใหม่", "MeterDetails": [{"meterNo": "M-P1"}]}]));
    assert_eq!(r["keptMeters"], json!(["M-NEW"]));
    s.row(&a, "projects", "ID", &new_id);

    // เพิ่มใหม่พร้อมหลายมิเตอร์
    s.ok(&a, "saveProject", json!([{"ProjectName": "สองมิเตอร์", "DepartmentID": dept, "userName": "admin",
        "MeterDetails": [{"meterNo": "A1"}, {"meterNo": "A2"}]}]));
    let all = s.all(&a);
    assert!(find(&all["projects"], "MeterNo", "A1").is_some() && find(&all["projects"], "MeterNo", "A2").is_some());

    // เพิ่มหลายแห่ง + ย้ายเฟส
    s.ok(&a, "saveProjectBulk", json!([[project("B1", &dept, "admin"), project("B2", &dept, "admin")]]));
    s.ok(&a, "updateProjectsPhaseBulk", json!(["เฟส 9", ["B1"], ["B2"], "admin"]));
    assert_eq!(s.row(&a, "projects", "ID", "B1")["Phase"], "เฟส 9");
    assert_eq!(s.row(&a, "projects", "ID", "B2")["Phase"], "");
}

#[test]
fn projects_excel_import_is_all_or_nothing() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);

    // แถวที่สองไม่มีจริง → แถวแรกต้องไม่ถูกเปลี่ยน
    s.denied(Some(&a), "applyImportUpdates", json!([[
        {"ids": ["P1"], "fields": {"ProjectName": "ต้องไม่ถูกบันทึก"}}, {"ids": ["ไม่มี"], "fields": {"ProjectName": "x"}}], "admin"]), "ถูกลบ");
    assert_eq!(s.row(&a, "projects", "ID", "P1")["ProjectName"], "โครงการ P1");

    let r = s.ok(&a, "applyImportUpdates", json!([[
        {"ids": ["P1"], "fields": {"ProjectName": "จาก Excel", "StartDate": "31/12/2024", "CareGroup": "กลุ่ม ก"}, "meters": [{"meterNo": "M-P1", "ruleType": "last_day"}]}], "admin"]));
    assert_eq!(r["count"], 1);
    let p = s.row(&a, "projects", "ID", "P1");
    assert_eq!((&p["ProjectName"], &p["StartDate"], &p["CareGroup"], &p["RuleType"]), (&json!("จาก Excel"), &json!("2024-12-31"), &json!("กลุ่ม ก"), &json!("last_day")));
    assert_eq!(p["Company"], "บริษัท ทดสอบ จำกัด");
}

#[test]
fn projects_care_groups() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);
    s.ok(&a, "setCareGroup", json!([{"projectIds": ["P1"], "group": "ทีมเหนือ"}, "admin"]));
    s.ok(&a, "setCareMode", json!([{"phase": "เฟส 1", "mode": "manual"}, "admin"]));
    s.ok(&a, "setCareOwner", json!([{"phase": "เฟส 1", "group": "ทีมเหนือ", "owner": "สมหญิง"}, "admin"]));
    s.denied(Some(&a), "setCareMode", json!([{"phase": "เฟส 1", "mode": "มั่ว"}, "admin"]), "ไม่ถูกต้อง");
    let all = s.all(&a);
    assert_eq!(find(&all["projects"], "ID", "P1").unwrap()["CareGroup"], "ทีมเหนือ");
    assert_eq!(all["careModes"]["เฟส 1"], "manual");
    assert_eq!(all["careOwners"]["เฟส 1"]["ทีมเหนือ"], "สมหญิง");
    s.ok(&a, "setCareOwner", json!([{"phase": "เฟส 1", "group": "ทีมเหนือ", "owner": ""}, "admin"]));
    assert_eq!(s.all(&a)["careOwners"], json!({}));
}

#[test]
fn projects_delete_and_delete_requests() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    for p in ["P1", "P2", "P3"] {
        s.new_project(&a, p, &dept);
        s.ok(&a, "updateMaintenanceVisit", json!([{"projectId": p, "visitNo": "1", "actualDate": "2025-01-01", "userName": "admin"}]));
    }
    let ed = s.new_user(&a, "editor1", "editor", &dept);

    // ปฏิเสธ → โครงการต้องอยู่
    let r = s.ok(&ed, "requestProjectDelete", json!([{"projectIds": ["P1"], "reason": "ซ้ำ"}, "editor1"]));
    s.denied(Some(&ed), "requestProjectDelete", json!([{"projectIds": ["P1"]}, "editor1"]), "อยู่แล้ว");
    let pending = s.ok(&a, "listProjectDeleteRequests", json!(["admin"]));
    assert_eq!((len(&pending["requests"]), &pending["requests"][0]["reason"]), (1, &json!("ซ้ำ")));
    s.denied(Some(&ed), "resolveProjectDeleteRequest", json!([r["id"], "approve", "", "editor1"]), "ไม่มีสิทธิ์");
    s.ok(&a, "resolveProjectDeleteRequest", json!([r["id"], "reject", "ยังใช้อยู่", "admin"]));
    s.row(&a, "projects", "ID", "P1");

    // อนุมัติ → ลบพร้อมประวัติ และไม่กระทบโครงการอื่น
    let r = s.ok(&ed, "requestProjectDelete", json!([{"projectIds": ["P1"]}, "editor1"]));
    s.ok(&a, "resolveProjectDeleteRequest", json!([r["id"], "approve", "", "admin"]));
    s.ok(&a, "deleteProject", json!(["P2", "admin"]));
    let all = s.all(&a);
    assert_eq!((len(&all["projects"]), &all["projects"][0]["ID"]), (1, &json!("P3")));
    assert_eq!((len(&all["maintenance"]), &all["maintenance"][0]["ProjectID"]), (1, &json!("P3")));
}

// ---------------------------------------------------------------- สถานะและงวด

#[test]
fn statuses_and_cycles() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);

    // 2025-03 กับ 2025-3 ต้องเป็นงวดเดียวกัน
    s.ok(&a, "updateBulkStatus", json!([[{"id": "P1", "period": "2025-03", "status": "ส่งแล้ว", "inspector": "สมชาย", "execChecked": true}, {"id": "P1", "period": "2025-7"}], "admin"]));
    let st = s.all(&a)["statuses"].clone();
    assert_eq!(st["P1_2025-3"], json!({"status": "ส่งแล้ว", "inspector": "สมชาย", "execChecked": true}));
    assert_eq!(st["P1_2025-7"]["status"], "รอนำส่ง");
    let part = s.ok(&a, "getAllData", json!([{"userName": "admin", "statusFrom": "2025-1", "statusTo": "2025-4"}]));
    assert_eq!(part["statuses"].as_object().unwrap().keys().collect::<Vec<_>>(), ["P1_2025-3"]);
    assert_eq!(part["statusesPartial"], true);

    // ปรับเลขงวด
    s.ok(&a, "updateCycleOffset", json!(["P1", 2, "admin", 14, 12]));
    let ov = s.all(&a)["cycleOverrides"]["P1"].clone();
    assert_eq!((&ov["offset"], &ov["cycleFrom"], &ov["cycleTo"]), (&json!(2), &json!(12), &json!(14)));
    // แก้ข้อมูลโดยวันเริ่มเดิม → คงค่าไว้ / เปลี่ยนวันเริ่ม → ล้างค่า
    s.ok(&a, "updateFullProject", json!(["P1", {"StartDate": "15/01/2024", "userName": "admin"}]));
    assert_eq!(s.all(&a)["cycleOverrides"]["P1"]["offset"], 2);
    s.ok(&a, "updateFullProject", json!(["P1", {"StartDate": "2024-02-01", "userName": "admin"}]));
    assert_eq!(s.all(&a)["cycleOverrides"], json!({}));
    let h = s.ok(&a, "getCycleOverrideHistory", json!(["P1", "admin"]));
    assert_eq!((len(&h["items"]), &h["items"][0]["editedBy"]), (1, &json!("admin")));
}

// ---------------------------------------------------------------- บำรุงรักษา

#[test]
fn maintenance_record_edit_delete() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    for p in ["P1", "P2"] {
        s.new_project(&a, p, &dept);
    }
    s.ok(&a, "updateMaintenanceVisit", json!([{"targetProjectIds": ["P1", "P2"], "visitNo": "1", "scheduledDate": "2025-01-01",
        "actualDateStart": "2025-01-05", "actualDate": "2025-01-07", "recorderName": "สมชาย", "remarks": "ปกติ", "userName": "admin"}]));
    let all = s.all(&a);
    assert_eq!(len(&all["maintenance"]), 2);
    let m = find(&all["maintenance"], "ProjectID", "P1").unwrap();
    assert_eq!((&m["ActualDateStart"], &m["ActualDate"], &m["RecorderName"], &m["Remarks"]), (&json!("2025-01-05"), &json!("2025-01-07"), &json!("สมชาย"), &json!("ปกติ")));

    // วันซ้ำ (แม้คนละรูปแบบ/พ.ศ.) และช่วงวันกลับด้าน
    s.denied(Some(&a), "updateMaintenanceVisit", json!([{"targetProjectIds": ["P1", "P2"], "visitNo": "2", "actualDate": "07/01/2568", "userName": "admin"}]), "ซ้ำ");
    s.denied(Some(&a), "updateMaintenanceVisit", json!([{"projectId": "P1", "visitNo": "2", "actualDateStart": "2025-02-09", "actualDate": "2025-02-01", "userName": "admin"}]), "วันสิ้นสุด");

    // แก้รอบเดิม → ไม่เกิดแถวใหม่
    s.ok(&a, "updateMaintenanceVisit", json!([{"projectId": "P1", "rowId": m["RowId"], "visitNo": "1", "actualDate": "2025-01-08", "userName": "admin"}]));
    assert_eq!(len(&s.all(&a)["maintenance"]), 2);

    // วันล้างจริงรายสาขา อยู่ในแถวเดิมและไม่ทับวันภาพรวม
    s.ok(&a, "setMaintenanceSiteActual", json!([{"rowId": m["RowId"], "siteActualDateStart": "2025-01-05", "siteActualDate": "2025-01-06", "siteRemarks": "ฝน", "siteRecorder": "ก"}, "admin"]));
    let m2 = s.row(&a, "maintenance", "RowId", m["RowId"].as_str().unwrap());
    assert_eq!((&m2["ActualDate"], &m2["SiteActualDateStart"], &m2["SiteActualDate"], &m2["SiteRemarks"]), (&json!("2025-01-08"), &json!("2025-01-05"), &json!("2025-01-06"), &json!("ฝน")));

    // หลายสาขา: ผ่านบางส่วน รายงานที่ไม่ผ่าน
    let r = s.ok(&a, "bulkUpdateMaintenanceVisits", json!([{"userName": "admin", "recorderName": "ข", "items": [
        {"projectId": "P1", "visitNo": "2", "actualDate": "2025-04-01"}, {"projectId": "P2", "visitNo": "2", "actualDate": "2025-01-07"}]}]));
    assert_eq!((&r["saved"], &r["failed"][0]["projectId"]), (&json!(1), &json!("P2")));

    s.ok(&a, "deleteMaintenanceVisit", json!([m["RowId"], "P1", "1", "admin"]));
    let all = s.all(&a);
    assert!(find(&all["maintenance"], "RowId", m["RowId"].as_str().unwrap()).is_none());
    assert_eq!(len(&all["maintenance"]), 2);
}

#[test]
fn maintenance_workflow_full_cycle() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    for p in ["P1", "P2"] {
        s.new_project(&a, p, &dept);
    }
    let start = json!([{"groupKey": "G1", "visitNo": "1", "department": dept, "targetProjectIds": ["P1", "P2"], "scheduledDate": "2025-01-01"}, "admin"]);
    let id = s.ok(&a, "startMaintWorkflow", start.clone())["workflowId"].clone();
    s.denied(Some(&a), "startMaintWorkflow", start, "กำลังดำเนินการ");
    s.ok(&a, "saveMaintWorkflowStep", json!([{"workflowId": id, "stepNo": 1, "letterNo": "มท 1/2568", "stepDate": "2025-01-02", "nextStep": 2,
        "letters": [{"no": "มท 1/2568", "date": "2025-01-02", "note": ""}, {"no": "มท 2/2568", "date": "2025-01-03", "note": "เพิ่ม"}]}, "admin"]));
    s.ok(&a, "saveMaintWorkflowStep", json!([{"workflowId": id, "stepNo": 2, "skipStep": true, "remark": "ไม่ต้องใช้", "nextStep": 3}, "admin"]));

    // อัปโหลดไฟล์ในขั้น 3 แล้วปิดงาน → ไฟล์ต้องตามไปอยู่กับประวัติ
    let up = s.upload(&a, "/files/upload", &[("userName", "admin"), ("projectId", "P1"), ("category", "maint-workflow"), ("contextId", id.as_str().unwrap()), ("folderId", "3")], ("file", "ผลล้าง.pdf", b"wash"));
    assert_eq!(up.status, 200, "{}", up.text());
    let file_id = up.json()["files"][0]["ID"].as_str().unwrap().to_string();

    let done = |d: &str| json!([{"workflowId": id, "actualDate": d, "letterNo": "มท 9", "stepDate": d}, "admin"]);
    s.denied(Some(&a), "completeMaintWorkflow", done(""), "กรุณาระบุ");
    s.ok(&a, "completeMaintWorkflow", done("2025-01-20"));
    let all = s.all(&a);
    let wf = find(&all["maintWorkflows"], "WorkflowID", id.as_str().unwrap()).unwrap_or_else(|| panic!("{}", all["maintWorkflows"]));
    assert_eq!(wf["Status"], "completed");
    assert_eq!(len(&all["maintenance"]), 2, "ต้องบันทึกประวัติครบทุกสาขา");
    assert!(wf.to_string().contains("มท 2/2568") && wf.to_string().contains("ไม่ต้องใช้"), "ข้อมูลรายขั้นหาย: {wf}");
    assert_eq!(s.download(&a, &file_id).body, b"wash");

    // เปิดแก้ไขแล้วปิดใหม่ → อัปเดตแถวเดิม ไม่เพิ่มรอบ
    s.ok(&a, "reopenMaintWorkflow", json!([id, "admin"]));
    s.ok(&a, "completeMaintWorkflow", done("2025-01-21"));
    let all = s.all(&a);
    assert_eq!(len(&all["maintenance"]), 2);
    assert!(all["maintenance"].as_array().unwrap().iter().all(|m| m["ActualDate"] == "2025-01-21"));
    assert_eq!(s.download(&a, &file_id).body, b"wash");

    // เปิดแก้ไขแล้วยกเลิก → กลับเป็นปิดงาน ไม่ใช่ทิ้ง
    s.ok(&a, "reopenMaintWorkflow", json!([id, "admin"]));
    s.ok(&a, "cancelMaintWorkflow", json!([id, "admin"]));
    assert_eq!(s.row(&a, "maintWorkflows", "WorkflowID", id.as_str().unwrap())["Status"], "completed");

    // งานใหม่ที่ยังไม่เคยปิด ยกเลิกแล้วไม่สร้างประวัติ
    let id2 = s.ok(&a, "startMaintWorkflow", json!([{"groupKey": "G1", "visitNo": "2", "department": dept, "targetProjectIds": ["P1"]}, "admin"]))["workflowId"].clone();
    s.ok(&a, "cancelMaintWorkflow", json!([id2, "admin"]));
    assert_eq!(len(&s.all(&a)["maintenance"]), 2);
}

// ---------------------------------------------------------------- ใบอนุญาต / เหตุการณ์ / คลังข้อมูล / แผนก

#[test]
fn licenses_save_renew_history() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);
    s.new_project(&a, "P2", &dept);
    let ty = s.ok(&a, "saveLicenseType", json!([{"name": "ใบทดสอบ", "alertDays": 60}, "admin"]))["id"].clone();
    let lic = |start: &str, end: &str| json!([{"projectId": "P1", "licenseTypeId": ty, "licenseNo": "L-1", "startDate": start, "expiryDate": end}, "admin"]);
    s.denied(Some(&a), "saveProjectLicense", lic("2024-01-01", "2023-01-01"), "หลังวันเริ่ม");
    let id = s.ok(&a, "saveProjectLicense", lic("2020-01-01", "2021-01-01"))["id"].clone();
    s.denied(Some(&a), "deleteLicenseType", json!([ty, "admin"]), "ใช้ประเภทนี้");

    let page = |f: Value| s.ok(&a, "getLicenseRenewalPage", json!([f, "admin"]));
    assert_eq!(page(json!({}))["summary"], json!({"expired": 1, "alert": 0, "ok": 0, "missing": 1}));
    assert_eq!(page(json!({"statusFilter": "missing"}))["rows"][0]["project"]["ID"], "P2");

    s.ok(&a, "updateLicenseRenewalStatus", json!([{"id": id, "renewalStatus": "in_progress"}, "admin"]));
    assert_eq!(s.row(&a, "projectLicenses", "ID", id.as_str().unwrap())["RenewalStatus"], "in_progress");
    let r = s.ok(&a, "quickRenewLicense", json!([{"sourceId": id, "licenseNo": "L-2", "startDate": "2021-01-01", "expiryDate": "2099-01-01"}, "admin"]));
    let all = s.all(&a);
    let now = find(&all["projectLicenses"], "ID", id.as_str().unwrap()).unwrap();
    assert_eq!((&now["LicenseNo"], &now["ExpiryDate"]), (&json!("L-2"), &json!("2099-01-01")));
    let old = find(&all["projectLicenseHistory"], "ID", r["historyId"].as_str().unwrap()).unwrap();
    assert_eq!((&old["LicenseNo"], &old["ExpiryDate"]), (&json!("L-1"), &json!("2021-01-01")));
    assert_eq!(page(json!({}))["summary"]["ok"], 1);

    s.ok(&a, "saveLicenseHistoryEntry", json!([{"id": r["historyId"], "licenseNo": "L-1แก้", "startDate": "2020-01-01", "expiryDate": "2021-01-01"}, "admin"]));
    assert_eq!(s.all(&a)["projectLicenseHistory"][0]["LicenseNo"], "L-1แก้");
    s.ok(&a, "deleteProjectLicense", json!([id, "admin"]));
    assert!(s.all(&a)["projectLicenses"].is_null());
    s.ok(&a, "deleteLicenseType", json!([ty, "admin"]));
}

#[test]
fn incidents_save_search_delete() {
    let s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);
    s.new_project(&a, "P2", &dept);
    let id = s.ok(&a, "saveProjectIncident", json!([{"projectId": "P1", "eventDate": "2025-03-01", "caseTitle": "แผงแตก", "description": "พายุ",
        "letterNo": "V-1", "status": "open", "category": "insurance", "recorderName": "สมชาย"}, "admin"]))["id"].clone();
    s.ok(&a, "saveProjectIncident", json!([{"projectId": "P2", "eventDate": "2024-03-01", "title": "อินเวอร์เตอร์เสีย"}, "admin"]));
    s.denied(Some(&a), "saveProjectIncident", json!([{"projectId": "P1", "title": "x"}, "admin"]), "วันที่");

    let find_n = |f: Value| s.ok(&a, "searchProjectIncidents", json!([f, "admin"]));
    assert_eq!(find_n(json!({}))["total"], 2);
    assert_eq!(find_n(json!({}))["eventYearsBE"], json!([2568, 2567]));
    for f in [json!({"q": "พายุ"}), json!({"q": "v-1"}), json!({"projectId": "P1"}), json!({"eventYearBE": 2568}), json!({"categoryFilter": "insurance"})] {
        let r = find_n(f.clone());
        assert_eq!((&r["total"], &r["items"][0]["ID"]), (&json!(1), &id), "ตัวกรอง {f}");
    }
    s.ok(&a, "saveProjectIncident", json!([{"id": id, "projectId": "P1", "eventDate": "2025-03-01", "caseTitle": "แผงแตก", "status": "closed"}, "admin"]));
    assert_eq!(find_n(json!({"statusFilter": "closed"}))["total"], 1);
    assert_eq!(find_n(json!({}))["total"], 2, "แก้ไขต้องไม่เพิ่มรายการ");
    s.ok(&a, "deleteProjectIncident", json!([id, "admin"]));
    assert_eq!(find_n(json!({}))["total"], 1);
}

#[test]
fn vault_passwords_and_department_isolation() {
    let s = Server::start();
    let a = s.admin();
    let (d1, d2) = (s.new_dept(&a, "แผนกหนึ่ง", "D1"), s.new_dept(&a, "แผนกสอง", "D2"));
    let e1 = s.new_user(&a, "e1", "editor", &d1);
    let e2 = s.new_user(&a, "e2", "editor", &d2);
    let id = s.ok(&e1, "saveDeptVaultItem", json!([{"departmentId": d1, "category": "credential", "title": "ระบบ A", "username": "u", "password": "ลับ#1"}, "e1"]))["id"].clone();
    let list = s.ok(&e1, "listDeptVault", json!(["e1"]));
    assert_eq!(len(&list["items"]), 1);
    assert!(!list.to_string().contains("ลับ#1"), "รายการต้องไม่มีรหัสผ่าน");
    assert_eq!(len(&s.ok(&e2, "listDeptVault", json!(["e2"]))["items"]), 0);
    s.denied(Some(&e2), "revealDeptVaultPassword", json!([id, "e2"]), "ไม่มีสิทธิ์");
    s.denied(Some(&e2), "deleteDeptVaultItem", json!([id, "e2"]), "ไม่มีสิทธิ์");
    // แก้หัวข้อโดยไม่กรอกรหัส → รหัสเดิมต้องอยู่
    s.ok(&e1, "saveDeptVaultItem", json!([{"id": id, "departmentId": d1, "category": "credential", "title": "ระบบ B"}, "e1"]));
    assert_eq!(s.ok(&a, "revealDeptVaultPassword", json!([id, "admin"]))["password"], "ลับ#1");
    s.ok(&e1, "deleteDeptVaultItem", json!([id, "e1"]));
    s.denied(Some(&a), "revealDeptVaultPassword", json!([id, "admin"]), "ไม่พบ");
}

#[test]
fn departments_rename_and_delete() {
    let s = Server::start();
    let a = s.admin();
    let id = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.denied(Some(&a), "saveDepartment", json!([{"name": "ซ้ำ", "code": "d1"}, "admin"]), "อยู่แล้ว");
    s.new_project(&a, "P1", &id);
    s.ok(&a, "saveDepartment", json!([{"id": id, "name": "ชื่อใหม่", "contactName": "หัวหน้า"}, "admin"]));
    assert_eq!(s.row(&a, "projects", "ID", "P1")["Department"], "ชื่อใหม่");
    assert_eq!(s.ok(&a, "getDepartmentUsage", json!([id, "admin"]))["usage"]["projects"], 1);
    // ใช้งานอยู่ = ปิดใช้งานเท่านั้น
    assert_eq!(s.ok(&a, "deleteDepartment", json!([id, "admin"]))["softDeleted"], true);
    assert_eq!(s.row(&a, "projects", "ID", "P1")["DepartmentID"], json!(id));
    s.ok(&a, "addDepartment", json!(["ว่าง", "", "admin"]));
    let list = s.ok(&a, "getAdminDepartmentList", json!(["admin"]));
    let empty = find(&list["departments"], "name", "ว่าง").unwrap()["id"].clone();
    assert_eq!(s.ok(&a, "deleteDepartment", json!([empty, "admin"]))["softDeleted"], false);
}

// ---------------------------------------------------------------- ไฟล์และสำรองข้อมูล

#[test]
fn files_upload_download_move_delete() {
    let s = Server::start();
    let a = s.admin();
    let (d1, d2) = (s.new_dept(&a, "แผนกหนึ่ง", "D1"), s.new_dept(&a, "แผนกสอง", "D2"));
    s.new_project(&a, "P1", &d1);
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let folder = s.ok(&a, "createCustomFolder", json!(["P1", "แบบแปลน", "admin"]))["id"].clone();
    let fid = folder.as_str().unwrap();
    let form = [("userName", "admin"), ("projectId", "P1"), ("category", "custom"), ("folderId", fid)];
    let up = s.upload(&a, "/files/upload", &form, ("file", "แบบ ก.pdf", &data));
    assert_eq!(up.status, 200, "{}", up.text());
    let id = up.json()["files"][0]["ID"].as_str().unwrap().to_string();

    let get = s.download(&a, &id);
    assert_eq!((get.status, get.body == data), (200, true), "ไฟล์ที่ดาวน์โหลดต้องตรงกับที่อัปโหลด");
    assert!(get.header("content-disposition").contains("แบบ ก.pdf"));

    // ไม่มี session / คนละแผนก
    assert_eq!(s.get(&format!("/files/download?id={id}&userName=admin")).status, 403);
    let e2 = s.new_user(&a, "e2", "editor", &d2);
    let form2 = [("userName", "e2"), ("projectId", "P1"), ("category", "custom"), ("folderId", fid)];
    assert_eq!(s.upload(&e2, "/files/upload", &form2, ("file", "x.pdf", b"x")).status, 403);

    let files = |q: Value| s.ok(&a, "listProjectFiles", json!([q, "admin"]))["files"].clone();
    s.ok(&a, "renameProjectFile", json!([id, "ชื่อใหม่.pdf", "admin"]));
    assert_eq!(files(json!({"projectId": "P1"}))[0]["DisplayName"], "ชื่อใหม่.pdf");
    let f2 = s.ok(&a, "createCustomFolder", json!(["P1", "รูปถ่าย", "admin"]))["id"].clone();
    s.ok(&a, "moveProjectFile", json!([{"fileId": id, "targetCategory": "custom", "targetFolderId": f2}, "admin"]));
    assert_eq!(len(&files(json!({"projectId": "P1", "folderId": f2}))), 1);
    assert_eq!(len(&s.ok(&a, "listCustomFolders", json!(["P1", "admin"]))["folders"]), 2);
    // ย้ายโครงการไปแผนกอื่น ไฟล์ต้องยังเปิดได้
    s.ok(&a, "updateFullProject", json!(["P1", {"DepartmentID": d2, "userName": "admin"}]));
    assert!(s.download(&a, &id).body == data, "ไฟล์หายหลังย้ายแผนก");

    s.ok(&a, "deleteProjectFile", json!([id, "admin"]));
    assert_eq!(s.download(&a, &id).status, 404);
    s.ok(&a, "deleteCustomFolder", json!([folder, "admin"]));
}

#[test]
fn backup_restore_brings_everything_back() {
    let mut s = Server::start();
    let a = s.admin();
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);
    let up = s.upload(&a, "/files/upload", &[("userName", "admin"), ("projectId", "P1"), ("category", "project")], ("file", "a.txt", b"original"));
    assert_eq!(up.status, 200, "{}", up.text());
    let file = up.json()["files"][0]["ID"].as_str().unwrap().to_string();

    let b = s.ok(&a, "createDatabaseBackup", json!(["admin", {"mode": "full"}]));
    let zip = s.get(&format!("/backup/download?userName=admin&token={}&file={}", a.token, b["file"].as_str().unwrap()));
    assert_eq!((zip.status, &zip.body[..2]), (200, &b"PK"[..]));
    assert_eq!(s.get(&format!("/backup/download?userName=admin&file={}", b["file"].as_str().unwrap())).status, 403);

    s.ok(&a, "deleteProject", json!(["P1", "admin"]));
    s.new_project(&a, "P2", &dept);
    // ไฟล์เสียต้องไม่ทำลายข้อมูลปัจจุบัน
    let bad = s.upload(&a, "/backup/restore", &[("userName", "admin")], ("file", "bad.zip", b"not a zip"));
    assert_eq!(bad.json()["status"], "error");
    s.row(&a, "projects", "ID", "P2");

    let r = s.upload(&a, "/backup/restore", &[("userName", "admin")], ("file", "b.zip", &zip.body));
    assert_eq!((r.status, &r.json()["status"]), (200, &json!("success")), "{}", r.text());
    let check = |s: &Server| {
        let a = s.admin();
        let all = s.all(&a);
        assert_eq!((len(&all["projects"]), &all["projects"][0]["ID"]), (1, &json!("P1")));
        assert_eq!(s.download(&a, &file).body, b"original");
    };
    check(&s);
    // ปิดกะทันหันแล้วเปิดใหม่ ข้อมูลต้องยังอยู่
    s.restart();
    check(&s);
}

/// ย้ายข้อมูลข้ามเครื่อง: ดาวน์โหลดจากเครื่องหนึ่ง แล้วอัปโหลดไปอัปเดตอีกเครื่อง
#[test]
fn backup_upload_database_from_another_machine() {
    let src = Server::start();
    let a = src.admin();
    let dept = src.new_dept(&a, "แผนกต้นทาง", "D1");
    src.new_project(&a, "NEW1", &dept);
    src.new_project(&a, "NEW2", &dept);
    let b = src.ok(&a, "createDatabaseBackup", json!(["admin", {"mode": "data"}]));
    let list = src.ok(&a, "listBackups", json!(["admin", ""]));
    assert_eq!((len(&list["items"]), &list["items"][0]["file"]), (1, &b["file"]));
    let zip = src.get(&format!("/backup/download?userName=admin&token={}&file={}", a.token, b["file"].as_str().unwrap()));
    assert!(zip.header("content-disposition").starts_with("attachment"));
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("external.db");
    let mut ar = zip::ZipArchive::new(std::io::Cursor::new(&zip.body)).unwrap();
    std::io::copy(&mut ar.by_name("data.sqlite").unwrap(), &mut std::fs::File::create(&path).unwrap()).unwrap();
    let db = std::fs::read(&path).unwrap();

    let dst = Server::start();
    let a = dst.admin();
    let dept = dst.new_dept(&a, "แผนกปลายทาง", "D9");
    dst.new_project(&a, "OLD", &dept);
    let editor = dst.new_user(&a, "editor1", "editor", &dept);
    let send = |u: &User, path: &str, name: &str, data: &[u8]| dst.upload(u, path, &[("userName", &u.name)], ("file", name, data));
    let ids = || {
        let all = dst.all(&dst.admin());
        let mut v: Vec<String> = all["projects"].as_array().unwrap().iter().map(|p| p["ID"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    };

    // เฉพาะผู้ดูแลระบบ
    for p in ["/backup/inspect", "/backup/restore"] {
        assert_eq!(send(&editor, p, "external.db", &db).status, 403, "{p}");
    }
    dst.denied(Some(&editor), "listBackups", json!(["editor1", ""]), "ไม่มีสิทธิ์");

    // ไฟล์ที่ไม่ควรรับ: ต้องถูกปฏิเสธและข้อมูลเดิมไม่เปลี่ยน
    let variant = |name: &str, sql: &str, base: Option<&[u8]>| {
        let p = tmp.path().join(name);
        if let Some(b) = base {
            std::fs::write(&p, b).unwrap();
        }
        rusqlite::Connection::open(&p).unwrap().execute_batch(sql).unwrap();
        std::fs::read(&p).unwrap()
    };
    let other = variant("other.db", "CREATE TABLE projects(id TEXT); CREATE TABLE bills(id TEXT);", None);
    let no_admin = variant("noadmin.db", "UPDATE users SET role='viewer'", Some(&db));
    let trigger = variant("trigger.db", "CREATE TRIGGER x AFTER INSERT ON logs BEGIN DELETE FROM projects; END", Some(&db));
    let cut = &db[..db.len() / 2];
    for (name, data, why) in [
        ("other.db", &other[..], "ไม่ใช่ฐานข้อมูลของ SAM"),
        ("noadmin.db", &no_admin[..], "ไม่มีบัญชีผู้ดูแลระบบ"),
        ("trigger.db", &trigger[..], "trigger"),
        ("cut.db", cut, "ฐานข้อมูล"),
        ("text.db", b"hello", "SQLite"),
        ("x.txt", &db[..], "รองรับเฉพาะ"),
    ] {
        for p in ["/backup/inspect", "/backup/restore"] {
            let r = send(&a, p, name, data).json();
            assert_eq!(r["status"], "error", "{p} {name}");
            assert!(r["message"].as_str().unwrap().contains(why), "{p} {name}: {r}");
        }
    }
    assert_eq!(ids(), ["OLD"]);

    // ตรวจไฟล์: เทียบให้ดูโดยไม่เขียน
    let r = send(&a, "/backup/inspect", "external.db", &db).json();
    assert_eq!((&r["file"]["projects"], &r["current"]["projects"], &r["hasUploads"]), (&json!(2), &json!(1), &json!(false)), "{r}");
    assert!(!r["file"]["lastChange"].as_str().unwrap().is_empty());
    assert_eq!(ids(), ["OLD"]);

    // ใช้จริง
    let r = send(&a, "/backup/restore", "external.db", &db).json();
    assert_eq!(r["status"], "success", "{r}");
    assert_eq!(ids(), ["NEW1", "NEW2"]);

    // ข้อมูลก่อนแทนที่ต้องย้อนกลับได้
    let a = dst.admin();
    let prev = dst.get(&format!("/backup/download?userName=admin&token={}&file={}", a.token, r["previousBackup"].as_str().unwrap()));
    assert_eq!(send(&a, "/backup/restore", "prev.zip", &prev.body).json()["status"], "success");
    assert_eq!(ids(), ["OLD"]);
}

/// สองเครื่องเริ่มจากข้อมูลชุดเดียวกัน แล้วต่างคนต่างแก้: รวมกลับโดยเลือกได้ทีละรายการ
#[test]
fn backup_merge_lets_user_choose_each_difference() {
    let here = Server::start();
    let a = here.admin();
    let dept = here.new_dept(&a, "แผนกหนึ่ง", "D1");
    for p in ["P1", "P2", "P3"] {
        here.new_project(&a, p, &dept);
    }
    let backup = |s: &Server, u: &User, mode: &str| {
        let b = s.ok(u, "createDatabaseBackup", json!(["admin", {"mode": mode}]));
        s.get(&format!("/backup/download?userName=admin&token={}&file={}", u.token, b["file"].as_str().unwrap())).body
    };
    let send = |s: &Server, u: &User, path: &str, choices: &Value, data: &[u8]| {
        s.upload(u, path, &[("userName", &u.name), ("choices", &choices.to_string())], ("file", "b.zip", data))
    };
    let other = Server::start();
    let base = backup(&here, &a, "full");
    assert_eq!(send(&other, &other.admin(), "/backup/restore", &json!({}), &base).json()["status"], "success");
    let o = other.admin();

    // อีกเครื่อง: แก้ P1, เพิ่ม P9 ในแผนกใหม่, บันทึกรอบ 1 ของ P2, สถานะ, ไฟล์แนบ, รหัสผ่านแผนก
    other.ok(&o, "updateFullProject", json!(["P1", {"Remarks": "จากไฟล์", "userName": "admin"}]));
    let d2 = other.new_dept(&o, "แผนกของอีกเครื่อง", "X2");
    other.new_project(&o, "P9", &d2);
    let maint = |date: &str, note: &str| json!([{"projectId": "P2", "targetProjectIds": ["P2"], "visitNo": "1", "scheduledDate": "2024-01-01", "actualDate": date, "remarks": note, "userName": "admin"}]);
    other.ok(&o, "updateMaintenanceVisit", maint("2024-01-10", "ของไฟล์"));
    other.ok(&o, "updateBulkStatus", json!([[{"id": "P1", "period": "2024-1", "status": "ส่งแล้ว", "inspector": "ข"}], "admin"]));
    let up = other.upload(&o, "/files/upload", &[("userName", "admin"), ("projectId", "P9"), ("category", "project")], ("file", "a.txt", b"attached"));
    let file_id = up.json()["files"][0]["ID"].as_str().unwrap().to_string();

    // เครื่องนี้: แก้ P1 ต่างออกไป, แผนกใหม่ได้รหัสชนกัน, รอบ 1 ของ P2 คนละวัน, ลบ P3, เพิ่ม P5
    here.ok(&a, "updateFullProject", json!(["P1", {"Remarks": "ของระบบ", "userName": "admin"}]));
    let d2_here = here.new_dept(&a, "แผนกของเครื่องนี้", "H2");
    assert_eq!(d2, d2_here, "ต้องทดสอบกรณีรหัสแผนกชนกัน");
    here.new_project(&a, "P5", &d2_here);
    here.ok(&a, "updateMaintenanceVisit", maint("2024-01-20", "ของระบบ"));
    here.ok(&a, "updateBulkStatus", json!([[{"id": "P1", "period": "2024-1", "status": "รอนำส่ง", "inspector": "ก"}], "admin"]));
    here.ok(&a, "deleteProject", json!(["P3", "admin"]));

    let file = backup(&other, &o, "full");
    let plan = send(&here, &a, "/backup/merge-plan", &json!({}), &file).json();
    assert_eq!(plan["status"], "success", "{plan}");
    let conflicts = |label: &str| find(&plan["groups"], "label", label).unwrap_or_else(|| panic!("ไม่มีหมวด {label}: {plan}"))["conflicts"].as_array().unwrap().clone();
    assert_eq!((conflicts("โครงการ").len(), conflicts("บำรุงรักษา").len(), conflicts("สถานะรายงวด").len()), (2, 1, 1), "{plan}");
    assert_eq!(plan["totals"]["conflicts"], 4, "{plan}");
    let p1 = conflicts("โครงการ").into_iter().find(|c| c["title"].as_str().unwrap().contains("P1")).unwrap();
    assert_eq!(p1["fields"], json!([["หมายเหตุ", "ของระบบ", "จากไฟล์"]]));
    assert!(!p1["hereAt"].as_str().unwrap().is_empty() && !p1["fileAt"].as_str().unwrap().is_empty());

    // เลือกไม่ครบ = ไม่บันทึกอะไร / ผู้แก้ไขทั่วไปใช้ไม่ได้
    let editor = here.new_user(&a, "editor1", "editor", &dept);
    assert_eq!(send(&here, &editor, "/backup/merge-plan", &json!({}), &file).status, 403);
    assert_eq!(send(&here, &editor, "/backup/merge", &json!({}), &file).status, 403);
    let r = send(&here, &a, "/backup/merge", &json!({}), &file).json();
    assert!(r["status"] == "error" && r["message"].as_str().unwrap().contains("ยังไม่ได้เลือก"), "{r}");
    let ids = |all: &Value| {
        let mut v: Vec<String> = all["projects"].as_array().unwrap().iter().map(|p| p["ID"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    };
    assert_eq!(ids(&here.all(&a)), ["P1", "P2", "P5"]);

    // P1 ใช้จากไฟล์, P3 คงลบ, บำรุงรักษาใช้ของระบบ, สถานะใช้จากไฟล์
    let mut choices = json!({});
    for c in conflicts("โครงการ") {
        choices[c["key"].as_str().unwrap()] = json!(if c["key"] == p1["key"] { "file" } else { "here" });
    }
    choices[conflicts("บำรุงรักษา")[0]["key"].as_str().unwrap()] = json!("here");
    choices[conflicts("สถานะรายงวด")[0]["key"].as_str().unwrap()] = json!("file");

    // ข้อมูลเปลี่ยนหลังเปิดหน้าเลือก: คำตอบเก่าต้องใช้ไม่ได้
    here.ok(&a, "updateFullProject", json!(["P1", {"Remarks": "แก้ระหว่างเลือก", "userName": "admin"}]));
    assert_eq!(send(&here, &a, "/backup/merge", &choices, &file).json()["status"], "error");
    here.ok(&a, "updateFullProject", json!(["P1", {"Remarks": "ของระบบ", "userName": "admin"}]));

    let r = send(&here, &a, "/backup/merge", &choices, &file).json();
    assert_eq!(r["status"], "success", "{r}");
    assert_eq!((&r["replaced"], &r["kept"]), (&json!(2), &json!(2)), "{r}");
    let all = here.all(&a);
    assert_eq!(ids(&all), ["P1", "P2", "P5", "P9"]);
    assert_eq!(here.row(&a, "projects", "ID", "P1")["Remarks"], "จากไฟล์");
    let m = all["maintenance"].as_array().unwrap();
    assert_eq!((m.len(), &m[0]["Remarks"]), (1, &json!("ของระบบ")), "{m:?}");
    assert!(all.to_string().contains("ส่งแล้ว"));

    // แผนกที่รหัสชนกันต้องไม่ปนกัน
    let dept_name = |p: &str| {
        let id = here.row(&a, "projects", "ID", p)["DepartmentID"].as_str().unwrap().to_string();
        let c = rusqlite::Connection::open(here.dir.join("data.sqlite")).unwrap();
        c.query_row("SELECT name FROM departments WHERE id=?", [id], |r| r.get::<_, String>(0)).unwrap()
    };
    assert_eq!((dept_name("P5").as_str(), dept_name("P9").as_str()), ("แผนกของเครื่องนี้", "แผนกของอีกเครื่อง"));
    assert_eq!(here.download(&a, &file_id).body, b"attached");

    // รวมไฟล์เดิมซ้ำ: ไม่มีอะไรเพิ่ม เหลือถามเฉพาะที่เลือกคงไว้
    let again = send(&here, &a, "/backup/merge-plan", &json!({}), &file).json();
    assert_eq!((&again["totals"]["new"], &again["totals"]["conflicts"]), (&json!(0), &json!(2)), "{again}");
}

/// ไฟล์จากเวอร์ชันแรกรวมเข้าระบบใหม่ได้ครบทุกตาราง และรหัสผ่านแผนกยังอ่านได้
#[test]
fn backup_merge_old_version_file() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("old.db");
    rusqlite::Connection::open(&p).unwrap().execute_batch(include_str!("fixtures/data_v1.0.0.sql")).unwrap();
    let db = std::fs::read(&p).unwrap();
    let s = Server::start();
    let a = s.admin();
    let send = |path: &str, choices: &Value| s.upload(&a, path, &[("userName", "admin"), ("choices", &choices.to_string())], ("file", "old.db", &db)).json();
    let plan = send("/backup/merge-plan", &json!({}));
    assert_eq!(plan["status"], "success", "{plan}");
    assert!(plan["notices"].to_string().contains("ไฟล์แนบ"), "{plan}");
    let mut choices = json!({});
    for g in plan["groups"].as_array().unwrap() {
        for c in g["conflicts"].as_array().unwrap() {
            choices[c["key"].as_str().unwrap()] = json!("file");
        }
    }
    let r = send("/backup/merge", &choices);
    assert_eq!(r["status"], "success", "{r}");
    let c = rusqlite::Connection::open(s.dir.join("data.sqlite")).unwrap();
    for (t, n) in [("projects", 2), ("maintenance", 1), ("statuses", 1), ("maint_workflow", 1), ("maint_workflow_steps", 1), ("project_licenses", 1), ("project_license_history", 1), ("project_incidents", 1), ("dept_vault", 1), ("cycle_overrides", 1), ("cycle_override_history", 1)] {
        assert_eq!(c.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).unwrap(), n, "{t}");
    }
    let plain = |conn: &rusqlite::Connection| {
        let q = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &q("SELECT password_enc FROM dept_vault")[4..]).unwrap();
        let k = q("SELECT value FROM settings WHERE key='VAULT_SECRET'").into_bytes();
        raw.iter().enumerate().map(|(i, b)| b ^ k[i % k.len()]).collect::<Vec<u8>>()
    };
    assert_eq!(plain(&c), plain(&rusqlite::Connection::open(&p).unwrap()));
    let again = send("/backup/merge-plan", &json!({}));
    assert_eq!((&again["totals"]["new"], &again["totals"]["conflicts"]), (&json!(0), &json!(0)), "{again}");
}

// ---------------------------------------------------------------- ระบบ

#[test]
fn system_settings_notifications_audit_stop() {
    let mut s = Server::start();
    let a = s.admin();
    let r = s.ok(&a, "updateSystemSettings", json!(["ประกาศ", true, "admin", "ระยะ", 60, "rose"]));
    let want = [("BannerText", "ประกาศ"), ("BannerActive", "true"), ("BannerColor", "rose"), ("phaseLabel", "ระยะ"), ("sessionTimeoutMinutes", "60")];
    for (k, v) in want {
        assert_eq!(r["settings"][k], v, "{k}");
        assert_eq!(s.all(&a)["settings"][k], v, "{k}");
    }

    s.ok(&a, "updateAutoBackupSettings", json!([{"enabled": false, "intervalHours": 12, "mode": "full", "keepCount": 5}, "admin"]));
    let b = s.ok(&a, "getAutoBackupSettings", json!(["admin"]));
    assert_eq!((&b["intervalHours"], &b["mode"], &b["keepCount"]), (&json!(12), &json!("full"), &json!(5)));

    s.ok(&a, "updateNotificationSettings", json!([{"enabled": false, "emailEnabled": true, "smtpHost": "mail.test", "smtpPort": 25, "smtpPass": "ลับ", "globalEmails": "a@example.com"}, "admin"]));
    let n = s.ok(&a, "getNotificationSettings", json!(["admin"]));
    assert_eq!((&n["smtpHost"], &n["smtpPassSet"], &n["globalEmails"]), (&json!("mail.test"), &json!(true), &json!("a@example.com")));
    assert!(!n.to_string().contains("ลับ"), "ห้ามส่งรหัส SMTP ออกมา");
    s.ok(&a, "listNotificationLog", json!(["admin", {}]));

    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    s.new_project(&a, "P1", &dept);
    s.ok(&a, "updateFullProject", json!(["P1", {"ProjectName": "x", "userName": "admin"}]));
    let l = s.ok(&a, "searchAuditLogs", json!([{"userName": "admin", "entityType": "PROJECT"}]));
    assert_eq!((&l["total"], &l["items"][0]["EntityID"]), (&json!(1), &json!("P1")));

    let st = s.ok(&a, "getSystemStatus", json!(["admin"]));
    assert_eq!((&st["projectCount"], &st["version"]), (&json!(1), &json!(env!("CARGO_PKG_VERSION"))));
    assert_eq!(s.ok(&a, "getUpdateStatus", json!(["admin"]))["currentVersion"], env!("CARGO_PKG_VERSION"));

    // ปุ่มหยุดเซิร์ฟเวอร์
    s.ok(&a, "stopServer", json!(["admin"]));
    assert!(s.wait_exit(std::time::Duration::from_secs(15)), "เซิร์ฟเวอร์ไม่ยอมปิด");
}

#[test]
fn system_multi_device_sync_and_export() {
    let s = Server::start();
    let a = s.admin();
    let ver = || s.call(None, "getDataVersion", json!([]))["version"].as_u64().unwrap();
    let v0 = ver();
    s.all(&a);
    assert_eq!(ver(), v0, "การอ่านต้องไม่ทำให้เครื่องอื่นรีเฟรช");
    let dept = s.new_dept(&a, "แผนกหนึ่ง", "D1");
    assert!(ver() > v0);
    let v1 = ver();
    s.denied(None, "saveProject", json!([project("X", &dept, "admin")]), "session");
    assert_eq!(ver(), v1, "คำขอที่ถูกปฏิเสธต้องไม่เปลี่ยนเวอร์ชัน");
    s.new_project(&a, "P1", &dept);

    assert_eq!(s.get("/?action=export").status, 401);
    let ex = s.get("/?action=export&username=admin&password=admin");
    assert_eq!(ex.status, 200);
    assert!(ex.text().contains("โครงการ P1"));

    let bad = s.rpc_raw(None, "ไม่มีฟังก์ชันนี้", json!([])).json();
    assert_eq!(bad["status"], "error");
}

/// หน้าเว็บอ่านคีย์เหล่านี้จาก getAllData — ห้ามหายหรือเปลี่ยนชื่อ
#[test]
fn get_all_data_keeps_keys_used_by_ui() {
    let s = Server::start();
    let a = s.admin();
    let all = s.all(&a);
    for k in ["projects", "departments", "statuses", "maintenance", "maintWorkflows", "companies", "cycleOverrides", "careOwners", "careModes",
        "cycleOverrideMeta", "settings", "licenseTypes", "projectLicenses", "projectLicenseHistory", "projectIncidents", "statusesPartial",
        "publicReadOnly", "logs", "auditLogs", "projectDeleteRequests"] {
        assert!(all.get(k).is_some(), "getAllData ไม่มีคีย์ {k}");
    }
}
