// SPDX-License-Identifier: GPL-3.0-or-later
//! Terminal CLI ingress. Native events require OS peer identity, which the
//! renderer and JavaScript net.Socket cannot provide. Keep the CLI connection
//! open for the original flowmuxctl's multi-request hook transactions.
use super::*;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{oneshot, Semaphore},
    time::{timeout, Duration},
};

/// Failures that GTK reports with their own error code. Anything else is
/// `invalid_argument`, so CLI scripts can tell a missing target apart.
#[derive(Debug)]
pub enum Rpc {
    NotFound(&'static str),
    Unimplemented(&'static str),
}
impl std::fmt::Display for Rpc {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (Self::NotFound(m) | Self::Unimplemented(m)) = self;
        f.write_str(m)
    }
}
impl std::error::Error for Rpc {}
pub fn error(e: &anyhow::Error) -> Value {
    let code = match e.downcast_ref::<Rpc>() {
        Some(Rpc::NotFound(_)) => "not_found",
        Some(Rpc::Unimplemented(_)) => "unimplemented",
        None => "invalid_argument",
    };
    json!({"error":{"code":code,"message":e.to_string()}})
}

pub fn path(control: &str) -> String {
    #[cfg(windows)]
    return control.replacen(r"\pipe\flowmux-", r"\pipe\flowmux-origin-", 1);
    #[cfg(unix)]
    return PathBuf::from(control)
        .with_file_name("origin")
        .to_string_lossy()
        .into_owned();
}

pub async fn listen(control: String, events: Events) -> Result<()> {
    let endpoint = path(&control);
    let limit = Arc::new(Semaphore::new(32));
    #[cfg(unix)]
    let listener = tokio::net::UnixListener::bind(&endpoint)?;
    #[cfg(windows)]
    let mut listener = tokio::net::windows::named_pipe::ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&endpoint)?;
    loop {
        #[cfg(unix)]
        let (stream, peer) = {
            let stream = listener.accept().await?.0;
            let Ok(cred) = stream.peer_cred() else {
                continue;
            };
            // SAFETY: geteuid is a read-only process credential query.
            if cred.uid() != unsafe { libc::geteuid() } {
                continue;
            }
            let pid = cred
                .pid()
                .and_then(|p| u32::try_from(p).ok())
                .unwrap_or_default();
            (stream, pid)
        };
        #[cfg(windows)]
        let (stream, peer) = {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
            let accepted = listener.connect().await;
            let next = tokio::net::windows::named_pipe::ServerOptions::new()
                .reject_remote_clients(true)
                .create(&endpoint)?;
            let pipe = std::mem::replace(&mut listener, next);
            if let Err(error) = accepted {
                if error.raw_os_error() == Some(232) {
                    continue;
                }
                return Err(error.into());
            }
            let mut pid = 0;
            // SAFETY: the connected local pipe owns the handle throughout the query.
            if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
                continue;
            }
            (pipe, pid)
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let tx = events.clone();
        let socket = control.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = serve(stream, peer, tx, &socket).await;
        });
    }
}

/// GTK requests that the desktop cannot serve. Reply at once, even without a
/// window, instead of dropping the connection.
fn unsupported(verb: &str) -> Option<&'static str> {
    Some(match verb {
        // Sessions are bound only from hook events checked against the tab's
        // live provider process, and a session end already clears the binding.
        "agent_session_update" | "agent_session_get" | "agent_session_forget" => {
            "The desktop records agent sessions from verified provider hooks only. Use flowmux agents to inspect live bindings and flowmux doctor to check hooks. End the provider session to clear its binding."
        }
        #[cfg(unix)]
        "desktop_managed" | "desktop_integrations" => "Use the bundled Unix flowmuxctl",
        #[cfg(windows)]
        "agent_view_open" => "Agent Host requires a Unix desktop",
        #[cfg(windows)]
        "tmux_compat" => "tmux compatibility requires a Unix desktop",
        _ => return None,
    })
}

// A final Enter can close the last PTY before its CLI reply is written.
// Track only active writes. An idle client must never hold shutdown open.
static INPUT_REPLIES: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

pub async fn finish_input() {
    let _ = timeout(Duration::from_secs(1), INPUT_REPLIES.write()).await;
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    peer: u32,
    events: Events,
    control: &str,
) -> Result<()> {
    let mut reader = tokio::io::BufReader::new(stream);
    let idle = Duration::from_secs(15);
    loop {
        let mut line = String::new();
        // Match GTK's frame budget for a 128 KiB chat message after JSON escaping.
        let n = timeout(idle, (&mut reader).take(1024 * 1024).read_line(&mut line)).await??;
        if n == 0 {
            return Ok(());
        }
        ensure!(line.ends_with('\n'), "Incomplete CLI request");
        let packet: Value = serde_json::from_str(&line)?;
        ensure!(packet["kind"] == "request", "Unexpected packet");
        let id = packet["id"]
            .as_u64()
            .ok_or_else(|| anyhow!("No request identifier"))?;
        let verb = packet["verb"].as_str().unwrap_or_default();
        ensure!(
            n <= 65536 || (verb == "chat" && packet["request"]["op"] == "send"),
            "CLI request too large"
        );
        let _input = if verb == "pane_send_keys" {
            Some(INPUT_REPLIES.read().await)
        } else {
            None
        };
        let response_limit = cli_limits::response_bytes(&packet);
        let closing = matches!(verb, "surface_close" | "pane_close");
        // The window may wait on a provider or OpenSSH before it answers.
        let interactive = closing
            || matches!(
                verb,
                "ssh" | "chat" | "agent_view_open" | "desktop_integrations"
            )
            || verb.starts_with("browser_");
        let local = if let Some(reason) = unsupported(verb) {
            Some(json!({"error":{"code":"unimplemented","message":reason}}))
        } else if closing || matches!(verb, "pane_read_screen" | "pane_send_keys") {
            #[cfg(windows)]
            if packet["token"].as_str()
                != Some(std::env::var("FLOWMUX_DESKTOP_CLI_TOKEN")?.as_str())
            {
                Some(
                    json!({"error":{"code":"invalid_argument","message":"Run inside a Flowmux terminal"}}),
                )
            } else {
                offline::dispatch(&events, packet, idle).await
            }
            #[cfg(unix)]
            offline::dispatch(&events, packet, idle).await
        } else if matches!(
            verb,
            "agent_surface_current"
                | "agent_surface_resolve"
                | "agent_activity_update"
                | "agent_lifecycle_update"
                | "agent_explain"
                | "ping"
                | "workspace_current"
                | "workspace_tree"
                | "workspace_list"
                | "workspace_create"
                | "workspace_focus"
                | "surface_create"
                | "team_spawn"
                | "claude_teams"
                | "desktop_managed"
                | "pane_split"
                | "pane_resize"
                | "pane_focus"
                | "surface_focus"
                | "tmux_compat"
        ) {
            ensure!(peer > 0, "Missing peer identity");
            #[cfg(windows)]
            ensure!(
                packet["token"].as_str()
                    == Some(std::env::var("FLOWMUX_DESKTOP_CLI_TOKEN")?.as_str()),
                "Missing profile capability"
            );
            let (reply, rx) = oneshot::channel();
            daemon::send(
                &events,
                Event::Native {
                    peer,
                    packet,
                    reply,
                },
            )
            .await?;
            Some(timeout(idle, rx).await??)
        } else {
            None
        };
        if let Some(mut value) = local {
            value["kind"] = json!("response");
            value["id"] = json!(id);
            timeout(
                idle,
                reader.get_mut().write_all(format!("{value}\n").as_bytes()),
            )
            .await??;
        } else {
            #[cfg(unix)]
            let mut bridge = tokio::net::UnixStream::connect(control).await?;
            #[cfg(windows)]
            let mut bridge = tokio::net::windows::named_pipe::ClientOptions::new().open(control)?;
            timeout(idle, bridge.write_all(line.as_bytes())).await??;
            let mut output = tokio::io::BufReader::new(bridge.take(response_limit));
            let mut response = Vec::new();
            let deadline = if interactive {
                Duration::from_secs(125)
            } else {
                idle
            };
            timeout(deadline, output.read_until(b'\n', &mut response)).await??;
            ensure!(response.ends_with(b"\n"), "Incomplete response");
            timeout(idle, reader.get_mut().write_all(&response)).await??;
        }
        timeout(idle, reader.get_mut().flush()).await??;
    }
}

// Layout commands use the same live PTYs with or without a frontend. Only
// operations needing rendered content are forwarded to Electron.
impl Host {
    fn explain_agents(&mut self, peer: u32, q: &Value) -> Result<Value> {
        use flowmux_core::AgentStatus;
        let only: Option<SurfaceId> = serde_json::from_value(q["surface"].clone())?;
        let tree = self.cli_packet(peer, &json!({"verb":"workspace_tree"}))?;
        let mut agents = vec![];
        for w in tree["tree"]["workspaces"].as_array().into_iter().flatten() {
            for p in w["panes"].as_array().into_iter().flatten() {
                for t in p["tabs"].as_array().into_iter().flatten() {
                    let a = &t["agent"];
                    if !a.is_object() || only.is_some_and(|s| t["id"] != json!(s)) {
                        continue;
                    }
                    let status: AgentStatus = serde_json::from_value(a["status"].clone())?;
                    let seen = status != AgentStatus::Done;
                    let id: SurfaceId = serde_json::from_value(t["id"].clone())?;
                    let waits: Vec<flowmux_core::AgentWaitSummary> =
                        serde_json::from_value(a["pending_waits"].clone()).unwrap_or_default();
                    let children = self.bindings.get(&id).map(native::Binding::child_evidence);
                    let outcome =
                        serde_json::from_value(a["turn_outcome"].clone()).unwrap_or_default();
                    agents.push(json!({"workspace":w["id"],"pane":p["id"],"surface":t["id"],
                        "agent":a["name"],"status":status,"seen":seen,
                        "attention":flowmux_core::agent_attention(status, seen, outcome, &waits),
                        "identity_source":a["source"],"status_source":a["status_source"],"sequence":a["seq"],"pending_waits":waits,"children":children}));
                }
            }
        }
        Ok(json!({"agent_explanations":{"agents":agents}}))
    }

    pub fn cli_packet(&mut self, peer: u32, q: &Value) -> Result<Value> {
        let verb = q["verb"].as_str().unwrap_or_default();
        #[cfg(unix)]
        if verb == "tmux_compat" {
            return Ok(self.tmux_packet(q));
        }
        if verb == "agent_explain" {
            return self.explain_agents(peer, q);
        }
        if verb.starts_with("agent_") {
            return self.native_packet(peer, q);
        }
        let workspace = || serde_json::from_value::<WorkspaceId>(q["workspace"].clone());
        let pane = || serde_json::from_value::<PaneId>(q["pane"].clone());
        let mut spec = OpenSpec {
            background: true,
            ..Default::default()
        };
        match verb {
            "desktop_managed" => return self.managed_packet(q),
            "ping" => return Ok(json!({"pong":null})),
            "workspace_tree" => {
                let mut tree = self.state.tree()?;
                for tab in tree["tree"]["workspaces"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .flat_map(|w| w["panes"].as_array_mut().into_iter().flatten())
                    .flat_map(|p| p["tabs"].as_array_mut().into_iter().flatten())
                {
                    let Ok(id) = serde_json::from_value::<SurfaceId>(tab["id"].clone()) else {
                        continue;
                    };
                    if let Some(found) = self.detected.get(&id) {
                        let mut agent = self
                            .bindings
                            .get(&id)
                            .map(native::Binding::tree_agent)
                            .unwrap_or_else(|| json!({"name":found.name,"source":"process"}));
                        self.apply_activity(id, &mut agent);
                        tab["agent"] = agent;
                    }
                }
                return Ok(tree);
            }
            "workspace_current" => {
                return Ok(json!({"workspace_current":{"id":self.state.current}}))
            }
            "workspace_list" => {
                return Ok(
                    json!({"workspace_list":{"ids":self.state.spaces.iter().map(|w|w.id).collect::<Vec<_>>()}}),
                )
            }
            "workspace_create" => {
                spec.cwd = Some(serde_json::from_value(q["root"].clone())?);
                spec.name = serde_json::from_value(q["name"].clone())?;
                ensure!(
                    spec.name
                        .as_ref()
                        .is_none_or(|name| name.chars().count() <= 256),
                    "Invalid workspace name"
                );
                spec.team = q["team"] == true;
                spec.background = q["background"] == true;
                let ctx = self.open(spec, None, None)?;
                return Ok(json!({"workspace_created":{"id":ctx.workspace}}));
            }
            "surface_create" => {
                let workspace = workspace()?;
                let space = self
                    .state
                    .spaces
                    .iter()
                    .find(|w| w.id == workspace && w.background.is_none())
                    .ok_or_else(|| anyhow!(Rpc::NotFound("Unknown workspace")))?;
                let shell: Option<String> = serde_json::from_value(q["shell"].clone())?;
                spec.shell = shell.as_deref().map(worker::shell).transpose()?;
                spec.pane = Some(space.focus);
                spec.cwd = serde_json::from_value(q["cwd"].clone())?;
                let ctx = self.open(spec, None, None)?;
                return Ok(json!({"surface_created":{"id":ctx.id,"pane":ctx.pane}}));
            }
            "team_spawn" => {
                let source = pane()?;
                let space = &self.state.spaces[self.state.pane(source)?];
                ensure!(
                    space.team && space.background.is_none(),
                    "Flowmux team requires a Team workspace. Use New Team Workspace."
                );
                spec.pane = Some(source);
                spec.direction = Some(SplitDirection::Vertical);
                spec.cwd = Some(serde_json::from_value(q["cwd"].clone())?);
                spec.worker = Some(worker::Worker::new(
                    q["role"].as_str().unwrap_or_default(),
                    q["shell"].as_str().unwrap_or_default(),
                )?);
                let ctx = self.open(spec, None, None)?;
                return Ok(json!({"surface_created":{"id":ctx.id,"pane":ctx.pane}}));
            }
            "claude_teams" => {
                #[cfg(windows)]
                return self.managed_teams(q);
                #[cfg(unix)]
                {
                    // As GTK: a new workspace whose panes each type `claude ARGS`.
                    let count = serde_json::from_value::<u8>(q["count"].clone())?.clamp(1, 8);
                    let args: Vec<String> = serde_json::from_value(q["args"].clone())?;
                    spec.cwd = Some(serde_json::from_value(q["root"].clone())?);
                    spec.name = Some("claude-teams".into());
                    spec.background = false;
                    let first = self.open(spec, None, None)?;
                    let partial =
                        |e| anyhow!("Workspace {} partially created: {e}", first.workspace);
                    let (mut tabs, mut pane) = (vec![first.id], first.pane);
                    for i in 1..count {
                        let ctx = self
                            .open(
                                OpenSpec {
                                    pane: Some(pane),
                                    direction: Some(if i % 2 == 1 {
                                        SplitDirection::Vertical
                                    } else {
                                        SplitDirection::Horizontal
                                    }),
                                    background: true,
                                    ..Default::default()
                                },
                                None,
                                None,
                            )
                            .map_err(partial)?;
                        pane = ctx.pane;
                        tabs.push(ctx.id);
                    }
                    let line = claude_line(&args);
                    for id in tabs {
                        self.sessions[&id]
                            .input
                            .try_send(InputChunk {
                                renderer: false,
                                bytes: line.clone().into_bytes(),
                                receipt: None,
                            })
                            .map_err(|_| partial(anyhow!("terminal input failed")))?;
                    }
                    return Ok(json!({"workspace_created":{"id":first.workspace}}));
                }
            }
            "pane_split" => {
                spec.pane = Some(pane()?);
                spec.direction = Some(serde_json::from_value(q["direction"].clone())?);
                let ctx = self.open(spec, None, None)?;
                return Ok(json!({"pane_split_done":{"new_pane":ctx.pane}}));
            }
            "workspace_focus" => self.command(Command::Select {
                workspace: workspace()?,
            })?,
            "surface_focus" | "pane_focus" => {
                let pane = pane()?;
                let i = self.state.pane(pane)?;
                let id = if verb == "surface_focus" {
                    serde_json::from_value(q["surface"].clone())?
                } else {
                    self.state.spaces[i]
                        .root
                        .active_surface_id(pane)
                        .ok_or_else(|| anyhow!(Rpc::NotFound("No active tab")))?
                };
                self.command(Command::SelectTab { pane, id })?
            }
            "pane_resize" => {
                let pane = pane()?;
                let i = self.state.pane(pane)?;
                let parent = self.state.spaces[i]
                    .root
                    .parent_split_id(pane)
                    .ok_or_else(|| anyhow!(Rpc::NotFound("No parent split")))?;
                let ratio = serde_json::from_value(q["ratio"].clone())?;
                ensure!(ratio > 0.0 && ratio < 1.0, "Invalid split ratio");
                self.command(Command::Ratio {
                    pane: parent,
                    ratio,
                })?
            }
            _ => anyhow::bail!(Rpc::Unimplemented("Unsupported CLI operation")),
        }
        Ok(json!({"ok":null}))
    }
}

#[cfg(unix)]
fn claude_line(args: &[String]) -> String {
    let words = args
        .iter()
        .map(|a| flowmux_core::ssh::shell_quote_if_needed(a));
    std::iter::once("claude".to_owned())
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
        + "\n"
}

impl Layout {
    // Revalidate ownership on the host after the editor has finished its
    // save prompt. A moved tab or a changed pane must never redirect a close.
    pub fn cli_close(
        &mut self,
        pane: PaneId,
        surface: Option<SurfaceId>,
        expected: Option<&[SurfaceId]>,
    ) -> Result<()> {
        let i = self.pane(pane)?;
        let root = &self.spaces[i].root;
        let Some(PaneContent::Tabs { surfaces, .. }) = root.find_leaf_content(pane) else {
            anyhow::bail!(Rpc::NotFound("Unknown pane"));
        };
        let targets = surfaces
            .iter()
            .filter(|tab| surface.is_none_or(|id| id == tab.id))
            .collect::<Vec<_>>();
        ensure!(
            !targets.is_empty(),
            Rpc::NotFound("No such tab in this pane")
        );
        ensure!(
            root.parent_split_id(pane).is_some() || targets.len() < surfaces.len(),
            "Refusing to close the workspace's last pane"
        );
        if let Some(expected) = expected {
            ensure!(
                targets
                    .iter()
                    .map(|tab| tab.id)
                    .eq(expected.iter().copied()),
                "The pane changed during confirmation"
            );
        } else {
            ensure!(
                targets
                    .iter()
                    .all(|tab| matches!(tab.kind, flowmux_core::SurfaceKind::Terminal { .. })),
                "Reconnect to the desktop to close tool tabs"
            );
        }
        if let Some(id) = surface {
            self.close(id)
        } else {
            self.remove_pane(i, pane)
        }
        Ok(())
    }

    fn tree(&self) -> Result<Value> {
        use flowmux_core::SurfaceKind;
        let mut spaces = vec![];
        for w in &self.spaces {
            let mut panes = vec![];
            w.root.for_each_leaf(|pane| {
                if let Some(PaneContent::Tabs { active, surfaces }) = w.root.find_leaf_content(pane)
                {
                    let tabs = surfaces
                        .iter()
                        .map(|t| {
                            let kind = match &t.kind {
                                // An SSH tab is a terminal running OpenSSH here.
                                SurfaceKind::Terminal { .. } if self.ssh.contains_key(&t.id) => {
                                    "ssh_terminal"
                                }
                                SurfaceKind::Terminal { .. } => "terminal",
                                SurfaceKind::Chat { .. } => "chat",
                                SurfaceKind::Editor { .. } => "editor",
                                SurfaceKind::Browser { .. } => "browser",
                                SurfaceKind::SshTerminal { .. } => "ssh_terminal",
                            };
                            json!({"id":t.id,"title":t.title,"kind":kind,"active":active==t.id})
                        })
                        .collect::<Vec<_>>();
                    panes.push(json!({"id":pane,"tabs":tabs}));
                }
            });
            // As GTK, an SSH workspace reports its target and no local root.
            let (root, location) = match &w.ssh {
                Some(c) => {
                    let (cwd, tmux) = match c {
                        ssh::Connection::Options { cwd, tmux, .. } => (cwd.clone(), *tmux),
                        ssh::Connection::Alias(_) => (None, false),
                    };
                    let target = c.target().unwrap_or_else(|_| flowmux_core::SshTarget {
                        host: c.host().into(),
                        user: None,
                        port: None,
                        identity_file: None,
                        config_file: None,
                    });
                    let config = flowmux_core::SshWorkspaceConfig {
                        target,
                        cwd,
                        tmux,
                        forwards: vec![],
                    };
                    (None, json!(flowmux_core::WorkspaceLocation::Ssh { config }))
                }
                None => (
                    Some(&w.cwd),
                    json!({"type":if w.team{"team"}else{"local"},"root_dir":w.cwd}),
                ),
            };
            spaces.push(
                json!({"id":w.id,"name":w.name,"root":root,"location":location,"panes":panes}),
            );
        }
        Ok(json!({"tree":{"workspaces":spaces}}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_session_requests_explain_verified_hooks() {
        for request in [
            "agent_session_update",
            "agent_session_get",
            "agent_session_forget",
        ] {
            assert!(unsupported(request).unwrap().contains("flowmux doctor"));
        }
    }
    #[test]
    fn only_chat_transcript_queries_get_large_replies() {
        for (verb, op, mib) in [
            ("chat", "status", 16),
            ("chat", "read", 16),
            ("chat", "send", 4),
            ("ssh", "status", 4),
        ] {
            let packet = json!({"verb": verb, "request": {"op": op}});
            assert_eq!(cli_limits::response_bytes(&packet), mib * 1024 * 1024);
        }
    }

    #[tokio::test]
    async fn large_frames_are_reserved_for_chat_send() {
        let (mut client, server) = tokio::io::duplex(100000);
        let (events, _rx) = std::sync::mpsc::sync_channel(1);
        let packet = json!({"kind":"request","id":1,"verb":"chat",
            "request":{"op":"new","agent":"a".repeat(65536)}});
        client
            .write_all(format!("{packet}\n").as_bytes())
            .await
            .unwrap();
        drop(client);
        let error = serve(server, 1, events, "/unused").await.unwrap_err();
        assert_eq!(error.to_string(), "CLI request too large");
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_waits_for_last_input_reply_but_not_an_idle_connection() {
        // One byte of capacity keeps the reply in flight until the client reads it.
        let (mut client, server) = tokio::io::duplex(1);
        let (events, rx) = std::sync::mpsc::sync_channel(1);
        let task = tokio::spawn(serve(server, 1, events, "/unused"));
        let request = json!({"kind":"request","id":7,"verb":"pane_send_keys","keys":"\r"});
        client
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let event = tokio::task::spawn_blocking(move || rx.recv().unwrap())
            .await
            .unwrap();
        let Event::Terminal { reply, .. } = event else {
            panic!("expected input")
        };
        let (tx, done) = oneshot::channel();
        assert!(reply.send(Ok(offline::Route::Write(done))).is_ok());
        tx.send(Ok(())).unwrap();
        let mut client = tokio::io::BufReader::new(client);
        client.fill_buf().await.unwrap();
        assert!(INPUT_REPLIES.try_write().is_err());
        let mut line = String::new();
        client.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"id":7,"kind":"response","ok":null})
        );
        timeout(Duration::from_millis(500), finish_input())
            .await
            .unwrap();
        drop(client);
        task.await.unwrap().unwrap();
    }

    #[test]
    fn missing_targets_and_unsupported_requests_use_gtk_error_codes() {
        let mut layout = Layout::default();
        let t = layout.add(None, None).unwrap();
        let replies = [
            (layout.pane(PaneId::new()).unwrap_err(), "not_found"),
            (layout.locate(SurfaceId::new()).unwrap_err(), "not_found"),
            (
                layout
                    .cli_close(t.pane, Some(SurfaceId::new()), None)
                    .unwrap_err(),
                "not_found",
            ),
            (
                layout.cli_close(t.pane, None, None).unwrap_err(),
                "invalid_argument",
            ),
            (anyhow!(Rpc::Unimplemented("Unsupported")), "unimplemented"),
        ];
        for (e, code) in replies {
            let reply = error(&e);
            assert_eq!(reply["error"]["code"], code);
            // The original flowmuxctl rejects a reply whose code it does not know.
            #[cfg(unix)]
            {
                let mut reply = reply;
                reply["kind"] = json!("response");
                reply["id"] = json!(1);
                serde_json::from_value::<flowmux_ipc::protocol::Envelope>(reply).unwrap();
            }
        }
    }
    #[test]
    fn tree_marks_ssh_tabs_and_workspaces_as_gtk_does() {
        let mut layout = Layout::default();
        layout.add(None, None).unwrap();
        let remote = layout.add(None, None).unwrap();
        let plain = layout.add(Some(remote.pane), None).unwrap();
        let mut connection = ssh::Connection::Alias("dev@example.com".into());
        connection.set_directory("/srv/app".into()).unwrap();
        layout.spaces[1].ssh = Some(connection.clone());
        layout.ssh.insert(remote.id, connection);
        let tree = layout.tree().unwrap();
        let spaces = &tree["tree"]["workspaces"];
        assert_eq!(spaces[0]["location"]["type"], "local");
        assert_eq!(spaces[0]["panes"][0]["tabs"][0]["kind"], "terminal");
        assert_eq!(spaces[1]["root"], Value::Null);
        assert_eq!(spaces[1]["location"]["type"], "ssh");
        let tabs = &spaces[1]["panes"][0]["tabs"];
        assert_eq!(tabs[0]["id"], json!(remote.id));
        assert_eq!(tabs[0]["kind"], "ssh_terminal");
        assert_eq!(tabs[1]["id"], json!(plain.id));
        assert_eq!(tabs[1]["kind"], "terminal");
        #[cfg(unix)]
        {
            let parsed: Vec<flowmux_ipc::protocol::TreeWorkspace> =
                serde_json::from_value(spaces.clone()).unwrap();
            let config = parsed[1].location.ssh().unwrap();
            assert_eq!(config.target.user.as_deref(), Some("dev"));
            assert_eq!(config.target.host, "example.com");
            assert_eq!(config.cwd.as_deref(), Some("/srv/app"));
        }
    }
    #[tokio::test]
    async fn unsupported_requests_reply_without_a_desktop_window() {
        let (client, server) = tokio::io::duplex(4096);
        let (events, _rx) = std::sync::mpsc::sync_channel(1);
        let task = tokio::spawn(serve(server, 1, events, "/nonexistent/flowmux-control"));
        let (read, mut write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(read).lines();
        for (id, verb) in [
            "agent_session_update",
            "agent_session_forget",
            #[cfg(windows)]
            "agent_view_open",
            #[cfg(windows)]
            "tmux_compat",
        ]
        .into_iter()
        .enumerate()
        {
            let request = json!({"kind":"request","id":id,"verb":verb,"agent":"claude",
                "surface":SurfaceId::new(),"session_id":"s"});
            write
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            let reply: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(reply["id"], id);
            assert_eq!(reply["error"]["code"], "unimplemented");
        }
        drop(write);
        drop(lines);
        task.await.unwrap().unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn claude_teams_opens_a_workspace_of_alternating_splits_and_quotes_arguments() {
        let (mut host, _events) = crate::tests::test_host();
        // A shell that exits at once, so no test terminal runs `claude`.
        host.shell = Some(worker::shell("true").unwrap());
        host.open(OpenSpec::default(), None, None).unwrap();
        let root = std::env::temp_dir();
        let reply = host
            .cli_packet(
                0,
                &json!({"verb":"claude_teams","count":3,"args":["--model","it's"],"root":root}),
            )
            .unwrap();
        let space = host.state.spaces.last().unwrap();
        assert_eq!(reply["workspace_created"]["id"], json!(space.id));
        assert_eq!(host.state.current, Some(space.id));
        assert_eq!(space.name, "claude-teams");
        let mut panes = 0;
        space.root.for_each_leaf(|_| panes += 1);
        assert_eq!(panes, 3);
        assert_eq!(host.sessions.len(), 4);
        assert_eq!(
            claude_line(&["--model".into(), "it's".into()]),
            "claude --model 'it'\\''s'\n"
        );
    }
}
