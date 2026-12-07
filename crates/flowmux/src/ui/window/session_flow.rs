// SPDX-License-Identifier: GPL-3.0-or-later
//! Session Flow projection and native launch coordination; no workspace-owned lineage.

use super::sessions::{
    process_session_home, session_home, FocusedSession, SessionHome, SessionTarget,
};
use super::*;
use crate::ui::session_flow::{FlowAction, FlowPanel, Node};
use flowmux_core::session_flow::SessionKey;
use flowmux_core::AgentStatus;
use flowmux_state::session_flow::{
    codex_process_session, import_native, session_key, FlowStore, LiveSession, Snapshot,
};
use flowmux_state::session_history::{HistorySession, SessionAgent};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
mod crash_recovery;
#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
mod multi_gui;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Anchor {
    workspace: WorkspaceId,
    target: SessionTarget,
    /// A chat tab shows this session; it has no process of its own to read.
    chat: bool,
}

impl Anchor {
    /// The target whose home holds the session. A chat runs its agent with Flowmux's own
    /// environment, so its home is the default one rather than a process's.
    fn home_target(&self) -> SessionTarget {
        if self.chat {
            SessionTarget {
                agent: self.target.agent,
                focused: None,
            }
        } else {
            self.target.clone()
        }
    }
}

struct Catalog {
    snapshot: Snapshot,
    available: BTreeMap<SessionKey, HistorySession>,
    resumable: BTreeSet<SessionKey>,
    deferred_claude_forks: BTreeMap<SessionKey, SessionKey>,
    homes: BTreeMap<SessionKey, SessionHome>,
    bindings: HashMap<SurfaceId, SessionKey>,
    forkable: BTreeSet<SessionKey>,
    views: BTreeMap<uuid::Uuid, flowmux_state::session_flow::SavedView>,
    live: BTreeMap<SessionKey, Vec<LiveSession>>,
    warnings: Vec<String>,
}

/// Process evidence for one tab, re-read on the agent poll cadence.
struct SessionProbe {
    provider: SessionAgent,
    root_pid: u32,
    process_start: u64,
    at: Instant,
    id: Option<String>,
}

const SESSION_PROBE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct FlowState {
    pub panel: FlowPanel,
    catalog: Rc<RefCell<Option<Catalog>>>,
    targets: Rc<RefCell<Vec<Anchor>>>,
    loading: Rc<Cell<bool>>,
    last_load: Rc<Cell<Option<Instant>>>,
    probes: Rc<RefCell<HashMap<SurfaceId, SessionProbe>>>,
    pub owner: uuid::Uuid,
}

impl FlowState {
    pub fn new(panel: FlowPanel) -> Self {
        Self {
            panel,
            catalog: Rc::new(RefCell::new(None)),
            targets: Rc::new(RefCell::new(Vec::new())),
            loading: Rc::new(Cell::new(false)),
            last_load: Rc::new(Cell::new(None)),
            probes: Rc::new(RefCell::new(HashMap::new())),
            owner: uuid::Uuid::new_v4(),
        }
    }
}

/// Help is queried outside any Flowmux pane context, with a bounded child lifetime.
/// This probes the resolved CLI rather than assuming every installed version supports a flag.
/// Installed-CLI capabilities per agent home for this process. Probing spawns
/// a login shell and the agent's `--help`; a forced refresh clears the cache
/// so an upgrade is noticed on demand rather than on every catalog load.
static CAPABILITIES: std::sync::LazyLock<
    std::sync::Mutex<HashMap<(&'static str, std::path::PathBuf), Capabilities>>,
> = std::sync::LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Capabilities {
    resume: bool,
    fork: bool,
    restore_claude_fork: bool,
}

fn cached_probe_agent(agent: SessionAgent, home: &SessionHome) -> Capabilities {
    let key = (agent.name(), home.path.clone());
    if let Some(found) = CAPABILITIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
    {
        return *found;
    }
    let probed = probe_agent(agent, home);
    CAPABILITIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, probed);
    probed
}

fn probe_agent(agent: SessionAgent, home: &SessionHome) -> Capabilities {
    use std::process::{Command, Stdio};
    let (command, resume, fork) = match agent {
        SessionAgent::Claude => ("claude --help", "--resume", Some("--fork-session")),
        SessionAgent::Codex => ("codex --help", "resume", Some("fork")),
        SessionAgent::OpenCode => ("opencode --help", "--session", Some("--fork")),
        SessionAgent::Antigravity => ("agy --help", "--conversation", None),
        SessionAgent::Gemini => ("gemini --help", "--resume", None),
        SessionAgent::Cline => ("cline --help", "--id", None),
    };
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
    // Use a file so a verbose helper cannot fill a pipe and deadlock before wait.
    let Ok(output) = tempfile::tempfile() else {
        return Capabilities::default();
    };
    let Ok(stdout) = output.try_clone() else {
        return Capabilities::default();
    };
    let Ok(stderr) = output.try_clone() else {
        return Capabilities::default();
    };
    let mut cmd = Command::new(shell);
    let environment = home
        .environment
        .iter()
        .map(|(key, value)| shell_quote(&format!("{key}={value}")))
        .collect::<Vec<_>>()
        .join(" ");
    let command = format!("exec /usr/bin/env {environment} {command}");
    cmd.args(["-lc", &command])
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    cmd.envs(&home.environment);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("FLOWMUX_") {
            cmd.env_remove(key);
        }
    }
    let Ok(mut child) = cmd.spawn() else {
        return Capabilities::default();
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Capabilities::default();
                }
                use std::io::{Read, Seek};
                let mut output = output;
                let _ = output.rewind();
                let mut text = String::new();
                if output.take(256 * 1024).read_to_string(&mut text).is_err() {
                    return Capabilities::default();
                }
                let resume = text.contains(resume);
                let fork = fork.is_some_and(|token| text.contains(token));
                return Capabilities {
                    resume,
                    fork,
                    restore_claude_fork: agent == SessionAgent::Claude
                        && resume
                        && fork
                        && text.contains("--session-id"),
                };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Capabilities::default();
            }
        }
    }
}

fn load_catalog(targets: &[Anchor], owner: uuid::Uuid) -> Result<Catalog, String> {
    let mut store = FlowStore::open(&FlowStore::default_path().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let live_baseline = store.live_sessions().map_err(|e| e.to_string())?;
    if let Some(saved) = flowmux_state::agent_sessions::default_agent_session_store() {
        store.reconcile_saved(&saved).map_err(|e| e.to_string())?;
    }
    let mut catalog = Catalog {
        snapshot: Snapshot::default(),
        available: BTreeMap::new(),
        resumable: BTreeSet::new(),
        deferred_claude_forks: BTreeMap::new(),
        homes: BTreeMap::new(),
        bindings: HashMap::new(),
        forkable: BTreeSet::new(),
        views: store.views().map_err(|e| e.to_string())?,
        live: BTreeMap::new(),
        warnings: Vec::new(),
    };
    let mut namespaces = BTreeSet::new();
    let mut claude_recovery_homes = BTreeSet::new();
    for anchor in targets {
        let home = session_home(&anchor.home_target())?;
        let focused = anchor
            .target
            .focused
            .as_ref()
            .ok_or("Session Flow requires a live source")?;
        let id = focused
            .session_id
            .as_ref()
            .ok_or("Native session ID is unknown")?;
        let key = session_key(anchor.target.agent, &home.path, id).map_err(|e| e.to_string())?;
        catalog.bindings.insert(focused.surface, key.clone());
        if namespaces.insert((key.provider.clone(), key.home.clone())) {
            let native = import_native(&mut store, anchor.target.agent, &home.path)
                .map_err(|e| e.to_string())?;
            let capabilities = cached_probe_agent(anchor.target.agent, &home);
            if capabilities.restore_claude_fork {
                claude_recovery_homes.insert(key.home.clone());
            }
            catalog.warnings.extend(native.warnings);
            for (native_key, session) in native.sessions {
                if capabilities.resume
                    && session.cwd.is_dir()
                    && session.path.is_file()
                    && session.resume_command().is_ok()
                {
                    catalog.resumable.insert(native_key.clone());
                }
                if capabilities.fork && session.fork_command().is_ok() {
                    catalog.forkable.insert(native_key.clone());
                }
                catalog.homes.insert(native_key.clone(), home.clone());
                catalog.available.insert(native_key, session);
            }
        }
    }
    // A chat's session is shown as running through its anchor; it has no process to record.
    let live: Vec<_> = targets
        .iter()
        .filter(|anchor| !anchor.chat)
        .filter_map(|anchor| {
            let focused = anchor.target.focused.as_ref()?;
            let key = catalog.bindings.get(&focused.surface)?.clone();
            Some((
                key,
                LiveSession {
                    owner,
                    pid: focused.root_pid,
                    started: flowmux_procmon::process_start_time(focused.root_pid),
                    workspace: anchor.workspace.0,
                    pane: focused.pane.0,
                    surface: focused.surface.0,
                    socket: flowmux_config::paths::runtime_socket_for_pid(std::process::id()),
                },
            ))
        })
        .collect();
    store
        .sync_live_sessions_if_unchanged(owner, &live, &live_baseline)
        .map_err(|e| e.to_string())?;
    catalog.live = store.live_sessions().map_err(|e| e.to_string())?;
    // A retained process can outlive its window. Keep its reservation guard in the store.
    catalog.live.retain(|_, bindings| {
        bindings.retain(|live| live.socket.exists());
        !bindings.is_empty()
    });
    catalog.snapshot = store.snapshot().map_err(|e| e.to_string())?;
    for (parent, child) in catalog.snapshot.lineage.edges() {
        if parent.provider == "claude"
            && claude_recovery_homes.contains(&parent.home)
            && catalog.resumable.contains(parent)
            && !catalog.snapshot.records.contains_key(child)
            && deferred_claude_fork_command(&catalog.available[parent], child).is_ok()
        {
            catalog
                .deferred_claude_forks
                .insert(child.clone(), parent.clone());
        }
    }
    Ok(catalog)
}

fn deferred_claude_fork_command(
    parent: &HistorySession,
    child: &SessionKey,
) -> Result<String, String> {
    let id = uuid::Uuid::parse_str(&child.id).map_err(|_| "Invalid Claude fork ID")?;
    // shortcut: Use current parent history until Flowmux can restore the fork-time checkpoint.
    let child_path = parent.path.with_file_name(format!("{id}.jsonl"));
    if !child_path
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err("Claude fork history must be loaded before resuming".into());
    }
    let fork = parent.fork_command().map_err(|e| e.to_string())?;
    Ok(format!("{fork} --session-id {id}"))
}

// The identity has already been observed on the operation's reserved live surface.
fn complete_observed_session(
    store: &mut FlowStore,
    operation: &flowmux_state::session_flow::Operation,
    native: &SessionKey,
    live: &LiveSession,
) -> Result<(), String> {
    use flowmux_state::session_flow::{OperationKind, SessionRecord};
    let agent = SessionAgent::from_name(&native.provider).ok_or("Unknown session provider")?;
    let sessions = flowmux_state::session_history::list_sessions(agent, &native.home)
        .map_err(|e| e.to_string())?;
    if let Some(child) = sessions.iter().find(|s| s.id == native.id) {
        if operation.kind == OperationKind::Fork
            && agent == SessionAgent::Codex
            && child.fork_parent().map_err(|e| e.to_string())?.as_deref()
                != Some(&operation.source.id)
        {
            return Err("Fork parent identity has not been confirmed".into());
        }
        store
            .import(&[(native.clone(), SessionRecord::from(child))], &[])
            .map_err(|e| e.to_string())?;
    } else {
        let deferred = agent == SessionAgent::Claude
            && (operation.kind == OperationKind::Fork
                || (operation.source == *native
                    && store
                        .is_deferred_claude_fork(native)
                        .map_err(|e| e.to_string())?));
        if !deferred {
            return Err("Native session record is not yet available".into());
        }
    }
    // Claude defers a fork's history until input. Its observed live identity proves the operation.
    store
        .complete_running(operation, native, live)
        .map_err(|e| e.to_string())
}

impl WindowController {
    async fn flow_anchors(&self) -> Vec<Anchor> {
        let terminals: Vec<_> = self
            .pane_registry
            .borrow()
            .terminals
            .iter()
            .filter_map(|(surface, terminal)| {
                let registry = self.pane_registry.borrow();
                let pane = terminal.id();
                if registry.is_ssh_pane(pane) {
                    return None;
                }
                Some((registry.workspace_of_pane(pane)?, pane, *surface))
            })
            .collect();
        let mut anchors = Vec::new();
        for (workspace, pane, surface) in terminals.iter().copied() {
            let Some(mut target) = self.terminal_session_target(pane, surface).await else {
                continue;
            };
            let Some(focused) = &target.focused else {
                continue;
            };
            let mut focused = focused.clone();
            if focused.session_id.is_none() {
                focused.session_id = self.session_probe(&target).await;
            }
            if focused.session_id.is_some() {
                target.focused = Some(focused);
                anchors.push(Anchor {
                    workspace,
                    target,
                    chat: false,
                });
            }
        }
        // A chat tab of Claude or Codex anchors its session too, so its forks show.
        let chats: Vec<_> = {
            let registry = self.pane_registry.borrow();
            registry
                .chats
                .iter()
                .filter_map(|(surface, chat)| {
                    let pane = registry.pane_for_surface(*surface)?;
                    let agent = SessionAgent::from_name(chat.agent_name()?)?;
                    let session_id = chat.native_session_id()?;
                    matches!(agent, SessionAgent::Claude | SessionAgent::Codex).then_some(())?;
                    Some((
                        registry.workspace_of_pane(pane)?,
                        pane,
                        *surface,
                        agent,
                        session_id,
                    ))
                })
                .collect()
        };
        for (workspace, pane, surface, agent, session_id) in chats {
            anchors.push(Anchor {
                workspace,
                target: SessionTarget {
                    agent,
                    focused: Some(FocusedSession {
                        pane,
                        surface,
                        root_pid: 0,
                        process_start: None,
                        session_id: Some(session_id),
                    }),
                },
                chat: true,
            });
        }
        anchors.sort_by_key(|a| a.target.focused.as_ref().map(|f| f.surface.0));
        self.flow
            .probes
            .borrow_mut()
            .retain(|surface, _| terminals.iter().any(|(_, _, live)| live == surface));
        anchors
    }

    /// Cache process evidence so title changes do not trigger repeated probes.
    async fn session_probe(&self, target: &SessionTarget) -> Option<String> {
        let provider = target.agent;
        match provider {
            SessionAgent::Codex => {}
            #[cfg(target_os = "linux")]
            SessionAgent::Claude => {}
            _ => return None,
        }
        let focused = target.focused.as_ref()?;
        let (surface, root_pid) = (focused.surface, focused.root_pid);
        let process_start = flowmux_procmon::process_start_time(root_pid)?;
        if focused
            .process_start
            .is_some_and(|start| start != process_start)
        {
            return None;
        }
        if let Some(probe) = self.flow.probes.borrow().get(&surface) {
            if probe.provider == provider
                && probe.root_pid == root_pid
                && probe.process_start == process_start
                && probe.at.elapsed() < SESSION_PROBE_INTERVAL
            {
                return probe.id.clone();
            }
        }
        let id = gtk::gio::spawn_blocking(move || {
            let (pid, start, home) =
                process_session_home(provider, root_pid, Some(process_start)).ok()?;
            #[cfg(target_os = "linux")]
            if provider == SessionAgent::Claude {
                let id =
                    flowmux_state::session_flow::claude_process_session(pid, start, &home.path)?;
                return (flowmux_procmon::process_start_time(root_pid) == Some(process_start))
                    .then_some(id);
            }
            #[cfg(not(target_os = "linux"))]
            let _ = (pid, start);
            let saved = flowmux_state::default_agent_session_store();
            let expected = saved
                .as_ref()
                .and_then(|store| store.lookup("codex", surface));
            let id = codex_process_session(root_pid, &home.path).ok().flatten()?;
            if flowmux_procmon::process_start_time(root_pid) != Some(process_start) {
                return None;
            }
            if let Some(saved) = saved {
                if let Err(error) =
                    saved.record_observed("codex", surface, &id, expected.as_deref())
                {
                    tracing::warn!(%surface, %error, "failed to persist observed Codex session");
                }
            }
            Some(id)
        })
        .await
        .ok()
        .flatten();
        self.flow.probes.borrow_mut().insert(
            surface,
            SessionProbe {
                provider,
                root_pid,
                process_start,
                at: Instant::now(),
                id: id.clone(),
            },
        );
        id
    }

    pub(super) async fn refresh_pending_claude_sessions(&self) {
        // Claude can write its registry after process discovery, with no further terminal output.
        let pending = self.flow.panel.root.is_visible()
            && self.flow.probes.borrow().values().any(|probe| {
                probe.provider == SessionAgent::Claude
                    && probe.id.is_none()
                    && probe.at.elapsed() >= SESSION_PROBE_INTERVAL
            });
        if pending {
            self.refresh_session_flow(false).await;
        }
    }

    pub(super) async fn refresh_session_flow(&self, force: bool) {
        if force {
            self.flow.probes.borrow_mut().clear();
            CAPABILITIES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        let anchors = self.flow_anchors().await;
        self.render_session_flow(&anchors).await;
        // Fork menus also need the catalog while the panel is hidden. Retry
        // missing native histories on the normal cadence until they are saved.
        let catalog_current = *self.flow.targets.borrow() == anchors
            && self.flow.catalog.borrow().as_ref().is_some_and(|catalog| {
                anchors.iter().all(|anchor| {
                    anchor.target.focused.as_ref().is_some_and(|focused| {
                        catalog.bindings.get(&focused.surface).is_some_and(|key| {
                            Some(&key.id) == focused.session_id.as_ref()
                                && catalog.available.contains_key(key)
                        })
                    })
                })
            });
        if !force && !self.flow.panel.root.is_visible() && catalog_current {
            return;
        }
        let recent = self
            .flow
            .last_load
            .get()
            .is_some_and(|time| time.elapsed() < Duration::from_secs(30));
        if self.flow.loading.get() || (!force && recent && *self.flow.targets.borrow() == anchors) {
            return;
        }
        *self.flow.targets.borrow_mut() = anchors.clone();
        self.flow.loading.set(true);
        self.flow.last_load.set(Some(Instant::now()));
        self.flow
            .panel
            .status
            .set_text("Reading session relationships…");
        let controller = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let worker_anchors = anchors.clone();
            let owner = controller.flow.owner;
            let result =
                gtk::gio::spawn_blocking(move || load_catalog(&worker_anchors, owner)).await;
            controller.flow.loading.set(false);
            if controller.flow_anchors().await != anchors {
                controller.flow.targets.borrow_mut().clear();
                let _ = controller
                    .bridge
                    .tx
                    .try_send(GtkCommand::SessionFlow(FlowAction::Refresh));
                return;
            }
            match result {
                Ok(Ok(catalog)) => {
                    *controller.flow.catalog.borrow_mut() = Some(catalog);
                    controller.render_session_flow(&anchors).await;
                }
                Ok(Err(error)) => controller
                    .flow
                    .panel
                    .status
                    .set_text(&format!("Session Flow unavailable: {error}")),
                Err(_) => controller
                    .flow
                    .panel
                    .status
                    .set_text("Session Flow history reader failed. Refresh to retry."),
            }
        });
    }

    async fn detached_flow_sessions(&self) -> BTreeSet<SessionKey> {
        let agents: Vec<_> = self
            .running_agents()
            .into_iter()
            .filter_map(|agent| {
                if agent.shell || agent.attachment.is_some() {
                    return None;
                }
                Some((
                    SessionAgent::from_name(&agent.provider)?,
                    agent.presence?.session_id?,
                    agent.pid?,
                    agent.process_start?,
                ))
            })
            .collect();
        if agents.is_empty() {
            return BTreeSet::new();
        }
        gtk::gio::spawn_blocking(move || {
            agents
                .into_iter()
                .filter_map(|(provider, id, pid, start)| {
                    let (_, _, home) = process_session_home(provider, pid, Some(start)).ok()?;
                    session_key(provider, &home.path, &id).ok()
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    async fn render_session_flow(&self, anchors: &[Anchor]) {
        let mut idle = HashSet::new();
        for anchor in anchors.iter().filter(|anchor| !anchor.chat) {
            if let Some(focused) = &anchor.target.focused {
                if self
                    .terminal_session_presence(focused.pane, focused.surface)
                    .await
                    .is_some_and(|p| {
                        SessionAgent::from_name(&p.name) == Some(anchor.target.agent)
                            && p.session_id
                                .as_ref()
                                .is_none_or(|id| focused.session_id.as_ref() == Some(id))
                            && matches!(p.status, AgentStatus::Idle | AgentStatus::Done)
                    })
                {
                    idle.insert(focused.surface);
                }
            }
        }
        let active = self.store.active_workspace().await;
        let visible = {
            let catalog = self.flow.catalog.borrow();
            let Some(catalog) = catalog.as_ref() else {
                return;
            };
            self.flow.panel.restore_views(&catalog.views);
            self.flow.panel.select_workspace(active)
        };
        let detached = if visible {
            let detached = self.detached_flow_sessions().await;
            if self.store.active_workspace().await != active {
                return;
            }
            detached
        } else {
            BTreeSet::new()
        };
        let visible = visible && self.flow.panel.root.is_visible();
        let catalog = self.flow.catalog.borrow();
        let Some(catalog) = catalog.as_ref() else {
            return;
        };
        let mut workspace_anchors: HashMap<WorkspaceId, BTreeSet<SessionKey>> = HashMap::new();
        let mut running = BTreeSet::new();
        let mut forkable = HashMap::new();
        for anchor in anchors {
            let Some(focused) = &anchor.target.focused else {
                continue;
            };
            let Some(key) = catalog
                .bindings
                .get(&focused.surface)
                .filter(|k| Some(&k.id) == focused.session_id.as_ref())
            else {
                continue;
            };
            if visible {
                workspace_anchors
                    .entry(anchor.workspace)
                    .or_default()
                    .insert(key.clone());
                running.insert(key.clone());
            }
            if idle.contains(&focused.surface) && catalog.forkable.contains(key) {
                forkable.insert(focused.surface, key.clone());
            }
        }
        let mut registry = self.pane_registry.borrow_mut();
        if registry.session_flow_forkable != forkable {
            let previous = std::mem::replace(&mut registry.session_flow_forkable, forkable);
            for (surface, terminal) in &registry.terminals {
                let eligible = registry.session_flow_forkable.get(surface);
                if previous.get(surface) != eligible {
                    terminal.update_fork_menu(eligible);
                }
            }
        }
        drop(registry);
        // Hidden panels still refresh fork eligibility and saved open state.
        if !visible {
            return;
        }
        let keys = active
            .and_then(|id| workspace_anchors.get(&id).cloned())
            .unwrap_or_default();
        let graph = catalog.snapshot.lineage.project(&keys);
        let nodes = catalog
            .snapshot
            .lineage
            .nodes()
            .into_iter()
            .map(|key| {
                let record = catalog.snapshot.records.get(key);
                let is_detached = detached.contains(key);
                let is_running = running.contains(key) || (!is_detached && catalog.live.contains_key(key));
                let restore_fork = catalog.deferred_claude_forks.contains_key(key);
                let available = is_running || is_detached || restore_fork || catalog.resumable.contains(key);
                let title = record
                    .map(|r| r.title.clone())
                    .unwrap_or_else(|| key.id.clone());
                let detail = format!(
                    "{} · {} · {}",
                    key.provider,
                    title,
                    if is_running {
                        "Open session · select to focus"
                    } else if is_detached {
                        "Background session · select to reconnect"
                    } else if restore_fork {
                        "Select to resume from parent history"
                    } else if available {
                        "Select to resume in a right split"
                    } else {
                        "Cannot resume: native history, project directory, or CLI support is unavailable"
                    }
                );
                (
                    key.clone(),
                    Node {
                        title,
                        detail,
                        available,
                        running: is_running,
                    },
                )
            })
            .collect();
        self.flow.panel.set_nodes(
            catalog.snapshot.lineage.clone(),
            nodes,
            &catalog.snapshot.positions,
        );
        let incomplete = if catalog.warnings.is_empty() {
            String::new()
        } else {
            format!(
                " · Incomplete history: {} relationships unavailable",
                catalog.warnings.len()
            )
        };
        self.flow
            .panel
            .status
            .set_text(&format!("{} sessions{incomplete}", graph.nodes().len()));
        self.flow.panel.status.set_tooltip_text(
            (!catalog.warnings.is_empty())
                .then(|| {
                    catalog
                        .warnings
                        .iter()
                        .take(8)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .as_deref(),
        );
        self.flow.panel.show_workspace(active, graph, keys);
    }

    fn save_flow_view(&self) {
        let positions = self.flow.panel.positions();
        let views = self.flow.panel.saved_views();
        let status = self.flow.panel.status.downgrade();
        glib::MainContext::default().spawn_local(async move {
            let result = gtk::gio::spawn_blocking(move || -> std::io::Result<()> {
                let mut store = FlowStore::open(&FlowStore::default_path()?)?;
                store.save_positions(&positions)?;
                store.save_views(&views)
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                if let Some(status) = status.upgrade() {
                    status.set_text("Session Flow view could not be saved");
                }
            }
        });
    }

    pub(super) async fn dispatch_session_flow(&self, action: FlowAction) {
        match action {
            FlowAction::Refresh => self.refresh_session_flow(true).await,
            FlowAction::SaveView => self.save_flow_view(),
            FlowAction::Toggle(_) | FlowAction::ToggleActive | FlowAction::Show(_) => {
                let (workspace, toggle) = match action {
                    FlowAction::Toggle(workspace) => (Some(workspace), true),
                    FlowAction::ToggleActive => (self.store.active_workspace().await, true),
                    FlowAction::Show(pane) => {
                        (self.pane_registry.borrow().workspace_of_pane(pane), false)
                    }
                    _ => unreachable!(),
                };
                let Some(workspace) = workspace else {
                    return;
                };
                if self.store.active_workspace().await != Some(workspace) {
                    self.activate_workspace(workspace).await;
                }
                if toggle || !self.flow.panel.root.is_visible() {
                    self.flow.panel.toggle(workspace);
                }
                // Open first: the catalog loads only for a visible panel.
                self.refresh_session_flow(false).await;
                self.save_flow_view();
                if !self.flow.panel.root.is_visible() {
                    if let Some(pane) = self.focused_pane.get() {
                        self.focus_pane(pane);
                    }
                }
            }
            FlowAction::Open(key) => self.open_flow_session(key, None).await,
            FlowAction::Fork { pane, surface, key } => {
                self.open_flow_session(key, Some((pane, surface))).await;
            }
        }
    }
}

impl WindowController {
    async fn open_flow_session(&self, key: SessionKey, fork_source: Option<(PaneId, SurfaceId)>) {
        if let Err(error) = self.launch_flow_session(key, fork_source).await {
            self.flow.panel.status.set_text(&error);
            self.clipboard_toast.show_with_message(&error);
        }
    }

    async fn launch_flow_session(
        &self,
        key: SessionKey,
        fork_source: Option<(PaneId, SurfaceId)>,
    ) -> Result<(), String> {
        use flowmux_state::session_flow::{Operation, OperationKind};
        let anchors = self.flow_anchors().await;
        if let Some((pane, surface)) = fork_source {
            let same_source = anchors.iter().any(|anchor| {
                SessionAgent::from_name(&key.provider) == Some(anchor.target.agent)
                    && anchor.target.focused.as_ref().is_some_and(|focused| {
                        focused.pane == pane
                            && focused.surface == surface
                            && focused.session_id.as_ref() == Some(&key.id)
                    })
            });
            if !same_source {
                return Err(
                    "Source session changed; reopen its context menu before forking".into(),
                );
            }
        }
        if fork_source.is_none() {
            let provider =
                SessionAgent::from_name(&key.provider).ok_or("Unknown session provider")?;
            let key = key.clone();
            let live = gtk::gio::spawn_blocking(move || {
                anchors.iter().find_map(|anchor| {
                    let focused = anchor.target.focused.as_ref()?;
                    if anchor.target.agent != provider
                        || focused.session_id.as_ref() != Some(&key.id)
                    {
                        return None;
                    }
                    let home = session_home(&anchor.home_target())
                        .ok()?
                        .path
                        .canonicalize()
                        .ok()?;
                    (home == key.home).then_some((anchor.workspace, focused.pane, focused.surface))
                })
            })
            .await
            .map_err(|_| "Open session lookup failed")?;
            if let Some((workspace, pane, surface)) = live {
                if self
                    .activate_workspace_at(workspace, Some((pane, Some(surface))))
                    .await
                {
                    return Ok(());
                }
            }
        }
        if fork_source.is_none() {
            // With a chat tab in focus, a saved Claude or Codex session opens as a chat
            // beside it, as Agent sessions' Open as Chat does.
            let chat_focused = self.focused_pane.get().is_some_and(|pane| {
                let registry = self.pane_registry.borrow();
                registry
                    .active_surface(pane)
                    .is_some_and(|surface| registry.chats.contains_key(&surface))
            });
            if chat_focused {
                let cached = self
                    .flow
                    .catalog
                    .borrow()
                    .as_ref()
                    .and_then(|catalog| catalog.available.get(&key).cloned());
                // A refresh can replace the catalog meanwhile; the history then says.
                let session = match cached {
                    Some(session) => Some(session),
                    None => {
                        let provider = SessionAgent::from_name(&key.provider);
                        let (home, id) = (key.home.clone(), key.id.clone());
                        gtk::gio::spawn_blocking(move || {
                            flowmux_state::session_history::list_sessions(provider?, &home)
                                .ok()?
                                .into_iter()
                                .find(|session| session.id == id)
                        })
                        .await
                        .ok()
                        .flatten()
                    }
                };
                if let Some(session) = session {
                    return self.open_session_chat(session).await.map(|_| ());
                }
            }
            let destination = self
                .session_resume_pane()
                .ok_or("Focus a local terminal pane to open this session")?;
            let provider =
                SessionAgent::from_name(&key.provider).ok_or("Unknown session provider")?;
            if let Some(agent) = self.running_session(provider, &key.id, &key.home).await? {
                let binding = flowmux_core::AgentViewBinding {
                    instance: agent.instance,
                    epoch: agent.epoch,
                };
                let pane = if let Some((workspace, pane, surface)) =
                    self.store.agent_view(binding).await
                {
                    self.activate_workspace_at(workspace, Some((pane, Some(surface))))
                        .await;
                    pane
                } else {
                    destination.0
                };
                self.open_agent_view(pane, agent).await?;
                return Ok(());
            }
        }
        if fork_source.is_none() {
            let source = key.clone();
            let live = gtk::gio::spawn_blocking(move || -> std::io::Result<Vec<LiveSession>> {
                Ok(FlowStore::open(&FlowStore::default_path()?)?
                    .live_sessions()?
                    .remove(&source)
                    .unwrap_or_default())
            })
            .await
            .map_err(|_| "Session ownership reader failed")?
            .map_err(|e| e.to_string())?;
            if live.len() > 1 {
                return Err("This session has multiple live owners; select its existing terminal to continue".into());
            }
            if let Some(live) = live.first() {
                if live.owner == self.flow.owner {
                    return Err(
                        "Session ownership is still updating. Refresh Session Flow and try again."
                            .into(),
                    );
                }
                return self.focus_foreign_flow_session(&key, live).await;
            }
        }
        let (mut session, mut home, mut restore_fork) = {
            let catalog = self.flow.catalog.borrow();
            let catalog = catalog.as_ref().ok_or("Session history is still loading")?;
            let parent = if fork_source.is_none() {
                catalog.deferred_claude_forks.get(&key)
            } else {
                None
            };
            let history_key = parent.unwrap_or(&key);
            let session = catalog
                .available
                .get(history_key)
                .cloned()
                .ok_or("Native session history is unavailable")?;
            let home = catalog
                .homes
                .get(history_key)
                .cloned()
                .ok_or("Session store is unavailable")?;
            if fork_source.is_some() && !catalog.forkable.contains(&key) {
                return Err("This agent's installed CLI does not support external fork".into());
            }
            (session, home, parent.is_some())
        };
        if restore_fork {
            // The detached process may have saved a transcript since the graph was loaded.
            let key = key.clone();
            if let Some(saved) = gtk::gio::spawn_blocking(move || {
                flowmux_state::session_history::list_sessions(SessionAgent::Claude, &key.home)
                    .map(|sessions| sessions.into_iter().find(|session| session.id == key.id))
            })
            .await
            .map_err(|_| "Claude history reader failed")?
            .map_err(|e| e.to_string())?
            {
                session = saved;
                restore_fork = false;
            }
        }
        if !session.cwd.is_dir() || !session.path.is_file() {
            return Err("Session history or project directory is no longer available".into());
        }
        let source = match fork_source {
            Some(source) => source,
            None => {
                let pane = self
                    .focused_pane
                    .get()
                    .ok_or("Focus a terminal pane to resume this session")?;
                let registry = self.pane_registry.borrow();
                if registry.is_ssh_pane(pane) || registry.active_terminal(pane).is_none() {
                    return Err("Focus a local terminal pane to resume this session".into());
                }
                (
                    pane,
                    registry
                        .active_surface(pane)
                        .ok_or("Focused terminal was closed")?,
                )
            }
        };
        let workspace = self
            .pane_registry
            .borrow()
            .workspace_of_pane(source.0)
            .ok_or("Target workspace was closed")?;
        if self.store.active_workspace().await != Some(workspace) {
            return Err("Target workspace changed; select the session again".into());
        }
        let mut expected_hook_id = None;
        let mut managed_source = None;
        if fork_source.is_some() {
            let target = self
                .terminal_session_target(source.0, source.1)
                .await
                .ok_or("Source process ended")?;
            let root_pid = target
                .focused
                .as_ref()
                .ok_or("Source process ended")?
                .root_pid;
            let current = gtk::gio::spawn_blocking(move || session_home(&target))
                .await
                .map_err(|_| "Source environment reader failed")??;
            if current.path.canonicalize().map_err(|e| e.to_string())? != key.home {
                return Err(
                    "Source session store changed. Refresh Session Flow before forking.".into(),
                );
            }
            home = current;
            let presence = self
                .terminal_session_presence(source.0, source.1)
                .await
                .ok_or("Fork source is no longer running")?;
            if let Some(binding) = self.store.surface_agent_binding(source.0, source.1).await {
                managed_source = Some(flowmux_ipc::agent_host::ForkSource {
                    instance: binding.instance,
                    epoch: binding.epoch,
                    session_id: key.id.clone(),
                });
            } else {
                expected_hook_id = presence.session_id.clone();
            }
            let source_id = if presence.session_id.is_none() && session.agent == SessionAgent::Codex
            {
                let home = home.path.clone();
                gtk::gio::spawn_blocking(move || codex_process_session(root_pid, &home))
                    .await
                    .map_err(|_| "Source process reader failed")?
                    .map_err(|e| e.to_string())?
            } else {
                presence.session_id
            };
            if SessionAgent::from_name(&presence.name) != Some(session.agent)
                || source_id.as_deref() != Some(&key.id)
                || !matches!(presence.status, AgentStatus::Idle | AgentStatus::Done)
            {
                return Err("Wait for this session's current turn to finish before forking".into());
            }
        }
        if self
            .pane_registry
            .borrow()
            .pane_frame(source.0)
            .is_none_or(|frame| frame.width() < 480)
        {
            return Err(
                "Not enough space for a right split. Enlarge this pane before opening the session."
                    .into(),
            );
        }
        let handle = self
            .tokio_handle
            .as_ref()
            .ok_or("Agent Host runtime unavailable")?;
        let shell = self
            .options
            .borrow()
            .default_shell
            .clone()
            .or_else(|| std::env::var("SHELL").ok())
            .unwrap_or_else(|| "/bin/bash".into());
        let fork = fork_source.is_some();
        let command = if restore_fork {
            deferred_claude_fork_command(&session, &key)?
        } else {
            if fork {
                session.fork_command()
            } else {
                session.resume_command()
            }
            .map_err(|e| e.to_string())?
        };
        let managed_line = sessions::provider_shell_line(
            session.agent,
            &session.cwd,
            &home,
            fork,
            true,
            &command,
        )?;
        let mut launch = sessions::prepare_managed_launch(
            session.agent,
            &session.cwd,
            managed_line,
            format!("{} · {}", session.agent.name(), key.id),
            shell,
        )?;
        launch.fork_source = managed_source;
        let tab_line = sessions::provider_shell_line(
            session.agent,
            &session.cwd,
            &home,
            fork,
            false,
            &command,
        )?;
        let surface = SurfaceId::new();
        let operation = Operation {
            request: launch.request_id,
            owner: self.flow.owner,
            owner_pid: std::process::id(),
            source: key.clone(),
            kind: if fork_source.is_some() {
                OperationKind::Fork
            } else {
                OperationKind::Resume
            },
            target_surface: surface.0,
        };
        let reserve = operation.clone();
        let reserved = gtk::gio::spawn_blocking(move || {
            let mut store = FlowStore::open(&FlowStore::default_path()?)?;
            store.begin(&reserve)
        })
        .await
        .map_err(|_| "Session Flow reservation worker failed")?
        .map_err(|e| format!("Cannot reserve this session: {e}"))?;
        if !reserved {
            return Err("This session operation has already been requested".into());
        }
        if self.store.active_workspace().await != Some(workspace)
            || (fork_source.is_none() && self.focused_pane.get() != Some(source.0))
            || self.pane_registry.borrow().active_surface(source.0) != Some(source.1)
        {
            let failed = operation.clone();
            let _ = gtk::gio::spawn_blocking(move || {
                FlowStore::open(&FlowStore::default_path()?)?.fail(&failed)
            })
            .await;
            return Err("Target changed while preparing the session".into());
        }
        self.flow
            .panel
            .status
            .set_text("Starting session in Agent Host…");
        let socket = flowmux_config::paths::agent_host_socket();
        let result = handle
            .spawn(async move { flowmux_cli::agent_host::launch(&socket, launch).await })
            .await;
        let mut tab_bound = None;
        let agent = match result {
            Ok(Ok(agent)) => Some(agent),
            Ok(Err(error)) if sessions::tab_fallback_reason(&error).is_some() => {
                tab_bound = sessions::tab_fallback_reason(&error);
                None
            }
            Ok(Err(error)) => {
                // Only an explicit pre-admission rejection makes it safe to release the reservation.
                let rejected = error.chain().any(|cause| {
                    cause.is::<flowmux_ipc::agent_host::IncompatibleHost>()
                        || cause.downcast_ref::<flowmux_ipc::agent_host::HostRpcError>().is_some_and(|error| {
                            matches!(error.0, flowmux_ipc::RpcError::Busy(_) | flowmux_ipc::RpcError::InvalidArgument(_))
                        })
                });
                if rejected {
                    let failed = operation.clone();
                    let _ = gtk::gio::spawn_blocking(move || {
                        FlowStore::open(&FlowStore::default_path()?)?.fail(&failed)
                    }).await;
                    return Err(format!("Session launch rejected: {error:#}"));
                }
                return Err(format!("Session launch not confirmed: {error:#}. The operation remains reserved; inspect Agents before retrying."));
            }
            Err(error) => return Err(format!("Session launch result unknown: {error}. The operation remains reserved; inspect Agents before retrying.")),
        };
        let binding = agent.as_ref().map(|agent| flowmux_core::AgentViewBinding {
            instance: agent.instance,
            epoch: agent.epoch,
        });
        // The Host never ran the provider, so the native line may run in an ordinary tab.
        let line = tab_bound.is_some().then_some(tab_line);
        self.clear_pane_zoom();
        let split = async {
            let (workspace, pane) = self
                .store
                .split_session_pane(
                    source.0,
                    source.1,
                    expected_hook_id.as_deref(),
                    surface,
                    session.cwd.clone(),
                    binding,
                )
                .await?;
            #[cfg(target_os = "macos")]
            if let Some(line) = &line {
                self.pane_registry
                    .borrow_mut()
                    .pending_terminal_commands
                    .insert(surface, line.clone());
            }
            let split = self
                .apply_split_incremental_or_rerender(
                    workspace,
                    source.0,
                    pane,
                    SplitDirection::Vertical,
                )
                .await;
            #[cfg(target_os = "macos")]
            if split.is_err() {
                self.pane_registry
                    .borrow_mut()
                    .pending_terminal_commands
                    .remove(&surface);
            }
            split?;
            #[cfg(not(target_os = "macos"))]
            if let Some(line) = &line {
                let terminal = self
                    .pane_registry
                    .borrow()
                    .terminals
                    .get(&surface)
                    .cloned()
                    .ok_or("New session terminal is unavailable")?;
                terminal
                    .write_input(format!("{line}\r").as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            self.focus_pane(pane);
            Ok::<_, String>(pane)
        }
        .await;
        let pane = match (split, &agent) {
            (Ok(pane), _) => pane,
            (Err(error), Some(agent)) => {
                self.refresh_agent_displays().await;
                return Err(format!("Agent {} is still running; cannot open its reserved tab: {error}. The operation remains reserved.", agent.instance));
            }
            (Err(error), None) => {
                let failed = operation.clone();
                let _ = gtk::gio::spawn_blocking(move || {
                    FlowStore::open(&FlowStore::default_path()?)?.fail(&failed)
                })
                .await;
                return Err(error);
            }
        };
        if let Some(reason) = &tab_bound {
            // Fork starts from the terminal menu with the panel closed; keep the notice visible.
            self.clipboard_toast.show_with_message_for(&format!("Session opened in an ordinary tab of this window; it ends when the tab closes. Managed launch unavailable: {reason}"), Duration::from_secs(8));
        }
        self.flow.panel.status.set_text(&match &tab_bound {
            Some(reason) => format!("Opening session in an ordinary tab of this window; it ends when the tab closes. Managed launch unavailable: {reason} · waiting for its native identity…"),
            None => "Opening session · waiting for its native identity…".into(),
        });
        let controller = self.clone();
        glib::MainContext::default().spawn_local(async move {
            for _ in 0..30 {
                glib::timeout_future(Duration::from_secs(1)).await;
                if !controller.window.is_visible() { return; }
                let (root_pid, id) = if let Some(binding) = binding {
                    let Some(agent) = controller.managed_session_agent(binding) else { continue; };
                    if SessionAgent::from_name(&agent.provider) != Some(session.agent) { continue; }
                    let Some(root_pid) = agent.pid else { continue; };
                    let mut id = agent.presence.and_then(|presence| presence.session_id);
                    if id.is_none() {
                        let target = SessionTarget {
                            agent: session.agent,
                            focused: Some(FocusedSession { pane, surface, root_pid, process_start: agent.process_start, session_id: None }),
                        };
                        id = controller.session_probe(&target).await;
                    }
                    (root_pid, id)
                } else {
                    let Some(located) = controller.store.located_agent_presence(surface).await else { continue; };
                    if located.pane != pane || SessionAgent::from_name(&located.presence.name) != Some(session.agent) { continue; }
                    let Some(root_pid) = controller.pane_registry.borrow().terminals.get(&surface).and_then(|terminal| terminal.process_root()) else { continue; };
                    let id = if located.presence.session_id.is_none() {
                        let target = SessionTarget {
                            agent: session.agent,
                            focused: Some(FocusedSession { pane, surface, root_pid, process_start: None, session_id: None }),
                        };
                        controller.session_probe(&target).await
                    } else { located.presence.session_id };
                    (root_pid, id)
                };
                let Some(id) = id else { continue; };
                let observed = SessionKey { id, ..key.clone() };
                let live = LiveSession { owner: operation.owner, pid: root_pid, started: flowmux_procmon::process_start_time(root_pid), workspace: workspace.0, pane: pane.0, surface: surface.0, socket: flowmux_config::paths::runtime_socket_for_pid(std::process::id()) };
                let operation = operation.clone(); let native = observed.clone();
                let result = gtk::gio::spawn_blocking(move || -> Result<(), String> {
                    let mut store = FlowStore::open(&FlowStore::default_path().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                    complete_observed_session(&mut store, &operation, &native, &live)
                }).await;
                if matches!(result, Ok(Ok(()))) {
                    let _ = controller.bridge.tx.try_send(GtkCommand::SessionFlow(FlowAction::Refresh));
                    return;
                }
            }
            controller.flow.panel.status.set_text("Session identity could not be confirmed. The operation remains reserved; inspect the new terminal before retrying.");
        });
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
fn native_fork_button(terminal: &vte::Terminal) -> gtk::Button {
    let controllers = terminal.observe_controllers();
    let click = (0..controllers.n_items())
        .filter_map(|i| controllers.item(i)?.downcast::<gtk::GestureClick>().ok())
        .find(|gesture| gesture.button() == gtk::gdk::BUTTON_SECONDARY)
        .expect("terminal context menu gesture");
    click.emit_by_name::<()>("pressed", &[&1i32, &20.0f64, &20.0f64]);
    let mut pending = vec![terminal.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = pending.pop() {
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            if button.label().as_deref() == Some("Fork session") {
                return button.clone();
            }
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            pending.push(widget);
        }
    }
    panic!("terminal context menu has no Fork session action");
}

#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
pub(super) async fn check_native(
    controller: &WindowController,
    workspace: WorkspaceId,
    pane: PaneId,
    root: &std::path::Path,
) {
    use flowmux_state::session_flow::SessionRecord;
    crate::builtin_icons::install();
    controller.css_provider.load_from_string(
        &controller
            .current_theme()
            .css_for_options(&controller.options.borrow()),
    );
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().unwrap(),
        &controller.css_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    crate::ui::session_flow::check_canvas_controls();
    let source = controller
        .pane_registry
        .borrow()
        .active_surface(pane)
        .unwrap();
    let terminal = controller
        .pane_registry
        .borrow()
        .active_terminal(pane)
        .unwrap()
        .clone();
    let pid = terminal.pid.get();
    let widget = terminal.widget.clone();
    // Both entry points work before any session has fork lineage.
    let mut pending = vec![controller.sidebar.root.clone().upcast::<gtk::Widget>()];
    let mut flow_button = None;
    while let Some(widget) = pending.pop() {
        assert_ne!(widget.widget_name(), "flowmux-workspace-session-flow");
        if widget.widget_name() == "flowmux-session-flow-button" {
            assert_eq!(
                widget.prev_sibling().unwrap().widget_name(),
                "flowmux-agent-bar-button"
            );
            flow_button = Some(widget.clone().downcast::<gtk::Button>().unwrap());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            pending.push(widget);
        }
    }
    let flow_button = flow_button.expect("footer Session Flow button");
    assert!(flow_button.is_visible() && flow_button.is_sensitive());
    let icon_theme = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&flow_button));
    assert!(icon_theme.has_icon("flowmux-session-flow-symbolic"));
    flow_button.emit_clicked();
    glib::future_with_timeout(Duration::from_secs(5), async {
        while !controller.flow.panel.root.is_mapped() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("footer did not open an empty Session Flow panel");
    controller.flow.panel.check_native_presentation(true).await;
    controller
        .dispatch_session_flow(FlowAction::Show(pane))
        .await;
    assert!(
        controller.flow.panel.root.is_visible(),
        "View must not toggle a visible panel closed"
    );
    controller
        .dispatch_session_flow(FlowAction::ToggleActive)
        .await;
    assert!(!controller.flow.panel.root.is_visible());
    let fork = native_fork_button(&terminal.widget);
    assert!(!fork.is_sensitive());
    let view = fork
        .next_sibling()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(view.label().as_deref(), Some("View session flow"));
    assert!(view.is_sensitive());
    view.emit_clicked();
    glib::future_with_timeout(Duration::from_secs(5), async {
        while !controller.flow.panel.root.is_mapped() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("context menu did not open an empty Session Flow panel");
    controller
        .dispatch_session_flow(FlowAction::ToggleActive)
        .await;
    assert_eq!(terminal.pid.get(), pid);
    assert_eq!(
        controller.pane_registry.borrow().active_surface(pane),
        Some(source)
    );
    glib::future_with_timeout(Duration::from_secs(5), async {
        while controller.flow.loading.get() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("empty history lookup did not finish");
    println!("MACOS_SESSION_FLOW_ENTRY_POINTS_OK");
    let home = root.join("flow-history");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let parent = uuid::Uuid::new_v4().to_string();
    let child = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    let other_child = uuid::Uuid::new_v4().to_string();
    let deleted = uuid::Uuid::new_v4().to_string();
    let mut records = Vec::new();
    let mut available = BTreeMap::new();
    let mut homes = BTreeMap::new();
    for (id, title, fork) in [
        (&parent, "Explore architecture", None),
        (&child, "Improve the renderer", Some(&parent)),
        (&other, "Independent experiment", None),
        (&other_child, "Regression investigation", Some(&other)),
    ] {
        let path = home.join("sessions").join(format!("{id}.jsonl"));
        std::fs::write(&path, serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":root,"source":"cli","forked_from_id":fork}}).to_string()).unwrap();
        let key = session_key(SessionAgent::Codex, &home, id).unwrap();
        let session = HistorySession {
            agent: SessionAgent::Codex,
            id: id.clone(),
            title: title.into(),
            summary: String::new(),
            cwd: root.into(),
            modified: std::time::SystemTime::now(),
            path,
        };
        records.push((key.clone(), SessionRecord::from(&session)));
        homes.insert(
            key.clone(),
            SessionHome {
                path: home.clone(),
                environment: BTreeMap::new(),
                arguments: Vec::new(),
            },
        );
        available.insert(key, session);
    }
    let key = |id: &str| session_key(SessionAgent::Codex, &home, id).unwrap();
    let mut store = FlowStore::open(&FlowStore::default_path().unwrap()).unwrap();
    store
        .import(
            &records,
            &[
                (key(&parent), key(&child)),
                (key(&child), key(&deleted)),
                (key(&other), key(&other_child)),
            ],
        )
        .unwrap();
    let mut presence =
        flowmux_core::AgentPresence::new("Codex", flowmux_core::AgentActivity::Idle, None);
    presence.session_id = Some(child.clone());
    controller
        .store
        .set_agent_activity(source, Some(presence))
        .await
        .unwrap();
    let anchor = Anchor {
        workspace,
        target: SessionTarget {
            agent: SessionAgent::Codex,
            focused: Some(FocusedSession {
                pane,
                surface: source,
                root_pid: pid.unwrap() as u32,
                process_start: None,
                session_id: Some(child.clone()),
            }),
        },
        chat: false,
    };
    let fork = native_fork_button(&terminal.widget);
    assert!(
        !fork.is_sensitive(),
        "unverified session enabled native fork"
    );
    fork.ancestor(gtk::Popover::static_type())
        .unwrap()
        .downcast::<gtk::Popover>()
        .unwrap()
        .popdown();
    *controller.flow.targets.borrow_mut() = vec![anchor.clone()];
    *controller.flow.catalog.borrow_mut() = Some(Catalog {
        snapshot: store.snapshot().unwrap(),
        resumable: available.keys().cloned().collect(),
        deferred_claude_forks: BTreeMap::new(),
        available,
        homes,
        bindings: [(source, key(&child))].into(),
        forkable: BTreeSet::new(),
        views: BTreeMap::new(),
        live: BTreeMap::new(),
        warnings: Vec::new(),
    });
    controller
        .pane_registry
        .borrow_mut()
        .session_flow_forkable
        .insert(source, key(&child));
    let fork = native_fork_button(&terminal.widget);
    assert!(fork.is_sensitive());
    {
        let mut catalog = controller.flow.catalog.borrow_mut();
        let catalog = catalog.as_mut().unwrap();
        catalog.bindings.insert(source, key(&other_child));
        catalog.forkable.extend([key(&child), key(&other_child)]);
    }
    let mut changed =
        flowmux_core::AgentPresence::new("Codex", flowmux_core::AgentActivity::Idle, None);
    changed.session_id = Some(other_child.clone());
    controller
        .store
        .set_agent_activity(source, Some(changed.clone()))
        .await
        .unwrap();
    let rejected = Rc::new(Cell::new(false));
    let seen = rejected.clone();
    let handler = controller
        .flow
        .panel
        .status
        .connect_label_notify(move |label| {
            if label.text().contains("Source session changed") {
                seen.set(true);
            }
        });
    fork.emit_clicked();
    glib::future_with_timeout(Duration::from_secs(5), async {
        while !rejected.get() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("stale menu did not reject the changed session");
    controller.flow.panel.status.disconnect(handler);
    assert_eq!(controller.pane_registry.borrow().terminals.len(), 1);
    assert!(
        store.pending().unwrap().is_empty(),
        "stale menu reserved an operation"
    );
    changed.session_id = Some(child.clone());
    controller
        .store
        .set_agent_activity(source, Some(changed))
        .await
        .unwrap();
    {
        let mut catalog = controller.flow.catalog.borrow_mut();
        let catalog = catalog.as_mut().unwrap();
        catalog.bindings.insert(source, key(&child));
        catalog.forkable.clear();
    }
    controller
        .render_session_flow(std::slice::from_ref(&anchor))
        .await;
    controller.flow.panel.toggle(workspace);
    glib::timeout_future(Duration::from_millis(400)).await;
    assert!(controller.flow.panel.root.is_mapped());
    let ratio =
        controller.flow.panel.root.height() as f64 / controller.flow.panel.host.height() as f64;
    assert!(
        (0.20..0.48).contains(&ratio),
        "unexpected panel height ratio: {ratio}"
    );
    assert_eq!(
        controller
            .pane_registry
            .borrow()
            .active_terminal(pane)
            .unwrap()
            .widget,
        widget
    );
    assert_eq!(terminal.pid.get(), pid);
    controller
        .flow
        .catalog
        .borrow_mut()
        .as_mut()
        .unwrap()
        .warnings
        .push("Fixture: malformed fork metadata".into());
    controller
        .render_session_flow(std::slice::from_ref(&anchor))
        .await;
    assert!(controller
        .flow
        .panel
        .status
        .text()
        .contains("Incomplete history: 1"));
    assert!(controller
        .flow
        .panel
        .status
        .tooltip_text()
        .unwrap()
        .contains("malformed fork metadata"));
    controller
        .flow
        .catalog
        .borrow_mut()
        .as_mut()
        .unwrap()
        .warnings
        .clear();
    controller
        .render_session_flow(std::slice::from_ref(&anchor))
        .await;
    assert!(!controller
        .flow
        .panel
        .status
        .text()
        .contains("Incomplete history"));
    assert!(controller.flow.panel.status.tooltip_text().is_none());
    // Moving through another anchor of the same family must not change its geometry.
    let positions = controller.flow.panel.positions();
    let graph = store.snapshot().unwrap().lineage;
    assert_eq!(
        graph.project([&key(&parent)]),
        graph.project([&key(&child)])
    );
    controller.flow.panel.show_workspace(
        Some(workspace),
        graph.project([&key(&child), &key(&other_child)]),
        [key(&child), key(&other_child)].into(),
    );
    glib::timeout_future(Duration::from_millis(100)).await;
    assert_eq!(controller.flow.panel.positions().len(), positions.len());
    controller
        .flow
        .panel
        .check_native_interactions(&key(&child), &key(&deleted));
    controller.flow.panel.toggle(workspace);
    assert!(!controller.flow.panel.root.is_visible());
    assert_eq!(terminal.pid.get(), pid);
    assert_eq!(terminal.widget, widget);
    // Exercise the same incremental split path as a session launch, with a normal shell.
    let new_surface = SurfaceId::new();
    let (_, sibling) = controller
        .store
        .split_session_pane(pane, source, Some(&child), new_surface, root.into(), None)
        .await
        .unwrap();
    controller
        .apply_split_incremental_or_rerender(workspace, pane, sibling, SplitDirection::Vertical)
        .await
        .unwrap();
    glib::timeout_future(Duration::from_millis(100)).await;
    assert_eq!(
        controller
            .pane_registry
            .borrow()
            .active_terminal(pane)
            .unwrap()
            .widget,
        widget
    );
    assert_eq!(terminal.pid.get(), pid);
    assert!(controller
        .pane_registry
        .borrow()
        .terminals
        .contains_key(&new_surface));
    controller.store.close_pane(sibling).await;
    controller
        .apply_close_pane_incremental_or_rerender(workspace, sibling)
        .await;
    assert_eq!(
        controller
            .pane_registry
            .borrow()
            .active_terminal(pane)
            .unwrap()
            .widget,
        widget
    );
    assert_eq!(terminal.pid.get(), pid);
    controller.flow.panel.toggle(workspace);
    glib::timeout_future(Duration::from_millis(300)).await;
    // The real shell's status polling can clear the synthetic anchor after the split.
    controller.flow.panel.show_workspace(
        Some(workspace),
        graph.project([&key(&child), &key(&other_child)]),
        [key(&child), key(&other_child)].into(),
    );
    controller
        .flow
        .panel
        .status
        .set_text(&format!("{} sessions", graph.nodes().len()));
    controller.flow.panel.check_native_presentation(false).await;
    // Creating a workspace must switch the model and the graph together with its panes.
    for via_cli in [true, false] {
        if via_cli {
            let id = controller.store.create_workspace(None, root.into()).await;
            let (ack, reply) = tokio::sync::oneshot::channel();
            controller
                .dispatch(GtkCommand::WorkspaceCreated {
                    id,
                    activate: true,
                    ack,
                })
                .await;
            reply.await.unwrap().unwrap();
        } else {
            controller
                .dispatch(GtkCommand::NewWorkspace {
                    window_id: None,
                    root: root.into(),
                    team: false,
                })
                .await;
        }
        let shown = WorkspaceId(
            uuid::Uuid::parse_str(controller.stack.visible_child_name().unwrap().as_str()).unwrap(),
        );
        assert_ne!(shown, workspace);
        assert_eq!(
            controller.store.active_workspace().await,
            Some(shown),
            "new workspace panes must match the authoritative active workspace"
        );
        assert!(
            !controller.flow.panel.root.is_visible(),
            "new workspace must not retain the previous workspace's flow"
        );
        controller
            .dispatch_session_flow(FlowAction::Show(pane))
            .await;
        assert_eq!(controller.store.active_workspace().await, Some(workspace));
        controller
            .render_session_flow(std::slice::from_ref(&anchor))
            .await;
        assert!(controller.flow.panel.root.is_visible());
        assert_eq!(terminal.pid.get(), pid);
        assert_eq!(terminal.widget, widget);
        controller.store.remove_workspace(shown).await;
        controller.drop_workspace(shown);
    }
    tests::hidden_panel_skips_history_loads_until_opened().await;
    controller.window.present();
    println!("MACOS_SESSION_FLOW_LAYOUT_OK");
}

/// Opt-in live provider check using an explicit disposable test conversation.
/// Hooks must already be installed; this never modifies user settings.
/// A chat tab's fork shows in Session Flow as a child of the session it copied, and a session
/// opened from the panel while a chat is in focus opens as a chat.
#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
pub(super) async fn check_chat_fork(
    controller: &WindowController,
    workspace: WorkspaceId,
    pane: PaneId,
    root: &std::path::Path,
) {
    // A chat runs its agent with Flowmux's own environment; its Codex home is CODEX_HOME.
    let home = root.join("chat-flow-home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    std::env::set_var("CODEX_HOME", &home);
    let (parent, child) = (
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    );
    // Neither file records the fork; the chat's own report is the only evidence of it.
    for id in [&parent, &child] {
        std::fs::write(
            home.join("sessions").join(format!("{id}.jsonl")),
            serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":root,"source":"cli"}})
                .to_string(),
        )
        .unwrap();
    }
    let key = |id: &str| session_key(SessionAgent::Codex, &home, id).unwrap();
    let before: Vec<_> = controller
        .pane_registry
        .borrow()
        .chats
        .keys()
        .copied()
        .collect();
    let chat = controller
        .add_chat_surface(pane, "Codex".into(), root.to_path_buf(), None)
        .await
        .expect("chat tab");
    // The new chat reads its empty history and connects first; the fork's report follows,
    // so neither replaces the session it names.
    glib::future_with_timeout(Duration::from_secs(15), async {
        while matches!(chat.control_state(), "loading" | "connecting") {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the chat's history did not load");
    chat.save_fork_for_test(&parent);
    chat.handle_for_test(crate::ui::chat_runtime::Event::Session(child.clone()));
    glib::future_with_timeout(Duration::from_secs(5), async {
        loop {
            let lineage = FlowStore::open(&FlowStore::default_path().unwrap())
                .and_then(|store| store.snapshot())
                .map(|snapshot| snapshot.lineage);
            if lineage.is_ok_and(|lineage| {
                lineage
                    .project([&key(&child)])
                    .nodes()
                    .contains(&key(&parent))
            }) {
                break;
            }
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the chat's fork was not recorded in Session Flow");
    // The chat anchors its session, so the panel shows the family while the chat is in focus.
    let anchors: Vec<_> = controller
        .flow_anchors()
        .await
        .into_iter()
        .filter(|anchor| anchor.chat)
        .collect();
    assert!(
        anchors.iter().any(|anchor| anchor
            .target
            .focused
            .as_ref()
            .is_some_and(|focused| focused.session_id.as_deref() == Some(child.as_str()))),
        "the chat tab is not a Session Flow anchor"
    );
    let owner = controller.flow.owner;
    let worker = anchors.clone();
    let catalog = gtk::gio::spawn_blocking(move || load_catalog(&worker, owner))
        .await
        .unwrap()
        .expect("chat catalog");
    assert!(catalog.available.contains_key(&key(&parent)));
    *controller.flow.targets.borrow_mut() = anchors.clone();
    *controller.flow.catalog.borrow_mut() = Some(catalog);
    if !controller.flow.panel.root.is_visible() {
        controller.flow.panel.toggle(workspace);
    }
    controller.render_session_flow(&anchors).await;
    glib::timeout_future(Duration::from_millis(200)).await;
    let shown = controller.flow.panel.positions();
    assert!(
        shown.contains_key(&key(&parent)) && shown.contains_key(&key(&child)),
        "Session Flow does not show the chat's fork: {:?}",
        shown.keys().collect::<Vec<_>>()
    );
    println!("MACOS_SESSION_FLOW_CHAT_FORK_OK");
    // Opening the source from the panel with the chat in focus opens it as a chat.
    if let Err(error) = controller.launch_flow_session(key(&parent), None).await {
        panic!("Session Flow could not open the session: {error}");
    }
    let opened = || {
        let registry = controller.pane_registry.borrow();
        registry
            .chats
            .iter()
            .find(|(surface, open)| {
                !before.contains(surface)
                    && open.native_session_id().as_deref() == Some(parent.as_str())
            })
            .map(|(surface, _)| *surface)
    };
    glib::future_with_timeout(Duration::from_secs(5), async {
        while opened().is_none() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Session Flow did not open the session as a chat: {:?}, focused {:?}",
            controller.flow.panel.status.text(),
            controller.focused_pane.get().map(|focused| focused == pane)
        )
    });
    println!("MACOS_SESSION_FLOW_CHAT_OPEN_OK");
    if controller.flow.panel.root.is_visible() {
        controller.flow.panel.toggle(workspace);
    }
    let created: Vec<_> = controller
        .pane_registry
        .borrow()
        .chats
        .keys()
        .copied()
        .filter(|surface| !before.contains(surface))
        .collect();
    for surface in created {
        let (ack, _) = tokio::sync::oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseSurface { pane, surface, ack })
            .await;
    }
    std::env::remove_var("CODEX_HOME");
}

#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
pub(super) async fn check_real_provider(
    controller: &WindowController,
    workspace: WorkspaceId,
    pane: PaneId,
) {
    use vte::prelude::*;
    let (agent, source_id, home, environment) = if let Ok(id) =
        std::env::var("FLOWMUX_SESSION_FLOW_REAL_OPENCODE_ID")
    {
        let root =
            PathBuf::from(std::env::var_os("FLOWMUX_SESSION_FLOW_REAL_OPENCODE_ROOT").unwrap());
        assert!(root.starts_with("/tmp") || root.starts_with("/private/tmp"));
        let environment = format!(
            "env -u OPENCODE_CONFIG -u OPENCODE_CONFIG_DIR -u OPENCODE_TUI_CONFIG HOME={} XDG_CONFIG_HOME={} XDG_DATA_HOME={} XDG_CACHE_HOME={} XDG_STATE_HOME={}",
            shell_quote(root.join("home").to_str().unwrap()),
            shell_quote(root.join("config").to_str().unwrap()),
            shell_quote(root.join("data").to_str().unwrap()),
            shell_quote(root.join("cache").to_str().unwrap()),
            shell_quote(root.join("state").to_str().unwrap()),
        );
        (
            SessionAgent::OpenCode,
            id,
            root.join("data/opencode"),
            environment,
        )
    } else {
        let id = std::env::var("FLOWMUX_SESSION_FLOW_REAL_CLAUDE_ID").unwrap();
        let user_home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let environment = format!(
            "env -u CLAUDE_CONFIG_DIR HOME={}",
            shell_quote(user_home.to_str().unwrap())
        );
        (
            SessionAgent::Claude,
            id,
            user_home.join(".claude"),
            environment,
        )
    };
    let session = flowmux_state::session_history::list_sessions(agent, &home)
        .unwrap()
        .into_iter()
        .find(|s| s.id == source_id)
        .unwrap();
    assert!(
        session.cwd.starts_with("/tmp") || session.cwd.starts_with("/private/tmp"),
        "explicit provider source must belong to a disposable test project"
    );
    let socket = flowmux_config::paths::runtime_socket_for_pid(std::process::id());
    let handler = Arc::new(crate::ipc_handler::GuiHandler::new(
        flowmux_daemon::DaemonHandler::new(controller.store.clone()),
        controller.bridge.clone(),
    ));
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        flowmux_ipc::server::run(&server_socket, handler)
            .await
            .unwrap();
    });
    glib::future_with_timeout(Duration::from_secs(5), async {
        while !socket.exists() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    controller.activate_workspace(workspace).await;
    controller.focus_pane(pane);
    let terminal = controller
        .pane_registry
        .borrow()
        .active_terminal(pane)
        .unwrap()
        .clone();
    let source = controller
        .pane_registry
        .borrow()
        .active_surface(pane)
        .unwrap();
    let original_pid = terminal.pid.get();
    let original_widget = terminal.widget.clone();
    let extra = if agent == SessionAgent::Claude {
        " --tools '' --strict-mcp-config"
    } else {
        ""
    };
    terminal.widget.feed_child(
        format!(
            "cd {} && {} {}{}\n",
            shell_quote(session.cwd.to_str().unwrap()),
            environment,
            session.resume_command().unwrap(),
            extra,
        )
        .as_bytes(),
    );
    glib::future_with_timeout(Duration::from_secs(40), async {
        loop {
            controller.poll_agent_processes().await;
            controller.refresh_session_flow(true).await;
            if controller
                .pane_registry
                .borrow()
                .session_flow_forkable
                .contains_key(&source)
            {
                break;
            }
            glib::timeout_future(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "provider source identity/capability: {:?}",
            terminal.widget.text_format(vte::Format::Text)
        )
    });
    let key = session_key(agent, &home, &source_id).unwrap();
    assert_eq!(
        controller
            .pane_registry
            .borrow()
            .session_flow_forkable
            .get(&source),
        Some(&key)
    );
    let fork = native_fork_button(&terminal.widget);
    assert!(fork.is_sensitive());
    fork.emit_clicked();
    let child = glib::future_with_timeout(Duration::from_secs(40), async {
        loop {
            controller.poll_agent_processes().await;
            let db = FlowStore::open(&FlowStore::default_path().unwrap()).unwrap();
            let snapshot = db.snapshot().unwrap();
            if let Some((_, child)) = snapshot.lineage.edges().find(|(parent, _)| *parent == &key) {
                assert!(db.pending().unwrap().is_empty());
                break child.clone();
            }
            glib::timeout_future(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("provider fork edge before first input");
    assert_ne!(child, key);
    let persisted = flowmux_state::session_history::list_sessions(agent, &home)
        .unwrap()
        .iter()
        .any(|s| s.id == child.id);
    assert_eq!(
        persisted,
        agent == SessionAgent::OpenCode,
        "native child persistence contract"
    );
    controller.refresh_session_flow(true).await;
    while controller.flow.loading.get() {
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    let target = controller
        .flow_anchors()
        .await
        .into_iter()
        .find_map(|a| {
            a.target
                .focused
                .filter(|f| f.session_id.as_deref() == Some(&child.id))
        })
        .unwrap();
    controller.flow.panel.toggle(workspace);
    controller.focus_pane(pane);
    glib::future_with_timeout(Duration::from_secs(10), async {
        while !controller.flow.panel.try_click_native_node(&child) {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    glib::future_with_timeout(Duration::from_secs(5), async {
        while controller.focused_pane.get() != Some(target.pane) {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("live deferred-history node focuses its existing pane");
    assert_eq!(
        controller
            .pane_registry
            .borrow()
            .active_surface(target.pane),
        Some(target.surface)
    );
    assert_eq!(controller.pane_registry.borrow().terminals.len(), 2);
    let db = FlowStore::open(&FlowStore::default_path().unwrap()).unwrap();
    let family = db.snapshot().unwrap().lineage.project([&key]);
    assert_eq!(family.nodes().len(), 2);
    controller
        .flow
        .panel
        .assert_native_graph(workspace, &family);
    if let Ok(path) = std::env::var("FLOWMUX_SESSION_FLOW_CAPTURE") {
        // Let the force layout settle before capturing the actual Fit control.
        glib::timeout_future(Duration::from_secs(2)).await;
        let toolbar = controller.flow.panel.root.first_child().unwrap();
        let mut child = toolbar.first_child();
        let mut fit = None;
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Ok(button) = widget.downcast::<gtk::Button>() {
                if button.label().as_deref() == Some("Fit") {
                    fit = Some(button);
                    break;
                }
            }
        }
        fit.expect("Fit toolbar button").emit_clicked();
        glib::timeout_future(Duration::from_millis(100)).await;
        let paintable = gtk::WidgetPaintable::new(Some(&controller.flow.panel.root));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(
            &snapshot,
            controller.flow.panel.root.width() as f64,
            controller.flow.panel.root.height() as f64,
        );
        controller
            .window
            .renderer()
            .unwrap()
            .render_texture(snapshot.to_node().unwrap(), None)
            .save_to_png(path)
            .unwrap();
    }
    controller.store.close_pane(target.pane).await;
    controller
        .apply_close_pane_incremental_or_rerender(workspace, target.pane)
        .await;
    controller.refresh_session_flow(true).await;
    while controller.flow.loading.get() {
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    controller
        .flow
        .panel
        .assert_native_graph(workspace, &family);
    controller.focus_pane(pane);
    assert!(controller.flow.panel.try_click_native_node(&child));
    glib::future_with_timeout(Duration::from_secs(40), async {
        loop {
            controller.poll_agent_processes().await;
            if controller.flow_anchors().await.iter().any(|a| {
                a.target
                    .focused
                    .as_ref()
                    .is_some_and(|f| f.session_id.as_deref() == Some(&child.id))
            }) && db.pending().unwrap().is_empty()
            {
                break;
            }
            glib::timeout_future(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("Resume must retain the child ID");
    assert_eq!(controller.pane_registry.borrow().terminals.len(), 2);
    assert_eq!(db.snapshot().unwrap().lineage, family);

    if agent == SessionAgent::OpenCode {
        let resumed = controller
            .flow_anchors()
            .await
            .into_iter()
            .find_map(|a| {
                a.target
                    .focused
                    .filter(|f| f.session_id.as_deref() == Some(&child.id))
            })
            .unwrap();
        controller.focus_pane(resumed.pane);
        glib::future_with_timeout(Duration::from_secs(40), async {
            loop {
                controller.poll_agent_processes().await;
                controller.refresh_session_flow(true).await;
                if controller
                    .pane_registry
                    .borrow()
                    .session_flow_forkable
                    .contains_key(&resumed.surface)
                {
                    break;
                }
                glib::timeout_future(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("resumed OpenCode child must become forkable");
        let resumed_terminal = controller
            .pane_registry
            .borrow()
            .active_terminal(resumed.pane)
            .unwrap()
            .clone();
        let resumed_pid = resumed_terminal.pid.get();
        let resumed_widget = resumed_terminal.widget.clone();
        let fork = native_fork_button(&resumed_terminal.widget);
        assert!(fork.is_sensitive());
        fork.emit_clicked();
        let grandchild = glib::future_with_timeout(Duration::from_secs(40), async {
            loop {
                controller.poll_agent_processes().await;
                let snapshot = db.snapshot().unwrap();
                if let Some((_, target)) = snapshot
                    .lineage
                    .edges()
                    .find(|(parent, _)| *parent == &child)
                {
                    break target.clone();
                }
                glib::timeout_future(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("OpenCode child must be the native second fork's parent");
        assert_ne!(grandchild, key);
        assert_ne!(grandchild, child);
        controller.refresh_session_flow(true).await;
        while controller.flow.loading.get() {
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        let graph = db.snapshot().unwrap().lineage.project([&key]);
        assert_eq!(graph.nodes().len(), 3);
        assert_eq!(graph.edges().count(), 2);
        assert!(!graph
            .edges()
            .any(|(parent, target)| parent == &key && target == &grandchild));
        controller.flow.panel.assert_native_graph(workspace, &graph);
        assert_eq!(controller.pane_registry.borrow().terminals.len(), 3);
        assert_eq!(resumed_terminal.pid.get(), resumed_pid);
        assert_eq!(resumed_terminal.widget, resumed_widget);
        println!(
            "MACOS_SESSION_FLOW_OPENCODE_THREE_GENERATIONS_OK root={} child={} grandchild={}",
            key.id, child.id, grandchild.id
        );
    }
    assert_eq!(terminal.pid.get(), original_pid);
    assert_eq!(terminal.widget, original_widget);
    assert!(db.pending().unwrap().is_empty());
    println!(
        "{} source={} child={}",
        if agent == SessionAgent::Claude {
            "MACOS_SESSION_FLOW_CLAUDE_DEFERRED_OK"
        } else {
            "MACOS_SESSION_FLOW_OPENCODE_REAL_OK"
        },
        source_id,
        child.id
    );
    server.abort();
}

/// Opt-in provider contract test. Uses only the explicitly supplied disposable
/// history store; ordinary native CI never invokes a paid provider.
#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
pub(super) async fn check_real_codex(
    controller: &WindowController,
    workspace: WorkspaceId,
    pane: PaneId,
) {
    use vte::prelude::*;
    let home = PathBuf::from(
        std::env::var_os("FLOWMUX_SESSION_FLOW_REAL_HOME").expect("disposable Codex home"),
    );
    assert!(
        home.starts_with("/tmp") && home.join("config.toml").is_file(),
        "real-provider tests require a disposable /tmp store"
    );
    let source_id = std::env::var("FLOWMUX_SESSION_FLOW_REAL_ID").expect("native source ID");
    let cli = std::env::var("FLOWMUX_BUNDLED_CLI_PATH").expect("built helper");
    std::env::set_var("FLOWMUX_AGENT_TRACE", "1");
    let _logging = flowmux_config::diagnostics::init_logging("session-flow-test", "warn").unwrap();
    std::env::set_var("CODEX_HOME", &home);
    flowmux_cli::hook_install::install(flowmux_cli::hook_install::HookTarget::Codex, &cli).unwrap();
    flowmux_cli::hook_install::install_agent_shims().unwrap();
    // Capture native event input in this disposable profile for contract evidence.
    let hook_path = home.join("hooks.json");
    let mut hooks: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&hook_path).unwrap()).unwrap();
    for (event, groups) in hooks["hooks"].as_object_mut().unwrap() {
        for group in groups.as_array_mut().unwrap() {
            for hook in group["hooks"].as_array_mut().unwrap() {
                let command = hook["command"].as_str().unwrap();
                hook["command"] = serde_json::Value::String(format!(
                    "tee {} | {command}",
                    shell_quote(home.join(format!("event-{event}.json")).to_str().unwrap())
                ));
            }
        }
    }
    std::fs::write(&hook_path, serde_json::to_vec_pretty(&hooks).unwrap()).unwrap();
    controller.activate_workspace(workspace).await;
    controller.focus_pane(pane);
    let socket = flowmux_config::paths::runtime_socket_for_pid(std::process::id());
    let handler = Arc::new(crate::ipc_handler::GuiHandler::new(
        flowmux_daemon::DaemonHandler::new(controller.store.clone()),
        controller.bridge.clone(),
    ));
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        flowmux_ipc::server::run(&server_socket, handler)
            .await
            .unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    assert!(socket.exists());
    let terminal = controller
        .pane_registry
        .borrow()
        .active_terminal(pane)
        .unwrap()
        .clone();
    let source = controller
        .pane_registry
        .borrow()
        .active_surface(pane)
        .unwrap();
    let original_pid = terminal.pid.get();
    let original_widget = terminal.widget.clone();
    let source_session = flowmux_state::session_history::list_sessions(SessionAgent::Codex, &home)
        .unwrap()
        .into_iter()
        .find(|session| session.id == source_id)
        .unwrap();
    terminal.widget.feed_child(
        format!(
            "cd {} && env PATH={}:\"$PATH\" FLOWMUX_AGENT_TRACE=1 CODEX_HOME={} codex resume {}\n",
            shell_quote(source_session.cwd.to_str().unwrap()),
            shell_quote(
                flowmux_config::paths::agent_shim_dir()
                    .unwrap()
                    .to_str()
                    .unwrap()
            ),
            shell_quote(home.to_str().unwrap()),
            source_id
        )
        .as_bytes(),
    );
    let ready = glib::future_with_timeout(Duration::from_secs(35), async {
        let mut reviewed_test_hooks = false;
        let mut selected_test_hooks = false;
        loop {
            // Only this newly generated disposable profile is under test. It
            // contains no user hook entries or inherited trust decisions.
            let screen = terminal
                .widget
                .text_format(vte::Format::Text)
                .unwrap_or_default();
            if !reviewed_test_hooks
                && screen.contains("Hooks need review")
                && screen.contains("enter confirm")
                && screen.contains("2. Trust all and continue")
            {
                let hooks: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(home.join("hooks.json")).unwrap())
                        .unwrap();
                for groups in hooks["hooks"].as_object().unwrap().values() {
                    for group in groups.as_array().unwrap() {
                        for hook in group["hooks"].as_array().unwrap() {
                            let command = hook["command"].as_str().unwrap();
                            assert!(
                                command.contains(&cli) && command.contains("flowmux-hook"),
                                "unexpected hook in disposable profile"
                            );
                        }
                    }
                }
                if !selected_test_hooks && screen.contains("› 1. Review hooks") {
                    terminal.widget.feed_child(b"\x1b[B");
                    selected_test_hooks = true;
                    println!("CODEX_TEST_HOOKS_SELECTION_REQUESTED");
                } else if selected_test_hooks && screen.contains("› 2. Trust all and continue") {
                    terminal.widget.feed_child(b"\r");
                    reviewed_test_hooks = true;
                    println!("CODEX_TEST_HOOKS_CONFIRMED");
                }
            }
            controller.poll_agent_processes().await;
            if controller.flow_anchors().await.iter().any(|anchor| {
                anchor.target.focused.as_ref().is_some_and(|focused| {
                    focused.surface == source && focused.session_id.as_deref() == Some(&source_id)
                })
            }) {
                break;
            }
            glib::timeout_future(Duration::from_millis(250)).await;
        }
    })
    .await;
    if ready.is_err() {
        eprintln!(
            "SOURCE_PRESENCE={:?}",
            controller.store.located_agent_presence(source).await
        );
        let mut evidence = String::new();
        if let Some(logs) = flowmux_config::paths::logs_dir() {
            if let Ok(entries) = std::fs::read_dir(logs) {
                for entry in entries.flatten() {
                    if let Ok(text) = std::fs::read_to_string(entry.path()) {
                        evidence.push_str(&text);
                    }
                }
            }
        }
        std::fs::write(home.parent().unwrap().join("flowmux-trace.log"), evidence).unwrap();
    }
    assert!(
        ready.is_ok(),
        "native Codex source was not identified: {:?}",
        terminal.widget.text_format(vte::Format::Text)
    );
    println!("CODEX_SOURCE_READY");
    controller.focus_pane(pane);
    controller.refresh_session_flow(true).await;
    let ready = glib::future_with_timeout(Duration::from_secs(15), async {
        while !controller
            .pane_registry
            .borrow()
            .session_flow_forkable
            .contains_key(&source)
        {
            glib::timeout_future(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "native fork capability: {}",
        controller.flow.panel.status.text()
    );
    let key = session_key(SessionAgent::Codex, &home, &source_id).unwrap();
    if let Some(directory) = std::env::var_os("FLOWMUX_SESSION_FLOW_MULTI_GUI_DIR") {
        multi_gui::check(controller, workspace, pane, &key, &PathBuf::from(directory)).await;
        server.abort();
        return;
    }
    let previous_children: BTreeSet<_> = FlowStore::open(&FlowStore::default_path().unwrap())
        .unwrap()
        .snapshot()
        .unwrap()
        .lineage
        .edges()
        .filter(|(parent, _)| *parent == &key)
        .map(|(_, child)| child.id.clone())
        .collect();
    let crash_report = std::env::var_os("FLOWMUX_SESSION_FLOW_CRASH_REPORT").map(PathBuf::from);
    if let Some(path) = &crash_report {
        crash_recovery::prevent_publication(path);
    }
    let fork = native_fork_button(&terminal.widget);
    assert!(
        fork.is_sensitive(),
        "verified session has a disabled fork action"
    );
    fork.emit_clicked();
    glib::future_with_timeout(Duration::from_secs(10), async {
        while controller.pane_registry.borrow().terminals.len() < 2 {
            glib::timeout_future(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("context menu did not create the fork pane");
    let (child_pane, child_surface) = {
        let registry = controller.pane_registry.borrow();
        let (&surface, term) = registry
            .terminals
            .iter()
            .find(|(id, _)| **id != source)
            .expect("fork terminal");
        (term.id(), surface)
    };
    if let Some(path) = &crash_report {
        crash_recovery::await_crash(controller, &key, child_surface, path).await;
    }
    let child_id =
        glib::future_with_timeout(Duration::from_secs(40), async {
            loop {
                controller.poll_agent_processes().await;
                let snapshot = FlowStore::open(&FlowStore::default_path().unwrap())
                    .unwrap()
                    .snapshot()
                    .unwrap();
                if let Some((_, child)) = snapshot.lineage.edges().find(|(parent, child)| {
                    *parent == &key && !previous_children.contains(&child.id)
                }) {
                    break child.id.clone();
                }
                glib::timeout_future(Duration::from_millis(250)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let child = controller.pane_registry.borrow().terminals[&child_surface].clone();
            panic!(
                "native fork was not confirmed: {}; {:?}",
                controller.flow.panel.status.text(),
                child.widget.text_format(vte::Format::Text)
            )
        });
    assert_ne!(child_id, source_id);
    assert_eq!(terminal.pid.get(), original_pid);
    assert_eq!(terminal.widget, original_widget);
    controller.store.close_pane(child_pane).await;
    controller
        .apply_close_pane_incremental_or_rerender(workspace, child_pane)
        .await;
    controller.focus_pane(pane);
    controller.refresh_session_flow(true).await;
    while controller.flow.loading.get() {
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    let child_key = session_key(SessionAgent::Codex, &home, &child_id).unwrap();
    controller.flow.panel.toggle(workspace);
    glib::future_with_timeout(Duration::from_secs(15), async {
        while !controller.flow.panel.try_click_native_node(&child_key) {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Session Flow did not render an available child node");
    let resumed = glib::future_with_timeout(Duration::from_secs(35), async {
        loop {
            let anchors = controller.flow_anchors().await;
            if anchors.iter().any(|a| {
                a.target
                    .focused
                    .as_ref()
                    .and_then(|f| f.session_id.as_deref())
                    == Some(&child_id)
            }) {
                break;
            }
            controller.poll_agent_processes().await;
            glib::timeout_future(Duration::from_millis(250)).await;
        }
    })
    .await;
    assert!(
        resumed.is_ok(),
        "native resume did not retain child identity"
    );
    controller.refresh_session_flow(true).await;
    while controller.flow.loading.get() {
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    let resumed_target = controller
        .flow_anchors()
        .await
        .into_iter()
        .find_map(|anchor| {
            anchor
                .target
                .focused
                .filter(|focused| focused.session_id.as_deref() == Some(&child_id))
        })
        .unwrap();
    let resumed_pane = resumed_target.pane;
    controller.focus_pane(pane);
    assert!(controller.flow.panel.try_click_native_node(&child_key));
    glib::future_with_timeout(Duration::from_secs(5), async {
        while controller.focused_pane.get() != Some(resumed_pane) {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("selecting the open node did not focus its existing pane");
    assert_eq!(
        controller.pane_registry.borrow().terminals.len(),
        2,
        "selecting an open session duplicated it"
    );
    assert_eq!(terminal.pid.get(), original_pid);
    assert_eq!(terminal.widget, original_widget);
    let snapshot = FlowStore::open(&FlowStore::default_path().unwrap())
        .unwrap()
        .snapshot()
        .unwrap();
    assert_eq!(
        snapshot
            .lineage
            .edges()
            .filter(|(parent, _)| *parent == &key)
            .count(),
        previous_children.len() + 1,
        "resume created a fork edge"
    );
    let family = snapshot.lineage.project([&key]);
    controller
        .flow
        .panel
        .assert_native_graph(workspace, &family);
    let other_workspace = controller
        .store
        .create_workspace(
            Some("Related Codex session".into()),
            source_session.cwd.clone(),
        )
        .await;
    controller.render_workspace(
        &controller
            .store
            .get_workspace(other_workspace)
            .await
            .unwrap(),
    );
    let resumed_terminal =
        controller.pane_registry.borrow().terminals[&resumed_target.surface].clone();
    let resumed_pid = resumed_terminal.pid.get();
    controller
        .move_surface_to_workspace(resumed_pane, resumed_target.surface, other_workspace)
        .await
        .unwrap();
    controller.activate_workspace(workspace).await;
    controller.focus_pane(pane);
    controller.refresh_session_flow(false).await;
    controller
        .flow
        .panel
        .assert_native_graph(workspace, &family);
    let terminal_count = controller.pane_registry.borrow().terminals.len();
    assert!(controller.flow.panel.try_click_native_node(&child_key));
    glib::future_with_timeout(Duration::from_secs(10), async {
        while controller.store.active_workspace().await != Some(other_workspace)
            || controller.focused_pane.get() != Some(resumed_terminal.id())
            || controller
                .pane_registry
                .borrow()
                .active_surface(resumed_terminal.id())
                != Some(resumed_target.surface)
        {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("graph selection did not focus the child's exact workspace, pane, and tab");
    controller.refresh_session_flow(false).await;
    controller
        .flow
        .panel
        .assert_native_graph(other_workspace, &family);
    assert_eq!(controller.focused_pane.get(), Some(resumed_terminal.id()));
    assert_eq!(resumed_terminal.pid.get(), resumed_pid);
    assert_eq!(
        controller.pane_registry.borrow().terminals.len(),
        terminal_count
    );
    assert_eq!(terminal.pid.get(), original_pid);
    assert_eq!(terminal.widget, original_widget);
    println!("MACOS_SESSION_FLOW_SHARED_WORKSPACES_OK");
    if let Ok(seconds) = std::env::var("FLOWMUX_SESSION_FLOW_SOAK_SECONDS") {
        let seconds: u64 = seconds.parse().expect("soak duration must be seconds");
        assert!((1..=1800).contains(&seconds));
        let started = Instant::now();
        let duration = Duration::from_secs(seconds);
        let mut iteration = 0;
        while started.elapsed() < duration {
            let (target, target_pane, target_surface) = if iteration % 2 == 0 {
                (workspace, pane, source)
            } else {
                (
                    other_workspace,
                    resumed_terminal.id(),
                    resumed_target.surface,
                )
            };
            controller
                .activate_workspace_at(target, Some((target_pane, Some(target_surface))))
                .await;
            if !controller.flow.panel.root.is_visible() {
                controller.flow.panel.toggle(target);
            }
            controller.flow.panel.toggle(target);
            glib::timeout_future(Duration::from_millis(20)).await;
            controller.flow.panel.toggle(target);
            controller.refresh_session_flow(false).await;
            controller.flow.panel.assert_native_graph(target, &family);
            assert_eq!(
                controller
                    .pane_registry
                    .borrow()
                    .active_surface(target_pane),
                Some(target_surface)
            );
            assert_eq!(
                controller.pane_registry.borrow().terminals.len(),
                terminal_count
            );
            assert_eq!(terminal.pid.get(), original_pid);
            assert_eq!(resumed_terminal.pid.get(), resumed_pid);
            // A mapped, offscreen render measures the drawing call, not display/input latency.
            let paintable = gtk::WidgetPaintable::new(Some(&controller.flow.panel.root));
            let snapshot_started = Instant::now();
            let (node, snapshot_ms) = glib::future_with_timeout(Duration::from_secs(5), async {
                loop {
                    let drawing_started = Instant::now();
                    let drawing = gtk::Snapshot::new();
                    paintable.snapshot(
                        &drawing,
                        controller.flow.panel.root.width() as f64,
                        controller.flow.panel.root.height() as f64,
                    );
                    if let Some(node) = drawing.to_node() {
                        break (node, drawing_started.elapsed().as_secs_f64() * 1000.0);
                    }
                    glib::timeout_future(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "soak canvas was not ready: visible={} mapped={} size={}x{}",
                    controller.flow.panel.root.is_visible(),
                    controller.flow.panel.root.is_mapped(),
                    controller.flow.panel.root.width(),
                    controller.flow.panel.root.height()
                )
            });
            let snapshot_wait_ms = snapshot_started.elapsed().as_secs_f64() * 1000.0;
            let render_started = Instant::now();
            let texture = controller
                .window
                .renderer()
                .unwrap()
                .render_texture(&node, None);
            assert!(texture.width() > 0 && texture.height() > 0);
            let render_ms = snapshot_ms + render_started.elapsed().as_secs_f64() * 1000.0;
            drop((texture, node, paintable));
            let rss_kib = gtk::gio::spawn_blocking(|| {
                let output = std::process::Command::new("/bin/ps")
                    .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                    .output()
                    .unwrap();
                assert!(output.status.success());
                String::from_utf8(output.stdout)
                    .unwrap()
                    .trim()
                    .parse::<u64>()
                    .unwrap()
            })
            .await
            .unwrap();
            iteration += 1;
            println!(
                "SESSION_FLOW_SOAK_SAMPLE={}",
                serde_json::json!({
                    "iteration": iteration, "elapsed_seconds": started.elapsed().as_secs_f64(),
                    "rss_kib": rss_kib, "offscreen_render_ms": render_ms,
                    "snapshot_wait_ms": snapshot_wait_ms,
                    "terminals": terminal_count, "nodes": family.nodes().len()
                })
            );
            let remaining = duration.saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                glib::timeout_future(remaining.min(Duration::from_secs(10))).await;
            }
        }
        if seconds == 1800 {
            assert!(iteration >= 100, "too few workspace changes during soak");
        }
        println!("MACOS_SESSION_FLOW_SOAK_OK seconds={seconds} iterations={iteration}");
    }
    // Fork the resumed child in its new workspace: the new edge must name the
    // child, not the original root or the previously focused source pane.
    controller
        .activate_workspace_at(
            other_workspace,
            Some((resumed_terminal.id(), Some(resumed_target.surface))),
        )
        .await;
    controller.refresh_session_flow(true).await;
    glib::future_with_timeout(Duration::from_secs(15), async {
        while !controller
            .pane_registry
            .borrow()
            .session_flow_forkable
            .contains_key(&resumed_target.surface)
        {
            glib::timeout_future(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("resumed child did not become forkable");
    let fork = native_fork_button(&resumed_terminal.widget);
    assert!(fork.is_sensitive());
    fork.emit_clicked();
    let grandchild_key = glib::future_with_timeout(Duration::from_secs(40), async {
        loop {
            controller.poll_agent_processes().await;
            let snapshot = FlowStore::open(&FlowStore::default_path().unwrap())
                .unwrap()
                .snapshot()
                .unwrap();
            if let Some((_, grandchild)) = snapshot
                .lineage
                .edges()
                .find(|(parent, _)| *parent == &child_key)
            {
                break grandchild.clone();
            }
            glib::timeout_future(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "child refork was not confirmed: {}",
            controller.flow.panel.status.text()
        )
    });
    assert_ne!(grandchild_key, child_key);
    assert_ne!(grandchild_key, key);
    assert_eq!(terminal.pid.get(), original_pid);
    assert_eq!(resumed_terminal.pid.get(), resumed_pid);
    assert_eq!(
        controller.pane_registry.borrow().terminals.len(),
        terminal_count + 1
    );
    let lineage = FlowStore::open(&FlowStore::default_path().unwrap())
        .unwrap()
        .snapshot()
        .unwrap()
        .lineage;
    assert!(!lineage
        .edges()
        .any(|(parent, child)| parent == &key && child == &grandchild_key));
    assert_eq!(lineage.project([&key]), lineage.project([&grandchild_key]));
    println!(
        "MACOS_SESSION_FLOW_REFORK_OK source={source_id} child={child_id} grandchild={}",
        grandchild_key.id
    );
    println!("MACOS_SESSION_FLOW_CODEX_REAL_OK source={source_id} child={child_id}");
    server.abort();
}

impl WindowController {
    async fn focus_foreign_flow_session(
        &self,
        key: &SessionKey,
        live: &LiveSession,
    ) -> Result<(), String> {
        use flowmux_ipc::protocol::{Request, Response};
        let agent = SessionAgent::from_name(&key.provider).ok_or("Unknown session provider")?;
        let target = SessionTarget {
            agent,
            focused: Some(FocusedSession {
                pane: PaneId(live.pane),
                surface: SurfaceId(live.surface),
                root_pid: live.pid,
                process_start: None,
                session_id: Some(key.id.clone()),
            }),
        };
        let pid = live.pid;
        let (home, process_id) = gtk::gio::spawn_blocking(move || {
            let home = session_home(&target)?;
            let process_id = if agent == SessionAgent::Codex {
                codex_process_session(pid, &home.path).map_err(|e| e.to_string())?
            } else {
                None
            };
            Ok::<_, String>((home, process_id))
        })
        .await
        .map_err(|_| "Live session reader failed")??;
        if home.path.canonicalize().map_err(|e| e.to_string())? != key.home {
            return Err("Live session's native store changed; refresh before opening".into());
        }
        let action = async {
            let client = flowmux_ipc::client::Client::connect(&live.socket)
                .await
                .map_err(|e| e.to_string())?;
            match client
                .call(Request::AgentSurfaceResolve {
                    agent: key.provider.clone(),
                    session_id: key.id.clone(),
                    cwd: None,
                    session_start: false,
                })
                .await
                .map_err(|e| e.to_string())?
            {
                Response::AgentSurface {
                    pane,
                    surface,
                    session_id,
                } if pane.0 == live.pane
                    && surface.0 == live.surface
                    && session_id.as_deref() == Some(&key.id) => {}
                _ if process_id.as_deref() == Some(&key.id) => {}
                _ => return Err("Existing session identity changed; refresh Session Flow".into()),
            }
            for request in [
                Request::WorkspaceFocus {
                    workspace: WorkspaceId(live.workspace),
                },
                Request::SurfaceFocus {
                    pane: PaneId(live.pane),
                    surface: SurfaceId(live.surface),
                },
            ] {
                if !matches!(
                    client.call(request).await.map_err(|e| e.to_string())?,
                    Response::Ok
                ) {
                    return Err("Existing session could not be focused".into());
                }
            }
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(3), action)
            .await
            .map_err(|_| {
                "Existing session window did not answer; no duplicate was started".to_string()
            })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(not(target_os = "macos"), feature = "native-smoke"))]
    #[cfg_attr(not(target_os = "macos"), gtk::test)]
    pub(super) async fn hidden_panel_skips_history_loads_until_opened() {
        use flowmux_state::State;
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("flow".into()), std::env::temp_dir())
            .await;
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.SessionFlowGate")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let controller = WindowController::new(
            &app,
            store.clone(),
            Arc::new(ResolvedTheme::load()),
            bridge,
            gtk::CssProvider::new(),
            None,
        );
        store.set_active_workspace(Some(ws_id)).await;
        // The gate reads `is_visible`, which also needs the window to be shown.
        controller.window.present();
        let root = tempfile::tempdir().unwrap();
        let db = FlowStore::open(&root.path().join("flow.sqlite")).unwrap();
        *controller.flow.catalog.borrow_mut() = Some(Catalog {
            snapshot: db.snapshot().unwrap(),
            available: BTreeMap::new(),
            resumable: BTreeSet::new(),
            deferred_claude_forks: BTreeMap::new(),
            homes: BTreeMap::new(),
            bindings: HashMap::new(),
            forkable: BTreeSet::new(),
            views: BTreeMap::new(),
            live: BTreeMap::new(),
            warnings: Vec::new(),
        });
        assert!(!controller.flow.panel.root.is_visible());
        controller.refresh_session_flow(false).await;
        assert!(
            controller.flow.last_load.get().is_none(),
            "a hidden panel with a catalog must not scan session histories"
        );
        controller.render_workspace(&store.get_workspace(ws_id).await.unwrap());
        let (surface, terminal) = controller
            .pane_registry
            .borrow()
            .terminals
            .iter()
            .next()
            .map(|(surface, terminal)| (*surface, terminal.clone()))
            .unwrap();
        glib::future_with_timeout(Duration::from_secs(5), async {
            while terminal.pid.get().is_none() {
                glib::timeout_future(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("test terminal did not start");
        let mut presence =
            flowmux_core::AgentPresence::new("Claude", flowmux_core::AgentActivity::Idle, None);
        presence.session_id = Some("parent".into());
        store
            .set_agent_activity(surface, Some(presence.clone()))
            .await
            .unwrap();
        let key = session_key(SessionAgent::Claude, root.path(), "parent").unwrap();
        let path = root.path().join("parent.jsonl");
        std::fs::write(&path, "{}").unwrap();
        {
            let mut catalog = controller.flow.catalog.borrow_mut();
            let catalog = catalog.as_mut().unwrap();
            catalog.bindings.insert(surface, key.clone());
            catalog.forkable.insert(key.clone());
            catalog.available.insert(
                key.clone(),
                HistorySession {
                    agent: SessionAgent::Claude,
                    id: "parent".into(),
                    title: "parent".into(),
                    summary: String::new(),
                    cwd: root.path().into(),
                    modified: std::time::SystemTime::now(),
                    path,
                },
            );
        }
        *controller.flow.targets.borrow_mut() = controller.flow_anchors().await;
        assert_eq!(controller.flow.targets.borrow().len(), 1);
        controller.flow.panel.status.set_text("unrendered");
        controller.refresh_session_flow(false).await;
        assert!(
            controller.flow.last_load.get().is_none(),
            "complete hidden catalog was rescanned"
        );
        assert_eq!(controller.flow.panel.status.text(), "unrendered");
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .session_flow_forkable
                .get(&surface),
            Some(&key),
            "hidden panels must still update fork eligibility"
        );
        let anchors = controller.flow.targets.borrow().clone();
        controller.flow.panel.toggle(ws_id);
        controller.render_session_flow(&anchors).await;
        assert_ne!(controller.flow.panel.status.text(), "unrendered");
        let other = store
            .create_workspace(Some("closed".into()), std::env::temp_dir())
            .await;
        store.set_active_workspace(Some(other)).await;
        controller.render_session_flow(&anchors).await;
        assert!(!controller.flow.panel.root.is_visible());
        store.set_active_workspace(Some(ws_id)).await;
        controller.render_session_flow(&anchors).await;
        assert!(
            controller.flow.panel.root.is_visible(),
            "workspace switches must restore the saved open state"
        );
        controller.flow.panel.toggle(ws_id);
        presence.session_id = Some("replacement".into());
        store
            .set_agent_activity(surface, Some(presence))
            .await
            .unwrap();
        controller.refresh_session_flow(false).await;
        assert!(
            controller.flow.last_load.get().is_some(),
            "hidden session replacement did not reload"
        );
        glib::future_with_timeout(Duration::from_secs(5), async {
            while controller.flow.loading.get() {
                glib::timeout_future(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("catalog refresh did not finish");
        controller
            .dispatch_session_flow(FlowAction::ToggleActive)
            .await;
        assert!(controller.flow.panel.root.is_visible());
        assert!(
            controller.flow.last_load.get().is_some(),
            "opening the panel loads the catalog"
        );
        controller.window.destroy();
    }

    #[test]
    fn claude_live_fork_is_visible_before_history_is_written() {
        use flowmux_state::session_flow::{Operation, OperationKind};
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("claude");
        std::fs::create_dir_all(home.join("projects")).unwrap();
        let source = session_key(SessionAgent::Claude, &home, "parent").unwrap();
        let child = SessionKey {
            id: "child".into(),
            ..source.clone()
        };
        let operation = Operation {
            request: uuid::Uuid::new_v4(),
            owner: uuid::Uuid::new_v4(),
            owner_pid: std::process::id(),
            source: source.clone(),
            kind: OperationKind::Fork,
            target_surface: uuid::Uuid::new_v4(),
        };
        let live = LiveSession {
            owner: operation.owner,
            pid: std::process::id(),
            started: flowmux_procmon::process_start_time(std::process::id()),
            workspace: uuid::Uuid::new_v4(),
            pane: uuid::Uuid::new_v4(),
            surface: operation.target_surface,
            socket: root.path().join("test.sock"),
        };
        let mut db = FlowStore::open(&root.path().join("flow.sqlite")).unwrap();
        assert!(db.begin(&operation).unwrap());
        assert!(complete_observed_session(&mut db, &operation, &source, &live).is_err());
        let foreign_surface = LiveSession {
            surface: uuid::Uuid::new_v4(),
            ..live.clone()
        };
        assert!(complete_observed_session(&mut db, &operation, &child, &foreign_surface).is_err());
        assert!(db.snapshot().unwrap().lineage.is_empty());
        complete_observed_session(&mut db, &operation, &child, &live).unwrap();
        assert!(db.pending().unwrap().is_empty());
        let snapshot = db.snapshot().unwrap();
        assert_eq!(snapshot.lineage.project([&source]).nodes().len(), 2);
        assert!(
            !snapshot.records.contains_key(&child),
            "do not invent resumable history"
        );
        assert_eq!(
            db.live_sessions().unwrap().get(&child),
            Some(&vec![live.clone()])
        );
        assert!(
            flowmux_state::session_history::list_sessions(SessionAgent::Claude, &home)
                .unwrap()
                .is_empty()
        );
        assert!(db.is_deferred_claude_fork(&child).unwrap());
        assert!(!db.is_deferred_claude_fork(&source).unwrap());
        db.sync_live_sessions(live.owner, &[]).unwrap();
        let resume = Operation {
            request: uuid::Uuid::new_v4(),
            source: child.clone(),
            kind: OperationKind::Resume,
            target_surface: uuid::Uuid::new_v4(),
            ..operation
        };
        let resumed = LiveSession {
            surface: resume.target_surface,
            ..live
        };
        assert!(db.begin(&resume).unwrap());
        assert!(complete_observed_session(&mut db, &resume, &source, &resumed).is_err());
        complete_observed_session(&mut db, &resume, &child, &resumed).unwrap();
        assert_eq!(db.snapshot().unwrap().lineage, snapshot.lineage);
        assert!(db.pending().unwrap().is_empty());
    }

    #[test]
    fn missing_history_still_blocks_resume_and_other_provider_forks() {
        use flowmux_state::session_flow::{Operation, OperationKind};
        let root = tempfile::tempdir().unwrap();
        let mut db = FlowStore::open(&root.path().join("flow.sqlite")).unwrap();
        for (agent, kind) in [
            (SessionAgent::Claude, OperationKind::Resume),
            (SessionAgent::Codex, OperationKind::Fork),
            (SessionAgent::OpenCode, OperationKind::Fork),
        ] {
            let home = root.path().join(agent.name());
            std::fs::create_dir_all(&home).unwrap();
            let source = session_key(agent, &home, "parent").unwrap();
            let operation = Operation {
                request: uuid::Uuid::new_v4(),
                owner: uuid::Uuid::new_v4(),
                owner_pid: std::process::id(),
                source: source.clone(),
                kind,
                target_surface: uuid::Uuid::new_v4(),
            };
            let observed = SessionKey {
                id: if kind == OperationKind::Fork {
                    "child"
                } else {
                    "parent"
                }
                .into(),
                ..source
            };
            let live = LiveSession {
                owner: operation.owner,
                pid: std::process::id(),
                started: flowmux_procmon::process_start_time(std::process::id()),
                workspace: uuid::Uuid::new_v4(),
                pane: uuid::Uuid::new_v4(),
                surface: operation.target_surface,
                socket: root.path().join("test.sock"),
            };
            assert!(db.begin(&operation).unwrap());
            assert!(complete_observed_session(&mut db, &operation, &observed, &live).is_err());
            assert!(db.pending().unwrap().contains(&operation));
            assert!(db.snapshot().unwrap().lineage.is_empty());
        }
    }

    #[test]
    fn capability_probe_reads_stderr_and_rejects_failed_help() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("opencode");
        let home = SessionHome {
            path: root.path().into(),
            environment: [("PATH".into(), root.path().to_str().unwrap().into())].into(),
            arguments: Vec::new(),
        };
        for (body, expected) in [
            ("printf '%s' '--session --fork' >&2", (true, true)),
            ("printf '%s' '--session'", (true, false)),
            ("printf '%s' '--session --fork'; exit 1", (false, false)),
        ] {
            std::fs::write(&cli, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
            let capabilities = probe_agent(SessionAgent::OpenCode, &home);
            assert_eq!((capabilities.resume, capabilities.fork), expected);
            assert!(!capabilities.restore_claude_fork);
        }
    }
}
