// SPDX-License-Identifier: GPL-3.0-or-later
//! Accept the hook syntax used by the native CLI. Keep only a shortened agent
//! message for the native CLI's notifications. Discard prompt text, tool
//! output and unrecognized metadata while streaming stdin.
use super::*;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    #[serde(
        alias = "thread_id",
        alias = "thread-id",
        alias = "sessionID",
        alias = "sessionId",
        alias = "conversationId"
    )]
    session_id: String,
    #[serde(rename = "taskId")]
    task_id: Option<String>,
    #[serde(rename = "sessionContext")]
    cline_context: Option<ClineContext>,
    #[serde(alias = "fullyIdle")]
    fully_idle: Option<bool>,
    #[serde(alias = "turn-id")]
    turn_id: Option<String>,
    agent_id: Option<String>,
    parent_agent_id: Option<String>,
    source: Option<String>,
    tool_use_id: Option<String>,
    tool_name: Option<String>,
    notification_type: Option<String>,
    error: Option<String>,
    message: Option<String>,
    #[serde(
        alias = "last-assistant-message",
        alias = "prompt_response",
        alias = "finalModelOutput"
    )]
    last_assistant_message: Option<String>,
    permission_mode: Option<String>,
    cwd: Option<PathBuf>,
}

#[derive(Deserialize)]
struct ClineContext {
    #[serde(rename = "rootSessionId")]
    root: Option<String>,
}

impl Input {
    // A Cline task ID (conv_…) cannot be resumed with --id. Child agents
    // inherit the terminal's environment but must not take over the binding.
    fn cline_root(&mut self) -> bool {
        if self
            .parent_agent_id
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            return false;
        }
        if let Some(root) = self
            .cline_context
            .as_ref()
            .and_then(|c| c.root.as_deref())
            .filter(|s| !s.is_empty())
        {
            let task = self.task_id.as_deref().unwrap_or(&self.session_id);
            if self.agent_id.is_none()
                && !task.is_empty()
                && task != root
                && !task.starts_with("conv_")
            {
                return false;
            }
            self.session_id = root.to_owned();
        } else if self.session_id.is_empty() {
            self.session_id = self.task_id.take().unwrap_or_default();
        }
        !self.session_id.is_empty() && !self.session_id.starts_with("conv_")
    }
}

/// The lifecycle packet with its notification, or a ping followed by one.
pub struct Requests {
    pub hook: Value,
    pub notify: Option<Value>,
}

pub fn request(
    agent: &str,
    action: &str,
    payload: Option<&str>,
    surface: String,
    pane: Option<String>,
) -> Result<Requests> {
    #[cfg(unix)]
    use flowmux_ipc::agent_host::hook_sequence_ns;
    #[cfg(windows)]
    use hook_clock::hook_sequence_ns;
    use std::time::{SystemTime, UNIX_EPOCH};
    let seq = match hook_sequence_ns() {
        Some(value) => value.to_string(),
        None => SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_nanos()
            .to_string(),
    };
    let mut input: Input = match (agent, payload) {
        ("opencode", Some(raw)) => serde_json::from_str(raw)?,
        (_, None) => serde_json::from_reader(std::io::stdin().lock())?,
        _ => anyhow::bail!("Unexpected hook payload"),
    };
    if agent == "cline" && !input.cline_root() {
        return Ok(Requests {
            hook: json!({"verb":"ping"}),
            notify: None,
        });
    }
    let notification = notice(agent, action, &input)
        .map(|(title, body, level)| json!({"title":title,"body":body,"level":level}));
    let Some(lifecycle) = transition(agent, action, &input)? else {
        // Nothing to record. Keep the hook successful without touching state.
        return Ok(Requests {
            hook: json!({"verb":"ping"}),
            notify: notification.map(|mut notify| {
                notify["verb"] = json!("notify");
                notify["pane"] = json!(pane);
                notify["surface"] = json!(surface);
                notify
            }),
        });
    };
    Ok(Requests {
        hook: json!({"verb":"agent_lifecycle_update","surface":surface,"pane":pane,
       "agent":agent,"session_id":input.session_id,"caller":std::process::id(),
       "seq":seq,"lifecycle":lifecycle,"cwd":input.cwd,"store":store_key::for_agent(agent),
       "notification":notification}),
        notify: None,
    })
}

// The native CLI's `shorten_body`: one line, at most 160 characters.
fn text(value: Option<&str>) -> Option<String> {
    let line = value?.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(160) {
        Some((end, _)) => Some(format!("{}…", &line[..end])),
        None => Some(line).filter(|l| !l.is_empty()),
    }
}

/// Title, body and level of the notification the native CLI sends with this
/// hook. Turn completion is announced by the app, not the hook.
fn notice(agent: &str, action: &str, h: &Input) -> Option<(String, String, &'static str)> {
    let name = match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "cline" => "Cline",
        "gemini" => "Gemini",
        "antigravity" => "Antigravity",
        _ => agent,
    };
    let input = |body: Option<String>| {
        Some((
            format!("{name} needs your input"),
            body.unwrap_or_else(|| "needs your attention".into()),
            "needs_input",
        ))
    };
    let info = |title: &str| {
        Some((
            format!("{name} {title}"),
            text(h.message.as_deref()).unwrap_or_else(|| "status changed".into()),
            "info",
        ))
    };
    let claude = agent == "claude";
    match action {
        "stop-failure" if claude => Some((
            format!("{name} stopped"),
            text(h.last_assistant_message.as_deref())
                .or_else(|| {
                    text(
                        h.error
                            .as_deref()
                            .map(|e| format!("API error: {e}"))
                            .as_deref(),
                    )
                })
                .unwrap_or_else(|| "API request failed".into()),
            "error",
        )),
        "notification" if claude => match h.notification_type.as_deref() {
            Some("quota_auto_resume_fired") => info("resumed"),
            Some("quota_auto_resume_disabled") => info("auto-resume stopped"),
            Some("agent_completed") => info("background agent finished"),
            None
            | Some(
                "permission_prompt"
                | "elicitation_dialog"
                | "elicitation_url_dialog"
                | "agent_needs_input"
                | "quota_auto_resume_stale",
            ) => input(text(h.message.as_deref())),
            _ => None,
        },
        "permission-request" if claude => input(text(h.message.as_deref())),
        // Bypass mode skips PermissionRequest, so the question itself notifies.
        "pre-tool-use"
            if claude
                && h.permission_mode.as_deref() == Some("bypassPermissions")
                && h.tool_name.as_deref().is_some_and(|t| {
                    t.eq_ignore_ascii_case("AskUserQuestion")
                        || t.eq_ignore_ascii_case("ExitPlanMode")
                }) =>
        {
            input(None)
        }
        "notification" => input(text(h.message.as_deref().or(h.error.as_deref()))),
        _ => None,
    }
}

fn transition(agent: &str, action: &str, h: &Input) -> Result<Option<Value>> {
    let codex = agent == "codex";
    let child = codex && h.agent_id.is_some();
    let explicit = matches!(
        h.tool_name.as_deref(),
        Some("AskUserQuestion" | "ExitPlanMode" | "EnterPlanMode")
    ) && h.tool_use_id.is_some();
    let event = match action {
        "session-start"
            if !child && h.parent_agent_id.is_none() && h.source.as_deref() != Some("compact") =>
        {
            "session_start"
        }
        "session-end" if !child && h.parent_agent_id.is_none() => "session_end",
        "prompt-submit" | "turn-start" if !child => "turn_started",
        // A reused Codex child omits SubagentStart; its prompt is the start.
        "prompt-submit" | "turn-start" if h.turn_id.is_some() => "codex_subagent_started",
        "prompt-submit" | "turn-start" => "progress_observed",
        "stop" if agent == "antigravity" && h.fully_idle == Some(false) => "progress_observed",
        "stop" if child => "codex_subagent_stopped",
        "stop" if codex => "codex_turn_stopped",
        "stop" => "turn_stop_requested",
        "stop-failure" => "session_wait_started",
        "interrupt" => "codex_turn_interrupted",
        "permission-request" => "permission_wait_started",
        // Background agent notifications are unattributed, and the remaining
        // types need no input, so they leave the turn alone.
        "notification" if agent == "claude" => match h.notification_type.as_deref() {
            Some("permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog") => {
                "permission_wait_started"
            }
            Some("quota_auto_resume_fired" | "quota_auto_resume_disabled") => {
                "session_wait_resolved"
            }
            None | Some("quota_auto_resume_stale") => "session_wait_started",
            _ => return Ok(None),
        },
        // The native installer routes Codex PermissionRequest here.
        "notification" if codex => "permission_wait_started",
        "notification" => "session_wait_started",
        "post-tool-batch" => "tool_batch_finished",
        "pre-tool-use" if explicit => "wait_started",
        "post-tool-use" | "post-tool-use-failure" | "permission-denied" if explicit => {
            "wait_resolved"
        }
        "running" if child => "codex_child_progress_observed",
        "running" if codex && h.turn_id.is_some() => "codex_root_progress_observed",
        "running"
        | "pre-tool-use"
        | "post-tool-use"
        | "post-tool-use-failure"
        | "permission-denied" => "progress_observed",
        "subagent-start" => "codex_subagent_started",
        "subagent-stop" => "codex_subagent_stopped",
        _ => anyhow::bail!("Unsupported hook transition"),
    };
    // The native CLI's wait scopes. A quota resume must not clear an API
    // failure or input wait, nor a root permission another turn's.
    let scope = if agent == "claude" && event.starts_with("session_wait_") {
        let quota = match action {
            "stop-failure" => matches!(h.error.as_deref(), Some("rate_limit" | "usage_limit")),
            _ => h
                .notification_type
                .as_deref()
                .is_some_and(|t| t.starts_with("quota_auto_resume_")),
        };
        Some(match (quota, action) {
            (true, _) => "quota".to_string(),
            (_, "stop-failure") => "api_failure".into(),
            _ => "agent_input".into(),
        })
    } else if child || (codex && event == "permission_wait_started") {
        h.turn_id.as_ref().map(|t| match &h.agent_id {
            Some(a) => format!("child:{a}:{t}"),
            None => format!("root:{t}"),
        })
    } else {
        None
    };
    let status_text = match event {
        "progress_observed" | "codex_root_progress_observed" => {
            Some(flowmux_core::tool_activity_text(h.tool_name.as_deref()))
        }
        "codex_turn_stopped" | "turn_stop_requested" => text(h.last_assistant_message.as_deref()),
        _ => None,
    };
    Ok(Some(
        json!({"event":event,"turn_id":h.turn_id,"agent_id":h.agent_id,"scope":scope,"item_id":h.tool_use_id,
        "status_text":status_text,
        "resume":h.notification_type.as_deref()==Some("quota_auto_resume_fired")}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn other_provider_hooks_preserve_resume_identity() {
        let mut root: Input = serde_json::from_value(
            json!({"taskId":"conv_123","sessionContext":{"rootSessionId":"1700000000000_ab"}}),
        )
        .unwrap();
        assert!(root.cline_root());
        assert_eq!(root.session_id, "1700000000000_ab");
        root.parent_agent_id = Some("parent".into());
        assert!(!root.cline_root());
        let active: Input = serde_json::from_value(json!({
            "conversationId": "31fb54ca-ac7c-43eb-a449-1cf605d73528",
            "fullyIdle": false
        }))
        .unwrap();
        assert_eq!(active.session_id, "31fb54ca-ac7c-43eb-a449-1cf605d73528");
        assert_eq!(
            transition("antigravity", "stop", &active).unwrap().unwrap()["event"],
            "progress_observed"
        );
        let op = request(
            "opencode",
            "running",
            Some(r#"{"sessionID":"ses_real","prompt":"ignored"}"#),
            "surface".into(),
            None,
        )
        .unwrap();
        assert_eq!(op.hook["session_id"], "ses_real");
        assert!(op.hook.get("prompt").is_none());
        for agent in ["gemini", "opencode", "antigravity", "cline"] {
            assert!(Cli::try_parse_from(["flowmuxctl", "hooks", agent, "session-start"]).is_ok());
        }
    }
    #[test]
    fn hook_omits_tool_responses_and_distinguishes_subagents() {
        let h:Input=serde_json::from_value(json!({"thread-id":"test","agent_id":"worker","turn_id":"t","tool_response":"not forwarded"})).unwrap();
        let event = transition("codex", "running", &h).unwrap().unwrap();
        assert_eq!(event["event"], "codex_child_progress_observed");
        assert!(!event.to_string().contains("not forwarded"));
        assert!(transition("codex", "session-start", &h).is_err());
    }
    #[test]
    fn reused_codex_child_prompt_counts_as_child_start() {
        let h: Input =
            serde_json::from_value(json!({"session_id":"s","agent_id":"worker","turn_id":"t"}))
                .unwrap();
        for action in ["prompt-submit", "turn-start"] {
            let event = transition("codex", action, &h).unwrap().unwrap();
            assert_eq!(event["event"], "codex_subagent_started");
            assert_eq!(event["agent_id"], "worker");
        }
        let h: Input =
            serde_json::from_value(json!({"session_id":"s","agent_id":"worker"})).unwrap();
        assert_eq!(
            transition("codex", "prompt-submit", &h).unwrap().unwrap()["event"],
            "progress_observed"
        );
    }
    #[test]
    fn claude_notifications_match_the_native_mapping() {
        let note = |kind: Option<&str>| {
            let h: Input =
                serde_json::from_value(json!({"session_id":"s","notification_type":kind})).unwrap();
            transition("claude", "notification", &h)
                .unwrap()
                .map(|v| v["event"].as_str().unwrap().to_string())
        };
        for kind in [
            "permission_prompt",
            "elicitation_dialog",
            "elicitation_url_dialog",
        ] {
            assert_eq!(note(Some(kind)).unwrap(), "permission_wait_started");
        }
        assert_eq!(note(None).unwrap(), "session_wait_started");
        assert_eq!(
            note(Some("quota_auto_resume_stale")).unwrap(),
            "session_wait_started"
        );
        assert_eq!(
            note(Some("quota_auto_resume_fired")).unwrap(),
            "session_wait_resolved"
        );
        for kind in [
            "agent_completed",
            "agent_needs_input",
            "idle_prompt",
            "auth_success",
        ] {
            assert_eq!(note(Some(kind)), None);
        }
    }
    #[test]
    fn codex_child_permission_uses_the_native_child_scope() {
        let h: Input = serde_json::from_value(
            json!({"session_id":"s","agent_id":"worker","turn_id":"t","tool_name":"Bash"}),
        )
        .unwrap();
        let event = transition("codex", "notification", &h).unwrap().unwrap();
        assert_eq!(event["event"], "permission_wait_started");
        assert_eq!(event["scope"], "child:worker:t");
    }
    #[test]
    fn session_wait_and_root_permission_scopes_match_the_native_cli() {
        let scope = |agent: &str, action: &str, input: Value| {
            let h: Input = serde_json::from_value(input).unwrap();
            transition(agent, action, &h).unwrap().unwrap()["scope"].clone()
        };
        for (error, expected) in [
            ("rate_limit", "quota"),
            ("usage_limit", "quota"),
            ("server_error", "api_failure"),
        ] {
            assert_eq!(
                scope("claude", "stop-failure", json!({"error":error})),
                expected
            );
        }
        for (kind, expected) in [
            (Some("quota_auto_resume_stale"), "quota"),
            (Some("quota_auto_resume_fired"), "quota"),
            (Some("quota_auto_resume_disabled"), "quota"),
            (None, "agent_input"),
        ] {
            assert_eq!(
                scope("claude", "notification", json!({"notification_type":kind})),
                expected
            );
        }
        assert_eq!(
            scope("codex", "notification", json!({"turn_id":"t"})),
            "root:t"
        );
        assert_eq!(scope("codex", "notification", json!({})), Value::Null);
        assert_eq!(scope("opencode", "notification", json!({})), Value::Null);
    }
    #[test]
    fn notifications_match_the_native_cli_shapes() {
        let note = |agent: &str, action: &str, input: Value| {
            let h: Input = serde_json::from_value(input).unwrap();
            notice(agent, action, &h)
        };
        let long = "word ".repeat(100);
        let (title, body, level) = note(
            "claude",
            "stop-failure",
            json!({"error":"rate_limit","last_assistant_message":long}),
        )
        .unwrap();
        assert_eq!((title.as_str(), level), ("Claude stopped", "error"));
        assert_eq!(body.chars().count(), 161);
        assert!(body.ends_with('…') && !body.contains("  "));
        assert_eq!(
            note("claude", "stop-failure", json!({"error":"server_error"}))
                .unwrap()
                .1,
            "API error: server_error"
        );
        assert_eq!(
            note("claude", "notification", json!({"message":"Allow\nBash?"})),
            Some((
                "Claude needs your input".into(),
                "Allow Bash?".into(),
                "needs_input"
            ))
        );
        assert_eq!(
            note(
                "claude",
                "notification",
                json!({"notification_type":"quota_auto_resume_fired"})
            ),
            Some(("Claude resumed".into(), "status changed".into(), "info"))
        );
        assert!(note(
            "claude",
            "notification",
            json!({"notification_type":"idle_prompt"})
        )
        .is_none());
        assert!(note("claude", "stop", json!({"last_assistant_message":"done"})).is_none());
        let ask = json!({"tool_name":"AskUserQuestion","permission_mode":"bypassPermissions"});
        assert_eq!(
            note("claude", "pre-tool-use", ask).unwrap().1,
            "needs your attention"
        );
        assert!(note(
            "claude",
            "pre-tool-use",
            json!({"tool_name":"AskUserQuestion"})
        )
        .is_none());
        assert_eq!(
            note("codex", "notification", json!({"error":"denied"}))
                .unwrap()
                .0,
            "Codex needs your input"
        );
    }
}
