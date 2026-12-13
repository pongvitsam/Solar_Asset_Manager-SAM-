//! Port of the small generic helpers in main.go (toString/toInt/toBool/...).
//! All JSON in/out uses serde_json::Value so the existing UI (JS) keeps working unchanged.
use serde_json::{Map, Value};

pub type JMap = Map<String, Value>;

pub fn now_ms() -> i64 { chrono::Utc::now().timestamp_millis() }

/// Go: newID(prefix) -> prefix + random hex (see newSecureID in Go source)
pub fn new_id(prefix: &str) -> String {
    format!("{}-{}", prefix, &uuid::Uuid::new_v4().simple().to_string().to_uppercase()[..8])
}

pub fn to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "true".into() } else { "false".into() },
        Value::Number(n) => {
            if let Some(i) = n.as_i64() { return i.to_string(); }
            match n.as_f64() { Some(f) if f == f.trunc() && f.abs() < 9e15 => (f as i64).to_string(), Some(f) => f.to_string(), None => n.to_string() }
        }
        other => other.to_string(),
    }
}

pub fn to_int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub fn to_f64(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub fn to_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => { let t = s.trim(); t.eq_ignore_ascii_case("true") || t == "1" }
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        _ => false,
    }
}

pub fn bool_to_int(b: bool) -> i64 { if b { 1 } else { 0 } }

pub fn to_string_slice(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a.iter().map(|x| to_string(x).trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    }
}

pub fn split_csv(s: &str) -> Vec<String> {
    s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// Go: truncate(s, n) (byte-based in Go; here char-safe)
pub fn truncate(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.len() <= n { return s.to_string(); }
    let mut end = n;
    while !s.is_char_boundary(end) { end -= 1; }
    format!("{}...", &s[..end])
}

pub fn clamp_remarks(s: &str) -> String {
    if s.len() <= 2000 { return s.to_string(); }
    let mut end = 2000;
    while !s.is_char_boundary(end) { end -= 1; }
    s[..end].to_string()
}

/// Go: anyFirst(m, keys...) -> first key present, else ""
pub fn any_first(m: &JMap, keys: &[&str]) -> Value {
    for k in keys { if let Some(v) = m.get(*k) { return v.clone(); } }
    Value::String(String::new())
}

/// Go: jsonString(v)
pub fn json_string(v: &Value) -> String {
    match v {
        Value::Null => "[]".into(),
        Value::String(x) => {
            let s = x.trim();
            if s.is_empty() { "[]".into() }
            else if s.starts_with('[') || s.starts_with('{') { s.to_string() }
            else { serde_json::json!([{"name":"เอกสารแนบ","value":s}]).to_string() }
        }
        other => other.to_string(),
    }
}

/// Go: sanitizeFileName
pub fn sanitize_file_name(name: &str) -> String {
    let mut n: String = name.chars().map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    n = n.trim().to_string();
    if n.is_empty() { n = "upload.bin".into(); }
    if n.len() > 200 { let mut e = 200; while !n.is_char_boundary(e) { e -= 1; } n.truncate(e); }
    n
}

pub fn normalize_user_role(role: &str) -> &'static str {
    match role.trim().to_lowercase().as_str() { "admin" => "admin", "guest" => "guest", "viewer" => "viewer", _ => "editor" }
}

pub fn parse_show_tracking(val: &str) -> bool {
    !matches!(val.trim().to_lowercase().as_str(), "false" | "0" | "no" | "off")
}
pub fn format_show_tracking(b: bool) -> &'static str { if b { "true" } else { "false" } }
pub fn parse_show_tracking_any(v: &Value) -> bool {
    match v { Value::Null => true, Value::Bool(b) => *b, o => parse_show_tracking(&to_string(o)) }
}

/// Standard business-rule denial: {"status":"error","message":...}
pub fn denied(msg: &str) -> Value { serde_json::json!({"status":"error","message":msg}) }
pub fn ok_status() -> Value { serde_json::json!({"status":"success"}) }

/// Positional-arg helpers: args[i] as String / Value (missing => empty / Null).
pub fn arg_str(args: &[Value], i: usize) -> String { args.get(i).map(to_string).unwrap_or_default() }
pub fn arg_val(args: &[Value], i: usize) -> Value { args.get(i).cloned().unwrap_or(Value::Null) }
pub fn arg_map(args: &[Value], i: usize) -> JMap { match args.get(i) { Some(Value::Object(m)) => m.clone(), _ => JMap::new() } }

/// Decode %XX sequences (UTF-8). The browser sends the user name percent-encoded in the
/// `X-Session-User` header because HTTP headers cannot carry non-Latin-1 text (e.g. Thai names).
/// Invalid sequences are kept as-is, so plain ASCII names pass through unchanged.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

#[cfg(test)]
mod percent_decode_tests {
    use super::percent_decode;
    #[test]
    fn decodes_thai_and_passes_ascii() {
        assert_eq!(percent_decode("admin"), "admin");
        assert_eq!(percent_decode("%E0%B8%AA%E0%B8%A1%E0%B8%8A%E0%B8%B2%E0%B8%A2"), "สมชาย");
        assert_eq!(percent_decode("a%2541"), "a%41");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("x%zz"), "x%zz");
        assert_eq!(percent_decode("a%41"), "aA");
    }
}
