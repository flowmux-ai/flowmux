// SPDX-License-Identifier: GPL-3.0-or-later
//! Only validated local processes and provider hooks bind sessions. The
//! runtime ledger stays in the PTY host across an Electron reconnect.
use super::*;
use activity::Provider;
use flowmux_core::{
    AgentTurnOutcome, AgentWaitContext, AgentWaitReason, AgentWaitScope, AgentWaitSummary,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Hook {
    agent: String,
    session: String,
    event: String,
    detail: Option<String>,
    seq: String,
    turn: String,
    child: String,
    item: String,
    scope: String,
    reason: AgentWaitReason,
    context: Option<AgentWaitContext>,
    outcome: Option<AgentTurnOutcome>,
    resume: bool,
    caller: Option<u32>,
    cwd: Option<PathBuf>,
    store: Option<String>,
}

impl Hook {
    fn wait(&self, scope: AgentWaitScope) -> AgentWaitSummary {
        let reason = match (self.reason, scope, self.scope.as_str()) {
            (AgentWaitReason::Unknown, AgentWaitScope::Permission, _) => AgentWaitReason::Approval,
            (AgentWaitReason::Unknown, AgentWaitScope::Tool, _) => AgentWaitReason::Question,
            (AgentWaitReason::Unknown, AgentWaitScope::Session, "quota") => AgentWaitReason::Quota,
            (AgentWaitReason::Unknown, AgentWaitScope::Session, "api_failure") => {
                AgentWaitReason::ApiFailure
            }
            _ => self.reason,
        };
        AgentWaitSummary {
            scope,
            reason,
            actor: self.context.map_or_else(|| reason.actor(), |c| c.actor),
            retry: self.context.unwrap_or_default().retry,
            context_evidence: None,
            count: 1,
            since: std::time::SystemTime::now().into(),
        }
    }
}

type Waits = BTreeMap<String, AgentWaitSummary>;

#[derive(Default)]
struct Turn {
    id: String,
    start: u64,
    progress: u64,
    progress_text: Option<String>,
    result_text: Option<String>,
    stop: Option<(u64, Instant)>,
    ready: bool,
    done: bool,
    outcome: Option<AgentTurnOutcome>,
    children: BTreeMap<String, (String, u64, bool)>,
    waits: Waits,
    resolved: HashSet<String>,
    permissions: Waits,
    session_waits: Waits,
    batch: u64,
    overflow: bool,
}

impl Turn {
    fn pending_waits(&self) -> Vec<AgentWaitSummary> {
        let mut totals = Vec::<AgentWaitSummary>::new();
        for wait in self
            .waits
            .values()
            .chain(self.permissions.values())
            .chain(self.session_waits.values())
        {
            if let Some(previous) = totals.iter_mut().find(|w| {
                w.scope == wait.scope
                    && w.reason == wait.reason
                    && w.actor == wait.actor
                    && w.retry == wait.retry
            }) {
                previous.count += 1;
                previous.since = previous.since.min(wait.since);
            } else {
                totals.push(*wait);
            }
        }
        totals
    }
    fn child_evidence(&self) -> Value {
        let mut pending: BTreeMap<_, _> = self
            .permissions
            .iter()
            .filter(|(k, _)| k.starts_with("child:"))
            .map(|(k, v)| (k.as_str(), json!({"scope_id": k, "wait": v})))
            .collect();
        if self.children.is_empty() && pending.is_empty() {
            return Value::Null;
        }
        let mut active = Vec::new();
        for (id, (turn, _, alive)) in &self.children {
            if *alive {
                let waits: Vec<_> = pending
                    .remove(format!("child:{id}:{turn}").as_str())
                    .into_iter()
                    .collect();
                active.push(json!({"id":id, "turn_id":turn, "pending_waits":waits}));
            }
        }
        json!({"active":active, "parent_completion_pending": self.stop.is_some(),
            "unattributed_waits":pending.into_values().collect::<Vec<_>>()})
    }
    fn waiting(&self) -> bool {
        self.overflow
            || !self.waits.is_empty()
            || !self.permissions.is_empty()
            || !self.session_waits.is_empty()
    }
    fn working(&self) -> bool {
        self.children.values().any(|(_, _, active)| *active)
    }
    fn settle(&mut self, now: Instant) {
        if let Some((seq, time)) = self.stop {
            if !self.working() && now >= time && seq >= self.progress {
                self.done = true;
                self.stop = None;
                self.waits.clear();
                self.session_waits.clear();
                self.permissions.clear();
                self.overflow = false;
            }
        }
    }
    // Native event order matters even when the tab is hidden. Never treat an
    // unrelated tool finishing as resolution of another request.
    fn reduce(&mut self, h: &Hook, seq: u64) -> bool {
        if seq < self.start {
            return false;
        }
        let root = h.child.is_empty() && h.scope.is_empty();
        if root
            && !h.turn.is_empty()
            && !self.id.is_empty()
            && self.id != h.turn
            && h.event != "turn_started"
        {
            return false;
        }
        if h.event == "turn_started" {
            if seq <= self.progress || (!h.turn.is_empty() && self.id == h.turn) {
                return false;
            }
            *self = Self {
                id: h.turn.clone(),
                start: seq,
                progress: seq,
                progress_text: h.detail.clone(),
                ..Default::default()
            };
            return true;
        }
        if self.done
            && !matches!(
                h.event.as_str(),
                "codex_root_progress_observed" | "progress_observed"
            )
        {
            return false;
        }
        if self.stop.is_some_and(|(s, _)| {
            seq <= s && root && !matches!(h.event.as_str(), "wait_resolved" | "tool_batch_finished")
        }) {
            return false;
        }
        match h.event.as_str() {
            "codex_subagent_started"
            | "codex_child_progress_observed"
            | "codex_subagent_stopped" => {
                if h.child.is_empty() || h.turn.is_empty() {
                    return false;
                }
                let active = h.event != "codex_subagent_stopped";
                if let Some((turn, last, alive)) = self.children.get(&h.child) {
                    if *last >= seq
                        || (!active && *turn != h.turn)
                        || (active && !alive && *turn == h.turn)
                    {
                        return false;
                    }
                    if active && *turn != h.turn {
                        self.permissions
                            .remove(&format!("child:{}:{turn}", h.child));
                    }
                } else if self.children.len() >= 128 {
                    self.overflow = true;
                    return true;
                }
                self.children
                    .insert(h.child.clone(), (h.turn.clone(), seq, active));
                if !active {
                    // The native CLI scopes a child's permission wait this way.
                    self.permissions
                        .remove(&format!("child:{}:{}", h.child, h.turn));
                }
                return true;
            }
            "codex_turn_interrupted" | "idle" | "turn_finished" | "turn_stopped" => {
                if seq < self.progress {
                    return false;
                }
                *self = Self {
                    done: true,
                    result_text: h.detail.clone(),
                    outcome: if h.event == "codex_turn_interrupted" {
                        Some(AgentTurnOutcome::Canceled)
                    } else {
                        h.outcome
                    },
                    id: self.id.clone(),
                    start: seq,
                    progress: seq,
                    ..Default::default()
                };
                return true;
            }
            "codex_turn_stopped" | "turn_stop_requested" => {
                if seq < self.progress {
                    return false;
                }
                self.stop = Some((seq, Instant::now() + Duration::from_millis(600)));
                self.result_text = h.detail.clone();
                return true;
            }
            "permission_wait_started" => {
                if let Some(child) = h
                    .scope
                    .strip_prefix("child:")
                    .and_then(|s| s.split_once(':'))
                {
                    if self
                        .children
                        .get(child.0)
                        .is_some_and(|(turn, last, active)| {
                            (turn == child.1 && !active) || (turn != child.1 && seq <= *last)
                        })
                    {
                        return false;
                    }
                }
                if seq <= self.batch {
                    return false;
                }
                if self.permissions.len() >= 128 {
                    self.overflow = true;
                } else {
                    self.permissions
                        .entry(h.scope.clone())
                        .or_insert_with(|| h.wait(AgentWaitScope::Permission));
                }
            }
            "tool_batch_finished" => {
                self.batch = self.batch.max(seq);
                if h.agent == "claude" && seq >= self.progress {
                    self.permissions.remove("");
                }
            }
            "wait_started" | "wait_resolved" => {
                if h.item.is_empty() || self.resolved.contains(&h.item) {
                    return false;
                }
                if self.waits.len() + self.resolved.len() >= 1024 {
                    self.overflow = true;
                    return true;
                }
                if h.event == "wait_resolved" {
                    self.waits.remove(&h.item);
                    self.resolved.insert(h.item.clone());
                } else {
                    self.waits
                        .entry(h.item.clone())
                        .or_insert_with(|| h.wait(AgentWaitScope::Tool));
                }
            }
            "session_wait_started" => {
                if self.session_waits.len() >= 128 {
                    self.overflow = true
                } else {
                    self.session_waits
                        .entry(h.scope.clone())
                        .or_insert_with(|| h.wait(AgentWaitScope::Session));
                }
            }
            "session_wait_resolved" => {
                if self.session_waits.remove(&h.scope).is_none() {
                    return false;
                }
                if !h.resume && !self.waiting() && !self.working() {
                    self.done = true
                }
            }
            "codex_root_progress_observed" | "progress_observed" => {
                if seq <= self.progress {
                    return false;
                }
                self.done = false;
            }
            _ => return false,
        }
        if root && seq > self.progress {
            self.progress = seq;
            self.stop = None;
            self.result_text = None;
            self.progress_text = h.detail.clone();
        }
        true
    }
}

pub struct Binding {
    provider: Provider,
    store: Option<String>,
    session: String,
    parent: Option<String>,
    epoch: u64,
    latest: u64,
    cwd: PathBuf,
    turn: Turn,
}

impl Binding {
    pub(super) fn child_evidence(&self) -> Value {
        self.turn.child_evidence()
    }
    fn status(&self) -> &'static str {
        if self.turn.waiting() {
            "blocked"
        } else if self.turn.ready
            && self.turn.progress == 0
            && self.turn.stop.is_none()
            && !self.turn.working()
        {
            "idle"
        } else if self.turn.done {
            "done"
        } else if self.turn.progress > 0 || self.turn.working() || self.turn.stop.is_some() {
            "working"
        } else {
            "unknown"
        }
    }
    pub fn live(&self) -> bool {
        !self.session.is_empty()
    }
    /// The original CLI's tree entry for a hook-verified agent.
    pub fn tree_agent(&self) -> Value {
        let status = self.status();
        let activity = match status {
            "working" => "running",
            "blocked" => "needs_input",
            _ => "idle",
        };
        let waits = self.turn.pending_waits();
        let outcome = self.turn.outcome;
        json!({"name":self.provider.name,"status":status,"activity":activity,"source":"hook",
            "seq":self.latest,"status_text":waits.iter().find_map(AgentWaitSummary::status_text),"pending_waits":waits,
            "turn_outcome":outcome,"session_id":self.live().then_some(&self.session)})
    }
    pub fn event(&self, id: SurfaceId) -> Value {
        let status = self.status();
        let detail = match status {
            "blocked" => self
                .turn
                .pending_waits()
                .iter()
                .find_map(AgentWaitSummary::status_text),
            "done" => self.turn.result_text.as_deref().or(self
                .turn
                .outcome
                .filter(|outcome| *outcome != AgentTurnOutcome::Completed)
                .map(AgentTurnOutcome::status_text)),
            "working" if self.turn.working() => Some("Running subagents"),
            "working" => self.turn.progress_text.as_deref(),
            _ => None,
        };
        json!({"presence":id,"name":self.provider.name,"status":status,"process":true,"detail":detail,"outcome":self.turn.outcome,
            "sessionId":self.live().then_some(&self.session),"parentId":self.parent,"forkable":self.live()&&matches!(self.status(),"idle"|"done")&&fork_args(&self.provider.name,&self.session).is_ok()})
    }
}

fn fork_args(name: &str, key: &str) -> Result<Vec<String>> {
    let mut args = resume_args(name, key)?;
    match name {
        "codex" => args[0] = "fork".into(),
        "claude" => args.push("--fork-session".into()),
        "opencode" => args.push("--fork".into()),
        _ => return Err(anyhow!("Fork is unsupported for this provider")),
    }
    Ok(args)
}

pub(super) fn restore_fork(name: &str, parent: &str, child: &str) -> Result<(String, Vec<String>)> {
    ensure!(name == "claude", "Session history is unavailable");
    resume_args(name, child)?;
    let mut args = fork_args(name, parent)?;
    args.extend(["--session-id".into(), child.into()]);
    Ok((name.into(), args))
}

fn resume_args(name: &str, key: &str) -> Result<Vec<String>> {
    let agent = flowmux_session_history::SessionAgent::from_name(name)
        .ok_or_else(|| anyhow!("Unsupported provider"))?;
    let command = agent.resume_command(key)?;
    // Only the recorded ID may reach argv, never a normalized or nil form.
    ensure!(
        command.split(' ').nth(2) == Some(key) && key != uuid::Uuid::nil().to_string(),
        "Invalid session ID"
    );
    Ok(command.split(' ').skip(1).map(str::to_owned).collect())
}

#[path = "restore_agents.rs"]
pub(super) mod restore_agents;
#[path = "team.rs"]
pub(super) mod team;

impl Host {
    pub fn native_packet(&mut self, peer: u32, q: &Value) -> Result<Value> {
        let agent = q["agent"]
            .as_str()
            .ok_or_else(|| anyhow!("Missing provider"))?;
        let verb = q["verb"].as_str().unwrap_or_default();
        if matches!(verb, "agent_surface_current" | "agent_surface_resolve") {
            let mut sources = activity::snapshot(&self.state.pids, Some(peer));
            sources.retain(|_, p| p.name == agent && p.birth.is_some());
            let id = *sources.keys().next().ok_or_else(|| {
                anyhow!(super::gateway::Rpc::NotFound("No direct provider ancestor"))
            })?;
            let (_, pane) = self.state.locate(id)?;
            let session = self
                .bindings
                .get(&id)
                .filter(|b| b.live() && b.provider == sources[&id])
                .map(|b| &b.session);
            if verb == "agent_surface_resolve" {
                ensure!(
                    session.is_some_and(|key| q["session_id"] == *key),
                    super::gateway::Rpc::NotFound("No matching session")
                )
            }
            return Ok(json!({"agent_surface":{"surface":id,"pane":pane,"session_id":session}}));
        }
        let id: SurfaceId = serde_json::from_value(q["surface"].clone())?;
        let l = &q["lifecycle"];
        let event = match verb {
            "agent_activity_update" if q["source"] == "flowmux:hook" => {
                match q["status"].as_str() {
                    Some("unknown") => "session_start",
                    Some("idle") if q["custom_status"] == "Ready" => "session_start",
                    Some("idle") => "idle",
                    Some("working") => "progress_observed",
                    Some("done") => "turn_stopped",
                    Some("blocked") => "session_wait_started",
                    None if q["activity"].is_null() => "session_end",
                    _ => return Err(anyhow!("Unknown activity")),
                }
            }
            "agent_lifecycle_update" => l["event"].as_str().unwrap_or_default(),
            _ => return Err(anyhow!("Unsupported agent update")),
        };
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let h = Hook {
            agent: agent.to_string(),
            detail: display_text(
                l["status_text"]
                    .as_str()
                    .or_else(|| q["custom_status"].as_str()),
            ),
            session: text(&q["session_id"]),
            event: event.to_string(),
            seq: q["seq"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| text(&q["seq"])),
            caller: Some(peer),
            store: q["store"].as_str().map(str::to_string),
            turn: text(&l["turn_id"]),
            child: text(&l["agent_id"]),
            item: text(&l["item_id"]),
            scope: text(&l["scope"]),
            reason: serde_json::from_value(l["reason"].clone()).unwrap_or_default(),
            context: serde_json::from_value(l["context"].clone()).unwrap_or_default(),
            outcome: serde_json::from_value(l["outcome"].clone()).unwrap_or_default(),
            cwd: q["cwd"].as_str().map(PathBuf::from),
            resume: l["resume"] == true,
        };
        // The receipt tells the CLI not to send the same notification again.
        let notification = Some(&q["notification"]).filter(|n| n.is_object());
        let applied = self.observe(id, h, notification)?;
        Ok(match notification {
            Some(_) => json!({"agent_lifecycle_receipt":{"applied":applied}}),
            None => json!({"ok":null}),
        })
    }

    fn observe(&mut self, id: SurfaceId, h: Hook, notification: Option<&Value>) -> Result<bool> {
        resume_args(&h.agent, &h.session)?;
        ensure!(
            [&h.turn, &h.child, &h.item, &h.scope]
                .iter()
                .all(|s| s.len() <= 256),
            "Invalid lifecycle identifier"
        );
        let seq = h.seq.parse::<u64>()?;
        ensure!(seq != 0, "Missing event sequence");
        let (i, p) = self.state.locate(id)?;
        let entry = self.state.spaces[i]
            .root
            .find_surface_ref(p, id)
            .ok_or_else(|| anyhow!("Unknown terminal"))?;
        let flowmux_core::SurfaceKind::Terminal { cwd, .. } = &entry.kind else {
            return Err(anyhow!("Expected terminal"));
        };
        let directory = cwd.clone().unwrap_or(std::env::current_dir()?);
        let proc = activity::snapshot(&self.state.pids, h.caller)
            .remove(&id)
            .ok_or_else(|| anyhow!("No unique live provider in terminal"))?;
        ensure!(
            proc.name == h.agent && proc.birth.is_some(),
            "Provider mismatch"
        );
        if let Some(store) = &h.store {
            ensure!(
                store == &super::store_key::for_agent(&h.agent),
                "Session store differs from the desktop profile"
            );
        }
        let same = self
            .bindings
            .get(&id)
            .is_some_and(|old| old.provider == proc);
        let start = h.event == "session_start";
        if same {
            let old = &self.bindings[&id];
            if seq <= old.epoch || ((start || h.event == "session_end") && seq <= old.latest) {
                return Ok(false);
            }
            if !start && old.session != h.session {
                return Ok(false);
            }
            if start && old.session == h.session {
                return Ok(false);
            }
        }
        if !same || start {
            if !start
                && !matches!(
                    h.event.as_str(),
                    "turn_started" | "progress_observed" | "codex_root_progress_observed"
                )
            {
                // The first hook seen can be a request for the user.
                if notification.is_some() {
                    self.detected.insert(id, proc);
                    self.report_presence(id, notification)?;
                }
                return Ok(notification.is_some());
            }
            let cwd = h.cwd.clone().unwrap_or(directory);
            desktop::check_dir(&cwd)?;
            let store = h.store.clone();
            #[cfg(unix)]
            let store = store.or_else(|| super::store_key::for_process(&h.agent, proc.pid));
            let parent = self.forks.remove(&id).and_then(|fork| {
                fork.observe(
                    &h.agent,
                    &h.session,
                    store.as_deref(),
                    &cwd,
                    &mut self.fork_writer,
                )
            });
            self.bindings.insert(
                id,
                Binding {
                    provider: proc.clone(),
                    store,
                    session: h.session.clone(),
                    parent,
                    epoch: seq,
                    latest: seq,
                    cwd,
                    turn: Turn {
                        ready: start && h.agent == "claude",
                        ..Default::default()
                    },
                },
            );
        }
        let b = self.bindings.get_mut(&id).unwrap();
        b.latest = b.latest.max(seq);
        if h.event == "session_end" {
            b.session.clear();
            b.parent = None;
            b.epoch = seq;
            b.turn = Turn::default();
        } else if !start && !b.turn.reduce(&h, seq) {
            return Ok(false);
        }
        if start || h.event == "turn_started" {
            self.team.started(id);
        }
        self.detected.insert(id, proc);
        self.screens.remove(&id);
        self.report_presence(id, notification)?;
        Ok(true)
    }

    // A grid or title may explain activity. Neither can bind a session,
    // authorize a Team submission or unlock fork/resume.
    pub fn needs_screen(&self, id: SurfaceId) -> bool {
        self.bindings
            .get(&id)
            .is_none_or(|b| b.status() == "unknown")
    }

    pub fn apply_activity(&self, id: SurfaceId, agent: &mut Value) {
        use flowmux_core::AgentStatus;
        if !self.needs_screen(id) {
            agent["status_source"] = json!("hook");
            // Shown only: the turn stays open for Team and fork until a hook.
            if let Some((status @ AgentStatus::Idle, reason)) = self.screens.get(&id) {
                agent["status"] = json!(status);
                agent["activity"] = json!(status.to_activity());
                agent["detail"] = json!(reason);
                if reason.as_deref() == Some(AgentTurnOutcome::Failed.status_text()) {
                    agent["outcome"] = json!(AgentTurnOutcome::Failed);
                }
            }
            return;
        }
        let (status, source) = if let Some((status, _)) = self.screens.get(&id) {
            (*status, "screen")
        } else if let Some(status) = self
            .titles
            .get(&id)
            .and_then(|title| flowmux_core::detect_agent_status_from_signals(None, Some(title)))
        {
            (status, "title")
        } else {
            (AgentStatus::Unknown, "process")
        };
        agent["status"] = json!(status);
        agent["activity"] = json!(status.to_activity());
        agent["status_source"] = json!(source);
    }

    pub fn emit_presence(&self, id: SurfaceId) -> Result<()> {
        self.report_presence(id, None)
    }

    fn report_presence(&self, id: SurfaceId, notification: Option<&Value>) -> Result<()> {
        let Some(proc) = self.detected.get(&id) else {
            return self
                .out
                .json(&json!({"presence":id,"name":null,"process":true}));
        };
        let mut event = self
            .bindings
            .get(&id)
            .map(|b| b.event(id))
            .unwrap_or_else(|| json!({"presence":id,"name":proc.name,"process":true}));
        self.apply_activity(id, &mut event);
        if let Some((_, progress)) = self.screens.get(&id) {
            event["progress"] = json!(progress);
        }
        event["pid"] = json!(proc.pid);
        if let Some(notification) = notification {
            event["notification"] = notification.clone();
        }
        self.out.json(&event)
    }

    pub fn agent_screen(&mut self, id: SurfaceId, pid: u32, text: &str) -> Result<()> {
        if text.len() > 64 * 1024 {
            return Ok(());
        }
        if self.state.ssh.contains_key(&id) && self.state.pids.get(&id) == Some(&pid) {
            return self.remote_screen(id, text);
        }
        if self.detected.get(&id).is_none_or(|proc| proc.pid != pid) {
            return Ok(());
        }
        let fallback = self.needs_screen(id);
        if !fallback && self.bindings[&id].status() != "working" {
            return Ok(());
        }
        // A hook-owned turn can borrow a progress label. Of the grid transitions
        // it takes only the end of a turn that sends no hook, such as Esc.
        let ended = (!fallback).then(|| self.ended_without_hook(id, text));
        let status = screen_activity(text)
            .filter(|status| fallback || *status == flowmux_core::AgentStatus::Working)
            .or(ended.flatten().map(|_| flowmux_core::AgentStatus::Idle))
            .map(|status| {
                if let Some(outcome) = ended.flatten() {
                    return (status, Some(outcome.status_text().to_owned()));
                }
                let detail = match status {
                    flowmux_core::AgentStatus::Working => {
                        flowmux_core::detect_agent_progress_text(Some(text))
                    }
                    flowmux_core::AgentStatus::Blocked => {
                        flowmux_core::detect_agent_usage_limit_text(Some(text))
                    }
                    _ => None,
                };
                (status, display_text(detail))
            });
        if self.screens.get(&id) == status.as_ref() {
            return Ok(());
        }
        if let Some(status) = status {
            self.screens.insert(id, status);
        } else {
            self.screens.remove(&id);
        }
        self.emit_presence(id)
    }

    // A remote agent has no local process or hook, so only its screen and title
    // can name it. Nothing but the display may rely on this.
    fn remote_screen(&mut self, id: SurfaceId, text: &str) -> Result<()> {
        use flowmux_core::{detect_agent_idle_name_from_signals, detect_agent_name_from_signals};
        let screen = Some(text);
        let title = self.titles.get(&id).map(String::as_str);
        let found = screen_activity(text)
            .or_else(|| flowmux_core::detect_agent_status_from_signals(None, title))
            .and_then(|status| {
                let name = detect_agent_idle_name_from_signals(screen, title)
                    .or_else(|| detect_agent_name_from_signals(screen, title))
                    .map(str::to_owned)
                    .or_else(|| Some(self.remote.get(&id)?.0.clone()))?;
                Some((name, status))
            });
        if self.remote.get(&id) == found.as_ref() {
            return Ok(());
        }
        let (name, status) = found.clone().unzip();
        match found {
            Some(found) => self.remote.insert(id, found),
            None => self.remote.remove(&id),
        };
        let detail = display_text(flowmux_core::detect_agent_progress_text(screen));
        self.out
            .json(&json!({"presence":id,"name":name,"status":status,"detail":detail}))
    }

    fn ended_without_hook(&self, id: SurfaceId, text: &str) -> Option<AgentTurnOutcome> {
        let b = &self.bindings[&id];
        let screen = Some(text);
        if b.turn.working()
            || flowmux_core::detect_agent_status_from_signals(screen, None)
                != Some(flowmux_core::AgentStatus::Idle)
        {
            return None;
        }
        let title = self.titles.get(&id).map(String::as_str);
        match b.provider.name.as_str() {
            "claude" if flowmux_core::detect_agent_interruption(screen) => {
                Some(AgentTurnOutcome::Canceled)
            }
            // The previous prompt stays on screen until the new turn is drawn.
            "claude"
                if b.turn.progress > b.turn.start
                    && flowmux_core::detect_claude_idle_prompt(screen, title) =>
            {
                Some(AgentTurnOutcome::Unknown)
            }
            name => flowmux_core::detect_provider_turn_outcome(name, text),
        }
    }

    pub fn refresh_agents(&mut self) -> Result<()> {
        let previous = std::mem::replace(&mut self.detected, activity::scan(&self.state.pids));
        for id in self.state.pids.keys().copied() {
            if previous.get(&id) != self.detected.get(&id) {
                self.bindings.remove(&id);
                self.screens.remove(&id);
                if previous.contains_key(&id) {
                    self.titles.remove(&id);
                }
                self.emit_presence(id)?;
            } else if let Some(b) = self.bindings.get_mut(&id) {
                let before = b.status();
                b.turn.settle(Instant::now());
                if b.status() != before {
                    self.emit_presence(id)?;
                }
            }
        }
        Ok(())
    }

    pub fn branch(&mut self, id: SurfaceId, pane: PaneId, key: String) -> Result<()> {
        let (i, p) = self.state.locate(id)?;
        ensure!(
            p == pane && self.state.spaces[i].root.active_surface_id(p) == Some(id),
            "Source tab changed"
        );
        let b = self
            .bindings
            .get(&id)
            .ok_or_else(|| anyhow!("No live provider session"))?;
        ensure!(
            b.session == key && matches!(b.status(), "idle" | "done"),
            "Wait for this session's current turn to finish before forking"
        );
        ensure!(
            activity::scan(&self.state.pids).get(&id) == Some(&b.provider),
            "Source process changed"
        );
        let name = b.provider.name.clone();
        let fork = lineage::Pending::new(&name, &key, b.store.clone(), b.cwd.clone());
        let args = fork_args(&name, &key)?;
        let ctx = self.open(
            OpenSpec {
                pane: Some(p),
                cwd: Some(b.cwd.clone()),
                direction: Some(flowmux_core::SplitDirection::Vertical),
                args,
                ..Default::default()
            },
            None,
            Some(name.clone()),
        )?;
        self.forks.insert(ctx.id, fork);
        Ok(())
    }
}

pub(super) fn display_text(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    let text = text.strip_prefix("Completed: ").unwrap_or(text);
    if matches!(
        text,
        "" | "Working" | "Starting turn" | "Completed" | "Ready"
    ) {
        return None;
    }
    Some(text.chars().filter(|c| !c.is_control()).take(160).collect())
}

fn screen_activity(text: &str) -> Option<flowmux_core::AgentStatus> {
    use flowmux_core::AgentStatus::*;
    match flowmux_core::detect_agent_status_from_signals(Some(text), None) {
        Some(Idle) if flowmux_core::detect_agent_completion(Some(text)).is_some() => Some(Done),
        status => status,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn screen_activity_distinguishes_a_prompt_from_a_completed_turn() {
        use flowmux_core::AgentStatus::*;
        assert_eq!(super::screen_activity("normal output"), None);
        assert_eq!(
            super::screen_activity("› Ask Codex to do anything"),
            Some(Idle)
        );
        assert_eq!(
            super::screen_activity("• Working (2s • esc to interrupt)"),
            Some(Working)
        );
        assert_eq!(
            super::screen_activity("Do you want to approve this command?"),
            Some(Blocked)
        );
        assert_eq!(
            super::screen_activity("✻ Cooked for 3m 12s\n────────\n❯\n? for shortcuts"),
            Some(Done)
        );
        assert_eq!(
            super::screen_activity(
                "─ Worked for 6m 15s ─────\n› Ask Codex to do anything\ngpt-6-astra"
            ),
            Some(Done)
        );
    }
    use super::*;
    fn event(name: &str) -> Hook {
        Hook {
            agent: "claude".into(),
            event: name.into(),
            ..Default::default()
        }
    }
    fn codex(name: &str, turn: &str, agent: &str) -> Hook {
        Hook {
            agent: "codex".into(),
            event: name.into(),
            turn: turn.into(),
            child: agent.into(),
            ..Default::default()
        }
    }
    #[test]
    fn batch_completion_does_not_clear_a_different_tool_or_quota() {
        let mut t = Turn::default();
        let tool = |name| Hook {
            item: "ask".into(),
            ..event(name)
        };
        assert!(t.reduce(&event("turn_started"), 1));
        t.reduce(&event("permission_wait_started"), 2);
        t.reduce(&tool("wait_started"), 3);
        t.reduce(&event("session_wait_started"), 4);
        t.reduce(&event("progress_observed"), 5);
        assert!(t.waiting());
        t.reduce(&event("tool_batch_finished"), 6);
        assert!(t.waiting());
        assert!(!t.reduce(&event("permission_wait_started"), 2));
        t.reduce(&tool("wait_resolved"), 7);
        assert!(t.waiting());
        assert!(!t.reduce(&tool("wait_started"), 8));
        t.reduce(
            &Hook {
                resume: true,
                ..event("session_wait_resolved")
            },
            9,
        );
        assert!(!t.waiting() && !t.done);
        t.reduce(&event("turn_stop_requested"), 10);
        t.settle(Instant::now() + Duration::from_secs(1));
        assert!(t.done);
    }
    #[test]
    fn root_stop_waits_for_observed_children_with_distinct_turn_ids() {
        let mut t = Turn::default();
        let root = |name| codex(name, "r", "");
        let child = |name| codex(name, "one", "worker");
        t.reduce(&root("turn_started"), 1);
        t.reduce(&child("codex_child_progress_observed"), 2);
        t.reduce(&root("codex_turn_stopped"), 3);
        t.settle(Instant::now() + Duration::from_secs(2));
        assert!(!t.done);
        assert!(!t.reduce(&codex("codex_subagent_stopped", "old", "worker"), 4));
        t.reduce(&child("codex_subagent_stopped"), 5);
        assert!(!t.reduce(&child("codex_subagent_started"), 2));
        t.settle(Instant::now() + Duration::from_secs(2));
        assert!(t.done);
        t.reduce(&codex("turn_started", "new", ""), 6);
        assert!(!t.reduce(&root("codex_turn_stopped"), 7));
        assert!(!t.done);
    }
    #[test]
    fn child_stop_clears_only_its_own_permission_scope() {
        let mut t = Turn::default();
        let permission = |scope: &str| Hook {
            scope: scope.into(),
            ..codex("permission_wait_started", "", "")
        };
        t.reduce(&codex("turn_started", "r", ""), 1);
        t.reduce(&codex("codex_subagent_started", "one", "a"), 2);
        t.reduce(&codex("codex_subagent_started", "two", "b"), 3);
        t.reduce(&permission("child:a:one"), 4);
        t.reduce(&permission("child:b:two"), 5);
        let (waits, children) = (t.pending_waits(), t.child_evidence());
        assert_eq!(waits[0].count, 2);
        assert_eq!(children["active"][0]["id"], "a");
        assert_eq!(children["active"][1]["id"], "b");
        t.reduce(&codex("codex_subagent_stopped", "one", "a"), 6);
        let (waits, children) = (t.pending_waits(), t.child_evidence());
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].reason, AgentWaitReason::Approval);
        assert_eq!(
            children["active"][0]["pending_waits"][0]["scope_id"],
            "child:b:two"
        );
        assert_eq!(children["active"].as_array().unwrap().len(), 1);
        t.reduce(&codex("codex_subagent_stopped", "two", "b"), 7);
        assert!(!t.waiting());
        assert!(!t.reduce(&permission("child:a:one"), 4));
        assert!(!t.waiting());
    }
    #[test]
    fn progress_cancels_pending_stop_and_parallel_events_leave_permissions_intact() {
        let mut t = Turn::default();
        let root = |name| codex(name, "r", "");
        t.reduce(&root("turn_started"), 1);
        t.reduce(&root("permission_wait_started"), 2);
        t.reduce(&root("codex_turn_stopped"), 3);
        t.reduce(&root("codex_root_progress_observed"), 4);
        t.settle(Instant::now() + Duration::from_secs(2));
        assert!(t.waiting() && !t.done);
        assert!(!t.reduce(&root("codex_turn_stopped"), 3));
        t.reduce(&root("codex_turn_interrupted"), 5);
        assert!(!t.waiting() && t.done);
    }
    #[test]
    fn a_turn_without_a_final_hook_ends_on_screen_only() {
        let (mut host, _events) = crate::tests::test_host();
        let id = SurfaceId::new();
        let show = |host: &mut Host, name: &str, start, screen: &str| {
            let provider = Provider {
                name: name.into(),
                pid: 7,
                birth: None,
            };
            host.detected.insert(id, provider.clone());
            host.screens.clear();
            let mut turn = Turn::default();
            turn.reduce(&event("turn_started"), start);
            turn.reduce(&event("progress_observed"), 2);
            host.bindings.insert(
                id,
                Binding {
                    provider,
                    store: None,
                    session: "s".into(),
                    parent: None,
                    epoch: 1,
                    latest: 2,
                    cwd: PathBuf::new(),
                    turn,
                },
            );
            host.agent_screen(id, 7, screen).unwrap();
            let mut shown = host.bindings[&id].event(id);
            host.apply_activity(id, &mut shown);
            // Neither Team nor fork may act on the screen.
            assert_eq!(host.bindings[&id].status(), "working");
            assert_eq!(shown["forkable"], false);
            shown
        };
        let interrupted = "⏺ Bash(sleep 60)\n  ⎿ Interrupted · What should Claude do instead?\n\
            ────────\n❯\u{a0}\n────────\n  ? for shortcuts";
        let shown = show(&mut host, "claude", 1, interrupted);
        assert_eq!(shown["status"], "idle");
        assert_eq!(shown["detail"], "Turn interrupted");
        let next = interrupted.replace("❯\u{a0}", "❯ go on");
        assert_eq!(show(&mut host, "claude", 1, &next)["status"], "working");
        // A finished prompt counts once the turn has shown some progress.
        let idle = "────────\n❯\u{a0}\n────────\n  ? for shortcuts";
        assert_eq!(show(&mut host, "claude", 1, idle)["status"], "working");
        host.titles.insert(id, "✳ Fix the tests".into());
        assert_eq!(show(&mut host, "claude", 1, idle)["status"], "idle");
        assert_eq!(show(&mut host, "claude", 2, idle)["status"], "working");
        host.titles.clear();
        let failed = "> hi\n✕ [API Error: request failed]\n\n > Type your message or @path/to/file";
        let shown = show(&mut host, "gemini", 1, failed);
        assert_eq!(
            (&shown["status"], &shown["outcome"]),
            (&json!("idle"), &json!("failed"))
        );
    }
    #[test]
    fn a_remote_agent_is_shown_only_while_its_screen_names_it() {
        use flowmux_core::AgentStatus::*;
        let (mut host, _events) = crate::tests::test_host();
        let id = SurfaceId::new();
        let show = |host: &mut Host, screen: &str| {
            host.agent_screen(id, 7, screen).unwrap();
            assert!(!host.detected.contains_key(&id) && !host.bindings.contains_key(&id));
            host.remote.get(&id).cloned()
        };
        let prompt = "› Ask Codex to do anything";
        assert_eq!(show(&mut host, prompt), None);
        let connection = crate::ssh::Connection::Alias("dev".into());
        host.state.ssh.insert(id, connection);
        host.state.pids.insert(id, 7);
        assert_eq!(show(&mut host, prompt), Some(("codex".into(), Idle)));
        // The progress row alone does not repeat the agent's name.
        let working = "• Working (2s • esc to interrupt)";
        assert_eq!(show(&mut host, working), Some(("codex".into(), Working)));
        assert_eq!(show(&mut host, "user@dev:~$ ls"), None);
    }
    #[test]
    fn cancelled_and_failed_turns_are_not_reported_as_completed() {
        let finish = |name: &str, outcome| {
            let mut turn = Turn::default();
            turn.reduce(&event("turn_started"), 1);
            turn.reduce(
                &Hook {
                    outcome,
                    ..event(name)
                },
                2,
            );
            assert!(turn.done);
            turn.outcome
        };
        use AgentTurnOutcome::*;
        assert_eq!(finish("codex_turn_interrupted", None), Some(Canceled));
        assert_eq!(finish("turn_finished", Some(Failed)), Some(Failed));
        assert_eq!(finish("turn_stopped", None), None);
    }
    #[test]
    fn only_canonical_session_arguments_reach_the_spawn_path() {
        let id = "31fb54ca-ac7c-43eb-a449-1cf605d73528";
        assert_eq!(
            fork_args("claude", id).unwrap(),
            ["--resume", id, "--fork-session"]
        );
        assert_eq!(fork_args("codex", id).unwrap(), ["fork", id]);
        assert_eq!(
            fork_args("opencode", "ses_abcd").unwrap(),
            ["--session", "ses_abcd", "--fork"]
        );
        for bad in ["--last", "", "ses_a;echo", "ses_b c", "ses_a'", "\n"] {
            for name in ["claude", "codex", "opencode"] {
                assert!(fork_args(name, bad).is_err());
            }
        }
        assert!(fork_args("gemini", id).is_err());
    }
    #[test]
    fn native_resumable_providers_pass_observation_with_validated_ids() {
        let id = "31fb54ca-ac7c-43eb-a449-1cf605d73528";
        assert_eq!(resume_args("gemini", id).unwrap(), ["--resume", id]);
        assert_eq!(
            resume_args("antigravity", id).unwrap(),
            ["--conversation", id]
        );
        assert_eq!(
            resume_args("cline", "1700000000000_ab-c").unwrap(),
            ["--id", "1700000000000_ab-c", "--tui"]
        );
        for bad in ["--last", "", "a;b", "x y", "conv_1"] {
            for name in ["gemini", "antigravity", "cline"] {
                assert!(resume_args(name, bad).is_err(), "{name} {bad}");
            }
        }
        assert!(resume_args("gemini", &id.to_uppercase()).is_err());
        assert!(resume_args("aider", id).is_err());
    }
    #[test]
    fn unowned_hook_cannot_claim_a_surface() {
        let empty = HashMap::new();
        assert!(activity::snapshot(&empty, Some(std::process::id())).is_empty());
    }
}
