//! เทสอัปเดตจากเวอร์ชันเก่า: เปิดเวอร์ชันปัจจุบันด้วยฐานข้อมูลที่ v1.0.0 สร้างไว้ แล้วข้อมูลเดิมต้องครบและใช้งานต่อได้
//! ถ้าเพิ่ม/แก้ schema แล้วเทสนี้ตก = ผู้ใช้ที่อัปเดตอัตโนมัติจะเจอปัญหาเดียวกัน
mod common;
use common::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

const OLD_DATA: &str = include_str!("fixtures/data_v1.0.0.sql");

fn install_old_data(dir: &Path) {
    let c = rusqlite::Connection::open(dir.join("data.sqlite")).unwrap();
    c.execute_batch(OLD_DATA).unwrap();
    let (rel, name): (String, String) = c.query_row("SELECT disk_rel_dir,storage_name FROM project_file_meta", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let d = dir.join("uploads").join(rel);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(name), b"old file").unwrap();
}

/// ทุกแถวของทุกตาราง: { ตาราง: [ {คอลัมน์: ค่า} ] }
fn dump(dir: &Path) -> BTreeMap<String, Vec<BTreeMap<String, String>>> {
    let c = rusqlite::Connection::open(dir.join("data.sqlite")).unwrap();
    let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'").unwrap();
    let tables: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    tables
        .into_iter()
        .map(|t| {
            let mut st = c.prepare(&format!("SELECT * FROM \"{t}\"")).unwrap();
            let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
            let rows = st
                .query_map([], |r| cols.iter().enumerate().map(|(i, n)| Ok((n.clone(), format!("{:?}", r.get_ref(i)?.to_owned_value())))).collect())
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            (t, rows)
        })
        .collect()
}
trait Owned {
    fn to_owned_value(&self) -> rusqlite::types::Value;
}
impl Owned for rusqlite::types::ValueRef<'_> {
    fn to_owned_value(&self) -> rusqlite::types::Value {
        (*self).into()
    }
}

#[test]
fn upgrade_from_v1_0_0_keeps_every_row() {
    let mut before = BTreeMap::new();
    let mut s = Server::start_with(|dir| {
        install_old_data(dir);
        before = dump(dir);
    });
    for round in ["เปิดครั้งแรกหลังอัปเดต", "เปิดซ้ำ"] {
        let after = dump(&s.dir);
        for (t, rows) in &before {
            let now = after.get(t).unwrap_or_else(|| panic!("{round}: ตาราง {t} หายไป"));
            for row in rows {
                // แถวเดิมต้องยังอยู่ ค่าที่มีอยู่ห้ามเปลี่ยน (เพิ่มคอลัมน์ใหม่ หรือเติมช่องที่เคยว่างได้)
                let kept = |n: &BTreeMap<String, String>| row.iter().all(|(k, v)| n.get(k).is_some_and(|x| x == v || v == "Text(\"\")" || v == "Null"));
                assert!(now.iter().any(kept), "{round}: ข้อมูลใน {t} หายหรือเปลี่ยน: {row:?}");
            }
        }
        s.restart();
    }
}

#[test]
fn upgrade_from_v1_0_0_still_works_for_users() {
    let s = Server::start_with(install_old_data);
    let a = s.admin();
    let ed = s.login("editor-old", "old-pass-1");
    let all = s.all(&a);
    let p = find(&all["projects"], "ID", "PRJ-OLD1").unwrap();
    assert_eq!((&p["ProjectName"], &p["Department"], &p["TrialPeriod"]), (&json!("โครงการเดิม 1"), &json!("แผนกเดิม"), &json!(true)));
    assert_eq!(all["statuses"]["PRJ-OLD1_2024-1"]["inspector"], "ผู้ตรวจเดิม");
    assert_eq!(all["cycleOverrides"]["PRJ-OLD2"]["offset"], 3);
    assert_eq!(all["settings"]["BannerText"], "ประกาศเดิม");
    assert_eq!(all["maintenance"][0]["ActualDate"], "2024-01-09");
    assert_eq!(all["projectIncidents"][0]["CaseTitle"], "เหตุการณ์เดิม");
    assert_eq!(all["projectLicenses"][0]["LicenseNo"], "OLD-L2");
    assert_eq!(all["projectLicenseHistory"][0]["LicenseNo"], "OLD-L1");

    // รหัสในคลังและไฟล์เดิมต้องเปิดได้
    let v = s.ok(&ed, "listDeptVault", json!(["editor-old"]))["items"][0]["ID"].clone();
    assert_eq!(s.ok(&a, "revealDeptVaultPassword", json!([v, "admin"]))["password"], "vault-old-1");
    let f = s.ok(&ed, "listProjectFiles", json!([{"projectId": "PRJ-OLD1"}, "editor-old"]))["files"][0]["ID"].clone();
    assert_eq!(s.download(&ed, f.as_str().unwrap()).body, b"old file");

    // งานที่ค้างจากเวอร์ชันเก่าทำต่อจนจบได้
    let wf = all["maintWorkflows"][0]["WorkflowID"].clone();
    s.ok(&ed, "completeMaintWorkflow", json!([{"workflowId": wf, "actualDate": "2024-04-01"}, "editor-old"]));
    s.ok(&ed, "updateFullProject", json!(["PRJ-OLD1", {"ProjectName": "แก้หลังอัปเดต", "userName": "editor-old"}]));
    assert_eq!(len(&s.all(&a)["maintenance"]), 2);
}
