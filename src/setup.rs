//! One-click setup: double-click `sam-server.exe` (no arguments) on Windows and everything is done:
//! ask for Administrator rights -> copy to C:\SAM (keeps existing data) -> install the Windows Service
//! (auto-start at boot, restart on crash, firewall) -> wait until it answers -> open the browser.
//! Running it again on a newer exe upgrades in place; data is never overwritten.
use crate::config::{Config, APP_VERSION};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn install_dir() -> PathBuf {
    std::env::var("SAM_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\SAM"))
}

fn is_admin() -> bool {
    Command::new("net").arg("session").output().map(|o| o.status.success()).unwrap_or(false)
}

fn relaunch_as_admin(exe: &Path) -> bool {
    Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("Start-Process -FilePath '{}' -Verb RunAs", exe.display())])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn service_state() -> Option<String> {
    let out = Command::new("sc.exe").args(["query", crate::service::SERVICE_NAME]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_uppercase())
}

fn wait_service_stopped() {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(25) {
        match service_state() {
            Some(s) if s.contains("RUNNING") || s.contains("STOP_PENDING") || s.contains("START_PENDING") => std::thread::sleep(Duration::from_millis(500)),
            _ => return,
        }
    }
}

fn healthy(port: &str) -> bool {
    ureq::get(&format!("http://127.0.0.1:{}/healthz", port)).config().timeout_global(Some(Duration::from_secs(2))).build().call().is_ok()
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_dir(&src, &dst)?;
        } else if !dst.exists() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?; // no packet is sent; just picks the outbound interface
    Some(s.local_addr().ok()?.ip().to_string())
}

fn pause() {
    println!();
    println!("กด Enter เพื่อปิดหน้าต่างนี้...");
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

/// Returns true when this process handled the launch (setup/open browser) and should exit.
pub fn run(cfg: &Config) -> bool {
    println!("==============================================");
    println!(" SAM Server v{}  —  ติดตั้งอัตโนมัติ", APP_VERSION);
    println!("==============================================");
    let me = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            println!("อ่านตำแหน่งโปรแกรมไม่ได้: {}", e);
            pause();
            return true;
        }
    };
    let dir = install_dir();
    let target = dir.join("sam-server.exe");
    let same = me.parent().map(|p| p == dir.as_path()).unwrap_or(false);

    // Already installed and running from the install dir: just open the site.
    if same {
        if let Some(st) = service_state() {
            if st.contains("RUNNING") && healthy(&cfg.port) {
                println!("ระบบทำงานอยู่แล้ว ✔  กำลังเปิดเบราว์เซอร์...");
                open_browser(&cfg.port);
                return true;
            }
        }
    }

    if !is_admin() {
        println!("ต้องใช้สิทธิ์ Administrator — กด \"ใช่/Yes\" ในหน้าต่างที่เด้งขึ้นมา...");
        if relaunch_as_admin(&me) {
            return true; // the elevated copy continues in its own window
        }
        println!("✖ ไม่ได้รับสิทธิ์ Administrator — คลิกขวาที่ไฟล์นี้แล้วเลือก \"Run as administrator\"");
        pause();
        return true;
    }

    println!("[1/4] เตรียมโฟลเดอร์ {}", dir.display());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        println!("✖ สร้างโฟลเดอร์ไม่ได้: {}", e);
        pause();
        return true;
    }
    if service_state().is_some() {
        println!("      พบบริการเดิม — กำลังหยุดเพื่ออัปเกรด...");
        let _ = Command::new("sc.exe").args(["stop", crate::service::SERVICE_NAME]).output();
        wait_service_stopped();
    }
    if !same {
        // bring existing data next to the install (never overwrite what is already there)
        if let Some(src) = me.parent() {
            let db = src.join("data.sqlite");
            if db.exists() && !dir.join("data.sqlite").exists() {
                println!("      คัดลอกข้อมูลเดิม (data.sqlite, uploads) จาก {}", src.display());
                for f in ["data.sqlite", "data.sqlite-wal", "data.sqlite-shm"] {
                    let p = src.join(f);
                    if p.exists() {
                        let _ = std::fs::copy(&p, dir.join(f));
                    }
                }
                let up = src.join("uploads");
                if up.is_dir() && !dir.join("uploads").exists() {
                    let _ = copy_dir(&up, &dir.join("uploads"));
                }
            }
        }
        println!("[2/4] คัดลอกโปรแกรม → {}", target.display());
        let mut ok = false;
        for _ in 0..10 {
            if std::fs::copy(&me, &target).is_ok() {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        if !ok {
            println!("✖ คัดลอกโปรแกรมไม่สำเร็จ (ไฟล์อาจถูกใช้งานอยู่)");
            pause();
            return true;
        }
    } else {
        println!("[2/4] โปรแกรมอยู่ในโฟลเดอร์ติดตั้งแล้ว");
    }

    println!("[3/4] ติดตั้งเป็น Windows Service (เปิดเองตอนเปิดเครื่อง) และเปิด Firewall พอร์ต {}", cfg.port);
    let st = Command::new(&target).arg("install-service").current_dir(&dir).status();
    if !matches!(st, Ok(s) if s.success()) {
        println!("✖ ติดตั้ง Service ไม่สำเร็จ");
        pause();
        return true;
    }

    println!("[4/4] รอระบบเริ่มทำงาน...");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(40) && !healthy(&cfg.port) {
        std::thread::sleep(Duration::from_millis(700));
    }
    if !healthy(&cfg.port) {
        println!("✖ ระบบยังไม่ตอบสนอง — ดู log ที่ {}\\logs\\sam.log", dir.display());
        pause();
        return true;
    }
    println!();
    println!("✔ เสร็จเรียบร้อย — ระบบทำงานแล้ว และจะเปิดเองทุกครั้งที่เปิดเครื่อง");
    println!("   เปิดใช้งานเครื่องนี้:   http://localhost:{}", cfg.port);
    if let Some(ip) = lan_ip() {
        println!("   เปิดจากเครื่องอื่น:    http://{}:{}", ip, cfg.port);
    }
    println!("   ผู้ใช้เริ่มต้น: admin / admin  (กรุณาเปลี่ยนรหัสผ่านทันที ถ้าเป็นระบบใหม่)");
    println!("   ข้อมูลอยู่ที่: {}", dir.display());
    println!("   อัปเดตเวอร์ชัน: อัตโนมัติ หรือกดที่เมนู \"สถานะระบบ\" (ผู้ดูแลระบบ)");
    open_browser(&cfg.port);
    pause();
    true
}

fn open_browser(port: &str) {
    let _ = Command::new("cmd").args(["/C", "start", "", &format!("http://localhost:{}", port)]).spawn();
}
