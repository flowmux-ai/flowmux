// SPDX-License-Identifier: GPL-3.0-or-later
use flowmux_core::{
    AgentActivity, AgentStatus, NotificationId, NotificationLevel, Pane, PaneContent, PaneId,
    PlacementStrategy, SplitDirection, SurfaceId, SurfaceKind, Workspace, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Browser verbs exposed by `flowmux browser <op>`, in the order shown
/// by `flowmux capabilities`. This is the authoritative list the docs
/// and the CLI namespace both track.
pub const BROWSER_VERBS: &[&str] = &[
    "open",
    "snapshot",
    "find",
    "diagnose",
    "control",
    "task",
    "form",
    "run",
    "navigate",
    "back",
    "forward",
    "reload",
    "url",
    "title",
    "click",
    "fill",
    "select",
    "scroll",
    "type",
    "press",
    "text",
    "value",
    "attr",
    "dblclick",
    "hover",
    "focus",
    "blur",
    "check",
    "uncheck",
    "is-visible",
    "is-enabled",
    "is-checked",
    "count",
    "read",
    "links",
    "grep",
    "query",
    "options",
    "eval",
    "eval-async",
    "wait",
    "screenshot",
    "media",
    "download",
    "dialog",
    "file-chooser",
    "pointer",
    "drag",
    "record",
];

/// Browser features that are intentionally unsupported and return a
/// `not_supported` style result. They require the Chrome DevTools
/// Protocol, which WebKitGTK 6.0 does not expose (see `AGENTS.md`).
pub const UNSUPPORTED_FEATURES: &[&str] = &["viewport", "network-mock", "screencast"];

/// Recognized host-browser source names. This is not a working-import list:
/// Chromium extraction and insertion into the WebView are not implemented.
pub const COOKIE_IMPORT_BROWSERS: &[&str] =
    &["firefox", "chrome", "chromium", "brave", "edge", "arc"];

/// Static description of what this flowmux build can and cannot do,
/// returned by `flowmux capabilities`. Lets an agent probe the browser
/// verb set and the explicitly-unsupported features before attempting
/// them, instead of discovering gaps by trial and error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub browser_verbs: Vec<String>,
    pub unsupported: Vec<String>,
    #[serde(default)]
    pub cookie_import_browsers: Vec<String>,
    #[serde(default)]
    pub browser_surface_targeting: bool,
}

/// Build the capability descriptor from the canonical static lists.
pub fn capabilities() -> Capabilities {
    Capabilities {
        browser_surface_targeting: true,
        browser_verbs: BROWSER_VERBS.iter().map(|s| s.to_string()).collect(),
        unsupported: UNSUPPORTED_FEATURES.iter().map(|s| s.to_string()).collect(),
        cookie_import_browsers: COOKIE_IMPORT_BROWSERS
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

/// Runtime-only snapshot from one PTY wrapper. Canonical OSC payloads keep
/// encoded text bounded on the wire and are validated again by the receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalProgramSnapshot {
    pub generation: uuid::Uuid,
    pub owner_pid: u32,
    pub revision: u64,
    pub records: Vec<String>,
}

/// A single tab inside a leaf pane, as reported by `flowmux tree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeTab {
    pub id: SurfaceId,
    pub title: String,
    /// `"terminal"`, `"ssh_terminal"`, `"browser"`, `"chat"`, or `"editor"`.
    pub kind: String,
    /// True for the tab currently shown in this pane.
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<TreeAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeAgent {
    pub name: String,
    pub status: AgentStatus,
    pub activity: AgentActivity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_evidence: Option<flowmux_core::AgentStatusEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_outcome: Option<flowmux_core::AgentTurnOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_waits: Vec<flowmux_core::AgentWaitSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_text: Option<String>,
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
}

/// A leaf pane (one slot in the split grid) and its tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreePane {
    pub id: PaneId,
    pub tabs: Vec<TreeTab>,
}

/// A read-only explanation, without messages or transcript text. Child records
/// are hook observations, not a complete process inventory or approval API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentExplanation {
    pub workspace: WorkspaceId,
    pub pane: PaneId,
    pub surface: SurfaceId,
    pub agent: String,
    pub status: AgentStatus,
    pub attention: flowmux_core::AgentAttention,
    pub seen: bool,
    pub identity_source: Option<String>,
    pub status_evidence: Option<flowmux_core::AgentStatusEvidence>,
    pub turn_outcome: Option<flowmux_core::AgentTurnOutcome>,
    pub sequence: Option<u64>,
    pub session_key: Option<u64>,
    pub pending_waits: Vec<flowmux_core::AgentWaitSummary>,
    /// None means no child observation ledger is available, not zero children.
    pub children: Option<AgentChildrenExplanation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_report: Option<flowmux_core::AgentTerminalReport>,
    #[serde(default)]
    pub terminal_report_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChildrenExplanation {
    pub active: Vec<AgentChildExplanation>,
    pub parent_completion_pending: bool,
    pub unattributed_waits: Vec<AgentChildWait>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChildExplanation {
    pub id: String,
    pub turn_id: String,
    pub pending_waits: Vec<AgentChildWait>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChildWait {
    pub scope_id: String,
    pub wait: flowmux_core::AgentWaitSummary,
}

/// A workspace flattened to its leaf panes for agent inspection. The
/// split hierarchy is intentionally collapsed: agents target panes by
/// id (for browser/terminal verbs), not by split position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeWorkspace {
    pub id: WorkspaceId,
    pub name: String,
    pub root: Option<PathBuf>,
    pub location: flowmux_core::WorkspaceLocation,
    pub panes: Vec<TreePane>,
}

fn surface_kind_label(kind: &SurfaceKind) -> &'static str {
    match kind {
        SurfaceKind::SshTerminal { .. } => "ssh_terminal",
        SurfaceKind::Terminal { .. } => "terminal",
        SurfaceKind::Browser { .. } => "browser",
        SurfaceKind::Editor { .. } => "editor",
        SurfaceKind::Chat { .. } => "chat",
    }
}

fn collect_leaf_panes(pane: &Pane, out: &mut Vec<TreePane>) {
    match pane {
        Pane::Leaf { id, content } => {
            let tabs = match content {
                PaneContent::Tabs { active, surfaces } => surfaces
                    .iter()
                    .map(|s| TreeTab {
                        id: s.id,
                        title: s.title.clone(),
                        kind: surface_kind_label(&s.kind).to_string(),
                        active: s.id == *active,
                        agent: s.agent.as_ref().map(|agent| {
                            let agent = agent.display_presence();
                            TreeAgent {
                                name: agent.name.clone(),
                                status: agent.public_status(),
                                activity: agent.activity,
                                source: agent.source.clone(),
                                status_evidence: agent.status_evidence,
                                turn_outcome: agent.turn_outcome,
                                pending_waits: agent.pending_waits.clone(),
                                status_text: agent.status_text().map(str::to_owned),
                                seq: agent.seq,
                                message: agent.message.clone(),
                                custom_status: agent.custom_status.clone(),
                                session_id: agent.session_id.clone(),
                                session_name: agent.session_name.clone(),
                                messaging_socket: agent.messaging_socket.clone(),
                            }
                        }),
                    })
                    .collect(),
                // Legacy content shapes are normalized into `Tabs` on
                // load (see flowmux-daemon normalize_state), so these
                // are unreachable in practice; report no tabs rather
                // than fabricate ids.
                PaneContent::Terminal { .. } | PaneContent::Browser { .. } => Vec::new(),
            };
            out.push(TreePane { id: *id, tabs });
        }
        Pane::Split { first, second, .. } => {
            collect_leaf_panes(first, out);
            collect_leaf_panes(second, out);
        }
    }
}

/// Flatten live workspace state into the `flowmux tree` view. Pure
/// function over the persisted domain types so it is fully unit
/// testable without a daemon or GTK.
pub fn describe_workspaces(workspaces: &[Workspace]) -> Vec<TreeWorkspace> {
    workspaces
        .iter()
        .map(|w| {
            let mut panes = Vec::new();
            for surface in &w.surfaces {
                collect_leaf_panes(&surface.root_pane, &mut panes);
            }
            TreeWorkspace {
                id: w.id,
                name: w.display_title().to_string(),
                root: w.local_root().map(std::path::Path::to_path_buf),
                location: w.location.clone(),
                panes,
            }
        })
        .collect()
}

/// One frame on the wire. `id` correlates a request with its response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub id: u64,
    #[serde(flatten)]
    pub payload: Payload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Payload {
    Request(Request),
    Response(Response),
    Event(Event),
}

/// Correlated hook transitions that need daemon-side state. Separate hook
/// processes cannot safely decide these from one event in isolation: Claude
/// may run tools in parallel, and Codex can stop its parent turn while spawned
/// subagents are still active.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentLifecycleEvent {
    TurnStarted {
        #[serde(default)]
        turn_id: Option<String>,
        status_text: String,
    },
    /// Ordinary model/tool progress. The daemon applies this only while the
    /// session has no unresolved user-input or permission waits.
    ProgressObserved {
        status_text: String,
    },
    /// Codex root Pre/PostToolUse progress. Root identity is explicit so a
    /// newer event can invalidate a pending Stop even while children remain;
    /// payloads missing `turn_id` stay on the conservative generic path.
    CodexRootProgressObserved {
        turn_id: String,
        status_text: String,
    },
    /// Claude permission prompts have no tool-use id. Track one idempotent
    /// marker for the current parallel tool batch until `PostToolBatch`.
    PermissionWaitStarted {
        #[serde(default = "default_permission_wait_reason")]
        reason: flowmux_core::AgentWaitReason,
        #[serde(default)]
        message: Option<String>,
        status_text: String,
        /// Codex root/child turn scope. Claude omits this and uses its
        /// authoritative PostToolBatch session marker.
        #[serde(default)]
        scope: Option<String>,
    },
    /// A coarse prompt/error that is not tied to one tool batch. Keep it
    /// authoritative until the next root turn, turn completion, or session
    /// teardown so unrelated progress cannot hide a real user wait.
    SessionWaitStarted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<flowmux_core::AgentWaitContext>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<flowmux_core::AgentTurnOutcome>,
        #[serde(default)]
        reason: flowmux_core::AgentWaitReason,
        #[serde(default)]
        message: Option<String>,
        status_text: String,
        #[serde(default)]
        scope: Option<String>,
    },
    /// An explicit notification-level resolution for a coarse session wait
    /// (for example Claude quota auto-resume firing).
    SessionWaitResolved {
        status_text: String,
        /// True when the agent is known to resume work; false when the wait
        /// ended without resuming (for example auto-resume was disabled).
        resume: bool,
        #[serde(default)]
        scope: Option<String>,
    },
    /// Claude's authoritative boundary after every call in a parallel batch
    /// has resolved. This clears only the uncorrelated permission marker.
    ToolBatchFinished {
        status_text: String,
    },
    WaitStarted {
        #[serde(default)]
        reason: flowmux_core::AgentWaitReason,
        item_id: String,
        #[serde(default)]
        message: Option<String>,
        status_text: String,
    },
    WaitResolved {
        item_id: String,
    },
    /// A non-Codex root turn completed. Keeping this in the lifecycle stream
    /// makes completion, wait cleanup, stale-event rejection, and notification
    /// one atomic daemon decision.
    TurnStopped {
        #[serde(default)]
        message: Option<String>,
        status_text: String,
    },
    /// Provider hooks run before other handlers can request continuation.
    /// Confirm the ready terminal before publishing successful completion.
    TurnStopRequested {
        #[serde(default)]
        message: Option<String>,
        status_text: String,
    },
    TurnFinished {
        outcome: flowmux_core::AgentTurnOutcome,
        #[serde(default)]
        message: Option<String>,
        status_text: String,
    },
    CodexSubagentStarted {
        agent_id: String,
        turn_id: String,
    },
    /// A Codex child emitted Pre/PostToolUse. This is authoritative evidence
    /// that the child turn is active, but it must not advance the root turn's
    /// stale-event fence.
    CodexChildProgressObserved {
        agent_id: String,
        turn_id: String,
    },
    CodexSubagentStopped {
        agent_id: String,
        turn_id: String,
    },
    CodexTurnStopped {
        turn_id: String,
        #[serde(default)]
        message: Option<String>,
        status_text: String,
        /// Codex is retrying Stop for the same turn after a prior handler
        /// blocked it. This permits state to settle again without a duplicate
        /// completion notification.
        #[serde(default)]
        stop_hook_active: bool,
    },
    /// Codex emitted its native Interrupt boundary for the root turn.
    CodexTurnInterrupted {
        turn_id: String,
        status_text: String,
    },
}

fn default_permission_wait_reason() -> flowmux_core::AgentWaitReason {
    flowmux_core::AgentWaitReason::Approval
}

/// A chat tab, by tab surface or by its pane's active chat tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTarget {
    pub pane: Option<PaneId>,
    pub surface: Option<SurfaceId>,
}

/// `flowmux chat …`: operate the window's chat tabs. Messages go through the
/// visible chat, so the user sees them; reads come from the saved history.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChatRequest {
    List {
        workspace: Option<WorkspaceId>,
    },
    New {
        pane: PaneId,
        agent: String,
        cwd: Option<PathBuf>,
    },
    Send {
        target: ChatTarget,
        text: String,
    },
    Status {
        target: ChatTarget,
    },
    Read {
        target: ChatTarget,
        turns: usize,
    },
    Stop {
        target: ChatTarget,
    },
    End {
        target: ChatTarget,
    },
    /// Locate the tab showing a chat history, for a chat agent's identity.
    Resolve {
        history: SurfaceId,
    },
    /// Match a running desktop provider before locating its possibly moved chat tab.
    ResolveSession {
        surface: SurfaceId,
        instance: uuid::Uuid,
        agent: Option<String>,
        session_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SshRequest {
    Create {
        request_id: uuid::Uuid,
        name: Option<String>,
        config: flowmux_core::SshWorkspaceConfig,
        #[serde(default)]
        command: Vec<String>,
    },
    Connect {
        workspace: WorkspaceId,
    },
    Disconnect {
        workspace: WorkspaceId,
    },
    Status {
        workspace: WorkspaceId,
    },
    ForwardAdd {
        workspace: WorkspaceId,
        spec: flowmux_core::SshForwardSpec,
    },
    ForwardRemove {
        workspace: WorkspaceId,
        id: uuid::Uuid,
    },
    Preview {
        workspace: WorkspaceId,
        id: uuid::Uuid,
    },
}

/// An effect of an accepted lifecycle event, routed to that event's surface.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentLifecycleNotification {
    pub title: String,
    pub body: String,
    pub level: NotificationLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "verb", rename_all = "snake_case")]
pub enum Request {
    /// Host-verified source, rechecked on the GTK thread before applying an operation.
    InAgentView {
        context: crate::agent_host::AgentViewReport,
        request: Box<Request>,
    },
    AgentHost {
        request: crate::agent_host::HostRequest,
    },
    Ssh {
        request: SshRequest,
    },
    Chat {
        request: ChatRequest,
    },
    /// Daemon health probe.
    Ping,

    /// `flowmux workspace new --root .`
    WorkspaceCreate {
        #[serde(default)]
        team: bool,
        /// Render the workspace without switching to it (`--background`), so
        /// an agent can prepare panes while the user keeps working elsewhere.
        #[serde(default)]
        background: bool,
        name: Option<String>,
        root: PathBuf,
    },

    /// `flowmux workspace ls`
    WorkspaceList,

    /// `flowmux tree` — full workspace → leaf-pane → tab inspection.
    WorkspaceTree,

    /// Explain current evidence and observed children without acknowledging it.
    AgentExplain {
        #[serde(default)]
        surface: Option<SurfaceId>,
    },

    /// `flowmux workspace current` — the most-recently-activated
    /// (currently focused) workspace id, if any.
    WorkspaceCurrent,

    /// `flowmux workspace focus <id>` — make a workspace the active one
    /// (same operation as clicking its sidebar row). Reversible; does
    /// not create or destroy anything.
    WorkspaceFocus {
        workspace: WorkspaceId,
    },

    /// `flowmux new-tab [--workspace <workspace>] [--cwd <dir>] [--shell <path>]` —
    /// opens a new terminal tab.
    SurfaceCreate {
        workspace: WorkspaceId,
        cwd: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<String>,
    },

    /// Connect an existing managed execution in the selected GUI pane.
    AgentViewOpen {
        pane: PaneId,
        instance: flowmux_core::AgentInstanceId,
        /// Explicit moves must not take over a view that changed during window startup.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_attachment: Option<crate::agent_host::AttachmentKey>,
    },
    /// A terminal's relay started its shell in the Agent Host; the tab now shows that execution.
    ShellBind {
        surface: SurfaceId,
        instance: flowmux_core::AgentInstanceId,
        epoch: uuid::Uuid,
        /// The shell's process, so its programs' hooks are attributed to the tab at once.
        #[serde(default)]
        pid: Option<u32>,
    },
    /// A relay requests final admission of an explicit move in its owning GUI.
    AgentViewReady {
        surface: SurfaceId,
        token: uuid::Uuid,
        key: crate::agent_host::AttachmentKey,
        sequence: u64,
    },

    /// `flowmux split <pane> --right|--down`
    PaneSplit {
        pane: PaneId,
        direction: SplitDirection,
    },

    /// Create a worker in the first tab of a new split, only in a Team workspace.
    TeamSpawn {
        pane: PaneId,
        cwd: PathBuf,
        shell: String,
        role: String,
    },

    /// `flowmux send-keys <pane> "<keys>"`
    PaneSendKeys {
        pane: PaneId,
        keys: String,
    },

    /// `flowmux read-screen <pane>` — plain-text dump of a terminal
    /// pane's buffer. Read-only.
    PaneReadScreen {
        pane: PaneId,
    },

    /// Internal signal from `flowmuxctl pty-tee`: bytes were forwarded from
    /// the child PTY to this terminal surface. VTE does not emit its
    /// `contents-changed` signal while a tab or workspace is unmapped, so the
    /// GUI uses this renderer-independent event to refresh Agent and workspace
    /// items for background surfaces too. The optional alternate-screen state
    /// keeps older pty-tee clients wire-compatible.
    TerminalOutput {
        surface: SurfaceId,
        #[serde(default)]
        alternate_screen: Option<bool>,
    },
    TerminalProgramStatus {
        surface: SurfaceId,
        snapshot: TerminalProgramSnapshot,
    },
    TerminalProgramStatusQuery {
        surface: SurfaceId,
    },

    /// `flowmux focus-pane <pane>` — grab keyboard focus for a pane.
    /// Non-destructive.
    PaneFocus {
        pane: PaneId,
    },
    /// `flowmux resize-pane <pane> --ratio <0..1>` — resize pane's
    /// parent split by setting the first-child ratio.
    PaneResize {
        pane: PaneId,
        ratio: f32,
    },

    /// `flowmux close-pane <pane>` — refuse the workspace's last pane.
    /// Other panes can require confirmation for unsaved editor documents.
    PaneClose {
        pane: PaneId,
    },

    /// `flowmux focus-tab <surface> [--pane]` — make a tab (surface) the
    /// active one in its pane. Non-destructive.
    SurfaceFocus {
        pane: PaneId,
        surface: SurfaceId,
    },

    /// `flowmux close-tab <surface> [--pane <pane>]` — refuse the last tab
    /// of the last pane. Unsaved editor documents can require confirmation.
    SurfaceClose {
        pane: PaneId,
        surface: SurfaceId,
    },

    /// `flowmux notify --pane <id> --title ... --body ...`
    Notify {
        pane: Option<PaneId>,
        /// Specific tab surface inside `pane` that triggered the
        /// notification. Lets the GUI route a click back to the right
        /// tab even when the leaf pane has many. `None` for global
        /// toasts that don't belong to any one tab.
        #[serde(default)]
        surface: Option<SurfaceId>,
        title: String,
        body: String,
        level: NotificationLevel,
    },

    /// `flowmux notifications list`
    NotificationsList {
        unread_only: bool,
    },

    /// `flowmux notifications open <id>` — mark read and focus the source pane.
    NotificationOpen {
        #[serde(rename = "notification_id")]
        id: NotificationId,
    },

    /// `flowmux notifications jump-to-unread` — open the oldest unread entry.
    NotificationJumpToUnread,

    /// `flowmux notifications mark-read <id>`
    NotificationMarkRead {
        #[serde(rename = "notification_id")]
        id: NotificationId,
    },

    /// `flowmux notifications clear`
    NotificationsClear,

    /// `flowmux browser open <url> [--right|--down]` — reuse a right-sibling
    /// browser pane when eligible, otherwise split beside the target.
    /// `target_pane = None` resolves to the focused pane on the GTK side.
    BrowserOpen {
        url: String,
        target_pane: Option<PaneId>,
        direction: SplitDirection,
    },

    // ---- per-pane controller verbs (cmux-style scriptable browser).
    // Each maps 1:1 onto flowmux_browser::BrowserController.
    BrowserNavigate {
        pane: PaneId,
        url: String,
    },
    BrowserBack {
        pane: PaneId,
    },
    BrowserForward {
        pane: PaneId,
    },
    BrowserReload {
        pane: PaneId,
    },
    /// Navigate or move through history, then report when the replacing
    /// document has finished loading or the deadline passed.
    BrowserLoad {
        pane: PaneId,
        action: BrowserLoadAction,
        timeout_ms: u64,
    },
    BrowserUrl {
        pane: PaneId,
    },
    BrowserTitle {
        pane: PaneId,
    },
    BrowserClick {
        pane: PaneId,
        target: String,
    },
    BrowserFill {
        pane: PaneId,
        target: String,
        value: String,
    },
    BrowserSelect {
        pane: PaneId,
        target: String,
        value: String,
    },
    BrowserScroll {
        pane: PaneId,
        target: String,
        x: i32,
        y: i32,
    },
    /// Scroll the document, or the scroll container of `within`, by viewport heights.
    BrowserScrollPages {
        pane: PaneId,
        within: Option<String>,
        pages: f64,
    },
    BrowserType {
        pane: PaneId,
        text: String,
    },
    BrowserPress {
        pane: PaneId,
        key: String,
    },
    BrowserText {
        pane: PaneId,
        target: String,
    },
    BrowserValue {
        pane: PaneId,
        target: String,
    },
    BrowserAttr {
        pane: PaneId,
        target: String,
        name: String,
    },
    /// `flowmux browser wait <pane> ...` — poll page state until a condition is true.
    BrowserWait {
        pane: PaneId,
        condition: BrowserWaitCondition,
        timeout_ms: u64,
        poll_ms: u64,
    },
    /// Write a viewport or full-document PNG.
    BrowserScreenshot {
        pane: PaneId,
        path: PathBuf,
        #[serde(default)]
        full_page: bool,
        #[serde(default)]
        element: Option<String>,
    },

    // Element targets resolve through the latest browser snapshot's RefStore.
    BrowserDblClick {
        pane: PaneId,
        target: String,
    },
    BrowserHover {
        pane: PaneId,
        target: String,
    },
    BrowserFocus {
        pane: PaneId,
        target: String,
    },
    BrowserBlur {
        pane: PaneId,
        target: String,
    },
    BrowserCheck {
        pane: PaneId,
        target: String,
    },
    BrowserUncheck {
        pane: PaneId,
        target: String,
    },
    BrowserIsVisible {
        pane: PaneId,
        target: String,
    },
    BrowserIsEnabled {
        pane: PaneId,
        target: String,
    },
    BrowserIsChecked {
        pane: PaneId,
        target: String,
    },
    BrowserCount {
        pane: PaneId,
        selector: String,
    },
    /// Read-only page text, link, search, selector and option queries.
    BrowserRead {
        pane: PaneId,
        query: BrowserReadQuery,
    },

    /// Record (or overwrite) the session id an agent (claude/codex/…)
    /// is currently using inside `surface`. Persisted at
    /// `$XDG_DATA_HOME/flowmux/agent-sessions/<agent>.json` so the next
    /// app launch can resume it using that agent's command syntax.
    AgentSessionUpdate {
        agent: String,
        surface: SurfaceId,
        session_id: String,
    },
    /// Look up the session id previously recorded for `(agent,
    /// surface)`. Response carries `Option<String>`.
    AgentSessionGet {
        agent: String,
        surface: SurfaceId,
    },
    /// Forget the recorded session for `(agent, surface)` — used when
    /// the surface is closed for good.
    AgentSessionForget {
        agent: String,
        surface: SurfaceId,
    },
    /// Resolve the calling agent from kernel socket credentials and host ancestry.
    /// Shared/reparented daemons cannot use this direct-pane route.
    AgentSurfaceCurrent {
        agent: String,
    },
    /// Find the tab running session `session_id` of `agent`, which was
    /// started in `cwd`. Codex's shared app-server daemon runs hooks outside
    /// the pane, so they know their session but not their tab. Replies
    /// `AgentSurface`, `AgentSurfaceAmbiguous`, or `NotFound`.
    AgentSurfaceResolve {
        agent: String,
        session_id: String,
        #[serde(default)]
        cwd: Option<PathBuf>,
        /// A native root SessionStart can precede Codex's first transcript write.
        #[serde(default)]
        session_start: bool,
    },

    /// Report a change in an AI agent's live activity inside a surface,
    /// emitted by the agent's lifecycle hooks (`flowmux hooks <agent>
    /// <event>`). `activity: None` clears the presence (session end).
    /// `pid` is the agent process id from the wrapper shim, used by the
    /// daemon's liveness sweep to clear presences left stale by a hard
    /// kill where `SessionEnd` never fired. Runtime-only; never
    /// persisted. Falls back to `FLOWMUX_PANE_ID` / `FLOWMUX_SURFACE_ID`
    /// when `pane` / `surface` are omitted.
    AgentActivityUpdate {
        #[serde(default)]
        pane: Option<PaneId>,
        #[serde(default)]
        surface: Option<SurfaceId>,
        agent: String,
        #[serde(default)]
        status: Option<AgentStatus>,
        #[serde(default)]
        activity: Option<AgentActivity>,
        #[serde(default)]
        pid: Option<u32>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        seq: Option<u64>,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        custom_status: Option<String>,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        session_name: Option<String>,
        #[serde(default)]
        messaging_socket: Option<String>,
    },

    /// A lifecycle transition whose meaning depends on earlier events from the
    /// same session. The GUI daemon serializes these updates so parallel hook
    /// processes cannot clear another tool's wait or finish a Codex parent
    /// while an observed child is still active.
    AgentLifecycleUpdate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notification: Option<AgentLifecycleNotification>,
        #[serde(default)]
        pane: Option<PaneId>,
        surface: SurfaceId,
        agent: String,
        #[serde(default)]
        pid: Option<u32>,
        #[serde(default)]
        seq: Option<u64>,
        session_id: String,
        lifecycle: AgentLifecycleEvent,
    },

    /// `flowmux claude-teams [--count N] [-- args...]` — spin up a
    /// workspace with N panes, each running the `claude` CLI with the
    /// given args. Mirrors cmux's documented "claude-teams" launcher.
    ClaudeTeams {
        count: u8,
        args: Vec<String>,
        root: std::path::PathBuf,
    },

    /// Pin a browser command to one tab instead of the pane's active tab.
    /// Only browser actions and eval are accepted; nesting and open are rejected.
    BrowserReceipt {
        request: Box<Request>,
        condition: Option<BrowserWaitCondition>,
        timeout_ms: u64,
    },
    BrowserWithTask {
        task: uuid::Uuid,
        request: Box<Request>,
    },
    BrowserTask {
        pane: PaneId,
        details: BrowserTaskDetails,
    },
    BrowserForm {
        pane: PaneId,
        fields: Vec<BrowserFormField>,
    },
    BrowserControl {
        pane: PaneId,
        action: String,
    },
    BrowserOnSurface {
        surface: SurfaceId,
        request: Box<Request>,
    },
    /// `flowmux browser snapshot <pane>` — return a JSON snapshot
    /// of the page DOM/a11y tree (for agent automation).
    BrowserSnapshot {
        pane: PaneId,
    },
    /// Filter and bound a snapshot without choosing an action target.
    BrowserInspect {
        pane: PaneId,
        options: BrowserInspectOptions,
    },
    /// Inspect the connected browser backend and the target tab's readiness.
    BrowserDiagnose {
        pane: PaneId,
    },

    /// `flowmux browser eval <pane> <js>` — evaluate JS, return result.
    BrowserEval {
        pane: PaneId,
        source: String,
    },
    /// Evaluate a function body and wait for its returned Promise.
    BrowserEvalAsync {
        pane: PaneId,
        body: String,
        timeout_ms: u32,
    },
    BrowserDrag {
        pane: PaneId,
        from: [f64; 2],
        to: [f64; 2],
    },
    BrowserPointer {
        pane: PaneId,
        action: BrowserPointerAction,
        x: f64,
        y: f64,
    },
    BrowserFileChooser {
        pane: PaneId,
        action: BrowserFileChooserAction,
    },
    BrowserDialog {
        pane: PaneId,
        action: BrowserDialogAction,
    },
    BrowserDownload {
        pane: PaneId,
        action: BrowserDownloadAction,
    },
    BrowserMedia {
        pane: PaneId,
        target: String,
        action: BrowserMediaAction,
    },

    /// `flowmux import-cookies --from firefox [--domain example.com]`
    /// Reserved CLI operation. Interactive imports use the browser toolbar
    /// so the user can select a source profile and approve site access.
    ImportCookies {
        source: String,
        domain: Option<String>,
    },

    /// Close (withdraw) a desktop notification previously emitted by
    /// flowmux. The `desktop_id` is the string id we passed to
    /// `org.gtk.Notifications.AddNotification` — flowmux echoes it back
    /// via `Response::Notified` so the GUI can later ask the daemon to
    /// withdraw the entry once the user reads it through the in-app
    /// bell popover. Without this, `NeedsInput` toasts accumulate
    /// in the GNOME message tray and the dock badge stays pinned.
    CloseDesktopNotification {
        desktop_id: String,
    },

    /// `flowmuxctl tmux-compat -- <tmux args…>` — one tmux CLI
    /// invocation forwarded by the `tmux` shim in the agent shim dir.
    /// Backs Claude Code agent teams natively: swarm sessions become
    /// workspaces and teammate panes become flowmux panes (see
    /// `crate::tmux_compat`). `cwd` is the shim's working directory,
    /// used as the workspace root for `new-session`.
    TmuxCompat {
        args: Vec<String>,
        cwd: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BrowserElementState {
    Visible,
    Hidden,
    Enabled,
    Disabled,
    Checked,
    Unchecked,
    Selected,
    Expanded,
    Editable,
    Focused,
    Invalid,
}

/// Semantic filters are combined with AND; matching never chooses an action target.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BrowserInspectOptions {
    pub role: Option<String>,
    pub name: Option<String>,
    pub label: Option<String>,
    pub text: Option<String>,
    pub placeholder: Option<String>,
    pub within: Option<String>,
    pub exact: bool,
    pub interactive: bool,
    pub viewport: bool,
    pub max_nodes: Option<u32>,
    pub max_chars: Option<u32>,
    /// Model-facing form; omitted when false so older GUIs accept other options.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dense: bool,
}

/// Page reads never replace snapshot refs. `within` and `target` are refs from
/// the latest snapshot; the page script receives this value as its options.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserReadQuery {
    Read {
        within: Option<String>,
        offset: u32,
        max_chars: u32,
        links: bool,
    },
    Links {
        within: Option<String>,
        matching: Option<String>,
        max: u32,
    },
    Grep {
        within: Option<String>,
        pattern: String,
        regex: bool,
        ignore_case: bool,
        context: u32,
        max: u32,
    },
    Query {
        within: Option<String>,
        selector: String,
        attrs: Vec<String>,
        max: u32,
    },
    Options {
        target: String,
    },
}

impl BrowserReadQuery {
    /// Ref the page script runs against, if any.
    pub fn scope(&self) -> Option<&str> {
        match self {
            Self::Read { within, .. }
            | Self::Links { within, .. }
            | Self::Grep { within, .. }
            | Self::Query { within, .. } => within.as_deref(),
            Self::Options { target } => Some(target),
        }
    }

    pub fn verb(&self) -> &'static str {
        match self {
            Self::Read { .. } => "read",
            Self::Links { .. } => "links",
            Self::Grep { .. } => "grep",
            Self::Query { .. } => "query",
            Self::Options { .. } => "options",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum BrowserLoadAction {
    Navigate(String),
    Back,
    Forward,
    Reload,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum BrowserWaitCondition {
    Element {
        target: String,
        expect: BrowserElementExpectation,
    },
    ValueChanged {
        selector: String,
        #[serde(default)]
        before: Option<String>,
    },
    PopupReady {
        url: String,
        #[serde(default)]
        after_sequence: Option<u64>,
    },
    UrlExact(String),
    ElementState {
        selector: String,
        state: BrowserElementState,
    },
    Value {
        selector: String,
        value: String,
    },
    TextChanged {
        selector: String,
        #[serde(default)]
        before: Option<String>,
    },
    DownloadComplete {
        id: u64,
    },
    Selector(String),
    Text(String),
    Url(String),
    ReadyState(String),
    Js(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrowserTaskDetails {
    pub name: Option<String>,
    pub step: Option<String>,
    pub waiting: Option<String>,
    pub user_action: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserFormField {
    pub target: String,
    pub action: BrowserFormAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserFormAction {
    Fill(String),
    Select(String),
    Check(bool),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum BrowserElementExpectation {
    State(BrowserElementState),
    Value(String),
    Text(String),
    ValueChanged {
        #[serde(default)]
        before: Option<String>,
    },
    TextChanged {
        #[serde(default)]
        before: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "seconds", rename_all = "snake_case")]
pub enum BrowserMediaAction {
    Status,
    Play,
    Pause,
    Seek(f64),
    Mute,
    Unmute,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserDownloadAction {
    List,
    Cancel { id: u64 },
    Directory { path: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserDialogAction {
    Status,
    Accept { id: String, text: Option<String> },
    Dismiss { id: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BrowserPointerAction {
    Click,
    Dblclick,
    Hover,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserFileChooserAction {
    Status,
    Select {
        id: String,
        paths: Vec<PathBuf>,
        #[serde(default)]
        root: Option<PathBuf>,
    },
    Cancel {
        id: String,
    },
}

impl Request {
    /// Only these operations are guarded at GTK admission; never forward nested Host calls.
    pub fn supports_agent_context(&self) -> bool {
        match self {
            Self::BrowserOnSurface { request, .. }
            | Self::BrowserWithTask { request, .. }
            | Self::BrowserReceipt { request, .. } => request.supports_agent_context(),
            Self::Ping
            | Self::WorkspaceTree
            | Self::WorkspaceList
            | Self::WorkspaceCurrent
            | Self::WorkspaceCreate { .. }
            | Self::WorkspaceFocus { .. }
            | Self::AgentViewOpen { .. }
            | Self::AgentExplain { .. }
            | Self::PaneSplit { .. }
            | Self::TeamSpawn { .. }
            | Self::PaneSendKeys { .. }
            | Self::PaneReadScreen { .. }
            | Self::PaneFocus { .. }
            | Self::PaneResize { .. }
            | Self::PaneClose { .. }
            | Self::SurfaceCreate { .. }
            | Self::SurfaceFocus { .. }
            | Self::SurfaceClose { .. }
            | Self::BrowserOpen { .. }
            | Self::Chat { .. } => true,
            Self::BrowserNavigate { .. }
            | Self::BrowserBack { .. }
            | Self::BrowserForward { .. }
            | Self::BrowserReload { .. }
            | Self::BrowserLoad { .. }
            | Self::BrowserUrl { .. }
            | Self::BrowserTitle { .. }
            | Self::BrowserClick { .. }
            | Self::BrowserFill { .. }
            | Self::BrowserSelect { .. }
            | Self::BrowserScroll { .. }
            | Self::BrowserScrollPages { .. }
            | Self::BrowserType { .. }
            | Self::BrowserPress { .. }
            | Self::BrowserText { .. }
            | Self::BrowserValue { .. }
            | Self::BrowserAttr { .. }
            | Self::BrowserWait { .. }
            | Self::BrowserScreenshot { .. }
            | Self::BrowserDblClick { .. }
            | Self::BrowserHover { .. }
            | Self::BrowserFocus { .. }
            | Self::BrowserBlur { .. }
            | Self::BrowserCheck { .. }
            | Self::BrowserUncheck { .. }
            | Self::BrowserIsVisible { .. }
            | Self::BrowserIsEnabled { .. }
            | Self::BrowserIsChecked { .. }
            | Self::BrowserCount { .. }
            | Self::BrowserRead { .. }
            | Self::BrowserTask { .. }
            | Self::BrowserForm { .. }
            | Self::BrowserControl { .. }
            | Self::BrowserSnapshot { .. }
            | Self::BrowserInspect { .. }
            | Self::BrowserDiagnose { .. }
            | Self::BrowserEval { .. }
            | Self::BrowserEvalAsync { .. }
            | Self::BrowserDrag { .. }
            | Self::BrowserPointer { .. }
            | Self::BrowserFileChooser { .. }
            | Self::BrowserDialog { .. }
            | Self::BrowserDownload { .. }
            | Self::BrowserMedia { .. } => true,
            _ => false,
        }
    }
    /// Small state reads and native hook reports have independent admission.
    /// Browser operations (especially waits/eval) and layout changes stay on
    /// the regular endpoint; they cannot consume this reserved capacity.
    pub(crate) fn uses_control_socket(&self) -> bool {
        matches!(
            self,
            Self::Ping
                | Self::WorkspaceList
                | Self::WorkspaceTree
                | Self::AgentExplain { .. }
                | Self::TerminalProgramStatusQuery { .. }
                | Self::WorkspaceCurrent
                | Self::PaneReadScreen { .. }
                | Self::NotificationsList { .. }
                | Self::AgentSessionGet { .. }
                | Self::AgentSessionUpdate { .. }
                | Self::AgentSessionForget { .. }
                | Self::AgentSurfaceCurrent { .. }
                | Self::AgentSurfaceResolve { .. }
                | Self::AgentActivityUpdate { .. }
                | Self::AgentLifecycleUpdate { .. }
                | Self::Notify { .. }
                | Self::Ssh {
                    request: SshRequest::Status { .. }
                }
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    AgentHost {
        response: crate::agent_host::HostResponse,
    },
    TerminalProgramStatus {
        snapshot: Option<TerminalProgramSnapshot>,
    },
    AgentExplanations {
        agents: Vec<AgentExplanation>,
    },
    /// Returned only when a lifecycle request includes a notification. Legacy
    /// servers ignore that optional field and return Ok, allowing the client
    /// to deliver the notification through its older standalone request.
    AgentLifecycleReceipt {
        applied: bool,
    },
    Ssh {
        value: serde_json::Value,
    },
    Chat {
        value: serde_json::Value,
    },
    Ok,
    Pong,
    WorkspaceCreated {
        id: WorkspaceId,
    },
    WorkspaceList {
        ids: Vec<WorkspaceId>,
    },
    /// Reply to `WorkspaceTree`.
    Tree {
        workspaces: Vec<TreeWorkspace>,
    },
    /// Reply to `WorkspaceCurrent`. `id = None` when no workspace has
    /// been activated yet (e.g. an empty just-launched window).
    WorkspaceCurrent {
        id: Option<WorkspaceId>,
    },
    /// Reply to `PaneReadScreen` — the terminal buffer text.
    ScreenContents {
        text: String,
    },
    SurfaceCreated {
        id: SurfaceId,
        pane: PaneId,
    },
    PaneSplitDone {
        new_pane: PaneId,
    },
    BrowserResult {
        value: String,
    },
    BrowserOk,
    BrowserBoolResult {
        value: bool,
    },
    /// Reply to `BrowserOpen`. `placement_strategy` mirrors cmux's
    /// response field so agents can tell whether their URL was added
    /// as a tab to an existing right-sibling browser pane or whether
    /// the daemon created a fresh split for it.
    BrowserPaneOpened {
        pane: PaneId,
        placement_strategy: PlacementStrategy,
    },
    CookiesImported {
        count: usize,
    },
    /// Reply to `AgentSessionGet`. `session_id = None` means no
    /// previous session was recorded for this `(agent, surface)`.
    AgentSession {
        session_id: Option<String>,
    },
    /// Reply to `AgentSurfaceResolve`. `session_id` is the session the tab
    /// last reported; it differs from the requested one when the tab was
    /// found by its title or directory.
    AgentSurface {
        pane: PaneId,
        surface: SurfaceId,
        #[serde(default)]
        session_id: Option<String>,
    },
    /// `AgentSurfaceResolve` found multiple equally strong candidates. Exact
    /// session ambiguity also invalidates an exact match in another window;
    /// heuristic ambiguity may still be superseded by a unique exact binding.
    AgentSurfaceAmbiguous {
        exact_session: bool,
    },
    /// Reply to `Request::Notify`. Carries the `org.gtk.Notifications`
    /// id the daemon assigned, so the GUI can later issue
    /// `Request::CloseDesktopNotification` to drop the badge once the
    /// user reads it inside flowmux. `None` means no desktop toast was
    /// actually sent (the notifications daemon was unreachable, or the
    /// toast was suppressed).
    Notified {
        desktop_id: Option<String>,
    },
    /// Reply to `NotificationsList`.
    Notifications {
        entries: Vec<NotificationSummary>,
        unread_count: usize,
    },
    /// Reply to notification state-management requests.
    NotificationState {
        changed: bool,
    },
    /// Reply to `Request::TmuxCompat` — a process-exit mirror the shim
    /// reproduces 1:1 (status code, stdout, stderr).
    TmuxCompatResult(crate::tmux_compat::TmuxCompatOutput),
    Error(RpcError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<flowmux_core::AgentViewBinding>,
    pub id: NotificationId,
    pub title: String,
    pub body: String,
    pub level: NotificationLevel,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub read: bool,
    pub pane: Option<PaneId>,
    pub surface: Option<SurfaceId>,
    pub workspace: Option<WorkspaceId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum RpcError {
    /// Rejected before invoking the handler; no effects from this request.
    Busy(String),
    Unimplemented(String),
    NotFound(String),
    InvalidArgument(String),
    Io(String),
    Internal(String),
}

/// Async events pushed from daemon to subscribers (e.g. notification toast).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    NotificationRaised {
        workspace: WorkspaceId,
        body: String,
        level: NotificationLevel,
    },
    PortListening {
        workspace: WorkspaceId,
        port: u16,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_program_snapshot_keeps_owner_revision_and_query_admission() {
        let surface = SurfaceId::new();
        let snapshot = TerminalProgramSnapshot {
            generation: uuid::Uuid::new_v4(),
            owner_pid: 123,
            revision: 4,
            records: vec!["7501;state=blocked:kind=question".into()],
        };
        let request = Request::TerminalProgramStatus {
            surface,
            snapshot: snapshot.clone(),
        };
        assert!(
            !request.uses_control_socket(),
            "large snapshots must not consume reserved hook admission"
        );
        match roundtrip_request(request) {
            Request::TerminalProgramStatus {
                surface: actual,
                snapshot: actual_snapshot,
            } => {
                assert_eq!(actual, surface);
                assert_eq!(actual_snapshot, snapshot);
            }
            _ => panic!("wrong request"),
        }
        let query = Request::TerminalProgramStatusQuery { surface };
        assert!(query.uses_control_socket());
        assert!(
            matches!(roundtrip_request(query), Request::TerminalProgramStatusQuery { surface: actual } if actual == surface)
        );
        let response = Response::TerminalProgramStatus {
            snapshot: Some(snapshot.clone()),
        };
        let restored: Response =
            serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
        assert!(
            matches!(restored, Response::TerminalProgramStatus { snapshot: Some(actual) } if actual == snapshot)
        );
    }

    #[test]
    fn agent_view_open_keeps_legacy_requests_and_guards_explicit_moves() {
        let pane = PaneId::new();
        let instance = flowmux_core::AgentInstanceId::new();
        let legacy: Request = serde_json::from_value(serde_json::json!({
            "verb": "agent_view_open", "pane": pane, "instance": instance,
        }))
        .unwrap();
        assert!(matches!(
            legacy,
            Request::AgentViewOpen {
                expected_attachment: None,
                ..
            }
        ));
        let expected = crate::agent_host::AttachmentKey {
            instance,
            epoch: uuid::Uuid::new_v4(),
            lease: uuid::Uuid::new_v4(),
            generation: 7,
        };
        assert!(matches!(roundtrip_request(Request::AgentViewOpen {
            pane, instance, expected_attachment: Some(expected),
        }), Request::AgentViewOpen { expected_attachment: Some(actual), .. } if actual == expected));
    }

    #[test]
    fn agent_explanation_defaults_to_all_surfaces_and_uses_control_admission() {
        let all: Request = serde_json::from_value(serde_json::json!({
            "verb": "agent_explain"
        }))
        .unwrap();
        assert!(matches!(all, Request::AgentExplain { surface: None }));
        assert!(all.uses_control_socket());
        let surface = SurfaceId::new();
        let one: Request = serde_json::from_value(serde_json::json!({
            "verb": "agent_explain", "surface": surface
        }))
        .unwrap();
        assert!(matches!(one, Request::AgentExplain { surface: Some(id) } if id == surface));
        assert!(one.uses_control_socket());
    }

    #[test]
    fn screenshot_without_capture_mode_keeps_viewport_behavior() {
        let request: Request = serde_json::from_value(serde_json::json!({
            "verb": "browser_screenshot", "pane": PaneId::new(), "path": "/tmp/page.png"
        }))
        .unwrap();
        assert!(matches!(
            request,
            Request::BrowserScreenshot {
                full_page: false,
                element: None,
                ..
            }
        ));
    }

    #[test]
    fn request_envelope_uses_tagged_newline_json_shape() {
        let pane = PaneId::new();
        let env = Envelope {
            id: 42,
            payload: Payload::Request(Request::PaneSplit {
                pane,
                direction: SplitDirection::Vertical,
            }),
        };

        let value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&env).unwrap()).unwrap();
        assert_eq!(value["id"], 42);
        assert_eq!(value["kind"], "request");
        assert_eq!(value["verb"], "pane_split");
        assert_eq!(value["pane"], pane.to_string());
        assert_eq!(value["direction"], "vertical");
    }

    #[test]
    fn notification_id_does_not_collide_with_envelope_id() {
        let id = NotificationId::new();
        for request in [
            Request::NotificationOpen { id },
            Request::NotificationMarkRead { id },
        ] {
            let env = Envelope {
                id: 42,
                payload: Payload::Request(request),
            };
            let json = serde_json::to_string(&env).unwrap();
            let decoded: Envelope = serde_json::from_str(&json).unwrap();

            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&json).unwrap()["id"],
                42
            );
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&json).unwrap()["notification_id"],
                id.to_string()
            );
            assert!(matches!(
                decoded.payload,
                Payload::Request(Request::NotificationOpen { id: got })
                    | Payload::Request(Request::NotificationMarkRead { id: got })
                    if got == id
            ));
        }
    }

    #[test]
    fn describe_workspaces_flattens_panes_and_marks_active_tab() {
        use flowmux_core::{
            AgentActivity, AgentPresence, AgentStatus, Pane, PaneContent, PaneSurface, Surface,
            SurfaceKind, Workspace, WorkspaceId,
        };
        let term = || SurfaceKind::Terminal {
            shell: None,
            cwd: None,
        };
        let tab1 = SurfaceId::new();
        let tab2 = SurfaceId::new();
        let leaf_id = PaneId::new();
        let mut shell = PaneSurface {
            id: tab1,
            title: "shell".into(),
            title_locked: false,
            kind: term(),
            scrollback: None,
            agent_binding: None,
            shell_binding: None,
            agent: None,
        };
        shell.agent = Some(AgentPresence::new(
            "codex",
            AgentActivity::Running,
            Some(1234),
        ));
        let leaf = Pane::Leaf {
            id: leaf_id,
            content: PaneContent::Tabs {
                active: tab2,
                surfaces: vec![
                    shell,
                    PaneSurface {
                        id: tab2,
                        title: "docs".into(),
                        title_locked: false,
                        kind: SurfaceKind::Browser { initial_url: None },
                        scrollback: None,
                        agent_binding: None,
                        shell_binding: None,
                        agent: None,
                    },
                ],
            },
        };
        let ws = Workspace {
            id: WorkspaceId::new(),
            name: "demo".into(),
            custom_title: None,
            location: flowmux_core::WorkspaceLocation::Local {
                root_dir: "/tmp/demo".into(),
            },
            git: None,
            listening_ports: vec![],
            surfaces: vec![Surface {
                id: SurfaceId::new(),
                kind: term(),
                title: "s".into(),
                root_pane: leaf,
            }],
            color: None,
        };

        let tree = describe_workspaces(std::slice::from_ref(&ws));
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "demo");
        assert_eq!(tree[0].panes.len(), 1);
        assert_eq!(tree[0].panes[0].id, leaf_id);
        let tabs = &tree[0].panes[0].tabs;
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].kind, "terminal");
        assert_eq!(tabs[1].kind, "browser");
        assert_eq!(
            tabs[0].agent.as_ref().map(|a| a.status),
            Some(AgentStatus::Working)
        );
        assert!(!tabs[0].active, "tab1 is not the active surface");
        assert!(tabs[1].active, "tab2 is the active surface");
    }

    #[test]
    fn surface_kind_label_reports_editor() {
        let kind = SurfaceKind::Editor {
            workspace_root: "/tmp/프로젝트".into(),
            session: flowmux_core::EditorSessionState::default(),
        };

        assert_eq!(surface_kind_label(&kind), "editor");
    }

    #[test]
    fn capabilities_lists_verbs_and_unsupported_and_round_trips() {
        let caps = capabilities();
        // A few representative verbs the agent docs promise.
        for v in [
            "open",
            "snapshot",
            "click",
            "is-visible",
            "count",
            "eval",
            "wait",
            "screenshot",
        ] {
            assert!(
                caps.browser_verbs.iter().any(|s| s == v),
                "missing browser verb {v}"
            );
        }
        // The CDP-only features must be reported as unsupported.
        for u in ["viewport", "screencast"] {
            assert!(
                caps.unsupported.iter().any(|s| s == u),
                "missing unsupported feature {u}"
            );
        }
        // No verb should appear in both lists.
        for v in &caps.browser_verbs {
            assert!(!caps.unsupported.contains(v), "{v} is both supported+not");
        }
        assert_eq!(caps.cookie_import_browsers, COOKIE_IMPORT_BROWSERS);
        let json = serde_json::to_string(&caps).unwrap();
        assert_eq!(serde_json::from_str::<Capabilities>(&json).unwrap(), caps);
    }

    #[test]
    fn surface_create_and_created_round_trip() {
        let workspace = WorkspaceId::new();
        let request = Request::SurfaceCreate {
            workspace,
            cwd: Some(PathBuf::from("/tmp/new-tab")),
            shell: Some("/bin/dash".into()),
        };
        let request_json = serde_json::to_string(&request).unwrap();
        assert!(matches!(
            serde_json::from_str::<Request>(&request_json).unwrap(),
            Request::SurfaceCreate { workspace: got, cwd: Some(cwd), shell: Some(shell) }
                if got == workspace
                    && cwd == std::path::Path::new("/tmp/new-tab")
                    && shell == "/bin/dash"
        ));

        let legacy_json =
            format!(r#"{{"verb":"surface_create","workspace":"{workspace}","cwd":null}}"#);
        assert!(matches!(
            serde_json::from_str::<Request>(&legacy_json).unwrap(),
            Request::SurfaceCreate { workspace: got, cwd: None, shell: None }
                if got == workspace
        ));

        let id = SurfaceId::new();
        let pane = PaneId::new();
        let response = Response::SurfaceCreated { id, pane };
        let response_json = serde_json::to_string(&response).unwrap();
        assert!(matches!(
            serde_json::from_str::<Response>(&response_json).unwrap(),
            Response::SurfaceCreated { id: got_id, pane: got_pane }
                if got_id == id && got_pane == pane
        ));
    }

    #[test]
    fn browser_open_carries_target_and_direction() {
        let env = Envelope {
            id: 1,
            payload: Payload::Request(Request::BrowserOpen {
                url: "https://example.com/".into(),
                target_pane: None,
                direction: SplitDirection::Vertical,
            }),
        };
        let s = serde_json::to_string(&env).unwrap();
        let back: Envelope = serde_json::from_str(&s).unwrap();
        match back.payload {
            Payload::Request(Request::BrowserOpen {
                url,
                target_pane,
                direction,
            }) => {
                assert_eq!(url, "https://example.com/");
                assert!(target_pane.is_none());
                assert_eq!(direction, SplitDirection::Vertical);
            }
            other => panic!("wrong payload: {other:?}"),
        }
    }

    #[test]
    fn browser_navigate_roundtrips() {
        let pane = PaneId::new();
        let env = Envelope {
            id: 7,
            payload: Payload::Request(Request::BrowserNavigate {
                pane,
                url: "https://x/".into(),
            }),
        };
        let s = serde_json::to_string(&env).unwrap();
        let back: Envelope = serde_json::from_str(&s).unwrap();
        match back.payload {
            Payload::Request(Request::BrowserNavigate { pane: p, url }) => {
                assert_eq!(p, pane);
                assert_eq!(url, "https://x/");
            }
            other => panic!("wrong payload: {other:?}"),
        }
    }

    #[test]
    fn browser_fill_carries_target_and_value() {
        let pane = PaneId::new();
        let env = Envelope {
            id: 9,
            payload: Payload::Request(Request::BrowserFill {
                pane,
                target: "e1".into(),
                value: "alice@example.com".into(),
            }),
        };
        let back: Envelope = serde_json::from_str(&serde_json::to_string(&env).unwrap()).unwrap();
        match back.payload {
            Payload::Request(Request::BrowserFill {
                pane: p,
                target,
                value,
            }) => {
                assert_eq!(p, pane);
                assert_eq!(target, "e1");
                assert_eq!(value, "alice@example.com");
            }
            other => panic!("wrong payload: {other:?}"),
        }
    }

    #[test]
    fn browser_scroll_preserves_xy_signs() {
        let pane = PaneId::new();
        let env = Envelope {
            id: 11,
            payload: Payload::Request(Request::BrowserScroll {
                pane,
                target: "e1".into(),
                x: -10,
                y: 20,
            }),
        };
        let back: Envelope = serde_json::from_str(&serde_json::to_string(&env).unwrap()).unwrap();
        match back.payload {
            Payload::Request(Request::BrowserScroll { x, y, .. }) => {
                assert_eq!(x, -10);
                assert_eq!(y, 20);
            }
            other => panic!("wrong payload: {other:?}"),
        }
    }

    #[test]
    fn browser_pane_opened_response_serializes() {
        let pane = PaneId::new();
        let r = Response::BrowserPaneOpened {
            pane,
            placement_strategy: PlacementStrategy::SplitRight,
        };
        let s = serde_json::to_string(&r).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        assert!(matches!(
            back,
            Response::BrowserPaneOpened {
                pane: p,
                placement_strategy: PlacementStrategy::SplitRight,
            } if p == pane
        ));
    }

    #[test]
    fn agent_session_update_roundtrips() {
        let surface = SurfaceId::new();
        let req = Request::AgentSessionUpdate {
            agent: "claude".into(),
            surface,
            session_id: "sess-abc".into(),
        };
        match roundtrip_request(req) {
            Request::AgentSessionUpdate {
                agent,
                surface: s,
                session_id,
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(s, surface);
                assert_eq!(session_id, "sess-abc");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn terminal_output_event_roundtrips_with_surface_identity() {
        let surface = SurfaceId::new();
        match roundtrip_request(Request::TerminalOutput {
            surface,
            alternate_screen: Some(true),
        }) {
            Request::TerminalOutput {
                surface: decoded,
                alternate_screen,
            } => {
                assert_eq!(decoded, surface);
                assert_eq!(alternate_screen, Some(true));
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn agent_session_response_some_and_none_serialize() {
        let s = serde_json::to_string(&Response::AgentSession {
            session_id: Some("xyz".into()),
        })
        .unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Response::AgentSession { session_id: Some(s) } if s == "xyz"));

        let s = serde_json::to_string(&Response::AgentSession { session_id: None }).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Response::AgentSession { session_id: None }));
    }

    #[test]
    fn browser_pane_opened_carries_placement_strategy_on_wire() {
        let pane = PaneId::new();
        let s = serde_json::to_string(&Response::BrowserPaneOpened {
            pane,
            placement_strategy: PlacementStrategy::ReuseRightSibling,
        })
        .unwrap();
        // Wire shape: snake_case strategy, alongside pane uuid.
        assert!(
            s.contains(r#""placement_strategy":"reuse_right_sibling""#),
            "wire should expose snake_case strategy: {s}"
        );
        assert!(s.contains(&pane.to_string()));
    }

    #[test]
    fn browser_bool_result_serializes() {
        let s = serde_json::to_string(&Response::BrowserBoolResult { value: true }).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Response::BrowserBoolResult { value: true }));
    }

    #[test]
    fn rpc_errors_roundtrip_with_code_and_message() {
        let err = Response::Error(RpcError::InvalidArgument("bad pane".into()));
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains(r#""code":"invalid_argument""#));

        let back: Response = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back,
            Response::Error(RpcError::InvalidArgument(message)) if message == "bad pane"
        ));
    }

    // -- helpers ---------------------------------------------------------

    /// Serialize → deserialize a Request through an Envelope and
    /// pull the Request back out, panicking on any non-Request
    /// payload. Used by every per-verb roundtrip check below.
    fn roundtrip_request(req: Request) -> Request {
        let env = Envelope {
            id: 1,
            payload: Payload::Request(req),
        };
        let s = serde_json::to_string(&env).unwrap();
        let back: Envelope = serde_json::from_str(&s).unwrap();
        match back.payload {
            Payload::Request(r) => r,
            other => panic!("expected request, got {other:?}"),
        }
    }

    fn wire_value(req: &Request) -> serde_json::Value {
        let env = Envelope {
            id: 1,
            payload: Payload::Request(req.clone()),
        };
        serde_json::from_str(&serde_json::to_string(&env).unwrap()).unwrap()
    }

    // -- per-verb roundtrip tests ----------------------------------------

    #[test]
    fn browser_back_roundtrips() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserBack { pane }) {
            Request::BrowserBack { pane: p } => assert_eq!(p, pane),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_forward_roundtrips() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserForward { pane }) {
            Request::BrowserForward { pane: p } => assert_eq!(p, pane),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_reload_roundtrips() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserReload { pane }) {
            Request::BrowserReload { pane: p } => assert_eq!(p, pane),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_url_roundtrips() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserUrl { pane }) {
            Request::BrowserUrl { pane: p } => assert_eq!(p, pane),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_title_roundtrips() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserTitle { pane }) {
            Request::BrowserTitle { pane: p } => assert_eq!(p, pane),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_click_carries_target() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserClick {
            pane,
            target: "e7".into(),
        }) {
            Request::BrowserClick { pane: p, target } => {
                assert_eq!(p, pane);
                assert_eq!(target, "e7");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_select_carries_target_and_value() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserSelect {
            pane,
            target: "e3".into(),
            value: "USD".into(),
        }) {
            Request::BrowserSelect {
                pane: p,
                target,
                value,
            } => {
                assert_eq!(p, pane);
                assert_eq!(target, "e3");
                assert_eq!(value, "USD");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_type_preserves_unicode_text() {
        let pane = PaneId::new();
        let text = "hello\nworld hi\t↩️";
        match roundtrip_request(Request::BrowserType {
            pane,
            text: text.into(),
        }) {
            Request::BrowserType { text: t, .. } => assert_eq!(t, text),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_press_carries_named_key() {
        let pane = PaneId::new();
        for key in ["Enter", "Escape", "ArrowDown", "F12"] {
            match roundtrip_request(Request::BrowserPress {
                pane,
                key: key.into(),
            }) {
                Request::BrowserPress { key: k, .. } => assert_eq!(k, key),
                other => panic!("wrong variant: {other:?}"),
            }
        }
    }

    #[test]
    fn chat_requests_roundtrip() {
        let surface = SurfaceId::new();
        let request = roundtrip_request(Request::Chat {
            request: ChatRequest::Send {
                target: ChatTarget {
                    pane: None,
                    surface: Some(surface),
                },
                text: "Review the parser".into(),
            },
        });
        // An agent the Agent Host runs sends it through the Host to its GUI.
        assert!(request.supports_agent_context());
        let Request::Chat {
            request: ChatRequest::Send { target, text },
        } = request
        else {
            panic!("expected a chat send");
        };
        assert_eq!(target.surface, Some(surface));
        assert_eq!(text, "Review the parser");
        assert!(matches!(
            roundtrip_request(Request::Chat {
                request: ChatRequest::Resolve { history: surface }
            }),
            Request::Chat {
                request: ChatRequest::Resolve { history }
            } if history == surface
        ));
    }

    #[test]
    fn browser_text_value_attr_roundtrip() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserText {
            pane,
            target: "e1".into(),
        }) {
            Request::BrowserText { target, .. } => assert_eq!(target, "e1"),
            other => panic!("wrong variant: {other:?}"),
        }
        match roundtrip_request(Request::BrowserValue {
            pane,
            target: "e2".into(),
        }) {
            Request::BrowserValue { target, .. } => assert_eq!(target, "e2"),
            other => panic!("wrong variant: {other:?}"),
        }
        match roundtrip_request(Request::BrowserAttr {
            pane,
            target: "e3".into(),
            name: "href".into(),
        }) {
            Request::BrowserAttr { target, name, .. } => {
                assert_eq!(target, "e3");
                assert_eq!(name, "href");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_eval_preserves_source_verbatim() {
        let pane = PaneId::new();
        let src = "(function(){ return JSON.stringify({a:1, b:'x \\\"y\\\"'}); })()";
        match roundtrip_request(Request::BrowserEval {
            pane,
            source: src.into(),
        }) {
            Request::BrowserEval { source, .. } => assert_eq!(source, src),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_snapshot_roundtrips() {
        let pane = PaneId::new();
        match roundtrip_request(Request::BrowserSnapshot { pane }) {
            Request::BrowserSnapshot { pane: p } => assert_eq!(p, pane),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_open_with_explicit_target_serializes_uuid_string() {
        let target = PaneId::new();
        let req = Request::BrowserOpen {
            url: "https://x/".into(),
            target_pane: Some(target),
            direction: SplitDirection::Horizontal,
        };
        let v = wire_value(&req);
        assert_eq!(v["verb"], "browser_open");
        assert_eq!(v["url"], "https://x/");
        assert_eq!(v["target_pane"], target.to_string());
        assert_eq!(v["direction"], "horizontal");
    }

    #[test]
    fn browser_open_with_no_target_serializes_null() {
        let req = Request::BrowserOpen {
            url: "https://x/".into(),
            target_pane: None,
            direction: SplitDirection::Vertical,
        };
        let v = wire_value(&req);
        assert!(v["target_pane"].is_null());
        assert_eq!(v["direction"], "vertical");
    }

    // -- wire-shape regression checks ------------------------------------

    #[test]
    fn each_browser_verb_is_snake_case_on_wire() {
        let pane = PaneId::new();
        let cases: Vec<(Request, &str)> = vec![
            (
                Request::BrowserNavigate {
                    pane,
                    url: "u".into(),
                },
                "browser_navigate",
            ),
            (Request::BrowserBack { pane }, "browser_back"),
            (Request::BrowserForward { pane }, "browser_forward"),
            (Request::BrowserReload { pane }, "browser_reload"),
            (
                Request::BrowserScrollPages {
                    pane,
                    within: None,
                    pages: -1.5,
                },
                "browser_scroll_pages",
            ),
            (
                Request::BrowserRead {
                    pane,
                    query: BrowserReadQuery::Options {
                        target: "e1".into(),
                    },
                },
                "browser_read",
            ),
            (
                Request::BrowserLoad {
                    pane,
                    action: BrowserLoadAction::Navigate("about:blank".into()),
                    timeout_ms: 1000,
                },
                "browser_load",
            ),
            (Request::BrowserUrl { pane }, "browser_url"),
            (Request::BrowserTitle { pane }, "browser_title"),
            (
                Request::BrowserClick {
                    pane,
                    target: "e1".into(),
                },
                "browser_click",
            ),
            (
                Request::BrowserFill {
                    pane,
                    target: "e1".into(),
                    value: "v".into(),
                },
                "browser_fill",
            ),
            (
                Request::BrowserSelect {
                    pane,
                    target: "e1".into(),
                    value: "v".into(),
                },
                "browser_select",
            ),
            (
                Request::BrowserScroll {
                    pane,
                    target: "e1".into(),
                    x: 0,
                    y: 0,
                },
                "browser_scroll",
            ),
            (
                Request::BrowserType {
                    pane,
                    text: "t".into(),
                },
                "browser_type",
            ),
            (
                Request::BrowserPress {
                    pane,
                    key: "Enter".into(),
                },
                "browser_press",
            ),
            (
                Request::BrowserText {
                    pane,
                    target: "e1".into(),
                },
                "browser_text",
            ),
            (
                Request::BrowserValue {
                    pane,
                    target: "e1".into(),
                },
                "browser_value",
            ),
            (
                Request::BrowserAttr {
                    pane,
                    target: "e1".into(),
                    name: "href".into(),
                },
                "browser_attr",
            ),
            (Request::BrowserSnapshot { pane }, "browser_snapshot"),
            (
                Request::BrowserEval {
                    pane,
                    source: "1".into(),
                },
                "browser_eval",
            ),
        ];
        for (req, verb) in cases {
            let v = wire_value(&req);
            assert_eq!(
                v["verb"], verb,
                "wire verb mismatch for {verb}: got {:?}",
                v["verb"]
            );
        }
    }

    // -- response shape tests ------------------------------------------

    #[test]
    fn browser_ok_response_serializes() {
        let s = serde_json::to_string(&Response::BrowserOk).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Response::BrowserOk));
    }

    #[test]
    fn browser_result_response_carries_string() {
        let r = Response::BrowserResult {
            value: r#"{"url":"about:blank","title":"","nodes":[]}"#.into(),
        };
        let s = serde_json::to_string(&r).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        match back {
            Response::BrowserResult { value } => {
                assert!(value.contains("about:blank"));
                // The value should round-trip as parseable browser snapshot JSON.
                let _: serde_json::Value = serde_json::from_str(&value).unwrap();
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn browser_bool_result_response_false_path() {
        let s = serde_json::to_string(&Response::BrowserBoolResult { value: false }).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Response::BrowserBoolResult { value: false }));
    }
}
