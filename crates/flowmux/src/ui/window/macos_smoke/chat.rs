// SPDX-License-Identifier: GPL-3.0-or-later
//! Native checks of a chat tab, using a fake ACP agent.
mod controls;
mod setup;
mod typing;
use super::*;
use crate::ui::chat_runtime::{Catalog, Provider, Settings};

/// A minimal ACP agent: it starts a session, and a prompt keeps its turn running.
const FAKE_ACP_AGENT: &str = r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message.get("method") == "session/prompt":
        # A reply that the conversation search can find; the turn keeps running.
        update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Smoke reply"}}
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "smoke", "update": update}}), flush=True)
        continue
    if "id" not in message or "method" not in message:
        continue
    result = {"initialize": {"protocolVersion": 1, "agentCapabilities": {"promptCapabilities": {"image": True}}}, "session/new": {"sessionId": "smoke"}}.get(message["method"])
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
    let mut paths = vec![bin.clone()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::set_var("PATH", std::env::join_paths(paths).unwrap());

    if std::env::var_os("FLOWMUX_CHAT_INPUT_SMOKE_ONLY").is_some() {
        typing::check(controller, pane, root).await;
        return;
    }
    controls::check(controller, pane, root).await;
    setup::check(controller, pane, &bin).await;

    let chat = controller
        .add_chat_surface(pane, Provider::Gemini.name().into(), root.into(), None)
        .await
        .expect("chat tab");
    chat.connect_started(Catalog::default(), Settings::default());
    wait_until("chat ready for composer measurements", || {
        chat.control_state() == "ready"
    })
    .await;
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
    // Primary+Plus enlarges this chat's text a step, and Primary+0 restores it.
    let size = |widget: &gtk::Widget| {
        widget
            .pango_context()
            .font_description()
            .map_or(0.0, |font| font.size() as f64 / gtk::pango::SCALE as f64)
    };
    chat.zoom_for_test(1);
    wait_until("chat text enlarged", || {
        (size(&composer) - expected * 1.1).abs() < 0.05
    })
    .await;
    chat.zoom_for_test(0);
    wait_until("chat text restored", || {
        (size(&composer) - expected).abs() < 0.05
    })
    .await;
    println!("MACOS_CHAT_ZOOM_OK");
    // The options set every chat's text size; a chat's own zoom steps from it.
    let hint = find(chat.root.upcast_ref(), &|widget| {
        widget.has_css_class("flowmux-chat-hint")
    })
    .expect("hint of a chat with no messages");
    assert!(hint.is_visible(), "a new chat says how to write a message");
    // Secondary text is drawn by color alone, strong enough to read on the chat's background.
    let faint = find(hint.upcast_ref(), &|widget| {
        widget.has_css_class("dim-label")
    })
    .expect("secondary text");
    assert_eq!(faint.opacity(), 1.0);
    let alpha = faint.color().alpha();
    assert!((0.7..1.0).contains(&alpha), "secondary text alpha {alpha}");
    controller.apply_runtime_theme(&flowmux_config::options::Options {
        chat_text_percent: 125,
        chat_line_height_percent: Some(160),
        ..controller.options.borrow().clone()
    });
    wait_until("chat text follows the options", || {
        (size(&composer) - expected * 1.25).abs() < 0.05
    })
    .await;
    controller.apply_runtime_theme(&controller.options.borrow().clone());
    wait_until("chat text back at the usual size", || {
        (size(&composer) - expected).abs() < 0.05
    })
    .await;
    println!("MACOS_CHAT_TEXT_OPTIONS_OK");
    // A draft's command, mentions and code read apart from the message around them.
    {
        let buffer = composer
            .downcast_ref::<gtk::TextView>()
            .expect("composer text view")
            .buffer();
        buffer.set_text("see @src/main.rs and `cargo test`");
        let tagged = |offset: i32, name: &str| {
            let tag = buffer.tag_table().lookup(name).expect("draft tag");
            buffer.iter_at_offset(offset).has_tag(&tag)
        };
        assert!(tagged(4, "flowmux-chat-draft-reference"));
        assert!(tagged(22, "flowmux-chat-draft-code"));
        assert!(!tagged(0, "flowmux-chat-draft-reference"));
        wait_for_paint(&chat.root).await;
        save_theme_snapshot(chat.root.upcast_ref(), "chat-empty");
        buffer.set_text("");
    }
    println!("MACOS_CHAT_DRAFT_MARKS_OK");
    // Every icon the chat uses must resolve without a desktop icon theme.
    {
        let theme = gtk::IconTheme::for_display(&chat.root.display());
        for name in [
            "audio-input-microphone-symbolic",
            "content-loading-symbolic",
            "document-edit-symbolic",
            "document-open-symbolic",
            "edit-copy-symbolic",
            "edit-undo-symbolic",
            "go-bottom-symbolic",
            "go-up-symbolic",
            "image-x-generic-symbolic",
            "mail-attachment-symbolic",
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

    // A wide window widens the conversation; the composer keeps its reading width. The
    // window grows only as far as the screen allows, so the chat is checked at the width it
    // settles at rather than at a fixed one.
    let (width, height) = controller.window.default_size();
    controller.window.set_default_size(1800, 900);
    let (mut last, mut steady) = (-1, 0);
    wait_until("chat settles at its new width", || {
        let now = chat.root.width();
        steady = if now == last { steady + 1 } else { 0 };
        last = now;
        steady >= 10
    })
    .await;
    // The conversation column holds the "Show earlier messages" button.
    let history = find_button(chat.root.upcast_ref(), "Show earlier messages")
        .and_then(|button| button.parent())
        .expect("conversation column");
    // Only its margins and the turn rail keep the conversation narrower than the chat.
    wait_until("conversation follows the chat width", || {
        history.width() > chat.root.width() - 120
    })
    .await;
    // 1.3 times the former 840sp composer, once the chat is wide enough to show it.
    let sp =
        |value: f64| adw::LengthUnit::Sp.to_px(value, gtk::Settings::default().as_ref()) as i32;
    let max = sp(crate::ui::chat_pane::COMPOSER_MAX_WIDTH as f64);
    assert!(composer.width() <= max + 1, "composer {}", composer.width());
    if chat.root.width() > max + 100 {
        assert!(
            composer.width() > sp(840.0),
            "composer {}",
            composer.width()
        );
        assert!(
            history.width() > composer.width(),
            "conversation {}",
            history.width()
        );
    }
    println!("MACOS_CHAT_WIDE_CONVERSATION_OK");

    // Long text grows the composer upward to a third of the chat's height, then scrolls.
    let editor = composer.parent().expect("composer scroller");
    let short = editor.height();
    let buffer = composer.downcast_ref::<gtk::TextView>().unwrap().buffer();
    buffer.set_text(&"Long line\n".repeat(80));
    wait_until("composer grows", || editor.height() > short * 3).await;
    let third = chat.root.height() / 3;
    assert!(
        editor.height() <= third + 2 && editor.height() > third - 40,
        "composer {} in a chat of {}",
        editor.height(),
        chat.root.height()
    );
    buffer.set_text("");
    wait_until("composer shrinks", || editor.height() == short).await;
    println!("MACOS_CHAT_COMPOSER_GROWTH_OK");

    // A narrow chat wraps every answer inside what is visible instead of
    // scrolling the conversation sideways and cutting its lines off.
    let line = "**부모 행**: `Agent` tool_use를 만날 때 제목을 `Agent · {description}` 으로 하고 **`subagent_type`** 을 붙입니다. 테스트 추가: **Claude** 프레임 처리, `Codex` 행 변환.";
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: line.into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "narrow".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: format!("{line} {line}\n\n- {line}\n\n| 항목 | 설명 |\n| --- | --- |\n| 빌드 | {line} |"),
                append: false,
                parent: None,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let scroller = history
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("conversation scroller");
    // Labels past the visible width; tables and code scroll inside their own frame.
    let cut_off = || {
        let mut cut = Vec::new();
        let mut stack = vec![history.clone()];
        while let Some(widget) = stack.pop() {
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                stack.push(next);
            }
            if !widget.is::<gtk::Label>()
                || !widget.is_mapped()
                || widget.ancestor(gtk::ScrolledWindow::static_type()).as_ref()
                    != Some(scroller.upcast_ref())
            {
                continue;
            }
            if let Some(bounds) = widget.compute_bounds(&scroller) {
                if bounds.x() + bounds.width() > scroller.width() as f32 + 1.0 {
                    cut.push(widget.downcast_ref::<gtk::Label>().unwrap().text());
                }
            }
        }
        cut
    };
    let description = find(&history, &|widget| {
        widget.has_css_class("flowmux-chat-table-cell")
            && widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|cell| cell.text().contains("subagent_type"))
    })
    .expect("Korean Markdown table description")
    .downcast::<gtk::Label>()
    .unwrap();
    let mut narrow_cell = None;
    for size in [600, 1300, 700, 1000] {
        controller.window.set_default_size(size, 900);
        let _ = glib::future_with_timeout(Duration::from_secs(5), async {
            while (chat.root.width() - (size - 318)).abs() > 40 {
                glib::timeout_future(Duration::from_millis(20)).await;
            }
        })
        .await;
        wait_for_paint(&chat.root).await;
        wait_until("answers wrap inside the visible chat", || {
            cut_off().is_empty()
                && scroller.hadjustment().upper() <= scroller.hadjustment().page_size()
        })
        .await;
        let (text_width, text_height) = description.layout().pixel_size();
        assert!(description.width() + 1 >= text_width && description.height() + 1 >= text_height);
        if size == 600 {
            narrow_cell = Some((
                chat.root.width(),
                description.width(),
                description.layout().line_count(),
            ));
        } else if size == 1300 {
            // The window resizes only as far as the screen and its own minimum allow, so the
            // cell is compared with the width the chat gained rather than with a fixed one.
            let (chat_width, width, lines) = narrow_cell.unwrap();
            let gained = chat.root.width() - chat_width;
            assert!(
                description.width() >= width + gained - 40,
                "cell {} after {width}, chat gained {gained}",
                description.width()
            );
            if gained > 100 {
                assert!(description.layout().line_count() < lines);
            }
        }
    }
    controller.window.set_default_size(width, height);
    println!("MACOS_CHAT_NARROW_WRAP_OK");

    // A subagent's row sums it up; its full view shows what it said and the steps it ran.
    {
        use flowmux_state::chat_history::{Record, Subagent, TextKind, Work};
        let agent = |running: bool| Work {
            id: "agent".into(),
            title: "Agent · Read a.txt".into(),
            detail: String::new(),
            running,
            failed: false,
            read: false,
            changes: Vec::new(),
            check: None,
            parent: None,
            agent: Some(Box::new(Subagent {
                kind: "general-purpose".into(),
                prompt: "Read a.txt".into(),
                report: if running {
                    String::new()
                } else {
                    "a.txt contains hello.".into()
                },
                model: "claude-haiku-5-5".into(),
                tokens: 34_558,
                tool_uses: 1,
                duration_ms: 4_188,
                ..Subagent::default()
            })),
        };
        let said = |id: &str, text: &str| Record::Text {
            id: id.into(),
            kind: TextKind::Answer,
            text: text.into(),
            append: false,
            parent: Some("agent".into()),
        };
        chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
            skipped: 0,
            skipped_completed: 0,
            skipped_spent: Default::default(),
            records: vec![
                Record::Begin {
                    prompt: "Use an agent".into(),
                    images: Vec::new(),
                    steer: false,
                    at: None,
                    own: false,
                },
                Record::Work(agent(true)),
                said("agent:s1:0", "I will read a.txt."),
                Record::Work(Work {
                    id: "read".into(),
                    title: "Tool · Read".into(),
                    detail: "hello".into(),
                    read: true,
                    parent: Some("agent".into()),
                    agent: None,
                    ..agent(false)
                }),
                // An agent it started, with a step of its own.
                Record::Work(Work {
                    id: "inner".into(),
                    title: "Agent · Check spelling".into(),
                    parent: Some("agent".into()),
                    ..agent(false)
                }),
                Record::Work(Work {
                    id: "inner-read".into(),
                    title: "Tool · Grep".into(),
                    detail: "no typos".into(),
                    read: true,
                    parent: Some("inner".into()),
                    agent: None,
                    ..agent(false)
                }),
                Record::Work(agent(false)),
                Record::Finished {
                    verifications: Vec::new(),
                    status: "Completed".into(),
                    detail: None,
                    elapsed: 5,
                    checkpoint: None,
                    start: None,
                    spent: None,
                },
                // A background agent can speak after its parent's turn ended.
                said("agent:s2:0", "a.txt contains hello."),
            ],
            busy: false,
            elapsed: None,
            native_id: None,
            settings: Settings::default(),
        });
        let row = find(chat.root.upcast_ref(), &|widget| {
            widget.is::<gtk::Label>()
                && widget.downcast_ref::<gtk::Label>().unwrap().label()
                    == "Agent · Read a.txt · Completed · 4s · 34.6k tokens"
        });
        // A collapsed expander keeps its contents out of the widget tree.
        row.and_then(|title| title.ancestor(gtk::Expander::static_type()))
            .and_downcast::<gtk::Expander>()
            .expect("agent row")
            .set_expanded(true);
        // The subagent's words stay out of the answer.
        assert!(find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().contains("I will read a.txt."))
        })
        .is_none());
        find_button(chat.root.upcast_ref(), "Open agent")
            .expect("open agent button")
            .emit_clicked();
        let window = controller.window.clone();
        wait_until("agent view opens", || window.visible_dialog().is_some()).await;
        let dialog = window.visible_dialog().unwrap();
        let heading = find(dialog.upcast_ref(), &|widget| {
            widget.is::<adw::WindowTitle>()
        })
        .and_downcast::<adw::WindowTitle>()
        .expect("agent view heading");
        assert_eq!(heading.title(), "Read a.txt");
        assert_eq!(heading.subtitle(), "Completed · 4s · 34.6k tokens");
        let shows = |text: &str| {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == text)
            })
            .is_some()
        };
        for text in [
            "General purpose · Haiku 5.5 · 1 tool use",
            "Prompt",
            "I will read a.txt.",
            "Tool · Read",
            "a.txt contains hello.",
        ] {
            assert!(shows(text), "agent view shows {text}");
        }
        // Its last words are its reply, so no separate result repeats them.
        assert!(!shows("Result"));
        // The agent it started opens in its place, and Back returns to it.
        find_button(dialog.upcast_ref(), "Open agent")
            .expect("nested agent's open button")
            .emit_clicked();
        wait_until("nested agent shown", || heading.title() == "Check spelling").await;
        assert!(shows("Tool · Grep"));
        let back = find(dialog.upcast_ref(), &|widget| {
            widget.tooltip_text().as_deref() == Some("Back to Read a.txt")
        })
        .and_downcast::<gtk::Button>()
        .expect("back button");
        assert!(back.is_visible());
        back.emit_clicked();
        wait_until("parent agent shown again", || {
            heading.title() == "Read a.txt"
        })
        .await;
        assert!(!back.is_visible() && shows("I will read a.txt."));
        let body = find(dialog.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().starts_with("General purpose · "))
        })
        .unwrap()
        .parent()
        .unwrap();
        let children = body.observe_children();
        let original_children = children.n_items();
        let redraws = Rc::new(std::cell::Cell::new(0));
        children.connect_items_changed({
            let redraws = redraws.clone();
            move |_, at, removed, _| {
                if at == 0 && removed > 0 {
                    redraws.set(redraws.get() + 1);
                }
            }
        });
        let started = std::time::Instant::now();
        for _ in 0..64 {
            chat.handle_for_test(crate::ui::chat_runtime::Event::Text {
                parent: Some("agent".into()),
                id: "followup".into(),
                kind: crate::ui::chat_runtime::TextKind::Answer,
                text: "가".into(),
                append: true,
            });
        }
        let delivery = started.elapsed();
        wait_until("complete streamed agent answer", || shows(&"가".repeat(64))).await;
        println!(
            "MACOS_CHAT_AGENT_BURST delivery={delivery:?} removed_at_start={}",
            redraws.get()
        );
        // Each redraw removes the body's children in order. A burst shares one redraw.
        assert!(
            redraws.get() <= original_children,
            "subagent detail rebuilt for each chunk"
        );
        dialog.close();
        wait_until("agent view closes", || window.visible_dialog().is_none()).await;
        // Reading the pasteboard next runs a nested main loop, which must not find the
        // replayed chat's tasks still due.
        glib::timeout_future(std::time::Duration::from_millis(500)).await;
    }
    println!("MACOS_CHAT_AGENT_VIEW_OK");

    // A background agent outlives the turn that started it: its row stays in view when the
    // turn folds, and the agents pill counts it until it ends.
    {
        use crate::ui::chat_runtime::Event;
        use flowmux_state::chat_history::{Subagent, Work};
        let background = |running: bool| Work {
            id: "bg".into(),
            title: "Agent · Slow research".into(),
            detail: String::new(),
            running,
            failed: false,
            read: false,
            changes: Vec::new(),
            check: None,
            parent: None,
            agent: Some(Box::new(Subagent {
                kind: "general-purpose".into(),
                background: true,
                report: if running {
                    String::new()
                } else {
                    "Done.".into()
                },
                ..Subagent::default()
            })),
        };
        chat.handle_for_test(Event::Began {
            message: crate::ui::chat_runtime::Message {
                text: "Research in the background".into(),
                ..Default::default()
            },
        });
        chat.handle_for_test(Event::Work(background(true)));
        chat.handle_for_test(Event::Finished {
            status: "Completed".into(),
            detail: None,
        });
        let row = || {
            find(chat.root.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                    label.label().starts_with("Agent · Slow research · Working")
                })
            })
        };
        wait_until("background agent row stays in view", || {
            row().is_some_and(|row| row.is_mapped())
        })
        .await;
        let pill = find(chat.root.upcast_ref(), &|widget| {
            widget.tooltip_text().as_deref() == Some("Show running subagents")
        })
        .and_downcast::<gtk::MenuButton>()
        .expect("agents pill");
        wait_until("agents pill counts it", || {
            pill.is_mapped() && pill.label().as_deref() == Some("1 subagent working")
        })
        .await;
        pill.popup();
        let popover = pill.popover().expect("agents list");
        wait_until("agents list offers open and stop", || {
            find_button(popover.upcast_ref(), "Open").is_some()
                && find_button(popover.upcast_ref(), "Stop").is_some()
        })
        .await;
        pill.popdown();
        chat.handle_for_test(Event::Work(background(false)));
        wait_until("agents pill leaves when it ends", || !pill.is_visible()).await;
    }
    println!("MACOS_CHAT_BACKGROUND_AGENT_VISIBLE_OK");

    // Find marks every match in the conversation and steps through them.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Find the apple".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "An apple a day; one more Apple.".into(),
                append: false,
                parent: None,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    assert!(chat.find_for_test(), "find bar opens");
    let entry = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::SearchEntry>()
            .is_some_and(|entry| {
                entry.placeholder_text().as_deref() == Some("Find in conversation")
            })
    })
    .and_downcast::<gtk::SearchEntry>()
    .expect("find entry");
    assert!(entry.is_mapped(), "find bar shown");
    entry.set_text("APPLE");
    let count = entry
        .next_sibling()
        .and_downcast::<gtk::Label>()
        .expect("match count");
    wait_until("three matches counted", || count.label().ends_with(" of 3")).await;
    let first: usize = count.label().split(' ').next().unwrap().parse().unwrap();
    entry.emit_by_name::<()>("next-match", &[]);
    assert_eq!(count.label(), format!("{} of 3", first % 3 + 1));
    tip_button(chat.root.upcast_ref(), "Previous match").emit_clicked();
    assert_eq!(count.label(), format!("{first} of 3"));
    tip_button(chat.root.upcast_ref(), "Next match").emit_clicked();
    assert_eq!(count.label(), format!("{} of 3", first % 3 + 1));
    // Text that arrives while the bar is open is found too, without moving the reader.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Text {
        id: "answer".into(),
        kind: crate::ui::chat_runtime::TextKind::Answer,
        text: " An apple pie.".into(),
        append: true,
        parent: None,
    });
    chat.flush_for_test();
    wait_until("matches update while the answer keeps streaming", || {
        if count.label().ends_with(" of 4") {
            return true;
        }
        chat.handle_for_test(crate::ui::chat_runtime::Event::Text {
            id: "answer".into(),
            kind: crate::ui::chat_runtime::TextKind::Answer,
            text: ".".into(),
            append: true,
            parent: None,
        });
        chat.flush_for_test();
        false
    })
    .await;
    assert_eq!(count.label(), format!("{} of 4", first % 3 + 1));
    let answer = || {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().contains("An apple a day"))
        })
        .and_downcast::<gtk::Label>()
        .expect("answer text")
    };
    wait_until("matches marked on the last streamed text", || {
        answer().attributes().is_some()
    })
    .await;
    let answer = answer();
    entry.emit_by_name::<()>("stop-search", &[]);
    assert!(!entry.is_mapped(), "find bar closes");
    assert!(answer.attributes().is_none(), "marks are cleared");
    assert!(chat.find_for_test());
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        records: vec![flowmux_state::chat_history::Record::Begin {
            prompt: "One apple".into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        }],
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    assert_eq!(
        count.label(),
        "1 of 1",
        "matches follow the rebuilt transcript"
    );
    tip_button(chat.root.upcast_ref(), "Close find").emit_clicked();
    assert!(!entry.is_mapped());
    println!("MACOS_CHAT_FIND_OK");

    // A Mermaid block opens in the Markdown viewer, which draws it.
    let viewer = tempfile::tempdir().unwrap();
    let opened = viewer.path().join("opened.md");
    let stub = viewer.path().join("viewer");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\ncp \"$1\" '{}'\n", opened.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("FLOWMUX_MD_VIEWER", &stub);
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Draw it".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "```mermaid\ngraph TD\n  A --> B\n```".into(),
                append: false,
                parent: None,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Open diagram")
    })
    .and_downcast::<gtk::Button>()
    .expect("Open diagram button")
    .emit_clicked();
    wait_until("diagram opened in the viewer", || {
        std::fs::read_to_string(&opened)
            .is_ok_and(|text| text == "```mermaid\ngraph TD\n  A --> B\n```\n")
    })
    .await;
    std::env::remove_var("FLOWMUX_MD_VIEWER");
    println!("MACOS_CHAT_DIAGRAM_OK");

    // Math in an answer reads as Unicode; prices stay text.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Some math".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "Energy is $E = mc^2$, at $5 or $10.\n\n$$\\frac{1}{2}$$\n\n```math\n\\alpha \\to \\beta\n```".into(),
                append: false,
                parent: None,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    for shown in ["Energy is E = mc², at $5 or $10.", "1/2", "α → β"] {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().trim() == shown)
        })
        .unwrap_or_else(|| panic!("math shown as {shown}"));
    }
    println!("MACOS_CHAT_MATH_OK");

    // A file named in code, and the file a step reads, open from the chat.
    std::fs::write(root.join("linked.rs"), "fn main() {}\n").unwrap();
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Where is main?".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Work(flowmux_state::chat_history::Work {
                id: "read".into(),
                title: "Tool · Read".into(),
                detail: "{\"file_path\":\"linked.rs\"}\nfn main() {}".into(),
                running: false,
                failed: false,
                read: true,
                changes: Vec::new(),
                check: None,
                parent: None,
                agent: None,
            }),
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "It is in `linked.rs:1`; run `cargo run`.".into(),
                append: false,
                parent: None,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let answer = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text().contains("It is in"))
    })
    .and_downcast::<gtk::Label>()
    .expect("answer with a file in code");
    assert!(
        answer.label().contains("href=\"flowmux-file:linked.rs:1\"")
            && !answer.label().contains("flowmux-file:cargo"),
        "{}",
        answer.label()
    );
    let step = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Expander>()
            .and_then(|row| row.child())
            .is_some_and(|body| {
                find(&body, &|widget| {
                    widget.tooltip_text().as_deref() == Some("Open linked.rs")
                })
                .is_some()
            })
    });
    assert!(step.is_some(), "the Read step offers its file");
    println!("MACOS_CHAT_FILE_REFERENCES_OK");

    // Text selected elsewhere, such as terminal output, and a dropped file join the message.
    let buffer = composer
        .downcast_ref::<gtk::TextView>()
        .expect("composer text")
        .buffer();
    let written = || {
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .to_string()
    };
    buffer.set_text("");
    controller
        .add_to_chat(pane, "```\nline one\nline two\n```\n")
        .await;
    assert_eq!(written(), "```\nline one\nline two\n```\n");
    buffer.set_text("");
    assert!(chat.attach_path(&root.join("linked.rs")));
    assert_eq!(written().trim(), "@linked.rs");
    buffer.set_text("");
    println!("MACOS_CHAT_ADD_TO_CHAT_OK");

    // A command that runs on after its turn can be stopped, and shows its output as it comes.
    let shell = |running: bool, detail: &str| flowmux_state::chat_history::Work {
        id: "shell".into(),
        title: "Tool · Bash".into(),
        detail: detail.into(),
        running,
        failed: false,
        read: false,
        changes: Vec::new(),
        check: None,
        parent: None,
        agent: None,
    };
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Build in the background".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Work(shell(true, "make")),
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    // The runtime reports the command still running after its turn.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Work(shell(true, "make")));
    let row = find(chat.root.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::Expander>().is_some_and(|row| {
            row.label_widget()
                .and_downcast::<gtk::Label>()
                .is_some_and(|title| title.text().contains("Bash"))
        })
    })
    .and_downcast::<gtk::Expander>()
    .expect("the command's row");
    // The turn's steps fold away when it ends; the running command stays in sight.
    assert!(row.is_visible(), "a background command stays in sight");
    row.set_expanded(true);
    let stop = find(row.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Stop this background command")
    })
    .and_downcast::<gtk::Button>()
    .expect("Stop button");
    assert!(stop.is_visible(), "a background command offers Stop");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Output(shell(
        true,
        "make\nstep 2",
    )));
    find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "make\nstep 2")
    })
    .expect("the command's output so far");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Work(shell(
        false,
        "make\ndone",
    )));
    assert!(!stop.is_visible(), "an ended command offers no Stop");
    println!("MACOS_CHAT_BACKGROUND_COMMAND_OK");

    // While a turn runs, its plan's progress shows above the composer too.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Do the plan".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Work(flowmux_state::chat_history::Work {
                id: "turn-plan".into(),
                title: "Plan".into(),
                detail: "✓ Read the parser\n→ Fix the bug\n○ Run the tests".into(),
                running: false,
                failed: false,
                read: false,
                changes: Vec::new(),
                check: None,
                parent: None,
                agent: None,
            }),
        ],
        busy: true,
        elapsed: Some(1),
        native_id: None,
        settings: Settings::default(),
    });
    let dock = find(chat.root.upcast_ref(), &|widget| {
        widget.has_css_class("flowmux-chat-dock")
    })
    .expect("dock above the composer");
    let plan = find(dock.upcast_ref(), &|widget| widget.is::<gtk::Expander>())
        .and_downcast::<gtk::Expander>()
        .expect("plan in the dock");
    assert!(dock.is_visible() && plan.is_visible());
    assert_eq!(plan.label().as_deref(), Some("Plan · 1 of 3 done"));
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Completed".into(),
        detail: None,
    });
    assert!(!dock.is_visible(), "a finished turn leaves the dock");
    println!("MACOS_CHAT_DOCK_OK");

    // A lone permission request can be allowed from the dock, without scrolling to its card.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![flowmux_state::chat_history::Record::Begin {
            prompt: "Run the tests".into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        }],
        busy: true,
        elapsed: Some(1),
        native_id: None,
        settings: Settings::default(),
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Prompt(
        crate::ui::chat_runtime::Prompt {
            id: "dock-allow".into(),
            title: "Allow Bash?".into(),
            detail: "cargo test\n--workspace".into(),
            choices: vec!["Allow once".into(), "Deny".into()],
            questions: Vec::new(),
            markdown: false,
            allow_once: Some(0),
            allow_marked: true,
        },
    ));
    let allow = find_button(dock.upcast_ref(), "Allow once").expect("Allow once in the dock");
    assert!(dock.is_visible() && allow.is_visible());
    // The dock shows all of what is allowed, at a size that follows the chat's text.
    let detail = find(dock.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.label() == "cargo test\n--workspace")
    })
    .expect("the request's command in the dock");
    assert!(detail.is_visible());
    let points = |widget: &gtk::Widget| {
        widget
            .pango_context()
            .font_description()
            .map_or(0.0, |font| font.size() as f64 / gtk::pango::SCALE as f64)
    };
    let composer = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .expect("composer");
    assert!(
        (points(&detail) - points(&composer)).abs() < 0.05,
        "command text {} beside chat text {}",
        points(&detail),
        points(&composer)
    );
    let card = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-approval" && widget.is_sensitive()
    })
    .expect("the request's card");
    let on_card = find_button(&card, "Allow once").expect("Allow once on the card");
    wait_for_paint(&chat.root).await;
    save_theme_snapshot(chat.root.upcast_ref(), "chat-dock");
    allow.emit_clicked();
    assert!(!on_card.is_sensitive(), "the card's choice was taken");
    assert!(
        !allow.is_visible(),
        "an answered request is not asked again"
    );
    chat.handle_for_test(crate::ui::chat_runtime::Event::PromptResolved {
        id: "dock-allow".into(),
        label: "Allow once".into(),
        answers: Vec::new(),
    });
    // A command too long to show whole is answered on its card.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Prompt(
        crate::ui::chat_runtime::Prompt {
            id: "dock-long".into(),
            title: "Allow Bash?".into(),
            detail: "make one\nmake two\nmake three\nmake four\nrm -rf build".into(),
            choices: vec!["Allow once".into(), "Deny".into()],
            questions: Vec::new(),
            markdown: false,
            allow_once: Some(0),
            allow_marked: true,
        },
    ));
    assert!(dock.is_visible() && !allow.is_visible());
    assert!(find_button(dock.upcast_ref(), "Show").is_some_and(|show| show.is_visible()));
    chat.handle_for_test(crate::ui::chat_runtime::Event::PromptResolved {
        id: "dock-long".into(),
        label: "Deny".into(),
        answers: Vec::new(),
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Completed".into(),
        detail: None,
    });
    println!("MACOS_CHAT_DOCK_ALLOW_OK");

    // The context gauge also tells what the whole chat read, wrote and cost, saved per turn.
    let turn = |prompt: &str, input: u64, output: u64, cost: f64| {
        vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: prompt.into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: Some(flowmux_state::chat_history::Spent {
                    input,
                    output,
                    cost: Some(cost),
                }),
            },
        ]
    };
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: [turn("One", 1_500, 200, 0.04), turn("Two", 500, 100, 0.02)].concat(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let detail = gauge.tooltip_text().unwrap_or_default();
    assert!(
        detail.starts_with("Context: ")
            && detail.ends_with("\nThis chat · 2.0k in · 300 out · $0.06"),
        "{detail}"
    );
    println!("MACOS_CHAT_SESSION_TOTALS_OK");

    // A code block's long lines can wrap to the chat's width.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Show code".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: format!("```rust\nlet line = \"{}\";\n```", "x".repeat(400)),
                append: false,
                parent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let wrap = find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Wrap long lines")
    })
    .and_downcast::<gtk::ToggleButton>()
    .expect("Wrap toggle");
    let code = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::TextView>()
            .is_some_and(|view| view.is_monospace() && !view.is_editable())
    })
    .and_downcast::<gtk::TextView>()
    .expect("code block");
    assert_eq!(code.wrap_mode(), gtk::WrapMode::None);
    wrap.set_active(true);
    assert_eq!(code.wrap_mode(), gtk::WrapMode::WordChar);
    println!("MACOS_CHAT_CODE_WRAP_OK");

    // The image viewer steps to the chat's other images.
    for name in ["first.png", "second.png"] {
        gtk::gdk::MemoryTexture::new(
            2,
            2,
            gtk::gdk::MemoryFormat::R8g8b8a8,
            &gtk::glib::Bytes::from(&[200u8; 16]),
            8,
        )
        .save_to_png(root.join(name))
        .unwrap();
    }
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Two pictures".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "![first](first.png)\n\n![second](second.png)\n\n![clip](missing.mp4)".into(),
                append: false,
                parent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let player = find_button(chat.root.upcast_ref(), "Open in video player").unwrap();
    wait_until("unplayable video offers its fallback", || {
        player.is_mapped()
    })
    .await;
    player.emit_clicked();
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "The video file is unavailable.")
    })
    .is_some());
    println!("MACOS_CHAT_VIDEO_FALLBACK_OK");
    let previews = || {
        let mut found = Vec::new();
        fn walk(widget: &gtk::Widget, found: &mut Vec<gtk::Button>) {
            if widget.has_css_class("flowmux-chat-media-open") && widget.is_visible() {
                found.push(widget.clone().downcast().unwrap());
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                walk(&next, found);
                child = next.next_sibling();
            }
        }
        walk(chat.root.upcast_ref(), &mut found);
        found
    };
    wait_until("both previews decoded", || previews().len() == 2).await;
    let window = controller.window.clone();
    previews()[0].emit_clicked();
    wait_until("viewer opens", || window.visible_dialog().is_some()).await;
    let viewer = window.visible_dialog().unwrap();
    assert_eq!(viewer.title(), "first");
    wait_for_paint(&viewer).await;
    let zoom_in = tip_button(viewer.upcast_ref(), "Zoom in");
    let zoom_out = tip_button(viewer.upcast_ref(), "Zoom out");
    let level = tip_button(viewer.upcast_ref(), "Switch between fit and actual size");
    wait_until("viewer zoom control ready", || {
        zoom_in.is_mapped() && zoom_in.is_sensitive()
    })
    .await;
    zoom_in.emit_clicked();
    assert_ne!(level.label().as_deref(), Some("Fit"));
    assert!(zoom_out.is_sensitive());
    zoom_out.emit_clicked();
    assert_eq!(level.label().as_deref(), Some("Fit"));
    assert!(!zoom_out.is_sensitive());
    zoom_in.emit_clicked();
    level.emit_clicked();
    assert_eq!(level.label().as_deref(), Some("Fit"));
    tip_button(viewer.upcast_ref(), "Copy image").emit_clicked();
    let copied = viewer
        .clipboard()
        .read_texture_future()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((copied.width(), copied.height()), (2, 2));
    assert!(find_button(viewer.upcast_ref(), "‹").is_none());
    find_button(viewer.upcast_ref(), "›")
        .expect("Next image")
        .emit_clicked();
    wait_until("next image shown", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == "second")
    })
    .await;
    let second_viewer = window.visible_dialog().unwrap();
    find_button(second_viewer.upcast_ref(), "‹")
        .unwrap()
        .emit_clicked();
    wait_until("previous image shown", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == "first")
    })
    .await;
    window.visible_dialog().unwrap().close();
    wait_until("viewer closes", || window.visible_dialog().is_none()).await;
    println!("MACOS_CHAT_IMAGE_GALLERY_OK");

    // A turn the usage limit ended can go on now, or by itself once the limit resets.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![flowmux_state::chat_history::Record::Begin {
            prompt: "Long task".into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        }],
        busy: true,
        elapsed: Some(1),
        native_id: None,
        settings: Settings::default(),
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Limit {
        reached: true,
        used_percent: Some(100),
        resets_at: Some(chrono::Utc::now().timestamp() + 3600),
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Failed".into(),
        detail: Some("Usage limit reached".into()),
    });
    assert!(find_button(chat.root.upcast_ref(), "Continue").is_some());
    let later = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .and_then(|button| button.label())
            .is_some_and(|label| label.starts_with("Continue at "))
    })
    .and_downcast::<gtk::Button>()
    .expect("Continue at the reset");
    later.emit_clicked();
    assert!(later
        .label()
        .is_some_and(|label| label.starts_with("Continuing at ")));
    assert!(!later.is_sensitive());
    println!("MACOS_CHAT_CONTINUE_OK");

    // Each turn keeps its own plan, though every plan shares its ID.
    let plan_turn = |prompt: &str, plan: &str| {
        vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: prompt.into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Work(flowmux_state::chat_history::Work {
                id: "turn-plan".into(),
                title: "Plan".into(),
                detail: plan.into(),
                running: false,
                failed: false,
                read: false,
                changes: Vec::new(),
                check: None,
                parent: None,
                agent: None,
            }),
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ]
    };
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: [
            plan_turn("First", "✓ First plan step"),
            plan_turn("Second", "✓ Second plan step"),
        ]
        .concat(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    // A collapsed row holds its body apart from the widget tree; look inside each row.
    let in_a_row = |text: &str| {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Expander>()
                .and_then(|row| row.child())
                .is_some_and(|body| {
                    find(&body, &|widget| {
                        widget
                            .downcast_ref::<gtk::Label>()
                            .is_some_and(|label| label.text() == text)
                    })
                    .is_some()
                })
        })
        .is_some()
    };
    for plan in ["✓ First plan step", "✓ Second plan step"] {
        assert!(in_a_row(plan), "{plan} kept in its turn");
    }
    println!("MACOS_CHAT_PLAN_PER_TURN_OK");

    // A finished turn keeps its changed files in sight, each diff a line to open.
    let edit = |id: &str, path: &str, diff: String| {
        flowmux_state::chat_history::Record::Work(flowmux_state::chat_history::Work {
            id: id.into(),
            title: "Tool · Edit".into(),
            detail: format!("{{\"file_path\":\"{path}\"}}"),
            running: false,
            failed: false,
            read: false,
            changes: vec![flowmux_state::chat_history::Change {
                path: path.into(),
                diff,
            }],
            check: None,
            parent: None,
            agent: None,
        })
    };
    let large: String = (0..60).map(|line| format!("+line {line}\n")).collect();
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Edit two files".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Work(flowmux_state::chat_history::Work {
                id: "test".into(),
                title: "Command".into(),
                check: Some("cargo test unique_run_728 · Exit code 0".into()),
                ..Default::default()
            }),
            edit("small", "small.rs", "@@\n-old\n+new\n".into()),
            edit("large", "large.rs", format!("@@\n{large}")),
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let expander_titled = |title: &str| {
        find(chat.root.upcast_ref(), &|widget| {
            widget.downcast_ref::<gtk::Expander>().is_some_and(|row| {
                row.label_widget()
                    .and_downcast::<gtk::Label>()
                    .is_some_and(|label| label.text() == title)
            })
        })
        .and_downcast::<gtk::Expander>()
    };
    let commands = expander_titled("Agent commands · 1").unwrap();
    commands.set_expanded(true);
    let command = expander_titled("cargo test unique_run_728 · Exit code 0").unwrap();
    assert!(command
        .label_widget()
        .and_downcast::<gtk::Label>()
        .unwrap()
        .is_selectable());
    assert!(chat.find_for_test());
    entry.set_text("unique_run_728");
    wait_until("agent command found", || {
        find(chat.root.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.is_mapped() && label.text() == "1 of 1")
        })
        .is_some()
    })
    .await;
    entry.emit_by_name::<()>("stop-search", &[]);
    commands.set_expanded(false);
    println!("MACOS_CHAT_COMMAND_SEARCH_OK");
    let changed = expander_titled("Changed files · 2 · +61 −1").expect("changed files");
    assert!(changed.is_expanded(), "changed files open after the turn");
    let small = expander_titled("Diff · +1 −1").expect("small diff");
    assert!(!small.is_expanded());
    assert!(expander_titled("Diff · +60 −0").is_some_and(|diff| !diff.is_expanded()));
    let file = root.join("small.rs");
    std::fs::write(&file, "new\n").unwrap();
    let row = tip_button(changed.upcast_ref(), "small.rs")
        .parent()
        .unwrap();
    tip_button(&row, "Add this file to the message").emit_clicked();
    assert_eq!(written().trim(), "@small.rs");
    buffer.set_text("");
    let item = row.parent().unwrap();
    // A closed expander keeps its child out of the widget tree.
    small.set_expanded(true);
    find_button(&item, "Comment").unwrap().emit_clicked();
    assert!(written().contains("small.rs") && written().contains("-old\n+new"));
    buffer.set_text("");
    let undo = tip_button(&row, "Undo these changes to the file");
    for (response, expected) in [("cancel", "new\n"), ("undo", "old\n")] {
        undo.emit_clicked();
        let dialog = controller
            .window
            .visible_dialog()
            .unwrap()
            .downcast::<adw::AlertDialog>()
            .unwrap();
        dialog.emit_by_name::<()>("response", &[&response]);
        dialog.close();
        wait_until("undo dialog closed", || {
            controller.window.visible_dialog().is_none()
        })
        .await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    }
    assert!(!undo.is_sensitive());
    println!("MACOS_CHAT_CHANGE_ACTIONS_OK");
    println!("MACOS_CHAT_CHANGED_FILES_OPEN_OK");

    // Copy message puts the prompt on the system pasteboard other apps read.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: "Copied prompt".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Text {
                id: "answer".into(),
                kind: flowmux_state::chat_history::TextKind::Answer,
                text: "Answer text".into(),
                append: false,
                parent: None,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let saved = read_pasteboard().await;
    let copy = find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Copy message")
    })
    .and_downcast::<gtk::Button>()
    .expect("Copy message button");
    copy.emit_clicked();
    wait_for_pasteboard("copied message on the pasteboard", |text| {
        text == Some("Copied prompt")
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

    // The chat's agent session ID copies for use elsewhere, such as a terminal.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Session(
        "0b6f1c9e-session".into(),
    ));
    find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Copy session ID"))
    })
    .and_downcast::<gtk::Button>()
    .expect("Copy session ID button")
    .emit_clicked();
    wait_for_pasteboard("copied session ID on the pasteboard", |text| {
        text == Some("0b6f1c9e-session")
    })
    .await;
    println!("MACOS_CHAT_SESSION_ID_OK");

    // A secondary click on the conversation offers a terminal's pane actions too.
    let labels = chat.pane_menu_labels_for_test();
    for label in [
        "Paste",
        "View session flow",
        "Split Right",
        "Split Down",
        "Copy path",
        "Copy session ID",
        "Close Pane",
    ] {
        assert!(
            labels.iter().any(|item| item == label),
            "{label} in {labels:?}"
        );
    }
    assert!(chat.root.activate_action("pane.copy-path", None).is_ok());
    let cwd = root.to_string_lossy().into_owned();
    wait_for_pasteboard("chat path on the pasteboard", |text| {
        text == Some(cwd.as_str())
    })
    .await;
    assert!(chat.root.activate_action("pane.copy-session", None).is_ok());
    wait_for_pasteboard("chat session ID from the menu", |text| {
        text == Some("0b6f1c9e-session")
    })
    .await;
    println!("MACOS_CHAT_PANE_MENU_OK");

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
    wait_for_pasteboard("selected answer on the pasteboard", |text| {
        text == Some("Answer text")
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

    // Selected text quotes into the reply.
    let answer = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.is_selectable() && label.text() == "Answer text")
    })
    .and_downcast::<gtk::Label>()
    .expect("answer label");
    answer.grab_focus();
    answer.select_region(0, 6);
    assert!(answer.activate_action("transcript.quote", None).is_ok());
    let buffer = composer.buffer();
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
        "> Answer\n\n"
    );
    buffer.set_text("");
    println!("MACOS_CHAT_QUOTE_OK");

    // Dictate sends macOS Dictation to the focused composer; a responder takes it there. The
    // button is hidden until Dictation is reviewed again, and its code is kept working.
    let dictate = find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Dictate")
    })
    .expect("Dictate button");
    assert!(
        !dictate.get_visible(),
        "the Dictate button is hidden for now"
    );
    composer.grab_focus();
    let app =
        objc2_app_kit::NSApplication::sharedApplication(objc2::MainThreadMarker::new().unwrap());
    // SAFETY: only asks which responder would take the action; nothing is sent.
    let target = unsafe { app.targetForAction_to_from(objc2::sel!(startDictation:), None, None) };
    assert!(
        target.is_some(),
        "nothing takes startDictation: from the composer"
    );
    println!("MACOS_CHAT_DICTATION_OK");

    // `@` lists the chat folder's files; choosing one puts its path in the draft.
    std::fs::write(root.join("mention-probe.md"), "").unwrap();
    composer.buffer().set_text("Read @mention-pro");
    let mention = || {
        find(chat.root.upcast_ref(), &|widget| {
            widget.is_mapped()
                && widget
                    .downcast_ref::<gtk::ListBoxRow>()
                    .and_then(|row| row.tooltip_text())
                    .is_some_and(|tip| tip == "@mention-probe.md")
        })
        .and_downcast::<gtk::ListBoxRow>()
    };
    wait_until("file mention listed", || mention().is_some()).await;
    mention().unwrap().emit_activate();
    wait_until("mention completed", || {
        let buffer = composer.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false) == "Read @mention-probe.md "
    })
    .await;
    // A file written after the first listing shows once the list is older than a moment.
    std::fs::write(root.join("mention-later.md"), "").unwrap();
    glib::timeout_future(Duration::from_secs(11)).await;
    composer.buffer().set_text("Read @mention-lat");
    let later = || {
        find(chat.root.upcast_ref(), &|widget| {
            widget.is_mapped()
                && widget
                    .downcast_ref::<gtk::ListBoxRow>()
                    .and_then(|row| row.tooltip_text())
                    .is_some_and(|tip| tip == "@mention-later.md")
        })
        .is_some()
    };
    wait_until("file written later listed", later).await;
    composer.buffer().set_text("");
    println!("MACOS_CHAT_FILE_MENTION_OK");
    // A copied or dropped image file attaches as an image, not as its path or icon.
    let png = root.join("chat-attach.png");
    image::RgbaImage::from_pixel(8, 6, image::Rgba([10, 20, 30, 255]))
        .save(&png)
        .unwrap();
    let files = gtk::gdk::FileList::from_array(&[gtk::gio::File::for_path(&png)]).to_value();
    let chips = || {
        let count = std::cell::Cell::new(0);
        let _ = find(chat.root.upcast_ref(), &|widget| {
            count.set(count.get() + usize::from(widget.has_css_class("flowmux-chat-paste")));
            false
        });
        count.get()
    };
    composer
        .clipboard()
        .set_content(Some(&gtk::gdk::ContentProvider::for_value(&files)))
        .unwrap();
    composer.grab_focus();
    gtk::gio::prelude::ActionGroupExt::activate_action(window, "paste", None);
    wait_until("copied image file attaches", || chips() == 1).await;
    let input = find(chat.root.upcast_ref(), &|widget| {
        widget.has_css_class("flowmux-chat-input")
    })
    .expect("chat input");
    let controllers = input.observe_controllers();
    let drop = (0..controllers.n_items())
        .find_map(|index| controllers.item(index).and_downcast::<gtk::DropTarget>())
        .expect("chat input drop target");
    assert!(drop.emit_by_name::<bool>(
        "drop",
        &[&gtk::glib::BoxedValue(files.clone()), &0.0f64, &0.0f64]
    ));
    wait_until("dropped image file attaches", || chips() == 2).await;
    // Another file is mentioned by its path in the chat's folder.
    let text = gtk::gdk::FileList::from_array(&[gtk::gio::File::for_path(root.join("notes.txt"))]);
    assert!(drop.emit_by_name::<bool>(
        "drop",
        &[&gtk::glib::BoxedValue(text.to_value()), &0.0f64, &0.0f64],
    ));
    assert_eq!(chips(), 2);
    let draft = composer.buffer();
    assert!(draft
        .text(&draft.start_iter(), &draft.end_iter(), false)
        .contains("@notes.txt "));
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Attach files")
    })
    .is_some());
    while let Some(remove) = find(chat.root.upcast_ref(), &|widget| {
        widget.is::<gtk::Button>()
            && widget
                .parent()
                .is_some_and(|parent| parent.has_css_class("flowmux-chat-paste"))
    }) {
        remove.downcast::<gtk::Button>().unwrap().emit_clicked();
    }
    println!("MACOS_CHAT_IMAGE_ATTACH_OK");
    composer.buffer().set_text("");
    // A file dragged from Finder reaches the chat through AppKit's dragging calls on the window.
    native_file_drop(controller, &input, &png).await;
    wait_until("Finder file drop attaches", || chips() == 1).await;
    while let Some(remove) = find(chat.root.upcast_ref(), &|widget| {
        widget.is::<gtk::Button>()
            && widget
                .parent()
                .is_some_and(|parent| parent.has_css_class("flowmux-chat-paste"))
    }) {
        remove.downcast::<gtk::Button>().unwrap().emit_clicked();
    }
    println!("MACOS_CHAT_FINDER_DROP_OK");
    multiline_drag(
        controller,
        &chat,
        "Alpha line one\nBravo line two\nCharlie line three",
        "Alpha line one\nBravo line two\nCharlie line three",
    )
    .await;
    multiline_drag(
        controller,
        &chat,
        "Alpha line one\n\nBravo line two\n\nCharlie line three",
        "Alpha line one\nBravo line two\nCharlie line three",
    )
    .await;
    println!("MACOS_CHAT_MULTILINE_DRAG_OK");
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
    // ACP agents have no native fork, so the chat does not offer one.
    assert!(find_button(chat.root.upcast_ref(), "Fork conversation")
        .is_some_and(|fork| !fork.is_visible()));

    let turn_time = send
        .prev_sibling()
        .and_downcast::<gtk::Label>()
        .expect("turn time left of Send");
    // A turn still running when the window attaches again keeps counting from its start.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![flowmux_state::chat_history::Record::Begin {
            prompt: "Long task".into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        }],
        busy: true,
        elapsed: Some(90),
        native_id: None,
        settings: Settings::default(),
    });
    let timer = || {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::ToggleButton>()
                .and_then(|button| button.label())
                .is_some_and(|label| label.starts_with("Working · "))
        })
        .and_downcast::<gtk::ToggleButton>()
        .and_then(|button| button.label())
        .map(|label| label.to_string())
    };
    assert_eq!(timer().as_deref(), Some("Working · 1m 30s"));
    assert_eq!(turn_time.label(), "1m 30s");
    wait_until("reattached turn's time advances", || {
        timer().is_some_and(|label| label != "Working · 1m 30s")
            && turn_time.is_mapped()
            && turn_time.label() != "1m 30s"
    })
    .await;
    println!("MACOS_CHAT_REATTACHED_TIMER_OK");
    // The tokens a turn read and wrote follow its time.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Spent {
        input: 43_012,
        output: 850,
        cost: Some(0.0042),
    });
    assert!(timer().is_some_and(|label| label.ends_with("s · 43k in · 850 out · $0.0042")));
    println!("MACOS_CHAT_TURN_TOKENS_OK");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Completed".into(),
        detail: None,
    });
    let finished = turn_time.label();
    assert!(finished.starts_with("Took 1m "));
    glib::timeout_future(Duration::from_millis(1100)).await;
    assert!(turn_time.is_mapped());
    assert_eq!(turn_time.label(), finished);
    println!("MACOS_CHAT_COMPOSER_TIMER_OK {finished}");
    // Back to the idle chat the rest of the checks expect.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: Vec::new(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });

    // Attaching again keeps a model chosen since; only a new connection restores the saved one.
    let model = |id: &str| crate::ui::chat_runtime::Choice {
        id: id.into(),
        label: format!("Model {id}"),
        description: String::new(),
    };
    let catalog = Catalog {
        models: crate::ui::chat_runtime::Menu {
            choices: vec![model("a"), model("b")],
            current: Some("a".into()),
        },
        // Model b offers a speed, which shows once it is chosen.
        model_speeds: [(
            "b".to_owned(),
            crate::ui::chat_runtime::Menu {
                choices: vec![crate::ui::chat_runtime::Choice {
                    id: "fast".into(),
                    label: "Fast".into(),
                    description: String::new(),
                }],
                current: None,
            },
        )]
        .into(),
        ..Catalog::default()
    };
    chat.handle_for_test(crate::ui::chat_runtime::Event::Ready(catalog.clone()));
    let row = find(chat.root.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::ListBoxRow>().is_some_and(|row| {
            row.child()
                .and_downcast::<gtk::Label>()
                .is_some_and(|label| label.label() == "Model b")
        })
    })
    .and_downcast::<gtk::ListBoxRow>()
    .expect("model choice");
    let models = row.parent().and_downcast::<gtk::ListBox>().unwrap();
    let speed_shown = || {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label() == "Fast")
        })
        .is_some()
    };
    assert!(!speed_shown());
    models.select_row(Some(&row));
    assert!(speed_shown(), "model b's speed");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: Vec::new(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings {
            model: Some("a".into()),
            ..Settings::default()
        },
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Ready(catalog));
    let chosen = models
        .selected_row()
        .and_then(|row| row.child().and_downcast::<gtk::Label>())
        .map(|label| label.label().to_string());
    assert_eq!(
        chosen.as_deref(),
        Some("Model b"),
        "the chosen model was replaced"
    );
    println!("MACOS_CHAT_REATTACH_KEEPS_CHOICE_OK");

    // Showing all the in-memory turns still leaves access to older saved turns.
    let mut records = Vec::new();
    for n in 0..30 {
        records.push(flowmux_state::chat_history::Record::Begin {
            prompt: format!("Prompt {n}"),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        });
        records.push(flowmux_state::chat_history::Record::Text {
            id: format!("t{n}"),
            kind: flowmux_state::chat_history::TextKind::Answer,
            text: format!("Earlier answer {n}"),
            append: false,
            parent: None,
        });
        records.push(flowmux_state::chat_history::Record::Finished {
            verifications: Vec::new(),
            status: "Completed".into(),
            detail: None,
            elapsed: 1,
            checkpoint: None,
            start: None,
            spent: None,
        });
    }
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 12,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records,
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let drawn = |text: &str| {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label() == text)
        })
        .is_some()
    };
    // Turns replayed out of sight draw their text only once shown.
    assert!(drawn("Earlier answer 29") && !drawn("Earlier answer 0"));
    let position = scroller.vadjustment();
    wait_for_paint(&chat.root).await;
    wait_until("following the last saved turn", || {
        position.value() > 8.0 && position.upper() - position.page_size() - position.value() < 1.0
    })
    .await;
    let reading = position.value() - 4.0;
    position.set_value(reading);
    let latest = find(chat.root.upcast_ref(), &|w| {
        w.tooltip_text().as_deref() == Some("Jump to latest")
    })
    .unwrap();
    assert!(
        latest.is_visible(),
        "a small upward scroll leaves follow mode"
    );
    chat.flush_for_test();
    glib::timeout_future(Duration::from_millis(90)).await;
    assert!(
        (position.value() - reading).abs() < 1.0,
        "a small upward scroll keeps the reader's place"
    );
    find_button(chat.root.upcast_ref(), "Show earlier messages")
        .expect("Show earlier messages")
        .emit_clicked();
    wait_until("earlier answer drawn", || drawn("Earlier answer 0")).await;
    let earlier = find_button(chat.root.upcast_ref(), "Show earlier messages").unwrap();
    assert!(earlier.is_visible());
    earlier.emit_clicked();
    // Something new while reading back says so on the way down.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Began {
        message: crate::ui::chat_runtime::Message {
            text: "Claude continued".into(),
            images: Vec::new(),
        },
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Completed".into(),
        detail: None,
    });
    let progress = find(chat.root.upcast_ref(), &|w| w.is::<gtk::Spinner>()).unwrap();
    wait_until("history read settles", || !progress.is_visible()).await;
    assert!(
        drawn("Claude continued"),
        "a stale page must preserve the newer turn"
    );
    assert!(drawn("New messages"), "new messages below");
    // Back at the latest page, the earlier turns let go of their text, and draw it once shown.
    find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Jump to latest")
    })
    .and_downcast::<gtk::Button>()
    .expect("Jump to latest")
    .emit_clicked();
    wait_until("earlier text let go", || {
        !drawn("Earlier answer 0") && drawn("Earlier answer 29") && !drawn("New messages")
    })
    .await;
    find_button(chat.root.upcast_ref(), "Show earlier messages")
        .expect("Show earlier messages")
        .emit_clicked();
    wait_until("earlier answer drawn again", || drawn("Earlier answer 0")).await;
    println!("MACOS_CHAT_SHOW_EARLIER_OK");

    // A 40-turn conversation: the rail shows 30 of its messages, marks the gaps between them,
    // and previews a message by its prompt alone.
    {
        let mut records = Vec::new();
        for n in 0..40 {
            records.push(serde_json::json!({"type":"begin","prompt":format!("Rail prompt {n}")}));
            records.push(
                serde_json::json!({"type":"text","id":format!("r{n}"),"kind":"answer",
            "text":format!("Rail answer {n}"),"append":false}),
            );
            records.push(
            serde_json::json!({"type":"finished","status":"Completed","detail":null,"elapsed":1}),
        );
        }
        chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
            skipped: 0,
            skipped_completed: 0,
            skipped_spent: Default::default(),
            records: serde_json::from_value(serde_json::Value::Array(records)).unwrap(),
            busy: false,
            elapsed: None,
            native_id: None,
            settings: Settings::default(),
        });
        let rail = find(chat.root.upcast_ref(), &|widget| {
            widget.has_css_class("flowmux-chat-rail")
        })
        .expect("rail");
        let children = || {
            let mut children = Vec::new();
            let mut child = rail.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                children.push(widget);
            }
            children
        };
        wait_until("rail rebuilt for 40 turns", || {
            children()
                .iter()
                .filter(|widget| widget.is::<gtk::Button>())
                .count()
                == 30
        })
        .await;
        let not_shown: usize = children()
            .iter()
            .filter(|widget| widget.has_css_class("flowmux-chat-rail-gap"))
            .map(|gap| {
                let tooltip = gap.tooltip_text().unwrap_or_default();
                tooltip.split(' ').next().unwrap().parse::<usize>().unwrap()
            })
            .sum();
        assert_eq!(not_shown, 10, "gaps count the messages left out");
        let first = children()
            .into_iter()
            .find(|widget| widget.is::<gtk::Button>())
            .unwrap();
        let hover = first
            .observe_controllers()
            .into_iter()
            .filter_map(Result::ok)
            .find_map(|controller| controller.downcast::<gtk::EventControllerMotion>().ok())
            .expect("rail mark hover");
        hover.emit_by_name::<()>("enter", &[&1.0f64, &1.0f64]);
        let preview = find(chat.root.upcast_ref(), &|widget| {
            widget.has_css_class("flowmux-chat-rail-preview")
        })
        .and_downcast::<gtk::Label>()
        .expect("rail preview");
        wait_until("rail preview shown", || preview.is_visible()).await;
        assert_eq!(preview.text(), "Rail prompt 0");
        hover.emit_by_name::<()>("leave", &[]);
    }
    println!("MACOS_CHAT_RAIL_GAPS_OK");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: Vec::new(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    wait_for_paint(&chat.root).await;

    // A turn Claude began itself shows its reason as a note, not as the user's message,
    // and offers no Retry, which would send that note.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Began {
        message: crate::ui::chat_runtime::Message {
            text: "Claude continued".into(),
            images: Vec::new(),
        },
    });
    // A plan to approve reads as Markdown, not as its source.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Prompt(
        crate::ui::chat_runtime::Prompt {
            id: "plan".into(),
            title: "Approve Claude's plan?".into(),
            detail: "## Plan\n\n- **Read** the parser\n- Fix the bug".into(),
            choices: vec!["Approve plan".into(), "Keep planning".into()],
            questions: Vec::new(),
            markdown: true,
            allow_once: None,
            allow_marked: true,
        },
    ));
    let plan = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "Read the parser")
    });
    assert!(
        plan.is_some(),
        "the plan's list item reads without its Markdown"
    );
    // A waiting request also shows above the composer until it is answered.
    let dock = find(chat.root.upcast_ref(), &|widget| {
        widget.has_css_class("flowmux-chat-dock")
    })
    .expect("dock above the composer");
    assert!(
        dock.is_visible(),
        "the waiting request shows above the composer"
    );
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text().contains("**Read**"))
    })
    .is_none());
    chat.handle_for_test(crate::ui::chat_runtime::Event::PromptResolved {
        id: "plan".into(),
        label: "Approve plan".into(),
        answers: Vec::new(),
    });
    assert!(!dock.is_visible(), "an answered request leaves the dock");
    println!("MACOS_CHAT_PLAN_MARKDOWN_OK");

    // A question with several answers takes each chosen option, and shows what they mean.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Prompt(
        crate::ui::chat_runtime::Prompt {
            id: "colours".into(),
            title: "Question from Claude".into(),
            detail: String::new(),
            choices: vec!["Answer".into(), "Skip".into()],
            questions: vec![crate::ui::chat_runtime::Question {
                id: "Which colours?".into(),
                title: "Which colours?".into(),
                options: vec!["Red".into(), "Blue".into()],
                secret: false,
                descriptions: vec!["Warm".into(), String::new()],
                multiple: true,
            }],
            markdown: false,
            allow_once: None,
            allow_marked: true,
        },
    ));
    for option in ["Red", "Blue"] {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::CheckButton>()
                .is_some_and(|toggle| toggle.label().as_deref() == Some(option))
        })
        .and_downcast::<gtk::CheckButton>()
        .expect("option")
        .set_active(true);
    }
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Entry>()
            .is_some_and(|entry| entry.text() == "Red, Blue")
    })
    .is_some());
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.label() == "Warm")
    })
    .is_some());
    assert!(find_button(chat.root.upcast_ref(), "Skip").is_some());
    println!("MACOS_CHAT_QUESTION_CARD_OK");

    // Once a question is answered or skipped, its options and answer no longer change.
    let options = |names: &[&str]| -> Vec<gtk::CheckButton> {
        names
            .iter()
            .map(|option| {
                find(chat.root.upcast_ref(), &|widget| {
                    widget
                        .downcast_ref::<gtk::CheckButton>()
                        .is_some_and(|toggle| toggle.label().as_deref() == Some(*option))
                })
                .and_downcast::<gtk::CheckButton>()
                .expect("option")
            })
            .collect()
    };
    let answered = options(&["Red", "Blue"]);
    find_button(chat.root.upcast_ref(), "Answer")
        .expect("Answer")
        .emit_clicked();
    chat.handle_for_test(crate::ui::chat_runtime::Event::PromptResolved {
        id: "colours".into(),
        label: "Answered".into(),
        answers: vec!["Red, Blue".into()],
    });
    assert!(answered
        .iter()
        .all(|toggle| toggle.is_active() && !toggle.is_sensitive()));
    chat.handle_for_test(crate::ui::chat_runtime::Event::Prompt(
        crate::ui::chat_runtime::Prompt {
            id: "size".into(),
            title: "Question from Claude".into(),
            detail: String::new(),
            choices: vec!["Answer".into(), "Skip".into()],
            questions: vec![crate::ui::chat_runtime::Question {
                id: "Which size?".into(),
                title: "Which size?".into(),
                options: vec!["Small".into(), "Large".into()],
                secret: false,
                descriptions: Vec::new(),
                multiple: false,
            }],
            markdown: false,
            allow_once: None,
            allow_marked: true,
        },
    ));
    let skipped = options(&["Small", "Large"]);
    assert!(skipped.iter().all(|toggle| toggle.is_sensitive()));
    chat.handle_for_test(crate::ui::chat_runtime::Event::PromptResolved {
        id: "size".into(),
        label: "Skipped".into(),
        answers: Vec::new(),
    });
    assert!(skipped
        .iter()
        .all(|toggle| !toggle.is_active() && !toggle.is_sensitive()));
    println!("MACOS_CHAT_ANSWERED_QUESTION_LOCKED_OK");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Interrupted".into(),
        detail: None,
    });
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
            label.label() == "Claude continued" && label.has_css_class("caption")
        })
    })
    .is_some());
    assert!(find_button(chat.root.upcast_ref(), "Retry").is_none());
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: Vec::new(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    println!("MACOS_CHAT_OWN_TURN_OK");

    // A long message shows its start until it is opened.
    let long = (1..=20)
        .map(|n| format!("Long prompt line {n}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: long,
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let shown = |text: &str| {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label() == text)
        })
        .is_some()
    };
    assert!(!shown("Long prompt line 20"));
    find_button(chat.root.upcast_ref(), "Show full message")
        .expect("Show full message")
        .emit_clicked();
    assert!(shown("Long prompt line 20"));
    // Find opens a folded message that holds its words past the part shown.
    find_button(chat.root.upcast_ref(), "Show less")
        .expect("Show less")
        .emit_clicked();
    assert!(!shown("Long prompt line 20"));
    assert!(chat.find_for_test());
    let entry = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::SearchEntry>()
            .is_some_and(|entry| {
                entry.placeholder_text().as_deref() == Some("Find in conversation")
            })
    })
    .and_downcast::<gtk::SearchEntry>()
    .expect("find entry");
    entry.set_text("prompt line 20");
    wait_until("find opened the folded message", || {
        shown("Long prompt line 20")
    })
    .await;
    entry.emit_by_name::<()>("stop-search", &[]);
    assert!(find_button(chat.root.upcast_ref(), "Show less").is_some());
    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: Vec::new(),
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    println!("MACOS_CHAT_LONG_PROMPT_FOLD_OK");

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
    let turn_time = send
        .prev_sibling()
        .and_downcast::<gtk::Label>()
        .expect("turn time left of Send");
    let working = turn_time
        .prev_sibling()
        .and_downcast::<gtk::Spinner>()
        .expect("spinner left of the turn time");
    assert!(!working.is_visible());
    assert!(!turn_time.is_visible());
    composer.buffer().set_text("First message");
    wait_until("first Send", || {
        send.label().as_deref() == Some("Send") && send.is_sensitive()
    })
    .await;
    send.emit_clicked();
    assert_eq!(turn_time.label(), "0s");
    wait_for_agents(controller, "running turn listed", |agents| {
        agents == [(second, "Working".to_string())]
    })
    .await;
    // The conversation's first message names its tab.
    let mut title = None;
    for _ in 0..50 {
        title = controller.store.surface_title(pane, second).await;
        if title.as_deref() == Some("First message") {
            break;
        }
        glib::timeout_future(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(title.as_deref(), Some("First message"));
    println!("MACOS_CHAT_TAB_NAME_OK");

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
    // An ACP agent takes a message when its turn ends: Send next puts it first and leaves
    // the running turn alone.
    find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref()
            == Some("Send next · Goes first when the running turn ends")
    })
    .and_downcast::<gtk::Button>()
    .expect("Send next button")
    .emit_clicked();
    wait_until("send next explained", || {
        find(chat.root.upcast_ref(), &|widget| {
            widget.is_mapped()
                && widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                    label.label()
                        == "This agent takes a message when its turn ends; this one goes first."
                })
        })
        .is_some()
    })
    .await;
    glib::timeout_future(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        controller.sidebar.activity_row_statuses(),
        [(second, "Working".to_string())],
        "Send next stopped the running turn"
    );
    assert_eq!(
        send.icon_name().as_deref(),
        Some("media-playback-stop-symbolic")
    );
    println!("MACOS_CHAT_SEND_NEXT_KEEPS_TURN_OK");
    println!("MACOS_CHAT_SEND_LABEL_OK");
    // A queued message can move ahead of an earlier one.
    composer.buffer().set_text("Third message");
    send.emit_clicked();
    let queued = || {
        let order = std::cell::RefCell::new(Vec::new());
        let _ = find(chat.root.upcast_ref(), &|widget| {
            if let Some(label) = widget
                .downcast_ref::<gtk::Label>()
                .filter(|_| widget.is_mapped())
            {
                for text in ["Second message", "Third message"] {
                    if label.label().trim() == text {
                        order.borrow_mut().push(text);
                    }
                }
            }
            false
        });
        order.into_inner()
    };
    wait_until("third message queued", || {
        queued() == ["Second message", "Third message"]
    })
    .await;
    let draft = composer.buffer();
    let draft_text = || draft.text(&draft.start_iter(), &draft.end_iter(), false);
    draft.set_text("Unsent draft");
    tip_button(chat.root.upcast_ref(), "Edit queued message").emit_clicked();
    assert_eq!(draft_text(), "Second message");
    draft.set_text("Discard this edit");
    tip_button(chat.root.upcast_ref(), "Cancel queued edit").emit_clicked();
    assert_eq!(draft_text(), "Unsent draft");
    assert_eq!(queued(), ["Second message", "Third message"]);
    tip_button(chat.root.upcast_ref(), "Edit queued message").emit_clicked();
    draft.set_text("Edited message");
    send.emit_clicked();
    assert_eq!(draft_text(), "Unsent draft");
    tip_button(chat.root.upcast_ref(), "Edit queued message").emit_clicked();
    assert_eq!(draft_text(), "Edited message");
    draft.set_text("Second message");
    send.emit_clicked();
    draft.set_text("");
    tip_button(chat.root.upcast_ref(), "Move queued message down").emit_clicked();
    assert_eq!(queued(), ["Third message", "Second message"]);
    tip_button(chat.root.upcast_ref(), "Move queued message down").emit_clicked();
    assert_eq!(queued(), ["Second message", "Third message"]);
    println!("MACOS_CHAT_QUEUE_EDIT_OK");
    find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Move queued message up") && widget.is_sensitive()
    })
    .and_downcast::<gtk::Button>()
    .expect("Move up")
    .emit_clicked();
    wait_until("third message moved up", || {
        queued() == ["Third message", "Second message"]
    })
    .await;
    find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Remove queued message")
    })
    .and_downcast::<gtk::Button>()
    .expect("Remove")
    .emit_clicked();
    wait_until("third message removed", || queued() == ["Second message"]).await;
    println!("MACOS_CHAT_QUEUE_ORDER_OK");
    // A sent message shows when it was sent.
    let now = chrono::Local::now().format("%H:%M").to_string();
    let earlier = (chrono::Local::now() - chrono::Duration::minutes(1))
        .format("%H:%M")
        .to_string();
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
            label.has_css_class("caption") && (label.label() == now || label.label() == earlier)
        })
    })
    .is_some());
    println!("MACOS_CHAT_SENT_TIME_OK");
    // An ACP agent cannot copy a conversation, so its prompts offer no fork.
    assert!(find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Fork from here")
    })
    .is_some_and(|fork| !fork.is_visible()));

    // The outline's search finds a turn by the agent's reply, not only by its prompt.
    let outline = find(chat.root.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Conversation outline")
    })
    .and_downcast::<gtk::MenuButton>()
    .expect("outline button");
    wait_until("reply shown", || {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label().contains("Smoke reply"))
        })
        .is_some()
    })
    .await;
    outline.popup();
    let search = find(outline.upcast_ref(), &|widget| {
        widget.is::<gtk::SearchEntry>()
    })
    .and_downcast::<gtk::SearchEntry>()
    .expect("outline search");
    let shown = || {
        let list = find(outline.upcast_ref(), &|widget| widget.is::<gtk::ListBox>())
            .and_downcast::<gtk::ListBox>()
            .expect("outline list");
        (0..)
            .map_while(|index| list.row_at_index(index))
            .filter(|row| row.is_child_visible())
            .count()
    };
    search.set_text("smoke REPLY");
    wait_until("turn found by its reply", || shown() == 1).await;
    search.set_text("not in this chat");
    wait_until("no turn found", || shown() == 0).await;
    outline.popdown();
    println!("MACOS_CHAT_SEARCH_OK");

    // A new conversation takes the queue and the draft along, and sends the queue once ready.
    composer.buffer().set_text("Kept draft");
    let dialog = open_new_conversation_prompt(controller, &chat.root).await;
    dialog.emit_by_name::<()>("response", &[&"clear"]);
    dialog.close();
    wait_until("running chat replaced", || {
        let registry = controller.pane_registry.borrow();
        registry.chats.len() == 1 && !registry.chats.contains_key(&second)
    })
    .await;
    let second = only_chat(controller);
    let chat = controller.pane_registry.borrow().chats[&second].clone();
    let composer = find(chat.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .and_downcast::<gtk::TextView>()
    .expect("composer");
    let buffer = composer.buffer();
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
        "Kept draft"
    );
    wait_for_agents(controller, "carried message sent", |agents| {
        agents == [(second, "Working".to_string())]
    })
    .await;
    println!("MACOS_CHAT_NEW_CONVERSATION_CARRIES_QUEUE_OK");

    // A turn the agent could not finish offers Retry, which sends its message again.
    // A message steered into the failed turn goes again with it.
    chat.handle_for_test(crate::ui::chat_runtime::Event::Steered {
        message: crate::ui::chat_runtime::Message {
            text: "And this".into(),
            images: Vec::new(),
        },
    });
    chat.handle_for_test(crate::ui::chat_runtime::Event::Finished {
        status: "Failed".into(),
        detail: Some("Smoke failure".into()),
    });
    let prompts = || {
        let mut count = 0;
        let mut stack = vec![chat.root.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = stack.pop() {
            if widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label().starts_with("Second message"))
            {
                count += 1;
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                stack.push(next);
            }
        }
        count
    };
    let before = prompts();
    find_button(chat.root.upcast_ref(), "Retry")
        .expect("Retry on the failed turn")
        .emit_clicked();
    wait_until("message sent again", || prompts() > before).await;
    // The steered message shows in the failed turn and again in the one sent anew.
    let steered = std::cell::Cell::new(0);
    let _ = find(chat.root.upcast_ref(), &|widget| {
        if widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.label() == "And this")
        {
            steered.set(steered.get() + 1);
        }
        false
    });
    assert_eq!(steered.get(), 2);
    println!("MACOS_CHAT_RETRY_OK");

    // Code Review and browser feedback can go to a chat tab, which takes it as a message.
    let workspace = controller
        .pane_registry
        .borrow()
        .workspace_of_pane(pane)
        .expect("chat workspace");
    let target = controller
        .feedback_targets()
        .await
        .into_iter()
        .find(|(owner, target)| *owner == workspace && target.surface == second)
        .map(|(_, target)| target)
        .expect("the chat is a feedback target");
    assert!(target.label.starts_with("Gemini · "), "{}", target.label);
    let delivered = controller
        .deliver_feedback(workspace, &target, "Review feedback for the chat", || {})
        .await;
    assert_eq!(delivered, Ok((workspace, pane, second)));
    wait_until("feedback reached the chat", || {
        chat.queued() > 0
            || find(chat.root.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == "Review feedback for the chat")
            })
            .is_some()
    })
    .await;
    println!("MACOS_CHAT_FEEDBACK_TARGET_OK");

    // Continue in a terminal ends the session, so neither the agent nor the Agent Host
    // outlives the smoke, and opens the terminal only once the Host says it ended.
    let terminals = || -> Vec<SurfaceId> {
        controller
            .pane_registry
            .borrow()
            .terminals
            .keys()
            .copied()
            .collect()
    };
    let before = terminals();
    // The feedback above may still be a running turn; a running turn keeps the session.
    wait_until("chat free", || chat.control_state() == "ready").await;
    chat.handle_for_test(crate::ui::chat_runtime::Event::Session(
        "2f0c5c58-6f2e-4c8e-9a51-6f0f3b1d2a10".into(),
    ));
    chat.continue_in_terminal_for_test();
    wait_for_agents(controller, "ended chat removed", |agents| agents.is_empty()).await;
    let opened = glib::future_with_timeout(std::time::Duration::from_secs(30), async {
        while !terminals().iter().any(|surface| !before.contains(surface)) {
            glib::timeout_future(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        opened.is_ok(),
        "terminal opened once the chat ended; chat notice {:?}, window toast {:?}",
        chat.notice(),
        controller.clipboard_toast.label.text()
    );
    println!("MACOS_CHAT_TERMINAL_AFTER_END_OK");
    // The chat ran the agent with `--acp`; the terminal now resumes it on its own.
    let agent_path = format!("{} --acp", agent.to_string_lossy());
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
    check_new_workspace_folder(controller, pane, root).await;
    check_background_chat(controller, pane, root).await;

    // Continue in a terminal opens the chat's session in a terminal tab of the same pane.
    let before: Vec<_> = controller
        .pane_registry
        .borrow()
        .terminals
        .keys()
        .copied()
        .collect();
    controller
        .continue_chat_in_terminal(
            pane,
            "Gemini",
            root.to_path_buf(),
            "2f0c5c58-6f2e-4c8e-9a51-6f0f3b1d2a10".into(),
        )
        .await;
    let opened: Vec<_> = controller
        .pane_registry
        .borrow()
        .terminals
        .keys()
        .copied()
        .filter(|surface| !before.contains(surface))
        .collect();
    assert_eq!(opened.len(), 1, "one terminal tab for the session");
    assert_eq!(
        controller
            .pane_registry
            .borrow()
            .pane_for_surface(opened[0]),
        Some(pane),
        "the terminal opens beside the chat"
    );
    println!("MACOS_CHAT_CONTINUE_IN_TERMINAL_OK");

    // Agent sessions open a Claude or Codex session as a chat; other agents' stay in terminals.
    let panel = &controller.sessions.panel;
    assert_eq!(panel.open_chat.label().as_deref(), Some("Open as Chat"));
    let generation = panel.generation.get();
    controller
        .dispatch(GtkCommand::SessionPanel(
            crate::ui::session_panel::SessionPanelAction::OpenAsChat {
                session: flowmux_state::session_history::HistorySession {
                    agent: flowmux_state::session_history::SessionAgent::Gemini,
                    id: "2f0c5c58-6f2e-4c8e-9a51-6f0f3b1d2a10".into(),
                    title: String::new(),
                    summary: String::new(),
                    cwd: root.to_path_buf(),
                    modified: std::time::SystemTime::now(),
                    path: std::path::PathBuf::new(),
                },
                generation,
            },
        ))
        .await;
    assert_eq!(
        panel.status.text(),
        "Only Claude and Codex sessions open as a chat."
    );
    // A session listed from another agent home stays out of a chat, which could not find it.
    controller
        .dispatch(GtkCommand::SessionPanel(
            crate::ui::session_panel::SessionPanelAction::OpenAsChat {
                session: flowmux_state::session_history::HistorySession {
                    agent: flowmux_state::session_history::SessionAgent::Claude,
                    id: "2f0c5c58-6f2e-4c8e-9a51-6f0f3b1d2a10".into(),
                    title: String::new(),
                    summary: String::new(),
                    cwd: root.to_path_buf(),
                    modified: std::time::SystemTime::now(),
                    path: root.join("other-home/session.jsonl"),
                },
                generation,
            },
        ))
        .await;
    assert_eq!(
        panel.status.text(),
        "This session belongs to another agent home. Resume it in a terminal instead."
    );
    println!("MACOS_CHAT_OPEN_AS_CHAT_OK");

    // A handed-off conversation opens in another agent's chat, in its message for review.
    let before: Vec<_> = controller
        .pane_registry
        .borrow()
        .chats
        .keys()
        .copied()
        .collect();
    // An agent that cannot chat on this machine opens no tab.
    controller
        .dispatch(GtkCommand::HandOffChat {
            pane,
            agent: Provider::Cline.name().into(),
            cwd: root.to_path_buf(),
            draft: "Continue this conversation, which I had with Claude.".into(),
        })
        .await;
    assert_eq!(controller.pane_registry.borrow().chats.len(), before.len());
    controller
        .dispatch(GtkCommand::HandOffChat {
            pane,
            agent: Provider::OpenCode.name().into(),
            cwd: root.to_path_buf(),
            draft: "Continue this conversation, which I had with Claude.".into(),
        })
        .await;
    let (handed_surface, handed) = controller
        .pane_registry
        .borrow()
        .chats
        .iter()
        .find(|(surface, _)| !before.contains(surface))
        .map(|(surface, chat)| (*surface, chat.clone()))
        .expect("the handed-off chat");
    let composer = find(handed.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .and_downcast::<gtk::TextView>()
    .expect("composer");
    let buffer = composer.buffer();
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
        "Continue this conversation, which I had with Claude."
    );
    // End it, so neither its agent nor the Agent Host outlives the smoke.
    wait_until("handed-off chat connected", || {
        find_button(handed.root.upcast_ref(), "End session").is_some_and(|end| end.is_sensitive())
    })
    .await;
    find_button(handed.root.upcast_ref(), "End session")
        .unwrap()
        .emit_clicked();
    // Only this chat's row: an agent an earlier step started in a terminal can still be
    // listed while it exits.
    wait_for_agents(controller, "handed-off chat ended", |agents| {
        agents.iter().all(|(surface, _)| *surface != handed_surface)
    })
    .await;
    println!("MACOS_CHAT_HAND_OFF_OK");

    // A web link in an answer opens in Flowmux's browser: in a new split beside the chat
    // first, then as another tab of that browser pane.
    let records: serde_json::Value = serde_json::json!([
        {"type":"begin","prompt":"Where are the docs?"},
        {"type":"text","id":"links","kind":"answer","append":false,
            "text":"See [the guide](https://example.com/guide) and [the API](https://example.com/api)."},
        {"type":"finished","status":"Completed","detail":null,"elapsed":1}
    ]);
    handed.handle_for_test(
        serde_json::from_value(serde_json::json!({"Attached":{"records":records,"busy":false,
            "elapsed":null,"native_id":null,"settings":serde_json::to_value(Settings::default()).unwrap()}}))
        .unwrap(),
    );
    let link = || {
        find(handed.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.label().contains("https://example.com/guide"))
        })
        .and_downcast::<gtk::Label>()
    };
    wait_until("answer with links shown", || link().is_some()).await;
    let browsers = || {
        let registry = controller.pane_registry.borrow();
        let tabs = registry.browsers.len();
        let panes: std::collections::HashSet<_> = registry
            .browsers
            .keys()
            .filter_map(|surface| registry.pane_for_surface(*surface))
            .collect();
        (tabs, panes)
    };
    let (tabs, panes) = browsers();
    assert!(panes.is_empty(), "no browser pane before the first link");
    assert!(link()
        .unwrap()
        .emit_by_name::<bool>("activate-link", &[&"https://example.com/guide"]));
    wait_until("first link opens a browser split", || {
        let (now, panes) = browsers();
        now == tabs + 1 && panes.len() == 1
    })
    .await;
    let (_, opened) = browsers();
    let chat_pane = {
        let registry = controller.pane_registry.borrow();
        registry
            .chats
            .iter()
            .find(|(_, chat)| chat.root == handed.root)
            .and_then(|(surface, _)| registry.pane_for_surface(*surface))
    };
    assert!(chat_pane.is_some_and(|chat| !opened.contains(&chat)));
    assert!(link()
        .unwrap()
        .emit_by_name::<bool>("activate-link", &[&"https://example.com/api"]));
    wait_until("second link reuses that browser pane", || {
        let (now, panes) = browsers();
        now == tabs + 2 && panes == opened
    })
    .await;
    println!("MACOS_CHAT_LINK_OPENS_IN_BROWSER_OK");
}

/// A native drag from the first to the last line of a prompt selects every line.
async fn multiline_drag(
    controller: &WindowController,
    chat: &crate::ui::chat_pane::ChatPane,
    prompt: &str,
    expected: &str,
) {
    use gtk::glib::translate::ToGlibPtr;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
    use objc2_foundation::{NSPoint, NSRect};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn gdk_macos_surface_get_native_window(
            surface: *mut gtk::gdk::ffi::GdkSurface,
        ) -> *mut std::ffi::c_void;
        fn CGEventCreate(source: *const std::ffi::c_void) -> *const std::ffi::c_void;
        fn CGEventGetLocation(event: *const std::ffi::c_void) -> NSPoint;
        fn CGWarpMouseCursorPosition(point: NSPoint) -> i32;
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> NSRect;
        fn CFRelease(value: *const std::ffi::c_void);
    }
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
        fn sel_registerName(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
        fn class_getClassMethod(
            class: *mut std::ffi::c_void,
            selector: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn method_setImplementation(
            method: *mut std::ffi::c_void,
            imp: *const std::ffi::c_void,
        ) -> *const std::ffi::c_void;
    }
    // GDK reads held buttons from +[NSEvent pressedMouseButtons], which posted events
    // leave untouched; report the left button while this drag holds it.
    static PRESSED: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn pressed_buttons(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> usize {
        PRESSED.load(Ordering::Relaxed)
    }
    struct Restore(NSPoint, *mut std::ffi::c_void, *const std::ffi::c_void);
    impl Drop for Restore {
        fn drop(&mut self) {
            PRESSED.store(0, Ordering::Relaxed);
            unsafe {
                method_setImplementation(self.1, self.2);
                CGWarpMouseCursorPosition(self.0);
            }
        }
    }

    chat.handle_for_test(crate::ui::chat_runtime::Event::Attached {
        skipped: 0,
        skipped_completed: 0,
        skipped_spent: Default::default(),
        records: vec![
            flowmux_state::chat_history::Record::Begin {
                prompt: prompt.into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            flowmux_state::chat_history::Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 1,
                checkpoint: None,
                start: None,
                spent: None,
            },
        ],
        busy: false,
        elapsed: None,
        native_id: None,
        settings: Settings::default(),
    });
    let mut labels = Vec::new();
    wait_until("multi-line prompt shown", || {
        labels = find(chat.root.upcast_ref(), &|widget| {
            widget.is_mapped()
                && widget.widget_name() == "flowmux-chat-user"
                && prompt_labels(widget)
                    .iter()
                    .map(|label| label.text())
                    .collect::<Vec<_>>()
                    .join("\n")
                    == expected
        })
        .map(|bubble| prompt_labels(&bubble))
        .unwrap_or_default();
        !labels.is_empty()
    })
    .await;
    let window = &controller.window;
    // The previous check restored the window size; the resize lands asynchronously.
    let (width, height) = window.default_size();
    wait_until("window size settled", || {
        window.width() == width && window.height() == height
    })
    .await;
    let (first, last) = (&labels[0], labels.last().unwrap());
    wait_for_paint(first).await;

    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let native = unsafe {
        &*gdk_macos_surface_get_native_window(window.surface().unwrap().to_glib_none().0)
            .cast::<NSWindow>()
    };
    app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    native.makeKeyAndOrderFront(None);
    wait_until("drag window active", || native.isKeyWindow()).await;
    let _restore = unsafe {
        let event = CGEventCreate(std::ptr::null());
        let pointer = CGEventGetLocation(event);
        CFRelease(event);
        let method = class_getClassMethod(
            objc_getClass(c"NSEvent".as_ptr()),
            sel_registerName(c"pressedMouseButtons".as_ptr()),
        );
        assert!(!method.is_null());
        let original = method_setImplementation(method, pressed_buttons as *const _);
        Restore(pointer, method, original)
    };

    let bounds = first.compute_bounds(window).unwrap();
    let (x, y) = first.layout_offsets();
    let start = (
        f64::from(bounds.x()) + f64::from(x) + 1.0,
        f64::from(bounds.y()) + f64::from(y) + 4.0,
    );
    let bounds = last.compute_bounds(window).unwrap();
    let end = (
        f64::from(bounds.x() + bounds.width()) - 1.0,
        f64::from(bounds.y() + bounds.height()) - 4.0,
    );
    let content = native.contentView().unwrap().frame().size.height;
    // GTK also reads the real pointer, so it follows each posted event.
    let post = |kind: NSEventType, (x, y): (f64, f64)| {
        let location = NSPoint::new(x, content - y);
        let screen = native.convertPointToScreen(location);
        unsafe {
            let top = CGDisplayBounds(CGMainDisplayID()).size.height;
            CGWarpMouseCursorPosition(NSPoint::new(screen.x, top - screen.y));
        }
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, location, NSEventModifierFlags::empty(),
            glib::monotonic_time() as f64 / 1_000_000.0, native.windowNumber(), None, 0, 1, 1.0,
        ).unwrap();
        app.postEvent_atStart(&event, false);
    };
    // GTK sends a press to the widget the last motion entered.
    let hover = gtk::EventControllerMotion::new();
    first.add_controller(hover.clone());
    post(NSEventType::MouseMoved, (start.0, start.1 - 40.0));
    glib::timeout_future(Duration::from_millis(50)).await;
    post(NSEventType::MouseMoved, start);
    wait_until("pointer over the prompt", || hover.contains_pointer()).await;
    first.remove_controller(&hover);

    PRESSED.store(1, Ordering::Relaxed);
    post(NSEventType::LeftMouseDown, start);
    glib::timeout_future(Duration::from_millis(50)).await;
    for step in 1..=10 {
        let t = f64::from(step) / 10.0;
        post(
            NSEventType::LeftMouseDragged,
            (
                start.0 + (end.0 - start.0) * t,
                start.1 + (end.1 - start.1) * t,
            ),
        );
        glib::timeout_future(Duration::from_millis(30)).await;
    }
    post(NSEventType::LeftMouseUp, end);
    glib::timeout_future(Duration::from_millis(50)).await;
    PRESSED.store(0, Ordering::Relaxed);
    glib::timeout_future(Duration::from_millis(150)).await;
    // Every line shows as selected, whether the label or the transcript selected it.
    for label in &labels {
        assert!(
            label.selection_bounds() == Some((0, label.text().chars().count() as i32))
                || label
                    .attributes()
                    .is_some_and(|list| !list.attributes().is_empty()),
            "unselected line {:?}",
            label.text()
        );
    }
    let scroller = first.ancestor(gtk::ScrolledWindow::static_type()).unwrap();
    let saved = read_pasteboard().await;
    set_pasteboard_text("");
    let _ = scroller.activate_action("transcript.copy", None);
    let copied = wait_for_pasteboard("dragged lines on the pasteboard", |text| {
        text.is_some_and(|text| !text.is_empty())
    })
    .await;
    if let Some(text) = saved {
        set_pasteboard_text(&text);
    }
    assert_eq!(copied.as_deref(), Some(expected), "dragged selection");
}

fn prompt_labels(bubble: &gtk::Widget) -> Vec<gtk::Label> {
    let mut found = Vec::new();
    let mut stack = vec![bubble.clone()];
    while let Some(widget) = stack.pop() {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            found.push(label.clone());
        }
        let mut child = widget.last_child();
        while let Some(next) = child {
            child = next.prev_sibling();
            stack.push(next);
        }
    }
    found
}

/// A new workspace opens in the folder of the focused pane's chat tab.
async fn check_new_workspace_folder(
    controller: &WindowController,
    pane: PaneId,
    root: &std::path::Path,
) {
    let folder = root.join("chat-new-workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let chat = controller
        .add_chat_surface(pane, Provider::Gemini.name().into(), folder.clone(), None)
        .await
        .expect("chat tab");
    let surface = only_chat(controller);
    let workspace = controller
        .pane_registry
        .borrow()
        .workspace_of_pane(pane)
        .unwrap();
    controller.remember_pane_focus(workspace, pane);
    controller
        .dispatch(GtkCommand::NewWorkspace {
            window_id: None,
            root: "/".into(),
            team: false,
        })
        .await;
    let created = controller.store.active_workspace().await.unwrap();
    assert_ne!(created, workspace);
    let created_root = controller
        .store
        .get_workspace(created)
        .await
        .and_then(|ws| ws.local_root().map(std::path::Path::to_path_buf));
    controller.store.remove_workspace(created).await;
    controller.drop_workspace(created);
    controller.activate_workspace(workspace).await;
    assert_eq!(created_root.as_deref(), Some(folder.as_path()));
    drop(chat);
    let (ack, rx) = oneshot::channel();
    controller
        .dispatch(GtkCommand::CloseSurface { pane, surface, ack })
        .await;
    rx.await.unwrap().unwrap();
    wait_for_agents(controller, "closed chat removed", |agents| {
        agents.is_empty()
    })
    .await;
    println!("MACOS_CHAT_NEW_WORKSPACE_FOLDER_OK");
}

async fn check_background_chat(
    controller: &WindowController,
    pane: PaneId,
    root: &std::path::Path,
) {
    let chat = controller
        .add_chat_surface(pane, Provider::Gemini.name().into(), root.into(), None)
        .await
        .expect("chat tab");
    wait_until("agent ready", || chat.control_state() == "ready").await;
    chat.control_send("Kept conversation".into()).unwrap();
    wait_until("turn running", || chat.control_state() == "working").await;
    let history = chat.history_id();
    let surface = only_chat(controller);
    controller.tear_off_surface(pane, surface).await;
    let detached = controller
        .pane_registry
        .borrow()
        .pane_for_surface(surface)
        .unwrap();
    let window = chat
        .root
        .root()
        .and_downcast::<adw::ApplicationWindow>()
        .unwrap();
    assert_ne!(window, controller.window);
    close_chat_with_choice(controller, detached, surface, "cancel").await;
    assert_eq!(chat.control_state(), "working");
    assert!(controller.window.visible_dialog().is_none());
    let closed_window = window.downgrade();
    drop(window);
    controller
        .return_surface_to_main_window(detached, surface)
        .await
        .unwrap();
    wait_until("detached chat window released", || {
        closed_window.upgrade().is_none()
    })
    .await;
    assert_eq!(
        controller.pane_registry.borrow().pane_for_surface(surface),
        Some(pane)
    );
    println!("MACOS_CHAT_DETACHED_CLOSE_CANCEL_OK");
    let closed_root = chat.root.downgrade();
    let outline_search = find(chat.root.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::SearchEntry>()
            .is_some_and(|entry| {
                entry.placeholder_text().as_deref() == Some("Search the conversation")
            })
    })
    .expect("outline search")
    .downgrade();
    drop(chat);
    close_chat_with_choice(controller, pane, only_chat(controller), "keep").await;
    let row = || {
        find(controller.window.upcast_ref(), &|w| {
            w.is_mapped()
                && w.downcast_ref::<gtk::Button>().is_some_and(|b| {
                    b.label().as_deref() == Some("Gemini · Kept conversation\nBackground chat")
                })
        })
        .and_downcast::<gtk::Button>()
    };
    wait_until("kept conversation in Agents", || row().is_some()).await;
    assert!(controller.pane_registry.borrow().chats.is_empty());
    wait_until("background chat released the old tab widget", || {
        closed_root.upgrade().is_none() && outline_search.upgrade().is_none()
    })
    .await;
    row().unwrap().emit_clicked();
    wait_until("same running turn reopened", || {
        controller
            .pane_registry
            .borrow()
            .chats
            .values()
            .any(|chat| chat.history_id() == history && chat.control_state() == "working")
    })
    .await;
    wait_until("background row removed after attach", || row().is_none()).await;
    close_chat_with_choice(controller, pane, only_chat(controller), "stop").await;
    println!("MACOS_CHAT_KEEP_REOPEN_OK");
}

async fn close_chat_with_choice(
    controller: &WindowController,
    pane: PaneId,
    surface: SurfaceId,
    choice: &str,
) {
    let window = controller.pane_registry.borrow().chats[&surface]
        .root
        .root()
        .and_downcast::<adw::ApplicationWindow>()
        .unwrap();
    let (ack, closed) = oneshot::channel();
    controller
        .bridge
        .send_from_ui(GtkCommand::CloseSurfaceButton { pane, surface, ack });
    wait_until("close chat dialog", || window.visible_dialog().is_some()).await;
    let dialog = window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.heading().as_deref(), Some("Close chat tab?"));
    dialog.emit_by_name::<()>("response", &[&choice]);
    dialog.close();
    let result = closed.await.unwrap();
    if choice == "cancel" {
        assert!(result.is_err());
        wait_until("cancelled dialog closed", || {
            window.visible_dialog().is_none()
        })
        .await;
    } else {
        result.unwrap();
    }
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

fn tip_button(widget: &gtk::Widget, tip: &str) -> gtk::Button {
    find(widget, &|child| {
        child.is::<gtk::Button>() && child.tooltip_text().as_deref() == Some(tip)
    })
    .and_downcast::<gtk::Button>()
    .unwrap_or_else(|| panic!("missing button: {tip}"))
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
/// The dragging information AppKit gives a window for a file dragged from Finder.
struct FinderDragIvars {
    pasteboard: objc2::rc::Retained<objc2_app_kit::NSPasteboard>,
    location: objc2_foundation::NSPoint,
}

objc2::define_class!(
    // SAFETY: NSObject has no subclassing requirements; AppKit calls these on the main thread.
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = objc2::MainThreadOnly]
    #[ivars = FinderDragIvars]
    struct FinderDrag;

    impl FinderDrag {
        #[unsafe(method(draggingPasteboard))]
        fn dragging_pasteboard(&self) -> *mut objc2_app_kit::NSPasteboard {
            objc2::rc::Retained::as_ptr(&objc2::DefinedClass::ivars(self).pasteboard).cast_mut()
        }

        #[unsafe(method(draggingLocation))]
        fn dragging_location(&self) -> objc2_foundation::NSPoint {
            objc2::DefinedClass::ivars(self).location
        }

        /// Finder offers every operation to another application.
        #[unsafe(method(draggingSourceOperationMask))]
        fn dragging_source_operation_mask(&self) -> usize {
            usize::MAX
        }

        #[unsafe(method(draggingSequenceNumber))]
        fn dragging_sequence_number(&self) -> isize {
            4242
        }

        #[unsafe(method(draggingSource))]
        fn dragging_source(&self) -> *mut objc2::runtime::AnyObject {
            std::ptr::null_mut()
        }
    }
);

/// Drops `file` onto `target` as Finder would: the window's dragging calls, with the
/// pasteboard types Finder writes for a file.
async fn native_file_drop(
    controller: &WindowController,
    target: &gtk::Widget,
    file: &std::path::Path,
) {
    use gtk::glib::translate::ToGlibPtr;
    use objc2::{msg_send, MainThreadOnly};
    use objc2_foundation::{NSArray, NSPoint, NSString};
    unsafe extern "C" {
        fn gdk_macos_surface_get_native_window(
            surface: *mut gtk::gdk::ffi::GdkSurface,
        ) -> *mut std::ffi::c_void;
    }
    let main = objc2::MainThreadMarker::new().unwrap();
    let pasteboard = objc2_app_kit::NSPasteboard::pasteboardWithUniqueName();
    let path = NSString::from_str(&file.to_string_lossy());
    let url = NSString::from_str(&format!("file://{}", file.display()));
    let file_url = NSString::from_str("public.file-url");
    let filenames = NSString::from_str("NSFilenamesPboardType");
    let types = NSArray::from_retained_slice(&[file_url.clone(), filenames.clone()]);
    unsafe {
        let _: isize = msg_send![&pasteboard, declareTypes: &*types, owner: std::ptr::null::<objc2::runtime::AnyObject>()];
        let _: bool = msg_send![&pasteboard, setString: &*url, forType: &*file_url];
        let paths = NSArray::from_retained_slice(&[path]);
        let _: bool = msg_send![&pasteboard, setPropertyList: &*paths, forType: &*filenames];
    }
    // The target's centre in the window's AppKit coordinates, which count up from the bottom.
    let native = target.native().unwrap();
    let surface = native.surface().unwrap();
    let centre = target
        .compute_point(
            &native,
            &gtk::graphene::Point::new(target.width() as f32 / 2.0, target.height() as f32 / 2.0),
        )
        .unwrap();
    let (dx, dy) = native.surface_transform();
    let location = NSPoint::new(
        f64::from(centre.x()) + dx,
        f64::from(surface.height()) - (f64::from(centre.y()) + dy),
    );
    let _ = controller;
    let info = FinderDrag::alloc(main).set_ivars(FinderDragIvars {
        pasteboard,
        location,
    });
    let info: objc2::rc::Retained<FinderDrag> = unsafe { msg_send![super(info), init] };
    let window = unsafe {
        &*(gdk_macos_surface_get_native_window(surface.to_glib_none().0)
            as *const objc2_app_kit::NSWindow)
    };
    let entered: usize = unsafe { msg_send![window, draggingEntered: &*info] };
    glib::timeout_future(Duration::from_millis(100)).await;
    let updated: usize = unsafe { msg_send![window, draggingUpdated: &*info] };
    glib::timeout_future(Duration::from_millis(100)).await;
    // AppKit runs a nested GLib loop during the drop. Deliver it outside the polled future.
    let (done, result) = oneshot::channel();
    let window = objc2::Message::retain(window);
    glib::idle_add_local_once(move || {
        let performed: bool = unsafe { msg_send![&*window, performDragOperation: &*info] };
        let _: () = unsafe { msg_send![&*window, draggingEnded: &*info] };
        let _ = done.send(performed);
    });
    let performed = result.await.unwrap();
    println!("MACOS_CHAT_FINDER_DROP entered={entered} updated={updated} performed={performed}");
}

async fn wait_for_agents(
    controller: &WindowController,
    description: &str,
    ready: impl Fn(&[(SurfaceId, String)]) -> bool,
) {
    // On a timeout, the agents still listed say which one did not change.
    glib::future_with_timeout(Duration::from_secs(30), async {
        while !ready(&controller.sidebar.activity_row_statuses()) {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let chats: Vec<_> = controller
            .pane_registry
            .borrow()
            .chats
            .iter()
            .map(|(surface, chat)| (*surface, chat.agent_name(), chat.control_state()))
            .collect();
        panic!(
            "native UI timed out: {description}; agents {:?}; chats {chats:?}",
            controller.sidebar.activity_row_statuses()
        )
    });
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
/// Reads the pasteboard from the main loop rather than from inside a polled future: GTK
/// provides its copied data lazily and runs the main loop while AppKit waits for it, which
/// would poll futures again from within this one.
async fn read_pasteboard() -> Option<String> {
    let (sender, receiver) = async_channel::bounded(1);
    glib::idle_add_local_once(move || {
        let _ = sender.try_send(pasteboard_text());
    });
    receiver.recv().await.ok().flatten()
}

/// Waits until the pasteboard's text satisfies `ready`, and returns it.
async fn wait_for_pasteboard(
    description: &str,
    ready: impl Fn(Option<&str>) -> bool,
) -> Option<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let text = read_pasteboard().await;
        if ready(text.as_deref()) {
            return text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "native UI timed out: {description}"
        );
        glib::timeout_future(Duration::from_millis(20)).await;
    }
}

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
