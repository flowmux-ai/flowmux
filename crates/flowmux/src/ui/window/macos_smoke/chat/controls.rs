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
    let (reviewed, reviews) = async_channel::unbounded();
    callbacks.on_open_diff_review = Rc::new(std::cell::RefCell::new(move |pane| {
        reviewed.try_send(pane).unwrap()
    }));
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
    let window = adw::Window::builder()
        .transient_for(&controller.window)
        .default_width(720)
        .default_height(620)
        .content(&chat.root)
        .build();
    window.present();
    wait_for_paint(&chat.root).await;
    wait_until("loaded chat", || chat.control_state() != "loading").await;
    let relay = chat.connect_for_test();

    let records = vec![
        Record::Begin {
            prompt: "Saved turn".into(),
            images: vec![],
            steer: false,
            at: None,
            own: false,
        },
        Record::Finished {
            verifications: Vec::new(),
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
        records: records.clone(),
        busy: false,
        elapsed: None,
        native_id: Some(uuid::Uuid::new_v4().to_string()),
        settings: Settings::default(),
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
    });
    let view = chat.root.upcast_ref();
    // A completed answer alone is not a verification. Exercise the actual dialog and process.
    let verify = find_button(view, "Verify").unwrap();
    find_button(view, "View diff").unwrap().emit_clicked();
    assert_eq!(reviews.try_recv().unwrap(), pane);
    let open_check = |window: &adw::Window, verify: &gtk::Button| {
        verify.emit_clicked();
        let dialog = window
            .visible_dialog()
            .unwrap()
            .downcast::<adw::AlertDialog>()
            .unwrap();
        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
        let entry = find(dialog.upcast_ref(), &|w| w.is::<gtk::Entry>())
            .and_downcast::<gtk::Entry>()
            .unwrap();
        (dialog, entry)
    };
    let open = || open_check(&window, &verify);
    let (dialog, entry) = open();
    assert!(!dialog.is_response_enabled("run"));
    entry.set_text("touch unexpected");
    dialog.emit_by_name::<()>("response", &[&"cancel"]);
    dialog.close();
    wait_until("verify cancelled", || window.visible_dialog().is_none()).await;
    assert!(!root.join("unexpected").exists());
    let run = |dialog: adw::AlertDialog| {
        assert!(dialog.is_response_enabled("run"));
        dialog.emit_by_name::<()>("response", &[&"run"]);
        dialog.close();
    };
    let (dialog, entry) = open();
    let fail = "/bin/sh -c 'echo first-error >&2; exit 7'";
    entry.set_text(fail);
    run(dialog);
    wait_until("failed local check", || {
        window.visible_dialog().is_none()
            && find(view, &|w| {
                w.downcast_ref::<gtk::Label>()
                    .is_some_and(|l| l.text().contains("Failed · exit 7"))
            })
            .is_some()
    })
    .await;
    let (dialog, entry) = open();
    assert_eq!(entry.text(), fail);
    entry.set_text("/bin/echo 'rechecked 한글'");
    run(dialog);
    wait_until("check again", || {
        window.visible_dialog().is_none()
            && find(view, &|w| {
                w.downcast_ref::<gtk::Label>()
                    .is_some_and(|l| l.text().contains("Build · Exit 0"))
            })
            .is_some()
    })
    .await;
    if std::env::var_os("FLOWMUX_THEME_SNAPSHOT_DIR").is_some() {
        glib::timeout_future(Duration::from_millis(300)).await;
        wait_for_paint(&chat.root).await;
        save_theme_snapshot(chat.root.upcast_ref(), "chat-verification");
    }
    let (dialog, entry) = open();
    let kind = find(dialog.upcast_ref(), &|w| w.is::<gtk::DropDown>())
        .and_downcast::<gtk::DropDown>()
        .unwrap();
    kind.set_selected(4);
    assert!(!dialog.is_response_enabled("run"));
    for (label, name, color) in [
        ("Before PNG path", "v1.png", [128, 64, 32]),
        ("After PNG path", "v2.png", [32, 128, 64]),
    ] {
        image::RgbImage::from_pixel(140, 44, image::Rgb(color))
            .save(root.join(name))
            .unwrap();
        let path = find(dialog.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Entry>()
                .is_some_and(|e| e.placeholder_text().as_deref() == Some(label))
        })
        .and_downcast::<gtk::Entry>()
        .unwrap();
        path.set_text(name);
    }
    entry.set_text("/usr/bin/cmp -s v1.png v2.png");
    run(dialog);
    wait_until("both saved images shown", || {
        let count = std::cell::Cell::new(0);
        find(view, &|w| {
            if w.has_css_class("flowmux-chat-media-open") && w.get_visible() {
                count.set(count.get() + 1);
            }
            false
        });
        window.visible_dialog().is_none() && count.get() == 2
    })
    .await;
    if std::env::var_os("FLOWMUX_THEME_SNAPSHOT_DIR").is_some() {
        glib::timeout_future(Duration::from_millis(300)).await;
        wait_for_paint(&chat.root).await;
        save_theme_snapshot(chat.root.upcast_ref(), "chat-visual-check");
    }
    let (dialog, entry) = open();
    find(dialog.upcast_ref(), &|w| w.is::<gtk::DropDown>())
        .and_downcast::<gtk::DropDown>()
        .unwrap()
        .set_selected(3);
    entry.set_text("/bin/sh -c 'touch started; sleep 30'");
    run(dialog);
    wait_until("local check started", || root.join("started").is_file()).await;
    // A second window loads only the tail. A local send refusal has no saved row.
    let other_id = SurfaceId::new();
    let other_dir = tempfile::tempdir_in(root).unwrap();
    let other = ChatPane::new(
        PaneId::new(),
        other_id,
        "Codex",
        other_dir.path().into(),
        &PaneCallbacks::noop_for_test(),
    );
    let other_window = adw::Window::builder()
        .default_width(640)
        .default_height(480)
        .content(&other.root)
        .build();
    other_window.present();
    wait_until("second chat loaded", || other.control_state() != "loading").await;
    let other_relay = other.connect_for_test();
    store
        .start(other_id, "Codex", other_dir.path(), "Earlier")
        .unwrap();
    let older: Vec<_> = records.iter().cycle().take(202).cloned().collect();
    store
        .append(other_id, "Codex", other_dir.path(), &older)
        .unwrap();
    let tail = store.load_tail(other_id, None, 100).unwrap();
    assert_eq!(tail.skipped, 1);
    other.handle_for_test(Event::Attached {
        records: tail.history.records,
        busy: false,
        elapsed: None,
        native_id: Some(uuid::Uuid::new_v4().to_string()),
        settings: Settings::default(),
        skipped: tail.skipped,
        skipped_completed: tail.skipped_completed,
        skipped_spent: Default::default(),
    });
    other.handle_for_test(Event::Ready(Catalog::default()));
    let other_view = other.root.upcast_ref();
    let first = find_button(other_view, "Verify").unwrap();
    let send_turn = |text: &str| {
        other.control_send(text.into()).unwrap();
        assert!(matches!(other_relay.try_recv(), Ok(Input::Send { .. })));
    };
    send_turn("rejected");
    other.handle_for_test(Event::Rejected("Not ready".into()));
    let mut complete = |text: &str| {
        send_turn(text);
        let mut pair = records.clone();
        if let Record::Begin { prompt, .. } = &mut pair[0] {
            *prompt = text.into();
        }
        store
            .append(other_id, "Codex", other_dir.path(), &pair)
            .unwrap();
        other.handle_for_test(Event::Finished {
            status: "Completed".into(),
            detail: None,
        });
    };
    complete("alpha");
    let latest = std::cell::RefCell::new(None);
    find(other_view, &|w| {
        if let Some(button) = w
            .downcast_ref::<gtk::Button>()
            .filter(|b| b.label().as_deref() == Some("Verify"))
        {
            latest.replace(Some(button.clone()));
        }
        false
    });
    let alpha = latest.into_inner().unwrap();
    complete("beta");
    wait_for_paint(&other.root).await;
    let (dialog, entry) = open_check(&other_window, &alpha);
    entry.set_text(r#"/bin/sh -c 'touch ready; while [ ! -f release ]; do sleep 0.1; done; echo "$FLOWMUX_CHAT_ID $FLOWMUX_SOCKET_PATH"'"#);
    run(dialog);
    wait_until("second check started", || {
        other_dir.path().join("ready").is_file() && other_window.visible_dialog().is_none()
    })
    .await;
    assert!(other.find_for_test());
    wait_until("whole conversation reloaded", || {
        find_button(other_view, "Verify").as_ref() != Some(&first)
    })
    .await;
    assert!(find_button(other_view, "Stop check").is_some());
    find_button(view, "Stop check").unwrap().emit_clicked();
    wait_until("local check stopped", || verify.is_sensitive()).await;
    assert!(!alpha.is_sensitive());
    std::fs::write(other_dir.path().join("release"), "").unwrap();
    wait_until("other window finished", || alpha.is_sensitive()).await;
    assert_eq!(find_button(other_view, "Verify again"), Some(alpha));
    let other_records = store.recent_records(other_id, 2).unwrap();
    let [Record::Begin { prompt, .. }, Record::Finished { verifications, .. }, _, Record::Finished {
        verifications: beta,
        ..
    }] = other_records.as_slice()
    else {
        panic!("missing saved turns")
    };
    assert_eq!(prompt, "alpha");
    assert!(beta.is_empty());
    assert_eq!(verifications.len(), 1);
    assert_eq!(verifications[0].exit_code, Some(0));
    let socket = flowmux_config::paths::runtime_socket_for_pid(std::process::id());
    assert_eq!(
        verifications[0].output,
        format!("{other_id} {}\n", socket.display())
    );
    // Holding the old widget tree must not keep a command running after tab close.
    let (dialog, entry) = open_check(
        &other_window,
        &find_button(other_view, "Verify again").unwrap(),
    );
    entry.set_text(
        "/bin/sh -c 'echo $$ > check.pid.tmp && mv check.pid.tmp check.pid; exec sleep 90'",
    );
    run(dialog);
    let pid_file = other_dir.path().join("check.pid");
    wait_until("last check started", || {
        pid_file.exists() && other_window.visible_dialog().is_none()
    })
    .await;
    let pid = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(flowmux_procmon::pid_alive(pid));
    let retained = other.root.clone();
    other_window.close();
    drop(other);
    wait_until("closing the chat reaps its check", || {
        !flowmux_procmon::pid_alive(pid)
    })
    .await;
    drop(retained);
    println!("MACOS_CHAT_VERIFY_WINDOWS_OK");
    assert!(relay.is_empty());
    let records = store.load(history).unwrap().records;
    let Some(Record::Finished { verifications, .. }) = records.last() else {
        panic!("no saved checks")
    };
    assert_eq!(verifications.len(), 4);
    assert!(verifications[3].exit_code.is_none());
    assert!(verifications[3].output.contains("stopped"));
    assert_eq!(verifications[2].exit_code, Some(1));
    let [before, after] = verifications[2].images.as_ref().unwrap();
    assert_ne!(before, after);
    for (id, name) in [(before, "v1.png"), (after, "v2.png")] {
        let path = crate::ui::chat_runtime::pasted_image_path(id).unwrap();
        assert_eq!(
            std::fs::read(path).unwrap(),
            std::fs::read(root.join(name)).unwrap()
        );
    }
    assert_eq!(verifications[0].exit_code, Some(7));
    assert_eq!(verifications[0].output, "first-error\n");
    assert_eq!(verifications[1].exit_code, Some(0));
    assert_eq!(verifications[1].output, "rechecked 한글\n");
    chat.handle_for_test(Event::Attached {
        records,
        busy: false,
        elapsed: None,
        native_id: Some(uuid::Uuid::new_v4().to_string()),
        settings: Settings::default(),
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
    });
    assert!(find_button(view, "Verify again").is_some());
    println!("MACOS_CHAT_VERIFICATION_OK");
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
