//! Native MCP (Model Context Protocol) HTTP/JSON-RPC 2.0 server inside Tinydroid.
//! Listens on localhost only (`--mcp [PORT]`, default 8088) and exposes direct
//! control & inspection tools over `Machine` (works on both debuggable and release apps).
use crate::os::sock::{self, Sock};
use crate::serve::{back, raw};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use tinydroid_core::machine::Machine;

pub const DEFAULT_PORT: u16 = 8088;

pub struct Mcp {
    l: TcpListener,
    c: Vec<Conn>,
    pub port: u16,
    pub data: String,
    pub open: Option<String>,
}

static SYNC_PORTS: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());

pub fn sync_input(tool: &str, args_json: &str) {
    let ports: Vec<u16> = SYNC_PORTS.lock().map(|v| v.clone()).unwrap_or_default();
    if ports.is_empty() {
        return;
    }
    let body = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{args_json},\"_synced\":true}}}}"
    );
    std::thread::spawn(move || {
        for p in ports {
            if let Ok(mut s) = TcpStream::connect_timeout(
                &std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, p)),
                std::time::Duration::from_millis(80),
            ) {
                use std::io::Write as _;
                let _ = s.set_write_timeout(Some(std::time::Duration::from_millis(120)));
                let req = format!(
                    "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(req.as_bytes());
            }
        }
    });
}

struct Conn {
    s: TcpStream,
    inp: Vec<u8>,
    out: Vec<u8>,
    done: bool,
}

fn quick(s: &TcpStream) {
    let _ = s.set_nonblocking(true);
    let _ = s.set_nodelay(true);
    sock::alone(raw(s));
}

impl Mcp {
    pub fn new(port: u16, data: String) -> Result<Mcp, String> {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .map_err(|e| format!("mcp: port {port}: {e}"))?;
        let _ = l.set_nonblocking(true);
        sock::alone(raw(&l));
        Ok(Mcp { l, c: vec![], port, data, open: None })
    }

    pub fn new_auto(data: String) -> Option<(Mcp, u16)> {
        for p in 18100u16..=18130 {
            if let Ok(s) = Self::new(p, data.clone()) {
                return Some((s, p));
            }
        }
        None
    }

    pub fn keep(&self) -> String {
        let h = raw(&self.l);
        crate::os::inherit(h);
        format!("{}:{}", h, self.port)
    }

    pub fn resume(k: &str, data: String) -> Option<Mcp> {
        let (h_str, p_str) = k.trim().split_once(':').unwrap_or((k.trim(), "0"));
        let port = p_str.parse().unwrap_or(0);
        let l: TcpListener = unsafe { back(h_str)? };
        let _ = l.set_nonblocking(true);
        sock::alone(raw(&l));
        Some(Mcp { l, c: vec![], port, data, open: None })
    }

    pub fn busy(&self) -> bool {
        !self.c.is_empty()
    }

    pub fn socks(&self) -> Vec<(Sock, bool)> {
        std::iter::once((raw(&self.l), false))
            .chain(self.c.iter().map(|c| (raw(&c.s), !c.out.is_empty())))
            .collect()
    }

    pub fn pump(&mut self, m: &mut Machine) -> u64 {
        while sock::knock(raw(&self.l)) {
            match self.l.accept() {
                Ok((s, _)) => {
                    if self.c.len() < 8 {
                        quick(&s);
                        self.c.push(Conn { s, inp: vec![], out: vec![], done: false });
                    }
                }
                Err(_) => break,
            }
        }
        if self.c.is_empty() {
            return u64::MAX;
        }
        let mut buf = [0u8; 64 << 10];
        let mut moved = false;
        let mut open = self.open.take();
        for c in &mut self.c {
            let h = raw(&c.s);
            loop {
                match sock::recv(h, &mut buf, false) {
                    Ok((0, _)) => {
                        c.done = true;
                        break;
                    }
                    Ok((n, _)) => {
                        moved = true;
                        c.inp.extend_from_slice(&buf[..n]);
                        if c.inp.len() > 2 << 20 {
                            c.done = true;
                            break;
                        }
                    }
                    Err(11) | Err(4) => break,
                    Err(_) => {
                        c.done = true;
                        break;
                    }
                }
            }
            if let Some(resp) = try_handle_http(&mut c.inp, m, &self.data, &mut open) {
                c.out.extend_from_slice(&resp);
                moved = true;
            }
            while !c.out.is_empty() {
                match sock::send(h, &c.out) {
                    Ok(0) => {
                        c.done = true;
                        break;
                    }
                    Ok(n) => {
                        moved = true;
                        c.out.drain(..n);
                    }
                    Err(11) | Err(4) => break,
                    Err(_) => {
                        c.done = true;
                        break;
                    }
                }
            }
            if c.out.is_empty() && c.done {
                continue;
            }
            // close after sending single HTTP response
            if c.out.is_empty() && c.inp.is_empty() && moved {
                c.done = true;
            }
        }
        if open.is_some() {
            self.open = open;
        }
        self.c.retain(|c| !c.done || !c.out.is_empty());
        if moved || !self.c.is_empty() { 0 } else { u64::MAX }
    }
}

fn http_response(status: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn try_handle_http(inp: &mut Vec<u8>, m: &mut Machine, data_dir: &str, open: &mut Option<String>) -> Option<Vec<u8>> {
    let hdr_end = inp.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&inp[..hdr_end]).into_owned();
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_len = 0usize;
    let mut host = String::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("Content-Length") {
                content_len = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("Host") {
                host = v.trim().to_string();
            }
        }
    }
    let body_start = hdr_end + 4;
    if inp.len() < body_start + content_len {
        return None;
    }
    let body = String::from_utf8_lossy(&inp[body_start..body_start + content_len]).into_owned();
    inp.drain(..body_start + content_len);

    // Restrict to localhost Host header
    let host_only = host.rsplit_once(':').map_or(host.as_str(), |x| x.0);
    if !host_only.is_empty() && !matches!(host_only, "localhost" | "127.0.0.1" | "[::1]") {
        return Some(http_response("403 Forbidden", "text/plain", "localhost only").into_bytes());
    }

    if method == "OPTIONS" {
        return Some(
            "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n".to_string().into_bytes(),
        );
    }

    if method == "GET" && path == "/thumb" {
        // Fast uncompressed BGRA thumbnail (4x downscaled) for native Win32 StretchDIBits.
        // Format: width (u32 LE), height (u32 LE), BGRA pixels (row-major, top-down).
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
        let mut px = m.grab();
        while px.is_none() && std::time::Instant::now() < deadline {
            let d = m.step(8_000_000);
            if d > 0 { std::thread::sleep(std::time::Duration::from_millis(8)); }
            px = m.grab();
        }
        let Some(px) = px else {
            return Some(http_response("503 Service Unavailable", "text/plain", "no frame").into_bytes());
        };
        let (sw, sh) = (m.size().0 as usize, m.size().1 as usize);
        if sw == 0 || sh == 0 || px.len() < sw * sh {
            return Some(http_response("503 Service Unavailable", "text/plain", "empty frame").into_bytes());
        }
        let step = 4usize.min(sw).min(sh).max(1);
        let tw = (sw / step).max(1);
        let th = (sh / step).max(1);
        let body_len = 8 + tw * th * 4;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {body_len}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        let mut out = Vec::with_capacity(head.len() + body_len);
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(&(tw as u32).to_le_bytes());
        out.extend_from_slice(&(th as u32).to_le_bytes());
        for y in 0..th {
            let sy = y * step;
            for x in 0..tw {
                let c = px[sy * sw + x * step];
                out.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8, 0xff]);
            }
        }
        return Some(out);
    }

    if method == "GET" && (path == "/health" || path == "/") {
        let (w, h) = m.size();
        #[cfg(windows)]
        let hidden = crate::os::window::is_hidden();
        #[cfg(not(windows))]
        let hidden = false;
        let info = format!(
            "{{\"ok\":true,\"server\":\"tinydroid-native-mcp\",\"version\":\"{}\",\"width\":{w},\"height\":{h},\"hidden\":{hidden},\"package\":\"{}\"}}",
            env!("CARGO_PKG_VERSION"),
            json_escape(&m.vm.ext.fw.pkg)
        );
        return Some(http_response("200 OK", "application/json", &info).into_bytes());
    }

    if method == "POST" && (path == "/mcp" || path == "/") {
        return match handle_jsonrpc(&body, m, data_dir, open) {
            Some(resp) => Some(http_response("200 OK", "application/json", &resp).into_bytes()),
            None => Some(http_response("202 Accepted", "application/json", "").into_bytes()),
        };
    }

    Some(http_response("404 Not Found", "application/json", "{\"error\":\"not found\"}").into_bytes())
}

fn handle_jsonrpc(raw: &str, m: &mut Machine, data_dir: &str, open: &mut Option<String>) -> Option<String> {
    let val = Json::parse(raw).unwrap_or(Json::Null);
    let id = val.get("id").cloned();
    let method = val.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = val.get("params");

    // Notifications (no id) get no JSON-RPC body
    let is_notif = id.is_none() || matches!(id, Some(Json::Null));
    let id_json = id.as_ref().map(|v| v.to_json()).unwrap_or_else(|| "null".into());

    let result = match method {
        "initialize" => {
            let ver = env!("CARGO_PKG_VERSION");
            format!(
                "{{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"tinydroid-native-mcp\",\"version\":\"{ver}\"}}}}"
            )
        }
        "notifications/initialized" => return None,
        "ping" => "{}".into(),
        "tools/list" => tools_list_json(),
        "tools/call" => {
            let name = params.and_then(|p| p.get("name")).and_then(|v| v.as_str()).unwrap_or("");
            let args = params.and_then(|p| p.get("arguments"));
            let synced = params.and_then(|p| p.get("_synced")).and_then(|v| v.as_bool()).unwrap_or(false);
            match call_tool(name, args, m, data_dir, open, synced) {
                Ok(content_json) => format!("{{\"content\":[{content_json}],\"isError\":false}}"),
                Err(e) => format!(
                    "{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"isError\":true}}",
                    json_escape(&e)
                ),
            }
        }
        _ => {
            if is_notif {
                return None;
            }
            return Some(format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"error\":{{\"code\":-32601,\"message\":\"Method not found: {}\"}}}}",
                json_escape(method)
            ));
        }
    };

    if is_notif {
        return None;
    }
    Some(format!("{{\"jsonrpc\":\"2.0\",\"id\":{id_json},\"result\":{result}}}"))
}

fn text_content(s: &str) -> String {
    format!("{{\"type\":\"text\",\"text\":\"{}\"}}", json_escape(s))
}

fn call_tool(name: &str, args: Option<&Json>, m: &mut Machine, data_dir: &str, open: &mut Option<String>, synced: bool) -> Result<String, String> {
    let f = |k: &str| args.and_then(|a| a.get(k)).and_then(|v| v.as_f64());
    let i = |k: &str| f(k).map(|v| v as i32);
    let s = |k: &str| args.and_then(|a| a.get(k)).and_then(|v| v.as_str());
    let b = |k: &str| args.and_then(|a| a.get(k)).and_then(|v| v.as_bool()).unwrap_or(false);

    match name {
        "get_screen_info" => {
            let (w, h) = m.size();
            let fps = m.vm.ext.fw.pulse.rate;
            let mem = crate::os::usage();
            let java_kb = m.vm.heap.used_bytes() >> 10;
            let pkg = &m.vm.ext.fw.pkg;
            #[cfg(windows)]
            let hidden = crate::os::window::is_hidden();
            #[cfg(not(windows))]
            let hidden = false;
            let info = format!(
                "{{\"width\":{w},\"height\":{h},\"fps\":{fps},\"hidden\":{hidden},\"rss_kb\":{},\"private_dirty_kb\":{},\"java_heap_kb\":{java_kb},\"package\":\"{}\"}}",
                mem.0,
                mem.2,
                json_escape(pkg)
            );
            Ok(text_content(&info))
        }
        "screenshot" => {
            // `m.grab()` is two-phase: first call sets Grab::Wanted and schedules a frame;
            // pump the machine briefly until Grab::Done returns the pixel buffer.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
            let mut px = m.grab();
            while px.is_none() && std::time::Instant::now() < deadline {
                let d = m.step(8_000_000);
                if d > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
                px = m.grab();
            }
            let px = px.ok_or_else(|| "nothing drawn yet".to_string())?;
            let (sw, sh) = (m.size().0 as usize, m.size().1 as usize);
            if sw == 0 || sh == 0 || px.len() < sw * sh {
                return Err("screen buffer empty".into());
            }
            let png = tinydroid_core::gfx::image::encode_png(sw, sh, false, &|x, y| px[y * sw + x]);
            let data = b64(&png);
            Ok(format!(
                "{{\"type\":\"image\",\"data\":\"{data}\",\"mimeType\":\"image/png\"}}"
            ))
        }
        "tap" => {
            let x = f("x").ok_or("missing x")? as f32;
            let y = f("y").ok_or("missing y")? as f32;
            m.touch(0, x, y);
            m.touch(1, x, y);
            if !synced { sync_input("tap", &format!("{{\"x\":{x},\"y\":{y}}}")); }
            Ok(text_content(&format!("tapped ({x}, {y})")))
        }
        "touch" => {
            let action = i("action").ok_or("missing action (0=down,1=up,2=move)")?;
            let x = f("x").ok_or("missing x")? as f32;
            let y = f("y").ok_or("missing y")? as f32;
            m.touch(action, x, y);
            if !synced { sync_input("touch", &format!("{{\"action\":{action},\"x\":{x},\"y\":{y}}}")); }
            Ok(text_content(&format!("touch action={action} at ({x}, {y})")))
        }
        "get_pixel" => {
            let x = i("x").ok_or("missing x")?.max(0) as usize;
            let y = i("y").ok_or("missing y")?.max(0) as usize;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
            let mut px = m.grab();
            while px.is_none() && std::time::Instant::now() < deadline {
                let d = m.step(8_000_000);
                if d > 0 { std::thread::sleep(std::time::Duration::from_millis(6)); }
                px = m.grab();
            }
            let px = px.ok_or_else(|| "nothing drawn yet".to_string())?;
            let (sw, sh) = (m.size().0 as usize, m.size().1 as usize);
            if x >= sw || y >= sh || px.len() < sw * sh {
                return Err(format!("pixel ({x},{y}) out of bounds ({sw}x{sh})"));
            }
            let c = px[y * sw + x];
            let (r, g, b) = (c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff);
            Ok(text_content(&format!("#{:02X}{:02X}{:02X}", r, g, b)))
        }
        "set_sync_targets" => {
            let mut list = vec![];
            if let Some(Json::Arr(arr)) = args.and_then(|a| a.get("ports")) {
                for v in arr {
                    if let Some(n) = v.as_f64() {
                        let p = n as u16;
                        if p > 0 { list.push(p); }
                    }
                }
            }
            let count = list.len();
            if let Ok(mut g) = SYNC_PORTS.lock() { *g = list; }
            Ok(text_content(&format!("sync targets updated ({count})")))
        }
        "swipe" => {
            let x1 = f("x1").ok_or("missing x1")? as f32;
            let y1 = f("y1").ok_or("missing y1")? as f32;
            let x2 = f("x2").ok_or("missing x2")? as f32;
            let y2 = f("y2").ok_or("missing y2")? as f32;
            let steps = i("steps").unwrap_or(10).clamp(1, 100);
            m.touch(0, x1, y1);
            for k in 1..steps {
                let t = k as f32 / steps as f32;
                m.touch(2, x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
            }
            m.touch(1, x2, y2);
            Ok(text_content(&format!("swiped ({x1},{y1}) -> ({x2},{y2}) in {steps} steps")))
        }
        "key" => {
            let action = i("action").ok_or("missing action (0=down,1=up)")?;
            let code = i("code").ok_or("missing code")?;
            let meta = i("meta").unwrap_or(0);
            m.key(action, code, meta);
            Ok(text_content(&format!("key action={action} code={code}")))
        }
        "press_key" => {
            let code = i("code").ok_or("missing code")?;
            let meta = i("meta").unwrap_or(0);
            m.key(0, code, meta);
            m.key(1, code, meta);
            Ok(text_content(&format!("pressed key code={code}")))
        }
        "home" => {
            m.key(0, 3, 0);
            m.key(1, 3, 0);
            Ok(text_content("pressed HOME"))
        }
        "back" => {
            m.key(0, 4, 0);
            m.key(1, 4, 0);
            Ok(text_content("pressed BACK"))
        }
        "text" => {
            let t = s("text").ok_or("missing text")?;
            m.text(t);
            Ok(text_content(&format!("typed {} chars", t.chars().count())))
        }
        "scroll" => {
            let x = f("x").unwrap_or(0.0) as f32;
            let y = f("y").unwrap_or(0.0) as f32;
            let dx = f("dx").unwrap_or(0.0) as f32;
            let dy = f("dy").unwrap_or(0.0) as f32;
            let ctrl = b("ctrl");
            m.wheel(x, y, dx, dy, ctrl);
            Ok(text_content(&format!("scrolled dx={dx} dy={dy} at ({x},{y})")))
        }
        "rotate" => {
            let to = s("orientation").unwrap_or("");
            m.turn(to);
            Ok(text_content(&format!("rotated ({to})")))
        }
        "set_fps" => {
            let fps = i("fps").ok_or("missing fps")?.max(0) as u32;
            m.fps(fps);
            Ok(text_content(&format!("fps set to {fps}")))
        }
        "set_game_mode" => {
            let mode = s("mode").ok_or("missing mode (on|off|auto)")?;
            m.game(mode);
            Ok(text_content(&format!("game mode set to {mode}")))
        }
        "open_apk" => {
            let path = s("path").ok_or("missing path")?;
            if path.starts_with("/data/") {
                *open = Some(path.to_string());
                return Ok(text_content(&format!("opening {path}")));
            }
            let src = std::path::Path::new(path);
            if !src.exists() {
                return Err(format!("file not found: {path}"));
            }
            let fname = src
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or_else(|| "invalid APK filename".to_string())?;
            let dst_dir = format!("{data_dir}/data/app");
            std::fs::create_dir_all(&dst_dir).map_err(|e| format!("mkdir {dst_dir}: {e}"))?;
            let dst = format!("{dst_dir}/{fname}");
            if src != std::path::Path::new(&dst) {
                std::fs::copy(src, &dst).map_err(|e| format!("copy APK failed: {e}"))?;
            }
            let guest_path = format!("/data/app/{fname}");
            *open = Some(guest_path.clone());
            Ok(text_content(&format!("installed and opening {guest_path}")))
        }
        "show_window" => {
            #[cfg(windows)]
            { crate::os::window::show_window(); Ok(text_content("window shown")) }
            #[cfg(not(windows))]
            { Err("show_window is only supported on Windows".into()) }
        }
        "hide_window" => {
            #[cfg(windows)]
            { crate::os::window::hide_window(); Ok(text_content("window hidden")) }
            #[cfg(not(windows))]
            { Err("hide_window is only supported on Windows".into()) }
        }
        "toggle_window" => {
            #[cfg(windows)]
            {
                if crate::os::window::is_hidden() {
                    crate::os::window::show_window();
                    Ok(text_content("window shown"))
                } else {
                    crate::os::window::hide_window();
                    Ok(text_content("window hidden"))
                }
            }
            #[cfg(not(windows))]
            { Err("toggle_window is only supported on Windows".into()) }
        }
        "quit" => {
            #[cfg(windows)]
            { crate::os::window::request_quit(); Ok(text_content("quitting")) }
            #[cfg(not(windows))]
            { m.vm.exit_code = Some(0); Ok(text_content("quitting")) }
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

fn tools_list_json() -> String {
    r#"{"tools":[
{"name":"get_screen_info","description":"Get screen size, FPS, memory usage (RSS/Java heap), and active Android package name.","inputSchema":{"type":"object","properties":{}}},
{"name":"screenshot","description":"Capture the current Tinydroid screen directly from the framebuffer as PNG (works on all apps, faster than adb screencap).","inputSchema":{"type":"object","properties":{}}},
{"name":"tap","description":"Tap at screen coordinates (works on both debuggable and release apps).","inputSchema":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"]}},
{"name":"touch","description":"Send a raw touch event (action: 0=down, 1=up, 2=move).","inputSchema":{"type":"object","properties":{"action":{"type":"integer"},"x":{"type":"number"},"y":{"type":"number"}},"required":["action","x","y"]}},
{"name":"swipe","description":"Swipe between two screen coordinates.","inputSchema":{"type":"object","properties":{"x1":{"type":"number"},"y1":{"type":"number"},"x2":{"type":"number"},"y2":{"type":"number"},"steps":{"type":"integer"}},"required":["x1","y1","x2","y2"]}},
{"name":"key","description":"Send a raw Android key event (action: 0=down, 1=up).","inputSchema":{"type":"object","properties":{"action":{"type":"integer"},"code":{"type":"integer"},"meta":{"type":"integer"}},"required":["action","code"]}},
{"name":"press_key","description":"Press and release an Android key code (e.g. 3=HOME, 4=BACK, 66=ENTER).","inputSchema":{"type":"object","properties":{"code":{"type":"integer"},"meta":{"type":"integer"}},"required":["code"]}},
{"name":"home","description":"Press the Android HOME button.","inputSchema":{"type":"object","properties":{}}},
{"name":"back","description":"Press the Android BACK button.","inputSchema":{"type":"object","properties":{}}},
{"name":"text","description":"Type UTF-8 text into the currently focused field.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}},
{"name":"scroll","description":"Send a scroll/wheel event at coordinates.","inputSchema":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"},"dx":{"type":"number"},"dy":{"type":"number"},"ctrl":{"type":"boolean"}}}},
{"name":"rotate","description":"Rotate the device screen (optional orientation string).","inputSchema":{"type":"object","properties":{"orientation":{"type":"string"}}}},
{"name":"set_fps","description":"Set target frame rate (0=dynamic, 30, 60, 90, 120).","inputSchema":{"type":"object","properties":{"fps":{"type":"integer"}},"required":["fps"]}},
{"name":"set_game_mode","description":"Set game mode (on|off|auto).","inputSchema":{"type":"object","properties":{"mode":{"type":"string"}},"required":["mode"]}},
{"name":"open_apk","description":"Install/open an APK file (copies host files into <data>/data/app/ automatically).","inputSchema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}},
{"name":"show_window","description":"Show and bring the Tinydroid window to the foreground (Windows).","inputSchema":{"type":"object","properties":{}}},
{"name":"hide_window","description":"Hide the Tinydroid window to the system tray (Windows).","inputSchema":{"type":"object","properties":{}}},
{"name":"toggle_window","description":"Toggle visibility of the Tinydroid window (Windows).","inputSchema":{"type":"object","properties":{}}},
{"name":"quit","description":"Cleanly close this Tinydroid instance.","inputSchema":{"type":"object","properties":{}}},
{"name":"get_pixel","description":"Return hex color (#RRGGBB) at screen coordinate (x, y).","inputSchema":{"type":"object","properties":{"x":{"type":"integer"},"y":{"type":"integer"}},"required":["x","y"]}},
{"name":"set_sync_targets","description":"Configure follower MCP ports to mirror input events to (Synchronizer).","inputSchema":{"type":"object","properties":{"ports":{"type":"array","items":{"type":"integer"}}},"required":["ports"]}}
]}"#.replace('\n', "")
}

fn b64(d: &[u8]) -> String {
    let a = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((d.len() + 2) / 3 * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { a[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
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
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

// ---- Minimal JSON parser (no external dependencies) ----
#[derive(Clone)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    fn parse(s: &str) -> Option<Json> {
        let mut p = Parser { b: s.as_bytes(), i: 0 };
        p.ws();
        p.val()
    }
    fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.get(k),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn to_json(&self) -> String {
        match self {
            Json::Null => "null".into(),
            Json::Bool(b) => if *b { "true" } else { "false" }.into(),
            Json::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 9e15 {
                    format!("{}", *n as i64)
                } else {
                    format!("{n}")
                }
            }
            Json::Str(s) => format!("\"{}\"", json_escape(s)),
            Json::Arr(a) => format!("[{}]", a.iter().map(|v| v.to_json()).collect::<Vec<_>>().join(",")),
            Json::Obj(m) => format!(
                "{{{}}}",
                m.iter().map(|(k, v)| format!("\"{}\":{}", json_escape(k), v.to_json())).collect::<Vec<_>>().join(",")
            ),
        }
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn val(&mut self) -> Option<Json> {
        self.ws();
        match self.peek()? {
            b'"' => self.str().map(Json::Str),
            b'{' => self.obj(),
            b'[' => self.arr(),
            b't' => self.lit(b"true", Json::Bool(true)),
            b'f' => self.lit(b"false", Json::Bool(false)),
            b'n' => self.lit(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.num(),
            _ => None,
        }
    }
    fn lit(&mut self, w: &[u8], v: Json) -> Option<Json> {
        if self.b[self.i..].starts_with(w) {
            self.i += w.len();
            Some(v)
        } else {
            None
        }
    }
    fn str(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.i += 1;
        let mut s = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'"' => return Some(s),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'"' => s.push('"'),
                        b'\\' => s.push('\\'),
                        b'/' => s.push('/'),
                        b'b' => s.push('\x08'),
                        b'f' => s.push('\x0c'),
                        b'n' => s.push('\n'),
                        b'r' => s.push('\r'),
                        b't' => s.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                            self.i += 4;
                            let u = u32::from_str_radix(hex, 16).ok()?;
                            if let Some(ch) = char::from_u32(u) {
                                s.push(ch);
                            }
                        }
                        _ => return None,
                    }
                }
                _ => {
                    let start = self.i - 1;
                    let mut end = self.i;
                    while end < self.b.len() && self.b[end] != b'"' && self.b[end] != b'\\' {
                        end += 1;
                    }
                    s.push_str(&String::from_utf8_lossy(&self.b[start..end]));
                    self.i = end;
                }
            }
        }
        None
    }
    fn num(&mut self) -> Option<Json> {
        let start = self.i;
        while self.i < self.b.len()
            && matches!(self.b[self.i], b'-' | b'+' | b'0'..=b'9' | b'.' | b'e' | b'E')
        {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f64>().ok().map(Json::Num)
    }
    fn arr(&mut self) -> Option<Json> {
        self.i += 1;
        let mut v = vec![];
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Some(Json::Arr(v));
        }
        loop {
            v.push(self.val()?);
            self.ws();
            match self.peek()? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Json::Arr(v));
                }
                _ => return None,
            }
        }
    }
    fn obj(&mut self) -> Option<Json> {
        self.i += 1;
        let mut m = BTreeMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Some(Json::Obj(m));
        }
        loop {
            self.ws();
            let k = self.str()?;
            self.ws();
            if self.peek()? != b':' {
                return None;
            }
            self.i += 1;
            let v = self.val()?;
            m.insert(k, v);
            self.ws();
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(Json::Obj(m));
                }
                _ => return None,
            }
        }
    }
}
