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
// Native Claude installations point "claude" at a version-number executable.
// Only accept a numeric process name when the live image is in Claude's store.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn provider_name(pid: u32, name: String) -> String {
    if !name.starts_with(|c: char| c.is_ascii_digit()) || !name.contains('.') {
        return name;
    }
    #[cfg(target_os = "linux")]
    let image = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    #[cfg(target_os = "macos")]
    let image = {
        use std::os::unix::ffi::OsStrExt;
        let mut bytes = [0u8; 4096];
        // SAFETY: proc_pidpath writes at most the supplied buffer length.
        let n = unsafe {
            libc::proc_pidpath(pid as i32, bytes.as_mut_ptr().cast(), bytes.len() as u32)
        };
        (n > 0).then(|| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..n as usize])))
    };
    if image.as_ref().is_some_and(|p| {
        p.file_name() == Some(name.as_ref())
            && p.parent()
                .is_some_and(|dir| dir.ends_with("claude/versions"))
    }) {
        return "claude".into();
    }
    name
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
                provider_name(pid, left.split_once('(').map_or("", |x| x.1).to_lowercase()),
            ));
        }
    }
    result
}
#[cfg(target_os = "macos")]
fn bsd_process(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let len = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_pidinfo fills exactly one BSD record on success. Reject
    // partial reads and processes that disappeared during enumeration.
    unsafe {
        let n = libc::proc_pidinfo(
            pid.try_into().ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        );
        if n != len {
            return None;
        }
        let record = info.assume_init();
        (record.pbi_pid == pid).then_some(record)
    }
}
#[cfg(target_os = "macos")]
fn processes() -> Vec<(u32, u32, String)> {
    // SAFETY: the first call requests the count. The second is bounded by
    // the byte length of the initialized PID array.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return vec![];
    }
    let mut ids = vec![0i32; count as usize + 128];
    let bytes = std::mem::size_of_val(ids.as_slice()) as libc::c_int;
    let n = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), bytes) };
    ids.into_iter()
        .take(n.max(0) as usize)
        .filter_map(|id| {
            let info = bsd_process(id.try_into().ok()?)?;
            let bytes = if info.pbi_name[0] != 0 {
                info.pbi_name.as_slice()
            } else {
                info.pbi_comm.as_slice()
            };
            let name = bytes
                .iter()
                .take_while(|&&c| c != 0)
                .map(|&c| (c as u8 as char).to_ascii_lowercase())
                .collect();
            Some((
                info.pbi_pid,
                info.pbi_ppid,
                provider_name(info.pbi_pid, name),
            ))
        })
        .collect()
}
#[cfg(target_os = "macos")]
fn birth(pid: u32) -> Option<u64> {
    let info = bsd_process(pid)?;
    Some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn processes() -> Vec<(u32, u32, String)> {
    vec![]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provider {
    pub name: String,
    pub pid: u32,
    pub birth: Option<u64>,
}

#[cfg(target_os = "linux")]
fn birth(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}
#[cfg(windows)]
fn birth(pid: u32) -> Option<u64> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::*};
    // SAFETY: the handle is checked, owned during the query and closed on drop.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let _guard = OwnedHandle::from_raw_handle(process);
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        if GetProcessTimes(
            process,
            &mut times[0],
            &mut times[1],
            &mut times[2],
            &mut times[3],
        ) == 0
        {
            return None;
        }
        Some((u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime))
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn birth(_: u32) -> Option<u64> {
    None
}

fn owner(
    parents: &HashMap<u32, u32>,
    mut current: u32,
    roots: &HashMap<u32, SurfaceId>,
) -> Option<(SurfaceId, usize)> {
    for depth in 0..64 {
        if let Some(id) = roots.get(&current) {
            return Some((*id, depth));
        }
        current = *parents.get(&current)?;
    }
    None
}

pub fn scan(pids: &HashMap<SurfaceId, u32>) -> HashMap<SurfaceId, Provider> {
    snapshot(pids, None)
}

// Prefer the outer provider. A nested agent or another peer in the same
// console cannot take ownership of an existing session.
pub fn snapshot(
    pids: &HashMap<SurfaceId, u32>,
    caller: Option<u32>,
) -> HashMap<SurfaceId, Provider> {
    let snapshot = processes();
    let parents: HashMap<_, _> = snapshot
        .iter()
        .map(|(pid, parent, _)| (*pid, *parent))
        .collect();
    let roots: HashMap<_, _> = pids.iter().map(|(id, pid)| (*pid, *id)).collect();
    let mut providers = std::collections::HashSet::new();
    let mut candidates: HashMap<SurfaceId, (usize, Option<Provider>)> = HashMap::new();
    for (pid, _, name) in snapshot {
        let name = name.trim_end_matches(".exe");
        if !matches!(
            name,
            "claude" | "codex" | "opencode" | "gemini" | "aider" | "goose"
        ) {
            continue;
        }
        let Some((id, depth)) = owner(&parents, pid, &roots) else {
            continue;
        };
        providers.insert(pid);
        let entry = candidates.entry(id).or_insert((usize::MAX, None));
        if depth < entry.0 {
            *entry = (
                depth,
                Some(Provider {
                    name: name.into(),
                    pid,
                    birth: birth(pid),
                }),
            );
        } else if depth == entry.0 {
            entry.1 = None
        }
    }
    candidates
        .into_iter()
        .filter_map(|(id, (_, provider))| {
            let p = provider?;
            if let Some(child) = caller {
                let mut cursor = child;
                for _ in 0..64 {
                    if providers.contains(&cursor) {
                        break;
                    }
                    cursor = *parents.get(&cursor)?;
                }
                if cursor != p.pid {
                    return None;
                }
            }
            Some((id, p))
        })
        .collect()
}
