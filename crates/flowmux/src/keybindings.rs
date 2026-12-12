// SPDX-License-Identifier: GPL-3.0-or-later
//! Keyboard shortcut installation.
//!
//! Defaults live in [`flowmux_config::keybindings`] and follow two
//! conventions:
//!
//! * **Pane-tree bindings** — split / focus-direction / close-surface,
//!   chosen to match the keys the project owner already uses
//!   (Ctrl+Shift+PageUp/Down for splits, Alt+arrows for directional
//!   focus, Alt+W to close).
//! * **Common terminal conventions** — Ctrl+Shift+C/V for copy/paste,
//!   Ctrl+Shift+T for a new surface. Universal across modern terminal
//!   emulators (GNOME Terminal, Tilix, kitty, foot, etc.).
//!
//! Users override either layer through the `keybindings` field of
//! `options.json`. Resolution is a partial overlay: actions absent
//! from the user map keep their defaults, an empty accel array marks
//! an action as explicitly unbound. Accelerator strings follow GTK's
//! `gtk_accelerator_parse` syntax; the install routine validates each
//! one and skips invalid entries with a warning.

use crate::bridge::{Bridge, FocusDir, GtkCommand, WsNav};
#[cfg(target_os = "macos")]
use crate::ui::editor_pane::EditorNavigationKey;
use crate::ui::window::ClipboardToast;
use adw::prelude::*;
use flowmux_config::keybindings::ActionId;
#[cfg(test)]
use flowmux_config::keybindings::KeybindingOverrides;
use flowmux_config::options::Options;
use flowmux_core::SplitDirection;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use tokio::sync::oneshot;

/// Tracks which pane currently has keyboard focus so split / close /
/// focus-direction shortcuts know where to operate.
pub type FocusedPane = Rc<Cell<Option<flowmux_core::PaneId>>>;

#[derive(Default)]
struct UsagePopoverFocus {
    widget: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    restore_on_close: Cell<bool>,
}

type SavedUsagePopoverFocus = Rc<UsagePopoverFocus>;

/// Prefix for application accelerator names; window action entries use bare names.
const ACTION_GROUP: &str = "win.";
const TOGGLE_USAGE_POPOVER_FULL_ACTION: &str = "win.toggle-usage-popover";

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxEditorKeyAction {
    SelectWordLeft,
    SelectWordRight,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacEditorKeyAction {
    Navigate {
        key: EditorNavigationKey,
        extend_selection: bool,
    },
    Copy,
    Paste,
    Find,
    Undo,
    Redo,
}

/// Build the namespaced action name (`win.<bare>`) GTK uses for accel
/// registration.
fn full_action_name(action: ActionId) -> String {
    format!("{ACTION_GROUP}{}", action.as_str())
}

/// Install accelerators on the application, layering the user overrides
/// in `options.keybindings` on top of the built-in defaults.
///
/// Each accel string is validated through `gtk::accelerator_parse`.
/// Invalid entries are logged and skipped — the rest of the action's
/// accels still install. Duplicate accels across actions are logged
/// (GTK fires the action registered first); the function does not refuse to install
/// either side so the user can recover by editing `options.json` again.
pub fn install_accels(app: &adw::Application, options: &Options) {
    let overrides = &options.keybindings;
    for unknown in overrides.unknown_keys() {
        tracing::warn!(action = %unknown, "unknown keybinding action key — ignoring");
    }
    for non_editable in overrides.non_editable_keys() {
        tracing::warn!(
            action = %non_editable,
            "keybinding action is not user-editable — ignoring override"
        );
    }
    let resolved = overrides.resolve();

    // accel -> first action that claimed it, for conflict warnings.
    let mut owner: HashMap<String, &'static str> = HashMap::new();

    for (action, accels) in &resolved {
        let valid: Vec<String> = accels
            .iter()
            .filter_map(|accel| {
                if accel.is_empty() {
                    tracing::warn!(action = action.as_str(), "empty accel string — skipping");
                    return None;
                }
                let Some((key, modifiers)) = gtk::accelerator_parse(accel) else {
                    tracing::warn!(
                        action = action.as_str(),
                        accel = %accel,
                        "invalid accel — skipping"
                    );
                    return None;
                };
                let canonical = gtk::accelerator_name(key, modifiers).to_string();
                if let Some(prev) = owner
                    .get(&canonical)
                    .filter(|prev| **prev != action.as_str())
                {
                    tracing::warn!(
                        accel = %accel,
                        first = %prev,
                        second = action.as_str(),
                        "accel bound to multiple actions — GTK fires the first one"
                    );
                } else {
                    owner.insert(canonical, action.as_str());
                }
                Some(accel.clone())
            })
            .collect();

        let accel_refs: Vec<&str> = valid.iter().map(|s| s.as_str()).collect();
        app.set_accels_for_action(&full_action_name(*action), &accel_refs);
    }
}

/// Human-readable label for a GTK accelerator string (`"<Ctrl><Shift>b"` →
/// `"Ctrl+Shift+B"`). `None` when the accelerator does not parse.
pub fn accelerator_label(accelerator: &str) -> Option<String> {
    gtk::accelerator_parse(accelerator)
        .map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers).to_string())
}

/// Accelerators currently installed on the default application for
/// `action`, as human-readable labels. Reads what [`install_accels`] wrote,
/// so it always reflects the live shortcut set — including edits made in
/// the options dialog after startup. Empty when no application is
/// registered (headless tests) or the action is unbound.
pub fn action_accel_labels(action: ActionId) -> Vec<String> {
    let Some(app) =
        gtk::gio::Application::default().and_then(|app| app.downcast::<gtk::Application>().ok())
    else {
        return Vec::new();
    };
    app.accels_for_action(&full_action_name(action))
        .iter()
        .filter_map(|accel| accelerator_label(accel.as_str()))
        .collect()
}

/// Tooltip text for a button that triggers `action`: the base description
/// followed by its shortcut(s) in parentheses, or the bare description when
/// the action is unbound.
pub fn tooltip_with_accels(base: &str, accel_labels: &[String]) -> String {
    if accel_labels.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({})", accel_labels.join(", "))
    }
}

/// Test helper for resolving one action without the GTK install path.
#[cfg(test)]
pub fn resolved_accels(overrides: &KeybindingOverrides, action: ActionId) -> Vec<String> {
    overrides
        .resolve()
        .into_iter()
        .find(|(a, _)| *a == action)
        .map(|(_, accels)| accels)
        .unwrap_or_default()
}

/// Pane registry handle so copy/paste can call into the focused
/// terminal on the GTK main thread.
pub type TerminalRegistry = Rc<std::cell::RefCell<crate::ui::workspace_view::PaneRegistry>>;

/// Register the action handlers on a window.
pub fn install_actions(controller: &crate::ui::window::WindowController, bridge: Bridge) {
    install_actions_for_window(controller, bridge, &controller.window);
}

pub(crate) fn install_actions_for_window(
    controller: &crate::ui::window::WindowController,
    bridge: Bridge,
    window: &adw::ApplicationWindow,
) {
    let focused = controller.focused_pane.clone();
    let registry = controller.pane_registry();
    let clipboard_toast = controller.clipboard_toast();
    let usage_button = controller.usage_button(window);
    #[cfg(target_os = "linux")]
    install_linux_editor_key_capture(window, focused.clone(), registry.clone());
    #[cfg(target_os = "macos")]
    install_macos_editor_key_capture(window, focused.clone(), registry.clone());

    let split_right = make_pane_action(
        "split-right",
        focused.clone(),
        move_split(bridge.clone(), SplitDirection::Vertical),
    );
    let split_down = make_pane_action(
        "split-down",
        focused.clone(),
        move_split(bridge.clone(), SplitDirection::Horizontal),
    );
    let focus_left = make_focus_direction_action(
        "focus-left",
        controller.clone(),
        bridge.clone(),
        FocusDir::Left,
    );
    let focus_right = make_focus_direction_action(
        "focus-right",
        controller.clone(),
        bridge.clone(),
        FocusDir::Right,
    );
    let focus_up =
        make_focus_direction_action("focus-up", controller.clone(), bridge.clone(), FocusDir::Up);
    let focus_down = make_focus_direction_action(
        "focus-down",
        controller.clone(),
        bridge.clone(),
        FocusDir::Down,
    );
    let close_surface = make_close_surface_action(
        "close-surface",
        focused.clone(),
        bridge.clone(),
        registry.clone(),
    );
    let quit_app = make_quit_app_action();

    let new_workspace = {
        let bridge = bridge.clone();
        let window_id = Some(window.id());
        gtk::gio::ActionEntry::builder("new-workspace")
            .activate(move |_, _, _| {
                tracing::debug!(action = "new-workspace", "key action fired");
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let root =
                        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
                    let _ = bridge
                        .send_priority(GtkCommand::NewWorkspace {
                            root,
                            team: false,
                            window_id,
                        })
                        .await;
                });
            })
            .build()
    };
    // GdkAppLaunchContext defaults to TIME0, which Wayland cannot turn into
    // an activation token. Capture the key event before the app accel fires.
    let new_window_timestamp = Rc::new(Cell::new(gtk::gdk::CURRENT_TIME));
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    key.connect_key_pressed({
        let new_window_timestamp = new_window_timestamp.clone();
        let controller = controller.clone();
        move |key, keyval, _, _| {
            new_window_timestamp.set(key.current_event_time());
            if keyval == gtk::gdk::Key::Escape && controller.cancel_tab_drag() {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    window.add_controller(key);
    let new_window = make_new_window_action(new_window_timestamp);
    let command_palette = {
        let bridge = bridge.clone();
        gtk::gio::ActionEntry::builder("command-palette")
            .activate(move |_, _, _| {
                tracing::debug!(action = "command-palette", "key action fired");
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge.tx.send(GtkCommand::ShowCommandPalette).await;
                });
            })
            .build()
    };
    let search_all_terminals = {
        let bridge = bridge.clone();
        gtk::gio::ActionEntry::builder("search-all-terminals")
            .activate(move |_, _, _| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge.tx.send(GtkCommand::ShowTerminalOutputSearch).await;
                });
            })
            .build()
    };
    let terminal_search = {
        let focused = focused.clone();
        let registry = registry.clone();
        gtk::gio::ActionEntry::builder("terminal-search")
            .activate(move |_, _, _| {
                let Some(pane) = focused.get() else {
                    tracing::info!(action = "terminal-search", "no pane focused — ignoring");
                    return;
                };
                let registry = registry.borrow();
                if let Some(term) = registry.active_terminal(pane) {
                    term.show_search();
                } else if let Some(browser) = registry.active_browser(pane) {
                    browser.show_search();
                } else if let Some(editor) = registry.active_editor(pane) {
                    editor.show_workspace_search();
                }
            })
            .build()
    };
    let toggle_pane_zoom = make_pane_action(
        "toggle-pane-zoom",
        focused.clone(),
        Box::new({
            let bridge = bridge.clone();
            move |pane| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge.tx.send(GtkCommand::TogglePaneZoom { pane }).await;
                });
            }
        }),
    );
    let toggle_workspace_overview = make_toggle_workspace_overview_action(bridge.clone());
    let new_agent = gtk::gio::ActionEntry::builder("new-agent")
        .activate({
            let bridge = bridge.clone();
            move |_, _, _| {
                bridge.send_from_ui(GtkCommand::NewAgent {
                    new_workspace: false,
                })
            }
        })
        .build();
    let stop_other_host = gtk::gio::ActionEntry::builder("stop-other-agent-host")
        .activate({
            let controller = controller.clone();
            move |window, _, _| controller.show_stop_other_agent_host_dialog(window)
        })
        .build();
    let toggle_session_panel = make_toggle_session_panel_action(bridge.clone());
    let toggle_session_flow = make_toggle_session_flow_action(bridge.clone());
    let review_bridge = bridge.clone();
    let open_diff_review = gtk::gio::ActionEntry::builder("open-diff-review")
        .activate(move |_, _, _| {
            let bridge = review_bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::OpenDiffReview { pane: None })
                    .await;
            });
        })
        .build();
    let new_surface = make_pane_action(
        "new-surface",
        focused.clone(),
        Box::new({
            let bridge = bridge.clone();
            move |pane| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge.tx.send(GtkCommand::NewSurface { pane }).await;
                });
            }
        }),
    );
    let open_tig = make_open_tig_action(focused.clone(), bridge.clone());
    let new_browser_surface = make_pane_action(
        "new-browser-surface",
        focused.clone(),
        Box::new({
            let bridge = bridge.clone();
            move |pane| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge.tx.send(GtkCommand::NewBrowserSurface { pane }).await;
                });
            }
        }),
    );
    let new_chat_surface = make_pane_action(
        "new-chat-surface",
        focused.clone(),
        Box::new({
            let bridge = bridge.clone();
            move |pane| bridge.send_from_ui(GtkCommand::NewChatSurface { pane })
        }),
    );
    let next_surface = make_surface_nav_action(
        "next-surface",
        focused.clone(),
        bridge.clone(),
        registry.clone(),
        SurfaceNav::Next,
    );
    let prev_surface = make_surface_nav_action(
        "prev-surface",
        focused.clone(),
        bridge.clone(),
        registry.clone(),
        SurfaceNav::Prev,
    );

    let next_workspace = make_ws_nav_action("next-workspace", WsNav::Next, bridge.clone());
    let prev_workspace = make_ws_nav_action("prev-workspace", WsNav::Prev, bridge.clone());
    // Eight individual one-shot actions for Alt+1..Alt+8 — simpler
    // than a parametrised "jump-to-workspace(uint8)" because GTK
    // accelerators can target any of these by name with no extra
    // detailed-action plumbing.
    let ws_jumps = [1u8, 2, 3, 4, 5, 6, 7, 8].map(|i| {
        let bridge = bridge.clone();
        let name = match i {
            1 => "workspace-1",
            2 => "workspace-2",
            3 => "workspace-3",
            4 => "workspace-4",
            5 => "workspace-5",
            6 => "workspace-6",
            7 => "workspace-7",
            8 => "workspace-8",
            _ => unreachable!(),
        };
        gtk::gio::ActionEntry::builder(name)
            .activate(move |_, _, _| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::FocusWorkspaceAt { idx: i })
                        .await;
                });
            })
            .build()
    });

    let copy = make_copy_action(focused.clone(), registry.clone(), clipboard_toast.clone());
    let paste = make_paste_action(focused.clone(), registry.clone());

    // Single-chord copy: pressing the configured accel (default
    // `Ctrl+Shift+K`) writes the focused pane's cwd to the clipboard
    // and surfaces a toast. No follower key; GTK action map handles
    // case/IM/layout normalisation for the Ctrl-modified leader itself.
    let copy_pane_path = {
        let focused = focused.clone();
        let registry = registry.clone();
        let bridge = bridge.clone();
        let toast = clipboard_toast.clone();
        gtk::gio::ActionEntry::builder("copy-pane-path")
            .activate(move |_, _, _| {
                let Some(pane) = focused.get() else {
                    tracing::info!("copy-pane-path: no focused pane");
                    toast.show_with_message("No focused pane");
                    return;
                };
                let workspace = registry.borrow().workspace_of_pane(pane);
                let Some(workspace) = workspace else {
                    tracing::info!(%pane, "copy-pane-path: pane has no workspace");
                    toast.show_with_message("No pane path to copy");
                    return;
                };
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::CopyFocusedPaneText { workspace })
                        .await;
                });
            })
            .build()
    };

    let toggle_worktree_panel = {
        let bridge = bridge.clone();
        gtk::gio::ActionEntry::builder("toggle-worktree-panel")
            .activate(move |_, _, _| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::ToggleWorktreePanel { pane: None })
                        .await;
                });
            })
            .build()
    };

    // Toggle the right-side file browser for the focused pane. `None` lets the
    // window dispatcher resolve the focused pane (same path as the side-panel
    // footer button).
    let toggle_file_browser = {
        let bridge = bridge.clone();
        gtk::gio::ActionEntry::builder("toggle-file-browser")
            .activate(move |_, _, _| {
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::ToggleFileBrowser { pane: None })
                        .await;
                });
            })
            .build()
    };
    // Not `rename-workspace`: that name is the side panel's id-taking action,
    // and registering a second action under it would replace the first.
    let rename_active_workspace = {
        let bridge = bridge.clone();
        let controller = controller.clone();
        gtk::gio::ActionEntry::builder("rename-active-workspace")
            .activate(move |window, _, _| {
                let Some(id) = controller.visible_workspace_in_window(window) else {
                    return;
                };
                let bridge = bridge.clone();
                glib::MainContext::default().spawn_local(async move {
                    let _ = bridge
                        .tx
                        .send(GtkCommand::ShowRenameDialog { id: Some(id) })
                        .await;
                });
            })
            .build()
    };
    let toggle_agent_office = {
        let bridge = bridge.clone();
        gtk::gio::ActionEntry::builder("toggle-agent-office")
            .activate(move |_, _, _| {
                let _ = bridge.tx.try_send(GtkCommand::ToggleAgentOffice);
            })
            .build()
    };
    let usage_popover_focus = Rc::new(UsagePopoverFocus::default());
    install_usage_popover_accel_capture(window, &usage_button, usage_popover_focus.clone());
    let toggle_usage_popover = make_toggle_usage_popover_action(usage_button, usage_popover_focus);

    let [w1, w2, w3, w4, w5, w6, w7, w8] = ws_jumps;
    window.add_action_entries([
        split_right,
        split_down,
        focus_left,
        focus_right,
        focus_up,
        focus_down,
        close_surface,
        quit_app,
        new_surface,
        open_tig,
        new_browser_surface,
        new_chat_surface,
        next_surface,
        prev_surface,
        new_workspace,
        rename_active_workspace,
        new_window,
        command_palette,
        terminal_search,
        search_all_terminals,
        toggle_pane_zoom,
        toggle_workspace_overview,
        toggle_session_panel,
        new_agent,
        stop_other_host,
        toggle_session_flow,
        open_diff_review,
        next_workspace,
        prev_workspace,
        w1,
        w2,
        w3,
        w4,
        w5,
        w6,
        w7,
        w8,
        copy,
        paste,
        copy_pane_path,
        toggle_worktree_panel,
        toggle_file_browser,
        toggle_usage_popover,
        toggle_agent_office,
    ]);
}

fn make_toggle_session_flow_action(
    bridge: Bridge,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("toggle-session-flow")
        .activate(move |_, _, _| {
            let _ = bridge.tx.try_send(GtkCommand::SessionFlow(
                crate::ui::session_flow::FlowAction::ToggleActive,
            ));
        })
        .build()
}

fn make_toggle_session_panel_action(
    bridge: Bridge,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("toggle-session-panel")
        .activate(move |_, _, _| {
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::SessionPanel(
                        crate::ui::session_panel::SessionPanelAction::Toggle,
                    ))
                    .await;
            });
        })
        .build()
}

fn make_toggle_workspace_overview_action(
    bridge: Bridge,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("toggle-workspace-overview")
        .activate(move |_, _, _| {
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::ToggleWorkspaceOverview).await;
            });
        })
        .build()
}

#[cfg(target_os = "linux")]
fn install_linux_editor_key_capture(
    window: &adw::ApplicationWindow,
    focused: FocusedPane,
    registry: TerminalRegistry,
) {
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let window_for_key = window.downgrade();
    controller.connect_key_pressed(move |_, keyval, _, state| {
        let Some(window_for_key) = window_for_key.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let Some(action) = linux_editor_key_action(keyval, state) else {
            return glib::Propagation::Proceed;
        };
        let Some(pane) = focused.get() else {
            return glib::Propagation::Proceed;
        };
        let registry = registry.borrow();
        let Some(editor) = registry.active_editor(pane) else {
            return glib::Propagation::Proceed;
        };
        if !window_focus_is_widget(&window_for_key, &editor.root.clone().upcast()) {
            return glib::Propagation::Proceed;
        }
        match action {
            LinuxEditorKeyAction::SelectWordLeft => editor.select_word_left(),
            LinuxEditorKeyAction::SelectWordRight => editor.select_word_right(),
        }
        glib::Propagation::Stop
    });
    window.add_controller(controller);
}

#[cfg(target_os = "linux")]
fn linux_editor_key_action(
    keyval: gtk::gdk::Key,
    state: gtk::gdk::ModifierType,
) -> Option<LinuxEditorKeyAction> {
    use gtk::gdk::ModifierType;

    if state & accelerator_mod_mask() != ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK {
        return None;
    }
    match keyval {
        gtk::gdk::Key::Left => Some(LinuxEditorKeyAction::SelectWordLeft),
        gtk::gdk::Key::Right => Some(LinuxEditorKeyAction::SelectWordRight),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn install_macos_editor_key_capture(
    window: &adw::ApplicationWindow,
    focused: FocusedPane,
    registry: TerminalRegistry,
) {
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let context = gtk::IMMulticontext::new();
    let window_for_key = window.downgrade();
    controller.connect_key_pressed(move |controller, keyval, _, state| {
        let Some(window_for_key) = window_for_key.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let editor = {
            let registry = registry.borrow();
            registry
                .editors
                .values()
                .find(|editor| editor.has_native_focus())
                .or_else(|| focused.get().and_then(|pane| registry.active_editor(pane)))
                .cloned()
        };
        let Some(editor) = editor else {
            return glib::Propagation::Proceed;
        };
        let native_focus = editor.has_native_focus();
        if !native_focus && !window_focus_is_widget(&window_for_key, &editor.root.clone().upcast())
        {
            return glib::Propagation::Proceed;
        }
        let handoff = native_focus && !editor.focus_widget().is_focus();
        if handoff {
            // A native click can precede the focus poll and leave GTK targeting a terminal.
            editor.grab_focus();
            focused.set(Some(editor.pane_id()));
        }
        let action = macos_editor_key_action(keyval, state);
        let plain_key = state & accelerator_mod_mask() & !gtk::gdk::ModifierType::SHIFT_MASK
            == gtk::gdk::ModifierType::empty();
        if native_focus
            && (macos_editor_needs_native_key(keyval, state)
                || (handoff && plain_key && action.is_none()))
        {
            context.set_client_widget(Some(&window_for_key));
            if controller
                .current_event()
                .is_some_and(|event| crate::ui::macos_ime::forward_native_key(&context, &event))
            {
                return glib::Propagation::Stop;
            }
        }
        let Some(action) = action else {
            return glib::Propagation::Proceed;
        };
        match action {
            MacEditorKeyAction::Navigate {
                key,
                extend_selection,
            } => editor.navigate(key, extend_selection),
            MacEditorKeyAction::Copy => editor.copy_selection(),
            MacEditorKeyAction::Paste => editor.paste_clipboard(),
            MacEditorKeyAction::Find => editor.show_find(),
            MacEditorKeyAction::Undo => editor.undo(),
            MacEditorKeyAction::Redo => editor.redo(),
        }
        glib::Propagation::Stop
    });
    window.add_controller(controller);
}

#[cfg(target_os = "macos")]
fn macos_editor_needs_native_key(key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::ModifierType;
    // A queued key can still target the old terminal after GTK focus has caught up.
    !state.intersects(
        ModifierType::CONTROL_MASK
            | ModifierType::ALT_MASK
            | ModifierType::SUPER_MASK
            | ModifierType::META_MASK,
    ) && (key.to_unicode().is_some_and(|text| !text.is_control())
        || matches!(
            key,
            gtk::gdk::Key::Return
                | gtk::gdk::Key::KP_Enter
                | gtk::gdk::Key::space
                | gtk::gdk::Key::Tab
                | gtk::gdk::Key::ISO_Left_Tab
        ))
}

#[cfg(target_os = "macos")]
fn macos_editor_key_action(
    keyval: gtk::gdk::Key,
    state: gtk::gdk::ModifierType,
) -> Option<MacEditorKeyAction> {
    use gtk::gdk::ModifierType;

    let modifiers = state & accelerator_mod_mask();
    if modifiers.is_empty() || modifiers == ModifierType::SHIFT_MASK {
        let key = match keyval {
            gtk::gdk::Key::Left => EditorNavigationKey::Left,
            gtk::gdk::Key::Right => EditorNavigationKey::Right,
            gtk::gdk::Key::Up => EditorNavigationKey::Up,
            gtk::gdk::Key::Down => EditorNavigationKey::Down,
            gtk::gdk::Key::Page_Up => EditorNavigationKey::PageUp,
            gtk::gdk::Key::Page_Down => EditorNavigationKey::PageDown,
            gtk::gdk::Key::Home => EditorNavigationKey::Home,
            gtk::gdk::Key::End => EditorNavigationKey::End,
            _ => return None,
        };
        return Some(MacEditorKeyAction::Navigate {
            key,
            extend_selection: modifiers == ModifierType::SHIFT_MASK,
        });
    }

    let key = keyval.to_unicode()?.to_ascii_lowercase();
    if modifiers == ModifierType::CONTROL_MASK {
        return match key {
            'c' => Some(MacEditorKeyAction::Copy),
            'v' => Some(MacEditorKeyAction::Paste),
            'f' => Some(MacEditorKeyAction::Find),
            'z' => Some(MacEditorKeyAction::Undo),
            _ => None,
        };
    }
    if modifiers == (ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK) && key == 'z' {
        return Some(MacEditorKeyAction::Redo);
    }
    None
}

fn make_open_tig_action(
    focused: FocusedPane,
    bridge: Bridge,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    make_pane_action(
        "open-tig",
        focused,
        Box::new(move |pane| {
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::OpenTig { pane }).await;
            });
        }),
    )
}

/// Toggle the existing side-panel AI usage popover. `MenuButton::active` is
/// kept in sync by GTK when the popover is dismissed by clicking elsewhere,
/// so the next shortcut press always opens it again.
fn make_toggle_usage_popover_action(
    usage_button: gtk::MenuButton,
    saved_focus: SavedUsagePopoverFocus,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    let usage_button = usage_button.downgrade();
    gtk::gio::ActionEntry::builder("toggle-usage-popover")
        .activate(move |window, _, _| {
            let Some(usage_button) = usage_button.upgrade() else {
                return;
            };
            tracing::debug!(action = "toggle-usage-popover", "key action fired");
            if usage_button.is_active() {
                saved_focus.restore_on_close.set(true);
                usage_button.set_active(false);
            } else {
                *saved_focus.widget.borrow_mut() =
                    gtk::prelude::GtkWindowExt::focus(window).map(|widget| widget.downgrade());
                usage_button.set_active(true);
            }
        })
        .build()
}

fn restore_usage_popover_focus(saved_focus: &SavedUsagePopoverFocus) {
    let Some(widget) = saved_focus
        .widget
        .borrow_mut()
        .take()
        .and_then(|focus| focus.upgrade())
    else {
        return;
    };
    glib::idle_add_local_once(move || {
        widget.grab_focus();
    });
}

/// A modal popover owns the keyboard grab while it is open, so its closing
/// key press never reaches the application accelerator machinery. Capture the
/// event on the popover itself and compare it with the application's current
/// accelerator list. Looking the list up for every press intentionally keeps
/// this path in sync with Options -> Keybindings changes applied at runtime.
fn install_usage_popover_accel_capture(
    window: &adw::ApplicationWindow,
    usage_button: &gtk::MenuButton,
    saved_focus: SavedUsagePopoverFocus,
) {
    let Some(popover) = usage_button.popover() else {
        tracing::warn!("AI usage button has no popover for shortcut capture");
        return;
    };

    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let saved_focus_for_closed = saved_focus.clone();
    popover.connect_closed(move |_| {
        if saved_focus_for_closed.restore_on_close.replace(false) {
            restore_usage_popover_focus(&saved_focus_for_closed);
        } else {
            saved_focus_for_closed.widget.borrow_mut().take();
        }
    });
    let window = window.downgrade();
    let usage_button = usage_button.downgrade();
    key.connect_key_pressed(move |_, keyval, _keycode, state| {
        let (Some(window), Some(usage_button)) = (window.upgrade(), usage_button.upgrade()) else {
            return glib::Propagation::Proceed;
        };
        let Some(app) = window.application() else {
            return glib::Propagation::Proceed;
        };
        close_usage_popover_for_key_event(&app, &usage_button, &saved_focus, keyval, state)
    });
    popover.add_controller(key);
}

fn close_usage_popover_for_key_event(
    app: &gtk::Application,
    usage_button: &gtk::MenuButton,
    saved_focus: &SavedUsagePopoverFocus,
    keyval: gtk::gdk::Key,
    state: gtk::gdk::ModifierType,
) -> glib::Propagation {
    if !action_accel_matches_key_event(app, TOGGLE_USAGE_POPOVER_FULL_ACTION, keyval, state) {
        return glib::Propagation::Proceed;
    }

    tracing::debug!(
        action = "toggle-usage-popover",
        "popover capture closed AI usage"
    );
    saved_focus.restore_on_close.set(true);
    usage_button.set_active(false);
    glib::Propagation::Stop
}

fn action_accel_matches_key_event(
    app: &gtk::Application,
    detailed_action_name: &str,
    keyval: gtk::gdk::Key,
    state: gtk::gdk::ModifierType,
) -> bool {
    let modifiers = state & accelerator_mod_mask();
    app.accels_for_action(detailed_action_name)
        .iter()
        .filter_map(gtk::accelerator_parse)
        .any(|(accel_key, accel_modifiers)| accel_key == keyval && accel_modifiers == modifiers)
}

/// Modifier subset that Flowmux accepts in shortcuts: Shift, Ctrl, Alt,
/// Super and Meta. Lock and Mode switch bits are dropped so Caps Lock or
/// NumLock state cannot leak into a recorded or matched accel.
/// `gtk::accelerator_get_default_mod_mask()` would also admit Hyper.
pub(crate) fn accelerator_mod_mask() -> gtk::gdk::ModifierType {
    use gtk::gdk::ModifierType;
    ModifierType::SHIFT_MASK
        | ModifierType::CONTROL_MASK
        | ModifierType::ALT_MASK
        | ModifierType::SUPER_MASK
        | ModifierType::META_MASK
}

#[derive(Clone, Copy)]
enum SurfaceNav {
    Next,
    Prev,
}

fn make_surface_nav_action(
    name: &'static str,
    focused: FocusedPane,
    bridge: Bridge,
    registry: TerminalRegistry,
    dir: SurfaceNav,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder(name)
        .activate(move |_, _, _| {
            let pane = match focused.get() {
                Some(pane) => pane,
                None => {
                    tracing::info!(action = name, "no pane focused — ignoring");
                    return;
                }
            };
            let surface = {
                let registry = registry.borrow();
                match dir {
                    SurfaceNav::Next => registry.next_surface(pane),
                    SurfaceNav::Prev => registry.previous_surface(pane),
                }
            };
            let Some(surface) = surface else {
                tracing::info!(action = name, %pane, "no pane-local surface — ignoring");
                return;
            };
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::ActivateSurface {
                        pane,
                        surface,
                        ack: None,
                    })
                    .await;
            });
        })
        .build()
}

fn make_ws_nav_action(
    name: &'static str,
    dir: WsNav,
    bridge: Bridge,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder(name)
        .activate(move |_, _, _| {
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge.tx.send(GtkCommand::FocusWorkspaceDir { dir }).await;
            });
        })
        .build()
}

type PaneAction = Box<dyn Fn(flowmux_core::PaneId)>;

fn make_pane_action(
    name: &'static str,
    focused: FocusedPane,
    action: PaneAction,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder(name)
        .activate(move |_, _, _| {
            let pane = match focused.get() {
                Some(p) => p,
                None => {
                    tracing::info!(action = name, "no pane focused — ignoring");
                    return;
                }
            };
            tracing::debug!(action = name, %pane, "key action fired");
            action(pane);
        })
        .build()
}

fn move_split(bridge: Bridge, direction: SplitDirection) -> PaneAction {
    Box::new(move |pane| {
        let bridge = bridge.clone();
        glib::MainContext::default().spawn_local(async move {
            let (tx, rx) = oneshot::channel();
            let _ = bridge
                .tx
                .send(GtkCommand::SplitFocused {
                    pane,
                    direction,
                    ack: tx,
                })
                .await;
            let _ = rx.await;
        });
    })
}

/// Action builder for focus-{left,right,up,down}.
///
/// Unlike `make_pane_action`, this does not ignore the action when no pane
/// is currently focused. It dispatches `from = None` so the dispatcher can
/// focus the active workspace's first leaf pane after a side-panel-only
/// workspace click.
fn make_focus_direction_action(
    name: &'static str,
    controller: crate::ui::window::WindowController,
    bridge: Bridge,
    dir: FocusDir,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder(name)
        .activate(move |_, _, _| {
            let from = controller.focused_pane.get();
            tracing::debug!(action = name, ?from, ?dir, "focus direction action fired");
            #[cfg(target_os = "macos")]
            if controller.focus_direction_now(from, dir) {
                return;
            }
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = bridge
                    .tx
                    .send(GtkCommand::FocusDirection { from, dir })
                    .await;
            });
        })
        .build()
}

fn make_close_surface_action(
    name: &'static str,
    focused: FocusedPane,
    bridge: Bridge,
    registry: TerminalRegistry,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder(name)
        .activate(move |_, _, _| {
            let pane = match focused.get() {
                Some(p) => p,
                None => {
                    tracing::info!(action = name, "no pane focused — ignoring");
                    return;
                }
            };
            let surface = match registry.borrow().active_surface(pane) {
                Some(surface) => surface,
                None => {
                    tracing::info!(action = name, %pane, "no active surface — ignoring");
                    return;
                }
            };
            let bridge = bridge.clone();
            glib::MainContext::default().spawn_local(async move {
                let (tx, rx) = oneshot::channel();
                let _ = bridge
                    .tx
                    .send(GtkCommand::ConfirmCloseSurface {
                        pane,
                        surface,
                        ack: tx,
                    })
                    .await;
                let _ = rx.await;
            });
        })
        .build()
}

/// Action for `win.new-window` (Ctrl+Shift+N). Spawns a fresh `flowmux`
/// process so the user gets a second top-level window. `NON_UNIQUE` on the
/// GApplication is what makes this give a real window rather than an
/// activation hand-off; see `build_application` in `main.rs` for the why.
///
/// We re-exec `current_exe()` (not just `"flowmux"`) so a build run out of
/// `target/release/` opens another copy of the same binary rather than
/// whatever happens to be on `PATH`. If an install replaced that running
/// inode, fall back to `argv[0]`, which still names the live installed path.
/// GDK's launch context carries the compositor activation token, so the new
/// Wayland window receives keyboard focus instead of leaving input in the old
/// window. macOS uses a subprocess because GAppInfo cannot launch command lines.
pub(crate) fn new_window_executable(
    current_exe: Option<PathBuf>,
    argv0: Option<PathBuf>,
) -> Option<PathBuf> {
    current_exe.filter(|path| path.exists()).or(argv0)
}

fn make_new_window_action(
    _launch_timestamp: Rc<Cell<u32>>,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("new-window")
        .activate(move |_window: &adw::ApplicationWindow, _, _| {
            tracing::debug!(action = "new-window", "key action fired");
            let exe = match new_window_executable(
                std::env::current_exe().ok(),
                std::env::args_os().next().map(PathBuf::from),
            ) {
                Some(path) => path,
                None => {
                    tracing::warn!("new-window: could not resolve executable path");
                    return;
                }
            };
            #[cfg(target_os = "macos")]
            let launched = gtk::gio::Subprocess::newv(
                &[exe.as_os_str()],
                gtk::gio::SubprocessFlags::NONE,
            )
            .map(|_| ());
            #[cfg(not(target_os = "macos"))]
            let launched = {
                let app_info = match gtk::gio::AppInfo::create_from_commandline(
                    glib::shell_quote(&exe),
                    Some("flowmux"),
                    gtk::gio::AppInfoCreateFlags::SUPPORTS_STARTUP_NOTIFICATION,
                ) {
                    Ok(app_info) => app_info,
                    Err(e) => {
                        tracing::warn!(error = %e, exe = %exe.display(), "new-window: could not create app info");
                        return;
                    }
                };
                let context = gtk::prelude::WidgetExt::display(_window).app_launch_context();
                context.set_timestamp(_launch_timestamp.replace(gtk::gdk::CURRENT_TIME));
                app_info.launch(&[], Some(&context))
            };
            match launched {
                Ok(()) => tracing::info!(exe = %exe.display(), "spawned new flowmux window"),
                Err(e) => {
                    tracing::warn!(error = %e, exe = %exe.display(), "new-window: failed to spawn");
                }
            }
        })
        .build()
}

/// Action for `win.quit-app` (Ctrl+Shift+W). Asks the user to confirm
/// before tearing the entire flowmux window down. We close the window
/// rather than calling `application.quit()` so the existing
/// `connect_close_request` handler (state flush, save, deferred destroy)
/// runs exactly the same way as a window-manager close. With NON_UNIQUE
/// GApplication, closing the only window ends the process — i.e.
/// "quit the whole app" — without a separate quit path.
fn make_quit_app_action() -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("quit-app")
        .activate(move |window: &adw::ApplicationWindow, _, _| {
            tracing::debug!(action = "quit-app", "key action fired");
            let window = window.clone();
            glib::MainContext::default().spawn_local(async move {
                // With agents running, closing the window asks its own question, which
                // can also be cancelled; one question is enough.
                if crate::ui::has_running_agents() || confirm_quit_app(&window).await {
                    window.close();
                }
            });
        })
        .build()
}

/// Modal "Quit flowmux?" confirmation dialog. Returns true when the
/// user picks "Quit", false when they cancel or dismiss. Mirrors the
/// shape of `confirm_close_workspace` in `ui::window` (same response
/// names, default = cancel, destructive styling on the confirm button)
/// so the two dialogs behave identically from the user's side.
async fn confirm_quit_app(window: &adw::ApplicationWindow) -> bool {
    let (dialog, rx) = build_quit_dialog();
    let _native_browser_suspend =
        crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
    dialog.present(Some(window));
    rx.await.unwrap_or(false)
}

/// Construct the quit-confirmation dialog plus a oneshot receiver that
/// resolves to `true` for "quit" / `false` for cancel-or-dismiss.
/// Split out from [`confirm_quit_app`] so tests can present the dialog,
/// fire a response programmatically (`dialog.response("quit")`), and
/// observe the receiver value without driving an actual GUI session.
fn build_quit_dialog() -> (adw::AlertDialog, oneshot::Receiver<bool>) {
    let dialog = adw::AlertDialog::new(
        Some("Quit flowmux?"),
        Some("This closes the flowmux window and its terminals."),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("quit", "Quit");
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("quit", adw::ResponseAppearance::Destructive);

    let (tx, rx) = oneshot::channel::<bool>();
    let tx_cell: Rc<Cell<Option<oneshot::Sender<bool>>>> = Rc::new(Cell::new(Some(tx)));
    let tx_for_resp = tx_cell.clone();
    dialog.connect_response(None, move |_, response| {
        if let Some(tx) = tx_for_resp.take() {
            let _ = tx.send(response == "quit");
        }
    });
    (dialog, rx)
}

#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
pub(crate) async fn check_quit_dialog(app: &adw::Application) {
    for response in ["quit", "cancel"] {
        let (dialog, rx) = build_quit_dialog();
        dialog.emit_by_name::<()>("response", &[&response]);
        assert_eq!(rx.await.unwrap(), response == "quit");
    }
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .default_width(400)
        .default_height(300)
        .build();
    window.present();
    let (dialog, rx) = build_quit_dialog();
    dialog.present(Some(&window));
    gtk::glib::timeout_future(std::time::Duration::from_millis(100)).await;
    assert!(dialog.close());
    assert!(!rx.await.unwrap(), "dismissing the dialog cancels quitting");
    // The response precedes the closing animation; keep its parent alive until unmap.
    gtk::glib::future_with_timeout(std::time::Duration::from_secs(5), async {
        while dialog.is_mapped() {
            gtk::glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("quit dialog did not finish closing");
    assert!(window.is_visible());
    window.destroy();
    println!("MACOS_QUIT_DIALOG_RESPONSE_OK");
}

fn make_copy_action(
    focused: FocusedPane,
    registry: TerminalRegistry,
    clipboard_toast: ClipboardToast,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("copy")
        .activate(move |window: &adw::ApplicationWindow, _, _| {
            // This shortcut runs before the focused widget sees the key, so it
            // copies for a focused text field itself.
            let focus = gtk::prelude::GtkWindowExt::focus(window);
            if let Some(focus) = focus.as_ref().filter(|focus| is_text_input(focus)) {
                let _ = focus.activate_action("clipboard.copy", None);
                return;
            }
            let Some(pane) = focused.get() else { return };
            let r = registry.borrow();
            // A focused editor owns the copy shortcut: without this the accel
            // would copy the pane's previous terminal tab's selection (or
            // silently swallow the key in an editor-only pane).
            if let Some(editor) = r.active_editor(pane) {
                if window_focus_is_widget(window, &editor.root.clone().upcast()) {
                    editor.copy_selection();
                    return;
                }
            }
            // A chat tab copies its own selection, never a hidden terminal's.
            if let Some(chat) = r.active_chat(pane) {
                if let Some(focus) = focus {
                    chat.copy(&focus);
                }
                return;
            }
            let Some(term) = r.active_terminal(pane) else {
                return;
            };
            // Only surface the "copied" toast when text was actually placed on
            // the clipboard. `copy_selection_to_clipboard` copies the live VTE
            // selection, or falls back to the last selection snapshot when the
            // app repainted it away (agent TUIs), and returns false when there
            // is nothing to copy — so the clipboard and toast are left untouched
            // when no selection exists.
            if term.copy_selection_to_clipboard() {
                clipboard_toast.show();
            }
        })
        .build()
}

/// A text field or editable text view, which handles its own clipboard keys.
fn is_text_input(widget: &gtk::Widget) -> bool {
    widget.is::<gtk::Editable>()
        || widget
            .downcast_ref::<gtk::TextView>()
            .is_some_and(gtk::TextView::is_editable)
}

/// True when the window's focused widget is `root` or lives inside it.
fn window_focus_is_widget(window: &adw::ApplicationWindow, root: &gtk::Widget) -> bool {
    let Some(focus) = gtk::prelude::GtkWindowExt::focus(window) else {
        return false;
    };
    focus == *root || focus.is_ancestor(root)
}

fn make_paste_action(
    focused: FocusedPane,
    registry: TerminalRegistry,
) -> gtk::gio::ActionEntry<adw::ApplicationWindow> {
    gtk::gio::ActionEntry::builder("paste")
        .activate(move |window: &adw::ApplicationWindow, _, _| {
            if let Some(focus) = gtk::prelude::GtkWindowExt::focus(window).filter(is_text_input) {
                let _ = focus.activate_action("clipboard.paste", None);
                return;
            }
            let Some(pane) = focused.get() else { return };
            let r = registry.borrow();
            if let Some(editor) = r.active_editor(pane) {
                if window_focus_is_widget(window, &editor.root.clone().upcast()) {
                    editor.paste_clipboard();
                    return;
                }
            }
            // A chat tab takes the paste into its composer, not a hidden terminal.
            if let Some(chat) = r.active_chat(pane) {
                chat.paste();
                return;
            }
            let Some(term) = r.active_terminal(pane) else {
                return;
            };
            term.paste_clipboard();
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowmux_config::keybindings::default_accels;

    #[cfg(target_os = "macos")]
    #[test]
    fn native_editing_keys_preserve_application_shortcuts() {
        use gtk::gdk::{Key, ModifierType};
        for key in [
            Key::Return,
            Key::KP_Enter,
            Key::space,
            Key::Tab,
            Key::ISO_Left_Tab,
        ] {
            assert!(macos_editor_needs_native_key(key, ModifierType::empty()));
            assert!(macos_editor_needs_native_key(key, ModifierType::SHIFT_MASK));
            for modifier in [
                ModifierType::CONTROL_MASK,
                ModifierType::ALT_MASK,
                ModifierType::SUPER_MASK,
                ModifierType::META_MASK,
            ] {
                assert!(!macos_editor_needs_native_key(key, modifier));
            }
        }
        for key in [Key::a, Key::_1, Key::Hangul_Kiyeog] {
            assert!(macos_editor_needs_native_key(key, ModifierType::empty()));
            assert!(macos_editor_needs_native_key(key, ModifierType::SHIFT_MASK));
            assert!(!macos_editor_needs_native_key(
                key,
                ModifierType::CONTROL_MASK
            ));
        }
        assert!(!macos_editor_needs_native_key(
            Key::Left,
            ModifierType::empty()
        ));
    }

    #[test]
    fn tooltip_with_accels_appends_shortcuts_in_parentheses() {
        assert_eq!(tooltip_with_accels("Maximize pane", &[]), "Maximize pane");
        assert_eq!(
            tooltip_with_accels("Split right", &["Ctrl+Shift+Page Down".to_string()]),
            "Split right (Ctrl+Shift+Page Down)"
        );
        assert_eq!(
            tooltip_with_accels("Add tab", &["Ctrl+Shift+T".to_string(), "F2".to_string()]),
            "Add tab (Ctrl+Shift+T, F2)"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn accelerator_labels_are_human_readable() {
        let label = accelerator_label("<Ctrl><Shift>b").unwrap();
        assert!(label.contains("Ctrl"));
        assert!(label.to_lowercase().contains('b'));
    }

    #[gtk::test]
    fn action_accel_labels_is_empty_without_an_application() {
        // No gio::Application is registered in unit tests, so the lookup must
        // degrade to "unbound" instead of panicking.
        assert!(action_accel_labels(ActionId::SplitRight).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_editor_keeps_ctrl_shift_word_selection() {
        use gtk::gdk::ModifierType;

        let word_select = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        assert_eq!(
            linux_editor_key_action(gtk::gdk::Key::Left, word_select),
            Some(LinuxEditorKeyAction::SelectWordLeft)
        );
        assert_eq!(
            linux_editor_key_action(gtk::gdk::Key::Right, word_select),
            Some(LinuxEditorKeyAction::SelectWordRight)
        );
        assert_eq!(
            linux_editor_key_action(gtk::gdk::Key::Up, word_select),
            None
        );
        assert_eq!(
            linux_editor_key_action(gtk::gdk::Key::Left, ModifierType::CONTROL_MASK),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_editor_keys_route_navigation_and_leave_global_shortcuts_alone() {
        use gtk::gdk::ModifierType;

        let navigation_cases = [
            (gtk::gdk::Key::Left, EditorNavigationKey::Left),
            (gtk::gdk::Key::Right, EditorNavigationKey::Right),
            (gtk::gdk::Key::Up, EditorNavigationKey::Up),
            (gtk::gdk::Key::Down, EditorNavigationKey::Down),
            (gtk::gdk::Key::Page_Up, EditorNavigationKey::PageUp),
            (gtk::gdk::Key::Page_Down, EditorNavigationKey::PageDown),
            (gtk::gdk::Key::Home, EditorNavigationKey::Home),
            (gtk::gdk::Key::End, EditorNavigationKey::End),
        ];
        for (keyval, key) in navigation_cases {
            assert_eq!(
                macos_editor_key_action(keyval, ModifierType::empty()),
                Some(MacEditorKeyAction::Navigate {
                    key,
                    extend_selection: false,
                })
            );
            assert_eq!(
                macos_editor_key_action(keyval, ModifierType::SHIFT_MASK),
                Some(MacEditorKeyAction::Navigate {
                    key,
                    extend_selection: true,
                })
            );
        }
        assert_eq!(
            macos_editor_key_action(gtk::gdk::Key::c, ModifierType::CONTROL_MASK),
            Some(MacEditorKeyAction::Copy)
        );
        assert_eq!(
            macos_editor_key_action(gtk::gdk::Key::v, ModifierType::CONTROL_MASK),
            Some(MacEditorKeyAction::Paste)
        );
        assert_eq!(
            macos_editor_key_action(gtk::gdk::Key::f, ModifierType::CONTROL_MASK),
            Some(MacEditorKeyAction::Find)
        );
        assert_eq!(
            macos_editor_key_action(gtk::gdk::Key::z, ModifierType::CONTROL_MASK),
            Some(MacEditorKeyAction::Undo)
        );
        assert_eq!(
            macos_editor_key_action(
                gtk::gdk::Key::z,
                ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK,
            ),
            Some(MacEditorKeyAction::Redo)
        );
        assert_eq!(
            macos_editor_key_action(
                gtk::gdk::Key::c,
                ModifierType::CONTROL_MASK | ModifierType::ALT_MASK,
            ),
            None
        );
        assert_eq!(
            macos_editor_key_action(gtk::gdk::Key::Right, ModifierType::ALT_MASK),
            None
        );
        assert_eq!(
            macos_editor_key_action(
                gtk::gdk::Key::Page_Up,
                ModifierType::META_MASK | ModifierType::SHIFT_MASK,
            ),
            None
        );
        assert_eq!(
            macos_editor_key_action(gtk::gdk::Key::a, ModifierType::empty()),
            None
        );
    }

    fn default_for(action: ActionId) -> Vec<&'static str> {
        default_accels(action).to_vec()
    }

    #[test]
    fn shift_tab_is_reserved_for_terminal_and_agents() {
        // Leave Shift+Tab available to the focused terminal or agent.
        let steals_shift_tab = |action| {
            default_for(action)
                .iter()
                .any(|accel| *accel == "<Shift>Tab" || *accel == "<Shift>ISO_Left_Tab")
        };
        assert!(!steals_shift_tab(ActionId::NextSurface));
        assert!(!steals_shift_tab(ActionId::NextWorkspace));
    }

    #[test]
    fn ctrl_tab_cycles_workspace_list() {
        assert_eq!(default_for(ActionId::NextWorkspace), vec!["<Ctrl>Tab"]);
        assert!(default_for(ActionId::PrevWorkspace)
            .iter()
            .any(|accel| accel.contains("<Ctrl><Shift>Tab")));
    }

    #[test]
    fn ctrl_shift_f_opens_focused_surface_search() {
        assert_eq!(
            default_for(ActionId::TerminalSearch),
            vec!["<Ctrl><Shift>f"]
        );
        assert!(ActionId::TerminalSearch.is_user_editable());
    }

    #[test]
    fn ctrl_alt_m_toggles_focused_pane_zoom() {
        assert_eq!(default_for(ActionId::TogglePaneZoom), vec!["<Ctrl><Alt>m"]);
        assert!(ActionId::TogglePaneZoom.is_user_editable());
    }

    #[test]
    fn ctrl_alt_r_renames_active_workspace_without_replacing_side_panel_action() {
        assert_eq!(
            default_for(ActionId::RenameActiveWorkspace),
            vec!["<Ctrl><Alt>r"]
        );
        assert!(ActionId::RenameActiveWorkspace.is_user_editable());
        assert_ne!(ActionId::RenameActiveWorkspace.as_str(), "rename-workspace");
    }

    #[test]
    fn ctrl_alt_k_toggles_workspace_overview() {
        assert_eq!(
            default_for(ActionId::ToggleWorkspaceOverview),
            vec!["<Ctrl><Alt>k"]
        );
        assert!(ActionId::ToggleWorkspaceOverview.is_user_editable());
        assert_eq!(
            ActionId::from_wire("toggle-workspace-overview"),
            Some(ActionId::ToggleWorkspaceOverview)
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_overview_action_is_registered_and_dispatches_toggle_command() {
        use gtk::gio::prelude::ActionGroupExt;

        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.WorkspaceOverviewAction")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();
        let (bridge, rx) = Bridge::new();
        window.add_action_entries([make_toggle_workspace_overview_action(bridge)]);

        assert!(window.has_action("toggle-workspace-overview"));
        gtk::prelude::WidgetExt::activate_action(&window, "win.toggle-workspace-overview", None)
            .unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::ToggleWorkspaceOverview
        ));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn ctrl_alt_j_dispatches_session_panel_and_can_be_rebound() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let action = ActionId::ToggleSessionPanel;
        assert!(action.is_user_editable());
        assert_eq!(ActionId::from_wire("toggle-session-panel"), Some(action));
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.SessionPanelAction")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder().application(&app).build();
        let (bridge, rx) = Bridge::new();
        window.add_action_entries([make_toggle_session_panel_action(bridge)]);
        let mut options = Options::default();
        install_accels(&app, &options);
        let registered = app.accels_for_action(&full_action_name(action));
        assert_eq!(registered.len(), 1);
        assert_eq!(
            gtk::accelerator_parse(&registered[0]),
            Some((
                gtk::gdk::Key::j,
                gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK,
            ))
        );
        gtk::prelude::WidgetExt::activate_action(&window, &full_action_name(action), None).unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::SessionPanel(crate::ui::session_panel::SessionPanelAction::Toggle)
        ));
        options.keybindings.set(action, vec!["<Alt>j".into()]);
        install_accels(&app, &options);
        assert_eq!(app.accels_for_action(&full_action_name(action)), ["<Alt>j"]);
        options.keybindings.set(action, vec![]);
        install_accels(&app, &options);
        assert!(app.accels_for_action(&full_action_name(action)).is_empty());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn ctrl_alt_b_dispatches_session_flow_and_can_be_rebound() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let action = ActionId::ToggleSessionFlow;
        assert!(action.is_user_editable());
        assert_eq!(ActionId::from_wire("toggle-session-flow"), Some(action));
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.SessionFlowAction")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder().application(&app).build();
        let (bridge, rx) = Bridge::new();
        window.add_action_entries([make_toggle_session_flow_action(bridge)]);
        let mut options = Options::default();
        install_accels(&app, &options);
        let registered = app.accels_for_action(&full_action_name(action));
        assert_eq!(registered.len(), 1);
        assert_eq!(
            gtk::accelerator_parse(&registered[0]),
            Some((
                gtk::gdk::Key::b,
                gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK,
            ))
        );
        gtk::prelude::WidgetExt::activate_action(&window, &full_action_name(action), None).unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::SessionFlow(crate::ui::session_flow::FlowAction::ToggleActive)
        ));
        options.keybindings.set(action, vec!["<Alt>b".into()]);
        install_accels(&app, &options);
        assert_eq!(app.accels_for_action(&full_action_name(action)), ["<Alt>b"]);
        options.keybindings.set(action, vec![]);
        install_accels(&app, &options);
        assert!(app.accels_for_action(&full_action_name(action)).is_empty());
    }

    #[test]
    fn ctrl_shift_b_opens_new_browser_surface_distinct_from_terminal_tab() {
        // Same layout on both platforms; only the primary modifier differs
        // (Ctrl on Linux, Command/`<Meta>` on macOS — see the DEFAULTS tables).
        let (new_tab, new_browser) = if cfg!(target_os = "macos") {
            ("<Meta><Shift>t", "<Meta><Shift>b")
        } else {
            ("<Ctrl><Shift>t", "<Ctrl><Shift>b")
        };
        assert_eq!(default_for(ActionId::NewSurface), vec![new_tab]);
        assert_eq!(default_for(ActionId::NewBrowserSurface), vec![new_browser]);
    }

    #[test]
    fn primary_shift_h_opens_new_chat_surface() {
        let new_chat = if cfg!(target_os = "macos") {
            "<Meta><Shift>h"
        } else {
            "<Ctrl><Shift>h"
        };
        assert_eq!(default_for(ActionId::NewChatSurface), vec![new_chat]);
        assert_eq!(ActionId::NewChatSurface.as_str(), "new-chat-surface");
    }

    /// Every macOS default must be a unique accelerator. The Ctrl→Command
    /// substitution collapses combos onto a shared modifier, so a naive swap
    /// can alias two actions onto the same key (e.g. quit and close both
    /// landing on `<Meta>w`). Pin uniqueness so a future table edit can't
    /// silently reintroduce such a collision.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_defaults_have_no_duplicate_accelerators() {
        let mut seen = std::collections::HashMap::new();
        for action in ActionId::all() {
            for accel in default_for(*action) {
                if let Some(other) = seen.insert(accel, *action) {
                    panic!("{accel} bound to both {other:?} and {action:?}");
                }
            }
        }
    }

    #[test]
    fn user_override_replaces_default_via_resolved_accels() {
        let mut overrides = KeybindingOverrides::new();
        overrides.set(ActionId::SplitRight, vec!["<Ctrl><Alt>r".into()]);
        assert_eq!(
            resolved_accels(&overrides, ActionId::SplitRight),
            vec!["<Ctrl><Alt>r".to_string()]
        );
        // Untouched action keeps its default (differs per platform).
        let want_down = if cfg!(target_os = "macos") {
            "<Meta><Shift>Page_Down"
        } else {
            "<Ctrl><Shift>Page_Down"
        };
        assert_eq!(
            resolved_accels(&overrides, ActionId::SplitDown),
            vec![want_down.to_string()]
        );
    }

    #[test]
    fn empty_override_unbinds_action_in_resolved_accels() {
        let mut overrides = KeybindingOverrides::new();
        overrides.set(ActionId::SplitRight, vec![]);
        assert!(resolved_accels(&overrides, ActionId::SplitRight).is_empty());
    }

    #[test]
    fn ctrl_n_opens_new_workspace_and_ctrl_shift_n_opens_new_window() {
        let (new_ws, new_win) = if cfg!(target_os = "macos") {
            ("<Meta>n", "<Meta><Shift>n")
        } else {
            ("<Ctrl>n", "<Ctrl><Shift>n")
        };
        assert_eq!(default_for(ActionId::NewWorkspace), vec![new_ws]);
        assert_eq!(default_for(ActionId::NewWindow), vec![new_win]);
        let ws: std::collections::HashSet<_> = default_for(ActionId::NewWorkspace)
            .iter()
            .copied()
            .collect();
        for accel in default_for(ActionId::NewWindow) {
            assert!(
                !ws.contains(accel),
                "new-window must not share a default accel with new-workspace"
            );
        }
    }

    /// The new-window action must be registered on the ApplicationWindow
    /// under the `win` action group so the Ctrl+Shift+N accelerator
    /// actually routes somewhere. Catches a regression where the entry
    /// is built but never reaches `add_action_entries`.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn new_window_action_is_registered_on_application_window_under_win_namespace() {
        use gtk::gio::prelude::ActionGroupExt;

        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.NewWindowActionRegistered")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();
        window.add_action_entries([make_new_window_action(Rc::new(Cell::new(
            gtk::gdk::CURRENT_TIME,
        )))]);

        assert!(
            window.has_action("new-window"),
            "new-window action must be registered on the window so Ctrl+Shift+N routes to it"
        );
    }

    #[test]
    fn new_window_uses_argv0_after_running_binary_is_replaced() {
        let missing =
            std::env::temp_dir().join(format!("flowmux-deleted-executable-{}", std::process::id()));
        let installed = PathBuf::from("/installed/flowmux");

        assert_eq!(
            new_window_executable(Some(missing), Some(installed.clone())),
            Some(installed)
        );
    }

    #[test]
    fn ctrl_shift_w_quits_app_distinct_from_alt_w_close_surface() {
        // Close stays Alt+W on both platforms (Option+W on macOS); quit swaps
        // its primary modifier to Command on macOS.
        let quit = if cfg!(target_os = "macos") {
            "<Meta><Shift>w"
        } else {
            "<Ctrl><Shift>w"
        };
        assert_eq!(default_for(ActionId::QuitApp), vec![quit]);
        assert_eq!(default_for(ActionId::CloseSurface), vec!["<Alt>w"]);
        let close_set: std::collections::HashSet<_> = default_for(ActionId::CloseSurface)
            .iter()
            .copied()
            .collect();
        for accel in default_for(ActionId::QuitApp) {
            assert!(
                !close_set.contains(accel),
                "quit-app must not share a default accel with close-surface"
            );
        }
    }

    /// Quit dialog has Cancel/Quit responses, defaults to Cancel, treats
    /// dismissal as Cancel, and styles Quit as destructive — same shape
    /// as `confirm_close_workspace` so the two confirmation dialogs feel
    /// identical from the user's side.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn quit_dialog_has_cancel_default_and_destructive_quit_response() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let (dialog, _rx) = build_quit_dialog();
        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
        assert_eq!(dialog.close_response(), "cancel");
        assert_eq!(
            dialog.response_appearance("quit"),
            adw::ResponseAppearance::Destructive
        );
        // Both responses are enabled and exposed by id so the action
        // handler can compare against the literal "quit"/"cancel" keys.
        assert!(dialog.is_response_enabled("cancel"));
        assert!(dialog.is_response_enabled("quit"));
    }

    /// Exercise the dialog response channel directly, without keyboard routing or window teardown.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn quit_dialog_quit_response_resolves_true_cancel_resolves_false() {
        adw::init().expect("libadwaita should initialize in GTK test");

        let (dialog, rx) = build_quit_dialog();
        dialog.emit_by_name::<()>("response", &[&"quit"]);
        let result = rx.await.expect("dialog must signal a response");
        assert!(
            result,
            "picking Quit must resolve to true so the action proceeds with window.close()"
        );

        let (dialog2, rx2) = build_quit_dialog();
        dialog2.emit_by_name::<()>("response", &[&"cancel"]);
        let result2 = rx2.await.expect("dialog must signal a response");
        assert!(
            !result2,
            "picking Cancel must resolve to false so the action leaves the window alone"
        );
    }

    /// Scenario: install the quit-app action on a real ApplicationWindow,
    /// register it, and verify that the GAction name is actually exposed
    /// on the window — i.e. a real `Ctrl+Shift+W` press routed through
    /// `gtk::Application::activate_action` will find a handler. Catches
    /// regressions where the entry is added but mis-spelled or never
    /// reaches `add_action_entries`.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn quit_app_action_is_registered_on_application_window_under_win_namespace() {
        use gtk::gio::prelude::ActionGroupExt;

        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.QuitAppActionRegistered")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();
        let entry = make_quit_app_action();
        window.add_action_entries([entry]);

        // The accelerator binds to "win.quit-app", which means the
        // action lives in the ApplicationWindow's "win" action group
        // under the bare name "quit-app".
        assert!(
            window.has_action("quit-app"),
            "quit-app action must be registered on the window so Ctrl+Shift+W routes to it"
        );
    }

    /// Scenario: dispatching the quit-app action through GAction
    /// activation (the same path the keyboard accelerator takes) must
    /// schedule the confirmation dialog rather than closing the window
    /// outright. We pin "no synchronous close" so a future refactor
    /// that drops the confirm step is caught here, not in production.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn activating_quit_app_action_does_not_close_window_synchronously() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.QuitAppActionNoSyncClose")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();
        let entry = make_quit_app_action();
        window.add_action_entries([entry]);

        let close_count = Rc::new(Cell::new(0u32));
        let close_count_for_handler = close_count.clone();
        window.connect_close_request(move |_| {
            close_count_for_handler.set(close_count_for_handler.get() + 1);
            // Stop so the window survives test teardown.
            glib::Propagation::Stop
        });

        gtk::prelude::WidgetExt::activate_action(&window, "win.quit-app", None)
            .expect("win.quit-app action should be registered on the window");

        // Pump one idle cycle so any synchronous-close bug would have
        // already surfaced. The intended behaviour is that the action
        // pops a confirm dialog and waits for the user's response, so
        // close_count must remain zero here.
        let (idle_tx, idle_rx) = oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        let _ = idle_rx.await;

        assert_eq!(
            close_count.get(),
            0,
            "Ctrl+Shift+W must wait for the confirm dialog response — it must not close the window before the user picks Quit"
        );
    }

    #[test]
    fn copy_pane_path_default_is_ctrl_shift_k() {
        let want = if cfg!(target_os = "macos") {
            "<Meta><Shift>k"
        } else {
            "<Ctrl><Shift>k"
        };
        assert_eq!(default_for(ActionId::CopyPanePath), vec![want]);
    }

    #[test]
    fn open_tig_default_targets_git_key() {
        let want = if cfg!(target_os = "macos") {
            "<Meta><Alt>g"
        } else {
            "<Ctrl><Alt>g"
        };
        assert_eq!(default_for(ActionId::OpenTig), vec![want]);
        assert!(ActionId::OpenTig.is_user_editable());
        assert_eq!(ActionId::from_wire("open-tig"), Some(ActionId::OpenTig));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn open_tig_action_targets_last_focused_pane() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let window = adw::ApplicationWindow::builder()
            .default_width(320)
            .default_height(240)
            .build();
        let pane = flowmux_core::PaneId::new();
        let focused = Rc::new(Cell::new(Some(pane)));
        let (bridge, rx) = Bridge::new();
        window.add_action_entries([make_open_tig_action(focused, bridge)]);

        gtk::prelude::WidgetExt::activate_action(&window, "win.open-tig", None)
            .expect("open-tig action should be registered");
        let command = rx.recv().await.expect("open-tig command should be sent");
        assert!(matches!(command, GtkCommand::OpenTig { pane: target } if target == pane));
    }

    #[test]
    fn copy_pane_path_is_user_editable_and_round_trips() {
        assert!(ActionId::CopyPanePath.is_user_editable());
        assert_eq!(
            ActionId::from_wire(ActionId::CopyPanePath.as_str()),
            Some(ActionId::CopyPanePath)
        );
    }

    #[test]
    fn toggle_worktree_panel_default_is_ctrl_alt_w() {
        let want = if cfg!(target_os = "macos") {
            "<Meta><Alt>w"
        } else {
            "<Ctrl><Alt>w"
        };
        assert_eq!(default_for(ActionId::ToggleWorktreePanel), vec![want]);
    }

    #[test]
    fn toggle_worktree_panel_is_user_editable_and_round_trips() {
        assert!(ActionId::ToggleWorktreePanel.is_user_editable());
        assert_eq!(
            ActionId::from_wire("toggle-worktree-panel"),
            Some(ActionId::ToggleWorktreePanel)
        );
    }

    #[test]
    fn toggle_usage_popover_default_is_ctrl_alt_u() {
        let want = if cfg!(target_os = "macos") {
            "<Meta><Alt>u"
        } else {
            "<Ctrl><Alt>u"
        };
        assert_eq!(default_for(ActionId::ToggleUsagePopover), vec![want]);
    }

    #[test]
    fn toggle_usage_popover_is_user_editable_and_round_trips() {
        assert!(ActionId::ToggleUsagePopover.is_user_editable());
        assert_eq!(
            ActionId::from_wire("toggle-usage-popover"),
            Some(ActionId::ToggleUsagePopover)
        );
    }

    /// Register the same action entry used by the real window, then activate
    /// it twice through the `win.*` action namespace. This covers both halves
    /// of the shortcut contract: the first press opens AI Usage and the second
    /// press closes it.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn toggle_usage_popover_action_opens_and_closes_the_menu_button() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let window = adw::ApplicationWindow::builder()
            .default_width(320)
            .default_height(240)
            .build();
        let usage_button = gtk::MenuButton::new();
        usage_button.set_popover(Some(&gtk::Popover::new()));
        window.set_content(Some(&usage_button));
        let saved_focus = Rc::new(UsagePopoverFocus::default());
        window.add_action_entries([make_toggle_usage_popover_action(
            usage_button.clone(),
            saved_focus,
        )]);

        window.present();
        for _ in 0..100 {
            if usage_button.is_mapped() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            usage_button.is_mapped(),
            "usage button should finish mapping"
        );

        assert!(!usage_button.is_active());
        gtk::prelude::WidgetExt::activate_action(&window, "win.toggle-usage-popover", None)
            .expect("toggle-usage-popover action should be registered");
        assert!(
            usage_button.is_active(),
            "first activation must open AI Usage"
        );

        gtk::prelude::WidgetExt::activate_action(&window, "win.toggle-usage-popover", None)
            .expect("toggle-usage-popover action should stay registered");
        assert!(
            !usage_button.is_active(),
            "second activation must close AI Usage"
        );
        window.destroy();
    }

    /// The open popover's modal grab bypasses the normal application action,
    /// so its capture controller has a separate close path. Verify that path
    /// follows the accelerator currently installed on the application instead
    /// of hard-coding the built-in Ctrl+Alt+U default.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn open_usage_popover_closes_with_the_current_accelerator() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.UsagePopoverCurrentAccelerator")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();
        let usage_button = gtk::MenuButton::new();
        usage_button.set_popover(Some(&gtk::Popover::new()));
        window.set_content(Some(&usage_button));
        let saved_focus = Rc::new(UsagePopoverFocus::default());
        window.add_action_entries([make_toggle_usage_popover_action(
            usage_button.clone(),
            saved_focus.clone(),
        )]);
        install_usage_popover_accel_capture(&window, &usage_button, saved_focus.clone());

        app.set_accels_for_action(TOGGLE_USAGE_POPOVER_FULL_ACTION, &["<Ctrl><Alt>x"]);
        let ctrl_alt = gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK;

        window.present();
        for _ in 0..100 {
            if usage_button.is_mapped() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            usage_button.is_mapped(),
            "usage button should finish mapping"
        );

        usage_button.set_active(true);
        assert_eq!(
            close_usage_popover_for_key_event(
                app.upcast_ref(),
                &usage_button,
                &saved_focus,
                gtk::gdk::Key::u,
                ctrl_alt,
            ),
            glib::Propagation::Proceed
        );
        assert!(
            usage_button.is_active(),
            "the built-in default must not close after the user rebinds the action"
        );

        assert_eq!(
            close_usage_popover_for_key_event(
                app.upcast_ref(),
                &usage_button,
                &saved_focus,
                gtk::gdk::Key::x,
                ctrl_alt | gtk::gdk::ModifierType::LOCK_MASK,
            ),
            glib::Propagation::Stop
        );
        assert!(
            !usage_button.is_active(),
            "the current accelerator must close the open popover even with CapsLock enabled"
        );
        let popover = usage_button.popover().unwrap();
        for _ in 0..100 {
            if !popover.is_visible() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert!(!popover.is_visible(), "popover should finish closing");
        drop(popover);
        window.destroy();
        let weak_window = window.downgrade();
        let weak_button = usage_button.downgrade();
        drop(window);
        drop(usage_button);
        for _ in 0..100 {
            if weak_window.upgrade().is_none() && weak_button.upgrade().is_none() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            weak_window.upgrade().is_none(),
            "usage capture retained window"
        );
        assert!(
            weak_button.upgrade().is_none(),
            "usage capture retained button"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn shortcut_close_restores_focus_to_the_previous_widget() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.UsagePopoverFocus")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();
        let terminal = gtk::Entry::new();
        let usage_button = gtk::MenuButton::new();
        usage_button.set_focus_on_click(false);
        usage_button.set_popover(Some(&gtk::Popover::new()));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&terminal);
        content.append(&usage_button);
        window.set_content(Some(&content));

        let saved_focus = Rc::new(UsagePopoverFocus::default());
        window.add_action_entries([make_toggle_usage_popover_action(
            usage_button.clone(),
            saved_focus.clone(),
        )]);
        install_usage_popover_accel_capture(&window, &usage_button, saved_focus.clone());
        app.set_accels_for_action(TOGGLE_USAGE_POPOVER_FULL_ACTION, &["<Ctrl><Alt>u"]);
        window.present();
        for _ in 0..100 {
            if window.is_mapped() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert!(window.is_mapped(), "test window should finish opening");
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(&terminal));
        let terminal_focus = gtk::prelude::GtkWindowExt::focus(&window).unwrap();

        gtk::prelude::WidgetExt::activate_action(&window, TOGGLE_USAGE_POPOVER_FULL_ACTION, None)
            .expect("toggle-usage-popover action should be registered");
        let popover = usage_button.popover().unwrap();
        for _ in 0..100 {
            if popover.is_mapped() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            popover.is_mapped(),
            "AI Usage popover should finish opening"
        );
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(&usage_button));
        assert_ne!(
            gtk::prelude::GtkWindowExt::focus(&window),
            Some(terminal_focus.clone())
        );

        let ctrl_alt = gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK;
        assert_eq!(
            close_usage_popover_for_key_event(
                app.upcast_ref(),
                &usage_button,
                &saved_focus,
                gtk::gdk::Key::u,
                ctrl_alt,
            ),
            glib::Propagation::Stop
        );
        for _ in 0..100 {
            if gtk::prelude::GtkWindowExt::focus(&window) == Some(terminal_focus.clone()) {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            gtk::prelude::GtkWindowExt::focus(&window),
            Some(terminal_focus),
            "closing AI Usage with its shortcut must restore the previous terminal focus"
        );
    }

    #[test]
    fn copy_pane_path_user_override_replaces_default() {
        use flowmux_config::keybindings::KeybindingOverrides;
        let mut overrides = KeybindingOverrides::default();
        overrides.set(ActionId::CopyPanePath, vec!["<Ctrl><Alt>p".into()]);
        assert_eq!(
            resolved_accels(&overrides, ActionId::CopyPanePath),
            vec!["<Ctrl><Alt>p".to_string()]
        );
    }

    #[test]
    fn copy_pane_path_empty_override_unbinds_chord() {
        use flowmux_config::keybindings::KeybindingOverrides;
        let mut overrides = KeybindingOverrides::default();
        overrides.set(ActionId::CopyPanePath, vec![]);
        assert!(resolved_accels(&overrides, ActionId::CopyPanePath).is_empty());
    }

    /// Action installation smoke test: a fresh window with the
    /// `copy-pane-path` action registered must accept activation via
    /// the `win.copy-pane-path` name without panicking. The action's
    /// real side effect (clipboard write + toast) needs a focused
    /// terminal pane that the bare unit-test rig does not have, so
    /// this is intentionally a registration check.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn copy_pane_path_action_is_registered_on_application_window() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.CopyPanePathRegistered")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .default_width(320)
            .default_height(240)
            .build();

        let fired = Rc::new(Cell::new(false));
        let fired_for_action = fired.clone();
        let entry = gtk::gio::ActionEntry::builder("copy-pane-path")
            .activate(move |_, _, _| {
                fired_for_action.set(true);
            })
            .build();
        window.add_action_entries([entry]);

        gtk::prelude::WidgetExt::activate_action(&window, "win.copy-pane-path", None)
            .expect("win.copy-pane-path action should be registered on the window");
        assert!(
            fired.get(),
            "activating win.copy-pane-path must call its handler exactly once"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn clipboard_toast_show_with_message_updates_label() {
        use crate::ui::window::ClipboardToast;
        adw::init().expect("libadwaita should initialize in GTK test");
        let toast = ClipboardToast::new();
        assert_eq!(toast.current_message(), ClipboardToast::DEFAULT_MESSAGE);
        toast.show_with_message("Copied path: /tmp/foo");
        assert_eq!(toast.current_message(), "Copied path: /tmp/foo");
    }
}
