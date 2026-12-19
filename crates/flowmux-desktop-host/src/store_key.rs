// SPDX-License-Identifier: GPL-3.0-or-later
// Compare effective provider homes without sending home paths in hook packets.
use std::ffi::OsString;

fn vars(agent: &str) -> Vec<&'static str> {
    let homes: &[&str] = match agent {
        "claude" => &["CLAUDE_CONFIG_DIR"],
        "codex" => &["CODEX_HOME"],
        "gemini" => &["GEMINI_CLI_HOME"],
        "cline" => &[
            "CLINE_DIR",
            "CLINE_DATA_DIR",
            "CLINE_DB_DATA_DIR",
            "CLINE_SESSION_DATA_DIR",
        ],
        "antigravity" | "agy" => &[],
        _ => &[
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
        ],
    };
    ["HOME", "USERPROFILE"]
        .iter()
        .chain(homes)
        .copied()
        .collect()
}

fn hash(agent: &str, get: impl Fn(&str) -> Option<OsString>) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for key in vars(agent) {
        // An empty value counts as unset; process readers cannot tell them apart.
        if let Some(value) = get(key).filter(|v| !v.is_empty()) {
            hash.update(key.as_bytes());
            hash.update(value.as_encoded_bytes());
        }
        hash.update([0]);
    }
    format!("{:x}", hash.finalize())
}

pub fn for_agent(agent: &str) -> String {
    hash(agent, |key| std::env::var_os(key))
}

/// The native CLI's hooks carry no store. Read the provider's own launch
/// environment instead; `None` leaves the session unsaved.
#[cfg(unix)]
#[allow(dead_code)] // flowmux-desktop-ctl shares this file.
pub fn for_process(agent: &str, pid: u32) -> Option<String> {
    let keys = vars(agent);
    #[cfg(target_os = "macos")]
    let env = flowmux_procmon::process_environment(pid, &keys).ok()?;
    #[cfg(not(target_os = "macos"))]
    let env = {
        use std::os::unix::ffi::OsStrExt;
        let bytes = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        // During exec /proc may briefly return an empty block. No store
        // identity is safer than hashing it as the default account.
        if bytes.is_empty() {
            return None;
        }
        let mut env = std::collections::BTreeMap::new();
        for entry in bytes.split(|b| *b == 0) {
            let Some(i) = entry.iter().position(|b| *b == b'=') else {
                continue;
            };
            if let Some(key) = keys.iter().find(|k| k.as_bytes() == &entry[..i]) {
                env.entry(key.to_string())
                    .or_insert_with(|| std::ffi::OsStr::from_bytes(&entry[i + 1..]).to_owned());
            }
        }
        env
    };
    Some(hash(agent, |key| env.get(key).map(OsString::from)))
}

#[cfg(test)]
#[test]
fn a_read_environment_hashes_like_the_host_and_empty_counts_as_unset() {
    let host = |key: &str| (key == "HOME").then(|| OsString::from("/home/u"));
    let read = std::collections::BTreeMap::from([("HOME", "/home/u"), ("CODEX_HOME", "")]);
    let read = |key: &str| read.get(key).map(OsString::from);
    assert_eq!(hash("codex", host), hash("codex", read));
    assert_ne!(
        hash("codex", host),
        hash("codex", |key| host(key)
            .or_else(|| Some("/elsewhere".into())))
    );
    // macOS hides a platform binary's environment, so only Linux reads the child.
    #[cfg(target_os = "linux")]
    for (home, same) in [(None, true), (Some("/elsewhere"), false)] {
        use std::io::Read;
        use std::process::Stdio;
        // Wait for exec to finish before reading the initial environment.
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", "printf r; read -r done"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .env_remove("CODEX_HOME");
        if let Some(h) = home {
            c.env("CODEX_HOME", h);
        }
        let mut child = c.spawn().unwrap();
        child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
        let derived = for_process("codex", child.id());
        let _ = child.kill();
        let _ = child.wait();
        let expected = hash("codex", |k| {
            (k != "CODEX_HOME").then(|| std::env::var_os(k)).flatten()
        });
        assert_eq!(
            derived.as_deref() == Some(expected.as_str()),
            same,
            "{home:?}"
        );
    }
}
