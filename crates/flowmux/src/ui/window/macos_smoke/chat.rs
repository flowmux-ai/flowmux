// SPDX-License-Identifier: GPL-3.0-or-later
//! Native checks of a chat tab, using a fake ACP agent.
use super::*;
use crate::ui::chat_runtime::{Catalog, Provider, Settings};

/// A minimal ACP agent: it starts a session, and a prompt keeps its turn running.
const FAKE_ACP_AGENT: &str = r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message or "method" not in message or message["method"] == "session/prompt":
        continue
    result = {"initialize": {"protocolVersion": 1}, "session/new": {"sessionId": "smoke"}}.get(message["method"])
    reply = {"jsonrpc": "2.0", "id": message["id"]}
    if result is None:
        reply["error"] = {"code": -32601, "message": "unsupported"}
    else:
        reply["result"] = result
    print(json.dumps(reply), flush=True)
"#;

pub(super) async fn check(controller: &WindowController, pane: PaneId, root: &std::path::Path) {
    println!("MACOS_CHAT_START");
    let bin = root.join("chat-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agent = bin.join("gemini");
    std::fs::write(&agent, FAKE_ACP_AGENT).unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::set_var("PATH", std::env::join_paths(paths).unwrap());

    let chat = controller
        .add_chat_surface(pane, Provider::Gemini.name().into(), root.into(), None)
        .await
        .expect("chat tab");
    chat.connect_started(Catalog::default(), Settings::default());
    wait_for_paint(&chat.root).await;
    // GTK's 72 DPI would otherwise make chat text smaller than on Linux.
    let composer = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .expect("composer");
    let font = composer
        .pango_context()
        .font_description()
        .expect("composer font");
    let system = gtk::Settings::default()
        .and_then(|settings| settings.gtk_font_name())
        .map(|name| gtk::pango::FontDescription::from_string(&name))
        .expect("system font");
    assert!(font.is_size_absolute());
    let expected = system.size() as f64 / gtk::pango::SCALE as f64 * 1.1;
    assert!(
        (font.size() as f64 / gtk::pango::SCALE as f64 - expected).abs() < 0.05,
        "{font}"
    );
    println!("MACOS_CHAT_TEXT_SIZE_OK");
    // Every icon the chat uses must resolve without a desktop icon theme.
    {
        let theme = gtk::IconTheme::for_display(&chat.root.display());
        for name in [
            "content-loading-symbolic",
            "document-edit-symbolic",
            "document-open-symbolic",
            "edit-copy-symbolic",
            "go-bottom-symbolic",
            "go-up-symbolic",
            "mail-send-symbolic",
            "media-playback-stop-symbolic",
            "network-transmit-receive-symbolic",
            "object-select-symbolic",
            "user-trash-symbolic",
            "view-fullscreen-symbolic",
            "view-list-symbolic",
            "window-close-symbolic",
            "zoom-in-symbolic",
            "zoom-out-symbolic",
        ] {
            assert!(theme.has_icon(name), "missing chat icon {name}");
        }
    }
    println!("MACOS_CHAT_ICONS_OK");

    // The settings button starts with this chat's agent icon.
    let settings = find(chat.root.upcast_ref(), &|widget| {
        widget.is::<gtk::MenuButton>() && widget.tooltip_text().as_deref() == Some("Chat settings")
    })
    .expect("chat settings button");
    let icon = find(&settings, &|widget| widget.is::<gtk::Image>())
        .and_downcast::<gtk::Image>()
        .expect("agent icon");
    let name = crate::builtin_icons::agent_icon_name(Provider::Gemini.name());
    assert_eq!(icon.icon_name().as_deref(), Some(name));
    assert!(gtk::IconTheme::for_display(&icon.display()).has_icon(name));
    println!("MACOS_CHAT_AGENT_ICON_OK");

    // Context use shows right of the settings button once the agent reports it.
    let gauge = settings.next_sibling().expect("context gauge");
    assert!(!gauge.is_visible());
    chat.handle_for_test(crate::ui::chat_runtime::Event::Usage {
        used: 40_642,
        window: 1_000_000,
    });
    wait_until("settings button shown", || settings.is_mapped()).await;
    wait_for_paint(&gauge).await;
    let percent = find(&gauge, &|widget| widget.is::<gtk::Label>())
        .and_downcast::<gtk::Label>()
        .expect("context percentage");
    assert_eq!(percent.label(), "4%");
    assert_eq!(
        gauge.tooltip_text().as_deref(),
        Some("Context: 41k of 1M tokens")
    );
    let button = settings.compute_bounds(&chat.root).unwrap();
    let bounds = gauge.compute_bounds(&chat.root).unwrap();
    let gap = bounds.x() - (button.x() + button.width());
    assert!((6.0..=16.0).contains(&gap), "gap {gap}");
    // The settings button and Send keep clear of the composer's rounded border.
    let input = settings.parent().and_then(|row| row.parent()).unwrap();
    let frame = input.compute_bounds(&chat.root).unwrap();
    let send = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-send"
    })
    .expect("Send button");
    let sent = send.compute_bounds(&chat.root).unwrap();
    let start = button.x() - frame.x();
    let end = frame.x() + frame.width() - (sent.x() + sent.width());
    assert!(start >= 10.0 && end >= 10.0, "insets {start} {end}");
    if let Some(path) = std::env::var_os("FLOWMUX_CHAT_SMOKE_SNAPSHOT") {
        let row = input;
        let paintable = gtk::WidgetPaintable::new(Some(&row));
        let snapshot = gtk::Snapshot::new();
        snapshot.append_color(
            &gtk::gdk::RGBA::new(0.12, 0.12, 0.14, 1.0),
            &gtk::graphene::Rect::new(0.0, 0.0, row.width() as f32, row.height() as f32),
        );
        paintable.snapshot(&snapshot, row.width() as f64, row.height() as f64);
        let node = snapshot.to_node().unwrap();
        let renderer = row.native().unwrap().renderer().unwrap();
        renderer
            .render_texture(node, None)
            .save_to_png(path)
            .unwrap();
    }
    println!("MACOS_CHAT_CONTEXT_GAUGE_OK");

    // A wide window widens the conversation; the composer keeps its reading width.
    let (width, height) = controller.window.default_size();
    controller.window.set_default_size(1800, 900);
    wait_until("wide chat", || chat.root.width() > 1400).await;
    // The conversation column holds the "Show earlier messages" button.
    let history = find_button(chat.root.upcast_ref(), "Show earlier messages")
        .and_then(|button| button.parent())
        .expect("conversation column");
    wait_until("conversation follows the chat width", || {
        history.width() > 1200
    })
    .await;
    // 1.3 times the former 840sp composer.
    let max = crate::ui::chat_pane::composer_max_width_px();
    let former = adw::LengthUnit::Sp.to_px(840.0, gtk::Settings::default().as_ref()) as i32;
    assert!(
        composer.width() > former && composer.width() <= max,
        "composer {}",
        composer.width()
    );
    println!("MACOS_CHAT_WIDE_CONVERSATION_OK");

    // Narrower than 0.7 of the composer's maximum width, the conversation scrolls sideways.
    let min = (max as f64 * 0.7).round() as i32;
    assert_eq!(crate::ui::chat_pane::conversation_min_width_px(), min);
    controller.window.set_default_size(600, 900);
    wait_until("narrow chat", || chat.root.width() < min).await;
    let scroller = history
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("conversation scroller");
    wait_until("conversation keeps its minimum width", || {
        history.width() + history.margin_start() + history.margin_end() == min
            && scroller.hadjustment().upper() > scroller.hadjustment().page_size()
    })
    .await;
    // Text scaling widens the composer, and an open chat's minimum follows it.
    let settings = gtk::Settings::default().unwrap();
    let dpi = settings.gtk_xft_dpi();
    settings.set_gtk_xft_dpi(dpi * 4 / 3);
    let scaled = crate::ui::chat_pane::conversation_min_width_px();
    assert!(scaled > min, "{scaled} <= {min}");
    wait_until("minimum follows text scaling", || {
        history.width() + history.margin_start() + history.margin_end() == scaled
    })
    .await;
    settings.set_gtk_xft_dpi(dpi);
    wait_until("minimum restored", || {
        history.width() + history.margin_start() + history.margin_end() == min
    })
    .await;
    // Between that and the composer's maximum width it still reflows.
    let chrome = 600 - chat.root.width();
    let between = (min + max) / 2;
    controller.window.set_default_size(between + chrome, 900);
    wait_until("chat between the limits", || {
        (min + 20..max - 20).contains(&chat.root.width())
    })
    .await;
    wait_until("conversation reflows without scrolling", || {
        scroller.hadjustment().upper() <= scroller.hadjustment().page_size()
    })
    .await;
    controller.window.set_default_size(width, height);
    println!("MACOS_CHAT_NARROW_SCROLL_OK");

    // Copy message puts the prompt on the system pasteboard other apps read.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Copied prompt".into(),
                images: Vec::new(),
                steer: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "Answer text".into(),
                append: false,
            },
            flowmux_state::chat_history::Record::Finished {
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
            },
        ],
        busy: false,
        native_id: None,
        settings: Settings::default(),
    });
    let saved = pasteboard_text();
    let copy = find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Copy message")
    })
    .and_downcast::<gtk::Button>()
    .expect("Copy message button");
    copy.emit_clicked();
    wait_until("copied message on the pasteboard", || {
        pasteboard_text().as_deref() == Some("Copied prompt")
    })
    .await;
    // Another app reads it while this one keeps running its main loop.
    let (sent, pasted) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let output = std::process::Command::new("pbpaste").output().unwrap();
        let _ = sent.send(String::from_utf8_lossy(&output.stdout).into_owned());
    });
    let mut other_app = None;
    wait_until("another app pastes the copied message", || {
        other_app = other_app.take().or_else(|| pasted.try_recv().ok());
        other_app.is_some()
    })
    .await;
    assert_eq!(other_app.as_deref(), Some("Copied prompt"));
    println!("MACOS_CHAT_COPY_BUTTON_OK");

    // Cmd+C and Cmd+V run the window's Copy and Paste shortcuts before the chat
    // sees the keys; they must act on the chat, not on a hidden terminal.
    let window = &controller.window;
    assert!(window.has_action("copy") && window.has_action("paste"));
    let answer = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.is_selectable() && label.text() == "Answer text")
    })
    .and_downcast::<gtk::Label>()
    .expect("answer label");
    answer.grab_focus();
    answer.select_region(0, -1);
    gtk::gio::prelude::ActionGroupExt::activate_action(window, "copy", None);
    wait_until("selected answer on the pasteboard", || {
        pasteboard_text().as_deref() == Some("Answer text")
    })
    .await;
    let composer = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .and_downcast::<gtk::TextView>()
    .expect("composer");
    // GTK reads another app's copy once the app is activated, which this
    // window never is; the routing is what matters here.
    composer.clipboard().set_text("Pasted text");
    answer.grab_focus();
    gtk::gio::prelude::ActionGroupExt::activate_action(window, "paste", None);
    wait_until("paste reaches the composer", || {
        let buffer = composer.buffer();
        composer.is_focus()
            && buffer.text(&buffer.start_iter(), &buffer.end_iter(), false) == "Pasted text"
    })
    .await;
    gtk::gio::prelude::ActionGroupExt::activate_action(window, "paste", None);
    wait_until("paste into the focused composer", || {
        let buffer = composer.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false) == "Pasted textPasted text"
    })
    .await;
    composer.buffer().set_text("");
    if let Some(text) = saved {
        set_pasteboard_text(&text);
    }
    println!("MACOS_CHAT_CLIPBOARD_KEYS_OK");
    let first = only_chat(controller);
    wait_for_agents(controller, "connected chat listed as Ready", |agents| {
        agents == [(first, "Ready".to_string())]
    })
    .await;
    wait_until("Agents list shown", || {
        controller.sidebar.activity_panel_is_visible()
    })
    .await;
    println!("MACOS_CHAT_LISTED_READY");

    // Cancel keeps the conversation and its agent.
    let dialog = open_new_conversation_prompt(controller, &chat.root).await;
    dialog.close();
    wait_until("prompt closed", || {
        controller.window.visible_dialog().is_none()
    })
    .await;
    glib::timeout_future(Duration::from_millis(500)).await;
    assert_eq!(only_chat(controller), first);
    wait_for_agents(controller, "cancelled chat still listed", |agents| {
        agents == [(first, "Ready".to_string())]
    })
    .await;
    println!("MACOS_CHAT_NEW_CONVERSATION_CANCELLED");

    // Clear replaces the tab with a new conversation that is an agent too.
    let dialog = open_new_conversation_prompt(controller, &chat.root).await;
    dialog.emit_by_name::<()>("response", &[&"clear"]);
    dialog.close();
    wait_until("previous chat replaced", || {
        let registry = controller.pane_registry.borrow();
        registry.chats.len() == 1 && !registry.chats.contains_key(&first)
    })
    .await;
    let second = only_chat(controller);
    assert_eq!(
        controller.pane_registry.borrow().pane_for_surface(second),
        Some(pane)
    );
    wait_for_agents(controller, "new conversation listed as Ready", |agents| {
        agents == [(second, "Ready".to_string())]
    })
    .await;
    assert!(controller.sidebar.activity_panel_is_visible());
    println!("MACOS_CHAT_NEW_CONVERSATION_LISTED");

    // Send starts a turn; an empty composer then offers Stop, and typed text
    // reads Send again and joins the queue.
    let chat = controller.pane_registry.borrow().chats[&second].clone();
    let composer = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .and_downcast::<gtk::TextView>()
    .expect("composer");
    let send = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-send"
    })
    .and_downcast::<gtk::Button>()
    .expect("send button");
    let working = send
        .prev_sibling()
        .and_downcast::<gtk::Spinner>()
        .expect("spinner left of Send");
    assert!(!working.is_visible());
    composer.buffer().set_text("First message");
    wait_until("first Send", || {
        send.label().as_deref() == Some("Send") && send.is_sensitive()
    })
    .await;
    send.emit_clicked();
    wait_for_agents(controller, "running turn listed", |agents| {
        agents == [(second, "Working".to_string())]
    })
    .await;
    wait_until("spinner while the turn runs", || {
        working.is_mapped() && working.is_spinning()
    })
    .await;
    wait_until("Stop with an empty composer", || {
        send.icon_name().as_deref() == Some("media-playback-stop-symbolic")
    })
    .await;
    composer.buffer().set_text("Second message");
    wait_until("Send while the turn runs", || {
        send.label().as_deref() == Some("Send") && send.is_sensitive()
    })
    .await;
    send.emit_clicked();
    wait_until("second message queued", || {
        composer.buffer().char_count() == 0
            && find(chat.root.upcast_ref(), &|widget| {
                widget.is_mapped()
                    && widget
                        .downcast_ref::<gtk::Label>()
                        .is_some_and(|label| label.label().contains("Second message"))
            })
            .is_some()
    })
    .await;
    println!("MACOS_CHAT_SEND_LABEL_OK");

    // End the session so neither the agent nor the Agent Host outlives the smoke;
    // closing a tab alone keeps its chat running in the Host.
    find_button(chat.root.upcast_ref(), "End session")
        .expect("End session button")
        .emit_clicked();
    wait_for_agents(controller, "ended chat removed", |agents| agents.is_empty()).await;
    let agent_path = agent.to_string_lossy().into_owned();
    wait_until("fake agent exited", || {
        !std::process::Command::new("pgrep")
            .args(["-f", &agent_path])
            .output()
            .unwrap()
            .status
            .success()
    })
    .await;

    let (ack, rx) = oneshot::channel();
    controller
        .dispatch(GtkCommand::CloseSurface {
            pane,
            surface: second,
            ack,
        })
        .await;
    rx.await.unwrap().unwrap();
    wait_for_agents(controller, "closed chat removed", |agents| {
        agents.is_empty()
    })
    .await;
    println!("MACOS_CHAT_NEW_CONVERSATION_OK");
}

fn only_chat(controller: &WindowController) -> SurfaceId {
    let registry = controller.pane_registry.borrow();
    assert_eq!(registry.chats.len(), 1);
    *registry.chats.keys().next().unwrap()
}

async fn open_new_conversation_prompt(
    controller: &WindowController,
    chat: &gtk::Box,
) -> adw::AlertDialog {
    find_button(chat.upcast_ref(), "New conversation")
        .expect("New conversation button")
        .emit_clicked();
    wait_until("New conversation prompt", || {
        controller.window.visible_dialog().is_some()
    })
    .await;
    let dialog = controller
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .unwrap();
    assert_eq!(
        dialog.heading().as_deref(),
        Some("Start a new conversation?")
    );
    assert_eq!(dialog.response_label("clear"), "Clear");
    dialog
}

fn find_button(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if button.label().as_deref() == Some(label) {
            return Some(button.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(button) = find_button(&next, label) {
            return Some(button);
        }
        child = next.next_sibling();
    }
    None
}

/// The rows the Agents list shows, with their status text.
async fn wait_for_agents(
    controller: &WindowController,
    description: &str,
    ready: impl Fn(&[(SurfaceId, String)]) -> bool,
) {
    wait_until(description, || {
        ready(&controller.sidebar.activity_row_statuses())
    })
    .await;
}

fn find(widget: &gtk::Widget, matches: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    if matches(widget) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(found) = find(&next, matches) {
            return Some(found);
        }
        child = next.next_sibling();
    }
    None
}

/// The general pasteboard's text, as another app would paste it.
fn pasteboard_text() -> Option<String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    let pasteboard = NSPasteboard::generalPasteboard();
    unsafe { pasteboard.stringForType(NSPasteboardTypeString) }.map(|text| text.to_string())
}

fn set_pasteboard_text(text: &str) {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    unsafe {
        pasteboard.setString_forType(
            &objc2_foundation::NSString::from_str(text),
            NSPasteboardTypeString,
        )
    };
}
