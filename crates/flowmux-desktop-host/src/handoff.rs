// SPDX-License-Identifier: GPL-3.0-or-later
//! A hosted view is a new PTY running a relay. The source still owns the
//! execution and accepts input until the relay acknowledges its first frame.
use super::*;
use flowmux_core::{AgentViewBinding, SurfaceKind};
use flowmux_ipc::agent_host::{ClientRole, HostClient, HostRequest, HostResponse, ProcessState};

// Share the existing IPC runtime. Looking at the sidebar must never start a
// host, create a terminal or launch a CLI process on a polling interval.
pub async fn snapshot() -> Result<serde_json::Value> {
    let socket = flowmux_config::paths::agent_host_socket();
    if !socket.try_exists()? {
        return Ok(serde_json::json!([]));
    }
    let response = tokio::time::timeout(std::time::Duration::from_secs(4), async {
        let client = HostClient::connect(&socket, ClientRole::Observer).await?;
        client.call(HostRequest::List).await
    })
    .await??;
    let HostResponse::List {
        agents,
        terminals,
        notifications,
        ..
    } = response
    else {
        anyhow::bail!("Unexpected Agent Host response");
    };
    Ok(serde_json::Value::Array(
        agents
            .into_iter()
            .chain(terminals)
            .filter(|a| matches!(a.state, ProcessState::Running | ProcessState::Stopping))
            .map(|a| {
                serde_json::json!({
                    "instance":a.instance, "epoch":a.epoch, "provider":a.provider,
                    "label":a.label, "cwd":a.cwd, "state":a.state, "shell":a.shell,
                    // The provider exited while its descendants keep the execution alive.
                    "presence":a.presence.map(|p| serde_json::json!({"provider":p.name,
                        "detail":native::display_text(p.status_text()),"sessionId":p.session_id,
                        "status":a.exit_status.is_none().then(|| p.display_presence().public_status()),
                        "outcome":p.display_presence().turn_outcome})),
                    "notices":notifications.iter()
                        .filter(|n| n.instance == a.instance && n.epoch == a.epoch && !n.notification.read)
                        .map(|n| serde_json::json!({"id":n.notification.id,"title":n.notification.title,
                            "body":n.notification.body,"level":n.notification.level,
                            "time":n.notification.created_at.timestamp_millis()}))
                        .collect::<Vec<_>>(),
                    "view":a.view.map(|v| serde_json::json!({"visible":v.visible})),
                    "attachment":a.attachment, "force":a.force_terminate_allowed,
                })
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum Control {
    Stop {
        binding: AgentViewBinding,
        force: bool,
    },
    Notices {
        epoch: uuid::Uuid,
        ids: Vec<flowmux_core::NotificationId>,
        action: flowmux_ipc::agent_host::NotificationAction,
    },
    Others,
    StopOther {
        identity: String,
    },
}

impl Control {
    pub async fn run(self) -> Result<serde_json::Value> {
        use flowmux_ipc::agent_host::TerminateMode;
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        use std::time::Duration;
        use tokio::time::timeout;
        let socket = flowmux_config::paths::agent_host_socket();
        if let Self::Stop { binding, force } = self {
            let response = timeout(Duration::from_secs(4), async {
                let client = HostClient::connect(&socket, ClientRole::Relay).await?;
                client
                    .call(HostRequest::Terminate {
                        instance: binding.instance,
                        epoch: binding.epoch,
                        mode: if force {
                            TerminateMode::Force
                        } else {
                            TerminateMode::Terminate
                        },
                    })
                    .await
            })
            .await??;
            ensure!(
                matches!(response, HostResponse::Ok),
                "Check Agents before retrying."
            );
            return Ok(serde_json::Value::Null);
        }
        if let Self::Notices { epoch, ids, action } = self {
            timeout(Duration::from_secs(4), async {
                // Only the window that shows notifications may change them.
                let client = HostClient::connect(&socket, ClientRole::Gui).await?;
                client
                    .call(HostRequest::UpdateNotifications { epoch, ids, action })
                    .await
            })
            .await??;
            return Ok(serde_json::Value::Null);
        }
        let mut others = vec![];
        for path in flowmux_config::paths::other_agent_host_sockets(&socket) {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_socket() || path == socket {
                continue;
            }
            let key = format!("{}:{}", meta.dev(), meta.ino());
            if let Self::StopOther { identity } = &self {
                if &key == identity {
                    timeout(Duration::from_secs(4), HostClient::stop_all(&path, false)).await??;
                    return Ok(serde_json::Value::Null);
                }
            } else if matches!(
                timeout(
                    Duration::from_secs(1),
                    tokio::net::UnixStream::connect(&path)
                )
                .await,
                Ok(Ok(_))
            ) {
                others.push(serde_json::json!({"identity":key,"path":path}));
            }
        }
        ensure!(
            matches!(self, Self::Others),
            "Agent Host changed. Check Agents again."
        );
        Ok(serde_json::json!(others))
    }
}

#[derive(Deserialize)]
struct Destination {
    workspace: WorkspaceId,
    pane: PaneId,
}
#[derive(Deserialize)]
struct Lease {
    lease: uuid::Uuid,
    generation: u64,
}
#[derive(Deserialize)]
pub(super) struct Target {
    pub binding: AgentViewBinding,
    pub cwd: PathBuf,
    label: String,
    replace: Option<Lease>,
    destination: Option<Destination>,
}

impl Destination {
    fn validate(&self, state: &Layout) -> Result<PaneId> {
        let w = &state.spaces[state.pane(self.pane)?];
        let local = matches!(w.root.find_leaf_content(self.pane), Some(PaneContent::Tabs { surfaces, .. })
            if surfaces.iter().any(|s| matches!(s.kind, SurfaceKind::Terminal { .. }) && !state.ssh.contains_key(&s.id)));
        ensure!(
            self.workspace == w.id && w.background.is_none() && w.ssh.is_none() && local,
            "The destination changed or closed. Choose a local terminal pane again."
        );
        Ok(self.pane)
    }
}

impl Target {
    pub fn open(self, host: &mut Host) -> Result<Launch> {
        let pane = self
            .destination
            .as_ref()
            .map(|d| d.validate(&host.state))
            .transpose()?;
        let cwd = if desktop::check_dir(&self.cwd).is_ok() {
            Some(self.cwd.clone())
        } else {
            ensure!(
                pane.is_some(),
                "The agent's project directory is unavailable."
            );
            None
        };
        host.open(
            OpenSpec {
                pane,
                cwd,
                relay: Some(self),
                ..Default::default()
            },
            None,
            None,
        )
    }

    pub fn configure(self, layout: &mut Layout, ctx: &mut Launch) -> Result<()> {
        // Only use a companion executable from the same installation.
        let exe = std::env::current_exe()?;
        let dir = exe
            .parent()
            .ok_or_else(|| anyhow!("Missing host directory"))?;
        let cli = [dir.join("cli/flowmuxctl"), dir.join("flowmuxctl")]
            .into_iter()
            .find(|p| p.is_file())
            .ok_or_else(|| anyhow!("Missing flowmuxctl"))?;
        ctx.program = Some(
            cli.into_os_string()
                .into_string()
                .map_err(|_| anyhow!("Invalid CLI path"))?,
        );
        ctx.args = self.args()?;
        let (i, pane) = layout.locate(ctx.id)?;
        layout.spaces[i]
            .root
            .rename_surface(pane, ctx.id, self.label);
        Ok(())
    }

    fn args(&self) -> Result<Vec<String>> {
        let mut args = vec![
            "agent-relay".into(),
            "--instance".into(),
            self.binding.instance.to_string(),
            "--epoch".into(),
            self.binding.epoch.to_string(),
        ];
        if let Some(old) = &self.replace {
            ensure!(old.generation > 0, "Invalid previous attachment");
            args.extend([
                "--replace-lease".into(),
                old.lease.to_string(),
                "--replace-generation".into(),
                old.generation.to_string(),
            ]);
        }
        Ok(args)
    }
}

#[test]
fn relay_arguments_and_local_destination_are_fenced() {
    let mut layout = Layout::default();
    let t = layout.add(None, None).unwrap();
    let mut target = Target {
        binding: AgentViewBinding {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
        },
        label: "$(never a command)".into(),
        cwd: t.cwd,
        destination: None,
        replace: None,
    };
    assert_eq!(target.args().unwrap().len(), 5);
    target.replace = Some(Lease {
        lease: uuid::Uuid::new_v4(),
        generation: 7,
    });
    let args = target.args().unwrap();
    assert_eq!(args[8], "7");
    assert!(!args.contains(&target.label));
    target.replace.as_mut().unwrap().generation = 0;
    assert!(target.args().is_err());
    let dest = Destination {
        pane: t.pane,
        workspace: t.workspace,
    };
    assert!(dest.validate(&layout).is_ok());
    layout.spaces[0].background = Some(t.pane);
    assert!(dest.validate(&layout).is_err());
    layout.spaces[0].background = None;
    layout
        .ssh
        .insert(t.id, ssh::Connection::Alias("remote".into()));
    assert!(dest.validate(&layout).is_err());
    layout.ssh.clear();
    layout.close(t.id);
    assert!(dest.validate(&layout).is_err());
}
