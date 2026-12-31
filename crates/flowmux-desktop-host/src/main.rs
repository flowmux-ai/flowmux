// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop terminal host. One process per desktop. Only structural changes send
//! a layout; PTY bytes use separate frames and never enter the layout model.
use anyhow::{anyhow, ensure, Context, Result};
use flowmux_core::{
    pick_workspace_color, terminal_tab_title_for_cwd, Pane, PaneContent, PaneId, PaneSurface,
    RemoveOutcome, SplitDirection, SurfaceId, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    thread,
};
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

mod activity;
mod browser;
mod chat_undo;
mod cli_limits;
mod daemon;
mod desktop;
mod gateway;
#[cfg(unix)]
mod handoff;
mod history;
#[cfg(windows)]
mod hook_clock;
mod lineage;
mod managed;
mod modes;
mod native;
mod offline;
mod ssh;
mod ssh_history;
mod store_key;
#[cfg(unix)]
mod tmux;
mod worker;
#[derive(Clone)]
struct Launch {
    #[cfg(windows)]
    direct: bool,
    storage: Option<history::Storage>,
    team_agent: bool,
    #[cfg(unix)]
    resume: bool,
    args: Vec<String>,
    shell: Option<PathBuf>,
    program: Option<String>,
    workspace: WorkspaceId,
    pane: PaneId,
    id: SurfaceId,
    cwd: PathBuf,
}
impl Launch {
    fn vars(&self) -> Vec<(&'static str, String)> {
        let mut vars = vec![
            ("FLOWMUX_WORKSPACE_ID", self.workspace.to_string()),
            ("FLOWMUX_TAB_ID", self.workspace.to_string()),
            ("FLOWMUX_PANE_ID", self.pane.to_string()),
            ("FLOWMUX_SURFACE_ID", self.id.to_string()),
            ("TERM", "xterm-256color".into()),
            ("COLORTERM", "truecolor".into()),
            ("TERM_PROGRAM", "flowmux".into()),
        ];
        #[cfg(unix)]
        use flowmux_ipc::agent_host::{hook_timebase_ns, HOOK_TIMEBASE_ENV};
        #[cfg(windows)]
        use hook_clock::{hook_timebase_ns, HOOK_TIMEBASE_ENV};
        if let Some(base) = hook_timebase_ns() {
            vars.push((HOOK_TIMEBASE_ENV, base.to_string()));
        }
        #[cfg(windows)]
        if let Ok(token) = std::env::var("FLOWMUX_DESKTOP_CLI_TOKEN") {
            vars.push(("FLOWMUX_CLI_TOKEN", token));
        }
        #[cfg(windows)]
        if let Ok(cli) = std::env::var("FLOWMUX_DESKTOP_BUNDLED_CLI") {
            vars.push(("FLOWMUX_BUNDLED_CLI_PATH", cli));
        }
        if let Ok(endpoint) = std::env::var("FLOWMUX_DESKTOP_SOCKET") {
            let socket = if std::env::var_os("FLOWMUX_DESKTOP_ENDPOINT").is_some() {
                gateway::path(&endpoint)
            } else {
                endpoint
            };
            vars.push(("FLOWMUX_SOCKET_PATH", socket))
        }
        vars
    }
}
struct Spawned {
    process: platform::Process,
    pid: u32,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    wait: Box<dyn FnOnce() -> Exit + Send>,
}
/// How a tab's process ended, kept while its tab stays open.
#[derive(Clone, Copy, Default, Serialize)]
struct Exit {
    code: Option<i32>,
    signal: Option<i32>,
    // "oom" or "pressure" when memory explains the signal.
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<&'static str>,
}
#[derive(Clone)]
struct Output(Arc<Mutex<daemon::Sink>>);
impl Output {
    fn json(&self, value: &impl Serialize) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .frame(b"J", &serde_json::to_vec(value)?)?;
        Ok(())
    }
    fn layout(&self, state: &mut Layout) -> Result<()> {
        for space in &mut state.spaces {
            space.refresh_name();
        }
        let mut sink = self.0.lock().unwrap();
        sink.layout(&state.pids);
        sink.frame(b"J", &serde_json::to_vec(state)?)?;
        Ok(())
    }
}
struct InputChunk {
    // Only renderer input consumes a slot in the terminal paste queue.
    renderer: bool,
    bytes: Vec<u8>,
    // CLI writes have no renderer credit to release.
    receipt: Option<tokio::sync::oneshot::Sender<io::Result<()>>>,
}
struct Session {
    command: Option<String>,
    announced_cwd: bool,
    managed: bool,
    stop_requested: Option<std::time::Instant>,
    // Release blocked workers before closing the pseudoconsole.
    credit: Arc<mpsc::SyncSender<()>>,
    input: mpsc::SyncSender<InputChunk>,
    size: offline::Size,
    process: platform::Process,
}
enum Event {
    #[cfg(unix)]
    Hosted(String, Result<serde_json::Value>),
    Attach(daemon::Client),
    Detach,
    Scan,
    Native {
        peer: u32,
        packet: serde_json::Value,
        reply: tokio::sync::oneshot::Sender<serde_json::Value>,
    },
    Terminal {
        packet: serde_json::Value,
        reply: tokio::sync::oneshot::Sender<Result<offline::Route>>,
    },
    Command(String),
    CommandError(&'static str),
    SshReady(SurfaceId, u32),
    Exited(SurfaceId, u32, Exit),
    CheckTeam,
    Stop,
}
type Events = mpsc::SyncSender<Event>;
impl Spawned {
    fn attach(self, id: SurfaceId, out: Output, events: Events, ssh: bool) -> Session {
        let Spawned {
            mut reader,
            mut writer,
            process,
            wait,
            pid,
        } = self;
        // At most 32 unacknowledged 16 KiB chunks per surface. Closing drops
        // the credit sender, unblocking even a reader stalled on a hidden view.
        let (credit, permits) = mpsc::sync_channel(32);
        for _ in 0..32 {
            credit.send(()).unwrap()
        }
        let credit = Arc::new(credit);
        let detached = Arc::downgrade(&credit);
        let written = out.clone();
        let mut login = ssh.then(|| (ssh::Login::new(id), events.clone()));
        thread::spawn(move || {
            let tag = format!("D{id}");
            let mut buf = [0; 16384];
            while permits.recv().is_ok() {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Some((marker, tx)) = &mut login {
                            if marker.read(&buf[..n]) {
                                let _ = tx.send(Event::SshReady(id, pid));
                                login = None;
                            }
                        }
                        let sent = out.0.lock().unwrap().data(id, tag.as_bytes(), &buf[..n]);
                        match sent {
                            Ok(true) => {}
                            Ok(false) => {
                                let Some(credit) = detached.upgrade() else {
                                    break;
                                };
                                let _ = credit.try_send(());
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });
        let (input, queue) = mpsc::sync_channel::<InputChunk>(32);
        thread::spawn(move || {
            for chunk in queue {
                if chunk.receipt.as_ref().is_some_and(|tx| tx.is_closed()) {
                    continue;
                }
                let result = writer.write_all(&chunk.bytes);
                let failed = result.is_err();
                if let Some(receipt) = chunk.receipt {
                    let _ = receipt.send(result);
                } else if chunk.renderer
                    && !failed
                    && written.json(&serde_json::json!({"written":id})).is_err()
                {
                    break;
                }
                if failed {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let exit = wait();
            let _ = events.send(Event::Exited(id, pid, exit));
        });
        Session {
            command: None,
            announced_cwd: false,
            managed: false,
            stop_requested: None,
            size: offline::Size::INITIAL,
            input,
            credit,
            process,
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
struct Space {
    // Retain the destination even when the only remaining tab is a browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh: Option<ssh::Connection>,
    // A background tab keeps its surface and running process. The source
    // pane can go away before the user asks to bring the tab back.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    background: Option<PaneId>,
    #[serde(default)]
    team: bool,
    #[serde(default)]
    cwd: PathBuf,
    id: WorkspaceId,
    name: String,
    name_locked: Option<bool>,
    color: String,
    root: Pane,
    focus: PaneId,
    /// Earlier focused panes, the latest last.
    #[serde(skip)]
    visited: Vec<PaneId>,
}
impl Space {
    fn focus_pane(&mut self, pane: PaneId) {
        if self.focus != pane {
            let left = std::mem::replace(&mut self.focus, pane);
            self.visited.retain(|id| *id != left);
            self.visited.push(left);
        }
    }
    fn refresh_name(&mut self) {
        // Older layouts stored only the name. Preserve unrecognized labels.
        let locked = self.name_locked.get_or_insert_with(|| {
            self.name != terminal_tab_title_for_cwd(Some(&self.cwd)) && self.name != "Terminal"
        });
        if *locked {
            return;
        }
        if let Some(title) = self
            .root
            .active_surface_id(self.focus)
            .and_then(|id| self.root.surface_title(self.focus, id))
            .filter(|title| !title.trim().is_empty())
        {
            // Tabs shorten a long folder name. The side panel has room for all of it.
            let folder = self
                .root
                .terminal_surface_cwd(self.focus)
                .filter(|cwd| title == terminal_tab_title_for_cwd(Some(cwd)))
                .and_then(|cwd| Some(cwd.file_name()?.to_string_lossy().into_owned()));
            self.name = folder.unwrap_or_else(|| title.to_owned());
        }
    }
    fn tab_cwd(&self, pane: PaneId) -> PathBuf {
        self.root
            .terminal_surface_cwd(pane)
            .unwrap_or_else(|| self.cwd.clone())
    }

    fn remove(&mut self, pane: PaneId) -> bool {
        match self.root.clone().remove_leaf(pane) {
            RemoveOutcome::Replaced(root) => {
                self.root = root;
                self.visited.retain(|id| *id != pane);
                if self.focus == pane {
                    let recent = self.visited.pop();
                    self.focus = recent.or_else(|| self.root.first_leaf_id()).unwrap()
                }
                false
            }
            RemoveOutcome::EntirelyRemoved => true,
            RemoveOutcome::NotFound(_) => false,
        }
    }
    fn find(&self, id: SurfaceId) -> Option<PaneId> {
        let mut found = None;
        self.root.for_each_leaf(|p| {
            if self.root.find_surface_ref(p, id).is_some() {
                found = Some(p)
            }
        });
        found
    }
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenSpec {
    #[serde(skip)]
    managed: Option<worker::Command>,
    // Only the local CLI gateway can supply an executable for a Team split.
    #[serde(skip)]
    worker: Option<worker::Worker>,
    #[cfg(unix)]
    #[serde(skip)]
    relay: Option<handoff::Target>,
    #[serde(skip)]
    ssh: Option<ssh::Connection>,
    #[serde(skip)]
    storage: Option<history::Storage>,
    #[serde(skip)]
    args: Vec<String>,
    // Only `new-tab --shell` through the local CLI gateway.
    #[serde(skip)]
    shell: Option<PathBuf>,
    template: bool,
    pane: Option<PaneId>,
    direction: Option<SplitDirection>,
    cwd: Option<PathBuf>,
    team: bool,
    background: bool,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Command {
    #[cfg(unix)]
    ControlHosted {
        request: String,
        action: handoff::Control,
    },
    #[cfg(unix)]
    ListHosted {
        request: String,
    },
    #[cfg(unix)]
    AttachHosted {
        request: String,
        target: handoff::Target,
    },
    SaveAgents,
    DiscardAgents,
    AssignTeam {
        request: String,
        source: SurfaceId,
        tasks: Vec<native::team::Assignment>,
    },
    CancelTask {
        task: uuid::Uuid,
    },
    DisconnectSsh {
        workspace: WorkspaceId,
    },
    ReconnectSsh {
        id: SurfaceId,
    },
    // `flowmuxctl ssh connect`. Never on the renderer's action list.
    CreateSsh {
        request: String,
        ssh: ssh::Connection,
        name: Option<String>,
        #[serde(default)]
        command: Vec<String>,
    },
    CheckedClose {
        request: String,
        pane: PaneId,
        surface: Option<SurfaceId>,
        expected: Vec<SurfaceId>,
    },
    ChatBranch {
        request: String,
        source: SurfaceId,
    },
    ChatSwitch {
        request: String,
        id: SurfaceId,
        from: String,
        to: String,
    },
    BrowserPopup {
        source: SurfaceId,
        id: SurfaceId,
    },
    BrowserOpen {
        request: String,
        query: serde_json::Value,
    },
    BrowserScript {
        request: String,
        query: serde_json::Value,
        selector: Option<String>,
    },
    ForkTerminal {
        id: SurfaceId,
        pane: PaneId,
        session: String,
    },
    Create {
        request: String,
        spec: Box<OpenSpec>,
    },
    SelectTab {
        pane: PaneId,
        id: SurfaceId,
    },
    EditorSession {
        id: SurfaceId,
        session: flowmux_core::EditorSessionState,
    },
    Directory {
        id: SurfaceId,
        cwd: PathBuf,
        #[serde(default)]
        remote_only: bool,
        host: Option<String>,
    },
    Launch {
        ssh: Option<ssh::Connection>,
        name: Option<String>,
        #[serde(default)]
        template: bool,
        #[serde(default)]
        team: bool,
        pane: Option<PaneId>,
        workspace: Option<WorkspaceId>,
        cwd: Option<PathBuf>,
        program: Option<String>,
        #[serde(default)]
        yolo: bool,
    },
    Surface {
        request: Option<String>,
        pane: PaneId,
        kind: String,
        value: String,
        cwd: Option<PathBuf>,
        /// Where a file dropped from Files opens: beside the pane or at a tab.
        direction: Option<SplitDirection>,
        index: Option<usize>,
    },
    ResumeSession {
        storage: Option<history::Storage>,
        pane: PaneId,
        provider: String,
        session: String,
        cwd: PathBuf,
        yolo: bool,
        #[serde(default)]
        split: bool,
        /// Reopen an unsaved Claude fork from this parent, keeping its session ID.
        fork_of: Option<String>,
    },
    Workspace {
        workspace: Option<WorkspaceId>,
        source: Option<SurfaceId>,
    },
    Background {
        id: SurfaceId,
    },
    BackgroundWorkspace {
        workspace: WorkspaceId,
    },
    Shell {
        path: Option<PathBuf>,
    },
    Extract {
        id: SurfaceId,
        workspace: WorkspaceId,
    },
    // GTK's New Agent > Chat from the creation menu opens a workspace with only the chat.
    ChatWorkspace {
        request: Option<String>,
        workspace: WorkspaceId,
        agent: String,
        cwd: PathBuf,
    },
    Reorder {
        workspace: WorkspaceId,
        index: usize,
    },
    Select {
        workspace: WorkspaceId,
    },
    Name {
        workspace: WorkspaceId,
        name: String,
    },
    Color {
        workspace: WorkspaceId,
        color: String,
    },
    CloseWorkspace {
        workspace: WorkspaceId,
    },
    CloseWorkspaces {
        workspaces: Vec<WorkspaceId>,
    },
    ClosePane {
        pane: PaneId,
    },
    New {
        pane: PaneId,
    },
    Split {
        pane: PaneId,
        direction: SplitDirection,
    },
    Ratio {
        pane: PaneId,
        ratio: f32,
    },
    Activate {
        id: SurfaceId,
    },
    Close {
        id: SurfaceId,
        opener: Option<SurfaceId>,
    },
    Rename {
        id: SurfaceId,
        title: String,
    },
    Move {
        id: SurfaceId,
        pane: PaneId,
        index: usize,
    },
    SplitTab {
        id: SurfaceId,
        pane: PaneId,
        direction: SplitDirection,
    },
    Input {
        id: SurfaceId,
        data: String,
        #[serde(default)]
        binary: bool,
    },
    Ack {
        id: SurfaceId,
    },
    TitleSignal {
        id: SurfaceId,
        title: String,
    },
    AgentScreen {
        id: SurfaceId,
        pid: u32,
        text: String,
    },
    AgyAllowOnce {
        id: SurfaceId,
        pid: u32,
    },
    Resize {
        id: SurfaceId,
        cols: u16,
        rows: u16,
    },
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Layout {
    spaces: Vec<Space>,
    // Close all can leave a usable empty desktop. Other final closes still exit.
    #[serde(default, skip_deserializing)]
    keep_open: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    ssh: HashMap<SurfaceId, ssh::Connection>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    ssh_ready: Vec<SurfaceId>,
    /// Retain SSH diagnostics and a failed last-shell recovery until user action.
    /// OpenSSH exits with 255 when its connection fails or is lost.
    #[serde(default, skip_deserializing, skip_serializing_if = "HashMap::is_empty")]
    exited: HashMap<SurfaceId, Exit>,
    current: Option<WorkspaceId>,
    #[serde(default, skip_deserializing)]
    pids: HashMap<SurfaceId, u32>,
    // Changing the default shell does not change existing ConPTY sessions.
    #[cfg(windows)]
    #[serde(default, skip_deserializing, skip_serializing_if = "HashMap::is_empty")]
    shells: HashMap<SurfaceId, String>,
}
impl Layout {
    fn record_child(&mut self, id: SurfaceId, child: &Spawned) {
        self.pids.insert(id, child.pid);
        #[cfg(windows)]
        if let Some(shell) = &child.process.shell {
            self.shells.insert(id, shell.clone());
        } else {
            self.shells.remove(&id);
        }
    }

    fn pane(&self, id: PaneId) -> Result<usize> {
        self.spaces
            .iter()
            .position(|w| w.root.active_surface_id(id).is_some())
            .ok_or_else(|| anyhow!(gateway::Rpc::NotFound("Unknown pane")))
    }
    fn locate(&self, id: SurfaceId) -> Result<(usize, PaneId)> {
        self.spaces
            .iter()
            .enumerate()
            .find_map(|(i, w)| w.find(id).map(|p| (i, p)))
            .ok_or_else(|| anyhow!(gateway::Rpc::NotFound("Unknown tab")))
    }
    fn remove_space(&mut self, i: usize) {
        if self.current == Some(self.spaces.remove(i).id) {
            // Prefer the nearest visible neighbor. A parked workspace is out of view.
            let (before, after) = self.spaces.split_at(i);
            self.current = before
                .iter()
                .rev()
                .chain(after)
                .find(|s| s.background.is_none())
                .or(self.spaces.first())
                .map(|s| s.id)
        }
    }
    fn close_workspace(&mut self, workspace: WorkspaceId) {
        if let Some(i) = self.spaces.iter().position(|w| w.id == workspace) {
            self.remove_space(i)
        }
    }
    fn remove_pane(&mut self, i: usize, pane: PaneId) {
        if self.spaces[i].remove(pane) {
            self.remove_space(i)
        }
    }
    fn close(&mut self, id: SurfaceId) {
        if let Ok((i, p)) = self.locate(id) {
            if let Some((_, true)) = self.spaces[i].root.take_surface_from_leaf(p, id) {
                self.remove_pane(i, p)
            }
        }
    }
    fn validate_move(&self, src: usize, dst: usize) -> Result<()> {
        ensure!(
            src == dst || (self.spaces[src].ssh.is_none() && self.spaces[dst].ssh.is_none()),
            "Moving tabs across SSH workspaces is not supported"
        );
        Ok(())
    }
    fn move_tab(&mut self, id: SurfaceId, pane: PaneId, index: usize) -> Result<()> {
        let (src, from) = self.locate(id)?;
        let dst = self.pane(pane)?;
        // Parking extracts a tab temporarily. It can always return to the
        // original pane, even in an SSH workspace.
        if self.spaces[src].background != Some(pane) {
            self.validate_move(src, dst)?;
        }
        if from == pane {
            self.spaces[src]
                .root
                .reorder_surface_in_leaf(pane, id, index);
        } else {
            let (tab, empty) = self.spaces[src]
                .root
                .take_surface_from_leaf(from, id)
                .unwrap();
            self.spaces[dst]
                .root
                .insert_surface_into_leaf(pane, tab, index)
                .expect("validated tab destination");
            if empty {
                self.remove_pane(src, from)
            }
        }
        self.activate(id)
    }
    // Detaching creates a new workspace around the existing surface. No
    // placeholder PTY is started, including when this is the last tab.
    fn extract(&mut self, id: SurfaceId, workspace: WorkspaceId) -> Result<()> {
        self.check_new(workspace)?;
        let (src, pane) = self.locate(id)?;
        let (tab, empty) = self.spaces[src]
            .root
            .take_surface_from_leaf(pane, id)
            .ok_or_else(|| anyhow!("Tab no longer available"))?;
        let ssh = self.ssh.get(&id).or(self.spaces[src].ssh.as_ref()).cloned();
        let cwd = self.spaces[src].cwd.clone();
        if empty {
            self.remove_pane(src, pane);
        }
        self.adopt(workspace, tab, cwd, ssh);
        Ok(())
    }
    fn chat_workspace(
        &mut self,
        workspace: WorkspaceId,
        agent: String,
        cwd: PathBuf,
    ) -> Result<SurfaceId> {
        self.check_new(workspace)?;
        ensure!(
            matches!(
                agent.as_str(),
                "codex" | "claude" | "gemini" | "opencode" | "agy" | "cline"
            ),
            "Unsupported chat agent"
        );
        desktop::check_dir(&cwd)?;
        let tab = PaneSurface::chat(agent, cwd.clone());
        let id = tab.id;
        self.adopt(workspace, tab, cwd, None);
        Ok(id)
    }
    fn check_new(&self, workspace: WorkspaceId) -> Result<()> {
        ensure!(
            !self.spaces.iter().any(|w| w.id == workspace),
            "Duplicate workspace"
        );
        Ok(())
    }
    // Make a focused workspace whose single pane holds one existing tab.
    fn adopt(
        &mut self,
        workspace: WorkspaceId,
        tab: PaneSurface,
        cwd: PathBuf,
        ssh: Option<ssh::Connection>,
    ) {
        let used = self
            .spaces
            .iter()
            .map(|w| w.color.clone())
            .collect::<Vec<_>>();
        let focus = PaneId::new();
        self.spaces.push(Space {
            ssh,
            background: None,
            team: false,
            id: workspace,
            cwd,
            name: tab.title.clone(),
            name_locked: Some(false),
            color: pick_workspace_color(&used, workspace.0.as_u128()),
            focus,
            visited: Vec::new(),
            root: Pane::Leaf {
                id: focus,
                content: PaneContent::Tabs {
                    active: tab.id,
                    surfaces: vec![tab],
                },
            },
        });
        self.keep_open = false;
        self.current = Some(workspace);
    }
    fn split_tab(&mut self, id: SurfaceId, pane: PaneId, direction: SplitDirection) -> Result<()> {
        let (src, from) = self.locate(id)?;
        let dst = self.pane(pane)?;
        self.validate_move(src, dst)?;
        // A split moves the existing surface. Validate both endpoints before
        // removing anything and never spawn a temporary shell.
        if from == pane && self.spaces[src].root.surface_count(from) == Some(1) {
            return Ok(());
        }
        let (tab, empty) = self.spaces[src]
            .root
            .take_surface_from_leaf(from, id)
            .unwrap();
        let content = PaneContent::Tabs {
            active: id,
            surfaces: vec![tab],
        };
        self.spaces[dst]
            .root
            .split_leaf(pane, direction, 0.5, content)
            .expect("validated split target");
        if empty {
            self.remove_pane(src, from);
        }
        self.activate(id)
    }
    fn background(&mut self, id: SurfaceId) -> Result<()> {
        let (src, pane) = self.locate(id)?;
        ensure!(
            self.spaces[src].background.is_none(),
            "Tab is already in Background"
        );
        let previous = self.current;
        let destination = WorkspaceId::new();
        let team = self.spaces[src].team;
        self.extract(id, destination)?;
        let parked = self.spaces.last_mut().unwrap();
        parked.background = Some(pane);
        parked.team = team;
        self.current = previous
            .filter(|id| self.spaces.iter().any(|w| w.id == *id))
            .or_else(|| {
                self.spaces
                    .iter()
                    .find(|w| w.background.is_none())
                    .map(|w| w.id)
            })
            .or(Some(destination));
        Ok(())
    }
    fn activate(&mut self, id: SurfaceId) -> Result<()> {
        let (i, p) = self.locate(id)?;
        if let Some(source) = self.spaces[i].background {
            if self
                .pane(source)
                .is_ok_and(|dst| dst != i && self.spaces[dst].background.is_none())
            {
                return self.move_tab(id, source, usize::MAX);
            }
            self.spaces[i].background = None;
        }
        let w = &mut self.spaces[i];
        w.root.set_active_surface(p, id);
        w.focus_pane(p);
        self.current = Some(w.id);
        Ok(())
    }
    fn add(&mut self, at: Option<PaneId>, direction: Option<SplitDirection>) -> Result<Launch> {
        self.add_bound(at, direction, None)
    }
    fn add_bound(
        &mut self,
        at: Option<PaneId>,
        direction: Option<SplitDirection>,
        binding: Option<(flowmux_core::AgentViewBinding, PathBuf)>,
    ) -> Result<Launch> {
        let parent = at.map(|p| self.pane(p).map(|i| (i, p))).transpose()?;
        let cwd = match parent {
            Some((i, p)) => self.spaces[i].tab_cwd(p),
            None => std::env::current_dir()?,
        };
        let title = terminal_tab_title_for_cwd(Some(&cwd));
        let (agent, directory) = binding.unzip();
        let mut tab = PaneSurface::terminal(&title, directory.or_else(|| Some(cwd.clone())));
        tab.agent_binding = agent;
        let id = tab.id;
        let content = || PaneContent::Tabs {
            active: id,
            surfaces: vec![tab.clone()],
        };
        if let Some((i, p)) = parent {
            let root = &mut self.spaces[i].root;
            if let Some(dir) = direction {
                root.split_leaf(p, dir, 0.5, content()).unwrap();
            } else {
                root.add_surface_to_leaf(p, tab).unwrap();
            }
        } else {
            let focus = PaneId::new();
            let workspace = WorkspaceId::new();
            self.keep_open = false;
            let used = self
                .spaces
                .iter()
                .map(|w| w.color.clone())
                .collect::<Vec<_>>();
            self.spaces.push(Space {
                ssh: None,
                background: None,
                team: false,
                id: workspace,
                cwd: cwd.clone(),
                name: title,
                name_locked: Some(false),
                color: pick_workspace_color(&used, workspace.0.as_u128()),
                focus,
                visited: Vec::new(),
                root: Pane::Leaf {
                    id: focus,
                    content: content(),
                },
            });
        }
        self.activate(id)?;
        let (i, pane) = self.locate(id)?;
        Ok(Launch {
            team_agent: false,
            #[cfg(windows)]
            direct: false,
            storage: None,
            #[cfg(unix)]
            resume: false,
            args: vec![],
            shell: None,
            program: None,
            workspace: self.spaces[i].id,
            pane,
            id,
            cwd,
        })
    }
}
struct Host {
    #[cfg(unix)]
    ipc: Option<tokio::runtime::Handle>,
    shell: Option<PathBuf>,
    state: Layout,
    sessions: HashMap<SurfaceId, Session>,
    out: Output,
    events: Events,
    detected: HashMap<SurfaceId, activity::Provider>,
    // Retain only the classification and recognized status line, never the prompt.
    screens: HashMap<SurfaceId, (flowmux_core::AgentStatus, Option<String>)>,
    /// Agents named by the screen of a connected SSH tab. Display only.
    remote: HashMap<SurfaceId, (String, flowmux_core::AgentStatus)>,
    // Last OSC title per terminal. ConPTY repeats it when it repaints.
    titles: HashMap<SurfaceId, String>,
    bindings: HashMap<SurfaceId, native::Binding>,
    forks: HashMap<SurfaceId, lineage::Pending>,
    fork_writer: lineage::Writer,
    team: native::team::Team,
    // Tabs that reconnect once another tab of their workspace has logged in.
    ssh_queue: Vec<SurfaceId>,
}
impl Host {
    /// Whether another tab is logging in. Its connection then serves this one,
    /// so starting both would ask for the password twice.
    fn awaits_login(&self, id: SurfaceId) -> bool {
        let shared = |id: &SurfaceId| {
            cfg!(unix)
                && matches!(
                    self.state.ssh.get(id),
                    Some(ssh::Connection::Options { .. })
                )
        };
        let Ok((i, _)) = self.state.locate(id) else {
            return false;
        };
        let space = &self.state.spaces[i];
        let mut live = self
            .sessions
            .keys()
            .filter(|id| shared(id) && space.find(**id).is_some())
            .peekable();
        shared(&id) && live.peek().is_some() && !live.any(|id| self.state.ssh_ready.contains(id))
    }
    fn reconnect_ssh(&mut self, id: SurfaceId) -> Result<()> {
        ensure!(
            self.sessions.len() < desktop::MAX_TERMINALS,
            "Too many desktop terminals"
        );
        let s = &mut self.state;
        let dest = s.ssh.get(&id).ok_or_else(|| anyhow!("Not an SSH tab"))?;
        let program = format!("ssh:{}", dest.host());
        let (i, pane) = s.locate(id)?;
        let space = &s.spaces[i];
        let child = platform::spawn(&crate::Launch {
            team_agent: false,
            #[cfg(windows)]
            direct: false,
            storage: None,
            #[cfg(unix)]
            resume: false,
            id,
            pane,
            workspace: space.id,
            cwd: existing_dir(&space.cwd, &space.cwd),
            shell: self.shell.clone(),
            program: Some(program),
            #[cfg(unix)]
            args: dest.args(id, ssh::control_path(space.id).as_deref(), &[])?,
            #[cfg(windows)]
            args: dest.args(id, None, &[])?,
        })?;
        s.pids.insert(id, child.pid);
        self.sessions.insert(
            id,
            child.attach(
                id,
                self.out.clone(),
                self.events.clone(),
                matches!(dest, ssh::Connection::Options { .. }),
            ),
        );
        Ok(())
    }
    fn publish(&mut self) -> Result<()> {
        let spaces = &self.state.spaces;
        self.state
            .ssh
            .retain(|id, _| spaces.iter().any(|w| w.find(*id).is_some()));
        self.sessions
            .retain(|id, _| spaces.iter().any(|w| w.find(*id).is_some()));
        self.state
            .pids
            .retain(|id, _| self.sessions.contains_key(id));
        #[cfg(windows)]
        self.state
            .shells
            .retain(|id, _| self.sessions.contains_key(id));
        self.state
            .ssh_ready
            .retain(|id| self.sessions.contains_key(id));
        self.ssh_queue
            .retain(|id| self.state.ssh.contains_key(id) && !self.sessions.contains_key(id));
        while let Some(i) =
            (0..self.ssh_queue.len()).find(|&i| !self.awaits_login(self.ssh_queue[i]))
        {
            let id = self.ssh_queue.remove(i);
            if let Err(error) = self.reconnect_ssh(id) {
                self.out
                    .json(&serde_json::json!({"error":error.to_string()}))?;
            }
        }
        let s = &mut self.state;
        s.exited.retain(|id, _| {
            !s.pids.contains_key(id) && s.spaces.iter().any(|w| w.find(*id).is_some())
        });
        self.bindings.retain(|id, _| self.sessions.contains_key(id));
        self.forks.retain(|id, _| self.sessions.contains_key(id));
        self.detected.retain(|id, _| self.sessions.contains_key(id));
        self.screens.retain(|id, _| self.detected.contains_key(id));
        self.remote.retain(|id, _| s.ssh.contains_key(id));
        self.titles
            .retain(|id, _| self.sessions.contains_key(id) || s.locate(*id).is_ok());
        self.out.layout(&mut self.state)?;
        self.update_team(false)
    }
    fn open(
        &mut self,
        spec: OpenSpec,
        requested: Option<WorkspaceId>,
        program: Option<String>,
    ) -> Result<Launch> {
        let OpenSpec {
            managed,
            worker,
            #[cfg(unix)]
            relay,
            mut args,
            mut ssh,
            storage,
            shell,
            template,
            pane: p,
            direction: d,
            mut cwd,
            team,
            background,
            name,
        } = spec;
        // Resolve the active tab before add() changes focus. A moved local
        // terminal stays local, while a browser uses the workspace default.
        #[cfg(unix)]
        let binding = relay.as_ref().map(|r| (r.binding, r.cwd.clone()));
        #[cfg(windows)]
        let binding = None;
        if let Some(pane) = p.filter(|_| {
            managed.is_none()
                && worker.is_none()
                && binding.is_none()
                && program.is_none()
                && ssh.is_none()
        }) {
            let space = &self.state.spaces[self.state.pane(pane)?];
            let active = space
                .root
                .active_surface_id(pane)
                .ok_or_else(|| anyhow!("Missing active tab"))?;
            ssh = self.state.ssh.get(&active).cloned();
            if ssh.is_none()
                && !space
                    .root
                    .find_surface_ref(pane, active)
                    .is_some_and(|t| matches!(t.kind, flowmux_core::SurfaceKind::Terminal { .. }))
            {
                ssh.clone_from(&space.ssh);
            }
        }
        let program = if let Some(connection) = &mut ssh {
            ensure!(
                program.is_none() && !team && !template,
                "Invalid SSH launch"
            );
            ensure!(shell.is_none(), "SSH tabs use the remote login shell");
            if let Some(path) = cwd.take() {
                connection.set_directory(path)?;
            }
            Some(format!("ssh:{}", connection.host()))
        } else {
            program
        };
        // An agent or a worker must not run in a folder nobody chose.
        let shell_only = (program.is_none() || ssh.is_some())
            && managed.is_none()
            && worker.is_none()
            && binding.is_none();
        ensure!(
            self.sessions.len() + 1 + usize::from(template) <= desktop::MAX_TERMINALS,
            "Too many desktop terminals"
        );
        // Commit only once the shell has started, so a failed split leaves no ghost tab.
        let mut next = self.state.clone();
        let mut ctx = next.add_bound(p, d, binding)?;
        if let Some(workspace) = requested {
            ensure!(
                p.is_none() && !self.state.spaces.iter().any(|w| w.id == workspace),
                "Duplicate workspace"
            );
            next.spaces.last_mut().unwrap().id = workspace;
            next.current = Some(workspace);
            ctx.workspace = workspace;
        }
        if p.is_none() {
            next.spaces.last_mut().unwrap().team = team;
        }
        if let Some(path) = cwd {
            if p.is_none() {
                let space = next.spaces.last_mut().unwrap();
                space.name = terminal_tab_title_for_cwd(Some(&path));
                space.cwd = path.clone();
            }
            desktop::check_dir(&path)?;
            next.directory(ctx.id, path.clone())?;
            ctx.cwd = path;
        } else if shell_only && !ctx.cwd.is_dir() {
            let (i, _) = next.locate(ctx.id)?;
            ctx.cwd = existing_dir(&ctx.cwd, &next.spaces[i].cwd);
            next.directory(ctx.id, ctx.cwd.clone())?;
        }
        if let Some(name) = program {
            desktop::check_program(&name)?;
            if let Some(dest) = name.strip_prefix("ssh:") {
                let connection = ssh.unwrap_or_else(|| ssh::Connection::Alias(dest.into()));
                #[cfg(unix)]
                let control = ssh::control_path(ctx.workspace);
                #[cfg(windows)]
                let control: Option<std::path::PathBuf> = None;
                args = connection.args(ctx.id, control.as_deref(), &args)?;
                let (i, pane) = next.locate(ctx.id)?;
                next.spaces[i]
                    .root
                    .rename_surface(pane, ctx.id, dest.to_owned());
                if p.is_none() {
                    next.spaces[i].name = dest.to_owned();
                    next.spaces[i].ssh = Some(connection.clone());
                }
                next.ssh.insert(ctx.id, connection);
            }
            ctx.team_agent = team && p.is_some() && matches!(name.as_str(), "codex" | "claude");
            if ctx.team_agent {
                let (i, pane) = next.locate(ctx.id)?;
                ensure!(next.spaces[i].team, "Select a Team workspace");
                next.spaces[i]
                    .root
                    .rename_surface(pane, ctx.id, format!("{name} · Team"));
            }
            ctx.program = Some(name);
            ctx.args = std::mem::take(&mut args);
            ctx.storage = storage;
        }
        #[cfg(unix)]
        if let Some(r) = relay {
            r.configure(&mut next, &mut ctx)?;
        }
        if p.is_none() {
            if let Some(label) = name.filter(|s| !s.trim().is_empty()) {
                let space = next.spaces.last_mut().unwrap();
                space.name = label.trim().to_owned();
                space.name_locked = Some(true);
            }
        }
        if background && self.state.current.is_some() {
            next.current = self.state.current;
        }
        // A split from the CLI or tmux must not take the keyboard from the user.
        if background && d.is_some() {
            let i = next.pane(ctx.pane)?;
            next.spaces[i].focus_pane(self.state.spaces[i].focus);
        }
        ctx.shell = shell.or_else(|| self.shell.clone());
        let mut recipient = if ctx.team_agent {
            ctx.program.clone()
        } else {
            None
        };
        if let Some(worker) = worker {
            let i = next.pane(ctx.pane)?;
            next.spaces[i].focus = self.state.spaces[i].focus;
            next.spaces[i]
                .root
                .rename_surface(ctx.pane, ctx.id, worker.role);
            recipient = worker.command.configure(&mut ctx);
        }
        let is_managed = managed.is_some();
        if let Some(command) = managed {
            ensure!(ctx.program.is_none(), "Invalid managed tab");
            command.configure(&mut ctx);
            #[cfg(windows)]
            {
                ctx.direct = ctx.program.is_none();
            }
            ctx.args = args;
            if background {
                let space = next.spaces.last_mut().unwrap();
                space.background = Some(ctx.pane);
            }
        }
        let mut tests = None;
        if template {
            ensure!(
                p.is_none() && ctx.program.is_none(),
                "Expected a new terminal workspace"
            );
            let space = next.spaces.last_mut().unwrap();
            space.name = "Agent + tests + browser".into();
            space.name_locked = Some(true);
            space.root.rename_surface(ctx.pane, ctx.id, "agent".into());
            let browser = PaneSurface::browser("browser", "about:blank".into());
            let content = PaneContent::Tabs {
                active: browser.id,
                surfaces: vec![browser],
            };
            space
                .root
                .split_leaf(ctx.pane, SplitDirection::Vertical, 0.5, content)
                .ok_or_else(|| anyhow!("Invalid template pane"))?;
            let mut cmd = next.add(Some(ctx.pane), Some(SplitDirection::Horizontal))?;
            next.spaces
                .last_mut()
                .unwrap()
                .root
                .rename_surface(cmd.pane, cmd.id, "tests".into());
            cmd.shell = ctx.shell.clone();
            let process = platform::spawn(&cmd)?;
            next.record_child(cmd.id, &process);
            tests = Some((cmd.id, process));
        }
        let child = platform::spawn(&ctx)?;
        if let Some(agent) = recipient {
            self.team.register(ctx.id, agent);
        }
        next.record_child(ctx.id, &child);
        self.state = next;
        self.out.layout(&mut self.state)?;
        self.sessions.insert(
            ctx.id,
            child.attach(
                ctx.id,
                self.out.clone(),
                self.events.clone(),
                matches!(
                    self.state.ssh.get(&ctx.id),
                    Some(ssh::Connection::Options { .. })
                ),
            ),
        );
        let session = self.sessions.get_mut(&ctx.id).unwrap();
        session.managed = is_managed;
        session.command = ctx
            .program
            .clone()
            .or_else(|| ctx.shell.as_ref().map(|p| p.display().to_string()));
        if let Some((id, process)) = tests {
            self.sessions.insert(
                id,
                process.attach(id, self.out.clone(), self.events.clone(), false),
            );
        }
        Ok(ctx)
    }
    fn opened(&mut self, request: Option<String>, result: Result<SurfaceId>) -> Result<()> {
        let result = result.and_then(|id| self.publish().map(|()| id));
        match request {
            Some(key) => self.cli_reply(key, result.map(|id| serde_json::json!(id))),
            None => result.map(|_| ()),
        }
    }
    fn cli_reply(&self, request: String, result: Result<serde_json::Value>) -> Result<()> {
        self.out.json(&match result {
            Ok(value) => serde_json::json!({"created":request,"value":value}),
            Err(e) => serde_json::json!({"created":request,"failure":e.to_string()}),
        })
    }
    fn workspace_cwd(&self, id: SurfaceId) -> Option<PathBuf> {
        use flowmux_core::SurfaceKind;
        let (i, pane) = self.state.locate(id).ok()?;
        let tab = self.state.spaces[i].root.find_surface_ref(pane, id)?;
        let cwd = match &tab.kind {
            SurfaceKind::Chat { cwd, .. } => Some(cwd.clone()),
            SurfaceKind::Terminal { cwd, .. } if !self.state.ssh.contains_key(&id) => {
                // A shell without OSC 7 may have changed directories since the last scan.
                if tab.agent_binding.is_some() || self.sessions.get(&id)?.announced_cwd {
                    cwd.clone()
                } else {
                    self.state
                        .pids
                        .get(&id)
                        .and_then(|&pid| flowmux_procmon::process_cwd(pid))
                        .or_else(|| cwd.clone())
                }
            }
            _ => None,
        };
        cwd.filter(|path| desktop::check_dir(path).is_ok())
    }
    fn command(&mut self, cmd: Command) -> Result<()> {
        use Command::*;
        let s = &mut self.state;
        match cmd {
            #[cfg(unix)]
            ControlHosted { request, action } => {
                let Some(ipc) = &self.ipc else {
                    return self.cli_reply(request, Err(anyhow!("Missing desktop connection")));
                };
                let events = self.events.clone();
                ipc.spawn(async move {
                    let result = action.run().await;
                    let _ = daemon::send(&events, Event::Hosted(request, result)).await;
                });
                return Ok(());
            }
            #[cfg(unix)]
            ListHosted { request } => {
                let Some(ipc) = &self.ipc else {
                    return self.cli_reply(request, Err(anyhow!("Missing desktop connection")));
                };
                let events = self.events.clone();
                ipc.spawn(async move {
                    let result = handoff::snapshot().await;
                    let _ = daemon::send(&events, Event::Hosted(request, result)).await;
                });
                return Ok(());
            }
            #[cfg(unix)]
            AttachHosted { request, target } => {
                let result = target.open(self).map(|ctx| serde_json::json!(ctx.id));
                return self.cli_reply(request, result);
            }
            SaveAgents => return self.save_agents(),
            DiscardAgents => return native::restore_agents::discard(),
            AssignTeam {
                request,
                source,
                tasks,
            } => {
                let result = self.assign_team(source, tasks);
                self.cli_reply(request, result)?;
                return self.update_team(false);
            }
            CancelTask { task } => {
                self.team.cancel(task)?;
                return self.update_team(false);
            }
            DisconnectSsh { workspace } => {
                let space = s
                    .spaces
                    .iter()
                    .find(|w| w.id == workspace && w.ssh.is_some())
                    .ok_or_else(|| anyhow!("Unknown SSH workspace"))?;
                self.sessions
                    .retain(|id, _| !s.ssh.contains_key(id) || space.find(*id).is_none());
                self.ssh_queue.retain(|id| space.find(*id).is_none());
            }
            ReconnectSsh { id } => {
                ensure!(!self.sessions.contains_key(&id), "SSH is already connected");
                // Asking again for a waiting tab starts it now.
                if self.awaits_login(id) && !self.ssh_queue.contains(&id) {
                    self.ssh_queue.push(id);
                    return Ok(());
                }
                self.ssh_queue.retain(|other| *other != id);
                self.reconnect_ssh(id)?;
            }
            ForkTerminal { id, pane, session } => return self.branch(id, pane, session),
            CheckedClose {
                request,
                pane,
                surface,
                expected,
            } => {
                let result = s
                    .cli_close(pane, surface, Some(&expected))
                    .and_then(|()| self.publish())
                    .map(|()| serde_json::Value::Null);
                return self.cli_reply(request, result);
            }
            ChatSwitch {
                request,
                id,
                from,
                to,
            } => {
                let result = s.locate(id).and_then(|(index, pane)| {
                    ensure!(
                        s.spaces[index].root.switch_chat_agent(pane, id, &from, &to),
                        "Chat agent changed or unavailable"
                    );
                    Ok(serde_json::json!(id))
                });
                if result.is_ok() {
                    self.out.layout(s)?;
                }
                return self.cli_reply(request, result);
            }
            ChatBranch { request, source } => {
                let result = s.chat_branch(source);
                if result.is_ok() {
                    self.out.layout(s)?;
                }
                return self.cli_reply(request, result.map(|id| serde_json::json!(id)));
            }
            BrowserPopup { source, id } => browser::popup(s, source, id)?,
            BrowserOpen { request, query } => {
                let result = browser::open(s, &query);
                if result.is_ok() {
                    self.out.layout(s)?;
                }
                return self.cli_reply(request, result);
            }
            BrowserScript {
                request,
                query,
                selector,
            } => return self.cli_reply(request, browser::script(&query, selector.as_deref())),
            CreateSsh {
                request,
                ssh,
                name,
                command,
            } => {
                let spec = OpenSpec {
                    ssh: Some(ssh),
                    name,
                    args: command,
                    ..Default::default()
                };
                return self.command(Create {
                    request,
                    spec: Box::new(spec),
                });
            }
            Create { request, spec } => {
                let result = match self.open(*spec, None, None) {
                    Ok(tab) => {
                        serde_json::json!({"created":request,"workspace":tab.workspace,"pane":tab.pane,"surface":tab.id})
                    }
                    Err(error) => {
                        serde_json::json!({"created":request,"failure":error.to_string()})
                    }
                };
                self.out.json(&result)?;
                return Ok(());
            }
            SelectTab { pane, id } => {
                let (i, p) = s.locate(id)?;
                ensure!(p == pane, gateway::Rpc::NotFound("No such target"));
                s.spaces[i].focus = p;
                s.spaces[i].root.set_active_surface(p, id);
            }
            Workspace { workspace, source } => {
                let spec = OpenSpec {
                    cwd: source.and_then(|id| self.workspace_cwd(id)),
                    ..Default::default()
                };
                return self.open(spec, workspace, None).map(drop);
            }
            Launch {
                ssh,
                name,
                template,
                pane,
                workspace,
                cwd,
                program,
                team,
                yolo,
            } => {
                let args = if yolo {
                    history::auto_flags(program.as_deref().unwrap_or_default())?
                } else {
                    Vec::new()
                };
                return self
                    .open(
                        OpenSpec {
                            args,
                            ssh,
                            name,
                            template,
                            pane,
                            cwd,
                            team,
                            ..Default::default()
                        },
                        workspace,
                        program,
                    )
                    .map(drop);
            }
            EditorSession { id, session } => {
                let Ok((index, pane)) = s.locate(id) else {
                    return Ok(());
                };
                if !s.spaces[index]
                    .root
                    .set_surface_editor_session(pane, id, session)
                {
                    return Ok(());
                }
            }
            Directory {
                id,
                cwd,
                remote_only,
                host,
            } => {
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Ok(());
                };
                // Remote OSC 7 paths must never become local file or Git roots.
                if let Some(connection) = s.ssh.get_mut(&id) {
                    if matches!(connection, ssh::Connection::Options {cwd: Some(current), ..} if Some(current.as_str()) == cwd.to_str())
                        || connection.set_directory(cwd).is_err()
                    {
                        return Ok(());
                    }
                } else if remote_only
                    || host.as_deref().is_some_and(|host| !local_osc_host(host))
                    || desktop::check_dir(&cwd).is_err()
                {
                    return Ok(());
                } else {
                    session.announced_cwd = true;
                    if !s.directory(id, cwd)? {
                        return Ok(());
                    }
                    self.titles.remove(&id);
                }
            }
            Surface {
                request,
                pane,
                kind,
                value,
                cwd,
                direction,
                index,
            } => {
                let result = s.surface(pane, &kind, value, cwd).and_then(|id| {
                    if let Some(direction) = direction {
                        s.split_tab(id, pane, direction)?;
                    } else if let Some(index) = index {
                        s.move_tab(id, pane, index)?;
                    }
                    Ok(id)
                });
                return self.opened(request, result);
            }
            ResumeSession {
                mut storage,
                pane,
                provider,
                session,
                cwd,
                yolo,
                split,
                fork_of,
            } => {
                let (program, args) = match fork_of {
                    Some(parent) => native::restore_fork(&provider, &parent, &session)?,
                    None => history::resume(&provider, &session, yolo)?,
                };
                if let Some(storage) = &mut storage {
                    ensure!(!yolo, "Cannot override permissions on an imported session");
                    storage.validate(&provider)?;
                }
                return self
                    .open(
                        OpenSpec {
                            pane: Some(pane),
                            cwd: Some(cwd),
                            storage,
                            direction: split.then_some(SplitDirection::Vertical),
                            args,
                            ..Default::default()
                        },
                        None,
                        Some(program),
                    )
                    .map(drop);
            }
            Background { id } => s.background(id)?,
            BackgroundWorkspace { workspace } => {
                // A workspace parks in place. Its own pane id marks a whole-group
                // restore so activating one teammate preserves splits and tools.
                let space = s
                    .spaces
                    .iter_mut()
                    .find(|w| w.id == workspace)
                    .ok_or_else(|| anyhow!("Unknown workspace"))?;
                ensure!(space.background.is_none(), "Already in Background");
                space.background = Some(space.focus);
                if s.current == Some(workspace) {
                    s.current = s
                        .spaces
                        .iter()
                        .find(|w| w.background.is_none())
                        .map(|w| w.id)
                        .or(Some(workspace));
                }
            }
            Shell { path } => {
                if let Some(ref p) = path {
                    ensure!(
                        p.is_absolute() && p.is_file(),
                        "Select an existing shell executable"
                    );
                }
                self.shell = path;
                return Ok(());
            }
            Extract { id, workspace } => s.extract(id, workspace)?,
            ChatWorkspace {
                request,
                workspace,
                agent,
                cwd,
            } => {
                let result = s.chat_workspace(workspace, agent, cwd);
                return self.opened(request, result);
            }
            Reorder { workspace, index } => {
                if let Some(from) = s.spaces.iter().position(|w| w.id == workspace) {
                    let item = s.spaces.remove(from);
                    s.spaces.insert(index.min(s.spaces.len()), item);
                }
            }
            New { pane } => {
                let root = &s.spaces[s.pane(pane)?].root;
                let shell = root.active_surface_id(pane).filter(|&id| {
                    root.find_surface_ref(pane, id).is_some_and(|t| {
                        matches!(t.kind, flowmux_core::SurfaceKind::Terminal { .. })
                    })
                });
                return self
                    .open(
                        OpenSpec {
                            pane: Some(pane),
                            cwd: shell.and_then(|id| self.workspace_cwd(id)),
                            ..Default::default()
                        },
                        None,
                        None,
                    )
                    .map(drop);
            }
            Split { pane, direction } => {
                return self
                    .open(
                        OpenSpec {
                            pane: Some(pane),
                            direction: Some(direction),
                            ..Default::default()
                        },
                        None,
                        None,
                    )
                    .map(drop)
            }
            Select { workspace } => {
                ensure!(
                    s.spaces.iter().any(|w| w.id == workspace),
                    gateway::Rpc::NotFound("Unknown workspace")
                );
                s.spaces
                    .iter_mut()
                    .find(|w| w.id == workspace)
                    .unwrap()
                    .background = None;
                s.current = Some(workspace)
            }
            CloseWorkspaces { workspaces } => {
                for workspace in workspaces {
                    s.close_workspace(workspace);
                }
                s.keep_open = s.spaces.is_empty();
            }
            CloseWorkspace { workspace } => s.close_workspace(workspace),
            Name { workspace, name } => {
                if let Some(w) = s.spaces.iter_mut().find(|w| w.id == workspace) {
                    w.name_locked = Some(!name.trim().is_empty());
                    w.name = name.trim().to_owned();
                }
            }
            Color { workspace, color } => {
                if let Some(w) = s.spaces.iter_mut().find(|w| w.id == workspace) {
                    ensure!(
                        color.len() == 7
                            && color.starts_with('#')
                            && color[1..].bytes().all(|x| x.is_ascii_hexdigit()),
                        "Invalid color"
                    );
                    w.color = color
                }
            }
            Activate { id } => s.activate(id)?,
            Close { id, opener } => {
                if let Some(source) = opener {
                    browser::return_to_opener(s, id, source);
                }
                s.close(id)
            }
            ClosePane { pane } => {
                let i = s.pane(pane)?;
                s.remove_pane(i, pane)
            }
            Rename { id, title } => {
                let (i, p) = s.locate(id)?;
                let root = &mut s.spaces[i].root;
                if !title.trim().is_empty() {
                    root.rename_surface(p, id, title.trim().to_owned());
                } else if let Some(connection) = s.ssh.get(&id) {
                    root.rename_surface(p, id, connection.host().to_owned());
                } else {
                    root.reset_surface_title(p, id);
                    if let Some(title) = self.titles.get(&id) {
                        root.set_surface_title_auto(p, id, title.clone());
                    }
                }
            }
            Move { id, pane, index } => s.move_tab(id, pane, index)?,
            SplitTab {
                id,
                pane,
                direction,
            } => s.split_tab(id, pane, direction)?,
            Ratio { pane, ratio } => {
                for w in &mut s.spaces {
                    if w.root.set_split_ratio(pane, ratio) {
                        break;
                    }
                }
            }
            AgentScreen { id, pid, text } => return self.agent_screen(id, pid, &text),
            AgyAllowOnce { id, pid } => {
                // The last process scan can predate a return to the shell.
                let (Some(agent), Some(term)) = (self.detected.get(&id), self.sessions.get(&id))
                else {
                    return Ok(());
                };
                if agent.name != "antigravity"
                    || agent.pid != pid
                    || s.ssh.contains_key(&id)
                    || !activity::still_detected(&s.pids, id, agent)
                {
                    return Ok(());
                }
                #[cfg(unix)]
                if !term.process.foreground_raw(pid) {
                    return Ok(());
                }
                return term
                    .input
                    .try_send(InputChunk {
                        renderer: false,
                        bytes: vec![b'1'],
                        receipt: None,
                    })
                    .map_err(|_| anyhow!("Terminal input queue full or closed"));
            }
            TitleSignal { id, title } => {
                if !self.sessions.contains_key(&id) {
                    if browser::title(s, &mut self.titles, id, title) {
                        self.out.layout(s)?;
                    }
                    return Ok(());
                }
                // OSC titles are hints for display only. They never authorize
                // a command, replace a user title or identify a process.
                // A repeated title is a repaint, not a new signal.
                if self.titles.get(&id) == Some(&title) {
                    return Ok(());
                }
                self.titles.insert(id, title.clone());
                // As GTK's TerminalTitleChanged: the tab's automatic name follows
                // the title unless the user named it or it echoes the prompt.
                let (i, pane) = s.locate(id)?;
                if s.spaces[i]
                    .root
                    .set_surface_title_auto(pane, id, title.clone())
                {
                    self.out.layout(s)?;
                }
                if self.detected.contains_key(&id) {
                    if !self.screens.contains_key(&id) && self.needs_screen(id) {
                        self.emit_presence(id)?;
                    }
                } else if !self.remote.contains_key(&id) {
                    let name = flowmux_core::detect_agent_name_from_signals(None, Some(&title));
                    let status = name.and_then(|_| {
                        flowmux_core::detect_agent_status_from_signals(None, Some(&title))
                    });
                    self.out
                        .json(&serde_json::json!({"presence":id,"name":name,"status":status}))?;
                }
                return Ok(());
            }
            Ack { id } => {
                if let Some(term) = self.sessions.get(&id) {
                    let _ = term.credit.try_send(());
                }
                return Ok(());
            }
            Input { id, data, binary } => {
                self.team.input(id, &data);
                if let Some(term) = self.sessions.get(&id) {
                    ensure!(data.len() <= 8192, "Input chunk too large");
                    // xterm's legacy mouse reports encode coordinates as individual bytes.
                    let bytes = if binary {
                        data.chars().map(u8::try_from).collect::<Result<_, _>>()?
                    } else {
                        data.into_bytes()
                    };
                    term.input
                        .try_send(InputChunk {
                            renderer: true,
                            bytes,
                            receipt: None,
                        })
                        .map_err(|_| anyhow!("Input queue full"))?;
                }
                return Ok(());
            }
            Resize { id, cols, rows } => {
                ensure!(
                    (2..=1000).contains(&cols) && (1..=500).contains(&rows),
                    "Invalid terminal size"
                );
                if let Some(term) = self.sessions.get_mut(&id) {
                    term.process.resize(cols, rows)?;
                    term.size = offline::Size { cols, rows };
                }
                return Ok(());
            }
        }
        self.publish()
    }
}
mod editor;
#[cfg(test)]
mod tests;

/// GTK opened a shell even if its folder had been deleted.
fn existing_dir(dir: &std::path::Path, workspace: &std::path::Path) -> PathBuf {
    [dir.to_owned(), workspace.to_owned()]
        .into_iter()
        .chain(std::env::home_dir())
        .find(|dir| dir.is_dir())
        .unwrap_or_else(|| dir.to_owned())
}

fn local_osc_host(host: &str) -> bool {
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    #[cfg(unix)]
    let names = {
        let mut bytes = [0u8; 256];
        // SAFETY: bytes is writable for the supplied length.
        if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
            return false;
        }
        [String::from_utf8_lossy(
            &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())],
        )
        .into_owned()]
    };
    // COMPUTERNAME is the NetBIOS name, at most 15 characters. Shell integrations
    // usually report the DNS host name, which can be longer or differ.
    #[cfg(windows)]
    let names = {
        use windows_sys::Win32::System::SystemInformation::{
            ComputerNameDnsFullyQualified, ComputerNameDnsHostname, GetComputerNameExW,
        };
        let mut names = vec![std::env::var("COMPUTERNAME").unwrap_or_default()];
        for format in [ComputerNameDnsHostname, ComputerNameDnsFullyQualified] {
            let mut buffer = [0u16; 256];
            let mut len = buffer.len() as u32;
            // SAFETY: buffer is writable for len UTF-16 units. On success len holds
            // the copied length without the terminator.
            if unsafe { GetComputerNameExW(format, buffer.as_mut_ptr(), &mut len) } != 0 {
                names.push(String::from_utf16_lossy(&buffer[..len as usize]));
            }
        }
        names
    };
    let host = host.trim_end_matches('.');
    names
        .iter()
        .any(|name| !name.is_empty() && host.eq_ignore_ascii_case(name.trim_end_matches('.')))
}

fn main() -> Result<()> {
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--chat-scope")) {
        return unix::scope::exec_chat();
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--process-identity")) {
        let pid = std::env::args().nth(2).context("Missing PID")?.parse()?;
        let birth = activity::birth(pid).context("Cannot identify process")?;
        // Linux start ticks are relative to boot. macOS and Windows use absolute times.
        #[cfg(target_os = "linux")]
        {
            let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
            print!("{}-", boot.trim());
        }
        println!("{birth}");
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--session-history")) {
        return history::run(false);
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--session-lineage")) {
        return history::run(true);
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--ssh-history")) {
        return ssh_history::run();
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--import-scrollback")) {
        // One bounded VTE snapshot per line. This mode never starts a PTY.
        let reader = io::stdin().lock();
        let mut out = io::stdout().lock();
        let max_line = flowmux_core::TERMINAL_SCROLLBACK_MAX_BYTES * 6 + 3;
        for line in reader.take(64 * 1024 * 1024 + 1).lines() {
            let line = line?;
            ensure!(line.len() < max_line, "Oversized scrollback record");
            let html: String = serde_json::from_str(&line)?;
            let text =
                flowmux_core::scrollback::import_vte_html(&html).map_err(anyhow::Error::msg)?;
            serde_json::to_writer(&mut out, &text)?;
            writeln!(out)?;
        }
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-layout")) {
        let file = std::env::args_os()
            .nth(2)
            .ok_or_else(|| anyhow!("Expected a layout path"))?;
        Layout::load_layout(std::path::Path::new(&file))?;
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--reverse-chat-diff")) {
        let (text, diffs): (String, Vec<String>) =
            serde_json::from_reader(io::stdin().take(32 * 1024 * 1024))?;
        let edits = diffs.iter().map(String::as_str).collect::<Vec<_>>();
        let result = chat_undo::reverse(&text, &edits).map_err(anyhow::Error::msg)?;
        serde_json::to_writer(io::stdout(), &result)?;
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--quick-open")) {
        let root = std::env::current_dir()?;
        let files = flowmux_editor::index_workspace_files(&root, 2000, &Default::default());
        let names: Vec<_> = files
            .iter()
            .filter_map(|file| file.strip_prefix(&root).ok()?.to_str())
            .collect();
        serde_json::to_writer(io::stdout().lock(), &names)?;
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--editor")) {
        return editor::run();
    }
    let (tx, rx) = mpsc::sync_channel(128);
    let mut sink = daemon::Sink::default();
    let mut gateway_runtime = None;
    #[cfg(unix)]
    let mut ipc = None;
    if let Ok(endpoint) = std::env::var("FLOWMUX_DESKTOP_ENDPOINT") {
        #[cfg(windows)]
        windows::clear_handles()?;
        let handle = daemon::start(endpoint, tx.clone())?;
        let Event::Attach(client) = rx.recv_timeout(std::time::Duration::from_secs(20))? else {
            anyhow::bail!("Desktop client unavailable")
        };
        sink.client = Some(client);
        // A CLI request must never be the first event on the startup channel.
        if let Ok(control) = std::env::var("FLOWMUX_DESKTOP_SOCKET") {
            gateway_runtime = Some(handle.clone());
            let tx = tx.clone();
            handle.spawn(async move {
                if let Err(error) = gateway::listen(control, tx).await {
                    eprintln!("CLI endpoint unavailable: {error}");
                }
            });
        }
        #[cfg(unix)]
        {
            ipc = Some(handle);
        }
    } else {
        let (input, output) = platform::transport()?;
        sink.stdio = Some(Box::new(output));
        let stdio_tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(input).lines() {
                let Ok(line) = line else { break };
                if stdio_tx.send(Event::Command(line)).is_err() {
                    return;
                }
            }
            let _ = stdio_tx.send(Event::Stop);
        });
    }
    let mut host = Host {
        #[cfg(unix)]
        ipc,
        shell: None,
        state: Layout::default(),
        sessions: HashMap::new(),
        out: Output(Arc::new(Mutex::new(sink))),
        events: tx.clone(),
        detected: HashMap::new(),
        screens: HashMap::new(),
        remote: HashMap::new(),
        titles: HashMap::new(),
        bindings: HashMap::new(),
        forks: HashMap::new(),
        fork_writer: lineage::Writer::default(),
        team: Default::default(),
        ssh_queue: Vec::new(),
    };
    let saved = native::restore_agents::take();
    if let Some(file) = std::env::var_os("FLOWMUX_DESKTOP_LAYOUT").map(PathBuf::from) {
        if let Err(error) = host.restore(&file, saved) {
            // Do not let the default workspace overwrite the only copy of a failed restore.
            let backup =
                file.with_file_name(format!("layout.unrestored-{}.json", uuid::Uuid::new_v4()));
            ensure!(file.is_file(), "Cannot restore the desktop layout: {error}");
            std::fs::copy(&file, &backup)?;
            let message = format!(
                "Could not restore layout: {error}. Original saved at {}",
                backup.display()
            );
            host.out.json(&serde_json::json!({"error":message}))?;
        }
    }
    if host.state.spaces.is_empty() {
        if let Err(e) = host.open(OpenSpec::default(), None, None) {
            host.out.json(&serde_json::json!({"error":e.to_string()}))?;
            return Err(e);
        }
    }
    if let Some(file) = std::env::var_os("FLOWMUX_DESKTOP_AGENT_FILE") {
        let path = PathBuf::from(file).with_file_name("team-queue.json");
        if let Err(e) = host.team.load(path, &host.state) {
            host.out
                .json(&serde_json::json!({"error":format!("Cannot restore Team queue: {e}")}))?;
        }
        host.update_team(true)?;
    }
    let scan_tx = host.events.clone();
    thread::spawn(move || loop {
        thread::sleep(std::time::Duration::from_secs(3));
        if scan_tx.send(Event::Scan).is_err() {
            break;
        }
    });
    let mut recovery_shell = None;
    for event in &rx {
        match event {
            Event::Stop => break,
            Event::CheckTeam => {
                host.team.check_pending = false;
                host.update_team(false)?;
            }
            Event::Attach(client) => {
                host.out.0.lock().unwrap().reconnect(client, &host.state)?;
                // A new frontend replays titles from scratch.
                host.titles.clear();
                host.refresh_agents()?;
                for id in host.detected.keys() {
                    host.emit_presence(*id)?;
                }
                host.update_team(true)?;
            }
            Event::Detach => {
                host.screens.clear();
                host.remote.clear();
                host.titles.clear();
                host.out.0.lock().unwrap().client = None;
                for s in host.sessions.values() {
                    for _ in 0..32 {
                        if s.credit.try_send(()).is_err() {
                            break;
                        }
                    }
                }
            }
            Event::Scan => {
                if host.state.pids.is_empty() {
                    continue;
                }
                host.refresh_agents()?;
                host.update_team(false)?;
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    let mut changed = false;
                    for (id, pid) in host.state.pids.clone() {
                        // A shell's own report also covers nested shells and symlinks.
                        if host.state.ssh.contains_key(&id)
                            || host.sessions.get(&id).is_some_and(|s| s.announced_cwd)
                        {
                            continue;
                        }
                        if let Some(cwd) = flowmux_procmon::process_cwd(pid) {
                            if cwd.is_dir() && host.state.directory(id, cwd)? {
                                host.titles.remove(&id);
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        host.publish()?
                    }
                }
            }
            Event::SshReady(id, pid) => {
                if host.state.pids.get(&id) == Some(&pid) && !host.state.ssh_ready.contains(&id) {
                    host.state.ssh_ready.push(id);
                    host.publish()?
                }
            }
            Event::Exited(id, pid, exit) => {
                if host.state.pids.get(&id) == Some(&pid) {
                    let Some(session) = host.sessions.remove(&id) else {
                        continue;
                    };
                    // UI closes remove the session before this event. SSH has its own
                    // reconnect action. Local failures must never publish an empty layout.
                    if host.state.ssh.contains_key(&id) {
                        host.state.exited.insert(id, exit);
                        host.remote.remove(&id);
                        host.emit_presence(id)?;
                        // OpenSSH could not connect or log in. Do not ask again for each tab.
                        if let (Some(255), Ok((i, _))) = (exit.code, host.state.locate(id)) {
                            let space = &host.state.spaces[i];
                            host.ssh_queue.retain(|id| space.find(*id).is_none());
                        }
                    } else if exit.signal.is_some()
                        && !session.managed
                        && std::env::var_os("FLOWMUX_DESKTOP_EXIT_DIALOG").is_some()
                    {
                        host.state.exited.insert(id, exit);
                        host.out.json(&serde_json::json!({
                            "signalExit": id, "pid": pid, "signal": exit.signal, "cause": exit.cause,
                            "command": session.command.or_else(|| std::env::var("SHELL").ok())
                        }))?;
                    } else if exit.code == Some(0) && exit.signal.is_none() {
                        host.state.close(id);
                    } else {
                        let mut next = host.state.clone();
                        next.close(id);
                        if !next.spaces.is_empty() {
                            host.state = next;
                        } else {
                            // Spawn before removing the last tab. A broken shell startup
                            // script must not cause an unbounded restart loop.
                            let replacement = if recovery_shell == Some(id) {
                                None
                            } else {
                                host.open(OpenSpec::default(), None, None).ok()
                            };
                            if let Some(launch) = replacement {
                                recovery_shell = Some(launch.id);
                                host.state.close(id);
                            } else {
                                host.state.exited.insert(id, exit);
                                host.out.json(&serde_json::json!({
                                    "error": "Shell stopped. Check the default shell and open a new tab."
                                }))?;
                            }
                        }
                    }
                    host.publish()?
                }
            }
            Event::Terminal { packet, reply } => {
                if !reply.is_closed() {
                    let _ = reply.send(host.terminal_route(&packet));
                }
            }
            Event::Native {
                peer,
                packet,
                reply,
            } => {
                let answer = host
                    .cli_packet(peer, &packet)
                    .unwrap_or_else(|error| gateway::error(&error));
                let _ = reply.send(answer);
                host.update_team(false)?;
            }
            #[cfg(unix)]
            Event::Hosted(request, result) => host.cli_reply(request, result)?,
            Event::CommandError(error) => host.out.json(&serde_json::json!({"error":error}))?,
            Event::Command(line) => {
                if let Err(e) = serde_json::from_str(&line)
                    .map_err(anyhow::Error::from)
                    .and_then(|c| host.command(c))
                {
                    // Correlate a failed detach or spawn with its pending window.
                    // Unrelated failures must not cancel simultaneous transfers.
                    let failed = match serde_json::from_str::<Command>(&line) {
                        Ok(
                            Command::Workspace { workspace, .. }
                            | Command::Launch { workspace, .. },
                        ) => workspace,
                        Ok(Command::Extract { workspace, .. }) => Some(workspace),
                        _ => None,
                    };
                    host.out.json(
                        &serde_json::json!({"error":e.to_string(),"failedWorkspace":failed}),
                    )?;
                }
            }
        }
        if host.state.spaces.is_empty() && !host.state.keep_open {
            // A daemon queues its final layout on an async writer. Let the UI
            // consume it and detach before closing the socket, even if the last
            // PTY acknowledgements are still in flight. Bound older clients.
            if host.out.0.lock().unwrap().client.is_some() {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                    match rx.recv_timeout(left) {
                        Ok(Event::Detach | Event::Stop) | Err(_) => break,
                        _ => {}
                    }
                }
            }
            break;
        }
        // Tool surfaces have no live process to retain when the GUI exits.
        if host.sessions.is_empty() {
            let sink = host.out.0.lock().unwrap();
            if sink.stdio.is_none() && sink.client.is_none() {
                break;
            }
        }
    }
    if let Some(runtime) = gateway_runtime {
        runtime.block_on(gateway::finish_input());
    }
    Ok(())
}
