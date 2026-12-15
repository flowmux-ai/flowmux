// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn extra_terminal_commands_keep_literals_and_reject_unsupported_capture_options() {
    let args = |s: &[&str]| s.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let TerminalCommand { keys, .. } = terminal_command(&args(&[
        "-L",
        "claude-swarm-test",
        "send-keys",
        "-t",
        "claude-swarm",
        "echo hello",
        "Enter",
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(keys.as_deref(), Some("echo hello\r"));
    let TerminalCommand { keys, .. } = terminal_command(&args(&[
        "send-keys",
        "-l",
        "-t",
        "claude-swarm",
        "Enter",
        "C-c",
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(keys.as_deref(), Some("EnterC-c"));
    for bad in [
        &["capture-pane", "-t", "claude-swarm"][..],
        &["capture-pane", "-p", "-t", "claude-swarm", "-S", "-100"],
        &["send-keys", "-t"],
    ] {
        assert!(terminal_command(&args(bad)).is_err());
    }
}

#[test]
fn swarm_closes_only_terminals_and_socket_targets_do_not_cross_workspaces() {
    let (mut host, _events) = crate::tests::test_host();
    let first = host.state.add(None, None).unwrap();
    host.state.spaces[0].name = "claude-swarm-one".into();
    let second = host.state.add(None, None).unwrap();
    host.state.spaces[1].name = "claude-swarm-two".into();
    let target = Target::Pane(first.pane.to_string());
    assert_eq!(
        host.tmux_pane(Some("claude-swarm-one"), &target).unwrap(),
        first.pane
    );
    assert!(host.tmux_pane(Some("claude-swarm-two"), &target).is_err());
    let browser = PaneSurface::browser("draft", "about:blank".into());
    host.state.spaces[0]
        .root
        .add_surface_to_leaf(first.pane, browser);
    assert!(terminal_only(&host.state.spaces[0], None).is_err());
    assert!(terminal_only(&host.state.spaces[1], None).is_ok());
    let reply =
        host.tmux_packet(&json!({"args":["-L", "claude-swarm-one", "kill-server"],"cwd":"/tmp"}));
    assert_eq!(reply["tmux_compat_result"]["code"], 1);
    assert_eq!(host.state.spaces.len(), 2);
    let reply = host.tmux_packet(
        &json!({"args":["-L", "claude-swarm-two", "kill-pane", "-t", second.pane],"cwd":"/tmp"}),
    );
    assert_eq!(reply["tmux_compat_result"]["code"], 0);
    assert_eq!(host.state.spaces.len(), 1);
    let mut envelope = reply;
    envelope["kind"] = json!("response");
    envelope["id"] = json!(1);
    serde_json::from_value::<flowmux_ipc::protocol::Envelope>(envelope).unwrap();
}
