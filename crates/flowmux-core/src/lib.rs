// SPDX-License-Identifier: GPL-3.0-or-later
//! Domain types shared across flowmux crates.
//!
//! Backend-agnostic workspace, pane, surface, notification, and agent state.
//! Rendering and IPC request types live in their respective crates.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

pub mod json;
#[cfg(feature = "vte-html")]
pub mod scrollback;
pub mod session_flow;

pub const AGENT_HOST_PROTOCOL_VERSION: u32 = 20;

const TERMINAL_TAB_TITLE_MAX_CHARS: usize = 17;
const FALLBACK_TERMINAL_TAB_TITLE: &str = "Terminal";
pub const AGENT_BAR_ITEM_MIN_WIDTH_PX: u16 = 84;
pub const AGENT_BAR_ITEM_MAX_WIDTH_PX: u16 = 168;
/// Maximum terminal scrollback persisted per tab. The cap keeps `state.json`
/// bounded even when VTE is configured with a much larger live scrollback.
pub const TERMINAL_SCROLLBACK_MAX_BYTES: usize = 256 * 1024;

/// Keep the newest complete UTF-8 suffix that fits the persisted scrollback
/// budget. Terminal history is useful from the tail; truncating from the front
/// also preserves the current prompt and most recent agent output.
pub fn bound_terminal_scrollback(text: &str) -> String {
    if text.len() <= TERMINAL_SCROLLBACK_MAX_BYTES {
        return text.to_string();
    }
    let start = text.ceil_char_boundary(text.len() - TERMINAL_SCROLLBACK_MAX_BYTES);
    text[start..].to_string()
}

/// Keep the newest complete VTE HTML lines that fit the persisted scrollback
/// budget. Returns `None` when even the final line cannot fit intact.
pub fn bound_vte_html_scrollback(html: &str) -> Option<String> {
    const OPEN: &str = "<pre>";
    const CLOSE: &str = "</pre>";

    let body = html.strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
    if html.len() <= TERMINAL_SCROLLBACK_MAX_BYTES {
        return (!body.is_empty()).then(|| html.to_string());
    }

    // VTE closes every formatting tag before each newline, so retaining only
    // complete lines from the tail preserves valid markup. The GUI normally
    // applies this bound before state reaches core; this is the defensive
    // boundary for oversized or externally supplied snapshots.
    let budget = TERMINAL_SCROLLBACK_MAX_BYTES.saturating_sub(OPEN.len() + CLOSE.len());
    let mut cursor = body.len();
    let mut start = body.len();
    let mut used = 0usize;
    let mut kept = false;
    for line in body.rsplit('\n') {
        let line_start = cursor.checked_sub(line.len())?;
        let next = used
            .checked_add(usize::from(kept))?
            .checked_add(line.len())?;
        if next > budget {
            break;
        }
        start = line_start;
        used = next;
        kept = true;
        if line_start == 0 {
            break;
        }
        cursor = line_start - 1;
    }
    let tail = &body[start..];
    (!tail.is_empty()).then(|| format!("{OPEN}{tail}{CLOSE}"))
}

pub fn terminal_tab_title_for_cwd(cwd: Option<&Path>) -> String {
    let folder = cwd
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| FALLBACK_TERMINAL_TAB_TITLE.to_string());
    truncate_tab_title(&folder)
}

/// Determine whether an OSC 0/2 title from a terminal surface is the shell's
/// PS1 window title, effectively an echo of cwd. If true, callers should use
/// the cwd-based folder name.
///
/// Recognized patterns:
/// * Title equals the cwd absolute path itself (`/tmp/foo`).
/// * Title ends with `<prefix>:[ ]<cwd>`, with prefix ending in `:`, as in
///   default bash `\u@\h: \w` or debian_chroot variants. `<cwd>` may be an
///   absolute path or `$HOME` abbreviated to `~`.
///
/// Titles from external programs such as vi, codex, claude, or tmux, for
/// example `vi src/main.rs` or `tmux: 0:bash*`, do not match this structure and
/// pass through. Callers normalize PS1 echoes but accept program titles.
pub fn title_is_shell_cwd_echo(title: &str, cwd: &Path, home: Option<&Path>) -> bool {
    let title = title.trim_end();
    if title.is_empty() {
        return false;
    }
    let cwd_str = cwd.to_string_lossy();
    if matches_trailing_path_after_colon(title, cwd_str.as_ref()) {
        return true;
    }
    if let Some(home) = home {
        let home_str = home.to_string_lossy();
        if let Some(rel) = cwd_str.strip_prefix(home_str.as_ref()) {
            let tilde_form = if rel.is_empty() {
                "~".to_string()
            } else if rel.starts_with('/') {
                format!("~{}", rel)
            } else {
                return false;
            };
            if matches_trailing_path_after_colon(title, &tilde_form) {
                return true;
            }
        }
    }
    false
}

fn matches_trailing_path_after_colon(title: &str, path: &str) -> bool {
    if title == path {
        return true;
    }
    let Some(prefix) = title.strip_suffix(path) else {
        return false;
    };
    // Default bash PS1 puts a space between `:` and path (`\u@\h: \w`).
    // Older prompts or some zsh themes may omit the space (`\u@\h:\w`).
    let prefix = prefix.trim_end_matches(' ');
    prefix.ends_with(':')
}

fn truncate_tab_title(title: &str) -> String {
    if title.chars().count() <= TERMINAL_TAB_TITLE_MAX_CHARS {
        return title.to_string();
    }
    let prefix: String = title.chars().take(TERMINAL_TAB_TITLE_MAX_CHARS).collect();
    format!("{prefix}...")
}

/// Restore a local terminal's cwd title after its program has ended.
/// User-renamed titles and non-local terminal surfaces are preserved.
pub fn normalize_unlocked_terminal_title(surface: &mut PaneSurface) -> bool {
    if surface.agent_binding.is_some() {
        return false;
    }
    if surface.title_locked {
        return false;
    }
    let SurfaceKind::Terminal { cwd, .. } = &surface.kind else {
        return false;
    };
    // State restore and agent teardown both invalidate the last program's OSC title.
    let next_title = match cwd.as_deref() {
        Some(cwd) => terminal_tab_title_for_cwd(Some(cwd)),
        None => FALLBACK_TERMINAL_TAB_TITLE.to_string(),
    };
    if surface.title == next_title {
        return false;
    }
    surface.title = next_title;
    true
}

pub mod id {
    use super::*;

    macro_rules! id_newtype {
        ($name:ident) => {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(pub Uuid);

            impl $name {
                pub fn new() -> Self {
                    Self(Uuid::new_v4())
                }
            }

            impl Default for $name {
                fn default() -> Self {
                    Self::new()
                }
            }

            impl std::fmt::Display for $name {
                fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    self.0.fmt(f)
                }
            }

            impl std::str::FromStr for $name {
                type Err = uuid::Error;
                /// Accept a bare UUID or a labeled UUID such as `pane:<uuid>`.
                /// Any label before the first colon is ignored; numeric references
                /// are not supported by this parser.
                fn from_str(s: &str) -> Result<Self, Self::Err> {
                    let inner = s.split_once(':').map(|(_, rest)| rest).unwrap_or(s);
                    Ok(Self(inner.parse()?))
                }
            }
        };
    }

    id_newtype!(WorkspaceId);
    id_newtype!(SurfaceId);
    id_newtype!(PaneId);
    id_newtype!(NotificationId);
    id_newtype!(AgentInstanceId);
}

pub use id::{AgentInstanceId, NotificationId, PaneId, SurfaceId, WorkspaceId};

pub mod ssh;
pub use ssh::{SshForwardSpec, SshTarget, SshWorkspaceConfig, WorkspaceLocation};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    /// Automatic workspace name, used when [`Self::custom_title`] is unset.
    pub name: String,
    /// Optional user-provided title. [`Self::display_title`] falls back to
    /// [`Self::name`] when it is absent or empty.
    #[serde(default)]
    pub custom_title: Option<String>,
    pub location: WorkspaceLocation,
    /// Git metadata for a local workspace root.
    pub git: Option<GitInfo>,
    /// Listening-port metadata shown in the sidebar. Defaults to empty.
    /// The current runtime does not populate it through process monitoring.
    #[serde(default)]
    pub listening_ports: Vec<u16>,
    pub surfaces: Vec<Surface>,
    /// Hex color (`#RRGGBB`) used to tint the workspace's sidebar
    /// indicator. Optional so old `state.json` files load cleanly;
    /// the daemon assigns a default on creation.
    #[serde(default)]
    pub color: Option<String>,
}

impl Workspace {
    pub fn local_root(&self) -> Option<&std::path::Path> {
        self.location.local_root()
    }

    pub fn ssh_config(&self) -> Option<&SshWorkspaceConfig> {
        self.location.ssh()
    }
    /// Final name shown in the side panel / window title. Returns user-provided
    /// [`Workspace::custom_title`] when present; otherwise the automatically
    /// determined [`Workspace::name`].
    pub fn display_title(&self) -> &str {
        self.custom_title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    /// Clone workspace metadata for UI rendering without copying persisted
    /// terminal history. Agent/status, cwd, titles, git metadata, and the pane
    /// shape are preserved; only replay-only scrollback is omitted.
    pub fn clone_without_scrollback(&self) -> Self {
        Self {
            id: self.id,
            name: self.name.clone(),
            custom_title: self.custom_title.clone(),
            location: self.location.clone(),
            git: self.git.clone(),
            listening_ports: self.listening_ports.clone(),
            surfaces: self
                .surfaces
                .iter()
                .map(|surface| Surface {
                    id: surface.id,
                    kind: surface.kind.clone(),
                    title: surface.title.clone(),
                    root_pane: surface.root_pane.clone_without_scrollback(),
                })
                .collect(),
            color: self.color.clone(),
        }
    }

    pub fn agent_status_rollup(&self) -> Option<AgentStatus> {
        rollup_agent_statuses(
            self.surfaces
                .iter()
                .filter_map(|surface| surface.root_pane.agent_status_rollup()),
        )
    }

    pub fn agent_attention_rollup(&self) -> Option<AgentStatus> {
        rollup_agent_statuses(
            self.surfaces
                .iter()
                .filter_map(|surface| surface.root_pane.agent_attention_rollup()),
        )
    }

    pub fn collect_agent_blocks(&self, mru: &[PaneId]) -> Vec<WorkspaceAgentBlock> {
        let mut blocks = Vec::new();
        for surface in &self.surfaces {
            surface.root_pane.collect_agent_blocks(&mut blocks);
        }
        blocks.sort_by(|a, b| {
            let a_mru = mru
                .iter()
                .position(|pane| *pane == a.pane)
                .unwrap_or(usize::MAX);
            let b_mru = mru
                .iter()
                .position(|pane| *pane == b.pane)
                .unwrap_or(usize::MAX);
            b.status
                .rollup_rank()
                .cmp(&a.status.rollup_rank())
                .then_with(|| a_mru.cmp(&b_mru))
                .then_with(|| a.agent_name.cmp(&b.agent_name))
                .then_with(|| a.surface.to_string().cmp(&b.surface.to_string()))
        });
        blocks
    }

    pub fn collect_agent_bar_items(&self) -> Vec<AgentBarItem> {
        let mut items = Vec::new();
        let color = self.color.as_deref();
        for surface in &self.surfaces {
            surface
                .root_pane
                .collect_agent_bar_items(self.id, color, &mut items);
        }
        items
    }
}

pub fn rollup_agent_statuses(
    statuses: impl IntoIterator<Item = AgentStatus>,
) -> Option<AgentStatus> {
    statuses
        .into_iter()
        .max_by_key(|status| status.rollup_rank())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitInfo {
    pub branch: String,
    pub remote_url: Option<String>,
    pub linked_pr: Option<LinkedPr>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkedPr {
    pub number: u64,
    pub state: PrState,
    pub url: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Closed,
    Merged,
    Draft,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Surface {
    pub id: SurfaceId,
    pub kind: SurfaceKind,
    pub title: String,
    pub root_pane: Pane,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EditorSessionState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_files: Vec<EditorFileState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom_percent: Option<u16>,
}

impl EditorSessionState {
    fn tab_title(&self) -> String {
        self.active_file
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Editor".into())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditorFileState {
    pub path: PathBuf,
    #[serde(default)]
    pub cursor_line: u32,
    #[serde(default)]
    pub cursor_column: u32,
    #[serde(default)]
    pub scroll_top: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SurfaceKind {
    SshTerminal {
        cwd: Option<String>,
        tmux_session: Option<String>,
    },
    Terminal {
        shell: Option<String>,
        cwd: Option<PathBuf>,
    },
    Browser {
        initial_url: Option<String>,
    },
    Chat {
        agent: String,
        cwd: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history_id: Option<SurfaceId>,
    },
    Editor {
        workspace_root: PathBuf,
        #[serde(default)]
        session: EditorSessionState,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalScrollbackFormat {
    PlainText,
    VteHtml,
}

/// Persisted terminal history. Older state files stored scrollback directly as
/// a JSON string; the untagged plain-text variant keeps those files readable.
/// New styled snapshots carry their format explicitly so restore never feeds
/// HTML markup to VTE as literal terminal text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TerminalScrollback {
    PlainText(Arc<str>),
    Formatted {
        format: TerminalScrollbackFormat,
        content: Arc<str>,
    },
}

impl TerminalScrollback {
    pub fn plain_text(text: impl Into<Arc<str>>) -> Self {
        Self::PlainText(text.into())
    }

    pub fn vte_html(html: impl Into<Arc<str>>) -> Self {
        Self::Formatted {
            format: TerminalScrollbackFormat::VteHtml,
            content: html.into(),
        }
    }

    pub fn format(&self) -> TerminalScrollbackFormat {
        match self {
            Self::PlainText(_) => TerminalScrollbackFormat::PlainText,
            Self::Formatted { format, .. } => *format,
        }
    }

    pub fn content(&self) -> &str {
        self.content_arc().as_ref()
    }

    pub fn content_arc(&self) -> &Arc<str> {
        match self {
            Self::PlainText(content) | Self::Formatted { content, .. } => content,
        }
    }

    pub fn into_bounded(self) -> Option<Self> {
        match self.format() {
            TerminalScrollbackFormat::PlainText => {
                let bounded = bound_terminal_scrollback(self.content());
                (!bounded.is_empty()).then(|| Self::plain_text(Arc::<str>::from(bounded)))
            }
            TerminalScrollbackFormat::VteHtml => bound_vte_html_scrollback(self.content())
                .map(|html| Self::vte_html(Arc::<str>::from(html))),
        }
    }
}

impl From<String> for TerminalScrollback {
    fn from(text: String) -> Self {
        Self::plain_text(Arc::<str>::from(text))
    }
}

impl From<&str> for TerminalScrollback {
    fn from(text: &str) -> Self {
        Self::plain_text(Arc::<str>::from(text))
    }
}

/// A tab inside a leaf pane. cmux calls these surfaces: each pane can
/// host multiple terminal/browser/editor surfaces, with exactly one active at
/// a time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaneSurface {
    pub id: SurfaceId,
    pub title: String,
    /// False while flowmux owns the title from cwd changes. Set true
    /// once the user explicitly renames the tab.
    #[serde(default)]
    pub title_locked: bool,
    pub kind: SurfaceKind,
    /// Reconnect to this Host execution; never recreate it from saved state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_binding: Option<AgentViewBinding>,
    /// The Host execution running this ordinary terminal's shell. Unlike
    /// `agent_binding`, a missing execution is replaced by a new shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_binding: Option<AgentViewBinding>,
    /// Best-effort terminal history replayed on the next launch. Legacy state
    /// is plain text; new VTE snapshots preserve display attributes as HTML.
    /// Bounded by [`TERMINAL_SCROLLBACK_MAX_BYTES`] before it reaches state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollback: Option<TerminalScrollback>,
    /// Live agent presence from hooks, process monitoring, or screen signals.
    /// Never persisted; a restored tab starts without agent presence.
    #[serde(skip)]
    pub agent: Option<AgentPresence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentViewBinding {
    pub instance: AgentInstanceId,
    pub epoch: Uuid,
}

/// A pane is either a leaf (rendered content) or a binary split. This
/// matches the recursive split model used by tmux, Ghostty, and cmux.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Pane {
    Leaf {
        id: PaneId,
        content: PaneContent,
    },
    Split {
        id: PaneId,
        direction: SplitDirection,
        /// Ratio of the first child's size to the parent. 0.0 < ratio < 1.0.
        ratio: f32,
        first: Box<Pane>,
        second: Box<Pane>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

impl SplitDirection {
    pub fn clamp_ratio(self, ratio: f32) -> f32 {
        // Left/right splits use the pane's measured minimum width, independent of screen size.
        let edge = match self {
            Self::Vertical => f32::EPSILON,
            Self::Horizontal => 0.05,
        };
        ratio.clamp(edge, 1.0 - edge)
    }
}

/// How `flowmux browser open` placed its browser surface relative to the
/// requesting pane.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlacementStrategy {
    /// A browser leaf already existed on the source pane's right side;
    /// the new URL was added to that pane as another surface tab.
    ReuseRightSibling,
    /// No suitable existing browser leaf — the source pane was split
    /// vertically and a fresh browser pane was put in the right sibling.
    SplitRight,
}

impl Pane {
    fn clone_without_scrollback(&self) -> Self {
        match self {
            Self::Leaf { id, content } => Self::Leaf {
                id: *id,
                content: content.clone_without_scrollback(),
            },
            Self::Split {
                id,
                direction,
                ratio,
                first,
                second,
            } => Self::Split {
                id: *id,
                direction: *direction,
                ratio: *ratio,
                first: Box::new(first.clone_without_scrollback()),
                second: Box::new(second.clone_without_scrollback()),
            },
        }
    }

    /// Find the leaf with `target` and replace it with a new split that
    /// keeps the original leaf as `first` and adds a fresh sibling as
    /// `second`. Returns the new sibling's [`PaneId`] on success, or
    /// `None` if `target` was not found.
    pub fn split_leaf(
        &mut self,
        target: PaneId,
        direction: SplitDirection,
        ratio: f32,
        new_content: PaneContent,
    ) -> Option<PaneId> {
        // Pass new_content by reference until we reach the matching leaf,
        // then take ownership for the single placement. Saves a chain of
        // PaneContent::clone calls (each carrying owned tab Vec<PaneSurface>)
        // on the way down.
        let mut new_content = Some(new_content);
        split_leaf_descend(self, target, direction, ratio, &mut new_content)
    }

    /// Walk every leaf id in DFS order.
    pub fn for_each_leaf<F: FnMut(PaneId)>(&self, mut f: F) {
        fn rec<F: FnMut(PaneId)>(p: &Pane, f: &mut F) {
            match p {
                Pane::Leaf { id, .. } => f(*id),
                Pane::Split { first, second, .. } => {
                    rec(first, f);
                    rec(second, f);
                }
            }
        }
        rec(self, &mut f);
    }

    /// Normalize legacy leaf content into pane-local surface tabs.
    pub fn normalize_leaf_tabs(&mut self, fallback_cwd: Option<PathBuf>) -> bool {
        match self {
            Pane::Leaf { content, .. } => content.normalize_to_tabs(fallback_cwd),
            Pane::Split { first, second, .. } => {
                first.normalize_leaf_tabs(fallback_cwd.clone())
                    | second.normalize_leaf_tabs(fallback_cwd)
            }
        }
    }

    pub fn add_surface_to_leaf(
        &mut self,
        target: PaneId,
        surface: PaneSurface,
    ) -> Option<SurfaceId> {
        // PaneSurface contains owned strings (title, kind data); cloning
        // it on every Split node along the path is the expensive part —
        // moving once via Option::take avoids that.
        let mut surface = Some(surface);
        add_surface_to_leaf_descend(self, target, &mut surface)
    }

    pub fn set_active_surface(&mut self, target: PaneId, surface_id: SurfaceId) -> bool {
        match self {
            Pane::Leaf { id, content } if *id == target => match content {
                PaneContent::Tabs { active, surfaces } => {
                    if surfaces.iter().any(|surface| surface.id == surface_id) {
                        *active = surface_id;
                        true
                    } else {
                        false
                    }
                }
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => false,
            },
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.set_active_surface(target, surface_id)
                    || second.set_active_surface(target, surface_id)
            }
        }
    }

    pub fn is_active_surface(&self, surface_id: SurfaceId) -> bool {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { active, .. },
                ..
            } => *active == surface_id,
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.is_active_surface(surface_id) || second.is_active_surface(surface_id)
            }
        }
    }

    pub fn surface_title(&self, target: PaneId, surface_id: SurfaceId) -> Option<&str> {
        match self {
            Pane::Leaf { id, content } if *id == target => match content {
                PaneContent::Tabs { surfaces, .. } => surfaces
                    .iter()
                    .find(|surface| surface.id == surface_id)
                    .map(|surface| surface.title.as_str()),
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
            },
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .surface_title(target, surface_id)
                .or_else(|| second.surface_title(target, surface_id)),
        }
    }

    /// Pick a local cwd for a new terminal beside `target`. See
    /// [`PaneContent::cwd_for_new_terminal`] for active-tab and fallback rules.
    pub fn terminal_surface_cwd(&self, target: PaneId) -> Option<PathBuf> {
        match self {
            Pane::Leaf { id, content } if *id == target => content.cwd_for_new_terminal(),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .terminal_surface_cwd(target)
                .or_else(|| second.terminal_surface_cwd(target)),
        }
    }

    pub fn rename_surface(&mut self, target: PaneId, surface_id: SurfaceId, title: String) -> bool {
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        surface.title = title;
        surface.title_locked = true;
        true
    }

    pub fn switch_chat_agent(
        &mut self,
        target: PaneId,
        id: SurfaceId,
        from: &str,
        to: &str,
    ) -> bool {
        let Some(surface) = self.find_surface_mut(target, id) else {
            return false;
        };
        let SurfaceKind::Chat { agent, .. } = &mut surface.kind else {
            return false;
        };
        if agent != from || !matches!((from, to), ("claude", "codex") | ("codex", "claude")) {
            return false;
        }
        *agent = to.into();
        if !surface.title_locked {
            self.reset_surface_title(target, id);
        }
        true
    }

    pub fn reset_surface_title(&mut self, target: PaneId, surface_id: SurfaceId) -> bool {
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        surface.title_locked = false;
        surface.title = match &surface.kind {
            SurfaceKind::Terminal { cwd, .. } => terminal_tab_title_for_cwd(cwd.as_deref()),
            SurfaceKind::SshTerminal { .. } => "SSH".into(),
            SurfaceKind::Browser { .. } => "Browser".into(),
            SurfaceKind::Chat { agent, .. } => format!("{agent} Chat"),
            SurfaceKind::Editor { session, .. } => session.tab_title(),
        };
        true
    }

    /// Record which Host execution runs this terminal's shell. Returns true on a change.
    pub fn set_surface_shell_binding(
        &mut self,
        surface_id: SurfaceId,
        binding: Option<AgentViewBinding>,
    ) -> bool {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter_mut()
                .find(|surface| {
                    surface.id == surface_id && matches!(surface.kind, SurfaceKind::Terminal { .. })
                })
                .is_some_and(|surface| {
                    std::mem::replace(&mut surface.shell_binding, binding) != binding
                }),
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.set_surface_shell_binding(surface_id, binding)
                    || second.set_surface_shell_binding(surface_id, binding)
            }
        }
    }

    /// Turn a managed Agent tab into an ordinary terminal tab. Returns true
    /// when the tab was bound.
    pub fn clear_surface_agent_binding(&mut self, target: PaneId, surface_id: SurfaceId) -> bool {
        self.find_surface_mut(target, surface_id)
            .is_some_and(|surface| surface.agent_binding.take().is_some())
    }

    /// Set (or clear, with `None`) the live AI-agent presence on the tab
    /// surface identified by `surface_id`, wherever it sits in this pane
    /// tree. Returns true when a matching surface was found. Runtime-only
    /// state — callers must not schedule persistence for this change.
    pub fn set_surface_agent(
        &mut self,
        surface_id: SurfaceId,
        agent: Option<AgentPresence>,
    ) -> bool {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => {
                if let Some(surface) = surfaces.iter_mut().find(|s| s.id == surface_id) {
                    surface.agent = agent;
                    true
                } else {
                    false
                }
            }
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.set_surface_agent(surface_id, agent.clone())
                    || second.set_surface_agent(surface_id, agent)
            }
        }
    }

    /// Merge a live agent report into the matching tab surface. `surface_visible`
    /// is true only when the app window, containing pane, and surface are focused.
    pub fn report_surface_agent(
        &mut self,
        surface_id: SurfaceId,
        report: AgentStatusReport,
        surface_visible: bool,
    ) -> Option<bool> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { active, surfaces },
                ..
            } => {
                let visible = surface_visible && *active == surface_id;
                let surface = surfaces.iter_mut().find(|s| s.id == surface_id)?;
                match surface.agent.as_mut() {
                    Some(agent) => Some(agent.apply_report(report, visible)),
                    None => {
                        surface.agent = AgentPresence::from_report(report, visible);
                        Some(surface.agent.is_some())
                    }
                }
            }
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .report_surface_agent(surface_id, report.clone(), surface_visible)
                .or_else(|| second.report_surface_agent(surface_id, report, surface_visible)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn report_surface_agent_signal(
        &mut self,
        surface_id: SurfaceId,
        status: AgentStatus,
        source: &'static str,
        agent_name: Option<&str>,
        status_text: Option<&str>,
        turn_outcome: Option<AgentTurnOutcome>,
        surface_visible: bool,
    ) -> Option<bool> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { active, surfaces },
                ..
            } => {
                let visible = surface_visible && *active == surface_id;
                let surface = surfaces.iter_mut().find(|s| s.id == surface_id)?;
                let title_agent_name = detect_agent_name_from_surface_title(&surface.title);
                let incoming_name = title_agent_name.or(agent_name).map(str::to_string);
                let existing_agent = surface.agent.as_ref();
                let incoming_is_different_agent = incoming_name
                    .as_deref()
                    .is_some_and(|name| existing_agent.is_some_and(|agent| agent.name != name));
                let screen_conflicts_with_authoritative_agent = source == "flowmux:screen"
                    && incoming_is_different_agent
                    && existing_agent.is_some_and(|agent| {
                        matches!(
                            agent.source.as_deref(),
                            Some("flowmux:hook") | Some(AGENT_SOURCE_PROC)
                        )
                    });
                if screen_conflicts_with_authoritative_agent {
                    // The identity heuristic and process/hook truth disagree,
                    // so this screen status belongs to an ambiguous frame. Do
                    // not turn stale text from another agent into a false Done
                    // or Blocked state that screen-idle settlement cannot undo.
                    return Some(false);
                }
                // Providers can leave a working OSC title while their completion hook exits.
                if source == "flowmux:screen"
                    && status == AgentStatus::Working
                    && status_text.is_none()
                    && existing_agent.is_some_and(|agent| {
                        agent.source.as_deref() == Some("flowmux:hook")
                            && agent.status == AgentStatus::Idle
                            && agent.turn_outcome.is_some()
                    })
                {
                    return Some(false);
                }
                let explicit_screen_idle = source == "flowmux:screen"
                    && status == AgentStatus::Idle
                    && status_text.is_some();
                if source == "flowmux:screen"
                    && status == AgentStatus::Idle
                    && !explicit_screen_idle
                    && !incoming_is_different_agent
                    && surface.agent.as_ref().is_some_and(|agent| {
                        agent.source.as_deref() == Some("flowmux:hook")
                            && matches!(agent.status, AgentStatus::Working | AgentStatus::Blocked)
                            && agent.screen_working_base.is_none()
                    })
                {
                    return Some(false);
                }
                if source == "flowmux:screen"
                    && !explicit_screen_idle
                    && !incoming_is_different_agent
                    && surface.agent.as_ref().is_some_and(|agent| {
                        agent.name == "claude"
                            && agent.source.as_deref() == Some("flowmux:hook")
                            && agent.screen_working_base.is_none()
                            && (status_text.is_none()
                                || (agent.status != status && status != AgentStatus::Blocked))
                    })
                {
                    return Some(false);
                }
                if source == "flowmux:screen"
                    && incoming_name.is_none()
                    && surface
                        .agent
                        .as_ref()
                        .is_some_and(|agent| agent.source.as_deref() == Some("flowmux:screen"))
                {
                    surface.agent = None;
                    return Some(true);
                }

                let screen_base = if source == "flowmux:screen"
                    && status == AgentStatus::Idle
                    && !explicit_screen_idle
                    && !incoming_is_different_agent
                {
                    surface
                        .agent
                        .as_ref()
                        .and_then(|agent| agent.screen_working_base.clone())
                } else {
                    None
                };
                let status = screen_base
                    .as_ref()
                    .map(|base| base.status)
                    .unwrap_or(status);
                let name = incoming_name
                    .or_else(|| surface.agent.as_ref().map(|agent| agent.name.clone()))?;
                let same_status = surface
                    .agent
                    .as_ref()
                    .filter(|agent| agent.status == status);
                let report = AgentStatusReport {
                    turn_outcome,
                    name,
                    status: Some(status),
                    activity: Some(status.to_activity()),
                    source: Some(source.into()),
                    message: same_status.and_then(|agent| agent.message.clone()),
                    custom_status: status_text
                        .map(str::to_string)
                        .or_else(|| same_status.and_then(|agent| agent.custom_status.clone())),
                    ..Default::default()
                };
                match surface.agent.as_mut() {
                    Some(agent) => {
                        let before = agent.clone();
                        let accepted = agent.apply_report(report, visible);
                        if accepted && source == "flowmux:screen" {
                            let codex_screen_fallback = agent.name == "codex"
                                && agent.source.as_deref() == Some("flowmux:hook")
                                && before.status == AgentStatus::Working
                                && agent.screen_working_base.is_none();
                            if agent.source.as_deref() == Some("flowmux:screen") {
                                agent.screen_working_base = None;
                            } else if agent.status == AgentStatus::Working
                                && (before.status != AgentStatus::Working || codex_screen_fallback)
                            {
                                // Codex Stop hooks can be absent or blocked. Once its live
                                // spinner is observed, the next prompt is completion truth.
                                let base_status = if codex_screen_fallback {
                                    AgentStatus::Idle
                                } else {
                                    before.status
                                };
                                agent.screen_working_base.get_or_insert(ScreenWorkingBase {
                                    status: base_status,
                                    seen: before.seen,
                                    evidence: before.status_evidence,
                                    pending_waits: before.pending_waits.clone(),
                                    turn_outcome: before.turn_outcome,
                                });
                            } else if agent.status != AgentStatus::Working
                                && before.status == AgentStatus::Working
                            {
                                if let Some(base) = screen_base {
                                    agent.status_evidence = base.restored_evidence();
                                    agent.turn_outcome = base.restored_outcome();
                                    agent.pending_waits = base.pending_waits;
                                    if base.status == AgentStatus::Blocked {
                                        agent.seen = base.seen || visible;
                                    }
                                } else if agent.status == AgentStatus::Blocked {
                                    if let Some(base) = before
                                        .screen_working_base
                                        .as_ref()
                                        .filter(|base| base.status == AgentStatus::Blocked)
                                    {
                                        agent.pending_waits = base.pending_waits.clone();
                                        agent.turn_outcome = base.restored_outcome();
                                    }
                                }
                                agent.screen_working_base = None;
                            }
                        }
                        Some(accepted && *agent != before)
                    }
                    None => {
                        surface.agent = AgentPresence::from_report(report, visible);
                        Some(surface.agent.is_some())
                    }
                }
            }
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .report_surface_agent_signal(
                    surface_id,
                    status,
                    source,
                    agent_name,
                    status_text,
                    turn_outcome,
                    surface_visible,
                )
                .or_else(|| {
                    second.report_surface_agent_signal(
                        surface_id,
                        status,
                        source,
                        agent_name,
                        status_text,
                        turn_outcome,
                        surface_visible,
                    )
                }),
        }
    }

    pub fn clear_surface_agent_from_source(
        &mut self,
        surface_id: SurfaceId,
        source: &str,
    ) -> Option<bool> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => {
                let surface = surfaces.iter_mut().find(|s| s.id == surface_id)?;
                let should_clear = surface
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.source.as_deref() == Some(source));
                if should_clear {
                    surface.agent = None;
                    Some(true)
                } else {
                    Some(false)
                }
            }
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .clear_surface_agent_from_source(surface_id, source)
                .or_else(|| second.clear_surface_agent_from_source(surface_id, source)),
        }
    }

    /// Reconcile a surface's agent presence against process-tree truth.
    /// `detected` is the canonical agent name found running in the pane's
    /// process subtree, or `None` when no agent process is present. This is the
    /// authoritative *existence* signal: it creates an idle, process-owned
    /// presence the moment an agent process appears (independent of TUI text,
    /// OSC title, or hooks) and drops PID-less proc/hook presence when the
    /// process exits back to a plain shell. PID-backed hook presence remains
    /// owned by the liveness sweep, and screen-owned presence by the screen
    /// scan — process truth is blind to agents behind a container / ssh
    /// boundary, so it never removes what it did not observe.
    /// Returns `Some(true)` when the presence changed, `Some(false)` when
    /// unchanged, `None` when the surface is not in this pane tree.
    pub fn reconcile_process_agent(
        &mut self,
        surface_id: SurfaceId,
        detected: Option<&str>,
    ) -> Option<bool> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => {
                let surface = surfaces.iter_mut().find(|s| s.id == surface_id)?;
                let changed = reconcile_surface_process_agent(&mut surface.agent, detected);
                if changed && surface.agent.is_none() {
                    normalize_unlocked_terminal_title(surface);
                }
                Some(changed)
            }
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .reconcile_process_agent(surface_id, detected)
                .or_else(|| second.reconcile_process_agent(surface_id, detected)),
        }
    }

    /// Screen scan saw the surface but detected no active status. Clear a
    /// screen-owned presence (screen is the sole owner of what it created), but
    /// for a process-owned presence only settle it back to Idle — the agent is
    /// still running, it simply finished its turn. A stronger owner is restored
    /// only when the disappearing Working status was screen-derived;
    /// native lifecycle status remains authoritative.
    pub fn settle_screen_idle(
        &mut self,
        surface_id: SurfaceId,
        surface_visible: bool,
    ) -> Option<bool> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => {
                let surface = surfaces.iter_mut().find(|s| s.id == surface_id)?;
                let Some(agent) = surface.agent.as_mut() else {
                    return Some(false);
                };
                match agent.source.as_deref() {
                    Some("flowmux:screen") => {
                        surface.agent = None;
                        Some(true)
                    }
                    source => {
                        let screen_base = agent.screen_working_base.take();
                        let next = screen_base.as_ref().map(|base| base.status).or_else(|| {
                            (source == Some(AGENT_SOURCE_PROC) && agent.status != AgentStatus::Idle)
                                .then_some(AgentStatus::Idle)
                        });
                        let Some(next) = next else {
                            return Some(false);
                        };
                        let prev = agent.status;
                        agent.status = next;
                        agent.activity = next.to_activity();
                        agent.status_evidence = screen_base.as_ref().map_or_else(
                            || Some(AgentStatusEvidence::new(AgentEvidenceSource::Screen)),
                            |base| base.restored_evidence(),
                        );
                        agent.turn_outcome = screen_base
                            .as_ref()
                            .and_then(ScreenWorkingBase::restored_outcome);
                        agent.pending_waits = screen_base
                            .as_ref()
                            .map(|base| base.pending_waits.clone())
                            .unwrap_or_default();
                        agent.message = None;
                        agent.custom_status = None;
                        if next == AgentStatus::Blocked {
                            agent.seen =
                                screen_base.is_none_or(|base| base.seen) || surface_visible;
                        } else if AgentStatus::should_mark_unseen_on_idle(prev, next) {
                            agent.seen = surface_visible;
                        } else if surface_visible {
                            agent.seen = true;
                        }
                        Some(true)
                    }
                }
            }
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .settle_screen_idle(surface_id, surface_visible)
                .or_else(|| second.settle_screen_idle(surface_id, surface_visible)),
        }
    }

    /// Mark the matching surface as seen. Used when a user activates a tab that
    /// was showing the derived `done` status.
    pub fn mark_surface_agent_seen(&mut self, surface_id: SurfaceId) -> bool {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter_mut()
                .find(|surface| surface.id == surface_id)
                .and_then(|surface| surface.agent.as_mut())
                .map(AgentPresence::mark_seen)
                .unwrap_or(false),
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.mark_surface_agent_seen(surface_id)
                    || second.mark_surface_agent_seen(surface_id)
            }
        }
    }

    /// Mark every agent in this pane tree as acknowledged. Workspace activation
    /// is the user's workspace-wide acknowledgement gesture, including agents
    /// living in inactive tabs.
    pub fn mark_all_agents_seen(&mut self) -> bool {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter_mut()
                .filter_map(|surface| surface.agent.as_mut())
                .fold(false, |changed, agent| agent.mark_seen() | changed),
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.mark_all_agents_seen() | second.mark_all_agents_seen()
            }
        }
    }

    pub fn agent_status_rollup(&self) -> Option<AgentStatus> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter()
                .filter_map(|surface| surface.agent.as_ref().map(AgentPresence::public_status))
                .max_by_key(|status| status.rollup_rank()),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => rollup_agent_statuses(
                first
                    .agent_status_rollup()
                    .into_iter()
                    .chain(second.agent_status_rollup()),
            ),
        }
    }

    pub fn agent_attention_rollup(&self) -> Option<AgentStatus> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => rollup_agent_statuses(surfaces.iter().filter_map(|surface| {
                let agent = surface.agent.as_ref()?;
                match agent.attention() {
                    AgentAttention::InputRequired | AgentAttention::FailureReview => {
                        Some(AgentStatus::Blocked)
                    }
                    AgentAttention::ResultReview => Some(AgentStatus::Done),
                    AgentAttention::Unconfirmed
                        if agent.public_status() == AgentStatus::Blocked =>
                    {
                        Some(AgentStatus::Blocked)
                    }
                    _ => None,
                }
            })),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => rollup_agent_statuses(
                first
                    .agent_attention_rollup()
                    .into_iter()
                    .chain(second.agent_attention_rollup()),
            ),
        }
    }

    /// Append `(surface_id, presence)` for every tab surface in this tree
    /// that currently carries an agent presence. Used by the daemon's
    /// PID liveness sweep.
    pub fn collect_agent_presences(&self, out: &mut Vec<(SurfaceId, AgentPresence)>) {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => {
                for surface in surfaces {
                    if let Some(agent) = &surface.agent {
                        out.push((surface.id, agent.clone()));
                    }
                }
            }
            Pane::Leaf { .. } => {}
            Pane::Split { first, second, .. } => {
                first.collect_agent_presences(out);
                second.collect_agent_presences(out);
            }
        }
    }

    pub fn collect_agent_blocks(&self, out: &mut Vec<WorkspaceAgentBlock>) {
        match self {
            Pane::Leaf {
                id,
                content: PaneContent::Tabs { surfaces, .. },
            } => {
                for surface in surfaces {
                    let Some(agent) = &surface.agent else {
                        continue;
                    };
                    let agent = agent.display_presence();
                    let status = agent.public_status();
                    let cwd = match &surface.kind {
                        SurfaceKind::SshTerminal { cwd, .. } => cwd.clone(),
                        SurfaceKind::Terminal { cwd: Some(cwd), .. }
                        | SurfaceKind::Chat { cwd, .. } => Some(cwd.display().to_string()),
                        SurfaceKind::Terminal { cwd: None, .. }
                        | SurfaceKind::Browser { .. }
                        | SurfaceKind::Editor { .. } => None,
                    };
                    out.push(WorkspaceAgentBlock {
                        pane: *id,
                        surface: surface.id,
                        agent_name: agent.name.clone(),
                        attention: agent.attention(),
                        status,
                        seen: agent.seen,
                        status_text: agent.status_text().map(str::to_string),
                        cwd,
                    });
                }
            }
            Pane::Leaf { .. } => {}
            Pane::Split { first, second, .. } => {
                first.collect_agent_blocks(out);
                second.collect_agent_blocks(out);
            }
        }
    }

    pub fn agent_presence_for_surface(&self, surface_id: SurfaceId) -> Option<AgentPresence> {
        match self {
            Pane::Leaf {
                content: PaneContent::Tabs { surfaces, .. },
                ..
            } => surfaces
                .iter()
                .find(|surface| surface.id == surface_id)
                .and_then(|surface| surface.agent.clone()),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .agent_presence_for_surface(surface_id)
                .or_else(|| second.agent_presence_for_surface(surface_id)),
        }
    }

    pub fn collect_agent_bar_items(
        &self,
        workspace: WorkspaceId,
        workspace_color: Option<&str>,
        out: &mut Vec<AgentBarItem>,
    ) {
        match self {
            Pane::Leaf {
                id,
                content: PaneContent::Tabs { surfaces, .. },
            } => {
                for surface in surfaces {
                    let Some(agent) = &surface.agent else {
                        continue;
                    };
                    if let Some(item) = AgentBarItem::from_presence(
                        workspace,
                        *id,
                        surface.id,
                        &surface.title,
                        agent,
                        workspace_color,
                    ) {
                        out.push(item);
                    }
                }
            }
            Pane::Leaf { .. } => {}
            Pane::Split { first, second, .. } => {
                first.collect_agent_bar_items(workspace, workspace_color, out);
                second.collect_agent_bar_items(workspace, workspace_color, out);
            }
        }
    }

    /// Update a browser surface's stored URL. Called on webview navigation so
    /// the next launch can restore the same page. Applies only to matching
    /// browser surfaces. Returns false when the URL is unchanged so callers can
    /// skip dirty marking.
    pub fn set_surface_browser_url(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        new_url: String,
    ) -> bool {
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        let SurfaceKind::Browser { initial_url } = &mut surface.kind else {
            return false;
        };
        if initial_url.as_deref() == Some(new_url.as_str()) {
            return false;
        }
        *initial_url = Some(new_url);
        true
    }

    pub fn set_surface_editor_session(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        new_session: EditorSessionState,
    ) -> bool {
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        let SurfaceKind::Editor { session, .. } = &mut surface.kind else {
            return false;
        };
        let mut changed = *session != new_session;
        if changed {
            *session = new_session;
        }
        if !surface.title_locked {
            let title = session.tab_title();
            if surface.title != title {
                surface.title = title;
                changed = true;
            }
        }
        changed
    }

    /// Auto-rename a surface from an external title signal. User-locked titles,
    /// empty or identical titles are ignored. Local shell cwd echoes restore
    /// the folder name after a program exits without changing directory.
    pub fn set_surface_title_auto(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        new_title: String,
    ) -> bool {
        if new_title.trim().is_empty() {
            return false;
        }
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        if surface.title_locked || surface.agent_binding.is_some() {
            return false;
        }
        // The `$HOME` lookup runs only after the surface is found and only for a
        // Terminal with cwd set, so calls that miss the leaf pay no env access.
        if let SurfaceKind::Terminal { cwd: Some(cwd), .. } = &surface.kind {
            // ConPTY reports the full executable path as PowerShell's initial
            // title. Keep the folder visible, including on return from a tool.
            #[cfg(windows)]
            {
                let path = Path::new(new_title.trim().trim_matches('"'));
                if path.is_absolute()
                    && path.file_name().is_some_and(|name| {
                        name.eq_ignore_ascii_case("pwsh.exe")
                            || name.eq_ignore_ascii_case("powershell.exe")
                    })
                {
                    return normalize_unlocked_terminal_title(surface);
                }
            }
            let home = std::env::var_os("HOME").map(PathBuf::from);
            if title_is_shell_cwd_echo(&new_title, cwd, home.as_deref()) {
                return normalize_unlocked_terminal_title(surface);
            }
        }
        if surface.title == new_title {
            return false;
        }
        surface.title = new_title;
        true
    }

    pub fn set_surface_cwd(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        new_cwd: PathBuf,
    ) -> bool {
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        if surface.agent_binding.is_some() {
            return false;
        }
        let SurfaceKind::Terminal { cwd, .. } = &mut surface.kind else {
            return false;
        };
        if cwd.as_ref() == Some(&new_cwd) {
            return false;
        }
        *cwd = Some(new_cwd);
        if !surface.title_locked {
            let next_title = terminal_tab_title_for_cwd(cwd.as_deref());
            if surface.title != next_title {
                surface.title = next_title;
            }
        }
        true
    }

    /// Store bounded terminal history for a tab. Browser tabs reject the
    /// update, and identical snapshots are no-ops so periodic capture does not
    /// cause needless state writes.
    pub fn set_surface_scrollback(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        text: String,
    ) -> bool {
        self.set_surface_scrollback_snapshot(target, surface_id, text.into())
    }

    /// Store a bounded plain-text or styled terminal snapshot for a tab.
    pub fn set_surface_scrollback_snapshot(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        snapshot: TerminalScrollback,
    ) -> bool {
        let Some(surface) = self.find_surface_mut(target, surface_id) else {
            return false;
        };
        if surface.agent_binding.is_some() {
            return false;
        }
        if !matches!(
            surface.kind,
            SurfaceKind::Terminal { .. } | SurfaceKind::SshTerminal { .. }
        ) {
            return false;
        }
        let next = snapshot.into_bounded();
        if surface.scrollback == next {
            return false;
        }
        surface.scrollback = next;
        true
    }

    /// Move `surface_id` within its pane to `target_index`, clamped to the last
    /// index. Preserve the active surface; missing or unchanged positions return
    /// `false` so callers can skip state and widget updates.
    pub fn reorder_surface_in_leaf(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
        target_index: usize,
    ) -> bool {
        match self {
            Pane::Leaf { id, content } if *id == target => match content {
                PaneContent::Tabs { surfaces, .. } => {
                    let Some(current) = surfaces.iter().position(|s| s.id == surface_id) else {
                        return false;
                    };
                    let len = surfaces.len();
                    if len == 0 {
                        return false;
                    }
                    let new_index = target_index.min(len - 1);
                    if current == new_index {
                        return false;
                    }
                    let removed = surfaces.remove(current);
                    surfaces.insert(new_index, removed);
                    true
                }
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => false,
            },
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.reorder_surface_in_leaf(target, surface_id, target_index)
                    || second.reorder_surface_in_leaf(target, surface_id, target_index)
            }
        }
    }

    pub fn close_surface_in_leaf(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
    ) -> CloseSurfaceOutcome {
        match self.take_surface_from_leaf(target, surface_id) {
            Some((_, true)) => CloseSurfaceOutcome::LastSurfaceRemoved,
            Some((_, false)) => CloseSurfaceOutcome::SurfaceRemoved,
            None => CloseSurfaceOutcome::NotFound,
        }
    }

    /// Remove `surface_id` from leaf `target` and return the removed
    /// [`PaneSurface`] together with a flag that is `true` when the leaf has no
    /// tabs left afterwards. Shared by tab close and tab move, including the
    /// active-id fix-up; returning the surface preserves its state during moves.
    /// Returns `None` if the pane or surface is not found.
    pub fn take_surface_from_leaf(
        &mut self,
        target: PaneId,
        surface_id: SurfaceId,
    ) -> Option<(PaneSurface, bool)> {
        match self {
            Pane::Leaf { id, content } if *id == target => match content {
                PaneContent::Tabs { active, surfaces } => {
                    let idx = surfaces.iter().position(|s| s.id == surface_id)?;
                    let taken = surfaces.remove(idx);
                    let empty = surfaces.is_empty();
                    if !empty
                        && (*active == surface_id || !surfaces.iter().any(|s| s.id == *active))
                    {
                        *active = surfaces[idx.saturating_sub(1).min(surfaces.len() - 1)].id;
                    }
                    Some((taken, empty))
                }
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
            },
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .take_surface_from_leaf(target, surface_id)
                .or_else(|| second.take_surface_from_leaf(target, surface_id)),
        }
    }

    /// Insert `surface` into leaf `target` at `index` (clamped to the tab
    /// count) and make it the active tab. Returns the inserted [`SurfaceId`],
    /// or `None` if no matching tabs leaf exists. Companion to
    /// [`Self::take_surface_from_leaf`] for relocating a tab.
    pub fn insert_surface_into_leaf(
        &mut self,
        target: PaneId,
        surface: PaneSurface,
        index: usize,
    ) -> Option<SurfaceId> {
        self.insert_surface_into_leaf_inner(target, surface, index)
            .ok()
    }

    // The `Err` payload hands ownership of the not-yet-inserted surface back up
    // the recursion so it can be tried on the sibling subtree; boxing it keeps
    // the `Result` small.
    fn insert_surface_into_leaf_inner(
        &mut self,
        target: PaneId,
        surface: PaneSurface,
        index: usize,
    ) -> Result<SurfaceId, Box<PaneSurface>> {
        match self {
            Pane::Leaf { id, content } if *id == target => match content {
                PaneContent::Tabs { active, surfaces } => {
                    let sid = surface.id;
                    let at = index.min(surfaces.len());
                    surfaces.insert(at, surface);
                    *active = sid;
                    Ok(sid)
                }
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => {
                    Err(Box::new(surface))
                }
            },
            Pane::Leaf { .. } => Err(Box::new(surface)),
            Pane::Split { first, second, .. } => {
                match first.insert_surface_into_leaf_inner(target, surface, index) {
                    Ok(id) => Ok(id),
                    Err(surface) => second.insert_surface_into_leaf_inner(target, *surface, index),
                }
            }
        }
    }

    pub fn active_surface_id(&self, target: PaneId) -> Option<SurfaceId> {
        match self {
            Pane::Leaf { id, content } if *id == target => content.active_surface().map(|s| s.id),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .active_surface_id(target)
                .or_else(|| second.active_surface_id(target)),
        }
    }

    pub fn surface_count(&self, target: PaneId) -> Option<usize> {
        match self {
            Pane::Leaf { id, content } if *id == target => Some(content.surface_count()),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .surface_count(target)
                .or_else(|| second.surface_count(target)),
        }
    }

    /// Look up `(target_pane, target_surface)` and return a clone of the
    /// matching `PaneSurface`. Returns `None` if the pane or surface is
    /// not found.
    pub fn find_surface(&self, target_pane: PaneId, target: SurfaceId) -> Option<PaneSurface> {
        self.find_surface_ref(target_pane, target).cloned()
    }

    /// Borrow a matching surface without cloning its editor session or
    /// scrollback payload.
    pub fn find_surface_ref(&self, target_pane: PaneId, target: SurfaceId) -> Option<&PaneSurface> {
        match self {
            Pane::Leaf { id, content } if *id == target_pane => match content {
                PaneContent::Tabs { surfaces, .. } => surfaces.iter().find(|s| s.id == target),
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
            },
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .find_surface_ref(target_pane, target)
                .or_else(|| second.find_surface_ref(target_pane, target)),
        }
    }

    /// Borrow a tab for mutation, returning `None` if the pane or surface is absent.
    fn find_surface_mut(
        &mut self,
        target_pane: PaneId,
        target: SurfaceId,
    ) -> Option<&mut PaneSurface> {
        match self {
            Pane::Leaf {
                id,
                content: PaneContent::Tabs { surfaces, .. },
            } if *id == target_pane => surfaces.iter_mut().find(|s| s.id == target),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => {
                if let Some(found) = first.find_surface_mut(target_pane, target) {
                    return Some(found);
                }
                second.find_surface_mut(target_pane, target)
            }
        }
    }

    /// Return the `PaneId` of the Split node that directly owns `child`, whether
    /// a leaf or split. Recurses deeper when the adjacent split is not the owner.
    /// Returns `None` when `child` is the tree root or not in the tree.
    ///
    /// Used by the GTK side immediately after incremental split to find the
    /// newly created Split node through the new sibling.
    pub fn parent_split_id(&self, child: PaneId) -> Option<PaneId> {
        if let Pane::Split {
            id, first, second, ..
        } = self
        {
            let first_id = match first.as_ref() {
                Pane::Leaf { id, .. } => *id,
                Pane::Split { id, .. } => *id,
            };
            let second_id = match second.as_ref() {
                Pane::Leaf { id, .. } => *id,
                Pane::Split { id, .. } => *id,
            };
            if first_id == child || second_id == child {
                return Some(*id);
            }
            return first
                .parent_split_id(child)
                .or_else(|| second.parent_split_id(child));
        }
        None
    }

    /// Update the ratio for the Split node identified by `target`. Clamp to
    /// the direction's supported range and return `true` only for
    /// meaningful changes so callers can skip dirty marking.
    pub fn set_split_ratio(&mut self, target: PaneId, new_ratio: f32) -> bool {
        match self {
            Pane::Split {
                id,
                direction,
                ratio,
                first,
                second,
                ..
            } => {
                if *id == target {
                    let clamped = direction.clamp_ratio(new_ratio);
                    if (*ratio - clamped).abs() < f32::EPSILON {
                        return false;
                    }
                    *ratio = clamped;
                    return true;
                }
                first.set_split_ratio(target, new_ratio)
                    || second.set_split_ratio(target, new_ratio)
            }
            Pane::Leaf { .. } => false,
        }
    }

    /// Return a clone of the [`PaneContent`] for the leaf identified by `target`.
    /// Returns `None` if no matching leaf exists in the tree or target is a split
    /// node. Used by the incremental split path to build GTK widgets for the new
    /// sibling pane's initial terminal or browser content.
    pub fn find_leaf_content(&self, target: PaneId) -> Option<PaneContent> {
        match self {
            Pane::Leaf { id, content } if *id == target => Some(content.clone()),
            Pane::Leaf { .. } => None,
            Pane::Split { first, second, .. } => first
                .find_leaf_content(target)
                .or_else(|| second.find_leaf_content(target)),
        }
    }

    pub fn first_leaf_id(&self) -> Option<PaneId> {
        match self {
            Pane::Leaf { id, .. } => Some(*id),
            Pane::Split { first, .. } => first.first_leaf_id(),
        }
    }

    /// Remove the leaf with `target`. If found inside a split, the
    /// split collapses to the remaining sibling. Returns `RemoveOutcome`
    /// describing what happened so the caller can update its state.
    pub fn remove_leaf(self, target: PaneId) -> RemoveOutcome {
        match self {
            Pane::Leaf { id, .. } if id == target => RemoveOutcome::EntirelyRemoved,
            leaf @ Pane::Leaf { .. } => RemoveOutcome::NotFound(leaf),
            Pane::Split {
                id,
                direction,
                ratio,
                first,
                second,
            } => match first.remove_leaf(target) {
                RemoveOutcome::Replaced(new_first) => RemoveOutcome::Replaced(Pane::Split {
                    id,
                    direction,
                    ratio,
                    first: Box::new(new_first),
                    second,
                }),
                RemoveOutcome::EntirelyRemoved => RemoveOutcome::Replaced(*second),
                RemoveOutcome::NotFound(orig_first) => match second.remove_leaf(target) {
                    RemoveOutcome::Replaced(new_second) => RemoveOutcome::Replaced(Pane::Split {
                        id,
                        direction,
                        ratio,
                        first: Box::new(orig_first),
                        second: Box::new(new_second),
                    }),
                    RemoveOutcome::EntirelyRemoved => RemoveOutcome::Replaced(orig_first),
                    RemoveOutcome::NotFound(orig_second) => RemoveOutcome::NotFound(Pane::Split {
                        id,
                        direction,
                        ratio,
                        first: Box::new(orig_first),
                        second: Box::new(orig_second),
                    }),
                },
            },
        }
    }

    /// True if the leaf with `target` carries any browser surface (legacy
    /// `Browser` shape or a tab inside the new `Tabs` shape).
    pub fn pane_has_browser_surface(&self, target: PaneId) -> bool {
        match self {
            Pane::Leaf { id, content } if *id == target => content_has_browser(content),
            Pane::Leaf { .. } => false,
            Pane::Split { first, second, .. } => {
                first.pane_has_browser_surface(target) || second.pane_has_browser_surface(target)
            }
        }
    }

    /// cmux-equivalent of `Workspace.preferredBrowserTargetPane`. Walks
    /// the split tree from the leaf with `from` upward, and for each
    /// vertical-split ancestor where `from` is in the `first` (left)
    /// subtree, searches the `second` (right) subtree for the nearest
    /// leaf that already hosts a browser surface. Returns `None` when
    /// no such right sibling exists, in which case callers should
    /// `split_leaf(from, Vertical, ...)` to create one.
    ///
    /// Geometry-based ordering (`y-center` then `x` distance, as in
    /// cmux) is approximated by tree distance: the closest ancestor
    /// wins, and within an ancestor's right subtree the depth-first
    /// leftmost browser leaf wins. For typical terminal-on-left /
    /// browser-on-right layouts the result matches cmux's behavior.
    pub fn find_right_sibling_browser_leaf(&self, from: PaneId) -> Option<PaneId> {
        match find_right_sibling_browser_leaf_inner(self, from) {
            RightSiblingSearch::Match(p) => Some(p),
            _ => None,
        }
    }

    /// The browser pane a link from `from` opens in: the one to its right, else any other
    /// pane of this tree holding a browser. `None` when `from` is elsewhere or no other pane
    /// holds one; `from`'s own browser tab is never chosen, since it would hide `from`.
    pub fn find_browser_leaf_near(&self, from: PaneId) -> Option<PaneId> {
        self.find_leaf_content(from)?;
        self.find_right_sibling_browser_leaf(from)
            .or_else(|| other_browser_leaf_in(self, from))
    }
}

fn add_surface_to_leaf_descend(
    node: &mut Pane,
    target: PaneId,
    surface: &mut Option<PaneSurface>,
) -> Option<SurfaceId> {
    match node {
        Pane::Leaf { id, content } if *id == target => {
            if !matches!(content, PaneContent::Tabs { .. }) {
                content.normalize_to_tabs(None);
            }
            match content {
                PaneContent::Tabs { active, surfaces } => {
                    let s = surface
                        .take()
                        .expect("surface is Some until taken at match");
                    let id = s.id;
                    *active = id;
                    surfaces.push(s);
                    Some(id)
                }
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
            }
        }
        Pane::Leaf { .. } => None,
        Pane::Split { first, second, .. } => add_surface_to_leaf_descend(first, target, surface)
            .or_else(|| add_surface_to_leaf_descend(second, target, surface)),
    }
}

fn split_leaf_descend(
    node: &mut Pane,
    target: PaneId,
    direction: SplitDirection,
    ratio: f32,
    new_content: &mut Option<PaneContent>,
) -> Option<PaneId> {
    match node {
        Pane::Leaf { id, .. } if *id == target => {
            let original = std::mem::replace(
                node,
                Pane::Split {
                    id: PaneId::new(),
                    direction,
                    ratio,
                    first: Box::new(Pane::Leaf {
                        id: target,
                        content: PaneContent::tabbed_terminal("Terminal", None),
                    }),
                    second: Box::new(Pane::Leaf {
                        id: PaneId::new(),
                        content: new_content
                            .take()
                            .expect("new_content is Some until taken at match"),
                    }),
                },
            );
            if let (
                Pane::Split { first, second, .. },
                Pane::Leaf {
                    content: orig_content,
                    ..
                },
            ) = (node, original)
            {
                **first = Pane::Leaf {
                    id: target,
                    content: orig_content,
                };
                let new_id = match &**second {
                    Pane::Leaf { id, .. } => *id,
                    Pane::Split { .. } => unreachable!(),
                };
                return Some(new_id);
            }
            None
        }
        Pane::Leaf { .. } => None,
        Pane::Split { first, second, .. } => {
            split_leaf_descend(first, target, direction, ratio, new_content)
                .or_else(|| split_leaf_descend(second, target, direction, ratio, new_content))
        }
    }
}

fn content_has_browser(content: &PaneContent) -> bool {
    match content {
        PaneContent::Browser { .. } => true,
        PaneContent::Tabs { surfaces, .. } => surfaces
            .iter()
            .any(|s| matches!(s.kind, SurfaceKind::Browser { .. })),
        PaneContent::Terminal { .. } => false,
    }
}

/// First leaf in DFS order that carries a browser surface, or `None`.
/// Used inside the right-sibling search to scan a sibling subtree.
fn first_browser_leaf_in(node: &Pane) -> Option<PaneId> {
    match node {
        Pane::Leaf { id, content } => {
            if content_has_browser(content) {
                Some(*id)
            } else {
                None
            }
        }
        Pane::Split { first, second, .. } => {
            first_browser_leaf_in(first).or_else(|| first_browser_leaf_in(second))
        }
    }
}

fn other_browser_leaf_in(node: &Pane, except: PaneId) -> Option<PaneId> {
    match node {
        Pane::Leaf { id, content } => {
            (*id != except && content_has_browser(content)).then_some(*id)
        }
        Pane::Split { first, second, .. } => {
            other_browser_leaf_in(first, except).or_else(|| other_browser_leaf_in(second, except))
        }
    }
}

#[derive(Debug)]
enum RightSiblingSearch {
    /// `from` was located in this subtree, no browser-bearing right
    /// sibling has been found yet — caller should keep walking up.
    Found,
    /// A right-sibling browser leaf has been picked; bubble up.
    Match(PaneId),
    /// `from` is not in this subtree at all.
    NotInSubtree,
}

fn find_right_sibling_browser_leaf_inner(node: &Pane, from: PaneId) -> RightSiblingSearch {
    match node {
        Pane::Leaf { id, .. } => {
            if *id == from {
                RightSiblingSearch::Found
            } else {
                RightSiblingSearch::NotInSubtree
            }
        }
        Pane::Split {
            direction,
            first,
            second,
            ..
        } => match find_right_sibling_browser_leaf_inner(first, from) {
            RightSiblingSearch::Match(p) => RightSiblingSearch::Match(p),
            RightSiblingSearch::Found => {
                // `from` lives in our `first` subtree. If we're a
                // vertical split, our `second` subtree is the right
                // side of `from` — search it for a browser leaf.
                if matches!(direction, SplitDirection::Vertical) {
                    if let Some(p) = first_browser_leaf_in(second) {
                        return RightSiblingSearch::Match(p);
                    }
                }
                RightSiblingSearch::Found
            }
            RightSiblingSearch::NotInSubtree => {
                // Try the right subtree.
                find_right_sibling_browser_leaf_inner(second, from)
            }
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseSurfaceOutcome {
    SurfaceRemoved,
    LastSurfaceRemoved,
    NotFound,
}

/// Outcome of [`Pane::remove_leaf`].
pub enum RemoveOutcome {
    /// This subtree was a single matching leaf and is now empty.
    EntirelyRemoved,
    /// The tree mutated; this is the new root.
    Replaced(Pane),
    /// The target wasn't anywhere in this subtree; original returned.
    NotFound(Pane),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PaneContent {
    /// Pane-local tabs with one active surface.
    Tabs {
        active: SurfaceId,
        surfaces: Vec<PaneSurface>,
    },
    /// Legacy state shape. New code normalizes these into
    /// [`PaneContent::Tabs`] on load/create.
    Terminal { pid: Option<u32> },
    /// Legacy state shape. New code normalizes these into
    /// [`PaneContent::Tabs`] on load/create.
    Browser { url: String },
}

impl PaneSurface {
    pub fn terminal(title: impl Into<String>, cwd: Option<PathBuf>) -> Self {
        Self {
            id: SurfaceId::new(),
            title: title.into(),
            title_locked: false,
            kind: SurfaceKind::Terminal { shell: None, cwd },
            agent_binding: None,
            shell_binding: None,
            scrollback: None,
            agent: None,
        }
    }

    pub fn browser(title: impl Into<String>, url: String) -> Self {
        Self {
            id: SurfaceId::new(),
            title: title.into(),
            title_locked: false,
            kind: SurfaceKind::Browser {
                initial_url: Some(url),
            },
            agent_binding: None,
            shell_binding: None,
            scrollback: None,
            agent: None,
        }
    }

    pub fn chat(agent: String, cwd: PathBuf) -> Self {
        Self {
            id: SurfaceId::new(),
            title: format!("{agent} Chat"),
            title_locked: false,
            kind: SurfaceKind::Chat {
                agent,
                cwd,
                history_id: None,
            },
            agent_binding: None,
            shell_binding: None,
            scrollback: None,
            agent: None,
        }
    }

    pub fn editor(title: impl Into<String>, workspace_root: PathBuf) -> Self {
        Self {
            id: SurfaceId::new(),
            title: title.into(),
            title_locked: false,
            kind: SurfaceKind::Editor {
                workspace_root,
                session: EditorSessionState::default(),
            },
            agent_binding: None,
            shell_binding: None,
            scrollback: None,
            agent: None,
        }
    }
}

impl PaneContent {
    fn clone_without_scrollback(&self) -> Self {
        match self {
            Self::Tabs { active, surfaces } => Self::Tabs {
                active: *active,
                surfaces: surfaces
                    .iter()
                    .map(|surface| PaneSurface {
                        id: surface.id,
                        title: surface.title.clone(),
                        title_locked: surface.title_locked,
                        kind: surface.kind.clone(),
                        agent_binding: surface.agent_binding,
                        shell_binding: surface.shell_binding,
                        scrollback: None,
                        agent: surface.agent.clone(),
                    })
                    .collect(),
            },
            Self::Terminal { pid } => Self::Terminal { pid: *pid },
            Self::Browser { url } => Self::Browser { url: url.clone() },
        }
    }

    pub fn tabbed_terminal(title: impl Into<String>, cwd: Option<PathBuf>) -> Self {
        let surface = PaneSurface::terminal(title, cwd);
        Self::Tabs {
            active: surface.id,
            surfaces: vec![surface],
        }
    }

    pub fn tabbed_browser(title: impl Into<String>, url: String) -> Self {
        let surface = PaneSurface::browser(title, url);
        Self::Tabs {
            active: surface.id,
            surfaces: vec![surface],
        }
    }

    pub fn active_surface(&self) -> Option<&PaneSurface> {
        match self {
            PaneContent::Tabs { active, surfaces } => surfaces
                .iter()
                .find(|surface| surface.id == *active)
                .or_else(|| surfaces.first()),
            PaneContent::Terminal { .. } | PaneContent::Browser { .. } => None,
        }
    }

    /// cwd to seed a new terminal spawned inside this pane. The active terminal's
    /// or chat's cwd wins. If the active surface is a browser or editor, walks earlier
    /// tabs and returns the most recent terminal's or chat's cwd so the new terminal
    /// opens in the user's last directory rather than the workspace root.
    pub fn cwd_for_new_terminal(&self) -> Option<PathBuf> {
        let PaneContent::Tabs { active, surfaces } = self else {
            return None;
        };
        let active_idx = surfaces
            .iter()
            .position(|surface| surface.id == *active)
            .unwrap_or(0);
        let active_surface = surfaces.get(active_idx)?;
        match &active_surface.kind {
            SurfaceKind::SshTerminal { .. } => None,
            SurfaceKind::Terminal { cwd, .. } => cwd.clone(),
            SurfaceKind::Chat { cwd, .. } => Some(cwd.clone()),
            SurfaceKind::Browser { .. } | SurfaceKind::Editor { .. } => surfaces[..active_idx]
                .iter()
                .rev()
                .find_map(|surface| match &surface.kind {
                    SurfaceKind::Terminal { cwd: Some(cwd), .. }
                    | SurfaceKind::Chat { cwd, .. } => Some(cwd.clone()),
                    _ => None,
                }),
        }
    }

    pub fn surface_count(&self) -> usize {
        match self {
            PaneContent::Tabs { surfaces, .. } => surfaces.len(),
            PaneContent::Terminal { .. } | PaneContent::Browser { .. } => 1,
        }
    }

    pub fn normalize_to_tabs(&mut self, fallback_cwd: Option<PathBuf>) -> bool {
        let replacement = match self {
            PaneContent::Terminal { .. } => Some(PaneContent::tabbed_terminal(
                terminal_tab_title_for_cwd(fallback_cwd.as_deref()),
                fallback_cwd,
            )),
            PaneContent::Browser { url } => {
                Some(PaneContent::tabbed_browser("Browser", url.clone()))
            }
            PaneContent::Tabs { active, surfaces } => {
                if surfaces.is_empty() {
                    let surface = PaneSurface::terminal(
                        terminal_tab_title_for_cwd(fallback_cwd.as_deref()),
                        fallback_cwd,
                    );
                    *active = surface.id;
                    surfaces.push(surface);
                    return true;
                } else {
                    let mut changed = false;
                    for surface in surfaces.iter_mut() {
                        changed |= normalize_unlocked_terminal_title(surface);
                    }
                    if !surfaces.iter().any(|surface| surface.id == *active) {
                        *active = surfaces[0].id;
                        changed = true;
                    }
                    return changed;
                }
            }
        };
        if let Some(replacement) = replacement {
            *self = replacement;
            return true;
        }
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub id: NotificationId,
    pub level: NotificationLevel,
    pub title: String,
    pub body: String,
    pub source_pane: Option<PaneId>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub read: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotificationLevel {
    /// Generic info — no badge.
    Info,
    /// An agent turn finished. The agent's `Done` state carries the
    /// acknowledgement affordance when the source was not visible.
    TurnCompleted,
    /// Agent is blocked waiting for user input or approval.
    NeedsInput,
    Error,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentNotificationTarget {
    #[default]
    AgentBar,
    Workspace,
    Both,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentNotificationVisualFlags {
    pub agent_bar: bool,
    pub workspace: bool,
    pub desktop_toast: bool,
}

impl AgentNotificationVisualFlags {
    pub fn for_unread(target: AgentNotificationTarget, desktop_toast: bool) -> Self {
        Self {
            agent_bar: matches!(
                target,
                AgentNotificationTarget::AgentBar | AgentNotificationTarget::Both
            ),
            workspace: matches!(
                target,
                AgentNotificationTarget::Workspace | AgentNotificationTarget::Both
            ),
            desktop_toast,
        }
    }
}

/// Public/live status of an AI coding agent inside a surface. `Done` is a
/// derived user-visible state: the underlying agent is idle, but it finished
/// while the user was not looking at that surface.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Unknown,
    Idle,
    Working,
    Done,
    Blocked,
}

impl AgentStatus {
    pub fn from_activity(activity: AgentActivity) -> Self {
        match activity {
            AgentActivity::Running => AgentStatus::Working,
            AgentActivity::NeedsInput => AgentStatus::Blocked,
            AgentActivity::Idle => AgentStatus::Idle,
        }
    }

    pub fn to_activity(self) -> AgentActivity {
        match self {
            AgentStatus::Working => AgentActivity::Running,
            AgentStatus::Blocked => AgentActivity::NeedsInput,
            AgentStatus::Unknown | AgentStatus::Idle | AgentStatus::Done => AgentActivity::Idle,
        }
    }

    /// Rollup priority for workspace/sidebar status. Higher wins.
    pub fn rollup_rank(self) -> u8 {
        match self {
            AgentStatus::Blocked => 5,
            AgentStatus::Done => 4,
            AgentStatus::Working => 3,
            AgentStatus::Idle => 2,
            AgentStatus::Unknown => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AgentStatus::Unknown => "unknown",
            AgentStatus::Idle => "idle",
            AgentStatus::Working => "working",
            AgentStatus::Done => "done",
            AgentStatus::Blocked => "blocked",
        }
    }

    fn should_mark_unseen_on_idle(prev: AgentStatus, next: AgentStatus) -> bool {
        matches!(
            prev,
            AgentStatus::Unknown | AgentStatus::Working | AgentStatus::Blocked
        ) && next == AgentStatus::Idle
    }
}

/// Coarse runtime activity for an agent. Hooks, process monitoring, and screen
/// signals refine the public [`AgentStatus`]. Never persisted through
/// [`PaneSurface::agent`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentActivity {
    /// Agent is actively working a turn (prompt submitted, tools running).
    Running,
    /// Agent is blocked waiting for the user (permission/input prompt).
    NeedsInput,
    /// Agent finished a turn and is present but idle.
    Idle,
}

impl AgentActivity {
    pub fn status(self) -> AgentStatus {
        AgentStatus::from_activity(self)
    }
}

impl From<AgentActivity> for AgentStatus {
    fn from(value: AgentActivity) -> Self {
        value.status()
    }
}

/// Normalized agent status report before it is merged into a surface's
/// runtime-only [`AgentPresence`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentStatusReport {
    pub name: String,
    pub status: Option<AgentStatus>,
    pub activity: Option<AgentActivity>,
    pub pid: Option<u32>,
    pub source: Option<String>,
    pub seq: Option<u64>,
    pub message: Option<String>,
    pub custom_status: Option<String>,
    /// An authoritative snapshot; None leaves same-state fallback details intact.
    pub pending_waits: Option<Vec<AgentWaitSummary>>,
    /// Response outcome, independent of process liveness or task verification.
    pub turn_outcome: Option<AgentTurnOutcome>,
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    pub messaging_socket: Option<String>,
}

impl AgentStatusReport {
    pub fn from_activity(
        name: impl Into<String>,
        activity: Option<AgentActivity>,
        pid: Option<u32>,
    ) -> Self {
        Self {
            name: name.into(),
            status: activity.map(AgentStatus::from_activity),
            activity,
            pid,
            ..Self::default()
        }
    }

    pub fn effective_status(&self) -> Option<AgentStatus> {
        self.status.or_else(|| self.activity.map(AgentStatus::from))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAgentBlock {
    pub pane: PaneId,
    pub surface: SurfaceId,
    pub agent_name: String,
    pub attention: AgentAttention,
    pub status: AgentStatus,
    pub seen: bool,
    pub status_text: Option<String>,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentBarVisualStatus {
    Unknown,
    Working,
    Waiting,
    Done,
}

pub fn agent_bar_visual_status(status: AgentStatus) -> Option<AgentBarVisualStatus> {
    match status {
        AgentStatus::Working => Some(AgentBarVisualStatus::Working),
        AgentStatus::Idle | AgentStatus::Blocked => Some(AgentBarVisualStatus::Waiting),
        AgentStatus::Done => Some(AgentBarVisualStatus::Done),
        AgentStatus::Unknown => Some(AgentBarVisualStatus::Unknown),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentBarItemWidth {
    pub width_px: u16,
    pub ellipsize: bool,
}

pub fn clamp_agent_bar_item_width(preferred_px: u16) -> AgentBarItemWidth {
    AgentBarItemWidth {
        width_px: preferred_px.clamp(AGENT_BAR_ITEM_MIN_WIDTH_PX, AGENT_BAR_ITEM_MAX_WIDTH_PX),
        ellipsize: preferred_px > AGENT_BAR_ITEM_MAX_WIDTH_PX,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBarItem {
    pub workspace: WorkspaceId,
    pub pane: PaneId,
    pub surface: SurfaceId,
    pub surface_label: String,
    pub agent_name: String,
    pub status: AgentStatus,
    pub visual_status: AgentBarVisualStatus,
    pub seen: bool,
    pub status_text: String,
    pub status_evidence: Option<AgentStatusEvidence>,
    pub pending_waits: Vec<AgentWaitSummary>,
    pub turn_outcome: Option<AgentTurnOutcome>,
    pub color: String,
}

impl AgentBarItem {
    pub fn attention(&self) -> AgentAttention {
        agent_attention(
            self.status,
            self.seen,
            self.turn_outcome,
            &self.pending_waits,
        )
    }

    pub fn from_presence(
        workspace: WorkspaceId,
        pane: PaneId,
        surface: SurfaceId,
        surface_label: &str,
        agent: &AgentPresence,
        workspace_color: Option<&str>,
    ) -> Option<Self> {
        let agent = agent.display_presence();
        let status = agent.public_status();
        let visual_status = agent_bar_visual_status(status)?;
        Some(Self {
            workspace,
            pane,
            surface,
            surface_label: surface_label.to_owned(),
            agent_name: agent.name.clone(),
            status,
            visual_status,
            seen: agent.seen,
            status_evidence: agent.status_evidence,
            pending_waits: agent.pending_waits.clone(),
            turn_outcome: agent.turn_outcome,
            status_text: agent
                .status_text()
                .map(str::to_string)
                .unwrap_or_else(|| status.as_str().to_string()),
            color: workspace_color
                .map(str::to_string)
                .unwrap_or_else(|| agent_bar_color_for_surface(surface)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBarModel {
    pub visible: bool,
    pub items: Vec<AgentBarItem>,
}

impl AgentBarModel {
    pub fn attention_summary(&self) -> AgentAttentionSummary {
        AgentAttentionSummary::from_attention(self.items.iter().map(AgentBarItem::attention))
    }
}

pub fn collect_agent_bar_model<'a>(
    workspaces: impl IntoIterator<Item = &'a Workspace>,
) -> AgentBarModel {
    let mut items = Vec::new();
    for workspace in workspaces {
        items.extend(workspace.collect_agent_bar_items());
    }
    AgentBarModel {
        visible: !items.is_empty(),
        items,
    }
}

/// flowmux workspace / agent-bar color palette. Harmonious hues at a fixed
/// saturation and lightness, spaced around the wheel and deliberately kept
/// clear of the pale-yellow band reserved for the focus border
/// (`FOCUS_BORDER_COLOR_DEFAULT`), so color-bar stripes read as distinct
/// against the dark sidebar tint while sharing one visual family. Entries are
/// lowercase 7-char hex; keep them perceptually spaced when editing.
pub const WORKSPACE_PALETTE: &[&str] = &[
    "#dc7b74", "#dc9a74", "#a5dc74", "#82dc74", "#74dc8e", "#74dcba", "#74d5dc", "#74b1dc",
    "#7489dc", "#8e74dc", "#c274dc", "#dc74c8", "#dc749a",
];

/// Choose a workspace color from [`WORKSPACE_PALETTE`]. Randomized by `seed`
/// (pass the workspace UUID's low bits) yet biased away from colors already in
/// `used`: while free palette slots remain every workspace gets a distinct
/// color, and once the palette is exhausted reuse spreads evenly instead of
/// clustering. Deterministic in `(used, seed)`, so the color chosen at creation
/// stays stable after it is persisted.
pub fn pick_workspace_color(used: &[String], seed: u128) -> String {
    let mut counts = vec![0usize; WORKSPACE_PALETTE.len()];
    for u in used {
        if let Some(i) = WORKSPACE_PALETTE
            .iter()
            .position(|c| c.eq_ignore_ascii_case(u))
        {
            counts[i] += 1;
        }
    }
    let min = counts.iter().copied().min().unwrap_or(0);
    // Least-used palette entries are the candidates; `seed` scatters the pick
    // among them so the choice stays random without ever landing on a color a
    // sibling workspace already wears (until every color is spoken for).
    let candidates: Vec<usize> = (0..WORKSPACE_PALETTE.len())
        .filter(|&i| counts[i] == min)
        .collect();
    let pick = candidates[(seed % candidates.len() as u128) as usize];
    WORKSPACE_PALETTE[pick].to_string()
}

/// Fallback stripe color for an agent-bar item whose workspace has no color
/// set. Hashes the surface id into [`WORKSPACE_PALETTE`] so it is deterministic
/// per surface and stays within the flowmux color family.
pub fn agent_bar_color_for_surface(surface: SurfaceId) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in surface.0.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let idx = (hash % WORKSPACE_PALETTE.len() as u64) as usize;
    WORKSPACE_PALETTE[idx].to_string()
}

/// Presence source tag for process-tree detections, distinct from
/// `flowmux:hook` reports and `flowmux:screen` heuristics.
pub const AGENT_SOURCE_PROC: &str = "flowmux:proc";

/// Select the process-derived identity to reconcile for a surface. Native hook
/// identity wins when that same agent appears anywhere in the pane process
/// subtree; otherwise the first candidate is used. Process monitoring orders
/// candidates deepest-first, so this avoids replacing a nested Codex hook with
/// its still-running Claude ancestor while keeping process-only detection
/// deterministic.
pub fn select_process_agent_candidate<'a>(
    existing: Option<&AgentPresence>,
    candidates: &'a [&'a str],
) -> Option<&'a str> {
    let hooked_name = existing
        .filter(|presence| presence.source.as_deref() == Some("flowmux:hook"))
        .and_then(|presence| {
            candidates
                .iter()
                .copied()
                .find(|candidate| presence.name.eq_ignore_ascii_case(candidate))
        });
    hooked_name.or_else(|| candidates.first().copied())
}

/// Apply process-truth to one surface's agent slot. See
/// [`Pane::reconcile_process_agent`]. Split out as a free function so it can be
/// unit-tested against a bare `Option<AgentPresence>`.
fn reconcile_surface_process_agent(
    slot: &mut Option<AgentPresence>,
    detected: Option<&str>,
) -> bool {
    match (slot.as_mut(), detected) {
        (None, Some(name)) => {
            let mut presence = AgentPresence::new(name, AgentActivity::Idle, None);
            presence.source = Some(AGENT_SOURCE_PROC.to_string());
            presence.status_evidence = Some(AgentStatusEvidence::new(AgentEvidenceSource::Process));
            *slot = Some(presence);
            true
        }
        (Some(existing), None) => {
            // Screen-owned presence keeps its own lifecycle in
            // [`Pane::settle_screen_idle`]: the scan removes it as soon as the
            // pane falls back to a plain shell prompt. Process truth must not
            // pre-empt that, because it cannot see an agent running behind a
            // container / ssh / tmux boundary — there "absent from this pane's
            // subtree" is not evidence the agent exited, and dropping the
            // presence every sweep leaves the Agent Bar empty for exactly the
            // agents only the screen scan can find.
            let report_owned = matches!(
                existing.source.as_deref(),
                Some("flowmux:screen" | "flowmux:program")
            );
            if existing.pid.is_none() && !report_owned {
                *slot = None;
                true
            } else {
                false
            }
        }
        (Some(existing), Some(name)) => {
            // Process truth is authoritative on *identity and ownership*.
            // A different process identity means the previous hook/session is
            // no longer the pane's owner, so replace the whole presence and
            // discard its PID, sequence, status, and messaging metadata.
            // Reclaim screen-owned presence even when its name was right so a
            // later process exit can remove it. A same-identity hook presence
            // remains under the hook's lifecycle.
            let screen_owned = matches!(
                existing.source.as_deref(),
                Some("flowmux:screen" | "flowmux:program")
            );
            let identity_changed = existing.name != name;
            if identity_changed {
                let mut replacement = AgentPresence::new(name, AgentActivity::Idle, None);
                replacement.source = Some(AGENT_SOURCE_PROC.to_string());
                replacement.status_evidence =
                    Some(AgentStatusEvidence::new(AgentEvidenceSource::Process));
                *existing = replacement;
                true
            } else if screen_owned {
                existing.source = Some(AGENT_SOURCE_PROC.to_string());
                true
            } else {
                false
            }
        }
        (None, None) => false,
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AgentWaitReason {
    Approval,
    Question,
    Authentication,
    Quota,
    ApiFailure,
    #[default]
    #[serde(other)]
    Unknown,
}

impl AgentWaitReason {
    pub fn actor(self) -> AgentWaitActor {
        match self {
            Self::Approval | Self::Question | Self::Authentication => AgentWaitActor::User,
            Self::Quota | Self::ApiFailure | Self::Unknown => AgentWaitActor::Unknown,
        }
    }

    pub fn status_text(self) -> Option<&'static str> {
        match self {
            Self::Approval => Some("Waiting for approval"),
            Self::Question => Some("Waiting for answer"),
            Self::Authentication => Some("Authentication required"),
            Self::Quota => Some("Usage limit reached"),
            Self::ApiFailure => Some("API request failed"),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AgentWaitActor {
    User,
    Agent,
    External,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AgentRetryState {
    Automatic,
    Manual,
    #[default]
    #[serde(other)]
    Unknown,
}

/// Explicit provider information; a quota failure alone does not imply a retry.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWaitContext {
    #[serde(default)]
    pub actor: AgentWaitActor,
    #[serde(default)]
    pub retry: AgentRetryState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AgentWaitScope {
    Tool,
    Permission,
    Session,
}

/// Aggregated live evidence. Permission/session scopes are not per-request IDs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWaitSummary {
    pub scope: AgentWaitScope,
    pub reason: AgentWaitReason,
    #[serde(default)]
    pub actor: AgentWaitActor,
    #[serde(default)]
    pub retry: AgentRetryState,
    /// A supplemental basis for retry context, separate from lifecycle ownership.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_evidence: Option<AgentStatusEvidence>,
    pub count: u32,
    pub since: chrono::DateTime<chrono::Utc>,
}

impl AgentWaitSummary {
    pub fn status_text(&self) -> Option<&'static str> {
        match (self.reason, self.retry) {
            (AgentWaitReason::Quota, AgentRetryState::Automatic) => Some("Waiting to retry"),
            (AgentWaitReason::Quota, AgentRetryState::Manual) => {
                Some("Usage limit reached; input required")
            }
            _ => self.reason.status_text(),
        }
    }
}

/// A response boundary does not establish successful work or passing checks.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentTurnOutcome {
    Completed,
    Failed,
    Canceled,
    #[serde(other)]
    Unknown,
}

impl AgentTurnOutcome {
    pub fn status_text(self) -> &'static str {
        match self {
            Self::Completed => "Response completed",
            Self::Failed => "Response failed",
            Self::Canceled => "Turn interrupted",
            Self::Unknown => "Response ended; outcome unconfirmed",
        }
    }
}

/// Read-only projection of current evidence. It does not acknowledge or resolve
/// requests and counts each live agent once, even when wait scopes overlap.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentAttention {
    InputRequired,
    FailureReview,
    ResultReview,
    Waiting,
    Working,
    Unconfirmed,
    Idle,
}

impl AgentAttention {
    pub fn priority(self) -> u8 {
        match self {
            Self::InputRequired => 0,
            Self::FailureReview => 1,
            Self::ResultReview => 3,
            Self::Waiting => 4,
            Self::Working => 5,
            Self::Unconfirmed => 2,
            Self::Idle => 6,
        }
    }
}

pub fn agent_attention(
    status: AgentStatus,
    seen: bool,
    outcome: Option<AgentTurnOutcome>,
    waits: &[AgentWaitSummary],
) -> AgentAttention {
    if status == AgentStatus::Blocked {
        // Legacy reports lack typed waits but explicitly report input needed.
        if waits.is_empty()
            || waits.iter().any(|wait| {
                wait.actor == AgentWaitActor::User
                    || wait.reason.actor() == AgentWaitActor::User
                    || wait.retry == AgentRetryState::Manual
            })
        {
            return AgentAttention::InputRequired;
        }
        if waits.iter().all(|wait| {
            wait.retry == AgentRetryState::Automatic
                || matches!(wait.actor, AgentWaitActor::Agent | AgentWaitActor::External)
        }) {
            return AgentAttention::Waiting;
        }
        return if outcome == Some(AgentTurnOutcome::Failed) {
            AgentAttention::FailureReview
        } else {
            AgentAttention::Unconfirmed
        };
    }
    match status {
        AgentStatus::Working => AgentAttention::Working,
        AgentStatus::Idle | AgentStatus::Done if !seen => {
            if outcome == Some(AgentTurnOutcome::Failed) {
                AgentAttention::FailureReview
            } else {
                AgentAttention::ResultReview
            }
        }
        AgentStatus::Idle | AgentStatus::Done => AgentAttention::Idle,
        _ => AgentAttention::Unconfirmed,
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct AgentAttentionSummary {
    pub input_required: usize,
    pub failures: usize,
    pub results: usize,
    pub waiting: usize,
    pub working: usize,
    pub unconfirmed: usize,
}

impl AgentAttentionSummary {
    pub fn from_attention(items: impl IntoIterator<Item = AgentAttention>) -> Self {
        let mut summary = Self::default();
        for item in items {
            summary.add(item);
        }
        summary
    }

    fn add(&mut self, item: AgentAttention) {
        match item {
            AgentAttention::InputRequired => self.input_required += 1,
            AgentAttention::FailureReview => self.failures += 1,
            AgentAttention::ResultReview => self.results += 1,
            AgentAttention::Waiting => self.waiting += 1,
            AgentAttention::Working => self.working += 1,
            AgentAttention::Unconfirmed => self.unconfirmed += 1,
            AgentAttention::Idle => {}
        }
    }

    pub fn for_workspace(workspace: &Workspace) -> Self {
        fn visit(pane: &Pane, summary: &mut AgentAttentionSummary) {
            match pane {
                Pane::Leaf {
                    content: PaneContent::Tabs { surfaces, .. },
                    ..
                } => {
                    for agent in surfaces.iter().filter_map(|surface| surface.agent.as_ref()) {
                        summary.add(agent.attention());
                    }
                }
                Pane::Split { first, second, .. } => {
                    visit(first, summary);
                    visit(second, summary);
                }
                _ => {}
            }
        }
        let mut summary = Self::default();
        for surface in &workspace.surfaces {
            visit(&surface.root_pane, &mut summary);
        }
        summary
    }

    pub fn label(&self) -> String {
        [
            ("Input", self.input_required),
            ("Review", self.failures + self.results),
            ("Waiting", self.waiting),
            ("Unconfirmed", self.unconfirmed),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(label, count)| format!("{label} {count}"))
        .collect::<Vec<_>>()
        .join(" · ")
    }

    pub fn tooltip(&self) -> String {
        format!("Live agents: {} need input; {} failures and {} results to review; {} waiting; {} working; {} unconfirmed. Counts are agents, not requests. Reading notifications does not resolve input.",
            self.input_required, self.failures, self.results, self.waiting, self.working, self.unconfirmed)
    }
}

/// What established the displayed activity, independently of identity ownership.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentEvidenceSource {
    Hook,
    Program,
    Screen,
    Process,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentStatusEvidence {
    pub source: AgentEvidenceSource,
    /// When this basis was established, not the latest heartbeat or screen poll.
    pub since: chrono::DateTime<chrono::Utc>,
}

impl AgentStatusEvidence {
    fn new(source: AgentEvidenceSource) -> Self {
        Self {
            source,
            since: chrono::Utc::now(),
        }
    }

    fn report_source(source: Option<&str>) -> Option<AgentEvidenceSource> {
        match source {
            Some("flowmux:hook") => Some(AgentEvidenceSource::Hook),
            Some("flowmux:screen") => Some(AgentEvidenceSource::Screen),
            Some(AGENT_SOURCE_PROC) => Some(AgentEvidenceSource::Process),
            _ => None,
        }
    }
}

pub fn agent_status_tooltip(
    name: &str,
    status_text: &str,
    evidence: Option<AgentStatusEvidence>,
    pending_waits: &[AgentWaitSummary],
) -> String {
    let heading = format!("{name}: {status_text}");
    let mut text = if let Some(evidence) = evidence {
        let basis = match evidence.source {
            AgentEvidenceSource::Hook => "Hook-reported state",
            AgentEvidenceSource::Program => "Terminal-reported state",
            AgentEvidenceSource::Screen => "Screen-inferred state",
            AgentEvidenceSource::Process => "Process detected; activity unconfirmed",
            AgentEvidenceSource::Unknown => "Status evidence unavailable",
        };
        format!(
            "{heading}\n{basis}\nEvidence since {}",
            evidence.since.format("%Y-%m-%d %H:%M:%S UTC")
        )
    } else {
        format!("{heading}\nStatus evidence unavailable")
    };
    for wait in pending_waits {
        let scope = match wait.scope {
            AgentWaitScope::Tool => "Tool requests",
            AgentWaitScope::Permission => "Permission scopes",
            AgentWaitScope::Session
                if evidence.is_some_and(|e| e.source == AgentEvidenceSource::Program) =>
            {
                "Terminal reports"
            }
            AgentWaitScope::Session => "Session waits",
        };
        text.push_str(&format!(
            "\n{scope}: {} · {} · since {}",
            wait.count,
            wait.status_text().unwrap_or("Reason unavailable"),
            wait.since.format("%H:%M:%S UTC")
        ));
        match wait.actor {
            AgentWaitActor::User => text.push_str(" · waiting on user"),
            AgentWaitActor::Agent => text.push_str(" · waiting on agent"),
            AgentWaitActor::External => text.push_str(" · waiting on external service"),
            AgentWaitActor::Unknown => {}
        }
        match wait.retry {
            AgentRetryState::Automatic => text.push_str(" · automatic retry"),
            AgentRetryState::Manual => text.push_str(" · retry requires input"),
            AgentRetryState::Unknown => {}
        }
        if let Some(evidence) = wait.context_evidence {
            if evidence.source == AgentEvidenceSource::Screen {
                text.push_str(&format!(
                    " · retry inferred from screen since {}",
                    evidence.since.format("%H:%M:%S UTC")
                ));
            }
        }
    }
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScreenWorkingBase {
    status: AgentStatus,
    seen: bool,
    evidence: Option<AgentStatusEvidence>,
    pending_waits: Vec<AgentWaitSummary>,
    turn_outcome: Option<AgentTurnOutcome>,
}

/// Bounded terminal reports supplement the native lifecycle; never feed this
/// presentation state back into hook correlation or process reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTerminalReport {
    pub status: AgentStatus,
    pub since: chrono::DateTime<chrono::Utc>,
    pub pending_waits: Vec<AgentWaitSummary>,
    pub outcome: Option<AgentTurnOutcome>,
    pub seen: bool,
    pub label: String,
    pub records: Vec<AgentTerminalRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTerminalRecord {
    pub id: Option<String>,
    pub app: Option<String>,
    pub state: String,
    pub progress: Option<u8>,
    pub reason: Option<AgentWaitReason>,
}

impl ScreenWorkingBase {
    fn restored_outcome(&self) -> Option<AgentTurnOutcome> {
        if self.status == AgentStatus::Idle {
            Some(AgentTurnOutcome::Unknown)
        } else {
            self.turn_outcome
        }
    }

    fn restored_evidence(&self) -> Option<AgentStatusEvidence> {
        if self.status == AgentStatus::Idle {
            // A newly observed completion cannot borrow an earlier Ready/Idle hook.
            Some(AgentStatusEvidence::new(AgentEvidenceSource::Screen))
        } else {
            self.evidence
        }
    }
}

/// An AI agent currently occupying a surface, with its live activity and
/// (when known) the agent process PID used for liveness sweeps.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentPresence {
    /// Agent identity from a hook, process detection, or screen heuristic.
    pub name: String,
    pub activity: AgentActivity,
    pub status: AgentStatus,
    /// PID of the agent process (from the wrapper shim's
    /// `FLOWMUX_AGENT_PID`). `None` for agents without a wrapper; such
    /// presences are reconciled against process-tree truth.
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_evidence: Option<AgentStatusEvidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_waits: Vec<AgentWaitSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_outcome: Option<AgentTurnOutcome>,
    #[serde(skip)]
    pub terminal_report: Option<AgentTerminalReport>,
    /// Lifecycle status hidden by the current screen-derived Working state.
    /// Internal restoration context; never persisted or exposed over IPC.
    #[serde(skip)]
    screen_working_base: Option<ScreenWorkingBase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messaging_socket: Option<String>,
    #[serde(default = "agent_presence_seen_default")]
    pub seen: bool,
}

fn agent_presence_seen_default() -> bool {
    true
}

impl AgentPresence {
    pub fn terminal_report_is_primary(&self) -> bool {
        self.terminal_report.is_some()
            && self.pending_waits.is_empty()
            && !self
                .status_evidence
                .is_some_and(|e| e.source == AgentEvidenceSource::Hook)
    }

    /// A shared read projection for UI and IPC. The stored hook lifecycle stays
    /// intact, so clear/reset restores the current native or screen basis.
    pub fn display_presence(&self) -> std::borrow::Cow<'_, Self> {
        if !self.terminal_report_is_primary() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut display = self.clone();
        let report = display.terminal_report.take().unwrap();
        display.status = report.status;
        display.activity = report.status.to_activity();
        display.status_evidence = Some(AgentStatusEvidence {
            source: AgentEvidenceSource::Program,
            since: report.since,
        });
        display.pending_waits = report.pending_waits;
        display.turn_outcome = report.outcome;
        display.seen = report.seen;
        display.custom_status = Some(report.label);
        display.message = None;
        std::borrow::Cow::Owned(display)
    }

    pub fn attention(&self) -> AgentAttention {
        let display = self.display_presence();
        agent_attention(
            display.public_status(),
            display.seen,
            display.turn_outcome,
            &display.pending_waits,
        )
    }

    pub fn new(name: impl Into<String>, activity: AgentActivity, pid: Option<u32>) -> Self {
        Self {
            name: name.into(),
            activity,
            status: activity.status(),
            pid,
            source: None,
            status_evidence: None,
            pending_waits: Vec::new(),
            turn_outcome: None,
            terminal_report: None,
            screen_working_base: None,
            seq: None,
            message: None,
            custom_status: None,
            session_id: None,
            session_name: None,
            messaging_socket: None,
            seen: true,
        }
    }

    pub fn from_report(report: AgentStatusReport, visible: bool) -> Option<Self> {
        let status = report.effective_status()?;
        let mut presence = Self::new(report.name, status.to_activity(), report.pid);
        presence.status = status;
        presence.status_evidence = AgentStatusEvidence::report_source(report.source.as_deref())
            .map(AgentStatusEvidence::new);
        presence.source = report.source;
        presence.seq = report.seq;
        presence.message = report.message;
        presence.custom_status = report.custom_status;
        presence.pending_waits = report.pending_waits.unwrap_or_default();
        presence.turn_outcome = report.turn_outcome;
        presence.session_id = report.session_id;
        presence.session_name = report.session_name;
        presence.messaging_socket = report.messaging_socket;
        // Initial idle/unknown/working reports establish presence without an
        // alert. A blocking report is unacknowledged only when its source is not
        // actually visible.
        presence.seen = status != AgentStatus::Blocked || visible;
        Some(presence)
    }

    pub fn public_status(&self) -> AgentStatus {
        if self.terminal_report_is_primary() {
            let report = self.terminal_report.as_ref().unwrap();
            return if report.status == AgentStatus::Idle && !report.seen {
                AgentStatus::Done
            } else {
                report.status
            };
        }
        if self.status == AgentStatus::Idle && !self.seen {
            AgentStatus::Done
        } else {
            self.status
        }
    }

    pub fn status_text(&self) -> Option<&str> {
        if self.terminal_report_is_primary() {
            return self
                .terminal_report
                .as_ref()
                .map(|report| report.label.as_str());
        }
        if self
            .status_evidence
            .is_some_and(|e| e.source == AgentEvidenceSource::Program)
        {
            return self.custom_status.as_deref();
        }
        if self.status == AgentStatus::Idle {
            if let Some(outcome) = self.turn_outcome {
                return Some(outcome.status_text());
            }
        }
        if self.status == AgentStatus::Blocked {
            if let Some(first) = self.pending_waits.first() {
                if self
                    .pending_waits
                    .iter()
                    .any(|wait| wait.status_text() != first.status_text())
                {
                    return Some("Multiple waits");
                }
                if let Some(label) = first.status_text() {
                    return Some(label);
                }
            }
        }
        self.custom_status
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .or_else(|| {
                self.message
                    .as_deref()
                    .filter(|text| !text.trim().is_empty())
            })
    }

    /// Merge a hook/screen report into this presence. Returns `false` when the
    /// report was stale and should not be published.
    pub fn apply_report(&mut self, report: AgentStatusReport, visible: bool) -> bool {
        if let (Some(current), Some(incoming)) = (self.seq, report.seq) {
            if incoming <= current {
                return false;
            }
        }
        let from_screen = report.source.as_deref() == Some("flowmux:screen");
        let next = report.effective_status().unwrap_or(self.status);
        let prev = self.status;
        let same_agent = self.name == report.name;
        let same_session = same_agent
            && (report.pid.is_none() || self.pid == report.pid)
            && (report.session_id.is_none() || self.session_id == report.session_id);
        let hook_session_start = report.source.as_deref() == Some("flowmux:hook")
            && matches!(next, AgentStatus::Unknown | AgentStatus::Idle)
            && report.custom_status.as_deref() == Some("Ready");
        // Codex's last tool hook may follow the last spinner frame. Keep that
        // observation so the next idle prompt can recover a missing Stop hook.
        // Only ordinary progress qualifies; turn/session boundaries and waits
        // must discard the previous turn's screen evidence.
        let codex_tool_progress = same_session
            && self.name == "codex"
            && self.source.as_deref() == Some("flowmux:hook")
            && report.source.as_deref() == Some("flowmux:hook")
            && prev == AgentStatus::Working
            && next == AgentStatus::Working
            && report.custom_status.as_deref() == Some("Working");
        // Old wrapper shims emitted a second, metadata-free SessionStart in the
        // background. Preserve a later turn state when that delayed legacy
        // report arrives. Native SessionStart always carries a session id and
        // must remain meaningful: startup/resume/clear deliberately resets the
        // public lifecycle to Ready, even for the same process and session.
        let repeated_legacy_hook_session_start = hook_session_start
            && report.session_id.is_none()
            && same_session
            && self.source.as_deref() == Some("flowmux:hook")
            && !matches!(self.status, AgentStatus::Unknown);
        if repeated_legacy_hook_session_start {
            if report.pid.is_some() {
                self.pid = report.pid;
            }
            if report.seq.is_some() {
                self.seq = report.seq;
            }
            if report.session_id.is_some() {
                self.session_id = report.session_id;
            }
            if report.session_name.is_some() {
                self.session_name = report.session_name;
            }
            if report.messaging_socket.is_some() {
                self.messaging_socket = report.messaging_socket;
            }
            return true;
        }
        if report.source.as_deref() == Some("flowmux:hook") || !same_session && !from_screen {
            // A newly accepted native event supersedes the older terminal
            // observation. An old snapshot revision cannot reattach it.
            self.terminal_report = None;
        }
        if !same_session {
            self.session_name = None;
            self.messaging_socket = None;
        }
        // Hook/process truth owns *identity*: a screen-text scan must not rename
        // (or re-own) an authoritative presence. Terminal scrollback routinely
        // *mentions* other agents — a log line, a file listing, or an AI chat
        // about agents — so the name heuristic would otherwise relabel a running
        // `claude` pane as `cline`. A process/session event, not text or a stale
        // title, corrects a pane whose agent genuinely swapped.
        let screen_defers_to_authoritative = report.source.as_deref() == Some("flowmux:screen")
            && matches!(
                self.source.as_deref(),
                Some("flowmux:hook") | Some(AGENT_SOURCE_PROC) | Some("flowmux:program")
            );
        let keep_hook_outcome = from_screen
            && prev == next
            && self
                .status_evidence
                .is_some_and(|e| e.source == AgentEvidenceSource::Hook);
        if !keep_hook_outcome {
            if let Some(outcome) = report.turn_outcome {
                self.turn_outcome = Some(outcome);
            } else if prev != next
                || next == AgentStatus::Working
                || hook_session_start
                || (!same_session && !screen_defers_to_authoritative)
            {
                self.turn_outcome = None;
            }
        }
        // A same-state screen refinement cannot erase native lifecycle evidence.
        // Identical polls retain the timestamp so they do not cause UI churn.
        if report.effective_status().is_some() {
            let incoming = AgentStatusEvidence::report_source(report.source.as_deref());
            let keep_hook = from_screen
                && prev == next
                && self
                    .status_evidence
                    .is_some_and(|e| e.source == AgentEvidenceSource::Hook);
            if !keep_hook
                && (prev != next
                    || (!same_session && !screen_defers_to_authoritative)
                    || self.status_evidence.map(|e| e.source) != incoming)
            {
                self.status_evidence = incoming.map(AgentStatusEvidence::new);
            }
        }
        if !screen_defers_to_authoritative {
            self.name = report.name;
        }
        self.status = next;
        self.activity = next.to_activity();
        if report.pid.is_some() {
            self.pid = report.pid;
        }
        if let Some(source) = report.source {
            // A screen scan may refine the *status* of a presence owned by a
            // stronger source (a hook, or the process-tree sweep) but must not
            // steal *ownership*: otherwise the screen-cleared path would later
            // drop a presence whose existence is guaranteed by a live process or
            // an active hook session. `screen_defers_to_authoritative` also covers the
            // case where the scan named a *different* agent than a proc-owned
            // presence (the scrollback false-positive above).
            let keep_ownership = screen_defers_to_authoritative
                || (same_agent
                    && matches!(
                        self.source.as_deref(),
                        Some("flowmux:hook") | Some(AGENT_SOURCE_PROC)
                    )
                    && source == "flowmux:screen");
            if !keep_ownership {
                self.source = Some(source);
            }
        }
        if report.seq.is_some() {
            self.seq = report.seq;
        }
        self.message = report.message;
        self.custom_status = report.custom_status;
        if let Some(waits) = report.pending_waits {
            self.pending_waits = waits;
        } else if (!same_session && !screen_defers_to_authoritative)
            || next != AgentStatus::Blocked
            || hook_session_start
        {
            self.pending_waits.clear();
        }
        if report.session_id.is_some() {
            self.session_id = report.session_id;
        }
        if report.session_name.is_some() {
            self.session_name = report.session_name;
        }
        if report.messaging_socket.is_some() {
            self.messaging_socket = report.messaging_socket;
        }
        if !from_screen && !codex_tool_progress {
            self.screen_working_base = None;
        }
        if hook_session_start {
            // SessionStart establishes a fresh, acknowledged Ready state. In
            // particular, do not inherit an unseen Idle/Done latch from the
            // preceding turn or from a screen-owned fallback presence.
            self.seen = true;
        } else {
            let needs_acknowledgement = next == AgentStatus::Blocked
                || AgentStatus::should_mark_unseen_on_idle(prev, next)
                || (next == AgentStatus::Idle && prev == AgentStatus::Idle && !self.seen);
            self.seen = !needs_acknowledgement || visible;
        }
        true
    }

    pub fn mark_seen(&mut self) -> bool {
        let mut changed = !self.seen;
        if let Some(report) = &mut self.terminal_report {
            changed |= !report.seen;
            report.seen = true;
        }
        self.seen = true;
        changed
    }
}

pub fn detect_agent_status_from_signals(
    screen_text: Option<&str>,
    osc_title: Option<&str>,
) -> Option<AgentStatus> {
    let title = osc_title.unwrap_or_default().trim();
    let title_names_agent = detect_agent_name_from_surface_title(title).is_some();
    if title.starts_with('✋')
        || (title_names_agent
            && [
                "action required",
                "needs input",
                "permission required",
                "needs permission",
            ]
            .into_iter()
            .any(|needle| contains_ascii_case_insensitive(title, needle)))
    {
        return Some(AgentStatus::Blocked);
    }
    if title.chars().any(is_braille_spinner)
        || title.starts_with(['✦', '⏲', '◐', '◑'])
        || (title_names_agent
            && ["working", "thinking", "running"]
                .into_iter()
                .any(|needle| contains_ascii_case_insensitive(title, needle)))
    {
        return Some(AgentStatus::Working);
    }
    if title.starts_with('◇')
        || (title_names_agent
            && ["idle", "ready"]
                .into_iter()
                .any(|needle| contains_ascii_case_insensitive(title, needle)))
    {
        return Some(AgentStatus::Idle);
    }

    let text = screen_text.unwrap_or_default();
    let recent = || agent_status_screen_lines(text);
    // A verified completed-turn footer separates transcript history from live
    // controls. Old approval prose above it must not reopen a resolved wait.
    let live_lines = detect_agent_completion(screen_text)
        // A goal badge below the composer can coexist with live controls above it.
        .filter(|_| !recent().any(|line| line.contains("  Goal achieved (")))
        .and_then(|_| recent().position(is_agent_idle_prompt_line))
        .unwrap_or(12);
    let newest_blocked = recent().take(live_lines).position(|line| {
        let lowercase = line.to_ascii_lowercase();
        is_agent_usage_limit_status_line(line)
            || [
                "do you want to",
                "approve this",
                "approve command",
                "requires approval",
                "waiting for approval",
                "awaiting approval",
                "needs approval",
                "allow this",
                "permission to",
                "permission prompt",
                "requires permission",
                "continue?",
                "proceed?",
                "press enter to confirm or esc to cancel",
                "action required",
            ]
            .into_iter()
            .any(|needle| lowercase.contains(needle))
    });
    let newest_working = recent()
        .take(live_lines)
        .position(is_agent_working_status_line);
    match (newest_blocked, newest_working) {
        (Some(blocked), Some(working)) if working < blocked => return Some(AgentStatus::Working),
        (Some(_), _) => return Some(AgentStatus::Blocked),
        (None, Some(_)) => return Some(AgentStatus::Working),
        (None, None) => {}
    }
    // tmux keeps the remote OSC title in its bottom status row instead of
    // forwarding it. Codex's progress row disappears while streaming text,
    // but this title spinner remains until the turn ends. Require a live
    // agent composer so braille in ordinary terminal output is not activity.
    let tmux_title = recent().next().and_then(|line| {
        let (status, quoted_title) = line.trim().strip_prefix('[')?.split_once('"')?;
        if !status.contains('*') {
            return None;
        }
        quoted_title.split_once('"').map(|(title, _)| title)
    });
    if tmux_title.is_some_and(|title| title.chars().next().is_some_and(is_braille_spinner))
        && detect_agent_idle_name_from_signals(screen_text, None).is_some()
    {
        return Some(AgentStatus::Working);
    }
    if detect_agent_interruption(screen_text) {
        return Some(AgentStatus::Idle);
    }
    if recent().any(is_agent_idle_prompt_line) {
        return Some(AgentStatus::Idle);
    }
    None
}

fn is_agent_working_status_line(line: &str) -> bool {
    let decorated = line.trim_start() != trim_agent_status_prefix(line);
    let line = trim_agent_status_prefix(line);
    // Gemini puts its cancel timer on a separate row in narrow terminals.
    if line
        .strip_prefix("(esc to cancel, ")
        .and_then(|elapsed| elapsed.strip_suffix(')'))
        .is_some_and(|elapsed| {
            !elapsed.trim().is_empty()
                && elapsed.split_whitespace().all(|token| {
                    let bytes = token.as_bytes();
                    bytes.len() > 1
                        && matches!(bytes.last(), Some(b's' | b'm' | b'h'))
                        && bytes[..bytes.len() - 1].iter().all(u8::is_ascii_digit)
                })
        })
    {
        return true;
    }
    // Both TUIs use changing action labels, and Claude uses whimsical verbs.
    // Match the live clock/control shape, not an ever-growing verb dictionary.
    if decorated
        && line.find('(').is_some_and(|offset| {
            let rest = &line[offset..];
            (starts_with_elapsed_duration(rest)
                && (contains_ascii_case_insensitive(line, "esc to interrupt")
                    || contains_ascii_case_insensitive(line, "ctrl+c to stop")
                    || (line.contains("tokens") && (line.contains('↓') || line.contains('↑')))))
                || contains_ascii_case_insensitive(rest, "esc to cancel")
        })
    {
        return true;
    }
    [
        "working",
        "thinking",
        "processing",
        "processing…",
        "running tool",
        "executing",
    ]
    .into_iter()
    .any(|status| {
        strip_ascii_prefix_case_insensitive(line, status).is_some_and(|rest| {
            contains_ascii_case_insensitive(rest, "esc to interrupt")
                || contains_ascii_case_insensitive(rest, "ctrl+c to stop")
                || contains_ascii_case_insensitive(rest, "esc to cancel")
                || starts_with_elapsed_duration(rest)
        })
    })
}

fn starts_with_elapsed_duration(text: &str) -> bool {
    let Some(token) = text
        .trim_start()
        .strip_prefix('(')
        .and_then(|text| text.split_whitespace().next())
    else {
        return false;
    };
    let bytes = token.trim_end_matches(')').as_bytes();
    bytes.len() > 1
        && matches!(bytes.last().copied(), Some(b's' | b'm' | b'h'))
        && bytes[..bytes.len() - 1].iter().all(u8::is_ascii_digit)
}

pub fn tool_activity_text(tool_name: Option<&str>) -> String {
    let Some(tool_name) = tool_name.map(str::trim).filter(|name| {
        !name.is_empty()
            && name.chars().count() <= 48
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    }) else {
        return "Working".into();
    };
    format!("Using {tool_name}")
}

pub fn detect_agent_progress_text(screen_text: Option<&str>) -> Option<&str> {
    agent_status_screen_lines(screen_text?).find_map(|line| {
        is_agent_working_status_line(line).then(|| {
            let trimmed = trim_agent_status_prefix(line);
            trimmed
                .split("? for shortcuts")
                .next()
                .unwrap_or(trimmed)
                .trim()
        })
    })
}

pub fn detect_agent_usage_limit_text(screen_text: Option<&str>) -> Option<&str> {
    agent_status_screen_lines(screen_text?).find_map(|line| {
        let line = line.trim().trim_start_matches(['⚠', '⎿']).trim_start();
        is_agent_usage_limit_status_line(line).then_some(line)
    })
}

/// Retry controls in a recognized input frame. Missing controls can retract a
/// previous screen inference, but never resolve a native pending request.
pub struct AgentRetryScreen<'a> {
    pub context: Option<AgentWaitContext>,
    pub marker: &'a str,
}

pub fn detect_agent_retry_screen(screen_text: Option<&str>) -> Option<AgentRetryScreen<'_>> {
    const CANCELED: &str = "Automatic continue cancelled · /rate-limit-options to re-arm";
    let lines: Vec<_> = screen_text?.lines().collect();
    let prompt = lines.iter().rposition(|line| {
        line.strip_prefix('❯')
            .is_some_and(|rest| rest.chars().next().is_none_or(char::is_whitespace))
    })?;
    let separator = |line: &str| {
        let line = line.trim();
        line.chars().take(3).count() == 3 && line.chars().all(|ch| matches!(ch, '─' | '━'))
    };
    let top = (0..prompt).rfind(|i| !lines[*i].trim().is_empty())?;
    if !separator(lines[top]) {
        return None;
    }
    let bottom = (prompt + 1..lines.len()).find(|i| separator(lines[*i]))?;
    let automatic = AgentWaitContext {
        actor: AgentWaitActor::External,
        retry: AgentRetryState::Automatic,
    };
    let manual = AgentWaitContext {
        actor: AgentWaitActor::User,
        retry: AgentRetryState::Manual,
    };
    for line in lines[bottom + 1..].iter().rev().map(|line| line.trim()) {
        let line = line.trim_start_matches('⚠').trim_start();
        let automatic_control = line
            .strip_prefix("Continuing automatically ")
            .and_then(|rest| rest.split_once(" · Esc to cancel"))
            .or_else(|| {
                line.strip_prefix("Usage limit reached · continuing automatically ")
                    .and_then(|rest| rest.split_once(" · esc to cancel"))
            });
        if automatic_control.is_some_and(|(when, suffix)| {
            !when.trim().is_empty() && (suffix.is_empty() || suffix.starts_with(" · "))
        }) {
            return Some(AgentRetryScreen {
                context: Some(automatic),
                marker: line,
            });
        }
        if line == CANCELED
            || line
                .strip_suffix(CANCELED)
                .is_some_and(|prefix| prefix.starts_with("⏸ ") && prefix.ends_with("  "))
        {
            return Some(AgentRetryScreen {
                context: Some(manual),
                marker: CANCELED,
            });
        }
    }
    // Cancellation is also printed as the newest response, after the failed
    // turn footer. Older transcript messages cannot override current controls.
    if lines[..top]
        .iter()
        .rfind(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim().strip_prefix("⏺ ") == Some(CANCELED))
    {
        return Some(AgentRetryScreen {
            context: Some(manual),
            marker: CANCELED,
        });
    }
    Some(AgentRetryScreen {
        context: None,
        marker: "",
    })
}

/// Exclude editable composer text only when its surrounding TUI frame is known.
/// A selection marker alone is insufficient: approval menus use it too.
fn agent_status_screen_lines(text: &str) -> impl Iterator<Item = &str> {
    let lines: Vec<_> = text.lines().collect();
    let draft = lines
        .iter()
        .rposition(|line| {
            line.strip_prefix(['›', '❯'])
                .is_some_and(|rest| rest.chars().next().is_none_or(char::is_whitespace))
        })
        .and_then(|start| {
            let end = if lines[start].starts_with('›') {
                // The model/cwd row is outside the composer. Approval menus
                // instead end with their Enter/Escape controls.
                lines[start + 1..].iter().position(|line| {
                    line.starts_with("  ")
                        && line.split_once(" · ").is_some_and(|(model, cwd)| {
                            !model.trim().is_empty() && cwd.starts_with(['/', '~'])
                        })
                })?
            } else {
                let separator = |line: &&str| {
                    let line = line.trim();
                    line.chars().take(3).count() == 3
                        && line.chars().all(|ch| matches!(ch, '─' | '━'))
                };
                let above = lines[..start]
                    .iter()
                    .rfind(|line| !line.trim().is_empty())?;
                if !separator(above) {
                    return None;
                }
                lines[start + 1..].iter().position(separator)?
            };
            Some(start..start + 1 + end)
        });
    let metadata = draft
        .as_ref()
        .filter(|draft| lines[draft.start].starts_with('›'))
        .map(|draft| draft.end);
    // A visible interruption next to the composer also ends transcript status
    // evidence. This is not a lifecycle completion and cannot settle a new turn.
    let history_end = draft.as_ref().and_then(|draft| {
        let index = lines[..draft.start]
            .iter()
            .rposition(|line| !line.trim().is_empty())?;
        (lines[draft.start].starts_with('›')
            && lines[index].trim()
                == "■ Conversation interrupted - use /feedback if something went wrong")
            .then_some(index)
    });
    lines
        .into_iter()
        .enumerate()
        .rev()
        .map(move |(index, line)| {
            if metadata == Some(index) {
                // User-named sessions and paths are not status evidence. Keep
                // the explicit goal badge for the existing live-control guard.
                return line.find("  Goal achieved (").map_or("", |at| &line[at..]);
            }
            if history_end.is_some_and(|end| index < end) {
                return "";
            }
            if let Some(draft) = &draft {
                if index == draft.start {
                    return if line.starts_with('›') {
                        "›"
                    } else {
                        "❯"
                    };
                }
                if draft.contains(&index) {
                    return "";
                }
            }
            line
        })
        .filter(|line| !line.trim().is_empty())
        .take(12)
}

fn is_agent_usage_limit_status_line(line: &str) -> bool {
    let line = line.trim().trim_start_matches(['⚠', '⎿']).trim_start();
    ["usage limit reached", "you've hit your session limit"]
        .into_iter()
        .any(|text| strip_ascii_prefix_case_insensitive(line, text).is_some())
}

fn trim_agent_status_prefix(line: &str) -> &str {
    line.trim()
        .trim_start_matches(|ch| {
            matches!(
                ch,
                '•' | '◦' | '●' | '◉' | '·' | '*' | '✢' | '✳' | '✶' | '✻' | '✽' | '✦'
            ) || is_braille_spinner(ch)
        })
        .trim_start()
}

pub fn detect_agent_name_from_signals(
    screen_text: Option<&str>,
    osc_title: Option<&str>,
) -> Option<&'static str> {
    if let Some(name) = osc_title.and_then(detect_agent_name_from_surface_title) {
        return Some(name);
    }
    if let Some(text) = screen_text {
        for line in text.lines().rev().take(80) {
            if let Some(name) = detect_agent_name_from_screen_status_line(line) {
                return Some(name);
            }
        }
    }
    None
}

fn detect_agent_name_from_screen_status_line(line: &str) -> Option<&'static str> {
    if !line_has_agent_status_cue(line) {
        return None;
    }
    agent_name_in_text(line)
}

fn line_has_agent_status_cue(line: &str) -> bool {
    // Normalize once for all cues instead of scanning byte windows for each one.
    let lowercase = line.to_ascii_lowercase();
    [
        "action required",
        "needs input",
        "permission required",
        "needs permission",
        "approve this",
        "approve command",
        "requires approval",
        "waiting for approval",
        "awaiting approval",
        "needs approval",
        "permission prompt",
        "requires permission",
        "working",
        "thinking",
        "running tool",
        "executing",
        "idle",
    ]
    .into_iter()
    .any(|needle| lowercase.contains(needle))
}

fn agent_name_in_text(text: &str) -> Option<&'static str> {
    if contains_ascii_token(text, "opencode") || contains_ascii_phrase(text, "open code") {
        Some("opencode")
    } else if contains_ascii_token(text, "antigravity") || contains_ascii_token(text, "agy") {
        Some("antigravity")
    } else if contains_ascii_token(text, "claude") {
        Some("claude")
    } else if contains_ascii_token(text, "codex") {
        Some("codex")
    } else if contains_ascii_token(text, "cline") {
        Some("cline")
    } else if contains_ascii_token(text, "gemini") {
        Some("gemini")
    } else {
        None
    }
}

pub fn detect_agent_idle_name_from_signals(
    screen_text: Option<&str>,
    osc_title: Option<&str>,
) -> Option<&'static str> {
    let title_agent_name = osc_title.and_then(detect_agent_name_from_surface_title);
    let text = screen_text.unwrap_or_default();
    let recent = || {
        text.lines()
            .rev()
            .filter(|line| !line.trim().is_empty())
            .take(12)
    };
    let looks_like_agent_prompt = recent().any(is_agent_idle_prompt_line);
    if !looks_like_agent_prompt {
        return (screen_text.is_none() || text.trim().is_empty())
            .then_some(title_agent_name)
            .flatten();
    }
    // Codex's footer includes the user-named session, which can mention other agents.
    if recent().any(|line| {
        let line = line.trim();
        line == "›" || line.starts_with("› ")
    }) {
        return Some("codex");
    }
    // Nearest line to the composer wins. Scrollback above the prompt routinely
    // names other agents (`?? .claude/` in a git status inside a Codex pane),
    // and a wrong identity makes every later idle frame conflict with the
    // hook-owned presence.
    title_agent_name
        .or_else(|| recent().find_map(agent_name_in_text))
        .or_else(|| {
            let asks_anything =
                recent().any(|line| contains_ascii_case_insensitive(line, "ask anything"));
            let shows_commands =
                recent().any(|line| contains_ascii_case_insensitive(line, "ctrl+p commands"));
            (asks_anything && shows_commands).then_some("opencode")
        })
}

/// A completed-turn footer next to the live composer is stronger evidence
/// than a bare prompt (which also remains visible while working).
/// Keep this deliberately structural: arbitrary assistant prose is not a
/// lifecycle event, and a future unknown TUI format must fall back to hooks.
pub fn detect_agent_completion(screen_text: Option<&str>) -> Option<&'static str> {
    let lines: Vec<_> = screen_text?
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(12)
        .collect();
    let prompt = lines
        .iter()
        .position(|line| line.starts_with('›') || line.starts_with('❯'))?;
    // Codex goal mode puts completion in the model/cwd row below the
    // composer, including after a recap. Prose above the composer is not
    // activity evidence. Live progress and native waits still take priority.
    let goal_elapsed = lines[prompt]
        .starts_with('›')
        .then(|| {
            lines[..prompt]
                .iter()
                .find_map(|line| line.rsplit_once("  Goal achieved ("))
        })
        .flatten()
        .filter(|(prefix, _)| prefix.contains(" · "))
        .and_then(|(_, elapsed)| elapsed.strip_suffix(')'));
    let footer = lines
        .iter()
        .skip(prompt + 1)
        // Child results may arrive after the parent's completed-turn footer.
        // Skip only these rows; new prompts, progress, and waits end the search.
        .skip_while(|line| {
            lines[prompt].starts_with('›')
                && line
                    .strip_prefix("• Completed `/root/")
                    .and_then(|child| child.strip_suffix('`'))
                    .is_some_and(|child| !child.is_empty() && !child.contains('`'))
        })
        .find(|line| !line.chars().all(|c| matches!(c, '─' | '━' | ' ')))
        .copied()
        .unwrap_or_default();
    let (agent, elapsed) = if let Some(elapsed) = goal_elapsed {
        ("codex", elapsed)
    } else if let Some(rest) = footer
        .trim_start_matches('─')
        .trim_start()
        .strip_prefix("Worked for ")
    {
        if !lines[prompt].starts_with('›') {
            return None;
        }
        let elapsed = if footer.starts_with('─') {
            rest.trim_end_matches(['─', ' '])
        } else {
            // Timestamped footers require the model/cwd row below the composer.
            if !lines[..prompt].iter().any(|line| line.contains(" · ")) {
                return None;
            }
            let (elapsed, clock) = rest.split_once(" • ")?;
            if !is_agent_completion_clock(clock) {
                return None;
            }
            elapsed
        };
        ("codex", elapsed)
    } else {
        if !lines[prompt].starts_with('❯') || !footer.starts_with(['✢', '✳', '✶', '✻', '✽'])
        {
            return None;
        }
        let (_, elapsed) = footer.split_once(" for ")?;
        let elapsed = if let Some((elapsed, clock)) = elapsed.split_once(" · done ") {
            if !is_agent_completion_clock(clock) {
                return None;
            }
            elapsed
        } else {
            elapsed
        };
        ("claude", elapsed)
    };
    let mut tokens = elapsed.split_whitespace().peekable();
    if tokens.peek().is_none()
        || !tokens.all(|token| {
            let bytes = token.as_bytes();
            bytes.len() > 1
                && matches!(bytes.last(), Some(b's' | b'm' | b'h'))
                && bytes[..bytes.len() - 1].iter().all(u8::is_ascii_digit)
        })
    {
        return None;
    }
    Some(agent)
}

/// Claude's delegated response can return to the composer without a timed footer.
pub fn detect_claude_idle_prompt(screen_text: Option<&str>, osc_title: Option<&str>) -> bool {
    if !osc_title.is_some_and(|title| title.trim_start().starts_with("✳ "))
        || detect_agent_status_from_signals(screen_text, osc_title) != Some(AgentStatus::Idle)
    {
        return false;
    }
    let mut has_controls = false;
    for line in screen_text
        .unwrap_or_default()
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(12)
    {
        let line = line.trim();
        if line.starts_with('❯') {
            return has_controls && is_agent_idle_prompt_line(line);
        }
        has_controls |= line.contains("shift+tab to cycle") || line == "? for shortcuts";
    }
    false
}

fn is_agent_completion_clock(clock: &str) -> bool {
    let Some((time, period)) = clock.split_once(' ') else {
        return false;
    };
    let Some((hour, minute)) = time.split_once(':') else {
        return false;
    };
    matches!(period, "AM" | "PM")
        && (1..=2).contains(&hour.len())
        && minute.len() == 2
        && hour.bytes().all(|byte| byte.is_ascii_digit())
        && minute.bytes().all(|byte| byte.is_ascii_digit())
        && hour
            .parse::<u8>()
            .is_ok_and(|hour| (1..=12).contains(&hour))
        && minute.parse::<u8>().is_ok_and(|minute| minute < 60)
}

fn is_agent_idle_prompt_line(line: &str) -> bool {
    let line = line.trim();
    let is_shell_command = line.contains("\\n")
        || starts_with_ascii_case_insensitive(line, "printf ")
        || starts_with_ascii_case_insensitive(line, "echo ")
        || starts_with_ascii_case_insensitive(line, "clear;")
        || contains_ascii_case_insensitive(line, "; echo ");
    !is_shell_command
        && (line
            .strip_prefix('›')
            .or_else(|| line.strip_prefix('❯'))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            || contains_ascii_case_insensitive(line, "press / for commands")
            || contains_ascii_case_insensitive(line, "press / to")
            || contains_ascii_case_insensitive(line, "type /")
            || contains_ascii_case_insensitive(line, "ask anything")
            || contains_ascii_case_insensitive(line, "ask me anything")
            || contains_ascii_case_insensitive(line, "type your message")
            || contains_ascii_case_insensitive(line, "type your shell command"))
}

/// Claude does not emit its `Stop` hook when the user interrupts a turn.
/// Accept the visible interruption only until a newer prompt is submitted.
pub fn detect_agent_interruption(screen_text: Option<&str>) -> bool {
    for line in screen_text
        .unwrap_or_default()
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(12)
    {
        let line = line.trim();
        if line
            .strip_prefix('❯')
            .is_some_and(|prompt| !prompt.trim().is_empty())
        {
            return false;
        }
        if contains_ascii_case_insensitive(line, "interrupted · what should claude do instead?") {
            return true;
        }
    }
    false
}

/// The end of a Gemini or Cline response that sends no final hook.
pub fn detect_provider_turn_outcome(agent: &str, screen: &str) -> Option<AgentTurnOutcome> {
    // Stop at the newest submitted prompt; an earlier failure belongs to history.
    for line in screen
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let composer = line.contains("Type your message") || line.contains("Ask anything");
        if !composer && (line.starts_with("> ") || line.starts_with("❯ ")) {
            break;
        }
        if agent == "gemini" {
            if line.starts_with("✦ ") {
                break;
            }
            if line.starts_with("✕ ") {
                return Some(AgentTurnOutcome::Failed);
            }
            let text = line.trim_start_matches(['ℹ', '⚠', ' ']);
            if matches!(text, "Request cancelled." | "User cancelled the request.")
                || text.starts_with("Agent execution stopped:")
                || text.starts_with("Agent execution blocked:")
            {
                return Some(AgentTurnOutcome::Canceled);
            }
        }
        if agent == "cline" && line.starts_with("* Error:") {
            return Some(AgentTurnOutcome::Failed);
        }
    }
    None
}

fn detect_agent_name_from_surface_title(title: &str) -> Option<&'static str> {
    let title = title.trim_start();
    if starts_with_agent_title_token(title, "opencode")
        || starts_with_agent_title_token(title, "open code")
        || starts_with_ascii_case_insensitive(title, "oc |")
        || starts_with_ascii_case_insensitive(title, "oc|")
    {
        Some("opencode")
    } else if starts_with_agent_title_token(title, "antigravity")
        || starts_with_agent_title_token(title, "agy")
    {
        Some("antigravity")
    } else if starts_with_agent_title_token(title, "claude") {
        Some("claude")
    } else if starts_with_agent_title_token(title, "codex") {
        Some("codex")
    } else if starts_with_agent_title_token(title, "cline") {
        Some("cline")
    } else if starts_with_agent_title_token(title, "gemini")
        || starts_with_agent_title_token(title, "gemini-cli")
        || starts_with_gemini_dynamic_title(title)
    {
        Some("gemini")
    } else {
        None
    }
}

fn starts_with_gemini_dynamic_title(title: &str) -> bool {
    title.starts_with(['✦', '✋', '◇', '⏲'])
}

fn starts_with_agent_title_token(title: &str, token: &str) -> bool {
    let Some(rest) = strip_ascii_prefix_case_insensitive(title, token) else {
        return false;
    };
    match rest.chars().next() {
        None => true,
        Some('|' | ':') => true,
        Some(ch) => ch.is_whitespace(),
    }
}

fn contains_ascii_token(haystack: &str, needle: &str) -> bool {
    contains_ascii_phrase(haystack, needle)
}

fn contains_ascii_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .enumerate()
        .filter(|(_, candidate)| candidate.eq_ignore_ascii_case(needle.as_bytes()))
        .any(|(idx, _)| {
            let Some(before_text) = haystack.get(..idx) else {
                return false;
            };
            let Some(after_text) = haystack.get(idx + needle.len()..) else {
                return false;
            };
            let before = before_text.chars().next_back();
            let after = after_text.chars().next();
            is_agent_name_boundary(before) && is_agent_name_boundary(after)
        })
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    !needle.is_empty()
        && haystack
            .as_bytes()
            .windows(needle.len())
            .any(|candidate| candidate.eq_ignore_ascii_case(needle.as_bytes()))
}

fn starts_with_ascii_case_insensitive(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn strip_ascii_prefix_case_insensitive<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    starts_with_ascii_case_insensitive(text, prefix)
        .then(|| text.get(prefix.len()..))
        .flatten()
}

fn is_agent_name_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(ch) => !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'),
    }
}

fn is_braille_spinner(ch: char) -> bool {
    matches!(ch as u32, 0x2800..=0x28ff)
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
