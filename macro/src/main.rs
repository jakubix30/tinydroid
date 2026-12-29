#![cfg_attr(windows, windows_subsystem = "windows")]
//! Native Tinydroid Macro Runner (pure Rust + Win32 GDI, zero external dependencies).
//! - GUI mode (default on Windows): DPI-scaled dark UI to pick detected MCP instances,
//!   select a `.macro` file, set loop count, run, and view live logs.
//! - CLI mode: `tinydroid-macro.exe --url http://127.0.0.1:18100/mcp --file settings.macro [--loop N]`
mod ocr;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
struct Target {
    port: u16,
    url: String,
    pkg: String,
    selected: bool,
}

struct AppState {
    targets: Vec<Target>,
    macros: Vec<PathBuf>,
    selected_macro: usize,
    loops: u32,
    running: bool,
    logs: Vec<String>,
}

impl AppState {
    fn log(&mut self, line: impl Into<String>) {
        self.logs.push(line.into());
        if self.logs.len() > 200 {
            let drain = self.logs.len() - 200;
            self.logs.drain(..drain);
        }
    }
}

fn parse_port(url: &str) -> u16 {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host_port = rest.split('/').next().unwrap_or(rest);
    host_port
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(18100)
}

fn http_req(port: u16, method: &str, path: &str, body: &str, connect_ms: u64, io_ms: u64) -> Option<String> {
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
    Some(String::from_utf8_lossy(&raw[split + 4..]).into_owned())
}

fn mcp_call(port: u16, tool: &str, args_json: &str, io_ms: u64) -> Result<String, String> {
    let payload = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{args_json}}}}}"
    );
    http_req(port, "POST", "/mcp", &payload, 300, io_ms)
        .ok_or_else(|| format!("MCP :{port} unreachable for {tool}"))
}

fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o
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

fn scan_instances() -> Vec<Target> {
    let mut ports = vec![];
    for r in [18100u16..=18130, 8088..=8099] {
        for p in r {
            ports.push(p);
        }
    }
    let mut found = vec![];
    for batch in ports.chunks(16) {
        let handles: Vec<_> = batch
            .iter()
            .copied()
            .map(|p| {
                std::thread::spawn(move || {
                    http_req(p, "GET", "/health", "", 80, 160)
                        .filter(|b| b.contains("\"tinydroid-native-mcp\""))
                        .map(|b| Target {
                            port: p,
                            url: format!("http://127.0.0.1:{p}/mcp"),
                            pkg: json_str_field(&b, "package").unwrap_or_default(),
                            selected: true,
                        })
                })
            })
            .collect();
        for h in handles {
            if let Ok(Some(t)) = h.join() {
                found.push(t);
            }
        }
    }
    found.sort_by_key(|t| t.port);
    found
}

fn scan_macros() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("macros"));
            dirs.push(p.join("tools").join("mcp-native"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("tools").join("mcp-native"));
    }
    let mut out = vec![];
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("macro")) {
                    if !out.iter().any(|existing: &PathBuf| existing == &p) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out.sort();
    out
}

fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 { return None; }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

fn color_match(a: (u8, u8, u8), b: (u8, u8, u8), tol: i32) -> bool {
    (a.0 as i32 - b.0 as i32).abs() <= tol
        && (a.1 as i32 - b.1 as i32).abs() <= tol
        && (a.2 as i32 - b.2 as i32).abs() <= tol
}

fn pseudo_rand(seed: &mut u64) -> u64 {
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *seed = x;
    x
}

fn grab_temp_png(port: u16) -> Result<PathBuf, String> {
    let r = mcp_call(port, "screenshot", "{}", 4000)?;
    let b64 = json_str_field(&r, "data").ok_or_else(|| "screenshot returned no image data".to_string())?;
    let png = b64_decode(&b64).ok_or_else(|| "screenshot base64 decode failed".to_string())?;
    let path = std::env::temp_dir().join(format!("td_macro_ocr_{port}.png"));
    std::fs::write(&path, &png).map_err(|e| format!("write temp png: {e}"))?;
    Ok(path)
}

fn run_single_cmd<F: FnMut(String)>(port: u16, line: &str, loop_i: u32, rng: &mut u64, log: &mut F) -> Result<(), String> {
    let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let parts: Vec<&str> = rest.split_whitespace().collect();
    match cmd.to_ascii_lowercase().as_str() {
        "wait" => {
            let ms = parts.first().and_then(|v| v.parse::<u64>().ok()).unwrap_or(500);
            std::thread::sleep(Duration::from_millis(ms));
        }
        "wait_rand" => {
            let lo = parts.first().and_then(|v| v.parse::<u64>().ok()).unwrap_or(300);
            let hi = parts.get(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(lo.max(800)).max(lo);
            let ms = lo + (pseudo_rand(rng) % (hi - lo + 1));
            std::thread::sleep(Duration::from_millis(ms));
            log(format!("[:{port}] wait_rand {ms}ms"));
        }
        "info" => {
            let r = mcp_call(port, "get_screen_info", "{}", 2000)?;
            let txt = json_str_field(&r, "text").unwrap_or(r);
            log(format!("[:{port}] {txt}"));
        }
        "tap" => {
            let x: f32 = parts.first().and_then(|v| v.parse().ok()).ok_or("tap: missing x")?;
            let y: f32 = parts.get(1).and_then(|v| v.parse().ok()).ok_or("tap: missing y")?;
            let hold: u64 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(80);
            mcp_call(port, "touch", &format!("{{\"action\":0,\"x\":{x},\"y\":{y}}}"), 1500)?;
            std::thread::sleep(Duration::from_millis(hold));
            mcp_call(port, "touch", &format!("{{\"action\":1,\"x\":{x},\"y\":{y}}}"), 1500)?;
            log(format!("[:{port}] tap ({x}, {y})"));
        }
        "tap_rand" => {
            let x: f32 = parts.first().and_then(|v| v.parse().ok()).ok_or("tap_rand: missing x")?;
            let y: f32 = parts.get(1).and_then(|v| v.parse().ok()).ok_or("tap_rand: missing y")?;
            let rad: i64 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(8).max(1);
            let hold: u64 = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(80);
            let dx = (pseudo_rand(rng) % ((rad * 2 + 1) as u64)) as i64 - rad;
            let dy = (pseudo_rand(rng) % ((rad * 2 + 1) as u64)) as i64 - rad;
            let (tx, ty) = ((x + dx as f32).max(0.0), (y + dy as f32).max(0.0));
            mcp_call(port, "touch", &format!("{{\"action\":0,\"x\":{tx},\"y\":{ty}}}"), 1500)?;
            std::thread::sleep(Duration::from_millis(hold));
            mcp_call(port, "touch", &format!("{{\"action\":1,\"x\":{tx},\"y\":{ty}}}"), 1500)?;
            log(format!("[:{port}] tap_rand ({tx:.0}, {ty:.0})"));
        }
        "wait_color" => {
            let x: i32 = parts.first().and_then(|v| v.parse().ok()).ok_or("wait_color: missing x")?;
            let y: i32 = parts.get(1).and_then(|v| v.parse().ok()).ok_or("wait_color: missing y")?;
            let want = parts.get(2).and_then(|v| parse_hex_color(v)).ok_or("wait_color: expected #RRGGBB")?;
            let timeout = parts.get(3).and_then(|v| v.parse::<u64>().ok()).unwrap_or(5000);
            let tol = parts.get(4).and_then(|v| v.parse::<i32>().ok()).unwrap_or(20);
            let deadline = std::time::Instant::now() + Duration::from_millis(timeout);
            loop {
                if let Ok(r) = mcp_call(port, "get_pixel", &format!("{{\"x\":{x},\"y\":{y}}}"), 1500) {
                    if let Some(got_s) = json_str_field(&r, "text") {
                        if let Some(got) = parse_hex_color(&got_s) {
                            if color_match(got, want, tol) {
                                log(format!("[:{port}] wait_color matched {got_s} at ({x},{y})"));
                                return Ok(());
                            }
                        }
                    }
                }
                if std::time::Instant::now() >= deadline {
                    return Err(format!("wait_color timed out after {timeout}ms at ({x},{y})"));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "if_color" => {
            let x: i32 = parts.first().and_then(|v| v.parse().ok()).ok_or("if_color: missing x")?;
            let y: i32 = parts.get(1).and_then(|v| v.parse().ok()).ok_or("if_color: missing y")?;
            let want = parts.get(2).and_then(|v| parse_hex_color(v)).ok_or("if_color: expected #RRGGBB")?;
            let sub_cmd = parts[3..].join(" ");
            if let Ok(r) = mcp_call(port, "get_pixel", &format!("{{\"x\":{x},\"y\":{y}}}"), 1500) {
                if let Some(got) = json_str_field(&r, "text").and_then(|s| parse_hex_color(&s)) {
                    if color_match(got, want, 20) && !sub_cmd.is_empty() {
                        run_single_cmd(port, &sub_cmd, loop_i, rng, log)?;
                    }
                }
            }
        }
        "find_text" => {
            let query = rest.trim_matches('"');
            let png = grab_temp_png(port)?;
            let hits = ocr::find_text_in_png(&png, query, None)?;
            if let Some(h) = hits.first() {
                log(format!("[:{port}] find_text \"{query}\" -> ({},{}) pass={} \"{}\"", h.cx, h.cy, h.pass, h.text));
            } else {
                log(format!("[:{port}] find_text \"{query}\" -> not found"));
            }
        }
        "wait_text" => {
            let (query, timeout) = if let Some(q) = rest.strip_prefix('"').and_then(|s| s.split_once('"')) {
                (q.0, q.1.trim().parse::<u64>().unwrap_or(8000))
            } else {
                let q = parts.first().copied().unwrap_or("");
                let t = parts.get(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(8000);
                (q, t)
            };
            let deadline = std::time::Instant::now() + Duration::from_millis(timeout);
            loop {
                let png = grab_temp_png(port)?;
                let hits = ocr::find_text_in_png(&png, query, None)?;
                if let Some(h) = hits.first() {
                    log(format!("[:{port}] wait_text \"{query}\" matched ({},{}) pass={}", h.cx, h.cy, h.pass));
                    return Ok(());
                }
                if std::time::Instant::now() >= deadline {
                    return Err(format!("wait_text \"{query}\" timed out after {timeout}ms"));
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        }
        "tap_text" => {
            let (query, hold) = if let Some(q) = rest.strip_prefix('"').and_then(|s| s.split_once('"')) {
                (q.0, q.1.trim().parse::<u64>().unwrap_or(80))
            } else {
                let q = parts.first().copied().unwrap_or("");
                let h = parts.get(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(80);
                (q, h)
            };
            let png = grab_temp_png(port)?;
            let hits = ocr::find_text_in_png(&png, query, None)?;
            let h = hits.first().ok_or_else(|| format!("tap_text \"{query}\" not found"))?;
            mcp_call(port, "touch", &format!("{{\"action\":0,\"x\":{},\"y\":{}}}", h.cx, h.cy), 1500)?;
            std::thread::sleep(Duration::from_millis(hold));
            mcp_call(port, "touch", &format!("{{\"action\":1,\"x\":{},\"y\":{}}}", h.cx, h.cy), 1500)?;
            log(format!("[:{port}] tap_text \"{query}\" -> ({},{}) pass={}", h.cx, h.cy, h.pass));
        }
        "if_text" => {
            let (query, sub_cmd) = if let Some(q) = rest.strip_prefix('"').and_then(|s| s.split_once('"')) {
                (q.0, q.1.trim().to_string())
            } else {
                (parts.first().copied().unwrap_or(""), parts.get(1..).map(|s| s.join(" ")).unwrap_or_default())
            };
            let png = grab_temp_png(port)?;
            let hits = ocr::find_text_in_png(&png, query, None)?;
            if !hits.is_empty() && !sub_cmd.is_empty() {
                run_single_cmd(port, &sub_cmd, loop_i, rng, log)?;
            }
        }
        "swipe" => {
            let x1: f32 = parts.first().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let y1: f32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let x2: f32 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let y2: f32 = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let steps: i32 = parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(12);
            mcp_call(port, "swipe", &format!("{{\"x1\":{x1},\"y1\":{y1},\"x2\":{x2},\"y2\":{y2},\"steps\":{steps}}}"), 2500)?;
            log(format!("[:{port}] swipe ({x1},{y1})->({x2},{y2})"));
        }
        "text" => {
            let unquoted = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(rest);
            mcp_call(port, "text", &format!("{{\"text\":\"{}\"}}", json_escape(unquoted)), 1500)?;
            log(format!("[:{port}] text \"{unquoted}\""));
        }
        "key" => {
            let code: i32 = parts.first().and_then(|v| v.parse().ok()).ok_or("key: missing code")?;
            mcp_call(port, "press_key", &format!("{{\"code\":{code}}}"), 1500)?;
            log(format!("[:{port}] key {code}"));
        }
        "home" => { mcp_call(port, "home", "{}", 1500)?; log(format!("[:{port}] home")); }
        "back" => { mcp_call(port, "back", "{}", 1500)?; log(format!("[:{port}] back")); }
        "scroll" => {
            let x: f32 = parts.first().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let y: f32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let dx: f32 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let dy: f32 = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            mcp_call(port, "scroll", &format!("{{\"x\":{x},\"y\":{y},\"dx\":{dx},\"dy\":{dy}}}"), 1500)?;
            log(format!("[:{port}] scroll dx={dx} dy={dy}"));
        }
        "rotate" => {
            let to = parts.first().copied().unwrap_or("");
            mcp_call(port, "rotate", &format!("{{\"orientation\":\"{}\"}}", json_escape(to)), 1500)?;
            log(format!("[:{port}] rotate"));
        }
        "fps" => {
            let fps: i32 = parts.first().and_then(|v| v.parse().ok()).unwrap_or(60);
            mcp_call(port, "set_fps", &format!("{{\"fps\":{fps}}}"), 1500)?;
            log(format!("[:{port}] fps {fps}"));
        }
        "game" => {
            let mode = parts.first().copied().unwrap_or("auto");
            mcp_call(port, "set_game_mode", &format!("{{\"mode\":\"{}\"}}", json_escape(mode)), 1500)?;
            log(format!("[:{port}] game {mode}"));
        }
        "shot" => {
            let name = parts.first().copied().unwrap_or("shot_{i}.png").replace("{i}", &(loop_i + 1).to_string());
            let r = mcp_call(port, "screenshot", "{}", 4000)?;
            if let Some(b64) = json_str_field(&r, "data") {
                if let Some(png) = b64_decode(&b64) {
                    std::fs::write(&name, &png).map_err(|e| format!("write {name}: {e}"))?;
                    log(format!("[:{port}] shot -> {name} ({} bytes)", png.len()));
                } else { log(format!("[:{port}] shot decode failed")); }
            } else { log(format!("[:{port}] shot failed (no image data)")); }
        }
        other => return Err(format!("unknown command: {other}")),
    }
    Ok(())
}

fn run_macro_on_port<F: FnMut(String)>(port: u16, file: &Path, loops: u32, mut log: F) -> Result<(), String> {
    let raw = std::fs::read_to_string(file).map_err(|e| format!("read {}: {e}", file.display()))?;
    let cmds: Vec<&str> = raw.lines().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if cmds.is_empty() { return Err("macro file is empty".into()); }
    let mut rng = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1234_5678_9abc_def0)
        ^ (port as u64);
    for i in 0..loops {
        if loops > 1 { log(format!("[:{port}] --- loop {}/{} ---", i + 1, loops)); }
        for line in &cmds {
            run_single_cmd(port, line, i, &mut rng, &mut log)?;
        }
    }
    log(format!("[:{port}] Macro finished."));
    Ok(())
}

// =====================================================================
// DPI-scaled native Win32 dark GUI
// =====================================================================
#[cfg(windows)]
mod gui {
    use super::*;
    use std::ptr::null;

    type H = isize;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect { l: i32, t: i32, r: i32, b: i32 }
    impl Rect {
        fn hit(&self, x: i32, y: i32) -> bool { x >= self.l && x <= self.r && y >= self.t && y <= self.b }
    }
    #[repr(C)]
    #[derive(Default)]
    struct Pt { x: i32, y: i32 }
    #[repr(C)]
    #[derive(Default)]
    struct Msg { hwnd: H, msg: u32, w: usize, l: isize, time: u32, pt: Pt }
    #[repr(C)]
    struct WndClassW {
        size: u32, style: u32,
        proc_fn: unsafe extern "system" fn(H, u32, usize, isize) -> isize,
        cx: i32, wx: i32, inst: H, icon: H, cursor: H, back: H,
        menu: *const u16, class_name: *const u16, small_icon: H,
    }
    #[repr(C)]
    struct PaintStruct { hdc: H, erase: i32, rc: Rect, restore: i32, inc: i32, rgb: [u8; 32] }

    #[link(name = "kernel32")]
    extern "system" { fn GetModuleHandleW(name: *const u16) -> H; }
    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(c: *const WndClassW) -> u16;
        fn CreateWindowExW(ex: u32, cls: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: H, menu: H, inst: H, param: isize) -> H;
        fn DefWindowProcW(w: H, m: u32, a: usize, b: isize) -> isize;
        fn GetMessageW(m: *mut Msg, w: H, min: u32, max: u32) -> i32;
        fn TranslateMessage(m: *const Msg) -> i32;
        fn DispatchMessageW(m: *const Msg) -> isize;
        fn PostQuitMessage(code: i32);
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
        fn GetDpiForWindow(w: H) -> u32;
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
        fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, wt: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, face: *const u16) -> H;
    }
    #[link(name = "dwmapi")]
    extern "system" { fn DwmSetWindowAttribute(w: H, attr: u32, val: *const i32, size: u32) -> i32; }

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() }

    const COL_BG: u32 = 0x16_11_0e;
    const COL_CARD: u32 = 0x22_1b_16;
    const COL_BORDER: u32 = 0x3d_32_2a;
    const COL_ACCENT: u32 = 0xf6_82_3b;
    const COL_BTN: u32 = 0x30_26_1f;
    const COL_SEL: u32 = 0x45_2d_1b;
    const COL_TEXT: u32 = 0xf3_ed_e6;
    const COL_MUTED: u32 = 0x9e_94_8b;
    const COL_OK: u32 = 0x5e_c5_22;

    #[derive(Clone)]
    enum Hit {
        Refresh,
        Run,
        ToggleTarget(usize),
        SelectMacro(usize),
        CycleLoops,
    }

    struct Ui {
        state: Arc<Mutex<AppState>>,
        hits: Vec<(Rect, Hit)>,
        dpi: i32,
        font_title: H,
        font_bold: H,
        font: H,
        font_small: H,
    }

    static mut UI: Option<Ui> = None;
    #[allow(static_mut_refs)]
    fn ui() -> &'static mut Ui { unsafe { UI.as_mut().unwrap() } }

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
        let hdc_scr = BeginPaint(hwnd, &mut ps);
        let mut cli = Rect::default();
        GetClientRect(hwnd, &mut cli);
        let cw = (cli.r - cli.l).max(1);
        let ch = (cli.b - cli.t).max(1);
        let hdc = CreateCompatibleDC(hdc_scr);
        let bmp = CreateCompatibleBitmap(hdc_scr, cw, ch);
        let old = SelectObject(hdc, bmp);
        SetBkMode(hdc, 1);

        let u = ui();
        u.hits.clear();
        let dpi = u.dpi.max(96);
        let sc = |v: i32| v * dpi / 96;

        fill_rect(hdc, &cli, COL_BG);

        let hdr_h = sc(76);
        fill_rect(hdc, &Rect { l: 0, t: 0, r: cw, b: hdr_h }, COL_CARD);
        fill_rect(hdc, &Rect { l: 0, t: hdr_h - 1, r: cw, b: hdr_h }, COL_BORDER);
        draw_text(hdc, u.font_title, COL_TEXT, "Tinydroid Macro Runner", Rect { l: sc(20), t: sc(12), r: cw - sc(420), b: sc(44) }, 0x20);
        draw_text(hdc, u.font_small, COL_MUTED, "Wykrywa instancje MCP (18100–18130 / 8088–8099) i pliki .macro", Rect { l: sc(20), t: sc(44), r: cw - sc(420), b: sc(68) }, 0x20);

        let (targets, macros, sel_macro, loops, running, logs) = {
            let st = u.state.lock().unwrap();
            (st.targets.clone(), st.macros.clone(), st.selected_macro, st.loops, st.running, st.logs.clone())
        };

        let run_rc = Rect { l: cw - sc(160), t: sc(18), r: cw - sc(20), b: sc(58) };
        let loop_rc = Rect { l: cw - sc(275), t: sc(18), r: cw - sc(170), b: sc(58) };
        let ref_rc = Rect { l: cw - sc(390), t: sc(18), r: cw - sc(285), b: sc(58) };

        fill_rect(hdc, &ref_rc, COL_BTN);
        frame_rect(hdc, &ref_rc, COL_BORDER);
        draw_text(hdc, u.font_small, COL_TEXT, "Odśwież", ref_rc, 0x25);
        u.hits.push((ref_rc, Hit::Refresh));

        fill_rect(hdc, &loop_rc, COL_BTN);
        frame_rect(hdc, &loop_rc, COL_BORDER);
        draw_text(hdc, u.font_small, COL_TEXT, &format!("Pętla: {loops}x"), loop_rc, 0x25);
        u.hits.push((loop_rc, Hit::CycleLoops));

        fill_rect(hdc, &run_rc, if running { COL_BTN } else { COL_ACCENT });
        draw_text(hdc, u.font_bold, 0x00ff_ffff, if running { "Działa..." } else { "Uruchom" }, run_rc, 0x25);
        if !running {
            u.hits.push((run_rc, Hit::Run));
        }

        // Two-column top area: Instances (left) | .macro files (right)
        let pad = sc(18);
        let mid_x = cw / 2;
        let list_top = hdr_h + pad;
        let list_h = ((ch - hdr_h) / 2).max(sc(180));

        // Left panel: Instances
        let lbox = Rect { l: pad, t: list_top, r: mid_x - pad / 2, b: list_top + list_h };
        fill_rect(hdc, &lbox, COL_CARD);
        frame_rect(hdc, &lbox, COL_BORDER);
        draw_text(hdc, u.font_bold, COL_TEXT, &format!("Instancje MCP ({})", targets.len()), Rect { l: lbox.l + sc(12), t: lbox.t + sc(8), r: lbox.r - sc(12), b: lbox.t + sc(34) }, 0x20);
        if targets.is_empty() {
            draw_text(hdc, u.font_small, COL_MUTED, "Brak aktywnych instancji MCP.", Rect { l: lbox.l + sc(12), t: lbox.t + sc(48), r: lbox.r - sc(12), b: lbox.t + sc(80) }, 0x20);
        } else {
            let row_h = sc(38);
            for (i, t) in targets.iter().enumerate() {
                let ry = lbox.t + sc(40) + i as i32 * (row_h + sc(4));
                if ry + row_h > lbox.b - sc(6) { break; }
                let rr = Rect { l: lbox.l + sc(8), t: ry, r: lbox.r - sc(8), b: ry + row_h };
                fill_rect(hdc, &rr, if t.selected { COL_SEL } else { COL_BG });
                frame_rect(hdc, &rr, if t.selected { COL_ACCENT } else { COL_BORDER });
                let label = format!("{} {}  ({})", if t.selected { "[x]" } else { "[ ]" }, t.url, if t.pkg.is_empty() { "—" } else { &t.pkg });
                draw_text(hdc, u.font_small, if t.selected { COL_TEXT } else { COL_MUTED }, &label, Rect { l: rr.l + sc(10), t: rr.t, r: rr.r - sc(8), b: rr.b }, 0x24);
                u.hits.push((rr, Hit::ToggleTarget(i)));
            }
        }

        // Right panel: .macro files
        let rbox = Rect { l: mid_x + pad / 2, t: list_top, r: cw - pad, b: list_top + list_h };
        fill_rect(hdc, &rbox, COL_CARD);
        frame_rect(hdc, &rbox, COL_BORDER);
        draw_text(hdc, u.font_bold, COL_TEXT, &format!("Skrypty .macro ({})", macros.len()), Rect { l: rbox.l + sc(12), t: rbox.t + sc(8), r: rbox.r - sc(12), b: rbox.t + sc(34) }, 0x20);
        if macros.is_empty() {
            draw_text(hdc, u.font_small, COL_MUTED, "Umieść pliki .macro obok pliku exe.", Rect { l: rbox.l + sc(12), t: rbox.t + sc(48), r: rbox.r - sc(12), b: rbox.t + sc(80) }, 0x20);
        } else {
            let row_h = sc(38);
            for (i, m) in macros.iter().enumerate() {
                let ry = rbox.t + sc(40) + i as i32 * (row_h + sc(4));
                if ry + row_h > rbox.b - sc(6) { break; }
                let rr = Rect { l: rbox.l + sc(8), t: ry, r: rbox.r - sc(8), b: ry + row_h };
                let sel = i == sel_macro;
                fill_rect(hdc, &rr, if sel { COL_SEL } else { COL_BG });
                frame_rect(hdc, &rr, if sel { COL_ACCENT } else { COL_BORDER });
                let fname = m.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let label = format!("{} {}", if sel { "●" } else { "○" }, fname);
                draw_text(hdc, u.font_small, if sel { COL_TEXT } else { COL_MUTED }, &label, Rect { l: rr.l + sc(10), t: rr.t, r: rr.r - sc(8), b: rr.b }, 0x24);
                u.hits.push((rr, Hit::SelectMacro(i)));
            }
        }

        // Bottom log panel
        let log_box = Rect { l: pad, t: list_top + list_h + pad, r: cw - pad, b: ch - pad };
        fill_rect(hdc, &log_box, COL_CARD);
        frame_rect(hdc, &log_box, COL_BORDER);
        draw_text(hdc, u.font_bold, COL_OK, "Log wykonania", Rect { l: log_box.l + sc(12), t: log_box.t + sc(6), r: log_box.r - sc(12), b: log_box.t + sc(30) }, 0x20);
        let lh = sc(20);
        let max_lines = ((log_box.b - log_box.t - sc(38)) / lh).max(1) as usize;
        let start = logs.len().saturating_sub(max_lines);
        for (i, line) in logs[start..].iter().enumerate() {
            let ly = log_box.t + sc(32) + i as i32 * lh;
            draw_text(hdc, u.font_small, COL_TEXT, line, Rect { l: log_box.l + sc(12), t: ly, r: log_box.r - sc(12), b: ly + lh }, 0x20);
        }

        BitBlt(hdc_scr, 0, 0, cw, ch, hdc, 0, 0, 0x00cc_0020);
        SelectObject(hdc, old);
        DeleteObject(bmp);
        DeleteDC(hdc);
        EndPaint(hwnd, &ps);
    }

    fn trigger_refresh(state: Arc<Mutex<AppState>>) {
        std::thread::spawn(move || {
            let found = scan_instances();
            let macros = scan_macros();
            let mut st = state.lock().unwrap();
            st.targets = found;
            st.macros = macros;
            if st.selected_macro >= st.macros.len() {
                st.selected_macro = 0;
            }
            let msg = format!("Wykryto {} instancji, {} plików .macro", st.targets.len(), st.macros.len());
            st.log(msg);
        });
    }

    unsafe extern "system" fn wnd_proc(hwnd: H, msg: u32, wparam: usize, lparam: isize) -> isize {
        match msg {
            0x000f => {
                if UI.is_some() { paint(hwnd); }
                0
            }
            0x0014 => 1,
            0x0113 => { InvalidateRect(hwnd, null(), 0); 0 }
            0x0202 => {
                let x = (lparam & 0xffff) as i16 as i32;
                let y = ((lparam >> 16) & 0xffff) as i16 as i32;
                let u = ui();
                let hit = u.hits.iter().find(|(rc, _)| rc.hit(x, y)).map(|(_, h)| h.clone());
                if let Some(h) = hit {
                    let st_arc = Arc::clone(&u.state);
                    match h {
                        Hit::Refresh => trigger_refresh(st_arc),
                        Hit::CycleLoops => {
                            let mut st = st_arc.lock().unwrap();
                            st.loops = match st.loops { 1 => 3, 3 => 5, _ => 1 };
                        }
                        Hit::ToggleTarget(i) => {
                            let mut st = st_arc.lock().unwrap();
                            if let Some(t) = st.targets.get_mut(i) { t.selected = !t.selected; }
                        }
                        Hit::SelectMacro(i) => {
                            let mut st = st_arc.lock().unwrap();
                            st.selected_macro = i;
                        }
                        Hit::Run => {
                            let (ports, file, loops) = {
                                let mut st = st_arc.lock().unwrap();
                                let ports: Vec<u16> = st.targets.iter().filter(|t| t.selected).map(|t| t.port).collect();
                                let file = st.macros.get(st.selected_macro).cloned();
                                if ports.is_empty() {
                                    st.log("Zaznacz co najmniej jedną instancję MCP.");
                                    return 0;
                                }
                                let Some(f) = file else {
                                    st.log("Brak wybranego pliku .macro.");
                                    return 0;
                                };
                                st.running = true;
                                let loops = st.loops;
                                st.log(format!("Start {} na {} instancji (pętla {}x)", f.display(), ports.len(), loops));
                                (ports, f, loops)
                            };
                            std::thread::spawn(move || {
                                let handles: Vec<_> = ports
                                    .into_iter()
                                    .map(|port| {
                                        let f = file.clone();
                                        let s = Arc::clone(&st_arc);
                                        std::thread::spawn(move || {
                                            let res = run_macro_on_port(port, &f, loops, |line| {
                                                s.lock().unwrap().log(line);
                                            });
                                            if let Err(e) = res {
                                                s.lock().unwrap().log(format!("[:{port}] ERROR: {e}"));
                                            }
                                        })
                                    })
                                    .collect();
                                for h in handles { let _ = h.join(); }
                                st_arc.lock().unwrap().running = false;
                            });
                        }
                    }
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            0x0002 => { KillTimer(hwnd, 1); PostQuitMessage(0); 0 }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn run() {
        let state = Arc::new(Mutex::new(AppState {
            targets: vec![],
            macros: vec![],
            selected_macro: 0,
            loops: 1,
            running: false,
            logs: vec!["Skanowanie instancji MCP...".into()],
        }));
        trigger_refresh(Arc::clone(&state));
        unsafe {
            let inst = GetModuleHandleW(null());
            let cls = wide("TinydroidMacroRunner");
            let icon = LoadIconW(inst, 1);
            let wc = WndClassW {
                size: std::mem::size_of::<WndClassW>() as u32,
                style: 0,
                proc_fn: wnd_proc,
                cx: 0, wx: 0, inst, icon,
                cursor: LoadCursorW(0, 32512),
                back: 0, menu: null(),
                class_name: cls.as_ptr(),
                small_icon: icon,
            };
            RegisterClassExW(&wc);
            let title = wide("Tinydroid Macro Runner");
            let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), 0x00cf_0000, 140, 100, 1040, 680, 0, 0, inst, 0);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let sf = |px: i32| -(px * dpi / 96);
            let font_title = CreateFontW(sf(22), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            let font_bold = CreateFontW(sf(16), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            let font = CreateFontW(sf(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            let font_small = CreateFontW(sf(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
            UI = Some(Ui { state, hits: vec![], dpi, font_title, font_bold, font, font_small });
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, 20, &dark, 4);
            ShowWindow(hwnd, 10);
            SetTimer(hwnd, 1, 300, 0);
            let mut msg = Msg::default();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn main() {
    let mut url: Option<String> = None;
    let mut file: Option<PathBuf> = None;
    let mut loops: u32 = 1;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--url" => url = args.next(),
            "--file" => file = args.next().map(PathBuf::from),
            "--loop" => loops = args.next().and_then(|v| v.parse().ok()).unwrap_or(1).max(1),
            _ => {}
        }
    }

    if let Some(f) = file {
        let port = url.as_deref().map(parse_port).unwrap_or(18100);
        if let Err(e) = run_macro_on_port(port, &f, loops, |l| println!("{l}")) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(windows)]
    gui::run();
}
