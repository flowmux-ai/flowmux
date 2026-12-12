// SPDX-License-Identifier: GPL-3.0-or-later
// Compare effective provider homes without sending home paths in hook packets.
pub fn for_agent(agent: &str) -> String {
    use sha2::{Digest, Sha256};
    let vars: &[&str] = match agent {
        "claude" => &["CLAUDE_CONFIG_DIR"],
        "codex" => &["CODEX_HOME"],
        _ => &[
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
        ],
    };
    let mut hash = Sha256::new();
    for key in ["HOME", "USERPROFILE"].iter().chain(vars) {
        if let Some(value) = std::env::var_os(key) {
            hash.update(key.as_bytes());
            hash.update(value.as_encoded_bytes());
        }
        hash.update([0]);
    }
    format!("{:x}", hash.finalize())
}
