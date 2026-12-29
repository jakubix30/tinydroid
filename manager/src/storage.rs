//! Instance storage utilities: partial/full cloning (NTFS hardlinks), snapshots, and log tailing.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneMode {
    /// Hardlinks APKs, native libs, and compiled caches (~0 MB extra disk), leaving user accounts fresh.
    Partial,
    /// Full copy including user data, WebView cookies, device seed, and shared storage.
    Full,
}

#[derive(Clone, Debug)]
pub struct SnapshotInfo {
    pub name: String,
    pub size_bytes: u64,
    pub created_unix: u64,
}

const SHARED_DIRS: &[&str] = &["data/app", "data/app-lib", "data/cache"];
const USER_DIRS: &[&str] = &[
    "data/user/0",
    "data/user_de/0",
    "data/data",
    "data/system/web",
    "storage/emulated/0",
];
const USER_FILES: &[&str] = &["data/system/prefs", "data/system/seed"];

fn link_or_copy(src: &Path, dst: &Path, hardlink: bool) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if dst.exists() {
        let _ = fs::remove_file(dst);
    }
    if hardlink && fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst)?;
    Ok(())
}

fn copy_dir(src: &Path, dst: &Path, hardlink: bool) -> std::io::Result<()> {
    if !src.exists() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_dir(&sp, &dp, hardlink)?;
        } else if ft.is_file() {
            link_or_copy(&sp, &dp, hardlink)?;
        }
    }
    Ok(())
}

fn dir_size(p: &Path) -> u64 {
    if !p.exists() {
        return 0;
    }
    let mut total = 0u64;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if let Ok(m) = e.metadata() {
                if m.is_dir() {
                    total += dir_size(&path);
                } else {
                    total += m.len();
                }
            }
        }
    }
    total
}

pub fn clone_instance(src: &Path, dst: &Path, mode: CloneMode) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    // Shared APK/lib/cache dirs are always hardlinked for near-zero disk usage & instant cloning.
    for rel in SHARED_DIRS {
        copy_dir(&src.join(rel), &dst.join(rel), true)
            .map_err(|e| format!("clone {rel}: {e}"))?;
    }
    // Always carry over display/FPS preferences if present.
    let prefs_src = src.join("data/system/prefs");
    if prefs_src.exists() {
        link_or_copy(&prefs_src, &dst.join("data/system/prefs"), false)
            .map_err(|e| format!("copy prefs: {e}"))?;
    }
    if mode == CloneMode::Full {
        for rel in USER_DIRS {
            copy_dir(&src.join(rel), &dst.join(rel), false)
                .map_err(|e| format!("clone {rel}: {e}"))?;
        }
        let seed_src = src.join("data/system/seed");
        if seed_src.exists() {
            link_or_copy(&seed_src, &dst.join("data/system/seed"), false)
                .map_err(|e| format!("copy seed: {e}"))?;
        }
    }
    Ok(())
}

pub fn sanitize_name(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() || s == "." || s == ".." {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("snap-{now}")
    } else {
        s
    }
}

fn snapshots_dir(data_root: &Path, id: &str) -> PathBuf {
    data_root.join("snapshots").join(sanitize_name(id))
}

pub fn create_snapshot(data_root: &Path, id: &str, data_dir: &Path, name: &str) -> Result<String, String> {
    let clean = sanitize_name(name);
    let snap = snapshots_dir(data_root, id).join(&clean);
    if snap.exists() {
        let _ = fs::remove_dir_all(&snap);
    }
    fs::create_dir_all(&snap).map_err(|e| format!("mkdir {}: {e}", snap.display()))?;
    for rel in USER_DIRS {
        copy_dir(&data_dir.join(rel), &snap.join(rel), false)
            .map_err(|e| format!("snapshot {rel}: {e}"))?;
    }
    for rel in USER_FILES {
        let src = data_dir.join(rel);
        if src.exists() {
            link_or_copy(&src, &snap.join(rel), false)
                .map_err(|e| format!("snapshot {rel}: {e}"))?;
        }
    }
    Ok(clean)
}

pub fn restore_snapshot(data_root: &Path, id: &str, data_dir: &Path, name: &str) -> Result<(), String> {
    let clean = sanitize_name(name);
    let snap = snapshots_dir(data_root, id).join(&clean);
    if !snap.exists() {
        return Err(format!("snapshot '{clean}' not found"));
    }
    for rel in USER_DIRS {
        let target = data_dir.join(rel);
        if target.exists() {
            let _ = fs::remove_dir_all(&target);
        }
        copy_dir(&snap.join(rel), &target, false)
            .map_err(|e| format!("restore {rel}: {e}"))?;
    }
    for rel in USER_FILES {
        let src = snap.join(rel);
        let target = data_dir.join(rel);
        if src.exists() {
            link_or_copy(&src, &target, false)
                .map_err(|e| format!("restore {rel}: {e}"))?;
        } else if target.exists() {
            let _ = fs::remove_file(&target);
        }
    }
    Ok(())
}

pub fn list_snapshots(data_root: &Path, id: &str) -> Vec<SnapshotInfo> {
    let dir = snapshots_dir(data_root, id);
    let mut out = vec![];
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let created_unix = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let size_bytes = dir_size(&p);
            out.push(SnapshotInfo {
                name,
                size_bytes,
                created_unix,
            });
        }
    }
    out.sort_by(|a, b| b.created_unix.cmp(&a.created_unix));
    out
}

pub fn delete_snapshot(data_root: &Path, id: &str, name: &str) -> Result<(), String> {
    let clean = sanitize_name(name);
    let snap = snapshots_dir(data_root, id).join(&clean);
    if !snap.exists() {
        return Err(format!("snapshot '{clean}' not found"));
    }
    fs::remove_dir_all(&snap).map_err(|e| format!("delete {clean}: {e}"))
}

pub fn read_log_tail(data_dir: &Path, max_lines: usize) -> String {
    let log_path = data_dir.join("tinydroid.log");
    let Ok(text) = fs::read_to_string(log_path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}
