// SPDX-License-Identifier: GPL-3.0-or-later
//! Non-modal options window. Changes apply immediately through `on_apply`;
//! the window controller owns persistence and live theme, font, and zoom updates.

use crate::update::origin::{InstallOrigin, UpdateGate};
use crate::update::{check::Version, BannerState, Stage};
use adw::prelude::*;
use flowmux_config::keybindings::KeybindingOverrides;
use flowmux_config::options::{
    BrowserEngine, Options, CHAT_LINE_HEIGHTS, CHAT_TEXT_DEFAULT, CHAT_TEXT_STEPS,
    CURSOR_BLINK_INTERVAL_MAX, CURSOR_BLINK_INTERVAL_MIN, FOCUS_BORDER_OPACITY_MAX,
    FOCUS_BORDER_OPACITY_MIN, SCROLLBACK_LINES_MAX, SCROLLBACK_LINES_MIN,
    TERMINAL_MINIMAP_OPACITY_MAX, TERMINAL_MINIMAP_OPACITY_MIN, TERMINAL_MINIMAP_WIDTH_MAX,
    TERMINAL_MINIMAP_WIDTH_MIN, ZOOM_DEFAULT, ZOOM_MAX, ZOOM_MIN,
};
use flowmux_core::AgentNotificationTarget;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type UpdateCheckCompletion = Box<dyn FnOnce(Result<BannerState, String>)>;

/// Present the options dialog. Every setting change calls `on_apply` with the
/// complete new [`Options`].
/// `default_font_family` / `default_font_size` are the resolved theme font,
/// used to seed the font widgets when the user has no override.
pub fn present(
    parent: &adw::ApplicationWindow,
    current: Options,
    default_font_family: String,
    default_font_size: f32,
    on_apply: impl Fn(Options) + 'static,
    install_origin: InstallOrigin,
    update_state: BannerState,
    on_check_update: impl Fn(UpdateCheckCompletion) -> bool + 'static,
    on_update: impl Fn(Version) -> bool + 'static,
    chat_agents: impl std::future::Future<Output = Vec<String>> + 'static,
) {
    let dialog = build_dialog(
        parent,
        &current,
        default_font_family,
        default_font_size,
        on_apply,
        install_origin,
        update_state,
        on_check_update,
        on_update,
        chat_agents,
    );
    dialog.present();
}

/// Let widget-originated actions (including AT-SPI `DoAction`) return before
/// callbacks rebuild Pango styles or close the widget tree they came from.
fn defer_widget_action(action: impl FnOnce() + 'static) {
    gtk::glib::idle_add_local_once(action);
}

fn connect_selected_notify(widget: &gtk::DropDown, on_change: Rc<dyn Fn()>) {
    widget.connect_selected_notify(move |_| on_change());
}

fn connect_value_changed(widget: &gtk::SpinButton, on_change: Rc<dyn Fn()>) {
    widget.connect_value_changed(move |_| on_change());
}

fn connect_toggled(widget: &gtk::CheckButton, on_change: Rc<dyn Fn()>) {
    widget.connect_toggled(move |_| on_change());
}

fn connect_active_notify(widget: &gtk::Switch, on_change: Rc<dyn Fn()>) {
    widget.connect_active_notify(move |_| on_change());
}

/// Build only the dialog widget tree so tests can inspect widget state
/// without calling `present`.
fn build_dialog(
    parent: &adw::ApplicationWindow,
    current: &Options,
    default_font_family: String,
    default_font_size: f32,
    on_apply: impl Fn(Options) + 'static,
    install_origin: InstallOrigin,
    update_state: BannerState,
    on_check_update: impl Fn(UpdateCheckCompletion) -> bool + 'static,
    on_update: impl Fn(Version) -> bool + 'static,
    chat_agents: impl std::future::Future<Output = Vec<String>> + 'static,
) -> adw::Window {
    // Intentionally NOT modal. A modal transient dialog gets attached to its
    // parent's titlebar by window managers that honour the "attach modal
    // dialogs" behaviour (Mutter's `attach-modal-dialogs`, and similar),
    // which makes the WM move the dialog and the main window together — so
    // the user can no longer drag the options popup on its own. Keeping
    // `transient_for` (floats above the main window, centred on it) without
    // `modal` lets the WM treat it as an independent, freely-movable window.
    let dialog = adw::Window::builder()
        .transient_for(parent)
        .default_width(760)
        .default_height(720)
        .title("Options")
        .build();
    dialog.set_widget_name("flowmux-options-dialog");

    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(false);

    let close_btn = gtk::Button::with_label("Close");
    close_btn.add_css_class("flat");
    header.pack_end(&close_btn);

    let font_widgets = build_font_widgets(parent, current, &default_font_family, default_font_size);
    let zoom_picker = ZoomPicker::new(current.zoom_percent, font_widgets.size_spin.value());
    let focus_color_btn = build_focus_color_button(current.focus_border_color_or_default());
    let opacity_widgets = build_focus_opacity_row(current.focus_border_opacity);
    let focus_auto = build_toggle_switch(current.automatic_focus_border());
    focus_color_btn.set_sensitive(!focus_auto.is_active());
    opacity_widgets.row.set_sensitive(!focus_auto.is_active());
    let persist_check = build_persist_check(current.persist_browser_session);
    persist_check.set_tooltip_text(Some("Persist cookies, sign-ins, and site data"));
    let auto_resume_check = build_persist_check(current.auto_resume_agent_sessions);
    let agent_idle_timeout = build_agent_idle_timeout_spin(current.agent_idle_timeout_minutes);
    let scrollback_check = build_persist_check(current.restore_terminal_scrollback);
    let scrollback_lines_spin = build_scrollback_lines_spin(current.scrollback_lines_or_default());
    let wheel_scroll_spin = build_wheel_scroll_spin(current.terminal_wheel_scroll_multiplier);
    let terminal_minimap_switch = build_toggle_switch(current.terminal_minimap_enabled);
    let terminal_minimap_width_spin =
        build_terminal_minimap_width_spin(current.terminal_minimap_width);
    let terminal_minimap_opacity_spin =
        build_terminal_minimap_opacity_spin(current.terminal_minimap_opacity);
    let default_shell_entry = build_default_shell_entry(current.default_shell.as_deref());
    let system_notify_switch = build_toggle_switch(current.system_notifications_enabled);
    let agent_bar_switch = build_toggle_switch(current.agent_bar_mode);
    let usage_bar_switch = build_toggle_switch(current.usage_bar_enabled);
    usage_bar_switch.set_widget_name("flowmux-usage-bar-switch");
    let editor_minimap_switch = build_toggle_switch(current.editor_minimap_enabled);
    let cursor_blink_switch = build_toggle_switch(current.cursor_blink);
    let blink_interval_spin = build_blink_interval_spin(current.cursor_blink_interval_ms);
    let auto_allow = AutoAllow::new(current.chat_auto_allow);
    let chat_text = ChatText::new(current);

    let general = gtk::Box::new(gtk::Orientation::Vertical, 24);
    general.set_widget_name("flowmux-general-preferences");
    general.set_margin_top(24);
    general.set_margin_bottom(24);
    general.set_margin_start(32);
    general.set_margin_end(32);
    general.append(&preference_group(
        "Display",
        &[
            row("Global zoom (%)", &zoom_picker.drop),
            row("Terminal font", &font_widgets.family_drop),
            row("Font size (pt)", &font_widgets.size_spin),
            row("Browser web view", &gtk::Label::new(Some("WebKit"))),
        ],
    ));
    general.append(&preference_group(
        "Chat",
        &[
            row("Text size", &chat_text.size),
            row("Line height", &chat_text.line_height),
        ],
    ));
    general.append(&preference_group(
        "Focus",
        &[
            row("Automatic focus colors", &focus_auto),
            row("Focus border color", &focus_color_btn),
            row("Focus border opacity (%)", &opacity_widgets.row),
        ],
    ));
    general.append(&preference_group(
        "Session restoration",
        &[
            row("Keep browser session data", &persist_check),
            row("Resume agent sessions on reopen", &auto_resume_check),
            row(
                "Background agent idle timeout (not active)",
                &agent_idle_timeout,
            ),
            row("Restore terminal scrollback", &scrollback_check),
        ],
    ));
    general.append(&preference_group(
        "Terminal",
        &[
            row("Terminal scrollback lines", &scrollback_lines_spin),
            row("Terminal mouse wheel speed (×)", &wheel_scroll_spin),
            row("Terminal minimap", &terminal_minimap_switch),
            row("Terminal minimap width (px)", &terminal_minimap_width_spin),
            row(
                "Terminal minimap opacity (%)",
                &terminal_minimap_opacity_spin,
            ),
            row("Default shell", &default_shell_entry),
        ],
    ));
    general.append(&preference_group(
        "Notifications and activity",
        &[
            row("System notifications", &system_notify_switch),
            row("Agents bar mode", &agent_bar_switch),
            row("AI Usage bar", &usage_bar_switch),
        ],
    ));
    general.append(&preference_group(
        "Editor and cursor",
        &[
            row("Editor minimap", &editor_minimap_switch),
            row("Cursor blink", &cursor_blink_switch),
            row("Cursor blink interval (ms)", &blink_interval_spin),
        ],
    ));
    general.append(&preference_group(
        "Experimental",
        &[
            row(
                "Allow All Agent Permission Request (Chat mode)",
                &auto_allow.switch,
            ),
            auto_allow.warning.clone(),
            auto_allow.agents.clone(),
        ],
    ));

    // Keep the footer actions reachable when the compositor gives the window
    // less vertical space than requested. The General page is the only page
    // whose contents can exceed the dialog height as options are added, so
    // scroll that page instead of letting it push the About button below the
    // window edge.
    let general_scroll = gtk::ScrolledWindow::builder()
        .name("flowmux-general-scroll")
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&general)
        .build();

    let kb_state = Rc::new(RefCell::new(current.keybindings.clone()));
    let theme_state = Rc::new(RefCell::new(crate::ui::theme_tab::ThemeSelection {
        theme: current.theme.clone(),
        overrides: current.theme_overrides.clone(),
    }));
    let on_apply = Rc::new(on_apply);
    let apply_options: Rc<dyn Fn()> = {
        let zoom_picker = zoom_picker.clone();
        // Preserve legacy profile storage when unrelated options change.
        let browser_engine = current.default_browser_engine.clone();
        let focus_auto = focus_auto.clone();
        let focus_color_btn = focus_color_btn.clone();
        let opacity_spin = opacity_widgets.spin.clone();
        let persist_check = persist_check.clone();
        let auto_resume_check = auto_resume_check.clone();
        let agent_idle_timeout = agent_idle_timeout.clone();
        let scrollback_check = scrollback_check.clone();
        let scrollback_lines_spin = scrollback_lines_spin.clone();
        let wheel_scroll_spin = wheel_scroll_spin.clone();
        let terminal_minimap_switch = terminal_minimap_switch.clone();
        let terminal_minimap_width_spin = terminal_minimap_width_spin.clone();
        let terminal_minimap_opacity_spin = terminal_minimap_opacity_spin.clone();
        let default_shell_entry = default_shell_entry.clone();
        let system_notify_switch = system_notify_switch.clone();
        let agent_bar_switch = agent_bar_switch.clone();
        let usage_bar_switch = usage_bar_switch.clone();
        let usage_bar_pins = current.usage_bar_pins.clone();
        let editor_minimap_switch = editor_minimap_switch.clone();
        let cursor_blink_switch = cursor_blink_switch.clone();
        let blink_interval_spin = blink_interval_spin.clone();
        let family_drop = font_widgets.family_drop.clone();
        let font_size_spin = font_widgets.size_spin.clone();
        let families = font_widgets.families.clone();
        let on_apply = on_apply.clone();
        let kb_state = kb_state.clone();
        let theme_state = theme_state.clone();
        let agent_notification_target = current.agent_notification_target;
        let agent_sort_mode = current.agent_sort_mode;
        let current = current.clone();
        let auto_allow = auto_allow.clone();
        let chat_text = chat_text.clone();
        Rc::new(move || {
            let kb = kb_state.borrow().clone();
            let conflicts = crate::ui::keybindings_panel::detect_conflicts(&kb);
            if !conflicts.is_empty() {
                tracing::warn!(
                    count = conflicts.len(),
                    "saving keybindings with overlapping accels — last writer wins at install time"
                );
            }
            let mut options = collect_options(
                &current,
                &zoom_picker,
                &browser_engine,
                &focus_color_btn,
                &focus_auto,
                &opacity_spin,
                &persist_check,
                &auto_resume_check,
                &agent_idle_timeout,
                &scrollback_check,
                &scrollback_lines_spin,
                &wheel_scroll_spin,
                &terminal_minimap_switch,
                &terminal_minimap_width_spin,
                &terminal_minimap_opacity_spin,
                &default_shell_entry,
                &system_notify_switch,
                &agent_bar_switch,
                &usage_bar_switch,
                &usage_bar_pins,
                &editor_minimap_switch,
                &cursor_blink_switch,
                &blink_interval_spin,
                &family_drop,
                &font_size_spin,
                &families,
                default_font_size,
                agent_notification_target,
                agent_sort_mode,
                &kb,
                &theme_state.borrow(),
            );
            auto_allow.apply(&mut options);
            chat_text.apply(&mut options);
            on_apply(options);
        })
    };
    let apply_slot = Rc::new(RefCell::new(Some(apply_options)));
    let apply_current: Rc<dyn Fn()> = {
        let apply_slot = Rc::downgrade(&apply_slot);
        Rc::new(move || {
            if let Some(apply_slot) = apply_slot.upgrade() {
                if let Some(apply) = apply_slot.borrow().as_ref() {
                    apply();
                }
            }
        })
    };
    {
        let apply_slot = apply_slot.clone();
        dialog.connect_close_request(move |_| {
            apply_slot.borrow_mut().take();
            gtk::glib::Propagation::Proceed
        });
    }
    let keybindings_tab =
        crate::ui::keybindings_panel::build(kb_state.clone(), apply_current.clone());
    let theme_tab = crate::ui::theme_tab::build(theme_state.clone(), apply_current.clone());

    {
        let apply_current = apply_current.clone();
        let syncing = zoom_picker.syncing.clone();
        zoom_picker.drop.connect_selected_notify(move |_| {
            if !syncing.get() {
                apply_current();
            }
        });
    }
    {
        let apply_current = apply_current.clone();
        let zoom_picker = zoom_picker.clone();
        font_widgets.size_spin.connect_value_changed(move |spin| {
            zoom_picker.rebuild(spin.value());
            apply_current();
        });
    }
    connect_selected_notify(&font_widgets.family_drop, apply_current.clone());
    {
        let apply_current = apply_current.clone();
        focus_color_btn.connect_rgba_notify(move |_| apply_current());
    }
    {
        let apply_current = apply_current.clone();
        let color = focus_color_btn.clone();
        let opacity = opacity_widgets.row.clone();
        focus_auto.connect_active_notify(move |toggle| {
            color.set_sensitive(!toggle.is_active());
            opacity.set_sensitive(!toggle.is_active());
            apply_current();
        });
    }
    connect_value_changed(&opacity_widgets.spin, apply_current.clone());
    connect_toggled(&persist_check, apply_current.clone());
    connect_toggled(&auto_resume_check, apply_current.clone());
    connect_value_changed(&agent_idle_timeout, apply_current.clone());
    connect_toggled(&scrollback_check, apply_current.clone());
    connect_value_changed(&scrollback_lines_spin, apply_current.clone());
    connect_value_changed(&wheel_scroll_spin, apply_current.clone());
    connect_active_notify(&terminal_minimap_switch, apply_current.clone());
    connect_value_changed(&terminal_minimap_width_spin, apply_current.clone());
    connect_value_changed(&terminal_minimap_opacity_spin, apply_current.clone());
    {
        let apply_current = apply_current.clone();
        default_shell_entry.connect_changed(move |_| apply_current());
    }
    connect_active_notify(&system_notify_switch, apply_current.clone());
    connect_active_notify(&agent_bar_switch, apply_current.clone());
    connect_active_notify(&usage_bar_switch, apply_current.clone());
    connect_active_notify(&editor_minimap_switch, apply_current.clone());
    connect_active_notify(&cursor_blink_switch, apply_current.clone());
    connect_value_changed(&blink_interval_spin, apply_current.clone());
    connect_selected_notify(&chat_text.size, apply_current.clone());
    connect_selected_notify(&chat_text.line_height, apply_current.clone());
    auto_allow.list(None, &current.chat_auto_allow_agents, &apply_current);
    {
        let apply_current = apply_current.clone();
        let agents = auto_allow.agents.clone();
        auto_allow.switch.connect_active_notify(move |switch| {
            agents.set_visible(switch.is_active());
            apply_current();
        });
    }
    {
        let auto_allow = auto_allow.clone();
        let apply_current = apply_current.clone();
        gtk::glib::spawn_future_local(async move {
            let available = chat_agents.await;
            let chosen = auto_allow.chosen();
            auto_allow.list(Some(&available), &chosen, &apply_current);
        });
    }
    let update_tab = build_update_tab(
        &dialog,
        env!("CARGO_PKG_VERSION"),
        install_origin,
        update_state,
        Rc::new(on_check_update),
        Rc::new(on_update),
    );

    // Use freedesktop symbolic icon names so the switcher picks up the
    // current Adwaita theme automatically. `preferences-system-symbolic`
    // is the standard "settings cog" used across GNOME apps; the
    // keyboard glyph in `input-keyboard-symbolic` matches the system
    // Settings → Keyboard panel and reads as "shortcuts" at a glance.
    let stack = adw::ViewStack::new();
    stack.set_widget_name("flowmux-options-stack");
    stack.add_titled_with_icon(
        &general_scroll,
        Some("general"),
        "General",
        "preferences-system-symbolic",
    );
    stack.add_titled_with_icon(
        &theme_tab,
        Some("theme"),
        "Theme",
        "applications-graphics-symbolic",
    );
    stack.add_titled_with_icon(
        &keybindings_tab,
        Some("keybindings"),
        "Keybindings",
        "input-keyboard-symbolic",
    );
    stack.add_titled_with_icon(
        &update_tab,
        Some("update"),
        "Update",
        "software-update-available-symbolic",
    );
    stack.add_titled_with_icon(
        &crate::ui::skills_tab::build(),
        Some("skills"),
        "Skills",
        "system-run-symbolic",
    );
    stack.set_vexpand(true);
    let switcher = adw::ViewSwitcher::new();
    switcher.set_stack(Some(&stack));
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    header.set_title_widget(Some(&switcher));

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_vexpand(true);
    body.append(&stack);

    // Bottom actions. Reset applies Options::default() through the same
    // immediate path, so the caller handles persistence and live CSS reloads
    // while the dialog only closes itself. The
    // global Reset only wipes General-tab options — Keybindings has its
    // own Reset-all button on its own tab so a misclick here does not
    // also blow away every shortcut the user customised.
    let reset_btn = gtk::Button::with_label("Reset to defaults");
    reset_btn.add_css_class("destructive-action");
    reset_btn.set_widget_name("flowmux-options-reset");
    // Reset changes general preferences, not installed skills.
    let reset_for_page = reset_btn.clone();
    stack.connect_visible_child_name_notify(move |stack| {
        reset_for_page.set_visible(stack.visible_child_name().as_deref() != Some("skills"));
    });
    let about_btn = gtk::Button::with_label("About");
    let footer_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    footer_spacer.set_hexpand(true);
    let footer_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer_row.set_margin_top(4);
    footer_row.set_margin_start(20);
    footer_row.set_margin_end(20);
    footer_row.set_margin_bottom(12);
    footer_row.append(&reset_btn);
    footer_row.append(&footer_spacer);
    footer_row.append(&about_btn);
    body.append(&footer_row);

    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&header);
    outer.append(&body);
    dialog.set_content(Some(&outer));

    {
        let dialog = dialog.downgrade();
        close_btn.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                defer_widget_action(move || dialog.close());
            }
        });
    }
    {
        let dialog = dialog.downgrade();
        let on_apply = on_apply.clone();
        reset_btn.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                let on_apply = on_apply.clone();
                defer_widget_action(move || {
                    (on_apply)(Options::default());
                    dialog.close();
                });
            }
        });
    }
    {
        let dialog = dialog.downgrade();
        about_btn.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                show_about_popup(&dialog);
            }
        });
    }

    dialog
}

#[derive(Debug, PartialEq, Eq)]
struct UpdateTabProps {
    status: String,
    update_version: Option<Version>,
    update_label: Option<String>,
    check_sensitive: bool,
}

fn update_tab_props(state: &BannerState, origin: InstallOrigin) -> UpdateTabProps {
    match state {
        BannerState::Hidden => UpdateTabProps {
            status: "Check for updates to see if a newer version is available.".into(),
            update_version: None,
            update_label: None,
            check_sensitive: true,
        },
        BannerState::Current => UpdateTabProps {
            status: "You are using the latest version of Flowmux.".into(),
            update_version: None,
            update_label: None,
            check_sensitive: true,
        },
        BannerState::Available(version) | BannerState::Ignored(version) => UpdateTabProps {
            status: format!("Flowmux v{version} is available."),
            update_version: Some(*version),
            update_label: Some(match crate::update::origin::update_gate(origin) {
                UpdateGate::SourceBuild => format!("Update to v{version}"),
                #[cfg(target_os = "macos")]
                UpdateGate::MacosDmg => format!("Update to v{version}"),
                UpdateGate::ReleasePage => "Open release page (.deb)".into(),
            }),
            check_sensitive: true,
        },
        BannerState::Running(Stage::Fetching, percent, version) => UpdateTabProps {
            status: format!("Downloading Flowmux v{version}: {percent}%"),
            update_version: None,
            update_label: None,
            check_sensitive: false,
        },
        BannerState::Running(Stage::Installing, percent, version) => UpdateTabProps {
            status: format!("Installing Flowmux v{version}: {percent}%"),
            update_version: None,
            update_label: None,
            check_sensitive: false,
        },
        BannerState::Done(version) => UpdateTabProps {
            status: format!("Flowmux v{version} is installed. Restart Flowmux to use it."),
            update_version: None,
            update_label: None,
            check_sensitive: true,
        },
        BannerState::Failed(message, version) => UpdateTabProps {
            status: format!("Update to v{version} failed: {message}"),
            update_version: Some(*version),
            update_label: Some(match crate::update::origin::update_gate(origin) {
                UpdateGate::SourceBuild => "Retry update".into(),
                #[cfg(target_os = "macos")]
                UpdateGate::MacosDmg => "Retry update".into(),
                UpdateGate::ReleasePage => "Open release page (.deb)".into(),
            }),
            check_sensitive: true,
        },
    }
}

fn render_update_tab(
    state: &BannerState,
    origin: InstallOrigin,
    status_row: &adw::ActionRow,
    check_button: &gtk::Button,
    update_button: &gtk::Button,
) {
    let props = update_tab_props(state, origin);
    status_row.set_subtitle(&props.status);
    check_button.set_sensitive(props.check_sensitive);
    if let Some(label) = props.update_label {
        update_button.set_label(&label);
        update_button.set_sensitive(true);
        update_button.set_visible(true);
    } else {
        update_button.set_visible(false);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PreinstallDecision {
    Start(Version),
    ConfirmNewer { selected: Version, latest: Version },
    Unavailable,
}

fn preinstall_decision(selected: Version, refreshed: &BannerState) -> PreinstallDecision {
    let latest = match refreshed {
        BannerState::Available(version) | BannerState::Ignored(version) => *version,
        _ => return PreinstallDecision::Unavailable,
    };
    match latest.cmp(&selected) {
        std::cmp::Ordering::Less => PreinstallDecision::Unavailable,
        std::cmp::Ordering::Equal => PreinstallDecision::Start(selected),
        std::cmp::Ordering::Greater => PreinstallDecision::ConfirmNewer { selected, latest },
    }
}

fn request_update(version: Version, on_update: &dyn Fn(Version) -> bool) -> Option<BannerState> {
    on_update(version).then_some(BannerState::Running(Stage::Fetching, 0, version))
}

fn start_update_from_tab(
    version: Version,
    install_origin: InstallOrigin,
    state: &Rc<RefCell<BannerState>>,
    status_row: &adw::ActionRow,
    check_button: &gtk::Button,
    update_button: &gtk::Button,
    on_update: &dyn Fn(Version) -> bool,
) {
    if let Some(next) = request_update(version, on_update) {
        *state.borrow_mut() = next;
        render_update_tab(
            &state.borrow(),
            install_origin,
            status_row,
            check_button,
            update_button,
        );
    } else {
        update_button.set_sensitive(false);
        status_row.set_subtitle("This update is already running or installed.");
    }
}

fn show_newer_update_prompt(
    parent: &impl IsA<gtk::Widget>,
    selected: Version,
    latest: Version,
    on_choice: impl FnOnce(Option<Version>) + 'static,
) {
    let body = format!(
        "You were about to update to Flowmux v{selected}, but v{latest} is now available. Which version would you like to install?"
    );
    let dialog = adw::AlertDialog::new(Some("A newer version is available"), Some(&body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("selected", &format!("Update to v{selected}"));
    dialog.add_response("latest", &format!("Update to v{latest}"));
    dialog.set_default_response(Some("latest"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("latest", adw::ResponseAppearance::Suggested);

    let on_choice = Rc::new(RefCell::new(Some(on_choice)));
    dialog.connect_response(None, move |_dialog, response| {
        let choice = match response {
            "selected" => Some(selected),
            "latest" => Some(latest),
            _ => None,
        };
        if let Some(on_choice) = on_choice.borrow_mut().take() {
            on_choice(choice);
        }
    });
    dialog.present(Some(parent));
}

fn build_update_tab(
    parent: &adw::Window,
    current_version: &str,
    install_origin: InstallOrigin,
    initial_state: BannerState,
    on_check: Rc<dyn Fn(UpdateCheckCompletion) -> bool>,
    on_update: Rc<dyn Fn(Version) -> bool>,
) -> gtk::ScrolledWindow {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 24);
    page.set_margin_top(20);
    page.set_margin_bottom(20);
    page.set_margin_start(20);
    page.set_margin_end(20);

    let group = adw::PreferencesGroup::builder()
        .title("Software Update")
        .description("Check for a new Flowmux release and use the update action for this install.")
        .build();

    let version_row = adw::ActionRow::builder()
        .title("Running version")
        .subtitle(format!("v{current_version}"))
        .build();
    group.add(&version_row);

    let status_row = adw::ActionRow::builder().title("Update status").build();
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    spinner.set_valign(gtk::Align::Center);
    status_row.add_prefix(&spinner);

    let check_button = gtk::Button::from_icon_name("view-refresh-symbolic");
    check_button.add_css_class("flat");
    check_button.set_tooltip_text(Some("Refresh available updates"));
    check_button.update_property(&[gtk::accessible::Property::Label(
        "Refresh available updates",
    )]);
    check_button.set_focus_on_click(false);
    check_button.set_valign(gtk::Align::Center);
    check_button.set_widget_name("flowmux-check-update-button");
    status_row.add_suffix(&check_button);

    let update_button = gtk::Button::new();
    update_button.add_css_class("suggested-action");
    update_button.set_valign(gtk::Align::Center);
    update_button.set_widget_name("flowmux-install-update-button");
    status_row.add_suffix(&update_button);
    group.add(&status_row);
    page.append(&group);

    let state = Rc::new(RefCell::new(initial_state));
    render_update_tab(
        &state.borrow(),
        install_origin,
        &status_row,
        &check_button,
        &update_button,
    );

    {
        let on_check = on_check.clone();
        let state = state.clone();
        let status_row = status_row.downgrade();
        let update_button = update_button.clone();
        let spinner = spinner.clone();
        check_button.connect_clicked(move |check_button| {
            let Some(status_row) = status_row.upgrade() else {
                return;
            };
            check_button.set_sensitive(false);
            update_button.set_sensitive(false);
            status_row.set_subtitle("Checking for updates…");
            spinner.set_visible(true);
            spinner.start();

            let state_for_result = state.clone();
            let status_for_result = status_row.clone();
            let check_for_result = check_button.clone();
            let update_for_result = update_button.clone();
            let spinner_for_result = spinner.clone();
            let started = on_check(Box::new(move |result| {
                spinner_for_result.stop();
                spinner_for_result.set_visible(false);
                match result {
                    Ok(next) => {
                        *state_for_result.borrow_mut() = next;
                        render_update_tab(
                            &state_for_result.borrow(),
                            install_origin,
                            &status_for_result,
                            &check_for_result,
                            &update_for_result,
                        );
                    }
                    Err(error) => {
                        render_update_tab(
                            &state_for_result.borrow(),
                            install_origin,
                            &status_for_result,
                            &check_for_result,
                            &update_for_result,
                        );
                        status_for_result
                            .set_subtitle(&format!("Could not check for updates: {error}"));
                    }
                }
            }));

            if !started {
                spinner.stop();
                spinner.set_visible(false);
                render_update_tab(
                    &state.borrow(),
                    install_origin,
                    &status_row,
                    check_button,
                    &update_button,
                );
                status_row.set_subtitle("Update checks are unavailable in this session.");
            }
        });
    }

    {
        let parent = parent.downgrade();
        let state = state.clone();
        let status_row = status_row.downgrade();
        let check_button = check_button.downgrade();
        let spinner = spinner.clone();
        update_button.connect_clicked(move |update_button| {
            let Some(status_row) = status_row.upgrade() else {
                return;
            };
            let Some(check_button) = check_button.upgrade() else {
                return;
            };
            let selected = {
                let current = state.borrow();
                update_tab_props(&current, install_origin).update_version
            };
            let Some(selected) = selected else {
                update_button.set_sensitive(false);
                status_row.set_subtitle("This update is already running or installed.");
                return;
            };

            if crate::update::origin::update_gate(install_origin) == UpdateGate::ReleasePage {
                match crate::ui::update_banner::open_release_page(install_origin, selected) {
                    Ok(()) => status_row
                        .set_subtitle(&format!("Opened the release page for Flowmux v{selected}.")),
                    Err(error) => {
                        tracing::warn!(%error, %selected, "could not open release page");
                        status_row.set_subtitle(&format!("Could not open the release page: {error}"));
                    }
                }
                return;
            }

            check_button.set_sensitive(false);
            update_button.set_sensitive(false);
            status_row.set_subtitle("Checking for a newer release…");
            spinner.set_visible(true);
            spinner.start();

            let parent_for_result = parent.clone();
            let state_for_result = state.clone();
            let status_for_result = status_row.clone();
            let check_for_result = check_button.clone();
            let update_for_result = update_button.clone();
            let spinner_for_result = spinner.clone();
            let on_update_for_result = on_update.clone();
            let started = on_check(Box::new(move |result| {
                spinner_for_result.stop();
                spinner_for_result.set_visible(false);
                match result {
                    Ok(refreshed) => {
                        let decision = preinstall_decision(selected, &refreshed);
                        *state_for_result.borrow_mut() = refreshed;
                        render_update_tab(
                            &state_for_result.borrow(),
                            install_origin,
                            &status_for_result,
                            &check_for_result,
                            &update_for_result,
                        );
                        match decision {
                            PreinstallDecision::Start(version) => start_update_from_tab(
                                version,
                                install_origin,
                                &state_for_result,
                                &status_for_result,
                                &check_for_result,
                                &update_for_result,
                                on_update_for_result.as_ref(),
                            ),
                            PreinstallDecision::ConfirmNewer { selected, latest } => {
                                let Some(parent_for_result) = parent_for_result.upgrade() else {
                                    return;
                                };
                                let state_for_choice = state_for_result.clone();
                                let status_for_choice = status_for_result.clone();
                                let check_for_choice = check_for_result.clone();
                                let update_for_choice = update_for_result.clone();
                                let on_update_for_choice = on_update_for_result.clone();
                                show_newer_update_prompt(
                                    &parent_for_result,
                                    selected,
                                    latest,
                                    move |choice| {
                                        if let Some(version) = choice {
                                            start_update_from_tab(
                                                version,
                                                install_origin,
                                                &state_for_choice,
                                                &status_for_choice,
                                                &check_for_choice,
                                                &update_for_choice,
                                                on_update_for_choice.as_ref(),
                                            );
                                        }
                                    },
                                );
                            }
                            PreinstallDecision::Unavailable => {
                                status_for_result.set_subtitle(
                                    "The selected update is no longer available. Refresh and try again.",
                                );
                            }
                        }
                    }
                    Err(error) => {
                        render_update_tab(
                            &state_for_result.borrow(),
                            install_origin,
                            &status_for_result,
                            &check_for_result,
                            &update_for_result,
                        );
                        status_for_result.set_subtitle(&format!(
                            "Could not verify the latest version: {error}"
                        ));
                    }
                }
            }));

            if !started {
                spinner.stop();
                spinner.set_visible(false);
                render_update_tab(
                    &state.borrow(),
                    install_origin,
                    &status_row,
                    &check_button,
                    update_button,
                );
                status_row.set_subtitle("Update checks are unavailable in this session.");
            }
        });
    }

    page.append(&super::integration_status::build());
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&page)
        .build()
}

fn show_about_popup(parent: &impl IsA<gtk::Widget>) {
    let body = about_body_with_version(env!("CARGO_PKG_VERSION"));
    let dialog = adw::AlertDialog::builder()
        .heading("About")
        .body(body.as_str())
        .body_use_markup(true)
        .default_response("ok")
        .close_response("ok")
        .build();
    dialog.add_response("ok", "OK");
    dialog.present(Some(parent));
}

fn about_body_with_version(version: &str) -> String {
    format!(
        "Flowmux - Agent Workflow Multiplexer Terminal\n\n\
         Maintained by JSUYA (Junsu Choi).\n\
         <a href=\"https://github.com/flowmux-ai/flowmux\">https://github.com/flowmux-ai/flowmux</a>\n\n\
         Version: v{}",
        version
    )
}

const AUTO_ALLOW_WARNING: &str = "Warning: this is a very dangerous option. In chat tabs, every \
    permission request from the checked agents is allowed without asking, so they can run \
    commands and change or delete files on their own. Questions, plans and requests for more \
    sandbox access still wait for you. \
    Flowmux takes no responsibility for anything that results from this option; you use it \
    entirely at your own risk.";

/// The experimental option that allows the checked agents' chat permission requests without
/// asking. A saved agent stays listed while it is unavailable, so it can be unchecked.
#[derive(Clone)]
struct AutoAllow {
    switch: gtk::Switch,
    warning: gtk::Box,
    agents: gtk::Box,
    checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>>,
}

impl AutoAllow {
    fn new(active: bool) -> Self {
        let switch = build_toggle_switch(active);
        switch.set_widget_name("flowmux-chat-auto-allow");
        let text = gtk::Label::new(Some(AUTO_ALLOW_WARNING));
        text.set_wrap(true);
        text.set_xalign(0.0);
        text.add_css_class("warning");
        let warning = gtk::Box::new(gtk::Orientation::Vertical, 0);
        warning.add_css_class("flowmux-preference-row");
        warning.append(&text);
        let agents = gtk::Box::new(gtk::Orientation::Vertical, 4);
        agents.add_css_class("flowmux-preference-row");
        agents.set_widget_name("flowmux-chat-auto-allow-agents");
        agents.set_visible(active);
        Self {
            switch,
            warning,
            agents,
            checks: Rc::default(),
        }
    }

    fn chosen(&self) -> Vec<String> {
        self.checks
            .borrow()
            .iter()
            .filter(|(_, check)| check.is_active())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Lists the available agents, or only the chosen ones until availability is known.
    fn list(&self, available: Option<&[String]>, chosen: &[String], on_change: &Rc<dyn Fn()>) {
        while let Some(child) = self.agents.first_child() {
            self.agents.remove(&child);
        }
        let heading = gtk::Label::new(Some("Allow permission requests from:"));
        heading.set_xalign(0.0);
        self.agents.append(&heading);
        let mut names = available.unwrap_or_default().to_vec();
        for name in chosen {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        let mut checks = Vec::new();
        for name in names {
            let title = match available {
                Some(available) if !available.contains(&name) => format!("{name} (not available)"),
                _ => name.clone(),
            };
            let check = gtk::CheckButton::with_label(&title);
            check.set_active(chosen.contains(&name));
            connect_toggled(&check, on_change.clone());
            self.agents.append(&check);
            checks.push((name, check));
        }
        let note = match available {
            None => Some("Checking which agents are available…"),
            Some(_) if checks.is_empty() => Some("No agents are available for chat."),
            Some(_) => None,
        };
        if let Some(note) = note {
            let note = gtk::Label::new(Some(note));
            note.set_xalign(0.0);
            note.add_css_class("dim-label");
            self.agents.append(&note);
        }
        *self.checks.borrow_mut() = checks;
    }

    fn apply(&self, options: &mut Options) {
        options.chat_auto_allow = self.switch.is_active();
        options.chat_auto_allow_agents = self.chosen();
    }
}

/// The text size and line height of every chat tab. A chat's own zoom steps from the size.
#[derive(Clone)]
struct ChatText {
    size: gtk::DropDown,
    line_height: gtk::DropDown,
}

impl ChatText {
    fn new(current: &Options) -> Self {
        let sizes: Vec<String> = CHAT_TEXT_STEPS
            .iter()
            .map(|percent| format!("{percent}%"))
            .collect();
        let size =
            gtk::DropDown::from_strings(&sizes.iter().map(String::as_str).collect::<Vec<_>>());
        size.set_widget_name("flowmux-chat-text-size");
        // A size between two choices shows as the next one up.
        size.set_selected(
            CHAT_TEXT_STEPS
                .iter()
                .position(|percent| *percent >= current.chat_text_percent)
                .unwrap_or(CHAT_TEXT_STEPS.len() - 1) as u32,
        );
        let mut heights = vec!["Default".to_string()];
        heights.extend(
            CHAT_LINE_HEIGHTS
                .iter()
                .map(|percent| format!("{:.1}", f64::from(*percent) / 100.0)),
        );
        let line_height =
            gtk::DropDown::from_strings(&heights.iter().map(String::as_str).collect::<Vec<_>>());
        line_height.set_widget_name("flowmux-chat-line-height");
        line_height.set_selected(current.chat_line_height_percent.map_or(0, |chosen| {
            CHAT_LINE_HEIGHTS
                .iter()
                .position(|percent| *percent >= chosen)
                .unwrap_or(CHAT_LINE_HEIGHTS.len() - 1)
                + 1
        }) as u32);
        for drop in [&size, &line_height] {
            crate::ui::popover_pos::configure_dropdown(drop);
        }
        Self { size, line_height }
    }

    fn apply(&self, options: &mut Options) {
        options.chat_text_percent = CHAT_TEXT_STEPS
            .get(self.size.selected() as usize)
            .copied()
            .unwrap_or(CHAT_TEXT_DEFAULT);
        options.chat_line_height_percent = (self.line_height.selected() as usize)
            .checked_sub(1)
            .and_then(|index| CHAT_LINE_HEIGHTS.get(index).copied());
    }
}

fn preference_group(title: &str, rows: &[gtk::Box]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(title);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("flowmux-preference-group");
    for row in rows {
        content.append(row);
    }
    group.add(&content);
    group
}

pub(crate) fn row(label_text: &str, value_widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("flowmux-preference-row");
    let label = gtk::Label::new(Some(label_text));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_halign(gtk::Align::Start);
    label.set_mnemonic_widget(Some(value_widget));
    value_widget.set_valign(gtk::Align::Center);
    row.append(&label);
    row.append(value_widget);
    row
}

/// One representative zoom percentage per distinct whole-point terminal size.
#[derive(Clone)]
struct ZoomPicker {
    drop: gtk::DropDown,
    values: Rc<RefCell<Vec<u16>>>,
    syncing: Rc<Cell<bool>>,
}

impl ZoomPicker {
    fn new(initial: u16, font_size: f64) -> Self {
        let picker = Self {
            drop: gtk::DropDown::from_strings(&[]),
            values: Rc::new(RefCell::new(Vec::new())),
            syncing: Rc::new(Cell::new(false)),
        };
        crate::ui::popover_pos::configure_dropdown(&picker.drop);
        picker.rebuild_with_current(font_size, initial);
        picker
    }

    fn rebuild(&self, font_size: f64) {
        self.rebuild_with_current(font_size, self.selected());
    }

    fn rebuild_with_current(&self, font_size: f64, current: u16) {
        let current = Options::clamp_zoom(current);
        let mut values = valid_zoom_percentages(font_size);
        // Font rounding must not silently change the saved global zoom.
        if !values.contains(&current) {
            values.push(current);
            values.sort_unstable();
        }
        let labels: Vec<String> = values.iter().map(|value| format!("{value}%")).collect();
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let selected = values.iter().position(|value| *value == current).unwrap();
        self.syncing.set(true);
        self.drop
            .set_model(Some(&gtk::StringList::new(&label_refs)));
        *self.values.borrow_mut() = values;
        self.drop.set_selected(selected as u32);
        self.syncing.set(false);
    }

    fn selected(&self) -> u16 {
        self.values
            .borrow()
            .get(self.drop.selected() as usize)
            .copied()
            .unwrap_or(ZOOM_DEFAULT)
    }
}

fn valid_zoom_percentages(font_size: f64) -> Vec<u16> {
    let font_size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        12.0
    };
    let mut best: Vec<(f64, u16, f64)> = Vec::new();
    for percent in ZOOM_MIN..=ZOOM_MAX {
        let rendered = crate::theme::terminal_zoom_points(font_size, percent);
        let error = (font_size * percent as f64 / 100.0 - rendered).abs();
        if let Some(entry) = best.iter_mut().find(|entry| entry.0 == rendered) {
            if error < entry.2 {
                *entry = (rendered, percent, error);
            }
        } else {
            best.push((rendered, percent, error));
        }
    }
    for fixed in [ZOOM_MIN, ZOOM_DEFAULT, ZOOM_MAX] {
        let rendered = crate::theme::terminal_zoom_points(font_size, fixed);
        if let Some(entry) = best.iter_mut().find(|entry| entry.0 == rendered) {
            entry.1 = fixed;
        }
    }
    let mut values: Vec<u16> = best.into_iter().map(|(_, percent, _)| percent).collect();
    values.sort_unstable();
    values.dedup();
    values
}

/// Collect the user's intent from dialog widgets into [`Options`]. Clamp zoom
/// and opacity again before persistence. [`color_button_hex`] normalizes the
/// focus color from GdkRGBA to six-digit `#rrggbb`.
#[allow(clippy::too_many_arguments)]
fn collect_options(
    current: &Options,
    zoom_picker: &ZoomPicker,
    browser_engine: &BrowserEngine,
    focus_color: &gtk::ColorDialogButton,
    focus_auto: &gtk::Switch,
    opacity_spin: &gtk::SpinButton,
    persist_check: &gtk::CheckButton,
    auto_resume_check: &gtk::CheckButton,
    agent_idle_timeout: &gtk::SpinButton,
    scrollback_check: &gtk::CheckButton,
    scrollback_lines_spin: &gtk::SpinButton,
    wheel_scroll_spin: &gtk::SpinButton,
    terminal_minimap_switch: &gtk::Switch,
    terminal_minimap_width_spin: &gtk::SpinButton,
    terminal_minimap_opacity_spin: &gtk::SpinButton,
    default_shell_entry: &gtk::Entry,
    system_notify_switch: &gtk::Switch,
    agent_bar_switch: &gtk::Switch,
    usage_bar_switch: &gtk::Switch,
    usage_bar_pins: &flowmux_config::options::UsageBarPins,
    editor_minimap_switch: &gtk::Switch,
    cursor_blink_switch: &gtk::Switch,
    blink_interval_spin: &gtk::SpinButton,
    family_drop: &gtk::DropDown,
    font_size_spin: &gtk::SpinButton,
    families: &[Option<String>],
    default_font_size: f32,
    agent_notification_target: AgentNotificationTarget,
    agent_sort_mode: flowmux_config::options::AgentSortMode,
    keybindings: &KeybindingOverrides,
    theme_selection: &crate::ui::theme_tab::ThemeSelection,
) -> Options {
    let zoom = zoom_picker.selected();
    let color_hex = color_button_hex(focus_color);
    let opacity =
        Options::clamp_focus_border_opacity(opacity_spin.value_as_int().clamp(0, 255) as u8);
    // Index 0 is the "System default (theme)" sentinel → `None` (inherit the
    // theme font). Any other index maps back to a concrete family name.
    let font_family = families
        .get(family_drop.selected() as usize)
        .cloned()
        .flatten();
    // Leaving the size at the theme default keeps `None` so the terminal still
    // inherits the theme size; only a deliberate change pins an explicit size.
    let size_val = font_size_spin.value() as f32;
    let font_size = if (size_val - default_font_size).abs() < 0.05 {
        None
    } else {
        Some(size_val)
    };
    Options {
        zoom_percent: zoom,
        default_browser_engine: browser_engine.clone(),
        focus_border_color: color_hex,
        focus_border_auto: Some(focus_auto.is_active()),
        focus_border_opacity: opacity,
        persist_browser_session: persist_check.is_active(),
        auto_resume_agent_sessions: auto_resume_check.is_active(),
        agent_idle_timeout_minutes: Options::clamp_agent_idle_timeout_minutes(
            agent_idle_timeout.value_as_int().max(0) as u32,
        ),
        restore_terminal_scrollback: scrollback_check.is_active(),
        scrollback_lines: Some(Options::clamp_scrollback_lines(
            scrollback_lines_spin.value_as_int().max(0) as u32,
        )),
        terminal_wheel_scroll_multiplier: Options::clamp_terminal_wheel_scroll_multiplier(
            wheel_scroll_spin.value(),
        ),
        terminal_minimap_enabled: terminal_minimap_switch.is_active(),
        terminal_minimap_width: Options::clamp_terminal_minimap_width(
            terminal_minimap_width_spin.value_as_int().max(0) as u16,
        ),
        terminal_minimap_opacity: Options::clamp_terminal_minimap_opacity(
            terminal_minimap_opacity_spin.value_as_int().clamp(0, 255) as u8,
        ),
        default_shell: Options::normalize_default_shell(Some(
            default_shell_entry.text().to_string(),
        )),
        system_notifications_enabled: system_notify_switch.is_active(),
        agent_bar_mode: agent_bar_switch.is_active(),
        usage_bar_enabled: usage_bar_switch.is_active(),
        usage_bar_pins: usage_bar_pins.clone(),
        editor_minimap_enabled: editor_minimap_switch.is_active(),
        cursor_blink: cursor_blink_switch.is_active(),
        cursor_blink_interval_ms: Options::clamp_cursor_blink_interval(
            blink_interval_spin.value() as u32
        ),
        font_family,
        font_size,
        agent_notification_target,
        agent_sort_mode,
        theme: theme_selection.theme.clone(),
        theme_overrides: theme_selection.overrides.clone(),
        keybindings: keybindings.clone(),
        ..current.clone()
    }
}

/// Widgets + index→family map for the terminal font picker. `families[i]`
/// is the [`Options::font_family`] value the DropDown's index `i` represents;
/// index 0 is the "System default (theme)" sentinel and maps to `None`.
struct FontWidgets {
    family_drop: gtk::DropDown,
    size_spin: gtk::SpinButton,
    families: Vec<Option<String>>,
}

/// Build the font family DropDown (installed curated developer fonts + a
/// "System default" sentinel) and the size SpinButton, seeded from the user's
/// current override or the resolved theme font.
fn build_font_widgets(
    parent: &adw::ApplicationWindow,
    current: &Options,
    default_family: &str,
    default_size: f32,
) -> FontWidgets {
    // Build the index→Option<String> map. Index 0 = inherit the theme font.
    let mut families: Vec<Option<String>> = vec![None];
    let mut labels: Vec<String> = vec![format!("System default ({default_family})")];
    // Show only curated developer fonts that are actually installed, ordered
    // by popularity, so the dropdown is not flooded with every monospace face
    // fontconfig reports (emoji fonts, generic aliases, PostScript clones).
    let mut shown = recommended_families(&monospace_families(parent));
    // Keep the user's current pick even if it is not a curated dev font (e.g.
    // a face they set by hand), so opening the dialog never drops their choice.
    if let Some(fam) = current.font_family.as_deref() {
        if !shown.iter().any(|f| f == fam) {
            shown.push(fam.to_string());
        }
    }
    for fam in shown {
        labels.push(fam.clone());
        families.push(Some(fam));
    }

    let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
    let family_drop = gtk::DropDown::from_strings(&label_refs);
    crate::ui::popover_pos::configure_dropdown(&family_drop);
    let selected = current
        .font_family
        .as_deref()
        .and_then(|fam| families.iter().position(|f| f.as_deref() == Some(fam)))
        .unwrap_or(0);
    family_drop.set_selected(selected as u32);
    family_drop.set_enable_search(true);

    let initial_size = current.font_size.unwrap_or(default_size).clamp(4.0, 96.0);
    let adj = gtk::Adjustment::new(initial_size as f64, 4.0, 96.0, 1.0, 4.0, 0.0);
    let size_spin = gtk::SpinButton::new(Some(&adj), 1.0, 0);
    crate::ui::popover_pos::keep_text_menu_clicks(&size_spin);
    size_spin.set_numeric(true);
    size_spin.set_value(initial_size as f64);
    size_spin.set_width_chars(6);

    FontWidgets {
        family_drop,
        size_spin,
        families,
    }
}

/// Preferred installed developer-font families, in display order.
/// Matching is by lowercase prefix, so foundry variants ("Fira Code Retina",
/// "Iosevka Term", "JetBrains Mono NL", "Cascadia Code PL") are kept.
const CURATED_DEV_FONTS: &[&str] = &[
    // Mainstream coding fonts.
    "JetBrains Mono",
    "Fira Code",
    "Cascadia Code",
    "Cascadia Mono",
    "Maple Mono",
    "Monaspace",
    "Geist Mono",
    "Commit Mono",
    "Source Code Pro",
    "Hack",
    "IBM Plex Mono",
    "Iosevka",
    "Intel One Mono",
    "0xProto",
    "Recursive Mono",
    "Inconsolata",
    "Roboto Mono",
    "Ubuntu Mono",
    "Red Hat Mono",
    "Victor Mono",
    "Fantasque Sans Mono",
    "Hasklig",
    "Mononoki",
    "Hermit",
    "Martian Mono",
    "Spline Sans Mono",
    "Overpass Mono",
    "B612 Mono",
    "Azeret Mono",
    "Anonymous Pro",
    "Space Mono",
    "Go Mono",
    "Departure Mono",
    "Sometype Mono",
    // CJK / Korean developer fonts (OFL) — useful for mixed Hangul + code.
    "Sarasa Mono",
    "Sarasa Term",
    "Sarasa Fixed",
    "D2Coding",
    "Nanum Gothic Coding",
    "NanumGothicCoding",
    // Common Linux defaults / fallbacks.
    "Noto Sans Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Cousine",
    "Fira Mono",
    "PT Mono",
];

/// Filter installed monospace families down to the curated developer fonts,
/// returned in [`CURATED_DEV_FONTS`] popularity order (variants grouped under
/// their base, in the alphabetical order `installed` already carries).
fn recommended_families(installed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for base in CURATED_DEV_FONTS {
        let base = base.to_lowercase();
        for fam in installed {
            let lower = fam.to_lowercase();
            let matches = lower == base || lower.starts_with(&format!("{base} "));
            if matches && !out.iter().any(|f| f == fam) {
                out.push(fam.clone());
            }
        }
    }
    out
}

/// System-installed monospace font families, de-duplicated and sorted
/// case-insensitively. Pulled from the widget's Pango context so it reflects
/// exactly what the terminal can render.
fn monospace_families(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
    let ctx = widget.pango_context();
    let mut names: Vec<String> = ctx
        .list_families()
        .into_iter()
        .filter(|f| f.is_monospace())
        .map(|f| f.name().to_string())
        .collect();
    names.sort_by_key(|s| s.to_lowercase());
    names.dedup();
    names
}

/// Serialize the current gtk::ColorDialogButton RGBA as `#rrggbb`.
/// The alpha channel is ignored because opacity has its own option.
fn color_button_hex(button: &gtk::ColorDialogButton) -> String {
    let rgba = button.rgba();
    let r = (rgba.red().clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.green().clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.blue().clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", r, g, b)
}

/// Widgets for focus border opacity (%). The slider and SpinButton share the
/// same [`gtk::Adjustment`], so dragging the slider updates the number and
/// direct numeric input moves the slider. Append `row` to the dialog body and
/// read `spin` from `collect_options` whenever either value changes.
struct FocusOpacityRow {
    row: gtk::Box,
    spin: gtk::SpinButton,
}

fn build_focus_opacity_row(initial: u8) -> FocusOpacityRow {
    let initial = Options::clamp_focus_border_opacity(initial);
    let adj = gtk::Adjustment::new(
        initial as f64,
        FOCUS_BORDER_OPACITY_MIN as f64,
        FOCUS_BORDER_OPACITY_MAX as f64,
        1.0,
        10.0,
        0.0,
    );

    let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(&adj));
    scale.set_hexpand(true);
    scale.set_draw_value(false);
    scale.set_round_digits(0);
    // Small markers at 0 / 50 / 100 so the user can gauge position quickly.
    scale.add_mark(0.0, gtk::PositionType::Bottom, None);
    scale.add_mark(50.0, gtk::PositionType::Bottom, None);
    scale.add_mark(
        FOCUS_BORDER_OPACITY_MAX as f64,
        gtk::PositionType::Bottom,
        None,
    );

    let spin = gtk::SpinButton::new(Some(&adj), 1.0, 0);
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_numeric(true);
    spin.set_snap_to_ticks(true);
    spin.set_value(initial as f64);
    spin.set_width_chars(4);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_hexpand(true);
    row.append(&scale);
    row.append(&spin);

    FocusOpacityRow { row, spin }
}

fn build_persist_check(initial: bool) -> gtk::CheckButton {
    let check = gtk::CheckButton::new();
    check.set_active(initial);
    check
}

fn build_agent_idle_timeout_spin(initial: u32) -> gtk::SpinButton {
    use flowmux_config::options::{AGENT_IDLE_TIMEOUT_MINUTES_MAX, AGENT_IDLE_TIMEOUT_MINUTES_MIN};
    let spin = gtk::SpinButton::with_range(
        f64::from(AGENT_IDLE_TIMEOUT_MINUTES_MIN),
        f64::from(AGENT_IDLE_TIMEOUT_MINUTES_MAX),
        1.0,
    );
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_numeric(true);
    spin.set_snap_to_ticks(true);
    spin.set_value(f64::from(Options::clamp_agent_idle_timeout_minutes(
        initial,
    )));
    spin.set_halign(gtk::Align::End);
    spin.set_widget_name("flowmux-agent-idle-timeout");
    // Providers do not yet support verified cooperative idle shutdown.
    spin.set_sensitive(false);
    spin.set_tooltip_text(Some(
        "Automatic cleanup is not available for current agents. Background agents keep running until you end them from Agents.",
    ));
    spin
}

/// Scrollback capacity for terminal tabs created after the option is saved.
fn build_scrollback_lines_spin(initial: u32) -> gtk::SpinButton {
    let initial = Options::clamp_scrollback_lines(initial);
    let adjustment = gtk::Adjustment::new(
        initial as f64,
        SCROLLBACK_LINES_MIN as f64,
        SCROLLBACK_LINES_MAX as f64,
        1_000.0,
        10_000.0,
        0.0,
    );
    let spin = gtk::SpinButton::new(Some(&adjustment), 1_000.0, 0);
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_numeric(true);
    spin.set_snap_to_ticks(true);
    spin.set_halign(gtk::Align::End);
    spin.set_tooltip_text(Some("Applies to new terminal tabs only"));
    spin
}

fn build_wheel_scroll_spin(initial: f64) -> gtk::SpinButton {
    use flowmux_config::options::{TERMINAL_WHEEL_SCROLL_MAX, TERMINAL_WHEEL_SCROLL_MIN};
    let spin =
        gtk::SpinButton::with_range(TERMINAL_WHEEL_SCROLL_MIN, TERMINAL_WHEEL_SCROLL_MAX, 0.25);
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_digits(2);
    spin.set_numeric(true);
    spin.set_value(Options::clamp_terminal_wheel_scroll_multiplier(initial));
    spin.set_halign(gtk::Align::End);
    spin.set_widget_name("flowmux-terminal-wheel-speed");
    spin.set_tooltip_text(Some("1× keeps the default speed. Applies immediately to terminal mouse wheels, including terminal apps. Trackpad scrolling is unchanged."));
    spin
}

fn build_terminal_minimap_width_spin(initial: u16) -> gtk::SpinButton {
    let initial = Options::clamp_terminal_minimap_width(initial);
    let adjustment = gtk::Adjustment::new(
        f64::from(initial),
        f64::from(TERMINAL_MINIMAP_WIDTH_MIN),
        f64::from(TERMINAL_MINIMAP_WIDTH_MAX),
        1.0,
        4.0,
        0.0,
    );
    let spin = gtk::SpinButton::new(Some(&adjustment), 1.0, 0);
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_numeric(true);
    spin.set_snap_to_ticks(true);
    spin.set_halign(gtk::Align::End);
    spin.set_width_chars(3);
    spin
}

fn build_terminal_minimap_opacity_spin(initial: u8) -> gtk::SpinButton {
    let initial = Options::clamp_terminal_minimap_opacity(initial);
    let adjustment = gtk::Adjustment::new(
        f64::from(initial),
        f64::from(TERMINAL_MINIMAP_OPACITY_MIN),
        f64::from(TERMINAL_MINIMAP_OPACITY_MAX),
        1.0,
        10.0,
        0.0,
    );
    let spin = gtk::SpinButton::new(Some(&adjustment), 1.0, 0);
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_numeric(true);
    spin.set_snap_to_ticks(true);
    spin.set_halign(gtk::Align::End);
    spin.set_width_chars(3);
    spin
}

fn build_default_shell_entry(initial: Option<&str>) -> gtk::Entry {
    let entry = gtk::Entry::new();
    crate::ui::popover_pos::keep_text_menu_clicks(&entry);
    entry.set_text(initial.unwrap_or_default());
    entry.set_placeholder_text(Some("Use $SHELL"));
    entry.set_tooltip_text(Some("Applies to newly created terminal tabs."));
    entry
}

/// Right-aligned on/off control shared by boolean options.
fn build_toggle_switch(initial: bool) -> gtk::Switch {
    let toggle = gtk::Switch::new();
    toggle.set_active(initial);
    // The switch sits in a hexpand row; keep it natural-sized and right-aligned
    // so it lines up with the other right-hand value widgets.
    toggle.set_halign(gtk::Align::End);
    toggle.set_valign(gtk::Align::Center);
    toggle
}

/// SpinButton for the cursor blink half-period in milliseconds, clamped to
/// `[CURSOR_BLINK_INTERVAL_MIN, CURSOR_BLINK_INTERVAL_MAX]`.
fn build_blink_interval_spin(initial: u32) -> gtk::SpinButton {
    let initial = Options::clamp_cursor_blink_interval(initial);
    let adj = gtk::Adjustment::new(
        initial as f64,
        CURSOR_BLINK_INTERVAL_MIN as f64,
        CURSOR_BLINK_INTERVAL_MAX as f64,
        10.0,
        50.0,
        0.0,
    );
    let spin = gtk::SpinButton::new(Some(&adj), 1.0, 0);
    crate::ui::popover_pos::keep_text_menu_clicks(&spin);
    spin.set_numeric(true);
    spin.set_halign(gtk::Align::End);
    spin
}

/// Parse `#rrggbb` or another hex form as GdkRGBA and seed the
/// ColorDialogButton. Fall back to the default pale yellow on parse failure.
fn build_focus_color_button(initial_hex: &str) -> gtk::ColorDialogButton {
    let dialog = gtk::ColorDialog::new();
    dialog.set_with_alpha(false);
    let button = gtk::ColorDialogButton::new(Some(dialog));
    let parsed = gtk::gdk::RGBA::parse(initial_hex)
        .ok()
        .or_else(|| gtk::gdk::RGBA::parse("#fff4b3").ok())
        .expect("default focus color must be a valid RGBA literal");
    button.set_rgba(&parsed);
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widget_tree(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut widgets = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.extend(widget_tree(&widget));
        }
        widgets
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn dialog_applies_changes_immediately_and_has_close_only() {
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.OptionsImmediateApply")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let parent = adw::ApplicationWindow::builder().application(&app).build();
        let applied = Rc::new(RefCell::new(Vec::new()));
        let applied_from_dialog = applied.clone();
        let dialog = build_dialog(
            &parent,
            &Options::default().with_engine(BrowserEngine::Firefox),
            "monospace".into(),
            12.0,
            move |opts| applied_from_dialog.borrow_mut().push(opts),
            InstallOrigin::Source,
            BannerState::Hidden,
            |_| false,
            |_| false,
            std::future::ready(Vec::new()),
        );
        // The dialog lists the chat agents from a local future. A later test can run on
        // another thread and must not find it still pending.
        let context = gtk::glib::MainContext::default();
        while context.iteration(false) {}
        let widgets = widget_tree(dialog.upcast_ref());
        let browser_label = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Label>().ok())
            .find(|label| label.text() == "Browser web view")
            .unwrap();
        let browser_value = browser_label
            .parent()
            .and_then(|row| row.last_child())
            .and_then(|widget| widget.downcast::<gtk::Label>().ok())
            .expect("browser engine must be a fixed label, not a selector");
        assert_eq!(browser_value.text(), "WebKit");
        let button_labels: Vec<String> = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Button>().ok())
            .filter_map(|button| button.label().map(|label| label.to_string()))
            .collect();
        assert!(button_labels.iter().any(|label| label == "Close"));
        assert!(!button_labels.iter().any(|label| label == "OK"));
        assert!(!button_labels.iter().any(|label| label == "Cancel"));

        let version_row = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<adw::ActionRow>().ok())
            .find(|row| row.title() == "Running version")
            .unwrap();
        assert_eq!(
            version_row.subtitle().as_deref(),
            Some(concat!("v", env!("CARGO_PKG_VERSION")))
        );

        let font_label = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Label>().ok())
            .find(|label| label.text() == "Font size (pt)")
            .unwrap();
        let font_size = font_label
            .parent()
            .and_then(|row| row.last_child())
            .and_then(|widget| widget.downcast::<gtk::SpinButton>().ok())
            .unwrap();
        let calls_before = applied.borrow().len();
        font_size.set_value(14.0);
        assert_eq!(applied.borrow().len(), calls_before + 1);
        assert_eq!(applied.borrow().last().unwrap().font_size, Some(14.0));
        assert_eq!(
            applied.borrow().last().unwrap().default_browser_engine,
            BrowserEngine::Firefox,
            "editing options must preserve the legacy browser profile"
        );

        let minimap_label = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Label>().ok())
            .find(|label| label.text() == "Editor minimap")
            .unwrap();
        let minimap = minimap_label
            .parent()
            .and_then(|row| row.last_child())
            .and_then(|widget| widget.downcast::<gtk::Switch>().ok())
            .unwrap();
        assert!(minimap.is_active());
        let calls_before = applied.borrow().len();
        minimap.set_active(false);
        assert_eq!(applied.borrow().len(), calls_before + 1);
        assert!(!applied.borrow().last().unwrap().editor_minimap_enabled);

        let timeout = widgets
            .iter()
            .find(|widget| widget.widget_name() == "flowmux-agent-idle-timeout")
            .unwrap()
            .clone()
            .downcast::<gtk::SpinButton>()
            .unwrap();
        assert_eq!(timeout.value_as_int(), 30);
        assert!(!timeout.is_sensitive());
        assert!(widgets.iter().any(|widget| widget
            .clone()
            .downcast::<gtk::Label>()
            .is_ok_and(|label| label.text() == "Background agent idle timeout (not active)")));
        let calls_before = applied.borrow().len();
        timeout.set_value(45.0);
        assert_eq!(applied.borrow().len(), calls_before + 1);
        assert_eq!(
            applied.borrow().last().unwrap().agent_idle_timeout_minutes,
            45
        );
    }

    /// The experimental option warns, lists the available agents and the saved ones, and
    /// saves which of them it covers.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn experimental_auto_allow_lists_agents_and_saves_the_checked_ones() {
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.OptionsAutoAllow")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let parent = adw::ApplicationWindow::builder().application(&app).build();
        let applied = Rc::new(RefCell::new(Vec::<Options>::new()));
        let current = Options {
            chat_auto_allow: true,
            chat_auto_allow_agents: vec!["Gemini".into()],
            ..Options::default()
        };
        let dialog = build_dialog(
            &parent,
            &current,
            "monospace".into(),
            12.0,
            {
                let applied = applied.clone();
                move |opts| applied.borrow_mut().push(opts)
            },
            InstallOrigin::Source,
            BannerState::Hidden,
            |_| false,
            |_| false,
            std::future::ready(vec!["Codex".to_owned(), "Claude".to_owned()]),
        );
        let context = gtk::glib::MainContext::default();
        while context.iteration(false) {}
        let widgets = widget_tree(dialog.upcast_ref());
        assert!(widgets.iter().any(|widget| {
            widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                label.text() == "Allow All Agent Permission Request (Chat mode)"
            })
        }));
        assert!(widgets.iter().any(|widget| widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text().contains("entirely at your own risk"))));
        let switch = widgets
            .iter()
            .find(|widget| widget.widget_name() == "flowmux-chat-auto-allow")
            .and_then(|widget| widget.clone().downcast::<gtk::Switch>().ok())
            .unwrap();
        let agents = widgets
            .iter()
            .find(|widget| widget.widget_name() == "flowmux-chat-auto-allow-agents")
            .unwrap()
            .clone();
        let checks: Vec<_> = widget_tree(&agents)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::CheckButton>().ok())
            .collect();
        let shown: Vec<_> = checks
            .iter()
            .map(|check| (check.label().unwrap().to_string(), check.is_active()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Codex".to_owned(), false),
                ("Claude".to_owned(), false),
                ("Gemini (not available)".to_owned(), true),
            ]
        );
        checks[1].set_active(true);
        let last = applied.borrow().last().cloned().unwrap();
        assert!(last.chat_auto_allow);
        assert_eq!(last.chat_auto_allow_agents, ["Claude", "Gemini"]);
        switch.set_active(false);
        assert!(!agents.is_visible());
        let last = applied.borrow().last().cloned().unwrap();
        assert!(!last.chat_auto_allow);
        assert_eq!(last.chat_auto_allow_agents, ["Claude", "Gemini"]);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closing_dialog_releases_widget_graph() {
        let app = adw::Application::builder()
            .application_id("com.flowmux.App.UiTest.OptionsRelease")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let parent = adw::ApplicationWindow::builder().application(&app).build();
        let dialog = build_dialog(
            &parent,
            &Options::default(),
            "monospace".into(),
            12.0,
            |_| {},
            InstallOrigin::Source,
            BannerState::Hidden,
            |_| false,
            |_| false,
            std::future::ready(Vec::new()),
        );
        let widgets: Vec<_> = widget_tree(dialog.upcast_ref())
            .into_iter()
            .map(|widget| widget.downgrade())
            .collect();

        dialog.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(25)).await;
        dialog.close();
        drop(dialog);
        for _ in 0..40 {
            if widgets.iter().all(|widget| widget.upgrade().is_none()) {
                break;
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(25)).await;
        }

        assert!(
            widgets.iter().all(|widget| widget.upgrade().is_none()),
            "closed Options retained widgets: {:?}",
            widgets
                .iter()
                .filter_map(|widget| widget.upgrade())
                .map(|widget| (widget.type_().name(), widget.widget_name()))
                .collect::<Vec<_>>()
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn widget_action_finishes_before_deferred_dialog_work() {
        let ran = Rc::new(std::cell::Cell::new(false));
        let ran_later = ran.clone();
        defer_widget_action(move || ran_later.set(true));

        assert!(!ran.get());
        let context = gtk::glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        assert!(ran.get());
    }

    #[test]
    fn about_body_contains_requested_copy() {
        let body = about_body_with_version("9.8.7-6");
        assert!(body.contains("Flowmux - Agent Workflow Multiplexer Terminal"));
        assert!(!body.contains("cmux"));
        assert!(body.contains("Maintained by JSUYA (Junsu Choi)."));
        assert!(body.contains(
            "<a href=\"https://github.com/flowmux-ai/flowmux\">https://github.com/flowmux-ai/flowmux</a>"
        ));
        assert!(body.ends_with("Version: v9.8.7-6"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn dmg_update_tab_offers_install_and_asks_for_a_restart() {
        let available = update_tab_props(
            &BannerState::Available(Version(9, 8, 7)),
            InstallOrigin::MacosBundle,
        );
        assert_eq!(available.update_label.as_deref(), Some("Update to v9.8.7"));
        let done = update_tab_props(
            &BannerState::Done(Version(9, 8, 7)),
            InstallOrigin::MacosBundle,
        );
        assert!(done.status.contains("Restart Flowmux"));
        assert_eq!(done.update_version, None);
    }

    #[test]
    fn update_tab_offers_ignored_release_for_later_install() {
        let props = update_tab_props(
            &BannerState::Ignored(Version(0, 8, 0)),
            InstallOrigin::Source,
        );
        assert_eq!(props.update_version, Some(Version(0, 8, 0)));
        assert_eq!(props.update_label.as_deref(), Some("Update to v0.8.0"));
        assert!(props.check_sensitive);
    }

    #[test]
    fn packaged_update_tab_links_to_release_instead_of_installing() {
        let props = update_tab_props(
            &BannerState::Available(Version(0, 8, 0)),
            InstallOrigin::Deb,
        );
        assert_eq!(props.update_version, Some(Version(0, 8, 0)));
        assert_eq!(
            props.update_label.as_deref(),
            Some("Open release page (.deb)")
        );
    }

    #[test]
    fn update_tab_hides_install_action_when_current_or_running() {
        let current = update_tab_props(&BannerState::Current, InstallOrigin::Source);
        assert!(current.update_version.is_none());
        assert!(current.check_sensitive);

        let running = update_tab_props(
            &BannerState::Running(Stage::Installing, 64, Version(0, 8, 0)),
            InstallOrigin::Source,
        );
        assert!(running.update_version.is_none());
        assert!(!running.check_sensitive);
        assert!(running.status.contains("64%"), "{}", running.status);
    }

    #[test]
    fn ignored_release_can_start_from_the_update_tab() {
        use std::cell::Cell;

        let selected = Cell::new(None);
        let next = request_update(Version(0, 8, 0), &|version| {
            selected.set(Some(version));
            true
        });

        assert_eq!(selected.get(), Some(Version(0, 8, 0)));
        assert_eq!(
            next,
            Some(BannerState::Running(Stage::Fetching, 0, Version(0, 8, 0)))
        );
    }

    #[test]
    fn matching_refresh_starts_the_selected_update() {
        assert_eq!(
            preinstall_decision(Version(0, 8, 0), &BannerState::Available(Version(0, 8, 0))),
            PreinstallDecision::Start(Version(0, 8, 0))
        );
        assert_eq!(
            preinstall_decision(Version(0, 8, 0), &BannerState::Ignored(Version(0, 8, 0))),
            PreinstallDecision::Start(Version(0, 8, 0))
        );
    }

    #[test]
    fn newer_refresh_asks_before_changing_the_target() {
        assert_eq!(
            preinstall_decision(Version(0, 8, 0), &BannerState::Available(Version(0, 9, 0))),
            PreinstallDecision::ConfirmNewer {
                selected: Version(0, 8, 0),
                latest: Version(0, 9, 0),
            }
        );
    }

    #[test]
    fn missing_release_after_refresh_does_not_start_an_update() {
        assert_eq!(
            preinstall_decision(Version(0, 8, 0), &BannerState::Current),
            PreinstallDecision::Unavailable
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn persist_check_reflects_initial_value() {
        let check_on = build_persist_check(true);
        assert!(check_on.is_active());
        let check_off = build_persist_check(false);
        assert!(!check_off.is_active());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn collect_options_round_trips_persist_browser_session() {
        let zoom = ZoomPicker::new(117, 12.0);
        let engine = BrowserEngine::Firefox;
        let focus_color = build_focus_color_button("#abcdef");
        let opacity = build_focus_opacity_row(40);
        let persist_off = build_persist_check(false);
        let auto_resume_off = build_persist_check(false);
        let scrollback_on = build_persist_check(true);
        let scrollback_lines = build_scrollback_lines_spin(42_000);
        let terminal_minimap_on = build_toggle_switch(true);
        let terminal_minimap_width = build_terminal_minimap_width_spin(36);
        let terminal_minimap_opacity = build_terminal_minimap_opacity_spin(20);
        let default_shell = build_default_shell_entry(Some("/bin/dash"));
        // Two-entry font picker: index 0 = inherit, index 1 = a concrete family.
        let family_drop = gtk::DropDown::from_strings(&["System default", "Fira Code"]);
        let families = vec![None, Some("Fira Code".to_string())];
        let size_spin = gtk::SpinButton::new(
            Some(&gtk::Adjustment::new(12.0, 4.0, 96.0, 1.0, 4.0, 0.0)),
            1.0,
            0,
        );
        let kb = KeybindingOverrides::default();
        let notify_on = build_toggle_switch(true);
        let agent_bar_on = build_toggle_switch(true);
        let minimap_on = build_toggle_switch(true);
        let blink_on = build_toggle_switch(true);
        let blink_interval = build_blink_interval_spin(300);
        let current = Options {
            process_isolation: flowmux_config::options::ProcessIsolation::Off,
            child_oom_score_adj: 250,
            pane_memory_max: Some("64M".into()),
            ..Options::default()
        };
        let opts = collect_options(
            &current,
            &zoom,
            &engine,
            &focus_color,
            &build_toggle_switch(false),
            &opacity.spin,
            &persist_off,
            &auto_resume_off,
            &build_agent_idle_timeout_spin(45),
            &scrollback_on,
            &scrollback_lines,
            &build_wheel_scroll_spin(2.5),
            &terminal_minimap_on,
            &terminal_minimap_width,
            &terminal_minimap_opacity,
            &default_shell,
            &notify_on,
            &agent_bar_on,
            &build_toggle_switch(true),
            &Default::default(),
            &minimap_on,
            &blink_on,
            &blink_interval,
            &family_drop,
            &size_spin,
            &families,
            12.0,
            AgentNotificationTarget::Both,
            Default::default(),
            &kb,
            &crate::ui::theme_tab::ThemeSelection::default(),
        );
        assert_eq!(opts.terminal_wheel_scroll_multiplier, 2.5);
        assert!(opts.agent_bar_mode);
        assert!(opts.usage_bar_enabled);
        assert!(opts.editor_minimap_enabled);
        assert!(opts.cursor_blink);
        assert_eq!(opts.cursor_blink_interval_ms, 300);
        assert_eq!(
            opts.agent_notification_target,
            AgentNotificationTarget::Both
        );
        assert_eq!(opts.process_isolation, current.process_isolation);
        assert_eq!(opts.child_oom_score_adj, 250);
        assert_eq!(opts.pane_memory_max.as_deref(), Some("64M"));
        assert_eq!(opts.zoom_percent, 117);
        assert_eq!(opts.default_browser_engine, BrowserEngine::Firefox);
        assert_eq!(opts.focus_border_opacity, 40);
        assert!(!opts.persist_browser_session);
        assert!(!opts.auto_resume_agent_sessions);
        assert_eq!(opts.agent_idle_timeout_minutes, 45);
        assert!(opts.restore_terminal_scrollback);
        assert_eq!(opts.scrollback_lines, Some(42_000));
        assert!(opts.terminal_minimap_enabled);
        assert_eq!(opts.terminal_minimap_width, 36);
        assert_eq!(opts.terminal_minimap_opacity, 20);
        assert_eq!(opts.default_shell.as_deref(), Some("/bin/dash"));
        // Index 0 selected + size left at the theme default → font inherits.
        assert_eq!(opts.font_family, None);
        assert_eq!(opts.font_size, None);

        // Pick the concrete family and bump the size → both pin to overrides.
        family_drop.set_selected(1);
        size_spin.set_value(15.0);
        let persist_on = build_persist_check(true);
        let auto_resume_on = build_persist_check(true);
        let scrollback_off = build_persist_check(false);
        let terminal_minimap_off = build_toggle_switch(false);
        terminal_minimap_width.set_value(48.0);
        terminal_minimap_opacity.set_value(65.0);
        let notify_off = build_toggle_switch(false);
        let agent_bar_off = build_toggle_switch(false);
        let minimap_off = build_toggle_switch(false);
        let blink_off = build_toggle_switch(false);
        let blink_interval = build_blink_interval_spin(800);
        zoom.drop
            .set_selected((zoom.values.borrow().len() - 1) as u32);
        default_shell.set_text("  ");
        let current = Options {
            process_isolation: flowmux_config::options::ProcessIsolation::Off,
            child_oom_score_adj: 250,
            pane_memory_max: Some("64M".into()),
            ..Options::default()
        };
        let opts = collect_options(
            &current,
            &zoom,
            &engine,
            &focus_color,
            &build_toggle_switch(false),
            &opacity.spin,
            &persist_on,
            &auto_resume_on,
            &build_agent_idle_timeout_spin(10),
            &scrollback_off,
            &scrollback_lines,
            &build_wheel_scroll_spin(2.5),
            &terminal_minimap_off,
            &terminal_minimap_width,
            &terminal_minimap_opacity,
            &default_shell,
            &notify_off,
            &agent_bar_off,
            &build_toggle_switch(false),
            &Default::default(),
            &minimap_off,
            &blink_off,
            &blink_interval,
            &family_drop,
            &size_spin,
            &families,
            12.0,
            AgentNotificationTarget::Workspace,
            Default::default(),
            &kb,
            &crate::ui::theme_tab::ThemeSelection::default(),
        );
        assert!(!opts.cursor_blink);
        assert_eq!(opts.cursor_blink_interval_ms, 800);
        assert_eq!(
            opts.agent_notification_target,
            AgentNotificationTarget::Workspace
        );
        assert!(opts.persist_browser_session);
        assert!(opts.auto_resume_agent_sessions);
        assert_eq!(opts.agent_idle_timeout_minutes, 10);
        assert!(!opts.restore_terminal_scrollback);
        assert!(!opts.terminal_minimap_enabled);
        assert_eq!(opts.terminal_minimap_width, 48);
        assert_eq!(opts.terminal_minimap_opacity, 65);
        assert!(!opts.system_notifications_enabled);
        assert!(!opts.agent_bar_mode);
        assert!(!opts.usage_bar_enabled);
        assert!(!opts.editor_minimap_enabled);
        assert_eq!(opts.process_isolation, current.process_isolation);
        assert_eq!(opts.child_oom_score_adj, 250);
        assert_eq!(opts.pane_memory_max.as_deref(), Some("64M"));
        assert_eq!(opts.zoom_percent, 200);
        assert_eq!(opts.default_shell, None);
        assert_eq!(opts.font_family, Some("Fira Code".to_string()));
        assert_eq!(opts.font_size, Some(15.0));
    }

    #[test]
    fn recommended_families_filters_and_orders_by_popularity() {
        // Mixed list as fontconfig would report it (alphabetical), with junk
        // faces that must be dropped and a couple of curated variants.
        let installed = vec![
            "DejaVu Sans Mono".to_string(),
            "Fira Code Retina".to_string(),
            "JetBrains Mono".to_string(),
            "Liberation Mono".to_string(),
            "Monospace".to_string(),
            "Nimbus Mono PS".to_string(),
            "Noto Color Emoji".to_string(),
        ];
        let got = recommended_families(&installed);
        // Junk (generic alias, PostScript clone, emoji) is gone; curated fonts
        // come back in CURATED_DEV_FONTS popularity order, not alphabetical.
        assert_eq!(
            got,
            vec![
                "JetBrains Mono".to_string(),
                "Fira Code Retina".to_string(),
                "DejaVu Sans Mono".to_string(),
                "Liberation Mono".to_string(),
            ]
        );
    }

    #[test]
    fn recommended_families_dedupes_and_skips_unknown() {
        let installed = vec!["Comic Sans MS".to_string(), "Hack".to_string()];
        assert_eq!(recommended_families(&installed), vec!["Hack".to_string()]);
    }

    #[test]
    fn whole_point_zoom_values_match_the_fractional_vte_fix() {
        assert_eq!(
            valid_zoom_percentages(12.0),
            vec![
                50, 58, 67, 75, 83, 92, 100, 108, 117, 125, 133, 142, 150, 158, 167, 175, 183, 192,
                200,
            ]
        );
        assert_eq!(
            crate::theme::terminal_zoom_points(12.0, 85),
            crate::theme::terminal_zoom_points(12.0, 83)
        );

        for font_size in 4..=96 {
            let font_size = font_size as f64;
            let rendered: Vec<i32> = valid_zoom_percentages(font_size)
                .into_iter()
                .map(|percent| crate::theme::terminal_zoom_points(font_size, percent) as i32)
                .collect();
            let mut all_rendered: Vec<i32> = (ZOOM_MIN..=ZOOM_MAX)
                .map(|percent| crate::theme::terminal_zoom_points(font_size, percent) as i32)
                .collect();
            all_rendered.dedup();
            assert_eq!(rendered, all_rendered, "font size {font_size}");
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn zoom_picker_preserves_applied_percentage_when_rounding_fonts() {
        let picker = ZoomPicker::new(85, 12.0);
        assert_eq!(picker.selected(), 85);
        assert_eq!(picker.values.borrow().first(), Some(&50));
        assert_eq!(picker.values.borrow().last(), Some(&200));
        assert_eq!(picker.drop.model().map(|model| model.n_items()), Some(20));

        picker.rebuild(14.0);
        assert_eq!(picker.selected(), 85);
        assert!(picker.values.borrow().contains(&100));
        assert!(picker
            .values
            .borrow()
            .iter()
            .all(|value| (50..=200).contains(value)));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn focus_opacity_row_widgets_share_adjustment_and_clamp_initial() {
        // Out-of-range initial values clamp the spin button to 100.
        let widgets = build_focus_opacity_row(250);
        assert_eq!(widgets.spin.value_as_int(), 100);

        // Changing the spin value updates the scale through the shared adjustment.
        widgets.spin.set_value(42.0);
        let scale = widgets
            .row
            .first_child()
            .and_then(|w| w.downcast::<gtk::Scale>().ok())
            .expect("first child should be the Scale");
        assert!((scale.value() - 42.0).abs() < f64::EPSILON);

        // Changing the scale value updates the spin button as well.
        scale.set_value(7.0);
        assert_eq!(widgets.spin.value_as_int(), 7);
    }
}
