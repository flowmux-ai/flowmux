// SPDX-License-Identifier: GPL-3.0-or-later
//! `flowmux chat …`: list, open, message and read this window's chat tabs.

use super::*;
use crate::ui::chat_pane::{ChatPane, Submitted};
use crate::ui::chat_runtime::{self, Catalog, Provider, Settings};
use flowmux_ipc::protocol::{ChatRequest, ChatTarget};
use flowmux_state::chat_history::{Record, TextKind};
use serde_json::{json, Value};

impl WindowController {
    pub(super) async fn dispatch_chat(&self, request: ChatRequest) -> Result<Value, String> {
        match request {
            ChatRequest::List { workspace } => Ok(self.list_chats(workspace)),
            ChatRequest::New { pane, agent, cwd } => self.open_chat(pane, &agent, cwd).await,
            ChatRequest::Send { target, text } => {
                let (_, surface, chat) = self.chat_target(target)?;
                let result = match chat.control_send(text)? {
                    Submitted::Sent => "sent",
                    Submitted::Queued => "queued",
                };
                Ok(json!({ "surface": surface, "result": result }))
            }
            ChatRequest::Status { target } => {
                let (pane, surface, chat) = self.chat_target(target)?;
                let mut status = self.chat_entry(pane, surface, &chat);
                let last = chat_turns(chat.history_id(), 1).await?.pop();
                status["last_turn"] = last.unwrap_or(Value::Null);
                Ok(status)
            }
            ChatRequest::Read { target, turns } => {
                let (_, surface, chat) = self.chat_target(target)?;
                Ok(json!({
                    "surface": surface,
                    "state": chat.control_state(),
                    "turns": chat_turns(chat.history_id(), turns.max(1)).await?,
                }))
            }
            ChatRequest::Stop { target } => {
                let (_, surface, chat) = self.chat_target(target)?;
                chat.control_stop()?;
                Ok(json!({ "surface": surface, "result": "stopping" }))
            }
            ChatRequest::End { target } => {
                let (_, surface, chat) = self.chat_target(target)?;
                chat.control_end()?;
                Ok(json!({ "surface": surface, "result": "ending" }))
            }
            ChatRequest::Resolve { history } => {
                let registry = self.pane_registry.borrow();
                let (surface, _) = registry
                    .chats
                    .iter()
                    .find(|(_, chat)| chat.history_id() == history)
                    .ok_or("This window does not show that chat.")?;
                let pane = registry.pane_for_surface(*surface);
                Ok(json!({
                    "pane": pane,
                    "surface": surface,
                    "workspace": pane.and_then(|pane| registry.workspace_of_pane(pane)),
                    "socket": flowmux_config::paths::runtime_socket_for_pid(std::process::id()),
                }))
            }
        }
    }

    fn chat_target(&self, target: ChatTarget) -> Result<(PaneId, SurfaceId, ChatPane), String> {
        let registry = self.pane_registry.borrow();
        let surface = match (target.surface, target.pane) {
            (Some(surface), _) => surface,
            (None, Some(pane)) => registry
                .active_surface(pane)
                .filter(|surface| registry.chats.contains_key(surface))
                .ok_or_else(|| format!("pane {pane} has no active chat tab"))?,
            (None, None) => return Err("Name a chat tab with --surface or --pane.".into()),
        };
        let chat = registry
            .chats
            .get(&surface)
            .ok_or_else(|| format!("chat tab not found: {surface}"))?
            .clone();
        let pane = registry
            .pane_for_surface(surface)
            .ok_or_else(|| format!("chat tab not found: {surface}"))?;
        if target.pane.is_some_and(|expected| expected != pane) {
            return Err(format!(
                "chat tab {surface} is not in pane {}",
                target.pane.unwrap()
            ));
        }
        Ok((pane, surface, chat))
    }

    fn chat_entry(&self, pane: PaneId, surface: SurfaceId, chat: &ChatPane) -> Value {
        let registry = self.pane_registry.borrow();
        json!({
            "surface": surface,
            "pane": pane,
            "workspace": registry.workspace_of_pane(pane),
            "history": chat.history_id(),
            "agent": chat.agent_name(),
            "cwd": chat.cwd(),
            "state": chat.control_state(),
            "queued": chat.queued(),
            "queue_paused": chat.queue_paused(),
            "notice": chat.notice(),
            "context": chat.context_usage().map(|(used, window)| json!({ "used": used, "window": window })),
        })
    }

    fn list_chats(&self, workspace: Option<WorkspaceId>) -> Value {
        let chats: Vec<_> = {
            let registry = self.pane_registry.borrow();
            registry
                .chats
                .iter()
                .filter_map(|(&surface, chat)| {
                    let pane = registry.pane_for_surface(surface)?;
                    (workspace.is_none() || registry.workspace_of_pane(pane) == workspace)
                        .then(|| (pane, surface, chat.clone()))
                })
                .collect()
        };
        Value::Array(
            chats
                .into_iter()
                .map(|(pane, surface, chat)| self.chat_entry(pane, surface, &chat))
                .collect(),
        )
    }

    /// Opens a chat tab without the Add Chat dialog, with the agent's defaults.
    /// Elevated access still needs the user's confirmation in the chat.
    async fn open_chat(
        &self,
        pane: PaneId,
        agent: &str,
        cwd: Option<PathBuf>,
    ) -> Result<Value, String> {
        let provider = Provider::ALL
            .into_iter()
            .find(|provider| provider.name().eq_ignore_ascii_case(agent))
            .ok_or_else(|| format!("unknown chat agent: {agent}"))?;
        if self
            .pane_registry
            .borrow()
            .workspace_of_pane(pane)
            .is_none()
        {
            return Err(format!("pane not found: {pane}"));
        }
        if self.pane_registry.borrow().is_ssh_pane(pane) {
            return Err("Chats open in local panes only.".into());
        }
        let cwd = match cwd {
            Some(cwd) => cwd,
            None => self
                .file_browser_root_for_pane(pane)
                .await
                .ok_or("Pass --cwd: the pane has no working directory.")?,
        };
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(format!(
                "not an existing absolute directory: {}",
                cwd.display()
            ));
        }
        let runtime = self
            .tokio_handle
            .as_ref()
            .ok_or("Chat runtime unavailable.")?;
        let available = runtime
            .spawn(chat_runtime::available())
            .await
            .unwrap_or_default();
        if !available.contains(&provider) {
            return Err(format!(
                "{} is not installed or does not support chat on this machine.",
                provider.name()
            ));
        }
        let chat = self
            .add_chat_surface(pane, provider.name().into(), cwd, None)
            .await
            .ok_or("The chat tab could not be opened.")?;
        chat.connect_started(Catalog::default(), Settings::default());
        let surface = {
            let registry = self.pane_registry.borrow();
            registry
                .chats
                .iter()
                .find(|(_, open)| open.history_id() == chat.history_id())
                .map(|(surface, _)| *surface)
        }
        .ok_or("The chat tab could not be opened.")?;
        Ok(self.chat_entry(pane, surface, &chat))
    }
}

async fn chat_turns(history: SurfaceId, last: usize) -> Result<Vec<Value>, String> {
    if last == 0 {
        return Ok(Vec::new());
    }
    // Only the turns asked for are read, as a waiting CLI asks every half second.
    let records = gtk::gio::spawn_blocking(move || {
        flowmux_state::chat_history::Store::existing()?.map_or(Ok(Default::default()), |store| {
            store.load_tail(history, None, last)
        })
    })
    .await
    .map_err(|_| "Reading the chat history failed.".to_string())?
    .map_err(|error| format!("Reading the chat history failed: {error}"))?
    .history
    .records;
    let mut turns = summarize(records);
    let skip = turns.len().saturating_sub(last);
    Ok(turns.drain(skip..).collect())
}

/// Turns as prompt, answer text and outcome; `status` is null while running.
fn summarize(records: Vec<Record>) -> Vec<Value> {
    struct Turn {
        prompt: String,
        steered: Vec<String>,
        answers: Vec<(String, String)>,
        waiting: Vec<(String, String)>,
        status: Option<String>,
        detail: Option<String>,
    }
    let mut turns: Vec<Turn> = Vec::new();
    for record in records {
        match record {
            Record::Begin {
                prompt,
                steer: false,
                ..
            } => turns.push(Turn {
                prompt,
                steered: Vec::new(),
                answers: Vec::new(),
                waiting: Vec::new(),
                status: None,
                detail: None,
            }),
            record => {
                let Some(turn) = turns.last_mut() else {
                    continue;
                };
                match record {
                    Record::Begin { prompt, .. } => turn.steered.push(prompt),
                    // A subagent's words are not the chat's answer.
                    Record::Text {
                        id,
                        kind: TextKind::Answer,
                        text,
                        append,
                        parent: None,
                    } => match turn.answers.iter_mut().find(|(known, _)| *known == id) {
                        Some((_, existing)) if append => existing.push_str(&text),
                        Some((_, existing)) => *existing = text,
                        None => turn.answers.push((id, text)),
                    },
                    Record::Prompt(prompt) => turn.waiting.push((prompt.id, prompt.title)),
                    Record::Resolved { id, .. } => turn.waiting.retain(|(known, _)| *known != id),
                    Record::Finished { status, detail, .. } => {
                        turn.waiting.clear();
                        turn.status = Some(status);
                        turn.detail = detail;
                    }
                    _ => {}
                }
            }
        }
    }
    turns
        .into_iter()
        .map(|turn| {
            json!({
                "prompt": turn.prompt,
                "steered": turn.steered,
                "answer": turn.answers.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("\n\n"),
                "waiting_for": turn.waiting.into_iter().map(|(_, title)| title).collect::<Vec<_>>(),
                "status": turn.status,
                "detail": turn.detail,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: &str, text: &str, append: bool) -> Record {
        Record::Text {
            id: id.into(),
            kind: TextKind::Answer,
            text: text.into(),
            append,
            parent: None,
        }
    }

    #[test]
    fn summary_merges_streamed_text_and_reports_outcome() {
        let begin = |prompt: &str| Record::Begin {
            prompt: prompt.into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        };
        let permission = Record::Prompt(flowmux_state::chat_history::Prompt {
            id: "permission".into(),
            title: "Allow?".into(),
            detail: String::new(),
            choices: Vec::new(),
            questions: Vec::new(),
            markdown: false,
        });
        let turns = summarize(vec![
            begin("first"),
            text("m:1", "Hel", true),
            text("m:1", "lo", true),
            text("m:1", "Hello.", false),
            text("n:0", "Done", true),
            permission.clone(),
            Record::Finished {
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
            begin("second"),
            text("o:0", "Work", true),
            permission,
        ]);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0]["prompt"], "first");
        assert_eq!(turns[0]["answer"], "Hello.\n\nDone");
        assert_eq!(turns[0]["status"], "Completed");
        assert_eq!(turns[1]["answer"], "Work");
        assert!(turns[1]["status"].is_null());
        assert_eq!(turns[0]["waiting_for"], json!([]));
        assert_eq!(turns[1]["waiting_for"], json!(["Allow?"]));
    }
}
