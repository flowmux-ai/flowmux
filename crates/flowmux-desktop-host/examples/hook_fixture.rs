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
    for _ in 0..600 {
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
    let parent = args == ["--fixture"];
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
    let session = if parent { parent_id } else { child_id };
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
            .stdin(Stdio::piped())
            .spawn()?;
        writeln!(proc.stdin.take().unwrap(), "{input}")?;
        ensure!(proc.wait()?.success(), "Provider hook failed: {event}");
        Ok(())
    };
    emit(
        "session-start",
        json!({"source":if parent{"startup"}else if resumed{"resume"}else{"fork"}}),
    )?;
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
            emit(
                "subagent-start",
                json!({"agent_id":"worker","turn_id":"child"}),
            )?;
            emit("stop", json!({"turn_id":"root"}))?;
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
            emit("stop", json!({}))?;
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
