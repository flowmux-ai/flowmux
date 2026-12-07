// SPDX-License-Identifier: GPL-3.0-or-later

//! The cline backend, for the cline-sr CLI, which has no ACP mode.
//!
//! Each turn runs `cline --json <prompt>`, which streams newline-delimited
//! JSON events and exits; a later turn resumes the session with `--id`. The
//! CLI asks about a tool by writing `<approval-dir>/<session>.request.<id>.json`
//! and waiting for a `<session>.decision.<id>.json` answer, which this backend
//! turns into the chat's permission prompts.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use super::{clip, emit, Catalog, Event, Input, Prompt, Question, StderrTail, TextKind, Work};

/// Tools that only read the workspace or end the task, which run without asking.
const AUTO_APPROVED: &[&str] = &[
    "read_file",
    "list_files",
    "list_code_definition_names",
    "search_files",
    "attempt_completion",
    "new_task",
    "fetch_instructions",
];

/// The tools that only read files, whose rows the chat marks as reads.
const READERS: &[&str] = &[
    "read_file",
    "list_files",
    "list_code_definition_names",
    "search_files",
];

/// The CLI's question tool, whose options become the chat's answers.
const ASK_TOOL: &str = "ask_followup_question";

/// Something a turn's reader or approval watcher hands the chat.
enum Feed {
    Event(Event),
    Prompt {
        event: Event,
        id: String,
        decision: PathBuf,
        labels: Vec<String>,
        question: bool,
    },
    Session(String),
    /// The turn ended with how it ended.
    Done(String, Option<String>),
}

/// A prompt waiting for the user's answer.
struct Pending {
    decision: PathBuf,
    labels: Vec<String>,
    /// A CLI question: every answer approves, and `reason` carries the answer.
    question: bool,
}

struct Chat {
    session: Option<String>,
    pending: HashMap<String, Pending>,
    approval_dir: Option<PathBuf>,
    kill: Option<mpsc::UnboundedSender<()>>,
    messages: Option<mpsc::Receiver<Feed>>,
    running: bool,
}

pub(super) async fn run(
    program: &Path,
    cwd: &Path,
    native_id: Option<&str>,
    environment: &[(String, String)],
    stderr: StderrTail,
    input: &async_channel::Receiver<Input>,
    events: &async_channel::Sender<Event>,
) -> Result<()> {
    let mut chat = Chat {
        session: native_id.map(str::to_owned).filter(|id| !id.is_empty()),
        pending: HashMap::new(),
        approval_dir: None,
        kill: None,
        messages: None,
        running: false,
    };
    emit(events, Event::Ready(Catalog::default())).await?;
    if let Some(id) = &chat.session {
        emit(events, Event::Session(id.clone())).await?;
    }
    loop {
        enum Step {
            Input(Input),
            Feed(Feed),
            Closed,
        }
        let step = if chat.running {
            tokio::select! {
                next = input.recv() => next.map(Step::Input).unwrap_or(Step::Closed),
                message = chat.messages.as_mut().context("No turn")?.recv() =>
                    message.map(Step::Feed).unwrap_or(Step::Closed),
            }
        } else {
            match input.recv().await {
                Ok(input) => Step::Input(input),
                Err(_) => Step::Closed,
            }
        };
        match step {
            Step::Closed | Step::Input(Input::End) => return Ok(()),
            Step::Input(Input::Send { message, .. }) if !chat.running => {
                if let Err(error) =
                    chat.start(program, cwd, environment, stderr.clone(), &message.text)
                {
                    emit(events, Event::Rejected(clip(&format!("{error:#}"), 2048))).await?;
                }
            }
            Step::Input(Input::Stop) if chat.running => chat.stop(events).await?,
            Step::Input(Input::Respond {
                id,
                selected,
                answers,
                automatic,
            }) => {
                chat.respond(events, &id, selected, answers, automatic)
                    .await?
            }
            Step::Input(_) => {}
            Step::Feed(Feed::Event(event)) => emit(events, event).await?,
            Step::Feed(Feed::Prompt {
                event,
                id,
                decision,
                labels,
                question,
            }) => {
                if chat.running
                    && chat
                        .pending
                        .insert(
                            id.clone(),
                            Pending {
                                decision,
                                labels,
                                question,
                            },
                        )
                        .is_none()
                {
                    emit(events, event).await?;
                }
            }
            Step::Feed(Feed::Session(id)) => {
                if chat.session.as_deref() != Some(&id) {
                    chat.session = Some(id.clone());
                    emit(events, Event::Session(id)).await?;
                }
            }
            Step::Feed(Feed::Done(status, detail)) => {
                chat.running = false;
                chat.pending.clear();
                chat.kill = None;
                chat.messages = None;
                chat.approval_dir = None;
                emit(events, Event::Finished { status, detail }).await?;
            }
        }
    }
}

/// Cline colors some errors even when its output is piped to a GUI.
struct PlainError(String);

impl alacritty_terminal::vte::Perform for PlainError {
    fn print(&mut self, c: char) {
        self.0.push(c);
    }
}

impl Chat {
    fn start(
        &mut self,
        program: &Path,
        cwd: &Path,
        environment: &[(String, String)],
        stderr: StderrTail,
        prompt: &str,
    ) -> Result<()> {
        if prompt.is_empty() {
            bail!("The message is empty.");
        }
        let dir = std::env::temp_dir().join(format!("flowmux-cline-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).context("Could not create the tool approval folder")?;
        let mut command = Command::new(program);
        command.arg("--json");
        if let Some(id) = &self.session {
            command.args(["--id", id]);
        }
        command.arg(prompt);
        let mut child = command
            .current_dir(cwd)
            .env_clear()
            .envs(environment.iter().map(|(key, value)| (key, value)))
            .env("FLOWMUX_CHAT_SESSION", "1")
            .env("CLINE_TOOL_APPROVAL_MODE", "desktop")
            .env("CLINE_TOOL_APPROVAL_DIR", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // The commands the CLI runs share its group, so stopping the turn ends them too.
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .context("Could not start cline")?;
        let stdout = BufReader::new(child.stdout.take().context("Missing cline stdout")?);
        let output = child.stderr.take().context("Missing cline stderr")?;
        stderr.lock().unwrap().clear();
        let log = stderr.clone();
        let mut stderr_reader = tokio::spawn(async move {
            let mut lines = BufReader::new(output).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line.trim_end();
                if line.is_empty() {
                    continue;
                }
                let mut tail = log.lock().unwrap();
                if tail.len() == 12 {
                    tail.pop_front();
                }
                tail.push_back(clip(line, 300));
            }
        });
        let (feed_tx, feed_rx) = mpsc::channel(256);
        let (kill_tx, mut kill_rx) = mpsc::unbounded_channel();
        tokio::spawn(watch_approvals(dir.clone(), feed_tx.clone()));
        let cleanup_dir = dir.clone();
        tokio::spawn(async move {
            let mut lines = stdout.lines();
            let mut parse = Parse::default();
            let mut killed = false;
            loop {
                tokio::select! {
                    _ = kill_rx.recv(), if !killed => {
                        killed = true;
                        if let Some(pid) = child.id() {
                            unsafe {
                                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
                            }
                            parse.aborted = true;
                        }
                    }
                    line = lines.next_line() => match line {
                        Ok(Some(line)) => {
                            for feed in parse.line(&line) {
                                if feed_tx.send(feed).await.is_err() {
                                    return;
                                }
                            }
                        }
                        _ => break,
                    }
                }
            }
            let _ = child.wait().await;
            let _ = std::fs::remove_dir_all(&cleanup_dir);
            // A CLI argument error has only stderr, with no JSON result.
            if tokio::time::timeout(Duration::from_millis(250), &mut stderr_reader)
                .await
                .is_err()
            {
                stderr_reader.abort();
            }
            let (status, mut detail) = parse.done();
            if !parse.aborted && parse.finish.is_none() {
                let mut plain = PlainError(String::new());
                for line in stderr.lock().unwrap().iter() {
                    alacritty_terminal::vte::Parser::new().advance(&mut plain, line.as_bytes());
                    plain.0.push('\n');
                }
                if !plain.0.trim().is_empty() {
                    detail = Some(clip(plain.0.trim(), 2048));
                }
            }
            let _ = feed_tx.send(Feed::Done(status, detail)).await;
        });
        self.approval_dir = Some(dir);
        self.kill = Some(kill_tx);
        self.messages = Some(feed_rx);
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, events: &async_channel::Sender<Event>) -> Result<()> {
        for (id, pending) in std::mem::take(&mut self.pending) {
            write_decision(&pending.decision, false, Some("Cancelled"));
            emit(
                events,
                Event::PromptResolved {
                    id,
                    label: "Cancelled".into(),
                    answers: Vec::new(),
                },
            )
            .await?;
        }
        if let Some(kill) = &self.kill {
            let _ = kill.send(());
        }
        Ok(())
    }

    async fn respond(
        &mut self,
        events: &async_channel::Sender<Event>,
        id: &str,
        selected: usize,
        answers: Vec<String>,
        automatic: bool,
    ) -> Result<()> {
        let Some(question) = self.pending.get(id).map(|pending| pending.question) else {
            return emit(events, super::not_waiting(id.into())).await;
        };
        // Only a question has an answer field; what the user typed or chose goes to the CLI.
        let answer = answers
            .into_iter()
            .next()
            .filter(|answer| question && !answer.trim().is_empty());
        if question && answer.is_none() {
            return emit(
                events,
                Event::Notice("Answer every question before sending.".into()),
            )
            .await;
        }
        let Some(pending) = self.pending.remove(id) else {
            return Ok(());
        };
        let label = pending.labels.get(selected).cloned().unwrap_or_default();
        write_decision(
            &pending.decision,
            question || selected == 0,
            answer.as_deref(),
        );
        emit(
            events,
            Event::PromptResolved {
                id: id.into(),
                label: super::resolved_label(&label, automatic),
                answers: answer.into_iter().collect(),
            },
        )
        .await
    }
}

/// Watches the approval folder of one turn, answering requests until it is gone.
async fn watch_approvals(dir: PathBuf, feed: mpsc::Sender<Feed>) {
    let mut seen: HashSet<String> = HashSet::new();
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The turn removes its folder when it ends.
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !name.contains(".request.") || !seen.insert(name.to_owned()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                seen.remove(name);
                continue;
            };
            let Ok(request) = serde_json::from_str::<Value>(&text) else {
                seen.remove(name);
                continue;
            };
            let decision = path.with_file_name(name.replacen(".request.", ".decision.", 1));
            let tool = request["toolName"].as_str().unwrap_or("tool").to_owned();
            if AUTO_APPROVED.contains(&tool.as_str()) {
                write_decision(&decision, true, None);
                continue;
            }
            let (event, labels, question) = if tool == ASK_TOOL {
                question_prompt(&request)
            } else {
                approval_prompt(&request)
            };
            if feed
                .send(Feed::Prompt {
                    event,
                    id: request_id(&request),
                    decision,
                    labels,
                    question,
                })
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

fn write_decision(path: &Path, approved: bool, reason: Option<&str>) {
    let mut decision = json!({ "approved": approved });
    if let Some(reason) = reason {
        decision["reason"] = json!(reason);
    }
    let _ = std::fs::write(path, format!("{decision}\n"));
}

fn request_id(request: &Value) -> String {
    request["requestId"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned()
}

fn approval_prompt(request: &Value) -> (Event, Vec<String>, bool) {
    let tool = request["toolName"].as_str().unwrap_or("tool");
    let detail = match serde_json::to_string_pretty(&request["input"]) {
        Ok(text) if text != "{}" => format!("{tool}\n\n{text}"),
        _ => tool.to_owned(),
    };
    (
        Event::Prompt(Prompt {
            id: request_id(request),
            title: "Allow this tool?".into(),
            detail: clip(&detail, 2048),
            choices: vec!["Allow".into(), "Deny".into()],
            questions: Vec::new(),
            markdown: false,
            allow_once: Some(0),
            allow_marked: true,
        }),
        vec!["Allow".into(), "Deny".into()],
        false,
    )
}

fn question_prompt(request: &Value) -> (Event, Vec<String>, bool) {
    let input = &request["input"];
    let question = input["question"]
        .as_str()
        .unwrap_or("The agent has a question.");
    let options: Vec<String> = input["options"]
        .as_array()
        .map(|options| {
            options
                .iter()
                .filter_map(|option| option["label"].as_str())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    // The options fill in an answer field, so an answer of the user's own can be typed too.
    let labels = vec!["Answer".to_owned()];
    (
        Event::Prompt(Prompt {
            id: request_id(request),
            title: "Question from Cline".into(),
            detail: String::new(),
            choices: labels.clone(),
            questions: vec![Question {
                id: String::new(),
                title: clip(question, 1024),
                options,
                secret: false,
                descriptions: Vec::new(),
                multiple: false,
            }],
            markdown: false,
            allow_once: None,
            allow_marked: true,
        }),
        labels,
        true,
    )
}

/// The state of one turn's NDJSON stream, until the process exits.
#[derive(Default)]
struct Parse {
    session: Option<String>,
    next_text: u64,
    last_kind: Option<&'static str>,
    tools: HashMap<String, Work>,
    finish: Option<Value>,
    aborted: bool,
}

impl Parse {
    fn line(&mut self, raw: &str) -> Vec<Feed> {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return Vec::new();
        };
        let mut feeds = Vec::new();
        if let Some(id) = value["sessionId"].as_str().filter(|id| !id.is_empty()) {
            if self.session.as_deref() != Some(id) {
                self.session = Some(id.to_owned());
                feeds.push(Feed::Session(id.to_owned()));
            }
        }
        match value["type"].as_str() {
            Some("agent_event") => feeds.extend(self.agent(&value["event"])),
            Some("run_result") => {
                self.finish = Some(value.clone());
                feeds.push(Feed::Event(Event::Spent {
                    input: value["usage"]["inputTokens"].as_u64().unwrap_or(0),
                    output: value["usage"]["outputTokens"].as_u64().unwrap_or(0),
                    cost: value["usage"]["totalCost"]
                        .as_f64()
                        .filter(|cost| *cost > 0.0),
                }));
            }
            Some("run_aborted") => self.aborted = true,
            Some("rag_error") => feeds.push(Feed::Event(Event::Notice(
                value["message"]
                    .as_str()
                    .unwrap_or("Workspace RAG is unavailable.")
                    .into(),
            ))),
            _ => {}
        }
        feeds
    }

    fn agent(&mut self, event: &Value) -> Vec<Feed> {
        match event["type"].as_str() {
            Some("content_start") => match event["contentType"].as_str() {
                Some("text") => {
                    let text = event["text"].as_str().unwrap_or("");
                    if text.is_empty() {
                        return Vec::new();
                    }
                    let id = self.text_id("answer");
                    vec![Feed::Event(Event::Text {
                        id,
                        kind: TextKind::Answer,
                        text: text.into(),
                        append: true,
                        parent: None,
                    })]
                }
                Some("reasoning") => {
                    let text = event["reasoning"].as_str().unwrap_or("");
                    if text.is_empty() {
                        return Vec::new();
                    }
                    let id = self.text_id("reasoning");
                    vec![Feed::Event(Event::Text {
                        id,
                        kind: TextKind::Reasoning,
                        text: text.into(),
                        append: true,
                        parent: None,
                    })]
                }
                Some("tool") => {
                    let id = event["toolCallId"].as_str().unwrap_or("tool").to_owned();
                    let tool = event["toolName"].as_str().unwrap_or("tool");
                    let work = Work {
                        id: id.clone(),
                        title: tool.into(),
                        detail: clip(&tool_detail(tool, &event["input"]), 512),
                        running: true,
                        failed: false,
                        read: READERS.contains(&tool),
                        changes: Vec::new(),
                        check: None,
                        parent: None,
                        agent: None,
                    };
                    self.tools.insert(id, work.clone());
                    vec![Feed::Event(Event::Work(work))]
                }
                _ => Vec::new(),
            },
            Some("content_end") if event["contentType"] == "tool" => {
                let id = event["toolCallId"].as_str().unwrap_or("tool");
                // The finished row keeps what the tool ran or read.
                let Some(mut work) = self.tools.remove(id) else {
                    return Vec::new();
                };
                work.running = false;
                vec![Feed::Event(Event::Work(work))]
            }
            Some("error") if event["recoverable"] == true => {
                let message = event["error"].as_str().unwrap_or("A request failed.");
                vec![Feed::Event(Event::Notice(format!(
                    "Recoverable: {message}"
                )))]
            }
            _ => Vec::new(),
        }
    }

    fn text_id(&mut self, kind: &'static str) -> String {
        if self.last_kind != Some(kind) {
            self.next_text += 1;
            self.last_kind = Some(kind);
        }
        format!("cline-{}-{kind}", self.next_text)
    }

    fn done(&self) -> (String, Option<String>) {
        if self.aborted {
            return ("Stopped".into(), None);
        }
        let reason = self
            .finish
            .as_ref()
            .and_then(|result| result["finishReason"].as_str())
            .unwrap_or("");
        match reason {
            "completed" => ("Completed".into(), None),
            other => {
                let detail = self
                    .finish
                    .as_ref()
                    .and_then(|result| result["text"].as_str())
                    .filter(|text| !text.is_empty())
                    .unwrap_or(if other.is_empty() {
                        "cline ended without a result."
                    } else {
                        other
                    });
                ("Failed".into(), Some(clip(detail, 2048)))
            }
        }
    }
}

fn tool_detail(tool: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().unwrap_or("").to_owned();
    match tool {
        "write_to_file" | "replace_in_file" | "apply_diff" | "insert_content" => field("path"),
        "execute_command" => field("command"),
        "search_files" => format!("{} in {}", field("regex"), field("path")),
        _ => serde_json::to_string_pretty(input).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer to a request Cline no longer waits on is reported, not dropped.
    #[tokio::test]
    async fn an_answer_to_a_request_no_longer_waiting_is_reported() {
        let mut chat = Chat {
            session: None,
            pending: HashMap::new(),
            approval_dir: None,
            kill: None,
            messages: None,
            running: true,
        };
        let (events, received) = async_channel::unbounded();
        chat.respond(&events, "gone", 0, Vec::new(), true)
            .await
            .unwrap();
        assert!(matches!(
            received.try_recv(),
            Ok(Event::RespondFailed { id, .. }) if id == "gone"
        ));
    }

    const SESSION: &str = "1796100943648_p1i5s";

    #[test]
    fn maps_a_one_shot_turn() {
        let mut parse = Parse::default();
        let feeds = parse.line(concat!(
            r#"{"ts":"2026-12-01T04:55:43.726Z","sessionId":"1796100943648_p1i5s","type":"hook_event","hookEventName":"agent_start"}"#,
        ));
        assert!(matches!(
            feeds.as_slice(),
            [Feed::Session(id)] if id == SESSION
        ));
        let feeds = parse.line(concat!(
            r#"{"ts":"2026-12-01T04:55:44.760Z","sessionId":"1796100943648_p1i5s","type":"agent_event","event":{"type":"content_start","contentType":"text","text":"pong","accumulated":"pong"}}"#,
        ));
        assert!(matches!(
            feeds.as_slice(),
            [Feed::Event(Event::Text { text, append: true, .. })] if text == "pong"
        ));
        let feeds = parse.line(concat!(
            r#"{"ts":"2026-12-01T04:55:44.760Z","sessionId":"1796100943648_p1i5s","type":"agent_event","event":{"type":"content_start","contentType":"reasoning","reasoning":"hmm"}}"#,
        ));
        assert!(matches!(
            feeds.as_slice(),
            [Feed::Event(Event::Text {
                kind: TextKind::Reasoning,
                ..
            })]
        ));
        let feeds = parse.line(concat!(
            r#"{"ts":"2026-12-01T04:55:44.768Z","sessionId":"1796100943648_p1i5s","type":"agent_event","event":{"type":"done","reason":"completed","text":"pong"}}"#,
        ));
        assert!(feeds.is_empty());
        let feeds = parse.line(concat!(
            r#"{"ts":"2026-12-01T04:55:44.792Z","sessionId":"1796100943648_p1i5s","type":"run_result","finishReason":"completed","iterations":1,"usage":{"inputTokens":16031,"outputTokens":2,"cacheReadTokens":0,"cacheWriteTokens":0,"totalCost":0},"durationMs":1045,"text":"pong","model":{"id":"GaussO3.7","provider":"sr-proxy"}}"#,
        ));
        assert!(matches!(
            feeds.as_slice(),
            [Feed::Event(Event::Spent {
                input: 16031,
                output: 2,
                cost: None
            })]
        ));
        assert_eq!(parse.done(), ("Completed".to_owned(), None));
    }

    #[test]
    fn an_aborted_run_stops() {
        let mut parse = Parse::default();
        parse.line(concat!(
            r#"{"ts":"2026-12-01T04:56:00.000Z","sessionId":"1796100943648_p1i5s","type":"run_abort_requested","reason":"sigint"}"#,
        ));
        parse.line(concat!(
            r#"{"ts":"2026-12-01T04:56:01.000Z","sessionId":"1796100943648_p1i5s","type":"run_aborted","reason":"local_abort","message":"aborted"}"#,
        ));
        assert_eq!(parse.done(), ("Stopped".to_owned(), None));
    }

    #[test]
    fn a_failed_run_reports_the_reason() {
        let mut parse = Parse::default();
        parse.line(concat!(
            r#"{"ts":"2026-12-01T04:56:00.000Z","sessionId":"1796100943648_p1i5s","type":"run_result","finishReason":"error","text":"rate limited"}"#,
        ));
        assert_eq!(
            parse.done(),
            ("Failed".to_owned(), Some("rate limited".to_owned()))
        );
    }

    #[test]
    fn a_finished_tool_keeps_what_it_ran() {
        let mut parse = Parse::default();
        parse.line(
            r#"{"sessionId":"s","type":"agent_event","event":{"type":"content_start","contentType":"tool","toolCallId":"t1","toolName":"read_file","input":{"path":"a.rs"}}}"#,
        );
        let feeds = parse.line(
            r#"{"sessionId":"s","type":"agent_event","event":{"type":"content_end","contentType":"tool","toolCallId":"t1"}}"#,
        );
        assert!(matches!(
            feeds.as_slice(),
            [Feed::Event(Event::Work(work))]
                if !work.running && work.read && work.detail.contains("a.rs")
        ));
    }

    #[test]
    fn a_question_takes_a_typed_answer() {
        let (event, labels, question) = question_prompt(&json!({
            "requestId": "q1",
            "input": {"question": "Which file?", "options": [{"label": "a.rs"}]}
        }));
        let Event::Prompt(prompt) = event else {
            panic!("not a prompt");
        };
        assert!(question && labels == ["Answer"]);
        assert_eq!(prompt.questions[0].title, "Which file?");
        assert_eq!(prompt.questions[0].options, ["a.rs"]);
    }
}
