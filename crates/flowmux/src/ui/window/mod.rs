// SPDX-License-Identifier: GPL-3.0-or-later
//! Main application window. Composes header bar + sidebar + content
//! stack and exposes a [`WindowController`] that routes [`GtkCommand`]
//! values from the bridge to widget operations.

use crate::activity::{current_activity_entries, ActivityStore};
use crate::bridge::{
    Bridge, BrowserActionResult, BrowserOp, BrowserOpenOutcome, FocusDir, GtkCommand, WsNav,
};
use crate::keybindings::FocusedPane;
use crate::notifications::{
    NotificationEntry, NotificationStore, RemoveOutcome, SetDesktopIdResult,
};
use crate::theme::ResolvedTheme;
use crate::ui::agent_bar::AgentBar;
use crate::ui::editor_pane::EditorPane;
use crate::ui::file_browser::{FileBrowserPaneState, FileBrowserPanel};
use crate::ui::pane_terminal::PaneCallbacks;
use crate::ui::sidebar::{Sidebar, WorkspaceRowAgentBlock, WorkspaceRowDetails};
use crate::ui::workspace_view::{
    attach_surface_to_pane, build_surface, build_surface_tab_widget, can_split_pane_incrementally,
    handoff_paned_focus_before_detach, restrict_paned_drag_to_handle, solo_workspace_pane,
    split_pane_incremental, IncrementalSplitOutcome, MovingSurface, PaneRegistry,
};
use crate::ui::worktree_panel::WorktreePanel;
use adw::prelude::*;
use flowmux_config::cmux_json::{CmuxJson, CommandTarget, CustomCommand};
use flowmux_core::ssh::shell_quote_if_needed as shell_quote;
use flowmux_core::{
    AgentNotificationVisualFlags, Pane, PaneContent, PaneId, PlacementStrategy, SplitDirection,
    SurfaceId, SurfaceKind, Workspace, WorkspaceAgentBlock, WorkspaceId,
};
#[cfg(test)]
use flowmux_core::{PaneSurface, Surface};
use flowmux_daemon::StateStore;
use flowmux_ipc::protocol::{BrowserWaitCondition, NotificationSummary};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

fn notification_summary(entry: NotificationEntry) -> NotificationSummary {
    NotificationSummary {
        id: entry.id,
        managed: entry.managed,
        title: entry.title,
        body: entry.body,
        level: entry.level,
        created_at: entry.created_at,
        read: entry.read,
        pane: entry.pane,
        surface: entry.surface,
        workspace: entry.workspace,
    }
}

fn should_suppress_notification(
    level: flowmux_core::NotificationLevel,
    source_focused: bool,
) -> bool {
    source_focused
        && !matches!(
            level,
            flowmux_core::NotificationLevel::NeedsInput | flowmux_core::NotificationLevel::Error
        )
}

fn command_dismisses_workspace_overview(command: &GtkCommand) -> bool {
    matches!(
        command,
        GtkCommand::CreateWorkspace { .. }
            | GtkCommand::WorkspaceCreated { .. }
            | GtkCommand::NewWorkspace { .. }
            | GtkCommand::RemoveWorkspace { .. }
            | GtkCommand::CloseDetachedWindow { .. }
            | GtkCommand::RemoveAllWorkspaces { .. }
            | GtkCommand::RenameWorkspace { .. }
            | GtkCommand::SetWorkspaceColor { .. }
            | GtkCommand::ReorderWorkspace { .. }
            | GtkCommand::ShowRenameDialog { .. }
            | GtkCommand::ShowColorDialog { .. }
            | GtkCommand::FocusWorkspaceDir { .. }
            | GtkCommand::FocusWorkspaceAt { .. }
            | GtkCommand::ActivateWorkspace { .. }
            | GtkCommand::SplitPane { .. }
            | GtkCommand::TeamSpawn { .. }
            | GtkCommand::SplitFocused { .. }
            | GtkCommand::CloseFocused { .. }
            | GtkCommand::NewSurface { .. }
            | GtkCommand::OpenTig { .. }
            | GtkCommand::CreateSurface { .. }
            | GtkCommand::OpenAgentView { .. }
            | GtkCommand::OpenManagedAgent { pane: Some(_), .. }
            | GtkCommand::NewChatSurface { .. }
            | GtkCommand::RestartChat { .. }
            | GtkCommand::NewBrowserSurface { .. }
            | GtkCommand::ActivateSurface { .. }
            | GtkCommand::CloseSurface { .. }
            | GtkCommand::CloseSurfaceButton { .. }
            | GtkCommand::CloseMovedAgentView { .. }
            | GtkCommand::ConfirmCloseSurface { .. }
            | GtkCommand::CloseTerminatedSurface { .. }
            | GtkCommand::RenameSurface { .. }
            | GtkCommand::ShowRenameSurfaceDialog { .. }
            | GtkCommand::ReorderSurface { .. }
            | GtkCommand::TearOffSurface { .. }
            | GtkCommand::ReturnSurfaceToMainWindow { .. }
            | GtkCommand::MoveSurfaceToPane { .. }
            | GtkCommand::MoveSurfaceToWorkspace { .. }
            | GtkCommand::SplitSurfaceIntoPane { .. }
            | GtkCommand::FocusPane { .. }
            | GtkCommand::TogglePaneZoom { .. }
            | GtkCommand::ResizePane { .. }
            | GtkCommand::BrowserOpenSplit { .. }
            | GtkCommand::OpenUrlInBrowserTab { .. }
            | GtkCommand::OpenBrowserPopup { .. }
            | GtkCommand::ShowOptionsDialog
            | GtkCommand::NewAgent { .. }
            | GtkCommand::ControlManagedAgent { .. }
            | GtkCommand::ToggleAgentOffice
            | GtkCommand::ShowCommandPalette
            | GtkCommand::ShowTerminalOutputSearch
            | GtkCommand::SessionPanel(crate::ui::session_panel::SessionPanelAction::Toggle)
            | GtkCommand::OpenDiffReview { .. }
            | GtkCommand::FocusReviewTarget { .. }
            | GtkCommand::ToggleWorktreePanel { .. }
            | GtkCommand::ToggleFileBrowser { .. }
            | GtkCommand::OpenFileInEditor { .. }
            | GtkCommand::OpenActivityTarget { .. }
            | GtkCommand::OpenAgentBarItem { .. }
            | GtkCommand::OpenNotification { .. }
            | GtkCommand::OpenNotificationWithAck { .. }
            | GtkCommand::OpenOldestUnreadNotification { .. }
    )
}

fn agent_surface_is_visible(
    window_active: bool,
    focused_pane: Option<PaneId>,
    source_pane: Option<PaneId>,
    active_surface: Option<SurfaceId>,
    source_surface: SurfaceId,
) -> bool {
    window_active
        && focused_pane.is_some()
        && focused_pane == source_pane
        && active_surface == Some(source_surface)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandPaletteCommand {
    NewTeamWorkspace,
    NewSshWorkspace,
    OpenBrowser,
    RenameTab,
    ReloadConfig,
    OpenUnread,
    Keybinding(flowmux_config::keybindings::ActionId),
    ActivateWorkspace(WorkspaceId),
    FocusPane {
        workspace: WorkspaceId,
        pane: PaneId,
    },
    ActivateSurface {
        workspace: WorkspaceId,
        pane: PaneId,
        surface: SurfaceId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CopyableText {
    kind: &'static str,
    value: String,
    live_terminal_cwd: Option<PathBuf>,
}

impl CopyableText {
    fn live_path(cwd: PathBuf) -> Self {
        Self {
            kind: "path",
            value: cwd.display().to_string(),
            live_terminal_cwd: Some(cwd),
        }
    }

    fn stored_path(cwd: PathBuf) -> Self {
        Self {
            kind: "path",
            value: cwd.display().to_string(),
            live_terminal_cwd: None,
        }
    }

    fn url(url: String) -> Option<Self> {
        (!url.is_empty()).then_some(Self {
            kind: "URL",
            value: url,
            live_terminal_cwd: None,
        })
    }
}

fn command_palette_commands() -> &'static [CommandPaletteCommand] {
    &[
        CommandPaletteCommand::NewTeamWorkspace,
        CommandPaletteCommand::NewSshWorkspace,
        CommandPaletteCommand::OpenBrowser,
        CommandPaletteCommand::RenameTab,
        CommandPaletteCommand::ReloadConfig,
        CommandPaletteCommand::OpenUnread,
    ]
}

fn command_palette_label(command: CommandPaletteCommand) -> &'static str {
    match command {
        CommandPaletteCommand::NewTeamWorkspace => "New Team Workspace",
        CommandPaletteCommand::NewSshWorkspace => "New SSH Workspace",
        CommandPaletteCommand::OpenBrowser => "Open browser",
        CommandPaletteCommand::RenameTab => "Rename tab",
        CommandPaletteCommand::ReloadConfig => "Reload config",
        CommandPaletteCommand::OpenUnread => "Open unread notification",
        CommandPaletteCommand::Keybinding(action) => action.label(),
        CommandPaletteCommand::ActivateWorkspace(_) => "Go to workspace",
        CommandPaletteCommand::FocusPane { .. } => "Focus pane",
        CommandPaletteCommand::ActivateSurface { .. } => "Go to tab",
    }
}

fn stored_surface_copy_text_from_workspace(
    ws: &Workspace,
    pane: PaneId,
    surface: SurfaceId,
) -> Option<CopyableText> {
    ws.surfaces
        .iter()
        .find_map(|surface_root| surface_root.root_pane.find_surface(pane, surface))
        .and_then(|pane_surface| match pane_surface.kind {
            SurfaceKind::Terminal { cwd: Some(cwd), .. } => Some(CopyableText::stored_path(cwd)),
            SurfaceKind::Terminal { cwd: None, .. } => None,
            SurfaceKind::SshTerminal { cwd, .. } => cwd.map(|value| CopyableText {
                value,
                kind: "remote path",
                live_terminal_cwd: None,
            }),
            SurfaceKind::Browser { initial_url } => initial_url.and_then(CopyableText::url),
            SurfaceKind::Chat { cwd, .. } => Some(CopyableText::live_path(cwd)),
            SurfaceKind::Editor { workspace_root, .. } => {
                Some(CopyableText::stored_path(workspace_root))
            }
        })
}

fn stored_terminal_cwd_from_workspace(
    ws: &Workspace,
    pane: PaneId,
    surface: SurfaceId,
) -> Option<PathBuf> {
    ws.surfaces
        .iter()
        .find_map(|surface_root| surface_root.root_pane.find_surface(pane, surface))
        .and_then(|pane_surface| match pane_surface.kind {
            SurfaceKind::Terminal { cwd, .. } => cwd,
            SurfaceKind::SshTerminal { .. }
            | SurfaceKind::Browser { .. }
            | SurfaceKind::Editor { .. } => None,
            SurfaceKind::Chat { cwd, .. } => Some(cwd.clone()),
        })
}

fn active_surface_from_workspace(ws: &Workspace, pane: PaneId) -> Option<SurfaceId> {
    ws.surfaces
        .iter()
        .find_map(|surface_root| surface_root.root_pane.active_surface_id(pane))
}

fn forget_saved_agent_sessions(surfaces: &[SurfaceId]) {
    let Some(store) = flowmux_state::default_agent_session_store() else {
        return;
    };
    for surface in surfaces {
        if let Err(error) = store.forget_surface(*surface) {
            tracing::warn!(%surface, %error, "failed to forget closed agent session");
        }
    }
}

fn custom_command_cwd(base_dir: &std::path::Path, command: &CustomCommand) -> std::path::PathBuf {
    match command.cwd.as_deref() {
        Some(cwd) => {
            let path = std::path::PathBuf::from(cwd);
            if path.is_absolute() {
                path
            } else {
                base_dir.join(path)
            }
        }
        None => base_dir.to_path_buf(),
    }
}

fn custom_command_shell_line(
    base_dir: &std::path::Path,
    env: &std::collections::BTreeMap<String, String>,
    command: &CustomCommand,
) -> Option<String> {
    if command.run.is_empty() {
        return None;
    }

    let mut parts = vec![
        "cd".to_string(),
        shell_quote(&custom_command_cwd(base_dir, command).to_string_lossy()),
        "&&".to_string(),
    ];
    if !env.is_empty() {
        parts.push("env".to_string());
        for (key, value) in env {
            parts.push(shell_quote(&format!("{key}={value}")));
        }
    }
    parts.extend(command.run.iter().map(|arg| shell_quote(arg)));
    Some(parts.join(" "))
}

/// Agent overview and surfaces currently flagged for attention.
#[derive(Clone)]
struct AgentBarState {
    /// The live-agent overview widget.
    bar: AgentBar,
    /// Surfaces flagged for attention (e.g. an agent awaiting input).
    attentions: Rc<RefCell<HashSet<SurfaceId>>>,
    display_refresh_task: Rc<RefCell<Option<glib::JoinHandle<()>>>>,
    pending_workspaces: Rc<RefCell<HashSet<WorkspaceId>>>,
    /// Last Host agent status shown per workspace row, to refresh a row when it changes.
    managed_status: Rc<RefCell<HashMap<WorkspaceId, String>>>,
}

/// Shared file-browser panel and per-pane focus/state bookkeeping.
#[derive(Clone)]
struct FileBrowserState {
    /// Pane that had focus when the browser opened, so focus can be restored on close.
    source_pane: FocusedPane,
    /// Whether the file browser currently owns keyboard focus.
    active: Rc<Cell<bool>>,
    /// Per-pane saved browser state (expanded dirs, selection) keyed by pane.
    pane_states: Rc<RefCell<HashMap<PaneId, FileBrowserPaneState>>>,
    /// Horizontal `gtk::Paned` splitting the content area and the browser panel.
    split: gtk::Paned,
    /// The shared file-browser widget.
    panel: FileBrowserPanel,
}

#[derive(Clone)]
struct WorktreePanelState {
    source_pane: FocusedPane,
    source_directory: Rc<RefCell<Option<PathBuf>>>,
    loading: Rc<Cell<bool>>,
    active: Rc<Cell<bool>>,
    generation: Rc<Cell<u64>>,
    repository_root: Rc<RefCell<Option<PathBuf>>>,
    removals_in_progress: Rc<RefCell<HashSet<PathBuf>>>,
    tokio_handle: Option<tokio::runtime::Handle>,
    split: gtk::Paned,
    panel: WorktreePanel,
}

const PANE_ZOOM_PAGE: &str = "__pane_zoom";
const WINDOW_MOVE_ANIMATION_DURATION: Duration = Duration::from_millis(200);
const WORKSPACE_OVERVIEW_WINDOW_TITLE: &str = "Workspace overview mode";

#[derive(Clone, Copy, Debug, PartialEq)]
struct WindowMoveRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl WindowMoveRect {
    fn from_bounds(bounds: gtk::graphene::Rect) -> Option<Self> {
        (bounds.width() > 0.0 && bounds.height() > 0.0).then_some(Self {
            x: bounds.x(),
            y: bounds.y(),
            width: bounds.width(),
            height: bounds.height(),
        })
    }

    fn interpolate(self, target: Self, progress: f32) -> Self {
        let progress = ease_in_out_cubic(progress.clamp(0.0, 1.0));
        Self {
            x: self.x + (target.x - self.x) * progress,
            y: self.y + (target.y - self.y) * progress,
            width: self.width + (target.width - self.width) * progress,
            height: self.height + (target.height - self.height) * progress,
        }
    }
}

fn ease_in_out_cubic(progress: f32) -> f32 {
    if progress < 0.5 {
        4.0 * progress * progress * progress
    } else {
        1.0 - (-2.0 * progress + 2.0).powi(3) / 2.0
    }
}

struct ActivePaneZoom {
    pane: PaneId,
    workspace: WorkspaceId,
    frame: gtk::Widget,
    origin: PaneZoomOrigin,
    source: WindowMoveRect,
}

enum PaneZoomOrigin {
    PanedStart {
        paned: gtk::Paned,
        placeholder: gtk::Widget,
    },
    PanedEnd {
        paned: gtk::Paned,
        placeholder: gtk::Widget,
    },
    WorkspaceRoot,
}

impl PaneZoomOrigin {
    fn bounds(&self, relative_to: &gtk::Overlay) -> Option<WindowMoveRect> {
        match self {
            Self::PanedStart { placeholder, .. } | Self::PanedEnd { placeholder, .. } => {
                placeholder
                    .compute_bounds(relative_to)
                    .and_then(WindowMoveRect::from_bounds)
            }
            Self::WorkspaceRoot => None,
        }
    }
}

#[derive(Clone, Default)]
struct PaneZoomState {
    active: Rc<RefCell<Option<ActivePaneZoom>>>,
    transition: Rc<RefCell<Option<PaneZoomTransition>>>,
    transition_generation: Rc<Cell<u64>>,
}

struct PaneZoomTransition {
    finish: Rc<RefCell<Option<Box<dyn FnOnce(bool)>>>>,
    tick: Option<gtk::TickCallbackId>,
}

impl PaneZoomTransition {
    fn finish(self, completed: bool) {
        if !completed {
            if let Some(tick) = self.tick {
                tick.remove();
            }
        }
        if let Some(finish) = self.finish.borrow_mut().take() {
            finish(completed);
        }
    }
}

struct PendingPaneZoomTransition {
    overlay: gtk::Fixed,
    source: WindowMoveRect,
    generation: u64,
    _native_views_suspend: crate::ui::browser_pane::NativeBrowserViewsSuspend,
}

#[derive(Clone, Default)]
struct WindowCloseState {
    approved: Rc<Cell<bool>>,
    prompting: Rc<Cell<bool>>,
    session_save_error: Rc<RefCell<Option<String>>>,
}

fn dirty_editor_labels(editors: &[EditorPane]) -> Vec<String> {
    let mut labels = Vec::new();
    let mut seen = HashSet::new();
    for editor in editors {
        for path in editor.dirty_document_paths() {
            let label = path
                .strip_prefix(editor.workspace_root())
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            if seen.insert(label.clone()) {
                labels.push(label);
            }
        }
    }
    labels
}

fn dirty_editor_dialog_body(labels: &[String]) -> String {
    if labels.len() == 1 {
        return format!("“{}” has unsaved changes.", labels[0]);
    }
    let mut body = format!("{} files have unsaved changes.\n\n", labels.len());
    for label in labels.iter().take(8) {
        body.push_str(&format!("• {label}\n"));
    }
    if labels.len() > 8 {
        body.push_str(&format!("• … and {} more\n", labels.len() - 8));
    }
    body.pop();
    body
}

async fn show_error_dialog(parent: &adw::ApplicationWindow, title: &str, error: &str) {
    let dialog = adw::AlertDialog::new(Some(title), Some(error));
    dialog.add_response("ok", "OK");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");

    let (tx, rx) = oneshot::channel::<()>();
    let tx_cell: Rc<Cell<Option<oneshot::Sender<()>>>> = Rc::new(Cell::new(Some(tx)));
    dialog.connect_response(None, move |_dialog, _| {
        if let Some(tx) = tx_cell.take() {
            let _ = tx.send(());
        }
    });
    let _native_view_suspend =
        crate::ui::browser_pane::suspend_native_browser_views_for_window(parent.upcast_ref());
    dialog.present(Some(parent));
    let _ = rx.await;
}

fn build_dirty_editor_dialog(labels: &[String]) -> (adw::AlertDialog, oneshot::Receiver<String>) {
    let dialog = adw::AlertDialog::new(
        Some("Save changes before closing?"),
        Some(&dirty_editor_dialog_body(labels)),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("discard", "Discard");
    dialog.add_response("save", "Save");
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);

    let (tx, rx) = oneshot::channel::<String>();
    let tx_cell: Rc<Cell<Option<oneshot::Sender<String>>>> = Rc::new(Cell::new(Some(tx)));
    dialog.connect_response(None, move |_dialog, response| {
        if let Some(tx) = tx_cell.take() {
            let _ = tx.send(response.to_string());
        }
    });
    (dialog, rx)
}

async fn confirm_dirty_editor_close(
    parent: &adw::ApplicationWindow,
    editors: Vec<EditorPane>,
) -> bool {
    // A signal closes without asking: recovery keeps the unsaved changes for the next start.
    let unattended = crate::ui::is_unattended_close();
    for editor in &editors {
        if let Err(error) = editor.flush_pending_changes().await {
            if unattended {
                tracing::warn!(%error, "closing on a signal with unsynchronized editor changes");
                continue;
            }
            show_error_dialog(parent, "Could not synchronize changes", &error).await;
            return false;
        }
    }
    let labels = dirty_editor_labels(&editors);
    if labels.is_empty() || unattended {
        return true;
    }

    let (dialog, rx) = build_dirty_editor_dialog(&labels);
    let _native_view_suspend =
        crate::ui::browser_pane::suspend_native_browser_views_for_window(parent.upcast_ref());
    dialog.present(Some(parent));

    match rx.await.as_deref() {
        Ok("discard") => {
            for editor in editors {
                if let Err(error) = editor.discard_all_dirty().await {
                    show_error_dialog(parent, "Could not discard changes", &error).await;
                    return false;
                }
            }
            true
        }
        Ok("save") => {
            for editor in editors {
                if let Err(error) = editor.save_all_dirty().await {
                    show_error_dialog(parent, "Could not save changes", &error).await;
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

#[derive(Clone)]
struct DetachedWorkspace {
    window: adw::ApplicationWindow,
    stack: gtk::Stack,
    sidebar: Sidebar,
}

#[derive(Clone)]
pub struct WindowController {
    pub window: adw::ApplicationWindow,
    pub focused_pane: FocusedPane,
    workspace_presenter: workspace_presenter::WorkspacePresenter,
    /// Outermost `gtk::Paned` separating the side panel and content area.
    /// Its position is saved to the store on exit and restored on next launch.
    sidebar_split: gtk::Paned,
    worktrees: WorktreePanelState,
    sessions: sessions::SessionPanelState,
    new_agent_dialog: Rc<RefCell<Option<adw::AlertDialog>>>,
    chat_availability: Arc<crate::ui::chat_runtime::Availability>,
    chat_catalogs: Rc<RefCell<Option<Rc<new_chat::DirectoryCatalogs>>>>,
    agent_destination_dialog: Rc<RefCell<Option<adw::AlertDialog>>>,
    flow: session_flow::FlowState,
    reviews:
        Rc<RefCell<std::collections::HashMap<PaneId, Rc<crate::ui::review_window::ReviewWindow>>>>,
    file_browser: FileBrowserState,
    agent_bar: AgentBarState,
    agent_office: Rc<RefCell<Option<agent_office::ActiveAgentOffice>>>,
    pane_zoom: PaneZoomState,
    workspace_overview: workspace_overview::WorkspaceOverviewState,
    content_overlay: gtk::Overlay,
    tokio_handle: Option<tokio::runtime::Handle>,
    #[cfg(target_os = "linux")]
    scope_isolation: Rc<RefCell<Option<crate::process_scope::ScopeIsolation>>>,
    #[cfg(target_os = "linux")]
    pane_scopes: Rc<RefCell<HashMap<SurfaceId, Result<crate::process_scope::PaneScope, String>>>>,
    termination_reports:
        Rc<RefCell<std::collections::VecDeque<crate::termination::TerminationReport>>>,
    termination_dialog: Rc<RefCell<Option<(SurfaceId, adw::AlertDialog)>>>,
    termination_presenting: Rc<Cell<bool>>,
    detached_workspaces: Rc<RefCell<HashMap<WorkspaceId, DetachedWorkspace>>>,
    torn_off_terminals: Rc<RefCell<HashMap<SurfaceId, termination_dialog::TornOffTerminal>>>,
    callbacks: PaneCallbacks,
    bridge: Bridge,
    /// Currently applied visual theme. Swapped in place by
    /// [`WindowController::apply_runtime_theme`] when the Theme tab picks
    /// a preset; new panes read the current value at creation time.
    theme: Rc<RefCell<Arc<ResolvedTheme>>>,
    notifications: notification_coordinator::NotificationCoordinator,
    activities: ActivityStore,
    options: Rc<RefCell<flowmux_config::options::Options>>,
    /// Global CssProvider. When the options dialog changes focus border color
    /// or opacity, reload CSS into this same instance so every pane updates immediately.
    css_provider: gtk::CssProvider,
    /// Small in-window toast shown when terminal text is copied.
    clipboard_toast: ClipboardToast,
    /// MRU pane list per workspace, with the front as most recently focused and
    /// capped at 3 panes. The side-panel label comes from the head pane's active
    /// surface title, and subtitles come from the active terminal cwd paths for
    /// the head through third panes, shortened to the last 3 folders with a
    /// "..." prefix. Updated on focus moves within a workspace.
    focus_mru: Rc<RefCell<HashMap<WorkspaceId, std::collections::VecDeque<PaneId>>>>,
    /// Command-palette entry keys ordered most-recent-first for this window.
    /// Kept in memory only; project and workspace entries can change between launches.
    palette_mru: Rc<RefCell<std::collections::VecDeque<String>>>,
    /// Monotonic id for process-tree sweeps. A slower older worker result is
    /// discarded instead of overwriting a newer agent observation.
    agent_poll_generation: Rc<Cell<u64>>,
    cwd_poll_generation: Rc<Cell<u64>>,
    window_close: WindowCloseState,
}

fn wsl_resize_handles_enabled() -> bool {
    !crate::platform::env_flag_enabled("FLOWMUX_NO_WSL_RESIZE_HANDLES")
        && (crate::platform::running_under_wsl()
            || crate::platform::env_flag_enabled("FLOWMUX_WSL_RESIZE_HANDLES"))
}

fn restore_paned_position(paned: gtk::Paned, position: i32) {
    paned.set_position(position);
    glib::idle_add_local_once(move || paned.set_position(position));
}

fn detach_pane_for_zoom(frame: &gtk::Widget, stack: &gtk::Stack) -> Option<PaneZoomOrigin> {
    let parent = frame.parent()?;
    let origin = if let Ok(paned) = parent.clone().downcast::<gtk::Paned>() {
        let position = paned.position();
        // Keep the split allocated while the pane lives in the zoom page.
        // Otherwise its sibling expands behind the animation and the saved
        // return rectangle becomes stale when the window is resized.
        let placeholder = gtk::Box::new(gtk::Orientation::Vertical, 0).upcast::<gtk::Widget>();
        placeholder.set_hexpand(true);
        placeholder.set_vexpand(true);
        if paned.start_child().as_ref() == Some(frame) {
            paned.set_start_child(Some(&placeholder));
            paned.set_position(position);
            PaneZoomOrigin::PanedStart { paned, placeholder }
        } else if paned.end_child().as_ref() == Some(frame) {
            paned.set_end_child(Some(&placeholder));
            paned.set_position(position);
            PaneZoomOrigin::PanedEnd { paned, placeholder }
        } else {
            return None;
        }
    } else if parent == stack.clone().upcast::<gtk::Widget>() {
        return Some(PaneZoomOrigin::WorkspaceRoot);
    } else {
        return None;
    };
    stack.add_named(frame, Some(PANE_ZOOM_PAGE));
    stack.set_visible_child_name(PANE_ZOOM_PAGE);
    Some(origin)
}

fn restore_pane_from_zoom(frame: &gtk::Widget, stack: &gtk::Stack, origin: PaneZoomOrigin) {
    if frame.parent().as_ref() == Some(stack.upcast_ref()) {
        stack.remove(frame);
    }
    match origin {
        PaneZoomOrigin::PanedStart { paned, .. } => {
            let position = paned.position();
            paned.set_start_child(Some(frame));
            restore_paned_position(paned, position);
        }
        PaneZoomOrigin::PanedEnd { paned, .. } => {
            let position = paned.position();
            paned.set_end_child(Some(frame));
            restore_paned_position(paned, position);
        }
        PaneZoomOrigin::WorkspaceRoot => {}
    }
}

fn refresh_pane_after_zoom(frame: &gtk::Widget) {
    frame.set_opacity(1.0);
    frame.queue_resize();
    frame.queue_draw();
}

fn grab_registered_pane_focus(
    registry: Rc<RefCell<PaneRegistry>>,
    focused: FocusedPane,
    pane: PaneId,
) {
    let mapped = {
        let registry = registry.borrow();
        if let Some(term) = registry.active_terminal(pane) {
            term.widget.is_mapped()
        } else if let Some(browser) = registry.active_browser(pane) {
            browser.focus_widget().is_mapped()
        } else if let Some(editor) = registry.active_editor(pane) {
            editor.focus_widget().is_mapped()
        } else if let Some(chat) = registry.active_chat(pane) {
            chat.root.is_mapped()
        } else {
            false
        }
    };
    let grab_focus = move || {
        if focused.get() != Some(pane) {
            return;
        }
        let registry = registry.borrow();
        // An idle focus request can outlive a tab move or the opening of Code Review.
        if registry.visible_surface(pane).is_none() {
            return;
        }
        if let Some(term) = registry.active_terminal(pane) {
            term.grab_focus();
        } else if let Some(browser) = registry.active_browser(pane) {
            browser.grab_focus();
        } else if let Some(editor) = registry.active_editor(pane) {
            editor.grab_focus();
        } else if let Some(chat) = registry.active_chat(pane) {
            chat.grab_focus();
        } else {
            tracing::debug!(%pane, "focus_pane: no surface registered for pane");
        }
    };
    if mapped {
        // An idle callback can run after the next key, leaving input in the old pane.
        grab_focus();
    } else {
        glib::idle_add_local_once(grab_focus);
    }
}

fn set_window_move_widget_rect(
    overlay: &gtk::Fixed,
    widget: &gtk::Widget,
    base: WindowMoveRect,
    rect: WindowMoveRect,
) {
    let transform = gtk::gsk::Transform::new()
        .translate(&gtk::graphene::Point::new(rect.x, rect.y))
        .scale(rect.width / base.width, rect.height / base.height);
    overlay.set_child_transform(widget, Some(&transform));
}

fn set_pane_zoom_widget_rect(overlay: &gtk::Fixed, widget: &gtk::Widget, rect: WindowMoveRect) {
    // Resize the live content at its normal font scale. Scaling a snapshot
    // stretches glyphs and delays the terminal grid change until the end.
    widget.set_size_request(rect.width.round() as i32, rect.height.round() as i32);
    let transform =
        gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(rect.x, rect.y));
    overlay.set_child_transform(widget, Some(&transform));
}

fn set_window_content(window: &adw::ApplicationWindow, content: &impl IsA<gtk::Widget>) {
    if wsl_resize_handles_enabled() {
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(content));
        window.set_content(Some(&overlay));
        install_window_resize_handles(window, &overlay);
    } else {
        window.set_content(Some(content));
    }
}

/// Build the desktop workbench shell as two aligned libadwaita header bars.
/// Window controls stay native while the sidebar actions occupy the space that
/// used to be a second custom toolbar below an otherwise empty title bar.
fn build_split_window_shell(
    sidebar: &Sidebar,
    content: &impl IsA<gtk::Widget>,
    sidebar_position: i32,
) -> gtk::Paned {
    let sidebar_view = adw::ToolbarView::new();
    sidebar.header.add_css_class("flowmux-window-header");
    sidebar_view.add_css_class("flowmux-sidebar-shell");
    sidebar_view.add_top_bar(&sidebar.header);
    sidebar_view.set_content(Some(&sidebar.root));
    sidebar_view.set_size_request(160, -1);

    let content_header = adw::HeaderBar::new();
    content_header.add_css_class("flowmux-window-header");
    content_header.set_show_start_title_buttons(false);
    content_header.set_show_end_title_buttons(true);
    let title = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title"])
        .build();
    gtk::Widget::this_expression("root")
        .chain_property::<gtk::Window>("title")
        .bind(&title, "label", Some(&title));
    content_header.set_title_widget(Some(&title));
    let content_view = adw::ToolbarView::new();
    content_view.add_top_bar(&content_header);
    content_view.set_content(Some(content));

    let split = gtk::Paned::builder()
        .orientation(gtk::Orientation::Horizontal)
        .start_child(&sidebar_view)
        .end_child(&content_view)
        .resize_start_child(false)
        .resize_end_child(true)
        .shrink_start_child(false)
        .shrink_end_child(false)
        .position(sidebar_position)
        .build();
    split.add_css_class("flowmux-window-split");
    restrict_paned_drag_to_handle(&split);
    split
}

fn install_workspace_previews(
    sidebar: &Sidebar,
    surfaces: Rc<RefCell<HashMap<WorkspaceId, gtk::Widget>>>,
    stack: &gtk::Stack,
    overlay: &gtk::Overlay,
) {
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Contain);
    picture.set_can_shrink(true);
    picture.set_alternative_text(Some("Workspace preview"));

    let frame = gtk::Frame::new(None);
    frame.add_css_class("card");
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.set_child(Some(&picture));

    let preview = gtk::Fixed::new();
    preview.set_can_target(false);
    preview.set_halign(gtk::Align::Fill);
    preview.set_valign(gtk::Align::Fill);
    preview.put(&frame, 0.0, 0.0);
    preview.set_visible(false);
    overlay.add_overlay(&preview);

    let shown_workspace = Rc::new(Cell::new(None));
    let refreshing = Rc::new(RefCell::new(None));
    let delayed = Rc::new(RefCell::new(None));
    let overlay = overlay.clone();
    let stack = stack.clone();

    let preview_for_active = preview.clone();
    let picture_for_active = picture.clone();
    let refreshing_for_active = refreshing.clone();
    let shown_for_active = shown_workspace.clone();
    let surfaces_for_active = surfaces.clone();
    stack.connect_visible_child_notify(move |stack| {
        let Some(workspace) = shown_for_active.get() else {
            return;
        };
        let is_active = surfaces_for_active.try_borrow().is_ok_and(|surfaces| {
            surfaces
                .get(&workspace)
                .is_some_and(|surface| stack.visible_child().as_ref() == Some(surface))
        });
        if is_active {
            hide_workspace_preview(
                &preview_for_active,
                &picture_for_active,
                &refreshing_for_active,
                &shown_for_active,
                workspace,
            );
        }
    });

    sidebar.connect_workspace_hover(move |workspace, row, hovered| {
        if !hovered {
            cancel_workspace_preview_delay(&delayed, Some(workspace));
            hide_workspace_preview(&preview, &picture, &refreshing, &shown_workspace, workspace);
            return;
        }
        if workspace_preview_row_is_selected(row) {
            cancel_workspace_preview_delay(&delayed, None);
            if let Some(shown) = shown_workspace.get() {
                hide_workspace_preview(&preview, &picture, &refreshing, &shown_workspace, shown);
            }
            return;
        }
        let surfaces = surfaces.clone();
        let preview = preview.clone();
        let picture = picture.clone();
        let frame = frame.clone();
        let overlay = overlay.clone();
        let stack = stack.clone();
        let refreshing = refreshing.clone();
        let shown_workspace = shown_workspace.clone();
        let row = row.clone();
        schedule_workspace_preview(delayed.clone(), workspace, move || {
            let Some(surface) = surfaces.borrow().get(&workspace).cloned() else {
                return;
            };
            show_workspace_preview(
                preview,
                picture,
                frame,
                overlay,
                stack,
                refreshing,
                shown_workspace,
                workspace,
                row,
                surface,
            );
        });
    });
}

const WORKSPACE_PREVIEW_DELAY: Duration = Duration::from_secs(1);
const WORKSPACE_PREVIEW_REFRESH: Duration = Duration::from_millis(250);
type DelayedWorkspacePreview = (WorkspaceId, glib::SourceId);

fn schedule_workspace_preview(
    delayed: Rc<RefCell<Option<DelayedWorkspacePreview>>>,
    workspace: WorkspaceId,
    show: impl FnOnce() + 'static,
) {
    cancel_workspace_preview_delay(&delayed, None);
    let delayed_for_timeout = delayed.clone();
    let source = glib::timeout_add_local_once(WORKSPACE_PREVIEW_DELAY, move || {
        delayed_for_timeout.borrow_mut().take();
        show();
    });
    delayed.replace(Some((workspace, source)));
}

fn cancel_workspace_preview_delay(
    delayed: &RefCell<Option<DelayedWorkspacePreview>>,
    workspace: Option<WorkspaceId>,
) {
    let should_cancel = delayed
        .borrow()
        .as_ref()
        .is_some_and(|(pending, _)| workspace.is_none_or(|workspace| workspace == *pending));
    if should_cancel {
        delayed.borrow_mut().take().unwrap().1.remove();
    }
}

fn show_workspace_preview(
    preview: gtk::Fixed,
    picture: gtk::Picture,
    frame: gtk::Frame,
    overlay: gtk::Overlay,
    stack: gtk::Stack,
    refreshing: Rc<RefCell<Option<glib::SourceId>>>,
    shown_workspace: Rc<Cell<Option<WorkspaceId>>>,
    workspace: WorkspaceId,
    row: gtk::Widget,
    surface: gtk::Widget,
) {
    cancel_workspace_preview_refresh(&refreshing);
    preview.set_visible(false);
    picture.set_paintable(gtk::gdk::Paintable::NONE);
    shown_workspace.set(None);
    if !workspace_preview_row_is_hovered(&row)
        || workspace_preview_row_is_selected(&row)
        || stack.visible_child().as_ref() == Some(&surface)
        || !refresh_workspace_preview(&preview, &picture, &frame, &overlay, &row, &surface)
    {
        return;
    }
    shown_workspace.set(Some(workspace));

    let refreshing_for_timeout = refreshing.clone();
    let source = glib::timeout_add_local(WORKSPACE_PREVIEW_REFRESH, move || {
        if shown_workspace.get() != Some(workspace)
            || !workspace_preview_row_is_hovered(&row)
            || workspace_preview_row_is_selected(&row)
            || stack.visible_child().as_ref() == Some(&surface)
        {
            refreshing_for_timeout.borrow_mut().take();
            if shown_workspace.get() == Some(workspace) {
                preview.set_visible(false);
                picture.set_paintable(gtk::gdk::Paintable::NONE);
                shown_workspace.set(None);
            }
            return glib::ControlFlow::Break;
        }
        refresh_workspace_preview(&preview, &picture, &frame, &overlay, &row, &surface);
        glib::ControlFlow::Continue
    });
    refreshing.replace(Some(source));
}

fn workspace_preview_row_is_hovered(row: &gtk::Widget) -> bool {
    row.state_flags().contains(gtk::StateFlags::PRELIGHT)
}

fn workspace_preview_row_is_selected(row: &gtk::Widget) -> bool {
    row.parent()
        .and_then(|parent| parent.downcast::<gtk::ListBoxRow>().ok())
        .is_some_and(|row| row.is_selected())
}

fn refresh_workspace_preview(
    preview: &gtk::Fixed,
    picture: &gtk::Picture,
    frame: &gtk::Frame,
    overlay: &gtk::Overlay,
    row: &gtk::Widget,
    surface: &gtk::Widget,
) -> bool {
    let Some((texture, preview_width, preview_height)) =
        workspace_preview_texture(surface, overlay.width(), overlay.height())
    else {
        return false;
    };
    frame.set_size_request(preview_width, preview_height);
    let (x, y) = row
        .compute_bounds(overlay)
        .map(|bounds| {
            workspace_preview_origin(
                bounds.x() + bounds.width() + 8.0,
                bounds.y(),
                overlay.width(),
                overlay.height(),
                preview_width,
                preview_height,
            )
        })
        .unwrap_or((8.0, 8.0));
    preview.move_(frame, x, y);
    picture.set_paintable(Some(&texture));
    preview.set_visible(true);
    true
}

fn workspace_preview_texture(
    surface: &gtk::Widget,
    window_width: i32,
    window_height: i32,
) -> Option<(gtk::gdk::Texture, i32, i32)> {
    let renderer = surface.native()?.renderer()?;
    let parent = surface.parent()?;
    let was_child_visible = surface.is_child_visible();
    if !was_child_visible {
        let stack = parent.downcast_ref::<gtk::Stack>()?;
        surface.set_child_visible(true);
        surface.allocate(stack.width(), stack.height(), -1, None);
    }
    let (preview_width, preview_height) = workspace_preview_size(
        surface.width(),
        surface.height(),
        window_width,
        window_height,
    );
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(
        preview_width as f32 / surface.width().max(1) as f32,
        preview_height as f32 / surface.height().max(1) as f32,
    );
    parent.snapshot_child(surface, &snapshot);
    if !was_child_visible {
        surface.set_child_visible(false);
    }
    let viewport = gtk::graphene::Rect::new(0.0, 0.0, preview_width as f32, preview_height as f32);
    snapshot.to_node().map(|node| {
        (
            renderer.render_texture(&node, Some(&viewport)),
            preview_width,
            preview_height,
        )
    })
}

fn cancel_workspace_preview_refresh(refreshing: &RefCell<Option<glib::SourceId>>) {
    if let Some(source) = refreshing.borrow_mut().take() {
        source.remove();
    }
}

fn hide_workspace_preview(
    preview: &gtk::Fixed,
    picture: &gtk::Picture,
    refreshing: &RefCell<Option<glib::SourceId>>,
    shown_workspace: &Cell<Option<WorkspaceId>>,
    workspace: WorkspaceId,
) {
    if shown_workspace.get() != Some(workspace) {
        return;
    }
    cancel_workspace_preview_refresh(refreshing);
    preview.set_visible(false);
    picture.set_paintable(gtk::gdk::Paintable::NONE);
    shown_workspace.set(None);
}

fn workspace_preview_size(
    content_width: i32,
    content_height: i32,
    window_width: i32,
    window_height: i32,
) -> (i32, i32) {
    let width = f64::from(content_width.max(1));
    let height = f64::from(content_height.max(1));
    let max_width = f64::from((window_width - 16).clamp(1, 384));
    let max_height = f64::from((window_height - 16).clamp(1, 240));
    let scale = (max_width / width).min(max_height / height);
    (
        (width * scale).round().clamp(1.0, max_width) as i32,
        (height * scale).round().clamp(1.0, max_height) as i32,
    )
}

fn workspace_preview_origin(
    x: f32,
    y: f32,
    width: i32,
    height: i32,
    preview_width: i32,
    preview_height: i32,
) -> (f64, f64) {
    (
        x.clamp(8.0, (width - preview_width - 8).max(8) as f32) as f64,
        y.clamp(8.0, (height - preview_height - 8).max(8) as f32) as f64,
    )
}

fn install_window_resize_handles(window: &adw::ApplicationWindow, overlay: &gtk::Overlay) {
    const EDGE: i32 = 14;
    const CORNER: i32 = 30;

    add_resize_handle(
        window,
        overlay,
        gtk::gdk::SurfaceEdge::South,
        "s-resize",
        gtk::Align::Fill,
        gtk::Align::End,
        -1,
        EDGE,
    );
    add_resize_handle(
        window,
        overlay,
        gtk::gdk::SurfaceEdge::West,
        "w-resize",
        gtk::Align::Start,
        gtk::Align::Fill,
        EDGE,
        -1,
    );
    add_resize_handle(
        window,
        overlay,
        gtk::gdk::SurfaceEdge::East,
        "e-resize",
        gtk::Align::End,
        gtk::Align::Fill,
        EDGE,
        -1,
    );

    // Keep the CSD header bar clear: WSLg can miss libadwaita's resize
    // hit-test, but covering the top edge also steals the window controls.
    // Bottom corners still provide diagonal resize without blocking Close.
    add_resize_handle(
        window,
        overlay,
        gtk::gdk::SurfaceEdge::SouthWest,
        "sw-resize",
        gtk::Align::Start,
        gtk::Align::End,
        CORNER,
        CORNER,
    );
    add_resize_handle(
        window,
        overlay,
        gtk::gdk::SurfaceEdge::SouthEast,
        "se-resize",
        gtk::Align::End,
        gtk::Align::End,
        CORNER,
        CORNER,
    );
}

fn add_resize_handle(
    window: &adw::ApplicationWindow,
    overlay: &gtk::Overlay,
    edge: gtk::gdk::SurfaceEdge,
    cursor: &str,
    halign: gtk::Align,
    valign: gtk::Align,
    width: i32,
    height: i32,
) {
    const TITLEBAR_CONTROL_SAFE_TOP: i32 = 48;

    let handle = gtk::Box::new(gtk::Orientation::Vertical, 0);
    handle.set_halign(halign);
    handle.set_valign(valign);
    handle.set_can_focus(false);
    handle.set_can_target(true);
    handle.set_cursor_from_name(Some(cursor));
    if matches!(
        edge,
        gtk::gdk::SurfaceEdge::East | gtk::gdk::SurfaceEdge::West
    ) {
        handle.set_margin_top(TITLEBAR_CONTROL_SAFE_TOP);
    }
    if width > 0 {
        handle.set_width_request(width);
    } else {
        handle.set_hexpand(true);
    }
    if height > 0 {
        handle.set_height_request(height);
    } else {
        handle.set_vexpand(true);
    }

    let gesture = gtk::GestureClick::new();
    gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
    let window_weak = window.downgrade();
    let handle_for_gesture = handle.clone();
    gesture.connect_pressed(move |gesture, _n_press, x, y| {
        let Some(window) = window_weak.upgrade() else {
            return;
        };
        let Some(surface) = window.surface() else {
            return;
        };
        let Ok(toplevel) = surface.downcast::<gtk::gdk::Toplevel>() else {
            return;
        };
        let event = gesture.current_event();
        let device = event.as_ref().and_then(|event| event.device());
        let surface_point = handle_for_gesture
            .compute_point(&window, &gtk::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk::graphene::Point::new(x as f32, y as f32));
        let timestamp = event
            .as_ref()
            .map(|event| event.time())
            .unwrap_or_else(|| gesture.current_event_time());

        toplevel.begin_resize(
            edge,
            device.as_ref(),
            gtk::gdk::BUTTON_PRIMARY as i32,
            surface_point.x() as f64,
            surface_point.y() as f64,
            timestamp,
        );
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    handle.add_controller(gesture);

    overlay.add_overlay(&handle);
}

mod agent_bar;
mod agent_office;
mod browser_commands;
mod browser_feedback;
mod chat_control;
mod command_palette;
mod file_browser;
#[cfg(all(test, feature = "native-smoke", target_os = "macos"))]
pub(crate) mod macos_smoke;
mod managed_agent_control;
mod managed_agent_destination;
mod new_agent;
mod new_chat;
mod notification_commands;
mod notification_coordinator;
mod options_watch;
mod pane_callbacks;
mod pane_commands;
mod polling;
mod process_lifecycle;
mod review;
mod session_flow;
mod sessions;
pub(crate) mod ssh;
mod surface_ops;
#[cfg(all(test, not(target_os = "macos")))]
mod tab_move_tests;
mod terminal_output_search;
mod termination_dialog;
#[cfg(target_os = "linux")]
mod webkit_automation;
mod window_chrome_commands;
mod workspace_commands;
mod workspace_overview;
mod workspace_presenter;
mod worktrees;

impl std::ops::Deref for WindowController {
    type Target = workspace_presenter::WorkspacePresenter;

    fn deref(&self) -> &Self::Target {
        &self.workspace_presenter
    }
}

impl WindowController {
    /// Snapshot of the currently applied theme.
    pub(super) fn current_theme(&self) -> Arc<ResolvedTheme> {
        self.theme.borrow().clone()
    }

    fn zoomed_pane(&self) -> Option<PaneId> {
        self.pane_zoom
            .active
            .borrow()
            .as_ref()
            .map(|zoom| zoom.pane)
    }

    /// The workspace the user is looking at: the zoomed pane's workspace while
    /// a pane is zoomed, otherwise the stack's visible workspace page.
    pub(super) fn visible_workspace(&self) -> Option<WorkspaceId> {
        if let Some(zoom) = self.pane_zoom.active.borrow().as_ref() {
            return Some(zoom.workspace);
        }
        self.stack
            .visible_child_name()
            .and_then(|name| name.as_str().parse::<WorkspaceId>().ok())
    }

    pub(crate) fn visible_workspace_in_window(
        &self,
        window: &adw::ApplicationWindow,
    ) -> Option<WorkspaceId> {
        if window == &self.window {
            return self.visible_workspace();
        }
        self.detached_workspaces
            .borrow()
            .values()
            .find(|host| &host.window == window)
            .and_then(|host| host.stack.visible_child_name())
            .and_then(|name| name.parse().ok())
    }

    /// True when `pane` is rendered inside the visible workspace. Commands
    /// aimed at a pane in another workspace must leave the user's view and
    /// keyboard focus alone: GTK moves focus into an unmapped widget without
    /// switching the stack page, which silently takes typing away.
    pub(super) fn pane_in_visible_workspace(&self, pane: PaneId) -> bool {
        let workspace = self.pane_registry.borrow().workspace_of_pane(pane);
        workspace.is_some_and(|id| {
            if self.detached_workspaces.borrow().contains_key(&id) {
                self.workspace_stack(id).visible_child_name().as_deref()
                    == Some(id.to_string().as_str())
            } else {
                Some(id) == self.visible_workspace()
            }
        })
    }

    fn cancel_pane_zoom_transition(&self) {
        self.pane_zoom
            .transition_generation
            .set(self.pane_zoom.transition_generation.get().wrapping_add(1));
        let transition = self.pane_zoom.transition.borrow_mut().take();
        if let Some(transition) = transition {
            transition.finish(false);
        }
    }

    fn prepare_pane_zoom_transition(
        &self,
        frame: &gtk::Widget,
        source: WindowMoveRect,
    ) -> Option<PendingPaneZoomTransition> {
        if !adw::is_animations_enabled(frame) {
            return None;
        }
        let overlay = gtk::Fixed::new();
        overlay.set_can_target(false);
        overlay.set_halign(gtk::Align::Fill);
        overlay.set_valign(gtk::Align::Fill);
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        let generation = self.pane_zoom.transition_generation.get().wrapping_add(1);
        self.pane_zoom.transition_generation.set(generation);

        let window = self.window.clone().upcast::<gtk::Window>();
        Some(PendingPaneZoomTransition {
            overlay,
            source,
            generation,
            _native_views_suspend: crate::ui::browser_pane::suspend_native_browser_views_for_window(
                &window,
            ),
        })
    }

    fn start_pane_zoom_transition<F>(
        &self,
        pending: Option<PendingPaneZoomTransition>,
        frame: &gtk::Widget,
        destination: WindowMoveRect,
        finalize: F,
    ) where
        F: FnOnce(bool) + 'static,
    {
        let Some(pending) = pending else {
            finalize(true);
            refresh_pane_after_zoom(frame);
            return;
        };
        if frame.parent().as_ref() != Some(self.stack.upcast_ref()) {
            finalize(true);
            refresh_pane_after_zoom(frame);
            return;
        }
        self.stack.remove(frame);

        let original_halign = frame.halign();
        let original_valign = frame.valign();
        let original_width_request = frame.width_request();
        let original_height_request = frame.height_request();
        frame.set_halign(gtk::Align::Start);
        frame.set_valign(gtk::Align::Start);
        self.content_overlay.add_overlay(&pending.overlay);
        pending.overlay.put(frame, 0.0, 0.0);
        set_pane_zoom_widget_rect(&pending.overlay, frame, pending.source);

        let content_overlay = self.content_overlay.clone();
        let transition = self.pane_zoom.transition.clone();
        let transition_generation = self.pane_zoom.transition_generation.clone();
        let frame = frame.clone();
        let overlay = pending.overlay.clone();
        let frame_for_finish = frame.clone();
        let content_overlay_for_finish = content_overlay.clone();
        let native_views_suspend = pending._native_views_suspend;
        let finish: Rc<RefCell<Option<Box<dyn FnOnce(bool)>>>> =
            Rc::new(RefCell::new(Some(Box::new(move |completed| {
                let _native_views_suspend = native_views_suspend;
                if frame_for_finish.parent().as_ref() == Some(overlay.upcast_ref()) {
                    overlay.remove(&frame_for_finish);
                }
                frame_for_finish.set_size_request(original_width_request, original_height_request);
                frame_for_finish.set_halign(original_halign);
                frame_for_finish.set_valign(original_valign);
                if overlay.parent().as_ref()
                    == Some(content_overlay_for_finish.upcast_ref::<gtk::Widget>())
                {
                    content_overlay_for_finish.remove_overlay(&overlay);
                }
                finalize(completed);
                refresh_pane_after_zoom(&frame_for_finish);
            }))));
        *self.pane_zoom.transition.borrow_mut() = Some(PaneZoomTransition {
            finish: finish.clone(),
            tick: None,
        });
        let started_at = Cell::new(None::<i64>);
        let duration_micros = WINDOW_MOVE_ANIMATION_DURATION.as_micros() as f32;

        let tick = pending.overlay.add_tick_callback(move |overlay, clock| {
            if transition_generation.get() != pending.generation {
                return glib::ControlFlow::Break;
            }
            let start = started_at.get().unwrap_or_else(|| {
                let now = clock.frame_time();
                started_at.set(Some(now));
                now
            });
            let elapsed = clock.frame_time().saturating_sub(start) as f32;
            let progress = (elapsed / duration_micros).clamp(0.0, 1.0);
            let rect = pending.source.interpolate(destination, progress);
            set_pane_zoom_widget_rect(overlay, &frame, rect);

            if progress < 1.0 {
                return glib::ControlFlow::Continue;
            }
            let completed = transition.borrow_mut().take();
            if let Some(completed) = completed {
                completed.finish(true);
            } else if let Some(finish) = finish.borrow_mut().take() {
                finish(true);
            }
            glib::ControlFlow::Break
        });
        if let Some(transition) = self.pane_zoom.transition.borrow_mut().as_mut() {
            transition.tick = Some(tick);
        }
    }

    fn toggle_pane_zoom(&self, pane: PaneId) {
        if self.pane_zoom.transition.borrow().is_some() {
            return;
        }
        if self.zoomed_pane() == Some(pane) {
            let Some(active) = self.pane_zoom.active.borrow_mut().take() else {
                return;
            };
            let source = active
                .frame
                .compute_bounds(&self.content_overlay)
                .and_then(WindowMoveRect::from_bounds)
                .unwrap_or(active.source);
            let pending = self.prepare_pane_zoom_transition(&active.frame, source);
            let frame = active.frame.clone();
            let frame_for_finish = frame.clone();
            let stack = self.stack.clone();
            let registry = self.pane_registry.clone();
            let focused = self.focused_pane.clone();
            // The zoom badge increases the tab bar's minimum width. Remove
            // it before shrinking so it cannot hold the animation open.
            registry.borrow_mut().set_pane_zoomed(pane, false);
            let surfaces = self.surfaces.clone();
            let workspace = active.workspace;
            self.stack
                .set_visible_child_name(&active.workspace.to_string());
            if let Some(surface) = self.stack.visible_child() {
                surface.allocate(self.stack.width(), self.stack.height(), -1, None);
            }
            let destination = active
                .origin
                .bounds(&self.content_overlay)
                .unwrap_or(active.source);
            self.start_pane_zoom_transition(pending, &frame, destination, move |completed| {
                restore_pane_from_zoom(&frame_for_finish, &stack, active.origin);
                if surfaces.borrow().contains_key(&workspace) {
                    stack.set_visible_child_name(&workspace.to_string());
                }
                if completed {
                    grab_registered_pane_focus(registry, focused, pane);
                }
            });
            self.focus_pane(pane);
            return;
        }
        self.clear_pane_zoom();

        let (frame, workspace) = {
            let registry = self.pane_registry.borrow();
            let Some(frame) = registry.pane_frame(pane) else {
                return;
            };
            let Some(workspace) = registry.workspace_of_pane(pane) else {
                return;
            };
            (frame, workspace)
        };
        if self
            .pane_registry
            .borrow()
            .pane_ids_in_workspace(workspace)
            .take(2)
            .count()
            == 1
        {
            self.clipboard_toast.show_with_message("Already full size");
            return;
        }
        let Some(source) = frame
            .compute_bounds(&self.content_overlay)
            .and_then(WindowMoveRect::from_bounds)
        else {
            return;
        };
        let Some(destination) = self
            .stack
            .compute_bounds(&self.content_overlay)
            .and_then(WindowMoveRect::from_bounds)
        else {
            return;
        };
        let pending = self.prepare_pane_zoom_transition(&frame, source);
        let Some(origin) = detach_pane_for_zoom(&frame, &self.stack) else {
            self.cancel_pane_zoom_transition();
            tracing::warn!(%pane, "pane zoom: unsupported parent");
            return;
        };
        *self.pane_zoom.active.borrow_mut() = Some(ActivePaneZoom {
            pane,
            workspace,
            frame,
            origin,
            source,
        });
        let frame = self
            .pane_zoom
            .active
            .borrow()
            .as_ref()
            .expect("pane zoom was just activated")
            .frame
            .clone();
        self.stack.set_visible_child_name(&workspace.to_string());
        let frame_for_finish = frame.clone();
        let stack = self.stack.clone();
        let registry = self.pane_registry.clone();
        let focused = self.focused_pane.clone();
        self.start_pane_zoom_transition(pending, &frame, destination, move |completed| {
            if frame_for_finish.parent().is_none() {
                stack.add_named(&frame_for_finish, Some(PANE_ZOOM_PAGE));
            }
            stack.set_visible_child_name(PANE_ZOOM_PAGE);
            registry.borrow_mut().set_pane_zoomed(pane, true);
            if completed {
                grab_registered_pane_focus(registry, focused, pane);
            }
        });
        self.focus_pane(pane);
    }

    fn clear_pane_zoom(&self) -> Option<PaneId> {
        self.cancel_pane_zoom_transition();
        let pane = self.zoomed_pane()?;
        self.clear_pane_zoom_impl()?;
        Some(pane)
    }

    fn clear_pane_zoom_impl(&self) -> Option<gtk::Widget> {
        let active = self.pane_zoom.active.borrow_mut().take()?;
        self.pane_registry
            .borrow_mut()
            .set_pane_zoomed(active.pane, false);

        restore_pane_from_zoom(&active.frame, &self.stack, active.origin);
        if self.surfaces.borrow().contains_key(&active.workspace) {
            self.stack
                .set_visible_child_name(&active.workspace.to_string());
        }
        Some(active.frame)
    }

    /// Re-resolve the theme from `opts` and repaint everything that
    /// depends on it: every open terminal (colors + font), the global CSS
    /// provider, and libadwaita's dark/light color scheme. New panes pick
    /// up the swapped theme automatically. Used for every immediate options
    /// update.
    pub(super) fn apply_runtime_theme(&self, opts: &flowmux_config::options::Options) {
        let resolved = Arc::new(ResolvedTheme::resolve(opts));
        *self.theme.borrow_mut() = resolved.clone();

        let style = adw::StyleManager::default();
        style.set_color_scheme(if resolved.is_dark() {
            adw::ColorScheme::ForceDark
        } else {
            adw::ColorScheme::ForceLight
        });

        let font = resolved.terminal_font(opts);
        self.sidebar.usage.bar.set_font(&font);
        self.pane_registry
            .borrow_mut()
            .update_deferred_theme(&resolved);
        let registry = self.pane_registry.borrow();
        for runtime in registry.ssh.values() {
            runtime
                .borrow()
                .set_wheel_scroll_multiplier(opts.terminal_wheel_scroll_multiplier);
        }
        for terminal in registry.terminals.values() {
            resolved.apply_to_ghostty(terminal);
            terminal.set_font(&font);
            terminal.set_wheel_scroll_multiplier(opts.terminal_wheel_scroll_multiplier);
            terminal.set_minimap(
                opts.terminal_minimap_enabled,
                opts.terminal_minimap_width,
                opts.terminal_minimap_opacity,
            );
        }
        let editor_appearance = resolved.editor_appearance(opts);
        for editor in registry.editors.values() {
            editor.apply_appearance(editor_appearance.clone());
        }
        drop(registry);

        self.css_provider
            .load_from_string(&resolved.css_for_options(opts));
    }

    pub fn new(
        app: &adw::Application,
        store: StateStore,
        theme: Arc<ResolvedTheme>,
        bridge: Bridge,
        css_provider: gtk::CssProvider,
        tokio_handle: Option<tokio::runtime::Handle>,
    ) -> Self {
        let focused_pane: FocusedPane = Rc::new(Cell::new(None));
        let file_browser_source_pane: FocusedPane = Rc::new(Cell::new(None));
        let file_browser_active = Rc::new(Cell::new(false));
        let file_browser_pane_states = Rc::new(RefCell::new(HashMap::new()));
        let worktree_source_pane: FocusedPane = Rc::new(Cell::new(None));
        let worktree_source_directory = Rc::new(RefCell::new(None));
        let worktree_loading = Rc::new(Cell::new(false));
        let worktree_active = Rc::new(Cell::new(false));
        let worktree_generation = Rc::new(Cell::new(0));
        let worktree_repository_root = Rc::new(RefCell::new(None));
        let worktree_removals_in_progress = Rc::new(RefCell::new(HashSet::new()));
        let worktree_tokio_handle = tokio_handle.clone();
        let notifications = NotificationStore::new();
        if let Some(handle) = tokio_handle.clone() {
            let bridge = bridge.clone();
            notifications.set_managed_update_handler(Rc::new(move |epoch, ids, action| {
                let bridge = bridge.clone();
                handle.spawn(async move {
                    let result = crate::agent_host::notification_request(
                        flowmux_ipc::agent_host::HostRequest::UpdateNotifications { epoch, ids, action }
                    ).await;
                    if !matches!(result, Ok(flowmux_ipc::agent_host::HostResponse::Ok)) {
                        tracing::warn!(?result, "Agent notification update failed; not retried");
                        let _ = bridge.send(GtkCommand::ManagedNotificationError {
                            message: "Could not confirm the Agent notification change. Its state will be refreshed from the Host.".into(),
                        }).await;
                    }
                });
            }));
        }
        let activities = ActivityStore::new();
        let stack = gtk::Stack::new();
        // A background workspace's widgets do not belong in the window width request.
        stack.set_hhomogeneous(false);
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        let surfaces: Rc<RefCell<HashMap<WorkspaceId, gtk::Widget>>> =
            Rc::new(RefCell::new(HashMap::new()));

        // Side-panel row click handler. Delegate through bridge::ActivateWorkspace
        // so clicks use the same activate_workspace path as Alt+number/Ctrl+Tab.
        // This prevents focused_pane from still pointing at the previous
        // workspace and leaking Alt+arrow focus to another workspace. The
        // dispatcher handles GtkStack visibility, active workspace state, and
        // first-leaf grab_focus in one flow.
        let bridge_for_select = bridge.clone();
        let on_select = move |id: WorkspaceId| {
            let bridge = bridge_for_select.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::ActivateWorkspace { id, ack: None })
                    .await;
            });
        };
        let bridge_for_close = bridge.clone();
        let on_close = move |id: WorkspaceId| {
            let bridge = bridge_for_close.clone();
            glib::MainContext::default().spawn_local(async move {
                let (tx, rx) = oneshot::channel();
                let _ = bridge
                    .tx
                    .send(GtkCommand::RemoveWorkspace {
                        id,
                        confirm: true,
                        ack: tx,
                    })
                    .await;
                let _ = rx.await;
            });
        };
        let initial_options = flowmux_config::options::load();
        let sidebar = Sidebar::new(
            on_select,
            on_close,
            {
                let bridge = bridge.clone();
                move || {
                    bridge.send_from_ui(GtkCommand::ShowSshDialog);
                }
            },
            bridge.clone(),
            notifications.clone(),
            activities.clone(),
            tokio_handle.clone(),
            crate::ui::usage_popover::UsagePopover::new(tokio_handle.clone()),
            initial_options.agent_bar_mode,
        );
        sidebar
            .usage
            .set_bar_enabled(initial_options.usage_bar_enabled);
        sidebar
            .usage
            .set_pins(initial_options.usage_bar_pins.clone());
        sidebar.set_agent_sort_mode(initial_options.agent_sort_mode);
        sidebar
            .usage
            .bar
            .set_font(&theme.terminal_font(&initial_options));
        let agent_bar = AgentBar::new(bridge.clone(), sidebar.tab_drag_drop_state());
        let agent_bar_attentions = Rc::new(RefCell::new(HashSet::new()));

        let pane_registry: Rc<RefCell<PaneRegistry>> =
            Rc::new(RefCell::new(PaneRegistry::default()));
        #[cfg(target_os = "macos")]
        let (sidebar, agent_bar) = {
            let (mut sidebar, mut agent_bar) = (sidebar, agent_bar);
            sidebar.set_managed_drag_registry(&pane_registry);
            agent_bar.set_managed_drag_registry(&pane_registry);
            (sidebar, agent_bar)
        };
        tracing::info!(
            zoom_percent = initial_options.zoom_percent,
            engine = ?initial_options.default_browser_engine,
            "options loaded"
        );
        let options = Rc::new(RefCell::new(initial_options));
        let (tab_drag_drop_seen, tab_drag_drop_committed) = sidebar.tab_drag_drop_state();
        let mut callbacks = pane_callbacks::PaneCallbackRouter::new(
            focused_pane.clone(),
            bridge.clone(),
            options.clone(),
            pane_registry.clone(),
            sidebar.workspace_titles(),
            tab_drag_drop_seen,
            tab_drag_drop_committed,
        )
        .into_callbacks();
        callbacks.chat_runtime = tokio_handle.clone();

        let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content_box.set_hexpand(true);
        content_box.set_vexpand(true);
        let flow_panel = crate::ui::session_flow::FlowPanel::new(&stack, bridge.clone());
        content_box.append(&flow_panel.host);
        content_box.append(&agent_bar.root);
        content_box.append(&sidebar.usage.bar.root);

        let file_browser = FileBrowserPanel::new();
        #[cfg(target_os = "macos")]
        {
            let focused_pane = focused_pane.clone();
            let pane_registry = pane_registry.clone();
            file_browser.set_keyboard_input_guard(move || {
                let Some(pane) = focused_pane.get() else {
                    return true;
                };
                let registry = pane_registry.borrow();
                let editor_has_native_focus = registry
                    .active_editor(pane)
                    .is_some_and(|editor| editor.has_native_focus());
                crate::ui::file_browser::file_browser_accepts_keyboard_input(
                    editor_has_native_focus,
                )
            });
        }
        let file_browser_for_close = file_browser.clone();
        let file_browser_active_for_close = file_browser_active.clone();
        let file_browser_source_for_close = file_browser_source_pane.clone();
        let file_browser_states_for_close = file_browser_pane_states.clone();
        file_browser.connect_close(move || {
            if let Some(pane) = file_browser_source_for_close.get() {
                file_browser_states_for_close
                    .borrow_mut()
                    .insert(pane, file_browser_for_close.pane_state());
            }
            file_browser_active_for_close.set(false);
            file_browser_for_close.hide();
        });
        let file_browser_active_for_focus = file_browser_active.clone();
        file_browser.connect_focus_changed(move |focused| {
            // file_browser_active tracks whether the browser actually holds keyboard
            // focus (not merely whether the panel is open), so Alt+arrow can tell
            // "escape the browser" from "enter the browser".
            file_browser_active_for_focus.set(focused);
        });
        let file_browser_bridge = bridge.clone();
        file_browser.connect_focus_out(move |dir| {
            let bridge = file_browser_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::FileBrowserFocusOut { dir })
                    .await;
            });
        });
        let file_browser_bridge = bridge.clone();
        file_browser.connect_escape(move || {
            let bridge = file_browser_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::FileBrowserCloseAndRestoreFocus)
                    .await;
            });
        });
        let file_browser_bridge = bridge.clone();
        let file_browser_source_for_open = file_browser_source_pane.clone();
        file_browser.connect_open_file(move |path| {
            let bridge = file_browser_bridge.clone();
            let source_pane = file_browser_source_for_open.get();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::OpenFileInEditor {
                        path,
                        source_pane,
                        line: None,
                    })
                    .await;
            });
        });

        file_browser.widget().set_vexpand(true);

        let worktree_panel = WorktreePanel::new();
        let worktree_active_for_focus = worktree_active.clone();
        worktree_panel.connect_focus_changed(move |focused| {
            worktree_active_for_focus.set(focused);
        });
        let worktree_bridge = bridge.clone();
        worktree_panel.connect_focus_out(move |dir| {
            let bridge = worktree_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::WorktreePanelFocusOut { dir })
                    .await;
            });
        });
        let worktree_bridge = bridge.clone();
        worktree_panel.connect_close(move || {
            let bridge = worktree_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::WorktreePanelCloseAndRestoreFocus)
                    .await;
            });
        });
        let worktree_bridge = bridge.clone();
        worktree_panel.connect_refresh(move || {
            let bridge = worktree_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::RefreshWorktrees).await;
            });
        });
        let worktree_bridge = bridge.clone();
        worktree_panel.connect_info(move |path| {
            let bridge = worktree_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::ShowWorktreeInfo { path }).await;
            });
        });
        let worktree_bridge = bridge.clone();
        worktree_panel.connect_remove(move |path| {
            let bridge = worktree_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::RemoveWorktree { path }).await;
            });
        });
        worktree_panel.widget().set_vexpand(true);

        let worktree_split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&content_box)
            .end_child(worktree_panel.widget())
            .resize_start_child(true)
            .resize_end_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .position(680)
            .build();

        let session_panel = crate::ui::session_panel::SessionPanel::new(bridge.clone());
        let session_split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&worktree_split)
            .end_child(&session_panel.root)
            .resize_start_child(true)
            .resize_end_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .build();
        let file_browser_split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&session_split)
            .end_child(file_browser.widget())
            .resize_start_child(true)
            .resize_end_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .position(720)
            .build();

        // Keep the resizable sidebar, but make both sides native toolbar
        // surfaces so their headers form one aligned Ubuntu/GNOME title row.
        let stored_sidebar_pos = store.sidebar_position_blocking().unwrap_or(260);
        let split = build_split_window_shell(&sidebar, &file_browser_split, stored_sidebar_pos);

        let content_overlay = gtk::Overlay::new();
        content_overlay.set_child(Some(&split));
        install_workspace_previews(&sidebar, surfaces.clone(), &stack, &content_overlay);
        let clipboard_toast = ClipboardToast::new();
        content_overlay.add_overlay(clipboard_toast.widget());

        // Restore saved window size/maximized state, otherwise default to 1280x800.
        let stored_window = store.window_layout_blocking();
        let (default_w, default_h, was_maximized) = match &stored_window {
            Some(layout) => (
                layout.width.max(320),
                layout.height.max(240),
                layout.maximized,
            ),
            None => (1280, 800, false),
        };
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(default_w)
            .default_height(default_h)
            .icon_name(crate::APP_ID)
            .title("flowmux")
            .build();
        set_window_content(&window, &content_overlay);
        if was_maximized {
            window.maximize();
        }

        register_workspace_actions(&window, &store, &bridge);

        let mut controller = Self {
            window,
            focused_pane,
            workspace_presenter: workspace_presenter::WorkspacePresenter::new(
                store,
                sidebar,
                stack,
                surfaces,
                pane_registry,
            ),
            sidebar_split: split,
            sessions: sessions::SessionPanelState::new(session_panel),
            chat_availability: Default::default(),
            chat_catalogs: Default::default(),
            new_agent_dialog: Default::default(),
            agent_destination_dialog: Default::default(),
            flow: session_flow::FlowState::new(flow_panel),
            reviews: Rc::new(RefCell::new(std::collections::HashMap::new())),
            worktrees: WorktreePanelState {
                source_pane: worktree_source_pane,
                source_directory: worktree_source_directory,
                loading: worktree_loading,
                active: worktree_active,
                generation: worktree_generation,
                repository_root: worktree_repository_root,
                removals_in_progress: worktree_removals_in_progress,
                tokio_handle: worktree_tokio_handle,
                split: worktree_split,
                panel: worktree_panel,
            },
            file_browser: FileBrowserState {
                source_pane: file_browser_source_pane,
                active: file_browser_active,
                pane_states: file_browser_pane_states,
                split: file_browser_split,
                panel: file_browser,
            },
            agent_bar: AgentBarState {
                bar: agent_bar,
                attentions: agent_bar_attentions,
                display_refresh_task: Rc::default(),
                pending_workspaces: Rc::default(),
                managed_status: Rc::default(),
            },
            pane_zoom: PaneZoomState::default(),
            agent_office: Rc::new(RefCell::new(None)),
            workspace_overview: workspace_overview::WorkspaceOverviewState::default(),
            content_overlay,
            tokio_handle: tokio_handle.clone(),
            #[cfg(target_os = "linux")]
            scope_isolation: Rc::new(RefCell::new(None)),
            #[cfg(target_os = "linux")]
            pane_scopes: Rc::new(RefCell::new(HashMap::new())),
            termination_reports: Rc::new(RefCell::new(std::collections::VecDeque::new())),
            termination_dialog: Rc::new(RefCell::new(None)),
            termination_presenting: Rc::new(Cell::new(false)),
            detached_workspaces: Rc::new(RefCell::new(HashMap::new())),
            torn_off_terminals: Rc::new(RefCell::new(HashMap::new())),
            callbacks,
            bridge,
            theme: Rc::new(RefCell::new(theme)),
            notifications: notification_coordinator::NotificationCoordinator::new(
                notifications,
                tokio_handle,
            ),
            activities,
            options,
            css_provider,
            clipboard_toast,
            focus_mru: Rc::new(RefCell::new(HashMap::new())),
            palette_mru: Rc::new(RefCell::new(std::collections::VecDeque::new())),
            agent_poll_generation: Rc::new(Cell::new(0)),
            cwd_poll_generation: Rc::new(Cell::new(0)),
            window_close: WindowCloseState::default(),
        };
        let refresh_task = controller.agent_bar.display_refresh_task.clone();
        let pending_workspaces = controller.agent_bar.pending_workspaces.clone();
        controller.window.connect_unrealize(move |_| {
            if let Some(task) = refresh_task.borrow_mut().take() {
                task.abort();
            }
            pending_workspaces.borrow_mut().clear();
        });
        controller.install_process_callbacks();
        controller.install_state_flush_on_close();
        controller.install_cwd_polling_fallback();
        controller.install_editor_session_persistence();
        controller.install_scrollback_persistence();
        controller.install_agent_process_polling();
        controller.install_agent_view_polling();
        controller.install_chat_auto_allow_watch();
        controller.report_invalid_options();
        polling::install_heap_trim();
        controller
    }

    #[cfg(test)]
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn right_tool_order_for_test(&self) -> [&'static str; 4] {
        let sidebar_view = self
            .sidebar_split
            .start_child()
            .expect("sidebar shell missing")
            .downcast::<adw::ToolbarView>()
            .expect("sidebar must use a native toolbar shell");
        let content_view = self
            .sidebar_split
            .end_child()
            .expect("content shell missing")
            .downcast::<adw::ToolbarView>()
            .expect("content must use a native toolbar shell");
        assert!(sidebar_view.content().is_some());
        assert_eq!(
            content_view.content(),
            Some(self.file_browser.split.clone().upcast())
        );
        let sessions = self
            .file_browser
            .split
            .start_child()
            .unwrap()
            .downcast::<gtk::Paned>()
            .unwrap();
        assert_eq!(
            sessions.start_child(),
            Some(self.worktrees.split.clone().upcast())
        );
        assert_eq!(
            sessions.end_child(),
            Some(self.sessions.panel.root.clone().upcast())
        );
        assert_eq!(
            self.file_browser.split.end_child(),
            Some(self.file_browser.panel.widget().clone().upcast())
        );
        assert!(self.worktrees.split.start_child().is_some());
        assert_eq!(
            self.worktrees.split.end_child(),
            Some(self.worktrees.panel.widget().clone().upcast())
        );
        ["content", "worktrees", "sessions", "files"]
    }

    /// Replace the lazily-initialized notifier cell with one shared
    /// with `DaemonHandler`. Must be called before the controller is
    /// cloned (clones capture the current `Arc`), otherwise the GUI
    /// keeps issuing `RemoveNotification` on a different
    /// `Connection::session()` than the `AddNotification` came from
    /// and gnome-shell — which keys by `(sender, app_id)` — never
    /// drops the matching entry.
    pub fn use_shared_notifier(
        &mut self,
        handle: Arc<tokio::sync::Mutex<Option<flowmux_notify::DesktopNotifier>>>,
    ) {
        self.notifications.use_shared_notifier(handle);
    }

    pub fn show_status_when_empty(&self) {
        if self
            .surfaces
            .borrow()
            .keys()
            .all(|id| self.detached_workspaces.borrow().contains_key(id))
        {
            if self.stack.child_by_name("__empty").is_none() {
                let status = adw::StatusPage::builder()
                    .icon_name("utilities-terminal-symbolic")
                    .title("flowmux")
                    .description("No workspaces yet")
                    .build();
                let drop = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::MOVE);
                let bridge = self.bridge.clone();
                let committed = self.callbacks.tab_drag_drop_committed.clone();
                let seen = self.callbacks.tab_drag_drop_seen.clone();
                drop.connect_drop(move |target, value, _, _| {
                    let Some(payload) = value.get::<String>().ok().and_then(|value| {
                        crate::ui::workspace_view::parse_tab_dnd_payload(&value).ok()
                    }) else {
                        return false;
                    };
                    seen.set(true);
                    if !crate::ui::workspace_view::external_tab_drop(target.current_drop())
                        && committed.replace(true)
                    {
                        return false;
                    }
                    bridge.send_from_ui(GtkCommand::ReturnSurfaceToMainWindow {
                        pane: payload.src_pane,
                        surface: payload.src_surface,
                    });
                    true
                });
                status.add_controller(drop);
                self.stack.add_named(&status, Some("__empty"));
            }
            self.stack.set_visible_child_name("__empty");
            self.focused_pane.set(None);
        }
    }

    pub fn render_workspace(&self, ws: &Workspace) {
        self.render_workspace_with_activation(ws, true);
    }

    fn render_workspace_with_activation(&self, ws: &Workspace, activate: bool) {
        self.sidebar.usage.set_team_workspace(
            ws.id,
            matches!(ws.location, flowmux_core::WorkspaceLocation::Team { .. }),
        );
        if activate {
            self.clear_pane_zoom();
        }
        self.upsert_workspace_sidebar(ws);
        let mut surfaces = self.surfaces.borrow_mut();
        if surfaces.contains_key(&ws.id) {
            return;
        }
        let widget = self.build_workspace_widget(ws);
        let name = ws.id.to_string();
        self.workspace_stack(ws.id).add_named(&widget, Some(&name));
        surfaces.insert(ws.id, widget);
        if activate {
            self.workspace_stack(ws.id).set_visible_child_name(&name);
        }
        drop(surfaces);
        self.refresh_workspace_solo(ws);
        if activate {
            self.workspace_sidebar(ws.id).select_workspace(ws.id);
            self.focus_first_leaf_of(ws);
        }
    }

    pub fn rerender_workspace(&self, ws: &Workspace) {
        self.sidebar.usage.set_team_workspace(
            ws.id,
            matches!(ws.location, flowmux_core::WorkspaceLocation::Team { .. }),
        );
        self.preserve_ssh_channels(ws.id);
        let name = ws.id.to_string();
        let activate =
            self.workspace_stack(ws.id).visible_child_name().as_deref() == Some(name.as_str());
        if activate {
            self.clear_pane_zoom();
        }
        self.upsert_workspace_sidebar(ws);
        {
            // Rebuild the layout around live sessions, without restarting them.
            let mut registry = self.pane_registry.borrow_mut();
            registry.detach_workspace_surfaces(ws.id);
            registry.clear_workspace(ws.id);
        }
        let new_widget = self.build_workspace_widget(ws);
        for review in self
            .reviews
            .borrow()
            .values()
            .filter(|r| r.workspace.get() == Some(ws.id))
        {
            if let Some(host) = self.pane_registry.borrow().stack_for_pane(review.pane) {
                review.attach(&host);
            }
        }
        self.discard_unused_ssh_channels(ws.id);
        self.pane_registry
            .borrow_mut()
            .discard_unused_detached_surfaces();
        let mut surfaces = self.surfaces.borrow_mut();
        if let Some(old) = surfaces.remove(&ws.id) {
            self.workspace_stack(ws.id).remove(&old);
        }
        self.workspace_stack(ws.id)
            .add_named(&new_widget, Some(&name));
        surfaces.insert(ws.id, new_widget);
        drop(surfaces);
        self.refresh_workspace_solo(ws);
        if activate {
            self.workspace_stack(ws.id).set_visible_child_name(&name);
            self.workspace_sidebar(ws.id).select_workspace(ws.id);
            self.focus_first_leaf_of(ws);
        }
    }

    /// Stamp the `flowmux-solo` class on the single pane/tab workspace's
    /// frame and clear it elsewhere. Must run after any layout change
    /// (rerender, split, close pane, add tab, close tab) so the focus
    /// border stays hidden only while the workspace is trivially small.
    fn refresh_workspace_solo(&self, ws: &Workspace) {
        let solo = solo_workspace_pane(ws);
        self.pane_registry.borrow().set_workspace_solo(ws.id, solo);
    }

    /// Shared pane registry — exposed so the keybindings module can
    /// reach into terminal widgets for copy/paste actions on the GTK
    /// main thread without going through the bridge.
    pub fn pane_registry(&self) -> Rc<RefCell<PaneRegistry>> {
        self.pane_registry.clone()
    }

    /// Toast handle used by copy actions. Exposed to keybindings so the
    /// action can remain synchronous on the GTK main thread.
    pub fn clipboard_toast(&self) -> ClipboardToast {
        self.clipboard_toast.clone()
    }

    /// AI usage menu button used by the keyboard action so the shortcut and
    /// side-panel footer button always toggle the same popover instance.
    pub fn usage_button(&self, window: &adw::ApplicationWindow) -> gtk::MenuButton {
        self.detached_workspaces
            .borrow()
            .values()
            .find(|host| host.window == *window)
            .map(|host| host.sidebar.usage_button())
            .unwrap_or_else(|| self.sidebar.usage_button())
    }

    fn editors_for_surfaces(&self, surfaces: &[SurfaceId]) -> Vec<EditorPane> {
        let registry = self.pane_registry.borrow();
        surfaces
            .iter()
            .filter_map(|surface| registry.editors.get(surface).cloned())
            .collect()
    }

    async fn confirm_dirty_surfaces(&self, surfaces: &[SurfaceId]) -> bool {
        let pending = self.reviews.borrow().iter().find_map(|(pane, review)| {
            let registry = self.pane_registry.borrow();
            (review.has_unsaved_review()
                && registry.surface_tabs.get(pane).is_some_and(|tabs| {
                    !tabs.is_empty() && tabs.iter().all(|(surface, _)| surfaces.contains(surface))
                }))
            .then(|| review.clone())
        });
        if let Some(review) = pending {
            if let Some(workspace) = review.workspace.get() {
                self.activate_workspace(workspace).await;
            }
            if let Some(host) = self.pane_registry.borrow().stack_for_pane(review.pane) {
                review.attach(&host);
            }
            review.present();
            review.delivery_message("Save or cancel your comment before closing this pane.");
            return false;
        }
        let parent = {
            let registry = self.pane_registry.borrow();
            let windows = self.detached_workspaces.borrow();
            surfaces
                .iter()
                .find_map(|surface| {
                    windows
                        .get(registry.surface_workspace.get(surface)?)
                        .map(|host| host.window.clone())
                })
                .unwrap_or_else(|| self.window.clone())
        };
        confirm_dirty_editor_close(&parent, self.editors_for_surfaces(surfaces)).await
    }

    /// Failed startup must not look like an ordinary, persisted session.
    /// The original state stays untouched until the user repairs it.
    pub fn show_session_save_error(&self, error: &str) {
        *self.window_close.session_save_error.borrow_mut() = Some(error.to_string());
        let banner = adw::Banner::new("Session saving is unavailable. Workspace and layout changes will be lost when this window closes.");
        banner.set_widget_name("flowmux-session-save-warning");
        banner.set_button_label(Some("Details"));
        banner.set_revealed(true);
        let window = self.window.downgrade();
        let message = format!("Flowmux could not open the saved session. Your existing session file has been left unchanged.\n\nThis window cannot save workspace or layout changes. Files saved in the editor are unaffected.\n\n{error}");
        banner.connect_button_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                let message = message.clone();
                glib::spawn_future_local(async move {
                    show_error_dialog(&window, "Session saving unavailable", &message).await;
                });
            }
        });
        if let Some(view) = self
            .sidebar_split
            .end_child()
            .and_then(|child| child.downcast::<adw::ToolbarView>().ok())
        {
            view.add_top_bar(&banner);
        }
    }

    fn install_state_flush_on_close(&self) {
        let controller = self.clone();
        self.window.connect_close_request(move |_| {
            if controller.window_close.prompting.replace(true) {
                return glib::Propagation::Stop;
            }
            let pending = controller.clone();
            glib::spawn_future_local(async move {
                // Use the mutation lane so no later command can change the
                // workspace while the final save waits for disk I/O.
                if pending
                    .bridge
                    .tx
                    .send(GtkCommand::CloseWindow)
                    .await
                    .is_err()
                {
                    // A window can outlive its command receiver during teardown.
                    pending.close_window().await;
                }
            });
            glib::Propagation::Stop
        });
    }

    async fn close_window(&self) {
        let session_save_error = self.window_close.session_save_error.borrow().clone();
        if let Some(error) = session_save_error {
            let dialog = adw::AlertDialog::new(
                Some("Close without saving the session?"),
                Some(&format!("Session saving is unavailable. Workspace and layout changes in this window will be lost. Your existing session file will remain unchanged.\n\n{error}")),
            );
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("close", "Close Without Saving Session");
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
            let _native_view_suspend =
                crate::ui::browser_pane::suspend_native_browser_views_for_window(
                    self.window.upcast_ref(),
                );
            if dialog.choose_future(&self.window).await != "close" {
                self.window_close.prompting.set(false);
                return;
            }
        }
        // Asked first and acted on last, so a close cancelled further down stops nothing.
        let Some(agents_to_stop) = self.confirm_close_with_agents(&self.window).await else {
            self.window_close.prompting.set(false);
            return;
        };
        let pending_review = self
            .reviews
            .borrow()
            .values()
            .find(|r| r.has_unsaved_review())
            .cloned();
        if let Some(review) = pending_review {
            if let Some(workspace) = review.workspace.get() {
                self.activate_workspace(workspace).await;
            }
            if let Some(host) = self.pane_registry.borrow().stack_for_pane(review.pane) {
                review.attach(&host);
            }
            review.present();
            review.focus_comment();
            review.status.set_text("Save or clear your review draft before closing Flowmux. If a save is running, wait for it to finish.");
            self.window_close.prompting.set(false);
            return;
        }
        let closing_workspaces: Vec<_> = self
            .surfaces
            .borrow()
            .keys()
            .copied()
            .filter(|id| !self.detached_workspaces.borrow().contains_key(id))
            .collect();
        let closing_surfaces: Vec<_> = closing_workspaces
            .iter()
            .flat_map(|id| self.pane_registry.borrow().surface_ids_in_workspace(*id))
            .collect();
        let editors = self.editors_for_surfaces(&closing_surfaces);
        if !confirm_dirty_editor_close(&self.window, editors).await {
            self.window_close.prompting.set(false);
            return;
        }
        self.flush_terminal_cwds_blocking();
        self.flush_terminal_scrollback_blocking();
        self.flush_editor_sessions_blocking();
        self.flush_layout_blocking();
        self.window.set_sensitive(false);
        let store = self.store.clone();
        let saved = gtk::gio::spawn_blocking(move || store.save_now_blocking())
            .await
            .unwrap_or_else(|_| {
                Err(flowmux_state::StateError::Io(std::io::Error::other(
                    "state persistence worker panicked",
                )))
            });
        // A save that keeps failing, such as one refused by a newer Flowmux's session file,
        // must not hold the window open for good once the user chose to stop its agents.
        let unsaved = saved.is_err();
        if let Err(error) = saved {
            tracing::warn!(%error, "state save on close failed");
            self.window.set_sensitive(true);
            let close = if agents_to_stop.is_empty() {
                show_error_dialog(
                    &self.window,
                    "Could not save session",
                    &format!("The window has been kept open. Resolve the save error and close it again to retry.\n\n{error}"),
                )
                .await;
                false
            } else {
                let dialog = managed_agent_control::close_unsaved_with_agents_dialog(
                    agents_to_stop.len(),
                    &error,
                );
                let _native_view_suspend =
                    crate::ui::browser_pane::suspend_native_browser_views_for_window(
                        self.window.upcast_ref(),
                    );
                dialog.choose_future(&self.window).await == "close"
            };
            if !close {
                self.window_close.prompting.set(false);
                return;
            }
            self.window.set_sensitive(false);
        }
        if !agents_to_stop.agents.is_empty() {
            if let Err(error) = self.stop_viewed_agents(agents_to_stop.agents).await {
                self.window.set_sensitive(true);
                // Retrying could not save either, so the unsaved close goes on.
                let next = if unsaved {
                    "The window closes anyway; check Agents in another Flowmux window."
                } else {
                    "Check Agents before retrying."
                };
                show_error_dialog(
                    &self.window,
                    "Could not confirm agent shutdown",
                    &format!("{error:#}. {next}"),
                )
                .await;
                if !unsaved {
                    self.window_close.prompting.set(false);
                    return;
                }
            }
        }
        for chat in agents_to_stop.chats {
            chat.stop_for_window_close().await;
        }
        self.window_close.approved.set(true);
        self.pane_registry.borrow_mut().ssh.clear();
        // Stop loads before destruction; navigating to about:blank would start
        // another load that immediately gets cancelled during teardown.
        for surface in &closing_surfaces {
            if let Some(browser) = self.pane_registry.borrow().browsers.get(surface) {
                browser.stop_loading();
            }
        }
        let editors = self.editors_for_surfaces(&closing_surfaces);
        for editor in editors {
            editor.prepare_for_close();
        }
        if !self.detached_workspaces.borrow().is_empty() {
            for id in closing_workspaces {
                self.pane_registry.borrow_mut().clear_workspace(id);
                if let Some(widget) = self.surfaces.borrow_mut().remove(&id) {
                    self.stack.remove(&widget);
                }
                self.sidebar.remove(id);
            }
        }
        let window = self.window.clone();
        // Let native WebViews unrealize before the window is destroyed.
        glib::idle_add_local_once(move || {
            glib::idle_add_local_once(move || {
                tracing::debug!("destroying saved window");
                window.destroy();
                tracing::debug!("saved window destroyed");
            });
        });
    }

    /// Recompute the window title as "flowmux - {focused tab name}".
    /// Fall back to "flowmux" when no pane is focused or the focused pane has no
    /// active surface.
    async fn refresh_window_title(&self) {
        if self.workspace_overview.is_active() {
            self.window.set_title(Some(WORKSPACE_OVERVIEW_WINDOW_TITLE));
            return;
        }
        let focused = self.focused_pane.get();
        let title = match focused {
            None => None,
            Some(pane) => {
                let active = self.pane_registry.borrow().active_surface(pane);
                match active {
                    Some(surface) => self.store.window_title_for_surface(pane, surface).await,
                    None => None,
                }
            }
        };
        let next = match title.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => format!("flowmux - {t}"),
            _ => "flowmux".to_string(),
        };
        tracing::debug!(
            focused = ?focused,
            label = ?title,
            next = %next,
            "refresh_window_title"
        );
        let host = focused
            .and_then(|pane| self.pane_registry.borrow().workspace_of_pane(pane))
            .and_then(|workspace| {
                self.detached_workspaces
                    .borrow()
                    .get(&workspace)
                    .map(|host| host.window.clone())
            })
            .unwrap_or_else(|| self.window.clone());
        host.set_title(Some(&next));
    }

    fn live_surface_copy_text(&self, surface: SurfaceId) -> Option<CopyableText> {
        let registry = self.pane_registry.borrow();
        if let Some(term) = registry.terminals.get(&surface) {
            return term.current_dir().map(CopyableText::live_path);
        }
        if let Some(editor) = registry.editors.get(&surface) {
            return Some(CopyableText::live_path(
                editor.workspace_root().to_path_buf(),
            ));
        }
        if let Some(chat) = registry.chats.get(&surface) {
            return Some(CopyableText::live_path(chat.cwd().to_path_buf()));
        }
        registry
            .browsers
            .get(&surface)
            .and_then(|browser| CopyableText::url(browser.current_url()))
    }

    async fn stored_surface_copy_text(
        &self,
        pane: PaneId,
        surface: SurfaceId,
    ) -> Option<CopyableText> {
        let ws_id = self.pane_registry.borrow().workspace_of_pane(pane)?;
        let ws = self.store.get_workspace(ws_id).await?;
        stored_surface_copy_text_from_workspace(&ws, pane, surface)
    }

    async fn copyable_surface_text(
        &self,
        pane: PaneId,
        surface: SurfaceId,
    ) -> Option<CopyableText> {
        if let Some(text) = self.live_surface_copy_text(surface) {
            if let Some(cwd) = text.live_terminal_cwd.clone() {
                if let Some(ws_id) = self.update_terminal_cwd(pane, surface, cwd).await {
                    self.refresh_window_title().await;
                    self.sync_workspace_label(ws_id).await;
                    self.refresh_file_browser_from_focus().await;
                }
            }
            return Some(text);
        }

        self.stored_surface_copy_text(pane, surface).await
    }

    async fn focus_direction_from_command(&self, from: Option<PaneId>, dir: FocusDir) {
        if !self.focus_direction_now(from, dir) {
            self.focus_first_leaf_of_active_workspace().await;
        }
    }

    pub(crate) fn focus_direction_now(&self, from: Option<PaneId>, dir: FocusDir) -> bool {
        self.clear_pane_zoom();
        if self.file_browser.active.get()
            && self.file_browser.source_pane.get().is_some()
            && (from.is_none() || from == self.file_browser.source_pane.get())
        {
            self.focus_out_of_file_browser(dir);
            return true;
        }

        if self.worktrees.active.get()
            && self.worktrees.source_pane.get().is_some()
            && (from.is_none() || from == self.worktrees.source_pane.get())
        {
            self.focus_out_of_worktree_panel(dir);
            return true;
        }

        let Some(pane) = from else { return false };
        self.focus_direction_or_right_tools(pane, dir);
        true
    }

    async fn sync_workspace_label(&self, ws_id: WorkspaceId) {
        self.update_workspace_label(ws_id).await;
        self.refresh_agent_displays().await;
    }

    async fn update_workspace_label(&self, ws_id: WorkspaceId) {
        let Some(mut ws) = self.store.get_workspace_without_scrollback(ws_id).await else {
            return;
        };

        // Determine the ws.name update candidate from the MRU head's active surface.
        let mru: Vec<PaneId> = self
            .focus_mru
            .borrow()
            .get(&ws_id)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default();
        // If MRU is empty, fall back to the workspace's first leaf. This happens
        // during initial render before anything has focus.
        let head_pane = mru.first().copied().or_else(|| {
            ws.surfaces
                .first()
                .and_then(|s| s.root_pane.first_leaf_id())
        });

        if let Some(head_pane) = head_pane {
            if let Some(new_name) = focused_surface_full_title(&ws, head_pane) {
                if ws.name != new_name {
                    self.store.set_workspace_name(ws_id, new_name.clone()).await;
                    ws.name = new_name;
                }
            }
        }

        self.overlay_sidebar_presence(&mut ws);
        let attention = ws.agent_attention_rollup();
        self.sidebar.set_agent_status(ws.id, attention);
        let details = workspace_row_details(&ws, &mru);
        if let Some(host) = self.detached_workspaces.borrow().get(&ws.id) {
            host.sidebar.set_agent_status(ws.id, attention);
            host.sidebar.upsert_with_details(&ws, details.clone());
        }
        self.sidebar.upsert_with_details(&ws, details);
        self.sidebar.set_workspace_visible(
            ws.id,
            !self.detached_workspaces.borrow().contains_key(&ws.id),
        );
    }

    /// Handle a pane focus event, update MRU, and sync label/subtitles. Focusing
    /// the same pane again moves it to the MRU head, though the label itself may
    /// not change because set_workspace_name is idempotent.
    /// The most recently focused pane of `id` that is still rendered there.
    fn remembered_pane(&self, id: WorkspaceId) -> Option<PaneId> {
        let registry = self.pane_registry.borrow();
        self.focus_mru.borrow().get(&id).and_then(|panes| {
            panes
                .iter()
                .copied()
                .find(|pane| registry.workspace_of_pane(*pane) == Some(id))
        })
    }

    /// Record `pane` as its workspace's most recently focused pane so the next
    /// activation of that workspace lands on it.
    fn remember_pane_focus(&self, ws_id: WorkspaceId, pane: PaneId) {
        let mut mru = self.focus_mru.borrow_mut();
        let queue = mru.entry(ws_id).or_default();
        queue.retain(|p| *p != pane);
        queue.push_front(pane);
        while queue.len() > 3 {
            queue.pop_back();
        }
    }

    async fn on_pane_focused(&self, pane: PaneId) {
        let Some(ws_id) = self.store.workspace_for_pane(pane).await else {
            return;
        };
        // Callbacks update focus synchronously; older queued notifications must not replace it.
        if self.focused_pane.get() != Some(pane) {
            return;
        }
        self.focused_pane.set(Some(pane));
        self.pane_registry.borrow().mark_focused_pane(pane);
        self.remember_pane_focus(ws_id, pane);
        self.sync_workspace_label(ws_id).await;
        let active_surface = self.pane_registry.borrow().active_surface(pane);
        self.acknowledge_source_notifications(Some(ws_id), Some(pane), active_surface);
        if let Some(surface) = active_surface {
            self.refresh_agent_screen_status(surface, None).await;
        }
    }

    /// Called right before exit. Record window size, maximized state, sidebar
    /// divider, and every split paned ratio in the store so the next launch can
    /// restore the same layout.
    fn flush_layout_blocking(&self) {
        // Window size. While maximized, default_size keeps the size from before
        // maximizing, which is the natural expanded size for next launch.
        let (w, h) = self.window.default_size();
        let layout = flowmux_state::WindowLayout {
            width: w,
            height: h,
            maximized: self.window.is_maximized(),
        };
        self.store.set_window_layout_blocking(layout);

        // Side-panel divider position.
        let pos = self.sidebar_split.position();
        if pos > 0 {
            self.store.set_sidebar_position_blocking(pos);
        }

        // All pane split ratios.
        let ratios = self.pane_registry.borrow().split_ratios();
        for (split_id, ratio) in ratios {
            self.store.set_pane_split_ratio_blocking(split_id, ratio);
        }
    }

    /// Drop the workspace's stack page entirely (used when its last
    /// surface is closed).
    pub fn drop_workspace(&self, id: WorkspaceId) {
        self.sidebar.usage.set_team_workspace(id, false);
        let (closing_surfaces, closing_panes) = {
            let registry = self.pane_registry.borrow();
            (
                registry.surface_ids_in_workspace(id),
                registry.pane_ids_in_workspace(id).collect::<Vec<_>>(),
            )
        };
        self.forget_closed_surfaces_ui_state(&closing_surfaces);
        self.forget_closed_pane_ui_state(&closing_panes);
        self.focus_mru.borrow_mut().remove(&id);
        let dropping_zoomed_workspace = self
            .pane_zoom
            .active
            .borrow()
            .as_ref()
            .is_some_and(|zoom| zoom.workspace == id);
        if dropping_zoomed_workspace {
            self.clear_pane_zoom();
        }
        self.sidebar.remove(id);
        self.pane_registry.borrow_mut().ssh.remove(&id);
        self.pane_registry.borrow_mut().clear_workspace(id);
        let mut surfaces = self.surfaces.borrow_mut();
        if let Some(old) = surfaces.remove(&id) {
            self.workspace_stack(id).remove(&old);
        }
        drop(surfaces);
        let detached = self.detached_workspaces.borrow_mut().remove(&id);
        self.refresh_detached_terminals();
        if let Some(host) = detached {
            host.sidebar.remove(id);
            if !self
                .detached_workspaces
                .borrow()
                .values()
                .any(|other| other.window == host.window)
            {
                host.window.destroy();
            }
        }
    }

    /// Closing a terminal tab ends its shell in the Host right away, as closing any terminal does,
    /// instead of after the grace that covers a tab being rebuilt or moved. The Host keeps a
    /// shell that runs an agent or that another tab shows. A closing chat tab's agent ends too:
    /// now when no turn runs, or once the running turn ends.
    pub(super) fn close_hosted_shells(&self, surfaces: &[SurfaceId]) {
        let shells: Vec<_> = {
            let registry = self.pane_registry.borrow();
            let mut chats = false;
            for chat in surfaces
                .iter()
                .filter_map(|surface| registry.chats.get(surface))
            {
                chat.end_with_tab();
                chats = true;
            }
            if chats {
                self.refresh_chat_marks_soon();
            }
            surfaces
                .iter()
                .filter_map(|surface| {
                    let terminal = registry.terminals.get(surface)?;
                    let connection = terminal.agent_connection.borrow();
                    let connection = connection.as_ref().filter(|connection| connection.shell)?;
                    Some((connection.binding, *surface))
                })
                .collect()
        };
        let Some(handle) = self.tokio_handle.clone().filter(|_| !shells.is_empty()) else {
            return;
        };
        let socket = flowmux_config::paths::agent_host_socket();
        handle.spawn(async move {
            for (binding, surface) in shells {
                let closed = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    flowmux_ipc::agent_host::HostClient::connect(
                        &socket,
                        flowmux_ipc::agent_host::ClientRole::Relay,
                    )
                    .await?
                    .call(flowmux_ipc::agent_host::HostRequest::CloseTerminal {
                        instance: binding.instance,
                        epoch: binding.epoch,
                        surface,
                    })
                    .await
                })
                .await;
                if !matches!(closed, Ok(Ok(_))) {
                    tracing::debug!("the Host ends a closed tab's shell after its grace");
                }
            }
        });
    }

    /// Remove controller-side caches whose keys belong to panes that no longer
    /// exist. These maps outlive individual workspace widgets, so relying on
    /// GTK teardown alone would retain file-tree paths and stale MRU ids.
    fn forget_closed_pane_ui_state(&self, panes: &[PaneId]) {
        for pane in panes {
            if let Some(review) = self.reviews.borrow_mut().remove(pane) {
                review.detach();
            }
        }
        if panes.is_empty() {
            return;
        }
        self.file_browser
            .pane_states
            .borrow_mut()
            .retain(|pane, _| !panes.contains(pane));
        if self
            .file_browser
            .source_pane
            .get()
            .is_some_and(|pane| panes.contains(&pane))
        {
            self.file_browser.source_pane.set(None);
            self.file_browser.active.set(false);
            self.file_browser.panel.hide();
        }
        self.focus_mru.borrow_mut().retain(|_, queue| {
            queue.retain(|pane| !panes.contains(pane));
            !queue.is_empty()
        });
    }

    fn forget_closed_surfaces_ui_state(&self, surfaces: &[SurfaceId]) {
        self.termination_reports
            .borrow_mut()
            .retain(|report| !surfaces.contains(&report.surface));
        let dialog = self
            .termination_dialog
            .borrow()
            .as_ref()
            .filter(|(surface, _)| surfaces.contains(surface))
            .map(|(_, dialog)| dialog.clone());
        if let Some(dialog) = dialog {
            dialog.close();
        }
        forget_saved_agent_sessions(surfaces);
        self.activities.forget_surfaces(surfaces);
        self.agent_bar
            .attentions
            .borrow_mut()
            .retain(|surface| !surfaces.contains(surface));
    }

    /// A close cancelled after the workspace question forgets what was chosen for its chats.
    pub(super) fn forget_chat_close_choices(&self, surfaces: &[SurfaceId]) {
        let registry = self.pane_registry.borrow();
        for chat in surfaces
            .iter()
            .filter_map(|surface| registry.chats.get(surface))
        {
            chat.choose_on_close(None);
        }
    }

    /// Confirm workspace teardown; callers can skip this for programmatic removal.
    async fn confirm_close_workspace(&self, id: WorkspaceId) -> bool {
        let title = match self.store.get_workspace(id).await {
            Some(ws) => ws.display_title().to_string(),
            None => return true, // Already gone — nothing to confirm.
        };
        // Closing only detaches a Host agent, so its tabs' agents are asked about as one tab's is.
        let surfaces = self.pane_registry.borrow().surface_ids_in_workspace(id);
        // Its chats' agents run in the Host too and can keep running as their tabs close.
        let chats: Vec<_> = {
            let registry = self.pane_registry.borrow();
            surfaces
                .iter()
                .filter_map(|surface| registry.chats.get(surface))
                .filter(|chat| chat.runs())
                .cloned()
                .collect()
        };
        let mut agents = Vec::new();
        let mut host_snapshot = None;
        for surface in surfaces {
            let pane = self.pane_registry.borrow().pane_for_surface(surface);
            if let Some(pane) = pane {
                if let Some(binding) = self
                    .surface_agent_execution(pane, surface, &mut host_snapshot)
                    .await
                {
                    if !agents.contains(&binding) {
                        agents.push(binding);
                    }
                }
            }
        }
        let window = self.workspace_window(id);
        if !agents.is_empty() || !chats.is_empty() {
            return self
                .confirm_close_workspace_agents(&window, &title, &agents, &chats)
                .await;
        }
        let dialog = adw::AlertDialog::new(
            Some("Close workspace?"),
            Some(&format!("This will close “{title}” and stop its tabs.")),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("close", "Close");
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);

        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let tx_cell: Rc<Cell<Option<tokio::sync::oneshot::Sender<bool>>>> =
            Rc::new(Cell::new(Some(tx)));
        let tx_for_resp = tx_cell.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if let Some(tx) = tx_for_resp.take() {
                let _ = tx.send(response == "close");
            }
        });
        let _native_browser_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        dialog.present(Some(&window));
        rx.await.unwrap_or(false)
    }

    /// Show a single modal confirmation before closing every open
    /// workspace via the sidebar's "Close all tabs" item. Resolves to
    /// `true` if the user confirms, `false` on cancel or when there is
    /// nothing to close.
    async fn confirm_close_all_workspaces(&self) -> bool {
        let count = self.store.list_workspaces().await.len();
        if count == 0 {
            return false;
        }
        let dialog = adw::AlertDialog::new(
            Some("Close all tabs?"),
            Some(&format!(
                "This will close all {count} workspaces and stop their tabs."
            )),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("close", "Close all");
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);

        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let tx_cell: Rc<Cell<Option<tokio::sync::oneshot::Sender<bool>>>> =
            Rc::new(Cell::new(Some(tx)));
        let tx_for_resp = tx_cell.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if let Some(tx) = tx_for_resp.take() {
                let _ = tx.send(response == "close");
            }
        });
        let _native_browser_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(
                self.window.upcast_ref(),
            );
        dialog.present(Some(&self.window));
        rx.await.unwrap_or(false)
    }

    async fn activate_active_or_show_empty(&self) {
        self.show_status_when_empty();
        if let Some(id) = self.store.active_or_first().await {
            if self.surfaces.borrow().contains_key(&id) {
                self.activate_workspace(id).await;
                return;
            }
        }
        self.show_status_when_empty();
        self.refresh_agent_displays().await;
    }

    /// Shared by IPC, notifications, agent-bar actions and output search.
    /// Applies the tab before callers schedule focus; persistence is deferred.
    async fn activate_surface_now(&self, pane: PaneId, surface: SurfaceId) -> Result<(), String> {
        let ws_id = self
            .workspace_presenter
            .activate_surface(pane, surface)
            .await?;
        self.refresh_window_title().await;
        self.sync_workspace_agent_status_from_store(ws_id).await;
        self.refresh_agent_screen_status(surface, None).await;
        self.refresh_file_browser_from_focus().await;
        Ok(())
    }

    fn pane_window_active(&self, pane: PaneId) -> bool {
        // A detached tab belongs to this controller but has its own active window.
        self.pane_registry
            .borrow()
            .stack_for_pane(pane)
            .filter(|stack| stack.is_mapped() && stack.visible_child_name().is_some())
            .and_then(|stack| stack.root())
            .and_downcast::<gtk::Window>()
            .is_some_and(|window| window.is_active())
    }

    /// True when the GUI is the foreground window AND the user is
    /// currently looking at exactly the pane+surface that the
    /// notification came from. Used to suppress redundant toasts /
    /// bell-popover entries (cmux's
    /// `shouldSuppressExternalDelivery`).
    fn is_source_focused(
        &self,
        source_pane: Option<PaneId>,
        source_surface: Option<SurfaceId>,
    ) -> bool {
        if self.agent_office.borrow().is_some() {
            return false;
        }
        let Some(pane) = source_pane else {
            return false;
        };
        if !self.pane_window_active(pane) {
            return false;
        }
        if self.focused_pane.get() != Some(pane) {
            return false;
        }
        match source_surface {
            // Notification carries no surface — same-pane is enough.
            None => true,
            // Compare to the currently active surface inside the pane;
            // a non-active tab still gets a notification.
            Some(s) => self.pane_registry.borrow().active_surface(pane) == Some(s),
        }
    }

    fn is_agent_surface_visible(&self, surface: SurfaceId) -> bool {
        if self.agent_office.borrow().is_some() {
            return false;
        }
        let focused_pane = self.focused_pane.get();
        let active_surface =
            focused_pane.and_then(|pane| self.pane_registry.borrow().active_surface(pane));
        let source_pane = self.pane_registry.borrow().pane_for_surface(surface);
        agent_surface_is_visible(
            source_pane.is_some_and(|pane| self.pane_window_active(pane)),
            focused_pane,
            source_pane,
            active_surface,
            surface,
        )
    }

    /// Focus mapped panes immediately so the next key reaches the selected pane.
    /// Otherwise defer until workspace activation has swapped the stack child.
    /// No-op when `pane` is unknown to the registry —
    /// e.g. when the source workspace was closed between the
    /// notification firing and the user clicking it.
    fn focus_pane(&self, pane: PaneId) {
        let registry = self.pane_registry.clone();
        if registry.borrow().pane_frame(pane).is_none() {
            tracing::debug!(%pane, "focus_pane: pane is not registered");
            return;
        }
        // Keep pane-local shortcuts and the focus border in sync even if the
        // backend widget does not emit a focus-enter event after a drag split.
        self.focused_pane.set(Some(pane));
        registry.borrow().mark_focused_pane(pane);
        let bridge = self.bridge.clone();
        glib::MainContext::default().spawn_local(async move {
            let _ = bridge.tx.send(GtkCommand::PaneFocused { pane }).await;
            let _ = bridge.tx.send(GtkCommand::RefreshWindowTitle).await;
        });
        if let Some(review) = self
            .reviews
            .borrow()
            .get(&pane)
            // GtkStack keeps the outgoing page mapped during a transition.
            // Focusing that page can steal focus back from the terminal.
            .filter(|r| r.root_widget.is_mapped() && r.is_presented())
        {
            review.focus();
        } else {
            grab_registered_pane_focus(registry, self.focused_pane.clone(), pane);
        }
    }

    /// The IPC handler validates `ratio` before dispatching here.
    async fn resize_pane_ratio(&self, pane: PaneId, ratio: f32) -> Result<(), String> {
        let split_id = self
            .store
            .resize_split(pane, ratio)
            .await
            .ok_or_else(|| format!("pane not found: {pane}"))?;
        let _ = self
            .pane_registry
            .borrow()
            .apply_split_ratio(split_id, ratio);
        Ok(())
    }

    /// Find the first leaf in this workspace's first surface and
    /// grab keyboard focus on it. Deferred to the next idle so the
    /// widget tree is realized first.
    fn focus_first_leaf_of(&self, ws: &Workspace) {
        let leaf = ws
            .surfaces
            .first()
            .and_then(|s| s.root_pane.first_leaf_id());
        let Some(leaf_id) = leaf else { return };
        self.focus_pane(leaf_id);
    }

    /// Focus the active workspace's first leaf pane. Used as a fallback when the
    /// user has only clicked a workspace in the side panel, focused_pane is None,
    /// and any Alt+arrow direction is pressed.
    async fn focus_first_leaf_of_active_workspace(&self) {
        let Some(active) = self.store.active_or_first().await else {
            return;
        };
        if let Some(ws) = self.store.get_workspace(active).await {
            self.focus_first_leaf_of(&ws);
        }
    }

    fn build_workspace_widget(&self, ws: &Workspace) -> gtk::Widget {
        if ws.ssh_config().is_some() {
            self.ensure_ssh_runtime(ws);
        }
        let content = match ws.surfaces.first() {
            Some(s) => build_surface(
                ws.id,
                s,
                &self.callbacks,
                self.pane_registry.clone(),
                self.current_theme(),
            ),
            None => gtk::Label::new(Some("(empty workspace)")).upcast(),
        };
        if ws.ssh_config().is_some() {
            self.wrap_ssh_workspace(ws, content)
        } else {
            content
        }
    }

    /// True when `cmd` acts on a pane outside the visible workspace. Such
    /// commands come from agents (`browser open`, `split`, `focus-tab`) or
    /// background events (a shell exiting) and must not dismiss the overview,
    /// close the agent office or unzoom the pane the user is looking at.
    fn command_targets_background_pane(&self, cmd: &GtkCommand) -> bool {
        let pane = match cmd {
            GtkCommand::OpenManagedAgent {
                pane: Some(pane), ..
            } => *pane,
            GtkCommand::BrowserOpenSplit {
                target_pane: Some(pane),
                ..
            }
            | GtkCommand::OpenUrlInBrowserTab { pane, .. }
            | GtkCommand::OpenBrowserPopup { pane, .. }
            | GtkCommand::SplitPane { pane, .. }
            | GtkCommand::TeamSpawn { pane, .. }
            | GtkCommand::NewSurface { pane }
            | GtkCommand::OpenAgentView { pane, .. }
            | GtkCommand::NewChatSurface { pane }
            | GtkCommand::RestartChat { pane, .. }
            | GtkCommand::NewBrowserSurface { pane }
            | GtkCommand::OpenTig { pane }
            | GtkCommand::ActivateSurface { pane, .. }
            | GtkCommand::CloseSurface { pane, .. }
            | GtkCommand::CloseSurfaceButton { pane, .. }
            | GtkCommand::CloseMovedAgentView { pane, .. }
            | GtkCommand::ConfirmCloseSurface { pane, .. }
            | GtkCommand::CloseTerminatedSurface { pane, .. }
            | GtkCommand::RenameSurface { pane, .. }
            | GtkCommand::ResizePane { pane, .. }
            | GtkCommand::FocusPane { pane, .. } => *pane,
            _ => return false,
        };
        !self.pane_in_visible_workspace(pane)
    }

    pub async fn dispatch(&self, cmd: GtkCommand) {
        let cmd = match cmd {
            GtkCommand::CommitAgentViewReady {
                surface,
                token,
                key,
                sequence,
                relay_pid,
                relay_start,
                ack,
            } => {
                let _ = ack.send(
                    self.commit_agent_view_ready(
                        surface,
                        token,
                        key,
                        sequence,
                        relay_pid,
                        relay_start,
                    )
                    .await,
                );
                return;
            }
            command @ GtkCommand::CloseMovedAgentView {
                pane,
                surface,
                owner,
                terminal_generation,
            } => {
                let owns_old_view = self
                    .pane_registry
                    .borrow()
                    .terminals
                    .get(&surface)
                    .is_some_and(|terminal| {
                        let terminal_pid =
                            terminal.pid.get().and_then(|pid| u32::try_from(pid).ok());
                        let elsewhere = self
                            .bridge
                            .agent_registry
                            .borrow()
                            .agents
                            .iter()
                            .find(|agent| {
                                agent.instance == owner.key.instance
                                    && agent.epoch == owner.key.epoch
                            })
                            .is_some_and(|agent| {
                                crate::ui::agent_connection::shown_elsewhere(terminal_pid, agent)
                            });
                        terminal.id() == pane
                            && terminal.program_status_generation == terminal_generation
                            && terminal.agent_connection.borrow().as_ref().is_some_and(
                                |connection| connection.superseded_by(surface, owner, elsewhere),
                            )
                    });
                let superseded = {
                    let snapshot = self.bridge.agent_registry.borrow();
                    snapshot.available
                        && snapshot.agents.iter().any(|agent| {
                            agent.instance == owner.key.instance
                                && agent.epoch == owner.key.epoch
                                && agent.view_owner == Some(owner)
                        })
                };
                if !owns_old_view
                    || !superseded
                    || self.store.surface_host_binding(pane, surface).await
                        != Some(flowmux_core::AgentViewBinding {
                            instance: owner.key.instance,
                            epoch: owner.key.epoch,
                        })
                {
                    return;
                }
                command
            }
            GtkCommand::CheckAgentView { context, ack } => {
                let _ = ack.send(self.agent_context_is_current(&context).await);
                return;
            }
            GtkCommand::InAgentView {
                context,
                command,
                rejected,
            } => {
                if !self.agent_context_is_current(&context).await {
                    rejected.store(true, std::sync::atomic::Ordering::Release);
                    return;
                }
                *command
            }
            command => command,
        };
        let office_data_change = matches!(
            &cmd,
            GtkCommand::CreateWorkspace { .. }
                | GtkCommand::WorkspaceCreated { .. }
                | GtkCommand::NewWorkspace { .. }
                | GtkCommand::RemoveWorkspace { .. }
                | GtkCommand::CloseDetachedWindow { .. }
                | GtkCommand::RemoveAllWorkspaces { .. }
                | GtkCommand::RenameWorkspace { .. }
                | GtkCommand::SetWorkspaceColor { .. }
                | GtkCommand::ReorderWorkspace { .. }
                | GtkCommand::SplitPane { .. }
                | GtkCommand::TeamSpawn { .. }
                | GtkCommand::CreateSurface { .. }
                | GtkCommand::OpenAgentView { .. }
                | GtkCommand::NewSurface { .. }
                | GtkCommand::CloseSurface { .. }
                | GtkCommand::CloseSurfaceButton { .. }
                | GtkCommand::CloseMovedAgentView { .. }
                | GtkCommand::ConfirmCloseSurface { .. }
                | GtkCommand::CloseTerminatedSurface { .. }
                | GtkCommand::RenameSurface { .. }
                | GtkCommand::TerminalCwdChanged { .. }
                | GtkCommand::TerminalTitleChanged { .. }
                | GtkCommand::SshCwd { .. }
        );
        // Agent work and background events aimed at a pane in another
        // workspace must not disturb what the user is looking at.
        let background_target = self.command_targets_background_pane(&cmd);
        if !matches!(&cmd, GtkCommand::ToggleAgentOffice)
            && !office_data_change
            && !background_target
            && (command_dismisses_workspace_overview(&cmd)
                || matches!(
                    &cmd,
                    GtkCommand::ToggleWorkspaceOverview | GtkCommand::CloseWindow
                ))
        {
            self.close_agent_office();
        }
        if self.workspace_overview.is_active()
            && !background_target
            && command_dismisses_workspace_overview(&cmd)
        {
            self.dismiss_workspace_overview_immediately();
        }
        if !background_target
            && matches!(
                &cmd,
                GtkCommand::BrowserOpenSplit { .. } | GtkCommand::OpenUrlInBrowserTab { .. }
            )
        {
            self.clear_pane_zoom();
        }
        match cmd {
            GtkCommand::InAgentView { .. }
            | GtkCommand::CheckAgentView { .. }
            | GtkCommand::CommitAgentViewReady { .. } => {
                unreachable!("agent guard was unwrapped before dispatch")
            }
            GtkCommand::SshCwd {
                workspace,
                generation,
                instance,
                pane,
                surface,
                cwd,
            } => {
                self.update_ssh_cwd(workspace, generation, instance, pane, surface, cwd)
                    .await
            }
            GtkCommand::ShowSshDialog => self.show_ssh_dialog(),
            GtkCommand::Ssh { request, ack } => {
                let _ = ack.send(self.dispatch_ssh(request).await);
            }
            GtkCommand::Chat { request, ack } => {
                let _ = ack.send(self.dispatch_chat(request).await);
            }
            GtkCommand::SshRefresh {
                workspace,
                generation,
            } => self.refresh_ssh(workspace, generation).await,
            command @ (GtkCommand::BrowserAction { .. }
            | GtkCommand::BrowserOpenSplit { .. }
            | GtkCommand::OpenUrlInBrowserTab { .. }
            | GtkCommand::OpenBrowserPopup { .. }) => {
                self.dispatch_browser_command(command).await;
            }
            command @ (GtkCommand::AddNotification { .. }
            | GtkCommand::AddActivity { .. }
            | GtkCommand::SetAgentBarMode { .. }
            | GtkCommand::SetAgentSortMode { .. }
            | GtkCommand::SetUsageBarEnabled { .. }
            | GtkCommand::SetUsageBarPins { .. }
            | GtkCommand::OpenActivityTarget { .. }
            | GtkCommand::AgentRegistryChanged
            | GtkCommand::ManagedNotificationError { .. }
            | GtkCommand::SetNotificationDesktopId { .. }
            | GtkCommand::OpenNotification { .. }
            | GtkCommand::ListNotifications { .. }
            | GtkCommand::OpenNotificationWithAck { .. }
            | GtkCommand::OpenOldestUnreadNotification { .. }
            | GtkCommand::MarkNotificationRead { .. }
            | GtkCommand::ClearNotifications { .. }
            | GtkCommand::DeleteNotification { .. }
            | GtkCommand::MarkAllNotificationsRead
            | GtkCommand::DeleteReadNotifications
            | GtkCommand::ClearAllNotifications
            | GtkCommand::SetAgentStatus { .. }
            | GtkCommand::QueryAgentSurfaceVisible { .. }
            | GtkCommand::QueryTerminalAgentPids { .. }
            | GtkCommand::OpenAgentBarItem { .. }) => {
                self.dispatch_notification_command(command).await;
            }
            command @ (GtkCommand::CreateWorkspace { .. }
            | GtkCommand::WorkspaceCreated { .. }
            | GtkCommand::NewWorkspace { .. }
            | GtkCommand::RemoveWorkspace { .. }
            | GtkCommand::CloseDetachedWindow { .. }
            | GtkCommand::RemoveAllWorkspaces { .. }
            | GtkCommand::RenameWorkspace { .. }
            | GtkCommand::SetWorkspaceColor { .. }
            | GtkCommand::ReorderWorkspace { .. }
            | GtkCommand::ShowRenameDialog { .. }
            | GtkCommand::ShowColorDialog { .. }
            | GtkCommand::FocusWorkspaceDir { .. }
            | GtkCommand::FocusWorkspaceAt { .. }
            | GtkCommand::ActivateWorkspace { .. }) => {
                self.dispatch_workspace_command(command).await;
            }
            command @ (GtkCommand::SplitPane { .. }
            | GtkCommand::TeamSpawn { .. }
            | GtkCommand::SplitFocused { .. }
            | GtkCommand::CloseFocused { .. }
            | GtkCommand::FocusDirection { .. }
            | GtkCommand::NewSurface { .. }
            | GtkCommand::OpenTig { .. }
            | GtkCommand::CreateSurface { .. }
            | GtkCommand::OpenAgentView { .. }
            | GtkCommand::OpenManagedAgent { .. }
            | GtkCommand::NewChatSurface { .. }
            | GtkCommand::RestartChat { .. }
            | GtkCommand::NewBrowserSurface { .. }
            | GtkCommand::ActivateSurface { .. }
            | GtkCommand::CloseSurface { .. }
            | GtkCommand::CloseSurfaceButton { .. }
            | GtkCommand::CloseMovedAgentView { .. }
            | GtkCommand::ConfirmCloseSurface { .. }
            | GtkCommand::CloseTerminatedSurface { .. }
            | GtkCommand::RenameSurface { .. }
            | GtkCommand::ShowRenameSurfaceDialog { .. }
            | GtkCommand::ReorderSurface { .. }
            | GtkCommand::TearOffSurface { .. }
            | GtkCommand::ReturnSurfaceToMainWindow { .. }
            | GtkCommand::MoveSurfaceToPane { .. }
            | GtkCommand::MoveSurfaceToWorkspace { .. }
            | GtkCommand::SplitSurfaceIntoPane { .. }
            | GtkCommand::TerminalCwdChanged { .. }
            | GtkCommand::BrowserUriChanged { .. }
            | GtkCommand::BrowserTitleChanged { .. }
            | GtkCommand::ChatTitled { .. }
            | GtkCommand::AddToChat { .. }
            | GtkCommand::HandOffChat { .. }
            | GtkCommand::TerminalTitleChanged { .. }
            | GtkCommand::TerminalContentsChanged { .. }
            | GtkCommand::TerminalOutputObserved { .. }
            | GtkCommand::TerminalProgramStatusObserved { .. }
            | GtkCommand::TerminalProgramOwnerChanged { .. }
            | GtkCommand::RefreshWindowTitle
            | GtkCommand::PaneFocused { .. }
            | GtkCommand::PaneSendKeys { .. }
            | GtkCommand::BindShell { .. }
            | GtkCommand::PaneReadScreen { .. }
            | GtkCommand::FocusPane { .. }
            | GtkCommand::TogglePaneZoom { .. }
            | GtkCommand::ResizePane { .. }) => {
                self.dispatch_pane_command(command).await;
            }
            GtkCommand::ChatActivityChanged { pane } => {
                let workspace = self.pane_registry.borrow().workspace_of_pane(pane);
                if let Some(workspace) = workspace {
                    // Refreshes the workspace row and the Agents list.
                    self.schedule_agent_display_refresh(workspace);
                }
            }
            GtkCommand::NewAgent { new_workspace } => self.show_new_agent_dialog(new_workspace),
            GtkCommand::ControlManagedAgent {
                binding,
                mode,
                window,
            } => {
                let Some(window) = window.upgrade() else {
                    return;
                };
                let controller = self.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Err(error) = controller.control_managed_agent(binding, mode).await {
                        show_error_dialog(&window, "Cannot control agent", &error).await;
                    }
                });
            }
            GtkCommand::SessionPanel(action) => self.dispatch_session_panel(action).await,
            GtkCommand::SessionFlow(action) => self.dispatch_session_flow(action).await,
            GtkCommand::OpenDiffReview { pane } => self.open_diff_review(pane).await,
            GtkCommand::BrowserFeedback { surface, action } => {
                self.browser_feedback(surface, action).await
            }
            GtkCommand::RefreshReviewTargets => self.refresh_review_targets().await,
            GtkCommand::FocusReviewTarget {
                pane,
                target,
                prompt,
            } => self.focus_review_target(pane, target, prompt).await,
            GtkCommand::ChatPeers { surface, reply } => {
                let _ = reply.send(self.chat_peers(surface).await);
            }
            GtkCommand::SendToChatPeer {
                target,
                prompt,
                ack,
            } => {
                let _ = ack.send(self.send_to_chat_peer(target, &prompt).await);
            }
            command @ (GtkCommand::CloseWindow
            | GtkCommand::ShowOptionsDialog
            | GtkCommand::ShowCommandPalette
            | GtkCommand::ShowTerminalOutputSearch
            | GtkCommand::ToggleWorkspaceOverview
            | GtkCommand::ToggleAgentOffice
            | GtkCommand::FileBrowserFocusOut { .. }
            | GtkCommand::FileBrowserCloseAndRestoreFocus
            | GtkCommand::OpenFileInEditor { .. }
            | GtkCommand::ToggleWorktreePanel { .. }
            | GtkCommand::RefreshWorktrees
            | GtkCommand::WorktreesLoaded { .. }
            | GtkCommand::ShowWorktreeInfo { .. }
            | GtkCommand::RemoveWorktree { .. }
            | GtkCommand::WorktreeRemovalFinished { .. }
            | GtkCommand::WorktreePanelFocusOut { .. }
            | GtkCommand::WorktreePanelCloseAndRestoreFocus
            | GtkCommand::ToggleFileBrowser { .. }
            | GtkCommand::OpenImageViewer { .. }
            | GtkCommand::OpenMarkdownViewer { .. }
            | GtkCommand::ShowSurfaceFolder { .. }
            | GtkCommand::CopySurfaceText { .. }
            | GtkCommand::CopySurfaceSessionId { .. }
            | GtkCommand::CopyFocusedPaneText { .. }
            | GtkCommand::ShowFocusedPaneFolder { .. }) => {
                self.dispatch_window_chrome_command(command).await;
            }
        }
        self.refresh_detached_terminals();
        if office_data_change && self.agent_office.borrow().is_some() {
            self.refresh_agent_displays().await;
            if let Some(office) = self.agent_office.borrow().as_ref() {
                let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
                if focus.is_none_or(|focus| !focus.is_ancestor(&office.view.root)) {
                    office.view.close.grab_focus();
                }
            }
        }
    }

    /// Move keyboard focus to the nearest pane in `dir` relative to
    /// the pane currently identified by `from`. Bbox computation is
    /// in the stack's coordinate space so split orientation doesn't
    /// matter.
    fn focus_in_direction(&self, from: PaneId, dir: FocusDir) -> Option<PaneId> {
        use gtk::graphene::Rect;

        let registry = self.pane_registry.borrow();
        let from_widget = registry.pane_frame(from)?;
        // Alt+arrow moves only within the same workspace. GtkStack can keep
        // inactive workspace widgets overlapping at the same coordinates, where
        // compute_bounds may return non-zero values; without the workspace
        // filter, focus could leak into another workspace.
        let workspace = registry.workspace_of_pane(from)?;
        let stack = self.workspace_stack(workspace);
        let stack = &stack;
        let from_bbox = from_widget.compute_bounds(stack)?;
        let from_center = (
            from_bbox.x() + from_bbox.width() / 2.0,
            from_bbox.y() + from_bbox.height() / 2.0,
        );

        let mut best: Option<(PaneId, f32)> = None;
        for id in registry.pane_ids_in_workspace(workspace) {
            if id == from {
                continue;
            }
            let Some(pane) = registry.pane_frame(id) else {
                continue;
            };
            let Some(bbox) = pane.compute_bounds(stack) else {
                continue;
            };
            let center = (
                bbox.x() + bbox.width() / 2.0,
                bbox.y() + bbox.height() / 2.0,
            );
            let (dx, dy) = (center.0 - from_center.0, center.1 - from_center.1);
            // Direction predicate + axis-aligned distance preference.
            let in_direction = match dir {
                FocusDir::Left => dx < -1.0 && dy.abs() < bbox.height().max(from_bbox.height()),
                FocusDir::Right => dx > 1.0 && dy.abs() < bbox.height().max(from_bbox.height()),
                FocusDir::Up => dy < -1.0 && dx.abs() < bbox.width().max(from_bbox.width()),
                FocusDir::Down => dy > 1.0 && dx.abs() < bbox.width().max(from_bbox.width()),
            };
            if !in_direction {
                continue;
            }
            let dist = dx * dx + dy * dy;
            if best.map(|(_, d)| dist < d).unwrap_or(true) {
                best = Some((id, dist));
            }
        }
        let _ = Rect::new(0.0, 0.0, 0.0, 0.0); // ensure import used in non-tests path
        if let Some((id, _)) = best {
            let has_active_surface = registry.active_terminal(id).is_some()
                || registry.active_browser(id).is_some()
                || registry.active_editor(id).is_some()
                || registry.active_chat(id).is_some();
            drop(registry);

            if has_active_surface {
                self.focus_pane(id);
                Some(id)
            } else {
                tracing::debug!(target_pane = %id, "no active surface to focus");
                None
            }
        } else {
            tracing::debug!(?dir, "no pane in that direction");
            None
        }
    }

    /// Restore the workspace's active tabs and most recently focused pane.
    /// A new workspace (or one whose remembered panes were removed) falls
    /// back to its first leaf.
    async fn activate_workspace(&self, id: WorkspaceId) {
        self.activate_workspace_at(id, None).await;
    }

    async fn activate_workspace_at(
        &self,
        id: WorkspaceId,
        target: Option<(PaneId, Option<SurfaceId>)>,
    ) -> bool {
        // Retained notifications can outlive their tab or workspace.
        if !self.surfaces.borrow().contains_key(&id) {
            return false;
        }
        if let Some((pane, surface)) = target {
            let registry = self.pane_registry.borrow();
            if registry.workspace_of_pane(pane) != Some(id)
                || surface.is_some_and(|surface| registry.pane_for_surface(surface) != Some(pane))
            {
                return false;
            }
        }
        // Capture MRU before mapping: GTK focus-enter signals can update it.
        let remembered_pane = self.remembered_pane(id);
        self.clear_pane_zoom();
        if self.surfaces.borrow().contains_key(&id) {
            self.workspace_stack(id)
                .set_visible_child_name(&id.to_string());
        }
        if let Some(host) = self.detached_workspaces.borrow().get(&id) {
            host.window.present();
        }
        self.workspace_sidebar(id).select_workspace(id);
        self.store.set_active_workspace(Some(id)).await;
        self.sync_workspace_agent_status_from_store(id).await;
        let pane = match target.map(|(pane, _)| pane).or(remembered_pane) {
            Some(pane) => Some(pane),
            None => self
                .store
                .get_workspace_without_scrollback(id)
                .await
                .and_then(|ws| {
                    ws.surfaces
                        .first()
                        .and_then(|s| s.root_pane.first_leaf_id())
                }),
        };
        if let Some(pane) = pane {
            // Select the notification's tab before acknowledging the visible source.
            if let Some((_, Some(surface))) = target {
                let needs_activation =
                    self.pane_registry.borrow().active_surface(pane) != Some(surface);
                if needs_activation && self.activate_surface_now(pane, surface).await.is_err() {
                    return false;
                }
            }
            let surface = self.pane_registry.borrow().active_surface(pane);
            self.acknowledge_source_notifications(Some(id), Some(pane), surface);
            self.focus_pane(pane);
        }
        self.refresh_session_flow(false).await;
        true
    }

    pub async fn restore_from_store(&self) {
        let snap = self.store.snapshot().await;
        let mut rendered = HashSet::new();
        for ws_id in &snap.workspace_order {
            if let Some(ws) = snap.workspaces.iter().find(|ws| ws.id == *ws_id) {
                if rendered.insert(ws.id) {
                    self.render_workspace_with_activation(ws, false);
                }
            }
        }
        // StateStore normalizes workspace_order into a complete permutation,
        // but retain a defensive fallback for snapshots produced by older
        // state files or tests that construct State directly.
        for ws in &snap.workspaces {
            if rendered.insert(ws.id) {
                self.render_workspace_with_activation(ws, false);
            }
        }
        // First-render the side-panel rows had no MRU yet, so their
        // subtitle area was blank. Now that every workspace's pane
        // tree is in the store, fill subtitles from the first leaf
        // of each workspace (and refresh ws.name from that leaf's
        // active surface). The user sees populated paths under each
        // workspace name on launch instead of empty rows.
        for ws_id in &snap.workspace_order {
            self.sync_workspace_label(*ws_id).await;
        }
        let active = snap
            .active_workspace
            .or_else(|| snap.workspace_order.first().copied());
        if let Some(active) = active {
            self.activate_workspace(active).await;
        }
        self.refresh_all_agent_screen_statuses().await;
    }
}

/// Lazily connect to `org.gtk.Notifications` and return a clone of
/// the cached [`flowmux_notify::DesktopNotifier`].
///
/// The cell is an `Arc<tokio::sync::Mutex<…>>` shared with the
/// daemon-side handler so that the first connection wins the lazy
/// init race and both the `AddNotification` (tokio side) and
/// `RemoveNotification` (GTK side) paths reuse the same unique bus
/// name. gnome-shell keys entries by `(sender, app_id)`, so swapping
/// connections mid-flight is exactly what leaves the dock badge
/// pinned after the user acks.
#[cfg(not(target_os = "macos"))]
async fn ensure_desktop_notifier(
    cell: &Arc<tokio::sync::Mutex<Option<flowmux_notify::DesktopNotifier>>>,
) -> Option<flowmux_notify::DesktopNotifier> {
    let mut guard = cell.lock().await;
    if let Some(n) = guard.as_ref() {
        return Some(n.clone());
    }
    match flowmux_notify::DesktopNotifier::connect().await {
        Ok(n) => {
            *guard = Some(n.clone());
            Some(n)
        }
        Err(e) => {
            tracing::debug!(error = %e, "could not connect to org.gtk.Notifications");
            None
        }
    }
}

#[cfg(target_os = "macos")]
async fn ensure_desktop_notifier(
    _cell: &Arc<tokio::sync::Mutex<Option<flowmux_notify::DesktopNotifier>>>,
) -> Option<flowmux_notify::DesktopNotifier> {
    // The native center is a process singleton; permission prompts must not block Dock updates.
    flowmux_notify::DesktopNotifier::connect().await.ok()
}

/// Return the active surface title for `focused_pane` at original length for
/// the side-panel label. User-renamed labels or OSC 0/2 labels already use
/// surface.title as the original value. Otherwise, for terminals, extract the
/// cwd folder name at full length because surface.title may be truncated to 15
/// characters for tab display.
fn focused_surface_full_title(
    ws: &flowmux_core::Workspace,
    focused_pane: PaneId,
) -> Option<String> {
    use flowmux_core::SurfaceKind;
    let active = ws
        .surfaces
        .first()
        .and_then(|s| s.root_pane.active_surface_id(focused_pane))?;
    let surface = ws
        .surfaces
        .first()
        .and_then(|s| s.root_pane.find_surface(focused_pane, active))?;
    if surface.title_locked {
        return Some(surface.title.clone());
    }
    if let SurfaceKind::Terminal { cwd: Some(cwd), .. } = &surface.kind {
        let derived = flowmux_core::terminal_tab_title_for_cwd(Some(cwd));
        if surface.title == derived {
            // surface.title is the truncated cwd folder name. Rebuild the full
            // length value so the side panel can ellipsize it to available width.
            if let Some(folder) = cwd.file_name().and_then(|n| n.to_str()) {
                if !folder.is_empty() {
                    return Some(folder.to_string());
                }
            }
        }
    }
    Some(surface.title.clone())
}

/// Build one subtitle line from each active surface in `pane_ids` MRU order.
///   * Active terminal surfaces with cwd, and chats, use [`shorten_cwd_path`].
///   * Active terminal surfaces without cwd are skipped to avoid caching the
///     first-spawn race as a subtitle.
///   * Active browser tabs use `Browser-{tab name}`.
///
/// Result length never exceeds `cap`. If MRU is empty or short, DFS over tree
/// leaves left-first to keep side-panel subtitles populated.
const SIDEBAR_AGENT_BLOCK_LIMIT: usize = 4;
const SIDEBAR_PATH_LINE_LIMIT: usize = 3;

fn workspace_row_details(ws: &Workspace, mru: &[PaneId]) -> WorkspaceRowDetails {
    let agent_blocks = ws.collect_agent_blocks(mru);
    if agent_blocks.is_empty() {
        return WorkspaceRowDetails::path_only(&collect_subtitle_lines(
            ws,
            mru,
            SIDEBAR_PATH_LINE_LIMIT,
        ));
    }

    let visible_count = agent_blocks.len().min(SIDEBAR_AGENT_BLOCK_LIMIT);
    let overflow_count = agent_blocks.len().saturating_sub(visible_count);
    let visible_agent_panes: HashSet<PaneId> = agent_blocks
        .iter()
        .take(visible_count)
        .map(|block| block.pane)
        .collect();
    let mut row_agent_blocks: Vec<WorkspaceRowAgentBlock> = agent_blocks
        .iter()
        .take(visible_count)
        .map(workspace_row_agent_block)
        .collect();
    if overflow_count > 0 {
        if let Some(last) = row_agent_blocks.last_mut() {
            last.overflow_count = overflow_count;
        }
    }
    let path_lines =
        collect_subtitle_lines_excluding(ws, mru, SIDEBAR_PATH_LINE_LIMIT, &visible_agent_panes);

    WorkspaceRowDetails {
        agent_blocks: row_agent_blocks,
        path_lines,
    }
}

fn workspace_row_agent_block(block: &WorkspaceAgentBlock) -> WorkspaceRowAgentBlock {
    WorkspaceRowAgentBlock {
        agent_name: block.agent_name.clone(),
        status: crate::ui::agent_attention_visual_status(block.status, block.attention),
        seen: block.seen,
        status_text: block
            .status_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| block.status.as_str().to_string()),
        path: block
            .cwd
            .as_deref()
            .map(|cwd| shorten_cwd_path(std::path::Path::new(cwd))),
        overflow_count: 0,
    }
}

fn collect_subtitle_lines(ws: &flowmux_core::Workspace, mru: &[PaneId], cap: usize) -> Vec<String> {
    collect_subtitle_lines_excluding(ws, mru, cap, &HashSet::new())
}

fn collect_subtitle_lines_excluding(
    ws: &flowmux_core::Workspace,
    mru: &[PaneId],
    cap: usize,
    excluded_panes: &HashSet<PaneId>,
) -> Vec<String> {
    use flowmux_core::SurfaceKind;
    let Some(root) = ws.surfaces.first().map(|s| &s.root_pane) else {
        return Vec::new();
    };
    let line_for = |pane_id: PaneId| -> Option<String> {
        let active = root.active_surface_id(pane_id)?;
        let surface = root.find_surface(pane_id, active)?;
        match &surface.kind {
            SurfaceKind::Terminal { cwd: Some(cwd), .. } => Some(shorten_cwd_path(cwd)),
            SurfaceKind::Terminal { cwd: None, .. } => None,
            SurfaceKind::Browser { .. } => Some(format!("Browser-{}", surface.title)),
            SurfaceKind::Editor { .. } => Some(format!("Editor-{}", surface.title)),
            SurfaceKind::Chat { cwd, .. } => Some(shorten_cwd_path(cwd)),
            SurfaceKind::SshTerminal { .. } => Some(format!("SSH-{}", surface.title)),
        }
    };

    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<PaneId> = HashSet::new();
    for pane in mru {
        if excluded_panes.contains(pane) {
            continue;
        }
        if seen.contains(pane) {
            continue;
        }
        if let Some(line) = line_for(*pane) {
            out.push(line);
            seen.insert(*pane);
            if out.len() >= cap {
                return out;
            }
        }
    }
    // MRU is empty or short, so fill from tree leaves by left-first DFS.
    let mut all_leaves: Vec<PaneId> = Vec::new();
    root.for_each_leaf(|id| all_leaves.push(id));
    for pane in all_leaves {
        if out.len() >= cap {
            break;
        }
        if excluded_panes.contains(&pane) {
            continue;
        }
        if seen.contains(&pane) {
            continue;
        }
        if let Some(line) = line_for(pane) {
            out.push(line);
            seen.insert(pane);
        }
    }
    out
}

/// Keep only the last 3 normal path components and shorten the prefix to "...".
/// Paths with 3 or fewer components are shown unchanged. Examples:
///   * `/home/junsu/dev/os/flowmux` → `.../dev/os/flowmux`
///   * `/home/junsu`               → `/home/junsu`
///   * `/`                          → `/`
pub(crate) fn shorten_cwd_path(path: &std::path::Path) -> String {
    use std::path::Component;
    let names: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if names.len() <= 3 {
        return path.display().to_string();
    }
    let last3 = &names[names.len() - 3..];
    format!(".../{}", last3.join("/"))
}

/// Per-workspace context-menu actions. These accept a workspace UUID
/// string as their target value so a single action handler serves
/// every sidebar row's context menu.
fn register_workspace_actions(
    window: &adw::ApplicationWindow,
    store: &StateStore,
    bridge: &Bridge,
) {
    use gtk::gio;

    // win.rename-workspace(<uuid>) — opens an adw::AlertDialog with an
    // Entry for the new name and OK/Cancel responses.
    let store_for_rename = store.clone();
    let bridge_for_rename = bridge.clone();
    let window_weak = window.downgrade();
    let rename = gio::ActionEntry::builder("rename-workspace")
        .parameter_type(Some(gtk::glib::VariantTy::STRING))
        .activate(move |_, _, param| {
            let Some(id_str) = param.and_then(|p| p.str().map(String::from)) else {
                return;
            };
            let Ok(id) = id_str.parse::<WorkspaceId>() else {
                return;
            };
            let store = store_for_rename.clone();
            let bridge = bridge_for_rename.clone();
            let window_weak = window_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                let Some(ws) = store.get_workspace(id).await else {
                    return;
                };
                let Some(window) = window_weak.upgrade() else {
                    return;
                };
                let prefill = ws.custom_title.as_deref().unwrap_or(&ws.name).to_string();
                show_rename_dialog(&window, id, &prefill, bridge);
            });
        })
        .build();

    // win.recolor-workspace(<uuid>) — opens a gtk::ColorDialog seeded
    // with the current color and writes the picked one back.
    let store_for_color = store.clone();
    let bridge_for_color = bridge.clone();
    let window_weak2 = window.downgrade();
    let recolor = gio::ActionEntry::builder("recolor-workspace")
        .parameter_type(Some(gtk::glib::VariantTy::STRING))
        .activate(move |_, _, param| {
            let Some(id_str) = param.and_then(|p| p.str().map(String::from)) else {
                return;
            };
            let Ok(id) = id_str.parse::<WorkspaceId>() else {
                return;
            };
            let store = store_for_color.clone();
            let bridge = bridge_for_color.clone();
            let window_weak = window_weak2.clone();
            glib::MainContext::default().spawn_local(async move {
                let current = store.get_workspace(id).await.and_then(|w| w.color);
                let Some(window) = window_weak.upgrade() else {
                    return;
                };
                show_color_dialog(&window, id, current.as_deref(), bridge);
            });
        })
        .build();

    // win.close-tab(<uuid>) — same effect as the hover X button, but
    // routed through the right-click menu so the close path is
    // discoverable.
    let bridge_for_close = bridge.clone();
    let close_tab = gio::ActionEntry::builder("close-tab")
        .parameter_type(Some(gtk::glib::VariantTy::STRING))
        .activate(move |_, _, param| {
            let Some(id_str) = param.and_then(|p| p.str().map(String::from)) else {
                return;
            };
            let Ok(id) = id_str.parse::<WorkspaceId>() else {
                return;
            };
            let bridge = bridge_for_close.clone();
            glib::MainContext::default().spawn_local(async move {
                let (tx, rx) = oneshot::channel();
                let _ = bridge
                    .tx
                    .send(GtkCommand::RemoveWorkspace {
                        id,
                        confirm: true,
                        ack: tx,
                    })
                    .await;
                let _ = rx.await;
            });
        })
        .build();

    window.add_action_entries([rename, recolor, close_tab]);
}

fn show_rename_dialog(
    window: &adw::ApplicationWindow,
    id: WorkspaceId,
    current_name: &str,
    bridge: Bridge,
) {
    let dialog = adw::AlertDialog::new(
        Some("Rename Tab"),
        Some("Leave empty and click OK to return to automatic mode."),
    );
    let entry = gtk::Entry::new();
    crate::ui::popover_pos::keep_text_menu_clicks(&entry);
    entry.set_text(current_name);
    entry.set_activates_default(true);
    entry.set_hexpand(true);
    dialog.set_extra_child(Some(&entry));
    // Ctrl+Alt+R opens this from the keyboard; start typing in the entry.
    dialog.set_focus(Some(&entry));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("ok", "OK");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);

    let entry_for_resp = entry.clone();
    dialog.connect_response(None, move |_dialog, response| {
        if response == "ok" {
            // Match cmux: pass empty or whitespace-only input through to the
            // daemon as the signal to reset custom_title to None. The daemon
            // trims and interprets meaningless input as returning to automatic mode.
            let new_name = entry_for_resp.text().to_string();
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let (tx, _rx) = oneshot::channel();
                let _ = bridge
                    .tx
                    .send(GtkCommand::RenameWorkspace {
                        id,
                        name: new_name,
                        ack: tx,
                    })
                    .await;
            });
        }
    });
    dialog.present(Some(window));
}

fn show_rename_surface_dialog(
    window: &adw::ApplicationWindow,
    pane: PaneId,
    surface: SurfaceId,
    current_title: &str,
    bridge: Bridge,
) {
    let dialog = adw::AlertDialog::new(Some("Rename Pane Tab"), None);
    let entry = gtk::Entry::new();
    crate::ui::popover_pos::keep_text_menu_clicks(&entry);
    entry.set_text(current_title);
    entry.set_activates_default(true);
    entry.set_hexpand(true);
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("ok", "OK");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);

    let entry_for_resp = entry.clone();
    dialog.connect_response(None, move |_dialog, response| {
        if response == "ok" {
            let new_title = entry_for_resp.text().trim().to_string();
            if !new_title.is_empty() {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let (tx, _rx) = oneshot::channel();
                    let _ = bridge
                        .tx
                        .send(GtkCommand::RenameSurface {
                            pane,
                            surface,
                            title: new_title,
                            ack: tx,
                        })
                        .await;
                });
            }
        }
    });
    dialog.present(Some(window));
}

fn show_color_dialog(
    window: &adw::ApplicationWindow,
    id: WorkspaceId,
    current: Option<&str>,
    bridge: Bridge,
) {
    let dialog = gtk::ColorDialog::builder()
        .title("Tab Color")
        .modal(true)
        .with_alpha(false)
        .build();
    let initial = current
        .and_then(|s| gtk::gdk::RGBA::parse(s).ok())
        .unwrap_or_else(|| gtk::gdk::RGBA::new(0.5, 0.5, 0.5, 1.0));
    dialog.choose_rgba(
        Some(window),
        Some(&initial),
        gtk::gio::Cancellable::NONE,
        move |result| {
            let Ok(rgba) = result else { return };
            let hex = format!(
                "#{:02x}{:02x}{:02x}",
                (rgba.red() * 255.0).clamp(0.0, 255.0) as u8,
                (rgba.green() * 255.0).clamp(0.0, 255.0) as u8,
                (rgba.blue() * 255.0).clamp(0.0, 255.0) as u8,
            );
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let (tx, _rx) = oneshot::channel();
                let _ = bridge
                    .tx
                    .send(GtkCommand::SetWorkspaceColor {
                        id,
                        color: hex,
                        ack: tx,
                    })
                    .await;
            });
        },
    );
}

/// Top-of-window "Copied to clipboard" toast. The generation counter
/// keeps repeated copies safe: each new copy bumps `generation`, so the
/// pending hide-timer from the previous copy notices it is stale and
/// leaves the new toast visible for its own full duration.
#[derive(Clone)]
pub struct ClipboardToast {
    revealer: gtk::Revealer,
    label: gtk::Label,
    generation: Rc<Cell<u64>>,
}

impl ClipboardToast {
    pub const DEFAULT_MESSAGE: &'static str = "Copied to clipboard";

    pub fn new() -> Self {
        let label = gtk::Label::new(Some(Self::DEFAULT_MESSAGE));
        label.set_xalign(0.5);

        let toast = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        toast.add_css_class("flowmux-clipboard-toast");
        toast.append(&label);

        let revealer = gtk::Revealer::builder()
            .transition_duration(140)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .build();
        revealer.set_margin_top(10);
        revealer.set_can_target(false);
        revealer.set_child(Some(&toast));

        Self {
            revealer,
            label,
            generation: Rc::new(Cell::new(0)),
        }
    }

    pub fn widget(&self) -> &gtk::Revealer {
        &self.revealer
    }

    /// Show the toast with the default "Copied to clipboard" message.
    pub fn show(&self) {
        self.show_with_message(Self::DEFAULT_MESSAGE);
    }

    /// Show the toast with a caller-supplied message. Used by the
    /// "copy pane path" chord so the user sees what was copied.
    pub fn show_with_message(&self, message: &str) {
        self.show_with_message_for(message, Duration::from_millis(1400));
    }

    pub fn show_with_message_for(&self, message: &str, duration: Duration) {
        self.label.set_text(message);
        let current = self.generation.get().wrapping_add(1);
        self.generation.set(current);
        self.revealer.set_reveal_child(true);

        let revealer = self.revealer.clone();
        let generation = self.generation.clone();
        glib::timeout_add_local_once(duration, move || {
            if generation.get() == current {
                revealer.set_reveal_child(false);
            }
        });
    }

    #[cfg(all(test, not(target_os = "macos")))]
    pub fn current_message(&self) -> String {
        self.label.text().to_string()
    }
}

/// Resolve an agent-supplied ref token (e.g. `e3` or `@e3`) to a CSS
/// selector via the browser pane's [`flowmux_browser::RefStore`].
/// Return an error when the ref is absent so the caller can take a fresh snapshot.
fn ref_script(
    browser: &crate::ui::browser_pane::BrowserPane,
    ref_id: &str,
    script: impl FnOnce(&str) -> String,
) -> Result<String, String> {
    let refs = browser.refs.borrow();
    let selector = refs.resolve(browser.ref_scope, ref_id).ok_or_else(|| {
        format!("ref `{ref_id}` not found in this tab's snapshot — take a fresh snapshot")
    })?;
    Ok(flowmux_browser::scripts::with_ref(
        ref_id,
        selector,
        &script(selector),
    ))
}

/// Like [`run_browser_js`] but expects the page to evaluate to
/// the literal `"true"` or `"false"`, mapping them to
/// `BrowserActionResult::Bool`. Anything else surfaces as an error
/// (e.g. `"error: not found"` keeps its message).
fn run_browser_js_bool(
    browser: &crate::ui::browser_pane::BrowserPane,
    js: &str,
    ack: tokio::sync::oneshot::Sender<Result<BrowserActionResult, String>>,
) {
    let cell = std::cell::Cell::new(Some(ack));
    browser.evaluate_automation_js(js, move |result| {
        if let Some(ack) = cell.take() {
            let mapped = match result {
                Ok(s) if s == "true" => Ok(BrowserActionResult::Bool(true)),
                Ok(s) if s == "false" => Ok(BrowserActionResult::Bool(false)),
                Ok(other) => Err(other),
                Err(e) => Err(e),
            };
            let _ = ack.send(mapped);
        }
    });
}

fn run_browser_js(
    browser: &crate::ui::browser_pane::BrowserPane,
    js: &str,
    ack: tokio::sync::oneshot::Sender<Result<BrowserActionResult, String>>,
    ok_string_required: bool,
) {
    let reply: Box<dyn FnOnce(Result<BrowserActionResult, String>)> = if ok_string_required {
        Box::new(browser_commands::native_input_reply(browser, ack, false))
    } else {
        Box::new(move |result| {
            let _ = ack.send(result);
        })
    };
    browser.evaluate_automation_js(js, move |result| {
        let mapped = match result {
            Ok(s) => {
                if ok_string_required {
                    if s == "ok" {
                        Ok(BrowserActionResult::Ok)
                    } else {
                        Err(s)
                    }
                } else {
                    Ok(BrowserActionResult::String(s))
                }
            }
            Err(e) => Err(e),
        };
        reply(mapped);
    });
}

fn element_expectation_js(
    browser: &crate::ui::browser_pane::BrowserPane,
    target: &str,
    expect: &flowmux_ipc::protocol::BrowserElementExpectation,
) -> Result<String, String> {
    use flowmux_ipc::protocol::BrowserElementExpectation as Expect;
    ref_script(browser, target, |selector| {
        let condition = match expect {
            Expect::State(state) => BrowserWaitCondition::ElementState {
                selector: selector.into(),
                state: state.clone(),
            },
            Expect::Value(value) => BrowserWaitCondition::Value {
                selector: selector.into(),
                value: value.clone(),
            },
            Expect::ValueChanged { before } => BrowserWaitCondition::ValueChanged {
                selector: selector.into(),
                before: before.clone(),
            },
            Expect::TextChanged { before } => BrowserWaitCondition::TextChanged {
                selector: selector.into(),
                before: before.clone(),
            },
            Expect::Text(text) => {
                return format!("el.innerText === {}", serde_json::to_string(text).unwrap())
            }
        };
        let predicate = browser_wait_js(&condition);
        if matches!(expect, Expect::Value(_) | Expect::ValueChanged { .. }) {
            format!("(() => {{ if (el.matches('input[type=password]')) throw new Error('password values are redacted'); return ({predicate}); }})()")
        } else {
            predicate
        }
    })
}

/// Spawn the GTK-side dispatch loop. Lives on the main context.
fn run_browser_wait(
    browser: crate::ui::browser_pane::BrowserPane,
    registry: Rc<RefCell<PaneRegistry>>,
    condition: BrowserWaitCondition,
    timeout_ms: u64,
    poll_ms: u64,
    cancellation: Option<u64>,
    ack: tokio::sync::oneshot::Sender<Result<BrowserActionResult, String>>,
) {
    if let BrowserWaitCondition::PopupReady {
        url,
        after_sequence,
    } = condition
    {
        glib::spawn_future_local(async move {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            loop {
                if ack.is_closed() {
                    return;
                }
                if let Some(revision) = cancellation {
                    if let Err(error) = browser.control.check_revision(revision) {
                        let _ = ack.send(Err(error));
                        return;
                    }
                }
                let observed = browser.control.observation();
                let surfaces: Vec<SurfaceId> = observed["events"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|event| {
                        event["kind"] == "popup"
                            && event["sequence"].as_u64().unwrap_or(0)
                                > after_sequence.unwrap_or(u64::MAX)
                    })
                    .filter_map(|event| serde_json::from_value(event["identifier"].clone()).ok())
                    .collect();
                for surface in surfaces {
                    let child = registry.borrow().browsers.get(&surface).cloned();
                    if let Some(child) = child {
                        let js = format!(
                            "document.readyState === 'complete' && location.href === {}",
                            serde_json::to_string(&url).unwrap()
                        );
                        let (tx, rx) = oneshot::channel();
                        child.evaluate_automation_js(&js, move |result| {
                            let _ = tx.send(result);
                        });
                        if let Ok(Ok(Ok(value))) = glib::future_with_timeout(
                            deadline
                                .saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(250)),
                            rx,
                        )
                        .await
                        {
                            if browser_js_truthy(&value) {
                                let _ = ack.send(Ok(BrowserActionResult::Bool(true)));
                                return;
                            }
                        }
                    }
                }
                if Instant::now() >= deadline {
                    let _ = ack.send(Ok(BrowserActionResult::Bool(false)));
                    return;
                }
                glib::timeout_future(Duration::from_millis(poll_ms.max(1))).await;
            }
        });
        return;
    }
    if let BrowserWaitCondition::DownloadComplete { id } = condition {
        glib::spawn_future_local(async move {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let result = loop {
                if ack.is_closed() {
                    return;
                }
                if let Some(revision) = cancellation {
                    if let Err(error) = browser.control.check_revision(revision) {
                        break Err(error);
                    }
                }
                let status = browser
                    .download(&flowmux_ipc::protocol::BrowserDownloadAction::List)
                    .and_then(|json| {
                        serde_json::from_str::<serde_json::Value>(&json)
                            .map_err(|error| error.to_string())
                    });
                match status {
                    Ok(status) => {
                        let download = status["downloads"].as_array().and_then(|items| {
                            items.iter().find(|item| item["id"].as_u64() == Some(id))
                        });
                        match download.and_then(|item| item["state"].as_str()) {
                            Some("complete") => break Ok(BrowserActionResult::Bool(true)),
                            Some("failed" | "cancelled") => {
                                break Err("download failed or was cancelled".into())
                            }
                            None => break Err("download ID not found in this tab".into()),
                            _ => {}
                        }
                    }
                    Err(error) => break Err(error),
                }
                if Instant::now() >= deadline {
                    break Ok(BrowserActionResult::Bool(false));
                }
                glib::timeout_future(Duration::from_millis(poll_ms.max(1))).await;
            };
            let _ = ack.send(result);
        });
        return;
    }
    let automation = matches!(condition, BrowserWaitCondition::Element { .. });
    let script = match &condition {
        BrowserWaitCondition::Element { target, expect } => {
            element_expectation_js(&browser, target, expect)
        }
        _ => Ok(browser_wait_js(&condition)),
    };
    let js = match script {
        Ok(js) => Rc::<str>::from(js),
        Err(error) => {
            let _ = ack.send(Err(error));
            return;
        }
    };
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let interval = Duration::from_millis(poll_ms.max(1));
    let ack = Rc::new(RefCell::new(Some(ack)));
    poll_browser_wait(
        browser,
        js,
        deadline,
        interval,
        cancellation,
        automation,
        ack,
    );
}

#[allow(clippy::too_many_arguments)]
fn poll_browser_wait(
    browser: crate::ui::browser_pane::BrowserPane,
    js: Rc<str>,
    deadline: Instant,
    interval: Duration,
    cancellation: Option<u64>,
    automation: bool,
    ack: Rc<RefCell<Option<tokio::sync::oneshot::Sender<Result<BrowserActionResult, String>>>>>,
) {
    if ack.borrow().as_ref().is_none_or(|ack| ack.is_closed()) {
        return;
    }
    if let Some(revision) = cancellation {
        if let Err(error) = browser.control.check_revision(revision) {
            if let Some(ack) = ack.borrow_mut().take() {
                let _ = ack.send(Err(error));
            }
            return;
        }
    }
    if Instant::now() >= deadline {
        if let Some(ack) = ack.borrow_mut().take() {
            let _ = ack.send(Ok(BrowserActionResult::Bool(false)));
        }
        return;
    }

    let next_browser = browser.clone();
    let next_js = js.clone();
    let next_ack = ack.clone();
    let callback = move |result: Result<String, String>| match result {
        Ok(value) if browser_js_truthy(&value) => {
            if let Some(ack) = ack.borrow_mut().take() {
                let _ = ack.send(Ok(BrowserActionResult::Bool(true)));
            }
        }
        Ok(_) => {
            if Instant::now() >= deadline {
                if let Some(ack) = ack.borrow_mut().take() {
                    let _ = ack.send(Ok(BrowserActionResult::Bool(false)));
                }
                return;
            }
            glib::timeout_add_local_once(interval, move || {
                poll_browser_wait(
                    next_browser,
                    next_js,
                    deadline,
                    interval,
                    cancellation,
                    automation,
                    next_ack,
                );
            });
        }
        Err(e) => {
            if let Some(ack) = ack.borrow_mut().take() {
                let _ = ack.send(Err(e));
            }
        }
    };
    if automation {
        browser.evaluate_automation_js(&js, callback);
    } else {
        browser.evaluate_js(&js, callback);
    }
}

pub(crate) fn browser_wait_js(condition: &BrowserWaitCondition) -> String {
    let literal = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into());
    match condition {
        BrowserWaitCondition::Element { .. } | BrowserWaitCondition::PopupReady { .. } => "false".into(),
        BrowserWaitCondition::ValueChanged { selector, before } => format!(
            "(() => {{ const el = document.querySelector({}); return !!el && el.value !== {}; }})()", literal(selector), serde_json::to_string(before).unwrap()),
        BrowserWaitCondition::UrlExact(url) => format!("location.href === {}", literal(url)),
        BrowserWaitCondition::Value { selector, value } => format!(
            "(() => {{ const el = document.querySelector({}); return !!el && el.value === {}; }})()", literal(selector), literal(value)),
        BrowserWaitCondition::TextChanged { selector, before } => format!(
            "(() => {{ const el = document.querySelector({}); return !!el && el.innerText !== {}; }})()", literal(selector), serde_json::to_string(before).unwrap()),
        BrowserWaitCondition::ElementState { selector, state } => {
            use flowmux_ipc::protocol::BrowserElementState as State;
            if matches!(state, State::Visible | State::Hidden) {
                let visible = flowmux_browser::scripts::is_visible_selector(selector);
                return format!("({visible}) {} 'true'", if matches!(state, State::Visible) { "===" } else { "!==" });
            }
            if matches!(state, State::Enabled | State::Disabled) {
                let enabled = flowmux_browser::scripts::is_enabled_selector(selector);
                return format!("({enabled}) === '{}'", if matches!(state, State::Enabled) { "true" } else { "false" });
            }
            let predicate = match state {
                State::Visible | State::Hidden | State::Enabled | State::Disabled => unreachable!(),
                State::Checked => "!!el && (el.checked === true || el.getAttribute('aria-checked') === 'true')",
                State::Unchecked => "!!el && (el.checked === false || el.getAttribute('aria-checked') === 'false')",
                State::Selected => "!!el && (el.selected === true || el.getAttribute('aria-selected') === 'true')",
                State::Expanded => "!!el && el.getAttribute('aria-expanded') === 'true'",
                State::Editable => {
                    let enabled = flowmux_browser::scripts::is_enabled_selector(selector);
                    return format!("(({enabled}) === 'true') && (() => {{ const el = document.querySelector({}); return el.isContentEditable || (el.matches('input,textarea') && !['button','checkbox','color','file','hidden','image','radio','range','reset','submit'].includes(el.type) && !el.readOnly); }})()", literal(selector));
                }
                State::Focused => "!!el && document.activeElement === el",
                State::Invalid => "!!el && (el.matches(':invalid') || el.getAttribute('aria-invalid') === 'true')",
            };
            format!("(() => {{ const el = document.querySelector({}); return {}; }})()", literal(selector), predicate)
        }
        BrowserWaitCondition::DownloadComplete { .. } => "false".into(),

        BrowserWaitCondition::Selector(selector) => {
            format!("Boolean(document.querySelector({}))", literal(selector))
        }
        BrowserWaitCondition::Text(text) => format!(
            "Boolean(document.body && document.body.innerText.includes({}))",
            literal(text)
        ),
        BrowserWaitCondition::Url(url) => {
            format!("Boolean(location.href.includes({}))", literal(url))
        }
        BrowserWaitCondition::ReadyState(state) => {
            format!("document.readyState === {}", literal(state))
        }
        BrowserWaitCondition::Js(source) => format!(
            r#"
(() => {{
  const source = {};
  // Only a syntax error selects the function-body form. A predicate that
  // throws while the page is not ready yet means "not yet", not failure.
  let predicate;
  try {{
    predicate = Function("return (" + source + ")");
  }} catch (_) {{
    predicate = Function(source);
  }}
  try {{
    const value = predicate();
    return Boolean(typeof value === "function" ? value() : value);
  }} catch (_) {{
    return false;
  }}
}})()
"#,
            literal(source)
        ),
    }
}

fn browser_js_truthy(value: &str) -> bool {
    !matches!(value.trim(), "" | "false" | "0" | "null" | "undefined")
}

fn run_browser_screenshot(
    browser: &crate::ui::browser_pane::BrowserPane,
    path: PathBuf,
    full_page: bool,
    element: Option<String>,
    ack: tokio::sync::oneshot::Sender<Result<BrowserActionResult, String>>,
) {
    let finish = move |result: Result<String, String>| {
        let _ = ack.send(result.map(BrowserActionResult::String));
    };
    if full_page && element.is_some() {
        finish(Err(
            "full-page and element capture cannot be combined".into()
        ));
        return;
    }
    if full_page || element.is_some() {
        let capture = browser.clone();
        let geometry = if let Some(target) = element {
            match ref_script(browser, &target, flowmux_browser::scripts::element_capture) {
                Ok(script) => script,
                Err(error) => {
                    finish(Err(error));
                    return;
                }
            }
        } else {
            "JSON.stringify({width:Math.max(document.documentElement.clientWidth,document.documentElement.scrollWidth,document.body?.scrollWidth||0),height:Math.max(document.documentElement.clientHeight,document.documentElement.scrollHeight,document.body?.scrollHeight||0)})".into()
        };
        browser.evaluate_automation_js(&geometry, move |result| {
            match result.and_then(|json| {
                if json.starts_with("error:") {
                    return Err(json);
                }
                serde_json::from_str::<flowmux_browser::snapshot::CaptureSize>(&json)
                    .map_err(|error| error.to_string())
            }) {
                Ok(size) => capture.snapshot_to_png(path, Some(size), finish),
                Err(error) => finish(Err(error)),
            }
        });
    } else {
        browser.snapshot_to_png(path, None, finish);
    }
}

/// Finish one control message without admitting another ordered command.
/// Return whether the original dispatch also finished.
async fn service_control(
    dispatch: std::pin::Pin<&mut impl std::future::Future<Output = ()>>,
    control: impl std::future::Future<Output = ()>,
) -> bool {
    // A pending lock future can already own the next mutex permit. Suspending
    // the original dispatch while control awaits that lock would deadlock both.
    // Poll both, with at most one control operation in flight.
    tokio::pin!(control);
    tokio::select! {
        biased;
        _ = dispatch => {
            control.await;
            true
        }
        _ = &mut control => false,
    }
}

/// The variant name of a command for diagnostics, without formatting its
/// payload. Formatting stops at the first delimiter.
fn command_label(cmd: &GtkCommand) -> String {
    struct Prefix(String);
    impl std::fmt::Write for Prefix {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            let end = text.find(['{', '(', ' ']).unwrap_or(text.len());
            self.0.push_str(&text[..end]);
            if end < text.len() {
                return Err(std::fmt::Error);
            }
            Ok(())
        }
    }
    let mut label = Prefix(String::new());
    let _ = std::fmt::Write::write_fmt(&mut label, format_args!("{cmd:?}"));
    label.0
}

/// Run one command handler and contain a panic inside it. A detached
/// `spawn_local` task swallows the panic and ends, which would leave the
/// window alive but deaf to every later command. The panic hook has already
/// recorded the report; the loop logs the command and continues.
async fn dispatch_guarded(controller: &WindowController, cmd: GtkCommand) {
    let label = command_label(&cmd);
    if let Err(payload) = contain_panic(controller.dispatch(cmd)).await {
        let message = payload
            .downcast_ref::<&str>()
            .map(|m| (*m).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".into());
        tracing::error!(
            command = %label,
            panic = %message,
            "GTK command handler panicked; the window keeps serving commands"
        );
    }
    // Ready channel futures do not yield: let GTK process input and paint
    // between commands, including hook updates served during another dispatch.
    glib::timeout_future_with_priority(glib::Priority::DEFAULT_IDLE, Duration::ZERO).await;
}

/// Poll `future` to completion, turning a panic inside any poll into `Err`.
/// The future is never polled again after it panicked.
async fn contain_panic(
    future: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn std::any::Any + Send>> {
    tokio::pin!(future);
    std::future::poll_fn(|cx| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| future.as_mut().poll(cx))) {
            Ok(poll) => poll.map(Ok),
            Err(payload) => std::task::Poll::Ready(Err(payload)),
        }
    })
    .await
}

pub fn spawn_dispatch_loop(rx: crate::bridge::BridgeReceiver, controller: WindowController) {
    glib::MainContext::default().spawn_local(async move {
        while let Ok(cmd) = rx.recv().await {
            // Preserve mutation order while serving observations during SSH I/O
            // and confirmation dialogs. Control messages read state, update hook
            // telemetry or admit a waiting relay; they cannot close or replace widgets.
            let dispatch = dispatch_guarded(&controller, cmd);
            tokio::pin!(dispatch);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut dispatch => break,
                    Ok(control) = rx.recv_control() => {
                        if service_control(dispatch.as_mut(), dispatch_guarded(&controller, control)).await {
                            break;
                        }
                    },
                }
            }
            if controller.window_close.approved.get() && controller.detached_workspaces.borrow().is_empty() {
                rx.close();
                break;
            }
        }
    });
}

fn file_browser_return_pane(focused: Option<PaneId>, source: Option<PaneId>) -> Option<PaneId> {
    source.or(focused)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

    use super::*;
    use flowmux_core::PaneContent;
    use flowmux_state::State;
    use flowmux_vcs::worktree::{WorktreeChanges, WorktreeInfo, WorktreeList};

    fn agent_bar_visible(controller: &WindowController) -> bool {
        controller.agent_bar.bar.root.property::<bool>("visible")
    }

    #[test]
    fn command_label_names_the_variant_without_its_payload() {
        let (ack, _reply) = tokio::sync::oneshot::channel();
        let label = command_label(&GtkCommand::RenameWorkspace {
            id: WorkspaceId::new(),
            name: "secret payload".into(),
            ack,
        });
        assert_eq!(label, "RenameWorkspace");
        assert_eq!(
            command_label(&GtkCommand::ToggleAgentOffice),
            "ToggleAgentOffice"
        );
    }

    #[tokio::test]
    async fn contain_panic_reports_a_handler_panic_and_lets_later_commands_run() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let first = contain_panic(async {
            tokio::task::yield_now().await;
            panic!("handler bug");
        })
        .await;
        std::panic::set_hook(previous);
        let message = first
            .expect_err("panic must surface as an error")
            .downcast_ref::<&str>()
            .map(|m| m.to_string());
        assert_eq!(message.as_deref(), Some("handler bug"));
        let completed = std::cell::Cell::new(false);
        assert!(contain_panic(async {
            completed.set(true);
        })
        .await
        .is_ok());
        assert!(completed.get(), "later commands must still run");
    }

    #[tokio::test]
    async fn control_dispatch_keeps_the_original_lock_waiter_progressing() {
        use std::future::Future;
        use std::task::Poll;
        let state = tokio::sync::Mutex::new(());
        let held = state.lock().await;
        let dispatch = async {
            let _guard = state.lock().await;
        };
        tokio::pin!(dispatch);
        // Register the original dispatch first. Releasing the guard grants its
        // pending lock future the permit before the GUI loop polls it again.
        assert!(
            std::future::poll_fn(|cx| Poll::Ready(dispatch.as_mut().poll(cx).is_pending())).await
        );
        drop(held);
        let control = async {
            let _guard = state.lock().await;
        };
        assert!(tokio::time::timeout(
            Duration::from_millis(100),
            service_control(dispatch.as_mut(), control)
        )
        .await
        .expect("a control message must not suspend the owner of the state lock"));

        // A quick observation must also return while a confirmation is pending,
        // so subsequent observations can still be served without cancelling it.
        let (approved, approval) = oneshot::channel();
        let dispatch = async {
            approval.await.unwrap();
        };
        tokio::pin!(dispatch);
        assert!(!service_control(dispatch.as_mut(), async {}).await);
        approved.send(()).unwrap();
        dispatch.await;
    }

    fn activity_panel_visible(controller: &WindowController) -> bool {
        controller.sidebar.activity_panel_is_visible()
    }

    fn sidebar_label_texts(controller: &WindowController) -> Vec<String> {
        let mut labels = Vec::new();
        let mut pending = vec![
            controller.sidebar.root.clone().upcast::<gtk::Widget>(),
            controller.sidebar.header.clone().upcast::<gtk::Widget>(),
        ];
        while let Some(widget) = pending.pop() {
            if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
                labels.push(label.label().to_string());
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                pending.push(next);
            }
        }
        labels
    }

    fn agent_bar_label_texts(controller: &WindowController) -> Vec<String> {
        let mut labels = Vec::new();
        let mut pending = vec![controller
            .agent_bar
            .bar
            .root
            .clone()
            .upcast::<gtk::Widget>()];
        while let Some(widget) = pending.pop() {
            if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
                labels.push(label.label().to_string());
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                pending.push(next);
            }
        }
        labels
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn layout_recovery_preserves_live_surfaces_and_focus_controllers() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.RecoverSessions").await;
        let store = &controller.store;
        let terminal = controller
            .pane_registry
            .borrow()
            .active_terminal(pane)
            .cloned()
            .unwrap();
        let terminal_root = terminal.root_widget();
        let pid = terminal.pid.get();
        assert!(pid.is_some());
        let (_, browser_id) = store
            .add_browser_surface_to_pane(pane, "about:blank".into())
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(workspace, pane, browser_id, None)
            .await
            .unwrap();
        let (_, editor_id) = store
            .add_editor_surface_to_pane(pane, std::env::temp_dir())
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(workspace, pane, editor_id, None)
            .await
            .unwrap();
        let browser_root = controller.pane_registry.borrow().browsers[&browser_id]
            .root
            .clone();
        let editor_root = controller.pane_registry.borrow().editors[&editor_id]
            .root
            .clone();
        let focus_count = || {
            [
                terminal.widget.clone().upcast::<gtk::Widget>(),
                browser_root.clone().upcast(),
                editor_root.clone().upcast(),
            ]
            .map(|root| root.observe_controllers().n_items())
        };
        let controllers_before = focus_count();

        let removed = controller
            .split_pane(pane, SplitDirection::Vertical)
            .await
            .unwrap();
        let frame = controller
            .pane_registry
            .borrow()
            .pane_frame(removed)
            .unwrap();
        let parent = frame.parent().unwrap().downcast::<gtk::Paned>().unwrap();
        if parent.start_child().as_ref() == Some(&frame) {
            parent.set_start_child(None::<&gtk::Widget>);
        } else {
            parent.set_end_child(None::<&gtk::Widget>);
        }
        store.close_pane(removed).await.unwrap();
        // Missing parent forces the actual close fallback, not incremental repair.
        controller
            .apply_close_pane_incremental_or_rerender(workspace, removed)
            .await;
        controller.rerender_workspace(&store.get_workspace(workspace).await.unwrap());
        {
            let registry = controller.pane_registry.borrow();
            assert_eq!(
                registry.terminals.values().next().unwrap().root_widget(),
                terminal_root
            );
            assert_eq!(registry.terminals.values().next().unwrap().pid.get(), pid);
            assert_eq!(registry.browsers[&browser_id].root, browser_root);
            assert_eq!(registry.editors[&editor_id].root, editor_root);
        }
        assert_eq!(
            focus_count(),
            controllers_before,
            "rebuild must replace focus controllers"
        );

        // Failed DnD mounting uses the same preservation contract.
        let moving = controller
            .pane_registry
            .borrow_mut()
            .detach_surface_for_move(pane, browser_id)
            .unwrap();
        controller
            .rerender_with_moving_surface(workspace, moving)
            .await;
        assert_eq!(
            controller.pane_registry.borrow().browsers[&browser_id].root,
            browser_root
        );
        controller.drop_workspace(workspace);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn missing_surface_ui_does_not_commit_activation_or_report_a_move() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.RejectMissingSurface").await;
        let store = &controller.store;
        let original =
            active_surface_from_workspace(&store.get_workspace(workspace).await.unwrap(), pane)
                .unwrap();
        let (_, unmounted) = store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        store.set_active_surface(pane, original).await.unwrap();
        assert!(controller
            .activate_surface_now(pane, unmounted)
            .await
            .is_err());
        assert_eq!(
            active_surface_from_workspace(&store.get_workspace(workspace).await.unwrap(), pane),
            Some(original)
        );
        assert!(controller
            .move_surface(pane, unmounted, None, pane, 0)
            .await
            .is_err());
        let terminal = controller.pane_registry.borrow().terminals[&original].root_widget();
        assert!(controller
            .attach_or_rerender_surface(workspace, pane, SurfaceId::new(), None)
            .await
            .is_err());
        assert_eq!(
            controller.pane_registry.borrow().terminals[&original].root_widget(),
            terminal
        );
        controller.drop_workspace(workspace);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn failed_surface_rerender_restores_the_active_tab_without_a_ghost() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FailedFallback").await;
        controller.window.present();
        let first = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let original = controller.pane_registry.borrow().terminals[&first].clone();
        let (_, second) = controller
            .store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(workspace, pane, second, None)
            .await
            .unwrap();
        controller.activate_surface_now(pane, first).await.unwrap();
        // Missing tab-bar handle forces the full render while preserving the live PTYs.
        controller
            .pane_registry
            .borrow_mut()
            .forget_pane_tab_container(pane);
        let (_, failed) = controller
            .store
            .add_terminal_surface_to_pane(pane, Some(PathBuf::from("/invalid\0cwd/normal")))
            .await
            .unwrap();
        let error = controller
            .attach_or_rerender_surface(workspace, pane, failed, None)
            .await
            .unwrap_err();
        assert!(error.contains("cwd has NUL"), "{error}");
        controller.store.close_surface(pane, failed).await.unwrap();
        assert_eq!(
            active_surface_from_workspace(
                &controller.store.get_workspace(workspace).await.unwrap(),
                pane
            ),
            Some(first)
        );
        {
            let r = controller.pane_registry.borrow();
            assert_eq!(r.active_surface(pane), Some(first));
            assert!(!r.has_surface(pane, failed));
            assert_eq!(r.surface_tabs[&pane].len(), 2);
            assert_eq!(
                r.stack_for_pane(pane)
                    .unwrap()
                    .visible_child_name()
                    .as_deref(),
                Some(first.to_string().as_str())
            );
            assert_eq!(r.terminals[&first].root_widget(), original.root_widget());
            assert_eq!(r.terminals[&first].pid.get(), original.pid.get());
            assert!(!r.surface_errors.contains_key(&failed));
        }
        // A failed restored surface must not poison a later successful rebuild.
        let (_, retry) = controller
            .store
            .add_terminal_surface_to_pane(pane, Some(PathBuf::from("/invalid\0cwd/normal")))
            .await
            .unwrap();
        controller.rerender_workspace(&controller.store.get_workspace(workspace).await.unwrap());
        assert!(controller
            .pane_registry
            .borrow()
            .surface_errors
            .contains_key(&retry));
        controller.store.close_surface(pane, retry).await.unwrap();
        controller.rerender_workspace(&controller.store.get_workspace(workspace).await.unwrap());
        assert!(!controller
            .pane_registry
            .borrow()
            .surface_errors
            .contains_key(&retry));
        controller.drop_workspace(workspace);
        controller.window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn failed_surface_in_unrendered_workspace_preserves_model_selection() {
        let (controller, visible, _) =
            build_single_workspace_controller("com.flowmux.App.UiTest.UnrenderedFailure").await;
        let workspace = controller
            .store
            .create_workspace(Some("hidden".into()), std::env::temp_dir())
            .await;
        let ws = controller.store.get_workspace(workspace).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let first = active_surface_from_workspace(&ws, pane).unwrap();
        controller
            .store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        controller
            .store
            .set_active_surface(pane, first)
            .await
            .unwrap();
        let (ack, result) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CreateSurface {
                workspace,
                cwd: Some(PathBuf::from("/invalid\0cwd/normal")),
                shell: None,
                ack,
            })
            .await;
        assert!(result.await.unwrap().is_err());
        let ws = controller.store.get_workspace(workspace).await.unwrap();
        assert_eq!(active_surface_from_workspace(&ws, pane), Some(first));
        let r = controller.pane_registry.borrow();
        assert_eq!(r.active_surface(pane), Some(first));
        assert_eq!(r.surface_tabs[&pane].len(), 2);
        drop(r);
        controller.drop_workspace(workspace);
        controller.drop_workspace(visible);
    }

    #[test]
    fn dirty_editor_dialog_lists_multilingual_paths_and_limits_long_lists() {
        let labels = vec![
            "문서/한국어.txt".to_string(),
            "資料/日本語.txt".to_string(),
            "emoji/🙂.txt".to_string(),
            "four.txt".to_string(),
            "five.txt".to_string(),
            "six.txt".to_string(),
            "seven.txt".to_string(),
            "eight.txt".to_string(),
            "nine.txt".to_string(),
        ];

        let body = dirty_editor_dialog_body(&labels);

        assert!(body.starts_with("9 files have unsaved changes."));
        assert!(body.contains("• 문서/한국어.txt"));
        assert!(body.contains("• 資料/日本語.txt"));
        assert!(body.contains("• emoji/🙂.txt"));
        assert!(body.contains("• … and 1 more"));
        assert!(!body.contains("nine.txt"));
        assert_eq!(
            dirty_editor_dialog_body(&["한글.txt".into()]),
            "“한글.txt” has unsaved changes."
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn queued_commands_allow_gtk_events_before_the_queue_drains() {
        let (controller, workspace, _) =
            build_single_workspace_controller("com.flowmux.App.UiTest.DispatchFairness").await;
        let (bridge, rx) = Bridge::new();
        for _ in 0..63 {
            bridge.tx.try_send(GtkCommand::RefreshWindowTitle).unwrap();
        }
        let (ack, reply) = oneshot::channel();
        bridge
            .tx
            .try_send(GtkCommand::QueryAgentSurfaceVisible {
                surface: SurfaceId::new(),
                ack,
            })
            .unwrap();
        let remaining = Rc::new(Cell::new(None));
        let observed = remaining.clone();
        let queue = bridge.tx.clone();
        // GTK layout and paint run below the dispatch task's default priority.
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            observed.set(Some(queue.len()));
            glib::ControlFlow::Break
        });
        spawn_dispatch_loop(rx.clone(), controller.clone());
        glib::future_with_timeout(Duration::from_secs(2), reply)
            .await
            .unwrap()
            .unwrap();
        glib::timeout_future(Duration::from_millis(10)).await;
        rx.close();
        controller.drop_workspace(workspace);
        assert!(
            remaining.get().is_some_and(|count| count > 0),
            "queued commands starved GTK events until the entire queue drained"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn final_window_save_ends_the_mutation_lane() {
        adw::init().unwrap();
        let store = StateStore::new_lazy_ephemeral(State::default());
        let workspace = store
            .create_workspace(Some("initial".into()), std::env::temp_dir())
            .await;
        let (bridge, rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.FinalSaveOrdering")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let controller = WindowController::new(
            &app,
            store.clone(),
            Arc::new(ResolvedTheme::load()),
            bridge.clone(),
            gtk::CssProvider::new(),
            None,
        );
        let (ack, before) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RenameWorkspace {
                id: workspace,
                name: "saved".into(),
                ack,
            })
            .await
            .unwrap();
        bridge.tx.send(GtkCommand::CloseWindow).await.unwrap();
        let (ack, after) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RenameWorkspace {
                id: workspace,
                name: "too late".into(),
                ack,
            })
            .await
            .unwrap();
        spawn_dispatch_loop(rx, controller.clone());
        glib::future_with_timeout(Duration::from_secs(2), before)
            .await
            .unwrap()
            .unwrap();
        assert!(glib::future_with_timeout(Duration::from_secs(2), after)
            .await
            .unwrap()
            .is_err());
        assert!(controller.window_close.approved.get());
        assert_eq!(
            store
                .get_workspace(workspace)
                .await
                .unwrap()
                .display_title(),
            "saved"
        );
        glib::timeout_future(Duration::from_millis(20)).await;
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn confirmation_does_not_block_queries_or_allow_queued_mutations() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.QueryWhileConfirming").await;
        let first = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let (_, second) = controller
            .store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(workspace, pane, second, None)
            .await
            .unwrap();
        let (bridge, rx) = Bridge::new();
        spawn_dispatch_loop(rx, controller.clone());
        controller.window.present();
        let (ack, mut closed) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RemoveWorkspace {
                id: workspace,
                confirm: true,
                ack,
            })
            .await
            .unwrap();
        glib::future_with_timeout(Duration::from_secs(2), async {
            while controller.window.visible_dialog().is_none() {
                glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let (ack, mut renamed) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RenameWorkspace {
                id: workspace,
                name: "after cancel".into(),
                ack,
            })
            .await
            .unwrap();
        let (ack, mut focused) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::ActivateSurface {
                pane,
                surface: first,
                ack: Some(ack),
            })
            .await
            .unwrap();
        let (ack, screen) = oneshot::channel();
        bridge
            .send(GtkCommand::PaneReadScreen { pane, ack })
            .await
            .unwrap();
        assert!(glib::future_with_timeout(Duration::from_secs(1), screen)
            .await
            .unwrap()
            .unwrap()
            .is_ok());
        assert!(matches!(
            closed.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            renamed.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            focused.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane),
            Some(second)
        );
        let dialog = controller
            .window
            .visible_dialog()
            .unwrap()
            .downcast::<adw::AlertDialog>()
            .unwrap();
        // Test queue ordering independently of the dialog's closing animation.
        dialog.emit_by_name::<()>("response", &[&"cancel"]);
        dialog.close();
        assert!(glib::future_with_timeout(Duration::from_secs(1), closed)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        glib::future_with_timeout(Duration::from_secs(1), renamed)
            .await
            .unwrap()
            .unwrap();
        glib::future_with_timeout(Duration::from_secs(1), focused)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane),
            Some(first)
        );
        assert_eq!(
            controller
                .store
                .get_workspace(workspace)
                .await
                .unwrap()
                .display_title(),
            "after cancel"
        );
        controller.window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn dirty_editor_dialog_exposes_save_discard_and_cancel_responses() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let labels = vec!["다국어/日本語🙂.txt".to_string()];
        let (dialog, _rx) = build_dirty_editor_dialog(&labels);

        assert_eq!(dialog.default_response().as_deref(), Some("save"));
        assert_eq!(dialog.close_response(), "cancel");
        assert_eq!(
            dialog.response_appearance("discard"),
            adw::ResponseAppearance::Destructive
        );
        assert!(dialog.is_response_enabled("save"));
        assert!(dialog.is_response_enabled("discard"));
        assert!(dialog.is_response_enabled("cancel"));

        let (save_dialog, save_rx) = build_dirty_editor_dialog(&labels);
        save_dialog.emit_by_name::<()>("response", &[&"save"]);
        assert_eq!(save_rx.await.unwrap(), "save");

        let (discard_dialog, discard_rx) = build_dirty_editor_dialog(&labels);
        discard_dialog.emit_by_name::<()>("response", &[&"discard"]);
        assert_eq!(discard_rx.await.unwrap(), "discard");

        let (cancel_dialog, cancel_rx) = build_dirty_editor_dialog(&labels);
        cancel_dialog.emit_by_name::<()>("response", &[&"cancel"]);
        assert_eq!(cancel_rx.await.unwrap(), "cancel");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn pane_zoom_view_round_trip_preserves_split_position_and_model() {
        let pane = PaneId::new();
        let workspace = workspace_with_tabbed_surface(
            pane,
            PaneSurface::terminal("zoom", None),
            PathBuf::from("/tmp/flowmux-zoom"),
        );
        let model_before = serde_json::to_string(&workspace).unwrap();

        let zoomed = gtk::Box::new(gtk::Orientation::Vertical, 0).upcast::<gtk::Widget>();
        let sibling = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&zoomed)
            .end_child(&sibling)
            .position(321)
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&paned, Some(&workspace.id.to_string()));

        let origin = detach_pane_for_zoom(&zoomed, &stack).expect("split pane can zoom");
        assert!(paned.start_child().is_some());
        assert_ne!(paned.start_child().as_ref(), Some(&zoomed));
        assert_eq!(stack.visible_child_name().as_deref(), Some(PANE_ZOOM_PAGE));

        restore_pane_from_zoom(&zoomed, &stack, origin);
        assert_eq!(paned.start_child().as_ref(), Some(&zoomed));
        assert_eq!(paned.position(), 321);
        assert!(stack.child_by_name(PANE_ZOOM_PAGE).is_none());
        assert_eq!(serde_json::to_string(&workspace).unwrap(), model_before);
    }

    #[test]
    fn pane_zoom_animation_stays_below_half_a_second_and_reaches_both_rects() {
        assert!(WINDOW_MOVE_ANIMATION_DURATION <= Duration::from_millis(500));

        let source = WindowMoveRect {
            x: 40.0,
            y: 80.0,
            width: 320.0,
            height: 240.0,
        };
        let target = WindowMoveRect {
            x: 0.0,
            y: 0.0,
            width: 1280.0,
            height: 720.0,
        };

        assert_eq!(source.interpolate(target, 0.0), source);
        assert_eq!(source.interpolate(target, 1.0), target);
        assert_eq!(
            source.interpolate(target, 0.5),
            WindowMoveRect {
                x: 20.0,
                y: 40.0,
                width: 800.0,
                height: 480.0,
            }
        );
    }

    #[test]
    fn pane_zoom_cancel_releases_finalizer_captures_immediately() {
        let resource = Rc::new(());
        let weak = Rc::downgrade(&resource);
        let completed = Rc::new(Cell::new(None));
        let completed_for_finish = completed.clone();
        let finish: Rc<RefCell<Option<Box<dyn FnOnce(bool)>>>> =
            Rc::new(RefCell::new(Some(Box::new(move |value| {
                completed_for_finish.set(Some(value));
                drop(resource);
            }))));
        PaneZoomTransition {
            finish: finish.clone(),
            tick: None,
        }
        .finish(false);
        assert_eq!(completed.get(), Some(false));
        assert!(finish.borrow().is_none());
        assert!(weak.upgrade().is_none());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn pane_zoom_placeholder_tracks_resized_split_bounds() {
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0).upcast::<gtk::Widget>();
        let sibling = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let paned = gtk::Paned::builder()
            .start_child(&sibling)
            .end_child(&frame)
            .position(300)
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&paned, Some("workspace"));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        overlay.allocate(800, 600, -1, None);
        let origin = detach_pane_for_zoom(&frame, &stack).unwrap();
        stack.set_visible_child_name("workspace");
        overlay.allocate(1100, 750, -1, None);
        let target = origin.bounds(&overlay).unwrap();
        restore_pane_from_zoom(&frame, &stack, origin);
        overlay.allocate(1100, 750, -1, None);
        let actual = WindowMoveRect::from_bounds(frame.compute_bounds(&overlay).unwrap()).unwrap();
        assert_eq!(
            target, actual,
            "zoom must return to the current split allocation"
        );
        assert_eq!(actual.height, 750.0);
    }

    #[gtk::test]
    fn pane_zoom_animation_resizes_without_scaling_content() {
        let overlay = gtk::Fixed::new();
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        overlay.put(&frame, 0.0, 0.0);
        let rect = WindowMoveRect {
            x: 24.0,
            y: 36.0,
            width: 640.0,
            height: 480.0,
        };

        set_pane_zoom_widget_rect(&overlay, frame.upcast_ref(), rect);

        assert_eq!(frame.size_request(), (640, 480));
        let transform = overlay.child_transform(&frame).unwrap();
        let origin = transform.transform_point(&gtk::graphene::Point::new(0.0, 0.0));
        let glyph_corner = transform.transform_point(&gtk::graphene::Point::new(8.0, 16.0));
        assert_eq!((origin.x(), origin.y()), (24.0, 36.0));
        assert_eq!(
            (glyph_corner.x() - origin.x(), glyph_corner.y() - origin.y()),
            (8.0, 16.0)
        );
    }

    #[gtk::test]
    fn pane_zoom_animation_updates_widget_position_and_size() {
        let overlay = gtk::Fixed::new();
        let picture = gtk::Picture::new();
        overlay.put(&picture, 0.0, 0.0);
        let source = WindowMoveRect {
            x: 0.0,
            y: 0.0,
            width: 320.0,
            height: 240.0,
        };
        let rect = WindowMoveRect {
            x: 24.0,
            y: 36.0,
            width: 640.0,
            height: 480.0,
        };

        set_window_move_widget_rect(&overlay, picture.upcast_ref(), source, rect);

        let transform = overlay.child_transform(&picture).unwrap();
        let position = transform.transform_point(&gtk::graphene::Point::new(0.0, 0.0));
        let far_corner = transform.transform_point(&gtk::graphene::Point::new(320.0, 240.0));
        assert_eq!((position.x(), position.y()), (24.0, 36.0));
        assert_eq!((far_corner.x(), far_corner.y()), (664.0, 516.0));
    }

    #[gtk::test]
    async fn workspace_preview_tracks_the_hovered_row_and_surface() {
        let first_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let second_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let first_list_row = gtk::ListBoxRow::new();
        first_list_row.set_child(Some(&first_row));
        let second_list_row = gtk::ListBoxRow::new();
        second_list_row.set_child(Some(&second_row));
        let list = gtk::ListBox::new();
        list.append(&first_list_row);
        list.append(&second_list_row);
        list.select_row(Some(&first_list_row));
        let picture = gtk::Picture::new();
        let frame = gtk::Frame::new(None);
        frame.set_child(Some(&picture));
        let preview = gtk::Fixed::new();
        preview.put(&frame, 0.0, 0.0);
        let overlay = gtk::Overlay::new();
        overlay.add_overlay(&preview);
        let refreshing = Rc::new(RefCell::new(None));
        let shown_workspace = Rc::new(Cell::new(None));
        let first_workspace = WorkspaceId::new();
        let second_workspace = WorkspaceId::new();
        let first_surface = gtk::Label::new(Some("first"));
        let second_surface = gtk::Label::new(Some("second"));
        let zoomed_surface = gtk::Label::new(Some("zoomed pane"));
        let stack = gtk::Stack::new();
        stack.add_child(&first_surface);
        stack.add_child(&second_surface);
        stack.add_child(&zoomed_surface);
        stack.set_visible_child(&zoomed_surface);
        overlay.set_child(Some(&stack));
        let window = gtk::Window::builder()
            .default_width(400)
            .default_height(300)
            .child(&overlay)
            .build();
        window.present();
        gtk::glib::timeout_future(Duration::from_millis(50)).await;

        show_workspace_preview(
            preview.clone(),
            picture.clone(),
            frame.clone(),
            overlay.clone(),
            stack.clone(),
            refreshing.clone(),
            shown_workspace.clone(),
            first_workspace,
            first_row.clone().upcast(),
            first_surface.clone().upcast(),
        );
        assert!(!preview.is_visible());
        assert!(picture.paintable().is_none());
        assert!(refreshing.borrow().is_none());

        let show_second_preview = || {
            show_workspace_preview(
                preview.clone(),
                picture.clone(),
                frame.clone(),
                overlay.clone(),
                stack.clone(),
                refreshing.clone(),
                shown_workspace.clone(),
                second_workspace,
                second_row.clone().upcast(),
                second_surface.clone().upcast(),
            );
        };
        stack.set_visible_child(&first_surface);
        show_second_preview();
        assert!(!preview.is_visible());
        assert!(picture.paintable().is_none());
        assert!(refreshing.borrow().is_none());

        second_row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        show_second_preview();
        assert!(preview.is_visible());
        assert_eq!(shown_workspace.get(), Some(second_workspace));
        let texture = picture
            .paintable()
            .unwrap()
            .downcast::<gtk::gdk::Texture>()
            .unwrap();
        assert_eq!(texture.width(), frame.width_request());
        assert_eq!(texture.height(), frame.height_request());
        assert!(texture.width() <= 384);
        assert!(texture.height() <= 240);
        let stride = texture.width() as usize * 4;
        let mut before = vec![0; stride * texture.height() as usize];
        gtk::gdk::prelude::TextureExtManual::download(&texture, &mut before, stride);

        second_surface.set_text("updated second workspace preview");
        gtk::glib::timeout_future(WORKSPACE_PREVIEW_REFRESH + Duration::from_millis(50)).await;
        let texture = picture
            .paintable()
            .unwrap()
            .downcast::<gtk::gdk::Texture>()
            .unwrap();
        let stride = texture.width() as usize * 4;
        let mut after = vec![0; stride * texture.height() as usize];
        gtk::gdk::prelude::TextureExtManual::download(&texture, &mut after, stride);
        assert_ne!(before, after);

        second_row.unset_state_flags(gtk::StateFlags::PRELIGHT);
        gtk::glib::timeout_future(WORKSPACE_PREVIEW_REFRESH + Duration::from_millis(50)).await;
        assert!(!preview.is_visible());
        assert!(picture.paintable().is_none());
        assert!(refreshing.borrow().is_none());

        second_row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        show_second_preview();
        assert!(preview.is_visible());

        list.select_row(Some(&second_list_row));
        stack.set_visible_child(&second_surface);
        gtk::glib::timeout_future(WORKSPACE_PREVIEW_REFRESH + Duration::from_millis(50)).await;
        assert!(!preview.is_visible());
        assert!(picture.paintable().is_none());
        assert!(refreshing.borrow().is_none());
    }

    #[test]
    fn workspace_preview_matches_content_and_stays_inside_the_window() {
        assert_eq!(workspace_preview_size(1600, 900, 1280, 800), (384, 216));
        assert_eq!(workspace_preview_size(900, 1200, 1280, 800), (180, 240));
        assert_eq!(workspace_preview_size(1600, 900, 320, 200), (304, 171));
        assert_eq!(
            workspace_preview_origin(268.0, 100.0, 1280, 800, 384, 216),
            (268.0, 100.0)
        );
        assert_eq!(
            workspace_preview_origin(900.0, 700.0, 1000, 700, 384, 216),
            (608.0, 476.0)
        );
    }

    #[gtk::test]
    async fn workspace_preview_waits_for_sustained_hover() {
        assert_eq!(WORKSPACE_PREVIEW_DELAY, Duration::from_secs(1));
        let delayed = Rc::new(RefCell::new(None));
        let shown = Rc::new(Cell::new(false));
        let shown_for_timeout = shown.clone();
        let workspace = WorkspaceId::new();

        schedule_workspace_preview(delayed.clone(), workspace, move || {
            shown_for_timeout.set(true);
        });
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert!(!shown.get());
        gtk::glib::timeout_future(Duration::from_secs(1)).await;
        assert!(shown.get());

        shown.set(false);
        schedule_workspace_preview(delayed.clone(), workspace, {
            let shown = shown.clone();
            move || shown.set(true)
        });
        cancel_workspace_preview_delay(&delayed, Some(workspace));
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert!(!shown.get());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn single_pane_zoom_reports_that_it_is_already_full_size() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.SinglePaneZoom").await;

        controller.toggle_pane_zoom(pane);

        assert!(controller.pane_zoom.active.borrow().is_none());
        assert!(controller.clipboard_toast.widget().reveals_child());
        assert_eq!(
            controller.clipboard_toast.current_message(),
            "Already full size"
        );
        assert!(!controller
            .pane_registry
            .borrow()
            .pane_frame(pane)
            .unwrap()
            .has_css_class("flowmux-pane-zoomed"));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn copy_session_id_uses_only_the_clicked_surfaces_current_agent() {
        let (controller, _, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.CopySessionId").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let clipboard = controller.window.clipboard();
        clipboard.set_text("keep clipboard");

        for session_id in [None, Some(""), Some("  "), Some("session-to-copy")] {
            let mut agent = flowmux_core::AgentPresence::new(
                "codex",
                flowmux_core::AgentActivity::Idle,
                Some(std::process::id()),
            );
            agent.session_id = session_id.map(str::to_string);
            controller
                .store
                .set_agent_activity(surface, Some(agent))
                .await;
            controller
                .dispatch(GtkCommand::CopySurfaceSessionId { pane, surface })
                .await;
            let expected = if session_id == Some("session-to-copy") {
                "Copied session ID: session-to-copy"
            } else {
                "Run /status in this Codex tab, then copy the session ID again."
            };
            assert_eq!(controller.clipboard_toast.current_message(), expected);
            assert!(controller.clipboard_toast.widget().reveals_child());
            assert_eq!(
                clipboard
                    .read_text_future()
                    .await
                    .unwrap()
                    .unwrap()
                    .as_str(),
                if session_id == Some("session-to-copy") {
                    "session-to-copy"
                } else {
                    "keep clipboard"
                }
            );
        }

        // Another tab/pane must never borrow this agent's session ID.
        for (pane, surface) in [(pane, SurfaceId::new()), (PaneId::new(), surface)] {
            controller
                .dispatch(GtkCommand::CopySurfaceSessionId { pane, surface })
                .await;
            assert_eq!(controller.clipboard_toast.current_message(), "No agent");
        }
        controller.store.set_agent_activity(surface, None).await;
        controller
            .dispatch(GtkCommand::CopySurfaceSessionId { pane, surface })
            .await;
        assert_eq!(controller.clipboard_toast.current_message(), "No agent");
        assert_eq!(
            clipboard
                .read_text_future()
                .await
                .unwrap()
                .unwrap()
                .as_str(),
            "session-to-copy"
        );
    }

    fn workspace_with_tabbed_surface(
        pane: PaneId,
        pane_surface: PaneSurface,
        root_dir: PathBuf,
    ) -> Workspace {
        let active = pane_surface.id;
        Workspace {
            id: WorkspaceId::new(),
            name: "copy-test".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local { root_dir },
            git: None,
            listening_ports: vec![],
            color: None,
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                title: "copy-test".into(),
                kind: pane_surface.kind.clone(),
                root_pane: Pane::Leaf {
                    id: pane,
                    content: PaneContent::Tabs {
                        active,
                        surfaces: vec![pane_surface],
                    },
                },
            }],
        }
    }

    #[test]
    fn stored_copy_text_uses_terminal_cwd_from_state() {
        let pane = PaneId::new();
        let cwd = PathBuf::from("/tmp/flowmux-copy-path");
        let pane_surface = PaneSurface::terminal("copy", Some(cwd.clone()));
        let surface = pane_surface.id;
        let ws = workspace_with_tabbed_surface(pane, pane_surface, PathBuf::from("/tmp/root"));

        assert_eq!(
            stored_surface_copy_text_from_workspace(&ws, pane, surface),
            Some(CopyableText::stored_path(cwd))
        );
    }

    #[test]
    fn stored_terminal_cwd_uses_terminal_cwd_from_state() {
        let pane = PaneId::new();
        let cwd = PathBuf::from("/tmp/flowmux-show-folder");
        let pane_surface = PaneSurface::terminal("show", Some(cwd.clone()));
        let surface = pane_surface.id;
        let ws = workspace_with_tabbed_surface(pane, pane_surface, PathBuf::from("/tmp/root"));

        assert_eq!(
            stored_terminal_cwd_from_workspace(&ws, pane, surface),
            Some(cwd)
        );
    }

    #[test]
    fn active_surface_falls_back_to_workspace_state() {
        let pane = PaneId::new();
        let pane_surface = PaneSurface::terminal("show", Some("/tmp/flowmux-show-folder".into()));
        let surface = pane_surface.id;
        let ws = workspace_with_tabbed_surface(pane, pane_surface, PathBuf::from("/tmp/root"));

        assert_eq!(active_surface_from_workspace(&ws, pane), Some(surface));
    }

    #[test]
    fn stored_copy_text_uses_browser_url_from_state() {
        let pane = PaneId::new();
        let pane_surface = PaneSurface::browser("docs", "https://example.test/docs".into());
        let surface = pane_surface.id;
        let ws = workspace_with_tabbed_surface(pane, pane_surface, PathBuf::from("/tmp/root"));

        assert_eq!(
            stored_surface_copy_text_from_workspace(&ws, pane, surface),
            CopyableText::url("https://example.test/docs".into())
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn restore_from_store_renders_sidebar_in_persisted_workspace_order() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let first = store
            .create_workspace(
                Some("first".into()),
                PathBuf::from("/tmp/flowmux-order-first"),
            )
            .await;
        let second = store
            .create_workspace(
                Some("second".into()),
                PathBuf::from("/tmp/flowmux-order-second"),
            )
            .await;
        let third = store
            .create_workspace(
                Some("third".into()),
                PathBuf::from("/tmp/flowmux-order-third"),
            )
            .await;
        let first_workspace = store.get_workspace(first).await.unwrap();
        let first_pane = first_workspace.surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let first_surface = first_workspace.surfaces[0]
            .root_pane
            .active_surface_id(first_pane)
            .unwrap();
        store
            .set_agent_activity(
                first_surface,
                Some(flowmux_core::AgentPresence::new(
                    "claude",
                    flowmux_core::AgentActivity::Idle,
                    None,
                )),
            )
            .await;
        assert!(store.reorder_workspace(third, 0).await);
        store.set_active_workspace(Some(second)).await;
        assert_eq!(
            store.snapshot().await.workspace_order,
            vec![third, first, second]
        );

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.RestoreWorkspaceOrder")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let controller = WindowController::new(
            &app,
            store,
            Arc::new(ResolvedTheme::load()),
            bridge,
            gtk::CssProvider::new(),
            None,
        );
        controller.options.borrow_mut().agent_bar_mode = false;
        controller.sidebar.set_agent_bar_mode(false);
        controller.window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;

        controller.restore_from_store().await;

        let restored: Vec<WorkspaceId> = controller
            .sidebar
            .workspace_titles()
            .borrow()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(restored, vec![third, first, second]);
        assert_eq!(controller.sidebar.selected_workspace(), Some(second));
        assert!(
            activity_panel_visible(&controller),
            "restoring a live Agent must immediately show Agent Activity"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn terminal_cwd_event_updates_rendered_tab_label_and_respects_manual_rename() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-cwd-one");
        let next = std::env::temp_dir().join("flowmux-ui-cwd-two");
        let fixed_next = std::env::temp_dir().join("flowmux-ui-cwd-three");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&next).unwrap();
        std::fs::create_dir_all(&fixed_next).unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest")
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

        controller.render_workspace(&ws);
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .surface_title_text(surface)
                .as_deref(),
            Some("flowmux-ui-cwd-on...")
        );

        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane,
                surface,
                cwd: next.clone(),
            })
            .await;

        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("flowmux-ui-cwd-tw...")
        );
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .surface_title_text(surface)
                .as_deref(),
            Some("flowmux-ui-cwd-tw...")
        );

        assert_eq!(
            store.rename_surface(pane, surface, "fixed".into()).await,
            Some(ws_id)
        );
        controller
            .pane_registry
            .borrow()
            .set_surface_title(surface, "fixed");

        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane,
                surface,
                cwd: fixed_next.clone(),
            })
            .await;

        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("fixed")
        );
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .surface_title_text(surface)
                .as_deref(),
            Some("fixed")
        );

        let refreshed = store.get_workspace(ws_id).await.unwrap();
        let PaneContent::Tabs { surfaces, .. } = (match &refreshed.surfaces[0].root_pane {
            flowmux_core::Pane::Leaf { content, .. } => content,
            flowmux_core::Pane::Split { .. } => panic!("expected single leaf"),
        }) else {
            panic!("expected tabs")
        };
        assert!(matches!(
            &surfaces[0].kind,
            flowmux_core::SurfaceKind::Terminal { cwd: Some(cwd), .. } if cwd == &fixed_next
        ));
        assert!(surfaces[0].title_locked);
    }

    /// Verify that focus changes, tab activation, and RefreshWindowTitle update
    /// adw::ApplicationWindow.title to "flowmux - {focused tab name}". With no
    /// focus, it falls back to plain "flowmux".
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn refresh_window_title_uses_focused_pane_active_surface() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-window-title");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.WindowTitle")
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
        controller.render_workspace(&ws);

        // Initial state with no focus falls back to plain "flowmux".
        controller.focused_pane.set(None);
        controller.dispatch(GtkCommand::RefreshWindowTitle).await;
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux")
        );

        // With focus, the title becomes "flowmux - {tab name}".
        let expected_tab_name = store.surface_title(pane, surface).await.unwrap();
        controller.focused_pane.set(Some(pane));
        controller.dispatch(GtkCommand::RefreshWindowTitle).await;
        assert_eq!(
            controller.window.title().map(|s| s.to_string()),
            Some(format!("flowmux - {expected_tab_name}"))
        );

        store.rename_workspace(ws_id, "Backend API".into()).await;
        controller.dispatch(GtkCommand::RefreshWindowTitle).await;
        assert_eq!(
            controller.window.title().as_deref(),
            Some("flowmux - Backend API")
        );

        // After RenameSurface dispatch, the window title follows the new name.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::RenameSurface {
                pane,
                surface,
                title: "Custom".into(),
                ack: ack_tx,
            })
            .await;
        let _ = ack_rx.await;
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux - Custom")
        );
    }

    /// Verify that `BrowserUriChanged` dispatch stores the last navigated URL.
    /// To test only store interaction without launching webkit::WebView, create
    /// a browser surface in state with add_browser_surface_to_pane first.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn browser_uri_changed_dispatch_persists_url_in_state() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-browser-url");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        // Add the browser surface directly to avoid WebKit init cost.
        let (_, browser) = store
            .add_browser_surface_to_pane(pane, "https://before.test".into())
            .await
            .unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.BrowserUri")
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

        controller
            .dispatch(GtkCommand::BrowserUriChanged {
                pane,
                surface: browser,
                url: "https://after.test/page".into(),
            })
            .await;

        let updated = store.get_workspace(ws_id).await.unwrap();
        let s = updated.surfaces[0]
            .root_pane
            .find_surface(pane, browser)
            .unwrap();
        assert!(matches!(
            &s.kind,
            flowmux_core::SurfaceKind::Browser { initial_url: Some(u) } if u == "https://after.test/page"
        ));
    }

    /// `BrowserTitleChanged` dispatch updates both store and tab label, while
    /// user-renamed surfaces remain protected from automatic updates.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn browser_title_changed_dispatch_updates_state_but_skips_locked() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-browser-title");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (_, browser_a) = store
            .add_browser_surface_to_pane(pane, "https://a.test".into())
            .await
            .unwrap();
        let (_, browser_b) = store
            .add_browser_surface_to_pane(pane, "https://b.test".into())
            .await
            .unwrap();
        store
            .rename_surface(pane, browser_b, "Pinned".into())
            .await
            .unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.BrowserTitle")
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

        // A: title_locked=false -> updated.
        controller
            .dispatch(GtkCommand::BrowserTitleChanged {
                pane,
                surface: browser_a,
                title: "Hello — Page A".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, browser_a).await.as_deref(),
            Some("Hello — Page A")
        );

        // B: title_locked=true -> stays "Pinned".
        controller
            .dispatch(GtkCommand::BrowserTitleChanged {
                pane,
                surface: browser_b,
                title: "Should not stick".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, browser_b).await.as_deref(),
            Some("Pinned")
        );
    }

    /// `TerminalTitleChanged` dispatch updates the tab label from OSC 0/2
    /// titles. Empty strings are ignored, and title_locked=true surfaces are
    /// protected because user rename wins.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn terminal_title_changed_dispatch_updates_tab_and_skips_locked() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-terminal-title");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        // Reuse the terminal surface automatically created with the first workspace.
        let surface_a = match &ws.surfaces[0].root_pane {
            flowmux_core::Pane::Leaf {
                content: flowmux_core::PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces[0].id,
            _ => unreachable!("default workspace pane is a tabbed leaf"),
        };
        let (_, surface_locked) = store
            .add_terminal_surface_to_pane(pane, Some(root.clone()))
            .await
            .unwrap();
        store
            .rename_surface(pane, surface_locked, "Pinned-shell".into())
            .await
            .unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.TerminalTitle")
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

        // 1. Normal OSC 2 -> tab label updates.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface: surface_a,
                title: "vi src/main.rs".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface_a).await.as_deref(),
            Some("vi src/main.rs")
        );

        // 2. Empty string -> ignored for shell exit / OSC reset.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface: surface_a,
                title: "".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface_a).await.as_deref(),
            Some("vi src/main.rs"),
            "empty OSC title should not erase the active label"
        );

        // 3. Whitespace-only title -> ignored.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface: surface_a,
                title: "   \t".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface_a).await.as_deref(),
            Some("vi src/main.rs")
        );

        // 4. title_locked=true -> ignored.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface: surface_locked,
                title: "Should not stick".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface_locked).await.as_deref(),
            Some("Pinned-shell")
        );
    }

    /// Regression test: bash emits OSC 7 (cwd) and OSC 0/2 prompt-shaped window
    /// titles like `user@host: /path` on each prompt. OSC 0/2 must not overwrite
    /// cwd-driven folder labels. Instead, cwd changes should update both tab and
    /// window title to the folder name, while external program titles such as
    /// vi/codex should still pass through.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn terminal_cwd_change_updates_tab_and_window_title_and_ignores_shell_ps1_echo() {
        use vte::prelude::TerminalExt;

        adw::init().expect("libadwaita should initialize in GTK test");
        // Use absolute paths under /tmp to avoid $HOME effects. Absolute-path
        // PS1 matching is sufficient to verify this flow.
        let initial = std::env::temp_dir().join("flowmux-ui-cwd-flow-one");
        let next = std::env::temp_dir().join("flowmux-ui-cwd-flow-two");
        std::fs::create_dir_all(&initial).unwrap();
        std::fs::create_dir_all(&next).unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), initial.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CwdFlow")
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
        // Keep shell startup titles from racing the synthetic OSC events below.
        controller.options.borrow_mut().default_shell = Some("/bin/cat".into());
        let direct_pty = crate::ui::ghostty_pane::bypass_pty_tee_for_test();
        controller.render_workspace(&ws);
        drop(direct_pty);
        controller.focused_pane.set(Some(pane));
        controller.dispatch(GtkCommand::RefreshWindowTitle).await;

        // Initial: tab/window title is the workspace root folder name.
        let initial_title = store.surface_title(pane, surface).await.unwrap();
        assert_eq!(initial_title, "flowmux-ui-cwd-fl...");
        assert_eq!(
            controller.window.title().map(|s| s.to_string()),
            Some(format!("flowmux - {initial_title}"))
        );

        // User runs `cd flowmux-ui-cwd-flow-two`. In bash, PROMPT_COMMAND
        // (OSC 7 cwd) emits before PS1 expansion (OSC 0/2 window title), so
        // dispatch in the same order.
        let terminal = controller.pane_registry.borrow().terminals[&surface].clone();
        terminal
            .widget
            .feed(format!("\x1b]7;file://localhost{}\x07", next.display()).as_bytes());
        for _ in 0..40 {
            if terminal.announced_current_dir().as_ref() == Some(&next) {
                break;
            }
            glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert_eq!(terminal.announced_current_dir().as_ref(), Some(&next));
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane,
                surface,
                cwd: next.clone(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("flowmux-ui-cwd-fl..."),
            "OSC 7 cwd changes update the tab label to the new folder name",
        );
        assert_eq!(
            controller.window.title().map(|s| s.to_string()),
            Some("flowmux - flowmux-ui-cwd-fl...".into()),
            "the window title follows the new tab name",
        );

        // bash then emits OSC 0/2 (`user@host: /new/path`) for the same prompt.
        // Since cwd is already updated, this must be recognized as a PS1 echo
        // and ignored. The regression would freeze the label in PS1 form here.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface,
                title: format!("junsu@host: {}", next.display()),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("flowmux-ui-cwd-fl..."),
            "shell PS1 OSC 0/2 must not overwrite cwd-driven labels",
        );
        assert_eq!(
            controller.window.title().map(|s| s.to_string()),
            Some("flowmux - flowmux-ui-cwd-fl...".into()),
        );

        // If bash draws another prompt without cd, such as after an empty Enter,
        // the same PS1 echo with debian_chroot prefix and no-space variant must
        // also be ignored.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface,
                title: format!("(jammy)junsu@host:{}", next.display()),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("flowmux-ui-cwd-fl...")
        );

        // External program titles, such as vi, still apply to both tab and window.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface,
                title: "vim src/main.rs".into(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("vim src/main.rs"),
        );
        controller.poll_terminal_cwds().await;
        wait_for_agent_display_refresh(&controller).await;
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux - vim src/main.rs"),
        );

        // Returning to the shell without cd must clear the previous program title.
        controller
            .dispatch(GtkCommand::TerminalTitleChanged {
                pane,
                surface,
                title: format!("junsu@host: {}", next.display()),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some(initial_title.as_str())
        );
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .surface_title_text(surface)
                .as_deref(),
            Some(initial_title.as_str())
        );
        wait_for_agent_display_refresh(&controller).await;
        assert_eq!(
            controller.window.title().as_deref(),
            Some(format!("flowmux - {initial_title}").as_str())
        );
    }

    /// When a new tab is added (NewSurface), that tab becomes active and the
    /// window title updates to the new tab name instead of keeping the previous
    /// active tab name.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn new_surface_dispatch_updates_window_title_to_new_tab() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-window-title-newtab");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.WindowTitleNewTab")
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
        controller.render_workspace(&ws);
        controller.focused_pane.set(Some(pane));
        controller.dispatch(GtkCommand::RefreshWindowTitle).await;
        let initial = controller.window.title().map(|s| s.to_string());

        // dispatch creates a new terminal surface itself, attaches it, and then
        // calls refresh_window_title.
        controller.dispatch(GtkCommand::NewSurface { pane }).await;

        let title_now = controller.window.title().map(|s| s.to_string());
        assert!(title_now.is_some());
        assert!(
            title_now.as_deref().unwrap().starts_with("flowmux - "),
            "title should keep the flowmux prefix, got {title_now:?}"
        );
        // If the new tab is active, that surface title is the window title source.
        let active = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .expect("active surface must be tracked");
        let expected = store.surface_title(pane, active).await.unwrap();
        assert_eq!(
            title_now,
            Some(format!("flowmux - {expected}")),
            "window title should follow the newly-active tab — initial was {initial:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn open_tig_dispatch_adds_active_tab_to_target_pane_with_its_cwd() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-open-tig");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let workspace = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let initial = store.get_workspace(workspace).await.unwrap();
        let pane = initial.surfaces[0].root_pane.first_leaf_id().unwrap();
        let initial_surface = initial.surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.OpenTig")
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
        controller.render_workspace(&initial);
        controller.focused_pane.set(Some(pane));

        controller.dispatch(GtkCommand::OpenTig { pane }).await;

        let updated = store.get_workspace(workspace).await.unwrap();
        let content = updated.surfaces[0]
            .root_pane
            .find_leaf_content(pane)
            .expect("target pane should remain present");
        let PaneContent::Tabs { active, surfaces } = content else {
            panic!("target pane should contain tabs");
        };
        assert_eq!(surfaces.len(), 2);
        assert_ne!(active, initial_surface);
        let tig_surface = surfaces
            .iter()
            .find(|surface| surface.id == active)
            .expect("new tig tab should be active");
        assert!(matches!(
            &tig_surface.kind,
            SurfaceKind::Terminal { cwd: Some(cwd), .. } if cwd == &root
        ));
        assert!(controller
            .pane_registry
            .borrow()
            .terminals
            .contains_key(&active));
    }

    /// ActivateSurface dispatch alone recomputes the window title from the active tab.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn activate_surface_dispatch_refreshes_window_title() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-window-title-activate");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let original_surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let (_, browser) = store
            .add_browser_surface_to_pane(pane, "https://docs.test".into())
            .await
            .unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.WindowTitleActivate")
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
        let ws = store.get_workspace(ws_id).await.unwrap();
        controller.render_workspace(&ws);
        controller.focused_pane.set(Some(pane));

        controller
            .dispatch(GtkCommand::ActivateSurface {
                pane,
                surface: original_surface,
                ack: None,
            })
            .await;
        let term_title = store.surface_title(pane, original_surface).await.unwrap();
        assert_eq!(
            controller.window.title().map(|s| s.to_string()),
            Some(format!("flowmux - {term_title}"))
        );

        controller
            .dispatch(GtkCommand::ActivateSurface {
                pane,
                surface: browser,
                ack: None,
            })
            .await;
        // add_browser_surface_to_pane stores browser surfaces as "Browser".
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux - Browser")
        );
    }

    /// Verify that ReorderSurface dispatch updates both store and PaneRegistry,
    /// preserves the active tab, treats same-position moves as no-ops, and does
    /// not affect tabs in other panes.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn reorder_surface_dispatch_updates_store_and_widget_order() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-reorder-surface");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let first = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let (_, second) = store
            .add_terminal_surface_to_pane(pane, None)
            .await
            .unwrap();
        let (_, browser) = store
            .add_browser_surface_to_pane(pane, "https://three.test".into())
            .await
            .unwrap();
        // Restore the active tab to first; the browser was added last and became active.
        store.set_active_surface(pane, first).await;

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.ReorderSurface")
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
        let ws = store.get_workspace(ws_id).await.unwrap();
        controller.render_workspace(&ws);

        // first (index 0) -> last (index 2).
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ReorderSurface {
                pane,
                surface: first,
                target_index: 2,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        // Check store-side order.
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
            vec![second, browser, first],
            "store reorder failed"
        );
        // The active tab remains first.
        assert_eq!(*active, first);

        // Dispatch same-position again -> store returns None, so widgets stay unchanged.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ReorderSurface {
                pane,
                surface: first,
                target_index: 2,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();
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
            vec![second, browser, first]
        );

        // Out-of-range index clamps to the end, which is its current position, so no-op.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ReorderSurface {
                pane,
                surface: first,
                target_index: 999,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        // Move browser, currently in the middle, to the front.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ReorderSurface {
                pane,
                surface: browser,
                target_index: 0,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();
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
            vec![browser, second, first]
        );
        // Active remains first.
        assert_eq!(*active, first);
    }

    /// `poll_terminal_cwds` is the safety net for shells without OSC 7. Directly
    /// calling it should update store/tab labels for registered (pane, surface,
    /// cwd) entries and no-op when nothing changed. This is the body called by
    /// the one-second timer handler (`install_cwd_polling_fallback`) each tick.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn poll_terminal_cwds_picks_up_changes_without_osc7_event() {
        adw::init().expect("libadwaita should initialize in GTK test");
        // Folder names must still differ after 15-character truncation, so make
        // their prefixes different enough for assert_ne! to be meaningful.
        let initial = std::env::temp_dir().join("alpha-poll-cwd");
        std::fs::create_dir_all(&initial).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), initial.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CwdPoll")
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
        controller.render_workspace(&ws);
        controller.focused_pane.set(Some(pane));

        // With no change, poll is a no-op because store update_surface_cwd returns
        // false. Dispatch the same cwd again to confirm the flow stays intact.
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane,
                surface,
                cwd: initial.clone(),
            })
            .await;
        let stable = store.surface_title(pane, surface).await;

        // Simulate poll discovering a new cwd by dispatching TerminalCwdChanged.
        // It goes through the same update_terminal_cwd path as the poll body.
        let next = std::env::temp_dir().join("bravo-poll-cwd");
        std::fs::create_dir_all(&next).unwrap();
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane,
                surface,
                cwd: next.clone(),
            })
            .await;
        let updated = store.surface_title(pane, surface).await;
        assert_ne!(stable, updated, "tab label updates to the new folder name");
        assert_eq!(updated.as_deref(), Some("bravo-poll-cwd"));
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux - bravo-poll-cwd")
        );

        // poll_terminal_cwds is the OSC-7-less safety net: it reads each pane's
        // real cwd (the shell spawned in `initial` and emitted no OSC 7, so
        // /proc/<pid>/cwd reports `initial`). Polling reconciles the label from
        // the simulated event back to the shell's actual directory.
        controller.poll_terminal_cwds().await;
        let polled = store.surface_title(pane, surface).await;
        assert_eq!(
            polled.as_deref(),
            Some("alpha-poll-cwd"),
            "poll reflects the shell's real cwd via /proc when no OSC 7 was emitted"
        );

        // A second poll with no real cwd change is a no-op (store reports no
        // change, so the label and window title stay put).
        controller.poll_terminal_cwds().await;
        assert_eq!(
            store.surface_title(pane, surface).await,
            polled,
            "a second poll with no real change leaves the label unchanged"
        );
    }

    /// Regression guard: OSC 0/2 titles from external programs such as vi or
    /// claude must not be reverted to the folder name by the one-second cwd
    /// polling fallback. poll_terminal_cwds passes the same cwd each tick, so
    /// that path must never touch `surface.title`.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn program_title_persists_until_agent_exit_without_cwd_change() {
        use vte::prelude::TerminalExt;

        async fn dispatch_title_event(
            controller: &WindowController,
            rx: &crate::bridge::BridgeReceiver,
            expected: &str,
        ) {
            glib::future_with_timeout(Duration::from_secs(5), async {
                loop {
                    let command = rx.recv().await.expect("title bridge must stay open");
                    if let GtkCommand::TerminalTitleChanged { title, .. } = &command {
                        let matched = title == expected;
                        controller.dispatch(command).await;
                        if matched {
                            break;
                        }
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for OSC title {expected:?}"));
            wait_for_agent_display_refresh(controller).await;
        }

        adw::init().expect("libadwaita should initialize in GTK test");
        let cwd = std::env::temp_dir().join("flowmux-program-title-poll");
        std::fs::create_dir_all(&cwd).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store.create_workspace(Some("ui".into()), cwd.clone()).await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();

        let (bridge, rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.ProgramTitlePoll")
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
        // Keep a live child for /proc cwd polling without login-shell startup
        // OSC titles racing the synthetic program titles below.
        controller.options.borrow_mut().default_shell = Some("/bin/cat".into());
        controller.render_workspace(&ws);
        controller.focused_pane.set(Some(pane));
        controller.dispatch(GtkCommand::RefreshWindowTitle).await;

        // Use actual VTE OSC parsing, including its duplicate-title coalescer.
        let terminal = controller.pane_registry.borrow().terminals[&surface].clone();
        glib::future_with_timeout(Duration::from_secs(5), async {
            while terminal.pid.get().is_none() {
                glib::timeout_future(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("fixture process must start before polling");
        // Keep the synthetic agent alive through real /bin/cat process polls;
        // release its PID only when simulating exit below.
        let mut presence = flowmux_core::AgentPresence::new(
            "claude",
            flowmux_core::AgentActivity::Idle,
            Some(std::process::id()),
        );
        presence.source = Some(flowmux_core::AGENT_SOURCE_PROC.into());
        store
            .set_agent_activity(surface, Some(presence.clone()))
            .await;
        terminal.widget.feed(b"\x1b]2;Claude Code\x07");
        dispatch_title_event(&controller, &rx, "Claude Code").await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("Claude Code")
        );
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux - Claude Code")
        );

        // Polling fires now and sees the same cwd because the program did not cd.
        // Running polling twice in a row must not disturb the title.
        controller.poll_terminal_cwds().await;
        controller.poll_terminal_cwds().await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("Claude Code"),
            "program titles must not be reverted to folder names by cwd polling",
        );
        assert_eq!(
            controller.window.title().map(|s| s.to_string()).as_deref(),
            Some("flowmux - Claude Code")
        );

        // Ctrl+C may not emit OSC titles or leave an alternate screen. Process
        // teardown must restore every displayed name even though cwd is unchanged.
        presence.pid = None;
        store
            .set_agent_activity(surface, Some(presence.clone()))
            .await;
        assert_eq!(
            store.reconcile_process_agents(&[(surface, None)]).await,
            vec![(ws_id, None)]
        );
        controller
            .dispatch(GtkCommand::SetAgentStatus { workspace: ws_id })
            .await;
        let restored = flowmux_core::terminal_tab_title_for_cwd(Some(&cwd));
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some(restored.as_str())
        );
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .surface_title_text(surface)
                .as_deref(),
            Some(restored.as_str())
        );
        assert_eq!(
            controller.window.title().as_deref(),
            Some(format!("flowmux - {restored}").as_str())
        );
        assert_eq!(
            store.get_workspace(ws_id).await.unwrap().name,
            "flowmux-program-title-poll"
        );
        assert!(controller
            .sidebar
            .workspace_titles()
            .borrow()
            .iter()
            .any(|(id, title)| *id == ws_id && title == "flowmux-program-title-poll"));

        dispatch_title_event(&controller, &rx, &restored).await;
        assert_eq!(
            terminal.widget.window_title().as_deref(),
            Some(restored.as_str())
        );

        // The same agent title must be delivered again on restart.
        presence.pid = Some(std::process::id());
        store
            .set_agent_activity(surface, Some(presence.clone()))
            .await;
        terminal.widget.feed(b"\x1b]2;Claude Code\x07");
        dispatch_title_event(&controller, &rx, "Claude Code").await;
        controller.poll_agent_processes().await;
        assert_eq!(
            store.get_workspace(ws_id).await.unwrap().name,
            "Claude Code"
        );
        presence.pid = None;
        store.set_agent_activity(surface, Some(presence)).await;
        store.reconcile_process_agents(&[(surface, None)]).await;
        controller
            .dispatch(GtkCommand::SetAgentStatus { workspace: ws_id })
            .await;

        // A later cd continues to update the restored folder label.
        let next = std::env::temp_dir().join("flowmux-program-title-after");
        std::fs::create_dir_all(&next).unwrap();
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane,
                surface,
                cwd: next.clone(),
            })
            .await;
        assert_eq!(
            store.surface_title(pane, surface).await.as_deref(),
            Some("flowmux-program-t...")
        );
    }

    /// Regression guard: the Alt+arrow candidate filter must only consider panes
    /// inside the same workspace. Verify PaneRegistry::pane_ids_in_workspace
    /// filters out panes from other workspaces, because focus_in_direction builds
    /// its candidate list through this function.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn pane_ids_in_workspace_isolates_other_workspaces() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root_a = std::env::temp_dir().join("flowmux-ws-iso-a");
        let root_b = std::env::temp_dir().join("flowmux-ws-iso-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_a_id = store.create_workspace(Some("a".into()), root_a).await;
        let ws_b_id = store.create_workspace(Some("b".into()), root_b).await;
        let ws_a = store.get_workspace(ws_a_id).await.unwrap();
        let ws_b = store.get_workspace(ws_b_id).await.unwrap();
        let pane_a = ws_a.surfaces[0].root_pane.first_leaf_id().unwrap();
        let pane_b = ws_b.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.WsIsolation")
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
        controller.render_workspace(&ws_a);
        controller.render_workspace(&ws_b);

        let r = controller.pane_registry.borrow();
        let in_a: std::collections::HashSet<_> = r.pane_ids_in_workspace(ws_a_id).collect();
        let in_b: std::collections::HashSet<_> = r.pane_ids_in_workspace(ws_b_id).collect();

        assert!(in_a.contains(&pane_a));
        assert!(
            !in_a.contains(&pane_b),
            "ws_a candidates must not include ws_b panes"
        );
        assert!(in_b.contains(&pane_b));
        assert!(
            !in_b.contains(&pane_a),
            "ws_b candidates must not include ws_a panes"
        );
        assert_eq!(r.workspace_of_pane(pane_a), Some(ws_a_id));
        assert_eq!(r.workspace_of_pane(pane_b), Some(ws_b_id));
    }

    /// If the user clicks only a workspace in the side panel and focused_pane is
    /// None, pressing any Alt+arrow direction should make the dispatcher focus
    /// the active workspace's first leaf pane.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn focus_direction_from_none_falls_back_to_first_leaf_of_active_workspace() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-focus-fallback");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store.create_workspace(Some("ui".into()), root).await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let first_leaf = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        store.set_active_workspace(Some(ws_id)).await;

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.FocusFallback")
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
        controller.render_workspace(&ws);
        // Reproduce a state where the user clicked a workspace but no pane is focused yet.
        controller.focused_pane.set(None);

        controller
            .dispatch(GtkCommand::FocusDirection {
                from: None,
                dir: FocusDir::Left,
            })
            .await;
        // grab_focus runs inside the idle_add_local_once queued by
        // focus_first_leaf_of. The idle queue is FIFO, so queueing another idle
        // and waiting on a oneshot means the earlier grab_focus has already run,
        // without manually iterating the main loop in an async GTK test.
        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(
            controller.focused_pane.get(),
            Some(first_leaf),
            "focused_pane should become the active workspace's first leaf",
        );
    }

    /// Regression guard: with multiple workspaces, clicking the second workspace
    /// in the side panel and pressing Alt+arrow used to focus a pane in the
    /// first workspace and start movement from there.
    ///
    /// Side-panel clicks dispatch GtkCommand::ActivateWorkspace, and the
    /// dispatcher calls activate_workspace. Inside it, focus_first_leaf_of queues
    /// grab_focus on the new workspace's first leaf; that grab_focus updates
    /// focused_pane through on_focus. If this flow breaks, focused_pane still
    /// points at the previous workspace and Alt+arrow starts from the wrong pane.
    #[test]
    fn file_browser_return_pane_prefers_saved_source_when_no_pane_is_focused() {
        let focused = PaneId::new();
        let source = PaneId::new();

        assert_eq!(file_browser_return_pane(None, Some(source)), Some(source));
        assert_eq!(
            file_browser_return_pane(Some(focused), Some(source)),
            Some(source)
        );
        assert_eq!(file_browser_return_pane(Some(focused), None), Some(focused));
    }

    fn sample_worktree_list(root: &str) -> WorktreeList {
        let root = PathBuf::from(root);
        WorktreeList {
            repository_root: root.clone(),
            current_worktree: root.clone(),
            items: vec![WorktreeInfo {
                path: root,
                branch: Some("main".into()),
                head: "1234567890abcdef".into(),
                commit_subject: Some("sample commit".into()),
                commit_time: Some(1_700_000_000),
                changes: Some(WorktreeChanges::default()),
                is_main: true,
                is_current: true,
                is_bare: false,
                lock_reason: None,
                prunable_reason: None,
            }],
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stale_worktree_result_cannot_replace_newer_repository() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeStale").await;
        controller.worktrees.panel.show_loading();
        controller.worktrees.source_pane.set(Some(pane));
        controller.worktrees.generation.set(2);

        controller
            .apply_worktrees_loaded(1, Ok(sample_worktree_list("/old")))
            .await;
        assert_ne!(
            controller.worktrees.panel.repository_name(),
            Some("old".into())
        );

        controller
            .apply_worktrees_loaded(2, Ok(sample_worktree_list("/new")))
            .await;
        assert_eq!(
            controller.worktrees.panel.repository_name(),
            Some("new".into())
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn duplicate_worktree_refresh_is_coalesced_while_loading() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeRefreshCoalesce")
                .await;
        let start = controller.file_browser_root_for_pane(pane).await.unwrap();
        let start = std::fs::canonicalize(&start).unwrap_or(start);
        controller.worktrees.panel.show_loading();
        controller.worktrees.source_pane.set(Some(pane));
        *controller.worktrees.source_directory.borrow_mut() = Some(start);
        controller.worktrees.loading.set(true);
        controller.worktrees.generation.set(7);

        controller.refresh_worktrees(true).await;

        assert_eq!(controller.worktrees.generation.get(), 7);

        controller.worktrees.loading.set(false);
        controller.refresh_worktrees(true).await;
        assert_eq!(controller.worktrees.generation.get(), 8);
        assert!(!controller.worktrees.loading.get());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn refreshed_worktree_rows_preserve_inflight_removal() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeRemovalRefresh")
                .await;
        let list = sample_worktree_list("/repo");
        let path = list.items[0].path.clone();
        controller
            .worktrees
            .removals_in_progress
            .borrow_mut()
            .insert(path.clone());
        controller.worktrees.panel.show_loading();
        controller.worktrees.source_pane.set(Some(pane));
        controller.worktrees.generation.set(1);

        controller.apply_worktrees_loaded(1, Ok(list)).await;

        assert!(
            controller
                .worktrees
                .panel
                .row_for_path(&path)
                .unwrap()
                .operation_in_progress
        );
        drop(controller);
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn right_tool_layout_places_worktrees_before_file_browser() {
        let (controller, _workspace, _pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeLayout").await;
        assert_eq!(
            controller.right_tool_order_for_test(),
            ["content", "worktrees", "sessions", "files"]
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn alt_right_enters_worktrees_then_files_and_alt_left_reverses() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeFocusOrder").await;
        controller.worktrees.panel.widget().set_visible(true);
        controller.file_browser.panel.widget().set_visible(true);
        controller.window.set_default_size(900, 600);
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
        controller.focused_pane.set(Some(pane));
        controller.worktrees.source_pane.set(Some(pane));
        controller.file_browser.source_pane.set(Some(pane));

        controller
            .focus_direction_from_command(Some(pane), FocusDir::Right)
            .await;
        assert!(controller.worktrees.active.get());
        assert!(!controller.file_browser.active.get());

        controller
            .focus_direction_from_command(Some(pane), FocusDir::Right)
            .await;
        assert!(!controller.worktrees.active.get());
        assert!(controller.file_browser.active.get());

        controller.focus_out_of_file_browser(FocusDir::Left);
        assert!(controller.worktrees.active.get());
        assert!(!controller.file_browser.active.get());

        controller.focus_out_of_worktree_panel(FocusDir::Left);
        assert!(!controller.worktrees.active.get());
        assert_eq!(controller.focused_pane.get(), Some(pane));
        controller.window.close();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closed_worktree_panel_is_skipped() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeFocusSkip").await;
        controller.worktrees.panel.widget().set_visible(false);
        controller.file_browser.panel.widget().set_visible(true);
        controller.window.set_default_size(900, 600);
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
        controller.focused_pane.set(Some(pane));
        controller
            .focus_direction_from_command(Some(pane), FocusDir::Right)
            .await;
        assert!(controller.file_browser.active.get());
        controller.window.close();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn toggle_worktree_panel_command_shows_and_hides_for_focused_pane() {
        let (controller, _workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorktreeToggle").await;
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
        controller.focused_pane.set(Some(pane));

        controller
            .dispatch(GtkCommand::ToggleWorktreePanel { pane: None })
            .await;
        assert_eq!(
            controller.worktrees.source_pane.get(),
            Some(pane),
            "toggle command did not record its focused source pane"
        );
        assert!(
            controller.worktrees.panel.is_open(),
            "toggle command did not enter the panel's open state"
        );
        assert!(
            controller.worktrees.panel.widget().is_visible(),
            "toggle command recorded its source but did not reveal the panel"
        );

        controller
            .dispatch(GtkCommand::ToggleWorktreePanel { pane: None })
            .await;
        assert!(!controller.worktrees.panel.widget().is_visible());
        assert_eq!(controller.focused_pane.get(), Some(pane));
        controller.window.close();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_focus_out_left_restores_saved_source_focus() {
        let (controller, _ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserFocusOut").await;

        controller.file_browser.source_pane.set(Some(pane));
        controller.focused_pane.set(None);

        controller.focus_out_of_file_browser(FocusDir::Left);

        assert_eq!(controller.focused_pane.get(), Some(pane));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_focus_direction_command_uses_file_browser_focus_out() {
        let (controller, _ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserFocusCommand")
                .await;

        controller.file_browser.panel.widget().set_visible(true);
        controller.file_browser.source_pane.set(Some(pane));

        // No pane focused (e.g. after a side-panel click): the global FocusDirection
        // command is the only way out of the browser, so it must focus-out.
        controller.file_browser.active.set(true);
        controller.focused_pane.set(None);
        controller
            .dispatch(GtkCommand::FocusDirection {
                from: None,
                dir: FocusDir::Left,
            })
            .await;

        assert_eq!(controller.focused_pane.get(), Some(pane));
        assert!(!controller.file_browser.active.get());
    }

    /// Regression: with a pane focused and the browser merely open, the first
    /// Alt+Right must move INTO the browser. The old guard ran a no-op focus-out
    /// when `from == source_pane`, which swallowed the first press (double-press bug).
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_alt_right_enters_browser_on_first_press() {
        let (controller, _ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserAltRightIn").await;

        controller.window.set_default_size(900, 600);
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;

        controller.file_browser.panel.widget().set_visible(true);
        controller.file_browser.source_pane.set(Some(pane));
        // Panel open but the terminal pane holds focus: active is false.
        controller.file_browser.active.set(false);
        controller.focused_pane.set(Some(pane));

        controller
            .dispatch(GtkCommand::FocusDirection {
                from: Some(pane),
                dir: FocusDir::Right,
            })
            .await;

        // First Alt+Right enters the browser: focus_file_browser sets active true.
        // The old buggy guard ran a no-op focus-out instead, needing a second press.
        assert!(controller.file_browser.active.get());
        assert_eq!(controller.file_browser.source_pane.get(), Some(pane));
    }

    /// With two side-by-side panes and the browser docked on the right, Alt+Left
    /// out of the browser lands on the adjacent (source) pane — the one touching
    /// the browser — not its far-side neighbour.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_alt_left_focuses_adjacent_source_pane() {
        let (controller, _ws_id, pane_a) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserAltLeft").await;
        let (split_ack, split_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitFocused {
                pane: pane_a,
                direction: SplitDirection::Vertical,
                ack: split_ack,
            })
            .await;
        let pane_b = split_rx
            .await
            .expect("split ack should be sent")
            .expect("split should succeed");

        controller.window.set_default_size(900, 600);
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;

        // Browser opened from pane_b (the right pane, adjacent to the browser).
        controller.file_browser.source_pane.set(Some(pane_b));
        controller.file_browser.active.set(true);
        controller.focused_pane.set(Some(pane_b));

        controller.focus_out_of_file_browser(FocusDir::Left);

        // Lands on the adjacent pane_b, not its left neighbour pane_a.
        assert_eq!(controller.focused_pane.get(), Some(pane_b));
        assert!(!controller.file_browser.active.get());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_state_is_scoped_per_pane() {
        let (controller, ws_id, pane_a) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserPaneState").await;
        let (split_ack, split_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitFocused {
                pane: pane_a,
                direction: SplitDirection::Vertical,
                ack: split_ack,
            })
            .await;
        let pane_b = split_rx
            .await
            .expect("split ack should be sent")
            .expect("split should create a second pane");
        let ws = controller.store.get_workspace(ws_id).await.unwrap();
        let surface_a = ws.surfaces[0].root_pane.active_surface_id(pane_a).unwrap();
        let surface_b = ws.surfaces[0].root_pane.active_surface_id(pane_b).unwrap();

        let root_a = std::env::temp_dir().join("flowmux-file-browser-pane-state-a");
        let root_b = std::env::temp_dir().join("flowmux-file-browser-pane-state-b");
        std::fs::create_dir_all(root_a.join("expanded-a")).unwrap();
        std::fs::write(root_a.join("expanded-a/child.txt"), "child").unwrap();
        std::fs::write(root_a.join("a.txt"), "a").unwrap();
        std::fs::create_dir_all(root_b.join("expanded-b")).unwrap();
        std::fs::write(root_b.join("expanded-b/child.txt"), "child").unwrap();
        std::fs::write(root_b.join("b.txt"), "b").unwrap();
        controller
            .store
            .update_surface_cwd(pane_a, surface_a, root_a.clone())
            .await;
        controller
            .store
            .update_surface_cwd(pane_b, surface_b, root_b.clone())
            .await;
        let ws = controller.store.get_workspace(ws_id).await.unwrap();
        controller.render_workspace(&ws);
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane: pane_a,
                surface: surface_a,
                cwd: root_a.clone(),
            })
            .await;
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane: pane_b,
                surface: surface_b,
                cwd: root_b.clone(),
            })
            .await;
        let registry_surface_a = controller
            .pane_registry
            .borrow()
            .active_surface(pane_a)
            .unwrap();
        let registry_surface_b = controller
            .pane_registry
            .borrow()
            .active_surface(pane_b)
            .unwrap();
        controller
            .pane_registry
            .borrow_mut()
            .terminals
            .remove(&registry_surface_a);
        controller
            .pane_registry
            .borrow_mut()
            .terminals
            .remove(&registry_surface_b);

        controller.file_browser.pane_states.borrow_mut().insert(
            pane_a,
            FileBrowserPaneState {
                root: Some(root_a.clone()),
                expanded: std::collections::HashSet::from([root_a.join("expanded-a")]),
                focused: Some(root_a.join("expanded-a")),
                selected: std::collections::HashSet::from([root_a.join("expanded-a")]),
                selection_anchor: Some(root_a.join("expanded-a")),
                scroll_value: 0.0,
            },
        );
        controller.file_browser.pane_states.borrow_mut().insert(
            pane_b,
            FileBrowserPaneState {
                root: Some(root_b.clone()),
                expanded: std::collections::HashSet::new(),
                focused: Some(root_b.join("b.txt")),
                selected: std::collections::HashSet::from([root_b.join("b.txt")]),
                selection_anchor: Some(root_b.join("b.txt")),
                scroll_value: 0.0,
            },
        );

        controller.show_file_browser_for_pane(pane_a).await;
        let state_a = controller.file_browser.panel.pane_state();
        assert_eq!(state_a.root, Some(root_a.clone()));
        assert_eq!(state_a.focused, Some(root_a.join("expanded-a")));
        assert!(state_a.expanded.contains(&root_a.join("expanded-a")));

        controller.show_file_browser_for_pane(pane_b).await;
        let state_b = controller.file_browser.panel.pane_state();
        assert_eq!(state_b.root, Some(root_b.clone()));
        assert_eq!(state_b.focused, Some(root_b.join("b.txt")));
        assert!(!state_b.expanded.contains(&root_a.join("expanded-a")));
        assert!(!state_b.expanded.contains(&root_b.join("expanded-b")));

        controller.show_file_browser_for_pane(pane_a).await;
        let state_a_again = controller.file_browser.panel.pane_state();
        assert_eq!(state_a_again.focused, Some(root_a.join("expanded-a")));
        assert!(state_a_again.expanded.contains(&root_a.join("expanded-a")));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_uses_active_editor_root_over_inactive_terminal_cwd() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let workspace_root = std::env::temp_dir().join("flowmux-editor-browser-root");
        let terminal_cwd = std::env::temp_dir().join("flowmux-editor-browser-terminal-cwd");
        std::fs::create_dir_all(&workspace_root).unwrap();
        std::fs::create_dir_all(&terminal_cwd).unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("editor-root".into()), workspace_root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let terminal = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        store
            .update_surface_cwd(pane, terminal, terminal_cwd.clone())
            .await;
        store
            .add_editor_surface_to_pane(pane, workspace_root.clone())
            .await
            .expect("editor surface should be added");

        let ws = store.get_workspace(ws_id).await.unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.EditorFileBrowserRoot")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let controller = WindowController::new(
            &app,
            store,
            Arc::new(ResolvedTheme::load()),
            bridge,
            gtk::CssProvider::new(),
            None,
        );
        controller.render_workspace(&ws);

        assert_eq!(
            controller.pane_registry.borrow().current_dir_for_pane(pane),
            Some(terminal_cwd),
            "the inactive terminal must reproduce the competing cwd"
        );
        assert_eq!(
            controller.file_browser_root_for_pane(pane).await,
            Some(workspace_root.clone())
        );
        controller.show_file_browser_for_pane(pane).await;
        assert_eq!(
            controller.file_browser.panel.pane_state().root,
            Some(workspace_root.clone())
        );
        assert!(controller.pane_registry.borrow().editors.is_empty());
        controller.window.present();
        glib::future_with_timeout(Duration::from_secs(10), async {
            while !controller.file_browser.panel.widget().is_mapped() {
                glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("file browser must be visible");
        assert_eq!(
            controller.file_browser.panel.pane_state().root,
            Some(workspace_root)
        );
        controller.window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn restored_web_tabs_survive_reorder_failed_move_cross_workspace_move_and_split() {
        for browser in [true, false] {
            let (controller, workspace, source) = build_single_workspace_controller(if browser {
                "com.flowmux.App.UiTest.DeferredBrowserMoves"
            } else {
                "com.flowmux.App.UiTest.DeferredEditorMoves"
            })
            .await;
            let root = controller
                .store
                .get_workspace(workspace)
                .await
                .unwrap()
                .local_root()
                .unwrap()
                .to_path_buf();
            let (_, surface) = if browser {
                controller
                    .store
                    .add_browser_surface_to_pane(source, "about:blank".into())
                    .await
                    .unwrap()
            } else {
                controller
                    .store
                    .add_editor_surface_to_pane(source, root.clone())
                    .await
                    .unwrap()
            };
            controller
                .rerender_workspace(&controller.store.get_workspace(workspace).await.unwrap());
            let placeholder = controller
                .pane_registry
                .borrow()
                .stack_for_pane(source)
                .unwrap()
                .child_by_name(&surface.to_string())
                .unwrap();
            controller
                .move_surface(source, surface, None, source, 0)
                .await
                .unwrap();
            assert!(controller
                .move_surface(source, surface, None, PaneId::new(), 0)
                .await
                .is_err());
            assert_eq!(
                controller
                    .pane_registry
                    .borrow()
                    .stack_for_pane(source)
                    .unwrap()
                    .child_by_name(&surface.to_string()),
                Some(placeholder.clone())
            );

            let target_workspace = controller
                .store
                .create_workspace(Some("target".into()), root)
                .await;
            let target_state = controller
                .store
                .get_workspace(target_workspace)
                .await
                .unwrap();
            let target = target_state.surfaces[0].root_pane.first_leaf_id().unwrap();
            controller.render_workspace(&target_state);
            controller
                .move_surface(source, surface, None, target, usize::MAX)
                .await
                .unwrap();
            let live = controller
                .pane_registry
                .borrow()
                .stack_for_pane(target)
                .unwrap()
                .child_by_name(&surface.to_string())
                .unwrap();
            assert_ne!(
                live, placeholder,
                "moving a deferred tab must materialize it"
            );
            assert_eq!(
                controller
                    .pane_registry
                    .borrow()
                    .surface_workspace
                    .get(&surface),
                Some(&target_workspace)
            );
            controller
                .move_surface(target, surface, None, source, usize::MAX)
                .await
                .unwrap();
            assert_eq!(
                controller
                    .pane_registry
                    .borrow()
                    .stack_for_pane(source)
                    .unwrap()
                    .child_by_name(&surface.to_string()),
                Some(live.clone())
            );
            let (tx, rx) = oneshot::channel();
            controller
                .dispatch(GtkCommand::SplitSurfaceIntoPane {
                    src_pane: source,
                    surface,
                    surface_model: None,
                    dst_pane: source,
                    direction: flowmux_core::SplitDirection::Horizontal,
                    ack: tx,
                })
                .await;
            rx.await.unwrap().unwrap();
            let state = controller.store.get_workspace(workspace).await.unwrap();
            let split_pane = pane_of_surface(&state, surface).unwrap();
            assert_ne!(split_pane, source);
            assert_eq!(
                controller
                    .pane_registry
                    .borrow()
                    .stack_for_pane(split_pane)
                    .unwrap()
                    .child_by_name(&surface.to_string()),
                Some(live)
            );
            controller.window.destroy();
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn restored_active_web_tab_loads_on_map_without_loading_hidden_siblings() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.DeferredMapping").await;
        let root = controller
            .store
            .get_workspace(workspace)
            .await
            .unwrap()
            .local_root()
            .unwrap()
            .to_path_buf();
        let (_, browser) = controller
            .store
            .add_browser_surface_to_pane(pane, "about:blank".into())
            .await
            .unwrap();
        let (_, editor) = controller
            .store
            .add_editor_surface_to_pane(pane, root)
            .await
            .unwrap();
        controller
            .store
            .set_active_surface(pane, browser)
            .await
            .unwrap();
        controller.rerender_workspace(&controller.store.get_workspace(workspace).await.unwrap());
        assert!(!controller
            .pane_registry
            .borrow()
            .browsers
            .contains_key(&browser));
        assert!(!controller
            .pane_registry
            .borrow()
            .editors
            .contains_key(&editor));
        controller.window.present();
        glib::future_with_timeout(Duration::from_secs(10), async {
            while !controller
                .pane_registry
                .borrow()
                .browsers
                .contains_key(&browser)
            {
                glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("mapping the restored active tab must initialize it");
        assert!(!controller
            .pane_registry
            .borrow()
            .editors
            .contains_key(&editor));
        controller.window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn restored_editor_uses_theme_changed_before_first_activation() {
        use webkit6::prelude::*;

        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.DeferredEditorTheme").await;
        let style = adw::StyleManager::default();
        style.set_color_scheme(adw::ColorScheme::Default);
        let dark = flowmux_config::options::Options {
            theme: Some("one-dark".into()),
            ..Default::default()
        };
        controller.apply_runtime_theme(&dark);
        // Native chrome follows the terminal theme; only web pages follow the system.
        assert_eq!(style.color_scheme(), adw::ColorScheme::ForceDark);
        let root = controller
            .store
            .get_workspace(workspace)
            .await
            .unwrap()
            .local_root()
            .unwrap()
            .to_path_buf();
        let (_, surface) = controller
            .store
            .add_editor_surface_to_pane(pane, root)
            .await
            .unwrap();
        controller.rerender_workspace(&controller.store.get_workspace(workspace).await.unwrap());
        assert!(!controller
            .pane_registry
            .borrow()
            .editors
            .contains_key(&surface));

        let light = flowmux_config::options::Options {
            theme: Some("github-light".into()),
            ..Default::default()
        };
        *controller.options.borrow_mut() = light.clone();
        controller.apply_runtime_theme(&light);
        assert_eq!(style.color_scheme(), adw::ColorScheme::ForceLight);
        controller
            .activate_surface_now(pane, surface)
            .await
            .unwrap();
        let view = controller.pane_registry.borrow().editors[&surface]
            .focus_widget()
            .downcast::<webkit6::WebView>()
            .unwrap();
        controller.window.present();
        let expected = controller
            .current_theme()
            .editor_appearance(&light)
            .background;
        glib::future_with_timeout(Duration::from_secs(20), async {
            loop {
                if let Ok(value) = view
                    .evaluate_javascript_future(
                        "document.documentElement.style.getPropertyValue('--ink')",
                        None,
                        None,
                    )
                    .await
                {
                    if !value.to_str().is_empty() {
                        assert_eq!(value.to_str().as_str(), expected);
                        break;
                    }
                }
                glib::timeout_future(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("restored editor must render with the current theme");
        controller.window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn editor_session_refresh_updates_all_visible_names() {
        adw::init().expect("libadwaita should initialize in GTK test");
        assert_eq!(
            polling::EDITOR_SESSION_REFRESH_INTERVAL,
            Duration::from_millis(250)
        );

        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.EditorNameRefresh").await;
        let file = controller
            .store
            .get_workspace(ws_id)
            .await
            .unwrap()
            .local_root()
            .unwrap()
            .join("live-editor.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let (_, empty_tab) = controller
            .store
            .add_editor_surface_to_pane(pane, file.parent().unwrap().to_path_buf())
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(ws_id, pane, empty_tab, None)
            .await
            .unwrap();
        controller.focused_pane.set(Some(pane));
        controller.open_file_in_editor(file, Some(pane)).await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();

        assert_eq!(
            surface, empty_tab,
            "reuse the empty tab from an older session"
        );
        controller.persist_editor_sessions().await;

        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .surface_title_text(surface)
                .as_deref(),
            Some("live-editor.rs")
        );
        assert_eq!(
            controller
                .window
                .title()
                .map(|title| title.to_string())
                .as_deref(),
            Some("flowmux - live-editor.rs")
        );
        assert_eq!(
            controller.store.get_workspace(ws_id).await.unwrap().name,
            "live-editor.rs"
        );
        assert_eq!(
            controller
                .sidebar
                .workspace_titles()
                .borrow()
                .iter()
                .find(|(id, _)| *id == ws_id)
                .map(|(_, title)| title.as_str()),
            Some("live-editor.rs")
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_same_pane_root_refresh_does_not_rebuild_rows() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserRefreshNoop")
                .await;
        let ws = controller.store.get_workspace(ws_id).await.unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let root = std::env::temp_dir().join("flowmux-file-browser-refresh-noop");
        let next_root = std::env::temp_dir().join("flowmux-file-browser-refresh-noop-next");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&next_root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&next_root).unwrap();
        for index in 0..256 {
            std::fs::write(root.join(format!("file-{index}.txt")), "file").unwrap();
        }
        std::fs::write(next_root.join("next.txt"), "next").unwrap();

        controller
            .store
            .update_surface_cwd(pane, surface, root.clone())
            .await;
        controller
            .pane_registry
            .borrow_mut()
            .terminals
            .remove(&surface);

        controller.show_file_browser_for_pane(pane).await;
        let rebuild_count = controller.file_browser.panel.rebuild_count();
        assert!(rebuild_count > 0);

        controller.show_file_browser_for_pane(pane).await;
        assert_eq!(controller.file_browser.panel.rebuild_count(), rebuild_count);

        controller
            .store
            .update_surface_cwd(pane, surface, next_root.clone())
            .await;
        controller.show_file_browser_for_pane(pane).await;
        assert!(controller.file_browser.panel.rebuild_count() > rebuild_count);
    }

    /// The file browser re-roots on the focused pane's new cwd. Both cwd-change
    /// paths (OSC 7 TerminalCwdChanged and the poll fallback) funnel through
    /// refresh_file_browser_from_focus, so exercising it directly covers both.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_follows_focused_pane_cwd_change() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserFollowsCwd").await;
        let ws = controller.store.get_workspace(ws_id).await.unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();
        let root = std::env::temp_dir().join("flowmux-file-browser-follows-cwd");
        let next_root = std::env::temp_dir().join("flowmux-file-browser-follows-cwd-next");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&next_root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&next_root).unwrap();
        std::fs::write(root.join("here.txt"), "here").unwrap();
        std::fs::write(next_root.join("there.txt"), "there").unwrap();

        controller
            .store
            .update_surface_cwd(pane, surface, root.clone())
            .await;
        // Drop the live terminal so the root resolves from the stored cwd.
        controller
            .pane_registry
            .borrow_mut()
            .terminals
            .remove(&surface);

        controller.window.set_default_size(900, 600);
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;

        controller.focused_pane.set(Some(pane));
        controller.show_file_browser_for_pane(pane).await;
        assert!(controller.file_browser.panel.is_showing_root(&root));

        // The focused pane cd's: a cwd-change refresh must move the panel with it.
        controller
            .store
            .update_surface_cwd(pane, surface, next_root.clone())
            .await;
        controller.refresh_file_browser_from_focus().await;
        assert!(controller.file_browser.panel.is_showing_root(&next_root));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_follows_editor_tab_activation_in_same_pane() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let workspace = tempfile::tempdir().unwrap();
        let first_dir = workspace.path().join("first");
        let second_dir = workspace.path().join("second");
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&second_dir).unwrap();
        let first_file = first_dir.join("first.txt");
        let second_file = second_dir.join("second.txt");
        std::fs::write(&first_file, "first\n").unwrap();
        std::fs::write(&second_file, "second\n").unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("editor-tabs".into()), workspace.path().to_path_buf())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.EditorTabFileBrowser")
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
        controller.render_workspace(&ws);
        controller.focused_pane.set(Some(pane));
        controller.window.set_default_size(900, 600);
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;

        controller.open_file_in_editor(first_file, Some(pane)).await;
        let first_surface = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();
        controller
            .open_file_in_editor(second_file, Some(pane))
            .await;
        let second_surface = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();
        assert_ne!(first_surface, second_surface);

        controller.show_file_browser_for_pane(pane).await;
        assert!(controller.file_browser.panel.is_showing_root(&second_dir));

        controller
            .dispatch(GtkCommand::ActivateSurface {
                pane,
                surface: first_surface,
                ack: None,
            })
            .await;
        assert!(controller.file_browser.panel.is_showing_root(&first_dir));

        controller
            .dispatch(GtkCommand::ActivateSurface {
                pane,
                surface: second_surface,
                ack: None,
            })
            .await;
        assert!(controller.file_browser.panel.is_showing_root(&second_dir));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_opens_a_file_outside_the_static_workspace_root() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let workspace = tempfile::tempdir().unwrap();
        let current_dir = tempfile::tempdir().unwrap();
        let file = current_dir.path().join("current.txt");
        std::fs::write(&file, "current\n").unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("cwd-moved".into()), workspace.path().to_path_buf())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.EditorOutsideStaticRoot")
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
        controller.render_workspace(&ws);

        controller
            .open_file_in_editor(file.clone(), Some(pane))
            .await;

        assert_eq!(store.tab_count_in_pane(pane).await, Some(2));
        let surface = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(pane)
            .unwrap();
        let registry = controller.pane_registry.borrow();
        let editor = registry.editors.get(&surface).unwrap();
        assert_eq!(editor.workspace_root(), current_dir.path());
        assert_eq!(
            editor.session_state().active_file.as_deref(),
            Some(file.as_path())
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_browser_escape_hides_panel_and_restores_saved_source_focus() {
        let (controller, _ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FileBrowserEscape").await;

        controller.file_browser.source_pane.set(Some(pane));
        controller.focused_pane.set(None);
        controller.file_browser.panel.widget().set_visible(true);

        controller.close_file_browser_and_restore_focus();

        assert!(!controller.file_browser.panel.widget().is_visible());
        assert_eq!(controller.focused_pane.get(), Some(pane));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn clicking_second_workspace_moves_focus_into_it_so_alt_arrow_stays_there() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root_a = std::env::temp_dir().join("flowmux-ws-click-a");
        let root_b = std::env::temp_dir().join("flowmux-ws-click-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_a_id = store.create_workspace(Some("a".into()), root_a).await;
        let ws_b_id = store.create_workspace(Some("b".into()), root_b).await;
        let ws_a = store.get_workspace(ws_a_id).await.unwrap();
        let ws_b = store.get_workspace(ws_b_id).await.unwrap();
        let pane_a = ws_a.surfaces[0].root_pane.first_leaf_id().unwrap();
        let pane_b = ws_b.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.WsClickFocus")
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
        controller.render_workspace(&ws_a);
        controller.render_workspace(&ws_b);
        // User initially worked in ws_a, so focused_pane is ws_a's pane.
        controller.focused_pane.set(Some(pane_a));
        store.set_active_workspace(Some(ws_a_id)).await;

        // Clicking ws_b in the side panel dispatches GtkCommand::ActivateWorkspace.
        // Reproduce that same flow by dispatching directly.
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_b_id,
                ack: None,
            })
            .await;
        // Pass through one idle via oneshot to flush the idle queued by
        // activate_workspace's focus_first_leaf_of.
        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(
            controller.focused_pane.get(),
            Some(pane_b),
            "clicking ws_b in the side panel should focus ws_b's first leaf",
        );

        // At this point, even if Alt+arrow is pressed, focus_in_direction uses a
        // source pane from ws_b and the candidate filter stays within that
        // workspace. Confirm the source belongs to ws_b.
        let r = controller.pane_registry.borrow();
        assert_eq!(
            r.workspace_of_pane(controller.focused_pane.get().unwrap()),
            Some(ws_b_id),
            "Alt+arrow source pane should belong to ws_b",
        );
        let in_b: std::collections::HashSet<_> = r.pane_ids_in_workspace(ws_b_id).collect();
        assert!(in_b.contains(&pane_b));
        assert!(!in_b.contains(&pane_a));
    }

    // ===== Side-panel label/subtitle scenario =====

    #[test]
    fn shorten_cwd_path_keeps_last_three_components() {
        use std::path::Path;
        // 5 components -> last 3 with ... prefix.
        assert_eq!(
            shorten_cwd_path(Path::new("/home/junsu/dev/os/flowmux")),
            ".../dev/os/flowmux"
        );
        // Exactly 3 components -> unchanged.
        assert_eq!(
            shorten_cwd_path(Path::new("/dev/os/flowmux")),
            "/dev/os/flowmux"
        );
        // 2 components -> unchanged.
        assert_eq!(shorten_cwd_path(Path::new("/home/junsu")), "/home/junsu");
        // Single component / root.
        assert_eq!(shorten_cwd_path(Path::new("/tmp")), "/tmp");
        // Deeper paths still keep the last 3.
        assert_eq!(shorten_cwd_path(Path::new("/a/b/c/d/e/f/g")), ".../e/f/g");
    }

    #[test]
    fn focused_surface_full_title_reconstructs_full_folder_for_terminal() {
        // Even if surface.title is truncated for a long folder name, reconstruct
        // the full length from cwd.
        use flowmux_core::{PaneSurface, Surface, SurfaceId, SurfaceKind};
        let cwd = std::path::PathBuf::from("/tmp/DynamicGenerativeUI");
        let mut surface = PaneSurface::terminal(
            flowmux_core::terminal_tab_title_for_cwd(Some(&cwd)),
            Some(cwd.clone()),
        );
        // surface.title is truncated ("DynamicGenerati...").
        assert!(surface.title.ends_with("..."));
        let surface_id = surface.id;
        surface.title_locked = false;
        let pane_id = PaneId::new();
        let ws = flowmux_core::Workspace {
            id: WorkspaceId::new(),
            name: "any".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: cwd.clone(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: Some(cwd.clone()),
                },
                title: "main".into(),
                root_pane: flowmux_core::Pane::Leaf {
                    id: pane_id,
                    content: flowmux_core::PaneContent::Tabs {
                        active: surface_id,
                        surfaces: vec![surface],
                    },
                },
            }],
            color: None,
        };

        assert_eq!(
            focused_surface_full_title(&ws, pane_id).as_deref(),
            Some("DynamicGenerativeUI")
        );
    }

    #[test]
    fn focused_surface_full_title_respects_locked_or_osc_titles() {
        use flowmux_core::{PaneSurface, Surface, SurfaceId, SurfaceKind};
        // User rename to "MyName" sets title_locked=true. Use that label as the
        // workspace name candidate and do not overwrite it with the cwd folder.
        let cwd = std::path::PathBuf::from("/tmp/some-folder");
        let mut surface = PaneSurface::terminal("MyName", Some(cwd.clone()));
        surface.title_locked = true;
        let surface_id = surface.id;
        let pane_id = PaneId::new();
        let ws = flowmux_core::Workspace {
            id: WorkspaceId::new(),
            name: "any".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: cwd.clone(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: Some(cwd),
                },
                title: "main".into(),
                root_pane: flowmux_core::Pane::Leaf {
                    id: pane_id,
                    content: flowmux_core::PaneContent::Tabs {
                        active: surface_id,
                        surfaces: vec![surface],
                    },
                },
            }],
            color: None,
        };
        assert_eq!(
            focused_surface_full_title(&ws, pane_id).as_deref(),
            Some("MyName")
        );
    }

    #[test]
    fn collect_subtitle_lines_walks_mru_then_falls_back_to_tree() {
        // Three leaves in a split tree. When MRU contains only part of them, the
        // rest should be filled by tree DFS.
        use flowmux_core::{Pane, PaneContent, SplitDirection};
        let l_id = PaneId::new();
        let m_id = PaneId::new();
        let r_id = PaneId::new();
        let cwd_l = std::path::PathBuf::from("/tmp/L");
        let cwd_m = std::path::PathBuf::from("/tmp/M");
        let cwd_r = std::path::PathBuf::from("/tmp/R");
        let ws = flowmux_core::Workspace {
            id: WorkspaceId::new(),
            name: "any".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![flowmux_core::Surface {
                id: flowmux_core::SurfaceId::new(),
                kind: flowmux_core::SurfaceKind::Terminal {
                    shell: None,
                    cwd: None,
                },
                title: "main".into(),
                root_pane: Pane::Split {
                    id: PaneId::new(),
                    direction: SplitDirection::Vertical,
                    ratio: 0.5,
                    first: Box::new(Pane::Leaf {
                        id: l_id,
                        content: PaneContent::tabbed_terminal("L", Some(cwd_l.clone())),
                    }),
                    second: Box::new(Pane::Split {
                        id: PaneId::new(),
                        direction: SplitDirection::Horizontal,
                        ratio: 0.5,
                        first: Box::new(Pane::Leaf {
                            id: m_id,
                            content: PaneContent::tabbed_terminal("M", Some(cwd_m.clone())),
                        }),
                        second: Box::new(Pane::Leaf {
                            id: r_id,
                            content: PaneContent::tabbed_terminal("R", Some(cwd_r.clone())),
                        }),
                    }),
                },
            }],
            color: None,
        };

        // MRU only: when order is r -> m -> l, subtitles follow that order.
        let mru = vec![r_id, m_id, l_id];
        let lines = collect_subtitle_lines(&ws, &mru, 3);
        assert_eq!(
            lines,
            vec![
                shorten_cwd_path(&cwd_r),
                shorten_cwd_path(&cwd_m),
                shorten_cwd_path(&cwd_l),
            ]
        );

        // One MRU entry only -> fill the rest by left-first tree DFS.
        let mru = vec![r_id];
        let lines = collect_subtitle_lines(&ws, &mru, 3);
        assert_eq!(
            lines,
            vec![
                shorten_cwd_path(&cwd_r),
                shorten_cwd_path(&cwd_l),
                shorten_cwd_path(&cwd_m),
            ]
        );

        // Empty MRU -> all lines come from tree DFS.
        let lines = collect_subtitle_lines(&ws, &[], 3);
        assert_eq!(
            lines,
            vec![
                shorten_cwd_path(&cwd_l),
                shorten_cwd_path(&cwd_m),
                shorten_cwd_path(&cwd_r),
            ]
        );
    }

    /// A leaf whose active surface is a browser tab emits a `Browser-{tab name}`
    /// subtitle instead of cwd. Even when terminal and browser tabs share one
    /// leaf, only the currently active tab kind is considered.
    #[test]
    fn collect_subtitle_lines_uses_browser_prefix_for_browser_panes() {
        use flowmux_core::{Pane, PaneContent, PaneSurface, Surface, SurfaceId, SurfaceKind};
        let pane_id = PaneId::new();
        let term_surface = PaneSurface::terminal("dev", Some(std::path::PathBuf::from("/tmp/dev")));
        let browser_surface =
            PaneSurface::browser("DocsHome", "https://example.com/docs/home".into());
        let browser_active = browser_surface.id;
        let ws = flowmux_core::Workspace {
            id: WorkspaceId::new(),
            name: "any".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: None,
                },
                title: "main".into(),
                root_pane: Pane::Leaf {
                    id: pane_id,
                    content: PaneContent::Tabs {
                        active: browser_active,
                        surfaces: vec![term_surface, browser_surface],
                    },
                },
            }],
            color: None,
        };

        // Active browser -> one "Browser-DocsHome" line.
        let lines = collect_subtitle_lines(&ws, &[pane_id], 3);
        assert_eq!(lines, vec!["Browser-DocsHome".to_string()]);
        // Same with empty MRU; tree DFS reaches the same leaf.
        let lines = collect_subtitle_lines(&ws, &[], 3);
        assert_eq!(lines, vec!["Browser-DocsHome".to_string()]);
    }

    #[test]
    fn side_panel_lines_show_a_chats_directory() {
        let chat_pane = PaneId::new();
        let agent_pane = PaneId::new();
        let mut working = PaneSurface::chat("Claude".into(), "/tmp/agent chat".into());
        working.agent = Some(flowmux_core::AgentPresence::new(
            "claude",
            flowmux_core::AgentActivity::Running,
            None,
        ));
        let ws = test_workspace_with_leaves(vec![
            (
                chat_pane,
                PaneSurface::chat("Claude".into(), "/tmp/plain chat".into()),
            ),
            (agent_pane, working),
        ]);
        let details = workspace_row_details(&ws, &[agent_pane, chat_pane]);
        assert_eq!(details.agent_blocks.len(), 1);
        assert_eq!(
            details.agent_blocks[0].path.as_deref(),
            Some(shorten_cwd_path(std::path::Path::new("/tmp/agent chat")).as_str())
        );
        assert_eq!(
            details.path_lines,
            vec![shorten_cwd_path(std::path::Path::new("/tmp/plain chat"))]
        );
    }

    fn test_workspace_with_leaves(leaves: Vec<(PaneId, PaneSurface)>) -> Workspace {
        use flowmux_core::{Pane, PaneContent, SplitDirection};

        fn leaf(pane_id: PaneId, surface: PaneSurface) -> Pane {
            Pane::Leaf {
                id: pane_id,
                content: PaneContent::Tabs {
                    active: surface.id,
                    surfaces: vec![surface],
                },
            }
        }

        let root_pane = leaves
            .into_iter()
            .map(|(pane_id, surface)| leaf(pane_id, surface))
            .reduce(|first, second| Pane::Split {
                id: PaneId::new(),
                direction: SplitDirection::Vertical,
                ratio: 0.5,
                first: Box::new(first),
                second: Box::new(second),
            })
            .expect("test workspace needs at least one leaf");

        Workspace {
            id: WorkspaceId::new(),
            name: "any".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: None,
                },
                title: "main".into(),
                root_pane,
            }],
            color: None,
        }
    }

    fn test_terminal_surface(
        title: &str,
        cwd: &str,
        agent: Option<(&str, flowmux_core::AgentActivity, Option<&str>)>,
    ) -> PaneSurface {
        let mut surface = PaneSurface::terminal(title, Some(std::path::PathBuf::from(cwd)));
        if let Some((name, activity, message)) = agent {
            let mut presence = flowmux_core::AgentPresence::new(name, activity, None);
            presence.message = message.map(str::to_string);
            surface.agent = Some(presence);
        }
        surface
    }

    #[test]
    fn workspace_row_details_put_agent_blocks_before_deduped_mru_paths() {
        let agent_pane = PaneId::new();
        let shell_pane = PaneId::new();
        let ws = test_workspace_with_leaves(vec![
            (
                agent_pane,
                test_terminal_surface(
                    "agent",
                    "/home/u/dev/flowmux",
                    Some((
                        "codex",
                        flowmux_core::AgentActivity::Running,
                        Some("running tests"),
                    )),
                ),
            ),
            (
                shell_pane,
                test_terminal_surface("shell", "/home/u/dev/plain", None),
            ),
        ]);

        let details = workspace_row_details(&ws, &[agent_pane, shell_pane]);
        assert_eq!(details.agent_blocks.len(), 1);
        assert_eq!(details.agent_blocks[0].agent_name, "codex");
        assert_eq!(
            details.agent_blocks[0].status,
            flowmux_core::AgentStatus::Working
        );
        assert_eq!(details.agent_blocks[0].status_text, "running tests");
        assert_eq!(
            details.agent_blocks[0].path.as_deref(),
            Some(".../u/dev/flowmux")
        );
        assert_eq!(details.path_lines, vec![".../u/dev/plain".to_string()]);
    }

    #[test]
    fn workspace_row_details_limits_agent_blocks_and_marks_overflow() {
        let first = PaneId::new();
        let second = PaneId::new();
        let third = PaneId::new();
        let fourth = PaneId::new();
        let fifth = PaneId::new();
        let ws = test_workspace_with_leaves(vec![
            (
                first,
                test_terminal_surface(
                    "first",
                    "/tmp/first",
                    Some(("codex", flowmux_core::AgentActivity::Running, None)),
                ),
            ),
            (
                second,
                test_terminal_surface(
                    "second",
                    "/tmp/second",
                    Some(("claude", flowmux_core::AgentActivity::Running, None)),
                ),
            ),
            (
                third,
                test_terminal_surface(
                    "third",
                    "/tmp/third",
                    Some(("opencode", flowmux_core::AgentActivity::Running, None)),
                ),
            ),
            (
                fourth,
                test_terminal_surface(
                    "fourth",
                    "/tmp/fourth",
                    Some(("gemini", flowmux_core::AgentActivity::Running, None)),
                ),
            ),
            (
                fifth,
                test_terminal_surface(
                    "fifth",
                    "/tmp/fifth",
                    Some(("aider", flowmux_core::AgentActivity::Running, None)),
                ),
            ),
        ]);

        let details = workspace_row_details(&ws, &[fifth, fourth, third, second, first]);
        assert_eq!(details.agent_blocks.len(), 4);
        assert_eq!(details.agent_blocks[0].agent_name, "aider");
        assert_eq!(details.agent_blocks[0].status_text, "working");
        assert_eq!(details.agent_blocks[1].agent_name, "gemini");
        assert_eq!(details.agent_blocks[2].agent_name, "opencode");
        assert_eq!(details.agent_blocks[3].agent_name, "claude");
        assert_eq!(details.agent_blocks[3].overflow_count, 1);
    }

    #[test]
    fn workspace_row_details_without_agents_matches_existing_subtitles() {
        let first = PaneId::new();
        let second = PaneId::new();
        let ws = test_workspace_with_leaves(vec![
            (
                first,
                test_terminal_surface("first", "/home/u/dev/first", None),
            ),
            (
                second,
                test_terminal_surface("second", "/home/u/dev/second", None),
            ),
        ]);
        let mru = vec![second, first];

        let details = workspace_row_details(&ws, &mru);
        assert!(details.agent_blocks.is_empty());
        assert_eq!(details.path_lines, collect_subtitle_lines(&ws, &mru, 3));
    }

    fn run_async<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    async fn sync_workspace_label_state_only(
        store: &StateStore,
        ws_id: WorkspaceId,
        mru: &[PaneId],
    ) -> Vec<String> {
        let ws = store.get_workspace(ws_id).await.unwrap();
        let head_pane = mru.first().copied().or_else(|| {
            ws.surfaces
                .first()
                .and_then(|surface| surface.root_pane.first_leaf_id())
        });
        if let Some(head_pane) = head_pane {
            if let Some(new_name) = focused_surface_full_title(&ws, head_pane) {
                store.set_workspace_name(ws_id, new_name).await;
            }
        }

        let ws = store.get_workspace(ws_id).await.unwrap();
        collect_subtitle_lines(&ws, mru, 3)
    }

    #[test]
    fn scenario_workspace_name_and_subtitles_track_focused_terminals_state_only() {
        run_async(async {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "flowmux-scn-name-subtitles-state-{}-{nonce}",
                std::process::id()
            ));
            std::fs::create_dir_all(&root).unwrap();

            let store = StateStore::new_lazy(State::default());
            let ws_id = store.create_workspace(None, root.clone()).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            let pane_a = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
            let surface_a = ws.surfaces[0].root_pane.active_surface_id(pane_a).unwrap();

            let mut mru = vec![pane_a];
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(
                ws.display_title(),
                root.file_name().unwrap().to_string_lossy()
            );
            assert_eq!(subs, vec![shorten_cwd_path(&root)]);

            let project_a = std::path::PathBuf::from("/home/flowmux-scn/dev/projectA");
            store
                .update_surface_cwd(pane_a, surface_a, project_a.clone())
                .await;
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(ws.name, "projectA");
            assert_eq!(ws.display_title(), "projectA");
            assert_eq!(subs, vec![".../flowmux-scn/dev/projectA"]);

            assert!(store.rename_workspace(ws_id, "MyName".into()).await);
            let project_b = std::path::PathBuf::from("/home/flowmux-scn/dev/projectB");
            store
                .update_surface_cwd(pane_a, surface_a, project_b.clone())
                .await;
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(ws.name, "projectB");
            assert_eq!(ws.display_title(), "MyName");
            assert_eq!(subs, vec![".../flowmux-scn/dev/projectB"]);

            let (_, pane_b) = store
                .split_pane(pane_a, SplitDirection::Vertical)
                .await
                .expect("split should succeed");
            let ws = store.get_workspace(ws_id).await.unwrap();
            let surface_b = ws.surfaces[0].root_pane.active_surface_id(pane_b).unwrap();
            let project_c = std::path::PathBuf::from("/home/flowmux-scn/dev/projectC");
            store
                .update_surface_cwd(pane_b, surface_b, project_c.clone())
                .await;

            mru.retain(|pane| *pane != pane_b);
            mru.insert(0, pane_b);
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(ws.name, "projectC");
            assert_eq!(ws.display_title(), "MyName");
            assert_eq!(
                subs,
                vec![
                    ".../flowmux-scn/dev/projectC",
                    ".../flowmux-scn/dev/projectB",
                ]
            );

            mru.retain(|pane| *pane != pane_a);
            mru.insert(0, pane_a);
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            assert_eq!(
                subs,
                vec![
                    ".../flowmux-scn/dev/projectB",
                    ".../flowmux-scn/dev/projectC",
                ]
            );

            let (_, pane_c) = store
                .split_pane(pane_b, SplitDirection::Horizontal)
                .await
                .expect("second split should succeed");
            let ws = store.get_workspace(ws_id).await.unwrap();
            let surface_c = ws.surfaces[0].root_pane.active_surface_id(pane_c).unwrap();
            let project_d = std::path::PathBuf::from("/home/flowmux-scn/dev/projectD");
            store
                .update_surface_cwd(pane_c, surface_c, project_d.clone())
                .await;

            mru.retain(|pane| *pane != pane_c);
            mru.insert(0, pane_c);
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            assert_eq!(
                subs,
                vec![
                    ".../flowmux-scn/dev/projectD",
                    ".../flowmux-scn/dev/projectB",
                    ".../flowmux-scn/dev/projectC",
                ]
            );

            mru.retain(|pane| *pane != pane_a);
            mru.insert(0, pane_a);
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            assert_eq!(
                subs,
                vec![
                    ".../flowmux-scn/dev/projectB",
                    ".../flowmux-scn/dev/projectD",
                    ".../flowmux-scn/dev/projectC",
                ]
            );

            let (_, browser_surface) = store
                .add_browser_surface_to_pane(pane_a, "https://example.com/docs".into())
                .await
                .expect("browser tab should be added");
            assert!(store
                .rename_surface(pane_a, browser_surface, "DocsHome".into())
                .await
                .is_some());
            mru.retain(|pane| *pane != pane_a);
            mru.insert(0, pane_a);
            let subs = sync_workspace_label_state_only(&store, ws_id, &mru).await;
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(ws.name, "DocsHome");
            assert_eq!(ws.display_title(), "MyName");
            assert_eq!(
                subs,
                vec![
                    "Browser-DocsHome",
                    ".../flowmux-scn/dev/projectD",
                    ".../flowmux-scn/dev/projectC",
                ]
            );

            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// Scenario test for the requested side-panel workspace row behavior:
    ///   1. On focus, ws.name = active surface label and subtitles = that cwd.
    ///   2. One cd immediately updates ws.name and subtitles to the new folder/path.
    ///   3. "Change name" locks display_title while ws.name keeps tracking cwd.
    ///   4. After split, MRU head pane decides ws.name and subtitles use MRU order.
    ///   5. Moving focus to another pane puts that pane's cwd on the first subtitle.
    ///   6. With three split panes, focusing each once produces three subtitles.
    ///   7. Refocusing an existing MRU pane keeps length 3 and only updates the head.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn scenario_workspace_name_and_subtitles_track_focused_terminals_end_to_end() {
        adw::init().expect("libadwaita should initialize in GTK test");
        // Only root_dir must exist because terminal spawn uses it. Other cwd
        // values are handled as strings by store / sync logic.
        let root = std::env::temp_dir().join("flowmux-scn-name-subtitles");
        std::fs::create_dir_all(&root).unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store.create_workspace(None, root.clone()).await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane_a = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface_a = ws.surfaces[0].root_pane.active_surface_id(pane_a).unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.Scenario.NameSubtitles")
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
        controller.render_workspace(&ws);

        // 1. Single-pane focus: ws.name = root folder name, subtitles = root cwd.
        controller.focused_pane.set(Some(pane_a));
        controller
            .dispatch(GtkCommand::PaneFocused { pane: pane_a })
            .await;
        {
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(
                ws.display_title(),
                "flowmux-scn-name-subtitles",
                "initial workspace name is the root_dir folder name",
            );
        }
        let subs = controller
            .sidebar
            .cached_subtitles(ws_id)
            .expect("PaneFocused should cache subtitles");
        assert_eq!(subs.len(), 1, "one leaf -> one subtitle");
        assert_eq!(
            subs[0],
            shorten_cwd_path(&root),
            "first subtitle is the focused pane cwd after shortening",
        );

        // 2. cd -> ws.name is the new folder, subtitles keep the last 3 folders.
        let project_a = std::path::PathBuf::from("/home/flowmux-scn/dev/projectA");
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane: pane_a,
                surface: surface_a,
                cwd: project_a.clone(),
            })
            .await;
        {
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(
                ws.name, "projectA",
                "ws.name reflects the new folder after cd"
            );
            assert_eq!(
                ws.display_title(),
                "projectA",
                "without custom_title, the automatic value is displayed",
            );
        }
        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs[0], ".../flowmux-scn/dev/projectA",
            "4 components -> last 3 with \"...\" prefix",
        );

        // 3. Change name -> display_title stays fixed while automatic ws.name keeps tracking.
        let (rename_ack, rename_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::RenameWorkspace {
                id: ws_id,
                name: "MyName".into(),
                ack: rename_ack,
            })
            .await;
        let _ = rename_rx.await;
        {
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(ws.display_title(), "MyName", "custom name takes priority");
        }

        let project_b = std::path::PathBuf::from("/home/flowmux-scn/dev/projectB");
        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane: pane_a,
                surface: surface_a,
                cwd: project_b.clone(),
            })
            .await;
        {
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(
                ws.display_title(),
                "MyName",
                "custom name stays visible after cd",
            );
            assert_eq!(
                ws.name, "projectB",
                "automatic name keeps tracking folder names"
            );
        }
        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs[0], ".../flowmux-scn/dev/projectB",
            "subtitle updates immediately after the terminal event",
        );

        // 4. Split -> two leaves, focus second pane -> two subtitles, new pane as head.
        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .expect("split should succeed");
        let ws_after = store.get_workspace(ws_id).await.unwrap();
        let surface_b = ws_after.surfaces[0]
            .root_pane
            .active_surface_id(pane_b)
            .unwrap();
        let project_c = std::path::PathBuf::from("/home/flowmux-scn/dev/projectC");
        store
            .update_surface_cwd(pane_b, surface_b, project_c.clone())
            .await;

        controller.focused_pane.set(Some(pane_b));
        controller
            .dispatch(GtkCommand::PaneFocused { pane: pane_b })
            .await;
        {
            let ws = store.get_workspace(ws_id).await.unwrap();
            assert_eq!(
                ws.name, "projectC",
                "MRU head is pane_b, so ws.name follows that surface label",
            );
            assert_eq!(
                ws.display_title(),
                "MyName",
                "rename lock remains after split",
            );
        }
        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs.len(),
            2,
            "two split panes with focus history -> two subtitles"
        );
        assert_eq!(
            subs[0], ".../flowmux-scn/dev/projectC",
            "MRU[0] = newly focused pane_b",
        );
        assert_eq!(
            subs[1], ".../flowmux-scn/dev/projectB",
            "MRU[1] = previously focused pane_a",
        );

        // 5. Focus pane_a again -> subtitles reorder to [A, B].
        controller.focused_pane.set(Some(pane_a));
        controller
            .dispatch(GtkCommand::PaneFocused { pane: pane_a })
            .await;
        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs[0], ".../flowmux-scn/dev/projectB",
            "focus move makes pane_a the MRU head, so first subtitle uses its cwd",
        );
        assert_eq!(subs[1], ".../flowmux-scn/dev/projectC");

        // 6. Third split -> three subtitles after each pane has focus once.
        let (_, pane_c) = store
            .split_pane(pane_b, SplitDirection::Horizontal)
            .await
            .expect("second split");
        let ws_after = store.get_workspace(ws_id).await.unwrap();
        let surface_c = ws_after.surfaces[0]
            .root_pane
            .active_surface_id(pane_c)
            .unwrap();
        let project_d = std::path::PathBuf::from("/home/flowmux-scn/dev/projectD");
        store
            .update_surface_cwd(pane_c, surface_c, project_d.clone())
            .await;
        controller.focused_pane.set(Some(pane_c));
        controller
            .dispatch(GtkCommand::PaneFocused { pane: pane_c })
            .await;

        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs.len(),
            3,
            "three split panes with each focused once -> three subtitles",
        );
        assert_eq!(
            subs[0], ".../flowmux-scn/dev/projectD",
            "MRU[0]=C just focused"
        );
        assert_eq!(subs[1], ".../flowmux-scn/dev/projectB", "MRU[1]=A");
        assert_eq!(subs[2], ".../flowmux-scn/dev/projectC", "MRU[2]=B");

        // 7. Refocus a pane already in MRU -> update only the head, keep length 3.
        controller.focused_pane.set(Some(pane_a));
        controller
            .dispatch(GtkCommand::PaneFocused { pane: pane_a })
            .await;
        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs.len(),
            3,
            "refocusing an existing MRU pane keeps length"
        );
        assert_eq!(subs[0], ".../flowmux-scn/dev/projectB", "MRU head = pane_a");
        assert_eq!(subs[1], ".../flowmux-scn/dev/projectD", "MRU[1] = pane_c");
        assert_eq!(subs[2], ".../flowmux-scn/dev/projectC", "MRU[2] = pane_b");

        // 8. Add a browser surface inside pane_a. The store makes it active, and
        // another PaneFocused sync turns that pane's subtitle into
        // "Browser-{tab name}".
        let (_, browser_surface) = store
            .add_browser_surface_to_pane(pane_a, "https://example.com/docs".into())
            .await
            .expect("add browser surface to pane_a");
        // Give the browser tab the visible tab name so it is easy to verify the
        // subtitle uses that label exactly.
        store
            .rename_surface(pane_a, browser_surface, "DocsHome".into())
            .await;
        // PaneFocused sees the active surface after add_browser_surface_to_pane,
        // which is browser_surface. The ActivateSurface dispatch path tries to
        // update PaneRegistry GTK widgets, so this test triggers
        // sync_workspace_label through PaneFocused only.
        controller.focused_pane.set(Some(pane_a));
        controller
            .dispatch(GtkCommand::PaneFocused { pane: pane_a })
            .await;

        let subs = controller.sidebar.cached_subtitles(ws_id).unwrap();
        assert_eq!(
            subs[0], "Browser-DocsHome",
            "active browser tabs use Browser-{{tab name}} subtitles",
        );
        // The remaining two lines still come from other leaves' terminal cwd.
        assert_eq!(subs[1], ".../flowmux-scn/dev/projectD", "MRU[1] = pane_c");
        assert_eq!(subs[2], ".../flowmux-scn/dev/projectC", "MRU[2] = pane_b");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn dropping_workspace_forgets_controller_side_pane_caches() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.DropWorkspaceCaches").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        controller
            .file_browser
            .pane_states
            .borrow_mut()
            .insert(pane, FileBrowserPaneState::default());
        controller.file_browser.source_pane.set(Some(pane));
        controller
            .focus_mru
            .borrow_mut()
            .insert(workspace, std::collections::VecDeque::from([pane]));
        controller.agent_bar.attentions.borrow_mut().insert(surface);

        controller.drop_workspace(workspace);

        assert!(controller.file_browser.pane_states.borrow().is_empty());
        assert_eq!(controller.file_browser.source_pane.get(), None);
        assert!(!controller.focus_mru.borrow().contains_key(&workspace));
        assert!(!controller.agent_bar.attentions.borrow().contains(&surface));
    }

    /// Regression: closing the right pane of a side-by-side split (the
    /// X-button on the right pane's tab) must collapse only that pane
    /// and leave the surviving left pane visible. The earlier
    /// implementation called `paned.unparent()` while the workspace
    /// stack still kept the paned's `GtkStackPage` registered to the
    /// workspace name, so the subsequent `add_named` of the sibling
    /// silently no-op'd and the workspace went blank — the user
    /// reported it as "every pane closed".
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn close_right_pane_in_side_by_side_split_keeps_left_pane_visible() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-right-pane");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let left = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseRightPane")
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
        controller.options.borrow_mut().agent_bar_mode = true;
        controller.render_workspace(&ws);

        // Split the original pane to the right. The new pane is the
        // right one; `left` keeps its identity / widget instance.
        let (split_ws, right) = store
            .split_pane(left, SplitDirection::Vertical)
            .await
            .expect("split should succeed");
        assert_eq!(split_ws, ws_id);

        // Drive the GTK side through the same command path the
        // SplitFocused keybinding uses, so the workspace ends up with
        // a real `gtk::Paned` whose two children are the left and
        // right pane frames — exactly the shape the X-close needs to
        // collapse.
        controller
            .apply_split_incremental_or_rerender(ws_id, left, right, SplitDirection::Vertical)
            .await
            .unwrap();
        let right_surface = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(right)
            .unwrap();
        store
            .report_agent_status(
                right_surface,
                flowmux_core::AgentStatusReport {
                    name: "codex".into(),
                    status: Some(flowmux_core::AgentStatus::Working),
                    activity: Some(flowmux_core::AgentActivity::Running),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    ..Default::default()
                },
            )
            .await;
        controller
            .sync_workspace_agent_status_from_store(ws_id)
            .await;
        assert_eq!(
            controller
                .sidebar
                .cached_details(ws_id)
                .unwrap()
                .agent_blocks
                .len(),
            1,
            "precondition: closing pane starts with an agent block"
        );
        assert!(
            agent_bar_visible(&controller),
            "precondition: closing pane starts with an Agent Bar item"
        );
        controller
            .file_browser
            .pane_states
            .borrow_mut()
            .insert(left, FileBrowserPaneState::default());
        controller
            .file_browser
            .pane_states
            .borrow_mut()
            .insert(right, FileBrowserPaneState::default());
        controller
            .focus_mru
            .borrow_mut()
            .insert(ws_id, std::collections::VecDeque::from([left, right]));

        {
            let r = controller.pane_registry.borrow();
            assert!(r.pane_frame(left).is_some(), "left pane registered");
            assert!(r.pane_frame(right).is_some(), "right pane registered");
        }

        controller.window.present();
        glib::timeout_future(Duration::from_millis(50)).await;
        let (closed_terminal, closed_tab) = {
            let r = controller.pane_registry.borrow();
            (
                r.terminals[&right_surface].widget.downgrade(),
                r.surface_tabs[&right][0].1.downgrade(),
            )
        };

        // X-button on the right pane → CloseFocused dispatches
        // close_pane → PaneRemoved → apply_close_pane_incremental_or_rerender.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseFocused {
                pane: right,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        for _ in 0..40 {
            if closed_terminal.upgrade().is_none() && closed_tab.upgrade().is_none() {
                break;
            }
            glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert!(
            closed_terminal.upgrade().is_none(),
            "closed pane retained VTE"
        );
        assert!(
            closed_tab.upgrade().is_none(),
            "closed pane retained its tab"
        );

        // The left pane must still be rendered and the workspace
        // stack must still have a visible child for this workspace —
        // the regression manifested as both being absent.
        {
            let r = controller.pane_registry.borrow();
            assert!(
                r.pane_frame(left).is_some(),
                "regression: left pane disappeared after closing the right pane"
            );
            assert!(
                r.pane_frame(right).is_none(),
                "right pane should have been forgotten by PaneRegistry"
            );
        }
        assert!(controller
            .file_browser
            .pane_states
            .borrow()
            .contains_key(&left));
        assert!(!controller
            .file_browser
            .pane_states
            .borrow()
            .contains_key(&right));
        assert!(controller
            .focus_mru
            .borrow()
            .get(&ws_id)
            .is_some_and(|queue| !queue.contains(&right)));

        let visible = controller.stack.visible_child_name();
        assert_eq!(
            visible.map(|n| n.to_string()),
            Some(ws_id.to_string()),
            "regression: workspace stack lost its visible child after right-pane close"
        );

        // The workspace's top-level widget should now be the surviving
        // left pane's frame, not the old paned (the old paned was
        // unparented). `surfaces` map carries that pointer.
        {
            let surfaces = controller.surfaces.borrow();
            let top = surfaces
                .get(&ws_id)
                .expect("surfaces map has workspace widget");
            let left_frame = controller
                .pane_registry
                .borrow()
                .pane_frame(left)
                .expect("left frame still in registry");
            assert_eq!(
                top, &left_frame,
                "the workspace stack child should be the surviving left pane's frame",
            );
        }

        // And the daemon-side state agrees: the workspace tree is now
        // a single leaf rooted at `left`, with no split node above it.
        let ws_after = store.get_workspace(ws_id).await.unwrap();
        let leaf_count = {
            let mut leaves = Vec::new();
            ws_after.surfaces[0]
                .root_pane
                .for_each_leaf(|id| leaves.push(id));
            leaves
        };
        assert_eq!(
            leaf_count,
            vec![left],
            "store collapsed the split correctly"
        );
        assert!(
            controller
                .sidebar
                .cached_details(ws_id)
                .unwrap()
                .agent_blocks
                .is_empty(),
            "closing an agent pane must refresh sidebar details"
        );
        assert!(
            !agent_bar_visible(&controller),
            "closing an agent pane must refresh Agent Bar visibility"
        );
    }

    /// Regression: closing an agent tab inside a pane must also recalculate the
    /// side-panel details. Otherwise a stale agent block remains under the
    /// workspace even though the surface and its agent presence are gone.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_agent_tab_refreshes_sidebar_details() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-agent-tab-details");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseAgentTabDetails")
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
        controller.options.borrow_mut().agent_bar_mode = true;
        controller.render_workspace(&ws);

        let agent_dir = root.join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let (_, agent_surface) = store
            .add_terminal_surface_to_pane(pane, Some(agent_dir))
            .await
            .expect("agent tab should be added");
        controller
            .attach_or_rerender_surface(ws_id, pane, agent_surface, None)
            .await
            .unwrap();
        store
            .report_agent_status(
                agent_surface,
                flowmux_core::AgentStatusReport {
                    name: "codex".into(),
                    status: Some(flowmux_core::AgentStatus::Working),
                    activity: Some(flowmux_core::AgentActivity::Running),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    ..Default::default()
                },
            )
            .await;
        controller
            .sync_workspace_agent_status_from_store(ws_id)
            .await;
        assert_eq!(
            controller
                .sidebar
                .cached_details(ws_id)
                .unwrap()
                .agent_blocks
                .len(),
            1,
            "precondition: closing tab starts with an agent block"
        );
        assert!(
            agent_bar_visible(&controller),
            "precondition: closing tab starts with an Agent Bar item"
        );

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseSurface {
                pane,
                surface: agent_surface,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        assert!(
            controller
                .sidebar
                .cached_details(ws_id)
                .unwrap()
                .agent_blocks
                .is_empty(),
            "closing an agent tab must refresh sidebar details"
        );
        assert!(
            !agent_bar_visible(&controller),
            "closing an agent tab must refresh Agent Bar visibility"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stale_close_after_cross_workspace_move_does_not_prompt_or_close_source() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let src_workspace = store
            .create_workspace(
                Some("source".into()),
                PathBuf::from("/tmp/flowmux-stale-close-source"),
            )
            .await;
        let dst_workspace = store
            .create_workspace(
                Some("destination".into()),
                PathBuf::from("/tmp/flowmux-stale-close-destination"),
            )
            .await;
        let src_pane = store.get_workspace(src_workspace).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let dst_pane = store.get_workspace(dst_workspace).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_, moved_surface) = store
            .add_terminal_surface_to_pane(src_pane, None)
            .await
            .expect("second source tab should be added");
        store
            .move_surface_to_workspace(src_pane, moved_surface, dst_workspace)
            .await
            .expect("cross-workspace move should succeed");

        assert!(store.surface_title(src_pane, moved_surface).await.is_none());
        assert!(store.surface_title(dst_pane, moved_surface).await.is_some());
        assert_eq!(store.tab_count_in_pane(src_pane).await, Some(1));
        assert_eq!(
            store.workspace_pane_count_for(src_pane).await,
            Some((src_workspace, 1))
        );

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.StaleCloseAfterMove")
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

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseSurface {
                pane: src_pane,
                surface: moved_surface,
                ack: ack_tx,
            })
            .await;
        let error = ack_rx
            .await
            .expect("stale close must acknowledge")
            .expect_err("stale close must be rejected");

        assert!(error.contains("surface not found"));
        assert!(store.get_workspace(src_workspace).await.is_some());
        assert_eq!(store.tab_count_in_pane(src_pane).await, Some(1));
        assert!(store.surface_title(dst_pane, moved_surface).await.is_some());
    }

    /// Splitting and closing a sibling must preserve the original terminal widget
    /// and its live PTY rather than rebuilding the pane.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_split_sibling_preserves_surviving_pane_terminal_widget_identity() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-sibling-terminal");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let original = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseSiblingTerminal")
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
        controller.render_workspace(&ws);

        // Snapshot the original pane's terminal widget + frame BEFORE the split so we
        // can compare object identity through every subsequent rebuild.
        let original_terminal_pre_split = {
            let r = controller.pane_registry.borrow();
            r.active_terminal(original)
                .expect("rendered workspace should expose a terminal for the only pane")
                .render_area()
                .clone()
        };
        let original_frame_pre_split = controller
            .pane_registry
            .borrow()
            .pane_frame(original)
            .expect("frame should be registered for the only pane");

        // 1. Split horizontally so the workspace becomes Paned(left=original, right=new).
        //    apply_split_incremental_or_rerender must reuse `original`'s frame
        //    inside the new gtk::Paned, not rebuild it.
        let (split_ws, sibling) = store
            .split_pane(original, SplitDirection::Vertical)
            .await
            .expect("split should succeed");
        assert_eq!(split_ws, ws_id);
        controller
            .apply_split_incremental_or_rerender(ws_id, original, sibling, SplitDirection::Vertical)
            .await
            .unwrap();

        let original_terminal_after_split = controller
            .pane_registry
            .borrow()
            .active_terminal(original)
            .expect("original pane must still have an active terminal after split")
            .render_area()
            .clone();
        let original_frame_after_split = controller
            .pane_registry
            .borrow()
            .pane_frame(original)
            .expect("original pane frame must still be registered after split");

        assert!(
            original_terminal_pre_split == original_terminal_after_split,
            "split rebuilt the surviving pane's terminal widget — that would kill any running PTY child (claude/codex/shell)"
        );
        assert!(
            original_frame_pre_split == original_frame_after_split,
            "split rebuilt the surviving pane's gtk::Frame — incremental split must reuse the existing frame"
        );

        // 2. Close the new sibling. `apply_close_pane_incremental_or_rerender`
        //    must collapse the Paned in place, leaving the original pane's
        //    frame as the workspace's top-level child without rebuilding it.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseFocused {
                pane: sibling,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        let original_terminal_after_close = controller
            .pane_registry
            .borrow()
            .active_terminal(original)
            .expect(
                "regression: closing the split sibling dropped the surviving pane's terminal entry — \
                 a fresh terminal means the running shell / agent was killed",
            )
            .render_area()
            .clone();
        let original_frame_after_close = controller
            .pane_registry
            .borrow()
            .pane_frame(original)
            .expect("regression: surviving pane's frame should still be registered after close");

        assert!(
            original_terminal_pre_split == original_terminal_after_close,
            "regression: closing the split sibling rebuilt the surviving pane's terminal — the running PTY child was killed and the user sees a fresh empty terminal instead of their claude/codex session"
        );
        assert!(
            original_frame_pre_split == original_frame_after_close,
            "regression: closing the split sibling replaced the surviving pane's gtk::Frame instance"
        );

        // The sibling's registry entries must have been forgotten, and the
        // workspace stack must point at the surviving frame.
        assert!(
            controller
                .pane_registry
                .borrow()
                .pane_frame(sibling)
                .is_none(),
            "closed sibling should no longer be in the registry"
        );
        let surfaces = controller.surfaces.borrow();
        let top = surfaces
            .get(&ws_id)
            .expect("workspace stack must have a top-level widget after collapse");
        assert!(
            top == &original_frame_after_close,
            "workspace stack child should now be the surviving pane's frame, not the old paned"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn split_pane_preserves_existing_terminal_widget_identity() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.SplitPane").await;
        let original_terminal = {
            let registry = controller.pane_registry.borrow();
            registry
                .active_terminal(pane)
                .expect("source pane should have an active terminal")
                .render_area()
                .clone()
        };

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitPane {
                pane,
                direction: SplitDirection::Vertical,
                ack: ack_tx,
            })
            .await;
        let new_pane = ack_rx.await.unwrap().unwrap();
        assert_eq!(
            controller.store.workspace_for_pane(new_pane).await,
            Some(ws_id)
        );

        let registry = controller.pane_registry.borrow();
        let current_terminal = registry
            .active_terminal(pane)
            .expect("source pane terminal should survive the split");
        assert!(
            current_terminal.render_area().clone() == original_terminal,
            "CLI-applied split must reuse the existing terminal widget"
        );
        assert!(
            registry.active_terminal(new_pane).is_some(),
            "new split pane should get its own terminal"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn split_pane_failure_rolls_back_without_rebuilding_the_source() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.SplitRollback").await;
        let (frame, terminal) = {
            let registry = controller.pane_registry.borrow();
            (
                registry.pane_frame(pane).unwrap(),
                registry
                    .active_terminal(pane)
                    .unwrap()
                    .render_area()
                    .clone(),
            )
        };
        // A detached source cannot be replaced by a split in the widget tree.
        controller.stack.remove(&frame);
        let (ack, reply) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitPane {
                pane,
                direction: SplitDirection::Vertical,
                ack,
            })
            .await;
        assert!(reply.await.unwrap().is_err());
        assert_eq!(
            controller.store.workspace_pane_count_for(pane).await,
            Some((workspace, 1))
        );
        let registry = controller.pane_registry.borrow();
        assert_eq!(registry.pane_frame(pane), Some(frame));
        assert_eq!(
            registry.active_terminal(pane).unwrap().render_area(),
            terminal
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn browser_open_split_preserves_source_terminal_widget_identity() {
        let (controller, _ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BrowserOpenSplitPreserve")
                .await;
        let original_terminal = {
            let registry = controller.pane_registry.borrow();
            registry
                .active_terminal(pane)
                .expect("source pane should have an active terminal")
                .render_area()
                .clone()
        };

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserOpenSplit {
                target_pane: Some(pane),
                url: "https://example.com".into(),
                direction: SplitDirection::Vertical,
                ack: ack_tx,
            })
            .await;
        let outcome = ack_rx
            .await
            .expect("browser open ack should be sent")
            .expect("browser open should succeed");

        let registry = controller.pane_registry.borrow();
        let current_terminal = registry
            .active_terminal(pane)
            .expect("source pane terminal should survive browser split");
        assert!(
            current_terminal.render_area().clone() == original_terminal,
            "CLI browser open split must reuse the source terminal widget"
        );
        assert!(
            registry.active_browser(outcome.pane).is_some(),
            "browser open split should create a browser pane"
        );
        assert_eq!(outcome.placement_strategy, PlacementStrategy::SplitRight);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn terminal_urls_split_right_then_reuse_browser_without_replacing_terminal() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.TerminalBrowserSplit").await;
        let original_terminal = controller
            .pane_registry
            .borrow()
            .active_terminal(pane)
            .unwrap()
            .render_area()
            .clone();
        let mut browser_pane = None;
        for (index, url) in ["about:blank", "file:///tmp/preview.html"]
            .into_iter()
            .enumerate()
        {
            controller
                .dispatch(GtkCommand::OpenUrlInBrowserTab {
                    pane,
                    url: url.into(),
                    any_browser: false,
                })
                .await;
            let target = controller
                .store
                .find_right_sibling_browser_leaf(pane)
                .await
                .expect("terminal URL must open in a right browser pane");
            if let Some(previous) = browser_pane {
                assert_eq!(
                    target, previous,
                    "subsequent links reuse the right browser pane"
                );
            }
            browser_pane = Some(target);
            assert_eq!(
                controller.store.workspace_pane_count_for(pane).await,
                Some((workspace, 2))
            );
            let registry = controller.pane_registry.borrow();
            assert_eq!(
                registry.active_terminal(pane).unwrap().render_area(),
                original_terminal
            );
            assert_eq!(registry.surface_tabs.get(&pane).unwrap().len(), 1);
            assert_eq!(registry.surface_tabs.get(&target).unwrap().len(), index + 1);
            assert!(registry.active_browser(target).is_some());
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn browser_open_in_background_workspace_stays_in_background() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let background_workspace = store
            .create_workspace(
                Some("background".into()),
                std::env::temp_dir().join("flowmux-browser-open-background"),
            )
            .await;
        let foreground_workspace = store
            .create_workspace(
                Some("foreground".into()),
                std::env::temp_dir().join("flowmux-browser-open-foreground"),
            )
            .await;
        let background = store.get_workspace(background_workspace).await.unwrap();
        let foreground = store.get_workspace(foreground_workspace).await.unwrap();
        let background_pane = background.surfaces[0].root_pane.first_leaf_id().unwrap();
        let foreground_pane = foreground.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.BrowserOpenBackground")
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
        controller.render_workspace(&background);
        controller.render_workspace(&foreground);
        store.set_active_workspace(Some(foreground_workspace)).await;
        controller
            .stack
            .set_visible_child_name(&foreground_workspace.to_string());
        controller.focused_pane.set(Some(foreground_pane));
        controller.window.present();
        gtk::glib::timeout_future(Duration::from_millis(50)).await;

        let (ack, outcome) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserOpenSplit {
                target_pane: Some(background_pane),
                url: "about:blank".into(),
                direction: SplitDirection::Vertical,
                ack,
            })
            .await;
        let first = outcome.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert_eq!(first.placement_strategy, PlacementStrategy::SplitRight);
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(foreground_workspace.to_string().as_str())
        );
        assert_eq!(controller.focused_pane.get(), Some(foreground_pane));

        let (ack, outcome) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserOpenSplit {
                target_pane: Some(background_pane),
                url: "about:blank#second".into(),
                direction: SplitDirection::Vertical,
                ack,
            })
            .await;
        let second = outcome.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert_eq!(second.pane, first.pane);
        assert_eq!(
            second.placement_strategy,
            PlacementStrategy::ReuseRightSibling
        );
        assert_eq!(store.tab_count_in_pane(second.pane).await, Some(2));
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(foreground_workspace.to_string().as_str())
        );

        // The tab-attach fallback rebuilds the workspace, so that shared path
        // must preserve the foreground workspace too.
        controller.rerender_workspace(&store.get_workspace(background_workspace).await.unwrap());
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(foreground_workspace.to_string().as_str())
        );
        assert_eq!(store.active_workspace().await, Some(foreground_workspace));
        assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn focus_commands_on_background_workspace_keep_foreground_focus() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let root = std::env::temp_dir();
        let background_id = store
            .create_workspace(Some("background".into()), root.clone())
            .await;
        let foreground_id = store
            .create_workspace(Some("foreground".into()), root)
            .await;
        let background = store.get_workspace(background_id).await.unwrap();
        let foreground = store.get_workspace(foreground_id).await.unwrap();
        let background_pane = background.surfaces[0].root_pane.first_leaf_id().unwrap();
        let foreground_pane = foreground.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.BackgroundFocusCommands")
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
        controller.render_workspace(&background);
        controller.render_workspace(&foreground);
        // A second pane in the background workspace so the remembered focus
        // target differs from the first leaf.
        let background_second = controller
            .split_pane(background_pane, SplitDirection::Vertical)
            .await
            .unwrap();
        controller.activate_workspace(foreground_id).await;
        controller.window.present();
        controller.focus_pane(foreground_pane);
        // The deferred grab lands on the terminal after the sidebar row; wait
        // for it so the baseline is the pane the user is typing in.
        let foreground_terminal: gtk::Widget = controller
            .pane_registry
            .borrow()
            .active_terminal(foreground_pane)
            .expect("foreground terminal")
            .widget
            .clone()
            .upcast();
        for _ in 0..100 {
            if gtk::prelude::GtkWindowExt::focus(&controller.window).as_ref()
                == Some(&foreground_terminal)
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        let focus = gtk::prelude::GtkWindowExt::focus(&controller.window);
        assert_eq!(focus.as_ref(), Some(&foreground_terminal));
        let foreground_name = foreground_id.to_string();
        let assert_foreground_untouched = || {
            assert_eq!(
                controller.stack.visible_child_name().as_deref(),
                Some(foreground_name.as_str())
            );
            assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
            assert_eq!(gtk::prelude::GtkWindowExt::focus(&controller.window), focus);
        };

        // focus-tab: a second tab attaches without focus, then switching back
        // to the first tab must not pull keyboard focus into the hidden pane.
        controller
            .dispatch(GtkCommand::NewSurface {
                pane: background_pane,
            })
            .await;
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        let tabs: Vec<SurfaceId> = {
            let workspaces = store.ordered_workspaces().await;
            flowmux_ipc::protocol::describe_workspaces(&workspaces)
                .iter()
                .flat_map(|w| &w.panes)
                .find(|p| p.id == background_pane)
                .expect("background pane in tree")
                .tabs
                .iter()
                .map(|tab| tab.id)
                .collect()
        };
        assert_eq!(tabs.len(), 2);
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .active_surface(background_pane),
            Some(tabs[1])
        );
        assert_foreground_untouched();
        let (ack, done) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ActivateSurface {
                pane: background_pane,
                surface: tabs[0],
                ack: Some(ack),
            })
            .await;
        done.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .active_surface(background_pane),
            Some(tabs[0])
        );
        assert_eq!(store.active_workspace().await, Some(foreground_id));
        assert_foreground_untouched();

        // focus-pane: remembered for the background workspace, not applied now.
        let (ack, done) = oneshot::channel();
        controller
            .dispatch(GtkCommand::FocusPane {
                pane: background_second,
                ack,
            })
            .await;
        done.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(store.active_workspace().await, Some(foreground_id));
        assert_foreground_untouched();
        assert_eq!(
            controller
                .focus_mru
                .borrow()
                .get(&background_id)
                .and_then(|queue| queue.front().copied()),
            Some(background_second)
        );

        // `new-tab --workspace` lands in the remembered pane, still in the background.
        let (ack, created) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CreateSurface {
                workspace: background_id,
                cwd: None,
                shell: Some("/bin/sh".into()),
                ack,
            })
            .await;
        let (tab_pane, _surface) = created.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(tab_pane, background_second);
        assert_eq!(store.active_workspace().await, Some(foreground_id));
        assert_foreground_untouched();

        // The remembered pane is honored once the user switches over.
        controller.activate_workspace(background_id).await;
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(controller.focused_pane.get(), Some(background_second));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn background_pane_commands_preserve_foreground_zoom_and_overview() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let root = std::env::temp_dir();
        let background_id = store
            .create_workspace(Some("background".into()), root.clone())
            .await;
        let foreground_id = store
            .create_workspace(Some("foreground".into()), root)
            .await;
        let background = store.get_workspace(background_id).await.unwrap();
        let foreground = store.get_workspace(foreground_id).await.unwrap();
        let background_pane = background.surfaces[0].root_pane.first_leaf_id().unwrap();
        let foreground_pane = foreground.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.BackgroundZoomOverview")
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
        controller.render_workspace(&background);
        controller.render_workspace(&foreground);
        controller
            .split_pane(foreground_pane, SplitDirection::Vertical)
            .await
            .unwrap();
        controller.activate_workspace(foreground_id).await;
        controller.window.present();
        controller.focus_pane(foreground_pane);
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        controller
            .dispatch(GtkCommand::TogglePaneZoom {
                pane: foreground_pane,
            })
            .await;
        for _ in 0..100 {
            if controller.stack.visible_child_name().as_deref() == Some(PANE_ZOOM_PAGE)
                && controller.pane_zoom.transition.borrow().is_none()
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert_eq!(controller.zoomed_pane(), Some(foreground_pane));
        let assert_zoom_kept = || {
            assert_eq!(controller.zoomed_pane(), Some(foreground_pane));
            assert_eq!(
                controller.stack.visible_child_name().as_deref(),
                Some(PANE_ZOOM_PAGE)
            );
            assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
        };

        // An agent's browser open in the background keeps the user's zoom.
        let (ack, outcome) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserOpenSplit {
                target_pane: Some(background_pane),
                url: "about:blank".into(),
                direction: SplitDirection::Vertical,
                ack,
            })
            .await;
        let opened = outcome.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(store.active_workspace().await, Some(foreground_id));
        assert_zoom_kept();

        // So does splitting the background pane.
        let (ack, split) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitPane {
                pane: opened.pane,
                direction: SplitDirection::Horizontal,
                ack,
            })
            .await;
        split.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_zoom_kept();

        // Native input on the hidden tab fails fast with a usable reason.
        let (ack, result) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserAction {
                pane: opened.pane,
                surface: None,
                op: BrowserOp::Click {
                    target: "e1".into(),
                },
                ack,
            })
            .await;
        let error = result.await.unwrap().unwrap_err();
        assert!(error.contains("not on screen"), "{error}");
        assert_zoom_kept();

        // The workspace overview survives background browser work and still
        // closes for a command in the visible workspace.
        controller
            .dispatch(GtkCommand::TogglePaneZoom {
                pane: foreground_pane,
            })
            .await;
        for _ in 0..100 {
            if controller.zoomed_pane().is_none()
                && controller.pane_zoom.transition.borrow().is_none()
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert_eq!(controller.zoomed_pane(), None);
        controller
            .dispatch(GtkCommand::ToggleWorkspaceOverview)
            .await;
        for _ in 0..100 {
            if !controller.workspace_overview.transitioning.get() {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert!(controller.workspace_overview.is_active());
        let (ack, outcome) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserOpenSplit {
                target_pane: Some(background_pane),
                url: "about:blank#overview".into(),
                direction: SplitDirection::Vertical,
                ack,
            })
            .await;
        outcome.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert!(controller.workspace_overview.is_active());
        assert_eq!(store.active_workspace().await, Some(foreground_id));
        controller
            .dispatch(GtkCommand::NewSurface {
                pane: foreground_pane,
            })
            .await;
        assert!(!controller.workspace_overview.is_active());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_created_in_background_keeps_the_visible_workspace() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.WorkspaceCreatedBackground")
                .await;
        controller.activate_workspace(ws_id).await;
        controller.window.present();
        controller.focus_pane(pane);
        gtk::glib::timeout_future(Duration::from_millis(100)).await;

        let (ack, reply) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CreateWorkspace {
                name: Some("agent".into()),
                root: std::env::temp_dir(),
                team: true,
                activate: false,
                ack,
            })
            .await;
        let created = reply.await.unwrap().unwrap();
        let model = controller.store.get_workspace(created).await.unwrap();
        // Automatic labels follow cwd; --name does not set a custom title.
        assert_eq!(
            model.name,
            std::env::temp_dir().file_name().unwrap().to_str().unwrap()
        );
        assert!(
            matches!(model.location, flowmux_core::WorkspaceLocation::Team { root_dir } if root_dir == std::env::temp_dir())
        );
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert!(
            controller.surfaces.borrow().contains_key(&created),
            "a background workspace is still rendered"
        );
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(ws_id.to_string().as_str())
        );
        assert_eq!(controller.store.active_workspace().await, Some(ws_id));
        assert_eq!(controller.sidebar.selected_workspace(), Some(ws_id));
        assert_eq!(controller.focused_pane.get(), Some(pane));

        // The default path still switches to the new workspace.
        let (ack, reply) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CreateWorkspace {
                name: Some("user".into()),
                root: std::env::temp_dir(),
                team: false,
                activate: true,
                ack,
            })
            .await;
        let foreground = reply.await.unwrap().unwrap();
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(foreground.to_string().as_str())
        );
        assert_eq!(controller.store.active_workspace().await, Some(foreground));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stale_managed_layout_commands_preserve_model_and_focus() {
        use flowmux_ipc::agent_host::{AgentViewLocation, AgentViewReport, AttachmentKey};
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.StaleManagedWorkspace").await;
        controller.activate_workspace(workspace).await;
        let before = controller.store.list_workspaces().await;
        let context = AgentViewReport {
            key: AttachmentKey {
                instance: flowmux_core::AgentInstanceId::new(),
                epoch: uuid::Uuid::new_v4(),
                lease: uuid::Uuid::new_v4(),
                generation: 1,
            },
            location: AgentViewLocation {
                window: uuid::Uuid::new_v4(),
                workspace,
                pane,
                surface: flowmux_core::SurfaceId::new(),
                visible: false,
            },
        };
        let (create, created) = oneshot::channel();
        let (focus, focused) = oneshot::channel();
        let (open, opened) = oneshot::channel();
        for command in [
            GtkCommand::CreateWorkspace {
                name: None,
                root: std::env::temp_dir(),
                team: false,
                activate: true,
                ack: create,
            },
            GtkCommand::ActivateWorkspace {
                id: WorkspaceId::new(),
                ack: Some(focus),
            },
            GtkCommand::OpenAgentView {
                pane,
                agent: flowmux_ipc::agent_host::AgentInstance {
                    instance: context.key.instance,
                    epoch: context.key.epoch,
                    provider: "fixture".into(),
                    label: "Must not open".into(),
                    cwd: std::env::temp_dir(),
                    pid: None,
                    process_start: None,
                    boot_id: None,
                    state: flowmux_ipc::agent_host::ProcessState::Running,
                    force_terminate_allowed: false,
                    exit_status: None,
                    view: None,
                    attachment: None,
                    view_owner: None,
                    error: None,
                    presence: None,
                    shell: false,
                },
                ack: open,
            },
        ] {
            let rejected = Arc::new(std::sync::atomic::AtomicBool::new(false));
            controller
                .dispatch(GtkCommand::InAgentView {
                    context: context.clone(),
                    command: Box::new(command),
                    rejected: rejected.clone(),
                })
                .await;
            assert!(rejected.load(std::sync::atomic::Ordering::Acquire));
        }
        assert!(created.await.is_err());
        assert!(focused.await.is_err());
        assert!(opened.await.is_err());
        assert_eq!(controller.store.list_workspaces().await, before);
        assert_eq!(controller.store.active_workspace().await, Some(workspace));
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(workspace.to_string().as_str())
        );
    }

    /// The background guards must not change what happens in the workspace
    /// the user is looking at: focus commands still move keyboard focus and
    /// layout commands aimed at the zoomed workspace still unzoom it.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn foreground_pane_commands_keep_focus_and_zoom_semantics() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("visible".into()), std::env::temp_dir())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let first = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.ForegroundSemantics")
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
        controller.render_workspace(&ws);
        let second = controller
            .split_pane(first, SplitDirection::Vertical)
            .await
            .unwrap();
        controller.activate_workspace(ws_id).await;
        controller.window.present();
        fn terminal_of(controller: &WindowController, pane: PaneId) -> gtk::Widget {
            controller
                .pane_registry
                .borrow()
                .active_terminal(pane)
                .expect("terminal")
                .widget
                .clone()
                .upcast()
        }
        async fn wait_focus(controller: &WindowController, widget: &gtk::Widget) -> bool {
            for _ in 0..100 {
                if gtk::prelude::GtkWindowExt::focus(&controller.window).as_ref() == Some(widget) {
                    return true;
                }
                gtk::glib::timeout_future(Duration::from_millis(20)).await;
            }
            false
        }
        async fn zoom(controller: &WindowController, pane: PaneId) {
            controller
                .dispatch(GtkCommand::TogglePaneZoom { pane })
                .await;
            for _ in 0..100 {
                if controller.stack.visible_child_name().as_deref() == Some(PANE_ZOOM_PAGE)
                    && controller.pane_zoom.transition.borrow().is_none()
                {
                    break;
                }
                gtk::glib::timeout_future(Duration::from_millis(20)).await;
            }
            assert_eq!(controller.zoomed_pane(), Some(pane));
        }
        controller.focus_pane(first);
        assert!(wait_focus(&controller, &terminal_of(&controller, first)).await);

        // focus-pane in the visible workspace still moves keyboard focus.
        let (ack, done) = oneshot::channel();
        controller
            .dispatch(GtkCommand::FocusPane { pane: second, ack })
            .await;
        done.await.unwrap().unwrap();
        assert!(
            wait_focus(&controller, &terminal_of(&controller, second)).await,
            "focus-pane must focus a visible pane"
        );
        assert_eq!(controller.focused_pane.get(), Some(second));

        // focus-tab in the visible workspace focuses the newly active tab.
        controller
            .dispatch(GtkCommand::NewSurface { pane: second })
            .await;
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        let tabs: Vec<SurfaceId> = {
            let workspaces = store.ordered_workspaces().await;
            flowmux_ipc::protocol::describe_workspaces(&workspaces)
                .iter()
                .flat_map(|w| &w.panes)
                .find(|p| p.id == second)
                .expect("second pane in tree")
                .tabs
                .iter()
                .map(|tab| tab.id)
                .collect()
        };
        assert_eq!(tabs.len(), 2);
        let (ack, done) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ActivateSurface {
                pane: second,
                surface: tabs[0],
                ack: Some(ack),
            })
            .await;
        done.await.unwrap().unwrap();
        assert_eq!(
            controller.pane_registry.borrow().active_surface(second),
            Some(tabs[0])
        );
        let first_tab_widget: gtk::Widget = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&tabs[0])
            .expect("first tab terminal")
            .widget
            .clone()
            .upcast();
        assert!(
            wait_focus(&controller, &first_tab_widget).await,
            "focus-tab must focus the visible tab"
        );

        // Layout commands aimed at the zoomed workspace still clear the zoom.
        let ws_name = ws_id.to_string();
        zoom(&controller, second).await;
        let (ack, done) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitPane {
                pane: first,
                direction: SplitDirection::Horizontal,
                ack,
            })
            .await;
        done.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(
            controller.zoomed_pane(),
            None,
            "split in the zoomed workspace unzooms"
        );
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(ws_name.as_str())
        );

        zoom(&controller, second).await;
        let (ack, outcome) = oneshot::channel();
        controller
            .dispatch(GtkCommand::BrowserOpenSplit {
                target_pane: Some(first),
                url: "about:blank".into(),
                direction: SplitDirection::Vertical,
                ack,
            })
            .await;
        outcome.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(
            controller.zoomed_pane(),
            None,
            "browser open in the zoomed workspace unzooms"
        );
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(ws_name.as_str())
        );

        zoom(&controller, second).await;
        let (ack, done) = oneshot::channel();
        controller
            .dispatch(GtkCommand::FocusPane { pane: first, ack })
            .await;
        done.await.unwrap().unwrap();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(
            controller.zoomed_pane(),
            None,
            "focusing another pane in the zoomed workspace unzooms"
        );
        assert!(wait_focus(&controller, &terminal_of(&controller, first)).await);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn team_spawn_preserves_background_workspace_focus_and_zoom() {
        adw::init().unwrap();
        let store = StateStore::new_lazy(State::default());
        let root = std::env::temp_dir();
        let team_id = store.create_workspace_kind(None, root.clone(), true).await;
        let foreground_id = store.create_workspace(None, root.clone()).await;
        let team = store.get_workspace(team_id).await.unwrap();
        let foreground = store.get_workspace(foreground_id).await.unwrap();
        let source = team.surfaces[0].root_pane.first_leaf_id().unwrap();
        let foreground_pane = foreground.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.TeamBackgroundFocus")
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
        controller.render_workspace(&team);
        controller.render_workspace(&foreground);
        controller
            .split_pane(foreground_pane, SplitDirection::Vertical)
            .await
            .unwrap();
        controller.activate_workspace(foreground_id).await;
        controller.window.present();
        controller.focus_pane(foreground_pane);
        let frame = controller
            .pane_registry
            .borrow()
            .pane_frame(foreground_pane)
            .unwrap();
        let allocated = || {
            frame.is_mapped()
                && frame
                    .compute_bounds(&controller.content_overlay)
                    .and_then(WindowMoveRect::from_bounds)
                    .is_some()
                && controller
                    .stack
                    .compute_bounds(&controller.content_overlay)
                    .and_then(WindowMoveRect::from_bounds)
                    .is_some()
        };
        for _ in 0..100 {
            if allocated() {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert!(
            allocated(),
            "zoom needs a mapped pane and nonempty source/destination allocations"
        );
        controller
            .dispatch(GtkCommand::TogglePaneZoom {
                pane: foreground_pane,
            })
            .await;
        for _ in 0..100 {
            if controller.stack.visible_child_name().as_deref() == Some(PANE_ZOOM_PAGE) {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert_eq!(
            controller.stack.visible_child_name().as_deref(),
            Some(PANE_ZOOM_PAGE)
        );
        controller.focus_pane(foreground_pane);
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        let focus = gtk::prelude::GtkWindowExt::focus(&controller.window);
        let visible = controller.stack.visible_child_name();
        assert!(focus.is_some());
        assert_eq!(controller.zoomed_pane(), Some(foreground_pane));
        let mut target = source;
        let mut children = Vec::new();
        // Exercise both root replacement and a nested split while another workspace is visible.
        for _ in 0..2 {
            let (ack, response) = oneshot::channel();
            controller
                .dispatch(GtkCommand::TeamSpawn {
                    pane: target,
                    cwd: root.clone(),
                    shell: "/bin/sh".into(),
                    role: "worker".into(),
                    ack,
                })
                .await;
            let (child, surface) = response.await.unwrap().unwrap();
            gtk::glib::timeout_future(Duration::from_millis(100)).await;
            assert_eq!(store.active_workspace().await, Some(foreground_id));
            assert_eq!(controller.stack.visible_child_name(), visible);
            assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
            assert_eq!(controller.zoomed_pane(), Some(foreground_pane));
            assert_eq!(gtk::prelude::GtkWindowExt::focus(&controller.window), focus);
            assert_eq!(
                controller.pane_registry.borrow().active_surface(child),
                Some(surface)
            );
            assert!(controller
                .pane_registry
                .borrow()
                .active_terminal(child)
                .is_some());
            target = child;
            children.push((child, surface));
        }
        for (pane, surface) in children.into_iter().rev() {
            let (ack, response) = oneshot::channel();
            let command = if pane == target {
                GtkCommand::CloseFocused { pane, ack }
            } else {
                GtkCommand::CloseSurface { pane, surface, ack }
            };
            controller.dispatch(command).await;
            response.await.unwrap().unwrap();
            gtk::glib::timeout_future(Duration::from_millis(100)).await;
            assert_eq!(store.active_workspace().await, Some(foreground_id));
            assert_eq!(controller.stack.visible_child_name(), visible);
            assert_eq!(controller.zoomed_pane(), Some(foreground_pane));
            assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
            assert_eq!(gtk::prelude::GtkWindowExt::focus(&controller.window), focus);
        }
    }

    /// Regression: same terminal-identity contract across nested splits — the
    /// scenario the user reported was a deeper split tree, not a flat
    /// side-by-side. Build Pane A (claude) → split A right to get B → focus B
    /// → split B down to get C, so the tree is Split{A, Split{B, C}} with two
    /// levels of `gtk::Paned`. Closing C must collapse only the inner paned
    /// and leave A and B's terminal widgets intact.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_inner_pane_in_two_level_split_preserves_other_panes() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-nested");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane_a = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseNested")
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
        controller.render_workspace(&ws);

        let a_terminal_initial = controller
            .pane_registry
            .borrow()
            .active_terminal(pane_a)
            .expect("pane A terminal must be registered")
            .render_area()
            .clone();
        let a_frame_initial = controller
            .pane_registry
            .borrow()
            .pane_frame(pane_a)
            .expect("pane A frame must be registered");

        // First split: A | B (vertical split → side-by-side).
        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .expect("first split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_a, pane_b, SplitDirection::Vertical)
            .await
            .unwrap();

        let b_terminal_initial = controller
            .pane_registry
            .borrow()
            .active_terminal(pane_b)
            .expect("pane B terminal must be registered after first split")
            .render_area()
            .clone();

        // Second split: split B horizontally → B (top) over C (bottom).
        let (_, pane_c) = store
            .split_pane(pane_b, SplitDirection::Horizontal)
            .await
            .expect("second split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_b, pane_c, SplitDirection::Horizontal)
            .await
            .unwrap();

        // Sanity: A and B widgets identity unchanged across both splits.
        let a_terminal_after_splits = controller
            .pane_registry
            .borrow()
            .active_terminal(pane_a)
            .expect("pane A terminal must survive both splits")
            .render_area()
            .clone();
        let b_terminal_after_splits = controller
            .pane_registry
            .borrow()
            .active_terminal(pane_b)
            .expect("pane B terminal must survive its own split")
            .render_area()
            .clone();
        assert!(
            a_terminal_initial == a_terminal_after_splits,
            "pane A's terminal must be identical across nested splits"
        );
        assert!(
            b_terminal_initial == b_terminal_after_splits,
            "pane B's terminal must survive its own split"
        );

        // Close C (the deepest, newest pane). Tree should collapse to Split{A, B}.
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseFocused {
                pane: pane_c,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        let a_terminal_after_close = controller
            .pane_registry
            .borrow()
            .active_terminal(pane_a)
            .expect(
                "regression: pane A vanished from registry — the close fell back to a full \
                 rerender and any agent running in A is now dead",
            )
            .render_area()
            .clone();
        let b_terminal_after_close = controller
            .pane_registry
            .borrow()
            .active_terminal(pane_b)
            .expect("regression: pane B vanished from registry after closing inner sibling C")
            .render_area()
            .clone();
        let a_frame_after_close = controller
            .pane_registry
            .borrow()
            .pane_frame(pane_a)
            .expect("pane A's frame must still be registered after closing inner pane C");

        assert!(
            a_terminal_initial == a_terminal_after_close,
            "regression: closing inner pane C rebuilt pane A's terminal widget — claude/codex/shell killed"
        );
        assert!(
            b_terminal_initial == b_terminal_after_close,
            "regression: closing inner pane C rebuilt pane B's terminal widget"
        );
        assert!(
            a_frame_initial == a_frame_after_close,
            "regression: closing inner pane C rebuilt pane A's gtk::Frame"
        );
        assert!(
            controller
                .pane_registry
                .borrow()
                .pane_frame(pane_c)
                .is_none(),
            "pane C should be forgotten by the registry"
        );

        // Daemon-side state must agree: tree collapsed to two leaves [A, B].
        let ws_after = store.get_workspace(ws_id).await.unwrap();
        let mut leaves: std::collections::HashSet<PaneId> = std::collections::HashSet::new();
        ws_after.surfaces[0].root_pane.for_each_leaf(|id| {
            leaves.insert(id);
        });
        let expected: std::collections::HashSet<PaneId> = [pane_a, pane_b].into_iter().collect();
        assert_eq!(
            leaves, expected,
            "store should have collapsed the inner split to {{A, B}}"
        );
    }

    /// Regression: closing the currently focused pane (X-button on its tab,
    /// or Alt+W) used to leave `focused_pane` pointing at the now-removed
    /// PaneId, so the user lost keyboard focus entirely. Subsequent
    /// `Alt+arrow` calls then fell back to "no pane focused, focus the first
    /// leaf" instead of moving relative to where the user was.
    ///
    /// Expected behaviour: focus jumps to the most recently focused pane
    /// that still exists — i.e. the MRU head after we drop the closed pane.
    /// We exercise the nested-split shape the user actually reported
    /// (`A | (B / C)` — two levels of `gtk::Paned`) because in the flat
    /// side-by-side shape GTK's own "find a new focus child" pass on a
    /// `gtk::Stack` swap accidentally hides the bug; it is the
    /// grand-paned `set_*_child` slot replacement that does NOT auto-
    /// hand focus to the surviving sibling, so an explicit handoff is
    /// required there.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_focused_pane_in_nested_split_moves_focus_to_previous_pane() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-focus-prev-nested");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane_a = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseFocusedPrevNested")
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
        controller.render_workspace(&ws);

        // First split: A | B (vertical → side-by-side at the workspace root).
        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .expect("first split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_a, pane_b, SplitDirection::Vertical)
            .await
            .unwrap();

        // Second split: B / C (horizontal → top/bottom inside the right slot).
        // Tree shape: Split{ Leaf(A), Split{ Leaf(B), Leaf(C) } }. Closing C
        // collapses the inner gtk::Paned via grand_paned.set_end_child(B), which
        // is the path that did not auto-transfer focus.
        let (_, pane_c) = store
            .split_pane(pane_b, SplitDirection::Horizontal)
            .await
            .expect("second split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_b, pane_c, SplitDirection::Horizontal)
            .await
            .unwrap();

        // Reproduce the user's focus history so MRU = [C, B, A] (C is current,
        // B was previous). Closing the focused pane C should hand focus back to B.
        for p in [pane_a, pane_b, pane_c] {
            controller.focused_pane.set(Some(p));
            controller
                .dispatch(GtkCommand::PaneFocused { pane: p })
                .await;
        }
        assert_eq!(controller.focused_pane.get(), Some(pane_c));

        // Close the focused pane C (X-button on its tab, or Alt+W).
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseFocused {
                pane: pane_c,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        // grab_focus from focus_after_close runs inside an idle handler. Pump
        // one idle via a oneshot so the on_focus callback (wired through
        // EventControllerFocus) has a chance to update focused_pane.
        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(
            controller.focused_pane.get(),
            Some(pane_b),
            "regression: closing the focused pane in a nested split must hand focus to the previous MRU pane (B), not leave focused_pane stuck on the removed C"
        );
        assert!(
            controller
                .pane_registry
                .borrow()
                .pane_frame(pane_c)
                .is_none(),
            "closed pane C should be forgotten by the registry"
        );
    }

    /// Regression-companion: closing a *non-focused* pane must not steal
    /// focus from whichever pane the user is actually typing in. This pins
    /// the contract that `focus_after_close` is a no-op when the closed
    /// pane wasn't the focused one — without it, an over-eager "always
    /// pick MRU head" would hijack focus on every X-button click.
    ///
    /// We use the same nested-split shape as the focused-close test so the
    /// close path actually exercises grand_paned slot replacement (the only
    /// path where focus_after_close can disagree with GTK's own focus
    /// chain handling).
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_unfocused_pane_in_nested_split_keeps_focus_where_it_was() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-unfocused-keep-nested");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane_a = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseUnfocusedKeepNested")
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
        controller.render_workspace(&ws);

        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .expect("first split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_a, pane_b, SplitDirection::Vertical)
            .await
            .unwrap();
        let (_, pane_c) = store
            .split_pane(pane_b, SplitDirection::Horizontal)
            .await
            .expect("second split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_b, pane_c, SplitDirection::Horizontal)
            .await
            .unwrap();

        // Focus order: C → B → A, so MRU = [A, B, C] and the user is typing
        // in A. Closing the unfocused pane C must leave A still focused.
        for p in [pane_c, pane_b, pane_a] {
            controller.focused_pane.set(Some(p));
            controller
                .dispatch(GtkCommand::PaneFocused { pane: p })
                .await;
        }
        assert_eq!(controller.focused_pane.get(), Some(pane_a));

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseFocused {
                pane: pane_c,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().unwrap();

        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(
            controller.focused_pane.get(),
            Some(pane_a),
            "closing an unfocused pane must not steal focus from the pane the user is typing in"
        );
    }

    /// Regression: after Alt+W confirmation, the shared close path must
    /// restore focus just like CloseFocused. When the focused pane has only
    /// one tab CloseSurface falls through to the daemon's `PaneRemoved`
    /// outcome, but the GTK side originally only ran the incremental
    /// collapse and forgot to hand focus to a sibling — leaving
    /// `focused_pane` pointing at the dead pane id. The user reported
    /// this as "Alt+W on a multi-split pane stops focusing anything".
    ///
    /// Same nested-split shape as the CloseFocused regression so the
    /// grand-paned slot replacement is exercised; only the dispatched
    /// command differs.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_focused_pane_via_alt_w_in_nested_split_focuses_sibling() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-close-surface-prev-nested");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane_a = ws.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CloseSurfacePrevNested")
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
        controller.render_workspace(&ws);

        // Tree shape: Split{ Leaf(A), Split{ Leaf(B), Leaf(C) } }.
        let (_, pane_b) = store
            .split_pane(pane_a, SplitDirection::Vertical)
            .await
            .expect("first split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_a, pane_b, SplitDirection::Vertical)
            .await
            .unwrap();
        let (_, pane_c) = store
            .split_pane(pane_b, SplitDirection::Horizontal)
            .await
            .expect("second split should succeed");
        controller
            .apply_split_incremental_or_rerender(ws_id, pane_b, pane_c, SplitDirection::Horizontal)
            .await
            .unwrap();

        for p in [pane_a, pane_b, pane_c] {
            controller.focused_pane.set(Some(p));
            controller
                .dispatch(GtkCommand::PaneFocused { pane: p })
                .await;
        }
        assert_eq!(controller.focused_pane.get(), Some(pane_c));

        // Alt+W must wait for consent before closing the captured active surface.
        let surface_c = controller
            .pane_registry
            .borrow()
            .active_surface(pane_c)
            .expect("focused pane must have an active surface");
        controller.window.present();
        for response in ["cancel", "close"] {
            let (ack, result) = oneshot::channel();
            let closing = controller.clone();
            glib::spawn_future_local(async move {
                closing
                    .dispatch(GtkCommand::ConfirmCloseSurface {
                        pane: pane_c,
                        surface: surface_c,
                        ack,
                    })
                    .await;
            });
            let dialog = glib::future_with_timeout(Duration::from_secs(2), async {
                loop {
                    if let Some(dialog) = controller.window.visible_dialog() {
                        break dialog.downcast::<adw::AlertDialog>().unwrap();
                    }
                    glib::timeout_future(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
            assert_eq!(dialog.close_response(), "cancel");
            assert!(store.surface_title(pane_c, surface_c).await.is_some());
            glib::timeout_future(Duration::from_millis(300)).await;
            let label = dialog.response_label(response);
            let mut pending = vec![dialog.clone().upcast::<gtk::Widget>()];
            let mut clicked = false;
            while let Some(widget) = pending.pop() {
                if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                    if button.label().as_deref() == Some(label.as_str()) {
                        button.emit_clicked();
                        clicked = true;
                        break;
                    }
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    child = widget.next_sibling();
                    pending.push(widget);
                }
            }
            assert!(clicked, "confirmation response button missing");
            let result = glib::future_with_timeout(Duration::from_secs(2), result)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result.is_ok(), response == "close");
            assert_eq!(
                store.surface_title(pane_c, surface_c).await.is_some(),
                response == "cancel"
            );
            glib::future_with_timeout(Duration::from_secs(2), async {
                while controller.window.visible_dialog().is_some() {
                    glib::timeout_future(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }

        // grab_focus runs from an idle handler; pump one idle cycle so the
        // EventControllerFocus on_focus callback updates focused_pane.
        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(
            controller.focused_pane.get(),
            Some(pane_b),
            "regression: Alt+W (CloseSurface) on the focused pane in a nested split must hand focus to the previous MRU sibling, not leave focused_pane stuck on the removed pane id"
        );
        assert!(
            controller
                .pane_registry
                .borrow()
                .pane_frame(pane_c)
                .is_none(),
            "closed pane C should be forgotten by the registry"
        );
    }

    // ===== Dock-badge / unread sweep scenarios =====
    //
    // The dock badge is driven by `NotificationStore::unread_count()` —
    // every dispatcher path that flips an entry to read must leave
    // `unread_count()` at the value the launcher should publish next.
    // The tests below exercise the full dispatch loop (`AddNotification`,
    // `ActivateWorkspace`, `SetNotificationDesktopId`,
    // `close_desktop_notifications`) for the scenarios that historically
    // left the dock badge stuck on a stale value: rapid push + activate
    // sequences, multi-workspace isolation, repeat activation, global
    // notifications, and late desktop-id races.

    /// Helper: build a controller with a single workspace and return
    /// `(controller, ws_id, pane_id)`.
    pub(super) async fn build_single_workspace_controller(
        app_id: &str,
    ) -> (WindowController, WorkspaceId, PaneId) {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join(format!("flowmux-badge-{app_id}"));
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store.create_workspace(Some("ws".into()), root).await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder().application_id(app_id).build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let controller = WindowController::new(
            &app,
            store.clone(),
            Arc::new(ResolvedTheme::load()),
            bridge,
            gtk::CssProvider::new(),
            None,
        );
        // `WindowController::new` loads the developer's real options.json, so
        // pin options that affect these assertions.
        {
            let mut options = controller.options.borrow_mut();
            options.system_notifications_enabled = true;
            options.agent_bar_mode = true;
        }
        controller.render_workspace(&ws);
        store.set_active_workspace(Some(ws_id)).await;
        (controller, ws_id, pane)
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn usage_bar_is_last_content_row_below_agent_bar_outside_side_panel() {
        let (controller, _, _) =
            build_single_workspace_controller("com.flowmux.App.UiTest.UsageBarLayout").await;
        let usage = &controller.sidebar.usage.bar.root;
        let agent = &controller.agent_bar.bar.root;
        assert_eq!(agent.next_sibling().as_ref(), Some(usage.upcast_ref()));
        assert!(usage.next_sibling().is_none());
        assert_eq!(usage.parent(), agent.parent());
        assert_ne!(usage.parent(), controller.sidebar.root.parent());
        assert!(!usage.is_visible());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn set_agent_status_dispatch_refreshes_agent_bar_visibility() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentBarSetStatus").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .expect("single workspace pane should have an active surface");

        assert!(
            !agent_bar_visible(&controller),
            "Agent Bar should stay hidden while no live agents exist"
        );

        controller
            .store
            .set_agent_activity(
                surface,
                Some(flowmux_core::AgentPresence::new(
                    "codex",
                    flowmux_core::AgentActivity::Running,
                    Some(42),
                )),
            )
            .await;
        controller
            .dispatch(GtkCommand::SetAgentStatus { workspace: ws_id })
            .await;
        assert!(
            agent_bar_visible(&controller),
            "SetAgentStatus must refresh Agent Bar after a live agent appears"
        );

        controller.store.set_agent_activity(surface, None).await;
        controller
            .dispatch(GtkCommand::SetAgentStatus { workspace: ws_id })
            .await;
        assert!(
            !agent_bar_visible(&controller),
            "SetAgentStatus must hide Agent Bar after the last agent is cleared"
        );
    }

    #[cfg(not(target_os = "macos"))]
    async fn wait_for_agent_display_refresh(controller: &WindowController) {
        for _ in 0..200 {
            if controller.agent_bar.display_refresh_task.borrow().is_none() {
                return;
            }
            glib::timeout_future(Duration::from_millis(25)).await;
        }
        panic!("agent display refresh did not finish");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_display_burst_yields_and_renders_latest_state() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentDisplayBurst").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        for tick in 0..20 {
            let mut agent = flowmux_core::AgentPresence::new(
                "codex",
                flowmux_core::AgentActivity::Running,
                Some(std::process::id()),
            );
            agent.custom_status = Some(format!("burst {tick}"));
            controller
                .store
                .set_agent_activity(surface, Some(agent))
                .await;
            controller.schedule_agent_display_refresh(workspace);
        }
        assert!(
            !agent_bar_visible(&controller),
            "burst must not render synchronously"
        );
        let input_ran = Rc::new(Cell::new(false));
        let ran = input_ran.clone();
        let overview = controller.agent_bar.bar.root.clone();
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            assert!(
                !overview.is_visible(),
                "input/layout must precede overview rendering"
            );
            ran.set(true);
            glib::ControlFlow::Break
        });
        wait_for_agent_display_refresh(&controller).await;
        assert!(input_ran.get());
        assert!(agent_bar_label_texts(&controller)
            .iter()
            .any(|text| text == "burst 19"));
        assert!(!agent_bar_label_texts(&controller)
            .iter()
            .any(|text| text == "burst 0"));

        controller.window.present();
        controller.schedule_agent_display_refresh(workspace);
        controller.window.destroy();
        assert!(controller.agent_bar.display_refresh_task.borrow().is_none());
        assert!(controller.agent_bar.pending_workspaces.borrow().is_empty());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn terminal_content_dispatch_refreshes_agent_items_without_focus_event() {
        use vte::prelude::*;

        let (controller, _ws_id, pane) = build_single_workspace_controller(
            "com.flowmux.App.UiTest.AgentTerminalContentsChanged",
        )
        .await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .expect("single workspace pane should have an active surface");
        let terminal = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&surface)
            .cloned()
            .expect("surface should have a terminal widget");
        // A live PID keeps the controller's real process poll from removing this fixture.
        let mut presence = flowmux_core::AgentPresence::new(
            "codex",
            flowmux_core::AgentActivity::Idle,
            Some(std::process::id()),
        );
        presence.source = Some(flowmux_core::AGENT_SOURCE_PROC.into());
        controller
            .store
            .set_agent_activity(surface, Some(presence))
            .await;

        terminal
            .widget
            .feed(b"\x1b[2J\x1b[HWorking (0s - esc to interrupt)\r\n");
        for _ in 0..40 {
            if terminal
                .screen_text()
                .is_some_and(|text| text.contains("Working (0s"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert!(terminal
            .screen_text()
            .is_some_and(|text| text.contains("Working (0s")));
        controller
            .dispatch(GtkCommand::TerminalContentsChanged { surface })
            .await;
        wait_for_agent_display_refresh(&controller).await;
        assert!(agent_bar_visible(&controller));
        assert!(agent_bar_label_texts(&controller)
            .iter()
            .any(|text| text.starts_with("Working (0s")));

        terminal
            .widget
            .feed(b"\x1b[2J\x1b[Hcodex needs approval\r\n");
        for _ in 0..40 {
            if terminal
                .screen_text()
                .is_some_and(|text| text.contains("codex needs approval"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert!(terminal
            .screen_text()
            .is_some_and(|text| text.contains("codex needs approval")));
        controller.poll_agent_processes().await;
        controller
            .dispatch(GtkCommand::TerminalContentsChanged { surface })
            .await;
        wait_for_agent_display_refresh(&controller).await;
        assert!(agent_bar_label_texts(&controller)
            .iter()
            .any(|text| text == "blocked"));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn hidden_workspace_terminal_events_refresh_agent_and_workspace_items() {
        use vte::prelude::*;

        adw::init().expect("libadwaita should initialize in GTK test");
        let store = StateStore::new_lazy(State::default());
        let background_root = std::env::temp_dir().join("flowmux-agent-background-events");
        let foreground_root = std::env::temp_dir().join("flowmux-agent-foreground-events");
        std::fs::create_dir_all(&background_root).unwrap();
        std::fs::create_dir_all(&foreground_root).unwrap();
        let background_workspace = store
            .create_workspace(Some("background".into()), background_root)
            .await;
        let foreground_workspace = store
            .create_workspace(Some("foreground".into()), foreground_root)
            .await;
        let background = store.get_workspace(background_workspace).await.unwrap();
        let foreground = store.get_workspace(foreground_workspace).await.unwrap();
        let background_pane = background.surfaces[0].root_pane.first_leaf_id().unwrap();
        let foreground_pane = foreground.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.AgentBackgroundEvents")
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
        controller.options.borrow_mut().agent_bar_mode = true;
        controller.render_workspace(&background);
        controller.render_workspace(&foreground);
        store.set_active_workspace(Some(foreground_workspace)).await;
        controller.focused_pane.set(Some(foreground_pane));
        controller.window.present();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;

        let background_surface = controller
            .pane_registry
            .borrow()
            .active_surface(background_pane)
            .expect("background pane should have an active surface");
        let terminal = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&background_surface)
            .cloned()
            .expect("background surface should have a terminal widget");
        assert!(
            !terminal.container.is_mapped(),
            "test setup must leave the source workspace hidden"
        );
        assert_eq!(
            store.snapshot().await.active_workspace,
            Some(foreground_workspace)
        );

        terminal
            .widget
            .feed(b"\x1b[2J\x1b[HWorking (0s - esc to interrupt)\r\n");
        for _ in 0..40 {
            if terminal
                .screen_text()
                .is_some_and(|text| text.contains("Working (0s"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert!(
            terminal
                .screen_text()
                .is_some_and(|text| text.contains("Working (0s")),
            "hidden terminal text must be readable before refreshing Agent state"
        );
        // Use a live PID-backed hook presence so the controller's real 2s
        // process poll cannot race this fixture and remove it.
        store
            .report_agent_status(
                background_surface,
                flowmux_core::AgentStatusReport {
                    name: "codex".into(),
                    status: Some(flowmux_core::AgentStatus::Idle),
                    activity: Some(flowmux_core::AgentActivity::Idle),
                    pid: Some(std::process::id()),
                    source: Some("flowmux:hook".into()),
                    seq: Some(1),
                    session_id: Some("ui-test-session".into()),
                    ..Default::default()
                },
            )
            .await;
        assert_eq!(
            store.workspace_agent_status(background_workspace).await,
            Some(flowmux_core::AgentStatus::Idle),
            "test setup must seed a background Agent presence"
        );
        controller
            .sync_workspace_agent_status(background_workspace)
            .await;
        let (ack, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::TerminalOutputObserved {
                surface: background_surface,
                alternate_screen: None,
                ack,
            })
            .await;
        ack_rx.await.unwrap();
        assert_eq!(
            store.workspace_agent_status(background_workspace).await,
            Some(flowmux_core::AgentStatus::Working),
            "hidden workspace output must update the shared Agent model"
        );
        wait_for_agent_display_refresh(&controller).await;
        assert!(
            agent_bar_label_texts(&controller)
                .iter()
                .any(|text| text == "Working (0s - esc to interrupt)"),
            "hidden workspace output must refresh its Agent item"
        );
        assert!(controller
            .sidebar
            .workspace_row_contains(background_workspace, "Working (0s - esc to interrupt)"));
        assert!(sidebar_label_texts(&controller)
            .iter()
            .any(|text| text.starts_with("Working (0s - esc to interrupt) ·")));

        terminal
            .widget
            .feed(b"\x1b[2J\x1b[HWorking (1s - esc to interrupt)\r\n");
        for _ in 0..40 {
            if terminal
                .screen_text()
                .is_some_and(|text| text.contains("Working (1s"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        let (ack, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::TerminalOutputObserved {
                surface: background_surface,
                alternate_screen: None,
                ack,
            })
            .await;
        ack_rx.await.unwrap();
        wait_for_agent_display_refresh(&controller).await;
        assert!(controller
            .sidebar
            .workspace_row_contains(background_workspace, "Working (1s - esc to interrupt)"));
        assert!(sidebar_label_texts(&controller)
            .iter()
            .any(|text| text.starts_with("Working (1s - esc to interrupt) ·")));

        terminal
            .widget
            .feed(b"\x1b[2J\x1b[Hcodex needs approval\r\n");
        for _ in 0..40 {
            if terminal
                .screen_text()
                .is_some_and(|text| text.contains("codex needs approval"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        let (ack, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::TerminalOutputObserved {
                surface: background_surface,
                alternate_screen: None,
                ack,
            })
            .await;
        ack_rx.await.unwrap();
        wait_for_agent_display_refresh(&controller).await;
        assert!(
            controller
                .sidebar
                .workspace_row_contains(background_workspace, "blocked"),
            "hidden workspace output must refresh its workspace item"
        );
        assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
        assert_eq!(
            store.snapshot().await.active_workspace,
            Some(foreground_workspace)
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn process_agent_sync_refreshes_activity_panel_visibility() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.ActivityProcessSync").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .expect("single workspace pane should have an active surface");
        controller.options.borrow_mut().agent_bar_mode = false;
        controller.sidebar.set_agent_bar_mode(false);
        controller.window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;

        controller
            .store
            .set_agent_activity(
                surface,
                Some(flowmux_core::AgentPresence::new(
                    "claude",
                    flowmux_core::AgentActivity::Running,
                    Some(42),
                )),
            )
            .await;
        assert_eq!(
            current_activity_entries(&controller.store.agent_bar_model().await).len(),
            1,
            "test setup must create one live Agent"
        );
        controller.sync_workspace_agent_status(ws_id).await;
        assert_eq!(
            current_activity_entries(&controller.store.agent_bar_model().await).len(),
            1,
            "Agent sync must preserve the live Agent"
        );
        assert!(
            activity_panel_visible(&controller),
            "process-detected Agents must show Agent Activity"
        );

        controller.store.set_agent_activity(surface, None).await;
        controller.sync_workspace_agent_status(ws_id).await;
        assert!(
            !activity_panel_visible(&controller),
            "Agent Activity must hide when process detection clears the last Agent"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn background_cwd_event_refreshes_activity_agent_tab_name() {
        let (controller, background_workspace, background_pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.ActivityBackgroundCwd").await;
        let background_surface = controller
            .pane_registry
            .borrow()
            .active_surface(background_pane)
            .expect("single workspace pane should have an active surface");
        let foreground_root = std::env::temp_dir().join("flowmux-activity-foreground");
        std::fs::create_dir_all(&foreground_root).unwrap();
        let foreground_workspace = controller
            .store
            .create_workspace(Some("foreground".into()), foreground_root)
            .await;
        let foreground = controller
            .store
            .get_workspace(foreground_workspace)
            .await
            .expect("foreground workspace should exist");
        let foreground_pane = foreground.surfaces[0]
            .root_pane
            .first_leaf_id()
            .expect("foreground workspace should have a pane");
        controller.render_workspace(&foreground);
        controller
            .store
            .set_active_workspace(Some(foreground_workspace))
            .await;
        controller.focused_pane.set(Some(foreground_pane));
        controller.options.borrow_mut().agent_bar_mode = false;
        controller.sidebar.set_agent_bar_mode(false);
        controller
            .store
            .set_agent_activity(
                background_surface,
                Some(flowmux_core::AgentPresence::new(
                    "claude",
                    flowmux_core::AgentActivity::Running,
                    Some(42),
                )),
            )
            .await;
        controller
            .sync_workspace_agent_status(background_workspace)
            .await;
        let initial_tab_name = controller
            .store
            .surface_title(background_pane, background_surface)
            .await
            .expect("Agent tab should exist");
        assert!(sidebar_label_texts(&controller)
            .iter()
            .any(|text| text == &format!("working · {initial_tab_name}")));

        controller
            .dispatch(GtkCommand::TerminalCwdChanged {
                pane: background_pane,
                surface: background_surface,
                cwd: std::path::PathBuf::from("/tmp/background-agent-dir"),
            })
            .await;

        assert_eq!(controller.focused_pane.get(), Some(foreground_pane));
        assert_eq!(
            controller.store.snapshot().await.active_workspace,
            Some(foreground_workspace)
        );
        let updated_tab_name = controller
            .store
            .surface_title(background_pane, background_surface)
            .await
            .expect("Agent tab should still exist");
        let labels = sidebar_label_texts(&controller);
        assert!(
            labels
                .iter()
                .any(|text| text == &format!("working · {updated_tab_name}")),
            "rendered labels: {labels:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_attention_summary_tracks_live_waits_across_all_displays() {
        use flowmux_core::{
            AgentActivity, AgentPresence, AgentRetryState, AgentWaitActor, AgentWaitReason,
            AgentWaitScope, AgentWaitSummary,
        };
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentAttentionSummary").await;
        controller.options.borrow_mut().agent_bar_mode = true;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let mut agent = AgentPresence::new("test agent", AgentActivity::NeedsInput, None);
        agent.seen = false;
        agent.pending_waits = vec![AgentWaitSummary {
            scope: AgentWaitScope::Session,
            reason: AgentWaitReason::Quota,
            actor: AgentWaitActor::User,
            retry: AgentRetryState::Manual,
            context_evidence: None,
            count: 1,
            since: chrono::Utc::now(),
        }];
        for (seen, automatic, expected) in [
            (false, false, "Input 1"),
            (true, false, "Input 1"),
            (true, true, "Waiting 1"),
            (true, false, "Input 1"),
        ] {
            agent.seen = seen;
            agent.pending_waits[0].actor = if automatic {
                AgentWaitActor::External
            } else {
                AgentWaitActor::User
            };
            agent.pending_waits[0].retry = if automatic {
                AgentRetryState::Automatic
            } else {
                AgentRetryState::Manual
            };
            controller
                .store
                .set_agent_activity(surface, Some(agent.clone()))
                .await;
            controller
                .dispatch(GtkCommand::SetAgentStatus { workspace })
                .await;
            assert!(agent_bar_label_texts(&controller)
                .iter()
                .any(|text| text == expected));
            let labels = sidebar_label_texts(&controller);
            assert!(
                labels.iter().filter(|text| *text == expected).count() >= 2,
                "workspace and panel: {labels:?}"
            );
            assert!(
                labels
                    .iter()
                    .any(|text| text == &format!("All live agents · {expected}")),
                "popover: {labels:?}"
            );
            let actual = controller
                .store
                .located_agent_presence(surface)
                .await
                .unwrap()
                .presence;
            assert_eq!(actual.pending_waits, agent.pending_waits);
        }
        controller.store.set_agent_activity(surface, None).await;
        controller
            .dispatch(GtkCommand::SetAgentStatus { workspace })
            .await;
        assert!(!agent_bar_visible(&controller));
        assert!(!sidebar_label_texts(&controller)
            .iter()
            .any(|text| text == "Input 1"));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stale_moved_agent_close_preserves_the_current_surface_and_zoom() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.StaleAgentClose").await;
        controller
            .split_pane(pane, SplitDirection::Vertical)
            .await
            .unwrap();
        controller.activate_workspace(workspace).await;
        controller.window.present();
        for _ in 0..100 {
            if controller.stack.width() > 0 && controller.stack.is_mapped() {
                break;
            }
            glib::timeout_future(Duration::from_millis(20)).await;
        }
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        controller
            .dispatch(GtkCommand::TogglePaneZoom { pane })
            .await;
        for _ in 0..100 {
            if controller.pane_zoom.transition.borrow().is_none() {
                break;
            }
            glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert_eq!(controller.zoomed_pane(), Some(pane));
        let before =
            serde_json::to_value(controller.store.get_workspace(workspace).await.unwrap()).unwrap();
        let terminal_generation =
            controller.pane_registry.borrow().terminals[&surface].program_status_generation;
        controller
            .dispatch(GtkCommand::CloseMovedAgentView {
                pane,
                surface,
                owner: flowmux_ipc::agent_host::AgentViewOwner {
                    surface: SurfaceId::new(),
                    key: flowmux_ipc::agent_host::AttachmentKey {
                        instance: flowmux_core::AgentInstanceId::new(),
                        epoch: uuid::Uuid::new_v4(),
                        lease: uuid::Uuid::new_v4(),
                        generation: 1,
                    },
                },
                terminal_generation,
            })
            .await;
        assert_eq!(controller.zoomed_pane(), Some(pane));
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane),
            Some(surface)
        );
        assert_eq!(
            serde_json::to_value(controller.store.get_workspace(workspace).await.unwrap()).unwrap(),
            before
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn restored_agent_cleanup_rechecks_owner_terminal_generation_and_explicit_open() {
        use crate::ui::agent_connection::AgentViewTakeover;
        use flowmux_ipc::agent_host::{AgentInstance, AgentViewOwner, AttachmentKey, ProcessState};
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.RestoredAgentCleanup").await;
        let binding = flowmux_core::AgentViewBinding {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
        };
        let (_, _, surface, _) = controller
            .store
            .ensure_agent_view(pane, binding, "Obsolete Agent".into(), "/tmp".into())
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(workspace, pane, surface, None)
            .await
            .unwrap();
        let terminal = controller.pane_registry.borrow().terminals[&surface].clone();
        let owner = AgentViewOwner {
            key: AttachmentKey {
                instance: binding.instance,
                epoch: binding.epoch,
                lease: uuid::Uuid::new_v4(),
                generation: 2,
            },
            surface: SurfaceId::new(),
        };
        controller.bridge.agent_registry.send_modify(|snapshot| {
            snapshot.agents.push(AgentInstance {
                instance: binding.instance,
                epoch: binding.epoch,
                provider: "fixture".into(),
                label: "Current Agent".into(),
                cwd: "/tmp".into(),
                pid: None,
                process_start: None,
                boot_id: None,
                state: ProcessState::Running,
                force_terminate_allowed: false,
                exit_status: None,
                view: None,
                attachment: None,
                view_owner: Some(owner),
                error: None,
                presence: None,
                shell: false,
            })
        });
        let command = |owner, terminal_generation| GtkCommand::CloseMovedAgentView {
            pane,
            surface,
            owner,
            terminal_generation,
        };
        // An unavailable Host and delayed commands cannot delete a newer view.
        controller
            .dispatch(command(owner, terminal.program_status_generation))
            .await;
        assert!(controller.store.agent_view(binding).await.is_some());
        controller
            .bridge
            .agent_registry
            .send_modify(|snapshot| snapshot.available = true);
        controller
            .dispatch(command(owner, uuid::Uuid::new_v4()))
            .await;
        assert!(controller.store.agent_view(binding).await.is_some());
        controller
            .dispatch(command(
                AgentViewOwner {
                    surface: SurfaceId::new(),
                    ..owner
                },
                terminal.program_status_generation,
            ))
            .await;
        assert!(controller.store.agent_view(binding).await.is_some());
        terminal
            .agent_connection
            .borrow_mut()
            .as_mut()
            .unwrap()
            .takeover = Some(AgentViewTakeover {
            previous: None,
            token: uuid::Uuid::new_v4(),
            pane,
            workspace,
        });
        controller
            .dispatch(command(owner, terminal.program_status_generation))
            .await;
        assert!(controller.store.agent_view(binding).await.is_some());
        terminal
            .agent_connection
            .borrow_mut()
            .as_mut()
            .unwrap()
            .takeover = None;
        controller
            .dispatch(command(owner, terminal.program_status_generation))
            .await;
        assert!(controller.store.agent_view(binding).await.is_none());
        assert!(controller.store.get_workspace(workspace).await.is_some());
        assert!(!controller.pane_registry.borrow().has_surface(pane, surface));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stale_agent_admission_preserves_the_destination_layout() {
        use crate::ui::agent_connection::{AgentConnection, AgentViewTakeover};
        use flowmux_ipc::agent_host::AttachmentKey;
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentAdmission").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let previous = AttachmentKey {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
            lease: uuid::Uuid::new_v4(),
            generation: 1,
        };
        let next = AttachmentKey {
            generation: 2,
            lease: uuid::Uuid::new_v4(),
            ..previous
        };
        let binding = flowmux_core::AgentViewBinding {
            instance: previous.instance,
            epoch: previous.epoch,
        };
        let token = uuid::Uuid::new_v4();
        let terminal = controller.pane_registry.borrow().terminals[&surface].clone();
        let pid = u32::try_from(terminal.pid.get().unwrap()).unwrap();
        let birth = flowmux_procmon::process_start_time(pid).unwrap();
        *terminal.agent_connection.borrow_mut() =
            Some(AgentConnection::new(binding, &gtk::Overlay::new()));
        let before =
            serde_json::to_value(controller.store.get_workspace(workspace).await.unwrap()).unwrap();
        let (ack, reply) = tokio::sync::oneshot::channel();
        controller
            .dispatch(GtkCommand::CommitAgentViewReady {
                surface,
                token,
                key: next,
                sequence: 0,
                relay_pid: pid,
                relay_start: birth,
                ack,
            })
            .await;
        assert!(reply
            .await
            .unwrap()
            .unwrap_err()
            .contains("No explicit move"));
        for (candidate_token, candidate_pane, key) in [
            (uuid::Uuid::new_v4(), pane, next),
            (token, PaneId::new(), next),
            (token, pane, previous),
        ] {
            terminal
                .agent_connection
                .borrow_mut()
                .as_mut()
                .unwrap()
                .takeover = Some(AgentViewTakeover {
                previous: Some(previous),
                token,
                pane: candidate_pane,
                workspace,
            });
            assert!(controller
                .commit_agent_view_ready(surface, candidate_token, key, 0, pid, birth)
                .await
                .unwrap_err()
                .contains("changed before admission"));
        }
        terminal
            .agent_connection
            .borrow_mut()
            .as_mut()
            .unwrap()
            .started = std::time::Instant::now()
            - flowmux_ipc::agent_host::ATTACH_TIMEOUT
            - Duration::from_secs(1);
        assert!(controller
            .commit_agent_view_ready(surface, token, next, 0, pid, birth)
            .await
            .unwrap_err()
            .contains("timed out before admission"));
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane),
            Some(surface)
        );
        assert_eq!(
            serde_json::to_value(controller.store.get_workspace(workspace).await.unwrap()).unwrap(),
            before
        );
        terminal.agent_connection.borrow_mut().take();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn managed_drop_rejects_a_closed_target_tab_before_creating_a_view() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentDropTarget").await;
        let agent = flowmux_ipc::agent_host::AgentInstance {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
            provider: "codex".into(),
            label: "Missing target".into(),
            cwd: "/tmp".into(),
            pid: None,
            process_start: None,
            boot_id: None,
            state: flowmux_ipc::agent_host::ProcessState::Running,
            force_terminate_allowed: false,
            exit_status: None,
            view: None,
            attachment: None,
            view_owner: None,
            error: None,
            presence: None,
            shell: false,
        };
        let binding = flowmux_core::AgentViewBinding {
            instance: agent.instance,
            epoch: agent.epoch,
        };
        let before =
            serde_json::to_value(controller.store.get_workspace(workspace).await.unwrap()).unwrap();
        for after in [false, true] {
            assert_eq!(
                controller
                    .open_agent_view_at(pane, agent.clone(), Some((SurfaceId::new(), after)))
                    .await
                    .unwrap_err(),
                "Agent destination tab closed"
            );
            assert!(controller.store.agent_view(binding).await.is_none());
            assert_eq!(
                serde_json::to_value(controller.store.get_workspace(workspace).await.unwrap())
                    .unwrap(),
                before
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn missing_host_does_not_reclassify_managed_views_as_tab_bound() {
        let (controller, _, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentOwnership").await;
        let ordinary = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let (_, _, managed, _) = controller
            .store
            .ensure_agent_view(
                pane,
                flowmux_core::AgentViewBinding {
                    instance: flowmux_core::AgentInstanceId::new(),
                    epoch: uuid::Uuid::new_v4(),
                },
                "Managed test".into(),
                PathBuf::from("/tmp"),
            )
            .await
            .unwrap();
        for surface in [ordinary, managed] {
            controller
                .store
                .set_agent_activity(
                    surface,
                    Some(flowmux_core::AgentPresence::new(
                        "codex",
                        flowmux_core::AgentActivity::Running,
                        Some(42),
                    )),
                )
                .await;
        }
        let model = controller.store.agent_bar_model().await;
        assert!(model.items.iter().any(|item| item.surface == managed));
        assert!(controller.bridge.agent_registry.borrow().agents.is_empty());
        let model = controller.agent_display_model(model).await;
        assert_eq!(model.items.len(), 1);
        assert_eq!(model.items[0].surface, ordinary);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_bar_option_hides_live_agent_bar() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.AgentBarOption").await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .expect("single workspace pane should have an active surface");

        controller.options.borrow_mut().agent_bar_mode = false;
        controller
            .store
            .set_agent_activity(
                surface,
                Some(flowmux_core::AgentPresence::new(
                    "codex",
                    flowmux_core::AgentActivity::Running,
                    Some(42),
                )),
            )
            .await;
        controller
            .dispatch(GtkCommand::SetAgentStatus { workspace: ws_id })
            .await;
        assert!(
            !agent_bar_visible(&controller),
            "disabled Agent Bar option must hide live agent items"
        );

        controller.options.borrow_mut().agent_bar_mode = true;
        controller.refresh_agent_displays().await;
        assert!(
            agent_bar_visible(&controller),
            "re-enabling Agent Bar should render existing live agents"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_bar_and_activity_items_activate_workspace_pane_and_surface() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root_a = std::env::temp_dir().join("flowmux-agent-bar-click-a");
        let root_b = std::env::temp_dir().join("flowmux-agent-bar-click-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_a = store
            .create_workspace(Some("a".into()), root_a.clone())
            .await;
        let ws_b = store
            .create_workspace(Some("b".into()), root_b.clone())
            .await;
        let ws_a_model = store.get_workspace(ws_a).await.unwrap();
        let ws_b_model = store.get_workspace(ws_b).await.unwrap();
        let pane_a = ws_a_model.surfaces[0].root_pane.first_leaf_id().unwrap();
        let pane_b = ws_b_model.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface_b = ws_b_model.surfaces[0]
            .root_pane
            .active_surface_id(pane_b)
            .unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.AgentBarItemClick")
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
        controller.options.borrow_mut().agent_bar_mode = true;
        controller.render_workspace(&ws_a_model);
        controller.render_workspace(&ws_b_model);
        store.set_active_workspace(Some(ws_a)).await;
        controller.stack.set_visible_child_name(&ws_a.to_string());
        controller.focused_pane.set(Some(pane_a));
        controller.window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;

        store
            .set_agent_activity(
                surface_b,
                Some(flowmux_core::AgentPresence::new(
                    "cline",
                    flowmux_core::AgentActivity::Idle,
                    Some(42),
                )),
            )
            .await;
        controller
            .sync_workspace_agent_status_from_store(ws_b)
            .await;
        assert!(
            agent_bar_visible(&controller),
            "precondition: Agent Bar is visible before clicking an item"
        );

        controller
            .dispatch(GtkCommand::OpenAgentBarItem {
                workspace: ws_b,
                pane: pane_b,
                surface: surface_b,
            })
            .await;
        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(store.snapshot().await.active_workspace, Some(ws_b));
        assert_eq!(controller.focused_pane.get(), Some(pane_b));
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane_b),
            Some(surface_b)
        );
        assert!(
            controller
                .pane_registry
                .borrow()
                .active_terminal(pane_b)
                .is_some_and(|terminal| terminal.widget.is_focus()),
            "Agent Bar activation should leave keyboard focus on the target terminal"
        );
        assert_eq!(
            controller
                .stack
                .visible_child_name()
                .map(|name| name.to_string()),
            Some(ws_b.to_string())
        );

        controller.activate_workspace(ws_a).await;
        controller
            .dispatch(GtkCommand::OpenActivityTarget {
                workspace: ws_b,
                pane: pane_b,
                surface: surface_b,
            })
            .await;
        assert_eq!(store.snapshot().await.active_workspace, Some(ws_b));
        assert_eq!(controller.focused_pane.get(), Some(pane_b));
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane_b),
            Some(surface_b)
        );

        controller.activate_workspace(ws_a).await;
        controller
            .dispatch(GtkCommand::OpenActivityTarget {
                workspace: ws_b,
                pane: pane_b,
                surface: SurfaceId::new(),
            })
            .await;
        assert_eq!(
            store.snapshot().await.active_workspace,
            Some(ws_b),
            "a closed target tab should fall back to its workspace"
        );
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane_b),
            Some(surface_b),
            "workspace fallback must not disturb the current tab"
        );
    }

    /// Push a notification through the same `GtkCommand::AddNotification`
    /// path the IPC handler uses, returning the entry id (or `None` when
    /// the controller suppressed the toast).
    async fn push_notification(
        controller: &WindowController,
        pane: Option<PaneId>,
        workspace: Option<WorkspaceId>,
        title: &str,
    ) -> Option<flowmux_core::NotificationId> {
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::AddNotification {
                id: None,
                pane,
                surface: None,
                workspace,
                title: title.into(),
                body: String::new(),
                level: flowmux_core::NotificationLevel::NeedsInput,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap()
    }

    #[test]
    fn command_palette_exposes_roadmap_actions() {
        let labels: Vec<_> = command_palette_commands()
            .iter()
            .map(|command| command_palette_label(*command))
            .collect();
        assert_eq!(
            labels,
            vec![
                "New Team Workspace",
                "New SSH Workspace",
                "Open browser",
                "Rename tab",
                "Reload config",
                "Open unread notification"
            ]
        );
    }

    #[test]
    fn workspace_template_preview_describes_all_panes() {
        let preview = command_palette::workspace_template_preview(
            &command_palette::development_workspace_template(),
        );
        assert_eq!(
            preview,
            "• agent: terminal\n• browser: browser — about:blank\n• tests: terminal"
        );
    }

    #[tokio::test]
    async fn workspace_template_materializes_three_panes() {
        let store = StateStore::new_lazy(State::default());
        let base_dir = std::path::PathBuf::from("/tmp/flowmux-template-project");
        let template = command_palette::development_workspace_template();

        let materialized = command_palette::materialize_workspace_template(
            &store,
            &base_dir,
            &std::collections::BTreeMap::new(),
            &template,
        )
        .await
        .unwrap();
        let workspace = store.get_workspace(materialized.workspace).await.unwrap();
        let mut panes = Vec::new();
        workspace.surfaces[0]
            .root_pane
            .for_each_leaf(|pane| panes.push(pane));
        let kinds: Vec<_> = panes
            .iter()
            .filter_map(|pane| {
                let PaneContent::Tabs { surfaces, .. } =
                    workspace.surfaces[0].root_pane.find_leaf_content(*pane)?
                else {
                    return None;
                };
                surfaces.first().map(|surface| match surface.kind {
                    SurfaceKind::Terminal { .. } => "terminal",
                    SurfaceKind::SshTerminal { .. } => "ssh_terminal",
                    SurfaceKind::Browser { .. } => "browser",
                    SurfaceKind::Editor { .. } => "editor",
                    SurfaceKind::Chat { .. } => "chat",
                })
            })
            .collect();

        assert_eq!(workspace.name, "Agent + tests + browser");
        assert_eq!(
            workspace.custom_title.as_deref(),
            Some("Agent + tests + browser")
        );
        assert_eq!(panes.len(), 3);
        assert_eq!(kinds.iter().filter(|kind| **kind == "terminal").count(), 2);
        assert_eq!(kinds.iter().filter(|kind| **kind == "browser").count(), 1);
        assert!(materialized.terminal_commands.is_empty());
    }

    #[test]
    fn focused_source_suppresses_completed_but_not_blocking_notifications() {
        assert!(should_suppress_notification(
            flowmux_core::NotificationLevel::TurnCompleted,
            true
        ));
        assert!(!should_suppress_notification(
            flowmux_core::NotificationLevel::TurnCompleted,
            false
        ));
        assert!(!should_suppress_notification(
            flowmux_core::NotificationLevel::NeedsInput,
            true
        ));
        assert!(!should_suppress_notification(
            flowmux_core::NotificationLevel::Error,
            true
        ));
    }

    #[test]
    fn agent_seen_requires_active_window_focused_pane_and_active_surface() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        assert!(agent_surface_is_visible(
            true,
            Some(pane),
            Some(pane),
            Some(surface),
            surface
        ));
        assert!(!agent_surface_is_visible(
            false,
            Some(pane),
            Some(pane),
            Some(surface),
            surface
        ));
        assert!(!agent_surface_is_visible(
            true,
            Some(PaneId::new()),
            Some(pane),
            Some(surface),
            surface
        ));
        assert!(!agent_surface_is_visible(
            true,
            Some(pane),
            Some(pane),
            Some(SurfaceId::new()),
            surface
        ));
    }

    #[test]
    fn browser_wait_js_covers_supported_conditions() {
        assert!(
            browser_wait_js(&BrowserWaitCondition::Selector(".ready".into()))
                .contains("document.querySelector")
        );
        assert!(browser_wait_js(&BrowserWaitCondition::Text("done".into()))
            .contains("innerText.includes"));
        assert!(
            browser_wait_js(&BrowserWaitCondition::Url("/dashboard".into()))
                .contains("location.href")
        );
        assert!(
            browser_wait_js(&BrowserWaitCondition::ReadyState("complete".into()))
                .contains("document.readyState")
        );
        assert!(
            browser_wait_js(&BrowserWaitCondition::Js("document.body !== null".into()))
                .contains("Function")
        );
    }

    #[test]
    fn project_command_shell_line_applies_cwd_env_and_quoting() {
        let mut env = std::collections::BTreeMap::new();
        env.insert("NODE_ENV".to_string(), "test env".to_string());
        let command = CustomCommand {
            id: "test".into(),
            label: "Run tests".into(),
            run: vec!["pnpm".into(), "test unit".into()],
            cwd: Some("app dir".into()),
            target: CommandTarget::NewSurface,
            confirm: true,
        };

        let line = custom_command_shell_line(std::path::Path::new("/tmp/project"), &env, &command)
            .unwrap();
        assert_eq!(
            line,
            "cd '/tmp/project/app dir' && env 'NODE_ENV=test env' pnpm 'test unit'"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn notification_management_dispatch_lists_marks_and_clears() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotificationCli").await;
        let first = push_notification(&controller, Some(pane), Some(ws_id), "first")
            .await
            .unwrap();
        let second = push_notification(&controller, Some(pane), Some(ws_id), "second")
            .await
            .unwrap();

        let (list_tx, list_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ListNotifications {
                unread_only: false,
                ack: list_tx,
            })
            .await;
        let (entries, unread_count) = list_rx.await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(unread_count, 2);
        assert_eq!(entries[0].id, first);
        assert_eq!(entries[1].id, second);

        let (mark_tx, mark_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::MarkNotificationRead {
                id: first,
                ack: mark_tx,
            })
            .await;
        assert!(mark_rx.await.unwrap());

        let (unread_tx, unread_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ListNotifications {
                unread_only: true,
                ack: unread_tx,
            })
            .await;
        let (unread_entries, unread_count) = unread_rx.await.unwrap();
        assert_eq!(unread_count, 1);
        assert_eq!(unread_entries.len(), 1);
        assert_eq!(unread_entries[0].id, second);

        let (clear_tx, clear_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::ClearNotifications { ack: clear_tx })
            .await;
        assert!(clear_rx.await.unwrap());
        assert!(controller.notifications.entries().is_empty());
        assert_eq!(controller.notifications.unread_count(), 0);
    }

    /// Two notifications arriving on a workspace, then the user clicks
    /// that workspace in the side panel. After the dispatch sequence
    /// the store must report `unread_count() == 0` — that is the value
    /// the dock receives, so this is the regression guard against the
    /// "badge stays on 2" symptom.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_activation_acknowledges_the_selected_pane() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BadgeSweep").await;
        // Window is inactive in tests (no compositor focus), so
        // `is_source_focused` returns false and the toast is recorded.
        let id_a = push_notification(&controller, Some(pane), Some(ws_id), "a")
            .await
            .expect("first push must record an entry");
        let id_b = push_notification(&controller, Some(pane), Some(ws_id), "b")
            .await
            .expect("second push must record an entry");
        assert_eq!(
            controller.notifications.unread_count(),
            2,
            "two NeedsInput notifications must inflate unread_count to 2",
        );

        // Side-panel click goes through `GtkCommand::ActivateWorkspace`.
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;

        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "activating the source workspace must drain unread_count to 0 — the dock badge would otherwise stay pinned on the old total",
        );
        assert!(
            controller.notifications.find(id_a).unwrap().read,
            "entry a should be marked read after workspace activation"
        );
        assert!(
            controller.notifications.find(id_b).unwrap().read,
            "entry b should be marked read after workspace activation"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn notification_navigation_only_acknowledges_the_target_tab() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotificationTabScope").await;
        let first = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        controller.dispatch(GtkCommand::NewSurface { pane }).await;
        let second = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        assert_ne!(first, second);
        let a = controller
            .notifications
            .push(
                "Claude needs input".into(),
                "First request".into(),
                flowmux_core::NotificationLevel::NeedsInput,
                Some(pane),
                Some(first),
                Some(ws_id),
            )
            .unwrap()
            .0;
        let b = controller
            .notifications
            .push(
                "Codex needs input".into(),
                "Second request".into(),
                flowmux_core::NotificationLevel::NeedsInput,
                Some(pane),
                Some(second),
                Some(ws_id),
            )
            .unwrap()
            .0;
        controller
            .dispatch(GtkCommand::OpenNotification { id: a })
            .await;
        assert_eq!(
            controller.pane_registry.borrow().active_surface(pane),
            Some(first)
        );
        assert!(controller.notifications.find(a).unwrap().read);
        assert!(
            !controller.notifications.find(b).unwrap().read,
            "opening one tab must not acknowledge the previously selected tab"
        );
        controller.activate_workspace(ws_id).await;
        assert!(
            !controller.notifications.find(b).unwrap().read,
            "workspace activation must preserve hidden-tab requests"
        );
        controller
            .dispatch(GtkCommand::DeleteReadNotifications)
            .await;
        assert!(controller.notifications.find(a).is_none());
        assert!(controller.notifications.find(b).is_some());
        controller
            .dispatch(GtkCommand::MarkAllNotificationsRead)
            .await;
        assert_eq!(controller.notifications.unread_count(), 0);
        assert!(
            controller.notifications.find(b).is_some(),
            "marking read must retain the transcript"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn notification_navigation_from_activity_and_closed_sources_preserves_other_tabs() {
        let (controller, workspace, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotificationNavigation")
                .await;
        let first = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        controller.dispatch(GtkCommand::NewSurface { pane }).await;
        let second = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        for from_agent_bar in [false, true] {
            controller.activate_surface_now(pane, second).await.unwrap();
            let id = controller
                .notifications
                .push(
                    format!("Request {from_agent_bar}"),
                    String::new(),
                    flowmux_core::NotificationLevel::NeedsInput,
                    Some(pane),
                    Some(second),
                    Some(workspace),
                )
                .unwrap()
                .0;
            if from_agent_bar {
                controller.open_agent_bar_item(workspace, pane, first).await;
            } else {
                controller
                    .open_activity_target(workspace, pane, first)
                    .await;
            }
            assert_eq!(
                controller.pane_registry.borrow().active_surface(pane),
                Some(first)
            );
            assert!(
                !controller.notifications.find(id).unwrap().read,
                "targeted navigation must preserve the previous tab's unread request"
            );
        }
        let retained = controller
            .notifications
            .push(
                "Closed source".into(),
                String::new(),
                flowmux_core::NotificationLevel::Error,
                Some(pane),
                Some(first),
                Some(workspace),
            )
            .unwrap()
            .0;
        let (ack, result) = oneshot::channel();
        controller
            .dispatch(GtkCommand::CloseSurface {
                pane,
                surface: first,
                ack,
            })
            .await;
        result.await.unwrap().unwrap();
        let other = controller
            .notifications
            .push(
                "Surviving source".into(),
                String::new(),
                flowmux_core::NotificationLevel::NeedsInput,
                Some(pane),
                Some(second),
                Some(workspace),
            )
            .unwrap()
            .0;
        assert!(!controller.open_notification_id(retained).await);
        assert!(!controller.notifications.find(retained).unwrap().read);
        assert_eq!(
            controller.clipboard_toast.current_message(),
            "The source tab is no longer open."
        );
        assert!(
            !controller.notifications.find(other).unwrap().read,
            "a closed source must not acknowledge the surviving tab"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn notification_navigation_follows_a_tab_moved_to_another_workspace() {
        let (controller, source_ws, source_pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotificationMoved").await;
        let source_tab = controller
            .pane_registry
            .borrow()
            .active_surface(source_pane)
            .unwrap();
        controller
            .dispatch(GtkCommand::NewSurface { pane: source_pane })
            .await;
        let id = controller
            .notifications
            .push(
                "Moved request".into(),
                String::new(),
                flowmux_core::NotificationLevel::NeedsInput,
                Some(source_pane),
                Some(source_tab),
                Some(source_ws),
            )
            .unwrap()
            .0;
        let destination = controller
            .store
            .create_workspace(Some("Destination".into()), std::env::temp_dir())
            .await;
        let destination_model = controller.store.get_workspace(destination).await.unwrap();
        let destination_pane = destination_model.surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        controller.render_workspace(&destination_model);
        let (ack, result) = oneshot::channel();
        controller
            .dispatch(GtkCommand::MoveSurfaceToWorkspace {
                src_pane: source_pane,
                surface: source_tab,
                dst_workspace: destination,
                ack,
            })
            .await;
        result.await.unwrap().unwrap();
        controller.activate_workspace(source_ws).await;

        assert!(controller.open_notification_id(id).await);
        assert_eq!(
            controller.store.snapshot().await.active_workspace,
            Some(destination)
        );
        assert_eq!(controller.focused_pane.get(), Some(destination_pane));
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .active_surface(destination_pane),
            Some(source_tab)
        );
        assert!(controller.notifications.find(id).unwrap().read);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn notification_without_source_reports_why_it_cannot_navigate() {
        let (controller, workspace, _) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotificationNoSource").await;
        let id = controller
            .notifications
            .push(
                "Global".into(),
                String::new(),
                flowmux_core::NotificationLevel::Info,
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        assert!(!controller.open_notification_id(id).await);
        assert!(!controller.notifications.find(id).unwrap().read);
        assert_eq!(
            controller.store.snapshot().await.active_workspace,
            Some(workspace)
        );
        assert_eq!(
            controller.clipboard_toast.current_message(),
            "This notification has no source tab."
        );
    }

    /// `FocusPane` (the `flowmux focus-pane` path) grabs focus for a
    /// known pane id and returns a clean error for an unknown one rather
    /// than silently no-op'ing.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn focus_pane_command_acks_known_pane_and_errors_unknown() {
        let (controller, _ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.FocusPane").await;

        let (tx, rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::FocusPane { pane, ack: tx })
            .await;
        assert!(rx.await.unwrap().is_ok(), "known pane should focus");

        let (tx, rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::FocusPane {
                pane: PaneId::new(),
                ack: tx,
            })
            .await;
        assert!(
            rx.await.unwrap().is_err(),
            "unknown pane id must return an error, not silently no-op"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn mapped_pane_focus_finishes_before_input_and_rejects_stale_requests() {
        let (controller, _, first) =
            build_single_workspace_controller("com.flowmux.App.UiTest.ImmediatePaneFocus").await;
        let second = controller
            .split_pane(first, SplitDirection::Vertical)
            .await
            .unwrap();
        let terminals = [first, second].map(|pane| {
            controller
                .pane_registry
                .borrow()
                .active_terminal(pane)
                .unwrap()
                .clone()
        });
        controller.window.present();
        glib::future_with_timeout(Duration::from_secs(5), async {
            while !terminals.iter().all(|terminal| terminal.widget.is_mapped()) {
                glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        for pane in [first, second, first, second] {
            controller.focus_pane(pane);
            for (id, terminal) in [first, second].into_iter().zip(&terminals) {
                assert_eq!(
                    terminal.widget.is_focus(),
                    id == pane,
                    "mapped pane must receive focus before the next input event"
                );
            }
        }
        terminals[0].widget.set_visible(false);
        controller.focus_pane(first);
        controller.focus_pane(second);
        terminals[0].widget.set_visible(true);
        let (tx, rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = tx.send(());
        });
        rx.await.unwrap();
        assert!(
            terminals[1].widget.is_focus(),
            "stale deferred focus replaced the newer pane"
        );
        controller.window.close();
    }

    /// Reactivating an already-active workspace must be a safe no-op for
    /// the badge: nothing to sweep, `unread_count()` already at 0.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn repeat_workspace_activation_is_idempotent_for_unread_count() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BadgeRepeat").await;
        push_notification(&controller, Some(pane), Some(ws_id), "a").await;
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        assert_eq!(controller.notifications.unread_count(), 0);
        // A second activation on the same workspace must not reintroduce
        // unread state, panic, or otherwise disturb the dock count.
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "re-activating the same workspace must keep unread_count at 0",
        );
    }

    /// Two workspaces, alarms on each. Activating one must only sweep
    /// that workspace's entries — the other workspace's count stays.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn activating_one_workspace_does_not_sweep_other_workspaces() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root_a = std::env::temp_dir().join("flowmux-badge-iso-a");
        let root_b = std::env::temp_dir().join("flowmux-badge-iso-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_a_id = store.create_workspace(Some("a".into()), root_a).await;
        let ws_b_id = store.create_workspace(Some("b".into()), root_b).await;
        let ws_a = store.get_workspace(ws_a_id).await.unwrap();
        let ws_b = store.get_workspace(ws_b_id).await.unwrap();
        let pane_a = ws_a.surfaces[0].root_pane.first_leaf_id().unwrap();
        let pane_b = ws_b.surfaces[0].root_pane.first_leaf_id().unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.BadgeMultiWs")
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
        controller.render_workspace(&ws_a);
        controller.render_workspace(&ws_b);
        store.set_active_workspace(Some(ws_a_id)).await;

        push_notification(&controller, Some(pane_a), Some(ws_a_id), "a1").await;
        push_notification(&controller, Some(pane_a), Some(ws_a_id), "a2").await;
        push_notification(&controller, Some(pane_b), Some(ws_b_id), "b1").await;
        assert_eq!(controller.notifications.unread_count(), 3);

        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_a_id,
                ack: None,
            })
            .await;
        assert_eq!(
            controller.notifications.unread_count(),
            1,
            "activating ws_a must only sweep ws_a's two entries; ws_b's entry stays unread",
        );

        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_b_id,
                ack: None,
            })
            .await;
        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "after activating both workspaces in turn, every unread entry should be drained",
        );
    }

    /// Global notifications (`workspace = None`) must not be swept by a
    /// workspace activation. This is by design — they are only cleared
    /// when explicitly marked read — so the test guards us against
    /// accidentally widening the sweep and silencing global toasts.
    /// `refresh_launcher_badge` after the activation, however, must run so
    /// the dock count reflects the still-unread global entry.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_activation_leaves_global_notifications_untouched() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BadgeGlobal").await;
        // Workspace-bound entry — should be swept.
        push_notification(&controller, Some(pane), Some(ws_id), "ws").await;
        // Global entry (no pane, no workspace).
        let global_id = push_notification(&controller, None, None, "global")
            .await
            .expect("global push must record an entry");
        assert_eq!(controller.notifications.unread_count(), 2);

        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;

        assert_eq!(
            controller.notifications.unread_count(),
            1,
            "the global entry must remain unread after a workspace activation",
        );
        assert!(
            !controller.notifications.find(global_id).unwrap().read,
            "global entry must stay unread until the bell mark-all-read sweeps it",
        );
    }

    /// Late-arriving `SetNotificationDesktopId` (the daemon's `Notify`
    /// reply lands after the user already activated the source
    /// workspace) must (1) detect the staleness via `SetDesktopIdResult`
    /// and (2) leave `unread_count()` at the same value as before — the
    /// entry was already read, so the badge should not regress.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn late_set_desktop_id_after_workspace_sweep_keeps_unread_count_stable() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BadgeLateRace").await;
        let id = push_notification(&controller, Some(pane), Some(ws_id), "a")
            .await
            .expect("push must record an entry");

        // User activates the workspace before the daemon's reply lands.
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        assert_eq!(controller.notifications.unread_count(), 0);

        // Late reply: the daemon hands us the desktop_id now. The store
        // must report Stale (already read) and the dispatcher must fire
        // the close + refresh — `unread_count` already 0 stays at 0.
        controller
            .dispatch(GtkCommand::SetNotificationDesktopId {
                id,
                desktop_id: "did-4242".into(),
            })
            .await;

        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "late desktop_id arriving after a sweep must not re-inflate the badge",
        );
        assert_eq!(
            controller.notifications.find(id).unwrap().desktop_id.as_deref(),
            Some("did-4242"),
            "even though the entry is already read, the late desktop_id should still be recorded so any subsequent close path has it",
        );
    }

    /// Rapid sequence — push → push → activate — through the dispatcher,
    /// mirroring the user-visible bug ("two notifications arrive, I
    /// click the workspace, badge stays on 2"). The store is the source
    /// of truth for what the dock badge will publish, so after the
    /// dispatch sequence `unread_count()` must be 0. A follow-up
    /// activation must remain a no-op and not regress the count.
    ///
    /// Controllers without a Tokio handle keep notifications local. Desktop
    /// delivery is exercised separately from these store/dispatcher checks.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn rapid_push_push_activate_sequence_drains_unread_to_zero() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BadgeRapid").await;

        // Two AddNotification commands followed immediately by
        // ActivateWorkspace — the same dispatch order the IPC handler
        // and side-panel click handler produce in production.
        push_notification(&controller, Some(pane), Some(ws_id), "a").await;
        push_notification(&controller, Some(pane), Some(ws_id), "b").await;
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;

        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "rapid push+push+activate must end with an empty unread set",
        );

        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        assert_eq!(controller.notifications.unread_count(), 0);
    }

    /// Notification with `pane = Some(...)` but `workspace = None` (the
    /// IPC handler couldn't resolve a workspace for the pane — e.g.
    /// pane closed between firing the toast and store lookup) must not
    /// be swept by a workspace activation. The bell mark-all-read sweep is
    /// still the only path that drains it. This guards against a
    /// regression where a pane-with-no-workspace entry would otherwise
    /// silently keep the dock badge inflated.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_activation_does_not_sweep_pane_entries_without_workspace() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.BadgeOrphanPane").await;
        // Orphan: pane is set but workspace was unresolved by the IPC
        // handler. mark_workspace_read keys off the workspace field, so
        // this entry remains stuck until the bell mark-all-read sweep.
        let orphan = push_notification(&controller, Some(pane), None, "orphan")
            .await
            .expect("push must record an entry");
        push_notification(&controller, Some(pane), Some(ws_id), "ws").await;

        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        assert_eq!(
            controller.notifications.unread_count(),
            1,
            "the workspace-bound entry was swept but the orphan must remain",
        );
        assert!(
            !controller.notifications.find(orphan).unwrap().read,
            "orphan entry must stay unread after a workspace sweep",
        );
    }

    /// Trash button on a bell-popover row dispatches
    /// `GtkCommand::DeleteNotification`. After dispatch the entry must
    /// be gone from the in-process transcript, the unread count must
    /// drop by exactly one for an unread entry, and unrelated entries
    /// must be untouched. Pins the user-visible feature: clicking the
    /// trash icon next to a notification removes that notification
    /// from the popover list while leaving every other entry alone.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn delete_notification_dispatch_removes_only_targeted_unread_entry() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotifTrashRemovesUnread")
                .await;
        let id_a = push_notification(&controller, Some(pane), Some(ws_id), "a")
            .await
            .expect("first push must record an entry");
        let id_b = push_notification(&controller, Some(pane), Some(ws_id), "b")
            .await
            .expect("second push must record an entry");
        let id_c = push_notification(&controller, Some(pane), Some(ws_id), "c")
            .await
            .expect("third push must record an entry");
        assert_eq!(controller.notifications.unread_count(), 3);

        // Trash on the middle entry — same dispatch the bell-popover
        // row's trash button issues.
        controller
            .dispatch(GtkCommand::DeleteNotification { id: id_b })
            .await;

        assert!(
            controller.notifications.find(id_b).is_none(),
            "deleted entry must be gone from the in-memory store"
        );
        assert!(
            controller.notifications.find(id_a).is_some(),
            "deleting one entry must not touch unrelated entries"
        );
        assert!(
            controller.notifications.find(id_c).is_some(),
            "deleting a middle entry must leave later entries alone"
        );
        assert_eq!(
            controller.notifications.unread_count(),
            2,
            "deleting one unread entry must drop unread_count by exactly one — this is the value the dock badge republishes"
        );
        // Surviving entries must keep insertion order so the rendered
        // popover still shows newest-at-top correctly.
        let surviving: Vec<_> = controller
            .notifications
            .entries()
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(surviving, vec![id_a, id_c]);
    }

    /// Trash button on an entry the user already opened (read=true)
    /// must still drop the entry from the transcript without changing
    /// the unread count. Without this branch the dispatcher would
    /// republish the badge unnecessarily on every read-row delete,
    /// or — worse — skip the popover refresh and leave a ghost row.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn delete_notification_dispatch_on_read_entry_keeps_unread_count() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotifTrashRemovesRead").await;
        let id = push_notification(&controller, Some(pane), Some(ws_id), "old")
            .await
            .expect("push must record an entry");
        // Mark it read directly so we can isolate the read-branch
        // delete from the workspace-sweep path.
        controller.notifications.mark_read(id);
        assert_eq!(controller.notifications.unread_count(), 0);

        controller
            .dispatch(GtkCommand::DeleteNotification { id })
            .await;

        assert!(
            controller.notifications.find(id).is_none(),
            "deleting a read entry must still remove it from the transcript"
        );
        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "deleting an already-read entry must not move the unread count"
        );
    }

    /// Trash button on an id the store no longer knows about (e.g. the
    /// entry already aged out under MAX_RETAINED, or two trash clicks
    /// raced) must be a safe no-op — no panic, no badge change, no
    /// FDO close roundtrip. This pins the dispatcher's `Unknown` arm
    /// so a future refactor that removes it surfaces here.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn delete_notification_dispatch_on_unknown_id_is_safe_noop() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.NotifTrashUnknownIsNoop")
                .await;
        push_notification(&controller, Some(pane), Some(ws_id), "kept").await;
        let unread_before = controller.notifications.unread_count();
        let count_before = controller.notifications.entries().len();

        controller
            .dispatch(GtkCommand::DeleteNotification {
                id: flowmux_core::NotificationId::new(),
            })
            .await;

        assert_eq!(
            controller.notifications.entries().len(),
            count_before,
            "Unknown id must not delete an unrelated entry"
        );
        assert_eq!(
            controller.notifications.unread_count(),
            unread_before,
            "Unknown id must not change unread_count"
        );
    }

    // ---------------------------------------------------------------
    // Scenario tests for the bell-popover open path
    // ---------------------------------------------------------------
    //
    // The Sidebar wires `bell_popover.connect_show` to:
    //
    //   1. `notifications.mark_all_unread_read()` — synchronous flip.
    //   2. dispatch `close_desktop_notifications { ids }` if non-empty.
    //   3. dispatch `refresh_launcher_badge`.
    //
    // We exercise the same three-step sequence here so the dispatch arms
    // get covered without driving real GTK signals from a headless test.

    /// One NeedsInput notification arrives. The user opens the bell
    /// popover. The mark-all-read sequence (mark_all_unread_read +
    /// close_desktop_notifications + refresh_launcher_badge) must drain
    /// `unread_count()` to 0 and surface the matching desktop_id so the
    /// dispatcher would close the FDO toast.
    ///
    /// This pins the user-visible regression: a single notification, the
    /// user taps the bell, the dock badge does not go down. The store
    /// is the source of truth for what we re-publish, so verifying it
    /// drains to 0 here is equivalent to verifying the next
    /// `update_launcher_count` call would carry `count = 0`.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn mark_all_read_sequence_drains_single_notification_to_zero() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.PopoverOpenSingle").await;
        let id = push_notification(&controller, Some(pane), Some(ws_id), "alarm")
            .await
            .expect("push must record an entry");
        // Daemon's Notify reply: attach the FDO id the same way the IPC
        // handler does in production.
        controller
            .dispatch(GtkCommand::SetNotificationDesktopId {
                id,
                desktop_id: "did-9001".into(),
            })
            .await;
        assert_eq!(controller.notifications.unread_count(), 1);

        // Replicate Sidebar::connect_show step (1): the synchronous
        // mark-read sweep that runs on the GTK thread when the user
        // pops the bell.
        let to_close = controller.notifications.mark_all_unread_read();
        assert_eq!(
            to_close,
            vec!["did-9001".to_string()],
            "the mark-all-read sweep must surface the desktop_id so the dispatcher \
             can withdraw the desktop toast in lockstep with marking the entry read",
        );
        // Step (2): the dispatcher closes the toast on the FDO daemon.
        controller.close_desktop_notifications(to_close);
        // Step (3): refresh re-publishes the unread count to the dock.
        controller.refresh_launcher_badge();

        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "after the mark-all-read sequence, unread_count must be 0 — \
             this is the value the next LauncherEntry signal carries to the dock",
        );
        assert!(
            controller.notifications.find(id).unwrap().read,
            "the entry must be marked read so a re-render of the popover \
             dims the row instead of leaving it bold",
        );
    }

    /// User opens the bell popover before the daemon's `Notify` reply
    /// has carried the desktop_id back. `mark_all_unread_read` returns
    /// an empty vec (no FDO ids known yet), but the entry is still
    /// flipped to read. Dispatching `refresh_launcher_badge` alone must
    /// be enough to drain the badge — no `close_desktop_notifications`
    /// roundtrip happens because there is no id to close.
    ///
    /// Then the late `SetNotificationDesktopId` arrives. The store
    /// reports `Stale` and the dispatcher fires the close + refresh on
    /// its own. The ENTIRE story must end with `unread_count() = 0`.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn mark_all_read_then_late_desktop_id_still_drains_badge() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.PopoverLateRace").await;
        let id = push_notification(&controller, Some(pane), Some(ws_id), "alarm")
            .await
            .expect("push must record an entry");
        assert_eq!(controller.notifications.unread_count(), 1);

        // User pops the bell BEFORE the Notify reply lands → no
        // desktop_id available in the sweep.
        let to_close = controller.notifications.mark_all_unread_read();
        assert!(
            to_close.is_empty(),
            "no desktop_id was attached yet; the sweep must return an empty list \
             so the dispatcher does not send a close_desktop_notifications no-op",
        );
        controller.refresh_launcher_badge();
        assert_eq!(controller.notifications.unread_count(), 0);

        // Daemon's reply arrives. set_desktop_id reports Stale; the
        // dispatcher closes the toast and refreshes the badge.
        controller
            .dispatch(GtkCommand::SetNotificationDesktopId {
                id,
                desktop_id: "did-4242".into(),
            })
            .await;
        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "the late desktop_id must not re-inflate unread_count — \
             the entry was already read by the mark-all-read sweep",
        );
        assert_eq!(
            controller
                .notifications
                .find(id)
                .unwrap()
                .desktop_id
                .as_deref(),
            Some("did-4242"),
            "the late desktop_id must still be recorded so any subsequent close \
             path (e.g. an explicit DeleteNotification) has it",
        );
    }

    /// Bell popover open while three notifications are already
    /// unread — two with desktop_ids attached and one whose Notify
    /// reply is in-flight. The sweep must close the two known toasts
    /// and the badge must drain to 0; the in-flight third entry
    /// reaches the dispatcher later as `Stale`.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn mark_all_read_with_partial_desktop_ids_still_clears_badge() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.PopoverPartial").await;
        let a = push_notification(&controller, Some(pane), Some(ws_id), "a")
            .await
            .expect("push a");
        let b = push_notification(&controller, Some(pane), Some(ws_id), "b")
            .await
            .expect("push b");
        let c = push_notification(&controller, Some(pane), Some(ws_id), "c")
            .await
            .expect("push c");
        // Two of the three have already been mapped to FDO ids; c is
        // still waiting for the daemon's Notify reply.
        controller
            .dispatch(GtkCommand::SetNotificationDesktopId {
                id: a,
                desktop_id: "did-11".into(),
            })
            .await;
        controller
            .dispatch(GtkCommand::SetNotificationDesktopId {
                id: b,
                desktop_id: "did-22".into(),
            })
            .await;

        let mut to_close = controller.notifications.mark_all_unread_read();
        // Order is insertion order; sort defensively in case the
        // implementation later reorders so this test still pins the
        // contents rather than the ordering.
        to_close.sort();
        assert_eq!(to_close, vec!["did-11".to_string(), "did-22".to_string()]);
        controller.close_desktop_notifications(to_close);
        controller.refresh_launcher_badge();
        assert_eq!(controller.notifications.unread_count(), 0);

        // Late reply for c → Stale → dispatcher closes did-33 and refreshes.
        controller
            .dispatch(GtkCommand::SetNotificationDesktopId {
                id: c,
                desktop_id: "did-33".into(),
            })
            .await;
        assert_eq!(controller.notifications.unread_count(), 0);
    }

    // ---------------------------------------------------------------
    // Stress: hammer the dispatcher with many notifications and
    // overlapping ack gestures, then assert the final invariants.
    // ---------------------------------------------------------------
    //
    // The dispatcher is single-threaded (GTK main loop), so "stress" is
    // about depth of state transitions, not parallelism. We push enough
    // entries to exercise the MAX_RETAINED ring, interleave acks and
    // late desktop-id replies, and finally verify:
    //
    //   * `unread_count()` matches the manually-counted unread entries.
    //   * Every `read` entry is consistent with what the sweeps did.
    //   * No entry id is duplicated or lost.
    //   * The dispatcher coalesces overlapping `refresh_launcher_badge`
    //     bursts without panicking and the store ends in a sane state.

    /// Push 50 notifications (the MAX_RETAINED cap) interleaved with
    /// SetNotificationDesktopId and periodic workspace-activation
    /// sweeps. After the final activation the badge must be at 0 and
    /// every entry whose desktop_id was attached before the sweep must
    /// be marked read.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stress_many_notifications_with_periodic_sweeps_drains_to_zero() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.StressManyNotif").await;
        const TOTAL: usize = 50;
        let mut ids = Vec::with_capacity(TOTAL);
        for i in 0..TOTAL {
            let id = push_notification(&controller, Some(pane), Some(ws_id), &format!("evt-{i}"))
                .await
                .expect("push must record an entry");
            ids.push(id);
            // Simulate the daemon's Notify reply for a subset of pushes
            // (mimicking real-world timing where some replies overtake
            // others).
            if i % 3 == 0 {
                controller
                    .dispatch(GtkCommand::SetNotificationDesktopId {
                        id,
                        desktop_id: format!("did-{}", i + 1),
                    })
                    .await;
            }
            // Every 50 entries, sweep the workspace as if the user
            // checked it. The sweep must converge unread_count to the
            // count of entries pushed AFTER this sweep (none yet, since
            // we sweep on the boundary and nothing else has pushed).
            if (i + 1) % 50 == 0 {
                controller
                    .dispatch(GtkCommand::ActivateWorkspace {
                        id: ws_id,
                        ack: None,
                    })
                    .await;
                assert_eq!(
                    controller.notifications.unread_count(),
                    0,
                    "after sweep at i={i}, unread_count must be 0 — every entry up to here \
                     is workspace-bound and ActivateWorkspace flips them all to read",
                );
            }
        }

        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "after the stress sequence ends on a sweep boundary, unread_count must be 0",
        );

        // The total entry count is capped at MAX_RETAINED (50). The
        // first push is at index 0, the last at TOTAL-1; with TOTAL ==
        // MAX_RETAINED we expect exactly TOTAL entries to survive.
        let entries = controller.notifications.entries();
        assert_eq!(
            entries.len(),
            TOTAL,
            "MAX_RETAINED == TOTAL here, so every entry survives the ring buffer; \
             a future change to MAX_RETAINED must update this test in lockstep",
        );
        // Every surviving entry must be marked read after the final
        // sweep.
        assert!(
            entries.iter().all(|e| e.read),
            "every entry was inside ws_id and got swept by an ActivateWorkspace, \
             so they must all be read",
        );
    }

    /// Stress the mark-all-read path: push a batch, open the popover,
    /// push another batch, open again, and so on. After every popover
    /// open the badge must be at 0 (because the sweep flipped every
    /// unread entry); pushes between opens must inflate it again. This
    /// pins the symptom "the bell mark-all-read sweep does not drop the
    /// badge" against batch arrival patterns.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stress_mark_all_read_drains_badge_across_repeated_batches() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.StressPopoverBatches").await;
        const BATCHES: usize = 10;
        const PER_BATCH: usize = 20;
        for batch in 0..BATCHES {
            for i in 0..PER_BATCH {
                let id = push_notification(
                    &controller,
                    Some(pane),
                    Some(ws_id),
                    &format!("b{batch}-i{i}"),
                )
                .await
                .expect("push must record an entry");
                // Map every other entry's desktop_id to mimic the
                // partial-replies regime.
                if i % 2 == 0 {
                    controller
                        .dispatch(GtkCommand::SetNotificationDesktopId {
                            id,
                            desktop_id: format!("did-{}", batch * PER_BATCH + i + 1),
                        })
                        .await;
                }
            }
            assert_eq!(
                controller.notifications.unread_count(),
                PER_BATCH,
                "before the mark-all-read sweep at batch {batch}, every entry from this batch is unread",
            );
            // Simulate the mark-all-read sequence end-to-end.
            let to_close = controller.notifications.mark_all_unread_read();
            controller.close_desktop_notifications(to_close);
            controller.refresh_launcher_badge();
            assert_eq!(
                controller.notifications.unread_count(),
                0,
                "after the mark-all-read sweep at batch {batch}, the badge must drain to 0 — \
                 even when half the entries had no desktop_id attached yet",
            );
        }
        // Final: every entry should be marked read.
        let entries = controller.notifications.entries();
        assert!(
            entries.iter().all(|e| e.read),
            "every push should have been swept by one of the mark-all-read actions",
        );
    }

    /// Adversarial scenario: mix every ack channel concurrently to
    /// surface any state drift between the in-store flip and the
    /// dispatcher's badge republish path. Pushes, workspace
    /// activations, mark-all-read sweeps, late `SetNotificationDesktopId`s,
    /// and trash-button deletes are all interleaved. The invariant
    /// after each step is that `unread_count()` equals the number of
    /// entries with `read == false` actually in the store — no entry
    /// can be "ghost unread" or "ghost read".
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stress_mixed_ack_channels_keep_unread_count_in_sync_with_entries() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.StressMixedAcks").await;

        // The check we run after every dispatched command — the unread
        // count exposed to the dock must match the actual unread set.
        let assert_invariant = |label: &str| {
            let store_count = controller.notifications.unread_count();
            let actual_unread = controller
                .notifications
                .entries()
                .into_iter()
                .filter(|e| !e.read)
                .count();
            assert_eq!(
                store_count, actual_unread,
                "[{label}] unread_count() {store_count} drifted from the entries-with-read-false count {actual_unread}; \
                 the dock badge would publish the wrong number",
            );
        };

        // Sequence a deliberately interleaved set of dispatches.
        let mut pushed = Vec::new();
        for i in 0usize..30 {
            let id = push_notification(&controller, Some(pane), Some(ws_id), &format!("x{i}"))
                .await
                .expect("push");
            pushed.push(id);
            assert_invariant(&format!("after push {i}"));

            match i % 5 {
                0 => {
                    // Late desktop_id on an older entry.
                    if let Some(old) = pushed.get(i.saturating_sub(3)).copied() {
                        controller
                            .dispatch(GtkCommand::SetNotificationDesktopId {
                                id: old,
                                desktop_id: format!("did-{}", i * 100),
                            })
                            .await;
                        assert_invariant(&format!("after set_desktop_id at i={i}"));
                    }
                }
                1 => {
                    // ActivateWorkspace mid-stream — sweeps everything
                    // pushed so far that targets this workspace.
                    controller
                        .dispatch(GtkCommand::ActivateWorkspace {
                            id: ws_id,
                            ack: None,
                        })
                        .await;
                    assert_eq!(
                        controller.notifications.unread_count(),
                        0,
                        "after ActivateWorkspace at i={i}, every workspace-bound entry up to here must be read",
                    );
                    assert_invariant(&format!("after activate at i={i}"));
                }
                2 => {
                    // Popover open sweep mid-stream.
                    let ids = controller.notifications.mark_all_unread_read();
                    controller.close_desktop_notifications(ids);
                    controller.refresh_launcher_badge();
                    assert_invariant(&format!("after mark-all-read sweep at i={i}"));
                }
                3 => {
                    // Trash an existing entry (the per-row delete).
                    if let Some(victim) = pushed.first().copied() {
                        controller
                            .dispatch(GtkCommand::DeleteNotification { id: victim })
                            .await;
                        pushed.retain(|id| *id != victim);
                        assert_invariant(&format!("after delete at i={i}"));
                    }
                }
                _ => {
                    // Bare refresh_launcher_badge — just exercise the
                    // coalescing path with no state change.
                    controller.refresh_launcher_badge();
                    assert_invariant(&format!("after bare refresh at i={i}"));
                }
            }
        }

        // Final converge: explicit ack of everything that's left, via
        // the workspace sweep, then the mark-all-read sweep so global / orphan
        // entries (none here, but the call must be a safe no-op) drain.
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        let leftover = controller.notifications.mark_all_unread_read();
        controller.close_desktop_notifications(leftover);
        controller.refresh_launcher_badge();
        assert_eq!(
            controller.notifications.unread_count(),
            0,
            "after the final ack chain, every surviving entry must be read so \
             the dock badge reads 0 — this is the user-visible contract",
        );
        assert_invariant("at end");
    }

    /// Repeated badge-refresh dispatches must leave local notification counts unchanged.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn stress_refresh_burst_is_safely_coalesced() {
        let (controller, ws_id, pane) =
            build_single_workspace_controller("com.flowmux.App.UiTest.StressRefreshBurst").await;
        push_notification(&controller, Some(pane), Some(ws_id), "x").await;
        for _ in 0..100 {
            controller.refresh_launcher_badge();
        }
        assert_eq!(
            controller.notifications.unread_count(),
            1,
            "no refresh command should ever mutate the store; the count must remain 1",
        );
        controller
            .dispatch(GtkCommand::ActivateWorkspace {
                id: ws_id,
                ack: None,
            })
            .await;
        for _ in 0..100 {
            controller.refresh_launcher_badge();
        }
        assert_eq!(controller.notifications.unread_count(), 0);
    }

    fn leaf_surface_ids(ws: &Workspace, pane: PaneId) -> Vec<SurfaceId> {
        ws.surfaces
            .iter()
            .find_map(|s| match s.root_pane.find_leaf_content(pane) {
                Some(flowmux_core::PaneContent::Tabs { surfaces, .. }) => {
                    Some(surfaces.iter().map(|x| x.id).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Moving a tab to another pane re-homes the *same* live terminal widget
    /// (state preserved) and updates the model on both ends.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn move_surface_to_pane_preserves_live_widget() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-move-pane");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let src = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_, dst) = store
            .split_pane(src, flowmux_core::SplitDirection::Vertical)
            .await
            .unwrap();
        // Add a second tab to src so moving it away does not collapse src.
        let (_, moved) = store.add_terminal_surface_to_pane(src, None).await.unwrap();
        let ws = store.get_workspace(ws_id).await.unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.MovePane")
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
        controller.render_workspace(&ws);

        let before = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&moved)
            .map(|t| t.root_widget());
        assert!(before.is_some(), "moved surface should be a live terminal");

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::MoveSurfaceToPane {
                src_pane: src,
                surface: moved,
                surface_model: None,
                dst_pane: dst,
                target_index: usize::MAX,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().expect("move should succeed");

        let ws2 = store.get_workspace(ws_id).await.unwrap();
        assert!(!leaf_surface_ids(&ws2, src).contains(&moved));
        assert_eq!(leaf_surface_ids(&ws2, dst).last().copied(), Some(moved));

        // Same GhosttyPane widget instance => terminal state was not rebuilt.
        let after = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&moved)
            .map(|t| t.root_widget());
        assert_eq!(before, after, "moved terminal must be the same live widget");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn file_drop_imports_editor_tab_then_moves_and_splits() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = tempfile::tempdir().unwrap();
        let first_file = root.path().join("first.rs");
        let split_file = root.path().join("split.rs");
        std::fs::write(&first_file, "fn first() {}\n").unwrap();
        std::fs::write(&split_file, "fn split() {}\n").unwrap();

        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.path().to_path_buf())
            .await;
        let src = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_, dst) = store
            .split_pane(src, flowmux_core::SplitDirection::Vertical)
            .await
            .unwrap();
        let ws = store.get_workspace(ws_id).await.unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.FileDrop")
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
        controller.render_workspace(&ws);

        let model = crate::ui::workspace_view::editor_surface_for_file_drop(&first_file).unwrap();
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::MoveSurfaceToPane {
                src_pane: PaneId(uuid::Uuid::nil()),
                surface: model.id,
                surface_model: Some(model),
                dst_pane: src,
                target_index: usize::MAX,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().expect("file should import as a tab");

        let imported = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();
        let before = controller.pane_registry.borrow().editors[&imported]
            .root
            .clone();
        assert_eq!(
            controller.pane_registry.borrow().editors[&imported]
                .session_state()
                .active_file,
            Some(std::fs::canonicalize(&first_file).unwrap())
        );

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::MoveSurfaceToPane {
                src_pane: src,
                surface: imported,
                surface_model: None,
                dst_pane: dst,
                target_index: usize::MAX,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().expect("editor tab should move");
        {
            let registry = controller.pane_registry.borrow();
            let moved = &registry.editors[&imported];
            assert_eq!(moved.pane_id(), dst);
            assert_eq!(moved.root, before, "moving must preserve the live editor");
        }

        let model = crate::ui::workspace_view::editor_surface_for_file_drop(&split_file).unwrap();
        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitSurfaceIntoPane {
                src_pane: PaneId(uuid::Uuid::nil()),
                surface: model.id,
                surface_model: Some(model),
                dst_pane: dst,
                direction: flowmux_core::SplitDirection::Horizontal,
                ack: ack_tx,
            })
            .await;
        ack_rx
            .await
            .unwrap()
            .expect("file should import into a split");

        let canonical_split = std::fs::canonicalize(&split_file).unwrap();
        let split_pane = {
            let registry = controller.pane_registry.borrow();
            let split_editor = registry
                .editors
                .values()
                .find(|editor| {
                    editor.session_state().active_file.as_ref() == Some(&canonical_split)
                })
                .expect("split editor should be rendered");
            split_editor.pane_id()
        };
        assert_ne!(split_pane, dst);
        assert!(store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .parent_split_id(split_pane)
            .is_some());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn failed_splits_leave_store_and_terminal_unchanged() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("split.rs");
        std::fs::write(&file, "fn split() {}\n").unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.path().to_path_buf())
            .await;
        let dst = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        store
            .split_pane(dst, flowmux_core::SplitDirection::Vertical)
            .await
            .unwrap();
        let ws = store.get_workspace(ws_id).await.unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.ImportedSplitRecovery")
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
        controller.render_workspace(&ws);

        let terminal_before = controller
            .pane_registry
            .borrow()
            .active_terminal(dst)
            .unwrap()
            .root_widget();

        // Force the incremental path to reject the destination before touching
        // the store while leaving its live terminal mounted.
        let frame = controller.pane_registry.borrow().pane_frame(dst).unwrap();
        let parent = frame.parent().and_downcast::<gtk::Paned>().unwrap();
        let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if parent.start_child().as_ref() == Some(&frame) {
            parent.set_start_child(None::<&gtk::Widget>);
            wrapper.append(&frame);
            parent.set_start_child(Some(&wrapper));
        } else {
            parent.set_end_child(None::<&gtk::Widget>);
            wrapper.append(&frame);
            parent.set_end_child(Some(&wrapper));
        }

        let model = crate::ui::workspace_view::editor_surface_for_file_drop(&file).unwrap();
        let result = controller
            .split_imported_surface_into_pane(model, dst, flowmux_core::SplitDirection::Horizontal)
            .await;
        assert!(result.is_err(), "the forced incremental split should fail");

        let ws_after = store.get_workspace(ws_id).await.unwrap();
        let mut pane_count = 0;
        ws_after.surfaces[0]
            .root_pane
            .for_each_leaf(|_| pane_count += 1);
        assert_eq!(
            pane_count, 2,
            "rejected split must leave the store unchanged"
        );
        {
            let registry = controller.pane_registry.borrow();
            assert_eq!(registry.pane_ids_in_workspace(ws_id).count(), 2);
            assert_eq!(
                registry.active_terminal(dst).unwrap().root_widget(),
                terminal_before
            );
            assert!(registry.editors.is_empty());
        }

        let (_, new_pane) = store
            .split_pane(dst, flowmux_core::SplitDirection::Horizontal)
            .await
            .unwrap();
        assert!(controller
            .apply_split_incremental_or_rerender(
                ws_id,
                dst,
                new_pane,
                flowmux_core::SplitDirection::Horizontal,
            )
            .await
            .is_err());

        let ws_after = store.get_workspace(ws_id).await.unwrap();
        let mut pane_count = 0;
        ws_after.surfaces[0]
            .root_pane
            .for_each_leaf(|_| pane_count += 1);
        assert_eq!(pane_count, 2, "failed GTK apply must roll the store back");
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .active_terminal(dst)
                .unwrap()
                .root_widget(),
            terminal_before
        );
    }

    /// Moving the only tab out of a pane collapses that pane but keeps the
    /// workspace, and the moved widget survives.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn move_last_tab_collapses_source_pane() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-move-collapse");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let keep = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_, src) = store
            .split_pane(keep, flowmux_core::SplitDirection::Vertical)
            .await
            .unwrap();
        let moved = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .active_surface_id(src)
            .unwrap();
        let ws = store.get_workspace(ws_id).await.unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.MoveCollapse")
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
        controller.render_workspace(&ws);

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::MoveSurfaceToPane {
                src_pane: src,
                surface: moved,
                surface_model: None,
                dst_pane: keep,
                target_index: usize::MAX,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().expect("move should succeed");

        let ws2 = store.get_workspace(ws_id).await.unwrap();
        // src pane is gone; workspace remains with keep holding both tabs.
        assert!(store.get_workspace(ws_id).await.is_some());
        assert_eq!(ws2.surfaces[0].root_pane.first_leaf_id(), Some(keep));
        assert_eq!(leaf_surface_ids(&ws2, keep).len(), 2);
        assert!(controller
            .pane_registry
            .borrow()
            .terminals
            .contains_key(&moved));
    }

    fn pane_of_surface(ws: &Workspace, surface: SurfaceId) -> Option<PaneId> {
        let mut found = None;
        for s in &ws.surfaces {
            s.root_pane.for_each_leaf(|pane| {
                if let Some(flowmux_core::PaneContent::Tabs { surfaces, .. }) =
                    s.root_pane.find_leaf_content(pane)
                {
                    if surfaces.iter().any(|x| x.id == surface) {
                        found = Some(pane);
                    }
                }
            });
        }
        found
    }

    /// A singleton tab cannot split its own pane without leaving an empty source
    /// leaf. The rejected drop must restore the same live terminal widget.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn splitting_singleton_surface_into_its_own_pane_restores_live_widget() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-split-singleton-self");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let ws = store.get_workspace(ws_id).await.unwrap();
        let pane = ws.surfaces[0].root_pane.first_leaf_id().unwrap();
        let surface = ws.surfaces[0].root_pane.active_surface_id(pane).unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.SplitSingletonSelf")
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
        controller.render_workspace(&ws);

        let before = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&surface)
            .map(|terminal| terminal.root_widget())
            .expect("singleton terminal should be rendered");

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitSurfaceIntoPane {
                src_pane: pane,
                surface,
                surface_model: None,
                dst_pane: pane,
                direction: flowmux_core::SplitDirection::Horizontal,
                ack: ack_tx,
            })
            .await;
        assert!(ack_rx.await.unwrap().is_err());

        let ws_after = store.get_workspace(ws_id).await.unwrap();
        assert_eq!(pane_of_surface(&ws_after, surface), Some(pane));
        assert!(ws_after.surfaces[0]
            .root_pane
            .parent_split_id(pane)
            .is_none());
        let registry = controller.pane_registry.borrow();
        let terminal = registry
            .terminals
            .get(&surface)
            .expect("rejected split must reattach the live terminal");
        assert_eq!(terminal.id(), pane);
        assert_eq!(terminal.root_widget(), before);
        assert!(registry.has_pane(pane));
    }

    /// Dropping a tab on another pane's split region creates a sibling pane
    /// holding the same live terminal widget.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn split_surface_into_pane_preserves_live_widget() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let root = std::env::temp_dir().join("flowmux-ui-split-move");
        std::fs::create_dir_all(&root).unwrap();
        let store = StateStore::new_lazy(State::default());
        let ws_id = store
            .create_workspace(Some("ui".into()), root.clone())
            .await;
        let dst = store.get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_, src) = store
            .split_pane(dst, flowmux_core::SplitDirection::Vertical)
            .await
            .unwrap();
        let (_, moved) = store.add_terminal_surface_to_pane(src, None).await.unwrap();
        let ws = store.get_workspace(ws_id).await.unwrap();

        let (bridge, _rx) = Bridge::new();
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.SplitMove")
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
        controller.render_workspace(&ws);

        let before = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&moved)
            .map(|t| t.root_widget());
        assert!(before.is_some());

        // Match the live DnD path: the pane being split is also the focused
        // direct child of its parent GtkPaned.
        let dst_frame = controller
            .pane_registry
            .borrow()
            .pane_frame(dst)
            .expect("destination pane is rendered");
        let dst_parent = dst_frame
            .parent()
            .and_downcast::<gtk::Paned>()
            .expect("destination pane is nested in a split");
        dst_parent.set_focus_child(Some(&dst_frame));

        let (ack_tx, ack_rx) = oneshot::channel();
        controller
            .dispatch(GtkCommand::SplitSurfaceIntoPane {
                src_pane: src,
                surface: moved,
                surface_model: None,
                dst_pane: dst,
                direction: flowmux_core::SplitDirection::Horizontal,
                ack: ack_tx,
            })
            .await;
        ack_rx.await.unwrap().expect("split-move should succeed");

        let ws2 = store.get_workspace(ws_id).await.unwrap();
        let new_pane = pane_of_surface(&ws2, moved).expect("moved surface has a pane");
        assert_ne!(new_pane, src);
        assert_ne!(new_pane, dst);
        assert_eq!(leaf_surface_ids(&ws2, new_pane), vec![moved]);
        assert_eq!(
            controller
                .pane_registry
                .borrow()
                .terminals
                .get(&moved)
                .expect("moved terminal is still registered")
                .id(),
            new_pane,
            "split-moved terminal must report its destination pane id"
        );

        let after = controller
            .pane_registry
            .borrow()
            .terminals
            .get(&moved)
            .map(|t| t.root_widget());
        assert_eq!(
            before, after,
            "split-moved terminal must be the same widget"
        );
        assert!(controller.pane_registry.borrow().has_pane(new_pane));
    }
}
