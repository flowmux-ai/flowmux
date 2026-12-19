// SPDX-License-Identifier: GPL-3.0-or-later
//! VTE-backed terminal pane.
//!
//! Spawns the user's shell in a PTY. `flowmuxctl pty-tee` forwards OSC
//! notifications and hidden-tab output events; VTE renders the terminal and
//! reports focus, title, directory, and child-exit changes.

use crate::ui::pane_terminal::{ChildExit, ChildSpawned, PaneCallbacks};
use crate::ui::terminal_minimap::TerminalMinimap;
use crate::ui::terminal_scrollback::{
    normalize_plain_text_snapshot, replay_bytes, snapshot_from_vte_html, terminal_cell_width,
};
use flowmux_core::{PaneId, SurfaceId, TerminalScrollback};
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vte::prelude::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnPolicy {
    pub oom_score_adj: Option<i32>,
}

thread_local! {
    static SPAWN_POLICY: Cell<SpawnPolicy> = Cell::new(SpawnPolicy::default());
    #[cfg(test)]
    static TEST_BYPASS_PTY_TEE: Cell<bool> = const { Cell::new(false) };
}

pub fn set_spawn_policy(policy: SpawnPolicy) {
    SPAWN_POLICY.set(policy);
}
pub fn spawn_policy() -> SpawnPolicy {
    SPAWN_POLICY.get()
}

#[cfg(all(test, not(target_os = "macos")))]
pub(crate) fn bypass_pty_tee_for_test() -> impl Drop {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_BYPASS_PTY_TEE.set(self.0);
        }
    }
    Restore(TEST_BYPASS_PTY_TEE.replace(true))
}

#[derive(Clone)]
pub struct GhosttyPane {
    id: Rc<Cell<PaneId>>,
    closing: Rc<Cell<bool>>,
    /// SSH terminals must never expose their paths as local filesystem paths.
    pub is_ssh: bool,
    /// The VTE widget itself. Sits inside `container` and owns every
    /// event controller, IM context, focus, and PTY child. Theme and
    /// font calls target this widget directly.
    pub widget: vte::Terminal,
    /// Root container exposed to the pane tree. A `gtk::Overlay` whose
    /// main child is `widget` (so the VTE keeps its natural-size
    /// propagation) plus a scrollbar or minimap on the right edge. The
    /// minimap reserves an equal VTE end margin so it never covers text.
    /// Avoid a wrapping `gtk::Box`: it breaks Paned minimum-size propagation
    /// and clips terminal applications in nested splits.
    pub container: gtk::Overlay,
    search_revealer: gtk::Revealer,
    search_entry: gtk::SearchEntry,
    /// PID of the spawned shell.
    pub pid: Rc<Cell<Option<i32>>>,
    pub program_status_generation: uuid::Uuid,
    pub(crate) agent_connection: Rc<RefCell<Option<super::agent_connection::AgentConnection>>>,
    /// Last cwd returned by [`Self::poll_cwd_if_changed`], so the poller only
    /// reports real changes.
    last_polled_cwd: Rc<RefCell<Option<PathBuf>>>,
    /// Set by VTE's `contents-changed` signal. Periodic persistence consumes
    /// the flag so unchanged terminal buffers are not extracted every cycle.
    scrollback_dirty: Rc<Cell<bool>>,
    terminal_scrollbar: gtk::Scrollbar,
    terminal_scrollbar_enabled: Rc<Cell<bool>>,
    terminal_alternate_screen: Rc<Cell<bool>>,
    terminal_minimap: TerminalMinimap,
    wheel_scroll_multiplier: Rc<Cell<f64>>,
    fork_menu: Rc<RefCell<std::rc::Weak<ForkMenu>>>,
    /// Last non-empty text selection VTE reported. Agent TUIs (Claude Code,
    /// Codex) repaint constantly; VTE clears the drag-selection on the next
    /// output frame (`deselect_all` in `process_incoming`), so by the time the
    /// user hits Copy `has_selection()` is already false and the live copy is a
    /// no-op. We snapshot bounded selected text on `selection-changed` and copy
    /// from this cache when the live selection is gone. Cleared on the next
    /// primary-button press so a fresh click starts clean.
    last_selection: Rc<RefCell<Option<String>>>,
    /// Owns the forked child + PTY master. Kept alive for the pane's lifetime so
    /// the shell survives; pane close starts bounded off-thread group reaping.
    /// VTE renders/IOs a dup of the same master.
    _pty: Rc<RefCell<Option<flowmux_terminal::pty::Pty>>>,
}

fn idle_shell_prompt(tail: &str, column: i64, history: &str) -> bool {
    let line = tail.trim_end_matches('\n');
    let prompt = line.trim_end();
    line.ends_with(' ')
        && prompt.ends_with(['$', '#', '%', '❯'])
        && !prompt.contains(char::is_whitespace)
        && line.chars().map(terminal_cell_width).sum::<usize>() == column as usize
        && (history.lines().any(|previous| previous.starts_with(line))
            || prompt
                .split_once('@')
                .is_some_and(|(_, host)| host.contains(':')))
}

struct ForkMenu {
    button: glib::WeakRef<gtk::Button>,
    source: std::cell::OnceCell<flowmux_core::session_flow::SessionKey>,
}

impl ForkMenu {
    fn update(&self, eligible: Option<&flowmux_core::session_flow::SessionKey>) {
        let Some(button) = self.button.upgrade() else {
            return;
        };
        // Once offered, this menu stays tied to that conversation until dismissed.
        let enabled = eligible.is_some_and(|key| self.source.get_or_init(|| key.clone()) == key);
        button.set_sensitive(enabled);
        button.set_tooltip_text(Some(if enabled {
            "Fork the conversation in a right split, using the same project files"
        } else {
            "Requires an idle session, a native session ID, and a supported fork command"
        }));
    }
}

/// Shift+Enter input sequence: VTE-era agent TUIs treat ESC+CR as "insert a
/// literal newline" at the prompt without submitting.
const INSERT_NEWLINE_BYTES: &[u8] = b"\x1b\r";

const AGENT_CONTENT_REFRESH_INTERVAL: Duration = Duration::from_millis(100);
const AGENT_STATUS_TEXT_ROWS: i64 = 80;
const TERMINAL_SELECTION_CACHE_MAX_BYTES: usize = 256 * 1024;

thread_local! {
    // GTK focus signals run synchronously on this thread. An IME commit is
    // not a pane switch and must not refresh the workspace side panels.
    static PREEDIT_FOCUS_CYCLE: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
struct AgentContentRefreshThrottle {
    callback_pending: Cell<bool>,
    next_allowed: Cell<Option<Instant>>,
}

/// Full-screen Agent TUIs can repaint on every frame. Dispatch the first
/// refresh immediately, then keep at most one trailing refresh queued during a
/// sustained burst so extracting and scanning the VTE screen stays bounded.
fn schedule_agent_content_refresh(
    throttle: Rc<AgentContentRefreshThrottle>,
    refresh: Rc<RefCell<dyn FnMut(SurfaceId)>>,
    surface: SurfaceId,
) {
    schedule_agent_content_refresh_with_interval(
        throttle,
        refresh,
        surface,
        AGENT_CONTENT_REFRESH_INTERVAL,
    );
}

fn schedule_agent_content_refresh_with_interval(
    throttle: Rc<AgentContentRefreshThrottle>,
    refresh: Rc<RefCell<dyn FnMut(SurfaceId)>>,
    surface: SurfaceId,
    interval: Duration,
) {
    if throttle.callback_pending.replace(true) {
        return;
    }
    let delay = throttle
        .next_allowed
        .get()
        .and_then(|deadline| deadline.checked_duration_since(Instant::now()))
        .filter(|delay| !delay.is_zero());
    let run = move || {
        throttle.callback_pending.set(false);
        throttle.next_allowed.set(Some(Instant::now() + interval));
        (refresh.borrow_mut())(surface);
    };
    if let Some(delay) = delay {
        glib::timeout_add_local_once(delay, run);
    } else {
        glib::idle_add_local_once(run);
    }
}

fn cacheable_terminal_selection(text: &str) -> Option<String> {
    (!text.is_empty() && text.len() <= TERMINAL_SELECTION_CACHE_MAX_BYTES).then(|| text.to_string())
}

const SEARCH_REGEX_COMPILE_FLAGS: u32 = 0x0000_0400 | 0x0008_0000 | 0x4000_0000;
const PCRE2_CASELESS: u32 = 0x0000_0008;

fn set_terminal_search(
    term: &vte::Terminal,
    pattern: &str,
    case_sensitive: bool,
    is_regex: bool,
) -> Result<(), glib::Error> {
    let pattern = if is_regex {
        pattern.to_string()
    } else {
        escape_pcre_literal(pattern)
    };
    let flags = SEARCH_REGEX_COMPILE_FLAGS | if case_sensitive { 0 } else { PCRE2_CASELESS };
    let regex = vte::Regex::for_search(&pattern, flags)?;
    term.search_set_regex(Some(&regex), 0);
    term.search_set_wrap_around(true);
    Ok(())
}

fn escape_pcre_literal(pattern: &str) -> String {
    let mut escaped = String::with_capacity(pattern.len());
    for ch in pattern.chars() {
        if matches!(
            ch,
            '\\' | '^' | '$' | '.' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

#[derive(Clone)]
struct TerminalSearchUi {
    term: glib::WeakRef<vte::Terminal>,
    entry: glib::WeakRef<gtk::SearchEntry>,
    case_toggle: glib::WeakRef<gtk::ToggleButton>,
    regex_toggle: glib::WeakRef<gtk::ToggleButton>,
    error_label: glib::WeakRef<gtk::Label>,
    revealer: glib::WeakRef<gtk::Revealer>,
}

impl TerminalSearchUi {
    fn update(&self) -> bool {
        let (Some(term), Some(entry), Some(case_toggle), Some(regex_toggle)) = (
            self.term.upgrade(),
            self.entry.upgrade(),
            self.case_toggle.upgrade(),
            self.regex_toggle.upgrade(),
        ) else {
            return false;
        };
        let pattern = entry.text();
        if pattern.is_empty() {
            term.search_set_regex(None, 0);
            self.clear_error();
            return false;
        }
        match set_terminal_search(
            &term,
            &pattern,
            case_toggle.is_active(),
            regex_toggle.is_active(),
        ) {
            Ok(()) => {
                self.clear_error();
                true
            }
            Err(error) => {
                term.search_set_regex(None, 0);
                if let Some(error_label) = self.error_label.upgrade() {
                    error_label.set_visible(true);
                    error_label.set_tooltip_text(Some(&error.to_string()));
                }
                false
            }
        }
    }

    fn next(&self) {
        if self.update() {
            if let Some(term) = self.term.upgrade() {
                term.search_find_next();
            }
        }
    }

    fn previous(&self) {
        if self.update() {
            if let Some(term) = self.term.upgrade() {
                term.search_find_previous();
            }
        }
    }

    fn close(&self) {
        let Some(term) = self.term.upgrade() else {
            return;
        };
        term.search_set_regex(None, 0);
        self.clear_error();
        if let Some(revealer) = self.revealer.upgrade() {
            revealer.set_reveal_child(false);
        }
        term.grab_focus();
    }

    fn clear_error(&self) {
        if let Some(error_label) = self.error_label.upgrade() {
            error_label.set_visible(false);
            error_label.set_tooltip_text(None);
        }
    }
}

fn build_terminal_search_overlay(term: &vte::Terminal) -> (gtk::Revealer, gtk::SearchEntry) {
    let entry = gtk::SearchEntry::builder()
        .placeholder_text("Find in terminal…")
        .hexpand(true)
        .build();
    crate::ui::popover_pos::keep_text_menu_clicks(&entry);
    entry.add_css_class("flowmux-terminal-search-entry");
    let case_toggle = gtk::ToggleButton::with_label("Aa");
    case_toggle.add_css_class("flat");
    case_toggle.set_tooltip_text(Some("Match case"));
    let regex_toggle = gtk::ToggleButton::with_label(".*");
    regex_toggle.add_css_class("flat");
    regex_toggle.set_tooltip_text(Some("Regular expression"));

    let previous = gtk::Button::builder()
        .icon_name("go-up-symbolic")
        .tooltip_text("Previous match (Shift+Enter)")
        .build();
    previous.add_css_class("flat");
    let next = gtk::Button::builder()
        .icon_name("go-down-symbolic")
        .tooltip_text("Next match (Enter)")
        .build();
    next.add_css_class("flat");
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Close search (Esc)")
        .build();
    close.add_css_class("flat");

    let error_label = gtk::Label::new(Some("Invalid regular expression"));
    error_label.add_css_class("error");
    error_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    error_label.set_max_width_chars(24);
    error_label.set_visible(false);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    row.add_css_class("toolbar");
    row.set_margin_top(6);
    row.set_margin_end(18);
    row.set_margin_start(6);
    row.set_margin_bottom(6);
    row.append(&entry);
    row.append(&error_label);
    row.append(&case_toggle);
    row.append(&regex_toggle);
    row.append(&previous);
    row.append(&next);
    row.append(&close);

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(120)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Start)
        .reveal_child(false)
        .child(&row)
        .build();
    // Push the rows, scrollbar and minimap below the bar instead of
    // covering the first rows or letting the minimap cover the bar's buttons.
    revealer.connect_reveal_child_notify(|revealer| {
        let height = match revealer.child() {
            Some(row) if revealer.reveals_child() => row.measure(gtk::Orientation::Vertical, -1).1,
            _ => 0,
        };
        let mut sibling = revealer.parent().and_then(|overlay| overlay.first_child());
        while let Some(widget) = sibling {
            if &widget != revealer.upcast_ref::<gtk::Widget>() {
                widget.set_margin_top(height);
            }
            sibling = widget.next_sibling();
        }
    });

    let ui = TerminalSearchUi {
        term: term.downgrade(),
        entry: entry.downgrade(),
        case_toggle: case_toggle.downgrade(),
        regex_toggle: regex_toggle.downgrade(),
        error_label: error_label.downgrade(),
        revealer: revealer.downgrade(),
    };

    entry.connect_search_changed({
        let ui = ui.clone();
        move |_| {
            ui.update();
        }
    });
    case_toggle.connect_toggled({
        let ui = ui.clone();
        move |_| {
            ui.update();
        }
    });
    regex_toggle.connect_toggled({
        let ui = ui.clone();
        move |_| {
            ui.update();
        }
    });
    entry.connect_activate({
        let ui = ui.clone();
        move |_| ui.next()
    });
    previous.connect_clicked({
        let ui = ui.clone();
        move |_| ui.previous()
    });
    next.connect_clicked({
        let ui = ui.clone();
        move |_| ui.next()
    });
    entry.connect_stop_search({
        let ui = ui.clone();
        move |_| ui.close()
    });
    close.connect_clicked({
        let ui = ui.clone();
        move |_| ui.close()
    });

    let close_ui = ui.clone();
    let key = gtk::EventControllerKey::new();
    key.connect_key_pressed(move |_, keyval, _keycode, state| {
        let is_enter = matches!(
            keyval,
            gtk::gdk::Key::Return | gtk::gdk::Key::ISO_Enter | gtk::gdk::Key::KP_Enter
        );
        if is_enter && state.contains(gtk::gdk::ModifierType::SHIFT_MASK) {
            ui.previous();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    entry.add_controller(key);

    // The entry handles its own Escape; this covers focus on the bar's buttons.
    let escape = gtk::EventControllerKey::new();
    escape.connect_key_pressed(move |_, keyval, _keycode, _state| {
        if keyval == gtk::gdk::Key::Escape {
            close_ui.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    row.add_controller(escape);

    (revealer, entry)
}

impl GhosttyPane {
    pub fn id(&self) -> PaneId {
        self.id.get()
    }

    pub fn set_pane_id(&self, id: PaneId) {
        self.id.set(id);
    }

    pub fn show_search(&self) {
        self.search_revealer.set_reveal_child(true);
        self.search_entry.grab_focus();
        self.search_entry.select_region(0, -1);
    }

    /// Enable/disable the VTE cursor blink. VTE drives the blink interval from
    /// the GTK `gtk-cursor-blink-time` setting, so `interval_ms` is advisory.
    pub fn set_cursor_blink(&self, enabled: bool, _interval_ms: u32) {
        self.widget.set_cursor_blink_mode(if enabled {
            vte::CursorBlinkMode::On
        } else {
            vte::CursorBlinkMode::Off
        });
    }

    pub fn set_minimap(&self, enabled: bool, width: u16, opacity: u8) {
        let width = flowmux_config::options::Options::clamp_terminal_minimap_width(width);
        self.terminal_minimap.set_width(width);
        self.terminal_minimap
            .set_opacity(flowmux_config::options::Options::clamp_terminal_minimap_opacity(opacity));
        // Keep PTY geometry independent of normal/alternate screen mode.
        // Switching screen modes must not resize the TUI.
        self.widget
            .set_margin_end(if enabled { i32::from(width) } else { 0 });
        self.terminal_minimap.set_enabled(enabled);
        self.terminal_scrollbar_enabled.set(!enabled);
        sync_terminal_scrollbar_visibility(
            &self.terminal_scrollbar,
            self.terminal_scrollbar_enabled.get(),
            self.terminal_alternate_screen.get(),
        );
    }

    pub fn set_alternate_screen(&self, active: bool) {
        self.terminal_alternate_screen.set(active);
        self.terminal_minimap.set_alternate_screen(active);
        sync_terminal_scrollbar_visibility(
            &self.terminal_scrollbar,
            self.terminal_scrollbar_enabled.get(),
            active,
        );
    }

    pub fn set_wheel_scroll_multiplier(&self, multiplier: f64) {
        self.wheel_scroll_multiplier.set(
            flowmux_config::options::Options::clamp_terminal_wheel_scroll_multiplier(multiplier),
        );
    }

    /// Feed raw bytes to the child PTY (snapping the view to the bottom first).
    pub fn write_input(&self, bytes: &[u8]) -> std::io::Result<()> {
        scroll_terminal_to_bottom(&self.widget);
        self.widget.feed_child(bytes);
        Ok(())
    }

    pub fn scroll_to_bottom(&self) {
        scroll_terminal_to_bottom(&self.widget);
    }

    /// Replay persisted terminal history into VTE's display only. Styled HTML
    /// snapshots are converted to SGR first; nothing is written into the child
    /// PTY, so old prompts and agent output cannot be executed.
    pub fn restore_scrollback(&self, snapshot: &TerminalScrollback) {
        match replay_bytes(snapshot) {
            Ok(Some(bytes)) => self.widget.feed(&bytes),
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "failed to replay styled terminal scrollback"),
        }
    }

    /// Display an app-generated message without writing it into the child PTY.
    pub fn show_message(&self, text: &str) {
        self.widget.feed(text.as_bytes());
    }

    /// The widget used for focus tracking / identity comparisons in the window
    /// controller. With VTE this is the terminal widget itself.
    #[cfg(all(test, not(target_os = "macos")))]
    pub fn render_area(&self) -> gtk::Widget {
        self.widget.clone().upcast::<gtk::Widget>()
    }

    /// Return the cwd only if it changed since the last poll.
    pub fn poll_cwd_if_changed(&self) -> Option<PathBuf> {
        let cur = self.current_dir();
        self.record_polled_cwd(cur)
    }

    pub fn record_polled_cwd(&self, cur: Option<PathBuf>) -> Option<PathBuf> {
        let mut last = self.last_polled_cwd.borrow_mut();
        if *last != cur {
            *last = cur.clone();
            cur
        } else {
            None
        }
    }

    /// Apply theme colors to the VTE widget. Palette indices beyond what VTE
    /// stores are ignored; VTE fills the rest with its own xterm defaults.
    pub fn apply_colors(
        &self,
        fg: flowmux_terminal::Rgb,
        bg: flowmux_terminal::Rgb,
        cursor: flowmux_terminal::Rgb,
        palette: &[flowmux_terminal::Rgb],
        selection_bg: Option<flowmux_terminal::Rgb>,
        selection_fg: Option<flowmux_terminal::Rgb>,
    ) {
        let fg_c = rgb_to_rgba(fg);
        let bg_c = rgb_to_rgba(bg);
        let pal: Vec<gtk::gdk::RGBA> = palette.iter().copied().map(rgb_to_rgba).collect();
        self.widget
            .set_colors(Some(&fg_c), Some(&bg_c), &pal.iter().collect::<Vec<_>>());
        self.widget.set_color_cursor(Some(&rgb_to_rgba(cursor)));
        self.widget
            .set_color_highlight(selection_bg.map(rgb_to_rgba).as_ref());
        self.widget
            .set_color_highlight_foreground(selection_fg.map(rgb_to_rgba).as_ref());
    }
    /// Best-effort local working directory; SSH terminals always return None.
    ///
    /// Preference order:
    ///   1. VTE's `current-directory-uri` (OSC 7) — set by zsh / bash
    ///      / fish when the shell announces its cwd. Always reflects
    ///      `cd` exactly.
    ///   2. Native process cwd — works without OSC 7 on Linux and macOS.
    pub fn current_dir(&self) -> Option<PathBuf> {
        if self.is_ssh {
            return None;
        }
        if let Some(path) = self.announced_current_dir() {
            return Some(path);
        }
        // A managed Agent tab runs only the relay, whose own directory says nothing.
        if let Some(connection) = self.agent_connection.borrow().as_ref() {
            if !connection.shell {
                return connection.project.clone();
            }
        }
        self.process_root().and_then(flowmux_procmon::process_cwd)
    }

    /// The process whose descendants are this terminal's programs: its own child, or
    /// its shell in the Agent Host.
    pub fn process_root(&self) -> Option<u32> {
        let hosted = self
            .agent_connection
            .borrow()
            .as_ref()
            .filter(|connection| connection.shell)
            .map(|connection| connection.host_pid.get());
        match hosted {
            Some(pid) => pid,
            None => self.pid.get().and_then(|pid| u32::try_from(pid).ok()),
        }
    }

    pub fn announced_current_dir(&self) -> Option<PathBuf> {
        if let Some(uri) = self.widget.current_directory_uri() {
            let s: String = uri.into();
            if !s.is_empty() {
                if let Some(p) = uri_to_path(&s) {
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn root_widget(&self) -> gtk::Widget {
        self.container.clone().upcast::<gtk::Widget>()
    }

    pub fn grab_focus(&self) {
        // VTE's IMContext does not exist until realize; hidden tabs must not take focus.
        if !self.widget.is_mapped() {
            return;
        }
        #[cfg(target_os = "macos")]
        focus_native_terminal(&self.widget);
        self.widget.grab_focus();
    }

    /// Replace the terminal font while keeping VTE's fractional scaling path
    /// disabled. Global zoom is already baked into `desc`.
    pub fn set_font(&self, desc: &gtk::pango::FontDescription) {
        self.widget.set_font_scale(1.0);
        self.widget.set_font(Some(desc));
    }

    /// Copy the current selection to the clipboard, returning `true` when text
    /// was actually placed there. Falls back to [`Self::last_selection`] when
    /// VTE has already dropped the live selection after an app repaint, so Copy
    /// still works inside agent TUIs that redraw between select and copy.
    pub fn copy_selection_to_clipboard(&self) -> bool {
        if self.widget.has_selection() {
            self.widget.copy_clipboard_format(vte::Format::Text);
            return true;
        }
        let cached = self.last_selection.borrow().clone();
        if let Some(text) = cached {
            if !text.is_empty() {
                self.widget.clipboard().set_text(&text);
                return true;
            }
        }
        false
    }

    pub fn paste_clipboard(&self) {
        scroll_terminal_to_bottom(&self.widget);
        self.widget.paste_clipboard();
    }
}

#[cfg(target_os = "macos")]
fn focus_native_terminal(widget: &vte::Terminal) {
    use glib::translate::ToGlibPtr;
    use objc2::ClassType;
    use objc2_app_kit::NSWindow;
    extern "C" {
        fn gdk_macos_surface_get_native_window(
            surface: *mut gtk::gdk::ffi::GdkSurface,
        ) -> *mut std::ffi::c_void;
    }
    if let Some(surface) = widget.native().and_then(|native| native.surface()) {
        let window = unsafe {
            gdk_macos_surface_get_native_window(surface.to_glib_none().0)
                .cast::<NSWindow>()
                .as_ref()
        };
        if let Some(window) = window {
            if let Some(view) = window.contentView() {
                // GTK focus alone leaves an embedded WKWebView as AppKit's responder.
                window.makeFirstResponder(Some(view.as_super()));
            }
        }
    }
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    // file:///foo/bar  → /foo/bar
    // file://host/foo  → /foo  (host is dropped; flowmux is local)
    let rest = uri.strip_prefix("file://")?;
    let path_only = match rest.find('/') {
        Some(idx) => &rest[idx..],
        None => rest,
    };
    Some(PathBuf::from(percent_decode(path_only)))
}

fn rgb_to_rgba(c: flowmux_terminal::Rgb) -> gtk::gdk::RGBA {
    gtk::gdk::RGBA::new(
        c.r as f32 / 255.0,
        c.g as f32 / 255.0,
        c.b as f32 / 255.0,
        1.0,
    )
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(a * 16 + b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Why a terminal could not be created, and whether the child process was
/// already forked when it happened. Callers that replay a one-shot startup
/// command on retry must not replay it once the child has run; a failure
/// before the fork leaves nothing behind and the command is still pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSpawnError {
    pub message: String,
    pub child_started: bool,
}

impl std::fmt::Display for TerminalSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TerminalSpawnError {}

impl From<TerminalSpawnError> for String {
    fn from(error: TerminalSpawnError) -> Self {
        error.message
    }
}

impl GhosttyPane {
    /// Build a fresh terminal widget and spawn `argv` in `cwd`. If
    /// `argv` is empty we fall back to the user's `$SHELL`.
    ///
    /// `extra_env` is added to the child's environment as `KEY=VALUE`
    /// pairs. flowmux uses this to inject `FLOWMUX_PANE_ID`, `FLOWMUX_SURFACE_ID`,
    /// `FLOWMUX_WORKSPACE_ID`, `FLOWMUX_SOCKET_PATH`, etc., so terminal-side
    /// agents (claude/codex/opencode) can discover their context without
    /// explicit flags. Build the vector with `flowmux_terminal::agent_pty_env`.
    pub fn spawn(
        id: PaneId,
        surface: SurfaceId,
        argv: Vec<String>,
        cwd: Option<std::path::PathBuf>,
        extra_env: Vec<(String, String)>,
        scrollback_lines: u32,
        callbacks: PaneCallbacks,
    ) -> Result<Self, TerminalSpawnError> {
        let is_ssh = last_env_value(&extra_env, "FLOWMUX_SSH_TERMINAL") == Some("1");
        let pane_id = Rc::new(Cell::new(id));
        let closing = Rc::new(Cell::new(false));
        let argv = if argv.is_empty() {
            default_shell_argv()
        } else {
            argv
        };
        let command = argv.first().cloned().unwrap_or_default();
        let last_selection: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let fork_menu = Rc::new(RefCell::new(std::rc::Weak::new()));
        let scrollback_dirty = Rc::new(Cell::new(false));
        let term = vte::Terminal::new();
        let wheel_scroll_multiplier = crate::ui::terminal_scroll::install(&term);
        term.set_hexpand(true);
        term.set_vexpand(true);
        term.set_scrollback_lines(i64::from(scrollback_lines));
        term.set_audible_bell(false);
        // VTE's word characters plus the separator in URL schemes and ports.
        term.set_word_char_exceptions(r"-#%&+,./:=?@\_~·");
        {
            let dirty = scrollback_dirty.clone();
            let refresh_throttle = Rc::new(AgentContentRefreshThrottle::default());
            let refresh = callbacks.on_terminal_contents_changed.clone();
            let throttle_for_content = refresh_throttle.clone();
            let refresh_for_content = refresh.clone();
            term.connect_contents_changed(move |_| {
                dirty.set(true);
                // PTY output notification can arrive before VTE parses it.
                // Hidden tabs also need this trailing, parsed-grid refresh.
                schedule_agent_content_refresh(
                    throttle_for_content.clone(),
                    refresh_for_content.clone(),
                    surface,
                );
            });
            term.connect_map(move |_| {
                schedule_agent_content_refresh(refresh_throttle.clone(), refresh.clone(), surface);
            });
        }
        // Snap to live output for keyboard and IM input, so typing after scrolling
        // back does not leave the echoed text off-screen.
        term.set_scroll_on_keystroke(true);

        // Keep the last completed selection for Copy when later output
        // overwrites the selected text and VTE clears the range. Oversized
        // selections are not duplicated into a long-lived fallback buffer.
        // Empty deselect notifications still leave the current cache alone; a
        // fresh primary press clears it (see install_url_link_handling).
        {
            let cache = last_selection.clone();
            term.connect_selection_changed(move |t| {
                if t.has_selection() {
                    if let Some(text) = t.text_selected(vte::Format::Text) {
                        *cache.borrow_mut() = cacheable_terminal_selection(&text);
                    }
                }
            });
        }

        // Overlay the scrollbar without changing VTE's minimum-size propagation.
        //
        // Some VTE builds (notably the 0.78 source build we use in the
        // 22.04 Flatpak path) hand back a fresh `gtk::Adjustment` from
        // the `vadjustment` property right after construction, before
        // the widget is realized. Binding the scrollbar to that
        // transient adjustment leaves the bar empty / invisible.
        // Instead, create our own `gtk::Adjustment`, push it into the
        // VTE via the `vadjustment` property, and hand the same
        // instance to the `gtk::Scrollbar`. The Adjustment outlives
        // both widgets and stays stable across realization, which is
        // what GTK 4.16+'s scrollbar drawing path needs to keep the
        // thumb visible.
        let scroll_adjustment = gtk::Adjustment::new(0.0, 0.0, 1.0, 1.0, 1.0, 1.0);
        term.set_property("vadjustment", &scroll_adjustment);
        let container = gtk::Overlay::new();
        container.set_hexpand(true);
        container.set_vexpand(true);
        container.set_child(Some(&term));
        let (search_revealer, search_entry) = build_terminal_search_overlay(&term);
        container.add_overlay(&search_revealer);
        container.set_measure_overlay(&search_revealer, false);
        let scrollbar = gtk::Scrollbar::new(gtk::Orientation::Vertical, Some(&scroll_adjustment));
        scrollbar.set_halign(gtk::Align::End);
        scrollbar.set_valign(gtk::Align::Fill);
        // Keep a real standalone scrollbar for the 22.04 path. Normal shells
        // show it only for scrollback; alternate-screen TUIs replace the minimap
        // with it even when VTE reports a one-page adjustment.
        scrollbar.set_visible(false);
        scrollbar.set_can_focus(false);
        scrollbar.set_width_request(12);
        container.add_overlay(&scrollbar);
        let terminal_scrollbar_enabled = Rc::new(Cell::new(true));
        let terminal_alternate_screen = Rc::new(Cell::new(false));
        install_terminal_scrollbar_adjustment_sync(
            &term,
            &scrollbar,
            terminal_scrollbar_enabled.clone(),
            terminal_alternate_screen.clone(),
        );
        let terminal_minimap = TerminalMinimap::new(&term);
        container.add_overlay(terminal_minimap.widget());

        // Make inline IME preedit (e.g. a composing Hangul syllable) visible
        // even when the foreground app has hidden the terminal cursor.
        install_terminal_key_capture(&container, &term);

        let pid: Rc<Cell<Option<i32>>> = Rc::new(Cell::new(None));

        if crate::platform::running_under_wsl() {
            install_wsl_ctrl_c_interrupt_passthrough(&container, &term);
            install_wsl_shift_tab_passthrough(&container, &term);
        }

        // On the ibus path, recover Shift+symbol keys (notably `?`) that
        // get swallowed while a Korean input mode is active.
        if ibus_im_module_active() {
            install_ibus_shifted_symbol_passthrough(&container, &term);
        }

        // Order Enter behind a still-composing IME syllable so "안녕하세요"
        // + Enter submits "…요\n" and never "…세\n요". Only the ibus
        // immodule has the asynchronous-commit hazard this fixes.
        if ibus_im_module_active() {
            install_enter_preedit_commit_ordering(&term);
        }

        // Shift+Left/Right: move the cursor like a plain arrow instead
        // of letting VTE send the modified `CSI 1;2 C/D` form, which
        // line editors (Claude Code, shell readline) don't recognise and
        // echo as a stray "C"/"D". flowmux can't offer keyboard text
        // selection on VTE (no public set-selection API), so the least
        // surprising behaviour is a bare cursor move.
        install_shift_arrow_cursor_move(&term);

        // Legacy opt-in: VTE's native key handling is the default.
        let smart_page_enabled =
            crate::platform::env_flag_enabled("FLOWMUX_ENABLE_VTE_CAPTURE_KEYS");
        if smart_page_enabled {
            install_smart_page_keys(&term);
        }
        install_text_drop(&term);

        // OSC 99 (Konsole-format) is not exposed as a signal on Ubuntu's
        // VTE 0.68 / 0.76 builds — the `notification-received` signal is
        // a Konsole extension compiled out in upstream VTE. We capture
        // OSC 9 / 99 / 777 by wrapping the shell argv with
        // `flowmuxctl pty-tee` (see `wrap_argv_with_pty_tee` below):
        // the helper forks the shell on an inner PTY, snoops every
        // inner→outer byte through `flowmux_notify::OscExtractor`, and
        // forwards parsed notifications to the daemon via
        // `Request::Notify`. The GUI's `on_notification` callback is
        // therefore not the path that fires for real OSCs; the daemon
        // dispatches them directly, identical to a `flowmux notify`
        // CLI call. Notifications are dispatched by the daemon, not this widget.

        // Forward cwd (OSC 7) and window title (OSC 0/2) changes to the
        // controller so the window title / VCS sidebar and per-pane cwd stay in
        // sync, and a new tab inherits the surface's directory.
        {
            let cb = callbacks.on_terminal_cwd_changed.clone();
            let pane_id = pane_id.clone();
            // Forward OSC 7 cwd only on a real change, matching the controller's
            // expectation that the title / VCS / file-browser refresh runs once
            // per `cd` rather than on every redundant announcement.
            let last_cwd: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
            term.connect_current_directory_uri_notify(move |t| {
                if let Some(uri) = t.current_directory_uri() {
                    if let Some(path) = uri_to_path(uri.as_str()) {
                        let mut last = last_cwd.borrow_mut();
                        if last.as_deref() != Some(path.as_path()) {
                            *last = Some(path.clone());
                            drop(last);
                            (cb.borrow_mut())(pane_id.get(), surface, path);
                        }
                    }
                }
            });
        }
        {
            let cb = callbacks.on_terminal_title_changed.clone();
            let pane_id = pane_id.clone();
            let coalesce: Rc<TitleCoalesce> = Rc::new(TitleCoalesce::default());
            term.connect_window_title_notify(move |t| {
                let title = t.window_title().map(|g| g.to_string()).unwrap_or_default();
                if title.is_empty() {
                    return;
                }
                if coalesce.window_open.get() {
                    // Quiet window open: keep only the newest title; the
                    // window timer delivers it (or drops it if it settled
                    // back to the last delivered value).
                    *coalesce.pending.borrow_mut() = Some(title);
                    return;
                }
                if *coalesce.last_sent.borrow() == title {
                    return;
                }
                *coalesce.last_sent.borrow_mut() = title.clone();
                (cb.borrow_mut())(pane_id.get(), surface, title);
                coalesce.window_open.set(true);
                arm_title_coalesce_window(coalesce.clone(), cb.clone(), pane_id.clone(), surface);
            });
        }

        // URL recognition for opening terminal URLs in an internal browser tab
        // via Ctrl+click. A PCRE2 regex match changes hover to the pointer
        // cursor; Ctrl+left-click opens the URL in a browser tab to the right.
        // Plain clicks continue into VTE text selection.
        install_url_link_handling(
            &term,
            id,
            is_ssh,
            pid.clone(),
            callbacks.on_open_url.clone(),
            callbacks.on_open_image.clone(),
            callbacks.on_open_markdown.clone(),
            callbacks.on_open_editor.clone(),
            last_selection.clone(),
        );
        install_ibus_nav_workaround(&term, smart_page_enabled);

        // Process exit. VTE reaps the child; the PTY must stop treating the
        // PID as its process group before a later close signals it.
        let pty_slot: Rc<RefCell<Option<flowmux_terminal::pty::Pty>>> = Rc::new(RefCell::new(None));
        {
            let cb = callbacks.on_child_exited.clone();
            let refresh = callbacks.on_terminal_lifecycle_changed.clone();
            let pane_id = pane_id.clone();
            let pid = pid.clone();
            let pty_slot = pty_slot.clone();
            let closing = closing.clone();
            term.connect_child_exited(move |_term, status| {
                let wrapper_pid = pid.replace(None);
                if let Some(pty) = pty_slot.borrow_mut().as_mut() {
                    pty.mark_child_exited();
                }
                (cb.borrow_mut())(ChildExit {
                    pane: pane_id.get(),
                    surface,
                    status,
                    closing: closing.get(),
                    wrapper_pid,
                    command: command.clone(),
                });
                (refresh.borrow_mut())(surface);
            });
        }

        // Focus tracking — keyboard shortcuts (split right/down, etc.)
        // need to know which pane is currently focused.
        {
            let cb = callbacks.on_focus.clone();
            let pane_id = pane_id.clone();
            let focus_ctrl = gtk::EventControllerFocus::new();
            focus_ctrl.connect_enter(move |_controller| {
                if !PREEDIT_FOCUS_CYCLE.get() {
                    #[cfg(target_os = "macos")]
                    if let Some(term) = _controller.widget().and_downcast::<vte::Terminal>() {
                        focus_native_terminal(&term);
                    }
                    (cb.borrow_mut())(pane_id.get());
                }
            });
            term.add_controller(focus_ctrl);
        }

        // Right-click — show a context menu with Split / Close.
        // We deliberately avoid PopoverMenu+win.* actions because the
        // action lookup chain can drop through PopoverMenu's internal
        // implementation in some GTK versions; instead we use a plain
        // Popover with Buttons whose connect_clicked closures fire
        // the per-pane callbacks directly through the bridge.
        {
            let on_focus = callbacks.on_focus.clone();
            let on_split_right = callbacks.on_split_right.clone();
            let on_split_down = callbacks.on_split_down.clone();
            let on_close_pane = callbacks.on_close_pane.clone();
            let on_copy_text = callbacks.on_copy_surface_text.clone();
            let on_copy_session_id = callbacks.on_copy_surface_session_id.clone();
            let on_view_session_flow = callbacks.on_view_session_flow.clone();
            let on_fork_session = callbacks.on_fork_session.clone();
            let fork_session_key = callbacks.fork_session_key.clone();
            let open_fork_menu = fork_menu.clone();
            let surface_for_menu = surface;
            let pane_id = pane_id.clone();
            let term_widget = term.downgrade();
            let last_selection_for_menu = last_selection.clone();
            let click = gtk::GestureClick::new();
            click.set_button(gtk::gdk::BUTTON_SECONDARY);
            click.connect_pressed(move |gesture, _n_press, x, y| {
                let Some(term_widget) = term_widget.upgrade() else {
                    return;
                };
                let id = pane_id.get();
                (on_focus.borrow_mut())(id);

                let popover = gtk::Popover::new();
                let v = gtk::Box::new(gtk::Orientation::Vertical, 0);
                v.set_margin_top(4);
                v.set_margin_bottom(4);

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

                // Copy / Paste at the top, mirroring the copy/paste
                // keybindings. Copy is a no-op with no selection so we
                // never clobber the clipboard; Paste lets VTE bracket
                // the text when the app set DECSET 2004.
                let copy = mk("Copy");
                let pop = popover.downgrade();
                let term_for_copy = term_widget.downgrade();
                let cache_for_copy = last_selection_for_menu.clone();
                copy.connect_clicked(move |_| {
                    let Some(term_for_copy) = term_for_copy.upgrade() else {
                        return;
                    };
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    if term_for_copy.has_selection() {
                        term_for_copy.copy_clipboard_format(vte::Format::Text);
                        return;
                    }
                    // Live selection already cleared by app repaint — copy the
                    // last snapshot instead, matching the Copy keybinding.
                    if let Some(text) = cache_for_copy.borrow().clone() {
                        if !text.is_empty() {
                            term_for_copy.clipboard().set_text(&text);
                        }
                    }
                });
                v.append(&copy);

                let paste = mk("Paste");
                let pop = popover.downgrade();
                let term_for_paste = term_widget.downgrade();
                paste.connect_clicked(move |_| {
                    let Some(term_for_paste) = term_for_paste.upgrade() else {
                        return;
                    };
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    term_for_paste.paste_clipboard();
                });
                v.append(&paste);

                v.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

                let fork = mk("Fork session");
                let menu = Rc::new(ForkMenu {
                    button: fork.downgrade(),
                    source: Default::default(),
                });
                menu.update(fork_session_key(surface_for_menu).as_ref());
                *open_fork_menu.borrow_mut() = Rc::downgrade(&menu);
                let pop = popover.downgrade();
                let cb = on_fork_session.clone();
                let current_key = fork_session_key.clone();
                fork.connect_clicked(move |_| {
                    let Some(key) =
                        current_key(surface_for_menu).filter(|key| menu.source.get() == Some(key))
                    else {
                        return;
                    };
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id, surface_for_menu, key);
                });
                v.append(&fork);

                let view_flow = mk("View session flow");
                let pop = popover.downgrade();
                let cb = on_view_session_flow.clone();
                view_flow.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id);
                });
                v.append(&view_flow);

                let split_r = mk("Split Right");
                let pop = popover.downgrade();
                let cb = on_split_right.clone();
                split_r.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id);
                });
                v.append(&split_r);

                let split_d = mk("Split Down");
                let pop = popover.downgrade();
                let cb = on_split_down.clone();
                split_d.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id);
                });
                v.append(&split_d);

                v.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

                let copy_path = mk("Copy path");
                let pop = popover.downgrade();
                let cb = on_copy_text.clone();
                copy_path.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id, surface_for_menu);
                });
                v.append(&copy_path);

                let copy_session = mk("Copy session ID");
                let pop = popover.downgrade();
                let cb = on_copy_session_id.clone();
                copy_session.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id, surface_for_menu);
                });
                v.append(&copy_session);

                v.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

                let close_p = mk("Close Pane");
                let pop = popover.downgrade();
                let cb = on_close_pane.clone();
                close_p.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    (cb.borrow_mut())(id);
                });
                v.append(&close_p);

                popover.set_child(Some(&v));
                popover.set_has_arrow(false);
                crate::ui::popover_pos::popup_at_click(&popover, &term_widget, x, y);
                gesture.set_state(gtk::EventSequenceState::Claimed);
            });
            term.add_controller(click);
        }

        // Wrap the shell argv with `flowmuxctl pty-tee` so OSC 9/99/777
        // notifications and renderer-independent terminal-output events reach
        // the GUI even when VTE does not signal an unmapped tab/workspace. If
        // the helper is missing we fall back to a direct shell spawn so the
        // terminal still works — notifications and background Agent refreshes
        // are then unavailable.
        let argv = if is_ssh && flowmux_terminal::find_flowmuxctl().is_none() {
            term.feed(b"flowmux: SSH requires the matching flowmuxctl helper.\r\n");
            vec!["/bin/false".into()]
        } else {
            let mut wrapped = wrap_argv_with_pty_tee(argv, id, surface);
            if is_ssh {
                // Old helpers must reject the command instead of launching SSH
                // without its environment/cwd isolation contract.
                wrapped[1] = "ssh-pty-tee".into();
            }
            wrapped
        };
        let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let cwd_str = cwd.as_ref().and_then(|p| p.to_str());

        let mut extra_env = extra_env;
        let program_status_generation = uuid::Uuid::new_v4();
        extra_env.push((
            "FLOWMUX_PROGRAM_STATUS_GENERATION".into(),
            program_status_generation.to_string(),
        ));
        if !is_ssh {
            prepare_terminal_child_env(&mut extra_env);
        }

        let _ = cwd_str;
        // Spawn the child synchronously with a forkpty so the PID is available
        // immediately: the OSC-7-less cwd safety net reads `/proc/<pid>/cwd`, and
        // pane teardown hangs up the shell by pid. VTE then renders and drives
        // I/O on the *same* PTY master through a foreign-pty attach. We hand it a
        // dup of the master and keep flowmux's `Pty` (and thus the child's
        // lifecycle); `watch_child` lets VTE reap the child and fire
        // `child-exited` with the real status.
        let (init_cols, init_rows): (u16, u16) = (80, 24);
        // Unmapped worker panes need a usable grid before GTK's first allocation.
        term.set_size(init_cols.into(), init_rows.into());
        let (mut pty, gate) = flowmux_terminal::pty::Pty::spawn_gated(
            &argv_refs,
            cwd.as_deref(),
            &extra_env,
            init_cols,
            init_rows,
            spawn_policy().oom_score_adj,
        )
        .map_err(|error| TerminalSpawnError {
            message: format!("Could not start terminal: {error}"),
            child_started: false,
        })?;
        pid.set(Some(pty.child_pid()));
        let child_pid = pty.child_pid();
        // F_DUPFD_CLOEXEC, not dup(2): a plain dup clears CLOEXEC, and a
        // leaked master copy in a forked child keeps the pane's PTY alive
        // after the GUI dies (slave writers then spin on EAGAIN forever
        // instead of seeing a hangup).
        let dup_fd = unsafe { libc::fcntl(pty.master_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        // From here the child exists. Dropping `pty` on the error path hangs
        // it up and reaps it, but whatever it managed to run has run.
        if dup_fd < 0 {
            return Err(TerminalSpawnError {
                message: format!(
                    "Could not attach terminal: {}",
                    std::io::Error::last_os_error()
                ),
                child_started: true,
            });
        }
        let owned = unsafe { std::os::fd::OwnedFd::from_raw_fd(dup_fd) };
        let vpty = vte::Pty::foreign_sync(owned, gtk::gio::Cancellable::NONE).map_err(|error| {
            TerminalSpawnError {
                message: format!("Could not attach terminal: {error}"),
                child_started: true,
            }
        })?;
        term.set_pty(Some(&vpty));
        pty.set_external_child_watch();
        *pty_slot.borrow_mut() = Some(pty);
        term.watch_child(glib::Pid(child_pid));
        (callbacks.on_child_spawned.borrow_mut())(ChildSpawned {
            pane: id,
            surface,
            pid: child_pid,
            gate,
        });
        (callbacks.on_terminal_lifecycle_changed.borrow_mut())(surface);

        Ok(Self {
            id: pane_id,
            closing,
            is_ssh,
            widget: term,
            container,
            search_revealer,
            search_entry,
            pid,
            program_status_generation,
            agent_connection: Rc::new(RefCell::new(None)),
            last_polled_cwd: Rc::new(RefCell::new(None)),
            scrollback_dirty,
            terminal_scrollbar: scrollbar,
            terminal_scrollbar_enabled,
            terminal_alternate_screen,
            terminal_minimap,
            wheel_scroll_multiplier,
            fork_menu,
            last_selection,
            _pty: pty_slot,
        })
    }

    pub(super) fn update_fork_menu(
        &self,
        eligible: Option<&flowmux_core::session_flow::SessionKey>,
    ) {
        if let Some(menu) = self.fork_menu.borrow().upgrade() {
            menu.update(eligible);
        }
    }

    /// Plain-text dump of the terminal buffer for `flowmux read-screen`.
    /// Read-only — VTE's text extraction (enabled by the `v0_76` feature) does
    /// not mutate the grid, selection, or scroll position.
    pub fn screen_text(&self) -> Option<String> {
        if !self.widget.is_mapped() {
            // An unmapped VTE viewport can lag behind its live terminal grid.
            return if self.terminal_alternate_screen.get() {
                let rows = self.widget.row_count().max(1);
                let cursor = self.widget.cursor_position().1;
                self.output_search_text(
                    cursor.saturating_sub(rows - 1),
                    cursor.saturating_add(rows),
                )
            } else {
                self.live_normal_screen_text(self.widget.row_count().max(1))
            };
        }
        self.widget
            .text_format(vte::Format::Text)
            .map(|g| g.to_string())
    }

    /// Retained normal-screen history, or the current alternate screen. The
    /// range uses VTE absolute rows, not the adjustment's rebased coordinates.
    pub(crate) fn output_search_range(&self) -> (i64, i64) {
        let rows = self.widget.row_count().max(1);
        let cursor = self.widget.cursor_position().1;
        let history = if self.terminal_alternate_screen.get() {
            0
        } else {
            self.widget.scrollback_lines().max(0)
        };
        (
            (cursor - history - rows).max(0),
            cursor.saturating_add(rows),
        )
    }

    pub(crate) fn output_search_text(&self, first: i64, last: i64) -> Option<String> {
        self.widget
            // End column is exclusive. Ending at column zero of the next row
            // preserves hard/soft line breaks when bounded chunks are joined.
            .text_range_format(vte::Format::Text, first, 0, last, 0)
            .0
            .map(|text| text.to_string())
    }

    /// Use VTE's own match selection/scrolling, including soft-wrapped lines.
    pub(crate) fn find_output_match(&self, needle: &str, column: usize, occurrence: usize) -> bool {
        self.search_revealer.set_reveal_child(false);
        self.widget.search_set_regex(None, 0);
        self.widget.unselect_all();
        if let Some(adjustment) = self.widget.vadjustment() {
            adjustment.set_value(adjustment.lower());
        }
        // PCRE2 limits both compiled pattern size and each repeat count. Skip
        // to the matched column, then select only the bounded literal needle.
        let mut pattern = format!("^{}", ".{65535}".repeat(column / 65535));
        pattern.push_str(&format!(
            ".{{{}}}\\K{}",
            column % 65535,
            escape_pcre_literal(needle)
        ));
        if set_terminal_search(&self.widget, &pattern, true, true).is_err() {
            return false;
        }
        self.widget.search_set_wrap_around(false);
        let found = (0..=occurrence).all(|_| self.widget.search_find_next());
        if !found {
            self.widget.search_set_regex(None, 0);
        }
        found
    }

    /// Recent live terminal rows for Agent status.
    pub fn agent_status_text(&self) -> Option<String> {
        if self.terminal_alternate_screen.get() {
            // Alternate-screen row coordinates differ from scrollback ranges.
            // VTE's viewport extraction includes status rows below the cursor.
            return self.screen_text();
        }
        self.live_normal_screen_text(self.widget.row_count().clamp(1, AGENT_STATUS_TEXT_ROWS))
    }

    fn live_normal_screen_text(&self, rows: i64) -> Option<String> {
        let (_, cursor_row) = self.widget.cursor_position();
        let last_row = self
            .widget
            .vadjustment()
            .map(|adjustment| (adjustment.upper().ceil() as i64).saturating_sub(1))
            .map_or(cursor_row, |row| row.max(cursor_row));
        // ED2 may move the replaced frame into scrollback (notably VTE 0.76).
        // Read the live grid, never an old spinner above it, even when scrolled back.
        let first_row = last_row.saturating_sub(rows - 1);
        // ED3 rebases the adjustment without rebasing the absolute cursor.
        // Include the live rows below it, then discard out-of-grid blank rows.
        let end = last_row
            .saturating_add(1)
            .max(cursor_row.saturating_add(self.widget.row_count().max(1)));
        let text = self.output_search_text(first_row, end)?;
        let text = text.trim_end_matches('\n');
        let skip = text.lines().count().saturating_sub(rows as usize);
        Some(text.split_inclusive('\n').skip(skip).collect())
    }

    /// Styled terminal history for persistence. VTE exposes cell attributes
    /// only through its HTML format; `read-screen` continues to use plain text.
    fn extract_scrollback_html(&self) -> Option<(String, i64, i64, bool)> {
        let (lower, mut last) = self.output_search_range();
        let mut trimmed_prompt = false;
        // Only the live cursor row can be a redundant shell prompt. Never
        // trim a completed output line, a TUI screen or partially typed input.
        if !self.terminal_alternate_screen.get() {
            let (column, row) = self.widget.cursor_position();
            if column > 0
                && row > lower
                && self.output_search_text(row, last).is_some_and(|tail| {
                    tail.trim_end_matches('\n').ends_with(' ')
                        && self
                            .output_search_text((row - 64).max(lower), row)
                            .is_some_and(|history| idle_shell_prompt(&tail, column, &history))
                })
            {
                last = row;
                trimmed_prompt = true;
            }
        }
        let mut first = last;
        let html = if self.terminal_alternate_screen.get() {
            self.widget.text_format(vte::Format::Html)?.to_string()
        } else {
            // text_format exports only the viewport. Walk retained absolute
            // rows backwards, stopping at the existing persistence budget so
            // a large, richly styled history is never exported in full.
            let mut chunks = Vec::new();
            let mut bytes = 0;
            while first > lower && bytes < flowmux_core::TERMINAL_SCROLLBACK_MAX_BYTES {
                let end = first;
                first = first.saturating_sub(64).max(lower);
                let (html, _) = self
                    .widget
                    .text_range_format(vte::Format::Html, first, 0, end, 0);
                let html = html?;
                let body = html.strip_prefix("<pre>")?.strip_suffix("</pre>")?;
                bytes += body.len();
                chunks.push(body.to_string());
            }
            let mut html = String::with_capacity(bytes + 11);
            html.push_str("<pre>");
            for chunk in chunks.iter().rev() {
                html.push_str(chunk);
            }
            html.push_str("</pre>");
            html
        };
        Some((html, first, last, trimmed_prompt))
    }

    pub fn scrollback_snapshot(&self) -> Option<TerminalScrollback> {
        let (html, first, last, trimmed_prompt) = self.extract_scrollback_html()?;
        match snapshot_from_vte_html(&html, trimmed_prompt) {
            Ok(snapshot) => Some(snapshot),
            Err(error) => {
                tracing::warn!(%error, "failed to parse VTE styled scrollback; saving plain text");
                let text = if self.terminal_alternate_screen.get() {
                    self.screen_text()
                } else {
                    self.output_search_text(first, last)
                };
                text.map(|text| {
                    TerminalScrollback::plain_text(normalize_plain_text_snapshot(&text))
                })
            }
        }
    }

    /// Extracts raw VTE HTML on the GTK main thread when dirty so HTML parsing can
    /// run off the UI thread.
    pub fn take_dirty_scrollback_html(&self) -> Option<(String, bool)> {
        if !self.scrollback_dirty.replace(false) {
            return None;
        }
        let html = self
            .extract_scrollback_html()
            .map(|(html, _, _, trimmed_prompt)| (html, trimmed_prompt));
        if html.is_none() {
            self.scrollback_dirty.set(true);
        }
        html
    }

    /// Extract the terminal buffer only after VTE reported a content change.
    /// A failed extraction restores the dirty flag so the next cycle retries.
    pub fn add_controller(&self, controller: impl IsA<gtk::EventController>) {
        self.widget.add_controller(controller);
    }

    pub fn close_pty(&self) {
        self.closing.set(true);
        if let Some(pty) = self._pty.borrow_mut().take() {
            pty.close_async();
        }
    }
}

fn wrap_argv_with_pty_tee(argv: Vec<String>, pane: PaneId, surface: SurfaceId) -> Vec<String> {
    #[cfg(test)]
    if TEST_BYPASS_PTY_TEE.get() {
        return argv;
    }
    let Some(ctl) = flowmux_terminal::find_flowmuxctl() else {
        tracing::warn!(
            "flowmuxctl not found next to the GUI binary; terminal-side \
             notifications and background Agent refreshes are unavailable \
             until it is installed. Falling back to a direct shell spawn."
        );
        return argv;
    };
    let mut wrapped = Vec::with_capacity(argv.len() + 6);
    wrapped.push(ctl.display().to_string());
    wrapped.push("pty-tee".to_string());
    wrapped.push("--pane".to_string());
    wrapped.push(pane.to_string());
    wrapped.push("--surface".to_string());
    wrapped.push(surface.to_string());
    wrapped.push("--".to_string());
    wrapped.extend(argv);
    wrapped
}

// ---- URL link handling --------------------------------------------------

/// PCRE2 pattern: match http(s), ftp, and file URLs until whitespace, angle
/// brackets, quotes, or backticks. `(?i)` makes the scheme case-insensitive.
/// A match may include trailing sentence punctuation, so trim it immediately
/// before dispatch.
const URL_REGEX_PATTERN: &str = r#"(?i)(?:https?|ftp|file)://[^\s<>"'`]+"#;
// Balanced parentheses belong to filenames when followed by more path text.
// Otherwise start inside the surrounding delimiter.
// The recursive group also preserves names such as `(draft(v2)).md`.
// Consume plain text in runs to avoid VTE's match limit on long paths and wrappers.
const FILE_PATH_REGEX_PATTERN: &str = r#"(?x)
    (?<![^\s<>"'`(])
    (?:(?<paren>\((?:[^()\s<>"'`:]++|(?&paren))*\))(?=[^\s<>"'`:),;!?])
        |[^\s<>"'`:()\[\]{},;!?]++)+
"#;

/// PCRE2 compile flags.
///   * PCRE2_MULTILINE (0x400): keep matches working across wrapped terminal output.
///   * PCRE2_UTF (0x80000): VTE passes UTF-8 text to the match engine; without
///     this flag PCRE2 treats input as raw bytes and hover / cursor changes fail.
///   * PCRE2_NO_UTF_CHECK (0x4000_0000): VTE has already validated UTF-8, so skip
///     PCRE2's extra validation cost on each match.
const URL_REGEX_COMPILE_FLAGS: u32 = 0x0000_0400 | 0x0008_0000 | 0x4000_0000;

/// Return a URL with trailing punctuation removed: `.`, `,`, `;`, `:`, `!`,
/// `?`, closing brackets, and quotes. These characters can be intentional in a
/// URL path/query, but in the common user scenario it is better to drop the
/// sentence-ending punctuation than to open a 404 with the final `.` included.
fn trim_url_trailing(s: &str) -> String {
    s.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\'' | '"' | '`'
        )
    })
    .to_string()
}

fn terminal_url_allowed(url: &str, is_ssh: bool) -> bool {
    // OSC 8 can carry file URLs as well as regex matches. A remote file URL
    // must not make the local browser or desktop application read that path.
    !url.is_empty()
        && !(is_ssh
            && url
                .split_once(':')
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file")))
}

#[derive(Debug, PartialEq, Eq)]
enum TerminalClickTarget {
    Url(String),
    File {
        candidate: String,
        matched: String,
        cwd: Option<PathBuf>,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct PendingTerminalClick {
    target: TerminalClickTarget,
    shift_pressed: bool,
}

#[derive(Default)]
struct TerminalClickActivation {
    pending: Option<PendingTerminalClick>,
}

impl TerminalClickActivation {
    fn press(&mut self, target: TerminalClickTarget, shift_pressed: bool) {
        self.pending = Some(PendingTerminalClick {
            target,
            shift_pressed,
        });
    }

    fn release(&mut self) -> Option<PendingTerminalClick> {
        self.pending.take()
    }

    fn clear(&mut self) {
        self.pending = None;
    }
}

fn is_primary_button_release(event_type: gtk::gdk::EventType, button: Option<u32>) -> bool {
    event_type == gtk::gdk::EventType::ButtonRelease && button == Some(gtk::gdk::BUTTON_PRIMARY)
}

fn terminal_file_path(raw: &str, cwd: Option<&std::path::Path>) -> Option<PathBuf> {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        return Some(path);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest));
    }
    cwd.map(|cwd| cwd.join(path))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalFileKind {
    Browser,
    External,
    Image,
    Markdown,
    Editor,
}

fn terminal_file_kind(path: &std::path::Path) -> Option<TerminalFileKind> {
    let viewer = if crate::ui::image_viewer::supports_path(path) {
        Some(TerminalFileKind::Image)
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
    {
        Some(TerminalFileKind::External)
    } else if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "html" | "htm" | "xhtml"))
    {
        Some(TerminalFileKind::Browser)
    } else if is_supported_markdown_path(path) {
        Some(TerminalFileKind::Markdown)
    } else {
        None
    };
    if let Some(viewer) = viewer {
        if !std::fs::metadata(path).ok()?.is_file() {
            return None;
        }
        std::fs::File::open(path).ok()?;
        return Some(viewer);
    }
    flowmux_editor::is_probably_editable_text_file(path).then_some(TerminalFileKind::Editor)
}

fn validated_terminal_file_candidate<'a>(
    mut raw: &'a str,
    cwd: Option<&std::path::Path>,
) -> Option<&'a str> {
    loop {
        if let Some(path) = terminal_file_path(raw, cwd) {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => return terminal_file_kind(&path).map(|_| raw),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
                    ) => {}
                Err(_) => return None,
            }
        }
        // Punctuation can belong to a filename; strip it only after the literal is missing.
        let trimmed = raw.trim_end_matches(['.', ',']);
        if trimmed != raw {
            raw = trimmed;
            continue;
        }
        // Only missing filenames may be paths wrapped in prose such as `(README.md)를`.
        let inner = raw.strip_prefix('(')?;
        let mut depth = 0;
        let end = inner.char_indices().find_map(|(index, ch)| {
            match ch {
                '(' => depth += 1,
                ')' if depth == 0 => return Some(index),
                ')' => depth -= 1,
                _ => {}
            }
            None
        })?;
        // A filename extension or child path is not a prose suffix.
        if inner[end + 1..].trim_end_matches('.').contains(['.', '/']) {
            return None;
        }
        raw = &inner[..end];
    }
}

fn validated_terminal_file_click(
    candidate: &str,
    matched: &str,
    cwd: Option<&std::path::Path>,
) -> Option<(PathBuf, TerminalFileKind)> {
    // Recheck the original token so a stale hover cannot redirect the click.
    if validated_terminal_file_candidate(candidate, cwd) != Some(matched) {
        return None;
    }
    let path = terminal_file_path(matched, cwd)?;
    let kind = terminal_file_kind(&path)?;
    Some((path, kind))
}

fn is_supported_markdown_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "md" | "markdown" | "mdown" | "mkd" | "mkdn"
            )
        })
}

fn terminal_current_dir(term: &vte::Terminal, pid: &Rc<Cell<Option<i32>>>) -> Option<PathBuf> {
    if let Some(uri) = term.current_directory_uri() {
        let s: String = uri.into();
        if !s.is_empty() {
            if let Some(path) = uri_to_path(&s) {
                return Some(path);
            }
        }
    }

    pid.get()
        .and_then(|pid| flowmux_procmon::process_cwd(pid as u32))
}

/// AI-agent TUIs animate the OSC 0 title with a spinner. Repainting the tab,
/// side panel, agent bar, and window title for every frame invalidates most of
/// the GSK scene and can make adjacent terminal text shimmer. Deliver the first
/// change immediately, suppress intermediate frames, and deliver the final
/// title after a quiet window, with a one-second limit for continuous output.
const TITLE_COALESCE_WINDOW_MS: u64 = 200;
const TITLE_COALESCE_MAX_WINDOWS: u32 = 5;

#[derive(Default)]
struct TitleCoalesce {
    /// Last title actually delivered to the callback.
    last_sent: RefCell<String>,
    /// Newest title seen during the current window.
    pending: RefCell<Option<String>>,
    /// Candidate retained until a full window passes without a newer title.
    settling: RefCell<Option<String>>,
    window_open: Cell<bool>,
    pending_windows: Cell<u32>,
}

#[derive(Debug, PartialEq, Eq)]
enum TitleWindowResult {
    Rearm,
    Settled(Option<String>),
}

impl TitleCoalesce {
    fn finish_window(&self) -> TitleWindowResult {
        if let Some(title) = self.pending.borrow_mut().take() {
            *self.settling.borrow_mut() = Some(title);
            self.pending_windows.set(self.pending_windows.get() + 1);
            if self.pending_windows.get() < TITLE_COALESCE_MAX_WINDOWS {
                return TitleWindowResult::Rearm;
            }
        }

        self.pending_windows.set(0);
        self.window_open.set(false);
        let title = self
            .settling
            .borrow_mut()
            .take()
            .filter(|title| *title != *self.last_sent.borrow());
        if let Some(title) = &title {
            *self.last_sent.borrow_mut() = title.clone();
        }
        TitleWindowResult::Settled(title)
    }
}

fn arm_title_coalesce_window(
    coalesce: Rc<TitleCoalesce>,
    cb: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, String)>>,
    pane_id: Rc<Cell<PaneId>>,
    surface: SurfaceId,
) {
    glib::timeout_add_local_once(
        std::time::Duration::from_millis(TITLE_COALESCE_WINDOW_MS),
        move || match coalesce.finish_window() {
            TitleWindowResult::Rearm => {
                arm_title_coalesce_window(coalesce, cb, pane_id, surface);
            }
            TitleWindowResult::Settled(title) => {
                if let Some(title) = title {
                    (cb.borrow_mut())(pane_id.get(), surface, title);
                }
            }
        },
    );
}

fn terminal_file_candidate(
    term: &vte::Terminal,
    regex: &vte::Regex,
    x: f64,
    y: f64,
) -> Option<String> {
    use glib::translate::{from_glib_full, ToGlibPtr};
    let mut regex_ptr = regex.to_glib_none().0;
    let mut matched = std::ptr::null_mut();
    // vte4 0.8 casts &[&Regex] directly to VteRegex**; pass the actual C pointer instead.
    // SAFETY: both borrowed objects outlive the call; VTE allocates the optional match.
    let value: Option<glib::GString> = unsafe {
        vte::ffi::vte_terminal_check_regex_simple_at(
            term.to_glib_none().0,
            x,
            y,
            &mut regex_ptr,
            1,
            0,
            &mut matched,
        );
        from_glib_full(matched)
    };
    value
        .map(|value| value.to_string())
        .filter(|value| !value.is_empty() && value.len() <= 4096)
}

fn vte_motion_controller(term: &vte::Terminal) -> Option<gtk::EventControllerMotion> {
    term.observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|object| object.downcast::<gtk::EventControllerMotion>().ok())
        .find(|motion| motion.name().as_deref() == Some("vte-motion-controller"))
}

/// Returns the cleanup for a primary-button release or a cancelled pointer grab.
fn keep_drag_selection_on_repaint(term: &vte::Terminal) -> impl Fn() + 'static {
    let edge_frame = Rc::new(Cell::new(
        None::<(gtk::gdk::FrameClock, glib::SignalHandlerId)>,
    ));
    let stop_edge_sync = {
        let edge_frame = edge_frame.clone();
        move || {
            if let Some((clock, handler)) = edge_frame.take() {
                clock.disconnect(handler);
            }
        }
    };
    let Some(motion) = vte_motion_controller(term) else {
        return stop_edge_sync;
    };
    term.connect_unmap({
        let stop_edge_sync = stop_edge_sync.clone();
        move |_| stop_edge_sync()
    });
    // VTE compares the live range with PRIMARY on output. Refresh PRIMARY after
    // VTE handles each drag motion so even an unrelated redraw keeps the range.
    motion.connect_motion(glib::clone!(
        #[weak]
        term,
        #[strong]
        stop_edge_sync,
        move |motion, _, y| {
            stop_edge_sync();
            let buttons = motion.current_event_state();
            if !buttons.contains(gtk::gdk::ModifierType::BUTTON1_MASK) {
                return;
            }
            if term.has_selection() {
                term.copy_primary();
            }
            if (0.0..f64::from(term.height())).contains(&y) {
                return;
            }
            let (Some(clock), Some(scroll)) = (term.frame_clock(), term.vadjustment()) else {
                return;
            };
            // A stationary pointer can extend the range on each autoscroll tick.
            // Sync before VTE processes output in the frame clock's update phase.
            let handler = clock.connect_before_paint(glib::clone!(
                #[weak]
                term,
                move |_| {
                    let can_scroll = if y < 0.0 {
                        scroll.value() > scroll.lower()
                    } else {
                        scroll.value() < scroll.upper() - scroll.page_size()
                    };
                    if can_scroll && term.has_selection() {
                        term.copy_primary();
                    }
                }
            ));
            edge_frame.set(Some((clock, handler)));
        }
    ));
    stop_edge_sync
}

fn reset_terminal_link_matches(term: &vte::Terminal) {
    // VTE caches both matching and nonmatching spans until all matches are cleared.
    term.match_remove_all();
    let regex = vte::Regex::for_match(URL_REGEX_PATTERN, URL_REGEX_COMPILE_FLAGS)
        .expect("static terminal URL regex");
    let tag = term.match_add_regex(&regex, 0);
    term.match_set_cursor_name(tag, "pointer");
}

fn refresh_terminal_link_hint(term: &vte::Terminal, position: Option<(f64, f64)>) {
    if let Some(controller) = vte_motion_controller(term) {
        if let Some((x, y)) = position {
            controller.emit_by_name::<()>("enter", &[&x, &y]);
        } else {
            controller.emit_by_name::<()>("leave", &[]);
        }
    }
}

#[derive(Default)]
struct FileLinkHover {
    position: Option<(f64, f64)>,
    key: Option<(String, Option<PathBuf>)>,
    checked_at: Option<Instant>,
    busy: bool,
    matched: Option<String>,
    timer: Option<glib::SourceId>,
    /// Set while VTE may hold rows from before a scroll; see `track_vte_row_cache`.
    vte_rows_stale: Rc<Cell<bool>>,
}

impl FileLinkHover {
    fn clear_match(&mut self, term: &vte::Terminal) {
        if self.matched.take().is_some() {
            reset_terminal_link_matches(term);
            refresh_terminal_link_hint(term, self.position);
        }
    }
}

fn refresh_file_link_hover(
    term: &vte::Terminal,
    regex: &vte::Regex,
    pid: &Rc<Cell<Option<i32>>>,
    state: &Rc<RefCell<FileLinkHover>>,
) {
    let Some((x, y)) = state.borrow().position else {
        return;
    };
    if state.borrow().vte_rows_stale.get() {
        return;
    }
    let raw = terminal_file_candidate(term, regex, x, y);
    let cwd = terminal_current_dir(term, pid);
    let key = raw.map(|raw| (raw, cwd));
    let mut hover = state.borrow_mut();
    if hover.key != key {
        hover.clear_match(term);
        hover.key = key.clone();
        hover.checked_at = None;
    }
    if hover.busy
        || hover
            .checked_at
            .is_some_and(|time| time.elapsed() < Duration::from_millis(750))
    {
        return;
    }
    let Some((raw, cwd)) = key.clone() else {
        return;
    };
    hover.busy = true;
    drop(hover);
    let state = state.clone();
    let weak = term.downgrade();
    let candidate_regex = regex.clone();
    let pid = pid.clone();
    glib::spawn_future_local(async move {
        let matched = gtk::gio::spawn_blocking(move || {
            validated_terminal_file_candidate(&raw, cwd.as_deref()).map(str::to_owned)
        })
        .await
        .ok()
        .flatten();
        let mut hover = state.borrow_mut();
        hover.busy = false;
        let Some(term) = weak.upgrade() else { return };
        if hover.vte_rows_stale.get() {
            return;
        }
        let current = hover.position.and_then(|(x, y)| {
            terminal_file_candidate(&term, &candidate_regex, x, y)
                .map(|raw| (raw, terminal_current_dir(&term, &pid)))
        });
        if current != key || hover.key != key {
            return;
        }
        hover.checked_at = Some(Instant::now());
        if hover.matched != matched {
            hover.clear_match(&term);
        }
        if let Some(raw) = matched.filter(|_| hover.matched.is_none()) {
            // Register only the validated token, never a broad extension match.
            let pattern = format!(
                r#"(?<![^\s<>"'`(]){}(?=\.*(?:[\s<>"'`:),;!?]|$))"#,
                escape_pcre_literal(&raw)
            );
            if let Ok(regex) = vte::Regex::for_match(&pattern, URL_REGEX_COMPILE_FLAGS) {
                reset_terminal_link_matches(&term);
                let tag = term.match_add_regex(&regex, 0);
                term.match_set_cursor_name(tag, "pointer");
                hover.matched = Some(raw);
                refresh_terminal_link_hint(&term, hover.position);
            }
        }
    });
}

/// VTE before 0.80 looks a point up in the rows it cached at its last draw, so
/// a check made after a scroll can read past them and crash (VTE issue 2829).
fn vte_point_checks_need_a_draw() -> bool {
    // SAFETY: plain version getters.
    let version = unsafe {
        (
            vte::ffi::vte_get_major_version(),
            vte::ffi::vte_get_minor_version(),
        )
    };
    version < (0, 80)
}

/// Marks the rows stale until a frame has drawn the terminal again.
fn track_vte_row_cache(term: &vte::Terminal, stale: Rc<Cell<bool>>) {
    if !vte_point_checks_need_a_draw() {
        return;
    }
    let ticks = Rc::new(Cell::new(0u8));
    let mark = Rc::new(move |term: &vte::Terminal| {
        stale.set(true);
        // The first tick comes before that frame draws the terminal, the second after.
        if ticks.replace(2) == 0 {
            let stale = stale.clone();
            let ticks = ticks.clone();
            term.add_tick_callback(move |_, _| {
                ticks.set(ticks.get() - 1);
                if ticks.get() > 0 {
                    return glib::ControlFlow::Continue;
                }
                stale.set(false);
                glib::ControlFlow::Break
            });
        }
    });
    if let Some(adjustment) = term.vadjustment() {
        let weak = term.downgrade();
        let mark = mark.clone();
        adjustment.connect_value_changed(move |_| {
            if let Some(term) = weak.upgrade() {
                mark(&term);
            }
        });
    }
    term.connect_contents_changed({
        let mark = mark.clone();
        move |term| mark(term)
    });
    term.connect_map(move |term| mark(term));
}

fn install_file_link_hover(term: &vte::Terminal, regex: vte::Regex, pid: Rc<Cell<Option<i32>>>) {
    let state = Rc::new(RefCell::new(FileLinkHover::default()));
    track_vte_row_cache(term, state.borrow().vte_rows_stale.clone());
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = term.downgrade();
    let hover = state.clone();
    let motion_regex = regex.clone();
    motion.connect_motion(move |_, x, y| {
        let mut hover = hover.borrow_mut();
        hover.position = Some((x, y));
        // Drop the previous hint before VTE handles motion onto another token.
        if let Some(term) = weak.upgrade().filter(|_| !hover.vte_rows_stale.get()) {
            if let Some((matched, _)) = hover.key.as_ref() {
                let current = terminal_file_candidate(&term, &motion_regex, x, y);
                if current.as_deref() != Some(matched) {
                    hover.clear_match(&term);
                    hover.key = None;
                    hover.checked_at = None;
                }
            }
        }
    });
    let weak = term.downgrade();
    let hover = state.clone();
    motion.connect_enter(move |_, x, y| {
        hover.borrow_mut().position = Some((x, y));
        if hover.borrow().timer.is_some() {
            return;
        }
        let weak = weak.clone();
        let state = hover.clone();
        let regex = regex.clone();
        let pid = pid.clone();
        // Only the hovered terminal polls; one bounded read at a time, including negative results.
        let timer = glib::timeout_add_local(Duration::from_millis(75), move || {
            let Some(term) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if state.borrow().position.is_none() {
                return glib::ControlFlow::Break;
            }
            refresh_file_link_hover(&term, &regex, &pid, &state);
            glib::ControlFlow::Continue
        });
        hover.borrow_mut().timer = Some(timer);
    });
    let weak = term.downgrade();
    motion.connect_leave(move |_| {
        let mut hover = state.borrow_mut();
        hover.position = None;
        if let Some(timer) = hover.timer.take() {
            timer.remove();
        }
        hover.key = None;
        hover.checked_at = None;
        if let Some(term) = weak.upgrade() {
            hover.clear_match(&term);
        }
    });
    term.add_controller(motion);
}

fn install_url_link_handling(
    term: &vte::Terminal,
    pane_id: PaneId,
    is_ssh: bool,
    pid: Rc<Cell<Option<i32>>>,
    on_open_url: Rc<RefCell<dyn FnMut(PaneId, String)>>,
    on_open_image: Rc<RefCell<dyn FnMut(PaneId, PathBuf)>>,
    on_open_markdown: Rc<RefCell<dyn FnMut(PaneId, PathBuf)>>,
    on_open_editor: Rc<RefCell<dyn FnMut(PaneId, PathBuf)>>,
    last_selection: Rc<RefCell<Option<String>>>,
) {
    reset_terminal_link_matches(term);

    let file_regex = vte::Regex::for_match(FILE_PATH_REGEX_PATTERN, URL_REGEX_COMPILE_FLAGS)
        .expect("static terminal file regex");
    if !is_ssh {
        install_file_link_hover(term, file_regex.clone(), pid.clone());
    }

    // 2) Left-click gesture. Keep it out of capture phase so VTE's keyboard
    //    IMContext stays on the same path as a plain terminal widget.
    //
    //    The key trap: GtkGestureSingle automatically claims its sequence on
    //    button-press. If we do nothing, that event never reaches other
    //    controllers such as VTE selection drag, so text selection breaks.
    //
    //    Fix: when Ctrl is not held, explicitly set the sequence to Denied so
    //    VTE's selection gesture can claim it. Keep it Claimed only for
    //    Ctrl-clicks so selection does not start.
    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_PRIMARY);
    click.set_propagation_phase(gtk::PropagationPhase::Bubble);
    let activation = Rc::new(RefCell::new(TerminalClickActivation::default()));

    let term_widget = term.downgrade();
    let activation_for_press = activation.clone();
    click.connect_pressed(move |gesture, _n_press, x, y| {
        let Some(term_widget) = term_widget.upgrade() else {
            return;
        };
        #[cfg(target_os = "macos")]
        focus_native_terminal(&term_widget);
        activation_for_press.borrow_mut().clear();
        // A new primary press starts a fresh interaction: drop the stale
        // selection snapshot so Copy never resurrects text from a selection the
        // user has moved on from. A drag re-populates it via `selection-changed`.
        *last_selection.borrow_mut() = None;

        let modifiers = gesture
            .current_event()
            .map(|e| e.modifier_state())
            .unwrap_or_else(gtk::gdk::ModifierType::empty);
        if !modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK) {
            // Release our sequence so VTE selection drag can handle the same
            // button-press. Otherwise GestureSingle's auto-claim blocks
            // selection permanently.
            gesture.set_state(gtk::EventSequenceState::Denied);
            return;
        }

        // Prefer OSC 8 hyperlinks, where the URL is attached by escape
        // sequence, then fall back to regex matches. Links produced by ls,
        // git, or build tools that support OSC 8 should win.
        let link = term_widget
            .check_hyperlink_at(x, y)
            .map(|g| TerminalClickTarget::Url(g.to_string()))
            .or_else(|| {
                let (m, _) = term_widget.check_match_at(x, y);
                let raw = m.map(|g| g.to_string())?;
                if raw.contains("://") {
                    Some(TerminalClickTarget::Url(raw))
                } else if !is_ssh {
                    Some(TerminalClickTarget::File {
                        candidate: terminal_file_candidate(&term_widget, &file_regex, x, y)?,
                        matched: raw,
                        cwd: terminal_current_dir(&term_widget, &pid),
                    })
                } else {
                    None
                }
            });

        tracing::debug!(?link, x, y, "terminal Ctrl-click target");
        let Some(link) = link else {
            // Ctrl was held, but the click was not on a URL. Treat it as a
            // selection attempt and release the sequence so VTE features such
            // as Ctrl+drag block selection still work.
            gesture.set_state(gtk::EventSequenceState::Denied);
            return;
        };
        let link = match link {
            TerminalClickTarget::Url(raw) => {
                let url = trim_url_trailing(&raw);
                if !terminal_url_allowed(&url, is_ssh) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                TerminalClickTarget::Url(url)
            }
            other => other,
        };
        activation_for_press
            .borrow_mut()
            .press(link, modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK));
        // Claim now so VTE does not begin a selection, but defer opening until
        // button release. On macOS, presenting a viewer during button press
        // lets the matching release return focus to the terminal window.
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });

    let release = gtk::EventControllerLegacy::new();
    release.set_propagation_phase(gtk::PropagationPhase::Capture);
    let stop_edge_sync = keep_drag_selection_on_repaint(term);
    let term_widget = term.downgrade();
    let click_for_release = click.clone();
    release.connect_event(move |_, event| {
        if event.event_type() == gtk::gdk::EventType::GrabBroken {
            stop_edge_sync();
        }
        let Some(term_widget) = term_widget.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let button = event
            .downcast_ref::<gtk::gdk::ButtonEvent>()
            .map(|event| event.button());
        if !is_primary_button_release(event.event_type(), button) {
            return glib::Propagation::Proceed;
        }
        stop_edge_sync();
        let Some(pending) = activation.borrow_mut().release() else {
            return glib::Propagation::Proceed;
        };
        // URL handling can consume release before the bubble gesture sees it.
        click_for_release.reset();
        match pending.target {
            TerminalClickTarget::File { candidate, matched, cwd } => {
                let on_open_url = on_open_url.clone();
                let on_open_image = on_open_image.clone();
                let on_open_markdown = on_open_markdown.clone();
                let on_open_editor = on_open_editor.clone();
                glib::spawn_future_local(async move {
                    let Some((path, kind)) = gtk::gio::spawn_blocking(move || {
                        validated_terminal_file_click(&candidate, &matched, cwd.as_deref())
                    }).await.ok().flatten() else { return };
                    tracing::debug!(?kind, path = %path.display(), "terminal file activation");
                    if kind == TerminalFileKind::Browser && !pending.shift_pressed {
                        let url = gtk::gio::File::for_path(&path).uri().to_string();
                        (on_open_url.borrow_mut())(pane_id, url);
                        return;
                    }
                    let callback = match kind {
                        TerminalFileKind::External => return crate::ui::file_browser::open_file(&path),
                        TerminalFileKind::Image => on_open_image,
                        TerminalFileKind::Markdown if pending.shift_pressed => on_open_markdown,
                        TerminalFileKind::Browser | TerminalFileKind::Markdown | TerminalFileKind::Editor => on_open_editor,
                    };
                    (callback.borrow_mut())(pane_id, path);
                });
                // Opening is asynchronous; let VTE finish the mouse sequence even if it is cancelled.
                return glib::Propagation::Proceed;
            }
            TerminalClickTarget::Url(url) => {
                if pending.shift_pressed {
                    // Ctrl+Shift+click → open in the system default browser instead of
                    // an in-app browser tab.
                    tracing::info!(%pane_id, %url, "Ctrl+Shift+click on terminal URL → open in system browser");
                    let parent = term_widget.root().and_downcast::<gtk::Window>();
                    let launcher = gtk::UriLauncher::new(&url);
                    launcher.launch(
                        parent.as_ref(),
                        gtk::gio::Cancellable::NONE,
                        |res| {
                            if let Err(e) = res {
                                tracing::warn!(error = %e, "failed to open URL in system browser");
                            }
                        },
                    );
                } else {
                    tracing::info!(%pane_id, %url, "Ctrl+click on terminal URL → open in browser tab");
                    (on_open_url.borrow_mut())(pane_id, url);
                }
            }
        }
        // Consume URL releases before they can return focus to the terminal window.
        glib::Propagation::Stop
    });
    term.add_controller(click);
    term.add_controller(release);
}

/// Make VTE redraw the inline IME preedit string (a composing Hangul
/// syllable, Japanese kana, Chinese pinyin, …) on every keystroke, even
/// when the foreground app has hidden the terminal cursor.
///
/// VTE paints the preedit unconditionally in `paint_im_preedit_string()`,
/// but it only *schedules* that repaint from `invalidate_cursor_once()`,
/// which early-returns whenever DECTCEM is off (cursor hidden, `\x1b[?25l`).
/// Claude Code renders its own cursor and keeps the terminal cursor hidden
/// for the entire lifetime of its input box, so each composing keystroke
/// updates the preedit buffer without ever queuing a frame: the syllable
/// only becomes visible when unrelated output (a commit echo, Space) forces
/// a redraw. The result is that `ㅇ`/`아`/`안` never show while composing and
/// Backspace decompose is invisible too. Ghostty invalidates preedit
/// independently of cursor visibility, which is why the same Claude session
/// composes Hangul correctly there; Codex keeps the cursor visible so VTE's
/// own invalidation already fires.
///
/// Fix: attach a capture-phase `EventControllerKey` to the Overlay (an
/// ancestor of the VTE widget). Capture phase visits ancestors before the
/// focused VTE consumes the key, so it observes every key — including the
/// letter / jamo / Backspace keys IBus swallows for composition. It returns
/// `Proceed` for those keys so VTE's IM path is unchanged; only Shift+Enter is
/// consumed here because that terminal-only sequence must not become a global
/// app accelerator that steals the same chord from editors and browser tabs. The
/// immediate `queue_draw` covers the synchronous IBus path
/// (`IBUS_ENABLE_SYNC_MODE=1`, enabled by default outside WSL); a short
/// follow-up redraw covers async input methods (fcitx, IBus without sync) whose
/// `preedit-changed` lands just after the key event. When the cursor is
/// visible (a normal shell, Codex, vim) the redraw is redundant with VTE's
/// own invalidation and harmless — it is paced by human keystrokes, not
/// terminal output.
fn install_terminal_key_capture(container: &gtk::Overlay, term: &vte::Terminal) {
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let term_widget = term.clone();
    let redraw_pending = Rc::new(Cell::new(false));
    key.connect_key_pressed(move |_, keyval, _keycode, state| {
        if !term_widget.has_focus() {
            return glib::Propagation::Proceed;
        }
        if is_shift_enter(keyval, state) {
            feed_after_preedit_commit(&term_widget, INSERT_NEWLINE_BYTES);
            return glib::Propagation::Stop;
        }
        term_widget.queue_draw();
        if !redraw_pending.replace(true) {
            let term_follow = term_widget.downgrade();
            let redraw_pending = redraw_pending.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
                redraw_pending.set(false);
                if let Some(term) = term_follow.upgrade().filter(|term| term.has_focus()) {
                    term.queue_draw();
                }
            });
        }
        glib::Propagation::Proceed
    });
    container.add_controller(key);
}

fn is_shift_enter(keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::ModifierType;

    let modifiers = state
        & (ModifierType::SHIFT_MASK
            | ModifierType::CONTROL_MASK
            | ModifierType::ALT_MASK
            | ModifierType::SUPER_MASK
            | ModifierType::META_MASK);
    modifiers == ModifierType::SHIFT_MASK
        && matches!(
            keyval,
            gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter | gtk::gdk::Key::ISO_Enter
        )
}

/// Feed `bytes` after committing any active IME preedit, preserving the order
/// of a composing CJK syllable followed by Shift+Enter.
fn feed_after_preedit_commit(term: &vte::Terminal, bytes: &'static [u8]) {
    scroll_terminal_to_bottom(term);
    if !insert_newline_needs_preedit_commit_ordering() {
        term.feed_child(bytes);
        return;
    }

    let widget = term.clone();
    let done = Rc::new(Cell::new(false));
    let handler_id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));

    {
        let done = done.clone();
        let hid = handler_id.clone();
        let id = term.connect_commit(move |term, _text, _size| {
            if done.replace(true) {
                return;
            }
            let term_after_commit = term.clone();
            glib::idle_add_local_once(move || term_after_commit.feed_child(bytes));
            if let Some(id) = hid.borrow_mut().take() {
                term.disconnect(id);
            }
        });
        *handler_id.borrow_mut() = Some(id);
    }

    flush_pending_preedit(&widget);

    let done_fallback = done.clone();
    let handler_fallback = handler_id.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(20), move || {
        if done_fallback.replace(true) {
            return;
        }
        widget.feed_child(bytes);
        if let Some(id) = handler_fallback.borrow_mut().take() {
            widget.disconnect(id);
        }
    });
}

/// WSLg can lose plain Ctrl+C before VTE turns it into the terminal VINTR byte.
/// Keep terminal semantics by feeding ETX directly, while leaving Ctrl+Shift+C
/// available for Copy.
fn install_wsl_ctrl_c_interrupt_passthrough(container: &gtk::Overlay, term: &vte::Terminal) {
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let term_widget = term.clone();
    key.connect_key_pressed(move |_, keyval, _keycode, state| {
        if !term_widget.has_focus() {
            return glib::Propagation::Proceed;
        }
        if !is_plain_ctrl_c(keyval, state) {
            return glib::Propagation::Proceed;
        }
        scroll_terminal_to_bottom(&term_widget);
        term_widget.feed_child(b"\x03");
        glib::Propagation::Stop
    });
    container.add_controller(key);
}

fn is_plain_ctrl_c(keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::ModifierType;

    let relevant = state
        & (ModifierType::CONTROL_MASK
            | ModifierType::ALT_MASK
            | ModifierType::SHIFT_MASK
            | ModifierType::SUPER_MASK
            | ModifierType::META_MASK);
    relevant == ModifierType::CONTROL_MASK
        && keyval.to_unicode().is_some_and(|ch| ch == 'c' || ch == 'C')
}

/// WSLg's IBus path can drop Shift+Tab before VTE encodes it. Capture it
/// on the terminal's ancestor, preserving preedit before sending xterm's
/// back-tab sequence (used by Claude Code to cycle permission modes).
/// Installed only under WSL; other platforms keep VTE's native handling.
fn install_wsl_shift_tab_passthrough(container: &gtk::Overlay, term: &vte::Terminal) {
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let term_widget = term.clone();
    key.connect_key_pressed(move |_, keyval, _keycode, state| {
        if !term_widget.has_focus() || !is_plain_shift_tab(keyval, state) {
            return glib::Propagation::Proceed;
        }
        feed_after_preedit_commit(&term_widget, b"\x1b[Z");
        glib::Propagation::Stop
    });
    container.add_controller(key);
}

fn is_plain_shift_tab(keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::{Key, ModifierType};

    let modifiers = state
        & (ModifierType::SHIFT_MASK
            | ModifierType::CONTROL_MASK
            | ModifierType::ALT_MASK
            | ModifierType::SUPER_MASK
            | ModifierType::HYPER_MASK
            | ModifierType::META_MASK);
    // ISO_Left_Tab already denotes back-tab; some event paths consume Shift.
    (keyval == Key::Tab && modifiers == ModifierType::SHIFT_MASK)
        || (keyval == Key::ISO_Left_Tab
            && (modifiers.is_empty() || modifiers == ModifierType::SHIFT_MASK))
}

/// Recover Shift+symbol keys that the ibus sync-mode path swallows while
/// a Korean (ibus-hangul) input mode is active.
///
/// Symptom: with `GTK_IM_MODULE=ibus` + `IBUS_ENABLE_SYNC_MODE=1` (both
/// forced on the Ubuntu/IBus terminal path), pressing `?` (Shift+`/`) —
/// or other Shift+symbol combos — in Korean mode types nothing.
/// ibus-hangul correctly declines the non-jamo key, but the
/// synchronously-forwarded event never reaches the PTY.
///
/// Fix: at the container capture phase — the same safe vantage point as
/// [`install_terminal_key_capture`], never a capture controller
/// directly on VTE (which would suppress inline Hangul preedit) — feed
/// the layout-resolved character straight to the PTY, committing any
/// pending preedit first so a half-composed syllable lands before the
/// symbol rather than after it. Scoped to keys whose only modifier is
/// Shift and whose resolved character is ASCII punctuation, so jamo
/// (letters, including Shift+letter double consonants) and Ctrl/Alt
/// bindings are untouched.
fn install_ibus_shifted_symbol_passthrough(container: &gtk::Overlay, term: &vte::Terminal) {
    use gtk::gdk::ModifierType;
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let term_widget = term.clone();
    key.connect_key_pressed(move |_, keyval, _keycode, state| {
        if !term_widget.has_focus() {
            return glib::Propagation::Proceed;
        }
        let relevant = state
            & (ModifierType::CONTROL_MASK | ModifierType::ALT_MASK | ModifierType::SHIFT_MASK);
        if relevant != ModifierType::SHIFT_MASK {
            return glib::Propagation::Proceed;
        }
        let Some(ch) = keyval.to_unicode() else {
            return glib::Propagation::Proceed;
        };
        if !ch.is_ascii_punctuation() {
            return glib::Propagation::Proceed;
        }
        // Commit any in-progress Hangul syllable, then feed the symbol so
        // ordering stays correct (e.g. "안?" not "?안").
        flush_pending_preedit(&term_widget);
        scroll_terminal_to_bottom(&term_widget);
        let mut buf = [0u8; 4];
        term_widget.feed_child(ch.encode_utf8(&mut buf).as_bytes());
        glib::Propagation::Stop
    });
    container.add_controller(key);
}

/// Force VTE's internal IMContext to commit any pending preedit text
/// (e.g. a Hangul syllable still being composed) to the PTY before
/// we inject a bypass byte. Without this, the 22.04 Flatpak IBus
/// path emits the bypass byte ahead of the deferred preedit commit,
/// so "안녕?" arrives at the foreground app as "안?녕".
///
/// VTE does not expose its IMContext, so the only public-API hook
/// that triggers a commit is a focus cycle on the widget — the
/// IMContext flushes preedit on focus-out by GTK convention. The
/// cycle defocuses the parent window then immediately re-grabs
/// focus on the terminal, which is fast enough to leave the cursor
/// blink and selection state visually unchanged but does run the
/// IMContext's commit handler in between.
fn flush_pending_preedit(term: &vte::Terminal) {
    let Some(root) = term.root() else {
        return;
    };
    let Some(window) = root.dynamic_cast_ref::<gtk::Window>() else {
        return;
    };
    let previous = PREEDIT_FOCUS_CYCLE.replace(true);
    gtk::prelude::GtkWindowExt::set_focus(window, gtk::Widget::NONE);
    term.grab_focus();
    PREEDIT_FOCUS_CYCLE.set(previous);
}

/// True when the active GTK IM module is the ibus immodule — the only
/// configuration with the asynchronous-commit ordering hazard the Enter
/// handler below works around. `main.rs` forces `GTK_IM_MODULE=ibus`
/// when ibus is reachable, so reading the env here reflects that choice.
fn ibus_im_module_active() -> bool {
    std::env::var("GTK_IM_MODULE")
        .map(|m| m.trim() == "ibus")
        .unwrap_or(false)
}

fn insert_newline_needs_preedit_commit_ordering() -> bool {
    insert_newline_needs_preedit_commit_ordering_for(
        ibus_im_module_active(),
        cfg!(target_os = "macos"),
    )
}

fn insert_newline_needs_preedit_commit_ordering_for(ibus_active: bool, macos: bool) -> bool {
    ibus_active || macos
}

/// Submit Enter as a carriage return, but only *after* any IME syllable
/// still in preedit (e.g. a composing Hangul block) has been committed
/// to the PTY. Otherwise the newline overtakes the asynchronous commit
/// and the last syllable lands on the next line: typing "안녕하세요" and
/// pressing Enter while "요" is still composing produces "안녕하세\n요"
/// instead of "안녕하세요\n".
///
/// `IBUS_ENABLE_SYNC_MODE=1` alone does not order this on GTK4 + VTE, and
/// feeding CR straight after `flush_pending_preedit` races the commit on
/// both the native (24.04) and Flatpak (22.04) paths.
///
/// Mechanism: intercept a plain Enter, force the pending syllable to
/// commit (focus-cycle flush), and arm a one-shot. VTE writes committed
/// bytes to the child during the `commit` emission, so queuing CR from
/// that handler — on an idle tick, after the emission returns — orders
/// it behind the syllable no matter how VTE sequences feed-vs-emit. A
/// short timeout fallback submits a bare Enter when nothing is composing
/// (no commit fires) or for an IM that does not commit on focus-out.
///
/// Uses a `ShortcutController` (fires only on the Enter keysyms), not a
/// blanket capture `EventControllerKey`, so every other key — including
/// the jamo keys IBus needs during composition — reaches VTE untouched.
fn install_enter_preedit_commit_ordering(term: &vte::Terminal) {
    let armed = Rc::new(Cell::new(false));

    {
        let armed = armed.clone();
        term.connect_commit(move |t, _text, _size| {
            if armed.replace(false) {
                let t = t.clone();
                glib::idle_add_local_once(move || t.feed_child(b"\r"));
            }
        });
    }

    let controller = gtk::ShortcutController::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.set_scope(gtk::ShortcutScope::Local);

    let term_widget = term.downgrade();
    let armed_action = armed.clone();
    let action = gtk::CallbackAction::new(move |_, _| {
        let Some(term_widget) = term_widget.upgrade() else {
            return glib::Propagation::Proceed;
        };
        scroll_terminal_to_bottom(&term_widget);
        armed_action.set(true);
        flush_pending_preedit(&term_widget);
        let t = term_widget.clone();
        let armed_fb = armed_action.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(20), move || {
            if armed_fb.replace(false) {
                t.feed_child(b"\r");
            }
        });
        glib::Propagation::Stop
    });

    for keyval in [
        gtk::gdk::Key::Return,
        gtk::gdk::Key::ISO_Enter,
        gtk::gdk::Key::KP_Enter,
    ] {
        let trigger = gtk::KeyvalTrigger::new(keyval, gtk::gdk::ModifierType::empty());
        controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action.clone())));
    }

    term.add_controller(controller);
}

/// Pastes dropped text, such as a selection dragged out of a chat, like a clipboard paste.
/// Only copy drops are taken; tab and file moves inside Flowmux stay with their own targets.
fn install_text_drop(term: &vte::Terminal) {
    let drop = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::COPY);
    drop.connect_drop(|target, value, _, _| {
        let (Some(term), Ok(text)) = (
            target.widget().and_downcast::<vte::Terminal>(),
            value.get::<String>(),
        ) else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        scroll_terminal_to_bottom(&term);
        term.paste_text(&text);
        term.grab_focus();
        true
    });
    term.add_controller(drop);
}

/// Snap back to live output before direct PTY writes and clipboard paste, which
/// bypass VTE's `scroll-on-keystroke` key handler.
fn scroll_terminal_to_bottom(term: &vte::Terminal) {
    if let Some(adj) = term.vadjustment() {
        let bottom = adj.upper() - adj.page_size();
        if adj.value() < bottom {
            adj.set_value(bottom);
        }
    }
}

fn adjustment_has_scrollable_range(lower: f64, upper: f64, page_size: f64) -> bool {
    upper > lower + page_size.max(1.0)
}

fn terminal_adjustment_has_scrollback(adj: &gtk::Adjustment) -> bool {
    adjustment_has_scrollable_range(adj.lower(), adj.upper(), adj.page_size())
}

fn sync_terminal_scrollbar_visibility(
    scrollbar: &gtk::Scrollbar,
    enabled: bool,
    force_visible: bool,
) {
    let adj = scrollbar.adjustment();
    scrollbar.set_visible(force_visible || (enabled && terminal_adjustment_has_scrollback(&adj)));
}

fn sync_terminal_scrollbar_adjustment(
    term: &vte::Terminal,
    scrollbar: &gtk::Scrollbar,
    enabled: &Rc<Cell<bool>>,
    force_visible: &Rc<Cell<bool>>,
    watched_adjustment: &Rc<RefCell<Option<gtk::Adjustment>>>,
) {
    if let Some(adj) = term.vadjustment() {
        if scrollbar.adjustment().as_ptr() != adj.as_ptr() {
            scrollbar.set_adjustment(Some(&adj));
        }

        let already_watching = {
            let watched = watched_adjustment.borrow();
            watched
                .as_ref()
                .is_some_and(|watched| watched.as_ptr() == adj.as_ptr())
        };
        if !already_watching {
            let scrollbar_for_changed = scrollbar.downgrade();
            let enabled_for_changed = enabled.clone();
            let force_visible_for_changed = force_visible.clone();
            adj.connect_changed(move |_| {
                if let Some(scrollbar) = scrollbar_for_changed.upgrade() {
                    sync_terminal_scrollbar_visibility(
                        &scrollbar,
                        enabled_for_changed.get(),
                        force_visible_for_changed.get(),
                    );
                }
            });
            *watched_adjustment.borrow_mut() = Some(adj);
        }
    }

    sync_terminal_scrollbar_visibility(scrollbar, enabled.get(), force_visible.get());
}

fn install_terminal_scrollbar_adjustment_sync(
    term: &vte::Terminal,
    scrollbar: &gtk::Scrollbar,
    enabled: Rc<Cell<bool>>,
    force_visible: Rc<Cell<bool>>,
) {
    let watched_adjustment = Rc::new(RefCell::new(None::<gtk::Adjustment>));
    sync_terminal_scrollbar_adjustment(
        term,
        scrollbar,
        &enabled,
        &force_visible,
        &watched_adjustment,
    );

    let scrollbar_for_notify = scrollbar.clone();
    let enabled_for_notify = enabled.clone();
    let force_visible_for_notify = force_visible.clone();
    let watched_for_notify = watched_adjustment.clone();
    term.connect_vadjustment_notify(move |term| {
        sync_terminal_scrollbar_adjustment(
            term,
            &scrollbar_for_notify,
            &enabled_for_notify,
            &force_visible_for_notify,
            &watched_for_notify,
        );
    });

    let scrollbar_for_realize = scrollbar.clone();
    let enabled_for_realize = enabled.clone();
    let force_visible_for_realize = force_visible.clone();
    let watched_for_realize = watched_adjustment.clone();
    term.connect_realize(move |term| {
        sync_terminal_scrollbar_adjustment(
            term,
            &scrollbar_for_realize,
            &enabled_for_realize,
            &force_visible_for_realize,
            &watched_for_realize,
        );
    });

    let term_for_idle = term.clone();
    let scrollbar_for_idle = scrollbar.clone();
    glib::idle_add_local_once(move || {
        sync_terminal_scrollbar_adjustment(
            &term_for_idle,
            &scrollbar_for_idle,
            &enabled,
            &force_visible,
            &watched_adjustment,
        );
    });
}

fn install_shift_arrow_cursor_move(term: &vte::Terminal) {
    let controller = gtk::ShortcutController::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.set_scope(gtk::ShortcutScope::Local);

    let bindings: &[(gtk::gdk::Key, &'static [u8])] = &[
        (gtk::gdk::Key::Left, b"\x1b[D"),
        (gtk::gdk::Key::KP_Left, b"\x1b[D"),
        (gtk::gdk::Key::Right, b"\x1b[C"),
        (gtk::gdk::Key::KP_Right, b"\x1b[C"),
    ];

    for (keyval, bytes) in bindings {
        let term_widget = term.downgrade();
        let bytes: &'static [u8] = bytes;
        let action = gtk::CallbackAction::new(move |_, _| {
            let Some(term_widget) = term_widget.upgrade() else {
                return glib::Propagation::Proceed;
            };
            scroll_terminal_to_bottom(&term_widget);
            term_widget.feed_child(bytes);
            glib::Propagation::Stop
        });
        let trigger = gtk::KeyvalTrigger::new(*keyval, gtk::gdk::ModifierType::SHIFT_MASK);
        controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
    }

    term.add_controller(controller);
}

/// Legacy smart paging for PgUp / PgDn / Shift+PgUp / Shift+PgDn.
///
/// VTE's default binding for plain PgUp/Dn is to send the cursor-key
/// escape `\x1b[5~` / `\x1b[6~` to the PTY. In a regular shell prompt
/// bash's readline binds those to `history-search-backward` /
/// `history-search-forward` — visually the same as Up/Down arrow,
/// which is not what users expect from PgUp/Dn in a multiplexed
/// terminal. Apps that opt into mouse / alt-screen modes (tig, vim,
/// less, htop, opencode) do want the raw escape though.
///
/// Heuristic: if the VTE has scrollable history (vadjustment range
/// extends past the visible page), scroll the viewport by one page;
/// otherwise forward the same escape VTE would have sent so the
/// foreground app receives the key. Shift+PgUp/Dn always scrolls —
/// the user has signaled "scroll" by holding Shift.
///
/// Disabled by default because on the Ubuntu 22.04 / IBus / GTK4 path,
/// any capture-phase key controller attached directly to VTE can prevent
/// inline Hangul preedit from being drawn. Set
/// `FLOWMUX_ENABLE_VTE_CAPTURE_KEYS=1` to restore the legacy paging hook.
fn install_smart_page_keys(term: &vte::Terminal) {
    let controller = gtk::ShortcutController::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.set_scope(gtk::ShortcutScope::Local);

    const EMPTY: gtk::gdk::ModifierType = gtk::gdk::ModifierType::empty();
    const SHIFT: gtk::gdk::ModifierType = gtk::gdk::ModifierType::SHIFT_MASK;
    let bindings: &[(gtk::gdk::Key, gtk::gdk::ModifierType, i32, bool)] = &[
        (gtk::gdk::Key::Page_Up, EMPTY, -1, false),
        (gtk::gdk::Key::Page_Down, EMPTY, 1, false),
        (gtk::gdk::Key::KP_Page_Up, EMPTY, -1, false),
        (gtk::gdk::Key::KP_Page_Down, EMPTY, 1, false),
        (gtk::gdk::Key::Page_Up, SHIFT, -1, true),
        (gtk::gdk::Key::Page_Down, SHIFT, 1, true),
        (gtk::gdk::Key::KP_Page_Up, SHIFT, -1, true),
        (gtk::gdk::Key::KP_Page_Down, SHIFT, 1, true),
    ];

    for (key, mods, direction, always_scroll) in bindings {
        let term_widget = term.downgrade();
        let direction = *direction;
        let always_scroll = *always_scroll;
        let action = gtk::CallbackAction::new(move |_, _| {
            let Some(term_widget) = term_widget.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let Some(adj) = term_widget.vadjustment() else {
                let bytes: &[u8] = if direction < 0 {
                    b"\x1b[5~"
                } else {
                    b"\x1b[6~"
                };
                term_widget.feed_child(bytes);
                return glib::Propagation::Stop;
            };
            let upper = adj.upper();
            let page = adj.page_size().max(1.0);
            let has_scrollback =
                adjustment_has_scrollable_range(adj.lower(), upper, adj.page_size());
            if !always_scroll && !has_scrollback {
                // Alt-screen / empty scrollback: forward the legacy
                // PgUp/Dn escape so foreground apps (tig, vim, less,
                // htop) can page their own buffer. This action already
                // owns the capture-phase decision, so forwarding the
                // exact VTE byte sequence preserves the native outcome.
                let bytes: &[u8] = if direction < 0 {
                    b"\x1b[5~"
                } else {
                    b"\x1b[6~"
                };
                term_widget.feed_child(bytes);
                return glib::Propagation::Stop;
            }
            let mut target = adj.value() + (direction as f64) * page;
            if target < adj.lower() {
                target = adj.lower();
            }
            let max = (upper - page).max(adj.lower());
            if target > max {
                target = max;
            }
            adj.set_value(target);
            glib::Propagation::Stop
        });
        let trigger = gtk::KeyvalTrigger::new(*key, *mods);
        controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
    }

    term.add_controller(controller);
}

/// Work around IBus daemon paths that silently drop plain navigation /
/// editing keys during Hangul preedit. This was first needed for the
/// Ubuntu 22.04 host + GNOME 48 Flatpak runtime path, and WSLg's IBus
/// portal path shows the same symptom for BackSpace/Delete in Korean
/// mode. The deciding reproducer was that the same keys with `Ctrl`
/// held down worked fine on the same setup — Ctrl takes the event past
/// GTK's IM filter without involving IBus at all.
///
/// Approach: install a capture-phase `ShortcutController` on the VTE
/// widget for the affected plain keys. When one matches we feed a
/// normal-mode terminal byte sequence straight to the PTY and consume
/// the event so VTE's own IM-aware handler never sees it. `flowmuxctl
/// pty-tee` observes smkx/rmkx on the terminal output side and
/// rewrites cursor keys to application mode when foreground programs
/// such as tig request it.
///
/// The bypass only consumes plain non-character keys IBus would forward
/// (and drop) anyway, so it does not starve composition: letters,
/// digits, punctuation and Space still reach IBus and compose normally,
/// and the inline preedit stays visible (drawn by
/// `install_terminal_key_capture`). An earlier attempt to gate
/// this whole bypass behind `FLOWMUX_ENABLE_IBUS_NAV_WORKAROUND=1` and
/// rely on `IBUS_ENABLE_SYNC_MODE=1` instead regressed every edit/nav
/// key on the 22.04 host, because sync mode never fixed the drop
/// (confirmed standalone) — so the bypass is on by default in Flatpak.
///
/// What is intentionally **not** intercepted:
///   * Space. Its natural role inside IBus is "commit the current
///     preedit + insert space", and bypassing it would feed bare
///     0x20 to the PTY without committing the Korean syllable,
///     dropping the user's text on the floor.
///   * Letter / number / punctuation keys. IBus needs to see them
///     for preedit; bypassing them made Claude show only committed
///     syllables instead of the in-progress Hangul composition.
///
/// BackSpace / Delete / KP_Delete ARE intercepted — otherwise the 22.04
/// daemon-path drops them in Hangul mode and deletion stalls. See the
/// inline note at their `bind_key` calls; they rely on
/// `flush_pending_preedit` to commit any composing syllable first. Enter
/// is handled separately by `install_enter_preedit_commit_ordering`.
///
/// Active when, and `FLOWMUX_NO_IBUS_NAV_WORKAROUND=1` overrides:
///   * running inside a Flatpak sandbox (`/.flatpak-info` exists), or
///   * running under WSL/WSLg, or
///   * `FLOWMUX_ENABLE_IBUS_NAV_WORKAROUND=1` is set (force-on elsewhere).
fn flatpak_ibus_bypass_bytes(keyval: gtk::gdk::Key) -> Option<&'static [u8]> {
    use gtk::gdk::Key;

    if keyval == Key::Tab {
        Some(b"\t")
    } else if keyval == Key::Escape {
        Some(b"\x1b")
    } else if keyval == Key::BackSpace {
        Some(b"\x7f")
    } else if keyval == Key::Delete || keyval == Key::KP_Delete {
        Some(b"\x1b[3~")
    } else if keyval == Key::Left || keyval == Key::KP_Left {
        Some(b"\x1b[D")
    } else if keyval == Key::Right || keyval == Key::KP_Right {
        Some(b"\x1b[C")
    } else if keyval == Key::Up || keyval == Key::KP_Up {
        Some(b"\x1b[A")
    } else if keyval == Key::Down || keyval == Key::KP_Down {
        Some(b"\x1b[B")
    } else if keyval == Key::Home || keyval == Key::KP_Home {
        Some(b"\x1b[H")
    } else if keyval == Key::End || keyval == Key::KP_End {
        Some(b"\x1b[F")
    } else if keyval == Key::Page_Up || keyval == Key::KP_Page_Up {
        Some(b"\x1b[5~")
    } else if keyval == Key::Page_Down || keyval == Key::KP_Page_Down {
        Some(b"\x1b[6~")
    } else if keyval == Key::Insert {
        Some(b"\x1b[2~")
    } else if keyval == Key::F1 {
        Some(b"\x1bOP")
    } else if keyval == Key::F2 {
        Some(b"\x1bOQ")
    } else if keyval == Key::F3 {
        Some(b"\x1bOR")
    } else if keyval == Key::F4 {
        Some(b"\x1bOS")
    } else if keyval == Key::F5 {
        Some(b"\x1b[15~")
    } else if keyval == Key::F6 {
        Some(b"\x1b[17~")
    } else if keyval == Key::F7 {
        Some(b"\x1b[18~")
    } else if keyval == Key::F8 {
        Some(b"\x1b[19~")
    } else if keyval == Key::F9 {
        Some(b"\x1b[20~")
    } else if keyval == Key::F10 {
        Some(b"\x1b[21~")
    } else if keyval == Key::F11 {
        Some(b"\x1b[23~")
    } else if keyval == Key::F12 {
        Some(b"\x1b[24~")
    } else {
        None
    }
}

fn should_install_ibus_nav_workaround(
    disable_env_present: bool,
    enable_env_present: bool,
    in_flatpak: bool,
    running_under_wsl: bool,
) -> bool {
    !disable_env_present && (in_flatpak || running_under_wsl || enable_env_present)
}

fn install_ibus_nav_workaround(term: &vte::Terminal, smart_page_enabled: bool) {
    if !should_install_ibus_nav_workaround(
        std::env::var_os("FLOWMUX_NO_IBUS_NAV_WORKAROUND").is_some(),
        crate::platform::env_flag_enabled("FLOWMUX_ENABLE_IBUS_NAV_WORKAROUND"),
        flowmux_config::paths::is_flatpak_sandbox(),
        crate::platform::running_under_wsl(),
    ) {
        return;
    }

    let controller = gtk::ShortcutController::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.set_scope(gtk::ShortcutScope::Local);

    let bind = |keyval: gtk::gdk::Key, bytes: &'static [u8]| {
        let term_widget = term.downgrade();
        let action = gtk::CallbackAction::new(move |_, _| {
            let Some(term_widget) = term_widget.upgrade() else {
                return glib::Propagation::Proceed;
            };
            scroll_terminal_to_bottom(&term_widget);
            flush_pending_preedit(&term_widget);
            term_widget.feed_child(bytes);
            glib::Propagation::Stop
        });
        let trigger = gtk::KeyvalTrigger::new(keyval, gtk::gdk::ModifierType::empty());
        controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
    };
    let bind_key = |keyval: gtk::gdk::Key| {
        if let Some(bytes) = flatpak_ibus_bypass_bytes(keyval) {
            bind(keyval, bytes);
        }
    };

    // Normal-mode xterm encodings. `flowmuxctl pty-tee` adjusts the
    // cursor-key subset to application mode while DECCKM is active.
    //
    // BackSpace / Delete (and KP_Delete) ARE bypassed. The 22.04 IBus
    // daemon-path drops every plain edit key it does not itself consume,
    // so once the Hangul preedit is empty (e.g. after typing 안녕하세요 the
    // last syllable is committed) BackSpace is forwarded by IBus and then
    // silently dropped — deletion of already-committed text stalls. The
    // briefly-tried alternative of letting these reach IBus under
    // `IBUS_ENABLE_SYNC_MODE=1` did not help: sync mode never fixed the
    // drop (confirmed standalone), it only enabled jamo-level decompose
    // while a syllable is still composing. Restoring the bypass trades
    // that in-preedit jamo decompose for reliable deletion: bypassing
    // BackSpace runs `flush_pending_preedit` (commits the pending
    // syllable) then sends DEL, so a composing syllable is committed and
    // removed whole, and committed text deletes one cell at a time.
    bind_key(gtk::gdk::Key::BackSpace);
    bind_key(gtk::gdk::Key::Delete);
    bind_key(gtk::gdk::Key::Tab);
    bind_key(gtk::gdk::Key::Escape);
    // Enter (Return / ISO_Enter / KP_Enter) is handled by
    // `install_enter_preedit_commit_ordering`, which also fixes its
    // commit-vs-newline ordering, so it is intentionally not bound here.
    bind_key(gtk::gdk::Key::Left);
    bind_key(gtk::gdk::Key::Right);
    bind_key(gtk::gdk::Key::Up);
    bind_key(gtk::gdk::Key::Down);
    bind_key(gtk::gdk::Key::Home);
    bind_key(gtk::gdk::Key::End);
    // Page_Up / Page_Down: when the opt-in smart-page hook owns them
    // (`FLOWMUX_ENABLE_VTE_CAPTURE_KEYS=1`) leave them to it — binding
    // them here too would double-handle the key and defeat its scroll
    // path. Otherwise bypass them so they are not dropped in Hangul mode;
    // the bytes match VTE's native escape (`\x1b[5~` / `\x1b[6~`).
    if !smart_page_enabled {
        bind_key(gtk::gdk::Key::Page_Up);
        bind_key(gtk::gdk::Key::Page_Down);
        bind_key(gtk::gdk::Key::KP_Page_Up);
        bind_key(gtk::gdk::Key::KP_Page_Down);
    }
    // Keypad variants of the same keys — some layouts (notebook + Fn,
    // X11 with NumLock off, …) report them as the KP_* keysyms even
    // when the user hits the equivalent unshifted key.
    // KP_Delete bypassed for the same reason as Delete above.
    bind_key(gtk::gdk::Key::KP_Delete);
    bind_key(gtk::gdk::Key::KP_Left);
    bind_key(gtk::gdk::Key::KP_Right);
    bind_key(gtk::gdk::Key::KP_Up);
    bind_key(gtk::gdk::Key::KP_Down);
    bind_key(gtk::gdk::Key::KP_Home);
    bind_key(gtk::gdk::Key::KP_End);
    bind_key(gtk::gdk::Key::Insert);

    // Function keys F1 .. F12 using the xterm normal-mode encoding
    // that bash / vim / less / tig / opencode all expect. F1-F4 are
    // the SS3 family (`ESC O <letter>`); F5+ are the CSI tilde
    // family (`ESC [ <digits> ~`). flowmuxctl pty-tee does not
    // rewrite these, so forwarding the literal bytes here is
    // sufficient.
    bind_key(gtk::gdk::Key::F1);
    bind_key(gtk::gdk::Key::F2);
    bind_key(gtk::gdk::Key::F3);
    bind_key(gtk::gdk::Key::F4);
    bind_key(gtk::gdk::Key::F5);
    bind_key(gtk::gdk::Key::F6);
    bind_key(gtk::gdk::Key::F7);
    bind_key(gtk::gdk::Key::F8);
    bind_key(gtk::gdk::Key::F9);
    bind_key(gtk::gdk::Key::F10);
    bind_key(gtk::gdk::Key::F11);
    bind_key(gtk::gdk::Key::F12);

    term.add_controller(controller);
}

/// argv used when the caller asks for the default shell (no explicit
/// command).
///
/// **Outside Flatpak** — run `$SHELL -l` to load the shell's login startup files.
///
/// **On macOS** — run the user's shell as a login shell too. Finder-launched
/// apps do not inherit the user's terminal PATH or UTF-8 locale, so skipping
/// shell startup files makes the first prompt plain and can leave Korean input
/// decoded under a `C` locale. The PTY env still carries flowmux's pane vars and
/// a small PATH/locale fallback for GUI launches.
///
/// **Inside Flatpak** — wrap the host shell in an inline Python
/// bridge. `flatpak-spawn --host` forwards stdin/stdout FDs to a host
/// process but cannot grant `TIOCSCTTY` on the sandbox PTY (kernel
/// keeps the in-sandbox `flatpak-spawn` as the session leader), so a
/// bare host shell starts with no controlling terminal: `tig` /
/// `vim` / `less` / `htop` and similar tools that open `/dev/tty`
/// outright fail. We worked around this several ways before, all of
/// which produced worse symptoms: `script -c …` caused a runaway
/// prompt-redraw loop through `flatpak-spawn`'s FD-forwarding pipe;
/// `setsid --ctty` got `EPERM` because the original PTY belongs to
/// another session.
///
/// The Python bridge does the job by hand and cleanly:
///
///   1. `pty.fork()` (= libc `forkpty(3)`) allocates a *fresh* PTY
///      pair on the host. `TIOCSCTTY` on a newly-created PTY always
///      succeeds, so the child shell gets full ctty + job control +
///      `/dev/tty`.
///   2. The user's actual host shell is resolved via
///      `pwd.getpwuid(os.getuid()).pw_shell`, i.e. from the host's
///      `/etc/passwd` rather than the sandbox's potentially mangled
///      `$SHELL` (which on the GNOME Platform runtime tends to
///      arrive as `/bin/sh`, putting bash into POSIX mode and
///      breaking `.bashrc`'s `export var-with-dash=…` lines).
///   3. The parent process is a tiny select loop that pumps bytes
///      between the forwarded sandbox PTY (FD 0 / FD 1) and the new
///      host PTY's master FD, plus polls `TIOCGWINSZ` to forward
///      window-resize updates. Hand-written so we don't trip the
///      same FD-forwarding edge case that broke `script(1)`.
///   4. On exit it `SIGHUP`s the shell's process group so the host
///      side is reaped when flowmux's pane goes away.
///
/// Python 3 ships with every mainstream Linux desktop and `pty` is
/// in the stdlib, so this needs no additional packages on the host.
/// Requires `--talk-name=org.freedesktop.Flatpak` in the Flatpak
/// manifest's finish-args so `flatpak-spawn` can reach the session
/// helper.
pub(super) fn default_shell_argv() -> Vec<String> {
    if flowmux_config::paths::is_flatpak_sandbox() {
        vec![
            "flatpak-spawn".into(),
            "--host".into(),
            "--watch-bus".into(),
            "--".into(),
            "python3".into(),
            "-u".into(),
            "-c".into(),
            FLATPAK_HOST_SHELL_BRIDGE.into(),
        ]
    } else {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        vec![shell, "-l".into()]
    }
}

fn prepare_terminal_child_env(extra_env: &mut Vec<(String, String)>) {
    #[cfg(target_os = "macos")]
    add_macos_gui_env_fallbacks(extra_env);
    prepend_agent_shim_dir(extra_env);
    add_bash_agent_path_guard(extra_env);
    #[cfg(target_os = "macos")]
    add_macos_zsh_agent_path_guard(extra_env);
}

#[cfg(target_os = "macos")]
fn add_macos_gui_env_fallbacks(extra_env: &mut Vec<(String, String)>) {
    if !inherited_locale_is_utf8() {
        extra_env.push(("LANG".to_string(), "en_US.UTF-8".to_string()));
        extra_env.push(("LC_CTYPE".to_string(), "en_US.UTF-8".to_string()));
    }
    if let Some(path) = macos_terminal_path_from(
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var("PATH").ok().as_deref(),
    ) {
        extra_env.push(("PATH".to_string(), path));
    }
}

fn prepend_agent_shim_dir(extra_env: &mut Vec<(String, String)>) {
    // Put agent wrappers first, retaining any PATH override already supplied.
    if let Some(shim) = flowmux_config::paths::agent_shim_dir() {
        if shim.is_dir() {
            extra_env.push((
                "FLOWMUX_AGENT_SHIM_DIR".to_string(),
                shim.to_string_lossy().into_owned(),
            ));
            let base = last_env_value(extra_env, "PATH")
                .map(str::to_string)
                .or_else(|| std::env::var("PATH").ok())
                .unwrap_or_default();
            extra_env.push(("PATH".to_string(), prepend_path_entry(&shim, &base)));
        }
    }
}

fn last_env_value<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn prepend_path_entry(dir: &std::path::Path, base: &str) -> String {
    let dir = dir.to_string_lossy();
    if base.is_empty() {
        dir.into_owned()
    } else {
        format!("{dir}:{base}")
    }
}

fn add_bash_agent_path_guard(extra_env: &mut Vec<(String, String)>) {
    if std::env::var_os("SHELL")
        .as_deref()
        .and_then(|shell| std::path::Path::new(shell).file_name())
        .is_none_or(|name| name != "bash")
    {
        return;
    }
    let Some(shim) = flowmux_config::paths::agent_shim_dir().filter(|path| path.is_dir()) else {
        return;
    };
    extra_env.push((
        "FLOWMUX_AGENT_SHIM_DIR".to_string(),
        shim.to_string_lossy().into_owned(),
    ));
    let guard = r#"case "$PATH" in "$FLOWMUX_AGENT_SHIM_DIR":*) ;; *) export PATH="$FLOWMUX_AGENT_SHIM_DIR:$PATH" ;; esac"#;
    let existing = last_env_value(extra_env, "PROMPT_COMMAND")
        .map(str::to_string)
        .or_else(|| std::env::var("PROMPT_COMMAND").ok())
        .filter(|value| !value.is_empty());
    extra_env.push((
        "PROMPT_COMMAND".to_string(),
        existing.map_or_else(|| guard.to_string(), |value| format!("{guard};{value}")),
    ));
}

#[cfg(target_os = "macos")]
fn resolve_zsh_real_zdotdir(
    wrapper_dir: &std::path::Path,
    inherited_real_zdotdir: Option<PathBuf>,
    inherited_zdotdir: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    [inherited_real_zdotdir, inherited_zdotdir, home]
        .into_iter()
        .flatten()
        .find(|path| path != wrapper_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(target_os = "macos")]
fn add_macos_zsh_agent_path_guard(extra_env: &mut Vec<(String, String)>) {
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    if shell
        .as_ref()
        .and_then(|path| path.file_name())
        .is_none_or(|name| name != "zsh")
    {
        return;
    }
    let Some(shim_dir) = flowmux_config::paths::agent_shim_dir().filter(|path| path.is_dir())
    else {
        return;
    };
    let Some(wrapper_dir) = flowmux_config::paths::state_dir().map(|dir| dir.join("zsh-flowmux"))
    else {
        return;
    };
    let real_zdotdir = resolve_zsh_real_zdotdir(
        &wrapper_dir,
        std::env::var_os("FLOWMUX_REAL_ZDOTDIR").map(PathBuf::from),
        std::env::var_os("ZDOTDIR").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    if write_zsh_agent_path_guard_files(&wrapper_dir).is_err() {
        return;
    }
    extra_env.push(("ZDOTDIR".to_string(), wrapper_dir.to_string_lossy().into()));
    extra_env.push((
        "FLOWMUX_REAL_ZDOTDIR".to_string(),
        real_zdotdir.to_string_lossy().into(),
    ));
    extra_env.push((
        "FLOWMUX_AGENT_SHIM_DIR".to_string(),
        shim_dir.to_string_lossy().into(),
    ));
}

#[cfg(target_os = "macos")]
fn write_zsh_agent_path_guard_files(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, should_prepend) in [
        (".zshenv", false),
        (".zprofile", true),
        (".zshrc", true),
        (".zlogin", true),
        (".zlogout", false),
    ] {
        std::fs::write(
            dir.join(name),
            zsh_agent_path_guard_file(name, should_prepend),
        )?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn zsh_agent_path_guard_file(name: &str, should_prepend: bool) -> String {
    let prepend = if should_prepend {
        r#"
if [ -n "${FLOWMUX_AGENT_SHIM_DIR:-}" ]; then
  export PATH="$FLOWMUX_AGENT_SHIM_DIR:$PATH"
fi
"#
    } else {
        ""
    };
    format!(
        r#"# flowmux generated zsh startup wrapper; do not edit.
_flowmux_real_zdotdir="${{FLOWMUX_REAL_ZDOTDIR:-$HOME}}"
_flowmux_real_file="$_flowmux_real_zdotdir/{name}"
if [ -r "$_flowmux_real_file" ]; then
  source "$_flowmux_real_file"
fi
{prepend}"#
    )
}

#[cfg(target_os = "macos")]
fn inherited_locale_is_utf8() -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|key| {
        std::env::var(key)
            .ok()
            .is_some_and(|value| locale_value_is_utf8(&value))
    })
}

#[cfg(target_os = "macos")]
fn locale_value_is_utf8(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("UTF-8")
        || value.eq_ignore_ascii_case("UTF8")
        || value.to_ascii_uppercase().ends_with(".UTF-8")
        || value.to_ascii_uppercase().ends_with(".UTF8")
}

#[cfg(target_os = "macos")]
fn macos_terminal_path_from(home: Option<PathBuf>, inherited: Option<&str>) -> Option<String> {
    let mut entries: Vec<PathBuf> = Vec::new();
    if let Some(home) = home {
        entries.push(home.join(".local").join("bin"));
        entries.push(home.join(".cargo").join("bin"));
    }
    for path in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        entries.push(PathBuf::from(path));
    }
    if let Some(inherited) = inherited {
        entries.extend(std::env::split_paths(inherited));
    }
    dedup_path_entries(&mut entries);
    std::env::join_paths(entries)
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
}

#[cfg(target_os = "macos")]
fn dedup_path_entries(entries: &mut Vec<PathBuf>) {
    let mut seen = std::collections::HashSet::new();
    entries.retain(|path| seen.insert(path.clone()));
}

/// Inline Python program that runs on the *host* via `flatpak-spawn
/// --host`. See `default_shell_argv` for the why; the script itself
/// is intentionally small and self-contained because it's passed as
/// `python3 -c <source>` argv. Edits here change the behavior of the
/// shell that flowmux's terminal pane exposes when running inside a
/// Flatpak sandbox.
const FLATPAK_HOST_SHELL_BRIDGE: &str = r#"
import pty, os, sys, fcntl, termios, struct, select, signal, pwd, tty
from urllib.parse import quote

shell = pwd.getpwuid(os.getuid()).pw_shell or '/bin/bash'

# Put the inherited sandbox PTY (forwarded into us as fd 0/1 by
# flatpak-spawn) into RAW mode before we start pumping. Without this
# step the chain runs *two* line disciplines back-to-back — the
# sandbox PTY and the inner host PTY — so:
#   * Enter prints a blank line (CR -> NL twice + double echo)
#   * Tab completion doesn't fire until Enter (sandbox PTY ICANON
#     keeps the byte buffered)
#   * Ctrl-C never reaches bash; the sandbox PTY's ISIG fires SIGINT
#     at flatpak-spawn instead and the pane freezes
#   * ncurses apps (tig, vim, htop, less) can't read individual
#     keystrokes — input arrives one cooked line at a time
# Raw mode disables ECHO / ICANON / ISIG / OPOST on the sandbox PTY
# so it becomes a transparent passthrough; only the inner host PTY,
# which the shell already configures correctly, applies line
# discipline. Restore the original attributes on exit.
try:
    saved_attrs = termios.tcgetattr(0)
    tty.setraw(0)
except (termios.error, OSError):
    saved_attrs = None

def restore_pty():
    if saved_attrs is not None:
        try:
            termios.tcsetattr(0, termios.TCSANOW, saved_attrs)
        except (termios.error, OSError):
            pass

def winsize():
    try:
        return struct.unpack('HHHH', fcntl.ioctl(0, termios.TIOCGWINSZ, b'\x00' * 8))
    except OSError:
        return (24, 80, 0, 0)

pid, fd = pty.fork()
if pid == 0:
    # Child: pty.fork() has already made us the session leader of a
    # fresh PTY and wired its slave to stdin/stdout/stderr. exec the
    # user's login shell.
    os.execvp(shell, [shell, '-l'])

last_ws = None
def sync_winsize():
    global last_ws
    cur = winsize()
    if cur != last_ws:
        last_ws = cur
        try:
            fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', *cur))
        except OSError:
            pass

# Track the host shell's cwd and emit OSC 7 to the sandbox PTY whenever
# it changes. flowmux runs inside the sandbox and reads VTE's
# current-directory-uri to keep tab names, workspace labels, the window
# title, and split starting directory in sync with `cd`. The native
# build gets this for free from the shell's own OSC 7 + a
# `/proc/<vte_pid>/cwd` fallback, but in Flatpak the PID VTE sees is
# the sandbox-side `flatpak-spawn` wrapper, not the host shell, so
# /proc fallback resolves to the wrong process and is invisible from
# the sandbox anyway. The bridge runs on the host with /proc access to
# the real shell, so it is the right place to announce cwd.
last_cwd = None
def emit_cwd_if_changed():
    global last_cwd
    try:
        cwd = os.readlink('/proc/%d/cwd' % pid)
    except OSError:
        return
    if cwd == last_cwd:
        return
    last_cwd = cwd
    try:
        seq = b'\x1b]7;file://' + quote(cwd, safe='/').encode('ascii') + b'\x07'
    except (UnicodeError, ValueError):
        return
    try:
        os.write(1, seq)
    except OSError:
        pass

sync_winsize()
emit_cwd_if_changed()

def on_term(*_):
    try:
        os.killpg(os.getpgid(pid), signal.SIGHUP)
    except OSError:
        pass
    restore_pty()
    sys.exit(0)

signal.signal(signal.SIGTERM, on_term)
signal.signal(signal.SIGHUP, on_term)

# Wake the select loop the instant a window resize arrives instead of
# waiting for the next poll tick. flatpak-spawn does not forward
# SIGWINCH across the sandbox boundary reliably, so we cannot count on
# it firing -- but when it does, route it through a self-pipe
# (set_wakeup_fd) so select returns at once and we re-read TIOCGWINSZ.
# The shortened poll timeout below is the always-present fallback for
# the case where the signal never crosses the boundary: it caps the
# host shell's stale-size window at ~0.1s instead of ~0.5s, which is
# what produced visibly mis-wrapped output right after a resize on the
# 22.04 Flatpak path (VTE reflows immediately while the host shell kept
# emitting at the old column count until the next poll).
wake_r, wake_w = os.pipe()
os.set_blocking(wake_r, False)
os.set_blocking(wake_w, False)
signal.set_wakeup_fd(wake_w)
signal.signal(signal.SIGWINCH, lambda *_: None)

try:
    while True:
        try:
            rfds, _, _ = select.select([0, fd, wake_r], [], [], 0.1)
        except InterruptedError:
            rfds = []
        if wake_r in rfds:
            try:
                os.read(wake_r, 4096)
            except OSError:
                pass
        sync_winsize()
        emit_cwd_if_changed()
        if 0 in rfds:
            try:
                data = os.read(0, 4096)
            except OSError:
                data = b''
            if not data:
                break
            try:
                os.write(fd, data)
            except OSError:
                break
        if fd in rfds:
            try:
                data = os.read(fd, 4096)
            except OSError:
                data = b''
            if not data:
                break
            try:
                os.write(1, data)
            except OSError:
                break
except KeyboardInterrupt:
    pass

try:
    os.killpg(os.getpgid(pid), signal.SIGHUP)
except OSError:
    pass
restore_pty()
try:
    _, status = os.waitpid(pid, 0)
    sys.exit(os.waitstatus_to_exitcode(status))
except (ChildProcessError, ValueError):
    sys.exit(0)
"#;

#[cfg(test)]
pub(crate) async fn check_normal_agent_status_below_cursor() {
    let pane = GhosttyPane::spawn(
        PaneId::new(),
        SurfaceId::new(),
        vec!["/bin/sleep".into(), "30".into()],
        None,
        Vec::new(),
        5_000,
        PaneCallbacks::noop_for_test(),
    )
    .unwrap();
    let window = gtk::Window::new();
    window.set_default_size(1000, 600);
    window.set_child(Some(&pane.container));
    window.present();
    glib::timeout_future(Duration::from_millis(100)).await;
    let rows = pane.widget.row_count();
    assert!(rows > 8);
    // Clearing history rebases the adjustment but not VTE's absolute cursor row.
    pane.widget.feed("old history\r\n".repeat(200).as_bytes());
    glib::timeout_future(Duration::from_millis(100)).await;
    let frame = format!(
        "\x1b[2J\x1b[3J\x1b[HFor a permission prompt test, request approval.\x1b[{};1HWorked for 9s • 3:39 PM\x1b[{};1H• Completed `/root/child`\x1b[{};1H› Ask Codex to do anything\x1b[{};1H  GPT-6-Astra default · /tmp/work\x1b[{};3H",
        rows - 7, rows - 5, rows - 3, rows - 1, rows - 3,
    );
    pane.widget.feed(frame.as_bytes());
    for _ in 0..100 {
        if pane
            .screen_text()
            .is_some_and(|t| t.contains("GPT-6-Astra default"))
        {
            break;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    let viewport = pane.screen_text().unwrap();
    assert!(viewport.contains("GPT-6-Astra default"), "{viewport:?}");
    for visible in [true, false] {
        window.set_visible(visible);
        glib::timeout_future(Duration::from_millis(100)).await;
        let text = pane.agent_status_text().unwrap();
        let adjustment = pane.widget.vadjustment().unwrap();
        assert!(
            text.contains("GPT-6-Astra default"),
            "mapped={visible} cursor={:?} upper={} rows={rows}: {text:?}",
            pane.widget.cursor_position(),
            adjustment.upper()
        );
        assert!(text.lines().count() <= AGENT_STATUS_TEXT_ROWS as usize);
        assert_eq!(
            flowmux_core::detect_agent_completion(Some(&text)),
            Some("codex"),
            "{text:?}"
        );
        assert_eq!(
            flowmux_core::detect_agent_status_from_signals(Some(&text), None),
            Some(flowmux_core::AgentStatus::Idle),
            "{text:?}"
        );
    }
    pane.close_pty();
    window.destroy();
    println!("AGENT_NORMAL_SCREEN_FOOTER_OK");
}

#[cfg(test)]
mod tests {
    #[test]
    fn idle_prompt_must_end_at_the_cursor_and_have_no_input_or_output_below() {
        let history = "shell$ ls\nusr\nshell$ echo $ \n";
        assert!(idle_shell_prompt("shell$ \n\n", 7, history));
        assert!(idle_shell_prompt("root@vm:~# ", 11, history));
        assert!(!idle_shell_prompt("shell$ ", 3, history));
        assert!(!idle_shell_prompt("other# ", 7, history));
        assert!(!idle_shell_prompt("shell$ echo $ ", 14, history));
        assert!(!idle_shell_prompt("shell$ \nmore", 7, history));
    }

    async fn wait_for_exit(slot: &Rc<RefCell<Option<ChildExit>>>) -> ChildExit {
        glib::future_with_timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(exit) = slot.borrow_mut().take() {
                    return exit;
                }
                glib::timeout_future(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("child-exited never arrived")
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn hidden_terminal_defers_focus_until_mapped_before_input_changes() {
        let slot = Rc::new(RefCell::new(None));
        let mut callbacks = PaneCallbacks::noop_for_test();
        let sink = slot.clone();
        callbacks.on_child_exited = Rc::new(RefCell::new(move |exit| {
            *sink.borrow_mut() = Some(exit);
        }));
        let direct_pty = bypass_pty_tee_for_test();
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sh".into()],
            None,
            Vec::new(),
            1000,
            callbacks,
        )
        .unwrap();
        drop(direct_pty);
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::None);
        stack.add_named(&gtk::Label::new(Some("foreground")), Some("foreground"));
        stack.add_named(&pane.container, Some("background"));
        let window = gtk::Window::builder().child(&stack).build();
        window.present();
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
        assert!(!pane.widget.is_realized());
        pane.grab_focus();
        let hidden_has_focus = pane.widget.has_focus();
        // VTE 0.76 dereferences its absent IMContext if a hidden focused widget changes input.
        if !hidden_has_focus {
            pane.widget.set_input_enabled(false);
            pane.widget.set_input_enabled(true);
        }
        stack.set_visible_child_name("background");
        glib::timeout_future(std::time::Duration::from_millis(50)).await;
        assert!(pane.widget.is_mapped());
        pane.grab_focus();
        assert!(pane.widget.has_focus());
        pane.widget.set_input_enabled(false);
        pane.widget.set_input_enabled(true);
        window.close();
        pane.close_pty();
        wait_for_exit(&slot).await;
        assert!(
            !hidden_has_focus,
            "hidden terminal took focus before VTE realized its IMContext"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn child_exit_after_close_pty_is_marked_closing() {
        let slot: Rc<RefCell<Option<ChildExit>>> = Rc::new(RefCell::new(None));
        let mut callbacks = PaneCallbacks::noop_for_test();
        let sink = slot.clone();
        callbacks.on_child_exited = Rc::new(RefCell::new(move |exit| {
            *sink.borrow_mut() = Some(exit);
        }));
        let direct_pty = bypass_pty_tee_for_test();
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sh".into()],
            None,
            Vec::new(),
            1000,
            callbacks,
        )
        .unwrap();
        drop(direct_pty);
        pane.close_pty();
        let exit = wait_for_exit(&slot).await;
        assert!(exit.closing);
        assert_eq!(exit.command, "/bin/sh");
        assert!(exit.wrapper_pid.is_some());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn child_killed_by_signal_reports_a_signal_status_and_not_closing() {
        let slot: Rc<RefCell<Option<ChildExit>>> = Rc::new(RefCell::new(None));
        let mut callbacks = PaneCallbacks::noop_for_test();
        let sink = slot.clone();
        callbacks.on_child_exited = Rc::new(RefCell::new(move |exit| {
            *sink.borrow_mut() = Some(exit);
        }));
        let surface = SurfaceId::new();
        let direct_pty = bypass_pty_tee_for_test();
        let _pane = GhosttyPane::spawn(
            PaneId::new(),
            surface,
            vec!["/bin/sh".into(), "-c".into(), "kill -KILL $$".into()],
            None,
            Vec::new(),
            1000,
            callbacks,
        )
        .unwrap();
        drop(direct_pty);
        let exit = wait_for_exit(&slot).await;
        assert!(!exit.closing);
        assert_eq!(exit.surface, surface);
        assert_eq!(
            crate::termination::WaitKind::from_status(exit.status),
            crate::termination::WaitKind::Signaled {
                signal: libc::SIGKILL
            }
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn spawn_hands_the_gate_to_on_child_spawned_and_runs_after_release() {
        let spawned: Rc<RefCell<Option<ChildSpawned>>> = Rc::new(RefCell::new(None));
        let mut callbacks = PaneCallbacks::noop_for_test();
        let sink = spawned.clone();
        callbacks.on_child_spawned = Rc::new(RefCell::new(move |s| {
            *sink.borrow_mut() = Some(s);
        }));
        let slot: Rc<RefCell<Option<ChildExit>>> = Rc::new(RefCell::new(None));
        let exit_sink = slot.clone();
        callbacks.on_child_exited = Rc::new(RefCell::new(move |exit| {
            *exit_sink.borrow_mut() = Some(exit);
        }));
        let direct_pty = bypass_pty_tee_for_test();
        let _pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sh".into(), "-c".into(), "exit 7".into()],
            None,
            Vec::new(),
            1000,
            callbacks,
        )
        .unwrap();
        drop(direct_pty);
        let s = spawned
            .borrow_mut()
            .take()
            .expect("on_child_spawned must fire synchronously");
        assert!(s.pid > 0);
        glib::timeout_future(std::time::Duration::from_millis(300)).await;
        assert!(
            slot.borrow().is_none(),
            "gated child must not exit before release"
        );
        s.gate.release();
        let exit = wait_for_exit(&slot).await;
        assert_eq!(
            crate::termination::WaitKind::from_status(exit.status),
            crate::termination::WaitKind::Exited { code: 7 }
        );
    }

    #[test]
    fn spawn_policy_defaults_to_no_score_change() {
        assert_eq!(spawn_policy(), SpawnPolicy::default());
        set_spawn_policy(SpawnPolicy {
            oom_score_adj: Some(500),
        });
        assert_eq!(spawn_policy().oom_score_adj, Some(500));
        set_spawn_policy(SpawnPolicy::default());
    }

    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn normal_agent_status_includes_footer_below_cursor_after_history_clear() {
        check_normal_agent_status_below_cursor().await;
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn search_bar_pushes_terminal_rows_below_it() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sleep".into(), "30".into()],
            None,
            Vec::new(),
            5_000,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        let window = gtk::Window::new();
        window.set_default_size(800, 400);
        window.set_child(Some(&pane.container));
        window.present();
        glib::timeout_future(Duration::from_millis(100)).await;

        pane.set_minimap(true, 40, 20);
        pane.show_search();
        let bar = pane.search_revealer.child().unwrap();
        assert!(pane.widget.margin_top() > 0);
        assert_eq!(
            pane.widget.margin_top(),
            bar.measure(gtk::Orientation::Vertical, -1).1
        );
        // The right-edge overlays start below the bar so they cannot cover its close button.
        assert_eq!(
            pane.terminal_minimap.widget().margin_top(),
            pane.widget.margin_top()
        );
        assert_eq!(
            pane.terminal_scrollbar.margin_top(),
            pane.widget.margin_top()
        );

        pane.search_revealer.set_reveal_child(false);
        assert_eq!(pane.widget.margin_top(), 0);
        assert_eq!(pane.terminal_minimap.widget().margin_top(), 0);
        window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn closed_terminal_releases_widgets_and_callbacks() {
        let sentinel = Rc::new(());
        let weak_callbacks = Rc::downgrade(&sentinel);
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.on_terminal_contents_changed = Rc::new(RefCell::new(move |_| {
            let _ = &sentinel;
        }));
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sh".into()],
            None,
            Vec::new(),
            10000,
            callbacks,
        )
        .unwrap();
        let weak = pane.widget.downgrade();
        let root = pane.container.downgrade();
        pane.close_pty();
        drop(pane);
        for _ in 0..100 {
            if weak.upgrade().is_none() && weak_callbacks.upgrade().is_none() {
                break;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        assert!(
            root.upgrade().is_none(),
            "closed terminal container retained"
        );
        assert!(weak.upgrade().is_none(), "closed VTE terminal retained");
        assert!(
            weak_callbacks.upgrade().is_none(),
            "closed terminal callbacks retained"
        );
    }

    #[test]
    fn ssh_links_cannot_open_local_files() {
        assert!(!terminal_url_allowed("file:///tmp/private.md", true));
        assert!(!terminal_url_allowed("FILE://remote/tmp/private.png", true));
        assert!(terminal_url_allowed("https://example.com/image.png", true));
        assert!(terminal_url_allowed("file:///tmp/private.md", false));
        assert!(!terminal_url_allowed("", false));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn ssh_cwd_is_never_exposed_as_local() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/true".into()],
            None,
            vec![("FLOWMUX_SSH_TERMINAL".into(), "1".into())],
            100,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        assert!(pane.is_ssh);
        // A live local wrapper PID is never the remote shell's directory.
        pane.pid.set(Some(std::process::id() as i32));
        assert_eq!(pane.current_dir(), None);
        pane.widget.feed(b"\x1b]7;file://remote/remote-only\x07");
        for _ in 0..20 {
            if pane.announced_current_dir().as_deref() == Some(std::path::Path::new("/remote-only"))
            {
                break;
            }
            glib::timeout_future(Duration::from_millis(10)).await;
        }
        assert_eq!(
            pane.announced_current_dir(),
            Some(PathBuf::from("/remote-only"))
        );
        assert_eq!(pane.current_dir(), None);
        pane.close_pty();
    }

    #[cfg(not(target_os = "macos"))]
    async fn wait_for_idle_cycle() {
        let (idle_tx, idle_rx) = tokio::sync::oneshot::channel();
        glib::idle_add_local_once(move || {
            let _ = idle_tx.send(());
        });
        idle_rx.await.expect("idle callback must run");
    }

    #[test]
    fn literal_search_escapes_every_pcre_metacharacter() {
        assert_eq!(
            escape_pcre_literal(r"a\b^c$d.e|f?g*h+i(j)k[l]m{n}"),
            r"a\\b\^c\$d\.e\|f\?g\*h\+i\(j\)k\[l\]m\{n\}"
        );
    }

    #[test]
    fn terminal_search_regex_accepts_literals_and_rejects_invalid_regex() {
        let literal = escape_pcre_literal("[not regex](literal)");
        vte::Regex::for_search(&literal, SEARCH_REGEX_COMPILE_FLAGS)
            .expect("escaped literal should compile");
        assert!(vte::Regex::for_search("(", SEARCH_REGEX_COMPILE_FLAGS).is_err());
    }

    #[test]
    fn animated_title_storm_delivers_latest_title_without_a_quiet_window() {
        let coalesce = TitleCoalesce::default();
        *coalesce.last_sent.borrow_mut() = "frame-0".into();
        coalesce.window_open.set(true);

        for frame in 1..5 {
            *coalesce.pending.borrow_mut() = Some(format!("frame-{frame}"));
            assert_eq!(coalesce.finish_window(), TitleWindowResult::Rearm);
        }

        *coalesce.pending.borrow_mut() = Some("new task".into());
        assert_eq!(
            coalesce.finish_window(),
            TitleWindowResult::Settled(Some("new task".into()))
        );
        assert!(!coalesce.window_open.get());

        coalesce.window_open.set(true);
        *coalesce.pending.borrow_mut() = Some("done".into());
        assert_eq!(coalesce.finish_window(), TitleWindowResult::Rearm);
        assert_eq!(
            coalesce.finish_window(),
            TitleWindowResult::Settled(Some("done".into()))
        );
        assert_eq!(coalesce.finish_window(), TitleWindowResult::Settled(None));
    }

    #[test]
    fn file_path_regex_compiles() {
        vte::Regex::for_match(FILE_PATH_REGEX_PATTERN, URL_REGEX_COMPILE_FLAGS)
            .expect("image path regex compiles");
    }

    #[test]
    fn terminal_click_activation_waits_for_release_and_runs_once() {
        let mut activation = TerminalClickActivation::default();
        activation.press(
            TerminalClickTarget::File {
                candidate: "(/tmp/render.png)를".into(),
                matched: "/tmp/render.png".into(),
                cwd: None,
            },
            false,
        );

        assert_eq!(
            activation.release(),
            Some(PendingTerminalClick {
                target: TerminalClickTarget::File {
                    candidate: "(/tmp/render.png)를".into(),
                    matched: "/tmp/render.png".into(),
                    cwd: None,
                },
                shift_pressed: false,
            })
        );
        assert_eq!(activation.release(), None);
    }

    #[test]
    fn terminal_link_dispatch_accepts_only_primary_button_release() {
        assert!(!is_primary_button_release(
            gtk::gdk::EventType::ButtonPress,
            Some(gtk::gdk::BUTTON_PRIMARY)
        ));
        assert!(is_primary_button_release(
            gtk::gdk::EventType::ButtonRelease,
            Some(gtk::gdk::BUTTON_PRIMARY)
        ));
        assert!(!is_primary_button_release(
            gtk::gdk::EventType::ButtonRelease,
            Some(gtk::gdk::BUTTON_SECONDARY)
        ));
    }

    #[test]
    fn trim_url_trailing_strips_common_sentence_punctuation() {
        assert_eq!(
            trim_url_trailing("https://example.com/page."),
            "https://example.com/page"
        );
        assert_eq!(
            trim_url_trailing("https://example.com/page),"),
            "https://example.com/page"
        );
        assert_eq!(
            trim_url_trailing("https://example.com/path?q=1!"),
            "https://example.com/path?q=1"
        );
        assert_eq!(
            trim_url_trailing("https://example.com/'\"`"),
            "https://example.com/"
        );
    }

    #[test]
    fn trim_url_trailing_preserves_internal_punctuation() {
        // Preserve `.` or `,` inside the path; trim only from the end.
        assert_eq!(
            trim_url_trailing("https://example.com/a.b/c"),
            "https://example.com/a.b/c"
        );
        assert_eq!(
            trim_url_trailing("https://example.com/path?a=1,2,3"),
            "https://example.com/path?a=1,2,3"
        );
    }

    #[test]
    fn trim_url_trailing_handles_clean_url() {
        assert_eq!(
            trim_url_trailing("https://example.com/"),
            "https://example.com/"
        );
    }

    #[test]
    fn trim_url_trailing_handles_empty() {
        assert_eq!(trim_url_trailing(""), "");
        assert_eq!(trim_url_trailing("...,,;"), "");
    }

    #[test]
    fn terminal_file_html_links_open_in_browser_and_revalidate_on_click() {
        let root = tempfile::tempdir().unwrap();
        for name in ["index.html", "index.HTM", "preview.xhtml", "한글.html"] {
            let path = root.path().join(name);
            std::fs::write(&path, "<!doctype html><title>Preview</title>").unwrap();
            assert_eq!(
                validated_terminal_file_click(name, name, Some(root.path())),
                Some((path.clone(), TerminalFileKind::Browser))
            );
            std::fs::remove_file(&path).unwrap();
            assert_eq!(
                validated_terminal_file_click(name, name, Some(root.path())),
                None
            );
            std::fs::create_dir(&path).unwrap();
            assert_eq!(terminal_file_kind(&path), None);
        }
    }

    #[test]
    fn terminal_file_links_resolve_and_validate_text_without_extension_allowlist() {
        let root = tempfile::tempdir().unwrap();
        for name in [
            "main.cc",
            "main.c",
            "main.cpp",
            "main.dart",
            "app.js",
            "data.json",
            "notes.txt",
            "unknown.language",
            "Dockerfile",
            ".gitignore",
            "한글.rs",
        ] {
            let path = root.path().join(name);
            std::fs::write(&path, "hello\n").unwrap();
            assert_eq!(
                terminal_file_path(name, Some(root.path())),
                Some(path.clone())
            );
            assert_eq!(
                terminal_file_path(path.to_str().unwrap(), None),
                Some(path.clone())
            );
            assert_eq!(terminal_file_kind(&path), Some(TerminalFileKind::Editor));
        }
        assert_eq!(terminal_file_path("main.rs", None), None);
        assert_eq!(terminal_file_kind(&root.path().join("absent.rs")), None);
        assert_eq!(terminal_file_kind(root.path()), None);
        let binary = root.path().join("binary.txt");
        std::fs::write(&binary, b"hello\0world").unwrap();
        assert_eq!(terminal_file_kind(&binary), None);
        let large = std::fs::File::create(root.path().join("huge.txt")).unwrap();
        large
            .set_len(flowmux_editor::DEFAULT_MAX_DOCUMENT_BYTES + 1)
            .unwrap();
        assert_eq!(terminal_file_kind(&root.path().join("huge.txt")), None);
        std::fs::rename(root.path().join("huge.txt"), root.path().join("huge.md")).unwrap();
        assert_eq!(
            terminal_file_kind(&root.path().join("huge.md")),
            Some(TerminalFileKind::Markdown)
        );
        for (name, kind) in [
            ("README.md", TerminalFileKind::Markdown),
            ("render.png", TerminalFileKind::Image),
            ("animated.GIF", TerminalFileKind::External),
            ("anim.lottie", TerminalFileKind::Image),
        ] {
            let path = root.path().join(name);
            std::fs::write(&path, "fixture").unwrap();
            assert_eq!(terminal_file_kind(&path), Some(kind));
        }
        std::os::unix::fs::symlink(root.path().join("missing"), root.path().join("broken.rs"))
            .unwrap();
        assert_eq!(terminal_file_kind(&root.path().join("broken.rs")), None);
        std::os::unix::fs::symlink(root.path().join("main.cc"), root.path().join("linked.cc"))
            .unwrap();
        assert_eq!(
            terminal_file_kind(&root.path().join("linked.cc")),
            Some(TerminalFileKind::Editor)
        );
        std::fs::create_dir(root.path().join("nested")).unwrap();
        let relative = terminal_file_path("../main.cc", Some(&root.path().join("nested"))).unwrap();
        assert_eq!(
            terminal_file_kind(&relative),
            Some(TerminalFileKind::Editor)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_terminal_routes_lottie_json_to_the_viewer() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("animation.json");
        std::fs::write(
            &path,
            r#"{"v":"5.7.4","fr":30,"ip":0,"op":30,"w":10,"h":10,"layers":[]}"#,
        )
        .unwrap();
        assert_eq!(terminal_file_kind(&path), Some(TerminalFileKind::Image));
        std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(terminal_file_kind(&path), Some(TerminalFileKind::Editor));
    }

    #[gtk::test]
    async fn file_hover_waits_for_a_redraw_after_a_scroll() {
        let term = vte::Terminal::new();
        let window = gtk::Window::new();
        window.set_default_size(600, 300);
        window.set_child(Some(&term));
        window.present();
        for line in 0..200 {
            term.feed(format!("line {line}\r\n").as_bytes());
        }
        glib::timeout_future(Duration::from_millis(100)).await;
        let stale = Rc::new(Cell::new(false));
        track_vte_row_cache(&term, stale.clone());

        let adjustment = term.vadjustment().unwrap();
        adjustment.set_value(adjustment.lower());
        assert_eq!(stale.get(), vte_point_checks_need_a_draw());
        glib::timeout_future(Duration::from_millis(200)).await;
        assert!(!stale.get(), "a redraw ends the wait");
        window.destroy();
    }

    #[gtk::test]
    async fn terminal_file_hover_registers_only_existing_files_and_expires_results() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("exists.cc"), "int main() {}\n").unwrap();
        let term = vte::Terminal::new();
        let window = gtk::Window::new();
        window.set_default_size(900, 600);
        window.set_child(Some(&term));
        window.present();
        term.feed(
            format!(
                "\x1b]7;file://{}\x07exists.cc missing.cc\r\n",
                root.path().display()
            )
            .as_bytes(),
        );
        glib::timeout_future(Duration::from_millis(100)).await;
        let regex =
            vte::Regex::for_match(FILE_PATH_REGEX_PATTERN, URL_REGEX_COMPILE_FLAGS).unwrap();
        let x = term.char_width() as f64 * 0.5;
        let y = term.char_height() as f64 * 0.5;
        let state = Rc::new(RefCell::new(FileLinkHover {
            position: Some((x, y)),
            ..Default::default()
        }));
        let pid = Rc::new(Cell::new(None));
        assert!(term.check_match_at(x, y).0.is_none());
        refresh_file_link_hover(&term, &regex, &pid, &state);
        glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(term.check_match_at(x, y).0.as_deref(), Some("exists.cc"));
        let first_check = state.borrow().checked_at;
        refresh_file_link_hover(&term, &regex, &pid, &state);
        assert_eq!(
            state.borrow().checked_at,
            first_check,
            "reuse cached result"
        );
        std::fs::remove_file(root.path().join("exists.cc")).unwrap();
        state.borrow_mut().checked_at = None;
        refresh_file_link_hover(&term, &regex, &pid, &state);
        glib::timeout_future(Duration::from_millis(100)).await;
        assert!(
            term.check_match_at(x, y).0.is_none(),
            "deleted file loses underline"
        );
        state.borrow_mut().position = Some((x + term.char_width() as f64 * 10.0, y));
        refresh_file_link_hover(&term, &regex, &pid, &state);
        glib::timeout_future(Duration::from_millis(100)).await;
        assert!(
            state.borrow().matched.is_none(),
            "missing path never registered"
        );
        assert!(
            state.borrow().checked_at.is_some(),
            "negative results cached too"
        );
        std::fs::write(root.path().join("missing.cc"), "now exists").unwrap();
        state.borrow_mut().checked_at = None;
        refresh_file_link_hover(&term, &regex, &pid, &state);
        glib::timeout_future(Duration::from_millis(100)).await;
        assert!(
            state.borrow().matched.is_some(),
            "new files become clickable"
        );
        let elsewhere = tempfile::tempdir().unwrap();
        term.feed(format!("\x1b]7;file://{}\x07", elsewhere.path().display()).as_bytes());
        glib::timeout_future(Duration::from_millis(50)).await;
        refresh_file_link_hover(&term, &regex, &pid, &state);
        glib::timeout_future(Duration::from_millis(100)).await;
        assert!(
            state.borrow().matched.is_none(),
            "cwd change invalidates relative paths"
        );
        // An in-flight result cannot restore a hint after the pointer has left.
        state.borrow_mut().position = Some((x, y));
        state.borrow_mut().checked_at = None;
        refresh_file_link_hover(&term, &regex, &pid, &state);
        state.borrow_mut().position = None;
        glib::timeout_future(Duration::from_millis(100)).await;
        assert!(state.borrow().matched.is_none());
        window.close();
    }

    #[test]
    fn terminal_file_click_revalidates_the_original_candidate() {
        let root = tempfile::tempdir().unwrap();
        let cwd = Some(root.path());
        let inner = "README.md";
        let raw = "(README.md)를";
        std::fs::write(root.path().join(inner), "# Inner document\n").unwrap();
        assert_eq!(
            validated_terminal_file_click(raw, inner, cwd),
            Some((root.path().join(inner), TerminalFileKind::Markdown))
        );
        let literal = root.path().join(raw);
        std::fs::write(&literal, "# Literal filename\n").unwrap();
        assert_eq!(validated_terminal_file_click(raw, inner, cwd), None);
        assert_eq!(
            validated_terminal_file_click(raw, raw, cwd),
            Some((literal.clone(), TerminalFileKind::Editor))
        );
        std::fs::write(&literal, b"binary\0data").unwrap();
        assert_eq!(validated_terminal_file_click(raw, inner, cwd), None);
        assert_eq!(validated_terminal_file_click(raw, raw, cwd), None);
        std::fs::remove_file(literal).unwrap();
        assert_eq!(validated_terminal_file_click(raw, raw, cwd), None);
        assert_eq!(
            validated_terminal_file_click(raw, inner, cwd),
            Some((root.path().join(inner), TerminalFileKind::Markdown))
        );
    }

    #[test]
    fn terminal_file_candidate_preserves_literal_trailing_dots() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("README.md"), "# Different document\n").unwrap();
        for raw in ["README.md.", "(README.md)를."] {
            let path = root.path().join(raw);
            std::fs::write(&path, b"binary\0data").unwrap();
            assert_eq!(
                validated_terminal_file_candidate(raw, Some(root.path())),
                None,
                "must not replace the existing binary {raw}"
            );
            std::fs::write(&path, "# Literal filename\n").unwrap();
            assert_eq!(
                validated_terminal_file_candidate(raw, Some(root.path())),
                Some(raw)
            );
            std::fs::remove_file(path).unwrap();
            assert_eq!(
                validated_terminal_file_candidate(raw, Some(root.path())),
                Some("README.md")
            );
        }
    }

    #[test]
    fn terminal_file_candidate_does_not_unwrap_missing_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("README.md"), "# Fixture\n").unwrap();
        for raw in [
            "(README.md).bak",
            "(README.md)/missing.md",
            "(missing.md)를",
        ] {
            assert_eq!(
                validated_terminal_file_candidate(raw, Some(root.path())),
                None,
                "{raw}"
            );
        }
        assert_eq!(
            validated_terminal_file_candidate("((README.md))를.", Some(root.path())),
            Some("README.md")
        );
        let absolute = root.path().join("README.md").display().to_string();
        assert_eq!(
            validated_terminal_file_candidate(&format!("({absolute})를"), None),
            Some(absolute.as_str())
        );
        // Wrapping a valid filename can exceed the filesystem's component length limit.
        let long_name = format!("{}.md", "a".repeat(250));
        std::fs::write(root.path().join(&long_name), "# Long filename\n").unwrap();
        assert_eq!(
            validated_terminal_file_candidate(&format!("({long_name})를"), Some(root.path())),
            Some(long_name.as_str())
        );
    }

    #[gtk::test]
    async fn terminal_file_hover_excludes_wrappers_before_prose() {
        let root = tempfile::tempdir().unwrap();
        for name in [
            "README.md",
            "docs(v2)/file(draft).md",
            "(draft(v2)).md",
            "literal.txt.",
        ] {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "# Fixture\n").unwrap();
        }
        let absolute = root.path().join("README.md").display().to_string();
        let cases = [
            (
                "(README.md)를 정리했습니다.".to_string(),
                "README.md".to_string(),
            ),
            ("((README.md))에서".to_string(), "README.md".to_string()),
            (
                "(docs(v2)/file(draft).md)를".to_string(),
                "docs(v2)/file(draft).md".to_string(),
            ),
            (
                "((draft(v2)).md)는".to_string(),
                "(draft(v2)).md".to_string(),
            ),
            (format!("({absolute})를"), absolute),
            ("README.md.".to_string(), "README.md".to_string()),
            ("README.md...".to_string(), "README.md".to_string()),
            ("literal.txt.".to_string(), "literal.txt.".to_string()),
        ];
        let term = vte::Terminal::new();
        let window = gtk::Window::new();
        window.set_default_size(900, 600);
        window.set_child(Some(&term));
        window.present();
        term.feed(format!("\x1b]7;file://{}\x07", root.path().display()).as_bytes());
        for (line, _) in &cases {
            term.feed(format!("{line}\r\n").as_bytes());
        }
        glib::timeout_future(Duration::from_millis(100)).await;
        let regex =
            vte::Regex::for_match(FILE_PATH_REGEX_PATTERN, URL_REGEX_COMPILE_FLAGS).unwrap();
        let state = Rc::new(RefCell::new(FileLinkHover::default()));
        let pid = Rc::new(Cell::new(None));
        for (row, (line, expected)) in cases.iter().enumerate() {
            let start = line.find(expected).unwrap();
            let x = (start as f64 + 0.5) * term.char_width() as f64;
            let y = (row as f64 + 0.5) * term.char_height() as f64;
            state.borrow_mut().position = Some((x, y));
            refresh_file_link_hover(&term, &regex, &pid, &state);
            glib::timeout_future(Duration::from_millis(100)).await;
            // All path characters here are ASCII; also probe the wrapper and Korean suffix.
            for column in 0..start + expected.len() + 2 {
                let (matched, _) =
                    term.check_match_at((column as f64 + 0.5) * term.char_width() as f64, y);
                let in_path = (start..start + expected.len()).contains(&column);
                assert_eq!(
                    matched.as_deref(),
                    in_path.then_some(expected.as_str()),
                    "{line}: column {column}"
                );
            }
        }
        // Revalidate the original filename when its contents or existence change mid-hover.
        let literal = "(README.md)를";
        state.borrow_mut().position = Some((
            1.5 * term.char_width() as f64,
            0.5 * term.char_height() as f64,
        ));
        for (content, expected) in [
            (Some("# Literal filename\n"), Some(literal)),
            (Some("binary\0data"), None),
            (None, Some("README.md")),
        ] {
            if let Some(content) = content {
                std::fs::write(root.path().join(literal), content).unwrap();
            } else {
                std::fs::remove_file(root.path().join(literal)).unwrap();
            }
            state.borrow_mut().checked_at = None;
            refresh_file_link_hover(&term, &regex, &pid, &state);
            glib::timeout_future(Duration::from_millis(100)).await;
            let (x, y) = state.borrow().position.unwrap();
            assert_eq!(term.check_match_at(x, y).0.as_deref(), expected);
        }
        window.close();
    }

    #[test]
    fn terminal_file_candidate_does_not_replace_existing_paths() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = tempfile::tempdir().unwrap();
        for case in ["binary", "directory", "unreadable", "large", "broken"] {
            let inner = format!("{case}.md");
            std::fs::write(root.path().join(&inner), "# Different document\n").unwrap();
            let raw = format!("({inner})를");
            let path = root.path().join(&raw);
            match case {
                "binary" => std::fs::write(&path, b"binary\0data").unwrap(),
                "directory" => std::fs::create_dir(&path).unwrap(),
                "unreadable" => {
                    std::fs::write(&path, "# Private document\n").unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
                        .unwrap();
                    if std::fs::File::open(&path).is_ok() {
                        eprintln!(
                            "skipping unreadable fixture: process can bypass file permissions"
                        );
                        continue;
                    }
                }
                "large" => std::fs::File::create(&path)
                    .unwrap()
                    .set_len(flowmux_editor::DEFAULT_MAX_DOCUMENT_BYTES + 1)
                    .unwrap(),
                "broken" => symlink("absent-target", &path).unwrap(),
                _ => unreachable!(),
            }
            for candidate in [raw.clone(), format!("({raw})는")] {
                assert_eq!(
                    validated_terminal_file_candidate(&candidate, Some(root.path())),
                    None,
                    "must not replace {case}: {candidate}"
                );
            }
        }
        std::fs::create_dir(root.path().join("blocked")).unwrap();
        std::fs::write(
            root.path().join("blocked/README.md"),
            "# Different document\n",
        )
        .unwrap();
        std::fs::write(root.path().join("(blocked"), "not a directory").unwrap();
        let raw = "(blocked/README.md)를";
        assert_eq!(
            std::fs::symlink_metadata(root.path().join(raw))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotADirectory
        );
        assert_eq!(
            validated_terminal_file_candidate(raw, Some(root.path())),
            None
        );
    }

    #[gtk::test]
    async fn terminal_file_links_exclude_surrounding_parentheses() {
        let cases = [
            ("(somepath/file.md)", "somepath/file.md"),
            ("(/tmp/file.md)", "/tmp/file.md"),
            ("(~/file.md)", "~/file.md"),
            ("((../file.md)),", "../file.md"),
            ("(docs(v2)/file(draft).md)", "docs(v2)/file(draft).md"),
            ("docs(v2)/file(draft).md", "docs(v2)/file(draft).md"),
            ("(draft).md", "(draft).md"),
            ("((draft).md)", "(draft).md"),
            ("(draft)/file.md", "(draft)/file.md"),
            ("((draft(v2)).md)", "(draft(v2)).md"),
            ("(somepath/file.md", "somepath/file.md"),
            ("README.md", "README.md"),
            (
                "(/tmp/fm-gui-bup2n_kv/agents-working.md)",
                "/tmp/fm-gui-bup2n_kv/agents-working.md",
            ),
            (
                "(/tmp/fm-gui-bup2n_kv/agents-working.md",
                "/tmp/fm-gui-bup2n_kv/agents-working.md",
            ),
        ];
        for extension in [
            "md", "png", "SVG", "jpg", "jpeg", "gif", "webp", "lottie", "json", "cc", "txt", "dart",
        ] {
            let pattern = FILE_PATH_REGEX_PATTERN;
            let term = vte::Terminal::new();
            let regex = vte::Regex::for_match(pattern, URL_REGEX_COMPILE_FLAGS)
                .expect("file path regex compiles");
            term.match_add_regex(&regex, 0);
            let window = gtk::Window::new();
            window.set_default_size(900, 600);
            window.set_child(Some(&term));
            window.present();
            let cases: Vec<_> = cases
                .iter()
                .map(|(line, expected)| {
                    (
                        line.replace(".md", &format!(".{extension}")),
                        expected.replace(".md", &format!(".{extension}")),
                    )
                })
                .collect();
            for (line, _) in &cases {
                term.feed(format!("{line}\r\n").as_bytes());
            }
            glib::timeout_future(Duration::from_millis(100)).await;

            for (row, (line, expected)) in cases.iter().enumerate() {
                let start = line.find(expected).unwrap();
                for column in 0..line.len() {
                    let (matched, _) = term.check_match_at(
                        (column as f64 + 0.5) * term.char_width() as f64,
                        (row as f64 + 0.5) * term.char_height() as f64,
                    );
                    let in_path = (start..start + expected.len()).contains(&column);
                    assert_eq!(
                        matched.as_deref(),
                        in_path.then_some(expected.as_str()),
                        "{line}: column {column}"
                    );
                }
            }
            window.close();
        }
    }

    #[gtk::test]
    async fn terminal_file_links_match_long_soft_wrapped_paths() {
        let path = "/home/user/dev/os/f-project/plugins/research/upstream-updates-for-flutter-tizen-2026-10-23.md";
        let prefix = "Report: ";
        let term = vte::Terminal::new();
        let regex =
            vte::Regex::for_match(FILE_PATH_REGEX_PATTERN, URL_REGEX_COMPILE_FLAGS).unwrap();
        term.match_add_regex(&regex, 0);
        let window = gtk::Window::new();
        window.set_default_size(600, 300);
        window.set_child(Some(&term));
        window.present();
        glib::timeout_future(Duration::from_millis(100)).await;
        term.feed(format!("{prefix}{path}\r\n").as_bytes());
        glib::timeout_future(Duration::from_millis(100)).await;

        let columns = term.column_count() as usize;
        assert!(columns > prefix.len() && columns < prefix.len() + path.len());
        for cell in prefix.len()..prefix.len() + path.len() {
            let x =
                (cell % columns) as f64 * term.char_width() as f64 + term.char_width() as f64 / 2.0;
            let y = (cell / columns) as f64 * term.char_height() as f64
                + term.char_height() as f64 / 2.0;
            assert_eq!(
                terminal_file_candidate(&term, &regex, x, y).as_deref(),
                Some(path)
            );
            assert_eq!(term.check_match_at(x, y).0.as_deref(), Some(path));
        }
        window.close();
    }

    #[test]
    fn shift_enter_byte_sequence_is_esc_cr() {
        // Agent TUIs (Claude, Codex, OpenCode) all treat ESC+CR as "insert
        // newline". Lock the wire format so a future refactor does not turn
        // Shift+Enter into a literal newline submission again.
        assert_eq!(INSERT_NEWLINE_BYTES, b"\x1b\r");
    }

    #[test]
    fn shift_enter_capture_is_terminal_only_and_exact() {
        use gtk::gdk::ModifierType;

        for key in [
            gtk::gdk::Key::Return,
            gtk::gdk::Key::KP_Enter,
            gtk::gdk::Key::ISO_Enter,
        ] {
            assert!(is_shift_enter(key, ModifierType::SHIFT_MASK));
        }
        assert!(!is_shift_enter(
            gtk::gdk::Key::Return,
            ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK
        ));
        assert!(!is_shift_enter(
            gtk::gdk::Key::Return,
            ModifierType::empty()
        ));
    }

    #[test]
    fn terminal_selection_fallback_cache_is_bounded() {
        assert_eq!(
            cacheable_terminal_selection("selected"),
            Some("selected".into())
        );
        assert_eq!(cacheable_terminal_selection(""), None);
        assert_eq!(
            cacheable_terminal_selection(&"x".repeat(TERMINAL_SELECTION_CACHE_MAX_BYTES + 1)),
            None
        );
    }

    #[test]
    fn insert_newline_preedit_ordering_covers_ibus_and_macos() {
        assert!(insert_newline_needs_preedit_commit_ordering_for(
            true, false
        ));
        assert!(insert_newline_needs_preedit_commit_ordering_for(
            false, true
        ));
        assert!(!insert_newline_needs_preedit_commit_ordering_for(
            false, false
        ));
    }

    #[test]
    fn path_prepend_keeps_agent_shim_first() {
        assert_eq!(
            prepend_path_entry(std::path::Path::new("/tmp/flowmux-shims"), "/usr/bin:/bin"),
            "/tmp/flowmux-shims:/usr/bin:/bin"
        );
        assert_eq!(
            prepend_path_entry(std::path::Path::new("/tmp/flowmux-shims"), ""),
            "/tmp/flowmux-shims"
        );
    }

    #[test]
    fn bash_path_guard_reprepends_without_growing_path() {
        let guard = r#"case "$PATH" in "$FLOWMUX_AGENT_SHIM_DIR":*) ;; *) export PATH="$FLOWMUX_AGENT_SHIM_DIR:$PATH" ;; esac"#;
        let output = std::process::Command::new("bash")
            .args([
                "-c",
                &format!(
                    "FLOWMUX_AGENT_SHIM_DIR=/tmp/shims; PATH=/usr/bin:/tmp/shims; {guard}; {guard}; printf %s \"$PATH\""
                ),
            ])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "/tmp/shims:/usr/bin:/tmp/shims"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn nested_flowmux_zsh_guard_preserves_real_zdotdir_without_self_reference() {
        let wrapper_dir =
            PathBuf::from("/Users/example/Library/Application Support/flowmux/zsh-flowmux");
        let real_zdotdir = PathBuf::from("/Users/example/.config/zsh");
        let home = PathBuf::from("/Users/example");

        assert_eq!(
            resolve_zsh_real_zdotdir(
                &wrapper_dir,
                Some(real_zdotdir.clone()),
                Some(wrapper_dir.clone()),
                Some(home.clone()),
            ),
            real_zdotdir
        );
        assert_eq!(
            resolve_zsh_real_zdotdir(
                &wrapper_dir,
                Some(wrapper_dir.clone()),
                Some(wrapper_dir.clone()),
                Some(home.clone()),
            ),
            home
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_agent_path_guard_sources_real_file_then_reprepends_shim() {
        let zshrc = zsh_agent_path_guard_file(".zshrc", true);
        assert!(zshrc.contains("FLOWMUX_REAL_ZDOTDIR"));
        assert!(zshrc.contains("source \"$_flowmux_real_file\""));
        assert!(zshrc.contains("FLOWMUX_AGENT_SHIM_DIR:$PATH"));

        let zshenv = zsh_agent_path_guard_file(".zshenv", false);
        assert!(zshenv.contains(".zshenv"));
        assert!(!zshenv.contains("FLOWMUX_AGENT_SHIM_DIR:$PATH"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_terminal_path_adds_gui_fallbacks_before_inherited_path() {
        let path = macos_terminal_path_from(
            Some(PathBuf::from("/Users/example")),
            Some("/custom/bin:/usr/bin"),
        )
        .expect("path");
        let entries: Vec<_> = std::env::split_paths(&path).collect();

        assert_eq!(entries[0], PathBuf::from("/Users/example/.local/bin"));
        assert_eq!(entries[1], PathBuf::from("/Users/example/.cargo/bin"));
        assert!(entries
            .iter()
            .any(|p| p == std::path::Path::new("/opt/homebrew/bin")));
        assert!(entries
            .iter()
            .any(|p| p == std::path::Path::new("/custom/bin")));
        assert_eq!(
            entries
                .iter()
                .filter(|p| *p == std::path::Path::new("/usr/bin"))
                .count(),
            1
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_locale_detection_accepts_common_utf8_spellings() {
        assert!(locale_value_is_utf8("UTF-8"));
        assert!(locale_value_is_utf8("en_US.UTF-8"));
        assert!(locale_value_is_utf8("ko_KR.UTF8"));
        assert!(!locale_value_is_utf8("C"));
    }

    #[test]
    fn scrollbar_range_is_hidden_when_adjustment_is_one_page() {
        assert!(!adjustment_has_scrollable_range(0.0, 1.0, 1.0));
        assert!(!adjustment_has_scrollable_range(0.0, 24.0, 24.0));
        assert!(!adjustment_has_scrollable_range(10.0, 34.0, 24.0));
    }

    #[test]
    fn scrollbar_range_is_visible_when_scrollback_exceeds_page() {
        assert!(adjustment_has_scrollable_range(0.0, 25.0, 24.0));
        assert!(adjustment_has_scrollable_range(10.0, 35.0, 24.0));
        assert!(adjustment_has_scrollable_range(0.0, 2.0, 0.0));
    }

    #[test]
    fn ctrl_c_bypass_only_matches_plain_ctrl_c() {
        use gtk::gdk::{Key, ModifierType};

        assert!(is_plain_ctrl_c(Key::c, ModifierType::CONTROL_MASK));
        assert!(!is_plain_ctrl_c(Key::c, ModifierType::empty()));
        assert!(!is_plain_ctrl_c(
            Key::c,
            ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK
        ));
        assert!(!is_plain_ctrl_c(
            Key::c,
            ModifierType::CONTROL_MASK | ModifierType::ALT_MASK
        ));
        assert!(!is_plain_ctrl_c(Key::v, ModifierType::CONTROL_MASK));
    }

    #[test]
    fn wsl_shift_tab_accepts_back_tab_keyvals_and_lock_state() {
        use gtk::gdk::{Key, ModifierType};

        for key in [Key::Tab, Key::ISO_Left_Tab] {
            assert!(is_plain_shift_tab(key, ModifierType::SHIFT_MASK));
            assert!(is_plain_shift_tab(
                key,
                ModifierType::SHIFT_MASK | ModifierType::LOCK_MASK
            ));
        }
        assert!(is_plain_shift_tab(Key::ISO_Left_Tab, ModifierType::empty()));
    }

    #[test]
    fn wsl_shift_tab_leaves_plain_tab_and_other_shortcuts_alone() {
        use gtk::gdk::{Key, ModifierType};

        assert!(!is_plain_shift_tab(Key::Tab, ModifierType::empty()));
        assert!(!is_plain_shift_tab(Key::Return, ModifierType::SHIFT_MASK));
        assert!(!is_plain_shift_tab(Key::a, ModifierType::SHIFT_MASK));
        for modifier in [
            ModifierType::CONTROL_MASK,
            ModifierType::ALT_MASK,
            ModifierType::SUPER_MASK,
            ModifierType::HYPER_MASK,
            ModifierType::META_MASK,
        ] {
            for key in [Key::Tab, Key::ISO_Left_Tab] {
                assert!(!is_plain_shift_tab(key, modifier));
                assert!(!is_plain_shift_tab(
                    key,
                    modifier | ModifierType::SHIFT_MASK
                ));
            }
        }
    }

    #[test]
    fn flatpak_ibus_bypass_leaves_text_on_vte_im_path() {
        use gtk::gdk::Key;

        // Character keys must reach IBus so composition works; only the
        // plain non-character / edit keys the 22.04 daemon-path drops are
        // bypassed. Enter is handled by the dedicated commit-ordering
        // controller, not this table, so it stays off the bypass too.
        for key in [
            Key::space,
            Key::a,
            Key::_1,
            Key::question,
            Key::period,
            Key::KP_1,
            Key::KP_Add,
            Key::Return,
            Key::ISO_Enter,
            Key::KP_Enter,
        ] {
            assert!(
                flatpak_ibus_bypass_bytes(key).is_none(),
                "{key:?} must stay on VTE's IM path"
            );
        }
    }

    #[test]
    fn flatpak_ibus_bypass_keeps_navigation_and_function_keys() {
        use gtk::gdk::Key;

        assert_eq!(flatpak_ibus_bypass_bytes(Key::Left), Some(&b"\x1b[D"[..]));
        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::KP_Right),
            Some(&b"\x1b[C"[..])
        );
        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::Insert),
            Some(&b"\x1b[2~"[..])
        );
        assert_eq!(flatpak_ibus_bypass_bytes(Key::F5), Some(&b"\x1b[15~"[..]));
        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::Page_Up),
            Some(&b"\x1b[5~"[..])
        );
        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::KP_Page_Down),
            Some(&b"\x1b[6~"[..])
        );
    }

    #[test]
    fn flatpak_ibus_bypass_covers_deletion_keys() {
        use gtk::gdk::Key;

        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::BackSpace),
            Some(&b"\x7f"[..])
        );
        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::Delete),
            Some(&b"\x1b[3~"[..])
        );
        assert_eq!(
            flatpak_ibus_bypass_bytes(Key::KP_Delete),
            Some(&b"\x1b[3~"[..])
        );
    }

    #[test]
    fn ibus_nav_workaround_defaults_on_in_flatpak_and_wsl() {
        // On by default inside the sandbox, with or without the enable env.
        assert!(should_install_ibus_nav_workaround(
            false, false, true, false
        ));
        assert!(should_install_ibus_nav_workaround(false, true, true, false));
        // On by default under WSL/WSLg.
        assert!(should_install_ibus_nav_workaround(
            false, false, false, true
        ));
        // Force-on outside the sandbox via the enable env.
        assert!(should_install_ibus_nav_workaround(
            false, true, false, false
        ));
        // Off when neither condition holds.
        assert!(!should_install_ibus_nav_workaround(
            false, false, false, false
        ));
        // The disable env wins everywhere (bisection kill switch).
        assert!(!should_install_ibus_nav_workaround(true, true, true, true));
    }

    #[gtk::test]
    async fn closing_terminal_releases_widget_graph() {
        let focus_calls = Rc::new(Cell::new(0));
        let mut callbacks = PaneCallbacks::noop_for_test();
        let counted = focus_calls.clone();
        callbacks.on_focus = Rc::new(RefCell::new(move |_| counted.set(counted.get() + 1)));
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/true".into()],
            None,
            Vec::new(),
            5_000,
            callbacks,
        )
        .unwrap();
        let terminal = pane.widget.downgrade();
        let container = pane.container.downgrade();
        pane.set_minimap(true, 24, 20);
        assert_eq!(pane.widget.margin_end(), 24);
        assert!((pane.terminal_minimap.widget().opacity() - 0.2).abs() < f64::EPSILON);
        pane.set_minimap(false, 24, 20);
        assert_eq!(pane.widget.margin_end(), 0);
        pane.set_minimap(true, 24, 20);
        pane.set_alternate_screen(true);
        assert!(!pane.terminal_minimap.widget().is_visible());
        assert!(pane.terminal_scrollbar.is_visible());
        assert_eq!(pane.widget.margin_end(), 24);
        pane.set_minimap(false, 24, 20);
        assert!(!pane.terminal_minimap.widget().is_visible());
        assert!(pane.terminal_scrollbar.is_visible());
        pane.set_minimap(true, 24, 20);
        assert!(!pane.terminal_minimap.widget().is_visible());
        assert!(pane.terminal_scrollbar.is_visible());
        assert_eq!(pane.widget.margin_end(), 24);
        pane.set_alternate_screen(false);
        assert!(pane.terminal_minimap.widget().is_visible());
        assert!(!pane.terminal_scrollbar.is_visible());
        assert_eq!(pane.widget.margin_end(), 24);
        pane.show_message("minimap release check\n");

        let window = gtk::Window::new();
        window.set_default_size(640, 480);
        window.set_child(Some(&pane.container));
        window.present();
        glib::timeout_future(std::time::Duration::from_millis(30)).await;
        pane.widget.grab_focus();
        let before = focus_calls.get();
        assert!(before > 0);
        for _ in 0..6 {
            flush_pending_preedit(&pane.widget);
        }
        assert_eq!(
            focus_calls.get(),
            before,
            "IME commits must not switch panes"
        );
        gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        pane.widget.grab_focus();
        assert_eq!(
            focus_calls.get(),
            before + 1,
            "real focus must still be reported"
        );
        for activate in [false, true] {
            let controllers = pane.widget.observe_controllers();
            let click = (0..controllers.n_items())
                .filter_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
                .find(|click| click.button() == gtk::gdk::BUTTON_SECONDARY)
                .unwrap();
            click.emit_by_name::<()>("pressed", &[&1i32, &10.0f64, &10.0f64]);
            let popover = pane
                .widget
                .last_child()
                .and_downcast::<gtk::Popover>()
                .unwrap();
            let weak_popover = popover.downgrade();
            glib::timeout_future(std::time::Duration::from_millis(100)).await;
            if activate {
                let copy = popover
                    .child()
                    .unwrap()
                    .first_child()
                    .and_downcast::<gtk::Button>()
                    .unwrap();
                copy.emit_clicked();
            } else {
                popover.popdown();
            }
            drop(popover);
            glib::timeout_future(std::time::Duration::from_millis(30)).await;
            for _ in 0..40 {
                if weak_popover.upgrade().is_none() {
                    break;
                }
                gtk::glib::timeout_future(std::time::Duration::from_millis(25)).await;
            }
            assert!(
                weak_popover.upgrade().is_none(),
                "terminal menu leaked: activate={activate}"
            );
        }
        gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        window.destroy();
        drop(window);

        pane.close_pty();
        drop(pane);
        glib::timeout_future(std::time::Duration::from_millis(30)).await;
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }

        for _ in 0..40 {
            if terminal.upgrade().is_none() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            terminal.upgrade().is_none(),
            "closed terminal retained its VTE widget"
        );
        assert!(
            container.upgrade().is_none(),
            "closed terminal retained its GTK container"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_content_refresh_requests_are_coalesced_and_bounded() {
        let calls = Rc::new(Cell::new(0));
        let retained = Rc::new(());
        let retained_weak = Rc::downgrade(&retained);
        let surface = SurfaceId::new();
        let refresh: Rc<RefCell<dyn FnMut(SurfaceId)>> = {
            let calls = calls.clone();
            Rc::new(RefCell::new(move |changed_surface| {
                let _keep_until_callback_is_released = &retained;
                assert_eq!(changed_surface, surface);
                calls.set(calls.get() + 1);
            }))
        };
        let throttle = Rc::new(AgentContentRefreshThrottle::default());
        for _ in 0..3 {
            schedule_agent_content_refresh(throttle.clone(), refresh.clone(), surface);
        }
        assert_eq!(calls.get(), 0, "refresh must be queued on the event loop");
        drop(refresh);
        wait_for_idle_cycle().await;
        assert_eq!(
            calls.get(),
            1,
            "one repaint burst must enqueue only one Agent refresh"
        );
        assert!(
            retained_weak.upgrade().is_none(),
            "a completed content refresh must release its callback"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn sustained_agent_content_refreshes_are_rate_limited_with_a_trailing_update() {
        let calls = Rc::new(Cell::new(0));
        let surface = SurfaceId::new();
        let refresh: Rc<RefCell<dyn FnMut(SurfaceId)>> = {
            let calls = calls.clone();
            Rc::new(RefCell::new(move |_| calls.set(calls.get() + 1)))
        };
        let throttle = Rc::new(AgentContentRefreshThrottle::default());
        let interval = Duration::from_millis(20);

        schedule_agent_content_refresh_with_interval(
            throttle.clone(),
            refresh.clone(),
            surface,
            interval,
        );
        wait_for_idle_cycle().await;
        assert_eq!(calls.get(), 1, "the leading refresh must stay immediate");

        for _ in 0..20 {
            schedule_agent_content_refresh_with_interval(
                throttle.clone(),
                refresh.clone(),
                surface,
                interval,
            );
        }
        wait_for_idle_cycle().await;
        assert_eq!(calls.get(), 1, "a repaint burst must wait for the interval");
        glib::timeout_future(Duration::from_millis(40)).await;
        assert_eq!(
            calls.get(),
            2,
            "the latest repaint must receive one trailing refresh"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn trailing_agent_content_refresh_stays_responsive() {
        let calls = Rc::new(Cell::new(0));
        let refresh: Rc<RefCell<dyn FnMut(SurfaceId)>> = {
            let calls = calls.clone();
            Rc::new(RefCell::new(move |_| calls.set(calls.get() + 1)))
        };
        let throttle = Rc::new(AgentContentRefreshThrottle::default());
        let surface = SurfaceId::new();

        schedule_agent_content_refresh(throttle.clone(), refresh.clone(), surface);
        wait_for_idle_cycle().await;
        schedule_agent_content_refresh(throttle, refresh, surface);
        glib::timeout_future(Duration::from_millis(150)).await;

        assert_eq!(calls.get(), 2, "working status must refresh within 150 ms");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn terminal_output_requests_an_agent_content_refresh() {
        let calls = Rc::new(Cell::new(0));
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.on_terminal_contents_changed = {
            let calls = calls.clone();
            Rc::new(RefCell::new(move |_| calls.set(calls.get() + 1)))
        };
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sh".into()],
            None,
            Vec::new(),
            5_000,
            callbacks,
        )
        .unwrap();
        let window = gtk::Window::new();
        window.set_child(Some(&pane.container));
        window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        assert!(pane.widget.is_mapped(), "test terminal must be visible");
        pane.write_input(b"printf 'flowmux-ready\\n'\n").unwrap();
        for _ in 0..20 {
            if pane
                .screen_text()
                .as_deref()
                .is_some_and(|text| text.contains("flowmux-ready"))
            {
                break;
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            pane.screen_text()
                .as_deref()
                .is_some_and(|text| text.contains("flowmux-ready")),
            "test shell must become ready"
        );
        wait_for_idle_cycle().await;
        calls.set(0);

        pane.write_input(b"printf 'codex working\\n'\n").unwrap();
        for _ in 0..20 {
            if calls.get() > 0 {
                break;
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            calls.get() > 0,
            "real PTY output must request an Agent content refresh"
        );
        pane.close_pty();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn hidden_terminal_output_refreshes_after_vte_parses() {
        let calls = Rc::new(Cell::new(0));
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.on_terminal_contents_changed = {
            let calls = calls.clone();
            Rc::new(RefCell::new(move |_| calls.set(calls.get() + 1)))
        };
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            // A shell prompt would generate its own refresh independently of the feed below.
            vec!["/bin/sleep".into(), "30".into()],
            None,
            Vec::new(),
            5_000,
            callbacks,
        )
        .unwrap();
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        calls.set(0);

        pane.widget.feed(b"codex working\n");
        for _ in 0..20 {
            if calls.get() > 0 {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(50)).await;
        }

        assert_eq!(
            calls.get(),
            1,
            "hidden parsed output must refresh Agent state"
        );
        assert!(pane.screen_text().unwrap().contains("codex working"));
        calls.set(0);
        let window = gtk::Window::new();
        window.set_child(Some(&pane.container));
        window.present();
        for _ in 0..20 {
            if calls.get() > 0 {
                break;
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(calls.get(), 1, "mapping catches up the visible Agent state");
        pane.close_pty();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn unmapped_terminal_starts_with_a_usable_grid() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/cat".into()],
            None,
            Vec::new(),
            5_000,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        assert!(!pane.widget.is_mapped());
        assert_eq!(pane.widget.column_count(), 80);
        assert_eq!(pane.widget.row_count(), 24);
        pane.write_input(b"working\nresult\nFLOWMUX_TEAM_JOB:background-input\n")
            .unwrap();
        for _ in 0..100 {
            if pane
                .screen_text()
                .is_some_and(|text| text.contains("FLOWMUX_TEAM_JOB:background-input"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert!(pane
            .screen_text()
            .unwrap()
            .contains("FLOWMUX_TEAM_JOB:background-input"));
        pane.widget
            .feed(b"\x1b[?1049h\x1b[20;1Halternate-input\x1b[H");
        pane.terminal_alternate_screen.set(true);
        for _ in 0..100 {
            if pane
                .screen_text()
                .is_some_and(|text| text.contains("alternate-input"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert!(pane.screen_text().unwrap().contains("alternate-input"));
        assert!(!pane.widget.is_mapped());
        pane.close_pty();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn hidden_screen_text_preserves_full_tall_viewport_and_final_cell() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sleep".into(), "30".into()],
            None,
            Vec::new(),
            5_000,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        pane.widget.set_size(100, 100);
        // ED2 after output also exercises VTE's absolute scrollback coordinates.
        pane.widget.feed(b"old frame\r\n\x1b[2J\x1b[H");
        let frame = (1..=100)
            .map(|row| format!("\x1b[{row};1HROW_{row:03}_{}X", ".".repeat(91)))
            .collect::<String>();
        pane.widget.feed(format!("{frame}\x1b[H").as_bytes());
        for _ in 0..100 {
            if pane
                .screen_text()
                .is_some_and(|text| text.contains("ROW_100_"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
        assert!(!pane.widget.is_mapped());
        let text = pane.screen_text().unwrap();
        let status = pane.agent_status_text().unwrap();
        pane.close_pty();
        assert!(text.contains("ROW_001_"), "{text:?}");
        assert!(
            text.contains(&format!("ROW_100_{}X", ".".repeat(91))),
            "{text:?}"
        );
        assert!(!text.contains("old frame"));
        assert!(!status.contains("ROW_001_"));
        assert!(status.lines().count() <= AGENT_STATUS_TEXT_ROWS as usize);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_status_text_excludes_replaced_frames_in_scrollback() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sleep".into(), "30".into()],
            None,
            Vec::new(),
            5_000,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        let window = gtk::Window::new();
        window.set_default_size(800, 600);
        window.set_child(Some(&pane.container));
        window.present();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        let frames: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/fixtures/agent-status/codex-goal.json"
        )))
        .unwrap();
        pane.widget
            .feed(frames["working"].as_str().unwrap().as_bytes());
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        window.set_visible(false);
        pane.widget
            .feed(format!("\x1b[2J\x1b[H{}", frames["completed"].as_str().unwrap()).as_bytes());
        for _ in 0..20 {
            if pane
                .screen_text()
                .is_some_and(|text| text.contains("Goal achieved"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert!(pane.screen_text().unwrap().contains("Goal achieved"));
        let adjustment = pane.widget.vadjustment().unwrap();
        adjustment.set_value(adjustment.lower());
        let text = pane.agent_status_text().unwrap();
        pane.close_pty();
        window.destroy();
        assert_eq!(
            flowmux_core::detect_agent_status_from_signals(Some(&text), None),
            Some(flowmux_core::AgentStatus::Idle),
            "{text}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_status_text_includes_rows_below_alternate_screen_cursor() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sleep".into(), "30".into()],
            None,
            Vec::new(),
            5_000,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        let window = gtk::Window::new();
        window.set_default_size(800, 600);
        window.set_child(Some(&pane.container));
        window.present();
        gtk::glib::timeout_future(Duration::from_millis(100)).await;
        let rows = pane.widget.row_count();
        assert!(rows > 4);
        let footer = "[flowmux-0:node*  \"⠋ work\" 14:25 09-Sep-26";
        // feed() bypasses the PTY mode observer used by a real tmux channel.
        pane.set_alternate_screen(true);
        pane.widget.feed(
            format!(
                "\x1b[?1049h\x1b[{rows};1H{footer}\x1b[{};1H› Ask Codex to do anything",
                rows - 4
            )
            .as_bytes(),
        );
        for _ in 0..20 {
            if pane.screen_text().is_some_and(|text| text.contains(footer)) {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        assert!(pane.screen_text().unwrap().contains(footer));
        let text = pane.agent_status_text().unwrap();
        pane.close_pty();
        window.close();
        assert!(
            text.contains(footer),
            "status row below cursor missing: {text:?}"
        );
        assert_eq!(
            flowmux_core::detect_agent_status_from_signals(Some(&text), None),
            Some(flowmux_core::AgentStatus::Working)
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn agent_status_text_keeps_only_the_latest_80_rows() {
        let pane = GhosttyPane::spawn(
            PaneId::new(),
            SurfaceId::new(),
            vec!["/bin/sh".into()],
            None,
            Vec::new(),
            5_000,
            PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        let lines = (0..100)
            .map(|index| format!("agent-row-{index:03}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        pane.widget.feed(format!("\x1b[2J\x1b[H{lines}").as_bytes());

        for _ in 0..20 {
            if pane
                .agent_status_text()
                .is_some_and(|text| text.contains("agent-row-099"))
            {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(25)).await;
        }
        let text = pane.agent_status_text().expect("recent terminal text");
        assert!(text.contains("agent-row-099"));
        assert!(!text.contains("agent-row-000"));
        assert!(text.lines().count() <= AGENT_STATUS_TEXT_ROWS as usize);
        pane.close_pty();
    }
}
