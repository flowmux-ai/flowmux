// SPDX-License-Identifier: GPL-3.0-or-later
//! `flowmux chat …`: drive a window's chat tabs. Messages go through the
//! visible chat so the user sees them; reads come from the saved history.

use anyhow::bail;
use clap::{Args, Subcommand};
use flowmux_core::{PaneId, SurfaceId, WorkspaceId};
use flowmux_ipc::client::Client;
use flowmux_ipc::protocol::{ChatRequest, ChatTarget, Request, Response};
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Args, Clone, Copy)]
pub(crate) struct Target {
    /// Chat tab (surface UUID from `flowmux chat list`).
    #[arg(long)]
    surface: Option<SurfaceId>,
    /// Pane whose active tab is the chat (`pane:<uuid>` or bare UUID).
    #[arg(long)]
    pane: Option<PaneId>,
}

impl From<Target> for ChatTarget {
    fn from(target: Target) -> Self {
        Self {
            pane: target.pane,
            surface: target.surface,
        }
    }
}

#[derive(Subcommand, Clone)]
pub(crate) enum ChatOp {
    /// List chat tabs with their agent, pane and state.
    List {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    /// Open a chat tab in a pane with the agent's default settings.
    New {
        /// Pane to add the tab to; defaults to `FLOWMUX_PANE_ID`.
        #[arg(long)]
        pane: Option<PaneId>,
        /// Codex, Claude, OpenCode, Gemini, Cline or Antigravity.
        #[arg(long)]
        agent: String,
        /// Working directory; defaults to the pane's.
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Send a message (`-` reads stdin). A running turn queues it.
    Send {
        #[command(flatten)]
        target: Target,
        text: String,
    },
    /// Print the chat's state and its last turn.
    Status {
        #[command(flatten)]
        target: Target,
    },
    /// Print recent turns: prompt, answer and outcome.
    Read {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value_t = 1)]
        turns: usize,
    },
    /// Wait until the running turn and the queue finish, then print the last
    /// turn. Exits 2 while the chat waits for the user's input, 124 on timeout.
    Wait {
        #[command(flatten)]
        target: Target,
        /// Seconds.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Stop the running turn.
    Stop {
        #[command(flatten)]
        target: Target,
    },
    /// End the agent session; the conversation stays in Agent sessions.
    End {
        #[command(flatten)]
        target: Target,
    },
}

pub(crate) async fn run(
    op: ChatOp,
    pane: Option<PaneId>,
    client: Client,
    json: bool,
) -> anyhow::Result<()> {
    let request = match op {
        ChatOp::List { workspace } => ChatRequest::List { workspace },
        ChatOp::New { agent, cwd, .. } => ChatRequest::New {
            pane: pane.ok_or_else(|| {
                anyhow::anyhow!("no pane: pass --pane pane:<uuid> or set FLOWMUX_PANE_ID")
            })?,
            agent,
            cwd: cwd.map(std::path::absolute).transpose()?,
        },
        ChatOp::Send { target, text } => ChatRequest::Send {
            target: target.into(),
            text: if text == "-" {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text)?;
                text
            } else {
                text
            },
        },
        ChatOp::Status { target } => ChatRequest::Status {
            target: target.into(),
        },
        ChatOp::Read { target, turns } => ChatRequest::Read {
            target: target.into(),
            turns,
        },
        ChatOp::Wait { target, timeout } => {
            return wait(&client, target.into(), Duration::from_secs(timeout), json).await
        }
        ChatOp::Stop { target } => ChatRequest::Stop {
            target: target.into(),
        },
        ChatOp::End { target } => ChatRequest::End {
            target: target.into(),
        },
    };
    let value = call(&client, request).await?;
    print(&value, json)
}

async fn call(client: &Client, request: ChatRequest) -> anyhow::Result<Value> {
    match client.call(Request::Chat { request }).await? {
        Response::Chat { value } => Ok(value),
        Response::Error(error) => bail!("{error:?}"),
        other => bail!("unexpected response: {other:?}"),
    }
}

/// Done once no turn runs and nothing is queued; the queue starts its next
/// turn as soon as one finishes. An offline chat, or one whose queue is paused, sends
/// nothing more by itself, so it is done too.
async fn wait(
    client: &Client,
    target: ChatTarget,
    timeout: Duration,
    json: bool,
) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let status = call(client, ChatRequest::Status { target }).await?;
        let state = status["state"].as_str().unwrap_or_default();
        let queued = status["queued"].as_u64().unwrap_or(0);
        let paused = status["queue_paused"].as_bool().unwrap_or(false);
        let done = state == "offline" || (state == "ready" && (queued == 0 || paused));
        if done || state == "waiting_input" {
            print(&status, json)?;
            if state == "waiting_input" {
                std::process::exit(2);
            }
            return Ok(());
        }
        if Instant::now() >= deadline {
            print(&status, json)?;
            std::process::exit(124);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn print(value: &Value, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string(value)?);
        return Ok(());
    }
    let turns = value["turns"].as_array().cloned().or_else(|| {
        value
            .get("last_turn")
            .filter(|turn| !turn.is_null())
            .map(|turn| vec![turn.clone()])
    });
    if let Some(state) = value["state"].as_str() {
        println!("state: {state}");
    }
    match (value, turns) {
        (Value::Array(chats), _) => {
            for chat in chats {
                println!(
                    "{}  pane:{}  {}  {}  {}",
                    chat["surface"].as_str().unwrap_or_default(),
                    chat["pane"].as_str().unwrap_or_default(),
                    chat["agent"].as_str().unwrap_or_default(),
                    chat["state"].as_str().unwrap_or_default(),
                    chat["cwd"].as_str().unwrap_or_default(),
                );
            }
        }
        (_, Some(turns)) => {
            for turn in turns {
                println!("> {}", turn["prompt"].as_str().unwrap_or_default());
                for steered in turn["steered"].as_array().into_iter().flatten() {
                    println!("> {}", steered.as_str().unwrap_or_default());
                }
                println!("{}", turn["answer"].as_str().unwrap_or_default());
                for title in turn["waiting_for"].as_array().into_iter().flatten() {
                    println!(
                        "[waiting for input: {}]",
                        title.as_str().unwrap_or_default()
                    );
                }
                println!("[{}]", turn["status"].as_str().unwrap_or("running"));
            }
        }
        (value, None) => {
            if let Some(result) = value["result"].as_str() {
                println!("{result}");
            } else if value["state"].is_null() {
                println!("{}", serde_json::to_string_pretty(value)?);
            }
        }
    }
    Ok(())
}
