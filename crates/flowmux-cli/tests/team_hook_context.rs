// SPDX-License-Identifier: GPL-3.0-or-later
use flowmux_core::WorkspaceLocation;
use flowmux_ipc::protocol::{Envelope, Payload, Response, TreePane, TreeWorkspace};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    path::Path,
    process::{Command, Stdio},
    thread,
};

const PANE: &str = "4f2c5936-4a7f-44bb-a5d1-a578585ebcd4";

/// Answer pane and workspace lookups for a window whose only pane is `PANE`.
fn serve_window(socket: &Path, location: WorkspaceLocation) {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let location = location.clone();
            thread::spawn(move || {
                let mut writer = stream.try_clone().unwrap();
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let response = match request["verb"].as_str() {
                        Some("agent_surface_current") => Response::AgentSurface {
                            pane: PANE.parse().unwrap(),
                            surface: "22222222-2222-2222-2222-222222222222".parse().unwrap(),
                            session_id: None,
                        },
                        Some("workspace_tree") => Response::Tree {
                            workspaces: vec![TreeWorkspace {
                                id: "33333333-3333-3333-3333-333333333333".parse().unwrap(),
                                name: "work".into(),
                                root: None,
                                location: location.clone(),
                                panes: vec![TreePane {
                                    id: PANE.parse().unwrap(),
                                    tabs: vec![],
                                }],
                            }],
                        },
                        _ => Response::Ok,
                    };
                    let reply = Envelope {
                        id: request["id"].as_u64().unwrap(),
                        payload: Payload::Response(response),
                    };
                    let _ = writeln!(writer, "{}", serde_json::to_string(&reply).unwrap());
                }
            });
        }
    });
}

fn hook(home: &Path, socket: &str, agent: &str, event: &str, worker: bool, input: Value) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flowmuxctl"))
        .args(["hooks", agent, event])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(home)
        .env("HOME", home)
        .env("CODEX_HOME", home.join("codex-profile"))
        .env("CLAUDE_CONFIG_DIR", home.join("claude-profile"))
        .env("GEMINI_CLI_HOME", home.join("gemini-profile"))
        .env("FLOWMUX_RUNTIME_DIR", home.join("runtime"))
        .env("FLOWMUX_SOCKET_PATH", home.join(socket))
        .env("FLOWMUX_PANE_ID", PANE)
        .env("FLOWMUX_TEAM_WORKER", if worker { "1" } else { "" })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn native_prompt_hooks_mention_team_only_in_team_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root_dir = home.to_path_buf();
    serve_window(
        &home.join("team.sock"),
        WorkspaceLocation::Team {
            root_dir: root_dir.clone(),
        },
    );
    serve_window(
        &home.join("local.sock"),
        WorkspaceLocation::Local { root_dir },
    );
    for (agent, root, event, native_event) in [
        (
            "claude",
            "claude-profile/skills",
            "prompt-submit",
            "UserPromptSubmit",
        ),
        ("codex", ".agents/skills", "turn-start", "UserPromptSubmit"),
        (
            "gemini",
            "gemini-profile/.gemini/skills",
            "turn-start",
            "BeforeAgent",
        ),
        (
            "antigravity",
            ".gemini/config/skills",
            "turn-start",
            "PreInvocation",
        ),
    ] {
        let empty = if agent == "antigravity" { "{}\n" } else { "" };
        let team = |event, worker, input| hook(home, "team.sock", agent, event, worker, input);
        assert_eq!(team(event, false, json!({})), empty);
        let skill = home.join(root).join("flowmux-team");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        fs::write(skill.join("SKILL.md"), "installed skill").unwrap();
        fs::write(skill.join("scripts/team.py"), "# helper").unwrap();
        if agent == "antigravity" {
            assert_eq!(team("running", false, json!({})), empty);
        }
        for (event, native_event) in [(event, native_event), ("session-start", "SessionStart")] {
            // An ordinary or unverified workspace must not cost any context.
            for socket in ["local.sock", "missing.sock"] {
                assert_eq!(
                    hook(home, socket, agent, event, false, json!({})),
                    empty,
                    "{agent} {event} {socket}"
                );
            }
            let output: Value = serde_json::from_str(&team(event, false, json!({}))).unwrap();
            let context = if agent == "antigravity" {
                output["injectSteps"][0]["ephemeralMessage"]
                    .as_str()
                    .unwrap()
            } else {
                assert_eq!(output["hookSpecificOutput"]["hookEventName"], native_event);
                output["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap()
            };
            assert!(context.contains(&skill.join("SKILL.md").display().to_string()));
            assert!(context.contains("current agent by default"));
            assert!(context.contains("only when about to delegate"));
            assert_eq!(team(event, true, json!({})), empty);
            assert_eq!(team(event, false, json!({"agent_id":"child"})), empty);
            assert_eq!(
                team(event, false, json!({"parent_agent_id":"parent"})),
                empty
            );
        }
        fs::remove_file(skill.join("scripts/team.py")).unwrap();
        assert!(team(event, false, json!({})).contains("incomplete"));
        assert_eq!(
            hook(home, "local.sock", agent, event, false, json!({})),
            empty
        );
        fs::remove_file(skill.join("SKILL.md")).unwrap();
        assert_eq!(team(event, false, json!({})), empty);
    }
    let agy = |event| hook(home, "team.sock", "antigravity", event, false, json!({}));
    assert_eq!(agy("stop"), "{\"decision\":\"\"}\n");
    assert_eq!(agy("running"), "{}\n");
}
