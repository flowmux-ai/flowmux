// SPDX-License-Identifier: GPL-3.0-or-later
//! Workspace sidebar (flowmux's vertical-tabs left panel).
//!
//! Layout:
//!
//! ```text
//! +----------------+
//! | [+] Workspaces |  native split header
//! +----------------+
//! | • workspace 1  |
//! | • workspace 2  |  scrollable workspace list
//! | • workspace 3  |
//! +----------------+
//! | Agents         |  resizable lower third
//! +----------------+
//! ```
//!
//! The header's `+` adds a workspace (Ctrl+N equivalent) and
//! the bell shows an in-process notification transcript. The list
//! rows expose hover-X close, color bar, right-click menu (rename /
//! recolor / close).

use crate::activity::{ActivityNowEntry, ActivityStore};
use crate::bridge::{Bridge, GtkCommand};
use crate::notifications::NotificationStore;
use crate::ui::notification_popover::NotificationPopover;
use crate::ui::update_banner::UpdateBanner;
use crate::ui::usage_popover::UsagePopover;
use crate::ui::workspace_view::{
    external_tab_drop, read_tab_dnd_payload_from_drop, tab_dnd_content_formats,
    tab_dnd_formats_accept_payload, MANAGED_AGENT_DND_MIME,
};
use crate::ui::{agent_icon, agent_status_css_class, agent_status_indicator};
use adw::prelude::*;
use flowmux_config::options::AgentSortMode;
use flowmux_core::{AgentStatus, PrState, SurfaceId, Workspace, WorkspaceId};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tokio::sync::oneshot;

type RowsCell = Rc<RefCell<Vec<(WorkspaceId, gtk::ListBoxRow)>>>;
type WorkspaceHoverHandler = Rc<dyn Fn(WorkspaceId, &gtk::Widget, bool)>;

const WORKSPACE_DND_MIME: &str = "application/x-flowmux-workspace";
const SIDEBAR_TREE_GUTTER_WIDTH: i32 = 14;
const ACTIVITY_PANEL_BOTTOM_PADDING_PX: i32 = 10;

#[derive(Default)]
struct ActivityPanelLayoutState {
    initialized: Cell<bool>,
    user_adjusted: Cell<bool>,
    updating_position: Cell<bool>,
    layout_pending: Cell<bool>,
    last_split_height: Cell<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TreeBranch {
    Middle,
    Last,
}

impl TreeBranch {
    fn for_position(has_following_sibling: bool) -> Self {
        if has_following_sibling {
            Self::Middle
        } else {
            Self::Last
        }
    }
}

/// Connector columns drawn before one metadata row. Each boolean represents
/// an ancestor depth and is true while that ancestor still has a following
/// sibling. `branch` describes the row at the current (last) depth.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TreeLine {
    ancestor_continuations: Vec<bool>,
    branch: TreeBranch,
}

impl TreeLine {
    fn top_level(has_following_sibling: bool) -> Self {
        Self {
            ancestor_continuations: Vec::new(),
            branch: TreeBranch::for_position(has_following_sibling),
        }
    }

    fn nested(ancestor_continues: bool, has_following_sibling: bool) -> Self {
        Self {
            ancestor_continuations: vec![ancestor_continues],
            branch: TreeBranch::for_position(has_following_sibling),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MetadataTreeRow {
    AgentHeader(usize),
    AgentStatus(usize),
    AgentPath(usize),
    Path(usize),
    Aux,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MetadataTreeRowLayout {
    row: MetadataTreeRow,
    line: TreeLine,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TreeSegment {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceRowDetails {
    pub(crate) agent_blocks: Vec<WorkspaceRowAgentBlock>,
    pub(crate) path_lines: Vec<String>,
}

impl WorkspaceRowDetails {
    pub(crate) fn path_only(lines: &[String]) -> Self {
        Self {
            agent_blocks: Vec::new(),
            path_lines: lines.iter().take(3).cloned().collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceRowAgentBlock {
    pub(crate) agent_name: String,
    pub(crate) status: AgentStatus,
    pub(crate) seen: bool,
    pub(crate) status_text: String,
    pub(crate) path: Option<String>,
    pub(crate) overflow_count: usize,
}

#[derive(Clone)]
pub struct Sidebar {
    pub header: adw::HeaderBar,
    pub root: gtk::Box,
    pub list: gtk::ListBox,
    rows: Rc<RefCell<Vec<(WorkspaceId, gtk::ListBoxRow)>>>,
    row_widgets: Rc<RefCell<HashMap<WorkspaceId, WorkspaceRowWidget>>>,
    workspace_click: Rc<super::click_refresh::ClickRefresh>,
    on_close: Rc<dyn Fn(WorkspaceId)>,
    on_new_ssh_workspace: Rc<dyn Fn()>,
    bell_button: gtk::MenuButton,
    notification_popover: Rc<NotificationPopover>,
    activity_panel: gtk::Box,
    activity_list: gtk::Box,
    activity_summary: gtk::Label,
    activity_rows: Rc<RefCell<HashMap<SurfaceId, ActivityRowWidget>>>,
    activity_click: Rc<super::click_refresh::ClickRefresh>,
    managed_agents: super::managed_agents::ManagedAgents,
    activity_split: gtk::Paned,
    activity_layout: Rc<ActivityPanelLayoutState>,
    activity_has_agents: Rc<Cell<bool>>,
    agent_bar_mode: Rc<Cell<bool>>,
    agent_bar_button: gtk::ToggleButton,
    agent_sort_mode: Rc<Cell<AgentSortMode>>,
    agent_sort_button: gtk::Button,
    usage_button: gtk::MenuButton,
    pub(crate) usage: Rc<UsagePopover>,
    notifications: NotificationStore,
    activities: ActivityStore,
    attentions: Rc<RefCell<HashSet<WorkspaceId>>>,
    notification_workspaces: Rc<RefCell<HashSet<WorkspaceId>>>,
    notification_badges: Rc<RefCell<HashMap<WorkspaceId, gtk::Box>>>,
    /// Workspace-level AI agent status rollups. The classes live on reused
    /// rows, so this map keeps membership idempotent across redraws.
    agent_status: Rc<RefCell<HashMap<WorkspaceId, AgentStatus>>>,
    bridge: Bridge,
    /// Last computed row detail per workspace. Kept so paths that do not know
    /// subtitle data, such as rename or color changes, can redraw a row without
    /// losing its current path/agent details. WindowController updates this via
    /// [`Sidebar::upsert_with_details`] after sync_workspace_label.
    subtitle_cache: Rc<RefCell<HashMap<WorkspaceId, WorkspaceRowDetails>>>,
    /// Live, ordered (id, name) snapshot including workspaces in other windows. Read
    /// synchronously by the pane tab "Move" submenu so it reflects the current
    /// workspace set and names at click time. Kept in sync by `upsert_inner`,
    /// `reorder`, and `remove`.
    titles: Rc<RefCell<Vec<(WorkspaceId, String)>>>,
    tab_drag_drop_seen: Rc<Cell<bool>>,
    tab_drag_drop_committed: Rc<Cell<bool>>,
    workspace_hover_handler: Rc<RefCell<Option<WorkspaceHoverHandler>>>,
    update_banner: UpdateBanner,
}

impl Sidebar {
    pub fn new<S, C, N>(
        on_select: S,
        on_close: C,
        on_new_ssh_workspace: N,
        bridge: Bridge,
        notifications: NotificationStore,
        activities: ActivityStore,
        tokio_handle: Option<tokio::runtime::Handle>,
        usage: Rc<UsagePopover>,
        agent_bar_mode: bool,
    ) -> Self
    where
        S: Fn(WorkspaceId) + 'static,
        C: Fn(WorkspaceId) + 'static,
        N: Fn() + 'static,
    {
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        // A single click activates a row (= switches workspace). With
        // this on we listen on `row-activated` instead of
        // `row-selected`; the latter also fires when GTK moves focus
        // by Tab traversal, which made plain Tab unintentionally
        // jump between workspaces.
        list.set_activate_on_single_click(true);
        list.add_css_class("navigation-sidebar");
        let workspace_click = Rc::new(super::click_refresh::ClickRefresh::tracking_aim(&list));

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vscrollbar_policy(gtk::PolicyType::Automatic);
        scroll.set_overlay_scrolling(false);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&list));

        let rows: Rc<RefCell<Vec<(WorkspaceId, gtk::ListBoxRow)>>> =
            Rc::new(RefCell::new(Vec::new()));

        let attentions: Rc<RefCell<HashSet<WorkspaceId>>> = Rc::new(RefCell::new(HashSet::new()));
        let rows_for_cb = rows.clone();
        let attentions_for_cb = attentions.clone();
        // `row-activated` fires only on click / Enter, never on Tab
        // focus traversal. That keeps Tab usable inside the terminal
        // and stops focus from silently flipping workspaces.
        list.connect_row_activated(move |_, row| {
            if let Some((id, list_row)) =
                rows_for_cb.borrow().iter().find(|(_, r)| r == row).cloned()
            {
                if attentions_for_cb.borrow_mut().remove(&id) {
                    list_row.remove_css_class("flowmux-attention");
                }
                on_select(id);
            }
        });

        let on_close: Rc<dyn Fn(WorkspaceId)> = Rc::new(on_close);
        let on_new_ssh_workspace: Rc<dyn Fn()> = Rc::new(on_new_ssh_workspace);
        let context_click = gtk::GestureClick::new();
        context_click.set_button(gtk::gdk::BUTTON_SECONDARY);
        let menu_bridge = bridge.clone();
        let new_ssh = on_new_ssh_workspace.clone();
        context_click.connect_pressed(move |gesture, _, x, y| {
            let Some(widget) = gesture.widget() else {
                return;
            };
            if !workspace_menu_target_allowed(
                &widget,
                widget.pick(x, y, gtk::PickFlags::DEFAULT),
                false,
            ) {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
            crate::ui::overlay_menu::show_at(
                &widget,
                x,
                y,
                workspace_creation_items(
                    &menu_bridge,
                    new_ssh.clone(),
                    workspace_window_id(&widget),
                ),
            );
        });
        scroll.add_controller(context_click);

        // ---- Native sidebar header ----
        let new_btn = gtk::Button::from_icon_name("list-add-symbolic");
        new_btn.set_tooltip_text(Some("New workspace (Ctrl+N)"));
        new_btn.set_widget_name("flowmux-new-workspace-button");
        new_btn.update_property(&[gtk::accessible::Property::Label("New workspace")]);
        let bridge_for_new = bridge.clone();
        new_btn.connect_clicked(move |button| {
            create_local_workspace(&bridge_for_new, workspace_window_id(button));
        });
        let creation_menu_btn = gtk::Button::from_icon_name("pan-down-symbolic");
        creation_menu_btn.set_widget_name("flowmux-workspace-creation-menu-button");
        creation_menu_btn.set_tooltip_text(Some("Workspace creation options"));
        creation_menu_btn.update_property(&[gtk::accessible::Property::Label(
            "Workspace creation options",
        )]);
        let menu_bridge = bridge.clone();
        let new_ssh = on_new_ssh_workspace.clone();
        creation_menu_btn.connect_clicked(move |button| {
            crate::ui::overlay_menu::show_at(
                button,
                0.0,
                f64::from(button.height()),
                workspace_creation_items(
                    &menu_bridge,
                    new_ssh.clone(),
                    workspace_window_id(button),
                ),
            );
        });
        let creation_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        creation_buttons.add_css_class("flowmux-workspace-creation-buttons");
        creation_buttons.append(&new_btn);
        creation_buttons.append(&creation_menu_btn);
        let bell_button = gtk::MenuButton::new();
        bell_button.set_icon_name("notifications-symbolic");
        bell_button.set_tooltip_text(Some("Notifications"));
        let notification_popover = NotificationPopover::new(notifications.clone(), bridge.clone());
        crate::ui::popover_pos::set_menu_popover(&bell_button, &notification_popover.popover);
        let header_title = gtk::Label::new(Some("Workspaces"));
        header_title.add_css_class("heading");
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(true);
        header.set_show_end_title_buttons(false);
        header.set_title_widget(Some(&header_title));
        header.pack_start(&creation_buttons);
        header.pack_end(&bell_button);

        // Route options through the bridge so the controller can present the window.
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        footer.add_css_class("flowmux-sidebar-toolbar");
        footer.set_margin_top(2);
        footer.set_margin_bottom(4);
        footer.set_margin_start(4);
        footer.set_margin_end(4);
        let options_btn = gtk::Button::from_icon_name("emblem-system-symbolic");
        options_btn.add_css_class("flat");
        options_btn.set_tooltip_text(Some("Options"));
        options_btn.set_focus_on_click(false);
        // Keep it small and dimmed instead of matching the sidebar's more
        // prominent buttons.
        options_btn.add_css_class("flowmux-sidebar-options");
        options_btn.set_halign(gtk::Align::Start);
        let bridge_for_options = bridge.clone();
        options_btn.connect_clicked(move |_| {
            let bridge = bridge_for_options.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::ShowOptionsDialog).await;
            });
        });
        footer.append(&options_btn);

        let footer_actions = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        footer_actions.set_halign(gtk::Align::Start);
        footer_actions.set_widget_name("flowmux-footer-actions");
        let footer_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&footer_actions)
            .build();
        footer_scroll.set_widget_name("flowmux-footer-actions-scroll");
        footer_scroll.set_tooltip_text(Some("Scroll to see more workspace actions"));
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let adjustment = footer_scroll.hadjustment();
        wheel.connect_scroll(move |_, dx, dy| {
            let delta = if dx.abs() > dy.abs() { dx } else { dy };
            adjustment.set_value(adjustment.value() + delta * 32.0);
            gtk::glib::Propagation::Stop
        });
        footer_scroll.add_controller(wheel);
        footer.append(&footer_scroll);

        let agent_bar_button = gtk::ToggleButton::new();
        agent_bar_button.set_icon_name("view-list-symbolic");
        agent_bar_button.add_css_class("flat");
        agent_bar_button.add_css_class("flowmux-sidebar-options");
        agent_bar_button.set_tooltip_text(Some("Agents bar"));
        agent_bar_button.update_property(&[gtk::accessible::Property::Label("Agents bar")]);
        agent_bar_button.set_focus_on_click(false);
        agent_bar_button.set_active(agent_bar_mode);
        agent_bar_button.set_widget_name("flowmux-agent-bar-button");
        footer_actions.append(&agent_bar_button);

        let flow_button = gtk::Button::from_icon_name("flowmux-session-flow-symbolic");
        flow_button.set_widget_name("flowmux-session-flow-button");
        flow_button.add_css_class("flat");
        flow_button.add_css_class("flowmux-sidebar-options");
        flow_button.set_tooltip_text(Some("Session Flow (Ctrl+Alt+B)"));
        flow_button.update_property(&[gtk::accessible::Property::Label("Session Flow")]);
        flow_button.set_focus_on_click(false);
        let flow_bridge = bridge.clone();
        flow_button.connect_clicked(move |_| {
            flow_bridge.send_from_ui(GtkCommand::SessionFlow(
                crate::ui::session_flow::FlowAction::ToggleActive,
            ));
        });
        footer_actions.append(&flow_button);

        let usage_bridge = bridge.clone();
        usage.connect_bar_clicked(move |enabled| {
            usage_bridge.send_from_ui(GtkCommand::SetUsageBarEnabled { enabled });
        });
        let usage_bridge = bridge.clone();
        usage.connect_pins_changed(move |pins| {
            usage_bridge.send_from_ui(GtkCommand::SetUsageBarPins { pins });
        });
        usage
            .button()
            .set_tooltip_text(Some("AI usage (Ctrl+Alt+U)"));
        footer_actions.append(usage.button());
        let usage_button = usage.button().clone();

        let diff_btn = gtk::Button::from_icon_name("flowmux-diff-symbolic");
        diff_btn.add_css_class("flat");
        diff_btn.add_css_class("flowmux-sidebar-options");
        diff_btn.set_tooltip_text(Some("Toggle Code Review (Ctrl+Alt+E)"));
        diff_btn.update_property(&[gtk::accessible::Property::Label("Code Review")]);
        diff_btn.set_focus_on_click(false);
        diff_btn.set_widget_name("flowmux-diff-button");
        diff_btn.set_action_name(Some("win.open-diff-review"));
        footer_actions.append(&diff_btn);

        let workspace_overview_btn = gtk::Button::from_icon_name("view-grid-symbolic");
        workspace_overview_btn.add_css_class("flat");
        workspace_overview_btn.add_css_class("flowmux-sidebar-options");
        workspace_overview_btn.set_tooltip_text(Some("Workspace overview (Ctrl+Alt+K)"));
        workspace_overview_btn
            .update_property(&[gtk::accessible::Property::Label("Workspace overview")]);
        workspace_overview_btn.set_focus_on_click(false);
        workspace_overview_btn.set_widget_name("flowmux-workspace-overview-button");
        let bridge_for_overview = bridge.clone();
        workspace_overview_btn.connect_clicked(move |_| {
            let bridge = bridge_for_overview.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::ToggleWorkspaceOverview).await;
            });
        });
        footer_actions.append(&workspace_overview_btn);

        let worktree_btn = gtk::Button::from_icon_name("vcs-branch-symbolic");
        worktree_btn.add_css_class("flat");
        worktree_btn.set_tooltip_text(Some("Worktrees (Ctrl+Alt+W)"));
        worktree_btn.set_focus_on_click(false);
        worktree_btn.add_css_class("flowmux-sidebar-options");
        worktree_btn.set_halign(gtk::Align::End);
        worktree_btn.set_widget_name("flowmux-worktree-button");
        let bridge_for_worktrees = bridge.clone();
        worktree_btn.connect_clicked(move |_| {
            let bridge = bridge_for_worktrees.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::ToggleWorktreePanel { pane: None })
                    .await;
            });
        });
        footer_actions.append(&worktree_btn);

        // File browser toggle, immediately right of the worktree button. Sends
        // `None` so the window dispatcher targets the focused pane (the footer
        // has no pane context). Same Ctrl+Alt+F path.
        let file_browser_btn = gtk::Button::from_icon_name("folder-symbolic");
        file_browser_btn.add_css_class("flat");
        file_browser_btn.set_tooltip_text(Some("File browser (Ctrl+Alt+F)"));
        file_browser_btn.set_focus_on_click(false);
        file_browser_btn.add_css_class("flowmux-sidebar-options");
        file_browser_btn.set_halign(gtk::Align::End);
        file_browser_btn.set_widget_name("flowmux-file-browser-button");
        let bridge_for_files = bridge.clone();
        file_browser_btn.connect_clicked(move |_| {
            let bridge = bridge_for_files.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::ToggleFileBrowser { pane: None })
                    .await;
            });
        });
        footer_actions.append(&file_browser_btn);

        let search_btn = gtk::Button::from_icon_name("system-search-symbolic");
        search_btn.add_css_class("flat");
        search_btn.add_css_class("flowmux-sidebar-options");
        search_btn.set_tooltip_text(Some("Search all terminals (Ctrl+Alt+Shift+F)"));
        search_btn.update_property(&[gtk::accessible::Property::Label("Search all terminals")]);
        search_btn.set_focus_on_click(false);
        search_btn.set_widget_name("flowmux-terminal-output-search-button");
        search_btn.set_action_name(Some("win.search-all-terminals"));
        footer_actions.append(&search_btn);

        let session_btn = gtk::Button::from_icon_name("document-open-recent-symbolic");
        session_btn.add_css_class("flat");
        session_btn.add_css_class("flowmux-sidebar-options");
        session_btn.set_tooltip_text(Some("Agent sessions (Ctrl+Alt+J)"));
        session_btn.update_property(&[gtk::accessible::Property::Label("Agent sessions")]);
        session_btn.set_focus_on_click(false);
        session_btn.set_widget_name("flowmux-session-button");
        session_btn.set_action_name(Some("win.toggle-session-panel"));
        footer_actions.append(&session_btn);

        // Self-update banner. Hidden until the background release check
        // finds a newer tag; the banner owns its own check/install wiring.
        let update_banner = UpdateBanner::new(tokio_handle);

        let office_btn = gtk::Button::from_icon_name("user-home-symbolic");
        office_btn.add_css_class("flat");
        office_btn.add_css_class("flowmux-sidebar-options");
        office_btn.set_widget_name("flowmux-agent-office-button");
        office_btn.set_tooltip_text(Some("AgentOffice (Ctrl+Alt+O)"));
        office_btn.update_property(&[gtk::accessible::Property::Label("AgentOffice")]);
        let office_bridge = bridge.clone();
        office_btn.connect_clicked(move |_| {
            let bridge = office_bridge.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::ToggleAgentOffice).await;
            });
        });

        let activity_panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let (activity_list_root, activity_list, agent_sort_button, activity_summary) =
            activity_list(&office_btn);
        let activity_click = Rc::new(super::click_refresh::ClickRefresh::new(&activity_list));
        let agent_sort_mode = Rc::new(Cell::new(AgentSortMode::default()));
        show_agent_sort_mode(&agent_sort_button, agent_sort_mode.get());
        let agent_sort_mode_for_click = agent_sort_mode.clone();
        let bridge_for_sort = bridge.clone();
        agent_sort_button.connect_clicked(move |button| {
            let mode = agent_sort_mode_for_click.get().next();
            agent_sort_mode_for_click.set(mode);
            show_agent_sort_mode(button, mode);
            let bridge = bridge_for_sort.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::SetAgentSortMode { mode }).await;
            });
        });
        activity_panel.append(&activity_list_root);
        activity_panel.set_visible(false);

        let workspace_area = gtk::Box::new(gtk::Orientation::Vertical, 0);
        workspace_area.append(&scroll);
        workspace_area.append(update_banner.widget());

        let activity_split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_child(&workspace_area)
            .end_child(&activity_panel)
            .resize_start_child(true)
            .resize_end_child(false)
            .shrink_start_child(false)
            .shrink_end_child(true)
            .build();
        activity_split.add_css_class("flowmux-agents-split");

        let activity_panel_for_toggle = activity_panel.clone();
        let activity_split_for_toggle = activity_split.clone();
        let activity_layout = Rc::new(ActivityPanelLayoutState::default());
        let activity_panel_for_position = activity_panel.clone();
        let activity_layout_for_position = activity_layout.clone();
        activity_split.connect_position_notify(move |split| {
            let height = split.height();
            let previous_height = activity_layout_for_position
                .last_split_height
                .replace(height);
            if activity_layout_for_position.updating_position.get()
                || !activity_layout_for_position.initialized.get()
                || height <= 0
                || height != previous_height
                || !activity_panel_for_position.is_visible()
                || activity_layout_for_position.layout_pending.get()
            {
                return;
            }
            // At a stable allocation, a position change not initiated by our
            // pending layout is the user's divider adjustment.
            activity_layout_for_position.user_adjusted.set(true);
        });
        let activity_panel_for_resize = activity_panel.clone();
        let activity_layout_for_resize = activity_layout.clone();
        activity_split.connect_max_position_notify(move |split| {
            if activity_panel_for_resize.is_visible() {
                schedule_activity_panel_layout(
                    &activity_panel_for_resize,
                    split,
                    &activity_layout_for_resize,
                );
            }
        });
        let activity_layout_for_toggle = activity_layout.clone();
        let activity_has_agents = Rc::new(Cell::new(false));
        let activity_has_agents_for_toggle = activity_has_agents.clone();
        let agent_bar_mode = Rc::new(Cell::new(agent_bar_mode));
        let agent_bar_mode_for_toggle = agent_bar_mode.clone();
        let bridge_for_toggle = bridge.clone();
        agent_bar_button.connect_clicked(move |button| {
            let enabled = button.is_active();
            agent_bar_mode_for_toggle.set(enabled);
            set_activity_panel_visible(
                &activity_panel_for_toggle,
                &activity_split_for_toggle,
                &activity_layout_for_toggle,
                !enabled && activity_has_agents_for_toggle.get(),
            );
            let bridge = bridge_for_toggle.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::SetAgentBarMode { enabled })
                    .await;
            });
        });

        // ---- Sidebar body; the header is mounted by the window shell ----
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root_box.append(&activity_split);
        root_box.append(&footer);

        let managed_agents = super::managed_agents::ManagedAgents::new(gtk::Orientation::Vertical);
        activity_list.append(&managed_agents.root);
        Self {
            header,
            root: root_box,
            list,
            rows,
            row_widgets: Rc::new(RefCell::new(HashMap::new())),
            workspace_click,
            on_close,
            on_new_ssh_workspace,
            bell_button,
            notification_popover,
            activity_panel,
            activity_list,
            activity_summary,
            activity_rows: Rc::new(RefCell::new(HashMap::new())),
            activity_click,
            managed_agents,
            activity_split,
            activity_layout,
            activity_has_agents,
            agent_bar_mode,
            agent_bar_button,
            agent_sort_mode,
            agent_sort_button,
            usage_button,
            usage,
            notifications,
            activities,
            attentions,
            notification_workspaces: Rc::new(RefCell::new(HashSet::new())),
            notification_badges: Rc::new(RefCell::new(HashMap::new())),
            agent_status: Rc::new(RefCell::new(HashMap::new())),
            bridge,
            subtitle_cache: Rc::new(RefCell::new(HashMap::new())),
            titles: Rc::new(RefCell::new(Vec::new())),
            tab_drag_drop_seen: Rc::new(Cell::new(false)),
            tab_drag_drop_committed: Rc::new(Cell::new(false)),
            workspace_hover_handler: Rc::new(RefCell::new(None)),
            update_banner,
        }
    }

    pub(crate) fn update_banner(&self) -> UpdateBanner {
        self.update_banner.clone()
    }

    pub(crate) fn usage_button(&self) -> gtk::MenuButton {
        self.usage_button.clone()
    }

    /// Add or redraw a workspace row using cached subtitles. Used by paths
    /// that do not know subtitle data, such as rename or color changes; the
    /// subtitles stay at the last value supplied to [`Self::upsert_with_details`].
    pub fn upsert(&self, ws: &Workspace) {
        let cached = self.subtitle_cache.borrow().get(&ws.id).cloned();
        let details = cached.unwrap_or_default();
        self.upsert_inner(ws, &details);
    }

    pub(crate) fn upsert_with_details(&self, ws: &Workspace, details: WorkspaceRowDetails) {
        self.subtitle_cache
            .borrow_mut()
            .insert(ws.id, details.clone());
        self.upsert_inner(ws, &details);
    }

    /// Live, ordered (id, name) snapshot of all known workspaces. Read by
    /// the pane tab "Move" submenu so it always reflects the current set.
    pub fn workspace_titles(&self) -> Rc<RefCell<Vec<(WorkspaceId, String)>>> {
        self.titles.clone()
    }

    pub(super) fn workspace_color(&self, id: WorkspaceId) -> Option<String> {
        self.row_widgets
            .borrow()
            .get(&id)?
            .render_state
            .color
            .clone()
    }

    pub(crate) fn share_tab_drag_drop_state(&mut self, source: &Sidebar) {
        (self.tab_drag_drop_seen, self.tab_drag_drop_committed) = source.tab_drag_drop_state();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn set_managed_drag_registry(
        &mut self,
        registry: &Rc<RefCell<super::workspace_view::PaneRegistry>>,
    ) {
        self.managed_agents.set_drag_registry(registry);
    }

    pub(crate) fn set_workspace_visible(&self, id: WorkspaceId, visible: bool) {
        if let Some((_, row)) = self
            .rows
            .borrow()
            .iter()
            .find(|(workspace, _)| *workspace == id)
        {
            row.set_visible(visible);
        }
    }

    pub(crate) fn tab_drag_drop_state(&self) -> (Rc<Cell<bool>>, Rc<Cell<bool>>) {
        (
            self.tab_drag_drop_seen.clone(),
            self.tab_drag_drop_committed.clone(),
        )
    }

    pub(crate) fn connect_workspace_hover<F>(&self, handler: F)
    where
        F: Fn(WorkspaceId, &gtk::Widget, bool) + 'static,
    {
        *self.workspace_hover_handler.borrow_mut() = Some(Rc::new(handler));
    }

    fn upsert_inner(&self, ws: &Workspace, details: &WorkspaceRowDetails) {
        {
            // Use the displayed title (custom name, else folder-derived name) so
            // the "Move" submenu matches what the side panel shows, including
            // after a rename or a cwd change.
            let title = ws.display_title().to_string();
            let mut titles = self.titles.borrow_mut();
            if let Some(entry) = titles.iter_mut().find(|(id, _)| *id == ws.id) {
                entry.1 = title;
            } else {
                titles.push((ws.id, title));
            }
        }
        let mut rows = self.rows.borrow_mut();
        if let Some((_, row)) = rows.iter().find(|(id, _)| *id == ws.id).cloned() {
            if let Some(row_widget) = self.row_widgets.borrow_mut().get_mut(&ws.id) {
                if self.workspace_click.is_pressed()
                    || row_widget.pending.is_some()
                    || (self.workspace_click.is_aiming() && !row_widget.keeps_height(ws, details))
                {
                    // A row above the pointer can resize and move the pressed or
                    // aimed-at row, so the click would land on its neighbour.
                    row_widget.pending = Some((ws.clone_without_scrollback(), details.clone()));
                    let row_widgets = Rc::downgrade(&self.row_widgets);
                    self.workspace_click.replace_pending(move || {
                        if let Some(row_widgets) = row_widgets.upgrade() {
                            for row in row_widgets.borrow_mut().values_mut() {
                                if let Some((ws, details)) = row.pending.take() {
                                    row.update(&ws, &details);
                                }
                            }
                        }
                    });
                } else {
                    row_widget.pending = None;
                    row_widget.update(ws, details);
                }
            }
            let status = self.agent_status.borrow().get(&ws.id).copied();
            apply_agent_status_class(&row, status);
            return;
        }
        let row = gtk::ListBoxRow::new();
        let row_widget = row_widget(
            ws,
            details,
            self.on_close.clone(),
            self.on_new_ssh_workspace.clone(),
            self.bridge.clone(),
            self.workspace_hover_handler.clone(),
        );
        row_widget
            .badge
            .set_visible(self.notification_workspaces.borrow().contains(&ws.id));
        self.notification_badges
            .borrow_mut()
            .insert(ws.id, row_widget.badge.clone());
        row.set_child(Some(&row_widget.root));
        let status = self.agent_status.borrow().get(&ws.id).copied();
        apply_agent_status_class(&row, status);
        attach_dnd_handlers(&row, ws.id, self.bridge.clone(), self.rows.clone());
        attach_tab_drop_to_row(
            &row,
            ws.id,
            self.bridge.clone(),
            self.tab_drag_drop_seen.clone(),
            self.tab_drag_drop_committed.clone(),
        );
        self.list.append(&row);
        rows.push((ws.id, row));
        self.row_widgets.borrow_mut().insert(ws.id, row_widget);
    }

    /// Apply a drag-and-drop result to the side panel by moving the visual row
    /// to a new index. Missing `id` is a no-op, and `target_index` is clamped
    /// to the last slot when it exceeds the length.
    pub fn reorder(&self, id: WorkspaceId, target_index: usize) {
        let mut rows = self.rows.borrow_mut();
        let Some(current) = rows.iter().position(|(rid, _)| *rid == id) else {
            return;
        };
        let len = rows.len();
        if len == 0 {
            return;
        }
        let target = target_index.min(len - 1);
        if current == target {
            return;
        }

        let (rid, row) = rows.remove(current);
        let was_selected = self.list.selected_row().as_ref() == Some(&row);
        // Detach the row widget from ListBox and insert the same widget at the
        // new position. `gtk::ListBox::insert(_, position)` appends when
        // position is -1 or beyond the length.
        self.list.remove(&row);
        self.list.insert(&row, target as i32);
        if was_selected {
            // A removed ListBoxRow keeps its selected flag even though the
            // ListBox no longer reports it as selected. Clear that stale flag
            // before selecting the reinserted row so GTK records it again.
            self.list.unselect_all();
            self.list.select_row(Some(&row));
        }
        rows.insert(target, (rid, row));
        {
            let mut titles = self.titles.borrow_mut();
            if let Some(cur) = titles.iter().position(|(tid, _)| *tid == id) {
                let entry = titles.remove(cur);
                let at = target.min(titles.len());
                titles.insert(at, entry);
            }
        }
    }

    pub fn remove(&self, id: WorkspaceId) {
        let mut rows = self.rows.borrow_mut();
        if let Some(idx) = rows.iter().position(|(wid, _)| *wid == id) {
            self.list.remove(&rows[idx].1);
            rows.remove(idx);
        }
        self.attentions.borrow_mut().remove(&id);
        self.notification_workspaces.borrow_mut().remove(&id);
        self.notification_badges.borrow_mut().remove(&id);
        self.row_widgets.borrow_mut().remove(&id);
        self.agent_status.borrow_mut().remove(&id);
        self.subtitle_cache.borrow_mut().remove(&id);
        self.titles.borrow_mut().retain(|(tid, _)| *tid != id);
    }

    pub fn select_workspace(&self, id: WorkspaceId) {
        if let Some((_, row)) = self.rows.borrow().iter().find(|(wid, _)| *wid == id) {
            self.list.select_row(Some(row));
            // A list box does not scroll to a row selected in code. A row
            // added in this main-loop turn has no allocation yet, so wait
            // for the frame that lays it out.
            if row.height() > 0 {
                scroll_row_into_view(row);
            } else {
                row.add_tick_callback(|row, _| {
                    if row.height() == 0 {
                        return gtk::glib::ControlFlow::Continue;
                    }
                    if row.is_selected() {
                        scroll_row_into_view(row);
                    }
                    gtk::glib::ControlFlow::Break
                });
            }
        }
    }

    pub fn selected_workspace(&self) -> Option<WorkspaceId> {
        let selected = self.list.selected_row()?;
        self.rows
            .borrow()
            .iter()
            .find_map(|(id, row)| (row == &selected).then_some(*id))
    }

    #[cfg(test)]
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn workspace_row_contains(&self, id: WorkspaceId, text: &str) -> bool {
        fn contains(widget: &gtk::Widget, text: &str) -> bool {
            if widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().as_str() == text)
            {
                return true;
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if contains(&widget, text) {
                    return true;
                }
                child = widget.next_sibling();
            }
            false
        }

        self.rows
            .borrow()
            .iter()
            .find(|(workspace, _)| *workspace == id)
            .and_then(|(_, row)| row.child())
            .is_some_and(|row| contains(&row, text))
    }

    /// Tint a workspace row to flag that an agent finished there.
    /// Cleared automatically when the user selects the row, and also
    /// when [`Self::clear_attention`] is called from a programmatic
    /// activation path (notification click, Alt+number, etc.).
    pub fn mark_attention(&self, id: WorkspaceId) {
        if self.attentions.borrow_mut().insert(id) {
            if let Some((_, row)) = self
                .rows
                .borrow()
                .iter()
                .find(|(wid, _)| *wid == id)
                .cloned()
            {
                row.add_css_class("flowmux-attention");
            }
        }
    }

    /// Drop the attention tint on `id` if present. Programmatic
    /// activation paths (notification click, Alt+number, focus
    /// shortcuts) call this so the row stops glowing once the user
    /// has been brought to the workspace, even when they did not
    /// click the side-panel row themselves.
    pub fn clear_attention(&self, id: WorkspaceId) {
        if self.attentions.borrow_mut().remove(&id) {
            if let Some((_, row)) = self
                .rows
                .borrow()
                .iter()
                .find(|(wid, _)| *wid == id)
                .cloned()
            {
                row.remove_css_class("flowmux-attention");
            }
        }
    }

    /// Show a compact unread dot on each workspace that currently owns an
    /// unread notification. Replacing the set also clears stale dots after a
    /// workspace/pane is focused or notifications are read elsewhere.
    pub fn set_notification_workspaces(&self, workspaces: &HashSet<WorkspaceId>) {
        *self.notification_workspaces.borrow_mut() = workspaces.clone();
        for (workspace, badge) in self.notification_badges.borrow().iter() {
            badge.set_visible(workspaces.contains(workspace));
        }
    }

    /// Reflect an AI agent's rolled-up status on the workspace row.
    /// `Blocked` and `Done` get stable row classes so CSS can distinguish them.
    pub fn set_agent_status(&self, id: WorkspaceId, status: Option<AgentStatus>) {
        let changed = match status {
            Some(status) => self.agent_status.borrow_mut().insert(id, status) != Some(status),
            None => self.agent_status.borrow_mut().remove(&id).is_some(),
        };
        if !changed {
            return;
        }
        if let Some((_, row)) = self
            .rows
            .borrow()
            .iter()
            .find(|(wid, _)| *wid == id)
            .cloned()
        {
            apply_agent_status_class(&row, status);
        }
    }

    /// Expose a cache copy so scenario tests can verify subtitle lines passed
    /// to [`Self::upsert_with_details`]. The side-panel row widget tree is a
    /// GTK object and awkward to read directly, so the cache is the source of truth.
    #[cfg(test)]
    #[cfg_attr(all(test, target_os = "macos"), allow(dead_code))]
    pub(crate) fn cached_subtitles(&self, id: WorkspaceId) -> Option<Vec<String>> {
        self.subtitle_cache
            .borrow()
            .get(&id)
            .map(|details| details.path_lines.clone())
    }

    #[cfg(test)]
    #[cfg_attr(all(test, target_os = "macos"), allow(dead_code))]
    pub(crate) fn cached_details(&self, id: WorkspaceId) -> Option<WorkspaceRowDetails> {
        self.subtitle_cache.borrow().get(&id).cloned()
    }

    pub fn refresh_notification_popover(&self) {
        let unread = self.notifications.unread_count();
        if unread > 0 {
            self.bell_button.add_css_class("accent");
        } else {
            self.bell_button.remove_css_class("accent");
        }
        self.bell_button
            .set_tooltip_text(Some(&format!("Notifications ({unread} unread)")));
        self.notification_popover.refresh();
    }

    pub fn refresh_activity_panel(
        &self,
        current: &[ActivityNowEntry],
        focused_surface: Option<SurfaceId>,
        workspace_color: impl Fn(WorkspaceId) -> Option<String>,
    ) {
        self.managed_agents.render(
            &self.bridge.agent_registry.borrow(),
            &self.bridge,
            self.tab_drag_drop_state(),
            workspace_color,
        );
        let has_agents = !current.is_empty() || self.managed_agents.root.get_visible();
        self.activity_has_agents.set(has_agents);
        let summary = flowmux_core::AgentAttentionSummary::from_attention(
            current
                .iter()
                .map(ActivityNowEntry::attention)
                .chain(self.managed_agents.attention()),
        );
        self.notification_popover.set_live_attention(summary);
        if self.activity_click.is_pressed() {
            let list = self.activity_list.downgrade();
            let rows = Rc::downgrade(&self.activity_rows);
            let heading = self.activity_summary.downgrade();
            let panel = self.activity_panel.downgrade();
            let split = self.activity_split.downgrade();
            let layout = self.activity_layout.clone();
            let bar_mode = self.agent_bar_mode.clone();
            let store = self.activities.clone();
            let current = current.to_vec();
            let bridge = self.bridge.clone();
            let drop_state = self.tab_drag_drop_state();
            self.activity_click.replace_pending(move || {
                let (Some(list), Some(rows), Some(heading), Some(panel), Some(split)) = (
                    list.upgrade(),
                    rows.upgrade(),
                    heading.upgrade(),
                    panel.upgrade(),
                    split.upgrade(),
                ) else {
                    return;
                };
                crate::ui::update_agent_attention_summary(&heading, summary);
                render_activity_rows(
                    &list,
                    &rows,
                    &store,
                    &current,
                    focused_surface,
                    bridge,
                    drop_state,
                );
                set_activity_panel_visible(&panel, &split, &layout, has_agents && !bar_mode.get());
            });
            return;
        }
        self.activity_click.clear_pending();
        crate::ui::update_agent_attention_summary(&self.activity_summary, summary);
        render_activity_rows(
            &self.activity_list,
            &self.activity_rows,
            &self.activities,
            current,
            focused_surface,
            self.bridge.clone(),
            self.tab_drag_drop_state(),
        );
        set_activity_panel_visible(
            &self.activity_panel,
            &self.activity_split,
            &self.activity_layout,
            has_agents && !self.agent_bar_mode.get(),
        );
    }

    pub(crate) fn set_agent_bar_mode(&self, enabled: bool) {
        self.agent_bar_mode.set(enabled);
        self.agent_bar_button.set_active(enabled);
        set_activity_panel_visible(
            &self.activity_panel,
            &self.activity_split,
            &self.activity_layout,
            !enabled && self.activity_has_agents.get(),
        );
    }

    pub(crate) fn set_agent_sort_mode(&self, mode: AgentSortMode) {
        self.agent_sort_mode.set(mode);
        show_agent_sort_mode(&self.agent_sort_button, mode);
    }

    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn activity_row_statuses(&self) -> Vec<(SurfaceId, String)> {
        self.activity_rows
            .borrow()
            .iter()
            .map(|(surface, row)| (*surface, row.entry.status_text.clone()))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn activity_panel_is_visible(&self) -> bool {
        self.activity_panel.is_visible()
    }
}

fn set_activity_panel_visible(
    panel: &gtk::Box,
    split: &gtk::Paned,
    layout: &Rc<ActivityPanelLayoutState>,
    visible: bool,
) {
    panel.set_visible(visible);
    if visible {
        schedule_activity_panel_layout(panel, split, layout);
    }
}

fn schedule_activity_panel_layout(
    panel: &gtk::Box,
    split: &gtk::Paned,
    layout: &Rc<ActivityPanelLayoutState>,
) {
    if layout.layout_pending.replace(true) {
        return;
    }
    let panel = panel.clone();
    let layout = layout.clone();
    split.add_tick_callback(move |split, _| {
        if !panel.is_visible() {
            // A hidden panel never allocates; stop instead of ticking forever.
            layout.layout_pending.set(false);
            return gtk::glib::ControlFlow::Break;
        }
        let total_height = split.height();
        if total_height <= 0 || panel.width() <= 0 {
            return gtk::glib::ControlFlow::Continue;
        }

        let (_, natural_height, _, _) = panel.measure(gtk::Orientation::Vertical, panel.width());
        let current_height = total_height.saturating_sub(split.position());
        let target_height = activity_panel_target_height(
            total_height,
            natural_height,
            current_height,
            layout.user_adjusted.get(),
        );

        layout.last_split_height.set(total_height);
        layout.updating_position.set(true);
        split.set_position(total_height.saturating_sub(target_height));
        layout.updating_position.set(false);
        layout.initialized.set(true);
        layout.layout_pending.set(false);
        gtk::glib::ControlFlow::Break
    });
}

fn activity_panel_target_height(
    total_height: i32,
    natural_height: i32,
    current_height: i32,
    user_adjusted: bool,
) -> i32 {
    let maximum_auto_height = total_height.max(0) / 3;
    let automatic_height = natural_height
        .saturating_add(ACTIVITY_PANEL_BOTTOM_PADDING_PX)
        .clamp(0, maximum_auto_height);
    if !user_adjusted {
        return automatic_height;
    }
    // A user height below the cap becomes the baseline until content outgrows
    // it. Above the cap, preserve the divider and let the list scroll there.
    if current_height > maximum_auto_height {
        current_height.min(total_height)
    } else {
        current_height.max(automatic_height)
    }
}

fn show_agent_sort_mode(button: &gtk::Button, mode: AgentSortMode) {
    let (icon, label) = match mode {
        AgentSortMode::Attention => (
            "dialog-warning-symbolic",
            "Sort: input, failures, results, then activity",
        ),
        AgentSortMode::Workspace => ("view-list-ordered-symbolic", "Sort: workspace order"),
        AgentSortMode::RecentlyFinished => (
            "view-sort-descending-symbolic",
            "Sort: recently finished first",
        ),
        AgentSortMode::OldestFinished => (
            "view-sort-ascending-symbolic",
            "Sort: longest finished first",
        ),
    };
    button.set_icon_name(icon);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
}

fn activity_list(office_button: &gtk::Button) -> (gtk::Widget, gtk::Box, gtk::Button, gtk::Label) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.set_margin_top(8);
    root.set_margin_bottom(8);
    root.set_margin_start(8);
    root.set_margin_end(8);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let title = gtk::Label::new(Some("Agents"));
    title.add_css_class("heading");
    title.set_halign(gtk::Align::Start);
    title.set_hexpand(true);
    header.append(&title);
    let sort_button = gtk::Button::new();
    sort_button.add_css_class("flat");
    sort_button.add_css_class("flowmux-sidebar-options");
    sort_button.set_focus_on_click(false);
    sort_button.set_widget_name("flowmux-agent-sort-button");
    header.append(office_button);
    header.append(&sort_button);
    header.append(&super::managed_agents::new_agent_button());
    root.append(&header);
    let summary = crate::ui::agent_attention_summary_label();
    root.append(&summary);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vscrollbar_policy(gtk::PolicyType::Automatic);
    scroll.set_overlay_scrolling(false);
    scroll.set_propagate_natural_height(true);
    scroll.set_vexpand(true);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    scroll.set_child(Some(&content));
    root.append(&scroll);
    (root.upcast(), content, sort_button, summary)
}

struct ActivityRowWidget {
    root: gtk::Box,
    button: gtk::Button,
    when: gtk::Label,
    summary: gtk::Label,
    entry: ActivityNowEntry,
    target: Rc<Cell<(WorkspaceId, flowmux_core::PaneId, SurfaceId)>>,
}

impl ActivityRowWidget {
    fn new(
        entry: &ActivityNowEntry,
        bridge: Bridge,
        drop_state: (Rc<Cell<bool>>, Rc<Cell<bool>>),
    ) -> Self {
        let button = gtk::Button::new();
        button.add_css_class("flat");
        button.add_css_class("flowmux-agent-bar-item");
        button.set_vexpand(false);
        button.set_valign(gtk::Align::Start);
        let (content, when, summary) = activity_row_content(entry);
        button.set_child(Some(&content));
        let target = Rc::new(Cell::new((entry.workspace, entry.pane, entry.surface)));
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // The row itself is the drag source, as in the horizontal Agents bar.
        let drag = gtk::DragSource::new();
        drag.set_actions(gtk::gdk::DragAction::MOVE);
        crate::ui::workspace_view::prepare_agent_tab_drag(&drag, &button, drop_state);
        let drag_target = target.clone();
        drag.connect_prepare(move |_, _, _| {
            let (_, pane, surface) = drag_target.get();
            Some(crate::ui::workspace_view::agent_tab_dnd_content_provider(
                pane, surface,
            ))
        });
        button.add_controller(drag);
        button.set_hexpand(true);
        root.append(&button);
        let click_target = target.clone();
        button.connect_clicked(move |_| {
            let (workspace, pane, surface) = click_target.get();
            let bridge = bridge.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::OpenActivityTarget {
                        workspace,
                        pane,
                        surface,
                    })
                    .await;
            });
        });
        Self {
            root,
            button,
            when,
            summary,
            entry: entry.clone(),
            target,
        }
    }

    fn update(&mut self, entry: &ActivityNowEntry, store: &ActivityStore, focused: bool) {
        if self.entry != *entry {
            let visual_status = |entry: &ActivityNowEntry| {
                crate::ui::agent_attention_visual_status(entry.status, entry.attention())
            };
            if self.entry.agent != entry.agent
                || self.entry.color != entry.color
                || visual_status(&self.entry) != visual_status(entry)
                || self.entry.seen != entry.seen
            {
                let (content, when, summary) = activity_row_content(entry);
                self.button.set_child(Some(&content));
                self.when = when;
                self.summary = summary;
            } else if self.entry.status_text != entry.status_text
                || self.entry.surface_label != entry.surface_label
            {
                self.summary
                    .set_label(&format!("{} · {}", entry.status_text, entry.surface_label));
            }
            self.entry = entry.clone();
        }
        self.target
            .set((entry.workspace, entry.pane, entry.surface));
        let when = store
            .since(entry.surface)
            .map(|at| format_relative_time(&at));
        self.when.set_label(when.as_deref().unwrap_or_default());
        self.when.set_visible(when.is_some());
        let tooltip = format!(
            "{}\n\n{}",
            flowmux_core::agent_status_tooltip(
                &entry.agent,
                &entry.status_text,
                entry.status_evidence,
                &entry.pending_waits,
            ),
            super::agent_lifetime_tooltip(entry.surface)
        );
        self.button.set_tooltip_text(Some(&tooltip));
        self.button
            .update_property(&[gtk::accessible::Property::Description(&tooltip)]);
        for (class, enabled) in [
            (
                "flowmux-agent-bar-working",
                entry.status == AgentStatus::Working,
            ),
            ("focused", focused),
        ] {
            if enabled {
                self.button.add_css_class(class);
            } else {
                self.button.remove_css_class(class);
            }
        }
    }
}

fn render_activity_rows(
    content: &gtk::Box,
    rows: &RefCell<HashMap<SurfaceId, ActivityRowWidget>>,
    store: &ActivityStore,
    current: &[ActivityNowEntry],
    focused_surface: Option<SurfaceId>,
    bridge: Bridge,
    drop_state: (Rc<Cell<bool>>, Rc<Cell<bool>>),
) {
    let mut rows = rows.borrow_mut();
    rows.retain(|surface, row| {
        let keep = current.iter().any(|entry| entry.surface == *surface);
        if !keep {
            content.remove(&row.root);
        }
        keep
    });
    let mut previous: Option<gtk::Widget> = None;
    for entry in current {
        let row = rows.entry(entry.surface).or_insert_with(|| {
            let row = ActivityRowWidget::new(entry, bridge.clone(), drop_state.clone());
            content.append(&row.root);
            row
        });
        row.update(entry, store, focused_surface == Some(entry.surface));
        // Reorder without detaching the button that owns keyboard focus.
        if row.root.prev_sibling() != previous {
            content.reorder_child_after(&row.root, previous.as_ref());
        }
        previous = Some(row.root.clone().upcast());
    }
}

fn activity_row_content(entry: &ActivityNowEntry) -> (gtk::Box, gtk::Label, gtk::Label) {
    let visual_status = crate::ui::agent_attention_visual_status(entry.status, entry.attention());
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_margin_top(2);
    row.set_margin_bottom(2);
    row.append(&color_bar(&entry.color));
    row.append(&agent_status_indicator(visual_status, entry.seen));

    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_hexpand(true);
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    heading.append(&agent_icon(&entry.agent));
    let agent = gtk::Label::new(Some(&entry.agent));
    agent.set_halign(gtk::Align::Start);
    agent.set_hexpand(true);
    agent.set_ellipsize(gtk::pango::EllipsizeMode::End);
    agent.add_css_class("caption-heading");
    heading.append(&agent);
    heading.append(&super::tab_bound_agent_label(entry.surface));
    let when = gtk::Label::new(None);
    when.set_ellipsize(gtk::pango::EllipsizeMode::End);
    when.add_css_class("caption");
    when.add_css_class("dim-label");
    heading.append(&when);
    text.append(&heading);

    let summary = gtk::Label::new(Some(&format!(
        "{} · {}",
        entry.status_text, entry.surface_label
    )));
    summary.set_halign(gtk::Align::Start);
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    summary.set_lines(3);
    summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
    summary.set_max_width_chars(44);
    summary.add_css_class("caption");
    summary.add_css_class(agent_status_css_class(visual_status, entry.seen));
    text.append(&summary);
    row.append(&text);
    (row, when, summary)
}

/// A Working agent's row shows the working icon, and status line ticks relabel
/// it without rebuilding the row.
#[cfg(test)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn check_workspace_row_status_ticks() {
    fn widgets(widget: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        out.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(current) = child {
            widgets(&current, out);
            child = current.next_sibling();
        }
    }
    let working_icons = |meta: &gtk::Box| {
        let mut all = Vec::new();
        widgets(meta.upcast_ref(), &mut all);
        all.into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Image>().ok())
            .filter(|icon| icon.icon_name().as_deref() == Some("process-working-symbolic"))
            .collect::<Vec<_>>()
    };
    let sidebar = Sidebar::new(
        |_| {},
        |_| {},
        || {},
        Bridge::new().0,
        NotificationStore::new(),
        ActivityStore::new(),
        None,
        UsagePopover::new(None),
        false,
    );
    let ws = Workspace {
        id: WorkspaceId::new(),
        name: "ws".into(),
        custom_title: None,
        location: flowmux_core::WorkspaceLocation::Local {
            root_dir: std::path::PathBuf::from("/tmp"),
        },
        git: None,
        listening_ports: Vec::new(),
        surfaces: Vec::new(),
        color: None,
    };
    let details = |status: AgentStatus, text: &str| WorkspaceRowDetails {
        agent_blocks: vec![WorkspaceRowAgentBlock {
            agent_name: "claude".into(),
            status,
            seen: true,
            status_text: text.into(),
            path: Some("~/src".into()),
            overflow_count: 0,
        }],
        path_lines: Vec::new(),
    };
    sidebar.upsert_with_details(&ws, details(AgentStatus::Working, "Thinking… (1s)"));
    let meta = sidebar.row_widgets.borrow()[&ws.id].meta.clone();
    assert_eq!(
        working_icons(&meta).len(),
        1,
        "a Working agent row shows one working icon"
    );

    sidebar.upsert_with_details(&ws, details(AgentStatus::Working, "Thinking… (2s)"));
    assert_eq!(
        sidebar.row_widgets.borrow()[&ws.id].meta,
        meta,
        "a status line tick rebuilt the row"
    );
    assert!(sidebar.workspace_row_contains(ws.id, "Thinking… (2s)"));
    assert!(!sidebar.workspace_row_contains(ws.id, "Thinking… (1s)"));

    sidebar.upsert_with_details(&ws, details(AgentStatus::Idle, "Response completed"));
    let meta = sidebar.row_widgets.borrow()[&ws.id].meta.clone();
    assert!(
        working_icons(&meta).is_empty(),
        "an idle agent row keeps no working icon"
    );
    assert!(sidebar.workspace_row_contains(ws.id, "Response completed"));
}

#[cfg(test)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) async fn check_stable_activity_rows() {
    let (bridge, rx) = Bridge::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_child(Some(&content));
    let window = gtk::Window::builder()
        .default_width(360)
        .default_height(220)
        .child(&scroll)
        .build();
    let rows = RefCell::new(HashMap::new());
    let store = ActivityStore::new();
    let mut current: Vec<_> = (0..24)
        .map(|i| ActivityNowEntry {
            status_evidence: None,
            pending_waits: Vec::new(),
            turn_outcome: None,
            agent: "test agent".into(),
            status: AgentStatus::Working,
            status_text: "Running tests".into(),
            seen: true,
            workspace: WorkspaceId::new(),
            pane: flowmux_core::PaneId::new(),
            surface: SurfaceId::new(),
            surface_label: format!("Task {i}"),
            color: "#abcdef".into(),
        })
        .collect();
    store.sort_entries(&mut current, AgentSortMode::Workspace);
    let surface = current[0].surface;
    render_activity_rows(
        &content,
        &rows,
        &store,
        &current,
        Some(surface),
        bridge.clone(),
        Default::default(),
    );
    window.present();
    let scroll_offset = 120.0;
    let adjustment = scroll.vadjustment();
    super::wait_for_agent_scroll_range(&scroll, &adjustment, scroll_offset).await;
    let button = rows.borrow()[&surface].button.clone();
    assert!(
        button.prev_sibling().is_none() && button.next_sibling().is_none(),
        "an agent row is one target for both opening and dragging"
    );
    let controllers = button.observe_controllers();
    assert!(
        (0..controllers.n_items()).any(|i| controllers
            .item(i)
            .is_some_and(|c| c.is::<gtk::DragSource>())),
        "the row itself starts the drag"
    );
    let retained_content = button.child().unwrap().downgrade();
    let indicator = button
        .child()
        .unwrap()
        .first_child()
        .unwrap()
        .next_sibling()
        .unwrap()
        .downgrade();
    assert!(button.grab_focus());
    assert!(button.is_focus());
    adjustment.set_value(scroll_offset);
    gtk::glib::timeout_future(std::time::Duration::from_millis(30)).await;
    let scroll_before = adjustment.value();
    assert!(
        (scroll_before - scroll_offset).abs() < 1.0,
        "test must start with the Agents list scrolled, got {scroll_before}"
    );
    current[0].status_text = "Reviewing patch".into();
    current[0].workspace = WorkspaceId::new();
    current[0].pane = flowmux_core::PaneId::new();
    let target = (current[0].workspace, current[0].pane, surface);
    render_activity_rows(
        &content,
        &rows,
        &store,
        &current,
        Some(surface),
        bridge.clone(),
        Default::default(),
    );
    gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
    let controllers = button.observe_controllers();
    let drag = (0..controllers.n_items())
        .find_map(|i| controllers.item(i)?.downcast::<gtk::DragSource>().ok())
        .expect("agent row drag source");
    let provider = drag
        .emit_by_name::<Option<gtk::gdk::ContentProvider>>("prepare", &[&0.0_f64, &0.0_f64])
        .expect("agent tab payload");
    let payload = provider
        .value(gtk::glib::Type::STRING)
        .unwrap()
        .get::<String>()
        .unwrap();
    let parsed = crate::ui::workspace_view::parse_tab_dnd_payload(&payload).unwrap();
    assert_eq!((parsed.src_pane, parsed.src_surface), (target.1, target.2));
    assert!(
        parsed.surface.is_none(),
        "agent drags must move the existing tab"
    );
    assert_eq!(content.first_child(), button.parent());
    assert!(
        button.is_focus(),
        "status refresh must preserve keyboard focus"
    );
    assert!(
        (adjustment.value() - scroll_before).abs() < 1.0,
        "status refresh moved the scroll position"
    );
    assert!(
        retained_content.upgrade() == button.child(),
        "text refresh must preserve content and status icon"
    );
    assert_eq!(
        indicator
            .upgrade()
            .and_downcast::<gtk::Image>()
            .unwrap()
            .icon_name()
            .as_deref(),
        Some("process-working-symbolic")
    );
    assert_eq!(
        rows.borrow()[&surface].summary.label(),
        "Reviewing patch · Task 0"
    );
    current[0].status = AgentStatus::Blocked;
    current[0].status_text = "Waiting for input".into();
    render_activity_rows(
        &content,
        &rows,
        &store,
        &current,
        Some(surface),
        bridge.clone(),
        Default::default(),
    );
    assert!(retained_content.upgrade().is_none());
    assert!(indicator.upgrade().is_none());
    assert!(rows.borrow()[&surface]
        .summary
        .has_css_class(agent_status_css_class(AgentStatus::Blocked, true)));
    assert!(button.is_focus());
    assert!(button.tooltip_text().unwrap().contains("Waiting for input"));
    current.rotate_left(1);
    render_activity_rows(
        &content,
        &rows,
        &store,
        &current,
        None,
        bridge.clone(),
        Default::default(),
    );
    assert_eq!(content.last_child(), button.parent());
    assert!(
        button.is_focus(),
        "reordering must keep keyboard focus on the same surface"
    );
    assert!(!button.has_css_class("focused"));
    button.emit_clicked();
    let command = gtk::glib::future_with_timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(command, GtkCommand::OpenActivityTarget { workspace, pane, surface }
        if (workspace, pane, surface) == target),
        "reused rows must route to the current location"
    );
    let removed = button.downgrade();
    drop(controllers);
    drop(drag);
    drop(button);
    render_activity_rows(
        &content,
        &rows,
        &store,
        &[],
        None,
        bridge,
        Default::default(),
    );
    assert!(content.first_child().is_none());
    assert!(rows.borrow().is_empty());
    gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
    assert!(
        removed.upgrade().is_none(),
        "ended surfaces must release their rows and handlers"
    );
    window.destroy();
}

fn format_relative_time(ts: &chrono::DateTime<chrono::Utc>) -> String {
    let seconds = chrono::Utc::now()
        .signed_duration_since(*ts)
        .num_seconds()
        .max(0);
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        _ => {
            let local: chrono::DateTime<chrono::Local> = (*ts).into();
            local.format("%m/%d").to_string()
        }
    }
}

/// Attach drag-and-drop controllers to one side-panel workspace row.
///
/// - `DragSource`: serializes the workspace ID as a UUID string in the
///   ContentProvider and dims the source row during drag.
/// - `DropTarget`: when dropped on another row, uses the drop y position to
///   choose above or below and sends [`GtkCommand::ReorderWorkspace`].
fn attach_dnd_handlers(row: &gtk::ListBoxRow, id: WorkspaceId, bridge: Bridge, rows: RowsCell) {
    let drag_source = gtk::DragSource::new();
    drag_source.set_actions(gtk::gdk::DragAction::MOVE);
    let id_for_prepare = id;
    drag_source.connect_prepare(move |_, _, _| {
        tracing::debug!(workspace = %id_for_prepare, "sidebar drag prepare");
        Some(workspace_dnd_content_provider(id_for_prepare))
    });
    let row_for_begin = row.downgrade();
    drag_source.connect_drag_begin(move |_, _| {
        if let Some(row) = row_for_begin.upgrade() {
            row.set_opacity(0.4);
            row.add_css_class("flowmux-dragging");
        }
    });
    let row_for_end = row.downgrade();
    drag_source.connect_drag_end(move |_, _, _| {
        if let Some(row) = row_for_end.upgrade() {
            row.set_opacity(1.0);
            row.remove_css_class("flowmux-dragging");
        }
    });
    let row_for_cancel = row.downgrade();
    drag_source.connect_drag_cancel(move |_, _, _| {
        if let Some(row) = row_for_cancel.upgrade() {
            row.set_opacity(1.0);
            row.remove_css_class("flowmux-dragging");
        }
        false
    });
    row.add_controller(drag_source);

    let drop_target =
        gtk::DropTarget::new(gtk::glib::types::Type::STRING, gtk::gdk::DragAction::MOVE);
    drop_target.connect_accept(|_, drop| drop.formats().contain_mime_type(WORKSPACE_DND_MIME));
    // Use motion y to choose the upper or lower half of the row and place the
    // indicator. Drop logic uses the same y basis for new_index, so the blue
    // line marks the actual drop position. Hovering the upper half of the first
    // row signals "move to the top".
    let target_id_for_motion = id;
    let row_for_motion = row.downgrade();
    drop_target.connect_motion(move |_, _x, y| {
        let Some(row) = row_for_motion.upgrade() else {
            return gtk::gdk::DragAction::empty();
        };
        tracing::trace!(target = %target_id_for_motion, y, "sidebar drop motion");
        let height = row.height();
        let above = if height > 0 {
            y < (height as f64) / 2.0
        } else {
            true
        };
        if above {
            row.remove_css_class("flowmux-drop-below");
            row.add_css_class("flowmux-drop-above");
        } else {
            row.remove_css_class("flowmux-drop-above");
            row.add_css_class("flowmux-drop-below");
        }
        gtk::gdk::DragAction::MOVE
    });
    let row_for_leave = row.downgrade();
    drop_target.connect_leave(move |_| {
        if let Some(row) = row_for_leave.upgrade() {
            row.remove_css_class("flowmux-drop-above");
            row.remove_css_class("flowmux-drop-below");
        }
    });
    let row_for_drop = row.downgrade();
    let target_id = id;
    drop_target.connect_drop(move |_, value, _x, y| {
        let Some(row) = row_for_drop.upgrade() else {
            return false;
        };
        tracing::debug!(target = %target_id, "sidebar drop fired");
        row.remove_css_class("flowmux-drop-above");
        row.remove_css_class("flowmux-drop-below");
        let Ok(payload) = value.get::<String>() else {
            tracing::warn!(value = ?value, "sidebar drop: payload was not String — DropTarget type mismatch");
            return false;
        };
        let Ok(source_id) = payload.parse::<WorkspaceId>() else {
            tracing::warn!(payload = %payload, "sidebar drop: payload not a WorkspaceId");
            return false;
        };
        if source_id == target_id {
            tracing::debug!(workspace = %source_id, "sidebar drop: target == source, ignoring");
            return false;
        }

        let rows_snapshot: Vec<WorkspaceId> = rows
            .borrow()
            .iter()
            .map(|(rid, _)| *rid)
            .collect();
        let Some(source_idx) = rows_snapshot.iter().position(|rid| *rid == source_id) else {
            return false;
        };
        let Some(target_idx) = rows_snapshot.iter().position(|rid| *rid == target_id) else {
            return false;
        };

        // Drop above the target if y is in the upper half, otherwise below it.
        let row_height = row.height();
        let above = if row_height > 0 {
            y < (row_height as f64) / 2.0
        } else {
            true
        };

        // Compute the final index. reorder_workspace means "remove, then insert
        // at target", so target index shifts down by one when the source was
        // before the target.
        let new_index = match (above, source_idx < target_idx) {
            (true, true) => target_idx.saturating_sub(1),
            (true, false) => target_idx,
            (false, true) => target_idx,
            (false, false) => target_idx + 1,
        };

        if new_index == source_idx {
            tracing::debug!(
                workspace = %source_id,
                new_index,
                "sidebar drop: index unchanged after computation"
            );
            return false;
        }

        tracing::info!(
            source = %source_id,
            target = %target_id,
            source_idx,
            target_idx,
            new_index,
            above,
            "sidebar reorder: sending ReorderWorkspace"
        );
        let tx = bridge.tx.clone();
        gtk::glib::MainContext::default().spawn_local(async move {
            if let Err(e) = tx
                .send(GtkCommand::ReorderWorkspace {
                    id: source_id,
                    target_index: new_index,
                })
                .await
            {
                tracing::warn!(error = %e, "sidebar reorder: bridge send failed");
            }
        });
        true
    });
    row.add_controller(drop_target);
}

fn workspace_dnd_content_provider(id: WorkspaceId) -> gtk::gdk::ContentProvider {
    let payload = id.to_string();
    let bytes = gtk::glib::Bytes::from_owned(payload.clone().into_bytes());
    let mime_provider = gtk::gdk::ContentProvider::for_bytes(WORKSPACE_DND_MIME, &bytes);
    let value_provider = gtk::gdk::ContentProvider::for_value(&payload.to_value());
    gtk::gdk::ContentProvider::new_union(&[mime_provider, value_provider])
}

/// Make a side-panel workspace row a drop target for **pane tab** drags.
/// Hovering a tab over the row selects that workspace mid-drag (so the user can
/// keep dragging into one of its panes), and releasing on the row moves the tab
/// to the last position of the workspace's first pane.
fn attach_tab_drop_to_row(
    row: &gtk::ListBoxRow,
    ws_id: WorkspaceId,
    bridge: Bridge,
    tab_drag_drop_seen: Rc<Cell<bool>>,
    tab_drag_drop_committed: Rc<Cell<bool>>,
) {
    let drop_target =
        gtk::DropTargetAsync::new(Some(tab_dnd_content_formats()), gtk::gdk::DragAction::MOVE);
    drop_target.connect_accept(move |target, drop| {
        if drop.actions().contains(gtk::gdk::DragAction::MOVE)
            && sidebar_tab_drop_accepts_formats(&drop.formats())
        {
            true
        } else {
            target.reject_drop(drop);
            false
        }
    });
    let bridge_drop = bridge.clone();
    drop_target.connect_drop(move |_, drop, _x, _y| {
        tab_drag_drop_seen.set(true);
        if !external_tab_drop(Some(drop.clone())) && tab_drag_drop_committed.replace(true) {
            return false;
        }
        let drop = drop.clone();
        let bridge = bridge_drop.clone();
        gtk::glib::MainContext::default().spawn_local(async move {
            let payload = match read_tab_dnd_payload_from_drop(&drop).await {
                Ok(payload) => payload,
                Err(error) => {
                    tracing::warn!(error = %error, "sidebar tab drop: failed to read payload");
                    drop.finish(gtk::gdk::DragAction::empty());
                    return;
                }
            };
            let src_pane = payload.src_pane;
            let surface = payload.src_surface;
            let (ack_tx, ack_rx) = oneshot::channel();
            if let Err(error) = bridge
                .tx
                .send(GtkCommand::MoveSurfaceToWorkspace {
                    src_pane,
                    surface,
                    dst_workspace: ws_id,
                    ack: ack_tx,
                })
                .await
            {
                tracing::warn!(%error, "sidebar tab drop: bridge send failed");
                drop.finish(gtk::gdk::DragAction::empty());
                return;
            }
            match ack_rx.await {
                Ok(Ok(())) => drop.finish(gtk::gdk::DragAction::MOVE),
                Ok(Err(error)) => {
                    tracing::warn!(%error, "sidebar tab drop: move rejected");
                    drop.finish(gtk::gdk::DragAction::empty());
                }
                Err(error) => {
                    tracing::warn!(%error, "sidebar tab drop: move acknowledgement dropped");
                    drop.finish(gtk::gdk::DragAction::empty());
                }
            }
        });
        true
    });
    row.add_controller(drop_target);
}

fn sidebar_tab_drop_accepts_formats(formats: &gtk::gdk::ContentFormats) -> bool {
    !formats.contain_mime_type(WORKSPACE_DND_MIME)
        && !formats.contain_mime_type(MANAGED_AGENT_DND_MIME)
        && tab_dnd_formats_accept_payload(formats)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceRowRenderState {
    title: String,
    color: Option<String>,
    details: WorkspaceRowDetails,
    linked_pr: Option<(u64, PrState)>,
    listening_ports: Vec<u16>,
    attention: flowmux_core::AgentAttentionSummary,
}

impl WorkspaceRowRenderState {
    fn new(ws: &Workspace, details: &WorkspaceRowDetails) -> Self {
        Self {
            title: ws.display_title().to_string(),
            color: ws.color.clone(),
            details: details.clone(),
            linked_pr: ws
                .git
                .as_ref()
                .and_then(|git| git.linked_pr.as_ref())
                .map(|pr| (pr.number, pr.state)),
            listening_ports: ws.listening_ports.clone(),
            attention: flowmux_core::AgentAttentionSummary::for_workspace(ws),
        }
    }

    fn metadata_matches(&self, other: &Self) -> bool {
        self.details == other.details && self.metadata_shape_matches(other)
    }

    /// Everything but the agents' status lines matches, so the row keeps its
    /// widgets and only relabels those lines.
    fn metadata_matches_except_status_text(&self, other: &Self) -> bool {
        let (old, new) = (&self.details, &other.details);
        old.path_lines == new.path_lines
            && old.agent_blocks.len() == new.agent_blocks.len()
            && old
                .agent_blocks
                .iter()
                .zip(&new.agent_blocks)
                .all(|(a, b)| {
                    WorkspaceRowAgentBlock {
                        status_text: b.status_text.clone(),
                        ..a.clone()
                    } == *b
                })
            && self.metadata_shape_matches(other)
    }

    fn metadata_shape_matches(&self, other: &Self) -> bool {
        self.attention == other.attention
            && self.linked_pr == other.linked_pr
            && self.listening_ports == other.listening_ports
    }
}

#[derive(Clone)]
struct WorkspaceRowWidget {
    root: gtk::Widget,
    badge: gtk::Box,
    content: gtk::Box,
    meta: gtk::Box,
    title: gtk::Label,
    status_labels: Vec<gtk::Label>,
    color_bar: Option<gtk::Widget>,
    render_state: WorkspaceRowRenderState,
    pending: Option<(Workspace, WorkspaceRowDetails)>,
}

impl WorkspaceRowWidget {
    /// Only relabels in place, so rows below keep their positions.
    fn keeps_height(&self, ws: &Workspace, details: &WorkspaceRowDetails) -> bool {
        self.render_state
            .metadata_matches_except_status_text(&WorkspaceRowRenderState::new(ws, details))
    }

    fn update(&mut self, ws: &Workspace, details: &WorkspaceRowDetails) {
        let next = WorkspaceRowRenderState::new(ws, details);
        if self.render_state == next {
            return;
        }

        if self.render_state.color != next.color {
            if let Some(old) = self.color_bar.take() {
                self.content.remove(&old);
            }
            if let Some(color) = next.color.as_deref() {
                let bar = color_bar(color);
                self.content.prepend(&bar);
                self.color_bar = Some(bar);
            }
        }

        if self.render_state.metadata_matches(&next) {
            if self.render_state.title != next.title {
                self.title.set_text(&next.title);
            }
        } else if self.render_state.metadata_matches_except_status_text(&next) {
            if self.render_state.title != next.title {
                self.title.set_text(&next.title);
            }
            for (label, block) in self.status_labels.iter().zip(&details.agent_blocks) {
                label.set_text(&block.status_text);
            }
        } else {
            let metadata = build_meta_column_widget(ws, details);
            metadata.root.set_hexpand(true);
            metadata.root.set_margin_start(6);
            self.content.remove(&self.meta);
            self.content.append(&metadata.root);
            self.meta = metadata.root;
            self.title = metadata.title;
            self.status_labels = metadata.status_labels;
        }

        self.render_state = next;
    }
}

fn workspace_window_id(widget: &impl IsA<gtk::Widget>) -> Option<u32> {
    widget
        .root()
        .and_downcast::<gtk::ApplicationWindow>()
        .map(|window| window.id())
}

fn create_local_workspace(bridge: &Bridge, window_id: Option<u32>) {
    let bridge = bridge.clone();
    gtk::glib::MainContext::default().spawn_local(async move {
        let root = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
        let _ = bridge
            .send_priority(GtkCommand::NewWorkspace {
                root,
                team: false,
                window_id,
            })
            .await;
    });
}

fn workspace_creation_items(
    bridge: &Bridge,
    on_new_ssh: Rc<dyn Fn()>,
    window_id: Option<u32>,
) -> Vec<crate::ui::overlay_menu::MenuItem> {
    use crate::ui::overlay_menu::MenuItem;
    let team_bridge = bridge.clone();
    let agent_bridge = bridge.clone();
    let bridge = bridge.clone();
    vec![
        MenuItem::Action {
            label: "New workspace",
            activate: Box::new(move || create_local_workspace(&bridge, window_id)),
        },
        MenuItem::Action {
            label: "New SSH Workspace",
            activate: Box::new(move || on_new_ssh()),
        },
        MenuItem::Action {
            label: "New Agent…",
            activate: Box::new(move || {
                agent_bridge.send_from_ui(GtkCommand::NewAgent {
                    new_workspace: true,
                })
            }),
        },
        MenuItem::Action {
            label: "New Team Workspace",
            activate: Box::new(move || {
                let bridge = team_bridge.clone();
                gtk::glib::spawn_future_local(async move {
                    let root =
                        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
                    let _ = bridge
                        .send_priority(GtkCommand::NewWorkspace {
                            root,
                            team: true,
                            window_id,
                        })
                        .await;
                });
            }),
        },
    ]
}

fn workspace_menu_target_allowed(
    boundary: &gtk::Widget,
    mut target: Option<gtk::Widget>,
    allow_row: bool,
) -> bool {
    while let Some(widget) = target {
        if widget.is::<gtk::Button>()
            || widget.is::<gtk::MenuButton>()
            || widget.is::<gtk::Editable>()
            || widget.is::<gtk::Scrollbar>()
            || (!allow_row && widget.is::<gtk::ListBoxRow>())
        {
            return false;
        }
        if &widget == boundary {
            return true;
        }
        target = widget.parent();
    }
    false
}

fn row_widget(
    ws: &Workspace,
    details: &WorkspaceRowDetails,
    on_close: Rc<dyn Fn(WorkspaceId)>,
    on_new_ssh_workspace: Rc<dyn Fn()>,
    bridge: Bridge,
    workspace_hover_handler: Rc<RefCell<Option<WorkspaceHoverHandler>>>,
) -> WorkspaceRowWidget {
    // Row content (color bar + text column) lives in a horizontal Box;
    // the close button is layered on top via a `gtk::Overlay` rather than
    // taking a slot in that Box. Keeping it out of the linear layout lets
    // the text column claim the row's full width — otherwise the always-
    // present (just transparent) button reserved a strip on the right
    // that read as dead blank space whenever it was hidden.
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.set_margin_top(3);
    content.set_margin_bottom(3);
    content.set_margin_start(4);
    content.set_margin_end(6);

    let color_bar = ws.color.as_deref().map(color_bar);
    if let Some(bar) = color_bar.as_ref() {
        content.append(bar);
    }

    let metadata = build_meta_column_widget(ws, details);
    metadata.root.set_hexpand(true);
    metadata.root.set_margin_start(6);
    content.append(&metadata.root);

    let row = gtk::Overlay::new();
    row.set_child(Some(&content));

    let notification_badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    notification_badge.add_css_class("flowmux-workspace-notification-dot");
    notification_badge.set_halign(gtk::Align::End);
    notification_badge.set_valign(gtk::Align::Start);
    notification_badge.set_margin_top(7);
    notification_badge.set_margin_end(7);
    notification_badge.set_can_target(false);
    notification_badge.set_visible(false);
    row.add_overlay(&notification_badge);

    let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("flat");
    close_btn.add_css_class("circular");
    close_btn.add_css_class("flowmux-sidebar-close");
    close_btn.set_tooltip_text(Some("Close workspace"));
    close_btn.set_halign(gtk::Align::End);
    close_btn.set_valign(gtk::Align::Center);
    close_btn.set_margin_end(6);
    // Keep the hit target stable: GTK picks it before sending hover enter.
    let id = ws.id;
    let on_close_for_click = on_close.clone();
    close_btn.connect_clicked(move |_| on_close_for_click(id));
    row.add_overlay(&close_btn);

    let motion = gtk::EventControllerMotion::new();
    let hover_enter = workspace_hover_handler.clone();
    motion.connect_enter(move |motion, _, _| {
        if let (Some(handler), Some(row)) = (hover_enter.borrow().clone(), motion.widget()) {
            handler(id, &row, true);
        }
    });
    let hover_leave = workspace_hover_handler.clone();
    motion.connect_leave(move |motion| {
        if let (Some(handler), Some(row)) = (hover_leave.borrow().clone(), motion.widget()) {
            handler(id, &row, false);
        }
    });
    row.add_controller(motion);
    row.connect_unmap(move |row| {
        if let Some(handler) = workspace_hover_handler.borrow().clone() {
            handler(id, row.upcast_ref(), false);
        }
    });

    // Right-click context menu. Not a Popover: popup-surface input
    // grabs proved unreliable on X11 hosts (items intermittently dead
    // within one process run on Ubuntu 22.04 Xorg, host GTK and
    // Flatpak runtime alike), so the menu is drawn inside the window's
    // content overlay instead — see `ui::overlay_menu`. Item closures
    // send the right GtkCommand directly through the bridge.
    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_SECONDARY);
    let row_for_click = row.downgrade();
    let on_close_for_menu = on_close.clone();
    click.connect_pressed(move |gesture, _n_press, x, y| {
        let Some(row) = row_for_click.upgrade() else {
            return;
        };
        if !workspace_menu_target_allowed(
            row.upcast_ref(),
            row.pick(x, y, gtk::PickFlags::DEFAULT),
            true,
        ) {
            gesture.set_state(gtk::EventSequenceState::Denied);
            return;
        }
        // Claim the sequence up front so the row's primary-click gesture
        // and the ListBox don't also act on this press.
        gesture.set_state(gtk::EventSequenceState::Claimed);
        use crate::ui::overlay_menu::MenuItem;

        let bridge_for_rename = bridge.clone();
        let rename = MenuItem::Action {
            label: "Change tab name",
            activate: Box::new(move || {
                let bridge = bridge_for_rename.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::ShowRenameDialog { id: Some(id) })
                        .await;
                });
            }),
        };

        let bridge_for_color = bridge.clone();
        let color = MenuItem::Action {
            label: "Change color…",
            activate: Box::new(move || {
                let bridge = bridge_for_color.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    let _ = bridge.tx.send(GtkCommand::ShowColorDialog { id }).await;
                });
            }),
        };

        let on_close_clone = on_close_for_menu.clone();
        let close = MenuItem::Action {
            label: "Close tab",
            activate: Box::new(move || {
                on_close_clone(id);
            }),
        };

        // Close every open workspace at once. The dispatcher shows a
        // single confirmation before tearing them all down.
        let bridge_for_close_all = bridge.clone();
        let close_all = MenuItem::Action {
            label: "Close all tabs",
            activate: Box::new(move || {
                let bridge = bridge_for_close_all.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    let (ack, rx) = tokio::sync::oneshot::channel();
                    let _ = bridge
                        .tx
                        .send(GtkCommand::RemoveAllWorkspaces { ack })
                        .await;
                    let _ = rx.await;
                });
            }),
        };

        // Open the focused pane's cwd in the system file manager
        // (Nautilus on a default Ubuntu/GNOME install). The dispatcher
        // resolves "focused pane" inside this workspace and falls back
        // to its first leaf pane.
        let bridge_for_show = bridge.clone();
        let show_folder = MenuItem::Action {
            label: "Show in folder",
            activate: Box::new(move || {
                let bridge = bridge_for_show.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::ShowFocusedPaneFolder { workspace: id })
                        .await;
                });
            }),
        };

        // Copy the focused-pane text identifier — cwd for terminal,
        // URL for browser — to the clipboard. The dispatcher routes
        // based on the active surface kind, so one item covers both
        // cases without forcing the user to pick.
        let bridge_for_copy = bridge.clone();
        let copy_path = MenuItem::Action {
            label: "Copy path",
            activate: Box::new(move || {
                let bridge = bridge_for_copy.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::CopyFocusedPaneText { workspace: id })
                        .await;
                });
            }),
        };

        let mut items = workspace_creation_items(
            &bridge,
            on_new_ssh_workspace.clone(),
            workspace_window_id(&row),
        );
        items.push(MenuItem::Separator);
        items.extend([
            rename,
            color,
            MenuItem::Separator,
            close,
            close_all,
            MenuItem::Separator,
            show_folder,
            copy_path,
        ]);
        crate::ui::overlay_menu::show_at(&row, x, y, items);
    });
    row.add_controller(click);

    WorkspaceRowWidget {
        root: row.upcast(),
        badge: notification_badge,
        content,
        meta: metadata.root,
        title: metadata.title,
        status_labels: metadata.status_labels,
        color_bar,
        render_state: WorkspaceRowRenderState::new(ws, details),
        pending: None,
    }
}

pub(super) fn color_bar(color: &str) -> gtk::Widget {
    let bar = gtk::DrawingArea::new();
    bar.set_size_request(4, -1);
    bar.set_vexpand(true);
    bar.set_valign(gtk::Align::Fill);
    // Stable workspace color indicator. Agent state colors are rendered
    // elsewhere on the row; the bar itself does not animate.
    bar.add_css_class("flowmux-color-bar");
    let color_owned = color.to_string();
    bar.set_draw_func(move |_, cr, w, h| {
        let rgba = gtk::gdk::RGBA::parse(&color_owned)
            .unwrap_or_else(|_| gtk::gdk::RGBA::new(0.5, 0.5, 0.5, 1.0));
        cr.set_source_rgba(
            rgba.red() as f64,
            rgba.green() as f64,
            rgba.blue() as f64,
            rgba.alpha() as f64,
        );
        let r = 2.0;
        let w = w as f64;
        let h = h as f64;
        cr.new_path();
        cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
        cr.line_to(w - r, 0.0);
        cr.arc(w - r, r, r, 1.5 * std::f64::consts::PI, 0.0);
        cr.line_to(w, h - r);
        cr.arc(w - r, h - r, r, 0.0, 0.5 * std::f64::consts::PI);
        cr.line_to(r, h);
        cr.arc(
            r,
            h - r,
            r,
            0.5 * std::f64::consts::PI,
            std::f64::consts::PI,
        );
        cr.close_path();
        let _ = cr.fill();
    });
    bar.upcast()
}

fn apply_agent_status_class(row: &gtk::ListBoxRow, status: Option<AgentStatus>) {
    row.remove_css_class("flowmux-agent-running");
    row.remove_css_class("flowmux-agent-blocked");
    row.remove_css_class("flowmux-agent-done");
    match status {
        Some(AgentStatus::Working) => row.add_css_class("flowmux-agent-running"),
        Some(AgentStatus::Blocked) => row.add_css_class("flowmux-agent-blocked"),
        Some(AgentStatus::Done) => row.add_css_class("flowmux-agent-done"),
        Some(AgentStatus::Idle | AgentStatus::Unknown) | None => {}
    }
}

struct WorkspaceMetaColumn {
    root: gtk::Box,
    title: gtk::Label,
    /// One per agent block, in `details.agent_blocks` order.
    status_labels: Vec<gtk::Label>,
}

#[cfg(all(test, not(target_os = "macos")))]
fn build_meta_column(ws: &Workspace, details: &WorkspaceRowDetails) -> gtk::Box {
    build_meta_column_widget(ws, details).root
}

fn build_meta_column_widget(ws: &Workspace, details: &WorkspaceRowDetails) -> WorkspaceMetaColumn {
    // Layout:
    //   line 1: workspace display title, custom_title if present, otherwise name
    //   line 2..: optional agent blocks followed by up to 3 shortened MRU cwd
    //             paths in .../A/B/C form.
    //   optional aux: linked PR badge / listening ports.
    // Tree gutter segments live in each metadata row. A zero box spacing keeps
    // adjacent 1px vertical segments continuous; the labels' own line heights
    // still provide the same compact visual rhythm.
    let v = gtk::Box::new(gtk::Orientation::Vertical, 0);

    if matches!(ws.location, flowmux_core::WorkspaceLocation::Team { .. }) {
        let kind = gtk::Label::new(Some("Team"));
        kind.set_halign(gtk::Align::Start);
        kind.add_css_class("caption");
        kind.add_css_class("accent");
        v.append(&kind);
    }
    let title = gtk::Label::new(Some(ws.display_title()));
    title.set_halign(gtk::Align::Start);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_xalign(0.0);
    title.add_css_class("heading");
    title.set_margin_bottom(1);
    v.append(&title);
    let attention = crate::ui::agent_attention_summary_label();
    crate::ui::update_agent_attention_summary(
        &attention,
        flowmux_core::AgentAttentionSummary::for_workspace(ws),
    );
    if attention.get_visible() {
        v.append(&attention);
    }

    let aux = workspace_aux_row(ws);
    let mut status_labels = Vec::with_capacity(details.agent_blocks.len());
    for layout in metadata_tree_layout(details, aux.is_some()) {
        let child: gtk::Widget = match layout.row {
            MetadataTreeRow::AgentHeader(index) => {
                agent_block_header(&details.agent_blocks[index]).upcast()
            }
            MetadataTreeRow::AgentStatus(index) => {
                let block = &details.agent_blocks[index];
                let status = gtk::Label::new(Some(block.status_text.as_str()));
                status.set_halign(gtk::Align::Start);
                status.set_xalign(0.0);
                status.set_ellipsize(gtk::pango::EllipsizeMode::End);
                status.set_single_line_mode(true);
                status.set_lines(1);
                status.set_wrap(false);
                status.add_css_class("caption");
                status.add_css_class("dim-label");
                status_labels.push(status.clone());
                status.upcast()
            }
            MetadataTreeRow::AgentPath(index) => sidebar_path_label(
                details.agent_blocks[index]
                    .path
                    .as_deref()
                    .expect("AgentPath layout requires a path"),
                false,
            )
            .upcast(),
            MetadataTreeRow::Path(index) => sidebar_path_label(
                details.path_lines[index].as_str(),
                index == 0 && details.agent_blocks.is_empty(),
            )
            .upcast(),
            MetadataTreeRow::Aux => aux
                .as_ref()
                .expect("Aux layout requires an auxiliary row")
                .clone()
                .upcast(),
        };
        v.append(&sidebar_tree_row(&child, layout.line));
    }

    WorkspaceMetaColumn {
        root: v,
        title,
        status_labels,
    }
}

fn workspace_aux_row(ws: &Workspace) -> Option<gtk::Box> {
    // Auxiliary metadata is a workspace-level child, alongside agent blocks
    // and cwd paths, so it receives the same top-level tree connector.
    let aux = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(git) = &ws.git {
        if let Some(pr) = &git.linked_pr {
            let badge = gtk::Label::new(Some(&format!("#{}", pr.number)));
            badge.add_css_class("caption");
            badge.add_css_class(match pr.state {
                PrState::Open => "success",
                PrState::Merged => "accent",
                PrState::Closed => "warning",
                PrState::Draft => "dim-label",
            });
            aux.append(&badge);
        }
    }
    if !ws.listening_ports.is_empty() {
        let ports = ws
            .listening_ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let p = gtk::Label::new(Some(&format!(":{ports}")));
        p.add_css_class("caption");
        p.add_css_class("dim-label");
        aux.append(&p);
    }

    aux.first_child().map(|_| aux)
}

fn metadata_tree_layout(
    details: &WorkspaceRowDetails,
    has_aux: bool,
) -> Vec<MetadataTreeRowLayout> {
    let path_count = details.path_lines.len().min(3);
    let top_level_count = details.agent_blocks.len() + path_count + usize::from(has_aux);
    let mut top_level_index = 0;
    let mut rows = Vec::new();

    for (agent_index, block) in details.agent_blocks.iter().enumerate() {
        let has_following_top_level = top_level_index + 1 < top_level_count;
        rows.push(MetadataTreeRowLayout {
            row: MetadataTreeRow::AgentHeader(agent_index),
            line: TreeLine::top_level(has_following_top_level),
        });
        rows.push(MetadataTreeRowLayout {
            row: MetadataTreeRow::AgentStatus(agent_index),
            line: TreeLine::nested(has_following_top_level, block.path.is_some()),
        });
        if block.path.is_some() {
            rows.push(MetadataTreeRowLayout {
                row: MetadataTreeRow::AgentPath(agent_index),
                line: TreeLine::nested(has_following_top_level, false),
            });
        }
        top_level_index += 1;
    }

    for path_index in 0..path_count {
        let has_following_top_level = top_level_index + 1 < top_level_count;
        rows.push(MetadataTreeRowLayout {
            row: MetadataTreeRow::Path(path_index),
            line: TreeLine::top_level(has_following_top_level),
        });
        top_level_index += 1;
    }

    if has_aux {
        rows.push(MetadataTreeRowLayout {
            row: MetadataTreeRow::Aux,
            line: TreeLine::top_level(false),
        });
    }

    rows
}

fn sidebar_tree_row(child: &impl IsA<gtk::Widget>, line: TreeLine) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.set_hexpand(true);
    row.add_css_class("flowmux-sidebar-tree-row");

    let gutter_width =
        (line.ancestor_continuations.len() as i32 + 1).saturating_mul(SIDEBAR_TREE_GUTTER_WIDTH);
    let gutter = gtk::DrawingArea::builder()
        .content_width(gutter_width)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    gutter.set_widget_name("flowmux-sidebar-tree-gutter");
    gutter.add_css_class("flowmux-sidebar-tree-gutter");
    gutter.set_can_target(false);
    gutter.set_focusable(false);
    gutter.set_vexpand(true);
    gutter.set_draw_func(move |area, cr, width, height| {
        let color = area.color();
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        cr.set_line_width(1.0);
        cr.set_line_cap(gtk::cairo::LineCap::Butt);
        for segment in tree_segments(&line, width, height) {
            cr.move_to(segment.x1, segment.y1);
            cr.line_to(segment.x2, segment.y2);
        }
        let _ = cr.stroke();
    });
    row.append(&gutter);

    child.set_hexpand(true);
    row.append(child);
    row
}

fn tree_segments(line: &TreeLine, width: i32, height: i32) -> Vec<TreeSegment> {
    let width = width.max(1) as f64;
    let height = height.max(1) as f64;
    let mid_y = (height / 2.0).floor() + 0.5;
    let mut segments = Vec::with_capacity(line.ancestor_continuations.len() + 2);

    for (depth, continues) in line.ancestor_continuations.iter().copied().enumerate() {
        if continues {
            let x = depth as f64 * SIDEBAR_TREE_GUTTER_WIDTH as f64 + 6.5;
            segments.push(TreeSegment {
                x1: x,
                y1: 0.0,
                x2: x,
                y2: height,
            });
        }
    }

    let depth = line.ancestor_continuations.len();
    let x = depth as f64 * SIDEBAR_TREE_GUTTER_WIDTH as f64 + 6.5;
    let branch_end_y = match line.branch {
        TreeBranch::Middle => height,
        TreeBranch::Last => mid_y,
    };
    segments.push(TreeSegment {
        x1: x,
        y1: 0.0,
        x2: x,
        y2: branch_end_y,
    });
    segments.push(TreeSegment {
        x1: x,
        y1: mid_y,
        x2: width - 0.5,
        y2: mid_y,
    });

    segments
}

fn agent_block_header(block: &WorkspaceRowAgentBlock) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    row.set_halign(gtk::Align::Start);

    row.append(&agent_status_indicator(block.status, block.seen));

    let agent_icon = agent_icon(&block.agent_name);
    agent_icon.set_pixel_size(-1);
    agent_icon.add_css_class("caption");
    agent_icon.add_css_class("flowmux-workspace-agent-icon");
    row.append(&agent_icon);

    let label_text = agent_block_label_text(block);
    let label = gtk::Label::new(Some(&label_text));
    label.set_halign(gtk::Align::Start);
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.add_css_class("caption");
    label.add_css_class(agent_status_css_class(block.status, block.seen));
    row.append(&label);

    row
}

fn agent_block_label_text(block: &WorkspaceRowAgentBlock) -> String {
    if block.overflow_count == 0 {
        return block.agent_name.clone();
    }
    let suffix = if block.overflow_count == 1 {
        "agent"
    } else {
        "agents"
    };
    format!("{} +{} {}", block.agent_name, block.overflow_count, suffix)
}

fn sidebar_path_label(line: &str, primary: bool) -> gtk::Label {
    let label = gtk::Label::new(Some(line));
    label.set_halign(gtk::Align::Start);
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    if primary {
        label.add_css_class("flowmux-sidebar-subtitle-primary");
    }
    label
}

fn scroll_row_into_view(row: &gtk::ListBoxRow) {
    if let Some(viewport) = row
        .parent()
        .and_then(|list| list.parent())
        .and_downcast::<gtk::Viewport>()
    {
        viewport.scroll_to(row, None);
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

    use super::*;
    use flowmux_core::{Pane, PaneContent, PaneId, PaneSurface, Surface, SurfaceId, SurfaceKind};
    use std::path::PathBuf;

    fn agent_block(name: &str, path: Option<&str>) -> WorkspaceRowAgentBlock {
        WorkspaceRowAgentBlock {
            agent_name: name.into(),
            status: AgentStatus::Working,
            seen: true,
            status_text: "running tests".into(),
            path: path.map(str::to_owned),
            overflow_count: 0,
        }
    }

    fn layout(row: MetadataTreeRow, line: TreeLine) -> MetadataTreeRowLayout {
        MetadataTreeRowLayout { row, line }
    }

    #[test]
    fn activity_panel_automatically_fits_content_until_one_third() {
        assert_eq!(activity_panel_target_height(900, 96, 300, false), 106);
        assert_eq!(activity_panel_target_height(900, 240, 96, false), 250);
        assert_eq!(activity_panel_target_height(900, 420, 240, false), 300);
        assert_eq!(activity_panel_target_height(900, 96, 300, false), 106);
    }

    #[test]
    fn activity_panel_grows_from_a_user_adjusted_height() {
        assert_eq!(activity_panel_target_height(900, 120, 180, true), 180);
        assert_eq!(activity_panel_target_height(900, 240, 180, true), 250);
        assert_eq!(activity_panel_target_height(900, 420, 240, true), 300);
    }

    #[test]
    fn activity_panel_preserves_user_height_above_one_third() {
        assert_eq!(activity_panel_target_height(900, 120, 360, true), 360);
        assert_eq!(activity_panel_target_height(900, 600, 360, true), 360);
    }

    #[cfg(not(target_os = "macos"))]
    async fn wait_for_activity_panel_layout(sidebar: &Sidebar) {
        for _ in 0..100 {
            if !sidebar.activity_layout.layout_pending.get() {
                return;
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        panic!("Agents panel layout did not settle");
    }

    #[cfg(not(target_os = "macos"))]
    fn tree_gutter_widths(meta: &gtk::Box) -> Vec<i32> {
        let mut widths = Vec::new();
        let mut child = meta.first_child();
        while let Some(widget) = child {
            if widget.has_css_class("flowmux-sidebar-tree-row") {
                let row = widget
                    .clone()
                    .downcast::<gtk::Box>()
                    .expect("tree row must be a box");
                let gutter = row
                    .first_child()
                    .expect("tree row must have a gutter")
                    .downcast::<gtk::DrawingArea>()
                    .expect("tree gutter must be a drawing area");
                widths.push(gutter.content_width());
            }
            child = widget.next_sibling();
        }
        widths
    }

    #[cfg(not(target_os = "macos"))]
    fn descendant_labels(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Label> {
        fn visit(widget: &gtk::Widget, labels: &mut Vec<gtk::Label>) {
            if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
                labels.push(label);
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                visit(&current, labels);
                child = current.next_sibling();
            }
        }

        let mut labels = Vec::new();
        visit(widget.as_ref(), &mut labels);
        labels
    }

    #[cfg(not(target_os = "macos"))]
    fn descendant_widgets(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
        fn visit(widget: &gtk::Widget, widgets: &mut Vec<gtk::Widget>) {
            widgets.push(widget.clone());
            let mut child = widget.first_child();
            while let Some(current) = child {
                visit(&current, widgets);
                child = current.next_sibling();
            }
        }

        let mut widgets = Vec::new();
        visit(widget.as_ref(), &mut widgets);
        widgets
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_creation_menu_keeps_local_and_ssh_actions_separate() {
        use crate::ui::overlay_menu::MenuItem;
        let (bridge, rx) = Bridge::new();
        let ssh_calls = Rc::new(Cell::new(0));
        let calls = ssh_calls.clone();
        let items =
            workspace_creation_items(&bridge, Rc::new(move || calls.set(calls.get() + 1)), None);
        assert_eq!(items.len(), 4);
        let MenuItem::Action { label, activate } = &items[0] else {
            panic!("missing local action")
        };
        assert_eq!(*label, "New workspace");
        activate();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::NewWorkspace { .. }
        ));
        assert_eq!(ssh_calls.get(), 0);
        let MenuItem::Action { label, activate } = &items[1] else {
            panic!("missing SSH action")
        };
        assert_eq!(*label, "New SSH Workspace");
        activate();
        assert_eq!(ssh_calls.get(), 1);
        assert!(rx.try_recv().is_err());
        let MenuItem::Action { label, activate } = &items[2] else {
            panic!("missing agent action")
        };
        assert_eq!(*label, "New Agent…");
        activate();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::NewAgent {
                new_workspace: true
            }
        ));
        let MenuItem::Action { label, activate } = &items[3] else {
            panic!("missing Team action")
        };
        assert_eq!(*label, "New Team Workspace");
        activate();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::NewWorkspace { team: true, .. }
        ));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn header_workspace_menu_opens_dismisses_and_preserves_creation_actions() {
        let (bridge, rx) = Bridge::new();
        let ssh_calls = Rc::new(Cell::new(0));
        let calls = ssh_calls.clone();
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            move || calls.set(calls.get() + 1),
            bridge,
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&sidebar.header);
        content.append(&sidebar.root);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&content));
        let window = gtk::Window::builder()
            .default_width(400)
            .default_height(500)
            .child(&overlay)
            .build();
        window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(30)).await;
        let buttons = descendant_widgets(&sidebar.header);
        let find_button = |name| {
            buttons
                .iter()
                .find(|widget| widget.widget_name() == name)
                .unwrap()
                .clone()
                .downcast::<gtk::Button>()
                .unwrap()
        };
        let new_button = find_button("flowmux-new-workspace-button");
        let menu_button = find_button("flowmux-workspace-creation-menu-button");
        assert_eq!(
            new_button.next_sibling(),
            Some(menu_button.clone().upcast())
        );
        assert_eq!(
            menu_button.tooltip_text().as_deref(),
            Some("Workspace creation options")
        );

        for choice in [
            None,
            Some("New Agent…"),
            Some("New Team Workspace"),
            Some("New SSH Workspace"),
        ] {
            menu_button.emit_clicked();
            let menu = overlay.last_child().unwrap();
            assert!(
                menu.has_css_class("flowmux-overlay-menu"),
                "dropdown must open the overlay menu"
            );
            let items: Vec<gtk::Button> = descendant_widgets(&menu)
                .into_iter()
                .filter_map(|widget| widget.downcast().ok())
                .collect();
            assert_eq!(items.len(), 4);
            assert!(
                rx.try_recv().is_err(),
                "opening the menu created a workspace"
            );
            if let Some(label) = choice {
                items
                    .iter()
                    .find(|button| button.label().as_deref() == Some(label))
                    .unwrap()
                    .emit_clicked();
                if label == "New Agent…" {
                    assert!(matches!(
                        rx.recv().await.unwrap(),
                        GtkCommand::NewAgent {
                            new_workspace: true
                        }
                    ));
                } else if label == "New Team Workspace" {
                    assert!(matches!(
                        rx.recv().await.unwrap(),
                        GtkCommand::NewWorkspace { team: true, .. }
                    ));
                    assert_eq!(ssh_calls.get(), 0);
                } else {
                    assert_eq!(ssh_calls.get(), 1);
                    assert!(rx.try_recv().is_err());
                }
            } else {
                // Escape dismisses only a mapped menu.
                gtk::glib::timeout_future(std::time::Duration::from_millis(30)).await;
                let controllers = window.observe_controllers();
                let key = (0..controllers.n_items())
                    .filter_map(|i| {
                        controllers
                            .item(i)
                            .and_downcast::<gtk::EventControllerKey>()
                    })
                    .find(|key| key.name().as_deref() == Some("flowmux-context-menu-escape"))
                    .unwrap();
                assert!(key.emit_by_name::<bool>(
                    "key-pressed",
                    &[
                        &gtk::gdk::Key::Escape,
                        &0u32,
                        &gtk::gdk::ModifierType::empty(),
                    ],
                ));
                assert_eq!(ssh_calls.get(), 0);
                assert!(rx.try_recv().is_err());
            }
            assert!(
                menu.parent().is_none(),
                "menu must close after dismissal or activation"
            );
        }

        new_button.emit_clicked();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::NewWorkspace { team: false, .. }
        ));
        assert_eq!(ssh_calls.get(), 1);
        assert!(rx.try_recv().is_err());
        assert_eq!(overlay.last_child(), Some(content.upcast()));
        window.close();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn workspace_context_menu_ignores_buttons_inputs_and_background_row_events() {
        let boundary = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let button = gtk::Button::with_label("close");
        let entry = gtk::Entry::new();
        let row = gtk::ListBoxRow::new();
        let label = gtk::Label::new(Some("workspace"));
        row.set_child(Some(&label));
        boundary.append(&button);
        boundary.append(&entry);
        boundary.append(&row);
        for target in [button.child().unwrap(), entry.upcast()] {
            assert!(!workspace_menu_target_allowed(
                boundary.upcast_ref(),
                Some(target),
                true
            ));
        }
        assert!(!workspace_menu_target_allowed(
            boundary.upcast_ref(),
            Some(label.clone().upcast()),
            false
        ));
        assert!(workspace_menu_target_allowed(
            boundary.upcast_ref(),
            Some(label.upcast()),
            true
        ));
        assert!(workspace_menu_target_allowed(
            boundary.upcast_ref(),
            Some(boundary.clone().upcast()),
            false
        ));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn footer_click_survives_a_full_refresh_queue() {
        let (bridge, rx) = crate::bridge::Bridge::new();
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge.clone(),
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let mut queued = 0;
        while bridge.tx.try_send(GtkCommand::RefreshWindowTitle).is_ok() {
            queued += 1;
        }
        descendant_widgets(&sidebar.root)
            .into_iter()
            .find(|widget| widget.widget_name() == "flowmux-session-flow-button")
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        gtk::glib::timeout_future(std::time::Duration::from_millis(1)).await;
        for _ in 0..queued {
            assert!(matches!(
                rx.recv().await.unwrap(),
                GtkCommand::RefreshWindowTitle
            ));
        }
        let command = gtk::glib::future_with_timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("a full refresh queue dropped the click")
            .unwrap();
        assert!(matches!(
            command,
            GtkCommand::SessionFlow(crate::ui::session_flow::FlowAction::ToggleActive)
        ));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn new_workspace_button_bypasses_a_full_refresh_queue_without_dropping_updates() {
        let (bridge, rx) = crate::bridge::Bridge::new();
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge.clone(),
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let mut refresh_count = 0;
        while bridge.tx.try_send(GtkCommand::RefreshWindowTitle).is_ok() {
            refresh_count += 1;
        }

        descendant_widgets(&sidebar.header)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.tooltip_text().as_deref() == Some("New workspace (Ctrl+N)"))
            .expect("sidebar header should contain the new workspace button")
            .emit_clicked();
        gtk::glib::timeout_future(std::time::Duration::from_millis(1)).await;

        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::NewWorkspace { .. }
        ));
        assert_eq!(bridge.tx.len(), refresh_count);
    }

    fn ws_with_active_terminal_cwd(cwd: Option<PathBuf>) -> Workspace {
        let surface = PaneSurface::terminal("auto", cwd.clone());
        let surface_id = surface.id;
        Workspace {
            id: WorkspaceId::new(),
            name: "auto".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: PathBuf::from("/tmp/origin"),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: SurfaceKind::Terminal {
                    shell: None,
                    cwd: cwd.clone(),
                },
                title: "main".into(),
                root_pane: Pane::Leaf {
                    id: PaneId::new(),
                    content: PaneContent::Tabs {
                        active: surface_id,
                        surfaces: vec![surface],
                    },
                },
            }],
            color: None,
        }
    }

    #[test]
    fn metadata_tree_layout_is_empty_without_metadata() {
        assert!(metadata_tree_layout(&WorkspaceRowDetails::default(), false).is_empty());
    }

    #[test]
    fn metadata_tree_layout_marks_direct_path_siblings_and_last_child() {
        let one = WorkspaceRowDetails::path_only(&[".../one".into()]);
        assert_eq!(
            metadata_tree_layout(&one, false),
            vec![layout(MetadataTreeRow::Path(0), TreeLine::top_level(false),)]
        );

        let three = WorkspaceRowDetails::path_only(&[
            ".../one".into(),
            ".../two".into(),
            ".../three".into(),
        ]);
        assert_eq!(
            metadata_tree_layout(&three, false),
            vec![
                layout(MetadataTreeRow::Path(0), TreeLine::top_level(true),),
                layout(MetadataTreeRow::Path(1), TreeLine::top_level(true),),
                layout(MetadataTreeRow::Path(2), TreeLine::top_level(false),),
            ]
        );
    }

    #[test]
    fn metadata_tree_layout_nests_agent_status_and_optional_path() {
        let details = WorkspaceRowDetails {
            agent_blocks: vec![agent_block("codex", None)],
            path_lines: vec![],
        };
        assert_eq!(
            metadata_tree_layout(&details, false),
            vec![
                layout(MetadataTreeRow::AgentHeader(0), TreeLine::top_level(false),),
                layout(
                    MetadataTreeRow::AgentStatus(0),
                    TreeLine::nested(false, false),
                ),
            ]
        );

        let details = WorkspaceRowDetails {
            agent_blocks: vec![agent_block("codex", Some(".../agent/path"))],
            path_lines: vec![".../fallback/path".into()],
        };
        assert_eq!(
            metadata_tree_layout(&details, true),
            vec![
                layout(MetadataTreeRow::AgentHeader(0), TreeLine::top_level(true),),
                layout(
                    MetadataTreeRow::AgentStatus(0),
                    TreeLine::nested(true, true),
                ),
                layout(MetadataTreeRow::AgentPath(0), TreeLine::nested(true, false),),
                layout(MetadataTreeRow::Path(0), TreeLine::top_level(true),),
                layout(MetadataTreeRow::Aux, TreeLine::top_level(false)),
            ]
        );
    }

    #[test]
    fn metadata_tree_layout_keeps_first_agent_open_until_final_agent() {
        let details = WorkspaceRowDetails {
            agent_blocks: vec![
                agent_block("codex", Some(".../codex")),
                agent_block("claude", None),
            ],
            path_lines: vec![],
        };
        assert_eq!(
            metadata_tree_layout(&details, false),
            vec![
                layout(MetadataTreeRow::AgentHeader(0), TreeLine::top_level(true),),
                layout(
                    MetadataTreeRow::AgentStatus(0),
                    TreeLine::nested(true, true),
                ),
                layout(MetadataTreeRow::AgentPath(0), TreeLine::nested(true, false),),
                layout(MetadataTreeRow::AgentHeader(1), TreeLine::top_level(false),),
                layout(
                    MetadataTreeRow::AgentStatus(1),
                    TreeLine::nested(false, false),
                ),
            ]
        );
    }

    #[test]
    fn metadata_tree_layout_caps_paths_and_ignores_agent_label_overflow() {
        let mut details = WorkspaceRowDetails {
            agent_blocks: vec![agent_block("codex", None)],
            path_lines: vec!["one".into(), "two".into(), "three".into(), "four".into()],
        };
        let baseline = metadata_tree_layout(&details, false);
        assert_eq!(
            baseline
                .iter()
                .filter(|row| matches!(row.row, MetadataTreeRow::Path(_)))
                .count(),
            3
        );
        assert!(!baseline
            .iter()
            .any(|row| row.row == MetadataTreeRow::Path(3)));

        details.agent_blocks[0].overflow_count = 42;
        assert_eq!(metadata_tree_layout(&details, false), baseline);
    }

    #[test]
    fn tree_segments_draw_middle_last_and_nested_connectors_within_gutter() {
        let assert_within = |segments: &[TreeSegment], width: f64, height: f64| {
            for segment in segments {
                assert!((0.0..=width).contains(&segment.x1));
                assert!((0.0..=width).contains(&segment.x2));
                assert!((0.0..=height).contains(&segment.y1));
                assert!((0.0..=height).contains(&segment.y2));
            }
        };

        for height in [1, 14, 17, 32] {
            let middle = tree_segments(&TreeLine::top_level(true), 14, height);
            let last = tree_segments(&TreeLine::top_level(false), 14, height);
            assert_eq!(middle.len(), 2);
            assert_eq!(last.len(), 2);
            assert_eq!(middle[0].y2, height.max(1) as f64);
            assert_eq!(last[0].y2, (height.max(1) as f64 / 2.0).floor() + 0.5);
            assert_eq!(middle[1].x2, 13.5);

            let nested = tree_segments(&TreeLine::nested(true, false), 28, height);
            assert_eq!(nested.len(), 3);
            assert_eq!(nested[0].x1, 6.5);
            assert_eq!(nested[1].x1, 20.5);
            assert_eq!(nested[2].x2, 27.5);
            assert_within(&middle, 14.0, height.max(1) as f64);
            assert_within(&last, 14.0, height.max(1) as f64);
            assert_within(&nested, 28.0, height.max(1) as f64);
        }

        let no_outer_continuation = tree_segments(&TreeLine::nested(false, false), 28, 16);
        assert_eq!(no_outer_continuation.len(), 2);
        assert!(no_outer_continuation
            .iter()
            .all(|segment| segment.x1 != 6.5));
    }

    #[test]
    fn activity_relative_time_uses_compact_units() {
        let now = chrono::Utc::now();
        assert_eq!(
            format_relative_time(&(now - chrono::Duration::seconds(10))),
            "10s"
        );
        assert_eq!(
            format_relative_time(&(now - chrono::Duration::seconds(90))),
            "1m"
        );
        assert_eq!(
            format_relative_time(&(now - chrono::Duration::hours(2))),
            "2h"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn activity_panel_and_agents_bar_switch_remain_available_and_navigable() {
        let (bridge, rx) = crate::bridge::Bridge::new();
        let store = ActivityStore::new();
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge.clone(),
            NotificationStore::new(),
            store.clone(),
            None,
            UsagePopover::new(None),
            false,
        );
        let window = gtk::Window::new();
        window.set_default_size(300, 720);
        window.set_child(Some(&sidebar.root));
        window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        assert!(descendant_widgets(&sidebar.header)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::MenuButton>().ok())
            .all(|button| button.tooltip_text().as_deref() != Some("Agent activity")));
        assert!(
            !sidebar.activity_panel.is_visible(),
            "Agent Activity must stay hidden without live Agents"
        );
        let activity_split = sidebar
            .root
            .first_child()
            .unwrap()
            .downcast::<gtk::Paned>()
            .unwrap();
        assert_eq!(activity_split.orientation(), gtk::Orientation::Vertical);
        assert!(activity_split.has_css_class("flowmux-agents-split"));
        let panel_scrolls: Vec<gtk::ScrolledWindow> = descendant_widgets(&sidebar.root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
            .collect();
        assert!(panel_scrolls.len() >= 2);
        assert!(
            panel_scrolls
                .iter()
                .filter(|scroll| {
                    !scroll.is_overlay_scrolling()
                        && scroll.vscrollbar_policy() == gtk::PolicyType::Automatic
                })
                .count()
                >= 2,
            "workspace and Agents lists must use persistent scrollbars"
        );

        let workspace = WorkspaceId::new();
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let current = [ActivityNowEntry {
            status_evidence: None,
            pending_waits: Vec::new(),
            turn_outcome: None,
            agent: "codex".into(),
            status: AgentStatus::Working,
            status_text: "Running tests".into(),
            seen: true,
            workspace,
            pane,
            surface,
            surface_label: "zsh".into(),
            color: "#abcdef".into(),
        }];
        sidebar.refresh_activity_panel(&current, Some(surface), |_| None);
        wait_for_activity_panel_layout(&sidebar).await;
        assert!(sidebar.activity_panel.is_visible());
        let (_, one_agent_natural_height, _, _) = sidebar
            .activity_panel
            .measure(gtk::Orientation::Vertical, sidebar.activity_panel.width());
        let one_agent_height = activity_split.height() - activity_split.position();
        assert!(
            (one_agent_height
                - one_agent_natural_height
                - ACTIVITY_PANEL_BOTTOM_PADDING_PX)
                .abs()
                <= 3,
            "one Agent must include bottom padding: actual={one_agent_height} natural={one_agent_natural_height}"
        );
        assert!(
            one_agent_height * 3 < activity_split.height(),
            "one Agent must not reserve the full lower third"
        );
        let rendered = sidebar.activity_panel.first_child().unwrap();
        let widgets = descendant_widgets(&rendered);
        let labels: Vec<gtk::Label> = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast().ok())
            .collect();
        assert!(labels.iter().any(|label| label.label() == "Agents"));
        assert!(labels
            .iter()
            .any(|label| label.label().starts_with("Running tests")));
        assert!(labels
            .iter()
            .all(|label| !matches!(label.label().as_str(), "NOW" | "RECENT" | "Session ended")));
        let summary = labels
            .iter()
            .find(|label| label.label().starts_with("Running tests"))
            .unwrap();
        assert!(summary.wraps());
        assert!(!summary.is_single_line_mode());
        assert_eq!(summary.lines(), 3);
        assert_eq!(summary.label(), "Running tests · zsh");
        assert!(summary.has_css_class("flowmux-sidebar-agent-working"));
        assert!(!summary.has_css_class("dim-label"));

        let icon = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Image>().ok())
            .find(|icon| icon.icon_name().as_deref() == Some("process-working-symbolic"))
            .expect("working Agent list item must show the working icon");
        assert!(icon.has_css_class("flowmux-sidebar-agent-working"));

        let scroll = widgets
            .iter()
            .find_map(|widget| widget.clone().downcast::<gtk::ScrolledWindow>().ok())
            .unwrap();
        assert!(scroll.vexpands());
        assert!(!scroll.is_overlay_scrolling());
        assert_eq!(scroll.vscrollbar_policy(), gtk::PolicyType::Automatic);
        let rows: Vec<gtk::Button> = widgets
            .iter()
            .cloned()
            .filter_map(|widget| widget.downcast().ok())
            .collect();
        assert!(rows.iter().all(|button| {
            button.tooltip_text().as_deref() != Some("Clear recent Agent activity")
        }));
        let selected = rows
            .into_iter()
            .find(|button| {
                descendant_labels(button)
                    .iter()
                    .any(|label| label.label().starts_with("Running tests"))
            })
            .unwrap();
        assert!(selected.is_sensitive());
        assert!(!selected.vexpands());
        assert_eq!(selected.valign(), gtk::Align::Start);
        assert!(selected.has_css_class("flowmux-agent-bar-item"));
        assert!(selected.has_css_class("flowmux-agent-bar-working"));
        assert!(selected.has_css_class("focused"));

        let item_row = selected.child().unwrap().downcast::<gtk::Box>().unwrap();
        let text = item_row
            .first_child()
            .unwrap()
            .next_sibling()
            .unwrap()
            .next_sibling()
            .unwrap()
            .downcast::<gtk::Box>()
            .unwrap();
        let heading = text.first_child().unwrap().downcast::<gtk::Box>().unwrap();
        let icon = heading
            .first_child()
            .unwrap()
            .downcast::<gtk::Image>()
            .unwrap();
        assert_eq!(
            icon.icon_name().as_deref(),
            Some("flowmux-agent-codex-symbolic")
        );
        assert_eq!(icon.pixel_size(), 14);
        assert!(descendant_labels(&selected)
            .iter()
            .any(|label| label.label() == "Tab-bound"));
        assert!(selected
            .tooltip_text()
            .unwrap()
            .contains(super::super::TAB_BOUND_AGENT_TOOLTIP));
        assert_eq!(
            icon.next_sibling()
                .unwrap()
                .downcast::<gtk::Label>()
                .unwrap()
                .label(),
            "codex"
        );

        selected.emit_clicked();
        gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;
        assert!(matches!(
            rx.try_recv().unwrap(),
            GtkCommand::OpenActivityTarget {
                workspace: target_workspace,
                pane: target_pane,
                surface: target_surface,
            } if target_workspace == workspace && target_pane == pane && target_surface == surface
        ));

        assert!(!sidebar.activity_layout.user_adjusted.get());
        sidebar.refresh_activity_panel(&[], None, |_| None);
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        assert!(!sidebar.activity_layout.user_adjusted.get());
        sidebar.refresh_activity_panel(&current, Some(surface), |_| None);
        wait_for_activity_panel_layout(&sidebar).await;
        assert!(!sidebar.activity_layout.user_adjusted.get());
        assert!(
            ((activity_split.height() - activity_split.position())
                - one_agent_natural_height
                - ACTIVITY_PANEL_BOTTOM_PADDING_PX)
                .abs()
                <= 3,
            "hiding and restoring Agents must preserve automatic sizing"
        );

        let maximum_auto_height = activity_split.height() / 3;
        let user_height = (one_agent_natural_height + 12).min(maximum_auto_height - 1);
        activity_split.set_position(activity_split.height() - user_height);
        assert!(sidebar.activity_layout.user_adjusted.get());
        sidebar.refresh_activity_panel(&current, Some(surface), |_| None);
        wait_for_activity_panel_layout(&sidebar).await;
        assert!(
            ((activity_split.height() - activity_split.position()) - user_height).abs() <= 3,
            "one Agent must first fill the user-adjusted height"
        );

        let two: Vec<_> = (0..2)
            .map(|index| {
                let mut entry = current[0].clone();
                entry.surface = SurfaceId::new();
                entry.status_text = format!("Growing Agent {index}");
                entry
            })
            .collect();
        sidebar.refresh_activity_panel(&two, Some(two[1].surface), |_| None);
        wait_for_activity_panel_layout(&sidebar).await;
        let (_, two_agent_natural_height, _, _) = sidebar
            .activity_panel
            .measure(gtk::Orientation::Vertical, sidebar.activity_panel.width());
        assert!(
            two_agent_natural_height > user_height
                && two_agent_natural_height + ACTIVITY_PANEL_BOTTOM_PADDING_PX
                    < maximum_auto_height,
            "test setup must place two Agents between the user height and one-third cap"
        );
        assert!(
            ((activity_split.height() - activity_split.position())
                - two_agent_natural_height
                - ACTIVITY_PANEL_BOTTOM_PADDING_PX)
                .abs()
                <= 3,
            "Agents must resume natural growth after filling the user height"
        );

        let many: Vec<_> = (0..8)
            .map(|index| {
                let mut entry = current[0].clone();
                entry.surface = SurfaceId::new();
                entry.status_text = format!("Agent {index}");
                entry
            })
            .collect();
        let bottom_surface = many.last().unwrap().surface;
        sidebar.refresh_activity_panel(&many, Some(bottom_surface), |_| None);
        wait_for_activity_panel_layout(&sidebar).await;
        let many_agent_height = activity_split.height() - activity_split.position();
        assert!(
            (many_agent_height * 3 - activity_split.height()).abs() <= 3,
            "overflowing Agents must stop growing at one third"
        );
        let adjustment = scroll.vadjustment();
        let bottom = adjustment.upper() - adjustment.page_size();
        assert!(bottom > 0.0, "test setup must overflow the Agents list");
        adjustment.set_value(bottom);
        let position = adjustment.value();
        sidebar.refresh_activity_panel(&many, Some(bottom_surface), |_| None);
        wait_for_activity_panel_layout(&sidebar).await;
        let refreshed_scroll = descendant_widgets(&rendered)
            .into_iter()
            .find_map(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
            .unwrap();
        assert_eq!(refreshed_scroll, scroll);
        assert_eq!(refreshed_scroll.vadjustment().value(), position);

        for (mode, icon) in [
            (AgentSortMode::Workspace, "view-list-ordered-symbolic"),
            (
                AgentSortMode::RecentlyFinished,
                "view-sort-descending-symbolic",
            ),
            (
                AgentSortMode::OldestFinished,
                "view-sort-ascending-symbolic",
            ),
            (AgentSortMode::Attention, "dialog-warning-symbolic"),
        ] {
            sidebar.agent_sort_button.emit_clicked();
            gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;
            assert!(
                matches!(rx.try_recv().unwrap(), GtkCommand::SetAgentSortMode { mode: sent } if sent == mode)
            );
            assert_eq!(sidebar.agent_sort_button.icon_name().as_deref(), Some(icon));
        }

        sidebar.agent_bar_button.emit_clicked();
        gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;
        assert!(!sidebar.activity_panel.is_visible());
        assert!(matches!(
            rx.try_recv().unwrap(),
            GtkCommand::SetAgentBarMode { enabled: true }
        ));

        let above_one_third_height = activity_split.height() / 3 + 24;
        let user_position = activity_split.height() - above_one_third_height;
        activity_split.set_position(user_position);
        sidebar.agent_bar_button.emit_clicked();
        wait_for_activity_panel_layout(&sidebar).await;
        assert!(sidebar.activity_panel.is_visible());
        assert_eq!(
            activity_split.position(),
            user_position,
            "switching modes must preserve the user-adjusted divider"
        );
        assert!(
            (activity_split.height() - activity_split.position()) * 3 > activity_split.height(),
            "test setup must preserve a user height above one third"
        );
        assert!(
            refreshed_scroll.vadjustment().upper() - refreshed_scroll.vadjustment().page_size()
                > 0.0,
            "a user height above one third must keep overflowing Agents scrollable"
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            GtkCommand::SetAgentBarMode { enabled: false }
        ));

        sidebar.refresh_activity_panel(&[], None, |_| None);
        assert!(
            !sidebar.activity_panel.is_visible(),
            "Agent Activity must hide when the last live Agent disappears"
        );
        window.close();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn refreshing_activity_content_preserves_live_row() {
        check_stable_activity_rows().await;
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn row_widget_builds_with_one_to_three_subtitle_lines() {
        let ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/home/u/dev/os/flowmux")));
        let bridge = crate::bridge::Bridge::new().0;
        let on_close: Rc<dyn Fn(WorkspaceId)> = Rc::new(|_| {});
        let on_hover = Rc::new(RefCell::new(None));

        for n in 0..=3 {
            let lines: Vec<String> = (0..n).map(|i| format!(".../line{i}")).collect();
            let details = WorkspaceRowDetails::path_only(&lines);
            let _ = row_widget(
                &ws,
                &details,
                on_close.clone(),
                Rc::new(|| {}),
                bridge.clone(),
                on_hover.clone(),
            );
        }
        // Even with 4 lines, WorkspaceRowDetails truncates to 3.
        let four = vec!["a".into(), "b".into(), "c".into(), "d-overflow".into()];
        let details = WorkspaceRowDetails::path_only(&four);
        let _ = row_widget(&ws, &details, on_close, Rc::new(|| {}), bridge, on_hover);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn unmapping_workspace_row_clears_hover() {
        let ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/tmp/flowmux")));
        let hovered = Rc::new(Cell::new(true));
        let hovered_for_handler = hovered.clone();
        let on_hover: WorkspaceHoverHandler = Rc::new(move |_, _, value| {
            hovered_for_handler.set(value);
        });
        let row = row_widget(
            &ws,
            &WorkspaceRowDetails::default(),
            Rc::new(|_| {}),
            Rc::new(|| {}),
            crate::bridge::Bridge::new().0,
            Rc::new(RefCell::new(Some(on_hover))),
        );
        let window = gtk::Window::builder().child(&row.root).build();
        window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;
        assert!(row.root.is_mapped());

        window.set_child(gtk::Widget::NONE);
        gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;

        assert!(!hovered.get(), "unmapped row retained stale hover state");
        window.close();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn row_widget_builds_with_agent_blocks_and_paths() {
        let ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/home/u/dev/os/flowmux")));
        let bridge = crate::bridge::Bridge::new().0;
        let on_close: Rc<dyn Fn(WorkspaceId)> = Rc::new(|_| {});
        let details = WorkspaceRowDetails {
            agent_blocks: vec![WorkspaceRowAgentBlock {
                agent_name: "codex".into(),
                status: AgentStatus::Working,
                seen: true,
                status_text: "running tests".into(),
                path: Some(".../dev/os/flowmux".into()),
                overflow_count: 1,
            }],
            path_lines: vec![".../fallback/path".into()],
        };
        let _ = row_widget(
            &ws,
            &details,
            on_close,
            Rc::new(|| {}),
            bridge,
            Rc::new(RefCell::new(None)),
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_agent_icons_follow_caption_size() {
        let display = gtk::gdk::Display::default().unwrap();
        let provider = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let theme = crate::theme::ResolvedTheme::resolve(&Default::default());
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.add_css_class("flowmux-sidebar-shell");
        let mut icons = Vec::new();
        for agent in ["codex", "claude", "gemini", "opencode"] {
            let header = agent_block_header(&agent_block(agent, None));
            let status = header.first_child().unwrap();
            let icon = status
                .next_sibling()
                .unwrap()
                .downcast::<gtk::Image>()
                .unwrap();
            assert_eq!(
                icon.icon_name().as_deref(),
                Some(crate::builtin_icons::agent_icon_name(agent))
            );
            let label = icon
                .next_sibling()
                .unwrap()
                .downcast::<gtk::Label>()
                .unwrap();
            assert_eq!(label.label(), agent);
            content.append(&header);
            icons.push(icon);
        }
        let window = gtk::Window::builder().child(&content).build();
        window.present();
        // 1em of the 10pt caption font, in whole pixels.
        for (zoom, size) in [(100, 13), (200, 26)] {
            provider.load_from_string(&theme.css("#fff4b3", 0.5, zoom));
            gtk::glib::timeout_future(std::time::Duration::from_millis(100)).await;
            for icon in &icons {
                assert!(icon.is_mapped());
                assert_eq!(icon.pixel_size(), -1);
                assert_eq!(icon.width(), size);
                assert_eq!(icon.height(), icon.width());
            }
        }
        window.close();
        gtk::style_context_remove_provider_for_display(&display, &provider);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn metadata_widgets_have_expected_tree_gutter_depths() {
        let mut ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/tmp/flowmux")));

        let empty = build_meta_column(&ws, &WorkspaceRowDetails::default());
        assert!(tree_gutter_widths(&empty).is_empty());

        let details = WorkspaceRowDetails {
            agent_blocks: vec![agent_block("codex", Some(".../dev/os/flowmux"))],
            path_lines: vec![".../fallback/path".into()],
        };
        let with_agent = build_meta_column(&ws, &details);
        assert_eq!(tree_gutter_widths(&with_agent), vec![14, 28, 28, 14]);

        ws.listening_ports = vec![8080];
        let aux_only = build_meta_column(&ws, &WorkspaceRowDetails::default());
        assert_eq!(tree_gutter_widths(&aux_only), vec![14]);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn long_tree_metadata_remains_ellipsized_at_narrow_widths() {
        let mut ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/tmp/flowmux")));
        ws.name = "an-extremely-long-workspace-name-that-must-fit-a-narrow-panel".into();
        let details = WorkspaceRowDetails {
            agent_blocks: vec![agent_block(
                "an-extremely-long-agent-name-that-must-be-truncated",
                Some(".../a/very/long/agent/path/that/must/be/truncated"),
            )],
            path_lines: vec![".../another/very/long/fallback/path/to/truncate".into()],
        };
        let meta = build_meta_column(&ws, &details);
        meta.set_size_request(96, -1);

        let labels = descendant_labels(&meta);
        assert!(labels.iter().any(|label| {
            label.label().contains("long-agent-name")
                && label.ellipsize() == gtk::pango::EllipsizeMode::End
        }));
        assert_eq!(
            labels
                .iter()
                .filter(|label| label.label().contains("long/") && label.has_css_class("caption"))
                .count(),
            2
        );
        assert!(labels
            .iter()
            .filter(|label| label.label().contains("long/"))
            .all(|label| label.ellipsize() == gtk::pango::EllipsizeMode::Middle));
        assert_eq!(tree_gutter_widths(&meta), vec![14, 28, 28, 14]);
    }

    #[test]
    fn row_keeps_its_widgets_when_only_agent_status_text_changes() {
        let state = |block: WorkspaceRowAgentBlock| WorkspaceRowRenderState {
            title: "ws".into(),
            color: None,
            details: WorkspaceRowDetails {
                agent_blocks: vec![block],
                path_lines: vec!["~/src".into()],
            },
            linked_pr: None,
            listening_ports: Vec::new(),
            attention: flowmux_core::AgentAttentionSummary::default(),
        };
        let before = state(agent_block("claude", Some("~/src")));
        let ticked = state(WorkspaceRowAgentBlock {
            status_text: "Crystallizing… (2m 41s)".into(),
            ..agent_block("claude", Some("~/src"))
        });
        assert!(!before.metadata_matches(&ticked));
        assert!(before.metadata_matches_except_status_text(&ticked));

        let stopped = state(WorkspaceRowAgentBlock {
            status: AgentStatus::Idle,
            ..agent_block("claude", Some("~/src"))
        });
        assert!(!before.metadata_matches_except_status_text(&stopped));
        let moved = state(agent_block("claude", Some("~/other")));
        assert!(!before.metadata_matches_except_status_text(&moved));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn agent_status_text_updates_in_place_and_working_shows_its_icon() {
        check_workspace_row_status_ticks();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn redrawing_workspace_reuses_row_widgets_and_removal_releases_them() {
        let bridge = crate::bridge::Bridge::new().0;
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge,
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let mut ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/tmp/worktree")));
        sidebar.upsert(&ws);

        let row = sidebar.rows.borrow()[0].1.clone();
        let old_child = row.child().expect("workspace row child").downgrade();
        let old_meta = sidebar.row_widgets.borrow()[&ws.id].meta.clone();
        let old_row = row.downgrade();

        ws.name = "updated".into();
        sidebar.upsert(&ws);
        assert_eq!(
            old_child.upgrade().as_ref(),
            row.child().as_ref(),
            "redraw replaced the stable row widget tree"
        );
        assert_eq!(sidebar.row_widgets.borrow()[&ws.id].meta, old_meta);
        assert!(sidebar.workspace_row_contains(ws.id, "updated"));

        sidebar.remove(ws.id);
        drop(row);
        assert!(
            old_row.upgrade().is_none(),
            "removal retained the detached list row"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_close_is_pickable_before_the_first_hover() {
        let ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/tmp/worktree")));
        let row = row_widget(
            &ws,
            &WorkspaceRowDetails::default(),
            Rc::new(|_| {}),
            Rc::new(|| {}),
            Bridge::new().0,
            Rc::new(RefCell::new(None)),
        );
        let close = row.root.last_child().unwrap();
        assert!(close.can_target(), "hover must not change the hit target");
        let window = gtk::Window::builder()
            .default_width(260)
            .child(&row.root)
            .build();
        window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        let bounds = close.compute_bounds(&row.root).unwrap();
        let picked = row
            .root
            .pick(
                bounds.center().x().into(),
                bounds.center().y().into(),
                gtk::PickFlags::DEFAULT,
            )
            .unwrap();
        assert!(picked == close || picked.is_ancestor(&close));
        window.destroy();
    }

    #[test]
    fn agent_block_label_text_marks_overflow_count_with_agent_word() {
        let mut block = WorkspaceRowAgentBlock {
            agent_name: "claude".into(),
            status: AgentStatus::Working,
            seen: true,
            status_text: "running tests".into(),
            path: None,
            overflow_count: 0,
        };

        assert_eq!(agent_block_label_text(&block), "claude");
        block.overflow_count = 1;
        assert_eq!(agent_block_label_text(&block), "claude +1 agent");
        block.overflow_count = 3;
        assert_eq!(agent_block_label_text(&block), "claude +3 agents");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn footer_orders_agents_bar_before_usage_overview_worktrees_and_file_browser_buttons() {
        let (bridge, rx) = crate::bridge::Bridge::new();
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge,
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let footer = descendant_widgets(&sidebar.root)
            .into_iter()
            .find(|widget| widget.widget_name() == "flowmux-footer-actions")
            .unwrap()
            .downcast::<gtk::Box>()
            .unwrap();
        let office = descendant_widgets(&sidebar.root)
            .into_iter()
            .find(|widget| widget.widget_name() == "flowmux-agent-office-button")
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        assert_eq!(
            office.next_sibling().as_ref(),
            Some(sidebar.agent_sort_button.upcast_ref())
        );
        assert_eq!(
            office.tooltip_text().as_deref(),
            Some("AgentOffice (Ctrl+Alt+O)")
        );
        let scroll = descendant_widgets(&sidebar.root)
            .into_iter()
            .find(|widget| widget.widget_name() == "flowmux-footer-actions-scroll")
            .unwrap();
        assert_eq!(
            scroll.prev_sibling().unwrap().tooltip_text().as_deref(),
            Some("Options")
        );
        assert!(scroll.prev_sibling().unwrap().prev_sibling().is_none());
        office.emit_clicked();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::ToggleAgentOffice
        ));
        let mut names = Vec::new();
        let mut child = footer.first_child();
        while let Some(widget) = child {
            names.push(widget.widget_name().to_string());
            child = widget.next_sibling();
        }

        let usage = names
            .iter()
            .position(|name| name == "flowmux-usage-button")
            .expect("usage button must exist");
        let agents = names
            .iter()
            .position(|name| name == "flowmux-agent-bar-button")
            .expect("Agents bar button must exist");
        let flow = names
            .iter()
            .position(|name| name == "flowmux-session-flow-button")
            .unwrap();
        assert_eq!(agents + 1, flow);
        assert_eq!(flow + 1, usage);
        let flow_button =
            std::iter::successors(footer.first_child(), |widget| widget.next_sibling())
                .find(|widget| widget.widget_name() == "flowmux-session-flow-button")
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
        assert_eq!(
            flow_button.tooltip_text().as_deref(),
            Some("Session Flow (Ctrl+Alt+B)")
        );
        flow_button.emit_clicked();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::SessionFlow(crate::ui::session_flow::FlowAction::ToggleActive)
        ));
        assert_eq!(
            agents, 0,
            "Agents bar is the first scrollable footer action"
        );
        assert!(!names
            .iter()
            .any(|name| name == "flowmux-agent-office-button"));
        assert_eq!(
            sidebar.agent_bar_button.tooltip_text().as_deref(),
            Some("Agents bar")
        );
        assert_eq!(
            sidebar.usage_button().tooltip_text().as_deref(),
            Some("AI usage (Ctrl+Alt+U)")
        );
        let overview = names
            .iter()
            .position(|name| name == "flowmux-workspace-overview-button")
            .expect("workspace overview button must exist");
        let diff = names
            .iter()
            .position(|name| name == "flowmux-diff-button")
            .unwrap();
        assert_eq!(usage + 1, diff);
        assert_eq!(diff + 1, overview);
        let overview_button =
            std::iter::successors(footer.first_child(), |widget| widget.next_sibling())
                .find(|widget| widget.widget_name() == "flowmux-workspace-overview-button")
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
        assert_eq!(
            overview_button.tooltip_text().as_deref(),
            Some("Workspace overview (Ctrl+Alt+K)")
        );
        overview_button.emit_clicked();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::ToggleWorkspaceOverview
        ));
        let worktrees = names
            .iter()
            .position(|name| name == "flowmux-worktree-button")
            .expect("worktree button must exist");
        let folder = names
            .iter()
            .position(|name| name == "flowmux-file-browser-button")
            .expect("file browser button must exist");
        assert_eq!(overview + 1, worktrees);
        assert_eq!(worktrees + 1, folder);
        let session_button =
            std::iter::successors(footer.first_child(), |widget| widget.next_sibling())
                .find(|widget| widget.widget_name() == "flowmux-session-button")
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
        assert_eq!(
            session_button.tooltip_text().as_deref(),
            Some("Agent sessions (Ctrl+Alt+J)")
        );
        assert_eq!(
            session_button.action_name().as_deref(),
            Some("win.toggle-session-panel")
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn workspace_titles_track_display_title_through_rename() {
        let bridge = crate::bridge::Bridge::new().0;
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge,
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let titles = sidebar.workspace_titles();

        let mut ws = ws_with_active_terminal_cwd(Some(PathBuf::from("/home/u/dev/projA")));
        ws.name = "projA".into();
        sidebar.upsert(&ws);
        assert_eq!(
            titles
                .borrow()
                .iter()
                .find(|(id, _)| *id == ws.id)
                .map(|(_, n)| n.clone()),
            Some("projA".to_string()),
            "auto name shows when no custom title",
        );

        // A rename sets custom_title; the cache must follow display_title.
        ws.custom_title = Some("MyName".into());
        sidebar.upsert(&ws);
        assert_eq!(
            titles
                .borrow()
                .iter()
                .find(|(id, _)| *id == ws.id)
                .map(|(_, n)| n.clone()),
            Some("MyName".to_string()),
            "custom title is reflected after rename",
        );
    }

    #[test]
    fn sidebar_tab_target_rejects_workspace_and_managed_agent_formats() {
        let workspace_provider = workspace_dnd_content_provider(WorkspaceId::new());
        let formats = workspace_provider.formats();

        assert!(formats.contain_mime_type(WORKSPACE_DND_MIME));
        assert!(formats.contains_type(gtk::glib::types::Type::STRING));
        assert!(!sidebar_tab_drop_accepts_formats(&formats));
        let managed_formats = gtk::gdk::ContentFormats::builder()
            .add_mime_type(MANAGED_AGENT_DND_MIME)
            .add_type(gtk::glib::types::Type::STRING)
            .build();
        assert!(!sidebar_tab_drop_accepts_formats(&managed_formats));
        let tab_formats = gtk::gdk::ContentFormats::builder()
            .add_mime_type(crate::ui::workspace_view::TAB_DND_MIME)
            .add_type(gtk::glib::types::Type::STRING)
            .build();
        assert!(sidebar_tab_drop_accepts_formats(&tab_formats));

        let legacy_tab_formats = gtk::gdk::ContentFormats::builder()
            .add_type(gtk::glib::types::Type::STRING)
            .build();
        assert!(sidebar_tab_drop_accepts_formats(&legacy_tab_formats));
    }

    /// Selecting a workspace scrolled out of the side panel brings its row into view.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn selecting_a_workspace_scrolls_its_row_into_view() {
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            crate::bridge::Bridge::new().0,
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );
        let ids: Vec<WorkspaceId> = (0..24)
            .map(|index| {
                let mut ws = ws_with_active_terminal_cwd(None);
                ws.name = format!("workspace-{index}");
                sidebar.upsert(&ws);
                ws.id
            })
            .collect();
        let window = gtk::Window::builder()
            .default_width(280)
            .default_height(320)
            .child(&sidebar.root)
            .build();
        window.present();
        let context = gtk::glib::MainContext::default();
        let settle = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
            }
        };
        settle();
        let scroll = sidebar
            .list
            .parent()
            .and_then(|viewport| viewport.parent())
            .and_downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let last = sidebar.rows.borrow().last().unwrap().1.clone();
        let visible = || {
            last.compute_bounds(&scroll).is_some_and(|bounds| {
                bounds.y() >= 0.0 && bounds.y() + bounds.height() <= scroll.height() as f32 + 0.5
            })
        };
        assert!(!visible(), "the test needs the last row out of view");

        sidebar.select_workspace(*ids.last().unwrap());
        // The scrolled window animates the scroll.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !visible() && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        assert!(visible(), "the selected row stayed out of view");

        // A workspace created and selected in the same turn has no allocation yet.
        scroll.vadjustment().set_value(0.0);
        settle();
        let mut created = ws_with_active_terminal_cwd(None);
        created.name = "workspace-new".into();
        sidebar.upsert(&created);
        sidebar.select_workspace(created.id);
        let last = sidebar.rows.borrow().last().unwrap().1.clone();
        let visible = || {
            last.compute_bounds(&scroll).is_some_and(|bounds| {
                bounds.height() > 0.0
                    && bounds.y() >= 0.0
                    && bounds.y() + bounds.height() <= scroll.height() as f32 + 0.5
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !visible() && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        assert!(visible(), "the created row stayed out of view");
        window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn removing_workspace_preserves_survivor_order_for_followup_reorder() {
        let bridge = crate::bridge::Bridge::new().0;
        let sidebar = Sidebar::new(
            |_| {},
            |_| {},
            || {},
            bridge,
            NotificationStore::new(),
            ActivityStore::new(),
            None,
            UsagePopover::new(None),
            false,
        );

        let workspaces: Vec<Workspace> = (0..4)
            .map(|index| {
                let mut ws = ws_with_active_terminal_cwd(Some(PathBuf::from(format!(
                    "/tmp/flowmux-sidebar-order-{index}"
                ))));
                ws.name = format!("workspace-{index}");
                ws
            })
            .collect();
        for ws in &workspaces {
            sidebar.upsert(ws);
        }
        let ids: Vec<WorkspaceId> = workspaces.iter().map(|ws| ws.id).collect();

        sidebar.remove(ids[1]);

        let row_ids: Vec<WorkspaceId> = sidebar.rows.borrow().iter().map(|(id, _)| *id).collect();
        assert_eq!(row_ids, vec![ids[0], ids[2], ids[3]]);
        let row_positions: Vec<i32> = sidebar
            .rows
            .borrow()
            .iter()
            .map(|(_, row)| row.index())
            .collect();
        assert_eq!(row_positions, vec![0, 1, 2]);

        sidebar.select_workspace(ids[3]);
        assert_eq!(sidebar.selected_workspace(), Some(ids[3]));
        sidebar.reorder(ids[3], 0);

        let expected = vec![ids[3], ids[0], ids[2]];
        let reordered_rows: Vec<WorkspaceId> =
            sidebar.rows.borrow().iter().map(|(id, _)| *id).collect();
        let reordered_titles: Vec<WorkspaceId> = sidebar
            .workspace_titles()
            .borrow()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(reordered_rows, expected);
        assert_eq!(reordered_titles, expected);
        assert_eq!(sidebar.selected_workspace(), Some(ids[3]));
        let reordered_positions: Vec<i32> = sidebar
            .rows
            .borrow()
            .iter()
            .map(|(_, row)| row.index())
            .collect();
        assert_eq!(reordered_positions, vec![0, 1, 2]);
    }
}
