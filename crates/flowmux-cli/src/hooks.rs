// SPDX-License-Identifier: GPL-3.0-or-later
//! `flowmux hooks <agent> <event>` — handlers invoked by Claude Code,
//! OpenCode, and Codex CLI when an agent crosses a lifecycle boundary
//! (Stop / Notification / SessionStart / …).
//!
//! Payload helpers extract notification summaries and lifecycle metadata
//! for the command handlers. Correlated lifecycle reports carry their notification
//! effects; standalone notifications retain their own IPC requests.

use flowmux_core::{AgentActivity, NotificationLevel, PaneId, SurfaceId};
use flowmux_ipc::{
    client::Client,
    protocol::{AgentLifecycleEvent, Request, Response},
};
use serde::Deserialize;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::Instrument;

const HOOK_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const HOOK_NOTIFY_TIMEOUT: Duration = Duration::from_millis(750);

/// Subset of an agent hook payload that flowmux cares about. Reused
/// across Claude/Codex/OpenCode because their JSON shapes overlap on
/// the fields we surface (session, reason, optional message, optional
/// last assistant text). Unknown fields are ignored so a new agent
/// release doesn't break us.
#[derive(Debug, Default, Deserialize)]
pub struct ClaudeHookInput {
    #[serde(
        default,
        rename = "type",
        alias = "hookName",
        alias = "hook_event_name"
    )]
    pub event_type: Option<String>,
    #[serde(
        default,
        alias = "thread-id",
        alias = "thread_id",
        alias = "sessionID",
        alias = "sessionId",
        alias = "taskId",
        alias = "conversationId"
    )]
    pub session_id: Option<String>,
    #[serde(default, alias = "turn-id")]
    pub turn_id: Option<String>,
    /// Claude `SessionEnd` reason. Intentional exits such as Ctrl+C at the
    /// prompt use `prompt_input_exit`; the non-specific `other` reason remains
    /// resumable so an ambiguous teardown cannot discard recovery state.
    #[serde(default, alias = "terminationReason")]
    pub reason: Option<String>,
    /// Directory the session was started in.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Native SessionStart matcher (startup/resume/clear), not a turn completion.
    #[serde(default)]
    pub source: Option<String>,
    /// OpenCode TUI's authoritative initial status, not a turn completion.
    #[serde(default)]
    pub session_status: Option<String>,
    /// Set when `Notification` fires for permission/info popups.
    #[serde(default)]
    pub message: Option<String>,
    /// Claude notification category used to distinguish input prompts from
    /// informational notices.
    #[serde(default)]
    pub notification_type: Option<String>,
    /// Claude `StopFailure` error category, such as `rate_limit`.
    #[serde(default, deserialize_with = "deserialize_hook_error")]
    pub error: Option<String>,
    /// `Stop` payload sometimes carries the trailing assistant text
    /// (Claude). Legacy Codex `notify` payloads called the same thing
    /// `last-assistant-message`; Gemini's `AfterAgent` calls it
    /// `prompt_response`. We accept all three spellings.
    #[serde(
        default,
        alias = "last-assistant-message",
        alias = "prompt_response",
        alias = "finalModelOutput"
    )]
    pub last_assistant_message: Option<String>,
    /// Antigravity `Stop` distinguishes a fully quiescent loop from one that
    /// still owns background work. Missing preserves the behavior of agents
    /// that do not report this field.
    #[serde(default, alias = "fullyIdle")]
    pub fully_idle: Option<bool>,
    /// Claude `PreToolUse` tool identifier. The hook deliberately does not
    /// deserialize `tool_input`, which may contain prompts, paths, or commands.
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Stable tool-call identity present on pre/post events (but notably not
    /// on Claude or Codex `PermissionRequest`).
    #[serde(default)]
    pub tool_use_id: Option<String>,
    /// Codex child-thread identity carried by SubagentStart/SubagentStop.
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub parent_agent_id: Option<String>,
    #[serde(default, rename = "sessionContext")]
    pub cline_session_context: Option<ClineSessionContext>,
    /// Claude/Codex permission mode. Only the bypass mode needs a PreToolUse
    /// fallback toast because it skips the normal PermissionRequest event.
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// True when a Stop hook is running again because an earlier Stop handler
    /// blocked completion and forced the same turn to continue.
    #[serde(default)]
    pub stop_hook_active: bool,
}

fn deserialize_hook_error<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| {
        value
            .as_str()
            .or_else(|| value.get("message")?.as_str())
            .map(str::to_owned)
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct ClineSessionContext {
    #[serde(default, rename = "rootSessionId")]
    pub root_session_id: Option<String>,
}

impl ClaudeHookInput {
    pub fn is_cline_child(&self) -> bool {
        self.parent_agent_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            // Cline 3 root agents have a conversation ID distinct from the UI session ID.
            || (self.agent_id.is_none()
                && self
                    .cline_session_context
                    .as_ref()
                    .and_then(|context| context.root_session_id.as_deref())
                    .filter(|id| !id.trim().is_empty())
                    .zip(self.session_id.as_deref())
                    .is_some_and(|(root, session)| root != session))
    }
}

/// Stream JSON from stdin and retain only the small fields Flowmux uses.
/// This matters for Claude `PostToolBatch`, whose ignored tool responses may
/// be much larger than a fixed read cap. Empty stdin / parse failures degrade
/// to a default payload so the user still gets a generic toast.
pub fn read_claude_hook_input() -> ClaudeHookInput {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return ClaudeHookInput::default();
    }
    read_hook_input(stdin.lock())
}

fn read_hook_input<R: Read>(reader: R) -> ClaudeHookInput {
    parse_agent_hook_reader(reader).unwrap_or_default()
}

pub(crate) fn parse_agent_hook_payload(payload: &str) -> Option<ClaudeHookInput> {
    if payload.trim().is_empty() {
        return None;
    }
    parse_agent_hook_reader(payload.as_bytes())
}

fn parse_agent_hook_reader<R: Read>(reader: R) -> Option<ClaudeHookInput> {
    serde_json::from_reader(reader).ok()
}

#[cfg(test)]
fn parse_hook_payload<T: serde::de::DeserializeOwned>(payload: &str) -> Option<T> {
    if payload.trim().is_empty() {
        return None;
    }
    serde_json::from_str(payload).ok()
}

/// Native Codex hooks pass JSON on stdin. The last positional argument remains
/// supported while an in-flight legacy `notify` invocation finishes upgrading.
/// Never read an attached terminal: old notify children inherited the PTY and
/// would otherwise wait forever for EOF.
pub fn read_codex_hook_input(extra_args: &[String]) -> ClaudeHookInput {
    if let Some(parsed) = parse_codex_hook_arg(extra_args) {
        return parsed;
    }
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return ClaudeHookInput::default();
    }
    read_hook_input(stdin.lock())
}

fn parse_codex_hook_arg(extra_args: &[String]) -> Option<ClaudeHookInput> {
    extra_args
        .last()
        .and_then(|payload| parse_agent_hook_payload(payload))
}

#[cfg(test)]
fn read_codex_hook_input_from<R: Read>(extra_args: &[String], reader: R) -> ClaudeHookInput {
    parse_codex_hook_arg(extra_args).unwrap_or_else(|| read_hook_input(reader))
}

/// Read `FLOWMUX_PANE_ID` (set by `flowmux` at PTY spawn time) and parse
/// it as a `PaneId`. Returns `None` if the env var is missing or invalid.
/// Used as a fallback when the user does not pass an explicit `--pane`/
/// positional pane id, so terminal-side agents can call e.g.
/// `flowmux browser open https://...` without knowing their own pane.
pub fn pane_from_env() -> Option<PaneId> {
    std::env::var("FLOWMUX_PANE_ID")
        .ok()
        .as_deref()
        .and_then(|s| PaneId::from_str(s).ok())
}

/// Resolve `FLOWMUX_SURFACE_ID` (the specific tab inside the pane).
/// Lets the GUI tell whether the user is currently on that tab — so
/// it can suppress redundant toasts — and route a click to the right
/// tab when they are not.
pub fn surface_from_env() -> Option<SurfaceId> {
    std::env::var("FLOWMUX_SURFACE_ID")
        .ok()
        .as_deref()
        .and_then(|s| SurfaceId::from_str(s).ok())
}

/// Resolve the live agent PID exported by the wrapper shim. Follow-up
/// hook events use this only when the wrapper value is still present; they
/// must not replace a known-good agent PID with a short-lived hook helper PID.
pub fn pid_from_env() -> Option<u32> {
    pid_from_env_var()
}

/// Resolve a PID for initial session registration. Prefer the wrapper shim's
/// `FLOWMUX_AGENT_PID`; when shell startup bypassed the shim, use this hook
/// process's direct parent only when process inspection positively identifies
/// it as an agent. Native hook runners commonly insert a short-lived shell as
/// the direct parent; recording that PID would tombstone the real session as
/// soon as the hook command exits.
pub fn pid_from_env_or_parent() -> Option<u32> {
    pid_from_env_var().or_else(|| {
        surface_from_env().and_then(|_| {
            let parent = parent_process_pid();
            let agent = parent.and_then(flowmux_procmon::agent_name_for_pid);
            identified_agent_parent_pid(parent, agent)
        })
    })
}

fn identified_agent_parent_pid(parent: Option<u32>, agent: Option<&str>) -> Option<u32> {
    agent.and(parent)
}

fn pid_from_env_var() -> Option<u32> {
    std::env::var("FLOWMUX_AGENT_PID")
        .ok()
        .as_deref()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&p| p != 0)
}

#[cfg(unix)]
fn parent_process_pid() -> Option<u32> {
    let pid = unsafe { libc::getppid() };
    u32::try_from(pid).ok().filter(|&p| p != 0)
}

#[cfg(not(unix))]
fn parent_process_pid() -> Option<u32> {
    None
}

pub(crate) fn hook_seq() -> Option<u64> {
    #[cfg(unix)]
    if let Some(seq) = flowmux_ipc::agent_host::hook_sequence_ns() {
        return Some(seq);
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
}

fn claude_messaging_env(agent: &str) -> (Option<String>, Option<String>) {
    if !agent.eq_ignore_ascii_case("claude") {
        return (None, None);
    }
    let get = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    (
        get("FLOWMUX_CLAUDE_SESSION_NAME"),
        get("CLAUDE_CODE_MESSAGING_SOCKET"),
    )
}

/// Build a `Request::AgentActivityUpdate`. `activity: None` clears the
/// presence (session end / teardown).
#[cfg(test)]
pub fn build_activity_update(
    agent: &str,
    activity: Option<AgentActivity>,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Request {
    build_activity_update_with_metadata(agent, activity, pid, pane, surface, None, None, None)
}

/// Register an agent whose process is known but whose turn activity has not
/// been reported by a reliable lifecycle event.
#[cfg(test)]
pub fn build_unknown_activity_update(
    agent: &str,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Request {
    build_unknown_activity_update_with_session(agent, pid, pane, surface, None)
}

pub fn build_unknown_activity_update_with_session(
    agent: &str,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
    session_id: Option<&str>,
) -> Request {
    let (session_name, messaging_socket) = claude_messaging_env(agent);
    Request::AgentActivityUpdate {
        pane,
        surface,
        agent: agent.to_ascii_lowercase(),
        status: Some(flowmux_core::AgentStatus::Unknown),
        activity: None,
        pid,
        source: Some("flowmux:hook".into()),
        seq: hook_seq(),
        message: None,
        custom_status: Some("Ready".into()),
        session_id: session_id.map(str::to_string),
        session_name,
        messaging_socket,
    }
}

/// Build a live activity update with optional agent hook metadata.
#[allow(clippy::too_many_arguments)]
pub fn build_activity_update_with_metadata(
    agent: &str,
    activity: Option<AgentActivity>,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
    message: Option<&str>,
    custom_status: Option<&str>,
    session_id: Option<&str>,
) -> Request {
    let (session_name, messaging_socket) = claude_messaging_env(agent);
    Request::AgentActivityUpdate {
        pane,
        surface,
        agent: agent.to_ascii_lowercase(),
        status: activity.map(AgentActivity::status),
        activity,
        pid,
        source: Some("flowmux:hook".into()),
        seq: hook_seq(),
        message: message.map(str::to_string),
        custom_status: custom_status.map(str::to_string),
        session_id: session_id.map(str::to_string),
        session_name,
        messaging_socket,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_agent_lifecycle_update(
    agent: &str,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: SurfaceId,
    session_id: &str,
    lifecycle: AgentLifecycleEvent,
) -> Request {
    Request::AgentLifecycleUpdate {
        notification: None,
        pane,
        surface,
        agent: agent.to_ascii_lowercase(),
        pid,
        seq: hook_seq(),
        session_id: session_id.to_string(),
        lifecycle,
    }
}

/// Trim a body string down to a single notification-friendly line.
pub fn shorten_body(s: &str, max: usize) -> String {
    let one_line: String = s
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        let truncated: String = one_line.chars().take(max).collect();
        format!("{truncated}…")
    }
}

pub fn normalized_activity_text(text: Option<&str>) -> Option<String> {
    text.map(|value| shorten_body(value, 160))
        .filter(|value| !value.is_empty())
}

pub fn completed_activity_text(message: Option<&str>) -> String {
    normalized_activity_text(message)
        .map(|message| format!("Completed: {message}"))
        .unwrap_or_else(|| "Completed".into())
}

pub fn tool_activity_text(tool_name: Option<&str>) -> String {
    let Some(tool_name) = tool_name.map(str::trim).filter(|name| {
        !name.is_empty()
            && name.chars().count() <= 48
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    }) else {
        return "Working".into();
    };
    format!("Using {tool_name}")
}

pub fn claude_tool_needs_input(tool_name: Option<&str>) -> bool {
    tool_name.is_some_and(|name| {
        name.eq_ignore_ascii_case("AskUserQuestion") || name.eq_ignore_ascii_case("ExitPlanMode")
    })
}

/// Build a `Request::Notify` for an agent stop event.
pub fn build_stop_notify(
    agent: &str,
    body: Option<&str>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Request {
    let body_line = body
        .map(|s| shorten_body(s, 160))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "task complete".to_string());
    Request::Notify {
        surface,
        pane,
        title: format!("{agent} ready"),
        body: body_line,
        level: NotificationLevel::TurnCompleted,
    }
}

/// Build a `Request::Notify` for an agent permission / notification
/// event. Carries the agent message verbatim (truncated).
pub fn build_notification_notify(
    agent: &str,
    message: Option<&str>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Request {
    let body_line = message
        .map(|s| shorten_body(s, 160))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "needs your attention".to_string());
    Request::Notify {
        pane,
        surface,
        title: format!("{agent} needs your input"),
        body: body_line,
        level: NotificationLevel::NeedsInput,
    }
}

pub fn build_failure_notify(
    agent: &str,
    message: Option<&str>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Request {
    Request::Notify {
        pane,
        surface,
        title: format!("{agent} stopped"),
        body: normalized_activity_text(message).unwrap_or_else(|| "API request failed".into()),
        level: NotificationLevel::Error,
    }
}

pub fn claude_notification_needs_input(notification_type: Option<&str>) -> bool {
    matches!(
        notification_type,
        None | Some(
            "permission_prompt"
                | "elicitation_dialog"
                | "elicitation_url_dialog"
                | "agent_needs_input"
                | "quota_auto_resume_stale"
        )
    )
}

/// Build a backward-compatible legacy request for older running Flowmux daemons
/// that predate newer lifecycle events or request variants.
pub(crate) fn legacy_request_fallback(request: &Request) -> Option<Request> {
    match request {
        Request::AgentLifecycleUpdate {
            notification,
            pane,
            surface,
            agent,
            pid,
            seq,
            session_id,
            lifecycle,
        } => match lifecycle {
            AgentLifecycleEvent::TurnStopRequested {
                message,
                status_text,
            }
            | AgentLifecycleEvent::TurnFinished {
                message,
                status_text,
                ..
            } => Some(Request::AgentLifecycleUpdate {
                notification: notification.clone(),
                pane: *pane,
                surface: *surface,
                agent: agent.clone(),
                pid: *pid,
                seq: *seq,
                session_id: session_id.clone(),
                lifecycle: AgentLifecycleEvent::TurnStopped {
                    message: message.clone(),
                    status_text: status_text.clone(),
                },
            }),
            AgentLifecycleEvent::TurnStopped {
                message,
                status_text,
            } => Some(build_activity_update_with_metadata(
                agent,
                Some(flowmux_core::AgentActivity::Idle),
                *pid,
                *pane,
                Some(*surface),
                message.as_deref(),
                Some(status_text.as_str()),
                Some(session_id.as_str()),
            )),
            AgentLifecycleEvent::TurnStarted { status_text, .. }
            | AgentLifecycleEvent::ProgressObserved { status_text } => {
                Some(build_activity_update_with_metadata(
                    agent,
                    Some(flowmux_core::AgentActivity::Running),
                    *pid,
                    *pane,
                    Some(*surface),
                    None,
                    Some(status_text.as_str()),
                    Some(session_id.as_str()),
                ))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Send a request and ignore non-fatal errors. Hooks must not fail
/// loudly — Claude/OpenCode/Codex propagate non-zero exits to the
/// agent and surface them to the user as a hook error.
async fn send_best_effort_with_timeout(
    client: &Client,
    req: Request,
    timeout: Duration,
) -> Option<Response> {
    let (operation, surface, seq, session) = match &req {
        Request::AgentLifecycleUpdate {
            surface,
            seq,
            session_id,
            ..
        } => ("lifecycle", Some(*surface), *seq, Some(session_id.as_str())),
        Request::AgentActivityUpdate {
            surface,
            seq,
            session_id,
            ..
        } => ("activity", *surface, *seq, session_id.as_deref()),
        Request::AgentSessionUpdate {
            surface,
            session_id,
            ..
        } => (
            "session_update",
            Some(*surface),
            None,
            Some(session_id.as_str()),
        ),
        Request::AgentSessionForget { surface, .. } => {
            ("session_forget", Some(*surface), None, None)
        }
        Request::Notify { surface, .. } => ("notification", *surface, None, None),
        _ => ("other", None, None, None),
    };
    let span = tracing::debug_span!(target: "flowmux_hook", "hook request",
        instance = std::process::id(), version = env!("CARGO_PKG_VERSION"),
        operation, surface = ?surface, seq = ?seq,
        session_key = ?flowmux_config::diagnostics::agent_trace_key(session));
    let fallback = legacy_request_fallback(&req);
    let outcome = async {
        let started = std::time::Instant::now();
        tracing::debug!(target: "flowmux_hook", phase = "send", "hook delivery");
        let result = tokio::time::timeout(timeout, client.call(req)).await;
        let outcome = match &result {
            Ok(Ok(Response::AgentLifecycleReceipt { applied: true })) => "applied",
            Ok(Ok(Response::AgentLifecycleReceipt { applied: false })) => "not_applied",
            Ok(Ok(Response::Ok)) => "acknowledged",
            Ok(Ok(Response::Error(_))) => "rejected",
            Ok(Ok(_)) => "unexpected_response",
            Ok(Err(_)) => "transport_error",
            Err(_) => "timed_out",
        };
        tracing::debug!(target: "flowmux_hook", phase = "response", outcome,
        elapsed_ms = started.elapsed().as_millis() as u64, "hook delivery");
        match result {
            Ok(Ok(Response::Error(flowmux_ipc::protocol::RpcError::InvalidArgument(ref msg))))
                if msg.contains("request not recognized") =>
            {
                tracing::debug!(?msg, "hook notify rejected as unrecognized by daemon");
                Err(())
            }
            Ok(Ok(Response::Error(e))) => {
                tracing::debug!(?e, "hook notify rejected by daemon");
                Ok(None)
            }
            Ok(Ok(response)) => Ok(Some(response)),
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "hook notify failed");
                Ok(None)
            }
            Err(_) => {
                tracing::debug!(?timeout, "hook notify timed out");
                Ok(None)
            }
        }
    }
    .instrument(span)
    .await;

    match outcome {
        Ok(response) => response,
        Err(()) => {
            if let Some(fallback_req) = fallback {
                tracing::debug!(?fallback_req, "retrying hook with legacy request fallback");
                Box::pin(send_best_effort_with_timeout(client, fallback_req, timeout)).await
            } else {
                None
            }
        }
    }
}

pub async fn send_hook_requests(client: &Client, requests: Vec<Request>) {
    send_hook_requests_with_timeout(client, requests, HOOK_NOTIFY_TIMEOUT).await;
}

async fn send_hook_requests_with_timeout(
    client: &Client,
    requests: Vec<Request>,
    timeout: Duration,
) {
    let mut requests = requests.into_iter().peekable();
    while let Some(mut request) = requests.next() {
        // Only adjacent effects with identical explicit targets belong to this
        // event. Unattributed/background notifications stay independent.
        let fallback = match (&mut request, requests.peek()) {
            (
                Request::AgentLifecycleUpdate {
                    pane,
                    surface,
                    notification,
                    ..
                },
                Some(Request::Notify {
                    pane: target_pane,
                    surface: Some(target_surface),
                    title,
                    body,
                    level,
                }),
            ) if pane == target_pane && surface == target_surface && notification.is_none() => {
                *notification = Some(flowmux_ipc::protocol::AgentLifecycleNotification {
                    title: title.clone(),
                    body: body.clone(),
                    level: *level,
                });
                requests.next()
            }
            _ => None,
        };
        // Preserve the combined delivery budget of the two former requests.
        let request_timeout = if fallback.is_some() {
            timeout.saturating_mul(2)
        } else {
            timeout
        };
        let response = send_best_effort_with_timeout(client, request, request_timeout).await;
        if let Some(fallback) = fallback {
            // Only an explicit legacy Ok proves the optional effect was ignored.
            // A timeout/disconnect may follow application; never replay then.
            if matches!(response, Some(Response::Ok)) {
                let _ = send_best_effort_with_timeout(client, fallback, timeout).await;
            }
        }
    }
}

/// Connect using the CLI socket precedence, then scan host-visible per-PID
/// sockets if the primary connection fails. Return `None` when unreachable
/// so agent hooks can remain silent.
pub async fn connect_daemon(socket: Option<PathBuf>) -> Option<Client> {
    connect_daemon_with_timeout(socket, HOOK_CONNECT_TIMEOUT).await
}

async fn connect_daemon_with_timeout(socket: Option<PathBuf>, timeout: Duration) -> Option<Client> {
    let env_socket = socket
        .or_else(|| std::env::var_os("FLOWMUX_SOCKET_PATH").map(PathBuf::from))
        .or_else(|| std::env::var_os("FLOWMUX_SOCKET").map(PathBuf::from));
    let primary = env_socket.unwrap_or_else(flowmux_config::paths::runtime_socket);

    if let Some(client) = try_connect(&primary, timeout).await {
        return Some(client);
    }

    // Fallback: a stale `current.sock` symlink, a never-written
    // pointer, or an env that references a dead daemon all leave the
    // primary attempt with ENOENT/ECONNREFUSED. Scan
    // `$HOME/.cache/flowmux/flowmux-*.sock` for any per-PID socket
    // an active daemon may have bound and try each. Outside Flatpak
    // the same dir is still safe to scan (it is created on demand);
    // it is just empty by default so the fallback is a no-op.
    if let Some(candidates) = scan_pid_sockets() {
        for path in candidates {
            if path == primary {
                continue;
            }
            if let Some(client) = try_connect(&path, timeout).await {
                return Some(client);
            }
        }
    }
    None
}

async fn try_connect(socket: &Path, timeout: Duration) -> Option<Client> {
    let result = tokio::time::timeout(timeout, Client::connect(socket)).await;
    tracing::debug!(target: "flowmux_hook", instance = std::process::id(), phase = "connect",
        socket = %socket.display(), outcome = match &result {
            Ok(Ok(_)) => "connected",
            Ok(Err(_)) => "unreachable",
            Err(_) => "timed_out",
        }, "hook delivery");
    match result {
        Ok(Ok(c)) => Some(c),
        Ok(Err(e)) => {
            let e = e.context(format!("connect daemon at {}", socket.display()));
            tracing::debug!(error = %e, "hook: daemon not reachable, skipping notify");
            None
        }
        Err(e) => {
            let e = anyhow::anyhow!("timed out after {:?}", e);
            tracing::debug!(error = %e, "hook: daemon not reachable, skipping notify");
            None
        }
    }
}

/// Whether Codex's shared app-server daemon started this hook. The daemon
/// serves every Codex tab, so the pane, tab and socket it inherited belong to
/// whichever pane first launched it, not to the session this hook reports.
/// An app-server still running under the pane's own flowmux window inherited
/// the right ones.
// ponytail: recognizes the daemon by its `app-server` argument; if Codex
// renames it these hooks fall back to the inherited environment.
pub fn started_by_codex_app_server() -> bool {
    let window_socket = std::env::var_os("FLOWMUX_SOCKET_PATH").map(PathBuf::from);
    let mut app_server = false;
    let mut pid = std::process::id();
    for _ in 0..32 {
        let Some(parent) = flowmux_procmon::parent_pid(pid).filter(|parent| *parent > 1) else {
            break;
        };
        if window_socket == Some(flowmux_config::paths::runtime_socket_for_pid(parent)) {
            return false;
        }
        let cmdline = flowmux_procmon::cmdline_of(parent);
        let has = |name: &str| cmdline.iter().any(|arg| arg == name);
        // The shared daemon serves other tabs even while its first pane lives.
        if has("--managed-daemon") {
            return true;
        }
        app_server |= has("app-server");
        pid = parent;
    }
    app_server
}

/// Ask the running flowmux windows which tab runs Codex session `session_id`,
/// started in `cwd`. The flag says the tab still holds another session. A
/// window whose tab already reported the session beats one that matched a tab
/// by title or directory.
// Equal-strength matches remain unresolved rather than modifying another tab.
pub async fn resolve_codex_tab(
    session_id: &str,
    cwd: Option<&str>,
    session_start: bool,
) -> Option<(Client, PaneId, SurfaceId, bool)> {
    // Per-PID sockets share the directory and name of this probe path.
    let probe = flowmux_config::paths::runtime_socket_for_pid(0);
    let name = probe.file_name()?.to_string_lossy().into_owned();
    let mut sockets = pid_sockets_in(probe.parent()?, name.strip_suffix("0.sock")?);
    sockets.extend(scan_pid_sockets().unwrap_or_default());
    resolve_codex_tab_at(sockets, session_id, cwd, false, session_start).await
}

/// Verify the caller's direct terminal ancestry without trusting inherited pane or hook identity.
pub async fn resolve_direct_agent_source(
    agent: &str,
    socket: Option<PathBuf>,
) -> anyhow::Result<(Client, PaneId, SurfaceId)> {
    let socket = socket
        .or_else(|| std::env::var_os("FLOWMUX_SOCKET_PATH").map(PathBuf::from))
        .ok_or_else(|| anyhow::anyhow!("No originating Flowmux socket for {agent}"))?;
    let client = tokio::time::timeout(HOOK_CONNECT_TIMEOUT, Client::connect(&socket)).await??;
    let response = tokio::time::timeout(
        HOOK_NOTIFY_TIMEOUT,
        client.call(Request::AgentSurfaceCurrent {
            agent: agent.into(),
        }),
    )
    .await??;
    match response {
        Response::AgentSurface { pane, surface, .. } => Ok((client, pane, surface)),
        _ => anyhow::bail!(
            "No verified direct Flowmux pane for {agent}; shared/background daemon environment \
             is not an origin binding. No worker or pane was created. Continue in the current \
             agent without delegation; do not select another Team workspace."
        ),
    }
}

/// Resolve an exact session binding for commands that create panes. Directory
/// and title matches are insufficient evidence for choosing another window.
pub async fn resolve_codex_source(
    session_id: &str,
    hint: Option<PathBuf>,
) -> anyhow::Result<Option<(Client, PaneId, SurfaceId, bool)>> {
    let hint = hint.or_else(|| std::env::var_os("FLOWMUX_SOCKET_PATH").map(PathBuf::from));
    // The server sees the host PID even when this CLI is in Codex's PID namespace.
    let current = std::env::var("CODEX_THREAD_ID").or_else(|_| std::env::var("CODEX_SESSION_ID"));
    if current.as_deref() == Ok(session_id) {
        if let Some(socket) = hint.as_ref() {
            let response = tokio::time::timeout(
                HOOK_NOTIFY_TIMEOUT,
                ask_window(
                    socket,
                    Request::AgentSurfaceCurrent {
                        agent: "codex".into(),
                    },
                ),
            )
            .await;
            if let Ok(Err(error)) = &response {
                if error.kind() == std::io::ErrorKind::PermissionDenied {
                    anyhow::bail!("Flowmux socket access denied at {}: {error}. Codex must be authorized to access this window’s Unix sockets; session discovery was not completed", socket.display());
                }
            }
            if let Ok(Ok(Some(Response::AgentSurface { pane, surface, .. }))) = response {
                if let Some(client) = try_connect(socket, HOOK_CONNECT_TIMEOUT).await {
                    return Ok(Some((client, pane, surface, false)));
                }
            }
        }
    }
    let probe = flowmux_config::paths::runtime_socket_for_pid(0);
    let name = probe.file_name().unwrap_or_default().to_string_lossy();
    let prefix = name.strip_suffix("0.sock").unwrap_or("flowmux-");
    let mut sockets = probe
        .parent()
        .map(|parent| pid_sockets_in(parent, prefix))
        .unwrap_or_default();
    sockets.extend(scan_pid_sockets().unwrap_or_default());
    if let Some(hint) = hint {
        if let Some(parent) = hint.parent() {
            sockets.extend(pid_sockets_in(parent, prefix));
        }
        sockets.push(hint);
    }
    Ok(resolve_codex_tab_at(sockets, session_id, None, true, false).await)
}

async fn resolve_codex_tab_at(
    mut sockets: Vec<PathBuf>,
    session_id: &str,
    cwd: Option<&str>,
    exact_only: bool,
    session_start: bool,
) -> Option<(Client, PaneId, SurfaceId, bool)> {
    // Count endpoints, not aliases (including symlinked runtime directories).
    for socket in &mut sockets {
        if let Ok(endpoint) = socket.canonicalize() {
            *socket = endpoint;
        }
    }
    sockets.sort();
    sockets.dedup();
    let mut exact = Vec::new();
    let mut heuristic = Vec::new();
    let mut ambiguous_exact = false;
    let mut ambiguous_heuristic = false;
    for socket in sockets {
        let request = Request::AgentSurfaceResolve {
            agent: "codex".into(),
            session_id: session_id.into(),
            cwd: cwd.map(PathBuf::from),
            session_start,
        };
        let reply = tokio::time::timeout(HOOK_NOTIFY_TIMEOUT, ask_window(&socket, request)).await;
        match reply {
            Ok(Ok(Some(Response::AgentSurface {
                pane,
                surface,
                session_id: current,
            }))) => {
                let exact_session = current.as_deref() == Some(session_id);
                tracing::debug!(target: "flowmux_agent", pane = %pane, surface = %surface,
                    exact_session, "Codex route candidate");
                let candidate = (socket, pane, surface, current.is_some() && !exact_session);
                if exact_session {
                    exact.push(candidate);
                } else {
                    heuristic.push(candidate);
                }
            }
            Ok(Ok(Some(Response::AgentSurfaceAmbiguous { exact_session }))) => {
                if exact_session {
                    ambiguous_exact = true;
                } else {
                    ambiguous_heuristic = true;
                }
            }
            _ => {}
        }
    }
    if (exact_only && exact.is_empty())
        || ambiguous_exact
        || exact.len() > 1
        || (exact.is_empty() && (ambiguous_heuristic || heuristic.len() > 1))
    {
        tracing::debug!(target: "flowmux_agent", reason = "ambiguous_route", "Codex route rejected");
        return None;
    }
    let (socket, pane, surface, other_session) = exact.pop().or_else(|| heuristic.pop())?;
    tracing::debug!(target: "flowmux_agent", pane = %pane, surface = %surface,
        other_session, "Codex route selected");
    let client = try_connect(&socket, HOOK_CONNECT_TIMEOUT).await?;
    Some((client, pane, surface, other_session))
}

/// One query to a window that may predate its verb. Such a window skips the
/// line without replying, so a ping rides along: whichever reply comes first
/// tells an unknown verb from a slow answer.
async fn ask_window(socket: &Path, request: Request) -> std::io::Result<Option<Response>> {
    use flowmux_ipc::protocol::{Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    let stream = match UnixStream::connect(flowmux_ipc::control_socket_path(socket)).await {
        Ok(stream) => stream,
        Err(_) => UnixStream::connect(socket).await?,
    };
    let (reader, mut writer) = stream.into_split();
    let mut lines = String::new();
    for (id, request) in [(1, request), (2, Request::Ping)] {
        let payload = Payload::Request(request);
        lines.push_str(&serde_json::to_string(&Envelope { id, payload })?);
        lines.push('\n');
    }
    writer.write_all(lines.as_bytes()).await?;
    let mut reply = String::new();
    tokio::io::BufReader::new(reader)
        .read_line(&mut reply)
        .await?;
    Ok(match serde_json::from_str(&reply)? {
        Envelope {
            id: 1,
            payload: Payload::Response(response),
        } => Some(response),
        _ => None,
    })
}

/// Enumerate `$HOME/.cache/flowmux/flowmux-*.sock` entries. Returns
/// None when the dir does not exist; an empty list when the dir is
/// there but contains no per-PID sockets.
fn scan_pid_sockets() -> Option<Vec<PathBuf>> {
    let dir = flowmux_config::paths::host_visible_cache_dir()?;
    Some(pid_sockets_in(&dir, "flowmux-"))
}

fn pid_sockets_in(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let name_s = name.to_string_lossy();
        if name_s.starts_with(prefix) && name_s.ends_with(".sock") {
            out.push(e.path());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn window_query_preserves_connection_errors() {
        let root = tempfile::tempdir().unwrap();
        let error = ask_window(&root.path().join("missing.sock"), Request::Ping)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn codex_routing_rejects_ties_and_prefers_unique_exact_session() {
        use flowmux_ipc::protocol::{Envelope, Payload};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        // h: heuristic, e: exact, a: ambiguous heuristics, d: duplicate exact
        // bindings, o: older server that only responds to the probe ping.
        for (kinds, expected) in [
            ("h", Some(0)),
            ("hh", None),
            ("he", Some(1)),
            ("eh", Some(0)),
            ("ee", None),
            ("ah", None),
            ("ae", Some(1)),
            ("ea", Some(0)),
            ("de", None),
            ("ed", None),
            ("oe", Some(1)),
            ("e+", Some(0)),
            ("h+", Some(0)),
            ("e+e", None),
            ("h+h", None),
        ] {
            let root = tempfile::Builder::new()
                .prefix("fm-route-")
                .tempdir_in("/tmp")
                .unwrap();
            let mut sockets = Vec::new();
            let mut surfaces = Vec::new();
            let mut servers = Vec::new();
            for (index, kind) in kinds.chars().enumerate() {
                let socket = root.path().join(format!("{index}.sock"));
                // '+' exposes the first endpoint through a second pathname.
                if kind == '+' {
                    std::os::unix::fs::symlink(&sockets[0], &socket).unwrap();
                    sockets.push(socket);
                    continue;
                }
                let listener = tokio::net::UnixListener::bind(&socket).unwrap();
                sockets.push(socket);
                let pane = PaneId::new();
                let surface = SurfaceId::new();
                surfaces.push(surface);
                let response = match kind {
                    'a' | 'd' => Response::AgentSurfaceAmbiguous {
                        exact_session: kind == 'd',
                    },
                    'o' => Response::Pong,
                    _ => Response::AgentSurface {
                        pane,
                        surface,
                        session_id: (kind == 'e').then(|| "session".into()),
                    },
                };
                servers.push(tokio::spawn(async move {
                    loop {
                        let (stream, _) = listener.accept().await.unwrap();
                        let mut stream = tokio::io::BufReader::new(stream);
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap() == 0 {
                            continue;
                        }
                        let request: Envelope = serde_json::from_str(&line).unwrap();
                        assert!(matches!(
                            request.payload,
                            Payload::Request(Request::AgentSurfaceResolve { .. })
                        ));
                        let reply = Envelope {
                            id: if kind == 'o' { 2 } else { 1 },
                            payload: Payload::Response(response.clone()),
                        };
                        let encoded = serde_json::to_string(&reply).unwrap() + "\n";
                        stream
                            .get_mut()
                            .write_all(encoded.as_bytes())
                            .await
                            .unwrap();
                    }
                }));
            }
            let strict = resolve_codex_tab_at(sockets.clone(), "session", None, true, false).await;
            let strict_expected = expected.filter(|i| kinds.chars().nth(*i) == Some('e'));
            assert_eq!(
                strict.map(|(_, _, surface, _)| surface),
                strict_expected.map(|i| surfaces[i]),
                "strict {kinds}"
            );
            let chosen =
                resolve_codex_tab_at(sockets, "session", Some("/same"), false, false).await;
            assert_eq!(
                chosen.map(|(_, _, surface, _)| surface),
                expected.map(|i| surfaces[i]),
                "{kinds}"
            );
            for server in servers {
                server.abort();
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn codex_managed_daemon_is_detected_on_the_host_platform() {
        const CHILD: &str = "FLOWMUX_TEST_CODEX_DAEMON_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(started_by_codex_app_server());
            return;
        }
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "\"$1\" --exact hooks::tests::codex_managed_daemon_is_detected_on_the_host_platform --nocapture; result=$?; exit $result",
                "--managed-daemon",
            ])
            .arg(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn shorten_collapses_whitespace_and_caps_length() {
        let s = "line1\nline2  line3\t\twith\nlots of whitespace";
        let out = shorten_body(s, 1000);
        assert_eq!(out, "line1 line2 line3 with lots of whitespace");
    }

    #[test]
    fn shorten_appends_ellipsis_when_truncated() {
        let s = "abcdefghij".repeat(20);
        let out = shorten_body(&s, 30);
        assert!(out.ends_with('…'));
        assert_eq!(out.chars().count(), 31); // 30 + ellipsis
    }

    #[test]
    fn shorten_empty_input_yields_empty_string() {
        assert_eq!(shorten_body("", 100), "");
        assert_eq!(shorten_body("   \n\n  \t  ", 100), "");
    }

    #[test]
    fn activity_text_is_short_and_single_line() {
        let input = format!("done\n{}", "x".repeat(200));
        let text = completed_activity_text(Some(&input));
        assert!(text.starts_with("Completed: done "));
        assert!(!text.contains('\n'));
        assert_eq!(text.chars().count(), "Completed: ".chars().count() + 161);
    }

    #[test]
    fn tool_activity_text_accepts_identifiers_only() {
        assert_eq!(
            tool_activity_text(Some("mcp__github__search")),
            "Using mcp__github__search"
        );
        assert_eq!(
            tool_activity_text(Some("Bash /home/user/secret")),
            "Working"
        );
        assert_eq!(tool_activity_text(None), "Working");
    }

    #[test]
    fn read_hook_input_parses_stdin_payloads_for_claude_style_hooks() {
        let parsed = read_hook_input(r#"{ "message": "approval needed" }"#.as_bytes());
        assert_eq!(parsed.message.as_deref(), Some("approval needed"));
    }

    #[test]
    fn codex_permission_input_has_no_stable_call_identity() {
        let permission = read_hook_input(
            r#"{
                "hook_event_name":"PermissionRequest",
                "tool_name":"Bash",
                "tool_input":{"description":"build","command":"cargo test"}
            }"#
            .as_bytes(),
        );
        assert!(permission.tool_use_id.is_none());
        assert_eq!(permission.tool_name.as_deref(), Some("Bash"));
    }

    #[test]
    fn post_tool_batch_streams_past_large_ignored_tool_responses() {
        let response = "x".repeat(1024 * 1024 + 64);
        let payload = format!(
            r#"{{
                "session_id":"session-large",
                "hook_event_name":"PostToolBatch",
                "tool_calls":[{{"tool_response":"{response}"}}]
            }}"#
        );
        let parsed = read_hook_input(std::io::Cursor::new(payload));
        assert_eq!(parsed.session_id.as_deref(), Some("session-large"));
    }

    #[test]
    fn claude_notification_types_only_flag_input_prompts() {
        assert!(claude_notification_needs_input(Some("permission_prompt")));
        assert!(claude_notification_needs_input(Some("agent_needs_input")));
        assert!(!claude_notification_needs_input(Some("idle_prompt")));
        assert!(!claude_notification_needs_input(Some("auth_success")));
        assert!(claude_notification_needs_input(None));
    }

    #[test]
    fn claude_stop_failure_fields_are_parsed() {
        let parsed: ClaudeHookInput =
            parse_hook_payload(r#"{"error":"rate_limit","last_assistant_message":"API Error"}"#)
                .unwrap();
        assert_eq!(parsed.error.as_deref(), Some("rate_limit"));
        assert_eq!(parsed.last_assistant_message.as_deref(), Some("API Error"));
    }

    #[test]
    fn claude_input_tools_are_distinguished() {
        assert!(claude_tool_needs_input(Some("AskUserQuestion")));
        assert!(claude_tool_needs_input(Some("ExitPlanMode")));
        assert!(!claude_tool_needs_input(Some("Bash")));
        assert!(!claude_tool_needs_input(None));
    }

    #[test]
    fn build_activity_update_lowercases_agent_and_carries_fields() {
        let req = build_activity_update(
            "Claude",
            Some(AgentActivity::Running),
            Some(4321),
            None,
            None,
        );
        match req {
            Request::AgentActivityUpdate {
                agent,
                activity,
                pid,
                ..
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(activity, Some(AgentActivity::Running));
                assert_eq!(pid, Some(4321));
            }
            other => panic!("expected AgentActivityUpdate, got {other:?}"),
        }
    }

    #[test]
    fn build_activity_update_with_metadata_carries_hook_fields() {
        let req = build_activity_update_with_metadata(
            "Claude",
            Some(AgentActivity::NeedsInput),
            None,
            None,
            None,
            Some("approval needed"),
            Some("waiting"),
            Some("session-1"),
        );
        match req {
            Request::AgentActivityUpdate {
                status,
                source,
                seq,
                message,
                custom_status,
                session_id,
                ..
            } => {
                assert_eq!(status, Some(flowmux_core::AgentStatus::Blocked));
                assert_eq!(source.as_deref(), Some("flowmux:hook"));
                assert!(seq.is_some());
                assert_eq!(message.as_deref(), Some("approval needed"));
                assert_eq!(custom_status.as_deref(), Some("waiting"));
                assert_eq!(session_id.as_deref(), Some("session-1"));
            }
            other => panic!("expected AgentActivityUpdate, got {other:?}"),
        }
    }

    #[test]
    fn claude_activity_update_carries_messaging_environment() {
        let _g = crate::tests::flowmux_pane_env_lock();
        let previous_name = std::env::var_os("FLOWMUX_CLAUDE_SESSION_NAME");
        let previous_socket = std::env::var_os("CLAUDE_CODE_MESSAGING_SOCKET");
        std::env::set_var("FLOWMUX_CLAUDE_SESSION_NAME", "demo-1234-abcd");
        std::env::set_var("CLAUDE_CODE_MESSAGING_SOCKET", "/tmp/claude.sock");

        let request = build_activity_update("Claude", Some(AgentActivity::Idle), None, None, None);

        match previous_name {
            Some(value) => std::env::set_var("FLOWMUX_CLAUDE_SESSION_NAME", value),
            None => std::env::remove_var("FLOWMUX_CLAUDE_SESSION_NAME"),
        }
        match previous_socket {
            Some(value) => std::env::set_var("CLAUDE_CODE_MESSAGING_SOCKET", value),
            None => std::env::remove_var("CLAUDE_CODE_MESSAGING_SOCKET"),
        }

        assert!(matches!(
            request,
            Request::AgentActivityUpdate {
                session_name: Some(name),
                messaging_socket: Some(socket),
                ..
            } if name == "demo-1234-abcd" && socket == "/tmp/claude.sock"
        ));
    }

    #[test]
    fn build_activity_update_none_activity_clears() {
        let req = build_activity_update("codex", None, None, None, None);
        match req {
            Request::AgentActivityUpdate { activity, pid, .. } => {
                assert!(activity.is_none());
                assert!(pid.is_none());
            }
            other => panic!("expected AgentActivityUpdate, got {other:?}"),
        }
    }

    #[test]
    fn build_unknown_activity_update_keeps_presence_without_claiming_idle() {
        let req = build_unknown_activity_update("Codex", Some(42), None, None);
        match req {
            Request::AgentActivityUpdate {
                agent,
                status,
                activity,
                pid,
                custom_status,
                ..
            } => {
                assert_eq!(agent, "codex");
                assert_eq!(status, Some(flowmux_core::AgentStatus::Unknown));
                assert_eq!(activity, None);
                assert_eq!(pid, Some(42));
                assert_eq!(custom_status.as_deref(), Some("Ready"));
            }
            other => panic!("expected AgentActivityUpdate, got {other:?}"),
        }
    }

    #[test]
    fn pid_from_env_parses_and_rejects_zero() {
        let _g = crate::tests::flowmux_pane_env_lock();
        let prev = std::env::var_os("FLOWMUX_AGENT_PID");
        std::env::set_var("FLOWMUX_AGENT_PID", " 4321 ");
        assert_eq!(pid_from_env_var(), Some(4321));
        std::env::set_var("FLOWMUX_AGENT_PID", "0");
        assert_eq!(pid_from_env_var(), None);
        std::env::set_var("FLOWMUX_AGENT_PID", "notanumber");
        assert_eq!(pid_from_env_var(), None);
        match prev {
            Some(v) => std::env::set_var("FLOWMUX_AGENT_PID", v),
            None => std::env::remove_var("FLOWMUX_AGENT_PID"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn parent_process_pid_reports_live_parent() {
        assert!(parent_process_pid().is_some_and(|pid| pid > 0));
    }

    #[test]
    #[cfg(unix)]
    fn pid_from_env_does_not_fallback_to_parent_for_followup_events() {
        let _g = crate::tests::flowmux_pane_env_lock();
        let prev_pid = std::env::var_os("FLOWMUX_AGENT_PID");
        let prev_surface = std::env::var_os("FLOWMUX_SURFACE_ID");
        std::env::remove_var("FLOWMUX_AGENT_PID");
        std::env::set_var(
            "FLOWMUX_SURFACE_ID",
            flowmux_core::SurfaceId::new().to_string(),
        );

        assert_eq!(pid_from_env(), None);
        let parent = parent_process_pid();
        let expected = identified_agent_parent_pid(
            parent,
            parent.and_then(flowmux_procmon::agent_name_for_pid),
        );
        assert_eq!(pid_from_env_or_parent(), expected);

        match prev_pid {
            Some(v) => std::env::set_var("FLOWMUX_AGENT_PID", v),
            None => std::env::remove_var("FLOWMUX_AGENT_PID"),
        }
        match prev_surface {
            Some(v) => std::env::set_var("FLOWMUX_SURFACE_ID", v),
            None => std::env::remove_var("FLOWMUX_SURFACE_ID"),
        }
    }

    #[test]
    fn session_start_parent_fallback_rejects_shell_and_accepts_direct_agent() {
        assert_eq!(identified_agent_parent_pid(Some(42), None), None);
        assert_eq!(
            identified_agent_parent_pid(Some(42), Some("codex")),
            Some(42)
        );
    }

    #[test]
    fn read_codex_hook_input_parses_last_positional_payload() {
        let args = vec![
            "--ignored".to_string(),
            r#"{ "last-assistant-message": "changed 2 files" }"#.to_string(),
        ];
        let parsed = read_codex_hook_input(&args);
        assert_eq!(
            parsed.last_assistant_message.as_deref(),
            Some("changed 2 files")
        );
    }

    #[test]
    fn read_codex_hook_input_parses_legacy_turn_identity() {
        let args = vec![
            r#"{"type":"agent-turn-complete","thread-id":"session-1","turn-id":"turn-1"}"#
                .to_string(),
        ];
        let parsed = read_codex_hook_input(&args);
        assert_eq!(parsed.session_id.as_deref(), Some("session-1"));
        assert_eq!(parsed.turn_id.as_deref(), Some("turn-1"));
    }

    #[test]
    fn read_codex_hook_input_reads_native_stdin_and_legacy_argv_wins() {
        let native = read_codex_hook_input_from(
            &[],
            r#"{"session_id":"native-session","tool_name":"shell"}"#.as_bytes(),
        );
        assert_eq!(native.session_id.as_deref(), Some("native-session"));
        assert_eq!(native.tool_name.as_deref(), Some("shell"));

        let args = vec![r#"{"session_id":"legacy-session"}"#.to_string()];
        let legacy =
            read_codex_hook_input_from(&args, r#"{"session_id":"native-session"}"#.as_bytes());
        assert_eq!(legacy.session_id.as_deref(), Some("legacy-session"));
    }

    #[test]
    fn codex_and_claude_lifecycle_identities_are_parsed() {
        let parsed: ClaudeHookInput = serde_json::from_str(
            r#"{
                "session_id":"session-1",
                "turn_id":"turn-1",
                "tool_use_id":"tool-1",
                "agent_id":"child-1",
                "permission_mode":"bypassPermissions",
                "stop_hook_active":true
            }"#,
        )
        .unwrap();
        assert_eq!(parsed.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(parsed.tool_use_id.as_deref(), Some("tool-1"));
        assert_eq!(parsed.agent_id.as_deref(), Some("child-1"));
        assert_eq!(parsed.permission_mode.as_deref(), Some("bypassPermissions"));
        assert!(parsed.stop_hook_active);
    }

    #[test]
    fn lifecycle_update_carries_surface_session_and_correlation() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let request = build_agent_lifecycle_update(
            "Codex",
            Some(42),
            Some(pane),
            surface,
            "session-1",
            AgentLifecycleEvent::CodexSubagentStarted {
                agent_id: "child-1".into(),
                turn_id: "child-turn-1".into(),
            },
        );
        assert!(matches!(
            request,
            Request::AgentLifecycleUpdate {
                pane: Some(got_pane),
                surface: got_surface,
                agent,
                pid: Some(42),
                session_id,
                lifecycle: AgentLifecycleEvent::CodexSubagentStarted { agent_id, turn_id },
                ..
            } if got_pane == pane
                && got_surface == surface
                && agent == "codex"
                && session_id == "session-1"
                && agent_id == "child-1"
                && turn_id == "child-turn-1"
        ));
    }

    #[test]
    fn read_hook_input_accepts_official_gemini_stdin_payloads() {
        let before = read_hook_input(std::io::Cursor::new(
            r#"{
                "session_id":"gemini-session",
                "hook_event_name":"BeforeAgent",
                "prompt":"do not retain this prompt"
            }"#,
        ));
        assert_eq!(before.session_id.as_deref(), Some("gemini-session"));

        let after = read_hook_input(std::io::Cursor::new(
            r#"{
                "session_id":"gemini-session",
                "hook_event_name":"AfterAgent",
                "prompt_response":"changed two files",
                "stop_hook_active":false
            }"#,
        ));
        assert_eq!(
            after.last_assistant_message.as_deref(),
            Some("changed two files")
        );

        let notification = read_hook_input(std::io::Cursor::new(
            r#"{
                "session_id":"gemini-session",
                "hook_event_name":"Notification",
                "notification_type":"ToolPermission",
                "message":"Approve shell command?",
                "details":{"tool_name":"run_shell_command"}
            }"#,
        ));
        assert_eq!(
            notification.notification_type.as_deref(),
            Some("ToolPermission")
        );
        assert_eq!(
            notification.message.as_deref(),
            Some("Approve shell command?")
        );

        let session_end = read_hook_input(std::io::Cursor::new(
            r#"{
                "session_id":"gemini-session",
                "hook_event_name":"SessionEnd",
                "reason":"exit"
            }"#,
        ));
        assert_eq!(session_end.reason.as_deref(), Some("exit"));
    }

    #[test]
    fn build_stop_notify_falls_back_to_default_body() {
        match build_stop_notify("Claude", None, None, None) {
            Request::Notify {
                title, body, level, ..
            } => {
                assert!(title.contains("Claude"));
                assert_eq!(body, "task complete");
                assert_eq!(level, NotificationLevel::TurnCompleted);
            }
            other => panic!("expected Notify, got {other:?}"),
        }
    }

    #[test]
    fn build_stop_notify_carries_pane_and_surface_for_click_routing() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        match build_stop_notify("Codex", Some("wrote 3 files"), Some(pane), Some(surface)) {
            Request::Notify {
                pane: got_pane,
                surface: got_surface,
                body,
                ..
            } => {
                assert_eq!(got_pane, Some(pane));
                assert_eq!(got_surface, Some(surface));
                assert_eq!(body, "wrote 3 files");
            }
            other => panic!("expected Notify, got {other:?}"),
        }
    }

    #[test]
    fn build_notification_notify_uses_attention_level() {
        let req = build_notification_notify("Claude", Some("permission to run rm"), None, None);
        if let Request::Notify {
            title, body, level, ..
        } = req
        {
            assert_eq!(level, NotificationLevel::NeedsInput);
            assert!(title.contains("Claude"));
            assert!(body.contains("permission"));
        } else {
            panic!("expected Notify");
        }
    }

    #[test]
    fn build_notification_notify_falls_back_when_message_missing() {
        let req = build_notification_notify("OpenCode", None, None, None);
        if let Request::Notify { body, .. } = req {
            assert_eq!(body, "needs your attention");
        } else {
            panic!("expected Notify");
        }
    }

    #[test]
    fn parse_claude_hook_payload_ignores_unused_stop_event_fields() {
        let raw = r#"{
            "session_id": "abc",
            "transcript_path": "/tmp/t.jsonl",
            "cwd": "/home/user/project",
            "hook_event_name": "Stop"
        }"#;
        let parsed: ClaudeHookInput = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.session_id.as_deref(), Some("abc"));
    }

    #[test]
    fn parse_claude_hook_payload_reads_tool_name_without_tool_input() {
        let raw = r#"{
            "session_id": "abc",
            "tool_name": "Bash",
            "tool_input": {"command": "cat /home/user/secret"}
        }"#;
        let parsed: ClaudeHookInput = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.tool_name.as_deref(), Some("Bash"));
        assert_eq!(
            serde_json::to_value(parsed.tool_name).unwrap(),
            serde_json::json!("Bash")
        );
    }

    #[test]
    fn parse_claude_session_end_reason() {
        let parsed: ClaudeHookInput = serde_json::from_str(
            r#"{"session_id":"abc","hook_event_name":"SessionEnd","reason":"prompt_input_exit"}"#,
        )
        .unwrap();
        assert_eq!(parsed.reason.as_deref(), Some("prompt_input_exit"));
    }

    #[test]
    fn codex_and_opencode_session_id_aliases_are_accepted() {
        for raw in [
            r#"{"thread-id":"codex-thread"}"#,
            r#"{"sessionID":"opencode-session"}"#,
            r#"{"sessionId":"camel-session"}"#,
            r#"{"taskId":"cline-task"}"#,
        ] {
            let parsed: ClaudeHookInput = serde_json::from_str(raw).unwrap();
            assert!(parsed.session_id.is_some(), "payload was {raw}");
        }
    }

    #[test]
    fn cline_error_payload_preserves_session_and_child_identity() {
        let input = parse_agent_hook_payload(
            r#"{
            "taskId":"child", "parent_agent_id":"parent",
            "sessionContext":{"rootSessionId":"root"},
            "hookName":"agent_error",
            "error":{"name":"Error","message":"Unauthorized","stack":"ignored"}
        }"#,
        )
        .unwrap();
        assert_eq!(input.session_id.as_deref(), Some("child"));
        assert!(input.is_cline_child());
        assert_eq!(input.event_type.as_deref(), Some("agent_error"));
        assert_eq!(input.error.as_deref(), Some("Unauthorized"));
    }

    #[test]
    fn cline_root_and_legacy_payloads_remain_accepted() {
        for payload in [
            r#"{"taskId":"root"}"#,
            r#"{"taskId":"root","parent_agent_id":null,"sessionContext":{"rootSessionId":"root"}}"#,
            r#"{"taskId":"root","parent_agent_id":"","sessionContext":null}"#,
            r#"{"taskId":"root","agent_id":"agent-root","parent_agent_id":null,"sessionContext":{"rootSessionId":"ui-session"}}"#,
        ] {
            let input = parse_agent_hook_payload(payload).unwrap();
            assert!(!input.is_cline_child(), "{payload}");
            assert_eq!(input.session_id.as_deref(), Some("root"));
        }
    }

    #[test]
    fn antigravity_camel_case_fields_are_accepted() {
        let parsed: ClaudeHookInput = serde_json::from_str(
            r#"{
                "conversationId":"conversation-1",
                "terminationReason":"model_stop",
                "finalModelOutput":"finished the task",
                "fullyIdle":false
            }"#,
        )
        .unwrap();

        assert_eq!(parsed.session_id.as_deref(), Some("conversation-1"));
        assert_eq!(parsed.reason.as_deref(), Some("model_stop"));
        assert_eq!(
            parsed.last_assistant_message.as_deref(),
            Some("finished the task")
        );
        assert_eq!(parsed.fully_idle, Some(false));
        assert_eq!(
            serde_json::from_str::<ClaudeHookInput>(r#"{"conversationId":"conversation-2"}"#)
                .unwrap()
                .fully_idle,
            None
        );
    }

    #[test]
    fn parse_claude_hook_payload_tolerates_unknown_fields() {
        // Future Claude versions may add fields; we must not error.
        let raw = r#"{ "future_field": 42, "hook_event_name": "Notification", "message": "hi" }"#;
        let parsed: ClaudeHookInput = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.message.as_deref(), Some("hi"));
    }

    #[test]
    fn parse_claude_hook_payload_handles_empty_object() {
        let parsed: ClaudeHookInput = serde_json::from_str("{}").unwrap();
        assert!(parsed.session_id.is_none());
    }

    #[tokio::test]
    async fn lifecycle_notification_delivery_requires_a_receipt_or_explicit_legacy_ok() {
        use flowmux_ipc::protocol::{Envelope, Payload};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        const CHILD: &str = "FLOWMUX_DELIVERY_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            for trace in ["0", "1"] {
                let dir = tempfile::tempdir().unwrap();
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "hooks::tests::lifecycle_notification_delivery_requires_a_receipt_or_explicit_legacy_ok", "--nocapture"])
                    .env(CHILD, "1").env("FLOWMUX_AGENT_TRACE", trace)
                    .env_remove("FLOWMUX_LOG").env("XDG_STATE_HOME", dir.path())
                    .output().unwrap();
                assert!(
                    output.status.success(),
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                assert!(!String::from_utf8_lossy(&output.stdout).contains("hook delivery"));
                assert!(!String::from_utf8_lossy(&output.stderr).contains("hook delivery"));
                let logs: String = std::fs::read_dir(dir.path().join("flowmux/logs"))
                    .unwrap()
                    .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
                    .collect();
                if trace == "1" {
                    for outcome in [
                        "applied",
                        "not_applied",
                        "acknowledged",
                        "unexpected_response",
                        "timed_out",
                        "rejected",
                        "transport_error",
                        "connected",
                        "unreachable",
                    ] {
                        assert!(
                            logs.contains(&format!("outcome=\"{outcome}\"")),
                            "missing {outcome}: {logs}"
                        );
                    }
                    assert!(logs.contains("session_key=Some("));
                    assert!(logs.contains("elapsed_ms="));
                } else {
                    assert!(!logs.contains("hook delivery"));
                }
                for private in [
                    "PRIVATE_SESSION_SENTINEL",
                    "Review request",
                    "PRIVATE_ERROR_SENTINEL",
                    "Waiting",
                ] {
                    assert!(!logs.contains(private), "trace exposed {private}");
                }
            }
            return;
        }
        let _guard = flowmux_config::diagnostics::init_logging("delivery-test", "error").unwrap();
        for mode in 0..9 {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("flowmux.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let pane = PaneId::new();
            let surface = SurfaceId::new();
            let target = match mode {
                5 => Some(SurfaceId::new()),
                6 => None,
                _ => Some(surface),
            };
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                let mut reader = tokio::io::BufReader::new(read);
                let mut requests = Vec::new();
                loop {
                    let mut line = String::new();
                    match tokio::time::timeout(
                        Duration::from_millis(150),
                        reader.read_line(&mut line),
                    )
                    .await
                    {
                        Ok(Ok(n)) if n > 0 => {}
                        _ => break,
                    }
                    let envelope: Envelope = serde_json::from_str(&line).unwrap();
                    let Payload::Request(request) = envelope.payload else {
                        panic!("expected request")
                    };
                    requests.push(request);
                    if mode == 8 {
                        break;
                    }
                    if mode == 4 {
                        continue;
                    }
                    let response = Envelope {
                        id: envelope.id,
                        payload: Payload::Response(match mode {
                            0 | 1 => Response::AgentLifecycleReceipt { applied: mode == 0 },
                            3 => Response::Pong,
                            7 => Response::Error(flowmux_ipc::protocol::RpcError::InvalidArgument(
                                "PRIVATE_ERROR_SENTINEL".into(),
                            )),
                            _ => Response::Ok,
                        }),
                    };
                    let wire = serde_json::to_string(&response).unwrap() + "\n";
                    write.write_all(wire.as_bytes()).await.unwrap();
                }
                requests
            });
            let client = try_connect(&socket, Duration::from_millis(50))
                .await
                .unwrap();
            send_hook_requests_with_timeout(
                &client,
                vec![
                    build_agent_lifecycle_update(
                        "agent",
                        None,
                        Some(pane),
                        surface,
                        "PRIVATE_SESSION_SENTINEL",
                        AgentLifecycleEvent::PermissionWaitStarted {
                            reason: flowmux_core::AgentWaitReason::Approval,
                            message: None,
                            status_text: "Waiting".into(),
                            scope: None,
                        },
                    ),
                    build_notification_notify("Agent", Some("Review request"), Some(pane), target),
                ],
                Duration::from_millis(50),
            )
            .await;
            let requests = server.await.unwrap();
            assert_eq!(
                requests.len(),
                if matches!(mode, 2 | 5 | 6) { 2 } else { 1 },
                "mode {mode}"
            );
            let Request::AgentLifecycleUpdate { notification, .. } = &requests[0] else {
                panic!("expected lifecycle")
            };
            assert_eq!(notification.is_some(), !matches!(mode, 5 | 6));
            if let Some(notification) = notification {
                assert_eq!(notification.body, "Review request");
                assert_eq!(notification.level, NotificationLevel::NeedsInput);
            }
            if requests.len() == 2 {
                assert!(
                    matches!(&requests[1], Request::Notify { pane: p, surface: s, body, .. }
                    if *p == Some(pane) && *s == target && body == "Review request")
                );
            }
        }
        let missing = tempfile::tempdir().unwrap();
        assert!(try_connect(
            &missing.path().join("missing.sock"),
            Duration::from_millis(50)
        )
        .await
        .is_none());
    }

    #[tokio::test]
    async fn send_best_effort_times_out_when_daemon_keeps_request_open() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("flowmux.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, _w) = stream.into_split();
            let mut reader = tokio::io::BufReader::new(r);
            let mut line = String::new();
            let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        let client = Client::connect(&socket).await.unwrap();
        let start = std::time::Instant::now();
        send_best_effort_with_timeout(&client, Request::Ping, Duration::from_millis(25)).await;
        assert!(
            start.elapsed() < Duration::from_millis(150),
            "hook notify should return promptly when the daemon does not answer"
        );
        server.abort();
    }

    #[test]
    fn legacy_request_fallback_maps_turn_stop_requested_and_turn_finished() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let stop_req = build_agent_lifecycle_update(
            "gemini",
            Some(1234),
            Some(pane),
            surface,
            "session-abc",
            AgentLifecycleEvent::TurnStopRequested {
                message: Some("done".into()),
                status_text: "Completed".into(),
            },
        );
        let fallback_stopped = legacy_request_fallback(&stop_req).expect("fallback request");
        assert!(matches!(
            &fallback_stopped,
            Request::AgentLifecycleUpdate {
                agent,
                session_id,
                lifecycle: AgentLifecycleEvent::TurnStopped { message, status_text },
                ..
            } if agent == "gemini"
                && session_id == "session-abc"
                && message.as_deref() == Some("done")
                && status_text == "Completed"
        ));

        let fallback_activity =
            legacy_request_fallback(&fallback_stopped).expect("activity fallback");
        assert!(matches!(
            &fallback_activity,
            Request::AgentActivityUpdate {
                agent,
                activity: Some(flowmux_core::AgentActivity::Idle),
                session_id: Some(session_id),
                custom_status: Some(status),
                ..
            } if agent == "gemini" && session_id == "session-abc" && status == "Completed"
        ));

        let finished_req = build_agent_lifecycle_update(
            "gemini",
            None,
            Some(pane),
            surface,
            "session-abc",
            AgentLifecycleEvent::TurnFinished {
                outcome: flowmux_core::AgentTurnOutcome::Completed,
                message: Some("all done".into()),
                status_text: "Completed".into(),
            },
        );
        let fallback_finished = legacy_request_fallback(&finished_req).expect("fallback request");
        assert!(matches!(
            &fallback_finished,
            Request::AgentLifecycleUpdate {
                lifecycle: AgentLifecycleEvent::TurnStopped { message, .. },
                ..
            } if message.as_deref() == Some("all done")
        ));
    }

    #[tokio::test]
    async fn send_best_effort_retries_with_legacy_request_when_daemon_rejects_unrecognized() {
        use flowmux_ipc::protocol::{Envelope, Payload};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("flowmux.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let pane = PaneId::new();
        let surface = SurfaceId::new();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = tokio::io::BufReader::new(read);
            let mut received = Vec::new();
            for i in 0..2 {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let envelope: Envelope = serde_json::from_str(line.trim_end()).unwrap();
                let Payload::Request(req) = envelope.payload else {
                    panic!("expected request");
                };
                received.push(req);
                let response = Envelope {
                    id: envelope.id,
                    payload: Payload::Response(if i == 0 {
                        Response::Error(flowmux_ipc::protocol::RpcError::InvalidArgument(
                            "request not recognized; not started. If flowmux was just updated, restart it".into(),
                        ))
                    } else {
                        Response::Ok
                    }),
                };
                let mut wire = serde_json::to_string(&response).unwrap();
                wire.push('\n');
                write.write_all(wire.as_bytes()).await.unwrap();
            }
            received
        });

        let client = Client::connect(&socket).await.unwrap();
        let initial_req = build_agent_lifecycle_update(
            "gemini",
            Some(123),
            Some(pane),
            surface,
            "session-legacy",
            AgentLifecycleEvent::TurnStopRequested {
                message: None,
                status_text: "Completed".into(),
            },
        );
        let response =
            send_best_effort_with_timeout(&client, initial_req, Duration::from_millis(500)).await;
        assert!(matches!(response, Some(Response::Ok)));

        let received = server.await.unwrap();
        assert_eq!(received.len(), 2);
        assert!(matches!(
            &received[0],
            Request::AgentLifecycleUpdate {
                lifecycle: AgentLifecycleEvent::TurnStopRequested { .. },
                ..
            }
        ));
        assert!(matches!(
            &received[1],
            Request::AgentLifecycleUpdate {
                lifecycle: AgentLifecycleEvent::TurnStopped { .. },
                ..
            }
        ));
    }
}
