//! เทสหน้าเว็บโดยไม่ต้องเปิดเบราว์เซอร์: หน้าโหลดได้ครบ, JavaScript ไม่มี syntax error,
//! ปุ่มเรียกฟังก์ชันที่มีจริง และทุก RPC ที่หน้าเว็บเรียกมีอยู่ในเซิร์ฟเวอร์
mod common;
use common::*;
use serde_json::json;
use std::collections::BTreeSet;

const FILES: [(&str, &str); 4] = [
    ("Index.html", include_str!("../web/Index.html")),
    ("JS.html", include_str!("../web/JS.html")),
    ("JS2.html", include_str!("../web/JS2.html")),
    ("portable-extras.js", include_str!("../web/portable-extras.js")),
];

/// ทางสำรองของหน้าเว็บสำหรับโหมด Google Apps Script เดิม ไม่ถูกเรียกเมื่อใช้เซิร์ฟเวอร์นี้
/// (อัปโหลดใช้ POST /files/upload)
const NOT_ON_THIS_SERVER: [&str; 1] = ["uploadProjectFile"];

fn ident(s: &str) -> &str {
    let end = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')).unwrap_or(s.len());
    &s[..end]
}

/// ข้ามวงเล็บที่ `s` เริ่มต้น (รู้จักสตริงและคอมเมนต์ //) คืนส่วนที่เหลือหลังวงเล็บปิด
fn skip_parens(s: &str) -> &str {
    let b = s.as_bytes();
    let (mut depth, mut quote, mut i) = (0, 0u8, 0);
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' | b'`' => quote = c,
                b'/' if b.get(i + 1) == Some(&b'/') => i += s[i..].find('\n').unwrap_or(s.len() - i),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &s[i + 1..];
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    ""
}

/// ชื่อ RPC ทั้งหมดที่หน้าเว็บเรียก
fn rpc_methods_used_by_ui() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (_, src) in FILES {
        // google.script.run.withSuccessHandler(...).withFailureHandler(...).ชื่อ(...)
        for (i, m) in src.match_indices("google.script.run") {
            let mut rest = &src[i + m.len()..];
            while let Some(r) = rest.trim_start().strip_prefix('.') {
                let r = r.trim_start();
                let name = ident(r);
                let after = &r[name.len()..];
                if !after.starts_with('(') {
                    break;
                }
                if name != "withSuccessHandler" && name != "withFailureHandler" {
                    out.insert(name.to_string());
                    break;
                }
                rest = skip_parens(after);
            }
        }
        for call in ["_mwfRpc('", "ctxFileRpc('", "updCall('"] {
            for (i, m) in src.match_indices(call) {
                out.insert(ident(&src[i + m.len()..]).to_string());
            }
        }
    }
    out
}

#[test]
fn every_rpc_called_by_ui_exists_on_server() {
    let used = rpc_methods_used_by_ui();
    assert!(used.len() >= 70, "ตัวค้นหา RPC ในหน้าเว็บน่าจะเสีย พบเพียง {}: {used:?}", used.len());
    let s = Server::start();
    // ไม่ล็อกอินและไม่ส่งข้อมูล จึงไม่มีคำสั่งใดทำงานจริง ดูแค่ว่าเซิร์ฟเวอร์รู้จักชื่อ
    let missing: Vec<_> = used
        .iter()
        .filter(|m| !NOT_ON_THIS_SERVER.contains(&m.as_str()))
        .filter(|m| s.rpc_raw(None, m, json!([])).json()["error"].as_str().unwrap_or("").starts_with("unknown method"))
        .collect();
    assert!(missing.is_empty(), "หน้าเว็บเรียก RPC ที่เซิร์ฟเวอร์ไม่มี: {missing:?}");
}

#[test]
fn page_loads_with_all_assets() {
    let s = Server::start();
    let page = s.get("/");
    assert_eq!(page.status, 200);
    let html = page.text();
    for left in ["<?!=", "{{APP_VERSION}}"] {
        assert!(!html.contains(left), "หน้าเว็บมี {left} ค้างอยู่");
    }
    assert!(html.contains(env!("CARGO_PKG_VERSION")));
    let mut paths: BTreeSet<&str> = ["/manifest.json", "/favicon.ico", "/tailwind.css", "/sw.js"].into();
    for attr in ["src=\"/", "href=\"/"] {
        for (i, m) in html.match_indices(attr) {
            let p = &html[i + m.len() - 1..];
            paths.insert(&p[..p.find('"').unwrap()]);
        }
    }
    assert!(paths.iter().filter(|p| p.starts_with("/vendor/")).count() >= 8, "{paths:?}");
    for p in paths {
        let r = s.get(p);
        assert!(r.status == 200 && !r.body.is_empty(), "{p} -> {}", r.status);
    }
}

#[test]
fn inline_scripts_have_no_syntax_errors() {
    let s = Server::start();
    let html = s.get("/").text();
    let lower = html.to_ascii_lowercase();
    let (mut pos, mut files) = (0, vec![]);
    // ตัดแบบเดียวกับเบราว์เซอร์: จบที่ </script ตัวแรก
    while let Some(i) = lower[pos..].find("<script") {
        let open = pos + i;
        let body = open + html[open..].find('>').unwrap() + 1;
        let end = body + lower[body..].find("</script").expect("ไม่มี </script>");
        if !html[open..body].contains("src=") {
            let f = s.dir.join(format!("inline-{}.js", files.len() + 1));
            std::fs::write(&f, &html[body..end]).unwrap();
            files.push(f);
        }
        pos = end + 8;
    }
    assert!(files.len() >= 3, "พบสคริปต์ในหน้าเพียง {}", files.len());
    for f in files {
        match std::process::Command::new("node").arg("--check").arg(&f).output() {
            Ok(o) => assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr).chars().take(1500).collect::<String>()),
            // บนเครื่องที่ไม่มี node ให้ตกชัดๆ ดีกว่าผ่านโดยไม่ได้ตรวจ
            Err(e) => panic!("ต้องติดตั้ง Node.js เพื่อตรวจ JavaScript ({e})"),
        }
    }
}

/// onclick="window.xxx(...)" ทุกปุ่มต้องมี window.xxx = ... อยู่จริง
#[test]
fn buttons_call_functions_that_exist() {
    let all: String = FILES.iter().map(|f| f.1).collect();
    let mut called = BTreeSet::new();
    for ev in ["onclick=\"", "onchange=\"", "oninput=\"", "onsubmit=\"", "onkeyup=\""] {
        for (i, m) in all.match_indices(ev) {
            let code = &all[i + m.len()..];
            let code = &code[..code.find('"').unwrap_or(0)];
            for (j, w) in code.match_indices("window.") {
                let name = ident(&code[j + w.len()..]);
                if code[j + w.len() + name.len()..].starts_with('(') {
                    called.insert(name.to_string());
                }
            }
        }
    }
    assert!(called.len() >= 100, "พบปุ่มเพียง {}", called.len());
    let builtin = ["open", "print", "scrollTo", "confirm", "alert", "close"];
    let missing: Vec<_> = called
        .iter()
        .filter(|n| !builtin.contains(&n.as_str()))
        .filter(|n| {
            !all.match_indices(&format!("window.{n}")).any(|(i, m)| {
                let r = all[i + m.len()..].trim_start();
                r.starts_with('=') && !r.starts_with("==")
            }) && !all.contains(&format!("function {n}("))
        })
        .collect();
    assert!(missing.is_empty(), "ปุ่มเรียกฟังก์ชันที่ไม่มี: {missing:?}");
}
