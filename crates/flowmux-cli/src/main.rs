// SPDX-License-Identifier: GPL-3.0-or-later
//! `flowmux` — thin CLI client over the daemon IPC socket.
//!
//! Verb shape mirrors cmux's documented CLI so existing user automation
//! (scripts, Claude Code hooks, etc.) keeps working.

use anyhow::Context;
use clap::{Parser, Subcommand};
use flowmux_config::paths;
use flowmux_core::{
    NotificationId, NotificationLevel, PaneId, SplitDirection, SurfaceId, WorkspaceId,
};
use flowmux_ipc::{
    client::Client,
    protocol::{BrowserWaitCondition, Request, Response},
};
use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::str::FromStr;

use flowmux_cli::{agent, doctor, hook_install};
mod agent_relay;
mod agent_run;
mod app;
mod batch;
mod chat;
mod chat_io;
mod cmd_hooks;
mod cmd_ops;
mod hooks;
mod keys;
mod output;
mod program_status;
mod pty_tee;
mod recording;
mod request;
mod session_name;
use cmd_hooks::*;
use cmd_ops::*;
use hooks::pane_from_env;
use keys::*;
use output::*;
use request::*;

/// Read `FLOWMUX_WORKSPACE_ID` from the calling flowmux PTY.
fn workspace_from_env() -> Option<WorkspaceId> {
    std::env::var("FLOWMUX_WORKSPACE_ID")
        .ok()
        .as_deref()
        .and_then(|s| WorkspaceId::from_str(s).ok())
}

/// Resolve a pane argument: the explicit value if given, else the
/// `FLOWMUX_PANE_ID` of the calling pane. Errors when neither is set.
fn resolve_pane(pane: Option<PaneId>) -> anyhow::Result<PaneId> {
    pane.or_else(pane_from_env)
        .ok_or_else(|| anyhow::anyhow!("no pane: pass pane:<uuid> or set FLOWMUX_PANE_ID"))
}

fn resolve_workspace(workspace: Option<WorkspaceId>) -> anyhow::Result<WorkspaceId> {
    workspace.or_else(workspace_from_env).ok_or_else(|| {
        anyhow::anyhow!(
            "no workspace: pass --workspace workspace:<uuid> or set FLOWMUX_WORKSPACE_ID"
        )
    })
}

#[derive(Parser)]
#[command(
    name = "flowmux",
    version,
    about = "Terminal workspaces for AI coding agents",
    after_help = "Open the app with `flowmux`, or its welcome tour with: flowmux --first-screen"
)]
struct Cli {
    /// Override the daemon socket path. Defaults to `FLOWMUX_SOCKET_PATH`
    /// (injected by `flowmux` into every PTY) and falls back to the
    /// XDG runtime path. `FLOWMUX_SOCKET` is accepted as a legacy alias.
    #[arg(long, env = "FLOWMUX_SOCKET_PATH")]
    socket: Option<PathBuf>,

    /// Print structured JSON instead of the default human-readable form.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Internal: attach a terminal view to the same live Host process.
    #[command(hide = true)]
    AgentRelay(agent_relay::AgentRelayArgs),
    /// Daemon health probe.
    Ping,

    /// Print the calling agent's flowmux context (pane, surface,
    /// workspace, socket). Managed executions query the Host for their current
    /// verified view; ordinary terminals use the injected `FLOWMUX_*` variables.
    Identify {
        /// Resolve the exact live Codex session instead of inherited pane variables.
        #[arg(long, conflicts_with = "agent")]
        session: Option<String>,
        /// Verify a direct agent pane using socket credentials and process ancestry.
        #[arg(long)]
        agent: Option<String>,
    },

    /// Print what this flowmux build supports: the `browser` verb set
    /// and the explicitly-unsupported (CDP-only) features.
    Capabilities,

    /// Print the stable Claude Code session name for the calling tab.
    SessionName,

    /// Inspect the live workspace → pane → tab structure. Prints an
    /// indented tree (or `--json` for scripts).
    Tree,

    /// List live AI agents and their Claude Code messaging addresses.
    Agents {
        /// Explain status evidence, pending waits, and observed child work.
        #[arg(long)]
        explain: bool,
        /// Restrict the explanation to this exact tab surface.
        #[arg(long, requires = "explain")]
        surface: Option<SurfaceId>,
    },

    /// Workspace operations.
    Workspace {
        #[command(subcommand)]
        op: WorkspaceOp,
    },

    /// Open and manage SSH workspaces in this flowmux window.
    /// `ssh <host>` is shorthand for `ssh connect <host>`. For a host named
    /// like a subcommand (for example `status`), use `ssh connect status`.
    Ssh {
        #[command(subcommand)]
        op: SshOp,
    },

    /// Drive chat tabs: list, open, send, read, wait, stop and end. Messages
    /// appear in the visible chat; reads come from its saved history.
    Chat {
        #[command(subcommand)]
        op: chat::ChatOp,
    },

    /// Send a desktop notification attached to a pane.
    ///
    /// When `--pane` is omitted, the CLI reads `FLOWMUX_PANE_ID` from the
    /// calling PTY so notification clicks can return to that pane.
    /// Managed Agents send to their execution instead, including without a
    /// tab or GUI; omit `--pane` in that case.
    Notify {
        #[arg(long)]
        pane: Option<PaneId>,
        #[arg(long, default_value = "Terminal")]
        title: String,
        #[arg(long, default_value = "info", value_parser = ["info", "attention", "error"])]
        level: String,
        body: String,
    },

    /// Friendly helper for AI-agent hooks (Claude Code, OpenCode,
    /// Codex, Gemini, Cline). Fires a `TurnCompleted` toast titled with the agent
    /// name so flowmux's bell popover and the OS notification both say
    /// "Claude is ready" without the caller having to spell every flag.
    /// Like `Notify`, falls back to `FLOWMUX_PANE_ID` when `--pane` is
    /// omitted, so it works as a one-liner from a hook script.
    /// Managed Agents target their execution; this does not change turn state.
    NotifyComplete {
        /// Agent name. Used as the title prefix and exposed to the
        /// router as a category, e.g. "Claude", "Codex", "OpenCode".
        #[arg(long)]
        agent: String,
        /// Optional message — defaults to "task complete".
        #[arg(long)]
        message: Option<String>,
        /// Override the source pane (otherwise FLOWMUX_PANE_ID).
        #[arg(long)]
        pane: Option<PaneId>,
    },

    /// Inspect and manage flowmux notification state.
    Notifications {
        #[command(subcommand)]
        op: NotificationOp,
    },

    /// Split a pane.
    Split {
        pane: PaneId,
        #[arg(long, conflicts_with = "down")]
        right: bool,
        #[arg(long)]
        down: bool,
    },

    /// Launch a worker directly in a split of a Team workspace.
    TeamSpawn {
        pane: PaneId,
        #[arg(long)]
        cwd: PathBuf,
        #[arg(long)]
        shell: String,
        #[arg(long)]
        role: String,
    },

    /// Send keystrokes to a pane (escape sequences accepted).
    SendKeys { pane: PaneId, keys: String },

    /// tmux CLI compatibility bridge (Claude Code agent teams).
    /// Invoked by the `tmux` shim in the agent shim dir with the raw
    /// tmux argv; swarm sessions become workspaces, teammate panes
    /// become flowmux panes. Exits with the mirrored tmux status.
    #[command(hide = true)]
    TmuxCompat {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Send a single named key to a pane (`Enter`, `Tab`, `ArrowUp`, …,
    /// or one character). `--pane` falls back to `$FLOWMUX_PANE_ID`. For
    /// raw or multi-byte input use `send-keys`.
    SendKey {
        key: String,
        #[arg(long)]
        pane: Option<PaneId>,
    },

    /// Print a terminal pane's buffer text (`pane:<uuid>` or bare uuid;
    /// falls back to `$FLOWMUX_PANE_ID`).
    ReadScreen { pane: Option<PaneId> },
    /// tmux-compatible alias for `read-screen`.
    CapturePane { pane: Option<PaneId> },
    /// tmux-compatible alias for `tree`.
    ListPanes,
    /// tmux-compatible alias for `focus-pane`.
    SelectPane { pane: PaneId },
    /// Resize a pane's parent split to an absolute first-child ratio.
    ResizePane {
        pane: PaneId,
        #[arg(long)]
        ratio: f32,
    },

    /// Grab keyboard focus for a pane (falls back to `$FLOWMUX_PANE_ID`).
    ///
    /// A pane in a background workspace is remembered for that workspace's
    /// next activation; the visible workspace keeps keyboard focus.
    FocusPane { pane: Option<PaneId> },

    /// Close a pane (falls back to `$FLOWMUX_PANE_ID`). Refuses to close
    /// a workspace's last pane.
    ClosePane { pane: Option<PaneId> },

    /// Make a tab the active one in its pane. `--pane` falls back to
    /// `$FLOWMUX_PANE_ID`.
    ///
    /// A pane in a background workspace switches tabs without taking
    /// keyboard focus from the visible workspace.
    FocusTab {
        surface: SurfaceId,
        #[arg(long)]
        pane: Option<PaneId>,
    },

    /// Close a tab. `--pane` falls back to `$FLOWMUX_PANE_ID`. Refuses
    /// to close the last tab of a workspace's last pane.
    CloseTab {
        surface: SurfaceId,
        #[arg(long)]
        pane: Option<PaneId>,
    },

    /// Open a terminal tab in a workspace. `--workspace` falls back to
    /// `$FLOWMUX_WORKSPACE_ID`.
    NewTab {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long)]
        shell: Option<String>,
    },

    /// In-app browser automation: `flowmux browser <op> …`. This is the
    /// documented agent-facing surface (see `AGENTS.md`). The older
    /// hyphenated `browser-*` commands remain as hidden compatibility
    /// aliases.
    Browser {
        /// Pin the operation to this browser tab, even when another tab is active.
        #[arg(long, global = true)]
        surface: Option<SurfaceId>,
        /// Owning task ID returned by browser control start.
        #[arg(long, global = true)]
        task: Option<uuid::Uuid>,
        #[command(flatten)]
        receipt: ReceiptArgs,
        #[command(subcommand)]
        op: BrowserOp,
    },

    /// Pipe a byte stream through the OSC parser and forward each
    /// notification to the daemon. Useful for wiring agent hooks:
    ///
    ///   tail -f ~/.claude/log | flowmux notify-stream
    NotifyStream {
        /// Optional pane id to attribute notifications to.
        #[arg(long)]
        pane: Option<PaneId>,
    },

    /// Internal: PTY-tee proxy used by the GUI as a transparent
    /// wrapper around the user's shell.
    ///
    /// Forks the child argv on an inner PTY, pumps bytes between the
    /// outer terminal pane and the inner shell, snoops every
    /// inner→outer byte through the OSC parser so OSC 9 / 99 / 777
    /// notifications reach `Request::Notify`, and coalesces output into
    /// `Request::TerminalOutput` so background Agent state does not depend on
    /// a GUI terminal signal.
    ///
    /// Hidden because end users should never invoke it directly —
    /// `GhosttyPane::spawn` wraps the shell with it automatically.
    #[command(name = "pty-tee", alias = "ssh-pty-tee", hide = true)]
    PtyTee {
        /// Pane id this terminal belongs to. Forwarded as the
        /// notification's `pane` so the bell-popover click router can
        /// focus the right pane.
        #[arg(long)]
        pane: Option<PaneId>,
        /// Surface (tab) id inside `pane`. Lets the router switch
        /// tabs when the user is currently looking at a sibling.
        #[arg(long)]
        surface: Option<SurfaceId>,
        /// Argv of the user's shell (everything after `--`).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, num_args = 1..)]
        argv: Vec<OsString>,
    },

    /// Open a workspace with N panes, each running `claude`.
    /// Mirrors cmux's `claude-teams` launcher.
    ClaudeTeams {
        /// Number of teammate panes (1..=8).
        #[arg(long, default_value_t = 4)]
        count: u8,
        /// Workspace root. Defaults to the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Arguments forwarded to `claude` in each pane.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    // ---- Compatibility aliases ----
    // The hyphenated `browser-*` commands below predate the documented
    // `flowmux browser <op>` namespace (see `BrowserOp`). They are kept
    // working but hidden from `--help` so existing scripts/hooks that
    // call them do not break.
    /// Take a JSON snapshot of the page in a browser pane.
    #[command(hide = true)]
    BrowserSnapshot { pane: PaneId },

    /// Run JS in a browser pane and print the result.
    #[command(hide = true)]
    BrowserEval { pane: PaneId, source: String },

    /// Navigate a browser pane to a new URL.
    #[command(hide = true)]
    BrowserNavigate { pane: PaneId, url: String },
    /// Move a browser pane backward in session history.
    #[command(hide = true)]
    BrowserBack { pane: PaneId },
    /// Move a browser pane forward in session history.
    #[command(hide = true)]
    BrowserForward { pane: PaneId },
    /// Reload the current page in a browser pane.
    #[command(hide = true)]
    BrowserReload { pane: PaneId },
    /// Print the current URL of a browser pane.
    #[command(hide = true)]
    BrowserUrl { pane: PaneId },
    /// Print the current page title of a browser pane.
    #[command(hide = true)]
    BrowserTitle { pane: PaneId },
    /// Click an element by its ref id (from a snapshot).
    #[command(hide = true)]
    BrowserClick { pane: PaneId, target: String },
    /// Fill an input/textarea by ref id with `value`.
    #[command(hide = true)]
    BrowserFill {
        pane: PaneId,
        target: String,
        value: String,
    },
    /// Select a `<select>` option by value or visible text.
    #[command(hide = true)]
    BrowserSelect {
        pane: PaneId,
        target: String,
        value: String,
    },
    /// Scroll an element into view, then offset the viewport by (x, y).
    #[command(hide = true)]
    BrowserScroll {
        pane: PaneId,
        target: String,
        x: i32,
        y: i32,
    },
    /// Type literal text into the active element of a browser pane.
    #[command(hide = true)]
    BrowserType { pane: PaneId, text: String },
    /// Press a single named key (Enter, Tab, ArrowDown, …).
    #[command(hide = true)]
    BrowserPress { pane: PaneId, key: String },
    /// Read innerText of an element.
    #[command(hide = true)]
    BrowserText { pane: PaneId, target: String },
    /// Read .value of an input/textarea/select.
    #[command(hide = true)]
    BrowserValue { pane: PaneId, target: String },
    /// Read an attribute (`href`, `id`, `class`, …) of an element.
    #[command(hide = true)]
    BrowserAttr {
        pane: PaneId,
        target: String,
        name: String,
    },

    /// Reserved CLI cookie import. Use the browser tab's Import cookies button
    /// to select a source profile and approve access for the current site.
    ImportCookies {
        /// Browser slug. Firefox supports extraction; Chromium-family sources
        /// currently support profile detection only.
        #[arg(long)]
        from: String,
        /// Optional domain substring filter.
        #[arg(long)]
        domain: Option<String>,
    },

    /// List known host-browser sources and detected profiles.
    ListBrowsers,

    /// Theme management.
    Theme {
        #[command(subcommand)]
        op: ThemeOp,
    },

    /// Open managed Agent executions or install and inspect local agent skills.
    Agent {
        #[command(subcommand)]
        op: AgentOp,
    },

    /// Hook glue between agent CLIs and flowmux's notification system.
    /// `flowmux hooks setup` registers entries with each supported
    /// agent so its lifecycle events route into flowmux. The other
    /// subcommands are invoked by the agents themselves at runtime
    /// (Claude Code's `Stop` hook, Codex's `hooks.json`, etc).
    Hooks {
        #[command(subcommand)]
        op: HooksOp,
    },

    /// Audit every flowmux ↔ host integration in one place: AI-agent
    /// SKILL files, AI-agent lifecycle hooks (Claude / Codex /
    /// OpenCode / Gemini / Antigravity), the in-app browser data dir, host browsers visible to
    /// the cookie importer, and the daemon socket. Read-only — use
    /// `flowmux fix` to repair the rows tagged `fix`.
    Doctor,

    /// Re-install / refresh every flowmux-managed integration the
    /// `doctor` would flag. Idempotent: a row that's already correct
    /// is a no-op. Skips agents whose home directory is missing, so
    /// it's safe to re-run after installing Claude / Codex / OpenCode / Gemini / Cline /
    /// Antigravity
    /// for the first time.
    Fix,
}

/// Notification listing, navigation, and read-state operations.
#[derive(Subcommand)]
enum NotificationOp {
    /// List notifications, oldest first.
    List {
        /// Only show unread notifications.
        #[arg(long)]
        unread: bool,
    },

    /// Mark a notification read and focus its source pane when known.
    Open { id: NotificationId },

    /// Open the oldest unread notification.
    #[command(name = "jump-to-unread")]
    JumpToUnread,

    /// Mark one notification as read without focusing its source pane.
    #[command(name = "mark-read")]
    MarkRead { id: NotificationId },

    /// Clear all notifications.
    Clear,
}

#[derive(Subcommand)]
enum FileChooserAction {
    Status,
    Select {
        id: String,
        #[arg(required = true, num_args = 1..)]
        paths: Vec<PathBuf>,
        /// Explicit directory scope for files provided to the page (symlinks cannot escape it).
        #[arg(long)]
        root: PathBuf,
    },
    Cancel {
        id: String,
    },
}

#[derive(Subcommand)]
enum DialogAction {
    Status,
    Accept {
        id: String,
        #[arg(long)]
        text: Option<String>,
    },
    Dismiss {
        id: String,
    },
}

#[derive(Subcommand)]
enum DownloadAction {
    List,
    Cancel {
        id: u64,
    },
    /// Set an existing directory for subsequent downloads in this tab.
    Directory {
        path: PathBuf,
    },
}

#[derive(clap::Args, Default)]
#[group(id = "receipt_options", multiple = true)]
struct ReceiptArgs {
    /// Return observed events and distinguish delivered input from a confirmed outcome.
    #[arg(long = "receipt", global = true)]
    enabled: bool,
    #[arg(
        long,
        global = true,
        requires = "enabled",
        conflicts_with = "expect_url"
    )]
    expect_text: Option<String>,
    #[arg(long, global = true, requires = "enabled")]
    expect_url: Option<String>,
    /// Typed outcome JSON: UrlExact, ElementState, Value, TextChanged, ValueChanged, PopupReady or DownloadComplete.
    #[arg(long = "expect", global = true, requires = "enabled", conflicts_with_all = ["expect_text", "expect_url"])]
    expectation: Option<String>,
    #[arg(long, global = true, default_value_t = 5000, value_parser = clap::value_parser!(u64).range(1..=60000))]
    outcome_timeout_ms: u64,
}

#[derive(clap::Args, Clone, Copy, Default)]
struct LoadArgs {
    /// Return after the replacing document finishes loading, with its URL and title.
    #[arg(long)]
    wait: bool,
    /// Load deadline for --wait; a timeout reports `loaded: false` and does not retry.
    #[arg(long, requires = "wait", default_value_t = 15_000, value_parser = clap::value_parser!(u64).range(1..=120_000))]
    timeout_ms: u64,
}

#[derive(clap::Args, Default)]
struct InspectArgs {
    /// Omit duplicate Markdown and per-element selectors from the returned JSON.
    /// Complete refs, page text, states and frame/shadow paths are retained.
    #[arg(long, conflicts_with = "enabled")]
    compact: bool,
    /// Compact output plus shorter refs, only non-default states as a list, control
    /// values/options and scroll position; --max-chars counts only printed data.
    #[arg(long, conflicts_with_all = ["compact", "enabled"])]
    dense: bool,
    #[arg(long)]
    role: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    text: Option<String>,
    #[arg(long)]
    placeholder: Option<String>,
    /// Restrict to descendants of a ref from the previous snapshot.
    #[arg(long)]
    within: Option<String>,
    #[arg(long)]
    exact: bool,
    #[arg(long)]
    interactive: bool,
    #[arg(long)]
    viewport: bool,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=2000))]
    max_nodes: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1024..=262144))]
    max_chars: Option<u32>,
}

#[derive(Subcommand)]
enum BrowserOp {
    /// Describe the owning task. Empty strings clear individual details.
    Task {
        pane: PaneId,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        step: Option<String>,
        #[arg(long)]
        waiting: Option<String>,
        #[arg(long)]
        user_action: Option<String>,
    },
    /// Apply up to 20 ref-based form fields from JSON, without submitting.
    Form { pane: PaneId, fields: String },
    /// Start, inspect, hand off or end a task in this tab. Continue is a user UI action.
    Control {
        pane: PaneId,
        #[arg(value_parser = ["start", "status", "handoff", "pause", "stop", "finish"])]
        action: String,
    },
    /// Record sampled viewport frames to an MP4 (requires ffmpeg).
    Record {
        pane: PaneId,
        path: PathBuf,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..=60))]
        seconds: u64,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=10))]
        fps: u32,
    },
    /// Inspect or answer a page's pending file chooser.
    FileChooser {
        pane: PaneId,
        #[command(subcommand)]
        action: FileChooserAction,
    },
    /// Inspect or answer the current page alert, confirm, or prompt.
    Dialog {
        pane: PaneId,
        #[command(subcommand)]
        action: DialogAction,
    },
    /// Inspect downloads, cancel one, or choose this tab's download directory.
    Download {
        pane: PaneId,
        #[command(subcommand)]
        action: DownloadAction,
    },
    /// Control an audio/video element by snapshot ref and return its state.
    Media {
        pane: PaneId,
        target: String,
        #[command(subcommand)]
        action: MediaAction,
    },
    /// Open URL in an in-app browser tab, reusing a right-sibling browser
    /// pane when available. Otherwise split beside the calling pane (or the
    /// focused pane outside flowmux); the default split direction is right.
    Open {
        url: String,
        /// Source pane. Defaults to the live Codex session, then FLOWMUX_PANE_ID
        /// outside Codex. An unresolved Codex session returns an error.
        #[arg(long)]
        pane: Option<PaneId>,
        #[arg(long, conflicts_with = "down")]
        right: bool,
        #[arg(long)]
        down: bool,
    },
    /// Take a JSON snapshot of the page. Markdown tree + refs map; the
    /// live DOM is never modified.
    #[command(visible_alias = "find")]
    Snapshot {
        pane: PaneId,
        #[command(flatten)]
        options: InspectArgs,
    },
    /// Diagnose this live tab's native input, capture, media and recording support.
    Diagnose { pane: PaneId },
    /// Run JS in a browser pane and print the result; `-` reads the script from stdin.
    Eval { pane: PaneId, source: String },
    /// Run an async JS function body (use return for its result); `-` reads it from stdin.
    EvalAsync {
        pane: PaneId,
        body: String,
        #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u32).range(1..))]
        timeout_ms: u32,
    },
    /// Navigate a browser pane to a new URL.
    Navigate {
        pane: PaneId,
        url: String,
        #[command(flatten)]
        load: LoadArgs,
    },
    /// Move a browser pane backward in session history.
    Back {
        pane: PaneId,
        #[command(flatten)]
        load: LoadArgs,
    },
    /// Move a browser pane forward in session history.
    Forward {
        pane: PaneId,
        #[command(flatten)]
        load: LoadArgs,
    },
    /// Reload the current page in a browser pane.
    Reload {
        pane: PaneId,
        #[command(flatten)]
        load: LoadArgs,
    },
    /// Print the current URL of a browser pane.
    Url { pane: PaneId },
    /// Print the current page title of a browser pane.
    Title { pane: PaneId },
    /// Drag the left pointer between two CSS viewport coordinates.
    Drag {
        pane: PaneId,
        #[arg(allow_hyphen_values = true)]
        from_x: f64,
        #[arg(allow_hyphen_values = true)]
        from_y: f64,
        #[arg(allow_hyphen_values = true)]
        to_x: f64,
        #[arg(allow_hyphen_values = true)]
        to_y: f64,
    },
    /// Send native pointer input at CSS viewport coordinates (click, dblclick, hover).
    Pointer {
        pane: PaneId,
        #[arg(value_parser = ["click", "dblclick", "hover"])]
        action: String,
        #[arg(allow_hyphen_values = true)]
        x: f64,
        #[arg(allow_hyphen_values = true)]
        y: f64,
    },
    /// Click an element by ref id (from a snapshot).
    Click { pane: PaneId, target: String },
    /// Fill an input/textarea by ref id with `value`.
    Fill {
        pane: PaneId,
        target: String,
        value: String,
    },
    /// Select a `<select>` option by value or visible text.
    Select {
        pane: PaneId,
        target: String,
        value: String,
    },
    /// Scroll an element into view, then offset the viewport by (x, y), or
    /// scroll by viewport heights with --pages.
    Scroll {
        pane: PaneId,
        #[arg(required_unless_present = "pages")]
        target: Option<String>,
        #[arg(required_unless_present = "pages")]
        x: Option<i32>,
        #[arg(required_unless_present = "pages")]
        y: Option<i32>,
        /// Viewport heights to scroll; negative scrolls up. Replaces REF X Y.
        #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["target", "x", "y"])]
        pages: Option<f64>,
        /// With --pages, scroll this ref's nearest scroll container instead of the page.
        #[arg(long, requires = "pages")]
        within: Option<String>,
    },
    /// Type literal text into the active element of a browser pane.
    Type { pane: PaneId, text: String },
    /// Press a single named key (Enter, Tab, ArrowDown, …).
    Press { pane: PaneId, key: String },
    /// Read innerText of an element.
    Text { pane: PaneId, target: String },
    /// Read .value of an input/textarea/select.
    Value { pane: PaneId, target: String },
    /// Read an attribute (`href`, `id`, `class`, …) of an element.
    Attr {
        pane: PaneId,
        target: String,
        name: String,
    },
    /// Double-click an element by ref id.
    #[command(name = "dblclick")]
    DblClick { pane: PaneId, target: String },
    /// Hover the pointer over an element by ref id.
    Hover { pane: PaneId, target: String },
    /// Focus an element by ref id.
    Focus { pane: PaneId, target: String },
    /// Blur (unfocus) an element by ref id.
    Blur { pane: PaneId, target: String },
    /// Check a checkbox/radio by ref id.
    Check { pane: PaneId, target: String },
    /// Uncheck a checkbox by ref id.
    Uncheck { pane: PaneId, target: String },
    /// Print `true`/`false` for an element's visibility.
    IsVisible { pane: PaneId, target: String },
    /// Print `true`/`false` for whether an element is enabled.
    IsEnabled { pane: PaneId, target: String },
    /// Print `true`/`false` for whether a checkbox/radio is checked.
    IsChecked { pane: PaneId, target: String },
    /// Poll until a page condition is true. Network-idle waits are not supported.
    #[command(group(
        clap::ArgGroup::new("condition")
            .required(true)
            .args(["selector", "text", "url", "ready_state", "js", "typed"])
    ))]
    Wait {
        pane: PaneId,
        /// Typed condition JSON (same format as --expect).
        #[arg(long = "condition")]
        typed: Option<String>,
        /// CSS selector that must resolve to at least one element.
        #[arg(long)]
        selector: Option<String>,
        /// Text that must appear in document.body.innerText.
        #[arg(long)]
        text: Option<String>,
        /// Substring that must appear in location.href.
        #[arg(long)]
        url: Option<String>,
        /// Required document.readyState value (loading, interactive, complete).
        #[arg(long)]
        ready_state: Option<String>,
        /// JavaScript expression or function body that evaluates truthy.
        #[arg(long)]
        js: Option<String>,
        /// Maximum wait time in milliseconds.
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        /// Poll interval in milliseconds.
        #[arg(long, default_value_t = 100)]
        poll_ms: u64,
    },
    /// Save the visible browser viewport to a PNG file.
    Screenshot {
        pane: PaneId,
        path: PathBuf,
        /// Capture the entire document without scrolling the page.
        #[arg(long)]
        full_page: bool,
        /// Capture the bounds of an element from the latest snapshot.
        #[arg(long, conflicts_with = "full_page")]
        element: Option<String>,
    },
    /// Count elements matching a CSS selector.
    Count { pane: PaneId, selector: String },
    /// Read rendered page text as Markdown-like lines, in chunks. Read-only:
    /// it does not replace snapshot refs.
    Read {
        pane: PaneId,
        /// Read only inside this ref from the latest snapshot.
        #[arg(long)]
        within: Option<String>,
        /// Start offset; use a previous result's `next_offset`.
        #[arg(long, default_value_t = 0)]
        offset: u32,
        #[arg(long, default_value_t = 16_000, value_parser = clap::value_parser!(u32).range(256..=262_144))]
        max_chars: u32,
        /// Write links as [text](absolute URL).
        #[arg(long)]
        links: bool,
    },
    /// List visible links with their text and absolute URLs.
    Links {
        pane: PaneId,
        #[arg(long)]
        within: Option<String>,
        /// Keep links whose text or URL contains this text (case-insensitive).
        #[arg(long = "match")]
        matching: Option<String>,
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=2000))]
        max: u32,
    },
    /// Search rendered page text by line; match offsets work with `read --offset`.
    Grep {
        pane: PaneId,
        #[arg(allow_hyphen_values = true)]
        pattern: String,
        /// Treat the pattern as a JavaScript regular expression.
        #[arg(long)]
        regex: bool,
        #[arg(long, short = 'i')]
        ignore_case: bool,
        /// Lines of context before and after each match.
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=10))]
        context: u32,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=500))]
        max: u32,
        #[arg(long)]
        within: Option<String>,
    },
    /// List elements matching a CSS selector with their text and chosen attributes.
    Query {
        pane: PaneId,
        selector: String,
        /// Comma-separated attributes; `value` and `href` read the live properties.
        #[arg(long, value_delimiter = ',')]
        attrs: Vec<String>,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=1000))]
        max: u32,
        #[arg(long)]
        within: Option<String>,
    },
    /// List the options of a select, a datalist input or a listbox ref.
    Options { pane: PaneId, target: String },
    /// Run 1-20 browser commands in order. STEPS is a JSON array of argument
    /// arrays without the pane, or `-` to read it from stdin, e.g.
    /// '[["fill","REF","text"],["press","Enter"],["wait","--text","Done"]]'.
    /// Stops at the first error, unmet wait, dialog, popup, control change or
    /// document change; later steps report not_run. Nothing is retried.
    Run { pane: PaneId, steps: String },
}

#[derive(Subcommand)]
enum MediaAction {
    Status,
    Play,
    Pause,
    Seek { seconds: f64 },
    Mute,
    Unmute,
}

#[derive(Subcommand)]
enum AgentOp {
    /// Start an agent in the background Host and open its live view.
    Run(agent_run::AgentRunArgs),
    /// List live Host PTYs or attach one to this terminal without restarting it.
    Handoff {
        /// Host instance ID. Omit to list both agents and ordinary hosted shells.
        instance: Option<flowmux_core::AgentInstanceId>,
        /// Explicitly transfer input from an existing view after the first frame.
        #[arg(long, requires = "instance")]
        r#move: bool,
        /// Use this existing Agent Host only. Never starts or stops a daemon.
        #[arg(long)]
        host_socket: Option<PathBuf>,
    },
    /// List Host executions, including agents without an open tab.
    Ls,
    /// Send Ctrl+C to an existing execution; the provider may interrupt work or exit.
    Interrupt {
        instance: flowmux_core::AgentInstanceId,
    },
    /// Stop an existing execution and its owned children. Work in progress may be lost.
    Terminate {
        instance: flowmux_core::AgentInstanceId,
        /// Force only after a normal termination request has timed out (5 seconds).
        #[arg(long)]
        force: bool,
    },
    /// Stop every execution of the selected Agent Host. Work in progress may be lost.
    StopHost {
        /// Target this exact Host socket. Defaults to this build's Host.
        #[arg(long)]
        host_socket: Option<PathBuf>,
        /// Force only after a normal stop request has timed out (5 seconds).
        #[arg(long)]
        force: bool,
    },
    /// Open an existing Host execution in a pane, preserving its process.
    Open {
        instance: flowmux_core::AgentInstanceId,
        #[arg(long)]
        pane: Option<PaneId>,
    },
    /// Mirror the embedded SKILL.md into each supported agent's
    /// user-level location. Idempotent: a no-op when the file is
    /// already up to date. Fails on existing-but-different files
    /// unless `--force` is set.
    Install {
        /// Limit installation to one agent. Repeat the flag to pick
        /// multiple. Omit to install for all known agents.
        #[arg(long, value_parser = ["claude-code", "opencode", "codex", "cline", "antigravity", "agy", "gemini"])]
        agent: Vec<String>,
        /// Product skill to manage; defaults to the browser skill.
        #[arg(long, default_value = "flowmux-browser", value_parser = ["flowmux-browser", "flowmux-team"])]
        skill: String,
        /// Back up and replace drifted files instead of erroring.
        #[arg(long)]
        force: bool,
    },
    /// Report whether each agent's expected file is present and
    /// matches the bundled SKILL. Exit code is 0 only when every
    /// checked target is `ok`.
    Doctor {
        #[arg(long, value_parser = ["claude-code", "opencode", "codex", "cline", "antigravity", "agy", "gemini"])]
        agent: Vec<String>,
        /// Product skill to manage; defaults to the browser skill.
        #[arg(long, default_value = "flowmux-browser", value_parser = ["flowmux-browser", "flowmux-team"])]
        skill: String,
    },
    /// Remove flowmux's SKILL and wrapper shim for each agent. The agent's
    /// own files are left untouched.
    Uninstall {
        #[arg(long, value_parser = ["claude-code", "opencode", "codex", "cline", "antigravity", "agy", "gemini"])]
        agent: Vec<String>,
        /// Product skill to manage; defaults to the browser skill.
        #[arg(long, default_value = "flowmux-browser", value_parser = ["flowmux-browser", "flowmux-team"])]
        skill: String,
        /// Remove only the skill, preserving agent and tmux wrapper shims.
        #[arg(long)]
        skills_only: bool,
    },
}

#[derive(Subcommand)]
enum ThemeOp {
    /// Show where flowmux looks for its theme file and whether it exists.
    Path,
    /// Copy a theme file into `$XDG_CONFIG_HOME/flowmux/theme`. Accepts
    /// any file in flowmux's `key = value` theme format (the same shape
    /// as `resources/themes/example.theme`).
    Import {
        /// Source file path.
        src: PathBuf,
    },
}

#[derive(Subcommand)]
enum HooksOp {
    /// Refresh existing Flowmux agent wrappers, including legacy PATH wrappers.
    /// Does not install missing integrations or change provider settings/hooks.
    RefreshShims,
    /// Install / refresh hook entries for every supported agent. Run
    /// once after `flowmux` is installed; safe to re-run after agent
    /// upgrades. Skips agents whose home directory is missing.
    Setup {
        /// Limit installation to specific agents. Omit to do all.
        #[arg(long, value_parser = ["claude", "codex", "opencode", "gemini", "antigravity", "cline"])]
        agent: Vec<String>,
        /// Executable for the installed hook commands. Defaults to the running
        /// `flowmuxctl` binary, falling back to `flowmux` on PATH.
        #[arg(long)]
        flowmux_bin: Option<String>,
    },
    /// Remove flowmux's hook entries from every supported agent.
    Uninstall {
        #[arg(long, value_parser = ["claude", "codex", "opencode", "gemini", "antigravity", "cline"])]
        agent: Vec<String>,
    },
    /// Print which agent config files flowmux currently owns hook
    /// entries in.
    Doctor,

    /// Claude Code lifecycle hook handler. Invoked by Claude Code via
    /// `~/.claude/settings.json` `hooks.<event>` after `flowmux hooks
    /// setup`. Reads stdin JSON, fires a desktop notification.
    Claude {
        /// Explicit source pane for Flatpak hook commands whose environment is
        /// filtered while crossing back into the Flowmux sandbox.
        #[arg(long, global = true)]
        pane: Option<PaneId>,
        /// Explicit source tab surface; falls back to FLOWMUX_SURFACE_ID.
        #[arg(long, global = true)]
        surface: Option<SurfaceId>,
        #[command(subcommand)]
        event: ClaudeHookEvent,
    },
    /// Codex CLI lifecycle hook handler. Invoked by native entries in
    /// `~/.codex/hooks.json`; a trailing JSON argument remains accepted
    /// for legacy notify invocations during upgrade.
    Codex {
        #[command(subcommand)]
        event: AgentHookEvent,
    },
    /// OpenCode lifecycle hook handler. Invoked by the OpenCode
    /// `flowmux-session` plugin after `flowmux hooks setup`.
    Opencode {
        #[command(subcommand)]
        event: AgentHookEvent,
    },
    /// Gemini CLI lifecycle hook handler. Invoked from the official
    /// `~/.gemini/settings.json` hooks installed by flowmux.
    Gemini {
        #[command(subcommand)]
        event: AgentHookEvent,
    },
    /// Antigravity lifecycle hook handler. Invoked from flowmux's owned
    /// `~/.gemini/config/plugins/flowmux/hooks.json` plugin.
    Antigravity {
        #[command(subcommand)]
        event: AgentHookEvent,
    },
    /// Cline lifecycle hook handler. Uses the same generic event
    /// shape as Codex/OpenCode when a caller wires Cline to flowmux.
    #[command(hide = true)]
    Cline {
        #[command(subcommand)]
        event: AgentHookEvent,
    },
}

#[derive(Subcommand)]
enum ClaudeHookEvent {
    /// Claude has finished a turn / its agent loop is idle.
    Stop,
    /// Claude's turn ended because an API request failed.
    StopFailure,
    /// Claude needs the user (permission prompt, plan summary, …).
    Notification,
    /// Claude is presenting an immediate tool permission decision.
    PermissionRequest,
    /// New session started — registers the agent's presence (and PID
    /// from the wrapper shim) so its activity can be tracked.
    SessionStart,
    /// Session ended — clears the agent presence for this surface.
    SessionEnd,
    /// Claude is about to call a tool — reports activity or an input wait.
    PreToolUse,
    /// Claude finished a tool — clears a resolved input/permission wait.
    PostToolUse,
    /// Every tool in the current parallel batch has resolved.
    PostToolBatch,
    /// Claude's tool failed after permission resolution; reasoning resumes.
    PostToolUseFailure,
    /// Claude auto-denied a tool and resumed reasoning without user input.
    PermissionDenied,
    /// User submitted a prompt — marks the agent Running.
    PromptSubmit,
}

/// Pane, surface and payload shared by every agent hook event. The flags
/// follow the event subcommand (`hooks codex stop --pane=…`).
#[derive(clap::Args, Debug)]
struct HookArgs {
    /// Source pane id. The Flatpak OpenCode plugin passes this
    /// explicitly because `flatpak run` resets env to a minimal
    /// sandbox set, dropping FLOWMUX_PANE_ID before it reaches the
    /// in-sandbox CLI. Falls back to FLOWMUX_PANE_ID when omitted
    /// so non-sandboxed callers still work without changes.
    #[arg(long)]
    pane: Option<PaneId>,
    /// Source surface (tab) id. Same flatpak-boundary motivation
    /// as `--pane`; falls back to FLOWMUX_SURFACE_ID.
    #[arg(long)]
    surface: Option<SurfaceId>,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Subcommand, Debug)]
enum AgentHookEvent {
    /// Agent finished a turn. Trailing args carry an optional JSON
    /// payload — legacy Codex `notify` config delivers event JSON this
    /// way; native Codex hooks and Claude use stdin.
    Stop(HookArgs),
    /// Agent needs attention (permission prompt, error). Trailing args
    /// follow the same positional-or-stdin convention.
    Notification(HookArgs),
    /// Agent started or resumed a turn.
    Running(HookArgs),
    /// A user prompt began a new root turn and invalidates a pending stop.
    TurnStart(HookArgs),
    /// Codex spawned a child thread.
    SubagentStart(HookArgs),
    /// A Codex child thread stopped its current turn.
    SubagentStop(HookArgs),
    /// Codex aborted the current root turn.
    Interrupt(HookArgs),
    /// Session started; registers presence with unknown turn activity.
    SessionStart(HookArgs),
    /// Session ended; clears this agent's presence.
    SessionEnd(HookArgs),
}

impl AgentHookEvent {
    fn hook_args(&self) -> &HookArgs {
        match self {
            Self::Stop(args)
            | Self::Notification(args)
            | Self::Running(args)
            | Self::TurnStart(args)
            | Self::SubagentStart(args)
            | Self::SubagentStop(args)
            | Self::Interrupt(args)
            | Self::SessionStart(args)
            | Self::SessionEnd(args) => args,
        }
    }
}

#[derive(Subcommand)]
enum SshOp {
    #[command(external_subcommand)]
    Host(Vec<String>),
    /// Create an SSH workspace; authenticate in its connection terminal.
    Connect {
        /// SSH Host alias, hostname, or user@host.
        host: String,
        /// Absolute remote directory; omitted means the remote login home.
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        identity_file: Option<PathBuf>,
        /// Use this OpenSSH configuration file instead of the default.
        #[arg(long)]
        config_file: Option<PathBuf>,
        /// Keep remote tab processes in separate tmux sessions.
        #[arg(long)]
        tmux: bool,
        /// Command to run once in the first remote tab, after `--`.
        #[arg(last = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Inspect connection and port forwarding state.
    Status {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    /// Connect a disconnected workspace without rerunning its start command.
    Reconnect {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    /// Disconnect the workspace's SSH transport.
    Disconnect {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    /// Manage SSH forwards to remote loopback ports.
    Forward {
        #[command(subcommand)]
        op: SshForwardOp,
    },
    /// Open a forwarded port in a browser tab.
    Preview {
        id: uuid::Uuid,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
}

#[derive(Subcommand)]
enum SshForwardOp {
    Add {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        #[arg(long)]
        remote_port: u16,
        /// Omit to allocate a free local loopback port.
        #[arg(long)]
        local_port: Option<u16>,
        #[arg(long)]
        https: bool,
    },
    List {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    Remove {
        id: uuid::Uuid,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
}

#[derive(Subcommand)]
enum WorkspaceOp {
    /// Create a new workspace rooted at `--root` (defaults to cwd).
    New {
        /// Enable Flowmux team workers in this workspace.
        #[arg(long)]
        team: bool,
        /// Create the workspace without switching to it; the visible
        /// workspace keeps focus. Use this from agents so the user is not
        /// pulled away from their work.
        #[arg(long)]
        background: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// List active workspace IDs.
    Ls,
    /// Print the currently-focused workspace id (or `(none)`).
    Current,
    /// Make a workspace the active one (like clicking its sidebar row).
    Focus { workspace: WorkspaceId },
}

fn main() -> anyhow::Result<()> {
    // ponytail: two glibc arenas cap long-lived per-thread fragmentation;
    // raise the limit only if allocator contention shows up in profiles.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    flowmux_config::diagnostics::install_panic_hook();
    // Release builds stay quiet — only ERROR events surface so the
    // CLI never spams agent hooks (Claude/Codex/OpenCode) with info
    // chatter on stderr. `FLOWMUX_LOG` still overrides for debugging.
    let default_filter = if cfg!(debug_assertions) {
        "warn,flowmux=info"
    } else {
        "error"
    };
    let _log_guard = flowmux_config::diagnostics::init_logging("flowmuxctl.log", default_filter)?;
    if std::env::var("FLOWMUX_DEBUG_PANIC").as_deref() == Ok("1") {
        panic!("FLOWMUX_DEBUG_PANIC requested");
    }

    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some((argv0, args)) = argv.split_first() {
        if std::path::Path::new(argv0)
            .file_stem()
            .is_some_and(|name| name == "flowmux-md-viewer")
        {
            app::markdown(args)?;
        }
        if app::requested(std::path::Path::new(argv0), args) {
            app::launch(args)?;
        }
    }
    let cli = Cli::parse();
    // PTY helpers use their IPC worker's runtime; do not retain a second one.
    if let Cmd::PtyTee {
        pane,
        surface,
        argv,
    } = cli.cmd
    {
        let exit = pty_tee::run(pane, surface, cli.socket, argv)?;
        pty_tee::exit_with(exit);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run_cli(cli))
}

async fn run_cli(mut cli: Cli) -> anyhow::Result<()> {
    let mut cmd = cli.cmd;
    let desktop_chat = refresh_desktop_chat(&cmd, cli.socket.as_deref()).await?;

    // Local-only commands — handled before the daemon connect so they
    // work without a running flowmux GUI.
    match &cmd {
        Cmd::AgentRelay(agent_relay::AgentRelayArgs {
            instance,
            epoch,
            shell,
            argv,
            require_gui,
            replace_lease,
            replace_generation,
            ready_token,
            colors,
        }) => {
            let socket = cli.socket.clone().unwrap_or_else(paths::agent_host_socket);
            let binding = (*instance).zip(*epoch);
            let replace = binding.zip((*replace_lease).zip(*replace_generation)).map(
                |((instance, epoch), (lease, generation))| flowmux_ipc::agent_host::AttachmentKey {
                    instance,
                    epoch,
                    lease,
                    generation,
                },
            );
            if *shell {
                return agent_relay::run_shell(
                    &socket,
                    binding,
                    replace,
                    *ready_token,
                    colors.as_deref(),
                    argv.clone(),
                )
                .await;
            }
            let (instance, epoch) = binding.context("agent instance and epoch are required")?;
            return agent_relay::run(
                &socket,
                instance,
                epoch,
                *require_gui,
                replace,
                *ready_token,
                colors.as_deref(),
            )
            .await;
        }
        Cmd::Theme { op } => return run_theme_op(op),
        Cmd::ListBrowsers => {
            for s in flowmux_cookies::discover_sources() {
                let detected = s.detect().is_some();
                println!("{:8}  detected={}", s.id().slug(), detected);
            }
            return Ok(());
        }
        Cmd::Agent {
            op: AgentOp::Run(args),
        } => return agent_run::run(args, cli.socket.clone(), cli.json).await,
        Cmd::Agent { op: AgentOp::Ls } => return agent_run::list(cli.json, None).await,
        Cmd::Agent {
            op:
                AgentOp::Handoff {
                    instance,
                    r#move,
                    host_socket,
                },
        } => {
            let socket = host_socket.clone().unwrap_or_else(paths::agent_host_socket);
            return if let Some(instance) = instance {
                agent_run::handoff(&socket, *instance, *r#move).await
            } else {
                agent_run::list(cli.json, Some(&socket)).await
            };
        }
        Cmd::Agent {
            op: AgentOp::Interrupt { instance },
        } => {
            return agent_run::control(
                *instance,
                flowmux_ipc::agent_host::TerminateMode::Interrupt,
                cli.json,
            )
            .await;
        }
        Cmd::Agent {
            op: AgentOp::StopHost { force, host_socket },
        } => return agent_run::stop_host(host_socket.as_deref(), *force).await,
        Cmd::Agent {
            op: AgentOp::Terminate { instance, force },
        } => {
            return agent_run::control(
                *instance,
                if *force {
                    flowmux_ipc::agent_host::TerminateMode::Force
                } else {
                    flowmux_ipc::agent_host::TerminateMode::Terminate
                },
                cli.json,
            )
            .await;
        }
        Cmd::Agent {
            op: AgentOp::Open { .. },
        } => {}
        Cmd::Agent { op } => return run_agent_op(op, cli.json),
        // Plain identity/capability probes work offline. Session identity
        // resolves a live binding instead of the shared server environment.
        Cmd::Identify { session, agent } => {
            if desktop_chat {
                return run_identify(cli.json, None, None, cli.socket).await;
            }
            let socket = follow_hosted_tab(cli.socket.as_deref())
                .await
                .or(cli.socket);
            return run_identify(cli.json, session.as_deref(), agent.as_deref(), socket).await;
        }
        Cmd::Capabilities => return run_capabilities(cli.json),
        Cmd::Chat { op } => {
            // An agent the Agent Host runs has the Host's socket; its requests reach the GUI
            // through the Host, as other commands' do.
            let managed = cmd_ops::managed_context(None, cli.socket.clone()).await?;
            let explicit = cli
                .socket
                .clone()
                .or_else(|| std::env::var_os("FLOWMUX_SOCKET").map(PathBuf::from));
            // A chat's own agent knows only its chat; the window that shows the chat answers,
            // as `identify` finds it, rather than the latest window the stable socket names.
            let shown = match (&managed, &explicit) {
                (None, None) => cmd_ops::chat_identity(None).await.ok().flatten(),
                _ => None,
            };
            let pane = match op {
                chat::ChatOp::New { pane, .. } => pane
                    .or_else(pane_from_env)
                    .or_else(|| managed.as_ref().map(|context| context.report.location.pane))
                    .or_else(|| {
                        let pane = shown.as_ref()?.pane.as_deref()?;
                        PaneId::from_str(pane).ok()
                    }),
                _ => None,
            };
            let client = match managed {
                Some(context) => context.client,
                None => {
                    let socket = explicit
                        .or_else(|| shown.and_then(|identity| identity.socket.map(PathBuf::from)))
                        .unwrap_or_else(paths::runtime_socket);
                    Client::connect(&socket).await?
                }
            };
            return chat::run(op.clone(), pane, client, cli.json).await;
        }
        // Hook runtime handlers connect to the daemon themselves. Setup and
        // uninstall only edit configuration; hooks doctor also probes the socket.
        Cmd::Hooks { op } => return run_hooks_op(op, cli.socket.clone()).await,
        // `Doctor` and `Fix` are top-level convenience commands that
        // wrap the per-subsystem doctor/install paths. `Doctor` may
        // ping the daemon; `Fix` never does.
        Cmd::Doctor => return run_doctor(cli.socket.clone(), cli.json).await,
        Cmd::Fix => return run_fix(cli.json),
        // `tmux -V` is Claude Code's availability probe; answer it
        // without a daemon round-trip so detection succeeds even while
        // the GUI is still starting.
        Cmd::TmuxCompat { ref args } if args.first().map(String::as_str) == Some("-V") => {
            println!("{}", flowmux_ipc::tmux_compat::SHIM_VERSION_LINE);
            return Ok(());
        }
        Cmd::PtyTee { .. } => {}
        _ => {}
    }

    let json_mode = cli.json;
    if let Some(socket) = follow_hosted_tab(cli.socket.as_deref()).await {
        cli.socket = Some(socket);
    }
    // Managed process ancestry is authoritative; inherited native session variables can be stale.
    let notification_client =
        cmd_ops::managed_notification_client(&cmd, cli.socket.clone()).await?;
    let managed = if notification_client.is_none() {
        cmd_ops::managed_context(None, cli.socket.clone()).await?
    } else {
        None
    };
    let managed_location = managed
        .as_ref()
        .map(|context| context.report.location.clone());
    let socket = cli
        .socket
        .or_else(|| std::env::var_os("FLOWMUX_SOCKET").map(PathBuf::from))
        .unwrap_or_else(paths::runtime_socket);
    let session = match &cmd {
        Cmd::Browser {
            op: BrowserOp::Open { pane: None, .. },
            ..
        } if !desktop_chat => std::env::var("CODEX_THREAD_ID")
            .or_else(|_| std::env::var("CODEX_SESSION_ID"))
            .ok(),
        _ => None,
    };
    let client = if let Some(client) = notification_client {
        client
    } else if let Some(managed) = managed {
        managed.client
    } else if let Some(session) = session {
        // Shared Codex daemons can retain a different pane's environment.
        let (client, source, _, _) = hooks::resolve_codex_source(&session, Some(socket))
            .await?
            .with_context(|| {
                format!("No unique live Flowmux pane for Codex session {session}; browser was not opened. Check `flowmux identify --session {session}` or pass an explicit --pane.")
            })?;
        if let Cmd::Browser {
            op: BrowserOp::Open { pane, .. },
            ..
        } = &mut cmd
        {
            *pane = Some(source);
        }
        client
    } else {
        Client::connect(&socket)
            .await
            .with_context(|| "is the flowmux daemon running? try: flowmux")?
    };

    if let Cmd::NotifyStream { pane } = cmd {
        return notify_stream(&client, pane).await;
    }

    if let Cmd::TmuxCompat { args } = cmd {
        return tmux_compat_cmd(&client, args).await;
    }

    if matches!(cmd, Cmd::SessionName) {
        return run_session_name(&client, managed_location.as_ref()).await;
    }

    if let Cmd::Agents { explain, surface } = cmd {
        return run_agents(&client, json_mode, explain, surface).await;
    }

    if let Cmd::Browser {
        surface,
        task,
        receipt,
        op:
            BrowserOp::Record {
                pane,
                path,
                seconds,
                fps,
            },
    } = cmd
    {
        anyhow::ensure!(
            task.is_none() && !receipt.enabled,
            "record does not accept --task or --receipt; it returns its own capture result"
        );
        let result = tokio::select! {
            result = recording::record(&client, pane, surface, path, seconds, fps) => result,
            _ = tokio::signal::ctrl_c() => anyhow::bail!("browser recording cancelled"),
        }?;
        return print_response(
            &Response::BrowserResult {
                value: result.to_string(),
            },
            json_mode,
        );
    }

    let diagnose = matches!(
        cmd,
        Cmd::Browser {
            op: BrowserOp::Diagnose { .. },
            ..
        }
    );
    if let Cmd::Browser {
        surface,
        task,
        receipt,
        op: BrowserOp::Run { pane, steps },
    } = cmd
    {
        anyhow::ensure!(
            !receipt.enabled,
            "run adds receipts to its input steps; --receipt is not accepted"
        );
        let steps = if steps == "-" {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        } else {
            steps
        };
        let result = batch::run(&client, surface, task, pane, &steps).await?;
        return print_response(
            &Response::BrowserResult {
                value: result.to_string(),
            },
            json_mode,
        );
    }
    let compact_snapshot = compact_snapshot(&cmd);
    // `-` reads the script from stdin, avoiding shell quoting of JavaScript.
    if let Cmd::Browser {
        op: BrowserOp::Eval { source: script, .. } | BrowserOp::EvalAsync { body: script, .. },
        ..
    } = &mut cmd
    {
        if script == "-" {
            script.clear();
            std::io::stdin().read_to_string(script)?;
        }
    }
    let mut req = if let Some(location) = &managed_location {
        request::build_request_with_context(cmd, Some(location))?
    } else {
        build_request(cmd)?
    };
    if let Request::SurfaceCreate {
        workspace,
        cwd: Some(cwd),
        ..
    } = &mut req
    {
        if cwd.is_relative() {
            // SSH tab paths belong to the remote host, not this CLI process.
            let Response::Tree { workspaces } = client.call(Request::WorkspaceTree).await? else {
                anyhow::bail!("could not resolve workspace location for --cwd");
            };
            let target = workspaces
                .iter()
                .find(|entry| entry.id == *workspace)
                .context("workspace not found")?;
            if target.location.local_root().is_some() {
                *cwd = std::path::absolute(&*cwd)?;
            }
        }
    }
    let mut resp = client.call(req).await?;
    if compact_snapshot {
        output::compact_browser_snapshot(&mut resp)?;
    }
    if diagnose {
        if let Response::BrowserResult { value } = &mut resp {
            let mut report: serde_json::Value = serde_json::from_str(value)?;
            report["recording"] = recording::diagnose().await;
            *value = report.to_string();
        }
    }
    print_response(&resp, json_mode)?;
    Ok(())
}

/// Snapshot output that the CLI compacts before printing.
fn compact_snapshot(cmd: &Cmd) -> bool {
    matches!(cmd, Cmd::Browser {
        op: BrowserOp::Snapshot { options, .. }, ..
    } if options.compact || options.dense)
}

/// Forward one shim-intercepted tmux invocation to the daemon and
/// mirror the result as if tmux itself had run: stdout, stderr, and
/// the exit status all reproduce the daemon's answer.
async fn tmux_compat_cmd(client: &Client, args: Vec<String>) -> anyhow::Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let resp = client.call(Request::TmuxCompat { args, cwd }).await?;
    match resp {
        Response::TmuxCompatResult(out) => {
            use std::io::Write;
            if !out.stdout.is_empty() {
                print!("{}", out.stdout);
                std::io::stdout().flush().ok();
            }
            if !out.stderr.is_empty() {
                eprint!("{}", out.stderr);
            }
            std::process::exit(out.code);
        }
        Response::Error(e) => anyhow::bail!("tmux-compat: {e:?}"),
        other => anyhow::bail!("tmux-compat: unexpected response: {other:?}"),
    }
}

async fn notify_stream(client: &Client, pane: Option<PaneId>) -> anyhow::Result<()> {
    use flowmux_notify::{osc::parse_osc, OscExtractor};
    use std::sync::{Arc, Mutex};

    let pending: Arc<Mutex<Vec<(String, String, NotificationLevel)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let cell = pending.clone();
    let mut extractor = OscExtractor::new(move |payload| {
        if let Some(n) = parse_osc(payload) {
            cell.lock().unwrap().push((n.title, n.body, n.level));
        }
    });

    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 4096];
    loop {
        let n = stdin.read(&mut buf)?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut std::io::stdout(), &buf[..n])?;
        extractor.feed(&buf[..n]);
        let drained: Vec<_> = pending.lock().unwrap().drain(..).collect();
        for (title, body, level) in drained {
            let resp = client
                .call(Request::Notify {
                    pane,
                    surface: hooks::surface_from_env(),
                    title,
                    body,
                    level,
                })
                .await?;
            if let Response::Error(e) = resp {
                tracing::warn!(?e, "notify failed");
            }
        }
    }
    Ok(())
}

/// The calling agent's flowmux context, resolved from the `FLOWMUX_*`
/// env vars that flowmux injects into every PTY. Empty/unset vars
/// become `None` (e.g. when run outside a flowmux pane).
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    pane: Option<String>,
    surface: Option<String>,
    workspace: Option<String>,
    socket: Option<String>,
}

impl Identity {
    fn from_env() -> Self {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Identity {
            pane: get("FLOWMUX_PANE_ID"),
            surface: get("FLOWMUX_SURFACE_ID"),
            workspace: get("FLOWMUX_WORKSPACE_ID"),
            socket: get("FLOWMUX_SOCKET_PATH"),
        }
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
