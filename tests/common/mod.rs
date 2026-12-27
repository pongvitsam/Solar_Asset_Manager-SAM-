//! เครื่องมือสำหรับเทส: เปิด sam-server ตัวจริงด้วยโฟลเดอร์/ฐานข้อมูลชั่วคราว แล้วเรียกผ่าน HTTP เหมือนหน้าเว็บ
//! ไม่แตะ data.sqlite / uploads / server.env ของจริง และไม่ต่ออินเทอร์เน็ต
#![allow(dead_code)]
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Server {
    child: Option<Child>,
    pub base: String,
    pub dir: PathBuf,
    agent: ureq::Agent,
    // ต้องอยู่ท้ายสุด: ลบโฟลเดอร์หลังปิดโปรเซสแล้ว
    _tmp: tempfile::TempDir,
}

pub struct Http {
    pub status: u16,
    pub headers: ureq::http::HeaderMap,
    pub body: Vec<u8>,
}
impl Http {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("ไม่ใช่ JSON ({e}): {}", self.text()))
    }
    pub fn header(&self, k: &str) -> String {
        self.headers.get(k).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default()
    }
}

/// ผู้ใช้ที่ล็อกอินแล้ว
#[derive(Clone, Debug)]
pub struct User {
    pub name: String,
    pub token: String,
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

impl Server {
    pub fn start() -> Server {
        Self::start_with(|_| {})
    }

    /// `prepare` ได้โฟลเดอร์ข้อมูลก่อนเปิดเซิร์ฟเวอร์ (เช่น วางฐานข้อมูลรุ่นเก่า)
    pub fn start_with(prepare: impl FnOnce(&Path)) -> Server {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        prepare(&dir);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        let mut s = Server { child: None, base: String::new(), dir, agent, _tmp: tmp };
        s.launch();
        s
    }

    fn launch(&mut self) {
        // พอร์ตว่างอาจถูกโปรเซสอื่นแย่งไประหว่างนั้น จึงลองใหม่ได้
        for _ in 0..5 {
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let log = std::fs::File::create(self.dir.join("server-output.txt")).unwrap();
            let mut child = Command::new(env!("CARGO_BIN_EXE_sam-server"))
                .arg("run")
                .current_dir(&self.dir)
                .env("ROOT_DIR", &self.dir)
                .env("BIND_ADDR", "127.0.0.1")
                .env("PORT", port.to_string())
                .env("AUTO_UPDATE", "false")
                .env("UPDATE_API_BASE", "http://127.0.0.1:9")
                .env_remove("DATA_DIR")
                .env_remove("DB_PATH")
                .env_remove("WEB_DIR")
                .env_remove("VAULT_SECRET")
                .env_remove("PEA_SEED_INCIDENT_DEMO")
                .stdin(Stdio::null())
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .expect("เปิด sam-server ไม่ได้");
            self.base = format!("http://127.0.0.1:{port}");
            let t = Instant::now();
            loop {
                if child.try_wait().unwrap().is_some() {
                    break;
                }
                let up = self.agent.get(format!("{}/healthz", self.base)).call().map(|r| r.status() == 200).unwrap_or(false);
                if up && child.try_wait().unwrap().is_none() {
                    self.child = Some(child);
                    return;
                }
                if t.elapsed() > Duration::from_secs(60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("เซิร์ฟเวอร์ไม่ตอบใน 60 วินาที\n{}", self.output());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        panic!("เซิร์ฟเวอร์เปิดไม่ขึ้น\n{}", self.output());
    }

    pub fn output(&self) -> String {
        std::fs::read_to_string(self.dir.join("server-output.txt")).unwrap_or_default()
    }

    /// ปิดแบบทันที (เหมือนไฟดับ) แล้วเปิดใหม่ด้วยข้อมูลเดิม
    pub fn restart(&mut self) {
        self.stop();
        self.launch();
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// รอให้เซิร์ฟเวอร์ปิดตัวเอง
    pub fn wait_exit(&mut self, limit: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < limit {
            if self.child.as_mut().unwrap().try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn finish(r: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Http {
        let mut r = r.expect("HTTP ล้มเหลว");
        let body = r.body_mut().with_config().limit(64 << 20).read_to_vec().unwrap();
        Http { status: r.status().as_u16(), headers: r.headers().clone(), body }
    }

    pub fn get(&self, path: &str) -> Http {
        Self::finish(self.agent.get(format!("{}{}", self.base, path)).call())
    }

    /// คำตอบดิบของ /rpc
    pub fn rpc_raw(&self, user: Option<&User>, method: &str, args: Value) -> Http {
        let mut rq = self.agent.post(format!("{}/rpc", self.base)).header("Content-Type", "application/json");
        if let Some(u) = user {
            rq = rq.header("X-Session-Token", &u.token).header("X-Session-User", enc(&u.name));
        }
        Self::finish(rq.send(json!({"method": method, "args": args}).to_string()))
    }

    /// เรียก RPC แล้วคืน `result` (อาจเป็นการปฏิเสธทางธุรกิจก็ได้)
    #[track_caller]
    pub fn call(&self, user: Option<&User>, method: &str, args: Value) -> Value {
        let v = self.rpc_raw(user, method, args.clone()).json();
        assert_eq!(v["status"], "success", "{method}{args} ผิดพลาดภายใน: {v}");
        v["result"].clone()
    }

    /// ต้องสำเร็จ
    #[track_caller]
    pub fn ok(&self, user: &User, method: &str, args: Value) -> Value {
        let r = self.call(Some(user), method, args.clone());
        assert_eq!(r["status"], "success", "{method}{args} ควรสำเร็จ แต่ได้: {r}");
        r
    }

    /// ต้องถูกปฏิเสธ และข้อความต้องมี `needle`
    #[track_caller]
    pub fn denied(&self, user: Option<&User>, method: &str, args: Value, needle: &str) {
        let r = self.call(user, method, args.clone());
        assert_eq!(r["status"], "error", "{method}{args} ควรถูกปฏิเสธ แต่ได้: {r}");
        let msg = r["message"].as_str().unwrap_or("");
        assert!(msg.contains(needle), "{method}: ข้อความ {msg:?} ไม่มี {needle:?}");
    }

    #[track_caller]
    pub fn login(&self, name: &str, password: &str) -> User {
        let r = self.call(None, "authenticateUser", json!([name, password]));
        assert_eq!(r["status"], "success", "login {name}: {r}");
        User { name: r["username"].as_str().unwrap().into(), token: r["token"].as_str().unwrap().into() }
    }

    pub fn admin(&self) -> User {
        self.login("admin", "admin")
    }

    #[track_caller]
    pub fn new_user(&self, admin: &User, name: &str, role: &str, depts: &str) -> User {
        let pw = format!("pw-{role}-1");
        self.ok(admin, "adminSaveUser", json!([{"username": name, "password": pw, "role": role, "deptIds": depts}, admin.name]));
        self.login(name, &pw)
    }

    /// คืนรหัสแผนก
    #[track_caller]
    pub fn new_dept(&self, admin: &User, name: &str, code: &str) -> String {
        let r = self.ok(admin, "saveDepartment", json!([{"name": name, "code": code}, admin.name]));
        r["id"].as_str().unwrap().to_string()
    }

    /// เพิ่มโครงการมาตรฐานหนึ่งแห่ง
    #[track_caller]
    pub fn new_project(&self, user: &User, id: &str, dept: &str) {
        self.ok(user, "saveProject", json!([project(id, dept, &user.name)]));
    }

    #[track_caller]
    pub fn all(&self, user: &User) -> Value {
        self.ok(user, "getAllData", json!([{"userName": user.name}]))
    }

    /// แถวเดียวจาก getAllData ที่ `key` เท่ากับ `val`
    #[track_caller]
    pub fn row(&self, user: &User, list: &str, key: &str, val: &str) -> Value {
        find(&self.all(user)[list], key, val).unwrap_or_else(|| panic!("ไม่พบ {key}={val} ใน {list}"))
    }

    /// ส่งฟอร์มแบบ multipart (อัปโหลดไฟล์ / กู้คืน)
    pub fn upload(&self, user: &User, path: &str, fields: &[(&str, &str)], file: (&str, &str, &[u8])) -> Http {
        let b = "----samtestboundary7MA4YWxk";
        let mut body: Vec<u8> = vec![];
        for (k, v) in fields {
            body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").bytes());
        }
        let (field, name, data) = file;
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").bytes());
        body.extend(data);
        body.extend(format!("\r\n--{b}--\r\n").bytes());
        Self::finish(
            self.agent
                .post(format!("{}{}", self.base, path))
                .header("Content-Type", format!("multipart/form-data; boundary={b}"))
                .header("X-Session-Token", &user.token)
                .header("X-Session-User", enc(&user.name))
                .send(&body[..]),
        )
    }

    pub fn download(&self, user: &User, file_id: &str) -> Http {
        self.get(&format!("/files/download?id={}&userName={}&token={}", enc(file_id), enc(&user.name), user.token))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
        if std::thread::panicking() {
            eprintln!("--- server output ---\n{}", self.output());
        }
    }
}

pub fn find(list: &Value, key: &str, val: &str) -> Option<Value> {
    list.as_array()?.iter().find(|r| r[key] == val).cloned()
}

pub fn len(list: &Value) -> usize {
    list.as_array().map_or(0, |a| a.len())
}

pub fn project(id: &str, dept: &str, user: &str) -> Value {
    json!({
        "ID": id, "Company": "บริษัท ทดสอบ จำกัด", "ProjectName": format!("โครงการ {id}"), "ProjectType": "nationwide",
        "MainProjectName": "โครงการหลักทดสอบ", "ShortName": id, "Phase": "เฟส 1", "DepartmentID": dept,
        "StartDate": "2024-01-15", "kWp": "250.5", "PEARegion": "กฟน.1", "DurationYears": "20", "DurationCycles": "240",
        "MaintFreq": "quarterly", "Lat": "13.75", "Lng": "100.50", "MeterNo": format!("M-{id}"), "RuleType": "first_day",
        "RuleValue": "1", "Remarks": "หมายเหตุเดิม", "TrialPeriod": false, "userName": user
    })
}
