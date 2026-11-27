// SPDX-License-Identifier: GPL-3.0-or-later
//! Native checks of a chat tab, using a fake ACP agent.
use super::*;
use crate::ui::chat_runtime::{Catalog, Provider, Settings};

/// A minimal ACP agent: it starts a session and supports nothing else.
const FAKE_ACP_AGENT: &str = r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message or "method" not in message:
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
