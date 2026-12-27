mod auth;
mod backup;
mod config;
mod db;
mod delete_requests;
mod departments;
mod error;
mod features;
mod files;
mod importer;
mod incidents;
mod license;
mod merge;
mod notifications;
mod perf;
mod projects;
mod rpc;
mod schema;
mod service;
#[cfg(windows)]
mod setup;
mod state;
mod sysstatus;
mod updater;
mod users;
mod util;
mod vault;
mod web;
mod workflow;

use axum::{
    extract::DefaultBodyLimit,
    routing::{get, post},
    Router,
};
use clap::Parser;
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(name = "sam-server", version, about = "Solar Asset Manager (SAM) server — Rust + SQLite")]
struct Cli {
    /// ดึงข้อมูลจาก GAS Web App (/exec) มาเขียนลง SQLite แล้วจบการทำงาน
    #[arg(long = "import-url", default_value = "")]
    import_url: String,
    /// ดึงข้อมูลจากไฟล์ JSON ที่ export ไว้แล้วเขียนลง SQLite แล้วจบการทำงาน
    #[arg(long = "import-file", default_value = "")]
    import_file: String,
    #[arg(long = "import-user", default_value = "")]
    import_user: String,
    #[arg(long = "import-pass", default_value = "")]
    import_pass: String,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(clap::Subcommand, Debug)]
enum Cmd {
    /// รันเซิร์ฟเวอร์แบบคอนโซล (ไม่ติดตั้ง service) — ถ้าดับเบิลคลิกไฟล์เฉยๆ จะติดตั้งให้อัตโนมัติ
    Run,
    /// ติดตั้งเป็น Windows Service (เปิดอัตโนมัติเมื่อเปิดเครื่อง + restart เมื่อล่ม) — ต้องรันด้วย Administrator
    InstallService,
    /// ถอนการติดตั้ง Windows Service
    UninstallService,
    /// ตรวจสอบและอัปเดตเป็นเวอร์ชันล่าสุดจาก GitHub Releases ตอนนี้เลย
    Update,
    /// รีเซ็ตรหัสผ่านผู้ใช้ (หยุด service ก่อน): reset-password <user> <newpass>
    ResetPassword { user: String, password: String },
    /// (ภายใน) รันภายใต้ Windows Service Control Manager
    #[command(hide = true)]
    ServiceRun,
}

/// Logs go to stderr in console mode and to logs/sam.log when running as a Windows service.
fn init_logger(cfg: &config::Config, to_file: bool) {
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if to_file {
        let dir = cfg.root.join("logs");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sam.log");
        if std::fs::metadata(&path).map(|m| m.len() > 10 << 20).unwrap_or(false) {
            let _ = std::fs::rename(&path, dir.join("sam.log.1"));
        }
        if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            b.target(env_logger::Target::Pipe(Box::new(f)));
        }
    }
    let _ = b.try_init();
}

/// Open DB, run schema init/migrations, prepare upload root. Shared by console + service modes.
pub fn build_app(cfg: &config::Config) -> anyhow::Result<Arc<state::App>> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    let pool = db::open_pool(&cfg.db_path)?;
    let app = Arc::new(state::App {
        cfg: cfg.clone(),
        pool,
        upload_root: std::sync::RwLock::new(cfg.data_dir.join("uploads")),
        started_at: std::time::Instant::now(),
    });
    files::init_upload_root(&app);
    let conn = app.pool.get()?;
    schema::init(&conn).map_err(|e| anyhow::anyhow!("init schema: {}", e))?;
    drop(conn);
    Ok(app)
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg = config::Config::load();
    init_logger(&cfg, matches!(cli.cmd, Some(Cmd::ServiceRun)));

    match &cli.cmd {
        Some(Cmd::InstallService) => return service::install(&cfg),
        Some(Cmd::UninstallService) => return service::uninstall(),
        Some(Cmd::Update) => return updater::cli_update(&cfg),
        Some(Cmd::ServiceRun) => return service::run_as_service(cfg),
        _ => {}
    }

    // Double-click (no arguments) on Windows = one-click install & open. `sam-server run` = plain console server.
    #[cfg(windows)]
    if cli.cmd.is_none() && cli.import_url.trim().is_empty() && cli.import_file.trim().is_empty() && std::env::var_os("SAM_NO_SETUP").is_none() {
        let dev = std::env::current_exe().map(|p| p.to_string_lossy().replace('\\', "/").contains("/target/")).unwrap_or(false);
        if !dev && setup::run(&cfg) {
            return Ok(());
        }
    }

    let app = build_app(&cfg)?;
    if let Some(Cmd::ResetPassword { user, password }) = &cli.cmd {
        return users::cli_reset_password(&app, user, password);
    }
    if !cli.import_url.trim().is_empty() || !cli.import_file.trim().is_empty() {
        importer::run_import(&app, &cli.import_url, &cli.import_file, &cli.import_user, &cli.import_pass).map_err(|e| anyhow::anyhow!("import: {}", e))?;
        return Ok(());
    }

    tokio::runtime::Runtime::new()?.block_on(serve(app, shutdown_signal()))
}

/// ผู้ดูแลระบบสั่งหยุดเซิร์ฟเวอร์จากหน้าเว็บ
pub static STOP_REQUEST: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    log::info!("shutting down...");
}

/// Shared by console mode and Windows-service mode.
pub async fn serve(app: Arc<state::App>, shutdown: impl std::future::Future<Output = ()> + Send + 'static) -> anyhow::Result<()> {
    if let Err(e) = files::migrate_project_file_disk_paths(&app) {
        log::warn!("migrate upload paths: {}", e);
    }
    backup::start_scheduler(app.clone());
    notifications::start_scheduler(app.clone());
    updater::start_auto_update(app.clone());

    let router = Router::new()
        .route("/", get(web::index))
        .route("/manifest.json", get(web::manifest))
        .route("/favicon.ico", get(web::favicon))
        .route("/tailwind.css", get(web::tailwind))
        .route("/vendor/{*path}", get(web::vendor))
        .route("/sw.js", get(web::service_worker))
        .route("/healthz", get(web::healthz))
        .route("/rpc", post(web::rpc))
        .route("/files/upload", post(files::upload))
        .route("/files/download", get(files::download))
        .route("/backup/restore", post(backup::restore))
        .route("/backup/inspect", post(backup::inspect))
        .route("/backup/merge-plan", post(backup::merge_plan))
        .route("/backup/merge", post(backup::merge))
        .route("/backup/download", get(backup::download))
        .layer(DefaultBodyLimit::max(512 << 20))
        .layer(axum::middleware::from_fn(web::middleware))
        .layer(tower_http::compression::CompressionLayer::new())
        .with_state(app.clone());

    let addr = format!("{}:{}", app.cfg.bind_addr, app.cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.map_err(|e| anyhow::anyhow!("listen {}: {}", addr, e))?;
    if app.cfg.bind_addr == "0.0.0.0" {
        log::info!("SAM v{} listening on all interfaces, port {} (http://<server-ip>:{})", config::APP_VERSION, app.cfg.port, app.cfg.port);
    } else {
        log::info!("SAM v{} listening on http://{}", config::APP_VERSION, addr);
    }
    let shutdown = async move {
        tokio::select! {
            _ = shutdown => {}
            _ = STOP_REQUEST.notified() => log::info!("stop requested by admin"),
        }
    };
    axum::serve(listener, router).with_graceful_shutdown(shutdown).await?;
    // รวมข้อมูลใน -wal ลง data.sqlite ให้ครบ เพื่อคัดลอกไฟล์ได้ทันที
    if let Ok(c) = app.pool.get() {
        if let Err(e) = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)") {
            log::warn!("checkpoint: {}", e);
        }
    }
    log::info!("server stopped");
    Ok(())
}
