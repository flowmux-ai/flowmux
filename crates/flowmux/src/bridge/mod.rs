// SPDX-License-Identifier: GPL-3.0-or-later
//! Bridge between the tokio IPC handler thread and the GTK main loop.
//!
//! GTK widgets are `!Send`, so anything that touches the widget tree
//! must run on the main thread. The IPC server, state store, and
//! desktop notifier all run on tokio. We connect them with an async
//! channel: tokio side sends [`GtkCommand`] values, the GTK side reads
//! them via `glib::MainContext::spawn_local` and dispatches into the
//! window controller.

use crate::activity::ActivityEntry;
use flowmux_core::{
    NotificationId, NotificationLevel, PaneId, PaneSurface, PlacementStrategy, SplitDirection,
    SurfaceId, WorkspaceId,
};
use flowmux_ipc::protocol::{BrowserWaitCondition, NotificationSummary};
use std::path::PathBuf;
use tokio::sync::oneshot;

/// Result of a successful `BrowserOpenSplit`. The dispatcher reports
/// both the new browser pane's id and how it was placed (cmux's
/// `placement_strategy`) so the IPC layer can forward both to the agent.
#[derive(Debug, Clone, Copy)]
pub struct BrowserOpenOutcome {
    pub pane: PaneId,
    pub placement_strategy: PlacementStrategy,
}

/// Cmux-style scriptable browser controller verb. One variant per
/// public method on `flowmux_browser::BrowserController`. Bundled into
/// a single bridge variant so the dispatcher only has to handle one
/// "browser" arm regardless of how many verbs there are.
#[derive(Debug, Clone)]
pub enum BrowserOp {
    Receipt {
        op: Box<BrowserOp>,
        condition: Option<BrowserWaitCondition>,
        timeout_ms: u64,
    },
    WithTask {
        task: uuid::Uuid,
        op: Box<BrowserOp>,
    },
    Task(flowmux_ipc::protocol::BrowserTaskDetails),
    Form(Vec<flowmux_ipc::protocol::BrowserFormField>),
    Control {
        action: String,
    },
    Eval {
        source: String,
    },
    Drag {
        from: [f64; 2],
        to: [f64; 2],
    },
    Pointer {
        action: flowmux_ipc::protocol::BrowserPointerAction,
        x: f64,
        y: f64,
    },
    FileChooser {
        action: flowmux_ipc::protocol::BrowserFileChooserAction,
    },
    Dialog {
        action: flowmux_ipc::protocol::BrowserDialogAction,
    },
    Download {
        action: flowmux_ipc::protocol::BrowserDownloadAction,
    },
    Media {
        target: String,
        action: flowmux_ipc::protocol::BrowserMediaAction,
    },
    EvalAsync {
        body: String,
        timeout_ms: u32,
    },
    /// Take a non-mutating page snapshot. Runs `scripts::SNAPSHOT_JS`,
    /// repopulates the pane's `RefStore` from the returned `refs` map,
    /// and returns the snapshot JSON. The live DOM is never stamped.
    Snapshot,
    Inspect(flowmux_ipc::protocol::BrowserInspectOptions),
    Diagnose,
    Navigate {
        url: String,
    },
    Load {
        action: flowmux_ipc::protocol::BrowserLoadAction,
        timeout_ms: u64,
    },
    Back,
    Forward,
    Reload,
    Url,
    Title,
    Click {
        target: String,
    },
    Fill {
        target: String,
        value: String,
    },
    Select {
        target: String,
        value: String,
    },
    Scroll {
        target: String,
        x: i32,
        y: i32,
    },
    ScrollPages {
        within: Option<String>,
        pages: f64,
    },
    Type {
        text: String,
    },
    Press {
        key: String,
    },
    Text {
        target: String,
    },
    Value {
        target: String,
    },
    Attr {
        target: String,
        name: String,
    },
    Wait {
        condition: BrowserWaitCondition,
        timeout_ms: u64,
        poll_ms: u64,
    },
    Screenshot {
        path: PathBuf,
        full_page: bool,
        element: Option<String>,
    },

    DblClick {
        target: String,
    },
    Hover {
        target: String,
    },
    Focus {
        target: String,
    },
    Blur {
        target: String,
    },
    Check {
        target: String,
    },
    Uncheck {
        target: String,
    },
    IsVisible {
        target: String,
    },
    IsEnabled {
        target: String,
    },
    IsChecked {
        target: String,
    },
    Count {
        selector: String,
    },
    Read(flowmux_ipc::protocol::BrowserReadQuery),
}

impl BrowserOp {
    /// Stable public verb name used by capability reporting and diagnostics.
    /// Keep this mapping next to the operation enum so adding an operation
    /// cannot silently omit its agent-facing name.
    pub fn capability_name(&self) -> &'static str {
        match self {
            Self::WithTask { op, .. } | Self::Receipt { op, .. } => op.capability_name(),
            Self::Control { .. } => "control",
            Self::Task(_) => "task",
            Self::Form(_) => "form",
            Self::Eval { .. } => "eval",
            Self::Drag { .. } => "drag",
            Self::Pointer { .. } => "pointer",
            Self::FileChooser { .. } => "file-chooser",
            Self::Dialog { .. } => "dialog",
            Self::Download { .. } => "download",
            Self::Media { .. } => "media",
            Self::EvalAsync { .. } => "eval-async",
            Self::Snapshot | Self::Inspect(_) => "snapshot",
            Self::Diagnose => "diagnose",
            Self::Navigate { .. } => "navigate",
            Self::Load { action, .. } => match action {
                flowmux_ipc::protocol::BrowserLoadAction::Navigate(_) => "navigate",
                flowmux_ipc::protocol::BrowserLoadAction::Back => "back",
                flowmux_ipc::protocol::BrowserLoadAction::Forward => "forward",
                flowmux_ipc::protocol::BrowserLoadAction::Reload => "reload",
            },
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Reload => "reload",
            Self::Url => "url",
            Self::Title => "title",
            Self::Click { .. } => "click",
            Self::Fill { .. } => "fill",
            Self::Select { .. } => "select",
            Self::Scroll { .. } | Self::ScrollPages { .. } => "scroll",
            Self::Type { .. } => "type",
            Self::Press { .. } => "press",
            Self::Text { .. } => "text",
            Self::Value { .. } => "value",
            Self::Attr { .. } => "attr",
            Self::Wait { .. } => "wait",
            Self::Screenshot { .. } => "screenshot",
            Self::DblClick { .. } => "dblclick",
            Self::Hover { .. } => "hover",
            Self::Focus { .. } => "focus",
            Self::Blur { .. } => "blur",
            Self::Check { .. } => "check",
            Self::Uncheck { .. } => "uncheck",
            Self::IsVisible { .. } => "is-visible",
            Self::IsEnabled { .. } => "is-enabled",
            Self::IsChecked { .. } => "is-checked",
            Self::Count { .. } => "count",
            Self::Read(query) => query.verb(),
        }
    }

    /// Whether this operation primarily reads browser state. `wait` is a
    /// query because it observes a condition without mutating the page.
    pub fn is_query(&self) -> bool {
        if let Self::WithTask { op, .. } | Self::Receipt { op, .. } = self {
            return op.is_query();
        }
        if let Self::Control { .. } = self {
            return true;
        }
        matches!(
            self,
            Self::Snapshot
                | Self::Inspect(_)
                | Self::Diagnose
                | Self::FileChooser {
                    action: flowmux_ipc::protocol::BrowserFileChooserAction::Status,
                }
                | Self::Dialog {
                    action: flowmux_ipc::protocol::BrowserDialogAction::Status,
                }
                | Self::Download {
                    action: flowmux_ipc::protocol::BrowserDownloadAction::List,
                }
                | Self::Media {
                    action: flowmux_ipc::protocol::BrowserMediaAction::Status,
                    ..
                }
                | Self::Url
                | Self::Title
                | Self::Text { .. }
                | Self::Value { .. }
                | Self::Attr { .. }
                | Self::Wait { .. }
                | Self::IsVisible { .. }
                | Self::IsEnabled { .. }
                | Self::IsChecked { .. }
                | Self::Count { .. }
                | Self::Read(_)
        )
    }
}

/// Result shape returned by [`BrowserOp`] dispatch.
#[derive(Debug, Clone)]
pub enum BrowserActionResult {
    /// Acknowledgement for verbs that don't read anything back.
    Ok,
    /// Boolean result (Back / Forward navigation success).
    Bool(bool),
    /// String result (URL, title, page text/value/attr, eval output,
    /// snapshot JSON).
    String(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDir {
    Left,
    Right,
    Up,
    Down,
}

impl FocusDir {
    /// Direction of a plain Alt+arrow (or Alt+Back/Forward) press, which
    /// moves focus from a side panel back to the panes.
    pub fn from_plain_alt_key(key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> Option<Self> {
        use gtk::gdk::{Key, ModifierType};
        let plain_alt = state.contains(ModifierType::ALT_MASK)
            && !state.intersects(
                ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK | ModifierType::SUPER_MASK,
            );
        if !plain_alt {
            None
        } else if key == Key::Left || key == Key::Back {
            Some(Self::Left)
        } else if key == Key::Right || key == Key::Forward {
            Some(Self::Right)
        } else if key == Key::Up {
            Some(Self::Up)
        } else if key == Key::Down {
            Some(Self::Down)
        } else {
            None
        }
    }
}

/// Direction for tab-list cyclic navigation.
#[derive(Debug, Clone, Copy)]
pub enum WsNav {
    Next,
    Prev,
}

/// Commands from tokio to the GTK main loop, with optional oneshot replies.
#[derive(Debug)]
pub enum GtkCommand {
    BindShell {
        surface: SurfaceId,
        binding: flowmux_core::AgentViewBinding,
        pid: Option<u32>,
        ack: oneshot::Sender<Result<(), String>>,
    },
    CommitAgentViewReady {
        surface: SurfaceId,
        token: uuid::Uuid,
        key: flowmux_ipc::agent_host::AttachmentKey,
        sequence: u64,
        relay_pid: u32,
        relay_start: u64,
        ack: oneshot::Sender<Result<(), String>>,
    },
    CheckAgentView {
        context: flowmux_ipc::agent_host::AgentViewReport,
        ack: oneshot::Sender<bool>,
    },
    InAgentView {
        context: flowmux_ipc::agent_host::AgentViewReport,
        command: Box<GtkCommand>,
        rejected: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    /// Finish prior mutations, save the final state, then destroy the window.
    CloseWindow,
    /// Show the options dialog from the GTK side. Changes apply immediately;
    /// the dialog returns nothing through the bridge.
    ShowOptionsDialog,
    /// Show the command palette from the GTK side.
    ShowCommandPalette,
    /// Search retained output across all terminal tabs in this window.
    ShowTerminalOutputSearch,
    /// Create model + widgets in the ordered GTK lane after source admission.
    CreateWorkspace {
        name: Option<String>,
        root: std::path::PathBuf,
        team: bool,
        activate: bool,
        ack: oneshot::Sender<Result<WorkspaceId, String>>,
    },
    /// Render a freshly-created workspace in the sidebar + open its first pane.
    WorkspaceCreated {
        id: WorkspaceId,
        /// Switch to the new workspace. `false` renders it behind the visible
        /// one so agent-created workspaces do not pull the user away.
        activate: bool,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Split model + widgets in the ordered GTK lane. Success means applied,
    /// not persisted. Failure rolls back the new pane before replying.
    SplitPane {
        pane: PaneId,
        direction: SplitDirection,
        ack: oneshot::Sender<Result<PaneId, String>>,
    },
    TeamSpawn {
        pane: PaneId,
        cwd: std::path::PathBuf,
        shell: String,
        role: String,
        ack: oneshot::Sender<Result<(PaneId, SurfaceId), String>>,
    },
    /// Send keystrokes to a pane.
    PaneSendKeys {
        pane: PaneId,
        keys: String,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Read the terminal buffer text of a pane (`flowmux read-screen`).
    /// `Ok(None)` means the pane has no readable terminal surface (e.g. a
    /// browser tab); `Err` means the pane id did not resolve to a pane.
    PaneReadScreen {
        pane: PaneId,
        ack: oneshot::Sender<Result<Option<String>, String>>,
    },
    /// Grab keyboard focus for a pane by id (`flowmux focus-pane`).
    /// A pane in a background workspace is only remembered as that
    /// workspace's focus target; the visible workspace keeps keyboard focus.
    /// `Err` when the id is not a live pane. Non-destructive.
    FocusPane {
        pane: PaneId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Temporarily expand one pane without changing the persisted split tree.
    TogglePaneZoom {
        pane: PaneId,
    },
    /// Toggle the full-window workspace overview.
    ToggleWorkspaceOverview,
    /// Show the live 2D office for all workspaces.
    ToggleAgentOffice,
    ResizePane {
        pane: PaneId,
        ratio: f32,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Split the focused pane without rebuilding its live siblings. Used by
    /// keyboard shortcuts; shares the model/widget operation with `SplitPane`.
    SplitFocused {
        pane: PaneId,
        direction: SplitDirection,
        ack: oneshot::Sender<Result<PaneId, String>>,
    },
    /// Close the focused pane. The split tree collapses; if the surface
    /// or the workspace becomes empty, those go too.
    CloseFocused {
        pane: PaneId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Move keyboard focus to the nearest pane in `dir`.
    /// If `from = None`, focus the active workspace's first leaf pane.
    /// This handles pressing Alt+arrow immediately after selecting only
    /// a workspace row in the side panel.
    FocusDirection {
        from: Option<PaneId>,
        dir: FocusDir,
    },
    /// Open a new terminal tab in the target pane.
    NewSurface {
        pane: PaneId,
    },
    OpenAgentView {
        pane: PaneId,
        agent: flowmux_ipc::agent_host::AgentInstance,
        ack: oneshot::Sender<Result<(PaneId, SurfaceId), String>>,
    },
    AgentRegistryChanged,
    ManagedNotificationError {
        message: String,
    },
    ControlManagedAgent {
        binding: flowmux_core::AgentViewBinding,
        mode: flowmux_ipc::agent_host::TerminateMode,
        window: gtk::glib::SendWeakRef<adw::ApplicationWindow>,
    },
    OpenManagedAgent {
        pane: Option<PaneId>,
        tab_anchor: Option<(SurfaceId, bool)>,
        payload: crate::ui::workspace_view::ManagedAgentDndPayload,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Open a new tab in the target pane and run tig in its shell.
    OpenTig {
        pane: PaneId,
    },
    /// Open a terminal tab in the target workspace for `flowmux new-tab`.
    CreateSurface {
        workspace: WorkspaceId,
        cwd: Option<PathBuf>,
        shell: Option<String>,
        ack: oneshot::Sender<Result<(PaneId, SurfaceId), String>>,
    },
    /// Add an empty about:blank browser tab to the same pane.
    NewChatSurface {
        pane: PaneId,
    },
    ChatActivityChanged {
        pane: PaneId,
    },
    /// Replace a chat tab with a new conversation using the same agent and settings.
    RestartChat {
        pane: PaneId,
        history: SurfaceId,
        agent: String,
        cwd: std::path::PathBuf,
        catalog: Box<flowmux_daemon::chat_runtime::Catalog>,
        settings: flowmux_daemon::chat_runtime::Settings,
        carried: Box<crate::ui::pane_terminal::Carried>,
        /// A copy of the chat's history to open instead of a new conversation.
        copy: Option<SurfaceId>,
        /// Keep the chat's tab beside the new one.
        keep: bool,
    },
    NewBrowserSurface {
        pane: PaneId,
    },
    /// Toggle the right-side FileBrowser rooted at `pane`'s current directory:
    /// open it if hidden, close it if already showing. `None` targets the
    /// currently focused pane (used by the side-panel footer button and the
    /// Ctrl+Alt+F keybinding, neither of which has a pane context of its own).
    ToggleFileBrowser {
        pane: Option<PaneId>,
    },
    /// From the side panel's workspace creation menu, a chat opens in a new
    /// workspace; from Agents, it joins the focused pane.
    NewAgent {
        new_workspace: bool,
    },
    SessionPanel(crate::ui::session_panel::SessionPanelAction),
    SessionFlow(crate::ui::session_flow::FlowAction),
    OpenDiffReview {
        pane: Option<PaneId>,
    },
    BrowserFeedback {
        surface: SurfaceId,
        action: crate::ui::browser_feedback::Action,
    },
    RefreshReviewTargets,
    /// The agents a chat's `@` mention can name: the window's other chat tabs and terminal
    /// agents.
    ChatPeers {
        surface: SurfaceId,
        reply: oneshot::Sender<Vec<crate::ui::ChatPeer>>,
    },
    /// Sends a chat's message to an agent it mentioned, as review feedback goes to an agent.
    SendToChatPeer {
        target: SurfaceId,
        prompt: String,
        ack: oneshot::Sender<Result<(), String>>,
    },
    FocusReviewTarget {
        pane: PaneId,
        target: crate::ui::review_window::ReviewTarget,
        prompt: String,
    },
    /// Toggle the right-side Git worktree panel for the focused pane.
    ToggleWorktreePanel {
        pane: Option<PaneId>,
    },
    /// Reload worktrees for the panel's current source pane.
    RefreshWorktrees,
    /// Deliver a background worktree listing to the GTK main thread.
    WorktreesLoaded {
        generation: u64,
        result:
            Result<flowmux_vcs::worktree::WorktreeList, flowmux_vcs::worktree::WorktreeListError>,
    },
    /// Show cached Git and workspace details for a worktree.
    ShowWorktreeInfo {
        path: PathBuf,
    },
    /// Confirm and remove a worktree checkout while retaining its branch.
    RemoveWorktree {
        path: PathBuf,
    },
    /// Deliver a completed background worktree removal to the GTK main thread.
    WorktreeRemovalFinished {
        path: PathBuf,
        force: bool,
        result: Result<(), flowmux_vcs::worktree::RemoveWorktreeError>,
    },
    /// Move keyboard focus out of the right-side Git worktree panel.
    WorktreePanelFocusOut {
        dir: FocusDir,
    },
    /// Close the worktree panel and restore focus to its source pane.
    WorktreePanelCloseAndRestoreFocus,
    /// Move keyboard focus out of the right-side FileBrowser.
    FileBrowserFocusOut {
        dir: FocusDir,
    },
    /// Close the right-side FileBrowser and restore focus to the source pane.
    FileBrowserCloseAndRestoreFocus,
    /// Open a file in an editor surface selected from the source workspace.
    OpenFileInEditor {
        path: PathBuf,
        source_pane: Option<PaneId>,
        /// The zero-based line to show, when the request names one.
        line: Option<u32>,
    },
    /// Open a Ctrl-clicked terminal URL in a browser tab to the right,
    /// reusing an existing browser pane or splitting vertically. `pane` is the
    /// source terminal pane; `url` has trailing punctuation trimmed or is a file URI.
    OpenUrlInBrowserTab {
        pane: PaneId,
        url: String,
        /// Reuse a browser pane anywhere in the workspace, not only one to the right.
        /// Chat links do; a terminal's keep the right-hand pane.
        any_browser: bool,
    },
    /// Adopt a live engine-created popup retained by the GTK pane registry.
    OpenBrowserPopup {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Open a Ctrl-clicked terminal image path in a dedicated viewer window.
    OpenImageViewer {
        pane: PaneId,
        path: PathBuf,
    },
    /// Open a Ctrl+Shift-clicked terminal Markdown path in the Markdown viewer binary.
    OpenMarkdownViewer {
        pane: PaneId,
        path: PathBuf,
    },
    /// Switch the active pane-local surface tab. An ack reports completion
    /// after GTK applies focus; it does not wait for background persistence.
    /// A pane in a background workspace switches tabs without taking
    /// keyboard focus from the visible workspace.
    ActivateSurface {
        pane: PaneId,
        surface: SurfaceId,
        ack: Option<oneshot::Sender<Result<(), String>>>,
    },
    /// Close only an already terminated terminal, using the termination dialog's consent.
    CloseTerminatedSurface {
        pane: PaneId,
        surface: SurfaceId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// A committed surface supersedes this live or restored binding.
    CloseMovedAgentView {
        pane: PaneId,
        surface: SurfaceId,
        owner: flowmux_ipc::agent_host::AgentViewOwner,
        terminal_generation: uuid::Uuid,
    },
    /// Close a pane-local surface tab.
    CloseSurface {
        pane: PaneId,
        surface: SurfaceId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// The tab's close button: a managed agent tab asks whether to keep the agent running.
    CloseSurfaceButton {
        pane: PaneId,
        surface: SurfaceId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Ask before closing a tab from the close-surface keyboard action.
    ConfirmCloseSurface {
        pane: PaneId,
        surface: SurfaceId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Rename a pane-local surface tab and refresh its workspace.
    RenameSurface {
        pane: PaneId,
        surface: SurfaceId,
        title: String,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Open the rename dialog for a pane-local surface tab.
    ShowRenameSurfaceDialog {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Reorder a terminal or browser tab within the same pane by drag and
    /// drop. `target_index` is the final position after the move and is
    /// clamped to the end if it exceeds the length.
    ReorderSurface {
        pane: PaneId,
        surface: SurfaceId,
        target_index: usize,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Tear a pane-local surface tab out into its own top-level window. The
    /// existing GTK widget is moved, so the running terminal/browser state is
    /// preserved and the source pane loses that tab.
    TearOffSurface {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Return a detached tab to the source window, including an empty window.
    ReturnSurfaceToMainWindow {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Move a pane-local surface tab into another pane (possibly in another
    /// workspace) by drag and drop. The existing GTK widget is moved, so the
    /// running terminal/browser state is preserved. `target_index` is the final
    /// position in the destination pane, clamped to the end.
    MoveSurfaceToPane {
        src_pane: PaneId,
        surface: SurfaceId,
        surface_model: Option<PaneSurface>,
        dst_pane: PaneId,
        target_index: usize,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Move a pane-local surface tab to the last position of the first pane of
    /// `dst_workspace`. Backs the right-click "Move" menu and a drop directly
    /// onto a workspace row in the side panel.
    MoveSurfaceToWorkspace {
        src_pane: PaneId,
        surface: SurfaceId,
        dst_workspace: WorkspaceId,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Split `dst_pane` in `direction` and move the dragged tab (with its live
    /// state) into the freshly created sibling pane. Backs dropping a tab on the
    /// right / bottom region of a pane body.
    SplitSurfaceIntoPane {
        src_pane: PaneId,
        surface: SurfaceId,
        surface_model: Option<PaneSurface>,
        dst_pane: PaneId,
        direction: SplitDirection,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// terminal pane reported a cwd change for a terminal surface.
    TerminalCwdChanged {
        pane: PaneId,
        surface: SurfaceId,
        cwd: PathBuf,
    },
    /// WebKit reported that a browser pane navigated to a new URL.
    /// Store it in state so the next launch can restore the same page.
    BrowserUriChanged {
        pane: PaneId,
        surface: SurfaceId,
        url: String,
    },
    /// Opens a chat of `agent` in `pane` with `draft`, a conversation handed off to it.
    HandOffChat {
        pane: PaneId,
        agent: String,
        cwd: std::path::PathBuf,
        draft: String,
    },
    /// Adds text selected in `pane`, such as terminal output, to a chat of its workspace.
    AddToChat {
        pane: PaneId,
        text: String,
    },
    /// A chat's first message names its tab, unless the user named the tab. The chat is
    /// known by its history, since a chat can move to another tab.
    ChatTitled {
        pane: PaneId,
        history: SurfaceId,
        title: String,
    },
    /// WebKit reported a page title change. Update the tab label and
    /// window title only when the surface is not title-locked.
    BrowserTitleChanged {
        pane: PaneId,
        surface: SurfaceId,
        title: String,
    },
    /// terminal pane reported an OSC 0/2 window-title change. Programs such as
    /// vi, claude, codex, or tmux can emit these from inside the shell.
    /// The daemon ignores user-renamed surfaces and empty reset titles.
    TerminalTitleChanged {
        pane: PaneId,
        surface: SurfaceId,
        title: String,
    },
    /// The terminal grid changed. Re-scan the surface so screen-derived Agent
    /// state reaches the UI without a click. Same-turn events are coalesced.
    TerminalContentsChanged {
        surface: SurfaceId,
    },
    /// `pty-tee` observed output for a terminal surface. Unlike VTE's
    /// `contents-changed` signal this also fires while the tab/workspace is
    /// unmapped. The acknowledgement keeps the PTY-side coalescer bounded until
    /// the GTK state and both side-panel views have caught up.
    TerminalOutputObserved {
        surface: SurfaceId,
        alternate_screen: Option<bool>,
        ack: oneshot::Sender<()>,
    },
    TerminalProgramStatusObserved {
        surface: SurfaceId,
        snapshot: flowmux_ipc::protocol::TerminalProgramSnapshot,
        ack: oneshot::Sender<Result<(), String>>,
    },
    TerminalProgramOwnerChanged {
        surface: SurfaceId,
    },
    /// Recompute the window title as "flowmux - {focused tab name}".
    /// Sent after focus changes, tab activation, or tab label changes.
    RefreshWindowTitle,
    /// Emitted when a pane receives keyboard focus. The workspace side-panel
    /// label and subtitles are based on the MRU focused pane's active
    /// surface, so they need recomputation on focus moves.
    PaneFocused {
        pane: PaneId,
    },
    /// Show the SSH workspace connection dialog.
    ShowSshDialog,
    Ssh {
        request: flowmux_ipc::protocol::SshRequest,
        ack: oneshot::Sender<Result<serde_json::Value, String>>,
    },
    /// `flowmux chat …` on this window's chat tabs.
    Chat {
        request: flowmux_ipc::protocol::ChatRequest,
        ack: oneshot::Sender<Result<serde_json::Value, String>>,
    },
    SshCwd {
        workspace: WorkspaceId,
        generation: u64,
        instance: uuid::Uuid,
        pane: PaneId,
        surface: SurfaceId,
        cwd: String,
    },
    SshRefresh {
        workspace: WorkspaceId,
        generation: u64,
    },
    NewWorkspace {
        window_id: Option<u32>,
        team: bool,
        root: std::path::PathBuf,
    },
    /// Close all workspaces hosted by one detached window after checking dirty editors.
    CloseDetachedWindow {
        workspaces: Vec<WorkspaceId>,
        /// The user closed the window, so its terminals end now; a window destroyed otherwise
        /// leaves them the grace a closing window gets.
        closed_by_user: bool,
    },
    /// Remove a workspace entirely (sidebar row + stack page + state).
    /// Triggered by the hover X button on a sidebar row, and by
    /// tmux-compat teardown (kill-pane of the last pane / kill-server).
    /// `confirm: false` skips workspace confirmation; dirty editors still prompt.
    RemoveWorkspace {
        id: WorkspaceId,
        confirm: bool,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// Remove every open workspace. Triggered by the sidebar context
    /// menu's "Close all tabs" item.
    RemoveAllWorkspaces {
        ack: oneshot::Sender<()>,
    },
    /// Rename a workspace and refresh its sidebar row.
    RenameWorkspace {
        id: WorkspaceId,
        name: String,
        ack: oneshot::Sender<()>,
    },
    /// Recolor a workspace and refresh its sidebar row.
    SetWorkspaceColor {
        id: WorkspaceId,
        color: String,
        ack: oneshot::Sender<()>,
    },
    /// Emitted when a workspace row is reordered by drag and drop in the
    /// side panel. `target_index` is the final position after the move and
    /// is clamped to the last slot by the daemon if it exceeds the length.
    ReorderWorkspace {
        id: WorkspaceId,
        target_index: usize,
    },
    /// Open the workspace name dialog for `id`, or for the active
    /// workspace when `None`. Bridge-driven so the dialog runs in the
    /// window dispatch loop where the parent window reference is in scope.
    ShowRenameDialog {
        id: Option<WorkspaceId>,
    },
    /// Open the color picker dialog for `id`.
    ShowColorDialog {
        id: WorkspaceId,
    },
    /// Append a notification to the in-process log shown in the
    /// sidebar's bell popover. flowmux-notify still delivers the real
    /// desktop notification through D-Bus; this is the GUI tee.
    ///
    /// `workspace` is resolved by the IPC handler from `pane` so the
    /// later [`Self::OpenNotification`] route knows which side-panel
    /// row to bring to the foreground without a second store lookup.
    /// `surface` is the specific tab inside `pane` so suppression can
    /// compare and the click router can switch tabs.
    /// `ack` reports back the [`NotificationId`] of the freshly-pushed
    /// entry, so the IPC handler can later attach the FDO desktop
    /// notification id via [`Self::SetNotificationDesktopId`]. Returns
    /// `None` when the GUI suppressed the notification (source pane +
    /// surface already focused) — the IPC handler interprets this as
    /// "do not fire the desktop toast either".
    AddNotification {
        id: Option<NotificationId>,
        pane: Option<PaneId>,
        surface: Option<SurfaceId>,
        workspace: Option<WorkspaceId>,
        title: String,
        body: String,
        level: NotificationLevel,
        ack: oneshot::Sender<Option<NotificationId>>,
    },
    /// Append one accepted hook transition or session teardown to the bounded
    /// in-memory Agent activity history.
    AddActivity {
        entry: ActivityEntry,
    },
    SetUsageBarEnabled {
        enabled: bool,
    },
    SetUsageBarPins {
        pins: flowmux_config::options::UsageBarPins,
    },
    SetAgentBarMode {
        enabled: bool,
    },
    SetAgentSortMode {
        mode: flowmux_config::options::AgentSortMode,
    },
    OpenActivityTarget {
        workspace: WorkspaceId,
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Tell the GUI store which `org.gtk.Notifications` id was
    /// assigned to a previously-added entry. Used by the bell popover
    /// to ask the daemon to withdraw the toast (and shrink the dock
    /// badge) once the user reads it inside flowmux.
    SetNotificationDesktopId {
        id: NotificationId,
        desktop_id: String,
    },
    /// User clicked a row in the bell popover. Mark the entry read,
    /// activate its workspace (if known), and grab focus on the source
    /// pane (if known). Mirrors cmux's `openNotification → focusTab`.
    OpenNotification {
        id: NotificationId,
    },
    /// CLI notification management: read the in-process transcript.
    ListNotifications {
        unread_only: bool,
        ack: oneshot::Sender<(Vec<NotificationSummary>, usize)>,
    },
    /// CLI notification management: open one entry and report whether it
    /// existed.
    OpenNotificationWithAck {
        id: NotificationId,
        ack: oneshot::Sender<bool>,
    },
    /// CLI notification management: open the oldest unread entry.
    OpenOldestUnreadNotification {
        ack: oneshot::Sender<bool>,
    },
    /// CLI notification management: mark one entry as read.
    MarkNotificationRead {
        id: NotificationId,
        ack: oneshot::Sender<bool>,
    },
    /// CLI notification management: clear the transcript.
    ClearNotifications {
        ack: oneshot::Sender<bool>,
    },
    /// User clicked the trash button on a bell-popover row. Drop the
    /// entry from the in-process transcript, withdraw its FDO toast
    /// (when one exists) and re-publish the dock badge unread count.
    /// Refreshes the popover so the row vanishes immediately.
    DeleteNotification {
        id: NotificationId,
    },
    /// Cycle to the previous / next workspace in sidebar order.
    FocusWorkspaceDir {
        dir: WsNav,
    },
    /// Jump straight to the N-th workspace (1-indexed; clamped to
    /// what currently exists).
    FocusWorkspaceAt {
        idx: u8,
    },
    /// A side-panel workspace row was clicked or row-activated. The
    /// dispatcher routes it through activate_workspace so GtkStack
    /// visibility, store active_workspace, and first-leaf grab_focus happen
    /// in one flow shared by clicks, Alt+number, and Ctrl+Tab.
    ActivateWorkspace {
        id: WorkspaceId,
        ack: Option<oneshot::Sender<Result<(), String>>>,
    },
    /// A bottom agent-bar item was clicked. The dispatcher activates the
    /// workspace, switches to that pane-local tab, focuses the pane, and
    /// acknowledges matching notifications through the normal read path.
    OpenAgentBarItem {
        workspace: WorkspaceId,
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Run a [`BrowserOp`] against a specific browser pane. Used by
    /// the cmux-style scriptable verbs (navigate / click / fill /
    /// snapshot / …) the IPC layer exposes.
    BrowserAction {
        surface: Option<SurfaceId>,
        pane: PaneId,
        op: BrowserOp,
        ack: oneshot::Sender<Result<BrowserActionResult, String>>,
    },
    /// Open a browser surface "next to" the source pane. cmux's policy
    /// (mirrored here): if the source pane already has a browser leaf
    /// to its right, append a new tab to that pane instead of creating
    /// a new split. Otherwise split the source pane in the requested
    /// direction (typically Vertical = right) and put a fresh browser
    /// pane in the new sibling. `target_pane = None` means "use the
    /// focused pane"; the dispatcher resolves it on the GTK side.
    BrowserOpenSplit {
        target_pane: Option<PaneId>,
        url: String,
        direction: SplitDirection,
        ack: oneshot::Sender<Result<BrowserOpenOutcome, String>>,
    },
    /// Open the system file manager at the cwd of the workspace's
    /// currently-focused pane (or, if no pane in `workspace` is focused,
    /// the workspace's first leaf pane's active terminal). Fired by the
    /// sidebar workspace right-click "Show in folder" item.
    ShowFocusedPaneFolder {
        workspace: WorkspaceId,
    },
    /// Open the system file manager at a specific surface's cwd. Fired
    /// by the pane tab right-click "Show in folder" item. Only meaningful
    /// for terminal surfaces; the caller skips browser tabs before sending.
    ShowSurfaceFolder {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Copy a single surface's text identifier to the clipboard — the
    /// cwd for terminal surfaces, the current URL for browser surfaces.
    /// Fired by per-pane and per-tab "Copy path" / "Copy URL"
    /// right-click items. The dispatcher resolves which one based on
    /// the surface kind so the caller does not need to branch.
    CopySurfaceText {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Copy the clicked terminal surface's current agent session ID.
    CopySurfaceSessionId {
        pane: PaneId,
        surface: SurfaceId,
    },
    /// Copy the workspace's currently-focused pane's text identifier
    /// (terminal cwd or browser URL) to the clipboard. Used by the
    /// sidebar workspace right-click "Copy path" item; uses the same
    /// focused-pane → first-leaf-pane → workspace.root_dir resolution
    /// as ShowFocusedPaneFolder.
    CopyFocusedPaneText {
        workspace: WorkspaceId,
    },
    /// Drop every notification from the in-process transcript and
    /// withdraw their matching desktop toasts in one sweep. Fired by
    /// the "All Clear" button at the top of the bell popover.
    ClearAllNotifications,
    MarkAllNotificationsRead,
    DeleteReadNotifications,
    /// Refresh the workspace and Agent Bar from current agent presence.
    SetAgentStatus {
        workspace: WorkspaceId,
    },
    /// Ask the GTK thread whether an agent surface is genuinely visible:
    /// active app window, focused containing pane, and active pane tab.
    QueryAgentSurfaceVisible {
        surface: SurfaceId,
        ack: oneshot::Sender<bool>,
    },
    /// Read terminal ownership before agent hooks or process polling have run.
    QueryTerminalAgentPids {
        ack: oneshot::Sender<Vec<(SurfaceId, u32)>>,
    },
}

#[derive(Clone)]
pub struct Bridge {
    agent_context: Option<(
        flowmux_ipc::agent_host::AgentViewReport,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )>,
    pub tx: async_channel::Sender<GtkCommand>,
    pub agent_idle_timeout: tokio::sync::watch::Sender<u32>,
    pub agent_registry: tokio::sync::watch::Sender<crate::agent_host::RegistrySnapshot>,
    pub agent_view_reports:
        tokio::sync::watch::Sender<Vec<flowmux_ipc::agent_host::AgentViewReport>>,
    priority_tx: async_channel::Sender<GtkCommand>,
    control_tx: async_channel::Sender<GtkCommand>,
}

const GTK_COMMAND_QUEUE_CAPACITY: usize = 64;
const GTK_PRIORITY_QUEUE_CAPACITY: usize = 8;

#[derive(Clone)]
pub struct BridgeReceiver {
    regular: async_channel::Receiver<GtkCommand>,
    priority: async_channel::Receiver<GtkCommand>,
    control: async_channel::Receiver<GtkCommand>,
}

impl BridgeReceiver {
    /// Reject new commands and release replies for commands never dispatched.
    /// Dropping the receiver alone retains buffered commands while senders live.
    pub fn close(&self) {
        let queues = [&self.regular, &self.priority, &self.control];
        for queue in queues {
            queue.close();
        }
        for queue in queues {
            while queue.try_recv().is_ok() {}
        }
    }

    pub async fn recv(&self) -> Result<GtkCommand, async_channel::RecvError> {
        loop {
            if let Ok(command) = self.priority.try_recv() {
                return Ok(command);
            }
            tokio::select! {
                biased;
                command = self.priority.recv(), if !self.priority.is_closed() => match command {
                    Ok(command) => return Ok(command),
                    Err(_) => continue,
                },
                command = self.regular.recv() => return command,
                command = self.control.recv(), if !self.control.is_closed() => match command {
                    Ok(command) => return Ok(command),
                    Err(_) => continue,
                },
            }
        }
    }

    pub async fn recv_control(&self) -> Result<GtkCommand, async_channel::RecvError> {
        self.control.recv().await
    }

    #[cfg(test)]
    pub fn try_recv(&self) -> Result<GtkCommand, async_channel::TryRecvError> {
        match self.priority.try_recv() {
            Ok(command) => Ok(command),
            Err(_) => self.control.try_recv().or_else(|_| self.regular.try_recv()),
        }
    }
}

impl Bridge {
    pub fn in_agent_view(
        &self,
        context: flowmux_ipc::agent_host::AgentViewReport,
    ) -> (Self, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let rejected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut scoped = self.clone();
        scoped.agent_context = Some((context, rejected.clone()));
        (scoped, rejected)
    }

    /// Enqueue a GTK callback's command even when refresh work fills the queue.
    pub fn send_from_ui(&self, command: GtkCommand) {
        if let Err(async_channel::TrySendError::Full(command)) = self.tx.try_send(command) {
            let tx = self.tx.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = tx.send(command).await;
            });
        }
    }

    pub fn new() -> (Self, BridgeReceiver) {
        let (tx, rx) = async_channel::bounded(GTK_COMMAND_QUEUE_CAPACITY);
        let (priority_tx, priority) = async_channel::bounded(GTK_PRIORITY_QUEUE_CAPACITY);
        let (control_tx, control) = async_channel::bounded(GTK_PRIORITY_QUEUE_CAPACITY);
        (
            Self {
                agent_context: None,
                tx,
                agent_idle_timeout: tokio::sync::watch::channel(30).0,
                agent_registry: tokio::sync::watch::channel(Default::default()).0,
                agent_view_reports: tokio::sync::watch::channel(Default::default()).0,
                priority_tx,
                control_tx,
            },
            BridgeReceiver {
                regular: rx,
                priority,
                control,
            },
        )
    }

    /// Status reads, hook telemetry and relay admission can run while a layout
    /// mutation waits. These commands cannot close or replace widgets.
    /// Keep other effects on the ordered lane, including raw JS.
    // `SendError` hands the unsent `GtkCommand` back; callers rely on that.
    #[allow(clippy::result_large_err)]
    pub async fn send(
        &self,
        command: GtkCommand,
    ) -> Result<(), async_channel::SendError<GtkCommand>> {
        let control = match &command {
            // Launch handlers wait for admission before yielding the ordered lane.
            GtkCommand::CommitAgentViewReady { .. }
            | GtkCommand::CheckAgentView { .. }
            | GtkCommand::PaneReadScreen { .. }
            | GtkCommand::ListNotifications { .. }
            | GtkCommand::QueryAgentSurfaceVisible { .. }
            | GtkCommand::QueryTerminalAgentPids { .. }
            | GtkCommand::SetAgentStatus { .. }
            | GtkCommand::AddActivity { .. }
            | GtkCommand::AddNotification { .. }
            | GtkCommand::SetNotificationDesktopId { .. }
            | GtkCommand::Ssh {
                request: flowmux_ipc::protocol::SshRequest::Status { .. },
                ..
            }
            | GtkCommand::Chat {
                request:
                    flowmux_ipc::protocol::ChatRequest::List { .. }
                    | flowmux_ipc::protocol::ChatRequest::Status { .. }
                    | flowmux_ipc::protocol::ChatRequest::Read { .. }
                    | flowmux_ipc::protocol::ChatRequest::Resolve { .. },
                ..
            } => true,
            GtkCommand::BrowserAction { op, .. } => op.is_query(),
            _ => false,
        };
        let command = if let Some((context, rejected)) = &self.agent_context {
            GtkCommand::InAgentView {
                context: context.clone(),
                command: Box::new(command),
                rejected: rejected.clone(),
            }
        } else {
            command
        };
        if control {
            self.control_tx.send(command).await
        } else {
            self.tx.send(command).await
        }
    }

    #[allow(clippy::result_large_err)]
    pub async fn send_priority(
        &self,
        command: GtkCommand,
    ) -> Result<(), async_channel::SendError<GtkCommand>> {
        self.priority_tx.send(command).await
    }

    /// Send a command that carries its reply sender and wait for the reply.
    /// A closed queue and a dropped sender both report "bridge closed".
    pub async fn call<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> GtkCommand,
    ) -> Result<T, String> {
        let (ack, reply) = oneshot::channel();
        self.send(command(ack))
            .await
            .map_err(|_| "bridge closed".to_string())?;
        reply.await.map_err(|_| "bridge closed".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_receiver_releases_queued_replies() {
        let (bridge, receiver) = Bridge::new();
        let (ack, mut reply) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RenameWorkspace {
                id: WorkspaceId::new(),
                name: "never applied".into(),
                ack,
            })
            .await
            .unwrap();
        let (ack, mut priority_reply) = oneshot::channel();
        bridge
            .send_priority(GtkCommand::RenameWorkspace {
                id: WorkspaceId::new(),
                name: "also never applied".into(),
                ack,
            })
            .await
            .unwrap();
        let (ack, mut query_reply) = oneshot::channel();
        bridge
            .send(GtkCommand::QueryAgentSurfaceVisible {
                surface: SurfaceId::new(),
                ack,
            })
            .await
            .unwrap();
        receiver.close();
        assert!(matches!(
            reply.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(matches!(
            priority_reply.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(matches!(
            query_reply.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(bridge.send(GtkCommand::CloseWindow).await.is_err());
    }

    #[test]
    fn command_queue_is_bounded() {
        let (bridge, _rx) = Bridge::new();
        assert_eq!(bridge.tx.capacity(), Some(GTK_COMMAND_QUEUE_CAPACITY));
        assert_eq!(
            bridge.priority_tx.capacity(),
            Some(GTK_PRIORITY_QUEUE_CAPACITY)
        );
        assert_eq!(
            bridge.control_tx.capacity(),
            Some(GTK_PRIORITY_QUEUE_CAPACITY)
        );
    }

    #[tokio::test]
    async fn hook_updates_and_relay_admission_bypass_a_full_mutation_queue() {
        let (bridge, rx) = Bridge::new();
        for _ in 0..GTK_COMMAND_QUEUE_CAPACITY {
            bridge.tx.try_send(GtkCommand::CloseWindow).unwrap();
        }
        let (ack, _) = oneshot::channel();
        let (ready_ack, _) = oneshot::channel();
        for command in [
            GtkCommand::CommitAgentViewReady {
                surface: SurfaceId::new(),
                token: uuid::Uuid::new_v4(),
                key: flowmux_ipc::agent_host::AttachmentKey {
                    instance: flowmux_core::AgentInstanceId::new(),
                    epoch: uuid::Uuid::new_v4(),
                    lease: uuid::Uuid::new_v4(),
                    generation: 1,
                },
                sequence: 0,
                relay_pid: 42,
                relay_start: 1,
                ack: ready_ack,
            },
            GtkCommand::SetAgentStatus {
                workspace: WorkspaceId::new(),
            },
            GtkCommand::AddNotification {
                id: None,
                pane: None,
                surface: None,
                workspace: None,
                title: "ready".into(),
                body: "completed".into(),
                level: flowmux_core::NotificationLevel::Info,
                ack,
            },
        ] {
            tokio::time::timeout(std::time::Duration::from_millis(100), bridge.send(command))
                .await
                .expect("hook updates and admission must not wait for mutation capacity")
                .unwrap();
            rx.recv_control().await.unwrap();
        }
        assert_eq!(bridge.tx.len(), GTK_COMMAND_QUEUE_CAPACITY);
    }

    #[tokio::test]
    async fn control_messages_bypass_pending_mutations_without_reordering_them() {
        let (bridge, rx) = Bridge::new();
        let pane = PaneId::new();
        let (first, _) = oneshot::channel();
        let (second, _) = oneshot::channel();
        bridge
            .send(GtkCommand::PaneSendKeys {
                pane,
                keys: "first".into(),
                ack: first,
            })
            .await
            .unwrap();
        bridge
            .send(GtkCommand::PaneSendKeys {
                pane,
                keys: "second".into(),
                ack: second,
            })
            .await
            .unwrap();
        let (ack, _) = oneshot::channel();
        bridge
            .send(GtkCommand::PaneReadScreen { pane, ack })
            .await
            .unwrap();
        assert!(matches!(
            rx.recv_control().await.unwrap(),
            GtkCommand::PaneReadScreen { .. }
        ));
        for expected in ["first", "second"] {
            assert!(
                matches!(rx.recv().await.unwrap(), GtkCommand::PaneSendKeys { keys, .. } if keys == expected)
            );
        }
        // Raw eval can mutate a page; it must never enter the query lane.
        let (ack, _) = oneshot::channel();
        bridge
            .send(GtkCommand::BrowserAction {
                surface: None,
                pane,
                op: BrowserOp::Eval {
                    source: "location.reload()".into(),
                },
                ack,
            })
            .await
            .unwrap();
        assert!(rx.control.try_recv().is_err());
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::BrowserAction {
                op: BrowserOp::Eval { .. },
                ..
            }
        ));
    }

    #[test]
    fn plain_alt_arrows_map_to_focus_directions() {
        use gtk::gdk::{Key, ModifierType};
        let alt = ModifierType::ALT_MASK;
        assert_eq!(
            FocusDir::from_plain_alt_key(Key::Back, alt),
            Some(FocusDir::Left)
        );
        assert_eq!(
            FocusDir::from_plain_alt_key(Key::Forward, alt),
            Some(FocusDir::Right)
        );
        assert_eq!(
            FocusDir::from_plain_alt_key(Key::Down, alt),
            Some(FocusDir::Down)
        );
        assert_eq!(FocusDir::from_plain_alt_key(Key::a, alt), None);
        assert_eq!(
            FocusDir::from_plain_alt_key(Key::Up, ModifierType::empty()),
            None
        );
        assert_eq!(
            FocusDir::from_plain_alt_key(Key::Up, alt | ModifierType::SHIFT_MASK),
            None
        );
    }
}
