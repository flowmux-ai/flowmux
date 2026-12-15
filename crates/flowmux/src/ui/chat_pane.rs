// SPDX-License-Identifier: GPL-3.0-or-later

mod commands;
mod context;
mod control;
mod decorate;
mod drafts;
mod mentions;
mod orchestrator;
mod pastes;
mod rewind;
mod transcript;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use flowmux_core::{AgentActivity, AgentPresence, PaneId, SurfaceId};
use flowmux_state::chat_history;
use gtk::glib;

use super::chat_runtime::{
    self as runtime, Catalog, Event, Input, Menu, Message, Provider, Settings,
};
use super::pane_terminal::PaneCallbacks;
pub(super) use orchestrator::OrchestratorPickers;
use transcript::{label, Transcript};

const MAX_QUEUED: usize = 32;
const STEER_PENDING: &str = "Another message is joining the turn; this one follows it.";

/// Another open agent a chat's `@` mention can name: a chat tab or a terminal agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatPeer {
    pub surface: SurfaceId,
    /// What follows the `@`, such as `codex` or `claude-2`.
    pub name: String,
    /// The agent, its workspace and tab, and its state.
    pub label: String,
}

/// Lists each agent `(surface, agent name, label)` for mentions under its agent's name in lower
/// case; [`name_peers`] then numbers the agents that share one.
pub(crate) fn peers(agents: Vec<(SurfaceId, String, String)>) -> Vec<ChatPeer> {
    agents
        .into_iter()
        .map(|(surface, agent, label)| {
            let name: String = agent
                .to_lowercase()
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { '-' })
                .collect();
            let name = name.trim_matches('-');
            ChatPeer {
                surface,
                name: if name.is_empty() { "agent" } else { name }.into(),
                label,
            }
        })
        .collect()
}

/// Numbers the agents of `fresh` that share a name. An agent listed before keeps the name it
/// had, so a mention typed then still reaches it after another agent closes.
fn name_peers(mut fresh: Vec<ChatPeer>, previous: &[ChatPeer]) -> Vec<ChatPeer> {
    let bases: Vec<String> = fresh.iter().map(|peer| peer.name.clone()).collect();
    let mut names: Vec<Option<String>> = fresh
        .iter()
        .map(|peer| {
            previous
                .iter()
                .find(|old| old.surface == peer.surface)
                .map(|old| old.name.clone())
        })
        .collect();
    for (at, base) in bases.iter().enumerate() {
        if names[at].is_some() {
            continue;
        }
        let taken = |name: &str| names.iter().flatten().any(|taken| taken == name);
        let shared = bases.iter().filter(|other| *other == base).count() > 1;
        let name = if !shared && !taken(base) {
            base.clone()
        } else {
            (1..)
                .map(|number| format!("{base}-{number}"))
                .find(|name| !taken(name))
                .unwrap()
        };
        names[at] = Some(name);
    }
    for (peer, name) in fresh.iter_mut().zip(names) {
        peer.name = name.unwrap_or_default();
    }
    fresh
}

/// What a mentioned agent receives: the message, who sent it, and how to answer.
fn peer_message(text: &str, agent: &str, chat: SurfaceId) -> String {
    format!(
        "{text}\n\n— Sent from a {agent} chat in Flowmux, which mentioned you. To answer there, run: flowmux chat send --surface {chat} \"<your answer>\""
    )
}

/// What turns left out of the loaded transcript read, wrote and cost; `None` for nothing.
fn spent_totals(spent: &chat_history::Spent) -> Option<(u64, u64, Option<f64>)> {
    (spent.input + spent.output > 0 || spent.cost.is_some()).then_some((
        spent.input,
        spent.output,
        spent.cost,
    ))
}

/// Starts macOS Dictation in the focused composer; it types what the user says.
#[cfg(target_os = "macos")]
fn start_dictation() -> bool {
    let Some(main) = objc2::MainThreadMarker::new() else {
        return false;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(main);
    // SAFETY: a nil target sends the standard Edit menu action through the responder chain.
    unsafe { app.sendAction_to_from(objc2::sel!(startDictation:), None, None) }
}

#[cfg(not(target_os = "macos"))]
fn start_dictation() -> bool {
    false
}

/// What the chat says about the account's usage limit: that it is reached, or nearly, and
/// when it resets. Nothing while there is room.
fn limit_notice(reached: bool, used: Option<u8>, resets_at: Option<i64>) -> Option<String> {
    let reset = resets_at
        .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
        .map(|at| {
            let at = at.with_timezone(&chrono::Local);
            if at.date_naive() == chrono::Local::now().date_naive() {
                format!(" It resets at {}.", at.format("%H:%M"))
            } else {
                format!(" It resets on {}.", at.format("%b %-d at %H:%M"))
            }
        })
        .unwrap_or_default();
    if reached {
        Some(format!("The usage limit is reached.{reset}"))
    } else {
        used.filter(|used| *used >= 90)
            .map(|used| format!("{used}% of the usage limit is used.{reset}"))
    }
}

#[cfg(test)]
mod limit_tests {
    use super::limit_notice;

    #[test]
    fn the_limit_is_told_when_reached_or_nearly() {
        assert!(limit_notice(false, Some(50), None).is_none());
        assert_eq!(
            limit_notice(false, Some(93), None).as_deref(),
            Some("93% of the usage limit is used.")
        );
        let reset = chrono::Local::now().timestamp() + 60;
        assert!(limit_notice(true, None, Some(reset))
            .is_some_and(|notice| notice.starts_with("The usage limit is reached. It resets ")));
    }
}

/// A message that hands this conversation to another agent: what the user asked and what
/// `from` answered, the latest kept when it is long.
fn hand_off_text(records: &[chat_history::Record], from: &str) -> Option<String> {
    const LIMIT: usize = 48 * 1024;
    let mut blocks: Vec<String> = Vec::new();
    let mut answers = HashMap::new();
    for record in records {
        match record {
            chat_history::Record::Begin { prompt, .. } if !prompt.trim().is_empty() => {
                answers.clear();
                blocks.push(format!("**You:** {}", prompt.trim()));
            }
            chat_history::Record::Text {
                id,
                kind: chat_history::TextKind::Answer,
                text,
                append,
                parent: None,
            } => {
                let index = *answers.entry(id.clone()).or_insert_with(|| {
                    blocks.push(format!("**{from}:** "));
                    blocks.len() - 1
                });
                if !append {
                    blocks[index] = format!("**{from}:** ");
                }
                blocks[index].push_str(text);
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        return None;
    }
    // The latest exchanges matter most; earlier ones give way.
    let mut kept = Vec::new();
    let mut size = 0;
    for block in blocks.iter().rev() {
        size += block.len() + 2;
        if size > LIMIT && !kept.is_empty() {
            break;
        }
        kept.push(block.as_str());
    }
    kept.reverse();
    Some(format!(
        "Continue this conversation, which I had with {from}. Here is what was said:\n\n{}\n\nContinue from where it stopped.",
        kept.join("\n\n")
    ))
}

/// The question of a `/side` or `/btw` message, asked beside the conversation.
fn side_question(provider: Option<Provider>, message: &Message) -> Option<Message> {
    if !matches!(provider, Some(Provider::Claude | Provider::Codex)) {
        return None;
    }
    let (name, question) = commands::parse(&message.text)?;
    (matches!(name, "side" | "btw") && !question.trim().is_empty()).then(|| Message {
        text: question.trim().to_owned(),
        images: message.images.clone(),
    })
}

fn is_clear(message: &Message) -> bool {
    message.images.is_empty() && commands::parse(&message.text) == Some(("clear", ""))
}

/// Whether a submitted message started a turn or waits in the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Submitted {
    Sent,
    Queued,
}
/// The composer's maximum width in `adw::Clamp` units (sp).
pub(crate) const COMPOSER_MAX_WIDTH: i32 = 1092;

struct QueuedPrompt {
    id: u64,
    message: Message,
    settings: Settings,
    /// Sent from `flowmux chat send`: a failure never moves it into the user's draft.
    external: bool,
}

struct QueueEdit {
    id: u64,
    draft: Composed,
}

/// The composer's text with each paste at its character offset in it, so pasted text
/// stays a chip when the composer is filled again.
#[derive(Clone, Default)]
struct Composed {
    text: String,
    pastes: Vec<(i32, pastes::Content)>,
}

impl Composed {
    /// Puts `message` before this, on lines of its own, with its images after its text.
    fn prepend(&mut self, message: &Message) {
        let mut text = message.text.clone();
        let images_at = text.chars().count() as i32;
        if !text.is_empty() && !self.text.is_empty() {
            text.push_str("\n\n");
        }
        let shift = text.chars().count() as i32;
        self.pastes = message
            .images
            .iter()
            .map(|id| (images_at, pastes::Content::Image(id.clone())))
            .chain(
                self.pastes
                    .drain(..)
                    .map(|(at, content)| (at + shift, content)),
            )
            .collect();
        text.push_str(&self.text);
        self.text = text;
    }
}

struct PromptRecall {
    position: transcript::PromptPosition,
    draft: Composed,
    cursor: i32,
    menu_dismissed: bool,
}

#[derive(Clone)]
pub(crate) struct ChatPane {
    pub root: gtk::Box,
    ui: Rc<ChatUi>,
}

struct ChatUi {
    pane: Cell<PaneId>,
    /// The tab showing this chat, which can differ from its history when it moves.
    surface: Cell<SurfaceId>,
    history_id: SurfaceId,
    loading_history: Cell<bool>,
    /// Earlier turns are being read from the saved history.
    loading_earlier: Cell<bool>,
    /// A transcript event arrived during the disk read, so its result may be stale.
    earlier_changed: Cell<bool>,
    resume_pending: Cell<bool>,
    startup_settings: RefCell<Option<Settings>>,
    native_id: RefCell<Option<String>>,
    cwd: PathBuf,
    provider: Option<Provider>,
    runtime: Option<tokio::runtime::Handle>,
    commands: RefCell<Option<async_channel::Sender<Input>>>,
    connecting: Cell<bool>,
    ready: Cell<bool>,
    busy: Cell<bool>,
    stopping: Cell<bool>,
    activity: Cell<Option<AgentActivity>>,
    activity_changed: Rc<RefCell<dyn FnMut(PaneId)>>,
    confirmed_access: RefCell<Option<String>>,
    last_message: RefCell<Option<Message>>,
    queue: RefCell<VecDeque<QueuedPrompt>>,
    dock: Dock,
    next_queue_id: Cell<u64>,
    queue_paused: Cell<bool>,
    queue_edit: RefCell<Option<QueueEdit>>,
    steering: Cell<Option<u64>>,
    /// A steer an attachment found unsettled, whose outcome may still arrive.
    unsettled_steer: Cell<Option<u64>>,
    /// Messages like the pending steer that the running turn already had when it was sent.
    steer_seen: Cell<usize>,
    /// A Continue sent once the usage limit resets, until something else goes first.
    continue_timer: Cell<Option<glib::SourceId>>,
    /// The Agent Host ended this chat's execution, so nothing runs it until it connects.
    ended: Cell<bool>,
    /// Asked to send now while another steer awaited its answer; it steers after that one.
    steer_next: Cell<Option<u64>>,
    /// The settings the running turn started with.
    turn_settings: RefCell<Option<Settings>>,
    queue_panel: gtk::Box,
    queue_title: gtk::Label,
    queue_rows: gtk::Box,
    catalog: RefCell<Catalog>,
    updating_options: Cell<bool>,
    focus_cb: Rc<RefCell<dyn FnMut(PaneId)>>,
    read_options: Rc<dyn Fn() -> flowmux_config::options::Options>,
    /// Permission requests the experimental option answered, by ID with the chosen label,
    /// until the Agent Host confirms the answer.
    allowed: RefCell<HashMap<String, String>>,
    restart_cb: Rc<RefCell<dyn FnMut(super::pane_terminal::ChatRestart)>>,
    titled_cb: Rc<RefCell<dyn FnMut(PaneId, SurfaceId, String)>>,
    /// The window's other agents, for `@` mentions, and when they were listed.
    peers: RefCell<Rc<Vec<ChatPeer>>>,
    peers_listed: Cell<Option<std::time::Instant>>,
    listing_peers: Cell<bool>,
    peers_cb: Rc<dyn Fn(SurfaceId) -> Option<tokio::sync::oneshot::Receiver<Vec<ChatPeer>>>>,
    send_to_peer_cb:
        Rc<dyn Fn(SurfaceId, String) -> Option<tokio::sync::oneshot::Receiver<Result<(), String>>>>,
    root: glib::WeakRef<gtk::Box>,
    status: gtk::Label,
    notice: gtk::Label,
    model: Choices,
    orchestrator: OrchestratorPickers,
    access: Choices,
    effort: Choices,
    speed: Choices,
    plan: gtk::ToggleButton,
    end: gtk::Button,
    fork: gtk::Button,
    details: gtk::MenuButton,
    settings_summary: gtk::Label,
    composer: gtk::TextView,
    pastes: pastes::Pastes,
    pasting_image: Cell<bool>,
    /// Saves the draft shortly after typing stops.
    draft_save: Cell<Option<glib::SourceId>>,
    /// The working folder's paths for `@` mentions, listed when the first mention is typed.
    files: RefCell<Option<Rc<Vec<String>>>>,
    listing_files: Cell<bool>,
    /// When the folder was last listed; an older list is listed again as the user types.
    files_listed: Cell<Option<std::time::Instant>>,
    /// Lets `&self` methods start work that outlives the call.
    this: RefCell<std::rc::Weak<ChatUi>>,
    recall: RefCell<Option<PromptRecall>>,
    send: gtk::Button,
    working: gtk::Spinner,
    context: context::ContextGauge,
    transcript: Transcript,
    menu: commands::Menu,
    /// The draft the command menu was closed for; typing reopens it.
    menu_dismissed: RefCell<Option<String>>,
    continue_cb: Rc<RefCell<dyn FnMut(PaneId, String, PathBuf, String)>>,
    /// What runs once the chat's execution has ended, such as continuing in a terminal.
    after_end: RefCell<Option<Box<dyn FnOnce()>>>,
    /// What the user chose for this chat as its workspace began to close: end it (`true`)
    /// or keep it running. Applied when the tab closes; a cancelled close forgets it.
    close_choice: Cell<Option<bool>>,
    /// The rewind that waits for Claude to rewind its file changes.
    rewinding: RefCell<Option<(usize, rewind::Plan)>>,
}

impl ChatPane {
    pub fn new(
        pane: PaneId,
        history_id: SurfaceId,
        agent: &str,
        cwd: PathBuf,
        callbacks: &PaneCallbacks,
    ) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_widget_name("flowmux-chat");
        root.add_css_class("view");
        let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // The composer and queue can overflow without raising the split's minimum width.
        let frame = gtk::ScrolledWindow::builder()
            .child(&layout)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .overlay_scrolling(false)
            .build();
        root.append(&frame);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("flowmux-chat-header");
        header.set_margin_start(8);
        header.set_margin_end(8);
        header.set_margin_top(6);
        header.set_margin_bottom(6);
        let path = label(&cwd.to_string_lossy());
        path.set_wrap(false);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        path.set_hexpand(true);
        path.set_tooltip_text(Some(&cwd.to_string_lossy()));
        header.append(&path);
        let status = label("");
        status.add_css_class("dim-label");
        status.set_wrap(false);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status.set_max_width_chars(22);
        header.append(&status);
        layout.append(&header);

        let queue_title = label("");
        queue_title.add_css_class("dim-label");
        queue_title.add_css_class("caption");
        let queue_rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let queue_panel = gtk::Box::new(gtk::Orientation::Vertical, 2);
        queue_panel.set_visible(false);
        queue_panel.set_margin_start(8);
        queue_panel.set_margin_end(8);
        queue_panel.set_margin_top(6);
        queue_panel.append(&queue_title);
        queue_panel.append(
            &gtk::ScrolledWindow::builder()
                .child(&queue_rows)
                .max_content_height(144)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .build(),
        );
        let queue_clamp = adw::Clamp::new();
        queue_clamp.set_maximum_size(COMPOSER_MAX_WIDTH);
        queue_clamp.set_child(Some(&queue_panel));

        let transcript = Transcript::new(cwd.clone(), history_id);
        header.append(&transcript.outline);
        // The command menu floats over the conversation, just above the composer.
        let menu = commands::Menu::new(agent);
        let stage = gtk::Overlay::new();
        stage.set_vexpand(true);
        stage.set_child(Some(&transcript.root));
        stage.add_overlay(&menu.root);
        layout.append(&stage);
        // Queued messages sit with the composer that sends them.
        layout.append(&queue_clamp);
        let composer = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .accepts_tab(false)
            .build();
        composer.set_widget_name("flowmux-chat-composer");
        super::popover_pos::keep_text_menu_clicks(&composer);
        composer.update_property(&[gtk::accessible::Property::Label("Chat message")]);
        let editor = gtk::ScrolledWindow::builder()
            .child(&composer)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(48)
            .max_content_height(144)
            .build();
        // The composer grows upward with its text to a third of the chat's height, then scrolls.
        frame.vadjustment().connect_changed({
            let editor = editor.downgrade();
            move |adjustment| {
                if let Some(editor) = editor.upgrade() {
                    let max = (adjustment.page_size() as i32 / 3).max(editor.min_content_height());
                    if editor.max_content_height() != max {
                        editor.set_max_content_height(max);
                    }
                }
            }
        });
        let compose = gtk::Overlay::new();
        compose.set_child(Some(&editor));
        let placeholder = label("Message…   / for commands");
        placeholder.add_css_class("dim-label");
        placeholder.set_halign(gtk::Align::Start);
        placeholder.set_valign(gtk::Align::Start);
        placeholder.set_margin_start(10);
        placeholder.set_margin_top(8);
        placeholder.set_can_target(false);
        compose.add_overlay(&placeholder);
        let notice = label("");
        notice.set_visible(false);
        notice.add_css_class("error");
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        controls.add_css_class("flowmux-chat-controls");
        let model = Choices::new("Model");
        let access = Choices::new("Access");
        let effort = Choices::new("Reasoning intensity");
        let speed = Choices::new("Speed");
        let plan = gtk::ToggleButton::with_label("Plan");
        plan.set_tooltip_text(Some("Prepare plans with read-only access until turned off"));
        let options = gtk::Box::new(gtk::Orientation::Vertical, 6);
        options.set_margin_start(6);
        options.set_margin_end(6);
        options.set_margin_top(6);
        options.set_margin_bottom(6);
        options.append(&model.section);
        let orchestrator = OrchestratorPickers::new(&options);
        options.append(&effort.section);
        options.append(&speed.section);
        options.append(&access.section);
        options.append(&plan);
        let fresh = gtk::Button::with_label("New conversation");
        fresh.set_tooltip_text(Some(
            "Start over in this pane with the same agent and settings",
        ));
        options.append(&fresh);
        let fork = gtk::Button::with_label("Fork conversation");
        fork.set_tooltip_text(Some(
            "Continue this conversation in a new tab; this one stays as it is",
        ));
        options.append(&fork);
        let hand_off = gtk::Button::with_label("Hand off to another agent");
        hand_off.set_tooltip_text(Some(
            "Open another agent's chat with this conversation in its message",
        ));
        options.append(&hand_off);
        let copy_id = gtk::Button::with_label("Copy session ID");
        copy_id.set_tooltip_text(Some("Copy the agent's ID for this conversation"));
        options.append(&copy_id);
        let terminal = gtk::Button::with_label("Continue in a terminal");
        terminal.set_tooltip_text(Some(
            "End this chat's connection and resume the conversation in a terminal tab",
        ));
        options.append(&terminal);
        let end = gtk::Button::with_label("End session");
        end.add_css_class("destructive-action");
        options.append(&end);
        let popover = gtk::Popover::new();
        // Natural height keeps each list whole; the settings scroll together instead.
        let viewport = gtk::Viewport::builder()
            .child(&options)
            .vscroll_policy(gtk::ScrollablePolicy::Natural)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&viewport)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .build();
        popover.set_child(Some(&scroller));
        // A popover taller than the room above and below its button does not open, so the
        // settings scroll within the larger room instead.
        popover.connect_show(move |popover| {
            let (Some(button), Some(window)) = (popover.parent(), popover.root()) else {
                return;
            };
            let top = button
                .compute_point(&window, &gtk::graphene::Point::zero())
                .map_or(0, |point| point.y() as i32);
            let room = top.max(window.height() - top - button.height());
            // Leaves space for the popover's arrow, padding and shadow.
            scroller.set_max_content_height((room - 96).max(160));
        });
        // The current settings are the button, so the summary also opens them.
        let settings_summary = label("Settings");
        settings_summary.set_wrap(false);
        settings_summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
        settings_summary.add_css_class("dim-label");
        let details_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        details_content.append(&super::agent_icon(agent));
        details_content.append(&settings_summary);
        let details = gtk::MenuButton::builder()
            .child(&details_content)
            .tooltip_text("Chat settings")
            .build();
        super::popover_pos::set_menu_popover(&details, &popover);
        details.add_css_class("flat");
        details.update_property(&[gtk::accessible::Property::Label("Chat settings")]);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let send = gtk::Button::with_label("Send");
        send.set_widget_name("flowmux-chat-send");
        send.add_css_class("suggested-action");
        send.add_css_class("pill");
        send.set_valign(gtk::Align::Center);
        // A clicked button would keep the focus: typing would go nowhere, and Enter would press
        // it again as Stop once the turn starts.
        send.set_focus_on_click(false);
        controls.append(&details);
        let context = context::ContextGauge::new();
        controls.append(&context.root);
        controls.append(&spacer);
        let attach = gtk::Button::from_icon_name("mail-attachment-symbolic");
        attach.add_css_class("flat");
        attach.set_valign(gtk::Align::Center);
        attach.set_tooltip_text(Some("Attach files"));
        attach.update_property(&[gtk::accessible::Property::Label("Attach files")]);
        controls.append(&attach);
        // macOS Dictation types into the composer, as into any text field. The button stays
        // hidden until Dictation is reviewed again; see docs/agent-sessions.md.
        let dictate = gtk::Button::from_icon_name("audio-input-microphone-symbolic");
        dictate.add_css_class("flat");
        dictate.set_valign(gtk::Align::Center);
        dictate.set_tooltip_text(Some("Dictate"));
        dictate.update_property(&[gtk::accessible::Property::Label("Dictate")]);
        dictate.set_visible(false);
        controls.append(&dictate);
        let working = gtk::Spinner::new();
        working.set_valign(gtk::Align::Center);
        working.set_visible(false);
        controls.append(&working);
        controls.append(transcript.turn_time());
        controls.append(&send);

        let input = gtk::Box::new(gtk::Orientation::Vertical, 0);
        input.add_css_class("flowmux-chat-input");
        let pastes = pastes::Pastes::new();
        input.append(&pastes.root);
        input.append(&compose);
        input.append(&controls);
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 6);
        footer.add_css_class("flowmux-chat-footer");
        footer.set_margin_start(8);
        footer.set_margin_end(8);
        footer.set_margin_top(8);
        footer.set_margin_bottom(8);
        // What the running turn waits on, and its plan, stay above the composer.
        let dock = Dock::new();
        footer.append(&dock.root);
        footer.append(&notice);
        footer.append(&input);
        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(COMPOSER_MAX_WIDTH);
        clamp.set_child(Some(&footer));
        layout.append(&clamp);

        let ui = Rc::new(ChatUi {
            pane: Cell::new(pane),
            surface: Cell::new(history_id),
            history_id,
            loading_history: Cell::new(true),
            loading_earlier: Cell::new(false),
            earlier_changed: Cell::new(false),
            resume_pending: Cell::new(false),
            startup_settings: RefCell::new(None),
            native_id: RefCell::new(None),
            cwd,
            provider: Provider::parse(agent),
            runtime: callbacks.chat_runtime.clone(),
            commands: RefCell::new(None),
            connecting: Cell::new(false),
            ready: Cell::new(false),
            busy: Cell::new(false),
            stopping: Cell::new(false),
            activity: Cell::new(None),
            activity_changed: callbacks.on_chat_activity_changed.clone(),
            confirmed_access: RefCell::new(None),
            last_message: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            dock,
            next_queue_id: Cell::new(0),
            queue_paused: Cell::new(false),
            queue_edit: RefCell::new(None),
            steering: Cell::new(None),
            unsettled_steer: Cell::new(None),
            steer_seen: Cell::new(0),
            continue_timer: Cell::new(None),
            ended: Cell::new(false),
            steer_next: Cell::new(None),
            turn_settings: RefCell::new(None),
            queue_panel,
            queue_title,
            queue_rows,
            catalog: RefCell::new(Catalog::default()),
            updating_options: Cell::new(false),
            focus_cb: callbacks.on_focus.clone(),
            read_options: callbacks.read_options.clone(),
            allowed: RefCell::default(),
            restart_cb: callbacks.on_chat_restart.clone(),
            titled_cb: callbacks.on_chat_titled.clone(),
            peers: RefCell::default(),
            peers_listed: Cell::new(None),
            listing_peers: Cell::new(false),
            peers_cb: callbacks.on_chat_peers.clone(),
            send_to_peer_cb: callbacks.on_chat_send_to_peer.clone(),
            root: root.downgrade(),
            status,
            notice,
            model,
            orchestrator,
            access,
            effort,
            speed,
            plan,
            end: end.clone(),
            fork: fork.clone(),
            details,
            settings_summary,
            composer,
            pastes,
            pasting_image: Cell::new(false),
            draft_save: Cell::new(None),
            files: RefCell::new(None),
            listing_files: Cell::new(false),
            files_listed: Cell::new(None),
            this: RefCell::new(std::rc::Weak::new()),
            recall: RefCell::new(None),
            send,
            working,
            context,
            transcript,
            menu,
            menu_dismissed: RefCell::new(None),
            rewinding: RefCell::new(None),
            after_end: RefCell::new(None),
            close_choice: Cell::new(None),
            continue_cb: callbacks.on_chat_continue_in_terminal.clone(),
        });
        *ui.this.borrow_mut() = Rc::downgrade(&ui);
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(&ui);
        focus.connect_enter(move |_| {
            if let Some(ui) = weak.upgrade() {
                (ui.focus_cb.borrow_mut())(ui.pane.get());
            }
        });
        root.add_controller(focus);
        // The conversation takes no focus, so a click there left focus, and typing, in another
        // pane. Such a click focuses the composer, as a click in a terminal focuses it.
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&ui);
        click.connect_pressed(move |click, _, _, _| {
            let outside = click
                .widget()
                .is_some_and(|root| !root.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));
            if let Some(ui) = weak.upgrade().filter(|_| outside) {
                ui.composer.grab_focus();
            }
        });
        root.add_controller(click);
        let link = callbacks.on_chat_open_link.clone();
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_open_link(move |url| {
            if let Some(ui) = weak.upgrade() {
                (link.borrow_mut())(ui.pane.get(), url.to_owned());
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_load_earlier(move |all| {
            if let Some(ui) = weak.upgrade() {
                ui.load_earlier(all);
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_add_text(move |text| {
            if let Some(ui) = weak.upgrade() {
                ui.insert_text(text);
            }
        });
        let review = callbacks.on_open_diff_review.clone();
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_review(move || {
            if let Some(ui) = weak.upgrade() {
                (review.borrow_mut())(ui.pane.get());
            }
        });
        let file = callbacks.on_chat_open_file.clone();
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_open_file(move |name, line| {
            if let Some(ui) = weak.upgrade() {
                // A link's line opens the file there, counted from zero by the editor.
                if let Some(path) = chat_file(&ui.cwd, name) {
                    (file.borrow_mut())(ui.pane.get(), path, line.map(|line| line - 1));
                } else {
                    ui.show_notice("The file is unavailable in this chat's working directory.");
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_respond(move |id, selected, answers| {
            let Some(ui) = weak.upgrade().filter(|ui| !ui.stopping.get()) else {
                return false;
            };
            ui.try_input(Input::Respond {
                id,
                selected,
                answers,
                automatic: false,
            })
        });
        let weak = Rc::downgrade(&ui);
        attach.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            let window = ui.composer.root().and_downcast::<gtk::Window>();
            let dialog = gtk::FileDialog::builder()
                .title("Attach Files")
                .initial_folder(&gtk::gio::File::for_path(&ui.cwd))
                .build();
            let weak = Rc::downgrade(&ui);
            glib::spawn_future_local(async move {
                let Ok(files) = dialog.open_multiple_future(window.as_ref()).await else {
                    return;
                };
                let files: Vec<_> = (0..files.n_items())
                    .filter_map(|index| files.item(index).and_downcast::<gtk::gio::File>())
                    .collect();
                if let Some(ui) = weak.upgrade() {
                    ui.attach_files(files);
                }
            });
        });
        let weak = Rc::downgrade(&ui);
        dictate.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.composer.grab_focus();
            if !start_dictation() {
                ui.show_notice("Turn on Dictation in System Settings to dictate.");
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_quote(move |text| {
            if let Some(ui) = weak.upgrade() {
                ui.quote(text);
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_retry(move |prompt| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.ready.get() {
                ui.authorize(ui.draft_settings(), move |ui, settings| {
                    let _ = ui.submit(prompt.clone(), settings, false);
                });
            } else if ui.message() == Message::default() {
                // Connecting first; the message waits in the composer.
                ui.set_message(&prompt);
                ui.activate_send();
            } else {
                ui.show_notice("Connect to the agent to send the message again.");
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_continue_at(move |at| {
            let Some(ui) = weak.upgrade() else { return };
            let wait = (at - chrono::Utc::now().timestamp()).max(0) as u32;
            let weak = weak.clone();
            // A few seconds past the reset, so the agent counts it as passed.
            let timer = glib::timeout_add_seconds_local_once(wait + 5, move || {
                let Some(ui) = weak.upgrade() else { return };
                ui.continue_timer.set(None);
                if ui.ready.get() && !ui.busy.get() {
                    ui.authorize(ui.draft_settings(), |ui, settings| {
                        let _ = ui.submit(transcript::continue_message(), settings, false);
                    });
                } else {
                    ui.show_info("The usage limit has reset. Continue when the chat is free.");
                }
            });
            ui.cancel_continue();
            ui.continue_timer.set(Some(timer));
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_fork(move |turn| {
            if let Some(ui) = weak.upgrade() {
                ui.fork_from(turn);
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_rewind(move |turn| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(root) = ui.root.upgrade() else { return };
            // Claude saves copies of the files it edits, so it can also put them back.
            let files = ui.rewind_plan(turn).is_some_and(|plan| plan.files_from.is_some());
            let dialog = adw::AlertDialog::new(
                Some("Rewind to this message?"),
                Some(if files {
                    "Later messages leave this chat and this message returns to the composer. Rewinding files also undoes the agent's file changes since this message. The whole conversation stays in Agent sessions."
                } else {
                    "Later messages leave this chat and this message returns to the composer. Files on disk stay as they are. The whole conversation stays in Agent sessions."
                }),
            );
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("rewind", if files { "Rewind Messages" } else { "Rewind" });
            dialog.set_response_appearance("rewind", adw::ResponseAppearance::Destructive);
            if files {
                dialog.add_response("files", "Rewind Messages and Files");
                dialog.set_response_appearance("files", adw::ResponseAppearance::Destructive);
            }
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let weak = Rc::downgrade(&ui);
            dialog.connect_response(None, move |_, response| {
                if let Some(ui) = weak.upgrade() {
                    match response {
                        "rewind" => ui.rewind(turn, false),
                        "files" => ui.rewind(turn, true),
                        _ => {}
                    }
                }
            });
            dialog.present(Some(&root));
        });
        let weak = Rc::downgrade(&ui);
        ui.transcript.set_stop_agent(move |id| {
            if let Some(ui) = weak.upgrade() {
                ui.try_input(Input::StopAgent { id: id.to_owned() });
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.send.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                if ui.stop_mode(ui.has_draft()) {
                    if !ui.stopping.get() {
                        ui.stop();
                    }
                } else {
                    ui.activate_send();
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        end.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.details.popdown();
                ui.queue_paused.set(true);
                ui.try_input(Input::End);
                ui.refresh_queue();
            }
        });
        // A secondary click on the conversation offers what a terminal's menu offers.
        {
            let actions = gtk::gio::SimpleActionGroup::new();
            let pane_action = |name: &str, run: Box<dyn Fn(&ChatUi)>| {
                let action = gtk::gio::SimpleAction::new(name, None);
                let weak = Rc::downgrade(&ui);
                action.connect_activate(move |_, _| {
                    if let Some(ui) = weak.upgrade() {
                        run(&ui);
                    }
                });
                actions.add_action(&action);
            };
            let menu = &ui.transcript.pane_menu;
            pane_action(
                "paste",
                Box::new(|ui| {
                    ui.composer.grab_focus();
                    let _ = ui.composer.activate_action("clipboard.paste", None);
                }),
            );
            menu.append(Some("Paste"), Some("pane.paste"));
            if matches!(ui.provider, Some(Provider::Claude | Provider::Codex)) {
                pane_action(
                    "fork",
                    Box::new(|ui| {
                        if ui.fork.is_sensitive() {
                            ui.fork_conversation();
                        } else {
                            ui.show_notice("This chat can fork once it has a conversation.");
                        }
                    }),
                );
                menu.append(Some("Fork conversation"), Some("pane.fork"));
            }
            let flow = callbacks.on_view_session_flow.clone();
            pane_action(
                "flow",
                Box::new(move |ui| (flow.borrow_mut())(ui.pane.get())),
            );
            menu.append(Some("View session flow"), Some("pane.flow"));
            let splits = gtk::gio::Menu::new();
            let right = callbacks.on_split_right.clone();
            pane_action(
                "split-right",
                Box::new(move |ui| (right.borrow_mut())(ui.pane.get())),
            );
            splits.append(Some("Split Right"), Some("pane.split-right"));
            let down = callbacks.on_split_down.clone();
            pane_action(
                "split-down",
                Box::new(move |ui| (down.borrow_mut())(ui.pane.get())),
            );
            splits.append(Some("Split Down"), Some("pane.split-down"));
            menu.append_section(None, &splits);
            let copies = gtk::gio::Menu::new();
            let path = callbacks.on_copy_surface_text.clone();
            pane_action(
                "copy-path",
                Box::new(move |ui| (path.borrow_mut())(ui.pane.get(), ui.surface.get())),
            );
            copies.append(Some("Copy path"), Some("pane.copy-path"));
            let session = callbacks.on_copy_surface_session_id.clone();
            pane_action(
                "copy-session",
                Box::new(move |ui| (session.borrow_mut())(ui.pane.get(), ui.surface.get())),
            );
            copies.append(Some("Copy session ID"), Some("pane.copy-session"));
            menu.append_section(None, &copies);
            let closing = gtk::gio::Menu::new();
            let close = callbacks.on_close_pane.clone();
            pane_action(
                "close",
                Box::new(move |ui| (close.borrow_mut())(ui.pane.get())),
            );
            closing.append(Some("Close Pane"), Some("pane.close"));
            menu.append_section(None, &closing);
            root.insert_action_group("pane", Some(&actions));
        }
        let weak = Rc::downgrade(&ui);
        ui.dock.show.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.transcript.show_pending();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.dock.allow.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            let request = ui.dock.request.borrow().clone();
            if let Some(id) = request {
                ui.transcript.allow_once(&id);
                ui.refresh_dock();
            }
        });
        let weak = Rc::downgrade(&ui);
        let handed = callbacks.on_chat_hand_off.clone();
        hand_off.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.details.popdown();
            let Some(root) = ui.root.upgrade() else { return };
            let others: Vec<_> = Provider::ALL
                .into_iter()
                .filter(|provider| Some(*provider) != ui.provider)
                .collect();
            let dialog = adw::AlertDialog::new(
                Some("Hand off to which agent?"),
                Some("A chat of that agent opens beside this one, with this conversation in its message for you to review and send. This chat stays as it is."),
            );
            dialog.add_response("cancel", "Cancel");
            for provider in &others {
                dialog.add_response(provider.name(), provider.name());
            }
            dialog.set_close_response("cancel");
            let weak = Rc::downgrade(&ui);
            let handed = handed.clone();
            dialog.connect_response(None, move |_, response| {
                let Some(ui) = weak.upgrade() else { return };
                let Some(provider) = others.iter().find(|provider| provider.name() == response) else {
                    return;
                };
                let records = match ui.saved_records() {
                    Ok(records) => records,
                    Err(error) => {
                        ui.show_notice(&format!("Could not read the conversation: {error}"));
                        return;
                    }
                };
                let from = ui.provider.map_or("another agent", Provider::name);
                let Some(draft) = hand_off_text(&records, from) else {
                    ui.show_notice("This conversation has nothing to hand off yet.");
                    return;
                };
                (handed.borrow_mut())(ui.pane.get(), provider.name().into(), ui.cwd.clone(), draft);
            });
            dialog.present(Some(&root));
        });
        let weak = Rc::downgrade(&ui);
        copy_id.connect_clicked(move |button| {
            let Some(ui) = weak.upgrade() else { return };
            ui.details.popdown();
            let id = ui.native_id.borrow().clone();
            match id {
                Some(id) => {
                    button.clipboard().set_text(&id);
                    ui.show_info("Copied the session ID.");
                }
                None => ui.show_notice("This chat has no agent session yet."),
            }
        });
        let weak = Rc::downgrade(&ui);
        terminal.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.details.popdown();
                ui.continue_in_terminal();
            }
        });
        let weak = Rc::downgrade(&ui);
        fork.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.details.popdown();
                ui.fork_conversation();
            }
        });
        let weak = Rc::downgrade(&ui);
        fresh.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.details.popdown();
            let Some(root) = ui.root.upgrade() else { return };
            let dialog = adw::AlertDialog::new(
                Some("Start a new conversation?"),
                Some("This ends the current conversation and clears this chat. It stays in Agent sessions."),
            );
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("clear", "Clear");
            dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
            dialog.set_close_response("cancel");
            let weak = Rc::downgrade(&ui);
            dialog.connect_response(None, move |_, response| {
                if let Some(ui) = weak.upgrade().filter(|_| response == "clear") {
                    ui.new_conversation();
                }
            });
            dialog.present(Some(&root));
        });
        let weak = Rc::downgrade(&ui);
        ui.composer.connect_paste_clipboard(move |composer| {
            let Some(ui) = weak.upgrade() else { return };
            composer.stop_signal_emission_by_name("paste-clipboard");
            let clipboard = composer.clipboard();
            let formats = clipboard.formats();
            // A copied file also offers its icon as an image; attach the file itself.
            if formats.contains_type(gtk::gdk::FileList::static_type()) {
                let weak = weak.clone();
                glib::spawn_future_local(async move {
                    let files = clipboard
                        .read_value_future(
                            gtk::gdk::FileList::static_type(),
                            glib::Priority::DEFAULT,
                        )
                        .await
                        .ok()
                        .and_then(|value| value.get::<gtk::gdk::FileList>().ok())
                        .map(|list| list.files())
                        .unwrap_or_default()
                        .into_iter()
                        .map(pastes::local_file)
                        .collect::<Vec<_>>();
                    let Some(ui) = weak.upgrade() else { return };
                    // A browser's copied image lists only its web address next to the image.
                    let local = files.iter().any(|file| file.path().is_some());
                    let (images, others): (Vec<_>, Vec<_>) =
                        files.into_iter().partition(pastes::is_image_file);
                    if !images.is_empty() {
                        ui.attach_image_files(images);
                    } else if local {
                        // A copied file is mentioned, as a dropped or attached one is.
                        ui.attach_files(others);
                    } else if formats.contains_type(gtk::gdk::Texture::static_type()) {
                        ui.attach_images(1, move |budget| async move {
                            vec![pastes::read_image(&clipboard, budget).await]
                        });
                    } else {
                        ui.paste_text(&clipboard);
                    }
                });
                return;
            }
            if formats.contains_type(gtk::gdk::Texture::static_type()) {
                ui.attach_images(1, move |budget| async move {
                    vec![pastes::read_image(&clipboard, budget).await]
                });
                return;
            }
            ui.paste_text(&clipboard);
        });
        // A middle click pastes the primary selection where it lands, folded as Ctrl+V does.
        let middle = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_MIDDLE)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(&ui);
        middle.connect_pressed(move |gesture, _, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            if !gtk::Settings::default().is_some_and(|s| s.is_gtk_enable_primary_paste()) {
                return;
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let (x, y) = ui.composer.window_to_buffer_coords(
                gtk::TextWindowType::Widget,
                x as i32,
                y as i32,
            );
            if let Some(at) = ui.composer.iter_at_location(x, y) {
                ui.composer.buffer().place_cursor(&at);
            }
            ui.paste_text(&ui.composer.primary_clipboard());
        });
        ui.composer.add_controller(middle);
        let drop = gtk::DropTarget::new(glib::Type::INVALID, gtk::gdk::DragAction::COPY);
        // Files first: a dragged file can also offer its icon as an image.
        drop.set_types(&[
            gtk::gdk::FileList::static_type(),
            gtk::gdk::Texture::static_type(),
        ]);
        // Claim file and image drops before the composer's own text drop target.
        drop.set_propagation_phase(gtk::PropagationPhase::Capture);
        // Read on hover, so the drop completes before AppKit asks whether it succeeded;
        // otherwise Finder slides the file back.
        drop.set_preload(true);
        let weak = Rc::downgrade(&ui);
        drop.connect_drop(move |_, value, _, _| {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            if let Ok(texture) = value.get::<gtk::gdk::Texture>() {
                return ui.attach_images(1, move |budget| async move {
                    vec![pastes::save_texture(texture, budget).await]
                });
            }
            let Ok(list) = value.get::<gtk::gdk::FileList>() else {
                return false;
            };
            ui.attach_files(list.files())
        });
        input.add_controller(drop);
        // Primary+F searches the conversation from anywhere in the chat.
        let find = gtk::ShortcutController::new();
        let weak = Rc::downgrade(&ui);
        find.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Primary>f"),
            Some(gtk::CallbackAction::new(move |_, _| {
                if weak.upgrade().is_some_and(|ui| ui.transcript.find()) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            })),
        ));
        root.add_controller(find);
        // Primary+Plus and Primary+Minus size this chat's text; Primary+0 restores it.
        let zoom = gtk::ShortcutController::new();
        for (keys, step) in [
            ("<Primary>equal|<Primary>plus|<Primary>KP_Add", 1),
            ("<Primary>minus|<Primary>KP_Subtract", -1),
            ("<Primary>0|<Primary>KP_0", 0),
        ] {
            let weak = Rc::downgrade(&ui);
            zoom.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(keys),
                Some(gtk::CallbackAction::new(move |_, _| {
                    if let Some(ui) = weak.upgrade() {
                        ui.zoom(step);
                    }
                    glib::Propagation::Stop
                })),
            ));
        }
        root.add_controller(zoom);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let preedit = Rc::new(Cell::new(false));
        let ime_enter = Rc::new(RefCell::new(None::<String>));
        ui.composer.connect_preedit_changed({
            let preedit = preedit.clone();
            let ime_enter = ime_enter.clone();
            let weak = Rc::downgrade(&ui);
            move |_, text| {
                transcript::note_input();
                preedit.set(!text.is_empty());
                if text.is_empty() {
                    if let Some(before) = ime_enter.borrow_mut().take() {
                        let weak = weak.clone();
                        let preedit = preedit.clone();
                        glib::idle_add_local_once(move || {
                            if let Some(ui) = weak.upgrade().filter(|ui| {
                                ui.composer.has_focus() && !preedit.get() && ui.draft() != before
                            }) {
                                ui.activate_send();
                            }
                        });
                    }
                }
            }
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave({
            let ime_enter = ime_enter.clone();
            move |_| {
                ime_enter.borrow_mut().take();
            }
        });
        ui.composer.add_controller(focus);
        let weak = Rc::downgrade(&ui);
        keys.connect_key_pressed(move |keys, key, _, modifiers| {
            use gtk::gdk::{Key, ModifierType as Mod};
            transcript::note_input();
            ime_enter.borrow_mut().take();
            if let Some(ui) = weak.upgrade().filter(|ui| {
                !preedit.get()
                    && ui.menu.is_open()
                    && (key == Key::Escape || ui.menu.selected().is_some())
            }) {
                let plain =
                    !modifiers.intersects(Mod::SHIFT_MASK | Mod::ALT_MASK | Mod::CONTROL_MASK);
                match key {
                    Key::Up | Key::KP_Up => ui.menu.step(-1),
                    Key::Down | Key::KP_Down => ui.menu.step(1),
                    Key::Tab | Key::ISO_Left_Tab => {
                        if let Some(entry) = ui.menu.selected() {
                            ui.complete_command(&entry);
                        }
                    }
                    Key::Return | Key::KP_Enter | Key::ISO_Enter if plain => {
                        if let Some(entry) = ui.menu.selected() {
                            ui.choose_command(entry);
                        }
                    }
                    Key::Escape => {
                        *ui.menu_dismissed.borrow_mut() = Some(ui.draft());
                        ui.menu.hide();
                    }
                    _ => return glib::Propagation::Proceed,
                }
                return glib::Propagation::Stop;
            }
            let plain_edit = !preedit.get()
                && !modifiers.intersects(
                    Mod::SHIFT_MASK
                        | Mod::ALT_MASK
                        | Mod::CONTROL_MASK
                        | Mod::META_MASK
                        | Mod::SUPER_MASK,
                );
            if plain_edit && matches!(key, Key::Up | Key::KP_Up | Key::Down | Key::KP_Down) {
                if let Some(ui) = weak.upgrade() {
                    if ui.recall_prompt(matches!(key, Key::Up | Key::KP_Up)) {
                        return glib::Propagation::Stop;
                    }
                }
            }
            if key == Key::Escape && !preedit.get() {
                if let Some(ui) = weak.upgrade().filter(|ui| ui.queue_edit.borrow().is_some()) {
                    ui.finish_queue_edit(None);
                    return glib::Propagation::Stop;
                }
            }
            if !preedit.get() && matches!(key, Key::BackSpace | Key::Delete | Key::KP_Delete) {
                if let Some(ui) = weak.upgrade() {
                    let buffer = ui.composer.buffer();
                    if buffer.has_selection() {
                        // GTK computes the deletion range before it begins the user action.
                        ui.pastes.expand_selection(&buffer);
                    } else if key == Key::BackSpace || !modifiers.contains(Mod::SHIFT_MASK) {
                        // A word or line deletion at a paste takes the whole paste, as one
                        // character's does; GTK would unfold it. Shift+Delete cuts instead.
                        if let Some(mark) = ui.pastes.at_cursor(&buffer, key != Key::BackSpace) {
                            ui.remove_paste(&mark);
                            return glib::Propagation::Stop;
                        }
                    }
                }
            }
            if !matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter)
                || modifiers.intersects(Mod::ALT_MASK | Mod::SHIFT_MASK)
            {
                return glib::Propagation::Proceed;
            }
            if let Some(ui) = weak.upgrade() {
                if let Some(event) = keys.current_event().filter(|_| preedit.get()) {
                    *ime_enter.borrow_mut() = Some(ui.draft());
                    ui.composer.im_context_filter_keypress(event);
                } else {
                    ui.activate_send();
                }
            }
            glib::Propagation::Stop
        });
        ui.composer.add_controller(keys);
        for choices in [&ui.model, &ui.effort, &ui.speed, &ui.access] {
            let weak = Rc::downgrade(&ui);
            choices.list.connect_row_activated(move |list, row| {
                list.select_row(Some(row));
                if let Some(ui) = weak.upgrade() {
                    ui.details.popdown();
                    ui.composer.grab_focus();
                }
            });
        }
        let weak = Rc::downgrade(&ui);
        ui.plan.connect_toggled(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.update_settings_summary();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.model.list.connect_row_selected(move |_, _| {
            if let Some(ui) = weak.upgrade().filter(|ui| !ui.updating_options.get()) {
                let effort = ui.effort.selected();
                ui.update_effort(effort.as_deref());
                let speed = ui.speed.selected();
                ui.update_speed(speed.as_deref());
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.effort.list.connect_row_selected(move |_, _| {
            if let Some(ui) = weak.upgrade().filter(|ui| !ui.updating_options.get()) {
                ui.update_settings_summary();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.speed.list.connect_row_selected(move |_, _| {
            if let Some(ui) = weak.upgrade().filter(|ui| !ui.updating_options.get()) {
                ui.update_settings_summary();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.access.list.connect_row_selected(move |_, _| {
            if let Some(ui) = weak.upgrade().filter(|ui| !ui.updating_options.get()) {
                ui.confirmed_access.borrow_mut().take();
                ui.update_settings_summary();
            }
        });
        let buffer = ui.composer.buffer();
        let weak = Rc::downgrade(&ui);
        buffer.connect_insert_text(move |buffer, at, _| {
            if let Some(ui) = weak.upgrade() {
                ui.pastes.unfold_edited(buffer, at, at);
            }
        });
        let weak = Rc::downgrade(&ui);
        buffer.connect_delete_range(move |buffer, start, end| {
            if let Some(ui) = weak.upgrade() {
                ui.pastes.unfold_edited(buffer, start, end);
            }
        });
        let weak = Rc::downgrade(&ui);
        buffer.connect_begin_user_action(move |buffer| {
            if let Some(ui) = weak.upgrade() {
                ui.pastes.expand_selection(buffer);
                ui.pastes.caret(buffer);
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.composer.connect_copy_clipboard(move |view| {
            if let Some((start, end)) = weak
                .upgrade()
                .and_then(|ui| ui.pastes.selection(&view.buffer()))
            {
                view.stop_signal_emission_by_name("copy-clipboard");
                view.clipboard()
                    .set_text(&view.buffer().text(&start, &end, true));
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.composer.connect_cut_clipboard(move |view| {
            let buffer = view.buffer();
            if let Some((mut start, mut end)) =
                weak.upgrade().and_then(|ui| ui.pastes.selection(&buffer))
            {
                view.stop_signal_emission_by_name("cut-clipboard");
                view.clipboard().set_text(&buffer.text(&start, &end, true));
                if view.is_editable() {
                    buffer.begin_user_action();
                    buffer.delete(&mut start, &mut end);
                    buffer.end_user_action();
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.composer.buffer().connect_changed(move |buffer| {
            placeholder.set_visible(buffer.char_count() == 0);
            decorate::apply(buffer);
            if let Some(ui) = weak.upgrade() {
                ui.recall.borrow_mut().take();
                // Typing changes the send action, not agent progress or settings.
                ui.refresh_send_button();
                ui.update_menu();
                let weak = Rc::downgrade(&ui);
                let save = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(500),
                    move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.draft_save.take();
                            ui.save_draft();
                        }
                    },
                );
                if let Some(previous) = ui.draft_save.replace(Some(save)) {
                    previous.remove();
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.menu.connect_activate(move |entry| {
            if let Some(ui) = weak.upgrade() {
                ui.choose_command(entry);
            }
        });
        ui.set_catalog(Catalog::default(), &Settings::default());
        ui.load_history();
        Self { root, ui }
    }

    pub(super) fn connect_started(&self, catalog: Catalog, settings: Settings) {
        self.ui.loading_history.set(false);
        self.ui.transcript.show_hint();
        self.ui.set_catalog(catalog, &settings);
        *self.ui.startup_settings.borrow_mut() = Some(settings);
        self.ui.connect();
    }

    /// Takes the queue and draft of the chat this one replaced; the queue sends once ready.
    pub(super) fn carry_over(&self, carried: super::pane_terminal::Carried) {
        for (message, settings, external) in carried.queue {
            let id = self.ui.next_queue_id.get();
            self.ui.next_queue_id.set(id + 1);
            self.ui.queue.borrow_mut().push_back(QueuedPrompt {
                id,
                message,
                // The new chat's connection asks again for an elevated access mode.
                settings: Settings {
                    confirmed_access: false,
                    ..settings
                },
                external,
            });
        }
        self.ui.set_message(&carried.draft);
        self.ui.refresh_queue();
        self.ui.refresh_controls();
    }

    /// Ends the chat's agent as its tab closes: now when no turn runs, or once the running
    /// turn ends. A closed tab's chat then no longer counts toward the running chats. A choice
    /// made as its workspace began to close goes first.
    pub(crate) fn end_with_tab(&self) {
        if let Some(end) = self.ui.close_choice.take() {
            return self.release_with_tab(end);
        }
        self.flush_draft();
        if let Some(channel) = self.ui.commands.borrow().as_ref() {
            let _ = channel.try_send(Input::EndAfterTurn);
        }
    }

    /// Records the user's choice for this chat as its workspace begins to close, so the close
    /// applies it; `None` forgets it when that close is cancelled.
    pub(crate) fn choose_on_close(&self, end: Option<bool>) {
        self.ui.close_choice.set(end);
    }

    /// Whether an agent runs this chat, so closing its tab has a choice to offer.
    pub(crate) fn runs(&self) -> bool {
        self.ui.commands.borrow().is_some()
    }

    /// Settles the chat's agent before its tab closes, as the user chose: `end` ends it now,
    /// a running turn too; otherwise the Host keeps it running, to reopen from Agent sessions.
    /// Either way the tab lets go of the chat, so its closing ends nothing more.
    pub(crate) fn release_with_tab(&self, end: bool) {
        self.flush_draft();
        if let Some(channel) = self.ui.commands.borrow_mut().take() {
            if end {
                let _ = channel.try_send(Input::End);
            }
        }
    }

    /// Stops this chat's running agent when the user chooses to stop agents on window close,
    /// waiting briefly for the Agent Host relay to deliver `Input::End` before the window exits.
    pub(crate) async fn stop_for_window_close(&self) {
        self.flush_draft();
        let Some(channel) = self.ui.commands.borrow().clone() else {
            return;
        };
        let _ = channel.try_send(Input::End);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while self.runs() && !channel.is_closed() && std::time::Instant::now() < deadline {
            glib::timeout_future(std::time::Duration::from_millis(25)).await;
        }
        self.ui.commands.borrow_mut().take();
    }

    /// A draft typed just before closing is saved now rather than after the tab is gone.
    fn flush_draft(&self) {
        if let Some(save) = self.ui.draft_save.take() {
            save.remove();
            self.ui.save_draft_sync();
        }
    }

    pub(super) fn resume(&self) {
        if self.ui.ready.get() {
            return;
        }
        if self.ui.loading_history.get() || self.ui.connecting.get() {
            self.ui.resume_pending.set(true);
        } else {
            self.ui.connect();
        }
    }

    pub fn set_pane_id(&self, pane: PaneId) {
        self.ui.pane.set(pane);
    }

    pub fn set_surface_id(&self, surface: SurfaceId) {
        self.ui.surface.set(surface);
    }

    /// The agent's ID for this conversation, once it has one.
    pub fn native_session_id(&self) -> Option<String> {
        self.ui.native_id.borrow().clone()
    }
    pub fn cwd(&self) -> &Path {
        &self.ui.cwd
    }

    pub fn history_id(&self) -> SurfaceId {
        self.ui.history_id
    }

    pub fn agent_name(&self) -> Option<&'static str> {
        self.ui.provider.map(Provider::name)
    }

    /// The window's Copy shortcut: the text selected in the conversation.
    pub(crate) fn copy(&self, focus: &gtk::Widget) {
        let _ = focus.activate_action("transcript.copy", None);
    }

    /// The window's Paste shortcut: pastes into the composer.
    pub(crate) fn paste(&self) {
        let composer = &self.ui.composer;
        composer.grab_focus();
        let _ = composer.activate_action("clipboard.paste", None);
    }

    /// The options changed: requests that wait may now be allowed without asking.
    pub(crate) fn options_changed(&self) {
        let ui = &self.ui;
        let waited = ui.waiting();
        ui.allow_waiting();
        if ui.waiting() < waited {
            if ui.waiting() == 0 {
                ui.status.set_label("Working…");
            }
            ui.refresh_dock();
            ui.publish_activity();
        }
    }

    pub(super) fn activity_presence(&self) -> Option<AgentPresence> {
        let activity = self.ui.activity.get()?;
        let status = match activity {
            AgentActivity::Running => "Working",
            AgentActivity::NeedsInput => "Waiting for input",
            AgentActivity::Idle => "Ready",
        };
        let mut presence = AgentPresence::new(self.agent_name()?, activity, None);
        presence.custom_status = Some(status.into());
        Some(presence)
    }

    pub fn grab_focus(&self) {
        self.ui.composer.grab_focus();
    }

    /// Adds `block`, text from elsewhere such as terminal output in a code block, to the
    /// message being written.
    pub fn add_snippet(&self, block: &str) {
        let composer = &self.ui.composer;
        let buffer = composer.buffer();
        let mut caret = self.ui.pastes.caret(&buffer);
        let mut block = block.to_owned();
        if !caret.starts_line() {
            block.insert(0, '\n');
        }
        buffer.insert(&mut caret, &block);
        buffer.place_cursor(&caret);
        composer.grab_focus();
    }

    /// Adds `path` to the message being written, as a dropped file is.
    pub fn attach_path(&self, path: &Path) -> bool {
        self.ui.attach_files(vec![gtk::gio::File::for_path(path)])
    }
}

/// What stays above the composer while a turn runs: a request waiting for the user, and the
/// turn's plan.
/// The most of a permission request's command or input the dock shows whole.
const DOCK_DETAIL_LINES: usize = 4;
const DOCK_DETAIL_CHARS: usize = 240;

struct Dock {
    root: gtk::Box,
    waiting: gtk::Box,
    waiting_text: gtk::Label,
    /// What a lone permission request asks about, so it can be allowed from here.
    detail: gtk::Label,
    allow: gtk::Button,
    /// The request `allow` answers.
    request: RefCell<Option<String>>,
    show: gtk::Button,
    plan: gtk::Expander,
    plan_text: gtk::Label,
}

impl Dock {
    fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        root.add_css_class("card");
        root.add_css_class("flowmux-chat-dock");
        root.set_visible(false);
        let waiting = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        waiting.set_margin_start(8);
        waiting.set_margin_end(4);
        let waiting_text = label("");
        waiting_text.add_css_class("warning");
        let detail = label("");
        detail.add_css_class("monospace");
        let asked = gtk::Box::new(gtk::Orientation::Vertical, 2);
        asked.set_hexpand(true);
        asked.set_valign(gtk::Align::Center);
        asked.append(&waiting_text);
        asked.append(&detail);
        let allow = gtk::Button::new();
        allow.set_valign(gtk::Align::Center);
        let show = gtk::Button::with_label("Show");
        show.add_css_class("flat");
        show.set_valign(gtk::Align::Center);
        show.set_tooltip_text(Some("Scroll to the request"));
        waiting.append(&asked);
        waiting.append(&allow);
        waiting.append(&show);
        let plan = gtk::Expander::new(Some("Plan"));
        plan.set_margin_start(8);
        plan.set_margin_end(8);
        let plan_text = label("");
        plan_text.set_margin_start(12);
        plan.set_child(Some(&plan_text));
        root.append(&waiting);
        root.append(&plan);
        Self {
            root,
            waiting,
            waiting_text,
            detail,
            allow,
            request: RefCell::new(None),
            show,
            plan,
            plan_text,
        }
    }
}

/// A tab name from a conversation's first message: its first line, shortened. A command
/// such as `/compact` names nothing.
fn chat_title(text: &str) -> Option<String> {
    const LONGEST: usize = 40;
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    if line.starts_with('/') {
        return None;
    }
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if line.chars().count() > LONGEST {
        // Cut between words when one ends near the limit.
        let short: String = line.chars().take(LONGEST - 1).collect();
        let short = match short.rfind(' ') {
            Some(space) if short[..space].chars().count() > LONGEST / 2 => &short[..space],
            _ => short.as_str(),
        };
        format!("{}…", short.trim_end())
    } else {
        line
    })
}

fn chat_file(cwd: &Path, name: &str) -> Option<PathBuf> {
    let root = cwd.canonicalize().ok()?;
    let candidate = cwd.join(name).canonicalize().ok()?;
    (candidate.starts_with(root) && candidate.is_file()).then_some(candidate)
}

pub(super) struct Picker {
    pub widget: gtk::DropDown,
    ids: RefCell<Vec<String>>,
}

pub(super) fn picker(name: &str) -> Picker {
    let widget = gtk::DropDown::from_strings(&[]);
    crate::ui::popover_pos::configure_dropdown(&widget);
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
    widget.set_tooltip_text(Some(name));
    // Keep the default full-width rows when the button uses a compact label.
    widget.set_list_factory(widget.factory().as_ref());
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let text = gtk::Label::new(None);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.set_max_width_chars(18);
        text.set_xalign(0.0);
        item.downcast_ref::<gtk::ListItem>()
            .unwrap()
            .set_child(Some(&text));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        if let (Some(child), Some(text)) = (
            item.child().and_downcast::<gtk::Label>(),
            item.item().and_downcast::<gtk::StringObject>(),
        ) {
            child.set_label(&text.string());
            child.set_tooltip_text(Some(&text.string()));
        }
    });
    widget.set_factory(Some(&factory));
    Picker {
        widget,
        ids: RefCell::new(Vec::new()),
    }
}

pub(super) fn fill(picker: &Picker, menu: &Menu, empty: &str, retain: Option<&str>) {
    let labels: Vec<_> = if menu.choices.is_empty() {
        vec![empty]
    } else {
        menu.choices
            .iter()
            .map(|option| option.label.as_str())
            .collect()
    };
    *picker.ids.borrow_mut() = menu
        .choices
        .iter()
        .map(|choice| choice.id.clone())
        .collect();
    picker
        .widget
        .set_model(Some(&gtk::StringList::new(&labels)));
    let selected = retain
        .into_iter()
        .chain(menu.current.as_deref())
        .find_map(|id| menu.choices.iter().position(|choice| choice.id == id))
        .unwrap_or(0);
    picker.widget.set_selected(selected as u32);
}

pub(super) fn take_id(picker: &Picker) -> Option<String> {
    picker
        .ids
        .borrow()
        .get(picker.widget.selected() as usize)
        .cloned()
}

/// A choice list shown directly in the chat settings popover.
struct Choices {
    section: gtk::Box,
    list: gtk::ListBox,
    ids: RefCell<Vec<String>>,
}

impl Choices {
    fn new(title: &str) -> Self {
        let heading = label(title);
        heading.add_css_class("dim-label");
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.update_property(&[gtk::accessible::Property::Label(title)]);
        let section = gtk::Box::new(gtk::Orientation::Vertical, 3);
        section.append(&heading);
        section.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_width(true)
                .propagate_natural_height(true)
                .max_content_height(240)
                .build(),
        );
        Self {
            section,
            list,
            ids: RefCell::new(Vec::new()),
        }
    }

    fn fill(&self, menu: &Menu, retain: Option<&str>) {
        *self.ids.borrow_mut() = menu
            .choices
            .iter()
            .map(|choice| choice.id.clone())
            .collect();
        self.list.remove_all();
        for choice in &menu.choices {
            let text = label(&choice.label);
            text.set_tooltip_text(Some(&choice.description));
            text.add_css_class("flowmux-chat-effort");
            self.list.append(&text);
        }
        let selected = retain
            .into_iter()
            .chain(menu.current.as_deref())
            .find_map(|id| menu.choices.iter().position(|choice| choice.id == id))
            .unwrap_or(0);
        self.list
            .select_row(self.list.row_at_index(selected as i32).as_ref());
        self.section.set_visible(!menu.choices.is_empty());
    }

    fn selected(&self) -> Option<String> {
        let row = self.list.selected_row()?;
        self.ids.borrow().get(row.index() as usize).cloned()
    }

    fn selected_label(&self) -> Option<glib::GString> {
        let row = self.list.selected_row()?;
        Some(row.child().and_downcast::<gtk::Label>()?.label())
    }
}

impl ChatUi {
    async fn prepare_tail(
        weak: &std::rc::Weak<Self>,
        tail: Option<&chat_history::Tail>,
    ) -> transcript::Prepared {
        let Some(ui) = weak.upgrade().filter(|ui| {
            ui.loading_history.get()
                || (ui.loading_earlier.get() && !ui.earlier_changed.get() && !ui.busy.get())
        }) else {
            return transcript::Prepared::default();
        };
        let Some(tail) = tail else {
            return transcript::Prepared::default();
        };
        let prepare = ui.transcript.prepare(&tail.history.records, tail.skipped);
        drop(ui);
        prepare.await
    }

    fn load_history(self: &Rc<Self>) {
        self.status.set_label("Loading history…");
        let id = self.history_id;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (history, draft) = gtk::gio::spawn_blocking(move || {
                let history = chat_history::Store::existing().and_then(|store| {
                    store.map_or(Ok(chat_history::Tail::default()), |store| {
                        store.load_tail(id, None, chat_history::LOADED_TURNS)
                    })
                });
                (history.ok(), drafts::load(id))
            })
            .await
            .unwrap_or_default();
            let prepared = Self::prepare_tail(&weak, history.as_ref()).await;
            let Some(ui) = weak
                .upgrade()
                .filter(|ui| ui.loading_history.replace(false))
            else {
                return;
            };
            ui.status.set_label("Ready to connect");
            let mut restored_queue = false;
            if let Some(draft) = draft {
                // A chat that replaced this one may have carried its draft and queue in.
                if !ui.has_draft() {
                    ui.restore_composed(Composed {
                        text: draft.text,
                        pastes: draft.pastes,
                    });
                }
                if ui.queue.borrow().is_empty() && !draft.queue.is_empty() {
                    for queued in draft.queue {
                        let id = ui.next_queue_id.get();
                        ui.next_queue_id.set(id + 1);
                        ui.queue.borrow_mut().push_back(QueuedPrompt {
                            id,
                            message: queued.message,
                            // An elevated access mode was confirmed for the connection that
                            // ended; sending the message again asks again.
                            settings: Settings {
                                confirmed_access: false,
                                ..queued.settings
                            },
                            external: queued.external,
                        });
                    }
                    // Restored messages wait to be sent again rather than going on their own.
                    ui.queue_paused.set(true);
                    ui.refresh_queue();
                    restored_queue = true;
                }
            }
            if let Some(tail) = &history {
                ui.native_id.replace(tail.history.native_id.clone());
            }
            // Let the Host reconnect while GTK draws the saved turns. Its events are
            // handled on this main context after the saved transcript is in place.
            ui.resume_pending.set(false);
            ui.connect();
            if let Some(tail) = history {
                ui.transcript.replay_tail(
                    tail.history.records,
                    prepared,
                    None,
                    tail.skipped,
                    tail.skipped_completed,
                    spent_totals(&tail.skipped_spent),
                );
            } else {
                ui.show_notice("Could not load saved chat history.");
                return;
            }
            if restored_queue {
                ui.show_info(
                    "Messages queued before Flowmux closed are paused; send them from the queue.",
                );
            }
        });
    }

    /// Loads turns before the ones shown from the saved history: all of them, or another page.
    fn load_earlier(self: &Rc<Self>, all: bool) {
        // A running turn's rows are not all saved yet; rebuilding now would lose them.
        if self.busy.get() {
            self.show_info("Earlier messages load once the turn ends.");
            return;
        }
        if self.loading_earlier.replace(true) {
            return;
        }
        self.earlier_changed.set(false);
        self.update_progress();
        let shown = self.transcript.turn_count() - self.transcript.skipped();
        let turns = if all {
            usize::MAX
        } else {
            shown + chat_history::LOADED_TURNS
        };
        let id = self.history_id;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let tail = gtk::gio::spawn_blocking(move || {
                chat_history::Store::existing()?
                    .map_or(Ok(chat_history::Tail::default()), |store| {
                        store.load_tail(id, None, turns)
                    })
            })
            .await;
            let prepared = Self::prepare_tail(
                &weak,
                tail.as_ref().ok().and_then(|result| result.as_ref().ok()),
            )
            .await;
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.loading_earlier.set(false);
            ui.update_progress();
            if ui.earlier_changed.get() {
                ui.show_notice("The conversation changed. Try loading earlier messages again.");
                return;
            }
            match tail {
                Ok(Ok(tail)) if !ui.busy.get() => {
                    // Background agents and commands outlive their turn; the rebuild would end them.
                    let running = ui.transcript.running_agents();
                    ui.transcript.replay_tail(
                        tail.history.records,
                        prepared,
                        None,
                        tail.skipped,
                        tail.skipped_completed,
                        spent_totals(&tail.skipped_spent),
                    );
                    for work in running {
                        ui.transcript.work(work);
                    }
                    ui.transcript.show_before_last(shown);
                }
                Ok(Ok(_)) => ui.show_info("Earlier messages load once the turn ends."),
                _ => ui.show_notice("Could not load earlier messages."),
            }
        });
    }

    fn finish_turn(&self, status: &str, detail: Option<&str>) {
        let elapsed = self.transcript.elapsed();
        self.transcript.finish(status, detail, elapsed);
    }

    fn connect(self: &Rc<Self>) {
        if self.loading_history.get() {
            return;
        }
        let (Some(runtime), Some(provider)) = (&self.runtime, self.provider) else {
            self.show_notice("The chat runtime or agent is unavailable.");
            self.refresh_controls();
            return;
        };
        self.connecting.set(true);
        self.ended.set(false);
        self.status.set_label("Connecting…");
        self.notice.set_visible(false);
        // A fork's source stays until the copy has its own session, so a failed start, or one
        // after a restart, copies it again.
        let fork = drafts::load_fork(self.history_id).unwrap_or_default();
        let (tx, events) = runtime::hosted(
            runtime,
            self.history_id,
            provider,
            self.cwd.clone(),
            self.native_id.borrow().clone(),
            fork,
        );
        self.listen(tx, events);
    }

    fn listen(
        self: &Rc<Self>,
        tx: async_channel::Sender<Input>,
        events: async_channel::Receiver<Event>,
    ) {
        *self.commands.borrow_mut() = Some(tx);
        self.refresh_controls();
        self.refresh_command_menu();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(first) = events.recv().await {
                let start = std::time::Instant::now();
                let mut work_pending = false;
                let mut next = Some(first);
                for _ in 0..128 {
                    let Some(event) = next.take().or_else(|| events.try_recv().ok()) else {
                        break;
                    };
                    let Some(ui) = weak.upgrade() else { return };
                    // Keep every row and notification in order. Aggregate only the
                    // derived status widgets between consecutive work events.
                    let work = matches!(event, Event::Work(_) | Event::Output(_));
                    if work_pending && !work {
                        ui.refresh_work();
                    }
                    work_pending = work;
                    if work {
                        ui.handle_event(event, transcript::Prepared::default());
                    } else if let Event::Attached {
                        records, skipped, ..
                    } = &event
                    {
                        let prepare = ui.transcript.prepare(records, *skipped);
                        drop(ui);
                        let prepared = prepare.await;
                        let Some(ui) = weak.upgrade() else { return };
                        ui.handle_prepared(event, prepared);
                    } else {
                        ui.handle(event);
                    }
                    if start.elapsed() >= std::time::Duration::from_millis(5) {
                        break;
                    }
                }
                let Some(ui) = weak.upgrade() else { return };
                if work_pending {
                    ui.refresh_work();
                }
                ui.transcript.flush_text();
                drop(ui);
                if !events.is_empty() {
                    let delay = if start.elapsed() >= std::time::Duration::from_millis(5) {
                        1
                    } else {
                        16
                    };
                    glib::timeout_future(std::time::Duration::from_millis(delay)).await;
                }
            }
        });
    }

    fn ready(&self, catalog: Catalog, settings: &Settings) {
        self.connecting.set(false);
        let was_ready = self.ready.replace(true);
        let refresh_commands = !was_ready || self.catalog.borrow().commands != catalog.commands;
        self.set_catalog(catalog, settings);
        if refresh_commands {
            self.refresh_command_menu();
        }
        if settings.confirmed_access && self.access.selected() == settings.access {
            *self.confirmed_access.borrow_mut() = settings.access.clone();
        }
    }

    fn set_catalog(&self, catalog: Catalog, settings: &Settings) {
        let old_model = self.orchestrator.model(self.model.selected());
        let old_access = self.access.selected();
        let old_effort = self.effort.selected();
        self.updating_options.set(true);
        let model = settings.model.as_deref().or(old_model.as_deref());
        let models = self
            .orchestrator
            .setup(&catalog, model, settings.orchestrator.as_deref());
        self.model.fill(&models, model);
        self.access.fill(
            &catalog.access,
            settings.access.as_deref().or(old_access.as_deref()),
        );
        *self.catalog.borrow_mut() = catalog;
        let old_speed = self.speed.selected();
        self.update_effort(settings.effort.as_deref().or(old_effort.as_deref()));
        self.update_speed(settings.speed.as_deref().or(old_speed.as_deref()));
        self.updating_options.set(false);
        self.refresh_controls();
    }

    fn update_speed(&self, retain: Option<&str>) {
        let menu = self
            .catalog
            .borrow()
            .speeds_for(self.model.selected().as_deref());
        self.speed.fill(&menu, retain);
        self.update_settings_summary();
    }

    fn update_effort(&self, retain: Option<&str>) {
        let catalog = self.catalog.borrow();
        let model = self.model.selected();
        self.orchestrator.show_for(model.as_deref());
        let menu = catalog.efforts_for(model.as_deref());
        self.effort.fill(menu, retain);
        // A level the agent did not report stays unchosen, so sending keeps the agent's own.
        if !retain
            .into_iter()
            .chain(menu.current.as_deref())
            .any(|id| menu.choices.iter().any(|choice| choice.id == id))
        {
            self.effort.list.unselect_all();
        }
        self.plan.set_visible(catalog.plan);
        if !catalog.plan {
            self.plan.set_active(false);
        }
        self.details.set_visible(
            self.ready.get()
                || !catalog.models.choices.is_empty()
                || !catalog.access.choices.is_empty()
                || !menu.choices.is_empty()
                || catalog.plan,
        );
        self.update_settings_summary();
    }

    fn refresh_command_menu(&self) {
        if self.menu.is_open() && self.draft().starts_with('/') {
            self.update_menu();
        }
    }

    fn update_menu(&self) {
        if self.pasting_image.get() || !self.pastes.is_empty() {
            self.menu.hide();
            return;
        }
        let buffer = self.composer.buffer();
        let command = buffer.start_iter().char() == '/';
        if !command && self.menu_dismissed.borrow().is_none() {
            self.update_mention_menu();
            return;
        }
        let draft = self.draft();
        if self
            .menu_dismissed
            .borrow()
            .as_ref()
            .is_some_and(|dismissed| *dismissed != draft)
        {
            self.menu_dismissed.borrow_mut().take();
        }
        if self.menu_dismissed.borrow().is_some() {
            self.menu.hide();
            return;
        }
        let name = draft.trim_end();
        if let Some(query) = commands::typed(name) {
            if !self.ready.get() {
                if self.connecting.get() || self.loading_history.get() {
                    self.menu.show_notice("Loading commands…", "");
                } else {
                    self.menu.show_notice("Connect to see commands", "");
                }
                return;
            }
            let side = matches!(self.provider, Some(Provider::Claude | Provider::Codex));
            let entries = commands::entries(&self.catalog.borrow().commands, side);
            if name.len() < draft.len() {
                if let Some(entry) = entries
                    .iter()
                    .find(|entry| entry.name == query && entry.takes_input())
                {
                    self.menu
                        .show_notice(&format!("/{} {}", entry.name, entry.hint), "");
                } else {
                    self.menu.hide();
                }
                return;
            }
            let matches = commands::filter(&entries, query);
            if matches.is_empty() {
                self.menu
                    .show_notice("No matching command", "Send as a message");
            } else {
                self.menu.show(matches, query);
            }
            return;
        }
        self.update_mention_menu();
    }

    fn update_mention_menu(&self) {
        let Some(before) = self.mention_before_caret() else {
            self.menu.hide();
            return;
        };
        let Some(query) = mentions::typed(&before) else {
            self.menu.hide();
            return;
        };
        // Open agents come first; they change as tabs open and close.
        let mut entries = mentions::peer_entries(&self.peers.borrow(), query);
        if !self.listing_peers.get()
            && self
                .peers_listed
                .get()
                .is_none_or(|listed| listed.elapsed() > std::time::Duration::from_secs(5))
        {
            if let Some(ui) = self.this.borrow().upgrade() {
                ui.list_peers(|| {});
            }
        }
        let files = self.files.borrow().clone();
        match files {
            Some(files) => {
                // Files the agent wrote since show up once the folder is listed again.
                if self
                    .files_listed
                    .get()
                    .is_none_or(|listed| listed.elapsed() > std::time::Duration::from_secs(10))
                {
                    self.list_files();
                }
                entries.extend(mentions::filter(&files, query));
                self.menu.show(entries, query)
            }
            None => {
                if !entries.is_empty() {
                    self.menu.show(entries, query);
                }
                self.list_files()
            }
        }
    }

    /// The composer text before the caret, when the caret ends a word.
    fn mention_before_caret(&self) -> Option<String> {
        let buffer = self.composer.buffer();
        let caret = buffer.iter_at_mark(&buffer.get_insert());
        (caret.is_end() || caret.char().is_whitespace())
            .then(|| buffer.text(&buffer.start_iter(), &caret, false).into())
    }

    fn list_files(&self) {
        if self.listing_files.replace(true) {
            return;
        }
        let root = self.cwd.clone();
        let weak = self.this.borrow().clone();
        glib::spawn_future_local(async move {
            let files = gtk::gio::spawn_blocking(move || mentions::list(&root))
                .await
                .unwrap_or_default();
            if let Some(ui) = weak.upgrade() {
                ui.listing_files.set(false);
                ui.files_listed.set(Some(std::time::Instant::now()));
                *ui.files.borrow_mut() = Some(Rc::new(files));
                ui.update_menu();
            }
        });
    }

    /// Replaces the `@` mention before the caret with the chosen path. A folder stays open so
    /// its files can be typed next.
    fn insert_mention(&self, entry: &commands::Entry) {
        let buffer = self.composer.buffer();
        let mut end = buffer.iter_at_mark(&buffer.get_insert());
        let Some(query) = self
            .mention_before_caret()
            .and_then(|before| mentions::typed(&before).map(|query| query.chars().count()))
        else {
            return;
        };
        let mut start = end;
        start.backward_chars(query as i32 + 1);
        buffer.delete(&mut start, &mut end);
        let separator = if entry.owner == commands::Owner::Folder {
            ""
        } else {
            " "
        };
        buffer.insert(&mut start, &format!("@{}{separator}", entry.name));
        self.composer.grab_focus();
    }

    fn set_draft(&self, text: &str) {
        self.recall.borrow_mut().take();
        let buffer = self.composer.buffer();
        let had_pastes = !self.pastes.is_empty();
        self.pastes.clear(&buffer);
        buffer.set_text(text);
        buffer.place_cursor(&buffer.end_iter());
        if had_pastes {
            self.refresh_controls();
            self.update_menu();
        }
    }

    fn set_message(self: &Rc<Self>, message: &Message) {
        self.set_draft(&message.text);
        let buffer = self.composer.buffer();
        let cursor = buffer.end_iter();
        for id in &message.images {
            self.add_paste(&cursor, pastes::Content::Image(id.clone()));
        }
        if !message.images.is_empty() {
            self.refresh_controls();
            self.update_menu();
        }
    }

    fn recall_prompt(self: &Rc<Self>, older: bool) -> bool {
        let buffer = self.composer.buffer();
        // Replacing the draft while an image is read would drop the image when it arrives.
        if buffer.has_selection() || self.queue_edit.borrow().is_some() || self.pasting_image.get()
        {
            return false;
        }
        let caret = buffer.iter_at_mark(&buffer.get_insert());
        let edge = if older {
            buffer.start_iter()
        } else {
            buffer.end_iter()
        };
        let recalling = self.recall.borrow().is_some();
        // Enter only at the beginning of the draft. Within history, wrapped lines keep
        // their normal caret movement until the first or last display line is reached.
        let at_edge = caret == edge
            || (recalling
                && self.composer.iter_location(&caret).y()
                    == self.composer.iter_location(&edge).y());
        if !at_edge || (!older && !recalling) {
            return false;
        }
        let recall = self.recall.borrow_mut().take();
        if let Some((position, prompt)) = self
            .transcript
            .adjacent_prompt(recall.as_ref().map(|state| state.position), older)
        {
            let mut state = recall.unwrap_or_else(|| {
                let draft = self.composed();
                PromptRecall {
                    position,
                    menu_dismissed: self.menu_dismissed.borrow().as_deref()
                        == Some(draft.text.as_str()),
                    draft,
                    cursor: caret.offset(),
                }
            });
            state.position = position;
            self.set_message(&prompt);
            if older {
                buffer.place_cursor(&buffer.start_iter());
            }
            self.menu.hide();
            *self.menu_dismissed.borrow_mut() = Some(prompt.text);
            *self.recall.borrow_mut() = Some(state);
        } else if !older {
            let Some(state) = recall else { return false };
            let dismissed = state.menu_dismissed.then(|| state.draft.text.clone());
            self.restore_composed(state.draft);
            buffer.place_cursor(&buffer.iter_at_offset(state.cursor));
            *self.menu_dismissed.borrow_mut() = dismissed;
            self.refresh_controls();
            self.update_menu();
        } else {
            *self.recall.borrow_mut() = recall;
            return false;
        }
        self.composer.scroll_mark_onscreen(&buffer.get_insert());
        true
    }

    fn insert_paste(self: &Rc<Self>, text: &str) {
        self.recall.borrow_mut().take();
        let buffer = self.composer.buffer();
        buffer.begin_user_action();
        buffer.delete_selection(true, true);
        if text.lines().nth(1).is_some() && !text.trim().is_empty() {
            let cursor = buffer.iter_at_mark(&buffer.get_insert());
            self.add_paste(&cursor, pastes::Content::Text(text.to_owned()));
            self.refresh_controls();
            self.update_menu();
        } else {
            buffer.insert_at_cursor(text);
        }
        buffer.end_user_action();
        self.composer.scroll_mark_onscreen(&buffer.get_insert());
    }

    fn paste_text(self: &Rc<Self>, clipboard: &gtk::gdk::Clipboard) {
        let revision = self.pastes.revision.get();
        let weak = Rc::downgrade(self);
        clipboard.read_text_async(None::<&gtk::gio::Cancellable>, move |result| {
            if let (Some(ui), Ok(Some(text))) = (weak.upgrade(), result) {
                if ui.pastes.revision.get() == revision
                    && ui.composer.is_editable()
                    && !text.is_empty()
                {
                    ui.insert_paste(&text);
                }
            }
        });
    }

    /// Attaches chosen or dropped files: images as images, other files as `@` mentions of
    /// their paths, relative to the chat's folder when inside it.
    fn attach_files(self: &Rc<Self>, files: Vec<gtk::gio::File>) -> bool {
        let (images, others): (Vec<_>, Vec<_>) = files
            .into_iter()
            .map(pastes::local_file)
            .partition(pastes::is_image_file);
        let paths: Vec<_> = others.iter().filter_map(|file| file.path()).collect();
        if !paths.is_empty() && self.composer.is_editable() {
            let buffer = self.composer.buffer();
            let mut caret = self.pastes.caret(&buffer);
            let mut text = String::new();
            let mut before = caret;
            if before.backward_char() && !before.char().is_whitespace() {
                text.push(' ');
            }
            // Native file pickers can return the physical path of a symlinked chat folder.
            let physical_cwd = std::cell::LazyCell::new(|| self.cwd.canonicalize().ok());
            for path in &paths {
                let shown = path
                    .strip_prefix(&self.cwd)
                    .ok()
                    .or_else(|| path.strip_prefix(physical_cwd.as_ref()?).ok())
                    .unwrap_or(path);
                text.push_str(&format!("@{} ", shown.display()));
            }
            buffer.insert(&mut caret, &text);
            self.composer.grab_focus();
        }
        let none = images.is_empty() && paths.is_empty();
        let attached = !images.is_empty() && self.attach_image_files(images);
        if none {
            self.show_notice("Only local files can be attached.");
        }
        attached || !paths.is_empty()
    }

    fn attach_image_files(self: &Rc<Self>, files: Vec<gtk::gio::File>) -> bool {
        let count = files.len();
        self.attach_images(count, move |budget| async move {
            let mut results = Vec::with_capacity(count);
            for file in files {
                results.push(pastes::read_image_file(file, budget).await);
            }
            results
        })
    }

    /// Attaches `count` images that `read` saves within a per-image byte budget, at the cursor
    /// and in order. The budget splits what is left of the turn's shared image limit.
    fn attach_images<F: std::future::Future<Output = Vec<anyhow::Result<String>>> + 'static>(
        self: &Rc<Self>,
        count: usize,
        read: impl FnOnce(u64) -> F,
    ) -> bool {
        if self.pasting_image.get() || !self.composer.is_editable() {
            return false;
        }
        if self.ready.get() && !self.catalog.borrow().images {
            self.show_notice("This agent does not accept image input.");
            return false;
        }
        if self.pastes.images().len() + count > runtime::MAX_PASTED_IMAGES {
            self.show_notice("Attach at most four images.");
            return false;
        }
        let left = runtime::MAX_PASTED_BYTES.saturating_sub(self.pastes.image_bytes());
        let budget = left / count as u64;
        // Below this even a small screenshot no longer fits.
        if budget < 64 * 1024 {
            self.show_notice("Attached images must total at most 5 MiB.");
            return false;
        }
        let read = read(budget);
        self.pasting_image.set(true);
        self.update_menu();
        self.refresh_controls();
        let revision = self.pastes.revision.get();
        let weak = Rc::downgrade(self);
        // AppKit can dispatch a drop on a temporary GLib context that ends with the drag.
        glib::MainContext::default().spawn_local(async move {
            let results = read.await;
            let Some(ui) = weak.upgrade() else { return };
            ui.pasting_image.set(false);
            if ui.pastes.revision.get() == revision && ui.composer.is_editable() {
                // Every distinct reason an image was left out, not only the last.
                let mut notices: Vec<String> = Vec::new();
                for result in results {
                    match result {
                        Ok(id) => {
                            ui.recall.borrow_mut().take();
                            let buffer = ui.composer.buffer();
                            let cursor = ui.pastes.caret(&buffer);
                            ui.add_paste(&cursor, pastes::Content::Image(id));
                        }
                        Err(error) => {
                            let error = error.to_string();
                            if !notices.contains(&error) {
                                notices.push(error);
                            }
                        }
                    }
                }
                ui.show_notice(&notices.join(" "));
                ui.composer.grab_focus();
            }
            ui.refresh_controls();
            ui.update_menu();
        });
        true
    }

    fn add_paste(self: &Rc<Self>, cursor: &gtk::TextIter, content: pastes::Content) {
        let weak = Rc::downgrade(self);
        self.pastes
            .push(&self.composer, cursor, content, move |mark| {
                if let Some(ui) = weak.upgrade() {
                    ui.remove_paste(mark);
                    ui.composer.grab_focus();
                }
            });
        self.save_draft();
    }
    fn remove_paste(&self, mark: &gtk::TextMark) {
        if self.pastes.remove(&self.composer.buffer(), mark) {
            self.refresh_controls();
            self.update_menu();
            self.save_draft();
        }
    }

    /// Keeps the unsent draft and the queue across restarts. A queued message being edited,
    /// or a recalled prompt, holds the composer in place of the draft, which is saved instead.
    fn build_draft(&self) -> Option<drafts::Draft> {
        // Until the saved draft is read, the empty composer is not the draft.
        if self.loading_history.get() {
            return None;
        }
        let draft = if let Some(edit) = self.queue_edit.borrow().as_ref() {
            edit.draft.clone()
        } else if let Some(recall) = self.recall.borrow().as_ref() {
            recall.draft.clone()
        } else {
            self.composed()
        };
        let queue = self
            .queue
            .borrow()
            .iter()
            .map(|entry| drafts::Queued {
                message: entry.message.clone(),
                settings: entry.settings.clone(),
                external: entry.external,
            })
            .collect();
        Some(drafts::Draft {
            text: draft.text,
            pastes: draft.pastes,
            queue,
            ..drafts::Draft::default()
        })
    }

    fn save_draft(&self) {
        if let Some(draft) = self.build_draft() {
            drafts::save_async(self.history_id, &draft);
        }
    }

    fn save_draft_sync(&self) {
        if let Some(draft) = self.build_draft() {
            drafts::save(self.history_id, &draft);
        }
    }

    /// Puts `text` at the caret: a mention within the line, anything longer on lines of its own.
    fn insert_text(&self, text: &str) {
        let buffer = self.composer.buffer();
        let mut caret = self.pastes.caret(&buffer);
        let mut text = text.to_owned();
        if text.contains('\n') && !caret.starts_line() {
            text.insert(0, '\n');
        }
        buffer.insert(&mut caret, &text);
        buffer.place_cursor(&caret);
        self.composer.grab_focus();
    }

    /// Adds `text` to the draft as a Markdown quote, on lines of its own at the caret.
    fn quote(&self, text: &str) {
        let buffer = self.composer.buffer();
        let mut caret = self.pastes.caret(&buffer);
        let mut quoted: String = text
            .trim_end()
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect();
        quoted.push('\n');
        if !caret.starts_line() {
            quoted.insert(0, '\n');
        }
        buffer.insert(&mut caret, &quoted);
        buffer.place_cursor(&caret);
        self.composer.grab_focus();
    }

    fn complete_command(&self, entry: &commands::Entry) {
        if entry.is_path() {
            return self.insert_mention(entry);
        }
        self.set_draft(&format!("/{} ", entry.name));
        self.composer.grab_focus();
    }

    /// Commands with arguments wait for them; others are sent at once.
    fn choose_command(self: &Rc<Self>, entry: commands::Entry) {
        if entry.takes_input() || entry.is_path() {
            self.complete_command(&entry);
        } else {
            self.set_draft(&format!("/{}", entry.name));
            self.activate_send();
        }
        self.composer.grab_focus();
    }

    /// Opens a copy of this conversation in a new tab beside this one. The agent continues
    /// the copy in a conversation of its own, so neither chat changes the other.
    fn fork_conversation(&self) {
        let records = match self.saved_records() {
            Ok(records) => records,
            Err(error) => {
                self.show_notice(&format!("Could not fork the conversation: {error}"));
                return;
            }
        };
        self.open_copy(records, None, Message::default(), true, Vec::new());
    }

    /// Asks `question` in a new tab holding a copy of this conversation; this chat stays as
    /// it is.
    fn ask_aside(&self, question: Message, settings: Settings) -> bool {
        if self.provider == Some(Provider::Claude) && self.native_id.borrow().is_none() {
            self.show_notice("Send a message in this Claude chat before asking a side question.");
            return false;
        }
        let records = match self.saved_records() {
            Ok(records) => records,
            Err(error) => {
                self.show_notice(&format!("Could not copy the conversation: {error}"));
                return false;
            }
        };
        // The question stays in the composer when no copy opens for it.
        self.open_copy(
            records,
            None,
            Message::default(),
            true,
            vec![(question, settings, false)],
        )
    }

    fn saved_records(&self) -> Result<Vec<chat_history::Record>, chat_history::Error> {
        Ok(chat_history::Store::open()?.load(self.history_id)?.records)
    }

    /// Opens `records` in a new chat that continues this conversation's copy, ending at Claude's
    /// message or Codex's turn `at`, with `draft` in its composer.
    fn open_copy(
        &self,
        mut records: Vec<chat_history::Record>,
        at: Option<String>,
        draft: Message,
        keep: bool,
        queue: Vec<(Message, Settings, bool)>,
    ) -> bool {
        let Some(provider) = self.provider else {
            return false;
        };
        let from = self.native_id.borrow().clone();
        // Before Codex has a native turn, a side question starts a new thread with the
        // local transcript. A fork or rewind still needs its source.
        if from.is_none() && (provider != Provider::Codex || queue.is_empty()) {
            return false;
        }
        let id = SurfaceId::new();
        // A session opened as a chat can have no messages to copy; the copy is started by
        // name first, as such a chat was.
        let title = records
            .iter()
            .find_map(|record| match record {
                chat_history::Record::Begin {
                    prompt,
                    steer: false,
                    own: false,
                    ..
                } => Some(prompt.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "Forked conversation".into());
        let copied = (|| -> Result<(), chat_history::Error> {
            let mut store = chat_history::Store::open()?;
            store.start(id, provider.name(), &self.cwd, &title)?;
            // Claude copies into a session ID chosen here; Codex reports the new thread's.
            if provider == Provider::Claude {
                records.push(chat_history::Record::Session {
                    native_id: uuid::Uuid::new_v4().to_string(),
                });
            }
            store.append(id, provider.name(), &self.cwd, &records)?;
            store.save_settings(
                id,
                &Settings {
                    confirmed_access: false,
                    ..self.draft_settings()
                },
            )
        })();
        if let Err(error) = copied {
            self.show_notice(&format!("Could not copy the conversation: {error}"));
            return false;
        }
        if from.is_some() {
            drafts::save_fork(id, &runtime::Fork { from, at });
        }
        (self.restart_cb.borrow_mut())(super::pane_terminal::ChatRestart {
            pane: self.pane.get(),
            history: self.history_id,
            agent: provider.name().into(),
            cwd: self.cwd.clone(),
            // A copy restores its own saved settings; nothing confirmed here carries over.
            catalog: Catalog::default(),
            settings: Settings {
                confirmed_access: false,
                ..self.draft_settings()
            },
            carried: super::pane_terminal::Carried { queue, draft },
            copy: Some(id),
            keep,
        });
        true
    }

    /// Opens a copy of the conversation through the `turn`th turn in a new tab; this chat
    /// stays as it is.
    fn fork_from(self: &Rc<Self>, turn: usize) {
        let plan = match self.saved_records() {
            Ok(records) => self
                .transcript
                .prompt_of(turn)
                .and_then(|prompt| rewind::fork_plan(records, turn, &prompt.text)),
            Err(error) => {
                self.show_notice(&format!("Could not fork the conversation: {error}"));
                return;
            }
        };
        let Some(plan) = plan else { return };
        // Through the last turn the whole conversation is copied, which needs no end point.
        if plan.at.is_none() && turn + 1 < self.transcript.turn_count() {
            self.show_notice(
                "This chat cannot fork from a turn that ran before forking from a turn was available.",
            );
            return;
        }
        self.open_copy(plan.records, plan.at, plan.prompt, true, Vec::new());
    }

    fn rewind_plan(&self, turn: usize) -> Option<rewind::Plan> {
        match self.saved_records() {
            Ok(records) => self
                .transcript
                .prompt_of(turn)
                .and_then(|prompt| rewind::plan(records, turn, &prompt.text)),
            Err(error) => {
                self.show_notice(&format!("Could not rewind the conversation: {error}"));
                None
            }
        }
    }

    /// Goes back to the `turn`th turn: later turns leave the chat and its prompt returns to the
    /// composer. With `files`, Claude first undoes its file changes since that turn; otherwise
    /// files on disk stay as they are. The whole conversation stays in Agent sessions.
    fn rewind(self: &Rc<Self>, turn: usize, files: bool) {
        let Some(plan) = self.rewind_plan(turn) else {
            return;
        };
        if turn > 0 && plan.at.is_none() {
            self.show_notice(
                "This chat cannot rewind to a turn that ran before rewinding was available.",
            );
            return;
        }
        if let Some(message) = plan.files_from.clone().filter(|_| files) {
            if self.try_input(Input::RewindFiles { message }) {
                *self.rewinding.borrow_mut() = Some((turn, plan));
            }
            return;
        }
        self.finish_rewind(turn, plan);
    }

    fn finish_rewind(self: &Rc<Self>, turn: usize, plan: rewind::Plan) {
        if turn == 0 {
            self.set_message(&plan.prompt);
            return self.new_conversation();
        }
        self.open_copy(plan.records, plan.at, plan.prompt, false, Vec::new());
    }

    /// Replaces this chat with a new conversation; its history stays in Agent sessions.
    fn new_conversation(&self) {
        let Some(provider) = self.provider else {
            return;
        };
        self.cancel_continue();
        if self.commands.borrow().is_some() {
            self.queue_paused.set(true);
            let _ = self.try_input(Input::End);
        }
        // A `/clear` in the composer has just run. Later commands in the queue still run in order.
        let draft = Some(self.message())
            .filter(|draft| !is_clear(draft))
            .unwrap_or_default();
        let queue = self
            .queue
            .borrow_mut()
            .drain(..)
            .map(|entry| (entry.message, entry.settings, entry.external))
            .collect();
        // The draft and the queue go on in the new conversation; this one keeps no copy.
        if let Some(save) = self.draft_save.take() {
            save.remove();
        }
        drafts::save(self.history_id, &drafts::Draft::default());
        let restart = super::pane_terminal::ChatRestart {
            pane: self.pane.get(),
            history: self.history_id,
            agent: provider.name().into(),
            cwd: self.cwd.clone(),
            catalog: self.catalog.borrow().clone(),
            // Elevated access is confirmed again for every new connection.
            settings: Settings {
                confirmed_access: false,
                ..self.draft_settings()
            },
            carried: super::pane_terminal::Carried { queue, draft },
            copy: None,
            keep: false,
        };
        (self.restart_cb.borrow_mut())(restart);
    }

    fn update_settings_summary(&self) {
        // Plan replaces the access level with read-only for the turn.
        let access = if self.plan.is_active() {
            Some("Plan".into())
        } else {
            self.access.selected_label()
        };
        let text = [
            self.model.selected_label(),
            self.effort.selected_label(),
            self.speed.selected_label(),
            access,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        // Without the summary the button would be blank and its menu unreachable.
        self.settings_summary
            .set_label(if text.is_empty() { "Settings" } else { &text });
        self.settings_summary
            .set_tooltip_text((!text.is_empty()).then_some(text.as_str()));
    }

    fn draft(&self) -> String {
        let buffer = self.composer.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .into()
    }

    fn message(&self) -> Message {
        Message {
            text: self.draft(),
            images: self.pastes.images(),
        }
    }

    fn composed(&self) -> Composed {
        self.pastes.composed(&self.composer.buffer())
    }

    /// Fills the composer with `composed`, its pasted text as chips again.
    fn restore_composed(self: &Rc<Self>, composed: Composed) {
        self.set_draft(&composed.text);
        let buffer = self.composer.buffer();
        let had_pastes = !composed.pastes.is_empty();
        let mut inserted = 0;
        for (offset, content) in composed.pastes {
            let size = buffer.char_count();
            self.add_paste(
                &buffer.iter_at_offset(offset.saturating_add(inserted)),
                content,
            );
            inserted += buffer.char_count() - size;
        }
        buffer.place_cursor(&buffer.end_iter());
        if had_pastes {
            self.refresh_controls();
            self.update_menu();
        }
    }

    fn has_draft(&self) -> bool {
        self.pasting_image.get() || !self.pastes.is_empty() || !self.draft().trim().is_empty()
    }

    fn publish_activity(&self) {
        // A connected chat is an agent even between turns, like a terminal agent.
        let activity = if self.commands.borrow().is_none() {
            None
        } else if !self.busy.get() {
            self.ready.get().then_some(AgentActivity::Idle)
        } else if !self.stopping.get() && self.waiting() > 0 {
            Some(AgentActivity::NeedsInput)
        } else {
            Some(AgentActivity::Running)
        };
        let previous = self.activity.replace(activity);
        if previous != activity {
            self.update_progress();
            (self.activity_changed.borrow_mut())(self.pane.get());
            self.notify(previous, activity);
        }
    }

    fn update_progress(&self) {
        let background =
            self.ready.get() && !self.busy.get() && !self.transcript.running_agents().is_empty();
        self.status.set_visible(
            self.loading_history.get() || self.connecting.get() || self.busy.get() || background,
        );
        if background {
            self.status.set_label("Background work");
        }
        let reason = if self.loading_history.get() {
            Some("Loading history…")
        } else if self.loading_earlier.get() {
            Some("Loading earlier messages…")
        } else if self.connecting.get() {
            Some("Connecting…")
        } else if self.activity.get() == Some(AgentActivity::Running) {
            Some("Working")
        } else if background {
            Some("Waiting for background work")
        } else {
            None
        };
        self.working.set_tooltip_text(reason);
        self.working.set_spinning(reason.is_some());
        self.working.set_visible(reason.is_some());
    }

    /// Tells the user that a turn ended or waits for them, as a terminal agent's hooks do.
    /// The window leaves out a notification for the chat the user is looking at.
    fn notify(&self, previous: Option<AgentActivity>, now: Option<AgentActivity>) {
        use flowmux_core::NotificationLevel;
        let (Some(runtime), Some(provider)) = (&self.runtime, self.provider) else {
            return;
        };
        let agent = provider.name();
        let (title, level, body) = match (previous, now) {
            (
                Some(AgentActivity::Running | AgentActivity::NeedsInput),
                Some(AgentActivity::Idle),
            ) => {
                let prompt = self
                    .transcript
                    .adjacent_prompt(None, true)
                    .map(|(_, prompt)| prompt.text)
                    .unwrap_or_default();
                let line = prompt
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect();
                (
                    format!("{agent} ready"),
                    NotificationLevel::TurnCompleted,
                    line,
                )
            }
            (Some(AgentActivity::Running), Some(AgentActivity::NeedsInput)) => (
                format!("{agent} needs your input"),
                NotificationLevel::NeedsInput,
                "Waiting for your answer".to_owned(),
            ),
            _ => return,
        };
        let socket = flowmux_config::paths::runtime_socket_for_pid(std::process::id());
        let pane = self.pane.get();
        // The chat's own tab, so a chat behind another tab still notifies and its notification
        // opens it.
        let surface = self.surface.get();
        runtime.spawn(async move {
            let request = flowmux_ipc::protocol::Request::Notify {
                pane: Some(pane),
                surface: Some(surface),
                title,
                body,
                level,
            };
            let sent = match flowmux_ipc::client::Client::connect(&socket).await {
                Ok(client) => client.call(request).await.map(drop),
                Err(error) => Err(error),
            };
            if let Err(error) = sent {
                tracing::warn!(%error, "unable to notify about the chat");
            }
        });
    }

    fn refresh_controls(&self) {
        self.update_progress();
        let ready = self.ready.get();
        let editing = self.queue_edit.borrow().is_some();
        // An offline chat still offers New conversation, so a chat that cannot
        // resume is never a dead end; its settings wait for the agent.
        let offline = !ready && !self.connecting.get() && !self.loading_history.get();
        self.details.set_sensitive((ready || offline) && !editing);
        if offline {
            self.details.set_visible(true);
        }
        for section in [
            &self.model.section,
            &self.orchestrator.section,
            &self.effort.section,
            &self.speed.section,
            &self.access.section,
        ] {
            section.set_sensitive(ready);
        }
        self.plan.set_sensitive(ready);
        self.end.set_sensitive(self.commands.borrow().is_some());
        // Claude and Codex copy a conversation natively; it needs a turn and no turn running,
        // except that Claude also copies one whose turn still runs.
        let forks = matches!(self.provider, Some(Provider::Claude | Provider::Codex));
        self.fork.set_visible(forks);
        let started = forks && ready && self.native_id.borrow().is_some();
        let copyable = started && !self.busy.get();
        self.fork
            .set_sensitive(copyable || (started && self.provider == Some(Provider::Claude)));
        self.transcript.set_rewindable(copyable && !editing);
        self.refresh_send_button();
    }

    fn refresh_send_button(&self) {
        let ready = self.ready.get();
        let editing = self.queue_edit.borrow().is_some();
        let has_draft = self.has_draft();
        let stop = self.stop_mode(has_draft);
        if stop {
            self.send.remove_css_class("suggested-action");
        } else {
            self.send.add_css_class("suggested-action");
        }
        let (action, icon, tooltip, enabled) = if stop {
            (
                "Stop",
                Some("media-playback-stop-symbolic"),
                "Stop this turn · Type to queue another message",
                !self.stopping.get(),
            )
        } else if editing {
            (
                "Save queued message",
                Some("object-select-symbolic"),
                "Enter to save changes · Esc to cancel · Shift+Enter for a new line",
                has_draft,
            )
        } else if ready {
            // A running turn queues the message; the button still reads Send.
            let tooltip = if self.busy.get() {
                "Enter to queue · Shift+Enter for a new line"
            } else {
                "Enter to send · Shift+Enter for a new line"
            };
            ("Send", None, tooltip, has_draft)
        } else {
            (
                "Connect",
                Some("network-transmit-receive-symbolic"),
                "Connect to the agent",
                !self.loading_history.get()
                    && !self.connecting.get()
                    && self.provider.is_some()
                    && self.runtime.is_some(),
            )
        };
        if let Some(icon) = icon {
            self.send.set_icon_name(icon);
            // GTK keeps the old label relation when switching to an icon.
            self.send
                .reset_relation(gtk::AccessibleRelation::LabelledBy);
        } else {
            self.send.set_label(action);
        }
        self.send
            .update_property(&[gtk::accessible::Property::Label(action)]);
        self.send.set_tooltip_text(Some(tooltip));
        self.send
            .set_sensitive(enabled && !self.pasting_image.get());
    }

    /// A running turn with an empty composer turns the send button into Stop.
    fn stop_mode(&self, has_draft: bool) -> bool {
        self.busy.get() && self.queue_edit.borrow().is_none() && !has_draft
    }

    fn show_notice(&self, message: &str) {
        self.notice.add_css_class("error");
        self.notice.set_label(message);
        self.notice.set_visible(!message.is_empty());
    }

    /// A notice that reports no problem.
    fn show_info(&self, message: &str) {
        self.show_notice(message);
        self.notice.remove_css_class("error");
    }

    /// Once a fork's copy has its own session `native_id`, records in Session Flow that it was
    /// forked from its source, as a fork made there is, and forgets what it copied.
    fn settle_fork(&self, native_id: &str) {
        let source = drafts::load_fork(self.history_id).and_then(|fork| fork.from);
        drafts::forget_fork(self.history_id);
        let (Some(source), Some(agent)) = (
            source.filter(|source| source != native_id),
            self.provider.and_then(|provider| {
                flowmux_state::session_history::SessionAgent::from_name(provider.name())
            }),
        ) else {
            return;
        };
        let child = native_id.to_owned();
        let recorded = gtk::gio::spawn_blocking(move || -> std::io::Result<()> {
            use flowmux_state::session_flow::{session_key, FlowStore};
            // A chat runs its agent with Flowmux's own environment, so its sessions are in
            // the agent's default home.
            let home = agent
                .history_home(|key| std::env::var_os(key).map(PathBuf::from))
                .ok_or_else(|| std::io::Error::other("The agent's home is unknown"))?;
            let edge = (
                session_key(agent, &home, &source)?,
                session_key(agent, &home, &child)?,
            );
            FlowStore::open(&FlowStore::default_path()?)?.import(&[], &[edge])
        });
        glib::spawn_future_local(async move {
            if let Ok(Err(error)) = recorded.await {
                tracing::warn!(%error, "unable to record the chat's fork in Session Flow");
            }
        });
    }

    /// Drops a Continue waiting for the usage limit to reset.
    fn cancel_continue(&self) {
        if let Some(timer) = self.continue_timer.take() {
            timer.remove();
        }
    }

    /// Answers the last turn's waiting permission requests with their allow-once choice, as a
    /// click on it would, when the experimental option allows this agent's requests without
    /// asking. A question or a plan always waits for the user.
    fn allow_waiting(&self) {
        let options = (self.read_options)();
        let checked = self.provider.is_some_and(|agent| {
            options
                .chat_auto_allow_agents
                .iter()
                .any(|name| name == agent.name())
        });
        if !options.chat_auto_allow || !checked || self.stopping.get() {
            return;
        }
        // Without its agent, as in a chat tab that went offline, a request stays with the
        // user; the user asked nothing, so no notice says the agent took no request.
        let commands = self.commands.borrow();
        let Some(commands) = commands.as_ref() else {
            return;
        };
        for (id, choice) in self.transcript.waiting() {
            let Some((selected, label)) = choice else {
                continue;
            };
            if self.allowed.borrow().contains_key(&id) {
                continue;
            }
            let sent = commands.try_send(Input::Respond {
                id: id.clone(),
                selected,
                answers: Vec::new(),
                automatic: true,
            });
            if sent.is_ok() {
                // A click meanwhile would send a second answer the agent ignores, while the
                // card went on to read as allowed.
                self.transcript.set_answerable(&id, false);
                self.allowed.borrow_mut().insert(id, label);
            }
        }
    }

    /// How many requests of the last turn wait for the user. One answered for them does not,
    /// while the Agent Host has yet to confirm its answer.
    fn waiting(&self) -> usize {
        let allowed = self.allowed.borrow();
        self.transcript
            .waiting()
            .iter()
            .filter(|(id, _)| !allowed.contains_key(id))
            .count()
    }

    fn try_input(&self, command: Input) -> bool {
        if self
            .commands
            .borrow()
            .as_ref()
            .is_some_and(|channel| channel.try_send(command).is_ok())
        {
            return true;
        }
        self.show_notice("The agent is not accepting requests. Try again.");
        false
    }

    fn activate_send(self: &Rc<Self>) {
        if self.pasting_image.get() {
            return;
        }
        let editing = self.queue_edit.borrow().is_some();
        let message = self.message();
        if !editing && !self.ready.get() {
            if !self.connecting.get() {
                self.connect();
            }
            return;
        }
        if message.text.trim().is_empty() && message.images.is_empty() {
            return;
        }
        if message.text.len() > 128 * 1024 {
            self.show_notice("The message is too long. Limit messages to 128 KiB.");
            return;
        }
        if editing {
            self.finish_queue_edit(Some(message));
            return;
        }
        // Access is confirmed only for a message this chat's agent receives, after mentions.
        self.submit_draft(message, self.draft_settings());
    }

    fn needs_confirmation(&self, settings: &Settings) -> bool {
        !settings.confirmed_access
            && !settings.plan
            && self.catalog.borrow().access.choices.iter().any(|choice| {
                settings.access.as_ref() == Some(&choice.id)
                    && runtime::starts_with_elevated_access(choice)
            })
    }

    fn authorize(
        self: &Rc<Self>,
        mut settings: Settings,
        run: impl Fn(&Rc<Self>, Settings) + 'static,
    ) {
        settings.confirmed_access |= settings.access.is_some()
            && self.confirmed_access.borrow().as_ref() == settings.access.as_ref();
        if self.needs_confirmation(&settings) {
            let Some(root) = self.root.upgrade() else {
                return;
            };
            let Some(connection) = self
                .commands
                .borrow()
                .as_ref()
                .map(|sender| sender.downgrade())
            else {
                return;
            };
            let dialog = adw::AlertDialog::new(Some("Allow full access?"), Some("This agent can run with broader permissions in this chat. The choice resets when the connection ends."));
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("allow", "Allow for this chat");
            dialog.set_response_appearance("allow", adw::ResponseAppearance::Destructive);
            dialog.set_close_response("cancel");
            let weak = Rc::downgrade(self);
            dialog.connect_response(None, move |_, response| {
                if response == "allow" {
                    if let (Some(ui), Some(connection)) = (weak.upgrade(), connection.upgrade()) {
                        if ui
                            .commands
                            .borrow()
                            .as_ref()
                            .is_some_and(|sender| sender.same_channel(&connection))
                        {
                            let mut settings = settings.clone();
                            settings.confirmed_access = true;
                            *ui.confirmed_access.borrow_mut() = settings.access.clone();
                            run(&ui, settings);
                        }
                    }
                }
            });
            dialog.present(Some(&root));
        } else {
            run(self, settings);
        }
    }

    fn submit_draft(self: &Rc<Self>, message: Message, settings: Settings) {
        // A word such as `@codex` may name an open agent the chat has not listed lately.
        // Trailing punctuation is not part of the name, as for the mention itself.
        let names_someone = message.text.split(char::is_whitespace).any(|word| {
            let word = word.trim_end_matches(|c: char| ",.:;!?)".contains(c));
            word.len() > 1 && word.starts_with('@') && !word.contains('/') && !word.contains('.')
        });
        let stale = self
            .peers_listed
            .get()
            .is_none_or(|listed| listed.elapsed() > std::time::Duration::from_secs(10));
        if names_someone && stale {
            let weak = Rc::downgrade(self);
            self.list_peers(move || {
                if let Some(ui) = weak.upgrade().filter(|ui| ui.message() == message) {
                    ui.send_draft(message, settings);
                }
            });
            return;
        }
        self.send_draft(message, settings);
    }

    /// Sends the draft: to the open agents it mentions, or else to this chat's agent.
    fn send_draft(self: &Rc<Self>, message: Message, settings: Settings) {
        let peers = self.peers.borrow().clone();
        let mentioned: Vec<ChatPeer> = mentions::mentioned(&message.text, &peers)
            .into_iter()
            .cloned()
            .collect();
        if !mentioned.is_empty() {
            if !message.images.is_empty() {
                self.show_notice(
                    "A message to another agent carries text only. Remove its images to send it.",
                );
                return;
            }
            let agent = self.provider.map_or("Flowmux", |provider| provider.name());
            let prompt = peer_message(&message.text, agent, self.surface.get());
            let names: Vec<String> = mentioned
                .iter()
                .map(|peer| format!("@{}", peer.name))
                .collect();
            self.show_info(&format!("Sending to {}…", names.join(", ")));
            for peer in mentioned {
                let Some(sent) = (self.send_to_peer_cb)(peer.surface, prompt.clone()) else {
                    self.show_notice("Could not reach the window to send the message.");
                    return;
                };
                let weak = Rc::downgrade(self);
                let message = message.clone();
                glib::spawn_future_local(async move {
                    let result = sent
                        .await
                        .unwrap_or_else(|_| Err("The window did not answer.".into()));
                    if let Some(ui) = weak.upgrade() {
                        match result {
                            Ok(()) => ui.show_info(&format!("Sent to @{}.", peer.name)),
                            Err(error) => {
                                // An undelivered message returns to an empty composer.
                                if ui.message().text.trim().is_empty() {
                                    ui.set_message(&message);
                                }
                                ui.show_notice(&format!(
                                    "Could not send to @{}: {error}",
                                    peer.name
                                ));
                            }
                        }
                    }
                });
            }
            self.set_draft("");
            return;
        }
        // While the confirmation is open, Add to Chat or a drop can still add to the composer;
        // that stays for the next message.
        self.authorize(settings, move |ui, settings| {
            if ui.submit(message.clone(), settings, false).is_ok() {
                // What the reader sends shows at the end, wherever they had scrolled; a side
                // question opens beside this chat and leaves their place.
                if side_question(ui.provider, &message).is_none() {
                    ui.transcript.show_latest();
                }
                if ui.message() == message {
                    ui.set_draft("");
                }
            }
        });
    }

    /// Lists the window's other agents for mentions, then calls `listed`.
    fn list_peers(self: &Rc<Self>, listed: impl FnOnce() + 'static) {
        let Some(reply) = (self.peers_cb)(self.surface.get()) else {
            return listed();
        };
        self.listing_peers.set(true);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let peers = reply.await.unwrap_or_default();
            if let Some(ui) = weak.upgrade() {
                ui.listing_peers.set(false);
                ui.peers_listed.set(Some(std::time::Instant::now()));
                let named = name_peers(peers, &ui.peers.borrow());
                *ui.peers.borrow_mut() = Rc::new(named);
                ui.update_menu();
            }
            listed();
        });
    }

    /// Sends the message, or queues it behind a running turn.
    fn submit(
        self: &Rc<Self>,
        message: Message,
        settings: Settings,
        external: bool,
    ) -> Result<Submitted, String> {
        if matches!(self.provider, Some(Provider::Claude | Provider::Codex))
            && matches!(commands::parse(&message.text), Some(("side" | "btw", "")))
        {
            let notice = "Add a question after the command to open a side conversation.";
            self.show_notice(notice);
            return Err(notice.into());
        }
        // A message sent now goes first; a Continue waiting for the limit to reset is dropped.
        self.cancel_continue();
        let submitted = if self.busy.get() {
            let mut queue = self.queue.borrow_mut();
            if queue.len() >= MAX_QUEUED {
                self.show_notice("The message queue is full.");
                return Err("The message queue is full.".into());
            }
            let id = self.next_queue_id.get();
            self.next_queue_id.set(id + 1);
            queue.push_back(QueuedPrompt {
                id,
                message,
                settings,
                external,
            });
            if self.stopping.get() {
                self.queue_paused.set(false);
            }
            Submitted::Queued
        } else {
            if !self.send_message(message, settings) {
                return Err("The agent did not accept the message.".into());
            }
            if external {
                self.last_message.borrow_mut().take();
            }
            if self.queue.borrow().is_empty() {
                self.queue_paused.set(false);
            }
            Submitted::Sent
        };
        self.refresh_queue();
        self.refresh_controls();
        Ok(submitted)
    }

    fn draft_settings(&self) -> Settings {
        let access = if self.plan.is_active() {
            Some("read-only".into())
        } else {
            self.access.selected()
        };
        Settings {
            model: self.orchestrator.model(self.model.selected()),
            orchestrator: self.orchestrator.selected(),
            effort: self.effort.selected(),
            speed: self.speed.selected(),
            confirmed_access: access.is_some()
                && self.confirmed_access.borrow().as_ref() == access.as_ref(),
            access,
            plan: self.plan.is_active(),
        }
    }

    fn send_message(&self, message: Message, settings: Settings) -> bool {
        if !self.ready.get() || self.busy.get() {
            return false;
        }
        // The agent's own `/clear` would leave this transcript in place; start over instead.
        if is_clear(&message) {
            self.new_conversation();
            return true;
        }
        // `/side` asks in a copy of the conversation, beside this one.
        if let Some(question) = side_question(self.provider, &message) {
            return self.ask_aside(question, settings);
        }
        if !message.images.is_empty() && !self.catalog.borrow().images {
            self.show_notice("This agent does not accept image input.");
            return false;
        }
        if !self.try_input(Input::Send {
            message: message.clone(),
            settings: settings.clone(),
        }) {
            return false;
        }
        *self.turn_settings.borrow_mut() = Some(settings);
        self.show_notice("");
        self.busy.set(true);
        // A conversation's first message names its tab.
        if self.transcript.turn_count() == 0 {
            if let Some(title) = chat_title(&message.text) {
                (self.titled_cb.borrow_mut())(self.pane.get(), self.history_id, title);
            }
        }
        *self.last_message.borrow_mut() = Some(message.clone());
        self.transcript.begin(message);
        self.status.set_label("Sending…");
        self.refresh_controls();
        self.publish_activity();
        true
    }

    fn stop(self: &Rc<Self>) -> bool {
        if !self.stopping.get() {
            if !self.try_input(Input::Stop) {
                return false;
            }
            self.stopping.set(true);
            self.status.set_label("Stopping…");
            self.publish_activity();
        }
        self.queue_paused.set(true);
        self.refresh_controls();
        self.refresh_queue();
        true
    }

    fn editing_id(&self) -> Option<u64> {
        self.queue_edit.borrow().as_ref().map(|edit| edit.id)
    }

    fn edit_queued(self: &Rc<Self>, id: u64) {
        if self.editing_id().is_some() {
            return;
        }
        let message = self
            .queue
            .borrow()
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.message.clone());
        let Some(message) = message else { return };
        *self.queue_edit.borrow_mut() = Some(QueueEdit {
            id,
            draft: self.composed(),
        });
        self.set_message(&message);
        self.refresh_controls();
        self.refresh_queue();
        self.composer.grab_focus();
    }

    fn finish_queue_edit(self: &Rc<Self>, message: Option<Message>) {
        let Some(edit) = self.queue_edit.borrow_mut().take() else {
            return;
        };
        if let Some(message) = message {
            if let Some(entry) = self
                .queue
                .borrow_mut()
                .iter_mut()
                .find(|entry| entry.id == edit.id)
            {
                entry.message = message;
            }
            self.show_notice("");
        }
        self.restore_composed(edit.draft);
        self.refresh_controls();
        self.refresh_queue();
        self.composer.grab_focus();
        self.send_next_queued();
    }

    fn send_now(self: &Rc<Self>, id: u64) {
        let index = self.queue.borrow().iter().position(|entry| entry.id == id);
        let Some(index) = index.filter(|_| self.editing_id() != Some(id)) else {
            return;
        };
        let blocked = self.steer_block(&self.queue.borrow()[index]);
        if !self.ready.get() {
            self.show_notice("Connect to the agent to send queued messages.");
        } else if !self.busy.get() {
            self.queue_paused.set(false);
            self.send_queued(id);
        } else if let Some(reason) = blocked {
            // Each agent's own rule decides; the running turn is never stopped for it. What
            // cannot join the turn goes first once the turn ends.
            let mut queue = self.queue.borrow_mut();
            if let Some(prompt) = queue.remove(index) {
                queue.push_front(prompt);
            }
            drop(queue);
            self.queue_paused.set(false);
            if reason == STEER_PENDING {
                self.steer_next.set(Some(id));
            }
            self.show_info(reason);
            self.refresh_queue();
        } else {
            let message = self.queue.borrow()[index].message.clone();
            let seen = self.transcript.steers_like(&message);
            if self.try_input(Input::Steer { message }) {
                self.steer_seen.set(seen);
                self.steering.set(Some(id));
                self.refresh_queue();
            }
        }
    }

    fn can_steer(&self, entry: &QueuedPrompt) -> bool {
        self.busy.get() && self.steer_block(entry).is_none()
    }

    /// Why `entry` cannot join the running turn, as its agent decides. Claude, Codex and
    /// Antigravity add a message to a running turn; other ACP agents take the next one once
    /// the turn ends, as their own CLIs do. A message queued with other settings, such as Plan,
    /// or a command, starts a turn of its own.
    fn steer_block(&self, entry: &QueuedPrompt) -> Option<&'static str> {
        let settings = &entry.settings;
        let same_settings = self.turn_settings.borrow().as_ref().is_some_and(|turn| {
            (
                &turn.model,
                &turn.access,
                &turn.effort,
                &turn.speed,
                &turn.orchestrator,
                turn.plan,
            ) == (
                &settings.model,
                &settings.access,
                &settings.effort,
                &settings.speed,
                &settings.orchestrator,
                settings.plan,
            )
        });
        if !matches!(
            self.provider,
            Some(Provider::Claude | Provider::Codex | Provider::Antigravity)
        ) {
            Some("This agent takes a message when its turn ends; this one goes first.")
        } else if self.stopping.get() {
            Some("The turn is stopping; this message goes first after it.")
        } else if self.steering.get().is_some() {
            Some(STEER_PENDING)
        } else if entry.message.images.is_empty() && commands::parse(&entry.message.text).is_some()
        {
            Some("A command runs in a turn of its own; it goes first after this turn.")
        } else if !entry.message.images.is_empty() && !self.catalog.borrow().images {
            Some("This agent does not accept image input.")
        } else if !same_settings {
            Some("Its settings differ from the running turn's; it goes first after this turn.")
        } else {
            None
        }
    }

    fn send_next_queued(self: &Rc<Self>) {
        // Wait for a pending steer's answer; sending it again would duplicate it.
        if self.queue_paused.get()
            || self.busy.get()
            || !self.ready.get()
            || self.steering.get().is_some()
        {
            return;
        }
        let next = self.queue.borrow().front().map(|entry| entry.id);
        if let Some(id) = next {
            self.send_queued(id);
        }
    }

    fn send_queued(self: &Rc<Self>, id: u64) {
        if self.editing_id() == Some(id) {
            return;
        }
        let Some(settings) = self
            .queue
            .borrow()
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.settings.clone())
        else {
            return;
        };
        self.authorize(settings, move |ui, settings| {
            if ui.editing_id() == Some(id) {
                return;
            }
            let mut queue = ui.queue.borrow_mut();
            let Some(position) = queue.iter().position(|entry| entry.id == id) else {
                return;
            };
            // Take this command out before /clear transfers the queue to the new chat.
            let entry = queue.remove(position).unwrap();
            drop(queue);
            if ui.send_message(entry.message.clone(), settings) {
                if entry.external {
                    ui.last_message.borrow_mut().take();
                }
                ui.refresh_queue();
                // A command handled here, such as /side, starts no turn; the next goes on.
                ui.send_next_queued();
            } else {
                ui.queue.borrow_mut().insert(position, entry);
                ui.queue_paused.set(true);
                ui.refresh_queue();
            }
        });
    }

    /// Moves a queued message `step` places toward the front (negative) or the back.
    fn move_queued(self: &Rc<Self>, id: u64, step: isize) {
        let mut queue = self.queue.borrow_mut();
        let Some(from) = queue.iter().position(|entry| entry.id == id) else {
            return;
        };
        let Some(to) = from.checked_add_signed(step).filter(|to| *to < queue.len()) else {
            return;
        };
        queue.swap(from, to);
        drop(queue);
        self.refresh_queue();
    }

    fn refresh_queue(self: &Rc<Self>) {
        while let Some(row) = self.queue_rows.first_child() {
            self.queue_rows.remove(&row);
        }
        let queue = self.queue.borrow();
        let count = queue.len();
        let editing = self.editing_id();
        self.queue_panel.set_visible(count > 0);
        let mut title = format!("{count} queued");
        if self.queue_paused.get() {
            title.push_str(" · Paused");
        }
        if editing.is_some() {
            title.push_str(" · Editing queued message");
        }
        self.queue_title.set_label(&title);
        for (position, entry) in queue.iter().enumerate() {
            let id = entry.id;
            let is_editing = editing == Some(id);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            let preview: String = transcript::prompt_text(&entry.message)
                .split_whitespace()
                .flat_map(|word| word.chars().chain(std::iter::once(' ')))
                .take(160)
                .collect();
            let preview = if entry.message.images.is_empty() || entry.message.text.trim().is_empty()
            {
                preview
            } else {
                format!(
                    "{} · {} image(s)",
                    preview.trim_end(),
                    entry.message.images.len()
                )
            };
            let text = label(preview.trim_end());
            text.set_wrap(false);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_hexpand(true);
            text.set_max_width_chars(30);
            text.set_tooltip_text(Some(preview.trim_end()));
            if is_editing {
                text.add_css_class("accent");
            }
            row.append(&text);
            let steering = self.steering.get() == Some(id);
            let (icon, action, tooltip) = if steering {
                (
                    "content-loading-symbolic",
                    "Steering",
                    "Adding this message to the running turn…",
                )
            } else if self.can_steer(entry) {
                (
                    "mail-send-symbolic",
                    "Steer",
                    "Steer · Add this message to the running turn",
                )
            } else if self.busy.get() {
                (
                    "go-next-symbolic",
                    "Send next",
                    "Send next · Goes first when the running turn ends",
                )
            } else {
                ("mail-send-symbolic", "Send now", "Send now")
            };
            let now = gtk::Button::from_icon_name(icon);
            now.add_css_class("flat");
            now.set_tooltip_text(Some(tooltip));
            now.update_property(&[gtk::accessible::Property::Label(action)]);
            now.set_sensitive(!is_editing && !steering);
            let weak = Rc::downgrade(self);
            now.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.send_now(id);
                }
            });
            row.append(&now);
            let (edit_icon, edit_label) = if is_editing {
                ("window-close-symbolic", "Cancel queued edit")
            } else {
                ("document-edit-symbolic", "Edit queued message")
            };
            let edit = gtk::Button::from_icon_name(edit_icon);
            edit.add_css_class("flat");
            edit.set_tooltip_text(Some(edit_label));
            edit.update_property(&[gtk::accessible::Property::Label(edit_label)]);
            edit.set_sensitive(is_editing || editing.is_none());
            let weak = Rc::downgrade(self);
            edit.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    if ui.editing_id() == Some(id) {
                        ui.finish_queue_edit(None);
                    } else {
                        ui.edit_queued(id);
                    }
                }
            });
            row.append(&edit);
            // Earlier messages send first; a message can move up or down the queue.
            for (icon, label, step, allowed) in [
                ("go-up-symbolic", "Move queued message up", -1, position > 0),
                (
                    "go-down-symbolic",
                    "Move queued message down",
                    1,
                    position + 1 < count,
                ),
            ] {
                let button = gtk::Button::from_icon_name(icon);
                button.add_css_class("flat");
                button.set_tooltip_text(Some(label));
                button.update_property(&[gtk::accessible::Property::Label(label)]);
                button.set_sensitive(allowed && editing.is_none() && !steering);
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(ui) = weak.upgrade() {
                        ui.move_queued(id, step);
                    }
                });
                row.append(&button);
            }
            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.add_css_class("flat");
            remove.set_tooltip_text(Some("Remove queued message"));
            remove.update_property(&[gtk::accessible::Property::Label("Remove queued message")]);
            remove.set_sensitive(!is_editing && !steering);
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade().filter(|ui| ui.editing_id() != Some(id)) {
                    ui.queue.borrow_mut().retain(|entry| entry.id != id);
                    ui.refresh_queue();
                }
            });
            row.append(&remove);
            self.queue_rows.append(&row);
        }
        drop(queue);
        self.save_draft();
    }

    /// Ends the chat's connection and goes on with its agent session in a terminal tab. One
    /// process at a time writes the session: the terminal opens once the Agent Host says the
    /// chat's execution ended.
    fn continue_in_terminal(self: &Rc<Self>) {
        let (Some(agent), Some(id)) = (self.provider, self.native_id.borrow().clone()) else {
            self.show_notice("This chat has no agent session yet.");
            return;
        };
        if self.busy.get() {
            self.show_notice("Wait for the turn to end before continuing in a terminal.");
            return;
        }
        if self.commands.borrow().is_none() {
            // A session the Host ended has nothing to end first; one whose state is unknown,
            // such as after a lost connection, might still run there.
            if self.ended.get() && !self.connecting.get() {
                (self.continue_cb.borrow_mut())(
                    self.pane.get(),
                    agent.name().into(),
                    self.cwd.clone(),
                    id,
                );
            } else {
                self.show_notice(
                    "Connect the chat first; it then ends and continues in a terminal.",
                );
            }
            return;
        }
        if !self.try_input(Input::End) {
            return;
        }
        self.queue_paused.set(true);
        self.refresh_queue();
        let launch = self.continue_cb.clone();
        let (pane, cwd) = (self.pane.get(), self.cwd.clone());
        *self.after_end.borrow_mut() = Some(Box::new(move || {
            (launch.borrow_mut())(pane, agent.name().into(), cwd, id);
        }));
        self.show_info("Ending the chat's session, then continuing in a terminal…");
    }

    /// Steps this chat's text size up or down, or with zero back to its usual size.
    fn zoom(&self, step: isize) {
        let Some(root) = self.root.upgrade() else {
            return;
        };
        let current = crate::theme::CHAT_ZOOM_STEPS
            .iter()
            .position(|percent| root.has_css_class(&format!("flowmux-chat-zoom-{percent}")))
            .unwrap_or(2);
        let next = if step == 0 {
            2
        } else {
            (current as isize + step).clamp(0, crate::theme::CHAT_ZOOM_STEPS.len() as isize - 1)
                as usize
        };
        root.remove_css_class(&format!(
            "flowmux-chat-zoom-{}",
            crate::theme::CHAT_ZOOM_STEPS[current]
        ));
        root.add_css_class(&format!(
            "flowmux-chat-zoom-{}",
            crate::theme::CHAT_ZOOM_STEPS[next]
        ));
    }

    /// Shows above the composer what the running turn waits on and its plan.
    fn refresh_dock(&self) {
        let waiting = self.waiting();
        // A lone permission request can be allowed from here, when all of what it asks about
        // fits: a longer command is read and answered on its card.
        let request = self
            .transcript
            .sole_permission()
            .filter(|(id, _, detail, _)| {
                waiting == 1
                    && !self.allowed.borrow().contains_key(id)
                    && detail.lines().count() <= DOCK_DETAIL_LINES
                    && detail.chars().count() <= DOCK_DETAIL_CHARS
            });
        match &request {
            Some((_, title, detail, allow)) => {
                self.dock.waiting_text.set_label(title);
                self.dock.detail.set_label(detail);
                self.dock.allow.set_label(allow);
            }
            None => self.dock.waiting_text.set_label(match waiting {
                0 => "",
                1 => "The agent is waiting for your answer.",
                _ => "The agent is waiting for your answers.",
            }),
        }
        self.dock.detail.set_visible(
            request
                .as_ref()
                .is_some_and(|request| !request.2.is_empty()),
        );
        self.dock.allow.set_visible(request.is_some());
        *self.dock.request.borrow_mut() = request.map(|request| request.0);
        self.dock.waiting.set_visible(waiting > 0);
        let plan = self.transcript.plan().filter(|_| self.busy.get());
        if let Some(plan) = &plan {
            let steps = plan.lines().count();
            let done = plan.lines().filter(|line| line.starts_with('✓')).count();
            self.dock
                .plan
                .set_label(Some(&format!("Plan · {done} of {steps} done")));
            self.dock.plan_text.set_label(plan);
        }
        self.dock.plan.set_visible(plan.is_some());
        self.dock.root.set_visible(waiting > 0 || plan.is_some());
    }

    fn handle(self: &Rc<Self>, event: Event) {
        self.handle_prepared(event, transcript::Prepared::default());
    }

    fn handle_prepared(self: &Rc<Self>, event: Event, prepared: transcript::Prepared) {
        let text_only = matches!(event, Event::Text { .. });
        let work = matches!(event, Event::Work(_) | Event::Output(_));
        self.handle_event(event, prepared);
        if work {
            self.refresh_work();
        } else if !text_only {
            self.refresh_event_status();
        }
    }

    fn refresh_work(&self) {
        self.transcript.refresh_agents();
        if !self.busy.get() {
            self.update_progress();
        }
        self.refresh_event_status();
    }

    fn refresh_event_status(&self) {
        self.refresh_dock();
        self.context
            .set_session(self.transcript.session_spent_text());
    }

    fn handle_event(self: &Rc<Self>, event: Event, prepared: transcript::Prepared) {
        if self.loading_earlier.get()
            && matches!(
                event,
                Event::Attached { .. }
                    | Event::Began { .. }
                    | Event::Text { .. }
                    | Event::Work(_)
                    | Event::Output(_)
                    | Event::Steered { .. }
                    | Event::Finished { .. }
                    | Event::Prompt(_)
                    | Event::PromptResolved { .. }
                    | Event::Spent { .. }
                    | Event::FilesRewound { .. }
                    | Event::Rejected(_)
                    | Event::Offline(_)
            )
        {
            self.earlier_changed.set(true);
        }
        match event {
            Event::Attached {
                records,
                skipped,
                skipped_completed,
                skipped_spent,
                busy,
                elapsed,
                native_id,
                settings,
            } => {
                *self.native_id.borrow_mut() = native_id;
                *self.turn_settings.borrow_mut() = busy.then(|| settings.clone());
                // Attaching again keeps what the user chose since; a new connection restores
                // the chat's last settings.
                if !self.ready.get() {
                    // A plan turn's read-only access is not the chat's selection.
                    let access = settings.access.filter(|_| !settings.plan);
                    self.startup_settings
                        .borrow_mut()
                        .get_or_insert(Settings { access, ..settings });
                }
                self.resume_pending.set(false);
                self.busy.set(busy);
                // A Stop asked for a turn that has since ended is over too.
                if !busy {
                    self.stopping.set(false);
                }
                // The events that would settle a pending steer may be past this history: it
                // went through if the last turn holds it, and otherwise the queue goes on.
                if let Some(id) = self.steering.take() {
                    let turn = records
                        .iter()
                        .rposition(|record| {
                            matches!(record, chat_history::Record::Begin { steer: false, .. })
                        })
                        .unwrap_or(0);
                    let message = self
                        .queue
                        .borrow()
                        .iter()
                        .find(|entry| entry.id == id)
                        .map(|entry| entry.message.clone());
                    // The same text and images steered before do not count: only one more than
                    // the turn had when this was sent says this one went through.
                    let delivered = message.is_some_and(|message| {
                        records[turn..]
                            .iter()
                            .filter(|record| {
                                matches!(record, chat_history::Record::Begin { steer: true, prompt, images, .. }
                                    if *prompt == message.text && *images == message.images)
                            })
                            .count()
                            > self.steer_seen.get()
                    });
                    if delivered {
                        self.queue.borrow_mut().retain(|entry| entry.id != id);
                    } else {
                        self.unsettled_steer.set(Some(id));
                    }
                    self.refresh_queue();
                }
                self.transcript.replay_tail(
                    records,
                    prepared,
                    busy.then(|| elapsed.unwrap_or(0)),
                    skipped,
                    skipped_completed,
                    spent_totals(&skipped_spent),
                );
                // A request that waited before this window attached is answered now; one
                // answered before is answered again unless the history shows it resolved.
                self.allowed.borrow_mut().clear();
                self.allow_waiting();
                self.status.set_label(if self.waiting() > 0 {
                    "Waiting for input"
                } else if !busy && self.connecting.get() {
                    "Connecting…"
                } else {
                    "Working…"
                });
            }
            Event::Detached => {
                self.cancel_continue();
                self.ended.set(true);
                self.steering.set(None);
                self.ready.set(false);
                self.connecting.set(false);
                self.commands.borrow_mut().take();
                self.refresh_command_menu();
                // An elevated access mode is confirmed for one connection, which has ended.
                self.confirmed_access.borrow_mut().take();
                for prompt in self.queue.borrow_mut().iter_mut() {
                    prompt.settings.confirmed_access = false;
                }
                self.publish_activity();
                // The Agent Host ended the chat's execution; what waited for that goes on.
                if let Some(after) = self.after_end.borrow_mut().take() {
                    self.show_notice("");
                    after();
                }
                if self.resume_pending.replace(false) {
                    self.connect();
                } else {
                    self.refresh_controls();
                }
                return;
            }
            Event::Ready(catalog) => {
                // The agent is ready only once a fork has its own session, which an attachment
                // may have reported before this window saw it.
                let native_id = self.native_id.borrow().clone();
                match native_id {
                    Some(native_id) => self.settle_fork(&native_id),
                    None => drafts::forget_fork(self.history_id),
                }
                let settings = self
                    .startup_settings
                    .borrow_mut()
                    .take()
                    .unwrap_or_default();
                self.ready(catalog, &settings);
                // Messages carried over from the conversation this one replaced.
                self.send_next_queued();
            }
            Event::Session(native_id) => {
                self.settle_fork(&native_id);
                *self.native_id.borrow_mut() = Some(native_id);
            }
            Event::SettingsApplied(settings) => {
                self.last_message.borrow_mut().take();
                if !self.stopping.get() && self.waiting() == 0 {
                    self.status.set_label("Working…");
                }
                let mut applied = Vec::new();
                for value in [
                    &settings.model,
                    &settings.access,
                    &settings.effort,
                    &settings.speed,
                ]
                .into_iter()
                .flatten()
                {
                    applied.push(value.as_str());
                }
                if !applied.is_empty() {
                    self.status.set_tooltip_text(Some(&applied.join(" · ")));
                }
            }
            Event::Text {
                id,
                text,
                append,
                parent: Some(parent),
                ..
            } => {
                self.transcript.agent_text(&parent, id, text, append);
                return;
            }
            Event::Text {
                id,
                kind,
                text,
                append,
                parent: None,
            } => {
                self.transcript.text(id, kind, text, append);
                return;
            }
            Event::Work(work) | Event::Output(work) => self.transcript.apply_work(work),
            Event::Began { message } if !self.busy.get() => {
                self.busy.set(true);
                self.transcript.begin_own(message);
                self.status.set_label("Working…");
                self.refresh_controls();
                self.publish_activity();
            }
            Event::Began { .. } => {}
            Event::Prompt(prompt) => {
                self.transcript.prompt(prompt);
                self.allow_waiting();
                // One answered here never shows the chat as waiting for the user.
                if self.waiting() > 0 {
                    self.status.set_label("Waiting for input");
                }
            }
            Event::PromptResolved { id, label, answers } => {
                // An Agent Host from an earlier build confirms the answer without the note.
                let label = match self.allowed.borrow_mut().remove(&id) {
                    Some(chosen) if chosen == label => runtime::resolved_label(&label, true),
                    _ => label,
                };
                if self.transcript.resolve(&id, &label, &answers) {
                    self.status.set_label("Working…");
                }
            }
            Event::Steered { message } => {
                // A steer an attachment left unsettled can still go through; its entry goes.
                let unsettled = self.unsettled_steer.take();
                if let Some(id) = self.steering.take().or(unsettled) {
                    self.queue.borrow_mut().retain(|entry| entry.id != id);
                }
                self.transcript.steer(message);
                if let Some(next) = self.steer_next.take() {
                    self.send_now(next);
                }
                self.send_next_queued();
                self.refresh_queue();
            }
            Event::SteerRejected(error) => {
                self.steering.set(None);
                self.unsettled_steer.set(None);
                self.show_notice(&error);
                if let Some(next) = self.steer_next.take() {
                    self.send_now(next);
                }
                self.send_next_queued();
                self.refresh_queue();
            }
            Event::Finished { status, detail } => {
                self.finish_turn(&status, detail.as_deref());
                self.clear_turn();
                self.send_next_queued();
                self.refresh_queue();
            }
            Event::Rejected(error) => {
                self.queue_paused.set(true);
                self.restore_unconfirmed_draft();
                self.finish_turn("Not sent", Some(&error));
                self.show_notice(&error);
                self.clear_turn();
                self.refresh_queue();
            }
            Event::Notice(notice) => self.show_notice(&notice),
            // The answer did not reach the agent, so its request waits for the user again. An
            // answer to a request that no longer waits, such as one sent again as the chat
            // attached after the agent had taken the first, changes nothing.
            Event::RespondFailed { id, detail } => {
                self.allowed.borrow_mut().remove(&id);
                if self
                    .transcript
                    .waiting()
                    .iter()
                    .any(|(waiting, _)| *waiting == id)
                {
                    self.transcript.set_answerable(&id, true);
                    if self.waiting() > 0 && !self.stopping.get() {
                        self.status.set_label("Waiting for input");
                    }
                    self.show_notice(&detail);
                }
            }
            Event::StopFailed(notice) => {
                self.stopping.set(false);
                self.queue_paused.set(true);
                self.status.set_label(if self.waiting() > 0 {
                    "Waiting for input"
                } else {
                    "Working…"
                });
                self.show_notice(&notice);
                self.refresh_controls();
                self.refresh_queue();
            }
            Event::Usage { used, window } => self.context.set(used, window),
            Event::Limit {
                reached,
                used_percent,
                resets_at,
            } => {
                if let Some(notice) = limit_notice(reached, used_percent, resets_at) {
                    self.show_notice(&notice);
                }
                self.transcript.limit_reached(resets_at.filter(|_| reached));
            }
            Event::Spent {
                input,
                output,
                cost,
            } => self.transcript.spent(input, output, cost),
            // The Agent Host saves it with the turn's end for a later rewind.
            Event::Checkpoint(_) | Event::Started(_) => {}
            Event::FilesRewound { error } => {
                let Some((turn, plan)) = self.rewinding.borrow_mut().take() else {
                    return;
                };
                match error {
                    Some(error) => self.show_notice(&format!("Could not rewind files: {error}")),
                    None => self.finish_rewind(turn, plan),
                }
            }
            Event::Offline(error) => {
                self.steering.set(None);
                self.queue_paused.set(true);
                for prompt in self.queue.borrow_mut().iter_mut() {
                    prompt.settings.confirmed_access = false;
                }
                self.restore_unconfirmed_draft();
                if self.busy.get() {
                    self.finish_turn("Disconnected", Some(&error));
                }
                self.ready.set(false);
                self.connecting.set(false);
                self.commands.borrow_mut().take();
                self.confirmed_access.borrow_mut().take();
                self.set_catalog(Catalog::default(), &Settings::default());
                self.refresh_command_menu();
                self.show_notice(&error);
                // Whether the execution ended is unknown, so nothing that waits for it starts.
                if self.after_end.borrow_mut().take().is_some() {
                    self.show_notice(&format!(
                        "{error} The chat's session may still run, so it did not continue in a terminal."
                    ));
                }
                self.clear_turn();
                self.refresh_queue();
            }
        }
        self.publish_activity();
    }

    fn restore_unconfirmed_draft(self: &Rc<Self>) {
        let Some(message) = self.last_message.borrow_mut().take() else {
            return;
        };
        let mut edit = self.queue_edit.borrow_mut();
        let mut current = edit
            .as_ref()
            .map_or_else(|| self.composed(), |edit| edit.draft.clone());
        current.prepend(&message);
        if let Some(edit) = edit.as_mut() {
            edit.draft = current;
        } else {
            drop(edit);
            self.restore_composed(current);
        }
    }

    fn clear_turn(&self) {
        // A pending steer outlives its turn: Codex may still accept it. A message waiting
        // to steer after it goes first in the next turn instead.
        self.steer_next.set(None);
        self.turn_settings.borrow_mut().take();
        // An answer the Agent Host never confirmed ends with its turn.
        self.allowed.borrow_mut().clear();
        self.busy.set(false);
        self.stopping.set(false);
        self.last_message.borrow_mut().take();
        self.refresh_controls();
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[gtk::test]
    async fn reattachment_preserves_the_draft_and_orders_work_before_a_permission_request() {
        use std::time::Duration;
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        chat.ui.loading_history.set(false);
        chat.ui.ready.set(true);
        let (input, _requests) = async_channel::unbounded();
        let (send, events) = async_channel::unbounded();
        chat.ui.listen(input, events);
        chat.ui.set_draft("아직 보내지 않은 초안");
        let records = (0..40)
            .map(|i| chat_history::Record::Begin {
                prompt: format!("request {i}"),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            })
            .collect();
        send.try_send(Event::Attached {
            records,
            skipped: 5,
            skipped_completed: 5,
            skipped_spent: Default::default(),
            busy: true,
            elapsed: Some(2),
            native_id: None,
            settings: Settings::default(),
        })
        .unwrap();
        // Cross the event batch limit. The permission must refer to the restored turn.
        for i in 0..130 {
            let work = runtime::Work {
                id: "run".into(),
                title: format!("Command {i}"),
                running: true,
                ..Default::default()
            };
            send.try_send(if i == 0 {
                Event::Work(work)
            } else {
                Event::Output(work)
            })
            .unwrap();
        }
        send.try_send(Event::Prompt(runtime::Prompt {
            id: "wait".into(),
            title: "Allow?".into(),
            choices: vec!["Allow".into(), "Deny".into()],
            ..Default::default()
        }))
        .unwrap();
        glib::future_with_timeout(Duration::from_secs(5), async {
            while chat.control_state() != "waiting_input" {
                glib::timeout_future(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let transcript = &chat.ui.transcript;
        assert_eq!(transcript.turn_count(), 45);
        assert_eq!(transcript.prompt_of(44).unwrap().text, "request 39");
        assert_eq!(transcript.running_agents()[0].title, "Command 129");
        assert_eq!(transcript.waiting()[0].0, "wait");
        assert!(chat.ui.dock.waiting.is_visible());
        assert_eq!(chat.ui.draft(), "아직 보내지 않은 초안");
        assert_eq!(chat.queued(), 0);
    }

    #[gtk::test]
    fn chat_reports_working_input_and_finished_activity() {
        adw::init().unwrap();
        let pane = PaneId::new();
        let changed = Rc::new(Cell::new(0));
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.on_chat_activity_changed = Rc::new(RefCell::new({
            let changed = changed.clone();
            move |target| {
                assert_eq!(target, pane);
                changed.set(changed.get() + 1);
            }
        }));
        let surface = SurfaceId::new();
        let chat = ChatPane::new(pane, surface, "Codex", std::env::temp_dir(), &callbacks);
        let mut registry = crate::ui::workspace_view::PaneRegistry::default();
        registry.chats.insert(surface, chat.clone());
        crate::ui::update_hosted_surfaces(&registry);
        assert_eq!(
            crate::ui::agent_lifetime_tooltip(surface),
            crate::ui::HOSTED_CHAT_TOOLTIP
        );
        assert!(!crate::ui::tab_bound_agent_label(surface).is_visible());
        assert!(crate::ui::tab_bound_agent_label(SurfaceId::new()).is_visible());
        let (input, _requests) = async_channel::bounded(1);
        chat.ui.loading_history.set(false);
        chat.ui.ready.set(true);
        *chat.ui.commands.borrow_mut() = Some(input);
        assert!(chat.activity_presence().is_none());
        assert!(chat.ui.send_message(
            Message {
                text: "Work on this".into(),
                ..Message::default()
            },
            Settings::default()
        ));
        assert_eq!(
            chat.activity_presence().unwrap().activity,
            AgentActivity::Running
        );
        assert!(chat.ui.working.is_visible() && chat.ui.working.is_spinning());

        let buffer = chat.ui.composer.buffer();
        buffer.set_text("  ");
        assert_eq!(
            chat.ui.send.icon_name().as_deref(),
            Some("media-playback-stop-symbolic")
        );
        buffer.insert_at_cursor("한글");
        assert_eq!(chat.ui.send.label().as_deref(), Some("Send"));
        assert!(chat.ui.send.is_sensitive());
        buffer.set_text("");
        assert_eq!(
            chat.ui.send.icon_name().as_deref(),
            Some("media-playback-stop-symbolic")
        );
        assert!(chat.ui.working.is_spinning());
        assert_eq!(changed.get(), 1);

        chat.ui.handle(Event::Prompt(runtime::Prompt {
            id: "prompt".into(),
            title: "Approve?".into(),
            choices: vec!["Approve".into()],
            allow_marked: true,
            ..Default::default()
        }));
        assert_eq!(
            chat.activity_presence().unwrap().activity,
            AgentActivity::NeedsInput
        );
        assert!(!chat.ui.working.is_visible());
        chat.ui.handle(Event::Notice("Still waiting".into()));
        assert_eq!(changed.get(), 2);
        chat.ui.handle(Event::PromptResolved {
            id: "prompt".into(),
            label: "Approved".into(),
            answers: Vec::new(),
        });
        assert_eq!(
            chat.activity_presence().unwrap().activity,
            AgentActivity::Running
        );
        chat.ui.handle(Event::Finished {
            status: "Completed".into(),
            detail: None,
        });
        let idle = chat.activity_presence().unwrap();
        assert_eq!(idle.activity, AgentActivity::Idle);
        assert_eq!(idle.custom_status.as_deref(), Some("Ready"));
        assert!(!chat.ui.working.is_visible() && !chat.ui.working.is_spinning());
        assert_eq!(changed.get(), 4);
        chat.ui.handle(Event::Detached);
        assert!(chat.activity_presence().is_none());
    }

    /// The experimental option answers a checked agent's permission request with its
    /// allow-once choice, as a click would, so the chat never waits for the user. Anything else
    /// still waits, and so does a request whose answer did not reach the agent.
    #[gtk::test]
    fn the_experimental_option_allows_only_checked_agents_permission_requests() {
        fn texts(widget: &gtk::Widget, found: &mut Vec<String>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                found.push(label.text().to_string());
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                texts(&next, found);
                child = next.next_sibling();
            }
        }
        adw::init().unwrap();
        let options = Rc::new(RefCell::new(flowmux_config::options::Options::default()));
        let changed = Rc::new(Cell::new(0));
        let mut callbacks = PaneCallbacks::noop_for_test();
        callbacks.read_options = Rc::new({
            let options = options.clone();
            move || options.borrow().clone()
        });
        callbacks.on_chat_activity_changed = Rc::new(RefCell::new({
            let changed = changed.clone();
            move |_| changed.set(changed.get() + 1)
        }));
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Claude",
            std::env::temp_dir(),
            &callbacks,
        );
        let (input, requests) = async_channel::bounded(4);
        chat.ui.ready.set(true);
        *chat.ui.commands.borrow_mut() = Some(input);
        assert!(chat
            .ui
            .send_message(Message::default(), Settings::default()));
        requests.try_recv().unwrap();
        let prompt = |id: &str, allow_once| {
            Event::Prompt(runtime::Prompt {
                id: id.into(),
                title: "Allow Bash?".into(),
                choices: vec!["Allow".into(), "Deny".into()],
                allow_once,
                allow_marked: true,
                ..Default::default()
            })
        };
        let waits = |id: &str| {
            assert_eq!(
                chat.activity_presence().unwrap().activity,
                AgentActivity::NeedsInput
            );
            assert!(requests.try_recv().is_err(), "{id} was answered");
            chat.ui.handle(Event::PromptResolved {
                id: id.into(),
                label: "Deny".into(),
                answers: Vec::new(),
            });
        };
        chat.ui.handle(prompt("off", Some(0)));
        waits("off");
        {
            let mut options = options.borrow_mut();
            options.chat_auto_allow = true;
            options.chat_auto_allow_agents = vec!["Codex".into()];
        }
        chat.ui.handle(prompt("unchecked", Some(0)));
        waits("unchecked");
        options.borrow_mut().chat_auto_allow_agents = vec!["Claude".into()];
        // A question or a plan has no allow-once choice.
        chat.ui.handle(prompt("question", None));
        waits("question");

        let note = "Allow · Allowed automatically by an experimental option";
        let shows = |text: &str| {
            let mut shown = Vec::new();
            texts(chat.root.upcast_ref(), &mut shown);
            shown.iter().any(|shown| shown == text)
        };
        let allowed = |id: &str| {
            assert!(matches!(
                requests.try_recv(),
                Ok(Input::Respond { id: sent, selected: 0, automatic: true, .. }) if sent == id
            ));
            assert_eq!(
                chat.activity_presence().unwrap().activity,
                AgentActivity::Running
            );
            assert_eq!(chat.ui.status.label(), "Working…");
        };
        let confirm = |id: &str, label: &str| {
            chat.ui.handle(Event::PromptResolved {
                id: id.into(),
                label: label.into(),
                answers: Vec::new(),
            });
        };
        let ticks = changed.get();
        chat.ui.handle(prompt("permission", Some(0)));
        allowed("permission");
        assert_eq!(changed.get(), ticks, "the chat showed as waiting");
        // The request shows as allowed once the Agent Host confirms the answer.
        assert!(!shows(note));
        confirm("permission", note);
        assert!(shows(note));
        // An answer the Agent Host reports for a request that no longer waits changes nothing.
        chat.ui.show_notice("");
        chat.ui.handle(Event::RespondFailed {
            id: "permission".into(),
            detail: "The agent is no longer waiting for that answer.".into(),
        });
        assert!(!chat.ui.notice.is_visible());
        assert_eq!(chat.ui.status.label(), "Working…");

        // An answer that did not reach the agent leaves its request waiting for the user,
        // until the next time the option is applied.
        chat.ui.handle(prompt("refused", Some(0)));
        requests.try_recv().unwrap();
        // The card takes no click while the automatic answer is on its way...
        assert!(chat.ui.transcript.sole_permission().is_none());
        chat.ui.handle(Event::RespondFailed {
            id: "refused".into(),
            detail: "Agent is unavailable or busy".into(),
        });
        // ...and takes one again once that answer did not reach the agent.
        assert!(chat.ui.transcript.sole_permission().is_some());
        assert_eq!(
            chat.activity_presence().unwrap().activity,
            AgentActivity::NeedsInput
        );
        assert_eq!(chat.ui.status.label(), "Waiting for input");
        chat.options_changed();
        allowed("refused");
        confirm("refused", note);

        // A request that waited before the option was on is allowed once it is.
        options.borrow_mut().chat_auto_allow = false;
        chat.ui.handle(prompt("before", Some(0)));
        assert_eq!(
            chat.activity_presence().unwrap().activity,
            AgentActivity::NeedsInput
        );
        assert!(requests.try_recv().is_err());
        options.borrow_mut().chat_auto_allow = true;
        chat.options_changed();
        allowed("before");
        confirm("before", note);

        // An Agent Host from an earlier build leaves "Allow once" unmarked and confirms the
        // answer without the note.
        let earlier = runtime::Prompt {
            id: "earlier host".into(),
            title: "Allow Bash".into(),
            detail: "$ ls".into(),
            choices: vec!["Allow once".into(), "Deny".into()],
            ..Default::default()
        };
        chat.ui.handle(Event::Prompt(earlier.clone()));
        allowed("earlier host");
        confirm("earlier host", "Allow once");
        assert!(shows(
            "Allow once · Allowed automatically by an experimental option"
        ));

        // A request that waited before this window attached is allowed as it attaches.
        chat.ui.handle(Event::Attached {
            records: vec![
                chat_history::Record::Begin {
                    prompt: "Run it".into(),
                    images: Vec::new(),
                    steer: false,
                    at: None,
                    own: false,
                },
                chat_history::Record::Prompt(runtime::Prompt {
                    id: "attached".into(),
                    ..earlier.clone()
                }),
            ],
            skipped: 0,
            skipped_completed: 0,
            skipped_spent: Default::default(),
            busy: true,
            elapsed: Some(1),
            native_id: None,
            settings: Settings::default(),
        });
        allowed("attached");

        // An answer the Agent Host never confirmed ends with its turn, so a later request
        // with the same ID is answered too.
        chat.ui.handle(Event::Finished {
            status: "Stopped".into(),
            detail: None,
        });
        assert!(chat
            .ui
            .send_message(Message::default(), Settings::default()));
        requests.try_recv().unwrap();
        chat.ui.handle(Event::SettingsApplied(Settings::default()));
        chat.ui.handle(Event::Prompt(runtime::Prompt {
            id: "attached".into(),
            ..earlier
        }));
        allowed("attached");
        confirm("attached", note);

        // A chat tab without its agent leaves the request to the user, and says nothing of
        // an answer it did not try to send, even as the options change.
        chat.ui.show_notice("");
        chat.ui.commands.borrow_mut().take();
        chat.ui.handle(prompt("offline", Some(0)));
        chat.options_changed();
        assert!(!chat.ui.notice.is_visible());
        assert_eq!(chat.ui.status.label(), "Waiting for input");
        assert!(requests.try_recv().is_err());
    }

    /// A click in a chat whose focus is in another pane focuses the composer.
    #[gtk::test]
    fn a_click_in_the_chat_takes_focus_from_another_pane() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let other = gtk::Entry::new();
        let panes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        panes.append(&other);
        panes.append(&chat.root);
        let window = gtk::Window::new();
        window.set_child(Some(&panes));
        window.present();
        assert!(other.grab_focus());
        let click = chat
            .root
            .observe_controllers()
            .into_iter()
            .find_map(|controller| controller.ok()?.downcast::<gtk::GestureClick>().ok())
            .unwrap();
        click.emit_by_name::<()>("pressed", &[&1i32, &10f64, &10f64]);
        assert_eq!(
            GtkWindowExt::focus(&window),
            Some(chat.ui.composer.clone().upcast())
        );
        window.destroy();
    }

    /// The settings button names the agent's current model, effort and speed.
    #[gtk::test]
    fn settings_summary_shows_the_current_effort_and_speed() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let menu = |choices: &[(&str, &str)], current: &str| Menu {
            choices: choices
                .iter()
                .map(|(id, label)| runtime::Choice {
                    id: (*id).into(),
                    label: (*label).into(),
                    description: String::new(),
                })
                .collect(),
            current: Some(current.into()),
        };
        chat.ui.handle(Event::Ready(Catalog {
            models: menu(&[("gpt", "GPT")], "gpt"),
            model_efforts: [(
                "gpt".into(),
                menu(&[("low", "low"), ("xhigh", "xhigh")], "xhigh"),
            )]
            .into(),
            model_speeds: [(
                "gpt".into(),
                menu(&[("default", "Standard"), ("priority", "Fast")], "priority"),
            )]
            .into(),
            ..Catalog::default()
        }));
        assert_eq!(chat.ui.settings_summary.label(), "GPT · xhigh · Fast");
    }

    #[gtk::test]
    fn recall_uses_reopened_history_and_restores_draft_with_pasted_text() {
        adw::init().unwrap();
        use chat_history::Record;
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let begin = |text: &str, steer| Record::Begin {
            prompt: text.into(),
            images: Vec::new(),
            steer,
            at: None,
            own: false,
        };
        let finish = |status: &str| Record::Finished {
            verifications: Vec::new(),
            status: status.into(),
            detail: None,
            elapsed: 1,
            checkpoint: None,
            start: None,
            spent: None,
        };
        let ui = &chat.ui;
        ui.transcript.replay(
            vec![
                begin("Earlier prompt", false),
                begin("Latest prompt", true),
                finish("Completed"),
                begin("Rejected prompt", false),
                finish("Not sent"),
            ],
            None,
        );

        ui.set_draft("draft");
        let buffer = ui.composer.buffer();
        ui.insert_paste("\nfirst line\nsecond line");
        let original = ui.draft();
        assert!(
            !ui.recall_prompt(true),
            "typed draft must start at its first character"
        );
        buffer.place_cursor(&buffer.start_iter());
        assert!(ui.recall_prompt(true));
        assert_eq!(ui.draft(), "Latest prompt");
        assert!(ui.recall_prompt(true));
        assert_eq!(ui.draft(), "Earlier prompt");
        assert!(!ui.recall_prompt(true));
        buffer.place_cursor(&buffer.end_iter());
        assert!(ui.recall_prompt(false));
        assert_eq!(ui.draft(), "Latest prompt");
        assert!(ui.recall_prompt(false));
        assert_eq!(ui.draft(), original);
        assert_eq!(buffer.cursor_position(), 0);
        assert!(ui.pastes.root.is_visible());

        // Escape can dismiss the slash menu before the first Up.
        ui.catalog.borrow_mut().commands = vec![runtime::SlashCommand {
            name: "plan".into(),
            ..Default::default()
        }];
        ui.set_draft("/plan");
        assert!(ui.menu.is_open());
        *ui.menu_dismissed.borrow_mut() = Some(ui.draft());
        ui.menu.hide();
        buffer.place_cursor(&buffer.start_iter());
        assert!(ui.recall_prompt(true));
        buffer.place_cursor(&buffer.end_iter());
        assert!(ui.recall_prompt(false));
        assert_eq!(ui.draft(), "/plan");
        assert!(!ui.menu.is_open());
    }

    #[gtk::test]
    fn editing_a_queued_message_gives_back_the_draft_with_its_pasted_text_as_a_chip() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let ui = &chat.ui;
        let buffer = ui.composer.buffer();
        ui.set_draft("draft ");
        buffer.place_cursor(&buffer.end_iter());
        ui.insert_paste("one\ntwo");
        let original = ui.draft();
        ui.queue.borrow_mut().push_back(QueuedPrompt {
            id: 7,
            message: Message {
                text: "queued".into(),
                images: Vec::new(),
            },
            settings: Settings::default(),
            external: false,
        });
        ui.edit_queued(7);
        assert_eq!(ui.draft(), "queued");
        ui.finish_queue_edit(None);
        assert_eq!(ui.draft(), original);
        assert!(ui.pastes.root.is_visible());
        assert_eq!(
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
            "draft one"
        );
        // An unsent message goes back before the draft, which keeps its chip.
        let mut composed = ui.composed();
        composed.prepend(&Message {
            text: "unsent".into(),
            images: Vec::new(),
        });
        ui.restore_composed(composed);
        assert_eq!(ui.draft(), format!("unsent\n\n{original}"));
        assert!(ui.pastes.root.is_visible());
    }

    #[gtk::test]
    fn adjacent_pastes_keep_their_offsets_when_the_draft_is_edited_and_restored() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let ui = &chat.ui;
        let buffer = ui.composer.buffer();
        let visible = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        let first = "하나\n둘";
        let second = "\n셋\n넷";
        ui.set_draft("앞뒤");
        buffer.place_cursor(&buffer.iter_at_offset(1));
        ui.insert_paste(first);
        ui.insert_paste(second);
        let saved = ui.composed();
        assert_eq!(saved.text, "앞뒤");
        assert!(matches!(&saved.pastes[..], [(1, _), (1, _)]));
        ui.restore_composed(saved);
        assert_eq!(visible(), "앞하나셋뒤");
        assert_eq!(ui.draft(), format!("앞{first}{second}뒤"));

        let between = 1 + first.chars().count() as i32;
        buffer.place_cursor(&buffer.iter_at_offset(between));
        ui.insert_paste("🌱");
        let saved = ui.composed();
        assert_eq!(saved.text, "앞🌱뒤");
        assert!(matches!(&saved.pastes[..], [(1, _), (2, _)]));
        ui.restore_composed(saved);
        assert_eq!(visible(), "앞하나🌱셋뒤");

        // A selection ending inside the preview replaces the entire first paste.
        buffer.select_range(&buffer.iter_at_offset(1), &buffer.iter_at_offset(2));
        ui.insert_paste("새");
        let saved = ui.composed();
        assert_eq!(saved.text, "앞새🌱뒤");
        assert!(matches!(&saved.pastes[..], [(3, pastes::Content::Text(text))] if text == second));
        ui.restore_composed(saved);
        assert_eq!(ui.message().text, format!("앞새🌱{second}뒤"));

        ui.add_paste(
            &buffer.iter_at_offset(3),
            pastes::Content::Image("photo".into()),
        );
        let saved = ui.composed();
        assert!(matches!(
            &saved.pastes[..],
            [
                (3, pastes::Content::Image(_)),
                (3, pastes::Content::Text(_))
            ]
        ));
        ui.restore_composed(saved);
        assert_eq!(ui.message().images, ["photo"]);
        assert_eq!(ui.message().text, format!("앞새🌱{second}뒤"));
    }

    #[gtk::test]
    fn multiline_paste_stays_collapsed_and_sends_original_text_in_order() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let ui = &chat.ui;
        let buffer = ui.composer.buffer();
        let pasted = "첫 줄\n  second line\n";
        ui.set_draft("before after");
        buffer.place_cursor(&buffer.iter_at_offset(7));
        ui.insert_paste(pasted);
        assert!(ui.pastes.root.is_visible());
        assert_eq!(
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
            "before 첫 줄after"
        );
        assert_eq!(ui.draft(), format!("before {pasted}after"));
        let chip = ui.pastes.at_cursor(&buffer, false).unwrap();
        ui.remove_paste(&chip);
        assert_eq!(ui.draft(), "before after");
        assert!(!ui.pastes.root.is_visible());

        let second = "next\nblock";
        ui.insert_paste(second);
        buffer.place_cursor(&buffer.start_iter());
        ui.insert_paste(pasted);
        assert_eq!(ui.draft(), format!("{pasted}before {second}after"));
        buffer.delete(&mut buffer.start_iter(), &mut buffer.end_iter());
        assert!(ui.draft().is_empty());
        assert!(ui.pastes.is_empty());

        ui.set_draft("");
        ui.insert_paste(pasted);
        let (input, sent) = async_channel::bounded(1);
        ui.ready.set(true);
        *ui.commands.borrow_mut() = Some(input);
        ui.activate_send();
        assert!(
            matches!(sent.try_recv(), Ok(Input::Send { message, .. }) if message.text == pasted)
        );
        assert!(ui.draft().is_empty());
        assert!(!ui.pastes.root.is_visible());
    }

    /// GTK rests the caret in a paste's hidden text: at its preview's end, after clicking
    /// there or pressing Left, and at a hidden line's start, after End or Right.
    #[gtk::test]
    fn edits_at_hidden_paste_text_land_outside_the_paste() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let ui = &chat.ui;
        let buffer = ui.composer.buffer();
        let visible = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        let typed = |at: i32| {
            buffer.place_cursor(&buffer.iter_at_offset(at));
            buffer.begin_user_action();
            buffer.insert_interactive_at_cursor("x", true);
            buffer.end_user_action();
        };
        let first = "one\ntwo\nthree";
        let second = "next\nblock";
        for hidden in [3, 8] {
            ui.set_draft("");
            ui.insert_paste(first);
            buffer.place_cursor(&buffer.iter_at_offset(hidden));
            ui.insert_paste(second);
            typed(hidden);
            assert_eq!(visible(), "onexnext");
            assert_eq!(ui.draft(), format!("{first}x{second}"));
            buffer.place_cursor(&buffer.iter_at_offset(hidden));
            ui.insert_text("@notes.md");
            assert_eq!(ui.draft(), format!("{first}@notes.mdx{second}"));
        }

        // Hidden leading blank lines put the caret before the paste.
        ui.set_draft("");
        ui.insert_paste("\n  lead\nline");
        typed(3);
        assert_eq!(visible(), "xlead");
        assert_eq!(ui.draft(), "x\n  lead\nline");

        // Typing within the preview still unfolds the paste.
        typed(6);
        assert!(ui.pastes.is_empty());
        assert_eq!(ui.draft(), "x\n  lexad\nline");
    }

    /// "Send now" follows the agent: Codex steers a matching message into the running turn;
    /// one it cannot take, and any ACP agent's, goes first after the turn. None stops it.
    #[gtk::test]
    fn send_now_steers_or_goes_first_and_never_stops_the_turn() {
        adw::init().unwrap();
        let queued = |agent: &str, texts: &[&str], plan: bool| {
            let chat = ChatPane::new(
                PaneId::new(),
                SurfaceId::new(),
                agent,
                std::env::temp_dir(),
                &PaneCallbacks::noop_for_test(),
            );
            let (input, sent) = async_channel::unbounded();
            *chat.ui.commands.borrow_mut() = Some(input);
            chat.ui.ready.set(true);
            chat.ui.busy.set(true);
            *chat.ui.turn_settings.borrow_mut() = Some(Settings::default());
            for (id, text) in texts.iter().enumerate() {
                chat.ui.queue.borrow_mut().push_back(QueuedPrompt {
                    id: id as u64,
                    message: Message {
                        text: (*text).into(),
                        ..Message::default()
                    },
                    settings: Settings {
                        plan: plan && id == 1,
                        ..Settings::default()
                    },
                    external: false,
                });
            }
            (chat, sent)
        };
        let order = |chat: &ChatPane| -> Vec<u64> {
            chat.ui
                .queue
                .borrow()
                .iter()
                .map(|entry| entry.id)
                .collect()
        };

        let (codex, sent) = queued("Codex", &["first", "second"], true);
        codex.ui.send_now(0);
        assert!(matches!(sent.try_recv(), Ok(Input::Steer { message }) if message.text == "first"));
        // The second waits for the first steer's answer, then it is queued with Plan anyway.
        codex.ui.send_now(1);
        assert!(sent.try_recv().is_err());
        assert_eq!(order(&codex), [1, 0]);
        codex.ui.handle(Event::Steered {
            message: Message {
                text: "first".into(),
                ..Message::default()
            },
        });
        assert!(
            sent.try_recv().is_err(),
            "a Plan message steered or stopped the turn"
        );
        assert_eq!(order(&codex), [1]);
        assert!(!codex.ui.stopping.get());

        let (gemini, sent) = queued("Gemini", &["first", "second"], false);
        gemini.ui.send_now(1);
        assert!(
            sent.try_recv().is_err(),
            "an ACP agent's turn was steered or stopped"
        );
        assert_eq!(order(&gemini), [1, 0]);
        // When the turn ends the chosen message goes first.
        gemini.ui.handle(Event::Finished {
            status: "Completed".into(),
            detail: None,
        });
        assert!(
            matches!(sent.try_recv(), Ok(Input::Send { message, .. }) if message.text == "second")
        );
    }

    #[gtk::test]
    fn a_queued_clear_carries_the_later_clear_into_the_next_chat() {
        adw::init().unwrap();
        let callbacks = PaneCallbacks::noop_for_test();
        let carried = Rc::new(RefCell::new(Vec::new()));
        let captured = carried.clone();
        let callbacks = PaneCallbacks {
            on_chat_restart: Rc::new(RefCell::new(
                move |restart: super::super::pane_terminal::ChatRestart| {
                    *captured.borrow_mut() = restart
                        .carried
                        .queue
                        .into_iter()
                        .map(|(msg, _, _)| msg.text)
                        .collect();
                },
            )),
            ..callbacks
        };
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Gemini",
            std::env::temp_dir(),
            &callbacks,
        );
        let _input = chat.connect_for_test();
        chat.ui.ready.set(true);
        chat.ui.busy.set(true);
        for message in ["/clear", "first", "/clear", "second"] {
            chat.control_send(message.into()).unwrap();
        }
        chat.ui.busy.set(false);
        chat.ui.send_next_queued();
        assert_eq!(carried.borrow().as_slice(), ["first", "/clear", "second"]);
    }

    #[gtk::test]
    fn chat_minimum_width_stays_stable_with_a_running_turn_and_queue() {
        adw::init().unwrap();
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &PaneCallbacks::noop_for_test(),
        );
        let minimum = || chat.root.measure(gtk::Orientation::Horizontal, -1).0;
        let idle_width = minimum();
        chat.ui.ready.set(true);
        chat.ui.busy.set(true);
        chat.ui.set_catalog(
            Catalog {
                plan: true,
                ..Catalog::default()
            },
            &Settings::default(),
        );
        chat.ui.transcript.begin(Message {
            text: "Running prompt".into(),
            ..Message::default()
        });
        assert_eq!(minimum(), idle_width);

        chat.ui.submit_draft(
            Message {
                text: "Queued prompt".repeat(100),
                ..Message::default()
            },
            Settings::default(),
        );
        assert!(chat.ui.queue_panel.is_visible());
        assert_eq!(minimum(), idle_width);
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod terminal_tests {
    use super::*;

    /// The terminal opens only once the chat's execution has ended, and never when End could
    /// not be sent or the connection was lost.
    #[gtk::test]
    fn a_terminal_opens_only_once_the_chat_has_ended() {
        adw::init().unwrap();
        let opened = Rc::new(Cell::new(0));
        let mut callbacks = PaneCallbacks::noop_for_test();
        let counted = opened.clone();
        callbacks.on_chat_continue_in_terminal = Rc::new(RefCell::new(move |_, _, _, _| {
            counted.set(counted.get() + 1)
        }));
        let chat = ChatPane::new(
            PaneId::new(),
            SurfaceId::new(),
            "Codex",
            std::env::temp_dir(),
            &callbacks,
        );
        *chat.ui.native_id.borrow_mut() = Some("2f0c5c58-6f2e-4c8e-9a51-6f0f3b1d2a10".into());
        // Nothing to send End through: no terminal.
        chat.ui.continue_in_terminal();
        assert_eq!(opened.get(), 0);
        let (input, sent) = async_channel::unbounded();
        *chat.ui.commands.borrow_mut() = Some(input);
        chat.ui.continue_in_terminal();
        assert!(matches!(sent.try_recv(), Ok(Input::End)));
        assert_eq!(opened.get(), 0, "the terminal waited for the chat to end");
        chat.ui.handle(Event::Detached);
        assert_eq!(opened.get(), 1);
        // A lost connection leaves the execution's end unknown.
        let (input, _sent) = async_channel::unbounded();
        *chat.ui.commands.borrow_mut() = Some(input);
        chat.ui.continue_in_terminal();
        chat.ui
            .handle(Event::Offline("The Agent Host connection was lost.".into()));
        chat.ui.handle(Event::Detached);
        assert_eq!(opened.get(), 1);
    }
}

#[cfg(test)]
mod title_tests {
    use super::{chat_title, side_question, Message, Provider};

    #[test]
    fn a_handed_off_conversation_keeps_who_said_what() {
        use flowmux_state::chat_history::{Record, TextKind};
        let begin = |prompt: &str| Record::Begin {
            prompt: prompt.into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        };
        let said = |id: &str, text: &str, append: bool, parent: Option<&str>| Record::Text {
            id: id.into(),
            kind: TextKind::Answer,
            text: text.into(),
            append,
            parent: parent.map(Into::into),
        };
        let records = [
            begin("Find the bug"),
            said("a", "It is in ", false, None),
            said("a", "parse.rs.", true, None),
            said("s", "subagent words", false, Some("agent")),
            begin("Fix it"),
        ];
        let text = super::hand_off_text(&records, "Claude").unwrap();
        assert!(text.starts_with("Continue this conversation, which I had with Claude."));
        assert!(text.contains(
            "**You:** Find the bug\n\n**Claude:** It is in parse.rs.\n\n**You:** Fix it"
        ));
        assert!(!text.contains("subagent words"));
        assert!(super::hand_off_text(&[], "Claude").is_none());
    }

    #[test]
    fn a_side_question_keeps_its_words() {
        let message = |text: &str| Message {
            text: text.into(),
            ..Message::default()
        };
        assert_eq!(
            side_question(Some(Provider::Claude), &message("/side why does it panic?"))
                .map(|question| question.text),
            Some("why does it panic?".into())
        );
        assert_eq!(
            side_question(Some(Provider::Claude), &message("/btw  check the tests "))
                .map(|question| question.text),
            Some("check the tests".into())
        );
        for provider in [
            Provider::Gemini,
            Provider::OpenCode,
            Provider::Antigravity,
            Provider::Cline,
        ] {
            assert!(side_question(Some(provider), &message("/btw ask the agent")).is_none());
        }
        assert!(side_question(Some(Provider::Claude), &message("/side")).is_none());
        assert!(side_question(Some(Provider::Claude), &message("/compact")).is_none());
        assert!(side_question(Some(Provider::Claude), &message("side note")).is_none());
    }

    #[test]
    fn the_first_message_names_the_tab() {
        assert_eq!(
            chat_title("  Fix the login bug  ").as_deref(),
            Some("Fix the login bug")
        );
        assert_eq!(
            chat_title("\n\nRefactor   the parser\nwith care").as_deref(),
            Some("Refactor the parser")
        );
        let long = chat_title("Explain why the session restore drops the last pane after a crash");
        assert_eq!(
            long.as_deref(),
            Some("Explain why the session restore drops…")
        );
        // Words of several bytes each are counted as characters: an early space does not cut
        // the title short.
        let korean = chat_title(&format!("가나다라마바사 {}", "아자차카타파하".repeat(8))).unwrap();
        assert_eq!(korean.chars().count(), 40, "{korean}");
        assert_eq!(chat_title("/compact"), None);
        assert_eq!(chat_title("   "), None);
    }
}

#[cfg(test)]
mod peer_tests {
    use super::*;

    #[test]
    fn agents_sharing_a_name_are_numbered_for_mentions() {
        let agent = |name: &str| (SurfaceId::new(), name.to_owned(), format!("{name} · tab"));
        let names = |peers: &[ChatPeer]| -> Vec<String> {
            peers.iter().map(|peer| peer.name.clone()).collect()
        };
        let (first, second) = (agent("Codex"), agent("Codex"));
        let listed = name_peers(
            peers(vec![first.clone(), agent("Claude Code"), second.clone()]),
            &[],
        );
        assert_eq!(names(&listed), ["codex-1", "claude-code", "codex-2"]);
        // The second Codex keeps its name once the first closes, and a new one takes the free
        // number.
        let relisted = name_peers(peers(vec![second.clone()]), &listed);
        assert_eq!(names(&relisted), ["codex-2"]);
        let relisted = name_peers(peers(vec![second, agent("Codex")]), &relisted);
        assert_eq!(names(&relisted), ["codex-2", "codex-1"]);
        let chat = SurfaceId::new();
        let message = peer_message("Review the parser", "Claude", chat);
        assert!(message.starts_with("Review the parser\n\n— Sent from a Claude chat"));
        assert!(message.contains(&format!("flowmux chat send --surface {chat}")));
    }
}
