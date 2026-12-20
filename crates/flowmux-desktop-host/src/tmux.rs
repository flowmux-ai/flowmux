// SPDX-License-Identifier: GPL-3.0-or-later
//! Claude swarm commands use the host's ordinary PTYs and published layout.
use super::*;
use flowmux_ipc::tmux_compat::{self, Target, TmuxCommand, TmuxCompatOutput};
use serde_json::{json, Value};
use std::path::Path;

impl Host {
    pub fn tmux_packet(&mut self, q: &Value) -> Value {
        let mut run = || -> Result<TmuxCompatOutput> {
            let args: Vec<String> = serde_json::from_value(q["args"].clone())?;
            let cwd: PathBuf = serde_json::from_value(q["cwd"].clone())?;
            self.tmux(&args, &cwd)
        };
        let output =
            run().unwrap_or_else(|e| TmuxCompatOutput::fail(1, format!("tmux-compat: {e}\n")));
        json!({"tmux_compat_result":output})
    }

    fn tmux(&mut self, args: &[String], cwd: &Path) -> Result<TmuxCompatOutput> {
        // The shared parser does not model send-keys or capture-pane yet.
        if let Some(TerminalCommand {
            socket,
            target,
            keys,
        }) = terminal_command(args)?
        {
            let pane = self.tmux_pane(socket.as_deref(), &target)?;
            let id = self.tmux_terminal(pane)?;
            return if let Some(keys) = keys {
                self.tmux_input(id, keys)?;
                Ok(TmuxCompatOutput::ok())
            } else {
                let bytes = self.out.0.lock().unwrap().snapshot(id)?;
                Ok(TmuxCompatOutput::out(offline::screen(
                    self.sessions[&id].size,
                    &bytes,
                )?))
            };
        }
        let invocation = tmux_compat::parse(args)?;
        let socket = invocation.socket_name.as_deref();
        let mut output = TmuxCompatOutput::ok();
        match invocation.command {
            TmuxCommand::Version => {
                output = TmuxCompatOutput::out(format!("{}\n", tmux_compat::SHIM_VERSION_LINE))
            }
            TmuxCommand::HasSession { target } => {
                self.tmux_space(socket, &target)?;
            }
            TmuxCommand::NewSession {
                name,
                window_name,
                print,
                format,
            } => {
                let key = tmux_compat::session_workspace_name(socket, &name);
                ensure!(
                    !key.trim().is_empty() && key == key.trim() && key.chars().count() <= 256,
                    "Invalid session name"
                );
                ensure!(
                    !self.state.spaces.iter().any(|w| w.name == key),
                    "duplicate session: {name}"
                );
                let ctx = self.open(
                    OpenSpec {
                        cwd: Some(cwd.into()),
                        name: Some(key),
                        background: true,
                        ..Default::default()
                    },
                    None,
                    None,
                )?;
                output = print_pane(
                    print,
                    format.as_deref(),
                    ctx.pane,
                    window_name.as_deref(),
                    &name,
                );
            }
            TmuxCommand::NewWindow {
                target,
                window_name,
                print,
                format,
            } => {
                let i = self.tmux_space(socket, &target)?;
                let mut panes = vec![];
                self.state.spaces[i].root.for_each_leaf(|p| panes.push(p));
                let pane = if window_name.as_deref() == Some("swarm-view") {
                    panes[0]
                } else {
                    self.open(
                        OpenSpec {
                            pane: panes.last().copied(),
                            direction: Some(if panes.len() % 2 == 1 {
                                SplitDirection::Vertical
                            } else {
                                SplitDirection::Horizontal
                            }),
                            background: true,
                            ..Default::default()
                        },
                        None,
                        None,
                    )?
                    .pane
                };
                output = print_pane(
                    print,
                    format.as_deref(),
                    pane,
                    window_name.as_deref(),
                    session_name(&target),
                );
            }
            TmuxCommand::SplitWindow {
                target,
                horizontal,
                print,
                format,
            } => {
                let pane = self.tmux_pane(socket, &target)?;
                self.tmux_terminal(pane)?;
                let ctx = self.open(
                    OpenSpec {
                        pane: Some(pane),
                        direction: Some(if horizontal {
                            SplitDirection::Vertical
                        } else {
                            SplitDirection::Horizontal
                        }),
                        background: true,
                        ..Default::default()
                    },
                    None,
                    None,
                )?;
                output = print_pane(
                    print,
                    format.as_deref(),
                    ctx.pane,
                    None,
                    session_name(&target),
                );
            }
            TmuxCommand::ListWindows { target, format } => {
                let i = self.tmux_space(socket, &target)?;
                let mut count = 0;
                self.state.spaces[i].root.for_each_leaf(|_| count += 1);
                // shortcut: one flat swarm window as in GTK, extend if tmux windows become native tabs.
                let text = format
                    .map(|f| {
                        tmux_compat::expand_format(&f, "", "swarm-view", session_name(&target))
                    })
                    .unwrap_or_else(|| format!("swarm-view ({count} panes)"));
                output = TmuxCompatOutput::out(format!("{text}\n"));
            }
            TmuxCommand::ListPanes { target, format } => {
                let i = self.tmux_space(socket, &target)?;
                let mut text = String::new();
                self.state.spaces[i].root.for_each_leaf(|p| {
                    text.push_str(&tmux_compat::expand_format(
                        format.as_deref().unwrap_or("#{pane_id}"),
                        &p.to_string(),
                        "swarm-view",
                        session_name(&target),
                    ));
                    text.push('\n');
                });
                output = TmuxCompatOutput::out(text);
            }
            TmuxCommand::SelectPane { target, title } => {
                let pane = self.tmux_pane(socket, &target)?;
                let id = self.tmux_terminal(pane)?;
                if let Some(title) = title {
                    self.command(Command::Rename { id, title })?;
                } else {
                    self.command(Command::SelectTab { pane, id })?;
                }
            }
            TmuxCommand::RespawnPane { target, command } => {
                let pane = self.tmux_pane(socket, &target)?;
                let id = self.tmux_terminal(pane)?;
                // GTK types into the existing shell; `cat` placeholders are never started.
                self.tmux_input(id, format!("{command}\n"))?;
            }
            TmuxCommand::KillPane { target } => {
                let pane = self.tmux_pane(socket, &target)?;
                let i = self.state.pane(pane)?;
                terminal_only(&self.state.spaces[i], Some(pane))?;
                self.command(Command::ClosePane { pane })?;
            }
            TmuxCommand::KillServer => {
                let key = socket.unwrap_or("claude-swarm");
                if let Some(i) = self.state.spaces.iter().position(|w| w.name == key) {
                    terminal_only(&self.state.spaces[i], None)?;
                    self.command(Command::CloseWorkspace {
                        workspace: self.state.spaces[i].id,
                    })?;
                }
            }
            TmuxCommand::Attach { target } => {
                let target = target.unwrap_or_else(|| Target::parse("claude-swarm"));
                let i = self.tmux_space(socket, &target)?;
                self.command(Command::Select {
                    workspace: self.state.spaces[i].id,
                })?;
            }
            TmuxCommand::SetOption { target, .. } => {
                if let Some(target) = target {
                    self.tmux_pane(socket, &target)?;
                }
            }
            TmuxCommand::SelectLayout { target } => {
                self.tmux_space(socket, &target)?;
            }
            TmuxCommand::DisplayMessage { format } => {
                output = TmuxCompatOutput::out(format!(
                    "{}\n",
                    tmux_compat::expand_format(format.as_deref().unwrap_or_default(), "", "", "")
                ));
            }
        }
        Ok(output)
    }

    fn tmux_space(&self, socket: Option<&str>, target: &Target) -> Result<usize> {
        match target {
            Target::Pane(raw) => {
                let pane: PaneId = raw.parse().map_err(|_| anyhow!("no such pane: {raw}"))?;
                let i = self.state.pane(pane)?;
                ensure!(
                    socket.is_none_or(|s| self.state.spaces[i].name == s),
                    "pane belongs to another tmux socket"
                );
                Ok(i)
            }
            Target::Session { session, .. } => {
                let key = tmux_compat::session_workspace_name(socket, session);
                self.state
                    .spaces
                    .iter()
                    .position(|w| w.name == key && w.background.is_none())
                    .ok_or_else(|| anyhow!("no such session: {session}"))
            }
        }
    }

    fn tmux_pane(&self, socket: Option<&str>, target: &Target) -> Result<PaneId> {
        let i = self.tmux_space(socket, target)?;
        match target {
            Target::Pane(raw) => raw.parse().map_err(|_| anyhow!("no such pane: {raw}")),
            Target::Session { .. } => self.state.spaces[i]
                .root
                .first_leaf_id()
                .ok_or_else(|| anyhow!("session has no pane")),
        }
    }

    fn tmux_terminal(&self, pane: PaneId) -> Result<SurfaceId> {
        let i = self.state.pane(pane)?;
        let id = self.state.spaces[i]
            .root
            .active_surface_id(pane)
            .ok_or_else(|| anyhow!("No active tab"))?;
        ensure!(
            self.sessions.contains_key(&id) && !self.state.ssh.contains_key(&id),
            "No live local terminal in pane"
        );
        Ok(id)
    }

    fn tmux_input(&mut self, id: SurfaceId, keys: String) -> Result<()> {
        self.team.input(id, &keys);
        self.sessions[&id]
            .input
            .try_send(InputChunk {
                renderer: false,
                bytes: keys.into_bytes(),
                receipt: None,
            })
            .map_err(|_| anyhow!("Terminal input queue full or closed"))
    }
}

fn terminal_only(space: &Space, pane: Option<PaneId>) -> Result<()> {
    fn safe(root: &Pane, pane: Option<PaneId>) -> bool {
        match root {
            Pane::Split { first, second, .. } => safe(first, pane) && safe(second, pane),
            Pane::Leaf { id, .. } if pane.is_some_and(|p| p != *id) => true,
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter()
                .all(|t| matches!(t.kind, flowmux_core::SurfaceKind::Terminal { .. })),
            Pane::Leaf {
                content: PaneContent::Terminal { .. },
                ..
            } => true,
            _ => false,
        }
    }
    let safe = safe(&space.root, pane);
    ensure!(
        safe,
        "Close browser, editor or chat tabs through the desktop before killing this tmux target"
    );
    Ok(())
}

fn session_name(target: &Target) -> &str {
    match target {
        Target::Session { session, .. } => session,
        Target::Pane(_) => "",
    }
}
fn print_pane(
    print: bool,
    format: Option<&str>,
    pane: PaneId,
    window: Option<&str>,
    session: &str,
) -> TmuxCompatOutput {
    if !print {
        return TmuxCompatOutput::ok();
    }
    TmuxCompatOutput::out(format!(
        "{}\n",
        tmux_compat::expand_format(
            format.unwrap_or("#{pane_id}"),
            &pane.to_string(),
            window.unwrap_or("swarm-view"),
            session
        )
    ))
}

struct TerminalCommand {
    socket: Option<String>,
    target: Target,
    keys: Option<String>,
}

// Parse only the two extra commands; global socket parsing stays shared.
fn terminal_command(args: &[String]) -> Result<Option<TerminalCommand>> {
    let mut start = 0;
    while args
        .get(start)
        .is_some_and(|s| matches!(s.as_str(), "-L" | "-S" | "-f"))
    {
        ensure!(args.get(start + 1).is_some(), "Missing global flag value");
        start += 2;
    }
    let Some(verb) = args.get(start).map(String::as_str) else {
        return Ok(None);
    };
    if !matches!(verb, "send-keys" | "send" | "capture-pane" | "capturep") {
        return Ok(None);
    }
    let mut global = args[..start].to_vec();
    global.push("-V".into());
    let socket = tmux_compat::parse(&global)?.socket_name;
    let capture = matches!(verb, "capture-pane" | "capturep");
    let mut target = None;
    let mut literal = false;
    let mut printed = false;
    let mut i = start + 1;
    while let Some(arg) = args.get(i).map(String::as_str) {
        match arg {
            "-t" => {
                i += 1;
                target = Some(Target::parse(
                    args.get(i).ok_or_else(|| anyhow!("Missing -t target"))?,
                ));
            }
            "-l" if !capture => literal = true,
            "-p" if capture => printed = true,
            "--" => {
                i += 1;
                break;
            }
            _ if arg.starts_with('-') => anyhow::bail!("Unsupported {verb} flag: {arg}"),
            _ => break,
        }
        i += 1;
    }
    let target = target.ok_or_else(|| anyhow!("{verb} requires -t"))?;
    if capture {
        ensure!(
            printed && i == args.len(),
            "capture-pane supports -p -t TARGET (visible screen only)"
        );
        return Ok(Some(TerminalCommand {
            socket,
            target,
            keys: None,
        }));
    }
    ensure!(i < args.len(), "send-keys requires keys");
    let mut keys = String::new();
    for word in &args[i..] {
        keys.push_str(if literal {
            word
        } else {
            match word.as_str() {
                "Enter" | "C-m" => "\r",
                "C-j" => "\n",
                "Space" => " ",
                "Tab" | "C-i" => "\t",
                "Escape" => "\x1b",
                "BSpace" => "\x7f",
                "C-c" => "\x03",
                "C-d" => "\x04",
                "C-u" => "\x15",
                "C-l" => "\x0c",
                "Up" => "\x1b[A",
                "Down" => "\x1b[B",
                "Right" => "\x1b[C",
                "Left" => "\x1b[D",
                _ => word,
            }
        });
    }
    Ok(Some(TerminalCommand {
        socket,
        target,
        keys: Some(keys),
    }))
}

#[cfg(test)]
#[path = "tmux_tests.rs"]
mod tests;
