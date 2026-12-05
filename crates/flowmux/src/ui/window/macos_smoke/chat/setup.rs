// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const AGENT: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time
program = pathlib.Path(__file__)
bin = program.parent
def wait(name):
    while not (bin / name).exists():
        time.sleep(.02)
if "--help" in sys.argv:
    with (bin / (program.name + ".checks")).open("a") as f:
        print("help", file=f)
    if program.name == "opencode":
        wait("allow-help")
        print("opencode acp")
    elif program.name == "codex":
        print("app-server")
    sys.exit(0)
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg: continue
    method = msg["method"]
    result = {}
    if method == "model/list":
        models = ["Default", "Manual"]
        if (bin / "warmed").exists():
            (bin / "refreshing").touch()
            wait("allow-refresh")
            models.append("New")
        (bin / "warmed").touch()
        result = {"data": [{"model": m, "displayName": m} for m in models]}
    elif method.startswith("thread/"):
        (bin / "unexpected-thread").touch()
        sys.exit(1)
    elif method == "initialize":
        result = {"protocolVersion": 1}
    elif method == "session/new":
        (bin / "acp-started").touch()
        wait("allow-acp")
        label = "Other agent"
        if pathlib.Path.cwd().name == "other-project":
            if not (bin / "allow-project").exists(): sys.exit(1)
            label = "Project model"
        result = {"sessionId":"test", "models":{"availableModels":[{"modelId":"other", "name":label}]}}
    elif method == "session/prompt":
        text = "".join(part.get("text", "") for part in msg["params"]["prompt"])
        (bin / "received-prompt").write_text(text)
        result = {"stopReason": "end_turn"}
    print(json.dumps({"jsonrpc":"2.0", "id":msg["id"], "result":result}), flush=True)
"#;

pub(super) async fn check(controller: &WindowController, pane: PaneId, bin: &std::path::Path) {
    for name in ["codex", "opencode", "claude", "cline", "agy"] {
        let path = bin.join(name);
        std::fs::write(
            &path,
            if matches!(name, "codex" | "opencode") {
                AGENT
            } else {
                // A version alone does not prove that the chat protocol is supported.
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 1.0; else echo 'no chat protocol'; fi\n"
            },
        )
        .unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    // A user's login profile can prepend real CLIs ahead of the fixture directory.
    std::env::set_var("SHELL", "/usr/bin/false");
    let _ = crate::ui::chat_runtime::chat_path();
    std::env::set_var("SHELL", "/bin/sh");
    controller.focused_pane.set(Some(pane));
    controller.preload_chat_agents();
    wait_until("startup read the first catalog", || {
        bin.join("opencode.checks").exists()
    })
    .await;
    assert!(bin.join("warmed").exists());
    let add_chat = find(controller.window.upcast_ref(), &|w| {
        w.widget_name() == "flowmux-add-chat"
    })
    .and_downcast::<gtk::Button>()
    .expect("pane Add Chat button");
    add_chat.emit_clicked();
    wait_until("Add Chat presented", || {
        controller.window.visible_dialog().is_some()
    })
    .await;
    let dialog = controller.window.visible_dialog().unwrap();
    let model = || {
        find(dialog.upcast_ref(), &|w| {
            w.is::<gtk::DropDown>() && w.tooltip_text().as_deref() == Some("Model")
        })
        .and_downcast::<gtk::DropDown>()
    };
    wait_until("cached settings usable during refresh", || {
        model().is_some_and(|m| m.is_mapped()) && bin.join("refreshing").exists()
    })
    .await;
    let agent = find(dialog.upcast_ref(), &|w| {
        w.is::<gtk::DropDown>() && w.tooltip_text().is_none()
    })
    .and_downcast::<gtk::DropDown>()
    .unwrap();
    let start = find_button(dialog.upcast_ref(), "Start Chat").unwrap();
    assert!(start.is_sensitive());
    assert_eq!(agent.model().unwrap().n_items(), 1);
    model().unwrap().set_selected(1);
    std::fs::write(bin.join("allow-help"), "").unwrap();
    std::fs::write(bin.join("allow-refresh"), "").unwrap();
    wait_until("new model published", || {
        model().is_some_and(|m| m.model().unwrap().n_items() == 3)
    })
    .await;
    assert_eq!(model().unwrap().selected(), 1);
    wait_until("other agent available", || {
        agent.model().unwrap().n_items() == 2 && bin.join("acp-started").exists()
    })
    .await;
    agent.set_selected(1);
    wait_until("switch clears former settings", || {
        model().is_none() && !start.is_sensitive()
    })
    .await;
    let loading = find(dialog.upcast_ref(), &|w| w.is::<gtk::Spinner>())
        .and_downcast::<gtk::Spinner>()
        .expect("settings progress");
    assert!(loading.is_spinning() && loading.is_mapped());
    std::fs::write(bin.join("allow-acp"), "").unwrap();
    let selected_model = |label: &str| {
        model().is_some_and(|m| {
            m.selected_item()
                .and_downcast::<gtk::StringObject>()
                .is_some_and(|value| value.string() == label)
        })
    };
    wait_until("selected ACP catalog ready", || {
        selected_model("Other agent") && start.is_sensitive()
    })
    .await;
    assert!(!loading.is_mapped() && !loading.is_spinning());
    let directory = find(dialog.upcast_ref(), &|w| {
        w.widget_name() == "flowmux-chat-directory"
    })
    .and_downcast::<gtk::Entry>()
    .unwrap();
    let project = bin.join("other-project");
    std::fs::create_dir(&project).unwrap();
    let project = project.canonicalize().unwrap();
    directory.set_text(project.to_str().unwrap());
    let retry = find_button(dialog.upcast_ref(), "Retry loading settings").unwrap();
    wait_until("new directory's probe failed", || retry.is_mapped()).await;
    assert!(!loading.is_mapped() && !loading.is_spinning());
    assert!(model().is_none() && !start.is_sensitive());
    std::fs::write(bin.join("allow-project"), "").unwrap();
    retry.emit_clicked();
    wait_until("retry shows the new project's catalog", || {
        selected_model("Project model") && start.is_sensitive()
    })
    .await;
    assert!(!bin.join("unexpected-thread").exists());
    assert_eq!(
        std::fs::read_to_string(bin.join("codex.checks")).unwrap(),
        "help\n"
    );
    start.emit_clicked();
    wait_until("Add Chat closed", || {
        controller.window.visible_dialog().is_none()
    })
    .await;
    println!("MACOS_CHAT_PROGRESSIVE_SETUP_OK");
    wait_until("Start Chat opens selected agent and directory", || {
        controller
            .pane_registry
            .borrow()
            .chats
            .values()
            .any(|chat| {
                chat.agent_name() == Some("OpenCode")
                    && chat.cwd() == project
                    && chat.control_state() == "ready"
            })
    })
    .await;
    let target = only_chat(controller);
    let sender = controller
        .add_chat_surface(pane, Provider::Gemini.name().into(), project, None)
        .await
        .unwrap();
    sender.connect_started(Catalog::default(), Settings::default());
    wait_until("mention sender ready", || sender.control_state() == "ready").await;
    let composer = find(sender.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-composer"
    })
    .and_downcast::<gtk::TextView>()
    .unwrap();
    composer.buffer().set_text("@opencode verify routing");
    let send = find(sender.root.upcast_ref(), &|widget| {
        widget.widget_name() == "flowmux-chat-send"
    })
    .and_downcast::<gtk::Button>()
    .unwrap();
    send.emit_clicked();
    let received = bin.join("received-prompt");
    wait_until(
        "mentioned agent received the sender and return address",
        || {
            std::fs::read_to_string(&received).is_ok_and(|text| {
                text.starts_with("@opencode verify routing\n")
                    && text.contains(&format!("--surface {}", sender.history_id()))
            })
        },
    )
    .await;
    assert_eq!(sender.control_state(), "ready");
    close_chat_with_choice(controller, pane, sender.history_id(), "stop").await;
    close_chat_with_choice(controller, pane, target, "stop").await;
    println!("MACOS_CHAT_START_AND_PEER_MENTION_OK");
}
