// SPDX-License-Identifier: GPL-3.0-or-later
use anyhow::{ensure, Context};
use flowmux_core::{PaneId, SurfaceId, WorkspaceId};
use serde_json::Value;
use std::io::Read;

pub(crate) struct DesktopChat {
    pub surface: SurfaceId,
    pub instance: uuid::Uuid,
    pub agent: Option<String>,
    pub session_id: Option<String>,
}

impl DesktopChat {
    pub fn current(session: Option<&str>, agent: Option<&str>) -> anyhow::Result<Option<Self>> {
        let Some(instance) = std::env::var_os("FLOWMUX_CHAT_INSTANCE") else {
            return Ok(None);
        };
        let current = std::env::var("CODEX_THREAD_ID")
            .or_else(|_| std::env::var("CODEX_SESSION_ID"))
            .ok();
        if let (Some(requested), Some(current)) = (session, current.as_deref()) {
            ensure!(requested == current, "Different Codex chat session");
        }
        Ok(Some(Self {
            surface: std::env::var("FLOWMUX_SURFACE_ID")?.parse()?,
            instance: instance
                .to_str()
                .context("Invalid chat instance")?
                .parse()?,
            agent: agent.map(str::to_owned),
            session_id: session.map(str::to_owned).or(current),
        }))
    }

    /// Refresh only this CLI invocation. The long-lived provider keeps its original environment.
    pub fn apply(&self, location: &Value) -> anyhow::Result<()> {
        ensure!(
            location["surface"] == self.surface.to_string(),
            "No matching live chat session"
        );
        let pane: PaneId = serde_json::from_value(location["pane"].clone())?;
        let workspace: WorkspaceId = serde_json::from_value(location["workspace"].clone())?;
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
        std::env::set_var("FLOWMUX_WORKSPACE_ID", workspace.to_string());
        std::env::set_var("FLOWMUX_TAB_ID", workspace.to_string());
        Ok(())
    }
}

pub(crate) fn message(text: String) -> anyhow::Result<String> {
    const LIMIT: usize = 128 * 1024;
    let bytes = if text == "-" {
        let mut bytes = Vec::new();
        std::io::stdin()
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)?;
        bytes
    } else {
        text.into_bytes()
    };
    anyhow::ensure!(
        bytes.len() <= LIMIT,
        "The message is too long. Limit messages to 128 KiB."
    );
    Ok(String::from_utf8(bytes)?)
}

pub(crate) fn print(value: &Value, json: bool) -> anyhow::Result<()> {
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
