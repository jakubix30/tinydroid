//! Persistent instance configuration stored in `<data_root>/instances.json` (zero external deps).
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub id: String,
    pub label: String,
    pub mcp_port: u16,
    pub adb_port: u16,
    pub data_dir: String,
    pub proxy: String,
    pub extra_args: String,
    pub auto_restart: bool,
    pub notes: String,
}

fn escape(s: &str) -> String {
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

fn str_field(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let pos = obj.find(&needle)? + needle.len();
    let rest = obj[pos..].trim_start();
    let rest = rest.strip_prefix('"')?;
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

fn num_field(obj: &str, key: &str) -> Option<u16> {
    let needle = format!("\"{key}\":");
    let pos = obj.find(&needle)? + needle.len();
    let digits: String = obj[pos..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn bool_field(obj: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\":");
    let pos = obj.find(&needle)? + needle.len();
    let rest = obj[pos..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

pub fn load(data_root: &Path) -> BTreeMap<String, Profile> {
    let mut map = BTreeMap::new();
    let path = data_root.join("instances.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return map;
    };
    let mut i = 0;
    let bytes = raw.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let start = i;
            let mut depth = 0i32;
            let mut in_str = false;
            let mut esc = false;
            while i < bytes.len() {
                let b = bytes[i];
                if in_str {
                    if esc {
                        esc = false;
                    } else if b == b'\\' {
                        esc = true;
                    } else if b == b'"' {
                        in_str = false;
                    }
                } else if b == b'"' {
                    in_str = true;
                } else if b == b'{' {
                    depth += 1;
                } else if b == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        let obj = &raw[start..=i];
                        if let Some(id) = str_field(obj, "id") {
                            map.insert(
                                id.clone(),
                                Profile {
                                    id,
                                    label: str_field(obj, "label").unwrap_or_default(),
                                    mcp_port: num_field(obj, "mcpPort").unwrap_or(0),
                                    adb_port: num_field(obj, "adbPort").unwrap_or(0),
                                    data_dir: str_field(obj, "dataDir").unwrap_or_default(),
                                    proxy: str_field(obj, "proxy").unwrap_or_default(),
                                    extra_args: str_field(obj, "extraArgs").unwrap_or_default(),
                                    auto_restart: bool_field(obj, "autoRestart").unwrap_or(false),
                                    notes: str_field(obj, "notes").unwrap_or_default(),
                                },
                            );
                        }
                        break;
                    }
                }
                i += 1;
            }
        }
        i += 1;
    }
    map
}

pub fn save(data_root: &Path, map: &BTreeMap<String, Profile>) {
    let _ = fs::create_dir_all(data_root);
    let mut items = vec![];
    for p in map.values() {
        items.push(format!(
            "  {{\"id\":\"{}\",\"label\":\"{}\",\"mcpPort\":{},\"adbPort\":{},\"dataDir\":\"{}\",\"proxy\":\"{}\",\"extraArgs\":\"{}\",\"autoRestart\":{},\"notes\":\"{}\"}}",
            escape(&p.id),
            escape(&p.label),
            p.mcp_port,
            p.adb_port,
            escape(&p.data_dir),
            escape(&p.proxy),
            escape(&p.extra_args),
            p.auto_restart,
            escape(&p.notes),
        ));
    }
    let body = format!("[\n{}\n]\n", items.join(",\n"));
    let _ = fs::write(data_root.join("instances.json"), body);
}
