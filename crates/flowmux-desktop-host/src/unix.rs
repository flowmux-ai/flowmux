// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use nix::pty::{openpty, Winsize};
use std::os::unix::{io::AsRawFd, process::CommandExt};
#[path = "scope.rs"]
pub(super) mod scope;

// Bash 3.2 on macOS sign-extends non-ASCII bytes. Keep the low two hex digits.
pub(crate) const BASH_PROMPT: &str = r#"if [ -n "${FLOWMUX_PTY_PATH_PREFIX:-}" ]; then case "$PATH" in "$FLOWMUX_PTY_PATH_PREFIX":*) ;; *) export PATH="$FLOWMUX_PTY_PATH_PREFIX:$PATH" ;; esac; fi; ( LC_ALL=C; p=; for ((i=0;i<${#PWD};i++)); do c=${PWD:i:1}; case "$c" in [a-zA-Z0-9/._~-]) p+=$c;; *) printf -v h '%02X' "'$c"; p+=%${h: -2};; esac; done; printf '\033]7;file://%s\007\033]133;A\007' "$p" )"#;

pub fn transport() -> Result<(io::Stdin, io::Stdout)> {
    Ok((io::stdin(), io::stdout()))
}
pub struct Process {
    master: File,
    pid: i32,
}
impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the child is its own session and process group leader.
        unsafe {
            libc::kill(-self.pid, libc::SIGHUP);
        }
    }
}
fn size(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_col: cols,
        ws_row: rows,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}
impl Process {
    pub fn foreground_raw(&self, pid: u32) -> bool {
        use nix::sys::termios::{tcgetattr, LocalFlags};
        use nix::unistd::{getpgid, tcgetpgrp, Pid};
        let Ok(group) = getpgid(Some(Pid::from_raw(pid as i32))) else {
            return false;
        };
        tcgetpgrp(&self.master) == Ok(group)
            && tcgetattr(&self.master).is_ok_and(|mode| {
                !mode
                    .local_flags
                    .intersects(LocalFlags::ICANON | LocalFlags::ECHO)
            })
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        // SAFETY: master is an open PTY and the size lives through ioctl.
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size(cols, rows)) } < 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}
/// Finder starts apps with launchd's short PATH. Add the folders GTK added,
/// after the user's own entries.
fn add_finder_path(path: &mut Vec<PathBuf>, home: Option<&std::path::Path>) {
    let user = [".local/bin", ".cargo/bin"];
    let system = [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ];
    for dir in home
        .into_iter()
        .flat_map(|home| user.map(|dir| home.join(dir)))
        .chain(system.map(PathBuf::from))
    {
        if !path.contains(&dir) {
            path.push(dir);
        }
    }
}
/// Folders that only an interactive shell adds to PATH. team-check.cjs reports
/// an agent found here as installed.
fn agent_dir(home: &std::path::Path, program: &str) -> Option<PathBuf> {
    let has = |dir: &std::path::Path, name: &str| worker::executable(&dir.join(name));
    let mut dirs = Vec::new();
    for (root, bin) in [
        (".nvm/versions/node", "bin"),
        (".local/share/fnm/node-versions", "installation/bin"),
    ] {
        let mut versions = std::fs::read_dir(home.join(root))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let version = name.to_str()?.strip_prefix('v')?.split('.');
                let version: Vec<u32> = version.map(|n| n.parse().ok()).collect::<Option<_>>()?;
                Some((version, entry.path().join(bin)))
            })
            .collect::<Vec<_>>();
        versions.sort();
        let dir = versions.into_iter().rev().map(|(_, dir)| dir);
        dirs.extend(dir.filter(|dir| has(dir, "node")));
    }
    let shims = [
        ".local/bin",
        ".volta/bin",
        ".asdf/shims",
        ".local/share/mise/shims",
        ".local/share/pnpm",
        ".bun/bin",
    ];
    dirs.extend(shims.map(|dir| home.join(dir)));
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.into_iter().find(|dir| has(dir, program))
}
/// What GTK told the user about a process that a signal ended.
fn exit_cause(signal: Option<i32>, oom: bool, pressure: Option<u32>) -> Option<&'static str> {
    let signal = signal?;
    if oom {
        Some("oom")
    } else {
        (signal == libc::SIGKILL && pressure.is_some_and(|level| level >= 2)).then_some("pressure")
    }
}
#[cfg(target_os = "macos")]
fn memory_pressure() -> Option<u32> {
    let mut level: u32 = 0;
    let mut len = std::mem::size_of_val(&level);
    // SAFETY: the output buffer and length match the sysctl's uint32_t value.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&mut level as *mut u32).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0).then_some(level)
}
#[cfg(not(target_os = "macos"))]
fn memory_pressure() -> Option<u32> {
    None
}
pub fn spawn(ctx: &Launch) -> Result<Spawned> {
    let pair = openpty(
        Some(&size(
            offline::Size::INITIAL.cols,
            offline::Size::INITIAL.rows,
        )),
        None,
    )?;
    let master = File::from(pair.master);
    let slave = File::from(pair.slave);
    for f in [&master, &slave] {
        use nix::fcntl::{fcntl, FcntlArg, FdFlag};
        fcntl(f.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    }
    let shell = ctx
        .shell
        .as_ref()
        .map(|p| p.as_os_str().to_owned())
        .or_else(|| std::env::var_os("FLOWMUX_DESKTOP_SHELL"))
        .or_else(|| std::env::var_os("SHELL"))
        .unwrap_or_else(|| "/bin/sh".into());
    let mut oom_score = None;
    let mut new = |program: &std::ffi::OsStr| {
        let (c, score) = scope::command(ctx.id, program);
        oom_score = score;
        c
    };
    let mut cmd = if let Some(program) = &ctx.program {
        if ctx.resume {
            // Keep a usable terminal after the agent exits or is unavailable.
            // Only a fixed script goes to -c, all arguments stay separate.
            let mut c = new(&shell);
            let name = std::path::Path::new(&shell)
                .file_name()
                .and_then(|s| s.to_str());
            ensure!(
                matches!(name, Some("sh" | "bash" | "dash" | "zsh" | "ksh" | "fish")),
                "Shell does not support agent restore"
            );
            // Pass every argument: Cline's resume form ends with --tui.
            let script = if name == Some("fish") {
                r#"$argv[2..-1]; exec "$argv[1]" -l"#
            } else {
                r#""$@"; exec "$0" -l"#
            };
            c.arg("-ic")
                .arg(script)
                .arg(&shell)
                .arg(program)
                .args(&ctx.args);
            c
        } else if program.starts_with("ssh:") {
            let mut c = new("ssh".as_ref());
            c.args(&ctx.args);
            c
        } else {
            let mut c = new(program.as_ref());
            c.args(&ctx.args);
            c
        }
    } else {
        let mut c = new(&shell);
        c.arg("-l");
        if std::path::Path::new(&shell)
            .file_name()
            .is_some_and(|s| s == "bash")
        {
            c.env("PROMPT_COMMAND", BASH_PROMPT);
        }
        c
    };
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FLOWMUX_") {
            cmd.env_remove(k);
        }
    }
    if std::env::var("TERM").is_ok_and(|v| v == "dumb") {
        cmd.env_remove("NO_COLOR");
    }
    // A GTK installation on PATH must not take over commands in a packaged
    // desktop PTY. Bash login scripts can reorder PATH before the first prompt.
    let mut prefix = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("cli")))
        .filter(|dir| dir.join("flowmux").is_file() && dir.join("flowmuxctl").is_file())
    {
        cmd.env("FLOWMUX_BUNDLED_CLI_PATH", dir.join("flowmuxctl"));
        prefix.push(dir);
    }
    if let Some(shim) = flowmux_config::paths::agent_shim_dir()
        .filter(|p| p.is_absolute() && p.join("tmux").is_file())
    {
        cmd.env("FLOWMUX_AGENT_SHIM_DIR", &shim);
        prefix.push(shim);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut path =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()))
            .filter(|p| !prefix.contains(p))
            .collect::<Vec<_>>();
    if cfg!(target_os = "macos") {
        add_finder_path(&mut path, home.as_deref());
        let unset = |key| std::env::var_os(key).is_none_or(|value| value.is_empty());
        if ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().all(unset) {
            cmd.env("LANG", "en_US.UTF-8")
                .env("LC_CTYPE", "en_US.UTF-8");
        }
    }
    if let (Some(home), Some(program)) = (&home, &ctx.program) {
        let named = !program.contains(['/', ':']);
        if named
            && !path
                .iter()
                .any(|dir| worker::executable(&dir.join(program)))
        {
            path.extend(agent_dir(home, program));
        }
    }
    if !prefix.is_empty() {
        cmd.env("FLOWMUX_PTY_PATH_PREFIX", std::env::join_paths(&prefix)?);
    }
    cmd.env("PATH", std::env::join_paths(prefix.iter().chain(&path))?);
    if std::env::var_os("FLOWMUX_TMUX_SHIM").as_deref() == Some("0".as_ref()) {
        cmd.env("FLOWMUX_TMUX_SHIM", "0");
    }
    if let Some(storage) = &ctx.storage {
        for key in std::env::vars_os().map(|(key, _)| key) {
            if key.to_str().is_some_and(|name| storage.clears(name)) {
                cmd.env_remove(key);
            }
        }
        cmd.envs(&storage.environment).args(&storage.arguments);
    }
    cmd.envs(ctx.vars())
        .current_dir(&ctx.cwd)
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    if ctx.args.first().is_some_and(|arg| arg == "agent-relay") {
        // A relay connects to the local Agent Host, never the desktop CLI socket.
        cmd.env_remove("FLOWMUX_SOCKET_PATH");
        if let Some(runtime) = std::env::var_os("FLOWMUX_RUNTIME_DIR") {
            cmd.env("FLOWMUX_RUNTIME_DIR", runtime);
        }
    }
    // Prepared before fork: the child may not allocate.
    let oom_score = oom_score.map(|v| std::ffi::CString::new(v.to_string()).unwrap_or_default());
    // SAFETY: only async-signal-safe operations between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            // GTK's fallback when the terminal cannot get its own scope. Errors are ignored.
            if let Some(value) = &oom_score {
                let fd = libc::open(c"/proc/self/oom_score_adj".as_ptr(), libc::O_WRONLY);
                if fd >= 0 {
                    let bytes = value.as_bytes();
                    libc::write(fd, bytes.as_ptr().cast(), bytes.len());
                    libc::close(fd);
                }
            }
            Ok(())
        });
    }
    let reader = Box::new(master.try_clone()?);
    let writer = Box::new(master.try_clone()?);
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let id = ctx.id;
    Ok(Spawned {
        reader,
        writer,
        pid,
        process: Process {
            master,
            pid: pid as i32,
        },
        wait: Box::new(move || {
            use std::os::unix::process::ExitStatusExt;
            let events = scope::memory_events(id, &mut child);
            child.wait().map_or(Exit::default(), |s| Exit {
                code: s.code(),
                signal: s.signal(),
                cause: exit_cause(
                    s.signal(),
                    events.is_some_and(|file| scope::oom_killed(&file)),
                    memory_pressure(),
                ),
            })
        }),
    })
}

#[cfg(test)]
mod spawn_tests {
    use super::*;

    fn launch(dir: &std::path::Path, shell: Option<&str>, program: &str, args: &[&str]) -> Launch {
        Launch {
            storage: None,
            team_agent: false,
            resume: shell.is_some(),
            args: args.iter().map(|a| a.to_string()).collect(),
            shell: shell.map(PathBuf::from),
            program: Some(program.into()),
            workspace: WorkspaceId::new(),
            pane: PaneId::new(),
            id: SurfaceId::new(),
            cwd: dir.to_owned(),
        }
    }
    fn output(dir: &std::path::Path, spawned: Spawned) -> String {
        let file = dir.join("out.txt");
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(&file) {
                if text.ends_with("done\n") {
                    // SAFETY: the test owns this child's process group.
                    unsafe { libc::kill(-(spawned.pid as i32), libc::SIGKILL) };
                    // Close the unread PTY so the shell's exit does not wait to drain it.
                    let Spawned {
                        wait,
                        reader,
                        writer,
                        process,
                        ..
                    } = spawned;
                    drop((reader, writer, process));
                    wait();
                    return text;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("child wrote no output");
    }

    #[test]
    fn resume_shells_pass_every_provider_argument() {
        for shell in ["/bin/sh", "/bin/bash", "/usr/bin/fish"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let agent = dir.path().join("agent");
            std::fs::write(
                &agent,
                "#!/bin/sh\nprintf '%s|' \"$@\" > out.txt\necho done >> out.txt\n",
            )
            .unwrap();
            std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            let ctx = launch(
                dir.path(),
                Some(shell),
                agent.to_str().unwrap(),
                &["--id", "17_abc", "--tui"],
            );
            let text = output(dir.path(), spawn(&ctx).unwrap());
            assert_eq!(text, "--id|17_abc|--tui|done\n", "{shell}");
        }
    }

    #[test]
    fn finder_folders_follow_the_users_path() {
        let mut path = ["/custom", "/usr/bin"].map(PathBuf::from).to_vec();
        add_finder_path(&mut path, Some("/home/me".as_ref()));
        assert_eq!(
            path[..5],
            [
                "/custom",
                "/usr/bin",
                "/home/me/.local/bin",
                "/home/me/.cargo/bin",
                "/opt/homebrew/bin"
            ]
            .map(PathBuf::from)
        );
        assert_eq!(
            path.iter()
                .filter(|dir| *dir == &PathBuf::from("/usr/bin"))
                .count(),
            1
        );
    }

    #[test]
    fn memory_evidence_names_only_a_signal_exit() {
        assert_eq!(exit_cause(None, true, Some(4)), None);
        assert_eq!(exit_cause(Some(libc::SIGTERM), true, None), Some("oom"));
        assert_eq!(
            exit_cause(Some(libc::SIGKILL), false, Some(2)),
            Some("pressure")
        );
        assert_eq!(exit_cause(Some(libc::SIGKILL), false, Some(1)), None);
        assert_eq!(exit_cause(Some(libc::SIGSEGV), false, Some(4)), None);
    }

    // GTK's process_isolation: a systemd user scope when available, otherwise
    // the child OOM score as GTK's fallback.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_terminals_get_a_scope_or_the_oom_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = launch(
            dir.path(),
            None,
            "/bin/sh",
            &[
                "-c",
                "cat /proc/self/cgroup /proc/self/oom_score_adj > out.txt; echo done >> out.txt; sleep 30",
            ],
        );
        let text = output(dir.path(), spawn(&ctx).unwrap());
        let scoped = text.contains("/flowmux-desktop-");
        assert_eq!(scoped, scope::available(), "{text}");
        // A scoped child keeps the score it inherited; only the fallback writes one.
        let inherited = std::fs::read_to_string("/proc/self/oom_score_adj").unwrap();
        let score = if scoped { inherited.trim() } else { "500" };
        assert!(text.lines().any(|line| line == score), "{text}");
    }
}
