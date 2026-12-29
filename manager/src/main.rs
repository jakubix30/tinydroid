#![cfg_attr(windows, windows_subsystem = "windows")]
//! True native Tinydroid Manager (pure Rust + Win32 GDI, ZERO Edge / Chrome / WebView2).
//! - Runs both a native Win32 live-preview window AND the HTTP dashboard (`http://127.0.0.1:18080`).
//! - `--server` (or `--headless`): run only the HTTP server without opening a native window.
//! - `--port <PORT>`: override HTTP port (default 18080).
//! - Auto-detects `tinydroid.exe` or the newest `tinydroid-v*.exe` in the same folder.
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

#[derive(Clone)]
struct Thumb {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
}

#[derive(Clone)]
struct InstanceInfo {
    online: bool,
    hidden: bool,
    rss_kb: u64,
    java_heap_kb: u64,
    package: String,
    raw_json: String,
}

impl Default for InstanceInfo {
    fn default() -> Self {
        Self {
            online: false,
            hidden: false,
            rss_kb: 0,
            java_heap_kb: 0,
            package: String::new(),
            raw_json: "null".into(),
        }
    }
}

struct Instance {
    id: String,
    mcp_port: u16,
    adb_port: u16,
    data_dir: String,
    external: bool,
    child: Option<Child>,
    info: InstanceInfo,
    thumb: Option<Thumb>,
}

struct State {
    bin: PathBuf,
    data_root: PathBuf,
    instances: BTreeMap<String, Instance>,
}

#[derive(Clone)]
struct CardSnapshot {
    id: String,
    mcp_port: u16,
    adb_port: u16,
    online: bool,
    hidden: bool,
    rss_kb: u64,
    java_heap_kb: u64,
    package: String,
    thumb: Option<Thumb>,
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
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        let lower = n.to_lowercase();
                        lower.starts_with("tinydroid-v")
                            && (lower.ends_with(".exe") || !lower.contains('.'))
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

fn http_req_bytes(port: u16, method: &str, path: &str, body: &str, connect_ms: u64, io_ms: u64) -> Option<Vec<u8>> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(connect_ms)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_millis(io_ms)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(io_ms)));
    let req = if body.is_empty() {
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    s.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::with_capacity(4096);
    s.read_to_end(&mut raw).ok()?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return None;
    }
    Some(raw[split + 4..].to_vec())
}

fn http_req(port: u16, method: &str, path: &str, body: &str, connect_ms: u64, io_ms: u64) -> Option<String> {
    http_req_bytes(port, method, path, body, connect_ms, io_ms)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn mcp_call(port: u16, tool: &str, io_ms: u64) -> Option<String> {
    let payload = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{{}}}}}}"
    );
    http_req(port, "POST", "/mcp", &payload, 200, io_ms)
}

fn fetch_thumb(port: u16) -> Option<Thumb> {
    let body = http_req_bytes(port, "GET", "/thumb", "", 150, 900)?;
    if body.len() < 8 {
        return None;
    }
    let w = u32::from_le_bytes(body[0..4].try_into().ok()?);
    let h = u32::from_le_bytes(body[4..8].try_into().ok()?);
    let need = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if w == 0 || h == 0 || body.len() < 8 + need {
        return None;
    }
    Some(Thumb {
        w,
        h,
        bgra: body[8..8 + need].to_vec(),
    })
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

fn json_u64_field(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let s: String = json[start..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    s.parse().ok()
}

fn json_bool_field(json: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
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

fn spawn_instance(state: &Arc<Mutex<State>>, apk: Option<String>) -> Result<(String, u16, u16, u32), String> {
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
    let child = cmd.spawn().map_err(|e| e.to_string())?;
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
            info: InstanceInfo::default(),
            thumb: None,
        },
    );
    Ok((id, mcp_port, adb_port, pid))
}

fn stop_all_instances(state: &Arc<Mutex<State>>) {
    let list: Vec<(u16, Option<Child>)> = {
        let mut st = state.lock().unwrap();
        let keys: Vec<String> = st.instances.keys().cloned().collect();
        let mut out = vec![];
        for k in keys {
            if let Some(mut inst) = st.instances.remove(&k) {
                out.push((inst.mcp_port, inst.child.take()));
            }
        }
        out
    };
    for (port, child) in list {
        let _ = mcp_call(port, "quit", 600);
        if let Some(mut c) = child {
            std::thread::sleep(Duration::from_millis(80));
            let _ = c.kill();
        }
    }
}

/// Background discovery thread: scans ports in parallel and NEVER holds `Mutex<State>` during I/O.
fn start_discovery_thread(state: Arc<Mutex<State>>, mgr_port: u16) {
    std::thread::spawn(move || loop {
        let known: Vec<u16> = {
            let st = state.lock().unwrap();
            st.instances.values().map(|i| i.mcp_port).collect()
        };
        let mut candidates = vec![];
        for range in [18100u16..=18130, 8088..=8099] {
            for p in range {
                if p != mgr_port && !known.contains(&p) {
                    candidates.push(p);
                }
            }
        }
        // Scan in small parallel batches so discovery finishes in ~150 ms instead of 8 seconds.
        let mut found = vec![];
        for batch in candidates.chunks(16) {
            let handles: Vec<_> = batch
                .iter()
                .copied()
                .map(|p| {
                    std::thread::spawn(move || {
                        http_req(p, "GET", "/health", "", 80, 150)
                            .filter(|b| b.contains("\"tinydroid-native-mcp\""))
                            .map(|_| p)
                    })
                })
                .collect();
            for h in handles {
                if let Ok(Some(p)) = h.join() {
                    found.push(p);
                }
            }
        }
        if !found.is_empty() {
            let mut st = state.lock().unwrap();
            for p in found {
                if st.instances.values().any(|i| i.mcp_port == p) {
                    continue;
                }
                let id = format!("mcp-{p}");
                st.instances.insert(
                    id.clone(),
                    Instance {
                        id,
                        mcp_port: p,
                        adb_port: 0,
                        data_dir: "(external)".into(),
                        external: true,
                        child: None,
                        info: InstanceInfo::default(),
                        thumb: None,
                    },
                );
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    });
}

/// Background poller thread: refreshes cached info & raw `/thumb` without blocking HTTP handlers.
fn start_poller_thread(state: Arc<Mutex<State>>) {
    std::thread::spawn(move || loop {
        let targets: Vec<(String, u16, bool)> = {
            let mut st = state.lock().unwrap();
            st.instances.retain(|_, inst| match &mut inst.child {
                Some(c) => matches!(c.try_wait(), Ok(None)),
                None => true,
            });
            st.instances
                .values()
                .map(|i| (i.id.clone(), i.mcp_port, i.external))
                .collect()
        };
        for (id, port, external) in targets {
            let mut info = InstanceInfo::default();
            if let Some(resp) = mcp_call(port, "get_screen_info", 500) {
                if let Some(txt) = json_str_field(&resp, "text") {
                    if txt.starts_with('{') {
                        info.online = true;
                        info.hidden = json_bool_field(&txt, "hidden").unwrap_or(false);
                        info.rss_kb = json_u64_field(&txt, "rss_kb").unwrap_or(0);
                        info.java_heap_kb = json_u64_field(&txt, "java_heap_kb").unwrap_or(0);
                        info.package = json_str_field(&txt, "package").unwrap_or_default();
                        info.raw_json = txt;
                    }
                }
            }
            let thumb = if info.online { fetch_thumb(port) } else { None };
            let mut st = state.lock().unwrap();
            if !info.online && external {
                st.instances.remove(&id);
            } else if let Some(inst) = st.instances.get_mut(&id) {
                inst.info = info;
                if thumb.is_some() {
                    inst.thumb = thumb;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(900));
    });
}

fn send_http(mut s: TcpStream, status: &str, ct: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn handle_http(mut s: TcpStream, state: Arc<Mutex<State>>) {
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

    // Instant non-blocking read from cache (< 1 ms)
    if method == "GET" && path == "/api/instances" {
        let st = state.lock().unwrap();
        let items: Vec<String> = st
            .instances
            .values()
            .map(|i| {
                format!(
                    "{{\"id\":\"{}\",\"mcpPort\":{},\"adbPort\":{},\"dataDir\":\"{}\",\"external\":{},\"online\":{},\"info\":{}}}",
                    json_escape(&i.id),
                    i.mcp_port,
                    i.adb_port,
                    json_escape(&i.data_dir),
                    i.external,
                    i.info.online,
                    i.info.raw_json
                )
            })
            .collect();
        let resp = format!(
            "{{\"instances\":[{}],\"bin\":\"{}\",\"dataRoot\":\"{}\"}}",
            items.join(","),
            json_escape(&st.bin.to_string_lossy()),
            json_escape(&st.data_root.to_string_lossy())
        );
        drop(st);
        send_http(s, "200 OK", "application/json", resp.as_bytes());
        return;
    }

    if method == "POST" && path == "/api/instances" {
        let apk = json_str_field(body, "apk").filter(|x| !x.is_empty());
        match spawn_instance(&state, apk) {
            Ok((id, mcp_port, adb_port, pid)) => {
                let out = format!(
                    "{{\"id\":\"{id}\",\"mcpPort\":{mcp_port},\"adbPort\":{adb_port},\"pid\":{pid}}}"
                );
                send_http(s, "201 Created", "application/json", out.as_bytes());
            }
            Err(e) => {
                let out = format!("{{\"error\":\"{}\"}}", json_escape(&e));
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
                if let Some(resp) = mcp_call(port, "screenshot", 2000) {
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
                let _ = mcp_call(port, &tool, 800);
                // Optimistically update cached `hidden` flag so UI updates immediately
                let mut st = state.lock().unwrap();
                if let Some(inst) = st.instances.get_mut(id) {
                    let new_hidden = match action {
                        "show" => false,
                        "hide" => true,
                        _ => !inst.info.hidden,
                    };
                    inst.info.hidden = new_hidden;
                    inst.info.raw_json = inst
                        .info
                        .raw_json
                        .replace("\"hidden\":true", if new_hidden { "\"hidden\":true" } else { "\"hidden\":false" })
                        .replace("\"hidden\":false", if new_hidden { "\"hidden\":true" } else { "\"hidden\":false" });
                }
                drop(st);
                send_http(s, "200 OK", "application/json", br#"{"ok":true}"#);
                return;
            }
            if method == "POST" && action == "stop" {
                let _ = mcp_call(port, "quit", 1000);
                let mut st = state.lock().unwrap();
                if let Some(mut inst) = st.instances.remove(id) {
                    if let Some(mut c) = inst.child.take() {
                        let _ = c.kill();
                    }
                }
                drop(st);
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

fn start_http_server(state: Arc<Mutex<State>>, port: u16) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .unwrap_or_else(|e| panic!("cannot bind 127.0.0.1:{port}: {e}"));
    for stream in listener.incoming().flatten() {
        let st = Arc::clone(&state);
        std::thread::spawn(move || handle_http(stream, st));
    }
}

// =====================================================================
// True native Win32 + GDI GUI (zero Edge, zero WebView2, ~4 MB RAM)
// =====================================================================
#[cfg(windows)]
mod gui {
    use super::*;
    use std::ptr::{null, null_mut};

    type H = isize;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        l: i32,
        t: i32,
        r: i32,
        b: i32,
    }
    impl Rect {
        fn hit(&self, x: i32, y: i32) -> bool {
            x >= self.l && x <= self.r && y >= self.t && y <= self.b
        }
    }
    #[repr(C)]
    #[derive(Default)]
    struct Pt {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Msg {
        hwnd: H,
        msg: u32,
        w: usize,
        l: isize,
        time: u32,
        pt: Pt,
    }
    #[repr(C)]
    struct WndClassW {
        size: u32,
        style: u32,
        proc_fn: unsafe extern "system" fn(H, u32, usize, isize) -> isize,
        cx: i32,
        wx: i32,
        inst: H,
        icon: H,
        cursor: H,
        back: H,
        menu: *const u16,
        class_name: *const u16,
        small_icon: H,
    }
    #[repr(C)]
    struct PaintStruct {
        hdc: H,
        erase: i32,
        rc: Rect,
        restore: i32,
        inc: i32,
        rgb: [u8; 32],
    }
    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_xppm: i32,
        bi_yppm: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }
    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 1],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> H;
    }
    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(c: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex: u32,
            cls: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: H,
            menu: H,
            inst: H,
            param: isize,
        ) -> H;
        fn DefWindowProcW(w: H, m: u32, a: usize, b: isize) -> isize;
        fn GetMessageW(m: *mut Msg, w: H, min: u32, max: u32) -> i32;
        fn TranslateMessage(m: *const Msg) -> i32;
        fn DispatchMessageW(m: *const Msg) -> isize;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(w: H) -> i32;
        fn ShowWindow(w: H, cmd: i32) -> i32;
        fn LoadIconW(inst: H, id: usize) -> H;
        fn LoadCursorW(inst: H, id: usize) -> H;
        fn BeginPaint(w: H, ps: *mut PaintStruct) -> H;
        fn EndPaint(w: H, ps: *const PaintStruct) -> i32;
        fn InvalidateRect(w: H, rc: *const Rect, erase: i32) -> i32;
        fn GetClientRect(w: H, rc: *mut Rect) -> i32;
        fn FillRect(hdc: H, rc: *const Rect, br: H) -> i32;
        fn DrawTextW(hdc: H, text: *const u16, len: i32, rc: *mut Rect, fmt: u32) -> i32;
        fn SetTimer(w: H, id: usize, ms: u32, f: isize) -> usize;
        fn KillTimer(w: H, id: usize) -> i32;
        fn MessageBoxW(w: H, text: *const u16, cap: *const u16, ty: u32) -> i32;
        fn GetDpiForWindow(w: H) -> u32;
        fn SetScrollInfo(w: H, bar: i32, info: *const ScrollInfo, redraw: i32) -> i32;
    }
    #[repr(C)]
    struct ScrollInfo {
        cb_size: u32,
        f_mask: u32,
        n_min: i32,
        n_max: i32,
        n_page: u32,
        n_pos: i32,
        n_track_pos: i32,
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(c: u32) -> H;
        fn DeleteObject(o: H) -> i32;
        fn CreateCompatibleDC(hdc: H) -> H;
        fn CreateCompatibleBitmap(hdc: H, w: i32, h: i32) -> H;
        fn SelectObject(hdc: H, o: H) -> H;
        fn BitBlt(dst: H, dx: i32, dy: i32, w: i32, h: i32, src: H, sx: i32, sy: i32, rop: u32) -> i32;
        fn DeleteDC(hdc: H) -> i32;
        fn SetBkMode(hdc: H, mode: i32) -> i32;
        fn SetTextColor(hdc: H, c: u32) -> u32;
        fn CreateFontW(
            h: i32,
            w: i32,
            esc: i32,
            ori: i32,
            wt: i32,
            it: u32,
            ul: u32,
            so: u32,
            cs: u32,
            op: u32,
            cp: u32,
            q: u32,
            pf: u32,
            face: *const u16,
        ) -> H;
        fn SetStretchBltMode(hdc: H, mode: i32) -> i32;
        fn StretchDIBits(
            hdc: H,
            dx: i32,
            dy: i32,
            dw: i32,
            dh: i32,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            bits: *const u8,
            info: *const BitmapInfo,
            usage: u32,
            rop: u32,
        ) -> i32;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(w: H, attr: u32, val: *const i32, size: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    // Colours are 0x00BBGGRR in Win32 GDI
    const COL_BG: u32 = 0x16_11_0e;
    const COL_CARD: u32 = 0x22_1b_16;
    const COL_BORDER: u32 = 0x3d_32_2a;
    const COL_ACCENT: u32 = 0xf6_82_3b;
    const COL_DANGER: u32 = 0x26_26_7f;
    const COL_BTN: u32 = 0x30_26_1f;
    const COL_TEXT: u32 = 0xf3_ed_e6;
    const COL_MUTED: u32 = 0x9e_94_8b;
    const COL_OK: u32 = 0x5e_c5_22;

    enum Hit {
        NewInstance,
        OpenUrl,
        Toggle(String, u16),
        Stop(String, u16),
    }

    struct Ui {
        state: Arc<Mutex<State>>,
        server_url: String,
        bin_name: String,
        hits: Vec<(Rect, Hit)>,
        dpi: i32,
        scroll_y: i32,
        content_h: i32,
        view_h: i32,
        font_title: H,
        font: H,
        font_bold: H,
        font_small: H,
        /// true if user chose "Close window, keep HTTP server alive"
        keep_server_alive: bool,
    }

    static mut UI: Option<Ui> = None;
    #[allow(static_mut_refs)]
    fn ui() -> &'static mut Ui {
        unsafe { UI.as_mut().unwrap() }
    }

    unsafe fn fill_rect(hdc: H, rc: &Rect, col: u32) {
        let br = CreateSolidBrush(col);
        FillRect(hdc, rc, br);
        DeleteObject(br);
    }

    unsafe fn frame_rect(hdc: H, rc: &Rect, col: u32) {
        let br = CreateSolidBrush(col);
        FillRect(hdc, &Rect { l: rc.l, t: rc.t, r: rc.r, b: rc.t + 1 }, br);
        FillRect(hdc, &Rect { l: rc.l, t: rc.b - 1, r: rc.r, b: rc.b }, br);
        FillRect(hdc, &Rect { l: rc.l, t: rc.t, r: rc.l + 1, b: rc.b }, br);
        FillRect(hdc, &Rect { l: rc.r - 1, t: rc.t, r: rc.r, b: rc.b }, br);
        DeleteObject(br);
    }

    unsafe fn draw_text(hdc: H, font: H, col: u32, text: &str, mut rc: Rect, fmt: u32) {
        SelectObject(hdc, font);
        SetTextColor(hdc, col);
        let w = wide(text);
        DrawTextW(hdc, w.as_ptr(), (w.len() - 1) as i32, &mut rc, fmt);
    }

    unsafe fn paint(hwnd: H) {
        let mut ps: PaintStruct = std::mem::zeroed();
        let hdc_screen = BeginPaint(hwnd, &mut ps);
        let mut cli = Rect::default();
        GetClientRect(hwnd, &mut cli);
        let cw = (cli.r - cli.l).max(1);
        let ch = (cli.b - cli.t).max(1);

        let hdc = CreateCompatibleDC(hdc_screen);
        let bmp = CreateCompatibleBitmap(hdc_screen, cw, ch);
        let old_bmp = SelectObject(hdc, bmp);
        SetBkMode(hdc, 1);

        let u = ui();
        u.hits.clear();
        let dpi = u.dpi.max(96);
        let sc = |v: i32| v * dpi / 96;

        // Background
        fill_rect(hdc, &cli, COL_BG);

        // Header bar
        let hdr_h = sc(80);
        let hdr = Rect { l: 0, t: 0, r: cw, b: hdr_h };
        fill_rect(hdc, &hdr, COL_CARD);
        fill_rect(hdc, &Rect { l: 0, t: hdr_h - 1, r: cw, b: hdr_h }, COL_BORDER);

        draw_text(
            hdc,
            u.font_title,
            COL_TEXT,
            "Tinydroid Manager",
            Rect { l: sc(22), t: sc(12), r: cw - sc(270), b: sc(44) },
            0x20,
        );

        let snap: Vec<CardSnapshot> = {
            let st = u.state.lock().unwrap();
            st.instances
                .values()
                .map(|i| CardSnapshot {
                    id: i.id.clone(),
                    mcp_port: i.mcp_port,
                    adb_port: i.adb_port,
                    online: i.info.online,
                    hidden: i.info.hidden,
                    rss_kb: i.info.rss_kb,
                    java_heap_kb: i.info.java_heap_kb,
                    package: i.info.package.clone(),
                    thumb: i.thumb.clone(),
                })
                .collect()
        };

        // Clickable server URL link
        let prefix = "Serwer: ";
        let prefix_rc = Rect { l: sc(22), t: sc(46), r: sc(80), b: sc(72) };
        draw_text(hdc, u.font_small, COL_MUTED, prefix, prefix_rc, 0x20);
        let link_l = sc(80);
        let link_w = sc(175);
        let link_rc = Rect { l: link_l, t: sc(46), r: link_l + link_w, b: sc(72) };
        draw_text(hdc, u.font_small, COL_ACCENT, &u.server_url, link_rc, 0x20);
        u.hits.push((link_rc, Hit::OpenUrl));

        let meta_txt = format!("•  {} instancji  •  {}", snap.len(), u.bin_name);
        draw_text(
            hdc,
            u.font_small,
            COL_MUTED,
            &meta_txt,
            Rect { l: link_rc.r + sc(4), t: sc(46), r: cw - sc(270), b: sc(72) },
            0x20,
        );

        // "+ Nowa instancja" button
        let new_btn = Rect { l: (cw - sc(250)).max(sc(280)), t: sc(20), r: cw - sc(22), b: sc(60) };
        fill_rect(hdc, &new_btn, COL_ACCENT);
        draw_text(hdc, u.font_bold, 0x00ff_ffff, "+ Nowa instancja (--tray)", new_btn, 0x25);
        u.hits.push((new_btn, Hit::NewInstance));

        // Cards grid
        let pad = sc(20);
        let card_w = sc(260);
        let card_h = sc(470);
        let preview_h = sc(330);
        let cols = ((cw - pad) / (card_w + pad)).max(1);
        let rows = if snap.is_empty() { 0 } else { (snap.len() as i32 + cols - 1) / cols };
        let content_h = if rows == 0 { 0 } else { pad + rows * (card_h + pad) };
        let view_h = (ch - hdr_h).max(1);
        let max_scroll = (content_h - view_h).max(0);
        if u.scroll_y > max_scroll { u.scroll_y = max_scroll; }
        if u.scroll_y < 0 { u.scroll_y = 0; }
        u.content_h = content_h;
        u.view_h = view_h;

        let si = ScrollInfo {
            cb_size: std::mem::size_of::<ScrollInfo>() as u32,
            f_mask: 0x17, // SIF_ALL
            n_min: 0,
            n_max: content_h.max(1),
            n_page: view_h as u32,
            n_pos: u.scroll_y,
            n_track_pos: 0,
        };
        SetScrollInfo(hwnd, 1 /* SB_VERT */, &si, 1);

        if snap.is_empty() {
            draw_text(
                hdc,
                u.font,
                COL_MUTED,
                "Brak aktywnych instancji. Kliknij „+ Nowa instancja (--tray)”.",
                Rect { l: sc(20), t: hdr_h + sc(80), r: cw - sc(20), b: hdr_h + sc(150) },
                0x25,
            );
        } else {
            for (i, c) in snap.iter().enumerate() {
                let col = (i as i32) % cols;
                let row = (i as i32) / cols;
                let x = pad + col * (card_w + pad);
                let y = hdr_h + pad + row * (card_h + pad) - u.scroll_y;
                if y + card_h < hdr_h || y > ch {
                    continue;
                }
                let card = Rect { l: x, t: y, r: x + card_w, b: y + card_h };
                fill_rect(hdc, &card, COL_CARD);
                frame_rect(hdc, &card, COL_BORDER);

                // Preview area
                let prv = Rect { l: x + 1, t: y + 1, r: x + card_w - 1, b: y + preview_h };
                fill_rect(hdc, &prv, 0x000f_0b09);
                if let Some(th) = &c.thumb {
                    let bi = BitmapInfo {
                        header: BitmapInfoHeader {
                            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                            bi_width: th.w as i32,
                            bi_height: -(th.h as i32), // top-down
                            bi_planes: 1,
                            bi_bit_count: 32,
                            bi_compression: 0,
                            bi_size_image: 0,
                            bi_xppm: 0,
                            bi_yppm: 0,
                            bi_clr_used: 0,
                            bi_clr_important: 0,
                        },
                        colors: [0],
                    };
                    let pw = (prv.r - prv.l) as f32;
                    let ph = (prv.b - prv.t) as f32;
                    let scale = (pw / th.w as f32).min(ph / th.h as f32);
                    let dw = (th.w as f32 * scale) as i32;
                    let dh = (th.h as f32 * scale) as i32;
                    let dx = prv.l + ((pw as i32 - dw) / 2);
                    let dy = prv.t + ((ph as i32 - dh) / 2);
                    SetStretchBltMode(hdc, 4); // HALFTONE
                    StretchDIBits(
                        hdc,
                        dx,
                        dy,
                        dw,
                        dh,
                        0,
                        0,
                        th.w as i32,
                        th.h as i32,
                        th.bgra.as_ptr(),
                        &bi,
                        0,
                        0x00cc_0020,
                    );
                } else {
                    draw_text(hdc, u.font_small, COL_MUTED, "Brak klatki...", prv, 0x25);
                }
                u.hits.push((prv, Hit::Toggle(c.id.clone(), c.mcp_port)));

                // Status badge
                let status_txt = if !c.online {
                    "Offline"
                } else if c.hidden {
                    "W tle"
                } else {
                    "Widoczna"
                };
                let status_col = if c.online { COL_OK } else { COL_MUTED };
                let badge = Rect { l: prv.r - sc(82), t: prv.t + sc(8), r: prv.r - sc(8), b: prv.t + sc(32) };
                fill_rect(hdc, &badge, 0x0011_11_11);
                draw_text(hdc, u.font_small, status_col, status_txt, badge, 0x25);

                // Metadata
                draw_text(hdc, u.font_bold, COL_TEXT, &c.id, Rect { l: x + sc(12), t: y + preview_h + sc(8), r: x + card_w - sc(12), b: y + preview_h + sc(32) }, 0x20);
                let pkg = if c.package.is_empty() { "—" } else { c.package.as_str() };
                draw_text(hdc, u.font_small, COL_MUTED, pkg, Rect { l: x + sc(12), t: y + preview_h + sc(32), r: x + card_w - sc(12), b: y + preview_h + sc(52) }, 0x20);
                let stats = if c.online {
                    format!("{} MB RAM • Java {:.1} MB", c.rss_kb / 1024, c.java_heap_kb as f64 / 1024.0)
                } else {
                    "—".into()
                };
                draw_text(hdc, u.font_small, COL_MUTED, &stats, Rect { l: x + sc(12), t: y + preview_h + sc(52), r: x + card_w - sc(12), b: y + preview_h + sc(72) }, 0x20);
                let ports = if c.adb_port > 0 {
                    format!("MCP :{} • ADB :{}", c.mcp_port, c.adb_port)
                } else {
                    format!("MCP :{}", c.mcp_port)
                };
                draw_text(hdc, u.font_small, COL_MUTED, &ports, Rect { l: x + sc(12), t: y + preview_h + sc(72), r: x + card_w - sc(12), b: y + preview_h + sc(92) }, 0x20);

                // Single toggle button + Stop button
                let btn_y1 = y + card_h - sc(42);
                let btn_y2 = y + card_h - sc(10);
                let mid = x + card_w / 2;
                let toggle_rc = Rect { l: x + sc(10), t: btn_y1, r: mid - sc(5), b: btn_y2 };
                let stop_rc = Rect { l: mid + sc(5), t: btn_y1, r: x + card_w - sc(10), b: btn_y2 };
                fill_rect(hdc, &toggle_rc, COL_BTN);
                frame_rect(hdc, &toggle_rc, COL_BORDER);
                draw_text(hdc, u.font_small, COL_TEXT, if c.hidden { "Pokaż" } else { "Ukryj" }, toggle_rc, 0x25);
                fill_rect(hdc, &stop_rc, COL_DANGER);
                draw_text(hdc, u.font_small, 0x00ff_ffff, "Stop", stop_rc, 0x25);
                u.hits.push((toggle_rc, Hit::Toggle(c.id.clone(), c.mcp_port)));
                u.hits.push((stop_rc, Hit::Stop(c.id.clone(), c.mcp_port)));
            }
        }

        BitBlt(hdc_screen, 0, 0, cw, ch, hdc, 0, 0, 0x00cc_0020);
        SelectObject(hdc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(hdc);
        EndPaint(hwnd, &ps);
    }

    unsafe extern "system" fn wnd_proc(hwnd: H, msg: u32, wparam: usize, lparam: isize) -> isize {
        match msg {
            0x000f => {
                // WM_PAINT
                paint(hwnd);
                0
            }
            0x0014 => 1, // WM_ERASEBKGND (double-buffered)
            0x0113 => {
                // WM_TIMER
                InvalidateRect(hwnd, null(), 0);
                0
            }
            0x020a => {
                // WM_MOUSEWHEEL
                let u = ui();
                let delta = ((wparam >> 16) as i16) as i32;
                let step = u.dpi.max(96) * 80 / 96;
                let max_scroll = (u.content_h - u.view_h).max(0);
                u.scroll_y = (u.scroll_y - delta.signum() * step).clamp(0, max_scroll);
                InvalidateRect(hwnd, null(), 0);
                0
            }
            0x0115 => {
                // WM_VSCROLL
                let u = ui();
                let code = (wparam & 0xffff) as u32;
                let max_scroll = (u.content_h - u.view_h).max(0);
                let line = u.dpi.max(96) * 60 / 96;
                let page = (u.view_h - line).max(line);
                match code {
                    0 => u.scroll_y = (u.scroll_y - line).max(0), // SB_LINEUP
                    1 => u.scroll_y = (u.scroll_y + line).min(max_scroll), // SB_LINEDOWN
                    2 => u.scroll_y = (u.scroll_y - page).max(0), // SB_PAGEUP
                    3 => u.scroll_y = (u.scroll_y + page).min(max_scroll), // SB_PAGEDOWN
                    4 | 5 => {
                        // SB_THUMBPOSITION / SB_THUMBTRACK
                        let pos = ((wparam >> 16) & 0xffff) as i32;
                        u.scroll_y = pos.clamp(0, max_scroll);
                    }
                    _ => {}
                }
                InvalidateRect(hwnd, null(), 0);
                0
            }
            0x0202 => {
                // WM_LBUTTONUP
                let x = (lparam & 0xffff) as i16 as i32;
                let y = ((lparam >> 16) & 0xffff) as i16 as i32;
                let u = ui();
                let hit = u.hits.iter().find(|(rc, _)| rc.hit(x, y)).map(|(_, h)| match h {
                    Hit::NewInstance => Hit::NewInstance,
                    Hit::OpenUrl => Hit::OpenUrl,
                    Hit::Toggle(id, p) => Hit::Toggle(id.clone(), *p),
                    Hit::Stop(id, p) => Hit::Stop(id.clone(), *p),
                });
                if let Some(h) = hit {
                    let st = Arc::clone(&u.state);
                    match h {
                        Hit::NewInstance => {
                            let _ = spawn_instance(&st, None);
                            InvalidateRect(hwnd, null(), 0);
                        }
                        Hit::OpenUrl => {
                            let _ = Command::new("rundll32.exe")
                                .args(["url.dll,FileProtocolHandler", &u.server_url])
                                .spawn();
                        }
                        Hit::Toggle(id, port) => {
                            // Optimistic flip for instant UI response, MCP call in background thread
                            {
                                let mut s = st.lock().unwrap();
                                if let Some(inst) = s.instances.get_mut(&id) {
                                    inst.info.hidden = !inst.info.hidden;
                                }
                            }
                            InvalidateRect(hwnd, null(), 0);
                            std::thread::spawn(move || {
                                let _ = mcp_call(port, "toggle_window", 800);
                            });
                        }
                        Hit::Stop(id, port) => {
                            std::thread::spawn(move || {
                                let _ = mcp_call(port, "quit", 1000);
                                let mut s = st.lock().unwrap();
                                if let Some(mut inst) = s.instances.remove(&id) {
                                    if let Some(mut c) = inst.child.take() {
                                        let _ = c.kill();
                                    }
                                }
                            });
                            InvalidateRect(hwnd, null(), 0);
                        }
                    }
                }
                0
            }
            0x0010 => {
                // WM_CLOSE: ask user whether to stop everything or keep HTTP server + instances running
                let text = wide("Czy zamknąć Tinydroid Manager całkowicie i wyłączyć wszystkie instancje?\n\n• TAK — zamknij wszystko i wyłącz wszystkie instancje\n• NIE — zamknij tylko okno, zostaw serwer WWW i instancje w tle\n• ANULUJ — wróć do okna");
                let cap = wide("Tinydroid Manager");
                let choice = MessageBoxW(hwnd, text.as_ptr(), cap.as_ptr(), 0x23 /* MB_YESNOCANCEL | MB_ICONQUESTION */);
                match choice {
                    6 => {
                        // IDYES: close everything + stop all instances
                        ui().keep_server_alive = false;
                        stop_all_instances(&ui().state);
                        DestroyWindow(hwnd);
                    }
                    7 => {
                        // IDNO: hide/close window, keep server & instances running
                        ui().keep_server_alive = true;
                        ShowWindow(hwnd, 0);
                        DestroyWindow(hwnd);
                    }
                    _ => {} // IDCANCEL
                }
                0
            }
            0x0002 => {
                // WM_DESTROY
                KillTimer(hwnd, 1);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn run(state: Arc<Mutex<State>>, server_url: String, bin_name: String) -> bool {
        unsafe {
            let inst = GetModuleHandleW(null());
            let cls = wide("TinydroidManager");
            let icon = LoadIconW(inst, 1);
            let wc = WndClassW {
                size: std::mem::size_of::<WndClassW>() as u32,
                style: 0,
                proc_fn: wnd_proc,
                cx: 0,
                wx: 0,
                inst,
                icon,
                cursor: LoadCursorW(0, 32512),
                back: 0,
                menu: null(),
                class_name: cls.as_ptr(),
                small_icon: icon,
            };
            RegisterClassExW(&wc);
            let title = wide("Tinydroid Manager");
            let hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                0x00cf_0000 | 0x0020_0000, // WS_OVERLAPPEDWINDOW | WS_VSCROLL
                120,
                80,
                1140,
                720,
                0,
                0,
                inst,
                0,
            );
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let sf = |px: i32| -(px * dpi / 96);
            let font_title = CreateFontW(sf(22), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            let font = CreateFontW(sf(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            let font_bold = CreateFontW(sf(16), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            let font_small = CreateFontW(sf(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            UI = Some(Ui {
                state,
                server_url,
                bin_name,
                hits: vec![],
                dpi,
                scroll_y: 0,
                content_h: 0,
                view_h: 0,
                font_title,
                font,
                font_bold,
                font_small,
                keep_server_alive: false,
            });
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, 20, &dark, 4);
            ShowWindow(hwnd, 10);
            SetTimer(hwnd, 1, 500, 0);
            let mut msg = Msg::default();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = null_mut::<u8>();
            ui().keep_server_alive
        }
    }
}

fn main() {
    let mut port = DEFAULT_PORT;
    let mut server_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => {
                if let Some(p) = args.next().and_then(|v| v.parse().ok()) {
                    port = p;
                }
            }
            "--server" | "--headless" => server_only = true,
            _ => {}
        }
    }

    let bin = detect_bin();
    let bin_name = bin
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tinydroid.exe".into());
    let data_root = default_data_root(&bin);
    let state = Arc::new(Mutex::new(State {
        bin,
        data_root,
        instances: BTreeMap::new(),
    }));

    start_discovery_thread(Arc::clone(&state), port);
    start_poller_thread(Arc::clone(&state));

    let server_url = format!("http://127.0.0.1:{port}");

    #[cfg(windows)]
    if !server_only {
        let srv_state = Arc::clone(&state);
        let srv_thread = std::thread::spawn(move || start_http_server(srv_state, port));
        let keep_server = gui::run(Arc::clone(&state), server_url, bin_name);
        if keep_server {
            // User chose "No": keep HTTP server & all instances alive in the background.
            let _ = srv_thread.join();
        }
        return;
    }

    let _ = (server_only, server_url, bin_name);
    start_http_server(state, port);
}
