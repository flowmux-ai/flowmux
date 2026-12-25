// SPDX-License-Identifier: GPL-3.0-or-later
//! An agent's sandbox can make the log directory read-only. The CLI still runs.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

fn run(home: &std::path::Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_flowmuxctl"))
        .args(["theme", "path"])
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .output()
        .unwrap()
}

fn find_logs(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.ends_with("flowmux/logs") {
            Some(path)
        } else {
            path.is_dir().then(|| find_logs(&path)).flatten()
        }
    })
}

#[test]
fn a_read_only_log_directory_does_not_stop_the_cli() {
    let home = tempfile::tempdir().unwrap();
    assert!(run(home.path()).status.success());
    let logs = find_logs(home.path()).expect("the first run creates the log directory");
    for entry in std::fs::read_dir(&logs).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o555)).unwrap();
    let output = run(home.path());
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not write logs"));
}
