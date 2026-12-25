// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI for the desktop named pipe. Unix builds continue using flowmuxctl.
// Use the original CLI's key names and escape sequences.
#[path = "../../../flowmux-cli/src/chat_io.rs"]
mod chat_io;
#[path = "../cli_context.rs"]
mod cli_context;
#[path = "../cli_hooks.rs"]
mod cli_hooks;
#[path = "../cli_limits.rs"]
mod cli_limits;
#[path = "../cli_local.rs"]
mod cli_local;
#[cfg(windows)]
#[path = "../hook_clock.rs"]
mod hook_clock;
#[path = "../../../flowmux-cli/src/keys.rs"]
mod keys;
#[path = "../../../flowmux-cli/src/session_name.rs"]
mod session_name;
#[path = "../store_key.rs"]
mod store_key;
use anyhow::{ensure, Context, Result};
use clap::{Parser, Subcommand};
#[path = "../cli_batch.rs"]
mod cli_batch;
#[path = "../cli_browser.rs"]
mod cli_browser;
#[path = "../cli_record.rs"]
mod cli_record;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    name = "flowmux",
    version,
    about = "Control the local Flowmux desktop",
    after_help = "Run flowmux without arguments to open the app, or flowmux --first-screen for the welcome tour."
)]
struct Cli {
    /// Override FLOWMUX_SOCKET_PATH for this command (local desktop pipe on Windows).
    #[arg(long)]
    socket: Option<String>,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(clap::Args)]
struct HookEvent {
    event: String,
    payload: Option<String>,
    #[arg(long, env = "FLOWMUX_SURFACE_ID")]
    surface: Option<String>,
    #[arg(long, env = "FLOWMUX_PANE_ID")]
    pane: Option<String>,
}

#[derive(Subcommand)]
enum Hooks {
    Claude(HookEvent),
    Codex(HookEvent),
    Opencode(HookEvent),
    Gemini(HookEvent),
    Antigravity(HookEvent),
    Cline(HookEvent),
    /// Inspect the registered provider hooks.
    Doctor,
    /// Register provider hooks using the bundled CLI.
    Setup {
        #[arg(long)]
        agent: Vec<String>,
        /// Select flowmux.exe or flowmuxctl.exe from this installation.
        #[arg(long)]
        flowmux_bin: Option<PathBuf>,
    },
    /// Remove Flowmux-owned registrations only.
    Uninstall {
        #[arg(long)]
        agent: Vec<String>,
    },
    /// Refresh installed provider command paths.
    RefreshShims,
}
impl Hooks {
    fn event(&self) -> Option<(&'static str, &HookEvent)> {
        Some(match self {
            Self::Claude(e) => ("claude", e),
            Self::Codex(e) => ("codex", e),
            Self::Opencode(e) => ("opencode", e),
            Self::Gemini(e) => ("gemini", e),
            Self::Antigravity(e) => ("antigravity", e),
            Self::Cline(e) => ("cline", e),
            _ => return None,
        })
    }
}

#[derive(clap::Args, serde::Serialize)]
struct Skill {
    #[arg(long)]
    agent: Vec<String>,
    #[arg(long,default_value="flowmux-browser",value_parser=["flowmux-browser","flowmux-team"])]
    skill: String,
}

#[derive(Subcommand, serde::Serialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
enum Agent {
    /// Start an executable in a desktop-managed terminal.
    Run {
        #[arg(long)]
        pane: Option<String>,
        #[arg(long)]
        background: bool,
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// List this desktop's executions or transfer one to the calling pane.
    Handoff {
        instance: Option<uuid::Uuid>,
        #[arg(long = "move", requires = "instance")]
        r#move: bool,
        /// Require this exact Desktop host endpoint.
        #[arg(long)]
        host_socket: Option<PathBuf>,
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: Option<String>,
    },
    /// List managed terminals including parked ones.
    Ls,
    /// Send Ctrl+C to a managed terminal.
    Interrupt { instance: uuid::Uuid },
    /// Ask a managed execution to stop.
    Terminate {
        instance: uuid::Uuid,
        /// Close its job after a previous stop request timed out (5 seconds).
        #[arg(long)]
        force: bool,
    },
    /// Stop all agent run executions owned by this desktop.
    StopHost {
        #[arg(long)]
        host_socket: Option<PathBuf>,
        /// Close jobs after a previous stop request timed out (5 seconds).
        #[arg(long)]
        force: bool,
    },
    /// Bring an existing managed execution into view.
    Open {
        instance: uuid::Uuid,
        #[arg(long)]
        pane: Option<String>,
    },
    /// Install a bundled skill.
    Install {
        #[command(flatten)]
        #[serde(flatten)]
        target: Skill,
        #[arg(long)]
        force: bool,
    },
    /// Check bundled skill contents.
    Doctor(Skill),
    /// Remove a bundled skill. Windows has no separate PATH shims.
    Uninstall {
        #[command(flatten)]
        #[serde(flatten)]
        target: Skill,
        /// Preserve independent shims (always preserved on Windows).
        #[arg(long)]
        skills_only: bool,
    },
}

#[derive(Subcommand)]
enum Action {
    #[command(subcommand)]
    Hooks(Hooks),
    /// Inspect integrations for this desktop.
    Doctor,
    /// Refresh Flowmux integrations in existing provider homes.
    Fix,
    #[command(subcommand)]
    Agent(Agent),
    /// Open a workspace of Claude teammate terminals.
    ClaudeTeams {
        #[arg(long, default_value_t = 4)]
        count: u8,
        #[arg(long)]
        root: Option<std::path::PathBuf>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    Ping,
    /// Show the live terminal context or verify a direct agent session.
    Identify {
        #[arg(long, conflicts_with = "agent")]
        session: Option<String>,
        #[arg(long)]
        agent: Option<String>,
    },
    /// List this desktop's browser commands and unsupported operations.
    Capabilities,
    /// Print the Claude session name for this terminal.
    SessionName,
    #[command(alias = "list-panes")]
    Tree,
    /// List live AI agents, as the original CLI's `agents --json`.
    Agents {
        #[arg(long)]
        explain: bool,
        #[arg(long, requires = "explain")]
        surface: Option<uuid::Uuid>,
    },
    #[command(alias = "capture-pane")]
    ReadScreen {
        #[arg(env = "FLOWMUX_PANE_ID")]
        pane: String,
    },
    SendKeys {
        pane: String,
        #[arg(allow_hyphen_values = true)]
        keys: String,
    },
    SendKey {
        key: String,
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: String,
    },
    ResizePane {
        pane: String,
        #[arg(long)]
        ratio: f32,
    },
    #[command(subcommand)]
    Workspace(Workspace),
    NewTab {
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Executable path or a name on PATH, instead of the default shell.
        #[arg(long)]
        shell: Option<String>,
    },
    /// Launch a worker in a new split without taking focus from the Team workspace.
    TeamSpawn {
        pane: String,
        #[arg(long)]
        cwd: PathBuf,
        #[arg(long)]
        shell: String,
        #[arg(long)]
        role: String,
    },
    Split {
        pane: String,
        #[arg(long, conflicts_with = "down")]
        right: bool,
        #[arg(long)]
        down: bool,
    },
    #[command(alias = "select-pane")]
    FocusPane {
        #[arg(env = "FLOWMUX_PANE_ID")]
        pane: String,
    },
    /// Close a tab without removing the last pane of its workspace.
    CloseTab {
        surface: String,
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: String,
    },
    /// Close all tabs in one pane. The workspace must have another pane.
    ClosePane {
        #[arg(env = "FLOWMUX_PANE_ID")]
        pane: String,
    },
    FocusTab {
        surface: String,
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: String,
    },
    Notify {
        #[arg(long, default_value = "Terminal")]
        title: String,
        #[arg(long, default_value = "info", value_parser = ["info", "attention", "error"])]
        level: String,
        /// Message text, as in the original CLI.
        text: Option<String>,
        #[arg(long, conflicts_with = "text")]
        body: Option<String>,
        #[arg(long)]
        pane: Option<String>,
    },
    /// Report a completed turn without changing agent activity.
    NotifyComplete {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        message: Option<String>,
        #[arg(long)]
        pane: Option<String>,
    },
    /// Copy stdin to stdout and forward OSC 9, 99 and 777 notifications.
    NotifyStream {
        #[arg(long)]
        pane: Option<String>,
    },
    /// Show detected browser sources without reading cookies.
    ListBrowsers,
    /// Reserved. Choose Import cookies in the browser tab to approve a site.
    ImportCookies {
        #[arg(long)]
        from: String,
        #[arg(long)]
        domain: Option<String>,
    },
    #[command(subcommand)]
    Theme(cli_local::Theme),
    #[command(subcommand)]
    Notifications(Notifications),
    Browser {
        #[arg(long, global = true)]
        surface: Option<String>,
        #[arg(long, global = true)]
        task: Option<uuid::Uuid>,
        #[command(flatten)]
        receipt: cli_browser::Receipt,
        #[command(subcommand)]
        action: Box<cli_browser::Op>,
    },
    /// SSH workspaces, as the original CLI's `ssh`.
    #[command(subcommand)]
    Ssh(Ssh),
    /// Drive chat tabs, as the original CLI's `chat`.
    #[command(subcommand)]
    Chat(Chat),
}
#[derive(Subcommand)]
enum Ssh {
    #[command(external_subcommand)]
    Host(Vec<String>),
    /// Create an SSH workspace; authenticate in its connection terminal.
    Connect {
        host: String,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        identity_file: Option<PathBuf>,
        #[arg(long)]
        config_file: Option<PathBuf>,
        #[arg(long)]
        tmux: bool,
        /// Command to run once in the first remote tab, after `--`.
        #[arg(last = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    Status {
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
    },
    Reconnect {
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
    },
    Disconnect {
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
    },
    #[command(subcommand)]
    Forward(Forward),
    Preview {
        id: uuid::Uuid,
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
    },
}
#[derive(Subcommand)]
enum Forward {
    Add {
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
        #[arg(long)]
        remote_port: u16,
        #[arg(long)]
        local_port: Option<u16>,
        #[arg(long)]
        https: bool,
    },
    List {
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
    },
    Remove {
        id: uuid::Uuid,
        #[arg(long, env = "FLOWMUX_WORKSPACE_ID")]
        workspace: String,
    },
}
#[derive(clap::Args)]
struct ChatTarget {
    #[arg(long)]
    surface: Option<String>,
    #[arg(long)]
    pane: Option<String>,
}
impl ChatTarget {
    fn json(&self) -> Value {
        json!({"surface":self.surface.as_deref().map(key),"pane":self.pane.as_deref().map(key)})
    }
}
#[derive(Subcommand)]
enum Chat {
    List {
        #[arg(long)]
        workspace: Option<String>,
    },
    New {
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: String,
        #[arg(long)]
        agent: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Send a message (`-` reads stdin). A running turn queues it.
    Send {
        #[command(flatten)]
        target: ChatTarget,
        text: String,
    },
    Status {
        #[command(flatten)]
        target: ChatTarget,
    },
    Read {
        #[command(flatten)]
        target: ChatTarget,
        #[arg(long, default_value_t = 1)]
        turns: usize,
    },
    /// Exits 2 while the chat waits for the user's input, 124 on timeout.
    Wait {
        #[command(flatten)]
        target: ChatTarget,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    Stop {
        #[command(flatten)]
        target: ChatTarget,
    },
    End {
        #[command(flatten)]
        target: ChatTarget,
    },
}
// GTK's request shapes, so the desktop window answers both CLIs alike.
fn ssh(op: Ssh) -> Result<Value> {
    use flowmux_core::{SshForwardSpec, SshTarget, SshWorkspaceConfig};
    let request = match op {
        // `ssh HOST …` is `ssh connect HOST …`.
        Ssh::Host(args) => {
            #[derive(Parser)]
            struct Line {
                #[command(subcommand)]
                op: Ssh,
            }
            let line = ["ssh", "connect"].into_iter().map(String::from).chain(args);
            return ssh(Line::try_parse_from(line)?.op);
        }
        Ssh::Connect {
            host,
            cwd,
            name,
            port,
            user,
            identity_file,
            config_file,
            tmux,
            command,
        } => {
            let mut target = SshTarget::parse(&host).map_err(anyhow::Error::msg)?;
            target.user = user.or(target.user);
            target.port = port;
            target.identity_file = identity_file;
            target.config_file = config_file;
            target.validate().map_err(anyhow::Error::msg)?;
            target.identity_file = target.identity_file.map(std::path::absolute).transpose()?;
            target.config_file = target.config_file.map(std::path::absolute).transpose()?;
            let config = SshWorkspaceConfig {
                target,
                cwd,
                tmux,
                forwards: vec![],
            };
            config.validate().map_err(anyhow::Error::msg)?;
            ensure!(
                !command.iter().any(|arg| arg.contains('\0')),
                "SSH command contains a NUL byte"
            );
            json!({"op":"create","request_id":uuid::Uuid::new_v4(),"name":name,"config":config,"command":command})
        }
        Ssh::Status { workspace } | Ssh::Forward(Forward::List { workspace }) => {
            json!({"op":"status","workspace":key(&workspace)})
        }
        Ssh::Reconnect { workspace } => json!({"op":"connect","workspace":key(&workspace)}),
        Ssh::Disconnect { workspace } => json!({"op":"disconnect","workspace":key(&workspace)}),
        Ssh::Forward(Forward::Add {
            workspace,
            remote_port,
            local_port,
            https,
        }) => {
            let spec = SshForwardSpec {
                id: uuid::Uuid::new_v4(),
                remote_port,
                local_port,
                https,
            };
            spec.validate().map_err(anyhow::Error::msg)?;
            json!({"op":"forward_add","workspace":key(&workspace),"spec":spec})
        }
        Ssh::Forward(Forward::Remove { id, workspace }) => {
            json!({"op":"forward_remove","workspace":key(&workspace),"id":id})
        }
        Ssh::Preview { id, workspace } => {
            json!({"op":"preview","workspace":key(&workspace),"id":id})
        }
    };
    Ok(json!({"verb":"ssh","request":request}))
}
fn chat(op: Chat) -> Result<Value> {
    let request = match op {
        Chat::List { workspace } => json!({"op":"list","workspace":workspace.as_deref().map(key)}),
        Chat::New { pane, agent, cwd } => {
            json!({"op":"new","pane":key(&pane),"agent":agent,"cwd":cwd.map(std::path::absolute).transpose()?})
        }
        Chat::Send { target, text } => {
            let text = chat_io::message(text)?;
            json!({"op":"send","target":target.json(),"text":text})
        }
        Chat::Status { target } | Chat::Wait { target, .. } => {
            json!({"op":"status","target":target.json()})
        }
        Chat::Read { target, turns } => json!({"op":"read","target":target.json(),"turns":turns}),
        Chat::Stop { target } => json!({"op":"stop","target":target.json()}),
        Chat::End { target } => json!({"op":"end","target":target.json()}),
    };
    Ok(json!({"verb":"chat","request":request}))
}
/// As the original CLI: done once no turn runs and nothing is queued, or the
/// chat is offline or its queue paused.
fn chat_wait(status: &Value, timeout: u64, json: bool) -> Result<()> {
    let start = std::time::Instant::now();
    loop {
        let reply = exchange(status.clone())?;
        if let Some(error) = reply["error"]["message"].as_str() {
            anyhow::bail!("{error}")
        }
        let value = &reply["chat"]["value"];
        let state = value["state"].as_str().unwrap_or_default();
        let done = state == "offline"
            || (state == "ready"
                && (value["queued"].as_u64().unwrap_or(0) == 0 || value["queue_paused"] == true));
        let code = if done {
            0
        } else if state == "waiting_input" {
            2
        } else if start.elapsed().as_secs() >= timeout {
            124
        } else {
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        };
        chat_io::print(value, json)?;
        std::process::exit(code);
    }
}
#[derive(Subcommand)]
enum Notifications {
    /// List notifications, oldest first.
    List {
        #[arg(long)]
        unread: bool,
    },
    /// Mark a notification read and focus its source tab.
    Open {
        id: uuid::Uuid,
    },
    #[command(name = "jump-to-unread")]
    JumpToUnread,
    #[command(name = "mark-read")]
    MarkRead {
        id: uuid::Uuid,
    },
    Clear,
}
#[derive(Subcommand)]
enum Workspace {
    Ls,
    Current,
    Focus {
        workspace: String,
    },
    New {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        team: bool,
        #[arg(long)]
        background: bool,
    },
}
fn key(input: &str) -> &str {
    input.split_once(':').map_or(input, |(_, value)| value)
}
fn request(action: Action) -> Result<Value> {
    use Action::*;
    let q = match action {
        ClaudeTeams { count, root, args } => {
            json!({"verb":"claude_teams","count":count,"args":args,"root":std::path::absolute(root.unwrap_or(std::env::current_dir()?))?})
        }
        Agent(mut op) => {
            let verb = match &mut op {
                self::Agent::Install { .. }
                | self::Agent::Doctor(_)
                | self::Agent::Uninstall { .. } => "desktop_integrations",
                self::Agent::Handoff { host_socket, .. }
                | self::Agent::StopHost { host_socket, .. } => {
                    // An authenticated profile token must never follow a caller-supplied pipe.
                    if let Some(path) = host_socket.take() {
                        ensure!(
                            std::env::var_os("FLOWMUX_SOCKET_PATH").as_deref()
                                == Some(path.as_os_str()),
                            "The selected host is not this desktop's authenticated endpoint"
                        );
                    }
                    "desktop_managed"
                }
                self::Agent::Run { cwd, .. } => {
                    *cwd = Some(std::path::absolute(
                        cwd.take().unwrap_or(std::env::current_dir()?),
                    )?);
                    "desktop_managed"
                }
                _ => "desktop_managed",
            };
            let mut packet = serde_json::to_value(op)?;
            packet["verb"] = json!(verb);
            if let Some(pane) = packet["pane"].as_str() {
                packet["pane"] = json!(key(pane));
            }
            packet
        }
        Doctor => json!({"verb":"desktop_integrations","action":"doctor"}),
        Fix => json!({"verb":"desktop_integrations","action":"fix"}),
        Hooks(self::Hooks::Setup { agent, flowmux_bin }) => {
            json!({"verb":"desktop_integrations","action":"hooks-setup","agent":agent,"flowmuxBin":flowmux_bin})
        }
        Hooks(self::Hooks::Uninstall { agent }) => {
            json!({"verb":"desktop_integrations","action":"hooks-uninstall","agent":agent})
        }
        Hooks(self::Hooks::RefreshShims) => {
            json!({"verb":"desktop_integrations","action":"refresh-shims"})
        }
        Hooks(self::Hooks::Doctor) => {
            json!({"verb":"desktop_integrations","action":"hooks-doctor"})
        }
        Hooks(_)
        | Identify { .. }
        | Capabilities
        | SessionName
        | NotifyStream { .. }
        | ListBrowsers
        | ImportCookies { .. }
        | Theme(_) => {
            unreachable!("handled before request construction")
        }
        Ping => json!({"verb":"ping"}),
        Agents {
            explain: true,
            surface,
        } => json!({"verb":"agent_explain","surface":surface}),
        Tree | Agents { .. } => json!({"verb":"workspace_tree"}),
        ReadScreen { pane } => json!({"verb":"pane_read_screen","pane":key(&pane)}),
        SendKeys { pane, keys } => json!({"verb":"pane_send_keys","pane":key(&pane),"keys":keys}),
        SendKey { pane, key: button } => {
            json!({"verb":"pane_send_keys","pane":key(&pane),"keys":keys::named_key_to_bytes(&button)?})
        }
        ResizePane { pane, ratio } => {
            ensure!(
                ratio.is_finite() && ratio > 0.0 && ratio < 1.0,
                "Expected a ratio between zero and one"
            );
            json!({"verb":"pane_resize","pane":key(&pane),"ratio":ratio})
        }
        Workspace(w) => match w {
            self::Workspace::Ls => json!({"verb":"workspace_list"}),
            self::Workspace::Current => json!({"verb":"workspace_current"}),
            self::Workspace::Focus { workspace } => {
                json!({"verb":"workspace_focus","workspace":key(&workspace)})
            }
            self::Workspace::New {
                root,
                name,
                background,
                team,
            } => {
                json!({"verb":"workspace_create","root":std::path::absolute(root)?,"name":name,"background":background,"team":team})
            }
        },
        NewTab {
            workspace,
            cwd,
            shell,
        } => {
            json!({"verb":"surface_create","workspace":key(&workspace),"cwd":cwd.map(std::path::absolute).transpose()?,"shell":shell})
        }
        TeamSpawn {
            pane,
            cwd,
            shell,
            role,
        } => {
            json!({"verb":"team_spawn","pane":key(&pane),"cwd":std::path::absolute(cwd)?,"shell":shell,"role":role})
        }
        ClosePane { pane } => json!({"verb":"pane_close","pane":key(&pane)}),
        CloseTab { surface, pane } => {
            json!({"verb":"surface_close","pane":key(&pane),"surface":key(&surface)})
        }
        FocusPane { pane } => json!({"verb":"pane_focus","pane":key(&pane)}),
        FocusTab { pane, surface } => {
            json!({"verb":"surface_focus","pane":key(&pane),"surface":key(&surface)})
        }
        Split { pane, down, .. } => {
            json!({"verb":"pane_split","pane":key(&pane),"direction":if down{"horizontal"}else{"vertical"}})
        }
        NotifyComplete {
            agent,
            message,
            pane,
        } => {
            return request(Notify {
                title: format!("{agent} ready"),
                level: "turn_completed".into(),
                text: None,
                body: Some(message.unwrap_or_else(|| "task complete".into())),
                pane,
            })
        }
        Notify {
            pane,
            title,
            level,
            text,
            body,
        } => {
            let body = text.or(body).unwrap_or_default();
            let level = if level == "attention" {
                "needs_input"
            } else {
                &level
            };
            let surface = if pane.is_none() {
                std::env::var("FLOWMUX_SURFACE_ID").ok()
            } else {
                None
            };
            json!({"verb":"notify","pane":pane.as_deref().map(key),"surface":surface,"title":title,"body":body,"level":level})
        }
        Notifications(n) => match n {
            self::Notifications::List { unread } => {
                json!({"verb":"notifications_list","unread_only":unread})
            }
            self::Notifications::Open { id } => {
                json!({"verb":"notification_open","notification_id":id})
            }
            self::Notifications::JumpToUnread => json!({"verb":"notification_jump_to_unread"}),
            self::Notifications::MarkRead { id } => {
                json!({"verb":"notification_mark_read","notification_id":id})
            }
            self::Notifications::Clear => json!({"verb":"notifications_clear"}),
        },
        Browser {
            action,
            surface,
            task,
            receipt,
        } => action.packet(surface.as_deref(), task, receipt)?,
        Ssh(op) => ssh(op)?,
        Chat(op) => chat(op)?,
    };
    packet(q)
}
fn packet(mut q: Value) -> Result<Value> {
    #[cfg(windows)]
    if std::env::var_os("FLOWMUX_CLI_TOKEN").is_some()
        || matches!(
            q["verb"].as_str(),
            Some(
                "pane_read_screen"
                    | "ssh"
                    | "chat"
                    | "team_spawn"
                    | "desktop_managed"
                    | "desktop_integrations"
                    | "claude_teams"
                    | "pane_send_keys"
                    | "pane_close"
                    | "surface_close"
                    | "agent_lifecycle_update"
            )
        )
    {
        q["token"] =
            json!(std::env::var("FLOWMUX_CLI_TOKEN").context("Run inside a Flowmux terminal")?);
    }
    q["kind"] = json!("request");
    q["id"] = json!(1);
    Ok(q)
}
#[cfg(windows)]
fn connect(endpoint: &str) -> Result<std::fs::File> {
    let suffix = endpoint
        .strip_prefix(r"\\.\pipe\flowmux-")
        .context("Not a desktop pipe")?;
    let suffix = suffix.strip_prefix("origin-").unwrap_or(suffix);
    ensure!(
        suffix.len() == 36 && suffix.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
        "Invalid pipe name"
    );
    // Simultaneous provider hooks can arrive between accept and creation
    // of the next pipe instance. Only retry open, never a submitted request.
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint)
        {
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return Ok(result?),
        }
    }
}
#[cfg(unix)]
fn connect(endpoint: &str) -> Result<std::os::unix::net::UnixStream> {
    Ok(std::os::unix::net::UnixStream::connect(endpoint)?)
}
#[cfg(windows)]
fn start_desktop() -> Result<bool> {
    let mut args = std::env::args_os().skip(1);
    let arg = args.next();
    if args.next().is_some() || arg.as_deref().is_some_and(|s| s != "--first-screen") {
        return Ok(false);
    }
    let cli = std::env::current_exe()?;
    if !cli.ends_with("resources/app/bin/cli/flowmux.exe") {
        return Ok(false);
    }
    let mut app = std::process::Command::new(cli.ancestors().nth(5).unwrap().join("Flowmux.exe"));
    app.args(arg)
        .spawn()
        .context("Start the installed Flowmux desktop")?;
    Ok(true)
}

fn main() -> Result<()> {
    #[cfg(windows)]
    if start_desktop()? {
        return Ok(());
    }
    let args = Cli::parse();
    // Resolve the override once before starting any readers or dispatching
    // identify, hooks or batch operations. All use the same authenticated IPC.
    if let Some(endpoint) = &args.socket {
        if std::env::var_os("FLOWMUX_CLI_TOKEN").is_some() {
            if let Ok(inherited) = std::env::var("FLOWMUX_SOCKET_PATH") {
                ensure!(
                    endpoint == &inherited,
                    "Cannot forward a terminal token to another desktop"
                );
            }
        }
        std::env::set_var("FLOWMUX_SOCKET_PATH", endpoint);
    }
    // Clap reads pane defaults from the environment. Reparse after following a moved chat.
    let args = if cli_context::refresh_chat(&args.command)? {
        if matches!(args.command, Action::Identify { .. }) {
            return cli_context::identify(None, None, false, args.json);
        }
        Cli::parse()
    } else {
        args
    };
    match &args.command {
        Action::NotifyStream { pane } => return cli_local::notify_stream(pane.as_deref()),
        Action::ListBrowsers => {
            cli_local::list_browsers();
            return Ok(());
        }
        Action::ImportCookies { .. } => anyhow::bail!("Use the browser tab's Import cookies button to select a source and approve access. No cookies were read or imported."),
        Action::Theme(op) => return cli_local::theme(op),
        Action::Capabilities => {
            cli_context::print_capabilities(args.json);
            return Ok(());
        }
        Action::Identify { session, agent } => {
            return cli_context::identify(session.as_deref(), agent.as_deref(), false, args.json)
        }
        Action::SessionName => return cli_context::identify(None, None, true, args.json),
        _ => {}
    }
    // Antigravity reads a single JSON decision even outside Flowmux.
    let event = match &args.command {
        Action::Hooks(op) => op.event(),
        _ => None,
    };
    if let Some(("antigravity", e)) = event {
        if !args.json {
            println!(
                "{}",
                if e.event == "stop" {
                    r#"{"decision":""}"#
                } else {
                    "{}"
                }
            );
        }
    }
    let hook = event.is_some();
    if hook
        && (std::env::var_os("FLOWMUX_CHAT_SESSION").is_some()
            || std::env::var_os("FLOWMUX_SOCKET_PATH").is_none())
    {
        return Ok(());
    }
    let compact = matches!(&args.command,Action::Browser{action,..} if action.compact());
    let agents = matches!(&args.command, Action::Agents { .. });
    let recorded = match &args.command {
        Action::Browser {
            action,
            surface,
            task,
            receipt,
        } => match action.as_ref() {
            cli_browser::Op::Record {
                pane,
                path,
                seconds,
                fps,
            } => {
                ensure!(
                    task.is_none() && !receipt.enabled,
                    "record does not accept --task or --receipt; it returns its own capture result"
                );
                Some(cli_record::record(
                    key(pane),
                    surface.as_deref().map(key),
                    path,
                    *seconds,
                    *fps,
                )?)
            }
            _ => None,
        },
        _ => None,
    };
    if let Action::Chat(Chat::Wait { timeout, .. }) = &args.command {
        let timeout = *timeout;
        return chat_wait(&request(args.command)?, timeout, args.json);
    }
    let mut notify = None;
    let mut result = match recorded {
        Some(value) => json!({"browser_result":{"value":value.to_string()}}),
        None => match (cli_batch::try_run(&args.command)?, args.command) {
            (Some(batch), _) => json!({"browser_result":{"value":batch.to_string()}}),
            (None, Action::Hooks(op)) if hook => {
                let (agent, e) = op.event().unwrap();
                let requests = cli_hooks::request(
                    agent,
                    &e.event,
                    e.payload.as_deref(),
                    e.surface.clone().context("Missing hook surface")?,
                    e.pane.clone(),
                )?;
                notify = requests.notify;
                exchange(packet(requests.hook)?)?
            }
            (None, command) => exchange(request(command)?)?,
        },
    };
    if let Some(error) = result["error"]["message"].as_str() {
        anyhow::bail!("{error}")
    }
    // As the native CLI, notify best-effort once the desktop accepted the hook.
    if let Some(notify) = notify {
        let _ = packet(notify).and_then(exchange);
    }
    if let Some(report) = result.get("integrations") {
        println!(
            "{}",
            if args.json {
                report.to_string()
            } else {
                serde_json::to_string_pretty(report)?
            }
        );
        if report["ok"] == false {
            std::process::exit(1)
        }
        return Ok(());
    }
    if hook && !args.json {
        return Ok(());
    }
    if let Some(reply) = result.get("chat") {
        return chat_io::print(&reply["value"], args.json);
    }
    if let Some(reply) = result.get("ssh") {
        println!("{}", reply["value"]);
        return Ok(());
    }
    if compact {
        cli_browser::shorten(&mut result)?;
    }
    if let Some(reply) = result.get("agent_explanations") {
        println!("{}", reply["agents"]);
        return Ok(());
    }
    if agents {
        let mut rows = vec![];
        let mut chats = 0;
        for w in result["tree"]["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for p in w["panes"].as_array().into_iter().flatten() {
                for t in p["tabs"].as_array().into_iter().flatten() {
                    chats += usize::from(t["kind"] == "chat");
                    let a = &t["agent"];
                    if a.is_object() {
                        let status: flowmux_core::AgentStatus =
                            serde_json::from_value(a["status"].clone())?;
                        let waits: Vec<flowmux_core::AgentWaitSummary> =
                            serde_json::from_value(a["pending_waits"].clone()).unwrap_or_default();
                        rows.push(json!({"workspace":w["name"],"workspace_id":w["id"],"root":w["root"],"pane":p["id"],"tab":t["id"],
                        "agent":a["name"],"status":status,"identity_source":a["source"],"status_evidence":a["status_evidence"],
                        "turn_outcome":a["turn_outcome"],"pending_waits":waits,"status_text":a["status_text"],
                        "attention":flowmux_core::agent_attention(status,status != flowmux_core::AgentStatus::Done,None,&waits),
                        "session_name":a["session_name"],"messaging":false}));
                    }
                }
            }
        }
        println!("{}", Value::from(rows));
        // This list is always JSON, so the note stays out of it.
        if chats > 0 && !args.json {
            eprintln!("Chat tabs: {chats}. List them with `flowmux chat list`.");
        }
        return Ok(());
    }
    let obj = result.as_object_mut().unwrap();
    obj.remove("id");
    obj.remove("kind");
    if !args.json {
        if let Some(value) = result["browser_bool_result"]["value"].as_bool() {
            println!("{value}");
            return Ok(());
        }
        if result.get("browser_ok").is_some() {
            println!("ok");
            return Ok(());
        }
        if let Some(text) = result["screen_contents"]["text"].as_str() {
            print!("{text}");
            return Ok(());
        }
        if let Some(value) = result["workspace_current"]["id"]
            .as_str()
            .or_else(|| result["browser_result"]["value"].as_str())
        {
            println!("{value}");
            return Ok(());
        }
        if let Some(list) = result["notifications"]["entries"].as_array() {
            for n in list {
                println!(
                    "{} {} {}",
                    n["id"].as_str().unwrap_or_default(),
                    if n["read"] == true { "read" } else { "unread" },
                    n["title"].as_str().unwrap_or_default()
                );
            }
            return Ok(());
        }
        if let Some(list) = result["tree"]["workspaces"].as_array() {
            for w in list {
                println!(
                    "{} {}",
                    w["id"].as_str().unwrap_or_default(),
                    w["name"].as_str().unwrap_or_default()
                );
                for p in w["panes"].as_array().into_iter().flatten() {
                    println!("  pane:{}", p["id"].as_str().unwrap_or_default());
                    for t in p["tabs"].as_array().into_iter().flatten() {
                        println!(
                            "    {} {} {}",
                            if t["active"] == true { "*" } else { " " },
                            t["id"].as_str().unwrap_or_default(),
                            t["title"].as_str().unwrap_or_default()
                        );
                    }
                }
            }
            return Ok(());
        }
    }
    println!("{result}");
    Ok(())
}

fn exchange(msg: Value) -> Result<Value> {
    let endpoint = std::env::var("FLOWMUX_SOCKET_PATH").context("Run inside a Flowmux terminal")?;
    let mut io = connect(&endpoint)?;
    writeln!(io, "{msg}")?;
    let mut line = String::new();
    BufReader::new(io.take(cli_limits::response_bytes(&msg))).read_line(&mut line)?;
    let result: Value = serde_json::from_str(&line)?;
    ensure!(
        result["id"] == 1 && result["kind"] == "response",
        "Unexpected IPC response"
    );
    Ok(result)
}

#[cfg(all(test, windows))]
#[test]
fn simultaneous_hook_waits_for_the_next_pipe_instance() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let name = format!(r"\\.\pipe\flowmux-origin-{}", uuid::Uuid::new_v4());
    let _first = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)
        .unwrap();
    let _busy = connect(&name).unwrap();
    let endpoint = name.clone();
    let waiting = std::thread::spawn(move || connect(&endpoint));
    std::thread::sleep(std::time::Duration::from_millis(50));
    let _next = ServerOptions::new().create(&name).unwrap();
    waiting.join().unwrap().unwrap();
}

#[cfg(all(test, unix))]
#[test]
fn ssh_and_chat_requests_parse_as_the_original_cli_sends_them() {
    use flowmux_ipc::protocol::{ChatRequest, Payload, Request, SshRequest};
    let parse = |line: String| {
        let cli = Cli::try_parse_from(line.split(' ')).unwrap();
        let q = request(cli.command).unwrap();
        match serde_json::from_value::<flowmux_ipc::protocol::Envelope>(q)
            .unwrap()
            .payload
        {
            Payload::Request(request) => request,
            _ => panic!("expected a request"),
        }
    };
    let id = uuid::Uuid::new_v4();
    let Request::Ssh {
        request: SshRequest::Create {
            config, command, ..
        },
    } = parse("flowmux ssh dev@example.com --port 2222 --cwd /srv -- make test".into())
    else {
        panic!("expected SSH create")
    };
    assert_eq!(config.target.user.as_deref(), Some("dev"));
    assert_eq!(config.target.port, Some(2222));
    assert_eq!(config.cwd.as_deref(), Some("/srv"));
    assert_eq!(command, ["make", "test"]);
    assert!(matches!(
        parse(format!("flowmux ssh forward add --workspace {id} --remote-port 3000")),
        Request::Ssh { request: SshRequest::ForwardAdd { workspace, spec } }
            if workspace.0 == id && spec.remote_port == 3000
    ));
    assert!(matches!(
        parse(format!("flowmux chat send --pane pane:{id} hello")),
        Request::Chat { request: ChatRequest::Send { target, text } }
            if target.pane.map(|p| p.0) == Some(id) && text == "hello"
    ));
    assert!(matches!(
        parse(format!("flowmux chat wait --surface {id}")),
        Request::Chat { request: ChatRequest::Status { target } }
            if target.surface.map(|s| s.0) == Some(id)
    ));
}
