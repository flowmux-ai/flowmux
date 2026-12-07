// SPDX-License-Identifier: GPL-3.0-or-later
//! Drive the Codex controls and inspect the messages that the chat sends to its relay.
use super::*;
use crate::ui::chat_pane::ChatPane;
use crate::ui::chat_runtime::{Choice, Event, Input, Menu, Prompt};
use crate::ui::pane_terminal::PaneCallbacks;
use flowmux_state::chat_history::{Record, Store};

pub(super) async fn check(controller: &WindowController, pane: PaneId, root: &std::path::Path) {
    let history = SurfaceId::new();
    let mut callbacks = PaneCallbacks::noop_for_test();
    let (restarted, restarts) = async_channel::unbounded();
    callbacks.on_chat_restart = Rc::new(std::cell::RefCell::new(move |request| {
        restarted.try_send(request).unwrap()
    }));
    let chat = ChatPane::new(pane, history, "Codex", root.into(), &callbacks);
    let spinner = find(chat.root.upcast_ref(), &|w| w.is::<gtk::Spinner>())
        .and_downcast::<gtk::Spinner>()
        .expect("chat progress");
    assert!(
        spinner.is_spinning() && spinner.get_visible(),
        "loading saved history"
    );
    let relay = chat.connect_for_test();
    let window = adw::Window::builder()
        .transient_for(&controller.window)
        .default_width(720)
        .default_height(620)
        .content(&chat.root)
        .build();
    window.present();
    wait_for_paint(&chat.root).await;

    let records = vec![
        Record::Begin {
            prompt: "Saved turn".into(),
            images: vec![],
            steer: false,
            at: None,
            own: false,
        },
        Record::Finished {
            status: "Completed".into(),
            detail: None,
            elapsed: 1,
            checkpoint: None,
            start: None,
            spent: None,
        },
    ];
    let mut store = Store::open().unwrap();
    store.start(history, "Codex", root, "Saved turn").unwrap();
    store.append(history, "Codex", root, &records).unwrap();
    chat.handle_for_test(Event::Attached {
        records,
        busy: false,
        elapsed: None,
        native_id: Some(uuid::Uuid::new_v4().to_string()),
        settings: Settings::default(),
        skipped: 0,
        skipped_spent: Default::default(),
    });
    let view = chat.root.upcast_ref();
    let composer = find(view, &|w| w.widget_name() == "flowmux-chat-composer")
        .and_downcast::<gtk::TextView>()
        .unwrap()
        .buffer();
    let send = find(view, &|w| w.widget_name() == "flowmux-chat-send")
        .and_downcast::<gtk::Button>()
        .unwrap();
    let catalog = Catalog {
        plan: true,
        access: Menu {
            choices: vec![Choice {
                id: "full-access".into(),
                label: "Full Access".into(),
                description: String::new(),
            }],
            current: Some("full-access".into()),
        },
        ..Default::default()
    };
    let visible_label = |text: &str| {
        find(view, &|w| {
            w.is_mapped()
                && w.downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == text)
        })
        .is_some()
    };
    composer.set_text("/rev");
    let review = crate::ui::chat_runtime::SlashCommand {
        name: "review".into(),
        description: "Review changes".into(),
        hint: "[instructions]".into(),
        ..Default::default()
    };
    chat.handle_for_test(Event::Ready(Catalog {
        commands: vec![review],
        ..catalog.clone()
    }));
    wait_until("command advertised while typing", || {
        visible_label("/review")
    })
    .await;
    assert!(visible_label("[instructions]"));
    composer.set_text("/review ");
    wait_until("completed command shows argument syntax", || {
        visible_label("/review [instructions]")
    })
    .await;
    composer.set_text("/rev");
    chat.handle_for_test(Event::Ready(catalog));
    wait_until("withdrawn command guidance", || {
        visible_label("No matching command")
    })
    .await;
    assert!(!visible_label("/review"));
    assert_eq!(
        composer.text(&composer.start_iter(), &composer.end_iter(), false),
        "/rev"
    );
    println!("MACOS_CHAT_LIVE_COMMAND_CATALOG_OK");
    composer.set_text("/cle");
    wait_until("local clear command visible", || {
        find(view, &|w| {
            w.is_mapped()
                && w.downcast_ref::<gtk::Label>()
                    .is_some_and(|l| l.text() == "/clear")
        })
        .is_some()
    })
    .await;
    composer.set_text("");
    println!("MACOS_CHAT_LOCAL_CLEAR_COMMAND_OK");
    let settings = find(view, &|w| {
        w.tooltip_text().as_deref() == Some("Chat settings")
    })
    .and_downcast::<gtk::MenuButton>()
    .unwrap();
    settings.popup();
    let fork = find_button(view, "Fork conversation").unwrap();
    wait_until("fork button enabled", || {
        fork.is_mapped() && fork.is_sensitive()
    })
    .await;
    wait_for_paint(&fork).await;
    fork.emit_clicked();
    let request = restarts.try_recv().unwrap();
    assert!(request.keep && request.copy.is_some() && request.history == history);
    let fork_here = tip_button(view, "Fork from here");
    assert!(fork_here.is_sensitive());
    fork_here.emit_clicked();
    assert!(restarts.try_recv().unwrap().keep);
    let rewind = tip_button(view, "Rewind to here");
    assert!(rewind.is_sensitive());
    rewind.emit_clicked();
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    dialog.emit_by_name::<()>("response", &[&"cancel"]);
    dialog.close();
    wait_until("rewind cancelled", || window.visible_dialog().is_none()).await;
    assert!(restarts.is_empty());
    println!("MACOS_CHAT_FORK_CONTROLS_OK");

    composer.set_text("Access check");
    send.emit_clicked();
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.heading().as_deref(), Some("Allow full access?"));
    dialog.emit_by_name::<()>("response", &[&"cancel"]);
    dialog.close();
    wait_until("access dialog closed", || window.visible_dialog().is_none()).await;
    assert!(relay.is_empty());
    assert_eq!(
        composer.text(&composer.start_iter(), &composer.end_iter(), false),
        "Access check"
    );

    settings.popup();
    let plan = find_button(view, "Plan")
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    wait_for_paint(&plan).await;
    plan.set_active(true);
    settings.popdown();
    wait_for_paint(&send).await;
    println!("MACOS_CHAT_SETTINGS_REOPEN_OK");
    send.emit_clicked();
    assert!(
        matches!(relay.try_recv(), Ok(Input::Send { message,settings })
        if message.text=="Access check" && settings.plan && settings.access.as_deref()==Some("read-only"))
    );
    composer.set_text("Queued instruction");
    send.emit_clicked();
    let steer = tip_button(view, "Steer · Add this message to the running turn");
    steer.emit_clicked();
    assert!(
        matches!(relay.try_recv(),Ok(Input::Steer {message}) if message.text=="Queued instruction")
    );
    println!("MACOS_CHAT_PLAN_ACCESS_STEER_CONTROLS_OK");

    for (index, label) in ["Allow once", "Deny"].into_iter().enumerate() {
        let id = format!("test-choice-{index}");
        chat.handle_for_test(Event::Prompt(Prompt {
            id: id.clone(),
            title: "Fixture request".into(),
            detail: String::new(),
            markdown: false,
            allow_once: None,
            allow_marked: true,
            choices: vec!["Allow once".into(), "Deny".into()],
            questions: vec![],
        }));
        let choice = find_button(view, label).unwrap();
        choice.emit_clicked();
        assert!(
            matches!(relay.try_recv(), Ok(Input::Respond { id:got,selected, ..}) if got==id && selected==index)
        );
        assert!(!choice.is_sensitive());
        chat.handle_for_test(Event::PromptResolved {
            id,
            label: label.into(),
            answers: vec![],
        });
    }
    send.emit_clicked();
    assert!(matches!(relay.try_recv(), Ok(Input::Stop)));
    println!("MACOS_CHAT_PROMPT_AND_STOP_CONTROLS_OK");
    window.close();
}
