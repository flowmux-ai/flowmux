// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;

use crate::ui::chat_runtime::{pasted_image_path, Change, Message, Prompt, TextKind, Work};
use flowmux_state::chat_history::{Record, PLAN_ID};

mod agent_view;
mod find;
mod github;
mod highlight;
mod markdown;
mod media;
mod selection;
mod tex;
mod undo;
mod verification;
mod viewer;

type OpenFile = dyn Fn(&str, Option<u32>);
type OpenLink = dyn Fn(&str);
type Respond = dyn Fn(String, usize, Vec<String>) -> bool;
type StopAgent = dyn Fn(&str);
type Rewind = dyn Fn(usize);
type Retry = dyn Fn(Message);

const PAGE: usize = 24;
/// Marks a tool run holding a subagent, which stays visible when its turn folds.
const AGENT_GROUP: &str = "flowmux-chat-agents";
/// Rewind to here stays built but is not offered for now; Fork from here still is.
const OFFER_REWIND: bool = false;
const RAIL_LIMIT: usize = 30;
// Narrower conversations keep their width for messages; the outline still navigates.
const RAIL_MIN_WIDTH: i32 = 512;
const TEXT_LIMIT: usize = 192 * 1024;
const TRUNCATED: &str = "\n… (truncated)";

// All GTK windows share one input queue. Only pace intermediate renders, never
// delay the events themselves, the final flush, or a newly mapped tab.
thread_local! {
    static LAST_INPUT: Cell<Option<Instant>> = const { Cell::new(None) };
    static LAST_RENDER: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(super) fn note_input() {
    LAST_INPUT.set(Some(Instant::now()));
}

fn defer_render(
    input_age: Duration,
    render_age: Duration,
    pending: Duration,
    active: bool,
) -> bool {
    let limit = if active { 320 } else { 576 };
    (input_age < Duration::from_millis(160) && pending < Duration::from_millis(limit))
        || (input_age < Duration::from_millis(640)
            && render_age < Duration::from_millis(48)
            && pending < Duration::from_millis(limit + 160))
}

pub(super) struct Transcript {
    pub root: gtk::Box,
    pub outline: gtk::MenuButton,
    /// What a secondary click on the conversation offers for its pane, below Copy.
    pub pane_menu: gtk::gio::Menu,
    view: Rc<View>,
    find: Rc<find::Find>,
}

#[derive(Default)]
pub(super) struct Prepared(std::collections::VecDeque<Turn>);

struct View {
    root: gtk::Box,
    /// Relative media paths in answers resolve against the chat's working directory.
    base: std::path::PathBuf,
    history_id: flowmux_core::SurfaceId,
    completed: Cell<usize>,
    checks: RefCell<HashMap<usize, Rc<verification::Panel>>>,
    outline: gtk::MenuButton,
    history: gtk::Box,
    scroller: gtk::ScrolledWindow,
    older: gtk::Button,
    latest: gtk::Button,
    /// Lists the subagents that run, wherever their rows are; background ones outlive
    /// the turn that folded them away.
    agents: gtk::MenuButton,
    agents_list: gtk::Box,
    agents_click: crate::ui::click_refresh::ClickRefresh,
    rail: gtk::Box,
    rail_preview: gtk::Label,
    /// What a chat with no messages yet says about writing one.
    hint: gtk::Box,
    rail_fade: RefCell<Option<glib::SourceId>>,
    track: gtk::ScrolledWindow,
    turns: RefCell<Vec<Turn>>,
    turn_time: gtk::Label,
    first: Cell<usize>,
    follow: Cell<bool>,
    scrolling: Cell<bool>,
    jump_pending: Cell<bool>,
    jump_target: Cell<Option<usize>>,
    adjustment_scheduled: Cell<bool>,
    text_flush_scheduled: Cell<bool>,
    replaying: Cell<bool>,
    /// Turns before this index are replayed hidden, and draw their text only when shown.
    defer_below: Cell<usize>,
    rail_buttons: RefCell<Vec<(usize, gtk::Button)>>,
    open_file: RefCell<Rc<OpenFile>>,
    open_link: RefCell<Rc<OpenLink>>,
    /// Puts text into the message being written, such as a changed file's mention.
    add_text: RefCell<Rc<OpenLink>>,
    /// Opens the review of the chat folder's changes.
    review: RefCell<Rc<dyn Fn()>>,
    /// Turns of the conversation before the ones loaded, which stay in its saved history.
    skipped: Cell<usize>,
    /// What those turns read, wrote and cost.
    skipped_spent: Cell<Option<(u64, u64, Option<f64>)>>,
    /// Loads earlier turns from the saved history: all of them, or another page.
    load_earlier: RefCell<Rc<dyn Fn(bool)>>,
    respond: RefCell<Rc<Respond>>,
    stop_agent: RefCell<Rc<StopAgent>>,
    rewind: RefCell<Rc<Rewind>>,
    fork: RefCell<Rc<Rewind>>,
    retry: RefCell<Rc<Retry>>,
    /// Sends the continue message once the usage limit resets, at this Unix time.
    continue_at: RefCell<Rc<dyn Fn(i64)>>,
    /// When the usage limit resets, once the agent says it is reached.
    limit_reset: Cell<Option<i64>>,
    quote: selection::Quote,
    /// Whether the prompts offer Rewind to here now.
    rewindable: Cell<bool>,
    /// A running subagent's elapsed time counts up every second.
    agent_clock: Cell<bool>,
    agent_view: RefCell<Option<agent_view::AgentView>>,
}

struct Turn {
    root: gtk::Box,
    prompts: Vec<Message>,
    activity: gtk::ToggleButton,
    entries: gtk::Box,
    result: gtk::Box,
    /// Changed files and checks; a background agent can add to them after the turn ends.
    summary: gtk::Box,
    started: Instant,
    elapsed: Option<u64>,
    status: String,
    rewind: gtk::Button,
    fork: gtk::Button,
    /// Tokens the turn read and wrote, and what it cost, when the agent reports them.
    spent: Option<(u64, u64, Option<f64>)>,
    rows: HashMap<String, Row>,
    open: Cell<bool>,
    pending: HashMap<String, Waiting>,
    runs: Vec<Run>,
    open_run: Option<usize>,
    explicit_open: Cell<Option<bool>>,
    /// The agent began this turn itself; its prompt is the reason, not the user's words.
    own: bool,
    /// Replayed out of sight: its text is drawn once the turn is shown.
    deferred: bool,
}

/// A request that waits for an answer.
struct Waiting {
    card: gtk::Box,
    /// A permission request's choice that allows it once: its place and its label.
    allow: Option<(usize, String)>,
    /// What the request asks, and the command or input it asks about.
    title: String,
    detail: String,
    /// The card's choices, in order.
    choices: Vec<gtk::Button>,
    /// Everything on the card that answers the request.
    controls: Vec<gtk::Widget>,
}

/// The choice that allows a permission request once. A question or a plan has none.
fn allow_once(prompt: &Prompt) -> Option<(usize, String)> {
    if prompt.markdown || !prompt.questions.is_empty() {
        return None;
    }
    // A current Host marks the choice itself: a request it left unmarked, such as one whose
    // only allowing choice keeps allowing, is not guessed from its labels.
    if prompt.allow_marked && prompt.allow_once.is_none() {
        return None;
    }
    let index = prompt.allow_once.or_else(|| {
        // Older Hosts sent only display labels. Cline questions can supply their own
        // title and choices, but only its tool approvals have a detail. Codex's request for
        // more sandbox access lasts for the turn, so it is never allowed without asking.
        if prompt.detail.is_empty()
            || !(prompt.title.starts_with("Allow ") || prompt.title == "Agent permission request")
        {
            return None;
        }
        prompt.choices.iter().position(|choice| {
            ["Allow", "Allow once"]
                .iter()
                .any(|label| choice.trim().eq_ignore_ascii_case(label))
        })
    })?;
    Some((index, prompt.choices.get(index)?.clone()))
}

impl Turn {
    /// The prompts and the agent's text, lowercased for search.
    fn searched(&self) -> String {
        let mut text: Vec<&str> = self
            .prompts
            .iter()
            .map(|prompt| prompt.text.as_str())
            .collect();
        text.extend(self.rows.values().filter_map(|row| match row {
            Row::Text(row) => Some(row.text.as_str()),
            Row::Work(_) => None,
        }));
        text.join("\n").to_lowercase()
    }
}

pub(super) type PromptPosition = (usize, usize);

/// Consecutive tool calls; a second call moves both rows into one summary row.
#[derive(Default)]
struct Run {
    keys: Vec<String>,
    group: Option<gtk::Expander>,
}

enum Row {
    Text(TextRow),
    Work(WorkRow),
}

struct TextRow {
    root: gtk::Box,
    contents: gtk::Box,
    kind: TextKind,
    position: usize,
    text: String,
    blocks: markdown::Blocks,
    dirty: bool,
    live: bool,
}

struct WorkRow {
    root: gtk::Expander,
    detail: gtk::Label,
    work: Work,
    run: Option<usize>,
    /// Rows a subagent ran, shown inside this row above its detail.
    children: gtk::Box,
    nested: Vec<String>,
    /// Shown inside a subagent row, which already hides it when collapsed.
    inside: bool,
    /// When this row first ran, and how long it ran, for a subagent's elapsed time.
    started: Instant,
    ran: Cell<Duration>,
    /// Where this row came among the turn's rows, as `rows` keeps no order.
    order: u32,
    /// The parts a subagent row shows instead of raw detail.
    agent: Option<Box<AgentParts>>,
    /// Stops a command that runs on in the background after its turn.
    stop: gtk::Button,
}

struct AgentParts {
    activity: gtk::Label,
    report: gtk::Box,
    shown_report: RefCell<Option<String>>,
    facts: gtk::Label,
    actions: gtk::Box,
    stop: gtk::Button,
    /// What the agent said and the steps it ran, in order, for its full view.
    log: RefCell<Vec<LogEntry>>,
    prompt: gtk::Expander,
    prompt_text: gtk::Label,
    steps: gtk::Expander,
}

enum LogEntry {
    Step(String),
    Said { id: String, text: String },
}

pub(super) fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label
}

const FILE_LINK: &str = "flowmux-file:";

fn text_label(text: &str) -> gtk::Label {
    let label = label(text);
    label.set_selectable(true);
    crate::ui::popover_pos::keep_text_menu_clicks(&label);
    // Whether the press that activates a link held Ctrl, or Cmd on macOS.
    let system_browser = Rc::new(Cell::new(false));
    let press = gtk::GestureClick::new();
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    let held = system_browser.clone();
    press.connect_pressed(move |press, _, _, _| {
        held.set(
            press.current_event_state().intersects(
                gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::META_MASK,
            ),
        );
    });
    label.add_controller(press);
    // A link's tooltip says where it goes; a GitHub pull request or issue says what it is.
    label.set_has_tooltip(true);
    label.connect_query_tooltip(|label, _, _, _, tooltip| {
        let Some(uri) = label.current_uri() else {
            return false;
        };
        if !(uri.starts_with("https://") || uri.starts_with("http://")) {
            return false;
        }
        let text = match github::Reference::parse(&uri) {
            Some(reference) => {
                let weak = label.downgrade();
                github::describe(&reference, move |_| {
                    if let Some(label) = weak.upgrade() {
                        label.trigger_tooltip_query();
                    }
                })
                .unwrap_or_else(|| reference.short())
            }
            None => uri.to_string(),
        };
        tooltip.set_text(Some(&text));
        true
    });
    label.connect_activate_link(move |label, uri| {
        let system = system_browser.replace(false);
        if let Some(target) = uri.strip_prefix(FILE_LINK) {
            let file = linked_file(target);
            let _ = label.activate_action("chat.open-file", Some(&file.to_variant()));
            return glib::Propagation::Stop;
        }
        // A web link opens in Flowmux's browser; Ctrl+click, or Cmd+click on macOS, opens it
        // in the system browser. Outside the conversation, such as in an agent's full view,
        // the system browser opens it.
        let web = uri.starts_with("https://") || uri.starts_with("http://");
        if web
            && !system
            && label
                .activate_action("chat.open-link", Some(&uri.to_variant()))
                .is_ok()
        {
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    label
}

/// Splits the `#L12` or `:12:3` position agents append to file links into the path and its
/// line, counted from one.
fn file_line(target: &str) -> (&str, Option<u32>) {
    let (mut path, anchor) = target.split_once('#').unwrap_or((target, ""));
    let mut line = anchor
        .strip_prefix('L')
        .and_then(|anchor| anchor.split(['-', 'C']).next())
        .and_then(|line| line.parse().ok());
    // `path:line:column` keeps the line; a lone trailing number is the line.
    let mut numbers = Vec::new();
    for _ in 0..2 {
        if let Some((head, tail)) = path.rsplit_once(':') {
            if !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit()) {
                numbers.push(tail);
                path = head;
            }
        }
    }
    if let Some(found) = numbers.last().and_then(|number| number.parse().ok()) {
        line = line.or(Some(found));
    }
    (path, line.filter(|line| *line > 0))
}

fn escape_file_path(path: &str) -> glib::GString {
    glib::Uri::escape_string(path, Some("/"), true)
}

fn linked_file(target: &str) -> (String, Option<u32>) {
    let (path, line) = file_line(target);
    (unescape(path).unwrap_or_else(|| path.to_owned()), line)
}

/// The text a percent-escaped path stands for. `None` when an escape is malformed or names
/// bytes that are not text, such as `%FF`: GLib's string unescaping returns those bytes as a
/// string, and an action given that string crashes.
fn unescape(escaped: &str) -> Option<String> {
    let bytes = glib::Uri::unescape_bytes(escaped, None).ok()?;
    String::from_utf8(bytes.to_vec())
        .ok()
        .filter(|text| !text.contains('\0'))
}

/// The file a tool call names in its input, such as Read's or Edit's `file_path`, when it
/// exists.
fn tool_file(detail: &str, base: &std::path::Path) -> Option<String> {
    let input: serde_json::Value = serde_json::from_str(detail.lines().next()?).ok()?;
    let path = ["file_path", "notebook_path", "path"]
        .iter()
        .find_map(|key| input[*key].as_str())?;
    base.join(path).is_file().then(|| path.to_owned())
}

#[cfg(test)]
mod file_line_tests {
    use super::{file_line, linked_file, tool_file};

    #[test]
    fn a_step_names_the_file_it_reads() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.rs"), "").unwrap();
        let base = folder.path();
        assert_eq!(
            tool_file("{\"file_path\":\"a.rs\"}\nfn main", base).as_deref(),
            Some("a.rs")
        );
        let absolute = format!("{{\"file_path\":\"{}\"}}", base.join("a.rs").display());
        assert!(tool_file(&absolute, base).is_some());
        // A folder, a missing file, or a command names no file to open.
        assert_eq!(tool_file("{\"path\":\".\"}", base), None);
        assert_eq!(tool_file("{\"file_path\":\"b.rs\"}", base), None);
        assert_eq!(tool_file("{\"command\":\"ls\"}", base), None);
        assert_eq!(tool_file("ls -la", base), None);
    }

    #[test]
    fn encoded_delimiters_belong_to_the_filename() {
        assert_eq!(
            linked_file("notes%231.md#L2"),
            ("notes#1.md".into(), Some(2))
        );
        assert_eq!(linked_file("a%20b%23L3"), ("a b#L3".into(), None));
        assert_eq!(linked_file("a%2523%3A4"), ("a%23:4".into(), None));
    }

    #[test]
    fn escapes_that_are_not_text_stay_as_written() {
        assert_eq!(linked_file("a%FFb.md"), ("a%FFb.md".into(), None));
        assert_eq!(linked_file("%C7%D1.md:3"), ("%C7%D1.md".into(), Some(3)));
        assert_eq!(linked_file("a%00b.md"), ("a%00b.md".into(), None));
        assert_eq!(linked_file("100%.md"), ("100%.md".into(), None));
    }

    #[test]
    fn a_link_keeps_its_line() {
        assert_eq!(file_line("/a/b.rs:12:3"), ("/a/b.rs", Some(12)));
        assert_eq!(file_line("a.rs#L3"), ("a.rs", Some(3)));
        assert_eq!(file_line("a.rs#L3-L9"), ("a.rs", Some(3)));
        assert_eq!(file_line("a.rs#L3C2"), ("a.rs", Some(3)));
        assert_eq!(file_line("src/main.rs:7"), ("src/main.rs", Some(7)));
        assert_eq!(file_line("README.md"), ("README.md", None));
        assert_eq!(file_line("a.rs:0"), ("a.rs", None));
    }
}

const COPY_ICON: &str = "edit-copy-symbolic";

/// Names the hidden whole text of a folded message; its button follows it.
const FOLDED: &str = "flowmux-chat-folded-text";

fn copy_button(action: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(COPY_ICON);
    button.set_tooltip_text(Some(action));
    button.update_property(&[gtk::accessible::Property::Label(action)]);
    button.add_css_class("flat");
    button
}

fn bubble(text: &str, base: &std::path::Path) -> gtk::Grid {
    // Grids, not horizontal boxes, hold wrapped text: a box searches widths and reshapes it.
    let row = gtk::Grid::builder().column_spacing(4).build();
    row.set_halign(gtk::Align::End);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    let command = super::commands::parse(text).is_some();
    let folded = (!command).then(|| folded_text(text)).flatten();
    let bubble: gtk::Widget = if command {
        let label = text_label(text);
        label.set_max_width_chars(70);
        label.upcast()
    } else if let Some(preview) = folded {
        // A long message shows its start; the whole of it is a click away.
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&markdown::message(&preview, base));
        column.append(&body);
        // Find reads the whole message here, to open a folded one that holds its words.
        let whole = gtk::Label::new(Some(text));
        whole.set_widget_name(FOLDED);
        whole.set_visible(false);
        column.append(&whole);
        let more = gtk::Button::with_label("Show full message");
        more.add_css_class("flat");
        more.set_halign(gtk::Align::Start);
        let (full, base) = (text.to_owned(), base.to_owned());
        more.connect_clicked(move |button| {
            let open = button.label().as_deref() == Some("Show full message");
            clear(&body);
            body.append(&markdown::message(
                if open { &full } else { &preview },
                &base,
            ));
            button.set_label(if open {
                "Show less"
            } else {
                "Show full message"
            });
        });
        column.append(&more);
        column.upcast()
    } else {
        markdown::message(text, base).upcast()
    };
    bubble.set_css_classes(&["card", "flowmux-chat-prompt"]);
    bubble.set_widget_name("flowmux-chat-user");
    if command {
        bubble.add_css_class("flowmux-chat-command-bubble");
    }
    let copy = copy_button("Copy message");
    copy.add_css_class("flowmux-chat-copy-message");
    copy.set_valign(gtk::Align::Start);
    let original = text.to_owned();
    copy.connect_clicked(move |button| button.clipboard().set_text(&original));
    row.attach(&copy, 0, 0, 1, 1);
    // A clamp asks for its whole maximum width, which left a short message in a wide, mostly
    // empty bubble; only a message wider than the maximum gets one.
    const MAX_WIDTH: i32 = 560;
    if bubble.measure(gtk::Orientation::Horizontal, -1).1 > MAX_WIDTH {
        row.attach(
            &adw::Clamp::builder()
                .child(&bubble)
                .maximum_size(MAX_WIDTH)
                .tightening_threshold(MAX_WIDTH)
                .build(),
            1,
            0,
            1,
            1,
        );
    } else {
        row.attach(&bubble, 1, 0, 1, 1);
    }
    row
}

/// The start of a message too long to show whole, or `None` for a short one.
fn folded_text(text: &str) -> Option<String> {
    const LINES: usize = 12;
    const CHARS: usize = 1200;
    if text.lines().count() <= LINES && text.chars().count() <= CHARS {
        return None;
    }
    let start: String = text.lines().take(LINES).collect::<Vec<_>>().join("\n");
    Some(format!(
        "{}…",
        start.chars().take(CHARS).collect::<String>()
    ))
}

fn prompt_widget(message: &Message, base: &std::path::Path) -> gtk::Widget {
    if message.images.is_empty() {
        return bubble(&message.text, base).upcast();
    }
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    row.set_halign(gtk::Align::End);
    if !message.text.trim().is_empty() {
        row.append(&bubble(&message.text, base));
    }
    for id in &message.images {
        if let Some(path) = pasted_image_path(id) {
            row.append(&media::media(
                &path.to_string_lossy(),
                "Attached image",
                base,
            ));
        }
    }
    row.upcast()
}

/// When a message was sent: its time today, otherwise its date as well.
fn sent_label(at: chrono::DateTime<chrono::Local>, now: chrono::DateTime<chrono::Local>) -> String {
    if at.date_naive() == now.date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%b %-d, %H:%M").to_string()
    }
}

/// A cost in the form of $0.0042 or $1.25.
fn dollars(cost: f64) -> String {
    if cost < 0.01 {
        format!("${cost:.4}")
    } else {
        format!("${cost:.2}")
    }
}

/// A token count in the form of 850, 43k or 1.2M.
fn tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..10_000 => format!("{:.1}k", count as f64 / 1e3),
        10_000..1_000_000 => format!("{}k", count / 1_000),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

pub(super) fn prompt_text(message: &Message) -> &str {
    if message.text.trim().is_empty() && !message.images.is_empty() {
        "Image"
    } else {
        &message.text
    }
}

pub(super) fn attachment_thumbnail(id: &str) -> gtk::Picture {
    let picture = gtk::Picture::builder()
        .width_request(36)
        .height_request(36)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();
    if let Some(path) = pasted_image_path(id) {
        let weak = picture.downgrade();
        glib::spawn_future_local(async move {
            let pixels = media::Pixels::File(path);
            if let Ok(Ok(rgba)) =
                gtk::gio::spawn_blocking(move || media::decode_pixels(&pixels, (36, 36))).await
            {
                if let Some(picture) = weak.upgrade() {
                    picture.set_paintable(Some(&media::texture(rgba)));
                }
            }
        });
    }
    picture
}

/// A viewport whose rows keep their natural height once they outgrow it. The default gives each
/// its minimum, which for a code block or a detail that scrolls is two or three lines.
fn natural_rows(rows: &impl IsA<gtk::Widget>) -> gtk::Viewport {
    gtk::Viewport::builder()
        .child(rows)
        .vscroll_policy(gtk::ScrollablePolicy::Natural)
        .build()
}

/// An expander whose title ellipsizes instead of setting the transcript's minimum width.
fn expander(title: &str) -> gtk::Expander {
    let expander = gtk::Expander::new(None);
    let heading = gtk::Label::new(None);
    heading.set_xalign(0.0);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
    expander.set_label_widget(Some(&heading));
    set_title(&expander, title);
    expander
}

fn set_title(expander: &gtk::Expander, title: &str) {
    if let Some(heading) = expander.label_widget().and_downcast::<gtk::Label>() {
        heading.set_label(title);
        heading.set_tooltip_text(Some(title));
    }
}

impl Transcript {
    pub fn new(base: std::path::PathBuf, history_id: flowmux_core::SurfaceId) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_vexpand(true);
        let history = gtk::Box::new(gtk::Orientation::Vertical, 16);
        history.set_margin_start(24);
        history.set_margin_end(24);
        history.set_margin_top(12);
        history.set_margin_bottom(12);
        let older = gtk::Button::with_label("Show earlier messages");
        older.set_halign(gtk::Align::Center);
        older.set_visible(false);
        history.append(&older);
        // The conversation follows the pane's width, so every answer wraps inside
        // what is visible; only the composer is clamped.
        let scroller = gtk::ScrolledWindow::builder()
            .child(&natural_rows(&history))
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .overlay_scrolling(false)
            .build();
        let quote: selection::Quote = Rc::new(RefCell::new(Rc::new(|_: &str| {})));
        let pane_menu = gtk::gio::Menu::new();
        selection::attach(&scroller, &history, quote.clone(), &pane_menu);
        let latest = gtk::Button::from_icon_name("go-bottom-symbolic");
        latest.add_css_class("circular");
        latest.set_tooltip_text(Some("Jump to latest"));
        latest.update_property(&[gtk::accessible::Property::Label("Jump to latest")]);
        latest.set_halign(gtk::Align::End);
        latest.set_valign(gtk::Align::End);
        latest.set_margin_end(10);
        latest.set_margin_bottom(8);
        latest.set_visible(false);
        let agents_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        agents_list.set_margin_start(6);
        agents_list.set_margin_end(6);
        agents_list.set_margin_top(6);
        agents_list.set_margin_bottom(6);
        let agents_popover = gtk::Popover::new();
        agents_popover.set_child(Some(&agents_list));
        let agents = gtk::MenuButton::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .margin_start(10)
            .margin_bottom(8)
            .visible(false)
            .build();
        crate::ui::popover_pos::set_menu_popover(&agents, &agents_popover);
        agents.add_css_class("pill");
        agents.add_css_class("osd");
        agents.set_tooltip_text(Some("Show running subagents"));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&scroller));
        overlay.add_overlay(&latest);
        overlay.add_overlay(&agents);
        let rail_preview = label("");
        rail_preview.add_css_class("flowmux-chat-rail-preview");
        rail_preview.set_halign(gtk::Align::End);
        rail_preview.set_valign(gtk::Align::Start);
        rail_preview.set_margin_end(6);
        rail_preview.set_max_width_chars(48);
        rail_preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
        rail_preview.set_lines(6);
        rail_preview.set_can_target(false);
        rail_preview.set_visible(false);
        overlay.add_overlay(&rail_preview);
        let hint = gtk::Box::new(gtk::Orientation::Vertical, 6);
        hint.add_css_class("flowmux-chat-hint");
        hint.set_halign(gtk::Align::Center);
        hint.set_valign(gtk::Align::Center);
        hint.set_can_target(false);
        hint.set_visible(false);
        for (text, class) in [
            ("Ask about this folder, or say what to change.", "heading"),
            (
                "/ for commands  ·  @ for files and agents  ·  ↑ for earlier messages",
                "dim-label",
            ),
            ("Enter sends  ·  Shift+Enter starts a new line", "dim-label"),
        ] {
            let line = label(text);
            line.set_justify(gtk::Justification::Center);
            line.set_halign(gtk::Align::Center);
            line.add_css_class(class);
            hint.append(&line);
        }
        overlay.add_overlay(&hint);
        root.append(&overlay);

        let rail = gtk::Box::new(gtk::Orientation::Vertical, 0);
        rail.add_css_class("flowmux-chat-rail");
        rail.set_valign(gtk::Align::Center);
        let track = gtk::ScrolledWindow::builder()
            .child(&rail)
            .margin_end(5)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::External)
            .visible(false)
            .build();
        root.append(&track);

        let outline_search = gtk::SearchEntry::new();
        crate::ui::popover_pos::keep_text_menu_clicks(&outline_search);
        outline_search.set_placeholder_text(Some("Search the conversation"));
        outline_search
            .update_property(&[gtk::accessible::Property::Label("Search the conversation")]);
        let outline_list = gtk::ListBox::new();
        outline_list.set_selection_mode(gtk::SelectionMode::None);
        outline_list.update_property(&[gtk::accessible::Property::Label("Conversation outline")]);
        let outline_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        outline_box.append(&outline_search);
        outline_box.append(
            &gtk::ScrolledWindow::builder()
                .child(&outline_list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(360)
                .min_content_width(240)
                .build(),
        );
        let outline_popover = gtk::Popover::new();
        outline_popover.set_child(Some(&outline_box));
        let outline = gtk::MenuButton::builder()
            .icon_name("view-list-symbolic")
            .tooltip_text("Conversation outline")
            .visible(false)
            .build();
        crate::ui::popover_pos::set_menu_popover(&outline, &outline_popover);
        outline.add_css_class("flat");
        outline.update_property(&[gtk::accessible::Property::Label("Conversation outline")]);

        let turn_time = gtk::Label::new(None);
        turn_time.add_css_class("caption");
        turn_time.add_css_class("dim-label");
        turn_time.set_ellipsize(gtk::pango::EllipsizeMode::End);
        turn_time.set_visible(false);
        let view = Rc::new(View {
            root: root.clone(),
            base,
            history_id,
            completed: Cell::new(0),
            checks: RefCell::default(),
            outline: outline.clone(),
            history,
            scroller,
            older,
            latest,
            agents,
            agents_click: crate::ui::click_refresh::ClickRefresh::new(&agents_list),
            agents_list,
            rail,
            rail_preview,
            hint,
            rail_fade: RefCell::new(None),
            track,
            turns: RefCell::new(Vec::new()),
            turn_time,
            first: Cell::new(0),
            follow: Cell::new(true),
            scrolling: Cell::new(false),
            jump_pending: Cell::new(false),
            jump_target: Cell::new(None),
            adjustment_scheduled: Cell::new(false),
            text_flush_scheduled: Cell::new(false),
            replaying: Cell::new(false),
            defer_below: Cell::new(0),
            rail_buttons: RefCell::new(Vec::new()),
            open_file: RefCell::new(Rc::new(|_, _| {})),
            open_link: RefCell::new(Rc::new(|_| {})),
            add_text: RefCell::new(Rc::new(|_| {})),
            review: RefCell::new(Rc::new(|| {})),
            skipped: Cell::new(0),
            skipped_spent: Cell::new(None),
            load_earlier: RefCell::new(Rc::new(|_| {})),
            respond: RefCell::new(Rc::new(|_, _, _| false)),
            stop_agent: RefCell::new(Rc::new(|_| {})),
            rewind: RefCell::new(Rc::new(|_| {})),
            fork: RefCell::new(Rc::new(|_| {})),
            retry: RefCell::new(Rc::new(|_| {})),
            continue_at: RefCell::new(Rc::new(|_| {})),
            limit_reset: Cell::new(None),
            quote,
            rewindable: Cell::new(false),
            agent_clock: Cell::new(false),
            agent_view: RefCell::new(None),
        });
        let weak = Rc::downgrade(&view);
        view.scroller.vadjustment().connect_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.schedule_adjustment();
            }
        });
        // Text streamed while the tab was hidden draws once it shows.
        let weak = Rc::downgrade(&view);
        view.history.connect_map(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                // The tab may have been hidden again before the idle callback.
                if let Some(view) = weak.upgrade().filter(|view| view.history.is_mapped()) {
                    view.flush_live();
                }
            });
        });
        // The running agents' list is drawn fresh each time it opens.
        if let Some(popover) = view.agents.popover() {
            let weak = Rc::downgrade(&view);
            popover.connect_show(move |_| {
                if let Some(view) = weak.upgrade() {
                    while let Some(child) = view.agents_list.first_child() {
                        view.agents_list.remove(&child);
                    }
                    view.refresh_agents();
                }
            });
        }
        // File links in answers open through the chat's own file handler.
        let actions = gtk::gio::SimpleActionGroup::new();
        let open = gtk::gio::SimpleAction::new(
            "open-file",
            Some(&<(String, Option<u32>)>::static_variant_type()),
        );
        let weak = Rc::downgrade(&view);
        open.connect_activate(move |_, file| {
            if let (Some(view), Some((path, line))) = (
                weak.upgrade(),
                file.and_then(|p| p.get::<(String, Option<u32>)>()),
            ) {
                let open_file = view.open_file.borrow().clone();
                open_file(&path, line);
            }
        });
        actions.add_action(&open);
        let link = gtk::gio::SimpleAction::new("open-link", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&view);
        link.connect_activate(move |_, url| {
            if let (Some(view), Some(url)) =
                (weak.upgrade(), url.and_then(|url| url.get::<String>()))
            {
                let open_link = view.open_link.borrow().clone();
                open_link(&url);
            }
        });
        actions.add_action(&link);
        let add = gtk::gio::SimpleAction::new("add-text", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&view);
        add.connect_activate(move |_, text| {
            if let (Some(view), Some(text)) =
                (weak.upgrade(), text.and_then(|text| text.get::<String>()))
            {
                let add_text = view.add_text.borrow().clone();
                add_text(&text);
            }
        });
        actions.add_action(&add);
        let review = gtk::gio::SimpleAction::new("review", None);
        let weak = Rc::downgrade(&view);
        review.connect_activate(move |_, _| {
            if let Some(view) = weak.upgrade() {
                let review = view.review.borrow().clone();
                review();
            }
        });
        actions.add_action(&review);
        let stop = gtk::gio::SimpleAction::new("stop-agent", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&view);
        stop.connect_activate(move |_, id| {
            if let (Some(view), Some(id)) = (weak.upgrade(), id.and_then(|id| id.get::<String>())) {
                let stop_agent = view.stop_agent.borrow().clone();
                stop_agent(&id);
            }
        });
        actions.add_action(&stop);
        let open_agent = gtk::gio::SimpleAction::new("open-agent", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&view);
        open_agent.connect_activate(move |_, key| {
            if let (Some(view), Some(key)) =
                (weak.upgrade(), key.and_then(|key| key.get::<String>()))
            {
                agent_view::open(&view, &key);
            }
        });
        actions.add_action(&open_agent);
        view.root.insert_action_group("chat", Some(&actions));
        // Width changes reflow messages and decide whether the rail fits.
        let weak = Rc::downgrade(&view);
        view.scroller.hadjustment().connect_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.schedule_adjustment();
            }
        });
        let weak = Rc::downgrade(&view);
        let previous_value = Cell::new(view.scroller.vadjustment().value());
        view.scroller
            .vadjustment()
            .connect_value_changed(move |adjustment| {
                let value = adjustment.value();
                let toward_end = value > previous_value.replace(value);
                if let Some(view) = weak.upgrade() {
                    if !view.scrolling.get() && !view.jump_pending.get() {
                        view.jump_target.set(None);
                        let remaining = distance_to_end(adjustment);
                        // A small upward trackpad movement leaves follow mode too.
                        view.follow
                            .set(remaining < 0.5 || (toward_end && remaining < 8.0));
                        view.latest.set_visible(!view.follow.get());
                        if view.follow.get() {
                            view.mark_read();
                        }
                        view.wake_rail();
                    }
                    view.highlight_rail();
                }
            });
        // Each turn's prompts and replies, lowercased, so a search finds words in either.
        let searched: Rc<RefCell<Vec<String>>> = Rc::default();
        let filter = outline_search.downgrade();
        let texts = searched.clone();
        outline_list.set_filter_func(move |row| {
            let Some(filter) = filter.upgrade() else {
                return true;
            };
            let query = filter.text().to_lowercase();
            query.is_empty()
                || texts
                    .borrow()
                    .get(row.index() as usize)
                    .is_some_and(|text| text.contains(&query))
        });
        let list = outline_list.clone();
        outline_search.connect_search_changed(move |_| list.invalidate_filter());
        let list = outline_list.clone();
        outline_search.connect_activate(move |_| {
            // Enter can arrive before the delayed search-changed signal.
            list.invalidate_filter();
            let mut index = 0;
            while let Some(row) = list.row_at_index(index) {
                if row.is_child_visible() {
                    row.emit_activate();
                    break;
                }
                index += 1;
            }
        });
        let weak = Rc::downgrade(&view);
        let popover = outline_popover.downgrade();
        outline_list.connect_row_activated(move |_, row| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            if let Some(view) = weak.upgrade() {
                let index = row.index() as usize;
                let pending = view
                    .turns
                    .borrow()
                    .get(index)
                    .is_some_and(|turn| !turn.pending.is_empty());
                view.jump(index, pending);
            }
        });
        let weak = Rc::downgrade(&view);
        outline_popover.connect_show(move |_| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            outline_search.set_text("");
            outline_list.remove_all();
            *searched.borrow_mut() = view.turns.borrow().iter().map(Turn::searched).collect();
            for (index, turn) in view.turns.borrow().iter().enumerate() {
                let text = label(&format!(
                    "{}. {}",
                    view.skipped.get() + index + 1,
                    excerpt(prompt_text(&turn.prompts[0]), 160)
                ));
                text.set_wrap(false);
                text.set_ellipsize(gtk::pango::EllipsizeMode::End);
                text.set_max_width_chars(48);
                text.set_margin_top(4);
                text.set_margin_bottom(4);
                if !turn.pending.is_empty() {
                    text.add_css_class("warning");
                } else if turn.failed() {
                    text.add_css_class("error");
                }
                outline_list.append(&text);
            }
            outline_search.grab_focus();
        });
        let weak = Rc::downgrade(&view);
        view.latest.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.to_latest();
            }
        });
        let weak = Rc::downgrade(&view);
        view.older.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                let previous = view.first.get();
                if previous == 0 {
                    // The turns before the loaded ones come from the saved history.
                    let load_earlier = view.load_earlier.borrow().clone();
                    load_earlier(false);
                    return;
                }
                view.reveal(previous.saturating_sub(PAGE));
                view.jump(previous, false);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&view);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let buttons = view.rail_buttons.borrow();
            let index = buttons
                .iter()
                .position(|(_, button)| button.has_focus())
                .unwrap_or(0);
            let next = match key {
                gtk::gdk::Key::Up => index.saturating_sub(1),
                gtk::gdk::Key::Down => index + 1,
                gtk::gdk::Key::Home => 0,
                gtk::gdk::Key::End => buttons.len().saturating_sub(1),
                _ => return glib::Propagation::Proceed,
            };
            if let Some((_, button)) = buttons.get(next) {
                button.grab_focus();
            }
            glib::Propagation::Stop
        });
        view.rail.add_controller(keys);
        // The wheel over the rail steps the selected message instead of scrolling the rail.
        let wheel = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let weak = Rc::downgrade(&view);
        wheel.connect_scroll(move |_, _, dy| {
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let target = {
                let turns = view.turns.borrow();
                view.active_turn(&turns).and_then(|active| {
                    let next = if dy > 0.0 {
                        (active + 1).min(turns.len() - 1)
                    } else {
                        active.saturating_sub(1)
                    };
                    (next != active).then(|| (next, !turns[next].pending.is_empty()))
                })
            };
            if let Some((index, pending)) = target {
                view.jump(index, pending);
            }
            glib::Propagation::Stop
        });
        view.rail.add_controller(wheel);
        let find = find::Find::new(&view);
        overlay.add_overlay(&find.bar);
        Self {
            root,
            outline,
            pane_menu,
            view,
            find,
        }
    }

    pub fn turn_time(&self) -> &gtk::Label {
        &self.view.turn_time
    }

    pub fn set_open_file(&self, callback: impl Fn(&str, Option<u32>) + 'static) {
        *self.view.open_file.borrow_mut() = Rc::new(callback);
    }

    pub fn set_open_link(&self, callback: impl Fn(&str) + 'static) {
        *self.view.open_link.borrow_mut() = Rc::new(callback);
    }

    pub fn set_add_text(&self, callback: impl Fn(&str) + 'static) {
        *self.view.add_text.borrow_mut() = Rc::new(callback);
    }

    pub fn set_review(&self, callback: impl Fn() + 'static) {
        *self.view.review.borrow_mut() = Rc::new(callback);
    }

    pub fn set_respond(&self, callback: impl Fn(String, usize, Vec<String>) -> bool + 'static) {
        *self.view.respond.borrow_mut() = Rc::new(callback);
    }

    /// Receives the transcript's selected text when the user quotes it in a reply.
    pub fn set_quote(&self, callback: impl Fn(&str) + 'static) {
        *self.view.quote.borrow_mut() = Rc::new(callback);
    }

    pub fn set_continue_at(&self, callback: impl Fn(i64) + 'static) {
        *self.view.continue_at.borrow_mut() = Rc::new(callback);
    }

    /// The usage limit is reached until `at`, a Unix time; a turn it ends can continue then.
    pub fn limit_reached(&self, at: Option<i64>) {
        self.view.limit_reset.set(at);
    }

    pub fn set_retry(&self, callback: impl Fn(Message) + 'static) {
        *self.view.retry.borrow_mut() = Rc::new(callback);
    }

    pub fn set_fork(&self, callback: impl Fn(usize) + 'static) {
        *self.view.fork.borrow_mut() = Rc::new(callback);
    }

    /// The conversation's turns, the ones not loaded included.
    pub fn turn_count(&self) -> usize {
        self.view.skipped.get() + self.view.turns.borrow().len()
    }

    /// Turns before the loaded ones.
    pub fn skipped(&self) -> usize {
        self.view.skipped.get()
    }

    pub fn set_load_earlier(&self, callback: impl Fn(bool) + 'static) {
        *self.view.load_earlier.borrow_mut() = Rc::new(callback);
    }

    /// Rebuilds the transcript from the conversation's last turns; `skipped` turns before
    /// them, which read, wrote and cost `skipped_spent`, stay in the saved history.
    pub fn replay_tail(
        &self,
        records: Vec<Record>,
        prepared: Prepared,
        running: Option<u64>,
        skipped: usize,
        skipped_completed: usize,
        skipped_spent: Option<(u64, u64, Option<f64>)>,
    ) {
        self.view.skipped.set(skipped);
        self.view.completed.set(skipped_completed);
        self.view.skipped_spent.set(skipped_spent);
        self.rebuild(records, prepared, running);
        let loaded = skipped_completed..self.view.completed.get();
        self.view
            .checks
            .borrow_mut()
            .retain(|index, panel| loaded.contains(index) || panel.running());
        self.view
            .older
            .set_visible(self.view.first.get() > 0 || skipped > 0);
        // Matches point to widgets in the old transcript, including when history loaded
        // after the reader already typed a query.
        if self.find.has_query() {
            self.find.search();
        }
    }

    /// Shows a page of turns before the last `shown` loaded ones and goes to the first turn
    /// that was shown before, as after loading earlier turns.
    pub fn show_before_last(&self, shown: usize) {
        if self.find.has_query() {
            return;
        }
        let total = self.view.turns.borrow().len();
        let boundary = total.saturating_sub(shown);
        self.view.reveal(boundary.saturating_sub(PAGE));
        self.view.jump(boundary, false);
        self.view
            .older
            .set_visible(self.view.first.get() > 0 || self.view.skipped.get() > 0);
    }

    pub fn set_rewind(&self, callback: impl Fn(usize) + 'static) {
        *self.view.rewind.borrow_mut() = Rc::new(callback);
    }

    /// Shows or hides Fork from here on every prompt, and Rewind to here where it is offered.
    // ponytail: each prompt keeps its hidden Rewind button while OFFER_REWIND is off, so turning
    // it back on needs no other change; it is one small widget per prompt.
    pub fn set_rewindable(&self, rewindable: bool) {
        if self.view.rewindable.replace(rewindable) != rewindable {
            for turn in self.view.turns.borrow().iter() {
                turn.rewind.set_visible(rewindable && OFFER_REWIND);
                turn.fork.set_visible(rewindable);
            }
        }
    }

    pub fn set_stop_agent(&self, callback: impl Fn(&str) + 'static) {
        *self.view.stop_agent.borrow_mut() = Rc::new(callback);
    }

    /// Goes to the end of the conversation and follows it, as **Jump to latest** does.
    pub fn show_latest(&self) {
        self.view.to_latest();
    }

    pub fn begin(&self, prompt: Message) {
        self.begin_at(prompt, Some(chrono::Local::now()), false);
    }

    /// Starts a turn the agent began itself; `reason` says why, such as a background agent's
    /// report, and is no message of the user's.
    pub fn begin_own(&self, reason: Message) {
        self.begin_at(reason, Some(chrono::Local::now()), true);
    }

    /// Starts a turn for `prompt`, sent at `at` when that is known.
    fn begin_at(&self, prompt: Message, at: Option<chrono::DateTime<chrono::Local>>, own: bool) {
        let index = self.view.turns.borrow().len();
        let turn = Self::make_turn(&self.view, index, self.view.skipped.get(), prompt, at, own);
        self.append_turn(turn);
    }

    // Build the prompt widgets off the visible tree in short slices. The caller
    // rechecks its loading state before committing the entire replay in order.
    pub(super) fn prepare<'a>(
        &self,
        records: &'a [Record],
        skipped: usize,
    ) -> impl std::future::Future<Output = Prepared> + 'a {
        let weak = Rc::downgrade(&self.view);
        async move {
            let mut prepared = Prepared::default();
            let mut start = Instant::now();
            for record in records {
                let Record::Begin {
                    prompt,
                    images,
                    at,
                    own,
                    steer: false,
                } = record
                else {
                    continue;
                };
                if start.elapsed() >= Duration::from_millis(4) {
                    glib::timeout_future_with_priority(
                        glib::Priority::DEFAULT_IDLE,
                        Duration::ZERO,
                    )
                    .await;
                    start = Instant::now();
                }
                let Some(view) = weak.upgrade() else { break };
                let at = at
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|at| at.with_timezone(&chrono::Local));
                prepared.0.push_back(Self::make_turn(
                    &view,
                    prepared.0.len(),
                    skipped,
                    Message {
                        text: prompt.clone(),
                        images: images.clone(),
                    },
                    at,
                    *own,
                ));
            }
            prepared
        }
    }

    fn make_turn(
        view: &Rc<View>,
        index: usize,
        skipped: usize,
        prompt: Message,
        at: Option<chrono::DateTime<chrono::Local>>,
        own: bool,
    ) -> Turn {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 7);
        let weak = Rc::downgrade(view);
        root.connect_state_flags_changed(move |root, previous| {
            let flag = gtk::StateFlags::FOCUS_WITHIN;
            if previous.contains(flag) != root.state_flags().contains(flag) {
                if let Some(view) = weak.upgrade() {
                    view.highlight_rail();
                }
            }
        });
        let rewind = gtk::Button::from_icon_name("edit-undo-symbolic");
        rewind.set_tooltip_text(Some("Rewind to here"));
        rewind.update_property(&[gtk::accessible::Property::Label("Rewind to here")]);
        rewind.add_css_class("flat");
        rewind.set_valign(gtk::Align::Start);
        let callback = view.rewind.clone();
        // The callbacks count every turn of the conversation, the ones not loaded too.
        rewind.connect_clicked(move |_| (callback.borrow())(skipped + index));
        let fork = gtk::Button::from_icon_name("vcs-branch-symbolic");
        fork.set_tooltip_text(Some("Fork from here"));
        fork.update_property(&[gtk::accessible::Property::Label("Fork from here")]);
        fork.add_css_class("flat");
        fork.set_valign(gtk::Align::Start);
        let callback = view.fork.clone();
        fork.connect_clicked(move |_| (callback.borrow())(skipped + index));
        let line = gtk::Grid::new();
        line.set_halign(gtk::Align::End);
        let mut column = 0;
        let mut append = |widget: &gtk::Widget| {
            line.attach(widget, column, 0, 1, 1);
            column += 1;
        };
        if let Some(at) = at {
            let sent = gtk::Label::new(Some(&sent_label(at, chrono::Local::now())));
            sent.add_css_class("dim-label");
            sent.add_css_class("caption");
            sent.set_valign(gtk::Align::Start);
            sent.set_margin_top(10);
            sent.set_margin_end(4);
            sent.set_tooltip_text(Some(&at.format("%Y-%m-%d %H:%M:%S").to_string()));
            append(sent.upcast_ref());
        }
        if own {
            // The agent's own turn: a note, not something the user said.
            let note = label(&prompt.text);
            note.add_css_class("dim-label");
            note.add_css_class("caption");
            note.set_halign(gtk::Align::Start);
            line.set_halign(gtk::Align::Start);
            append(note.upcast_ref());
        } else {
            append(fork.upcast_ref());
            append(rewind.upcast_ref());
            append(&prompt_widget(&prompt, &view.base));
        }
        root.append(&line);
        let activity = gtk::ToggleButton::with_label("Working…");
        activity.set_active(true);
        activity.set_halign(gtk::Align::Start);
        activity.add_css_class("flat");
        activity.add_css_class("dim-label");
        activity.add_css_class("flowmux-chat-activity");
        activity.update_property(&[gtk::accessible::Property::Label("Show work in this turn")]);
        let entries = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.append(&entries);
        let result = gtk::Box::new(gtk::Orientation::Vertical, 5);
        let summary = gtk::Box::new(gtk::Orientation::Vertical, 5);
        result.append(&summary);
        root.append(&result);
        // Below the response, so a long answer does not scroll the turn's time out of view.
        root.append(&activity);
        let weak = Rc::downgrade(view);
        activity.connect_toggled(move |button| {
            if let Some(view) = weak.upgrade() {
                if let Ok(turns) = view.turns.try_borrow() {
                    if let Some(turn) = turns.get(index) {
                        turn.open.set(button.is_active());
                        turn.explicit_open.set(Some(button.is_active()));
                        turn.show_process();
                    }
                }
            }
        });
        Turn {
            root,
            prompts: vec![prompt],
            own,
            activity,
            entries,
            result,
            summary,
            started: Instant::now(),
            elapsed: None,
            status: "Working".into(),
            rewind,
            fork,
            spent: None,
            rows: HashMap::new(),
            open: Cell::new(true),
            pending: HashMap::new(),
            runs: Vec::new(),
            open_run: None,
            explicit_open: Cell::new(None),
            deferred: false,
        }
    }

    fn append_turn(&self, mut turn: Turn) {
        // A usage limit reached before belongs to the turns before; this one fails on its own.
        self.view.limit_reset.set(None);
        let mut turns = self.view.turns.borrow_mut();
        let index = turns.len();
        turn.deferred = index < self.view.defer_below.get();
        turn.rewind
            .set_visible(self.view.rewindable.get() && OFFER_REWIND);
        turn.fork.set_visible(self.view.rewindable.get());
        let root = turn.root.clone();
        turns.push(turn);
        self.view.history.append(&root);
        if self.view.follow.get() {
            let first = turns.len().saturating_sub(PAGE);
            let previous = self.view.first.get();
            if first > previous {
                self.view.first.set(first);
                for turn in &mut turns[previous..first] {
                    turn.root.set_visible(false);
                    turn.unload();
                }
                self.view.older.set_visible(true);
            }
        }
        if !self.view.replaying.get() {
            self.view.update_turn_time(turns.last());
        }
        drop(turns);
        self.view.build_rail();
        self.view.schedule_adjustment();
        self.view.mark_unread();
        if !self.view.replaying.get() {
            self.tick(index);
        }
    }

    /// Updates the running turn's time each second until it ends.
    fn tick(&self, index: usize) {
        let weak = Rc::downgrade(&self.view);
        let activity = self.view.turns.borrow()[index].activity.downgrade();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let turns = view.turns.borrow();
            if let Some(turn) = turns.last().filter(|turn| {
                turn.elapsed.is_none() && activity.upgrade().as_ref() == Some(&turn.activity)
            }) {
                turn.update_status();
                view.update_turn_time(Some(turn));
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    /// Rebuilds the transcript from saved records. `running` holds the seconds the last turn
    /// has run, when it is still running.
    #[cfg(test)]
    pub fn replay(&self, records: Vec<Record>, running: Option<u64>) {
        self.replay_tail(records, Prepared::default(), running, 0, 0, None);
    }

    fn rebuild(&self, records: Vec<Record>, mut prepared: Prepared, running: Option<u64>) {
        self.view.limit_reset.set(None);
        for turn in self.view.turns.borrow_mut().drain(..) {
            self.view.history.remove(&turn.root);
        }
        self.view.first.set(0);
        self.view.follow.set(true);
        self.view.jump_target.set(None);
        self.view.older.set_visible(false);
        self.view.replaying.set(true);
        // Only the last page shows at first; earlier turns draw their text when shown.
        let turns = records
            .iter()
            .filter(|record| matches!(record, Record::Begin { steer: false, .. }))
            .count();
        self.view.defer_below.set(turns.saturating_sub(PAGE));
        let mut active = false;
        for record in records {
            match record {
                Record::Begin {
                    prompt,
                    images,
                    steer: true,
                    ..
                } => self.steer(Message {
                    text: prompt,
                    images,
                }),
                Record::Begin {
                    prompt,
                    images,
                    at,
                    own,
                    ..
                } => {
                    if active {
                        self.finish("Interrupted", None, 0);
                    }
                    if let Some(turn) = prepared.0.pop_front() {
                        self.append_turn(turn);
                    } else {
                        let at = at
                            .and_then(chrono::DateTime::from_timestamp_millis)
                            .map(|at| at.with_timezone(&chrono::Local));
                        self.begin_at(
                            Message {
                                text: prompt,
                                images,
                            },
                            at,
                            own,
                        );
                    }
                    active = true;
                }
                // Like a background agent's rows, its words can follow the end of its turn.
                Record::Text {
                    id,
                    text,
                    append,
                    parent: Some(parent),
                    ..
                } => self.agent_text(&parent, id, text, append),
                Record::Text {
                    id,
                    kind,
                    text,
                    append,
                    parent: None,
                } if active => self.text(id, kind, text, append),
                // A background agent's rows follow the end of its turn.
                Record::Work(work) => self.work(work),
                Record::Prompt(prompt) if active => self.prompt(prompt),
                Record::Resolved { id, label, answers } if active => {
                    self.resolve(&id, &label, &answers);
                }
                Record::Finished {
                    status,
                    detail,
                    elapsed,
                    spent,
                    verifications,
                    ..
                } if active => {
                    if let Some(spent) = spent {
                        self.spent(spent.input, spent.output, spent.cost);
                    }
                    self.finish_with_checks(&status, detail.as_deref(), elapsed, verifications);
                    active = false;
                }
                _ => {}
            }
        }
        if active && running.is_none() {
            self.finish("Interrupted", None, 0);
        }
        self.view.replaying.set(false);
        self.view.defer_below.set(0);
        match running {
            Some(elapsed) if active => {
                let mut turns = self.view.turns.borrow_mut();
                let index = turns.len() - 1;
                let turn = &mut turns[index];
                turn.started = Instant::now()
                    .checked_sub(Duration::from_secs(elapsed))
                    .unwrap_or(turn.started);
                turn.update_status();
                drop(turns);
                self.tick(index);
            }
            _ => {}
        }
        self.view.update_turn_time(self.view.turns.borrow().last());
        self.view.refresh_agents();
        self.view.build_rail();
        self.view.schedule_adjustment();
    }

    /// The message that began the `index`th turn of the conversation.
    pub fn prompt_of(&self, index: usize) -> Option<Message> {
        let index = index.checked_sub(self.view.skipped.get())?;
        Some(self.view.turns.borrow().get(index)?.prompts[0].clone())
    }

    pub fn adjacent_prompt(
        &self,
        current: Option<PromptPosition>,
        older: bool,
    ) -> Option<(PromptPosition, Message)> {
        let turns = self.view.turns.borrow();
        let mut prompts = turns
            .iter()
            .enumerate()
            .filter(|(_, turn)| turn.status != "Not sent" && !turn.own)
            .flat_map(|(turn, row)| {
                row.prompts
                    .iter()
                    .enumerate()
                    .map(move |(entry, message)| ((turn, entry), message))
            });
        let next = if older {
            prompts
                .rev()
                .find(|(at, _)| current.is_none_or(|current| *at < current))
        } else {
            let current = current?;
            prompts.find(|(at, _)| *at > current)
        }?;
        Some((next.0, next.1.clone()))
    }

    pub fn text(&self, id: String, kind: TextKind, text: String, append: bool) {
        if text.is_empty() {
            return;
        }
        self.view.mark_unread();
        let mut turns = self.view.turns.borrow_mut();
        let Some(turn) = turns.last_mut() else {
            return;
        };
        let mut key = format!("text:{id}");
        // Agent Hosts before 9b7820db, and the history they saved, repeat Claude's streamed
        // text under another block index of the same message; the same words are one row.
        if let Some((message, _)) = id.rsplit_once(':').filter(|_| !append) {
            let prefix = format!("text:{message}:");
            if let Some(same) = turn.rows.iter().find_map(|(other, row)| match row {
                Row::Text(row)
                    if message.starts_with("msg_")
                        && other.starts_with(&prefix)
                        && row.kind == kind
                        && row
                            .text
                            .strip_suffix(TRUNCATED)
                            .map_or(row.text == text, |kept| text.starts_with(kept)) =>
                {
                    Some(other.clone())
                }
                _ => None,
            }) {
                key = same;
            }
        }
        let position = turn.rows.len();
        let row = turn.rows.entry(key).or_insert_with(|| {
            turn.open_run = None;
            let contents = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let mut root = contents.clone().upcast::<gtk::Widget>();
            if kind == TextKind::Reasoning {
                let expander = expander("Reasoning summary");
                expander.set_child(Some(&contents));
                expander.add_css_class("dim-label");
                root = expander.upcast();
            }
            let box_ = gtk::Box::new(gtk::Orientation::Vertical, 0);
            box_.append(&root);
            box_.set_visible(kind == TextKind::Answer || turn.open.get());
            turn.entries.append(&box_);
            Row::Text(TextRow {
                root: box_,
                contents,
                kind,
                position,
                text: String::new(),
                blocks: markdown::Blocks::default(),
                dirty: false,
                live: true,
            })
        });
        if let Row::Text(row) = row {
            if !append {
                row.text.clear();
            }
            if row.text.len() < TEXT_LIMIT {
                let len = text.floor_char_boundary(TEXT_LIMIT - row.text.len());
                row.text.push_str(&text[..len]);
                if len < text.len() {
                    row.text.push_str(TRUNCATED);
                }
                row.dirty = true;
            }
            row.live = append;
        }
    }

    /// Shows a message that joined the running turn.
    /// How many messages like `message` were already steered into the running turn.
    pub fn steers_like(&self, message: &Message) -> usize {
        self.view.turns.borrow().last().map_or(0, |turn| {
            turn.prompts
                .iter()
                .skip(1)
                .filter(|steered| *steered == message)
                .count()
        })
    }

    pub fn steer(&self, message: Message) {
        let mut turns = self.view.turns.borrow_mut();
        let Some(turn) = turns.last_mut() else {
            return;
        };
        turn.flush(false, &self.view.base);
        turn.open_run = None;
        turn.entries
            .append(&prompt_widget(&message, &self.view.base));
        turn.prompts.push(message);
        drop(turns);
        self.view.schedule_adjustment();
    }

    pub fn flush_text(&self) {
        if self.view.text_flush_scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.view);
        let find = Rc::downgrade(&self.find);
        let scheduled = Instant::now();
        glib::timeout_add_local(Duration::from_millis(32), move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // A chat in a hidden tab keeps its text for when the tab shows again.
            let root = view.history.root();
            if root.is_some() && !view.history.is_mapped() {
                view.text_flush_scheduled.set(false);
                return glib::ControlFlow::Break;
            }
            if let Some(input) = LAST_INPUT
                .get()
                .filter(|at| at.elapsed() < Duration::from_millis(640))
            {
                let large = view.turns.borrow().last().is_some_and(|turn| {
                    turn.rows.values().any(|row| {
                        matches!(row, Row::Text(text) if text.dirty && text.text.len() >= 4096)
                    })
                });
                if large {
                    let active = root
                        .and_downcast::<gtk::Window>()
                        .is_some_and(|window| window.is_active());
                    let age = LAST_RENDER.get().map_or(Duration::MAX, |at| at.elapsed());
                    if defer_render(input.elapsed(), age, scheduled.elapsed(), active) {
                        return glib::ControlFlow::Continue;
                    }
                    LAST_RENDER.set(Some(Instant::now()));
                }
            }
            view.text_flush_scheduled.set(false);
            view.flush_live();
            if let Some(find) = find.upgrade() {
                find.refresh_later();
            }
            glib::ControlFlow::Break
        });
    }

    /// The background agents and commands still running, as last shown, which a rebuild from
    /// the saved history would end. Called with no turn running, so whatever runs is in the
    /// background.
    pub fn running_agents(&self) -> Vec<Work> {
        self.view
            .turns
            .borrow()
            .iter()
            .flat_map(|turn| turn.rows.values())
            .filter_map(|row| match row {
                Row::Work(row)
                    if row.work.running
                        && (row.work.parent.is_none()
                            || row.work.agent.as_ref().is_some_and(|agent| agent.stoppable)) =>
                {
                    Some(row.work.clone())
                }
                _ => None,
            })
            .collect()
    }

    pub fn work(&self, work: Work) {
        self.apply_work(work);
        self.refresh_agents();
    }

    pub(super) fn refresh_agents(&self) {
        self.view.refresh_agents();
    }

    pub(super) fn apply_work(&self, work: Work) {
        let summarized = !work.changes.is_empty() || work.check.is_some();
        let mut turns = self.view.turns.borrow_mut();
        let key = format!("work:{}", work.id);
        // A background agent reports into the turn that started it, which may have ended.
        // The plan's row is the turn's own: every turn's plan shares its ID.
        let owner = work.parent.as_ref().map(|id| format!("work:{id}"));
        let index = turns
            .iter()
            .rposition(|turn| {
                work.id != PLAN_ID
                    && (turn.rows.contains_key(&key)
                        || owner
                            .as_ref()
                            .is_some_and(|owner| turn.rows.contains_key(owner)))
            })
            .or(turns.len().checked_sub(1));
        let Some(turn) = index.map(|index| &mut turns[index]) else {
            return;
        };
        // A subagent's row is missing when its call came from an older chat; then the
        // child stands alone.
        let parent = work
            .parent
            .as_ref()
            .map(|id| format!("work:{id}"))
            .filter(|parent| matches!(turn.rows.get(parent), Some(Row::Work(_))));
        if !turn.rows.contains_key(&key) {
            let root = expander("");
            let detail = text_label("");
            detail.add_css_class("monospace");
            detail.set_margin_start(12);
            let scroller = gtk::ScrolledWindow::builder()
                .child(&detail)
                .max_content_height(180)
                .propagate_natural_height(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            let children = gtk::Box::new(gtk::Orientation::Vertical, 4);
            children.set_margin_start(12);
            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
            let agent = work
                .agent
                .as_ref()
                .map(|_| Box::new(agent_parts(&work.id, &children)));
            if let Some(parts) = &agent {
                // Show the agent's activity and reply while keeping its prompt and steps folded.
                root.set_expanded(true);
                body.set_margin_start(12);
                for part in [
                    parts.activity.upcast_ref::<gtk::Widget>(),
                    parts.report.upcast_ref(),
                    parts.facts.upcast_ref(),
                    parts.actions.upcast_ref(),
                    parts.prompt.upcast_ref(),
                    parts.steps.upcast_ref(),
                ] {
                    body.append(part);
                }
            }
            let stop = gtk::Button::with_label("Stop");
            stop.set_halign(gtk::Align::Start);
            stop.set_tooltip_text(Some("Stop this background command"));
            stop.set_action_name(Some("chat.stop-agent"));
            stop.set_action_target_value(Some(&work.id.to_variant()));
            stop.set_visible(false);
            stop.connect_clicked(|button| {
                button.set_sensitive(false);
                button.set_label("Stopping…");
            });
            if agent.is_none() {
                // The file a step reads or edits opens from its row.
                if let Some(path) = tool_file(&work.detail, &self.view.base) {
                    let name = gtk::Label::new(Some(&path));
                    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                    name.set_xalign(0.0);
                    let open = gtk::Button::builder()
                        .child(&name)
                        .tooltip_text(format!("Open {path}"))
                        .halign(gtk::Align::Start)
                        .build();
                    open.add_css_class("flat");
                    open.set_action_name(Some("chat.open-file"));
                    open.set_action_target_value(Some(&(path, None::<u32>).to_variant()));
                    body.append(&open);
                }
                body.append(&stop);
                body.append(&children);
                body.append(&scroller);
            }
            root.set_child(Some(&body));
            let run = if let Some(Some(Row::Work(row))) =
                parent.as_ref().map(|parent| turn.rows.get_mut(parent))
            {
                row.children.append(&root);
                row.nested.push(key.clone());
                if let Some(parts) = &row.agent {
                    parts.log.borrow_mut().push(LogEntry::Step(key.clone()));
                }
                None
            // The plan updates in place, so it stays outside tool runs.
            } else if work.id == PLAN_ID {
                turn.open_run = None;
                turn.entries.append(&root);
                None
            } else {
                let index = turn.attach(&key, &root);
                // Subagents stay in view when the turn folds its other steps away.
                if let (true, Some(group)) = (work.agent.is_some(), &turn.runs[index].group) {
                    if !group.has_css_class(AGENT_GROUP) {
                        group.add_css_class(AGENT_GROUP);
                        group.set_visible(true);
                        group.set_expanded(true);
                    }
                }
                Some(index)
            };
            let order = turn.rows.len() as u32;
            turn.rows.insert(
                key.clone(),
                Row::Work(WorkRow {
                    root,
                    detail,
                    work: work.clone(),
                    run,
                    children,
                    nested: Vec::new(),
                    inside: parent.is_some(),
                    started: Instant::now(),
                    ran: Cell::new(Duration::ZERO),
                    order,
                    agent,
                    stop,
                }),
            );
        }
        let open = turn.open.get();
        let Some(Row::Work(row)) = turn.rows.get_mut(&key) else {
            return;
        };
        row.work = work;
        let run = row.run;
        let group = run.and_then(|index| turn.runs[index].group.clone());
        row.update(open, group.as_ref());
        // A command still running after its turn ended runs in the background; it stays in
        // sight, with Stop, although the turn's other steps fold away.
        let background = row.agent.is_none() && row.work.running && turn.elapsed.is_some();
        if background {
            row.root.set_visible(true);
            if let Some(group) = &group {
                group.set_visible(true);
            }
        } else {
            row.stop.set_sensitive(true);
            row.stop.set_label("Stop");
        }
        row.stop.set_visible(background);
        let clock = row.agent.is_some() && row.work.running;
        if let Some(parts) = &row.agent {
            parts.update(&row.work, &self.view.base);
        }
        if let (Some(index), Some(group)) = (run, group) {
            set_title(&group, &turn.run_title(index));
        }
        let touched_keys = [Some(key), parent];
        for key in touched_keys.iter().flatten() {
            if let Some(Row::Work(row)) = turn.rows.get(key) {
                turn.refresh_title(row);
            }
        }
        if turn.elapsed.is_some() && summarized {
            turn.summarize(&self.view.open_file.borrow(), &self.view.base);
        }
        drop(turns);
        let touched: Vec<_> = touched_keys.iter().flatten().map(String::as_str).collect();
        agent_view::changed(&self.view, &touched);
        if clock {
            self.view.start_agent_clock();
        }
    }

    /// Text a subagent said, kept for its full view; its row shows only the latest line.
    pub fn agent_text(&self, parent: &str, id: String, text: String, append: bool) {
        let key = format!("work:{parent}");
        {
            let turns = self.view.turns.borrow();
            let Some(parts) = turns
                .iter()
                .rev()
                .find_map(|turn| match turn.rows.get(&key) {
                    Some(Row::Work(row)) => row.agent.as_ref(),
                    _ => None,
                })
            else {
                return;
            };
            let mut log = parts.log.borrow_mut();
            let known = log.iter_mut().find_map(|entry| match entry {
                LogEntry::Said { id: known, text } if *known == id => Some(text),
                _ => None,
            });
            match known {
                Some(said) if append => said.push_str(&text),
                Some(said) => *said = text,
                None => log.push(LogEntry::Said { id, text }),
            }
        }
        agent_view::changed(&self.view, &[&key]);
    }

    pub fn prompt(&self, prompt: Prompt) {
        let mut turns = self.view.turns.borrow_mut();
        let Some(turn) = turns.last_mut() else {
            return;
        };
        turn.open_run = None;
        let allow = allow_once(&prompt);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("card");
        card.set_widget_name("flowmux-chat-approval");
        let heading = text_label(&prompt.title);
        heading.add_css_class("heading");
        card.append(&heading);
        if !prompt.detail.is_empty() {
            // A plan reads as Markdown; a command or input keeps its exact text.
            let detail: gtk::Widget = if prompt.markdown {
                markdown::message(&prompt.detail, &self.view.base).upcast()
            } else {
                let detail = text_label(&prompt.detail);
                detail.add_css_class("monospace");
                detail.upcast()
            };
            let scroller = gtk::ScrolledWindow::builder()
                .child(&natural_rows(&detail))
                .max_content_height(180)
                .propagate_natural_height(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            card.append(&scroller);
        }
        let mut inputs = Vec::new();
        // Everything that answers the request; none of it changes once an answer is sent.
        let mut controls: Vec<gtk::Widget> = Vec::new();
        for question in prompt.questions {
            card.append(&markdown::message(&question.title, &self.view.base));
            let input = gtk::Entry::new();
            crate::ui::popover_pos::keep_text_menu_clicks(&input);
            input.set_placeholder_text(Some("Your answer"));
            // A secret is typed hidden.
            input.set_visibility(!question.secret);
            // Choosing options fills in the answer, which can still be typed over.
            let mut group: Option<gtk::CheckButton> = None;
            // Each option's handler reads all of them, so they are held weakly: a handler holding
            // its own option strongly would keep the card alive after the transcript drops it.
            let toggles: Rc<RefCell<Vec<(glib::WeakRef<gtk::CheckButton>, String)>>> =
                Rc::default();
            for (index, option) in question.options.iter().enumerate() {
                let toggle = gtk::CheckButton::with_label(option);
                if !question.multiple {
                    toggle.set_group(group.as_ref());
                    group.get_or_insert_with(|| toggle.clone());
                }
                let row = gtk::Box::new(gtk::Orientation::Vertical, 0);
                row.append(&toggle);
                if let Some(description) = question
                    .descriptions
                    .get(index)
                    .filter(|text| !text.is_empty())
                {
                    let note = label(description);
                    note.add_css_class("dim-label");
                    note.add_css_class("caption");
                    note.set_margin_start(28);
                    row.append(&note);
                }
                card.append(&row);
                controls.push(toggle.clone().upcast());
                toggles
                    .borrow_mut()
                    .push((toggle.downgrade(), option.clone()));
                let (entry, toggles) = (input.downgrade(), toggles.clone());
                toggle.connect_toggled(move |_| {
                    let Some(entry) = entry.upgrade() else { return };
                    let chosen: Vec<_> = toggles
                        .borrow()
                        .iter()
                        .filter(|(toggle, _)| {
                            toggle.upgrade().is_some_and(|toggle| toggle.is_active())
                        })
                        .map(|(_, option)| option.clone())
                        .collect();
                    entry.set_text(&chosen.join(", "));
                });
            }
            card.append(&input);
            controls.push(input.clone().upcast());
            inputs.push(input);
        }
        // Choices wrap onto more lines in a narrow chat. Uneven choices would ask for only the
        // widest one's width, so they would stack even in a wide chat.
        let actions = gtk::FlowBox::new();
        actions.set_homogeneous(true);
        actions.set_selection_mode(gtk::SelectionMode::None);
        actions.set_halign(gtk::Align::Start);
        actions.set_column_spacing(6);
        actions.set_row_spacing(6);
        actions.set_max_children_per_line(prompt.choices.len().max(1) as u32);
        controls.push(actions.clone().upcast());
        let mut choices = Vec::new();
        for (index, title) in prompt.choices.iter().enumerate() {
            let button = gtk::Button::with_label(title);
            let id = prompt.id.clone();
            let inputs = inputs.clone();
            let controls: Vec<_> = controls.iter().map(|control| control.downgrade()).collect();
            let respond = self.view.respond.borrow().clone();
            let skips = title == "Skip";
            button.connect_clicked(move |_| {
                let answers: Vec<_> = inputs
                    .iter()
                    .map(|input| input.text().to_string())
                    .collect();
                if let Some(index) = answers
                    .iter()
                    .position(|answer| answer.trim().is_empty())
                    .filter(|_| !skips)
                {
                    inputs[index].grab_focus();
                    return;
                }
                if respond(id.clone(), index, answers) {
                    for control in controls.iter().filter_map(|control| control.upgrade()) {
                        control.set_sensitive(false);
                    }
                }
            });
            actions.append(&button);
            choices.push(button);
        }
        card.append(&actions);
        turn.entries.append(&card);
        turn.pending.insert(
            prompt.id,
            Waiting {
                card,
                allow,
                title: prompt.title,
                detail: prompt.detail,
                choices,
                controls,
            },
        );
        turn.status = "Waiting for input".into();
        turn.update_status();
        drop(turns);
        self.view.build_rail();
    }

    /// Opens the find bar, once there is a conversation.
    pub fn find(&self) -> bool {
        let found = !self.view.turns.borrow().is_empty();
        if found {
            // Finding looks through the whole conversation, so its earlier turns load.
            if self.view.skipped.get() > 0 {
                let load_earlier = self.view.load_earlier.borrow().clone();
                load_earlier(true);
            }
            self.find.open();
        }
        found
    }

    /// Shows what the running turn read and wrote, beside its time.
    pub fn spent(&self, input: u64, output: u64, cost: Option<f64>) {
        if let Some(turn) = self.view.turns.borrow_mut().last_mut() {
            turn.spent = Some((input, output, cost));
            turn.update_status();
        }
    }

    /// The conversation's totals as a line: tokens in and out, and the cost when known.
    pub fn session_spent_text(&self) -> Option<String> {
        let (input, output, cost) = self.session_spent()?;
        let mut text = format!("This chat · {} in · {} out", tokens(input), tokens(output));
        if let Some(cost) = cost {
            text.push_str(&format!(" · {}", dollars(cost)));
        }
        Some(text)
    }

    /// What the conversation's turns read and wrote, and what they cost, as their agent
    /// reported; the cost only when every reported turn has one.
    pub fn session_spent(&self) -> Option<(u64, u64, Option<f64>)> {
        let turns = self.view.turns.borrow();
        let spent: Vec<_> = turns
            .iter()
            .filter_map(|turn| turn.spent)
            .chain(self.view.skipped_spent.get())
            .collect();
        if spent.is_empty() {
            return None;
        }
        let input = spent.iter().map(|spent| spent.0).sum();
        let output = spent.iter().map(|spent| spent.1).sum();
        let cost = spent.iter().map(|spent| spent.2).sum::<Option<f64>>();
        Some((input, output, cost))
    }

    /// The last turn's waiting requests by ID, each with the choice that allows it once when it
    /// is a permission request.
    pub fn waiting(&self) -> Vec<(String, Option<(usize, String)>)> {
        self.view.turns.borrow().last().map_or(Vec::new(), |turn| {
            turn.pending
                .iter()
                .map(|(id, waiting)| (id.clone(), waiting.allow.clone()))
                .collect()
        })
    }

    /// The last turn's only waiting request, when it is a permission request still to answer:
    /// its ID, what it asks, what it asks about, and the label of the choice that allows it once.
    pub fn sole_permission(&self) -> Option<(String, String, String, String)> {
        let turns = self.view.turns.borrow();
        let pending = &turns.last()?.pending;
        let (id, waiting) = pending.iter().next().filter(|_| pending.len() == 1)?;
        let (index, label) = waiting.allow.as_ref()?;
        waiting.choices.get(*index)?.is_sensitive().then(|| {
            (
                id.clone(),
                waiting.title.clone(),
                waiting.detail.clone(),
                label.clone(),
            )
        })
    }

    /// Lets a waiting request's card take an answer, or keeps it from taking another while
    /// one sent without a click is on its way.
    pub fn set_answerable(&self, id: &str, answerable: bool) {
        let turns = self.view.turns.borrow();
        if let Some(waiting) = turns.last().and_then(|turn| turn.pending.get(id)) {
            for control in &waiting.controls {
                control.set_sensitive(answerable);
            }
        }
    }

    /// Answers a waiting permission request with its allow-once choice, as its card does.
    pub fn allow_once(&self, id: &str) {
        let choice = self.view.turns.borrow().last().and_then(|turn| {
            let waiting = turn.pending.get(id)?;
            waiting.choices.get(waiting.allow.as_ref()?.0).cloned()
        });
        // Pressed with the turns released: answering reads them again.
        if let Some(choice) = choice.filter(|choice| choice.is_sensitive()) {
            choice.emit_clicked();
        }
    }

    /// Says how to write a message once a chat with none yet has loaded; a first turn hides it.
    pub fn show_hint(&self) {
        self.view
            .hint
            .set_visible(self.view.turns.borrow().is_empty());
    }

    /// The last turn's plan, one step a line.
    pub fn plan(&self) -> Option<String> {
        match self
            .view
            .turns
            .borrow()
            .last()?
            .rows
            .get("work:turn-plan")?
        {
            Row::Work(row) => Some(row.work.detail.clone()).filter(|plan| !plan.is_empty()),
            Row::Text(_) => None,
        }
    }

    /// Scrolls to the last turn's waiting request.
    pub fn show_pending(&self) {
        let count = self.view.turns.borrow().len();
        if let Some(index) = count.checked_sub(1) {
            self.view.jump(index, true);
        }
    }

    pub fn resolve(&self, id: &str, result: &str, answers: &[String]) -> bool {
        let mut turns = self.view.turns.borrow_mut();
        let Some(turn) = turns.last_mut() else {
            return false;
        };
        if let Some(waiting) = turn.pending.remove(id) {
            receipt(&waiting.card, result, answers, &self.view.base);
        }
        let ready = turn.pending.is_empty();
        if ready {
            turn.status = "Working".into();
            turn.update_status();
        }
        drop(turns);
        self.view.build_rail();
        ready
    }

    pub fn elapsed(&self) -> u64 {
        self.view.turns.borrow().last().map_or(0, Turn::elapsed)
    }

    pub fn finish(&self, status: &str, detail: Option<&str>, elapsed: u64) {
        self.finish_with_checks(status, detail, elapsed, Vec::new());
    }

    fn finish_with_checks(
        &self,
        status: &str,
        detail: Option<&str>,
        elapsed: u64,
        checks: Vec<flowmux_state::chat_history::Verification>,
    ) {
        let mut turns = self.view.turns.borrow_mut();
        let index = turns.len().saturating_sub(1);
        let Some(turn) = turns.last_mut() else {
            return;
        };
        turn.status = status.into();
        turn.elapsed = Some(elapsed);
        turn.update_status();
        if !self.view.replaying.get() {
            self.view.update_turn_time(Some(turn));
        }
        for (_, waiting) in turn.pending.drain() {
            receipt(&waiting.card, "Request closed", &[], &self.view.base);
        }
        // A background agent works on after its turn; its own report ends it.
        let live = !self.view.replaying.get() && !turn.failed();
        for row in turn.rows.values_mut() {
            match row {
                // So does an agent on a thread of its own, such as Codex's, until its thread ends.
                Row::Work(work)
                    if live
                        && work.work.agent.as_ref().is_some_and(|agent| {
                            (agent.background && work.work.parent.is_none()) || agent.stoppable
                        }) => {}
                Row::Work(work) if work.work.running => {
                    work.stop.set_visible(false);
                    work.work.running = false;
                    work.work.changes.clear();
                    let group = work.run.and_then(|index| turn.runs[index].group.as_ref());
                    work.update(false, group);
                    if let Some(parts) = &work.agent {
                        parts.update(&work.work, &self.view.base);
                    }
                }
                _ => {}
            }
        }
        for row in turn.rows.values() {
            if let Row::Work(row) = row {
                turn.refresh_title(row);
            }
        }
        for index in 0..turn.runs.len() {
            if let Some(group) = turn.runs[index].group.clone() {
                set_title(&group, &turn.run_title(index));
            }
        }
        let expanded = turn.explicit_open.get().unwrap_or(false);
        turn.open.set(expanded);
        turn.activity.set_active(expanded);
        turn.show_process();
        turn.flush(true, &self.view.base);
        if let Some((key, answer)) = turn.final_answer() {
            answer.root.add_css_class("flowmux-chat-final-answer");
            answer.root.set_spacing(4);
            const COPY_RESPONSE: &str = "Copy response";
            let copy = copy_button(COPY_RESPONSE);
            copy.add_css_class("flowmux-chat-copy-response");
            copy.set_child(Some(
                &adw::ButtonContent::builder()
                    .icon_name(COPY_ICON)
                    .label(COPY_RESPONSE)
                    .build(),
            ));
            copy.set_halign(gtk::Align::Start);
            let key = key.to_owned();
            let weak = Rc::downgrade(&self.view);
            copy.connect_clicked(move |button| {
                if let Some(view) = weak.upgrade() {
                    let turns = view.turns.borrow();
                    if let Some(Row::Text(answer)) =
                        turns.get(index).and_then(|turn| turn.rows.get(&key))
                    {
                        button.clipboard().set_text(&answer.text);
                    }
                }
            });
            answer.root.append(&copy);
        }
        turn.summarize(&self.view.open_file.borrow(), &self.view.base);
        if status == "Completed" {
            let completed = self.view.completed.get();
            self.view.completed.set(completed + 1);
            if !turn.own {
                let mut panels = self.view.checks.borrow_mut();
                let panel = panels.entry(completed).or_insert_with(|| {
                    verification::Panel::new(&self.view.base, self.view.history_id, completed)
                });
                if let Some(parent) = panel.root.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&panel.root);
                }
                panel.restore(checks, false);
                turn.result.append(&panel.root);
            }
        }
        if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
            turn.result.append(&text_label(detail));
        }
        // A turn the agent could not finish can be sent again; one the user stopped cannot.
        if !turn.own && matches!(status, "Failed" | "Disconnected" | "Interrupted") {
            let retry = gtk::Button::with_label("Retry");
            retry.set_tooltip_text(Some("Send this message again"));
            retry.set_halign(gtk::Align::Start);
            // Messages steered into the turn go again with the one that began it.
            let prompt = Message {
                text: turn
                    .prompts
                    .iter()
                    .map(|prompt| prompt.text.trim())
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                images: turn
                    .prompts
                    .iter()
                    .flat_map(|prompt| prompt.images.iter().cloned())
                    .collect(),
            };
            let callback = self.view.retry.clone();
            retry.connect_clicked(move |_| (callback.borrow())(prompt.clone()));
            turn.result.append(&retry);
        }
        // A turn that ended early can pick up where it stopped, now or once the limit resets.
        if !turn.own
            && matches!(
                status,
                "Failed" | "Disconnected" | "Interrupted" | "Stopped"
            )
        {
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let go_on = gtk::Button::with_label("Continue");
            go_on.set_tooltip_text(Some("Ask the agent to go on from where it stopped"));
            let callback = self.view.retry.clone();
            go_on.connect_clicked(move |_| (callback.borrow())(continue_message()));
            actions.append(&go_on);
            let now = chrono::Utc::now().timestamp();
            let reset = self
                .view
                .limit_reset
                .get()
                .filter(|at| status == "Failed" && *at > now);
            if let Some(at) = reset {
                let shown = chrono::DateTime::from_timestamp(at, 0)
                    .map(|at| at.with_timezone(&chrono::Local).format("%H:%M").to_string())
                    .unwrap_or_default();
                let later = gtk::Button::with_label(&format!("Continue at {shown}"));
                later.set_tooltip_text(Some("Go on by itself once the usage limit resets"));
                let callback = self.view.continue_at.clone();
                later.connect_clicked(move |button| {
                    (callback.borrow())(at);
                    button.set_sensitive(false);
                    button.set_label(&format!("Continuing at {shown}"));
                });
                actions.append(&later);
            }
            turn.result.append(&actions);
        }
        drop(turns);
        self.view.build_rail();
        self.view.schedule_adjustment();
    }
}

/// What a turn that ended early sends to go on.
pub(super) fn continue_message() -> Message {
    Message {
        text: "Continue from where you stopped.".into(),
        images: Vec::new(),
    }
}

impl Turn {
    fn summarize(&self, open_file: &Rc<OpenFile>, base: &std::path::Path) {
        clear(&self.summary);
        let mut changes = BTreeMap::<&str, Vec<&Change>>::new();
        let mut checks = Vec::new();
        let mut pulls = Vec::new();
        // In the order the steps ran: undoing a file's edits takes the latest out first.
        let mut rows: Vec<&WorkRow> = self
            .rows
            .values()
            .filter_map(|row| match row {
                Row::Work(row) => Some(row),
                Row::Text(_) => None,
            })
            .collect();
        rows.sort_by_key(|row| row.order);
        for row in rows {
            if !row.work.failed && !row.work.running {
                for pull in github::opened_pull_requests(&row.work.detail) {
                    if !pulls.contains(&pull) {
                        pulls.push(pull);
                    }
                }
            }
            // A background agent's edit counts once it is done.
            if !row.work.failed && !row.work.running {
                for change in &row.work.changes {
                    changes.entry(&change.path).or_default().push(change);
                }
            }
            if let Some(check) = row
                .work
                .check
                .as_ref()
                .filter(|_| !row.work.read || row.work.failed)
            {
                checks.push((check, row));
            }
        }
        if !changes.is_empty() {
            let files = changes.len();
            let totals = changes
                .values()
                .flatten()
                .try_fold((0, 0), |(added, removed), edit| {
                    let (a, r) = diff_counts(&edit.diff)?;
                    Some((added + a, removed + r))
                });
            let title = match totals {
                Some((added, removed)) => format!("Changed files · {files} · +{added} −{removed}"),
                None => format!("Changed files · {files}"),
            };
            // What the turn changed stays in sight with its answer; each diff is a line to open.
            let heading = expander(&title);
            heading.set_expanded(true);
            let list = gtk::Box::new(gtk::Orientation::Vertical, 5);
            // The chat folder's changes, with their review comments, in the review view.
            let review = gtk::Button::with_label("Review changes");
            review.set_tooltip_text(Some(
                "Review the folder's changes and send comments to this chat",
            ));
            review.set_halign(gtk::Align::Start);
            review.set_action_name(Some("chat.review"));
            list.append(&review);
            for (path, edits) in changes {
                let item = gtk::Box::new(gtk::Orientation::Vertical, 3);
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
                let name = gtk::Label::new(Some(path));
                name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                name.set_xalign(0.0);
                let button = gtk::Button::builder()
                    .child(&name)
                    .tooltip_text(path)
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .build();
                button.add_css_class("flat");
                let file = path.to_owned();
                let open_file = open_file.clone();
                button.connect_clicked(move |_| open_file(&file, None));
                row.append(&button);
                let mention = format!("@{} ", file_mention(path, base));
                row.append(&change_button(
                    "mail-attachment-symbolic",
                    "Add this file to the message",
                    move |button| {
                        let _ =
                            button.activate_action("chat.add-text", Some(&mention.to_variant()));
                    },
                ));
                let diffs: Vec<String> = edits.iter().map(|edit| edit.diff.clone()).collect();
                let target = base.join(path);
                row.append(&change_button(
                    "edit-undo-symbolic",
                    "Undo these changes to the file",
                    move |button| confirm_undo(button, &target, diffs.clone()),
                ));
                item.append(&row);
                for edit in edits.iter().filter(|edit| !edit.diff.is_empty()) {
                    let diff = expander(&diff_label(&edit.diff));
                    let body = gtk::Box::new(gtk::Orientation::Vertical, 3);
                    body.append(&markdown::code("diff", &edit.diff));
                    let comment = gtk::Button::with_label("Comment");
                    comment.add_css_class("flat");
                    comment.set_halign(gtk::Align::Start);
                    comment.set_tooltip_text(Some(
                        "Quote this change in the message to comment on it",
                    ));
                    let quote = format!("In `{path}`:\n```diff\n{}\n```\n", edit.diff.trim_end());
                    comment.connect_clicked(move |button| {
                        let _ = button.activate_action("chat.add-text", Some(&quote.to_variant()));
                    });
                    body.append(&comment);
                    diff.set_child(Some(&body));
                    item.append(&diff);
                }
                list.append(&item);
            }
            heading.set_child(Some(&list));
            self.summary.append(&heading);
        }
        if !pulls.is_empty() {
            let heading = expander(&format!("Pull requests · {}", pulls.len()));
            heading.set_expanded(true);
            let list = gtk::Box::new(gtk::Orientation::Vertical, 3);
            for pull in pulls {
                let name = gtk::Label::new(Some(&pull.short()));
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                name.set_xalign(0.0);
                let weak = name.downgrade();
                if let Some(text) = github::describe(&pull, move |text| {
                    if let Some(name) = weak.upgrade() {
                        name.set_label(&text);
                    }
                }) {
                    name.set_label(&text);
                }
                let button = gtk::Button::builder()
                    .child(&name)
                    .tooltip_text(pull.url())
                    .halign(gtk::Align::Start)
                    .build();
                button.add_css_class("flat");
                let url = pull.url();
                button.connect_clicked(move |button| {
                    let _ = button.activate_action("chat.open-link", Some(&url.to_variant()));
                });
                list.append(&button);
            }
            heading.set_child(Some(&list));
            self.summary.append(&heading);
        }
        if !checks.is_empty() {
            let failures = checks.iter().filter(|(_, row)| row.work.failed).count();
            let title = if failures > 0 {
                format!("Agent commands · {} · {failures} failed", checks.len())
            } else {
                format!("Agent commands · {}", checks.len())
            };
            let heading = expander(&title);
            let list = gtk::Box::new(gtk::Orientation::Vertical, 5);
            for (check, source) in checks {
                let row = gtk::Expander::new(None);
                let title = text_label(check);
                title.set_hexpand(true);
                row.set_label_widget(Some(&title));
                if source.work.failed {
                    row.add_css_class("error");
                }
                let detail = source.detail.downgrade();
                row.connect_expanded_notify(move |row| {
                    if row.is_expanded() && row.child().is_none() {
                        if let Some(label) = detail.upgrade() {
                            row.set_child(Some(&verification::log(&label.text())));
                        }
                    }
                });
                list.append(&row);
            }
            heading.set_child(Some(&list));
            self.summary.append(&heading);
        }
    }

    fn final_answer(&self) -> Option<(&str, &TextRow)> {
        self.rows
            .iter()
            .filter_map(|(key, row)| match row {
                // Tool images share the answer rendering path and have their own row IDs.
                Row::Text(row)
                    if row.kind == TextKind::Answer
                        && !key.starts_with("text:image:")
                        && !row.text.trim().is_empty() =>
                {
                    Some((key.as_str(), row))
                }
                _ => None,
            })
            .max_by_key(|(_, row)| row.position)
    }

    fn elapsed(&self) -> u64 {
        self.elapsed
            .unwrap_or_else(|| self.started.elapsed().as_secs())
    }

    fn update_status(&self) {
        let elapsed = duration_label(Duration::from_secs(self.elapsed()));
        let mut label = format!("{} · {elapsed}", self.status);
        if let Some((input, output, cost)) = self.spent {
            label.push_str(&format!(" · {} in · {} out", tokens(input), tokens(output)));
            if let Some(cost) = cost {
                label.push_str(&format!(" · {}", dollars(cost)));
            }
        }
        self.activity.set_label(&label);
    }

    fn failed(&self) -> bool {
        matches!(self.status.as_str(), "Failed" | "Disconnected" | "Not sent")
    }

    /// Adds a tool row to the open run, grouping it with the previous row when there is one.
    fn attach(&mut self, key: &str, root: &gtk::Expander) -> usize {
        let index = *self.open_run.get_or_insert_with(|| {
            self.runs.push(Run::default());
            self.runs.len() - 1
        });
        let run = &mut self.runs[index];
        run.keys.push(key.to_owned());
        if run.keys.len() == 1 {
            self.entries.append(root);
            return index;
        }
        let group = run.group.get_or_insert_with(|| {
            let group = expander("");
            let contents = gtk::Box::new(gtk::Orientation::Vertical, 4);
            contents.set_margin_start(12);
            group.set_child(Some(&contents));
            group.set_visible(self.open.get());
            if let Some(Row::Work(first)) = self.rows.get(&run.keys[0]) {
                self.entries
                    .insert_child_after(&group, first.root.prev_sibling().as_ref());
                self.entries.remove(&first.root);
                contents.append(&first.root);
                if first.agent.is_some() {
                    group.add_css_class(AGENT_GROUP);
                    group.set_visible(true);
                    group.set_expanded(true);
                }
                if first.work.failed {
                    group.add_css_class("error");
                    group.set_expanded(true);
                    group.set_visible(true);
                }
            }
            group
        });
        if let Some(contents) = group.child().and_downcast::<gtk::Box>() {
            contents.append(root);
        }
        index
    }

    fn run_title(&self, index: usize) -> String {
        let rows: Vec<_> = self.runs[index]
            .keys
            .iter()
            .filter_map(|key| match self.rows.get(key) {
                Some(Row::Work(row)) => Some(row),
                _ => None,
            })
            .collect();
        if !rows.is_empty() && rows.iter().all(|row| row.agent.is_some()) {
            return agent_run_title(&rows);
        }
        let works: Vec<_> = self.runs[index]
            .keys
            .iter()
            .filter_map(|key| match self.rows.get(key) {
                Some(Row::Work(row)) => Some(&row.work),
                _ => None,
            })
            .collect();
        run_title(&works)
    }

    /// A subagent row's title adds a summary of the tools it ran.
    fn refresh_title(&self, row: &WorkRow) {
        let works: Vec<_> = row
            .nested
            .iter()
            .filter_map(|key| match self.rows.get(key) {
                Some(Row::Work(row)) => Some(&row.work),
                _ => None,
            })
            .collect();
        if works.is_empty() {
            return;
        }
        match &row.agent {
            Some(parts) => {
                parts.steps.set_visible(true);
                set_title(&parts.steps, &format!("Steps · {}", run_title(&works)));
            }
            None => set_title(
                &row.root,
                &format!("{} · {}", row.title(), run_title(&works)),
            ),
        }
    }

    fn show_process(&self) {
        for group in self.runs.iter().filter_map(|run| run.group.as_ref()) {
            group.set_visible(
                self.open.get() || group.has_css_class("error") || group.has_css_class(AGENT_GROUP),
            );
        }
        // What the agent says between tool calls tells how the work went, so it stays in view
        // with the answer. Only the tools and the reasoning fold.
        for row in self.rows.values() {
            match row {
                Row::Text(row) if row.kind == TextKind::Reasoning => {
                    row.root.set_visible(self.open.get())
                }
                Row::Work(row) => row.root.set_visible(
                    self.open.get() || row.work.failed || row.inside || row.agent.is_some(),
                ),
                _ => {}
            }
        }
    }

    /// Lets go of a finished turn's drawn text; it is drawn again when the turn is shown.
    fn unload(&mut self) {
        if self.deferred || self.elapsed.is_none() {
            return;
        }
        for row in self.rows.values_mut() {
            if let Row::Text(text) = row {
                clear(&text.contents);
                text.blocks = markdown::Blocks::default();
                text.dirty = true;
            }
        }
        self.deferred = true;
    }

    fn flush(&mut self, finished: bool, base: &std::path::Path) {
        if self.deferred {
            return;
        }
        for row in self.rows.values_mut() {
            let Row::Text(text) = row else {
                continue;
            };
            if std::mem::take(&mut text.dirty) {
                text.blocks
                    .render(&text.contents, &text.text, text.live && !finished, base);
            } else if finished && text.live {
                text.blocks.settle();
            }
            if finished {
                text.live = false;
            }
        }
    }
}

impl WorkRow {
    fn title(&self) -> String {
        if let Some(agent) = &self.work.agent {
            let mut parts = vec![self.work.title.clone(), agent_state(&self.work).to_owned()];
            let elapsed = self.elapsed();
            if elapsed >= Duration::from_secs(1) {
                parts.push(duration_label(elapsed));
            }
            if agent.tokens > 0 {
                parts.push(format!("{} tokens", token_label(agent.tokens)));
            }
            return parts.join(" · ");
        }
        if self.work.failed {
            format!("Failed · {}", self.work.title)
        } else if self.work.running {
            format!("Running · {}", self.work.title)
        } else {
            self.work.title.clone()
        }
    }

    fn update(&self, visible: bool, group: Option<&gtk::Expander>) {
        set_title(&self.root, &self.title());
        // Tool output can hold NUL bytes, which GTK strings cannot.
        self.detail.set_label(&self.work.detail.replace('\0', ""));
        self.root
            .set_visible(visible || self.work.failed || self.inside || self.agent.is_some());
        if self.work.failed {
            self.root.add_css_class("error");
            if let Some(group) = group {
                group.add_css_class("error");
                group.set_expanded(true);
            }
        }
        if let Some(group) = group {
            group.set_visible(
                visible || group.has_css_class("error") || group.has_css_class(AGENT_GROUP),
            );
        }
    }
}

impl WorkRow {
    /// How long a subagent ran: Claude's own total, or this chat's clock while it runs.
    fn elapsed(&self) -> Duration {
        if self.work.running {
            self.ran.set(self.started.elapsed());
        }
        let reported = Duration::from_millis(self.work.agent.as_ref().map_or(0, |a| a.duration_ms));
        reported.max(self.ran.get())
    }
}

fn agent_parts(id: &str, children: &gtk::Box) -> AgentParts {
    let activity = label("");
    activity.add_css_class("dim-label");
    let report = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let facts = label("");
    facts.add_css_class("dim-label");
    facts.add_css_class("caption");
    let stop = gtk::Button::with_label("Stop agent");
    stop.add_css_class("flat");
    stop.set_tooltip_text(Some("Stop this agent"));
    stop.set_action_name(Some("chat.stop-agent"));
    stop.set_action_target_value(Some(&id.to_variant()));
    stop.connect_clicked(|button| {
        button.set_sensitive(false);
        button.set_label("Stopping…");
    });
    let open = gtk::Button::with_label("Open agent");
    open.add_css_class("flat");
    open.set_tooltip_text(Some("Show everything this agent said and did"));
    open.set_action_name(Some("chat.open-agent"));
    open.set_action_target_value(Some(&format!("work:{id}").to_variant()));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    actions.set_halign(gtk::Align::Start);
    actions.append(&open);
    actions.append(&stop);
    let prompt_text = text_label("");
    prompt_text.set_margin_start(12);
    let prompt = expander("Prompt");
    prompt.set_child(Some(&prompt_text));
    let steps = expander("Steps");
    steps.set_child(Some(children));
    steps.set_visible(false);
    AgentParts {
        activity,
        report,
        shown_report: RefCell::new(None),
        facts,
        actions,
        stop,
        log: RefCell::default(),
        prompt,
        prompt_text,
        steps,
    }
}

impl AgentParts {
    fn update(&self, work: &Work, base: &std::path::Path) {
        let Some(agent) = &work.agent else {
            return;
        };
        self.activity.set_label(&agent.activity);
        self.activity
            .set_visible(work.running && !agent.activity.is_empty());
        let report = if work.running {
            String::new()
        } else if agent.stopped {
            "Stopped before replying.".into()
        } else if agent.report.trim().is_empty() {
            if work.failed {
                "Failed without a reply.".into()
            } else {
                "Ended without a reply.".into()
            }
        } else {
            agent.report.replace('\0', "")
        };
        if self.shown_report.borrow().as_deref() != Some(report.as_str()) {
            while let Some(child) = self.report.first_child() {
                self.report.remove(&child);
            }
            if !report.is_empty() {
                self.report
                    .append(&markdown::message(&row_summary(&report), base));
            }
            self.report.set_visible(!report.is_empty());
            *self.shown_report.borrow_mut() = Some(report);
        }
        let mut facts = Vec::new();
        let kind = kind_label(&agent.kind);
        if !kind.is_empty() {
            facts.push(kind);
        }
        if !agent.model.is_empty() {
            facts.push(model_label(&agent.model));
        }
        if agent.tool_uses > 0 {
            let noun = if agent.tool_uses == 1 {
                "tool use"
            } else {
                "tool uses"
            };
            facts.push(format!("{} {noun}", agent.tool_uses));
        }
        if agent.background {
            facts.push("Background".into());
        }
        self.facts.set_label(&facts.join(" · "));
        self.facts.set_visible(!facts.is_empty());
        let stoppable = work.running && (agent.background || agent.stoppable);
        if !stoppable || !self.stop.is_visible() {
            self.stop.set_sensitive(true);
            self.stop.set_label("Stop agent");
        }
        self.stop.set_visible(stoppable);
        self.prompt_text.set_label(&agent.prompt.replace('\0', ""));
        self.prompt.set_visible(!agent.prompt.trim().is_empty());
    }
}

/// The start of a reply, for its row; the agent's full view shows all of it.
fn row_summary(report: &str) -> String {
    const LINES: usize = 8;
    let mut lines = report.lines();
    let mut summary: Vec<_> = lines.by_ref().take(LINES).collect();
    let more = lines.next().is_some();
    if more {
        summary.push("…");
    }
    summary.join("\n")
}

fn agent_state(work: &Work) -> &'static str {
    if work.running {
        "Working"
    } else if work.agent.as_ref().is_some_and(|agent| agent.stopped) {
        "Stopped"
    } else if work.failed {
        "Failed"
    } else {
        "Completed"
    }
}

/// A run of subagents started together: what they do as a group.
fn agent_run_title(rows: &[&WorkRow]) -> String {
    let count = |state| {
        rows.iter()
            .filter(|row| agent_state(&row.work) == state)
            .count()
    };
    let (working, failed, stopped) = (count("Working"), count("Failed"), count("Stopped"));
    let total = rows.len();
    let noun = if total == 1 { "subagent" } else { "subagents" };
    let mut parts = vec![if working > 0 {
        format!("Kicked off {total} {noun}")
    } else {
        format!("Ran {total} {noun}")
    }];
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if stopped > 0 {
        parts.push(format!("{stopped} stopped"));
    }
    if working + failed + stopped == 0 {
        parts.push("completed".into());
    }
    // ponytail: the longest agent stands for the group; parallel agents overlap.
    let elapsed = rows
        .iter()
        .map(|row| row.elapsed())
        .max()
        .unwrap_or_default();
    if elapsed >= Duration::from_secs(1) {
        parts.push(duration_label(elapsed));
    }
    let tokens: u64 = rows
        .iter()
        .filter_map(|row| row.work.agent.as_ref())
        .map(|agent| agent.tokens)
        .sum();
    if tokens > 0 {
        parts.push(format!("{} tokens", token_label(tokens)));
    }
    parts.join(" · ")
}

fn duration_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

fn token_label(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => format!("{:.1}k", tokens as f64 / 1e3),
        _ => format!("{:.1}M", tokens as f64 / 1e6),
    }
}

/// `general-purpose` reads General purpose; a plugin's `plugin:code-reviewer` reads Code reviewer.
fn kind_label(kind: &str) -> String {
    let name = kind
        .rsplit(':')
        .next()
        .unwrap_or(kind)
        .replace(['-', '_'], " ");
    let mut chars = name.trim().chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `claude-haiku-5-5` reads Haiku 5.5; other model names stay as they are.
fn model_label(model: &str) -> String {
    let Some(rest) = model.strip_prefix("claude-") else {
        return model.to_owned();
    };
    let mut parts = rest.split('-').filter(|part| part.len() < 8);
    let Some(family) = parts.next() else {
        return model.to_owned();
    };
    let version: Vec<_> = parts.collect();
    let mut chars = family.chars();
    let family: String = chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if version.is_empty() {
        family
    } else {
        format!("{family} {}", version.join("."))
    }
}

fn run_title(works: &[&Work]) -> String {
    const KINDS: [(&str, &str); 5] = [
        ("read", "reads"),
        ("command", "commands"),
        ("file change", "file changes"),
        ("agent", "agents"),
        ("tool call", "tool calls"),
    ];
    let mut counts = [0usize; KINDS.len()];
    for work in works {
        let kind = if work.read {
            0
        } else if work.title.starts_with("Command") {
            1
        } else if !work.changes.is_empty() || work.title == "File changes" {
            2
        } else if work.title == "Agent" || work.title.starts_with("Agent · ") {
            3
        } else {
            4
        };
        counts[kind] += 1;
    }
    let mut parts: Vec<_> = counts
        .iter()
        .zip(KINDS)
        .filter(|(count, _)| **count > 0)
        .map(|(count, (one, many))| format!("{count} {}", if *count == 1 { one } else { many }))
        .collect();
    let failed = works.iter().filter(|work| work.failed).count();
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if let Some(work) = works.iter().rev().find(|work| work.running) {
        parts.push(format!("Running · {}", work.title));
    }
    parts.join(" · ")
}

impl View {
    /// Draws the running turn's streamed text that changed since it was last drawn.
    fn flush_live(self: &Rc<Self>) {
        if let Some(turn) = self.turns.borrow_mut().last_mut() {
            turn.flush(false, &self.base);
        }
        self.schedule_adjustment();
    }

    fn update_turn_time(&self, turn: Option<&Turn>) {
        if let Some(turn) = turn {
            let time = duration_label(Duration::from_secs(turn.elapsed()));
            let text = match turn.elapsed {
                None => time,
                Some(_) if turn.status == "Completed" => format!("Took {time}"),
                Some(_) => format!("{} · {time}", turn.status),
            };
            self.turn_time.set_label(&text);
        }
        self.turn_time.set_visible(turn.is_some());
    }

    /// Shows how many subagents run, and lists them to open or stop. A replay shows them once
    /// it ends, rather than walking every row again for each saved step.
    fn refresh_agents(self: &Rc<Self>) {
        if self.replaying.get() {
            return;
        }
        if self.agents_click.is_pressed() {
            let weak = Rc::downgrade(self);
            self.agents_click.replace_pending(move || {
                if let Some(view) = weak.upgrade() {
                    view.refresh_agents();
                }
            });
            return;
        }
        self.agents_click.clear_pending();
        let turns = self.turns.borrow();
        let running: Vec<_> = turns
            .iter()
            .flat_map(|turn| turn.rows.iter())
            .filter_map(|(key, row)| match row {
                Row::Work(row) if row.agent.is_some() && row.work.running => Some((key, row)),
                _ => None,
            })
            .collect();
        let count = running.len();
        self.agents.set_visible(count > 0);
        // Room under the conversation so the pill does not cover its last rows.
        self.history
            .set_margin_bottom(if count > 0 { 56 } else { 12 });
        if count == 0 {
            self.agents.popdown();
            return;
        }
        let noun = if count == 1 { "subagent" } else { "subagents" };
        self.agents.set_label(&format!("{count} {noun} working"));
        if !self.agents.is_active() && self.agents_list.first_child().is_some() {
            return;
        }
        while let Some(child) = self.agents_list.first_child() {
            self.agents_list.remove(&child);
        }
        for (key, row) in running {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let title = label(&row.title());
            title.set_hexpand(true);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_max_width_chars(48);
            if row.work.parent.is_some() {
                title.set_margin_start(16);
            }
            line.append(&title);
            let open = gtk::Button::with_label("Open");
            open.add_css_class("flat");
            open.set_tooltip_text(Some("Show everything this agent said and did"));
            open.set_action_name(Some("chat.open-agent"));
            open.set_action_target_value(Some(&key.to_variant()));
            line.append(&open);
            if row
                .work
                .agent
                .as_ref()
                .is_some_and(|agent| agent.background || agent.stoppable)
            {
                let stop = gtk::Button::with_label("Stop");
                stop.add_css_class("flat");
                stop.set_tooltip_text(Some("Stop this agent"));
                stop.set_action_name(Some("chat.stop-agent"));
                stop.set_action_target_value(Some(&row.work.id.to_variant()));
                line.append(&stop);
            }
            self.agents_list.append(&line);
        }
    }

    /// Counts running subagents' elapsed time up until none runs.
    fn start_agent_clock(self: &Rc<Self>) {
        if self.agent_clock.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut running = false;
            for turn in view.turns.borrow().iter() {
                // Only the groups holding a running agent have a clock that moves.
                let mut runs = Vec::new();
                for row in turn.rows.values() {
                    if let Row::Work(row) = row {
                        if row.agent.is_some() && row.work.running {
                            running = true;
                            set_title(&row.root, &row.title());
                            runs.extend(row.run);
                        }
                    }
                }
                runs.sort_unstable();
                runs.dedup();
                for index in runs {
                    if let Some(group) = &turn.runs[index].group {
                        set_title(group, &turn.run_title(index));
                    }
                }
            }
            agent_view::tick(&view);
            view.refresh_agents();
            view.agent_clock.set(running);
            if running {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    /// Tells a reader scrolled up that something new arrived below.
    fn mark_unread(&self) {
        if self.follow.get() || self.replaying.get() || self.latest.has_css_class("unread") {
            return;
        }
        self.latest.add_css_class("unread");
        self.latest.remove_css_class("circular");
        self.latest.add_css_class("pill");
        self.latest.set_child(Some(
            &adw::ButtonContent::builder()
                .icon_name("go-bottom-symbolic")
                .label("New messages")
                .build(),
        ));
    }

    fn to_latest(self: &Rc<Self>) {
        self.jump_target.set(None);
        self.follow.set(true);
        self.mark_read();
        self.collapse();
        self.schedule_adjustment();
    }

    fn mark_read(&self) {
        if !self.latest.has_css_class("unread") {
            return;
        }
        self.latest.remove_css_class("unread");
        self.latest.remove_css_class("pill");
        self.latest.add_css_class("circular");
        self.latest.set_icon_name("go-bottom-symbolic");
    }

    /// Hides the turns before the last page again and lets go of their drawn text, so a
    /// long chat holds widgets for about one page however much of it was read.
    fn collapse(&self) {
        let mut turns = self.turns.borrow_mut();
        let first = turns.len().saturating_sub(PAGE);
        let previous = self.first.get();
        if first <= previous {
            return;
        }
        for turn in &mut turns[previous..first] {
            turn.root.set_visible(false);
            turn.unload();
        }
        self.first.set(first);
        self.older.set_visible(true);
    }

    fn reveal(&self, index: usize) {
        if index >= self.first.get() {
            return;
        }
        let mut turns = self.turns.borrow_mut();
        for turn in &mut turns[index..self.first.get()] {
            if std::mem::take(&mut turn.deferred) {
                turn.flush(true, &self.base);
            }
            turn.root.set_visible(true);
        }
        self.first.set(index);
        self.older.set_visible(index > 0 || self.skipped.get() > 0);
    }

    fn schedule_adjustment(self: &Rc<Self>) {
        if self.replaying.get() || self.adjustment_scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.adjustment_scheduled.set(false);
            view.fit_rail();
            if view.follow.get() && !view.jump_pending.get() {
                let adjustment = view.scroller.vadjustment();
                view.scrolling.set(true);
                adjustment.set_value(adjustment.upper() - adjustment.page_size());
                view.scrolling.set(false);
                view.latest.set_visible(false);
            }
            view.highlight_rail();
        });
    }

    fn jump(self: &Rc<Self>, index: usize, find_prompt: bool) {
        self.reveal(index);
        self.follow.set(false);
        self.jump_target.set(Some(index));
        self.jump_pending.set(true);
        self.latest.set_visible(true);
        let weak = Rc::downgrade(self);
        let attempts = Cell::new(0);
        self.history.add_tick_callback(move |_, _| {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let turns = view.turns.borrow();
            let target = turns.get(index).and_then(|turn| {
                if find_prompt {
                    turn.pending
                        .values()
                        .next()
                        .map(|waiting| waiting.card.clone())
                        .or_else(|| Some(turn.root.clone()))
                } else {
                    Some(turn.root.clone())
                }
            });
            let bounds = target.and_then(|target| target.compute_bounds(&view.history));
            attempts.set(attempts.get() + 1);
            if let Some(bounds) = bounds.filter(|bounds| bounds.height() > 0.0) {
                view.scroller
                    .vadjustment()
                    .set_value(bounds.y() as f64 + f64::from(view.history.margin_top()));
            } else if attempts.get() < 10 {
                return glib::ControlFlow::Continue;
            }
            drop(turns);
            view.jump_pending.set(false);
            view.highlight_rail();
            glib::ControlFlow::Break
        });
    }

    fn build_rail(self: &Rc<Self>) {
        if self.replaying.get() {
            return;
        }
        let turns = self.turns.borrow();
        let count = turns.len();
        self.hint.set_visible(count == 0);
        let focused = self
            .rail_buttons
            .borrow()
            .iter()
            .find(|(_, button)| button.has_focus())
            .map(|(index, _)| *index);
        let selected = self.active_turn(&turns);
        let indices = rail_indices(count, selected, focused);
        // Rebuild at turn boundaries, preserving the keyboard target when it is still present.
        self.rail_preview.set_visible(false);
        clear(&self.rail);
        let mut buttons = Vec::new();
        let mut restore_focus = None;
        let mut previous = None;
        for index in indices {
            // A longer conversation shows some of its messages; a gap marks the ones left out.
            let skipped = previous.map_or(0, |previous: usize| index - previous - 1);
            previous = Some(index);
            if skipped > 0 {
                let noun = if skipped == 1 { "message" } else { "messages" };
                let gap = gtk::Label::new(Some("⋮"));
                gap.add_css_class("flowmux-chat-rail-gap");
                gap.set_tooltip_text(Some(&format!("{skipped} {noun} not shown")));
                gap.update_property(&[gtk::accessible::Property::Label(&format!(
                    "{skipped} {noun} not shown"
                ))]);
                self.rail.append(&gap);
            }
            let turn = &turns[index];
            let pending = !turn.pending.is_empty();
            let button = gtk::Button::new();
            button.add_css_class("flat");
            if pending {
                button.add_css_class("waiting");
            } else if turn.failed() {
                button.add_css_class("failed");
            }
            let mark = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            mark.set_halign(gtk::Align::Center);
            mark.set_valign(gtk::Align::Center);
            mark.add_css_class("flowmux-chat-rail-mark");
            button.set_child(Some(&mark));
            let motion = gtk::EventControllerMotion::new();
            let rail_preview = self.rail_preview.clone();
            let weak = Rc::downgrade(self);
            motion.connect_enter(move |motion, _, _| {
                let Some(overlay) = rail_preview.parent() else {
                    return;
                };
                let Some(bounds) = motion
                    .widget()
                    .and_then(|button| button.compute_bounds(&overlay))
                else {
                    return;
                };
                let Some(text) = weak.upgrade().and_then(|view| view.preview(index)) else {
                    return;
                };
                rail_preview.set_markup(&text);
                rail_preview.set_margin_top(0);
                rail_preview.set_visible(true);
                let (_, width, _, _) = rail_preview.measure(gtk::Orientation::Horizontal, -1);
                let width = width.min((overlay.width() - rail_preview.margin_end()).max(1));
                let (_, height, _, _) = rail_preview.measure(gtk::Orientation::Vertical, width);
                let top = bounds.y() + (bounds.height() - height as f32) / 2.0;
                rail_preview
                    .set_margin_top((top as i32).clamp(0, (overlay.height() - height).max(0)));
            });
            let rail_preview = self.rail_preview.clone();
            motion.connect_leave(move |_| rail_preview.set_visible(false));
            button.add_controller(motion);
            let name = format!(
                "Message {} · {} · {}",
                self.skipped.get() + index + 1,
                turn.status,
                preview(prompt_text(&turn.prompts[0]), 160)
            );
            button.update_property(&[
                gtk::accessible::Property::Label(&name),
                gtk::accessible::Property::Description(&name),
            ]);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.jump(index, pending);
                }
            });
            self.rail.append(&button);
            if focused == Some(index) {
                restore_focus = Some(button.clone());
            }
            buttons.push((index, button));
        }
        self.outline.set_visible(count > 0);
        *self.rail_buttons.borrow_mut() = buttons;
        drop(turns);
        self.fit_rail();
        if let Some(button) = restore_focus {
            button.grab_focus();
        }
        self.highlight_rail();
    }

    fn fit_rail(&self) {
        let show = !self.rail_buttons.borrow().is_empty() && self.root.width() >= RAIL_MIN_WIDTH;
        if self.track.is_visible() != show {
            self.track.set_visible(show);
        }
    }

    /// Shows the rail at full strength briefly after the reader scrolls.
    fn wake_rail(self: &Rc<Self>) {
        self.rail.add_css_class("active");
        if let Some(source) = self.rail_fade.take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(Duration::from_millis(1200), move || {
            if let Some(view) = weak.upgrade() {
                view.rail_fade.take();
                view.rail.remove_css_class("active");
            }
        });
        *self.rail_fade.borrow_mut() = Some(source);
    }

    fn preview(&self, index: usize) -> Option<String> {
        let turns = self.turns.try_borrow().ok()?;
        let turn = turns.get(index)?;
        // The rail finds a message by what was asked; the answer stays in the conversation.
        let prompt = glib::markup_escape_text(&excerpt(prompt_text(&turn.prompts[0]), 300));
        Some(format!("<b>{prompt}</b>"))
    }

    fn active_turn(&self, turns: &[Turn]) -> Option<usize> {
        // A jump's target outlives a replay that removed its turn; the rail has no button for it.
        if let Some(target) = self
            .jump_target
            .get()
            .filter(|target| *target < turns.len())
        {
            return Some(target);
        }
        if self.follow.get() {
            return turns.len().checked_sub(1);
        }
        let position = self.scroller.vadjustment().value();
        turns
            .iter()
            .enumerate()
            .skip(self.first.get())
            .rfind(|(_, turn)| {
                self.turn_bounds(turn)
                    .is_some_and(|(top, _)| top <= position + 8.0)
            })
            .map(|(index, _)| index)
            .or_else(|| (self.first.get() < turns.len()).then_some(self.first.get()))
    }

    fn turn_bounds(&self, turn: &Turn) -> Option<(f64, f64)> {
        let bounds = turn.root.compute_bounds(&self.history)?;
        let top = f64::from(bounds.y()) + f64::from(self.history.margin_top());
        Some((top, top + f64::from(bounds.height())))
    }

    fn highlight_rail(self: &Rc<Self>) {
        let Ok(turns) = self.turns.try_borrow() else {
            return;
        };
        let active = self.active_turn(&turns);
        let Ok(buttons) = self.rail_buttons.try_borrow() else {
            return;
        };
        if active.is_some_and(|active| !buttons.iter().any(|(index, _)| active == *index)) {
            drop(buttons);
            drop(turns);
            self.build_rail();
            return;
        }
        let adjustment = self.scroller.vadjustment();
        let top = adjustment.value();
        let bottom = top + adjustment.page_size();
        for (index, button) in buttons.iter() {
            let turn = &turns[*index];
            let visible = *index >= self.first.get()
                && self
                    .turn_bounds(turn)
                    .is_some_and(|(start, end)| end > top && start < bottom);
            for (class, enabled) in [
                ("current", Some(*index) == active),
                ("in-view", visible),
                (
                    "turn-focused",
                    turn.root
                        .state_flags()
                        .contains(gtk::StateFlags::FOCUS_WITHIN),
                ),
            ] {
                if enabled {
                    button.add_css_class(class);
                } else {
                    button.remove_css_class(class);
                }
            }
        }
    }
}

fn clear(box_: &gtk::Box) {
    while let Some(widget) = box_.first_child() {
        box_.remove(&widget);
    }
}

fn receipt(card: &gtk::Box, result: &str, answers: &[String], base: &std::path::Path) {
    if let Some(actions) = card.last_child() {
        card.remove(&actions);
    }
    // The chosen options stay in sight, answered or skipped, and can no longer change.
    let mut stack = vec![card.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = stack.pop() {
        if widget.is::<gtk::CheckButton>() {
            widget.set_sensitive(false);
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            stack.push(next);
        }
    }
    let mut answers = answers.iter();
    let mut child = card.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if widget.is::<gtk::Entry>() {
            if let Some(answer) = answers.next() {
                card.insert_child_after(&markdown::message(answer, base), Some(&widget));
            }
            card.remove(&widget);
        } else if widget.is::<gtk::DropDown>() {
            card.remove(&widget);
        }
    }
    let result = text_label(result);
    result.add_css_class("dim-label");
    card.append(&result);
}

/// The text on one line, up to `limit` characters.
fn excerpt(text: &str, limit: usize) -> String {
    let mut words = String::new();
    for word in text.split_whitespace() {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
        if words.len() > limit * 4 {
            break;
        }
    }
    match words.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words,
    }
}

fn preview(text: &str, limit: usize) -> String {
    let first = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    first.chars().take(limit).collect()
}

/// A flat icon button in a changed file's row.
fn change_button(icon: &str, label: &str, clicked: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button.connect_clicked(clicked);
    button
}

/// A changed file as an `@` mention: relative to the chat folder when it lies inside it.
fn file_mention(path: &str, base: &std::path::Path) -> String {
    std::path::Path::new(path).strip_prefix(base).map_or_else(
        |_| path.to_owned(),
        |relative| relative.display().to_string(),
    )
}

/// Asks before taking a turn's edits back out of `path`, then says how it went.
fn confirm_undo(button: &gtk::Button, path: &std::path::Path, diffs: Vec<String>) {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into(),
    );
    let dialog = adw::AlertDialog::new(
        Some(&format!("Undo the changes to {name}?")),
        Some("This takes this turn's edits back out of the file. Changes made to other parts of it stay."),
    );
    dialog.add_responses(&[("cancel", "Cancel"), ("undo", "Undo Changes")]);
    dialog.set_response_appearance("undo", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let path = path.to_owned();
    let weak = button.downgrade();
    dialog.connect_response(None, move |_, response| {
        if response != "undo" {
            return;
        }
        let diffs: Vec<&str> = diffs.iter().map(String::as_str).collect();
        let result = undo::undo_file(&path, &diffs);
        let Some(button) = weak.upgrade() else { return };
        match result {
            Ok(()) => {
                button.set_sensitive(false);
                button.set_tooltip_text(Some("Changes undone"));
            }
            Err(error) => {
                let failed =
                    adw::AlertDialog::new(Some("Could not undo the changes"), Some(&error));
                failed.add_response("close", "Close");
                failed.present(Some(&button));
            }
        }
    });
    dialog.present(Some(button));
}

fn diff_label(diff: &str) -> String {
    match diff_counts(diff) {
        Some((added, removed)) => format!("Diff · +{added} −{removed}"),
        None => "Partial diff".into(),
    }
}

fn diff_counts(diff: &str) -> Option<(usize, usize)> {
    if diff.is_empty() || diff.contains("\n… (truncated)") {
        return None;
    }
    // File headers such as `--- a/x` come only before a diff's first hunk; after it, every
    // marked line is content, even one that itself starts with `--` or `++`.
    let has_hunks = diff.lines().any(|line| line.starts_with("@@"));
    let (mut added, mut removed, mut in_hunk) = (0, 0, !has_hunks);
    for line in diff.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if !has_hunks && line == "--- /dev/null" {
            // The header of an empty file made, saved without a hunk.
        } else if in_hunk && line.starts_with('+') {
            added += 1;
        } else if in_hunk && line.starts_with('-') {
            removed += 1;
        }
    }
    Some((added, removed))
}

fn distance_to_end(adjustment: &gtk::Adjustment) -> f64 {
    adjustment.upper() - adjustment.value() - adjustment.page_size()
}

fn rail_indices(count: usize, active: Option<usize>, focused: Option<usize>) -> Vec<usize> {
    if count <= RAIL_LIMIT {
        return (0..count).collect();
    }
    let mut indices: Vec<_> = (0..RAIL_LIMIT)
        .map(|slot| slot * (count - 1) / (RAIL_LIMIT - 1))
        .collect();
    for turn in [active, focused].into_iter().flatten() {
        if turn >= count || indices.contains(&turn) {
            continue;
        }
        let nearest = (1..RAIL_LIMIT - 1)
            .filter(|&slot| ![active, focused].contains(&Some(indices[slot])))
            .min_by_key(|&slot| indices[slot].abs_diff(turn))
            .unwrap();
        indices[nearest] = turn;
    }
    indices.sort_unstable();
    indices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_paces_large_updates_across_windows_but_never_starves_them() {
        let ms = Duration::from_millis;
        assert!(!defer_render(ms(180), ms(90), ms(32), true));
        assert!(defer_render(ms(20), ms(90), ms(32), true));
        assert!(!defer_render(ms(20), ms(90), ms(320), true));
        assert!(defer_render(ms(20), ms(90), ms(320), false));
        assert!(defer_render(ms(180), ms(5), ms(320), false));
        assert!(!defer_render(ms(20), ms(5), ms(750), false));
    }

    #[test]
    fn older_hosts_permission_choices_can_have_different_labels_and_order() {
        let mut prompt = Prompt {
            id: "request".into(),
            title: "Agent permission request".into(),
            detail: "Read sample.txt".into(),
            choices: vec!["Deny".into(), "Allow".into()],
            ..Default::default()
        };
        assert_eq!(allow_once(&prompt), Some((1, "Allow".into())));
        prompt.title = "Permissions request".into();
        prompt.choices = vec![
            "Allow for this session".into(),
            "Allow for this turn".into(),
            "Deny".into(),
        ];
        // More sandbox access for the rest of the turn is not a one-time allowance.
        assert_eq!(allow_once(&prompt), None);
        // A Cline follow-up can use the very same text for its title and buttons.
        prompt.title = "Allow this tool?".into();
        prompt.choices = vec!["Allow once".into(), "Deny".into()];
        prompt.detail.clear();
        assert_eq!(allow_once(&prompt), None);
    }

    /// A current Host's request is allowed once only by the choice it marks; labels that
    /// read as allowing, such as an ACP agent's own name for a rejecting option, are not.
    #[test]
    fn current_hosts_mark_the_only_choice_that_allows_once() {
        let mut prompt = Prompt {
            id: "request".into(),
            title: "Agent permission request".into(),
            detail: "Read sample.txt".into(),
            choices: vec!["Allow".into(), "Deny".into()],
            allow_marked: true,
            ..Default::default()
        };
        assert_eq!(allow_once(&prompt), None);
        prompt.title = "Allow Bash".into();
        prompt.choices = vec!["Allow once".into(), "Deny".into()];
        assert_eq!(allow_once(&prompt), None);
        prompt.allow_once = Some(0);
        assert_eq!(allow_once(&prompt), Some((0, "Allow once".into())));
        // The same unmarked request from an older Host is read by its labels.
        prompt.allow_once = None;
        prompt.allow_marked = false;
        assert_eq!(allow_once(&prompt), Some((0, "Allow once".into())));
    }

    #[test]
    fn diff_counts_count_content_lines_that_look_like_headers() {
        // Removing `-- note` and adding `++i;` are content lines inside a hunk.
        assert_eq!(diff_counts("@@\n--- note\n+++i;\n keep\n"), Some((1, 1)));
        // Headers before the first hunk are not counted.
        assert_eq!(
            diff_counts("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n"),
            Some((1, 1))
        );
        assert_eq!(diff_counts("-a\n+b\n+c"), Some((2, 1)));
        assert_eq!(diff_counts("@@\n-a\n… (truncated)"), None);
        assert_eq!(diff_counts("--- /dev/null\n"), Some((0, 0)));
    }

    #[test]
    fn only_long_messages_fold() {
        assert!(folded_text("short").is_none());
        let long = (1..=20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let folded = folded_text(&long).unwrap();
        assert!(folded.starts_with("line 1\n") && folded.ends_with("line 12…"));
        assert!(folded_text(&"x".repeat(1500)).unwrap().chars().count() == 1201);
    }

    #[test]
    fn token_counts_stay_short() {
        let shown: Vec<_> = [850, 4_321, 43_012, 1_250_000].map(tokens).into();
        assert_eq!(shown, ["850", "4.3k", "43k", "1.2M"]);
        assert_eq!(dollars(0.00562), "$0.0056");
        use chrono::TimeZone;
        let now = chrono::Local
            .with_ymd_and_hms(2026, 11, 28, 18, 0, 0)
            .unwrap();
        let today = chrono::Local
            .with_ymd_and_hms(2026, 11, 28, 9, 5, 0)
            .unwrap();
        let earlier = chrono::Local
            .with_ymd_and_hms(2026, 11, 27, 23, 59, 0)
            .unwrap();
        assert_eq!(sent_label(today, now), "09:05");
        assert_eq!(sent_label(earlier, now), "Nov 27, 23:59");
        assert_eq!(dollars(1.254), "$1.25");
    }

    fn work(id: &str, title: &str, read: bool) -> Work {
        Work {
            id: id.into(),
            title: title.into(),
            read,
            ..Default::default()
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn a_tail_counts_the_turns_left_out_and_asks_for_them() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        let begin = |prompt: &str| Record::Begin {
            prompt: prompt.into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        };
        let finished = || Record::Finished {
            verifications: Vec::new(),
            status: "Completed".into(),
            detail: None,
            elapsed: 1,
            checkpoint: None,
            start: None,
            spent: Some(flowmux_state::chat_history::Spent {
                input: 5,
                output: 1,
                cost: None,
            }),
        };
        let records = vec![
            begin("third"),
            Record::Begin {
                prompt: "steer".into(),
                images: Vec::new(),
                steer: true,
                at: None,
                own: false,
            },
            finished(),
            begin("fourth"),
            finished(),
        ];
        let prepared = glib::MainContext::default().block_on(transcript.prepare(&records, 2));
        assert_eq!(transcript.turn_count(), 0);
        assert_eq!(prepared.0.len(), 2);
        transcript.replay_tail(records, prepared, None, 2, 2, Some((100, 10, None)));
        // The conversation counts its earlier turns, and its turns are counted from its start.
        assert_eq!(transcript.turn_count(), 4);
        assert_eq!(transcript.prompt_of(2).unwrap().text, "third");
        assert_eq!(transcript.prompt_of(3).unwrap().text, "fourth");
        assert_eq!(transcript.view.turns.borrow()[0].prompts[1].text, "steer");
        assert!(transcript.prompt_of(1).is_none());
        assert_eq!(transcript.session_spent(), Some((110, 12, None)));
        let asked = Rc::new(Cell::new(None));
        let seen = asked.clone();
        transcript.set_load_earlier(move |all| seen.set(Some(all)));
        assert!(transcript.view.older.is_visible());
        transcript.view.older.emit_clicked();
        assert_eq!(asked.get(), Some(false));
        // A whole replay has nothing left out.
        transcript.replay(vec![begin("one"), finished()], None);
        assert_eq!(transcript.turn_count(), 1);
        assert!(!transcript.view.older.is_visible());
    }

    /// A horizontal box searches widths for a child whose height depends on its width,
    /// reshaping that text dozens of times per measure: with long chats, showing a
    /// workspace again took over a second.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn wrapped_text_stays_out_of_horizontal_boxes() {
        fn walk(widget: &gtk::Widget, found: &mut Vec<String>) {
            if let Some(expander) = widget.downcast_ref::<gtk::Expander>() {
                expander.set_expanded(true);
            }
            let horizontal = widget
                .layout_manager()
                .and_downcast::<gtk::BoxLayout>()
                .is_some_and(|layout| layout.orientation() == gtk::Orientation::Horizontal);
            let name = |widget: &gtk::Widget| match widget.downcast_ref::<gtk::Label>() {
                Some(label) => format!("label {:.30?}", label.text()),
                None => format!("{} {:?}", widget.css_name(), widget.css_classes()),
            };
            let mut child = widget.first_child();
            while let Some(current) = child {
                if horizontal
                    && current.is_visible()
                    && current.request_mode() != gtk::SizeRequestMode::ConstantSize
                {
                    found.push(format!("{} > {}", name(widget), name(&current)));
                }
                walk(&current, found);
                child = current.next_sibling();
            }
        }
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        let long = "text ".repeat(40);
        transcript.begin(Message {
            text: long.clone(),
            ..Message::default()
        });
        transcript.work(work("a", &format!("Command · {}", "x".repeat(150)), false));
        let items: String = (1..=12).map(|n| format!("{n}. item {long}\n")).collect();
        transcript.text(
            "answer".into(),
            TextKind::Answer,
            format!(
                "{items}\n- one\n  - nested {long}\n- [x] done {long}\n\n> quoted {long}\n\n\
                 | a | b |\n|---|---|\n| {long} | c |\n\n```rust\nlet x = 1;\n```"
            ),
            false,
        );
        transcript.prompt(Prompt {
            id: "1".into(),
            title: "Allow the command?".into(),
            detail: long.clone(),
            choices: vec!["Allow once".into(), "Decline".into()],
            ..Default::default()
        });
        let mut changed = work("c", "File changes", false);
        changed.changes.push(Change {
            path: "src/main.rs".into(),
            diff: "+added\n-removed".into(),
        });
        transcript.work(changed);
        transcript.finish("Completed", None, 3);
        transcript.begin_own(Message {
            text: long.clone(),
            ..Message::default()
        });
        transcript.finish("Completed", None, 1);
        // Outside the conversation the scroller ends the search: it measures it at one width.
        let mut found = Vec::new();
        walk(transcript.view.history.upcast_ref(), &mut found);
        assert!(found.is_empty(), "{found:#?}");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn transcript_reflows_long_rows_instead_of_widening() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message {
            text: "word ".repeat(200),
            ..Message::default()
        });
        let long = format!("Command · {}", "x".repeat(150));
        transcript.work(work("a", &long, false));
        transcript.work(work("b", "Read · cat README.md", true));
        transcript.text(
            "answer".into(),
            TextKind::Answer,
            format!("Done.\n\n```rust\n{}\n```", "let value = 1; ".repeat(40)),
            false,
        );
        transcript.prompt(Prompt {
            id: "1".into(),
            title: "Allow the command?".into(),
            detail: long.clone(),
            choices: vec![
                "Allow once".into(),
                "Allow for this session".into(),
                "Decline".into(),
            ],
            allow_marked: true,
            ..Default::default()
        });
        let mut changed = work("c", "File changes", false);
        changed.changes.push(Change {
            path: format!("{}/file.rs", "deeply/nested".repeat(12)),
            diff: "+added\n-removed".into(),
        });
        transcript.work(changed);
        transcript.finish("Completed", None, 3);
        let (minimum, ..) = transcript
            .view
            .history
            .measure(gtk::Orientation::Horizontal, -1);
        assert!(minimum < 240, "transcript minimum width {minimum}");

        // Both tool calls share one summary row; the edit started a new row after the prompt.
        let turns = transcript.view.turns.borrow();
        // The changed files show with the answer, each diff closed.
        let changed = turns[0]
            .summary
            .first_child()
            .and_downcast::<gtk::Expander>()
            .unwrap();
        assert!(changed.is_expanded());
        let diff = changed
            .child()
            .and_then(|list| list.last_child())
            .and_then(|item| item.last_child())
            .and_downcast::<gtk::Expander>()
            .unwrap();
        assert!(!diff.is_expanded());
        let groups = turns[0]
            .runs
            .iter()
            .filter(|run| run.group.is_some())
            .count();
        assert_eq!(groups, 1);
        assert_eq!(turns[0].run_title(0), "1 read · 1 command");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn showing_the_latest_follows_the_conversation_again() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        transcript.finish("Completed", None, 1);
        // A reader scrolled up is told of a new message and stays in place.
        transcript.view.follow.set(false);
        transcript.begin(Message::default());
        assert!(transcript.view.latest.has_css_class("unread"));
        transcript.show_latest();
        assert!(transcript.view.follow.get());
        assert!(!transcript.view.latest.has_css_class("unread"));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn a_conversation_longer_than_the_pane_shows_code_at_its_height() {
        fn code(widget: &gtk::Widget, found: &mut Vec<gtk::ScrolledWindow>) {
            if let Some(scroller) = widget.downcast_ref::<gtk::ScrolledWindow>() {
                if scroller
                    .child()
                    .is_some_and(|child| child.is::<gtk::TextView>())
                {
                    found.push(scroller.clone());
                }
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                code(&widget, found);
                child = widget.next_sibling();
            }
        }
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        let long = format!(
            "{}```yaml\n{}```",
            "Line.\n\n".repeat(40),
            "key: value\n".repeat(10)
        );
        transcript.text("answer".into(), TextKind::Answer, long.clone(), false);
        transcript.finish("Completed", None, 1);
        // A plan taller than its card scrolls inside it.
        transcript.begin(Message::default());
        transcript.prompt(Prompt {
            id: "1".into(),
            title: "Ready to code?".into(),
            detail: long,
            choices: vec!["Approve".into()],
            markdown: true,
            allow_marked: true,
            ..Default::default()
        });
        let mut blocks = Vec::new();
        code(transcript.view.history.upcast_ref(), &mut blocks);
        assert_eq!(blocks.len(), 2);
        // A text view learns its lines' heights in idle time.
        let context = glib::MainContext::default();
        while context.iteration(false) {}
        let scroller = &transcript.view.scroller;
        scroller.measure(gtk::Orientation::Horizontal, -1);
        scroller.allocate(480, 200, -1, None);
        for block in blocks {
            let (_, natural, ..) = block.measure(gtk::Orientation::Vertical, -1);
            assert!(natural > 100, "ten lines measured {natural}px");
            assert_eq!(block.height(), natural);
        }
    }

    /// A chat in a hidden tab draws streamed text only once the tab shows again.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn a_hidden_chat_draws_streamed_text_when_shown() {
        fn shows(widget: &gtk::Widget, text: &str) -> bool {
            if widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label().contains(text))
            {
                return true;
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if shows(&widget, text) {
                    return true;
                }
                child = widget.next_sibling();
            }
            false
        }
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        let stack = gtk::Stack::new();
        stack.add_named(&transcript.root, Some("chat"));
        stack.add_named(&gtk::Label::new(Some("other tab")), Some("other"));
        let window = gtk::Window::builder().child(&stack).build();
        window.present();
        stack.set_visible_child_name("other");
        let context = glib::MainContext::default();
        let wait_for = |ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready() && Instant::now() < deadline {
                context.iteration(false);
            }
            assert!(ready());
        };
        // Leave the previous map's idle callback pending across this tab switch.
        assert!(!transcript.view.history.is_mapped());
        transcript.begin(Message::default());
        transcript.text("a".into(), TextKind::Answer, "Hidden words".into(), true);
        transcript.flush_text();
        wait_for(&|| !transcript.view.text_flush_scheduled.get());
        let history = transcript.view.history.upcast_ref();
        assert!(!shows(history, "Hidden words"));
        stack.set_visible_child_name("chat");
        wait_for(&|| shows(history, "Hidden words"));
        // A pending render during typing must not hold back the completed answer.
        note_input();
        transcript.text("a".into(), TextKind::Answer, " long".repeat(900), true);
        transcript.flush_text();
        transcript.text("a".into(), TextKind::Answer, " final words".into(), true);
        transcript.finish("Completed", None, 1);
        assert!(shows(history, "final words"));
        window.destroy();
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn a_streaming_code_block_keeps_its_height() {
        fn copy(widget: &gtk::Widget, found: &mut Vec<gtk::Button>) {
            if widget.tooltip_text().as_deref() == Some("Copy code") {
                found.extend(widget.clone().downcast::<gtk::Button>());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                copy(&widget, found);
                child = widget.next_sibling();
            }
        }
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        let context = glib::MainContext::default();
        // The transcript's height in the frame after `text` arrives, then once idle work is done.
        let heights = |id: &str, text: String| {
            transcript.text(id.into(), TextKind::Answer, text, true);
            if let Some(turn) = transcript.view.turns.borrow_mut().last_mut() {
                turn.flush(false, &transcript.view.base);
            }
            let scroller = &transcript.view.scroller;
            let frame = || {
                scroller.measure(gtk::Orientation::Horizontal, -1);
                scroller.allocate(480, 200, -1, None);
                transcript.view.history.height()
            };
            let drawn = frame();
            // A text view learns its lines' heights in idle time.
            for _ in 0..3 {
                while context.iteration(false) {}
                frame();
            }
            (drawn, frame())
        };
        for (id, lead, indent) in [
            ("plain", "Run:\n\n", ""),
            ("listed", "1. Run:\n\n   ", "   "),
        ] {
            let line = |word: &str| format!("{indent}echo {word}\n");
            let (_, mut settled) =
                heights(id, format!("{lead}```bash\n{}", line("one").repeat(10)));
            for text in [
                line("two"),
                line("three"),
                format!("{indent}```\n\nDone.\n"),
            ] {
                let (drawn, after) = heights(id, text);
                assert!(drawn >= settled, "{id}: {settled}px fell to {drawn}px");
                assert!(after > settled, "{id}: {settled}px stayed {after}px");
                settled = after;
            }
        }
        // Copy takes the code as it is now, not as it was when the block first showed.
        let mut buttons = Vec::new();
        copy(transcript.view.history.upcast_ref(), &mut buttons);
        assert_eq!(buttons.len(), 2);
        for (button, indent) in buttons.iter().zip(["", "   "]) {
            button.emit_clicked();
            let copied = button.clipboard().content().unwrap();
            assert_eq!(
                copied.value(String::static_type()).unwrap().get::<String>(),
                Ok(format!("{}echo two\necho three\n", "echo one\n".repeat(10))),
                "{indent:?}"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn finished_turn_folds_its_tools_and_keeps_the_text_between_them() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        transcript.text("first".into(), TextKind::Answer, "Checking.".into(), false);
        transcript.work(work("a", "Command · ls", false));
        transcript.text("last".into(), TextKind::Answer, "Done.".into(), false);
        transcript.finish("Completed", None, 90);
        {
            let turns = transcript.view.turns.borrow();
            let activity = &turns[0].activity;
            assert_eq!(activity.label().as_deref(), Some("Completed · 1m 30s"));
            // The turn's time stays below its response.
            assert_eq!(
                turns[0].root.last_child().as_ref(),
                Some(activity.upcast_ref())
            );
        }
        let visible = |key: &str| {
            let turns = transcript.view.turns.borrow();
            match turns[0].rows.get(key) {
                Some(Row::Text(row)) => row.root.is_visible(),
                Some(Row::Work(row)) => row.root.is_visible(),
                None => panic!("missing {key}"),
            }
        };
        assert!(visible("text:first"));
        assert!(visible("text:last"));
        assert!(!visible("work:a"));
        transcript.view.turns.borrow()[0].activity.set_active(true);
        assert!(visible("work:a"));
    }

    /// A short message's bubble is as wide as its words; a long one stops at the maximum.
    /// A prompt's choices sit side by side when they fit and wrap in a narrow chat.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn prompt_choices_sit_side_by_side() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message {
            text: "Go".into(),
            ..Message::default()
        });
        transcript.prompt(Prompt {
            id: "1".into(),
            title: "Allow AskUserQuestion".into(),
            choices: vec!["Allow once".into(), "Always allow".into(), "Deny".into()],
            allow_marked: true,
            ..Default::default()
        });
        let turns = transcript.view.turns.borrow();
        let actions = turns[0].pending["1"]
            .card
            .last_child()
            .and_downcast::<gtk::FlowBox>()
            .unwrap();
        let widths: Vec<_> = (0..3)
            .map(|index| {
                let choice = actions.child_at_index(index).unwrap();
                choice.measure(gtk::Orientation::Horizontal, -1).1
            })
            .collect();
        let (minimum, natural, ..) = actions.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            natural >= widths.iter().sum::<i32>(),
            "{natural} for {widths:?}"
        );
        assert!(
            minimum <= *widths.iter().max().unwrap(),
            "{minimum} for {widths:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn message_bubbles_fit_short_text() {
        adw::init().unwrap();
        let width = |text: &str| {
            bubble(text, &std::env::temp_dir())
                .measure(gtk::Orientation::Horizontal, -1)
                .1
        };
        assert!(width("hi") < 200, "{}", width("hi"));
        let long = width(&"word ".repeat(300));
        assert!((560..700).contains(&long), "{long}");
    }

    /// An older Agent Host streamed Claude's answer at block 1 and repeated it whole at
    /// block 0, where the reasoning summary streamed; the answer shows once, apart from it.
    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn claude_text_repeated_under_another_block_shows_once() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        let long = "x".repeat(TEXT_LIMIT + 1);
        for (id, kind, text, append) in [
            ("msg_1:0", TextKind::Reasoning, "Adding.", true),
            ("msg_1:1", TextKind::Answer, "It is ", true),
            ("msg_1:1", TextKind::Answer, "391.", true),
            ("msg_1:0", TextKind::Reasoning, "Adding.", false),
            ("msg_1:0", TextKind::Answer, "It is 391.", false),
            // A streamed answer past the limit keeps its start.
            ("msg_3:1", TextKind::Answer, &long, true),
            ("msg_3:0", TextKind::Answer, &long, false),
            // Another message saying the same is still its own row.
            ("msg_2:0", TextKind::Answer, "It is 391.", false),
        ] {
            transcript.text(id.into(), kind, text.into(), append);
        }
        transcript.finish("Completed", None, 1);
        let turns = transcript.view.turns.borrow();
        let mut rows: Vec<_> = turns[0]
            .rows
            .iter()
            .filter_map(|(key, row)| match row {
                Row::Text(row) => {
                    Some((key.as_str(), row.kind, &row.text[..row.text.len().min(10)]))
                }
                Row::Work(_) => None,
            })
            .collect();
        rows.sort_by_key(|(key, ..)| *key);
        assert_eq!(
            rows,
            [
                ("text:msg_1:0", TextKind::Reasoning, "Adding."),
                ("text:msg_1:1", TextKind::Answer, "It is 391."),
                ("text:msg_2:0", TextKind::Answer, "It is 391."),
                ("text:msg_3:1", TextKind::Answer, "xxxxxxxxxx"),
            ]
        );
    }

    #[test]
    fn subagent_labels_read_like_their_names() {
        assert_eq!(duration_label(Duration::from_millis(4_187)), "4s");
        assert_eq!(duration_label(Duration::from_secs(184)), "3m 4s");
        assert_eq!(duration_label(Duration::from_secs(3_723)), "1h 2m 3s");
        assert_eq!(token_label(999), "999");
        assert_eq!(token_label(34_558), "34.6k");
        assert_eq!(token_label(1_250_000), "1.2M");
        assert_eq!(kind_label("general-purpose"), "General purpose");
        assert_eq!(kind_label("Explore"), "Explore");
        assert_eq!(
            kind_label("pr-review-toolkit:code-reviewer"),
            "Code reviewer"
        );
        assert_eq!(kind_label(""), "");
        assert_eq!(model_label("claude-haiku-5-5"), "Haiku 5.5");
        assert_eq!(model_label("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_label("gpt-5"), "gpt-5");
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn subagent_rows_show_state_totals_activity_and_reply() {
        use flowmux_state::chat_history::Subagent;
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        let agent = |id: &str, title: &str| {
            let mut work = work(id, title, false);
            work.running = true;
            work.agent = Some(Box::new(Subagent {
                kind: "general-purpose".into(),
                prompt: "Read a.txt".into(),
                ..Subagent::default()
            }));
            work
        };
        let mut first = agent("a", "Agent · Read a.txt");
        transcript.apply_work(first.clone());
        transcript.apply_work(agent("b", "Agent · List files"));
        assert!(!transcript.view.agents.is_visible());
        transcript.refresh_agents();
        assert_eq!(
            transcript.view.agents.label().as_deref(),
            Some("2 subagents working")
        );
        first.agent.as_mut().unwrap().activity = "Reading a.txt".into();
        first.agent.as_mut().unwrap().tokens = 24_447;
        transcript.work(first.clone());
        let title = |row: &WorkRow| {
            row.root
                .label_widget()
                .and_downcast::<gtk::Label>()
                .unwrap()
                .label()
                .to_string()
        };
        {
            let turns = transcript.view.turns.borrow();
            let Some(Row::Work(row)) = turns[0].rows.get("work:a") else {
                panic!("missing agent row");
            };
            assert_eq!(title(row), "Agent · Read a.txt · Working · 24.4k tokens");
            let parts = row.agent.as_ref().unwrap();
            assert!(parts.activity.is_visible() && parts.activity.label() == "Reading a.txt");
            assert!(!parts.report.is_visible() && !parts.stop.is_visible());
            assert_eq!(parts.facts.label(), "General purpose");
            assert_eq!(
                turns[0].run_title(0),
                "Kicked off 2 subagents · 2 working · 24.4k tokens"
            );
        }
        first.running = false;
        let done = first.agent.as_mut().unwrap();
        done.activity.clear();
        done.report = "hello".into();
        done.model = "claude-haiku-5-5".into();
        done.tool_uses = 1;
        done.duration_ms = 4_188;
        transcript.work(first);
        let mut second = agent("b", "Agent · List files");
        second.running = false;
        second.agent.as_mut().unwrap().stopped = true;
        transcript.work(second);
        let turns = transcript.view.turns.borrow();
        let Some(Row::Work(row)) = turns[0].rows.get("work:a") else {
            panic!("missing agent row");
        };
        assert_eq!(
            title(row),
            "Agent · Read a.txt · Completed · 4s · 24.4k tokens"
        );
        let parts = row.agent.as_ref().unwrap();
        assert!(!parts.activity.is_visible() && parts.report.is_visible());
        assert_eq!(
            parts.facts.label(),
            "General purpose · Haiku 5.5 · 1 tool use"
        );
        assert_eq!(
            turns[0].run_title(0),
            "Ran 2 subagents · 1 stopped · 4s · 24.4k tokens"
        );
        let Some(Row::Work(stopped)) = turns[0].rows.get("work:b") else {
            panic!("missing agent row");
        };
        assert!(title(stopped).starts_with("Agent · List files · Stopped"));
        assert_eq!(
            stopped
                .agent
                .as_ref()
                .unwrap()
                .shown_report
                .borrow()
                .as_deref(),
            Some("Stopped before replying.")
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn subagent_rows_nest_under_their_agent_call() {
        adw::init().unwrap();
        let transcript = Transcript::new(std::env::temp_dir(), flowmux_core::SurfaceId::new());
        transcript.begin(Message::default());
        let mut agent = work("agent", "Agent · Find callers", false);
        agent.running = true;
        transcript.work(agent);
        let mut read = work("read", "Tool · Grep", true);
        read.parent = Some("agent".into());
        transcript.work(read);
        transcript.work(work("after", "Command · ls", false));
        {
            let turns = transcript.view.turns.borrow();
            let Some(Row::Work(row)) = turns[0].rows.get("work:agent") else {
                panic!("missing agent row");
            };
            assert_eq!(row.nested, ["work:read"]);
            assert_eq!(
                row.root
                    .label_widget()
                    .and_downcast::<gtk::Label>()
                    .unwrap()
                    .label()
                    .as_str(),
                "Running · Agent · Find callers · 1 read"
            );
            // The child stays out of the turn's tool runs.
            assert_eq!(turns[0].runs[0].keys, ["work:agent", "work:after"]);
            assert_eq!(
                turns[0].run_title(0),
                "1 command · 1 agent · Running · Agent · Find callers"
            );
        }
        transcript.finish("Completed", None, 1);
        let turns = transcript.view.turns.borrow();
        let Some(Row::Work(row)) = turns[0].rows.get("work:agent") else {
            panic!("missing agent row");
        };
        assert_eq!(
            row.root
                .label_widget()
                .and_downcast::<gtk::Label>()
                .unwrap()
                .label()
                .as_str(),
            "Agent · Find callers · 1 read"
        );
        drop(turns);
        // A background agent keeps reporting into its own turn after the next one begins.
        transcript.begin(Message::default());
        let mut late = work("late", "Tool · Read", true);
        late.parent = Some("agent".into());
        transcript.work(late);
        // Its edit, done after the turn ended, joins that turn's changed files.
        let mut edit = work("edit", "Tool · Edit", false);
        edit.parent = Some("agent".into());
        edit.changes.push(Change {
            path: "main.rs".into(),
            diff: String::new(),
        });
        transcript.work(edit);
        let turns = transcript.view.turns.borrow();
        assert!(turns[0].rows.contains_key("work:late"));
        assert!(turns[1].rows.is_empty());
        let heading = turns[0]
            .summary
            .first_child()
            .and_downcast::<gtk::Expander>()
            .and_then(|summary| summary.label_widget())
            .and_downcast::<gtk::Label>()
            .unwrap();
        assert_eq!(heading.label(), "Changed files · 1");
    }

    #[test]
    fn rail_retains_endpoints_and_the_active_prompt() {
        let indices = rail_indices(200, Some(87), Some(88));
        assert_eq!(indices.len(), RAIL_LIMIT);
        assert_eq!(indices.first(), Some(&0));
        assert_eq!(indices.last(), Some(&199));
        assert!(indices.contains(&87));
        assert!(indices.contains(&88));
    }
}
