// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

// Inspect executable names locally. Never infer a provider session ID or
// permission state from a title or forward process command lines.
#[cfg(windows)]
fn processes() -> Vec<(u32, u32, String)> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE, System::Diagnostics::ToolHelp::*};
    let mut result = vec![];
    // SAFETY: snapshot is owned for the entire traversal. PROCESSENTRY32W is
    // initialized with the API-required size and the fixed name is bounded.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return result;
        }
        let _guard = OwnedHandle::from_raw_handle(snapshot);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as _;
        let mut ok = Process32FirstW(snapshot, &mut entry);
        while ok != 0 {
            let name = &entry.szExeFile;
            let len = name.iter().position(|x| *x == 0).unwrap_or(name.len());
            result.push((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                String::from_utf16_lossy(&name[..len]).to_ascii_lowercase(),
            ));
            ok = Process32NextW(snapshot, &mut entry);
        }
    }
    result
}
#[cfg(target_os = "linux")]
fn processes() -> Vec<(u32, u32, String)> {
    let mut result = vec![];
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return result;
    };
    for e in entries.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        let Some((left, tail)) = stat.rsplit_once(')') else {
            continue;
        };
        if let Some(parent) = tail.split_whitespace().nth(1).and_then(|s| s.parse().ok()) {
            result.push((
                pid,
                parent,
                left.split_once('(').map_or("", |x| x.1).to_lowercase(),
            ));
        }
    }
    result
}
#[cfg(not(any(target_os = "linux", windows)))]
fn processes() -> Vec<(u32, u32, String)> {
    vec![]
}

pub fn scan(pids: &HashMap<SurfaceId, u32>) -> HashMap<SurfaceId, String> {
    let snapshot = processes();
    let parents: HashMap<_, _> = snapshot
        .iter()
        .map(|(pid, parent, _)| (*pid, *parent))
        .collect();
    let owners: HashMap<_, _> = pids.iter().map(|(id, pid)| (*pid, *id)).collect();
    let mut found = HashMap::new();
    for (pid, _, name) in snapshot {
        let name = name.trim_end_matches(".exe");
        if !matches!(
            name,
            "claude" | "codex" | "opencode" | "gemini" | "aider" | "goose"
        ) {
            continue;
        }
        let mut current = pid;
        for _ in 0..12 {
            if let Some(id) = owners.get(&current) {
                found.insert(*id, name.to_string());
                break;
            }
            let Some(parent) = parents.get(&current) else {
                break;
            };
            current = *parent;
        }
    }
    found
}
