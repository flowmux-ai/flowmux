// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolate blocking keyring calls from the PTY event loop. No fallback files.
use super::*;
use sha2::{Digest, Sha256};

const LIMIT: usize = 64 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    name: Option<String>,
    ssh: ssh::Connection,
}

fn canonical(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(bytes.len() <= LIMIT, "Invalid SSH history");
    let saved: Saved = serde_json::from_slice(bytes)?;
    saved.ssh.target()?;
    ensure!(
        saved
            .name
            .as_ref()
            .is_none_or(|n| n.len() <= 1024 && !n.contains('\0')),
        "Invalid workspace name"
    );
    let value = serde_json::to_vec(&saved)?;
    ensure!(value.len() <= LIMIT, "Invalid SSH history");
    Ok(value)
}

pub fn run() -> Result<()> {
    let profile = std::env::args_os()
        .nth(2)
        .ok_or_else(|| anyhow!("Missing profile"))?;
    let key = format!("{:x}", Sha256::digest(profile.as_encoded_bytes()));
    let entry = keyring::Entry::new("com.flowmux.Desktop.ssh-history.v1", &key)?;
    let mut data = Vec::new();
    io::stdin().take(LIMIT as u64 + 1).read_to_end(&mut data)?;
    if data.is_empty() {
        match entry.get_secret() {
            Ok(bytes) => io::stdout().write_all(&canonical(&bytes)?)?,
            Err(keyring::Error::NoEntry) => (),
            Err(e) => return Err(e.into()),
        }
    } else {
        entry.set_secret(&canonical(&data)?)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires an unlocked OS credential store"]
fn temporary_keyring_round_trip() {
    let key = uuid::Uuid::new_v4().to_string();
    let entry = keyring::Entry::new("com.flowmux.Desktop.test.ssh-history", &key).unwrap();
    assert!(matches!(entry.get_secret(), Err(keyring::Error::NoEntry)));
    let value = canonical(
        r#"{"name":"개발","ssh":{"host":"fixture","port":2222,"cwd":"/team","tmux":true}}"#
            .as_bytes(),
    )
    .unwrap();
    entry.set_secret(&value).unwrap();
    let stored = entry.get_secret();
    entry.delete_credential().unwrap();
    assert_eq!(stored.unwrap(), value);
    assert!(matches!(entry.get_secret(), Err(keyring::Error::NoEntry)));
}
#[test]
fn only_connection_fields_enter_history() {
    let bytes = br#"{"ssh":{"host":"alice@host","cwd":"/work","tmux":true,"forwards":[123],"command":"ignored"}}"#;
    let clean = String::from_utf8(canonical(bytes).unwrap()).unwrap();
    assert!(!clean.contains("ignored") && !clean.contains("forwards"));
    for invalid in [
        r#"{"ssh":{"host":"-option"}}"#,
        r#"{"ssh":{"host":"ok","cwd":"relative"}}"#,
        r#"{"name":"a\u0000","ssh":"ok"}"#,
    ] {
        assert!(canonical(invalid.as_bytes()).is_err());
    }
    assert!(canonical(&vec![0; LIMIT + 1]).is_err());
}
