// SPDX-License-Identifier: GPL-3.0-or-later
//! Process/PTY ownership is independent of both GUI and terminal connections.

use super::retirement::RetirementPolicy;
use super::terminal::Terminal;
use crate::state_store::{AgentLifecycleRuntime, CodexGraceSettlement, LifecycleTransition};
use flowmux_core::{AgentInstanceId, AgentPresence};
use flowmux_ipc::agent_host::*;
use flowmux_ipc::server::{ConnectionContext, Handler};
use flowmux_ipc::{Request, Response, RpcError};
use flowmux_terminal::pty::Pty;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, oneshot, Notify, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

const MAX_INSTANCES: usize = 32;
/// Open terminals allowed at once. ponytail: a shell is counted, not charged
/// EXECUTION_MEMORY_BYTES; charge live allocations if 64 idle shells approach the Host's budget.
const MAX_SHELLS: usize = 64;
/// Every view keeps a relay and a frame connection; the rest serves windows, hooks and commands.
const MAX_HOST_CONNECTIONS: usize = 2 * (MAX_INSTANCES + MAX_SHELLS) + 64;
const MAX_ENDED_INSTANCES: usize = 64;
const MAX_INPUT_PENDING: usize = 256 * 1024;
const FRAME_CHUNK: usize = 64 * 1024;
/// Output a terminal view may lag behind before its program waits; below the redraw limit.
const VIEW_BACKLOG_LIMIT: usize = 512 * 1024;
/// How long a terminal's program waits for a view that takes no output.
#[cfg(not(test))]
const VIEW_STALL_LIMIT: Duration = Duration::from_secs(15);
#[cfg(test)]
const VIEW_STALL_LIMIT: Duration = Duration::from_millis(500);
const STOP_GRACE: Duration = Duration::from_secs(5);
#[cfg(not(test))]
const STOP_ENQUEUE: Duration = Duration::from_secs(2);
#[cfg(test)]
const STOP_ENQUEUE: Duration = Duration::from_millis(100);
#[cfg(not(test))]
const SHELL_VIEW_GRACE: Duration = Duration::from_secs(10);
#[cfg(test)]
const SHELL_VIEW_GRACE: Duration = Duration::from_millis(300);
const VIEW_REPORT_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_NOTIFICATIONS: usize = 50;
const MAX_NOTIFICATION_LOG_BYTES: usize = 128 * 1024;
const MAX_LIFECYCLE_CHARGE: usize = 8 * 1024 * 1024;
// Reserve for both VT grids, bounded titles/links and simultaneous projection/lease copies.
// shortcut: seven fixed reservations; charge live allocations if more concurrency is needed.
const EXECUTION_MEMORY_BYTES: usize = 384 * 1024 * 1024;
const HOST_MEMORY_BYTES: usize = 3 * 1024 * 1024 * 1024;
const HOST_CONTROL_MEMORY_BYTES: usize = 384 * 1024 * 1024;
// The IPC server retains at most MAX_FORWARDED_GUI_RESPONSES through socket writes.
const MAX_GUI_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MEMORY_EXECUTIONS: usize =
    (HOST_MEMORY_BYTES - HOST_CONTROL_MEMORY_BYTES) / EXECUTION_MEMORY_BYTES;

type Result<T> = std::result::Result<T, RpcError>;

struct Entry {
    created: u64,
    dismissed: bool,
    attachment_gate: Arc<tokio::sync::RwLock<()>>,
    agent: AgentInstance,
    commands: Option<mpsc::Sender<Command>>,
    /// Changes whenever the execution's terminal may have a new frame.
    output: Option<tokio::sync::watch::Receiver<u64>>,
    final_frame: Option<(AttachmentKey, Transfer, Option<Transfer>)>,
    attachment_connection: Option<u64>,
    view_report: Option<(u64, Instant)>,
    #[cfg(target_os = "linux")]
    cgroup_dir: Option<PathBuf>,
}

impl Entry {
    fn contains_process(&self, pid: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            // Parentage disappears on reparenting; the admitted scope survives it.
            self.cgroup_dir.as_ref().is_some_and(|scope| {
                std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
                    .ok()
                    .and_then(|text| crate::process_scope::process_cgroup(&text))
                    .is_some_and(|path| path.starts_with(scope))
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.agent
                .pid
                .zip(self.agent.process_start)
                .is_some_and(|(root, start)| process_belongs_to_root(pid, root, start))
        }
    }

    fn is_reaped(&self) -> bool {
        matches!(
            self.agent.state,
            ProcessState::Exited | ProcessState::Failed
        ) && self.final_frame.is_none()
    }
}

struct Peer {
    identity: Option<(u32, u64)>,
    parent: Option<(u32, u64)>,
    grandparent: Option<(u32, u64)>,
}

struct Registry {
    connections: HashMap<u64, ClientRole>,
    peers: HashMap<u64, Peer>,
    gui_list_revision: HashMap<u64, u64>,
    entries: HashMap<AgentInstanceId, Entry>,
    launches: HashMap<Uuid, ([u8; 32], AgentInstanceId)>,
    expired_launch_ms: Option<u64>,
    revision: u64,
    policy: RetirementPolicy,
    stopping: bool,
    accepted_launches: usize,
    launched: bool,
    empty_since: Option<Instant>,
    notifications: VecDeque<(ManagedNotification, bool)>,
}

/// Keeps an empty Host alive between accepting a chat launch and installing its relay.
struct ChatAdmission<'a>(&'a AgentHost);

impl Drop for ChatAdmission<'_> {
    fn drop(&mut self) {
        self.0.registry().accepted_launches -= 1;
    }
}

impl Registry {
    fn prune_ended_launches(&mut self) {
        // An ended terminal shell is nobody's history once its last frame is delivered.
        let before = self.entries.len();
        self.entries
            .retain(|_, entry| !(entry.agent.shell && entry.is_reaped()));
        if self.entries.len() != before {
            let entries = &self.entries;
            self.launches
                .retain(|_, (_, instance)| entries.contains_key(instance));
            self.revision += 1;
        }
        while self
            .entries
            .values()
            .filter(|entry| entry.is_reaped())
            .count()
            > MAX_ENDED_INSTANCES
        {
            let oldest = self
                .launches
                .iter()
                .filter(|(_, (_, instance))| self.entries[instance].is_reaped())
                .map(|(id, _)| launch_millis(*id))
                .min()
                .expect("reaped entries have launch identities");
            self.expired_launch_ms = Some(self.expired_launch_ms.unwrap_or(0).max(oldest));
            self.launches.retain(|id, (_, instance)| {
                if self.entries[instance].is_reaped() && launch_millis(*id) <= oldest {
                    self.entries.remove(instance);
                    false
                } else {
                    true
                }
            });
            self.revision += 1;
        }
    }

    fn require_execution_caller(
        &self,
        connection: u64,
        instance: AgentInstanceId,
    ) -> Result<&Entry> {
        let entry = self
            .entries
            .get(&instance)
            .ok_or_else(|| RpcError::NotFound("Agent is not in this Host".into()))?;
        let peer = self.peers.get(&connection).and_then(|peer| peer.identity);
        if !matches!(
            entry.agent.state,
            ProcessState::Running | ProcessState::Stopping
        ) || !peer.is_some_and(|(pid, birth)| {
            flowmux_procmon::process_start_time(pid) == Some(birth)
                && entry.contains_process(pid)
                && flowmux_procmon::process_start_time(pid) == Some(birth)
        }) {
            return Err(RpcError::InvalidArgument(
                "managed context caller does not belong to this execution".into(),
            ));
        }
        Ok(entry)
    }

    fn require_notification_gui(&self, connection: u64) -> Result<()> {
        let identity = self.peers.get(&connection).and_then(|peer| peer.identity);
        if identity.is_some_and(|(pid, start)| {
            flowmux_procmon::process_start_time(pid) == Some(start)
                && self.connections.iter().any(|(id, role)| {
                    *role == ClientRole::Gui
                        && self.peers.get(id).and_then(|peer| peer.identity) == identity
                })
        }) {
            Ok(())
        } else {
            Err(RpcError::InvalidArgument(
                "notification changes require a registered GUI process".into(),
            ))
        }
    }

    fn push_notification(&mut self, mut notification: ManagedNotification) {
        if self
            .notifications
            .iter()
            .any(|(n, _)| n.notification.id == notification.notification.id)
        {
            return;
        }
        // Keep the bounded log below the IPC frame limit, including escaped control text.
        for (text, limit) in [
            (&mut notification.notification.title, 512),
            (&mut notification.notification.body, 4096),
        ] {
            if let Some((end, _)) = text.char_indices().nth(limit) {
                text.truncate(end);
                text.push('…');
            }
        }
        let bytes = serde_json::to_vec(&notification)
            .expect("notification serialization")
            .len();
        let mut retained_bytes: usize = self
            .notifications
            .iter()
            .map(|(n, _)| {
                serde_json::to_vec(n)
                    .expect("notification serialization")
                    .len()
            })
            .sum();
        while self.notifications.len() >= MAX_NOTIFICATIONS
            || retained_bytes + bytes > MAX_NOTIFICATION_LOG_BYTES
        {
            let oldest = self
                .notifications
                .iter()
                .position(|(n, _)| n.notification.read)
                .unwrap_or(0);
            let (old, _) = self
                .notifications
                .remove(oldest)
                .expect("bounded notification queue");
            retained_bytes -= serde_json::to_vec(&old)
                .expect("notification serialization")
                .len();
        }
        self.notifications.push_back((notification, false));
        self.revision += 1;
    }

    fn expire_views(&mut self, now: Instant) {
        let mut changed = false;
        for entry in self.entries.values_mut() {
            if entry
                .view_report
                .is_some_and(|(_, at)| now.duration_since(at) >= VIEW_REPORT_TIMEOUT)
            {
                entry.agent.view = None;
                entry.view_report = None;
                changed = true;
            }
        }
        if changed {
            self.revision += 1;
        }
    }

    fn report_views(
        &mut self,
        connection: u64,
        views: Vec<AgentViewReport>,
        now: Instant,
    ) -> Result<()> {
        if self.connections.get(&connection) != Some(&ClientRole::Gui) {
            return Err(RpcError::InvalidArgument(
                "only a GUI may report view locations".into(),
            ));
        }
        let mut instances = std::collections::HashSet::new();
        if views.len() > MAX_INSTANCES + MAX_SHELLS
            || views.iter().any(|view| {
                !instances.insert(view.key.instance)
                    || view.location.window.is_nil()
                    || view.location.workspace.0.is_nil()
                    || view.location.pane.0.is_nil()
                    || view.location.surface.0.is_nil()
            })
        {
            return Err(RpcError::InvalidArgument(
                "invalid agent view snapshot".into(),
            ));
        }
        let gui = self.peers.get(&connection).and_then(|peer| peer.identity);
        for view in &views {
            let Some(entry) = self.entries.get(&view.key.instance) else {
                continue;
            };
            if entry
                .agent
                .attachment
                .as_ref()
                .is_none_or(|attachment| attachment.key != view.key)
            {
                continue;
            }
            let peer = entry
                .attachment_connection
                .and_then(|id| self.peers.get(&id));
            if gui.is_none()
                || !peer.is_some_and(|peer| {
                    peer.parent == gui || peer.grandparent == gui || peer.identity == gui
                })
            {
                return Err(RpcError::InvalidArgument(
                    "view relay does not belong to this GUI".into(),
                ));
            }
        }
        let mut changed = false;
        for entry in self.entries.values_mut() {
            let report = entry
                .agent
                .attachment
                .as_ref()
                .filter(|attachment| attachment.ready)
                .and_then(|attachment| views.iter().find(|view| view.key == attachment.key));
            if let Some(report) = report {
                let owner = AgentViewOwner {
                    key: report.key,
                    surface: report.location.surface,
                };
                if entry.agent.view_owner != Some(owner) {
                    entry.agent.view_owner = Some(owner);
                    changed = true;
                }
                if entry.agent.view.as_ref() != Some(&report.location) {
                    entry.agent.view = Some(report.location.clone());
                    changed = true;
                }
                entry.view_report = Some((connection, now));
            } else if entry
                .view_report
                .is_some_and(|(owner, _)| owner == connection)
            {
                entry.agent.view = None;
                entry.view_report = None;
                changed = true;
            }
        }
        if changed {
            self.revision += 1;
        }
        Ok(())
    }
}

pub struct AgentHost {
    chats: super::chat::Chats,
    memory: Arc<Semaphore>,
    shell_memory: Arc<Semaphore>,
    epoch: Uuid,
    socket: PathBuf,
    state_path: PathBuf,
    registry: Mutex<Registry>,
    shutdown: Notify,
    #[cfg(not(target_os = "linux"))]
    process_tree: Mutex<Option<(Instant, flowmux_procmon::ProcessTree)>>,
    #[cfg(target_os = "linux")]
    scope_isolation: tokio::sync::OnceCell<crate::process_scope::ScopeIsolation>,
}

impl AgentHost {
    pub fn new(socket: PathBuf, idle_timeout: Duration, state_path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            chats: super::chat::Chats::default(),
            memory: Arc::new(Semaphore::new(MEMORY_EXECUTIONS)),
            shell_memory: Arc::new(Semaphore::new(MAX_SHELLS)),
            epoch: Uuid::new_v4(),
            #[cfg(not(target_os = "linux"))]
            process_tree: Mutex::new(None),
            #[cfg(target_os = "linux")]
            scope_isolation: tokio::sync::OnceCell::new(),
            socket,
            state_path,
            registry: Mutex::new(Registry {
                connections: HashMap::new(),
                peers: HashMap::new(),
                gui_list_revision: HashMap::new(),
                entries: HashMap::new(),
                launches: HashMap::new(),
                expired_launch_ms: None,
                revision: 0,
                policy: RetirementPolicy::new(idle_timeout, Instant::now()),
                stopping: false,
                accepted_launches: 0,
                launched: false,
                empty_since: None,
                notifications: VecDeque::new(),
            }),
            shutdown: Notify::new(),
        })
    }

    /// Whether a running terminal agent reports `session` as its own.
    fn session_in_terminal(&self, session: &str) -> bool {
        self.registry().entries.values().any(|entry| {
            let agent = &entry.agent;
            agent.state == ProcessState::Running
                && agent
                    .presence
                    .as_ref()
                    .is_some_and(|presence| presence.session_id.as_deref() == Some(session))
                && agent
                    .pid
                    .zip(agent.process_start)
                    .is_some_and(|(pid, start)| {
                        flowmux_procmon::process_start_time(pid) == Some(start)
                    })
        })
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    #[cfg(target_os = "linux")]
    fn reap_adopted_children(&self) {
        // Exited orphans leave cgroup.procs before our first sample. Root PTYs
        // have their own waiters; only the standalone subreaper calls this.
        let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
            return;
        };
        for task in tasks.flatten() {
            let Ok(children) = std::fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for child in children
                .split_whitespace()
                .filter_map(|pid| pid.parse::<u32>().ok())
            {
                let registry = self.registry();
                let birth = flowmux_procmon::process_start_time(child);
                if !registry.entries.values().any(|entry| {
                    entry.agent.pid == Some(child) && entry.agent.process_start == birth
                }) {
                    unsafe {
                        libc::waitpid(child as i32, std::ptr::null_mut(), libc::WNOHANG);
                    }
                }
            }
        }
    }

    async fn monitor(self: Arc<Self>) {
        let started = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            let mut registry = self.registry();
            registry.expire_views(Instant::now());
            let empty = !self.chats.has_live_chats()
                && registry.accepted_launches == 0
                && registry
                    .entries
                    .values()
                    .all(|entry| entry.commands.is_none());
            if empty {
                let now = Instant::now();
                let empty_since = *registry.empty_since.get_or_insert(now);
                let transferring_final_frame = registry
                    .entries
                    .values()
                    .any(|entry| entry.final_frame.is_some());
                let pending_gui_snapshot = registry.connections.iter().any(|(connection, role)| {
                    *role == ClientRole::Gui
                        && registry
                            .gui_list_revision
                            .get(connection)
                            .is_none_or(|seen| *seen < registry.revision)
                });
                // Initial admission is bounded; retirement never restarts an empty Host.
                let may_retire = if registry.launched {
                    !(transferring_final_frame || pending_gui_snapshot)
                        || now.duration_since(empty_since) >= STOP_GRACE
                } else {
                    now.duration_since(started) >= Duration::from_secs(10)
                };
                if may_retire && now.duration_since(empty_since) >= Duration::from_millis(250) {
                    registry.stopping = true;
                    self.shutdown.notify_one();
                    return;
                }
            } else {
                registry.empty_since = None;
            }
        }
    }

    fn admit_chat(&self) -> Result<ChatAdmission<'_>> {
        let mut registry = self.registry();
        if registry.stopping {
            return Err(RpcError::Busy(
                "Agent Host is stopping; chat not started".into(),
            ));
        }
        registry.accepted_launches += 1;
        registry.empty_since = None;
        Ok(ChatAdmission(self))
    }

    fn require_connection(&self, connection: u64, request: &HostRequest) -> Result<()> {
        match self.registry().connections.get(&connection) {
            Some(ClientRole::Gui | ClientRole::Relay) => Ok(()),
            Some(ClientRole::Observer)
                if request.is_query()
                    || matches!(
                        request,
                        HostRequest::DispatchContext { .. }
                            | HostRequest::DismissEnded { .. }
                            | HostRequest::UpdateNotifications { .. }
                            | HostRequest::ClaimNotification { .. }
                            | HostRequest::Notify { .. }
                    ) =>
            {
                Ok(())
            }
            Some(ClientRole::Hook)
                if matches!(
                    request,
                    HostRequest::Lifecycle { .. } | HostRequest::NativeSession { .. }
                ) =>
            {
                Ok(())
            }
            _ => Err(RpcError::InvalidArgument(
                "Host handshake required for this connection".into(),
            )),
        }
    }

    async fn request(
        self: &Arc<Self>,
        request: HostRequest,
        connection: u64,
        peer_pid: Option<u32>,
    ) -> Result<HostResponse> {
        if let HostRequest::StopAll { force } = request {
            self.chats.stop();
            // Before the handshake on purpose: a Flowmux of another protocol
            // version has no other way to stop executions it cannot manage.
            let mode = if force {
                TerminateMode::Force
            } else {
                TerminateMode::Terminate
            };
            let running: Vec<_> = {
                let mut registry = self.registry();
                // A launch still starting has nobody to tell; it ends before it runs.
                for entry in registry.entries.values_mut() {
                    if entry.commands.is_none() && entry.agent.state == ProcessState::Starting {
                        entry.agent.state = ProcessState::Stopping;
                    }
                }
                registry.revision += 1;
                registry
                    .entries
                    .iter()
                    .filter_map(|(instance, entry)| Some((*instance, entry.commands.clone()?)))
                    .collect()
            };
            let mut refused = 0;
            for (instance, sender) in running {
                // Each execution applies its own stop rules. One busy with other requests
                // takes the stop when its queue has room; one that has ended needs none.
                let (reply, _) = oneshot::channel();
                let stop = sender.send(Command {
                    stop_all: true,
                    connection,
                    request: HostRequest::Terminate {
                        instance,
                        epoch: self.epoch,
                        mode,
                    },
                    reply,
                });
                if tokio::time::timeout(STOP_ENQUEUE, stop).await.is_err() {
                    refused += 1;
                }
            }
            if refused > 0 {
                return Err(RpcError::Busy(format!(
                    "{refused} executions did not take the stop; retry"
                )));
            }
            return Ok(HostResponse::Ok);
        }
        if let HostRequest::Hello { version, role } = request {
            if version != PROTOCOL_VERSION {
                return Err(IncompatibleHost::rejection());
            }
            let mut registry = self.registry();
            if registry.stopping {
                return Err(RpcError::Busy(
                    "Agent Host is stopping; request not started".into(),
                ));
            }
            if let Some(previous) = registry.connections.get(&connection) {
                if *previous != role {
                    return Err(RpcError::InvalidArgument(
                        "connection role cannot change".into(),
                    ));
                }
            } else {
                registry.connections.insert(connection, role);
                if role == ClientRole::Relay {
                    // Allow its first launch request to follow this handshake.
                    registry.empty_since = None;
                }
                let identity = peer_pid.and_then(|pid| {
                    flowmux_procmon::process_start_time(pid).map(|start| (pid, start))
                });
                let parent = peer_pid
                    .and_then(flowmux_procmon::parent_pid)
                    .and_then(|pid| {
                        flowmux_procmon::process_start_time(pid).map(|start| (pid, start))
                    });
                // GUI terminals retain pty-tee between the widget and relay.
                let grandparent = parent
                    .and_then(|(pid, _)| flowmux_procmon::parent_pid(pid))
                    .and_then(|pid| {
                        flowmux_procmon::process_start_time(pid).map(|start| (pid, start))
                    });
                registry.peers.insert(
                    connection,
                    Peer {
                        identity,
                        parent,
                        grandparent,
                    },
                );
                if role == ClientRole::Gui {
                    registry.policy.gui_connected(connection);
                }
            }
            return Ok(HostResponse::Hello {
                version,
                epoch: self.epoch,
                connection,
            });
        }
        self.require_connection(connection, &request)?;
        match request {
            HostRequest::Hello { .. } => unreachable!(),
            HostRequest::KeepAlive => Ok(HostResponse::Ok),
            HostRequest::Chat { request } => {
                let request = serde_json::from_value(request)
                    .map_err(|error| RpcError::InvalidArgument(error.to_string()))?;
                // A chat whose session went on in a terminal must not resume it beside that
                // terminal, where both would write the same conversation.
                let admission = if let super::chat::Request::Attach {
                    id,
                    launch: Some(launch),
                } = &request
                {
                    let resumed = launch
                        .native_id
                        .as_deref()
                        .filter(|_| launch.fork_from.is_none());
                    if resumed.is_some_and(|session| {
                        !self.chats.running(*id) && self.session_in_terminal(session)
                    }) {
                        return Err(RpcError::Busy(
                            "This chat's session runs in a terminal. End it there, then connect again."
                                .into(),
                        ));
                    }
                    Some(self.admit_chat()?)
                } else {
                    None
                };
                let response = self
                    .chats
                    .request(connection, request)
                    .await
                    .map_err(|error| RpcError::Internal(error.to_string()))?;
                if admission.is_some() && matches!(response, super::chat::Response::Attached { .. })
                {
                    self.registry().launched = true;
                }
                Ok(HostResponse::Chat {
                    response: serde_json::to_value(response)
                        .map_err(|error| RpcError::Internal(error.to_string()))?,
                })
            }
            HostRequest::List => {
                let mut registry = self.registry();
                let detached_chats =
                    (registry.connections.get(&connection) == Some(&ClientRole::Gui)).then(|| {
                        let revision = registry.revision;
                        registry.gui_list_revision.insert(connection, revision);
                        self.chats.detached()
                    });
                let mut entries: Vec<_> = registry
                    .entries
                    .values()
                    .filter(|entry| !entry.dismissed)
                    .collect();
                entries.sort_by_key(|entry| entry.created);
                let (terminals, agents): (Vec<_>, Vec<_>) = entries
                    .into_iter()
                    .map(|entry| entry.agent.clone())
                    .partition(|agent| agent.shell);
                Ok(HostResponse::List {
                    epoch: self.epoch,
                    revision: registry.revision,
                    agents,
                    terminals,
                    detached_chats,
                    notifications: registry
                        .notifications
                        .iter()
                        .map(|(n, _)| n.clone())
                        .collect(),
                })
            }
            HostRequest::DismissEnded { instance, epoch } => {
                if epoch != self.epoch {
                    return Err(RpcError::InvalidArgument("Agent Host epoch changed".into()));
                }
                let mut registry = self.registry();
                let entry = registry
                    .entries
                    .get_mut(&instance)
                    .ok_or_else(|| RpcError::NotFound("Agent is not in this Host".into()))?;
                if !matches!(
                    entry.agent.state,
                    ProcessState::Exited | ProcessState::Failed
                ) {
                    return Err(RpcError::InvalidArgument(
                        "Only ended Agents can be dismissed".into(),
                    ));
                }
                if !entry.dismissed {
                    entry.dismissed = true;
                    registry.revision += 1;
                }
                Ok(HostResponse::Ok)
            }
            HostRequest::Notify {
                instance,
                epoch,
                notification,
            } => {
                if epoch != self.epoch {
                    return Err(RpcError::InvalidArgument(
                        "invalid notification epoch".into(),
                    ));
                }
                let mut registry = self.registry();
                let entry = registry.require_execution_caller(connection, instance)?;
                let notification = ManagedNotification {
                    instance,
                    epoch,
                    provider: shown_provider(&entry.agent),
                    label: entry.agent.label.clone(),
                    notification: flowmux_core::Notification {
                        id: flowmux_core::NotificationId::new(),
                        title: notification.title,
                        body: notification.body,
                        level: notification.level,
                        source_pane: None,
                        created_at: chrono::Utc::now(),
                        read: false,
                    },
                };
                registry.push_notification(notification);
                Ok(HostResponse::Ok)
            }
            HostRequest::UpdateNotifications { epoch, ids, action } => {
                let mut registry = self.registry();
                registry.require_notification_gui(connection)?;
                if epoch != self.epoch || ids.len() > MAX_NOTIFICATIONS {
                    return Err(RpcError::InvalidArgument(
                        "invalid notification update identity or size".into(),
                    ));
                }
                match action {
                    NotificationAction::Read => {
                        for (notification, _) in &mut registry.notifications {
                            if ids.contains(&notification.notification.id) {
                                notification.notification.read = true;
                            }
                        }
                    }
                    NotificationAction::Dismiss => registry
                        .notifications
                        .retain(|(n, _)| !ids.contains(&n.notification.id)),
                }
                registry.revision += 1;
                Ok(HostResponse::Ok)
            }
            HostRequest::ClaimNotification { epoch, id } => {
                let mut registry = self.registry();
                registry.require_notification_gui(connection)?;
                if epoch != self.epoch {
                    return Err(RpcError::InvalidArgument(
                        "invalid notification epoch".into(),
                    ));
                }
                let claimed = registry
                    .notifications
                    .iter_mut()
                    .find(|(n, _)| n.notification.id == id && !n.notification.read)
                    .is_some_and(|(_, claimed)| !std::mem::replace(claimed, true));
                Ok(HostResponse::NotificationClaimed { claimed })
            }
            HostRequest::Launch { launch } => self.launch(launch).await,
            HostRequest::ResolveContext {
                instance,
                epoch,
                session_id,
            } => self.resolve_context(connection, instance, epoch, session_id.as_deref()),
            HostRequest::DispatchContext {
                context,
                session_id,
                request,
            } => {
                if !request.supports_agent_context() {
                    return Err(RpcError::InvalidArgument(
                        "operation does not support managed context; request not started".into(),
                    ));
                }
                // Dispatches share the gate; view moves take it exclusively and get
                // Busy while any dispatch awaits its GUI reply, never waiting on it.
                let _gate = self
                    .gate(context.key.instance)?
                    .try_read_owned()
                    .map_err(|_| view_busy())?;
                let HostResponse::Context {
                    key,
                    location,
                    socket,
                } = self.resolve_context(
                    connection,
                    context.key.instance,
                    context.key.epoch,
                    session_id.as_deref(),
                )?
                else {
                    unreachable!()
                };
                if key != context.key || !location.same_target(&context.location) {
                    return Err(RpcError::NotFound(
                        "no_attached_view: source moved; request not started".into(),
                    ));
                }
                let client = flowmux_ipc::client::Client::connect(&socket)
                    .await
                    .map_err(|error| {
                        RpcError::Io(format!(
                            "no_attached_view: GUI unavailable; request not started: {error}"
                        ))
                    })?
                    .with_response_limit(MAX_GUI_RESPONSE_BYTES);
                let response = client.call(Request::InAgentView { context, request }).await
                    .map_err(|error| RpcError::Io(format!("managed GUI response lost; outcome unknown; request was not retried: {error}")))?;
                Ok(HostResponse::Dispatched {
                    response: Box::new(response),
                })
            }
            HostRequest::ReportViews { views } => {
                self.registry()
                    .report_views(connection, views, Instant::now())?;
                Ok(HostResponse::Ok)
            }
            HostRequest::SetIdleTimeout { minutes } => {
                if self.registry().connections.get(&connection) != Some(&ClientRole::Gui) {
                    return Err(RpcError::InvalidArgument(
                        "only a GUI may change the idle timeout".into(),
                    ));
                }
                self.registry().policy.set_timeout(Duration::from_secs(
                    u64::from(minutes.clamp(1, 10_080)) * 60,
                ));
                Ok(HostResponse::Ok)
            }
            HostRequest::NextFrame { key, after } => self.next_frame(connection, key, after).await,
            request => self.instance_request(request, connection).await,
        }
    }

    /// Hold an unchanged frame until its terminal changes, so a view needs no polling.
    async fn next_frame(
        &self,
        connection: u64,
        key: AttachmentKey,
        after: u64,
    ) -> Result<HostResponse> {
        let deadline = tokio::time::Instant::now() + NEXT_FRAME_WAIT;
        loop {
            // Mark the current output seen before reading it: a change after the read wakes us.
            let mut output = self
                .registry()
                .entries
                .get(&key.instance)
                .and_then(|entry| entry.output.clone());
            if let Some(output) = output.as_mut() {
                output.borrow_and_update();
            }
            let response = self
                .instance_request(
                    HostRequest::Frame {
                        key,
                        after,
                        offset: 0,
                    },
                    connection,
                )
                .await?;
            let HostResponse::Frame { frame } = &response else {
                return Ok(response);
            };
            let unchanged = frame.sequence == after
                && !frame.ended
                && frame.data.is_empty()
                && frame.next_offset.is_none();
            let Some(mut output) = output.filter(|_| unchanged) else {
                return Ok(response);
            };
            match tokio::time::timeout_at(deadline, output.changed()).await {
                // Changed, or the execution ended and its final frame is ready.
                Ok(_) => {}
                Err(_) => return Ok(response),
            }
        }
    }

    async fn instance_request(
        &self,
        request: HostRequest,
        connection: u64,
    ) -> Result<HostResponse> {
        let instance = match &request {
            HostRequest::PrepareAttach { instance, .. }
            | HostRequest::Lifecycle { instance, .. }
            | HostRequest::NativeSession { instance, .. }
            | HostRequest::Terminate { instance, .. }
            | HostRequest::CloseTerminal { instance, .. } => *instance,
            HostRequest::CommitAttach { key, .. }
            | HostRequest::StopViewedAgent { key }
            | HostRequest::ViewReady { key, .. }
            | HostRequest::GuiViewReady { key, .. }
            | HostRequest::AbortAttach { key }
            | HostRequest::Detach { key }
            | HostRequest::Frame { key, .. }
            | HostRequest::Input { key, .. }
            | HostRequest::Resize { key, .. }
            | HostRequest::ViewOversized { key, .. }
            | HostRequest::ViewColors { key, .. } => key.instance,
            _ => unreachable!(),
        };
        let _gate = if matches!(
            &request,
            HostRequest::PrepareAttach { .. }
                | HostRequest::CommitAttach { .. }
                | HostRequest::ViewReady { .. }
                | HostRequest::GuiViewReady { .. }
                | HostRequest::AbortAttach { .. }
                | HostRequest::Detach { .. }
        ) {
            Some(self.attachment_gate(instance)?)
        } else {
            None
        };
        if let HostRequest::Detach { key } = &request {
            let mut registry = self.registry();
            if let Some(entry) = registry.entries.get_mut(&instance) {
                if entry
                    .final_frame
                    .as_ref()
                    .is_some_and(|(final_key, _, _)| final_key == key)
                {
                    entry.final_frame = None;
                    entry.attachment_connection = None;
                    return Ok(HostResponse::Ok);
                }
            }
        }
        let frame_request = match &request {
            HostRequest::Frame { key, after, offset } => Some((*key, *after, *offset)),
            _ => None,
        };
        if let Some((key, after, offset)) = frame_request {
            if let Some(result) = self.final_frame(instance, key, after, offset) {
                return result;
            }
        }
        let Some(sender) = self
            .registry()
            .entries
            .get(&instance)
            .and_then(|entry| entry.commands.clone())
        else {
            return if matches!(request, HostRequest::StopViewedAgent { .. }) {
                Ok(HostResponse::Ok)
            } else {
                Err(RpcError::NotFound("Agent is no longer running".into()))
            };
        };
        let (reply, response) = oneshot::channel();
        sender
            .try_send(Command {
                stop_all: false,
                connection,
                request,
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    RpcError::Busy("Agent command queue is full; request not started".into())
                }
                mpsc::error::TrySendError::Closed(_) => {
                    RpcError::NotFound("Agent is no longer running".into())
                }
            })?;
        match (response.await, frame_request) {
            (Ok(result), _) => result,
            // The execution ended while this frame was being fetched; its
            // final frame, with its exit status, is ready now.
            (Err(_), Some((key, after, offset))) => self
                .final_frame(instance, key, after, offset)
                .unwrap_or_else(|| Err(RpcError::Io("Agent terminal connection ended".into()))),
            (Err(_), None) => Err(RpcError::Io("Agent terminal connection ended".into())),
        }
    }

    /// The last frame of an execution that ended while `key` was viewing it.
    fn final_frame(
        &self,
        instance: AgentInstanceId,
        key: AttachmentKey,
        after: u64,
        offset: usize,
    ) -> Option<Result<HostResponse>> {
        let registry = self.registry();
        let entry = registry.entries.get(&instance)?;
        let (final_key, final_frame, previous) = entry.final_frame.as_ref()?;
        if key != *final_key {
            return Some(Err(stale_lease()));
        }
        if offset > 0 {
            if let Some(previous) = previous.as_ref().filter(|frame| frame.sequence == after) {
                return Some(
                    previous
                        .chunk(offset)
                        .map(|frame| HostResponse::Frame { frame }),
                );
            }
        }
        Some(final_frame.chunk(offset).map(|mut frame| {
            if offset == 0 && after == final_frame.sequence {
                frame.data.clear();
                frame.next_offset = None;
            }
            frame.ended = true;
            frame.exit_status = entry.agent.exit_status;
            HostResponse::Frame { frame }
        }))
    }

    fn gate(&self, instance: AgentInstanceId) -> Result<Arc<tokio::sync::RwLock<()>>> {
        Ok(self
            .registry()
            .entries
            .get(&instance)
            .ok_or_else(|| RpcError::NotFound("Agent is not in this Host".into()))?
            .attachment_gate
            .clone())
    }

    fn attachment_gate(
        &self,
        instance: AgentInstanceId,
    ) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>> {
        self.gate(instance)?
            .try_write_owned()
            .map_err(|_| view_busy())
    }

    fn resolve_context(
        &self,
        connection: u64,
        instance: AgentInstanceId,
        epoch: Uuid,
        session_id: Option<&str>,
    ) -> Result<HostResponse> {
        if epoch != self.epoch || session_id.is_some_and(|id| id.is_empty() || id.len() > 1024) {
            return Err(RpcError::InvalidArgument(
                "invalid managed context identity".into(),
            ));
        }
        let mut registry = self.registry();
        registry.expire_views(Instant::now());
        let entry = registry.require_execution_caller(connection, instance)?;
        if session_id.is_some_and(|id| {
            entry
                .agent
                .presence
                .as_ref()
                .and_then(|presence| presence.session_id.as_deref())
                != Some(id)
        }) {
            return Err(RpcError::InvalidArgument(
                "managed native session identity does not match".into(),
            ));
        }
        let no_view = || {
            RpcError::NotFound(
                "no_attached_view: managed execution has no verified current GUI view".into(),
            )
        };
        let attachment = entry
            .agent
            .attachment
            .as_ref()
            .filter(|a| a.ready)
            .ok_or_else(no_view)?;
        let location = entry.agent.view.as_ref().ok_or_else(no_view)?;
        let owner = entry
            .view_report
            .map(|(connection, _)| connection)
            .ok_or_else(no_view)?;
        let gui = registry
            .peers
            .get(&owner)
            .and_then(|peer| peer.identity)
            .ok_or_else(no_view)?;
        let relay = entry
            .attachment_connection
            .and_then(|id| registry.peers.get(&id))
            .ok_or_else(no_view)?;
        if registry.connections.get(&owner) != Some(&ClientRole::Gui)
            || flowmux_procmon::process_start_time(gui.0) != Some(gui.1)
            || !relay
                .identity
                .is_some_and(|(pid, start)| flowmux_procmon::process_start_time(pid) == Some(start))
            || !(relay.parent == Some(gui)
                || relay.grandparent == Some(gui)
                || relay.identity == Some(gui))
        {
            return Err(no_view());
        }
        // GUI and Host share runtime configuration; the Host socket itself may be overridden.
        let socket = flowmux_config::paths::runtime_socket_for_pid(gui.0);
        Ok(HostResponse::Context {
            key: attachment.key,
            location: location.clone(),
            socket,
        })
    }

    async fn launch(self: &Arc<Self>, mut launch: LaunchAgent) -> Result<HostResponse> {
        validate_launch(&launch)?;
        let fingerprint: [u8; 32] = Sha256::digest(
            serde_json::to_vec(&launch)
                .map_err(|_| RpcError::InvalidArgument("invalid launch request".into()))?,
        )
        .into();
        let instance = AgentInstanceId::new();
        let memory;
        {
            let mut registry = self.registry();
            if registry.stopping {
                return Err(RpcError::Busy(
                    "Agent Host is stopping; launch not started".into(),
                ));
            }
            if let Some((prior_fingerprint, instance)) = registry.launches.get(&launch.request_id) {
                if *prior_fingerprint != fingerprint {
                    return Err(RpcError::InvalidArgument(
                        "launch request ID was reused with different contents".into(),
                    ));
                }
                return Ok(HostResponse::Launched {
                    agent: Box::new(registry.entries[instance].agent.clone()),
                });
            }
            if launch_millis(launch.request_id)
                > (chrono::Utc::now().timestamp_millis() as u64).saturating_add(60_000)
            {
                return Err(RpcError::InvalidArgument(
                    "launch request timestamp is too far in the future".into(),
                ));
            }
            if let Some(source) = &launch.fork_source {
                let current = registry
                    .entries
                    .get(&source.instance)
                    .map(|entry| &entry.agent);
                if !current.is_some_and(|agent| {
                    agent.epoch == source.epoch
                        && agent.state == ProcessState::Running
                        && shown_provider(agent).eq_ignore_ascii_case(&launch.provider)
                        && agent
                            .pid
                            .zip(agent.process_start)
                            .is_some_and(|(pid, start)| {
                                flowmux_procmon::process_start_time(pid) == Some(start)
                            })
                        && agent.presence.as_ref().is_some_and(|presence| {
                            presence.session_id.as_deref() == Some(source.session_id.as_str())
                                && matches!(
                                    presence.status,
                                    flowmux_core::AgentStatus::Idle
                                        | flowmux_core::AgentStatus::Done
                                )
                        })
                }) {
                    return Err(RpcError::Busy(
                        "Fork source is no longer the same idle session; launch not started".into(),
                    ));
                }
            }
            registry.prune_ended_launches();
            if registry
                .expired_launch_ms
                .is_some_and(|floor| launch_millis(launch.request_id) <= floor)
            {
                return Err(RpcError::InvalidArgument(
                    "Agent launch request expired; inspect existing executions before starting a new request".into(),
                ));
            }
            if registry
                .entries
                .values()
                .filter(|entry| !entry.is_reaped() && entry.agent.shell == launch.shell)
                .count()
                >= if launch.shell {
                    MAX_SHELLS
                } else {
                    MAX_INSTANCES
                }
            {
                return Err(RpcError::Busy(format!(
                    "{LAUNCH_CAPACITY_REJECTION}: instance limit reached; launch not started"
                )));
            }
            let budget = if launch.shell {
                &self.shell_memory
            } else {
                &self.memory
            };
            memory = Arc::new(budget.clone().try_acquire_owned().map_err(|_| {
                RpcError::Busy(
                    format!("{LAUNCH_CAPACITY_REJECTION}: memory budget reserved; launch not started. Finish an agent or close an ended view before retrying."),
                )
            })?);
            registry
                .launches
                .insert(launch.request_id, (fingerprint, instance));
            let created = registry.revision;
            registry.entries.insert(
                instance,
                Entry {
                    created,
                    dismissed: false,
                    attachment_gate: Arc::new(tokio::sync::RwLock::new(())),
                    agent: AgentInstance {
                        instance,
                        epoch: self.epoch,
                        provider: launch.provider.clone(),
                        label: launch.label.clone(),
                        cwd: launch.cwd.clone(),
                        pid: None,
                        process_start: None,
                        boot_id: boot_id(),
                        state: ProcessState::Starting,
                        force_terminate_allowed: false,
                        exit_status: None,
                        view: None,
                        attachment: None,
                        view_owner: None,
                        error: None,
                        presence: None,
                        shell: launch.shell,
                    },
                    commands: None,
                    output: None,
                    final_frame: None,
                    attachment_connection: None,
                    view_report: None,
                    #[cfg(target_os = "linux")]
                    cgroup_dir: None,
                },
            );
            registry.policy.register(instance);
            registry.accepted_launches += 1;
            registry.revision += 1;
            registry.empty_since = None;
        }
        if launch.shell {
            // Keep the terminal's environment so its programs reach the window; add only the mark
            // that lets them find its successor.
            launch
                .env
                .retain(|(name, _)| name != "FLOWMUX_HOSTED_SHELL");
            launch.env.push(("FLOWMUX_HOSTED_SHELL".into(), "1".into()));
        } else {
            // Hook routing must survive the originating GUI. Never retain its socket.
            launch.env.retain(|(name, _)| {
                !matches!(
                    name.as_str(),
                    "FLOWMUX_SOCKET_PATH"
                        | "FLOWMUX_SOCKET"
                        | "FLOWMUX_AGENT_INSTANCE_ID"
                        | "FLOWMUX_AGENT_HOST_EPOCH"
                        | HOOK_TIMEBASE_ENV
                        | "FLOWMUX_PANE_ID"
                        | "FLOWMUX_SURFACE_ID"
                        | "FLOWMUX_WORKSPACE_ID"
                        | "FLOWMUX_TAB_ID"
                        | "FLOWMUX_AGENT_PID"
                        | "FLOWMUX_AGENT_NAME"
                        | "FLOWMUX_HOSTED_SHELL"
                )
            });
            launch.env.extend([
                (
                    "FLOWMUX_SOCKET_PATH".into(),
                    self.socket.to_string_lossy().into_owned(),
                ),
                ("FLOWMUX_AGENT_INSTANCE_ID".into(), instance.to_string()),
                ("FLOWMUX_AGENT_HOST_EPOCH".into(), self.epoch.to_string()),
            ]);
            if let Some(base) = hook_timebase_ns() {
                launch
                    .env
                    .push((HOOK_TIMEBASE_ENV.into(), base.to_string()));
            }
        }
        let size = launch.size;
        let colors = launch.colors;
        let shell = launch.shell;
        // A terminal's shell keeps the memory limits its pane has in a window.
        let memory_limits = if shell {
            let options = flowmux_config::options::load();
            (
                options.pane_memory_high_bytes(),
                options.pane_memory_max_bytes(),
            )
        } else {
            (None, None)
        };
        let spawned = tokio::task::spawn_blocking(move || {
            let argv: Vec<_> = launch.argv.iter().map(String::as_str).collect();
            Pty::spawn_gated_with_environment(
                &argv,
                &launch.cwd,
                &launch.env,
                size.cols,
                size.rows,
                launch.umask.map(|mask| mask as libc::mode_t),
            )
        })
        .await;
        let spawned = match spawned {
            Ok(Ok((pty, gate))) => {
                let prepared = flowmux_procmon::process_start_time(pty.child_pid() as u32)
                    .ok_or_else(|| "unable to identify agent process".to_string())
                    .and_then(|start| {
                        master_io(&pty)
                            .map(|io| (start, io))
                            .map_err(|_| "unable to register agent PTY".to_string())
                    });
                match prepared {
                    Ok((start, io)) => {
                        match ExecutionScope::attach(
                            self,
                            instance,
                            pty.child_pid() as u32,
                            memory_limits,
                        )
                        .await
                        {
                            Ok(scope) => Ok((
                                gate,
                                PreparedProcess {
                                    pty,
                                    io,
                                    start,
                                    scope,
                                },
                            )),
                            Err(error) => {
                                cancel_spawn(pty, gate).await;
                                Err(error)
                            }
                        }
                    }
                    Err(error) => {
                        cancel_spawn(pty, gate).await;
                        Err(error)
                    }
                }
            }
            _ => Err("unable to spawn agent process".into()),
        };
        // Stopped by a Host-wide stop while starting: the child is still parked before exec.
        let stopped = self.registry().entries[&instance].agent.state == ProcessState::Stopping;
        let spawned = match spawned {
            Ok((gate, PreparedProcess { pty, .. })) if stopped => {
                cancel_spawn(pty, gate).await;
                Err("stopped before it started".to_string())
            }
            spawned => spawned,
        };
        match spawned {
            Ok((gate, process)) => {
                let pid = process.pty.child_pid() as u32;
                let (sender, receiver) = mpsc::channel(64);
                let mut registry = self.registry();
                registry.accepted_launches -= 1;
                registry.launched = true;
                registry.revision += 1;
                let entry = registry.entries.get_mut(&instance).unwrap();
                entry.agent.pid = Some(pid);
                entry.agent.process_start = Some(process.start);
                entry.agent.state = ProcessState::Running;
                #[cfg(target_os = "linux")]
                {
                    entry.cgroup_dir = Some(process.scope.scope.cgroup_dir.clone());
                }
                entry.commands = Some(sender);
                let (output, watched) = tokio::sync::watch::channel(0);
                entry.output = Some(watched);
                let agent = entry.agent.clone();
                let mut actor =
                    TerminalActor::new(self.clone(), instance, process, size, receiver, memory);
                actor.output = output;
                actor.shell = shell;
                if shell {
                    actor.terminal.set_passthrough();
                }
                // Startup color queries must see the view's colors; attach may replace them.
                if let Some(colors) = colors {
                    actor.terminal.set_colors(colors);
                }
                tokio::spawn(actor.run());
                // Identity and policy exist before provider hooks can fire.
                gate.release();
                Ok(HostResponse::Launched {
                    agent: Box::new(agent),
                })
            }
            Err(error) => {
                let mut registry = self.registry();
                registry.accepted_launches -= 1;
                registry.launched = true;
                registry.revision += 1;
                registry.policy.remove_reaped(instance);
                let entry = registry.entries.get_mut(&instance).unwrap();
                entry.agent.state = ProcessState::Failed;
                entry.agent.error = Some(error);
                Ok(HostResponse::Launched {
                    agent: Box::new(entry.agent.clone()),
                })
            }
        }
    }
}

// Keep Arc ownership explicit so an admitted launch survives client EOF.
struct HostHandler(Arc<AgentHost>);

impl Handler for HostHandler {
    fn max_connections(&self) -> usize {
        MAX_HOST_CONNECTIONS
    }

    fn handle<'a>(&'a self, _: Request) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        Box::pin(async {
            Response::Error(RpcError::InvalidArgument(
                "persistent Agent Host connection required".into(),
            ))
        })
    }
    fn handle_connection<'a>(
        &'a self,
        request: Request,
        context: ConnectionContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        Box::pin(async move {
            match request {
                Request::AgentHost { request } => {
                    let checkpoint = match &request {
                        HostRequest::GuiViewReady { key, .. } => {
                            context.peer_pid.map(|pid| (*key, pid))
                        }
                        _ => None,
                    };
                    let result = self.0.request(request, context.id, context.peer_pid).await;
                    if let Some((key, pid)) = checkpoint {
                        if let Err(error) = flowmux_state::agent_views::discard_prepared(
                            &self.0.state_path,
                            flowmux_core::AgentViewBinding {
                                instance: key.instance,
                                epoch: key.epoch,
                            },
                            (key.lease, key.generation),
                            Some(pid),
                        ) {
                            tracing::warn!(%error, "unable to remove Agent destination checkpoint");
                        }
                    }
                    match result {
                        Ok(response) => Response::AgentHost { response },
                        Err(error) => Response::Error(error),
                    }
                }
                Request::Ping => Response::Pong,
                _ => Response::Error(RpcError::Unimplemented(
                    "request is not supported by the Agent Host".into(),
                )),
            }
        })
    }
    fn connection_closed(&self, context: ConnectionContext) {
        self.0.chats.disconnect(context.id);
        let mut registry = self.0.registry();
        registry.gui_list_revision.remove(&context.id);
        registry.peers.remove(&context.id);
        let mut changed = false;
        for entry in registry.entries.values_mut() {
            if entry.attachment_connection == Some(context.id) {
                entry.attachment_connection = None;
                entry.final_frame = None;
                entry.agent.attachment = None;
                entry.agent.view = None;
                entry.view_report = None;
                changed = true;
            } else if entry
                .view_report
                .is_some_and(|(owner, _)| owner == context.id)
            {
                entry.agent.view = None;
                entry.view_report = None;
                changed = true;
            }
        }
        if changed {
            registry.revision += 1;
        }
        if registry.connections.remove(&context.id) == Some(ClientRole::Gui) {
            registry.policy.gui_disconnected(context.id, Instant::now());
        }
    }
}

fn launch_millis(id: Uuid) -> u64 {
    let (seconds, nanos) = id
        .get_timestamp()
        .expect("validated UUIDv7 launch ID")
        .to_unix();
    seconds * 1000 + u64::from(nanos / 1_000_000)
}

fn validate_launch(launch: &LaunchAgent) -> Result<()> {
    // launch.colors needs no check here: TerminalColors admits only bounded RGB triples.
    launch.size.validate()?;
    if launch.umask.is_some_and(|mask| mask > 0o777) {
        return Err(RpcError::InvalidArgument(
            "launch file creation mask is invalid".into(),
        ));
    }
    if launch.request_id.get_version_num() != 7 {
        return Err(RpcError::InvalidArgument(
            "launch request ID must be UUIDv7".into(),
        ));
    }
    if launch.argv.is_empty()
        || launch.argv.len() > 256
        || !Path::new(&launch.argv[0]).is_absolute()
        || launch
            .argv
            .iter()
            .any(|arg| arg.contains('\0') || arg.len() > 64 * 1024)
        || launch.argv.iter().map(String::len).sum::<usize>() > 256 * 1024
        || launch.env.len() > 512
        || launch
            .env
            .iter()
            .any(|(key, value)| key.is_empty() || key.contains(['=', '\0']) || value.contains('\0'))
        || launch
            .env
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum::<usize>()
            > 256 * 1024
        || launch.provider.is_empty()
        || launch.provider.len() > 64
        || launch.label.len() > 256
        || !launch.cwd.is_absolute()
        || !launch.cwd.is_dir()
    {
        return Err(RpcError::InvalidArgument(
            "invalid agent launch arguments, environment or working directory".into(),
        ));
    }
    Ok(())
}

#[cfg(any(test, not(target_os = "linux")))]
fn process_belongs_to_root(mut pid: u32, root: u32, start: u64) -> bool {
    if flowmux_procmon::process_start_time(root) != Some(start) {
        return false;
    }
    for _ in 0..64 {
        if pid == root {
            return flowmux_procmon::process_start_time(root) == Some(start);
        }
        let Some(parent) =
            flowmux_procmon::parent_pid(pid).filter(|parent| *parent > 1 && *parent != pid)
        else {
            return false;
        };
        pid = parent;
    }
    false
}

/// A launcher or relaunch child: every process from `pid` up to the unreaped
/// root is the execution's provider, so a shell or another provider between
/// them marks a nested tool invocation.
fn provider_relaunch_of(mut pid: u32, root: u32, provider: &str) -> bool {
    for _ in 0..64 {
        if !flowmux_procmon::agent_name_for_pid(pid)
            .is_some_and(|name| name.eq_ignore_ascii_case(provider))
        {
            return false;
        }
        match flowmux_procmon::parent_pid(pid) {
            Some(parent) if parent == root => return true,
            Some(parent) if parent > 1 && parent != pid => pid = parent,
            _ => return false,
        }
    }
    false
}

fn boot_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|value| value.trim().to_owned())
    }
    #[cfg(target_os = "macos")]
    {
        flowmux_procmon::boot_session_id()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

fn master_io(pty: &Pty) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: duplicate our PTY; the actor is the only reader/writer.
    let fd = unsafe { libc::fcntl(pty.master_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the registered descriptor is nonblocking and remains owned by
    // AsyncFd until deregistration; no other code closes or replaces it.
    Ok(unsafe { AsyncFd::register(fd) }?)
}

async fn cancel_spawn(mut pty: Pty, gate: flowmux_terminal::pty::SpawnGate) {
    gate.cancel();
    // A failed launch is not an empty Host until its parked child is reaped.
    let _ = tokio::task::spawn_blocking(move || loop {
        let mut status = 0;
        let result = unsafe { libc::waitpid(pty.child_pid(), &mut status, 0) };
        if result == pty.child_pid()
            || (result < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD))
        {
            pty.mark_child_exited();
            break;
        }
        if result < 0 && io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            break;
        }
    })
    .await;
}

struct Command {
    /// Part of stopping the whole Host, not a request about this one execution.
    stop_all: bool,
    connection: u64,
    request: HostRequest,
    reply: oneshot::Sender<Result<HostResponse>>,
}

struct Transfer {
    sequence: u64,
    snapshot: bool,
    size: TerminalSize,
    data: Arc<str>,
    // Drop storage before returning its reservation to concurrent launches.
    _memory: Arc<OwnedSemaphorePermit>,
}

impl Transfer {
    fn chunk(&self, offset: usize) -> Result<TerminalFrame> {
        if offset > self.data.len() || !self.data.is_char_boundary(offset) {
            return Err(RpcError::InvalidArgument(
                "invalid terminal frame offset".into(),
            ));
        }
        let end = self.data.floor_char_boundary(offset + FRAME_CHUNK);
        Ok(TerminalFrame {
            sequence: self.sequence,
            snapshot: self.snapshot,
            size: self.size,
            offset,
            next_offset: (end < self.data.len()).then_some(end),
            ended: false,
            exit_status: None,
            data: self.data[offset..end].into(),
        })
    }
}

struct Lease {
    key: AttachmentKey,
    connection: u64,
    request: Uuid,
    view: Option<AgentViewLocation>,
    surface: Option<flowmux_core::SurfaceId>,
    require_gui: bool,
    gui_ready: bool,
    prepared: Instant,
    transfer: Option<Transfer>,
    initial_sequence: Option<u64>,
    replace: Option<AttachmentKey>,
    commit_size: Option<TerminalSize>,
    commit_colors: Option<TerminalColors>,
    ready: bool,
    input_sequence: u64,
    input_digest: Option<[u8; 32]>,
}

struct PreparedProcess {
    pty: Pty,
    io: AsyncFd<OwnedFd>,
    start: u64,
    scope: ExecutionScope,
}

struct ExecutionScope {
    #[cfg(target_os = "linux")]
    scope: crate::process_scope::PaneScope,
    #[cfg(target_os = "linux")]
    populated: bool,
    /// The processes still inside are left running; systemd collects the scope after them.
    released: bool,
}

impl ExecutionScope {
    #[cfg(target_os = "linux")]
    async fn attach(
        host: &AgentHost,
        instance: AgentInstanceId,
        pid: u32,
        (memory_high, memory_max): (Option<u64>, Option<u64>),
    ) -> std::result::Result<Self, String> {
        let isolation = host
            .scope_isolation
            .get_or_init(crate::process_scope::probe_user_manager)
            .await;
        let unit = format!("flowmux-agent-{}-{instance}.scope", host.epoch);
        let scope = tokio::time::timeout(
            Duration::from_secs(2),
            crate::process_scope::start_scope(
                isolation,
                &unit,
                "Flowmux managed Agent",
                pid,
                crate::process_scope::ScopeLimits {
                    memory_high,
                    memory_max,
                },
            ),
        )
        .await
        .map_err(|_| "Agent execution containment timed out")??;
        let scope = Self {
            scope,
            populated: true,
            released: false,
        };
        // Require atomic subtree termination before letting a provider fork.
        std::fs::OpenOptions::new()
            .write(true)
            .open(scope.scope.cgroup_dir.join("cgroup.kill"))
            .map_err(|error| format!("Agent execution containment unavailable: {error}"))?;
        Ok(scope)
    }

    #[cfg(not(target_os = "linux"))]
    async fn attach(
        _: &AgentHost,
        _: AgentInstanceId,
        _: u32,
        _: (Option<u64>, Option<u64>),
    ) -> std::result::Result<Self, String> {
        // shortcut: macOS retains birth-checked polling until native containment exists.
        Ok(Self { released: false })
    }

    fn is_empty(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            !self.populated
        }
        #[cfg(not(target_os = "linux"))]
        {
            true
        }
    }

    #[cfg(target_os = "linux")]
    fn observe(&mut self) -> io::Result<()> {
        self.populated = true;
        let events = match std::fs::read_to_string(self.scope.cgroup_dir.join("cgroup.events")) {
            Ok(events) => events,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // systemd collects this unique scope only after its last process exits.
                self.populated = false;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let populated = events
            .lines()
            .find_map(|line| line.strip_prefix("populated "));
        if !matches!(populated, Some("0" | "1")) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing scope population",
            ));
        }
        self.populated = populated == Some("1");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn for_each_process(
        &self,
        mut visit: impl FnMut(u32, u64) -> io::Result<()>,
    ) -> io::Result<()> {
        use std::io::BufRead;

        let mut directory = Some(self.scope.cgroup_dir.clone());
        let mut parents = Vec::new();
        loop {
            if let Some(directory) = directory.take() {
                let pids = match std::fs::File::open(directory.join("cgroup.procs")) {
                    Ok(pids) => Some(std::io::BufReader::new(pids)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                };
                if let Some(pids) = pids {
                    for pid in pids.lines() {
                        let pid = pid?.parse().map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "invalid scope PID")
                        })?;
                        if let Some(start) = flowmux_procmon::process_start_time(pid) {
                            visit(pid, start)?;
                        }
                    }
                    // Keep only ancestor cursors, not every sibling cgroup path.
                    match std::fs::read_dir(directory) {
                        Ok(entries) => parents.push(entries),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            let Some(entries) = parents.last_mut() else {
                break;
            };
            match entries.next() {
                Some(entry) => {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        directory = Some(entry.path());
                    }
                }
                None => {
                    parents.pop();
                }
            }
        }
        Ok(())
    }

    fn kill(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if let Err(error) = std::fs::write(self.scope.cgroup_dir.join("cgroup.kill"), "1") {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error);
            }
        }
        Ok(())
    }
}

impl Drop for ExecutionScope {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        // Cancellation owns this scope too; never leave an escaped test/launch child.
        if let Err(error) = self.kill() {
            tracing::error!(%error, "Agent execution scope cleanup failed");
        }
    }
}

struct TerminalActor {
    host: Arc<AgentHost>,
    instance: AgentInstanceId,
    pty: Pty,
    io: AsyncFd<OwnedFd>,
    terminal: Terminal,
    commands: mpsc::Receiver<Command>,
    active: Option<Lease>,
    pending: Option<Lease>,
    generation: u64,
    input: VecDeque<u8>,
    replies: VecDeque<u8>,
    owned: HashMap<u32, u64>,
    scope: ExecutionScope,
    root_status: Option<i32>,
    eof: bool,
    stopping: Option<(i32, Instant)>,
    lifecycle: AgentLifecycleRuntime<AgentInstanceId>,
    presence: Option<AgentPresence>,
    settle_codex: Option<(Instant, CodexGraceSettlement)>,
    native_session_seq: Option<u64>,
    lifecycle_overflowed: bool,
    hook_process: Option<(u32, u64)>,
    hook_rejection_reported: bool,
    memory: Arc<OwnedSemaphorePermit>,
    /// An ordinary terminal's shell: hooks come from agents started inside it,
    /// and it ends with its view unless one of them is running.
    shell: bool,
    unattached_since: Option<Instant>,
    agent_checked: Option<Instant>,
    /// The current status came from finding the agent's process, not from its hooks.
    detected_agent: bool,
    /// The shell is ending because its terminal went away, not because of a stop request.
    closed_terminal: bool,
    /// When a stop asked of the agent in a shell, which never stops the shell, may be forced.
    agent_stop: Option<Instant>,
    /// Wakes the views waiting for this terminal's next frame.
    output: tokio::sync::watch::Sender<u64>,
    /// Since when program output waits for a view that has not taken what it was sent.
    view_stalled: Option<Instant>,
}

impl TerminalActor {
    fn new(
        host: Arc<AgentHost>,
        instance: AgentInstanceId,
        process: PreparedProcess,
        size: TerminalSize,
        commands: mpsc::Receiver<Command>,
        memory: Arc<OwnedSemaphorePermit>,
    ) -> Self {
        let PreparedProcess {
            pty,
            io,
            start,
            scope,
        } = process;
        let owned = HashMap::from([(pty.child_pid() as u32, start)]);
        Self {
            memory,
            host,
            instance,
            pty,
            io,
            terminal: Terminal::new(size),
            commands,
            active: None,
            pending: None,
            generation: 0,
            input: VecDeque::new(),
            replies: VecDeque::new(),
            owned,
            scope,
            root_status: None,
            eof: false,
            stopping: None,
            lifecycle: AgentLifecycleRuntime::default(),
            presence: None,
            settle_codex: None,
            native_session_seq: None,
            lifecycle_overflowed: false,
            hook_process: None,
            hook_rejection_reported: false,
            shell: false,
            unattached_since: None,
            agent_checked: None,
            detected_agent: false,
            closed_terminal: false,
            agent_stop: None,
            output: tokio::sync::watch::channel(0).0,
            view_stalled: None,
        }
    }

    async fn run(mut self) {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            let count = self.replies.len().min(MAX_INPUT_PENDING - self.input.len());
            self.input.extend(self.replies.drain(..count));
            let sync_deadline = self.terminal.sync_deadline();
            tokio::select! {
                _ = async {
                    match sync_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.replies.extend(self.terminal.flush_sync());
                    self.output_changed();
                }
                command = self.commands.recv() => if let Some(command) = command {
                    self.clear_disconnected();
                    // A frame read changes nothing a waiting view needs to hear about.
                    let changes = !matches!(command.request, HostRequest::Frame { .. });
                    let result = self.command(command.connection, command.request, command.stop_all);
                    let _ = command.reply.send(result);
                    if changes {
                        self.output_changed();
                    }
                },
                ready = self.io.readable(), if !self.eof && self.replies.is_empty() && !self.view_behind() => match ready {
                    Ok(mut guard) => {
                        match guard.try_io(|io| read_fd(io.get_ref().as_raw_fd(),&mut buffer)) {
                            Ok(Ok(0)) => { self.eof = true; self.output_changed(); }
                            Ok(Ok(n)) => {
                                // At most one PTY read of replies waits behind accepted input.
                                // Pause reads until it drains instead of dropping provider queries.
                                let viewed = self.active.is_some();
                                self.replies.extend(self.terminal.feed_view(&buffer[..n], viewed));
                                self.output_changed();
                            }
                            Ok(Err(_)) => { self.eof = true; self.fail("unable to read agent PTY"); }
                            Err(_) => {}
                        }
                    }
                    Err(_) => { self.eof = true; self.fail("agent PTY readiness failed"); }
                },
                ready = self.io.writable(), if !self.input.is_empty() => match ready {
                    Ok(mut guard) => {
                        let (data,_) = self.input.as_slices();
                        match guard.try_io(|io| write_fd(io.get_ref().as_raw_fd(),data)) {
                            Ok(Ok(n)) if n > 0 => { self.input.drain(..n); }
                            Ok(Ok(_)) | Ok(Err(_)) => { self.input.clear(); self.replies.clear(); self.fail("unable to write agent PTY"); }
                            Err(_) => {}
                        }
                    }
                    Err(_) => { self.input.clear(); self.replies.clear(); self.fail("agent PTY readiness failed"); }
                },
                _ = tick.tick() => {
                    self.clear_disconnected();
                    self.release_stalled_view();
                    self.observe_processes();
                    if self.root_status.is_none() {
                        match self.reap_root() {
                            Ok(Some(status)) => {
                                self.root_status = Some(status);
                                // Hooks are rejected from now on; surviving descendants
                                // keep the execution Running without a provider status.
                                self.presence = None;
                                let mut registry = self.host.registry();
                                let agent = &mut registry.entries.get_mut(&self.instance).unwrap().agent;
                                agent.presence = None;
                                agent.exit_status = Some(status);
                                registry.revision += 1;
                            }
                            Ok(None) => {}
                            Err(error) if error.raw_os_error() == Some(libc::EINTR) => {}
                            Err(_) => self.fail("unable to reap agent root process"),
                        }
                    }
                    self.settle_lifecycle();
                    self.reap_descendants();
                    self.follow_shell_view();
                    if let Some((signal,deadline)) = self.stopping {
                        if !self.closed_terminal {
                            self.signal_owned(signal);
                        }
                        if self.shell && signal == libc::SIGHUP && Instant::now() >= deadline {
                            if self.closed_terminal {
                                // Hung up once already. What ignores that (a nohup job) lives on;
                                // only the shell itself is ended.
                                if self.root_status.is_none() {
                                    let root = self.pty.child_pid() as u32;
                                    if let Some(&start) = self.owned.get(&root) {
                                        let _ = signal_process(root, start, libc::SIGKILL);
                                    }
                                }
                            } else {
                                // Nobody is left to ask for a forced stop.
                                self.stopping = Some((libc::SIGKILL, deadline));
                            }
                        }
                        if Instant::now() >= deadline {
                            let mut registry = self.host.registry();
                            let agent = &mut registry.entries.get_mut(&self.instance).unwrap().agent;
                            if !agent.force_terminate_allowed {
                                agent.force_terminate_allowed = true;
                                registry.revision += 1;
                            }
                        }
                    }
                    if self.agent_stop.is_some_and(|deadline| Instant::now() >= deadline) {
                        self.agent_stop = None;
                        let mut registry = self.host.registry();
                        registry.entries.get_mut(&self.instance).unwrap().agent.force_terminate_allowed = true;
                        registry.revision += 1;
                    }
                    // A closed terminal does not wait for what left its session or ignored the hangup.
                    if self.closed_terminal
                        && self.root_status.is_some()
                        && self.stopping.is_some_and(|(_, deadline)| Instant::now() >= deadline)
                    {
                        self.scope.released = true;
                        self.finished();
                        break;
                    }
                    if self.root_status.is_some() && self.owned.is_empty() && self.scope.is_empty() && self.eof {
                        self.finished();
                        break;
                    }
                }
            }
            // The final frame must not depend on a provider's missing ESU.
            if self.eof && self.terminal.sync_deadline().is_some() {
                self.replies.extend(self.terminal.flush_sync());
            }
            // A continuously ready PTY must let control sockets and other actors run.
            tokio::task::yield_now().await;
        }
    }

    fn output_changed(&self) {
        self.output
            .send_modify(|changes| *changes = changes.wrapping_add(1));
    }

    /// A terminal's program waits for its view, as it waits for any terminal that is slow to
    /// draw, instead of the view losing the output it fell behind on.
    fn view_behind(&mut self) -> bool {
        let behind = self.active.is_some() && self.terminal.view_backlog() >= VIEW_BACKLOG_LIMIT;
        if !behind {
            self.view_stalled = None;
        } else if self.view_stalled.is_none() {
            self.view_stalled = Some(Instant::now());
        }
        behind
    }

    /// A view that stops taking output no longer holds its program; it is redrawn instead.
    fn release_stalled_view(&mut self) {
        if self
            .view_stalled
            .is_some_and(|since| since.elapsed() >= VIEW_STALL_LIMIT)
        {
            self.view_stalled = None;
            self.terminal.drop_view_backlog();
            self.output_changed();
        }
    }

    /// Close a shell that nobody views and no agent uses. The grace covers a tab being rebuilt or
    /// moved.
    fn follow_shell_view(&mut self) {
        if !self.shell || self.root_status.is_some() {
            return;
        }
        let now = Instant::now();
        if self
            .agent_checked
            .is_none_or(|checked| now.duration_since(checked) >= Duration::from_secs(2))
        {
            self.detect_agent(now);
        }
        if self.active.is_some() || self.pending.is_some() {
            self.unattached_since = None;
            return;
        }
        if now.duration_since(*self.unattached_since.get_or_insert(now)) < SHELL_VIEW_GRACE
            || self.stopping.is_some()
            || self.presence.is_some()
            // Look once more: an agent may have started since the last look.
            || !self.detect_agent(now)
            || self.presence.is_some()
        {
            return;
        }
        self.close_terminal(now);
    }

    /// End the shell as closing its terminal does: hang up its session.
    fn close_terminal(&mut self, now: Instant) {
        self.observe_processes();
        self.closed_terminal = true;
        self.stopping = Some((libc::SIGHUP, now + STOP_GRACE));
        self.hang_up_session();
        let mut registry = self.host.registry();
        registry
            .entries
            .get_mut(&self.instance)
            .unwrap()
            .agent
            .state = ProcessState::Stopping;
        registry.revision += 1;
    }

    /// A terminal's hooks go to its window; here the agent's process gives the shell its agent.
    /// Returns false when the processes could not be read.
    fn detect_agent(&mut self, now: Instant) -> bool {
        self.agent_checked = Some(now);
        self.observe_processes();
        let known = self.presence.as_ref().and_then(|presence| presence.pid);
        // The root counts too: `exec claude` turns the shell itself into the agent.
        // The agent already shown comes first, so one running inside it does not replace it.
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut found = known
            .filter(|pid| self.owned.contains_key(pid))
            .into_iter()
            .chain(self.owned.keys().copied())
            .find_map(|pid| flowmux_procmon::agent_name_for_pid(pid).map(|name| (pid, name)));
        #[cfg(target_os = "linux")]
        if found.is_none()
            && self
                .scope
                .for_each_process(|pid, _| {
                    if found.is_none() {
                        found = flowmux_procmon::agent_name_for_pid(pid).map(|name| (pid, name));
                    }
                    Ok(())
                })
                .is_err()
        {
            // An unreadable scope keeps what was known: never close on uncertainty.
            return false;
        }
        // Another agent can have taken the place of the one that ended since the last look.
        if found.is_some() != self.detected_agent || found.map(|(pid, _)| pid) != known {
            self.detected_agent = found.is_some();
            // Without hooks nothing tells a working agent from a waiting one.
            self.presence = found.map(|(pid, name)| {
                flowmux_core::AgentPresence::new(name, flowmux_core::AgentActivity::Idle, Some(pid))
            });
            self.agent_stop = None;
            let mut registry = self.host.registry();
            let agent = &mut registry.entries.get_mut(&self.instance).unwrap().agent;
            agent.presence = self.presence.clone();
            if self.stopping.is_none() {
                agent.force_terminate_allowed = false;
            }
            registry.revision += 1;
        }
        true
    }

    fn reap_root(&mut self) -> io::Result<Option<i32>> {
        #[cfg(target_os = "macos")]
        {
            // Reparented children are no longer reachable by walking the root's PPID tree.
            let Some(members) = flowmux_procmon::exiting_pty_session_members(self.pty.child_pid())?
            else {
                return Ok(None);
            };
            self.owned.extend(members);
        }
        self.pty.try_wait()
    }

    fn command(
        &mut self,
        mut connection: u64,
        request: HostRequest,
        stop_all: bool,
    ) -> Result<HostResponse> {
        let stop_shell = stop_all || matches!(&request, HostRequest::StopViewedAgent { .. });
        let gui_admitted = matches!(&request, HostRequest::GuiViewReady { .. });
        let mut admitting_gui = None;
        let request = match request {
            HostRequest::StopViewedAgent { key } => {
                let registry = self.host.registry();
                let gui = registry
                    .peers
                    .get(&connection)
                    .and_then(|peer| peer.identity);
                let owned = self.active.as_ref().is_some_and(|lease| {
                    lease.ready
                        && lease.key == key
                        && gui.is_some()
                        && registry.peers.get(&lease.connection).is_some_and(|peer| {
                            peer.identity == gui || peer.parent == gui || peer.grandparent == gui
                        })
                });
                if !owned || self.pending.is_some() {
                    // A moved, detached or transferring agent survives the old window.
                    return Ok(HostResponse::Ok);
                }
                HostRequest::Terminate {
                    instance: key.instance,
                    epoch: key.epoch,
                    mode: TerminateMode::Terminate,
                }
            }
            HostRequest::GuiViewReady {
                key,
                surface,
                sequence,
                relay_pid,
                relay_start,
            } => {
                let lease = self
                    .pending
                    .as_ref()
                    .filter(|lease| lease.key == key && lease.gui_ready)
                    .or_else(|| {
                        self.active
                            .as_ref()
                            .filter(|lease| lease.key == key && lease.gui_ready)
                    })
                    .ok_or_else(stale_lease)?;
                let registry = self.host.registry();
                let gui = registry
                    .peers
                    .get(&connection)
                    .and_then(|peer| peer.identity);
                let relay = registry.peers.get(&lease.connection);
                if lease.surface != Some(surface)
                    || registry.connections.get(&connection) != Some(&ClientRole::Gui)
                    || gui.is_none_or(|(pid, birth)| {
                        flowmux_procmon::process_start_time(pid) != Some(birth)
                    })
                    || !relay.is_some_and(|peer| {
                        peer.identity == Some((relay_pid, relay_start))
                            && (peer.parent == gui
                                || peer.grandparent == gui
                                || peer.identity == gui)
                    })
                    || flowmux_procmon::process_start_time(relay_pid) != Some(relay_start)
                {
                    return Err(RpcError::InvalidArgument(
                        "Agent relay does not belong to the admitting GUI".into(),
                    ));
                }
                admitting_gui = gui.map(|(pid, _)| pid);
                connection = lease.connection;
                HostRequest::ViewReady { key, sequence }
            }
            request => request,
        };
        match request {
            HostRequest::Lifecycle {
                instance,
                epoch,
                pid,
                process_start,
                session_id,
                seq,
                event,
                notification,
            } => {
                self.validate_hook(instance, epoch, pid, process_start, &session_id)?;
                if self.native_session_seq.is_some()
                    && self
                        .presence
                        .as_ref()
                        .and_then(|presence| presence.session_id.as_deref())
                        != Some(session_id.as_str())
                {
                    return Ok(HostResponse::LifecycleReceipt { applied: false });
                }
                if serde_json::to_vec(&event).map_or(true, |bytes| bytes.len() > 64 * 1024) {
                    return Err(RpcError::InvalidArgument(
                        "invalid agent lifecycle event".into(),
                    ));
                }
                if notification
                    .as_ref()
                    .is_some_and(|n| n.title.len() > 1024 || n.body.len() > 16 * 1024)
                {
                    return Err(RpcError::InvalidArgument(
                        "agent notification is too large".into(),
                    ));
                }
                let provider = self.host.registry().entries[&instance]
                    .agent
                    .provider
                    .clone();
                if self.lifecycle_overflowed {
                    return Ok(HostResponse::LifecycleReceipt { applied: false });
                }
                let transition = self.lifecycle.reduce(
                    instance,
                    &provider,
                    Some(pid),
                    Some(seq),
                    &session_id,
                    event,
                    self.presence.as_ref(),
                );
                if self.lifecycle.retained_hook_charge() > MAX_LIFECYCLE_CHARGE {
                    // shortcut: Require a new native session after overflow; add provider resync before in-session recovery.
                    self.lifecycle_overflowed = true;
                    self.settle_codex = None;
                    let mut presence = self.presence.take().unwrap_or_else(|| {
                        let mut presence = AgentPresence::new(
                            provider,
                            flowmux_core::AgentActivity::Running,
                            Some(pid),
                        );
                        presence.session_id = Some(session_id);
                        presence
                    });
                    presence.status = flowmux_core::AgentStatus::Unknown;
                    presence.activity = flowmux_core::AgentActivity::Running;
                    presence.turn_outcome = None;
                    presence.terminal_report = None;
                    presence.custom_status =
                        Some("Observation limit reached; execution continues".into());
                    let mut registry = self.host.registry();
                    registry.entries.get_mut(&instance).unwrap().agent.presence =
                        Some(presence.clone());
                    registry.policy.observation_uncertain(instance);
                    registry.revision += 1;
                    self.presence = Some(presence);
                    return Ok(HostResponse::LifecycleReceipt { applied: false });
                }
                let applied = transition.is_some();
                if let Some(transition) = transition {
                    self.project_lifecycle(transition, notification);
                }
                Ok(HostResponse::LifecycleReceipt { applied })
            }
            HostRequest::NativeSession {
                instance,
                epoch,
                pid,
                process_start,
                session_id,
                seq,
                event,
            } => {
                self.validate_hook(instance, epoch, pid, process_start, &session_id)?;
                if self.native_session_seq.is_some_and(|floor| seq <= floor) {
                    return Ok(HostResponse::LifecycleReceipt { applied: false });
                }
                let provider = self.host.registry().entries[&instance]
                    .agent
                    .provider
                    .clone();
                let started = matches!(event, NativeSessionEvent::Started { .. });
                let applied = self.lifecycle.native_session(
                    instance,
                    &provider,
                    pid,
                    &session_id,
                    seq,
                    started,
                    self.presence.as_ref(),
                );
                if applied {
                    self.native_session_seq = Some(seq);
                    self.lifecycle_overflowed = false;
                    self.settle_codex = None;
                    self.presence = match event {
                        NativeSessionEvent::Started { status } => {
                            let mut report = flowmux_core::AgentStatusReport::from_activity(
                                provider,
                                None,
                                Some(pid),
                            );
                            report.status = Some(status);
                            report.seq = Some(seq);
                            report.source = Some("flowmux:hook".into());
                            report.session_id = Some(session_id);
                            report.custom_status = Some("Ready".into());
                            AgentPresence::from_report(report, false)
                        }
                        NativeSessionEvent::Ended => None,
                    };
                    let mut registry = self.host.registry();
                    registry.entries.get_mut(&instance).unwrap().agent.presence =
                        self.presence.clone();
                    registry.policy.observation_uncertain(instance);
                    registry.revision += 1;
                }
                Ok(HostResponse::LifecycleReceipt { applied })
            }
            HostRequest::PrepareAttach {
                instance,
                epoch,
                request_id,
                view,
                surface,
                require_gui,
                gui_ready,
                replace,
            } => {
                if gui_ready && !require_gui {
                    return Err(RpcError::InvalidArgument(
                        "GUI admission requires a GUI attachment".into(),
                    ));
                }
                if surface.is_some_and(|surface| surface.0.is_nil())
                    || (require_gui && surface.is_none())
                {
                    return Err(RpcError::InvalidArgument(
                        "GUI surface is missing or invalid".into(),
                    ));
                }
                if view.is_some() {
                    return Err(RpcError::InvalidArgument(
                        "view locations require a GUI report".into(),
                    ));
                }
                if instance != self.instance || epoch != self.host.epoch {
                    return Err(RpcError::NotFound(
                        "Agent Host epoch or instance changed".into(),
                    ));
                }
                if self.stopping.is_some() {
                    return Err(RpcError::Busy("Agent is already stopping".into()));
                }
                if require_gui {
                    self.require_gui_connection()?;
                }
                if !gui_ready && replace.is_none() {
                    if let Some(owner) = self.host.registry().entries[&instance].agent.view_owner {
                        if surface.is_some_and(|surface| surface != owner.surface) {
                            return Err(RpcError::NotFound(
                                "Saved Agent view was superseded; open explicitly from Agents"
                                    .into(),
                            ));
                        }
                    }
                }
                if let Some(pending) = self.pending.as_ref() {
                    if pending.request == request_id
                        && pending.connection == connection
                        && pending.view == view
                        && pending.surface == surface
                        && pending.require_gui == require_gui
                        && pending.gui_ready == gui_ready
                        && pending.replace == replace
                    {
                        let key = pending.key;
                        let frame = self.frame(key, 0, 0)?;
                        return Ok(HostResponse::Prepared { key, frame });
                    }
                    return Err(RpcError::Busy(
                        "another attachment is being prepared".into(),
                    ));
                }
                if let Some(active) = self.active.as_ref() {
                    if replace != Some(active.key) {
                        return Err(RpcError::Busy(
                            "agent already has an input owner; explicit move required".into(),
                        ));
                    }
                } else if replace.is_some() {
                    return Err(RpcError::NotFound(
                        "previous attachment is no longer active".into(),
                    ));
                }
                self.generation += 1;
                let key = AttachmentKey {
                    instance,
                    epoch,
                    lease: Uuid::new_v4(),
                    generation: self.generation,
                };
                self.pending = Some(Lease {
                    key,
                    connection,
                    request: request_id,
                    view,
                    surface,
                    require_gui,
                    gui_ready,
                    prepared: Instant::now(),
                    transfer: None,
                    initial_sequence: None,
                    replace,
                    commit_size: None,
                    commit_colors: None,
                    ready: false,
                    input_sequence: 0,
                    input_digest: None,
                });
                let frame = self.frame(key, 0, 0)?;
                Ok(HostResponse::Prepared { key, frame })
            }
            HostRequest::CommitAttach { key, size } => {
                size.validate()?;
                if self
                    .active
                    .as_ref()
                    .is_some_and(|lease| lease.key == key && lease.connection == connection)
                {
                    let frame = self.frame(key, 0, 0)?;
                    return Ok(HostResponse::Attached { key, frame });
                }
                let pending = self
                    .pending
                    .as_ref()
                    .filter(|lease| lease.key == key && lease.connection == connection)
                    .ok_or_else(stale_lease)?;
                if pending.require_gui {
                    self.require_gui_connection()?;
                }
                if pending.replace != self.active.as_ref().map(|lease| lease.key) {
                    return Err(stale_lease());
                }
                if self.stopping.is_some() {
                    return Err(RpcError::Busy("Agent is already stopping".into()));
                }
                if pending.replace.is_some() {
                    if pending.commit_size.is_some_and(|previous| previous != size) {
                        return Err(RpcError::InvalidArgument(
                            "attachment destination size changed; use Resize".into(),
                        ));
                    }
                    // Keep the source's input, geometry and location until the new snapshot is written.
                    let frame = self.frame(key, 0, 0)?;
                    let pending = self.pending.as_mut().unwrap();
                    pending.commit_size = Some(size);
                    pending.initial_sequence.get_or_insert(frame.sequence);
                    return Ok(HostResponse::Attached { key, frame });
                }
                self.resize(size)?;
                self.active = self.pending.take();
                let frame = self.frame(key, 0, 0)?;
                self.active.as_mut().unwrap().initial_sequence = Some(frame.sequence);
                self.update_view();
                Ok(HostResponse::Attached { key, frame })
            }
            HostRequest::ViewReady { key, sequence } => {
                let pending = self
                    .pending
                    .as_ref()
                    .is_some_and(|lease| lease.key == key && lease.connection == connection);
                let lease = if pending {
                    self.pending.as_ref().unwrap()
                } else {
                    self.input_lease(key, connection)?
                };
                if lease.gui_ready && !gui_admitted {
                    return Err(RpcError::InvalidArgument(
                        "Agent view requires destination GUI admission".into(),
                    ));
                }
                if lease
                    .initial_sequence
                    .is_none_or(|initial| sequence < initial)
                    || lease
                        .transfer
                        .as_ref()
                        .is_none_or(|frame| sequence > frame.sequence)
                {
                    return Err(RpcError::InvalidArgument(
                        "Agent snapshot acknowledgement is out of bounds".into(),
                    ));
                }
                if !lease.ready && self.stopping.is_some() {
                    return Err(RpcError::Busy("Agent is already stopping".into()));
                }
                let surface = lease.surface;
                let needs_ready = !lease.ready;
                let size = if pending {
                    if lease.require_gui {
                        self.require_gui_connection()?;
                    }
                    if lease.replace != self.active.as_ref().map(|lease| lease.key) {
                        return Err(stale_lease());
                    }
                    Some(lease.commit_size.ok_or_else(stale_lease)?)
                } else {
                    None
                };
                let previous_size = self.terminal.size();
                if let Some(size) = size {
                    self.pty
                        .resize(size.cols, size.rows, 0, 0)
                        .map_err(|_| RpcError::Io("unable to resize agent terminal".into()))?;
                }
                if let Some(surface) = surface.filter(|_| needs_ready) {
                    let binding = flowmux_core::AgentViewBinding {
                        instance: self.instance,
                        epoch: self.host.epoch,
                    };
                    let persisted = if let Some(gui) = admitting_gui {
                        flowmux_state::agent_views::commit_gui(
                            &self.host.state_path,
                            binding,
                            surface,
                            (key.lease, key.generation),
                            gui,
                        )
                    } else {
                        flowmux_state::agent_views::commit(&self.host.state_path, binding, surface)
                    };
                    if let Err(error) = persisted {
                        if size.is_some() {
                            if let Err(rollback) =
                                self.pty
                                    .resize(previous_size.cols, previous_size.rows, 0, 0)
                            {
                                tracing::error!(%rollback, "unable to restore Agent terminal size after admission failure");
                            }
                        }
                        return Err(RpcError::Io(format!(
                            "unable to persist Agent view ownership: {error}"
                        )));
                    }
                }
                if let Some(size) = size {
                    self.terminal.resize(size);
                    self.active = self.pending.take();
                    if let Some(colors) = self.active.as_ref().unwrap().commit_colors {
                        self.terminal.set_colors(colors);
                    }
                }
                let lease = self.active.as_ref().unwrap();
                if !lease.ready {
                    self.active.as_mut().unwrap().ready = true;
                    self.update_view();
                }
                Ok(HostResponse::Ok)
            }
            HostRequest::AbortAttach { key } => {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|lease| lease.key == key && lease.connection == connection)
                {
                    self.discard_checkpoint(key);
                    self.pending = None;
                } else {
                    return Err(stale_lease());
                }
                Ok(HostResponse::Ok)
            }
            HostRequest::Detach { key } => {
                self.input_lease(key, connection)?;
                self.active = None;
                self.update_view();
                Ok(HostResponse::Ok)
            }
            HostRequest::Frame { key, after, offset } => Ok(HostResponse::Frame {
                frame: self.frame(key, after, offset)?,
            }),
            HostRequest::Input {
                key,
                sequence,
                data,
            } => {
                let lease = self.input_lease(key, connection)?;
                if !lease.ready {
                    return Err(RpcError::Busy(
                        "Agent view is not ready; input not accepted".into(),
                    ));
                }
                if data.is_empty() || data.len() > MAX_INPUT_BYTES {
                    return Err(RpcError::InvalidArgument(
                        "input size is out of bounds".into(),
                    ));
                }
                let digest: [u8; 32] = Sha256::digest(&data).into();
                if sequence == lease.input_sequence && lease.input_digest == Some(digest) {
                    return Ok(HostResponse::InputAccepted { sequence });
                }
                if lease.input_sequence.checked_add(1) != Some(sequence) {
                    return Err(RpcError::InvalidArgument(
                        "input sequence is stale, conflicting or out of order".into(),
                    ));
                }
                if !self.replies.is_empty() || self.input.len() + data.len() > MAX_INPUT_PENDING {
                    return Err(RpcError::Busy(
                        "agent input queue is full; input not accepted".into(),
                    ));
                }
                self.host
                    .registry()
                    .policy
                    .observation_uncertain(self.instance);
                self.input.extend(data);
                let lease = self.active.as_mut().unwrap();
                lease.input_sequence = sequence;
                lease.input_digest = Some(digest);
                Ok(HostResponse::InputAccepted { sequence })
            }
            HostRequest::Resize { key, size } => {
                let size = size.validate()?;
                if let Some(lease) = self.pending.as_mut().filter(|lease| {
                    lease.key == key
                        && lease.connection == connection
                        && lease.commit_size.is_some()
                }) {
                    lease.commit_size = Some(size);
                    return Ok(HostResponse::Ok);
                }
                self.input_lease(key, connection)?;
                self.resize(size)?;
                Ok(HostResponse::Ok)
            }
            HostRequest::ViewColors { key, colors } => {
                // A replacement's colors wait for its snapshot ACK, like its size.
                if let Some(lease) = self.pending.as_mut().filter(|lease| {
                    lease.key == key
                        && lease.connection == connection
                        && lease.commit_size.is_some()
                }) {
                    lease.commit_colors = Some(colors);
                    return Ok(HostResponse::Ok);
                }
                self.input_lease(key, connection)?;
                self.terminal.set_colors(colors);
                Ok(HostResponse::Ok)
            }
            HostRequest::ViewOversized { key, oversized } => {
                self.input_lease(key, connection)?;
                self.terminal.set_view_oversized(oversized);
                Ok(HostResponse::Ok)
            }
            HostRequest::CloseTerminal { epoch, surface, .. } => {
                if epoch != self.host.epoch || !self.shell {
                    return Err(stale_lease());
                }
                // Another window shows a shell it took over under the same tab id: only a
                // view whose relay runs in the closing process, or that is the requester itself,
                // belongs to the tab being closed.
                let requester = {
                    let registry = self.host.registry();
                    registry
                        .peers
                        .get(&connection)
                        .and_then(|peer| peer.identity)
                        .filter(|(pid, birth)| {
                            flowmux_procmon::process_start_time(*pid) == Some(*birth)
                        })
                };
                let Some(requester) = requester else {
                    return Ok(HostResponse::Ok);
                };
                let owners: Vec<_> = {
                    let registry = self.host.registry();
                    self.active
                        .iter()
                        .chain(self.pending.iter())
                        .map(|lease| {
                            let mine = registry.peers.get(&lease.connection).is_some_and(|peer| {
                                peer.identity == Some(requester)
                                    || peer.parent == Some(requester)
                                    || peer.grandparent == Some(requester)
                            });
                            (lease.key, mine)
                        })
                        .collect()
                };
                let mine =
                    |lease: &Lease| owners.iter().any(|(key, mine)| *key == lease.key && *mine);
                let elsewhere = |lease: &Lease| lease.surface != Some(surface) || !mine(lease);
                // Another tab took the shell, or is taking it; an agent in it was asked about.
                if self.root_status.is_some()
                    || self.stopping.is_some()
                    || self.pending.as_ref().is_some_and(elsewhere)
                    || self.active.as_ref().is_some_and(elsewhere)
                    // An unreadable process inventory never closes on uncertainty.
                    || !self.detect_agent(Instant::now())
                    || self.presence.is_some()
                {
                    return Ok(HostResponse::Ok);
                }
                self.close_terminal(Instant::now());
                Ok(HostResponse::Ok)
            }
            HostRequest::Terminate { epoch, mode, .. } => {
                if epoch != self.host.epoch {
                    return Err(stale_lease());
                }
                if mode == TerminateMode::Interrupt {
                    if self.stopping.is_some() {
                        return Err(RpcError::Busy("Agent is already stopping".into()));
                    }
                    if !self.replies.is_empty() || self.input.len() >= MAX_INPUT_PENDING {
                        return Err(RpcError::Busy(
                            "input queue full; interrupt not accepted".into(),
                        ));
                    }
                    self.input.push_back(3);
                    self.host
                        .registry()
                        .policy
                        .observation_uncertain(self.instance);
                } else if self.shell {
                    let kill = mode == TerminateMode::Force;
                    match self.presence.as_ref().and_then(|presence| presence.pid) {
                        // Stopping the agent in a terminal leaves the terminal.
                        Some(pid) if !stop_shell => {
                            let signal = if kill { libc::SIGKILL } else { libc::SIGTERM };
                            // An interactive shell runs the agent as its own job.
                            let (group, shell) = unsafe {
                                (
                                    libc::getpgid(pid as i32),
                                    libc::getpgid(self.pty.child_pid()),
                                )
                            };
                            unsafe {
                                if group > 0 && group != shell {
                                    libc::killpg(group, signal);
                                } else {
                                    libc::kill(pid as i32, signal);
                                }
                            }
                            if !kill {
                                self.agent_stop.get_or_insert(Instant::now() + STOP_GRACE);
                            }
                        }
                        // A shell ignores SIGTERM; it ends the way a closed terminal ends it.
                        _ if self.stopping.is_none() || kill || self.closed_terminal => {
                            // An explicit stop ends everything the terminal started.
                            self.closed_terminal = false;
                            self.observe_processes();
                            let signal = if kill { libc::SIGKILL } else { libc::SIGHUP };
                            self.stopping = Some((signal, Instant::now() + STOP_GRACE));
                            self.signal_owned(signal);
                            let mut registry = self.host.registry();
                            registry
                                .entries
                                .get_mut(&self.instance)
                                .unwrap()
                                .agent
                                .state = ProcessState::Stopping;
                            registry.revision += 1;
                        }
                        _ => {}
                    }
                } else {
                    if mode == TerminateMode::Force {
                        if self
                            .stopping
                            .is_some_and(|(signal, _)| signal == libc::SIGKILL)
                        {
                            return Ok(HostResponse::Ok);
                        }
                        if !self
                            .stopping
                            .is_some_and(|(_, deadline)| Instant::now() >= deadline)
                        {
                            return Err(RpcError::Busy(
                                "Request normal termination and wait for its timeout before forcing".into(),
                            ));
                        }
                    } else if self.stopping.is_some() {
                        return Ok(HostResponse::Ok);
                    }
                    self.observe_processes();
                    let signal = if mode == TerminateMode::Force {
                        libc::SIGKILL
                    } else {
                        libc::SIGTERM
                    };
                    self.stopping = Some((signal, Instant::now() + STOP_GRACE));
                    self.signal_owned(signal);
                    let mut registry = self.host.registry();
                    registry
                        .entries
                        .get_mut(&self.instance)
                        .unwrap()
                        .agent
                        .state = ProcessState::Stopping;
                    registry.revision += 1;
                }
                Ok(HostResponse::Ok)
            }
            _ => Err(RpcError::InvalidArgument(
                "unexpected agent terminal command".into(),
            )),
        }
    }

    fn require_gui_connection(&self) -> Result<()> {
        if self
            .host
            .registry()
            .connections
            .values()
            .any(|role| *role == ClientRole::Gui)
        {
            Ok(())
        } else {
            Err(RpcError::Busy(
                "Cannot reconnect Agent: GUI management connection is not registered".into(),
            ))
        }
    }

    fn input_lease(&self, key: AttachmentKey, connection: u64) -> Result<&Lease> {
        self.active
            .as_ref()
            .filter(|lease| lease.key == key && lease.connection == connection)
            .ok_or_else(stale_lease)
    }

    fn frame(&mut self, key: AttachmentKey, after: u64, offset: usize) -> Result<TerminalFrame> {
        let pending = self.pending.as_ref().is_some_and(|lease| lease.key == key);
        if !pending && !self.active.as_ref().is_some_and(|lease| lease.key == key) {
            return Err(stale_lease());
        }
        let transfer = if offset == 0 {
            let (sequence, snapshot, size, data) = self.terminal.frame(after);
            Some(Transfer {
                _memory: self.memory.clone(),
                sequence,
                snapshot,
                size,
                data,
            })
        } else {
            None
        };
        let lease = if pending {
            self.pending.as_mut().unwrap()
        } else {
            self.active.as_mut().unwrap()
        };
        if let Some(transfer) = transfer {
            lease.transfer = Some(transfer);
        }
        let transfer = lease.transfer.as_ref().ok_or_else(|| {
            RpcError::InvalidArgument("no terminal frame transfer in progress".into())
        })?;
        if offset != 0 && transfer.sequence != after {
            return Err(RpcError::InvalidArgument(
                "terminal frame transfer changed".into(),
            ));
        }
        transfer.chunk(offset)
    }

    fn resize(&mut self, size: TerminalSize) -> Result<()> {
        self.pty
            .resize(size.cols, size.rows, 0, 0)
            .map_err(|_| RpcError::Io("unable to resize agent terminal".into()))?;
        self.terminal.resize(size);
        Ok(())
    }

    fn clear_disconnected(&mut self) {
        let registry = self.host.registry();
        let active_closed = self
            .active
            .as_ref()
            .is_some_and(|lease| !registry.connections.contains_key(&lease.connection));
        let pending_closed = self.pending.as_ref().is_some_and(|lease| {
            !registry.connections.contains_key(&lease.connection)
                || lease.prepared.elapsed() >= ATTACH_TIMEOUT
        });
        drop(registry);
        if pending_closed {
            self.discard_checkpoint(self.pending.as_ref().unwrap().key);
            self.pending = None;
        }
        if active_closed {
            self.discard_checkpoint(self.active.as_ref().unwrap().key);
            self.active = None;
            self.update_view();
        }
    }

    fn discard_checkpoint(&self, key: AttachmentKey) {
        if let Err(error) = flowmux_state::agent_views::discard_prepared(
            &self.host.state_path,
            flowmux_core::AgentViewBinding {
                instance: key.instance,
                epoch: key.epoch,
            },
            (key.lease, key.generation),
            None,
        ) {
            tracing::warn!(%error, "unable to remove expired Agent destination checkpoint");
        }
    }

    fn update_view(&self) {
        let mut registry = self.host.registry();
        let active = self
            .active
            .as_ref()
            .filter(|lease| registry.connections.contains_key(&lease.connection));
        let attachment = active.map(|lease| {
            let identity = registry
                .peers
                .get(&lease.connection)
                .and_then(|peer| peer.identity);
            AgentAttachment {
                key: lease.key,
                relay_pid: identity.map(|(pid, _)| pid),
                relay_start: identity.map(|(_, start)| start),
                ready: lease.ready,
            }
        });
        let entry = registry.entries.get_mut(&self.instance).unwrap();
        entry.agent.view = None;
        entry.agent.attachment = attachment;
        if let Some(lease) = active.filter(|lease| lease.ready) {
            if let Some(surface) = lease.surface {
                entry.agent.view_owner = Some(AgentViewOwner {
                    key: lease.key,
                    surface,
                });
            }
        }
        entry.attachment_connection = active.map(|lease| lease.connection);
        entry.view_report = None;
        registry.revision += 1;
    }

    #[cfg(target_os = "linux")]
    fn observe_processes(&mut self) {
        // The cgroup owns descendants; retain only the root identity on Linux.
        if self.scope.observe().is_err() {
            self.fail("unable to observe Agent execution scope safely");
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn observe_processes(&mut self) {
        // shortcut: children detached before observation need per-instance containment.
        let root = self.pty.child_pid() as u32;
        let mut cache = self.host.process_tree.lock().unwrap();
        if cache
            .as_ref()
            .is_none_or(|(time, _)| time.elapsed() >= Duration::from_millis(200))
        {
            let Ok(tree) = flowmux_procmon::ProcessTree::read() else {
                return;
            };
            *cache = Some((Instant::now(), tree));
        }
        if let Ok(observed) = cache
            .as_ref()
            .unwrap()
            .1
            .tracked_descendants(&self.owned, root)
        {
            for (pid, start) in observed {
                self.owned.entry(pid).or_insert(start);
            }
        }
    }

    fn reap_descendants(&mut self) {
        let root = self.pty.child_pid() as u32;
        self.owned.retain(|&pid, &mut start| {
            if pid == root && self.root_status.is_none() {
                return true;
            }
            if pid == root {
                return false;
            }
            if flowmux_procmon::process_start_time(pid) != Some(start) {
                return false;
            }
            let mut status = 0;
            // Only our adopted children can be reaped; ECHILD is harmless.
            if unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) } == pid as i32 {
                return false;
            }
            #[cfg(target_os = "linux")]
            if std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| {
                    stat.rsplit_once(") ")
                        .map(|(_, fields)| fields.starts_with('Z'))
                })
                .unwrap_or(false)
            {
                return false;
            }
            true
        });
    }

    /// What a closed terminal hangs up: its shell's session, as closing a terminal does. A
    /// process that left the session (a daemon, a detached application) is not ended with it.
    fn hang_up_session(&self) {
        let session = self.pty.child_pid();
        let hang_up = |pid: u32, start: u64| {
            if unsafe { libc::getsid(pid as i32) } == session {
                let _ = signal_process(pid, start, libc::SIGHUP);
            }
        };
        #[cfg(target_os = "linux")]
        let _ = self.scope.for_each_process(|pid, start| {
            hang_up(pid, start);
            Ok(())
        });
        for (&pid, &start) in &self.owned {
            hang_up(pid, start);
        }
    }

    fn signal_owned(&self, signal: i32) {
        if signal == libc::SIGKILL && self.scope.kill().is_err() {
            self.fail("unable to terminate Agent execution scope safely");
        }
        #[cfg(target_os = "linux")]
        if signal != libc::SIGKILL
            && self
                .scope
                .for_each_process(|pid, start| match signal_process(pid, start, signal) {
                    Err(error) if error.raw_os_error() != Some(libc::ESRCH) => Err(error),
                    _ => Ok(()),
                })
                .is_err()
        {
            self.fail("unable to signal Agent execution scope safely");
        }
        for (&pid, &start) in &self.owned {
            if let Err(error) = signal_process(pid, start, signal) {
                if error.raw_os_error() != Some(libc::ESRCH) {
                    self.fail("unable to signal owned agent process safely");
                }
            }
        }
    }

    fn fail(&self, reason: &str) {
        let mut registry = self.host.registry();
        registry.policy.observation_uncertain(self.instance);
        registry
            .entries
            .get_mut(&self.instance)
            .unwrap()
            .agent
            .error = Some(reason.into());
        registry.revision += 1;
    }

    fn validate_hook(
        &mut self,
        instance: AgentInstanceId,
        epoch: Uuid,
        pid: u32,
        process_start: u64,
        session_id: &str,
    ) -> Result<()> {
        if instance != self.instance || epoch != self.host.epoch {
            return Err(RpcError::NotFound(
                "Agent Host epoch or instance changed".into(),
            ));
        }
        // The first accepted provider process owns the native session; a
        // nested run of a provider is a later descendant and cannot replace it.
        let alive = |(pid, start)| flowmux_procmon::process_start_time(pid) == Some(start);
        let root = self.pty.child_pid() as u32;
        let accepted = match self.hook_process.filter(|pinned| alive(*pinned)) {
            Some(pinned) => pinned == (pid, process_start),
            None if pid == root => self.owned.get(&pid) == Some(&process_start),
            None => {
                let registry = self.host.registry();
                let entry = &registry.entries[&instance];
                entry.contains_process(pid)
                    && provider_relaunch_of(pid, root, &entry.agent.provider)
            }
        };
        let rejected = !accepted || !alive((pid, process_start));
        if rejected && self.root_status.is_none() && self.stopping.is_none() {
            let inside = self.host.registry().entries[&instance].contains_process(pid);
            let provider = flowmux_procmon::agent_name_for_pid(pid);
            let pinned = self.hook_process.map(|(pid, _)| pid);
            // One warning per execution makes an unsupported topology visible;
            // nested provider runs are rejected routinely after that.
            if inside && !self.hook_rejection_reported {
                self.hook_rejection_reported = true;
                tracing::warn!(%instance, pid, ?provider, root, ?pinned, "managed hook rejected: process does not own this Agent execution");
            } else {
                tracing::debug!(%instance, pid, ?provider, root, ?pinned, inside, "managed hook rejected");
            }
        }
        if rejected || self.root_status.is_some() || self.stopping.is_some() {
            return Err(RpcError::InvalidArgument(
                "agent process identity changed".into(),
            ));
        }
        if session_id.is_empty() || session_id.len() > 256 {
            return Err(RpcError::InvalidArgument(
                "invalid agent session identity".into(),
            ));
        }
        self.hook_process = Some((pid, process_start));
        Ok(())
    }

    fn project_lifecycle(
        &mut self,
        transition: LifecycleTransition,
        notification: Option<flowmux_ipc::protocol::AgentLifecycleNotification>,
    ) {
        let notification_id = transition.report.as_ref().and_then(|report| {
            self.lifecycle.claim_transition_notification(
                self.instance,
                &report.name,
                report.session_id.as_deref()?,
                &transition,
            )
        });
        if let Some(grace) = transition.settle_codex_after_grace {
            self.settle_codex = Some((Instant::now() + Duration::from_millis(250), grace));
        }
        let completed = transition.completed;
        let completion_message = transition.completion_message;
        if let Some(report) = transition.report {
            let failed = report.activity == Some(flowmux_core::AgentActivity::Idle)
                && report.turn_outcome == Some(flowmux_core::AgentTurnOutcome::Failed);
            if let Some(presence) = &mut self.presence {
                presence.apply_report(report, false);
            } else {
                self.presence = AgentPresence::from_report(report, false);
            }
            let mut registry = self.host.registry();
            registry
                .entries
                .get_mut(&self.instance)
                .unwrap()
                .agent
                .presence = self.presence.clone();
            // Display completion is not proof that all provider work is finished.
            registry.policy.observation_uncertain(self.instance);
            registry.revision += 1;
            if let Some(id) = notification_id {
                let agent = &registry.entries[&self.instance].agent;
                let effect = notification.unwrap_or_else(|| {
                    flowmux_ipc::protocol::AgentLifecycleNotification {
                        title: format!(
                            "{} {}",
                            shown_provider(agent),
                            if failed {
                                "failed"
                            } else if completed {
                                "ready"
                            } else {
                                "needs input"
                            }
                        ),
                        body: completion_message
                            .or_else(|| {
                                self.presence
                                    .as_ref()
                                    .and_then(|p| p.status_text().map(str::to_owned))
                            })
                            .unwrap_or_else(|| {
                                if failed {
                                    "Response failed"
                                } else if completed {
                                    "task complete"
                                } else {
                                    "Waiting for input"
                                }
                                .into()
                            }),
                        level: if failed {
                            flowmux_core::NotificationLevel::Error
                        } else if completed {
                            flowmux_core::NotificationLevel::TurnCompleted
                        } else {
                            flowmux_core::NotificationLevel::NeedsInput
                        },
                    }
                });
                let notification = ManagedNotification {
                    instance: self.instance,
                    epoch: agent.epoch,
                    provider: shown_provider(agent),
                    label: agent.label.clone(),
                    notification: flowmux_core::Notification {
                        id,
                        level: effect.level,
                        title: effect.title,
                        body: effect.body,
                        source_pane: None,
                        created_at: chrono::Utc::now(),
                        read: false,
                    },
                };
                registry.push_notification(notification);
            }
        }
    }

    fn settle_lifecycle(&mut self) {
        if self.root_status.is_some() || self.stopping.is_some() || self.lifecycle_overflowed {
            self.settle_codex = None;
            return;
        }
        if let Some(presence) = self
            .presence
            .as_ref()
            .filter(|presence| self.lifecycle.has_provider_turn(self.instance, presence))
        {
            let (screen, title) = self.terminal.status_signals();
            if let Some((seq, event)) = self.lifecycle.provider_screen_settlement(
                self.instance,
                presence,
                &screen,
                title.as_deref(),
            ) {
                if let Some(transition) = self.lifecycle.reduce(
                    self.instance,
                    &presence.name,
                    presence.pid,
                    seq,
                    presence.session_id.as_deref().unwrap(),
                    event,
                    Some(presence),
                ) {
                    self.project_lifecycle(transition, None);
                }
            }
        }
        if !self
            .settle_codex
            .as_ref()
            .is_some_and(|(deadline, _)| Instant::now() >= *deadline)
        {
            return;
        }
        let (_, grace) = self.settle_codex.take().unwrap();
        let Some(presence) = self.presence.as_ref() else {
            return;
        };
        let Some(session) = presence.session_id.as_deref() else {
            return;
        };
        if let Some(transition) = self.lifecycle.settle_codex(
            self.instance,
            presence.pid,
            grace.stop_seq,
            session,
            &grace.turn_id,
            Some(presence),
        ) {
            self.project_lifecycle(transition, None);
        }
    }

    fn finished(&mut self) {
        for lease in self.active.iter().chain(self.pending.iter()) {
            self.discard_checkpoint(lease.key);
        }
        let (sequence, snapshot, size, data) = self.terminal.frame(0);
        let final_frame = self.active.as_mut().map(|lease| {
            (
                lease.key,
                Transfer {
                    _memory: self.memory.clone(),
                    sequence,
                    snapshot,
                    size,
                    data,
                },
                lease.transfer.take(),
            )
        });
        let mut registry = self.host.registry();
        registry.policy.remove_reaped(self.instance);
        let connection = self
            .active
            .as_ref()
            .map(|lease| lease.connection)
            .filter(|connection| registry.connections.contains_key(connection));
        let entry = registry.entries.get_mut(&self.instance).unwrap();
        // A closed terminal is not an ended agent to list.
        entry.dismissed |= self.shell;
        entry.agent.state = ProcessState::Exited;
        entry.agent.presence = None;
        entry.agent.exit_status = self.root_status;
        entry.agent.view = None;
        entry.agent.attachment = None;
        entry.attachment_connection = connection;
        entry.view_report = None;
        entry.commands = None;
        entry.final_frame = connection.and(final_frame);
        registry.revision += 1;
    }
}

/// A terminal's shell is named after the agent running in it.
fn shown_provider(agent: &AgentInstance) -> String {
    agent
        .presence
        .as_ref()
        .filter(|_| agent.shell)
        .map_or_else(|| agent.provider.clone(), |presence| presence.name.clone())
}

fn view_busy() -> RpcError {
    RpcError::Busy("Agent view operation in progress; request not started".into())
}

fn stale_lease() -> RpcError {
    RpcError::InvalidArgument(
        "terminal attachment is stale or belongs to another connection".into(),
    )
}

fn signal_process(pid: u32, start: u64, signal: i32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // Open first, then verify identity: reuse between verification and
        // signaling can only affect this pinned process, never a replacement.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        if flowmux_procmon::process_start_time(pid) != Some(start) {
            return Ok(());
        }
        if unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // shortcut: macOS has no pidfd; verify containment before enabling managed launch there.
        if flowmux_procmon::process_start_time(pid) == Some(start)
            && unsafe { libc::kill(pid as i32, signal) } < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn read_fd(fd: i32, data: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { libc::read(fd, data.as_mut_ptr().cast(), data.len()) };
    if n >= 0 {
        Ok(n as usize)
    } else {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EIO) {
            Ok(0)
        } else {
            Err(error)
        }
    }
}

fn write_fd(fd: i32, data: &[u8]) -> io::Result<usize> {
    let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
    if n >= 0 {
        Ok(n as usize)
    } else {
        Err(io::Error::last_os_error())
    }
}

pub async fn run(socket: &Path, idle_timeout: Duration) -> anyhow::Result<()> {
    // A launchd job starts with 256: fewer than the PTYs and connections of a full Host.
    flowmux_terminal::pty::raise_open_file_limit(4096);
    let host = AgentHost::new(
        socket.to_owned(),
        idle_timeout,
        flowmux_state::default_path()?,
    );
    let monitor = tokio::spawn(host.clone().monitor());
    #[cfg(target_os = "linux")]
    let reaper = {
        let host = host.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(250));
            loop {
                tick.tick().await;
                host.reap_adopted_children();
            }
        })
    };
    let result = flowmux_ipc::server::run_until(
        socket,
        Arc::new(HostHandler(host.clone())),
        host.shutdown.notified(),
    )
    .await;
    monitor.abort();
    let _ = monitor.await;
    #[cfg(target_os = "linux")]
    {
        reaper.abort();
        let _ = reaper.await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{sleep, timeout};

    #[cfg(target_os = "linux")]
    #[test]
    fn pinned_signal_rejects_a_mismatched_process_birth_identity() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = flowmux_procmon::process_start_time(pid).unwrap();
        signal_process(pid, start.wrapping_add(1), libc::SIGTERM).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        signal_process(pid, start, libc::SIGTERM).unwrap();
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        host: Arc<AgentHost>,
        server: tokio::task::JoinHandle<anyhow::Result<()>>,
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scope_inventory_visits_nested_siblings_and_preserves_uncertainty_on_errors() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::write(root.path().join("cgroup.events"), "populated 1\n").unwrap();
        std::fs::write(root.path().join("cgroup.procs"), "").unwrap();
        let pid = std::process::id();
        let birth = flowmux_procmon::process_start_time(pid).unwrap();
        for index in 0..64 {
            let directory = root.path().join(format!("{index}-{}", "x".repeat(200)));
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("cgroup.procs"), "").unwrap();
            let child = directory.join("child");
            std::fs::create_dir(&child).unwrap();
            std::fs::write(child.join("cgroup.procs"), format!("{pid}\n")).unwrap();
        }
        std::fs::create_dir(root.path().join("collected")).unwrap();
        std::os::unix::fs::symlink(root.path(), root.path().join("symlink")).unwrap();
        let mut scope = ExecutionScope {
            scope: crate::process_scope::PaneScope {
                unit: "test-inventory.scope".into(),
                cgroup_dir: root.path().into(),
            },
            populated: true,
            released: false,
        };
        scope.observe().unwrap();
        let mut visits = 0;
        scope
            .for_each_process(|observed, start| {
                assert_eq!((observed, start), (pid, birth));
                visits += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(visits, 64, "every nested sibling must be visited");
        assert!(!scope.is_empty());
        std::fs::write(root.path().join("cgroup.procs"), "invalid-pid\n").unwrap();
        assert_eq!(
            scope.for_each_process(|_, _| Ok(())).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::write(root.path().join("cgroup.events"), "invalid\n").unwrap();
        scope.populated = false;
        assert_eq!(
            scope.observe().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(
            !scope.is_empty(),
            "failed observation must not report an empty scope"
        );
        std::fs::remove_file(root.path().join("cgroup.events")).unwrap();
        scope.observe().unwrap();
        assert!(scope.is_empty());
    }

    impl Fixture {
        async fn new() -> Self {
            let directory = tempfile::tempdir_in("/tmp").unwrap();
            let socket = directory.path().join("host.sock");
            let host = AgentHost::new(
                socket.clone(),
                Duration::from_secs(1800),
                directory.path().join("state.json"),
            );
            let handler = Arc::new(HostHandler(host.clone()));
            let task_host = host.clone();
            let server = tokio::spawn(async move {
                flowmux_ipc::server::run_until(&socket, handler, task_host.shutdown.notified())
                    .await
            });
            let fixture = Self {
                _directory: directory,
                host,
                server,
            };
            let _ = fixture.client(ClientRole::Observer).await;
            fixture
        }

        async fn client(&self, role: ClientRole) -> HostClient {
            timeout(Duration::from_secs(3), async {
                loop {
                    if let Ok(client) = HostClient::connect(&self.host.socket, role).await {
                        return client;
                    }
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap()
        }

        fn launch(&self, script: &str) -> LaunchAgent {
            LaunchAgent {
                request_id: LaunchAgent::new_request_id(),
                provider: "fixture".into(),
                label: "isolated test agent".into(),
                argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
                cwd: self._directory.path().into(),
                env: vec![("TERM".into(), "xterm-256color".into())],
                size: TerminalSize { rows: 8, cols: 80 },
                fork_source: None,
                colors: None,
                shell: false,
                umask: None,
            }
        }

        async fn launch_agent(&self, gui: &HostClient, script: &str) -> AgentInstance {
            let HostResponse::Launched { agent } = gui
                .call(HostRequest::Launch {
                    launch: self.launch(script),
                })
                .await
                .unwrap()
            else {
                panic!("expected launch")
            };
            assert_eq!(
                agent.state,
                ProcessState::Running,
                "launch receipt: {agent:?}"
            );
            *agent
        }

        async fn prepare_gui_view(&self, key: AttachmentKey, surface: flowmux_core::SurfaceId) {
            let store = crate::StateStore::new_lazy_ephemeral(flowmux_state::State::default());
            let workspace = store
                .create_workspace(None, self._directory.path().into())
                .await;
            let pane = store.get_workspace(workspace).await.unwrap().surfaces[0]
                .root_pane
                .first_leaf_id()
                .unwrap();
            let binding = flowmux_core::AgentViewBinding {
                instance: key.instance,
                epoch: key.epoch,
            };
            let (_, _, created, _) = store
                .ensure_agent_view(
                    pane,
                    binding,
                    "Fixture".into(),
                    self._directory.path().into(),
                )
                .await
                .unwrap();
            let mut state = store.snapshot().await;
            let flowmux_core::Pane::Leaf {
                content: flowmux_core::PaneContent::Tabs { active, surfaces },
                ..
            } = &mut state.workspaces[0].surfaces[0].root_pane
            else {
                panic!("fixture tabs")
            };
            surfaces
                .iter_mut()
                .find(|tab| tab.id == created)
                .unwrap()
                .id = surface;
            *active = surface;
            flowmux_state::agent_views::prepare(
                &self.host.state_path,
                binding,
                surface,
                (key.lease, key.generation),
                flowmux_state::WindowOwner::current(),
                state,
            )
            .unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
            for entry in self.host.registry().entries.values() {
                if let (Some(pid), Some(start)) = (entry.agent.pid, entry.agent.process_start) {
                    if flowmux_procmon::process_start_time(pid) == Some(start) {
                        unsafe {
                            libc::kill(-(pid as i32), libc::SIGKILL);
                        }
                    }
                }
            }
        }
    }

    fn lifecycle_event(
        agent: &AgentInstance,
        seq: u64,
        event: flowmux_ipc::protocol::AgentLifecycleEvent,
    ) -> HostRequest {
        HostRequest::Lifecycle {
            instance: agent.instance,
            epoch: agent.epoch,
            pid: agent.pid.unwrap(),
            process_start: agent.process_start.unwrap(),
            session_id: "same-native-session".into(),
            seq,
            event,
            notification: None,
        }
    }

    #[tokio::test]
    async fn large_lifecycle_text_keeps_retained_registry_bounded() {
        let fixture = Fixture::new().await;
        let relay = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        let hook = fixture.client(ClientRole::Hook).await;
        let request = lifecycle_event(
            &agent,
            1,
            flowmux_ipc::protocol::AgentLifecycleEvent::TurnFinished {
                outcome: flowmux_core::AgentTurnOutcome::Completed,
                message: Some("메시지".repeat(4000)),
                status_text: "상태".repeat(4000),
            },
        );
        assert!(matches!(
            hook.call(request).await.unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
        relay
            .call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode: TerminateMode::Terminate,
            })
            .await
            .unwrap();
        timeout(Duration::from_secs(5), async {
            loop {
                if fixture.host.registry().entries[&agent.instance].agent.state
                    == ProcessState::Exited
                {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let template = fixture.host.registry().entries[&agent.instance]
            .agent
            .clone();
        assert!(
            template.presence.is_none(),
            "ended executions must release hook display state"
        );
        {
            let mut registry = fixture.host.registry();
            for created in 1..MAX_ENDED_INSTANCES {
                let mut agent = template.clone();
                agent.instance = AgentInstanceId::new();
                agent.state = ProcessState::Exited;
                agent.pid = None;
                agent.process_start = None;
                registry.entries.insert(
                    agent.instance,
                    Entry {
                        created: created as u64,
                        dismissed: false,
                        attachment_gate: Arc::new(tokio::sync::RwLock::new(())),
                        agent,
                        commands: None,
                        output: None,
                        final_frame: None,
                        attachment_connection: None,
                        view_report: None,
                        #[cfg(target_os = "linux")]
                        cgroup_dir: None,
                    },
                );
            }
        }
        for _ in 0..MEMORY_EXECUTIONS {
            let agent = fixture.launch_agent(&relay, "sleep 30").await;
            assert!(matches!(
                hook.call(lifecycle_event(
                    &agent,
                    1,
                    flowmux_ipc::protocol::AgentLifecycleEvent::TurnFinished {
                        outcome: flowmux_core::AgentTurnOutcome::Completed,
                        message: Some("메시지".repeat(4000)),
                        status_text: "상태".repeat(4000),
                    },
                ))
                .await
                .unwrap(),
                HostResponse::LifecycleReceipt { applied: true }
            ));
        }
        let response = relay.call(HostRequest::List).await.unwrap();
        let bytes = serde_json::to_vec(&response).unwrap().len();
        eprintln!("RETAINED_REGISTRY_BYTES={bytes}");
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let wire = |id, request| {
            format!(
                "{}\n",
                serde_json::to_string(&flowmux_ipc::protocol::Envelope {
                    id,
                    payload: flowmux_ipc::protocol::Payload::Request(Request::AgentHost {
                        request
                    }),
                })
                .unwrap()
            )
        };
        let mut slow_readers = Vec::new();
        for _ in 0..60 {
            let stream = tokio::net::UnixStream::connect(&fixture.host.socket)
                .await
                .unwrap();
            let mut reader = BufReader::new(stream);
            reader
                .get_mut()
                .write_all(
                    wire(
                        1,
                        HostRequest::Hello {
                            version: flowmux_ipc::agent_host::PROTOCOL_VERSION,
                            role: ClientRole::Observer,
                        },
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            assert!(reader.read_line(&mut String::new()).await.unwrap() > 0);
            reader
                .get_mut()
                .write_all(wire(2, HostRequest::List).as_bytes())
                .await
                .unwrap();
            slow_readers.push(reader);
        }
        sleep(Duration::from_millis(100)).await;
        #[cfg(target_os = "linux")]
        {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            eprintln!(
                "{}",
                status
                    .lines()
                    .find(|line| line.starts_with("VmHWM:"))
                    .unwrap()
            );
        }
        assert!(
            bytes < 1024 * 1024,
            "retained status text exceeds query headroom: {bytes}"
        );
        let HostResponse::List { agents, .. } = response else {
            panic!()
        };
        assert_eq!(agents.len(), MAX_ENDED_INSTANCES + MEMORY_EXECUTIONS);
        assert_eq!(
            agents
                .iter()
                .filter(|agent| agent.state == ProcessState::Running)
                .count(),
            MEMORY_EXECUTIONS
        );
        assert!(agents
            .iter()
            .filter(|agent| agent.state == ProcessState::Exited)
            .all(|agent| agent.presence.is_none()));
        assert!(agents
            .iter()
            .filter(|agent| agent.state == ProcessState::Running)
            .all(|agent| {
                let presence = agent.presence.as_ref().unwrap();
                presence.turn_outcome == Some(flowmux_core::AgentTurnOutcome::Completed)
                    && presence.custom_status.as_ref().unwrap().len() == 24_000
                    && presence.message.as_ref().unwrap().len() == 36_000
            }));
    }

    #[tokio::test]
    async fn explicit_notifications_require_execution_ancestry_without_changing_lifecycle() {
        let fixture = Fixture::new().await;
        let relay = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        let observer = fixture.client(ClientRole::Observer).await;
        let notify = |epoch| HostRequest::Notify {
            instance: agent.instance,
            epoch,
            notification: flowmux_ipc::protocol::AgentLifecycleNotification {
                title: "explicit".into(),
                body: "completed a build, not the agent turn".into(),
                level: flowmux_core::NotificationLevel::TurnCompleted,
            },
        };
        assert!(observer
            .call(notify(agent.epoch))
            .await
            .unwrap_err()
            .to_string()
            .contains("does not belong"));
        let caller = connection_id(&observer, ClientRole::Observer).await;
        fixture
            .host
            .registry()
            .peers
            .get_mut(&caller)
            .unwrap()
            .identity = agent.pid.zip(agent.process_start);
        assert!(observer.call(notify(Uuid::new_v4())).await.is_err());
        let hook = fixture.client(ClientRole::Hook).await;
        let hook_id = connection_id(&hook, ClientRole::Hook).await;
        fixture
            .host
            .registry()
            .peers
            .get_mut(&hook_id)
            .unwrap()
            .identity = agent.pid.zip(agent.process_start);
        assert!(hook.call(notify(agent.epoch)).await.is_err());
        assert!(matches!(
            observer.call(notify(agent.epoch)).await.unwrap(),
            HostResponse::Ok
        ));
        let HostResponse::List {
            agents,
            notifications,
            ..
        } = observer.call(HostRequest::List).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].instance, agent.instance);
        assert_eq!(notifications[0].notification.title, "explicit");
        assert_eq!(
            notifications[0].notification.level,
            flowmux_core::NotificationLevel::TurnCompleted
        );
        assert!(notifications[0].notification.source_pane.is_none());
        assert!(agents[0].view.is_none());
        assert!(
            agents[0].presence.is_none(),
            "explicit completion text is not lifecycle evidence"
        );
        assert_eq!(agents[0].state, ProcessState::Running);
        fixture
            .host
            .registry()
            .peers
            .get_mut(&caller)
            .unwrap()
            .identity
            .as_mut()
            .unwrap()
            .1 += 1;
        assert!(observer.call(notify(agent.epoch)).await.is_err());
    }

    #[tokio::test]
    async fn headless_notifications_are_causal_bounded_and_shared_by_registered_guis() {
        use flowmux_core::AgentWaitReason;
        use flowmux_ipc::protocol::AgentLifecycleEvent as Event;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let mut launch = fixture.launch("sleep 30");
        launch.provider = "claude".into();
        let HostResponse::Launched { agent } =
            launcher.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!()
        };
        drop(launcher);
        let hook = fixture.client(ClientRole::Hook).await;
        hook.call(lifecycle_event(
            &agent,
            1,
            Event::TurnStarted {
                turn_id: Some("root".into()),
                status_text: "Working".into(),
            },
        ))
        .await
        .unwrap();
        let wait = || Event::WaitStarted {
            item_id: "question".into(),
            reason: AgentWaitReason::Question,
            message: Some("Which branch?".into()),
            status_text: "Waiting for input".into(),
        };
        hook.call(lifecycle_event(&agent, 2, wait())).await.unwrap();
        let observer = fixture.client(ClientRole::Observer).await;
        let HostResponse::List { notifications, .. } =
            observer.call(HostRequest::List).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(notifications.len(), 1);
        let id = notifications[0].notification.id;
        assert_eq!(notifications[0].instance, agent.instance);
        assert!(notifications[0].notification.source_pane.is_none());
        let update = |action| HostRequest::UpdateNotifications {
            epoch: agent.epoch,
            ids: vec![id],
            action,
        };
        assert!(
            observer
                .call(update(NotificationAction::Read))
                .await
                .is_err(),
            "an observer alone must not impersonate a GUI"
        );
        assert!(hook.call(update(NotificationAction::Read)).await.is_err());
        let gui = fixture.client(ClientRole::Gui).await;
        let second = fixture.client(ClientRole::Gui).await;
        assert!(matches!(
            gui.call(HostRequest::ClaimNotification {
                epoch: agent.epoch,
                id
            })
            .await
            .unwrap(),
            HostResponse::NotificationClaimed { claimed: true }
        ));
        assert!(matches!(
            second
                .call(HostRequest::ClaimNotification {
                    epoch: agent.epoch,
                    id
                })
                .await
                .unwrap(),
            HostResponse::NotificationClaimed { claimed: false }
        ));
        observer
            .call(update(NotificationAction::Read))
            .await
            .unwrap();
        hook.call(lifecycle_event(&agent, 3, wait())).await.unwrap();
        let HostResponse::List { notifications, .. } =
            second.call(HostRequest::List).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].notification.read);
        observer
            .call(update(NotificationAction::Dismiss))
            .await
            .unwrap();
        hook.call(lifecycle_event(&agent, 4, wait())).await.unwrap();
        let HostResponse::List { notifications, .. } = gui.call(HostRequest::List).await.unwrap()
        else {
            panic!()
        };
        assert!(
            notifications.is_empty(),
            "a repeat must not resurrect dismissed effects"
        );
        hook.call(lifecycle_event(
            &agent,
            5,
            Event::WaitResolved {
                item_id: "question".into(),
            },
        ))
        .await
        .unwrap();
        hook.call(lifecycle_event(
            &agent,
            6,
            Event::TurnStopped {
                message: Some("finished".into()),
                status_text: "Ready".into(),
            },
        ))
        .await
        .unwrap();
        let HostResponse::List { notifications, .. } = gui.call(HostRequest::List).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(notifications.len(), 1);
        assert_eq!(
            notifications[0].notification.level,
            flowmux_core::NotificationLevel::TurnCompleted
        );
        let mut registry = fixture.host.registry();
        for _ in 0..100 {
            let mut n = notifications[0].clone();
            n.notification.id = flowmux_core::NotificationId::new();
            n.notification.body = "\u{1}".repeat(64 * 1024);
            registry.push_notification(n);
        }
        assert!(registry.notifications.len() <= MAX_NOTIFICATIONS);
        let bytes: usize = registry
            .notifications
            .iter()
            .map(|(n, _)| serde_json::to_vec(n).unwrap().len())
            .sum();
        assert!(bytes <= MAX_NOTIFICATION_LOG_BYTES);
    }

    #[tokio::test]
    async fn failed_turns_notify_once_without_a_gui_and_reset_for_new_work() {
        use flowmux_core::{AgentTurnOutcome, NotificationLevel};
        use flowmux_ipc::protocol::AgentLifecycleEvent as Event;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let mut launch = fixture.launch("sleep 30");
        launch.provider = "antigravity".into();
        let HostResponse::Launched { agent } =
            launcher.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!()
        };
        drop(launcher);
        let hook = fixture.client(ClientRole::Hook).await;
        let observer = fixture.client(ClientRole::Observer).await;
        let mut seq = 0;
        let mut ids = Vec::new();
        for turn in ["first", "second"] {
            seq += 1;
            hook.call(lifecycle_event(
                &agent,
                seq,
                Event::TurnStarted {
                    turn_id: Some(turn.into()),
                    status_text: "Working".into(),
                },
            ))
            .await
            .unwrap();
            for _ in 0..2 {
                seq += 1;
                hook.call(lifecycle_event(
                    &agent,
                    seq,
                    Event::TurnFinished {
                        outcome: AgentTurnOutcome::Failed,
                        message: Some("Fixture unauthorized".into()),
                        status_text: "Response failed".into(),
                    },
                ))
                .await
                .unwrap();
                let HostResponse::List { notifications, .. } =
                    observer.call(HostRequest::List).await.unwrap()
                else {
                    panic!()
                };
                assert_eq!(notifications.len(), ids.len() + 1);
                let notice = &notifications.last().unwrap().notification;
                assert_eq!(notice.level, NotificationLevel::Error);
                assert_eq!(notice.title, "antigravity failed");
                assert_eq!(notice.body, "Fixture unauthorized");
                assert!(notice.source_pane.is_none());
            }
            let HostResponse::List { notifications, .. } =
                observer.call(HostRequest::List).await.unwrap()
            else {
                panic!()
            };
            let id = notifications.last().unwrap().notification.id;
            assert!(!ids.contains(&id));
            ids.push(id);
        }
    }

    #[tokio::test]
    async fn stop_all_needs_no_handshake_and_stops_every_execution() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agents = [
            fixture
                .launch_agent(&gui, "while :; do sleep 1; done")
                .await,
            fixture
                .launch_agent(&gui, "while :; do sleep 1; done")
                .await,
        ];
        // No Hello: this is how a Flowmux of another protocol version reaches the Host.
        HostClient::stop_all(&fixture.host.socket, false)
            .await
            .unwrap();
        timeout(Duration::from_secs(8), async {
            loop {
                let ended = {
                    let registry = fixture.host.registry();
                    agents.iter().all(|agent| {
                        registry.entries[&agent.instance].agent.state == ProcessState::Exited
                    })
                };
                if ended {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn explicit_stop_checks_epoch_and_waits_for_user_force_after_grace() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agent = fixture.launch_agent(&gui,
            "trap '' TERM; stty raw -echo; printf READY; byte=$(dd bs=1 count=1 2>/dev/null | od -An -tu1 | tr -d '[:space:]'); printf 'INTERRUPT:%s:END' \"$byte\"; while :; do sleep 1; done").await;
        // The unrelated execution must not expire while the stop/grace checks run.
        let other = fixture
            .launch_agent(&gui, "while IFS= read -r line; do :; done")
            .await;
        let relay = fixture.client(ClientRole::Relay).await;
        let key = attach(&relay, &agent).await;
        wait_text(&relay, key, "READY").await;
        assert!(gui
            .call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: Uuid::new_v4(),
                mode: TerminateMode::Terminate,
            })
            .await
            .is_err());
        assert!(gui
            .call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode: TerminateMode::Force,
            })
            .await
            .is_err());
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );
        gui.call(HostRequest::Terminate {
            instance: agent.instance,
            epoch: agent.epoch,
            mode: TerminateMode::Interrupt,
        })
        .await
        .unwrap();
        wait_text(&relay, key, "INTERRUPT:3:END").await;
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );
        for _ in 0..2 {
            gui.call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode: TerminateMode::Terminate,
            })
            .await
            .unwrap();
        }
        assert!(gui
            .call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode: TerminateMode::Force,
            })
            .await
            .is_err());
        assert!(gui
            .call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode: TerminateMode::Interrupt,
            })
            .await
            .is_err());
        timeout(Duration::from_secs(8), async {
            loop {
                if fixture.host.registry().entries[&agent.instance]
                    .agent
                    .force_terminate_allowed
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Stopping
        );
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
        gui.call(HostRequest::Terminate {
            instance: agent.instance,
            epoch: agent.epoch,
            mode: TerminateMode::Force,
        })
        .await
        .unwrap();
        timeout(Duration::from_secs(3), async {
            loop {
                if fixture.host.registry().entries[&agent.instance].agent.state
                    == ProcessState::Exited
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(!flowmux_procmon::pid_alive(agent.pid.unwrap()));
        assert_eq!(
            fixture.host.registry().entries[&other.instance].agent.state,
            ProcessState::Running
        );
        assert_eq!(
            flowmux_procmon::process_start_time(other.pid.unwrap()),
            other.process_start
        );
    }

    #[tokio::test]
    async fn retirement_waits_for_gui_to_read_final_registry_but_not_for_observers() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let observer = fixture.client(ClientRole::Observer).await;
        let agent = fixture.launch_agent(&gui, "exit 0").await;
        let host = fixture.host.clone();
        let monitor = tokio::spawn(async move { host.monitor().await });
        timeout(Duration::from_secs(3), async {
            loop {
                if fixture.host.registry().entries[&agent.instance]
                    .commands
                    .is_none()
                {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let HostResponse::List { agents, .. } = observer.call(HostRequest::List).await.unwrap()
        else {
            panic!("expected final registry");
        };
        assert_eq!(agents[0].state, ProcessState::Exited);
        sleep(Duration::from_millis(350)).await;
        assert!(
            !monitor.is_finished(),
            "observer reads cannot acknowledge a GUI's final state"
        );
        let HostResponse::List { agents, .. } = gui.call(HostRequest::List).await.unwrap() else {
            panic!("expected final registry");
        };
        assert_eq!(agents[0].state, ProcessState::Exited);
        timeout(Duration::from_secs(1), monitor)
            .await
            .unwrap()
            .unwrap();
    }

    /// A chat does not resume a session a terminal agent runs.
    #[tokio::test]
    async fn a_chat_does_not_resume_a_session_a_terminal_runs() {
        use flowmux_core::AgentActivity;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let terminal = fixture.launch_agent(&launcher, "sleep 30").await;
        let mut presence = AgentPresence::new("fixture", AgentActivity::Idle, None);
        presence.session_id = Some("4c0a7d2e-3f7b-4a59-9d55-2b7f7f1f0b11".into());
        fixture
            .host
            .registry()
            .entries
            .get_mut(&terminal.instance)
            .unwrap()
            .agent
            .presence = Some(presence);
        let attach = super::super::chat::Request::Attach {
            id: flowmux_core::SurfaceId::new(),
            launch: Some(super::super::chat::Launch {
                provider: crate::chat_runtime::Provider::Claude,
                program: "/bin/cat".into(),
                cwd: "/".into(),
                environment: Vec::new(),
                native_id: Some("4c0a7d2e-3f7b-4a59-9d55-2b7f7f1f0b11".into()),
                fork_from: None,
                fork_at: None,
            }),
        };
        let error = launcher
            .call(HostRequest::Chat {
                request: serde_json::to_value(attach).unwrap(),
            })
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("runs in a terminal"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn a_pending_chat_launch_prevents_empty_host_retirement() {
        let fixture = Fixture::new().await;
        let host = &fixture.host;
        host.registry().launched = true;
        let admission = host.admit_chat().unwrap();
        let monitor = tokio::spawn(host.clone().monitor());
        sleep(Duration::from_millis(400)).await;
        assert!(!host.registry().stopping);
        drop(admission);
        tokio::time::timeout(Duration::from_secs(2), monitor)
            .await
            .unwrap()
            .unwrap();
        assert!(host.admit_chat().is_err());
    }

    #[tokio::test]
    async fn fork_admission_checks_current_source_but_preserves_accepted_request_replay() {
        use flowmux_core::{AgentActivity, AgentStatus};
        use flowmux_ipc::agent_host::ForkSource;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let source = fixture.launch_agent(&launcher, "sleep 30").await;
        let mut presence = AgentPresence::new("fixture", AgentActivity::Idle, None);
        presence.session_id = Some("parent".into());
        fixture
            .host
            .registry()
            .entries
            .get_mut(&source.instance)
            .unwrap()
            .agent
            .presence = Some(presence);
        let mut launch = fixture.launch("sleep 30");
        launch.fork_source = Some(ForkSource {
            instance: source.instance,
            epoch: source.epoch,
            session_id: "parent".into(),
        });
        for variant in 0..4 {
            let mut invalid = launch.clone();
            let guard = invalid.fork_source.as_mut().unwrap();
            match variant {
                0 => guard.epoch = Uuid::new_v4(),
                1 => guard.instance = AgentInstanceId::new(),
                2 => guard.session_id = "different".into(),
                _ => invalid.provider = "other".into(),
            }
            assert!(launcher
                .call(HostRequest::Launch { launch: invalid })
                .await
                .is_err());
            assert_eq!(fixture.host.registry().entries.len(), 1);
        }
        for status in [
            AgentStatus::Working,
            AgentStatus::Blocked,
            AgentStatus::Unknown,
        ] {
            fixture
                .host
                .registry()
                .entries
                .get_mut(&source.instance)
                .unwrap()
                .agent
                .presence
                .as_mut()
                .unwrap()
                .status = status;
            assert!(launcher
                .call(HostRequest::Launch {
                    launch: launch.clone()
                })
                .await
                .is_err());
            assert_eq!(fixture.host.registry().entries.len(), 1);
        }
        fixture
            .host
            .registry()
            .entries
            .get_mut(&source.instance)
            .unwrap()
            .agent
            .presence
            .as_mut()
            .unwrap()
            .status = AgentStatus::Idle;
        let HostResponse::Launched { agent } = launcher
            .call(HostRequest::Launch {
                launch: launch.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected launch");
        };
        fixture
            .host
            .registry()
            .entries
            .get_mut(&source.instance)
            .unwrap()
            .agent
            .presence = None;
        let HostResponse::Launched { agent: replay } = launcher
            .call(HostRequest::Launch {
                launch: launch.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected replay");
        };
        assert_eq!(agent.instance, replay.instance);
        assert_eq!(fixture.host.registry().entries.len(), 2);
        launch.request_id = LaunchAgent::new_request_id();
        assert!(launcher.call(HostRequest::Launch { launch }).await.is_err());
        assert_eq!(fixture.host.registry().entries.len(), 2);
    }

    #[tokio::test]
    async fn native_session_replacement_and_end_reject_stale_events_without_stopping_root() {
        use flowmux_core::{AgentStatus, AgentWaitReason};
        use flowmux_ipc::protocol::AgentLifecycleEvent as Event;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&launcher, "sleep 30").await;
        let hook = fixture.client(ClientRole::Hook).await;
        let session = |name: &str, seq, event| HostRequest::NativeSession {
            instance: agent.instance,
            epoch: agent.epoch,
            pid: agent.pid.unwrap(),
            process_start: agent.process_start.unwrap(),
            session_id: name.into(),
            seq,
            event,
        };
        let started = || NativeSessionEvent::Started {
            status: AgentStatus::Idle,
        };
        assert!(matches!(
            hook.call(session("same-native-session", 1, started()))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
        hook.call(lifecycle_event(
            &agent,
            2,
            Event::WaitStarted {
                item_id: "question".into(),
                reason: AgentWaitReason::Question,
                message: None,
                status_text: "Waiting for input".into(),
            },
        ))
        .await
        .unwrap();
        assert!(matches!(
            hook.call(session("same-native-session", 3, started()))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .presence
                .as_ref()
                .unwrap()
                .pending_waits
                .len(),
            1
        );
        // Invalid boundaries must not erase the current wait ledger.
        let mut invalid = session("replacement", 4, started());
        if let HostRequest::NativeSession { process_start, .. } = &mut invalid {
            *process_start += 1;
        }
        assert!(hook.call(invalid).await.is_err());
        assert!(matches!(
            hook.call(session("replacement", 1, started()))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        assert!(matches!(
            hook.call(session("replacement", 4, started()))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
        assert!(matches!(
            hook.call(lifecycle_event(
                &agent,
                5,
                Event::TurnStopped {
                    message: None,
                    status_text: "Completed".into(),
                }
            ))
            .await
            .unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        assert!(matches!(
            hook.call(session("same-native-session", 6, NativeSessionEvent::Ended))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        assert!(matches!(
            hook.call(session("replacement", 7, NativeSessionEvent::Ended))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
        let mut late = lifecycle_event(
            &agent,
            8,
            Event::ProgressObserved {
                status_text: "Working".into(),
            },
        );
        if let HostRequest::Lifecycle { session_id, .. } = &mut late {
            *session_id = "replacement".into();
        }
        assert!(matches!(
            hook.call(late).await.unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        let mut unstarted = lifecycle_event(
            &agent,
            9,
            Event::ProgressObserved {
                status_text: "Working".into(),
            },
        );
        if let HostRequest::Lifecycle { session_id, .. } = &mut unstarted {
            *session_id = "session-without-a-start".into();
        }
        assert!(matches!(
            hook.call(unstarted).await.unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        assert!(matches!(
            hook.call(session("older", 6, started())).await.unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        {
            let registry = fixture.host.registry();
            let entry = &registry.entries[&agent.instance];
            assert!(entry.agent.presence.is_none());
            assert_eq!(entry.agent.state, ProcessState::Running);
            assert!(registry.policy.deadline(agent.instance).is_none());
        }
        assert!(matches!(
            hook.call(session("replacement", 9, started()))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
    }

    // macOS /bin/sh re-execs another shell, which drops the fixture's provider name.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn relaunched_provider_owns_hooks_and_nested_provider_runs_cannot_replace_it() {
        use flowmux_core::AgentStatus;
        let fixture = Fixture::new().await;
        let dir = fixture._directory.path();
        for (link, target) in [("a", "/bin/sh"), ("b", "/bin/sleep")] {
            std::fs::create_dir(dir.join(link)).unwrap();
            std::os::unix::fs::symlink(target, dir.join(link).join("gemini")).unwrap();
        }
        // root sh -> relaunched gemini -> { direct gemini child, tool sh -> gemini }
        let mut launch = fixture.launch(
            r#"./a/gemini -c 'echo $$ > relaunch; ./b/gemini 30 & echo $! > direct; sh -c "./b/gemini 30 & echo \$! > nested; wait" & wait'; :"#,
        );
        launch.provider = "gemini".into();
        let launcher = fixture.client(ClientRole::Relay).await;
        let HostResponse::Launched { agent } =
            launcher.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch");
        };
        let pid = |name: &'static str| async move {
            for _ in 0..100 {
                if let Some(pid) = std::fs::read_to_string(dir.join(name))
                    .ok()
                    .and_then(|text| text.trim().parse::<u32>().ok())
                    .filter(|pid| flowmux_procmon::agent_name_for_pid(*pid) == Some("gemini"))
                {
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("fixture process {name} did not start");
        };
        let (relaunch, direct, nested) = (
            pid("relaunch").await,
            pid("direct").await,
            pid("nested").await,
        );
        let hook = fixture.client(ClientRole::Hook).await;
        let session = |pid: u32, name: &str, seq| HostRequest::NativeSession {
            instance: agent.instance,
            epoch: agent.epoch,
            pid,
            process_start: flowmux_procmon::process_start_time(pid).unwrap(),
            session_id: name.into(),
            seq,
            event: NativeSessionEvent::Started {
                status: AgentStatus::Idle,
            },
        };
        // A provider reached through a tool shell is nested even before any start.
        assert!(hook.call(session(nested, "nested", 1)).await.is_err());
        assert!(matches!(
            hook.call(session(relaunch, "outer", 2)).await.unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
        // A direct same-provider child cannot take over the started execution.
        assert!(hook.call(session(direct, "nested", 3)).await.is_err());
        assert!(hook.call(session(nested, "nested", 4)).await.is_err());
        let presence = fixture.host.registry().entries[&agent.instance]
            .agent
            .presence
            .clone()
            .unwrap();
        assert_eq!(presence.session_id.as_deref(), Some("outer"));
        assert_eq!(presence.pid, Some(relaunch));
    }

    #[tokio::test]
    async fn lifecycle_overflow_preserves_execution_and_requires_a_new_native_session() {
        use flowmux_core::AgentStatus;
        use flowmux_ipc::protocol::AgentLifecycleEvent as Event;
        for provider in ["fixture", "codex"] {
            let fixture = Fixture::new().await;
            let relay = fixture.client(ClientRole::Relay).await;
            let mut launch = fixture.launch("sleep 30");
            launch.provider = provider.into();
            let HostResponse::Launched { agent } =
                relay.call(HostRequest::Launch { launch }).await.unwrap()
            else {
                panic!("expected launch");
            };
            let hook = fixture.client(ClientRole::Hook).await;
            let mut overflowed = false;
            for seq in 1..=300 {
                let identity = format!("{seq}:{}", "x".repeat(60_000));
                let event = if provider == "codex" {
                    Event::CodexSubagentStopped {
                        agent_id: "reused-child".into(),
                        turn_id: identity,
                    }
                } else {
                    Event::WaitResolved { item_id: identity }
                };
                let response = hook
                    .call(lifecycle_event(&agent, seq, event))
                    .await
                    .unwrap();
                if fixture.host.registry().entries[&agent.instance]
                    .agent
                    .presence
                    .as_ref()
                    .is_some_and(|p| p.status == AgentStatus::Unknown)
                {
                    assert!(matches!(
                        response,
                        HostResponse::LifecycleReceipt { applied: false }
                    ));
                    overflowed = true;
                    break;
                }
            }
            assert!(
                overflowed,
                "unbounded {provider} lifecycle IDs were retained"
            );
            let before = fixture.host.registry().revision;
            assert!(matches!(
                hook.call(lifecycle_event(
                    &agent,
                    400,
                    Event::TurnStopped {
                        message: None,
                        status_text: "Completed".into()
                    },
                ))
                .await
                .unwrap(),
                HostResponse::LifecycleReceipt { applied: false }
            ));
            {
                let registry = fixture.host.registry();
                let current = &registry.entries[&agent.instance].agent;
                assert_eq!(registry.revision, before);
                assert_eq!(current.state, ProcessState::Running);
                assert_eq!(current.pid, agent.pid);
                assert_eq!(current.process_start, agent.process_start);
                let presence = current.presence.as_ref().unwrap();
                assert_eq!(presence.status, AgentStatus::Unknown);
                assert!(presence
                    .status_text()
                    .unwrap()
                    .contains("Observation limit"));
                assert!(presence.turn_outcome.is_none());
                assert!(registry.policy.deadline(agent.instance).is_none());
                assert!(registry.notifications.is_empty());
            }
            for (session, applied) in [("same-native-session", false), ("replacement", true)] {
                assert!(matches!(
                    hook.call(HostRequest::NativeSession {
                        instance: agent.instance,
                        epoch: agent.epoch,
                        pid: agent.pid.unwrap(),
                        process_start: agent.process_start.unwrap(),
                        session_id: session.into(),
                        seq: 500,
                        event: NativeSessionEvent::Started { status: AgentStatus::Idle },
                    }).await.unwrap(),
                    HostResponse::LifecycleReceipt { applied: actual } if actual == applied
                ));
            }
            let mut request = lifecycle_event(
                &agent,
                501,
                Event::TurnStarted {
                    turn_id: None,
                    status_text: "Working".into(),
                },
            );
            if let HostRequest::Lifecycle { session_id, .. } = &mut request {
                *session_id = "replacement".into();
            }
            assert!(matches!(
                hook.call(request).await.unwrap(),
                HostResponse::LifecycleReceipt { applied: true }
            ));
            assert_eq!(
                fixture.host.registry().entries[&agent.instance]
                    .agent
                    .presence
                    .as_ref()
                    .unwrap()
                    .status,
                AgentStatus::Working
            );
        }
    }

    #[tokio::test]
    async fn detached_lifecycle_keeps_waits_and_settles_codex_without_a_gui() {
        use flowmux_core::{AgentStatus, AgentWaitReason};
        use flowmux_ipc::protocol::AgentLifecycleEvent as Event;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let mut launch = fixture.launch("while IFS= read -r line; do :; done");
        launch.provider = "codex".into();
        let HostResponse::Launched { agent } =
            launcher.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch");
        };
        drop(launcher);
        let hook = fixture.client(ClientRole::Hook).await;
        let events = [
            (
                1,
                Event::TurnStarted {
                    turn_id: Some("parent".into()),
                    status_text: "Working".into(),
                },
            ),
            (
                100,
                Event::CodexSubagentStarted {
                    agent_id: "child".into(),
                    turn_id: "child-turn".into(),
                },
            ),
            (
                101,
                Event::PermissionWaitStarted {
                    reason: AgentWaitReason::Approval,
                    scope: Some("child:child:child-turn".into()),
                    message: None,
                    status_text: "Approval required".into(),
                },
            ),
            (
                2,
                Event::CodexTurnStopped {
                    turn_id: "parent".into(),
                    message: None,
                    status_text: "Completed".into(),
                    stop_hook_active: false,
                },
            ),
        ];
        for (seq, event) in events {
            assert!(matches!(
                hook.call(lifecycle_event(&agent, seq, event))
                    .await
                    .unwrap(),
                HostResponse::LifecycleReceipt { applied: true }
            ));
        }
        sleep(Duration::from_millis(600)).await;
        {
            let registry = fixture.host.registry();
            assert!(!registry
                .connections
                .values()
                .any(|role| *role == ClientRole::Gui));
            let presence = registry.entries[&agent.instance]
                .agent
                .presence
                .as_ref()
                .unwrap();
            assert_eq!(presence.status, AgentStatus::Blocked);
            assert_eq!(presence.pending_waits.len(), 1);
        }
        hook.call(lifecycle_event(
            &agent,
            102,
            Event::CodexSubagentStopped {
                agent_id: "child".into(),
                turn_id: "child-turn".into(),
            },
        ))
        .await
        .unwrap();
        timeout(Duration::from_secs(3), async {
            loop {
                if fixture.host.registry().entries[&agent.instance]
                    .agent
                    .presence
                    .as_ref()
                    .is_some_and(|presence| presence.status == AgentStatus::Idle)
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Host must settle Stop without a GUI timer");
        assert!(fixture
            .host
            .registry()
            .policy
            .deadline(agent.instance)
            .is_none());
        // A duplicate cannot complete again, and old settlement cannot finish new work.
        assert!(matches!(
            hook.call(lifecycle_event(
                &agent,
                2,
                Event::CodexTurnStopped {
                    turn_id: "parent".into(),
                    message: None,
                    status_text: "Completed".into(),
                    stop_hook_active: false
                }
            ))
            .await
            .unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        hook.call(lifecycle_event(
            &agent,
            3,
            Event::TurnStarted {
                turn_id: Some("next".into()),
                status_text: "Working".into(),
            },
        ))
        .await
        .unwrap();
        hook.call(lifecycle_event(
            &agent,
            4,
            Event::CodexTurnStopped {
                turn_id: "next".into(),
                message: None,
                status_text: "Completed".into(),
                stop_hook_active: false,
            },
        ))
        .await
        .unwrap();
        hook.call(lifecycle_event(
            &agent,
            5,
            Event::TurnStarted {
                turn_id: Some("newer".into()),
                status_text: "Working".into(),
            },
        ))
        .await
        .unwrap();
        sleep(Duration::from_millis(600)).await;
        let registry = fixture.host.registry();
        let entry = &registry.entries[&agent.instance];
        assert_eq!(
            entry.agent.presence.as_ref().unwrap().status,
            AgentStatus::Working
        );
        assert_eq!(entry.agent.state, ProcessState::Running);
    }

    #[tokio::test]
    async fn lifecycle_ingress_rejects_foreign_epoch_process_and_session_without_mutation() {
        use flowmux_ipc::protocol::AgentLifecycleEvent as Event;
        let fixture = Fixture::new().await;
        let launcher = fixture.client(ClientRole::Relay).await;
        let first = fixture.launch_agent(&launcher, "sleep 30").await;
        let second = fixture.launch_agent(&launcher, "sleep 30").await;
        let hook = fixture.client(ClientRole::Hook).await;
        let start = || Event::TurnStarted {
            turn_id: Some("turn".into()),
            status_text: "Working".into(),
        };
        hook.call(lifecycle_event(&first, 1, start()))
            .await
            .unwrap();
        let mut invalid = lifecycle_event(&first, 100, start());
        if let HostRequest::Lifecycle { epoch, .. } = &mut invalid {
            *epoch = Uuid::new_v4();
        }
        assert!(hook.call(invalid).await.is_err());
        let mut foreign = first.clone();
        foreign.instance = second.instance;
        assert!(hook
            .call(lifecycle_event(&foreign, 100, start()))
            .await
            .is_err());
        for session in [String::new(), "x".repeat(257)] {
            let mut invalid = lifecycle_event(&first, 100, start());
            if let HostRequest::Lifecycle { session_id, .. } = &mut invalid {
                *session_id = session;
            }
            assert!(hook.call(invalid).await.is_err());
        }
        assert!(hook
            .call(lifecycle_event(
                &first,
                100,
                Event::ProgressObserved {
                    status_text: "x".repeat(64 * 1024),
                }
            ))
            .await
            .is_err());
        foreign = first.clone();
        foreign.process_start = foreign.process_start.map(|start| start.wrapping_add(1));
        assert!(hook
            .call(lifecycle_event(&foreign, 100, start()))
            .await
            .is_err());
        assert!(hook
            .call(HostRequest::Terminate {
                instance: first.instance,
                epoch: first.epoch,
                mode: TerminateMode::Force
            })
            .await
            .is_err());
        let mut wrong_session = lifecycle_event(&first, 100, start());
        if let HostRequest::Lifecycle { session_id, .. } = &mut wrong_session {
            *session_id = "foreign-session".into();
        }
        assert!(matches!(
            hook.call(wrong_session).await.unwrap(),
            HostResponse::LifecycleReceipt { applied: false }
        ));
        let observer = fixture.client(ClientRole::Observer).await;
        assert!(observer
            .call(lifecycle_event(&first, 2, start()))
            .await
            .is_err());
        let HostResponse::List { agents, .. } = observer.call(HostRequest::List).await.unwrap()
        else {
            panic!("expected list");
        };
        assert_eq!(
            agents
                .iter()
                .find(|agent| agent.instance == first.instance)
                .unwrap()
                .presence
                .as_ref()
                .unwrap()
                .seq,
            Some(1)
        );
        assert!(agents
            .iter()
            .find(|agent| agent.instance == second.instance)
            .unwrap()
            .presence
            .is_none());
        assert!(matches!(
            hook.call(lifecycle_event(&first, 2, start()))
                .await
                .unwrap(),
            HostResponse::LifecycleReceipt { applied: true }
        ));
        hook.call(lifecycle_event(&second, 1, start()))
            .await
            .unwrap();
    }

    async fn prepare(
        client: &HostClient,
        agent: &AgentInstance,
        replace: Option<AttachmentKey>,
    ) -> AttachmentKey {
        let HostResponse::Prepared { key, .. } = client
            .call(HostRequest::PrepareAttach {
                instance: agent.instance,
                epoch: agent.epoch,
                request_id: Uuid::new_v4(),
                view: None,
                surface: None,
                require_gui: false,
                gui_ready: false,
                replace,
            })
            .await
            .unwrap()
        else {
            panic!("expected prepared")
        };
        key
    }

    async fn attach(client: &HostClient, agent: &AgentInstance) -> AttachmentKey {
        let key = prepare(client, agent, None).await;
        commit_ready(client, key).await;
        key
    }

    async fn commit_ready(client: &HostClient, key: AttachmentKey) {
        let HostResponse::Attached { frame, .. } = client
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize { rows: 8, cols: 80 },
            })
            .await
            .unwrap()
        else {
            panic!("expected attached");
        };
        client
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence,
            })
            .await
            .unwrap();
    }

    async fn connection_id(client: &HostClient, role: ClientRole) -> u64 {
        let HostResponse::Hello { connection, .. } = client
            .call(HostRequest::Hello {
                version: PROTOCOL_VERSION,
                role,
            })
            .await
            .unwrap()
        else {
            panic!("expected hello");
        };
        connection
    }

    fn view_report(key: AttachmentKey) -> AgentViewReport {
        AgentViewReport {
            key,
            location: AgentViewLocation {
                window: Uuid::new_v4(),
                workspace: flowmux_core::WorkspaceId::new(),
                pane: flowmux_core::PaneId::new(),
                surface: flowmux_core::SurfaceId::new(),
                visible: true,
            },
        }
    }

    #[tokio::test]
    async fn snapshot_ready_requires_current_owner_and_gates_input_and_location() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let stranger = fixture.client(ClientRole::Relay).await;
        let caller = fixture.client(ClientRole::Observer).await;
        let agent = fixture
            .launch_agent(
                &relay,
                "stty -echo; while IFS= read -r line; do printf 'ACK:%s\\n' \"$line\"; done",
            )
            .await;
        let caller_id = connection_id(&caller, ClientRole::Observer).await;
        fixture
            .host
            .registry()
            .peers
            .get_mut(&caller_id)
            .unwrap()
            .identity = agent.pid.zip(agent.process_start);
        let context = || HostRequest::ResolveContext {
            instance: agent.instance,
            epoch: agent.epoch,
            session_id: None,
        };
        let key = prepare(&relay, &agent, None).await;
        assert!(relay
            .call(HostRequest::ViewReady { key, sequence: 0 })
            .await
            .is_err());
        let HostResponse::Attached { frame, .. } = relay
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize { rows: 8, cols: 80 },
            })
            .await
            .unwrap()
        else {
            panic!("expected attached");
        };
        let report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        {
            let registry = fixture.host.registry();
            let agent = &registry.entries[&agent.instance].agent;
            assert!(!agent.attachment.as_ref().unwrap().ready);
            assert!(agent.view.is_none());
        }
        assert!(caller
            .call(context())
            .await
            .unwrap_err()
            .to_string()
            .contains("no_attached_view"));
        assert!(relay
            .call(HostRequest::Input {
                key,
                sequence: 1,
                data: b"premature\n".to_vec()
            })
            .await
            .unwrap_err()
            .to_string()
            .contains("not ready"));
        let ready = HostRequest::ViewReady {
            key,
            sequence: frame.sequence,
        };
        assert!(stranger.call(ready.clone()).await.is_err());
        assert!(caller.call(ready.clone()).await.is_err());
        for sequence in [frame.sequence.saturating_sub(1), frame.sequence + 1] {
            assert!(relay
                .call(HostRequest::ViewReady { key, sequence })
                .await
                .is_err());
        }
        for stale in [
            AttachmentKey {
                generation: key.generation + 1,
                ..key
            },
            AttachmentKey {
                epoch: Uuid::new_v4(),
                ..key
            },
        ] {
            assert!(relay
                .call(HostRequest::ViewReady {
                    key: stale,
                    sequence: frame.sequence
                })
                .await
                .is_err());
        }
        relay.call(ready.clone()).await.unwrap();
        let revision = fixture.host.registry().revision;
        relay.call(ready).await.unwrap();
        assert_eq!(
            fixture.host.registry().revision,
            revision,
            "duplicate ready is idempotent"
        );
        assert!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .attachment
                .as_ref()
                .unwrap()
                .ready
        );
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        assert!(
            matches!(caller.call(context()).await.unwrap(), HostResponse::Context { key: current, .. } if current == key)
        );
        // The rejected input must not consume sequence 1 or reach the provider.
        relay
            .call(HostRequest::Input {
                key,
                sequence: 1,
                data: b"fresh\n".to_vec(),
            })
            .await
            .unwrap();
        wait_text(&relay, key, "ACK:fresh").await;
        let replacement = prepare(&stranger, &agent, Some(key)).await;
        commit_ready(&stranger, replacement).await;
        assert!(relay
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence
            })
            .await
            .is_err());
        gui.call(HostRequest::ReportViews {
            views: vec![report],
        })
        .await
        .unwrap();
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .view
            .is_none());
        stranger
            .call(HostRequest::Detach { key: replacement })
            .await
            .unwrap();
        assert!(stranger
            .call(HostRequest::ViewReady {
                key: replacement,
                sequence: frame.sequence
            })
            .await
            .is_err());
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
    }

    #[test]
    fn managed_context_ancestry_checks_root_birth_and_descendants() {
        let root = std::process::id();
        let birth = flowmux_procmon::process_start_time(root).unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        assert!(process_belongs_to_root(root, root, birth));
        assert!(process_belongs_to_root(child.id(), root, birth));
        assert!(!process_belongs_to_root(
            child.id(),
            root,
            birth.wrapping_add(1)
        ));
        assert!(!process_belongs_to_root(
            root,
            child.id(),
            flowmux_procmon::process_start_time(child.id()).unwrap()
        ));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[tokio::test]
    async fn managed_context_requires_owned_caller_and_current_live_view() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let observer = fixture.client(ClientRole::Observer).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        let key = attach(&relay, &agent).await;
        let mut report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        let query = || HostRequest::ResolveContext {
            instance: agent.instance,
            epoch: agent.epoch,
            session_id: None,
        };
        // A real socket peer outside the execution cannot borrow its environment.
        assert!(observer
            .call(query())
            .await
            .unwrap_err()
            .to_string()
            .contains("does not belong"));
        let caller = connection_id(&observer, ClientRole::Observer).await;
        let gui_id = connection_id(&gui, ClientRole::Gui).await;
        let relay_id = connection_id(&relay, ClientRole::Relay).await;
        // Inject only the caller identity to exercise registry invalidation below.
        fixture
            .host
            .registry()
            .peers
            .get_mut(&caller)
            .unwrap()
            .identity = agent.pid.zip(agent.process_start);
        let HostResponse::Context {
            key: resolved,
            location,
            socket,
        } = observer.call(query()).await.unwrap()
        else {
            panic!("expected context")
        };
        assert_eq!(resolved, key);
        assert_eq!(location, report.location);
        assert_eq!(
            socket,
            flowmux_config::paths::runtime_socket_for_pid(std::process::id())
        );
        assert!(observer
            .call(HostRequest::ResolveContext {
                epoch: Uuid::new_v4(),
                instance: agent.instance,
                session_id: None
            })
            .await
            .is_err());
        for session_id in ["", "wrong-session"] {
            assert!(observer
                .call(HostRequest::ResolveContext {
                    epoch: agent.epoch,
                    instance: agent.instance,
                    session_id: Some(session_id.into())
                })
                .await
                .is_err());
        }
        let dispatch = |context, request| HostRequest::DispatchContext {
            context,
            session_id: None,
            request: Box::new(request),
        };
        assert!(observer
            .call(dispatch(
                report.clone(),
                Request::AgentHost {
                    request: HostRequest::KeepAlive
                }
            ))
            .await
            .unwrap_err()
            .to_string()
            .contains("does not support"));
        let gate = fixture.host.attachment_gate(agent.instance).unwrap();
        for request in [
            dispatch(report.clone(), Request::Ping),
            dispatch(
                report.clone(),
                Request::WorkspaceCreate {
                    name: None,
                    root: std::env::temp_dir(),
                    team: true,
                    background: true,
                },
            ),
            dispatch(
                report.clone(),
                Request::WorkspaceFocus {
                    workspace: report.location.workspace,
                },
            ),
            dispatch(
                report.clone(),
                Request::AgentViewOpen {
                    pane: report.location.pane,
                    instance: agent.instance,
                    expected_attachment: None,
                },
            ),
            HostRequest::PrepareAttach {
                instance: agent.instance,
                epoch: agent.epoch,
                request_id: Uuid::new_v4(),
                view: None,
                surface: Some(flowmux_core::SurfaceId::new()),
                require_gui: true,
                gui_ready: false,
                replace: None,
            },
            HostRequest::CommitAttach {
                key,
                size: TerminalSize::default(),
            },
            HostRequest::ViewReady { key, sequence: 0 },
            HostRequest::AbortAttach { key },
            HostRequest::Detach { key },
        ] {
            let connection = if matches!(request, HostRequest::DispatchContext { .. }) {
                caller
            } else {
                relay_id
            };
            assert!(
                matches!(fixture.host.request(request, connection, None).await,
                Err(RpcError::Busy(message)) if message.contains("request not started"))
            );
        }
        assert!(
            relay
                .call(HostRequest::Frame {
                    key,
                    after: 0,
                    offset: 0
                })
                .await
                .is_ok(),
            "view gates must not block terminal observations"
        );
        drop(gate);
        let mut stale = report.clone();
        stale.location.pane = flowmux_core::PaneId::new();
        for request in [
            Request::Ping,
            Request::WorkspaceCreate {
                name: None,
                root: std::env::temp_dir(),
                team: false,
                background: false,
            },
            Request::WorkspaceFocus {
                workspace: report.location.workspace,
            },
            Request::AgentViewOpen {
                pane: report.location.pane,
                instance: agent.instance,
                expected_attachment: None,
            },
        ] {
            assert!(observer
                .call(dispatch(stale.clone(), request))
                .await
                .unwrap_err()
                .to_string()
                .contains("source moved"));
        }
        report.location.pane = flowmux_core::PaneId::new();
        report.location.surface = flowmux_core::SurfaceId::new();
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        let HostResponse::Context { location, .. } = observer.call(query()).await.unwrap() else {
            panic!("expected moved context")
        };
        assert_eq!(location, report.location);
        for peer_id in [gui_id, relay_id] {
            let original = fixture.host.registry().peers[&peer_id].identity;
            fixture
                .host
                .registry()
                .peers
                .get_mut(&peer_id)
                .unwrap()
                .identity = original.map(|(pid, birth)| (pid, birth.wrapping_add(1)));
            assert!(observer
                .call(query())
                .await
                .unwrap_err()
                .to_string()
                .contains("no_attached_view"));
            fixture
                .host
                .registry()
                .peers
                .get_mut(&peer_id)
                .unwrap()
                .identity = original;
        }
        fixture
            .host
            .registry()
            .entries
            .get_mut(&agent.instance)
            .unwrap()
            .view_report = Some((gui_id, Instant::now() - VIEW_REPORT_TIMEOUT));
        assert!(observer
            .call(query())
            .await
            .unwrap_err()
            .to_string()
            .contains("no_attached_view"));
        gui.call(HostRequest::ReportViews {
            views: vec![report],
        })
        .await
        .unwrap();
        HostHandler(fixture.host.clone()).connection_closed(ConnectionContext {
            id: gui_id,
            peer_pid: None,
        });
        assert!(observer
            .call(query())
            .await
            .unwrap_err()
            .to_string()
            .contains("no_attached_view"));
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.pid,
            agent.pid
        );
    }

    #[tokio::test]
    async fn managed_dispatches_share_the_view_gate_and_exclude_view_moves() {
        // Holds each managed GUI operation until the test releases it.
        struct StubGui {
            arrived: mpsc::UnboundedSender<()>,
            release: Arc<Semaphore>,
        }
        impl Handler for StubGui {
            fn handle<'a>(
                &'a self,
                request: Request,
            ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
                Box::pin(async move {
                    assert!(matches!(request, Request::InAgentView { .. }));
                    let _ = self.arrived.send(());
                    self.release.acquire().await.unwrap().forget();
                    Response::Pong
                })
            }
        }
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let observer = fixture.client(ClientRole::Observer).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        let key = attach(&relay, &agent).await;
        let report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        let caller = connection_id(&observer, ClientRole::Observer).await;
        let gui_id = connection_id(&gui, ClientRole::Gui).await;
        let relay_id = connection_id(&relay, ClientRole::Relay).await;
        fixture
            .host
            .registry()
            .peers
            .get_mut(&caller)
            .unwrap()
            .identity = agent.pid.zip(agent.process_start);
        let gui_socket = flowmux_config::paths::runtime_socket_for_pid(std::process::id());
        let _ = std::fs::remove_file(&gui_socket);
        let (arrived, mut arrivals) = mpsc::unbounded_channel();
        let release = Arc::new(Semaphore::new(0));
        let stub = Arc::new(StubGui {
            arrived,
            release: release.clone(),
        });
        let stub_server = tokio::spawn({
            let gui_socket = gui_socket.clone();
            async move { flowmux_ipc::server::run(&gui_socket, stub).await }
        });
        let dispatch = |context: AgentViewReport| {
            let host = fixture.host.clone();
            tokio::spawn(async move {
                host.request(
                    HostRequest::DispatchContext {
                        context,
                        session_id: None,
                        request: Box::new(Request::Ping),
                    },
                    caller,
                    None,
                )
                .await
            })
        };
        async fn arrival(arrivals: &mut mpsc::UnboundedReceiver<()>) {
            timeout(Duration::from_secs(5), arrivals.recv())
                .await
                .expect("managed dispatch must reach the GUI")
                .unwrap();
        }
        timeout(Duration::from_secs(3), async {
            while !gui_socket.exists() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        // Parallel tool calls from one execution are all admitted to the GUI.
        let first = dispatch(report.clone());
        arrival(&mut arrivals).await;
        let second = dispatch(report.clone());
        arrival(&mut arrivals).await;
        release.add_permits(2);
        for task in [first, second] {
            assert!(matches!(
                task.await.unwrap(),
                Ok(HostResponse::Dispatched { response }) if matches!(*response, Response::Pong)
            ));
        }
        // A view move waits for no dispatch: it is rejected unstarted while one is in flight.
        let pending = dispatch(report.clone());
        arrival(&mut arrivals).await;
        for (request, connection) in [
            (
                HostRequest::PrepareAttach {
                    instance: agent.instance,
                    epoch: agent.epoch,
                    request_id: Uuid::new_v4(),
                    view: None,
                    surface: Some(flowmux_core::SurfaceId::new()),
                    require_gui: true,
                    gui_ready: false,
                    replace: Some(key),
                },
                relay_id,
            ),
            (
                HostRequest::CommitAttach {
                    key,
                    size: TerminalSize::default(),
                },
                relay_id,
            ),
            (HostRequest::ViewReady { key, sequence: 0 }, relay_id),
            (
                HostRequest::GuiViewReady {
                    key,
                    surface: report.location.surface,
                    sequence: 0,
                    relay_pid: std::process::id(),
                    relay_start: 0,
                },
                gui_id,
            ),
            (HostRequest::AbortAttach { key }, relay_id),
            (HostRequest::Detach { key }, relay_id),
        ] {
            assert!(
                matches!(fixture.host.request(request, connection, None).await,
                Err(RpcError::Busy(message)) if message.contains("request not started"))
            );
        }
        // Closing the tab still ends cleanly: the relay exits after its Busy Detach.
        HostHandler(fixture.host.clone()).connection_closed(ConnectionContext {
            id: relay_id,
            peer_pid: None,
        });
        release.add_permits(1);
        assert!(matches!(
            pending.await.unwrap(),
            Ok(HostResponse::Dispatched { .. })
        ));
        assert!(matches!(
            dispatch(report).await.unwrap(),
            Err(RpcError::NotFound(message)) if message.contains("no_attached_view")
        ));
        drop(fixture.host.attachment_gate(agent.instance).unwrap());
        stub_server.abort();
        let _ = stub_server.await;
    }

    #[tokio::test]
    async fn view_snapshots_require_gui_relay_ownership_and_are_atomic() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let foreign = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        let key = attach(&relay, &agent).await;
        let report = view_report(key);
        let request = || HostRequest::ReportViews {
            views: vec![report.clone()],
        };
        for role in [ClientRole::Observer, ClientRole::Relay, ClientRole::Hook] {
            assert!(fixture.client(role).await.call(request()).await.is_err());
        }
        let foreign_id = connection_id(&foreign, ClientRole::Gui).await;
        fixture
            .host
            .registry()
            .peers
            .get_mut(&foreign_id)
            .unwrap()
            .identity = Some((1, 1));
        assert!(foreign.call(request()).await.is_err());
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .view
            .is_none());
        gui.call(request()).await.unwrap();
        let revision = fixture.host.registry().revision;
        gui.call(request()).await.unwrap();
        assert_eq!(
            fixture.host.registry().revision,
            revision,
            "heartbeat is not a location change"
        );
        for invalid in [
            vec![report.clone(), report.clone()],
            vec![AgentViewReport {
                location: AgentViewLocation {
                    pane: flowmux_core::PaneId(Uuid::nil()),
                    ..report.location.clone()
                },
                ..report.clone()
            }],
            vec![report.clone(); MAX_INSTANCES + 1],
        ] {
            assert!(gui
                .call(HostRequest::ReportViews { views: invalid })
                .await
                .is_err());
            assert_eq!(fixture.host.registry().revision, revision);
            assert_eq!(
                fixture.host.registry().entries[&agent.instance]
                    .agent
                    .view
                    .as_ref(),
                Some(&report.location)
            );
        }
        gui.call(HostRequest::ReportViews { views: Vec::new() })
            .await
            .unwrap();
        let registry = fixture.host.registry();
        assert!(registry.entries[&agent.instance].agent.view.is_none());
        assert_eq!(
            registry.entries[&agent.instance]
                .agent
                .attachment
                .as_ref()
                .unwrap()
                .key,
            key
        );
    }

    #[tokio::test]
    async fn view_heartbeat_expiry_and_gui_eof_clear_only_owned_locations() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let other_gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        let key = attach(&relay, &agent).await;
        let mut report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        report.location.visible = false;
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        {
            let mut registry = fixture.host.registry();
            assert_eq!(
                registry.entries[&agent.instance].agent.view.as_ref(),
                Some(&report.location)
            );
            let at = registry.entries[&agent.instance].view_report.unwrap().1;
            registry.expire_views(at + VIEW_REPORT_TIMEOUT - Duration::from_nanos(1));
            assert!(registry.entries[&agent.instance].agent.view.is_some());
            registry.expire_views(at + VIEW_REPORT_TIMEOUT);
            assert!(registry.entries[&agent.instance].agent.view.is_none());
            assert!(registry.entries[&agent.instance].agent.attachment.is_some());
        }
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        let closed_id = connection_id(&other_gui, ClientRole::Gui).await;
        HostHandler(fixture.host.clone()).connection_closed(ConnectionContext {
            id: closed_id,
            peer_pid: None,
        });
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .view
            .is_some());
        let closed_id = connection_id(&gui, ClientRole::Gui).await;
        HostHandler(fixture.host.clone()).connection_closed(ConnectionContext {
            id: closed_id,
            peer_pid: None,
        });
        let registry = fixture.host.registry();
        assert!(registry.entries[&agent.instance].agent.view.is_none());
        assert!(registry.entries[&agent.instance].agent.attachment.is_some());
    }

    #[tokio::test]
    async fn replacing_or_closing_relay_invalidates_old_location_reports() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let old = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&old, "sleep 30").await;
        let key = attach(&old, &agent).await;
        let report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        let relay = fixture.client(ClientRole::Relay).await;
        let next = prepare(&relay, &agent, Some(key)).await;
        commit_ready(&relay, next).await;
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .view
            .is_none());
        let current = AgentViewReport {
            key: next,
            ..report.clone()
        };
        gui.call(HostRequest::ReportViews {
            views: vec![current],
        })
        .await
        .unwrap();
        // A late EOF from the replaced relay must not clear the new owner.
        let closed_id = connection_id(&old, ClientRole::Relay).await;
        HostHandler(fixture.host.clone()).connection_closed(ConnectionContext {
            id: closed_id,
            peer_pid: None,
        });
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .view
            .is_some());
        let closed_id = connection_id(&relay, ClientRole::Relay).await;
        HostHandler(fixture.host.clone()).connection_closed(ConnectionContext {
            id: closed_id,
            peer_pid: None,
        });
        gui.call(HostRequest::ReportViews {
            views: vec![report],
        })
        .await
        .unwrap();
        let registry = fixture.host.registry();
        assert!(registry.entries[&agent.instance].agent.view.is_none());
        assert!(registry.entries[&agent.instance].agent.attachment.is_none());
    }

    async fn snapshot(client: &HostClient, key: AttachmentKey) -> String {
        let mut data = String::new();
        let mut after = 0;
        let mut offset = 0;
        loop {
            let HostResponse::Frame { frame } = client
                .call(HostRequest::Frame { key, after, offset })
                .await
                .unwrap()
            else {
                panic!("expected frame")
            };
            data.push_str(&frame.data);
            if let Some(next) = frame.next_offset {
                offset = next;
                after = frame.sequence;
            } else {
                return data;
            }
        }
    }

    async fn wait_text(client: &HostClient, key: AttachmentKey, expected: &str) -> String {
        timeout(Duration::from_secs(4), async {
            loop {
                let data = snapshot(client, key).await;
                if data.contains(expected) {
                    return data;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("agent output did not contain {expected:?}"))
    }

    #[tokio::test]
    async fn disconnect_preserves_same_pty_and_reconnect_does_not_replay_input() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agent = fixture.launch_agent(&gui,"stty -echo; printf 'READY:%s 한글\\n' \"$$\"; while IFS= read -r line; do printf 'ACK:%s\\n' \"$line\"; done").await;
        let relay = fixture.client(ClientRole::Relay).await;
        let frame_reader = fixture.client(ClientRole::Observer).await;
        let key = attach(&relay, &agent).await;
        wait_text(&frame_reader, key, &format!("READY:{}", agent.pid.unwrap())).await;
        let input = HostRequest::Input {
            key,
            sequence: 1,
            data: b"once\n".to_vec(),
        };
        relay.call(input.clone()).await.unwrap();
        relay.call(input).await.unwrap();
        let data = wait_text(&frame_reader, key, "ACK:once").await;
        assert_eq!(data.matches("ACK:once").count(), 1);
        assert!(frame_reader
            .call(HostRequest::Input {
                key,
                sequence: 2,
                data: b"forbidden\n".to_vec()
            })
            .await
            .is_err());
        drop(relay);
        drop(gui);
        timeout(Duration::from_secs(2), async {
            loop {
                if !fixture
                    .host
                    .registry()
                    .connections
                    .values()
                    .any(|role| *role == ClientRole::Gui)
                {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
        let replacement = fixture.client(ClientRole::Relay).await;
        assert!(replacement
            .call(HostRequest::Input {
                key,
                sequence: 2,
                data: b"stale\n".to_vec()
            })
            .await
            .is_err());
        let new_key = attach(&replacement, &agent).await;
        assert!(new_key.generation > key.generation);
        wait_text(&frame_reader, new_key, "ACK:once").await;
        replacement
            .call(HostRequest::Input {
                key: new_key,
                sequence: 1,
                data: b"again\n".to_vec(),
            })
            .await
            .unwrap();
        let data = wait_text(&frame_reader, new_key, "ACK:again").await;
        assert!(!data.contains("ACK:stale"));
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
    }

    #[tokio::test]
    async fn explicit_gui_move_requires_the_destination_gui_to_admit_its_actual_relay() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let old = fixture.client(ClientRole::Relay).await;
        let new = fixture.client(ClientRole::Relay).await;
        let observer = fixture.client(ClientRole::Observer).await;
        let agent = fixture
            .launch_agent(
                &gui,
                "stty -echo; while IFS= read -r line; do printf 'ACK:%s\\n' \"$line\"; done",
            )
            .await;
        let original = attach(&old, &agent).await;
        let report = view_report(original);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        let surface = flowmux_core::SurfaceId::new();
        let request = HostRequest::PrepareAttach {
            instance: agent.instance,
            epoch: agent.epoch,
            request_id: Uuid::new_v4(),
            view: None,
            surface: Some(surface),
            require_gui: true,
            gui_ready: true,
            replace: Some(original),
        };
        let HostResponse::Prepared { key, .. } = new.call(request).await.unwrap() else {
            panic!("expected prepared");
        };
        let HostResponse::Attached { frame, .. } = new
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize { rows: 12, cols: 40 },
            })
            .await
            .unwrap()
        else {
            panic!("expected attached");
        };
        let pid = std::process::id();
        let birth = flowmux_procmon::process_start_time(pid).unwrap();
        let ready = HostRequest::GuiViewReady {
            key,
            surface,
            sequence: frame.sequence,
            relay_pid: pid,
            relay_start: birth,
        };
        assert!(new
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence
            })
            .await
            .is_err());
        assert!(new.call(ready.clone()).await.is_err());
        assert!(observer.call(ready.clone()).await.is_err());
        for bad in [
            HostRequest::GuiViewReady {
                key,
                surface,
                sequence: frame.sequence,
                relay_pid: agent.pid.unwrap(),
                relay_start: agent.process_start.unwrap(),
            },
            HostRequest::GuiViewReady {
                key,
                surface,
                sequence: frame.sequence,
                relay_pid: pid,
                relay_start: birth.wrapping_add(1),
            },
            HostRequest::GuiViewReady {
                key,
                surface,
                sequence: u64::MAX,
                relay_pid: pid,
                relay_start: birth,
            },
            HostRequest::GuiViewReady {
                surface,
                key: AttachmentKey {
                    lease: Uuid::new_v4(),
                    ..key
                },
                sequence: frame.sequence,
                relay_pid: pid,
                relay_start: birth,
            },
        ] {
            assert!(gui.call(bad).await.is_err());
        }
        let gui_id = connection_id(&gui, ClientRole::Gui).await;
        fixture
            .host
            .registry()
            .peers
            .get_mut(&gui_id)
            .unwrap()
            .identity = agent.pid.zip(agent.process_start);
        assert!(gui.call(ready.clone()).await.is_err());
        fixture
            .host
            .registry()
            .peers
            .get_mut(&gui_id)
            .unwrap()
            .identity = Some((pid, birth));
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.view,
            Some(report.location)
        );
        old.call(HostRequest::Input {
            key: original,
            sequence: 1,
            data: b"source preserved\n".to_vec(),
        })
        .await
        .unwrap();
        wait_text(&old, original, "ACK:source preserved").await;
        let authority = fixture
            .host
            .state_path
            .with_extension(format!("agent-views.{}.json", agent.epoch));
        std::fs::write(&authority, b"corrupt").unwrap();
        assert!(gui
            .call(ready.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("persist"));
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .attachment
                .as_ref()
                .unwrap()
                .key,
            original
        );
        old.call(HostRequest::Input {
            key: original,
            sequence: 2,
            data: b"disk failure preserved\n".to_vec(),
        })
        .await
        .unwrap();
        wait_text(&old, original, "ACK:disk failure preserved").await;
        std::fs::remove_file(&authority).unwrap();
        fixture.prepare_gui_view(key, surface).await;
        gui.call(ready.clone()).await.unwrap();
        assert!(old
            .call(HostRequest::Input {
                key: original,
                sequence: 2,
                data: b"stale\n".to_vec()
            })
            .await
            .is_err());
        new.call(HostRequest::Input {
            key,
            sequence: 1,
            data: b"destination admitted\n".to_vec(),
        })
        .await
        .unwrap();
        wait_text(&new, key, "ACK:destination admitted").await;
        // A later pending move must not prevent an idempotent admission of the current owner.
        let third = fixture.client(ClientRole::Relay).await;
        let pending = prepare(&third, &agent, Some(key)).await;
        gui.call(ready).await.unwrap();
        third
            .call(HostRequest::AbortAttach { key: pending })
            .await
            .unwrap();
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
    }

    #[tokio::test]
    async fn committed_surface_fences_stale_restores_even_after_the_winner_detaches() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&gui, "cat").await;
        let key = attach(&relay, &agent).await;
        let report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        relay.call(HostRequest::Detach { key }).await.unwrap();
        let original = AgentViewOwner {
            key,
            surface: report.location.surface,
        };
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .view_owner,
            Some(original)
        );
        let prepare = |surface, explicit| HostRequest::PrepareAttach {
            instance: agent.instance,
            epoch: agent.epoch,
            request_id: Uuid::new_v4(),
            view: None,
            surface: Some(surface),
            require_gui: true,
            gui_ready: explicit,
            replace: None,
        };
        let destination = flowmux_core::SurfaceId::new();
        assert!(relay
            .call(prepare(destination, false))
            .await
            .unwrap_err()
            .to_string()
            .contains("superseded"));
        // An ordinary restore of the winning saved surface remains valid.
        let HostResponse::Prepared { key, .. } =
            relay.call(prepare(original.surface, false)).await.unwrap()
        else {
            panic!("expected prepared");
        };
        commit_ready(&relay, key).await;
        let restored = AgentViewOwner {
            key,
            surface: original.surface,
        };
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .view_owner,
            Some(restored)
        );
        relay.call(HostRequest::Detach { key }).await.unwrap();
        // Opening a different surface from Background requires explicit GUI admission.
        let HostResponse::Prepared { key, .. } =
            relay.call(prepare(destination, true)).await.unwrap()
        else {
            panic!("expected prepared");
        };
        let HostResponse::Attached { frame, .. } = relay
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize::default(),
            })
            .await
            .unwrap()
        else {
            panic!("expected attached");
        };
        let ready = |surface| HostRequest::GuiViewReady {
            key,
            surface,
            sequence: frame.sequence,
            relay_pid: std::process::id(),
            relay_start: flowmux_procmon::process_start_time(std::process::id()).unwrap(),
        };
        assert!(gui.call(ready(original.surface)).await.is_err());
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .view_owner,
            Some(restored)
        );
        assert!(relay
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence
            })
            .await
            .is_err());
        fixture.prepare_gui_view(key, destination).await;
        gui.call(ready(destination)).await.unwrap();
        let winner = AgentViewOwner {
            key,
            surface: destination,
        };
        // This precedes any location report or GUI save.
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .view_owner,
            Some(winner)
        );
        relay.call(HostRequest::Detach { key }).await.unwrap();
        assert!(relay
            .call(prepare(original.surface, false))
            .await
            .unwrap_err()
            .to_string()
            .contains("superseded"));
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .attachment
            .is_none());
        let HostResponse::Prepared { key, .. } =
            relay.call(prepare(original.surface, true)).await.unwrap()
        else {
            panic!("expected prepared");
        };
        relay.call(HostRequest::AbortAttach { key }).await.unwrap();
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .view_owner,
            Some(winner)
        );
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
    }

    #[tokio::test]
    async fn gui_attachment_requires_management_at_prepare_commit_and_ready() {
        let fixture = Fixture::new().await;
        let old = fixture.client(ClientRole::Relay).await;
        let agent = fixture
            .launch_agent(
                &old,
                "stty -echo; while IFS= read -r line; do printf 'ACK:%s\\n' \"$line\"; done",
            )
            .await;
        let new = fixture.client(ClientRole::Relay).await;
        let mut request = HostRequest::PrepareAttach {
            instance: agent.instance,
            epoch: agent.epoch,
            request_id: Uuid::new_v4(),
            view: None,
            surface: Some(flowmux_core::SurfaceId::new()),
            require_gui: true,
            gui_ready: false,
            replace: None,
        };
        assert!(new.call(request.clone()).await.is_err());
        // A rejected preparation must not reserve a lease or change ownership.
        let old_key = attach(&old, &agent).await;
        let gui = fixture.client(ClientRole::Gui).await;
        let HostRequest::PrepareAttach { replace, .. } = &mut request else {
            unreachable!()
        };
        *replace = Some(old_key);
        let HostResponse::Prepared { key, .. } = new.call(request).await.unwrap() else {
            panic!("expected prepared");
        };
        drop(gui);
        timeout(Duration::from_secs(2), async {
            while fixture
                .host
                .registry()
                .connections
                .values()
                .any(|role| *role == ClientRole::Gui)
            {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let commit = HostRequest::CommitAttach {
            key,
            size: TerminalSize { rows: 8, cols: 80 },
        };
        assert!(new.call(commit.clone()).await.is_err());
        old.call(HostRequest::Input {
            key: old_key,
            sequence: 1,
            data: b"old owner preserved\n".to_vec(),
        })
        .await
        .unwrap();
        wait_text(&old, old_key, "ACK:old owner preserved").await;
        let gui = fixture.client(ClientRole::Gui).await;
        let HostResponse::Attached { frame, .. } = new.call(commit).await.unwrap() else {
            panic!("expected attached");
        };
        drop(gui);
        timeout(Duration::from_secs(2), async {
            while fixture
                .host
                .registry()
                .connections
                .values()
                .any(|role| *role == ClientRole::Gui)
            {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(new
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence
            })
            .await
            .is_err());
        old.call(HostRequest::Input {
            key: old_key,
            sequence: 2,
            data: b"owner survives lost management\n".to_vec(),
        })
        .await
        .unwrap();
        wait_text(&old, old_key, "ACK:owner survives lost management").await;
        let _gui = fixture.client(ClientRole::Gui).await;
        commit_ready(&new, key).await;
        new.call(HostRequest::Input {
            key,
            sequence: 1,
            data: b"same execution\n".to_vec(),
        })
        .await
        .unwrap();
        wait_text(&new, key, "ACK:same execution").await;
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
    }

    #[tokio::test]
    async fn attachment_move_commits_only_after_prepare_and_abort_preserves_owner() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agent = fixture
            .launch_agent(
                &gui,
                "stty -echo; while IFS= read -r line; do printf '%s\\n' \"$line\"; done",
            )
            .await;
        let old = fixture.client(ClientRole::Relay).await;
        let new = fixture.client(ClientRole::Relay).await;
        let key = attach(&old, &agent).await;
        let report = view_report(key);
        gui.call(HostRequest::ReportViews {
            views: vec![report.clone()],
        })
        .await
        .unwrap();
        assert!(new
            .call(HostRequest::PrepareAttach {
                instance: agent.instance,
                epoch: agent.epoch,
                request_id: Uuid::new_v4(),
                view: None,
                surface: None,
                require_gui: false,
                gui_ready: false,
                replace: None
            })
            .await
            .is_err());
        let request = HostRequest::PrepareAttach {
            instance: agent.instance,
            epoch: agent.epoch,
            request_id: Uuid::new_v4(),
            view: None,
            surface: None,
            require_gui: false,
            gui_ready: false,
            replace: Some(key),
        };
        let HostResponse::Prepared { key: pending, .. } = new.call(request.clone()).await.unwrap()
        else {
            panic!("expected prepared")
        };
        assert!(
            matches!(new.call(request.clone()).await.unwrap(), HostResponse::Prepared { key: duplicate, .. } if duplicate == pending)
        );
        let mut changed = request;
        let HostRequest::PrepareAttach { replace, .. } = &mut changed else {
            unreachable!()
        };
        *replace = None;
        assert!(new.call(changed).await.is_err());
        new.call(HostRequest::CommitAttach {
            key: pending,
            size: TerminalSize { rows: 12, cols: 40 },
        })
        .await
        .unwrap();
        // A destination that has not written its snapshot must not revoke the source.
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.view,
            Some(report.location.clone())
        );
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .attachment
                .as_ref()
                .unwrap()
                .key,
            key
        );
        new.call(HostRequest::Resize {
            key: pending,
            size: TerminalSize { rows: 16, cols: 60 },
        })
        .await
        .unwrap();
        let HostResponse::Frame { frame } = old
            .call(HostRequest::Frame {
                key,
                after: 0,
                offset: 0,
            })
            .await
            .unwrap()
        else {
            panic!("expected frame")
        };
        assert_eq!(frame.size, TerminalSize { rows: 8, cols: 80 });
        old.call(HostRequest::Input {
            key,
            sequence: 1,
            data: b"old still owns input\n".to_vec(),
        })
        .await
        .unwrap();
        assert!(new
            .call(HostRequest::Input {
                key: pending,
                sequence: 1,
                data: b"too early\n".to_vec()
            })
            .await
            .is_err());
        new.call(HostRequest::AbortAttach { key: pending })
            .await
            .unwrap();
        old.call(HostRequest::Input {
            key,
            sequence: 2,
            data: b"abort preserved input\n".to_vec(),
        })
        .await
        .unwrap();
        let pending = prepare(&new, &agent, Some(key)).await;
        let commit = HostRequest::CommitAttach {
            key: pending,
            size: TerminalSize { rows: 16, cols: 60 },
        };
        new.call(commit.clone()).await.unwrap();
        let HostResponse::Attached { frame, .. } = new.call(commit).await.unwrap() else {
            panic!("expected attached")
        };
        assert!(new
            .call(HostRequest::ViewReady {
                key: pending,
                sequence: u64::MAX
            })
            .await
            .is_err());
        old.call(HostRequest::Input {
            key,
            sequence: 3,
            data: b"still owns input before ACK\n".to_vec(),
        })
        .await
        .unwrap();
        new.call(HostRequest::ViewReady {
            key: pending,
            sequence: frame.sequence,
        })
        .await
        .unwrap();
        assert!(old
            .call(HostRequest::Input {
                key,
                sequence: 4,
                data: b"old owner revoked\n".to_vec()
            })
            .await
            .is_err());
        new.call(HostRequest::Input {
            key: pending,
            sequence: 1,
            data: b"new owner\n".to_vec(),
        })
        .await
        .unwrap();
        let data = wait_text(&new, pending, "new owner").await;
        assert!(!data.contains("too early") && !data.contains("old owner revoked"));
        let HostResponse::Frame { frame } = new
            .call(HostRequest::Frame {
                key: pending,
                after: 0,
                offset: 0,
            })
            .await
            .unwrap()
        else {
            panic!("expected frame")
        };
        assert_eq!(frame.size, TerminalSize { rows: 16, cols: 60 });
        for request in [
            HostRequest::Detach { key },
            HostRequest::Resize {
                key,
                size: TerminalSize::default(),
            },
        ] {
            assert!(old.call(request).await.is_err());
        }
        assert_eq!(
            flowmux_procmon::process_start_time(agent.pid.unwrap()),
            agent.process_start
        );
    }

    #[tokio::test]
    async fn replacement_ready_rejects_detached_source_and_stopping_execution() {
        let fixture = Fixture::new().await;
        let old = fixture.client(ClientRole::Relay).await;
        let new = fixture.client(ClientRole::Relay).await;
        let agent = fixture
            .launch_agent(
                &old,
                "trap '' TERM; printf TRANSFER_READY; while :; do sleep 1; done",
            )
            .await;
        let old_key = attach(&old, &agent).await;
        wait_text(&old, old_key, "TRANSFER_READY").await;
        let key = prepare(&new, &agent, Some(old_key)).await;
        let HostResponse::Attached { frame, .. } = new
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize::default(),
            })
            .await
            .unwrap()
        else {
            panic!("expected attached")
        };
        old.call(HostRequest::Detach { key: old_key })
            .await
            .unwrap();
        assert!(new
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence
            })
            .await
            .is_err());
        assert!(new
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize::default()
            })
            .await
            .is_err());
        assert!(fixture.host.registry().entries[&agent.instance]
            .agent
            .attachment
            .is_none());
        new.call(HostRequest::AbortAttach { key }).await.unwrap();
        let old_key = attach(&old, &agent).await;
        let key = prepare(&new, &agent, Some(old_key)).await;
        let HostResponse::Attached { frame, .. } = new
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize::default(),
            })
            .await
            .unwrap()
        else {
            panic!("expected attached")
        };
        old.call(HostRequest::Terminate {
            instance: agent.instance,
            epoch: agent.epoch,
            mode: TerminateMode::Terminate,
        })
        .await
        .unwrap();
        assert!(new
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence
            })
            .await
            .is_err());
        new.call(HostRequest::AbortAttach { key }).await.unwrap();
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .attachment
                .as_ref()
                .unwrap()
                .key,
            old_key
        );
    }

    #[tokio::test]
    async fn synchronized_output_expires_without_more_bytes_and_flushes_before_final_frame() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let reader = fixture.client(ClientRole::Observer).await;
        let agent = fixture
            .launch_agent(&gui, r"printf '\033[?2026hTIMEOUT_VISIBLE'; sleep 30")
            .await;
        let key = attach(&relay, &agent).await;
        wait_text(&reader, key, "TIMEOUT_VISIBLE").await;
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );

        let agent = fixture
            .launch_agent(
                &gui,
                r"printf READY; while [ ! -e final-gate ]; do sleep 0.01; done; printf '\033[?2026hFINAL_VISIBLE'",
            )
            .await;
        let key = attach(&relay, &agent).await;
        wait_text(&reader, key, "READY").await;
        std::fs::write(fixture._directory.path().join("final-gate"), b"go").unwrap();
        timeout(Duration::from_secs(4), async {
            loop {
                if fixture.host.registry().entries[&agent.instance].agent.state
                    == ProcessState::Exited
                {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(snapshot(&reader, key).await.contains("FINAL_VISIBLE"));
        assert!(!fixture.host.registry().entries[&agent.instance].is_reaped());
        drop(relay);
        timeout(Duration::from_secs(3), async {
            while !fixture.host.registry().entries[&agent.instance].is_reaped() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("relay EOF must release the completed frame");
    }

    #[tokio::test]
    async fn query_replies_survive_a_full_input_queue_without_replaying_queries_to_views() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agent = fixture
            .launch_agent(
                &gui,
                r#"
            stty raw -echo
            printf READY
            while [ ! -e query-gate ]; do sleep 0.01; done
            (i=0; while [ "$i" -lt 65536 ]; do printf '\033[6n'; i=$((i+1)); done) &
            sleep 1
            head -c 655360 >/dev/null
            wait
            printf QUERY_DRAINED
            sleep 30
        "#,
            )
            .await;
        let relay = fixture.client(ClientRole::Relay).await;
        let reader = fixture.client(ClientRole::Observer).await;
        let key = attach(&relay, &agent).await;
        wait_text(&reader, key, "READY").await;
        for sequence in 1..=16 {
            relay
                .call(HostRequest::Input {
                    key,
                    sequence,
                    data: vec![b'x'; MAX_INPUT_BYTES],
                })
                .await
                .unwrap();
        }
        // Start queries only after all input was accepted, even on a busy runner.
        std::fs::write(fixture._directory.path().join("query-gate"), b"go").unwrap();
        timeout(Duration::from_secs(12), async {
            loop {
                let screen = snapshot(&reader, key).await;
                assert!(!screen.contains("\x1b[6n"));
                if screen.contains("QUERY_DRAINED") {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("all accepted input and all query replies must reach the provider");
    }

    #[tokio::test]
    async fn view_colors_answer_provider_color_queries_only_for_the_current_lease() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agent = fixture
            .launch_agent(
                &gui,
                r#"
            stty raw -echo
            printf READY
            while [ ! -e color-gate ]; do sleep 0.01; done
            printf '\033]11;?\007'
            reply=$(dd bs=1 count=24 2>/dev/null | tr '\033\007' 'EB')
            printf 'GOT[%s]' "$reply"
            sleep 30
        "#,
            )
            .await;
        let relay = fixture.client(ClientRole::Relay).await;
        let reader = fixture.client(ClientRole::Observer).await;
        let key = attach(&relay, &agent).await;
        wait_text(&reader, key, "READY").await;
        let colors = TerminalColors {
            foreground: [0x65, 0x7b, 0x83],
            background: [0xfd, 0xf6, 0xe3],
            palette: None,
        };
        let stale = AttachmentKey {
            lease: Uuid::new_v4(),
            ..key
        };
        let dark = TerminalColors {
            background: [1, 2, 3],
            ..colors
        };
        for (client, key) in [(&relay, stale), (&reader, key)] {
            assert!(client
                .call(HostRequest::ViewColors { key, colors: dark })
                .await
                .is_err());
        }
        relay
            .call(HostRequest::ViewColors { key, colors })
            .await
            .unwrap();
        std::fs::write(fixture._directory.path().join("color-gate"), b"go").unwrap();
        wait_text(&reader, key, "GOT[E]11;rgb:fdfd/f6f6/e3e3B]").await;
    }

    #[tokio::test]
    async fn launch_colors_answer_startup_queries_before_any_view_attaches() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let mut launch = fixture.launch(
            r#"
            stty raw -echo
            printf '\033]11;?\007'
            dd bs=1 count=24 2>/dev/null | tr '\033\007' 'EB' > reply.tmp
            mv reply.tmp reply
            sleep 30
        "#,
        );
        launch.colors = Some(TerminalColors {
            foreground: [0x58, 0x6e, 0x75],
            background: [0xfd, 0xf6, 0xe3],
            palette: None,
        });
        let HostResponse::Launched { agent } =
            gui.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch")
        };
        let reply = fixture._directory.path().join("reply");
        let reply = timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(reply) = std::fs::read_to_string(&reply) {
                    return reply;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the startup query must be answered without a view");
        assert_eq!(reply, "E]11;rgb:fdfd/f6f6/e3e3B");
        let registry = fixture.host.registry();
        assert!(registry.entries[&agent.instance].agent.attachment.is_none());
    }

    #[tokio::test]
    async fn launch_identity_is_idempotent_and_invalid_requests_have_no_process_effects() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let mut launch = fixture.launch("while IFS= read -r line; do :; done");
        let HostResponse::Launched { agent: first } = gui
            .call(HostRequest::Launch {
                launch: launch.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        let HostResponse::Launched { agent: second } = gui
            .call(HostRequest::Launch {
                launch: launch.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(first.instance, second.instance);
        assert_eq!(first.pid, second.pid);
        launch.env.push(("changed".into(), "value".into()));
        assert!(gui.call(HostRequest::Launch { launch }).await.is_err());
        let mut invalid = fixture.launch("printf should-not-start");
        invalid.cwd = fixture._directory.path().join("does-not-exist");
        assert!(gui
            .call(HostRequest::Launch { launch: invalid })
            .await
            .is_err());
        assert_eq!(fixture.host.registry().entries.len(), 1);
    }

    #[tokio::test]
    async fn completed_launches_release_capacity_without_reexecuting_evicted_requests() {
        let fixture = Fixture::new().await;
        let anchor = fixture.launch("sleep 300");
        let first = fixture.host.launch(anchor.clone()).await.unwrap();
        let mut oldest = None;
        let mut latest = None;
        for _ in 0..MAX_ENDED_INSTANCES + MAX_INSTANCES + 2 {
            let launch = fixture.launch("exit 0");
            let HostResponse::Launched { agent } =
                fixture.host.launch(launch.clone()).await.unwrap()
            else {
                panic!()
            };
            timeout(Duration::from_secs(10), async {
                while fixture.host.registry().entries[&agent.instance].agent.state
                    != ProcessState::Exited
                {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            oldest.get_or_insert(launch.clone());
            latest = Some((launch, agent.instance));
            assert!(fixture.host.registry().entries.len() <= MAX_ENDED_INSTANCES + MAX_INSTANCES);
        }
        let count = fixture.host.registry().entries.len();
        assert_eq!(fixture.host.registry().launches.len(), count);
        assert!(fixture.host.registry().expired_launch_ms.is_some());
        assert!(
            matches!(fixture.host.launch(oldest.unwrap()).await, Err(RpcError::InvalidArgument(message)) if message.contains("expired"))
        );
        let count = fixture.host.registry().entries.len();
        let (launch, instance) = latest.unwrap();
        let HostResponse::Launched { agent } = fixture.host.launch(launch).await.unwrap() else {
            panic!()
        };
        assert_eq!(agent.instance, instance);
        assert_eq!(agent.state, ProcessState::Exited);
        assert_eq!(fixture.host.registry().entries.len(), count);
        let HostResponse::Launched { agent: before } = first else {
            panic!()
        };
        let HostResponse::Launched { agent: after } = fixture.host.launch(anchor).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(before.instance, after.instance);
        assert_eq!(before.pid, after.pid);
        assert_eq!(before.process_start, after.process_start);
        assert_eq!(after.state, ProcessState::Running);
    }

    #[tokio::test]
    async fn memory_admission_preserves_receipts_and_retains_budget_until_final_view_release() {
        let fixture = Fixture::new().await;
        let held = fixture
            .host
            .memory
            .clone()
            .try_acquire_many_owned((MEMORY_EXECUTIONS - 1) as u32)
            .unwrap();
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let reader = fixture.client(ClientRole::Observer).await;
        let launch = fixture.launch("printf budget-ready; read finish; printf budget-final");
        let HostResponse::Launched { agent } = fixture.host.launch(launch.clone()).await.unwrap()
        else {
            panic!("expected launch");
        };
        let key = attach(&relay, &agent).await;
        wait_text(&reader, key, "budget-ready").await;
        let refused = fixture.launch("touch must-not-start");
        assert!(matches!(fixture.host.launch(refused.clone()).await,
            Err(RpcError::Busy(message)) if message.contains("memory budget")));
        assert!(!fixture._directory.path().join("must-not-start").exists());
        assert!(!fixture
            .host
            .registry()
            .launches
            .contains_key(&refused.request_id));
        let HostResponse::Launched { agent: replay } = fixture.host.launch(launch).await.unwrap()
        else {
            panic!("expected replay");
        };
        assert_eq!(agent.instance, replay.instance);
        relay
            .call(HostRequest::Input {
                key,
                sequence: 1,
                data: b"\n".to_vec(),
            })
            .await
            .unwrap();
        timeout(Duration::from_secs(4), async {
            while fixture.host.registry().entries[&agent.instance].agent.state
                != ProcessState::Exited
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(fixture.host.registry().entries[&agent.instance]
            .final_frame
            .is_some());
        assert_eq!(fixture.host.memory.available_permits(), 0);
        assert!(matches!(
            fixture.host.launch(refused).await,
            Err(RpcError::Busy(_))
        ));
        wait_text(&reader, key, "budget-final").await;
        relay.call(HostRequest::Detach { key }).await.unwrap();
        timeout(Duration::from_secs(2), async {
            while fixture.host.memory.available_permits() != 1 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let mut invalid = fixture.launch("");
        invalid.argv[0] = "/flowmux-missing-budget-test".into();
        let HostResponse::Launched { agent: failed } = fixture.host.launch(invalid).await.unwrap()
        else {
            panic!("expected failed launch receipt");
        };
        timeout(Duration::from_secs(4), async {
            while fixture.host.memory.available_permits() != 1 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            fixture.host.registry().entries[&failed.instance]
                .agent
                .state,
            ProcessState::Exited
        );
        assert_ne!(
            fixture.host.registry().entries[&failed.instance]
                .agent
                .exit_status,
            Some(0)
        );
        assert_eq!(fixture.host.memory.available_permits(), 1);
        let resumed = fixture.launch_agent(&gui, "read finish").await;
        assert_eq!(resumed.state, ProcessState::Running);
        drop(held);
    }

    #[tokio::test]
    async fn a_future_request_does_not_block_fresh_launches_after_clock_correction() {
        let fixture = Fixture::new().await;
        let mut launch = fixture.launch("sleep 30");
        launch.request_id = Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            chrono::Utc::now().timestamp() as u64 + 600,
            0,
        ));
        let rejected_id = launch.request_id;
        assert!(matches!(
            fixture.host.launch(launch.clone()).await,
            Err(RpcError::InvalidArgument(message)) if message.contains("future")
        ));
        assert!(fixture.host.registry().launches.is_empty());
        launch.request_id = LaunchAgent::new_request_id();
        assert!(launch_millis(launch.request_id) < launch_millis(rejected_id));
        let HostResponse::Launched { agent } = fixture.host.launch(launch.clone()).await.unwrap()
        else {
            panic!("expected a fresh launch");
        };
        let HostResponse::Launched { agent: retry } = fixture.host.launch(launch).await.unwrap()
        else {
            panic!("expected a launch receipt");
        };
        assert_eq!(agent.instance, retry.instance);
        assert_eq!(agent.pid, retry.pid);
        assert_eq!(fixture.host.registry().entries.len(), 1);
    }

    #[tokio::test]
    async fn concurrent_launch_capacity_and_request_identity_remain_enforced() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let agent = fixture.launch_agent(&gui, "sleep 120").await;
        {
            let mut registry = fixture.host.registry();
            for _ in 1..MAX_INSTANCES {
                let mut starting = agent.clone();
                starting.instance = AgentInstanceId::new();
                starting.state = ProcessState::Starting;
                starting.pid = None;
                starting.process_start = None;
                registry
                    .launches
                    .insert(LaunchAgent::new_request_id(), ([0; 32], starting.instance));
                registry.entries.insert(
                    starting.instance,
                    Entry {
                        created: 0,
                        dismissed: false,
                        attachment_gate: Arc::new(tokio::sync::RwLock::new(())),
                        agent: starting,
                        commands: None,
                        output: None,
                        final_frame: None,
                        attachment_connection: None,
                        view_report: None,
                        #[cfg(target_os = "linux")]
                        cgroup_dir: None,
                    },
                );
            }
        }
        assert!(matches!(
            fixture.host.launch(fixture.launch("exit 0")).await,
            Err(RpcError::Busy(_))
        ));
        let mut invalid = fixture.launch("exit 0");
        invalid.request_id = Uuid::new_v4();
        assert!(matches!(
            fixture.host.launch(invalid).await,
            Err(RpcError::InvalidArgument(_))
        ));
        let mut future = fixture.launch("exit 0");
        future.request_id = Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            chrono::Utc::now().timestamp() as u64 + 120,
            0,
        ));
        assert!(matches!(
            fixture.host.launch(future).await,
            Err(RpcError::InvalidArgument(_))
        ));
        assert_eq!(fixture.host.registry().entries.len(), MAX_INSTANCES);
    }

    #[tokio::test]
    async fn ended_dismissal_preserves_creation_order_history_and_launch_receipts() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let observer = fixture.client(ClientRole::Observer).await;
        let first = fixture.launch_agent(&gui, "read input").await;
        let launch = fixture.launch("exit 0");
        let HostResponse::Launched { agent: second } = gui
            .call(HostRequest::Launch {
                launch: launch.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected launch")
        };
        timeout(Duration::from_secs(4), async {
            while fixture.host.registry().entries[&second.instance]
                .agent
                .state
                != ProcessState::Exited
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let HostResponse::List { agents, .. } = observer.call(HostRequest::List).await.unwrap()
        else {
            panic!("expected list")
        };
        assert_eq!(
            agents
                .iter()
                .map(|agent| agent.instance)
                .collect::<Vec<_>>(),
            [first.instance, second.instance]
        );
        assert!(observer
            .call(HostRequest::DismissEnded {
                instance: first.instance,
                epoch: first.epoch
            })
            .await
            .is_err());
        assert!(observer
            .call(HostRequest::DismissEnded {
                instance: second.instance,
                epoch: Uuid::new_v4()
            })
            .await
            .is_err());
        let history = fixture._directory.path().join("native-history");
        std::fs::write(&history, b"provider conversation").unwrap();
        for _ in 0..2 {
            assert!(matches!(
                observer
                    .call(HostRequest::DismissEnded {
                        instance: second.instance,
                        epoch: second.epoch,
                    })
                    .await
                    .unwrap(),
                HostResponse::Ok
            ));
        }
        let HostResponse::List { agents, .. } = observer.call(HostRequest::List).await.unwrap()
        else {
            panic!("expected list")
        };
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].instance, first.instance);
        let HostResponse::Launched { agent: replay } =
            gui.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected receipt")
        };
        assert_eq!(replay.instance, second.instance);
        assert_eq!(replay.state, ProcessState::Exited);
        assert!(fixture.host.registry().entries[&second.instance].dismissed);
        assert_eq!(std::fs::read(&history).unwrap(), b"provider conversation");
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn unavailable_containment_cancels_gate_before_provider_exec() {
        let fixture = Fixture::new().await;
        assert!(fixture
            .host
            .scope_isolation
            .set(crate::process_scope::ScopeIsolation::Unavailable {
                reason: "fixture unavailable manager".into(),
            })
            .is_ok());
        let gui = fixture.client(ClientRole::Gui).await;
        let HostResponse::Launched { agent } = gui
            .call(HostRequest::Launch {
                launch: fixture.launch("touch must-not-exec"),
            })
            .await
            .unwrap()
        else {
            panic!("expected failed launch receipt")
        };
        assert_eq!(agent.state, ProcessState::Failed);
        assert!(agent
            .error
            .as_deref()
            .unwrap()
            .contains("fixture unavailable manager"));
        assert!(!fixture._directory.path().join("must-not-exec").exists());
        assert_eq!(fixture.host.registry().accepted_launches, 0);
        assert!(fixture.host.registry().entries[&agent.instance]
            .commands
            .is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn surviving_child_can_attach_and_accept_input_after_root_exit() {
        let fixture = Fixture::new().await;
        let provider = fixture._directory.path().join("provider.py");
        std::fs::write(
            &provider,
            r#"import os, signal, sys, tty
signal.signal(signal.SIGHUP, signal.SIG_IGN)
if os.fork(): os._exit(0)
tty.setraw(0)
print('CHILD-READY', flush=True)
for line in sys.stdin:
    print('CHILD-ACK:' + line.strip(), flush=True)
"#,
        )
        .unwrap();
        let gui = fixture.client(ClientRole::Gui).await;
        let mut launch = fixture.launch("");
        launch.argv = vec![
            "/usr/bin/python3".into(),
            "-u".into(),
            provider.to_string_lossy().into_owned(),
        ];
        let HostResponse::Launched { agent } =
            gui.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch");
        };
        timeout(Duration::from_secs(4), async {
            while flowmux_procmon::process_start_time(agent.pid.unwrap()) == agent.process_start {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Let the actor record root_status, while its child's PTY stays live.
        sleep(Duration::from_millis(350)).await;
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );
        let relay = fixture.client(ClientRole::Relay).await;
        let reader = fixture.client(ClientRole::Observer).await;
        for marker in ["first", "reconnected"] {
            let key = attach(&relay, &agent).await;
            wait_text(&reader, key, "CHILD-READY").await;
            relay
                .call(HostRequest::Input {
                    key,
                    sequence: 1,
                    data: format!("{marker}\n").into_bytes(),
                })
                .await
                .unwrap();
            wait_text(&reader, key, &format!("CHILD-ACK:{marker}")).await;
            relay.call(HostRequest::Detach { key }).await.unwrap();
        }
        gui.call(HostRequest::Terminate {
            instance: agent.instance,
            epoch: agent.epoch,
            mode: TerminateMode::Terminate,
        })
        .await
        .unwrap();
        timeout(Duration::from_secs(4), async {
            while fixture.host.registry().entries[&agent.instance].agent.state
                != ProcessState::Exited
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn root_exit_clears_provider_presence_and_publishes_exit_while_children_run() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let directory = fixture._directory.path();
        std::fs::create_dir(directory.join("root-wait")).unwrap();
        std::fs::create_dir(directory.join("child-wait")).unwrap();
        let agent = fixture
            .launch_agent(
                &gui,
                "trap '' HUP; (while [ -d child-wait ]; do sleep 0.01; done) & while [ -d root-wait ]; do sleep 0.01; done; exit 3",
            )
            .await;
        let mut working = flowmux_core::AgentPresence::new(
            "codex",
            flowmux_core::AgentActivity::Running,
            agent.pid,
        );
        working.status = flowmux_core::AgentStatus::Working;
        fixture
            .host
            .registry()
            .entries
            .get_mut(&agent.instance)
            .unwrap()
            .agent
            .presence = Some(working);
        std::fs::remove_dir(directory.join("root-wait")).unwrap();
        timeout(Duration::from_secs(4), async {
            while fixture.host.registry().entries[&agent.instance]
                .agent
                .exit_status
                .is_none()
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("root exit must be published before the execution ends");
        let published = fixture.host.registry().entries[&agent.instance]
            .agent
            .clone();
        assert_eq!(published.state, ProcessState::Running);
        assert!(published.presence.is_none(), "stale provider status");
        std::fs::remove_dir(directory.join("child-wait")).unwrap();
        timeout(Duration::from_secs(4), async {
            while fixture.host.registry().entries[&agent.instance].agent.state
                != ProcessState::Exited
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            fixture.host.registry().entries[&agent.instance]
                .agent
                .exit_status,
            published.exit_status,
            "the ended row keeps the same root status"
        );
    }

    #[tokio::test]
    async fn natural_root_exit_waits_for_owned_background_child_and_reaps_without_idle_timeout() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let child_gate = fixture._directory.path().join("child-wait");
        std::fs::create_dir(&child_gate).unwrap();
        let agent = fixture
            .launch_agent(
                &gui,
                "trap '' HUP; (touch child-ready; while [ -d child-wait ]; do sleep 0.01; done; printf child-finished) & exit 0",
            )
            .await;
        timeout(Duration::from_secs(4), async {
            while !fixture._directory.path().join("child-ready").exists()
                || flowmux_procmon::process_start_time(agent.pid.unwrap()) == agent.process_start
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the child must start and its root must exit before checking preservation");
        assert!(
            fixture.host.registry().entries[&agent.instance]
                .commands
                .is_some(),
            "root exit must preserve the child"
        );
        std::fs::remove_dir(child_gate).unwrap();
        timeout(Duration::from_secs(4), async {
            loop {
                if fixture.host.registry().entries[&agent.instance].agent.state
                    == ProcessState::Exited
                {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(fixture.host.registry().entries[&agent.instance]
            .commands
            .is_none());
    }

    #[tokio::test]
    async fn unviewed_shell_ends_unless_an_agent_runs_inside_it() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let launch = |script: &str| {
            let mut launch = fixture.launch(script);
            launch.shell = true;
            HostRequest::Launch { launch }
        };
        let state = |instance| fixture.host.registry().entries[&instance].agent.state;
        let HostResponse::Launched { agent: idle } =
            gui.call(launch("trap '' TERM; sleep 60")).await.unwrap()
        else {
            panic!("expected launch")
        };
        assert!(idle.shell);
        // The agent is recognised by its process, without any hook.
        std::fs::write(
            fixture._directory.path().join("claude"),
            "import time\ntime.sleep(60)\n",
        )
        .unwrap();
        let HostResponse::Launched { agent: busy } = gui
            .call(launch("python3 ./claude; sleep 60"))
            .await
            .unwrap()
        else {
            panic!("expected launch")
        };
        timeout(Duration::from_secs(10), async {
            while state(idle.instance) != ProcessState::Exited {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a shell without a view or an agent must end");
        assert_eq!(state(busy.instance), ProcessState::Running);
        // Once its agent is gone the shell follows.
        gui.call(HostRequest::Terminate {
            instance: busy.instance,
            epoch: busy.epoch,
            mode: TerminateMode::Terminate,
        })
        .await
        .unwrap();
        timeout(Duration::from_secs(10), async {
            while state(busy.instance) != ProcessState::Exited {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn host_wide_stop_reports_an_execution_that_did_not_take_it() {
        let fixture = Fixture::new().await;
        let relay = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&relay, "sleep 30").await;
        // An execution whose queue stays full.
        let (full, _kept) = mpsc::channel(1);
        full.try_send(Command {
            stop_all: false,
            connection: 0,
            request: HostRequest::List,
            reply: oneshot::channel().0,
        })
        .ok()
        .unwrap();
        let commands = fixture
            .host
            .registry()
            .entries
            .get_mut(&agent.instance)
            .unwrap()
            .commands
            .replace(full);
        let stop = || {
            fixture
                .host
                .request(HostRequest::StopAll { force: false }, 0, None)
        };
        assert!(matches!(stop().await, Err(RpcError::Busy(_))));
        fixture
            .host
            .registry()
            .entries
            .get_mut(&agent.instance)
            .unwrap()
            .commands = commands;
        stop().await.unwrap();
    }

    #[tokio::test]
    async fn a_launch_keeps_its_launcher_file_creation_mask() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        for (name, mask) in [("plain", 0o022), ("group", 0o002)] {
            let mut launch = fixture.launch(&format!("umask > {name}"));
            launch.umask = Some(mask);
            gui.call(HostRequest::Launch { launch }).await.unwrap();
            let file = fixture._directory.path().join(name);
            timeout(Duration::from_secs(10), async {
                while std::fs::read_to_string(&file).is_ok_and(|text| text.is_empty())
                    || !file.exists()
                {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let shown = std::fs::read_to_string(&file).unwrap();
            assert_eq!(u32::from_str_radix(shown.trim(), 8).unwrap(), mask);
        }
        let mut launch = fixture.launch("true");
        launch.umask = Some(0o1000);
        assert!(gui.call(HostRequest::Launch { launch }).await.is_err());
    }

    #[tokio::test]
    async fn host_wide_stop_ends_a_launch_that_is_still_starting() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let launch = fixture.launch("touch started; sleep 30");
        let mut launching =
            tokio::spawn(async move { gui.call(HostRequest::Launch { launch }).await });
        // The entry exists while its process is being prepared.
        let starting = || {
            let registry = fixture.host.registry();
            registry
                .entries
                .values()
                .next()
                .map(|entry| entry.agent.state)
        };
        timeout(Duration::from_secs(5), async {
            while starting().is_none() {
                if launching.is_finished() {
                    panic!("launch ended before Starting: {:?}", (&mut launching).await);
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("launch never entered Starting");
        assert_eq!(starting(), Some(ProcessState::Starting));
        fixture
            .host
            .request(HostRequest::StopAll { force: false }, 0, None)
            .await
            .unwrap();
        let HostResponse::Launched { agent } = launching.await.unwrap().unwrap() else {
            panic!("expected launch result")
        };
        assert_eq!(agent.state, ProcessState::Failed);
        sleep(Duration::from_millis(300)).await;
        assert!(!fixture._directory.path().join("started").exists());
    }

    #[tokio::test]
    async fn closed_terminal_leaves_a_process_that_left_its_session() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let relay = fixture.client(ClientRole::Relay).await;
        let pid_file = fixture._directory.path().join("detached");
        let mut launch = fixture.launch(
            "python3 -c 'import os, time; os.setsid(); open(\"detached\", \"w\").write(str(os.getpid())); time.sleep(30)' & sleep 30",
        );
        launch.shell = true;
        let HostResponse::Launched { agent } =
            gui.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch")
        };
        // A view keeps the shell open until its child has left the session: python can take
        // longer than the unviewed-shell grace to start.
        let key = attach(&relay, &agent).await;
        let detached: i32 = timeout(Duration::from_secs(20), async {
            loop {
                if let Some(pid) = std::fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|pid| pid.parse().ok())
                {
                    break pid;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the detached process must start");
        relay.call(HostRequest::Detach { key }).await.unwrap();
        // Nobody views the shell now: it is closed, and ends although the daemon still runs.
        timeout(Duration::from_secs(20), async {
            while fixture.host.registry().entries[&agent.instance].agent.state
                != ProcessState::Exited
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a closed terminal must not wait for a detached process");
        assert_eq!(
            unsafe { libc::kill(detached, 0) },
            0,
            "detached process survives"
        );
        unsafe { libc::kill(detached, libc::SIGKILL) };
    }

    #[tokio::test]
    async fn shell_follows_its_next_agent_and_offers_force_when_a_stop_is_ignored() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let directory = fixture._directory.path();
        std::fs::write(directory.join("claude"), "import time\ntime.sleep(3)\n").unwrap();
        std::fs::write(
            directory.join("codex"),
            "import signal, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\ntime.sleep(60)\n",
        )
        .unwrap();
        let mut launch = fixture.launch("python3 ./claude; python3 ./codex");
        launch.shell = true;
        let HostResponse::Launched { agent } =
            gui.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch")
        };
        let shown = || {
            fixture.host.registry().entries[&agent.instance]
                .agent
                .clone()
        };
        let name = || shown().presence.map(|presence| presence.name);
        async fn until(ready: impl Fn() -> bool, message: &str) {
            timeout(Duration::from_secs(15), async {
                while !ready() {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect(message)
        }
        // One agent directly after another: neither look finds the shell without an agent.
        until(|| name().as_deref() == Some("claude"), "first agent").await;
        until(|| name().as_deref() == Some("codex"), "second agent").await;
        let terminate = |mode| {
            gui.call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode,
            })
        };
        terminate(TerminateMode::Terminate).await.unwrap();
        until(|| shown().force_terminate_allowed, "force is offered").await;
        // Only the agent was asked to stop; its shell still runs.
        assert_eq!(shown().state, ProcessState::Running);
        terminate(TerminateMode::Force).await.unwrap();
        until(|| shown().presence.is_none(), "forced agent ends").await;
    }

    async fn shell_view(
        fixture: &Fixture,
        script: &str,
        surface: Option<flowmux_core::SurfaceId>,
    ) -> (HostClient, AgentInstance, AttachmentKey, u64) {
        let gui = fixture.client(ClientRole::Gui).await;
        let mut launch = fixture.launch(script);
        launch.shell = true;
        let HostResponse::Launched { agent } =
            gui.call(HostRequest::Launch { launch }).await.unwrap()
        else {
            panic!("expected launch")
        };
        let relay = fixture.client(ClientRole::Relay).await;
        let HostResponse::Prepared { key, .. } = relay
            .call(HostRequest::PrepareAttach {
                instance: agent.instance,
                epoch: agent.epoch,
                request_id: Uuid::new_v4(),
                view: None,
                surface,
                require_gui: surface.is_some(),
                gui_ready: false,
                replace: None,
            })
            .await
            .unwrap()
        else {
            panic!("expected prepared")
        };
        let HostResponse::Attached { frame, .. } = relay
            .call(HostRequest::CommitAttach {
                key,
                size: TerminalSize { rows: 8, cols: 80 },
            })
            .await
            .unwrap()
        else {
            panic!("expected attached");
        };
        relay
            .call(HostRequest::ViewReady {
                key,
                sequence: frame.sequence,
            })
            .await
            .unwrap();
        (relay, *agent, key, frame.sequence)
    }

    #[tokio::test]
    async fn next_frame_waits_for_output_instead_of_polling() {
        let fixture = Fixture::new().await;
        let (relay, agent, key, mut after) =
            shell_view(&fixture, "read line; echo \"GOT_$line\"; sleep 30", None).await;
        let observer = fixture.client(ClientRole::Observer).await;
        // Drain the shell's first output.
        loop {
            let started = Instant::now();
            let HostResponse::Frame { frame } = observer
                .call(HostRequest::NextFrame { key, after })
                .await
                .unwrap()
            else {
                panic!("expected frame")
            };
            if frame.sequence == after {
                // Nothing changed: the Host held the request instead of answering at once.
                assert!(started.elapsed() >= NEXT_FRAME_WAIT - Duration::from_millis(200));
                break;
            }
            after = frame.sequence;
        }
        let waiting = tokio::spawn({
            let observer = fixture.client(ClientRole::Observer).await;
            async move {
                let started = Instant::now();
                let response = observer
                    .call(HostRequest::NextFrame { key, after })
                    .await
                    .unwrap();
                (started.elapsed(), response)
            }
        });
        sleep(Duration::from_millis(300)).await;
        relay
            .call(HostRequest::Input {
                key,
                sequence: 1,
                data: b"hi\n".to_vec(),
            })
            .await
            .unwrap();
        let (waited, response) = timeout(Duration::from_secs(3), waiting)
            .await
            .expect("output wakes a waiting view")
            .unwrap();
        let HostResponse::Frame { frame } = response else {
            panic!("expected frame")
        };
        assert!(frame.sequence > after);
        assert!(waited < NEXT_FRAME_WAIT, "{waited:?}");
        // An ended execution answers a waiting view with its final frame.
        let pending = tokio::spawn({
            let observer = fixture.client(ClientRole::Observer).await;
            let after = frame.sequence;
            async move {
                loop {
                    let HostResponse::Frame { frame } = observer
                        .call(HostRequest::NextFrame { key, after })
                        .await
                        .unwrap()
                    else {
                        panic!("expected frame")
                    };
                    if frame.ended || frame.sequence != after {
                        return frame;
                    }
                }
            }
        });
        fixture
            .client(ClientRole::Gui)
            .await
            .call(HostRequest::Terminate {
                instance: agent.instance,
                epoch: agent.epoch,
                mode: TerminateMode::Force,
            })
            .await
            .unwrap();
        timeout(Duration::from_secs(5), pending)
            .await
            .expect("an ending execution wakes its waiting view")
            .unwrap();
    }

    #[tokio::test]
    async fn a_slow_shell_view_holds_its_program_until_it_takes_the_output() {
        let fixture = Fixture::new().await;
        // Far more output than the redraw limit, then a marker.
        let (relay, agent, key, after) = shell_view(
            &fixture,
            "read go; seq -f 'line %07g padded to make the output larger' 1 120000; echo SEQ_DONE; read done",
            None,
        )
        .await;
        // Output starts once the view is attached, as a shell's does after its tab connects.
        relay
            .call(HostRequest::Input {
                key,
                sequence: 1,
                data: b"go\n".to_vec(),
            })
            .await
            .unwrap();
        sleep(Duration::from_millis(400)).await;
        // The program waits instead of the view falling behind into a redraw.
        let backlog = fixture.host.registry().entries[&agent.instance].agent.state;
        assert_eq!(backlog, ProcessState::Running);
        let mut data = String::new();
        let mut after = after;
        let mut redraws = 0;
        // Read through the lease owner so the IPC idle deadline cannot detach it during a slow run.
        timeout(Duration::from_secs(180), async {
            while !data.trim_end().ends_with("SEQ_DONE") {
                let mut offset = 0;
                loop {
                    let request = if offset == 0 {
                        HostRequest::NextFrame { key, after }
                    } else {
                        HostRequest::Frame { key, after, offset }
                    };
                    let HostResponse::Frame { frame } = relay.call(request).await.unwrap() else {
                        panic!("expected frame")
                    };
                    if frame.offset == 0 && frame.snapshot && frame.sequence != after {
                        redraws += 1;
                    }
                    data.push_str(&frame.data);
                    after = frame.sequence;
                    match frame.next_offset {
                        Some(next) => offset = next,
                        None => break,
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "the view did not finish receiving output ({} bytes, {redraws} redraws)",
                data.len()
            )
        });
        assert_eq!(redraws, 0, "a view that keeps up is never redrawn");
        for line in [1, 60_000, 120_000] {
            assert!(
                data.contains(&format!("line {line:07} padded")),
                "line {line} reached the view"
            );
        }
    }

    #[tokio::test]
    async fn a_stalled_shell_view_releases_its_program() {
        let fixture = Fixture::new().await;
        let marker = fixture._directory.path().join("finished");
        let (_relay, _agent, _key, _) = shell_view(
            &fixture,
            "seq -f 'line %07g padded to make the output larger' 1 120000; touch finished; sleep 30",
            None,
        )
        .await;
        // Nobody takes the output; after the stall limit the program runs on.
        timeout(Duration::from_secs(20), async {
            while !marker.exists() {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("a view that takes nothing must not hold its program forever");
    }

    #[tokio::test]
    async fn window_close_stops_only_the_attachment_confirmed_before_a_move() {
        let fixture = Fixture::new().await;
        let gui = fixture.client(ClientRole::Gui).await;
        let old = fixture.client(ClientRole::Relay).await;
        let new = fixture.client(ClientRole::Relay).await;
        let agent = fixture.launch_agent(&old, "sleep 60").await;
        let key = attach(&old, &agent).await;
        let pending = prepare(&new, &agent, Some(key)).await;
        gui.call(HostRequest::StopViewedAgent { key })
            .await
            .unwrap();
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );
        new.call(HostRequest::AbortAttach { key: pending })
            .await
            .unwrap();
        old.call(HostRequest::Detach { key }).await.unwrap();
        gui.call(HostRequest::StopViewedAgent { key })
            .await
            .unwrap();
        let current = attach(&new, &agent).await;
        gui.call(HostRequest::StopViewedAgent { key })
            .await
            .unwrap();
        assert_eq!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );
        gui.call(HostRequest::StopViewedAgent { key: current })
            .await
            .unwrap();
        assert_ne!(
            fixture.host.registry().entries[&agent.instance].agent.state,
            ProcessState::Running
        );
    }

    #[tokio::test]
    async fn closing_a_terminal_tab_ends_its_shell_now_unless_another_view_or_agent_keeps_it() {
        let fixture = Fixture::new().await;
        let state = |instance| fixture.host.registry().entries[&instance].agent.state;
        let gui = fixture.client(ClientRole::Gui).await;
        let tab = flowmux_core::SurfaceId::new();
        let (relay, agent, key, _) = shell_view(&fixture, "sleep 60", Some(tab)).await;
        let close = |surface| HostRequest::CloseTerminal {
            instance: agent.instance,
            epoch: agent.epoch,
            surface,
        };
        // Another window took the shell over under the same tab id: its relay is not this
        // process's. Closing the old window's tab must leave that window's shell running.
        let relay_connection = connection_id(&relay, ClientRole::Relay).await;
        // A live process that is neither this test nor its ancestors stands in for the
        // other window; PID 1's birth is unreadable on macOS.
        let mut foreign = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let foreign_pid = foreign.id();
        let foreign_birth = timeout(Duration::from_secs(3), async {
            loop {
                if let Some(birth) = flowmux_procmon::process_start_time(foreign_pid) {
                    return birth;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = {
            let mut registry = fixture.host.registry();
            let peer = registry.peers.get_mut(&relay_connection).unwrap();
            let other = Some((foreign_pid, foreign_birth));
            let saved = (peer.identity, peer.parent, peer.grandparent);
            (peer.identity, peer.parent, peer.grandparent) = (other, other, other);
            saved
        };
        gui.call(HostRequest::StopViewedAgent { key })
            .await
            .unwrap();
        gui.call(close(tab)).await.unwrap();
        sleep(Duration::from_millis(500)).await;
        assert_eq!(state(agent.instance), ProcessState::Running);
        {
            let mut registry = fixture.host.registry();
            let peer = registry.peers.get_mut(&relay_connection).unwrap();
            (peer.identity, peer.parent, peer.grandparent) = saved;
        }
        let _ = foreign.kill();
        let _ = foreign.wait();
        // Another tab, such as one in a window the shell has left, does not close it.
        gui.call(close(flowmux_core::SurfaceId::new()))
            .await
            .unwrap();
        sleep(Duration::from_millis(500)).await;
        assert_eq!(state(agent.instance), ProcessState::Running);
        // Its own tab closes it at once, well before the unviewed-shell grace.
        let started = Instant::now();
        gui.call(close(tab)).await.unwrap();
        timeout(Duration::from_secs(8), async {
            while state(agent.instance) != ProcessState::Exited {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("closing the tab ends its shell");
        assert!(started.elapsed() < STOP_GRACE + Duration::from_secs(1));
        // A shell running an agent keeps running; its tab asked about the agent.
        std::fs::write(
            fixture._directory.path().join("claude"),
            "import time\ntime.sleep(60)\n",
        )
        .unwrap();
        let busy_tab = flowmux_core::SurfaceId::new();
        let (_busy_relay, busy, _, _) =
            shell_view(&fixture, "python3 ./claude; sleep 60", Some(busy_tab)).await;
        timeout(Duration::from_secs(10), async {
            while fixture.host.registry().entries[&busy.instance]
                .agent
                .presence
                .is_none()
            {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        gui.call(HostRequest::CloseTerminal {
            instance: busy.instance,
            epoch: busy.epoch,
            surface: busy_tab,
        })
        .await
        .unwrap();
        sleep(Duration::from_millis(800)).await;
        assert_eq!(state(busy.instance), ProcessState::Running);
        // An agent is not a terminal to close this way.
        let other = fixture.client(ClientRole::Relay).await;
        let plain = fixture.launch_agent(&other, "sleep 30").await;
        assert!(gui
            .call(HostRequest::CloseTerminal {
                instance: plain.instance,
                epoch: plain.epoch,
                surface: tab,
            })
            .await
            .is_err());
    }

    #[test]
    fn frame_chunks_are_bounded_utf8_and_assemble_exactly() {
        let data: Arc<str> = Arc::from("한글😀".repeat(FRAME_CHUNK));
        let transfer = Transfer {
            _memory: Arc::new(Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap()),
            sequence: 9,
            snapshot: true,
            size: TerminalSize::default(),
            data: data.clone(),
        };
        let mut assembled = String::new();
        let mut offset = 0;
        loop {
            let frame = transfer.chunk(offset).unwrap();
            assert!(frame.data.len() <= FRAME_CHUNK);
            assembled.push_str(&frame.data);
            let encoded = serde_json::to_vec(&Response::AgentHost {
                response: HostResponse::Frame {
                    frame: frame.clone(),
                },
            })
            .unwrap();
            assert!(encoded.len() < 1024 * 1024);
            if let Some(next) = frame.next_offset {
                offset = next;
            } else {
                break;
            }
        }
        assert_eq!(assembled.as_str(), data.as_ref());
        assert!(transfer.chunk(1).is_err());
    }
}
