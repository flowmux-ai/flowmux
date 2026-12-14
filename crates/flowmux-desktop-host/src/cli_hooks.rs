// SPDX-License-Identifier: GPL-3.0-or-later
//! Accept the hook syntax used by the native CLI. Discard notification bodies,
//! prompt text, tool output and unrecognized metadata while streaming stdin.
use super::*;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    #[serde(
        alias = "thread_id",
        alias = "thread-id",
        alias = "sessionID",
        alias = "sessionId"
    )]
    session_id: String,
    #[serde(alias = "turn-id")]
    turn_id: Option<String>,
    agent_id: Option<String>,
    parent_agent_id: Option<String>,
    source: Option<String>,
    tool_use_id: Option<String>,
    tool_name: Option<String>,
    notification_type: Option<String>,
    cwd: Option<PathBuf>,
}

pub fn request(agent: &str, action: &str, surface: String, pane: Option<String>) -> Result<Value> {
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
    let input: Input = serde_json::from_reader(std::io::stdin().lock())?;
    let Some(lifecycle) = transition(agent, action, &input)? else {
        // Nothing to record. Keep the hook successful without touching state.
        return Ok(json!({"verb":"ping"}));
    };
    Ok(
        json!({"verb":"agent_lifecycle_update","surface":surface,"pane":pane,
       "agent":agent,"session_id":input.session_id,"caller":std::process::id(),
       "seq":seq,"lifecycle":lifecycle,"cwd":input.cwd,"store":store_key::for_agent(agent)}),
    )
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
    Ok(Some(
        json!({"event":event,"turn_id":h.turn_id,"agent_id":h.agent_id,
        "scope":h.turn_id.as_ref().filter(|_|child).map(|t|format!("child:{}:{t}",h.agent_id.as_deref().unwrap_or_default())),"item_id":h.tool_use_id,
        "resume":h.notification_type.as_deref()==Some("quota_auto_resume_fired")}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
