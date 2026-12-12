// SPDX-License-Identifier: GPL-3.0-or-later
//! User options persisted at `<config dir>/flowmux/options.json`. Missing
//! fields use serde defaults; loading clamps numeric settings.

use crate::keybindings::KeybindingOverrides;
use flowmux_core::AgentNotificationTarget;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const ZOOM_MIN: u16 = 50;
pub const ZOOM_MAX: u16 = 200;
pub const ZOOM_DEFAULT: u16 = 100;
/// The chat text sizes, in percent of the usual size: the option's choices, and the steps a
/// chat's own zoom takes.
pub const CHAT_TEXT_STEPS: [u16; 8] = [80, 90, 100, 110, 125, 150, 175, 200];
pub const CHAT_TEXT_DEFAULT: u16 = 100;
/// The chat line heights the options offer, in percent of the text size.
pub const CHAT_LINE_HEIGHTS: [u16; 5] = [130, 140, 150, 160, 180];

pub const FOCUS_BORDER_COLOR_DEFAULT: &str = "#fff4b3";

pub const FOCUS_BORDER_OPACITY_MIN: u8 = 0;
pub const FOCUS_BORDER_OPACITY_MAX: u8 = 100;
pub const FOCUS_BORDER_OPACITY_DEFAULT: u8 = 30;

pub const PERSIST_BROWSER_SESSION_DEFAULT: bool = true;

/// Resume supported coding-agent sessions captured by lifecycle hooks when a
/// persisted terminal tab is rebuilt after relaunch.
pub const AUTO_RESUME_AGENT_SESSIONS_DEFAULT: bool = true;

/// Time to retain verified-idle managed agents after the last GUI disconnects.
pub const AGENT_IDLE_TIMEOUT_MINUTES_DEFAULT: u32 = 30;
pub const AGENT_IDLE_TIMEOUT_MINUTES_MIN: u32 = 1;
pub const AGENT_IDLE_TIMEOUT_MINUTES_MAX: u32 = 10_080;

/// Persist and replay bounded terminal scrollback on relaunch.
pub const RESTORE_TERMINAL_SCROLLBACK_DEFAULT: bool = true;

pub const SCROLLBACK_LINES_DEFAULT: u32 = 5_000;
pub const SCROLLBACK_LINES_MIN: u32 = 1_000;
pub const SCROLLBACK_LINES_MAX: u32 = 1_000_000;

pub const TERMINAL_WHEEL_SCROLL_MIN: f64 = 0.5;
pub const TERMINAL_WHEEL_SCROLL_MAX: f64 = 5.0;
pub const TERMINAL_WHEEL_SCROLL_DEFAULT: f64 = 1.0;

pub const TERMINAL_MINIMAP_ENABLED_DEFAULT: bool = true;
pub const TERMINAL_MINIMAP_WIDTH_MIN: u16 = 12;
pub const TERMINAL_MINIMAP_WIDTH_MAX: u16 = 96;
pub const TERMINAL_MINIMAP_WIDTH_DEFAULT: u16 = 40;
pub const TERMINAL_MINIMAP_OPACITY_MIN: u8 = 0;
pub const TERMINAL_MINIMAP_OPACITY_MAX: u8 = 100;
pub const TERMINAL_MINIMAP_OPACITY_DEFAULT: u8 = 50;

pub const SYSTEM_NOTIFICATIONS_ENABLED_DEFAULT: bool = true;

/// Default for [`Options::agent_bar_mode`]. Agent Activity starts in the
/// resizable lower part of the side panel; users can switch it to the compact
/// bottom bar.
pub const AGENT_BAR_MODE_DEFAULT: bool = false;

pub const CURSOR_BLINK_DEFAULT: bool = true;

pub const EDITOR_MINIMAP_ENABLED_DEFAULT: bool = true;

/// Cursor blink half-period in milliseconds. GTK takes twice this value
/// for its full blink cycle.
pub const CURSOR_BLINK_INTERVAL_MIN: u32 = 100;
pub const CURSOR_BLINK_INTERVAL_MAX: u32 = 2000;
pub const CURSOR_BLINK_INTERVAL_DEFAULT: u32 = 530;

/// Stable identity of a usage window; changing values and reset times are not keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBarPin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub label: String,
    pub scope: Option<String>,
    pub duration_minutes: Option<u64>,
}

/// None preserves the automatic footer; an empty list explicitly hides that provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageBarPins {
    pub claude: Option<Vec<UsageBarPin>>,
    pub codex: Option<Vec<UsageBarPin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<Vec<UsageBarPin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini: Option<Vec<UsageBarPin>>,
}

/// Profile selection for new browser tabs. Every variant uses the platform
/// WebKit backend; Chrome/Firefox labels do not launch external engines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserEngine {
    /// Default in-pane WebKit profile.
    #[default]
    Webkit,
    /// Chromium family.
    Chrome,
    /// Firefox family.
    Firefox,
    /// User-named browser profile.
    Custom { name: String },
}

impl BrowserEngine {
    /// Human-readable label for the options dialog and debug logs.
    pub fn label(&self) -> String {
        match self {
            Self::Webkit => "WebKit".into(),
            Self::Chrome => "Chrome".into(),
            Self::Firefox => "Firefox".into(),
            Self::Custom { name } => {
                if name.is_empty() {
                    "Custom".into()
                } else {
                    name.clone()
                }
            }
        }
    }
}

/// Order of the side panel's Agents list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSortMode {
    /// Unresolved input first, then failures and results needing review.
    #[default]
    Attention,
    /// Workspace order, then pane/tab order inside each workspace.
    Workspace,
    /// Most recently finished agents first.
    RecentlyFinished,
    /// Agents that finished longest ago first.
    OldestFinished,
}

impl AgentSortMode {
    /// The mode the Agents list sort button switches to on click.
    pub fn next(self) -> Self {
        match self {
            Self::Attention => Self::Workspace,
            Self::Workspace => Self::RecentlyFinished,
            Self::RecentlyFinished => Self::OldestFinished,
            Self::OldestFinished => Self::Attention,
        }
    }
}

pub const CHILD_OOM_SCORE_ADJ_DEFAULT: i32 = 500;
pub const CHILD_OOM_SCORE_ADJ_MAX: i32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProcessIsolation {
    #[default]
    Auto,
    Off,
}

fn default_child_oom_score_adj() -> i32 {
    CHILD_OOM_SCORE_ADJ_DEFAULT
}

/// Sizes use binary multiples; invalid or overflowing values disable the limit.
pub fn parse_memory_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let value: u64 = text[..end].parse().ok()?;
    let multiplier = match text[end..].to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" | "KIB" => 1 << 10,
        "M" | "MB" | "MIB" => 1 << 20,
        "G" | "GB" | "GIB" => 1 << 30,
        "T" | "TB" | "TIB" => 1 << 40,
        _ => return None,
    };
    value.checked_mul(multiplier)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Options {
    #[serde(default)]
    pub process_isolation: ProcessIsolation,
    #[serde(default = "default_child_oom_score_adj")]
    pub child_oom_score_adj: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_memory_high: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_memory_max: Option<String>,
    #[serde(default = "default_zoom")]
    pub zoom_percent: u16,
    #[serde(default)]
    pub default_browser_engine: BrowserEngine,
    /// Focused-pane 1px border color in CSS form, usually `#rrggbb`.
    /// The color selected from the options dialog is stored as-is; invalid or
    /// empty values fall back to [`FOCUS_BORDER_COLOR_DEFAULT`].
    #[serde(default = "default_focus_color")]
    pub focus_border_color: String,
    /// Follow theme brightness. None migrates legacy default colors/opacity
    /// automatically, while preserving legacy custom focus settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_border_auto: Option<bool>,
    /// Focus border opacity (%: `0..=100`). 100 is opaque, 0 is transparent.
    /// Selected by the options dialog slider; out-of-range values are clamped
    /// by [`Options::clamp_focus_border_opacity`].
    #[serde(default = "default_focus_border_opacity")]
    pub focus_border_opacity: u8,
    /// When true, browser tabs persist cookies, localStorage, IndexedDB, and
    /// related site data across flowmux restarts so logins and other site
    /// state survive a quit/relaunch. When false, the WebKit network session
    /// is built ephemerally and every launch starts signed-out.
    /// Default: [`PERSIST_BROWSER_SESSION_DEFAULT`] (`true`).
    #[serde(default = "default_persist_browser_session")]
    pub persist_browser_session: bool,
    #[serde(default = "default_auto_resume_agent_sessions")]
    pub auto_resume_agent_sessions: bool,
    #[serde(default = "default_agent_idle_timeout_minutes")]
    pub agent_idle_timeout_minutes: u32,
    #[serde(default = "default_restore_terminal_scrollback")]
    pub restore_terminal_scrollback: bool,
    /// Scrollback capacity for new terminal tabs. `None` uses
    /// [`SCROLLBACK_LINES_DEFAULT`].
    #[serde(default)]
    pub scrollback_lines: Option<u32>,
    /// Multiplier for mouse-wheel events; precise trackpad scrolling is unchanged.
    #[serde(default = "default_terminal_wheel_scroll_multiplier")]
    pub terminal_wheel_scroll_multiplier: f64,
    /// Show a terminal overview on terminal tabs. A single-screen terminal is
    /// still sampled, but only scrollback can be navigated.
    #[serde(default = "default_terminal_minimap_enabled")]
    pub terminal_minimap_enabled: bool,
    /// Terminal minimap width in pixels.
    #[serde(default = "default_terminal_minimap_width")]
    pub terminal_minimap_width: u16,
    /// Terminal minimap opacity as a percentage.
    #[serde(default = "default_terminal_minimap_opacity")]
    pub terminal_minimap_opacity: u8,
    /// Shell command used by newly created terminal tabs. `None` resolves from
    /// `$SHELL`; per-tab shell requests override this value.
    #[serde(default)]
    pub default_shell: Option<String>,
    /// When true, notifications are delivered as system desktop toasts
    /// through the GTK D-Bus notification API, in addition to the in-app bell list. When false,
    /// notifications still appear in the in-app bell list but no system toast
    /// is sent. Default: [`SYSTEM_NOTIFICATIONS_ENABLED_DEFAULT`] (`true`).
    #[serde(default = "default_system_notifications_enabled")]
    pub system_notifications_enabled: bool,
    /// When true, show live agents in the bottom bar. When false, show Agent
    /// Activity in the resizable lower part of the side panel. Default:
    /// [`AGENT_BAR_MODE_DEFAULT`] (`false`).
    #[serde(default = "default_agent_bar_mode")]
    pub agent_bar_mode: bool,
    /// Order of the side panel's Agents list. Default: workspace order.
    #[serde(default)]
    pub agent_sort_mode: AgentSortMode,
    /// Show the compact AI usage footer. Enabled by default.
    #[serde(default = "default_usage_bar_enabled")]
    pub usage_bar_enabled: bool,
    #[serde(default)]
    pub usage_bar_pins: UsageBarPins,
    /// When true, the terminal cursor blinks. Default:
    /// [`CURSOR_BLINK_DEFAULT`] (`true`).
    #[serde(default = "default_cursor_blink")]
    pub cursor_blink: bool,
    /// When true, show the draggable code minimap in editor tabs. Default:
    /// [`EDITOR_MINIMAP_ENABLED_DEFAULT`] (`true`).
    #[serde(default = "default_editor_minimap_enabled")]
    pub editor_minimap_enabled: bool,
    /// Cursor blink half-period in milliseconds (time shown before toggling).
    /// Clamped to `[CURSOR_BLINK_INTERVAL_MIN, CURSOR_BLINK_INTERVAL_MAX]` by
    /// [`Options::clamp_cursor_blink_interval`]. Default:
    /// [`CURSOR_BLINK_INTERVAL_DEFAULT`].
    #[serde(default = "default_cursor_blink_interval")]
    pub cursor_blink_interval_ms: u32,
    /// Terminal and editor font family selected in the options dialog. `None` means
    /// "inherit the resolved theme font" (the `font-family` from the theme
    /// file, or the built-in `monospace` fallback). A `Some` value overrides
    /// the theme font for all terminals live.
    #[serde(default)]
    pub font_family: Option<String>,
    /// Terminal and editor font size in points. `None` inherits the resolved theme size
    /// (the theme file's `font-size`, or the built-in 12pt fallback).
    #[serde(default)]
    pub font_size: Option<f32>,
    /// Where agent notification attention should blink. Default is the
    /// bottom agent bar so workspace rows stay quiet unless requested.
    #[serde(default)]
    pub agent_notification_target: AgentNotificationTarget,
    /// Built-in theme preset id selected in the Theme tab (see
    /// [`crate::presets::PRESETS`]). `None` keeps the legacy behavior:
    /// the user's `~/.config/flowmux/theme` file if present, otherwise
    /// the built-in default look.
    #[serde(default)]
    pub theme: Option<String>,
    /// Per-color overrides layered on top of the selected theme.
    #[serde(default)]
    pub theme_overrides: ThemeOverrides,
    /// User overrides for keyboard shortcuts. Partial overlay over the
    /// built-in defaults exposed by
    /// [`crate::keybindings::defaults`] — actions absent from this map
    /// keep their defaults, and an empty accel array marks an action as
    /// explicitly unbound. Unknown keys are dropped at install time
    /// with a warning so a typo in `options.json` does not break the
    /// rest of the config.
    #[serde(default)]
    pub keybindings: KeybindingOverrides,
    /// Experimental: chat tabs answer permission requests from the listed agents with their
    /// allow-once choice, without asking. Questions, plans and requests for more sandbox
    /// access still wait for the user.
    #[serde(default)]
    pub chat_auto_allow: bool,
    /// Agent names, as chat tabs name them, whose permission requests the option allows.
    #[serde(default)]
    pub chat_auto_allow_agents: Vec<String>,
    /// Chat text size in percent of its usual size. A chat's own zoom steps from it.
    #[serde(default = "default_chat_text")]
    pub chat_text_percent: u16,
    /// Chat line height in percent of the text size; unset keeps the font's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_line_height_percent: Option<u16>,
}

fn default_chat_text() -> u16 {
    CHAT_TEXT_DEFAULT
}

fn default_zoom() -> u16 {
    ZOOM_DEFAULT
}

fn default_focus_color() -> String {
    FOCUS_BORDER_COLOR_DEFAULT.to_string()
}

fn default_focus_border_opacity() -> u8 {
    FOCUS_BORDER_OPACITY_DEFAULT
}

fn default_persist_browser_session() -> bool {
    PERSIST_BROWSER_SESSION_DEFAULT
}

fn default_auto_resume_agent_sessions() -> bool {
    AUTO_RESUME_AGENT_SESSIONS_DEFAULT
}

fn default_restore_terminal_scrollback() -> bool {
    RESTORE_TERMINAL_SCROLLBACK_DEFAULT
}

fn default_agent_idle_timeout_minutes() -> u32 {
    AGENT_IDLE_TIMEOUT_MINUTES_DEFAULT
}

fn default_terminal_minimap_enabled() -> bool {
    TERMINAL_MINIMAP_ENABLED_DEFAULT
}

fn default_terminal_wheel_scroll_multiplier() -> f64 {
    TERMINAL_WHEEL_SCROLL_DEFAULT
}

fn default_terminal_minimap_width() -> u16 {
    TERMINAL_MINIMAP_WIDTH_DEFAULT
}

fn default_terminal_minimap_opacity() -> u8 {
    TERMINAL_MINIMAP_OPACITY_DEFAULT
}

fn default_system_notifications_enabled() -> bool {
    SYSTEM_NOTIFICATIONS_ENABLED_DEFAULT
}

fn default_agent_bar_mode() -> bool {
    AGENT_BAR_MODE_DEFAULT
}

fn default_usage_bar_enabled() -> bool {
    true
}

fn default_cursor_blink() -> bool {
    CURSOR_BLINK_DEFAULT
}

fn default_editor_minimap_enabled() -> bool {
    EDITOR_MINIMAP_ENABLED_DEFAULT
}

fn default_cursor_blink_interval() -> u32 {
    CURSOR_BLINK_INTERVAL_DEFAULT
}

impl Default for Options {
    fn default() -> Self {
        Self {
            process_isolation: ProcessIsolation::Auto,
            child_oom_score_adj: CHILD_OOM_SCORE_ADJ_DEFAULT,
            pane_memory_high: None,
            pane_memory_max: None,
            zoom_percent: ZOOM_DEFAULT,
            default_browser_engine: BrowserEngine::default(),
            focus_border_color: default_focus_color(),
            focus_border_auto: None,
            focus_border_opacity: default_focus_border_opacity(),
            persist_browser_session: default_persist_browser_session(),
            auto_resume_agent_sessions: default_auto_resume_agent_sessions(),
            agent_idle_timeout_minutes: default_agent_idle_timeout_minutes(),
            restore_terminal_scrollback: default_restore_terminal_scrollback(),
            scrollback_lines: None,
            terminal_wheel_scroll_multiplier: default_terminal_wheel_scroll_multiplier(),
            terminal_minimap_enabled: default_terminal_minimap_enabled(),
            terminal_minimap_width: default_terminal_minimap_width(),
            terminal_minimap_opacity: default_terminal_minimap_opacity(),
            default_shell: None,
            system_notifications_enabled: default_system_notifications_enabled(),
            agent_bar_mode: default_agent_bar_mode(),
            agent_sort_mode: AgentSortMode::default(),
            usage_bar_enabled: default_usage_bar_enabled(),
            usage_bar_pins: UsageBarPins::default(),
            cursor_blink: default_cursor_blink(),
            editor_minimap_enabled: default_editor_minimap_enabled(),
            cursor_blink_interval_ms: default_cursor_blink_interval(),
            font_family: None,
            font_size: None,
            agent_notification_target: AgentNotificationTarget::default(),
            theme: None,
            theme_overrides: ThemeOverrides::default(),
            keybindings: KeybindingOverrides::default(),
            chat_auto_allow: false,
            chat_auto_allow_agents: Vec::new(),
            chat_text_percent: CHAT_TEXT_DEFAULT,
            chat_line_height_percent: None,
        }
    }
}

/// Individual color overrides from the Theme tab. Every field is a hex
/// color (`#rrggbb`); `None` inherits the selected theme's value. Invalid
/// entries are ignored at resolve time by [`ThemeOverrides::to_ghostty`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeOverrides {
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub foreground: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub selection_background: Option<String>,
    #[serde(default)]
    pub selection_foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_background: Option<String>,
}

impl ThemeOverrides {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Overlay config for [`crate::ghostty::GhosttyConfig::merge`]. Only
    /// valid hex colors survive so a hand-edited `options.json` cannot
    /// inject arbitrary strings into the theme pipeline.
    pub fn to_ghostty(&self) -> crate::ghostty::GhosttyConfig {
        let valid =
            |color: &Option<String>| color.clone().filter(|value| is_valid_hex_color(value));
        crate::ghostty::GhosttyConfig {
            background: valid(&self.background),
            foreground: valid(&self.foreground),
            cursor_color: valid(&self.cursor),
            selection_background: valid(&self.selection_background),
            selection_foreground: valid(&self.selection_foreground),
            chat_background: valid(&self.chat_background),
            ..Default::default()
        }
    }
}

impl Options {
    pub fn clamp_agent_idle_timeout_minutes(value: u32) -> u32 {
        value.clamp(
            AGENT_IDLE_TIMEOUT_MINUTES_MIN,
            AGENT_IDLE_TIMEOUT_MINUTES_MAX,
        )
    }

    pub fn agent_idle_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            u64::from(Self::clamp_agent_idle_timeout_minutes(
                self.agent_idle_timeout_minutes,
            )) * 60,
        )
    }

    pub fn clamp_child_oom_score_adj(value: i32) -> i32 {
        value.clamp(0, CHILD_OOM_SCORE_ADJ_MAX)
    }

    pub fn child_oom_score_adj_or_none(&self) -> Option<i32> {
        let value = Self::clamp_child_oom_score_adj(self.child_oom_score_adj);
        (value != 0).then_some(value)
    }

    pub fn pane_memory_high_bytes(&self) -> Option<u64> {
        self.pane_memory_high.as_deref().and_then(parse_memory_size)
    }

    pub fn pane_memory_max_bytes(&self) -> Option<u64> {
        self.pane_memory_max.as_deref().and_then(parse_memory_size)
    }

    /// Percentage clamped to `[ZOOM_MIN, ZOOM_MAX]`.
    pub fn clamp_zoom(p: u16) -> u16 {
        p.clamp(ZOOM_MIN, ZOOM_MAX)
    }

    /// Chat text size clamped to the smallest and largest of [`CHAT_TEXT_STEPS`].
    pub fn clamp_chat_text(percent: u16) -> u16 {
        percent.clamp(
            CHAT_TEXT_STEPS[0],
            CHAT_TEXT_STEPS[CHAT_TEXT_STEPS.len() - 1],
        )
    }

    /// Chat line height clamped to `100..=200` percent of the text size.
    pub fn clamp_chat_line_height(percent: u16) -> u16 {
        percent.clamp(100, 200)
    }

    /// Blink interval clamped to
    /// `[CURSOR_BLINK_INTERVAL_MIN, CURSOR_BLINK_INTERVAL_MAX]` ms.
    pub fn clamp_cursor_blink_interval(ms: u32) -> u32 {
        ms.clamp(CURSOR_BLINK_INTERVAL_MIN, CURSOR_BLINK_INTERVAL_MAX)
    }

    /// Scale in 0.5..=2.0 form for terminal font sizing and WebView zoom.
    pub fn zoom_factor(&self) -> f64 {
        Self::clamp_zoom(self.zoom_percent) as f64 / 100.0
    }

    /// Builder-style setter such as `with_zoom_percent(120)`, clamped immediately.
    pub fn with_zoom_percent(mut self, p: u16) -> Self {
        self.zoom_percent = Self::clamp_zoom(p);
        self
    }

    /// Replace the default engine for new browser tabs.
    pub fn with_engine(mut self, engine: BrowserEngine) -> Self {
        self.default_browser_engine = engine;
        self
    }

    /// Set a new focus border color. Invalid values, including empty strings,
    /// missing `#`, or non-hex content, fall back to the default color.
    pub fn with_focus_border_color(mut self, color: impl Into<String>) -> Self {
        self.focus_border_auto = Some(false);
        let color = color.into();
        self.focus_border_color = if is_valid_hex_color(&color) {
            color
        } else {
            FOCUS_BORDER_COLOR_DEFAULT.to_string()
        };
        self
    }

    /// Same validation used during load-time sanitization.
    pub fn focus_border_color_or_default(&self) -> &str {
        if is_valid_hex_color(&self.focus_border_color) {
            &self.focus_border_color
        } else {
            FOCUS_BORDER_COLOR_DEFAULT
        }
    }

    /// Focus border opacity percentage clamped to 0..=100.
    pub fn clamp_focus_border_opacity(p: u8) -> u8 {
        p.clamp(FOCUS_BORDER_OPACITY_MIN, FOCUS_BORDER_OPACITY_MAX)
    }

    /// Alpha value in 0.0..=1.0 form for CSS rgba().
    pub fn focus_border_alpha(&self) -> f32 {
        Self::clamp_focus_border_opacity(self.focus_border_opacity) as f32 / 100.0
    }

    pub fn automatic_focus_border(&self) -> bool {
        self.focus_border_auto.unwrap_or_else(|| {
            self.focus_border_color_or_default() == FOCUS_BORDER_COLOR_DEFAULT
                && self.focus_border_opacity == FOCUS_BORDER_OPACITY_DEFAULT
        })
    }

    /// Builder-style setter, clamped immediately.
    pub fn with_focus_border_opacity(mut self, p: u8) -> Self {
        self.focus_border_auto = Some(false);
        self.focus_border_opacity = Self::clamp_focus_border_opacity(p);
        self
    }

    /// Builder-style setter for the browser-session persistence flag.
    pub fn with_persist_browser_session(mut self, persist: bool) -> Self {
        self.persist_browser_session = persist;
        self
    }

    pub fn with_auto_resume_agent_sessions(mut self, enabled: bool) -> Self {
        self.auto_resume_agent_sessions = enabled;
        self
    }

    pub fn with_restore_terminal_scrollback(mut self, enabled: bool) -> Self {
        self.restore_terminal_scrollback = enabled;
        self
    }

    pub fn clamp_scrollback_lines(lines: u32) -> u32 {
        lines.clamp(SCROLLBACK_LINES_MIN, SCROLLBACK_LINES_MAX)
    }

    pub fn clamp_terminal_wheel_scroll_multiplier(value: f64) -> f64 {
        if value.is_finite() {
            value.clamp(TERMINAL_WHEEL_SCROLL_MIN, TERMINAL_WHEEL_SCROLL_MAX)
        } else {
            TERMINAL_WHEEL_SCROLL_DEFAULT
        }
    }

    pub fn scrollback_lines_or_default(&self) -> u32 {
        Self::clamp_scrollback_lines(self.scrollback_lines.unwrap_or(SCROLLBACK_LINES_DEFAULT))
    }

    pub fn with_scrollback_lines(mut self, lines: Option<u32>) -> Self {
        self.scrollback_lines = lines.map(Self::clamp_scrollback_lines);
        self
    }

    pub fn clamp_terminal_minimap_width(width: u16) -> u16 {
        width.clamp(TERMINAL_MINIMAP_WIDTH_MIN, TERMINAL_MINIMAP_WIDTH_MAX)
    }

    pub fn clamp_terminal_minimap_opacity(opacity: u8) -> u8 {
        opacity.clamp(TERMINAL_MINIMAP_OPACITY_MIN, TERMINAL_MINIMAP_OPACITY_MAX)
    }

    /// Trim a configured shell and map empty text to `$SHELL` behavior.
    pub fn normalize_default_shell(shell: Option<String>) -> Option<String> {
        shell
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    /// Builder-style setter for the default terminal shell.
    pub fn with_default_shell(mut self, shell: Option<String>) -> Self {
        self.default_shell = Self::normalize_default_shell(shell);
        self
    }

    /// Builder-style setter for the bottom Agent Bar visibility flag.
    pub fn with_agent_bar_mode(mut self, enabled: bool) -> Self {
        self.agent_bar_mode = enabled;
        self
    }

    /// Builder-style setter for the terminal font family. An empty string
    /// resets to `None` (inherit the theme font).
    pub fn with_font_family(mut self, family: Option<String>) -> Self {
        self.font_family = family.filter(|s| !s.trim().is_empty());
        self
    }

    /// Builder-style setter for the terminal font size in points.
    pub fn with_font_size(mut self, size: Option<f32>) -> Self {
        self.font_size = size;
        self
    }

    pub fn with_agent_notification_target(mut self, target: AgentNotificationTarget) -> Self {
        self.agent_notification_target = target;
        self
    }
}

/// Check whether a string is an allowed hex CSS color form:
///   `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa`
/// Other forms, such as rgba() or color names, are rejected conservatively so
/// option files fall back to the default.
pub fn is_valid_hex_color(s: &str) -> bool {
    let Some(body) = s.strip_prefix('#') else {
        return false;
    };
    matches!(body.len(), 3 | 4 | 6 | 8) && body.chars().all(|c| c.is_ascii_hexdigit())
}

/// Path to `$XDG_CONFIG_HOME/flowmux/options.json`, or `None` when the XDG dir
/// cannot be resolved.
pub fn options_path() -> Option<PathBuf> {
    crate::paths::config_dir().map(|d| d.join("options.json"))
}

/// Load [`Options`] from the options file. Missing or corrupt files return
/// defaults. Zoom is always returned clamped.
pub fn load() -> Options {
    let Some(path) = options_path() else {
        return Options::default();
    };
    let Ok(s) = std::fs::read_to_string(&path) else {
        return Options::default();
    };
    let opts: Options = match serde_json::from_str(&s) {
        Ok(o) => o,
        Err(_) => return Options::default(),
    };
    normalize_options(opts)
}

/// Why [`load`] fell back to defaults: the options file exists but cannot be
/// read or parsed. Names the file and, for a parse error, the position.
pub fn load_error() -> Option<String> {
    let path = options_path()?;
    let error = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<Options>(&text).err()?.to_string(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => error.to_string(),
    };
    Some(format!("{}: {error}", path.display()))
}

fn normalize_options(opts: Options) -> Options {
    let focus_border_color = if is_valid_hex_color(&opts.focus_border_color) {
        opts.focus_border_color
    } else {
        FOCUS_BORDER_COLOR_DEFAULT.to_string()
    };
    Options {
        zoom_percent: Options::clamp_zoom(opts.zoom_percent),
        agent_idle_timeout_minutes: Options::clamp_agent_idle_timeout_minutes(
            opts.agent_idle_timeout_minutes,
        ),
        focus_border_color,
        focus_border_opacity: Options::clamp_focus_border_opacity(opts.focus_border_opacity),
        scrollback_lines: opts.scrollback_lines.map(Options::clamp_scrollback_lines),
        terminal_wheel_scroll_multiplier: Options::clamp_terminal_wheel_scroll_multiplier(
            opts.terminal_wheel_scroll_multiplier,
        ),
        terminal_minimap_width: Options::clamp_terminal_minimap_width(opts.terminal_minimap_width),
        terminal_minimap_opacity: Options::clamp_terminal_minimap_opacity(
            opts.terminal_minimap_opacity,
        ),
        default_shell: Options::normalize_default_shell(opts.default_shell),
        chat_text_percent: Options::clamp_chat_text(opts.chat_text_percent),
        chat_line_height_percent: opts
            .chat_line_height_percent
            .map(Options::clamp_chat_line_height),
        ..opts
    }
}

/// Replace the complete options file atomically. Interactive callers should
/// use [`save_changes`] to preserve changes made by other windows.
pub fn save(opts: &Options) -> std::io::Result<()> {
    let path = options_path().ok_or_else(|| std::io::Error::other("XDG config dir unavailable"))?;
    let _lock = lock_options(&path)?;
    write_options(&path, &serde_json::to_value(opts)?)
}

/// Apply only this window's changes to the latest file under its write lock.
/// Invalid existing files are preserved and reported instead of reset.
pub fn save_changes(before: &Options, after: &Options) -> std::io::Result<Options> {
    if before == after {
        return Ok(after.clone());
    }
    let path = options_path().ok_or_else(|| std::io::Error::other("XDG config dir unavailable"))?;
    let _lock = lock_options(&path)?;
    let mut current = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::to_value(Options::default())?
        }
        Err(error) => return Err(error),
    };
    serde_json::from_value::<Options>(current.clone())?;
    apply_option_changes(
        &mut current,
        &serde_json::to_value(before)?,
        &serde_json::to_value(after)?,
    );
    let merged = serde_json::from_value(current.clone())?;
    write_options(&path, &current)?;
    Ok(normalize_options(merged))
}

fn apply_option_changes(
    current: &mut serde_json::Value,
    before: &serde_json::Value,
    after: &serde_json::Value,
) {
    if before == after {
        return;
    }
    if let (Some(current), Some(before), Some(after)) = (
        current.as_object_mut(),
        before.as_object(),
        after.as_object(),
    ) {
        for key in before.keys() {
            if !after.contains_key(key) {
                current.remove(key);
            }
        }
        for (key, value) in after {
            if before.get(key) == Some(value) {
                continue;
            }
            apply_option_changes(
                current.entry(key).or_insert(serde_json::Value::Null),
                before.get(key).unwrap_or(&serde_json::Value::Null),
                value,
            );
        }
    } else {
        *current = after.clone();
    }
}

fn lock_options(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn write_options(path: &Path, value: &serde_json::Value) -> std::io::Result<()> {
    crate::atomic_file::replace(path, |file| Ok(serde_json::to_writer_pretty(file, value)?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn isolation_options_have_spec_defaults() {
        let o = Options::default();
        assert_eq!(o.process_isolation, ProcessIsolation::Auto);
        assert_eq!(o.child_oom_score_adj, 500);
        assert_eq!(o.pane_memory_high, None);
        assert_eq!(o.pane_memory_max, None);
        let parsed: Options = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.process_isolation, ProcessIsolation::Auto);
        assert_eq!(parsed.child_oom_score_adj, 500);
    }

    #[test]
    fn isolation_options_round_trip_and_clamp() {
        let parsed: Options = serde_json::from_str(
            r#"{"process_isolation":"off","child_oom_score_adj":5000,"pane_memory_max":"64M"}"#,
        )
        .unwrap();
        assert_eq!(parsed.process_isolation, ProcessIsolation::Off);
        assert_eq!(parsed.child_oom_score_adj_or_none(), Some(1000));
        assert_eq!(parsed.pane_memory_max_bytes(), Some(64 * 1024 * 1024));
        assert_eq!(Options::clamp_child_oom_score_adj(-7), 0);
        let zero = Options {
            child_oom_score_adj: 0,
            ..Options::default()
        };
        assert_eq!(zero.child_oom_score_adj_or_none(), None);
        let json = serde_json::to_string(&parsed).unwrap();
        assert!(json.contains("\"process_isolation\":\"off\""));
        assert!(!json.contains("pane_memory_high"));
    }

    #[test]
    fn parse_memory_size_accepts_binary_suffixes_only() {
        assert_eq!(parse_memory_size("512"), Some(512));
        assert_eq!(parse_memory_size(" 4g "), Some(4 << 30));
        assert_eq!(parse_memory_size("64MiB"), Some(64 << 20));
        assert_eq!(parse_memory_size("1T"), Some(1 << 40));
        assert_eq!(parse_memory_size("12KB"), Some(12 << 10));
        assert_eq!(parse_memory_size("-1"), None);
        assert_eq!(parse_memory_size("4 G"), None);
        assert_eq!(parse_memory_size("lots"), None);
        assert_eq!(parse_memory_size(""), None);
        assert_eq!(parse_memory_size("18446744073709551615T"), None);
        assert_eq!(parse_memory_size("+4G"), None);
        assert_eq!(parse_memory_size("0"), Some(0));
    }

    use super::*;

    #[test]
    fn old_options_default_to_thirty_minutes_and_bounds_are_safe() {
        let old: Options = serde_json::from_str("{}").unwrap();
        assert_eq!(old.agent_idle_timeout_minutes, 30);
        assert_eq!(
            old.agent_idle_timeout(),
            std::time::Duration::from_secs(1800)
        );
        for (input, expected) in [(0, 1), (1, 1), (45, 45), (u32::MAX, 10_080)] {
            let options = normalize_options(Options {
                agent_idle_timeout_minutes: input,
                ..Options::default()
            });
            assert_eq!(options.agent_idle_timeout_minutes, expected);
            let roundtrip: Options =
                serde_json::from_slice(&serde_json::to_vec(&options).unwrap()).unwrap();
            assert_eq!(roundtrip.agent_idle_timeout(), options.agent_idle_timeout());
        }
    }

    fn with_xdg<R>(f: impl FnOnce(&std::path::Path) -> R) -> R {
        let _g = crate::test_env::env_lock().lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let prev = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", tmp.path());
        let result = f(tmp.path());
        match prev {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        result
    }

    #[test]
    fn usage_bar_pins_preserve_legacy_defaults_empty_selection_and_stale_edits() {
        let before = Options::default();
        let mut legacy = serde_json::to_value(&before).unwrap();
        legacy.as_object_mut().unwrap().remove("usage_bar_pins");
        assert_eq!(
            serde_json::from_value::<Options>(legacy)
                .unwrap()
                .usage_bar_pins,
            UsageBarPins::default()
        );
        let legacy_pin: UsageBarPin = serde_json::from_value(serde_json::json!({
            "label": "Weekly", "scope": null, "duration_minutes": 10080
        }))
        .unwrap();
        assert_eq!(legacy_pin.source_id, None);
        with_xdg(|_| {
            let mut pinned = before.clone();
            pinned.usage_bar_pins.claude = Some(vec![UsageBarPin {
                source_id: Some("seven_day_sonnet".into()),
                label: "Weekly".into(),
                scope: Some("Sonnet".into()),
                duration_minutes: Some(10_080),
            }]);
            let mut second = pinned.usage_bar_pins.claude.as_ref().unwrap()[0].clone();
            second.source_id = Some("limits:sonnet-weekly".into());
            pinned.usage_bar_pins.claude.as_mut().unwrap().push(second);
            save_changes(&before, &pinned).unwrap();
            let mut other = before.clone();
            other.usage_bar_pins.codex = Some(vec![]);
            save_changes(&before, &other).unwrap();
            let saved = save_changes(&before, &before.clone().with_zoom_percent(125)).unwrap();
            assert_eq!(saved.usage_bar_pins.claude, pinned.usage_bar_pins.claude);
            assert_eq!(saved.usage_bar_pins.codex, Some(vec![]));
            assert_eq!(load(), saved);
        });
    }

    #[test]
    fn usage_bar_defaults_on_and_round_trips_both_values() {
        let defaults = Options::default();
        assert!(defaults.usage_bar_enabled);
        let mut legacy = serde_json::to_value(&defaults).unwrap();
        legacy.as_object_mut().unwrap().remove("usage_bar_enabled");
        assert!(
            serde_json::from_value::<Options>(legacy)
                .unwrap()
                .usage_bar_enabled
        );
        for enabled in [true, false] {
            let opts = Options {
                usage_bar_enabled: enabled,
                ..defaults.clone()
            };
            let json = serde_json::to_string(&opts).unwrap();
            assert_eq!(
                serde_json::from_str::<Options>(&json)
                    .unwrap()
                    .usage_bar_enabled,
                enabled
            );
        }
    }

    #[test]
    fn clamp_zoom_keeps_value_inside_range() {
        assert_eq!(Options::clamp_zoom(0), ZOOM_MIN);
        assert_eq!(Options::clamp_zoom(49), ZOOM_MIN);
        assert_eq!(Options::clamp_zoom(50), 50);
        assert_eq!(Options::clamp_zoom(100), 100);
        assert_eq!(Options::clamp_zoom(200), 200);
        assert_eq!(Options::clamp_zoom(500), ZOOM_MAX);
    }

    #[test]
    fn zoom_factor_is_percent_over_one_hundred() {
        let opts = Options::default().with_zoom_percent(125);
        assert!((opts.zoom_factor() - 1.25).abs() < 1e-9);
        let opts = Options::default().with_zoom_percent(50);
        assert!((opts.zoom_factor() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn with_zoom_percent_clamps_immediately() {
        let opts = Options::default().with_zoom_percent(0);
        assert_eq!(opts.zoom_percent, ZOOM_MIN);
        let opts = Options::default().with_zoom_percent(9999);
        assert_eq!(opts.zoom_percent, ZOOM_MAX);
    }

    #[test]
    fn defaults_are_webkit_at_one_hundred_percent() {
        let opts = Options::default();
        assert_eq!(opts.zoom_percent, 100);
        assert_eq!(opts.default_browser_engine, BrowserEngine::Webkit);
        assert_eq!(
            opts.agent_notification_target,
            AgentNotificationTarget::AgentBar
        );
        assert!(!opts.agent_bar_mode);
    }

    #[test]
    fn engine_label_falls_back_for_empty_custom() {
        assert_eq!(BrowserEngine::Webkit.label(), "WebKit");
        assert_eq!(BrowserEngine::Custom { name: "".into() }.label(), "Custom");
        assert_eq!(
            BrowserEngine::Custom {
                name: "Brave".into()
            }
            .label(),
            "Brave"
        );
    }

    #[test]
    fn engine_serde_roundtrip_for_each_variant() {
        for e in [
            BrowserEngine::Webkit,
            BrowserEngine::Chrome,
            BrowserEngine::Firefox,
            BrowserEngine::Custom {
                name: "Brave".into(),
            },
        ] {
            let s = serde_json::to_string(&e).unwrap();
            let back: BrowserEngine = serde_json::from_str(&s).unwrap();
            assert_eq!(e, back);
        }
    }

    #[test]
    fn engine_uses_snake_case_kind_tag() {
        let s = serde_json::to_string(&BrowserEngine::Webkit).unwrap();
        assert!(s.contains("\"kind\":\"webkit\""));
        let s = serde_json::to_string(&BrowserEngine::Chrome).unwrap();
        assert!(s.contains("\"kind\":\"chrome\""));
    }

    #[test]
    fn options_serde_roundtrip_with_custom_engine() {
        let opts = Options::default()
            .with_zoom_percent(140)
            .with_agent_bar_mode(false)
            .with_engine(BrowserEngine::Custom {
                name: "Brave".into(),
            })
            .with_agent_notification_target(AgentNotificationTarget::Both);
        let s = serde_json::to_string(&opts).unwrap();
        assert!(s.contains("\"agent_bar_mode\":false"));
        assert!(s.contains("\"agent_notification_target\":\"both\""));
        let back: Options = serde_json::from_str(&s).unwrap();
        assert_eq!(opts, back);
    }

    #[test]
    fn legacy_agent_bar_enabled_uses_new_activity_panel_default() {
        let mut value = serde_json::to_value(Options::default()).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("agent_bar_mode");
        object.insert("agent_bar_enabled".into(), true.into());

        let opts: Options = serde_json::from_value(value).unwrap();
        assert!(!opts.agent_bar_mode);
    }

    #[test]
    fn agent_sort_mode_defaults_to_attention_and_preserves_explicit_modes() {
        let mut value = serde_json::to_value(Options::default()).unwrap();
        value.as_object_mut().unwrap().remove("agent_sort_mode");
        let opts: Options = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(opts.agent_sort_mode, AgentSortMode::Attention);
        let mut mode = opts.agent_sort_mode;
        for expected in [
            AgentSortMode::Workspace,
            AgentSortMode::RecentlyFinished,
            AgentSortMode::OldestFinished,
            AgentSortMode::Attention,
        ] {
            mode = mode.next();
            assert_eq!(mode, expected);
            value["agent_sort_mode"] = serde_json::to_value(mode).unwrap();
            assert_eq!(
                serde_json::from_value::<Options>(value.clone())
                    .unwrap()
                    .agent_sort_mode,
                mode
            );
        }
    }

    #[test]
    fn options_load_falls_back_to_defaults_when_file_absent() {
        with_xdg(|_| {
            let opts = load();
            assert_eq!(opts, Options::default());
        });
    }

    #[test]
    fn options_load_falls_back_to_defaults_on_corrupt_json() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "{not json").unwrap();
            let opts = load();
            assert_eq!(opts, Options::default());
            let error = load_error().unwrap();
            assert!(error.starts_with(&path.display().to_string()), "{error}");
            assert!(error.contains("line 1 column 2"), "{error}");

            std::fs::write(&path, "{}").unwrap();
            assert_eq!(load_error(), None);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(load_error(), None);
        });
    }

    #[test]
    fn options_load_clamps_out_of_range_zoom() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r#"{"zoom_percent": 500, "default_browser_engine": {"kind": "webkit"}}"#,
            )
            .unwrap();
            let opts = load();
            assert_eq!(opts.zoom_percent, ZOOM_MAX);
        });
    }

    #[test]
    fn options_save_then_load_preserves_values() {
        with_xdg(|_| {
            let opts = Options::default()
                .with_zoom_percent(125)
                .with_engine(BrowserEngine::Firefox);
            save(&opts).unwrap();
            let back = load();
            assert_eq!(opts, back);
        });
    }

    #[test]
    fn stale_options_merge_preserves_other_windows_and_nested_fields() {
        with_xdg(|_| {
            let before = Options::default();
            let mut first = before.clone().with_zoom_percent(175);
            first.persist_browser_session = false;
            first.theme_overrides.background = Some("#111111".into());
            first.keybindings =
                serde_json::from_value(serde_json::json!({"split-right": ["<Ctrl>r"]})).unwrap();
            save_changes(&before, &first).unwrap();
            let mut second = before.clone();
            second.agent_sort_mode = AgentSortMode::RecentlyFinished;
            second.theme_overrides.foreground = Some("#eeeeee".into());
            second.keybindings =
                serde_json::from_value(serde_json::json!({"split-down": []})).unwrap();
            let saved = save_changes(&before, &second).unwrap();
            assert_eq!(saved.zoom_percent, 175);
            assert!(!saved.persist_browser_session);
            assert_eq!(
                saved.theme_overrides.background,
                first.theme_overrides.background
            );
            assert_eq!(
                saved.theme_overrides.foreground,
                second.theme_overrides.foreground
            );
            let mut reset = first.clone();
            reset.theme_overrides.background = None;
            reset.keybindings = KeybindingOverrides::default();
            save_changes(&first, &reset).unwrap();
            let saved = load();
            assert_eq!(saved.agent_sort_mode, second.agent_sort_mode);
            assert_eq!(saved.theme_overrides.background, None);
            assert_eq!(
                saved.theme_overrides.foreground,
                second.theme_overrides.foreground
            );
            assert_eq!(
                serde_json::to_value(saved.keybindings).unwrap(),
                serde_json::json!({"split-down": []})
            );
        });
    }

    #[test]
    fn options_merge_preserves_partial_unknown_and_invalid_files() {
        with_xdg(|_| {
            let path = options_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, br#"{"zoom_percent":500,"future":{"keep":1}}"#).unwrap();
            let before = load();
            let mut after = before.clone();
            after.usage_bar_enabled = false;
            let saved = save_changes(&before, &after).unwrap();
            assert_eq!(saved.zoom_percent, ZOOM_MAX);
            let raw: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(raw["future"], serde_json::json!({"keep":1}));
            assert!(!saved.usage_bar_enabled);
            for bytes in [b"{broken".as_slice(), br#"{"zoom_percent":"broken"}"#] {
                std::fs::write(&path, bytes).unwrap();
                assert!(save_changes(&before, &after).is_err());
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
            save(&before).unwrap();
            let original = std::fs::read(&path).unwrap();
            let obstruction = path.with_extension(format!("tmp.{}", std::process::id()));
            std::fs::create_dir(&obstruction).unwrap();
            assert!(save_changes(&before, &after).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), original);
        });
    }

    #[test]
    fn concurrent_option_processes_merge_without_partial_reads() {
        const WRITER: &str = "FLOWMUX_OPTIONS_TEST_WRITER";
        if let Ok(writer) = std::env::var(WRITER) {
            let before = Options::default();
            let mut after = before.clone();
            if writer == "zoom" {
                after.zoom_percent = 150;
            } else {
                after.persist_browser_session = false;
            }
            for _ in 0..40 {
                save_changes(&before, &after).unwrap();
            }
            return;
        }
        with_xdg(|_| {
            save(&Options::default()).unwrap();
            let mut writers = ["zoom", "persistence"].map(|writer| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "options::tests::concurrent_option_processes_merge_without_partial_reads",
                    ])
                    .env(WRITER, writer)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            });
            let path = options_path().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                serde_json::from_slice::<Options>(&std::fs::read(&path).unwrap()).unwrap();
                let statuses = writers
                    .iter_mut()
                    .map(|child| child.try_wait().unwrap())
                    .collect::<Vec<_>>();
                if statuses.iter().all(Option::is_some) {
                    assert!(statuses.iter().all(|status| status.unwrap().success()));
                    break;
                }
                if std::time::Instant::now() > deadline {
                    for child in &mut writers {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    panic!("options writers did not finish");
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let saved = load();
            assert_eq!(saved.zoom_percent, 150);
            assert!(!saved.persist_browser_session);
        });
    }

    #[test]
    fn options_path_under_flowmux_subtree() {
        with_xdg(|root| {
            let path = options_path().unwrap();
            assert!(path.starts_with(root));
            assert!(path.ends_with("flowmux/options.json"));
        });
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let opts: Options = serde_json::from_str("{}").unwrap();
        assert_eq!(opts, Options::default());
        assert!(opts.editor_minimap_enabled);
    }

    #[test]
    fn editor_minimap_false_round_trips() {
        let opts = Options {
            editor_minimap_enabled: false,
            ..Options::default()
        };
        let back: Options = serde_json::from_str(&serde_json::to_string(&opts).unwrap()).unwrap();
        assert!(!back.editor_minimap_enabled);
    }

    #[test]
    fn default_focus_border_color_is_pale_yellow() {
        assert_eq!(Options::default().focus_border_color, "#fff4b3");
    }

    #[test]
    fn automatic_focus_migrates_only_legacy_defaults() {
        let mut options: Options = serde_json::from_str("{}").unwrap();
        assert!(options.automatic_focus_border());
        options.focus_border_color = "#123456".into();
        assert!(!options.automatic_focus_border());
        options.focus_border_color = FOCUS_BORDER_COLOR_DEFAULT.into();
        options.focus_border_opacity = 70;
        assert!(!options.automatic_focus_border());
        options.focus_border_auto = Some(true);
        assert!(options.automatic_focus_border());
        let saved = serde_json::to_string(&options).unwrap();
        let loaded: Options = serde_json::from_str(&saved).unwrap();
        assert!(loaded.automatic_focus_border());
        assert!(!Options::default()
            .with_focus_border_color(FOCUS_BORDER_COLOR_DEFAULT)
            .automatic_focus_border());
    }

    #[test]
    fn is_valid_hex_color_accepts_known_lengths() {
        assert!(is_valid_hex_color("#abc"));
        assert!(is_valid_hex_color("#abcd"));
        assert!(is_valid_hex_color("#aabbcc"));
        assert!(is_valid_hex_color("#aabbccdd"));
        assert!(is_valid_hex_color("#FFF4B3"));
    }

    #[test]
    fn is_valid_hex_color_rejects_other_formats() {
        assert!(!is_valid_hex_color(""));
        assert!(!is_valid_hex_color("#"));
        assert!(!is_valid_hex_color("#g00"));
        assert!(!is_valid_hex_color("#12345"));
        assert!(!is_valid_hex_color("rgb(255,0,0)"));
        assert!(!is_valid_hex_color("yellow"));
    }

    #[test]
    fn with_focus_border_color_falls_back_for_invalid_input() {
        let opts = Options::default().with_focus_border_color("not-a-color");
        assert_eq!(opts.focus_border_color, "#fff4b3");

        let opts = Options::default().with_focus_border_color("#deadbe");
        assert_eq!(opts.focus_border_color, "#deadbe");
    }

    #[test]
    fn focus_border_color_or_default_protects_callers() {
        let opts = Options {
            focus_border_color: "garbage".into(),
            ..Default::default()
        };
        assert_eq!(opts.focus_border_color_or_default(), "#fff4b3");
    }

    #[test]
    fn options_load_sanitizes_corrupt_focus_color() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r#"{"zoom_percent": 100, "default_browser_engine": {"kind": "webkit"}, "focus_border_color": "blueish"}"#,
            )
            .unwrap();
            let opts = load();
            assert_eq!(opts.focus_border_color, "#fff4b3");
        });
    }

    #[test]
    fn options_save_then_load_preserves_focus_color() {
        with_xdg(|_| {
            let opts = Options::default().with_focus_border_color("#0bd968");
            save(&opts).unwrap();
            let back = load();
            assert_eq!(back.focus_border_color, "#0bd968");
        });
    }

    // ===== focus_border_opacity =====

    #[test]
    fn default_focus_border_opacity_is_thirty() {
        assert_eq!(
            Options::default().focus_border_opacity,
            FOCUS_BORDER_OPACITY_DEFAULT
        );
        assert_eq!(FOCUS_BORDER_OPACITY_DEFAULT, 30);
        assert!((Options::default().focus_border_alpha() - 0.3).abs() < 1e-6);
    }

    #[test]
    fn clamp_focus_border_opacity_keeps_value_inside_range() {
        // u8 cannot be below 0, but values above 100 are clamped.
        assert_eq!(Options::clamp_focus_border_opacity(0), 0);
        assert_eq!(Options::clamp_focus_border_opacity(100), 100);
        assert_eq!(Options::clamp_focus_border_opacity(101), 100);
        assert_eq!(Options::clamp_focus_border_opacity(255), 100);
    }

    #[test]
    fn focus_border_alpha_is_percent_over_one_hundred() {
        let opts = Options::default().with_focus_border_opacity(50);
        assert!((opts.focus_border_alpha() - 0.5).abs() < 1e-6);
        let opts = Options::default().with_focus_border_opacity(0);
        assert!(opts.focus_border_alpha().abs() < 1e-6);
    }

    #[test]
    fn with_focus_border_opacity_clamps_immediately() {
        let opts = Options::default().with_focus_border_opacity(200);
        assert_eq!(opts.focus_border_opacity, 100);
    }

    #[test]
    fn options_load_clamps_out_of_range_opacity() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r##"{"zoom_percent": 100, "default_browser_engine": {"kind": "webkit"}, "focus_border_color": "#fff4b3", "focus_border_opacity": 250}"##,
            )
            .unwrap();
            let opts = load();
            assert_eq!(opts.focus_border_opacity, 100);
        });
    }

    #[test]
    fn options_load_falls_back_to_default_opacity_when_field_missing() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r##"{"zoom_percent": 100, "default_browser_engine": {"kind": "webkit"}, "focus_border_color": "#fff4b3"}"##,
            )
            .unwrap();
            let opts = load();
            assert_eq!(opts.focus_border_opacity, FOCUS_BORDER_OPACITY_DEFAULT);
        });
    }

    #[test]
    fn options_save_then_load_preserves_opacity() {
        with_xdg(|_| {
            let opts = Options::default().with_focus_border_opacity(35);
            save(&opts).unwrap();
            let back = load();
            assert_eq!(back.focus_border_opacity, 35);
        });
    }

    // ===== persist_browser_session =====

    #[test]
    fn default_persist_browser_session_is_true() {
        assert!(Options::default().persist_browser_session);
        assert_eq!(
            Options::default().persist_browser_session,
            PERSIST_BROWSER_SESSION_DEFAULT
        );
    }

    #[test]
    fn with_persist_browser_session_sets_flag() {
        let opts = Options::default().with_persist_browser_session(false);
        assert!(!opts.persist_browser_session);
        let opts = opts.with_persist_browser_session(true);
        assert!(opts.persist_browser_session);
    }

    #[test]
    fn options_load_falls_back_to_default_persist_when_field_missing() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            // Older option files predate the new flag — load() must still
            // return a sane default rather than failing or silently disabling
            // session persistence.
            std::fs::write(
                &path,
                r##"{"zoom_percent": 100, "default_browser_engine": {"kind": "webkit"}, "focus_border_color": "#fff4b3", "focus_border_opacity": 50}"##,
            )
            .unwrap();
            let opts = load();
            assert!(opts.persist_browser_session);
        });
    }

    #[test]
    fn options_save_then_load_preserves_persist_browser_session_false() {
        with_xdg(|_| {
            let opts = Options::default().with_persist_browser_session(false);
            save(&opts).unwrap();
            let back = load();
            assert!(!back.persist_browser_session);
        });
    }

    #[test]
    fn options_save_then_load_preserves_persist_browser_session_true() {
        with_xdg(|_| {
            let opts = Options::default().with_persist_browser_session(true);
            save(&opts).unwrap();
            let back = load();
            assert!(back.persist_browser_session);
        });
    }

    #[test]
    fn empty_object_deserializes_persist_browser_session_default() {
        let opts: Options = serde_json::from_str("{}").unwrap();
        assert!(opts.persist_browser_session);
    }

    #[test]
    fn agent_resume_and_scrollback_restore_default_on_for_older_files() {
        let opts: Options = serde_json::from_str("{}").unwrap();
        assert!(opts.auto_resume_agent_sessions);
        assert!(opts.restore_terminal_scrollback);
    }

    #[test]
    fn agent_resume_and_scrollback_restore_round_trip_false() {
        with_xdg(|_| {
            let opts = Options::default()
                .with_auto_resume_agent_sessions(false)
                .with_restore_terminal_scrollback(false);
            save(&opts).unwrap();
            let back = load();
            assert!(!back.auto_resume_agent_sessions);
            assert!(!back.restore_terminal_scrollback);
        });
    }

    #[test]
    fn scrollback_lines_default_clamp_and_round_trip() {
        assert_eq!(Options::default().scrollback_lines_or_default(), 5_000);
        assert_eq!(Options::clamp_scrollback_lines(0), SCROLLBACK_LINES_MIN);
        assert_eq!(
            Options::clamp_scrollback_lines(u32::MAX),
            SCROLLBACK_LINES_MAX
        );

        with_xdg(|_| {
            let opts = Options::default().with_scrollback_lines(Some(42_000));
            save(&opts).unwrap();
            let back = load();
            assert_eq!(back.scrollback_lines, Some(42_000));
            assert_eq!(back.scrollback_lines_or_default(), 42_000);
        });
    }

    #[test]
    fn terminal_minimap_defaults_and_clamps_visual_options() {
        let old_file: Options = serde_json::from_str("{}").unwrap();
        assert!(old_file.terminal_minimap_enabled);
        assert_eq!(
            old_file.terminal_minimap_width,
            TERMINAL_MINIMAP_WIDTH_DEFAULT
        );
        assert_eq!(
            old_file.terminal_minimap_opacity,
            TERMINAL_MINIMAP_OPACITY_DEFAULT
        );
        assert_eq!(
            Options::clamp_terminal_minimap_width(0),
            TERMINAL_MINIMAP_WIDTH_MIN
        );
        assert_eq!(
            Options::clamp_terminal_minimap_width(u16::MAX),
            TERMINAL_MINIMAP_WIDTH_MAX
        );
        assert_eq!(
            Options::clamp_terminal_minimap_opacity(u8::MAX),
            TERMINAL_MINIMAP_OPACITY_MAX
        );

        with_xdg(|_| {
            let opts = Options {
                terminal_minimap_enabled: false,
                terminal_minimap_width: 48,
                terminal_minimap_opacity: 65,
                ..Options::default()
            };
            save(&opts).unwrap();
            let back = load();
            assert!(!back.terminal_minimap_enabled);
            assert_eq!(back.terminal_minimap_width, 48);
            assert_eq!(back.terminal_minimap_opacity, 65);
        });
    }

    #[test]
    fn terminal_wheel_speed_defaults_clamps_and_round_trips() {
        let old: Options = serde_json::from_str("{}").unwrap();
        assert_eq!(old.terminal_wheel_scroll_multiplier, 1.0);
        for (input, expected) in [
            (0.0, 0.5),
            (2.5, 2.5),
            (99.0, 5.0),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
        ] {
            assert_eq!(
                Options::clamp_terminal_wheel_scroll_multiplier(input),
                expected
            );
        }
        with_xdg(|_| {
            let before = Options::default();
            let after = Options {
                terminal_wheel_scroll_multiplier: 2.5,
                ..before.clone()
            };
            save_changes(&before, &after).unwrap();
            assert_eq!(load().terminal_wheel_scroll_multiplier, 2.5);
            let other = Options {
                cursor_blink: !before.cursor_blink,
                ..before.clone()
            };
            save_changes(&before, &other).unwrap();
            assert_eq!(load().terminal_wheel_scroll_multiplier, 2.5);
        });
    }

    #[test]
    fn default_shell_normalizes_empty_and_round_trips() {
        assert_eq!(Options::default().default_shell, None);
        assert_eq!(
            Options::default()
                .with_default_shell(Some("  /bin/dash  ".into()))
                .default_shell,
            Some("/bin/dash".into())
        );
        assert_eq!(
            Options::default()
                .with_default_shell(Some("  ".into()))
                .default_shell,
            None
        );

        with_xdg(|_| {
            let opts = Options::default().with_default_shell(Some("/bin/sh".into()));
            save(&opts).unwrap();
            assert_eq!(load().default_shell.as_deref(), Some("/bin/sh"));
        });
    }

    #[test]
    fn options_load_normalizes_empty_default_shell() {
        with_xdg(|root| {
            let path = root.join("flowmux").join("options.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, r#"{"default_shell":"   "}"#).unwrap();
            assert_eq!(load().default_shell, None);
        });
    }

    // ===== font_family / font_size =====

    #[test]
    fn default_font_is_inherited_from_theme() {
        let opts = Options::default();
        assert_eq!(opts.font_family, None);
        assert_eq!(opts.font_size, None);
    }

    #[test]
    fn with_font_family_drops_empty_to_none() {
        assert_eq!(
            Options::default()
                .with_font_family(Some("JetBrains Mono".into()))
                .font_family,
            Some("JetBrains Mono".into())
        );
        assert_eq!(
            Options::default()
                .with_font_family(Some("  ".into()))
                .font_family,
            None
        );
    }

    #[test]
    fn options_save_then_load_preserves_font_overrides() {
        with_xdg(|_| {
            let opts = Options::default()
                .with_font_family(Some("Fira Code".into()))
                .with_font_size(Some(14.0));
            save(&opts).unwrap();
            let back = load();
            assert_eq!(back.font_family, Some("Fira Code".into()));
            assert_eq!(back.font_size, Some(14.0));
        });
    }

    #[test]
    fn missing_font_fields_load_as_none() {
        let opts: Options = serde_json::from_str(r#"{"zoom_percent": 100}"#).unwrap();
        assert_eq!(opts.font_family, None);
        assert_eq!(opts.font_size, None);
    }

    #[test]
    fn explicit_false_persist_browser_session_round_trips_via_serde() {
        let opts = Options::default().with_persist_browser_session(false);
        let s = serde_json::to_string(&opts).unwrap();
        assert!(s.contains("\"persist_browser_session\":false"));
        let back: Options = serde_json::from_str(&s).unwrap();
        assert_eq!(opts, back);
    }
}
