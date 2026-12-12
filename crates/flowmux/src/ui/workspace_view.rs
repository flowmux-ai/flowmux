// SPDX-License-Identifier: GPL-3.0-or-later
//! Render a workspace's pane tree as recursive GTK widgets.
//!
//! A split node becomes `gtk::Paned`; a leaf pane becomes a framed
//! cmux-style pane with a surface tab bar and a stack of terminal or
//! browser panels.

use crate::theme::ResolvedTheme;
use crate::ui::browser_pane::BrowserPane;
use crate::ui::editor_pane::{EditorPane, EditorPaneAction};
use crate::ui::ghostty_pane::GhosttyPane;
use crate::ui::pane_terminal::{PaneCallbacks, PaneTerminal, TabDropCommand};
use adw::prelude::BreakpointBinExt;
use flowmux_config::keybindings::ActionId;
use flowmux_config::paths::is_flatpak_sandbox;
use flowmux_core::ssh::shell_quote;
use flowmux_core::{
    terminal_tab_title_for_cwd, EditorFileState, Pane, PaneContent, PaneId, PaneSurface,
    SplitDirection, Surface, SurfaceId, SurfaceKind, TerminalScrollback, Workspace, WorkspaceId,
};
use gtk::prelude::*;
use vte::prelude::TerminalExt;

#[cfg(all(test, target_os = "macos"))]
#[path = "tab_drag_smoke.rs"]
pub(crate) mod tab_drag_smoke;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

pub(crate) const TAB_DND_MIME: &str = "application/x-flowmux-tab";
pub(crate) const TAB_DND_PAYLOAD_MAX: usize = 64 * 1024;
const FILE_DND_PREFIX: &str = "flowmux-file|";
const AGENT_TAB_DND_PREFIX: &str = "flowmux-agent-tab:";
const MANAGED_AGENT_DND_PREFIX: &str = "flowmux-agent-v1:";
pub(crate) const MANAGED_AGENT_DND_MIME: &str = "application/x-flowmux-agent-instance";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedAgentDndPayload {
    pub version: u8,
    pub host: PathBuf,
    pub instance: flowmux_core::AgentInstanceId,
    pub epoch: uuid::Uuid,
    #[serde(skip)]
    pub(crate) source_tab: Option<(PaneId, SurfaceId)>,
}

impl ManagedAgentDndPayload {
    pub fn local(agent: &flowmux_ipc::agent_host::AgentInstance) -> Self {
        Self {
            version: 1,
            host: flowmux_config::paths::agent_host_socket(),
            instance: agent.instance,
            epoch: agent.epoch,
            source_tab: None,
        }
    }

    pub fn validate_local(&self) -> Result<(), String> {
        if self.version != 1 || self.host != flowmux_config::paths::agent_host_socket() {
            return Err("Agent belongs to a different Host or protocol version".into());
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn managed_agent_dnd_content_provider(
    payload: &ManagedAgentDndPayload,
) -> gtk::gdk::ContentProvider {
    let text = format!(
        "{MANAGED_AGENT_DND_PREFIX}{}",
        serde_json::to_string(payload).expect("agent identity serializes")
    );
    let bytes = gtk::glib::Bytes::from_owned(text.clone().into_bytes());
    gtk::gdk::ContentProvider::new_union(&[
        gtk::gdk::ContentProvider::for_bytes(MANAGED_AGENT_DND_MIME, &bytes),
        gtk::gdk::ContentProvider::for_value(&text.to_value()),
    ])
}

#[derive(Debug, Clone)]
pub(crate) struct TabDndPayload {
    pub src_pane: PaneId,
    pub src_surface: SurfaceId,
    pub surface: Option<PaneSurface>,
}

enum PaneDndPayload {
    Tab(Box<TabDndPayload>),
    AgentTab(Box<TabDndPayload>),
    ManagedAgent(ManagedAgentDndPayload),
    File(PathBuf),
}

impl PaneDndPayload {
    fn resolve_external_tab(self, external: bool) -> Self {
        let Self::Tab(tab) = &self else {
            return self;
        };
        let binding = tab
            .surface
            .as_ref()
            .filter(|surface| {
                external
                    && surface.id == tab.src_surface
                    && matches!(surface.kind, SurfaceKind::Terminal { .. })
            })
            .and_then(|surface| surface.agent_binding);
        let Some(binding) = binding else {
            return self;
        };
        Self::ManagedAgent(ManagedAgentDndPayload {
            version: 1,
            host: flowmux_config::paths::agent_host_socket(),
            instance: binding.instance,
            epoch: binding.epoch,
            source_tab: Some((tab.src_pane, tab.src_surface)),
        })
    }
}

pub(crate) fn tab_dnd_content_formats() -> gtk::gdk::ContentFormats {
    gtk::gdk::ContentFormats::builder()
        .add_mime_type(TAB_DND_MIME)
        .add_mime_type(MANAGED_AGENT_DND_MIME)
        .add_type(gtk::glib::types::Type::STRING)
        .build()
}

pub(crate) fn tab_dnd_formats_accept_payload(formats: &gtk::gdk::ContentFormats) -> bool {
    formats.contain_mime_type(TAB_DND_MIME)
        || formats.contain_mime_type(MANAGED_AGENT_DND_MIME)
        || formats.contains_type(gtk::glib::types::Type::STRING)
}

/// Tab drags only move. A copy drag, such as text from a chat, is not a tab whatever it carries.
pub(crate) fn tab_drop_accepts(drop: &gtk::gdk::Drop) -> bool {
    drop.actions().contains(gtk::gdk::DragAction::MOVE)
        && tab_dnd_formats_accept_payload(&drop.formats())
}

// Only an in-process source can reset the controller's drag state on begin.
pub(crate) fn external_tab_drop(drop: Option<gtk::gdk::Drop>) -> bool {
    drop.is_some_and(|drop| drop.drag().is_none())
}

fn tab_dnd_content_provider(payload: String) -> gtk::gdk::ContentProvider {
    let bytes = gtk::glib::Bytes::from_owned(payload.clone().into_bytes());
    let mime_provider = gtk::gdk::ContentProvider::for_bytes(TAB_DND_MIME, &bytes);
    let value_provider = gtk::gdk::ContentProvider::for_value(&payload.to_value());
    gtk::gdk::ContentProvider::new_union(&[mime_provider, value_provider])
}

pub(crate) fn agent_tab_dnd_content_provider(
    pane: PaneId,
    surface: SurfaceId,
) -> gtk::gdk::ContentProvider {
    // Resolve the live tab at drop time; a sidebar row must not copy a PTY.
    tab_dnd_content_provider(format!("{AGENT_TAB_DND_PREFIX}{pane}|{surface}"))
}

pub(crate) fn prepare_agent_tab_drag(
    source: &gtk::DragSource,
    widget: &impl IsA<gtk::Widget>,
    drop_state: (Rc<Cell<bool>>, Rc<Cell<bool>>),
) {
    let widget = widget.as_ref().downgrade();
    let suspended = Rc::new(RefCell::new(None));
    let cancel_keys = Rc::new(RefCell::new(Vec::<gtk::EventControllerLegacy>::new()));
    let for_begin = suspended.clone();
    let keys_for_begin = cancel_keys.clone();
    source.connect_drag_begin(move |source, drag| {
        drop_state.0.set(false);
        drop_state.1.set(false);
        for_begin.borrow_mut().take();
        if let Some(window) = widget
            .upgrade()
            .and_then(|w| w.root())
            .and_downcast::<gtk::Window>()
        {
            // Drag events can cross native surfaces before reaching the window.
            let icon = gtk::DragIcon::for_drag(drag);
            for target in [window.clone().upcast::<gtk::Widget>(), icon.upcast()] {
                let key = gtk::EventControllerLegacy::new();
                key.set_propagation_phase(gtk::PropagationPhase::Capture);
                key.set_propagation_limit(gtk::PropagationLimit::None);
                let source = source.downgrade();
                key.connect_event(move |_, event| {
                    if event.event_type() == gtk::gdk::EventType::KeyPress
                        && event
                            .downcast_ref::<gtk::gdk::KeyEvent>()
                            .is_some_and(|key| key.keyval() == gtk::gdk::Key::Escape)
                    {
                        if let Some(drag) = source.upgrade().and_then(|source| source.drag()) {
                            // Cancel the backend grab as well as the GTK source.
                            drag.emit_by_name::<()>(
                                "cancel",
                                &[&gtk::gdk::DragCancelReason::UserCancelled],
                            );
                            return gtk::glib::Propagation::Stop;
                        }
                    }
                    gtk::glib::Propagation::Proceed
                });
                target.add_controller(key.clone());
                keys_for_begin.borrow_mut().push(key);
            }
            *for_begin.borrow_mut() =
                Some(crate::ui::browser_pane::suspend_native_browser_views_for_window(&window));
        }
    });
    let for_end = suspended.clone();
    let keys_for_end = cancel_keys.clone();
    source.connect_drag_end(move |_, _, _| {
        for key in keys_for_end.borrow_mut().drain(..) {
            if let Some(widget) = key.widget() {
                widget.remove_controller(&key);
            }
        }
        for_end.borrow_mut().take();
    });
    source.connect_drag_cancel(move |_, _, _| {
        for key in cancel_keys.borrow_mut().drain(..) {
            if let Some(widget) = key.widget() {
                widget.remove_controller(&key);
            }
        }
        suspended.borrow_mut().take();
        false
    });
}

pub(crate) fn file_dnd_content_provider(path: &Path) -> Option<gtk::gdk::ContentProvider> {
    if !path.is_file()
        || crate::ui::file_browser::file_open_target(path)
            != crate::ui::file_browser::FileOpenTarget::Editor
    {
        return None;
    }
    serde_json::to_string(path)
        .ok()
        .map(|path| tab_dnd_content_provider(format!("{FILE_DND_PREFIX}{path}")))
}

pub(crate) async fn read_tab_dnd_payload_from_drop(
    drop: &gtk::gdk::Drop,
) -> Result<TabDndPayload, String> {
    let payload = read_tab_dnd_payload_text(drop).await?;
    parse_tab_dnd_payload(&payload).map_err(|error| format!("payload invalid: {error}"))
}

async fn read_tab_dnd_payload_text(drop: &gtk::gdk::Drop) -> Result<String, String> {
    let mut mime_error = None;
    if drop.formats().contain_mime_type(TAB_DND_MIME) {
        match drop
            .read_future(&[TAB_DND_MIME], gtk::glib::Priority::default())
            .await
        {
            Ok((stream, mime_type)) if mime_type.as_str() == TAB_DND_MIME => {
                let bytes = stream
                    .read_bytes_future(TAB_DND_PAYLOAD_MAX, gtk::glib::Priority::default())
                    .await
                    .map_err(|error| format!("failed to read MIME payload bytes: {error}"))?;
                return std::str::from_utf8(bytes.as_ref())
                    .map(str::to_string)
                    .map_err(|error| format!("MIME payload was not UTF-8: {error}"));
            }
            Ok((_stream, mime_type)) => {
                mime_error = Some(format!("unexpected MIME payload type: {mime_type}"));
            }
            Err(error) => {
                mime_error = Some(format!("failed to read MIME payload: {error}"));
            }
        }
    }

    if drop.formats().contains_type(gtk::glib::types::Type::STRING) {
        let value = drop
            .read_value_future(
                gtk::glib::types::Type::STRING,
                gtk::glib::Priority::default(),
            )
            .await
            .map_err(|error| format!("failed to read String payload: {error}"))?;
        return value
            .get::<String>()
            .map_err(|error| format!("String payload was not a string: {error}"));
    }

    Err(mime_error.unwrap_or_else(|| "drop had no tab payload format".to_string()))
}

fn tab_dnd_payload_string(pane: PaneId, surface: SurfaceId, surface_model: &PaneSurface) -> String {
    match serde_json::to_string(surface_model) {
        Ok(surface_json) => format!("{pane}|{surface}|{surface_json}"),
        Err(error) => {
            tracing::warn!(%surface, %error, "tab drag: failed to serialize surface model");
            format!("{pane}|{surface}")
        }
    }
}

/// Return the leaf pane id when the workspace is "solo" — the first
/// (rendered) surface's root is a single leaf holding a single tab.
/// Used to suppress the focus border in a trivial 1-pane/1-tab
/// workspace. `build_workspace_widget` already only renders
/// `ws.surfaces.first()`, so we mirror that scope here.
pub fn solo_workspace_pane(ws: &Workspace) -> Option<PaneId> {
    match &ws.surfaces.first()?.root_pane {
        Pane::Leaf { id, content } if content.surface_count() == 1 => Some(*id),
        _ => None,
    }
}

/// A pane tool-row button bound to a keyboard action. `base` is the
/// description shown before the shortcut suffix; it changes for the zoom
/// button (Maximize ↔ Restore) so it is stored here rather than derived.
struct PaneToolButton {
    action: ActionId,
    base: &'static str,
    button: gtk::Button,
}

impl PaneToolButton {
    fn apply_tooltip(&self, accel_labels: &[String]) {
        self.button
            .set_tooltip_text(Some(&crate::keybindings::tooltip_with_accels(
                self.base,
                accel_labels,
            )));
    }
}

struct DeferredPanel {
    surface: PaneSurface,
    callbacks: PaneCallbacks,
    theme: Arc<ResolvedTheme>,
}

#[derive(Default)]
pub struct PaneRegistry {
    pub(crate) session_flow_forkable:
        std::collections::HashMap<SurfaceId, flowmux_core::session_flow::SessionKey>,
    deferred: HashMap<SurfaceId, DeferredPanel>,
    pub ssh: HashMap<WorkspaceId, Rc<RefCell<super::window::ssh::SshRuntime>>>,
    /// Surfaces whose panel could not be built during a full workspace
    /// render and show a placeholder instead. The rerender fallback consults
    /// this rather than guessing from the surface kind which widget must
    /// exist. Cleared when the surface is detached or the pane forgotten.
    pub surface_errors: HashMap<SurfaceId, String>,
    pub terminals: HashMap<SurfaceId, PaneTerminal>,
    pub browsers: HashMap<SurfaceId, BrowserPane>,
    pub editors: HashMap<SurfaceId, EditorPane>,
    pub(crate) chats: HashMap<SurfaceId, super::chat_pane::ChatPane>,
    pending_chat_reuse: HashMap<SurfaceId, super::chat_pane::ChatPane>,
    active_terminal_by_pane: HashMap<PaneId, SurfaceId>,
    active_browser_by_pane: HashMap<PaneId, SurfaceId>,
    active_editor_by_pane: HashMap<PaneId, SurfaceId>,
    pane_frames: HashMap<PaneId, gtk::Widget>,
    surface_stacks: HashMap<PaneId, gtk::Stack>,
    pub surface_tabs: HashMap<PaneId, Vec<(SurfaceId, gtk::Widget)>>,
    /// Tab-bar `gtk::Box` so incremental tab additions can `append`
    /// into the same row instead of rebuilding the whole pane.
    pane_tab_containers: HashMap<PaneId, gtk::Box>,
    #[cfg(target_os = "macos")]
    pane_drop_previews: HashMap<PaneId, (gtk::DrawingArea, Rc<Cell<PaneDropZone>>)>,
    /// Per-pane tool-row buttons (maximize / split / add tab / add browser
    /// tab) that mirror a keyboard action, so their tooltips can be refreshed
    /// whenever the shortcut set changes.
    pane_tool_buttons: HashMap<PaneId, Vec<PaneToolButton>>,
    pane_zoom_badges: HashMap<PaneId, gtk::Label>,
    surface_tab_labels: HashMap<SurfaceId, gtk::Label>,
    pane_workspace: HashMap<PaneId, WorkspaceId>,
    pub(crate) surface_workspace: HashMap<SurfaceId, WorkspaceId>,
    /// PaneId of a Pane::Split node -> the `gtk::Paned` widget representing it.
    /// On exit, compute the ratio from paned.position()/width/height, persist it
    /// in the store, and restore the same ratio on next launch.
    split_paneds: HashMap<PaneId, gtk::Paned>,
    split_workspace: HashMap<PaneId, WorkspaceId>,
    /// Live editors detached ahead of a workspace rerender, waiting to be
    /// re-adopted by the rebuilt tree (see `detach_workspace_editors`).
    pending_editor_reuse: HashMap<SurfaceId, EditorPane>,
    pending_terminal_reuse: HashMap<SurfaceId, PaneTerminal>,
    pub(crate) pending_agent_takeovers:
        HashMap<SurfaceId, super::agent_connection::AgentViewTakeover>,
    // macOS canonical PTYs truncate long resume commands typed after spawn.
    #[cfg(target_os = "macos")]
    pub(crate) pending_terminal_commands: HashMap<SurfaceId, String>,
    pub(crate) pending_browser_reuse: HashMap<SurfaceId, BrowserPane>,
    pub(crate) pending_browser_popups: HashMap<SurfaceId, BrowserPane>,
    /// Focus controller per surface, so re-adoption can swap in a
    /// controller bound to the new pane frame.
    surface_focus_controllers: HashMap<SurfaceId, gtk::EventControllerFocus>,
}

impl PaneRegistry {
    pub fn update_deferred_theme(&mut self, theme: &Arc<ResolvedTheme>) {
        for panel in self.deferred.values_mut() {
            panel.theme = theme.clone();
        }
    }

    pub fn pane_for_surface(&self, surface: SurfaceId) -> Option<PaneId> {
        self.surface_tabs.iter().find_map(|(pane, tabs)| {
            tabs.iter()
                .any(|(candidate, _)| *candidate == surface)
                .then_some(*pane)
        })
    }

    pub fn active_terminal(&self, pane: PaneId) -> Option<&PaneTerminal> {
        self.active_terminal_by_pane
            .get(&pane)
            .and_then(|surface| self.terminals.get(surface))
    }

    pub fn active_browser(&self, pane: PaneId) -> Option<&BrowserPane> {
        self.active_browser_by_pane
            .get(&pane)
            .and_then(|surface| self.browsers.get(surface))
    }

    pub fn active_editor(&self, pane: PaneId) -> Option<&EditorPane> {
        self.active_editor_by_pane
            .get(&pane)
            .and_then(|surface| self.editors.get(surface))
    }

    pub(crate) fn active_chat(&self, pane: PaneId) -> Option<&super::chat_pane::ChatPane> {
        self.chats.get(&self.active_surface(pane)?)
    }

    pub fn active_deferred_surface(&self, pane: PaneId) -> Option<&PaneSurface> {
        self.deferred
            .get(&self.active_surface(pane)?)
            .map(|panel| &panel.surface)
    }

    pub fn pane_frame(&self, pane: PaneId) -> Option<gtk::Widget> {
        self.pane_frames.get(&pane).cloned()
    }

    /// Re-apply the shortcut suffix on every pane tool-row tooltip from the
    /// accelerators currently installed on the application. Call after
    /// `install_accels` so options-dialog shortcut edits show up immediately.
    pub fn refresh_pane_tool_tooltips(&self) {
        self.refresh_pane_tool_tooltips_with(crate::keybindings::action_accel_labels);
    }

    fn refresh_pane_tool_tooltips_with(&self, accel_labels: impl Fn(ActionId) -> Vec<String>) {
        for tool in self.pane_tool_buttons.values().flatten() {
            tool.apply_tooltip(&accel_labels(tool.action));
        }
    }

    fn register_pane_tool_button(
        &mut self,
        pane: PaneId,
        action: ActionId,
        base: &'static str,
        button: gtk::Button,
    ) {
        let tool = PaneToolButton {
            action,
            base,
            button,
        };
        tool.apply_tooltip(&crate::keybindings::action_accel_labels(action));
        self.pane_tool_buttons.entry(pane).or_default().push(tool);
    }

    pub fn set_pane_zoomed(&mut self, pane: PaneId, zoomed: bool) {
        let Some(frame) = self.pane_frames.get(&pane) else {
            return;
        };
        if let Some(tool) = self.pane_tool_buttons.get_mut(&pane).and_then(|tools| {
            tools
                .iter_mut()
                .find(|t| t.action == ActionId::TogglePaneZoom)
        }) {
            if zoomed {
                tool.button.set_icon_name("view-restore-symbolic");
                tool.base = "Restore pane";
            } else {
                tool.button.set_icon_name("view-fullscreen-symbolic");
                tool.base = "Maximize pane";
            }
            tool.apply_tooltip(&crate::keybindings::action_accel_labels(tool.action));
        }
        if zoomed {
            frame.add_css_class("flowmux-pane-zoomed");
            if self.pane_zoom_badges.contains_key(&pane) {
                return;
            }
            let Some(tabs) = self.pane_tab_containers.get(&pane) else {
                return;
            };
            let badge = gtk::Label::new(Some("Zoomed"));
            badge.add_css_class("flowmux-pane-zoom-badge");
            badge.set_tooltip_text(Some("This pane is temporarily maximized"));
            tabs.append(&badge);
            self.pane_zoom_badges.insert(pane, badge);
        } else {
            frame.remove_css_class("flowmux-pane-zoomed");
            if let Some(badge) = self.pane_zoom_badges.remove(&pane) {
                badge.unparent();
            }
        }
    }

    pub fn mark_focused_pane(&self, focused: PaneId) {
        if !self.pane_frames.contains_key(&focused) {
            return;
        }
        for (pane, frame) in &self.pane_frames {
            if *pane == focused {
                if !frame.has_css_class("focused") {
                    frame.add_css_class("focused");
                }
            } else {
                frame.remove_css_class("focused");
            }
        }
    }

    /// Mirror unread notification ownership onto pane frames. The theme uses
    /// the same top-edge focus treatment for this class, so no second renderer
    /// or notification-specific color path is needed.
    pub fn set_notification_panes(&self, panes: &HashSet<PaneId>) {
        for (pane, frame) in &self.pane_frames {
            if panes.contains(pane) {
                frame.add_css_class("flowmux-notification");
            } else {
                frame.remove_css_class("flowmux-notification");
            }
        }
    }

    /// Workspace id containing each `pane`. Used by focus_in_direction to keep
    /// Alt+arrow movement inside the same workspace. Inactive workspaces can
    /// overlap at the same GtkStack coordinates, so this prevents focus from
    /// leaking to another workspace when compute_bounds is misleading.
    pub fn workspace_of_pane(&self, pane: PaneId) -> Option<WorkspaceId> {
        self.pane_workspace.get(&pane).copied()
    }

    /// Return all pane ids belonging to `workspace` for focus_in_direction
    /// candidate filtering.
    pub fn pane_ids_in_workspace(
        &self,
        workspace: WorkspaceId,
    ) -> impl Iterator<Item = PaneId> + '_ {
        self.pane_workspace
            .iter()
            .filter_map(move |(pane, ws)| (*ws == workspace).then_some(*pane))
    }

    pub fn surface_ids_in_workspace(&self, workspace: WorkspaceId) -> Vec<SurfaceId> {
        self.surface_workspace
            .iter()
            .filter_map(|(surface, owner)| (*owner == workspace).then_some(*surface))
            .collect()
    }

    /// During stack transitions the outgoing tab is still mapped. Only the selected
    /// child can take input. An embedded Code Review has no surface name.
    pub fn visible_surface(&self, pane: PaneId) -> Option<SurfaceId> {
        self.surface_stacks
            .get(&pane)?
            .visible_child_name()?
            .parse()
            .ok()
    }

    pub fn active_surface(&self, pane: PaneId) -> Option<SurfaceId> {
        self.active_terminal_by_pane
            .get(&pane)
            .or_else(|| self.active_browser_by_pane.get(&pane))
            .or_else(|| self.active_editor_by_pane.get(&pane))
            .copied()
            .or_else(|| {
                let id = self.visible_surface(pane)?;
                self.chats.contains_key(&id).then_some(id)
            })
    }

    pub fn is_ssh_pane(&self, pane: PaneId) -> bool {
        self.workspace_of_pane(pane)
            .is_some_and(|workspace| self.ssh.contains_key(&workspace))
    }

    pub fn current_dir_for_pane(&self, pane: PaneId) -> Option<std::path::PathBuf> {
        if self.is_ssh_pane(pane) {
            return None;
        }
        if let Some(surface) = self.active_terminal_by_pane.get(&pane) {
            if let Some(dir) = self
                .terminals
                .get(surface)
                .and_then(|term| term.current_dir())
            {
                return Some(dir);
            }
        }

        self.surface_tabs.get(&pane).and_then(|tabs| {
            tabs.iter().find_map(|(surface, _)| {
                self.terminals
                    .get(surface)
                    .and_then(|term| term.current_dir())
            })
        })
    }

    pub fn next_surface(&self, pane: PaneId) -> Option<SurfaceId> {
        self.adjacent_surface(pane, 1)
    }

    pub fn previous_surface(&self, pane: PaneId) -> Option<SurfaceId> {
        self.adjacent_surface(pane, -1)
    }

    fn adjacent_surface(&self, pane: PaneId, offset: isize) -> Option<SurfaceId> {
        let tabs = self.surface_tabs.get(&pane)?;
        if tabs.len() < 2 {
            return None;
        }
        let active = self.active_surface(pane);
        let active_idx = active
            .and_then(|active| tabs.iter().position(|(id, _)| *id == active))
            .unwrap_or(0);
        let len = tabs.len() as isize;
        let next_idx = (active_idx as isize + offset).rem_euclid(len) as usize;
        Some(tabs[next_idx].0)
    }

    pub fn terminal_cwds(&self) -> Vec<(PaneId, SurfaceId, std::path::PathBuf)> {
        self.terminals
            .iter()
            .filter_map(|(surface, terminal)| {
                terminal
                    .poll_cwd_if_changed()
                    .map(|cwd| (terminal.id(), *surface, cwd))
            })
            .collect()
    }

    pub fn editor_session_snapshots(
        &self,
    ) -> Vec<(PaneId, SurfaceId, flowmux_core::EditorSessionState)> {
        self.editors
            .iter()
            .map(|(surface, editor)| (editor.pane_id(), *surface, editor.session_state()))
            .collect()
    }

    pub fn terminal_cwd_poll_inputs(
        &self,
    ) -> Vec<(PaneId, SurfaceId, Option<std::path::PathBuf>, Option<i32>)> {
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Vec::new()
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.terminals
                .iter()
                .filter(|(_, terminal)| {
                    !terminal.is_ssh && terminal.announced_current_dir().is_none()
                })
                .map(|(surface, terminal)| {
                    let root = terminal
                        .process_root()
                        .and_then(|pid| i32::try_from(pid).ok());
                    (terminal.id(), *surface, None, root)
                })
                .collect()
        }
    }

    pub fn apply_terminal_cwd_poll_results(
        &self,
        results: Vec<(PaneId, SurfaceId, Option<std::path::PathBuf>)>,
    ) -> Vec<(PaneId, SurfaceId, std::path::PathBuf)> {
        results
            .into_iter()
            .filter_map(|(pane, surface, cwd)| {
                let terminal = self.terminals.get(&surface)?;
                (terminal.id() == pane)
                    .then(|| terminal.record_polled_cwd(cwd))
                    .flatten()
                    .map(|cwd| (pane, surface, cwd))
            })
            .collect()
    }

    /// (surface, shell child PID) for every live terminal. The PID is the
    /// pty-tee/shell wrapper spawned for the pane; the agent process (if any)
    /// is a descendant. Feeds the Agent Bar's process-truth detection sweep.
    pub fn terminal_agent_pids(&self) -> Vec<(SurfaceId, u32)> {
        self.terminals
            .iter()
            .filter_map(|(surface, terminal)| {
                if terminal.is_ssh {
                    return None;
                }
                Some((*surface, terminal.process_root()?))
            })
            .collect()
    }

    pub fn set_surface_title(&self, surface: SurfaceId, title: &str) {
        if let Some(label) = self.surface_tab_labels.get(&surface) {
            label.set_text(title);
            label.set_tooltip_text(Some(title));
        }
    }

    pub fn set_surface_tab_icon(&self, surface: SurfaceId, icon_name: &str) {
        // The tab icon is the label's preceding sibling (see `surface_tab`).
        if let Some(icon) = self
            .surface_tab_labels
            .get(&surface)
            .and_then(|label| label.prev_sibling())
            .and_downcast::<gtk::Image>()
        {
            if icon.icon_name().as_deref() != Some(icon_name) {
                icon.set_icon_name(Some(icon_name));
            }
        }
    }

    pub fn surface_title_text(&self, surface: SurfaceId) -> Option<String> {
        self.surface_tab_labels
            .get(&surface)
            .map(|label| label.text().to_string())
    }

    /// Detach this workspace's live editor widgets ahead of a full rerender so
    /// [`Self::clear_workspace`] does not destroy them: destroying a dirty
    /// editor would demote its unsaved buffer to a crash-recovery prompt. The
    /// rebuilt tree re-adopts them via [`Self::take_reusable_editor`]; anything
    /// left over must be released with
    /// [`Self::discard_unused_detached_surfaces`].
    pub fn detach_workspace_editors(&mut self, workspace: WorkspaceId) {
        let surfaces: Vec<SurfaceId> = self
            .surface_workspace
            .iter()
            .filter_map(|(surface, owner)| (*owner == workspace).then_some(*surface))
            .collect();
        for surface in surfaces {
            let Some(editor) = self.editors.remove(&surface) else {
                continue;
            };
            self.remove_surface_focus_controller(surface);
            if let Some(parent) = editor.root.parent() {
                if let Some(stack) = parent.downcast_ref::<gtk::Stack>() {
                    stack.remove(&editor.root);
                } else {
                    editor.root.unparent();
                }
            }
            self.pending_editor_reuse.insert(surface, editor);
        }
    }

    pub fn take_reusable_editor(&mut self, surface: SurfaceId) -> Option<EditorPane> {
        self.pending_editor_reuse.remove(&surface)
    }

    pub fn set_surface_focus_controller(
        &mut self,
        surface: SurfaceId,
        controller: gtk::EventControllerFocus,
    ) {
        self.remove_surface_focus_controller(surface);
        self.surface_focus_controllers.insert(surface, controller);
    }

    fn remove_surface_focus_controller(&mut self, surface: SurfaceId) {
        if let Some(controller) = self.surface_focus_controllers.remove(&surface) {
            if let Some(widget) = controller.widget() {
                widget.remove_controller(&controller);
            }
        }
    }

    /// SSH channels keep their generation-aware reuse path. Remaining local
    /// terminals and browsers retain their live sessions during layout repair.
    pub fn detach_workspace_surfaces(&mut self, workspace: WorkspaceId) {
        self.detach_workspace_editors(workspace);
        let surfaces: Vec<_> = self
            .surface_workspace
            .iter()
            .filter_map(|(surface, owner)| (*owner == workspace).then_some(*surface))
            .collect();
        for surface in surfaces {
            let handle = if self
                .terminals
                .get(&surface)
                .is_some_and(|terminal| !terminal.is_ssh)
            {
                MovingHandle::Terminal(self.terminals.remove(&surface).unwrap())
            } else if let Some(browser) = self.browsers.remove(&surface) {
                MovingHandle::Browser(browser)
            } else if let Some(chat) = self.chats.remove(&surface) {
                MovingHandle::Chat(chat)
            } else {
                continue;
            };
            let content = match &handle {
                MovingHandle::Terminal(terminal) => terminal.root_widget(),
                MovingHandle::Browser(browser) => browser.root.clone().upcast(),
                MovingHandle::Editor(_) => unreachable!(),
                MovingHandle::Chat(chat) => chat.root.clone().upcast(),
            };
            self.remove_surface_focus_controller(surface);
            if let Some(parent) = content.parent() {
                if let Some(stack) = parent.downcast_ref::<gtk::Stack>() {
                    stack.remove(&content);
                } else {
                    content.unparent();
                }
            }
            self.stash_moving_surface_for_rerender(MovingSurface {
                surface,
                content,
                handle,
            });
        }
    }

    /// Close detached sessions the rebuilt tree did not re-adopt (their
    /// surfaces no longer exist in the workspace).
    pub fn discard_unused_detached_surfaces(&mut self) {
        self.pending_chat_reuse.clear();
        for (_, terminal) in self.pending_terminal_reuse.drain() {
            terminal.close_pty();
        }
        for (_, browser) in self.pending_browser_reuse.drain() {
            browser.prepare_for_close();
        }
        for (surface, editor) in self.pending_editor_reuse.drain() {
            if let Some(controller) = self.surface_focus_controllers.remove(&surface) {
                editor.root.remove_controller(&controller);
            }
            editor.prepare_for_close();
        }
    }

    pub fn clear_workspace(&mut self, workspace: WorkspaceId) {
        let panes: Vec<PaneId> = self
            .pane_workspace
            .iter()
            .filter_map(|(pane, owner)| (*owner == workspace).then_some(*pane))
            .collect();
        for pane in panes {
            self.active_terminal_by_pane.remove(&pane);
            self.active_browser_by_pane.remove(&pane);
            self.active_editor_by_pane.remove(&pane);
            self.pane_frames.remove(&pane);
            #[cfg(target_os = "macos")]
            self.pane_drop_previews.remove(&pane);
            self.surface_stacks.remove(&pane);
            self.surface_tabs.remove(&pane);
            self.pane_tab_containers.remove(&pane);
            self.pane_tool_buttons.remove(&pane);
            self.pane_zoom_badges.remove(&pane);
            self.pane_workspace.remove(&pane);
        }

        let split_ids: Vec<PaneId> = self
            .split_workspace
            .iter()
            .filter_map(|(split, owner)| (*owner == workspace).then_some(*split))
            .collect();
        for split in split_ids {
            self.split_paneds.remove(&split);
            self.split_workspace.remove(&split);
        }

        let surfaces: Vec<SurfaceId> = self
            .surface_workspace
            .iter()
            .filter_map(|(surface, owner)| (*owner == workspace).then_some(*surface))
            .collect();
        for surface in surfaces {
            self.chats.remove(&surface);
            if let Some(terminal) = self.terminals.remove(&surface) {
                terminal.close_pty();
            }
            if let Some(browser) = self.browsers.remove(&surface) {
                browser.prepare_for_close();
            }
            if let Some(editor) = self.editors.remove(&surface) {
                self.remove_surface_focus_controller(surface);
                editor.prepare_for_close();
            } else {
                self.surface_focus_controllers.remove(&surface);
            }
            self.surface_tab_labels.remove(&surface);
            self.surface_workspace.remove(&surface);
            self.deferred.remove(&surface);
            self.surface_errors.remove(&surface);
        }
    }

    /// Reorder the tab bar after the store commits the move. Targets beyond the
    /// last tab clamp to the end; moving to the current position is a no-op.
    pub fn reorder_surface_widget(
        &mut self,
        pane: PaneId,
        surface: SurfaceId,
        target_index: usize,
    ) {
        let Some(tabs) = self.surface_tabs.get_mut(&pane) else {
            return;
        };
        let Some(current) = tabs.iter().position(|(id, _)| *id == surface) else {
            return;
        };
        let len = tabs.len();
        if len == 0 {
            return;
        }
        let new_index = target_index.min(len - 1);
        if current == new_index {
            return;
        }
        let entry = tabs.remove(current);
        tabs.insert(new_index, entry);
        let order: Vec<gtk::Widget> = tabs.iter().map(|(_, w)| w.clone()).collect();
        if let Some(container) = self.pane_tab_containers.get(&pane).cloned() {
            // Move only tabs; badges and other header children keep their parents.
            let mut previous = None;
            for w in &order {
                container.reorder_child_after(w, previous);
                previous = Some(w);
            }
        }
    }

    /// Return current (split_id, ratio) pairs for all registered split paned
    /// widgets. Ratio is paned.position() / total length. Skip unrealized paned
    /// widgets or those with zero width/height because their ratio is meaningless.
    pub fn split_ratios(&self) -> Vec<(PaneId, f32)> {
        let mut out = Vec::new();
        for (split_id, paned) in &self.split_paneds {
            let total = match paned.orientation() {
                gtk::Orientation::Horizontal => paned.width(),
                _ => paned.height(),
            };
            if total <= 0 {
                continue;
            }
            let pos = paned.position();
            if pos <= 0 {
                continue;
            }
            let ratio = (pos as f32) / (total as f32);
            out.push((*split_id, ratio));
        }
        out
    }

    /// Apply a split ratio to a registered `gtk::Paned` immediately or once
    /// the widget has a meaningful size.
    pub fn apply_split_ratio(&self, split_id: PaneId, ratio: f32) -> bool {
        let Some(paned) = self.split_paneds.get(&split_id) else {
            return false;
        };
        let direction = if paned.orientation() == gtk::Orientation::Horizontal {
            SplitDirection::Vertical
        } else {
            SplitDirection::Horizontal
        };
        apply_ratio_when_sized(paned, direction.clamp_ratio(ratio));
        true
    }

    /// Register or replace a split widget and its workspace mapping.
    pub fn register_split(&mut self, split_id: PaneId, workspace: WorkspaceId, paned: gtk::Paned) {
        self.split_paneds.insert(split_id, paned);
        self.split_workspace.insert(split_id, workspace);
    }

    pub fn has_surface(&self, pane: PaneId, surface: SurfaceId) -> bool {
        self.surface_stacks
            .get(&pane)
            .and_then(|stack| stack.child_by_name(&surface.to_string()))
            .is_some()
    }

    pub fn activate_surface(&mut self, pane: PaneId, surface: SurfaceId) -> bool {
        if !self.has_surface(pane, surface) {
            return false;
        }
        self.surface_stacks[&pane].set_visible_child_name(&surface.to_string());
        if self.terminals.contains_key(&surface) {
            self.active_terminal_by_pane.insert(pane, surface);
            self.active_browser_by_pane.remove(&pane);
            self.active_editor_by_pane.remove(&pane);
        } else if self.browsers.contains_key(&surface)
            || self
                .deferred
                .get(&surface)
                .is_some_and(|panel| matches!(panel.surface.kind, SurfaceKind::Browser { .. }))
        {
            self.active_browser_by_pane.insert(pane, surface);
            self.active_terminal_by_pane.remove(&pane);
            self.active_editor_by_pane.remove(&pane);
        } else if self.editors.contains_key(&surface)
            || self
                .deferred
                .get(&surface)
                .is_some_and(|panel| matches!(panel.surface.kind, SurfaceKind::Editor { .. }))
        {
            self.active_editor_by_pane.insert(pane, surface);
            self.active_terminal_by_pane.remove(&pane);
            self.active_browser_by_pane.remove(&pane);
        } else if self.chats.contains_key(&surface) {
            self.active_terminal_by_pane.remove(&pane);
            self.active_browser_by_pane.remove(&pane);
            self.active_editor_by_pane.remove(&pane);
        }
        if let Some(tabs) = self.surface_tabs.get(&pane) {
            for (id, tab) in tabs {
                if *id == surface {
                    tab.add_css_class("active");
                    tab.add_tick_callback(|tab, _| {
                        if !tab.has_css_class("active") {
                            return gtk::glib::ControlFlow::Break;
                        }
                        if let Some(scroll) = tab
                            .ancestor(gtk::ScrolledWindow::static_type())
                            .and_downcast::<gtk::ScrolledWindow>()
                        {
                            if tab.width() == 0 || scroll.hadjustment().page_size() == 0.0 {
                                return gtk::glib::ControlFlow::Continue;
                            }
                            if let Some(bounds) = tab.compute_bounds(&tab.parent().unwrap()) {
                                scroll.hadjustment().clamp_page(
                                    bounds.x() as f64,
                                    (bounds.x() + bounds.width()) as f64,
                                );
                            }
                        }
                        gtk::glib::ControlFlow::Break
                    });
                } else {
                    tab.remove_css_class("active");
                }
            }
        }
        true
    }

    pub fn stack_for_pane(&self, pane: PaneId) -> Option<gtk::Stack> {
        self.surface_stacks.get(&pane).cloned()
    }

    #[cfg(test)]
    pub fn forget_pane_tab_container(&mut self, pane: PaneId) {
        self.pane_tab_containers.remove(&pane);
    }

    /// Whether `pane` is currently rendered (its surface stack exists).
    pub fn has_pane(&self, pane: PaneId) -> bool {
        self.surface_stacks.contains_key(&pane)
    }

    #[cfg(target_os = "macos")]
    pub fn pane_at_root_point(
        &self,
        root: &gtk::Widget,
        x: f64,
        y: f64,
    ) -> Option<(PaneId, f64, f64)> {
        self.pane_frames.iter().find_map(|(pane, frame)| {
            if !frame.is_mapped() {
                return None;
            }
            let bounds = frame.compute_bounds(root)?;
            let left = f64::from(bounds.x());
            let top = f64::from(bounds.y());
            let width = f64::from(bounds.width());
            let height = f64::from(bounds.height());
            if width <= 0.0
                || height <= 0.0
                || x < left
                || y < top
                || x >= left + width
                || y >= top + height
            {
                return None;
            }
            Some((
                *pane,
                ((x - left) / width).clamp(0.0, 1.0),
                ((y - top) / height).clamp(0.0, 1.0),
            ))
        })
    }

    #[cfg(target_os = "macos")]
    pub fn tab_at_root_point(
        &self,
        root: &gtk::Widget,
        x: f64,
        y: f64,
    ) -> Option<(PaneId, SurfaceId, usize, bool)> {
        self.surface_tabs.iter().find_map(|(pane, tabs)| {
            tabs.iter().enumerate().find_map(|(index, (surface, tab))| {
                if !tab.is_mapped() {
                    return None;
                }
                let bounds = tab.compute_bounds(root)?;
                let left = f64::from(bounds.x());
                let top = f64::from(bounds.y());
                let width = f64::from(bounds.width());
                let height = f64::from(bounds.height());
                (width > 0.0
                    && height > 0.0
                    && x >= left
                    && y >= top
                    && x < left + width
                    && y < top + height)
                    .then_some((*pane, *surface, index, x >= left + width / 2.0))
            })
        })
    }

    #[cfg(target_os = "macos")]
    pub fn update_tab_drag_preview(
        &self,
        source: Option<PaneId>,
        point: Option<(&gtk::Widget, f64, f64)>,
    ) {
        for (preview, zone) in self.pane_drop_previews.values() {
            if zone.replace(PaneDropZone::None) != PaneDropZone::None {
                preview.queue_draw();
            }
        }
        for (_, tab) in self.surface_tabs.values().flatten() {
            tab.remove_css_class("flowmux-pane-tab-drop-before");
            tab.remove_css_class("flowmux-pane-tab-drop-after");
        }
        let Some((root, x, y)) = point else { return };
        let source_is_ssh = source.is_some_and(|pane| self.is_ssh_pane(pane));
        if let Some((pane, _, index, after)) = self.tab_at_root_point(root, x, y) {
            if !source_is_ssh && !self.is_ssh_pane(pane) {
                self.surface_tabs[&pane][index].1.add_css_class(if after {
                    "flowmux-pane-tab-drop-after"
                } else {
                    "flowmux-pane-tab-drop-before"
                });
            }
        } else if let Some((pane, fx, fy)) = self.pane_at_root_point(root, x, y) {
            if !source_is_ssh && !self.is_ssh_pane(pane) {
                if let Some((preview, zone)) = self.pane_drop_previews.get(&pane) {
                    zone.set(if source.is_some() {
                        drop_zone(fx, fy)
                    } else {
                        PaneDropZone::Tab
                    });
                    preview.queue_draw();
                }
            }
        }
    }

    pub fn refresh_tab_multi_class(&self, pane: PaneId) {
        let Some(tabs_box) = self.pane_tab_containers.get(&pane) else {
            return;
        };
        let count = self.surface_tabs.get(&pane).map(|v| v.len()).unwrap_or(0);
        if count >= 2 {
            tabs_box.add_css_class("has-multi-tabs");
        } else {
            tabs_box.remove_css_class("has-multi-tabs");
        }
    }

    /// Stamp the `flowmux-solo` class on the single pane that owns the
    /// whole workspace when it also has exactly one tab; clear it from any
    /// other pane in the same workspace. Used so the focus border is
    /// suppressed for trivial 1-pane/1-tab workspaces.
    pub fn set_workspace_solo(&self, workspace: WorkspaceId, solo_pane: Option<PaneId>) {
        for (pane_id, frame) in &self.pane_frames {
            if self.pane_workspace.get(pane_id) != Some(&workspace) {
                continue;
            }
            if solo_pane == Some(*pane_id) {
                frame.add_css_class("flowmux-solo");
            } else {
                frame.remove_css_class("flowmux-solo");
            }
        }
    }

    /// Drop every registry entry that belongs to `pane` and the
    /// surfaces inside it. Used by the incremental `close_pane` path
    /// — the GTK widgets themselves are re-parented (or unparented)
    /// by the caller, so this method only cleans up the in-memory
    /// indexes and never touches widgets directly.
    pub fn forget_pane(&mut self, pane: PaneId) {
        let surfaces: Vec<SurfaceId> = self
            .surface_tabs
            .get(&pane)
            .map(|tabs| tabs.iter().map(|(id, _)| *id).collect())
            .unwrap_or_default();
        for s in surfaces {
            self.surface_errors.remove(&s);
            self.chats.remove(&s);
            if let Some(terminal) = self.terminals.remove(&s) {
                terminal.close_pty();
            }
            if let Some(browser) = self.browsers.remove(&s) {
                browser.prepare_for_close();
            }
            if let Some(editor) = self.editors.remove(&s) {
                self.remove_surface_focus_controller(s);
                editor.prepare_for_close();
            } else {
                self.surface_focus_controllers.remove(&s);
            }
            self.surface_tab_labels.remove(&s);
            self.surface_workspace.remove(&s);
            self.deferred.remove(&s);
        }
        self.surface_tabs.remove(&pane);
        self.surface_stacks.remove(&pane);
        self.pane_frames.remove(&pane);
        #[cfg(target_os = "macos")]
        self.pane_drop_previews.remove(&pane);
        self.pane_tab_containers.remove(&pane);
        self.pane_tool_buttons.remove(&pane);
        self.pane_zoom_badges.remove(&pane);
        self.active_terminal_by_pane.remove(&pane);
        self.active_browser_by_pane.remove(&pane);
        self.active_editor_by_pane.remove(&pane);
        // pane_workspace is keyed by this same leaf PaneId; dropping it here
        // keeps the map from growing without bound across split/close churn in
        // a long-lived workspace (clear_workspace only fires on full teardown).
        self.pane_workspace.remove(&pane);
    }

    /// Drop the split-index entries for a `gtk::Paned` that just collapsed on
    /// the incremental close path. `split_paneds` / `split_workspace` are keyed
    /// by the split node's id, which the caller no longer has once the store
    /// tree collapsed, so match by the widget value instead. Without this the
    /// two maps leak one entry per closed split until the workspace is cleared.
    pub fn forget_split_paned(&mut self, paned: &gtk::Paned) {
        let stale: Vec<PaneId> = self
            .split_paneds
            .iter()
            .filter_map(|(id, p)| (p == paned).then_some(*id))
            .collect();
        for id in stale {
            self.split_paneds.remove(&id);
            self.split_workspace.remove(&id);
        }
    }

    /// Detach only one surface tab/panel from the same pane's widget tree.
    /// Other panes in the same workspace are untouched, preserving shell
    /// sessions and browser navigation state. Only call after close_surface
    /// returned `SurfaceRemoved`; removing an entire pane needs a separate path
    /// because the split tree changes.
    pub fn detach_surface_widget(&mut self, pane: PaneId, surface: SurfaceId) {
        // Unparent the tab widget from the tab bar.
        if let Some(tabs) = self.surface_tabs.get_mut(&pane) {
            if let Some(idx) = tabs.iter().position(|(id, _)| *id == surface) {
                let (_, tab_widget) = tabs.remove(idx);
                if let Some(parent) = tab_widget.parent() {
                    if let Some(b) = parent.downcast_ref::<gtk::Box>() {
                        b.remove(&tab_widget);
                    } else {
                        tab_widget.unparent();
                    }
                }
            }
        }
        // Remove the surface panel from the same pane's stack.
        if let Some(stack) = self.surface_stacks.get(&pane) {
            if let Some(child) = stack.child_by_name(&surface.to_string()) {
                stack.remove(&child);
            }
        }
        // Clean PaneRegistry indexes.
        self.chats.remove(&surface);
        if let Some(terminal) = self.terminals.remove(&surface) {
            terminal.close_pty();
        }
        if let Some(browser) = self.browsers.remove(&surface) {
            browser.prepare_for_close();
        }
        if let Some(editor) = self.editors.remove(&surface) {
            self.remove_surface_focus_controller(surface);
            editor.prepare_for_close();
        } else {
            self.surface_focus_controllers.remove(&surface);
        }
        self.surface_tab_labels.remove(&surface);
        self.surface_workspace.remove(&surface);
        self.deferred.remove(&surface);
        self.surface_errors.remove(&surface);
        if self.active_terminal_by_pane.get(&pane) == Some(&surface) {
            self.active_terminal_by_pane.remove(&pane);
        }
        if self.active_browser_by_pane.get(&pane) == Some(&surface) {
            self.active_browser_by_pane.remove(&pane);
        }
        if self.active_editor_by_pane.get(&pane) == Some(&surface) {
            self.active_editor_by_pane.remove(&pane);
        }
        self.refresh_tab_multi_class(pane);
    }

    /// Detach a surface from `pane` for an **in-app move**, keeping the live
    /// backend handle (terminal PTY / browser WebView) intact so it can be
    /// re-homed into another pane without restarting. Returns the handle inside
    /// [`MovingSurface`] so [`Self::attach_moved_surface`] can re-register it.
    /// Returns `None` if the surface is not rendered in `pane`.
    pub fn detach_surface_for_move(
        &mut self,
        pane: PaneId,
        surface: SurfaceId,
    ) -> Option<MovingSurface> {
        let stack = self.surface_stacks.get(&pane)?.clone();
        let content = stack.child_by_name(&surface.to_string())?;

        // Pull the live handle out first; bail (leaving the widget tree
        // untouched) if neither map owns this surface.
        let handle = if let Some(terminal) = self.terminals.remove(&surface) {
            MovingHandle::Terminal(terminal)
        } else if let Some(browser) = self.browsers.remove(&surface) {
            MovingHandle::Browser(browser)
        } else if let Some(chat) = self.chats.remove(&surface) {
            MovingHandle::Chat(chat)
        } else {
            MovingHandle::Editor(self.editors.remove(&surface)?)
        };

        if let Some(tabs) = self.surface_tabs.get_mut(&pane) {
            if let Some(idx) = tabs.iter().position(|(id, _)| *id == surface) {
                let (_, tab_widget) = tabs.remove(idx);
                if let Some(parent) = tab_widget.parent() {
                    if let Some(b) = parent.downcast_ref::<gtk::Box>() {
                        b.remove(&tab_widget);
                    } else {
                        tab_widget.unparent();
                    }
                }
            }
        }
        // GTK 4.22 can retain a focused child in its old window after a move.
        // Release focus while the old widget hierarchy is still intact.
        if let Some(root) = content.root() {
            if root
                .focus()
                .is_some_and(|focus| focus == content || focus.is_ancestor(&content))
            {
                root.set_focus(gtk::Widget::NONE);
            }
        }
        stack.remove(&content);
        self.surface_tab_labels.remove(&surface);
        self.surface_workspace.remove(&surface);
        self.deferred.remove(&surface);
        self.surface_errors.remove(&surface);
        if self.active_terminal_by_pane.get(&pane) == Some(&surface) {
            self.active_terminal_by_pane.remove(&pane);
        }
        if self.active_browser_by_pane.get(&pane) == Some(&surface) {
            self.active_browser_by_pane.remove(&pane);
        }
        if self.active_editor_by_pane.get(&pane) == Some(&surface) {
            self.active_editor_by_pane.remove(&pane);
        }
        self.refresh_tab_multi_class(pane);

        Some(MovingSurface {
            surface,
            content,
            handle,
        })
    }

    /// Mount a [`MovingSurface`] (produced by [`Self::detach_surface_for_move`])
    /// into `dst_pane`, appending its tab to the bar and re-registering the live
    /// handle under `dst_workspace`. The moved tab becomes active. On failure,
    /// returns the still-live surface so the caller can recover it instead of
    /// silently dropping it.
    pub fn attach_moved_surface(
        &mut self,
        dst_pane: PaneId,
        dst_workspace: WorkspaceId,
        moving: MovingSurface,
        tab: gtk::Widget,
        label: gtk::Label,
    ) -> Result<(), Box<MovingSurface>> {
        let Some(stack) = self.surface_stacks.get(&dst_pane).cloned() else {
            return Err(Box::new(moving));
        };
        let Some(tabs_box) = self.pane_tab_containers.get(&dst_pane).cloned() else {
            return Err(Box::new(moving));
        };
        let surface = moving.surface;
        stack.add_named(&moving.content, Some(&surface.to_string()));
        tabs_box.append(&tab);
        match moving.handle {
            MovingHandle::Terminal(terminal) => {
                terminal.set_pane_id(dst_pane);
                self.terminals.insert(surface, terminal);
            }
            MovingHandle::Browser(browser) => {
                browser.set_pane_id(dst_pane);
                self.browsers.insert(surface, browser);
            }
            MovingHandle::Chat(chat) => {
                chat.set_pane_id(dst_pane);
                self.chats.insert(surface, chat);
            }
            MovingHandle::Editor(editor) => {
                editor.set_pane_id(dst_pane);
                self.editors.insert(surface, editor);
            }
        }
        self.surface_tab_labels.insert(surface, label);
        self.surface_workspace.insert(surface, dst_workspace);
        self.surface_tabs
            .entry(dst_pane)
            .or_default()
            .push((surface, tab));
        self.activate_surface(dst_pane, surface);
        self.refresh_tab_multi_class(dst_pane);
        Ok(())
    }

    /// Keep every live backend across recovery after an incremental mount fails.
    pub fn stash_moving_surface_for_rerender(&mut self, moving: MovingSurface) {
        self.remove_surface_focus_controller(moving.surface);
        match moving.handle {
            MovingHandle::Terminal(terminal) => {
                self.pending_terminal_reuse.insert(moving.surface, terminal);
            }
            MovingHandle::Browser(browser) => {
                self.pending_browser_reuse.insert(moving.surface, browser);
            }
            MovingHandle::Chat(chat) => {
                self.pending_chat_reuse.insert(moving.surface, chat);
            }
            MovingHandle::Editor(editor) => {
                self.pending_editor_reuse.insert(moving.surface, editor);
            }
        }
    }
}

/// A surface detached for an in-app move: the live content widget plus the
/// backend handle that keeps its PTY / WebView running.
pub struct MovingSurface {
    pub surface: SurfaceId,
    pub content: gtk::Widget,
    pub handle: MovingHandle,
}

/// The live backend handle carried by a [`MovingSurface`].
pub enum MovingHandle {
    Terminal(PaneTerminal),
    Browser(BrowserPane),
    Editor(EditorPane),
    Chat(super::chat_pane::ChatPane),
}

/// Apply the saved split ratio once GTK reports a nonzero size. Retry on a
/// bounded number of idle callbacks so unmapped workspaces cannot loop forever.
pub(crate) fn restrict_paned_drag_to_handle(paned: &gtk::Paned) {
    // GTK expands the drag area beyond the handle that shows the resize cursor.
    let controllers = paned.observe_controllers();
    for index in 0..controllers.n_items() {
        let Some(drag) = controllers.item(index).and_downcast::<gtk::GestureDrag>() else {
            continue;
        };
        if drag.is::<gtk::GesturePan>() {
            continue;
        }
        drag.connect_drag_begin(|drag, x, y| {
            let Some(widget) = drag.widget() else {
                return;
            };
            let on_handle = widget
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .is_some_and(|picked| {
                    picked.parent().as_ref() == Some(&widget) && picked.css_name() == "separator"
                });
            if !on_handle {
                drag.set_state(gtk::EventSequenceState::Denied);
            }
        });
    }
}

fn apply_ratio_when_sized(paned: &gtk::Paned, ratio: f32) {
    let weak = paned.downgrade();
    let mut attempts: u32 = 0;
    gtk::glib::idle_add_local(move || {
        let Some(p) = weak.upgrade() else {
            return gtk::glib::ControlFlow::Break;
        };
        let total = match p.orientation() {
            gtk::Orientation::Horizontal => p.width(),
            _ => p.height(),
        };
        if total > 0 {
            p.set_position((total as f32 * ratio) as i32);
            return gtk::glib::ControlFlow::Break;
        }
        attempts += 1;
        if attempts > 60 {
            return gtk::glib::ControlFlow::Break;
        }
        gtk::glib::ControlFlow::Continue
    });
}

/// Result of [`split_pane_incremental`].
pub enum IncrementalSplitOutcome {
    /// Success. The target was inside another split or an SSH wrapper, so the stack child
    /// is unchanged and the caller does not need to update the surfaces map.
    SucceededNested,
    /// Success. The target was a direct child of the workspace stack, so that
    /// child was replaced by the new `gtk::Paned`. The caller must update the
    /// surfaces map to this new widget for later rerender / drop_workspace paths.
    SucceededRoot { new_root: gtk::Widget },
    /// The target is missing or its parent cannot be updated incrementally.
    Failed(String),
}

enum IncrementalSplitSlot {
    PanedStart(gtk::Paned),
    PanedEnd(gtk::Paned),
    Stack(gtk::Stack),
    SshContent(gtk::Box),
}

fn incremental_split_slot(target: &gtk::Widget) -> Option<IncrementalSplitSlot> {
    let parent = target.parent()?;
    if let Some(paned) = parent.downcast_ref::<gtk::Paned>() {
        if paned.start_child().as_ref() == Some(target) {
            Some(IncrementalSplitSlot::PanedStart(paned.clone()))
        } else if paned.end_child().as_ref() == Some(target) {
            Some(IncrementalSplitSlot::PanedEnd(paned.clone()))
        } else {
            None
        }
    } else if let Some(container) = parent.downcast_ref::<gtk::Box>().filter(|container| {
        container.has_css_class("flowmux-ssh-workspace")
            && container.last_child().as_ref() == Some(target)
    }) {
        Some(IncrementalSplitSlot::SshContent(container.clone()))
    } else {
        parent
            .downcast_ref::<gtk::Stack>()
            .map(|stack| IncrementalSplitSlot::Stack(stack.clone()))
    }
}

pub(crate) fn can_split_pane_incrementally(registry: &PaneRegistry, pane: PaneId) -> bool {
    registry
        .pane_frame(pane)
        .as_ref()
        .and_then(incremental_split_slot)
        .is_some()
}

/// Move GtkPaned's remembered focus to its other direct child before
/// detaching `child`. GTK 4.14 warns when the focused direct child is removed.
pub(crate) fn handoff_paned_focus_before_detach(paned: &gtk::Paned, child: &gtk::Widget) -> bool {
    if paned.focus_child().as_ref() != Some(child) {
        return false;
    }
    let other = if paned.start_child().as_ref() == Some(child) {
        paned.end_child()
    } else if paned.end_child().as_ref() == Some(child) {
        paned.start_child()
    } else {
        None
    };
    if let Some(other) = other {
        paned.set_focus_child(Some(&other));
        true
    } else {
        false
    }
}

/// Wrap only `target_pane` in a new split while preserving other panes in the
/// same workspace. Semantics match flowmux-core::Pane::split_leaf: `target_pane`
/// keeps its PaneId as the first child of the new split, and the sibling
/// identified by `new_pane_id` is added as the second child.
///
/// The key to this incremental path is reusing the target pane's `gtk::Frame`,
/// so other panes' terminal shell sessions and browser navigation state survive
/// without rerender. The daemon-side split_pane must already have run before
/// this call so the tree shape is decided.
///
/// `parent_stack_name` is supplied by the caller so a target frame that was a
/// direct stack child can be re-added with the same name, the workspace id.
#[allow(clippy::too_many_arguments)]
pub fn split_pane_incremental(
    workspace: WorkspaceId,
    target_pane: PaneId,
    new_pane_id: PaneId,
    new_split_id: PaneId,
    direction: SplitDirection,
    ratio: f32,
    new_content: PaneContent,
    new_cwd: Option<std::path::PathBuf>,
    parent_stack_name: &str,
    callbacks: &PaneCallbacks,
    registry: Rc<RefCell<PaneRegistry>>,
    theme: Arc<ResolvedTheme>,
    // Build the new sibling empty (no tab / terminal) so a dragged live tab can
    // be mounted into it afterwards.
    empty_sibling: bool,
) -> IncrementalSplitOutcome {
    let Some(target_frame) = registry.borrow().pane_frame(target_pane) else {
        return IncrementalSplitOutcome::Failed("split target is unavailable".into());
    };
    let Some(slot) = incremental_split_slot(&target_frame) else {
        return IncrementalSplitOutcome::Failed("split target is unavailable".into());
    };
    let target_was_visible = match &slot {
        IncrementalSplitSlot::Stack(s) => s.visible_child().as_ref() == Some(&target_frame),
        _ => false,
    };
    // Build the new sibling pane widget. cwd / argv belong only to the sibling;
    // the target reuses its already-built frame.
    let new_sibling = match build_leaf_pane(
        workspace,
        new_pane_id,
        &new_content,
        Vec::new(),
        new_cwd,
        callbacks,
        registry.clone(),
        theme.clone(),
        empty_sibling,
        false,
    ) {
        Ok(widget) => widget,
        Err(error) => return IncrementalSplitOutcome::Failed(error),
    };

    let restore_parent_focus = match &slot {
        IncrementalSplitSlot::PanedStart(p) | IncrementalSplitSlot::PanedEnd(p) => {
            handoff_paned_focus_before_detach(p, &target_frame)
        }
        IncrementalSplitSlot::Stack(_) | IncrementalSplitSlot::SshContent(_) => false,
    };

    // Detach the target frame from its parent. set_*_child(None) automatically
    // unparents the previous child.
    match &slot {
        IncrementalSplitSlot::PanedStart(p) => p.set_start_child(gtk::Widget::NONE),
        IncrementalSplitSlot::PanedEnd(p) => p.set_end_child(gtk::Widget::NONE),
        IncrementalSplitSlot::Stack(s) => s.remove(&target_frame),
        IncrementalSplitSlot::SshContent(container) => container.remove(&target_frame),
    }

    let orient = match direction {
        SplitDirection::Horizontal => gtk::Orientation::Vertical,
        SplitDirection::Vertical => gtk::Orientation::Horizontal,
    };
    let paned = gtk::Paned::new(orient);
    restrict_paned_drag_to_handle(&paned);
    paned.set_hexpand(true);
    paned.set_vexpand(true);
    paned.set_start_child(Some(&target_frame));
    paned.set_end_child(Some(&new_sibling));
    paned.set_resize_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_shrink_start_child(false);
    paned.set_shrink_end_child(false);
    paned.connect_realize(move |paned| apply_ratio_when_sized(paned, ratio));

    registry
        .borrow_mut()
        .register_split(new_split_id, workspace, paned.clone());

    let paned_widget: gtk::Widget = paned.upcast();

    // Insert the new Paned back into the vacated slot.
    match slot {
        IncrementalSplitSlot::SshContent(container) => {
            container.append(&paned_widget);
            IncrementalSplitOutcome::SucceededNested
        }
        IncrementalSplitSlot::PanedStart(p) => {
            p.set_start_child(Some(&paned_widget));
            if restore_parent_focus {
                p.set_focus_child(Some(&paned_widget));
            }
            IncrementalSplitOutcome::SucceededNested
        }
        IncrementalSplitSlot::PanedEnd(p) => {
            p.set_end_child(Some(&paned_widget));
            if restore_parent_focus {
                p.set_focus_child(Some(&paned_widget));
            }
            IncrementalSplitOutcome::SucceededNested
        }
        IncrementalSplitSlot::Stack(s) => {
            s.add_named(&paned_widget, Some(parent_stack_name));
            if target_was_visible {
                s.set_visible_child_name(parent_stack_name);
            }
            IncrementalSplitOutcome::SucceededRoot {
                new_root: paned_widget,
            }
        }
    }
}

pub fn build_surface(
    workspace: WorkspaceId,
    surface: &Surface,
    callbacks: &PaneCallbacks,
    registry: Rc<RefCell<PaneRegistry>>,
    theme: Arc<ResolvedTheme>,
) -> gtk::Widget {
    let (argv, cwd) = match &surface.kind {
        SurfaceKind::Terminal { cwd, shell } => (
            shell.clone().map(|s| vec![s]).unwrap_or_default(),
            cwd.clone(),
        ),
        SurfaceKind::Browser { .. } => (Vec::new(), None),
        SurfaceKind::Editor { .. } | SurfaceKind::Chat { .. } | SurfaceKind::SshTerminal { .. } => {
            (Vec::new(), None)
        }
    };
    build_pane(
        workspace,
        &surface.root_pane,
        argv,
        cwd,
        callbacks,
        registry,
        theme,
    )
}

fn build_pane(
    workspace: WorkspaceId,
    pane: &Pane,
    argv: Vec<String>,
    cwd: Option<std::path::PathBuf>,
    callbacks: &PaneCallbacks,
    registry: Rc<RefCell<PaneRegistry>>,
    theme: Arc<ResolvedTheme>,
) -> gtk::Widget {
    match pane {
        Pane::Leaf { id, content } => build_leaf_pane(
            workspace, *id, content, argv, cwd, callbacks, registry, theme, false, true,
        )
        .unwrap_or_else(failed_panel),
        Pane::Split {
            id: split_id,
            direction,
            ratio,
            first,
            second,
        } => {
            let orient = match direction {
                SplitDirection::Horizontal => gtk::Orientation::Vertical,
                SplitDirection::Vertical => gtk::Orientation::Horizontal,
            };
            let paned = gtk::Paned::new(orient);
            restrict_paned_drag_to_handle(&paned);
            paned.set_hexpand(true);
            paned.set_vexpand(true);
            let left = build_pane(
                workspace,
                first,
                argv.clone(),
                cwd.clone(),
                callbacks,
                registry.clone(),
                theme.clone(),
            );
            let right = build_pane(
                workspace,
                second,
                argv,
                cwd,
                callbacks,
                registry.clone(),
                theme,
            );
            paned.set_start_child(Some(&left));
            paned.set_end_child(Some(&right));
            paned.set_resize_start_child(true);
            paned.set_resize_end_child(true);
            paned.set_shrink_start_child(false);
            paned.set_shrink_end_child(false);
            let r = *ratio;
            paned.connect_realize(move |paned| apply_ratio_when_sized(paned, r));
            registry
                .borrow_mut()
                .register_split(*split_id, workspace, paned.clone());
            paned.upcast()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_leaf_pane(
    workspace: WorkspaceId,
    pane_id: PaneId,
    content: &PaneContent,
    argv: Vec<String>,
    cwd: Option<std::path::PathBuf>,
    callbacks: &PaneCallbacks,
    registry: Rc<RefCell<PaneRegistry>>,
    theme: Arc<ResolvedTheme>,
    // Build a tab-less, terminal-less shell pane. Used as the sibling of a
    // drag-split: the moved live tab is mounted into it right afterwards via
    // `attach_moved_surface`, so spawning a throwaway terminal here would be
    // wasteful and would briefly flash an extra shell.
    empty: bool,
    // Restored layouts keep failed tabs visible; new splits must roll back.
    restoring: bool,
) -> Result<gtk::Widget, String> {
    let surfaces = if empty {
        Vec::new()
    } else {
        materialize_surfaces(content, cwd)
    };
    // `active` is unused when `surfaces` is empty (a pane built empty for a
    // drag-split, whose live tab is mounted right after via
    // `attach_moved_surface`); fall back to a throwaway id instead of indexing.
    let active = match content {
        PaneContent::Tabs { active, .. }
            if surfaces.iter().any(|surface| surface.id == *active) =>
        {
            *active
        }
        _ => surfaces
            .first()
            .map(|s| s.id)
            .unwrap_or_else(SurfaceId::new),
    };

    let frame = gtk::Frame::new(None);
    frame.add_css_class("flowmux-pane");
    frame.set_hexpand(true);
    frame.set_vexpand(true);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_hexpand(true);
    root.set_vexpand(true);

    let tabbar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tabbar.add_css_class("flowmux-pane-tabbar");

    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    tabs.add_css_class("flowmux-pane-tabs");
    tabs.set_hexpand(false);

    // Many agent tabs must not increase the window's minimum width.
    tabs.set_halign(gtk::Align::Start);
    let tab_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .child(&tabs)
        .build();
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let adjustment = tab_scroll.hadjustment();
    wheel.connect_scroll(move |_, dx, dy| {
        let delta = if dx.abs() > dy.abs() { dx } else { dy };
        adjustment.set_value(adjustment.value() + delta * 32.0);
        gtk::glib::Propagation::Stop
    });
    tab_scroll.add_controller(wheel);

    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 1);
    tools.add_css_class("flowmux-pane-tools");

    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.connect_visible_child_notify(|stack| {
        // Background terminal and browser tabs should not set a chat's minimum width.
        let chat = stack
            .visible_child()
            .is_some_and(|child| child.widget_name() == "flowmux-chat");
        stack.set_hhomogeneous(!chat);
    });

    let mut tab_widgets = Vec::new();
    for surface in &surfaces {
        let (tab, label) =
            build_surface_tab_widget(pane_id, surface, surface.id == active, callbacks);
        tabs.append(&tab);
        tab_widgets.push((surface.id, tab.clone().upcast::<gtk::Widget>()));
        registry
            .borrow_mut()
            .surface_tab_labels
            .insert(surface.id, label);

        let defer = restoring
            && matches!(
                surface.kind,
                SurfaceKind::Browser { .. } | SurfaceKind::Editor { .. }
            )
            && !registry
                .borrow()
                .pending_browser_reuse
                .contains_key(&surface.id)
            && !registry
                .borrow()
                .pending_editor_reuse
                .contains_key(&surface.id);
        let widget = if defer {
            let placeholder = gtk::Label::new(Some("Loading…"));
            let weak = Rc::downgrade(&registry);
            let id = surface.id;
            placeholder.connect_map(move |placeholder| {
                let weak = weak.clone();
                let placeholder = placeholder.downgrade();
                // Mapping can occur while the registry is updating its visible child.
                gtk::glib::idle_add_local_once(move || {
                    if !placeholder
                        .upgrade()
                        .is_some_and(|widget| widget.is_mapped())
                    {
                        return;
                    }
                    if let Some(registry) = weak.upgrade() {
                        let _ = materialize_surface(&registry, id);
                    }
                });
            });
            let mut r = registry.borrow_mut();
            r.surface_workspace.insert(id, workspace);
            r.deferred.insert(
                id,
                DeferredPanel {
                    surface: surface.clone(),
                    callbacks: callbacks.clone(),
                    theme: theme.clone(),
                },
            );
            Ok(placeholder.upcast())
        } else {
            build_panel(
                pane_id,
                workspace,
                surface,
                argv.clone(),
                callbacks,
                registry.clone(),
                theme.clone(),
                frame.clone(),
            )
        };
        let widget = match widget {
            Ok(widget) => widget,
            Err(error) if restoring => {
                let mut r = registry.borrow_mut();
                r.surface_workspace.insert(surface.id, workspace);
                r.surface_errors.insert(surface.id, error.clone());
                drop(r);
                failed_panel(error)
            }
            Err(error) => {
                let mut registry = registry.borrow_mut();
                for surface in &surfaces {
                    registry.detach_surface_widget(pane_id, surface.id);
                }
                return Err(error);
            }
        };
        stack.add_named(&widget, Some(&surface.id.to_string()));
    }

    let zoom = pane_tool_button("view-fullscreen-symbolic", "Maximize pane");
    {
        let cb = callbacks.on_toggle_pane_zoom.clone();
        zoom.connect_clicked(move |_| (cb.borrow_mut())(pane_id));
    }
    tools.append(&zoom);

    let split_right = pane_tool_button("flowmux-split-right-symbolic", "Split right");
    {
        let cb = callbacks.on_split_right.clone();
        split_right.connect_clicked(move |_| (cb.borrow_mut())(pane_id));
    }
    tools.append(&split_right);

    let split_down = pane_tool_button("flowmux-split-down-symbolic", "Split down");
    {
        let cb = callbacks.on_split_down.clone();
        split_down.connect_clicked(move |_| (cb.borrow_mut())(pane_id));
    }
    tools.append(&split_down);

    let add = pane_tool_button("tab-new-symbolic", "Add tab");
    {
        let cb = callbacks.on_new_surface.clone();
        add.connect_clicked(move |_| (cb.borrow_mut())(pane_id));
    }
    tools.append(&add);

    let add_chat = pane_tool_button("chat-message-new-symbolic", "Add chat");
    add_chat.set_widget_name("flowmux-add-chat");
    add_chat.update_property(&[gtk::accessible::Property::Label("Add chat")]);
    add_chat.set_sensitive(!registry.borrow().ssh.contains_key(&workspace));
    {
        let cb = callbacks.on_new_chat_surface.clone();
        add_chat.connect_clicked(move |_| (cb.borrow_mut())(pane_id));
    }
    tools.append(&add_chat);

    let add_browser = pane_tool_button("web-browser-symbolic", "Add browser tab");
    {
        let cb = callbacks.on_new_browser_surface.clone();
        add_browser.connect_clicked(move |_| (cb.borrow_mut())(pane_id));
    }
    tools.append(&add_browser);

    let pane_menu = pane_menu_button(pane_id, callbacks);
    let compact = gtk::Box::new(gtk::Orientation::Vertical, 0);
    compact.set_visible(false);
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 245px").unwrap());
    for (name, tool) in [
        ("Toggle Pane Zoom", &zoom),
        ("Split Right", &split_right),
        ("Split Down", &split_down),
        ("Add Tab", &add),
        ("Add Chat", &add_chat),
        ("Add Browser Tab", &add_browser),
    ] {
        narrow.add_setter(tool, "visible", Some(&false.to_value()));
        let item = gtk::Button::with_label(name);
        item.add_css_class("flat");
        item.child()
            .and_downcast::<gtk::Label>()
            .unwrap()
            .set_xalign(0.0);
        tool.bind_property("sensitive", &item, "sensitive")
            .sync_create()
            .build();
        let tool = tool.downgrade();
        let menu = pane_menu.downgrade();
        item.connect_clicked(move |_| {
            if let (Some(tool), Some(menu)) = (tool.upgrade(), menu.upgrade()) {
                menu.popdown();
                tool.emit_clicked();
            }
        });
        compact.append(&item);
    }
    let menu_items = pane_menu
        .popover()
        .unwrap()
        .child()
        .and_downcast::<gtk::Box>()
        .unwrap();
    menu_items.prepend(&compact);
    narrow.add_setter(&compact, "visible", Some(&true.to_value()));
    tools.append(&pane_menu);

    // The File browser toggle lives in the side-panel footer (next to the
    // Options button), not in the per-pane tool row.

    if !surfaces.is_empty() {
        stack.set_visible_child_name(&active.to_string());
    }
    tabbar.append(&tab_scroll);
    tabbar.append(&tools);
    let adaptive_tabbar = adw::BreakpointBin::new();
    adaptive_tabbar.set_size_request(38, 35);
    adaptive_tabbar.set_child(Some(&tabbar));
    adaptive_tabbar.add_breakpoint(narrow);
    root.append(&adaptive_tabbar);
    root.append(&stack);

    // Overlay a translucent preview on top of the pane body so a drag can show
    // whether dropping will split (right / bottom half highlighted) or add a tab
    // (whole pane highlighted). The drawing area is click-through.
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&root));
    let drop_zone = Rc::new(Cell::new(PaneDropZone::None));
    let preview = gtk::DrawingArea::new();
    preview.set_can_target(false);
    {
        let drop_zone = drop_zone.clone();
        preview.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
            match drop_zone.get() {
                PaneDropZone::SplitRight => {
                    cr.rectangle(w / 2.0, 0.0, w / 2.0, h);
                    let _ = cr.fill();
                }
                PaneDropZone::SplitDown => {
                    cr.rectangle(0.0, h / 2.0, w, h / 2.0);
                    let _ = cr.fill();
                }
                PaneDropZone::Tab => {
                    cr.rectangle(0.0, 0.0, w, h);
                    let _ = cr.fill();
                }
                PaneDropZone::None => {}
            }
        });
    }
    overlay.add_overlay(&preview);
    frame.set_child(Some(&overlay));

    #[cfg(target_os = "macos")]
    registry
        .borrow_mut()
        .pane_drop_previews
        .insert(pane_id, (preview.clone(), drop_zone.clone()));

    // Dropping a tab on the pane body splits or appends depending on the region;
    // see `attach_pane_body_dnd`.
    attach_pane_body_dnd(&stack, pane_id, drop_zone, preview, callbacks);

    {
        let frame_widget = frame.clone().upcast::<gtk::Widget>();
        let mut r = registry.borrow_mut();
        r.pane_frames.insert(pane_id, frame_widget);
        r.surface_stacks.insert(pane_id, stack);
        r.surface_tabs.insert(pane_id, tab_widgets);
        r.pane_tab_containers.insert(pane_id, tabs);
        r.register_pane_tool_button(pane_id, ActionId::TogglePaneZoom, "Maximize pane", zoom);
        r.register_pane_tool_button(pane_id, ActionId::SplitRight, "Split right", split_right);
        r.register_pane_tool_button(pane_id, ActionId::SplitDown, "Split down", split_down);
        r.register_pane_tool_button(pane_id, ActionId::NewSurface, "Add tab", add);
        r.register_pane_tool_button(pane_id, ActionId::NewChatSurface, "Add chat", add_chat);
        r.register_pane_tool_button(
            pane_id,
            ActionId::NewBrowserSurface,
            "Add browser tab",
            add_browser,
        );
        r.pane_workspace.insert(pane_id, workspace);
        if !surfaces.is_empty() {
            r.activate_surface(pane_id, active);
        }
        r.refresh_tab_multi_class(pane_id);
    }

    Ok(frame.upcast())
}

fn materialize_surfaces(
    content: &PaneContent,
    fallback_cwd: Option<std::path::PathBuf>,
) -> Vec<PaneSurface> {
    match content {
        PaneContent::Tabs { surfaces, .. } => surfaces.clone(),
        PaneContent::Terminal { .. } => vec![PaneSurface::terminal(
            terminal_tab_title_for_cwd(fallback_cwd.as_deref()),
            fallback_cwd,
        )],
        PaneContent::Browser { url } => vec![PaneSurface::browser("Browser", url.clone())],
    }
}

/// Build a single surface tab + wire its click / double-click (rename)
/// / close handlers. Shared between the initial pane render and the
/// incremental [`attach_surface_to_pane`] path so a click on either
/// behaves identically.
pub(crate) fn build_surface_tab_widget(
    pane_id: PaneId,
    surface: &PaneSurface,
    active: bool,
    callbacks: &PaneCallbacks,
) -> (gtk::Box, gtk::Label) {
    let (tab, label) = surface_tab(surface, active);
    let button = tab
        .first_child()
        .and_downcast::<gtk::Button>()
        .expect("surface tab starts with button");
    {
        let activate_cb = callbacks.on_activate_surface.clone();
        let rename_cb = callbacks.on_rename_surface.clone();
        let rename_on_click = Rc::new(Cell::new(false));
        let saw_press = Rc::new(Cell::new(false));
        let controllers = button.observe_controllers();
        if let Some(click) = (0..controllers.n_items())
            .find_map(|index| controllers.item(index).and_downcast::<gtk::GestureClick>())
        {
            let rename = rename_on_click.clone();
            let previous = saw_press.clone();
            click.connect_pressed(move |_, count, _, _| {
                let same_tab = previous.replace(true);
                rename.set(same_tab && count == 2);
            });
            // GtkButton emits clicked from its release handler before this one.
            let rename = rename_on_click.clone();
            click.connect_released(move |_, _, _, _| rename.set(false));
            let rename = rename_on_click.clone();
            let previous = saw_press.clone();
            click.connect_cancel(move |_, _| {
                rename.set(false);
                previous.set(false);
            });
        }
        let motion = gtk::EventControllerMotion::new();
        motion.connect_leave(move |_| saw_press.set(false));
        button.add_controller(motion);
        let surface_id = surface.id;
        button.connect_clicked(move |_| {
            if rename_on_click.replace(false) {
                (rename_cb.borrow_mut())(pane_id, surface_id);
            } else {
                (activate_cb.borrow_mut())(pane_id, surface_id);
            }
        });
    }
    let close = tab
        .last_child()
        .and_downcast::<gtk::Button>()
        .expect("surface tab ends with close button");
    {
        let cb = callbacks.on_close_surface.clone();
        let surface_id = surface.id;
        close.connect_clicked(move |_| (cb.borrow_mut())(pane_id, surface_id));
    }
    // Right-click on a tab opens a small context menu. Terminal tabs
    // get "Show in folder", "Copy path", and "Copy session ID"; browser tabs get just
    // "Copy URL". Browser tabs have no cwd so "Show in folder" is
    // intentionally absent rather than disabled.
    attach_tab_context_menu(&tab, pane_id, surface, callbacks);
    attach_tab_dnd_handlers(&tab, pane_id, surface, callbacks);
    (tab, label)
}

/// Surface-tab context menu and workspace picker.
fn attach_tab_context_menu(
    tab: &gtk::Box,
    pane_id: PaneId,
    surface: &PaneSurface,
    callbacks: &PaneCallbacks,
) {
    use crate::ui::overlay_menu;

    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_SECONDARY);
    let tab_for_click = tab.downgrade();
    let on_show = callbacks.on_show_surface_folder.clone();
    let on_copy = callbacks.on_copy_surface_text.clone();
    let on_copy_session_id = callbacks.on_copy_surface_session_id.clone();
    let list_workspaces = callbacks.list_workspaces.clone();
    let workspace_of_pane = callbacks.workspace_of_pane.clone();
    let on_move_to_workspace = callbacks.on_move_surface_to_workspace.clone();
    let on_return = callbacks.on_return_surface_to_main_window.clone();
    let surface_id = surface.id;
    let is_terminal = matches!(surface.kind, SurfaceKind::Terminal { .. });
    click.connect_pressed(move |gesture, _n_press, x, y| {
        let Some(tab_for_click) = tab_for_click.upgrade() else {
            return;
        };
        let menu = gtk::Stack::new();
        let v = gtk::Box::new(gtk::Orientation::Vertical, 0);
        menu.add_named(&v, Some("actions"));

        let mk = |label: &str| -> gtk::Button {
            let b = gtk::Button::with_label(label);
            b.add_css_class("flat");
            b.set_halign(gtk::Align::Fill);
            b.set_hexpand(true);
            if let Some(label) = b.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
            }
            b
        };

        if is_terminal {
            let show_btn = mk("Show in folder");
            let weak_menu = menu.downgrade();
            let cb = on_show.clone();
            show_btn.connect_clicked(move |_| {
                if let Some(menu) = weak_menu.upgrade() {
                    overlay_menu::dismiss(&menu);
                }
                (cb.borrow_mut())(pane_id, surface_id);
            });
            v.append(&show_btn);

            let copy_btn = mk("Copy path");
            let weak_menu = menu.downgrade();
            let cb = on_copy.clone();
            copy_btn.connect_clicked(move |_| {
                if let Some(menu) = weak_menu.upgrade() {
                    overlay_menu::dismiss(&menu);
                }
                (cb.borrow_mut())(pane_id, surface_id);
            });
            v.append(&copy_btn);

            let copy_session = mk("Copy session ID");
            let weak_menu = menu.downgrade();
            let cb = on_copy_session_id.clone();
            copy_session.connect_clicked(move |_| {
                if let Some(menu) = weak_menu.upgrade() {
                    overlay_menu::dismiss(&menu);
                }
                (cb.borrow_mut())(pane_id, surface_id);
            });
            v.append(&copy_session);
        } else {
            let copy_btn = mk("Copy URL");
            let weak_menu = menu.downgrade();
            let cb = on_copy.clone();
            copy_btn.connect_clicked(move |_| {
                if let Some(menu) = weak_menu.upgrade() {
                    overlay_menu::dismiss(&menu);
                }
                (cb.borrow_mut())(pane_id, surface_id);
            });
            v.append(&copy_btn);
        }

        if tab_for_click
            .root()
            .and_downcast::<gtk::Window>()
            .is_some_and(|window| window.widget_name() == "flowmux-detached-window")
        {
            let return_btn = mk("Move to main window");
            let weak_menu = menu.downgrade();
            let cb = on_return.clone();
            return_btn.connect_clicked(move |_| {
                if let Some(menu) = weak_menu.upgrade() {
                    overlay_menu::dismiss(&menu);
                }
                (cb.borrow_mut())(pane_id, surface_id);
            });
            v.append(&return_btn);
        }

        // "Move" item: target workspaces queried live (so names/order reflect
        // the click moment), excluding the tab's own workspace. Disabled when
        // there is nowhere else to move to.
        let current_ws = (workspace_of_pane)(pane_id);
        // Keep each workspace's 1-based side-panel position as its number, then
        // drop the tab's own workspace — so for 3 workspaces moving #2's tab the
        // menu shows "1." and "3.", not a renumbered "1." "2.".
        let movable: Vec<(usize, WorkspaceId, String)> = (list_workspaces)()
            .into_iter()
            .enumerate()
            .map(|(i, (id, name))| (i + 1, id, name))
            .filter(|(_, id, _)| Some(*id) != current_ws)
            .collect();

        let move_btn = mk("Move");
        move_btn.set_sensitive(!movable.is_empty());
        v.append(&move_btn);
        if !movable.is_empty() {
            let move_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let move_label = gtk::Label::new(Some("Move"));
            move_label.set_xalign(0.0);
            move_label.set_hexpand(true);
            move_row.append(&move_label);
            move_row.append(&gtk::Image::from_icon_name("go-next-symbolic"));
            move_btn.set_child(Some(&move_row));

            let picker = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let back = mk("Back");
            picker.append(&back);
            let workspaces = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(240)
                .child(&workspaces)
                .build();
            picker.append(&scroll);
            menu.add_named(&picker, Some("workspaces"));
            for (number, ws_id, name) in movable {
                let item = mk(&format!("{}. {}", number, name));
                let weak_menu = menu.downgrade();
                let cb = on_move_to_workspace.clone();
                item.connect_clicked(move |_| {
                    if let Some(menu) = weak_menu.upgrade() {
                        overlay_menu::dismiss(&menu);
                    }
                    (cb.borrow_mut())(pane_id, surface_id, ws_id);
                });
                workspaces.append(&item);
            }
            let weak_back = back.downgrade();
            let weak_menu = menu.downgrade();
            move_btn.connect_clicked(move |_| {
                if let (Some(menu), Some(back)) = (weak_menu.upgrade(), weak_back.upgrade()) {
                    menu.set_visible_child_name("workspaces");
                    back.grab_focus();
                }
            });
            let weak_move = move_btn.downgrade();
            let weak_menu = menu.downgrade();
            back.connect_clicked(move |_| {
                if let (Some(menu), Some(move_btn)) = (weak_menu.upgrade(), weak_move.upgrade()) {
                    menu.set_visible_child_name("actions");
                    move_btn.grab_focus();
                }
            });
        }
        overlay_menu::show_widget_at(&tab_for_click, x, y, &menu);
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    tab.add_controller(click);
}

pub(crate) fn parse_tab_dnd_payload(payload: &str) -> Result<TabDndPayload, &'static str> {
    let agent_tab = payload.starts_with(AGENT_TAB_DND_PREFIX);
    let payload = payload
        .strip_prefix(AGENT_TAB_DND_PREFIX)
        .unwrap_or(payload);
    let mut parts = payload.splitn(3, '|');
    let Some(src_pane_str) = parts.next() else {
        return Err("missing separator");
    };
    let Some(src_surface_str) = parts.next() else {
        return Err("missing separator");
    };
    let src_pane = src_pane_str
        .parse::<PaneId>()
        .map_err(|_| "invalid pane id")?;
    let src_surface = src_surface_str
        .parse::<SurfaceId>()
        .map_err(|_| "invalid surface id")?;
    let surface = parts
        .next()
        .map(serde_json::from_str::<PaneSurface>)
        .transpose()
        .map_err(|_| "invalid surface model")?;
    if agent_tab && surface.is_some() {
        return Err("agent drag cannot copy a surface");
    }
    Ok(TabDndPayload {
        src_pane,
        src_surface,
        surface,
    })
}

fn parse_pane_dnd_payload(payload: &str) -> Result<PaneDndPayload, &'static str> {
    if payload.len() > TAB_DND_PAYLOAD_MAX {
        return Err("payload too large");
    }
    if let Some(json) = payload.strip_prefix(MANAGED_AGENT_DND_PREFIX) {
        let identity: ManagedAgentDndPayload =
            serde_json::from_str(json).map_err(|_| "invalid agent identity")?;
        identity
            .validate_local()
            .map_err(|_| "foreign agent Host or version")?;
        return Ok(PaneDndPayload::ManagedAgent(identity));
    }
    if payload.starts_with(AGENT_TAB_DND_PREFIX) {
        return parse_tab_dnd_payload(payload)
            .map(|payload| PaneDndPayload::AgentTab(Box::new(payload)));
    }
    if let Some(path) = payload.strip_prefix(FILE_DND_PREFIX) {
        return serde_json::from_str(path)
            .map(PaneDndPayload::File)
            .map_err(|_| "invalid file path");
    }
    parse_tab_dnd_payload(payload).map(|payload| PaneDndPayload::Tab(Box::new(payload)))
}

pub(crate) fn editor_surface_for_file_drop(path: &Path) -> Result<PaneSurface, String> {
    if !path.is_file()
        || crate::ui::file_browser::file_open_target(path)
            != crate::ui::file_browser::FileOpenTarget::Editor
    {
        return Err("file is not editor-openable".to_string());
    }

    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let title = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Editor".to_string());
    let mut surface = PaneSurface::editor(title, path.parent().unwrap_or(&path).to_path_buf());
    let SurfaceKind::Editor { session, .. } = &mut surface.kind else {
        unreachable!("PaneSurface::editor must create an editor surface");
    };
    session.open_files.push(EditorFileState {
        path: path.clone(),
        cursor_line: 0,
        cursor_column: 0,
        scroll_top: 0.0,
    });
    session.active_file = Some(path);
    Ok(surface)
}

fn file_drop_parts(path: &Path) -> Result<(PaneId, SurfaceId, PaneSurface), String> {
    let surface = editor_surface_for_file_drop(path)?;
    // Nil is reserved for an explicit file import; an unknown real tab is never imported.
    Ok((PaneId(uuid::Uuid::nil()), surface.id, surface))
}

#[cfg(test)]
mod tab_dnd_tests {
    use super::*;

    #[gtk::test]
    fn restored_web_panels_are_deferred_and_split_widgets_are_released() {
        let browser = PaneSurface::browser("Browser", "about:blank".into());
        let editor = PaneSurface::editor("Editor", std::env::temp_dir());
        let browser_id = browser.id;
        let editor_id = editor.id;
        let left_id = PaneId::new();
        let left = Pane::Leaf {
            id: left_id,
            content: PaneContent::Tabs {
                active: browser_id,
                surfaces: vec![browser],
            },
        };
        let right = Pane::Leaf {
            id: PaneId::new(),
            content: PaneContent::Tabs {
                active: editor_id,
                surfaces: vec![editor],
            },
        };
        let tree = Pane::Split {
            id: PaneId::new(),
            direction: SplitDirection::Vertical,
            ratio: 0.5,
            first: Box::new(left),
            second: Box::new(right),
        };
        let registry = Rc::new(RefCell::new(PaneRegistry::default()));
        let root = build_pane(
            WorkspaceId::new(),
            &tree,
            Vec::new(),
            None,
            &PaneCallbacks::noop_for_test(),
            registry.clone(),
            Arc::new(ResolvedTheme::load()),
        );
        assert_eq!(registry.borrow().deferred.len(), 2);
        assert!(registry.borrow().browsers.is_empty());
        assert!(registry.borrow().editors.is_empty());
        assert_eq!(registry.borrow().active_surface(left_id), Some(browser_id));
        registry
            .borrow_mut()
            .detach_surface_widget(left_id, browser_id);
        assert!(!registry.borrow().deferred.contains_key(&browser_id));
        let weak = root.downgrade();
        drop(root);
        drop(registry);
        assert!(
            weak.upgrade().is_none(),
            "split signals must not retain the pane tree"
        );
    }

    #[gtk::test]
    fn pane_body_dnd_releases_terminal_widgets() {
        let stack = gtk::Stack::new();
        let terminal = vte::Terminal::new();
        stack.add_child(&terminal);
        attach_pane_body_dnd(
            &stack,
            PaneId::new(),
            Rc::new(Cell::new(PaneDropZone::None)),
            gtk::DrawingArea::new(),
            &PaneCallbacks::noop_for_test(),
        );
        let weak_stack = stack.downgrade();
        let weak_terminal = terminal.downgrade();
        drop(terminal);
        drop(stack);
        assert!(
            weak_stack.upgrade().is_none(),
            "pane DnD retained its stack"
        );
        assert!(weak_terminal.upgrade().is_none(), "pane DnD retained VTE");
    }

    #[gtk::test]
    fn only_a_pointer_double_click_renames_a_tab() {
        let mut callbacks = PaneCallbacks::noop_for_test();
        let activations = Rc::new(Cell::new(0));
        let renamed = Rc::new(Cell::new(false));
        let count = activations.clone();
        callbacks.on_activate_surface =
            Rc::new(RefCell::new(move |_, _| count.set(count.get() + 1)));
        let did_rename = renamed.clone();
        callbacks.on_rename_surface = Rc::new(RefCell::new(move |_, _| did_rename.set(true)));
        let surface = PaneSurface::terminal("test", None);
        let (tab, _) = build_surface_tab_widget(PaneId::new(), &surface, false, &callbacks);
        let button = tab.first_child().and_downcast::<gtk::Button>().unwrap();
        let controllers = button.observe_controllers();
        let motion = (0..controllers.n_items())
            .find_map(|i| {
                controllers
                    .item(i)
                    .and_downcast::<gtk::EventControllerMotion>()
            })
            .unwrap();

        let click = (0..controllers.n_items())
            .find_map(|index| controllers.item(index).and_downcast::<gtk::GestureClick>())
            .unwrap();
        let pointer_press = |count: i32| click.emit_by_name::<()>("pressed", &[&count, &0.0, &0.0]);

        pointer_press(1);
        button.emit_clicked();
        motion.emit_by_name::<()>("leave", &[]);
        pointer_press(2);
        button.emit_clicked();
        assert_eq!(activations.get(), 2);
        assert!(!renamed.get());

        button.emit_clicked();
        assert_eq!(activations.get(), 3);
        assert!(!renamed.get());

        pointer_press(2);
        button.emit_clicked();
        assert_eq!(activations.get(), 3);
        assert!(renamed.get());
    }

    #[gtk::test]
    async fn surface_tab_releases_widget_and_callbacks() {
        async fn ready(mut predicate: impl FnMut() -> bool) {
            gtk::glib::future_with_timeout(Duration::from_secs(5), async {
                while !predicate() {
                    gtk::glib::timeout_future(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("tab menu did not settle");
        }

        let sentinel = Rc::new(());
        let weak_sentinel = Rc::downgrade(&sentinel);
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.workspace_of_pane = Rc::new(move |_| {
            let _keep_alive = &sentinel;
            None
        });
        let destination = WorkspaceId::new();
        callbacks.list_workspaces = Rc::new(move || vec![(destination, "Other workspace".into())]);
        let moved = Rc::new(Cell::new(false));
        let moved_for_callback = moved.clone();
        callbacks.on_move_surface_to_workspace = Rc::new(RefCell::new(move |_, _, workspace| {
            assert_eq!(workspace, destination);
            moved_for_callback.set(true);
        }));
        let surface = PaneSurface::terminal("test", None);
        let (tab, label) = build_surface_tab_widget(PaneId::new(), &surface, true, &callbacks);
        let weak_tab = tab.downgrade();
        let window = gtk::Window::new();
        window.set_default_size(640, 480);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&tab));
        window.set_child(Some(&overlay));
        window.present();
        ready(|| tab.is_mapped() && tab.width() > 0 && tab.height() > 0).await;
        assert!(tab.is_mapped() && tab.width() > 0 && tab.height() > 0);
        let controllers = tab.observe_controllers();
        let click = (0..controllers.n_items())
            .find_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
            .unwrap();
        click.emit_by_name::<()>("pressed", &[&1i32, &10.0f64, &10.0f64]);
        let menu = overlay.last_child().and_downcast::<gtk::Stack>().unwrap();
        let weak_menu = menu.downgrade();
        {
            let move_button = menu
                .child_by_name("actions")
                .unwrap()
                .last_child()
                .and_downcast::<gtk::Button>()
                .unwrap();
            let picker = menu.child_by_name("workspaces").unwrap();
            let back = picker.first_child().and_downcast::<gtk::Button>().unwrap();
            ready(|| move_button.is_mapped()).await;
            move_button.emit_clicked();
            assert!(picker.is_mapped());
            back.emit_clicked();
            assert!(move_button.is_mapped());
            move_button.emit_clicked();
            assert!(picker.is_mapped());
            let destination_button = picker
                .last_child()
                .and_downcast::<gtk::ScrolledWindow>()
                .unwrap()
                .child()
                .and_downcast::<gtk::Viewport>()
                .unwrap()
                .child()
                .unwrap()
                .first_child()
                .and_downcast::<gtk::Button>()
                .unwrap();
            destination_button.emit_clicked();
            assert!(moved.get());
        }
        drop(menu);
        ready(|| weak_menu.upgrade().is_none()).await;
        drop(click);
        drop(controllers);
        gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        window.destroy();
        drop(window);
        drop(overlay);
        drop(label);
        drop(tab);
        drop(callbacks);
        // GTK finishes destroying the window and the menu's window controllers
        // from idle callbacks, which a busy main loop runs late.
        let _ = gtk::glib::future_with_timeout(Duration::from_secs(5), async {
            while weak_tab.upgrade().is_some() || weak_sentinel.upgrade().is_some() {
                gtk::glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            weak_tab.upgrade().is_none(),
            "tab controllers retained the tab"
        );
        assert!(
            weak_sentinel.upgrade().is_none(),
            "tab retained its callbacks"
        );
    }

    #[test]
    fn managed_agent_payload_is_scoped_versioned_and_cannot_copy_a_tab() {
        let identity = ManagedAgentDndPayload {
            version: 1,
            host: flowmux_config::paths::agent_host_socket(),
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
            source_tab: None,
        };
        let encode = |value: &ManagedAgentDndPayload| {
            format!(
                "{MANAGED_AGENT_DND_PREFIX}{}",
                serde_json::to_string(value).unwrap()
            )
        };
        let text = encode(&identity);
        let PaneDndPayload::ManagedAgent(parsed) = parse_pane_dnd_payload(&text).unwrap() else {
            panic!("expected managed identity")
        };
        assert_eq!(parsed.instance, identity.instance);
        assert_eq!(parsed.epoch, identity.epoch);
        assert!(parse_tab_dnd_payload(&text).is_err());
        let mut foreign = identity.clone();
        foreign.version = 2;
        assert!(parse_pane_dnd_payload(&encode(&foreign)).is_err());
        foreign = identity.clone();
        foreign.host = "/foreign/host.sock".into();
        assert!(parse_pane_dnd_payload(&encode(&foreign)).is_err());
        let mut json = serde_json::to_value(&identity).unwrap();
        json["surface"] = serde_json::json!(SurfaceId::new());
        assert!(parse_pane_dnd_payload(&format!("{MANAGED_AGENT_DND_PREFIX}{json}")).is_err());
        assert!(parse_pane_dnd_payload(&format!("{MANAGED_AGENT_DND_PREFIX}{{}}")).is_err());
        assert!(parse_pane_dnd_payload(&"x".repeat(TAB_DND_PAYLOAD_MAX + 1)).is_err());
    }

    #[test]
    fn parse_tab_dnd_payload_round_trips() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let payload = format!("{pane}|{surface}");

        let parsed = parse_tab_dnd_payload(&payload).expect("payload parses");
        assert_eq!(parsed.src_pane, pane);
        assert_eq!(parsed.src_surface, surface);
        assert!(parsed.surface.is_none());
    }

    #[test]
    fn agent_tab_drag_has_a_distinct_payload_without_a_surface_copy() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let text = format!("flowmux-agent-tab:{pane}|{surface}");
        let PaneDndPayload::AgentTab(parsed) = parse_pane_dnd_payload(&text).unwrap() else {
            panic!("agent rows must retain their pane-body drop semantics");
        };
        assert_eq!((parsed.src_pane, parsed.src_surface), (pane, surface));
        assert!(parsed.surface.is_none());
        assert!(parse_pane_dnd_payload("flowmux-agent-tab:not-an-id").is_err());
        assert!(parse_pane_dnd_payload("flowmux-agent-tab:").is_err());
    }

    #[test]
    fn parse_tab_dnd_payload_accepts_surface_model() {
        let pane = PaneId::new();
        let surface = PaneSurface::browser("Docs", "https://example.test".into());
        let payload = format!(
            "{pane}|{}|{}",
            surface.id,
            serde_json::to_string(&surface).unwrap()
        );

        let parsed = parse_tab_dnd_payload(&payload).expect("payload parses");
        assert_eq!(parsed.src_pane, pane);
        assert_eq!(parsed.src_surface, surface.id);
        let parsed_surface = parsed.surface.expect("surface model");
        assert_eq!(parsed_surface.title, "Docs");
        assert!(parse_tab_dnd_payload(&format!("{AGENT_TAB_DND_PREFIX}{payload}")).is_err());
    }

    #[test]
    fn tab_dnd_payload_string_includes_surface_model_for_fallback_drop_targets() {
        let pane = PaneId::new();
        let surface = PaneSurface::browser("Docs", "https://example.test".into());
        let payload = tab_dnd_payload_string(pane, surface.id, &surface);

        let parsed = parse_tab_dnd_payload(&payload).expect("payload parses");
        assert_eq!(parsed.src_pane, pane);
        assert_eq!(parsed.src_surface, surface.id);
        assert!(parsed.surface.is_some());
    }

    #[test]
    fn parse_tab_dnd_payload_rejects_plain_text() {
        assert!(parse_tab_dnd_payload("not a tab drag").is_err());
    }

    #[test]
    fn file_dnd_payload_builds_editor_surface_with_open_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("dragged|설정.rs");
        std::fs::write(&path, "fn main() {}\n").unwrap();
        let payload = format!("{FILE_DND_PREFIX}{}", serde_json::to_string(&path).unwrap());

        let PaneDndPayload::File(parsed) = parse_pane_dnd_payload(&payload).unwrap() else {
            panic!("file payload should parse as a file");
        };
        assert_eq!(parsed, path);
        assert!(file_dnd_content_provider(&path).is_some());

        let surface = editor_surface_for_file_drop(&path).unwrap();
        assert_eq!(surface.title, "dragged|설정.rs");
        let SurfaceKind::Editor {
            workspace_root,
            session,
        } = surface.kind
        else {
            panic!("file drop should create an editor surface");
        };
        let canonical = std::fs::canonicalize(path).unwrap();
        assert_eq!(workspace_root, canonical.parent().unwrap());
        assert_eq!(session.active_file.as_ref(), Some(&canonical));
        assert_eq!(session.open_files.len(), 1);
        assert_eq!(session.open_files[0].path, canonical);
    }

    #[test]
    fn file_dnd_rejects_non_editor_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("archive.zip");
        std::fs::write(&path, b"PK\0binary").unwrap();

        assert!(file_dnd_content_provider(&path).is_none());
        assert!(editor_surface_for_file_drop(&path).is_err());
    }

    #[test]
    fn drop_zone_partitions_pane_into_tab_right_and_down() {
        // top-left → tab
        assert!(matches!(drop_zone(0.2, 0.2), PaneDropZone::Tab));
        // top-right → split right
        assert!(matches!(drop_zone(0.8, 0.2), PaneDropZone::SplitRight));
        // bottom (either side) → split down
        assert!(matches!(drop_zone(0.2, 0.8), PaneDropZone::SplitDown));
        assert!(matches!(drop_zone(0.8, 0.8), PaneDropZone::SplitDown));
        // exact center counts as the lower half (split down)
        assert!(matches!(drop_zone(0.5, 0.5), PaneDropZone::SplitDown));
    }

    #[test]
    fn landed_drop_zone_prefers_visible_split_preview() {
        assert!(matches!(
            landed_drop_zone(PaneDropZone::SplitRight, Some(0.2), Some(0.2)),
            PaneDropZone::SplitRight
        ));
        assert!(matches!(
            landed_drop_zone(PaneDropZone::SplitDown, None, None),
            PaneDropZone::SplitDown
        ));
        assert!(matches!(
            landed_drop_zone(PaneDropZone::Tab, Some(0.8), Some(0.2)),
            PaneDropZone::SplitRight
        ));
    }

    #[test]
    fn pane_drop_zone_builds_move_or_split_commands() {
        let source = PaneId::new();
        let target = PaneId::new();
        let surface = SurfaceId::new();

        assert!(matches!(
            tab_drop_command_for_pane_zone(source, surface, None, target, PaneDropZone::Tab),
            TabDropCommand::MoveToPane {
                src_pane,
                surface: moved,
                dst_pane,
                target_index,
                ..
            } if src_pane == source
                && moved == surface
                && dst_pane == target
                && target_index == usize::MAX
        ));
        assert!(matches!(
            tab_drop_command_for_pane_zone(source, surface, None, target, PaneDropZone::SplitRight,),
            TabDropCommand::SplitIntoPane {
                direction: SplitDirection::Vertical,
                ..
            }
        ));
        assert!(matches!(
            tab_drop_command_for_pane_zone(source, surface, None, target, PaneDropZone::SplitDown,),
            TabDropCommand::SplitIntoPane {
                direction: SplitDirection::Horizontal,
                ..
            }
        ));
    }

    #[test]
    fn tab_drop_index_accounts_for_source_removal() {
        assert_eq!(tab_drop_final_index(2, false, Some(0)), 1);
        assert_eq!(tab_drop_final_index(2, true, Some(0)), 2);
        assert_eq!(tab_drop_final_index(0, false, Some(2)), 0);
        assert_eq!(tab_drop_final_index(0, true, Some(2)), 1);
        assert_eq!(tab_drop_final_index(3, true, None), 4);
    }

    #[test]
    fn unhandled_tab_drag_only_tears_off_outside_source_window() {
        assert!(should_tear_off_unhandled_drag(
            true, false, false, false, false,
        ));
        assert!(!should_tear_off_unhandled_drag(
            true, false, false, false, true,
        ));
    }

    #[test]
    fn handled_or_committed_tab_drag_never_tears_off() {
        assert!(!should_tear_off_unhandled_drag(
            false, false, false, false, false,
        ));
        assert!(!should_tear_off_unhandled_drag(
            true, true, false, false, false,
        ));
        assert!(!should_tear_off_unhandled_drag(
            true, false, true, false, false,
        ));
        assert!(!should_tear_off_unhandled_drag(
            true, false, false, true, false,
        ));
    }

    #[test]
    fn canceled_tab_drag_restores_full_visibility() {
        assert_eq!(tab_drag_visual_state(true), (1.0, true));
        assert_eq!(tab_drag_visual_state(false), (1.0, false));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn tab_reorder_uses_a_synchronous_drop_target() {
        let surface = PaneSurface::terminal("one", None);
        let callbacks = PaneCallbacks::noop_for_test();
        let (tab, _) = build_surface_tab_widget(PaneId::new(), &surface, true, &callbacks);
        let controllers = tab.observe_controllers();

        let has_sync_target = (0..controllers.n_items()).any(|index| {
            controllers
                .item(index)
                .is_some_and(|controller| controller.is::<gtk::DropTarget>())
        });
        let has_async_target = (0..controllers.n_items()).any(|index| {
            controllers
                .item(index)
                .is_some_and(|controller| controller.is::<gtk::DropTargetAsync>())
        });

        assert!(has_sync_target);
        assert!(!has_async_target);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn pane_body_uses_a_synchronous_drop_target() {
        let stack = gtk::Stack::new();
        let callbacks = PaneCallbacks::noop_for_test();
        attach_pane_body_dnd(
            &stack,
            PaneId::new(),
            Rc::new(Cell::new(PaneDropZone::None)),
            gtk::DrawingArea::new(),
            &callbacks,
        );
        let controllers = stack.observe_controllers();

        assert!((0..controllers.n_items()).any(|index| controllers
            .item(index)
            .is_some_and(|controller| controller.is::<gtk::DropTarget>())));
        assert!(!(0..controllers.n_items()).any(|index| controllers
            .item(index)
            .is_some_and(|controller| controller.is::<gtk::DropTargetAsync>())));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn detached_editor_is_reused_across_rerender() {
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let workspace = WorkspaceId::new();
        let options = flowmux_config::options::Options::default();
        let appearance = ResolvedTheme::load().editor_appearance(&options);
        let editor = EditorPane::new(
            pane,
            surface,
            "/tmp/재사용-워크스페이스".into(),
            flowmux_core::EditorSessionState::default(),
            appearance,
        )
        .expect("test editor pane should start");
        let root = editor.root.clone();

        let stack = gtk::Stack::new();
        stack.add_named(&root, Some(&surface.to_string()));
        let mut registry = PaneRegistry::default();
        registry.surface_stacks.insert(pane, stack);
        registry.surface_workspace.insert(surface, workspace);
        registry.editors.insert(surface, editor);

        registry.detach_workspace_editors(workspace);
        assert!(!registry.editors.contains_key(&surface));
        assert!(
            root.parent().is_none(),
            "detached editor must be unparented"
        );

        registry.clear_workspace(workspace);
        let reused = registry
            .take_reusable_editor(surface)
            .expect("detached editor should be reusable");
        assert_eq!(reused.root, root);
        assert!(registry.take_reusable_editor(surface).is_none());

        registry.pending_editor_reuse.insert(surface, reused);
        registry.discard_unused_detached_surfaces();
        assert!(registry.pending_editor_reuse.is_empty());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn editor_surface_moves_between_panes_with_live_handle() {
        let src = PaneId::new();
        let dst = PaneId::new();
        let surface = SurfaceId::new();
        let src_workspace = WorkspaceId::new();
        let dst_workspace = WorkspaceId::new();
        let options = flowmux_config::options::Options::default();
        let appearance = ResolvedTheme::load().editor_appearance(&options);
        let editor = EditorPane::new(
            src,
            surface,
            "/tmp/다국어-プロジェクト".into(),
            flowmux_core::EditorSessionState::default(),
            appearance,
        )
        .expect("test editor pane should start");
        let content = editor.root.clone().upcast::<gtk::Widget>();

        let src_stack = gtk::Stack::new();
        src_stack.add_named(&content, Some(&surface.to_string()));
        let src_tabs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let src_tab = gtk::Button::new().upcast::<gtk::Widget>();
        src_tabs.append(&src_tab);

        let mut registry = PaneRegistry::default();
        registry.surface_stacks.insert(src, src_stack);
        registry.surface_tabs.insert(src, vec![(surface, src_tab)]);
        registry.pane_tab_containers.insert(src, src_tabs);
        registry
            .surface_tab_labels
            .insert(surface, gtk::Label::new(Some("Editor")));
        registry.surface_workspace.insert(surface, src_workspace);
        registry.editors.insert(surface, editor);
        registry.activate_surface(src, surface);

        assert_eq!(registry.active_surface(src), Some(surface));
        assert_eq!(
            registry.active_editor(src).map(EditorPane::pane_id),
            Some(src)
        );

        let moving = registry
            .detach_surface_for_move(src, surface)
            .expect("editor surface should detach with its live handle");
        assert!(matches!(&moving.handle, MovingHandle::Editor(_)));
        assert!(registry.active_surface(src).is_none());
        assert!(!registry.editors.contains_key(&surface));

        registry.surface_stacks.insert(dst, gtk::Stack::new());
        registry
            .pane_tab_containers
            .insert(dst, gtk::Box::new(gtk::Orientation::Horizontal, 0));
        let dst_tab = gtk::Button::new().upcast::<gtk::Widget>();
        let dst_label = gtk::Label::new(Some("Editor"));
        assert!(registry
            .attach_moved_surface(dst, dst_workspace, moving, dst_tab, dst_label)
            .is_ok());

        let moved = registry.active_editor(dst).expect("moved editor is active");
        assert_eq!(moved.pane_id(), dst);
        assert_eq!(
            moved.workspace_root(),
            std::path::Path::new("/tmp/다국어-プロジェクト")
        );
        assert_eq!(registry.active_surface(dst), Some(surface));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn closing_surface_and_pane_release_surface_focus_controllers() {
        let workspace = tempfile::tempdir().unwrap();
        let options = flowmux_config::options::Options::default();
        let appearance = ResolvedTheme::load().editor_appearance(&options);
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let editor = EditorPane::new(
            pane,
            surface,
            workspace.path().to_path_buf(),
            flowmux_core::EditorSessionState::default(),
            appearance.clone(),
        )
        .unwrap();
        let stack = gtk::Stack::new();
        stack.add_named(&editor.root, Some(&surface.to_string()));
        let tab = gtk::Button::new().upcast::<gtk::Widget>();
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tabs.append(&tab);
        let focus = gtk::EventControllerFocus::new();
        editor.root.add_controller(focus.clone());

        let mut registry = PaneRegistry::default();
        registry.surface_stacks.insert(pane, stack);
        registry.surface_tabs.insert(pane, vec![(surface, tab)]);
        registry.pane_tab_containers.insert(pane, tabs);
        registry.editors.insert(surface, editor);
        registry
            .surface_focus_controllers
            .insert(surface, focus.clone());

        registry.detach_surface_widget(pane, surface);
        assert!(!registry.surface_focus_controllers.contains_key(&surface));
        assert!(focus.widget().is_none());

        let next_surface = SurfaceId::new();
        let next_editor = EditorPane::new(
            pane,
            next_surface,
            workspace.path().to_path_buf(),
            flowmux_core::EditorSessionState::default(),
            appearance,
        )
        .unwrap();
        let next_focus = gtk::EventControllerFocus::new();
        next_editor.root.add_controller(next_focus.clone());
        registry.surface_tabs.insert(
            pane,
            vec![(next_surface, gtk::Button::new().upcast::<gtk::Widget>())],
        );
        registry.editors.insert(next_surface, next_editor);
        registry
            .surface_focus_controllers
            .insert(next_surface, next_focus.clone());

        registry.forget_pane(pane);
        assert!(!registry
            .surface_focus_controllers
            .contains_key(&next_surface));
        assert!(next_focus.widget().is_none());
    }
}

/// Attach controllers that reorder or move surface tabs by drag and drop, and
/// open a new window only when a tab is released outside its source window.
///
/// - `DragSource`: serializes the (PaneId, SurfaceId) pair as a flowmux-only
///   MIME payload.
/// - `DropTarget`: dropping on another tab uses x position to choose
///   before/after, reordering within a pane or moving between panes.
fn set_tab_drag_visual_state(tab: &gtk::Box, dragging: bool) {
    // Keep opacity in CSS so a canceled gesture cannot leave the widget-level
    // opacity stacked with the drag class and make the tab nearly invisible.
    let (widget_opacity, has_drag_class) = tab_drag_visual_state(dragging);
    tab.set_opacity(widget_opacity);
    if has_drag_class {
        tab.add_css_class("flowmux-pane-tab-dragging");
    } else {
        tab.remove_css_class("flowmux-pane-tab-dragging");
    }
}

fn tab_drag_visual_state(dragging: bool) -> (f64, bool) {
    (1.0, dragging)
}

fn attach_tab_dnd_handlers(
    tab: &gtk::Box,
    pane_id: PaneId,
    surface: &PaneSurface,
    callbacks: &PaneCallbacks,
) {
    let surface_id = surface.id;
    #[cfg(target_os = "macos")]
    let drag_widget = tab.clone().upcast::<gtk::Widget>();
    #[cfg(not(target_os = "macos"))]
    let drag_widget = tab
        .first_child()
        .map(|child| child.upcast::<gtk::Widget>())
        .unwrap_or_else(|| tab.clone().upcast::<gtk::Widget>());
    let saw_tab_drop_target = callbacks.tab_drag_drop_seen.clone();
    let committed_tab_drop = callbacks.tab_drag_drop_committed.clone();
    let split_candidate = callbacks.tab_drag_split_candidate.clone();
    let opened_new_window = Rc::new(Cell::new(false));
    let native_views_suspend = Rc::new(RefCell::new(None));

    let drag_source = gtk::DragSource::new();
    drag_source.set_actions(gtk::gdk::DragAction::MOVE);
    // Observe the press before GtkButton's click gesture can claim a rename sequence.
    drag_source.set_propagation_phase(gtk::PropagationPhase::Capture);
    let surface_for_payload = surface.clone();
    drag_source.connect_prepare(move |_, _, _| {
        tracing::debug!(%pane_id, %surface_id, "tab drag prepare");
        Some(tab_dnd_content_provider(tab_dnd_payload_string(
            pane_id,
            surface_id,
            &surface_for_payload,
        )))
    });
    let tab_for_begin = tab.downgrade();
    let saw_target_for_begin = saw_tab_drop_target.clone();
    let committed_for_begin = committed_tab_drop.clone();
    let split_candidate_for_begin = split_candidate.clone();
    let opened_for_begin = opened_new_window.clone();
    let native_views_suspend_for_begin = native_views_suspend.clone();
    drag_source.connect_drag_begin(move |_, _| {
        let Some(tab_for_begin) = tab_for_begin.upgrade() else {
            return;
        };
        saw_target_for_begin.set(false);
        committed_for_begin.set(false);
        split_candidate_for_begin.borrow_mut().take();
        opened_for_begin.set(false);
        native_views_suspend_for_begin.borrow_mut().take();
        if let Some(window) = tab_for_begin.root().and_downcast::<gtk::Window>() {
            *native_views_suspend_for_begin.borrow_mut() =
                Some(crate::ui::browser_pane::suspend_native_browser_views_for_window(&window));
        }
        set_tab_drag_visual_state(&tab_for_begin, true);
    });
    let tab_for_end = tab.downgrade();
    let saw_target_for_end = saw_tab_drop_target.clone();
    let committed_for_end = committed_tab_drop.clone();
    let opened_for_end = opened_new_window.clone();
    let new_window_cb_for_end = callbacks.on_tab_drag_to_new_window.clone();
    let split_candidate_for_end = split_candidate.clone();
    let split_cb_for_end = callbacks.on_split_surface_into_pane.clone();
    let surface_for_end = surface.clone();
    let native_views_suspend_for_end = native_views_suspend.clone();
    drag_source.connect_drag_end(move |_, drag, delete_data| {
        let selected_action = drag.selected_action();
        let pointer_inside_origin = drag_pointer_is_inside_origin_surface(drag);
        tracing::debug!(
            %pane_id,
            %surface_id,
            delete_data,
            selected_action = ?selected_action,
            pointer_inside_origin,
            saw_tab_drop_target = saw_target_for_end.get(),
            "tab drag end"
        );
        if pointer_inside_origin && !committed_for_end.get() && !opened_for_end.get() {
            if let Some((target_pane, direction)) = split_candidate_for_end.borrow_mut().take() {
                saw_target_for_end.set(true);
                committed_for_end.set(true);
                opened_for_end.set(true);
                tracing::info!(
                    %pane_id,
                    %surface_id,
                    %target_pane,
                    ?direction,
                    "tab drag ended without a drop target; committing previewed split"
                );
                (split_cb_for_end.borrow_mut())(
                    pane_id,
                    surface_id,
                    Some(surface_for_end.clone()),
                    target_pane,
                    direction,
                );
            }
        }
        // Never close the source from GDK's delete_data hint alone. In-app
        // moves already mutate the store through an acknowledged command; a
        // late or unrelated MOVE hint must not destroy the original surface.
        // Outside the window only a drop a tab target took counts; a pane the drag merely
        // passed over must not keep the tab from tearing off.
        if should_tear_off_unhandled_drag(
            selected_action.is_empty(),
            delete_data,
            committed_for_end.get(),
            opened_for_end.get(),
            pointer_inside_origin,
        ) {
            opened_for_end.set(true);
            tracing::info!(
                %pane_id,
                %surface_id,
                "tab drag ended outside tab targets; opening new window"
            );
            (new_window_cb_for_end.borrow_mut())(pane_id, surface_id);
        }
        split_candidate_for_end.borrow_mut().take();
        saw_target_for_end.set(false);
        if let Some(tab) = tab_for_end.upgrade() {
            set_tab_drag_visual_state(&tab, false);
        }
        native_views_suspend_for_end.borrow_mut().take();
    });
    let tab_for_cancel = tab.downgrade();
    let saw_target_for_cancel = saw_tab_drop_target.clone();
    let committed_for_cancel = committed_tab_drop.clone();
    let new_window_cb = callbacks.on_tab_drag_to_new_window.clone();
    let opened_for_cancel = opened_new_window.clone();
    let split_candidate_for_cancel = split_candidate.clone();
    let split_cb_for_cancel = callbacks.on_split_surface_into_pane.clone();
    let surface_for_cancel = surface.clone();
    let native_views_suspend_for_cancel = native_views_suspend.clone();
    drag_source.connect_drag_cancel(move |_, drag, reason| {
        let selected_action = drag.selected_action();
        let pointer_inside_origin = drag_pointer_is_inside_origin_surface(drag);
        if let Some(tab) = tab_for_cancel.upgrade() {
            set_tab_drag_visual_state(&tab, false);
        }
        tracing::debug!(
            %pane_id,
            %surface_id,
            ?reason,
            selected_action = ?selected_action,
            pointer_inside_origin,
            saw_tab_drop_target = saw_target_for_cancel.get(),
            "tab drag cancel"
        );
        // A cancelled or failed accepted drop must never become a tear-off in drag_end.
        if reason != gtk::gdk::DragCancelReason::NoTarget {
            opened_for_cancel.set(true);
        }
        if pointer_inside_origin && !committed_for_cancel.get() && !opened_for_cancel.get() {
            if let Some((target_pane, direction)) = split_candidate_for_cancel.borrow_mut().take() {
                saw_target_for_cancel.set(true);
                committed_for_cancel.set(true);
                opened_for_cancel.set(true);
                tracing::info!(
                    %pane_id,
                    %surface_id,
                    %target_pane,
                    ?direction,
                    "tab drag canceled without a drop target; committing previewed split"
                );
                (split_cb_for_cancel.borrow_mut())(
                    pane_id,
                    surface_id,
                    Some(surface_for_cancel.clone()),
                    target_pane,
                    direction,
                );
            }
        }
        if matches!(reason, gtk::gdk::DragCancelReason::NoTarget)
            && should_tear_off_unhandled_drag(
                selected_action.is_empty(),
                false,
                committed_for_cancel.get(),
                opened_for_cancel.get(),
                pointer_inside_origin,
            )
        {
            opened_for_cancel.set(true);
            tracing::info!(
                %pane_id,
                %surface_id,
                "tab drag ended without a drop target; opening new window"
            );
            (new_window_cb.borrow_mut())(pane_id, surface_id);
        }
        split_candidate_for_cancel.borrow_mut().take();
        native_views_suspend_for_cancel.borrow_mut().take();
        false
    });
    // On macOS the native source can claim the pointer sequence without ever
    // delivering a drop over WKWebView-backed panes. Let the coordinate-based
    // fallback own that sequence instead.
    #[cfg(not(target_os = "macos"))]
    drag_widget.add_controller(drag_source);

    #[cfg(target_os = "macos")]
    install_macos_tab_drag_fallback(
        &drag_widget,
        tab,
        pane_id,
        surface,
        callbacks,
        saw_tab_drop_target.clone(),
        committed_tab_drop.clone(),
        opened_new_window.clone(),
    );

    let drop_target =
        gtk::DropTarget::new(gtk::glib::types::Type::STRING, gtk::gdk::DragAction::MOVE);
    drop_target.connect_accept(|target, drop| {
        if tab_drop_accepts(drop) {
            true
        } else {
            target.reject();
            false
        }
    });
    // Use motion x to choose the left or right half of the tab and place the
    // indicator. Drop logic uses the same x basis for final_index, so the blue
    // line marks the actual drop position. Hovering the left half of the first
    // tab signals "move to the front".
    let tab_for_motion = tab.downgrade();
    drop_target.connect_motion(move |_, x, _y| {
        let Some(tab_for_motion) = tab_for_motion.upgrade() else {
            return gtk::gdk::DragAction::empty();
        };
        let width = tab_for_motion.width();
        let after = if width > 0 {
            x > (width as f64) / 2.0
        } else {
            false
        };
        if after {
            tab_for_motion.remove_css_class("flowmux-pane-tab-drop-before");
            tab_for_motion.add_css_class("flowmux-pane-tab-drop-after");
        } else {
            tab_for_motion.remove_css_class("flowmux-pane-tab-drop-after");
            tab_for_motion.add_css_class("flowmux-pane-tab-drop-before");
        }
        gtk::gdk::DragAction::MOVE
    });
    let tab_for_leave = tab.downgrade();
    drop_target.connect_leave(move |_| {
        let Some(tab_for_leave) = tab_for_leave.upgrade() else {
            return;
        };
        tab_for_leave.remove_css_class("flowmux-pane-tab-drop-before");
        tab_for_leave.remove_css_class("flowmux-pane-tab-drop-after");
    });
    let target_pane = pane_id;
    let target_surface = surface_id;
    let tab_for_drop = tab.downgrade();
    let dispatch_tab_drop = callbacks.dispatch_tab_drop.clone();
    let position_of_surface_cb = callbacks.position_of_surface_in_pane.clone();
    let saw_target_for_drop = saw_tab_drop_target.clone();
    let committed_for_drop = committed_tab_drop.clone();
    let split_candidate_for_drop = split_candidate.clone();
    let is_ssh_pane = callbacks.is_ssh_pane.clone();
    drop_target.connect_drop(move |target, value, x, _y| {
        let external = external_tab_drop(target.current_drop());
        let Some(tab_for_drop) = tab_for_drop.upgrade() else {
            return false;
        };
        tracing::debug!(%target_pane, %target_surface, "tab drop fired");
        tab_for_drop.remove_css_class("flowmux-pane-tab-drop-before");
        tab_for_drop.remove_css_class("flowmux-pane-tab-drop-after");
        let payload = match value.get::<String>() {
            Ok(payload) => match parse_pane_dnd_payload(&payload) {
                Ok(payload) => payload.resolve_external_tab(external),
                Err(error) => {
                    tracing::warn!(error, "tab drop: payload invalid");
                    return false;
                }
            },
            Err(error) => {
                tracing::warn!(%error, "tab drop: payload was not text");
                return false;
            }
        };
        let (src_pane, src_surface, src_surface_model) = match payload {
            PaneDndPayload::ManagedAgent(payload) => {
                if is_ssh_pane(target_pane) {
                    return false;
                }
                saw_target_for_drop.set(true);
                if !external && committed_for_drop.replace(true) {
                    return false;
                }
                split_candidate_for_drop.borrow_mut().take();
                return dispatch_tab_drop(TabDropCommand::OpenManagedAgent {
                    payload,
                    dst_pane: target_pane,
                    tab_anchor: Some((target_surface, x > f64::from(tab_for_drop.width()) / 2.0)),
                })
                .is_some();
            }
            PaneDndPayload::Tab(payload) | PaneDndPayload::AgentTab(payload) => {
                saw_target_for_drop.set(true);
                if !external && committed_for_drop.replace(true) {
                    return false;
                }
                (payload.src_pane, payload.src_surface, payload.surface)
            }
            PaneDndPayload::File(path) => {
                if is_ssh_pane(target_pane) {
                    return false;
                }
                saw_target_for_drop.set(false);
                committed_for_drop.set(false);
                match file_drop_parts(&path) {
                    Ok((pane, surface, model)) => (pane, surface, Some(model)),
                    Err(error) => {
                        tracing::warn!(%error, path = %path.display(), "file drop rejected");
                        return false;
                    }
                }
            }
        };
        split_candidate_for_drop.borrow_mut().take();
        // Dropping a tab onto itself within the same pane is a no-op.
        if src_pane == target_pane && src_surface == target_surface {
            tracing::debug!(%src_surface, "tab drop: dropped onto self, ignoring");
            return false;
        }

        // If drop x is left of half the tab width, insert before the target;
        // otherwise insert after it. Since target_index is the final index,
        // count sibling positions in the parent GtkBox to find the target's
        // current index.
        let Some(parent) = tab_for_drop.parent() else {
            return false;
        };
        let mut target_index: usize = 0;
        let mut child = parent.first_child();
        while let Some(c) = child {
            if c == tab_for_drop.clone().upcast::<gtk::Widget>() {
                break;
            }
            target_index += 1;
            child = c.next_sibling();
        }

        let tab_width = tab_for_drop.width();
        let after = if tab_width > 0 {
            x > (tab_width as f64) / 2.0
        } else {
            false
        };

        // In the same box:
        // - When the source is left of the target (src_idx < target_index),
        //   "before target" means target_index - 1, and "after target" means target_index.
        // - When the source is right of the target (src_idx > target_index),
        //   "before target" means target_index, and "after target" means target_index + 1.
        // The final_index is computed after removing the source and inserting
        // next to target, using the source position exposed from PaneRegistry::surface_tabs.
        let src_index = (position_of_surface_cb)(target_pane, src_surface);
        let final_index = tab_drop_final_index(target_index, after, src_index);

        tracing::info!(
            %target_pane,
            %src_surface,
            %target_surface,
            target_index,
            src_index = ?src_index,
            final_index,
            after,
            "tab drop: dispatching reorder callback"
        );
        let command = if src_pane == target_pane {
            TabDropCommand::Reorder {
                pane: target_pane,
                surface: src_surface,
                target_index: final_index,
            }
        } else {
            TabDropCommand::MoveToPane {
                src_pane,
                surface: src_surface,
                surface_model: src_surface_model,
                dst_pane: target_pane,
                target_index: final_index,
            }
        };
        let Some(ack) = dispatch_tab_drop(command) else {
            tracing::warn!("tab drop: command bridge is unavailable");
            return false;
        };
        gtk::glib::MainContext::default().spawn_local(async move {
            match ack.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(%error, "tab drop: move rejected");
                }
                Err(error) => {
                    tracing::warn!(%error, "tab drop: move acknowledgement dropped");
                }
            }
        });
        true
    });
    tab.add_controller(drop_target);
}

fn drag_pointer_is_inside_origin_surface(drag: &gtk::gdk::Drag) -> bool {
    let origin = drag.surface();
    drag.device().surface_at_position().0.as_ref() == Some(&origin)
}

/// `took_drop`: a tab target in this window took the drop, which hovering over one does not.
fn should_tear_off_unhandled_drag(
    selected_action_empty: bool,
    delete_data: bool,
    took_drop: bool,
    opened_new_window: bool,
    pointer_inside_origin: bool,
) -> bool {
    selected_action_empty
        && !delete_data
        && !took_drop
        && !opened_new_window
        && !pointer_inside_origin
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn gdk_macos_surface_get_native_window(
        surface: *mut gtk::gdk::ffi::GdkSurface,
    ) -> *mut std::ffi::c_void;
}

/// Resolve the topmost native window before hit-testing GTK widgets in its coordinates.
#[cfg(target_os = "macos")]
pub(super) fn macos_tab_drag_point(
    root: &gtk::Widget,
    x: f64,
    y: f64,
) -> Option<(gtk::Widget, f64, f64)> {
    use gtk::glib::translate::ToGlibPtr;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSWindow;
    use objc2_foundation::NSPoint;
    let window = root.downcast_ref::<gtk::Window>()?;
    let surface = window.surface()?;
    let marker = MainThreadMarker::new()?;
    // SAFETY: mapped GDK macOS surfaces expose their live NSWindow on the GTK main thread.
    unsafe {
        let native =
            gdk_macos_surface_get_native_window(surface.to_glib_none().0).cast::<NSWindow>();
        let native = native.as_ref()?;
        let point = native.convertPointToScreen(NSPoint::new(
            x,
            native.contentView()?.frame().size.height - y,
        ));
        let number = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(point, 0, marker);
        for widget in gtk::Window::list_toplevels() {
            let Some(window) = widget.downcast_ref::<gtk::Window>() else {
                continue;
            };
            if !window.is_mapped() {
                continue;
            }
            let Some(surface) = window.surface() else {
                continue;
            };
            let target =
                gdk_macos_surface_get_native_window(surface.to_glib_none().0).cast::<NSWindow>();
            let Some(target) = target.as_ref() else {
                continue;
            };
            if target.windowNumber() != number {
                continue;
            }
            let point = target.convertPointFromScreen(point);
            return Some((
                widget,
                point.x,
                target.contentView()?.frame().size.height - point.y,
            ));
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn install_macos_tab_drag_fallback(
    drag_widget: &gtk::Widget,
    tab: &gtk::Box,
    pane_id: PaneId,
    surface: &PaneSurface,
    callbacks: &PaneCallbacks,
    saw_tab_drop_target: Rc<Cell<bool>>,
    committed_tab_drop: Rc<Cell<bool>>,
    opened_new_window: Rc<Cell<bool>>,
) {
    let gesture = gtk::GestureDrag::new();
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
    let drag_origin = Rc::new(Cell::new(None::<(f64, f64)>));
    let native_views_suspend = Rc::new(RefCell::new(None));

    let tab_for_begin = tab.downgrade();
    let saw_target_for_begin = saw_tab_drop_target.clone();
    let committed_for_begin = committed_tab_drop.clone();
    let opened_for_begin = opened_new_window.clone();
    let origin_for_begin = drag_origin.clone();
    gesture.connect_drag_begin(move |_, x, y| {
        let Some(tab_for_begin) = tab_for_begin.upgrade() else {
            return;
        };
        saw_target_for_begin.set(false);
        committed_for_begin.set(false);
        opened_for_begin.set(false);
        origin_for_begin.set(Some((x, y)));
        set_tab_drag_visual_state(&tab_for_begin, true);
    });

    let tab_for_update = tab.downgrade();
    let origin_for_update = drag_origin.clone();
    let preview_for_update = callbacks.tab_drag_preview.clone();
    let suspend_for_update = native_views_suspend.clone();
    gesture.connect_drag_update(move |_, dx, dy| {
        let Some((x, y)) = origin_for_update.get() else {
            return;
        };
        if dx.hypot(dy) < 8.0 {
            return;
        }
        let Some(tab) = tab_for_update.upgrade() else {
            return;
        };
        let Some(window) = tab.root().and_downcast::<gtk::Window>() else {
            return;
        };
        if suspend_for_update.borrow().is_none() {
            // Paint a still beneath GTK's preview instead of letting WKWebView cover it.
            *suspend_for_update.borrow_mut() =
                Some(crate::ui::browser_pane::suspend_native_browser_views_for_window(&window));
        }
        let root = window.upcast::<gtk::Widget>();
        let point = gtk::graphene::Point::new((x + dx) as f32, (y + dy) as f32);
        let point = tab
            .compute_point(&root, &point)
            .and_then(|p| macos_tab_drag_point(&root, f64::from(p.x()), f64::from(p.y())));
        preview_for_update(pane_id, point.as_ref().map(|(root, x, y)| (root, *x, *y)));
    });

    let tab_for_end = tab.downgrade();
    let resolve_pane = callbacks.pane_at_root_point.clone();
    let resolve_tab = callbacks.tab_at_root_point.clone();
    let position_of_surface = callbacks.position_of_surface_in_pane.clone();
    let dispatch_tab_drop = callbacks.dispatch_tab_drop.clone();
    let open_new_window = callbacks.on_tab_drag_to_new_window.clone();
    let return_to_main = callbacks.on_return_surface_to_main_window.clone();
    let surface_model = surface.clone();
    let surface_id = surface.id;
    let origin_for_end = drag_origin.clone();
    let saw_target_for_end = saw_tab_drop_target.clone();
    let committed_for_end = committed_tab_drop.clone();
    let opened_for_end = opened_new_window.clone();
    let preview_for_end = callbacks.tab_drag_preview.clone();
    let suspend_for_end = native_views_suspend.clone();
    gesture.connect_drag_end(move |_, dx, dy| {
        preview_for_end(pane_id, None);
        suspend_for_end.borrow_mut().take();
        if let Some(tab) = tab_for_end.upgrade() {
            set_tab_drag_visual_state(&tab, false);
        }
        if committed_for_end.get() || opened_for_end.get() {
            origin_for_end.take();
            return;
        }
        let Some((start_x, start_y)) = origin_for_end.take() else {
            return;
        };
        if dx.hypot(dy) < 8.0 {
            return;
        }
        let Some(tab_for_end) = tab_for_end.upgrade() else {
            return;
        };
        let Some(window) = tab_for_end.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let root = window.upcast::<gtk::Widget>();
        let point = gtk::graphene::Point::new((start_x + dx) as f32, (start_y + dy) as f32);
        let Some(point) = tab_for_end.compute_point(&root, &point) else {
            return;
        };
        let origin_x = f64::from(point.x());
        let origin_y = f64::from(point.y());
        let (root, root_x, root_y) =
            macos_tab_drag_point(&root, origin_x, origin_y).unwrap_or((root, origin_x, origin_y));
        let target_tab = resolve_tab(&root, root_x, root_y);
        let target_pane = resolve_pane(&root, root_x, root_y);
        let command = if let Some((target_pane, target_surface, target_index, after)) = target_tab {
            if pane_id == target_pane && surface_id == target_surface {
                return;
            }
            let src_index = (position_of_surface)(target_pane, surface_id);
            let final_index = tab_drop_final_index(target_index, after, src_index);
            if pane_id == target_pane {
                TabDropCommand::Reorder {
                    pane: target_pane,
                    surface: surface_id,
                    target_index: final_index,
                }
            } else {
                TabDropCommand::MoveToPane {
                    src_pane: pane_id,
                    surface: surface_id,
                    surface_model: Some(surface_model.clone()),
                    dst_pane: target_pane,
                    target_index: final_index,
                }
            }
        } else if let Some((target_pane, fx, fy)) = target_pane {
            let zone = drop_zone(fx, fy);
            tab_drop_command_for_pane_zone(
                pane_id,
                surface_id,
                Some(surface_model.clone()),
                target_pane,
                zone,
            )
        } else {
            if root
                .pick(root_x, root_y, gtk::PickFlags::DEFAULT)
                .is_some_and(|widget| {
                    let mut current = Some(widget);
                    while let Some(widget) = current {
                        if widget.is::<adw::StatusPage>() {
                            return true;
                        }
                        current = widget.parent();
                    }
                    false
                })
            {
                committed_for_end.set(true);
                (return_to_main.borrow_mut())(pane_id, surface_id);
                return;
            }
            if root_x < 0.0
                || root_y < 0.0
                || root_x >= f64::from(root.width())
                || root_y >= f64::from(root.height())
            {
                opened_for_end.set(true);
                (open_new_window.borrow_mut())(pane_id, surface_id);
            }
            return;
        };
        saw_target_for_end.set(true);
        committed_for_end.set(true);
        tracing::info!(
            %pane_id,
            %surface_id,
            "macOS tab drag fallback dispatching pane drop"
        );
        if let Some(ack) = dispatch_tab_drop(command) {
            gtk::glib::MainContext::default().spawn_local(async move {
                match ack.await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(%error, "macOS tab drop was rejected"),
                    Err(error) => {
                        tracing::warn!(%error, "macOS tab drop acknowledgement was dropped")
                    }
                }
            });
        } else {
            tracing::warn!("macOS tab drop command bridge is unavailable");
        }
    });

    let tab_for_cancel = tab.downgrade();
    let origin_for_cancel = drag_origin.clone();
    let preview_for_cancel = callbacks.tab_drag_preview.clone();
    gesture.connect_cancel(move |_, _| {
        preview_for_cancel(pane_id, None);
        native_views_suspend.borrow_mut().take();
        if let Some(tab) = tab_for_cancel.upgrade() {
            set_tab_drag_visual_state(&tab, false);
        }
        origin_for_cancel.take();
        saw_tab_drop_target.set(false);
        committed_tab_drop.set(false);
        opened_new_window.set(false);
    });

    drag_widget.add_controller(gesture);
}

/// Which pane-body region a tab drag is over, deciding the drop outcome and the
/// translucent preview shown on the pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneDropZone {
    /// Not hovering / no preview.
    None,
    /// Add as a tab at the end (top-left region).
    Tab,
    /// Split side-by-side, new pane on the right (right region).
    SplitRight,
    /// Split stacked, new pane below (bottom region).
    SplitDown,
}

impl PaneDropZone {
    fn split_direction(self) -> Option<SplitDirection> {
        match self {
            PaneDropZone::SplitRight => Some(SplitDirection::Vertical),
            PaneDropZone::SplitDown => Some(SplitDirection::Horizontal),
            PaneDropZone::None | PaneDropZone::Tab => None,
        }
    }
}

/// Map normalized pointer coordinates inside a pane to a drop zone: the bottom
/// half splits down, the upper-right splits right, the upper-left adds a tab.
fn drop_zone(fx: f64, fy: f64) -> PaneDropZone {
    if fy >= 0.5 {
        PaneDropZone::SplitDown
    } else if fx >= 0.5 {
        PaneDropZone::SplitRight
    } else {
        PaneDropZone::Tab
    }
}

fn landed_drop_zone(previewed: PaneDropZone, fx: Option<f64>, fy: Option<f64>) -> PaneDropZone {
    if previewed.split_direction().is_some() {
        return previewed;
    }

    match (fx, fy) {
        (Some(fx), Some(fy)) => drop_zone(fx, fy),
        _ => PaneDropZone::Tab,
    }
}

fn tab_drop_command_for_pane_zone(
    src_pane: PaneId,
    surface: SurfaceId,
    surface_model: Option<PaneSurface>,
    dst_pane: PaneId,
    zone: PaneDropZone,
) -> TabDropCommand {
    match zone {
        PaneDropZone::SplitRight => TabDropCommand::SplitIntoPane {
            src_pane,
            surface,
            surface_model,
            dst_pane,
            direction: SplitDirection::Vertical,
        },
        PaneDropZone::SplitDown => TabDropCommand::SplitIntoPane {
            src_pane,
            surface,
            surface_model,
            dst_pane,
            direction: SplitDirection::Horizontal,
        },
        PaneDropZone::Tab | PaneDropZone::None => TabDropCommand::MoveToPane {
            src_pane,
            surface,
            surface_model,
            dst_pane,
            target_index: usize::MAX,
        },
    }
}

pub(super) fn tab_drop_final_index(
    target_index: usize,
    after: bool,
    src_index: Option<usize>,
) -> usize {
    match (after, src_index) {
        (false, Some(source)) if source < target_index => target_index.saturating_sub(1),
        (false, _) => target_index,
        (true, Some(source)) if source < target_index => target_index,
        (true, _) => target_index.saturating_add(1),
    }
}

/// Make the body of a pane a drop target for tab drags. The region decides the
/// outcome: right → split side-by-side, bottom → split stacked, top-left → add a
/// tab at the end. A translucent overlay previews the split while dragging.
fn attach_pane_body_dnd(
    widget: &impl IsA<gtk::Widget>,
    pane_id: PaneId,
    zone: Rc<Cell<PaneDropZone>>,
    preview: gtk::DrawingArea,
    callbacks: &PaneCallbacks,
) {
    // Preview: track the pointer during the drag and repaint the overlay.
    let motion = gtk::DropControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let zone = zone.clone();
        let preview = preview.clone();
        let saw_drop_target = callbacks.tab_drag_drop_seen.clone();
        let split_candidate = callbacks.tab_drag_split_candidate.clone();
        motion.connect_motion(move |motion, x, y| {
            let Some(frame) = motion.widget() else {
                return;
            };
            if !motion.drop().is_some_and(|drop| tab_drop_accepts(&drop)) {
                // Other drags, such as text for a terminal, get no split preview.
                if zone.replace(PaneDropZone::None) != PaneDropZone::None {
                    preview.queue_draw();
                }
                return;
            }
            if !saw_drop_target.replace(true) {
                tracing::debug!(%pane_id, x, y, "tab drag seen by a pane body");
            }
            let (w, h) = (frame.width() as f64, frame.height() as f64);
            let agent_tab = motion
                .drop()
                .and_then(|drop| drop.drag())
                .is_some_and(|drag| {
                    drag.content()
                        .value(gtk::glib::types::Type::STRING)
                        .ok()
                        .and_then(|value| value.get::<String>().ok())
                        .is_some_and(|text| {
                            text.starts_with(AGENT_TAB_DND_PREFIX)
                                || text.starts_with(MANAGED_AGENT_DND_PREFIX)
                        })
                });
            let new = if agent_tab {
                PaneDropZone::Tab
            } else if w > 0.0 && h > 0.0 {
                drop_zone(x / w, y / h)
            } else {
                PaneDropZone::None
            };
            if let Some(direction) = new.split_direction() {
                *split_candidate.borrow_mut() = Some((pane_id, direction));
            } else {
                split_candidate.borrow_mut().take();
            }
            if zone.get() != new {
                zone.set(new);
                preview.queue_draw();
            }
        });
    }
    {
        let zone = zone.clone();
        let preview = preview.clone();
        let saw_drop_target = callbacks.tab_drag_drop_seen.clone();
        let committed_drop = callbacks.tab_drag_drop_committed.clone();
        let split_candidate = callbacks.tab_drag_split_candidate.clone();
        motion.connect_leave(move |_| {
            if !committed_drop.get() {
                if zone.get().split_direction().is_some() {
                    tracing::debug!(%pane_id, zone = ?zone.get(), "tab drag left a pane in a split zone");
                    saw_drop_target.set(true);
                } else {
                    split_candidate.borrow_mut().take();
                }
            }
            if zone.get() != PaneDropZone::None {
                zone.set(PaneDropZone::None);
                preview.queue_draw();
            }
        });
    }
    widget.add_controller(motion);

    let drop_target =
        gtk::DropTarget::new(gtk::glib::types::Type::STRING, gtk::gdk::DragAction::MOVE);
    drop_target.set_propagation_phase(gtk::PropagationPhase::Capture);
    drop_target.connect_accept(|target, drop| {
        if tab_drop_accepts(drop) {
            true
        } else {
            target.reject();
            false
        }
    });
    let dispatch_tab_drop = callbacks.dispatch_tab_drop.clone();
    let target_pane = pane_id;
    let saw_drop_target = callbacks.tab_drag_drop_seen.clone();
    let committed_drop = callbacks.tab_drag_drop_committed.clone();
    let split_candidate = callbacks.tab_drag_split_candidate.clone();
    let is_ssh_pane = callbacks.is_ssh_pane.clone();
    let attach_file_to_chat = callbacks.attach_file_to_chat.clone();
    drop_target.connect_drop(move |target, value, x, y| {
        let external = external_tab_drop(target.current_drop());
        let Some(frame) = target.widget() else {
            return false;
        };
        let (w, h) = (frame.width() as f64, frame.height() as f64);
        let mut landed = landed_drop_zone(
            zone.get(),
            (w > 0.0).then_some(x / w),
            (h > 0.0).then_some(y / h),
        );
        // Clear the preview now that the drop is committing.
        zone.set(PaneDropZone::None);
        preview.queue_draw();

        let payload = match value
            .get::<String>()
            .map_err(|error| format!("payload was not text: {error}"))
            .and_then(|payload| {
                parse_pane_dnd_payload(&payload)
                    .map_err(|error| format!("payload invalid: {error}"))
            }) {
            Ok(payload) => payload.resolve_external_tab(external),
            Err(error) => {
                tracing::warn!(%error, "pane-body tab drop: failed to read payload");
                return false;
            }
        };
        if matches!(&payload, PaneDndPayload::AgentTab(_)) {
            landed = PaneDropZone::Tab;
        }
        let (src_pane, src_surface, src_surface_model) = match payload {
            PaneDndPayload::ManagedAgent(payload) => {
                if is_ssh_pane(target_pane) {
                    return false;
                }
                saw_drop_target.set(true);
                if !external && committed_drop.replace(true) {
                    return false;
                }
                split_candidate.borrow_mut().take();
                return dispatch_tab_drop(TabDropCommand::OpenManagedAgent {
                    payload,
                    dst_pane: target_pane,
                    tab_anchor: None,
                })
                .is_some();
            }
            PaneDndPayload::Tab(payload) | PaneDndPayload::AgentTab(payload) => {
                saw_drop_target.set(true);
                if !external && committed_drop.replace(true) {
                    return false;
                }
                (payload.src_pane, payload.src_surface, payload.surface)
            }
            PaneDndPayload::File(path) => {
                if is_ssh_pane(pane_id) {
                    return false;
                }
                // A file dropped on a chat goes into its message rather than a new tab.
                if attach_file_to_chat(pane_id, &path) {
                    return true;
                }
                saw_drop_target.set(false);
                committed_drop.set(false);
                match file_drop_parts(&path) {
                    Ok((pane, surface, model)) => (pane, surface, Some(model)),
                    Err(error) => {
                        tracing::warn!(%error, path = %path.display(), "file drop rejected");
                        return false;
                    }
                }
            }
        };
        split_candidate.borrow_mut().take();
        let command = tab_drop_command_for_pane_zone(
            src_pane,
            src_surface,
            src_surface_model,
            target_pane,
            landed,
        );
        let Some(ack) = dispatch_tab_drop(command) else {
            tracing::warn!("pane-body tab drop: command bridge is unavailable");
            return false;
        };
        gtk::glib::MainContext::default().spawn_local(async move {
            match ack.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(%error, "pane-body tab drop: move rejected");
                }
                Err(error) => {
                    tracing::warn!(%error, "pane-body tab drop: move acknowledgement dropped");
                }
            }
        });
        true
    });
    widget.add_controller(drop_target);
}

/// Attach a single new surface to an already-rendered pane: appends a
/// tab to its tab bar, mounts the panel widget into the pane's stack,
/// records it in `registry`, and activates it. Returns `false` if the
/// pane has not been rendered yet (e.g. workspace not visible) — the
/// caller can fall back to a full re-render.
///
/// This path leaves existing tab/browser GTK widgets untouched, preserving
/// browser navigation state and terminal shell sessions in other panes.
pub fn attach_surface_to_pane(
    pane_id: PaneId,
    workspace: WorkspaceId,
    surface: &PaneSurface,
    callbacks: &PaneCallbacks,
    registry: Rc<RefCell<PaneRegistry>>,
    theme: Arc<ResolvedTheme>,
) -> Result<bool, String> {
    let (tabs, stack, frame) = {
        let r = registry.borrow();
        let Some(tabs) = r.pane_tab_containers.get(&pane_id).cloned() else {
            return Ok(false);
        };
        let Some(stack) = r.surface_stacks.get(&pane_id).cloned() else {
            return Ok(false);
        };
        let Some(frame) = r
            .pane_frames
            .get(&pane_id)
            .and_then(|w| w.downcast_ref::<gtk::Frame>().cloned())
        else {
            return Ok(false);
        };
        (tabs, stack, frame)
    };

    let (tab, label) = build_surface_tab_widget(pane_id, surface, true, callbacks);

    let widget = build_panel(
        pane_id,
        workspace,
        surface,
        Vec::new(),
        callbacks,
        registry.clone(),
        theme,
        frame,
    )?;
    tabs.append(&tab);
    stack.add_named(&widget, Some(&surface.id.to_string()));

    {
        let mut r = registry.borrow_mut();
        r.surface_tab_labels.insert(surface.id, label);
        r.surface_tabs
            .entry(pane_id)
            .or_default()
            .push((surface.id, tab.upcast::<gtk::Widget>()));
        r.activate_surface(pane_id, surface.id);
        r.refresh_tab_multi_class(pane_id);
    }
    Ok(true)
}

fn surface_tab(surface: &PaneSurface, active: bool) -> (gtk::Box, gtk::Label) {
    let tab = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tab.add_css_class("flowmux-pane-tab");
    if active {
        tab.add_css_class("active");
    }

    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("flowmux-pane-tab-main");
    button.set_tooltip_text(Some(&surface.title));
    button.set_focus_on_click(false);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let agent = surface.agent.as_ref().map(|agent| agent.name.as_str());
    row.append(&gtk::Image::from_icon_name(surface_tab_icon_name(
        &surface.kind,
        agent,
    )));
    let label = gtk::Label::new(Some(&surface.title));
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(18);
    label.set_tooltip_text(Some(&surface.title));
    row.append(&label);
    button.set_child(Some(&row));
    tab.append(&button);

    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.add_css_class("flowmux-pane-tab-close");
    close.set_tooltip_text(Some("Close tab"));
    close.set_focus_on_click(false);
    tab.append(&close);

    (tab, label)
}

/// Terminal and chat tabs show the icon of the agent running in them.
pub(crate) fn surface_tab_icon_name(kind: &SurfaceKind, agent: Option<&str>) -> &'static str {
    match (kind, agent) {
        (SurfaceKind::Chat { agent, .. }, _) => crate::builtin_icons::agent_icon_name(agent),
        (SurfaceKind::Terminal { .. } | SurfaceKind::SshTerminal { .. }, Some(agent)) => {
            crate::builtin_icons::agent_icon_name(agent)
        }
        (SurfaceKind::Terminal { .. } | SurfaceKind::SshTerminal { .. }, None) => {
            "utilities-terminal-symbolic"
        }
        (SurfaceKind::Browser { .. }, _) => "web-browser-symbolic",
        (SurfaceKind::Editor { .. }, _) => "text-x-generic-symbolic",
    }
}

fn pane_tool_button(icon_name: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon_name);
    button.add_css_class("flat");
    button.add_css_class("flowmux-pane-tool");
    button.set_tooltip_text(Some(tooltip));
    button.set_focus_on_click(false);
    button
}

fn pane_menu_button(pane_id: PaneId, callbacks: &PaneCallbacks) -> gtk::MenuButton {
    let button = gtk::MenuButton::new();
    button.set_icon_name("view-more-symbolic");
    button.add_css_class("flat");
    button.add_css_class("flowmux-pane-tool");
    button.set_tooltip_text(Some("Pane actions"));
    button.set_focus_on_click(false);

    let popover = gtk::Popover::new();
    popover.set_has_arrow(false);
    let items = gtk::Box::new(gtk::Orientation::Vertical, 0);
    items.set_margin_top(4);
    items.set_margin_bottom(4);

    let review = gtk::Button::with_label("Code Review");
    review.add_css_class("flat");
    review.set_halign(gtk::Align::Fill);
    if let Some(label) = review.child().and_downcast::<gtk::Label>() {
        label.set_xalign(0.0);
    }
    {
        let popover = popover.downgrade();
        let callback = callbacks.on_open_diff_review.clone();
        review.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            (callback.borrow_mut())(pane_id);
        });
    }
    items.append(&review);

    let close = gtk::Button::with_label("Close Pane");
    close.add_css_class("flat");
    close.set_halign(gtk::Align::Fill);
    close.set_hexpand(true);
    if let Some(label) = close.child().and_downcast::<gtk::Label>() {
        label.set_xalign(0.0);
    }
    {
        let popover = popover.downgrade();
        let callback = callbacks.on_close_pane.clone();
        close.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            (callback.borrow_mut())(pane_id);
        });
    }
    items.append(&close);
    let anchor = button.downgrade();
    popover.connect_show(move |popover| {
        if let Some(button) = anchor.upgrade() {
            crate::ui::popover_pos::anchor_at_click(popover, &button, 0.0, button.height() as f64);
        }
    });
    popover.set_child(Some(&items));
    crate::ui::popover_pos::set_menu_popover(&button, &popover);
    button
}

#[cfg(all(test, not(target_os = "macos")))]
mod pane_menu_tests {
    use super::*;

    #[gtk::test]
    fn pane_zoom_button_tracks_zoom_state() {
        let pane = PaneId::new();
        let frame = gtk::Frame::new(None);
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let button = pane_tool_button("view-fullscreen-symbolic", "Maximize pane");
        let mut registry = PaneRegistry::default();
        registry
            .pane_frames
            .insert(pane, frame.upcast::<gtk::Widget>());
        registry.pane_tab_containers.insert(pane, tabs);
        registry.register_pane_tool_button(
            pane,
            ActionId::TogglePaneZoom,
            "Maximize pane",
            button.clone(),
        );

        registry.set_pane_zoomed(pane, true);
        assert_eq!(button.icon_name().as_deref(), Some("view-restore-symbolic"));
        assert_eq!(button.tooltip_text().as_deref(), Some("Restore pane"));

        registry.set_pane_zoomed(pane, false);
        assert_eq!(
            button.icon_name().as_deref(),
            Some("view-fullscreen-symbolic")
        );
        assert_eq!(button.tooltip_text().as_deref(), Some("Maximize pane"));
    }

    #[gtk::test]
    fn pane_tool_tooltips_follow_the_installed_shortcuts() {
        let pane = PaneId::new();
        let zoom = pane_tool_button("view-fullscreen-symbolic", "Maximize pane");
        let split = pane_tool_button("flowmux-split-right-symbolic", "Split right");
        let mut registry = PaneRegistry::default();
        registry.register_pane_tool_button(
            pane,
            ActionId::TogglePaneZoom,
            "Maximize pane",
            zoom.clone(),
        );
        registry.register_pane_tool_button(
            pane,
            ActionId::SplitRight,
            "Split right",
            split.clone(),
        );

        // No application in tests → registration leaves the bare description.
        assert_eq!(zoom.tooltip_text().as_deref(), Some("Maximize pane"));

        registry.refresh_pane_tool_tooltips_with(|action| match action {
            ActionId::TogglePaneZoom => vec!["Ctrl+Shift+Z".to_string()],
            ActionId::SplitRight => vec!["Ctrl+Shift+Page Down".to_string(), "F5".to_string()],
            _ => Vec::new(),
        });
        assert_eq!(
            zoom.tooltip_text().as_deref(),
            Some("Maximize pane (Ctrl+Shift+Z)")
        );
        assert_eq!(
            split.tooltip_text().as_deref(),
            Some("Split right (Ctrl+Shift+Page Down, F5)")
        );

        // Rebinding to nothing drops the suffix again.
        registry.refresh_pane_tool_tooltips_with(|_| Vec::new());
        assert_eq!(zoom.tooltip_text().as_deref(), Some("Maximize pane"));
        assert_eq!(split.tooltip_text().as_deref(), Some("Split right"));

        // Removing the pane forgets its buttons.
        registry.pane_tool_buttons.remove(&pane);
        assert!(registry.pane_tool_buttons.is_empty());
    }

    #[gtk::test]
    fn pane_menu_actions_dispatch_the_owning_pane() {
        let pane = PaneId::new();
        let closed = Rc::new(RefCell::new(Vec::new()));
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.on_close_pane = {
            let closed = closed.clone();
            Rc::new(RefCell::new(move |pane| closed.borrow_mut().push(pane)))
        };

        let reviewed = Rc::new(RefCell::new(Vec::new()));
        callbacks.on_open_diff_review = {
            let reviewed = reviewed.clone();
            Rc::new(RefCell::new(move |pane| reviewed.borrow_mut().push(pane)))
        };

        let menu = pane_menu_button(pane, &callbacks);
        assert_eq!(menu.icon_name().as_deref(), Some("view-more-symbolic"));
        assert_eq!(menu.tooltip_text().as_deref(), Some("Pane actions"));

        let popover = menu
            .popover()
            .and_downcast::<gtk::Popover>()
            .expect("pane menu owns a popover");
        let items = popover
            .child()
            .and_downcast::<gtk::Box>()
            .expect("pane menu popover owns an item list");
        let review = items.first_child().and_downcast::<gtk::Button>().unwrap();
        assert_eq!(review.label().as_deref(), Some("Code Review"));
        review.emit_clicked();
        assert_eq!(&*reviewed.borrow(), &[pane]);

        let close = items
            .last_child()
            .and_downcast::<gtk::Button>()
            .expect("pane menu ends with the close action");
        assert_eq!(close.label().as_deref(), Some("Close Pane"));

        close.emit_clicked();
        assert_eq!(&*closed.borrow(), &[pane]);
    }
}

/// Build restored web content only when displayed or explicitly addressed by IPC.
pub(super) fn materialize_surface(
    registry: &Rc<RefCell<PaneRegistry>>,
    surface: SurfaceId,
) -> Result<(), String> {
    let deferred = registry.borrow_mut().deferred.remove(&surface);
    let Some(deferred) = deferred else {
        return Ok(());
    };
    let (pane, workspace, stack, frame) = {
        let r = registry.borrow();
        let pane = r
            .pane_for_surface(surface)
            .ok_or("deferred surface has no pane")?;
        (
            pane,
            r.surface_workspace[&surface],
            r.surface_stacks[&pane].clone(),
            r.pane_frames[&pane]
                .clone()
                .downcast::<gtk::Frame>()
                .map_err(|_| "deferred surface has no frame")?,
        )
    };
    let old = stack.child_by_name(&surface.to_string());
    let active = old.is_some() && stack.visible_child() == old;
    let result = build_panel(
        pane,
        workspace,
        &deferred.surface,
        Vec::new(),
        &deferred.callbacks,
        registry.clone(),
        deferred.theme,
        frame,
    );
    let (widget, error) = match result {
        Ok(widget) => (widget, None),
        Err(error) => {
            registry
                .borrow_mut()
                .surface_errors
                .insert(surface, error.clone());
            (failed_panel(error.clone()), Some(error))
        }
    };
    if let Some(old) = old {
        stack.remove(&old);
    }
    stack.add_named(&widget, Some(&surface.to_string()));
    if active {
        registry.borrow_mut().activate_surface(pane, surface);
    }
    error.map_or(Ok(()), Err)
}

fn failed_panel(error: String) -> gtk::Widget {
    tracing::warn!(%error, "could not create terminal surface");
    let label = gtk::Label::new(Some(&error));
    label.set_wrap(true);
    label.set_hexpand(true);
    label.set_vexpand(true);
    label.upcast()
}

fn build_panel(
    pane_id: PaneId,
    workspace: WorkspaceId,
    surface: &PaneSurface,
    argv: Vec<String>,
    callbacks: &PaneCallbacks,
    registry: Rc<RefCell<PaneRegistry>>,
    theme: Arc<ResolvedTheme>,
    frame: gtk::Frame,
) -> Result<gtk::Widget, String> {
    Ok(match &surface.kind {
        SurfaceKind::SshTerminal { .. } => super::window::ssh::build_ssh_panel(
            workspace, pane_id, surface, callbacks, registry, theme,
        )?,
        SurfaceKind::Terminal { cwd, shell } => {
            let reused = registry
                .borrow_mut()
                .pending_terminal_reuse
                .remove(&surface.id);
            let pane_terminal = if let Some(terminal) = reused {
                terminal.set_pane_id(pane_id);
                terminal
            } else {
                let opts = (callbacks.read_options)();
                let takeover = registry
                    .borrow_mut()
                    .pending_agent_takeovers
                    .remove(&surface.id);
                let managed = surface.agent_binding.is_some();
                let shell_alive = surface
                    .shell_binding
                    .filter(|_| !managed)
                    .map(|binding| (callbacks.host_execution_alive)(binding));
                // The shell an agent kept alive in the Host is shown again as it is.
                let kept_shell = surface
                    .shell_binding
                    .filter(|_| matches!(shell_alive, Some(Some(true) | None)));
                let inherited_shell = argv.first().map(String::as_str);
                let requested_shell = (!managed)
                    .then(|| {
                        preferred_shell(
                            shell.as_deref().or(inherited_shell),
                            opts.default_shell.as_deref(),
                        )
                    })
                    .flatten()
                    .map(str::to_string);
                let mut argv = match surface.agent_binding {
                    Some(binding) => agent_relay_argv(binding, takeover, &theme)?,
                    None => argv,
                };
                let mut resolved_shell = None;
                let mut shell_warning = None;
                if let Some(requested_shell) = requested_shell.as_deref() {
                    match flowmux_terminal::validate_shell_command(requested_shell) {
                        Ok(()) => {
                            resolved_shell = Some(requested_shell.to_string());
                            argv = vec![requested_shell.to_string()];
                        }
                        Err(error) => {
                            tracing::warn!(shell = requested_shell, %error, "configured shell is unavailable");
                            argv.clear();
                            shell_warning = Some(format!(
                                "flowmux: cannot start shell {requested_shell:?}: {error}\r\n\
                             Falling back to $SHELL.\r\n"
                            ));
                        }
                    }
                }
                // Match the per-PID socket that `flowmux::main` binds, so
                // PTYs inside this GUI window route their notifications
                // back to the SAME GUI even when multiple flowmux windows
                // are running. Same process ⇒ same path.
                let socket = flowmux_config::paths::runtime_socket_for_pid(std::process::id());
                let bundled_cli = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("flowmux")))
                    .filter(|p| p.exists());
                let extra_env = flowmux_terminal::agent_pty_env(
                    pane_id,
                    surface.id,
                    workspace,
                    &socket,
                    bundled_cli.as_deref(),
                );
                // Start the new terminal widget with the current font + zoom
                // options so a freshly spawned tab matches the live ones.
                let font = theme.terminal_font(&opts);
                let resume_command = take_restored_agent_shell_command(
                    surface.id,
                    opts.auto_resume_agent_sessions && !managed && kept_shell.is_none(),
                    flowmux_state::default_agent_session_store(),
                );
                #[cfg(target_os = "macos")]
                let resume_command = if managed {
                    None
                } else {
                    registry
                        .borrow_mut()
                        .pending_terminal_commands
                        .remove(&surface.id)
                        .or(resume_command)
                };
                let is_resuming_agent = resume_command.is_some();
                let mut resume_input = None;
                if let Some(command) = resume_command {
                    if is_flatpak_sandbox() {
                        // Flatpak's host-shell bridge needs to own the controlling
                        // terminal, so keep its normal spawn path and feed there.
                        argv = shell.clone().map(|s| vec![s]).unwrap_or_default();
                        resume_input = Some(format!("{command}\n"));
                    } else {
                        let shell = resolved_shell
                            .clone()
                            .or_else(|| argv.first().cloned())
                            .or_else(|| std::env::var("SHELL").ok())
                            .unwrap_or_else(|| "/bin/bash".into());
                        argv = resumed_agent_shell_argv(&shell, &command);
                    }
                }

                // Opening a kept shell from Agents is admitted like any explicit open.
                let shell_takeover = takeover.filter(|_| kept_shell.is_some());
                if !managed {
                    argv = hosted_shell_argv(kept_shell, shell_takeover, &theme, argv);
                }
                // VTE is the only terminal backend. GhosttyPane owns the
                // PTY + render; title/cwd changes are forwarded from inside it.
                // A managed relay starts in its agent's project: its terminal resolves relative
                // file links and reports its directory from there, as a tab running the agent does.
                let pane: PaneTerminal = GhosttyPane::spawn(
                    pane_id,
                    surface.id,
                    argv,
                    if managed {
                        cwd.clone().filter(|project| project.is_dir())
                    } else {
                        cwd.clone()
                    },
                    extra_env,
                    opts.scrollback_lines_or_default(),
                    callbacks.clone(),
                )?;
                if let Some((binding, takeover)) = kept_shell.zip(shell_takeover) {
                    let mut connection =
                        super::agent_connection::AgentConnection::new(binding, &pane.container);
                    connection.shell = true;
                    connection.takeover = Some(takeover);
                    connection.render(true, None);
                    *pane.agent_connection.borrow_mut() = Some(connection);
                }
                if let Some(binding) = surface.agent_binding {
                    pane.widget.set_input_enabled(false);
                    let mut connection =
                        super::agent_connection::AgentConnection::new(binding, &pane.container);
                    connection.takeover = takeover;
                    connection.project = cwd.clone();
                    *pane.agent_connection.borrow_mut() = Some(connection);
                }
                theme.apply_to_ghostty(&pane);
                pane.set_font(&font);
                pane.set_cursor_blink(opts.cursor_blink, opts.cursor_blink_interval_ms);
                pane.set_wheel_scroll_multiplier(opts.terminal_wheel_scroll_multiplier);
                pane.set_minimap(
                    opts.terminal_minimap_enabled,
                    opts.terminal_minimap_width,
                    opts.terminal_minimap_opacity,
                );
                if let Some(scrollback) = scrollback_to_restore(
                    opts.restore_terminal_scrollback && !managed && kept_shell.is_none(),
                    is_resuming_agent,
                    surface.scrollback.as_ref(),
                ) {
                    pane.restore_scrollback(scrollback);
                }
                if let Some(message) = shell_warning {
                    pane.show_message(&message);
                }
                if let Some(command) = resume_input {
                    let terminal = pane.clone();
                    gtk::glib::idle_add_local_once(move || {
                        if let Err(error) = terminal.write_input(command.as_bytes()) {
                            tracing::warn!(%error, "failed to start restored agent session");
                        }
                    });
                }
                pane
            };

            // Theme CSS uses this focus class to highlight the pane header.
            let frame_in = frame.downgrade();
            let frame_out = frame.downgrade();
            let focus = gtk::EventControllerFocus::new();
            focus.connect_enter(move |_| {
                if let Some(frame_in) = frame_in.upgrade() {
                    frame_in.add_css_class("focused");
                }
            });
            focus.connect_leave(move |_| {
                if let Some(frame_out) = frame_out.upgrade() {
                    frame_out.remove_css_class("focused");
                }
            });
            pane_terminal.add_controller(focus.clone());
            registry
                .borrow_mut()
                .set_surface_focus_controller(surface.id, focus);

            // The terminal widget is the pane's root; keeping the same root
            // instance alive preserves the running PTY child across split
            // tree changes.
            let widget = pane_terminal.root_widget();
            let mut r = registry.borrow_mut();
            r.terminals.insert(surface.id, pane_terminal);
            r.surface_workspace.insert(surface.id, workspace);
            widget
        }
        SurfaceKind::Browser { initial_url } => {
            let preview = initial_url
                .as_deref()
                .filter(|url| url.starts_with("flowmux-ssh-preview://"));
            let runtime = registry.borrow().ssh.get(&workspace).cloned();
            let preview_url = preview.and_then(|binding| {
                runtime
                    .as_ref()
                    .and_then(|r| r.borrow().preview_url(binding))
            });
            if preview.is_some() && preview_url.is_none() {
                registry
                    .borrow_mut()
                    .surface_workspace
                    .insert(surface.id, workspace);
                return Ok(gtk::Label::new(Some(
                    "SSH preview inactive — connect and enable its forwarding",
                ))
                .upcast());
            }
            let opts = (callbacks.read_options)();
            let reused = registry
                .borrow_mut()
                .pending_browser_reuse
                .remove(&surface.id)
                // Expired SSH previews cannot be revived on a new port lease.
                .filter(|browser| preview.is_none() || browser.root.is_sensitive());
            let pane = if let Some(browser) = reused {
                browser.set_pane_id(pane_id);
                browser
            } else {
                BrowserPane::new(
                    pane_id,
                    surface.id,
                    preview_url.as_deref().or(initial_url.as_deref()),
                    callbacks.clone(),
                    opts.default_browser_engine.clone(),
                    opts.persist_browser_session,
                )
            };
            if let Some(preview) = preview {
                if let Some(runtime) = runtime {
                    runtime.borrow_mut().register_preview(preview, pane.clone());
                }
            }
            // Apply the zoom option to the new browser tab immediately so
            // widgets created before apply_zoom still start in sync.
            pane.set_zoom_level(opts.zoom_factor());
            let browser_pane_id = pane.pane_id_handle();

            // Browser tabs use the same focus marker and on_focus callback.
            // on_focus updates WindowController.focused_pane, then
            // RefreshWindowTitle recomputes the window title from the new
            // active surface label.
            //
            // Attach the controller to BrowserPane.root, not web_view. A
            // BrowserPane contains the chrome row plus web_view; if only web_view
            // owns the controller, clicking the address bar makes web_view leave,
            // clears the .focused border, and never calls on_focus for the chrome
            // row. On root, GTK4 EventControllerFocus emits enter/leave for the
            // widget plus descendants, so focus moves between the chrome row and
            // web_view are ignored and leave fires only when focus exits the pane.
            let frame_in = frame.downgrade();
            let frame_out = frame.downgrade();
            let on_focus = callbacks.on_focus.clone();
            let focus = gtk::EventControllerFocus::new();
            focus.connect_enter(move |_| {
                let pane_id = browser_pane_id.get();
                tracing::debug!(%pane_id, "browser pane focus enter");
                if let Some(frame_in) = frame_in.upgrade() {
                    frame_in.add_css_class("focused");
                }
                (on_focus.borrow_mut())(pane_id);
            });
            focus.connect_leave(move |_| {
                if let Some(frame_out) = frame_out.upgrade() {
                    frame_out.remove_css_class("focused");
                }
            });
            pane.root.add_controller(focus.clone());
            registry
                .borrow_mut()
                .set_surface_focus_controller(surface.id, focus);

            let widget = pane.root.clone().upcast::<gtk::Widget>();
            let mut r = registry.borrow_mut();
            r.browsers.insert(surface.id, pane);
            r.surface_workspace.insert(surface.id, workspace);
            widget
        }
        SurfaceKind::Chat {
            agent,
            cwd,
            history_id,
        } => {
            let reused = registry.borrow_mut().pending_chat_reuse.remove(&surface.id);
            let chat = reused.unwrap_or_else(|| {
                super::chat_pane::ChatPane::new(
                    pane_id,
                    history_id.unwrap_or(surface.id),
                    agent,
                    cwd.clone(),
                    callbacks,
                )
            });
            chat.set_pane_id(pane_id);
            chat.set_surface_id(surface.id);
            let widget = chat.root.clone().upcast::<gtk::Widget>();
            let mut registry = registry.borrow_mut();
            registry.chats.insert(surface.id, chat);
            registry.surface_workspace.insert(surface.id, workspace);
            widget
        }
        SurfaceKind::Editor {
            workspace_root,
            session,
        } => {
            // A workspace rerender detaches live editors instead of
            // destroying them; adopt the detached widget so open documents
            // and unsaved edits survive the rebuild.
            let reused = registry.borrow_mut().take_reusable_editor(surface.id);
            let editor = if let Some(editor) = reused {
                editor.set_pane_id(pane_id);
                editor
            } else {
                let options = (callbacks.read_options)();
                let editor = match EditorPane::new(
                    pane_id,
                    surface.id,
                    workspace_root.clone(),
                    session.clone(),
                    theme.editor_appearance(&options),
                ) {
                    Ok(editor) => editor,
                    Err(error) => {
                        // A failed editor (e.g. the loopback asset server
                        // could not bind) must not take the whole app down;
                        // show the reason in the tab instead.
                        tracing::error!(%error, "failed to create editor surface");
                        let label =
                            gtk::Label::new(Some(&format!("The editor could not start: {error}")));
                        label.set_wrap(true);
                        label.set_hexpand(true);
                        label.set_vexpand(true);
                        let mut registry = registry.borrow_mut();
                        registry.surface_workspace.insert(surface.id, workspace);
                        return Ok(label.upcast::<gtk::Widget>());
                    }
                };
                editor
            };

            let on_focus_direction = callbacks.on_editor_focus_direction.clone();
            let on_close_surface = callbacks.on_close_surface.clone();
            let on_add_to_chat = callbacks.on_add_to_chat.clone();
            let surface_id = surface.id;
            editor.connect_pane_action(move |pane, action| match action {
                EditorPaneAction::Focus(direction) => {
                    (on_focus_direction.borrow_mut())(pane, direction);
                }
                EditorPaneAction::CloseTab => {
                    (on_close_surface.borrow_mut())(pane, surface_id);
                }
                EditorPaneAction::AddToChat(text) => {
                    (on_add_to_chat.borrow_mut())(pane, text);
                }
            });

            #[cfg(target_os = "macos")]
            {
                let on_focus = callbacks.on_focus.clone();
                editor.connect_native_focus(move |pane| {
                    (on_focus.borrow_mut())(pane);
                });
            }

            let frame_in = frame.downgrade();
            let frame_out = frame.downgrade();
            let on_focus = callbacks.on_focus.clone();
            let editor_pane_id = editor.clone();
            let focus = gtk::EventControllerFocus::new();
            focus.connect_enter(move |_| {
                if let Some(frame_in) = frame_in.upgrade() {
                    frame_in.add_css_class("focused");
                }
                (on_focus.borrow_mut())(editor_pane_id.pane_id());
            });
            focus.connect_leave(move |_| {
                if let Some(frame_out) = frame_out.upgrade() {
                    frame_out.remove_css_class("focused");
                }
            });
            editor.root.add_controller(focus.clone());

            let widget = editor.root.clone().upcast::<gtk::Widget>();
            let mut registry = registry.borrow_mut();
            registry.set_surface_focus_controller(surface.id, focus);
            registry.editors.insert(surface.id, editor);
            registry.surface_workspace.insert(surface.id, workspace);
            widget
        }
    })
}

fn preferred_shell<'a>(per_tab: Option<&'a str>, default: Option<&'a str>) -> Option<&'a str> {
    per_tab
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| default.map(str::trim).filter(|value| !value.is_empty()))
}

fn agent_relay_argv(
    binding: flowmux_core::AgentViewBinding,
    takeover: Option<super::agent_connection::AgentViewTakeover>,
    theme: &ResolvedTheme,
) -> Result<Vec<String>, String> {
    let cli = flowmux_terminal::find_flowmuxctl()
        .ok_or("Cannot reconnect Agent: flowmuxctl is unavailable")?;
    let mut argv = vec![
        cli.to_string_lossy().into_owned(),
        "--socket".into(),
        flowmux_config::paths::agent_host_socket()
            .to_string_lossy()
            .into_owned(),
        "agent-relay".into(),
        "--require-gui".into(),
        "--instance".into(),
        binding.instance.to_string(),
        "--epoch".into(),
        binding.epoch.to_string(),
    ];
    // The Host answers provider color queries with the colors this tab applies.
    argv.extend([
        "--colors".into(),
        serde_json::to_string(&theme.terminal_colors()).map_err(|error| error.to_string())?,
    ]);
    if let Some(takeover) = takeover {
        if let Some(previous) = takeover.previous {
            argv.extend([
                "--replace-lease".into(),
                previous.lease.to_string(),
                "--replace-generation".into(),
                previous.generation.to_string(),
            ]);
        }
        argv.extend(["--ready-token".into(), takeover.token.to_string()]);
    }
    Ok(argv)
}

/// Run a terminal's shell through the Agent Host relay so its agent outlives this window. The
/// relay falls back to running it directly.
fn hosted_shell_argv(
    kept: Option<flowmux_core::AgentViewBinding>,
    takeover: Option<super::agent_connection::AgentViewTakeover>,
    theme: &ResolvedTheme,
    argv: Vec<String>,
) -> Vec<String> {
    // Not in Flatpak, whose host-shell bridge has to own the terminal, nor with
    // FLOWMUX_LOCAL_TERMINALS. Only this build's helper knows how to run the shell.
    let cli = flowmux_terminal::find_own_flowmuxctl()
        .filter(|_| !is_flatpak_sandbox() && std::env::var_os("FLOWMUX_LOCAL_TERMINALS").is_none());
    let (Some(cli), Ok(colors)) = (cli, serde_json::to_string(&theme.terminal_colors())) else {
        return argv;
    };
    let mut relay = vec![
        cli.to_string_lossy().into_owned(),
        "--socket".into(),
        flowmux_config::paths::agent_host_socket()
            .to_string_lossy()
            .into_owned(),
        "agent-relay".into(),
        "--shell".into(),
        "--colors".into(),
        colors,
    ];
    if let Some(binding) = kept {
        relay.extend([
            "--instance".into(),
            binding.instance.to_string(),
            "--epoch".into(),
            binding.epoch.to_string(),
        ]);
    }
    if let Some(takeover) = takeover {
        // Shown by another window until now: this view takes that one's place.
        if let Some(previous) = takeover.previous {
            relay.extend([
                "--replace-lease".into(),
                previous.lease.to_string(),
                "--replace-generation".into(),
                previous.generation.to_string(),
            ]);
        }
        relay.extend([
            "--require-gui".into(),
            "--ready-token".into(),
            takeover.token.to_string(),
        ]);
    }
    relay.push("--".into());
    relay.extend(if argv.is_empty() {
        super::ghostty_pane::default_shell_argv()
    } else {
        argv
    });
    relay
}

fn take_restored_agent_shell_command(
    surface: SurfaceId,
    enabled: bool,
    store: Option<flowmux_state::AgentSessionStore>,
) -> Option<String> {
    enabled
        .then_some(store)
        .flatten()
        .and_then(|store| store.take_surface(surface).ok().flatten())
        .and_then(|session| session.shell_command())
}

/// Interactive, so the alias or function the user starts the agent with
/// applies to the resumed one too.
fn resumed_agent_shell_argv(shell: &str, command: &str) -> Vec<String> {
    // Login startup files can reorder PATH before an interactive -c command.
    let shell_command = format!(
        r#"if [ -n "${{FLOWMUX_AGENT_SHIM_DIR:-}}" ]; then export PATH="$FLOWMUX_AGENT_SHIM_DIR:$PATH"; fi; {command}; exec {} -l"#,
        shell_quote(shell)
    );
    vec![shell.into(), "-lic".into(), shell_command]
}

fn scrollback_to_restore(
    enabled: bool,
    is_resuming_agent: bool,
    scrollback: Option<&TerminalScrollback>,
) -> Option<&TerminalScrollback> {
    if !enabled || is_resuming_agent {
        return None;
    }
    scrollback
}

#[cfg(test)]
mod resume_tests {
    use super::*;

    #[test]
    fn terminal_and_chat_tabs_show_their_agent_icon() {
        let claude = crate::builtin_icons::agent_icon_name("claude");
        let terminal = PaneSurface::terminal("Terminal", None);
        assert_eq!(
            surface_tab_icon_name(&terminal.kind, None),
            "utilities-terminal-symbolic"
        );
        assert_eq!(
            surface_tab_icon_name(&terminal.kind, Some("claude")),
            claude
        );
        let chat = PaneSurface::chat("claude".into(), std::env::temp_dir());
        assert_eq!(surface_tab_icon_name(&chat.kind, None), claude);
        let browser = PaneSurface::browser("Browser", "about:blank".into());
        assert_eq!(
            surface_tab_icon_name(&browser.kind, Some("claude")),
            "web-browser-symbolic"
        );
    }

    #[test]
    fn per_tab_shell_overrides_default_and_empty_values_are_ignored() {
        assert_eq!(
            preferred_shell(Some(" /bin/dash "), Some("/bin/zsh")),
            Some("/bin/dash")
        );
        assert_eq!(preferred_shell(None, Some(" /bin/zsh ")), Some("/bin/zsh"));
        assert_eq!(
            preferred_shell(Some("  "), Some("/bin/sh")),
            Some("/bin/sh")
        );
        assert_eq!(preferred_shell(Some("  "), Some("  ")), None);
    }

    #[test]
    fn restored_agent_command_respects_setting_and_surface_binding() {
        let dir = tempfile::tempdir().unwrap();
        let store = flowmux_state::AgentSessionStore::new(dir.path().to_path_buf());
        let surface = SurfaceId::new();
        store.record("claude", surface, "session-1").unwrap();

        assert!(take_restored_agent_shell_command(surface, false, Some(store.clone())).is_none());
        assert!(store.lookup_surface(surface).is_some());
        let command =
            take_restored_agent_shell_command(surface, true, Some(store.clone())).unwrap();
        assert!(command.contains("then claude '--resume' 'session-1'"));
        assert!(store.lookup_surface(surface).is_none());
        assert!(take_restored_agent_shell_command(SurfaceId::new(), true, None).is_none());
    }

    #[test]
    fn resumed_agent_starts_as_hidden_shell_command_then_returns_to_login_shell() {
        let argv = resumed_agent_shell_argv("/bin/zsh", "resume-command");
        assert_eq!(argv[0], "/bin/zsh");
        assert_eq!(argv[1], "-lic");
        assert!(
            argv[2].ends_with("resume-command; exec '/bin/zsh' -l"),
            "resume text must be a shell argv, never terminal input"
        );
    }

    #[test]
    fn resumed_agent_restores_shim_path_after_shell_startup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("codex");
        std::fs::write(&shim, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let argv = resumed_agent_shell_argv("/bin/sh", "command -v codex; exit");
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &argv[2]])
            .env("PATH", "/usr/bin:/bin")
            .env("FLOWMUX_AGENT_SHIM_DIR", dir.path())
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            shim.to_str().unwrap()
        );
    }

    #[test]
    fn agent_resume_does_not_replay_scrollback_after_the_clear_sequence() {
        let scrollback = TerminalScrollback::from("old prompt\n\n\nold cursor");
        assert_eq!(
            scrollback_to_restore(true, false, Some(&scrollback)),
            Some(&scrollback)
        );
        assert_eq!(scrollback_to_restore(true, true, Some(&scrollback)), None);
        assert_eq!(scrollback_to_restore(false, false, Some(&scrollback)), None);
    }
}
