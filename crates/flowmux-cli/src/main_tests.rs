// SPDX-License-Identifier: GPL-3.0-or-later
//! Unit tests for CLI parsing, request construction, and output.

use super::*;

#[test]
fn agent_open_targets_existing_instance_and_explicit_pane() {
    let instance = flowmux_core::AgentInstanceId::new();
    let pane = PaneId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "agent",
        "open",
        &instance.to_string(),
        "--pane",
        &pane.to_string(),
    ])
    .unwrap();
    assert!(
        matches!(build_request(cli.cmd).unwrap(), Request::AgentViewOpen {
        instance: id, pane: target, expected_attachment: None,
    } if id == instance && target == pane)
    );
    assert!(Cli::try_parse_from(["flowmuxctl", "agent", "open", "invalid-id"]).is_err());
}

#[test]
fn agent_explanation_requires_explicit_mode_and_exact_surface() {
    let surface = SurfaceId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "agents",
        "--explain",
        "--surface",
        &surface.to_string(),
    ])
    .unwrap();
    assert!(
        matches!(build_request(cli.cmd).unwrap(), Request::AgentExplain { surface: Some(id) } if id == surface)
    );
    assert!(
        Cli::try_parse_from(["flowmuxctl", "agents", "--surface", &surface.to_string()]).is_err()
    );
    assert!(matches!(
        build_request(Cli::try_parse_from(["flowmuxctl", "agents"]).unwrap().cmd).unwrap(),
        Request::WorkspaceTree
    ));
    let agent: flowmux_ipc::protocol::AgentExplanation = serde_json::from_value(serde_json::json!({
        "workspace": flowmux_core::WorkspaceId::new(), "pane": PaneId::new(), "surface": surface,
        "agent": "test agent", "status": "blocked", "attention": "input_required", "seen": true,
        "identity_source": "flowmux:hook", "status_evidence": null, "turn_outcome": null,
        "sequence": 9, "session_key": 10, "pending_waits": [], "children": {
            "active": [{"id":"child-1", "turn_id":"turn-1", "pending_waits":[]}],
            "parent_completion_pending": true, "unattributed_waits": []
        }
    })).unwrap();
    let text = render_agent_explanations(std::slice::from_ref(&agent));
    assert!(text.contains("child=child-1 turn=turn-1"));
    assert!(text.contains("parent completion pending=true"));
    assert!(text.contains("not a child approval"));
    let mut unavailable = agent;
    unavailable.children = None;
    assert!(render_agent_explanations(&[unavailable]).contains("does not mean zero children"));
    assert!(render_agent_explanations(&[]).contains("No current agent evidence"));
}

#[test]
fn integration_help_matches_current_hook_support() {
    use clap::CommandFactory;

    let mut command = Cli::command();
    let hooks = command.find_subcommand_mut("hooks").unwrap();
    let hooks_help = hooks
        .render_long_help()
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(hooks_help.contains("Codex's `hooks.json`"));
    assert!(hooks_help.contains("antigravity"));

    let mut command = Cli::command();
    let doctor = command.find_subcommand_mut("doctor").unwrap();
    let doctor_help = doctor
        .render_long_help()
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        doctor_help.contains("lifecycle hooks (Claude / Codex / OpenCode / Gemini / Antigravity)")
    );
    assert!(!doctor_help.contains("OpenCode / Cline"));
}

#[test]
fn maps_notify_level_strings_to_core_levels() {
    assert_eq!(parse_level("info"), NotificationLevel::Info);
    assert_eq!(parse_level("complete"), NotificationLevel::TurnCompleted);
    assert_eq!(parse_level("attention"), NotificationLevel::NeedsInput);
    assert_eq!(parse_level("needs_input"), NotificationLevel::NeedsInput);
    assert_eq!(parse_level("error"), NotificationLevel::Error);
    assert_eq!(parse_level("unknown"), NotificationLevel::Info);
}

#[test]
fn notify_parses_to_gui_routed_request_with_surface_env() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    unsafe {
        std::env::set_var("FLOWMUX_SURFACE_ID", surface.to_string());
    }

    let req = build_request(Cmd::Notify {
        pane: Some(pane),
        title: "Build".into(),
        level: "error".into(),
        body: "failed".into(),
    });

    unsafe {
        std::env::remove_var("FLOWMUX_SURFACE_ID");
    }

    assert!(matches!(
        req.unwrap(),
        Request::Notify {
            pane: got_pane,
            surface: got_surface,
            title,
            body,
            level,
        } if got_pane == Some(pane)
            && got_surface == Some(surface)
            && title == "Build"
            && body == "failed"
            && level == NotificationLevel::Error
    ));
}

#[test]
fn notify_complete_uses_completed_ready_payload_and_env_pane() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
        std::env::remove_var("FLOWMUX_SURFACE_ID");
    }

    let req = build_request(Cmd::NotifyComplete {
        agent: "Codex".into(),
        message: Some("done".into()),
        pane: None,
    });

    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }

    assert!(matches!(
        req.unwrap(),
        Request::Notify {
            pane: got_pane,
            surface: None,
            title,
            body,
            level,
        } if got_pane == Some(pane)
            && title == "Codex ready"
            && body == "done"
            && level == NotificationLevel::TurnCompleted
    ));
}

#[test]
fn split_defaults_to_right_when_no_direction_flag_is_set() {
    let pane = PaneId::new();
    let req = build_request(Cmd::Split {
        pane,
        right: false,
        down: false,
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::PaneSplit { pane: got, direction: SplitDirection::Vertical }
            if got == pane
    ));
}

#[test]
fn split_down_maps_to_horizontal_direction() {
    let pane = PaneId::new();
    let req = build_request(Cmd::Split {
        pane,
        right: false,
        down: true,
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::PaneSplit { pane: got, direction: SplitDirection::Horizontal }
            if got == pane
    ));
}

#[test]
fn workspace_create_background_flag_is_forwarded() {
    let req = build_request(Cmd::Workspace {
        op: WorkspaceOp::New {
            team: false,
            background: true,
            name: None,
            root: Some(PathBuf::from("/tmp/flowmux-cli-background")),
        },
    })
    .unwrap();

    assert!(matches!(
        req,
        Request::WorkspaceCreate {
            background: true,
            ..
        }
    ));
}

#[test]
fn workspace_create_uses_explicit_root_and_name() {
    let root = PathBuf::from("/tmp/flowmux-cli-test");
    let req = build_request(Cmd::Workspace {
        op: WorkspaceOp::New {
            team: false,
            background: false,
            name: Some("demo".into()),
            root: Some(root.clone()),
        },
    })
    .unwrap();

    assert!(matches!(
        req,
        Request::WorkspaceCreate { name, root: got_root, team: false, background: false }
            if name.as_deref() == Some("demo") && got_root == root
    ));
}

#[test]
fn ping_and_workspace_ls_parse_to_read_only_requests() {
    let ping = Cli::try_parse_from(["flowmuxctl", "ping"]).unwrap();
    assert!(matches!(build_request(ping.cmd).unwrap(), Request::Ping));

    let list = Cli::try_parse_from(["flowmuxctl", "workspace", "ls"]).unwrap();
    assert!(matches!(
        build_request(list.cmd).unwrap(),
        Request::WorkspaceList
    ));
}

#[test]
fn browser_and_cookie_commands_map_to_ipc_requests() {
    let pane = PaneId::new();
    let snapshot = build_request(Cmd::BrowserSnapshot { pane }).unwrap();
    assert!(matches!(snapshot, Request::BrowserSnapshot { pane: got } if got == pane));

    let eval = build_request(Cmd::BrowserEval {
        pane,
        source: "document.title".into(),
    })
    .unwrap();
    assert!(matches!(
        eval,
        Request::BrowserEval { pane: got, source } if got == pane && source == "document.title"
    ));

    let import = build_request(Cmd::ImportCookies {
        from: "firefox".into(),
        domain: Some("example.com".into()),
    })
    .unwrap();
    assert!(matches!(
        import,
        Request::ImportCookies { source, domain }
            if source == "firefox" && domain.as_deref() == Some("example.com")
    ));
}

/// The `flowmux browser <op> pane:<uuid> …` namespace is the
/// documented agent contract (`AGENTS.md`). Parse the literal argv
/// the docs show — including the `pane:` prefix — and confirm it
/// reaches the right IPC request without translation.
#[test]
fn async_browser_body_and_timeout_are_preserved() {
    let pane = PaneId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "eval-async",
        &pane.to_string(),
        "return await Promise.resolve('한글')",
        "--timeout-ms",
        "125",
    ])
    .unwrap();
    let request = build_request(cli.cmd).unwrap();
    assert!(
        matches!(request, Request::BrowserEvalAsync { pane: got, body, timeout_ms: 125 }
        if got == pane && body == "return await Promise.resolve('한글')")
    );
    assert!(Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "eval-async",
        &pane.to_string(),
        "return 1",
        "--timeout-ms",
        "0",
    ])
    .is_err());
}

#[test]
fn download_directory_uses_the_callers_working_directory() {
    let pane = PaneId::new().to_string();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "download",
        &pane,
        "directory",
        "downloads",
    ])
    .unwrap();
    let Request::BrowserDownload {
        action: flowmux_ipc::protocol::BrowserDownloadAction::Directory { path },
        ..
    } = build_request(cli.cmd).unwrap()
    else {
        panic!("expected download directory");
    };
    assert_eq!(path, std::path::absolute("downloads").unwrap());
    assert!(
        Cli::try_parse_from(["flowmuxctl", "browser", "download", &pane, "cancel", "-1"]).is_err()
    );
}

#[test]
fn media_actions_preserve_refs_and_reject_invalid_seek_times() {
    let pane = PaneId::new().to_string();
    let parse = |args: &[&str]| {
        let mut argv = vec!["flowmuxctl", "browser", "media", &pane, "e1-snapshot"];
        argv.extend_from_slice(args);
        build_request(Cli::try_parse_from(argv).unwrap().cmd)
    };
    for (verb, expected) in [
        ("status", "status"),
        ("play", "play"),
        ("pause", "pause"),
        ("mute", "mute"),
        ("unmute", "unmute"),
    ] {
        let Request::BrowserMedia { target, action, .. } = parse(&[verb]).unwrap() else {
            panic!("expected media request");
        };
        assert_eq!(target, "e1-snapshot");
        assert_eq!(serde_json::to_value(action).unwrap()["op"], expected);
    }
    assert!(matches!(
        parse(&["seek", "1.5"]).unwrap(),
        Request::BrowserMedia {
            action: flowmux_ipc::protocol::BrowserMediaAction::Seek(1.5),
            ..
        }
    ));
    for seconds in ["NaN", "inf", "-0.5"] {
        assert!(parse(&["seek", "--", seconds]).is_err());
    }
}

#[test]
fn browser_surface_target_is_preserved_and_open_rejects_it() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "type",
        &pane.to_string(),
        "한글",
        "--surface",
        &surface.to_string(),
    ])
    .unwrap();
    let request = build_request(cli.cmd).unwrap();
    let encoded = serde_json::to_string(&request).unwrap();
    let request: Request = serde_json::from_str(&encoded).unwrap();
    let Request::BrowserOnSurface {
        surface: got,
        request,
    } = request
    else {
        panic!("expected explicit browser surface");
    };
    assert_eq!(got, surface);
    assert!(
        matches!(*request, Request::BrowserType { pane: got, text } if got == pane && text == "한글")
    );

    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "--surface",
        &surface.to_string(),
        "open",
        "https://example.com",
    ])
    .unwrap();
    assert!(build_request(cli.cmd).is_err());
}

#[test]
fn browser_namespace_parses_documented_examples() {
    let pane = PaneId::new();
    let pane_arg = format!("pane:{pane}");

    let cli = Cli::try_parse_from(["flowmuxctl", "browser", "snapshot", &pane_arg])
        .expect("`browser snapshot pane:<uuid>` must parse");
    let req = build_request(cli.cmd).unwrap();
    assert!(matches!(req, Request::BrowserSnapshot { pane: got } if got == pane));

    let cli = Cli::try_parse_from(["flowmuxctl", "browser", "click", &pane_arg, "e3"])
        .expect("`browser click pane:<uuid> e3` must parse");
    let req = build_request(cli.cmd).unwrap();
    assert!(
        matches!(req, Request::BrowserClick { pane: got, target } if got == pane && target == "e3")
    );

    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "fill",
        &pane_arg,
        "e1",
        "user@example.com",
    ])
    .expect("`browser fill pane:<uuid> e1 <value>` must parse");
    let req = build_request(cli.cmd).unwrap();
    assert!(matches!(
        req,
        Request::BrowserFill { pane: got, target, value }
            if got == pane && target == "e1" && value == "user@example.com"
    ));
}

/// The `open` verb keeps the env-based "next to me" fallback the old
/// bare `flowmux browser <url>` form had.
#[test]
fn browser_open_namespace_uses_pane_env_fallback() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
    }
    let cli =
        Cli::try_parse_from(["flowmuxctl", "browser", "open", "https://example.com"]).unwrap();
    let req = build_request(cli.cmd).unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        req,
        Request::BrowserOpen { url, target_pane, direction: _ }
            if url == "https://example.com" && target_pane == Some(pane)
    ));
}

/// Browser automation verbs must map to their IPC requests.
#[test]
fn browser_namespace_exposes_phase5_verbs() {
    let pane = PaneId::new();
    let pane_arg = format!("pane:{pane}");
    // (argv verb, then assert the resulting Request variant)
    macro_rules! parse_build {
            ($($arg:expr),+ $(,)?) => {{
                let cli = Cli::try_parse_from(["flowmuxctl", "browser", $($arg),+])
                    .expect("verb must parse");
                build_request(cli.cmd).unwrap()
            }};
        }

    assert!(matches!(
        parse_build!("dblclick", &pane_arg, "e3"),
        Request::BrowserDblClick { target, .. } if target == "e3"
    ));
    assert!(matches!(
        parse_build!("hover", &pane_arg, "e3"),
        Request::BrowserHover { .. }
    ));
    assert!(matches!(
        parse_build!("focus", &pane_arg, "e3"),
        Request::BrowserFocus { .. }
    ));
    assert!(matches!(
        parse_build!("blur", &pane_arg, "e3"),
        Request::BrowserBlur { .. }
    ));
    assert!(matches!(
        parse_build!("check", &pane_arg, "e3"),
        Request::BrowserCheck { .. }
    ));
    assert!(matches!(
        parse_build!("uncheck", &pane_arg, "e3"),
        Request::BrowserUncheck { .. }
    ));
    assert!(matches!(
        parse_build!("is-visible", &pane_arg, "e3"),
        Request::BrowserIsVisible { .. }
    ));
    assert!(matches!(
        parse_build!("is-enabled", &pane_arg, "e3"),
        Request::BrowserIsEnabled { .. }
    ));
    assert!(matches!(
        parse_build!("is-checked", &pane_arg, "e7"),
        Request::BrowserIsChecked { target, .. } if target == "e7"
    ));
    assert!(matches!(
        parse_build!("count", &pane_arg, ".result-row"),
        Request::BrowserCount { selector, .. } if selector == ".result-row"
    ));
}

#[test]
fn browser_wait_and_screenshot_map_to_ipc_requests() {
    let pane = PaneId::new();
    let pane_arg = format!("pane:{pane}");
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "wait",
        &pane_arg,
        "--selector",
        ".ready",
        "--timeout-ms",
        "750",
        "--poll-ms",
        "25",
    ])
    .expect("browser wait should parse");
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserWait {
            pane: got,
            condition: BrowserWaitCondition::Selector(selector),
            timeout_ms: 750,
            poll_ms: 25,
        } if got == pane && selector == ".ready"
    ));

    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "screenshot",
        &pane_arg,
        "/tmp/flowmux-page.png",
    ])
    .expect("browser screenshot should parse");
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserScreenshot { pane: got, path, full_page: false, element: None }
            if got == pane && path.as_path() == std::path::Path::new("/tmp/flowmux-page.png")
    ));

    // The GUI writes the file, so a relative path must resolve against the
    // caller's working directory, not the GUI process's.
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "screenshot",
        &pane_arg,
        "shots/page.png",
    ])
    .expect("relative browser screenshot should parse");
    let expected = std::env::current_dir().unwrap().join("shots/page.png");
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserScreenshot { path, .. } if path == expected
    ));
}

#[test]
fn browser_full_page_screenshot_preserves_the_capture_mode() {
    let pane = PaneId::new().to_string();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "screenshot",
        &pane,
        "/tmp/page.png",
        "--full-page",
    ])
    .unwrap();
    let request = serde_json::to_value(build_request(cli.cmd).unwrap()).unwrap();
    assert_eq!(request["full_page"], true);
}

#[test]
fn browser_element_screenshot_keeps_the_ref_and_rejects_full_page() {
    let pane = PaneId::new().to_string();
    let args = [
        "flowmuxctl",
        "browser",
        "screenshot",
        &pane,
        "/tmp/element.png",
        "--element",
        "e1-snapshot",
    ];
    let cli = Cli::try_parse_from(args).unwrap();
    let request = serde_json::to_value(build_request(cli.cmd).unwrap()).unwrap();
    assert_eq!(request["element"], "e1-snapshot");
    assert!(Cli::try_parse_from(args.into_iter().chain(["--full-page"])).is_err());
}

#[test]
fn named_key_to_bytes_maps_keys_and_passthrough() {
    assert_eq!(named_key_to_bytes("Enter").unwrap(), "\r");
    assert_eq!(named_key_to_bytes("Tab").unwrap(), "\t");
    assert_eq!(named_key_to_bytes("Escape").unwrap(), "\x1b");
    assert_eq!(named_key_to_bytes("ArrowUp").unwrap(), "\x1b[A");
    assert_eq!(named_key_to_bytes("PageDown").unwrap(), "\x1b[6~");
    // single char passes through
    assert_eq!(named_key_to_bytes("q").unwrap(), "q");
    assert_eq!(named_key_to_bytes(":").unwrap(), ":");
    // unknown multi-char name errors rather than guessing
    assert!(named_key_to_bytes("Wat").is_err());
}

#[test]
fn send_key_parses_named_key_and_maps_to_send_keys() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
    }
    let built = build_request(
        Cli::try_parse_from(["flowmuxctl", "send-key", "Enter"])
            .unwrap()
            .cmd,
    );
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        built.unwrap(),
        Request::PaneSendKeys { pane: got, keys } if got == pane && keys == "\r"
    ));
}

#[test]
fn read_screen_parses_pane_arg_and_env_fallback() {
    let pane = PaneId::new();
    // Explicit pane: arg.
    let cli = Cli::try_parse_from(["flowmuxctl", "read-screen", &format!("pane:{pane}")]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::PaneReadScreen { pane: got } if got == pane
    ));

    // Omitted pane falls back to FLOWMUX_PANE_ID.
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
    }
    let cli = Cli::try_parse_from(["flowmuxctl", "read-screen"]).unwrap();
    let built = build_request(cli.cmd);
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        built.unwrap(),
        Request::PaneReadScreen { pane: got } if got == pane
    ));
}

#[test]
fn tmux_style_aliases_map_to_existing_ipc_requests() {
    let pane = PaneId::new();
    let pane_arg = format!("pane:{pane}");

    let cli = Cli::try_parse_from(["flowmuxctl", "capture-pane", &pane_arg]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::PaneReadScreen { pane: got } if got == pane
    ));

    let cli = Cli::try_parse_from(["flowmuxctl", "list-panes"]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::WorkspaceTree
    ));

    let cli = Cli::try_parse_from(["flowmuxctl", "select-pane", &pane_arg]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::PaneFocus { pane: got } if got == pane
    ));

    let cli =
        Cli::try_parse_from(["flowmuxctl", "resize-pane", &pane_arg, "--ratio", "0.6"]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::PaneResize { pane: got, ratio } if got == pane && (ratio - 0.6).abs() < f32::EPSILON
    ));
}

#[test]
fn focus_tab_and_close_tab_parse_and_map() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
    }
    let focus = build_request(
        Cli::try_parse_from(["flowmuxctl", "focus-tab", &surface.to_string()])
            .unwrap()
            .cmd,
    );
    let close = build_request(
        Cli::try_parse_from([
            "flowmuxctl",
            "close-tab",
            &surface.to_string(),
            "--pane",
            &format!("pane:{pane}"),
        ])
        .unwrap()
        .cmd,
    );
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        focus.unwrap(),
        Request::SurfaceFocus { pane: gp, surface: gs } if gp == pane && gs == surface
    ));
    assert!(matches!(
        close.unwrap(),
        Request::SurfaceClose { pane: gp, surface: gs } if gp == pane && gs == surface
    ));
}

#[test]
fn focus_pane_and_close_pane_parse_and_map() {
    let pane = PaneId::new();
    let cli = Cli::try_parse_from(["flowmuxctl", "focus-pane", &format!("pane:{pane}")]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::PaneFocus { pane: got } if got == pane
    ));
    let cli = Cli::try_parse_from(["flowmuxctl", "close-pane", &pane.to_string()]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::PaneClose { pane: got } if got == pane
    ));
}

#[test]
fn workspace_current_parses_and_maps_to_request() {
    let cli = Cli::try_parse_from(["flowmuxctl", "workspace", "current"]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::WorkspaceCurrent
    ));
}

#[test]
fn workspace_focus_parses_and_maps_to_request() {
    let ws = flowmux_core::WorkspaceId::new();
    let cli = Cli::try_parse_from(["flowmuxctl", "workspace", "focus", &ws.to_string()]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::WorkspaceFocus { workspace } if workspace == ws
    ));
}

#[test]
fn new_tab_parses_explicit_workspace_cwd_and_json() {
    let workspace = WorkspaceId::new();
    let workspace_ref = format!("workspace:{workspace}");
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "new-tab",
        "--workspace",
        &workspace_ref,
        "--cwd",
        "/tmp/new-tab",
        "--shell",
        "/bin/dash",
        "--json",
    ])
    .unwrap();
    assert!(cli.json);
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::SurfaceCreate { workspace: got, cwd: Some(cwd), shell: Some(shell) }
            if got == workspace
                && cwd == std::path::Path::new("/tmp/new-tab")
                && shell == "/bin/dash"
    ));
}

#[test]
fn new_tab_falls_back_to_workspace_env() {
    let _guard = flowmux_pane_env_lock();
    let workspace = WorkspaceId::new();
    unsafe {
        std::env::set_var("FLOWMUX_WORKSPACE_ID", workspace.to_string());
    }
    let cli = Cli::try_parse_from(["flowmuxctl", "new-tab"]).unwrap();
    let request = build_request(cli.cmd);
    unsafe {
        std::env::remove_var("FLOWMUX_WORKSPACE_ID");
    }
    assert!(matches!(
        request.unwrap(),
        Request::SurfaceCreate { workspace: got, cwd: None, shell: None } if got == workspace
    ));
}

#[test]
fn tree_parses_and_maps_to_workspace_tree_request() {
    let cli = Cli::try_parse_from(["flowmuxctl", "tree"]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::WorkspaceTree
    ));
}

#[test]
fn agents_parses_and_maps_to_workspace_tree_request() {
    let cli = Cli::try_parse_from(["flowmuxctl", "agents"]).unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::WorkspaceTree
    ));
}

#[test]
fn session_name_is_stable_and_unique_per_tab() {
    use flowmux_ipc::protocol::TreeWorkspace;

    let workspace = TreeWorkspace {
        id: "12345678-0000-0000-0000-000000000000".parse().unwrap(),
        name: "changing title".into(),
        root: Some("/tmp/My Feature".into()),
        location: flowmux_core::WorkspaceLocation::Local {
            root_dir: "/tmp/My Feature".into(),
        },
        panes: vec![],
    };
    let surface: SurfaceId = "abcdef12-0000-0000-0000-000000000000".parse().unwrap();

    assert_eq!(
        claude_session_name(&workspace, surface),
        "my-feature-1234-abcd"
    );
    assert!(matches!(
        build_request(
            Cli::try_parse_from(["flowmuxctl", "session-name"])
                .unwrap()
                .cmd
        )
        .unwrap(),
        Request::WorkspaceTree
    ));
}

#[test]
fn ssh_session_name_uses_host_instead_of_remote_cwd_or_title() {
    use flowmux_core::{SshTarget, SshWorkspaceConfig, WorkspaceLocation};
    use flowmux_ipc::protocol::TreeWorkspace;

    let mut workspace = TreeWorkspace {
        id: "12345678-0000-0000-0000-000000000000".parse().unwrap(),
        name: "changing title".into(),
        root: None,
        location: WorkspaceLocation::Ssh {
            config: SshWorkspaceConfig {
                target: SshTarget::parse("user@Build.Example.test").unwrap(),
                cwd: Some("/remote/project".into()),
                tmux: false,
                forwards: vec![],
            },
        },
        panes: vec![],
    };
    let surface: SurfaceId = "abcdef12-0000-0000-0000-000000000000".parse().unwrap();
    assert_eq!(
        claude_session_name(&workspace, surface),
        "build-example-test-1234-abcd"
    );
    workspace.name = "new title".into();
    if let WorkspaceLocation::Ssh { config } = &mut workspace.location {
        config.cwd = Some("/different/remote/project".into());
    }
    assert_eq!(
        claude_session_name(&workspace, surface),
        "build-example-test-1234-abcd"
    );
    let other_surface: SurfaceId = "fedcba98-0000-0000-0000-000000000000".parse().unwrap();
    assert_eq!(
        claude_session_name(&workspace, other_surface),
        "build-example-test-1234-fedc"
    );
}

#[test]
fn render_tree_marks_active_tab_and_indents() {
    use flowmux_core::{AgentActivity, AgentStatus};
    use flowmux_ipc::protocol::{TreeAgent, TreePane, TreeTab, TreeWorkspace};
    let pane = PaneId::new();
    let t1 = SurfaceId::new();
    let t2 = SurfaceId::new();
    let ws = TreeWorkspace {
        id: flowmux_core::WorkspaceId::new(),
        name: "demo".into(),
        root: Some("/tmp/demo".into()),
        location: flowmux_core::WorkspaceLocation::Local {
            root_dir: "/tmp/demo".into(),
        },
        panes: vec![TreePane {
            id: pane,
            tabs: vec![
                TreeTab {
                    id: t1,
                    title: "shell".into(),
                    kind: "terminal".into(),
                    active: false,
                    agent: Some(TreeAgent {
                        turn_outcome: None,
                        pending_waits: vec![serde_json::from_value(serde_json::json!({
                            "scope": "tool", "reason": "question", "count": 2,
                            "since": "2026-10-30T00:00:00Z"
                        }))
                        .unwrap()],
                        status_text: Some("Waiting for answer".into()),
                        status_evidence: Some(
                            serde_json::from_value(serde_json::json!({
                                "source": "screen",
                                "since": "2026-10-30T00:00:00Z"
                            }))
                            .unwrap(),
                        ),
                        name: "claude".into(),
                        status: AgentStatus::Blocked,
                        activity: AgentActivity::NeedsInput,
                        source: Some("flowmux:hook".into()),
                        seq: Some(7),
                        message: Some("approval needed".into()),
                        custom_status: None,
                        session_id: Some("session-1".into()),
                        session_name: Some("demo-1234-abcd".into()),
                        messaging_socket: Some("/tmp/claude.sock".into()),
                    }),
                },
                TreeTab {
                    id: t2,
                    title: "docs".into(),
                    kind: "browser".into(),
                    active: true,
                    agent: None,
                },
            ],
        }],
    };
    let out = render_tree(std::slice::from_ref(&ws));
    assert!(out.contains("workspace "));
    assert!(out.contains("\"demo\""));
    assert!(out.contains(&format!("pane {pane}")));
    // Active tab marked with '*', inactive with a space.
    assert!(out.contains(&format!("* [browser] {t2} \"docs\"")));
    assert!(out.contains(&format!(
        "  [terminal] {t1} \"shell\" agent=claude status=blocked"
    )));
    assert_eq!(render_tree(&[]), "(no workspaces)\n");
    let diagnostic = cmd_hooks::hook_live_evidence(std::slice::from_ref(&ws)).join("\n");
    assert!(diagnostic.contains(&format!("surface={t1} owner=hook")));
    assert!(diagnostic.contains("evidence=Screen since 2026-10-30"));
    assert!(diagnostic.contains("seq=Some(7)"));
    assert!(diagnostic.contains("wait_scopes=1"));
    assert!(diagnostic.contains("Tool:Question/Unknown retry=Unknown context=None"));
    for private in [
        "session-1",
        "approval needed",
        "Waiting for answer",
        "demo",
        "/tmp/claude.sock",
    ] {
        assert!(!diagnostic.contains(private), "doctor leaked {private}");
    }
    let mut many = ws.clone();
    many.panes[0].tabs = vec![many.panes[0].tabs[0].clone(); 33];
    let bounded = cmd_hooks::hook_live_evidence(&[many]);
    assert_eq!(bounded.len(), 33);
    assert!(bounded[32].contains("additional agents omitted"));
    assert!(cmd_hooks::hook_live_evidence(&[])[0].contains("no current agent evidence"));

    let workspaces = [ws];
    let agents = render_agents(&workspaces, false).unwrap();
    assert!(agents.contains("demo-1234-abcd\tyes"));
    let agents = render_agents(&workspaces, true).unwrap();
    let rows: serde_json::Value = serde_json::from_str(&agents).unwrap();
    assert_eq!(rows[0]["session_name"], "demo-1234-abcd");
    assert_eq!(rows[0]["messaging"], true);
    assert_eq!(rows[0]["identity_source"], "flowmux:hook");
    assert_eq!(rows[0]["status_evidence"]["source"], "screen");
    assert_eq!(rows[0]["status_evidence"]["since"], "2026-10-30T00:00:00Z");
    assert_eq!(rows[0]["status_text"], "Waiting for answer");
    assert_eq!(rows[0]["pending_waits"][0]["reason"], "question");
    assert_eq!(rows[0]["pending_waits"][0]["count"], 2);
    assert_eq!(rows[0]["attention"], "input_required");
    let mut legacy =
        serde_json::to_value(workspaces[0].panes[0].tabs[0].agent.as_ref().unwrap()).unwrap();
    for field in ["status_evidence", "pending_waits", "status_text"] {
        legacy.as_object_mut().unwrap().remove(field);
    }
    let legacy: TreeAgent = serde_json::from_value(legacy).unwrap();
    assert!(legacy.status_evidence.is_none());
    assert!(legacy.pending_waits.is_empty());
    assert!(legacy.status_text.is_none());
}

#[test]
fn identify_and_capabilities_parse_as_local_commands() {
    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "identify", "--session", "current-session"]).unwrap().cmd,
        Cmd::Identify { session: Some(id), agent: None } if id == "current-session"
    ));
    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "identify"]).unwrap().cmd,
        Cmd::Identify {
            session: None,
            agent: None
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "identify", "--agent", "claude"]).unwrap().cmd,
        Cmd::Identify { session: None, agent: Some(agent) } if agent == "claude"
    ));
    assert!(Cli::try_parse_from([
        "flowmuxctl",
        "identify",
        "--agent",
        "claude",
        "--session",
        "session"
    ])
    .is_err());
    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "capabilities"])
            .unwrap()
            .cmd,
        Cmd::Capabilities
    ));
}

#[test]
fn local_only_commands_parse_to_local_variants() {
    let theme = Cli::try_parse_from(["flowmuxctl", "theme", "path"]).unwrap();
    assert!(matches!(theme.cmd, Cmd::Theme { op: ThemeOp::Path }));

    let theme_src = PathBuf::from("/tmp/flowmux-theme.toml");
    let import =
        Cli::try_parse_from(["flowmuxctl", "theme", "import", "/tmp/flowmux-theme.toml"]).unwrap();
    assert!(matches!(
        import.cmd,
        Cmd::Theme {
            op: ThemeOp::Import { src }
        } if src == theme_src
    ));

    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "list-browsers"])
            .unwrap()
            .cmd,
        Cmd::ListBrowsers
    ));
    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "doctor"]).unwrap().cmd,
        Cmd::Doctor
    ));
    assert!(matches!(
        Cli::try_parse_from(["flowmuxctl", "fix"]).unwrap().cmd,
        Cmd::Fix
    ));

    let agent = Cli::try_parse_from([
        "flowmuxctl",
        "agent",
        "install",
        "--agent",
        "codex",
        "--force",
    ])
    .unwrap();
    assert!(matches!(
        agent.cmd,
        Cmd::Agent {
            op: AgentOp::Install { agent, skill, force }
        } if agent == vec!["codex"] && skill == "flowmux-browser" && force
    ));

    let hooks = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "setup",
        "--agent",
        "claude",
        "--flowmux-bin",
        "/usr/bin/flowmux",
    ])
    .unwrap();
    assert!(matches!(
        hooks.cmd,
        Cmd::Hooks {
            op: HooksOp::Setup {
                agent,
                flowmux_bin: Some(bin),
            }
        } if agent == vec!["claude"] && bin == "/usr/bin/flowmux"
    ));
}

#[test]
fn cline_is_accepted_by_skill_and_hook_install_commands() {
    let agent = Cli::try_parse_from(["flowmuxctl", "agent", "doctor", "--agent", "cline"]).unwrap();
    assert!(matches!(
        agent.cmd,
        Cmd::Agent {
            op: AgentOp::Doctor { agent, .. }
        } if agent == vec!["cline"]
    ));

    let hooks = Cli::try_parse_from(["flowmuxctl", "hooks", "setup", "--agent", "cline"]).unwrap();
    assert!(matches!(
        hooks.cmd,
        Cmd::Hooks {
            op: HooksOp::Setup { agent, .. }
        } if agent == vec!["cline"]
    ));
}

#[test]
fn antigravity_is_supported_by_skill_and_hook_management_parsers() {
    for operation in ["install", "doctor", "uninstall"] {
        let cli = Cli::try_parse_from(["flowmuxctl", "agent", operation, "--agent", "antigravity"])
            .unwrap_or_else(|error| panic!("agent {operation} must accept antigravity: {error}"));
        let agent = match cli.cmd {
            Cmd::Agent {
                op: AgentOp::Install { agent, .. },
            }
            | Cmd::Agent {
                op: AgentOp::Doctor { agent, .. },
            }
            | Cmd::Agent {
                op: AgentOp::Uninstall { agent, .. },
            } => agent,
            _ => panic!("expected agent {operation}"),
        };
        assert_eq!(agent, ["antigravity"]);
    }

    for operation in ["setup", "uninstall"] {
        let cli = Cli::try_parse_from(["flowmuxctl", "hooks", operation, "--agent", "antigravity"])
            .unwrap_or_else(|error| panic!("hooks {operation} must accept antigravity: {error}"));
        let agent = match cli.cmd {
            Cmd::Hooks {
                op: HooksOp::Setup { agent, .. },
            }
            | Cmd::Hooks {
                op: HooksOp::Uninstall { agent },
            } => agent,
            _ => panic!("expected hooks {operation}"),
        };
        assert_eq!(agent, ["antigravity"]);
    }
}

#[test]
fn identity_from_env_resolves_flowmux_context() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
        std::env::set_var("FLOWMUX_WORKSPACE_ID", "ws-1");
        std::env::set_var("FLOWMUX_SOCKET_PATH", "/run/flowmux.sock");
        // An empty var must read as None, not Some("").
        std::env::set_var("FLOWMUX_SURFACE_ID", "");
    }
    let id = Identity::from_env();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
        std::env::remove_var("FLOWMUX_WORKSPACE_ID");
        std::env::remove_var("FLOWMUX_SOCKET_PATH");
        std::env::remove_var("FLOWMUX_SURFACE_ID");
    }
    assert_eq!(id.pane.as_deref(), Some(pane.to_string().as_str()));
    assert_eq!(id.workspace.as_deref(), Some("ws-1"));
    assert_eq!(id.socket.as_deref(), Some("/run/flowmux.sock"));
    assert_eq!(id.surface, None);
}

/// The hidden hyphenated aliases must keep mapping to the same
/// requests so pre-namespace scripts/hooks do not break.
#[test]
fn browser_hyphenated_aliases_still_work() {
    let pane = PaneId::new();
    let cli =
        Cli::try_parse_from(["flowmuxctl", "browser-click", &pane.to_string(), "e3"]).unwrap();
    let req = build_request(cli.cmd).unwrap();
    assert!(matches!(req, Request::BrowserClick { target, .. } if target == "e3"));
}

/// Serialize every test that reads/writes the FLOWMUX_* pane routing
/// variables, including the hooks.rs tests — cargo
/// runs tests in parallel within a single binary, and they share
/// process-global env. Without this lock, a `set_var` from one
/// test races a `remove_var` from another and one of them sees
/// the wrong value.
pub(crate) fn flowmux_pane_env_lock() -> std::sync::MutexGuard<'static, ()> {
    use std::sync::{Mutex, OnceLock};
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

#[test]
fn browser_open_no_flags_defaults_to_right_split() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }

    let req = build_request(Cmd::Browser {
        receipt: ReceiptArgs::default(),
        task: None,
        surface: None,
        op: BrowserOp::Open {
            pane: None,
            url: "https://example.com".into(),
            right: false,
            down: false,
        },
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserOpen {
            url,
            target_pane: None,
            direction: SplitDirection::Vertical,
        } if url == "https://example.com"
    ));
}

#[test]
fn browser_open_picks_target_pane_from_flowmux_pane_id_env() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    let pane_str = pane.to_string();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", &pane_str);
    }

    let req = build_request(Cmd::Browser {
        receipt: ReceiptArgs::default(),
        task: None,
        surface: None,
        op: BrowserOp::Open {
            pane: None,
            url: "https://example.com".into(),
            right: false,
            down: false,
        },
    })
    .unwrap();

    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }

    assert!(matches!(
        req,
        Request::BrowserOpen { target_pane: Some(got), .. } if got == pane
    ));
}

#[test]
fn browser_open_explicit_pane_overrides_environment() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", PaneId::new().to_string());
    }
    let cli = Cli::try_parse_from([
        "flowmux",
        "browser",
        "open",
        "about:blank",
        "--pane",
        &format!("pane:{pane}"),
    ])
    .unwrap();
    let req = build_request(cli.cmd).unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(req, Request::BrowserOpen { target_pane: Some(got), .. } if got == pane));
}

#[test]
fn browser_open_ignores_invalid_flowmux_pane_id_env() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", "not-a-uuid");
    }

    let req = build_request(Cmd::Browser {
        receipt: ReceiptArgs::default(),
        task: None,
        surface: None,
        op: BrowserOp::Open {
            pane: None,
            url: "https://example.com".into(),
            right: false,
            down: false,
        },
    })
    .unwrap();

    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }

    assert!(matches!(
        req,
        Request::BrowserOpen {
            target_pane: None,
            ..
        }
    ));
}

#[test]
fn browser_open_with_right_is_vertical_split() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }

    let req = build_request(Cmd::Browser {
        receipt: ReceiptArgs::default(),
        task: None,
        surface: None,
        op: BrowserOp::Open {
            pane: None,
            url: "https://a.test".into(),
            right: true,
            down: false,
        },
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserOpen {
            target_pane: None,
            direction: SplitDirection::Vertical,
            ..
        }
    ));
}

#[test]
fn browser_open_with_down_is_horizontal_split() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }

    let req = build_request(Cmd::Browser {
        receipt: ReceiptArgs::default(),
        task: None,
        surface: None,
        op: BrowserOp::Open {
            pane: None,
            url: "https://a.test".into(),
            right: false,
            down: true,
        },
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserOpen {
            target_pane: None,
            direction: SplitDirection::Horizontal,
            ..
        }
    ));
}

#[test]
fn browser_navigate_maps_pane_and_url() {
    let pane = PaneId::new();
    let req = build_request(Cmd::BrowserNavigate {
        pane,
        url: "https://example.com/x?y=1".into(),
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserNavigate { pane: got, url }
            if got == pane && url == "https://example.com/x?y=1"
    ));
}

#[test]
fn browser_navigation_wait_maps_to_load_request() {
    use flowmux_ipc::protocol::BrowserLoadAction;
    let pane = PaneId::new();
    let id = pane.to_string();
    let parse = |args: &[&str]| {
        let mut argv = vec!["flowmuxctl", "browser"];
        argv.extend_from_slice(args);
        build_request(Cli::try_parse_from(argv).unwrap().cmd).unwrap()
    };
    assert!(matches!(
        parse(&["navigate", &id, "https://example.com/", "--wait"]),
        Request::BrowserLoad { pane: got, action: BrowserLoadAction::Navigate(url), timeout_ms: 15_000 }
            if got == pane && url == "https://example.com/"
    ));
    assert!(matches!(
        parse(&["reload", &id, "--wait", "--timeout-ms", "2500"]),
        Request::BrowserLoad {
            action: BrowserLoadAction::Reload,
            timeout_ms: 2500,
            ..
        }
    ));
    assert!(matches!(
        parse(&["back", &id, "--wait"]),
        Request::BrowserLoad {
            action: BrowserLoadAction::Back,
            ..
        }
    ));
    assert!(matches!(
        parse(&["forward", &id, "--wait"]),
        Request::BrowserLoad {
            action: BrowserLoadAction::Forward,
            ..
        }
    ));
    // Without --wait the existing requests and plain `ok` output are unchanged.
    assert!(matches!(
        parse(&["navigate", &id, "https://example.com/"]),
        Request::BrowserNavigate { .. }
    ));
    assert!(matches!(
        parse(&["reload", &id]),
        Request::BrowserReload { .. }
    ));
    assert!(
        Cli::try_parse_from(["flowmuxctl", "browser", "back", &id, "--timeout-ms", "10"]).is_err()
    );
}

#[test]
fn browser_history_verbs_map_pane_only() {
    let pane = PaneId::new();
    assert!(matches!(
        build_request(Cmd::BrowserBack { pane }).unwrap(),
        Request::BrowserBack { pane: got } if got == pane
    ));
    assert!(matches!(
        build_request(Cmd::BrowserForward { pane }).unwrap(),
        Request::BrowserForward { pane: got } if got == pane
    ));
    assert!(matches!(
        build_request(Cmd::BrowserReload { pane }).unwrap(),
        Request::BrowserReload { pane: got } if got == pane
    ));
}

#[test]
fn browser_url_and_title_verbs_map_pane_only() {
    let pane = PaneId::new();
    assert!(matches!(
        build_request(Cmd::BrowserUrl { pane }).unwrap(),
        Request::BrowserUrl { pane: got } if got == pane
    ));
    assert!(matches!(
        build_request(Cmd::BrowserTitle { pane }).unwrap(),
        Request::BrowserTitle { pane: got } if got == pane
    ));
}

#[test]
fn browser_click_maps_pane_and_target() {
    let pane = PaneId::new();
    let req = build_request(Cmd::BrowserClick {
        pane,
        target: "e7".into(),
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserClick { pane: got, target } if got == pane && target == "e7"
    ));
}

#[test]
fn browser_fill_maps_pane_target_and_value() {
    let pane = PaneId::new();
    let req = build_request(Cmd::BrowserFill {
        pane,
        target: "e3".into(),
        value: "hello world".into(),
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserFill { pane: got, target, value }
            if got == pane && target == "e3" && value == "hello world"
    ));
}

#[test]
fn browser_select_maps_pane_target_and_value() {
    let pane = PaneId::new();
    let req = build_request(Cmd::BrowserSelect {
        pane,
        target: "e9".into(),
        value: "OptionA".into(),
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserSelect { pane: got, target, value }
            if got == pane && target == "e9" && value == "OptionA"
    ));
}

#[test]
fn browser_scroll_preserves_negative_offsets() {
    let pane = PaneId::new();
    let req = build_request(Cmd::BrowserScroll {
        pane,
        target: "root".into(),
        x: -10,
        y: 250,
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserScroll { pane: got, target, x: -10, y: 250 }
            if got == pane && target == "root"
    ));
}

#[test]
fn browser_scroll_pages_is_an_alternative_to_ref_offsets() {
    let pane = PaneId::new();
    let id = pane.to_string();
    let parse = |args: &[&str]| {
        let mut argv = vec!["flowmuxctl", "browser", "scroll", id.as_str()];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).map(|cli| build_request(cli.cmd))
    };
    assert!(matches!(
        parse(&["e1-x", "0", "250"]).unwrap().unwrap(),
        Request::BrowserScroll { target, x: 0, y: 250, .. } if target == "e1-x"
    ));
    assert!(matches!(
        parse(&["--pages", "-1.5"]).unwrap().unwrap(),
        Request::BrowserScrollPages { within: None, pages, .. } if pages == -1.5
    ));
    assert!(matches!(
        parse(&["--pages", "2", "--within", "e3-x"]).unwrap().unwrap(),
        Request::BrowserScrollPages { within: Some(within), .. } if within == "e3-x"
    ));
    assert!(parse(&[]).is_err());
    assert!(parse(&["e1-x", "0", "1", "--pages", "1"]).is_err());
    assert!(parse(&["--within", "e3-x"]).is_err());
    assert!(parse(&["--pages", "0"]).unwrap().is_err());
}

#[test]
fn browser_type_preserves_unicode_text() {
    let pane = PaneId::new();
    let req = build_request(Cmd::BrowserType {
        pane,
        text: "hello there 🚀".into(),
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserType { pane: got, text }
            if got == pane && text == "hello there 🚀"
    ));
}

#[test]
fn browser_press_maps_named_keys() {
    let pane = PaneId::new();
    for key in ["Enter", "Tab", "ArrowDown", "Escape", "F1"] {
        let req = build_request(Cmd::BrowserPress {
            pane,
            key: key.into(),
        })
        .unwrap();
        assert!(matches!(
            req,
            Request::BrowserPress { pane: got, key: got_key }
                if got == pane && got_key == key
        ));
    }
}

#[test]
fn browser_text_value_attr_each_carry_their_fields() {
    let pane = PaneId::new();
    assert!(matches!(
        build_request(Cmd::BrowserText {
            pane,
            target: "e1".into()
        })
        .unwrap(),
        Request::BrowserText { pane: got, target } if got == pane && target == "e1"
    ));
    assert!(matches!(
        build_request(Cmd::BrowserValue {
            pane,
            target: "e2".into()
        })
        .unwrap(),
        Request::BrowserValue { pane: got, target } if got == pane && target == "e2"
    ));
    let req = build_request(Cmd::BrowserAttr {
        pane,
        target: "link".into(),
        name: "href".into(),
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::BrowserAttr { pane: got, target, name }
            if got == pane && target == "link" && name == "href"
    ));
}

// -- Notification CLI surface --------------------------------------
//
// 5 variants per feature, each provoking one realistic mistake the
// user might make from a hook script.

#[test]
fn notify_with_explicit_pane_passes_it_through_even_when_env_set() {
    let _g = flowmux_pane_env_lock();
    let env_pane = PaneId::new();
    let arg_pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", env_pane.to_string());
    }
    let req = build_request(Cmd::Notify {
        pane: Some(arg_pane),
        title: "Build".into(),
        level: "info".into(),
        body: "ok".into(),
    })
    .unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    // Explicit --pane wins. Env is only a fallback.
    assert!(matches!(
        req,
        Request::Notify { pane: Some(got), .. } if got == arg_pane
    ));
}

#[test]
fn notify_falls_back_to_flowmux_pane_id_env() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
    }
    let req = build_request(Cmd::Notify {
        pane: None,
        title: "Build".into(),
        level: "attention".into(),
        body: "ready".into(),
    })
    .unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        req,
        Request::Notify { pane: Some(got), level: NotificationLevel::NeedsInput, .. }
            if got == pane
    ));
}

#[test]
fn notify_with_no_pane_and_no_env_yields_global_notification() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    let req = build_request(Cmd::Notify {
        pane: None,
        title: "Build".into(),
        level: "info".into(),
        body: "ok".into(),
    })
    .unwrap();
    assert!(matches!(req, Request::Notify { pane: None, .. }));
}

#[test]
fn notify_ignores_invalid_flowmux_pane_id_env_instead_of_panicking() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", "not-a-uuid");
    }
    let req = build_request(Cmd::Notify {
        pane: None,
        title: "Build".into(),
        level: "info".into(),
        body: "ok".into(),
    })
    .unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    // Bad env should not crash; fall back to None and let the
    // daemon fire a global toast.
    assert!(matches!(req, Request::Notify { pane: None, .. }));
}

#[test]
fn notify_unknown_level_string_falls_back_to_info_not_panic() {
    // parse_level is documented to default unknown strings to Info.
    // A clap value_parser already rejects unknown strings at the
    // CLI boundary, but the inner parse_level should still be
    // defensive — if a future caller passes "warn" they get Info.
    assert_eq!(parse_level("warn"), NotificationLevel::Info);
    assert_eq!(parse_level(""), NotificationLevel::Info);
    assert_eq!(parse_level("ATTENTION"), NotificationLevel::Info); // case-sensitive on purpose
}

// -- NotifyComplete (claude / opencode / codex hook helper) ---------

#[test]
fn notify_complete_default_message_uses_completed_level() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    let req = build_request(Cmd::NotifyComplete {
        agent: "Claude".into(),
        message: None,
        pane: None,
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::Notify {
            pane: None,
            level: NotificationLevel::TurnCompleted,
            ..
        }
    ));
    if let Request::Notify { title, body, .. } = req {
        assert!(title.contains("Claude"), "title carries agent: {title}");
        assert_eq!(body, "task complete");
    }
}

#[test]
fn notify_complete_passes_explicit_message_verbatim() {
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    let req = build_request(Cmd::NotifyComplete {
        agent: "Codex".into(),
        message: Some("waiting for approval".into()),
        pane: None,
    })
    .unwrap();
    if let Request::Notify { body, .. } = req {
        assert_eq!(body, "waiting for approval");
    } else {
        panic!("expected Notify");
    }
}

#[test]
fn notify_complete_picks_pane_from_env_for_focus_routing() {
    let _g = flowmux_pane_env_lock();
    let pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", pane.to_string());
    }
    let req = build_request(Cmd::NotifyComplete {
        agent: "OpenCode".into(),
        message: None,
        pane: None,
    })
    .unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        req,
        Request::Notify { pane: Some(got), .. } if got == pane
    ));
}

#[test]
fn notify_complete_explicit_pane_overrides_env() {
    let _g = flowmux_pane_env_lock();
    let env_pane = PaneId::new();
    let arg_pane = PaneId::new();
    unsafe {
        std::env::set_var("FLOWMUX_PANE_ID", env_pane.to_string());
    }
    let req = build_request(Cmd::NotifyComplete {
        agent: "claude".into(),
        message: Some("hi".into()),
        pane: Some(arg_pane),
    })
    .unwrap();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    assert!(matches!(
        req,
        Request::Notify { pane: Some(got), .. } if got == arg_pane
    ));
}

#[test]
fn notify_complete_handles_empty_agent_string_without_panic() {
    // A buggy hook might forget to substitute the agent name. The
    // CLI should still produce a Notify (the resulting title is
    // useless but the toast is harmless), not crash mid-pipeline.
    let _g = flowmux_pane_env_lock();
    unsafe {
        std::env::remove_var("FLOWMUX_PANE_ID");
    }
    let req = build_request(Cmd::NotifyComplete {
        agent: String::new(),
        message: None,
        pane: None,
    })
    .unwrap();
    assert!(matches!(
        req,
        Request::Notify {
            level: NotificationLevel::TurnCompleted,
            ..
        }
    ));
}

// -- Agent hook event parsing -------------------------------------
//
// The OpenCode Flatpak plugin passes pane/surface as explicit
// `--pane` / `--surface` flags because `flatpak run` resets env
// before the in-sandbox CLI is reached, so the legacy
// FLOWMUX_PANE_ID env-var path returns None across the boundary.
// These tests pin the clap surface that path depends on.

#[test]
fn hooks_claude_post_tool_batch_accepts_explicit_context() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "claude",
        "post-tool-batch",
        "--pane",
        &pane.to_string(),
        "--surface",
        &surface.to_string(),
    ])
    .expect("Claude hook context flags must parse after the subcommand");
    let Cmd::Hooks {
        op:
            HooksOp::Claude {
                pane: got_pane,
                surface: got_surface,
                event: ClaudeHookEvent::PostToolBatch,
            },
    } = cli.cmd
    else {
        panic!("expected hooks claude post-tool-batch variant");
    };
    assert_eq!(got_pane, Some(pane));
    assert_eq!(got_surface, Some(surface));
}

#[test]
fn hooks_opencode_stop_accepts_pane_and_surface_flags() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "opencode",
        "stop",
        "--pane",
        &pane.to_string(),
        "--surface",
        &surface.to_string(),
    ])
    .expect("clap must parse the OpenCode plugin's argv shape");
    let Cmd::Hooks {
        op:
            HooksOp::Opencode {
                event:
                    AgentHookEvent::Stop(HookArgs {
                        pane: got_pane,
                        surface: got_surface,
                        args,
                    }),
            },
    } = cli.cmd
    else {
        panic!("expected hooks opencode stop variant");
    };
    assert_eq!(got_pane, Some(pane));
    assert_eq!(got_surface, Some(surface));
    assert!(args.is_empty(), "no trailing payload was provided");
}

#[test]
fn hooks_opencode_running_accepts_pane_and_surface_flags() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "opencode",
        "running",
        "--pane",
        &pane.to_string(),
        "--surface",
        &surface.to_string(),
    ])
    .expect("running hook should parse");
    let Cmd::Hooks {
        op:
            HooksOp::Opencode {
                event:
                    AgentHookEvent::Running(HookArgs {
                        pane: p,
                        surface: s,
                        ..
                    }),
            },
    } = cli.cmd
    else {
        panic!("expected opencode running hook");
    };
    assert_eq!(p, Some(pane));
    assert_eq!(s, Some(surface));
}

#[test]
fn hooks_opencode_session_start_accepts_context_and_session_payload() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let payload = r#"{"session_id":"session-1"}"#;
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "opencode",
        "session-start",
        "--pane",
        &pane.to_string(),
        "--surface",
        &surface.to_string(),
        payload,
    ])
    .expect("session-start hook should parse context and payload");
    let Cmd::Hooks {
        op:
            HooksOp::Opencode {
                event:
                    AgentHookEvent::SessionStart(HookArgs {
                        pane: got_pane,
                        surface: got_surface,
                        args,
                    }),
            },
    } = cli.cmd
    else {
        panic!("expected opencode session-start hook");
    };
    assert_eq!(got_pane, Some(pane));
    assert_eq!(got_surface, Some(surface));
    assert_eq!(args, vec![payload.to_string()]);
}

#[test]
fn hooks_opencode_initial_status_is_not_a_turn_completion() {
    use flowmux_core::{AgentActivity, AgentStatus};
    for (agent, source, status, expected) in [
        ("opencode", "tui-route", "idle", Some(AgentActivity::Idle)),
        (
            "opencode",
            "tui-route",
            "busy",
            Some(AgentActivity::Running),
        ),
        (
            "opencode",
            "tui-route",
            "retry",
            Some(AgentActivity::Running),
        ),
        (
            "opencode",
            "tui-route",
            "needs_input",
            Some(AgentActivity::NeedsInput),
        ),
        ("opencode", "tui-route", "unexpected", None),
        ("opencode", "server", "idle", None),
        ("codex", "tui-route", "idle", None),
    ] {
        let input = serde_json::from_value(serde_json::json!({
            "source": source, "session_status": status, "session_id": "native-session"
        }))
        .unwrap();
        let request = crate::cmd_hooks::build_generic_session_start_request(
            agent, agent, &input, None, None, None,
        );
        let flowmux_ipc::protocol::Request::AgentActivityUpdate {
            activity,
            status,
            session_id,
            ..
        } = request
        else {
            panic!("initial state must only update activity, never notify completion");
        };
        assert_eq!(activity, expected);
        assert_eq!(
            status,
            Some(
                expected
                    .map(AgentActivity::status)
                    .unwrap_or(AgentStatus::Unknown)
            )
        );
        assert_eq!(session_id.as_deref(), Some("native-session"));
    }
}

#[test]
fn hooks_opencode_stop_keeps_trailing_payload_after_flags() {
    // The plugin always emits flags before the optional JSON
    // payload (Codex-compat) so clap can split them cleanly. Make
    // sure that ordering still parses with the payload intact.
    let pane = PaneId::new();
    let payload = r#"{"message":"all done"}"#;
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "opencode",
        "notification",
        "--pane",
        &pane.to_string(),
        payload,
    ])
    .expect("flags-before-payload must parse");
    let Cmd::Hooks {
        op:
            HooksOp::Opencode {
                event:
                    AgentHookEvent::Notification(HookArgs {
                        pane: got_pane,
                        surface,
                        args,
                    }),
            },
    } = cli.cmd
    else {
        panic!("expected hooks opencode notification variant");
    };
    assert_eq!(got_pane, Some(pane));
    assert!(surface.is_none());
    assert_eq!(args, vec![payload.to_string()]);
}

#[test]
fn hooks_opencode_stop_with_no_flags_parses_empty() {
    // Backwards-compat: when no flags are present (legacy
    // installs that never emit them) the CLI must still parse so
    // `pane_from_env` / `surface_from_env` can resolve the values.
    let cli = Cli::try_parse_from(["flowmuxctl", "hooks", "opencode", "stop"])
        .expect("flag-less stop must still parse");
    let Cmd::Hooks {
        op:
            HooksOp::Opencode {
                event:
                    AgentHookEvent::Stop(HookArgs {
                        pane,
                        surface,
                        args,
                    }),
            },
    } = cli.cmd
    else {
        panic!("expected hooks opencode stop variant");
    };
    assert!(pane.is_none());
    assert!(surface.is_none());
    assert!(args.is_empty());
}

#[test]
fn hooks_codex_stop_inherits_the_same_pane_flag_surface() {
    // AgentHookEvent is shared with Codex's native hook path, which
    // forwards explicit context across a sandbox boundary.
    let pane = PaneId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "codex",
        "stop",
        "--pane",
        &pane.to_string(),
    ])
    .expect("codex must accept the same flag");
    let Cmd::Hooks {
        op:
            HooksOp::Codex {
                event: AgentHookEvent::Stop(HookArgs { pane: got_pane, .. }),
            },
    } = cli.cmd
    else {
        panic!("expected hooks codex stop variant");
    };
    assert_eq!(got_pane, Some(pane));
}

#[test]
fn hooks_codex_exposes_every_installed_lifecycle_subcommand() {
    let parse = |subcommand: &str| {
        let cli = Cli::try_parse_from(["flowmuxctl", "hooks", "codex", subcommand])
            .unwrap_or_else(|error| panic!("codex {subcommand} must parse: {error}"));
        let Cmd::Hooks {
            op: HooksOp::Codex { event },
        } = cli.cmd
        else {
            panic!("expected hooks codex {subcommand}");
        };
        event
    };

    assert!(matches!(
        parse("session-start"),
        AgentHookEvent::SessionStart(_)
    ));
    assert!(matches!(parse("running"), AgentHookEvent::Running(_)));
    assert!(matches!(parse("turn-start"), AgentHookEvent::TurnStart(_)));
    assert!(matches!(
        parse("subagent-start"),
        AgentHookEvent::SubagentStart(_)
    ));
    assert!(matches!(
        parse("subagent-stop"),
        AgentHookEvent::SubagentStop(_)
    ));
    assert!(matches!(
        parse("notification"),
        AgentHookEvent::Notification(_)
    ));
    assert!(matches!(parse("stop"), AgentHookEvent::Stop(_)));
    assert!(matches!(parse("interrupt"), AgentHookEvent::Interrupt(_)));
    assert!(matches!(
        parse("session-end"),
        AgentHookEvent::SessionEnd(_)
    ));
}

#[test]
fn hooks_gemini_exposes_every_installed_lifecycle_subcommand() {
    let parse = |subcommand: &str| {
        let cli = Cli::try_parse_from(["flowmuxctl", "hooks", "gemini", subcommand])
            .unwrap_or_else(|error| panic!("gemini {subcommand} must parse: {error}"));
        let Cmd::Hooks {
            op: HooksOp::Gemini { event },
        } = cli.cmd
        else {
            panic!("expected hooks gemini {subcommand}");
        };
        event
    };

    assert!(matches!(
        parse("session-start"),
        AgentHookEvent::SessionStart(_)
    ));
    assert!(matches!(parse("running"), AgentHookEvent::Running(_)));
    assert!(matches!(parse("stop"), AgentHookEvent::Stop(_)));
    assert!(matches!(
        parse("session-end"),
        AgentHookEvent::SessionEnd(_)
    ));
    assert!(matches!(
        parse("notification"),
        AgentHookEvent::Notification(_)
    ));
}

#[test]
fn hooks_antigravity_uses_the_generic_event_parser() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "antigravity",
        "stop",
        "--pane",
        &pane.to_string(),
        "--surface",
        &surface.to_string(),
    ])
    .expect("antigravity stop hook must be public and accept generic context flags");

    assert!(matches!(
        cli.cmd,
        Cmd::Hooks {
            op: HooksOp::Antigravity {
                event: AgentHookEvent::Stop(HookArgs {
                    pane: Some(got_pane),
                    surface: Some(got_surface),
                    ..
                }),
            },
        } if got_pane == pane && got_surface == surface
    ));
}

#[test]
fn antigravity_hook_stdout_contract_is_valid_json() {
    use crate::cmd_hooks::write_antigravity_hook_response;

    let render = |event: AgentHookEvent| {
        let mut output = Vec::new();
        write_antigravity_hook_response(&event, &mut output).unwrap();
        let text = String::from_utf8(output).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        (text, json)
    };

    let (running_text, running_json) = render(AgentHookEvent::Running(HookArgs {
        pane: None,
        surface: None,
        args: Vec::new(),
    }));
    assert_eq!(running_text, "{}\n");
    assert_eq!(running_json, serde_json::json!({}));

    let (stop_text, stop_json) = render(AgentHookEvent::Stop(HookArgs {
        pane: None,
        surface: None,
        args: Vec::new(),
    }));
    assert_eq!(stop_text, "{\"decision\":\"\"}\n");
    assert_eq!(stop_json, serde_json::json!({"decision": ""}));
}

#[test]
fn native_provider_completion_uses_atomic_lifecycle_delivery() {
    use crate::cmd_hooks::build_generic_stop_requests;
    let surface = SurfaceId::new();
    let input = crate::hooks::ClaudeHookInput {
        session_id: Some("native-session".into()),
        last_assistant_message: Some("finished".into()),
        ..Default::default()
    };
    for agent in ["gemini", "antigravity", "cline", "opencode"] {
        let requests =
            build_generic_stop_requests(agent, agent, agent, &input, None, None, Some(surface));
        assert!(
            matches!(requests.as_slice(), [Request::AgentLifecycleUpdate {
                surface: got_surface, session_id,
                lifecycle,
                ..
            }] if *got_surface == surface && session_id == "native-session"
                && match lifecycle {
                    flowmux_ipc::protocol::AgentLifecycleEvent::TurnStopRequested { message, .. }
                        if matches!(agent, "gemini" | "antigravity") => message.as_deref() == Some("finished"),
                    flowmux_ipc::protocol::AgentLifecycleEvent::TurnStopped { message, .. }
                        if matches!(agent, "cline" | "opencode") => message.as_deref() == Some("finished"),
                    _ => false,
                }),
            "{agent}: {requests:?}"
        );
    }
}

#[test]
fn antigravity_non_idle_stop_preserves_working_state() {
    use crate::cmd_hooks::build_generic_stop_requests;
    use crate::hooks::ClaudeHookInput;

    let input = |fully_idle| ClaudeHookInput {
        session_id: Some("conversation-1".into()),
        last_assistant_message: Some("finished the task".into()),
        fully_idle,
        ..ClaudeHookInput::default()
    };

    assert!(build_generic_stop_requests(
        "Antigravity",
        "antigravity",
        "Antigravity",
        &input(Some(false)),
        None,
        None,
        None,
    )
    .is_empty());

    for fully_idle in [Some(true), None] {
        let surface = SurfaceId::new();
        let requests = build_generic_stop_requests(
            "Antigravity",
            "antigravity",
            "Antigravity",
            &input(fully_idle),
            None,
            None,
            Some(surface),
        );
        assert!(
            matches!(requests.as_slice(), [Request::AgentLifecycleUpdate {
            lifecycle: flowmux_ipc::protocol::AgentLifecycleEvent::TurnStopRequested { message, .. }, ..
        }] if message.as_deref() == Some("finished the task"))
        );
        assert!(build_generic_stop_requests(
            "Antigravity",
            "antigravity",
            "Antigravity",
            &input(fully_idle),
            None,
            None,
            None
        )
        .is_empty());
    }
}

#[test]
fn antigravity_termination_reasons_preserve_outcome() {
    use crate::cmd_hooks::build_generic_stop_requests;
    use flowmux_ipc::protocol::AgentLifecycleEvent;
    for (reason, outcome) in [
        ("ERROR", flowmux_core::AgentTurnOutcome::Failed),
        ("USER_CANCELED", flowmux_core::AgentTurnOutcome::Canceled),
    ] {
        for fully_idle in [Some(true), None, Some(false)] {
            let input: crate::hooks::ClaudeHookInput = serde_json::from_value(serde_json::json!({
                "conversationId": "conversation-1", "terminationReason": reason,
                "fullyIdle": fully_idle, "error": {"message": "details"},
            }))
            .unwrap();
            let requests = build_generic_stop_requests(
                "Antigravity",
                "antigravity",
                "Antigravity",
                &input,
                None,
                None,
                Some(SurfaceId::new()),
            );
            if fully_idle == Some(false) {
                assert!(requests.is_empty());
            } else {
                assert!(
                    matches!(requests.first(), Some(Request::AgentLifecycleUpdate {
                    lifecycle: AgentLifecycleEvent::TurnFinished { outcome: actual, message, .. }, ..
                }) if *actual == outcome && message.as_deref() == Some("details")),
                    "{requests:?}"
                );
            }
            assert_eq!(
                requests.iter().any(|request| matches!(
                    request,
                    Request::Notify {
                        level: NotificationLevel::Error,
                        ..
                    }
                )),
                fully_idle != Some(false) && outcome == flowmux_core::AgentTurnOutcome::Failed
            );
            let fallback = build_generic_stop_requests(
                "Antigravity",
                "antigravity",
                "Antigravity",
                &input,
                None,
                None,
                None,
            );
            assert!(!fallback.iter().any(|request| matches!(
                request,
                Request::Notify {
                    level: NotificationLevel::TurnCompleted,
                    ..
                }
            )));
        }
    }
}

#[test]
fn hooks_cline_notification_uses_generic_agent_event_parser() {
    let surface = SurfaceId::new();
    let payload = r#"{"message":"needs approval"}"#;
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "hooks",
        "cline",
        "notification",
        "--surface",
        &surface.to_string(),
        payload,
    ])
    .expect("cline must accept the generic hook event shape");
    let Cmd::Hooks {
        op:
            HooksOp::Cline {
                event:
                    AgentHookEvent::Notification(HookArgs {
                        pane,
                        surface: got_surface,
                        args,
                    }),
            },
    } = cli.cmd
    else {
        panic!("expected hooks cline notification variant");
    };
    assert!(pane.is_none());
    assert_eq!(got_surface, Some(surface));
    assert_eq!(args, vec![payload.to_string()]);
}

#[test]
fn claude_session_end_only_forgets_deliberate_termination() {
    use crate::cmd_hooks::{
        claude_session_end_forget_request, claude_session_end_forgets_resume_binding,
    };

    for reason in [
        "clear",
        "resume",
        "logout",
        "prompt_input_exit",
        "bypass_permissions_disabled",
    ] {
        assert!(
            claude_session_end_forgets_resume_binding(Some(reason)),
            "{reason} must not auto-resume"
        );
    }
    assert!(!claude_session_end_forgets_resume_binding(Some("other")));
    assert!(!claude_session_end_forgets_resume_binding(None));
    assert!(!claude_session_end_forgets_resume_binding(Some(
        "future_reason"
    )));

    let surface = SurfaceId::new();
    assert!(matches!(
        claude_session_end_forget_request("codex", Some("prompt_input_exit"), Some(surface)),
        Some(Request::AgentSessionForget {
            agent,
            surface: got_surface,
        }) if agent == "codex" && got_surface == surface
    ));
    assert!(claude_session_end_forget_request("claude", Some("other"), Some(surface)).is_none());
    assert!(claude_session_end_forget_request("claude", Some("prompt_input_exit"), None).is_none());
}

#[test]
fn claude_notification_toasts_match_attention_and_informational_semantics() {
    use crate::cmd_hooks::build_claude_notification_toast;

    for (notification_type, expected_title) in [
        ("quota_auto_resume_fired", "Claude resumed"),
        ("quota_auto_resume_disabled", "Claude auto-resume stopped"),
        ("agent_completed", "Claude background agent finished"),
    ] {
        assert!(matches!(
            build_claude_notification_toast(
                "Claude",
                Some(notification_type),
                Some("details"),
                None,
                None,
            ),
            Some(Request::Notify {
                title,
                body,
                level: NotificationLevel::Info,
                ..
            }) if title == expected_title && body == "details"
        ));
    }

    assert!(matches!(
        build_claude_notification_toast(
            "Claude",
            Some("agent_needs_input"),
            Some("answer needed"),
            None,
            None,
        ),
        Some(Request::Notify {
            title,
            body,
            level: NotificationLevel::NeedsInput,
            ..
        }) if title == "Claude needs your input" && body == "answer needed"
    ));
}

#[test]
fn hook_agent_identity_prefers_native_route_over_inherited_wrapper_env() {
    use crate::cmd_hooks::select_hook_agent_name;

    assert_eq!(
        select_hook_agent_name("claude", Some("codex"), Some("claude")),
        "claude"
    );
    assert_eq!(
        select_hook_agent_name("claude", None, Some("codex")),
        "claude"
    );
    assert_eq!(
        select_hook_agent_name("OpenCode", Some("unknown"), None),
        "opencode"
    );
}

#[tokio::test]
async fn cline_child_hooks_never_reach_the_root_tab() {
    use crate::cmd_hooks::run_generic_agent_hook_event;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("flowmux.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    for payload in [
        r#"{"taskId":"child","parent_agent_id":"lead"}"#,
        r#"{"taskId":"child","sessionContext":{"rootSessionId":"root"}}"#,
    ] {
        for event in [
            AgentHookEvent::SessionStart(HookArgs {
                pane: None,
                surface: Some(SurfaceId::new()),
                args: vec![payload.into()],
            }),
            AgentHookEvent::Running(HookArgs {
                pane: None,
                surface: Some(SurfaceId::new()),
                args: vec![payload.into()],
            }),
            AgentHookEvent::TurnStart(HookArgs {
                pane: None,
                surface: Some(SurfaceId::new()),
                args: vec![payload.into()],
            }),
            AgentHookEvent::Interrupt(HookArgs {
                pane: None,
                surface: Some(SurfaceId::new()),
                args: vec![payload.into()],
            }),
            AgentHookEvent::SessionEnd(HookArgs {
                pane: None,
                surface: Some(SurfaceId::new()),
                args: vec![payload.into()],
            }),
            AgentHookEvent::Stop(HookArgs {
                pane: None,
                surface: Some(SurfaceId::new()),
                args: vec![payload.into()],
            }),
        ] {
            run_generic_agent_hook_event("Cline", &event, Some(socket.clone()))
                .await
                .unwrap();
        }
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cline_task_boundaries_register_before_start_and_cancel_without_turn_id() {
    use crate::cmd_hooks::run_generic_agent_hook_event;
    use flowmux_ipc::protocol::{AgentLifecycleEvent, Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    for event_type in [
        "agent_start",
        "agent_resume",
        "TaskStart",
        "TaskResume",
        "UserPromptSubmit",
        "agent_cancel",
        "SessionShutdown",
    ] {
        let surface = SurfaceId::new();
        // Repeated task boundaries must preserve request order and session identity.
        for _ in 0..2 {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("flowmux.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let payload =
                serde_json::json!({"type": event_type, "taskId": "next-session"}).to_string();
            let event = match event_type {
                "agent_cancel" => AgentHookEvent::Interrupt(HookArgs {
                    pane: None,
                    surface: Some(surface),
                    args: vec![payload],
                }),
                "SessionShutdown" => AgentHookEvent::SessionEnd(HookArgs {
                    pane: None,
                    surface: Some(surface),
                    args: vec![payload],
                }),
                _ => AgentHookEvent::TurnStart(HookArgs {
                    pane: None,
                    surface: Some(surface),
                    args: vec![payload],
                }),
            };
            let starts_session = matches!(
                event_type,
                "agent_start" | "agent_resume" | "TaskStart" | "TaskResume"
            );
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                let mut reader = tokio::io::BufReader::new(read);
                let mut requests = Vec::new();
                for _ in 0..if starts_session { 2 } else { 1 } {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let envelope: Envelope = serde_json::from_str(line.trim_end()).unwrap();
                    let Payload::Request(request) = envelope.payload else {
                        panic!("expected request")
                    };
                    requests.push(request);
                    let response = Envelope {
                        id: envelope.id,
                        payload: Payload::Response(Response::Ok),
                    };
                    write
                        .write_all(
                            format!("{}\n", serde_json::to_string(&response).unwrap()).as_bytes(),
                        )
                        .await
                        .unwrap();
                }
                requests
            });
            run_generic_agent_hook_event("Cline", &event, Some(socket))
                .await
                .unwrap();
            let requests = server.await.unwrap();
            if starts_session {
                assert!(matches!(&requests[0], Request::AgentActivityUpdate {
                    session_id: Some(session), custom_status: Some(status), ..
                } if session == "next-session" && status == "Ready"));
            }
            match requests.last().unwrap() {
                Request::AgentLifecycleUpdate {
                    session_id,
                    lifecycle,
                    ..
                } => {
                    assert_eq!(session_id, "next-session");
                    if event_type == "agent_cancel" {
                        assert!(matches!(
                            lifecycle,
                            AgentLifecycleEvent::TurnFinished {
                                outcome: flowmux_core::AgentTurnOutcome::Canceled,
                                ..
                            }
                        ));
                    } else {
                        assert!(matches!(lifecycle, AgentLifecycleEvent::TurnStarted { .. }));
                    }
                }
                Request::AgentActivityUpdate {
                    session_id: Some(session),
                    status: None,
                    ..
                } if event_type == "SessionShutdown" => assert_eq!(session, "next-session"),
                request => panic!("unexpected {request:?}"),
            }
        }
    }
}

#[tokio::test]
async fn codex_child_prompt_reactivates_the_observed_child_turn() {
    use crate::cmd_hooks::run_generic_agent_hook_event;
    use flowmux_ipc::protocol::{AgentLifecycleEvent, Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("flowmux.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let pane = PaneId::new();
    let surface = SurfaceId::new();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let envelope: Envelope = serde_json::from_str(line.trim_end()).unwrap();
        assert!(matches!(
            envelope.payload,
            Payload::Request(Request::AgentLifecycleUpdate {
                surface: got_surface,
                agent,
                session_id,
                lifecycle: AgentLifecycleEvent::CodexSubagentStarted {
                    agent_id,
                    turn_id,
                },
                ..
            }) if got_surface == surface
                && agent == "codex"
                && session_id == "session-1"
                && agent_id == "child-1"
                && turn_id == "child-turn-2"
        ));
        let response = Envelope {
            id: envelope.id,
            payload: Payload::Response(Response::Ok),
        };
        let mut encoded = serde_json::to_string(&response).unwrap();
        encoded.push('\n');
        write.write_all(encoded.as_bytes()).await.unwrap();
    });

    run_generic_agent_hook_event(
        "Codex",
        &AgentHookEvent::TurnStart(HookArgs {
            pane: Some(pane),
            surface: Some(surface),
            args: vec![
                r#"{"session_id":"session-1","agent_id":"child-1","turn_id":"child-turn-2"}"#
                    .into(),
            ],
        }),
        Some(socket),
    )
    .await
    .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn codex_child_tool_progress_keeps_child_identity() {
    use crate::cmd_hooks::run_generic_agent_hook_event;
    use flowmux_ipc::protocol::{AgentLifecycleEvent, Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("flowmux.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let pane = PaneId::new();
    let surface = SurfaceId::new();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let envelope: Envelope = serde_json::from_str(line.trim_end()).unwrap();
        assert!(matches!(
            envelope.payload,
            Payload::Request(Request::AgentLifecycleUpdate {
                surface: got_surface,
                agent,
                session_id,
                lifecycle: AgentLifecycleEvent::CodexChildProgressObserved {
                    agent_id,
                    turn_id,
                },
                ..
            }) if got_surface == surface
                && agent == "codex"
                && session_id == "session-1"
                && agent_id == "child-1"
                && turn_id == "child-turn-1"
        ));
        let response = Envelope {
            id: envelope.id,
            payload: Payload::Response(Response::Ok),
        };
        let mut encoded = serde_json::to_string(&response).unwrap();
        encoded.push('\n');
        write.write_all(encoded.as_bytes()).await.unwrap();
    });

    run_generic_agent_hook_event(
        "Codex",
        &AgentHookEvent::Running(HookArgs {
            pane: Some(pane),
            surface: Some(surface),
            args: vec![
                r#"{"session_id":"session-1","agent_id":"child-1","turn_id":"child-turn-1","tool_use_id":"call-1"}"#
                    .into(),
            ],
        }),
        Some(socket),
    )
    .await
    .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn codex_root_tool_progress_keeps_root_turn_identity() {
    use crate::cmd_hooks::run_generic_agent_hook_event;
    use flowmux_ipc::protocol::{AgentLifecycleEvent, Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("flowmux.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let pane = PaneId::new();
    let surface = SurfaceId::new();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let envelope: Envelope = serde_json::from_str(line.trim_end()).unwrap();
        assert!(matches!(
            envelope.payload,
            Payload::Request(Request::AgentLifecycleUpdate {
                surface: got_surface,
                agent,
                session_id,
                lifecycle: AgentLifecycleEvent::CodexRootProgressObserved {
                    turn_id,
                    status_text,
                },
                ..
            }) if got_surface == surface
                && agent == "codex"
                && session_id == "session-1"
                && turn_id == "root-turn-2"
                && status_text == "Working"
        ));
        let response = Envelope {
            id: envelope.id,
            payload: Payload::Response(Response::Ok),
        };
        let mut encoded = serde_json::to_string(&response).unwrap();
        encoded.push('\n');
        write.write_all(encoded.as_bytes()).await.unwrap();
    });

    run_generic_agent_hook_event(
        "Codex",
        &AgentHookEvent::Running(HookArgs {
            pane: Some(pane),
            surface: Some(surface),
            args: vec![r#"{"session_id":"session-1","turn_id":"root-turn-2"}"#.into()],
        }),
        Some(socket),
    )
    .await
    .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn gemini_running_hook_with_before_agent_event_starts_turn() {
    use crate::cmd_hooks::run_generic_agent_hook_event;
    use flowmux_ipc::protocol::{AgentLifecycleEvent, Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("flowmux.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let pane = PaneId::new();
    let surface = SurfaceId::new();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let envelope: Envelope = serde_json::from_str(line.trim_end()).unwrap();
        assert!(matches!(
            envelope.payload,
            Payload::Request(Request::AgentLifecycleUpdate {
                surface: got_surface,
                agent,
                session_id,
                lifecycle: AgentLifecycleEvent::TurnStarted {
                    turn_id: None,
                    status_text,
                },
                ..
            }) if got_surface == surface
                && agent == "gemini"
                && session_id == "session-gemini"
                && status_text == "Working"
        ));
        let response = Envelope {
            id: envelope.id,
            payload: Payload::Response(Response::Ok),
        };
        let mut encoded = serde_json::to_string(&response).unwrap();
        encoded.push('\n');
        write.write_all(encoded.as_bytes()).await.unwrap();
    });

    run_generic_agent_hook_event(
        "gemini",
        &AgentHookEvent::Running(HookArgs {
            pane: Some(pane),
            surface: Some(surface),
            args: vec![r#"{"session_id":"session-gemini","hook_event_name":"BeforeAgent"}"#.into()],
        }),
        Some(socket),
    )
    .await
    .unwrap();
    server.await.unwrap();
}

#[test]
fn codex_and_opencode_resume_return_only_forget_their_binding() {
    use crate::cmd_hooks::generic_resume_return_forget_request;

    for agent in ["codex", "opencode"] {
        let surface = SurfaceId::new();
        assert!(matches!(
            generic_resume_return_forget_request(
                agent,
                Some("flowmux_resume_returned"),
                Some(surface),
            ),
            Some(Request::AgentSessionForget {
                agent: got_agent,
                surface: got_surface,
            }) if got_agent == agent && got_surface == surface
        ));
        assert!(generic_resume_return_forget_request(agent, None, Some(surface)).is_none());
        assert!(
            generic_resume_return_forget_request(agent, Some("ordinary_stop"), Some(surface),)
                .is_none()
        );
    }
}

#[test]
fn notification_management_commands_map_to_ipc_requests() {
    let id = NotificationId::new();

    let list = build_request(Cmd::Notifications {
        op: NotificationOp::List { unread: true },
    })
    .unwrap();
    assert!(matches!(
        list,
        Request::NotificationsList { unread_only: true }
    ));

    let open = build_request(Cmd::Notifications {
        op: NotificationOp::Open { id },
    })
    .unwrap();
    assert!(matches!(open, Request::NotificationOpen { id: got } if got == id));

    let jump = build_request(Cmd::Notifications {
        op: NotificationOp::JumpToUnread,
    })
    .unwrap();
    assert!(matches!(jump, Request::NotificationJumpToUnread));

    let mark = build_request(Cmd::Notifications {
        op: NotificationOp::MarkRead { id },
    })
    .unwrap();
    assert!(matches!(mark, Request::NotificationMarkRead { id: got } if got == id));

    let clear = build_request(Cmd::Notifications {
        op: NotificationOp::Clear,
    })
    .unwrap();
    assert!(matches!(clear, Request::NotificationsClear));
}

#[test]
fn parses_tmux_compat_with_raw_tmux_argv() {
    // The shim forwards tmux argv verbatim — leading dashes included.
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "tmux-compat",
        "-L",
        "claude-swarm-123",
        "new-session",
        "-d",
        "-s",
        "claude-swarm",
        "-P",
        "-F",
        "#{pane_id}",
        "--",
        "cat",
    ])
    .unwrap();
    let Cmd::TmuxCompat { args } = cli.cmd else {
        panic!("expected TmuxCompat");
    };
    assert_eq!(args[0], "-L");
    assert_eq!(args[1], "claude-swarm-123");
    assert!(args.contains(&"new-session".to_string()));
    assert_eq!(args.last().map(String::as_str), Some("cat"));

    // The version probe parses too (answered without a daemon).
    let cli = Cli::try_parse_from(["flowmuxctl", "tmux-compat", "-V"]).unwrap();
    let Cmd::TmuxCompat { args } = cli.cmd else {
        panic!("expected TmuxCompat");
    };
    assert_eq!(args, vec!["-V".to_string()]);
}

#[test]
fn pointer_actions_preserve_coordinates_and_reject_nonfinite_values() {
    let pane = PaneId::new().to_string();
    let parse = |action: &str, x: &str, y: &str| {
        build_request(
            Cli::try_parse_from(["flowmuxctl", "browser", "pointer", &pane, action, x, y])
                .unwrap()
                .cmd,
        )
    };
    for action in ["click", "dblclick", "hover"] {
        let request = parse(action, "12.5", "0.25").unwrap();
        let wire = serde_json::to_value(request).unwrap();
        assert_eq!(wire["verb"], "browser_pointer");
        assert_eq!(wire["action"], action);
        assert_eq!(wire["x"], 12.5);
        assert_eq!(wire["y"], 0.25);
    }
    for value in ["NaN", "inf", "-1"] {
        assert!(parse("click", value, "0").is_err());
        assert!(parse("click", "0", value).is_err());
    }
}

#[test]
fn drag_preserves_endpoints_and_rejects_invalid_coordinates() {
    let pane = PaneId::new().to_string();
    let parse = |points: [&str; 4]| {
        build_request(
            Cli::try_parse_from(
                ["flowmuxctl", "browser", "drag", &pane]
                    .into_iter()
                    .chain(points),
            )
            .unwrap()
            .cmd,
        )
    };
    let wire = serde_json::to_value(parse(["10.5", "20", "90", "30.25"]).unwrap()).unwrap();
    assert_eq!(wire["verb"], "browser_drag");
    assert_eq!(wire["from"], serde_json::json!([10.5, 20.0]));
    assert_eq!(wire["to"], serde_json::json!([90.0, 30.25]));
    for value in ["NaN", "inf", "-1"] {
        for index in 0..4 {
            let mut points = ["0"; 4];
            points[index] = value;
            assert!(parse(points).is_err());
        }
    }
}

#[test]
fn recording_limits_duration_and_sampling_rate() {
    let pane = PaneId::new().to_string();
    for (option, value) in [
        ("--seconds", "0"),
        ("--seconds", "61"),
        ("--fps", "0"),
        ("--fps", "11"),
    ] {
        assert!(Cli::try_parse_from([
            "flowmuxctl",
            "browser",
            "record",
            &pane,
            "out.mp4",
            option,
            value
        ])
        .is_err());
    }
    let cli = Cli::try_parse_from(["flowmuxctl", "browser", "record", &pane, "out.mp4"]).unwrap();
    assert!(matches!(
        cli.cmd,
        Cmd::Browser {
            op: BrowserOp::Record {
                seconds: 5,
                fps: 5,
                ..
            },
            ..
        }
    ));
}

#[test]
fn browser_task_is_pinned_and_cannot_open_a_tab() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let task = uuid::Uuid::new_v4();
    let cli = Cli::try_parse_from([
        "flowmux",
        "browser",
        "--surface",
        &surface.to_string(),
        "--task",
        &task.to_string(),
        "control",
        &pane.to_string(),
        "handoff",
    ])
    .unwrap();
    let request = build_request(cli.cmd).unwrap();
    let Request::BrowserOnSurface {
        surface: actual,
        request,
    } = request
    else {
        panic!("not pinned")
    };
    assert_eq!(actual, surface);
    let Request::BrowserWithTask {
        task: actual,
        request,
    } = *request
    else {
        panic!("no owner")
    };
    assert_eq!(actual, task);
    assert!(matches!(*request, Request::BrowserControl { action, .. } if action == "handoff"));
    let cli = Cli::try_parse_from([
        "flowmux",
        "browser",
        "--task",
        &task.to_string(),
        "open",
        "https://example.com",
    ])
    .unwrap();
    assert!(build_request(cli.cmd).is_err());
}

#[test]
fn browser_receipt_validates_options_and_preserves_the_action() {
    let pane = PaneId::new().to_string();
    assert!(Cli::try_parse_from([
        "flowmux",
        "browser",
        "click",
        &pane,
        "e1",
        "--expect-text",
        "Done"
    ])
    .is_err());
    assert!(Cli::try_parse_from([
        "flowmux",
        "browser",
        "click",
        &pane,
        "e1",
        "--receipt",
        "--outcome-timeout-ms",
        "0"
    ])
    .is_err());
    let cli = Cli::try_parse_from([
        "flowmux",
        "browser",
        "click",
        &pane,
        "e1",
        "--receipt",
        "--expect-text",
        "Done",
    ])
    .unwrap();
    let Request::BrowserReceipt {
        request,
        condition,
        timeout_ms,
    } = build_request(cli.cmd).unwrap()
    else {
        panic!("missing receipt")
    };
    assert!(matches!(*request, Request::BrowserClick { target, .. } if target == "e1"));
    assert_eq!(condition, Some(BrowserWaitCondition::Text("Done".into())));
    assert_eq!(timeout_ms, 5000);
}

#[test]
fn semantic_filters_typed_outcomes_and_file_scope_reach_the_server() {
    let pane = PaneId::new().to_string();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "find",
        &pane,
        "--role",
        "button",
        "--name",
        "저장",
        "--exact",
        "--max-nodes",
        "10",
    ])
    .unwrap();
    assert!(
        matches!(build_request(cli.cmd).unwrap(), Request::BrowserInspect { options, .. } if options.name.as_deref() == Some("저장") && options.exact && options.max_nodes == Some(10))
    );
    let condition = r##"{"ElementState":{"selector":"#done","state":"visible"}}"##;
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "wait",
        &pane,
        "--condition",
        condition,
    ])
    .unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserWait {
            condition: BrowserWaitCondition::ElementState { .. },
            ..
        }
    ));
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "--receipt",
        "--expect",
        condition,
        "click",
        &pane,
        "e1-test",
    ])
    .unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserReceipt {
            condition: Some(BrowserWaitCondition::ElementState { .. }),
            ..
        }
    ));
    assert!(Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "file-chooser",
        &pane,
        "select",
        "id",
        "/tmp/a"
    ])
    .is_err());
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "file-chooser",
        &pane,
        "select",
        "id",
        "/tmp/a",
        "--root",
        "/tmp",
    ])
    .unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserFileChooser {
            action: flowmux_ipc::protocol::BrowserFileChooserAction::Select { root: Some(_), .. },
            ..
        }
    ));
}

#[test]
fn browser_task_form_and_ref_expectations_parse() {
    let pane = PaneId::new().to_string();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "task",
        &pane,
        "--name",
        "업무",
        "--step",
        "Upload",
        "--user-action",
        "Review",
    ])
    .unwrap();
    assert!(
        matches!(build_request(cli.cmd).unwrap(), Request::BrowserTask { details, .. } if details.name.as_deref() == Some("업무") && details.user_action.as_deref() == Some("Review"))
    );
    let fields = r#"[{"target":"e1-snapshot","action":{"fill":"한글"}}]"#;
    let cli = Cli::try_parse_from(["flowmuxctl", "browser", "form", &pane, fields]).unwrap();
    assert!(
        matches!(build_request(cli.cmd).unwrap(), Request::BrowserForm { fields, .. } if fields.len() == 1 && fields[0].target == "e1-snapshot")
    );
    let condition = r#"{"Element":{"target":"e1-snapshot","expect":{"Value":"한글"}}}"#;
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "wait",
        &pane,
        "--condition",
        condition,
    ])
    .unwrap();
    assert!(matches!(
        build_request(cli.cmd).unwrap(),
        Request::BrowserWait {
            condition: BrowserWaitCondition::Element { .. },
            ..
        }
    ));
}

#[test]
fn browser_run_steps_parse_as_normal_commands() {
    let pane = PaneId::new();
    let surface = SurfaceId::new();
    let task = uuid::Uuid::new_v4();
    let step = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        batch::parse_step(&args, Some(surface), Some(task), pane)
    };
    // Inputs carry a receipt inside the inherited task and surface wrappers.
    let Request::BrowserOnSurface {
        surface: got,
        request,
    } = step(&["click", "e1-x"]).unwrap().request()
    else {
        panic!("expected the surface wrapper")
    };
    assert_eq!(got, surface);
    let Request::BrowserWithTask {
        task: owner,
        request,
    } = *request
    else {
        panic!("expected the task wrapper")
    };
    assert_eq!(owner, task);
    assert!(matches!(
        *request,
        Request::BrowserReceipt {
            condition: None,
            ..
        }
    ));
    // Queries are sent as they are.
    let Request::BrowserOnSurface { request, .. } =
        step(&["read", "--max-chars", "4000"]).unwrap().request()
    else {
        panic!("expected the surface wrapper")
    };
    assert!(matches!(*request, Request::BrowserWithTask { request, .. }
        if matches!(*request, Request::BrowserRead { .. })));
    let other_surface = SurfaceId::new().to_string();
    let other_task = format!("--task={}", uuid::Uuid::new_v4());
    for invalid in [
        &["run", "[]"][..],
        &["open", "https://example.com/"],
        &["click", "e1-x", "--receipt"],
        &["fill", "e1-x", "text", "--surface", "x"],
        &["fill", "e1-x", "text", "--surface", &other_surface],
        &["fill", "e1-x", "text", &other_task],
        &["eval", "-"],
        &["eval-async", "-"],
        &["clik", "e1-x"],
        &[],
    ] {
        assert!(step(invalid).is_err(), "{invalid:?}");
    }
    // Text after `--` is data, and the added receipt stays an option.
    let Request::BrowserOnSurface { request, .. } =
        step(&["fill", "e1-x", "--", "--task"]).unwrap().request()
    else {
        panic!("expected the surface wrapper")
    };
    let Request::BrowserWithTask { request, .. } = *request else {
        panic!("expected the task wrapper")
    };
    let Request::BrowserReceipt { request, .. } = *request else {
        panic!("expected a receipt")
    };
    assert!(matches!(*request, Request::BrowserFill { value, .. } if value == "--task"));
}

/// Serve `replies` to one client in order, then close the connection.
async fn serve_replies(listener: tokio::net::UnixListener, replies: Vec<&'static str>) {
    use flowmux_ipc::protocol::{Envelope, Payload};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (stream, _) = listener.accept().await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut lines = tokio::io::BufReader::new(reader).lines();
    for reply in replies {
        let line = lines.next_line().await.unwrap().unwrap();
        let request: Envelope = serde_json::from_str(&line).unwrap();
        let envelope = Envelope {
            id: request.id,
            payload: Payload::Response(Response::BrowserResult {
                value: reply.into(),
            }),
        };
        let mut out = serde_json::to_vec(&envelope).unwrap();
        out.push(b'\n');
        writer.write_all(&out).await.unwrap();
    }
}

#[test]
fn browser_run_keeps_completed_rows_when_the_connection_is_lost() {
    const TAB: &str = r#"{"observation":{"document_generation":1},"pending_dialog":false}"#;
    let pane = PaneId::new();
    // (replies before the connection closes, expected statuses, expected stop)
    let cases = [
        // The step's own response never arrives: it may or may not have run.
        (
            vec![TAB, "Title"],
            ["ok", "unknown", "not_run"],
            serde_json::json!({"index": 1, "reason": "no_response"}),
        ),
        // The step answered, but the tab check after it could not be made.
        (
            vec![TAB, "Title", "2"],
            ["ok", "ok", "not_run"],
            serde_json::json!({"index": 1, "reason": "tab_unavailable"}),
        ),
    ];
    // Unoptimized command parsing needs the main thread's stack, as in the real CLI.
    let batch = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    for (replies, statuses, stop) in cases {
                        let dir = tempfile::tempdir().unwrap();
                        let socket = dir.path().join("flowmux.sock");
                        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
                        let server = tokio::spawn(serve_replies(listener, replies));
                        let client = Client::connect(&socket).await.unwrap();
                        let result = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            batch::run(
                                &client,
                                None,
                                None,
                                pane,
                                r#"[["title"],["eval","1+1"],["title"]]"#,
                            ),
                        )
                        .await
                        .expect("a lost connection must end the batch")
                        .unwrap();
                        server.await.unwrap();
                        let got: Vec<_> = result["steps"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|row| row["status"].as_str().unwrap().to_string())
                            .collect();
                        assert_eq!(got, statuses, "{result}");
                        assert_eq!(result["stopped"], stop, "{result}");
                        assert_eq!(result["steps"][0]["result"], "Title", "{result}");
                    }
                });
        })
        .unwrap();
    batch.join().unwrap();
}

#[test]
fn browser_page_reads_map_to_read_queries() {
    use flowmux_ipc::protocol::BrowserReadQuery as Query;
    let pane = PaneId::new();
    let id = pane.to_string();
    let parse = |args: &[&str]| {
        let mut argv = vec!["flowmuxctl", "browser"];
        argv.extend_from_slice(args);
        let Request::BrowserRead { pane: got, query } =
            build_request(Cli::try_parse_from(argv).unwrap().cmd).unwrap()
        else {
            panic!("expected a page read")
        };
        assert_eq!(got, pane);
        query
    };
    assert_eq!(
        parse(&["read", &id]),
        Query::Read {
            within: None,
            offset: 0,
            max_chars: 16_000,
            links: false
        }
    );
    assert_eq!(
        parse(&[
            "read",
            &id,
            "--within",
            "e1-x",
            "--offset",
            "40",
            "--max-chars",
            "500",
            "--links"
        ]),
        Query::Read {
            within: Some("e1-x".into()),
            offset: 40,
            max_chars: 500,
            links: true
        }
    );
    assert_eq!(
        parse(&["links", &id, "--match", "docs", "--max", "5"]),
        Query::Links {
            within: None,
            matching: Some("docs".into()),
            max: 5
        }
    );
    assert_eq!(
        parse(&["grep", &id, "-total", "-i", "--regex", "--context", "2"]),
        Query::Grep {
            within: None,
            pattern: "-total".into(),
            regex: true,
            ignore_case: true,
            context: 2,
            max: 20
        }
    );
    assert_eq!(
        parse(&["query", &id, "tr", "--attrs", "id,href"]),
        Query::Query {
            within: None,
            selector: "tr".into(),
            attrs: vec!["id".into(), "href".into()],
            max: 50
        }
    );
    assert_eq!(
        parse(&["options", &id, "e2-x"]),
        Query::Options {
            target: "e2-x".into()
        }
    );
    assert!(
        Cli::try_parse_from(["flowmuxctl", "browser", "read", &id, "--max-chars", "10"]).is_err()
    );
}

#[test]
fn dense_snapshot_is_opt_in_and_compatible_with_older_guis() {
    let pane = PaneId::new();
    let id = pane.to_string();
    let cli = Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "find",
        &id,
        "--dense",
        "--role",
        "button",
    ])
    .unwrap();
    let Request::BrowserInspect { options, .. } = build_request(cli.cmd).unwrap() else {
        panic!("expected inspection")
    };
    assert!(options.dense && options.role.as_deref() == Some("button"));
    for conflict in ["--compact", "--receipt"] {
        assert!(Cli::try_parse_from([
            "flowmuxctl",
            "browser",
            "snapshot",
            &id,
            "--dense",
            conflict
        ])
        .is_err());
    }
    // Requests without --dense keep their previous wire form.
    let plain = flowmux_ipc::protocol::BrowserInspectOptions {
        role: Some("button".into()),
        ..Default::default()
    };
    assert!(!serde_json::to_string(&plain).unwrap().contains("dense"));
}

#[test]
fn compact_snapshot_preserves_request_scope_and_rejects_receipts() {
    let pane = PaneId::new();
    for verb in ["snapshot", "find"] {
        let cli = Cli::try_parse_from([
            "flowmuxctl",
            "browser",
            verb,
            &pane.to_string(),
            "--compact",
            "--role",
            "button",
            "--max-chars",
            "6000",
        ])
        .unwrap();
        assert!(
            matches!(&cli.cmd, Cmd::Browser { op: BrowserOp::Snapshot { options, .. }, .. } if options.compact)
        );
        let Request::BrowserInspect { pane: got, options } = build_request(cli.cmd).unwrap() else {
            panic!("expected inspection")
        };
        assert_eq!(got, pane);
        assert_eq!(options.role.as_deref(), Some("button"));
        assert_eq!(options.max_chars, Some(6000));
    }
    assert!(Cli::try_parse_from([
        "flowmuxctl",
        "browser",
        "snapshot",
        &pane.to_string(),
        "--compact",
        "--receipt",
    ])
    .is_err());
}
