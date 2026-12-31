// SPDX-License-Identifier: GPL-3.0-or-later
//! Process liveness and agent identity detection. Linux uses procfs; macOS
//! uses process APIs for names, arguments, and descendants. Other targets
//! expose limited liveness and name information.
//!
//! Listening-port detection is Linux-only. It matches `/proc/net/tcp[6]`
//! LISTEN entries against socket inodes owned by the supplied PIDs.

use std::collections::{HashMap, HashSet};
#[cfg(target_os = "linux")]
use std::fs;
use std::io;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{boot_session_id, exiting_pty_session_members, process_cwd, process_environment};

#[cfg(target_os = "linux")]
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn process_cwd(_pid: u32) -> Option<std::path::PathBuf> {
    None
}

#[derive(Debug, thiserror::Error)]
pub enum ProcError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("not on linux: /proc unavailable")]
    NotLinux,
}

/// Report whether process `pid` is still alive, by testing for the
/// existence of `/proc/<pid>` on Linux and `kill(pid, 0)` elsewhere.
/// Used by the
/// daemon's agent-liveness sweep to clear a presence whose agent process
/// vanished (hard kill / closed terminal) without firing `SessionEnd`.
#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

/// Process birth marker: Linux boot ticks or macOS epoch microseconds.
/// Compare only on the same platform/boot; unavailable metadata returns None.
pub fn process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        start_time_from_stat(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }
    #[cfg(target_os = "macos")]
    {
        let info = bsd_info(pid)?;
        info.pbi_start_tvsec
            .checked_mul(1_000_000)?
            .checked_add(info.pbi_start_tvusec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn start_time_from_stat(stat: &str) -> Option<u64> {
    // comm can contain spaces and parentheses; fields start after its final ')'.
    stat.rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// A reusable Linux process inventory. Birth validation happens against the
/// same observation for every tracked root; detached children need containment.
pub struct ProcessTree {
    #[cfg(target_os = "linux")]
    inventory: HashMap<u32, (u32, u32, u64)>,
}

impl ProcessTree {
    pub fn read() -> Result<Self, ProcError> {
        #[cfg(target_os = "linux")]
        {
            let mut inventory = HashMap::new();
            for entry in fs::read_dir("/proc")? {
                let entry = entry?;
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse().ok())
                else {
                    continue;
                };
                let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                    continue;
                };
                if let Some(process) = process_tree_stat(&stat) {
                    inventory.insert(pid, process);
                }
            }
            Ok(Self { inventory })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(Self {})
        }
    }

    /// Return birth-validated descendants and the root's still-owned session.
    pub fn tracked_descendants(
        &self,
        owned: &HashMap<u32, u64>,
        root_session: u32,
    ) -> Result<HashMap<u32, u64>, ProcError> {
        #[cfg(target_os = "linux")]
        {
            Ok(tracked_from_inventory(owned, root_session, &self.inventory))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = root_session;
            let mut observed = HashMap::new();
            for (&pid, &start) in owned {
                if process_start_time(pid) == Some(start) {
                    for child in descendants(pid)? {
                        if let Some(start) = process_start_time(child) {
                            observed.insert(child, start);
                        }
                    }
                }
            }
            Ok(observed)
        }
    }
}

#[cfg(target_os = "linux")]
fn process_tree_stat(stat: &str) -> Option<(u32, u32, u64)> {
    let mut fields = stat.rsplit_once(") ")?.1.split_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    let session = fields.nth(1)?.parse().ok()?;
    let birth = fields.nth(15)?.parse().ok()?;
    Some((parent, session, birth))
}

#[cfg(target_os = "linux")]
fn tracked_from_inventory(
    owned: &HashMap<u32, u64>,
    root_session: u32,
    inventory: &HashMap<u32, (u32, u32, u64)>,
) -> HashMap<u32, u64> {
    let mut observed: HashMap<_, _> = owned
        .iter()
        .filter(|(pid, birth)| {
            inventory
                .get(pid)
                .is_some_and(|process| process.2 == **birth)
        })
        .map(|(&pid, &birth)| (pid, birth))
        .collect();
    // Session IDs can be reused too; require a birth-validated member first.
    let session_owned = observed.keys().any(|pid| inventory[pid].1 == root_session);
    let mut by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, &(parent, session, birth)) in inventory {
        by_parent.entry(parent).or_default().push(pid);
        if session_owned && session == root_session {
            observed.insert(pid, birth);
        }
    }
    let mut pending: Vec<_> = observed.keys().copied().collect();
    while let Some(parent) = pending.pop() {
        if let Some(children) = by_parent.get(&parent) {
            for &pid in children {
                let birth = inventory[&pid].2;
                if birth >= observed[&parent] && !observed.contains_key(&pid) {
                    observed.insert(pid, birth);
                    pending.push(pid);
                }
            }
        }
    }
    observed
}

/// Return all PIDs descended from `root` (inclusive), using `/proc/<pid>/status`
/// PPid edges. Scans all processes; the returned root is not checked for liveness.
#[cfg(target_os = "linux")]
pub fn descendants(root: u32) -> Result<HashSet<u32>, ProcError> {
    let mut by_parent: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        let s = match name.to_str() {
            Some(s) => s,
            None => continue,
        };
        let pid: u32 = match s.parse() {
            Ok(p) => p,
            Err(_) => continue,
        };
        if let Some(ppid) = parent_pid(pid) {
            by_parent.entry(ppid).or_default().push(pid);
        }
    }

    let mut out = HashSet::new();
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        if !out.insert(p) {
            continue;
        }
        if let Some(children) = by_parent.get(&p) {
            stack.extend_from_slice(children);
        }
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
pub fn descendants(root: u32) -> Result<HashSet<u32>, ProcError> {
    let mut out = HashSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if !out.insert(pid) {
            continue;
        }
        stack.extend(child_pids(pid));
    }
    Ok(out)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn descendants(root: u32) -> Result<HashSet<u32>, ProcError> {
    Ok(HashSet::from([root]))
}

/// Read the comm (executable basename) of a process, trimmed.
#[cfg(target_os = "linux")]
pub fn comm_of(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
}

#[cfg(target_os = "macos")]
pub fn comm_of(pid: u32) -> Option<String> {
    let mut buffer = [0_u8; 256];
    let len = unsafe {
        libc::proc_name(
            pid as libc::c_int,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    (len > 0).then(|| String::from_utf8_lossy(&buffer[..len as usize]).into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn comm_of(pid: u32) -> Option<String> {
    if pid != std::process::id() {
        return None;
    }
    std::env::current_exe().ok().and_then(|p| {
        p.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    })
}

/// Canonical CLI names of AI coding agents flowmux recognizes by process
/// `comm`. Kept ≤15 chars so a match survives the kernel's `comm`
/// truncation (`TASK_COMM_LEN` = 16 including NUL). These are the identity
/// strings the Agent Bar renders and that hook/screen sources also use.
pub const KNOWN_AGENT_COMMS: &[&str] = &[
    "codex",
    "claude",
    "opencode",
    "cline",
    "gemini",
    "aider",
    "goose",
    "antigravity",
];

/// Map a raw process `comm` to a canonical agent name, or `None`.
fn match_agent_comm(comm: &str) -> Option<&'static str> {
    let c = comm.trim().to_ascii_lowercase();
    let c = c.strip_suffix(".exe").unwrap_or(&c);
    if c == "agy" {
        return Some("antigravity");
    }
    KNOWN_AGENT_COMMS.iter().copied().find(|name| *name == c)
}

/// Script interpreters whose argv may identify an agent when the executable
/// name identifies only the interpreter. Lowercase for comparison.
pub const AGENT_SCRIPT_INTERPRETERS: &[&str] = &["node", "bun", "deno", "python", "python3"];

/// For a known interpreter, identify only its script or module entrypoint.
/// Arguments to that program cannot establish agent identity. Native launchers can
/// also identify themselves through argv[0] when `comm` is a version number.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn agent_from_argv(argv: &[String]) -> Option<&'static str> {
    let interpreter = std::path::Path::new(argv.first()?)
        .file_name()?
        .to_str()?
        .to_ascii_lowercase();
    // Native Claude installations can have a version-number executable name
    // in `comm` while argv[0] remains the canonical launcher name.
    if let Some(name) = match_agent_comm(&interpreter) {
        return Some(name);
    }
    script_agent(&interpreter, argv, false)
}

/// Windows PTYs verify the process image before querying its arguments.
/// Only an interpreter's entrypoint can establish identity here, never a
/// provider name supplied in argv[0] by an unrelated executable.
pub fn windows_script_agent(argv: &[String]) -> Option<&'static str> {
    let exe = argv
        .first()?
        .rsplit(['/', '\\'])
        .next()?
        .to_ascii_lowercase();
    script_agent(exe.strip_suffix(".exe").unwrap_or(&exe), argv, true)
}

fn script_agent(interpreter: &str, argv: &[String], windows: bool) -> Option<&'static str> {
    if !AGENT_SCRIPT_INTERPRETERS.contains(&interpreter) {
        return None;
    }
    let python = matches!(interpreter, "python" | "python3");
    let mut args = argv.iter().skip(1).map(String::as_str).peekable();
    if matches!(interpreter, "bun" | "deno") && args.peek() == Some(&"run") {
        args.next();
    }
    let script = loop {
        let arg = args.next()?;
        if arg == "--" {
            break args.next()?;
        }
        if arg == "-" {
            return None;
        }
        if !arg.starts_with('-') {
            break arg;
        }
        if python {
            if let Some(module) = arg.strip_prefix("-m") {
                return match_agent_comm(if module.is_empty() {
                    args.next()?
                } else {
                    module
                });
            }
            if matches!(arg, "-W" | "-X") {
                args.next()?;
            } else if arg.starts_with("-W")
                || arg.starts_with("-X")
                || arg[1..].chars().all(|c| "bBdEiIOPqRsSuvx".contains(c))
            {
                continue;
            } else {
                return None;
            }
        } else {
            match arg.split('=').next()? {
                "-e" | "--eval" | "-p" | "--print" | "--run" => return None,
                _ if arg.starts_with("--") && arg.contains('=') => continue,
                "-r"
                | "--require"
                | "--import"
                | "--loader"
                | "--experimental-loader"
                | "--conditions"
                | "-C"
                | "--inspect-port"
                | "--title"
                | "--env-file"
                | "--icu-data-dir"
                | "--openssl-config"
                | "--redirect-warnings" => {
                    args.next()?;
                }
                "--enable-source-maps"
                | "--no-warnings"
                | "--trace-warnings"
                | "--experimental-modules"
                | "--preserve-symlinks"
                | "--preserve-symlinks-main"
                | "--inspect"
                | "--inspect-brk"
                | "--allow-all"
                | "-A" => continue,
                // shortcut: unknown operand syntax is not agent evidence;
                // add a flag here when a supported launcher needs it.
                _ => return None,
            }
        }
    };
    let filename;
    let stem = if windows {
        filename = script.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        filename.as_str()
    } else {
        std::path::Path::new(script).file_name()?.to_str()?
    };
    let stem = stem
        .strip_suffix(".js")
        .or_else(|| stem.strip_suffix(".mjs"))
        .or_else(|| stem.strip_suffix(".cjs"))
        .unwrap_or(stem)
        .to_ascii_lowercase();
    match_agent_comm(&stem)
}

/// The argv of a process from procfs or the native process API, or
/// an empty vec when it can't be read (the process exited, or permissions).
#[cfg(target_os = "linux")]
pub fn cmdline_of(pid: u32) -> Vec<String> {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|raw| {
            raw.split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
pub fn cmdline_of(pid: u32) -> Vec<String> {
    macos::procargs(pid)
        .map(|raw| parse_macos_procargs(&raw))
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn parse_macos_procargs(raw: &[u8]) -> Vec<String> {
    macos::procargs_slices(raw)
        .map(|(argv, _)| {
            argv.into_iter()
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Canonical agent name for a single PID: the kernel `comm` first (covers
/// native binaries and agents that set `process.title`), falling back to the
/// argv script name for interpreter-hosted agents like Cline. See
/// `agent_from_argv`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn agent_name_for_pid(pid: u32) -> Option<&'static str> {
    let comm = comm_of(pid)?;
    if let Some(name) = match_agent_comm(&comm) {
        return Some(name);
    }
    if !is_interpreter_comm(&comm) && !comm.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    agent_from_argv(&cmdline_of(pid))
}

/// Whether `comm` can belong to a script interpreter hosting an agent.
/// Node.js 23+ names its main thread `MainThread`, which replaces `node` as
/// the Linux `comm`; `agent_from_argv` still verifies the interpreter itself.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_interpreter_comm(comm: &str) -> bool {
    let comm = comm.trim();
    comm == "MainThread"
        || AGENT_SCRIPT_INTERPRETERS
            .iter()
            .any(|interpreter| interpreter.eq_ignore_ascii_case(comm))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn agent_name_for_pid(pid: u32) -> Option<&'static str> {
    comm_of(pid).as_deref().and_then(match_agent_comm)
}

/// Direct child PIDs of `pid`, unioned across **every** thread of the
/// process via `/proc/<pid>/task/<tid>/children`, or `None` when the feature
/// is unavailable (kernel built without `CONFIG_PROC_CHILDREN`, or the process
/// exited). An existing process with no children yields `Some(empty)`, which is
/// how the caller distinguishes "no kids" from "feature unavailable".
///
/// The per-thread aggregation matters: the `children` file lists only the
/// children forked by *that specific thread*. A multithreaded parent (e.g. the
/// tokio-based `flowmuxctl pty-tee` that spawns the pane's shell) forks its
/// child from a worker thread, so `/proc/<pid>/task/<pid>/children` (the main
/// thread) is empty and reading only that file would miss the entire subtree.
#[cfg(target_os = "linux")]
pub fn read_children(pid: u32) -> Option<Vec<u32>> {
    let entries = fs::read_dir(format!("/proc/{pid}/task")).ok()?;
    let mut kids = Vec::new();
    let mut any = false;
    for entry in entries.flatten() {
        let path = entry.path().join("children");
        if let Ok(s) = fs::read_to_string(&path) {
            any = true;
            kids.extend(
                s.split_ascii_whitespace()
                    .filter_map(|t| t.parse::<u32>().ok()),
            );
        }
    }
    // Only report "feature unavailable" when not a single children file was
    // readable; an empty-but-present file means the thread simply has no kids.
    any.then_some(kids)
}

#[cfg(target_os = "macos")]
fn child_pids(pid: u32) -> Vec<u32> {
    let count = unsafe { libc::proc_listchildpids(pid as libc::pid_t, std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut children = vec![0_i32; count as usize];
    let written = unsafe {
        libc::proc_listchildpids(
            pid as libc::pid_t,
            children.as_mut_ptr().cast(),
            std::mem::size_of_val(children.as_slice()) as libc::c_int,
        )
    };
    if written <= 0 {
        return Vec::new();
    }
    children.truncate(written as usize);
    children
        .into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .collect()
}

/// Limit candidate visits on the direct-child traversal and parent-chain
/// depth checks. The procfs fallback still scans all processes.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const AGENT_TREE_NODE_CAP: usize = 512;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AgentTreeMatch {
    name: &'static str,
    pid: u32,
    depth: usize,
}

/// Rank process matches from the pane's innermost agent to its outermost
/// agent. A lower PID breaks same-depth ties so a stable process tree always
/// produces the same result. Repeated instances of one agent collapse to one
/// canonical name; callers only need to know whether an identity appears
/// anywhere in the tree.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rank_agent_tree_matches(mut matches: Vec<AgentTreeMatch>) -> Vec<&'static str> {
    matches.sort_unstable_by(|left, right| {
        right
            .depth
            .cmp(&left.depth)
            .then_with(|| left.pid.cmp(&right.pid))
            .then_with(|| left.name.cmp(right.name))
    });

    let mut seen = HashSet::new();
    matches
        .into_iter()
        .filter_map(|candidate| seen.insert(candidate.name).then_some(candidate.name))
        .collect()
}

/// Process evidence scoped to one terminal, excluding nested Flowmux windows.
#[derive(Debug, Default)]
pub struct AgentProcessTree {
    pub agents: Vec<&'static str>,
    /// A live transport can host agents outside the local process subtree.
    pub screen_fallback: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_agent_transport(comm: &str) -> bool {
    matches!(
        comm,
        "ssh" | "mosh-client" | "tmux" | "screen" | "docker" | "podman"
    ) || comm.starts_with("tmux: ")
}

/// Inspect at most `AGENT_TREE_NODE_CAP` processes in a terminal's subtree.
/// Another Flowmux window owns its own terminals and must not contribute here.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn agent_process_tree(root: u32) -> AgentProcessTree {
    #[cfg(target_os = "linux")]
    if read_children(root).is_none() {
        let mut result = AgentProcessTree::default();
        let Ok(descendants) = descendants(root) else {
            return result;
        };
        let matches = descendants
            .into_iter()
            .filter_map(|pid| {
                let depth = process_depth_from_root(root, pid)?;
                let comm = comm_of(pid)?;
                result.screen_fallback |= is_agent_transport(&comm);
                let name = agent_name_for_pid(pid)?;
                Some(AgentTreeMatch { name, pid, depth })
            })
            .collect();
        result.agents = rank_agent_tree_matches(matches);
        return result;
    }
    let mut result = AgentProcessTree::default();
    let mut stack = vec![(root, 0)];
    let mut seen = HashSet::new();
    let mut matches = Vec::new();
    while let Some((pid, depth)) = stack.pop() {
        if !seen.insert(pid) || seen.len() > AGENT_TREE_NODE_CAP {
            continue;
        }
        let comm = comm_of(pid).unwrap_or_default();
        if comm == "flowmux" || comm == "flowmux-daemon" {
            continue;
        }
        result.screen_fallback |= is_agent_transport(&comm);
        if let Some(name) = agent_name_for_pid(pid) {
            matches.push(AgentTreeMatch { name, pid, depth });
        }
        #[cfg(target_os = "linux")]
        let mut children = read_children(pid).unwrap_or_default();
        #[cfg(target_os = "macos")]
        let mut children = child_pids(pid);
        children.sort_unstable_by(|left, right| right.cmp(left));
        stack.extend(children.into_iter().map(|child| (child, depth + 1)));
    }
    result.agents = rank_agent_tree_matches(matches);
    result
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn agent_process_tree(root: u32) -> AgentProcessTree {
    let mut result = AgentProcessTree {
        screen_fallback: true,
        ..Default::default()
    };
    if let Ok(descendants) = descendants(root) {
        result.agents = descendants
            .into_iter()
            .filter_map(comm_of)
            .filter_map(|comm| match_agent_comm(&comm))
            .collect();
        result.agents.sort_unstable();
        result.agents.dedup();
    }
    result
}

/// Detect agent identities deepest-first, with lower PIDs breaking ties.
/// Repeated names are returned once; nested Flowmux windows are excluded.
pub fn agent_names_in_tree(root: u32) -> Vec<&'static str> {
    agent_process_tree(root).agents
}

/// Detect the preferred process-derived agent identity in `root`'s subtree.
/// This compatibility helper returns the deepest candidate from
/// [`agent_names_in_tree`]. Callers reconciling an existing hook identity
/// should use the full candidate list instead.
pub fn agent_name_in_tree(root: u32) -> Option<&'static str> {
    agent_names_in_tree(root).into_iter().next()
}

#[cfg(target_os = "linux")]
fn process_depth_from_root(root: u32, pid: u32) -> Option<usize> {
    let mut current = pid;
    for depth in 0..=AGENT_TREE_NODE_CAP {
        if matches!(
            comm_of(current).as_deref(),
            Some("flowmux" | "flowmux-daemon")
        ) {
            return None;
        }
        if current == root {
            return Some(depth);
        }
        current = parent_pid(current)?;
    }
    None
}

/// Parent PID from the platform process table, or None after exit/read failure.
#[cfg(target_os = "linux")]
pub fn parent_pid(pid: u32) -> Option<u32> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            return rest.trim().parse().ok();
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub fn parent_pid(pid: u32) -> Option<u32> {
    bsd_info(pid).map(|info| info.pbi_ppid)
}

#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    (read == size).then(|| unsafe { info.assume_init() })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn parent_pid(_pid: u32) -> Option<u32> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn cmdline_of(_pid: u32) -> Vec<String> {
    Vec::new()
}

/// Local TCP ports in LISTEN state owned by any pid in `pids`.
#[cfg(target_os = "linux")]
pub fn listening_ports(pids: &HashSet<u32>) -> Result<Vec<u16>, ProcError> {
    let inodes = collect_socket_inodes(pids)?;
    let mut ports = HashSet::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        for line in text.lines().skip(1) {
            // Format: sl  local_address rem_address st ... uid timeout inode ...
            let mut it = line.split_whitespace();
            let _sl = it.next();
            let local = it.next();
            let _remote = it.next();
            let st = it.next();
            // st == "0A" means TCP_LISTEN.
            if st != Some("0A") {
                continue;
            }
            let local = match local {
                Some(s) => s,
                None => continue,
            };
            // local = ADDR:HEXPORT
            let port = match local.rsplit_once(':') {
                Some((_, p)) => p,
                None => continue,
            };
            let port = match u16::from_str_radix(port, 16) {
                Ok(p) => p,
                Err(_) => continue,
            };
            // Walk fields to inode.
            // sl local rem st tx_queue:rx_queue tr:tm_when retrnsmt uid timeout inode
            let inode = it.nth(5);
            let inode: u64 = match inode.and_then(|s| s.parse().ok()) {
                Some(i) => i,
                None => continue,
            };
            if inodes.contains(&inode) {
                ports.insert(port);
            }
        }
    }
    let mut v: Vec<u16> = ports.into_iter().collect();
    v.sort_unstable();
    Ok(v)
}

#[cfg(not(target_os = "linux"))]
pub fn listening_ports(_pids: &HashSet<u32>) -> Result<Vec<u16>, ProcError> {
    Ok(Vec::new())
}

#[cfg(target_os = "linux")]
fn collect_socket_inodes(pids: &HashSet<u32>) -> Result<HashSet<u64>, ProcError> {
    let mut out = HashSet::new();
    for &pid in pids {
        let dir = PathBuf::from(format!("/proc/{pid}/fd"));
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue, // process may have exited or we lack perms
        };
        for entry in entries.flatten() {
            let target = match fs::read_link(entry.path()) {
                Ok(t) => t,
                Err(_) => continue,
            };
            // Symlink target looks like "socket:[12345]"
            if let Some(s) = target.to_str() {
                if let Some(rest) = s.strip_prefix("socket:[") {
                    if let Some(num) = rest.strip_suffix(']') {
                        if let Ok(inode) = num.parse() {
                            out.insert(inode);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn process_birth_marker_is_stable_and_requires_a_real_pid() {
        let first = process_start_time(std::process::id()).unwrap();
        assert!(first > 0);
        assert_eq!(process_start_time(std::process::id()), Some(first));
        assert_eq!(process_start_time(0), None);
        assert_eq!(process_start_time(u32::MAX), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn stat_birth_marker_handles_parentheses_and_truncated_input() {
        let fields = (4..=21)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let stat = format!("42 (name ) with (parens)) S {fields} 123456 999");
        assert_eq!(start_time_from_stat(&stat), Some(123456));
        assert_eq!(start_time_from_stat("42 (short) S 1 2"), None);
        assert_eq!(
            start_time_from_stat(&stat.replace("123456", "invalid")),
            None
        );
    }

    #[test]
    fn current_process_is_in_its_own_descendants() {
        let pid = std::process::id();
        let ds = descendants(pid).unwrap();
        assert!(ds.contains(&pid));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn tracked_inventory_validates_births_and_keeps_owned_orphan_sessions() {
        let inventory = HashMap::from([
            (10, (1, 10, 100)),
            (11, (10, 10, 101)),
            (12, (11, 12, 102)), // already observed before setsid
            (13, (12, 12, 103)),
            (14, (1, 10, 104)), // orphan in the owned session
            (15, (14, 15, 105)),
            (20, (1, 20, 200)), // reused PID, unrelated execution
            (21, (20, 20, 201)),
        ]);
        let owned = HashMap::from([(10, 100), (12, 102), (20, 99)]);
        let observed = tracked_from_inventory(&owned, 10, &inventory);
        assert_eq!(
            observed,
            HashMap::from([
                (10, 100),
                (11, 101),
                (12, 102),
                (13, 103),
                (14, 104),
                (15, 105)
            ])
        );
        assert!(tracked_from_inventory(&HashMap::from([(10, 99)]), 10, &inventory).is_empty());
        let mut orphaned = inventory.clone();
        orphaned.remove(&10);
        assert_eq!(
            tracked_from_inventory(&HashMap::from([(11, 101)]), 10, &orphaned).len(),
            5
        );
    }

    #[test]
    fn tracked_descendants_observes_a_worker_child_and_rejects_reused_root() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = std::process::id();
        let birth = process_start_time(pid).unwrap();
        let tree = ProcessTree::read().unwrap();
        let result = tree.tracked_descendants(&HashMap::from([(pid, birth)]), pid);
        let _ = child.kill();
        let _ = child.wait();
        let observed = result.unwrap();
        assert_eq!(observed.get(&pid), Some(&birth));
        assert!(observed.contains_key(&child.id()));
        assert!(tree
            .tracked_descendants(&HashMap::from([(pid, birth + 1)]), pid)
            .unwrap()
            .is_empty());
        #[cfg(target_os = "linux")]
        {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            let (_, session, parsed_birth) = process_tree_stat(&stat).unwrap();
            assert_eq!(session, unsafe { libc::getsid(pid as i32) } as u32);
            assert_eq!(parsed_birth, birth);
        }
    }

    #[test]
    fn match_agent_comm_maps_known_names_case_insensitively() {
        assert_eq!(match_agent_comm("codex"), Some("codex"));
        assert_eq!(match_agent_comm("Claude"), Some("claude"));
        assert_eq!(match_agent_comm("  opencode  "), Some("opencode"));
        assert_eq!(match_agent_comm("agy"), Some("antigravity"));
        assert_eq!(match_agent_comm("Antigravity"), Some("antigravity"));
        // Wrappers and unrelated processes must not match.
        assert_eq!(match_agent_comm("node"), None);
        assert_eq!(match_agent_comm("bash"), None);
        assert_eq!(match_agent_comm("python"), None);
    }

    #[test]
    fn match_agent_comm_recognizes_native_exe_distributions() {
        // OpenCode's macOS npm package installs a Mach-O named opencode.exe.
        assert_eq!(match_agent_comm("opencode.exe"), Some("opencode"));
        assert_eq!(match_agent_comm("CODEX.EXE"), Some("codex"));
        assert_eq!(match_agent_comm("agy.exe"), Some("antigravity"));
        assert_eq!(match_agent_comm("node.exe"), None);
        assert_eq!(match_agent_comm("opencode-helper.exe"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn agent_tree_candidates_prefer_deepest_then_stable_pid_and_dedupe() {
        let ranked = rank_agent_tree_matches(vec![
            AgentTreeMatch {
                name: "claude",
                pid: 20,
                depth: 1,
            },
            AgentTreeMatch {
                name: "codex",
                pid: 40,
                depth: 2,
            },
            AgentTreeMatch {
                name: "aider",
                pid: 35,
                depth: 2,
            },
            AgentTreeMatch {
                name: "codex",
                pid: 50,
                depth: 3,
            },
        ]);

        assert_eq!(ranked, ["codex", "aider", "claude"]);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn agent_from_argv_resolves_interpreter_hosted_agents() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Node.js 23+ reports `MainThread` instead of `node` as its comm.
        assert!(is_interpreter_comm("MainThread\n") && is_interpreter_comm("Node"));
        assert!(!is_interpreter_comm("bash"));
        assert_eq!(
            agent_from_argv(&argv(&[
                "/opt/node/bin/node",
                "--max-old-space-size=4096",
                "/home/u/.local/bin/gemini",
                "--skip-trust"
            ])),
            Some("gemini")
        );
        // Cline: a Node CLI whose script basename is the agent name.
        assert_eq!(
            agent_from_argv(&argv(&["node", "/home/u/.local/bin/cline", "--tui"])),
            Some("cline")
        );
        // Interpreter flags before the script path are skipped.
        assert_eq!(
            agent_from_argv(&argv(&["node", "--enable-source-maps", "/x/codex"])),
            Some("codex")
        );
        // A `.js`/`.mjs`/`.cjs` script suffix is stripped before matching.
        assert_eq!(
            agent_from_argv(&argv(&["node", "/opt/aider.js"])),
            Some("aider")
        );
        // python-hosted agent, argv[0] as a full path.
        assert_eq!(
            agent_from_argv(&argv(&["/usr/bin/python3", "/usr/bin/aider"])),
            Some("aider")
        );
        assert_eq!(
            agent_from_argv(&argv(&["python3", "/opt/agy"])),
            Some("antigravity")
        );
        // Native versioned binaries retain their launcher in argv[0].
        assert_eq!(
            agent_from_argv(&argv(&["claude", "--resume"])),
            Some("claude")
        );
        // A shell merely touching a file named `cline` must not false-match.
        assert_eq!(agent_from_argv(&argv(&["bash", "cline"])), None);
        // An interpreter running an unrelated script matches nothing.
        assert_eq!(agent_from_argv(&argv(&["node", "/srv/server.js"])), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn interpreter_arguments_do_not_impersonate_entrypoints() {
        for args in [
            vec!["node", "-e", "setInterval(()=>{},1000)", "--", "codex"],
            vec!["node", "--eval=0", "codex"],
            vec!["node", "-p", "'codex'", "claude"],
            vec!["node", "app.js", "codex"],
            vec!["node", "-r", "codex", "app.js"],
            vec!["node", "--import", "codex", "app.js"],
            vec!["node", "--unknown-option", "codex"],
            vec!["node", "-", "codex"],
            vec!["python3", "-c", "print(1)", "codex"],
            vec!["python3", "-m", "server", "aider"],
            vec!["python3", "script.py", "aider"],
            vec!["python3", "-W", "aider", "script.py"],
            vec!["bun", "run", "app.js", "codex"],
            vec!["deno", "run", "app.js", "codex"],
        ] {
            let argv = args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
            assert_eq!(agent_from_argv(&argv), None, "{args:?}");
        }
        for (args, expected) in [
            (vec!["node", "--", "/opt/codex.js", "claude"], "codex"),
            (
                vec!["node", "--require", "helper.js", "/opt/cline.cjs"],
                "cline",
            ),
            (vec!["node", "--no-warnings", "/opt/gemini.mjs"], "gemini"),
            (vec!["python3", "-m", "aider", "codex"], "aider"),
            (vec!["python3", "-maider"], "aider"),
            (
                vec!["python3", "-X", "dev", "-Wignore", "/opt/aider"],
                "aider",
            ),
            (vec!["bun", "run", "/opt/claude.js"], "claude"),
            (vec!["deno", "run", "--allow-all", "/opt/cline.js"], "cline"),
        ] {
            let argv = args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
            assert_eq!(agent_from_argv(&argv), Some(expected), "{args:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_procargs_parser_returns_only_argv() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&3_i32.to_ne_bytes());
        raw.extend_from_slice(b"/usr/local/bin/node\0\0");
        raw.extend_from_slice(b"node\0/Users/dev/.local/bin/codex\0--quiet\0");
        raw.extend_from_slice(b"HOME=/Users/dev\0");

        let argv = parse_macos_procargs(&raw);
        assert_eq!(argv, ["node", "/Users/dev/.local/bin/codex", "--quiet"]);
        assert_eq!(agent_from_argv(&argv), Some("codex"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reads_current_process_name_and_argv() {
        let pid = std::process::id();
        assert!(comm_of(pid).is_some_and(|name| !name.is_empty()));
        assert!(!cmdline_of(pid).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_descendants_include_a_live_child() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let descendants = descendants(std::process::id()).unwrap();
        let found = descendants.contains(&child.id());
        let _ = child.kill();
        let _ = child.wait();
        assert!(found, "child {} missing from {descendants:?}", child.id());
    }

    #[test]
    fn agent_name_in_tree_is_none_for_a_tree_without_an_agent() {
        // The test process has no agent descendants.
        assert_eq!(agent_name_in_tree(std::process::id()), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn read_children_sees_child_forked_from_worker_thread() {
        use std::process::Command;
        use std::sync::mpsc;
        use std::time::Duration;
        // Reproduce the pty-tee shape: a *worker* thread forks the child while
        // staying alive. The kernel files children under the forking thread's
        // tid, so `/proc/<pid>/task/<main-tid>/children` never lists it. Before
        // the per-thread aggregation fix, agent detection walked an empty
        // subtree from the pane root and reported "no agent".
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (pid_tx, pid_rx) = mpsc::channel::<u32>();
        let worker = std::thread::spawn(move || {
            let mut child = Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep");
            pid_tx.send(child.id()).unwrap();
            let _ = release_rx.recv(); // keep this thread (and its children file) alive
            let _ = child.kill();
            let _ = child.wait();
        });
        let child_pid = pid_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let kids = read_children(std::process::id()).expect("children feature available");
        let found = kids.contains(&child_pid);
        let _ = release_tx.send(()); // let the worker reap its child and exit
        worker.join().unwrap();
        assert!(
            found,
            "worker-thread child {child_pid} missing from {kids:?}"
        );
    }

    #[test]
    fn pid_alive_tracks_self_and_rejects_unused_pid() {
        assert!(pid_alive(std::process::id()));
        // PID 0 is the scheduler swapper — never a /proc entry on Linux.
        assert!(!pid_alive(0));
        // Unix kill() interprets wrapped values as process-group selectors.
        assert!(!pid_alive(u32::MAX));
        assert!(!pid_alive(i32::MAX as u32 + 1));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn listening_ports_reports_current_process_tcp_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let pids = HashSet::from([std::process::id()]);

        let ports = listening_ports(&pids).unwrap();
        assert!(ports.contains(&port), "expected {port} in {ports:?}");
    }

    #[test]
    fn descendants_of_unknown_pid_yields_only_itself() {
        // A PID that is not currently a process can still appear as a
        // singleton "subtree" — the walker simply finds no children. This
        // documents the fact that callers must treat the result as "PIDs
        // we know about", not "live PIDs", and that we do not try to
        // validate liveness here (cheap procfs scan only).
        let unlikely_pid: u32 = u32::MAX - 1;
        let ds = descendants(unlikely_pid).unwrap();
        assert!(ds.contains(&unlikely_pid));
        // No live children for a synthetic PID.
        assert_eq!(ds.len(), 1);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn listening_ports_filters_to_pids_owning_the_socket() {
        // Both listeners belong to this process; a nonexistent PID owns neither.
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other_port = other.local_addr().unwrap().port();
        let our = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let our_port = our.local_addr().unwrap().port();

        let other_pids = HashSet::from([u32::MAX - 1]);
        let ports = listening_ports(&other_pids).unwrap();
        assert!(!ports.contains(&our_port));
        assert!(!ports.contains(&other_port));

        let our_pids = HashSet::from([std::process::id()]);
        let ports = listening_ports(&our_pids).unwrap();
        assert!(ports.contains(&our_port));
        assert!(ports.contains(&other_port));
    }

    #[test]
    fn comm_of_returns_basename_of_self() {
        let comm = comm_of(std::process::id()).expect("comm should be readable");
        assert!(!comm.is_empty());
        // Process names must not contain path separators; Linux comm is truncated.
        assert!(!comm.contains('/'));
        #[cfg(target_os = "linux")]
        assert!(comm.len() <= 16);
    }
}
