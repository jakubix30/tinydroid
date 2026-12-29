#![cfg_attr(windows, windows_subsystem = "windows")]
//! Lightweight native Tinydroid Manager (zero external dependencies).
//! - Serves the live-preview web UI & API on http://127.0.0.1:18080 (configurable via --port).
//! - Opens a clean native app window (Edge/Chrome `--app=...`) unless `--headless` is passed.
//! - Auto-detects `tinydroid.exe` or `tinydroid-v*.exe` in the same folder.
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEFAULT_PORT: u16 = 18080;
const MCP_START: u16 = 18100;
const ADB_START: u16 = 15555;
const INDEX_HTML: &str = include_str!("../../tools/manager/index.html");

struct Instance {
    id: String,
    mcp_port: u16,
    adb_port: u16,
    data_dir: String,
    external: bool,
    child: Option<Child>,
}

struct State {
    bin: PathBuf,
    data_root: PathBuf,
    instances: BTreeMap<String, Instance>,
}

fn detect_bin() -> PathBuf {
    if let Ok(p) = std::env::var("TINYDROID_BIN") {
        let pb = PathBuf::from(&p);
        if pb.exists() {
            return pb;
        }
    }
    let mut dirs = vec![];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd);
    }
    for dir in dirs {
        let plain = dir.join(if cfg!(windows) { "tinydroid.exe" } else { "tinydroid" });
        if plain.exists() {
            return plain;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| {
                            let lower = n.to_lowercase();
                            lower.starts_with("tinydroid-v") && (lower.ends_with(".exe") || !lower.contains('.'))
                        })
                })
                .collect();
            candidates.sort();
            if let Some(last) = candidates.pop() {
                return last;
            }
        }
    }
    PathBuf::from(if cfg!(windows) { "tinydroid.exe" } else { "tinydroid" })
}

fn default_data_root(bin: &Path) -> PathBuf {
    if let Ok(p) = std::env::var("TINYDROID_DATA_ROOT") {
        return PathBuf::from(p);
    }
    bin.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join("instances"))
        .unwrap_or_else(|| PathBuf::from("instances"))
}

fn next_free_port(used: &[u16], start: u16, step: u16) -> u16 {
    let mut p = start;
    while used.contains(&p) && p < 65000 {
        p += step;
    }
    p
}

fn http_req(port: u16, method: &str, path: &str, body: &str, timeout_ms: u64) -> Option<String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms.min(250))).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(timeout_ms)));
    let req = if body.is_empty() {
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    s.write_all(req.as_bytes()).ok()?;
    let mut resp = String::new();
    s.read_to_string(&mut resp).ok()?;
    let (_, b) = resp.split_once("\r\n\r\n")?;
    Some(b.to_string())
}

fn mcp_call(port: u16, tool: &str, timeout_ms: u64) -> Option<String> {
    let payload = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{{}}}}}}"
    );
    http_req(port, "POST", "/mcp", &payload, timeout_ms)
}

fn json_str_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(x) => out.push(x),
                None => break,
            },
            c => out.push(c),
        }
    }
    None
}

fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            _ => o.push(c),
        }
    }
    o
}

fn discover(st: &mut State, mgr_port: u16) {
    let known: Vec<u16> = st.instances.values().map(|i| i.mcp_port).collect();
    for range in [18100u16..=18130, 8088..=8099] {
        for p in range {
            if p == mgr_port || known.contains(&p) {
                continue;
            }
            if let Some(body) = http_req(p, "GET", "/health", "", 150) {
                if body.contains("\"tinydroid-native-mcp\"") {
                    let id = format!("mcp-{p}");
                    st.instances.entry(id.clone()).or_insert(Instance {
                        id,
                        mcp_port: p,
                        adb_port: 0,
                        data_dir: "(external)".into(),
                        external: true,
                        child: None,
                    });
                }
            }
        }
    }
}

fn send_http(mut s: TcpStream, status: &str, ct: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn handle(mut s: TcpStream, state: Arc<Mutex<State>>, mgr_port: u16) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = vec![0u8; 65536];
    let n = match s.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let mut req_parts = head.lines().next().unwrap_or("").split_whitespace();
    let method = req_parts.next().unwrap_or("");
    let full_path = req_parts.next().unwrap_or("");
    let path = full_path.split('?').next().unwrap_or(full_path);

    if method == "GET" && path == "/" {
        send_http(s, "200 OK", "text/html; charset=utf-8", INDEX_HTML.as_bytes());
        return;
    }

    if method == "GET" && path == "/api/instances" {
        let mut st = state.lock().unwrap();
        // Clean exited managed children
        st.instances.retain(|_, inst| match &mut inst.child {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => true,
        });
        discover(&mut st, mgr_port);
        let entries: Vec<(String, u16, u16, String, bool)> = st
            .instances
            .values()
            .map(|i| (i.id.clone(), i.mcp_port, i.adb_port, i.data_dir.clone(), i.external))
            .collect();
        let bin = st.bin.to_string_lossy().into_owned();
        let data_root = st.data_root.to_string_lossy().into_owned();
        drop(st);

        let mut items = vec![];
        let mut dead_ext = vec![];
        for (id, mcp_port, adb_port, data_dir, external) in entries {
            let mut online = false;
            let mut info_json = "null".to_string();
            if let Some(resp) = mcp_call(mcp_port, "get_screen_info", 1000) {
                if let Some(txt) = json_str_field(&resp, "text") {
                    if txt.starts_with('{') {
                        info_json = txt;
                        online = true;
                    }
                }
            }
            if !online && external {
                dead_ext.push(id);
                continue;
            }
            items.push(format!(
                "{{\"id\":\"{}\",\"mcpPort\":{mcp_port},\"adbPort\":{adb_port},\"dataDir\":\"{}\",\"external\":{external},\"online\":{online},\"info\":{info_json}}}",
                json_escape(&id),
                json_escape(&data_dir)
            ));
        }
        if !dead_ext.is_empty() {
            let mut st = state.lock().unwrap();
            for id in dead_ext {
                st.instances.remove(&id);
            }
        }
        let resp = format!(
            "{{\"instances\":[{}],\"bin\":\"{}\",\"dataRoot\":\"{}\"}}",
            items.join(","),
            json_escape(&bin),
            json_escape(&data_root)
        );
        send_http(s, "200 OK", "application/json", resp.as_bytes());
        return;
    }

    if method == "POST" && path == "/api/instances" {
        let apk = json_str_field(body, "apk").filter(|x| !x.is_empty());
        let mut st = state.lock().unwrap();
        let used_mcp: Vec<u16> = st.instances.values().map(|i| i.mcp_port).collect();
        let used_adb: Vec<u16> = st.instances.values().map(|i| i.adb_port).filter(|&p| p > 0).collect();
        let mcp_port = next_free_port(&used_mcp, MCP_START, 1);
        let adb_port = next_free_port(&used_adb, ADB_START, 2);
        let id = format!("inst-{mcp_port}");
        let data_dir = st.data_root.join(&id);
        let _ = std::fs::create_dir_all(&data_dir);
        let mut cmd = Command::new(&st.bin);
        cmd.args([
            "--data",
            &data_dir.to_string_lossy(),
            "--adb",
            &adb_port.to_string(),
            "--mcp",
            &mcp_port.to_string(),
            "--tray",
            "--no-stats",
        ]);
        if let Some(a) = &apk {
            cmd.args(["--app", a]);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match cmd.spawn() {
            Ok(child) => {
                let pid = child.id();
                st.instances.insert(
                    id.clone(),
                    Instance {
                        id: id.clone(),
                        mcp_port,
                        adb_port,
                        data_dir: data_dir.to_string_lossy().into_owned(),
                        external: false,
                        child: Some(child),
                    },
                );
                let out = format!(
                    "{{\"id\":\"{id}\",\"mcpPort\":{mcp_port},\"adbPort\":{adb_port},\"pid\":{pid}}}"
                );
                send_http(s, "201 Created", "application/json", out.as_bytes());
            }
            Err(e) => {
                let out = format!("{{\"error\":\"{}\"}}", json_escape(&e.to_string()));
                send_http(s, "500 Internal Server Error", "application/json", out.as_bytes());
            }
        }
        return;
    }

    if let Some(rest) = path.strip_prefix("/api/instances/") {
        if let Some((id, action)) = rest.split_once('/') {
            let mcp_port = {
                let st = state.lock().unwrap();
                st.instances.get(id).map(|i| i.mcp_port)
            };
            let Some(port) = mcp_port else {
                send_http(s, "404 Not Found", "application/json", br#"{"error":"unknown instance"}"#);
                return;
            };
            if method == "GET" && action == "preview.png" {
                if let Some(resp) = mcp_call(port, "screenshot", 3000) {
                    if let Some(b64) = json_str_field(&resp, "data") {
                        if let Some(png) = b64_decode(&b64) {
                            send_http(s, "200 OK", "image/png", &png);
                            return;
                        }
                    }
                }
                send_http(s, "503 Service Unavailable", "application/json", br#"{"error":"no frame"}"#);
                return;
            }
            if method == "POST" && matches!(action, "show" | "hide" | "toggle") {
                let tool = format!("{action}_window");
                let _ = mcp_call(port, &tool, 1500);
                send_http(s, "200 OK", "application/json", br#"{"ok":true}"#);
                return;
            }
            if method == "POST" && action == "stop" {
                let _ = mcp_call(port, "quit", 1500);
                let mut st = state.lock().unwrap();
                if let Some(mut inst) = st.instances.remove(id) {
                    if let Some(mut c) = inst.child.take() {
                        let _ = c.kill();
                    }
                }
                send_http(s, "200 OK", "application/json", br#"{"ok":true}"#);
                return;
            }
        }
    }

    send_http(s, "404 Not Found", "application/json", br#"{"error":"not found"}"#);
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push(((a << 2) | (b >> 4)) as u8);
        if chunk.len() > 2 && chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((((b & 0xf) << 4) | (c >> 2)) as u8);
            if chunk.len() > 3 && chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((((c & 0x3) << 6) | d) as u8);
            }
        }
    }
    Some(out)
}

#[cfg(windows)]
fn open_native_window(url: &str) {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    ];
    for c in candidates {
        if Path::new(c).exists() {
            if Command::new(c)
                .args([&format!("--app={url}"), "--window-size=1040,720"])
                .spawn()
                .is_ok()
            {
                return;
            }
        }
    }
    let _ = Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
}

#[cfg(not(windows))]
fn open_native_window(url: &str) {
    let _ = Command::new("xdg-open").arg(url).spawn();
}

fn main() {
    let mut port = DEFAULT_PORT;
    let mut headless = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => {
                if let Some(p) = args.next().and_then(|v| v.parse().ok()) {
                    port = p;
                }
            }
            "--headless" => headless = true,
            _ => {}
        }
    }

    let bin = detect_bin();
    let data_root = default_data_root(&bin);
    let state = Arc::new(Mutex::new(State {
        bin,
        data_root,
        instances: BTreeMap::new(),
    }));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .unwrap_or_else(|e| panic!("cannot bind 127.0.0.1:{port}: {e}"));
    let url = format!("http://127.0.0.1:{port}");
    if !headless {
        open_native_window(&url);
    }

    for stream in listener.incoming().flatten() {
        let st = Arc::clone(&state);
        std::thread::spawn(move || handle(stream, st, port));
    }
}
