//! Windows Service integration: `install-service`, `uninstall-service`, and the service entry point.
//! The service starts automatically at boot (delayed-auto), restarts itself on crash / after an
//! auto-update (SCM failure actions), and opens the Windows Firewall port.
use crate::config::Config;

pub const SERVICE_NAME: &str = "SAMServer";
const DISPLAY_NAME: &str = "Solar Asset Manager (SAM) Server";

#[cfg(windows)]
pub(crate) fn sc(args: &[&str]) -> anyhow::Result<(bool, String)> {
    let out = std::process::Command::new("sc.exe").args(args).output()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text.trim().to_string()))
}

#[cfg(windows)]
pub fn install(cfg: &Config) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    // 1) default server.env (LAN access) if missing
    let env_file = cfg.root.join("server.env");
    if !env_file.exists() {
        std::fs::write(
            &env_file,
            "# SAM server settings\r\nBIND_ADDR=0.0.0.0\r\nPORT=8092\r\n# Auto-update from GitHub Releases\r\nAUTO_UPDATE=true\r\nUPDATE_REPO=pongvitsam/Solar_Asset_Manager-SAM-\r\n# For a PRIVATE repo: fine-grained token, repository Contents = Read-only\r\n#UPDATE_TOKEN=github_pat_xxxxxxxx\r\n",
        )?;
        println!("สร้าง {} แล้ว", env_file.display());
    }
    // 2) create service (re-install = update path)
    let bin = format!("\"{}\" service-run", exe.display());
    let (exists, _) = sc(&["query", SERVICE_NAME])?;
    if exists {
        println!("พบ service เดิม — กำลังตั้งค่าใหม่");
        let _ = sc(&["stop", SERVICE_NAME]);
        std::thread::sleep(std::time::Duration::from_secs(2));
        let (ok, t) = sc(&["config", SERVICE_NAME, "binPath=", &bin, "start=", "delayed-auto", "DisplayName=", DISPLAY_NAME])?;
        if !ok {
            anyhow::bail!("sc config ล้มเหลว (ต้องรันด้วย Administrator): {}", t);
        }
    } else {
        let (ok, t) = sc(&["create", SERVICE_NAME, "binPath=", &bin, "start=", "delayed-auto", "DisplayName=", DISPLAY_NAME])?;
        if !ok {
            anyhow::bail!("sc create ล้มเหลว (ต้องรันด้วย Administrator): {}", t);
        }
    }
    let _ = sc(&["description", SERVICE_NAME, "Solar Asset Manager (PEA NEXUS O&M) - Rust + SQLite"]);
    // 3) auto-restart on crash and on non-zero exit (used by auto-update)
    let _ = sc(&["failure", SERVICE_NAME, "reset=", "86400", "actions=", "restart/5000/restart/5000/restart/30000"]);
    let _ = sc(&["failureflag", SERVICE_NAME, "1"]);
    // 4) firewall
    let _ = std::process::Command::new("netsh").args(["advfirewall", "firewall", "delete", "rule", "name=SAM Server"]).output();
    let _ = std::process::Command::new("netsh")
        .args(["advfirewall", "firewall", "add", "rule", "name=SAM Server", "dir=in", "action=allow", "protocol=TCP", &format!("localport={}", cfg.port)])
        .output();
    // 5) start
    let (ok, t) = sc(&["start", SERVICE_NAME])?;
    println!("{}", if ok { "ติดตั้งและเริ่ม service สำเร็จ ✔" } else { &t });
    println!("บริการ: {}  | เปิดเอง: ใช่ (หลังบูต)  | พอร์ต: {}  | เปิดเว็บ: http://localhost:{}", SERVICE_NAME, cfg.port, cfg.port);
    Ok(())
}

#[cfg(windows)]
pub fn uninstall() -> anyhow::Result<()> {
    let _ = sc(&["stop", SERVICE_NAME]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let (ok, t) = sc(&["delete", SERVICE_NAME])?;
    let _ = std::process::Command::new("netsh").args(["advfirewall", "firewall", "delete", "rule", "name=SAM Server"]).output();
    if !ok {
        anyhow::bail!("sc delete ล้มเหลว (ต้องรันด้วย Administrator): {}", t);
    }
    println!("ถอนการติดตั้ง service แล้ว (ข้อมูล data.sqlite / uploads ยังอยู่)");
    Ok(())
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsString;
    use std::sync::OnceLock;
    use std::time::Duration;
    use windows_service::service::{ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType};
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    static CFG: OnceLock<Config> = OnceLock::new();
    define_windows_service!(ffi_service_main, service_main);

    pub fn run(cfg: Config) -> anyhow::Result<()> {
        let _ = CFG.set(cfg);
        std::env::set_var("SAM_SERVICE", "1");
        service_dispatcher::start(SERVICE_NAME, ffi_service_main)?;
        Ok(())
    }

    fn service_main(_args: Vec<OsString>) {
        if let Err(e) = run_service() {
            log::error!("service error: {}", e);
        }
    }

    fn status(state: ServiceState, accept: ServiceControlAccept, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        }
    }

    fn run_service() -> anyhow::Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let tx = std::sync::Mutex::new(Some(tx));
        let handler = move |ev| match ev {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(t) = tx.lock().unwrap().take() {
                    let _ = t.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let h = service_control_handler::register(SERVICE_NAME, handler)?;
        h.set_service_status(status(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN, 0))?;
        let cfg = CFG.get().cloned().expect("cfg");
        let rt = tokio::runtime::Runtime::new()?;
        let res: anyhow::Result<()> = rt.block_on(async move {
            let app = crate::build_app(&cfg)?;
            crate::serve(app, async move {
                let _ = rx.await;
            })
            .await
        });
        let code = if res.is_ok() { 0 } else { 1 };
        if let Err(e) = &res {
            log::error!("server exited with error: {}", e);
        }
        h.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), code))?;
        Ok(())
    }
}

#[cfg(windows)]
pub fn run_as_service(cfg: Config) -> anyhow::Result<()> {
    win::run(cfg)
}

#[cfg(not(windows))]
pub fn install(_cfg: &Config) -> anyhow::Result<()> {
    anyhow::bail!("install-service รองรับเฉพาะ Windows (บน Linux ใช้ systemd — ดู deploy/sam-server.service)")
}
#[cfg(not(windows))]
pub fn uninstall() -> anyhow::Result<()> {
    anyhow::bail!("รองรับเฉพาะ Windows")
}
#[cfg(not(windows))]
pub fn run_as_service(_cfg: Config) -> anyhow::Result<()> {
    anyhow::bail!("รองรับเฉพาะ Windows")
}
