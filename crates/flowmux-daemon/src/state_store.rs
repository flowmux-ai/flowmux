// SPDX-License-Identifier: GPL-3.0-or-later
//! In-memory state with debounced disk persistence.
//!
//! Every mutation goes through this store, which writes to
//! `$XDG_STATE_HOME/flowmux/state.json` after a short debounce so we
//! never block the event loop on fsync. State load is synchronous on
//! boot.
//!
//! Runtime-only agent evidence and transitions live in `agent_runtime`.
//! Cloned stores share that runtime alongside the authoritative state.

use flowmux_core::{
    collect_agent_bar_model, terminal_tab_title_for_cwd, AgentBarModel, CloseSurfaceOutcome,
    EditorSessionState, Pane, PaneContent, PaneId, PaneSurface, RemoveOutcome, SplitDirection,
    Surface, SurfaceId, SurfaceKind, TerminalScrollback, Workspace, WorkspaceId,
};
use flowmux_state::{ordered_workspace_ids, State, WindowLayout, WindowOwner};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};
use tracing::{error, info};

mod agent_runtime;
mod program_runtime;
pub use agent_runtime::{AgentLifecycleResult, CodexGraceSettlement, LocatedAgentPresence};
pub(crate) use agent_runtime::{AgentLifecycleRuntime, LifecycleTransition};

fn remote_cwd_for_pane(tree: &Pane, pane: PaneId) -> Option<String> {
    let content = tree.find_leaf_content(pane)?;
    match &content.active_surface()?.kind {
        SurfaceKind::SshTerminal { cwd, .. } => cwd.clone(),
        _ => match content {
            PaneContent::Tabs { surfaces, .. } => {
                surfaces
                    .iter()
                    .rev()
                    .find_map(|surface| match &surface.kind {
                        SurfaceKind::SshTerminal { cwd, .. } => cwd.clone(),
                        _ => None,
                    })
            }
            _ => None,
        },
    }
}

fn agent_view_in_state(
    state: &State,
    binding: flowmux_core::AgentViewBinding,
) -> Option<(WorkspaceId, PaneId, SurfaceId)> {
    for workspace in &state.workspaces {
        for root in &workspace.surfaces {
            let mut found = None;
            root.root_pane.for_each_leaf(|pane| {
                if let Some(PaneContent::Tabs { surfaces, .. }) =
                    root.root_pane.find_leaf_content(pane)
                {
                    if let Some(tab) = surfaces
                        .iter()
                        .find(|tab| tab.agent_binding.or(tab.shell_binding) == Some(binding))
                    {
                        found = Some((workspace.id, pane, tab.id));
                    }
                }
            });
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn can_move_between_panes(state: &State, src: PaneId, dst: PaneId) -> bool {
    let owner = |pane| {
        state.workspaces.iter().find(|ws| {
            ws.surfaces
                .iter()
                .any(|sf| sf.root_pane.find_leaf_content(pane).is_some())
        })
    };
    match (owner(src), owner(dst)) {
        (Some(a), Some(b)) => {
            a.id == b.id || (a.local_root().is_some() && b.local_root().is_some())
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CloseOutcome {
    /// One leaf removed; the surface still exists.
    PaneRemoved { workspace: WorkspaceId },
    /// The leaf was the last in its surface; the surface was removed.
    SurfaceRemoved { workspace: WorkspaceId },
    /// That was the last surface; the entire workspace was removed.
    WorkspaceRemoved { workspace: WorkspaceId },
}

/// Result of relocating a tab via [`StateStore::move_surface_to_pane`] /
/// [`StateStore::move_surface_to_workspace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveSurfaceOutcome {
    pub surface: SurfaceId,
    pub src_pane: PaneId,
    pub dst_pane: PaneId,
    /// Workspace the tab now lives in.
    pub dst_workspace: WorkspaceId,
    /// Workspace the tab came from.
    pub src_workspace: WorkspaceId,
    /// The source leaf emptied and was collapsed, so its pane no longer exists.
    pub src_pane_removed: bool,
    /// Collapsing the source removed its workspace entirely.
    pub src_workspace_removed: bool,
}

impl MoveSurfaceOutcome {
    pub fn changed_workspaces(&self) -> Vec<WorkspaceId> {
        if self.src_workspace == self.dst_workspace {
            vec![self.src_workspace]
        } else {
            vec![self.src_workspace, self.dst_workspace]
        }
    }

    pub fn changed_panes(&self) -> Vec<PaneId> {
        if self.src_pane == self.dst_pane {
            vec![self.src_pane]
        } else {
            vec![self.src_pane, self.dst_pane]
        }
    }

    pub fn changed_surfaces(&self) -> [SurfaceId; 1] {
        [self.surface]
    }
}

/// Result of [`StateStore::split_surface_into_pane`]: like
/// [`MoveSurfaceOutcome`] but also reports the freshly created sibling pane the
/// tab was placed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMoveOutcome {
    pub surface: SurfaceId,
    pub src_pane: PaneId,
    pub dst_pane: PaneId,
    /// The new sibling pane that now holds the moved tab.
    pub new_pane: PaneId,
    pub dst_workspace: WorkspaceId,
    pub src_workspace: WorkspaceId,
    pub src_pane_removed: bool,
    pub src_workspace_removed: bool,
}

impl SplitMoveOutcome {
    pub fn changed_workspaces(&self) -> Vec<WorkspaceId> {
        if self.src_workspace == self.dst_workspace {
            vec![self.src_workspace]
        } else {
            vec![self.src_workspace, self.dst_workspace]
        }
    }

    pub fn changed_panes(&self) -> Vec<PaneId> {
        let mut panes = vec![self.src_pane];
        if self.dst_pane != self.src_pane {
            panes.push(self.dst_pane);
        }
        if self.new_pane != self.src_pane && self.new_pane != self.dst_pane {
            panes.push(self.new_pane);
        }
        panes
    }

    pub fn changed_surfaces(&self) -> [SurfaceId; 1] {
        [self.surface]
    }
}

/// Remove the leaf pane `target` from an already-locked [`State`], collapsing
/// the enclosing split / surface / workspace as needed. Mirrors the body of
/// [`StateStore::close_pane`] but operates on a held lock so it can be reused
/// by the tab-move path. Returns `None` if `target` is not found.
fn remove_pane_leaf_locked(s: &mut State, target: PaneId) -> Option<CloseOutcome> {
    for ws_idx in 0..s.workspaces.len() {
        let mut surface_to_drop = None;
        for surf_idx in 0..s.workspaces[ws_idx].surfaces.len() {
            let surface = &mut s.workspaces[ws_idx].surfaces[surf_idx];
            let root = std::mem::replace(
                &mut surface.root_pane,
                Pane::Leaf {
                    id: PaneId::new(),
                    content: PaneContent::tabbed_terminal("Terminal", None),
                },
            );
            match root.remove_leaf(target) {
                RemoveOutcome::EntirelyRemoved => {
                    surface_to_drop = Some(surf_idx);
                    break;
                }
                RemoveOutcome::Replaced(new_root) => {
                    surface.root_pane = new_root;
                    return Some(CloseOutcome::PaneRemoved {
                        workspace: s.workspaces[ws_idx].id,
                    });
                }
                RemoveOutcome::NotFound(unchanged) => {
                    surface.root_pane = unchanged;
                }
            }
        }
        if let Some(idx) = surface_to_drop {
            s.workspaces[ws_idx].surfaces.remove(idx);
            let ws_id = s.workspaces[ws_idx].id;
            if s.workspaces[ws_idx].surfaces.is_empty() {
                s.workspaces.remove(ws_idx);
                s.workspace_order.retain(|id| *id != ws_id);
                if s.active_workspace == Some(ws_id) {
                    s.active_workspace = s.workspace_order.first().copied();
                }
                return Some(CloseOutcome::WorkspaceRemoved { workspace: ws_id });
            }
            return Some(CloseOutcome::SurfaceRemoved { workspace: ws_id });
        }
    }
    None
}

struct TakenPaneSurface {
    surface: PaneSurface,
    workspace: WorkspaceId,
    leaf_empty: bool,
}

/// Remove one tab from a pane while the state lock is already held. Keeping
/// this search in one helper makes move and split-move use the same active-tab
/// fix-up and source-workspace bookkeeping.
fn take_surface_locked(
    s: &mut State,
    pane: PaneId,
    surface: SurfaceId,
) -> Option<TakenPaneSurface> {
    for workspace in &mut s.workspaces {
        for workspace_surface in &mut workspace.surfaces {
            if let Some((surface, leaf_empty)) = workspace_surface
                .root_pane
                .take_surface_from_leaf(pane, surface)
            {
                return Some(TakenPaneSurface {
                    surface,
                    workspace: workspace.id,
                    leaf_empty,
                });
            }
        }
    }
    None
}

/// Collapse a source pane after its last tab moved away. The booleans match
/// the public move outcomes: pane removed, then workspace removed.
fn collapse_empty_source_locked(s: &mut State, pane: PaneId, leaf_empty: bool) -> (bool, bool) {
    if !leaf_empty {
        return (false, false);
    }
    match remove_pane_leaf_locked(s, pane) {
        Some(CloseOutcome::WorkspaceRemoved { .. }) => (true, true),
        Some(_) => (true, false),
        None => (false, false),
    }
}

#[derive(Debug, Clone, Copy)]
enum PersistenceMode {
    Full,
    Window(WindowOwner),
    Disabled,
}

async fn save_store_blocking(store: StateStore) -> Result<(usize, u64), flowmux_state::StateError> {
    tokio::task::spawn_blocking(move || store.save_current_state_blocking())
        .await
        .map_err(|err| {
            flowmux_state::StateError::Io(std::io::Error::other(format!(
                "state persistence worker failed: {err}"
            )))
        })?
}

fn collect_pane_surface_ids(pane: &Pane, target: Option<PaneId>, out: &mut Vec<SurfaceId>) {
    match pane {
        Pane::Leaf {
            id,
            content: PaneContent::Tabs { surfaces, .. },
        } if target.is_none_or(|target| target == *id) => {
            out.extend(surfaces.iter().map(|surface| surface.id));
        }
        Pane::Leaf { .. } => {}
        Pane::Split { first, second, .. } => {
            collect_pane_surface_ids(first, target, out);
            collect_pane_surface_ids(second, target, out);
        }
    }
}

fn workspace_pane_surface_ids(workspace: &Workspace) -> Vec<SurfaceId> {
    let mut ids = Vec::new();
    for surface in &workspace.surfaces {
        collect_pane_surface_ids(&surface.root_pane, None, &mut ids);
    }
    ids
}

fn state_pane_surface_ids(state: &State, pane: PaneId) -> Vec<SurfaceId> {
    let mut ids = Vec::new();
    for workspace in &state.workspaces {
        for surface in &workspace.surfaces {
            collect_pane_surface_ids(&surface.root_pane, Some(pane), &mut ids);
        }
    }
    ids
}

#[derive(Clone)]
pub struct StateStore {
    inner: Arc<Mutex<State>>,
    agents: Arc<agent_runtime::AgentRuntime>,
    dirty: Arc<Notify>,
    dirty_generation: Arc<AtomicU64>,
    persistence: PersistenceMode,
    save_lock: Arc<std::sync::Mutex<()>>,
}

const PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);
const PERSIST_MAX_DELAY: Duration = Duration::from_secs(2);
const PERSIST_RETRY_MIN: Duration = Duration::from_secs(1);
const PERSIST_RETRY_MAX: Duration = Duration::from_secs(60);

/// Delay before retrying a failed save: doubles per consecutive failure so a
/// full disk or rejected file does not re-parse and re-serialize the whole
/// state every second for the rest of the session.
fn persist_retry_delay(consecutive_failures: u32) -> Duration {
    PERSIST_RETRY_MIN
        .saturating_mul(1u32 << consecutive_failures.min(6))
        .min(PERSIST_RETRY_MAX)
}

impl StateStore {
    /// Construct from inside a tokio runtime context. Spawns the
    /// persistence loop on the current runtime.
    pub fn new(initial: State) -> Self {
        let mut initial = initial;
        let normalized = normalize_state(&mut initial);
        let store = Self {
            inner: Arc::new(Mutex::new(initial)),
            agents: Arc::new(agent_runtime::AgentRuntime::default()),
            dirty: Arc::new(Notify::new()),
            dirty_generation: Arc::new(AtomicU64::new(0)),
            save_lock: Arc::new(std::sync::Mutex::new(())),
            persistence: PersistenceMode::Full,
        };
        let bg = store.clone();
        tokio::spawn(async move { bg.persist_loop().await });
        if normalized {
            store.mark_dirty();
        }
        store
    }

    /// Construct without entering a tokio context. Caller must spawn
    /// [`StateStore::persist_loop`] on the runtime themselves. Useful
    /// from the GTK main thread before the runtime is fully wired.
    pub fn new_lazy(initial: State) -> Self {
        let mut initial = initial;
        let normalized = normalize_state(&mut initial);
        let store = Self {
            inner: Arc::new(Mutex::new(initial)),
            agents: Arc::new(agent_runtime::AgentRuntime::default()),
            dirty: Arc::new(Notify::new()),
            dirty_generation: Arc::new(AtomicU64::new(0)),
            save_lock: Arc::new(std::sync::Mutex::new(())),
            persistence: PersistenceMode::Full,
        };
        if normalized {
            store.mark_dirty();
        }
        store
    }

    /// Construct a store with disk persistence disabled. Used when GUI startup
    /// cannot claim persistent state, and by tests that must not write to disk.
    pub fn new_lazy_ephemeral(initial: State) -> Self {
        let mut initial = initial;
        // Still normalize so any in-memory invariants the daemon
        // depends on hold, but do not flip the dirty bit — there is
        // nobody to flush to.
        let _ = normalize_state(&mut initial);
        Self {
            inner: Arc::new(Mutex::new(initial)),
            agents: Arc::new(agent_runtime::AgentRuntime::default()),
            dirty: Arc::new(Notify::new()),
            dirty_generation: Arc::new(AtomicU64::new(0)),
            save_lock: Arc::new(std::sync::Mutex::new(())),
            persistence: PersistenceMode::Disabled,
        }
    }

    /// Construct a GUI-window store whose writes are merged into the shared
    /// state file under this window's ownership record.
    pub fn new_lazy_window(initial: State, owner: WindowOwner) -> Self {
        let mut initial = initial;
        let normalized = normalize_state(&mut initial);
        let store = Self {
            inner: Arc::new(Mutex::new(initial)),
            agents: Arc::new(agent_runtime::AgentRuntime::default()),
            dirty: Arc::new(Notify::new()),
            dirty_generation: Arc::new(AtomicU64::new(0)),
            save_lock: Arc::new(std::sync::Mutex::new(())),
            persistence: PersistenceMode::Window(owner),
        };
        if normalized {
            store.mark_dirty();
        }
        store
    }

    /// True when this store is allowed to write to `state.json`.
    pub fn persist_enabled(&self) -> bool {
        !matches!(self.persistence, PersistenceMode::Disabled)
    }

    /// Spawn the persist loop on `handle`. Pair with [`Self::new_lazy`].
    pub fn spawn_persist(&self, handle: &tokio::runtime::Handle) {
        let bg = self.clone();
        handle.spawn(async move { bg.persist_loop().await });
    }

    pub async fn snapshot(&self) -> State {
        self.inner.lock().await.clone()
    }

    /// Build the complete Agents UI model while holding the state lock, cloning
    /// only the small fields rendered by the bar/panel. Persisted terminal
    /// scrollback never leaves the store through this path.
    pub async fn agent_bar_model(&self) -> AgentBarModel {
        let s = self.inner.lock().await;
        let ordered_ids = ordered_workspace_ids(&s);
        let workspaces = ordered_ids
            .iter()
            .filter_map(|id| s.workspaces.iter().find(|workspace| workspace.id == *id));
        collect_agent_bar_model(workspaces)
    }

    pub async fn list_workspaces(&self) -> Vec<WorkspaceId> {
        let s = self.inner.lock().await;
        ordered_workspace_ids(&s)
    }

    /// Return the active workspace id without cloning the persisted state.
    pub async fn active_workspace(&self) -> Option<WorkspaceId> {
        self.inner.lock().await.active_workspace
    }

    /// Small workspace-navigation snapshot used by next/previous/number
    /// shortcuts. Terminal history and workspace metadata stay in the store.
    pub async fn workspace_order_and_active(&self) -> (Vec<WorkspaceId>, Option<WorkspaceId>) {
        let s = self.inner.lock().await;
        (ordered_workspace_ids(&s), s.active_workspace)
    }

    /// Clone workspace models in the same order shown in the sidebar, omitting
    /// terminal replay buffers that are not part of IPC tree responses. This
    /// avoids copying up to 256 KiB per terminal for every layout query.
    pub async fn ordered_workspaces(&self) -> Vec<Workspace> {
        let s = self.inner.lock().await;
        let by_id = s
            .workspaces
            .iter()
            .map(|workspace| (workspace.id, workspace))
            .collect::<HashMap<_, _>>();
        ordered_workspace_ids(&s)
            .into_iter()
            .filter_map(|id| {
                by_id
                    .get(&id)
                    .map(|workspace| workspace.clone_without_scrollback())
            })
            .collect()
    }

    pub async fn create_workspace(
        &self,
        name: Option<String>,
        root: std::path::PathBuf,
    ) -> WorkspaceId {
        self.create_workspace_kind(name, root, false).await
    }

    pub async fn create_workspace_kind(
        &self,
        name: Option<String>,
        root: std::path::PathBuf,
        team: bool,
    ) -> WorkspaceId {
        let tab =
            PaneSurface::terminal(terminal_tab_title_for_cwd(Some(&root)), Some(root.clone()));
        self.create_workspace_with_tab(name, root, team, tab)
            .await
            .0
    }

    /// Create a local workspace whose only tab is a chat with `agent` in `cwd`.
    pub async fn create_chat_workspace(
        &self,
        agent: String,
        cwd: std::path::PathBuf,
    ) -> (WorkspaceId, PaneId, SurfaceId) {
        let tab = PaneSurface::chat(agent, cwd.clone());
        self.create_workspace_with_tab(None, cwd, false, tab).await
    }

    async fn create_workspace_with_tab(
        &self,
        name: Option<String>,
        root: std::path::PathBuf,
        team: bool,
        tab: PaneSurface,
    ) -> (WorkspaceId, PaneId, SurfaceId) {
        let id = WorkspaceId::new();
        let surface_id = SurfaceId::new();
        let pane_id = PaneId::new();
        let tab_id = tab.id;
        // Even if caller supplies a name, treat it as the automatic value (`name`).
        // cmux semantics: customTitle is filled only after an explicit user
        // rename, and new workspaces always start with None in automatic mode.
        let auto_name = name.unwrap_or_else(|| {
            root.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("workspace")
                .to_string()
        });
        let mut s = self.inner.lock().await;
        // Pick a palette color that other workspaces are not already wearing,
        // so sidebar color bars stay distinct; the UUID seeds the random choice
        // among the least-used colors.
        let used: Vec<String> = s
            .workspaces
            .iter()
            .filter_map(|w| w.color.clone())
            .collect();
        let color = flowmux_core::pick_workspace_color(&used, id.0.as_u128());
        let ws = Workspace {
            id,
            name: auto_name,
            custom_title: None,
            location: if team {
                flowmux_core::WorkspaceLocation::Team {
                    root_dir: root.clone(),
                }
            } else {
                flowmux_core::WorkspaceLocation::Local {
                    root_dir: root.clone(),
                }
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: surface_id,
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: Some(root.clone()),
                },
                title: "main".into(),
                root_pane: Pane::Leaf {
                    id: pane_id,
                    content: PaneContent::Tabs {
                        active: tab_id,
                        surfaces: vec![tab],
                    },
                },
            }],
            color: Some(color),
        };
        s.workspaces.push(ws);
        s.workspace_order.push(id);
        if s.active_workspace.is_none() {
            s.active_workspace = Some(id);
        }
        drop(s);
        self.mark_dirty();
        (id, pane_id, tab_id)
    }

    /// Inspect `root` in the background and record its Git info when it is a repository.
    pub fn spawn_git_refresh(&self, workspace: WorkspaceId, root: std::path::PathBuf) {
        let store = self.clone();
        tokio::spawn(async move {
            if let Ok(Some(info)) = flowmux_vcs::inspect(&root).await {
                store.replace_git_info(workspace, Some(info)).await;
            }
        });
    }

    pub async fn replace_git_info(
        &self,
        workspace: WorkspaceId,
        info: Option<flowmux_core::GitInfo>,
    ) {
        let mut s = self.inner.lock().await;
        if let Some(w) = s.workspaces.iter_mut().find(|w| w.id == workspace) {
            if w.ssh_config().is_some() {
                return;
            }
            w.git = info;
        }
        drop(s);
        self.mark_dirty();
    }

    pub async fn create_ssh_workspace(
        &self,
        name: Option<String>,
        config: flowmux_core::SshWorkspaceConfig,
    ) -> Result<WorkspaceId, String> {
        config.validate()?;
        let tab = config.terminal(None);
        let id = WorkspaceId::new();
        let mut s = self.inner.lock().await;
        let ws = Workspace {
            id,
            name: name.unwrap_or_else(|| config.target.destination()),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Ssh { config },
            git: None,
            listening_ports: Vec::new(),
            color: None,
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: tab.kind.clone(),
                title: "SSH".into(),
                root_pane: Pane::Leaf {
                    id: PaneId::new(),
                    content: PaneContent::Tabs {
                        active: tab.id,
                        surfaces: vec![tab],
                    },
                },
            }],
        };
        s.workspaces.push(ws);
        s.workspace_order.push(id);
        drop(s);
        self.mark_dirty();
        Ok(id)
    }

    pub async fn set_ssh_forwards(
        &self,
        workspace: WorkspaceId,
        forwards: Vec<flowmux_core::SshForwardSpec>,
    ) -> Result<(), String> {
        let mut ids = HashSet::new();
        for forward in &forwards {
            forward.validate()?;
            if !ids.insert(forward.id) {
                return Err("Duplicate SSH forward ID".into());
            }
        }
        let mut state = self.inner.lock().await;
        let workspace = state
            .workspaces
            .iter_mut()
            .find(|ws| ws.id == workspace)
            .ok_or("Workspace not found")?;
        let flowmux_core::WorkspaceLocation::Ssh { config } = &mut workspace.location else {
            return Err("Workspace is not SSH".into());
        };
        if config.forwards == forwards {
            return Ok(());
        }
        config.forwards = forwards;
        drop(state);
        self.mark_dirty();
        Ok(())
    }

    pub async fn set_ssh_cwd(
        &self,
        pane: PaneId,
        surface: SurfaceId,
        cwd: String,
    ) -> Option<WorkspaceId> {
        flowmux_core::ssh::validate_remote_cwd(Some(&cwd)).ok()?;
        fn update(tree: &mut Pane, pane: PaneId, surface: SurfaceId, cwd: &str) -> bool {
            match tree {
                Pane::Split { first, second, .. } => {
                    update(first, pane, surface, cwd) || update(second, pane, surface, cwd)
                }
                Pane::Leaf {
                    id,
                    content: PaneContent::Tabs { surfaces, .. },
                } if *id == pane => {
                    let Some(tab) = surfaces.iter_mut().find(|tab| tab.id == surface) else {
                        return false;
                    };
                    let SurfaceKind::SshTerminal { cwd: current, .. } = &mut tab.kind else {
                        return false;
                    };
                    if current.as_deref() == Some(cwd) {
                        return false;
                    }
                    *current = Some(cwd.into());
                    true
                }
                _ => false,
            }
        }
        let mut state = self.inner.lock().await;
        for workspace in state
            .workspaces
            .iter_mut()
            .filter(|ws| ws.ssh_config().is_some())
        {
            if workspace
                .surfaces
                .iter_mut()
                .any(|root| update(&mut root.root_pane, pane, surface, &cwd))
            {
                let id = workspace.id;
                drop(state);
                self.mark_dirty();
                return Some(id);
            }
        }
        None
    }

    /// Execution ownership cannot migrate with a widget to another workspace.
    pub async fn can_move_between_panes(&self, src: PaneId, dst: PaneId) -> bool {
        let state = self.inner.lock().await;
        can_move_between_panes(&state, src, dst)
    }

    /// Split a target leaf and replace the new sibling with a
    /// browser pane carrying `url`. Used by `flowmux browser open` to
    /// drop a webview next to a terminal without touching the
    /// terminal's content. The new pane uses the tabbed-browser
    /// content shape so it slots into the pane-local surface-tab
    /// bar like any other browser pane.
    pub async fn split_pane_with_browser(
        &self,
        target: PaneId,
        direction: SplitDirection,
        url: String,
    ) -> Option<(WorkspaceId, PaneId)> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if let Some(new_id) = surface.root_pane.split_leaf(
                    target,
                    direction,
                    0.5,
                    PaneContent::tabbed_browser("Browser", url.clone()),
                ) {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, new_id));
                }
            }
        }
        None
    }

    /// Find the pane in any workspace and split it. Returns the new
    /// pane's id and the workspace it lives in so the GUI can rebuild
    /// the affected widget tree.
    pub async fn split_pane(
        &self,
        target: PaneId,
        direction: SplitDirection,
    ) -> Option<(WorkspaceId, PaneId)> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            let location = ws.location.clone();
            for surface in ws.surfaces.iter_mut() {
                let cwd = surface
                    .root_pane
                    .terminal_surface_cwd(target)
                    .or_else(|| location.local_root().map(Path::to_path_buf));
                let title = terminal_tab_title_for_cwd(cwd.as_deref());
                let content = if let Some(config) = location.ssh() {
                    let tab = config.terminal(remote_cwd_for_pane(&surface.root_pane, target));
                    PaneContent::Tabs {
                        active: tab.id,
                        surfaces: vec![tab],
                    }
                } else {
                    PaneContent::tabbed_terminal(title, cwd)
                };
                if let Some(new_id) = surface
                    .root_pane
                    .split_leaf(target, direction, 0.5, content)
                {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, new_id));
                }
            }
        }
        None
    }

    /// Split a still-current local terminal for a native session operation.
    /// The caller reserves the new surface ID before this atomic layout change.
    pub async fn split_session_pane(
        &self,
        target: PaneId,
        expected_surface: SurfaceId,
        expected_session: Option<&str>,
        new_surface: SurfaceId,
        cwd: std::path::PathBuf,
        binding: Option<flowmux_core::AgentViewBinding>,
    ) -> Result<(WorkspaceId, PaneId), String> {
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err("Session project directory is unavailable".into());
        }
        let mut state = self.inner.lock().await;
        for workspace in &mut state.workspaces {
            if workspace.location.ssh().is_some() {
                continue;
            }
            for surface in &mut workspace.surfaces {
                let Some(source) = surface.root_pane.find_surface_ref(target, expected_surface)
                else {
                    continue;
                };
                if !matches!(source.kind, SurfaceKind::Terminal { .. })
                    || surface.root_pane.active_surface_id(target) != Some(expected_surface)
                {
                    return Err("Session Flow source terminal changed".into());
                }
                if let Some(expected) = expected_session {
                    if !source.agent.as_ref().is_some_and(|p| {
                        p.session_id.as_deref() == Some(expected)
                            && matches!(
                                p.status,
                                flowmux_core::AgentStatus::Idle | flowmux_core::AgentStatus::Done
                            )
                    }) {
                        return Err("Fork source is no longer the same idle session".into());
                    }
                }
                let mut tab = flowmux_core::PaneSurface::terminal(
                    terminal_tab_title_for_cwd(Some(&cwd)),
                    Some(cwd),
                );
                tab.id = new_surface;
                tab.agent_binding = binding;
                let content = PaneContent::Tabs {
                    active: new_surface,
                    surfaces: vec![tab],
                };
                let pane = surface
                    .root_pane
                    .split_leaf(target, SplitDirection::Vertical, 0.5, content)
                    .ok_or("Cannot split session source")?;
                let id = workspace.id;
                drop(state);
                self.mark_dirty();
                return Ok((id, pane));
            }
        }
        Err("Session Flow source terminal is no longer available".into())
    }

    /// Team workers start in the split's sole terminal tab; check the type under the same lock.
    pub async fn spawn_team_worker(
        &self,
        target: PaneId,
        cwd: std::path::PathBuf,
        shell: String,
        role: String,
    ) -> Result<(WorkspaceId, PaneId, SurfaceId), String> {
        if !cwd.is_absolute() || !cwd.is_dir() || role.trim().is_empty() {
            return Err("Team worker needs an absolute directory and a role".into());
        }
        let mut state = self.inner.lock().await;
        for ws in state.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface.root_pane.find_leaf_content(target).is_none() {
                    continue;
                }
                if !matches!(ws.location, flowmux_core::WorkspaceLocation::Team { .. }) {
                    return Err(
                        "Flowmux team requires a Team workspace. Use New Team Workspace.".into(),
                    );
                }
                let mut tab = flowmux_core::PaneSurface::terminal(role, Some(cwd.clone()));
                tab.title_locked = true;
                tab.kind = SurfaceKind::Terminal {
                    shell: Some(shell),
                    cwd: Some(cwd),
                };
                let id = tab.id;
                let content = PaneContent::Tabs {
                    active: id,
                    surfaces: vec![tab],
                };
                let pane = surface
                    .root_pane
                    .split_leaf(target, SplitDirection::Vertical, 0.5, content)
                    .ok_or("Could not split the source pane")?;
                let workspace = ws.id;
                drop(state);
                self.mark_dirty();
                return Ok((workspace, pane, id));
            }
        }
        Err(format!("pane not found: {target}"))
    }

    /// Remove the leaf pane and collapse its split. Returns the
    /// workspace it lived in. If the workspace's last surface becomes
    /// empty as a result, the surface is dropped; if the workspace's
    /// last surface is dropped, the workspace itself is removed too.
    /// Returns `None` if the pane wasn't found.
    pub async fn close_pane(&self, target: PaneId) -> Option<CloseOutcome> {
        let mut s = self.inner.lock().await;
        let closed_surfaces = state_pane_surface_ids(&s, target);
        let outcome = remove_pane_leaf_locked(&mut s, target);
        drop(s);
        if outcome.is_some() {
            self.forget_cleared_agent_surfaces(&closed_surfaces).await;
            self.mark_dirty();
        }
        outcome
    }

    /// Relocate the tab `surface_id` out of `src_pane` and into a brand-new
    /// sibling pane created by splitting `dst_pane` in `direction`. The moved
    /// tab becomes the new pane's only tab. If the source leaf empties it is
    /// collapsed. Returns `None` (state unchanged) if the surface or
    /// destination pane cannot be found, or if the pane's only tab is being
    /// split back into that same pane.
    pub async fn split_surface_into_pane(
        &self,
        src_pane: PaneId,
        surface_id: SurfaceId,
        dst_pane: PaneId,
        direction: SplitDirection,
    ) -> Option<SplitMoveOutcome> {
        let mut s = self.inner.lock().await;
        if !can_move_between_panes(&s, src_pane, dst_pane) {
            return None;
        }

        // Splitting the only tab back into its own pane would create a split and
        // immediately collapse the now-empty original leaf, so the returned pane
        // would not actually have the new sibling relationship callers expect.
        if src_pane == dst_pane
            && s.workspaces.iter().any(|ws| {
                ws.surfaces.iter().any(|sf| {
                    matches!(
                        sf.root_pane.find_leaf_content(src_pane),
                        Some(PaneContent::Tabs { surfaces, .. })
                            if surfaces.len() == 1 && surfaces[0].id == surface_id
                    )
                })
            })
        {
            return None;
        }

        // Capture the exact destination while holding the store lock. Taking a
        // tab mutates only a pane tree, so these vector indexes remain stable
        // until the destination split is complete.
        let (dst_ws_idx, dst_surface_idx) =
            s.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
                ws.surfaces
                    .iter()
                    .position(|sf| sf.root_pane.find_leaf_content(dst_pane).is_some())
                    .map(|surface_idx| (ws_idx, surface_idx))
            })?;

        let taken = take_surface_locked(&mut s, src_pane, surface_id)?;
        let src_workspace = taken.workspace;

        // Split the prevalidated destination, placing the moved tab in the new
        // sibling. There is no second tree search or pending payload state that
        // can diverge after the source mutation.
        let dst_workspace = s.workspaces[dst_ws_idx].id;
        let content = PaneContent::Tabs {
            active: taken.surface.id,
            surfaces: vec![taken.surface],
        };
        let Some(new_pane) = s.workspaces[dst_ws_idx].surfaces[dst_surface_idx]
            .root_pane
            .split_leaf(dst_pane, direction, 0.5, content)
        else {
            error!(pane = %dst_pane, "split_surface_into_pane: verified destination rejected split");
            return None;
        };

        let (src_pane_removed, src_workspace_removed) =
            collapse_empty_source_locked(&mut s, src_pane, taken.leaf_empty);

        drop(s);
        self.mark_dirty();
        Some(SplitMoveOutcome {
            surface: surface_id,
            src_pane,
            dst_pane,
            new_pane,
            dst_workspace,
            src_workspace,
            src_pane_removed,
            src_workspace_removed,
        })
    }

    /// Insert a surface imported from another window/process into `dst_pane`.
    /// The surface gets a fresh id in this store; terminal/browser live widget
    /// state is rebuilt by the GUI from the model.
    pub async fn import_surface_to_pane(
        &self,
        dst_pane: PaneId,
        mut surface: PaneSurface,
        target_index: usize,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        if matches!(surface.kind, SurfaceKind::SshTerminal { .. }) {
            return None;
        }
        surface.id = SurfaceId::new();
        surface.agent = None;
        let surface_id = surface.id;

        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            for sf in ws.surfaces.iter_mut() {
                if sf.root_pane.find_leaf_content(dst_pane).is_some() {
                    if ws.location.ssh().is_some() {
                        return None;
                    }
                    sf.root_pane
                        .insert_surface_into_leaf(dst_pane, surface, target_index)?;
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, surface_id));
                }
            }
        }

        None
    }

    /// Split `dst_pane` and place a surface imported from another
    /// window/process into the new sibling pane.
    pub async fn split_imported_surface_into_pane(
        &self,
        dst_pane: PaneId,
        mut surface: PaneSurface,
        direction: SplitDirection,
    ) -> Option<(WorkspaceId, PaneId, SurfaceId)> {
        if matches!(surface.kind, SurfaceKind::SshTerminal { .. }) {
            return None;
        }
        surface.id = SurfaceId::new();
        surface.agent = None;
        let surface_id = surface.id;
        let content = PaneContent::Tabs {
            active: surface_id,
            surfaces: vec![surface],
        };

        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            for sf in ws.surfaces.iter_mut() {
                if sf.root_pane.find_leaf_content(dst_pane).is_some() {
                    if ws.location.ssh().is_some() {
                        return None;
                    }
                    let new_pane = sf.root_pane.split_leaf(dst_pane, direction, 0.5, content)?;
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, new_pane, surface_id));
                }
            }
        }

        None
    }

    /// Return the workspace that owns leaf pane `target`, if any.
    pub async fn workspace_of_pane(&self, target: PaneId) -> Option<WorkspaceId> {
        self.workspace_for_pane(target).await
    }

    /// Relocate the tab `surface_id` out of leaf `src_pane` and into leaf
    /// `dst_pane` at `target_index` (clamped to the end). Works whether the
    /// destination is in the same workspace or a different one. If the source
    /// leaf empties it is collapsed like a pane close. Returns `None` if the
    /// surface or a tab-capable destination pane cannot be found, or a
    /// same-pane move is already at `target_index` (the state is left unchanged
    /// in those cases).
    pub async fn move_surface_to_pane(
        &self,
        src_pane: PaneId,
        surface_id: SurfaceId,
        dst_pane: PaneId,
        target_index: usize,
    ) -> Option<MoveSurfaceOutcome> {
        let mut s = self.inner.lock().await;
        if !can_move_between_panes(&s, src_pane, dst_pane) {
            return None;
        }

        // Treat a same-pane move as a reorder so moving its only tab cannot
        // collapse the pane while the tab is temporarily removed.
        if src_pane == dst_pane {
            for ws in s.workspaces.iter_mut() {
                for sf in ws.surfaces.iter_mut() {
                    if sf
                        .root_pane
                        .find_surface_ref(src_pane, surface_id)
                        .is_some()
                    {
                        let changed = sf.root_pane.reorder_surface_in_leaf(
                            src_pane,
                            surface_id,
                            target_index,
                        );
                        if !changed {
                            return None;
                        }
                        let workspace = ws.id;
                        drop(s);
                        self.mark_dirty();
                        return Some(MoveSurfaceOutcome {
                            surface: surface_id,
                            src_pane,
                            dst_pane,
                            dst_workspace: workspace,
                            src_workspace: workspace,
                            src_pane_removed: false,
                            src_workspace_removed: false,
                        });
                    }
                }
            }
            return None;
        }

        // Destination must exist before we disturb the source, so a missing
        // target is a clean no-op rather than a lost tab.
        let (dst_ws_idx, dst_surface_idx) =
            s.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
                ws.surfaces
                    .iter()
                    .position(|sf| {
                        matches!(
                            sf.root_pane.find_leaf_content(dst_pane),
                            Some(PaneContent::Tabs { .. })
                        )
                    })
                    .map(|surface_idx| (ws_idx, surface_idx))
            })?;

        let taken = take_surface_locked(&mut s, src_pane, surface_id)?;
        let src_workspace = taken.workspace;

        // Insert into the destination validated before removing the source tab.
        let dst_workspace = s.workspaces[dst_ws_idx].id;
        if s.workspaces[dst_ws_idx].surfaces[dst_surface_idx]
            .root_pane
            .insert_surface_into_leaf(dst_pane, taken.surface, target_index)
            .is_none()
        {
            error!(pane = %dst_pane, "move_surface_to_pane: verified destination rejected insert");
            return None;
        }

        let (src_pane_removed, src_workspace_removed) =
            collapse_empty_source_locked(&mut s, src_pane, taken.leaf_empty);

        drop(s);
        self.mark_dirty();
        Some(MoveSurfaceOutcome {
            surface: surface_id,
            src_pane,
            dst_pane,
            dst_workspace,
            src_workspace,
            src_pane_removed,
            src_workspace_removed,
        })
    }

    /// Convenience wrapper: move a tab to the **last** position of the first
    /// pane of `dst_workspace`. Used by the right-click "Move" menu and by a
    /// drop directly onto a workspace in the side panel.
    pub async fn move_surface_to_workspace(
        &self,
        src_pane: PaneId,
        surface_id: SurfaceId,
        dst_workspace: WorkspaceId,
    ) -> Option<MoveSurfaceOutcome> {
        let dst_pane = {
            let s = self.inner.lock().await;
            let ws = s.workspaces.iter().find(|w| w.id == dst_workspace)?;
            ws.surfaces.first()?.root_pane.first_leaf_id()?
        };
        self.move_surface_to_pane(src_pane, surface_id, dst_pane, usize::MAX)
            .await
    }

    /// Mark `id` as the focused workspace so the next launch starts
    /// there. No-op if the id isn't in the workspace list.
    pub async fn set_active_workspace(&self, id: Option<WorkspaceId>) {
        let mut s = self.inner.lock().await;
        let valid = id
            .map(|i| s.workspaces.iter().any(|w| w.id == i))
            .unwrap_or(true);
        let changed = valid && s.active_workspace != id;
        if changed {
            s.active_workspace = id;
        }
        if let Some(id) = id {
            if let Some(ws) = s.workspaces.iter_mut().find(|w| w.id == id) {
                Self::mark_all_agents_seen_locked(ws);
            }
        }
        drop(s);
        if changed {
            self.mark_dirty();
        }
    }

    /// Set a workspace's sidebar color. Returns true on success.
    pub async fn set_workspace_color(&self, id: WorkspaceId, color: String) -> bool {
        let mut s = self.inner.lock().await;
        let mut updated = false;
        if let Some(w) = s.workspaces.iter_mut().find(|w| w.id == id) {
            w.color = Some(color);
            updated = true;
        }
        drop(s);
        if updated {
            self.mark_dirty();
        }
        updated
    }

    /// Apply the value the user entered in the right-click "Change tab name"
    /// dialog to a workspace. Behavior matches cmux `setCustomTitle`:
    ///   * If trimming both ends yields an empty value, reset to
    ///     `custom_title = None` and return to automatic mode, showing `name`.
    ///   * Otherwise store `custom_title = Some(trimmed)`.
    ///
    /// The automatic value `name` is never modified here, so separate automatic
    /// signals such as folder rename or OSC can update it. Returns `false` when
    /// no workspace matches or nothing changes.
    pub async fn rename_workspace(&self, id: WorkspaceId, raw_input: String) -> bool {
        let trimmed = raw_input.trim();
        let new_custom = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        let mut s = self.inner.lock().await;
        let Some(w) = s.workspaces.iter_mut().find(|w| w.id == id) else {
            return false;
        };
        if w.custom_title == new_custom {
            return false;
        }
        w.custom_title = new_custom;
        drop(s);
        self.mark_dirty();
        true
    }

    pub async fn surface_title(&self, pane: PaneId, surface_id: SurfaceId) -> Option<String> {
        let s = self.inner.lock().await;
        for ws in &s.workspaces {
            for surface in &ws.surfaces {
                if let Some(title) = surface.root_pane.surface_title(pane, surface_id) {
                    return Some(title.to_string());
                }
            }
        }
        None
    }

    pub async fn surface_agent_binding(
        &self,
        pane: PaneId,
        surface: SurfaceId,
    ) -> Option<flowmux_core::AgentViewBinding> {
        let state = self.inner.lock().await;
        state.workspaces.iter().find_map(|workspace| {
            workspace.surfaces.iter().find_map(|root| {
                root.root_pane
                    .find_surface_ref(pane, surface)?
                    .agent_binding
            })
        })
    }

    /// The Host execution shown by this tab: a managed agent or the terminal's own shell.
    pub async fn surface_host_binding(
        &self,
        pane: PaneId,
        surface: SurfaceId,
    ) -> Option<flowmux_core::AgentViewBinding> {
        let state = self.inner.lock().await;
        state.workspaces.iter().find_map(|workspace| {
            workspace.surfaces.iter().find_map(|root| {
                let tab = root.root_pane.find_surface_ref(pane, surface)?;
                tab.agent_binding.or(tab.shell_binding)
            })
        })
    }

    /// Record the Host execution that runs an ordinary terminal's shell.
    pub async fn set_surface_shell_binding(
        &self,
        surface: SurfaceId,
        binding: Option<flowmux_core::AgentViewBinding>,
    ) -> bool {
        let mut state = self.inner.lock().await;
        let changed = state.workspaces.iter_mut().any(|workspace| {
            workspace
                .surfaces
                .iter_mut()
                .any(|root| root.root_pane.set_surface_shell_binding(surface, binding))
        });
        drop(state);
        if changed {
            self.mark_dirty();
        }
        changed
    }

    /// Keep a tab whose execution ended as an ordinary terminal tab.
    pub async fn clear_surface_agent_binding(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface
                    .root_pane
                    .clear_surface_agent_binding(pane, surface_id)
                {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some(ws_id);
                }
            }
        }
        None
    }

    pub async fn rename_surface(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        title: String,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface
                    .root_pane
                    .rename_surface(pane, surface_id, title.clone())
                {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some(ws_id);
                }
            }
        }
        None
    }

    pub async fn update_surface_cwd(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        cwd: std::path::PathBuf,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        let updated = update_surface_cwd_in_state(&mut s, pane, surface_id, cwd);
        drop(s);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    /// Store the last URL of a browser surface in state. Called in response to
    /// webview uri_notify so app exit/relaunch can restore the last viewed page.
    pub async fn update_browser_url(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        url: String,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        let mut updated = None;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if matches!(surface.root_pane.find_surface_ref(pane, surface_id).map(|tab| &tab.kind),
                    Some(SurfaceKind::Browser { initial_url: Some(url) }) if url.starts_with("flowmux-ssh-preview://"))
                {
                    return None;
                }
                if surface
                    .root_pane
                    .set_surface_browser_url(pane, surface_id, url.clone())
                {
                    updated = Some(ws.id);
                    break;
                }
            }
            if updated.is_some() {
                break;
            }
        }
        drop(s);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    /// Apply an automatic surface title from browser or terminal signals.
    /// User-locked titles are preserved. Workspace names are updated separately
    /// by the GUI through [`Self::set_workspace_name`].
    pub async fn update_surface_auto_title(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        title: String,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        let mut updated = None;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface
                    .root_pane
                    .set_surface_title_auto(pane, surface_id, title.clone())
                {
                    updated = Some(ws.id);
                    break;
                }
            }
            if updated.is_some() {
                break;
            }
        }
        drop(s);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    /// Set the workspace's automatic name from the focused tab. Preserve
    /// `custom_title`; return `false` when the workspace is missing or unchanged.
    pub async fn set_workspace_name(&self, id: WorkspaceId, name: String) -> bool {
        let mut s = self.inner.lock().await;
        let Some(w) = s.workspaces.iter_mut().find(|w| w.id == id) else {
            return false;
        };
        if w.name == name {
            return false;
        }
        w.name = name;
        drop(s);
        self.mark_dirty();
        true
    }

    pub fn update_surface_cwd_blocking(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        cwd: std::path::PathBuf,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.blocking_lock();
        let updated = update_surface_cwd_in_state(&mut s, pane, surface_id, cwd);
        drop(s);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    pub async fn update_surface_scrollback(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        snapshot: impl Into<TerminalScrollback>,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        let updated = update_surface_scrollback_in_state(&mut s, pane, surface_id, snapshot.into());
        drop(s);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    pub fn update_surface_scrollback_blocking(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        snapshot: impl Into<TerminalScrollback>,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.blocking_lock();
        let updated = update_surface_scrollback_in_state(&mut s, pane, surface_id, snapshot.into());
        drop(s);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    pub async fn update_editor_session(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        session: EditorSessionState,
    ) -> Option<WorkspaceId> {
        let mut state = self.inner.lock().await;
        let updated = update_editor_session_in_state(&mut state, pane, surface_id, session);
        drop(state);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    pub fn update_editor_session_blocking(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        session: EditorSessionState,
    ) -> Option<WorkspaceId> {
        let mut state = self.inner.blocking_lock();
        let updated = update_editor_session_in_state(&mut state, pane, surface_id, session);
        drop(state);
        if updated.is_some() {
            self.mark_dirty();
        }
        updated
    }

    /// Called when reordering terminal/browser tabs inside a pane by drag and
    /// drop. Moves `surface_id` within the same pane to `target_index`. The index
    /// is the final position after applying the move and clamps to the end when
    /// too large. Returns `None` for no changes or missing surfaces so callers
    /// leave GTK widgets untouched. Active SurfaceId is unaffected by reorder,
    /// so the same tab remains active after moving.
    pub async fn reorder_surface_in_pane(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
        target_index: usize,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface
                    .root_pane
                    .reorder_surface_in_leaf(pane, surface_id, target_index)
                {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some(ws_id);
                }
            }
        }
        None
    }

    /// Called when reordering workspaces in the side panel by drag and drop.
    /// Moves the workspace identified by `id` to `target_index` inside
    /// `workspace_order`. The index is the final position after applying the
    /// move and clamps to the end when too large. Same-position moves or missing
    /// workspaces return `false`.
    pub async fn reorder_workspace(&self, id: WorkspaceId, target_index: usize) -> bool {
        let mut s = self.inner.lock().await;
        let Some(current) = s.workspace_order.iter().position(|x| *x == id) else {
            return false;
        };
        let len = s.workspace_order.len();
        if len == 0 {
            return false;
        }
        let target = target_index.min(len - 1);
        if current == target {
            return false;
        }
        let removed = s.workspace_order.remove(current);
        s.workspace_order.insert(target, removed);
        drop(s);
        self.mark_dirty();
        true
    }

    /// Saved window size/maximized state. `None` on first launch.
    pub fn window_layout_blocking(&self) -> Option<WindowLayout> {
        self.inner.blocking_lock().window.clone()
    }

    /// Saved side-panel divider pixel position. `None` on first launch.
    pub fn sidebar_position_blocking(&self) -> Option<i32> {
        self.inner.blocking_lock().sidebar_position
    }

    /// Record window size/maximized state in state. This blocking variant is
    /// used because close handling calls it synchronously on the GTK main thread,
    /// where the async runtime is not guaranteed to still be alive.
    pub fn set_window_layout_blocking(&self, layout: WindowLayout) {
        let mut s = self.inner.blocking_lock();
        if s.window.as_ref() == Some(&layout) {
            return;
        }
        s.window = Some(layout);
        drop(s);
        self.mark_dirty();
    }

    /// Record the divider pixel position between side panel and content area.
    pub fn set_sidebar_position_blocking(&self, position: i32) {
        let mut s = self.inner.blocking_lock();
        if s.sidebar_position == Some(position) {
            return;
        }
        s.sidebar_position = Some(position);
        drop(s);
        self.mark_dirty();
    }

    /// Apply a pane split divider ratio to the model. `split_id` is the PaneId
    /// of a `Pane::Split` node in the tree. Returns `false` if no matching split
    /// exists or the ratio is unchanged so callers can skip dirty marking.
    pub fn set_pane_split_ratio_blocking(&self, split_id: PaneId, ratio: f32) -> bool {
        let mut s = self.inner.blocking_lock();
        let mut updated = false;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface.root_pane.set_split_ratio(split_id, ratio) {
                    updated = true;
                    break;
                }
            }
            if updated {
                break;
            }
        }
        drop(s);
        if updated {
            self.mark_dirty();
        }
        updated
    }

    pub async fn set_pane_split_ratio(&self, split_id: PaneId, ratio: f32) -> bool {
        let mut s = self.inner.lock().await;
        let mut updated = false;
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                if surface.root_pane.set_split_ratio(split_id, ratio) {
                    updated = true;
                    break;
                }
            }
            if updated {
                break;
            }
        }
        drop(s);
        if updated {
            self.mark_dirty();
        }
        updated
    }

    /// Set `pane`'s split ratio, or its parent split's when `pane` is a leaf.
    /// Returns the split that now holds the ratio, or `None` for an unknown pane.
    pub async fn resize_split(&self, pane: PaneId, ratio: f32) -> Option<PaneId> {
        if self.set_pane_split_ratio(pane, ratio).await {
            return Some(pane);
        }
        let split_id = self.parent_split_for_pane(pane).await?;
        self.set_pane_split_ratio(split_id, ratio).await;
        Some(split_id)
    }

    pub async fn parent_split_for_pane(&self, pane: PaneId) -> Option<PaneId> {
        let s = self.inner.lock().await;
        for ws in &s.workspaces {
            for surface in &ws.surfaces {
                if let Some(split_id) = surface.root_pane.parent_split_id(pane) {
                    return Some(split_id);
                }
            }
        }
        None
    }

    /// Remove an entire workspace. Used by the sidebar's X close
    /// button. Returns true if a workspace with that id existed.
    pub async fn remove_workspace(&self, id: WorkspaceId) -> bool {
        let mut s = self.inner.lock().await;
        let closed_surfaces = s
            .workspaces
            .iter()
            .find(|workspace| workspace.id == id)
            .map(workspace_pane_surface_ids)
            .unwrap_or_default();
        let before = s.workspaces.len();
        s.workspaces.retain(|w| w.id != id);
        s.workspace_order.retain(|x| *x != id);
        if s.active_workspace == Some(id) {
            s.active_workspace = s.workspace_order.first().copied();
        }
        let removed = s.workspaces.len() < before;
        drop(s);
        if removed {
            self.forget_cleared_agent_surfaces(&closed_surfaces).await;
            self.mark_dirty();
        }
        removed
    }

    /// Remove every workspace at once. Used by the sidebar context
    /// menu's "Close all tabs" item. Returns the ids that were removed
    /// (in their prior order) so the caller can tear down each
    /// workspace's GUI page. Clears the active-workspace pointer since
    /// nothing is left to activate.
    pub async fn remove_all_workspaces(&self) -> Vec<WorkspaceId> {
        let mut s = self.inner.lock().await;
        let closed_surfaces = s
            .workspaces
            .iter()
            .flat_map(workspace_pane_surface_ids)
            .collect::<Vec<_>>();
        let removed: Vec<WorkspaceId> = s.workspace_order.clone();
        let removed = if removed.is_empty() {
            s.workspaces.iter().map(|w| w.id).collect()
        } else {
            removed
        };
        s.workspaces.clear();
        s.workspace_order.clear();
        s.active_workspace = None;
        drop(s);
        if !removed.is_empty() {
            self.forget_cleared_agent_surfaces(&closed_surfaces).await;
            self.mark_dirty();
        }
        removed
    }

    pub async fn workspace_for_pane(&self, pane: PaneId) -> Option<WorkspaceId> {
        let s = self.inner.lock().await;
        for ws in &s.workspaces {
            for surface in &ws.surfaces {
                if pane_tree_contains(&surface.root_pane, pane) {
                    return Some(ws.id);
                }
            }
        }
        None
    }

    /// Find the first leaf whose active tab title starts with `needle`
    /// (ASCII case-insensitive). Notify uses this when pane context is missing.
    ///
    /// Returns `(workspace, pane, surface)`. With several matching agents this
    /// is an ambiguous fallback; explicit pane/surface context is preferred.
    pub async fn find_pane_by_active_title_prefix(
        &self,
        needle: &str,
    ) -> Option<(WorkspaceId, PaneId, SurfaceId)> {
        if needle.is_empty() {
            return None;
        }
        let needle_lower = needle.to_ascii_lowercase();
        let s = self.inner.lock().await;
        for ws in &s.workspaces {
            for surface in &ws.surfaces {
                if let Some((pane_id, surface_id)) =
                    find_active_title_prefix(&surface.root_pane, &needle_lower)
                {
                    return Some((ws.id, pane_id, surface_id));
                }
            }
        }
        None
    }

    pub async fn get_workspace(&self, id: WorkspaceId) -> Option<Workspace> {
        let s = self.inner.lock().await;
        s.workspaces.iter().find(|w| w.id == id).cloned()
    }

    /// UI metadata clone that intentionally omits terminal replay buffers.
    pub async fn get_workspace_without_scrollback(&self, id: WorkspaceId) -> Option<Workspace> {
        let s = self.inner.lock().await;
        s.workspaces
            .iter()
            .find(|workspace| workspace.id == id)
            .map(Workspace::clone_without_scrollback)
    }

    /// Active workspace, falling back to the first one available.
    pub async fn active_or_first(&self) -> Option<WorkspaceId> {
        let s = self.inner.lock().await;
        s.active_workspace
            .or_else(|| s.workspaces.first().map(|w| w.id))
    }

    /// Add a fresh terminal surface to a workspace. Used by the
    /// "new surface" keyboard shortcut.
    pub async fn add_terminal_surface(
        &self,
        workspace: WorkspaceId,
        cwd: Option<std::path::PathBuf>,
    ) -> Option<SurfaceId> {
        let mut s = self.inner.lock().await;
        let w = s.workspaces.iter_mut().find(|w| w.id == workspace)?;
        let pane = w.surfaces.first()?.root_pane.first_leaf_id()?;
        let cwd = cwd
            .or_else(|| w.surfaces[0].root_pane.terminal_surface_cwd(pane))
            .or_else(|| w.local_root().map(Path::to_path_buf));
        let title = terminal_tab_title_for_cwd(cwd.as_deref());
        let surface = if let Some(config) = w.ssh_config() {
            if cwd.as_ref().is_some_and(|path| path.to_str().is_none()) {
                return None;
            }
            let remote_cwd = cwd
                .as_ref()
                .and_then(|p| p.to_str())
                .map(str::to_string)
                .or_else(|| remote_cwd_for_pane(&w.surfaces[0].root_pane, pane));
            flowmux_core::ssh::validate_remote_cwd(remote_cwd.as_deref()).ok()?;
            config.terminal(remote_cwd)
        } else {
            PaneSurface::terminal(title, cwd)
        };
        let surface_id = w.surfaces[0].root_pane.add_surface_to_leaf(pane, surface)?;
        drop(s);
        self.mark_dirty();
        Some(surface_id)
    }

    pub async fn add_terminal_surface_to_pane(
        &self,
        pane: PaneId,
        cwd: Option<std::path::PathBuf>,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        self.add_terminal_surface_to_pane_with_shell(pane, cwd, None)
            .await
    }

    /// Find this window's tab binding at its current location, without launching.
    pub async fn agent_view(
        &self,
        binding: flowmux_core::AgentViewBinding,
    ) -> Option<(WorkspaceId, PaneId, SurfaceId)> {
        agent_view_in_state(&*self.inner.lock().await, binding)
    }

    /// Reuse this window's saved binding, or add a local view without launching.
    pub async fn ensure_agent_view(
        &self,
        pane: PaneId,
        binding: flowmux_core::AgentViewBinding,
        title: String,
        cwd: std::path::PathBuf,
    ) -> Result<(WorkspaceId, PaneId, SurfaceId, bool), String> {
        let mut state = self.inner.lock().await;
        let existing = agent_view_in_state(&state, binding);
        let mut local_target = false;
        for workspace in &state.workspaces {
            for root in &workspace.surfaces {
                if root.root_pane.find_leaf_content(pane).is_some() {
                    local_target = workspace.local_root().is_some();
                }
            }
        }
        if !local_target {
            return Err("Agent views require an existing local terminal pane".into());
        }
        if let Some(existing) = existing {
            return Ok((existing.0, existing.1, existing.2, false));
        }
        for workspace in &mut state.workspaces {
            for root in &mut workspace.surfaces {
                if root.root_pane.find_leaf_content(pane).is_some() {
                    let mut tab = PaneSurface::terminal(title, Some(cwd));
                    tab.agent_binding = Some(binding);
                    let id = root
                        .root_pane
                        .add_surface_to_leaf(pane, tab)
                        .ok_or("pane cannot contain Agent tabs")?;
                    let workspace = workspace.id;
                    drop(state);
                    self.mark_dirty();
                    return Ok((workspace, pane, id, true));
                }
            }
        }
        Err("Agent destination pane no longer exists".into())
    }

    /// Give an unshown shell a tab again, under the id of the tab that showed it before when that
    /// id is free: its programs still report to that tab.
    pub async fn reopen_shell_view(
        &self,
        pane: PaneId,
        binding: flowmux_core::AgentViewBinding,
        title: String,
        cwd: std::path::PathBuf,
        previous: Option<SurfaceId>,
    ) -> Result<(WorkspaceId, PaneId, SurfaceId), String> {
        let mut state = self.inner.lock().await;
        if let Some(existing) = agent_view_in_state(&state, binding) {
            return Ok(existing);
        }
        let taken = |id: SurfaceId| {
            state.workspaces.iter().any(|workspace| {
                workspace.surfaces.iter().any(|root| {
                    let mut found = false;
                    root.root_pane.for_each_leaf(|leaf| {
                        found |= root.root_pane.find_surface_ref(leaf, id).is_some();
                    });
                    found
                })
            })
        };
        let previous = previous.filter(|id| !taken(*id));
        for workspace in &mut state.workspaces {
            if workspace.local_root().is_none() {
                continue;
            }
            for root in &mut workspace.surfaces {
                if root.root_pane.find_leaf_content(pane).is_some() {
                    let mut tab = PaneSurface::terminal(title, Some(cwd));
                    if let Some(previous) = previous {
                        tab.id = previous;
                    }
                    tab.shell_binding = Some(binding);
                    let id = root
                        .root_pane
                        .add_surface_to_leaf(pane, tab)
                        .ok_or("pane cannot contain terminal tabs")?;
                    let workspace = workspace.id;
                    drop(state);
                    self.mark_dirty();
                    return Ok((workspace, pane, id));
                }
            }
        }
        Err("Agent views require an existing local terminal pane".into())
    }

    pub async fn add_terminal_surface_to_pane_with_shell(
        &self,
        pane: PaneId,
        cwd: Option<std::path::PathBuf>,
        shell: Option<String>,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            let location = ws.location.clone();
            for surface in ws.surfaces.iter_mut() {
                if surface.root_pane.find_leaf_content(pane).is_none() {
                    continue;
                }
                let resolved_cwd = cwd
                    .clone()
                    .or_else(|| surface.root_pane.terminal_surface_cwd(pane))
                    .or_else(|| location.local_root().map(Path::to_path_buf));
                let title = terminal_tab_title_for_cwd(resolved_cwd.as_deref());
                let mut tab = if let Some(config) = location.ssh() {
                    if shell.is_some() {
                        return None;
                    }
                    if cwd.as_ref().is_some_and(|path| path.to_str().is_none()) {
                        return None;
                    }
                    let remote_cwd = cwd
                        .as_ref()
                        .and_then(|p| p.to_str())
                        .map(str::to_string)
                        .or_else(|| remote_cwd_for_pane(&surface.root_pane, pane));
                    flowmux_core::ssh::validate_remote_cwd(remote_cwd.as_deref()).ok()?;
                    config.terminal(remote_cwd)
                } else {
                    PaneSurface::terminal(title, resolved_cwd)
                };
                if let SurfaceKind::Terminal {
                    shell: tab_shell, ..
                } = &mut tab.kind
                {
                    *tab_shell = shell.clone();
                }
                if let Some(surface_id) = surface.root_pane.add_surface_to_leaf(pane, tab) {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, surface_id));
                }
            }
        }
        None
    }

    /// Add a browser surface to a workspace and return its id.
    pub async fn add_browser_surface(
        &self,
        workspace: WorkspaceId,
        url: String,
    ) -> Option<SurfaceId> {
        let mut s = self.inner.lock().await;
        let w = s.workspaces.iter_mut().find(|w| w.id == workspace)?;
        let pane = w.surfaces.first()?.root_pane.first_leaf_id()?;
        let tab = PaneSurface::browser("Browser", url);
        let surface_id = w.surfaces[0].root_pane.add_surface_to_leaf(pane, tab)?;
        drop(s);
        self.mark_dirty();
        Some(surface_id)
    }

    /// Walk every workspace's pane tree looking for a browser leaf
    /// that lives on the right side of `from`. cmux's
    /// `preferredBrowserTargetPane` policy: a `flowmux browser open`
    /// invoked from a terminal pane reuses an existing right-sibling
    /// browser pane instead of creating a new split. Returns the
    /// browser leaf's `PaneId` when found.
    pub async fn find_right_sibling_browser_leaf(&self, from: PaneId) -> Option<PaneId> {
        let s = self.inner.lock().await;
        for ws in s.workspaces.iter() {
            for surface in ws.surfaces.iter() {
                if let Some(p) = surface.root_pane.find_right_sibling_browser_leaf(from) {
                    return Some(p);
                }
            }
        }
        None
    }

    /// See [`Pane::find_browser_leaf_near`].
    pub async fn find_browser_leaf_near(&self, from: PaneId) -> Option<PaneId> {
        let s = self.inner.lock().await;
        s.workspaces
            .iter()
            .flat_map(|ws| ws.surfaces.iter())
            .find_map(|surface| surface.root_pane.find_browser_leaf_near(from))
    }

    pub async fn add_browser_surface_to_pane(
        &self,
        pane: PaneId,
        url: String,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        self.add_browser_surface_to_pane_with_id(pane, url, SurfaceId::new())
            .await
    }

    /// Preserve the identity already bound to a live popup's callbacks.
    pub async fn add_browser_surface_to_pane_with_id(
        &self,
        pane: PaneId,
        url: String,
        id: SurfaceId,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        let mut s = self.inner.lock().await;
        if s.workspaces
            .iter()
            .any(|ws| workspace_pane_surface_ids(ws).contains(&id))
        {
            return None;
        }
        for ws in s.workspaces.iter_mut() {
            for surface in ws.surfaces.iter_mut() {
                let mut tab = PaneSurface::browser("Browser", url.clone());
                tab.id = id;
                if let Some(surface_id) = surface.root_pane.add_surface_to_leaf(pane, tab) {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, surface_id));
                }
            }
        }
        None
    }

    /// Add a chat tab to a local pane.
    pub async fn add_chat_surface_to_pane(
        &self,
        pane: PaneId,
        agent: String,
        cwd: std::path::PathBuf,
        history: Option<SurfaceId>,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        let mut state = self.inner.lock().await;
        for workspace in state
            .workspaces
            .iter_mut()
            .filter(|ws| ws.local_root().is_some())
        {
            for root in &mut workspace.surfaces {
                let mut tab = PaneSurface::chat(agent.clone(), cwd.clone());
                if let SurfaceKind::Chat { history_id, .. } = &mut tab.kind {
                    *history_id = history;
                }
                if let Some(surface) = root.root_pane.add_surface_to_leaf(pane, tab) {
                    let workspace = workspace.id;
                    drop(state);
                    self.mark_dirty();
                    return Some((workspace, surface));
                }
            }
        }
        None
    }

    /// Add an editor surface to a specific pane using the supplied document root.
    pub async fn add_editor_surface_to_pane(
        &self,
        pane: PaneId,
        editor_root: std::path::PathBuf,
    ) -> Option<(WorkspaceId, SurfaceId)> {
        let mut s = self.inner.lock().await;
        for ws in s
            .workspaces
            .iter_mut()
            .filter(|ws| ws.local_root().is_some())
        {
            for surface in ws.surfaces.iter_mut() {
                let tab = PaneSurface::editor("Editor", editor_root.clone());
                if let Some(surface_id) = surface.root_pane.add_surface_to_leaf(pane, tab) {
                    let ws_id = ws.id;
                    drop(s);
                    self.mark_dirty();
                    return Some((ws_id, surface_id));
                }
            }
        }
        None
    }

    pub async fn set_active_surface(
        &self,
        pane: PaneId,
        surface_id: SurfaceId,
    ) -> Option<WorkspaceId> {
        let mut s = self.inner.lock().await;
        for ws in s.workspaces.iter_mut() {
            let mut hit = false;
            for surface in ws.surfaces.iter_mut() {
                if surface.root_pane.set_active_surface(pane, surface_id) {
                    surface.root_pane.mark_surface_agent_seen(surface_id);
                    hit = true;
                    break;
                }
            }
            if hit {
                let ws_id = ws.id;
                drop(s);
                self.mark_dirty();
                return Some(ws_id);
            }
        }
        None
    }

    /// Peek-only: how many leaf panes the workspace containing
    /// `target` has, plus the workspace id. Used by the GUI to decide
    /// whether closing `target` would also close the workspace, so it
    /// can put up a confirmation dialog before the mutation runs.
    pub async fn workspace_pane_count_for(&self, target: PaneId) -> Option<(WorkspaceId, usize)> {
        let s = self.inner.lock().await;
        for ws in &s.workspaces {
            let mut count = 0usize;
            let mut found = false;
            for surf in &ws.surfaces {
                surf.root_pane.for_each_leaf(|id| {
                    count += 1;
                    if id == target {
                        found = true;
                    }
                });
            }
            if found {
                return Some((ws.id, count));
            }
        }
        None
    }

    /// Peek-only: number of tab surfaces inside `pane`. `None` when
    /// the pane is unknown or it is a non-tabbed leaf. Used together
    /// with `workspace_pane_count_for` to decide whether closing a
    /// surface (tab) ends up closing the whole workspace.
    pub async fn tab_count_in_pane(&self, pane: PaneId) -> Option<usize> {
        let s = self.inner.lock().await;
        for ws in &s.workspaces {
            for surf in &ws.surfaces {
                if let Some(count) = pane_tab_count(&surf.root_pane, pane) {
                    return Some(count);
                }
            }
        }
        None
    }

    pub async fn close_surface(&self, pane: PaneId, surface_id: SurfaceId) -> Option<CloseOutcome> {
        let mut s = self.inner.lock().await;
        let mut result = None;
        for ws_idx in 0..s.workspaces.len() {
            for surf_idx in 0..s.workspaces[ws_idx].surfaces.len() {
                let outcome = s.workspaces[ws_idx].surfaces[surf_idx]
                    .root_pane
                    .close_surface_in_leaf(pane, surface_id);
                match outcome {
                    CloseSurfaceOutcome::SurfaceRemoved => {
                        let ws_id = s.workspaces[ws_idx].id;
                        result = Some(CloseOutcome::SurfaceRemoved { workspace: ws_id });
                        break;
                    }
                    CloseSurfaceOutcome::LastSurfaceRemoved => {
                        result = remove_pane_leaf_locked(&mut s, pane);
                        break;
                    }
                    CloseSurfaceOutcome::NotFound => {}
                }
            }
            if result.is_some() {
                break;
            }
        }
        drop(s);
        if result.is_some() {
            self.forget_cleared_agent_surfaces(&[surface_id]).await;
            self.mark_dirty();
        }
        result
    }

    pub fn mark_dirty(&self) {
        self.dirty_generation.fetch_add(1, Ordering::Release);
        self.dirty.notify_one();
    }

    async fn wait_for_stable_dirty_generation(
        &self,
        persisted_generation: u64,
        debounce: Duration,
    ) -> u64 {
        let mut observed = loop {
            let notified = self.dirty.notified();
            let current = self.dirty_generation.load(Ordering::Acquire);
            if current != persisted_generation {
                break current;
            }
            notified.await;
        };

        // Continuous edits must still reach disk, even without a quiet interval.
        let deadline = tokio::time::Instant::now() + PERSIST_MAX_DELAY;
        loop {
            tokio::time::sleep_until((tokio::time::Instant::now() + debounce).min(deadline)).await;
            let current = self.dirty_generation.load(Ordering::Acquire);
            if current == observed || tokio::time::Instant::now() >= deadline {
                return current;
            }
            observed = current;
        }
    }

    pub async fn persist_loop(&self) {
        let mut persisted_generation = 0;
        let mut consecutive_failures = 0u32;
        loop {
            let stable_generation = self
                .wait_for_stable_dirty_generation(persisted_generation, PERSIST_DEBOUNCE)
                .await;
            // Ephemeral stores still observe the dirty bit so callers
            // do not need to special-case mutation paths, but they
            // never reach the disk.
            if !self.persist_enabled() {
                persisted_generation = stable_generation;
                continue;
            }
            let snapshot_generation = self.dirty_generation.load(Ordering::Acquire);
            let started = Instant::now();
            match save_store_blocking(self.clone()).await {
                Ok((workspaces, file_size)) => info!(
                    generation = snapshot_generation,
                    workspaces,
                    file_size,
                    elapsed_ms = started.elapsed().as_millis(),
                    "state persisted"
                ),
                Err(e) => {
                    let delay = persist_retry_delay(consecutive_failures);
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    error!(error = %e, retry_in_s = delay.as_secs(), "state save failed");
                    // Keep this generation dirty. Retry even without another
                    // mutation, backing off so a persistent failure cannot spin.
                    tokio::time::sleep(delay).await;
                    continue;
                }
            }
            consecutive_failures = 0;
            // A mutation after the snapshot keeps a higher generation and starts
            // a fresh debounce. Stale Notify permits from mutations already in
            // this snapshot are consumed without scheduling another write.
            persisted_generation = snapshot_generation;
        }
    }

    pub async fn save_now(&self) -> Result<(), flowmux_state::StateError> {
        if !self.persist_enabled() {
            return Ok(());
        }
        save_store_blocking(self.clone()).await.map(|_| ())
    }

    pub async fn prepare_agent_view(
        &self,
        key: flowmux_ipc::agent_host::AttachmentKey,
        surface: SurfaceId,
    ) -> Result<(), flowmux_state::StateError> {
        let PersistenceMode::Window(owner) = self.persistence else {
            return Err(flowmux_state::StateError::Invalid(
                "Agent admission requires a window owner".into(),
            ));
        };
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let _save = store.save_lock.lock().map_err(|_| {
                flowmux_state::StateError::Io(std::io::Error::other("state save lock poisoned"))
            })?;
            let snapshot = store.inner.blocking_lock().clone();
            flowmux_state::agent_views::prepare(
                &flowmux_state::default_path()?,
                flowmux_core::AgentViewBinding {
                    instance: key.instance,
                    epoch: key.epoch,
                },
                surface,
                (key.lease, key.generation),
                owner,
                snapshot,
            )
        })
        .await
        .map_err(|error| flowmux_state::StateError::Io(std::io::Error::other(error.to_string())))?
    }

    pub fn save_now_blocking(&self) -> Result<(), flowmux_state::StateError> {
        self.save_current_state_blocking().map(|_| ())
    }

    fn save_current_state_blocking(&self) -> Result<(usize, u64), flowmux_state::StateError> {
        if !self.persist_enabled() {
            return Ok((0, 0));
        }
        // Serialize snapshot acquisition as well as the write. A worker queued
        // before a final save must read current state when it actually runs.
        let _save = self.save_lock.lock().map_err(|_| {
            flowmux_state::StateError::Io(std::io::Error::other("state save lock poisoned"))
        })?;
        let snap = self.inner.blocking_lock().clone();
        let workspaces = snap.workspaces.len();
        match self.persistence {
            PersistenceMode::Full => flowmux_state::save_owned(snap)?,
            PersistenceMode::Window(owner) => flowmux_state::save_window_owned(owner, snap)?,
            PersistenceMode::Disabled => return Ok((0, 0)),
        }
        let file_size = flowmux_state::default_path()
            .ok()
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        Ok((workspaces, file_size))
    }
}

/// True when the pane tree has any leaf with id `target`. Walks the
/// tree with early-exit so a hit on the left subtree skips the right.
fn pane_tree_contains(tree: &Pane, target: PaneId) -> bool {
    match tree {
        Pane::Leaf { id, .. } => *id == target,
        Pane::Split { first, second, .. } => {
            pane_tree_contains(first, target) || pane_tree_contains(second, target)
        }
    }
}

/// Walk the pane tree and return the first leaf whose currently
/// active tab title (ASCII lowercased) starts with `needle_lower`.
/// Returns `(pane_id, active_surface_id)`. Used by
/// [`StateStore::find_pane_by_active_title_prefix`] as a fallback
/// route for Notify events that arrive with no pane info.
fn find_active_title_prefix(tree: &Pane, needle_lower: &str) -> Option<(PaneId, SurfaceId)> {
    match tree {
        Pane::Leaf { id, content } => match content {
            PaneContent::Tabs { active, surfaces } => surfaces
                .iter()
                .find(|s| s.id == *active)
                .filter(|s| active_title_matches_needle(&s.title, needle_lower))
                .map(|s| (*id, s.id)),
            // Legacy leaf shapes carry no per-tab title; they should
            // have been normalised on load, but stay defensive.
            PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
        },
        Pane::Split { first, second, .. } => find_active_title_prefix(first, needle_lower)
            .or_else(|| find_active_title_prefix(second, needle_lower)),
    }
}

/// Count the tab surfaces inside the leaf identified by `target` in
/// the given pane tree. Returns `None` when `target` is not a
/// `PaneContent::Tabs` leaf (Terminal/Browser leaves with no tabs).
fn active_title_matches_needle(title: &str, needle_lower: &str) -> bool {
    let title_lower = title.to_ascii_lowercase();
    let Some(rest) = title_lower.strip_prefix(needle_lower) else {
        return false;
    };
    match rest.chars().next() {
        None => true,
        Some('|' | ':') => true,
        Some(ch) => ch.is_whitespace(),
    }
}

fn pane_tab_count(tree: &Pane, target: PaneId) -> Option<usize> {
    match tree {
        Pane::Leaf { id, content } if *id == target => match content {
            PaneContent::Tabs { surfaces, .. } => Some(surfaces.len()),
            PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
        },
        Pane::Leaf { .. } => None,
        Pane::Split { first, second, .. } => {
            pane_tab_count(first, target).or_else(|| pane_tab_count(second, target))
        }
    }
}

fn update_surface_cwd_in_state(
    state: &mut State,
    pane: PaneId,
    surface_id: SurfaceId,
    cwd: std::path::PathBuf,
) -> Option<WorkspaceId> {
    for ws in state
        .workspaces
        .iter_mut()
        .filter(|ws| ws.local_root().is_some())
    {
        for surface in ws.surfaces.iter_mut() {
            if surface
                .root_pane
                .set_surface_cwd(pane, surface_id, cwd.clone())
            {
                return Some(ws.id);
            }
        }
    }
    None
}

fn update_surface_scrollback_in_state(
    state: &mut State,
    pane: PaneId,
    surface_id: SurfaceId,
    snapshot: TerminalScrollback,
) -> Option<WorkspaceId> {
    for ws in state.workspaces.iter_mut() {
        for surface in ws.surfaces.iter_mut() {
            if surface
                .root_pane
                .find_surface_ref(pane, surface_id)
                .is_some()
            {
                return surface
                    .root_pane
                    .set_surface_scrollback_snapshot(pane, surface_id, snapshot)
                    .then_some(ws.id);
            }
        }
    }
    None
}

fn update_editor_session_in_state(
    state: &mut State,
    pane: PaneId,
    surface_id: SurfaceId,
    session: EditorSessionState,
) -> Option<WorkspaceId> {
    for workspace in state
        .workspaces
        .iter_mut()
        .filter(|ws| ws.local_root().is_some())
    {
        for surface in &mut workspace.surfaces {
            if surface
                .root_pane
                .find_surface_ref(pane, surface_id)
                .is_some()
            {
                return surface
                    .root_pane
                    .set_surface_editor_session(pane, surface_id, session)
                    .then_some(workspace.id);
            }
        }
    }
    None
}

fn normalize_state(state: &mut State) -> bool {
    let normalized_order = ordered_workspace_ids(state);
    let mut changed = normalized_order != state.workspace_order;
    state.workspace_order = normalized_order;

    if state
        .active_workspace
        .is_some_and(|active| !state.workspace_order.contains(&active))
    {
        state.active_workspace = state.workspace_order.first().copied();
        changed = true;
    }

    for ws in &mut state.workspaces {
        if let flowmux_core::WorkspaceLocation::Ssh { config } = &ws.location {
            for surface in &mut ws.surfaces {
                changed |= normalize_empty_ssh_tabs(&mut surface.root_pane, config);
            }
        }
        let legacy_roots: Vec<_> = ws
            .surfaces
            .iter()
            .skip(1)
            .map(|surface| {
                matches!(
                    &surface.root_pane,
                    Pane::Leaf {
                        content: PaneContent::Terminal { .. } | PaneContent::Browser { .. },
                        ..
                    }
                )
            })
            .collect();
        for surface in &mut ws.surfaces {
            let fallback_cwd = match &surface.kind {
                SurfaceKind::Terminal { cwd, .. } => cwd.clone(),
                SurfaceKind::SshTerminal { .. }
                | SurfaceKind::Browser { .. }
                | SurfaceKind::Editor { .. }
                | SurfaceKind::Chat { .. } => None,
            };
            changed |= surface.root_pane.normalize_leaf_tabs(fallback_cwd);
        }
        if ws.surfaces.len() > 1 {
            changed |= migrate_top_level_surfaces_to_first_pane(ws, &legacy_roots);
        }
        for surface in &mut ws.surfaces {
            changed |= surface.root_pane.normalize_leaf_tabs(None);
        }
    }
    changed
}

fn normalize_empty_ssh_tabs(pane: &mut Pane, config: &flowmux_core::SshWorkspaceConfig) -> bool {
    match pane {
        Pane::Leaf {
            content: PaneContent::Tabs { active, surfaces },
            ..
        } if surfaces.is_empty() => {
            let tab = config.terminal(None);
            *active = tab.id;
            surfaces.push(tab);
            true
        }
        Pane::Split { first, second, .. } => {
            normalize_empty_ssh_tabs(first, config) | normalize_empty_ssh_tabs(second, config)
        }
        Pane::Leaf { .. } => false,
    }
}

fn migrate_top_level_surfaces_to_first_pane(ws: &mut Workspace, legacy_roots: &[bool]) -> bool {
    let Some(target_pane) = ws.surfaces[0].root_pane.first_leaf_id() else {
        return false;
    };
    let mut roots = std::mem::take(&mut ws.surfaces).into_iter();
    let mut primary = roots.next().expect("workspace has its first root");
    for (index, surface) in roots.enumerate() {
        // Only legacy single-content roots are tabs. Existing trees retain all IDs and layout.
        if !legacy_roots[index] {
            primary.root_pane = Pane::Split {
                id: PaneId::new(),
                direction: SplitDirection::Horizontal,
                ratio: 0.5,
                first: Box::new(primary.root_pane),
                second: Box::new(surface.root_pane),
            };
            continue;
        }
        let Some(mut tab) = first_active_pane_surface(&surface.root_pane) else {
            continue;
        };
        tab.id = surface.id;
        if !surface.title.is_empty() {
            tab.title = surface.title;
        }
        primary.root_pane.add_surface_to_leaf(target_pane, tab);
    }
    ws.surfaces.push(primary);
    true
}

fn first_active_pane_surface(pane: &Pane) -> Option<PaneSurface> {
    match pane {
        Pane::Leaf { content, .. } => content.active_surface().cloned(),
        Pane::Split { first, second, .. } => {
            first_active_pane_surface(first).or_else(|| first_active_pane_surface(second))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn persist_retry_delay_backs_off_and_caps() {
        assert_eq!(persist_retry_delay(0), Duration::from_secs(1));
        assert_eq!(persist_retry_delay(1), Duration::from_secs(2));
        assert_eq!(persist_retry_delay(5), Duration::from_secs(32));
        assert_eq!(persist_retry_delay(6), Duration::from_secs(60));
        assert_eq!(persist_retry_delay(u32::MAX), Duration::from_secs(60));
    }

    use super::*;
    use flowmux_core::{AgentPresence, AgentStatus, AgentStatusReport};
    use flowmux_ipc::protocol::AgentLifecycleEvent;

    async fn ssh_workspace(store: &StateStore) -> (WorkspaceId, PaneId, SurfaceId) {
        let config = flowmux_core::SshWorkspaceConfig {
            target: flowmux_core::SshTarget::parse("devbox").unwrap(),
            cwd: Some("/srv/project".into()),
            tmux: true,
            forwards: vec![],
        };
        let id = store.create_ssh_workspace(None, config).await.unwrap();
        let ws = store.get_workspace(id).await.unwrap();
        (id, first_pane(&ws), first_pane_active_surface(&ws))
    }

    #[tokio::test]
    async fn team_workers_require_team_workspace_and_use_one_tab() {
        let store = StateStore::new_lazy(State::default());
        let root = std::env::temp_dir();
        let local = store.create_workspace(None, root.clone()).await;
        let local_pane = first_pane(&store.get_workspace(local).await.unwrap());
        let (_, ssh_pane, _) = ssh_workspace(&store).await;
        for pane in [local_pane, ssh_pane] {
            let before = format!("{:?}", store.snapshot().await);
            assert!(store
                .spawn_team_worker(pane, root.clone(), "/bin/sh".into(), "Reviewer".into())
                .await
                .unwrap_err()
                .contains("Team workspace"));
            assert_eq!(before, format!("{:?}", store.snapshot().await));
        }
        let team = store.create_workspace_kind(None, root.clone(), true).await;
        let source = first_pane(&store.get_workspace(team).await.unwrap());
        let (workspace, pane, tab) = store
            .spawn_team_worker(source, root.clone(), "/bin/sh".into(), "Reviewer".into())
            .await
            .unwrap();
        assert_eq!(workspace, team);
        assert_ne!(pane, source);
        let restored = store.snapshot().await;
        let ws = restored.workspaces.iter().find(|w| w.id == team).unwrap();
        assert_eq!(
            ws.location,
            flowmux_core::WorkspaceLocation::Team {
                root_dir: root.clone()
            }
        );
        let PaneContent::Tabs { active, surfaces } =
            ws.surfaces[0].root_pane.find_leaf_content(pane).unwrap()
        else {
            panic!("worker tabs missing")
        };
        assert_eq!(active, tab);
        assert_eq!(surfaces.len(), 1);
        assert_eq!(surfaces[0].title, "Reviewer");
        assert!(
            matches!(&surfaces[0].kind, SurfaceKind::Terminal { shell: Some(shell), cwd: Some(cwd) } if shell == "/bin/sh" && cwd == &root)
        );
    }

    #[tokio::test]
    async fn empty_ssh_split_leaves_restore_independent_remote_tabs() {
        let seed = StateStore::new_lazy_ephemeral(State::default());
        let (workspace, pane, _) = ssh_workspace(&seed).await;
        let mut initial = seed.snapshot().await;
        let other = PaneId::new();
        let empty = |id| Pane::Leaf {
            id,
            content: PaneContent::Tabs {
                active: SurfaceId::new(),
                surfaces: vec![],
            },
        };
        initial.workspaces[0].surfaces[0].root_pane = Pane::Split {
            id: PaneId::new(),
            direction: SplitDirection::Horizontal,
            ratio: 0.4,
            first: Box::new(empty(pane)),
            second: Box::new(empty(other)),
        };
        let restored = StateStore::new_lazy_ephemeral(initial);
        let ws = restored.get_workspace(workspace).await.unwrap();
        let tabs: Vec<_> = [pane, other]
            .into_iter()
            .map(|id| {
                ws.surfaces[0]
                    .root_pane
                    .find_leaf_content(id)
                    .unwrap()
                    .active_surface()
                    .cloned()
                    .unwrap()
            })
            .collect();
        assert_ne!(tabs[0].id, tabs[1].id);
        for tab in tabs {
            assert!(
                matches!(&tab.kind, SurfaceKind::SshTerminal { cwd, tmux_session } if cwd.as_deref() == Some("/srv/project") && tmux_session.as_deref() == Some(format!("flowmux-{}", tab.id.0.simple()).as_str()))
            );
        }
        let snapshot = restored.snapshot().await;
        let dir = tempfile::tempdir().unwrap();
        flowmux_state::save_to(&dir.path().join("state.json"), &snapshot).unwrap();
        let again = StateStore::new_lazy_ephemeral(snapshot);
        assert_eq!(
            format!("{:?}", again.get_workspace(workspace).await.unwrap()),
            format!("{ws:?}")
        );
    }

    #[tokio::test]
    async fn ssh_tabs_and_splits_inherit_only_remote_cwd_and_have_distinct_tmux_sessions() {
        let store = StateStore::new_lazy(State::default());
        let (ws, pane, tab) = ssh_workspace(&store).await;
        assert_eq!(
            store
                .set_ssh_cwd(pane, tab, "/srv/a ' $literal".into())
                .await,
            Some(ws)
        );
        assert_eq!(
            store
                .update_surface_cwd(pane, tab, "/tmp/local".into())
                .await,
            None
        );
        assert_eq!(store.set_ssh_cwd(pane, tab, "relative".into()).await, None);
        store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        store.add_terminal_surface(ws, None).await.unwrap();
        store
            .add_browser_surface_to_pane(pane, "about:blank".into())
            .await
            .unwrap();
        let (_, split) = store
            .split_pane(pane, SplitDirection::Vertical)
            .await
            .unwrap();
        let workspace = store.get_workspace(ws).await.unwrap();
        let tabs = pane_surfaces(&workspace, pane)
            .into_iter()
            .chain(pane_surfaces(&workspace, split));
        let mut sessions = HashSet::new();
        for tab in tabs {
            match tab.kind {
                SurfaceKind::SshTerminal { cwd, tmux_session } => {
                    assert_eq!(cwd.as_deref(), Some("/srv/a ' $literal"));
                    assert!(sessions.insert(tmux_session.unwrap()));
                }
                SurfaceKind::Browser { .. } => {}
                _ => panic!("local surface in remote workspace"),
            }
        }
        assert_eq!(sessions.len(), 4);
        assert!(store
            .add_terminal_surface_to_pane_with_shell(pane, None, Some("/bin/sh".into()))
            .await
            .is_none());
        let local = store.create_workspace(None, "/tmp".into()).await;
        let local_pane = first_pane(&store.get_workspace(local).await.unwrap());
        assert!(
            store
                .add_terminal_surface_to_pane_with_shell(local_pane, None, Some("/bin/sh".into()))
                .await
                .is_some(),
            "earlier SSH workspace must not reject a local shell override"
        );
    }

    #[tokio::test]
    async fn ssh_location_moves_imports_and_editor_rejection_preserve_state() {
        let store = StateStore::new_lazy(State::default());
        let (remote, pane, tab) = ssh_workspace(&store).await;
        let (_, other_remote, _) = ssh_workspace(&store).await;
        let local = store.create_workspace(None, "/tmp".into()).await;
        let ws = store.get_workspace(local).await.unwrap();
        let local_pane = first_pane(&ws);
        let local_tab = first_pane_active_surface(&ws);
        let before = format!("{:?}", store.snapshot().await);
        for destination in [local_pane, other_remote] {
            assert!(store
                .move_surface_to_pane(pane, tab, destination, 0)
                .await
                .is_none());
            assert!(store
                .split_surface_into_pane(pane, tab, destination, SplitDirection::Horizontal)
                .await
                .is_none());
        }
        assert!(store
            .move_surface_to_pane(local_pane, local_tab, pane, 0)
            .await
            .is_none());
        assert!(store
            .add_editor_surface_to_pane(pane, "/tmp".into())
            .await
            .is_none());
        let remote_tab =
            pane_surfaces(&store.get_workspace(remote).await.unwrap(), pane)[0].clone();
        for (destination, payload) in [
            (pane, PaneSurface::terminal("local", None)),
            (local_pane, remote_tab),
        ] {
            assert!(store
                .import_surface_to_pane(destination, payload.clone(), 0)
                .await
                .is_none());
            assert!(store
                .split_imported_surface_into_pane(destination, payload, SplitDirection::Vertical)
                .await
                .is_none());
        }
        assert_eq!(format!("{:?}", store.snapshot().await), before);
        let (_, split) = store
            .split_pane(pane, SplitDirection::Vertical)
            .await
            .unwrap();
        assert!(store
            .move_surface_to_pane(pane, tab, split, 0)
            .await
            .is_some());
    }

    #[tokio::test]
    async fn ssh_rejects_local_agent_metadata_and_validates_forward_updates() {
        let store = StateStore::new_lazy(State::default());
        let (ws, pane, tab) = ssh_workspace(&store).await;
        assert!(store.is_ssh_surface(tab).await);
        assert!(!store.is_ssh_surface(SurfaceId::new()).await);
        assert_eq!(
            store
                .report_agent_screen_signals(tab, Some("Codex\npress / for commands"), None)
                .await,
            Some((ws, Some(AgentStatus::Idle)))
        );
        assert!(store
            .set_agent_activity(
                tab,
                Some(AgentPresence::new(
                    "claude",
                    flowmux_core::AgentActivity::Running,
                    Some(42)
                ))
            )
            .await
            .is_none());
        let report = AgentStatusReport {
            turn_outcome: None,
            pending_waits: None,
            name: "claude".into(),
            status: Some(AgentStatus::Working),
            activity: None,
            pid: Some(42),
            source: Some("flowmux:hook".into()),
            seq: Some(1),
            message: None,
            custom_status: None,
            session_id: Some("local-session".into()),
            session_name: None,
            messaging_socket: None,
        };
        assert!(store.report_agent_status(tab, report).await.is_none());
        assert!(store
            .reconcile_process_agents(&[(tab, Some("claude"))])
            .await
            .is_empty());
        let lifecycle = store
            .report_agent_lifecycle_with_visibility(
                tab,
                "claude",
                Some(42),
                Some(2),
                "local-session",
                AgentLifecycleEvent::ProgressObserved {
                    status_text: "working".into(),
                },
                false,
            )
            .await;
        assert_eq!(lifecycle, AgentLifecycleResult::default());
        assert!(store.live_agent_presences().await.is_empty());
        assert!(store
            .agent_process_reconciliation_snapshot(&[tab])
            .await
            .is_empty());
        let workspace = store.get_workspace(ws).await.unwrap();
        let agent = workspace.surfaces[0]
            .root_pane
            .agent_presence_for_surface(tab)
            .unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
        assert_eq!(agent.pid, None);
        assert_eq!(agent.session_id, None);
        let located = store.located_agent_presence(tab).await.unwrap();
        assert_eq!(located.workspace, ws);
        assert_eq!(located.pane, pane);
        assert_eq!(located.surface, tab);
        assert_eq!(located.presence, agent);
        let tree = flowmux_ipc::protocol::describe_workspaces(&[workspace]);
        assert_eq!(
            tree[0].panes[0].tabs[0].agent.as_ref().unwrap().name,
            "codex"
        );
        assert_eq!(
            store
                .report_agent_screen_signals(tab, None, Some("Codex Action Required"))
                .await,
            Some((ws, Some(AgentStatus::Blocked)))
        );
        assert_eq!(
            store.report_agent_screen_signals(tab, None, None).await,
            Some((ws, None))
        );
        assert!(store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .agent_presence_for_surface(tab)
            .is_none());
        assert!(store.located_agent_presence(tab).await.is_none());
        let forward = flowmux_core::SshForwardSpec {
            id: SurfaceId::new().0,
            remote_port: 3000,
            local_port: None,
            https: false,
        };
        store
            .set_ssh_forwards(ws, vec![forward.clone()])
            .await
            .unwrap();
        assert!(store
            .set_ssh_forwards(ws, vec![forward.clone(), forward.clone()])
            .await
            .is_err());
        let mut invalid = forward.clone();
        invalid.remote_port = 0;
        assert!(store.set_ssh_forwards(ws, vec![invalid]).await.is_err());
        assert_eq!(
            store
                .get_workspace(ws)
                .await
                .unwrap()
                .ssh_config()
                .unwrap()
                .forwards,
            vec![forward]
        );
        assert_eq!(
            store
                .set_ssh_cwd(pane, SurfaceId::new(), "/srv/nope".into())
                .await,
            None
        );
        let binding = "flowmux-ssh-preview://test-forward/path?query=1#fragment";
        let (_, preview) = store
            .add_browser_surface_to_pane(pane, binding.into())
            .await
            .unwrap();
        assert_eq!(
            store
                .update_browser_url(pane, preview, "http://127.0.0.1:1234/path".into())
                .await,
            None
        );
        let (_, browser) = store
            .add_browser_surface_to_pane(pane, "about:blank".into())
            .await
            .unwrap();
        assert_eq!(
            store
                .update_browser_url(pane, browser, "https://example.com".into())
                .await,
            Some(ws)
        );
        let workspace = store.get_workspace(ws).await.unwrap();
        assert!(
            matches!(&workspace.surfaces[0].root_pane.find_surface_ref(pane, preview).unwrap().kind,
            SurfaceKind::Browser { initial_url: Some(url) } if url == binding)
        );
    }

    fn first_pane(ws: &Workspace) -> PaneId {
        ws.surfaces[0].root_pane.first_leaf_id().unwrap()
    }

    fn first_pane_tab_count(ws: &Workspace) -> usize {
        let Pane::Leaf { content, .. } = &ws.surfaces[0].root_pane else {
            panic!("expected single leaf")
        };
        match content {
            PaneContent::Tabs { surfaces, .. } => surfaces.len(),
            PaneContent::Terminal { .. } | PaneContent::Browser { .. } => 1,
        }
    }

    fn first_pane_active_surface(ws: &Workspace) -> SurfaceId {
        let pane = first_pane(ws);
        ws.surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .expect("expected active surface")
    }

    #[tokio::test]
    async fn managed_agent_view_is_unique_and_binding_survives_move() {
        let store = StateStore::new_lazy(State::default());
        let workspace = store.create_workspace(None, "/tmp".into()).await;
        let initial = store.get_workspace(workspace).await.unwrap();
        let pane = first_pane(&initial);
        let shell = first_pane_active_surface(&initial);
        let binding = flowmux_core::AgentViewBinding {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
        };
        let opened = store
            .ensure_agent_view(pane, binding, "Agent".into(), "/tmp/agent".into())
            .await
            .unwrap();
        assert!(opened.3);
        assert_eq!(
            store.agent_view(binding).await,
            Some((workspace, pane, opened.2))
        );
        let (_, destination) = store
            .split_pane(pane, flowmux_core::SplitDirection::Vertical)
            .await
            .unwrap();
        let reused = store
            .ensure_agent_view(destination, binding, "ignored".into(), "/ignored".into())
            .await
            .unwrap();
        assert_eq!(reused, (workspace, pane, opened.2, false));
        store
            .move_surface_to_pane(pane, opened.2, destination, usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            store.surface_agent_binding(destination, opened.2).await,
            Some(binding)
        );
        assert_eq!(store.surface_agent_binding(pane, shell).await, None);
        assert_eq!(
            store.agent_view(binding).await,
            Some((workspace, destination, opened.2))
        );
        assert_eq!(
            store.surface_title(destination, opened.2).await.as_deref(),
            Some("Agent")
        );
        assert!(store
            .ensure_agent_view(PaneId::new(), binding, "Agent".into(), "/tmp".into())
            .await
            .is_err());
        let config = flowmux_core::SshWorkspaceConfig {
            target: flowmux_core::SshTarget::parse("devbox").unwrap(),
            cwd: None,
            tmux: false,
            forwards: vec![],
        };
        let remote = store.create_ssh_workspace(None, config).await.unwrap();
        let remote_pane = first_pane(&store.get_workspace(remote).await.unwrap());
        assert!(store
            .ensure_agent_view(remote_pane, binding, "Agent".into(), "/tmp".into())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn screen_retry_context_refines_quota_without_resolving_it() {
        use flowmux_core::{
            AgentEvidenceSource, AgentRetryState, AgentWaitActor, AgentWaitContext, AgentWaitReason,
        };
        let store = StateStore::new_lazy(State::default());
        let workspace = store.create_workspace(None, "/tmp".into()).await;
        let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
        let wait = |context| AgentLifecycleEvent::SessionWaitStarted {
            scope: None,
            reason: AgentWaitReason::Quota,
            context,
            outcome: Some(flowmux_core::AgentTurnOutcome::Failed),
            message: None,
            status_text: "Usage limit reached".into(),
        };
        let id = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(1),
                "session",
                wait(None),
                false,
            )
            .await
            .notification_id
            .unwrap();
        assert!(
            store
                .claim_agent_notification(surface, "claude", "session", id)
                .await
        );
        let before = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        let auto = "Claude Code\n────────────────\n❯ \n────────────────\n  ⚠ Usage limit reached · limit resets 4:10pm\n    Continuing automatically at 4:10pm · Esc to cancel · /usage-credits to continue now\n  ⏸ manual mode on";
        let manual = "⏺ Automatic continue cancelled · /rate-limit-options to re-arm\n────────────────\n❯ \n────────────────\n  ⏸ manual mode on";
        for (screen, retry, actor) in [
            (auto, AgentRetryState::Automatic, AgentWaitActor::External),
            (manual, AgentRetryState::Manual, AgentWaitActor::User),
        ] {
            store
                .report_agent_screen_signals_with_visibility(surface, Some(screen), None, false)
                .await;
            let presence = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            let summary = presence.pending_waits[0];
            assert_eq!((summary.retry, summary.actor), (retry, actor));
            assert_eq!(
                summary.context_evidence.unwrap().source,
                AgentEvidenceSource::Screen
            );
            assert_eq!(summary.since, before.pending_waits[0].since);
            assert_eq!(summary.count, 1);
            assert_eq!(presence.activity, flowmux_core::AgentActivity::NeedsInput);
            assert_eq!(presence.seq, Some(1));
            assert_eq!(presence.source, before.source);
            assert_eq!(presence.status_evidence, before.status_evidence);
            assert_eq!(presence.turn_outcome, before.turn_outcome);
            assert_eq!(presence.seen, before.seen);
            assert!(flowmux_core::agent_status_tooltip(
                "agent",
                presence.status_text().unwrap(),
                presence.status_evidence,
                &presence.pending_waits
            )
            .contains("retry inferred from screen"));
            store
                .report_agent_screen_signals_with_visibility(surface, Some(screen), None, false)
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .pending_waits,
                presence.pending_waits
            );
        }
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(2),
                "session",
                wait(None),
                false,
            )
            .await;
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .pending_waits[0]
                .retry,
            AgentRetryState::Manual
        );
        store
            .report_agent_screen_signals_with_visibility(surface, None, None, false)
            .await;
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .pending_waits[0]
                .retry,
            AgentRetryState::Manual
        );
        store
            .report_agent_screen_signals_with_visibility(
                surface,
                Some("────────────────\n❯ draft only\n────────────────\n  ⏸ manual mode on"),
                None,
                false,
            )
            .await;
        let unknown = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(unknown.pending_waits[0].retry, AgentRetryState::Unknown);
        assert!(unknown.pending_waits[0].context_evidence.is_none());
        assert_eq!(unknown.activity, flowmux_core::AgentActivity::NeedsInput);
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(3),
                "session",
                wait(Some(AgentWaitContext {
                    actor: AgentWaitActor::External,
                    retry: AgentRetryState::Automatic,
                })),
                false,
            )
            .await;
        store
            .report_agent_screen_signals_with_visibility(surface, Some(manual), None, false)
            .await;
        let native = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(native.pending_waits[0].retry, AgentRetryState::Automatic);
        assert!(native.pending_waits[0].context_evidence.is_none());
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(4),
                "session",
                AgentLifecycleEvent::SessionWaitResolved {
                    scope: None,
                    resume: true,
                    status_text: "Resumed".into(),
                },
                false,
            )
            .await;
        assert!(store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence
            .pending_waits
            .is_empty());
    }

    #[tokio::test]
    async fn retry_screen_does_not_reclassify_questions_or_reuse_an_old_frame() {
        use flowmux_core::{AgentRetryState, AgentWaitReason};
        let store = StateStore::new_lazy(State::default());
        let workspace = store.create_workspace(None, "/tmp".into()).await;
        let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
        let screen = "Claude Code\n────────────────\n❯ \n────────────────\n  ⚠ Usage limit reached · limit resets 4:10pm\n    Continuing automatically at 4:10pm · Esc to cancel";
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(1),
                "session",
                AgentLifecycleEvent::PermissionWaitStarted {
                    scope: None,
                    reason: AgentWaitReason::Question,
                    message: None,
                    status_text: "Waiting for answer".into(),
                },
                false,
            )
            .await;
        let question = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        store
            .report_agent_screen_signals_with_visibility(surface, Some(screen), None, false)
            .await;
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .pending_waits,
            question.pending_waits
        );
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(2),
                "session",
                AgentLifecycleEvent::SessionWaitStarted {
                    scope: None,
                    reason: AgentWaitReason::Quota,
                    context: None,
                    outcome: None,
                    message: None,
                    status_text: "Usage limit reached".into(),
                },
                false,
            )
            .await;
        store
            .report_agent_screen_signals_with_visibility(surface, Some(screen), None, false)
            .await;
        let presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert!(presence
            .pending_waits
            .iter()
            .all(|wait| wait.retry == AgentRetryState::Unknown));
        assert_eq!(presence.pending_waits.len(), 2);
        assert_eq!(presence.status_text(), Some("Multiple waits"));
        let fresh = screen.replace("4:10pm", "4:11pm");
        store
            .report_agent_screen_signals_with_visibility(surface, Some(&fresh), None, false)
            .await;
        let refined = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(refined.pending_waits.len(), 2);
        assert_eq!(refined.pending_waits[0], question.pending_waits[0]);
        assert_eq!(refined.pending_waits[1].retry, AgentRetryState::Automatic);
        assert_eq!(refined.status_text(), Some("Multiple waits"));
    }

    #[tokio::test]
    async fn removing_workspace_retires_unclaimed_completion_receipt() {
        let store = StateStore::new_lazy(State::default());
        let workspace = store.create_workspace(None, "/tmp".into()).await;
        let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
        let id = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(1),
                "session",
                AgentLifecycleEvent::TurnStopped {
                    message: None,
                    status_text: "Completed".into(),
                },
                false,
            )
            .await
            .notification_id
            .unwrap();
        assert!(store.remove_workspace(workspace).await);
        assert!(
            !store
                .claim_agent_notification(surface, "claude", "session", id)
                .await
        );
    }

    #[tokio::test]
    async fn completion_notification_identity_tracks_accepted_work_boundaries() {
        let store = StateStore::new_lazy(State::default());
        let workspace = store.create_workspace(None, "/tmp".into()).await;
        let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
        let stop = || AgentLifecycleEvent::TurnStopped {
            message: Some("same response".into()),
            status_text: "Completed".into(),
        };
        let first = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(1),
                "session",
                stop(),
                false,
            )
            .await
            .notification_id
            .expect("completion needs a causal identity");
        assert!(
            store
                .claim_agent_notification(surface, "claude", "session", first)
                .await
        );
        let repeat = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(2),
                "session",
                stop(),
                false,
            )
            .await;
        assert_eq!(repeat.notification_id, Some(first));
        assert!(
            !store
                .claim_agent_notification(surface, "claude", "session", first)
                .await
        );
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(3),
                "session",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text: "Starting turn".into(),
                },
                false,
            )
            .await;
        assert!(
            !store
                .claim_agent_notification(surface, "claude", "session", first)
                .await
        );
        let second = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(4),
                "session",
                stop(),
                false,
            )
            .await
            .notification_id
            .unwrap();
        assert_ne!(
            first, second,
            "equal response text in a new turn must remain distinct"
        );
        // Leave the second effect unclaimed, then observe fresh work without a
        // native prompt hook. Its delayed effect must not fire during new work.
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(5),
                "session",
                AgentLifecycleEvent::ProgressObserved {
                    status_text: "Working".into(),
                },
                false,
            )
            .await;
        assert!(
            !store
                .claim_agent_notification(surface, "claude", "session", second)
                .await
        );
        let third = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(6),
                "session",
                stop(),
                false,
            )
            .await
            .notification_id
            .unwrap();
        assert_ne!(second, third);
        assert!(
            store
                .claim_agent_notification(surface, "claude", "session", third)
                .await
        );
        store
            .report_agent_screen_signals_with_visibility(
                surface,
                Some("Claude Code\n• Working (1s • esc to interrupt)\n❯"),
                None,
                false,
            )
            .await;
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .activity,
            flowmux_core::AgentActivity::Idle
        );
        assert!(
            !store
                .claim_agent_notification(surface, "claude", "session", third)
                .await
        );
        let fourth = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(7),
                "session",
                stop(),
                false,
            )
            .await
            .notification_id
            .unwrap();
        assert_eq!(
            third, fourth,
            "a rejected screen spinner must not reopen completion"
        );
        let progress = AgentStatusReport {
            name: "claude".into(),
            activity: Some(flowmux_core::AgentActivity::Running),
            source: Some("flowmux:hook".into()),
            session_id: Some("session".into()),
            seq: Some(8),
            status: None,
            pid: None,
            message: None,
            custom_status: None,
            pending_waits: None,
            turn_outcome: None,
            session_name: None,
            messaging_socket: None,
        };
        store
            .report_agent_status_with_visibility(surface, progress, false)
            .await;
        assert!(
            !store
                .claim_agent_notification(surface, "claude", "session", fourth)
                .await
        );
        let fifth = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                None,
                Some(9),
                "session",
                stop(),
                false,
            )
            .await
            .notification_id
            .unwrap();
        assert_ne!(fourth, fifth);
    }

    #[tokio::test]
    async fn completion_claim_respects_screen_settlement_guards() {
        for (idle_boundary, changed_timer) in [(false, false), (false, true), (true, true)] {
            let new_work = idle_boundary && changed_timer;
            let store = StateStore::new_lazy(State::default());
            let workspace = store.create_workspace(None, "/tmp".into()).await;
            let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    None,
                    Some(1),
                    "session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: Some("turn".into()),
                        status_text: "Starting turn".into(),
                    },
                    false,
                )
                .await;
            let old_screen = "Codex\n• Working (0s • esc to interrupt)";
            store
                .report_agent_screen_signals_with_visibility(surface, Some(old_screen), None, false)
                .await;
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    None,
                    Some(2),
                    "session",
                    AgentLifecycleEvent::CodexTurnStopped {
                        turn_id: "turn".into(),
                        message: None,
                        status_text: "Completed".into(),
                        stop_hook_active: false,
                    },
                    false,
                )
                .await;
            let id = store
                .settle_codex_turn_after_grace(surface, None, Some(2), "session", "turn", false)
                .await
                .notification_id
                .unwrap();
            if idle_boundary {
                store
                    .report_agent_screen_signals_with_visibility(
                        surface,
                        Some("• Response\n› Ask Codex to do anything\n  gpt-6-astra · ~/work"),
                        None,
                        false,
                    )
                    .await;
            }
            let screen = if changed_timer {
                "Codex\n• Working (1s • esc to interrupt)"
            } else {
                old_screen
            };
            store
                .report_agent_screen_signals_with_visibility(surface, Some(screen), None, false)
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .activity,
                if new_work {
                    flowmux_core::AgentActivity::Running
                } else {
                    flowmux_core::AgentActivity::Idle
                }
            );
            assert_eq!(
                store
                    .claim_agent_notification(surface, "codex", "session", id)
                    .await,
                !new_work,
                "only accepted new work can invalidate a delayed completion effect"
            );
        }
    }

    #[tokio::test]
    async fn pending_notification_claim_survives_repeats_and_ends_with_its_request() {
        use flowmux_core::AgentWaitReason;
        for kind in 0..3 {
            let store = StateStore::new_lazy(State::default());
            let workspace = store
                .create_workspace(Some("notification claim".into()), "/tmp".into())
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
            let wait = match kind {
                0 => AgentLifecycleEvent::WaitStarted {
                    reason: AgentWaitReason::Question,
                    item_id: "question".into(),
                    message: None,
                    status_text: "Question".into(),
                },
                1 => AgentLifecycleEvent::PermissionWaitStarted {
                    reason: AgentWaitReason::Approval,
                    scope: None,
                    message: None,
                    status_text: "Permission".into(),
                },
                _ => AgentLifecycleEvent::SessionWaitStarted {
                    reason: AgentWaitReason::Quota,
                    context: None,
                    outcome: None,
                    scope: Some("quota".into()),
                    message: None,
                    status_text: "Quota".into(),
                },
            };
            let first = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(1),
                    "session",
                    wait.clone(),
                    false,
                )
                .await
                .notification_id
                .unwrap();
            assert!(
                store
                    .claim_agent_notification(surface, "claude", "session", first)
                    .await
            );
            assert!(
                !store
                    .claim_agent_notification(surface, "claude", "other-session", first)
                    .await
            );
            let repeated = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(2),
                    "session",
                    wait.clone(),
                    false,
                )
                .await;
            // Tool ids are rejected as duplicates; scope reminders may update their
            // text, but keep the same effect identity and already-claimed bit.
            if kind == 0 {
                assert!(repeated.workspace.is_none());
            } else {
                assert_eq!(repeated.notification_id, Some(first));
            }
            assert!(
                !store
                    .claim_agent_notification(surface, "claude", "session", first)
                    .await
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(3),
                    "session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "Next turn".into(),
                    },
                    false,
                )
                .await;
            let next = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(4),
                    "session",
                    wait,
                    false,
                )
                .await
                .notification_id
                .unwrap();
            assert_ne!(first, next);
            assert!(
                !store
                    .claim_agent_notification(surface, "claude", "session", first)
                    .await,
                "a delayed effect cannot claim a replacement request"
            );
            assert!(
                store
                    .claim_agent_notification(surface, "claude", "session", next)
                    .await
            );
        }
    }

    async fn assert_agent_lifecycle(agent: &str, initial_status: AgentStatus) {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(
                Some(format!("{agent}-lifecycle")),
                std::path::PathBuf::from(format!("/tmp/{agent}-lifecycle")),
            )
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let report = |status, activity, seq| AgentStatusReport {
            turn_outcome: None,
            pending_waits: None,
            name: agent.into(),
            status: Some(status),
            activity,
            pid: None,
            source: Some("flowmux:hook".into()),
            seq: Some(seq),
            message: None,
            custom_status: None,
            session_id: Some(format!("{agent}-session")),
            session_name: None,
            messaging_socket: None,
        };

        store
            .report_agent_status_with_visibility(surface, report(initial_status, None, 1), true)
            .await;
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(initial_status),
            "{agent}: session start"
        );

        store
            .report_agent_status_with_visibility(
                surface,
                report(
                    AgentStatus::Working,
                    Some(flowmux_core::AgentActivity::Running),
                    2,
                ),
                true,
            )
            .await;
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working),
            "{agent}: running"
        );

        store
            .report_agent_status_with_visibility(
                surface,
                report(
                    AgentStatus::Blocked,
                    Some(flowmux_core::AgentActivity::NeedsInput),
                    3,
                ),
                false,
            )
            .await;
        assert_eq!(
            store.workspace_agent_attention_status(ws_id).await,
            Some(AgentStatus::Blocked),
            "{agent}: hidden input request raises attention"
        );

        store.set_active_workspace(Some(ws_id)).await;
        assert_eq!(
            store.workspace_agent_attention_status(ws_id).await,
            Some(AgentStatus::Blocked),
            "{agent}: opening the workspace does not resolve the request"
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked),
            "{agent}: acknowledgement preserves the blocked state"
        );

        store
            .report_agent_status_with_visibility(
                surface,
                report(
                    AgentStatus::Working,
                    Some(flowmux_core::AgentActivity::Running),
                    4,
                ),
                true,
            )
            .await;
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working),
            "{agent}: resumed"
        );

        store.set_active_workspace(None).await;
        store
            .report_agent_status_with_visibility(
                surface,
                report(
                    AgentStatus::Idle,
                    Some(flowmux_core::AgentActivity::Idle),
                    5,
                ),
                false,
            )
            .await;
        assert_eq!(
            store.workspace_agent_attention_status(ws_id).await,
            Some(AgentStatus::Done),
            "{agent}: hidden completion raises a done alert"
        );

        store.set_active_workspace(Some(ws_id)).await;
        assert_eq!(
            store.workspace_agent_attention_status(ws_id).await,
            None,
            "{agent}: opening the completed workspace clears the alert"
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle),
            "{agent}: acknowledged completion settles to idle"
        );

        assert_eq!(store.set_agent_activity(surface, None).await, Some(ws_id));
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            None,
            "{agent}: exit clears presence"
        );
    }

    #[tokio::test]
    async fn create_workspace_sets_order_active_surface_and_color() {
        let store = StateStore::new_lazy(State::default());
        let root = std::path::PathBuf::from("/tmp/demo");
        let id = store.create_workspace(None, root.clone()).await;

        let state = store.snapshot().await;
        assert_eq!(state.workspace_order, vec![id]);
        assert_eq!(state.active_workspace, Some(id));
        assert_eq!(state.workspaces.len(), 1);
        let ws = &state.workspaces[0];
        assert_eq!(ws.name, "demo");
        assert!(ws.color.as_deref().is_some_and(|c| c.starts_with('#')));
        assert_eq!(ws.surfaces.len(), 1);
        assert!(matches!(
            &ws.surfaces[0].kind,
            SurfaceKind::Terminal { cwd: Some(cwd), .. } if cwd == &root
        ));
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        assert_eq!(surfaces[0].title, "demo");
        assert!(!surfaces[0].title_locked);
    }

    #[tokio::test]
    async fn create_workspace_colors_stay_distinct_until_palette_exhausted() {
        let store = StateStore::new_lazy(State::default());
        let n = flowmux_core::WORKSPACE_PALETTE.len();
        for i in 0..n {
            store
                .create_workspace(None, std::path::PathBuf::from(format!("/tmp/ws{i}")))
                .await;
        }
        let state = store.snapshot().await;
        let colors: Vec<String> = state
            .workspaces
            .iter()
            .filter_map(|w| w.color.clone())
            .collect();
        let mut unique = colors.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            n,
            "first {n} workspaces should all differ: {colors:?}"
        );
    }

    #[tokio::test]
    async fn report_agent_status_surfaces_in_workspace_tree() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let result = store
            .report_agent_status(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "claude".into(),
                    status: Some(AgentStatus::Working),
                    activity: Some(flowmux_core::AgentActivity::Running),
                    pid: Some(42),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: None,
                    custom_status: None,
                    session_id: None,
                    session_name: None,
                    messaging_socket: None,
                },
            )
            .await;
        assert_eq!(result, Some((ws_id, Some(AgentStatus::Working))));

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "claude");
        assert_eq!(agent.status, AgentStatus::Working);
    }

    #[tokio::test]
    async fn workspace_activation_keeps_unresolved_blocked_attention() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);
        store.set_active_workspace(None).await;

        store
            .report_agent_status(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "codex".into(),
                    status: Some(AgentStatus::Blocked),
                    activity: Some(flowmux_core::AgentActivity::NeedsInput),
                    pid: None,
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: Some("approval needed".into()),
                    custom_status: None,
                    session_id: None,
                    session_name: None,
                    messaging_socket: None,
                },
            )
            .await;

        assert_eq!(
            store.workspace_agent_attention_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );
        store.set_active_workspace(Some(ws_id)).await;
        assert_eq!(
            store.workspace_agent_attention_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );
    }

    #[tokio::test]
    async fn claude_lifecycle_start_running_blocked_resumed_completed_exit() {
        assert_agent_lifecycle("claude", AgentStatus::Idle).await;
    }

    #[tokio::test]
    async fn codex_lifecycle_unknown_running_blocked_resumed_completed_exit() {
        assert_agent_lifecycle("codex", AgentStatus::Unknown).await;
    }

    #[tokio::test]
    async fn newer_native_start_reopens_an_ended_same_pid_session_epoch() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let pid = std::process::id();
        let start = |seq| AgentStatusReport {
            turn_outcome: None,
            pending_waits: None,
            name: "claude".into(),
            status: Some(AgentStatus::Idle),
            activity: Some(flowmux_core::AgentActivity::Idle),
            pid: Some(pid),
            source: Some("flowmux:hook".into()),
            seq: Some(seq),
            message: None,
            custom_status: Some("Ready".into()),
            session_id: Some("session-1".into()),
            session_name: None,
            messaging_socket: None,
        };

        assert!(store
            .report_agent_status_with_visibility(surface, start(1), true)
            .await
            .is_some());
        assert!(store
            .end_agent_session(surface, "claude", Some(2), Some("session-1"), Some(pid))
            .await
            .is_some());
        assert!(store
            .report_agent_status_with_visibility(surface, start(2), true)
            .await
            .is_none());
        assert!(store.located_agent_presence(surface).await.is_none());

        assert!(store
            .report_agent_status_with_visibility(surface, start(3), true)
            .await
            .is_some());
        let presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(presence.status, AgentStatus::Idle);
        assert_eq!(presence.custom_status.as_deref(), Some("Ready"));
        assert_eq!(presence.pid, Some(pid));
        assert_eq!(presence.session_id.as_deref(), Some("session-1"));

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(pid),
                    Some(2),
                    "session-1",
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "stale work".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
    }

    #[tokio::test]
    async fn nested_agent_exit_allows_only_the_restored_outer_process_to_reactivate() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let outer_pid = std::process::id();

        store
            .report_agent_status_with_visibility(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "claude".into(),
                    status: Some(AgentStatus::Idle),
                    activity: Some(flowmux_core::AgentActivity::Idle),
                    pid: Some(outer_pid),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: None,
                    custom_status: Some("Ready".into()),
                    session_id: Some("outer-session".into()),
                    session_name: None,
                    messaging_socket: None,
                },
                true,
            )
            .await;
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(outer_pid),
                Some(2),
                "outer-session",
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: Some("outer approval".into()),
                    status_text: "Waiting for permission".into(),
                    scope: None,
                },
                true,
            )
            .await;

        // A process poll can observe the nested Codex before its SessionStart
        // hook arrives. Since the still-live outer hook identity also appears
        // in the subtree, process truth must not displace or tombstone it.
        assert!(store
            .reconcile_process_agent_candidates(&[(surface, vec!["codex", "claude"])])
            .await
            .is_empty());
        let before_inner_start = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(before_inner_start.name, "claude");
        assert_eq!(before_inner_start.source.as_deref(), Some("flowmux:hook"));
        assert_eq!(
            before_inner_start.session_id.as_deref(),
            Some("outer-session")
        );

        store
            .report_agent_status_with_visibility(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "codex".into(),
                    status: Some(AgentStatus::Unknown),
                    activity: None,
                    pid: None,
                    source: Some("flowmux:hook".into()),
                    seq: Some(3),
                    message: None,
                    custom_status: Some("Ready".into()),
                    session_id: Some("inner-session".into()),
                    session_name: None,
                    messaging_socket: None,
                },
                true,
            )
            .await;

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(outer_pid),
                    Some(4),
                    "outer-session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "must not replace Codex".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .name,
            "codex"
        );

        assert!(store
            .end_agent_session(surface, "codex", Some(5), Some("inner-session"), None)
            .await
            .is_some());
        assert_eq!(
            store
                .reconcile_process_agent_candidates(&[(surface, vec!["claude"])])
                .await,
            vec![(ws_id, Some(AgentStatus::Idle))]
        );
        let resumed = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(outer_pid),
                Some(6),
                "outer-session",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text: "Outer resumed".into(),
                },
                true,
            )
            .await;
        assert_eq!(resumed.workspace, Some(ws_id));
        let presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(presence.name, "claude");
        assert_eq!(presence.status, AgentStatus::Working);
        assert_eq!(presence.source.as_deref(), Some("flowmux:hook"));
        assert_eq!(presence.pid, Some(outer_pid));
        assert_eq!(presence.session_id.as_deref(), Some("outer-session"));
    }

    #[tokio::test]
    async fn same_agent_nested_pid_switches_owner_then_reactivates_the_outer_process() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let outer_pid = std::process::id();
        let inner_pid = u32::MAX;
        let start = |session: &str, pid, seq| AgentStatusReport {
            turn_outcome: None,
            pending_waits: None,
            name: "codex".into(),
            status: Some(AgentStatus::Unknown),
            activity: None,
            pid: Some(pid),
            source: Some("flowmux:hook".into()),
            seq: Some(seq),
            message: None,
            custom_status: Some("Ready".into()),
            session_id: Some(session.into()),
            session_name: None,
            messaging_socket: None,
        };

        store
            .report_agent_status_with_visibility(
                surface,
                start("outer-session", outer_pid, 1),
                true,
            )
            .await;
        store
            .report_agent_status_with_visibility(
                surface,
                start("inner-session", inner_pid, 2),
                true,
            )
            .await;
        let inner = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(inner.pid, Some(inner_pid));
        assert_eq!(inner.session_id.as_deref(), Some("inner-session"));

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(outer_pid),
                    Some(3),
                    "outer-session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: Some("outer-turn".into()),
                        status_text: "must not replace inner Codex".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );

        assert!(store
            .end_agent_session(
                surface,
                "codex",
                Some(4),
                Some("inner-session"),
                Some(inner_pid),
            )
            .await
            .is_some());
        assert_eq!(
            store
                .reconcile_process_agent_candidates(&[(surface, vec!["codex"])])
                .await,
            vec![(ws_id, Some(AgentStatus::Idle))]
        );
        let resumed = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(outer_pid),
                Some(5),
                "outer-session",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("outer-turn".into()),
                    status_text: "Outer resumed".into(),
                },
                true,
            )
            .await;
        assert_eq!(resumed.workspace, Some(ws_id));
        let outer = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(outer.status, AgentStatus::Working);
        assert_eq!(outer.pid, Some(outer_pid));
        assert_eq!(outer.session_id.as_deref(), Some("outer-session"));
        assert_eq!(outer.source.as_deref(), Some("flowmux:hook"));
    }

    #[tokio::test]
    async fn response_outcomes_are_typed_and_clear_on_a_new_turn() {
        for (agent, event, expected) in [
            (
                "claude",
                serde_json::json!({"event":"turn_stopped", "status_text":"Completed"}),
                "completed",
            ),
            (
                "claude",
                serde_json::json!({"event":"session_wait_started", "scope":"api_failure", "reason":"api_failure", "outcome":"failed", "status_text":"API request failed"}),
                "failed",
            ),
            (
                "codex",
                serde_json::json!({"event":"codex_turn_stopped", "turn_id":"turn", "status_text":"Completed"}),
                "completed",
            ),
            (
                "codex",
                serde_json::json!({"event":"codex_turn_interrupted", "turn_id":"turn", "status_text":"Turn interrupted"}),
                "canceled",
            ),
        ] {
            let store = StateStore::new_lazy(State::default());
            let workspace = store
                .create_workspace(Some("outcome".into()), "/tmp/outcome".into())
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
            let start = |turn: &str| AgentLifecycleEvent::TurnStarted {
                turn_id: Some(turn.into()),
                status_text: "Working".into(),
            };
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    agent,
                    Some(42),
                    Some(1),
                    "session",
                    start("turn"),
                    false,
                )
                .await;
            let result = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    agent,
                    Some(42),
                    Some(2),
                    "session",
                    serde_json::from_value(event.clone()).unwrap(),
                    false,
                )
                .await;
            if let Some(settlement) = result.settle_codex_after_grace {
                store
                    .settle_codex_turn_after_grace(
                        surface,
                        Some(42),
                        settlement.stop_seq,
                        "session",
                        &settlement.turn_id,
                        false,
                    )
                    .await;
            }
            let presence = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert_eq!(
                serde_json::to_value(&presence).unwrap()["turn_outcome"],
                expected
            );
            let pane = store.get_workspace(workspace).await.unwrap().surfaces[0]
                .root_pane
                .first_leaf_id()
                .unwrap();
            store.set_active_surface(pane, surface).await;
            assert_eq!(
                serde_json::to_value(
                    store
                        .located_agent_presence(surface)
                        .await
                        .unwrap()
                        .presence
                )
                .unwrap()["turn_outcome"],
                expected
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    agent,
                    Some(42),
                    Some(3),
                    "session",
                    start("next"),
                    false,
                )
                .await;
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    agent,
                    Some(42),
                    Some(2),
                    "session",
                    serde_json::from_value(event).unwrap(),
                    false,
                )
                .await;
            let working = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert_eq!(working.status, AgentStatus::Working);
            assert!(serde_json::to_value(working).unwrap()["turn_outcome"].is_null());
        }
    }

    #[tokio::test]
    async fn pending_wait_reasons_follow_partial_resolution_and_ignore_replays() {
        let store = StateStore::new_lazy(State::default());
        let workspace = store
            .create_workspace(Some("waits".into()), "/tmp/waits".into())
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
        let events = [
            serde_json::json!({"event":"wait_started", "item_id":"question", "reason":"question", "status_text":"Waiting for input"}),
            serde_json::json!({"event":"permission_wait_started", "reason":"approval", "status_text":"Waiting for input"}),
            serde_json::json!({"event":"session_wait_started", "scope":"quota", "reason":"quota", "status_text":"Limit reached"}),
        ];
        for (index, event) in events.into_iter().enumerate() {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(index as u64 + 1),
                    "session",
                    serde_json::from_value(event).unwrap(),
                    false,
                )
                .await;
        }
        let before = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        let before_json = serde_json::to_value(&before).unwrap();
        let waits = before_json["pending_waits"]
            .as_array()
            .expect("live waits must be inspectable");
        assert_eq!(waits.len(), 3);
        for (scope, reason) in [
            ("tool", "question"),
            ("permission", "approval"),
            ("session", "quota"),
        ] {
            let wait = waits.iter().find(|wait| wait["scope"] == scope).unwrap();
            assert_eq!(wait["reason"], reason);
            assert_eq!(
                wait["actor"],
                if scope == "session" {
                    "unknown"
                } else {
                    "user"
                }
            );
            assert_eq!(wait["retry"], "unknown");
            assert_eq!(wait["count"], 1);
            assert!(wait["since"].is_string());
        }
        for (seq, event, remaining) in [
            (
                4,
                serde_json::json!({"event":"tool_batch_finished", "status_text":"Working"}),
                2,
            ),
            (
                5,
                serde_json::json!({"event":"wait_resolved", "item_id":"question"}),
                1,
            ),
        ] {
            let result = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(seq),
                    "session",
                    serde_json::from_value(event).unwrap(),
                    false,
                )
                .await;
            assert_eq!(
                result.workspace,
                Some(workspace),
                "remaining reasons must refresh the UI"
            );
            assert!(!result.completed);
            let presence = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert_eq!(presence.status, AgentStatus::Blocked);
            assert_eq!(presence.status_evidence, before.status_evidence);
            assert_eq!(
                serde_json::to_value(&presence).unwrap()["pending_waits"]
                    .as_array()
                    .unwrap()
                    .len(),
                remaining
            );
        }
        let remaining = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(remaining.status_text(), Some("Usage limit reached"));
        let duplicate = serde_json::json!({"event":"wait_started", "item_id":"question", "reason":"question", "status_text":"Waiting for input"});
        let result = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(6),
                "session",
                serde_json::from_value(duplicate).unwrap(),
                false,
            )
            .await;
        assert_eq!(result, AgentLifecycleResult::default());
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence,
            remaining
        );
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(7),
                "session",
                AgentLifecycleEvent::SessionWaitResolved {
                    scope: Some("quota".into()),
                    status_text: "Working".into(),
                    resume: true,
                },
                false,
            )
            .await;
        let resumed = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(resumed.status, AgentStatus::Working);
        assert!(serde_json::to_value(&resumed)
            .unwrap()
            .get("pending_waits")
            .is_none());
    }

    #[tokio::test]
    async fn duplicate_wait_notifications_preserve_reason_age_and_read_state() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        let ws_id = store
            .create_workspace(None, std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let payloads = [
            serde_json::json!({"event":"wait_started", "item_id":"one", "reason":"question", "status_text":"Waiting for input"}),
            serde_json::json!({"event":"wait_started", "item_id":"two", "reason":"question", "status_text":"Waiting for input"}),
            serde_json::json!({"event":"permission_wait_started", "reason":"question", "status_text":"Waiting for approval"}),
        ];
        for (index, event) in payloads.into_iter().enumerate() {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(index as u64 + 1),
                    "session",
                    serde_json::from_value(event).unwrap(),
                    false,
                )
                .await;
        }
        let before = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(before.status_text(), Some("Waiting for answer"));
        assert_eq!(before.pending_waits.len(), 2);
        assert_eq!(before.pending_waits[0].count, 2);
        assert_eq!(before.pending_waits[1].count, 1);
        // Generic permission notifications cannot turn a known question into
        // an approval or restart the age of the pending scope.
        for seq in [4, 5] {
            let event = serde_json::json!({"event":"permission_wait_started", "reason":"unknown", "status_text":"Waiting for input"});
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(seq),
                    "session",
                    serde_json::from_value(event).unwrap(),
                    true,
                )
                .await;
        }
        let after = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(after.pending_waits, before.pending_waits);
        assert_eq!(after.status_text(), Some("Waiting for answer"));
        assert_eq!(after.status_evidence, before.status_evidence);
        assert!(after.seen);
        assert_eq!(after.status, AgentStatus::Blocked);
        let tooltip = flowmux_core::agent_status_tooltip(
            "agent",
            after.status_text().unwrap(),
            after.status_evidence,
            &after.pending_waits,
        );
        assert!(tooltip.contains("Tool requests: 2"));
        assert!(tooltip.contains("Permission scopes: 1"));
    }

    #[tokio::test]
    async fn quota_wait_context_refines_without_reopening_or_inventing_a_retry() {
        for resume in [false, true] {
            let store = StateStore::new_lazy(State::default());
            let workspace = store.create_workspace(None, "/tmp/waits".into()).await;
            let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
            let failure = serde_json::json!({"event":"session_wait_started", "scope":"quota", "reason":"quota", "outcome":"failed", "status_text":"Limit reached"});
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(1),
                    "session",
                    serde_json::from_value(failure.clone()).unwrap(),
                    false,
                )
                .await;
            let first = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert_eq!(
                serde_json::to_value(&first).unwrap()["pending_waits"][0]["actor"],
                "unknown"
            );
            assert_eq!(
                serde_json::to_value(&first).unwrap()["pending_waits"][0]["retry"],
                "unknown"
            );
            let manual = serde_json::json!({"event":"session_wait_started", "scope":"quota", "reason":"quota", "context":{"actor":"user", "retry":"manual"}, "status_text":"Press Enter to resume"});
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(3),
                    "session",
                    serde_json::from_value(manual).unwrap(),
                    false,
                )
                .await;
            // Older deliveries cannot revert the required action. A later
            // metadata-free duplicate must not erase provider retry evidence.
            for seq in [2, 4] {
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "claude",
                        Some(42),
                        Some(seq),
                        "session",
                        serde_json::from_value(failure.clone()).unwrap(),
                        false,
                    )
                    .await;
            }
            let refined = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            let wait = &serde_json::to_value(&refined).unwrap()["pending_waits"][0];
            assert_eq!(wait["actor"], "user");
            assert_eq!(wait["retry"], "manual");
            assert_eq!(refined.pending_waits[0].since, first.pending_waits[0].since);
            assert_eq!(
                refined.status_text(),
                Some("Usage limit reached; input required")
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(5),
                    "session",
                    AgentLifecycleEvent::SessionWaitResolved {
                        status_text: "Wait ended".into(),
                        resume,
                        scope: Some("quota".into()),
                    },
                    false,
                )
                .await;
            let ended = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert!(ended.pending_waits.is_empty());
            assert_eq!(
                ended.status,
                if resume {
                    AgentStatus::Working
                } else {
                    AgentStatus::Idle
                }
            );
            assert_eq!(
                ended.turn_outcome,
                if resume {
                    None
                } else {
                    Some(flowmux_core::AgentTurnOutcome::Failed)
                }
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(4),
                    "session",
                    serde_json::from_value(failure).unwrap(),
                    false,
                )
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence,
                ended
            );
        }
    }

    #[tokio::test]
    async fn correlated_claude_waits_resolve_only_the_matching_tool() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());

        for (seq, item_id) in [(1, "tool-a"), (2, "tool-b")] {
            let result = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(seq),
                    "session-1",
                    AgentLifecycleEvent::WaitStarted {
                        reason: flowmux_core::AgentWaitReason::Unknown,
                        item_id: item_id.into(),
                        message: None,
                        status_text: "Waiting for approval".into(),
                    },
                    false,
                )
                .await;
            assert_eq!(result.workspace, Some(ws_id));
        }
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Blocked
        );

        let first = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(3),
                "session-1",
                AgentLifecycleEvent::WaitResolved {
                    item_id: "tool-a".into(),
                },
                false,
            )
            .await;
        assert_eq!(first.workspace, Some(ws_id));
        assert!(!first.completed);
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Blocked
        );

        let last = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(4),
                "session-1",
                AgentLifecycleEvent::WaitResolved {
                    item_id: "tool-b".into(),
                },
                false,
            )
            .await;
        assert_eq!(last.workspace, Some(ws_id));
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Working
        );
    }

    #[tokio::test]
    async fn correlated_wait_delivery_is_idempotent_and_resolution_is_final() {
        // Tool-use ids identify invocations, not a count of hook deliveries.
        // Include replay with the same sequence, a new sequence, and no sequence.
        let traces: &[&[(bool, Option<u64>)]] = &[
            &[(true, Some(10)), (true, Some(10)), (false, Some(20))],
            &[(true, Some(10)), (true, Some(11)), (false, Some(20))],
            &[(true, Some(10)), (false, Some(20)), (true, Some(10))],
            &[(true, Some(10)), (false, Some(20)), (true, Some(30))],
            &[(false, Some(20)), (true, Some(10)), (true, Some(11))],
            &[(true, None), (true, None), (false, None)],
            &[(false, None), (true, None), (true, None)],
            &[(true, None), (false, None), (false, None), (true, None)],
        ];
        for trace in traces {
            let store = StateStore::new_lazy_ephemeral(State::default());
            let ws = store.create_workspace(None, "/tmp".into()).await;
            let surface = first_pane_active_surface(&store.get_workspace(ws).await.unwrap());
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    None,
                    "session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "Starting turn".into(),
                    },
                    true,
                )
                .await;
            let mut resolved = false;
            let mut started = false;
            for &(start, seq) in *trace {
                let duplicate = if start { started || resolved } else { resolved };
                let event = if start {
                    AgentLifecycleEvent::WaitStarted {
                        reason: flowmux_core::AgentWaitReason::Unknown,
                        item_id: "tool-a".into(),
                        message: None,
                        status_text: "Waiting for input".into(),
                    }
                } else {
                    AgentLifecycleEvent::WaitResolved {
                        item_id: "tool-a".into(),
                    }
                };
                let result = store
                    .report_agent_lifecycle_with_visibility(
                        surface, "claude", None, seq, "session", event, true,
                    )
                    .await;
                started |= start;
                resolved |= !start;
                assert_eq!(
                    store.workspace_agent_status(ws).await,
                    Some(if resolved {
                        AgentStatus::Working
                    } else {
                        AgentStatus::Blocked
                    }),
                    "trace={trace:?}, event=({start}, {seq:?})"
                );
                if duplicate {
                    assert_eq!(result, AgentLifecycleResult::default(), "trace={trace:?}");
                }
            }
            // The resolution belongs to this turn, not a later invocation.
            for (seq, event, status) in [
                (
                    100,
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "Starting turn".into(),
                    },
                    AgentStatus::Working,
                ),
                (
                    101,
                    AgentLifecycleEvent::WaitStarted {
                        reason: flowmux_core::AgentWaitReason::Unknown,
                        item_id: "tool-a".into(),
                        message: None,
                        status_text: "Waiting for input".into(),
                    },
                    AgentStatus::Blocked,
                ),
            ] {
                assert_eq!(
                    store
                        .report_agent_lifecycle_with_visibility(
                            surface,
                            "claude",
                            None,
                            Some(seq),
                            "session",
                            event,
                            true,
                        )
                        .await
                        .workspace,
                    Some(ws)
                );
                assert_eq!(store.workspace_agent_status(ws).await, Some(status));
            }
            assert!(store
                .end_agent_session(surface, "claude", Some(102), Some("session"), None)
                .await
                .is_some());
            assert!(store.agents.lifecycle.lock().await.waits.is_empty());
        }
    }

    #[tokio::test]
    async fn non_resuming_session_wait_resolution_rejects_older_progress() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(10),
                "session-1",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(20),
                "session-1",
                AgentLifecycleEvent::SessionWaitStarted {
                    context: None,
                    outcome: None,
                    reason: flowmux_core::AgentWaitReason::Unknown,
                    message: None,
                    status_text: "Waiting for quota".into(),
                    scope: Some("quota".into()),
                },
                true,
            )
            .await;
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(30),
                "session-1",
                AgentLifecycleEvent::SessionWaitResolved {
                    status_text: "Auto-resume disabled".into(),
                    resume: false,
                    scope: Some("quota".into()),
                },
                true,
            )
            .await;
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(25),
                    "session-1",
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Delayed progress".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );
    }

    #[tokio::test]
    async fn terminal_boundaries_cannot_overwrite_newer_same_turn_activity() {
        for terminal in [
            AgentLifecycleEvent::TurnStopped {
                message: Some("stale stop".into()),
                status_text: "Completed".into(),
            },
            AgentLifecycleEvent::SessionWaitResolved {
                status_text: "Auto-resume disabled".into(),
                resume: false,
                scope: Some("quota".into()),
            },
        ] {
            let store = StateStore::new_lazy(State::default());
            let ws_id = store
                .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());

            for (seq, event) in [
                (
                    10,
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "Starting turn".into(),
                    },
                ),
                (
                    30,
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Newer work".into(),
                    },
                ),
            ] {
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "claude",
                        Some(42),
                        Some(seq),
                        "session-1",
                        event,
                        true,
                    )
                    .await;
            }

            assert_eq!(
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "claude",
                        Some(42),
                        Some(20),
                        "session-1",
                        terminal,
                        true,
                    )
                    .await,
                AgentLifecycleResult::default()
            );
            assert_eq!(
                store.workspace_agent_status(ws_id).await,
                Some(AgentStatus::Working)
            );
        }
    }

    #[tokio::test]
    async fn stale_codex_stop_and_interrupt_cannot_cross_newer_root_activity() {
        for terminal in [
            AgentLifecycleEvent::CodexTurnStopped {
                turn_id: "root-1".into(),
                message: Some("stale stop".into()),
                status_text: "Completed".into(),
                stop_hook_active: false,
            },
            AgentLifecycleEvent::CodexTurnInterrupted {
                turn_id: "root-1".into(),
                status_text: "Interrupted".into(),
            },
        ] {
            let store = StateStore::new_lazy(State::default());
            let ws_id = store
                .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());

            for (seq, event) in [
                (
                    10,
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: Some("root-1".into()),
                        status_text: "Starting turn".into(),
                    },
                ),
                (
                    30,
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Newer work".into(),
                    },
                ),
            ] {
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "codex",
                        Some(42),
                        Some(seq),
                        "session-1",
                        event,
                        true,
                    )
                    .await;
            }

            assert_eq!(
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "codex",
                        Some(42),
                        Some(20),
                        "session-1",
                        terminal,
                        true,
                    )
                    .await,
                AgentLifecycleResult::default()
            );
            assert_eq!(
                store.workspace_agent_status(ws_id).await,
                Some(AgentStatus::Working)
            );
        }
    }

    #[tokio::test]
    async fn newer_codex_progress_cancels_provisional_grace_settlement() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";
        let turn_id = "root-1";

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(10),
                session_id,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some(turn_id.into()),
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;
        let provisional = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(20),
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: turn_id.into(),
                    message: Some("provisional".into()),
                    status_text: "Completed".into(),
                    stop_hook_active: false,
                },
                true,
            )
            .await;
        assert!(provisional.settle_codex_after_grace.is_some());

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(30),
                session_id,
                AgentLifecycleEvent::ProgressObserved {
                    status_text: "Stop was blocked".into(),
                },
                true,
            )
            .await;
        assert_eq!(
            store
                .settle_codex_turn_after_grace(
                    surface,
                    Some(42),
                    Some(20),
                    session_id,
                    turn_id,
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );
    }

    #[tokio::test]
    async fn older_codex_grace_timer_cannot_consume_a_newer_pending_stop() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";
        let turn_id = "root-1";

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(1),
                session_id,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some(turn_id.into()),
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;
        for seq in [2, 3] {
            let pending = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    session_id,
                    AgentLifecycleEvent::CodexTurnStopped {
                        turn_id: turn_id.into(),
                        message: Some(format!("stop-{seq}")),
                        status_text: format!("Completed stop-{seq}"),
                        stop_hook_active: false,
                    },
                    true,
                )
                .await;
            assert!(pending.settle_codex_after_grace.is_some());
        }

        assert_eq!(
            store
                .settle_codex_turn_after_grace(
                    surface,
                    Some(42),
                    Some(2),
                    session_id,
                    turn_id,
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        let settled = store
            .settle_codex_turn_after_grace(surface, Some(42), Some(3), session_id, turn_id, true)
            .await;
        assert_eq!(settled.workspace, Some(ws_id));
        assert!(settled.completed);
        assert_eq!(settled.completion_message.as_deref(), Some("stop-3"));
    }

    #[tokio::test]
    async fn child_progress_cannot_make_a_delayed_parent_stop_stale() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(1),
                session_id,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;

        // The parent Stop was created first but is delayed in IPC. Child tool
        // progress is both active-child evidence and independent of root order.
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(11),
                session_id,
                AgentLifecycleEvent::CodexChildProgressObserved {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        let parent_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(10),
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("parent result".into()),
                    status_text: "Completed: parent result".into(),
                    stop_hook_active: false,
                },
                true,
            )
            .await;
        assert_eq!(parent_stop.workspace, Some(ws_id));
        assert!(!parent_stop.completed);
        assert!(parent_stop.settle_codex_after_grace.is_none());

        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(12),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        assert_eq!(child_stop.workspace, Some(ws_id));
        assert!(!child_stop.completed);
        let settlement = child_stop
            .settle_codex_after_grace
            .expect("last child should schedule the parent Stop grace");
        assert_eq!(settlement.turn_id, "root-1");
        assert_eq!(settlement.stop_seq, Some(10));
        let settled = store
            .settle_codex_turn_after_grace(
                surface,
                Some(42),
                settlement.stop_seq,
                session_id,
                &settlement.turn_id,
                true,
            )
            .await;
        assert!(settled.completed);
        assert_eq!(settled.completion_message.as_deref(), Some("parent result"));
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );
    }

    #[tokio::test]
    async fn child_permission_cannot_make_a_delayed_parent_stop_stale() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting turn".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
            ),
            (
                101,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Unknown,
                    message: Some("child approval".into()),
                    status_text: "Waiting for child permission".into(),
                    scope: Some("child:child-1:child-turn-1".into()),
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    session_id,
                    event,
                    true,
                )
                .await;
        }

        let parent_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(100),
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("parent result".into()),
                    status_text: "Completed: parent result".into(),
                    stop_hook_active: false,
                },
                true,
            )
            .await;
        assert!(!parent_stop.completed);
        assert!(parent_stop.settle_codex_after_grace.is_none());

        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(102),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        let settlement = child_stop
            .settle_codex_after_grace
            .expect("last child should preserve the delayed parent Stop");
        assert_eq!(settlement.stop_seq, Some(100));
        let settled = store
            .settle_codex_turn_after_grace(
                surface,
                Some(42),
                settlement.stop_seq,
                session_id,
                &settlement.turn_id,
                true,
            )
            .await;
        assert!(settled.completed);
        assert_eq!(settled.completion_message.as_deref(), Some("parent result"));
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );
    }

    #[tokio::test]
    async fn child_stop_settlement_preserves_a_delayed_new_root_turn() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting root 1".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
            ),
            (
                3,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("root 1 done".into()),
                    status_text: "Completed root 1".into(),
                    stop_hook_active: false,
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    session_id,
                    event,
                    true,
                )
                .await;
        }

        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(5),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        assert!(!child_stop.completed);
        let settlement = child_stop
            .settle_codex_after_grace
            .expect("last child should defer settlement");
        assert_eq!(settlement.stop_seq, Some(3));

        // Root 2 started before the child Stop but its IPC arrived afterward.
        // The child sequence must not become the root boundary.
        let root_two = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(4),
                session_id,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-2".into()),
                    status_text: "Starting root 2".into(),
                },
                true,
            )
            .await;
        assert_eq!(root_two.workspace, Some(ws_id));
        assert_eq!(
            store
                .settle_codex_turn_after_grace(
                    surface,
                    Some(42),
                    settlement.stop_seq,
                    session_id,
                    &settlement.turn_id,
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );
        let runtime = store.agents.lifecycle.lock().await;
        let ledger = runtime
            .codex_turns
            .get(&(surface, session_id.to_string()))
            .unwrap();
        assert_eq!(ledger.current_parent_turn.as_deref(), Some("root-2"));
    }

    #[tokio::test]
    async fn newer_root_progress_cancels_pending_stop_while_children_remain() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting root 1".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
            ),
            (
                3,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("stale result".into()),
                    status_text: "Completed root 1".into(),
                    stop_hook_active: false,
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    session_id,
                    event,
                    true,
                )
                .await;
        }

        let progress = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(4),
                session_id,
                AgentLifecycleEvent::CodexRootProgressObserved {
                    turn_id: "root-2".into(),
                    status_text: "Working".into(),
                },
                true,
            )
            .await;
        assert_eq!(progress.workspace, Some(ws_id));

        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(5),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        assert!(!child_stop.completed);
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );
        let runtime = store.agents.lifecycle.lock().await;
        let ledger = runtime
            .codex_turns
            .get(&(surface, session_id.to_string()))
            .unwrap();
        assert!(ledger.pending_parent_stop.is_none());
        assert_eq!(ledger.current_parent_turn.as_deref(), Some("root-2"));
    }

    #[tokio::test]
    async fn session_wait_scopes_use_last_event_sequence_independently() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(1),
                session_id,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;
        let standalone_resolution = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(30),
                session_id,
                AgentLifecycleEvent::SessionWaitResolved {
                    status_text: "Quota resumed".into(),
                    resume: true,
                    scope: Some("quota".into()),
                },
                true,
            )
            .await;
        assert_eq!(standalone_resolution.workspace, Some(ws_id));
        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(20),
                    session_id,
                    AgentLifecycleEvent::SessionWaitStarted {
                        context: None,
                        outcome: None,
                        reason: flowmux_core::AgentWaitReason::Unknown,
                        message: None,
                        status_text: "Delayed quota failure".into(),
                        scope: Some("quota".into()),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );

        for (seq, scope) in [(40, "ask_user"), (50, "quota")] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(seq),
                    session_id,
                    AgentLifecycleEvent::SessionWaitStarted {
                        context: None,
                        outcome: None,
                        reason: flowmux_core::AgentWaitReason::Unknown,
                        message: None,
                        status_text: format!("Waiting for {scope}"),
                        scope: Some(scope.into()),
                    },
                    true,
                )
                .await;
        }
        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(60),
                    session_id,
                    AgentLifecycleEvent::SessionWaitResolved {
                        status_text: "Quota resumed".into(),
                        resume: true,
                        scope: Some("quota".into()),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult {
                workspace: Some(ws_id),
                ..AgentLifecycleResult::default()
            }
        );
        {
            let runtime = store.agents.lifecycle.lock().await;
            let key = (surface, "claude".to_string(), session_id.to_string());
            let scopes = runtime.session_waits.get(&key).unwrap();
            assert_eq!(scopes.len(), 1);
            assert!(scopes.contains_key("ask_user"));
        }
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );

        let resolved = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(70),
                session_id,
                AgentLifecycleEvent::SessionWaitResolved {
                    status_text: "Working".into(),
                    resume: true,
                    scope: Some("ask_user".into()),
                },
                true,
            )
            .await;
        assert_eq!(resolved.workspace, Some(ws_id));
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );
    }

    #[tokio::test]
    async fn standalone_session_wait_resolutions_apply_fired_and_disabled_state() {
        for (index, resume, expected_before, expected_after) in [
            (0, true, AgentStatus::Idle, AgentStatus::Working),
            (1, false, AgentStatus::Working, AgentStatus::Idle),
        ] {
            let store = StateStore::new_lazy(State::default());
            let ws_id = store
                .create_workspace(
                    Some(format!("demo-{index}")),
                    std::path::PathBuf::from(format!("/tmp/demo-{index}")),
                )
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
            let session_id = format!("session-{index}");

            store
                .report_agent_status_with_visibility(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "claude".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(42),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: Some("Ready".into()),
                        session_id: Some(session_id.clone()),
                        session_name: None,
                        messaging_socket: None,
                    },
                    true,
                )
                .await;
            if !resume {
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "claude",
                        Some(42),
                        Some(2),
                        &session_id,
                        AgentLifecycleEvent::TurnStarted {
                            turn_id: None,
                            status_text: "Starting turn".into(),
                        },
                        true,
                    )
                    .await;
            }
            assert_eq!(
                store.workspace_agent_status(ws_id).await,
                Some(expected_before)
            );

            let resolution = store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(3),
                    &session_id,
                    AgentLifecycleEvent::SessionWaitResolved {
                        status_text: if resume {
                            "Working".into()
                        } else {
                            "Auto-resume disabled".into()
                        },
                        resume,
                        scope: Some("quota".into()),
                    },
                    true,
                )
                .await;
            assert_eq!(resolution.workspace, Some(ws_id));
            assert_eq!(
                store.workspace_agent_status(ws_id).await,
                Some(expected_after)
            );

            if !resume {
                assert_eq!(
                    store
                        .report_agent_lifecycle_with_visibility(
                            surface,
                            "claude",
                            Some(42),
                            Some(2),
                            &session_id,
                            AgentLifecycleEvent::ProgressObserved {
                                status_text: "Delayed progress".into(),
                            },
                            true,
                        )
                        .await,
                    AgentLifecycleResult::default()
                );
                assert_eq!(
                    store.workspace_agent_status(ws_id).await,
                    Some(AgentStatus::Idle)
                );
            }
        }
    }

    #[tokio::test]
    async fn claude_batch_completion_clears_only_the_permission_wait() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text: "Starting turn".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: Some("Approve tool?".into()),
                    status_text: "Waiting for permission".into(),
                    scope: None,
                },
            ),
            (
                3,
                AgentLifecycleEvent::SessionWaitStarted {
                    context: None,
                    outcome: None,
                    reason: flowmux_core::AgentWaitReason::Unknown,
                    message: Some("Answer question".into()),
                    status_text: "Waiting for input".into(),
                    scope: Some("ask_user".into()),
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(seq),
                    session_id,
                    event,
                    true,
                )
                .await;
        }

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(4),
                    session_id,
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Tool progress".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    Some(42),
                    Some(5),
                    session_id,
                    AgentLifecycleEvent::ToolBatchFinished {
                        status_text: "Tool batch finished".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult {
                workspace: Some(ws_id),
                ..AgentLifecycleResult::default()
            }
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );
        {
            let runtime = store.agents.lifecycle.lock().await;
            let key = (surface, "claude".to_string(), session_id.to_string());
            assert!(!runtime.permission_waits.contains_key(&key));
            assert!(runtime
                .session_waits
                .get(&key)
                .is_some_and(|scopes| scopes.contains_key("ask_user")));
        }

        let resolved = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(42),
                Some(6),
                session_id,
                AgentLifecycleEvent::SessionWaitResolved {
                    status_text: "Working".into(),
                    resume: true,
                    scope: Some("ask_user".into()),
                },
                true,
            )
            .await;
        assert_eq!(resolved.workspace, Some(ws_id));
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );
    }

    #[tokio::test]
    async fn explanation_preserves_observed_children_and_unattributed_waits() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        let workspace = store
            .create_workspace(None, "/tmp/explanation".into())
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(workspace).await.unwrap());
        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("parent-turn".into()),
                    status_text: "PRIVATE_STATUS".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-b".into(),
                    turn_id: "turn-b".into(),
                },
            ),
            (
                3,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-a".into(),
                    turn_id: "turn-a".into(),
                },
            ),
            (
                4,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: Some("PRIVATE_MESSAGE".into()),
                    status_text: "PRIVATE_STATUS".into(),
                    scope: Some("child:child-a:turn-a".into()),
                },
            ),
            (
                5,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Question,
                    message: None,
                    status_text: "PRIVATE_STATUS".into(),
                    scope: Some("child:unobserved:turn-x".into()),
                },
            ),
            (
                6,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "parent-turn".into(),
                    message: Some("PRIVATE_RESULT".into()),
                    status_text: "PRIVATE_STATUS".into(),
                    stop_hook_active: false,
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    "PRIVATE_SESSION",
                    event,
                    false,
                )
                .await;
        }
        let before = serde_json::to_value(store.snapshot().await).unwrap();
        let details = store.explain_agents(Some(surface)).await;
        assert_eq!(
            serde_json::to_value(store.snapshot().await).unwrap(),
            before
        );
        assert_eq!(details.len(), 1);
        assert_eq!(
            details[0].attention,
            flowmux_core::AgentAttention::InputRequired
        );
        let children = details[0].children.as_ref().unwrap();
        assert!(children.parent_completion_pending);
        assert_eq!(
            children
                .active
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["child-a", "child-b"]
        );
        assert_eq!(
            children.active[0].pending_waits[0].wait.reason,
            flowmux_core::AgentWaitReason::Approval
        );
        assert!(children.active[1].pending_waits.is_empty());
        assert_eq!(
            children.unattributed_waits[0].scope_id,
            "child:unobserved:turn-x"
        );
        let wire = serde_json::to_string(&details).unwrap();
        for private in [
            "PRIVATE_STATUS",
            "PRIVATE_MESSAGE",
            "PRIVATE_SESSION",
            "PRIVATE_RESULT",
        ] {
            assert!(!wire.contains(private));
        }
        let decoded: Vec<flowmux_ipc::protocol::AgentExplanation> =
            serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded, details);
        assert!(store
            .explain_agents(Some(SurfaceId::new()))
            .await
            .is_empty());
        assert_eq!(store.explain_agents(None).await, details);

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(7),
                "PRIVATE_SESSION",
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-a".into(),
                    turn_id: "old-turn".into(),
                },
                false,
            )
            .await;
        assert_eq!(store.explain_agents(Some(surface)).await, details);
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(8),
                "PRIVATE_SESSION",
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-a".into(),
                    turn_id: "turn-a".into(),
                },
                false,
            )
            .await;
        let remaining = store.explain_agents(Some(surface)).await;
        let children = remaining[0].children.as_ref().unwrap();
        assert_eq!(children.active.len(), 1);
        assert_eq!(children.active[0].id, "child-b");
        assert_eq!(children.unattributed_waits.len(), 1);
        assert_eq!(
            remaining[0].attention,
            flowmux_core::AgentAttention::InputRequired
        );

        let mut presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        presence.pid = Some(43);
        store
            .set_agent_activity(surface, Some(presence.clone()))
            .await;
        assert!(store.explain_agents(Some(surface)).await[0]
            .children
            .is_none());
        presence.pid = Some(42);
        store
            .set_agent_activity(surface, Some(presence.clone()))
            .await;
        assert_eq!(store.explain_agents(Some(surface)).await, remaining);
        presence.session_id = Some("successor-session".into());
        store.set_agent_activity(surface, Some(presence)).await;
        assert!(store.explain_agents(Some(surface)).await[0]
            .children
            .is_none());
        store.set_agent_activity(surface, None).await;
        assert!(store.explain_agents(Some(surface)).await.is_empty());
    }

    #[tokio::test]
    async fn codex_parent_stop_waits_for_matching_active_subagent() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(1),
                "session-1",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting turn".into(),
                },
                false,
            )
            .await;
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(2),
                "session-1",
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                false,
            )
            .await;
        let parent_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(3),
                "session-1",
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("parent result".into()),
                    status_text: "Completed: parent result".into(),
                    stop_hook_active: false,
                },
                false,
            )
            .await;
        assert_eq!(parent_stop.workspace, Some(ws_id));
        assert!(!parent_stop.completed);
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Working
        );

        // Child tool progress can arrive after the parent Stop. It must not
        // cancel the deferred parent completion while that child is known live.
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(4),
                "session-1",
                AgentLifecycleEvent::ProgressObserved {
                    status_text: "Child still working".into(),
                },
                false,
            )
            .await;

        let stale_child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(5),
                "session-1",
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "old-child-turn".into(),
                },
                false,
            )
            .await;
        assert_eq!(stale_child_stop, AgentLifecycleResult::default());

        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(6),
                "session-1",
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                false,
            )
            .await;
        assert_eq!(child_stop.workspace, Some(ws_id));
        assert!(!child_stop.completed);
        let settlement = child_stop
            .settle_codex_after_grace
            .expect("last child should schedule parent settlement");
        let settled = store
            .settle_codex_turn_after_grace(
                surface,
                Some(42),
                settlement.stop_seq,
                "session-1",
                &settlement.turn_id,
                false,
            )
            .await;
        assert!(settled.completed);
        assert_eq!(settled.completion_message.as_deref(), Some("parent result"));
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Idle
        );

        let duplicate = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(7),
                "session-1",
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("parent result".into()),
                    status_text: "Completed: parent result".into(),
                    stop_hook_active: false,
                },
                false,
            )
            .await;
        assert_eq!(duplicate, AgentLifecycleResult::default());
    }

    #[tokio::test]
    async fn codex_active_stop_retry_resettles_without_duplicate_completion() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";
        let turn_id = "root-1";

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(1),
                session_id,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some(turn_id.into()),
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;
        let first_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(2),
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: turn_id.into(),
                    message: Some("first result".into()),
                    status_text: "Completed: first result".into(),
                    stop_hook_active: false,
                },
                true,
            )
            .await;
        assert!(first_stop.settle_codex_after_grace.is_some());
        let first_settlement = store
            .settle_codex_turn_after_grace(surface, Some(42), Some(2), session_id, turn_id, true)
            .await;
        assert!(first_settlement.completed);
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );

        let progress = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(3),
                session_id,
                AgentLifecycleEvent::ProgressObserved {
                    status_text: "Stop hook continued the turn".into(),
                },
                true,
            )
            .await;
        assert_eq!(progress.workspace, Some(ws_id));
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Working)
        );

        let retry = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(4),
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: turn_id.into(),
                    message: Some("final result".into()),
                    status_text: "Completed: final result".into(),
                    stop_hook_active: true,
                },
                true,
            )
            .await;
        assert!(retry.settle_codex_after_grace.is_some());
        let retry_settlement = store
            .settle_codex_turn_after_grace(surface, Some(42), Some(4), session_id, turn_id, true)
            .await;
        assert_eq!(retry_settlement.workspace, Some(ws_id));
        assert!(!retry_settlement.completed);
        assert_eq!(retry_settlement.completion_message, None);
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );
    }

    #[tokio::test]
    async fn codex_stops_clear_only_their_matching_permission_scopes() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting turn".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
            ),
            (
                3,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: Some("Approve root tool?".into()),
                    status_text: "Waiting for permission".into(),
                    scope: Some("root:root-1".into()),
                },
            ),
            (
                4,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: Some("Approve child tool?".into()),
                    status_text: "Waiting for permission".into(),
                    scope: Some("child:child-1:child-turn-1".into()),
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    session_id,
                    event,
                    true,
                )
                .await;
        }

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(5),
                    session_id,
                    AgentLifecycleEvent::CodexTurnStopped {
                        turn_id: "root-1".into(),
                        message: Some("done".into()),
                        status_text: "Completed: done".into(),
                        stop_hook_active: false,
                    },
                    true,
                )
                .await,
            AgentLifecycleResult {
                workspace: Some(ws_id),
                ..AgentLifecycleResult::default()
            }
        );
        {
            let runtime = store.agents.lifecycle.lock().await;
            let key = (surface, "codex".to_string(), session_id.to_string());
            let scopes = runtime.permission_waits.get(&key).unwrap();
            assert_eq!(scopes.len(), 1);
            assert!(scopes.contains_key("child:child-1:child-turn-1"));
        }
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );

        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(6),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        assert_eq!(child_stop.workspace, Some(ws_id));
        assert!(!child_stop.completed);
        let settlement = child_stop
            .settle_codex_after_grace
            .expect("last child should schedule parent settlement");
        let settled = store
            .settle_codex_turn_after_grace(
                surface,
                Some(42),
                settlement.stop_seq,
                session_id,
                &settlement.turn_id,
                true,
            )
            .await;
        assert!(settled.completed);
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle)
        );
        let runtime = store.agents.lifecycle.lock().await;
        let key = (surface, "codex".to_string(), session_id.to_string());
        assert!(!runtime.permission_waits.contains_key(&key));
    }

    #[tokio::test]
    async fn codex_stops_tombstone_their_permission_scope_sequences() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        for (seq, event) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting turn".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
            ),
            (
                3,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: None,
                    status_text: "Waiting for child permission".into(),
                    scope: Some("child:child-1:child-turn-1".into()),
                },
            ),
            (
                4,
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: None,
                    status_text: "Waiting for root permission".into(),
                    scope: Some("root:root-1".into()),
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    session_id,
                    event,
                    true,
                )
                .await;
        }

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(6),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                true,
            )
            .await;
        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(5),
                    session_id,
                    AgentLifecycleEvent::PermissionWaitStarted {
                        reason: flowmux_core::AgentWaitReason::Approval,
                        message: None,
                        status_text: "Delayed child permission".into(),
                        scope: Some("child:child-1:child-turn-1".into()),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );

        let root_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(8),
                session_id,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("done".into()),
                    status_text: "Completed: done".into(),
                    stop_hook_active: false,
                },
                true,
            )
            .await;
        assert!(root_stop.settle_codex_after_grace.is_some());
        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(7),
                    session_id,
                    AgentLifecycleEvent::PermissionWaitStarted {
                        reason: flowmux_core::AgentWaitReason::Approval,
                        message: None,
                        status_text: "Delayed root permission".into(),
                        scope: Some("root:root-1".into()),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );

        let runtime = store.agents.lifecycle.lock().await;
        let key = (surface, "codex".to_string(), session_id.to_string());
        assert!(!runtime.permission_waits.contains_key(&key));
    }

    #[tokio::test]
    async fn older_codex_child_start_cannot_revive_a_newer_stop() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(30),
                    session_id,
                    AgentLifecycleEvent::CodexSubagentStopped {
                        agent_id: "child-1".into(),
                        turn_id: "child-turn-1".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(20),
                    session_id,
                    AgentLifecycleEvent::CodexSubagentStarted {
                        agent_id: "child-1".into(),
                        turn_id: "child-turn-1".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        {
            let runtime = store.agents.lifecycle.lock().await;
            let ledger = runtime
                .codex_turns
                .get(&(surface, session_id.to_string()))
                .unwrap();
            assert!(ledger.active_children.is_empty());
        }
        assert!(store.located_agent_presence(surface).await.is_none());
    }

    #[tokio::test]
    async fn older_cross_turn_codex_child_events_cannot_replace_the_current_turn() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";

        let current_start = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(30),
                session_id,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "new-turn".into(),
                },
                true,
            )
            .await;
        assert_eq!(current_start.workspace, Some(ws_id));
        for (seq, event) in [
            (
                20,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "old-turn".into(),
                },
            ),
            (
                25,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "old-turn".into(),
                },
            ),
        ] {
            assert_eq!(
                store
                    .report_agent_lifecycle_with_visibility(
                        surface,
                        "codex",
                        Some(42),
                        Some(seq),
                        session_id,
                        event,
                        true,
                    )
                    .await,
                AgentLifecycleResult::default()
            );
        }
        {
            let runtime = store.agents.lifecycle.lock().await;
            let ledger = runtime
                .codex_turns
                .get(&(surface, session_id.to_string()))
                .unwrap();
            assert_eq!(
                ledger.active_children.get("child-1").map(String::as_str),
                Some("new-turn")
            );
        }

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(40),
                session_id,
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "new-turn".into(),
                },
                true,
            )
            .await;
        let runtime = store.agents.lifecycle.lock().await;
        let ledger = runtime
            .codex_turns
            .get(&(surface, session_id.to_string()))
            .unwrap();
        assert!(ledger.active_children.is_empty());
    }

    #[tokio::test]
    async fn codex_new_root_turn_invalidates_pending_parent_stop() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());

        for (seq, lifecycle) in [
            (
                1,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-1".into()),
                    status_text: "Starting turn".into(),
                },
            ),
            (
                2,
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
            ),
            (
                3,
                AgentLifecycleEvent::CodexTurnStopped {
                    turn_id: "root-1".into(),
                    message: Some("obsolete".into()),
                    status_text: "Completed: obsolete".into(),
                    stop_hook_active: false,
                },
            ),
            (
                4,
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-2".into()),
                    status_text: "Starting turn".into(),
                },
            ),
        ] {
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(42),
                    Some(seq),
                    "session-1",
                    lifecycle,
                    false,
                )
                .await;
        }
        let child_stop = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(5),
                "session-1",
                AgentLifecycleEvent::CodexSubagentStopped {
                    agent_id: "child-1".into(),
                    turn_id: "child-turn-1".into(),
                },
                false,
            )
            .await;
        assert!(!child_stop.completed);
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Working
        );
    }

    #[tokio::test]
    async fn opencode_lifecycle_unknown_running_blocked_resumed_completed_exit() {
        assert_agent_lifecycle("opencode", AgentStatus::Unknown).await;
    }

    #[tokio::test]
    async fn report_agent_status_keeps_hook_identity_over_stale_surface_title() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let surface = first_pane_active_surface(&ws);
        assert_eq!(
            store.rename_surface(pane, surface, "Claude".into()).await,
            Some(ws_id)
        );

        let result = store
            .report_agent_status(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "codex".into(),
                    status: Some(AgentStatus::Idle),
                    activity: Some(flowmux_core::AgentActivity::Idle),
                    pid: None,
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: None,
                    custom_status: None,
                    session_id: Some("ses-codex".into()),
                    session_name: None,
                    messaging_socket: None,
                },
            )
            .await;
        assert_eq!(result, Some((ws_id, Some(AgentStatus::Idle))));

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
    }

    #[tokio::test]
    async fn ssh_codex_composer_keeps_identity_during_working_frames() {
        let store = StateStore::new_lazy(State::default());
        let (ws, _, tab) = ssh_workspace(&store).await;
        let composer = "› Ask Codex to do anything\n  gpt-6-astra high · /srv/project";
        for visible in [true, false] {
            for progress in [
                "",
                "• Working (1s • esc to interrupt)\n",
                "• Working (2s • esc to interrupt)\n",
                "",
            ] {
                let screen = format!("{progress}\n{composer}");
                store
                    .report_agent_screen_signals_with_visibility(
                        tab,
                        Some(&screen),
                        Some("remote workdir"),
                        visible,
                    )
                    .await;
                let workspace = store.get_workspace(ws).await.unwrap();
                let agent = workspace.surfaces[0]
                    .root_pane
                    .agent_presence_for_surface(tab)
                    .expect("live composer must preserve Codex while its progress frame changes");
                assert_eq!(agent.name, "codex");
                assert_eq!(
                    agent.status,
                    if progress.is_empty() {
                        AgentStatus::Idle
                    } else {
                        AgentStatus::Working
                    }
                );
                assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
            }
        }
        store
            .report_agent_screen_signals(tab, Some("junsu@host:~$"), Some("remote workdir"))
            .await;
        assert!(store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .agent_presence_for_surface(tab)
            .is_none());
    }

    #[tokio::test]
    async fn report_agent_screen_signals_can_create_fallback_presence() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let result = store
            .report_agent_screen_signals(surface, None, Some("Codex Action Required"))
            .await;
        assert_eq!(result, Some((ws_id, Some(AgentStatus::Blocked))));

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Blocked);
        assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
    }

    #[tokio::test]
    async fn claude_usage_limit_screen_replaces_stale_working_hook_status() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let mut report = AgentStatusReport::from_activity(
            "claude",
            Some(flowmux_core::AgentActivity::Running),
            Some(42),
        );
        report.source = Some("flowmux:hook".into());
        report.seq = Some(1);
        report.custom_status = Some("Using Bash".into());
        store.report_agent_status(surface, report).await;

        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some(
                        "⎿ You've hit your session limit · resets 10:20pm\n\
                         ❯\u{a0}\n\
                         ⚠ Usage limit reached · continuing automatically at 10:20pm",
                    ),
                    Some("flutter-tizen"),
                )
                .await,
            Some((ws_id, Some(AgentStatus::Blocked)))
        );

        let agent = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(agent.status, AgentStatus::Blocked);
        assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
        assert_eq!(
            agent.status_text(),
            Some("Usage limit reached · continuing automatically at 10:20pm")
        );

        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("$ printf 'Usage limit reached'"),
                    Some("flutter-tizen"),
                )
                .await,
            None
        );
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Blocked
        );
    }

    #[tokio::test]
    async fn codex_session_tab_rejects_duplicate_title_candidates() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        let names = HashMap::from([("session".to_string(), "Same task".to_string())]);
        let mut targets = Vec::new();
        for _ in 0..2 {
            let ws = store.create_workspace(None, "/tmp/same-root".into()).await;
            let ws = store.get_workspace(ws).await.unwrap();
            let pane = first_pane(&ws);
            let surface = first_pane_active_surface(&ws);
            targets.push((pane, surface));
            store
                .reconcile_process_agents(&[(surface, Some("codex"))])
                .await;
            store
                .update_surface_auto_title(pane, surface, "Same task | project".into())
                .await;
        }
        assert_eq!(
            store
                .codex_session_tab(
                    "session",
                    Some((&names, std::path::Path::new("/tmp/same-root")))
                )
                .await,
            Err(false)
        );
        // Equal unnamed candidates are just as ambiguous.
        for (pane, surface) in &targets {
            store
                .update_surface_auto_title(*pane, *surface, "codex".into())
                .await;
        }
        let lookup = || {
            store.codex_session_tab(
                "session",
                Some((&names, std::path::Path::new("/tmp/same-root"))),
            )
        };
        assert_eq!(lookup().await, Err(false));
        assert_eq!(
            store
                .codex_session_tab(
                    "new-session",
                    Some((&names, std::path::Path::new("/tmp/same-root")))
                )
                .await,
            Err(false)
        );
        for (index, (_, surface)) in targets.iter().enumerate() {
            let mut report = AgentStatusReport::from_activity(
                "codex",
                Some(flowmux_core::AgentActivity::Running),
                None,
            );
            report.source = Some("flowmux:hook".into());
            report.session_id = Some("session".into());
            report.seq = Some(1);
            store.report_agent_status(*surface, report).await;
            if index == 0 {
                assert_eq!(
                    lookup().await,
                    Ok(Some((targets[0].0, targets[0].1, Some("session".into()))))
                );
            } else {
                assert_eq!(lookup().await, Err(true));
            }
        }
    }

    #[tokio::test]
    async fn codex_session_tab_start_preserves_title_attribution() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        let cwd = std::path::Path::new("/tmp/same-root");
        let names = HashMap::from([
            ("s1".to_string(), "First task".to_string()),
            ("s2".to_string(), "Second task".to_string()),
        ]);
        let mut targets = Vec::new();
        for title in ["First task | project", "Second task | project"] {
            let ws = store.create_workspace(None, cwd.into()).await;
            let ws = store.get_workspace(ws).await.unwrap();
            let pane = first_pane(&ws);
            let surface = first_pane_active_surface(&ws);
            store
                .reconcile_process_agents(&[(surface, Some("codex"))])
                .await;
            store
                .update_surface_auto_title(pane, surface, title.into())
                .await;
            targets.push((pane, surface));
            if targets.len() == 1 {
                let mut report = AgentStatusReport::from_activity(
                    "codex",
                    Some(flowmux_core::AgentActivity::Running),
                    None,
                );
                report.source = Some("flowmux:hook".into());
                report.session_id = Some("s1".into());
                report.seq = Some(1);
                store.report_agent_status(surface, report).await;
                // A different session in the directory cannot displace this one.
                assert_eq!(
                    store.codex_session_tab("s2", Some((&names, cwd))).await,
                    Ok(None)
                );
            }
        }
        // A resume with a matching title still resolves among same-cwd panes.
        assert_eq!(
            store.codex_session_tab("s2", Some((&names, cwd))).await,
            Ok(Some((targets[1].0, targets[1].1, None))),
        );
    }

    #[tokio::test]
    async fn codex_session_tab_uses_reported_session_then_title_and_directory() {
        use std::path::Path;
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let surface = first_pane_active_surface(&ws);
        let unnamed = HashMap::new();
        let named: HashMap<String, String> = HashMap::from([
            ("s1".into(), "Fix bug".into()),
            ("s2".into(), "Other".into()),
        ]);
        let find =
            |session, names, cwd| store.codex_session_tab(session, Some((names, Path::new(cwd))));

        // A tab without a Codex process is never a match.
        assert_eq!(find("s1", &unnamed, "/tmp/demo").await.unwrap(), None);
        store
            .reconcile_process_agents(&[(surface, Some("codex"))])
            .await;
        let tab = Some((pane, surface, None));
        assert_eq!(store.codex_session_tab("s1", None).await.unwrap(), None);

        // The only Codex tab in the directory that names no thread yet.
        assert_eq!(find("s1", &unnamed, "/tmp/demo").await.unwrap(), tab);
        assert_eq!(find("s1", &named, "/tmp/demo").await.unwrap(), tab);
        assert_eq!(find("s1", &unnamed, "/elsewhere").await.unwrap(), None);

        // Once the title names a thread, only that thread's session matches.
        store
            .update_surface_auto_title(pane, surface, "⠋ Fix bug | demo".into())
            .await;
        assert_eq!(find("s1", &named, "/tmp/demo").await.unwrap(), tab);
        assert_eq!(find("s1", &named, "/elsewhere").await.unwrap(), None);
        assert_eq!(find("s2", &named, "/tmp/demo").await.unwrap(), None);
        assert_eq!(find("s3", &named, "/tmp/demo").await.unwrap(), None);

        // A tab that reported the session matches whatever its title says.
        let report = AgentStatusReport {
            turn_outcome: None,
            pending_waits: None,
            name: "codex".into(),
            status: Some(AgentStatus::Working),
            activity: Some(flowmux_core::AgentActivity::Running),
            pid: None,
            source: Some("flowmux:hook".into()),
            seq: Some(1),
            message: None,
            custom_status: None,
            session_id: Some("s1".into()),
            session_name: None,
            messaging_socket: None,
        };
        store.report_agent_status(surface, report).await;
        let reported = Some((pane, surface, Some("s1".into())));
        assert_eq!(store.codex_session_tab("s1", None).await.unwrap(), reported);
        assert_eq!(store.codex_session_tab("s2", None).await.unwrap(), None);
        assert_eq!(
            store
                .codex_session_tab("fresh", Some((&unnamed, Path::new("/tmp/demo"))))
                .await
                .unwrap(),
            None,
        );

        // Its title names the other thread now: that session takes the tab over.
        store
            .update_surface_auto_title(pane, surface, "Other | demo".into())
            .await;
        assert_eq!(find("s2", &named, "/tmp/demo").await.unwrap(), reported);
        assert_eq!(find("s3", &named, "/tmp/demo").await.unwrap(), None);

        // A tab whose title names no thread keeps the session it reported
        // until that session has a name; after that the title should show it,
        // so an unnamed title means another thread was opened in the tab.
        let other_ws = store
            .create_workspace(Some("other".into()), std::path::PathBuf::from("/tmp/other"))
            .await;
        let other_ws = store.get_workspace(other_ws).await.unwrap();
        let other = first_pane_active_surface(&other_ws);
        store
            .reconcile_process_agents(&[(other, Some("codex"))])
            .await;
        let report = AgentStatusReport {
            turn_outcome: None,
            pending_waits: None,
            name: "codex".into(),
            status: Some(AgentStatus::Working),
            activity: Some(flowmux_core::AgentActivity::Running),
            pid: None,
            source: Some("flowmux:hook".into()),
            seq: Some(1),
            message: None,
            custom_status: None,
            session_id: Some("y1".into()),
            session_name: None,
            messaging_socket: None,
        };
        store.report_agent_status(other, report).await;
        assert_eq!(find("z", &named, "/tmp/other").await.unwrap(), None);
        let named = HashMap::from([("y1".to_string(), "Done".to_string())]);
        let taken = Some((first_pane(&other_ws), other, Some("y1".into())));
        assert_eq!(find("z", &named, "/tmp/other").await.unwrap(), taken);
    }

    #[tokio::test]
    async fn reconcile_process_agents_creates_then_drops_proc_presence() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        // Agent process appears -> idle, process-owned presence created.
        let changed = store
            .reconcile_process_agents(&[(surface, Some("codex"))])
            .await;
        assert_eq!(changed, vec![(ws_id, Some(AgentStatus::Idle))]);
        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:proc"));

        // Idempotent: same detection reports no change.
        assert!(store
            .reconcile_process_agents(&[(surface, Some("codex"))])
            .await
            .is_empty());

        // Process exits -> presence dropped.
        let changed = store.reconcile_process_agents(&[(surface, None)]).await;
        assert_eq!(changed, vec![(ws_id, None)]);
        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        assert!(tree[0].panes[0].tabs[0].agent.is_none());
    }

    #[tokio::test]
    async fn agent_teardown_restores_cwd_title_and_preserves_manual_names() {
        for teardown in ["process", "session", "dead_pid"] {
            for locked in [false, true] {
                let store = StateStore::new_lazy(State::default());
                let ws_id = store.create_workspace(None, "/tmp/demo".into()).await;
                let ws = store.get_workspace(ws_id).await.unwrap();
                let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
                let surface = first_pane_active_surface(&ws);
                store.rename_workspace(ws_id, "My workspace".into()).await;
                store
                    .report_agent_status(
                        surface,
                        AgentStatusReport {
                            turn_outcome: None,
                            pending_waits: None,
                            name: "codex".into(),
                            status: Some(AgentStatus::Idle),
                            activity: None,
                            pid: (teardown == "dead_pid").then_some(42),
                            source: Some("flowmux:hook".into()),
                            seq: Some(1),
                            message: None,
                            custom_status: None,
                            session_id: Some("title-test".into()),
                            session_name: None,
                            messaging_socket: None,
                        },
                    )
                    .await;
                store
                    .update_surface_auto_title(pane, surface, "Implementing a feature".into())
                    .await;
                if locked {
                    store
                        .rename_surface(pane, surface, "My terminal".into())
                        .await;
                }
                match teardown {
                    "process" => assert_eq!(
                        store.reconcile_process_agents(&[(surface, None)]).await,
                        vec![(ws_id, None)]
                    ),
                    "session" => {
                        assert!(store
                            .end_agent_session(surface, "codex", Some(2), Some("old-session"), None)
                            .await
                            .is_none());
                        assert!(store
                            .end_agent_session(surface, "codex", Some(2), Some("title-test"), None)
                            .await
                            .is_some());
                    }
                    _ => assert!(store.clear_dead_agent_presence(surface, 42).await.is_some()),
                }
                assert_eq!(
                    store.surface_title(pane, surface).await.as_deref(),
                    Some(if locked { "My terminal" } else { "demo" }),
                    "{teardown}"
                );
                assert_eq!(
                    store.get_workspace(ws_id).await.unwrap().display_title(),
                    "My workspace"
                );
            }
        }
    }

    #[tokio::test]
    async fn reconcile_process_candidates_preserves_nested_hook_identity() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                None,
                Some(6),
                "codex-session",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: Some("root-turn".into()),
                    status_text: "Starting turn".into(),
                },
                true,
            )
            .await;
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                None,
                Some(7),
                "codex-session",
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: Some("approval required".into()),
                    status_text: "Waiting for permission".into(),
                    scope: Some("root:root-turn".into()),
                },
                true,
            )
            .await;

        // Claude is the outer process and Codex is nested beneath it. The
        // native hook identity must survive even if the candidate order is not
        // trusted here; membership in the subtree is the relevant proof.
        assert!(store
            .reconcile_process_agent_candidates(&[(surface, vec!["claude", "codex"])])
            .await
            .is_empty());
        let agent = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Blocked);
        assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
        assert_eq!(agent.session_id.as_deref(), Some("codex-session"));
        assert_eq!(agent.message.as_deref(), Some("approval required"));

        // The no-op identity reconciliation must preserve the lifecycle
        // ledger too: unrelated progress cannot clear the outstanding wait.
        assert_eq!(
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    None,
                    Some(8),
                    "codex-session",
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Tool progress".into(),
                    },
                    true,
                )
                .await,
            AgentLifecycleResult::default()
        );
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Blocked)
        );
    }

    #[tokio::test]
    async fn stale_process_snapshot_cannot_displace_a_new_native_session() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        store
            .reconcile_process_agent_candidates(&[(surface, vec!["claude"])])
            .await;
        let observed = store
            .agent_process_reconciliation_snapshot(&[surface])
            .await;

        let started = store
            .report_agent_status_with_visibility(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "codex".into(),
                    status: Some(AgentStatus::Unknown),
                    activity: None,
                    pid: Some(42),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: None,
                    custom_status: Some("Ready".into()),
                    session_id: Some("codex-session".into()),
                    session_name: None,
                    messaging_socket: None,
                },
                false,
            )
            .await;
        assert_eq!(started, Some((ws_id, Some(AgentStatus::Unknown))));

        // This was the true process tree before Codex started. Applying it
        // afterward would replace Codex with proc-owned Claude and tombstone
        // the just-created Codex epoch.
        assert!(store
            .reconcile_process_agent_candidates_if_unchanged(
                &[(surface, vec!["claude"])],
                &observed,
                &[],
            )
            .await
            .is_empty());
        let presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(presence.name, "codex");
        assert_eq!(presence.source.as_deref(), Some("flowmux:hook"));
        assert_eq!(presence.session_id.as_deref(), Some("codex-session"));

        let progress = store
            .report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(2),
                "codex-session",
                AgentLifecycleEvent::CodexRootProgressObserved {
                    turn_id: "root-turn".into(),
                    status_text: "Working".into(),
                },
                false,
            )
            .await;
        assert_eq!(progress.workspace, Some(ws_id));
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Working
        );
    }

    #[tokio::test]
    async fn reconcile_process_candidates_uses_deepest_without_hook_identity() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let changed = store
            .reconcile_process_agent_candidates(&[(surface, vec!["codex", "claude"])])
            .await;
        assert_eq!(changed, vec![(ws_id, Some(AgentStatus::Idle))]);
        let agent = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.source.as_deref(), Some("flowmux:proc"));
    }

    #[tokio::test]
    async fn completed_codex_screen_recovers_without_observing_a_spinner() {
        for screen in [
            "› Request approval with justification Allow this command.\n• Dispatched\nWorked for 28s • 3:39 PM\n• Completed `/root/child`\n› Ask Codex to do anything\n  GPT-6-Astra default · /tmp/work · Main [default]",
            "For a permission prompt test, request approval.\nYou approved the command.\nAPPROVED\nWorked for 28s • 11:18 AM\n› Ask Codex to do anything\nGPT-6-Astra default · /tmp/work",
            "Worked for 1m 58s • 6:09 PM\n› Ask Codex to do anything\nGPT-6-Astra high fast · ~/work    Goal achieved (11m)\n← for agents · ? for shortcuts    ⚠ 4 warnings · f2 to view",
            "• 수정했습니다.\n─ Worked for 6m 15s ─────\n› Ask Codex to do anything\n  gpt-6-astra high fast · ~/work",
            "─ Conversation recap ─\n전체 사용량 0일 때 숨김 처리 여부는 확인이 필요합니다.\n› Ask Codex to do anything\ngpt-6-astra high fast · ~/work    Goal achieved (16m)",
        ] {
            let store = StateStore::new_lazy(State::default());
            let ws_id = store
                .create_workspace(Some("demo".into()), "/tmp/demo".into())
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(std::process::id()),
                    Some(1),
                    "session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: Some("turn".into()),
                        status_text: "Starting turn".into(),
                    },
                    false,
                )
                .await;
            store.report_agent_screen_signals_with_visibility(surface,
                Some(screen),
                Some("work"), false).await;
            let agent = store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert_eq!(agent.public_status(), AgentStatus::Done);
            assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
            assert_eq!(agent.session_id.as_deref(), Some("session"));
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(std::process::id()),
                    Some(2),
                    "session",
                    AgentLifecycleEvent::CodexRootProgressObserved {
                        turn_id: "turn".into(),
                        status_text: "Working".into(),
                    },
                    false,
                )
                .await;
            store.report_agent_screen_signals_with_visibility(surface,
                Some(screen),
                Some("work"), false).await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .public_status(),
                AgentStatus::Done
            );
            // A new turn can begin before the terminal repaints. Its old completed
            // footer must not cancel the authoritative TurnStarted event.
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "codex",
                    Some(std::process::id()),
                    Some(3),
                    "session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: Some("next".into()),
                        status_text: "Starting turn".into(),
                    },
                    false,
                )
                .await;
            store.report_agent_screen_signals_with_visibility(surface,
                Some(screen),
                Some("work"), false).await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .status,
                AgentStatus::Working
            );
            // Mapping a hidden terminal can change its padding and title.
            for (frame, title) in [
                (screen.to_string(), "focused work"),
                (format!("\n{screen}\n\n"), "focused work"),
                (screen.replace('\n', "  \n  "), "focused work"),
                (screen.replace("› Ask Codex to do anything", "› a new draft\n  continued draft"), "focused work"),
            ] {
                store.report_agent_screen_signals_with_visibility(surface,
                    Some(&frame), Some(title), true).await;
                assert_eq!(
                    store.located_agent_presence(surface).await.unwrap().presence.status,
                    AgentStatus::Working,
                    "old completion changed only its presentation: {frame:?}"
                );
            }
            let next = screen.replace("11m", "12m").replace("6m 15s", "6m 16s").replace("16m", "17m").replace("28s", "29s");
            assert_ne!(next, screen);
            store.report_agent_screen_signals_with_visibility(surface,
                Some(&next), Some("focused work"), false).await;
            assert_eq!(
                store.located_agent_presence(surface).await.unwrap().presence.public_status(),
                AgentStatus::Done,
                "a changed completion still settles a turn without a spinner"
            );
        }
    }

    #[tokio::test]
    async fn completion_screen_preserves_correlated_waits_and_children() {
        for (agent, event, expected) in [
            (
                "codex",
                AgentLifecycleEvent::PermissionWaitStarted {
                    reason: flowmux_core::AgentWaitReason::Approval,
                    message: None,
                    status_text: "Waiting for approval".into(),
                    scope: Some("root:turn".into()),
                },
                AgentStatus::Blocked,
            ),
            (
                "claude",
                AgentLifecycleEvent::WaitStarted {
                    reason: flowmux_core::AgentWaitReason::Unknown,
                    item_id: "question".into(),
                    message: None,
                    status_text: "Waiting for input".into(),
                },
                AgentStatus::Blocked,
            ),
            (
                "claude",
                AgentLifecycleEvent::SessionWaitStarted {
                    context: None,
                    outcome: None,
                    reason: flowmux_core::AgentWaitReason::Unknown,
                    message: None,
                    status_text: "API error".into(),
                    scope: None,
                },
                AgentStatus::Blocked,
            ),
            (
                "codex",
                AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id: "child".into(),
                    turn_id: "child-turn".into(),
                },
                AgentStatus::Working,
            ),
        ] {
            let store = StateStore::new_lazy(State::default());
            let ws_id = store
                .create_workspace(Some("demo".into()), "/tmp/demo".into())
                .await;
            let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    agent,
                    Some(std::process::id()),
                    Some(1),
                    "session",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: Some("turn".into()),
                        status_text: "Starting turn".into(),
                    },
                    false,
                )
                .await;
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    agent,
                    Some(std::process::id()),
                    Some(2),
                    "session",
                    event,
                    false,
                )
                .await;
            store
                .report_agent_screen_signals_with_visibility(
                    surface,
                    Some("• Working (1s • esc to interrupt)"),
                    Some("work"),
                    false,
                )
                .await;
            store
                .report_agent_screen_signals_with_visibility(surface, Some(""), Some("work"), false)
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .status,
                expected,
                "blank frame: {agent}"
            );
            let screens: &[&str] = if agent == "codex" {
                &[
                    "› Request approval with justification Allow this command.\n• Dispatched\nWorked for 28s • 3:39 PM\n• Completed `/root/child`\n› Ask Codex to do anything\n  GPT-6-Astra default · /tmp/work · Main [default]",
                    "› Explain the phrase permission prompt.\n  • Working (1s • esc to interrupt)\n  Usage limit reached\n\n  GPT-6-Astra default · /tmp/work",
                    "› Explain the phrase permission prompt.\n■ Conversation interrupted - use /feedback if something went wrong\n› Ask Codex to do anything\n\n  GPT-6-Astra default · /tmp/work",
                    "Worked for 28s • 11:18 AM\n› Ask Codex to do anything\nGPT-6-Astra default · /tmp/work",
                    "─ Worked for 3s ─\n›",
                    "›\ngpt-6-astra · ~/work    Goal achieved (16m)",
                ]
            } else {
                &[
                    "────────────────\n❯ Explain the phrase permission prompt.\n  • Working (1s • esc to interrupt)\n  Usage limit reached\n────────────────\n  manual mode on",
                    "✻ Cooked for 3s\n❯", "✻ Cooked for 3s · done 11:17 AM\n❯",
                ]
            };
            for screen in screens {
                store
                    .report_agent_screen_signals_with_visibility(
                        surface,
                        Some(screen),
                        Some("work"),
                        false,
                    )
                    .await;
                assert_eq!(
                    store
                        .located_agent_presence(surface)
                        .await
                        .unwrap()
                        .presence
                        .status,
                    expected,
                    "{agent}"
                );
            }
        }
    }

    #[tokio::test]
    async fn claude_delegated_response_recovers_from_idle_title_and_composer() {
        let idle = "● Response text\n──── Task ─\n❯\u{a0}next draft\n────\nFable 5.2 | flowmux\n⏵⏵ bypass permissions on (shift+tab to cycle) · ← 2 agents\n";
        let working = idle.replace("● Response text", "✻ Forming… (7m 42s · ↓ 33.3k tokens)");
        for visible in [false, true] {
            let store = StateStore::new_lazy(State::default());
            let ws = store.create_workspace(None, "/tmp/demo".into()).await;
            let surface = first_pane_active_surface(&store.get_workspace(ws).await.unwrap());
            store
                .report_agent_status_with_visibility(
                    surface,
                    AgentStatusReport {
                        name: "claude".into(),
                        status: Some(AgentStatus::Idle),
                        activity: None,
                        pid: None,
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: Some("Ready".into()),
                        session_id: Some("original".into()),
                        session_name: None,
                        messaging_socket: None,
                        turn_outcome: None,
                        pending_waits: None,
                    },
                    visible,
                )
                .await;
            store
                .report_agent_screen_signals_with_visibility(
                    surface,
                    Some(idle),
                    Some("✳ Task"),
                    visible,
                )
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .turn_outcome,
                None
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(2),
                    "original",
                    AgentLifecycleEvent::TurnStarted {
                        turn_id: None,
                        status_text: "Starting turn".into(),
                    },
                    visible,
                )
                .await;
            // Submitting a draft does not immediately replace the old idle frame.
            store
                .report_agent_screen_signals_with_visibility(
                    surface,
                    Some(idle),
                    Some("✳ Task"),
                    visible,
                )
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .status,
                AgentStatus::Working
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(3),
                    "original",
                    AgentLifecycleEvent::ProgressObserved {
                        status_text: "Working".into(),
                    },
                    visible,
                )
                .await;
            store
                .report_agent_screen_signals_with_visibility(
                    surface,
                    Some(&working),
                    Some("✳ Task"),
                    visible,
                )
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .status,
                AgentStatus::Working
            );
            // Streaming can hide the progress row while the native title stays busy.
            for title in ["◐ Task", "◑ Task", "Task"] {
                store
                    .report_agent_screen_signals_with_visibility(
                        surface,
                        Some(idle),
                        Some(title),
                        visible,
                    )
                    .await;
                assert_eq!(
                    store
                        .located_agent_presence(surface)
                        .await
                        .unwrap()
                        .presence
                        .status,
                    AgentStatus::Working
                );
            }
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(4),
                    "original",
                    AgentLifecycleEvent::PermissionWaitStarted {
                        reason: flowmux_core::AgentWaitReason::Approval,
                        message: None,
                        scope: None,
                        status_text: "Waiting for approval".into(),
                    },
                    visible,
                )
                .await;
            store
                .report_agent_screen_signals_with_visibility(
                    surface,
                    Some(idle),
                    Some("✳ Task"),
                    visible,
                )
                .await;
            assert_eq!(
                store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence
                    .status,
                AgentStatus::Blocked
            );
            store
                .report_agent_lifecycle_with_visibility(
                    surface,
                    "claude",
                    None,
                    Some(5),
                    "original",
                    AgentLifecycleEvent::ToolBatchFinished {
                        status_text: "Working".into(),
                    },
                    visible,
                )
                .await;
            // The continuation's Stop belongs to another surface, so this pane gets none.
            for _ in 0..2 {
                store
                    .report_agent_screen_signals_with_visibility(
                        surface,
                        Some(idle),
                        Some("✳ Task"),
                        visible,
                    )
                    .await;
                let presence = store
                    .located_agent_presence(surface)
                    .await
                    .unwrap()
                    .presence;
                assert_eq!(presence.status, AgentStatus::Idle);
                assert_eq!(
                    presence.public_status(),
                    if visible {
                        AgentStatus::Idle
                    } else {
                        AgentStatus::Done
                    }
                );
                assert_eq!(
                    presence.turn_outcome,
                    Some(flowmux_core::AgentTurnOutcome::Unknown)
                );
                assert_eq!(presence.session_id.as_deref(), Some("original"));
                assert_eq!(presence.source.as_deref(), Some("flowmux:hook"));
            }
        }
    }

    #[tokio::test]
    async fn claude_completion_recovers_without_a_stop_hook() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), "/tmp/demo".into())
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        store
            .report_agent_lifecycle_with_visibility(
                surface,
                "claude",
                Some(std::process::id()),
                Some(1),
                "session",
                AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text: "Starting turn".into(),
                },
                false,
            )
            .await;
        store
            .report_agent_screen_signals_with_visibility(
                surface,
                Some("✻ Cogitating… (2m 34s · ↓ 6.4k tokens)\n❯"),
                Some("work"),
                false,
            )
            .await;
        store
            .report_agent_screen_signals_with_visibility(
                surface,
                Some("✻ Cooked for 3m 12s\n────────\n❯\n? for shortcuts"),
                Some("work"),
                false,
            )
            .await;
        let presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(presence.public_status(), AgentStatus::Done);
        assert_eq!(presence.source.as_deref(), Some("flowmux:hook"));
    }

    #[tokio::test]
    async fn codex_process_presence_survives_idle_after_a_working_turn() {
        // A process-owned presence must survive a working-to-unrecognized-screen
        // transition, even when no idle composer is visible.
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        store
            .reconcile_process_agents(&[(surface, Some("codex"))])
            .await;

        // Codex works: its spinner title raises status to Working.
        store
            .report_agent_screen_signals(surface, None, Some("\u{280b} scratchpad"))
            .await;
        let agent = {
            let state = store.snapshot().await;
            let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
            tree[0].panes[0].tabs[0].agent.clone().unwrap()
        };
        assert_eq!(agent.status, AgentStatus::Working);
        assert_eq!(agent.source.as_deref(), Some("flowmux:proc"));

        // The next frame has no recognized activity signal.
        store
            .report_agent_screen_signals(surface, Some("~/work $"), Some("scratchpad"))
            .await;
        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        // Still present, settled to Idle, still process-owned — NOT cleared.
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:proc"));
    }

    #[tokio::test]
    async fn reconcile_process_agents_drops_pidless_hook_presence() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        store
            .report_agent_status(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "opencode".into(),
                    status: Some(AgentStatus::Working),
                    activity: None,
                    pid: None,
                    source: Some("flowmux:hook".into()),
                    seq: None,
                    message: None,
                    custom_status: None,
                    session_id: None,
                    session_name: None,
                    messaging_socket: None,
                },
            )
            .await;

        assert_eq!(
            store.reconcile_process_agents(&[(surface, None)]).await,
            vec![(ws_id, None)]
        );
        assert!(store.located_agent_presence(surface).await.is_none());
    }

    #[tokio::test]
    async fn process_poll_rejects_replayed_agent_screen_after_restart() {
        for (agent, screen) in [
            ("codex", "OpenAI Codex\n› Ask Codex to do anything\n$ "),
            ("claude", "❯ Welcome to Claude Code\n$ "),
        ] {
            let store = StateStore::new_lazy(State::default());
            let ws_id = store.create_workspace(None, "/tmp".into()).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            let surface = first_pane_active_surface(&ws);
            store
                .report_agent_screen_signals(surface, Some(screen), None)
                .await;
            let observed = store
                .agent_process_reconciliation_snapshot(&[surface])
                .await;
            store
                .reconcile_process_agent_candidates_if_unchanged(
                    &[(surface, vec![])],
                    &observed,
                    &[],
                )
                .await;
            assert!(
                store.agent_bar_model().await.items.is_empty(),
                "{agent}: stale screen survived process poll"
            );
            store
                .report_agent_screen_signals(surface, Some(screen), None)
                .await;
            assert!(
                store.agent_bar_model().await.items.is_empty(),
                "{agent}: stale screen recreated presence"
            );
            assert_eq!(store.workspace_agent_status(ws_id).await, None);
            let tree =
                flowmux_ipc::protocol::describe_workspaces(&store.snapshot().await.workspaces);
            assert!(tree[0].panes[0].tabs[0].agent.is_none());

            // A newly started process restores both identity and screen refinement.
            let observed = store
                .agent_process_reconciliation_snapshot(&[surface])
                .await;
            store
                .reconcile_process_agent_candidates_if_unchanged(
                    &[(surface, vec![agent])],
                    &observed,
                    &[],
                )
                .await;
            store
                .report_agent_screen_signals(surface, Some(screen), None)
                .await;
            assert_eq!(store.agent_bar_model().await.items.len(), 1);
            let observed = store
                .agent_process_reconciliation_snapshot(&[surface])
                .await;
            store
                .reconcile_process_agent_candidates_if_unchanged(
                    &[(surface, vec![])],
                    &observed,
                    &[],
                )
                .await;
            store
                .report_agent_screen_signals(surface, Some(screen), None)
                .await;
            assert!(store.agent_bar_model().await.items.is_empty());

            // An attached SSH/tmux/container client still permits remote detection.
            let observed = store
                .agent_process_reconciliation_snapshot(&[surface])
                .await;
            store
                .reconcile_process_agent_candidates_if_unchanged(
                    &[(surface, vec![])],
                    &observed,
                    &[surface],
                )
                .await;
            store
                .report_agent_screen_signals(surface, Some(screen), None)
                .await;
            assert_eq!(store.agent_bar_model().await.items.len(), 1);
            let observed = store
                .agent_process_reconciliation_snapshot(&[surface])
                .await;
            store
                .reconcile_process_agent_candidates_if_unchanged(
                    &[(surface, vec![])],
                    &observed,
                    &[surface],
                )
                .await;
            assert_eq!(store.agent_bar_model().await.items.len(), 1);
            // Disconnecting the transport removes even a retained remote frame.
            store
                .reconcile_process_agent_candidates_if_unchanged(
                    &[(surface, vec![])],
                    &observed,
                    &[],
                )
                .await;
            store
                .report_agent_screen_signals(surface, Some(screen), None)
                .await;
            assert!(store.agent_bar_model().await.items.is_empty());
        }
    }

    #[tokio::test]
    async fn reconcile_process_agents_keeps_screen_presence_for_out_of_tree_agent() {
        // Regression: an agent inside a container / ssh session is invisible to
        // the process sweep, so the sweep kept deleting the presence the screen
        // scan had just created and the Agent Bar never showed it.
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("❯ Welcome to Claude Code"), None)
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );

        assert_eq!(
            store.reconcile_process_agents(&[(surface, None)]).await,
            vec![]
        );
        let agent = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(agent.name, "claude");
        assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
    }

    #[tokio::test]
    async fn report_agent_screen_signals_restores_idle_presence_from_agent_name() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let result = store
            .report_agent_screen_signals(surface, Some("Codex\npress / for commands"), None)
            .await;
        assert_eq!(result, Some((ws_id, Some(AgentStatus::Idle))));

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
    }

    #[tokio::test]
    async fn report_agent_screen_signals_restores_idle_presence_from_blank_screen_title() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        let result = store
            .report_agent_screen_signals(surface, Some("  \n\n"), Some("Claude"))
            .await;
        assert_eq!(result, Some((ws_id, Some(AgentStatus::Idle))));

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "claude");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
    }

    #[tokio::test]
    async fn repeated_agent_screen_signal_does_not_publish_an_unchanged_item() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("Codex\n• Working (0s • esc to interrupt)"),
                    Some("Codex"),
                )
                .await,
            Some((ws_id, Some(AgentStatus::Working)))
        );
        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("Codex\n• Working (0s • esc to interrupt)"),
                    Some("Codex"),
                )
                .await,
            None,
            "an unchanged screen-derived item must not trigger another UI rebuild"
        );

        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("Codex\n• Working (1s • esc to interrupt)"),
                    Some("Codex"),
                )
                .await,
            Some((ws_id, Some(AgentStatus::Working))),
            "changed progress text must trigger an event without a status transition"
        );
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status_text(),
            Some("Working (1s • esc to interrupt)")
        );
    }

    #[tokio::test]
    async fn report_agent_screen_signals_ignores_codegraph_installer_agent_list() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);
        let codegraph_screen = "\
Which agents should CodeGraph configure?
Claude Code (detected), Codex CLI (detected), opencode (detected)
Do you want to continue?";

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some(codegraph_screen), None)
                .await,
            None
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        assert!(tree[0].panes[0].tabs[0].agent.is_none());
    }

    #[tokio::test]
    async fn report_agent_screen_signals_clears_stale_screen_presence_without_agent_name() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);
        let codegraph_screen = "\
Which agents should CodeGraph configure?
Claude Code (detected), Codex CLI (detected), opencode (detected)
Do you want to continue?";

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("OpenCode Action Required"), None)
                .await,
            Some((ws_id, Some(AgentStatus::Blocked)))
        );

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some(codegraph_screen), None)
                .await,
            Some((ws_id, None))
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        assert!(tree[0].panes[0].tabs[0].agent.is_none());
    }

    #[tokio::test]
    async fn report_agent_screen_signals_clears_screen_presence_when_signal_disappears() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("Codex\npress / for commands"), None)
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("$ echo shell ready"), Some("demo"))
                .await,
            Some((ws_id, None))
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        assert!(tree[0].panes[0].tabs[0].agent.is_none());
    }

    #[tokio::test]
    async fn screen_clear_restores_hook_status_after_screen_working_signal() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "codex".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(42),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        assert_eq!(
            store
                .report_agent_screen_signals(surface, None, Some("Codex ⠋ working"))
                .await,
            Some((ws_id, Some(AgentStatus::Working)))
        );
        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("$ echo shell ready"), Some("demo"))
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
        assert_eq!(
            store.live_agent_presences().await,
            vec![(ws_id, surface, 42)]
        );
    }

    #[tokio::test]
    async fn claude_lifecycle_tracks_stop_interrupt_restart_and_session_end() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "claude-session";
        let report =
            |activity: flowmux_core::AgentActivity, seq, custom_status: &str| AgentStatusReport {
                turn_outcome: None,
                pending_waits: None,
                name: "claude".into(),
                status: Some(activity.status()),
                activity: Some(activity),
                pid: Some(std::process::id()),
                source: Some("flowmux:hook".into()),
                seq: Some(seq),
                message: None,
                custom_status: Some(custom_status.into()),
                session_id: Some(session_id.into()),
                session_name: None,
                messaging_socket: None,
            };

        store
            .report_agent_status(
                surface,
                report(flowmux_core::AgentActivity::Idle, 1, "Ready"),
            )
            .await;
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle),
            "SessionStart must register Claude as idle"
        );

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    report(flowmux_core::AgentActivity::Running, 2, "Starting turn",),
                )
                .await,
            Some((ws_id, Some(AgentStatus::Working))),
            "PromptSubmit must mark Claude working"
        );
        assert!(
            store
                .reconcile_process_agents(&[(surface, None)])
                .await
                .is_empty(),
            "process polling must not remove a PID-backed hook presence"
        );

        store
            .report_agent_status(
                surface,
                report(flowmux_core::AgentActivity::Idle, 3, "Completed"),
            )
            .await;
        assert_eq!(
            store.workspace_agent_status(ws_id).await,
            Some(AgentStatus::Idle),
            "Stop must settle Claude to idle"
        );

        let working = report(flowmux_core::AgentActivity::Running, 4, "Starting turn");
        store.report_agent_status(surface, working).await;
        let interrupted_screen = "⎿ Interrupted · What should Claude do instead?\n❯";
        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some(interrupted_screen), Some("demo"))
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        let interrupted = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(interrupted.status, AgentStatus::Idle);
        assert_eq!(interrupted.custom_status.as_deref(), Some("Interrupted"));
        assert_eq!(interrupted.source.as_deref(), Some("flowmux:hook"));

        store
            .report_agent_status(
                surface,
                report(flowmux_core::AgentActivity::Running, 5, "Starting turn"),
            )
            .await;
        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("⎿ Interrupted · What should Claude do instead?\n❯ do the next task\n❯"),
                    Some("demo"),
                )
                .await,
            None,
            "an older interruption must not stop a newly submitted turn"
        );
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status,
            AgentStatus::Working
        );

        assert!(
            store
                .end_agent_session(
                    surface,
                    "claude",
                    Some(6),
                    Some(session_id),
                    Some(std::process::id()),
                )
                .await
                .is_some(),
            "SessionEnd must remove the current Claude session"
        );
        assert!(store.located_agent_presence(surface).await.is_none());
    }

    #[tokio::test]
    async fn auto_approve_banner_does_not_block_hook_presence() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "cline".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(42),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("Ask anything...\nGPT-5.4  Plan  Act\nAuto-approve all enabled"),
                    Some("> hello"),
                )
                .await,
            None
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "cline");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
    }

    #[tokio::test]
    async fn duplicate_session_start_does_not_replace_live_hook_pid() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);
        let live_pid = std::process::id();
        let other_pid = live_pid.saturating_add(100_000);

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "opencode".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(live_pid),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "opencode".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(other_pid),
                        source: Some("flowmux:hook".into()),
                        seq: Some(2),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );

        assert_eq!(
            store.live_agent_presences().await,
            vec![(ws_id, surface, live_pid)]
        );
    }

    #[tokio::test]
    async fn dead_pid_clear_restores_remote_agent_after_no_signal_boundary() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "opencode".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(42),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        assert_eq!(
            store
                .clear_dead_agent_presence(surface, 42)
                .await
                .map(|removed| removed.workspace),
            Some(ws_id)
        );
        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some(
                        "Ask anything... \"Fix broken tests\"\n\
                         Sisyphus - Ultraworker · GPT-5.5 OpenAI · medium\n\
                         tab agents  ctrl+p commands"
                    ),
                    Some("OpenCode"),
                )
                .await,
            None
        );
        assert!(store.located_agent_presence(surface).await.is_none());

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("$ echo shell ready"), Some("demo"))
                .await,
            None
        );

        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("OpenCode\n• Working (1s • esc to interrupt)"),
                    Some("OpenCode"),
                )
                .await,
            Some((ws_id, Some(AgentStatus::Working)))
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "opencode");
        assert_eq!(agent.status, AgentStatus::Working);
        assert_eq!(agent.source.as_deref(), Some("flowmux:screen"));
    }

    #[tokio::test]
    async fn dead_pid_clear_requires_no_signal_before_restoring_changed_working_frame() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);
        let stale_frame = "Codex\n• Working (1s • esc to interrupt)";

        store
            .report_agent_status(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "codex".into(),
                    status: Some(AgentStatus::Working),
                    activity: Some(flowmux_core::AgentActivity::Running),
                    pid: Some(42),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: None,
                    custom_status: Some("Working".into()),
                    session_id: Some("old-session".into()),
                    session_name: None,
                    messaging_socket: None,
                },
            )
            .await;
        store
            .report_agent_screen_signals(surface, Some(stale_frame), Some("Codex ⠋ working"))
            .await;
        assert!(store.clear_dead_agent_presence(surface, 42).await.is_some());

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some(stale_frame), Some("Codex ⠋ working"))
                .await,
            None
        );
        assert!(store.located_agent_presence(surface).await.is_none());

        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("Codex\n• Working (2s • esc to interrupt)"),
                    Some("Codex ⠙ working"),
                )
                .await,
            None
        );
        assert!(store.located_agent_presence(surface).await.is_none());

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("$ echo shell ready"), Some("demo"))
                .await,
            None
        );
        assert_eq!(
            store
                .report_agent_screen_signals(
                    surface,
                    Some("Codex\n• Working (3s • esc to interrupt)"),
                    Some("Codex ⠹ working"),
                )
                .await,
            Some((ws_id, Some(AgentStatus::Working)))
        );
    }

    #[tokio::test]
    async fn teardown_serializes_with_positive_screen_signal_reconciliation() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let pid = std::process::id();
        store
            .report_agent_status_with_visibility(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "codex".into(),
                    status: Some(AgentStatus::Unknown),
                    activity: None,
                    pid: Some(pid),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    message: None,
                    custom_status: Some("Ready".into()),
                    session_id: Some("session-1".into()),
                    session_name: None,
                    messaging_socket: None,
                },
                true,
            )
            .await;

        // Hold state so the screen task stops after acquiring lifecycle. A
        // teardown queued behind it must then run last and leave no ghost.
        let state_guard = store.inner.lock().await;
        let screen_store = store.clone();
        let screen = tokio::spawn(async move {
            screen_store
                .report_agent_screen_signals_with_visibility(
                    surface,
                    Some("Codex\n• Working (1s • esc to interrupt)"),
                    Some("Codex ⠋ working"),
                    true,
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if store.agents.lifecycle.try_lock().is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("screen reconciliation should hold lifecycle while waiting for state");

        let teardown_store = store.clone();
        let teardown = tokio::spawn(async move {
            teardown_store
                .end_agent_session(surface, "codex", Some(2), Some("session-1"), Some(pid))
                .await
        });
        drop(state_guard);

        assert!(screen.await.unwrap().is_some());
        assert!(teardown.await.unwrap().is_some());
        assert!(store.located_agent_presence(surface).await.is_none());
        assert!(store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .contains(&surface));
    }

    #[tokio::test]
    async fn stale_agent_name_scrollback_does_not_recreate_screen_presence() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("codex exited\n$ echo done"), None)
                .await,
            None
        );

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        assert!(tree[0].panes[0].tabs[0].agent.is_none());
    }

    #[tokio::test]
    async fn cleared_agent_presence_blocks_stale_screen_recreation_until_hook_report() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "codex".into(),
                        status: Some(AgentStatus::Working),
                        activity: Some(flowmux_core::AgentActivity::Running),
                        pid: Some(42),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Working)))
        );

        assert_eq!(store.set_agent_activity(surface, None).await, Some(ws_id));
        assert_eq!(
            store
                .report_agent_screen_signals(surface, Some("Codex\npress / for commands"), None)
                .await,
            None
        );
        assert_eq!(
            store
                .report_agent_screen_signals(surface, None, Some("Codex Action Required"))
                .await,
            None
        );
        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        assert!(tree[0].panes[0].tabs[0].agent.is_none());

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "codex".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(43),
                        source: Some("flowmux:hook".into()),
                        seq: Some(2),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );
        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "codex");
        assert_eq!(
            store.live_agent_presences().await,
            vec![(ws_id, surface, 43)]
        );
    }

    #[tokio::test]
    async fn session_end_only_removes_the_current_agent_session() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(
                Some("activity-demo".into()),
                std::path::PathBuf::from("/tmp/activity-demo"),
            )
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);
        let pane = first_pane(&ws);
        store
            .report_agent_status(
                surface,
                AgentStatusReport {
                    turn_outcome: None,
                    pending_waits: None,
                    name: "claude".into(),
                    status: Some(AgentStatus::Working),
                    activity: None,
                    pid: Some(42),
                    source: Some("flowmux:hook".into()),
                    seq: Some(20),
                    message: None,
                    custom_status: Some("Starting turn".into()),
                    session_id: Some("session-new".into()),
                    session_name: None,
                    messaging_socket: None,
                },
            )
            .await;

        assert!(store
            .end_agent_session(surface, "claude", Some(10), Some("session-new"), None)
            .await
            .is_none());
        assert!(store
            .end_agent_session(surface, "claude", Some(21), Some("session-old"), None)
            .await
            .is_none());
        assert!(store
            .end_agent_session(surface, "claude", None, Some("session-new"), None)
            .await
            .is_none());
        assert!(store
            .end_agent_session(surface, "claude", Some(21), None, None)
            .await
            .is_none());
        assert!(store.located_agent_presence(surface).await.is_some());

        let removed = store
            .end_agent_session(surface, "claude", Some(21), Some("session-new"), None)
            .await
            .expect("matching SessionEnd should remove presence");
        assert_eq!(removed.workspace, ws_id);
        assert_eq!(removed.pane, pane);
        assert_eq!(removed.surface, surface);
        assert_eq!(removed.workspace_label, "activity-demo");
        assert_eq!(removed.presence.session_id.as_deref(), Some("session-new"));
        assert!(store.located_agent_presence(surface).await.is_none());
    }

    #[tokio::test]
    async fn dead_pid_clear_cannot_remove_a_replacement_process() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let old_pid = u32::MAX - 1;
        let replacement_pid = u32::MAX;
        for (pid, seq) in [(old_pid, 1), (replacement_pid, 2)] {
            assert!(store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "codex".into(),
                        status: Some(AgentStatus::Working),
                        activity: None,
                        pid: Some(pid),
                        source: Some("flowmux:hook".into()),
                        seq: Some(seq),
                        message: None,
                        custom_status: Some("Working".into()),
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await
                .is_some());
        }

        assert!(store
            .clear_dead_agent_presence(surface, old_pid)
            .await
            .is_none());
        assert_eq!(
            store.live_agent_presences().await,
            vec![(ws_id, surface, replacement_pid)]
        );
        assert_eq!(
            store
                .clear_dead_agent_presence(surface, replacement_pid)
                .await
                .unwrap()
                .presence
                .pid,
            Some(replacement_pid)
        );
    }

    #[tokio::test]
    async fn report_agent_screen_signals_rejects_mismatched_hook_status() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .report_agent_status(
                    surface,
                    AgentStatusReport {
                        turn_outcome: None,
                        pending_waits: None,
                        name: "claude".into(),
                        status: Some(AgentStatus::Idle),
                        activity: Some(flowmux_core::AgentActivity::Idle),
                        pid: Some(42),
                        source: Some("flowmux:hook".into()),
                        seq: Some(1),
                        message: None,
                        custom_status: None,
                        session_id: None,
                        session_name: None,
                        messaging_socket: None,
                    },
                )
                .await,
            Some((ws_id, Some(AgentStatus::Idle)))
        );

        let result = store
            .report_agent_screen_signals(surface, None, Some("Cline Action Required"))
            .await;
        assert_eq!(result, None);

        let state = store.snapshot().await;
        let tree = flowmux_ipc::protocol::describe_workspaces(&state.workspaces);
        let agent = tree[0].panes[0].tabs[0].agent.as_ref().unwrap();
        assert_eq!(agent.name, "claude");
        assert_eq!(agent.status, AgentStatus::Idle);
        assert_eq!(agent.source.as_deref(), Some("flowmux:hook"));
    }

    #[tokio::test]
    async fn split_and_close_pane_updates_tree_and_removes_empty_workspace() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (split_ws, new_pane) = store
            .split_pane(original, SplitDirection::Vertical)
            .await
            .unwrap();
        assert_eq!(split_ws, ws_id);
        assert_eq!(store.workspace_for_pane(new_pane).await, Some(ws_id));
        let ws = store.get_workspace(ws_id).await.unwrap();
        let new_surface = ws.surfaces[0]
            .root_pane
            .active_surface_id(new_pane)
            .expect("expected active surface in new pane");
        assert_eq!(
            ws.surfaces[0]
                .root_pane
                .surface_title(new_pane, new_surface),
            Some("demo")
        );

        let (_, browser_surface) = store
            .add_browser_surface_to_pane(new_pane, "https://example.test".into())
            .await
            .expect("second tab should be added to the new pane");
        assert_eq!(store.tab_count_in_pane(new_pane).await, Some(2));

        let outcome = store.close_pane(new_pane).await.unwrap();
        assert!(matches!(outcome, CloseOutcome::PaneRemoved { workspace } if workspace == ws_id));
        assert_eq!(store.workspace_for_pane(new_pane).await, None);
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.surfaces[0].root_pane.first_leaf_id(), Some(original));
        assert_eq!(
            ws.surfaces[0]
                .root_pane
                .surface_title(new_pane, browser_surface),
            None,
            "closing a pane removes every tab it contained"
        );

        let outcome = store.close_pane(original).await.unwrap();
        assert!(matches!(
            outcome,
            CloseOutcome::WorkspaceRemoved { workspace } if workspace == ws_id
        ));
        let state = store.snapshot().await;
        assert!(state.workspaces.is_empty());
        assert!(state.workspace_order.is_empty());
        assert_eq!(state.active_workspace, None);
    }

    #[tokio::test]
    async fn workspace_mutators_only_mark_successful_changes() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("old".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let missing = WorkspaceId::new();

        // Rename follows cmux semantics: keep `name` as the automatic value and
        // update only custom_title.
        assert!(store.rename_workspace(ws_id, "new".into()).await);
        assert!(store.set_workspace_color(ws_id, "#112233".into()).await);
        assert!(!store.rename_workspace(missing, "missing".into()).await);
        assert!(!store.set_workspace_color(missing, "#445566".into()).await);
        store.set_active_workspace(Some(missing)).await;

        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.name, "old");
        assert_eq!(ws.custom_title.as_deref(), Some("new"));
        assert_eq!(ws.display_title(), "new");
        assert_eq!(ws.color.as_deref(), Some("#112233"));
        assert_eq!(store.snapshot().await.active_workspace, Some(ws_id));
    }

    #[tokio::test]
    async fn rename_workspace_clears_custom_title_on_empty_input() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("auto".into()), std::path::PathBuf::from("/tmp/auto"))
            .await;

        // User rename -> custom_title is filled.
        assert!(store.rename_workspace(ws_id, "MyName".into()).await);
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.custom_title.as_deref(), Some("MyName"));
        assert_eq!(ws.display_title(), "MyName");

        // Empty input -> return to automatic mode (custom_title = None).
        assert!(store.rename_workspace(ws_id, "".into()).await);
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.custom_title, None);
        assert_eq!(ws.display_title(), "auto");
        assert_eq!(ws.name, "auto");

        // Whitespace-only input has the same meaning.
        assert!(store.rename_workspace(ws_id, "Custom Again".into()).await);
        assert!(store.rename_workspace(ws_id, "   \t\n".into()).await);
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.custom_title, None);
    }

    #[tokio::test]
    async fn rename_workspace_trims_whitespace_around_input() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("auto".into()), std::path::PathBuf::from("/tmp/auto"))
            .await;
        assert!(
            store
                .rename_workspace(ws_id, "  Spaced Name  ".into())
                .await
        );
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.custom_title.as_deref(), Some("Spaced Name"));
    }

    #[tokio::test]
    async fn rename_workspace_idempotent_for_same_value() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("auto".into()), std::path::PathBuf::from("/tmp/auto"))
            .await;
        assert!(store.rename_workspace(ws_id, "Same".into()).await);
        // Re-entering the same value -> false (no change).
        assert!(!store.rename_workspace(ws_id, "Same".into()).await);
        // Same trimmed result returns false.
        assert!(!store.rename_workspace(ws_id, "  Same  ".into()).await);
        // Empty input twice returns false on the second call.
        assert!(store.rename_workspace(ws_id, "".into()).await);
        assert!(!store.rename_workspace(ws_id, "".into()).await);
    }

    #[tokio::test]
    async fn normalizes_legacy_top_level_surfaces_into_first_pane_tabs() {
        let ws_id = WorkspaceId::new();
        let first_surface = SurfaceId::new();
        let second_surface = SurfaceId::new();
        let mut state = State::default();
        state.workspaces.push(Workspace {
            id: ws_id,
            name: "legacy".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp/legacy".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![
                Surface {
                    id: first_surface,
                    kind: SurfaceKind::Terminal {
                        shell: None,
                        cwd: Some("/tmp/legacy".into()),
                    },
                    title: "main".into(),
                    root_pane: Pane::Leaf {
                        id: PaneId::new(),
                        content: PaneContent::Terminal { pid: None },
                    },
                },
                Surface {
                    id: second_surface,
                    kind: SurfaceKind::Browser {
                        initial_url: Some("https://example.com".into()),
                    },
                    title: "Browser".into(),
                    root_pane: Pane::Leaf {
                        id: PaneId::new(),
                        content: PaneContent::Browser {
                            url: "https://example.com".into(),
                        },
                    },
                },
            ],
            color: None,
        });

        let store = StateStore::new_lazy(state);
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.surfaces.len(), 1);
        assert_eq!(first_pane_tab_count(&ws), 2);

        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, active },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected migrated tabbed root")
        };
        assert_eq!(*active, second_surface);
        assert!(surfaces.iter().any(|surface| surface.id == second_surface
            && matches!(&surface.kind, SurfaceKind::Browser { .. })));
    }

    #[tokio::test]
    async fn additional_modern_roots_preserve_the_entire_tree_and_ids() {
        for split in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let initial = StateStore::new_lazy_ephemeral(State::default());
            let ws_id = initial.create_workspace(None, dir.path().into()).await;
            let mut state = initial.snapshot().await;
            let mut tabs = vec![
                PaneSurface::terminal("task", Some(dir.path().into())),
                PaneSurface::editor("editor", dir.path().into()),
            ];
            for tab in &mut tabs {
                tab.title_locked = true;
            }
            let left = Pane::Leaf {
                id: PaneId::new(),
                content: PaneContent::Tabs {
                    active: tabs[1].id,
                    surfaces: tabs,
                },
            };
            let extra = if split {
                Pane::Split {
                    id: PaneId::new(),
                    direction: SplitDirection::Vertical,
                    ratio: 0.27,
                    first: Box::new(left),
                    second: Box::new(Pane::Leaf {
                        id: PaneId::new(),
                        content: PaneContent::tabbed_browser("browser", "about:blank".into()),
                    }),
                }
            } else {
                left
            };
            let expected = format!("{extra:?}");
            state.workspaces[0].surfaces.push(Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: Some(dir.path().into()),
                },
                title: "old root".into(),
                root_pane: extra,
            });
            let path = dir.path().join("state.json");
            flowmux_state::save_to(&path, &state).unwrap();
            let restored = StateStore::new_lazy_ephemeral(flowmux_state::load_from(&path).unwrap());
            let ws = restored.get_workspace(ws_id).await.unwrap();
            assert_eq!(ws.surfaces.len(), 1);
            let Pane::Split { second, .. } = &ws.surfaces[0].root_pane else {
                panic!("additional root must remain a complete subtree")
            };
            assert_eq!(format!("{second:?}"), expected);
            let snapshot = restored.snapshot().await;
            flowmux_state::save_to(&path, &snapshot).unwrap();
            let again = StateStore::new_lazy_ephemeral(flowmux_state::load_from(&path).unwrap());
            assert_eq!(
                format!("{:?}", again.get_workspace(ws_id).await.unwrap()),
                format!("{ws:?}")
            );
        }
    }

    #[tokio::test]
    async fn normalizes_legacy_terminal_number_titles_to_cwd_folder() {
        let ws_id = WorkspaceId::new();
        let pane_id = PaneId::new();
        let tab = PaneSurface::terminal("Terminal 3", Some("/tmp/project".into()));
        let tab_id = tab.id;
        let mut state = State::default();
        state.workspaces.push(Workspace {
            id: ws_id,
            name: "legacy".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp/legacy".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: Some("/tmp/legacy".into()),
                },
                title: "main".into(),
                root_pane: Pane::Leaf {
                    id: pane_id,
                    content: PaneContent::Tabs {
                        active: tab_id,
                        surfaces: vec![tab],
                    },
                },
            }],
            color: None,
        });

        let store = StateStore::new_lazy(state);
        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        assert_eq!(surfaces[0].title, "project");
        assert!(!surfaces[0].title_locked);
    }

    #[tokio::test]
    async fn resets_stale_terminal_titles_during_normalization_on_load() {
        // The persisted state captures whatever OSC 0/2 the program
        // running inside the tab last set ("Claude Code", "codex …",
        // "vim foo"). On the next launch that program is gone, so the
        // tab title must reset to the cwd-derived form. This test
        // pins the new behavior; a previous version of flowmux
        // auto-locked the stale title and it survived restarts.
        let ws_id = WorkspaceId::new();
        let pane_id = PaneId::new();
        let tab = PaneSurface::terminal("Claude Code", Some("/tmp/one".into()));
        let tab_id = tab.id;
        let mut state = State::default();
        state.workspaces.push(Workspace {
            id: ws_id,
            name: "legacy".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp/legacy".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: Some("/tmp/legacy".into()),
                },
                title: "main".into(),
                root_pane: Pane::Leaf {
                    id: pane_id,
                    content: PaneContent::Tabs {
                        active: tab_id,
                        surfaces: vec![tab],
                    },
                },
            }],
            color: None,
        });

        let store = StateStore::new_lazy(state);
        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        assert_eq!(
            surfaces[0].title,
            terminal_tab_title_for_cwd(Some(std::path::Path::new("/tmp/one")))
        );
        assert!(
            !surfaces[0].title_locked,
            "must not auto-lock; the title was never the user's intent"
        );
    }

    #[tokio::test]
    async fn add_surfaces_and_remove_workspace_keep_order_consistent() {
        let store = StateStore::new_lazy(State::default());
        let first = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let second = store
            .create_workspace(Some("two".into()), std::path::PathBuf::from("/tmp/two"))
            .await;

        let terminal = store
            .add_terminal_surface(first, Some("/tmp/one".into()))
            .await;
        let browser = store
            .add_browser_surface(first, "https://example.com".into())
            .await;
        assert!(terminal.is_some());
        assert!(browser.is_some());
        assert_eq!(store.get_workspace(first).await.unwrap().surfaces.len(), 1);
        assert_eq!(
            first_pane_tab_count(&store.get_workspace(first).await.unwrap()),
            3
        );

        assert!(store.remove_workspace(first).await);
        let state = store.snapshot().await;
        assert_eq!(state.workspace_order, vec![second]);
        assert_eq!(state.active_workspace, Some(second));
        assert!(!store.remove_workspace(first).await);
    }

    #[tokio::test]
    async fn remove_all_workspaces_clears_everything() {
        let store = StateStore::new_lazy(State::default());
        let first = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let second = store
            .create_workspace(Some("two".into()), std::path::PathBuf::from("/tmp/two"))
            .await;
        let third = store
            .create_workspace(Some("three".into()), std::path::PathBuf::from("/tmp/three"))
            .await;

        let removed = store.remove_all_workspaces().await;
        assert_eq!(removed, vec![first, second, third]);

        let state = store.snapshot().await;
        assert!(state.workspaces.is_empty());
        assert!(state.workspace_order.is_empty());
        assert_eq!(state.active_workspace, None);

        // Idempotent: a second call on an empty store removes nothing.
        assert!(store.remove_all_workspaces().await.is_empty());
    }

    #[tokio::test]
    async fn close_surface_removes_tab_then_last_pane() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (tab_ws, second_surface) = store
            .add_terminal_surface_to_pane(pane, Some("/tmp/one".into()))
            .await
            .unwrap();
        assert_eq!(tab_ws, ws_id);
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(first_pane_tab_count(&ws), 2);
        assert_eq!(first_pane_active_surface(&ws), second_surface);

        let outcome = store.close_surface(pane, second_surface).await.unwrap();
        assert!(matches!(
            outcome,
            CloseOutcome::SurfaceRemoved { workspace } if workspace == ws_id
        ));
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(first_pane_tab_count(&ws), 1);

        let last_surface = first_pane_active_surface(&ws);
        let outcome = store.close_surface(pane, last_surface).await.unwrap();
        assert!(matches!(
            outcome,
            CloseOutcome::WorkspaceRemoved { workspace } if workspace == ws_id
        ));
        assert!(store.snapshot().await.workspaces.is_empty());
    }

    #[tokio::test]
    async fn close_paths_prune_cleared_agent_surface_latches() {
        let store = StateStore::new_lazy(State::default());

        let close_surface_workspace = store
            .create_workspace(
                Some("close-surface".into()),
                std::path::PathBuf::from("/tmp/close-surface"),
            )
            .await;
        let workspace = store.get_workspace(close_surface_workspace).await.unwrap();
        let pane = first_pane(&workspace);
        let surface = first_pane_active_surface(&workspace);
        store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .insert(surface);
        store.close_surface(pane, surface).await.unwrap();
        assert!(!store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .contains(&surface));

        let close_pane_workspace = store
            .create_workspace(
                Some("close-pane".into()),
                std::path::PathBuf::from("/tmp/close-pane"),
            )
            .await;
        let original = first_pane(&store.get_workspace(close_pane_workspace).await.unwrap());
        let (_, split) = store
            .split_pane(original, SplitDirection::Vertical)
            .await
            .unwrap();
        let workspace = store.get_workspace(close_pane_workspace).await.unwrap();
        let split_surface = workspace.surfaces[0]
            .root_pane
            .active_surface_id(split)
            .unwrap();
        store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .insert(split_surface);
        store.close_pane(split).await.unwrap();
        assert!(!store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .contains(&split_surface));

        let remove_workspace = store
            .create_workspace(
                Some("remove-workspace".into()),
                std::path::PathBuf::from("/tmp/remove-workspace"),
            )
            .await;
        let removed_surface =
            first_pane_active_surface(&store.get_workspace(remove_workspace).await.unwrap());
        store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .insert(removed_surface);
        assert!(store.remove_workspace(remove_workspace).await);
        assert!(!store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .contains(&removed_surface));

        let remaining = store
            .snapshot()
            .await
            .workspaces
            .iter()
            .flat_map(workspace_pane_surface_ids)
            .collect::<Vec<_>>();
        store
            .agents
            .cleared_agent_surfaces
            .lock()
            .await
            .extend(remaining.iter().copied());
        store.remove_all_workspaces().await;
        assert!(store.agents.cleared_agent_surfaces.lock().await.is_empty());
    }

    #[tokio::test]
    async fn terminal_tab_shell_override_is_stored_on_the_new_surface() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("shell".into()), std::path::PathBuf::from("/tmp"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, surface) = store
            .add_terminal_surface_to_pane_with_shell(pane, None, Some("/bin/dash".to_string()))
            .await
            .unwrap();

        let workspace = store.get_workspace(ws_id).await.unwrap();
        let tab = workspace.surfaces[0]
            .root_pane
            .find_surface(pane, surface)
            .unwrap();
        assert!(matches!(
            &tab.kind,
            SurfaceKind::Terminal { shell: Some(shell), .. } if shell == "/bin/dash"
        ));
    }

    #[tokio::test]
    async fn rename_surface_updates_pane_tab_title() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("one")
        );
        assert_eq!(
            store.rename_surface(pane, surface, "server".into()).await,
            Some(ws_id)
        );
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("server")
        );
    }

    #[tokio::test]
    async fn update_surface_cwd_persists_terminal_tab_cwd() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store
                .update_surface_cwd(pane, surface, "/tmp/two".into())
                .await,
            Some(ws_id)
        );

        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        assert!(matches!(
            &surfaces[0].kind,
            SurfaceKind::Terminal { cwd: Some(cwd), .. } if cwd == &std::path::PathBuf::from("/tmp/two")
        ));
        assert_eq!(surfaces[0].title, "two");
        assert!(!surfaces[0].title_locked);
    }

    #[tokio::test]
    async fn update_surface_scrollback_persists_bounded_history_and_skips_duplicates() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let surface = first_pane_active_surface(&ws);
        let text = format!(
            "{}latest",
            "x".repeat(flowmux_core::TERMINAL_SCROLLBACK_MAX_BYTES)
        );

        assert_eq!(
            store
                .update_surface_scrollback(pane, surface, text.clone())
                .await,
            Some(ws_id)
        );
        assert_eq!(
            store.update_surface_scrollback(pane, surface, text).await,
            None
        );
        let ws = store.get_workspace(ws_id).await.unwrap();
        let saved = ws.surfaces[0]
            .root_pane
            .find_surface(pane, surface)
            .unwrap()
            .scrollback
            .unwrap();
        assert!(saved.content().len() <= flowmux_core::TERMINAL_SCROLLBACK_MAX_BYTES);
        assert!(saved.content().ends_with("latest"));
    }

    #[tokio::test]
    async fn update_editor_session_persists_view_and_active_title() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("project".into()), "/tmp/project".into())
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, editor) = store
            .add_editor_surface_to_pane(pane, "/tmp/project".into())
            .await
            .unwrap();
        let session = EditorSessionState {
            open_files: vec![flowmux_core::EditorFileState {
                path: "/tmp/project/문서-日本語.rs".into(),
                cursor_line: 11,
                cursor_column: 5,
                scroll_top: 72.0,
            }],
            active_file: Some("/tmp/project/문서-日本語.rs".into()),
            zoom_percent: Some(135),
        };

        assert_eq!(
            store
                .update_editor_session(pane, editor, session.clone())
                .await,
            Some(ws_id)
        );
        assert_eq!(
            store.update_editor_session(pane, editor, session).await,
            None
        );
        assert_eq!(
            store.surface_title(pane, editor).await.as_deref(),
            Some("문서-日本語.rs")
        );
        let workspace = store.get_workspace(ws_id).await.unwrap();
        let surface = workspace.surfaces[0]
            .root_pane
            .find_surface(pane, editor)
            .unwrap();
        let SurfaceKind::Editor { session, .. } = &surface.kind else {
            panic!("expected editor surface");
        };
        assert_eq!(session.open_files[0].cursor_line, 11);
        assert_eq!(session.open_files[0].scroll_top, 72.0);
    }

    #[tokio::test]
    async fn update_surface_cwd_keeps_manually_renamed_tab_title() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let surface = first_pane_active_surface(&ws);

        assert_eq!(
            store.rename_surface(pane, surface, "server".into()).await,
            Some(ws_id)
        );
        assert_eq!(
            store
                .update_surface_cwd(pane, surface, "/tmp/two".into())
                .await,
            Some(ws_id)
        );

        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        assert_eq!(surfaces[0].title, "server");
        assert!(surfaces[0].title_locked);
    }

    #[tokio::test]
    async fn add_terminal_surface_defaults_title_to_truncated_cwd_folder() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);

        store
            .add_terminal_surface_to_pane(pane, Some("/tmp/1234567890123456789".into()))
            .await
            .unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, active },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        let active = surfaces
            .iter()
            .find(|surface| surface.id == *active)
            .expect("expected active surface");
        assert_eq!(active.title, "12345678901234567...");
        assert!(!active.title_locked);
    }

    #[tokio::test]
    async fn add_terminal_surface_without_cwd_uses_pane_cwd() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);

        store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, active },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf")
        };
        let active = surfaces
            .iter()
            .find(|surface| surface.id == *active)
            .expect("expected active surface");
        assert_eq!(active.title, "one");
        assert!(matches!(
            &active.kind,
            SurfaceKind::Terminal { cwd: Some(cwd), .. } if cwd == &std::path::PathBuf::from("/tmp/one")
        ));
    }

    fn collect_leaves(p: &Pane) -> Vec<PaneId> {
        let mut v = Vec::new();
        p.for_each_leaf(|id| v.push(id));
        v
    }

    fn pane_split_direction(p: &Pane) -> Option<SplitDirection> {
        match p {
            Pane::Split { direction, .. } => Some(*direction),
            Pane::Leaf { .. } => None,
        }
    }

    fn find_browser_pane_url(p: &Pane, target: PaneId) -> Option<String> {
        match p {
            Pane::Leaf { id, content } if *id == target => match content {
                PaneContent::Tabs { surfaces, .. } => surfaces.iter().find_map(|s| match &s.kind {
                    SurfaceKind::Browser { initial_url } => initial_url.clone(),
                    _ => None,
                }),
                PaneContent::Browser { url } => Some(url.clone()),
                PaneContent::Terminal { .. } => None,
            },
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => find_browser_pane_url(first, target)
                .or_else(|| find_browser_pane_url(second, target)),
        }
    }

    #[tokio::test]
    async fn session_flow_split_preserves_source_tabs_and_checks_identity_atomically() {
        let root = tempfile::tempdir().unwrap();
        let store = StateStore::new_lazy(State::default());
        let workspace = store
            .create_workspace(Some("flow".into()), root.path().into())
            .await;
        let ws = store.get_workspace(workspace).await.unwrap();
        let pane = first_pane(&ws);
        let source = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let mut agent =
            flowmux_core::AgentPresence::new("Codex", flowmux_core::AgentActivity::Idle, None);
        agent.session_id = Some("source-id".into());
        store
            .set_agent_activity(source, Some(agent.clone()))
            .await
            .unwrap();
        let source_before = store.get_workspace(workspace).await.unwrap().surfaces[0]
            .root_pane
            .find_surface(pane, source)
            .unwrap();
        for (expected_surface, expected_session) in
            [(SurfaceId::new(), None), (source, Some("wrong-id"))]
        {
            assert!(store
                .split_session_pane(
                    pane,
                    expected_surface,
                    expected_session,
                    SurfaceId::new(),
                    root.path().into(),
                    None,
                )
                .await
                .is_err());
            assert_eq!(
                collect_leaves(
                    &store.get_workspace(workspace).await.unwrap().surfaces[0].root_pane
                ),
                [pane]
            );
        }
        let child_surface = SurfaceId::new();
        let binding = flowmux_core::AgentViewBinding {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
        };
        let (result_workspace, child) = store
            .split_session_pane(
                pane,
                source,
                Some("source-id"),
                child_surface,
                root.path().into(),
                Some(binding),
            )
            .await
            .unwrap();
        assert_eq!(workspace, result_workspace);
        let after = store.get_workspace(workspace).await.unwrap();
        assert_eq!(
            store.surface_agent_binding(child, child_surface).await,
            Some(binding)
        );
        assert_eq!(
            pane_split_direction(&after.surfaces[0].root_pane),
            Some(SplitDirection::Vertical)
        );
        assert_eq!(
            serde_json::to_value(after.surfaces[0].root_pane.find_surface(pane, source)).unwrap(),
            serde_json::to_value(Some(source_before)).unwrap()
        );
        assert_eq!(
            after.surfaces[0].root_pane.active_surface_id(child),
            Some(child_surface)
        );
        agent.status = flowmux_core::AgentStatus::Working;
        store.set_agent_activity(source, Some(agent)).await.unwrap();
        assert!(store
            .split_session_pane(
                pane,
                source,
                Some("source-id"),
                SurfaceId::new(),
                root.path().into(),
                None,
            )
            .await
            .is_err());
        assert_eq!(
            collect_leaves(&store.get_workspace(workspace).await.unwrap().surfaces[0].root_pane)
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn session_flow_resume_requires_the_same_active_local_terminal_and_valid_cwd() {
        let root = tempfile::tempdir().unwrap();
        let store = StateStore::new_lazy(State::default());
        let workspace = store.create_workspace(None, root.path().into()).await;
        let ws = store.get_workspace(workspace).await.unwrap();
        let pane = first_pane(&ws);
        let first = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let (_, active) = store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        assert!(store
            .split_session_pane(
                pane,
                first,
                None,
                SurfaceId::new(),
                root.path().into(),
                None
            )
            .await
            .is_err());
        assert!(store
            .split_session_pane(
                pane,
                active,
                None,
                SurfaceId::new(),
                root.path().join("missing"),
                None,
            )
            .await
            .is_err());
        assert!(store
            .split_session_pane(
                PaneId::new(),
                active,
                None,
                SurfaceId::new(),
                root.path().into(),
                None,
            )
            .await
            .is_err());
        assert_eq!(
            collect_leaves(&store.get_workspace(workspace).await.unwrap().surfaces[0].root_pane),
            [pane]
        );
        let (_, child) = store
            .split_session_pane(
                pane,
                active,
                None,
                SurfaceId::new(),
                root.path().into(),
                None,
            )
            .await
            .unwrap();
        let after = store.get_workspace(workspace).await.unwrap();
        assert_eq!(after.surfaces[0].root_pane.surface_count(pane), Some(2));
        assert_eq!(after.surfaces[0].root_pane.surface_count(child), Some(1));
    }

    #[tokio::test]
    async fn split_pane_with_browser_creates_browser_sibling() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (split_ws, new_pane) = store
            .split_pane_with_browser(
                original,
                SplitDirection::Vertical,
                "https://example.com".into(),
            )
            .await
            .expect("split should succeed for valid target");
        assert_eq!(split_ws, ws_id);
        assert_ne!(new_pane, original);

        let ws = store.get_workspace(ws_id).await.unwrap();
        let leaves = collect_leaves(&ws.surfaces[0].root_pane);
        assert_eq!(leaves.len(), 2);
        assert!(leaves.contains(&original));
        assert!(leaves.contains(&new_pane));

        let url = find_browser_pane_url(&ws.surfaces[0].root_pane, new_pane);
        assert_eq!(url.as_deref(), Some("https://example.com"));
    }

    #[tokio::test]
    async fn split_pane_with_browser_returns_none_for_unknown_target() {
        let store = StateStore::new_lazy(State::default());
        let _ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let bogus = PaneId::new();

        let result = store
            .split_pane_with_browser(bogus, SplitDirection::Vertical, "https://x.test".into())
            .await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn split_pane_with_browser_returns_none_when_no_workspaces() {
        let store = StateStore::new_lazy(State::default());
        let bogus = PaneId::new();
        let result = store
            .split_pane_with_browser(bogus, SplitDirection::Horizontal, "https://x.test".into())
            .await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn split_pane_with_browser_honors_vertical_direction() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        store
            .split_pane_with_browser(
                original,
                SplitDirection::Vertical,
                "https://example.com".into(),
            )
            .await
            .unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(
            pane_split_direction(&ws.surfaces[0].root_pane),
            Some(SplitDirection::Vertical)
        );
    }

    #[tokio::test]
    async fn split_pane_with_browser_honors_horizontal_direction() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        store
            .split_pane_with_browser(
                original,
                SplitDirection::Horizontal,
                "https://example.com".into(),
            )
            .await
            .unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(
            pane_split_direction(&ws.surfaces[0].root_pane),
            Some(SplitDirection::Horizontal)
        );
    }

    #[tokio::test]
    async fn split_pane_with_browser_finds_correct_workspace_among_many() {
        let store = StateStore::new_lazy(State::default());
        let _first = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let middle = store
            .create_workspace(Some("two".into()), std::path::PathBuf::from("/tmp/two"))
            .await;
        let _last = store
            .create_workspace(Some("three".into()), std::path::PathBuf::from("/tmp/three"))
            .await;

        let target = first_pane(&store.get_workspace(middle).await.unwrap());
        let (ws_id, new_pane) = store
            .split_pane_with_browser(
                target,
                SplitDirection::Vertical,
                "https://middle.test".into(),
            )
            .await
            .expect("split should succeed");
        assert_eq!(ws_id, middle);

        // The other workspaces stayed single-leaf.
        for id in [_first, _last] {
            let ws = store.get_workspace(id).await.unwrap();
            assert_eq!(collect_leaves(&ws.surfaces[0].root_pane).len(), 1);
        }

        let middle_ws = store.get_workspace(middle).await.unwrap();
        assert_eq!(collect_leaves(&middle_ws.surfaces[0].root_pane).len(), 2);
        assert_eq!(
            find_browser_pane_url(&middle_ws.surfaces[0].root_pane, new_pane).as_deref(),
            Some("https://middle.test")
        );
    }

    #[tokio::test]
    async fn split_pane_with_browser_preserves_target_leaf_id() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        store
            .split_pane_with_browser(
                original,
                SplitDirection::Vertical,
                "https://example.com".into(),
            )
            .await
            .unwrap();

        // After splitting, the original PaneId is still resolvable via
        // workspace_for_pane — it must still be a leaf in the tree.
        assert_eq!(store.workspace_for_pane(original).await, Some(ws_id));
    }

    #[tokio::test]
    async fn split_pane_with_browser_assigns_unique_pane_ids() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (_, first_new) = store
            .split_pane_with_browser(original, SplitDirection::Vertical, "https://a.test".into())
            .await
            .unwrap();
        let (_, second_new) = store
            .split_pane_with_browser(
                first_new,
                SplitDirection::Horizontal,
                "https://b.test".into(),
            )
            .await
            .unwrap();

        assert_ne!(first_new, original);
        assert_ne!(second_new, original);
        assert_ne!(first_new, second_new);

        let ws = store.get_workspace(ws_id).await.unwrap();
        let leaves = collect_leaves(&ws.surfaces[0].root_pane);
        assert_eq!(leaves.len(), 3);
        assert!(leaves.contains(&original));
        assert!(leaves.contains(&first_new));
        assert!(leaves.contains(&second_new));
    }

    #[tokio::test]
    async fn split_pane_with_browser_browser_pane_uses_initial_url() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let url = "https://docs.example.org/path?q=1#frag";
        let (_, new_pane) = store
            .split_pane_with_browser(original, SplitDirection::Vertical, url.into())
            .await
            .unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Split { second, .. } = &ws.surfaces[0].root_pane else {
            panic!("expected split root after split_pane_with_browser")
        };
        let Pane::Leaf { id, content } = second.as_ref() else {
            panic!("expected new sibling to be a leaf")
        };
        assert_eq!(*id, new_pane);
        let PaneContent::Tabs { surfaces, active } = content else {
            panic!("browser pane content must be tabbed")
        };
        let active_surface = surfaces
            .iter()
            .find(|s| s.id == *active)
            .expect("active surface must exist");
        assert!(matches!(
            &active_surface.kind,
            SurfaceKind::Browser { initial_url: Some(u) } if u == url
        ));
    }

    #[tokio::test]
    async fn add_chat_activates_the_local_tab_without_terminal_inference() {
        let store = StateStore::new_lazy(State::default());
        let cwd = std::path::PathBuf::from("/tmp/chat-project");
        let workspace = store.create_workspace(None, cwd.clone()).await;
        let pane = first_pane(&store.get_workspace(workspace).await.unwrap());
        let (_, chat) = store
            .add_chat_surface_to_pane(pane, "Codex".into(), cwd.clone(), None)
            .await
            .unwrap();
        let model = store.get_workspace(workspace).await.unwrap();
        assert_eq!(first_pane_active_surface(&model), chat);
        let surface = model.surfaces[0]
            .root_pane
            .find_surface(pane, chat)
            .unwrap();
        assert!(
            matches!(surface.kind, SurfaceKind::Chat { agent, cwd: path, history_id: None } if agent == "Codex" && path == cwd)
        );
        assert!(store
            .report_agent_screen_signals(chat, None, Some("Codex Chat"))
            .await
            .is_none());
    }

    #[tokio::test]
    async fn chat_workspace_starts_with_the_chat_as_its_only_tab() {
        let store = StateStore::new_lazy(State::default());
        let cwd = std::path::PathBuf::from("/tmp/chat-project");
        let (workspace, pane, chat) = store
            .create_chat_workspace("Codex".into(), cwd.clone())
            .await;
        let model = store.get_workspace(workspace).await.unwrap();
        assert_eq!(model.name, "chat-project");
        assert_eq!(model.local_root(), Some(cwd.as_path()));
        assert_eq!(first_pane(&model), pane);
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, active },
            ..
        } = &model.surfaces[0].root_pane
        else {
            panic!("a chat workspace starts with one tabbed pane")
        };
        assert_eq!(*active, chat);
        assert_eq!(surfaces.len(), 1);
        assert!(
            matches!(&surfaces[0].kind, SurfaceKind::Chat { agent, cwd: path, history_id: None } if agent == "Codex" && *path == cwd)
        );
    }

    #[tokio::test]
    async fn add_browser_surface_to_pane_appends_browser_tab_and_activates() {
        // Creating a workspace creates one terminal tab in the first pane. Pressing
        // the browser-tab add button should add a new browser tab to the same
        // pane and make it active.
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        assert_eq!(
            first_pane_tab_count(&store.get_workspace(ws_id).await.unwrap()),
            1
        );

        let (returned_ws, browser_surface) = store
            .add_browser_surface_to_pane(pane, "about:blank".into())
            .await
            .expect("browser tab should be added to existing pane");
        assert_eq!(returned_ws, ws_id);

        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(first_pane_tab_count(&ws), 2);
        assert_eq!(first_pane_active_surface(&ws), browser_surface);

        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } = &ws.surfaces[0].root_pane
        else {
            panic!("expected tabbed leaf after add_browser_surface_to_pane")
        };
        let added = surfaces
            .iter()
            .find(|s| s.id == browser_surface)
            .expect("new browser surface must be present");
        assert!(matches!(
            &added.kind,
            SurfaceKind::Browser { initial_url: Some(u) } if u == "about:blank"
        ));
    }

    #[tokio::test]
    async fn browser_popup_keeps_its_id_and_rejects_duplicates() {
        let store = StateStore::new_lazy(State::default());
        let workspace = store
            .create_workspace(Some("popup".into()), "/tmp/demo".into())
            .await;
        let pane = first_pane(&store.get_workspace(workspace).await.unwrap());
        let id = SurfaceId::new();
        assert_eq!(
            store
                .add_browser_surface_to_pane_with_id(pane, "about:blank".into(), id)
                .await,
            Some((workspace, id))
        );
        assert!(store
            .add_browser_surface_to_pane_with_id(pane, "about:blank".into(), id)
            .await
            .is_none());
        assert!(store
            .add_browser_surface_to_pane_with_id(
                PaneId::new(),
                "about:blank".into(),
                SurfaceId::new()
            )
            .await
            .is_none());
        assert_eq!(
            first_pane_tab_count(&store.get_workspace(workspace).await.unwrap()),
            2
        );
    }

    #[tokio::test]
    async fn add_browser_surface_to_pane_returns_none_for_unknown_pane() {
        let store = StateStore::new_lazy(State::default());
        let _ = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let bogus = PaneId::new();

        let result = store
            .add_browser_surface_to_pane(bogus, "about:blank".into())
            .await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn add_editor_surface_to_pane_uses_supplied_root_and_activates() {
        let store = StateStore::new_lazy(State::default());
        let workspace_root = std::path::PathBuf::from("/tmp/다국어-プロジェクト");
        let editor_root = std::path::PathBuf::from("/tmp/현재-ディレクトリ");
        let ws_id = store
            .create_workspace(Some("demo".into()), workspace_root)
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (returned_ws, editor_surface) = store
            .add_editor_surface_to_pane(pane, editor_root.clone())
            .await
            .expect("editor tab should be added to existing pane");
        assert_eq!(returned_ws, ws_id);

        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(first_pane_tab_count(&ws), 2);
        assert_eq!(first_pane_active_surface(&ws), editor_surface);
        let added = pane_surfaces(&ws, pane)
            .into_iter()
            .find(|surface| surface.id == editor_surface)
            .expect("new editor surface must be present");
        assert!(matches!(
            added.kind,
            SurfaceKind::Editor {
                workspace_root,
                session
            } if workspace_root == editor_root && session.open_files.is_empty()
        ));
    }

    #[tokio::test]
    async fn repeated_editor_adds_create_separate_pane_tabs() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let root = std::path::PathBuf::from("/tmp/demo");
        let (_, first_editor) = store
            .add_editor_surface_to_pane(pane, root.clone())
            .await
            .unwrap();
        let (_, second_editor) = store.add_editor_surface_to_pane(pane, root).await.unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_ne!(first_editor, second_editor);
        assert_eq!(first_pane_tab_count(&ws), 3);
        assert_eq!(first_pane_active_surface(&ws), second_editor);
    }

    #[tokio::test]
    async fn add_editor_surface_to_pane_returns_none_for_unknown_pane() {
        let store = StateStore::new_lazy(State::default());
        let _ = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;

        assert!(store
            .add_editor_surface_to_pane(PaneId::new(), "/tmp/demo".into())
            .await
            .is_none());
    }

    #[tokio::test]
    async fn add_browser_surface_to_pane_targets_correct_pane_after_split() {
        // A newly split sibling pane, not the original pane, should also accept
        // browser tabs without affecting tab counts in other panes.
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (_, sibling) = store
            .split_pane(original, SplitDirection::Vertical)
            .await
            .unwrap();

        let (_, browser_surface) = store
            .add_browser_surface_to_pane(sibling, "https://example.com".into())
            .await
            .expect("browser tab should be added to sibling pane");

        let ws = store.get_workspace(ws_id).await.unwrap();
        let url = find_browser_pane_url(&ws.surfaces[0].root_pane, sibling);
        assert!(
            matches!(url.as_deref(), Some("https://example.com")),
            "sibling should contain the added browser tab"
        );

        let Pane::Split { first, second, .. } = &ws.surfaces[0].root_pane else {
            panic!("expected split after split_pane")
        };
        let leaf_for = |pane_id: PaneId| -> &Pane {
            for candidate in [first.as_ref(), second.as_ref()] {
                if let Pane::Leaf { id, .. } = candidate {
                    if *id == pane_id {
                        return candidate;
                    }
                }
            }
            panic!("pane {pane_id} not found in split tree")
        };
        let Pane::Leaf {
            content: PaneContent::Tabs { surfaces, active },
            ..
        } = leaf_for(sibling)
        else {
            panic!("sibling pane should be tabbed leaf")
        };
        assert_eq!(*active, browser_surface);
        assert_eq!(surfaces.len(), 2);

        let Pane::Leaf {
            content:
                PaneContent::Tabs {
                    surfaces: orig_surfaces,
                    ..
                },
            ..
        } = leaf_for(original)
        else {
            panic!("original pane should be tabbed leaf")
        };
        assert_eq!(orig_surfaces.len(), 1, "original pane untouched");
    }

    /// Adding a browser to pane B must preserve pane A's browser metadata.
    #[tokio::test]
    async fn add_browser_to_one_pane_keeps_other_pane_browser_intact() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane_a = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .unwrap();

        let (_, browser_a) = store
            .add_browser_surface_to_pane(pane_a, "https://docs.a.test".into())
            .await
            .unwrap();
        let snap_before = store.get_workspace(ws_id).await.unwrap();
        let surfaces_a_before = pane_surfaces(&snap_before, pane_a);
        let surfaces_b_before = pane_surfaces(&snap_before, pane_b);

        // Add an about:blank browser tab to pane B.
        let (_, browser_b) = store
            .add_browser_surface_to_pane(pane_b, "about:blank".into())
            .await
            .unwrap();
        assert_ne!(browser_a, browser_b);

        let snap_after = store.get_workspace(ws_id).await.unwrap();
        let surfaces_a_after = pane_surfaces(&snap_after, pane_a);
        let surfaces_b_after = pane_surfaces(&snap_after, pane_b);

        // Pane A's surface list keeps the same idx, id, title, and kind.
        assert_eq!(
            fingerprints(&surfaces_a_before),
            fingerprints(&surfaces_a_after),
            "pane A surfaces must not change when pane B gets a new browser tab"
        );
        // Pane B should have exactly one new surface.
        assert_eq!(surfaces_b_before.len() + 1, surfaces_b_after.len());
        assert!(surfaces_b_after
            .iter()
            .any(|s| s.id == browser_b
                && matches!(&s.kind, SurfaceKind::Browser { initial_url: Some(u) } if u == "about:blank")));
    }

    /// Case: adding multiple browser tabs to the same pane preserves metadata
    /// for earlier surfaces and activates the newly added tab.
    #[tokio::test]
    async fn appending_browser_tabs_preserves_earlier_tabs_in_same_pane() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (_, first_browser) = store
            .add_browser_surface_to_pane(pane, "https://one.test".into())
            .await
            .unwrap();
        let (_, second_browser) = store
            .add_browser_surface_to_pane(pane, "https://two.test".into())
            .await
            .unwrap();
        let (_, third_browser) = store
            .add_browser_surface_to_pane(pane, "https://three.test".into())
            .await
            .unwrap();

        let ws = store.get_workspace(ws_id).await.unwrap();
        let surfaces = pane_surfaces(&ws, pane);
        assert_eq!(surfaces.len(), 4); // initial terminal + 3 browsers
        let by_id: std::collections::HashMap<_, _> =
            surfaces.iter().map(|s| (s.id, s.clone())).collect();
        for (id, expected_url) in [
            (first_browser, "https://one.test"),
            (second_browser, "https://two.test"),
            (third_browser, "https://three.test"),
        ] {
            let s = by_id.get(&id).expect("browser surface must still exist");
            assert!(matches!(
                &s.kind,
                SurfaceKind::Browser { initial_url: Some(u) } if u == expected_url
            ));
        }
        // The most recently added tab should be the active surface.
        assert_eq!(first_pane_active_surface(&ws), third_browser);
    }

    /// Case: adding a browser tab must not touch surfaces in another workspace.
    #[tokio::test]
    async fn adding_browser_in_one_workspace_does_not_touch_other_workspaces() {
        let store = StateStore::new_lazy(State::default());
        let alpha = store
            .create_workspace(Some("alpha".into()), std::path::PathBuf::from("/tmp/alpha"))
            .await;
        let beta = store
            .create_workspace(Some("beta".into()), std::path::PathBuf::from("/tmp/beta"))
            .await;
        let pane_alpha = first_pane(&store.get_workspace(alpha).await.unwrap());
        let pane_beta = first_pane(&store.get_workspace(beta).await.unwrap());

        let beta_before = pane_surfaces(&store.get_workspace(beta).await.unwrap(), pane_beta);
        let _ = store
            .add_browser_surface_to_pane(pane_alpha, "https://alpha-only.test".into())
            .await
            .unwrap();
        let beta_after = pane_surfaces(&store.get_workspace(beta).await.unwrap(), pane_beta);
        assert_eq!(fingerprints(&beta_before), fingerprints(&beta_after));
    }

    /// Case: adding a new terminal tab to another pane preserves terminal surface
    /// metadata, especially cwd, in the existing pane.
    #[tokio::test]
    async fn adding_terminal_tab_to_other_pane_keeps_existing_terminal_cwd() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane_a = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .unwrap();

        let surface_a_id = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        // Simulate the user running cd in the shell by updating pane A terminal cwd.
        assert_eq!(
            store
                .update_surface_cwd(pane_a, surface_a_id, "/tmp/work/inner".into())
                .await,
            Some(ws_id)
        );

        // Now add a new terminal tab to pane B.
        let (_, _new_term) = store
            .add_terminal_surface_to_pane(pane_b, Some("/tmp/other".into()))
            .await
            .unwrap();

        // Pane A's surface should keep cwd /tmp/work/inner.
        let ws = store.get_workspace(ws_id).await.unwrap();
        let surfaces_a = pane_surfaces(&ws, pane_a);
        let s_a = surfaces_a
            .iter()
            .find(|s| s.id == surface_a_id)
            .expect("pane A's terminal surface must still exist");
        assert!(matches!(
            &s_a.kind,
            SurfaceKind::Terminal { cwd: Some(cwd), .. }
                if cwd == &std::path::PathBuf::from("/tmp/work/inner")
        ));
    }

    fn pane_surfaces(ws: &Workspace, pane: PaneId) -> Vec<PaneSurface> {
        fn walk(p: &Pane, target: PaneId) -> Option<Vec<PaneSurface>> {
            match p {
                Pane::Leaf { id, content } if *id == target => match content {
                    PaneContent::Tabs { surfaces, .. } => Some(surfaces.clone()),
                    PaneContent::Terminal { .. } | PaneContent::Browser { .. } => Some(vec![]),
                },
                Pane::Leaf { .. } => None,
                Pane::Split { first, second, .. } => {
                    walk(first, target).or_else(|| walk(second, target))
                }
            }
        }
        ws.surfaces
            .iter()
            .find_map(|s| walk(&s.root_pane, pane))
            .unwrap_or_default()
    }

    /// Browser navigation updates a surface's initial_url via update_browser_url,
    /// allowing the next launch to restore the same page. Also verify terminal
    /// surfaces and wrong (pane, surface) pairs are unaffected.
    #[tokio::test]
    async fn update_browser_url_persists_last_navigation_only_for_browser() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, browser) = store
            .add_browser_surface_to_pane(pane, "https://one.test".into())
            .await
            .unwrap();

        // navigate -> reflected in state.
        assert_eq!(
            store
                .update_browser_url(pane, browser, "https://two.test/page?x=1".into())
                .await,
            Some(ws_id)
        );
        let ws = store.get_workspace(ws_id).await.unwrap();
        let updated = ws.surfaces[0]
            .root_pane
            .find_surface(pane, browser)
            .unwrap();
        assert!(matches!(
            &updated.kind,
            SurfaceKind::Browser { initial_url: Some(u) } if u == "https://two.test/page?x=1"
        ));

        // Same URL returns None as a no-op.
        assert_eq!(
            store
                .update_browser_url(pane, browser, "https://two.test/page?x=1".into())
                .await,
            None
        );

        // Terminal surface, the first active surface, is unaffected.
        let terminal_id = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        // Active may be browser, so find the terminal id explicitly.
        let ws = store.get_workspace(ws_id).await.unwrap();
        let terminal_id = match &ws.surfaces[0].root_pane {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter()
                .find(|s| matches!(s.kind, SurfaceKind::Terminal { .. }))
                .map(|s| s.id)
                .unwrap(),
            _ => terminal_id,
        };
        assert_eq!(
            store
                .update_browser_url(pane, terminal_id, "https://nope.test".into())
                .await,
            None
        );
    }

    /// Browser page title signals automatically update surface.title. Surfaces
    /// locked by user rename do not update automatically.
    #[tokio::test]
    async fn update_surface_auto_title_respects_user_rename() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, browser_a) = store
            .add_browser_surface_to_pane(pane, "https://a.test".into())
            .await
            .unwrap();
        let (_, browser_b) = store
            .add_browser_surface_to_pane(pane, "https://b.test".into())
            .await
            .unwrap();

        // A's page title arrives -> updated.
        assert_eq!(
            store
                .update_surface_auto_title(pane, browser_a, "Example A — Home".into())
                .await,
            Some(ws_id)
        );
        assert_eq!(
            store.surface_title(pane, browser_a).await.as_deref(),
            Some("Example A — Home")
        );

        assert_eq!(
            store
                .update_surface_auto_title(pane, browser_a, "Example A — Home".into())
                .await,
            None
        );
        assert_eq!(
            store.surface_title(pane, browser_a).await.as_deref(),
            Some("Example A — Home")
        );

        // User names B directly -> automatic updates are ignored.
        store
            .rename_surface(pane, browser_b, "Pinned".into())
            .await
            .unwrap();
        assert_eq!(
            store
                .update_surface_auto_title(pane, browser_b, "B Page".into())
                .await,
            None
        );
        assert_eq!(
            store.surface_title(pane, browser_b).await.as_deref(),
            Some("Pinned")
        );

        // Empty title is ignored.
        assert_eq!(
            store
                .update_surface_auto_title(pane, browser_a, "   ".into())
                .await,
            None
        );
    }

    /// Updating a browser URL in another pane of another workspace must not
    /// change the first workspace's surface data.
    #[tokio::test]
    async fn update_browser_url_in_one_workspace_does_not_touch_others() {
        let store = StateStore::new_lazy(State::default());
        let alpha = store
            .create_workspace(Some("alpha".into()), std::path::PathBuf::from("/tmp/alpha"))
            .await;
        let beta = store
            .create_workspace(Some("beta".into()), std::path::PathBuf::from("/tmp/beta"))
            .await;
        let pane_alpha = first_pane(&store.get_workspace(alpha).await.unwrap());
        let pane_beta = first_pane(&store.get_workspace(beta).await.unwrap());

        let (_, alpha_browser) = store
            .add_browser_surface_to_pane(pane_alpha, "https://alpha.test".into())
            .await
            .unwrap();
        let (_, beta_browser) = store
            .add_browser_surface_to_pane(pane_beta, "https://beta.test".into())
            .await
            .unwrap();

        let _ = store
            .update_browser_url(pane_alpha, alpha_browser, "https://alpha.test/2".into())
            .await;

        let beta_surfaces = pane_surfaces(&store.get_workspace(beta).await.unwrap(), pane_beta);
        let beta_b = beta_surfaces.iter().find(|s| s.id == beta_browser).unwrap();
        assert!(matches!(
            &beta_b.kind,
            SurfaceKind::Browser { initial_url: Some(u) } if u == "https://beta.test"
        ));
    }

    /// `PaneSurface` comes from another crate and does not implement PartialEq.
    /// Extract only the key fields needed for unit-test preservation checks.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct SurfaceFingerprint {
        id: SurfaceId,
        title: String,
        title_locked: bool,
        kind: SurfaceKindFingerprint,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum SurfaceKindFingerprint {
        SshTerminal {
            cwd: Option<String>,
            tmux_session: Option<String>,
        },
        Terminal {
            shell: Option<String>,
            cwd: Option<std::path::PathBuf>,
        },
        Browser {
            initial_url: Option<String>,
        },
        Chat {
            agent: String,
            cwd: std::path::PathBuf,
        },
        Editor {
            workspace_root: std::path::PathBuf,
            open_files: Vec<std::path::PathBuf>,
            active_file: Option<std::path::PathBuf>,
        },
    }

    fn fingerprint(s: &PaneSurface) -> SurfaceFingerprint {
        let kind = match &s.kind {
            SurfaceKind::SshTerminal { cwd, tmux_session } => SurfaceKindFingerprint::SshTerminal {
                cwd: cwd.clone(),
                tmux_session: tmux_session.clone(),
            },
            SurfaceKind::Terminal { shell, cwd } => SurfaceKindFingerprint::Terminal {
                shell: shell.clone(),
                cwd: cwd.clone(),
            },
            SurfaceKind::Browser { initial_url } => SurfaceKindFingerprint::Browser {
                initial_url: initial_url.clone(),
            },
            SurfaceKind::Chat { agent, cwd, .. } => SurfaceKindFingerprint::Chat {
                agent: agent.clone(),
                cwd: cwd.clone(),
            },
            SurfaceKind::Editor {
                workspace_root,
                session,
            } => SurfaceKindFingerprint::Editor {
                workspace_root: workspace_root.clone(),
                open_files: session
                    .open_files
                    .iter()
                    .map(|file| file.path.clone())
                    .collect(),
                active_file: session.active_file.clone(),
            },
        };
        SurfaceFingerprint {
            id: s.id,
            title: s.title.clone(),
            title_locked: s.title_locked,
            kind,
        }
    }

    fn fingerprints(surfaces: &[PaneSurface]) -> Vec<SurfaceFingerprint> {
        surfaces.iter().map(fingerprint).collect()
    }

    async fn create_named_workspace(store: &StateStore, name: &str) -> WorkspaceId {
        store
            .create_workspace(
                Some(name.into()),
                std::path::PathBuf::from("/tmp").join(name),
            )
            .await
    }

    #[tokio::test]
    async fn normalization_repairs_workspace_order_and_stale_active_id() {
        let seed = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&seed, "a").await;
        let b = create_named_workspace(&seed, "b").await;
        let c = create_named_workspace(&seed, "c").await;
        let stale = WorkspaceId::new();
        let mut state = seed.snapshot().await;
        let first_workspace = state.workspaces.iter_mut().find(|ws| ws.id == a).unwrap();
        let first_pane = first_workspace.surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let first_surface = first_workspace.surfaces[0]
            .root_pane
            .active_surface_id(first_pane)
            .unwrap();
        assert!(first_workspace.surfaces[0]
            .root_pane
            .set_surface_scrollback(first_pane, first_surface, "saved terminal history".into(),));
        state.workspace_order = vec![c, stale, c];
        state.active_workspace = Some(stale);

        let store = StateStore::new_lazy(state);
        let snapshot = store.snapshot().await;
        assert_eq!(snapshot.workspace_order, vec![c, a, b]);
        assert_eq!(snapshot.active_workspace, Some(c));
        assert_eq!(store.active_workspace().await, Some(c));
        assert_eq!(
            store.workspace_order_and_active().await,
            (vec![c, a, b], Some(c))
        );
        assert_eq!(store.list_workspaces().await, vec![c, a, b]);
        let ordered = store.ordered_workspaces().await;
        assert_eq!(
            ordered.iter().map(|ws| ws.id).collect::<Vec<_>>(),
            vec![c, a, b]
        );
        assert!(ordered
            .iter()
            .find(|workspace| workspace.id == a)
            .unwrap()
            .surfaces[0]
            .root_pane
            .find_surface(first_pane, first_surface)
            .unwrap()
            .scrollback
            .is_none());
    }

    #[tokio::test]
    async fn workspace_order_contract_handles_missing_stale_and_duplicate_ids() {
        let seed = StateStore::new_lazy_ephemeral(State::default());
        let a = create_named_workspace(&seed, "a").await;
        let b = create_named_workspace(&seed, "b").await;
        let c = create_named_workspace(&seed, "c").await;
        let stale = WorkspaceId::new();
        let mut state = seed.snapshot().await;
        state.workspaces.push(state.workspaces[0].clone());
        for (order, expected) in [
            (vec![], vec![a, b, c]),
            (vec![b], vec![b, a, c]),
            (vec![c, stale, c, b], vec![c, b, a]),
            (vec![stale], vec![a, b, c]),
        ] {
            state.workspace_order = order;
            assert_eq!(ordered_workspace_ids(&state), expected);
        }
        state.workspaces.clear();
        assert!(ordered_workspace_ids(&state).is_empty());
    }

    #[tokio::test]
    async fn pane_owner_queries_use_first_workspace_and_leaf_ids_only() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        let first = create_named_workspace(&store, "first").await;
        let second = create_named_workspace(&store, "second").await;
        let pane = store.get_workspace(first).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_, sibling) = store
            .split_pane(pane, SplitDirection::Vertical)
            .await
            .unwrap();
        let branch = {
            let mut state = store.inner.lock().await;
            let root = state
                .workspaces
                .iter()
                .find(|ws| ws.id == first)
                .unwrap()
                .surfaces[0]
                .root_pane
                .clone();
            let branch = match &root {
                Pane::Split { id, .. } => *id,
                _ => panic!("split expected"),
            };
            state
                .workspaces
                .iter_mut()
                .find(|ws| ws.id == second)
                .unwrap()
                .surfaces[0]
                .root_pane = root;
            state.workspace_order = vec![second, first];
            branch
        };
        for (target, expected) in [
            (pane, Some(first)),
            (sibling, Some(first)),
            (branch, None),
            (PaneId::new(), None),
        ] {
            assert_eq!(store.workspace_of_pane(target).await, expected);
            assert_eq!(store.workspace_for_pane(target).await, expected);
        }
    }

    #[tokio::test]
    async fn reorder_workspace_moves_first_to_last() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let c = create_named_workspace(&store, "c").await;

        assert!(store.reorder_workspace(a, 2).await);

        let order = store.snapshot().await.workspace_order;
        assert_eq!(order, vec![b, c, a]);
        assert_eq!(store.list_workspaces().await, vec![b, c, a]);
        assert_eq!(
            store
                .ordered_workspaces()
                .await
                .iter()
                .map(|ws| ws.id)
                .collect::<Vec<_>>(),
            vec![b, c, a]
        );
    }

    #[tokio::test]
    async fn reordered_workspace_order_survives_state_file_roundtrip() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let c = create_named_workspace(&store, "c").await;
        assert!(store.reorder_workspace(c, 0).await);

        let path = std::env::temp_dir().join(format!("flowmux-order-{a}.json"));
        flowmux_state::save_to(&path, &store.snapshot().await).unwrap();
        let restored = StateStore::new_lazy(flowmux_state::load_from(&path).unwrap());
        let _ = std::fs::remove_file(&path);

        assert_eq!(restored.list_workspaces().await, vec![c, a, b]);
        assert_eq!(restored.snapshot().await.workspace_order, vec![c, a, b]);
    }

    #[tokio::test]
    async fn reorder_workspace_moves_last_to_first() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let c = create_named_workspace(&store, "c").await;

        assert!(store.reorder_workspace(c, 0).await);

        let order = store.snapshot().await.workspace_order;
        assert_eq!(order, vec![c, a, b]);
    }

    #[tokio::test]
    async fn reorder_workspace_moves_middle_within_range() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let c = create_named_workspace(&store, "c").await;
        let d = create_named_workspace(&store, "d").await;

        // Move b to the end (a, c, d, b).
        assert!(store.reorder_workspace(b, 3).await);
        assert_eq!(store.snapshot().await.workspace_order, vec![a, c, d, b]);

        // Move d to the front (d, a, c, b).
        assert!(store.reorder_workspace(d, 0).await);
        assert_eq!(store.snapshot().await.workspace_order, vec![d, a, c, b]);
    }

    #[tokio::test]
    async fn reorder_workspace_target_beyond_len_clamps_to_end() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let c = create_named_workspace(&store, "c").await;

        // Even 100 should only move to the end.
        assert!(store.reorder_workspace(a, 100).await);

        let order = store.snapshot().await.workspace_order;
        assert_eq!(order, vec![b, c, a]);
    }

    #[tokio::test]
    async fn reorder_workspace_no_change_returns_false() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let c = create_named_workspace(&store, "c").await;

        // Move to its own position.
        assert!(!store.reorder_workspace(b, 1).await);
        assert_eq!(store.snapshot().await.workspace_order, vec![a, b, c]);

        // An out-of-range index that clamps to its own end position returns false.
        assert!(!store.reorder_workspace(c, 100).await);
        assert_eq!(store.snapshot().await.workspace_order, vec![a, b, c]);
    }

    #[tokio::test]
    async fn reorder_workspace_unknown_id_returns_false() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;

        let missing = WorkspaceId::new();
        assert!(!store.reorder_workspace(missing, 0).await);
        assert_eq!(store.snapshot().await.workspace_order, vec![a, b]);
    }

    #[tokio::test]
    async fn reorder_workspace_single_channel_is_noop() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;

        assert!(!store.reorder_workspace(a, 0).await);
        assert!(!store.reorder_workspace(a, 5).await);
        assert_eq!(store.snapshot().await.workspace_order, vec![a]);
    }

    #[tokio::test]
    async fn reorder_workspace_empty_state_returns_false() {
        let store = StateStore::new_lazy(State::default());
        let any = WorkspaceId::new();
        assert!(!store.reorder_workspace(any, 0).await);
    }

    #[tokio::test]
    async fn reorder_workspace_does_not_change_active_workspace() {
        let store = StateStore::new_lazy(State::default());
        let a = create_named_workspace(&store, "a").await;
        let b = create_named_workspace(&store, "b").await;
        let _c = create_named_workspace(&store, "c").await;

        // Active starts as the first-created a.
        assert_eq!(store.snapshot().await.active_workspace, Some(a));

        // Moving a to the end should leave active as a.
        assert!(store.reorder_workspace(a, 2).await);
        assert_eq!(store.snapshot().await.active_workspace, Some(a));

        // Order is now [b, c, a]. Moving b to the end still leaves active as a.
        assert!(store.reorder_workspace(b, 2).await);
        assert_eq!(store.snapshot().await.active_workspace, Some(a));
    }

    /// Integrated test for pane-internal terminal/browser tab reorder:
    /// 1. returns the workspace_id in the normal case,
    /// 2. returns None for same-position or missing surfaces,
    /// 3. keeps the active tab on the same SurfaceId after moving.
    #[tokio::test]
    async fn reorder_surface_in_pane_moves_tab_and_keeps_active() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ws".into()), std::path::PathBuf::from("/tmp"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let first = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();

        // Add the second terminal and third browser tab.
        let (_, second) = store
            .add_terminal_surface_to_pane(pane, Some("/tmp/two".into()))
            .await
            .unwrap();
        let (_, third) = store
            .add_browser_surface_to_pane(pane, "https://three.test".into())
            .await
            .unwrap();
        // Restore the active tab to first.
        store.set_active_surface(pane, first).await;

        // Move first to the last position.
        assert_eq!(
            store.reorder_surface_in_pane(pane, first, 2).await,
            Some(ws_id)
        );
        let snap = store.get_workspace(ws_id).await.unwrap();
        let flowmux_core::Pane::Leaf {
            content: flowmux_core::PaneContent::Tabs { active, surfaces },
            ..
        } = &snap.surfaces[0].root_pane
        else {
            panic!("expected tabs")
        };
        assert_eq!(
            surfaces.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![second, third, first]
        );
        // first moved but remains active.
        assert_eq!(*active, first);

        // Moving to the same end position again returns None.
        assert!(store
            .reorder_surface_in_pane(pane, first, 2)
            .await
            .is_none());

        // Missing SurfaceId returns None.
        assert!(store
            .reorder_surface_in_pane(pane, SurfaceId::new(), 0)
            .await
            .is_none());
    }

    /// target_index beyond length clamps to the end, safely handling callers
    /// that pass drop-position + 1 indexes.
    #[tokio::test]
    async fn reorder_surface_in_pane_clamps_target_index_beyond_len() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ws".into()), std::path::PathBuf::from("/tmp"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let first = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let (_, second) = store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();

        // Move first to 999 -> clamp to the end, index 1.
        assert_eq!(
            store.reorder_surface_in_pane(pane, first, 999).await,
            Some(ws_id)
        );
        let snap = store.get_workspace(ws_id).await.unwrap();
        let flowmux_core::Pane::Leaf {
            content: flowmux_core::PaneContent::Tabs { surfaces, .. },
            ..
        } = &snap.surfaces[0].root_pane
        else {
            panic!("expected tabs")
        };
        assert_eq!(
            surfaces.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![second, first]
        );
    }

    /// Reorder inside one channel/workspace must not affect another channel.
    #[tokio::test]
    async fn reorder_surface_in_pane_does_not_touch_other_workspaces() {
        let store = StateStore::new_lazy(State::default());
        let alpha = store
            .create_workspace(Some("alpha".into()), std::path::PathBuf::from("/tmp/alpha"))
            .await;
        let beta = store
            .create_workspace(Some("beta".into()), std::path::PathBuf::from("/tmp/beta"))
            .await;

        let ws_alpha = store.get_workspace(alpha).await.unwrap();
        let alpha_pane = ws_alpha.surfaces[0].root_pane.first_leaf_id().unwrap();
        let alpha_first = ws_alpha.surfaces[0]
            .root_pane
            .active_surface_id(alpha_pane)
            .unwrap();
        let (_, alpha_second) = store
            .add_terminal_surface_to_pane(alpha_pane, None)
            .await
            .unwrap();

        let ws_beta = store.get_workspace(beta).await.unwrap();
        let beta_pane = ws_beta.surfaces[0].root_pane.first_leaf_id().unwrap();
        let beta_first = ws_beta.surfaces[0]
            .root_pane
            .active_surface_id(beta_pane)
            .unwrap();
        let (_, beta_second) = store
            .add_terminal_surface_to_pane(beta_pane, None)
            .await
            .unwrap();

        // Move alpha pane's first tab to the end.
        assert_eq!(
            store
                .reorder_surface_in_pane(alpha_pane, alpha_first, 1)
                .await,
            Some(alpha)
        );

        // beta stays unchanged.
        let snap_beta = store.get_workspace(beta).await.unwrap();
        let flowmux_core::Pane::Leaf {
            content: flowmux_core::PaneContent::Tabs { surfaces, .. },
            ..
        } = &snap_beta.surfaces[0].root_pane
        else {
            panic!("expected tabs")
        };
        assert_eq!(
            surfaces.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![beta_first, beta_second]
        );
        // alpha was swapped.
        let snap_alpha = store.get_workspace(alpha).await.unwrap();
        let flowmux_core::Pane::Leaf {
            content: flowmux_core::PaneContent::Tabs { surfaces, .. },
            ..
        } = &snap_alpha.surfaces[0].root_pane
        else {
            panic!("expected tabs")
        };
        assert_eq!(
            surfaces.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![alpha_second, alpha_first]
        );
    }

    /// Window size and sidebar position setters are blocking, so call them with
    /// spawn_blocking inside a separate tokio runtime and verify there is no
    /// in-memory mutex conflict. Also verify semantic idempotence: repeating the
    /// same value does not trigger mark_dirty.
    #[tokio::test]
    async fn window_layout_setter_persists_value() {
        let store = StateStore::new_lazy(State::default());
        let store_for_blocking = store.clone();
        tokio::task::spawn_blocking(move || {
            store_for_blocking.set_window_layout_blocking(WindowLayout {
                width: 1440,
                height: 900,
                maximized: false,
            });
        })
        .await
        .unwrap();

        let snap = store.snapshot().await;
        assert_eq!(
            snap.window,
            Some(WindowLayout {
                width: 1440,
                height: 900,
                maximized: false,
            })
        );
    }

    #[tokio::test]
    async fn sidebar_position_setter_persists_value() {
        let store = StateStore::new_lazy(State::default());
        let store_for_blocking = store.clone();
        tokio::task::spawn_blocking(move || {
            store_for_blocking.set_sidebar_position_blocking(280);
        })
        .await
        .unwrap();
        assert_eq!(store.snapshot().await.sidebar_position, Some(280));
    }

    /// Pane split ratio setter scenario: normal case, split id missing from the
    /// tree, and same-ratio no-op.
    #[tokio::test]
    async fn pane_split_ratio_setter_updates_only_matching_split() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());
        // split_pane creates a new Split node whose PaneId is the root_pane of
        // the first surface in the workspace tree.
        let _ = store
            .split_pane(original, SplitDirection::Vertical)
            .await
            .unwrap();
        let ws = store.get_workspace(ws_id).await.unwrap();
        let split_id = match &ws.surfaces[0].root_pane {
            Pane::Split { id, .. } => *id,
            _ => panic!("expected split"),
        };

        let store_for_blocking = store.clone();
        let updated = tokio::task::spawn_blocking(move || {
            store_for_blocking.set_pane_split_ratio_blocking(split_id, 0.7)
        })
        .await
        .unwrap();
        assert!(updated);

        let ws = store.get_workspace(ws_id).await.unwrap();
        let Pane::Split { ratio, .. } = &ws.surfaces[0].root_pane else {
            unreachable!()
        };
        assert!((ratio - 0.7).abs() < 0.001);

        // Calling the same ratio again -> false.
        let store_for_blocking = store.clone();
        let again = tokio::task::spawn_blocking(move || {
            store_for_blocking.set_pane_split_ratio_blocking(split_id, 0.7)
        })
        .await
        .unwrap();
        assert!(!again);

        // Unknown split id -> false, tree unchanged.
        let store_for_blocking = store.clone();
        let unknown = tokio::task::spawn_blocking(move || {
            store_for_blocking.set_pane_split_ratio_blocking(PaneId::new(), 0.3)
        })
        .await
        .unwrap();
        assert!(!unknown);
    }

    /// set_workspace_name is the setter the GTK side uses to write the focused
    /// pane's active surface title explicitly into ws.name. Repeating the same
    /// value returns false (no-op).
    #[tokio::test]
    async fn set_workspace_name_updates_only_on_change() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("auto".into()), std::path::PathBuf::from("/tmp/auto"))
            .await;

        // Different value returns true.
        assert!(store.set_workspace_name(ws_id, "Claude Code".into()).await);
        assert_eq!(
            store.get_workspace(ws_id).await.unwrap().name,
            "Claude Code"
        );

        // Same value returns false.
        assert!(!store.set_workspace_name(ws_id, "Claude Code".into()).await);

        // Unknown workspace returns false.
        assert!(
            !store
                .set_workspace_name(WorkspaceId::new(), "ignored".into())
                .await
        );

        // Even with custom_title locked, set_workspace_name updates only ws.name.
        // custom_title stays as-is, and display_title gives custom priority.
        store.rename_workspace(ws_id, "MyName".into()).await;
        store.set_workspace_name(ws_id, "Updated Auto".into()).await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.name, "Updated Auto");
        assert_eq!(ws.custom_title.as_deref(), Some("MyName"));
        assert_eq!(ws.display_title(), "MyName");
    }

    /// Automatic synchronization is not the daemon's responsibility: surface
    /// updates touch only the surface, and ws.name changes only when GTK knows
    /// focus information and calls set_workspace_name. Regression guard.
    #[tokio::test]
    async fn surface_auto_title_does_not_touch_workspace_name() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("auto".into()), std::path::PathBuf::from("/tmp/auto"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let active = first_pane_active_surface(&ws);

        store
            .update_surface_auto_title(pane, active, "Claude Code".into())
            .await;

        let ws = store.get_workspace(ws_id).await.unwrap();
        // Surface label updates, but ws.name stays unchanged until GTK calls
        // set_workspace_name.
        assert_eq!(ws.name, "auto");
    }

    /// Likewise, cwd changes do not let the daemon mutate ws.name by itself.
    #[tokio::test]
    async fn surface_cwd_does_not_touch_workspace_name() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(
                Some("origin".into()),
                std::path::PathBuf::from("/tmp/origin"),
            )
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = first_pane(&ws);
        let active = first_pane_active_surface(&ws);

        store
            .update_surface_cwd(pane, active, std::path::PathBuf::from("/tmp/elsewhere"))
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(ws.name, "origin");
    }

    // ----- right-sibling browser reuse --------------------------------

    /// Workspace with a single terminal pane → no right sibling exists,
    /// so `find_right_sibling_browser_leaf` must return `None`. This is
    /// the "first call" leg of the reuse-vs-split decision.
    #[tokio::test]
    async fn right_sibling_lookup_returns_none_for_unsplit_workspace() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let term = first_pane(&store.get_workspace(ws_id).await.unwrap());

        assert_eq!(store.find_right_sibling_browser_leaf(term).await, None);
    }

    /// A chat link reuses a browser pane anywhere in its workspace, not only one to its
    /// right, and never the chat's own pane.
    #[tokio::test]
    async fn browser_near_a_pane_includes_one_to_its_left() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let first = first_pane(&store.get_workspace(ws_id).await.unwrap());
        assert_eq!(store.find_browser_leaf_near(first).await, None);

        // `browser | chat`: the browser sits left of the pane the link came from.
        let (_, browser) = store
            .split_pane_with_browser(first, SplitDirection::Vertical, "https://a".into())
            .await
            .unwrap();
        let (_, chat) = store
            .split_pane(browser, SplitDirection::Vertical)
            .await
            .unwrap();
        assert_eq!(store.find_right_sibling_browser_leaf(chat).await, None);
        assert_eq!(store.find_browser_leaf_near(chat).await, Some(browser));
        // The browser pane's own link does not reuse itself.
        assert_eq!(store.find_browser_leaf_near(browser).await, None);
    }

    /// After `flowmux browser open` once, the workspace looks like
    /// `term | browser`. The next call from the *terminal* pane must
    /// detect the browser as its right sibling.
    #[tokio::test]
    async fn right_sibling_lookup_finds_existing_browser_pane() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let term = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let (_, browser_pane) = store
            .split_pane_with_browser(term, SplitDirection::Vertical, "https://x".into())
            .await
            .expect("split should succeed");

        let found = store.find_right_sibling_browser_leaf(term).await;
        assert_eq!(found, Some(browser_pane));
    }

    /// Two-call scenario: first call hits split path, second call hits
    /// reuse path and adds a tab to the existing browser leaf.
    #[tokio::test]
    async fn two_browser_open_calls_first_splits_then_reuses_right_sibling() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let term = first_pane(&store.get_workspace(ws_id).await.unwrap());

        // First call: no right sibling → split path.
        assert!(store.find_right_sibling_browser_leaf(term).await.is_none());
        let (_, browser_pane) = store
            .split_pane_with_browser(term, SplitDirection::Vertical, "https://a".into())
            .await
            .unwrap();

        // Second call: reuse path. Daemon would call
        // add_browser_surface_to_pane on the right-sibling leaf.
        let reuse = store
            .find_right_sibling_browser_leaf(term)
            .await
            .expect("right sibling must exist after first split");
        assert_eq!(reuse, browser_pane);

        let added = store
            .add_browser_surface_to_pane(reuse, "https://b".into())
            .await;
        assert!(added.is_some(), "second URL should append a tab");

        // The browser pane now hosts two surface tabs (initial + new).
        let ws = store.get_workspace(ws_id).await.unwrap();
        let leaf_tabs = ws.surfaces[0]
            .root_pane
            .find_right_sibling_browser_leaf(term)
            .and_then(|p| {
                fn count_tabs(node: &Pane, target: PaneId) -> Option<usize> {
                    match node {
                        Pane::Leaf { id, content } if *id == target => match content {
                            PaneContent::Tabs { surfaces, .. } => Some(surfaces.len()),
                            _ => None,
                        },
                        Pane::Leaf { .. } => None,
                        Pane::Split { first, second, .. } => {
                            count_tabs(first, target).or_else(|| count_tabs(second, target))
                        }
                    }
                }
                count_tabs(&ws.surfaces[0].root_pane, p)
            });
        assert_eq!(leaf_tabs, Some(2));
    }

    #[tokio::test]
    async fn ephemeral_store_reports_persistence_disabled() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        assert!(
            !store.persist_enabled(),
            "ephemeral stores must not persist to disk"
        );
        // Saving an ephemeral store succeeds without touching state.json.
        assert!(store.save_now().await.is_ok());
        assert!(store.save_now_blocking().is_ok());

        let normal = StateStore::new_lazy(State::default());
        assert!(
            normal.persist_enabled(),
            "default constructor should persist"
        );
    }

    /// An ephemeral store still accepts mutations and lets them flow
    /// through `mark_dirty` so the rest of the daemon code path stays
    /// uniform — only the disk write is suppressed.
    #[tokio::test]
    async fn ephemeral_store_accepts_mutations_in_memory() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        let id = store
            .create_workspace(Some("ghost".into()), std::path::PathBuf::from("/tmp/ghost"))
            .await;
        let snap = store.snapshot().await;
        assert_eq!(snap.workspaces.len(), 1);
        assert_eq!(snap.workspaces[0].id, id);
    }

    #[tokio::test]
    async fn persistence_debounce_waits_for_the_last_dirty_generation() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        store.mark_dirty();
        let waiter = {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .wait_for_stable_dirty_generation(0, Duration::from_millis(20))
                    .await
            })
        };

        tokio::time::sleep(Duration::from_millis(10)).await;
        store.mark_dirty();
        tokio::time::sleep(Duration::from_millis(10)).await;
        store.mark_dirty();

        assert_eq!(waiter.await.unwrap(), 3);
    }

    #[tokio::test]
    async fn persistence_debounce_flushes_during_continuous_changes() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        store.mark_dirty();
        let writer = {
            let store = store.clone();
            tokio::spawn(async move {
                loop {
                    store.mark_dirty();
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
        };
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            store.wait_for_stable_dirty_generation(0, Duration::from_millis(50)),
        )
        .await;
        writer.abort();
        assert!(
            result.is_ok(),
            "continuous changes must not starve persistence"
        );
        assert!(result.unwrap() > 1);
    }

    #[tokio::test]
    async fn persistence_debounce_ignores_stale_notify_permits() {
        let store = StateStore::new_lazy_ephemeral(State::default());
        store.mark_dirty();
        store.mark_dirty();
        let persisted = store
            .wait_for_stable_dirty_generation(0, Duration::from_millis(5))
            .await;
        assert_eq!(persisted, 2);

        let no_new_generation = tokio::time::timeout(
            Duration::from_millis(20),
            store.wait_for_stable_dirty_generation(persisted, Duration::from_millis(5)),
        )
        .await;
        assert!(no_new_generation.is_err());
    }

    // --- Title-prefix fallback resolver -----------------------------
    //
    // Missing pane/surface context falls back to matching a notification
    // prefix against the active tab title.

    #[tokio::test]
    async fn title_prefix_resolver_finds_pane_after_rename() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        // Give the active surface an agent title for fallback lookup.
        assert_eq!(
            store.rename_surface(pane, surface, "OpenCode".into()).await,
            Some(ws_id)
        );

        let hit = store
            .find_pane_by_active_title_prefix("OpenCode")
            .await
            .expect("rename must make the pane discoverable by title");
        assert_eq!(hit, (ws_id, pane, surface));
    }

    #[tokio::test]
    async fn title_prefix_resolver_is_case_insensitive() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        store.rename_surface(pane, surface, "OPENCODE".into()).await;

        assert!(store
            .find_pane_by_active_title_prefix("opencode")
            .await
            .is_some());
        assert!(store
            .find_pane_by_active_title_prefix("OPENcode")
            .await
            .is_some());
    }

    #[tokio::test]
    async fn title_prefix_resolver_rejects_hyphenated_path_prefix() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        store
            .rename_surface(pane, surface, "opencode-anycli".into())
            .await;

        assert!(store
            .find_pane_by_active_title_prefix("OpenCode")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn screen_signal_rejects_hyphenated_path_title_as_idle_agent() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(
                Some("opencode-anycli".into()),
                std::path::PathBuf::from("/tmp/opencode-anycli"),
            )
            .await;
        let pane = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        store
            .rename_surface(pane, surface, "opencode-anycli".into())
            .await;

        assert!(store
            .report_agent_screen_signals(surface, None, Some("opencode-anycli"))
            .await
            .is_none());
        assert!(store
            .get_workspace(ws_id)
            .await
            .unwrap()
            .collect_agent_bar_items()
            .is_empty());
    }

    #[tokio::test]
    async fn title_prefix_resolver_rejects_empty_needle() {
        let store = StateStore::new_lazy(State::default());
        let _ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        // A blank `title.split_whitespace().next()` must not collapse
        // into an everything-matches starts_with on every leaf, or the
        // daemon would attribute random Notifications to whatever pane
        // happens to be first in the workspace list.
        assert!(store.find_pane_by_active_title_prefix("").await.is_none());
    }

    #[tokio::test]
    async fn title_prefix_resolver_returns_none_when_no_pane_matches() {
        let store = StateStore::new_lazy(State::default());
        let _ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        // Title is the default "demo" — Notify("OpenCode ready")
        // must not match it, even after the lowercasing.
        assert!(store
            .find_pane_by_active_title_prefix("OpenCode")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn title_prefix_resolver_walks_split_pane_trees() {
        // Split the workspace into two leaves, only one of which has
        // the agent attached. The resolver must walk into the split
        // tree (both halves) and pick the leaf whose active tab
        // matches.
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let original = first_pane(&store.get_workspace(ws_id).await.unwrap());
        let (_, sibling) = store
            .split_pane(original, SplitDirection::Vertical)
            .await
            .expect("split must succeed");

        let original_surface = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(original)
            .unwrap();
        let sibling_surface = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(sibling)
            .unwrap();

        // Rename only the sibling pane's active tab. The resolver must
        // skip `original` and land on `sibling`.
        store
            .rename_surface(sibling, sibling_surface, "OpenCode".into())
            .await;
        let hit = store
            .find_pane_by_active_title_prefix("OpenCode")
            .await
            .unwrap();
        assert_eq!(hit, (ws_id, sibling, sibling_surface));

        // Sanity: `original` is still a valid pane and its active
        // surface title is unchanged.
        let original_ws = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(
            original_ws.surfaces[0]
                .root_pane
                .surface_title(original, original_surface),
            Some("demo")
        );
    }

    /// Horizontal split (split_down) does not place the browser to the
    /// right — so even though we created one, reuse must not pick it.
    #[tokio::test]
    async fn right_sibling_lookup_ignores_horizontally_split_browser() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let term = first_pane(&store.get_workspace(ws_id).await.unwrap());

        let _ = store
            .split_pane_with_browser(term, SplitDirection::Horizontal, "https://x".into())
            .await
            .unwrap();

        assert!(store.find_right_sibling_browser_leaf(term).await.is_none());
    }

    // ---- move_surface_to_pane / move_surface_to_workspace ----

    async fn pane_tab_ids(store: &StateStore, ws: WorkspaceId, pane: PaneId) -> Vec<SurfaceId> {
        let w = store.get_workspace(ws).await.unwrap();
        for surface in &w.surfaces {
            if let Some(PaneContent::Tabs { surfaces, .. }) =
                surface.root_pane.find_leaf_content(pane)
            {
                return surfaces.iter().map(|s| s.id).collect();
            }
        }
        Vec::new()
    }

    #[tokio::test]
    async fn move_surface_to_pane_appends_to_other_pane_in_same_workspace() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let src = first_pane(&store.get_workspace(ws).await.unwrap());
        let (_, dst) = store
            .split_pane(src, SplitDirection::Vertical)
            .await
            .unwrap();
        // src now has 2 tabs.
        let (_, moved) = store.add_terminal_surface_to_pane(src, None).await.unwrap();

        let out = store
            .move_surface_to_pane(src, moved, dst, usize::MAX)
            .await
            .unwrap();
        assert_eq!(out.dst_workspace, ws);
        assert_eq!(out.src_workspace, ws);
        assert_eq!(out.surface, moved);
        assert_eq!(out.src_pane, src);
        assert_eq!(out.dst_pane, dst);
        assert_eq!(out.changed_workspaces(), vec![ws]);
        assert_eq!(out.changed_panes(), vec![src, dst]);
        assert_eq!(out.changed_surfaces(), [moved]);
        assert!(!out.src_pane_removed);
        assert!(!out.src_workspace_removed);

        let src_tabs = pane_tab_ids(&store, ws, src).await;
        let dst_tabs = pane_tab_ids(&store, ws, dst).await;
        assert!(!src_tabs.contains(&moved));
        assert_eq!(dst_tabs.last().copied(), Some(moved));
        assert_eq!(dst_tabs.len(), 2);
    }

    #[tokio::test]
    async fn move_surface_to_same_pane_keeps_singleton_pane_and_workspace() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let pane = first_pane(&store.get_workspace(ws).await.unwrap());
        let only = store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();

        assert!(store
            .move_surface_to_pane(pane, only, pane, usize::MAX)
            .await
            .is_none());
        assert_eq!(pane_tab_ids(&store, ws, pane).await, vec![only]);
        assert!(store.get_workspace(ws).await.is_some());
    }

    #[tokio::test]
    async fn move_surface_within_same_pane_reorders_without_detaching() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let pane = first_pane(&store.get_workspace(ws).await.unwrap());
        let first = store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();
        let (_, second) = store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        let (_, third) = store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        assert!(store.set_active_surface(pane, second).await.is_some());

        let out = store
            .move_surface_to_pane(pane, first, pane, 2)
            .await
            .expect("different same-pane index must reorder");

        assert_eq!(out.dst_workspace, ws);
        assert_eq!(out.src_workspace, ws);
        assert_eq!(out.src_pane, pane);
        assert_eq!(out.dst_pane, pane);
        assert_eq!(out.changed_panes(), vec![pane]);
        assert!(!out.src_pane_removed);
        assert!(!out.src_workspace_removed);
        assert_eq!(
            pane_tab_ids(&store, ws, pane).await,
            vec![second, third, first]
        );
        assert_eq!(
            store.get_workspace(ws).await.unwrap().surfaces[0]
                .root_pane
                .active_surface_id(pane),
            Some(second)
        );
    }

    #[tokio::test]
    async fn move_surface_to_non_tab_leaf_rejects_before_taking_source() {
        let store = StateStore::new_lazy(State::default());
        let src_ws = store
            .create_workspace(Some("src".into()), std::path::PathBuf::from("/tmp/src"))
            .await;
        let dst_ws = store
            .create_workspace(Some("dst".into()), std::path::PathBuf::from("/tmp/dst"))
            .await;
        let src = first_pane(&store.get_workspace(src_ws).await.unwrap());
        let dst = first_pane(&store.get_workspace(dst_ws).await.unwrap());
        let moved = store.get_workspace(src_ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();

        // Simulate an invariant-corrupt legacy destination after constructor
        // normalization. The move API must reject it before taking the source.
        {
            let mut state = store.inner.lock().await;
            let destination = state
                .workspaces
                .iter_mut()
                .find(|ws| ws.id == dst_ws)
                .unwrap();
            let Pane::Leaf { content, .. } = &mut destination.surfaces[0].root_pane else {
                panic!("expected destination root leaf")
            };
            *content = PaneContent::Terminal { pid: None };
        }

        assert!(store
            .move_surface_to_pane(src, moved, dst, 0)
            .await
            .is_none());
        assert_eq!(pane_tab_ids(&store, src_ws, src).await, vec![moved]);
        assert!(store.get_workspace(src_ws).await.is_some());
    }

    #[tokio::test]
    async fn move_surface_to_pane_inserts_at_index() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let src = first_pane(&store.get_workspace(ws).await.unwrap());
        let (_, dst) = store
            .split_pane(src, SplitDirection::Vertical)
            .await
            .unwrap();
        // dst gets a second tab so it has [d0, d1].
        store.add_terminal_surface_to_pane(dst, None).await.unwrap();
        let dst_before = pane_tab_ids(&store, ws, dst).await;
        let (_, moved) = store.add_terminal_surface_to_pane(src, None).await.unwrap();

        store
            .move_surface_to_pane(src, moved, dst, 1)
            .await
            .unwrap();

        let dst_after = pane_tab_ids(&store, ws, dst).await;
        assert_eq!(dst_after, vec![dst_before[0], moved, dst_before[1]]);
    }

    #[tokio::test]
    async fn move_surface_collapses_emptied_source_pane_but_keeps_workspace() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let keep = first_pane(&store.get_workspace(ws).await.unwrap());
        let (_, src) = store
            .split_pane(keep, SplitDirection::Vertical)
            .await
            .unwrap();
        let only = store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();

        let out = store
            .move_surface_to_pane(src, only, keep, usize::MAX)
            .await
            .unwrap();
        assert!(out.src_pane_removed);
        assert!(!out.src_workspace_removed);

        let ws_after = store.get_workspace(ws).await.unwrap();
        // src pane is gone; keep pane absorbed the surface (2 tabs).
        assert_eq!(pane_tab_ids(&store, ws, keep).await.len(), 2);
        assert_eq!(ws_after.surfaces[0].root_pane.first_leaf_id(), Some(keep));
    }

    #[tokio::test]
    async fn move_surface_to_workspace_appends_and_removes_empty_source_workspace() {
        let store = StateStore::new_lazy(State::default());
        let ws1 = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws2 = store
            .create_workspace(Some("two".into()), std::path::PathBuf::from("/tmp/two"))
            .await;
        let src = first_pane(&store.get_workspace(ws1).await.unwrap());
        let moved = store.get_workspace(ws1).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();
        let dst = first_pane(&store.get_workspace(ws2).await.unwrap());

        let out = store
            .move_surface_to_workspace(src, moved, ws2)
            .await
            .unwrap();
        assert_eq!(out.dst_workspace, ws2);
        assert_eq!(out.src_workspace, ws1);
        assert!(out.src_workspace_removed);

        assert!(store.get_workspace(ws1).await.is_none());
        let dst_tabs = pane_tab_ids(&store, ws2, dst).await;
        assert_eq!(dst_tabs.len(), 2);
        assert_eq!(dst_tabs.last().copied(), Some(moved));
    }

    #[tokio::test]
    async fn move_surface_missing_surface_returns_none() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let src = first_pane(&store.get_workspace(ws).await.unwrap());
        let (_, dst) = store
            .split_pane(src, SplitDirection::Vertical)
            .await
            .unwrap();
        assert!(store
            .move_surface_to_pane(src, SurfaceId::new(), dst, 0)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn move_surface_to_missing_dest_keeps_surface() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let src = first_pane(&store.get_workspace(ws).await.unwrap());
        let moved = store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();
        assert!(store
            .move_surface_to_pane(src, moved, PaneId::new(), 0)
            .await
            .is_none());
        // Surface still present in the source pane.
        assert!(pane_tab_ids(&store, ws, src).await.contains(&moved));
    }

    #[tokio::test]
    async fn move_surface_to_pane_in_other_workspace_reassigns_dst_workspace() {
        // The destination location captured before the take must still point at
        // the other workspace's pane when the surface is inserted.
        let store = StateStore::new_lazy(State::default());
        let ws1 = store
            .create_workspace(Some("one".into()), std::path::PathBuf::from("/tmp/one"))
            .await;
        let ws2 = store
            .create_workspace(Some("two".into()), std::path::PathBuf::from("/tmp/two"))
            .await;
        let src = first_pane(&store.get_workspace(ws1).await.unwrap());
        let moved = store.get_workspace(ws1).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();
        let dst = first_pane(&store.get_workspace(ws2).await.unwrap());

        let out = store
            .move_surface_to_pane(src, moved, dst, usize::MAX)
            .await
            .expect("cross-workspace move must succeed");
        assert_eq!(out.dst_workspace, ws2);
        assert_eq!(out.src_workspace, ws1);
        assert!(pane_tab_ids(&store, ws2, dst).await.contains(&moved));
    }

    // ---- split_surface_into_pane ----

    #[tokio::test]
    async fn split_surface_into_pane_creates_sibling_with_moved_tab() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let dst = first_pane(&store.get_workspace(ws).await.unwrap());
        // Give the source its own pane (so dst is untouched) with a tab to move.
        let (_, src) = store
            .split_pane(dst, SplitDirection::Vertical)
            .await
            .unwrap();
        let (_, moved) = store.add_terminal_surface_to_pane(src, None).await.unwrap();

        let out = store
            .split_surface_into_pane(src, moved, dst, SplitDirection::Horizontal)
            .await
            .unwrap();
        assert_eq!(out.dst_workspace, ws);
        assert_eq!(out.surface, moved);
        assert_eq!(out.src_pane, src);
        assert_eq!(out.dst_pane, dst);
        assert_eq!(out.changed_workspaces(), vec![ws]);
        assert_eq!(out.changed_panes(), vec![src, dst, out.new_pane]);
        assert_eq!(out.changed_surfaces(), [moved]);
        assert!(!out.src_pane_removed);

        // The new sibling pane holds exactly the moved tab.
        assert_eq!(pane_tab_ids(&store, ws, out.new_pane).await, vec![moved]);
        assert!(!pane_tab_ids(&store, ws, src).await.contains(&moved));
        // dst keeps its original tab; the new split sits next to dst.
        let w = store.get_workspace(ws).await.unwrap();
        assert!(w.surfaces[0]
            .root_pane
            .parent_split_id(out.new_pane)
            .is_some());
    }

    #[tokio::test]
    async fn editor_and_browser_kinds_survive_move_and_split() {
        let root = std::path::PathBuf::from("/tmp/flowmux-dnd-kinds");
        let store = StateStore::new_lazy(State::default());
        let ws = store.create_workspace(Some("w".into()), root.clone()).await;
        let src = first_pane(&store.get_workspace(ws).await.unwrap());
        let (_, dst) = store
            .split_pane(src, SplitDirection::Vertical)
            .await
            .unwrap();
        let (_, editor) = store
            .add_editor_surface_to_pane(src, root.clone())
            .await
            .unwrap();
        let (_, browser) = store
            .add_browser_surface_to_pane(src, "https://example.test".into())
            .await
            .unwrap();

        store
            .move_surface_to_pane(src, editor, dst, usize::MAX)
            .await
            .expect("editor tab move should succeed");
        let split = store
            .split_surface_into_pane(src, browser, dst, SplitDirection::Horizontal)
            .await
            .expect("browser tab split should succeed");

        let workspace = store.get_workspace(ws).await.unwrap();
        let moved_editor = workspace
            .surfaces
            .iter()
            .find_map(|surface| surface.root_pane.find_surface(dst, editor));
        assert!(matches!(
            moved_editor.map(|surface| surface.kind),
            Some(SurfaceKind::Editor { workspace_root, .. }) if workspace_root == root
        ));
        let split_browser = workspace
            .surfaces
            .iter()
            .find_map(|surface| surface.root_pane.find_surface(split.new_pane, browser));
        assert!(matches!(
            split_browser.map(|surface| surface.kind),
            Some(SurfaceKind::Browser { initial_url: Some(url) })
                if url == "https://example.test"
        ));
    }

    #[tokio::test]
    async fn split_singleton_surface_into_its_own_pane_is_noop() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let before = store.get_workspace(ws).await.unwrap();
        let pane = first_pane(&before);
        let only = before.surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();

        assert!(store
            .split_surface_into_pane(pane, only, pane, SplitDirection::Horizontal)
            .await
            .is_none());

        let after = store.get_workspace(ws).await.unwrap();
        assert_eq!(after.surfaces[0].root_pane.first_leaf_id(), Some(pane));
        assert_eq!(pane_tab_ids(&store, ws, pane).await, vec![only]);
        assert!(after.surfaces[0].root_pane.parent_split_id(pane).is_none());
    }

    #[tokio::test]
    async fn import_surface_to_pane_assigns_new_id_and_activates() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("ws".into()), std::path::PathBuf::from("/tmp/ws"))
            .await;
        let pane = first_pane(&store.get_workspace(ws).await.unwrap());
        let imported = PaneSurface::browser("Remote", "https://remote.test".into());
        let old_id = imported.id;

        let (dst_ws, new_id) = store
            .import_surface_to_pane(pane, imported, usize::MAX)
            .await
            .unwrap();

        assert_eq!(dst_ws, ws);
        assert_ne!(new_id, old_id);
        assert_eq!(
            store.get_workspace(ws).await.unwrap().surfaces[0]
                .root_pane
                .active_surface_id(pane),
            Some(new_id)
        );
        assert_eq!(
            store.surface_title(pane, new_id).await.as_deref(),
            Some("Remote")
        );
    }

    #[tokio::test]
    async fn split_imported_surface_into_pane_creates_sibling() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("ws".into()), std::path::PathBuf::from("/tmp/ws"))
            .await;
        let dst = first_pane(&store.get_workspace(ws).await.unwrap());
        let imported = PaneSurface::terminal("Remote shell", Some("/tmp/remote".into()));

        let (dst_ws, new_pane, new_surface) = store
            .split_imported_surface_into_pane(dst, imported, SplitDirection::Horizontal)
            .await
            .unwrap();

        assert_eq!(dst_ws, ws);
        assert_eq!(pane_tab_ids(&store, ws, new_pane).await, vec![new_surface]);
        let w = store.get_workspace(ws).await.unwrap();
        assert!(w.surfaces[0].root_pane.parent_split_id(new_pane).is_some());
    }

    #[tokio::test]
    async fn split_surface_into_pane_collapses_emptied_source() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let dst = first_pane(&store.get_workspace(ws).await.unwrap());
        let (_, src) = store
            .split_pane(dst, SplitDirection::Vertical)
            .await
            .unwrap();
        let only = store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();

        let out = store
            .split_surface_into_pane(src, only, dst, SplitDirection::Horizontal)
            .await
            .unwrap();
        assert!(out.src_pane_removed);
        assert!(!out.src_workspace_removed);
        assert_eq!(pane_tab_ids(&store, ws, out.new_pane).await, vec![only]);
    }

    #[tokio::test]
    async fn split_surface_into_missing_dest_keeps_surface() {
        let store = StateStore::new_lazy(State::default());
        let ws = store
            .create_workspace(Some("w".into()), std::path::PathBuf::from("/tmp/w"))
            .await;
        let src = first_pane(&store.get_workspace(ws).await.unwrap());
        let moved = store.get_workspace(ws).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();
        assert!(store
            .split_surface_into_pane(src, moved, PaneId::new(), SplitDirection::Vertical)
            .await
            .is_none());
        assert!(pane_tab_ids(&store, ws, src).await.contains(&moved));
    }
    #[tokio::test]
    async fn stale_codex_spinner_after_grace_settlement_stays_idle() {
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("demo".into()), std::path::PathBuf::from("/tmp/demo"))
            .await;
        let surface = first_pane_active_surface(&store.get_workspace(ws_id).await.unwrap());
        let session_id = "session-1";
        let spinner = "• Ran git status\n• Working (44s • esc to interrupt)\n› Ask Codex to do anything\n  gpt-6-astra · ~/work";
        // A filename in scrollback must not override the live Codex composer.
        let final_frame =
            "?? .claude/\n• Done.\nWorked for 44s • 4:41 PM\n› Ask Codex to do anything\n  gpt-6-astra · ~/work";
        let lifecycle = |event, seq| {
            store.report_agent_lifecycle_with_visibility(
                surface,
                "codex",
                Some(42),
                Some(seq),
                session_id,
                event,
                false,
            )
        };
        let status = || async {
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence
                .status
        };

        lifecycle(
            AgentLifecycleEvent::TurnStarted {
                turn_id: Some("turn-1".into()),
                status_text: "Starting turn".into(),
            },
            10,
        )
        .await;
        store
            .report_agent_screen_signals_with_visibility(surface, Some(spinner), None, false)
            .await;
        assert_eq!(status().await, AgentStatus::Working);
        lifecycle(
            AgentLifecycleEvent::CodexTurnStopped {
                turn_id: "turn-1".into(),
                message: Some("Done.".into()),
                status_text: "Completed".into(),
                stop_hook_active: false,
            },
            20,
        )
        .await;
        store
            .settle_codex_turn_after_grace(surface, Some(42), Some(20), session_id, "turn-1", false)
            .await;
        assert_eq!(status().await, AgentStatus::Idle);

        // The TUI repaints its last spinner frame after the Stop hook returns.
        store
            .report_agent_screen_signals_with_visibility(surface, Some(spinner), None, false)
            .await;
        assert_eq!(status().await, AgentStatus::Idle);
        let completed = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        // Stop can finish while the TUI is still repainting its elapsed timer.
        // A changed timer before the first idle frame is not a new turn.
        let late_spinner = spinner.replace("44s", "45s");
        store
            .report_agent_screen_signals_with_visibility(surface, Some(&late_spinner), None, false)
            .await;
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence,
            completed,
            "a final timer repaint must preserve the native completion and evidence"
        );
        store
            .report_agent_screen_signals_with_visibility(surface, Some(final_frame), None, false)
            .await;
        assert_eq!(status().await, AgentStatus::Idle);
        let final_presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(final_presence.turn_outcome, completed.turn_outcome);
        assert_eq!(final_presence.status_evidence, completed.status_evidence);

        // With legacy notify or a missed start hook, a changed live progress
        // row must recover. A subsequent bare prompt must settle it again.
        let next_spinner = spinner.replace("44s", "46s");
        store
            .report_agent_screen_signals_with_visibility(surface, Some(&next_spinner), None, false)
            .await;
        assert_eq!(status().await, AgentStatus::Working);
        store
            .report_agent_screen_signals_with_visibility(surface, Some(final_frame), None, false)
            .await;
        assert_eq!(status().await, AgentStatus::Idle);

        // A new native turn still accepts live spinner progress.
        lifecycle(
            AgentLifecycleEvent::TurnStarted {
                turn_id: Some("turn-2".into()),
                status_text: "Starting turn".into(),
            },
            30,
        )
        .await;
        store
            .report_agent_screen_signals_with_visibility(surface, Some(spinner), None, false)
            .await;
        let presence = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        assert_eq!(presence.status, AgentStatus::Working);
        assert_eq!(
            presence.custom_status.as_deref(),
            Some("Working (44s • esc to interrupt)")
        );
        // The previous turn's idle observation cannot authorize this turn's
        // final timer repaint either.
        lifecycle(
            AgentLifecycleEvent::CodexTurnStopped {
                turn_id: "turn-2".into(),
                message: Some("Second response".into()),
                status_text: "Completed".into(),
                stop_hook_active: false,
            },
            40,
        )
        .await;
        store
            .settle_codex_turn_after_grace(surface, Some(42), Some(40), session_id, "turn-2", false)
            .await;
        let second = store
            .located_agent_presence(surface)
            .await
            .unwrap()
            .presence;
        store
            .report_agent_screen_signals_with_visibility(surface, Some(&late_spinner), None, false)
            .await;
        assert_eq!(
            store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence,
            second
        );
    }
}
