// SPDX-License-Identifier: GPL-3.0-or-later
//! Visual theme.
//!
//! Resolution combines the selected preset or user theme file, explicit color
//! overrides, and built-in fallbacks; see [`ResolvedTheme::resolve`].
//!
//! Applied to:
//!
//! * flowmux terminal widgets — font, bg/fg/cursor, ANSI palette, selection.
//! * embedded editor surfaces — font, bg/fg/cursor, and selection.
//! * libadwaita color scheme — forced dark when the background is dark.
//! * Global CSS — pane frame, sidebar tint, and browser toolbar.
//!
//! Web pages in browser tabs follow the system color scheme instead.
//!
//! Users who want a specific look should drop a theme file into
//! `~/.config/flowmux/theme` (see `resources/themes/example.theme` for
//! the format) or run `flowmux theme import <path>` to copy one from
//! anywhere on their machine.

use flowmux_core::AGENT_BAR_ITEM_MIN_WIDTH_PX;
use gtk::gdk;
use gtk::pango;

/// The text sizes a chat steps through, in percent of its usual size.
pub(crate) const CHAT_ZOOM_STEPS: [u16; 8] = flowmux_config::options::CHAT_TEXT_STEPS;

/// The values `chat.css` takes its radii, lines, fills, shadows and text steps from; see
/// docs/chat-design.md. A name that begins another comes after it.
const CHAT_TOKENS: &[(&str, &str)] = &[
    ("$radius-xs", "3px"),
    ("$radius-s", "8px"),
    ("$radius-m", "12px"),
    ("$radius-l", "16px"),
    ("$radius-pill", "99px"),
    ("$line-strong", "alpha(currentColor, 0.28)"),
    ("$line", "alpha(currentColor, 0.14)"),
    ("$surface-1", "alpha(currentColor, 0.045)"),
    ("$surface-2", "alpha(currentColor, 0.09)"),
    ("$accent-tint", "alpha(@accent_bg_color, 0.18)"),
    ("$skill-tint", "alpha(#a371f7, 0.16)"),
    ("$skill", "#a371f7"),
    ("$shadow-s", "0 2px 8px alpha(black, 0.2)"),
    (
        "$shadow-l",
        "0 8px 28px alpha(black, 0.3), 0 1px 3px alpha(black, 0.18)",
    ),
    ("$text-body", "1em"),
    ("$text-h1", "1.29em"),
    ("$text-h2", "1.14em"),
    ("$text-h3", "1.07em"),
    ("$text-small", "0.85em"),
    ("$text-tiny", "8px"),
];

/// The chat's base text size and line height, and the sizes its own zoom steps to.
fn chat_scale_css(text_percent: u16, line_height_percent: Option<u16>) -> String {
    use flowmux_config::options::Options;
    // macOS GTK's 12pt system font at 72 DPI renders 0.9em at 10.8px;
    // 1.1em matches Linux's 13.2px chat text.
    let base = if cfg!(target_os = "macos") { 1.1 } else { 0.9 }
        * f64::from(Options::clamp_chat_text(text_percent))
        / 100.0;
    let line_height = line_height_percent
        .map(|percent| {
            format!(
                " line-height: {:.2};",
                f64::from(Options::clamp_chat_line_height(percent)) / 100.0
            )
        })
        .unwrap_or_default();
    let mut css = format!("#flowmux-chat {{ font-size: {base:.3}em;{line_height} }}\n");
    // A chat's own text size, from Primary+Plus and Primary+Minus.
    for percent in CHAT_ZOOM_STEPS {
        css.push_str(&format!(
            "#flowmux-chat.flowmux-chat-zoom-{percent} {{ font-size: {:.3}em; }}\n",
            base * f64::from(percent) / 100.0
        ));
    }
    css
}

pub struct ResolvedTheme {
    pub font: pango::FontDescription,
    pub bg: gdk::RGBA,
    pub fg: gdk::RGBA,
    pub cursor: gdk::RGBA,
    pub selection_bg: Option<gdk::RGBA>,
    pub selection_fg: Option<gdk::RGBA>,
    /// Chat tabs follow the terminal background unless the theme sets their own.
    pub chat_bg: gdk::RGBA,
    /// Always 16 entries. Missing or invalid colors use [`DEFAULT_PALETTE`].
    pub palette: Vec<gdk::RGBA>,
}

pub(crate) use flowmux_config::theme::{DEFAULT_BG, DEFAULT_FG};

/// Tomorrow-based ANSI palette adapted from Ghostty, with both black slots
/// raised for contrast against flowmux's default background.
pub(crate) const DEFAULT_PALETTE: [&str; 16] = [
    "#5c6370", "#cc6666", "#b5bd68", "#f0c674", "#81a2be", "#b294bb", "#8abeb7", "#c5c8c6",
    "#7f848e", "#d54e53", "#b9ca4a", "#e7c547", "#7aa6da", "#c397d8", "#70c0b1", "#eaeaea",
];

impl ResolvedTheme {
    pub fn load() -> Self {
        Self::resolve(&flowmux_config::options::load())
    }

    /// Resolve the effective theme for the given options:
    ///
    /// 1. The preset named by `options.theme`, if any — the user's theme
    ///    file still contributes its font when the preset has none.
    /// 2. Otherwise the user's `~/.config/flowmux/theme` file, if present.
    /// 3. `options.theme_overrides` layered on top.
    /// 4. Built-in defaults for anything still unset (in `from_ghostty`).
    pub fn resolve(options: &flowmux_config::options::Options) -> Self {
        Self::resolve_with_file(options, flowmux_config::theme::load())
    }

    fn resolve_with_file(
        options: &flowmux_config::options::Options,
        file_cfg: Option<flowmux_config::ghostty::GhosttyConfig>,
    ) -> Self {
        let cfg = flowmux_config::theme::resolve(options, file_cfg);
        let theme = Self::from_ghostty(&cfg);
        tracing::info!(
            preset = ?options.theme.as_deref(),
            overrides = !options.theme_overrides.is_empty(),
            bg = ?cfg.background.as_deref(),
            fg = ?cfg.foreground.as_deref(),
            font_family = ?cfg.font_family.as_deref(),
            font_size = ?cfg.font_size,
            "resolved theme"
        );
        theme
    }

    pub(crate) fn from_ghostty(cfg: &flowmux_config::ghostty::GhosttyConfig) -> Self {
        // Missing or invalid resolved colors use flowmux's defaults;
        // the cursor falls back to the resolved foreground.
        let bg = cfg
            .background
            .as_deref()
            .and_then(parse)
            .unwrap_or_else(|| parse_or_black(DEFAULT_BG));
        let fg = cfg
            .foreground
            .as_deref()
            .and_then(parse)
            .unwrap_or_else(|| parse_or_black(DEFAULT_FG));
        let cursor = cfg.cursor_color.as_deref().and_then(parse).unwrap_or(fg);
        let selection_bg = cfg.selection_background.as_deref().and_then(parse);
        let selection_fg = cfg.selection_foreground.as_deref().and_then(parse);
        let chat_bg = cfg.chat_background.as_deref().and_then(parse).unwrap_or(bg);

        let palette: Vec<gdk::RGBA> = (0..16)
            .map(|i| {
                cfg.palette[i]
                    .as_deref()
                    .and_then(parse)
                    .unwrap_or_else(|| parse_or_black(DEFAULT_PALETTE[i]))
            })
            .collect();

        let family = cfg.font_family.as_deref().unwrap_or("monospace");
        let size = cfg.font_size.unwrap_or(12.0);
        let font = pango::FontDescription::from_string(&format!("{family} {size}"));

        Self {
            font,
            bg,
            fg,
            cursor,
            selection_bg,
            selection_fg,
            chat_bg,
            palette,
        }
    }

    /// Resolved theme font family (the `font-family` from the theme file, or
    /// the built-in `monospace` fallback). Used to seed the options dialog
    /// when the user has no font override.
    pub fn font_family(&self) -> String {
        self.font
            .family()
            .map(|f| f.to_string())
            .unwrap_or_else(|| "monospace".to_string())
    }

    /// Resolved theme font size in points (the theme file's `font-size`, or
    /// the built-in 12pt fallback).
    pub fn font_size(&self) -> f32 {
        let size = self.font.size();
        if size <= 0 {
            12.0
        } else {
            size as f32 / pango::SCALE as f32
        }
    }

    /// Build the effective terminal font: start from the resolved theme font
    /// and layer the options dialog's family / size overrides on top. `None`
    /// for either field keeps the theme value, so a fresh install with no
    /// overrides reproduces the theme font exactly.
    pub fn font_with_overrides(
        &self,
        family: Option<&str>,
        size: Option<f32>,
    ) -> pango::FontDescription {
        let mut desc = self.font.clone();
        if let Some(family) = family.map(str::trim).filter(|f| !f.is_empty()) {
            desc.set_family(family);
        }
        if let Some(size) = size.filter(|s| *s > 0.0) {
            desc.set_size((size * pango::SCALE as f32).round() as i32);
        }
        desc
    }

    /// Build the terminal font with global zoom baked into an integer point
    /// size. Keeping VTE's own `font-scale` at 1 avoids GTK 4.14's clipped
    /// glyph damage when a blinking cursor redraws fractionally-scaled text.
    pub fn terminal_font(
        &self,
        options: &flowmux_config::options::Options,
    ) -> pango::FontDescription {
        let mut font = self.font_with_overrides(options.font_family.as_deref(), options.font_size);
        if options.zoom_percent != flowmux_config::options::ZOOM_DEFAULT && font.size() > 0 {
            let points = font.size() as f64 / pango::SCALE as f64;
            font.set_size(
                (terminal_zoom_points(points, options.zoom_percent) * pango::SCALE as f64) as i32,
            );
        }
        font
    }

    /// Push the default fg/bg, the 16 ANSI palette colors, the cursor color,
    /// and selection colors into the VTE terminal pane.
    /// Indices 16..256 keep VTE's standard xterm fill (so a 16-color
    /// theme expands the same way a traditional terminal would).
    pub fn apply_to_ghostty(&self, pane: &crate::ui::ghostty_pane::GhosttyPane) {
        use flowmux_terminal::Rgb;
        fn to_rgb(c: &gdk::RGBA) -> Rgb {
            Rgb {
                r: (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
                g: (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
                b: (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
            }
        }
        let palette: Vec<Rgb> = self.palette.iter().map(to_rgb).collect();
        pane.apply_colors(
            to_rgb(&self.fg),
            to_rgb(&self.bg),
            to_rgb(&self.cursor),
            &palette,
            self.selection_bg.as_ref().map(to_rgb),
            self.selection_fg.as_ref().map(to_rgb),
        );
    }

    /// Default colors the Agent Host answers to provider color queries for this theme.
    pub fn terminal_colors(&self) -> flowmux_ipc::agent_host::TerminalColors {
        let rgb = |color: &gdk::RGBA| {
            [color.red(), color.green(), color.blue()]
                .map(|channel| (channel * 255.0).round().clamp(0.0, 255.0) as u8)
        };
        flowmux_ipc::agent_host::TerminalColors {
            foreground: rgb(&self.fg),
            background: rgb(&self.bg),
            palette: self
                .palette
                .iter()
                .map(rgb)
                .collect::<Vec<_>>()
                .try_into()
                .ok(),
        }
    }

    pub fn is_dark(&self) -> bool {
        relative_luminance(&self.bg) < 0.5
    }

    pub(crate) fn focus_style<'a>(
        &self,
        options: &'a flowmux_config::options::Options,
    ) -> (&'a str, f32) {
        if options.automatic_focus_border() {
            if self.is_dark() {
                (flowmux_config::options::FOCUS_BORDER_COLOR_DEFAULT, 0.3)
            } else {
                ("#175cd3", 1.0)
            }
        } else {
            (
                options.focus_border_color_or_default(),
                options.focus_border_alpha(),
            )
        }
    }

    pub(crate) fn css_for_options(&self, options: &flowmux_config::options::Options) -> String {
        let (color, alpha) = self.focus_style(options);
        let mut css = self.css(color, alpha, options.zoom_percent);
        // Later rules win, so the chat's chosen size and line height replace the usual ones.
        css.push_str(&chat_scale_css(
            options.chat_text_percent,
            options.chat_line_height_percent,
        ));
        css
    }

    /// How opaque the chat's secondary text is: the app's usual dim text, or as much stronger
    /// as a 4.5:1 contrast with the chat's background needs.
    fn chat_faint_alpha(&self) -> f32 {
        let text = self.chat_text();
        (18..=25)
            .map(|step| step as f32 * 0.04)
            .find(|alpha| contrast_ratio(&over(&text, *alpha, &self.chat_bg), &self.chat_bg) >= 4.5)
            .unwrap_or(1.0)
    }

    /// The chat's text color as drawn: libadwaita's view text over the chat's background.
    fn chat_text(&self) -> gdk::RGBA {
        if self.is_dark() {
            gdk::RGBA::WHITE
        } else {
            over(&gdk::RGBA::new(0.0, 0.0, 0.024, 1.0), 0.8, &self.chat_bg)
        }
    }

    pub(crate) fn editor_appearance(
        &self,
        options: &flowmux_config::options::Options,
    ) -> flowmux_editor::EditorAppearance {
        let font = self.font_with_overrides(options.font_family.as_deref(), options.font_size);
        let selection_bg = self
            .selection_bg
            .unwrap_or_else(|| blend_with_alpha(&self.fg, 0.28));
        let selection_fg = self.selection_fg.unwrap_or(self.fg);
        flowmux_editor::EditorAppearance {
            dark: self.is_dark(),
            background: rgba_hex(&self.bg),
            foreground: rgba_hex(&self.fg),
            cursor: rgba_hex(&self.cursor),
            selection_background: rgba_hex(&selection_bg),
            selection_foreground: rgba_hex(&selection_fg),
            minimap_enabled: options.editor_minimap_enabled,
            font_family: font
                .family()
                .map(|family| family.to_string())
                .unwrap_or_else(|| "monospace".into()),
            font_size: if font.size() > 0 {
                font.size() as f32 / pango::SCALE as f32
            } else {
                12.0
            },
        }
    }

    /// CSS rules that paint the pane frame and tint the sidebar to match
    /// the terminal background. The side panel uses `zoom_percent` so its
    /// workspace and Agents lists follow the global zoom. The focused pane's
    /// 2px header accent uses the configured color and opacity.
    pub fn css(
        &self,
        focus_border_color: &str,
        focus_border_alpha: f32,
        zoom_percent: u16,
    ) -> String {
        let bg_css = rgba_css(&self.bg);
        let focus_css = focus_border_rgba_css(focus_border_color, focus_border_alpha);
        // Active-workspace edge stripes always paint at full opacity,
        // independent of the focus-border opacity slider.
        let focus_full_css = focus_border_rgba_css(focus_border_color, 1.0);
        let pane_border_css = rgba_css(&blend_with_alpha(&self.fg, 0.10));
        let tabbar_bg_css = rgba_css(&shift_lightness(
            &self.bg,
            if self.is_dark() { 0.025 } else { -0.025 },
        ));
        let tab_active_bg_css = rgba_css(&shift_lightness(
            &self.bg,
            if self.is_dark() { 0.055 } else { -0.055 },
        ));
        let control_hover_css = rgba_css(&blend_with_alpha(&self.fg, 0.09));
        // Fainter than control_hover so the active workspace row only
        // whispers under the pointer instead of reading as a full tint.
        let sidebar_hover_css = rgba_css(&blend_with_alpha(&self.fg, 0.045));
        let subdued_fg_css = rgba_css(&blend_with_alpha(&self.fg, 0.72));
        let sidebar_bg = rgba_css(&shift_lightness(&self.bg, -0.04));
        let toast_bg_css = rgba_css(&blend_with_alpha(
            &shift_lightness(&self.bg, if self.is_dark() { 0.12 } else { -0.12 }),
            0.94,
        ));
        let toast_border_css = rgba_css(&blend_with_alpha(&self.fg, 0.18));
        let browser_css = include_str!("ui/browser.css")
            .replace("$bg", &bg_css)
            .replace("$fg", &rgba_css(&self.fg))
            .replace("$surface", &tabbar_bg_css)
            .replace("$border", &pane_border_css)
            .replace("$hover", &control_hover_css)
            .replace("$accent", &focus_full_css);
        // The chat's `view` style would otherwise paint libadwaita's darker view color.
        let mut chat_rules = include_str!("ui/chat_pane/chat.css").replace(
            "$faint",
            &format!("alpha(currentColor, {:.2})", self.chat_faint_alpha()),
        );
        for (token, value) in CHAT_TOKENS {
            chat_rules = chat_rules.replace(token, value);
        }
        let chat_css = format!(
            "#flowmux-chat {{ background-color: {}; }}\n{chat_rules}{}",
            rgba_css(&self.chat_bg),
            chat_scale_css(flowmux_config::options::CHAT_TEXT_DEFAULT, None),
        );
        // GTK uses 72 DPI on macOS and 96 DPI on Linux for point-sized sidebar text.
        let sidebar_font_scale = if cfg!(target_os = "macos") {
            4.0 / 3.0
        } else {
            1.0
        };
        let sidebar_zoom = flowmux_config::options::Options::clamp_zoom(zoom_percent) as f64
            / 100.0
            * sidebar_font_scale;
        format!(
            r#"
.flowmux-pane {{
    background-color: {bg};
    border: 0;
    border-radius: 0;
    margin: 0;
    padding: 0;
}}
.flowmux-pane.focused .flowmux-pane-tabbar,
.flowmux-pane.flowmux-notification .flowmux-pane-tabbar {{
    border-top: 2px solid {focus};
}}
.flowmux-pane.focused.flowmux-solo .flowmux-pane-tabbar {{
    border-top-color: transparent;
}}
.flowmux-pane.flowmux-pane-zoomed {{
    box-shadow: inset 0 0 0 2px {focus_full};
}}
.flowmux-pane .flowmux-terminal {{
    padding: 8px;
    border-radius: 0;
}}
.flowmux-theme-preview {{
    padding: 8px 12px;
}}
.flowmux-terminal-search-entry {{
    /* Keep the search field readable over terminal output while retaining a
       small amount of the underlying theme for visual continuity. */
    background-color: alpha(@theme_base_color, 0.95);
}}
.flowmux-pane-tabbar {{
    min-height: 28px;
    background-color: {tabbar};
    border-top: 2px solid transparent;
    border-bottom: 1px solid {border};
    padding: 0 2px;
}}
.flowmux-pane-tabs {{
    margin: 0;
}}
.flowmux-pane-zoom-badge {{
    color: {focus_full};
    border: 1px solid {focus};
    border-radius: 4px;
    margin: 4px;
    padding: 0 4px;
}}
.flowmux-pane-tab {{
    margin: 2px 2px 0 0;
    border: 0;
    border-top: 2px solid transparent;
    border-radius: 6px 6px 0 0;
}}
.flowmux-pane-tab.active {{
    background-color: {tab_active};
}}
.flowmux-pane-tabs.has-multi-tabs > .flowmux-pane-tab.active {{
    border-top: 2px solid {focus};
}}
.flowmux-pane-tab-main {{
    min-height: 24px;
    padding: 0 8px;
    border-radius: 4px 0 0 0;
    color: {subdued_fg};
}}
.flowmux-pane-tab.active .flowmux-pane-tab-main {{
    color: {fg};
}}
.flowmux-pane-tab-close {{
    min-height: 24px;
    min-width: 24px;
    padding: 0 4px;
    border-radius: 0 4px 0 0;
    opacity: 0.66;
}}
.flowmux-pane-tab-close,
button.flowmux-pane-tool,
menubutton.flowmux-pane-tool > button {{
    color: {fg};
}}
.flowmux-pane-tab-close:hover,
.flowmux-pane-tool:hover {{
    background-color: {control_hover};
    opacity: 1.0;
}}
.flowmux-pane-tools {{
    margin: 0 2px 0 4px;
}}
.flowmux-pane-tool {{
    min-height: 24px;
    min-width: 24px;
    margin-top: 2px;
    padding: 0;
    border-radius: 6px;
    opacity: 0.72;
}}
.flowmux-pane-tab-main:focus-visible,
.flowmux-pane-tab-close:focus-visible,
button.flowmux-pane-tool:focus-visible,
menubutton.flowmux-pane-tool > button:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
    opacity: 1;
}}
paned > separator {{
    background-color: {border};
    min-width: 1px;
    min-height: 1px;
}}
.flowmux-agents-split > separator {{
    background-color: transparent;
    border: 0;
    border-top: 1px solid {border};
}}
.flowmux-sidebar-shell {{
    background-color: @sidebar_bg_color;
    color: @sidebar_fg_color;
}}
.flowmux-sidebar-toolbar button:checked,
.flowmux-sidebar-toolbar button:active {{
    background-color: transparent;
    background-image: none;
    box-shadow: none;
}}
.flowmux-notification-popover {{
    font-size: 0.92em;
}}
.flowmux-sidebar-shell .heading,
.flowmux-sidebar-shell .body {{
    font-size: {sidebar_body_font:.2}pt;
}}
.flowmux-sidebar-shell .caption,
.flowmux-sidebar-shell .caption-heading {{
    font-size: {sidebar_caption_font:.2}pt;
}}
.flowmux-workspace-agent-icon {{
    -gtk-icon-size: 1em;
}}
.flowmux-session-panel {{
    color: @sidebar_fg_color;
}}
.flowmux-session-panel .caption {{
    font-size: {sidebar_caption_font:.2}pt;
}}
.flowmux-session-list {{
    background-color: @sidebar_bg_color;
    border: 1px solid alpha(@sidebar_fg_color, 0.10);
    border-radius: 8px;
}}
.flowmux-session-row {{
    padding: 8px 12px;
    border-bottom: 1px solid alpha(@sidebar_fg_color, 0.08);
}}
.flowmux-session-row:last-child {{
    border-bottom: 0;
}}
.flowmux-session-row:hover {{
    background-color: alpha(@sidebar_fg_color, 0.06);
}}
.flowmux-session-row:selected {{
    background-color: alpha(@accent_bg_color, 0.18);
    color: @sidebar_fg_color;
}}
.flowmux-session-row:focus-visible {{
    outline: 2px solid @accent_bg_color;
    outline-offset: -2px;
}}
.flowmux-session-title {{
    font-size: {sidebar_body_font:.2}pt;
    font-weight: 600;
}}
#flowmux-session-preview, #flowmux-session-preview text {{
    background-color: @sidebar_bg_color;
    color: @sidebar_fg_color;
    font-size: {sidebar_body_font:.2}pt;
}}
.flowmux-sidebar-shell headerbar {{
    background-color: @sidebar_bg_color;
    color: @sidebar_fg_color;
}}
headerbar.flowmux-window-header {{
    min-height: 40px;
}}
headerbar.flowmux-window-header > windowhandle > box {{
    padding: 4px 8px;
}}
headerbar.flowmux-window-header windowcontrols {{
    border-spacing: 4px;
}}
headerbar.flowmux-window-header windowcontrols > button {{
    min-width: 32px;
    min-height: 28px;
    padding: 0;
    border-radius: 6px;
    background: transparent;
}}
headerbar.flowmux-window-header windowcontrols > button > image {{
    padding: 0;
    border-radius: 0;
    background: transparent;
}}
headerbar.flowmux-window-header windowcontrols > button:hover {{
    background-color: alpha(currentColor, 0.10);
}}
headerbar.flowmux-window-header windowcontrols > button:active {{
    background-color: alpha(currentColor, 0.16);
}}
headerbar.flowmux-window-header windowcontrols > button.close:hover,
headerbar.flowmux-window-header windowcontrols > button.close:active {{
    background-color: @destructive_bg_color;
    color: @destructive_fg_color;
}}
.flowmux-workspace-creation-buttons button {{
    min-width: 16px;
    padding-left: 4px;
    padding-right: 4px;
}}
.flowmux-window-split > separator {{
    background-color: transparent;
    background-image: none;
    border: 0;
    box-shadow: none;
}}
.navigation-sidebar {{
    background-color: @sidebar_bg_color;
}}
.navigation-sidebar row {{
    color: @sidebar_fg_color;
    border-radius: 6px;
    margin: 2px 8px;
    padding: 8px 12px;
}}
.navigation-sidebar row .flowmux-sidebar-close {{
    opacity: 0;
}}
.navigation-sidebar row:hover .flowmux-sidebar-close,
.navigation-sidebar row .flowmux-sidebar-close:focus-visible {{
    opacity: 1;
}}
/* Keep the window chrome on libadwaita's semantic sidebar palette;
   terminal themes remain scoped to panes. The .dim-label variants keep
   their natural dimming because that class adjusts opacity, not color. */
.navigation-sidebar row label,
.navigation-sidebar row label.heading,
.navigation-sidebar row label.caption {{
    color: @sidebar_fg_color;
}}
/* Metadata rows use a decorative Cairo-drawn tree gutter. Keep the lines
   neutral and quieter than text/status colors; active and hovered rows lift
   contrast slightly without competing with the workspace accent stripe. */
.navigation-sidebar row .flowmux-sidebar-tree-gutter {{
    color: alpha(@sidebar_fg_color, 0.24);
}}
.navigation-sidebar row.activatable:hover .flowmux-sidebar-tree-gutter,
.navigation-sidebar row.activatable:active .flowmux-sidebar-tree-gutter {{
    color: alpha(@sidebar_fg_color, 0.30);
}}
.navigation-sidebar row.activatable:selected .flowmux-sidebar-tree-gutter {{
    color: alpha(@sidebar_fg_color, 0.34);
}}
/* Suppress libadwaita selected-row tint while retaining selection for navigation.
   Match its selector specificity before adding the active-workspace stripe below. */
.navigation-sidebar row.activatable:selected,
.navigation-sidebar row.activatable:selected:focus,
.navigation-sidebar row.activatable:selected.has-open-popup,
.navigation-sidebar > row.activatable:selected,
.navigation-sidebar > row.activatable:selected.has-open-popup {{
    background-color: transparent;
    border-left: 0 solid transparent;
}}
/* Paint selection inside the row so labels and drag targets never move. */
.navigation-sidebar row.activatable:selected,
.navigation-sidebar row.activatable:selected:hover,
.navigation-sidebar row.activatable:selected:focus,
.navigation-sidebar row.activatable:selected:active,
.navigation-sidebar row.activatable:selected.has-open-popup,
.navigation-sidebar > row.activatable:selected,
.navigation-sidebar > row.activatable:selected:hover,
.navigation-sidebar > row.activatable:selected:active,
.navigation-sidebar > row.activatable:selected.has-open-popup {{
    box-shadow: inset 3px 0 0 {focus_full};
}}
/* Hover and press share one faint tint across every workspace row, so
   hovering only whispers and clicking introduces no separate color step.
   The :selected variants are spelled out to outrank libadwaita's own
   selected-hover/active rules; the idle :selected state stays untinted
   (handled by the suppression block above). */
.navigation-sidebar row.activatable:hover,
.navigation-sidebar row.activatable:active,
.navigation-sidebar row.activatable:selected:hover,
.navigation-sidebar row.activatable:selected:active,
.navigation-sidebar > row.activatable:hover,
.navigation-sidebar > row.activatable:active,
.navigation-sidebar > row.activatable:selected:hover,
.navigation-sidebar > row.activatable:selected:active {{
    background-color: alpha(@sidebar_fg_color, 0.055);
}}
.navigation-sidebar row.activatable:selected label,
.navigation-sidebar row.activatable:selected label.heading,
.navigation-sidebar row.activatable:selected label.caption {{
    color: @sidebar_fg_color;
}}
.navigation-sidebar row:focus-visible,
.flowmux-agent-bar-item:focus-visible,
.flowmux-sidebar-options:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
}}
.navigation-sidebar row.flowmux-attention {{
    background-color: rgba(245, 158, 11, 0.18);
}}
.flowmux-workspace-notification-dot {{
    min-width: 7px;
    min-height: 7px;
    border-radius: 99px;
    background-color: {focus_full};
}}
.navigation-sidebar row.flowmux-agent-blocked {{
    background-color: rgba(239, 68, 68, 0.16);
}}
.navigation-sidebar row.flowmux-agent-done {{
    background-color: rgba(59, 130, 246, 0.14);
}}
.navigation-sidebar row label.flowmux-sidebar-agent-blocked,
.navigation-sidebar row image.flowmux-sidebar-agent-blocked,
.flowmux-agent-bar-item label.flowmux-sidebar-agent-blocked,
.flowmux-agent-bar-item image.flowmux-sidebar-agent-blocked {{
    color: rgba(239, 68, 68, 0.95);
}}
.navigation-sidebar row label.flowmux-sidebar-agent-working,
.navigation-sidebar row image.flowmux-sidebar-agent-working,
.flowmux-agent-bar-item label.flowmux-sidebar-agent-working,
.flowmux-agent-bar-item spinner.flowmux-sidebar-agent-working {{
    color: rgba(245, 158, 11, 0.95);
}}
.navigation-sidebar row label.flowmux-sidebar-agent-done,
.navigation-sidebar row image.flowmux-sidebar-agent-done,
.flowmux-agent-bar-item label.flowmux-sidebar-agent-done,
.flowmux-agent-bar-item image.flowmux-sidebar-agent-done {{
    color: rgba(59, 130, 246, 0.95);
}}
.navigation-sidebar row label.flowmux-sidebar-agent-idle,
.navigation-sidebar row image.flowmux-sidebar-agent-idle,
.navigation-sidebar row label.flowmux-sidebar-agent-unknown,
.navigation-sidebar row image.flowmux-sidebar-agent-unknown,
.flowmux-agent-bar-item label.flowmux-sidebar-agent-idle,
.flowmux-agent-bar-item image.flowmux-sidebar-agent-idle,
.flowmux-agent-bar-item label.flowmux-sidebar-agent-unknown,
.flowmux-agent-bar-item image.flowmux-sidebar-agent-unknown {{
    color: @sidebar_fg_color;
    opacity: 0.72;
}}
.flowmux-usage-bar {{
    background-color: {sidebar};
    color: {fg};
    border-top: 1px solid {border};
    padding: 1px 6px;
}}
.flowmux-usage-bar progressbar trough,
.flowmux-usage-bar progressbar progress {{
    min-height: 4px;
    border: none;
}}
.flowmux-usage-bar progressbar trough {{
    min-width: 54px;
    background-color: {border};
}}
.flowmux-usage-bar progressbar.claude progress {{
    background-color: #d97757;
}}
.flowmux-usage-bar progressbar.codex progress {{
    background-color: #7a9dff;
}}
.flowmux-usage-bar progressbar.antigravity progress,
.flowmux-usage-bar progressbar.gemini progress {{
    background-color: @accent_bg_color;
}}
button#flowmux-usage-pin:checked {{
    background-color: @accent_bg_color;
    color: @accent_fg_color;
}}
.flowmux-agent-bar {{
    background-color: {sidebar};
    border-top: 1px solid {border};
    padding: 4px 8px;
}}
.flowmux-agent-bar > label {{
    color: {fg};
    min-width: 52px;
}}
.flowmux-agent-bar-item {{
    min-width: {agent_item_min}px;
    min-height: 40px;
    padding: 4px 8px;
    border: 1px solid transparent;
    border-radius: 6px;
}}
.flowmux-agent-bar-item.flowmux-agent-bar-working {{
    background-color: rgba(245, 158, 11, 0.04);
}}
.flowmux-agent-bar-item:hover {{
    background-color: {control_hover};
}}
.flowmux-agent-bar-item.focused {{
    border-color: {focus};
}}
.flowmux-agent-bar-item.flowmux-agent-bar-working.focused {{
    border-color: {focus};
}}
.flowmux-agent-bar-item.flowmux-attention {{
    background-color: rgba(245, 158, 11, 0.18);
}}
.flowmux-agent-bar-item.flowmux-drop-before {{
    border-left-color: {focus_full};
}}
.flowmux-agent-bar-item.flowmux-drop-after {{
    border-right-color: {focus_full};
}}
.flowmux-agent-bar-color {{
    border-radius: 2px;
}}
.navigation-sidebar row.flowmux-dragging {{
    opacity: 0.4;
}}
.navigation-sidebar row.flowmux-drop-above {{
    border-top: 2px solid rgba(96, 165, 250, 0.95);
}}
.navigation-sidebar row.flowmux-drop-below {{
    border-bottom: 2px solid rgba(96, 165, 250, 0.95);
}}
.flowmux-pane-tab.flowmux-pane-tab-dragging {{
    opacity: 0.4;
}}
.flowmux-pane-tab.flowmux-pane-tab-drop-before {{
    border-left: 2px solid rgba(96, 165, 250, 0.95);
}}
.flowmux-pane-tab.flowmux-pane-tab-drop-after {{
    border-right: 2px solid rgba(96, 165, 250, 0.95);
}}
#flowmux-session-flow {{
    background-color: #070a16;
    color: #d4dbe9;
}}
#flowmux-session-flow-canvas {{
    font-size: 12px;
}}
.flowmux-session-flow-header {{
    background-color: {sidebar};
    color: {fg};
    border-bottom: 1px solid {border};
    padding: 0 8px 0 12px;
}}
.flowmux-session-flow-header button {{
    color: {fg};
    min-height: 24px;
    min-width: 24px;
    padding: 0 8px;
    margin: 4px 0;
    border-radius: 6px;
}}
.flowmux-session-flow-header button:hover,
.flowmux-session-flow-header button:checked {{
    background-color: {control_hover};
}}
.flowmux-session-flow-header separator {{
    background-color: {border};
    min-width: 1px;
    margin: 8px 4px;
}}
.flowmux-file-browser {{
    background-color: {sidebar};
    color: {fg};
    border-left: 1px solid {border};
}}
.flowmux-file-browser.focused {{
    box-shadow: inset 2px 0 0 {focus};
}}
.flowmux-file-browser-header {{
    padding: 8px 12px;
    border-bottom: 1px solid {border};
}}
.flowmux-file-browser.focused .flowmux-file-browser-header {{
    background-color: {sidebar_hover};
}}
.flowmux-file-browser-list {{
    background: transparent;
}}
.flowmux-file-browser-row {{
    min-height: 28px;
}}
.flowmux-file-browser-row:hover {{
    background-color: {sidebar_hover};
}}
.flowmux-file-browser-row:selected {{
    background-color: {control_hover};
}}
.flowmux-file-browser-row.selected {{
    background-color: {control_hover};
}}
.flowmux-file-browser-row.focused {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
}}
.flowmux-file-browser-row.cut {{
    opacity: 0.45;
}}
.flowmux-worktree-panel {{
    background-color: {sidebar};
    color: {fg};
    border-left: 1px solid {border};
}}
.flowmux-worktree-panel.focused {{
    box-shadow: inset 2px 0 0 {focus};
}}
.flowmux-worktree-panel-header {{
    padding: 8px 12px;
    border-bottom: 1px solid {border};
}}
.flowmux-worktree-list {{
    background: transparent;
}}
.flowmux-worktree-row:hover {{
    background-color: {sidebar_hover};
}}
.flowmux-worktree-row:selected {{
    background-color: {control_hover};
}}
.flowmux-worktree-row:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
}}
.flowmux-panel-header button {{
    min-height: 24px;
    min-width: 24px;
    padding: 4px 8px;
    border-radius: 6px;
    box-shadow: none;
}}
.flowmux-panel-header button:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
}}
.flowmux-preference-row {{
    min-height: 32px;
    padding: 8px 12px;
    border: 1px solid alpha(@window_fg_color, 0.08);
    border-radius: 8px;
    background-color: @card_bg_color;
}}
.flowmux-preference-group {{
    background-color: @card_bg_color;
    border: 1px solid alpha(@window_fg_color, 0.08);
    border-radius: 12px;
}}
.flowmux-preference-group > .flowmux-preference-row {{
    background-color: transparent;
    border: 0;
    border-bottom: 1px solid alpha(@window_fg_color, 0.06);
    border-radius: 0;
    padding: 8px 16px;
}}
.flowmux-preference-group > .flowmux-preference-row:last-child {{
    border-bottom-color: transparent;
}}
#flowmux-options-dialog headerbar {{
    box-shadow: none;
    border-bottom: 1px solid alpha(@window_fg_color, 0.08);
}}
#flowmux-options-dialog viewswitcher button {{
    border-radius: 8px;
    margin: 4px 2px;
}}
#flowmux-options-dialog preferencesgroup > box > box > label {{
    font-weight: 600;
}}
label.dim-label,
label.subtitle {{
    opacity: 0.72;
}}
#flowmux-options-dialog .heading,
.flowmux-panel-header .heading {{
    font-weight: 600;
}}
.flowmux-notification-popover > contents {{
    border-radius: 12px;
}}
#flowmux-review-files row {{
    border-radius: 6px;
}}
#flowmux-review-files row:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
}}
.flowmux-clipboard-toast {{
    background-color: {toast_bg};
    color: {fg};
    border: 1px solid {toast_border};
    border-radius: 8px;
    padding: 8px 12px;
}}
.flowmux-overlay-menu {{
    background-color: {toast_bg};
    color: {fg};
    border: 1px solid {toast_border};
    border-radius: 8px;
    padding: 4px 0;
}}
.flowmux-workspace-overview {{
    background-color: {bg};
    color: {fg};
    padding: 16px 24px 24px;
}}
.flowmux-agent-office {{
    background-color: {bg};
    color: {fg};
}}
.flowmux-office-summary {{
    padding: 12px 16px;
    color: {subdued_fg};
}}
.flowmux-office-title {{
    background: #2a2233;
    color: #fff4dc;
    padding: 0 4px;
    min-height: 0;
    min-width: 0;
    border: none;
    border-radius: 3px;
    font-size: 13px;
    box-shadow: none;
}}
.flowmux-office-bubble {{
    background: #fffaf0;
    color: #241d33;
    border: 2px solid #2a2233;
    border-bottom-width: 2px;
    border-radius: 8px 8px 8px 2px;
    font-size: 13px;
    font-weight: 600;
    padding: 4px 8px;
    box-shadow: none;
}}
.flowmux-office-bubble.waiting {{
    background: #fff1c8;
    border-color: #b8721b;
    color: #3d2608;
}}
.flowmux-office-bubble.done {{
    background: #e7f8ec;
    border-color: #2f8f5b;
    color: #12361f;
}}
.flowmux-office-bubble.ended {{
    background: #ecebf2;
    border-color: #6b6577;
    color: #34303c;
}}
.flowmux-office-resident {{
    background: transparent;
    border: 1px solid transparent;
    border-radius: 4px;
    padding: 0;
    min-width: 0;
    min-height: 0;
    box-shadow: none;
    outline: none;
}}
.flowmux-office-resident:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -2px;
}}
.flowmux-office-nameplate {{
    background: alpha(#1d1530, 0.86);
    color: #fff4dc;
    border-radius: 4px;
    padding: 1px 6px;
    font-size: 12px;
    font-weight: 600;
}}
.flowmux-workspace-overview-title {{
    padding: 0 0 8px 0;
}}
.flowmux-workspace-overview-grid {{
    background: transparent;
    padding: 4px 12px 20px 12px;
}}
.flowmux-workspace-overview-card {{
    background-color: transparent;
    border: 2px solid transparent;
    border-radius: 12px;
    padding: 8px;
}}
.flowmux-workspace-overview-card:hover,
.flowmux-workspace-overview-card:focus-visible {{
    background-color: {control_hover};
}}
.flowmux-workspace-overview-card:focus-visible {{
    outline: 2px solid {focus_full};
    outline-offset: -4px;
}}
.flowmux-workspace-overview-card.active {{
    border-color: {focus_full};
}}
.flowmux-workspace-overview-close {{
    min-width: 28px;
    min-height: 28px;
    padding: 4px;
    background-color: {toast_bg};
    border: 1px solid {toast_border};
}}
.flowmux-workspace-overview-close:hover {{
    background-color: {control_hover};
}}
.flowmux-workspace-overview-picture {{
    background-color: {tabbar};
    border: 1px solid {border};
    border-radius: 4px;
}}
.flowmux-workspace-overview-name {{
    color: {subdued_fg};
}}
.flowmux-workspace-overview-card.active .flowmux-workspace-overview-name {{
    color: {fg};
}}
{browser_css}
{chat_css}
"#,
            browser_css = browser_css,
            chat_css = chat_css,
            bg = bg_css,
            fg = rgba_css(&self.fg),
            border = pane_border_css,
            focus = focus_css,
            focus_full = focus_full_css,
            tabbar = tabbar_bg_css,
            tab_active = tab_active_bg_css,
            control_hover = control_hover_css,
            sidebar_hover = sidebar_hover_css,
            subdued_fg = subdued_fg_css,
            sidebar = sidebar_bg,
            toast_bg = toast_bg_css,
            toast_border = toast_border_css,
            agent_item_min = AGENT_BAR_ITEM_MIN_WIDTH_PX,
            sidebar_body_font = 12.0 * sidebar_zoom,
            sidebar_caption_font = 10.0 * sidebar_zoom,
        )
    }
}

/// Preserve the configured size at 100%; round other zoom levels to avoid
/// VTE's fractional scaling damage path.
pub(crate) fn terminal_zoom_points(points: f64, zoom_percent: u16) -> f64 {
    if zoom_percent == flowmux_config::options::ZOOM_DEFAULT {
        points
    } else {
        (points * flowmux_config::options::Options::clamp_zoom(zoom_percent) as f64 / 100.0)
            .round()
            .max(1.0)
    }
}

fn parse(s: &str) -> Option<gdk::RGBA> {
    gdk::RGBA::parse(s).ok()
}

fn parse_or_black(default: &str) -> gdk::RGBA {
    parse(default).unwrap_or_else(|| gdk::RGBA::new(0.0, 0.0, 0.0, 1.0))
}

fn rgba_css(c: &gdk::RGBA) -> String {
    format!(
        "rgba({},{},{},{})",
        (c.red() * 255.0) as u8,
        (c.green() * 255.0) as u8,
        (c.blue() * 255.0) as u8,
        c.alpha(),
    )
}

fn rgba_hex(c: &gdk::RGBA) -> String {
    let channel = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        channel(c.red()),
        channel(c.green()),
        channel(c.blue()),
        channel(c.alpha())
    )
}

/// Convert `#rrggbb` or another GTK-accepted hex/rgba color into an
/// `rgba(...)` CSS token with the provided alpha. `alpha` is clamped to
/// 0.0..=1.0. If parsing fails, return the input color unchanged so the
/// fallback remains visually usable.
pub(crate) fn focus_border_rgba_css(color_hex: &str, alpha: f32) -> String {
    let alpha = alpha.clamp(0.0, 1.0);
    if let Some(c) = parse(color_hex) {
        format!(
            "rgba({},{},{},{:.3})",
            (c.red() * 255.0) as u8,
            (c.green() * 255.0) as u8,
            (c.blue() * 255.0) as u8,
            alpha,
        )
    } else {
        color_hex.to_string()
    }
}

fn relative_luminance(c: &gdk::RGBA) -> f32 {
    0.2126 * c.red() + 0.7152 * c.green() + 0.0722 * c.blue()
}

fn blend_with_alpha(c: &gdk::RGBA, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.red(), c.green(), c.blue(), alpha)
}

fn shift_lightness(c: &gdk::RGBA, delta: f32) -> gdk::RGBA {
    let f = |v: f32| (v + delta).clamp(0.0, 1.0);
    gdk::RGBA::new(f(c.red()), f(c.green()), f(c.blue()), c.alpha())
}

/// `top` drawn at `alpha` over the opaque `under`.
fn over(top: &gdk::RGBA, alpha: f32, under: &gdk::RGBA) -> gdk::RGBA {
    let mix = |top: f32, under: f32| top * alpha + under * (1.0 - alpha);
    gdk::RGBA::new(
        mix(top.red(), under.red()),
        mix(top.green(), under.green()),
        mix(top.blue(), under.blue()),
        1.0,
    )
}

// Linearize sRGB for contrast measurement; the UI's dark/light heuristic
// above intentionally measures brightness rather than a contrast ratio.
fn contrast_luminance(color: &gdk::RGBA) -> f64 {
    let linear = |value: f32| {
        let value = value as f64;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.red()) + 0.7152 * linear(color.green()) + 0.0722 * linear(color.blue())
}

fn contrast_ratio(a: &gdk::RGBA, b: &gdk::RGBA) -> f64 {
    let a = contrast_luminance(a);
    let b = contrast_luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_background_follows_the_theme_unless_set() {
        let mut cfg = flowmux_config::ghostty::GhosttyConfig {
            background: Some("#202830".into()),
            ..Default::default()
        };
        assert_eq!(
            ResolvedTheme::from_ghostty(&cfg).chat_bg,
            parse_or_black("#202830")
        );
        cfg.merge(flowmux_config::ghostty::parse(
            "chat-background = #334455\n",
        ));
        assert_eq!(
            ResolvedTheme::from_ghostty(&cfg).chat_bg,
            parse_or_black("#334455")
        );
    }

    #[test]
    fn chat_css_takes_its_values_from_the_tokens() {
        let source = include_str!("ui/chat_pane/chat.css");
        for (line, text) in source.lines().enumerate() {
            let line = line + 1;
            assert!(
                !text.contains("alpha(") && !text.contains("mix("),
                "chat.css:{line}: use a line, surface or tint token: {text}"
            );
            for property in ["border-radius:", "font-size:"] {
                if let Some((_, value)) = text.split_once(property) {
                    assert!(
                        value.trim_start().starts_with('$'),
                        "chat.css:{line}: use a token for {property} {text}"
                    );
                }
            }
            // An ID selector is no color: its name is not all hexadecimal digits.
            for (at, _) in text.match_indices('#') {
                let digits = text[at + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                    .collect::<String>();
                assert!(
                    !matches!(digits.len(), 3 | 6 | 8)
                        || !digits.chars().all(|c| c.is_ascii_hexdigit()),
                    "chat.css:{line}: use a color token: {text}"
                );
            }
        }
        let css = sample_css();
        let chat = &css[css.find("#flowmux-chat {").unwrap()..];
        assert!(!chat.contains('$'), "a token chat.css uses has no value");
    }

    #[test]
    fn chat_secondary_text_keeps_its_contrast_on_every_preset() {
        for preset in flowmux_config::presets::PRESETS {
            let theme =
                ResolvedTheme::from_ghostty(&flowmux_config::presets::config(preset.id).unwrap());
            let alpha = theme.chat_faint_alpha();
            let faint = over(&theme.chat_text(), alpha, &theme.chat_bg);
            let ratio = contrast_ratio(&faint, &theme.chat_bg);
            assert!(
                ratio >= 4.5,
                "{}: secondary text contrast {ratio:.2} at {alpha}",
                preset.id
            );
            // Never fainter than the app's dim text; f32 rounds 0.72 just under itself.
            assert!(alpha > 0.71 && alpha <= 1.0, "{}: {alpha}", preset.id);
        }
    }

    #[test]
    fn chat_text_size_and_line_height_follow_the_options() {
        let base = if cfg!(target_os = "macos") { 1.1 } else { 0.9 };
        let usual = chat_scale_css(100, None);
        assert!(usual.contains(&format!("#flowmux-chat {{ font-size: {base:.3}em; }}")));
        // A chat zoomed back to 100% has the usual size.
        assert!(usual.contains(&format!(
            "#flowmux-chat.flowmux-chat-zoom-100 {{ font-size: {base:.3}em; }}"
        )));
        let large = chat_scale_css(150, Some(160));
        assert!(large.contains(&format!(
            "#flowmux-chat {{ font-size: {:.3}em; line-height: 1.60; }}",
            base * 1.5
        )));
        assert!(large.contains(&format!(
            "#flowmux-chat.flowmux-chat-zoom-200 {{ font-size: {:.3}em; }}",
            base * 3.0
        )));
        let options = flowmux_config::options::Options {
            chat_text_percent: 150,
            chat_line_height_percent: Some(160),
            ..Default::default()
        };
        let theme = ResolvedTheme::from_ghostty(&Default::default());
        assert!(theme.css_for_options(&options).ends_with(&large));
    }

    #[test]
    fn preset_contrast_audit() {
        println!("| Theme | Text | Selection text | Selection vs canvas | Cursor | ANSI below 4.5 | Repeated normal/bright accents |");
        println!("| --- | ---: | ---: | ---: | ---: | --- | --- |");
        for preset in flowmux_config::presets::PRESETS {
            let theme =
                ResolvedTheme::from_ghostty(&flowmux_config::presets::config(preset.id).unwrap());
            let selection_bg = theme.selection_bg.unwrap_or(theme.fg);
            let selection_fg = theme
                .selection_fg
                .unwrap_or(if theme.selection_bg.is_some() {
                    theme.fg
                } else {
                    theme.bg
                });
            let text = contrast_ratio(&theme.fg, &theme.bg);
            let selection = contrast_ratio(&selection_fg, &selection_bg);
            let selection_edge = contrast_ratio(&selection_bg, &theme.bg);
            let cursor = contrast_ratio(&theme.cursor, &theme.bg);
            let low: Vec<_> = theme
                .palette
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    let ratio = contrast_ratio(c, &theme.bg);
                    (ratio < 4.5).then(|| format!("{i} ({ratio:.2})"))
                })
                .collect();
            let repeats: Vec<_> = (1..=6)
                .filter(|&i| theme.palette[i] == theme.palette[i + 8])
                .map(|i| format!("{i}/{}", i + 8))
                .collect();
            println!(
                "| {} | {text:.2} | {selection:.2} | {selection_edge:.2} | {cursor:.2} | {} | {} |",
                preset.name,
                low.join(", "),
                repeats.join(", ")
            );
            assert!(text >= 4.5, "{}: default text contrast {text}", preset.id);
            assert!(
                selection >= 4.5,
                "{}: selected text contrast {selection}",
                preset.id
            );
            assert!(
                selection_edge >= 1.25,
                "{}: selection blends into canvas",
                preset.id
            );
            assert!(cursor >= 3.0, "{}: cursor contrast {cursor}", preset.id);
            if matches!(preset.id, "github-dark" | "gruvbox-light") {
                for i in (1..=6).chain(9..=14) {
                    assert!(
                        contrast_ratio(&theme.palette[i], &theme.bg) >= 4.5,
                        "{}: unreadable ANSI accent {i}",
                        preset.id
                    );
                }
            }
            if preset.id.starts_with("flowmux-contrast-") {
                assert!(text >= 7.0, "{}: high contrast text", preset.id);
                assert!(low.is_empty(), "{}: weak ANSI colors {low:?}", preset.id);
                for i in 0..8 {
                    assert!(
                        contrast_luminance(&theme.palette[i + 8])
                            > contrast_luminance(&theme.palette[i]),
                        "{}: bright slot {} must be lighter",
                        preset.id,
                        i + 8
                    );
                }
                let unique: std::collections::HashSet<_> =
                    theme.palette.iter().map(rgba_hex).collect();
                assert_eq!(unique.len(), 16, "{}: duplicate ANSI colors", preset.id);
            }
        }
    }

    #[test]
    fn automatic_focus_is_visible_on_light_presets_and_preserves_custom_settings() {
        use flowmux_config::options::Options;
        for id in [
            "github-light",
            "catppuccin-latte",
            "solarized-light",
            "one-dark",
        ] {
            let mut opts = Options {
                theme: Some(id.into()),
                ..Options::default()
            };
            let theme = ResolvedTheme::resolve_with_file(&opts, None);
            assert_eq!(
                theme.focus_style(&opts),
                if theme.is_dark() {
                    ("#fff4b3", 0.3)
                } else {
                    ("#175cd3", 1.0)
                }
            );
            opts = opts
                .with_focus_border_color("#123456")
                .with_focus_border_opacity(42);
            assert_eq!(theme.focus_style(&opts), ("#123456", 0.42));
            opts = opts
                .with_focus_border_color("#fff4b3")
                .with_focus_border_opacity(30);
            assert_eq!(theme.focus_style(&opts), ("#fff4b3", 0.3));
        }
    }

    /// Helper that yields a deterministic CSS string. We intentionally
    /// construct the theme through `from_ghostty` with an empty config
    /// so the assertions key on selectors / border values,
    /// not on theme-derived colour bytes that depend on Ghostty's
    /// shipped fallback palette.
    fn sample_css() -> String {
        let cfg = flowmux_config::ghostty::GhosttyConfig::default();
        ResolvedTheme::from_ghostty(&cfg).css("#fff4b3", 0.5, 100)
    }

    #[test]
    fn resolve_prefers_preset_over_theme_file_but_keeps_its_font() {
        let file_cfg = flowmux_config::ghostty::parse(
            "background = #101010\nfont-family = Fira Code\nfont-size = 14\n",
        );
        let options = flowmux_config::options::Options::default();

        // No preset selected → the theme file wins (legacy behavior).
        let theme = ResolvedTheme::resolve_with_file(&options, Some(file_cfg.clone()));
        assert_eq!(rgba_css(&theme.bg), "rgba(16,16,16,1)");

        // Preset selected → preset colors win, theme-file font survives.
        let mut options = options;
        options.theme = Some("dracula".into());
        let theme = ResolvedTheme::resolve_with_file(&options, Some(file_cfg));
        assert_eq!(rgba_css(&theme.bg), "rgba(40,42,54,1)");
        assert_eq!(theme.font_family(), "Fira Code");
        assert!((theme.font_size() - 14.0).abs() < 0.01);
    }

    #[test]
    fn editor_appearance_uses_theme_colors_and_font_overrides() {
        let cfg = flowmux_config::ghostty::parse(
            "background = #f8f8f8\nforeground = #202020\ncursor-color = #005fb8\nselection-background = #4080c0\nfont-family = Theme Mono\nfont-size = 12\n",
        );
        let theme = ResolvedTheme::from_ghostty(&cfg);
        let options = flowmux_config::options::Options::default()
            .with_font_family(Some("다국어 Mono".into()))
            .with_font_size(Some(14.0));

        let appearance = theme.editor_appearance(&options);

        assert!(!appearance.dark);
        assert_eq!(appearance.background, "#f8f8f8ff");
        assert_eq!(appearance.foreground, "#202020ff");
        assert_eq!(appearance.cursor, "#005fb8ff");
        assert_eq!(appearance.selection_background, "#4080c0ff");
        assert!(appearance.minimap_enabled);
        assert_eq!(appearance.font_family, "다국어 Mono");
        assert_eq!(appearance.font_size, 14.0);
    }

    #[test]
    fn terminal_zoom_uses_integral_font_size_instead_of_vte_scale() {
        let theme = ResolvedTheme::from_ghostty(&flowmux_config::ghostty::parse(
            "font-family = Test Mono\nfont-size = 12\n",
        ));
        let options = flowmux_config::options::Options::default().with_zoom_percent(85);

        let font = theme.terminal_font(&options);

        assert_eq!(font.family().as_deref(), Some("Test Mono"));
        assert_eq!(font.size(), 10 * pango::SCALE);

        let exact_size = flowmux_config::options::Options::default()
            .with_font_size(Some(10.5))
            .with_zoom_percent(100);
        assert_eq!(
            theme.terminal_font(&exact_size).size(),
            (10.5 * pango::SCALE as f32) as i32
        );
    }

    #[test]
    fn resolve_layers_color_overrides_on_top_of_the_preset() {
        let mut options = flowmux_config::options::Options {
            theme: Some("nord".into()),
            ..Default::default()
        };
        options.theme_overrides.background = Some("#123456".into());
        options.theme_overrides.cursor = Some("not-a-color".into());

        let theme = ResolvedTheme::resolve_with_file(&options, None);

        assert_eq!(rgba_css(&theme.bg), "rgba(18,52,86,1)");
        // Invalid override is discarded → Nord's own cursor color remains.
        assert_eq!(rgba_css(&theme.cursor), "rgba(216,222,233,1)");
    }

    #[test]
    fn resolve_with_unknown_preset_falls_back_to_default_look() {
        let options = flowmux_config::options::Options {
            theme: Some("deleted-preset".into()),
            ..Default::default()
        };

        let theme = ResolvedTheme::resolve_with_file(&options, None);

        assert_eq!(rgba_css(&theme.bg), "rgba(40,44,52,1)");
    }

    #[test]
    fn builtin_ansi_black_stays_legible_on_default_background() {
        let cfg = flowmux_config::ghostty::GhosttyConfig::default();
        let theme = ResolvedTheme::from_ghostty(&cfg);
        let bg_luma = relative_luminance(&theme.bg);

        assert!(
            relative_luminance(&theme.palette[0]) - bg_luma > 0.20,
            "ANSI black must not disappear into the default terminal background"
        );
        assert!(
            relative_luminance(&theme.palette[8]) - bg_luma > 0.30,
            "ANSI bright black must remain visibly brighter than the default background"
        );
    }

    /// A "selected" workspace row in the side panel must be visually
    /// distinguishable. We had a regression where the libadwaita tint
    /// was suppressed without a replacement, leaving the active
    /// workspace with no on-screen indicator. Lock in the left accent
    /// stripe so a future CSS edit cannot silently drop it again.
    #[test]
    fn sidebar_selected_workspace_has_visible_accent() {
        let css = sample_css();
        let selected_block_start = css
            .find(".navigation-sidebar row.activatable:selected")
            .expect("selected-row rule must exist");
        let tail = &css[selected_block_start..];
        assert!(
            tail.contains("box-shadow: inset 3px 0 0"),
            "selected workspace row is missing its left-edge accent stripe"
        );
        // The very last `:selected` rule wins because every block in
        // this stylesheet shares the same specificity; verify the
        // visible block sits *after* the suppression block so the
        // accent is what GTK actually renders.
        let suppression_block = tail
            .find("background-color: transparent")
            .expect("suppression rule must still be present");
        let accent_block = tail
            .find("box-shadow: inset 3px 0 0")
            .expect("accent rule must be present");
        assert!(
            accent_block > suppression_block,
            "accent rule must follow the suppression rule so it overrides"
        );
        let accent_rule =
            &tail[accent_block..tail[accent_block..].find('}').unwrap() + accent_block];
        assert!(
            !accent_rule.contains("padding") && !accent_rule.contains("border-left"),
            "workspace selection must not move labels or change drag target geometry"
        );
    }

    #[test]
    fn sidebar_status_tints_do_not_draw_active_workspace_accent() {
        let css = sample_css();

        for selector in [
            ".navigation-sidebar row.flowmux-attention",
            ".navigation-sidebar row.flowmux-agent-blocked",
            ".navigation-sidebar row.flowmux-agent-done",
        ] {
            let rule_start = css.find(selector).expect("sidebar status rule missing");
            let rule_tail = &css[rule_start..];
            let rule_end = rule_tail
                .find('}')
                .expect("sidebar status rule unterminated");
            let rule = &rule_tail[..rule_end];

            assert!(
                !rule.contains("border-left:"),
                "{selector} must not draw the active workspace accent"
            );
        }
    }

    /// Pane focus is shown inside its tab header instead of drawing a rounded
    /// card around the whole pane. Trivial 1-pane / 1-tab workspaces still hide
    /// the focus cue via `.flowmux-solo`.
    #[test]
    fn focused_pane_uses_header_accent_without_card_border() {
        let css = sample_css();
        let pane_rule_idx = css.find(".flowmux-pane {").expect("pane rule missing");
        let pane_rule =
            &css[pane_rule_idx..css[pane_rule_idx..].find('}').unwrap() + pane_rule_idx];
        assert!(
            pane_rule.contains("border: 0;") && pane_rule.contains("border-radius: 0;"),
            "pane shell must remain flat"
        );
        assert!(
            css.contains(
                ".flowmux-pane.focused .flowmux-pane-tabbar,\n.flowmux-pane.flowmux-notification .flowmux-pane-tabbar {\n    border-top: 2px solid rgba("
            ) && css.contains(".flowmux-pane-tabbar {\n    min-height: 28px;\n    background-color:")
                && css.contains("border-top: 2px solid transparent")
                && css.contains(
                    ".flowmux-pane.focused.flowmux-solo .flowmux-pane-tabbar {\n    border-top-color: transparent;"
                ),
            "focus accent must stay in the pane header and disappear for solo panes"
        );
    }

    #[test]
    fn zoomed_pane_uses_full_accent_border() {
        let css = sample_css();
        let rule = css
            .split(".flowmux-pane.flowmux-pane-zoomed {")
            .nth(1)
            .expect("zoomed pane rule missing")
            .split('}')
            .next()
            .unwrap();
        assert!(rule.contains("box-shadow: inset 0 0 0 2px"));
    }

    #[test]
    fn workspace_overview_cards_keep_active_and_keyboard_focus_cues() {
        let css = sample_css();
        assert!(css.contains(".flowmux-workspace-overview {"));
        assert!(css.contains(".flowmux-workspace-overview-card:focus-visible {"));
        assert!(css.contains(".flowmux-workspace-overview-close {"));
        let active_rule = css
            .split(".flowmux-workspace-overview-card.active {")
            .nth(1)
            .expect("active workspace overview card rule missing")
            .split('}')
            .next()
            .unwrap();
        assert!(active_rule.contains("border-color: rgba("));
    }

    #[test]
    fn notification_cues_reuse_the_focus_accent() {
        let css = sample_css();
        assert!(css.contains(".flowmux-pane.flowmux-notification .flowmux-pane-tabbar {"));
        assert!(css.contains(".flowmux-workspace-notification-dot {"));
        let dot_rule = css
            .split(".flowmux-workspace-notification-dot {")
            .nth(1)
            .expect("notification dot rule missing");
        assert!(dot_rule
            .split('}')
            .next()
            .is_some_and(|rule| rule.contains("background-color: rgba(")));
    }

    #[test]
    fn sidebar_chrome_uses_libadwaita_semantic_colors() {
        let css = sample_css();
        assert!(
            css.contains(".flowmux-sidebar-shell {")
                && css.contains("background-color: @sidebar_bg_color")
                && css.contains("color: @sidebar_fg_color"),
            "sidebar shell must follow the Ubuntu/libadwaita palette"
        );

        let divider_start = css
            .find(".flowmux-window-split > separator {")
            .expect("window split divider rule missing");
        let divider_tail = &css[divider_start..];
        let divider_rule = &divider_tail[..divider_tail
            .find('}')
            .expect("window split divider rule unterminated")];
        assert!(
            divider_rule.contains("background-color: transparent")
                && divider_rule.contains("background-image: none")
                && divider_rule.contains("border: 0")
                && divider_rule.contains("box-shadow: none"),
            "window split divider must not paint a line between the native headers"
        );

        let agents_divider_start = css
            .find(".flowmux-agents-split > separator {")
            .expect("Agents split divider rule missing");
        let agents_divider_tail = &css[agents_divider_start..];
        let agents_divider_rule = &agents_divider_tail[..agents_divider_tail
            .find('}')
            .expect("Agents split divider rule unterminated")];
        assert!(
            agents_divider_rule.contains("background-color: transparent")
                && agents_divider_rule.contains("border-top: 1px solid"),
            "Agents split divider must paint only a thin line"
        );
    }

    #[test]
    fn sidebar_font_follows_global_zoom() {
        let cfg = flowmux_config::ghostty::GhosttyConfig::default();
        let theme = ResolvedTheme::from_ghostty(&cfg);

        let (half_body, half_caption, double_body, double_caption) = if cfg!(target_os = "macos") {
            ("8.00pt", "6.67pt", "32.00pt", "26.67pt")
        } else {
            ("6.00pt", "5.00pt", "24.00pt", "20.00pt")
        };
        let half = theme.css("#fff4b3", 0.5, 50);
        assert!(half.contains(&format!("font-size: {half_body};")));
        assert!(half.contains(&format!("font-size: {half_caption};")));

        let double = theme.css("#fff4b3", 0.5, 200);
        assert!(double.contains(&format!("font-size: {double_body};")));
        assert!(double.contains(&format!("font-size: {double_caption};")));
    }

    /// Multi-tab panes paint a 2px top stripe on the active tab. The
    /// stripe is the only visual cue for "this tab is current" when the
    /// pane has ≥2 tabs, so guard the selector against silent drops.
    #[test]
    fn active_tab_top_stripe_visible_in_multi_tab_pane() {
        let css = sample_css();
        let stripe_idx = css
            .find(".flowmux-pane-tabs.has-multi-tabs > .flowmux-pane-tab.active")
            .expect("multi-tab active-stripe selector missing");
        let tail = &css[stripe_idx..];
        assert!(
            tail.contains("border-top: 2px solid"),
            "active-tab top stripe must use a 2px top border"
        );
    }

    #[test]
    fn sidebar_agent_state_colors_match_status_contract() {
        let css = sample_css();
        assert!(
            !css.contains("flowmux-breathe")
                && !css.contains("flowmux-agent-running .flowmux-color-bar"),
            "running agent state must not animate the sidebar color bar"
        );
        assert!(
            css.contains(".navigation-sidebar row.flowmux-agent-blocked")
                && css.contains("rgba(239, 68, 68, 0.16)")
                && css.contains("rgba(239, 68, 68, 0.95)"),
            "blocked agent state must use red row and inline status colors"
        );
        assert!(
            css.contains(".navigation-sidebar row label.flowmux-sidebar-agent-working")
                && css.contains("rgba(245, 158, 11, 0.95)"),
            "working agent inline status must use yellow"
        );
        assert!(
            css.contains(".navigation-sidebar row.flowmux-agent-done")
                && css.contains("rgba(59, 130, 246, 0.14)")
                && css.contains("rgba(59, 130, 246, 0.95)"),
            "unseen done agent state must use blue row and inline status colors"
        );
        assert!(
            css.contains(".flowmux-agent-bar")
                && css.contains(".flowmux-agent-bar-item.flowmux-attention")
                && css.contains(".flowmux-agent-bar-item.flowmux-agent-bar-working")
                && css.contains(".flowmux-agent-bar-item spinner.flowmux-sidebar-agent-working")
                && css.contains(".flowmux-agent-bar-item label.flowmux-sidebar-agent-blocked")
                && css.contains(".flowmux-agent-bar-item image.flowmux-sidebar-agent-done")
                && css.contains(".flowmux-agent-bar-item label.flowmux-sidebar-agent-idle")
                && css.contains(".flowmux-agent-bar-item.focused")
                && css.contains(".flowmux-agent-bar-item.flowmux-drop-before")
                && css.contains(&format!("min-width: {AGENT_BAR_ITEM_MIN_WIDTH_PX}px")),
            "agent bar must keep its bottom-bar and item sizing rules"
        );

        assert!(
            css.contains(
                ".flowmux-agent-bar-item.flowmux-agent-bar-working {\n    background-color: rgba(245, 158, 11, 0.04);\n}"
            ),
            "working Agent items must be quieter than attention items"
        );
        assert!(
            css.contains(
                ".flowmux-agent-bar-item.flowmux-agent-bar-working.focused {\n    border-color: rgba("
            ),
            "focused working Agent items must retain the focus cue"
        );
    }

    #[test]
    fn sidebar_tree_connectors_stay_neutral_across_row_states() {
        let css = sample_css();
        assert!(
            css.contains(".navigation-sidebar row .flowmux-sidebar-tree-gutter")
                && css.contains("color: alpha(@sidebar_fg_color, 0.24)")
                && css.contains(
                    ".navigation-sidebar row.activatable:hover .flowmux-sidebar-tree-gutter"
                )
                && css.contains("color: alpha(@sidebar_fg_color, 0.30)")
                && css.contains(
                    ".navigation-sidebar row.activatable:selected .flowmux-sidebar-tree-gutter"
                )
                && css.contains("color: alpha(@sidebar_fg_color, 0.34)"),
            "tree connectors must use neutral sidebar foreground contrast, independent of agent status colors"
        );
    }

    #[test]
    fn worktree_panel_styles_cover_focus_header_list_and_rows() {
        let css = sample_css();
        for selector in [
            ".flowmux-worktree-panel {",
            ".flowmux-worktree-panel.focused {",
            ".flowmux-worktree-panel-header {",
            ".flowmux-worktree-list {",
            ".flowmux-worktree-row:hover {",
            ".flowmux-worktree-row:selected {",
        ] {
            assert!(
                css.contains(selector),
                "worktree selector missing: {selector}"
            );
        }
    }
}
