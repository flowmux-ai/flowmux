// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI for the desktop named pipe. Unix builds continue using flowmuxctl.
// Use the original CLI's key names and escape sequences.
#[path = "../cli_hooks.rs"]
mod cli_hooks;
#[cfg(windows)]
#[path = "../hook_clock.rs"]
mod hook_clock;
#[path = "../../../flowmux-cli/src/keys.rs"]
mod keys;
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
#[command(name = "flowmux", version, about = "Control the local Flowmux desktop")]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    Hooks {
        #[arg(value_parser=["claude","codex","opencode"])]
        agent: String,
        event: String,
        #[arg(long, env = "FLOWMUX_SURFACE_ID")]
        surface: Option<String>,
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: Option<String>,
    },
    Ping,
    #[command(alias = "list-panes")]
    Tree,
    /// List live AI agents, as the original CLI's `agents --json`.
    Agents,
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
        Hooks { .. } => unreachable!("hooks send their own requests"),
        Ping => json!({"verb":"ping"}),
        Tree | Agents => json!({"verb":"workspace_tree"}),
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
                    | "team_spawn"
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
fn main() -> Result<()> {
    let args = Cli::parse();
    let hook = matches!(&args.command, Action::Hooks { .. });
    if hook && std::env::var_os("FLOWMUX_SOCKET_PATH").is_none() {
        return Ok(());
    }
    let compact = matches!(&args.command,Action::Browser{action,..} if action.compact());
    let agents = matches!(&args.command, Action::Agents);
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
    let mut notify = None;
    let mut result = match recorded {
        Some(value) => json!({"browser_result":{"value":value.to_string()}}),
        None => match (cli_batch::try_run(&args.command)?, args.command) {
            (Some(batch), _) => json!({"browser_result":{"value":batch.to_string()}}),
            (
                None,
                Action::Hooks {
                    agent,
                    event,
                    surface,
                    pane,
                },
            ) => {
                let requests = cli_hooks::request(
                    &agent,
                    &event,
                    surface.context("Missing hook surface")?,
                    pane,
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
    if hook && !args.json {
        return Ok(());
    }
    if compact {
        cli_browser::shorten(&mut result)?;
    }
    if agents {
        let mut rows = vec![];
        for w in result["tree"]["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for p in w["panes"].as_array().into_iter().flatten() {
                for t in p["tabs"].as_array().into_iter().flatten() {
                    let a = &t["agent"];
                    if a.is_object() {
                        rows.push(json!({"workspace":w["name"],"workspace_id":w["id"],"root":w["root"],"pane":p["id"],"tab":t["id"],"agent":a["name"],"status":a["status"],"identity_source":a["source"]}));
                    }
                }
            }
        }
        println!("{}", Value::from(rows));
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
    BufReader::new(io.take(4 * 1024 * 1024)).read_line(&mut line)?;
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
