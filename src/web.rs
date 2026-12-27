//! HTTP layer: index/templates, static assets, /rpc, /healthz, /?action=export.
//! UI files are embedded in the binary (web/ folder). Set WEB_DIR to read from disk (dev hot-reload).
use crate::config::{APP_VERSION, MAX_BODY};
use crate::state::{App, Ctx};
use axum::{
    body::Bytes,
    extract::{Path as AxPath, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

const INDEX: &str = include_str!("../web/Index.html");
const JS: &str = include_str!("../web/JS.html");
const JS2: &str = include_str!("../web/JS2.html");
const CSS: &str = include_str!("../web/CSS.html");
const EXTRAS: &str = include_str!("../web/portable-extras.js");
const BRIDGE: &str = include_str!("../web/compat-bridge.js");
const TAILWIND: &str = include_str!("../web/tailwind.css");
const SW: &str = include_str!("../web/sw.js");
const MANIFEST: &str = include_str!("../web/manifest.json");
const FAVICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="8" fill="#1e3a8a"/><path fill="#fbbf24" d="M18 4 8 18h6l-2 10 12-16h-6z"/></svg>"##;

fn asset(name: &str, embedded: &str) -> String {
    if let Ok(dir) = std::env::var("WEB_DIR") {
        if let Ok(s) = std::fs::read_to_string(std::path::Path::new(&dir).join(name)) {
            return s;
        }
    }
    embedded.to_string()
}

fn render_index() -> String {
    let index = asset("Index.html", INDEX);
    let css = asset("CSS.html", CSS);
    let js = format!("{}\n{}", asset("JS.html", JS), asset("JS2.html", JS2));
    let extras = asset("portable-extras.js", EXTRAS);
    let extras = if extras.trim().is_empty() { String::new() } else { format!("<script>\n{}\n</script>", extras) };
    index
        .replace("<?!= include('CSS'); ?>", &css)
        .replace("<?!= include('JS'); ?>", &format!("<script>\n{}\n</script>\n{}\n{}", asset("compat-bridge.js", BRIDGE), js, extras))
        .replace("<?!= include('JS2'); ?>", "")
        .replace("<?!= include('PortableExtras'); ?>", "")
        .replace("{{APP_VERSION}}", crate::config::APP_VERSION)
}

fn text(ct: &'static str, cache: &'static str, body: String) -> Response {
    ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, cache)], body).into_response()
}

pub async fn index(State(app): State<Arc<App>>, Query(q): Query<HashMap<String, String>>) -> Response {
    if q.get("action").map(|s| s.as_str()) == Some("export") {
        return export(app, q).await;
    }
    text("text/html; charset=utf-8", "no-store", render_index())
}

async fn export(app: Arc<App>, q: HashMap<String, String>) -> Response {
    let username = q.get("username").map(|s| s.trim().to_string()).unwrap_or_default();
    let password = q.get("password").cloned().unwrap_or_default();
    let res = tokio::task::spawn_blocking(move || -> (StatusCode, Value) {
        let conn = match app.pool.get() {
            Ok(c) => c,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, json!({"status":"error","message":e.to_string()})),
        };
        let u = match crate::auth::verify_user_credentials(&conn, &username, &password) {
            Ok(u) => u,
            Err(_) => return (StatusCode::UNAUTHORIZED, json!({"status":"error","message":"กรุณาเข้าสู่ระบบเพื่อส่งออกไฟล์"})),
        };
        match crate::auth::get_user_record(&conn, &u) {
            Ok(Some(r)) if r.role == "admin" => {}
            _ => return (StatusCode::FORBIDDEN, json!({"status":"error","message":"ไม่มีสิทธิ์ — เฉพาะผู้ดูแลระบบ"})),
        }
        match crate::importer::export_all_for_migration(&conn, &u) {
            Ok(v) => (StatusCode::OK, v),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"status":"error","message":e.0})),
        }
    })
    .await
    .unwrap_or((StatusCode::INTERNAL_SERVER_ERROR, json!({"status":"error","message":"internal error"})));
    (res.0, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], res.1.to_string()).into_response()
}

pub async fn manifest() -> Response {
    text("application/manifest+json; charset=utf-8", "no-cache", asset("manifest.json", MANIFEST))
}
pub async fn favicon() -> Response {
    text("image/svg+xml", "public, max-age=86400", FAVICON.to_string())
}
/// Third-party UI libraries (SweetAlert2, flatpickr, Leaflet, Chart.js, SheetJS, html2pdf, Font Awesome,
/// Prompt font, province map) are bundled so the UI works on an intranet with no internet access.
static VENDOR: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/web/vendor");

fn vendor_mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "js" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "woff2" => "font/woff2",
        "png" => "image/png",
        "json" | "geojson" => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub async fn vendor(AxPath(path): AxPath<String>) -> Response {
    if path.contains("..") || path.contains('\\') || path.starts_with('/') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut data: Option<Vec<u8>> = None;
    if let Ok(dir) = std::env::var("WEB_DIR") {
        data = std::fs::read(std::path::Path::new(&dir).join("vendor").join(&path)).ok();
    }
    if data.is_none() {
        data = VENDOR.get_file(&path).map(|f| f.contents().to_vec());
    }
    match data {
        Some(b) => ([(header::CONTENT_TYPE, vendor_mime(&path)), (header::CACHE_CONTROL, "public, max-age=604800")], b).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn tailwind() -> Response {
    text("text/css; charset=utf-8", "no-cache", asset("tailwind.css", TAILWIND))
}
pub async fn service_worker() -> Response {
    text("application/javascript; charset=utf-8", "no-cache", asset("sw.js", SW))
}

pub async fn healthz(State(app): State<Arc<App>>) -> Response {
    let ok = tokio::task::spawn_blocking(move || app.pool.get().ok().and_then(|c| c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)).ok()).is_some())
        .await
        .unwrap_or(false);
    let (code, body) = if ok {
        (StatusCode::OK, format!(r#"{{"status":"ok","version":"{}"}}"#, APP_VERSION))
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"error","db":"down"}"#.to_string())
    };
    (code, [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], body).into_response()
}

/// Go: withSessionContext — token/user from headers, falling back to query/form.
fn session_ctx(app: Arc<App>, headers: &HeaderMap, q: &HashMap<String, String>) -> Ctx {
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut token = h("x-session-token");
    let mut user = crate::util::percent_decode(&h("x-session-user"));
    if token.is_empty() {
        token = q.get("token").map(|s| s.trim().to_string()).unwrap_or_default();
    }
    if token.is_empty() {
        token = q.get("sessionToken").map(|s| s.trim().to_string()).unwrap_or_default();
    }
    if user.is_empty() {
        user = q.get("userName").map(|s| s.trim().to_string()).unwrap_or_default();
    }
    Ctx { app, token, header_user: user }
}

pub async fn rpc(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let json_resp = |v: Value| ([(header::CONTENT_TYPE, "application/json; charset=utf-8")], v.to_string()).into_response();
    if body.len() > MAX_BODY {
        return json_resp(json!({"status":"error","error":"read body failed"}));
    }
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_resp(json!({"status":"error","error":"invalid json"})),
    };
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
    let method_name = method.clone();
    let args: Vec<Value> = req.get("args").and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let ctx = session_ctx(app, &headers, &q);
    let out = tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::rpc::dispatch(&ctx, &method, &args)))
            .unwrap_or_else(|_| Err(crate::error::AppError("internal server error".into())))
    })
    .await
    .unwrap_or_else(|_| Err(crate::error::AppError("internal server error".into())));
    let ok = matches!(&out, Ok(v) if v.get("status").and_then(|s| s.as_str()) != Some("error"));
    if ok && !crate::state::is_read_only_method(&method_name) { crate::state::bump_data_version(); }
    let mut resp = json_resp(crate::rpc::response(out));
    resp.headers_mut().insert("x-data-version", crate::state::data_version().to_string().parse().unwrap());
    resp
}

/// Security headers + CORS (Go: withSecurityHeaders / withCORS)
pub async fn middleware(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if req.method() == axum::http::Method::OPTIONS {
        let mut r = StatusCode::NO_CONTENT.into_response();
        cors(r.headers_mut());
        return r;
    }
    let path = req.uri().path().to_string();
    let is_post = req.method() == axum::http::Method::POST;
    let mut r = next.run(req).await;
    if is_post && (path.starts_with("/files/") || path == "/backup/restore" || path == "/backup/merge") && r.status().is_success() { crate::state::bump_data_version(); }
    let h = r.headers_mut();
    cors(h);
    h.insert("x-content-type-options", "nosniff".parse().unwrap());
    h.insert("x-frame-options", "SAMEORIGIN".parse().unwrap());
    h.insert("referrer-policy", "same-origin".parse().unwrap());
    h.insert("x-xss-protection", "0".parse().unwrap());
    r
}
fn cors(h: &mut HeaderMap) {
    h.insert("access-control-allow-origin", "*".parse().unwrap());
    h.insert("access-control-allow-headers", "Content-Type, X-Session-Token, X-Session-User".parse().unwrap());
    h.insert("access-control-allow-methods", "GET,POST,OPTIONS".parse().unwrap());
}
