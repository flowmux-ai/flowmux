// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

// Inspect executable names and interpreter argv locally. Never infer
// a provider session ID or permission state from a title or forward process
// command lines.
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
pub(crate) fn birth(pid: u32) -> Option<u64> {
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
pub(crate) fn birth(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}
#[cfg(windows)]
pub(crate) fn birth(pid: u32) -> Option<u64> {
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
pub(crate) fn birth(_: u32) -> Option<u64> {
    None
}

// Native launcher names first. An interpreter's script or module
// entrypoint can name the agent, as with npm's `node .../bundle/gemini.js`.
fn agent_name(pid: u32, name: &str) -> Option<&'static str> {
    let name = name.trim_end_matches(".exe");
    let name = if name == "agy" { "antigravity" } else { name };
    if let Some(found) = flowmux_procmon::KNOWN_AGENT_COMMS
        .iter()
        .copied()
        .find(|k| *k == name)
    {
        return Some(found);
    }
    // Numeric names stay limited to the Claude store check in provider_name.
    #[cfg(unix)]
    if !name.starts_with(|c: char| c.is_ascii_digit()) {
        return flowmux_procmon::agent_name_for_pid(pid);
    }
    #[cfg(windows)]
    if flowmux_procmon::AGENT_SCRIPT_INTERPRETERS.contains(&name) {
        return flowmux_procmon::windows_script_agent(&crate::windows::command_line(pid));
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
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

pub fn still_detected(pids: &HashMap<SurfaceId, u32>, id: SurfaceId, agent: &Provider) -> bool {
    if agent.birth.is_none() {
        return false;
    }
    // The shell's only child has no competing provider at the same depth.
    // Keep the full ownership check for wrappers, peers and missing procfs data.
    #[cfg(target_os = "linux")]
    if let Some(&root) = pids.get(&id) {
        let pid = agent.pid;
        if root == pid
            || (flowmux_procmon::read_children(root).as_deref() == Some(&[pid])
                && flowmux_procmon::parent_pid(pid) == Some(root)
                && flowmux_procmon::agent_name_for_pid(root).is_none()
                && !pids.values().any(|&p| p == pid))
        {
            return flowmux_procmon::agent_name_for_pid(pid) == Some(&agent.name)
                && birth(pid) == agent.birth;
        }
    }
    scan(pids).get(&id) == Some(agent)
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
    let agents: HashMap<_, _> = snapshot
        .iter()
        .filter_map(|(pid, _, name)| {
            let (id, depth) = owner(&parents, *pid, &roots)?;
            Some((*pid, (id, depth, agent_name(*pid, name)?)))
        })
        .collect();
    for (&pid, &(id, depth, name)) in &agents {
        // A launcher or relaunch that directly starts the same agent (npm
        // Codex, Gemini) is one provider. A nested agent runs under a shell.
        if parents
            .get(&pid)
            .and_then(|parent| agents.get(parent))
            .is_some_and(|parent| parent.2 == name)
        {
            continue;
        }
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

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};

    // Reuse the test executable under the launcher's name, without modifying
    // a system binary's signature on macOS. Wait for the leaf before scanning.
    fn fake(dir: &std::path::Path, exe: &str, script: Option<&str>, role: &str) -> (Child, u32) {
        let bin = dir.join(exe);
        let test = std::env::current_exe().unwrap();
        #[cfg(target_os = "linux")]
        std::os::unix::fs::symlink(test, &bin).unwrap();
        #[cfg(target_os = "macos")]
        std::fs::copy(test, &bin).unwrap();
        let mut command = Command::new(bin);
        // libtest accepts multiple filters. Keep the script as the first argument
        // so the process scanner sees the same argv as a real Node launcher.
        if let Some(path) = script {
            command.arg(dir.join(path));
        }
        let mut child = command
            .args([
                "--exact",
                "activity::tests::native_launcher_names_map_to_providers",
                "--nocapture",
            ])
            .env("FLOWMUX_TEST_PROVIDER_PROCESS", role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = std::io::BufReader::new(child.stdout.as_mut().unwrap())
            .lines()
            .map_while(std::io::Result::ok)
            .find_map(|line| line.split_once("ready:")?.1.parse().ok())
            .expect("provider fixture exited before reporting its PID");
        (child, pid)
    }

    #[test]
    fn native_launcher_names_map_to_providers() {
        match std::env::var("FLOWMUX_TEST_PROVIDER_PROCESS").as_deref() {
            Ok("launcher") => {
                let mut args = std::env::args_os();
                let status = Command::new(args.next().unwrap())
                    .args(args)
                    .env("FLOWMUX_TEST_PROVIDER_PROCESS", "leaf")
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            Ok("leaf") => {
                println!("ready:{}", std::process::id());
                std::io::stdin().read_line(&mut String::new()).unwrap();
            }
            _ => {
                assert_eq!(detected("agy", None).as_deref(), Some("antigravity"));
                assert_eq!(detected("cline", None).as_deref(), Some("cline"));
            }
        }
    }

    fn detected(exe: &str, script: Option<&str>) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, pid) = fake(dir.path(), exe, script, "leaf");
        assert_eq!(pid, child.id());
        let id = SurfaceId::new();
        let found = scan(&HashMap::from([(id, child.id())]))
            .remove(&id)
            .map(|p| p.name);
        assert!(child.wait().unwrap().success());
        found
    }

    #[test]
    fn interpreter_scripts_are_identified_by_their_entrypoint() {
        assert_eq!(
            detected("node", Some("gemini-cli/bundle/gemini.js")).as_deref(),
            Some("gemini")
        );
        assert_eq!(detected("node", Some("tools/build.js")), None);
    }

    #[test]
    fn approval_rechecks_the_terminal_process_and_birth() {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, pid) = fake(dir.path(), "agy", None, "leaf");
        let id = SurfaceId::new();
        let roots = HashMap::from([(id, pid)]);
        let mut provider = scan(&roots).remove(&id).unwrap();
        assert!(still_detected(&roots, id, &provider));
        assert!(!still_detected(&roots, SurfaceId::new(), &provider));
        provider.birth = provider.birth.map(|time| time + 1);
        assert!(!still_detected(&roots, id, &provider));
        provider.birth = birth(pid);
        assert!(child.wait().unwrap().success());
        assert!(!still_detected(&roots, id, &provider));
    }

    // npm Codex and Gemini's relaunch start the same agent as a direct child;
    // hooks from that child belong to the outer provider.
    #[test]
    fn direct_same_agent_child_reports_through_its_launcher() {
        let dir = tempfile::tempdir().unwrap();
        let (mut outer, child) = fake(dir.path(), "codex", None, "launcher");
        assert!(processes().contains(&(child, outer.id(), "codex".into())));
        let id = SurfaceId::new();
        let found = snapshot(&HashMap::from([(id, outer.id())]), Some(child)).remove(&id);
        assert!(outer.wait().unwrap().success());
        assert_eq!(
            found.map(|p| (p.name, p.pid)),
            Some(("codex".into(), outer.id()))
        );
    }
}

#[cfg(test)]
mod windows_script_tests {
    use flowmux_procmon::windows_script_agent;

    fn detect(args: &[&str]) -> Option<&'static str> {
        windows_script_agent(&args.iter().map(|s| (*s).into()).collect::<Vec<_>>())
    }

    #[test]
    fn identifies_only_interpreter_entrypoints() {
        for (args, name) in [
            (
                vec![r"C:\Program Files\node.EXE", r"C:\agent tools\gemini.js"],
                "gemini",
            ),
            (
                vec![
                    "node.exe",
                    "--require",
                    "setup.js",
                    "--enable-source-maps",
                    r"C:\npm\cline.cjs",
                ],
                "cline",
            ),
            (vec!["bun.exe", "run", "--", r"C:\npm\codex.mjs"], "codex"),
            (vec!["NODE.EXE", r"C:\npm\Codex.JS"], "codex"),
            (vec!["deno.exe", "run", "-A", "gemini.js"], "gemini"),
            (vec!["python.exe", "-W", "ignore", "-m", "aider"], "aider"),
            (vec!["python3.exe", "-I", "-maider"], "aider"),
        ] {
            assert_eq!(detect(&args), Some(name), "{args:?}");
        }
        for args in [
            vec!["node.exe", "tools/build.js", "gemini.js"],
            vec!["node.exe", "--require", "gemini.js", "build.js"],
            vec!["node.exe", "--title", "gemini", "build.js"],
            vec!["node.exe", "--eval", "gemini.js"],
            vec!["node.exe", "--unknown", "gemini.js"],
            vec!["node.exe", "-", "gemini.js"],
            vec!["python.exe", "-c", "aider"],
            vec!["python.exe", "-W", "aider"],
            vec!["cmd.exe", "/c", "gemini.js"],
            vec!["powershell.exe", "-Command", "codex"],
            vec!["node.exe"],
        ] {
            assert_eq!(detect(&args), None, "{args:?}");
        }
    }
}
