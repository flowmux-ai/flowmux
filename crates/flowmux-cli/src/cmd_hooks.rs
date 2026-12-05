// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent-hook install/doctor ops and hook-event handlers.

use super::*;
use flowmux_ipc::protocol::AgentLifecycleEvent;

mod runtime;
use runtime::{build_runtime_activity_update, build_runtime_lifecycle_update, HookTarget};

const RESUME_RETURNED_REASON: &str = "flowmux_resume_returned";
const FLOWMUX_AGENT_NAME_ENV: &str = "FLOWMUX_AGENT_NAME";

fn team_lead_context(
    agent_name: &str,
    pane: Option<PaneId>,
    input: &hooks::ClaudeHookInput,
) -> Option<String> {
    if pane.is_none()
        || std::env::var_os("FLOWMUX_TEAM_WORKER").is_some_and(|value| !value.is_empty())
        || input.agent_id.is_some()
        || input.parent_agent_id.is_some()
    {
        return None;
    }
    let target = match agent_name.to_ascii_lowercase().as_str() {
        "claude" => agent::Target::ClaudeCode,
        name => agent::Target::from_slug(name)?,
    };
    if !agent::Skill::Team.targets().contains(&target) {
        return None;
    }
    let path = agent::Skill::Team.path(
        target,
        &agent::resolved_home().ok()?,
        agent::resolved_codex_home().as_deref(),
        &agent::SkillOverrides::from_env(),
    );
    team_lead_context_at(&path)
}

fn team_lead_context_at(skill: &std::path::Path) -> Option<String> {
    if !skill.is_file() {
        return None;
    }
    let helper = skill.parent()?.join("scripts/team.py");
    if !helper.is_file() {
        return Some(format!(
            "Flowmux Team is incomplete at {}: scripts/team.py is missing. Report this setup failure; do not silently substitute native subagents or create panes. Repair with flowmux agent install --skill flowmux-team for this provider.",
            skill.display()
        ));
    }
    let helper = helper.to_string_lossy().replace('\'', "'\\''");
    Some(format!(
        "Flowmux workspace execution: before each user task, run python3 '{helper}' context. \
         Read {} once per session, and again after an update or loss of its instructions. \
         Use its exact session binding, never infer the workspace from cwd or focus. \
         In mode team, default to the current agent; delegate only for useful independent parallel work, justified independent review, or explicit user requests. \
         Task size or workspace type alone does not justify workers. Use this skill's start/followup in visible panes and verify results. \
         After checking a worker's report, use close JOB with its latest receipt when no follow-up or inspection is planned. \
         Preserve user constraints in assignments. Use --fresh-session for independent review, followup for related corrections, and --no-fallback when a specific or different provider is required. \
         Do not silently replace Flowmux workers with native Agent/subagents. In mode inline, work in the current agent without workers. \
         If assigned a FLOWMUX_TEAM_JOB, complete only that assignment and never delegate. \
         Report context, installation, authentication or quota failures; follow the skill's bounded recovery and never guess another pane or bypass permissions.",
        skill.display()
    ))
}

fn team_hook_response(agent: &str, event: &str, context: &str) -> serde_json::Value {
    if agent.eq_ignore_ascii_case("antigravity") {
        serde_json::json!({"injectSteps": [{"ephemeralMessage": context}]})
    } else {
        serde_json::json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": context}})
    }
}

pub(crate) fn select_hook_agent_name(
    reported: &str,
    env_name: Option<&str>,
    process_name: Option<&str>,
) -> String {
    // Native hook routing is the strongest identity signal. Wrapper env is
    // inherited, so an absolute-path Codex launched from Claude can otherwise
    // be mislabeled with the parent agent and PID.
    known_agent_name(reported)
        .or_else(|| process_name.and_then(known_agent_name))
        .or_else(|| env_name.and_then(known_agent_name))
        .unwrap_or(reported)
        .to_ascii_lowercase()
}

fn known_agent_name(name: &str) -> Option<&'static str> {
    let name = name.trim();
    flowmux_procmon::KNOWN_AGENT_COMMS
        .iter()
        .copied()
        .find(|known| known.eq_ignore_ascii_case(name))
}

fn resolve_hook_agent_name(reported: &str, pid: Option<u32>) -> String {
    let env_name = std::env::var(FLOWMUX_AGENT_NAME_ENV).ok();
    let process_name = pid.and_then(flowmux_procmon::agent_name_for_pid);
    select_hook_agent_name(reported, env_name.as_deref(), process_name)
}

fn inherited_wrapper_conflicts_with(reported: &str) -> bool {
    let reported = known_agent_name(reported);
    std::env::var(FLOWMUX_AGENT_NAME_ENV)
        .ok()
        .as_deref()
        .and_then(known_agent_name)
        .zip(reported)
        .is_some_and(|(inherited, reported)| inherited != reported)
}

fn hook_agent_display_name(agent: &str) -> &str {
    match agent {
        "codex" => "Codex",
        "claude" => "Claude",
        "opencode" => "OpenCode",
        "cline" => "Cline",
        "gemini" => "Gemini",
        "antigravity" => "Antigravity",
        "aider" => "Aider",
        "goose" => "Goose",
        _ => agent,
    }
}

pub(crate) fn build_claude_notification_toast(
    agent: &str,
    notification_type: Option<&str>,
    message: Option<&str>,
    pane: Option<flowmux_core::PaneId>,
    surface: Option<flowmux_core::SurfaceId>,
) -> Option<flowmux_ipc::protocol::Request> {
    use flowmux_core::NotificationLevel;
    use flowmux_ipc::protocol::Request;

    let informational_title = match notification_type {
        Some("quota_auto_resume_fired") => Some(format!("{agent} resumed")),
        Some("quota_auto_resume_disabled") => Some(format!("{agent} auto-resume stopped")),
        Some("agent_completed") => Some(format!("{agent} background agent finished")),
        _ => None,
    };
    if let Some(title) = informational_title {
        return Some(Request::Notify {
            pane,
            surface,
            title,
            body: hooks::normalized_activity_text(message)
                .unwrap_or_else(|| "status changed".into()),
            level: NotificationLevel::Info,
        });
    }
    hooks::claude_notification_needs_input(notification_type)
        .then(|| hooks::build_notification_notify(agent, message, pane, surface))
}

/// Claude reports deliberate session replacement/termination with a specific
/// reason. `other` is non-specific, so retaining that binding preserves
/// recovery across an ambiguous app/terminal teardown. Unknown future reasons
/// also stay resumable rather than risking data loss.
pub(crate) fn claude_session_end_forgets_resume_binding(reason: Option<&str>) -> bool {
    matches!(
        reason,
        Some("clear" | "resume" | "logout" | "prompt_input_exit" | "bypass_permissions_disabled")
    )
}

pub(crate) fn claude_session_end_forget_request(
    agent: &str,
    reason: Option<&str>,
    surface: Option<SurfaceId>,
) -> Option<Request> {
    if !claude_session_end_forgets_resume_binding(reason) {
        return None;
    }
    Some(Request::AgentSessionForget {
        agent: agent.to_ascii_lowercase(),
        surface: surface?,
    })
}

pub(crate) fn generic_resume_return_forget_request(
    agent: &str,
    reason: Option<&str>,
    surface: Option<SurfaceId>,
) -> Option<Request> {
    if reason != Some(RESUME_RETURNED_REASON) {
        return None;
    }
    Some(Request::AgentSessionForget {
        agent: agent.to_ascii_lowercase(),
        surface: surface?,
    })
}

/// Dispatch hook setup, removal, diagnostics, and runtime events. Setup and
/// uninstall only edit configuration; diagnostics and runtime events can
/// connect to the daemon.
pub(crate) async fn run_hooks_op(op: &HooksOp, socket: Option<PathBuf>) -> anyhow::Result<()> {
    use hook_install::HookInstallStatus;
    if std::env::var_os("FLOWMUX_CHAT_SESSION").is_some()
        && matches!(
            op,
            HooksOp::Claude { .. }
                | HooksOp::Codex { .. }
                | HooksOp::Opencode { .. }
                | HooksOp::Gemini { .. }
                | HooksOp::Antigravity { .. }
                | HooksOp::Cline { .. }
        )
    {
        // Chat receives activity from the agent protocol; terminal hook routing
        // could otherwise attach this activity to another tab in the same directory.
        return Ok(());
    }
    match op {
        HooksOp::RefreshShims => {
            for path in hook_install::refresh_agent_shims()? {
                println!("updated {}", path.display());
            }
            Ok(())
        }
        HooksOp::Setup { agent, flowmux_bin } => {
            let bin = flowmux_bin
                .clone()
                .or_else(resolve_self_bin)
                .unwrap_or_else(|| "flowmux".to_string());
            let targets = parse_hook_targets(agent)?;
            let mut errors = Vec::new();
            for t in targets {
                match hook_install::install(t, &bin) {
                    Ok(report) => print_hook_report(&report),
                    Err(e) => errors.push(format!("{:8}  error: {e:#}", t.slug())),
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(anyhow::anyhow!(errors.join("\n")))
            }
        }
        HooksOp::Uninstall { agent } => {
            let targets = parse_hook_targets(agent)?;
            let mut errors = Vec::new();
            for t in targets {
                match hook_install::uninstall(t) {
                    Ok(report) => print_hook_report(&report),
                    Err(e) => errors.push(format!("{:8}  error: {e:#}", t.slug())),
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(anyhow::anyhow!(errors.join("\n")))
            }
        }
        HooksOp::Doctor => {
            run_hooks_doctor(socket.clone()).await;
            let _ = HookInstallStatus::Installed;
            Ok(())
        }
        HooksOp::Claude {
            event,
            pane,
            surface,
        } => run_claude_hook_event(event, socket, *pane, *surface).await,
        HooksOp::Codex { event } => run_generic_agent_hook_event("Codex", event, socket).await,
        HooksOp::Opencode { event } => {
            run_generic_agent_hook_event("OpenCode", event, socket).await
        }
        HooksOp::Gemini { event } => run_generic_agent_hook_event("Gemini", event, socket).await,
        HooksOp::Antigravity { event } => run_antigravity_hook_event(event, socket).await,
        HooksOp::Cline { event } => run_generic_agent_hook_event("Cline", event, socket).await,
    }
}
/// Full diagnostic dump that one command captures: sandbox state,
/// resolved socket + connect outcome, per-agent install status, hook
/// plugin checksums. The single goal is "run this once on the failing host
/// and paste the output."
pub(crate) async fn run_hooks_doctor(socket: Option<PathBuf>) {
    use hook_install::HookTarget;

    println!("=== flowmux hooks doctor ===");

    // 1. Sandbox + env
    let sandbox = flowmux_config::paths::is_flatpak_sandbox();
    println!(
        "sandbox          : {} (FLATPAK_ID={:?})",
        sandbox,
        std::env::var_os("FLATPAK_ID")
    );
    println!("HOME             : {:?}", std::env::var_os("HOME"));
    println!(
        "XDG_RUNTIME_DIR  : {:?}",
        std::env::var_os("XDG_RUNTIME_DIR")
    );
    println!(
        "XDG_CONFIG_HOME  : {:?}",
        std::env::var_os("XDG_CONFIG_HOME")
    );

    // 2. Socket resolution + reachability
    let env_socket = socket
        .clone()
        .or_else(|| std::env::var_os("FLOWMUX_SOCKET_PATH").map(PathBuf::from))
        .or_else(|| std::env::var_os("FLOWMUX_SOCKET").map(PathBuf::from));
    let resolved = env_socket
        .clone()
        .unwrap_or_else(flowmux_config::paths::runtime_socket);
    println!(
        "socket primary   : {resolved:?} (source={})",
        if env_socket.is_some() {
            "env"
        } else {
            "fallback"
        }
    );
    println!(
        "  exists?        : {} symlink_target?={:?}",
        resolved.exists(),
        std::fs::read_link(&resolved).ok()
    );

    if let Some(cache) = flowmux_config::paths::host_visible_cache_dir() {
        println!("cache dir        : {cache:?} exists={}", cache.exists());
        if let Ok(entries) = std::fs::read_dir(&cache) {
            for e in entries.flatten() {
                let name = e.file_name();
                let name_s = name.to_string_lossy();
                if name_s.starts_with("flowmux-") && name_s.ends_with(".sock") {
                    println!("  per-pid sock   : {:?}", e.path());
                }
            }
        }
    }

    // Probe the same socket resolution and fallback scan used by agent hooks.
    println!("daemon ping      : ...");
    match hooks::connect_daemon(socket).await {
        Some(client) => {
            let timeout = std::time::Duration::from_millis(750);
            match tokio::time::timeout(timeout, client.call(flowmux_ipc::protocol::Request::Ping))
                .await
            {
                Ok(Ok(flowmux_ipc::protocol::Response::Pong)) => {
                    println!("  -> connected; ping acknowledged")
                }
                Ok(Ok(_)) => println!("  -> connected; unexpected ping response"),
                Ok(Err(e)) => println!("  -> connected but rpc failed: {e}"),
                Err(_) => println!("  -> connected but ping timed out"),
            }
            println!("--- current agent evidence (snapshot, not delivery history) ---");
            match tokio::time::timeout(
                timeout,
                client.call(flowmux_ipc::protocol::Request::WorkspaceTree),
            )
            .await
            {
                Ok(Ok(flowmux_ipc::protocol::Response::Tree { workspaces })) => {
                    for line in hook_live_evidence(&workspaces) {
                        println!("{line}");
                    }
                }
                Ok(Ok(_)) => println!("  evidence unavailable: unsupported response"),
                Ok(Err(_)) => println!("  evidence unavailable: transport error"),
                Err(_) => println!("  evidence unavailable: query timed out"),
            }
        }
        None => println!("  -> UNREACHABLE"),
    }
    println!("Installation and a successful hook exit do not prove state application.");
    println!(
        "An acknowledged request is not an applied-state receipt; a timeout is indeterminate."
    );
    println!("Agent trace: set FLOWMUX_AGENT_TRACE=1 before launching an isolated Flowmux instance and its agents.");
    println!(
        "Trace files: {:?}; hook transport and state decisions use surface/sequence/session keys.",
        flowmux_config::paths::logs_dir()
    );

    // 3. Per-agent install state
    println!();
    println!("--- agents ---");
    for t in HookTarget::ALL {
        let label = match t {
            HookTarget::Claude => "claude",
            HookTarget::Codex => "codex",
            HookTarget::OpenCode => "opencode",
            HookTarget::Gemini => "gemini",
            HookTarget::Antigravity => "antigravity",
            HookTarget::Cline => "cline",
        };
        let entry = hook_install::check(*t);
        println!("{label:8}  status={:?}", entry.status);
        if *t == HookTarget::Codex {
            println!("           trust is user-controlled; verify changed hooks with Codex /hooks");
        }
        for p in &entry.paths {
            let info = if p.exists() {
                let len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                format!("exists len={len}B")
            } else {
                "missing".into()
            };
            println!("           {p:?} ({info})");
        }
    }
}

pub(crate) fn hook_live_evidence(
    workspaces: &[flowmux_ipc::protocol::TreeWorkspace],
) -> Vec<String> {
    let mut lines = Vec::new();
    for (surface, agent) in workspaces
        .iter()
        .flat_map(|w| &w.panes)
        .flat_map(|p| &p.tabs)
        .filter_map(|t| t.agent.as_ref().map(|a| (t.id, a)))
    {
        if lines.len() == 32 {
            lines.push(
                "  additional agents omitted; use flowmux --json agents for all surfaces".into(),
            );
            break;
        }
        let owner = match agent.source.as_deref() {
            Some("flowmux:hook") => "hook",
            Some("flowmux:screen") => "screen",
            Some(flowmux_core::AGENT_SOURCE_PROC) => "process",
            _ => "unconfirmed",
        };
        let evidence = agent
            .status_evidence
            .map(|e| format!("{:?} since {}", e.source, e.since))
            .unwrap_or_else(|| "unconfirmed".into());
        let waits = agent
            .pending_waits
            .iter()
            .take(8)
            .map(|wait| {
                format!(
                    "{:?}:{:?}/{:?} retry={:?} context={:?}",
                    wait.scope,
                    wait.reason,
                    wait.actor,
                    wait.retry,
                    wait.context_evidence.map(|e| e.source)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("  surface={surface} owner={owner} status={:?} evidence={evidence} seq={:?} session_key={:?} wait_scopes={} waits=[{waits}{}]",
            agent.status, agent.seq, flowmux_config::diagnostics::agent_trace_key(agent.session_id.as_deref()), agent.pending_waits.len(),
            if agent.pending_waits.len() > 8 { ", additional scopes omitted" } else { "" }));
    }
    if lines.is_empty() {
        lines.push(
            "  no current agent evidence; installation alone does not establish a live session"
                .into(),
        );
    }
    lines
}
pub(crate) fn parse_hook_targets(
    agents: &[String],
) -> anyhow::Result<Vec<hook_install::HookTarget>> {
    if agents.is_empty() {
        return Ok(hook_install::HookTarget::ALL.to_vec());
    }
    agents
        .iter()
        .map(|s| {
            hook_install::HookTarget::from_slug(s)
                .ok_or_else(|| anyhow::anyhow!("unknown hook target: {s}"))
        })
        .collect()
}
pub(crate) fn print_hook_report(report: &hook_install::HookInstallReport) {
    let label = report.target.slug();
    match &report.status {
        hook_install::HookInstallStatus::Installed if report.touched_paths.is_empty() => {
            println!("{label:8}  ok");
        }
        hook_install::HookInstallStatus::Installed => {
            for p in &report.touched_paths {
                println!("{label:8}  wrote  {}", p.display());
            }
        }
        hook_install::HookInstallStatus::Skipped => {
            println!("{label:8}  skipped (agent not installed)");
        }
    }
    if report.target == hook_install::HookTarget::Codex
        && matches!(report.status, hook_install::HookInstallStatus::Installed)
    {
        println!("           restart Codex and review changed hooks with /hooks");
    }
}
/// Best-effort discovery of the running `flowmux` binary path so the
/// command lines we drop into `~/.claude/settings.json` etc. survive
/// when the user has multiple `flowmux` builds on PATH.
pub(crate) fn resolve_self_bin() -> Option<String> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .and_then(|p| p.to_str().map(|s| s.to_string()))
}
pub(crate) async fn run_claude_hook_event(
    event: &ClaudeHookEvent,
    socket: Option<PathBuf>,
    cli_pane: Option<flowmux_core::PaneId>,
    cli_surface: Option<flowmux_core::SurfaceId>,
) -> anyhow::Result<()> {
    use flowmux_core::AgentActivity::{Idle, NeedsInput, Running};
    use hooks::*;
    let input = read_claude_hook_input();
    let managed = match HookTarget::managed_from_env("claude") {
        Ok(target) => target,
        Err(error) => {
            tracing::debug!(target: "flowmux_hook", %error, "managed hook context rejected");
            return Ok(());
        }
    };
    let pane = managed
        .is_none()
        .then(|| cli_pane.or_else(pane_from_env))
        .flatten();
    let surface = managed.or_else(|| cli_surface.or_else(surface_from_env).map(HookTarget::Tab));
    let context_event = match event {
        ClaudeHookEvent::SessionStart => Some("SessionStart"),
        ClaudeHookEvent::PromptSubmit => Some("UserPromptSubmit"),
        _ => None,
    };
    if let Some((event, context)) = context_event.and_then(|event| {
        team_lead_context("claude", cli_pane.or_else(pane_from_env), &input)
            .map(|context| (event, context))
    }) {
        // Keep the instruction to verify context even when lifecycle routing is unavailable.
        println!("{}", team_hook_response("claude", event, &context));
    }
    // Claude's shared background daemon can inherit another workspace's entire environment.
    let (client, pane, surface) = if managed.is_some() {
        (None, pane, surface)
    } else {
        match resolve_direct_agent_source("claude", socket.clone()).await {
            Ok((client, pane, surface))
                if cli_pane.is_none_or(|expected| expected == pane)
                    && cli_surface.is_none_or(|expected| expected == surface) =>
            {
                (Some(client), Some(pane), Some(HookTarget::Tab(surface)))
            }
            Ok(_) => {
                tracing::debug!(target: "flowmux_agent", "Claude hook rejected: explicit context differs from caller");
                return Ok(());
            }
            Err(error) => {
                tracing::debug!(target: "flowmux_agent", %error, "Claude hook origin rejected");
                return Ok(());
            }
        }
    };
    let pid = if inherited_wrapper_conflicts_with("claude") {
        None
    } else {
        match event {
            ClaudeHookEvent::SessionStart => pid_from_env_or_parent(),
            _ => pid_from_env(),
        }
    };
    let agent = resolve_hook_agent_name("claude", pid);
    let agent_display_name = hook_agent_display_name(&agent);
    let mut reqs: Vec<_> = Vec::new();
    match event {
        ClaudeHookEvent::Stop => {
            // Stop ends the response even when shells or scheduled jobs remain.
            // Later prompt/tool events report any resumed work independently.
            let body = normalized_activity_text(input.last_assistant_message.as_deref());
            let status_text = completed_activity_text(body.as_deref());
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::TurnStopped {
                        message: body,
                        status_text,
                    },
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(Idle),
                    pid,
                    pane,
                    surface,
                    body.as_deref(),
                    Some(&status_text),
                    input.session_id.as_deref(),
                ));
                reqs.push(build_stop_notify(
                    agent_display_name,
                    body.as_deref(),
                    pane,
                    surface.and_then(HookTarget::tab),
                ));
            }
        }
        ClaudeHookEvent::StopFailure => {
            let reason = match input.error.as_deref() {
                Some("rate_limit" | "usage_limit") => flowmux_core::AgentWaitReason::Quota,
                Some("authentication_failed" | "cloud_credential_error") => {
                    flowmux_core::AgentWaitReason::Authentication
                }
                _ => flowmux_core::AgentWaitReason::ApiFailure,
            };
            let message = normalized_activity_text(input.last_assistant_message.as_deref())
                .or_else(|| {
                    input
                        .error
                        .as_deref()
                        .map(|error| format!("API error: {error}"))
                });
            let status_text = message.as_deref().unwrap_or("API request failed");
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::SessionWaitStarted {
                        context: None,
                        outcome: Some(flowmux_core::AgentTurnOutcome::Failed),
                        reason,
                        message: message.clone(),
                        status_text: status_text.to_string(),
                        scope: Some(
                            if matches!(input.error.as_deref(), Some("rate_limit" | "usage_limit"))
                            {
                                "quota".into()
                            } else {
                                "api_failure".into()
                            },
                        ),
                    },
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(NeedsInput),
                    pid,
                    pane,
                    surface,
                    message.as_deref(),
                    Some(status_text),
                    input.session_id.as_deref(),
                ));
            }
            reqs.push(build_failure_notify(
                agent_display_name,
                message.as_deref(),
                pane,
                surface.and_then(HookTarget::tab),
            ));
        }
        ClaudeHookEvent::Notification => {
            let notification_type = input.notification_type.as_deref();
            let msg = normalized_activity_text(input.message.as_deref());
            match notification_type {
                Some("quota_auto_resume_fired" | "quota_auto_resume_disabled") => {
                    if let (Some(surface), Some(session_id)) =
                        (surface, input.session_id.as_deref())
                    {
                        let resumed = notification_type == Some("quota_auto_resume_fired");
                        reqs.push(build_runtime_lifecycle_update(
                            &agent,
                            pid,
                            pane,
                            surface,
                            session_id,
                            AgentLifecycleEvent::SessionWaitResolved {
                                status_text: if resumed {
                                    "Working".into()
                                } else {
                                    "Auto-resume disabled".into()
                                },
                                resume: resumed,
                                scope: Some("quota".into()),
                            },
                        ));
                    }
                }
                Some("agent_completed" | "agent_needs_input") => {
                    // These refer to an unattributed background session, not
                    // necessarily the pane's root session. Forward attention
                    // only; no payload identity exists for safe resolution.
                }
                _ if !claude_notification_needs_input(notification_type) => return Ok(()),
                _ => {
                    let status_text = msg.as_deref().unwrap_or("Waiting for input");
                    let batch_wait = matches!(
                        notification_type,
                        Some("permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog")
                    );
                    if let (Some(surface), Some(session_id)) =
                        (surface, input.session_id.as_deref())
                    {
                        let lifecycle = if batch_wait {
                            AgentLifecycleEvent::PermissionWaitStarted {
                                reason: flowmux_core::AgentWaitReason::Unknown,
                                message: msg.clone(),
                                status_text: status_text.to_string(),
                                scope: None,
                            }
                        } else {
                            AgentLifecycleEvent::SessionWaitStarted {
                                context: Some(flowmux_core::AgentWaitContext {
                                    actor: flowmux_core::AgentWaitActor::User,
                                    retry: if notification_type == Some("quota_auto_resume_stale") {
                                        flowmux_core::AgentRetryState::Manual
                                    } else {
                                        flowmux_core::AgentRetryState::Unknown
                                    },
                                }),
                                outcome: None,
                                reason: if notification_type == Some("quota_auto_resume_stale") {
                                    flowmux_core::AgentWaitReason::Quota
                                } else {
                                    flowmux_core::AgentWaitReason::Unknown
                                },
                                message: msg.clone(),
                                status_text: status_text.to_string(),
                                scope: Some(
                                    if notification_type == Some("quota_auto_resume_stale") {
                                        "quota".into()
                                    } else {
                                        "agent_input".into()
                                    },
                                ),
                            }
                        };
                        reqs.push(build_runtime_lifecycle_update(
                            &agent, pid, pane, surface, session_id, lifecycle,
                        ));
                    } else {
                        reqs.push(build_runtime_activity_update(
                            &agent,
                            Some(NeedsInput),
                            pid,
                            pane,
                            surface,
                            msg.as_deref(),
                            Some(status_text),
                            input.session_id.as_deref(),
                        ));
                    }
                }
            }
            if let Some(notification) = build_claude_notification_toast(
                agent_display_name,
                notification_type,
                msg.as_deref(),
                pane,
                surface.and_then(HookTarget::tab),
            ) {
                reqs.push(notification);
            }
        }
        ClaudeHookEvent::PermissionRequest => {
            let msg = normalized_activity_text(input.message.as_deref());
            // Claude deliberately omits tool_use_id here. PostToolBatch is the
            // first authoritative boundary after every parallel permission in
            // this model-call batch has resolved.
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::PermissionWaitStarted {
                        reason: if input
                            .tool_name
                            .as_deref()
                            .is_some_and(|name| name.eq_ignore_ascii_case("AskUserQuestion"))
                        {
                            flowmux_core::AgentWaitReason::Question
                        } else {
                            flowmux_core::AgentWaitReason::Approval
                        },
                        message: msg.clone(),
                        status_text: "Waiting for approval".into(),
                        scope: None,
                    },
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(NeedsInput),
                    pid,
                    pane,
                    surface,
                    msg.as_deref(),
                    Some("Waiting for approval"),
                    input.session_id.as_deref(),
                ));
            }
            reqs.push(build_notification_notify(
                agent_display_name,
                msg.as_deref(),
                pane,
                surface.and_then(HookTarget::tab),
            ));
        }
        // SessionStart registers the agent's presence (and PID, for the
        // liveness sweep) without claiming it is working yet.
        ClaudeHookEvent::SessionStart if managed.is_some() => {
            reqs.push(runtime::session_start(
                managed.unwrap(),
                input.session_id.as_deref(),
                flowmux_core::AgentStatus::Idle,
            ));
        }
        ClaudeHookEvent::SessionStart => {
            reqs.push(build_runtime_activity_update(
                &agent,
                Some(Idle),
                pid,
                pane,
                surface,
                None,
                Some("Ready"),
                input.session_id.as_deref(),
            ));
        }
        // A new prompt starts a root turn and clears waits from the previous turn.
        ClaudeHookEvent::PromptSubmit => {
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: input.turn_id.clone(),
                        status_text: "Starting turn".into(),
                    },
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(Running),
                    pid,
                    pane,
                    surface,
                    None,
                    Some("Starting turn"),
                    input.session_id.as_deref(),
                ));
            }
        }
        ClaudeHookEvent::PreToolUse => {
            let needs_input = claude_tool_needs_input(input.tool_name.as_deref());
            let status_text = if needs_input {
                "Waiting for input".into()
            } else {
                tool_activity_text(input.tool_name.as_deref())
            };
            if needs_input {
                if let (Some(surface), Some(session_id), Some(tool_use_id)) = (
                    surface,
                    input.session_id.as_deref(),
                    input.tool_use_id.as_deref(),
                ) {
                    reqs.push(build_runtime_lifecycle_update(
                        &agent,
                        pid,
                        pane,
                        surface,
                        session_id,
                        AgentLifecycleEvent::WaitStarted {
                            reason: if input
                                .tool_name
                                .as_deref()
                                .is_some_and(|name| name.eq_ignore_ascii_case("AskUserQuestion"))
                            {
                                flowmux_core::AgentWaitReason::Question
                            } else {
                                flowmux_core::AgentWaitReason::Approval
                            },
                            item_id: tool_use_id.to_string(),
                            message: None,
                            status_text: status_text.clone(),
                        },
                    ));
                } else if let (Some(surface), Some(session_id)) =
                    (surface, input.session_id.as_deref())
                {
                    reqs.push(build_runtime_lifecycle_update(
                        &agent,
                        pid,
                        pane,
                        surface,
                        session_id,
                        AgentLifecycleEvent::SessionWaitStarted {
                            context: None,
                            outcome: None,
                            reason: if input
                                .tool_name
                                .as_deref()
                                .is_some_and(|name| name.eq_ignore_ascii_case("AskUserQuestion"))
                            {
                                flowmux_core::AgentWaitReason::Question
                            } else {
                                flowmux_core::AgentWaitReason::Approval
                            },
                            message: None,
                            status_text: status_text.clone(),
                            scope: Some("tool_input".into()),
                        },
                    ));
                } else {
                    reqs.push(build_runtime_activity_update(
                        &agent,
                        Some(NeedsInput),
                        pid,
                        pane,
                        surface,
                        None,
                        Some(&status_text),
                        input.session_id.as_deref(),
                    ));
                }
                if input.permission_mode.as_deref() == Some("bypassPermissions") {
                    reqs.push(build_notification_notify(
                        agent_display_name,
                        None,
                        pane,
                        surface.and_then(HookTarget::tab),
                    ));
                }
            } else {
                if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                    reqs.push(build_runtime_lifecycle_update(
                        &agent,
                        pid,
                        pane,
                        surface,
                        session_id,
                        AgentLifecycleEvent::ProgressObserved { status_text },
                    ));
                } else {
                    reqs.push(build_runtime_activity_update(
                        &agent,
                        Some(Running),
                        pid,
                        pane,
                        surface,
                        None,
                        Some(&status_text),
                        input.session_id.as_deref(),
                    ));
                }
            }
        }
        ClaudeHookEvent::PostToolUse
        | ClaudeHookEvent::PostToolUseFailure
        | ClaudeHookEvent::PermissionDenied => {
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                if claude_tool_needs_input(input.tool_name.as_deref()) {
                    if let Some(tool_use_id) = input.tool_use_id.as_deref() {
                        reqs.push(build_runtime_lifecycle_update(
                            &agent,
                            pid,
                            pane,
                            surface,
                            session_id,
                            AgentLifecycleEvent::WaitResolved {
                                item_id: tool_use_id.to_string(),
                            },
                        ));
                    }
                }
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Working".into(),
                    },
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(Running),
                    pid,
                    pane,
                    surface,
                    None,
                    Some("Working"),
                    input.session_id.as_deref(),
                ));
            }
        }
        ClaudeHookEvent::PostToolBatch => {
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::ToolBatchFinished {
                        status_text: "Working".into(),
                    },
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(Running),
                    pid,
                    pane,
                    surface,
                    None,
                    Some("Working"),
                    input.session_id.as_deref(),
                ));
            }
        }
        // Real teardown (covers Ctrl+C, where Stop never fires). The
        // daemon PID sweep is the backstop for a hard kill that skips
        // SessionEnd too.
        ClaudeHookEvent::SessionEnd => {
            reqs.push(build_runtime_activity_update(
                &agent,
                None,
                pid,
                pane,
                surface,
                None,
                Some("Session ended"),
                input.session_id.as_deref(),
            ));
            if let Some(request) = claude_session_end_forget_request(
                &agent,
                input.reason.as_deref(),
                surface.and_then(HookTarget::tab),
            ) {
                reqs.push(request);
            }
        }
    };
    if managed.is_some() {
        runtime::send_managed(socket, reqs).await;
    } else if let Some(client) = client {
        hooks::send_hook_requests(&client, reqs).await;
    }
    Ok(())
}
pub(crate) async fn run_antigravity_hook_event(
    event: &AgentHookEvent,
    socket: Option<PathBuf>,
) -> anyhow::Result<()> {
    run_generic_agent_hook_event("Antigravity", event, socket).await
}

pub(crate) fn write_antigravity_hook_response<W: std::io::Write>(
    event: &AgentHookEvent,
    writer: &mut W,
) -> std::io::Result<()> {
    if matches!(event, AgentHookEvent::Stop { .. }) {
        writeln!(writer, r#"{{"decision":""}}"#)
    } else {
        writeln!(writer, "{{}}")
    }
}

#[cfg(test)]
pub(crate) fn build_generic_stop_requests(
    reported_agent: &str,
    agent: &str,
    agent_display_name: &str,
    input: &hooks::ClaudeHookInput,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Vec<Request> {
    runtime_generic_stop_requests(
        reported_agent,
        agent,
        agent_display_name,
        input,
        pid,
        pane,
        surface.map(HookTarget::Tab),
    )
}

fn runtime_generic_stop_requests(
    reported_agent: &str,
    agent: &str,
    agent_display_name: &str,
    input: &hooks::ClaudeHookInput,
    pid: Option<u32>,
    pane: Option<flowmux_core::PaneId>,
    surface: Option<HookTarget>,
) -> Vec<Request> {
    use flowmux_core::AgentActivity::Idle;
    use hooks::*;

    let managed = matches!(surface, Some(HookTarget::Managed { .. }));

    if let Some(request) = generic_resume_return_forget_request(
        agent,
        input.reason.as_deref(),
        surface.and_then(HookTarget::tab),
    ) {
        return vec![request];
    }
    if reported_agent.eq_ignore_ascii_case("antigravity") && input.fully_idle == Some(false) {
        return Vec::new();
    }

    let outcome = if reported_agent.eq_ignore_ascii_case("antigravity") {
        match input.reason.as_deref() {
            Some("ERROR") => Some(flowmux_core::AgentTurnOutcome::Failed),
            Some("USER_CANCELED") => Some(flowmux_core::AgentTurnOutcome::Canceled),
            _ => None,
        }
    } else {
        None
    };
    let body = normalized_activity_text(if outcome.is_some() {
        input
            .error
            .as_deref()
            .or(input.message.as_deref())
            .or(input.last_assistant_message.as_deref())
    } else {
        input.last_assistant_message.as_deref()
    });
    let status_text = outcome.map_or_else(
        || completed_activity_text(body.as_deref()),
        |outcome| outcome.status_text().to_string(),
    );
    if reported_agent.eq_ignore_ascii_case("codex") {
        if let (Some(surface), Some(session_id), Some(turn_id)) = (
            surface,
            input.session_id.as_deref(),
            input.turn_id.as_deref(),
        ) {
            return vec![build_runtime_lifecycle_update(
                agent,
                pid,
                pane,
                surface,
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: turn_id.to_string(),
                    message: body,
                    status_text,
                    stop_hook_active: input.stop_hook_active,
                },
            )];
        }
    }

    if !reported_agent.eq_ignore_ascii_case("codex") {
        if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
            let mut requests = vec![build_runtime_lifecycle_update(
                agent,
                pid,
                pane,
                surface,
                session_id,
                if let Some(outcome) = outcome {
                    AgentLifecycleEvent::TurnFinished {
                        outcome,
                        message: body,
                        status_text,
                    }
                } else if reported_agent.eq_ignore_ascii_case("gemini")
                    || reported_agent.eq_ignore_ascii_case("antigravity")
                {
                    AgentLifecycleEvent::TurnStopRequested {
                        message: body,
                        status_text,
                    }
                } else {
                    AgentLifecycleEvent::TurnStopped {
                        message: body,
                        status_text,
                    }
                },
            )];
            if outcome == Some(flowmux_core::AgentTurnOutcome::Failed) && !managed {
                requests.push(build_failure_notify(
                    agent_display_name,
                    input.error.as_deref().or(input.message.as_deref()),
                    pane,
                    Some(surface).and_then(HookTarget::tab),
                ));
            }
            return requests;
        }
    }

    if let Some(outcome) = outcome {
        let mut requests = vec![build_runtime_activity_update(
            agent,
            Some(Idle),
            pid,
            pane,
            surface,
            body.as_deref(),
            Some(outcome.status_text()),
            input.session_id.as_deref(),
        )];
        if outcome == flowmux_core::AgentTurnOutcome::Failed && !managed {
            requests.push(build_failure_notify(
                agent_display_name,
                body.as_deref(),
                pane,
                surface.and_then(HookTarget::tab),
            ));
        }
        return requests;
    }

    // Without session routing, a provisional stop cannot be corroborated.
    if reported_agent.eq_ignore_ascii_case("gemini")
        || reported_agent.eq_ignore_ascii_case("antigravity")
    {
        return Vec::new();
    }

    vec![
        build_runtime_activity_update(
            agent,
            Some(Idle),
            pid,
            pane,
            surface,
            body.as_deref(),
            Some(&status_text),
            input.session_id.as_deref(),
        ),
        build_stop_notify(
            agent_display_name,
            body.as_deref(),
            pane,
            surface.and_then(HookTarget::tab),
        ),
    ]
}

/// Cline reports the resumable `sessions.db` identity as
/// `sessionContext.rootSessionId`, while `taskId` (and `conversationId`) carry
/// the client conversation id (`conv_…`) that `cline --id` cannot resolve —
/// resuming such an id fails with "Session not found". Rewrite the parsed
/// session id in place so every persisted binding uses the resumable identity.
fn normalize_cline_resume_identity(input: &mut hooks::ClaudeHookInput) {
    let Some(root) = input
        .cline_session_context
        .as_ref()
        .and_then(|context| context.root_session_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
    else {
        return;
    };
    if input.session_id.as_deref() != Some(root.as_str()) {
        input.session_id = Some(root);
    }
}

pub(crate) async fn run_generic_agent_hook_event(
    reported_agent: &str,
    event: &AgentHookEvent,
    socket: Option<PathBuf>,
) -> anyhow::Result<()> {
    use hooks::*;
    let env_pane = pane_from_env();
    let env_surface = surface_from_env();
    let (cli_pane, cli_surface, args) = match event {
        AgentHookEvent::Stop {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::Notification {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::Running {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::TurnStart {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::SubagentStart {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::SubagentStop {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::Interrupt {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::SessionStart {
            pane,
            surface,
            args,
        }
        | AgentHookEvent::SessionEnd {
            pane,
            surface,
            args,
        } => (*pane, *surface, args),
    };
    // CLI flags win over env so the OpenCode Flatpak plugin (which
    // passes them explicitly across the sandbox boundary) is the
    // single source of truth for pane/surface attribution. Non-flatpak
    // callers leave the flags unset and we recover the values from
    // env, preserving the legacy code path.
    let managed = match HookTarget::managed_from_env(reported_agent) {
        Ok(target) => target,
        Err(error) => {
            tracing::debug!(target: "flowmux_hook", %error, "managed hook context rejected");
            return Ok(());
        }
    };
    let pane = managed.is_none().then_some(cli_pane.or(env_pane)).flatten();
    let surface = managed.or_else(|| cli_surface.or(env_surface).map(HookTarget::Tab));
    use flowmux_core::AgentActivity::{NeedsInput, Running};
    let pid = if inherited_wrapper_conflicts_with(reported_agent) {
        None
    } else {
        match event {
            AgentHookEvent::SessionStart { .. } => hooks::pid_from_env_or_parent(),
            _ => hooks::pid_from_env(),
        }
    };
    // Gemini and native Codex hooks deliver JSON on stdin. Codex retains a
    // positional legacy-notify fallback; OpenCode passes its payload as an arg.
    let input = if (reported_agent.eq_ignore_ascii_case("gemini")
        || reported_agent.eq_ignore_ascii_case("antigravity"))
        && args.is_empty()
    {
        read_claude_hook_input()
    } else {
        read_codex_hook_input(args)
    };
    let mut input = input;
    let context_event = match (reported_agent.to_ascii_lowercase().as_str(), event) {
        ("codex" | "gemini" | "antigravity", AgentHookEvent::SessionStart { .. }) => {
            Some("SessionStart")
        }
        ("codex", AgentHookEvent::TurnStart { .. }) => Some("UserPromptSubmit"),
        ("gemini", AgentHookEvent::TurnStart { .. }) => Some("BeforeAgent"),
        ("gemini", AgentHookEvent::Running { .. })
            if input
                .event_type
                .as_deref()
                .is_none_or(|event| event == "BeforeAgent") =>
        {
            Some("BeforeAgent")
        }
        ("antigravity", AgentHookEvent::TurnStart { .. }) => Some("PreInvocation"),
        _ => None,
    };
    if let Some((event, context)) = context_event.and_then(|event| {
        team_lead_context(reported_agent, pane, &input).map(|context| (event, context))
    }) {
        // Context discovery must still run when lifecycle IPC cannot establish a route.
        println!("{}", team_hook_response(reported_agent, event, &context));
    } else if reported_agent.eq_ignore_ascii_case("antigravity") {
        write_antigravity_hook_response(event, &mut std::io::stdout().lock())?;
    }
    // Cline children inherit the root tab's routing but own a different session.
    if reported_agent.eq_ignore_ascii_case("cline") && input.is_cline_child() {
        return Ok(());
    }
    // Cline reports the resumable `sessions.db` identity as
    // `sessionContext.rootSessionId`; `taskId` is the client conversation id
    // (`conv_…`) that `cline --id` cannot resolve. Normalize once so every
    // persisted binding resumes the session the CLI can actually find.
    if reported_agent.eq_ignore_ascii_case("cline") {
        normalize_cline_resume_identity(&mut input);
    }
    // Legacy notify also fires for ephemeral title jobs in dedicated TUIs.
    if reported_agent.eq_ignore_ascii_case("codex")
        && input.event_type.as_deref() == Some("agent-turn-complete")
    {
        use flowmux_state::session_history::{codex_session_cwd, SessionAgent};
        let root = input
            .session_id
            .as_deref()
            .and_then(|id| codex_session_cwd(&SessionAgent::Codex.env_history_home()?, id));
        if root.is_none() {
            return Ok(());
        }
    }
    // Codex's shared app-server daemon runs every tab's hooks with the pane,
    // tab and socket of whichever pane first launched it. Ask the flowmux
    // windows which tab runs this session instead. The daemon outlives the
    // tab, so it is not the agent PID either.
    let mut session_route = None;
    let (pane, surface, pid) = if reported_agent.eq_ignore_ascii_case("codex")
        && managed.is_none()
        && started_by_codex_app_server()
    {
        let Some(session_id) = input.session_id.as_deref() else {
            tracing::debug!(target: "flowmux_agent", reason = "missing_session", "Codex route rejected");
            return Ok(());
        };
        let session_start = matches!(event, AgentHookEvent::SessionStart { .. })
            && matches!(
                input.source.as_deref(),
                Some("startup" | "resume" | "clear")
            );
        let Some((client, pane, surface, other_session)) =
            resolve_codex_tab(session_id, input.cwd.as_deref(), session_start).await
        else {
            tracing::debug!(target: "flowmux_agent", reason = "route_unavailable", "Codex route rejected");
            return Ok(());
        };
        session_route = Some((client, other_session));
        (Some(pane), Some(HookTarget::Tab(surface)), None)
    } else {
        (pane, surface, pid)
    };
    let agent = resolve_hook_agent_name(reported_agent, pid);
    let agent_display_name = hook_agent_display_name(&agent);
    let mut reqs: Vec<_> = Vec::new();
    // Only a session start moves a tab off another session, as when a `/new`
    // opened this thread in it. Built first: requests carry an increasing
    // sequence and the window drops one older than the last.
    if matches!(session_route, Some((_, true)))
        && !matches!(event, AgentHookEvent::SessionStart { .. })
    {
        reqs.push(build_unknown_activity_update_with_session(
            &agent,
            pid,
            pane,
            surface.and_then(HookTarget::tab),
            input.session_id.as_deref(),
        ));
    }
    match event {
        AgentHookEvent::Stop { .. } => {
            reqs.extend(runtime_generic_stop_requests(
                reported_agent,
                &agent,
                agent_display_name,
                &input,
                pid,
                pane,
                surface,
            ));
        }
        AgentHookEvent::Notification { .. } => {
            let msg = normalized_activity_text(input.message.as_deref().or(input.error.as_deref()));
            let status_text = msg.as_deref().unwrap_or("Waiting for input");
            if let (true, Some(surface), Some(session_id)) = (
                reported_agent.eq_ignore_ascii_case("cline")
                    && input.event_type.as_deref() == Some("agent_error"),
                surface,
                input.session_id.as_deref(),
            ) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::SessionWaitStarted {
                        context: None,
                        outcome: Some(flowmux_core::AgentTurnOutcome::Failed),
                        reason: flowmux_core::AgentWaitReason::ApiFailure,
                        message: msg.clone(),
                        status_text: status_text.to_string(),
                        scope: Some("api_failure".into()),
                    },
                ));
            } else if reported_agent.eq_ignore_ascii_case("codex") {
                if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                    // PermissionRequest has no call identity, so even identical
                    // Bash/apply_patch inputs are not safe correlation keys when
                    // parallel or repeated calls coexist. Preserve a coarse
                    // turn marker until an authoritative root boundary.
                    reqs.push(build_runtime_lifecycle_update(
                        &agent,
                        pid,
                        pane,
                        surface,
                        session_id,
                        AgentLifecycleEvent::PermissionWaitStarted {
                            reason: flowmux_core::AgentWaitReason::Approval,
                            message: msg.clone(),
                            status_text: status_text.to_string(),
                            scope: input.turn_id.as_deref().map(|turn_id| {
                                input.agent_id.as_deref().map_or_else(
                                    || format!("root:{turn_id}"),
                                    |agent_id| format!("child:{agent_id}:{turn_id}"),
                                )
                            }),
                        },
                    ));
                } else {
                    reqs.push(build_runtime_activity_update(
                        &agent,
                        Some(NeedsInput),
                        pid,
                        pane,
                        surface,
                        msg.as_deref(),
                        Some(status_text),
                        input.session_id.as_deref(),
                    ));
                }
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(NeedsInput),
                    pid,
                    pane,
                    surface,
                    msg.as_deref(),
                    Some(status_text),
                    input.session_id.as_deref(),
                ));
            }
            reqs.push(build_notification_notify(
                agent_display_name,
                msg.as_deref(),
                pane,
                surface.and_then(HookTarget::tab),
            ));
        }
        AgentHookEvent::Running { .. } => {
            if reported_agent.eq_ignore_ascii_case("codex") {
                if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                    let lifecycle = match (input.agent_id.as_deref(), input.turn_id.as_deref()) {
                        (Some(agent_id), Some(turn_id)) => {
                            AgentLifecycleEvent::CodexChildProgressObserved {
                                agent_id: agent_id.to_string(),
                                turn_id: turn_id.to_string(),
                            }
                        }
                        (None, Some(turn_id)) => AgentLifecycleEvent::CodexRootProgressObserved {
                            turn_id: turn_id.to_string(),
                            status_text: "Working".into(),
                        },
                        _ => AgentLifecycleEvent::ProgressObserved {
                            status_text: "Working".into(),
                        },
                    };
                    reqs.push(build_runtime_lifecycle_update(
                        &agent, pid, pane, surface, session_id, lifecycle,
                    ));
                } else {
                    reqs.push(build_runtime_activity_update(
                        &agent,
                        Some(Running),
                        pid,
                        pane,
                        surface,
                        None,
                        Some("Working"),
                        input.session_id.as_deref(),
                    ));
                }
            } else if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref())
            {
                let is_turn_start = reported_agent.eq_ignore_ascii_case("gemini")
                    && input.event_type.as_deref() == Some("BeforeAgent");
                let lifecycle = if is_turn_start {
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "Working".into(),
                    }
                } else {
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Working".into(),
                    }
                };
                reqs.push(build_runtime_lifecycle_update(
                    &agent, pid, pane, surface, session_id, lifecycle,
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(Running),
                    pid,
                    pane,
                    surface,
                    None,
                    Some("Working"),
                    input.session_id.as_deref(),
                ));
            }
        }
        AgentHookEvent::TurnStart { .. } => {
            // Cline's root task boundary also establishes the session after `/new`.
            if reported_agent.eq_ignore_ascii_case("cline")
                && matches!(
                    input.event_type.as_deref(),
                    Some("agent_start" | "agent_resume" | "TaskStart" | "TaskResume")
                )
            {
                reqs.push(runtime_generic_session_start_request(
                    reported_agent,
                    &agent,
                    &input,
                    pid,
                    pane,
                    surface,
                ));
            }
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                let lifecycle = if reported_agent.eq_ignore_ascii_case("codex") {
                    match (input.agent_id.as_deref(), input.turn_id.as_deref()) {
                        // Codex emits UserPromptSubmit for child turns too. Treat
                        // that as an observed child-turn start so a reused child
                        // becomes active again, without replacing the root turn.
                        (Some(agent_id), Some(turn_id)) => {
                            AgentLifecycleEvent::CodexSubagentStarted {
                                agent_id: agent_id.to_string(),
                                turn_id: turn_id.to_string(),
                            }
                        }
                        (Some(_), None) => AgentLifecycleEvent::ProgressObserved {
                            status_text: "Working".into(),
                        },
                        (None, _) => AgentLifecycleEvent::TurnStarted {
                            turn_id: input.turn_id.clone(),
                            status_text: "Starting turn".into(),
                        },
                    }
                } else {
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: input.turn_id.clone(),
                        status_text: "Starting turn".into(),
                    }
                };
                reqs.push(build_runtime_lifecycle_update(
                    &agent, pid, pane, surface, session_id, lifecycle,
                ));
            } else {
                reqs.push(build_runtime_activity_update(
                    &agent,
                    Some(Running),
                    pid,
                    pane,
                    surface,
                    None,
                    Some("Starting turn"),
                    input.session_id.as_deref(),
                ));
            }
        }
        AgentHookEvent::SubagentStart { .. } => {
            if let (Some(surface), Some(session_id), Some(agent_id), Some(turn_id)) = (
                surface,
                input.session_id.as_deref(),
                input.agent_id.as_deref(),
                input.turn_id.as_deref(),
            ) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::CodexSubagentStarted {
                        agent_id: agent_id.to_string(),
                        turn_id: turn_id.to_string(),
                    },
                ));
            }
        }
        AgentHookEvent::SubagentStop { .. } => {
            if let (Some(surface), Some(session_id), Some(agent_id), Some(turn_id)) = (
                surface,
                input.session_id.as_deref(),
                input.agent_id.as_deref(),
                input.turn_id.as_deref(),
            ) {
                reqs.push(build_runtime_lifecycle_update(
                    &agent,
                    pid,
                    pane,
                    surface,
                    session_id,
                    AgentLifecycleEvent::CodexSubagentStopped {
                        agent_id: agent_id.to_string(),
                        turn_id: turn_id.to_string(),
                    },
                ));
            }
        }
        AgentHookEvent::Interrupt { .. } => {
            if let (Some(surface), Some(session_id)) = (surface, input.session_id.as_deref()) {
                let lifecycle = if reported_agent.eq_ignore_ascii_case("codex") {
                    input.turn_id.as_ref().map(|turn_id| {
                        AgentLifecycleEvent::CodexTurnInterrupted {
                            turn_id: turn_id.clone(),
                            status_text: "Turn interrupted".into(),
                        }
                    })
                } else {
                    Some(AgentLifecycleEvent::TurnFinished {
                        outcome: flowmux_core::AgentTurnOutcome::Canceled,
                        message: normalized_activity_text(input.message.as_deref()),
                        status_text: "Turn interrupted".into(),
                    })
                };
                if let Some(lifecycle) = lifecycle {
                    reqs.push(build_runtime_lifecycle_update(
                        &agent, pid, pane, surface, session_id, lifecycle,
                    ));
                }
            }
        }
        // Generic starts retain unknown activity. OpenCode's selected TUI route
        // can also provide an authoritative initial status without a completion.
        AgentHookEvent::SessionStart { .. } => {
            reqs.push(runtime_generic_session_start_request(
                reported_agent,
                &agent,
                &input,
                pid,
                pane,
                surface,
            ));
        }
        AgentHookEvent::SessionEnd { .. } => {
            reqs.push(build_runtime_activity_update(
                &agent,
                None,
                pid,
                pane,
                surface,
                None,
                Some("Session ended"),
                input.session_id.as_deref(),
            ));
        }
    };
    if managed.is_some() {
        runtime::send_managed(socket, reqs).await;
        return Ok(());
    }
    let client = match session_route {
        Some((client, _)) => Some(client),
        None => hooks::connect_daemon(socket).await,
    };
    if let Some(client) = client {
        hooks::send_hook_requests(&client, reqs).await;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn build_generic_session_start_request(
    reported_agent: &str,
    agent: &str,
    input: &hooks::ClaudeHookInput,
    pid: Option<u32>,
    pane: Option<PaneId>,
    surface: Option<SurfaceId>,
) -> Request {
    runtime_generic_session_start_request(
        reported_agent,
        agent,
        input,
        pid,
        pane,
        surface.map(HookTarget::Tab),
    )
}

fn runtime_generic_session_start_request(
    reported_agent: &str,
    agent: &str,
    input: &hooks::ClaudeHookInput,
    pid: Option<u32>,
    pane: Option<flowmux_core::PaneId>,
    surface: Option<HookTarget>,
) -> Request {
    use flowmux_core::AgentActivity;
    let activity = match input.session_status.as_deref() {
        Some("idle") => Some(AgentActivity::Idle),
        Some("busy" | "retry") => Some(AgentActivity::Running),
        Some("needs_input") => Some(AgentActivity::NeedsInput),
        _ => None,
    }
    .filter(|_| {
        reported_agent.eq_ignore_ascii_case("opencode")
            && input.source.as_deref() == Some("tui-route")
    });
    if let Some(target @ HookTarget::Managed { .. }) = surface {
        return runtime::session_start(
            target,
            input.session_id.as_deref(),
            activity.map_or(
                flowmux_core::AgentStatus::Unknown,
                flowmux_core::AgentActivity::status,
            ),
        );
    }
    let surface = surface.and_then(HookTarget::tab);
    if let Some(activity) = activity {
        hooks::build_activity_update_with_metadata(
            agent,
            Some(activity),
            pid,
            pane,
            surface,
            None,
            None,
            input.session_id.as_deref(),
        )
    } else {
        hooks::build_unknown_activity_update_with_session(
            agent,
            pid,
            pane,
            surface,
            input.session_id.as_deref(),
        )
    }
}

#[cfg(test)]
mod cline_resume_identity_tests {
    use super::normalize_cline_resume_identity;
    use crate::hooks::parse_agent_hook_payload;

    #[test]
    fn cline_root_payload_resumes_the_root_session_id() {
        // Real Cline root payload: `taskId` is the client conversation id
        // (`conv_…`) and the resumable identity arrives via sessionContext.
        let mut input = parse_agent_hook_payload(
            r#"{"taskId":"conv_123_abc","sessionContext":{"rootSessionId":"1794912309524_y9mqw"}}"#,
        )
        .unwrap();
        normalize_cline_resume_identity(&mut input);
        assert_eq!(input.session_id.as_deref(), Some("1794912309524_y9mqw"));
    }

    #[test]
    fn cline_payload_without_session_context_keeps_the_task_id() {
        let mut input = parse_agent_hook_payload(r#"{"taskId":"conv_123_abc"}"#).unwrap();
        normalize_cline_resume_identity(&mut input);
        assert_eq!(input.session_id.as_deref(), Some("conv_123_abc"));
        let mut empty = parse_agent_hook_payload(
            r#"{"taskId":"task-1","sessionContext":{"rootSessionId":"  "}}"#,
        )
        .unwrap();
        normalize_cline_resume_identity(&mut empty);
        assert_eq!(empty.session_id.as_deref(), Some("task-1"));
    }

    #[test]
    fn cline_matching_identity_is_left_untouched() {
        let mut input = parse_agent_hook_payload(
            r#"{"taskId":"1794912309524_y9mqw","sessionContext":{"rootSessionId":"1794912309524_y9mqw"}}"#,
        )
        .unwrap();
        normalize_cline_resume_identity(&mut input);
        assert_eq!(input.session_id.as_deref(), Some("1794912309524_y9mqw"));
    }
}
