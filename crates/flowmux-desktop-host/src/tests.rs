// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn moving_the_last_tab_collapses_the_split_without_changing_the_tab() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let other = layout
        .add(Some(first.pane), Some(SplitDirection::Vertical))
        .unwrap();
    layout.move_tab(other.id, first.pane, 0).unwrap();
    assert!(layout.pane(other.pane).is_err());
    assert_eq!(layout.spaces[0].focus, first.pane);
    assert_eq!(
        layout.spaces[0].root.active_surface_id(first.pane),
        Some(other.id)
    );
    layout.close(other.id);
    layout.close(other.id);
    assert_eq!(
        layout.spaces[0].root.active_surface_id(first.pane),
        Some(first.id)
    );
}

#[test]
fn stale_drop_keeps_the_original_and_cross_workspace_move_updates_focus() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let second = layout.add(None, None).unwrap();
    assert!(layout.move_tab(first.id, PaneId::new(), 0).is_err());
    assert_eq!(layout.locate(first.id).unwrap(), (0, first.pane));
    layout.move_tab(first.id, second.pane, 1).unwrap();
    assert_eq!(layout.spaces.len(), 1);
    assert_eq!(layout.current, Some(second.workspace));
    assert_eq!(layout.locate(first.id).unwrap(), (0, second.pane));
    layout.close(second.id);
    layout.close(first.id);
    assert!(layout.current.is_none());
    assert!(layout.spaces.is_empty());
}

#[test]
fn ssh_moves_stay_in_workspace_and_parked_tabs_can_return() {
    let mut layout = Layout::default();
    let local = layout.add(None, None).unwrap();
    let remote = layout.add(None, None).unwrap();
    let second = layout.add(Some(remote.pane), None).unwrap();
    let connection = ssh::Connection::Alias("dev".into());
    layout.spaces[1].ssh = Some(connection.clone());
    layout.ssh.insert(remote.id, connection.clone());
    layout.ssh.insert(second.id, connection);
    assert!(layout.move_tab(local.id, remote.pane, 0).is_err());
    assert!(layout.move_tab(remote.id, local.pane, 0).is_err());
    assert!(layout
        .split_tab(remote.id, local.pane, SplitDirection::Vertical)
        .is_err());
    assert_eq!(layout.locate(local.id).unwrap(), (0, local.pane));
    layout.background(second.id).unwrap();
    assert_eq!(layout.spaces.len(), 3);
    layout.activate(second.id).unwrap();
    assert_eq!(layout.locate(second.id).unwrap(), (1, remote.pane));
    layout
        .split_tab(second.id, remote.pane, SplitDirection::Horizontal)
        .unwrap();
    assert_eq!(layout.spaces.len(), 2);
    assert_ne!(layout.locate(second.id).unwrap().1, remote.pane);
}

#[test]
fn legacy_workspace_names_follow_the_tab_until_explicitly_named() {
    let (mut host, _events) = test_host();
    let t = host.state.add(None, None).unwrap();
    let w = &mut host.state.spaces[0];
    w.name_locked = None;
    w.name = "Terminal".into();
    w.root.rename_surface(t.pane, t.id, "Build".into());
    w.refresh_name();
    assert_eq!(w.name, "Build");
    w.name_locked = None;
    w.name = "Project".into();
    w.refresh_name();
    assert_eq!(w.name, "Project");
    host.command(Command::Name {
        workspace: t.workspace,
        name: "Terminal".into(),
    })
    .unwrap();
    let mut saved: Layout =
        serde_json::from_slice(&serde_json::to_vec(&host.state).unwrap()).unwrap();
    saved.spaces[0].refresh_name();
    assert_eq!(saved.spaces[0].name, "Terminal");
}

#[test]
fn closing_a_workspace_selects_a_visible_one() {
    let mut layout = Layout::default();
    for _ in 0..4 {
        layout.add(None, None).unwrap();
    }
    layout.spaces[1].background = Some(layout.spaces[1].focus);
    let ids: Vec<_> = layout.spaces.iter().map(|s| s.id).collect();
    layout.current = Some(ids[2]);
    layout.remove_space(2);
    assert_eq!(layout.current, Some(ids[0]));
    layout.remove_space(0);
    assert_eq!(layout.current, Some(ids[3]));
    layout.remove_space(1);
    assert_eq!(layout.current, Some(ids[1]));
}

#[test]
fn split_drop_keeps_the_surface_and_refuses_a_stale_or_empty_target() {
    let mut layout = Layout::default();
    let a = layout.add(None, None).unwrap();
    layout
        .split_tab(a.id, a.pane, SplitDirection::Vertical)
        .unwrap();
    assert_eq!(layout.locate(a.id).unwrap(), (0, a.pane));
    let b = layout.add(Some(a.pane), None).unwrap();
    assert!(layout
        .split_tab(b.id, PaneId::new(), SplitDirection::Vertical)
        .is_err());
    assert_eq!(layout.locate(b.id).unwrap(), (0, a.pane));
    layout
        .split_tab(b.id, a.pane, SplitDirection::Horizontal)
        .unwrap();
    assert_ne!(layout.locate(b.id).unwrap().1, a.pane);
    assert_eq!(layout.spaces[0].root.active_surface_id(a.pane), Some(a.id));
    let c = layout.add(None, None).unwrap();
    layout
        .split_tab(c.id, a.pane, SplitDirection::Vertical)
        .unwrap();
    assert_eq!(layout.spaces.len(), 1);
    assert_eq!(layout.current, Some(a.workspace));
    assert_eq!(layout.spaces[0].focus, layout.locate(c.id).unwrap().1);
}

#[test]
fn extracting_a_tab_keeps_identity_and_collapses_only_the_empty_source() {
    let mut layout = Layout::default();
    let a = layout.add(None, None).unwrap();
    let b = layout.add(Some(a.pane), None).unwrap();
    assert!(layout.extract(b.id, a.workspace).is_err());
    let detached = WorkspaceId::new();
    layout.extract(b.id, detached).unwrap();
    assert_eq!(layout.current, Some(detached));
    assert_eq!(layout.spaces.len(), 2);
    assert_eq!(layout.locate(a.id).unwrap().1, a.pane);
    layout.move_tab(b.id, a.pane, 1).unwrap();
    assert_eq!(layout.spaces.len(), 1);
    assert_eq!(layout.current, Some(a.workspace));
    layout.close(b.id);
    layout.extract(a.id, detached).unwrap();
    assert_eq!(layout.spaces.len(), 1);
    assert_eq!(
        layout.spaces[0]
            .root
            .active_surface_id(layout.spaces[0].focus),
        Some(a.id)
    );
}
#[test]
fn chat_workspace_holds_only_the_chat_in_an_existing_folder() {
    let mut layout = Layout::default();
    let a = layout.add(None, None).unwrap();
    let dir = std::env::temp_dir();
    assert!(layout
        .chat_workspace(a.workspace, "codex".into(), dir.clone())
        .is_err());
    let chat = WorkspaceId::new();
    assert!(layout
        .chat_workspace(chat, "sh".into(), dir.clone())
        .is_err());
    assert!(layout
        .chat_workspace(chat, "codex".into(), dir.join("missing-flowmux-dir"))
        .is_err());
    assert_eq!(layout.spaces.len(), 1);
    layout
        .chat_workspace(chat, "claude".into(), dir.clone())
        .unwrap();
    assert_eq!(layout.current, Some(chat));
    let space = &layout.spaces[1];
    assert_eq!(space.cwd, dir);
    let mut tabs = vec![];
    space.root.for_each_leaf(|p| tabs.push(p));
    assert_eq!(tabs, [space.focus]);
    let Some(PaneContent::Tabs { surfaces, .. }) = space.root.find_leaf_content(space.focus) else {
        panic!("chat pane");
    };
    assert!(matches!(
        &surfaces[..],
        [t] if matches!(&t.kind, flowmux_core::SurfaceKind::Chat { agent, .. } if agent == "claude")
    ));
}
#[test]
fn cli_close_protects_last_pane_and_revalidates_the_exact_set_of_tabs() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    assert!(layout.cli_close(first.pane, None, None).is_err());
    assert!(layout.cli_close(first.pane, Some(first.id), None).is_err());
    let split = layout
        .add(Some(first.pane), Some(SplitDirection::Vertical))
        .unwrap();
    let added = layout.add(Some(split.pane), None).unwrap();
    assert!(layout.cli_close(first.pane, Some(split.id), None).is_err());
    assert!(layout
        .cli_close(split.pane, None, Some(&[split.id]))
        .is_err());
    assert!(layout.locate(added.id).is_ok());
    layout
        .cli_close(split.pane, Some(added.id), Some(&[added.id]))
        .unwrap();
    assert!(layout.locate(added.id).is_err());
    // Closing the focused pane returns to the one used before it.
    let third = layout
        .add(Some(split.pane), Some(SplitDirection::Horizontal))
        .unwrap();
    layout.activate(first.id).unwrap();
    layout.activate(split.id).unwrap();
    layout.activate(third.id).unwrap();
    layout.cli_close(third.pane, None, None).unwrap();
    assert_eq!(layout.spaces[0].focus, split.pane);
    layout.cli_close(split.pane, None, None).unwrap();
    assert!(layout.pane(split.pane).is_err());
    assert_eq!(layout.spaces[0].focus, first.pane);
    assert!(layout
        .cli_close(first.pane, None, Some(&[first.id]))
        .is_err());
    assert!(layout.locate(first.id).is_ok());
}

pub(crate) fn test_host() -> (Host, mpsc::Receiver<Event>) {
    let (events, rx) = mpsc::sync_channel(1024);
    let host = Host {
        #[cfg(unix)]
        ipc: None,
        shell: None,
        state: Layout::default(),
        sessions: HashMap::new(),
        out: Output(Arc::new(Mutex::new(daemon::Sink::default()))),
        events,
        detected: HashMap::new(),
        screens: HashMap::new(),
        remote: HashMap::new(),
        titles: HashMap::new(),
        bindings: HashMap::new(),
        forks: HashMap::new(),
        fork_writer: lineage::Writer::default(),
        team: Default::default(),
        ssh_queue: Vec::new(),
    };
    (host, rx)
}

#[cfg(unix)]
#[test]
fn new_tab_runs_a_requested_shell_and_never_replaces_a_remote_login() {
    use serde_json::json;
    let (mut host, _events) = test_host();
    let first = host.open(OpenSpec::default(), None, None).unwrap();
    let create =
        |shell: &str| json!({"verb":"surface_create","workspace":first.workspace,"shell":shell});
    assert!(host
        .cli_packet(0, &create("/missing/flowmux-shell"))
        .is_err());
    let made = host.cli_packet(0, &create("sh")).unwrap();
    assert_eq!(made["surface_created"]["pane"], json!(first.pane));
    assert_eq!(host.sessions.len(), 2);
    let connection = ssh::Connection::Alias("dev".into());
    host.state.spaces[0].ssh = Some(connection.clone());
    host.state.ssh.insert(first.id, connection);
    host.command(Command::SelectTab {
        pane: first.pane,
        id: first.id,
    })
    .unwrap();
    let refused = host.cli_packet(0, &create("sh")).unwrap_err();
    assert!(refused.to_string().contains("remote login shell"));
    assert_eq!(host.sessions.len(), 2);
}

#[cfg(unix)]
#[test]
fn osc_directory_accepts_the_local_hostname_but_never_a_foreign_host() {
    let (mut host, _events) = test_host();
    let root = tempfile::tempdir().unwrap();
    let child = root.path().join("# ? % 작업");
    std::fs::create_dir(&child).unwrap();
    let first = host
        .open(
            OpenSpec {
                cwd: Some(root.path().into()),
                shell: Some("/bin/sh".into()),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
    let hostname = std::process::Command::new("hostname").output().unwrap();
    assert!(hostname.status.success());
    let hostname = String::from_utf8(hostname.stdout)
        .unwrap()
        .trim()
        .to_owned();
    assert!(local_osc_host(&hostname));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // Until the shell announces its directory, prefer the process over stale tab data.
        host.state.directory(first.id, child.clone()).unwrap();
        assert_eq!(
            host.workspace_cwd(first.id),
            root.path().canonicalize().ok()
        );
    }
    for name in ["", "localhost", &hostname] {
        host.command(Command::Directory {
            id: first.id,
            cwd: child.clone(),
            remote_only: false,
            host: Some(name.into()),
        })
        .unwrap();
        assert_eq!(host.state.spaces[0].tab_cwd(first.pane), child);
        assert_eq!(host.workspace_cwd(first.id).as_ref(), Some(&child));
        host.state.directory(first.id, root.path().into()).unwrap();
    }
    for (name, remote_only) in [("remote.invalid", false), (&*hostname, true)] {
        host.command(Command::Directory {
            id: first.id,
            cwd: child.clone(),
            remote_only,
            host: Some(name.into()),
        })
        .unwrap();
        assert_eq!(host.state.spaces[0].tab_cwd(first.pane), root.path());
    }
    host.state
        .ssh
        .insert(first.id, ssh::Connection::Alias("remote.invalid".into()));
    assert_eq!(host.workspace_cwd(first.id), None);
    host.command(Command::Directory {
        id: first.id,
        cwd: child.clone(),
        remote_only: false,
        host: Some(hostname),
    })
    .unwrap();
    assert_eq!(host.state.spaces[0].tab_cwd(first.pane), root.path());
    assert!(
        matches!(&host.state.ssh[&first.id], ssh::Connection::Options { cwd: Some(cwd), .. } if cwd == child.to_str().unwrap())
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_new_tab_follows_the_shell_and_survives_a_deleted_folder() {
    let (mut host, _events) = test_host();
    host.shell = Some("/bin/sh".into());
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let gone = dir.join("gone");
    std::fs::create_dir(&gone).unwrap();
    let first = host
        .open(
            OpenSpec {
                cwd: Some(dir.clone()),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
    let new_tab = |host: &mut Host| {
        host.command(Command::New { pane: first.pane }).unwrap();
        host.state.spaces[0].tab_cwd(first.pane)
    };
    // The last scan saw another folder than the one the shell is in now.
    host.state.directory(first.id, gone.clone()).unwrap();
    assert_eq!(new_tab(&mut host), dir);
    // A shell that reported its folder is trusted, but the folder can be deleted.
    let id = host.state.spaces[0]
        .root
        .active_surface_id(first.pane)
        .unwrap();
    host.sessions.get_mut(&id).unwrap().announced_cwd = true;
    host.state.directory(id, gone.clone()).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    assert_eq!(new_tab(&mut host), dir);
    assert_eq!(host.sessions.len(), 3);
}

#[cfg(unix)]
#[test]
fn bash_prompt_encodes_url_delimiters_and_utf8_without_external_tools() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("# ? % %23 작업");
    std::fs::create_dir(&cwd).unwrap();
    let output = std::process::Command::new("/bin/bash")
        .args(["--noprofile", "--norc", "-c", unix::BASH_PROMPT])
        .env("PATH", "/missing-flowmux-test-path")
        .current_dir(&cwd)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let encoded = format!(
        "{}/%23%20%3F%20%25%20%2523%20%EC%9E%91%EC%97%85",
        root.path().canonicalize().unwrap().display()
    );
    assert_eq!(
        output.stdout,
        format!("\x1b]7;file://{encoded}\x07\x1b]133;A\x07").as_bytes()
    );
}

// Shell integrations report the DNS host name, which can exceed the 15-character
// NetBIOS COMPUTERNAME. Accept either for a local OSC 7 directory.
#[cfg(windows)]
#[test]
fn osc_host_accepts_netbios_and_dns_names() {
    let netbios = std::env::var("COMPUTERNAME").unwrap();
    assert!(local_osc_host(&netbios.to_lowercase()));
    let dns = std::process::Command::new("hostname").output().unwrap();
    assert!(dns.status.success());
    let dns = String::from_utf8_lossy(&dns.stdout).trim().to_owned();
    assert!(local_osc_host(&dns));
    assert!(local_osc_host(&(dns + ".")));
    assert!(!local_osc_host("foreign.invalid"));
}
