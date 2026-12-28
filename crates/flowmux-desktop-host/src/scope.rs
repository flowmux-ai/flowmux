// SPDX-License-Identifier: GPL-3.0-or-later
//! Each Linux terminal or chat agent runs in its own systemd user scope.
//! std's spawn waits for exec, so the GTK pre-exec gate cannot be used here.
//! systemd-run enters the scope and execs the program, preserving PID and stdio.
//! Without a usable user manager the child gets GTK's fallback OOM score.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Policy {
    process_isolation: Option<String>,
    child_oom_score_adj: Option<i32>,
    pane_memory_high: Option<String>,
    pane_memory_max: Option<String>,
}

impl Policy {
    /// Read for each launch so limit edits apply to the next shell or agent.
    fn load() -> Self {
        std::env::var_os("FLOWMUX_DESKTOP_OPTIONS")
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
    fn enabled(&self) -> bool {
        self.process_isolation.as_deref() != Some("off")
    }
    fn oom_score(&self) -> Option<i32> {
        use flowmux_config::options::{Options, CHILD_OOM_SCORE_ADJ_DEFAULT};
        let value = Options::clamp_child_oom_score_adj(
            self.child_oom_score_adj
                .unwrap_or(CHILD_OOM_SCORE_ADJ_DEFAULT),
        );
        (value != 0).then_some(value)
    }
    fn limits(&self) -> [(&'static str, Option<u64>); 2] {
        use flowmux_config::options::parse_memory_size;
        let size = |v: &Option<String>| v.as_deref().and_then(parse_memory_size);
        [
            ("MemoryHigh", size(&self.pane_memory_high)),
            ("MemoryMax", size(&self.pane_memory_max)),
        ]
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Standard,
    KillOnOom,
}

const OOM_KILL: &str = "--property=OOMPolicy=kill";

/// systemd-run arguments that place `program` in `unit`.
fn wrapper_args(unit: &str, description: &str, policy: &Policy, scope: Scope) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--user", "--scope", "--quiet"]
        .into_iter()
        .map(OsString::from)
        .collect();
    if matches!(scope, Scope::KillOnOom) {
        // Keep a failed unit until the chat host reads its Result. An MCP OOM
        // must also end the provider, even when it ignores SIGTERM.
        args.push(OOM_KILL.into());
    } else {
        args.push("--collect".into());
    }
    args.push(format!("--unit={unit}").into());
    args.push(format!("--description={description}").into());
    let limits = policy.limits();
    for (key, value) in limits {
        if let Some(value) = value {
            args.push("--property".into());
            args.push(format!("{key}={value}").into());
        }
    }
    if limits[1].1.is_some() {
        args.push("--property".into());
        args.push("MemorySwapMax=0".into());
    }
    args.push("--".into());
    args
}

fn detect(policy: &Policy, agent: bool) -> Result<Scope, &'static str> {
    if !cfg!(target_os = "linux") {
        return Err("not Linux");
    }
    if !policy.enabled() {
        return Err("disabled by process_isolation = off");
    }
    if flowmux_config::paths::is_flatpak_sandbox() {
        return Err("Flatpak sandbox");
    }
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").is_file() {
        return Err("pane isolation requires a unified cgroup v2 hierarchy");
    }
    // Ubuntu 22.04 rejects OOMPolicy on scopes. Probe before launching a
    // provider so the fallback can keep its limits without replaying a turn.
    if agent && probe(&[OOM_KILL]) {
        return Ok(Scope::KillOnOom);
    }
    probe(&[])
        .then_some(Scope::Standard)
        .ok_or("systemd-run --user --scope failed")
}

/// Decided once per terminal host, like GTK's startup probe.
pub(super) fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        detect(&Policy::load(), false)
            .inspect_err(|reason| eprintln!("Terminal process isolation unavailable: {reason}"))
            .is_ok()
    })
}

/// Enter the scope before the provider can fork. exec preserves the host's
/// stdio protocol, child PID and (for Cline) the existing process group.
#[cfg(target_os = "linux")]
pub(crate) fn exec_chat() -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::process::CommandExt;

    let mut args = std::env::args_os().skip(2);
    let key = args.next().context("missing chat scope")?;
    let program = args.next().context("missing chat program")?;
    let launch = if key == "host" {
        None
    } else {
        Some(
            key.to_str()
                .context("invalid chat scope")?
                .parse::<uuid::Uuid>()?,
        )
    };
    let policy = Policy::load();
    let mut cmd = if let Ok(scope) = detect(&policy, launch.is_some()) {
        let mut cmd = Command::new("systemd-run");
        // Since systemd 254, scope arguments can expand variables. Prompts
        // and file paths must always reach the provider literally.
        if Command::new("systemd-run")
            .arg("--help")
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("--expand-environment"))
        {
            cmd.arg("--expand-environment=no");
        }
        if let Some(launch) = launch {
            let unit = format!("flowmux-chat-{launch}.scope");
            cmd.args(wrapper_args(&unit, "Flowmux chat agent", &policy, scope));
        } else {
            let unit = format!("flowmux-chat-host-{}.scope", std::process::id());
            cmd.args(wrapper_args(
                &unit,
                "Flowmux chat host",
                &Policy::default(),
                scope,
            ));
        }
        cmd.arg(program);
        cmd
    } else {
        if let Some(score) = launch.and_then(|_| policy.oom_score()) {
            let _ = std::fs::write("/proc/self/oom_score_adj", score.to_string());
        }
        Command::new(program)
    };
    Err(cmd
        .env_remove("FLOWMUX_DESKTOP_OPTIONS")
        .args(args)
        .exec()
        .into())
}

fn probe(properties: &[&str]) -> bool {
    let Ok(mut child) = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect"])
        .args(properties)
        .args(["--", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Where the kernel counts OOM kills in a terminal's scope. systemd-run enters
/// the scope shortly after it starts.
pub(super) fn memory_events(
    surface: flowmux_core::SurfaceId,
    child: &mut std::process::Child,
) -> Option<PathBuf> {
    if !available() {
        return None;
    }
    for _ in 0..40 {
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", child.id())).ok()?;
        if let Some(path) = events_path(&cgroup, surface) {
            return Some(path);
        }
        if !matches!(child.try_wait(), Ok(None)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn events_path(cgroup: &str, surface: flowmux_core::SurfaceId) -> Option<PathBuf> {
    let path = cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .filter(|path| path.contains(&surface.to_string()))?;
    Some(Path::new("/sys/fs/cgroup").join(path).join("memory.events"))
}

/// Read right after the process exits: systemd removes an empty scope.
pub(super) fn oom_killed(events: &Path) -> bool {
    std::fs::read_to_string(events).is_ok_and(|text| {
        text.lines()
            .filter_map(|line| line.strip_prefix("oom_kill "))
            .any(|count| count.trim() != "0")
    })
}

/// The command for a terminal process, and the OOM score its child writes
/// before exec when it cannot be isolated.
pub(crate) fn command(surface: flowmux_core::SurfaceId, program: &OsStr) -> (Command, Option<i32>) {
    let policy = Policy::load();
    if !available() {
        return (
            Command::new(program),
            cfg!(target_os = "linux")
                .then(|| policy.oom_score())
                .flatten(),
        );
    }
    // A restarted tab can start before its previous scope has been collected.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unit = format!(
        "flowmux-desktop-{}-{surface}-{}.scope",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let mut cmd = Command::new("systemd-run");
    cmd.args(wrapper_args(
        &unit,
        &format!("Flowmux terminal {surface}"),
        &policy,
        Scope::Standard,
    ))
    .arg(program);
    (cmd, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oom_kills_are_read_from_the_terminals_own_scope() {
        let surface = flowmux_core::SurfaceId::new();
        let own = format!("0::/user.slice/app.slice/flowmux-desktop-1-{surface}-0.scope\n");
        assert_eq!(
            events_path(&own, surface),
            Some(PathBuf::from(format!(
                "/sys/fs/cgroup/user.slice/app.slice/flowmux-desktop-1-{surface}-0.scope/memory.events"
            )))
        );
        assert_eq!(events_path(&own, flowmux_core::SurfaceId::new()), None);
        let file = tempfile::NamedTempFile::new().unwrap();
        for (text, killed) in [
            ("oom 4\noom_kill 0\noom_group_kill 1\n", false),
            ("oom 4\noom_kill 2\noom_group_kill 0\n", true),
        ] {
            std::fs::write(file.path(), text).unwrap();
            assert_eq!(oom_killed(file.path()), killed);
        }
        assert!(!oom_killed(Path::new("/missing/memory.events")));
    }
    #[test]
    fn scope_arguments_follow_the_gtk_limits() {
        let policy: Policy = serde_json::from_value(serde_json::json!({
            "pane_memory_high": "512M",
            "pane_memory_max": "1G",
            "child_oom_score_adj": 5000,
            "zoom_percent": 100,
        }))
        .unwrap();
        let args = wrapper_args(
            "flowmux-desktop-1-x-0.scope",
            "Flowmux terminal x",
            &policy,
            Scope::Standard,
        );
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--unit=flowmux-desktop-1-x-0.scope",
                "--description=Flowmux terminal x",
                "--property",
                "MemoryHigh=536870912",
                "--property",
                "MemoryMax=1073741824",
                "--property",
                "MemorySwapMax=0",
                "--",
            ]
        );
        assert_eq!(policy.oom_score(), Some(1000));
        assert!(policy.enabled());
        let chat = wrapper_args(
            "chat.scope",
            "Flowmux chat agent",
            &policy,
            Scope::KillOnOom,
        );
        assert!(chat.iter().any(|a| a == "--property=OOMPolicy=kill"));
        assert!(!chat.iter().any(|a| a == "--collect"));
        assert!(chat.iter().any(|a| a == "MemoryMax=1073741824"));
        let plain = Policy::default();
        assert!(!wrapper_args("u", "d", &plain, Scope::Standard)
            .iter()
            .any(|a| a == "--property"));
        assert_eq!(plain.oom_score(), Some(500));
        let off: Policy = serde_json::from_value(serde_json::json!({
            "process_isolation": "off",
            "child_oom_score_adj": 0,
            "pane_memory_max": "lots",
        }))
        .unwrap();
        assert!(!off.enabled());
        assert_eq!(off.oom_score(), None);
        assert_eq!(off.limits()[1].1, None);
    }
}
