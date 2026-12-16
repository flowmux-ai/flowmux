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
        // GTK used the same surface UUID without separators. Only select
        // the format here, never accept a command or session name from disk.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        gtk_tmux: bool,
    },
}

/// One OpenSSH connection per SSH workspace. Tabs and port forwards then
/// reuse its login, including a password or second factor. The socket lives
/// in a private, short directory. Windows OpenSSH has no multiplexing.
#[cfg(unix)]
pub fn control_path(workspace: flowmux_core::WorkspaceId) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    // SAFETY: geteuid is a read-only process credential query.
    let uid = unsafe { libc::geteuid() };
    let dir = PathBuf::from(format!("/tmp/flowmux-ssh-{uid}"));
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&dir);
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    (meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
        .then(|| dir.join(&workspace.to_string()[..13]))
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
                    gtk_tmux: false,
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

    /// `start` runs once before the login shell, as GTK's `ssh connect -- …`.
    pub fn args(
        &self,
        id: SurfaceId,
        control: Option<&std::path::Path>,
        start: &[String],
    ) -> Result<Vec<String>> {
        let target = self.target()?;
        ensure!(
            !start.iter().any(|arg| arg.contains('\0')),
            "SSH command contains a NUL byte"
        );
        let mut shell = start
            .iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        if !shell.is_empty() {
            shell.push_str("; ");
        }
        shell.push_str(r#"exec "${SHELL:-/bin/sh}" -l"#);
        let mut shared = Vec::new();
        if let Some(path) = control {
            let path = path
                .to_str()
                .ok_or_else(|| anyhow!("Invalid SSH control path"))?;
            // The first tab authenticates. The master stays in the background
            // for its other tabs and forwards, then exits a minute after the last.
            for option in [
                "ControlMaster=auto".to_owned(),
                format!("ControlPath={path}"),
                "ControlPersist=60".to_owned(),
            ] {
                shared.extend(["-o".into(), option]);
            }
        }
        let Self::Options {
            port,
            identity_file,
            config_file,
            cwd,
            tmux,
            gtk_tmux,
            ..
        } = self
        else {
            // Older layouts keep their original command line.
            return Ok(vec!["--".into(), target.destination()]);
        };
        let mut args = shared;
        for option in [
            // Detect a dead connection, as GTK's master does, instead of hanging.
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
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
                let suffix = if *gtk_tmux {
                    id.0.simple().to_string()
                } else {
                    id.to_string()
                };
                command.push_str(&format!("new-session -A -s flowmux-{suffix}"));
                if let Some(dir) = cwd {
                    command.push_str(&format!(" -c {}", shell_quote(dir)));
                }
                if !start.is_empty() {
                    command.push_str(&format!(" {}", shell_quote(&shell)));
                }
            } else {
                command.push_str(&shell);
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
    let args = config.args(id, None, &[]).unwrap();
    let last = args.last().unwrap();
    assert!(last.contains(&format!("flowmux-{id}")));
    let mut gtk = serde_json::to_value(&config).unwrap();
    gtk["gtk_tmux"] = true.into();
    let gtk: Connection = serde_json::from_value(gtk).unwrap();
    assert!(gtk
        .args(id, None, &[])
        .unwrap()
        .last()
        .unwrap()
        .contains(&format!("flowmux-{}", id.0.simple())));
    assert!(last.starts_with(&format!("cd {} || exit; ", shell_quote("/a'b"))));
    assert!(args.ends_with(
        &["-p", "2222", "-i", "a b", "-F", "cfg", "-tt", "--", "me@::1", last].map(String::from)
    ));
    let restored: Connection =
        serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
    assert_eq!(restored.args(id, None, &[]).unwrap(), args);
    assert_ne!(restored.args(SurfaceId::new(), None, &[]).unwrap(), args);
    let shared = restored
        .args(
            id,
            Some(std::path::Path::new("/tmp/flowmux-ssh-1/abc")),
            &[],
        )
        .unwrap();
    assert_eq!(
        &shared[..6],
        [
            "-o",
            "ControlMaster=auto",
            "-o",
            "ControlPath=/tmp/flowmux-ssh-1/abc",
            "-o",
            "ControlPersist=60"
        ]
    );
    assert!(shared.ends_with(&args));
    assert!(args.windows(4).any(|w| w
        == [
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3"
        ]));
    for invalid in [
        r#"{"host":"-bad"}"#,
        r#"{"host":"ok","port":0}"#,
        r#"{"host":"ok","cwd":"relative"}"#,
        r#"{"host":"ok","config_file":"a\nb"}"#,
    ] {
        assert!(serde_json::from_str::<Connection>(invalid)
            .unwrap()
            .args(id, None, &[])
            .is_err());
    }
}

#[test]
fn initial_command_runs_quoted_before_the_login_shell() {
    let id = SurfaceId::new();
    let command = ["echo".to_owned(), "it's here".to_owned()];
    let plain: Connection = serde_json::from_str(r#"{"host":"ok"}"#).unwrap();
    let last = plain.args(id, None, &command).unwrap().pop().unwrap();
    assert!(last.ends_with(r#"'echo' 'it'\''s here'; exec "${SHELL:-/bin/sh}" -l"#));
    let tmux: Connection = serde_json::from_str(r#"{"host":"ok","tmux":true}"#).unwrap();
    let last = tmux.args(id, None, &command).unwrap().pop().unwrap();
    assert!(last.ends_with(&format!(
        "new-session -A -s flowmux-{id} {}",
        shell_quote(r#"'echo' 'it'\''s here'; exec "${SHELL:-/bin/sh}" -l"#)
    )));
    assert!(plain.args(id, None, &["a\0b".to_owned()]).is_err());
    // Without a start command tmux keeps its default shell.
    let last = tmux.args(id, None, &[]).unwrap().pop().unwrap();
    assert!(last.ends_with(&format!("new-session -A -s flowmux-{id}")));
}
