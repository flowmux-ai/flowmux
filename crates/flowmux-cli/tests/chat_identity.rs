// SPDX-License-Identifier: GPL-3.0-or-later
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::Command;
use std::time::Duration;

/// Answers one chat lookup: with the chat's tab when `shows` names it, or an error.
fn window(socket: std::path::PathBuf, shows: Option<Value>) -> std::thread::JoinHandle<()> {
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let request: Value = serde_json::from_str(&line).unwrap();
        let mut response = json!({"id": request["id"], "kind": "response"});
        match shows {
            Some(value) => response["chat"] = json!({ "value": value }),
            None => {
                response["error"] = json!({"code": "not_found", "message": "No such chat"});
            }
        }
        let _ = writeln!(stream, "{response}");
    })
}

#[test]
fn desktop_chat_accepts_socket_aliases_but_rejects_another_window() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
    let socket = dir.path().join("origin");
    let surface = "44444444-4444-4444-8444-444444444444";
    let server = window(
        socket.clone(),
        Some(json!({
            "surface": surface,
            "pane": "33333333-3333-4333-8333-333333333333",
            "workspace": "55555555-5555-4555-8555-555555555555"
        })),
    );
    let identify = |path: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_flowmuxctl"))
            .env_clear()
            .env("HOME", dir.path())
            .env(
                "FLOWMUX_CHAT_INSTANCE",
                "22222222-2222-4222-8222-222222222222",
            )
            .env("FLOWMUX_SURFACE_ID", surface)
            .env("FLOWMUX_SOCKET_PATH", alias.join("origin"))
            .arg("--socket")
            .arg(path)
            .arg("identify")
            .output()
            .unwrap()
    };
    let other = dir.path().join("other");
    std::fs::write(&other, "").unwrap();
    let denied = identify(&other);
    assert!(String::from_utf8_lossy(&denied.stderr).contains("Chat belongs to another desktop"));
    let result = identify(&socket.canonicalize().unwrap());
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    server.join().unwrap();
}

/// A chat agent's `identify` finds the window that shows its chat, though the stable socket
/// may name another, later window.
#[test]
fn a_chat_finds_its_window_among_several() {
    let dir = tempfile::Builder::new()
        .prefix("fm-chat-id-")
        .tempdir_in("/tmp")
        .unwrap();
    let history = "22222222-2222-4222-8222-222222222222";
    let shown = json!({
        "pane": "33333333-3333-4333-8333-333333333333",
        "surface": "44444444-4444-4444-8444-444444444444",
        "workspace": "55555555-5555-4555-8555-555555555555",
        "socket": dir.path().join("flowmux-111.sock"),
    });
    let earlier = window(dir.path().join("flowmux-111.sock"), Some(shown.clone()));
    let later = window(dir.path().join("flowmux-222.sock"), None);
    let output = Command::new(env!("CARGO_BIN_EXE_flowmuxctl"))
        .args(["--json", "identify"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir.path())
        .env("FLOWMUX_RUNTIME_DIR", dir.path())
        .env("FLOWMUX_CHAT_ID", history)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let identity: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(identity["surface"], shown["surface"]);
    assert_eq!(identity["pane"], shown["pane"]);
    earlier.join().unwrap();
    later.join().unwrap();
}

/// Answers every request: a chat lookup with the chat's tab when `shows` names it, and any
/// other chat request with a value, counting those in `sent`.
fn serving_window(
    socket: std::path::PathBuf,
    shows: Option<Value>,
    sent: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            let mut response = json!({"id": request["id"], "kind": "response"});
            if line.contains(r#""op":"resolve""#) {
                match &shows {
                    Some(value) => response["chat"] = json!({ "value": value }),
                    None => {
                        response["error"] = json!({"code": "not_found", "message": "No such chat"});
                    }
                }
            } else {
                sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                response["chat"] = json!({ "value": {"status": "sent"} });
            }
            let _ = writeln!(stream, "{response}");
        }
    });
}

/// A chat agent's `chat send`, such as its answer to a chat that mentioned it, goes to the
/// window that shows its chat, though the stable socket may name another, later window.
#[test]
fn a_chat_agent_sends_through_the_window_showing_its_chat() {
    use std::sync::{atomic::AtomicUsize, Arc};
    let dir = tempfile::Builder::new()
        .prefix("fm-chat-send-")
        .tempdir_in("/tmp")
        .unwrap();
    let shown = json!({
        "pane": "33333333-3333-4333-8333-333333333333",
        "surface": "44444444-4444-4444-8444-444444444444",
        "workspace": "55555555-5555-4555-8555-555555555555",
        "socket": dir.path().join("flowmux-111.sock"),
    });
    let (earlier, later) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    serving_window(
        dir.path().join("flowmux-111.sock"),
        Some(shown),
        earlier.clone(),
    );
    serving_window(dir.path().join("flowmux-222.sock"), None, later.clone());
    let output = Command::new(env!("CARGO_BIN_EXE_flowmuxctl"))
        .args([
            "--json",
            "chat",
            "send",
            "--surface",
            "66666666-6666-4666-8666-666666666666",
            "Looks good",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir.path())
        .env("FLOWMUX_RUNTIME_DIR", dir.path())
        .env("FLOWMUX_CHAT_ID", "22222222-2222-4222-8222-222222222222")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(earlier.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(later.load(std::sync::atomic::Ordering::SeqCst), 0);
}
