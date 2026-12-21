// SPDX-License-Identifier: GPL-3.0-or-later
//! Loopback integration fixture launched in a throwaway terminal by native-ui.cjs.
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const PARENT: &str = "31fb54ca-ac7c-43eb-a449-1cf605d73528";
const CHILD: &str = "2a2b0266-c3c6-42c7-9c81-fb56b83d92df";
fn wait(file: &str) -> Result<()> {
    let extra = fs::read_to_string("soak")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0)
        .min(86400);
    for _ in 0..600 + 20 * extra {
        if Path::new(file).is_file() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("No signal for {file}")
}

fn main() -> Result<()> {
    let bin = std::env::current_exe()?;
    let root = std::env::current_dir()?;
    ensure!(
        root.join("fixture.ok").is_file()
            && root.canonicalize()? == bin.parent().unwrap().canonicalize()?,
        "Expected isolated test directory"
    );
    let agent = bin.file_stem().unwrap().to_str().unwrap();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["--screen-only"] {
        for (step, frame) in [
            ("idle", "› Ask Codex to do anything"),
            ("working", "• Checking files (2s • esc to interrupt)"),
            ("blocked", "Do you want to approve this command?"),
            ("resumed", "• Working (3s • esc to interrupt)"),
            (
                "done",
                "─ Worked for 6m 15s ─────\r\n› Ask Codex to do anything\r\ngpt-6-astra",
            ),
            (
                "repeat",
                "─ Worked for 6m 15s ─────\r\n› Ask Codex to do anything\r\ngpt-6-astra",
            ),
        ] {
            print!("\x1b[2J\x1b[H{frame}");
            std::io::stdout().flush()?;
            wait(step)?;
        }
        return Ok(());
    }
    let team = args.is_empty() && root.join("team.ok").is_file();
    let parent = team || args == ["--fixture"];
    let (parent_id, child_id, flag) = match agent {
        "codex" => (PARENT, CHILD, "resume"),
        "claude" => (PARENT, CHILD, "--resume"),
        "opencode" => ("ses_parent", "ses_child", "--session"),
        _ => anyhow::bail!("Unexpected fixture"),
    };
    let resumed = args == [flag, child_id];
    if !parent && !resumed {
        let expected = match agent {
            "codex" => vec!["fork", parent_id],
            "claude" => vec!["--resume", parent_id, "--fork-session"],
            _ => vec!["--session", parent_id, "--fork"],
        };
        ensure!(args == expected, "Invalid fork arguments");
    }
    let secondary = team && fs::read_to_string("team.ok")? != agent;
    let session = if parent && !secondary {
        parent_id
    } else {
        child_id
    };
    println!("\x1b[36m{agent} hook fixture\x1b[0m  {session}");
    if !parent {
        println!("\x1b[32m{agent} {}\x1b[0m", args.join(" "));
    }
    let cli = bin.with_file_name(format!("flowmuxctl{}", std::env::consts::EXE_SUFFIX));
    let emit = |event: &str, mut input: Value| -> Result<()> {
        input["session_id"] = json!(session);
        input["cwd"] = json!(root);
        let mut proc = Command::new(&cli)
            .args(["hooks", agent, event])
            .stderr(Stdio::piped())
            .stdin(Stdio::piped())
            .spawn()?;
        writeln!(proc.stdin.take().unwrap(), "{input}")?;
        let output = proc.wait_with_output()?;
        if !output.status.success() && team {
            fs::write(format!("{agent}.error"), &output.stderr)?;
        }
        ensure!(output.status.success(), "Provider hook failed: {event}");
        Ok(())
    };
    emit(
        "session-start",
        json!({"source":if parent{"startup"}else if resumed{"resume"}else{"fork"}}),
    )?;
    if team {
        emit("prompt-submit", json!({"turn_id":"warmup"}))?;
        emit("stop", json!({"turn_id":"warmup"}))?;
        for n in 1..=3 {
            let line = read_assignment()?;
            let file = if secondary {
                "parallel".into()
            } else {
                format!("received-{n}")
            };
            fs::write(file, &line)?;
            let turn = json!({"turn_id":format!("job-{n}")});
            emit("prompt-submit", turn.clone())?;
            if secondary {
                emit("stop", turn)?;
                wait("finish-parallel")?;
                return Ok(());
            }
            if n == 1 {
                wait("block")?;
                emit("permission-request", json!({"tool_name":"Write"}))?;
                ensure!(
                    read_assignment()?.trim().is_empty(),
                    "Expected a manual confirmation"
                );
                emit("post-tool-batch", json!({}))?;
            }
            if n == 3 {
                emit("session-end", json!({}))?;
                return Ok(());
            }
            emit("stop", turn)?;
        }
        return Ok(());
    }
    if resumed {
        let surface = std::env::var("FLOWMUX_SURFACE_ID")?;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open("resumed")?
            .write_all(format!("{surface} {}", args.join(" ")).as_bytes())?;
        wait("finish-resume")?;
        emit("session-end", json!({}))?;
        fs::write("resume-finished", "")?;
        return Ok(());
    }
    if parent {
        if agent == "codex" {
            emit("turn-start", json!({"turn_id":"root"}))?;
            if root.join("check-progress").exists() {
                println!("• Reviewing changes (3s • esc to interrupt)");
                wait("run-tool")?;
                emit("running", json!({"turn_id":"root","tool_name":"shell"}))?;
                wait("start-child")?;
            }
            emit(
                "subagent-start",
                json!({"agent_id":"worker","turn_id":"child"}),
            )?;
            emit(
                "stop",
                json!({"turn_id":"root","last_assistant_message":"Checked files"}),
            )?;
            fs::write("waiting", "")?;
            wait("settle")?;
            emit(
                "subagent-stop",
                json!({"agent_id":"worker","turn_id":"child"}),
            )?;
        } else if agent == "opencode" {
            emit("prompt-submit", json!({}))?;
            let question = json!({"tool_name":"AskUserQuestion","tool_use_id":"question"});
            emit("pre-tool-use", question.clone())?;
            fs::write("waiting", "")?;
            wait("settle")?;
            emit("post-tool-use", question)?;
            emit("stop", json!({}))?;
        } else {
            emit("prompt-submit", json!({}))?;
            emit("permission-request", json!({"tool_name":"Write"}))?;
            emit(
                "post-tool-use",
                json!({"tool_name":"Read","tool_use_id":"parallel"}),
            )?;
            fs::write("waiting", "")?;
            wait("settle")?;
            emit("post-tool-batch", json!({}))?;
            emit("stop", json!({"last_assistant_message":"Checked files"}))?;
        }
        fs::write("parent-ready", "")?;
        wait("end-parent")?;
        emit("session-end", json!({}))?;
        fs::write("ended", "")?;
    } else {
        fs::write("child-ready", args.join(" "))?;
    }
    wait("exit")
}

#[cfg(unix)]
fn read_assignment() -> Result<String> {
    let mut line = String::new();
    ensure!(std::io::stdin().read_line(&mut line)? > 0, "stdin closed");
    Ok(line)
}

// ConPTY's cooked input treats Escape as a line edit. Like a TUI, use
// raw input and render the draft before waiting for the submit key.
#[cfg(windows)]
fn read_assignment() -> Result<String> {
    use std::io::Read;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_INPUT, STD_INPUT_HANDLE,
    };
    // SAFETY: the fixture owns the input console of its disposable PTY.
    unsafe {
        ensure!(
            SetConsoleMode(
                GetStdHandle(STD_INPUT_HANDLE),
                ENABLE_VIRTUAL_TERMINAL_INPUT
            ) != 0,
            "Cannot set raw input"
        );
    }
    let mut line = Vec::new();
    for b in std::io::stdin().lock().bytes() {
        let b = b?;
        if matches!(b, b'\n' | b'\r') {
            break;
        }
        if b.is_ascii_graphic() || b == b' ' {
            line.push(b);
            std::io::stdout().write_all(&[b])?;
            std::io::stdout().flush()?;
        }
    }
    Ok(String::from_utf8(line)?)
}
