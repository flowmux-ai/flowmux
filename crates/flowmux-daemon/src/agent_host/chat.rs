// SPDX-License-Identifier: GPL-3.0-or-later

use crate::chat_runtime::{self, Catalog, Event, Input, Provider, Settings};
use flowmux_core::SurfaceId;
use flowmux_ipc::agent_host::DetachedChat;
use flowmux_state::chat_history::{self, Record, Spent, Store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::oneshot;

/// Maximum events returned in one chat read. A full page can be drained immediately.
pub const READ_BATCH: usize = 64;

#[derive(Serialize, Deserialize)]
pub struct Launch {
    pub provider: Provider,
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub environment: Vec<(String, String)>,
    pub native_id: Option<String>,
    /// The conversation this new chat forks; Claude copies it into `native_id`.
    #[serde(default)]
    pub fork_from: Option<String>,
    /// Where the fork ends: Claude's message or Codex's turn; later ones are left out.
    #[serde(default)]
    pub fork_at: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Attach {
        id: SurfaceId,
        launch: Option<Launch>,
    },
    Read {
        id: SurfaceId,
        after: u64,
    },
    Input {
        id: SurfaceId,
        input: Input,
    },
    /// Whether a running chat resumes the agent session `native_id`, so another agent, such
    /// as a terminal's, does not write it too.
    Holds {
        native_id: String,
    },
    /// The chats whose agent runs while no window shows them, such as one kept running as its
    /// tab closed, so Agent sessions can mark them.
    Detached,
}

#[derive(Serialize, Deserialize)]
pub enum Response {
    Missing,
    Attached {
        sequence: u64,
        through: i64,
        busy: bool,
        catalog: Option<Box<Catalog>>,
        settings: Settings,
        /// The last context use (used, window), so a reattached window shows it.
        #[serde(default)]
        usage: Option<(u64, u64)>,
        /// Seconds the running turn has taken, so its timer continues where it was.
        #[serde(default)]
        elapsed: Option<u64>,
        /// Background agents still running, as last reported, so a transcript rebuilt from the
        /// history keeps them running with their Stop.
        #[serde(default)]
        agents: Vec<chat_history::Work>,
    },
    Events {
        sequence: u64,
        events: Vec<Event>,
        ended: bool,
    },
    /// The reader fell behind the retained events; attach again to reload the
    /// saved history.
    Behind,
    Accepted,
    Holds(bool),
    Detached(Vec<SurfaceId>),
}

#[derive(Default)]
pub(super) struct Chats(Mutex<HashMap<SurfaceId, Chat>>);

struct Chat {
    agent: String,
    cwd: PathBuf,
    owner: Option<u64>,
    input: async_channel::Sender<(Input, oneshot::Sender<Result<(), String>>)>,
    snapshot: Arc<Mutex<Snapshot>>,
}

#[derive(Default)]
struct Snapshot {
    title: Option<String>,
    sequence: u64,
    through: i64,
    catalog: Option<Catalog>,
    settings: Settings,
    started: Option<Instant>,
    usage: Option<(u64, u64)>,
    /// Claude's last message of the running turn, saved with the turn's end.
    checkpoint: Option<String>,
    /// Claude's ID of the message that began the running turn, saved with the turn's end.
    first_message: Option<String>,
    /// What the running turn read, wrote and cost, saved with the turn's end.
    spent: Option<Spent>,
    /// A message was refused for a turn the agent began itself; its refusal is already shown.
    refused: bool,
    /// Records wait to be saved; the chat said so once.
    unsaved: bool,
    /// Where the running turn's records begin, to join its streamed text once it ends.
    turn_from: Option<i64>,
    /// The event sequence when the running turn began.
    turn_sequence: u64,
    /// Attachments made within these sequences may have loaded records that joining a
    /// turn's streamed text has since rewritten.
    rewritten: std::ops::Range<u64>,
    /// The sequence the current attachment began at.
    attached: u64,
    /// The agent's session, which no other chat may resume while this one runs.
    native_id: Option<String>,
    /// Background agents still running, by work ID, as last reported.
    agents: HashMap<String, chat_history::Work>,
    events: VecDeque<Event>,
    ended: bool,
    /// How far the attached window has read the events.
    delivered: u64,
}

impl Chats {
    /// Whether a chat runs, or one that ended still has its last events for the window
    /// attached to it: the Host stays until that window has read how its chat ended.
    pub(super) fn has_live_chats(&self) -> bool {
        self.0.lock().unwrap().values().any(|chat| {
            !chat.input.is_closed()
                || (chat.owner.is_some() && {
                    let snapshot = chat.snapshot.lock().unwrap();
                    snapshot.ended && snapshot.delivered < snapshot.sequence
                })
        })
    }

    pub(super) fn detached(&self) -> Vec<DetachedChat> {
        let chats = self.0.lock().unwrap();
        let mut detached: Vec<_> = chats
            .iter()
            .filter(|(_, chat)| chat.owner.is_none() && !chat.input.is_closed())
            .map(|(&id, chat)| DetachedChat {
                id,
                agent: chat.agent.clone(),
                cwd: chat.cwd.clone(),
                title: chat
                    .snapshot
                    .lock()
                    .unwrap()
                    .title
                    .clone()
                    .unwrap_or_default(),
            })
            .collect();
        detached.sort_by_key(|chat| chat.id.0);
        detached
    }

    pub(super) fn disconnect(&self, connection: u64) {
        let mut chats = self.0.lock().unwrap();
        for chat in chats
            .values_mut()
            .filter(|chat| chat.owner == Some(connection))
        {
            chat.owner = None;
        }
        chats.retain(|_, chat| chat.owner.is_some() || !chat.input.is_closed());
    }

    /// Whether the chat `id` has a running agent here.
    pub(super) fn running(&self, id: SurfaceId) -> bool {
        self.0
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|chat| !chat.input.is_closed())
    }

    pub(super) fn stop(&self) {
        for chat in self.0.lock().unwrap().values() {
            chat.input.close();
        }
    }

    pub(super) async fn request(
        &self,
        connection: u64,
        request: Request,
    ) -> anyhow::Result<Response> {
        match request {
            Request::Attach { id, launch } => {
                let mut chats = self.0.lock().unwrap();
                if chats.get(&id).is_some_and(|chat| chat.input.is_closed()) {
                    chats.remove(&id);
                }
                // Ended chats a window still holds do not count; only running ones do.
                let running = chats
                    .values()
                    .filter(|chat| !chat.input.is_closed())
                    .count();
                anyhow::ensure!(
                    chats.contains_key(&id) || launch.is_none() || running < 32,
                    "32 chats are already running. A chat tab closed during a turn keeps running until the turn ends, and one kept running shows Running in Agent sessions. Open one you no longer need from Agent sessions, end it, then try again."
                );
                // One agent at a time resumes a session, so two chats never write one
                // conversation. A fork copies its source into a session of its own instead.
                if let Some(session) = launch
                    .as_ref()
                    .filter(|launch| !chats.contains_key(&id) && launch.fork_from.is_none())
                    .and_then(|launch| launch.native_id.as_deref())
                {
                    anyhow::ensure!(
                        !chats.values().any(|chat| {
                            !chat.input.is_closed()
                                && chat.snapshot.lock().unwrap().native_id.as_deref()
                                    == Some(session)
                        }),
                        "This session is already open in another chat."
                    );
                }
                if let std::collections::hash_map::Entry::Vacant(slot) = chats.entry(id) {
                    let Some(launch) = launch else {
                        return Ok(Response::Missing);
                    };
                    anyhow::ensure!(
                        launch.program.is_absolute() && launch.cwd.is_absolute(),
                        "Invalid chat launch paths"
                    );
                    let (input, receiver) = async_channel::bounded(16);
                    let lock = chat_history::lock(id)?;
                    let mut store = Store::open()?;
                    // A history saved before streamed pieces were joined is joined once now.
                    if let Err(error) = store.compact_texts(id, 0) {
                        tracing::warn!(%error, "unable to compact the chat history");
                    }
                    // Restore the last selection; an elevated access mode asks again.
                    let settings = Settings {
                        confirmed_access: false,
                        ..store.settings(id).ok().flatten().unwrap_or_default()
                    };
                    let snapshot = Arc::new(Mutex::new(Snapshot {
                        through: store.last_record(id)?,
                        title: store.title(id).ok().flatten(),
                        usage: store.usage(id).ok().flatten(),
                        settings,
                        // A fork's session is its own once it reports it.
                        native_id: launch
                            .native_id
                            .clone()
                            .filter(|_| launch.fork_from.is_none()),
                        ..Snapshot::default()
                    }));
                    slot.insert(Chat {
                        agent: launch.provider.name().to_owned(),
                        cwd: launch.cwd.clone(),
                        owner: None,
                        input,
                        snapshot: snapshot.clone(),
                    });
                    tokio::spawn(run(id, launch, receiver, snapshot, store, lock));
                }
                let chat = chats.get_mut(&id).unwrap();
                anyhow::ensure!(
                    chat.owner.is_none_or(|owner| owner == connection),
                    "This chat is already open in another window"
                );
                chat.owner = Some(connection);
                let mut snapshot = chat.snapshot.lock().unwrap();
                snapshot.attached = snapshot.sequence;
                Ok(Response::Attached {
                    sequence: snapshot.sequence,
                    through: snapshot.through,
                    busy: snapshot.started.is_some(),
                    catalog: snapshot.catalog.clone().map(Box::new),
                    settings: snapshot.settings.clone(),
                    usage: snapshot.usage,
                    elapsed: snapshot.started.map(|started| started.elapsed().as_secs()),
                    agents: snapshot.agents.values().cloned().collect(),
                })
            }
            Request::Read { id, after } => {
                let chats = self.0.lock().unwrap();
                let Some(chat) = chats.get(&id) else {
                    return Ok(Response::Missing);
                };
                anyhow::ensure!(chat.owner == Some(connection), "Chat attachment has ended");
                let mut snapshot = chat.snapshot.lock().unwrap();
                let first = snapshot.sequence - snapshot.events.len() as u64;
                // An attachment made during a turn whose text has since been joined may hold
                // that text already; it attaches again rather than read it twice.
                if !(first..=snapshot.sequence).contains(&after)
                    || snapshot.rewritten.contains(&snapshot.attached)
                {
                    return Ok(Response::Behind);
                }
                let events: Vec<_> = snapshot
                    .events
                    .iter()
                    .skip((after - first) as usize)
                    .take(READ_BATCH)
                    .cloned()
                    .collect();
                let sequence = after + events.len() as u64;
                snapshot.delivered = snapshot.delivered.max(sequence);
                Ok(Response::Events {
                    sequence,
                    events,
                    ended: snapshot.ended && sequence == snapshot.sequence,
                })
            }
            Request::Holds { native_id } => Ok(Response::Holds(
                self.0.lock().unwrap().values().any(|chat| {
                    !chat.input.is_closed()
                        && chat.snapshot.lock().unwrap().native_id.as_deref()
                            == Some(native_id.as_str())
                }),
            )),
            Request::Detached => Ok(Response::Detached(
                self.detached().into_iter().map(|chat| chat.id).collect(),
            )),
            Request::Input { id, input } => {
                let sender = {
                    let chats = self.0.lock().unwrap();
                    let chat = chats
                        .get(&id)
                        .ok_or_else(|| anyhow::anyhow!("Chat session has ended"))?;
                    anyhow::ensure!(chat.owner == Some(connection), "Chat attachment has ended");
                    chat.input.clone()
                };
                let (reply, result) = oneshot::channel();
                sender
                    .try_send((input, reply))
                    .map_err(|_| anyhow::anyhow!("Chat is unavailable or busy"))?;
                result.await?.map_err(anyhow::Error::msg)?;
                Ok(Response::Accepted)
            }
        }
    }
}

async fn run(
    id: SurfaceId,
    launch: Launch,
    input: async_channel::Receiver<(Input, oneshot::Sender<Result<(), String>>)>,
    shared: Arc<Mutex<Snapshot>>,
    mut store: Store,
    _lock: flowmux_state::InstanceLock,
) {
    let Launch {
        provider,
        program,
        cwd,
        environment,
        native_id,
        fork_from,
        fork_at,
    } = launch;
    let (commands, events, provider_task) = chat_runtime::start(
        &tokio::runtime::Handle::current(),
        provider,
        program,
        cwd.clone(),
        environment,
        native_id,
        chat_runtime::Fork {
            from: fork_from,
            at: fork_at,
        },
    );
    // Records a busy or failing history could not take yet; each later save tries them first,
    // so a moment the database is locked does not end the chat.
    let mut unsaved: Vec<Record> = Vec::new();
    // The chat's tab closed during a turn: the chat ends when the turn does.
    let mut end_after_turn = false;
    let save = |store: &mut Store,
                state: &mut Snapshot,
                unsaved: &mut Vec<Record>,
                record|
     -> Result<(), String> {
        let begins = matches!(record, Record::Begin { steer: false, .. });
        let ends = matches!(record, Record::Finished { .. });
        unsaved.push(record);
        let saved = store
            .append(id, provider.name(), &cwd, unsaved)
            .map_err(|err| err.to_string());
        if saved.is_ok() {
            unsaved.clear();
            if std::mem::take(&mut state.unsaved) {
                state.push(Event::Notice(String::new()));
            }
            state.through = store.last_record(id).map_err(|err| err.to_string())?;
            if begins {
                if state.title.is_none() {
                    state.title = store.title(id).ok().flatten();
                }
                state.turn_from = Some(state.through);
                state.turn_sequence = state.sequence;
            }
            // A finished turn's streamed pieces join into one record per message.
            if ends {
                let (from, began) = match state.turn_from.take() {
                    Some(from) => (from, Some(state.turn_sequence)),
                    None => (0, None),
                };
                match store.compact_texts(id, from) {
                    Ok(()) => state.rewrote_turn(began),
                    Err(error) => tracing::warn!(%error, "unable to compact the chat history"),
                }
            }
        }
        saved
    };
    // Says once that the history is behind, and keeps the chat going.
    let behind = |state: &mut Snapshot, error: String| {
        if !std::mem::replace(&mut state.unsaved, true) {
            state.push(Event::Notice(format!(
                "Could not save chat history: {error}. Flowmux tries again with the next update."
            )));
        }
    };
    loop {
        tokio::select! {
            // A turn the agent began itself is recorded before the next message is accepted.
            biased;
            event = events.recv() => {
                let Ok(event) = event else { break };
                let is_offline = matches!(event, Event::Offline(_));
                let ends_turn = matches!(event, Event::Finished { .. } | Event::Rejected(_));
                let mut state = shared.lock().unwrap();
                let finish = |state: &mut Snapshot, status: &str, detail| {
                    state.agents.retain(|_, work| work.agent.is_some());
                    let checkpoint = state.checkpoint.take();
                    let first = state.first_message.take();
                    let spent = state.spent.take();
                    state.started.take().map(|start| Record::Finished {
                        verifications: Vec::new(),
                        status: status.to_owned(), detail, elapsed: start.elapsed().as_secs(),
                        checkpoint, start: first, spent,
                    })
                };
                let record = match &event {
                    Event::Checkpoint(checkpoint) => {state.checkpoint = Some(checkpoint.clone()); None}
                    Event::Started(id) => {state.first_message.get_or_insert_with(|| id.clone()); None}
                    Event::Spent { input, output, cost } => {
                        state.spent = Some(Spent { input: *input, output: *output, cost: *cost });
                        None
                    }
                    Event::Ready(catalog) => {state.catalog = Some(catalog.clone()); None}
                    Event::Usage { used, window } => {
                        state.usage = Some((*used, *window));
                        if let Err(error) = store.save_usage(id, (*used, *window)) {
                            tracing::warn!(%error, "unable to save chat context use");
                        }
                        None
                    }
                    Event::Session(native_id) => {
                        state.native_id = Some(native_id.clone());
                        Some(Record::Session { native_id: native_id.clone() })
                    }
                    Event::Text { id, kind, text, append, parent } => Some(Record::Text {
                        id: id.clone(), kind: *kind, text: text.clone(), append: *append,
                        parent: parent.clone(),
                    }),
                    Event::Work(work) => {
                        state.track_agent(work);
                        Some(Record::Work(work.clone()))
                    }
                    Event::Output(_) => None,
                    // A message accepted in the instant before this arrived holds the turn; the
                    // runtime rejects it. End that message's turn now, so the agent's turn shows
                    // as its own and the chat restores the message for sending again.
                    Event::Began { message } => {
                        if state.started.is_some() {
                            let refusal = chat_runtime::OWN_TURN_REFUSAL.to_owned();
                            if let Some(record) = finish(&mut state, "Not sent", Some(refusal.clone())) {
                                if let Err(error) = save(&mut store, &mut state, &mut unsaved, record) {
                                    behind(&mut state, error);
                                }
                            }
                            state.push(Event::Rejected(refusal));
                            state.refused = true;
                        }
                        state.started = Some(Instant::now());
                        Some(Record::Begin {
                            prompt: message.text.clone(), images: Vec::new(), steer: false,
                            at: Some(chrono::Utc::now().timestamp_millis()),
                            own: true,
                        })
                    }
                    Event::Rejected(_) if std::mem::take(&mut state.refused) => continue,
                    Event::Steered { message } => Some(Record::Begin {
                        prompt: message.text.clone(), images: message.images.clone(), steer: true,
                        at: Some(chrono::Utc::now().timestamp_millis()),
                        own: false,
                    }),
                    Event::Prompt(prompt) => Some(Record::Prompt(prompt.clone())),
                    Event::PromptResolved { id, label, answers } => Some(Record::Resolved {
                        id: id.clone(), label: label.clone(), answers: answers.clone(),
                    }),
                    Event::Finished { status, detail } => finish(&mut state, status, detail.clone()),
                    Event::Rejected(error) => finish(&mut state, "Not sent", Some(error.clone())),
                    Event::Offline(error) => finish(&mut state, "Disconnected", Some(error.clone())),
                    _ => None,
                };
                if let Some(record) = record {
                    if let Err(error) = save(&mut store, &mut state, &mut unsaved, record) {
                        behind(&mut state, error);
                    }
                }
                state.push(event);
                if is_offline || (end_after_turn && ends_turn && state.started.is_none()) { break; }
            }
            next = input.recv() => {
                let Ok((next, reply)) = next else { break };
                if matches!(next, Input::End) {
                    let _ = reply.send(Ok(()));
                    break;
                }
                if matches!(next, Input::EndAfterTurn) {
                    let _ = reply.send(Ok(()));
                    if shared.lock().unwrap().started.is_none() {
                        break;
                    }
                    end_after_turn = true;
                    continue;
                }
                let accepted = (|| {
                    let mut state = shared.lock().unwrap();
                    if commands.is_closed() || commands.is_full() {
                        return Err("Agent is unavailable or busy".into());
                    }
                    if let Input::Send { message, settings } = &next {
                        if state.started.is_some() || state.catalog.is_none() {
                            return Err("Chat is not ready to start another turn".into());
                        }
                        // A message whose start cannot be saved is not sent, so it can be sent again.
                        save(&mut store, &mut state, &mut unsaved, Record::Begin {
                            prompt: message.text.clone(), images: message.images.clone(), steer: false,
                            at: Some(chrono::Utc::now().timestamp_millis()),
                            own: false,
                        }).inspect_err(|_| { unsaved.pop(); })?;
                        state.started = Some(Instant::now());
                        state.first_message = None;
                        state.spent = None;
                        state.settings = settings.clone();
                        // A plan turn's read-only access is not the chat's selection.
                        if !settings.plan {
                            let saved = Settings { confirmed_access: false, ..settings.clone() };
                            if let Err(error) = store.save_settings(id, &saved) {
                                tracing::warn!(%error, "unable to save chat settings");
                            }
                        }
                    }
                    commands.try_send(next).map_err(|_| "Agent is unavailable or busy".into())
                })();
                let _ = reply.send(accepted);
            }
        }
    }
    drop(commands);
    drop(events);
    let _ = provider_task.await;
    let mut state = shared.lock().unwrap();
    if let Some(started) = state.started.take() {
        let status = "Interrupted".to_owned();
        let record = Record::Finished {
            verifications: Vec::new(),
            status: status.clone(),
            detail: None,
            elapsed: started.elapsed().as_secs(),
            checkpoint: state.checkpoint.take(),
            start: state.first_message.take(),
            spent: state.spent.take(),
        };
        if let Err(error) = save(&mut store, &mut state, &mut unsaved, record) {
            state.push(Event::Offline(format!(
                "Could not save chat history: {error}"
            )));
        } else {
            state.push(Event::Finished {
                status,
                detail: None,
            });
        }
    }
    state.ended = true;
}

impl Snapshot {
    /// Keeps `work` while it is a background agent or command that still runs. A turn's end
    /// drops its other steps; the runtime then reports the commands that run on.
    fn track_agent(&mut self, work: &chat_history::Work) {
        // An agent on a thread of its own, such as Codex's, runs on past its parent's turn too.
        let background = (work.parent.is_none()
            && work.agent.as_ref().is_none_or(|agent| agent.background))
            || work.agent.as_ref().is_some_and(|agent| agent.stoppable);
        if work.running && background {
            self.agents.insert(work.id.clone(), work.clone());
        } else {
            self.agents.remove(&work.id);
        }
    }

    /// Marks the attachments whose loaded records joining a turn's streamed text, before its
    /// end is pushed, may have rewritten. An attachment at the turn's first sequence loaded
    /// none of its pieces; one made while idle lands there and reads on. Without a known
    /// start, every attachment so far attaches again.
    fn rewrote_turn(&mut self, began: Option<u64>) {
        self.rewritten = began.map_or(0, |began| began + 1)..self.sequence + 1;
    }

    fn push(&mut self, event: Event) {
        if self.events.len() == 256 {
            self.events.pop_front();
        }
        self.events.push_back(event);
        self.sequence += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chat_attachment_does_not_own_the_execution() {
        let chats = Chats::default();
        let id = SurfaceId::new();
        let (input, receiver) = async_channel::bounded(1);
        let mut snapshot = Snapshot {
            started: Some(Instant::now()),
            usage: Some((40_642, 1_000_000)),
            ..Snapshot::default()
        };
        snapshot.push(Event::Notice("Retained".into()));
        chats.0.lock().unwrap().insert(
            id,
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: None,
                input,
                snapshot: Arc::new(Mutex::new(snapshot)),
            },
        );
        let attach = || Request::Attach { id, launch: None };
        assert!(matches!(
            chats.request(1, attach()).await.unwrap(),
            Response::Attached {
                sequence: 1,
                busy: true,
                ..
            }
        ));
        assert!(chats.request(2, attach()).await.is_err());
        chats.disconnect(1);
        assert!(chats.has_live_chats());
        assert!(!receiver.is_closed());
        assert!(matches!(
            chats.request(2, attach()).await.unwrap(),
            Response::Attached {
                sequence: 1,
                busy: true,
                usage: Some((40_642, 1_000_000)),
                ..
            }
        ));
        chats.stop();
        assert!(receiver.is_closed());
    }

    /// An attachment made during a turn that has since joined its streamed text attaches
    /// again, once; an earlier one reads on.
    #[tokio::test]
    async fn an_attachment_from_before_a_rewrite_attaches_again() {
        let chats = Chats::default();
        let id = SurfaceId::new();
        let (input, _receiver) = async_channel::bounded(1);
        let mut snapshot = Snapshot::default();
        for _ in 0..6 {
            snapshot.push(Event::Notice(String::new()));
        }
        let snapshot = Arc::new(Mutex::new(snapshot));
        chats.0.lock().unwrap().insert(
            id,
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: None,
                input,
                snapshot: snapshot.clone(),
            },
        );
        let Response::Attached { sequence, .. } = chats
            .request(1, Request::Attach { id, launch: None })
            .await
            .unwrap()
        else {
            panic!("expected an attachment");
        };
        let read = || Request::Read {
            id,
            after: sequence,
        };
        snapshot.lock().unwrap().rewritten = 0..3;
        assert!(matches!(
            chats.request(1, read()).await.unwrap(),
            Response::Events { .. }
        ));
        // The turn began at 4 and joined its text with the event after 6.
        {
            let mut snapshot = snapshot.lock().unwrap();
            snapshot.rewritten = 4..7;
            snapshot.push(Event::Notice(String::new()));
        }
        assert!(matches!(
            chats.request(1, read()).await.unwrap(),
            Response::Behind
        ));
        let Response::Attached { sequence, .. } = chats
            .request(1, Request::Attach { id, launch: None })
            .await
            .unwrap()
        else {
            panic!("expected an attachment");
        };
        assert!(matches!(
            chats
                .request(
                    1,
                    Request::Read {
                        id,
                        after: sequence
                    }
                )
                .await
                .unwrap(),
            Response::Events { .. }
        ));
    }

    /// A window that attached while the chat was idle read the whole next turn as events, so
    /// joining that turn's text does not send it to attach again; one that attached during
    /// the turn does.
    #[tokio::test]
    async fn an_attachment_made_while_idle_reads_on_after_the_turn() {
        let chats = Chats::default();
        let id = SurfaceId::new();
        let (input, _receiver) = async_channel::bounded(1);
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        chats.0.lock().unwrap().insert(
            id,
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: None,
                input,
                snapshot: snapshot.clone(),
            },
        );
        let attach = || async {
            let Response::Attached { sequence, .. } = chats
                .request(1, Request::Attach { id, launch: None })
                .await
                .unwrap()
            else {
                panic!("expected an attachment");
            };
            sequence
        };
        let turn = |snapshot: &Mutex<Snapshot>| {
            let mut snapshot = snapshot.lock().unwrap();
            let began = snapshot.sequence;
            for _ in 0..3 {
                snapshot.push(Event::Notice(String::new()));
            }
            snapshot.rewrote_turn(Some(began));
            snapshot.push(Event::Notice(String::new()));
        };
        let read = |after| Request::Read { id, after };

        let idle = attach().await;
        turn(&snapshot);
        assert!(matches!(
            chats.request(1, read(idle)).await.unwrap(),
            Response::Events { .. }
        ));

        snapshot.lock().unwrap().push(Event::Notice(String::new()));
        let during = attach().await;
        {
            let mut snapshot = snapshot.lock().unwrap();
            snapshot.rewrote_turn(Some(during - 1));
            snapshot.push(Event::Notice(String::new()));
        }
        assert!(matches!(
            chats.request(1, read(during)).await.unwrap(),
            Response::Behind
        ));
    }

    /// Only a running chat that no window shows counts as detached.
    #[tokio::test]
    async fn detached_lists_running_chats_no_window_shows() {
        let chats = Chats::default();
        // A window shows the first chat; the second runs on its own; the third has ended.
        let mut ids = Vec::new();
        let mut running = Vec::new();
        for (owner, runs) in [(Some(1), true), (None, true), (None, false)] {
            let (input, receiver) = async_channel::bounded(1);
            if runs {
                running.push(receiver);
            }
            let id = SurfaceId::new();
            chats.0.lock().unwrap().insert(
                id,
                Chat {
                    agent: "Claude".into(),
                    cwd: "/tmp".into(),
                    owner,
                    input,
                    snapshot: Arc::default(),
                },
            );
            ids.push(id);
        }
        let Response::Detached(detached) = chats.request(2, Request::Detached).await.unwrap()
        else {
            panic!("unexpected response");
        };
        assert_eq!(detached, vec![ids[1]]);
    }

    /// Chats that ended but a window still holds leave room for new ones.
    #[tokio::test]
    async fn ended_chats_do_not_count_toward_the_limit() {
        let chats = Chats::default();
        for _ in 0..32 {
            let (input, receiver) = async_channel::bounded(1);
            drop(receiver);
            chats.0.lock().unwrap().insert(
                SurfaceId::new(),
                Chat {
                    agent: "Claude".into(),
                    cwd: "/tmp".into(),
                    owner: Some(1),
                    input,
                    snapshot: Arc::default(),
                },
            );
        }
        let launch = Launch {
            provider: Provider::Codex,
            program: "relative".into(),
            cwd: "/".into(),
            environment: Vec::new(),
            native_id: None,
            fork_from: None,
            fork_at: None,
        };
        let error = chats
            .request(
                1,
                Request::Attach {
                    id: SurfaceId::new(),
                    launch: Some(launch),
                },
            )
            .await
            .err()
            .expect("the relative program is refused");
        // It got past the limit to the launch's own check.
        assert!(
            error.to_string().contains("Invalid chat launch paths"),
            "{error}"
        );
    }

    /// A second chat cannot resume a session another running chat has.
    #[tokio::test]
    async fn two_chats_do_not_resume_one_session() {
        let chats = Chats::default();
        let (input, _receiver) = async_channel::bounded(1);
        let snapshot = Snapshot {
            native_id: Some("session".into()),
            ..Snapshot::default()
        };
        chats.0.lock().unwrap().insert(
            SurfaceId::new(),
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: None,
                input,
                snapshot: Arc::new(Mutex::new(snapshot)),
            },
        );
        let launch = Launch {
            provider: Provider::Codex,
            program: "/bin/cat".into(),
            cwd: "/".into(),
            environment: Vec::new(),
            native_id: Some("session".into()),
            fork_from: None,
            fork_at: None,
        };
        let error = chats
            .request(
                1,
                Request::Attach {
                    id: SurfaceId::new(),
                    launch: Some(launch),
                },
            )
            .await
            .err()
            .expect("a second resume is refused");
        assert!(error.to_string().contains("already open in another chat"));
        // A fork of that session copies it into its own, so it is not refused for it.
        let fork = Launch {
            provider: Provider::Codex,
            program: "relative".into(),
            cwd: "/".into(),
            environment: Vec::new(),
            native_id: Some("session".into()),
            fork_from: Some("session".into()),
            fork_at: None,
        };
        let error = chats
            .request(
                1,
                Request::Attach {
                    id: SurfaceId::new(),
                    launch: Some(fork),
                },
            )
            .await
            .err()
            .expect("the relative program is refused");
        assert!(
            error.to_string().contains("Invalid chat launch paths"),
            "{error}"
        );
    }

    /// The Host stays while the attached window has not read how its chat ended, so it does
    /// not stop first and leave the window a broken connection instead.
    #[tokio::test]
    async fn an_ended_chat_keeps_the_host_until_its_end_is_read() {
        let chats = Chats::default();
        let id = SurfaceId::new();
        let (input, receiver) = async_channel::bounded(1);
        drop(receiver);
        let mut snapshot = Snapshot {
            ended: true,
            ..Snapshot::default()
        };
        snapshot.push(Event::Detached);
        chats.0.lock().unwrap().insert(
            id,
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: Some(1),
                input,
                snapshot: Arc::new(Mutex::new(snapshot)),
            },
        );
        assert!(chats.has_live_chats());
        let Response::Events { ended, .. } = chats
            .request(1, Request::Read { id, after: 0 })
            .await
            .unwrap()
        else {
            panic!("expected the chat's events");
        };
        assert!(ended);
        assert!(!chats.has_live_chats());
    }

    /// Another window asks whether a running chat holds a session before resuming it.
    #[tokio::test]
    async fn a_running_chats_session_is_held() {
        let chats = Chats::default();
        let (input, _receiver) = async_channel::bounded(1);
        let snapshot = Snapshot {
            native_id: Some("session".into()),
            ..Snapshot::default()
        };
        chats.0.lock().unwrap().insert(
            SurfaceId::new(),
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: Some(1),
                input,
                snapshot: Arc::new(Mutex::new(snapshot)),
            },
        );
        let holds = |native_id: &str| Request::Holds {
            native_id: native_id.into(),
        };
        assert!(matches!(
            chats.request(2, holds("session")).await.unwrap(),
            Response::Holds(true)
        ));
        assert!(matches!(
            chats.request(2, holds("other")).await.unwrap(),
            Response::Holds(false)
        ));
    }

    /// A reattached window learns which background agents still run, and only those.
    #[tokio::test]
    async fn attaching_reports_the_background_agents_still_running() {
        let chats = Chats::default();
        let id = SurfaceId::new();
        let (input, _receiver) = async_channel::bounded(1);
        let mut snapshot = Snapshot::default();
        let agent = |id: &str, running| chat_history::Work {
            id: id.into(),
            title: String::new(),
            detail: String::new(),
            running,
            failed: false,
            read: false,
            changes: Vec::new(),
            check: None,
            parent: None,
            agent: Some(Box::new(chat_history::Subagent {
                background: true,
                ..Default::default()
            })),
        };
        snapshot.track_agent(&agent("a", true));
        snapshot.track_agent(&agent("b", true));
        snapshot.track_agent(&agent("b", false));
        // A command running in the background is kept too; a subagent's own step is not.
        let mut command = agent("c", true);
        command.agent = None;
        snapshot.track_agent(&command);
        let mut nested = agent("d", true);
        nested.parent = Some("a".into());
        snapshot.track_agent(&nested);
        // An agent on a thread of its own runs on past its turn, nested or not.
        let mut threaded = agent("e", true);
        threaded.parent = Some("a".into());
        if let Some(agent) = threaded.agent.as_mut() {
            agent.background = false;
            agent.stoppable = true;
        }
        snapshot.track_agent(&threaded);
        chats.0.lock().unwrap().insert(
            id,
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: None,
                input,
                snapshot: Arc::new(Mutex::new(snapshot)),
            },
        );
        let Response::Attached { agents, .. } = chats
            .request(1, Request::Attach { id, launch: None })
            .await
            .unwrap()
        else {
            panic!("expected an attachment");
        };
        let running: Vec<_> = agents.iter().map(|work| work.id.as_str()).collect();
        let mut running = running;
        running.sort_unstable();
        assert_eq!(running, ["a", "c", "e"]);
    }

    #[tokio::test]
    async fn a_reader_behind_the_retained_events_is_told_to_reattach() {
        let chats = Chats::default();
        let id = SurfaceId::new();
        let (input, _receiver) = async_channel::bounded(1);
        let mut snapshot = Snapshot::default();
        for index in 0..300 {
            snapshot.push(Event::Notice(index.to_string()));
        }
        chats.0.lock().unwrap().insert(
            id,
            Chat {
                agent: "Claude".into(),
                cwd: "/tmp".into(),
                owner: Some(1),
                input,
                snapshot: Arc::new(Mutex::new(snapshot)),
            },
        );
        let read = |after| Request::Read { id, after };
        assert!(matches!(
            chats.request(1, read(10)).await.unwrap(),
            Response::Behind
        ));
        let Response::Events {
            sequence, events, ..
        } = chats.request(1, read(44)).await.unwrap()
        else {
            panic!("expected events");
        };
        assert_eq!((sequence, events.len()), (108, 64));
    }
}
