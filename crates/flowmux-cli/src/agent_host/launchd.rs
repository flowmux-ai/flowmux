// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, launchd-owned startup. No GUI child or automatic restart.

use anyhow::Context;
use std::path::Path;

fn socket_path(socket: &Path) -> anyhow::Result<&str> {
    anyhow::ensure!(socket.is_absolute(), "Agent Host socket must be absolute");
    anyhow::ensure!(
        socket.as_os_str().len() < 104,
        "Agent Host socket path is too long"
    );
    socket.to_str().context("Agent Host socket must be UTF-8")
}

fn job(socket: &Path, daemon: &Path) -> anyhow::Result<serde_json::Value> {
    use std::fmt::Write;

    let socket = socket_path(socket)?;
    let daemon = daemon.canonicalize()?;
    let daemon = daemon.to_str().context("Agent Host path must be UTF-8")?;
    let mut label = "com.flowmux.agent-host-".to_string();
    for byte in socket.as_bytes() {
        write!(label, "{byte:02x}")?;
    }
    let mut environment = serde_json::Map::new();
    for name in super::HOST_ENVIRONMENT_KEYS {
        if let Some(value) = std::env::var_os(name) {
            environment.insert(
                (*name).into(),
                value
                    .to_str()
                    .with_context(|| format!("{name} must be UTF-8 for launchd"))?
                    .into(),
            );
        }
    }
    Ok(serde_json::json!({
        "Label": label,
        "ProgramArguments": [daemon, "--agent-host", "--require-agent-host-protocol",
            &flowmux_ipc::agent_host::PROTOCOL_VERSION.to_string(), "--socket", socket],
        "EnvironmentVariables": environment,
        "WorkingDirectory": "/",
        "Umask": 63,
        "ProcessType": "Interactive",
        "RunAtLoad": true,
        "KeepAlive": false,
        // Empty Hosts retire immediately; explicit relaunch must not wait ten seconds.
        "ThrottleInterval": 0,
    }))
}

/// Only an exited job can be replaced. A queued or spawning job may already own a launch.
fn job_has_exited(print: &str) -> bool {
    print
        .lines()
        .find_map(|line| line.strip_prefix("\tstate = "))
        == Some("not running")
}

#[cfg(target_os = "macos")]
pub(super) async fn startup_lock(socket: &Path) -> anyhow::Result<std::fs::File> {
    socket_path(socket).map_err(super::LaunchNotStarted)?;
    let lock = flowmux_ipc::server::open_runtime_lock(&socket.with_extension("startup.lock"))?;
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    })
    .await
    .context("Timed out waiting for Agent Host startup")?
}

#[cfg(any(target_os = "macos", test))]
fn job_file(job: &serde_json::Value) -> anyhow::Result<tempfile::NamedTempFile> {
    // launchctl requires a regular, privately owned .plist file.
    let file = tempfile::Builder::new()
        .prefix("flowmux-agent-host-")
        .suffix(".plist")
        .tempfile()?;
    serde_json::to_writer(file.as_file(), job)?;
    Ok(file)
}

#[cfg(target_os = "macos")]
async fn output(command: &mut tokio::process::Command) -> anyhow::Result<std::process::Output> {
    command
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    tokio::time::timeout(std::time::Duration::from_secs(5), command.output())
        .await
        .context("Agent Host service startup timed out; no agent was launched")?
        .context("Cannot start Agent Host through launchd")
}

#[cfg(target_os = "macos")]
pub(super) async fn start(socket: &Path, daemon: &Path) -> anyhow::Result<std::process::Output> {
    let job = job(socket, daemon)?;
    let label = job["Label"].as_str().unwrap();
    let file = job_file(&job)?;
    let converted = output(
        tokio::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "xml1"])
            .arg(file.path()),
    )
    .await?;
    anyhow::ensure!(
        converted.status.success(),
        "Cannot encode Agent Host launchd job"
    );
    let domain = format!("gui/{}", unsafe { libc::getuid() });
    let target = format!("{domain}/{label}");
    let retained =
        output(tokio::process::Command::new("/bin/launchctl").args(["print", &target])).await?;
    if retained.status.success() {
        if !job_has_exited(&String::from_utf8_lossy(&retained.stdout)) {
            // The process may not have bound the socket yet.
            return Ok(retained);
        }
        // Refresh the daemon path and environment left by the previous launch.
        let removed =
            output(tokio::process::Command::new("/bin/launchctl").args(["bootout", &target]))
                .await?;
        anyhow::ensure!(
            removed.status.success(),
            "Cannot remove retired Agent Host job: {}",
            String::from_utf8_lossy(&removed.stderr).trim()
        );
    }
    let submitted = output(
        tokio::process::Command::new("/bin/launchctl")
            .arg("bootstrap")
            .arg(&domain)
            .arg(file.path()),
    )
    .await?;
    if submitted.status.success() || super::existing(socket).await?.is_some() {
        return Ok(submitted);
    }
    let mut restarted = output(
        tokio::process::Command::new("/bin/launchctl")
            .arg("kickstart")
            .arg(format!("{domain}/{label}")),
    )
    .await
    .with_context(|| {
        format!(
            "launchctl bootstrap failed ({}): {}",
            submitted.status,
            String::from_utf8_lossy(&submitted.stderr).trim()
        )
    })?;
    if !restarted.status.success() {
        restarted.stderr = format!(
            "launchctl bootstrap ({}): {}\nlaunchctl kickstart ({}): {}",
            submitted.status,
            String::from_utf8_lossy(&submitted.stderr).trim(),
            restarted.status,
            String::from_utf8_lossy(&restarted.stderr).trim()
        )
        .into_bytes();
    }
    Ok(restarted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicitly_exited_job_can_be_replaced() {
        assert!(job_has_exited("x = {\n\tstate = not running\n}"));
        for state in ["running", "spawn scheduled", "starting", ""] {
            assert!(!job_has_exited(&format!(
                "x = {{\n\tstate = {state}\n\t\tstate = not running\n}}"
            )));
        }
    }

    #[test]
    fn launchd_submission_file_has_private_permissions_and_plist_suffix() {
        use std::os::unix::fs::PermissionsExt;

        let value = job(Path::new("/tmp/agent-host.sock"), Path::new("/bin/sh")).unwrap();
        let file = job_file(&value).unwrap();
        assert_eq!(file.path().extension().unwrap(), "plist");
        assert!(!file
            .path()
            .file_name()
            .unwrap()
            .as_encoded_bytes()
            .starts_with(b"."));
        assert_eq!(
            file.as_file().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            serde_json::from_reader::<_, serde_json::Value>(file.reopen().unwrap()).unwrap(),
            value
        );
        let path = file.path().to_owned();
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn launchd_job_is_literal_private_and_does_not_restart_automatically() {
        let socket = Path::new("/tmp/한글 ' $HOME & <host>.sock");
        let value = job(socket, Path::new("/bin/sh")).unwrap();
        assert_eq!(
            value["ProgramArguments"][0],
            Path::new("/bin/sh")
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
        );
        let arguments = value["ProgramArguments"].as_array().unwrap();
        assert_eq!(arguments.last().unwrap(), socket.to_str().unwrap());
        assert_eq!(arguments[2], "--require-agent-host-protocol");
        assert_eq!(
            arguments[3],
            flowmux_ipc::agent_host::PROTOCOL_VERSION.to_string()
        );
        assert_eq!(value["RunAtLoad"], true);
        assert_eq!(value["KeepAlive"], false);
        assert_eq!(value["ThrottleInterval"], 0);
        assert_eq!(value["Umask"], 0o077);
        assert_eq!(value["WorkingDirectory"], "/");
        assert!(value["EnvironmentVariables"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| { super::super::HOST_ENVIRONMENT_KEYS.contains(&key.as_str()) }));
        assert_eq!(
            value["Label"],
            job(socket, Path::new("/bin/sh")).unwrap()["Label"]
        );
        assert_ne!(
            value["Label"],
            job(Path::new("/tmp/other.sock"), Path::new("/bin/sh")).unwrap()["Label"]
        );
        assert!(job(Path::new("relative.sock"), Path::new("/bin/sh")).is_err());
        assert!(job(
            Path::new(&format!("/{}", "a".repeat(104))),
            Path::new("/bin/sh")
        )
        .is_err());
    }
}
