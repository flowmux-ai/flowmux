// SPDX-License-Identifier: GPL-3.0-or-later
//! Terminal pane type + the shared per-pane callback bundle.
//!
//! `PaneTerminal` aliases the VTE-backed [`crate::ui::ghostty_pane::GhosttyPane`].
//! Spawn-time wiring lives in `workspace_view.rs`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use flowmux_core::{PaneId, PaneSurface, SplitDirection, SurfaceId, WorkspaceId};
use tokio::sync::oneshot;

use crate::ui::ghostty_pane::GhosttyPane;

/// The terminal pane type used throughout the GUI.
pub type PaneTerminal = GhosttyPane;

#[derive(Debug, Clone)]
pub enum TabDropCommand {
    OpenManagedAgent {
        payload: crate::ui::workspace_view::ManagedAgentDndPayload,
        dst_pane: PaneId,
        /// Target tab and whether to insert after it; None appends on a pane-body drop.
        tab_anchor: Option<(SurfaceId, bool)>,
    },
    MoveToPane {
        src_pane: PaneId,
        surface: SurfaceId,
        surface_model: Option<PaneSurface>,
        dst_pane: PaneId,
        target_index: usize,
    },
    SplitIntoPane {
        src_pane: PaneId,
        surface: SurfaceId,
        surface_model: Option<PaneSurface>,
        dst_pane: PaneId,
        direction: SplitDirection,
    },
    Reorder {
        pane: PaneId,
        surface: SurfaceId,
        target_index: usize,
    },
}

#[derive(Debug)]
pub struct ChildExit {
    pub pane: PaneId,
    pub surface: SurfaceId,
    pub status: i32,
    pub closing: bool,
    pub wrapper_pid: Option<i32>,
    pub command: String,
}

// Scope metadata is consumed only by the Linux backend.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct ChildSpawned {
    pub pane: PaneId,
    pub surface: SurfaceId,
    pub pid: i32,
    pub gate: flowmux_terminal::pty::SpawnGate,
}

/// Per-pane callbacks the surface backends invoke to drive the window
/// controller (focus, tab/pane menu actions, title changes, …). Shared by
/// the terminal and browser panes.
/// A chat tab's request to continue in a new conversation.
pub struct ChatRestart {
    pub pane: PaneId,
    pub history: flowmux_core::SurfaceId,
    pub agent: String,
    pub cwd: std::path::PathBuf,
    pub catalog: flowmux_daemon::chat_runtime::Catalog,
    pub settings: flowmux_daemon::chat_runtime::Settings,
    /// Messages still queued and the unsent draft, which carry over to the new conversation.
    pub carried: Carried,
    /// A copy of the chat's history to open instead of a new conversation.
    pub copy: Option<flowmux_core::SurfaceId>,
    /// Keep the chat's tab beside the new one.
    pub keep: bool,
}

/// What a chat replaced by a new conversation hands on: its queued messages, with their
/// settings and whether `flowmux chat send` queued them, and the unsent draft.
#[derive(Debug, Default)]
pub struct Carried {
    pub queue: Vec<(
        flowmux_daemon::chat_runtime::Message,
        flowmux_daemon::chat_runtime::Settings,
        bool,
    )>,
    pub draft: flowmux_daemon::chat_runtime::Message,
}

#[derive(Clone)]
pub struct PaneCallbacks {
    pub on_child_exited: Rc<RefCell<dyn FnMut(ChildExit)>>,
    pub on_child_spawned: Rc<RefCell<dyn FnMut(ChildSpawned)>>,
    pub on_terminal_lifecycle_changed: Rc<RefCell<dyn FnMut(SurfaceId)>>,
    pub on_focus: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// The embedded editor keeps ordinary keys inside Monaco and reports only
    /// plain Alt+arrow so the window can move focus through the pane tree.
    pub on_editor_focus_direction:
        Rc<RefCell<dyn FnMut(PaneId, flowmux_editor::EditorFocusDirection)>>,
    /// Terminal-body right-click menu 'Close Pane'.
    pub on_close_pane: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Open the current checkout diff inside this pane.
    pub on_open_diff_review: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Pane-header maximize/restore button.
    pub on_toggle_pane_zoom: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Right-click menu 'Split Right'.
    pub on_split_right: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Right-click menu 'Split Down'.
    pub on_split_down: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Pane-local surface tab activation.
    pub on_activate_surface: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// Pane-local new terminal tab.
    pub on_new_surface: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Pane-local new browser tab.
    pub chat_runtime: Option<tokio::runtime::Handle>,
    pub on_new_chat_surface: Rc<RefCell<dyn FnMut(PaneId)>>,
    pub on_chat_activity_changed: Rc<RefCell<dyn FnMut(PaneId)>>,
    pub on_chat_restart: Rc<RefCell<dyn FnMut(ChatRestart)>>,
    /// Opens a file a chat links to, at its zero-based line when the link names one.
    /// Opens a web link from a chat in Flowmux's browser: a browser pane of the workspace,
    /// else a new split beside the chat.
    pub on_chat_open_link: Rc<RefCell<dyn FnMut(PaneId, String)>>,
    pub on_chat_open_file: Rc<RefCell<dyn FnMut(PaneId, std::path::PathBuf, Option<u32>)>>,
    /// Lists the agents a chat's `@` mention can name, all but the chat itself.
    pub on_chat_peers: Rc<
        dyn Fn(
            SurfaceId,
        )
            -> Option<tokio::sync::oneshot::Receiver<Vec<crate::ui::chat_pane::ChatPeer>>>,
    >,
    /// Sends a message to a mentioned agent's tab.
    pub on_chat_send_to_peer:
        Rc<dyn Fn(SurfaceId, String) -> Option<tokio::sync::oneshot::Receiver<Result<(), String>>>>,
    /// Opens a chat of another agent beside this one with a draft carrying the conversation:
    /// agent, folder and draft.
    pub on_chat_hand_off: Rc<RefCell<dyn FnMut(PaneId, String, std::path::PathBuf, String)>>,
    /// Goes on with a chat's agent session in a terminal tab: agent, folder and session ID.
    pub on_chat_continue_in_terminal:
        Rc<RefCell<dyn FnMut(PaneId, String, std::path::PathBuf, String)>>,
    pub on_new_browser_surface: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Pane-local close tab.
    pub on_close_surface: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// Pane-local rename tab.
    pub on_rename_surface: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// Tab right-click "Show in folder" → open file manager at the
    /// terminal surface's current working directory. Only invoked from
    /// terminal tab popovers; browser tabs skip the menu entirely.
    pub on_show_surface_folder: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// Per-surface "Copy path" / "Copy URL" handler. The dispatcher
    /// reads the surface kind and copies cwd or URL accordingly, so
    /// the same callback is reused by both terminal and browser
    /// right-click menus.
    pub on_copy_surface_text: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    pub on_view_session_flow: Rc<RefCell<dyn FnMut(PaneId)>>,
    /// Adds text selected in a pane to a chat of the same workspace.
    pub on_add_to_chat: Rc<RefCell<dyn FnMut(PaneId, String)>>,
    pub on_fork_session:
        Rc<RefCell<dyn FnMut(PaneId, SurfaceId, flowmux_core::session_flow::SessionKey)>>,
    pub fork_session_key: Rc<dyn Fn(SurfaceId) -> Option<flowmux_core::session_flow::SessionKey>>,
    /// Terminal body/tab right-click "Copy session ID".
    pub on_copy_surface_session_id: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// A tab drag ended without landing on another tab drop target. The caller
    /// moves that live surface into a new top-level window and removes it from
    /// the source pane.
    pub on_tab_drag_to_new_window: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// Move a tab to the last position of the first pane of `dst_workspace`.
    /// Backs the right-click "Move" menu and drops onto a side-panel workspace.
    pub on_move_surface_to_workspace: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, WorkspaceId)>>,
    /// Split `dst_pane` in the given direction and move the dragged tab into the
    /// new sibling, preserving its live state. Backs dropping on the right /
    /// bottom region of a pane body.
    pub on_split_surface_into_pane:
        Rc<RefCell<dyn FnMut(PaneId, SurfaceId, Option<PaneSurface>, PaneId, SplitDirection)>>,
    pub on_return_surface_to_main_window: Rc<RefCell<dyn FnMut(PaneId, SurfaceId)>>,
    /// Dispatch a DnD mutation and return its controller acknowledgement.
    pub dispatch_tab_drop:
        Rc<dyn Fn(TabDropCommand) -> Option<oneshot::Receiver<Result<(), String>>>>,
    /// Snapshot of the current workspaces (id + display name) at call time, used
    /// to populate the right-click "Move" submenu so it reflects live state.
    pub list_workspaces: Rc<dyn Fn() -> Vec<(WorkspaceId, String)>>,
    /// The workspace a given pane currently lives in, queried synchronously so
    /// the "Move" submenu can exclude the tab's own workspace at click time.
    pub workspace_of_pane: Rc<dyn Fn(PaneId) -> Option<WorkspaceId>>,
    /// Query the pane's workspace location before handling local file actions.
    pub is_ssh_pane: Rc<dyn Fn(PaneId) -> bool>,
    /// Adds a file dropped on a pane showing a chat to that chat's message; false when the
    /// pane shows no chat.
    pub attach_file_to_chat: Rc<dyn Fn(PaneId, &std::path::Path) -> bool>,
    /// Shared across all surface tabs in one window for the duration of a drag.
    /// The source tab uses this to distinguish a true no-target drag from a
    /// rejected drop on a known tab (self/cross-pane/invalid payload).
    pub tab_drag_drop_seen: Rc<Cell<bool>>,
    /// Set once a same-window tab drop callback has started. This keeps a
    /// post-drop leave event from making the source treat the move as remote.
    pub tab_drag_drop_committed: Rc<Cell<bool>>,
    /// Last split preview shown while dragging a tab over a pane body. GTK can
    /// report the final drop as having no target near zone edges; in that case
    /// drag end commits the previewed split instead of tearing off.
    pub tab_drag_split_candidate: Rc<RefCell<Option<(PaneId, SplitDirection)>>>,
    /// The terminal reported that a surface changed its cwd (OSC 7). The
    /// controller refreshes the window title / VCS sidebar and records the
    /// cwd so a new tab in the pane inherits it.
    pub on_terminal_cwd_changed: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, PathBuf)>>,
    pub(crate) on_browser_feedback: crate::ui::browser_feedback::Callback,
    /// WebKit reported that a browser pane navigated to a new URL.
    pub on_browser_uri_changed: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, String)>>,
    /// WebKit reported that a browser pane's page title changed.
    pub on_browser_title_changed: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, String)>>,
    /// Names a chat tab, known by its history, after its conversation's first message.
    pub on_chat_titled: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, String)>>,
    /// The terminal reported an OSC 0/2 window title, often emitted by programs
    /// such as vi, claude, codex, or tmux inside the shell. Empty titles are
    /// ignored by the caller.
    pub on_terminal_title_changed: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, String)>>,
    /// The terminal grid changed. The VTE backend coalesces rapid repaint
    /// bursts before invoking this callback.
    pub on_terminal_contents_changed: Rc<RefCell<dyn FnMut(SurfaceId)>>,
    /// Return the current options so new surfaces use the latest settings.
    pub read_options: Rc<dyn Fn() -> flowmux_config::options::Options>,
    /// Whether the Agent Host still runs this execution, as last reported by it. `None` when
    /// a Host is there but cannot be asked.
    pub host_execution_alive: Rc<dyn Fn(flowmux_core::AgentViewBinding) -> Option<bool>>,
    /// Return the surface's current 0-based index within the same pane. Tab DnD
    /// uses PaneRegistry::surface_tabs to compute final_index from the source
    /// and target relative positions.
    pub position_of_surface_in_pane: Rc<dyn Fn(PaneId, SurfaceId) -> Option<usize>>,
    /// Resolve a point in the window root to the rendered pane under it and
    /// normalized coordinates inside that pane. macOS uses this when native
    /// WebViews prevent GDK from delivering a normal drop event.
    #[cfg(target_os = "macos")]
    pub pane_at_root_point: Rc<dyn Fn(&gtk::Widget, f64, f64) -> Option<(PaneId, f64, f64)>>,
    /// Resolve a point in the window root to a surface tab, including its
    /// current index and whether the point is on the tab's trailing half.
    #[cfg(target_os = "macos")]
    pub tab_at_root_point:
        Rc<dyn Fn(&gtk::Widget, f64, f64) -> Option<(PaneId, SurfaceId, usize, bool)>>,
    #[cfg(target_os = "macos")]
    pub tab_drag_preview: Rc<dyn Fn(PaneId, Option<(&gtk::Widget, f64, f64)>)>,
    /// Called when Ctrl+click selects a URL inside the terminal. The caller
    /// opens that URL in a new browser tab to the right of the source pane
    /// (GtkCommand::OpenUrlInBrowserTab). The URL arrives with trailing
    /// punctuation already trimmed.
    pub on_open_url: Rc<RefCell<dyn FnMut(PaneId, String)>>,
    /// Adopt the engine-created popup without replacing its browsing context.
    pub on_open_browser_popup:
        Rc<RefCell<dyn FnMut(PaneId, SurfaceId, super::browser_pane::BrowserPane)>>,
    /// Called when Ctrl+click selects a readable image path inside the
    /// terminal. The caller opens it in a dedicated image viewer window.
    pub on_open_image: Rc<RefCell<dyn FnMut(PaneId, PathBuf)>>,
    /// Called when Ctrl+click selects a readable source or text file, including Markdown.
    pub on_open_editor: Rc<RefCell<dyn FnMut(PaneId, PathBuf)>>,
    /// Called when Ctrl+Shift+click selects a Markdown path inside the terminal.
    /// The caller opens it in the Markdown viewer binary.
    pub on_open_markdown: Rc<RefCell<dyn FnMut(PaneId, PathBuf)>>,
}

#[cfg(test)]
impl PaneCallbacks {
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn noop_for_test() -> Self {
        Self {
            on_child_exited: Rc::new(RefCell::new(|_| {})),
            on_child_spawned: Rc::new(RefCell::new(|_| {})),
            on_terminal_lifecycle_changed: Rc::new(RefCell::new(|_| {})),
            on_focus: Rc::new(RefCell::new(|_| {})),
            on_editor_focus_direction: Rc::new(RefCell::new(|_, _| {})),
            on_close_pane: Rc::new(RefCell::new(|_| {})),
            on_open_diff_review: Rc::new(RefCell::new(|_| {})),
            on_toggle_pane_zoom: Rc::new(RefCell::new(|_| {})),
            on_split_right: Rc::new(RefCell::new(|_| {})),
            on_split_down: Rc::new(RefCell::new(|_| {})),
            on_activate_surface: Rc::new(RefCell::new(|_, _| {})),
            on_new_surface: Rc::new(RefCell::new(|_| {})),
            chat_runtime: None,
            on_new_chat_surface: Rc::new(RefCell::new(|_| {})),
            on_chat_activity_changed: Rc::new(RefCell::new(|_| {})),
            on_chat_restart: Rc::new(RefCell::new(|_| {})),
            on_chat_open_link: Rc::new(RefCell::new(|_, _| {})),
            on_chat_open_file: Rc::new(RefCell::new(|_, _, _| {})),
            on_chat_peers: Rc::new(|_| None),
            on_chat_send_to_peer: Rc::new(|_, _| None),
            on_chat_continue_in_terminal: Rc::new(RefCell::new(|_, _, _, _| {})),
            on_chat_hand_off: Rc::new(RefCell::new(|_, _, _, _| {})),
            on_new_browser_surface: Rc::new(RefCell::new(|_| {})),
            on_close_surface: Rc::new(RefCell::new(|_, _| {})),
            on_rename_surface: Rc::new(RefCell::new(|_, _| {})),
            on_show_surface_folder: Rc::new(RefCell::new(|_, _| {})),
            on_copy_surface_text: Rc::new(RefCell::new(|_, _| {})),
            on_view_session_flow: Rc::new(RefCell::new(|_| {})),
            on_add_to_chat: Rc::new(RefCell::new(|_, _| {})),
            on_fork_session: Rc::new(RefCell::new(|_, _, _| {})),
            fork_session_key: Rc::new(|_| None),
            on_copy_surface_session_id: Rc::new(RefCell::new(|_, _| {})),
            on_tab_drag_to_new_window: Rc::new(RefCell::new(|_, _| {})),
            on_move_surface_to_workspace: Rc::new(RefCell::new(|_, _, _| {})),
            on_split_surface_into_pane: Rc::new(RefCell::new(|_, _, _, _, _| {})),
            on_return_surface_to_main_window: Rc::new(RefCell::new(|_, _| {})),
            dispatch_tab_drop: Rc::new(|_| None),
            list_workspaces: Rc::new(Vec::new),
            workspace_of_pane: Rc::new(|_| None),
            is_ssh_pane: Rc::new(|_| false),
            attach_file_to_chat: Rc::new(|_, _| false),
            tab_drag_drop_seen: Rc::new(Cell::new(false)),
            tab_drag_drop_committed: Rc::new(Cell::new(false)),
            tab_drag_split_candidate: Rc::new(RefCell::new(None)),
            on_terminal_cwd_changed: Rc::new(RefCell::new(|_, _, _| {})),
            on_browser_feedback: Rc::new(RefCell::new(|_, _| {})),
            on_browser_uri_changed: Rc::new(RefCell::new(|_, _, _| {})),
            on_browser_title_changed: Rc::new(RefCell::new(|_, _, _| {})),
            on_chat_titled: Rc::new(RefCell::new(|_, _, _| {})),
            on_terminal_title_changed: Rc::new(RefCell::new(|_, _, _| {})),
            on_terminal_contents_changed: Rc::new(RefCell::new(|_| {})),
            read_options: Rc::new(flowmux_config::options::Options::default),
            host_execution_alive: Rc::new(|_| Some(false)),
            position_of_surface_in_pane: Rc::new(|_, _| None),
            #[cfg(target_os = "macos")]
            pane_at_root_point: Rc::new(|_, _, _| None),
            #[cfg(target_os = "macos")]
            tab_at_root_point: Rc::new(|_, _, _| None),
            #[cfg(target_os = "macos")]
            tab_drag_preview: Rc::new(|_, _| {}),
            on_open_url: Rc::new(RefCell::new(|_, _| {})),
            on_open_browser_popup: Rc::new(RefCell::new(|_, _, _| {})),
            on_open_image: Rc::new(RefCell::new(|_, _| {})),
            on_open_editor: Rc::new(RefCell::new(|_, _| {})),
            on_open_markdown: Rc::new(RefCell::new(|_, _| {})),
        }
    }
}
