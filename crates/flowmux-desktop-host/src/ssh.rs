// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use flowmux_core::{
    ssh::{shell_quote, validate_remote_cwd},
    SshTarget,
};

// The OSC may span PTY reads. Keep just a prefix length, never login output.
pub struct Login {
    prefix: Vec<u8>,
    matched: usize,
}
impl Login {
    pub fn new(id: SurfaceId) -> Self {
        Self {
            prefix: format!("\x1b]633;FlowmuxConnected;{id}").into_bytes(),
            matched: 0,
        }
    }
    pub fn read(&mut self, bytes: &[u8]) -> bool {
        for &byte in bytes {
            if self.prefix[self.matched] == byte {
                self.matched += 1;
                if self.matched == self.prefix.len() {
                    self.matched = 0;
                    return true;
                }
            } else {
                self.matched = usize::from(byte == self.prefix[0]);
            }
        }
        false
    }
}

// Older layouts store only a destination. Never start a saved connection on load.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Connection {
    Alias(String),
    Options {
        host: String,
        port: Option<u16>,
        identity_file: Option<PathBuf>,
        config_file: Option<PathBuf>,
        cwd: Option<String>,
        #[serde(default)]
        tmux: bool,
    },
}

impl Connection {
    pub fn set_directory(&mut self, path: PathBuf) -> Result<()> {
        let dir = path
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow!("Invalid remote directory"))?;
        validate_remote_cwd(Some(&dir)).map_err(anyhow::Error::msg)?;
        match self {
            Self::Alias(host) => {
                *self = Self::Options {
                    host: host.clone(),
                    port: None,
                    identity_file: None,
                    config_file: None,
                    cwd: Some(dir),
                    tmux: false,
                }
            }
            Self::Options { cwd, .. } => *cwd = Some(dir),
        }
        Ok(())
    }

    pub fn host(&self) -> &str {
        match self {
            Self::Alias(host) | Self::Options { host, .. } => host,
        }
    }

    pub fn target(&self) -> Result<SshTarget> {
        ensure!(self.host().len() <= 255, "SSH destination is too long");
        let mut target = SshTarget::parse(self.host()).map_err(anyhow::Error::msg)?;
        if let Self::Options {
            port,
            identity_file,
            config_file,
            cwd,
            ..
        } = self
        {
            target.port = *port;
            target.identity_file.clone_from(identity_file);
            target.config_file.clone_from(config_file);
            target.validate().map_err(anyhow::Error::msg)?;
            validate_remote_cwd(cwd.as_deref()).map_err(anyhow::Error::msg)?;
        }
        Ok(target)
    }

    pub fn args(&self, id: SurfaceId) -> Result<Vec<String>> {
        let target = self.target()?;
        let Self::Options {
            port,
            identity_file,
            config_file,
            cwd,
            tmux,
            ..
        } = self
        else {
            return Ok(vec!["--".into(), target.destination()]);
        };
        let mut args = Vec::new();
        for option in [
            "ForwardAgent=no",
            "ForwardX11=no",
            "PermitLocalCommand=no",
            "ClearAllForwardings=yes",
        ] {
            args.extend(["-o".into(), option.into()]);
        }
        if let Some(p) = port {
            args.extend(["-p".into(), p.to_string()]);
        }
        for (flag, path) in [("-i", identity_file), ("-F", config_file)] {
            if let Some(path) = path {
                args.extend([flag.into(), path.to_string_lossy().into_owned()]);
            }
        }
        args.push("-tt".into());
        args.extend(["--".into(), target.destination()]);
        {
            let mut command = cwd
                .as_ref()
                .map(|dir| format!("cd {} || exit; ", shell_quote(dir)))
                .unwrap_or_default();
            // Distinguish a running OpenSSH prompt from a successful login.
            command.push_str(&format!(r"printf '\033]633;FlowmuxConnected;{id}\007'; "));
            if *tmux {
                // Stable across explicit reconnects, distinct even for two tabs on one host.
                // ConPTY can deliver xterm device-attribute replies to the first
                // shell prompt. Use a non-XT client entry and supply RGB explicitly.
                // Leave the user's tmux server and the inner shell's TERM alone.
                if cfg!(windows) {
                    command.push_str("if tmux -T RGB -V >/dev/null 2>&1 && infocmp screen-256color >/dev/null 2>&1; then export TERM=screen-256color; set -- -T RGB,focus,title,ccolour,cstyle; else set --; fi; ");
                    command.push_str(r#"exec tmux -u "$@" "#);
                } else {
                    command.push_str("exec tmux -u ");
                }
                command.push_str(&format!("new-session -A -s flowmux-{id}"));
                if let Some(dir) = cwd {
                    command.push_str(&format!(" -c {}", shell_quote(dir)));
                }
            } else {
                command.push_str(r#"exec "${SHELL:-/bin/sh}" -l"#);
            }
            args.push(command);
        }
        Ok(args)
    }
}

#[test]
fn split_ssh_login_signal_only_matches_its_own_terminal() {
    let id = SurfaceId::new();
    let mut marker = Login::new(id);
    assert!(!marker.read(format!("\x1b]633;FlowmuxConnected;{}\x07", SurfaceId::new()).as_bytes()));
    assert!(!marker.read(b"Password: \x1b\x1b]63"));
    assert!(marker.read(format!("3;FlowmuxConnected;{id}\x07").as_bytes()));
}

#[test]
fn saved_connections_validate_arguments_and_preserve_tmux_identity() {
    let id = SurfaceId::new();
    let config: Connection = serde_json::from_str(r#"{"host":"me@[::1]","port":2222,"identity_file":"a b","config_file":"cfg","cwd":"/a'b","tmux":true}"#).unwrap();
    let args = config.args(id).unwrap();
    let last = args.last().unwrap();
    assert!(last.contains(&format!("flowmux-{id}")));
    assert!(last.starts_with(&format!("cd {} || exit; ", shell_quote("/a'b"))));
    assert!(args.ends_with(
        &["-p", "2222", "-i", "a b", "-F", "cfg", "-tt", "--", "me@::1", last].map(String::from)
    ));
    let restored: Connection =
        serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
    assert_eq!(restored.args(id).unwrap(), args);
    assert_ne!(restored.args(SurfaceId::new()).unwrap(), args);
    for invalid in [
        r#"{"host":"-bad"}"#,
        r#"{"host":"ok","port":0}"#,
        r#"{"host":"ok","cwd":"relative"}"#,
        r#"{"host":"ok","config_file":"a\nb"}"#,
    ] {
        assert!(serde_json::from_str::<Connection>(invalid)
            .unwrap()
            .args(id)
            .is_err());
    }
}
