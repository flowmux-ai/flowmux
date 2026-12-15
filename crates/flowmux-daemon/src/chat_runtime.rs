// SPDX-License-Identifier: GPL-3.0-or-later

mod acp;
mod claude;
mod cline;
mod codex;
mod commands;
mod images;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    Codex,
    Claude,
    OpenCode,
    Gemini,
    Cline,
    Antigravity,
}

/// The first supported flag in preference order, without opening an agent session.
pub async fn supported_cli_flag<'a>(
    program: &Path,
    environment: &[(String, String)],
    flags: &[&'a str],
) -> Option<&'a str> {
    let mut help = Command::new(program);
    help.arg("--help")
        .current_dir("/")
        .env_clear()
        .envs(environment.iter().map(|(key, value)| (key, value)))
        .env("NO_BROWSER", "true")
        .env("BROWSER", "/usr/bin/false")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), help.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    flags.iter().copied().find(|flag| {
        stdout
            .split_whitespace()
            .chain(stderr.split_whitespace())
            .any(|word| word.trim_end_matches(',') == *flag)
    })
}

impl Provider {
    pub const ALL: [Self; 6] = [
        Self::Codex,
        Self::Claude,
        Self::OpenCode,
        Self::Gemini,
        Self::Cline,
        Self::Antigravity,
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::OpenCode => "OpenCode",
            Self::Gemini => "Gemini",
            Self::Cline => "Cline",
            Self::Antigravity => "Antigravity",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["app-server"],
            Self::Claude => claude::ARGS,
            Self::OpenCode | Self::Antigravity => &["acp"],
            Self::Gemini => &["--acp"],
            // Cline has no ACP mode; it runs one `cline --json <prompt>` per turn.
            Self::Cline => &["--json"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub description: String,
}

impl Choice {
    fn new(id: &str, label: &str, description: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: description.into(),
        }
    }

    fn elevated(&self) -> bool {
        let id = self.id.to_ascii_lowercase().replace(['-', '_', ' '], "");
        let label = self.label.to_ascii_lowercase().replace(['-', '_', ' '], "");
        [id, label].into_iter().any(|value| {
            [
                "fullaccess",
                "bypasspermissions",
                "yolo",
                "approveall",
                "allowall",
                "unrestricted",
            ]
            .iter()
            .any(|needle| value.contains(needle))
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Menu {
    pub choices: Vec<Choice>,
    pub current: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    pub orchestrator: Box<OrchestratorCatalog>,
    pub models: Menu,
    pub access: Menu,
    pub efforts: Menu,
    pub model_efforts: HashMap<String, Menu>,
    /// Each model's speeds, such as Codex's service tiers; a model without any has none.
    #[serde(default)]
    pub model_speeds: HashMap<String, Menu>,
    pub plan: bool,
    #[serde(default)]
    pub images: bool,
    /// Slash commands and skills the agent accepts in its own syntax.
    #[serde(default)]
    pub commands: Vec<SlashCommand>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Arguments the command takes, such as `[instructions]`.
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub skill: bool,
    /// Codex invokes a skill with an input item naming this file.
    #[serde(default)]
    pub path: Option<String>,
}

const MAX_COMMANDS: usize = 400;

impl SlashCommand {
    fn new(name: &str, description: &str, hint: &str) -> Self {
        Self {
            name: name.into(),
            // Skill descriptions can run to paragraphs; the menu shows one line.
            description: description
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim()
                .chars()
                .take(240)
                .collect(),
            hint: hint.chars().take(80).collect(),
            skill: false,
            path: None,
        }
    }
}

impl Catalog {
    pub fn efforts_for(&self, model: Option<&str>) -> &Menu {
        model
            .and_then(|model| self.model_efforts.get(model))
            .unwrap_or(&self.efforts)
    }

    /// The speeds the model offers; empty when it offers none.
    pub fn speeds_for(&self, model: Option<&str>) -> Menu {
        model
            .and_then(|model| self.model_speeds.get(model))
            .cloned()
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorCatalog {
    pub planners: Menu,
    pub executors: Menu,
    pub efforts: HashMap<String, Menu>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Orchestrator {
    pub planner: String,
    pub executor: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator: Option<Box<Orchestrator>>,
    pub model: Option<String>,
    pub access: Option<String>,
    pub effort: Option<String>,
    /// The model's speed, such as Codex's service tier.
    #[serde(default)]
    pub speed: Option<String>,
    pub plan: bool,
    pub confirmed_access: bool,
}

pub use flowmux_state::chat_history::{
    resolved_label, Change, Prompt, Question, Subagent, TextKind, Work, PLAN_ID,
};
pub use images::{pasted_image_path, save_pasted_image, MAX_PASTED_BYTES, MAX_PASTED_IMAGES};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    Attached {
        records: Vec<flowmux_state::chat_history::Record>,
        /// Turns before `records`, left in the saved history, and what they read, wrote and cost.
        #[serde(default)]
        skipped: usize,
        #[serde(default)]
        skipped_completed: usize,
        #[serde(default)]
        skipped_spent: flowmux_state::chat_history::Spent,
        busy: bool,
        /// Seconds the running turn has taken.
        elapsed: Option<u64>,
        native_id: Option<String>,
        settings: Settings,
    },
    Detached,
    Ready(Catalog),
    Session(String),
    SettingsApplied(Settings),
    Text {
        id: String,
        kind: TextKind,
        text: String,
        append: bool,
        /// The subagent call whose agent said this; such text stays out of the answer.
        parent: Option<String>,
    },
    Work(Work),
    /// A running row's latest output, shown as it comes; its start and end are saved as Work.
    Output(Work),
    Prompt(Prompt),
    PromptResolved {
        id: String,
        label: String,
        answers: Vec<String>,
    },
    Finished {
        status: String,
        detail: Option<String>,
    },
    Rejected(String),
    /// The agent started a turn of its own, such as to report a background agent.
    Began {
        #[serde(flatten)]
        message: Message,
    },
    /// A queued message joined the running turn.
    Steered {
        #[serde(flatten)]
        message: Message,
    },
    SteerRejected(String),
    Notice(String),
    /// An answer to a request did not reach the agent; the chat's window reports it.
    RespondFailed {
        id: String,
        detail: String,
    },
    StopFailed(String),
    Offline(String),
    /// Tokens in the agent's context and the model's context window.
    Usage {
        used: u64,
        window: u64,
    },
    /// The account's usage limit: whether it is reached, how much of it is used, and when it
    /// resets, in Unix seconds.
    Limit {
        reached: bool,
        used_percent: Option<u8>,
        resets_at: Option<i64>,
    },
    /// Where the turn ending now ends, for a later rewind: Claude's last message of the turn,
    /// or Codex's turn.
    Checkpoint(String),
    /// Claude's ID of a message the user sent in the running turn; the first one marks where
    /// the turn's file changes begin.
    Started(String),
    /// The file changes since a message were rewound, or could not be.
    FilesRewound {
        error: Option<String>,
    },
    /// Tokens the turn ending now read, cached input included, and wrote.
    Spent {
        input: u64,
        output: u64,
        /// What the turn cost in US dollars, when the agent reports it.
        cost: Option<f64>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Input {
    End,
    Send {
        #[serde(flatten)]
        message: Message,
        settings: Settings,
    },
    Stop,
    /// Adds a message to the running turn when the provider supports it.
    Steer {
        #[serde(flatten)]
        message: Message,
    },
    Respond {
        id: String,
        selected: usize,
        answers: Vec<String>,
        /// Chosen by the experimental option that allows permission requests without asking.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        automatic: bool,
    },
    /// Rewinds the files Claude changed since one of the user's messages.
    RewindFiles {
        message: String,
    },
    /// Stops a background subagent, named by the tool call that started it.
    StopAgent {
        id: String,
    },
    /// Ends the chat now when no turn runs, or once the running turn ends, as its tab closes.
    /// The Agent Host acts on it; the agent never receives it.
    EndAfterTurn,
}

const MAX_FRAME: u64 = 8 * 1024 * 1024;

/// The agent's last stderr lines: why it exited, when it exits.
type StderrTail = std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>;
const MAX_DETAIL: usize = 32 * 1024;
/// A whole message, which replaces the pieces that streamed before it and so must keep as much.
const MAX_ANSWER: usize = 1024 * 1024;

/// ACP `session/new` and `session/load` cold-start language servers, MCP servers,
/// extensions, and network auth, so they need a longer deadline than fast metadata RPCs.
fn rpc_timeout(method: &str) -> Duration {
    match method {
        "session/new" | "session/load" => Duration::from_secs(60),
        _ => Duration::from_secs(20),
    }
}

#[derive(Default)]
struct LaunchOptions {
    orchestrator: Option<Box<Orchestrator>>,
    legacy_gemini_acp: bool,
    summaries: bool,
    skip_permissions: bool,
    probe: bool,
}

struct Wire {
    provider: Provider,
    child: Child,
    stdout: BufReader<ChildStdout>,
    stdin: Option<ChildStdin>,
    next_id: u64,
    read_buffer: Vec<u8>,
    /// ACP can report its commands while a request is pending; `rpc` keeps the latest list.
    commands: Option<Value>,
    /// Frames read while waiting for a reply, which the next reads hand on in order.
    deferred: std::collections::VecDeque<Value>,
}

impl Wire {
    #[cfg(test)]
    fn start(
        provider: Provider,
        program: &Path,
        cwd: &Path,
        native_id: Option<&str>,
        environment: &[(String, String)],
        stderr: StderrTail,
    ) -> Result<Self> {
        let fork = Fork::default();
        Self::launch(
            provider,
            program,
            cwd,
            native_id,
            &fork,
            LaunchOptions::default(),
            environment,
            stderr,
        )
    }

    /// Test wire to `/bin/cat`, started in `/` with no session and no environment.
    #[cfg(test)]
    fn start_cat(provider: Provider) -> Self {
        Self::start(
            provider,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap()
    }

    /// Starts the agent. A Claude fork copies its session into `native_id`; `options.summaries`
    /// asks Claude for summaries of its thinking, which it otherwise leaves out, and
    /// `options.skip_permissions` starts Antigravity ACP with `--dangerously-skip-permissions`.
    #[allow(clippy::too_many_arguments)]
    fn launch(
        provider: Provider,
        program: &Path,
        cwd: &Path,
        native_id: Option<&str>,
        fork: &Fork,
        options: LaunchOptions,
        environment: &[(String, String)],
        stderr: StderrTail,
    ) -> Result<Self> {
        let mut command = Command::new(program);
        if let Some(roles) = options.orchestrator {
            command
                .arg("--settings")
                .arg(json!({"orchestrator": roles}).to_string());
        }
        if options.legacy_gemini_acp {
            command.arg("--experimental-acp");
        } else {
            command.args(provider.args());
        }
        if options.summaries && provider == Provider::Claude {
            command.args(claude::THINKING);
        }
        if options.skip_permissions && provider == Provider::Antigravity {
            command.arg(acp::ANTIGRAVITY_SKIP_PERMISSIONS);
        }
        let session = |id: &str| {
            uuid::Uuid::parse_str(id)
                .map(|id| id.to_string())
                .context("Invalid Claude session ID")
        };
        if let Some(id) = native_id.filter(|_| provider == Provider::Claude) {
            match &fork.from {
                Some(from) => {
                    command.args([
                        "--resume",
                        &session(from)?,
                        "--fork-session",
                        "--session-id",
                        &session(id)?,
                    ]);
                    if let Some(at) = &fork.at {
                        command.args(["--resume-session-at", &session(at)?]);
                    }
                }
                None => {
                    command.args(["--resume", &session(id)?]);
                }
            }
        }
        command
            .current_dir(cwd)
            .env_clear()
            .envs(environment.iter().map(|(key, value)| (key, value)))
            .env("FLOWMUX_CHAT_SESSION", "1")
            // Claude keeps copies of the files it edits, so a rewind can restore them.
            .env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true")
            .env_remove("CLAUDECODE")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("CODEX_SESSION_ID")
            .env_remove("FLOWMUX_PANE_ID")
            .env_remove("FLOWMUX_SURFACE_ID")
            .env_remove("FLOWMUX_WORKSPACE_ID")
            .env_remove("FLOWMUX_TAB_ID")
            .env_remove("FLOWMUX_SOCKET_PATH")
            .env_remove("FLOWMUX_TEAM_JOB")
            .env_remove("FLOWMUX_AGENT_INSTANCE_ID")
            .env_remove("FLOWMUX_AGENT_HOST_EPOCH");
        if options.probe || provider == Provider::Gemini {
            // ponytail: headless ACP pipes cannot complete OAuth browser callbacks before rpc() times out.
            command.env("NO_BROWSER", "true");
        }
        if options.probe {
            command
                .env("BROWSER", "/usr/bin/false")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("Could not start {}", provider.name()))?;
        let stdout = BufReader::new(child.stdout.take().context("Missing agent stdout")?);
        let stdin = child.stdin.take().context("Missing agent stdin")?;
        if let Some(output) = child.stderr.take() {
            // Reading continuously also keeps a chatty agent from blocking on a full pipe.
            tokio::spawn(async move {
                let mut lines = BufReader::new(output).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let line = line.trim_end();
                    if line.is_empty() {
                        continue;
                    }
                    let mut tail = stderr.lock().unwrap();
                    if tail.len() == 12 {
                        tail.pop_front();
                    }
                    tail.push_back(clip(line, 300));
                }
            });
        }
        Ok(Self {
            provider,
            child,
            stdout,
            stdin: Some(stdin),
            next_id: 0,
            read_buffer: Vec::new(),
            commands: None,
            deferred: std::collections::VecDeque::new(),
        })
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    async fn read(&mut self) -> Result<Option<Value>> {
        if let Some(frame) = self.commands.take().or_else(|| self.deferred.pop_front()) {
            return Ok(Some(frame));
        }
        self.read_frame().await
    }

    /// The next frame from the agent, ahead of any deferred ones.
    async fn read_frame(&mut self) -> Result<Option<Value>> {
        loop {
            let remaining = MAX_FRAME + 1 - self.read_buffer.len() as u64;
            let len = (&mut self.stdout)
                .take(remaining)
                .read_until(b'\n', &mut self.read_buffer)
                .await?;
            if len == 0 && self.read_buffer.is_empty() {
                return Ok(None);
            }
            if self.read_buffer.len() as u64 > MAX_FRAME {
                bail!("The agent sent an oversized message.");
            }
            let value = serde_json::from_slice::<Value>(&self.read_buffer);
            if let Ok(value) = value {
                self.read_buffer.clear();
                if value.is_object() {
                    return Ok(Some(value));
                }
            } else {
                let text = String::from_utf8_lossy(&self.read_buffer);
                let login = text.contains("authorize the application")
                    || text.contains("authorization code")
                    || text.contains("How would you like to authenticate");
                self.read_buffer.clear();
                if login {
                    bail!(
                        "Sign in to {} in a terminal before starting a chat.",
                        self.provider.name()
                    );
                }
            }
        }
    }

    async fn write(&mut self, value: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&value)?;
        line.push(b'\n');
        let stdin = self.stdin.as_mut().context("Agent stdin is closed")?;
        tokio::time::timeout(Duration::from_secs(10), stdin.write_all(&line))
            .await
            .context("Writing to the agent timed out")??;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.id();
        self.write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        let session_id = params["sessionId"].as_str().map(str::to_owned);
        let id = self.request(method, params).await?;
        tokio::time::timeout(rpc_timeout(method), async {
            while let Some(frame) = self.read_frame().await? {
                if frame["id"].as_u64() == Some(id) && frame["method"].is_null() {
                    if matches!(method, "session/new" | "session/load")
                        && frame["error"]["code"] == -32000
                    {
                        bail!("{}", acp_auth_error(self.provider, &frame["error"]));
                    }
                    return response(&frame);
                }
                if frame["method"] == "session/update"
                    && frame["params"]["update"]["sessionUpdate"] == "available_commands_update"
                    && session_id
                        .as_deref()
                        .zip(frame["params"]["sessionId"].as_str())
                        .is_none_or(|(expected, actual)| expected == actual)
                {
                    self.commands = Some(frame);
                    continue;
                }
                if frame.get("method").is_some() && frame.get("id").is_some() {
                    self.unsupported(&frame["id"]).await?;
                }
            }
            bail!("The agent exited during {method}.")
        })
        .await
        .with_context(|| format!("The agent did not respond to {method}"))?
    }

    async fn unsupported(&mut self, id: &Value) -> Result<()> {
        self.write(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Request unavailable in Flowmux Chat"}})).await
    }

    fn kill_group(&mut self) {
        if let Some(pid) = self.child.id() {
            // Every chat starts its own process group, including CLI helpers.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }

    /// Closes stdin so the agent can flush and exit cleanly before a forced kill.
    async fn shutdown(&mut self) {
        self.stdin.take();
        if tokio::time::timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            self.kill_group();
            let _ = tokio::time::timeout(Duration::from_secs(1), self.child.wait()).await;
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.kill_group();
    }
}

enum Reply {
    Rpc(Vec<Value>),
    /// Codex's question IDs, each with whether its answer is a secret.
    CodexQuestions(Vec<(String, bool)>),
    Acp(Vec<String>),
    /// A tool's input, and the permission rules Claude suggests for allowing it from now on.
    Claude(Value, Option<Value>),
    /// An AskUserQuestion input and its questions' texts, which key the answers.
    ClaudeQuestions(Value, Vec<String>),
}

struct Pending {
    wire_id: Value,
    labels: Vec<String>,
    reply: Reply,
}

#[derive(Default)]
struct Turn {
    request: Option<u64>,
    interrupt_request: Option<u64>,
    remote_id: Option<String>,
    stop: bool,
    stop_deadline: Option<tokio::time::Instant>,
    pending: HashMap<String, Pending>,
    work: HashMap<String, Work>,
    settings: Settings,
    message_id: String,
    /// Index of the Claude content block streaming now.
    block_index: u64,
    acp_text: Option<(TextKind, u64)>,
    acp_next_text: u64,
    steer: Option<(u64, Message)>,
    /// A Codex `/compact` turn, which may end with `thread/compacted` alone.
    compact: bool,
    /// A Codex review can run in its own thread.
    review_thread: Option<String>,
    /// Tool images shown so far.
    images: usize,
    /// The agent began this turn itself, such as to report a background agent.
    own: bool,
    /// Codex's conversation totals (input, output) before this turn's first request.
    usage_from: Option<(u64, u64)>,
    /// Claude's latest message of the main conversation in this turn.
    checkpoint: Option<String>,
    /// Only a background agent's approvals; it ends once they are answered.
    approvals: bool,
    /// The row saying the agent retries a failed request, until its next reply.
    retry: Option<Work>,
    /// The row saying Claude compacts the conversation, until it is compacted.
    compaction: Option<Work>,
    /// A running Codex command's latest output, and when it was last shown.
    output: HashMap<String, (String, Option<tokio::time::Instant>)>,
    /// A Codex `/goal` command, which ends with Codex's answer about the goal.
    goal: bool,
}

/// A row in the turn's steps that reports what the agent itself is doing.
fn status_row(id: String, title: String, running: bool) -> Work {
    Work {
        id,
        title,
        running,
        ..Default::default()
    }
}

/// The turn's plan as one row; each step is its provider status and text.
fn plan_row<'a>(steps: impl Iterator<Item = (&'a str, &'a str)>) -> Work {
    let detail = steps
        .map(|(status, text)| {
            let mark = match status {
                "completed" => "✓",
                "in_progress" | "inProgress" => "→",
                _ => "○",
            };
            format!("{mark} {text}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    Work {
        id: PLAN_ID.into(),
        title: "Plan".into(),
        detail: clip(&detail, MAX_DETAIL),
        ..Default::default()
    }
}

/// Ends the retry row once the agent replies again.
async fn retried(turn: &mut Turn, events: &Sender<Event>) -> Result<()> {
    if let Some(mut row) = turn.retry.take() {
        row.running = false;
        row.title = row.title.replacen("Retrying", "Retried", 1);
        emit(events, Event::Work(row)).await?;
    }
    Ok(())
}

#[derive(Default)]
struct Session {
    key: String,
    catalog: Catalog,
    active: Option<Turn>,
    model_option: Option<String>,
    access_option: Option<String>,
    effort_option: Option<String>,
    /// Claude's reasoning effort, which applies to the whole session whatever the model.
    effort: Option<String>,
    /// A steer whose turn ended before Codex answered; the answer still decides its fate.
    late_steer: Option<(u64, Message)>,
    /// Codex's conversation token totals (input, output); unknown until it reports them.
    usage_total: Option<(u64, u64)>,
    /// What Claude's session has cost so far; each result reports the running total.
    cost_total: f64,
    /// Claude reports its context window only with a turn's result.
    context_used: u64,
    context_window: Option<u64>,
    /// Claude agent calls and the tool calls they ran, while the agents run.
    subagents: HashMap<String, Work>,
    /// Claude agents running in the background, by their Agent call.
    background: HashSet<String>,
    /// Claude's task IDs of running agents, by their Agent call, to stop one.
    agent_tasks: HashMap<String, String>,
    /// Claude's shells running in the background, by their Bash call.
    shells: HashMap<String, claude::Shell>,
    /// Codex subagent threads, each with the row of the call that started it.
    agent_threads: HashMap<String, String>,
    /// The running turn of each Codex subagent, by its row, to stop it: thread and turn IDs.
    agent_turns: HashMap<String, (String, String)>,
    /// Background agents that finished while no turn ran; Claude reports them next.
    notified: Vec<String>,
    /// A message went out with a finished agent unreported, so Claude may answer twice.
    expect_more: bool,
    /// A message waits in the input queue; the agent must not begin a turn of its own.
    input_pending: bool,
    /// The Codex thread's goal, while it has one.
    goal: Option<String>,
    /// Whether the running Antigravity ACP process was launched with `--dangerously-skip-permissions`.
    antigravity_full_access: bool,
    orchestrator: Option<Box<Orchestrator>>,
    /// Whether Flowmux added the Full Access choice because Antigravity ACP did not report one.
    synthetic_full_access: bool,
}

impl Session {
    fn new() -> Self {
        Self::default()
    }

    fn accepts_settings(&self, settings: &Settings) -> bool {
        let model = valid_choice(&self.catalog.models, settings.model.as_deref());
        let access = valid_choice(&self.catalog.access, settings.access.as_deref());
        let efforts = self.catalog.efforts_for(settings.model.as_deref());
        model
            && access
            && settings.orchestrator.as_ref().is_none_or(|roles| {
                self.catalog
                    .orchestrator
                    .accepts(settings.model.as_deref(), roles)
            })
            && valid_choice(efforts, settings.effort.as_deref())
            && valid_choice(
                &self.catalog.speeds_for(settings.model.as_deref()),
                settings.speed.as_deref(),
            )
            && (!settings.plan || self.catalog.plan)
            && (settings.confirmed_access
                || !settings.access.as_ref().is_some_and(|id| {
                    self.catalog.access.choices.iter().any(|choice| {
                        &choice.id == id
                            && choice.elevated()
                            && self.catalog.access.current.as_ref() != Some(id)
                    })
                }))
    }
}

fn valid_choice(menu: &Menu, id: Option<&str>) -> bool {
    id.is_none_or(|id| menu.choices.iter().any(|choice| choice.id == id))
}

pub fn starts_with_elevated_access(choice: &Choice) -> bool {
    choice.elevated()
}

/// Why a message sent as the agent began a turn of its own was not sent.
pub const OWN_TURN_REFUSAL: &str =
    "The agent began a turn of its own. Send the message again when it ends.";

/// A new chat that continues a copy of another conversation.
#[derive(Clone, Debug, Default)]
pub struct Fork {
    /// The conversation copied; none for a chat that is not a fork.
    pub from: Option<String>,
    /// Where the copy ends: Claude's message, or Codex's turn, through which it is kept.
    pub at: Option<String>,
}

pub fn start(
    runtime: &tokio::runtime::Handle,
    provider: Provider,
    program: PathBuf,
    cwd: PathBuf,
    environment: Vec<(String, String)>,
    native_id: Option<String>,
    fork: Fork,
) -> (Sender<Input>, Receiver<Event>, tokio::task::JoinHandle<()>) {
    connect(
        runtime,
        provider,
        program,
        cwd,
        environment,
        Some((native_id, fork)),
    )
}

/// Inspect settings without sending a prompt or creating a Codex thread.
/// ACP providers report their settings on a session, which closes with the receiver.
pub fn probe_catalog(
    runtime: &tokio::runtime::Handle,
    provider: Provider,
    program: PathBuf,
    cwd: PathBuf,
    environment: Vec<(String, String)>,
) -> Receiver<Event> {
    connect(runtime, provider, program, cwd, environment, None).1
}

fn connect(
    runtime: &tokio::runtime::Handle,
    provider: Provider,
    program: PathBuf,
    cwd: PathBuf,
    environment: Vec<(String, String)>,
    chat: Option<(Option<String>, Fork)>,
) -> (Sender<Input>, Receiver<Event>, tokio::task::JoinHandle<()>) {
    let (tx, input) = async_channel::bounded(16);
    let (output, rx) = async_channel::bounded(128);
    // A catalog connection has no caller sending commands. Its event receiver owns its lifetime.
    let preview_input = chat.is_none().then(|| tx.clone());
    let task = runtime.spawn(async move {
        let _preview_input = preview_input;
        let stderr = StderrTail::default();
        let result = tokio::select! {
            result = run(provider, &program, &cwd, chat.as_ref(), &environment, stderr.clone(), &input, &output) => result,
            () = output.closed() => Ok(()),
        };
        if let Err(error) = result {
            // Let the reader take the lines an exiting agent wrote last.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let mut detail = format!("{error:#}");
            let tail = Vec::from(stderr.lock().unwrap().clone());
            if !tail.is_empty() {
                detail.push_str("\n\nAgent output:\n");
                detail.push_str(&tail.join("\n"));
            }
            let _ = output.send(Event::Offline(clip(&detail, 4096))).await;
        }
    });
    (tx, rx, task)
}

#[allow(clippy::too_many_arguments)]
async fn run(
    provider: Provider,
    program: &Path,
    cwd: &Path,
    chat: Option<&(Option<String>, Fork)>,
    environment: &[(String, String)],
    stderr: StderrTail,
    input: &Receiver<Input>,
    events: &Sender<Event>,
) -> Result<()> {
    if !cwd.is_dir() {
        bail!("The working directory is unavailable.");
    }
    if cwd.to_str().is_none() {
        bail!("Chat requires a UTF-8 working directory.");
    }
    let default_fork = Fork::default();
    let (native_id, fork) = chat.map_or((None, &default_fork), |(id, fork)| (id.as_deref(), fork));
    let launch = |mut options: LaunchOptions| {
        options.probe = chat.is_none();
        Wire::launch(
            provider,
            program,
            cwd,
            native_id,
            fork,
            options,
            environment,
            stderr.clone(),
        )
    };
    // The cline-sr CLI has no ACP mode; it runs one one-shot process per turn.
    if provider == Provider::Cline {
        if supported_cli_flag(program, environment, &["--json"])
            .await
            .is_none()
        {
            bail!("Cline chat requires an installed CLI with the --json option.");
        }
        return cline::run(program, cwd, native_id, environment, stderr, input, events).await;
    }
    let legacy_gemini_acp = provider == Provider::Gemini
        && supported_cli_flag(program, environment, &["--acp", "--experimental-acp"]).await
            == Some("--experimental-acp");
    let mut wire = launch(LaunchOptions {
        legacy_gemini_acp,
        summaries: true,
        ..LaunchOptions::default()
    })?;
    let mut session = Session::new();
    match provider {
        Provider::Codex if chat.is_none() => {
            codex::read_catalog(&mut wire, &mut session, cwd).await?
        }
        Provider::Codex => codex::boot(&mut wire, &mut session, cwd, native_id, fork).await?,
        Provider::Claude => {
            if let Err(error) = claude::boot(&mut wire, &mut session).await {
                // Let the reader take what the exiting agent wrote.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let refused = stderr
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|line| line.contains(claude::THINKING[0]));
                if !refused {
                    return Err(error);
                }
                // Claude Code before thinking summaries refuses the option; start it without.
                stderr.lock().unwrap().clear();
                wire = launch(LaunchOptions::default())?;
                session = Session::new();
                claude::boot(&mut wire, &mut session).await?;
            }
            session.key = native_id.unwrap_or("").into();
        }
        _ => acp::boot(&mut wire, &mut session, provider, cwd, native_id).await?,
    }
    if chat.is_none() && provider == Provider::Antigravity {
        acp::antigravity_default(&mut session.catalog, environment).await;
    }
    // A fork's new conversation is recorded at once, so it is resumed, not forked again.
    if fork.from.is_some() && !session.key.is_empty() {
        emit(events, Event::Session(session.key.clone())).await?;
    }
    emit(events, Event::Ready(session.catalog.clone())).await?;
    if chat.is_none() {
        // Catalog probes only need the initial Ready event; shut down the agent
        // gracefully so it does not linger or overlap with a newly started chat.
        tokio::spawn(async move {
            wire.shutdown().await;
        });
        return Ok(());
    }
    if let Some(window) = session.context_window {
        let used = session.context_used;
        emit(events, Event::Usage { used, window }).await?;
    }
    let mut has_sent = false;
    let mut reported_id = String::new();
    // ponytail: each change of a shell's output is saved with its row; a longer interval
    // keeps a long build's history small.
    let mut shell_output = tokio::time::interval(Duration::from_secs(5));
    shell_output.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let stop_deadline = session.active.as_ref().and_then(|turn| turn.stop_deadline);
        tokio::select! {
            biased;
            () = async {
                match stop_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => bail!("The agent did not stop in time. Its chat connection was closed."),
            _ = shell_output.tick(), if !session.shells.is_empty() => {
                claude::shell_output(&mut session, events).await?;
            }
            next = input.recv() => {
                match next {
                    Err(_) | Ok(Input::End) => {
                        let _ = claude::end_shells(&mut session, events, "Ended with the chat.").await;
                        return Ok(());
                    }
                    Ok(Input::Send { message, settings }) if session.active.is_none() => {
                        if !session.accepts_settings(&settings) {
                            emit(events, Event::Rejected("The selected chat settings are unavailable. Review them and try again.".into())).await?;
                            continue;
                        }
                        let paths = match images::input_paths(&message.images, session.catalog.images) {
                            Ok(paths) => paths,
                            Err(error) => {
                                emit(events, Event::Rejected(error.to_string())).await?;
                                continue;
                            }
                        };
                        if provider == Provider::Antigravity {
                            let want_full_access = session.synthetic_full_access && settings.access.as_deref()
                                == Some(acp::ANTIGRAVITY_FULL_ACCESS_ID);
                            if want_full_access && !settings.confirmed_access {
                                emit(
                                    events,
                                    Event::Rejected(
                                        "Confirm the agent's current access mode or choose a less permissive mode."
                                            .into(),
                                    ),
                                )
                                .await?;
                                continue;
                            }
                            if want_full_access != session.antigravity_full_access
                                || settings.orchestrator != session.orchestrator
                            {
                                let resume_id = (has_sent || native_id.is_some())
                                    .then(|| session.key.clone())
                                    .filter(|id| !id.is_empty());
                                wire.shutdown().await;
                                stderr.lock().unwrap().clear();
                                let mut next_wire = launch(LaunchOptions {
                                    summaries: true,
                                    skip_permissions: want_full_access,
                                    orchestrator: settings.orchestrator.clone(),
                                    ..LaunchOptions::default()
                                })?;
                                let mut next_session = Session::new();
                                next_session.antigravity_full_access = want_full_access;
                                next_session.orchestrator = settings.orchestrator.clone();
                                acp::boot(
                                    &mut next_wire,
                                    &mut next_session,
                                    provider,
                                    cwd,
                                    resume_id.as_deref(),
                                )
                                .await?;
                                wire = next_wire;
                                session = next_session;
                                emit(events, Event::Ready(session.catalog.clone())).await?;
                            }
                        }
                        let result = match provider {
                            Provider::Codex => codex::send(&mut wire, &session, cwd, &message.text, &settings, &paths).await.map(Some),
                            Provider::Claude => claude::send(&mut wire, &mut session, &message.text, &settings, &paths).await.map(|()| None),
                            _ => acp::send(&mut wire, &mut session, provider, &message.text, &settings, &paths).await.map(Some),
                        };
                        match result {
                            Ok(request) => {
                                if provider != Provider::Codex {
                                    emit(events, Event::SettingsApplied(settings.clone())).await?;
                                }
                                session.active = Some(Turn {
                                    request,
                                    settings,
                                    compact: provider == Provider::Codex
                                        && paths.is_empty()
                                        && commands::codex(&message.text).is_some_and(|(run, _)| run == commands::Run::Compact),
                                    goal: provider == Provider::Codex
                                        && paths.is_empty()
                                        && commands::codex(&message.text).is_some_and(|(run, _)| run == commands::Run::Goal),
                                    ..Turn::default()
                                });
                                has_sent = true;
                            }
                            Err(error) => {
                                emit(events, Event::Rejected(clip(&format!("{error:#}"), 2048))).await?;
                            }
                        }
                    }
                    // ponytail: only a message sent in the instant the agent began its own turn
                    // gets here; the chat restores it for sending again.
                    Ok(Input::Send { .. }) if session.active.as_ref().is_some_and(|turn| turn.own) => {
                        emit(events, Event::Rejected(OWN_TURN_REFUSAL.into())).await?;
                    }
                    Ok(Input::Send { .. }) => {}
                    // No request runs in an approvals turn; declining its requests ends it.
                    Ok(Input::Stop) if session.active.as_ref().is_some_and(|turn| turn.approvals) => {
                        if let Some(turn) = session.active.as_mut() {
                            for id in turn.pending.keys().cloned().collect::<Vec<_>>() {
                                let choice = turn.pending.get(&id).map_or(0, |pending| declining(&pending.labels));
                                respond(&mut wire, turn, events, id, choice, Vec::new(), false).await?;
                            }
                        }
                        settle(&mut session, events, "Stopped", None).await?;
                    }
                    Ok(Input::Stop) => {
                        if let Some(turn) = session.active.as_mut().filter(|turn| !turn.stop) {
                            turn.stop = true;
                            turn.stop_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(12));
                            match provider {
                                Provider::Codex => codex::interrupt(&mut wire, &session.key, turn).await?,
                                Provider::Claude => claude::interrupt(&mut wire).await?,
                                _ => {
                                    wire.notify("session/cancel", json!({"sessionId":session.key})).await?;
                                    // ACP agents wait for every open permission request to be
                                    // answered `cancelled` before they end the turn.
                                    for (id, pending) in std::mem::take(&mut turn.pending) {
                                        wire.write(json!({"jsonrpc":"2.0","id":pending.wire_id,"result":{"outcome":{"outcome":"cancelled"}}})).await?;
                                        emit(events, Event::PromptResolved { id, label: "Cancelled".into(), answers: Vec::new() }).await?;
                                    }
                                }
                            }
                        }
                    }
                    Ok(Input::Steer { message }) if provider == Provider::Claude && session.active.as_ref().is_some_and(|turn| !turn.stop) => {
                        let result = match images::input_paths(&message.images, session.catalog.images) {
                            Ok(paths) => claude::steer(&mut wire, &session, &message.text, &paths).await.map_err(|error| format!("{error:#}")),
                            Err(error) => Err(error.to_string()),
                        };
                        emit(events, match result {
                            Ok(()) => Event::Steered { message },
                            Err(error) => Event::SteerRejected(error),
                        }).await?;
                    }
                    Ok(Input::Steer { message }) => {
                        let turn = session.active.as_mut().filter(|turn| {
                            !turn.stop
                                && turn.steer.is_none()
                                && match provider {
                                    Provider::Codex => turn.remote_id.is_some(),
                                    // Antigravity refuses a message while it waits for an answer.
                                    Provider::Antigravity => turn.request.is_some() && turn.pending.is_empty(),
                                    _ => false,
                                }
                        });
                        if let Some(turn) = turn {
                            match images::input_paths(&message.images, session.catalog.images) {
                                Ok(paths) if provider == Provider::Codex => codex::steer(&mut wire, &session.key, turn, message, &paths).await?,
                                Ok(paths) => {
                                    if let Err(error) = acp::steer(&mut wire, &session.key, turn, message, &paths).await {
                                        emit(events, Event::SteerRejected(format!("{error:#}"))).await?;
                                    }
                                }
                                Err(error) => emit(events, Event::SteerRejected(error.to_string())).await?,
                            }
                        } else {
                            emit(events, Event::SteerRejected("The running turn cannot take another message now.".into())).await?;
                        }
                    }
                    Ok(Input::RewindFiles { message }) => {
                        let error = if provider != Provider::Claude {
                            Some("Only Claude can rewind its file changes.".to_owned())
                        } else if session.active.is_some() {
                            Some("Wait for the turn to end before rewinding files.".to_owned())
                        } else {
                            claude::rewind_files(&mut wire, &message).await.err().map(|error| format!("{error:#}"))
                        };
                        emit(events, Event::FilesRewound { error }).await?;
                    }
                    Ok(Input::EndAfterTurn) => {}
                    Ok(Input::StopAgent { id }) => {
                        let stopped = match provider {
                            Provider::Claude => claude::stop_agent(&mut wire, &session, &id).await?,
                            Provider::Codex => codex::stop_agent(&mut wire, &session, &id).await?,
                            _ => false,
                        };
                        if !stopped {
                            emit(events, Event::Notice("This agent has already ended.".into())).await?;
                        }
                    }
                    Ok(Input::Respond { id, selected, answers, automatic }) => {
                        match session.active.as_mut() {
                            Some(turn) if !turn.stop => {
                                respond(&mut wire, turn, events, id, selected, answers, automatic).await?;
                                if turn.approvals && turn.pending.is_empty() {
                                    settle(&mut session, events, "Completed", None).await?;
                                }
                            }
                            // A stopping turn declines or cancels its own requests.
                            Some(_) => {}
                            None => emit(events, not_waiting(id)).await?,
                        }
                    }
                }
            }
            frame = wire.read() => {
                let Some(frame) = frame? else {
                    let _ = claude::end_shells(&mut session, events, "Ended with the agent session.").await;
                    bail!("The agent session ended.");
                };
                session.input_pending = !input.is_empty();
                match provider {
                    Provider::Codex => codex::frame(&mut wire, &mut session, events, &frame).await?,
                    Provider::Claude => claude::frame(&mut wire, &mut session, events, &frame).await?,
                    _ => acp::frame(&mut wire, &mut session, provider, events, &frame).await?,
                }
            }
        }
        // Codex can answer /goal locally before a turn exists that it can resume or fork.
        let resumable = if provider == Provider::Codex {
            session
                .active
                .as_ref()
                .is_some_and(|turn| turn.remote_id.is_some())
        } else {
            has_sent
        };
        if resumable && !session.key.is_empty() && session.key != reported_id {
            reported_id.clone_from(&session.key);
            emit(events, Event::Session(reported_id.clone())).await?;
        }
    }
}

/// An answer the agent will not take, because its request no longer waits or has no such
/// choice. The chat's window learns of it, so the request does not show as answered while it
/// still waits, nor wait for an answer that never comes.
pub(super) fn not_waiting(id: String) -> Event {
    Event::RespondFailed {
        id,
        detail: "The agent is no longer waiting for that answer.".into(),
    }
}

/// The choice that declines a request: Deny, or Skip for questions. A request offering
/// neither, such as one with only Allow, gets its last choice, never its first.
fn declining(labels: &[String]) -> usize {
    labels
        .iter()
        .position(|label| label == "Deny" || label == SKIP)
        .unwrap_or(labels.len().saturating_sub(1))
}

async fn respond(
    wire: &mut Wire,
    turn: &mut Turn,
    events: &Sender<Event>,
    id: String,
    selected: usize,
    answers: Vec<String>,
    automatic: bool,
) -> Result<()> {
    let Some((pending, label)) = turn
        .pending
        .get(&id)
        .and_then(|pending| Some((pending, pending.labels.get(selected)?)))
    else {
        return emit(events, not_waiting(id)).await;
    };
    let shown = resolved_label(label, automatic);
    // Skipping Claude's questions declines them; Claude goes on without the answers.
    if label == SKIP {
        if let Reply::ClaudeQuestions(..) = &pending.reply {
            let response = json!({"behavior":"deny","message":"The user skipped the questions."});
            wire.write(json!({"type":"control_response","response":{"subtype":"success","request_id":pending.wire_id,"response":response}})).await?;
            let label = label.clone();
            turn.pending.remove(&id);
            return emit(
                events,
                Event::PromptResolved {
                    id,
                    label,
                    answers: Vec::new(),
                },
            )
            .await;
        }
    }
    let keys = match &pending.reply {
        Reply::CodexQuestions(keys) => Some(keys.len()),
        Reply::ClaudeQuestions(_, keys) => Some(keys.len()),
        _ => None,
    };
    if keys.is_some_and(|keys| {
        keys != answers.len() || answers.iter().any(|value| value.trim().is_empty())
    }) {
        emit(
            events,
            Event::Notice("Answer every question before sending.".into()),
        )
        .await?;
        return Ok(());
    }
    let result = match &pending.reply {
        Reply::Rpc(choices) => choices[selected].clone(),
        Reply::Acp(ids) => json!({"outcome":{"outcome":"selected","optionId":ids[selected]}}),
        Reply::CodexQuestions(ids) => {
            let reply: serde_json::Map<_, _> = ids
                .iter()
                .map(|(id, _)| id.clone())
                .zip(answers.iter().map(|answer| json!({"answers":[answer]})))
                .collect();
            json!({"answers":reply})
        }
        Reply::Claude(..) | Reply::ClaudeQuestions(..) => {
            let response = match &pending.reply {
                // AskUserQuestion takes its answers, keyed by question text, as its input.
                Reply::ClaudeQuestions(input, keys) => {
                    let mut input = input.clone();
                    input["answers"] = keys.iter().cloned().zip(answers.iter().cloned()).collect();
                    json!({"behavior":"allow","updatedInput":input})
                }
                Reply::Claude(input, Some(rules)) if label == ALWAYS_ALLOW => {
                    json!({"behavior":"allow","updatedInput":input,"updatedPermissions":rules})
                }
                Reply::Claude(input, _) if selected == 0 => {
                    json!({"behavior":"allow","updatedInput":input})
                }
                _ => json!({"behavior":"deny","message":"The user declined the request."}),
            };
            wire.write(json!({"type":"control_response","response":{"subtype":"success","request_id":pending.wire_id,"response":response}})).await?;
            turn.pending.remove(&id);
            return emit(
                events,
                Event::PromptResolved {
                    id,
                    label: shown,
                    answers,
                },
            )
            .await;
        }
    };
    wire.write(json!({"jsonrpc":"2.0","id":pending.wire_id,"result":result}))
        .await?;
    // A secret answer goes to the agent only; the chat shows and saves it hidden.
    let answers = match &pending.reply {
        Reply::CodexQuestions(ids) => answers
            .into_iter()
            .zip(ids)
            .map(|(answer, (_, secret))| {
                if *secret {
                    "••••••".into()
                } else {
                    answer
                }
            })
            .collect(),
        _ => answers,
    };
    turn.pending.remove(&id);
    emit(
        events,
        Event::PromptResolved {
            id,
            label: shown,
            answers,
        },
    )
    .await
}

/// Allows a Claude request together with the rules Claude suggested for it.
const ALWAYS_ALLOW: &str = "Always allow";
/// Declines Claude's questions without answering them.
const SKIP: &str = "Skip";

async fn emit(events: &Sender<Event>, event: Event) -> Result<()> {
    events.send(event).await.map_err(|_| anyhow!("Chat closed"))
}

fn acp_auth_error(provider: Provider, error: &Value) -> String {
    let message = error["message"].as_str().unwrap_or("").trim();
    let generic = message.is_empty()
        || matches!(
            message.to_ascii_lowercase().as_str(),
            "authentication required"
                | "not authenticated"
                | "unauthenticated"
                | "unauthorized"
                | "auth required"
        );
    if generic {
        format!(
            "Sign in to {} in a terminal before starting a chat.",
            provider.name()
        )
    } else {
        clip(message, 2048)
    }
}

fn response(frame: &Value) -> Result<Value> {
    if let Some(error) = frame.get("error") {
        bail!(
            "{}",
            clip(
                error["message"]
                    .as_str()
                    .unwrap_or("The agent rejected the request."),
                2048
            )
        );
    }
    frame
        .get("result")
        .cloned()
        .context("Missing agent response")
}

/// A reset time in Unix seconds, from seconds or milliseconds.
fn reset_seconds(value: &Value) -> Option<i64> {
    let at = value
        .as_i64()
        .or_else(|| value.as_f64().map(|at| at as i64))?;
    Some(if at > 100_000_000_000 { at / 1000 } else { at })
}

fn values(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn str_at<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The diff of a file made with `content`, headed as one made from nothing so that undoing it
/// may remove the file; an all-added diff alone could be a write into an empty file.
fn created_diff(content: &str) -> String {
    // An empty file still gets a hunk, so the header never reads as the file's content.
    let diff = file_diff("", content);
    format!(
        "--- /dev/null\n{}",
        if diff.is_empty() { "@@\n" } else { &diff }
    )
}

/// Each line of `text` with whether a line break ends it; only a whole file's last line can
/// lack one, and a part of a file is taken as whole lines.
fn broken_lines(text: &str, file: bool) -> Vec<(&str, bool)> {
    let ends = !file || text.ends_with('\n');
    let lines: Vec<&str> = text.lines().collect();
    let last = lines.len().saturating_sub(1);
    lines
        .into_iter()
        .enumerate()
        .map(|(at, line)| (line, at < last || ends))
        .collect()
}

/// Follows a diff line that ends a file without a line break, as in a unified diff.
const NO_NEWLINE: &str = "\\ No newline at end of file";

/// The lines `new` takes out of `old` and puts in, as hunks headed by `@@` with up to two
/// unchanged lines around each change, marked with a space.
fn line_diff(old: &str, new: &str) -> String {
    diff_lines(old, new, false)
}

/// As [`line_diff`], for a whole file before and after: a last line without a line break
/// is followed by [`NO_NEWLINE`], so undoing the change restores the file's bytes.
fn file_diff(old: &str, new: &str) -> String {
    let diff = diff_lines(old, new, true);
    // The lines leave carriage returns out; a header keeps which line endings the file had
    // before the change, so undo restores them, even with no line left or the change having
    // switched them.
    use flowmux_state::chat_history::{CRLF_HEADER, LF_HEADER};
    let header = if old.contains("\r\n") || (old.is_empty() && new.contains("\r\n")) {
        Some(CRLF_HEADER)
    } else if new.contains("\r\n") {
        Some(LF_HEADER)
    } else {
        None
    };
    match header {
        Some(header) if !diff.is_empty() => format!("{header}\n{diff}"),
        _ => diff,
    }
}

fn diff_lines(old: &str, new: &str, file: bool) -> String {
    const CONTEXT: usize = 2;
    // ponytail: a quadratic table, so a large middle is shown replaced whole instead.
    const MAX_CELLS: usize = 4_000_000;
    // Each line with whether a line break ends it: only a file's last line can lack one, and
    // a line that differs only in that differs.
    let (old, new) = (broken_lines(old, file), broken_lines(new, file));
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    // Each line as (' ' | '-' | '+', line), in order.
    let mut ops: Vec<(char, (&str, bool))> =
        old[..prefix].iter().map(|line| (' ', *line)).collect();
    if a.len().saturating_mul(b.len()) <= MAX_CELLS {
        // lengths[i][j]: the longest common run of a[i..] and b[j..].
        let width = b.len() + 1;
        let mut lengths = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lengths[i * width + j] = if a[i] == b[j] {
                    lengths[(i + 1) * width + j + 1] + 1
                } else {
                    lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                ops.push((' ', a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j < b.len()
                && (i == a.len() || lengths[i * width + j + 1] > lengths[(i + 1) * width + j])
            {
                ops.push(('+', b[j]));
                j += 1;
            } else {
                ops.push(('-', a[i]));
                i += 1;
            }
        }
    } else {
        ops.extend(a.iter().map(|line| ('-', *line)));
        ops.extend(b.iter().map(|line| ('+', *line)));
    }
    ops.extend(old[old.len() - suffix..].iter().map(|line| (' ', *line)));
    let mut diff = String::new();
    let mut shown_to = 0;
    let changed: Vec<usize> = (0..ops.len()).filter(|&at| ops[at].0 != ' ').collect();
    let mut index = 0;
    while index < changed.len() {
        // A hunk runs while the next change is within twice the context of the last.
        let start = changed[index].saturating_sub(CONTEXT).max(shown_to);
        let mut last = changed[index];
        while index + 1 < changed.len() && changed[index + 1] - last <= 2 * CONTEXT + 1 {
            index += 1;
            last = changed[index];
        }
        let end = (last + CONTEXT + 1).min(ops.len());
        diff.push_str("@@\n");
        for (mark, (line, broken)) in &ops[start..end] {
            diff.push(*mark);
            diff.push_str(line);
            diff.push('\n');
            if !broken {
                diff.push_str(NO_NEWLINE);
                diff.push('\n');
            }
        }
        shown_to = end;
        index += 1;
    }
    diff
}

fn clip(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.into();
    }
    let end = value.floor_char_boundary(max);
    format!("{}\n… (truncated)", &value[..end])
}

async fn settle(
    session: &mut Session,
    events: &Sender<Event>,
    status: &str,
    detail: Option<String>,
) -> Result<()> {
    if let Some(turn) = session.active.take() {
        session.late_steer = turn.steer;
        emit(
            events,
            Event::Finished {
                status: status.into(),
                detail,
            },
        )
        .await?;
        for work in claude::shell_rows(session) {
            emit(events, Event::Work(work)).await?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn register_prompt(
    turn: &mut Turn,
    events: &Sender<Event>,
    wire_id: Value,
    title: &str,
    detail: &str,
    labels: Vec<String>,
    questions: Vec<Question>,
    allow_once: Option<usize>,
    reply: Reply,
) -> Result<()> {
    let prompt = Prompt {
        id: wire_id.to_string(),
        title: title.into(),
        detail: clip(detail, MAX_DETAIL),
        choices: labels.clone(),
        questions,
        markdown: false,
        allow_once,
        allow_marked: true,
    };
    register(turn, events, wire_id, prompt, labels, reply).await
}

/// Waits for the user's answer to `prompt`, which `wire_id` answers on the wire.
async fn register(
    turn: &mut Turn,
    events: &Sender<Event>,
    wire_id: Value,
    prompt: Prompt,
    labels: Vec<String>,
    reply: Reply,
) -> Result<()> {
    let id = prompt.id.clone();
    if turn.pending.contains_key(&id) {
        return Ok(());
    }
    turn.pending.insert(
        id,
        Pending {
            wire_id,
            labels,
            reply,
        },
    );
    emit(events, Event::Prompt(prompt)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_diff_shows_only_the_changed_lines_with_some_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        assert_eq!(
            line_diff(old, &old.replace('e', "E")),
            "@@\n c\n d\n-e\n+E\n f\n g\n"
        );
        // Changes close together share a hunk; far apart, each has its own.
        assert_eq!(
            line_diff(old, &old.replace('b', "B").replace('d', "D")),
            "@@\n a\n-b\n+B\n c\n-d\n+D\n e\n f\n"
        );
        assert_eq!(
            line_diff(old, &old.replace('a', "A").replace('j', "J")),
            "@@\n-a\n+A\n b\n c\n@@\n h\n i\n-j\n+J\n"
        );
        assert_eq!(line_diff("x", "x"), "");
        assert_eq!(line_diff("", "one\ntwo"), "@@\n+one\n+two\n");
        // A whole file says when its last line has no line break, so undo restores it.
        assert_eq!(
            file_diff("one", "one\ntwo\n"),
            "@@\n-one\n\\ No newline at end of file\n+one\n+two\n"
        );
        assert_eq!(file_diff("one\n", "one\n"), "");
        // A CRLF file says so, even when nothing of it is left.
        assert_eq!(
            file_diff("one\r\ntwo\r\n", ""),
            "# CRLF line endings\n@@\n-one\n-two\n"
        );
        // An LF file a change turned to CRLF says it was LF.
        assert!(file_diff("one\ntwo\n", "one\r\nTHREE\r\n").starts_with("# LF line endings\n@@"));
        assert_eq!(line_diff("-- note\nkeep", "keep"), "@@\n--- note\n keep\n");
    }

    /// Stopping a turn of background approvals declines each one, even when Always allow
    /// sits between Allow once and Deny.
    #[test]
    fn stopping_declines_rather_than_allows() {
        let labels = |labels: &[&str]| {
            labels
                .iter()
                .map(|label| (*label).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(declining(&labels(&["Allow once", ALWAYS_ALLOW, "Deny"])), 2);
        assert_eq!(declining(&labels(&["Allow once", "Deny"])), 1);
        assert_eq!(declining(&labels(&["Answer", SKIP])), 1);
        assert_eq!(declining(&labels(&["Approve plan", "Keep planning"])), 1);
    }
    use std::os::unix::fs::PermissionsExt;

    /// The answer, checkpoint and session of one turn of a live agent.
    async fn live_turn(
        input: &Sender<Input>,
        events: &Receiver<Event>,
        text: &str,
        settings: &Settings,
    ) -> (String, Option<String>, Option<String>) {
        input
            .send(Input::Send {
                message: Message {
                    text: text.into(),
                    images: Vec::new(),
                },
                settings: settings.clone(),
            })
            .await
            .unwrap();
        let (mut answer, mut checkpoint, mut session) = (String::new(), None, None);
        loop {
            match tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .expect("the agent answers in time")
                .unwrap()
            {
                Event::Text {
                    kind: TextKind::Answer,
                    text,
                    append,
                    ..
                } => {
                    if !append {
                        answer.clear();
                    }
                    answer.push_str(&text);
                }
                Event::Checkpoint(id) => checkpoint = Some(id),
                Event::Session(id) => session = Some(id),
                Event::Finished { status, detail } => {
                    assert_eq!(status, "Completed", "{detail:?}");
                    return (answer, checkpoint, session);
                }
                Event::Rejected(error) | Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        }
    }

    /// Rewinding a live agent's chat to its first turn leaves out what came later.
    async fn live_rewind(provider: Provider, program: &str) {
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", &format!("command -v {program}")])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let directory = tempfile::tempdir().unwrap();
        let environment: Vec<_> = std::env::vars().collect();
        let handle = tokio::runtime::Handle::current();
        let start = |native_id, fork| {
            start(
                &handle,
                provider,
                program.clone(),
                directory.path().into(),
                environment.clone(),
                native_id,
                fork,
            )
        };
        let ready = |events: Receiver<Event>| async move {
            loop {
                match events.recv().await.unwrap() {
                    Event::Ready(catalog) => return (events, catalog),
                    Event::Offline(error) => panic!("{error}"),
                    _ => {}
                }
            }
        };
        let (input, events, _task) = start(None, Fork::default());
        let (events, catalog) = ready(events).await;
        // The cheapest model the agent offers keeps the check short.
        let settings = Settings {
            model: catalog
                .models
                .choices
                .iter()
                .find(|choice| choice.id.contains("haiku") || choice.id.contains("mini"))
                .map(|choice| choice.id.clone()),
            ..Settings::default()
        };
        let (_, first, session) = live_turn(
            &input,
            &events,
            "Remember the word APPLE. Reply with only OK.",
            &settings,
        )
        .await;
        let (_, _, later) = live_turn(
            &input,
            &events,
            "Also remember the word BANANA. Reply with only OK.",
            &settings,
        )
        .await;
        let _ = input.send(Input::End).await;
        let from = session
            .or(later)
            .expect("the agent reports its conversation");
        let at = first.expect("the first turn reports where it ended");
        let native_id = (provider == Provider::Claude).then(|| uuid::Uuid::new_v4().to_string());
        let (input, events, _task) = start(
            native_id,
            Fork {
                from: Some(from),
                at: Some(at),
            },
        );
        let (events, _) = ready(events).await;
        let (answer, _, _) = live_turn(
            &input,
            &events,
            "Which words did I ask you to remember? Reply with only those words.",
            &settings,
        )
        .await;
        let _ = input.send(Input::End).await;
        let answer = answer.to_uppercase();
        assert!(
            answer.contains("APPLE") && !answer.contains("BANANA"),
            "{answer}"
        );
    }

    /// Claude's thinking reaches the chat as reasoning text, and its turn reports a cost.
    #[tokio::test]
    #[ignore = "runs the installed Claude CLI and its account"]
    async fn live_claude_shows_thinking_and_cost() {
        let directory = tempfile::tempdir().unwrap();
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v claude"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Claude,
            program,
            directory.path().into(),
            std::env::vars().collect(),
            None,
            Fork::default(),
        );
        input
            .send(Input::Send {
                message: Message {
                    text:
                        "Think carefully, then answer: what is 17*23? Reply with only the number."
                            .into(),
                    images: Vec::new(),
                },
                settings: Settings::default(),
            })
            .await
            .unwrap();
        let (mut reasoning, mut cost) = (String::new(), None);
        loop {
            match tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Text {
                    kind: TextKind::Reasoning,
                    text,
                    ..
                } => reasoning.push_str(&text),
                Event::Spent { cost: spent, .. } => cost = spent,
                Event::Finished { .. } => break,
                Event::Offline(error) | Event::Rejected(error) => panic!("{error}"),
                _ => {}
            }
        }
        let _ = input.send(Input::End).await;
        assert!(!reasoning.trim().is_empty(), "no thinking shown");
        assert!(cost.is_some_and(|cost| cost > 0.0), "{cost:?}");
    }

    /// A message steered into a running Claude turn is answered in that turn.
    #[tokio::test]
    #[ignore = "runs the installed Claude CLI and its account"]
    async fn live_claude_takes_a_steered_message_in_its_turn() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("notes.txt"), "The colour is teal.\n").unwrap();
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v claude"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Claude,
            program,
            directory.path().into(),
            std::env::vars().collect(),
            None,
            Fork::default(),
        );
        input
            .send(Input::Send {
                message: Message {
                    text: "Use the Read tool on notes.txt, then reply with the colour it names."
                        .into(),
                    images: Vec::new(),
                },
                settings: Settings::default(),
            })
            .await
            .unwrap();
        let (mut answer, mut steered, mut finished) = (String::new(), false, 0);
        loop {
            match tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Work(_) if !steered => {
                    steered = true;
                    input
                        .send(Input::Steer {
                            message: Message {
                                text: "Also end your reply with the word STEERED.".into(),
                                images: Vec::new(),
                            },
                        })
                        .await
                        .unwrap();
                }
                Event::Text {
                    kind: TextKind::Answer,
                    text,
                    append,
                    ..
                } => {
                    if !append {
                        answer.clear();
                    }
                    answer.push_str(&text);
                }
                Event::SteerRejected(error) => panic!("{error}"),
                Event::Finished { .. } => {
                    finished += 1;
                    break;
                }
                Event::Prompt(prompt) => panic!("unexpected prompt {}", prompt.title),
                Event::Offline(error) | Event::Rejected(error) => panic!("{error}"),
                _ => {}
            }
        }
        let _ = input.send(Input::End).await;
        assert!(steered && finished == 1);
        let answer = answer.to_lowercase();
        assert!(
            answer.contains("teal") && answer.contains("steered"),
            "{answer}"
        );
    }

    /// A message steered into a running Codex turn is answered in that turn.
    #[tokio::test]
    #[ignore = "runs the installed Codex CLI and its account"]
    async fn live_codex_takes_a_steered_message_in_its_turn() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("notes.txt"), "The colour is teal.\n").unwrap();
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v codex"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Codex,
            program,
            directory.path().into(),
            std::env::vars().collect(),
            None,
            Fork::default(),
        );
        input
            .send(Input::Send {
                message: Message {
                    text: "Run the shell command `sleep 3; cat notes.txt`, then reply with the colour it names."
                        .into(),
                    images: Vec::new(),
                },
                settings: Settings::default(),
            })
            .await
            .unwrap();
        let (mut answer, mut asked, mut steered, mut finished) = (String::new(), false, false, 0);
        loop {
            match tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Work(_) if !asked => {
                    asked = true;
                    input
                        .send(Input::Steer {
                            message: Message {
                                text: "Also end your reply with the word STEERED.".into(),
                                images: Vec::new(),
                            },
                        })
                        .await
                        .unwrap();
                }
                Event::Text {
                    kind: TextKind::Answer,
                    text,
                    append,
                    ..
                } => {
                    if !append {
                        answer.clear();
                    }
                    answer.push_str(&text);
                }
                Event::Steered { .. } => steered = true,
                Event::SteerRejected(error) => panic!("steer rejected: {error}"),
                Event::Finished { .. } => {
                    finished += 1;
                    break;
                }
                Event::Prompt(prompt) => {
                    input
                        .send(Input::Respond {
                            id: prompt.id,
                            selected: 0,
                            answers: Vec::new(),
                            automatic: false,
                        })
                        .await
                        .unwrap();
                }
                Event::Offline(error) | Event::Rejected(error) => panic!("{error}"),
                _ => {}
            }
        }
        let _ = input.send(Input::End).await;
        assert!(
            asked && steered && finished == 1,
            "asked {asked}, steered {steered}"
        );
        let answer = answer.to_lowercase();
        assert!(
            answer.contains("teal") && answer.contains("steered"),
            "{answer}"
        );
    }

    /// A message steered into a running Antigravity turn, once its command is allowed, is
    /// answered in that turn.
    #[tokio::test]
    #[ignore = "runs the installed Antigravity CLI and its account"]
    async fn live_antigravity_takes_a_steered_message_in_its_turn() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("notes.txt"), "The colour is teal.\n").unwrap();
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v agy"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Antigravity,
            program,
            directory.path().into(),
            std::env::vars().collect(),
            None,
            Fork::default(),
        );
        input
            .send(Input::Send {
                message: Message {
                    text: "Run the shell command `sleep 8; cat notes.txt`, then reply with the colour it names."
                        .into(),
                    images: Vec::new(),
                },
                settings: Settings::default(),
            })
            .await
            .unwrap();
        let (mut answer, mut asked, mut steered, mut finished) = (String::new(), false, false, 0);
        loop {
            match tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Text {
                    kind: TextKind::Answer,
                    text,
                    append,
                    ..
                } => {
                    if !append {
                        answer.clear();
                    }
                    answer.push_str(&text);
                }
                Event::Steered { .. } => steered = true,
                Event::SteerRejected(error) => panic!("steer rejected: {error}"),
                Event::Finished { .. } => {
                    finished += 1;
                    break;
                }
                Event::Prompt(prompt) => {
                    input
                        .send(Input::Respond {
                            id: prompt.id,
                            selected: 0,
                            answers: Vec::new(),
                            automatic: false,
                        })
                        .await
                        .unwrap();
                    if !asked {
                        asked = true;
                        input
                            .send(Input::Steer {
                                message: Message {
                                    text: "Also end your reply with the word STEERED.".into(),
                                    images: Vec::new(),
                                },
                            })
                            .await
                            .unwrap();
                    }
                }
                Event::Offline(error) | Event::Rejected(error) => panic!("{error}"),
                _ => {}
            }
        }
        let _ = input.send(Input::End).await;
        assert!(
            asked && steered && finished == 1,
            "asked {asked}, steered {steered}"
        );
        let answer = answer.to_lowercase();
        assert!(
            answer.contains("teal") && answer.contains("steered"),
            "{answer}"
        );
    }

    #[tokio::test]
    #[ignore = "runs the installed Claude CLI and its account"]
    async fn live_claude_rewind_keeps_only_earlier_turns() {
        live_rewind(Provider::Claude, "claude").await;
    }

    #[tokio::test]
    #[ignore = "runs the installed Codex CLI and its account"]
    async fn live_codex_rewind_keeps_only_earlier_turns() {
        live_rewind(Provider::Codex, "codex").await;
    }

    /// Claude undoes the file changes of a turn from the turn's first message.
    #[tokio::test]
    #[ignore = "runs the installed Claude CLI and its account"]
    async fn live_claude_rewinds_its_file_changes() {
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v claude"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let directory = tempfile::tempdir().unwrap();
        let note = directory.path().join("note.txt");
        std::fs::write(&note, "v1\n").unwrap();
        let environment: Vec<_> = std::env::vars().collect();
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Claude,
            program,
            directory.path().into(),
            environment,
            None,
            Fork::default(),
        );
        let next = || async {
            tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .expect("the agent answers in time")
                .unwrap()
        };
        let catalog = loop {
            match next().await {
                Event::Ready(catalog) => break catalog,
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        };
        let settings = Settings {
            model: catalog
                .models
                .choices
                .iter()
                .find(|choice| choice.id.contains("haiku"))
                .map(|choice| choice.id.clone()),
            access: Some("acceptEdits".into()),
            ..Settings::default()
        };
        input
            .send(Input::Send {
                message: Message {
                    text: "Replace the contents of note.txt with the single line v2 using the Edit or Write tool. Reply with only OK.".into(),
                    images: Vec::new(),
                },
                settings,
            })
            .await
            .unwrap();
        let mut first = None;
        loop {
            match next().await {
                Event::Started(id) => {
                    first.get_or_insert(id);
                }
                Event::Finished { status, detail } => {
                    assert_eq!(status, "Completed", "{detail:?}");
                    break;
                }
                Event::Rejected(error) | Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        }
        assert_eq!(std::fs::read_to_string(&note).unwrap().trim(), "v2");
        let message = first.expect("Claude echoes the message that began the turn");
        input.send(Input::RewindFiles { message }).await.unwrap();
        loop {
            if let Event::FilesRewound { error } = next().await {
                assert_eq!(error, None);
                break;
            }
        }
        assert_eq!(std::fs::read_to_string(&note).unwrap().trim(), "v1");
        let _ = input.send(Input::End).await;
    }

    /// A Claude conversation forks while its turn still runs.
    #[tokio::test]
    #[ignore = "runs the installed Claude CLI and its account"]
    async fn live_claude_forks_while_a_turn_runs() {
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v claude"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let directory = tempfile::tempdir().unwrap();
        let handle = tokio::runtime::Handle::current();
        let launch = |native_id, fork| {
            start(
                &handle,
                Provider::Claude,
                program.clone(),
                directory.path().into(),
                std::env::vars().collect(),
                native_id,
                fork,
            )
        };
        let next = |events: &Receiver<Event>| {
            let events = events.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(180), events.recv())
                    .await
                    .expect("the agent answers in time")
                    .unwrap()
            }
        };
        let (input, events, _task) = launch(None, Fork::default());
        let catalog = loop {
            match next(&events).await {
                Event::Ready(catalog) => break catalog,
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        };
        let settings = Settings {
            model: catalog
                .models
                .choices
                .iter()
                .find(|choice| choice.id.contains("haiku"))
                .map(|choice| choice.id.clone()),
            access: Some("bypassPermissions".into()),
            confirmed_access: true,
            ..Settings::default()
        };
        input
            .send(Input::Send {
                message: Message {
                    text: "Remember the word APPLE. Then run the Bash command sleep 20 and reply DONE.".into(),
                    images: Vec::new(),
                },
                settings: settings.clone(),
            })
            .await
            .unwrap();
        // Fork once the turn is running its command.
        let session = loop {
            if let Event::Session(id) = next(&events).await {
                break id;
            }
        };
        loop {
            if let Event::Work(work) = next(&events).await {
                if work.title == "Tool · Bash" && work.running {
                    break;
                }
            }
        }
        let (copy, copied, _copy_task) = launch(
            Some(uuid::Uuid::new_v4().to_string()),
            Fork {
                from: Some(session),
                at: None,
            },
        );
        loop {
            match next(&copied).await {
                Event::Ready(_) => break,
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        }
        let (answer, _, _) = live_turn(
            &copy,
            &copied,
            "Which word did I ask you to remember? Reply with only the word.",
            &settings,
        )
        .await;
        assert!(answer.to_uppercase().contains("APPLE"), "{answer}");
        let _ = copy.send(Input::End).await;
        let _ = input.send(Input::Stop).await;
        let _ = input.send(Input::End).await;
    }

    /// A background shell's row runs past its turn, shows its output, and ends with it.
    #[tokio::test]
    #[ignore = "runs the installed Claude CLI and its account"]
    async fn live_claude_shows_a_background_shell_until_it_ends() {
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v claude"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let directory = tempfile::tempdir().unwrap();
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Claude,
            program,
            directory.path().into(),
            std::env::vars().collect(),
            None,
            Fork::default(),
        );
        let next = || async {
            tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .expect("the agent answers in time")
                .unwrap()
        };
        let catalog = loop {
            match next().await {
                Event::Ready(catalog) => break catalog,
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        };
        let settings = Settings {
            model: catalog
                .models
                .choices
                .iter()
                .find(|choice| choice.id.contains("haiku"))
                .map(|choice| choice.id.clone()),
            access: Some("bypassPermissions".into()),
            confirmed_access: true,
            ..Settings::default()
        };
        input
            .send(Input::Send {
                message: Message {
                    text: "Use the Bash tool with run_in_background set to true to run exactly: for i in 1 2 3 4; do echo step $i; sleep 3; done. Then reply only OK and do not wait for it.".into(),
                    images: Vec::new(),
                },
                settings,
            })
            .await
            .unwrap();
        let (mut finished, mut running_after, mut progress) = (false, false, false);
        let row = loop {
            match next().await {
                Event::Finished { .. } => finished = true,
                Event::Work(work) | Event::Output(work) if work.title == "Tool · Bash" => {
                    if finished && work.running {
                        running_after = true;
                        progress |= work.detail.contains("step 1");
                    }
                    if finished && !work.running {
                        break work;
                    }
                }
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        };
        assert!(running_after, "the end of the turn ended the shell's row");
        assert!(
            progress,
            "the row did not show the shell's output while it ran"
        );
        assert!(
            !row.failed && row.detail.contains("step 4"),
            "{}",
            row.detail
        );
        let _ = input.send(Input::End).await;
    }

    fn script(directory: &Path, body: &str) -> PathBuf {
        let program = directory.join("agent");
        std::fs::write(&program, body).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    #[tokio::test]
    async fn codex_reports_a_fork_source_only_after_a_native_turn() {
        let directory = tempfile::tempdir().unwrap();
        let program = script(
            directory.path(),
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method = message["method"]
    result = {"thread/start": {"thread": {"id": "thread-1"}},
              "thread/goal/get": {"goal": None}, "turn/start": {"turn": {"id": "turn-1"}}}.get(method, {})
    print(json.dumps({"id": message["id"], "result": result}), flush=True)
    if method == "turn/start":
        print(json.dumps({"method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"completed"}}}), flush=True)
"#,
        );
        let (input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Codex,
            program,
            directory.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );
        wait_for_ready(&events).await;
        let (_, source) = run_mock_turn(&input, &events, "/goal", Settings::default()).await;
        assert_eq!(source, None);
        let (_, source) = run_mock_turn(&input, &events, "hello", Settings::default()).await;
        assert_eq!(source.as_deref(), Some("thread-1"));
        drop(input);
        task.await.unwrap();
    }

    /// Codex's service tiers are a model's speeds, and the chosen one goes with the turn. The
    /// configured model, effort and speed start current, as in Codex's own CLI.
    #[tokio::test]
    async fn a_codex_turn_takes_the_chosen_speed() {
        let directory = tempfile::tempdir().unwrap();
        let program = script(
            directory.path(),
            r#"#!/usr/bin/env python3
import json, sys
efforts = [{"reasoningEffort": "low"}, {"reasoningEffort": "xhigh"}]
tiers = [{"id": "priority", "name": "Fast", "description": "Faster"}]
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method = message["method"]
    result = {}
    if method == "model/list":
        result = {"data": [{"model": model, "displayName": model, "description": "",
            "isDefault": model == "gpt", "supportedReasoningEfforts": efforts,
            "defaultReasoningEffort": "low", "serviceTiers": tiers, "defaultServiceTier": None}
            for model in ("gpt", "astra")], "nextCursor": None}
    elif method == "config/read":
        result = {"config": {"model": "astra", "model_reasoning_effort": "xhigh", "service_tier": "fast"}}
    elif method == "thread/start":
        result = {"thread": {"id": "thread-1"}}
    elif method == "turn/start":
        result = {"turn": {"id": "turn-1", "tier": message["params"].get("serviceTier", "absent")}}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#,
        );
        let mut wire = Wire::start(
            Provider::Codex,
            &program,
            directory.path(),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        codex::boot(
            &mut wire,
            &mut session,
            directory.path(),
            None,
            &Fork::default(),
        )
        .await
        .unwrap();
        assert_eq!(session.catalog.models.current.as_deref(), Some("astra"));
        let efforts = session.catalog.efforts_for(Some("astra"));
        assert_eq!(efforts.current.as_deref(), Some("xhigh"));
        let speeds = session.catalog.speeds_for(Some("astra"));
        let labels: Vec<_> = speeds.choices.iter().map(|choice| &choice.label).collect();
        assert_eq!(labels, ["Standard", "Fast"]);
        assert_eq!(speeds.current.as_deref(), Some("priority"));
        for (speed, sent) in [("priority", json!("priority")), ("default", Value::Null)] {
            let settings = Settings {
                model: Some("astra".into()),
                speed: Some(speed.into()),
                ..Settings::default()
            };
            assert!(session.accepts_settings(&settings));
            codex::send(&mut wire, &session, directory.path(), "Go", &settings, &[])
                .await
                .unwrap();
            // Standard clears a tier an earlier turn chose.
            let reply = wire.read().await.unwrap().unwrap();
            assert_eq!(reply["result"]["turn"]["tier"], sent);
        }
    }

    /// Claude Code before thinking summaries refuses their option; the chat starts without it.
    #[tokio::test]
    async fn an_older_claude_starts_without_thinking_summaries() {
        let directory = tempfile::tempdir().unwrap();
        let args = directory.path().join("args");
        let program = script(
            directory.path(),
            &format!(
                r#"#!/bin/sh
echo "$*" >> '{}'
case "$*" in *--thinking-display*) echo "error: unknown option '--thinking-display'" >&2; exit 1;; esac
exec python3 -c '
import json, sys
for line in sys.stdin:
    frame = json.loads(line)
    if frame.get("type") == "control_request":
        reply = {{"subtype": "success", "request_id": frame["request_id"], "response": {{}}}}
        print(json.dumps({{"type": "control_response", "response": reply}}), flush=True)
'
"#,
                args.display()
            ),
        );
        let (_input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Claude,
            program,
            directory.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );
        loop {
            match tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Ready(_) => break,
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        }
        let launches = std::fs::read_to_string(args).unwrap();
        let launches: Vec<_> = launches.lines().collect();
        assert_eq!(launches.len(), 2);
        assert!(launches[0].contains("--thinking-display summarized"));
        assert!(!launches[1].contains("--thinking-display"));
    }

    /// Claude copies the forked session into the ID the chat chose for it.
    #[tokio::test]
    async fn a_claude_fork_resumes_into_a_new_session() {
        let directory = tempfile::tempdir().unwrap();
        let args = directory.path().join("args");
        let program = script(
            directory.path(),
            &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", args.display()),
        );
        let (from, into, at) = (
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        );
        let mut wire = Wire::launch(
            Provider::Claude,
            &program,
            directory.path(),
            Some(into),
            &Fork {
                from: Some(from.into()),
                at: Some(at.into()),
            },
            LaunchOptions::default(),
            &[],
            Default::default(),
        )
        .unwrap();
        while wire.read().await.ok().flatten().is_some() {}
        let args = std::fs::read_to_string(args).unwrap();
        assert!(args.ends_with(&format!(
            "--resume\n{from}\n--fork-session\n--session-id\n{into}\n--resume-session-at\n{at}\n"
        )));
    }

    /// Codex forks the thread through the rewind's turn at start, and the chat goes on in the
    /// new thread.
    #[tokio::test]
    async fn a_codex_fork_starts_in_the_forked_thread() {
        let directory = tempfile::tempdir().unwrap();
        let program = script(
            directory.path(),
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    if message["method"] == "thread/fork":
        assert message["params"]["lastTurnId"] == "turn-1", message
    result = {"thread": {"id": "forked-" + message["params"]["threadId"]}} if message["method"] == "thread/fork" else {}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#,
        );
        let mut wire = Wire::start(
            Provider::Codex,
            &program,
            directory.path(),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        codex::boot(
            &mut wire,
            &mut session,
            directory.path(),
            Some("resumed"),
            &Fork {
                from: Some("original".into()),
                at: Some("turn-1".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(session.key, "forked-original");
    }

    #[tokio::test]
    async fn an_agent_that_exits_reports_its_last_output() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("agent");
        std::fs::write(
            &program,
            "#!/bin/sh\necho 'starting' >&2\necho 'Please run: agent login' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (_input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Gemini,
            program,
            directory.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );
        task.await.unwrap();
        let mut offline = None;
        while let Ok(event) = events.try_recv() {
            if let Event::Offline(detail) = event {
                offline = Some(detail);
            }
        }
        let offline = offline.expect("offline event");
        assert!(
            offline.ends_with("Agent output:\nstarting\nPlease run: agent login"),
            "{offline}"
        );
    }

    #[tokio::test]
    async fn catalog_probe_suppresses_browser_login_and_fails_fast_on_auth_prompt() {
        let directory = tempfile::tempdir().unwrap();
        let browser_log = directory.path().join("browser.log");
        let program = script(
            directory.path(),
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys

if os.environ.get("NO_BROWSER") != "true" or os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY") or os.environ.get("BROWSER") != "/usr/bin/false":
    with open({browser_log:?}, "w") as f:
        f.write("opened\n")

for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "initialize":
        print(json.dumps({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"protocolVersion": 1}}}}), flush=True)
    elif msg.get("method") == "session/new":
        print("Please visit the following URL to authorize the application:", flush=True)
        sys.stdin.read()
"#
            ),
        );
        let events = probe_catalog(
            &tokio::runtime::Handle::current(),
            Provider::Gemini,
            program,
            directory.path().into(),
            vec![
                ("DISPLAY".into(), ":0".into()),
                ("WAYLAND_DISPLAY".into(), "wayland-0".into()),
            ],
        );
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("probe fails fast without waiting for rpc timeout")
            .unwrap();
        match event {
            Event::Offline(error) => assert!(
                error.contains("Sign in to Gemini in a terminal before starting a chat."),
                "{error}"
            ),
            other => panic!("expected Offline, got {other:?}"),
        }
        assert!(!browser_log.exists());
    }

    #[test]
    fn acp_auth_error_preserves_specific_messages_and_rewrites_generic_auth_errors() {
        assert_eq!(
            acp_auth_error(
                Provider::Gemini,
                &json!({"code": -32000, "message": "Authentication required"})
            ),
            "Sign in to Gemini in a terminal before starting a chat."
        );
        assert_eq!(
            acp_auth_error(Provider::Gemini, &json!({"code": -32000})),
            "Sign in to Gemini in a terminal before starting a chat."
        );
        assert_eq!(
            acp_auth_error(
                Provider::Gemini,
                &json!({
                    "code": -32000,
                    "message": "This account requires setting the GOOGLE_CLOUD_PROJECT or GOOGLE_CLOUD_PROJECT_ID env var."
                })
            ),
            "This account requires setting the GOOGLE_CLOUD_PROJECT or GOOGLE_CLOUD_PROJECT_ID env var."
        );
    }

    #[tokio::test]
    async fn cline_reports_command_errors_and_a_requested_stop() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"#!/bin/sh
if [ "$1" = "--help" ]; then echo "--json"; exit 0; fi
if [ "$2" = "/unknown" ]; then printf '\033[31mUnknown command\033[0m\n' >&2; exit 1; fi
echo '{"type":"hook_event","sessionId":"running"}'
exec sleep 30
"#,
        );
        let (input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Cline,
            program,
            dir.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );
        assert!(wait_for_ready(&events).await.commands.is_empty());
        for (text, expected) in [("/unknown", "Failed"), ("wait", "Stopped")] {
            input
                .send(Input::Send {
                    message: Message {
                        text: text.into(),
                        ..Default::default()
                    },
                    settings: Settings::default(),
                })
                .await
                .unwrap();
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
                match event {
                    Event::Session(_) if text == "wait" => input.send(Input::Stop).await.unwrap(),
                    Event::Finished { status, detail } => {
                        assert_eq!(status, expected);
                        assert_eq!(
                            detail.as_deref(),
                            (text == "/unknown").then_some("Unknown command")
                        );
                        break;
                    }
                    Event::Offline(error) | Event::Rejected(error) => panic!("{error}"),
                    _ => {}
                }
            }
        }
        input.send(Input::End).await.unwrap();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn legacy_gemini_delivers_commands_during_boot_and_model_change() {
        let directory = tempfile::tempdir().unwrap();
        let program = script(
            directory.path(),
            r#"#!/usr/bin/env python3
import json, sys
if "--help" in sys.argv:
    print("  --experimental-acp   Start in ACP mode")
    sys.exit(0)
assert sys.argv[1:] == ["--experimental-acp"]
def commands(session, name):
    print(json.dumps({"method":"session/update","params":{"sessionId":session,
        "update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":name}]}}}), flush=True)
for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    if method == "initialize":
        result = {"protocolVersion":1}
    elif method == "session/new":
        commands("chat", "first")
        result = {"sessionId":"chat","models":{"currentModelId":"a","availableModels":[{"modelId":"a"},{"modelId":"b"}]}}
    elif method == "session/set_model":
        commands("chat", "second")
        commands("other-chat", "foreign")
        result = {}
    elif method == "session/prompt":
        result = {"stopReason":"end_turn"}
    else:
        continue
    print(json.dumps({"id":frame["id"],"result":result}), flush=True)
"#,
        );
        let (input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Gemini,
            program,
            directory.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );
        assert_eq!(wait_for_ready(&events).await.commands[0].name, "first");
        input
            .send(Input::Send {
                message: Message {
                    text: "hello".into(),
                    ..Default::default()
                },
                settings: Settings {
                    model: Some("b".into()),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(wait_for_ready(&events).await.commands[0].name, "second");
        input.send(Input::End).await.unwrap();
        task.await.unwrap();
    }

    fn mock_antigravity_acp(directory: &Path, args_log: &Path, rpc_log: &Path) -> PathBuf {
        script(
            directory,
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys

with open({args_log:?}, "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")

skip = "--dangerously-skip-permissions" in sys.argv[1:]
counter_path = {counter:?}
current_model = "m1"
current_mode = "default"

def config_options():
    return [
        {{
            "id": "model",
            "category": "model",
            "currentValue": current_model,
            "options": [
                {{"value": "m1", "name": "Model 1"}},
                {{"value": "m2", "name": "Model 2"}},
                {{"value": "gemini-4-neon", "name": "Gemini 4 Neon"}},
                {{"value": "gemini-4-hydrogen", "name": "Gemini 4 Hydrogen"}},
                {{"value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"}},
            ],
        }},
        {{
            "id": "mode",
            "category": "mode",
            "currentValue": current_mode,
            "options": [
                {{"value": "default", "name": "Default"}},
                {{"value": "accept-edits", "name": "Accept edits"}},
                {{"value": "auto", "name": "Auto"}},
                {{"value": "plan", "name": "Plan"}},
            ],
        }},
    ]

for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method = message["method"]
    params = message.get("params", {{}})
    with open({rpc_log:?}, "a") as f:
        f.write(json.dumps({{"skip": skip, "method": method, "params": params}}) + "\n")
    if method == "initialize":
        result = {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True, "promptCapabilities": {{"image": True}}}},
        }}
    elif method == "session/new":
        n = 1
        if os.path.exists(counter_path):
            with open(counter_path) as f:
                n = int(f.read().strip()) + 1
        with open(counter_path, "w") as f:
            f.write(str(n))
        result = {{"sessionId": f"sess-{{n}}", "configOptions": config_options()}}
    elif method == "session/load":
        result = {{"sessionId": params["sessionId"], "configOptions": config_options()}}
    elif method == "session/set_config_option":
        if params["configId"] == "model":
            current_model = params["value"]
        elif params["configId"] == "mode":
            if params["value"] not in ("default", "accept-edits", "auto", "plan"):
                print(json.dumps({{"jsonrpc": "2.0", "id": message["id"], "error": {{"code": -32602, "message": "unknown mode"}}}}), flush=True)
                continue
            current_mode = params["value"]
        result = {{"configOptions": config_options()}}
    elif method == "session/prompt":
        reply = f"skip={{skip}} mode={{current_mode}} model={{current_model}}"
        print(json.dumps({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": params["sessionId"],
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": reply}}}},
            }},
        }}), flush=True)
        result = {{"stopReason": "end_turn"}}
    else:
        result = {{}}
    if method in ("session/new", "session/load"):
        result["models"] = {{"availableModels": [
            {{"name":"Gemini 4 Neon (High)"}}, {{"name":"Gemini 4 Neon (XHigh)"}},
            {{"name":"Gemini 4 Hydrogen (Low)"}}
        ]}}
    print(json.dumps({{"jsonrpc": "2.0", "id": message["id"], "result": result}}), flush=True)
"#,
                args_log = args_log.to_str().unwrap(),
                rpc_log = rpc_log.to_str().unwrap(),
                counter = directory.join("counter").to_str().unwrap(),
            ),
        )
    }

    async fn wait_for_ready(events: &Receiver<Event>) -> Catalog {
        loop {
            match tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Ready(catalog) => return catalog,
                Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        }
    }

    async fn run_mock_turn(
        input: &Sender<Input>,
        events: &Receiver<Event>,
        text: &str,
        settings: Settings,
    ) -> (String, Option<String>) {
        input
            .send(Input::Send {
                message: Message {
                    text: text.into(),
                    images: Vec::new(),
                },
                settings,
            })
            .await
            .unwrap();
        let mut answer = String::new();
        let mut session_id = None;
        loop {
            match tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Text {
                    kind: TextKind::Answer,
                    text,
                    append,
                    ..
                } => {
                    if append {
                        answer.push_str(&text);
                    } else {
                        answer = text;
                    }
                }
                Event::Session(id) => session_id = Some(id),
                Event::Finished { status, detail } => {
                    assert_eq!(status, "Completed", "{detail:?}");
                    return (answer, session_id);
                }
                Event::Rejected(error) => panic!("turn rejected: {error}"),
                Event::Offline(error) => panic!("agent offline: {error}"),
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn antigravity_applies_role_efforts_per_chat_and_resumes_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let args = dir.path().join("args");
        let rpc = dir.path().join("rpc");
        let (input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Antigravity,
            mock_antigravity_acp(dir.path(), &args, &rpc),
            dir.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );
        let catalog = wait_for_ready(&events).await;
        let model = "gemini-pro-orchestrator-neon";
        let mut roles = Orchestrator {
            planner: "Gemini 4 Neon (XHigh)".into(),
            executor: "Gemini 4 Hydrogen (Low)".into(),
        };
        assert!(!catalog.orchestrator.accepts(Some("m1"), &roles));
        assert!(!catalog.orchestrator.accepts(
            Some(model),
            &Orchestrator {
                executor: "Gemini 4 Hydrogen (XHigh)".into(),
                ..roles.clone()
            }
        ));
        for level in ["XHigh", "XHigh", "High"] {
            roles.planner = format!("Gemini 4 Neon ({level})");
            let (reply, _) = run_mock_turn(
                &input,
                &events,
                "hello",
                Settings {
                    model: Some(model.into()),
                    orchestrator: Some(Box::new(roles.clone())),
                    ..Settings::default()
                },
            )
            .await;
            assert!(reply.ends_with(model));
        }
        input.send(Input::End).await.unwrap();
        task.await.unwrap();
        let launches = std::fs::read_to_string(args).unwrap();
        assert_eq!(launches.lines().count(), 3);
        assert!(launches
            .lines()
            .nth(1)
            .unwrap()
            .contains("Gemini 4 Neon (XHigh)"));
        assert_eq!(
            launches.lines().last().unwrap(),
            format!("--settings {} acp", json!({"orchestrator":roles}))
        );
        let calls = std::fs::read_to_string(rpc).unwrap();
        assert_eq!(calls.matches("session/load").count(), 1);
        assert!(!calls.contains("thought_level"));
    }

    #[tokio::test]
    async fn antigravity_full_access_restarts_with_skip_permissions_and_resumes_session() {
        let directory = tempfile::tempdir().unwrap();
        let args_log = directory.path().join("args.log");
        let rpc_log = directory.path().join("rpc.log");
        let program = mock_antigravity_acp(directory.path(), &args_log, &rpc_log);
        let (input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Antigravity,
            program,
            directory.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );

        let catalog = wait_for_ready(&events).await;
        assert_eq!(catalog.access.current.as_deref(), Some("default"));
        assert!(catalog
            .access
            .choices
            .iter()
            .any(|choice| choice.id == "full-access" && choice.label == "Full Access"));

        // Unconfirmed Full Access must be rejected without restarting the process.
        input
            .send(Input::Send {
                message: Message {
                    text: "blocked".into(),
                    images: Vec::new(),
                },
                settings: Settings {
                    access: Some("full-access".into()),
                    confirmed_access: false,
                    ..Settings::default()
                },
            })
            .await
            .unwrap();
        match tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::Rejected(_) => {}
            other => panic!("expected Rejected, got {other:?}"),
        }

        // Turn 1 in default mode uses the initial process.
        let (reply1, _) = run_mock_turn(
            &input,
            &events,
            "turn 1",
            Settings {
                access: Some("default".into()),
                ..Settings::default()
            },
        )
        .await;
        assert_eq!(reply1, "skip=False mode=default model=m1");

        // Turn 2 switches to confirmed Full Access and reapplies model selection on the restarted process.
        let (reply2, _) = run_mock_turn(
            &input,
            &events,
            "turn 2",
            Settings {
                model: Some("m2".into()),
                access: Some("full-access".into()),
                confirmed_access: true,
                ..Settings::default()
            },
        )
        .await;
        assert_eq!(reply2, "skip=True mode=default model=m2");

        // Turn 3 stays in Full Access without another restart.
        let (reply3, _) = run_mock_turn(
            &input,
            &events,
            "turn 3",
            Settings {
                model: Some("m2".into()),
                access: Some("full-access".into()),
                confirmed_access: true,
                ..Settings::default()
            },
        )
        .await;
        assert_eq!(reply3, "skip=True mode=default model=m2");

        // Turn 4 leaves Full Access, restarting without the flag and applying the chosen native mode.
        let (reply4, _) = run_mock_turn(
            &input,
            &events,
            "turn 4",
            Settings {
                model: Some("m2".into()),
                access: Some("auto".into()),
                ..Settings::default()
            },
        )
        .await;
        assert_eq!(reply4, "skip=False mode=auto model=m2");

        let _ = input.send(Input::End).await;
        task.await.unwrap();

        let launches: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            launches,
            vec!["acp", "acp --dangerously-skip-permissions", "acp",]
        );

        let rpcs: Vec<Value> = std::fs::read_to_string(&rpc_log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let loads: Vec<_> = rpcs
            .iter()
            .filter(|entry| entry["method"] == "session/load")
            .collect();
        assert_eq!(loads.len(), 2);
        assert_eq!(loads[0]["skip"], true);
        assert_eq!(loads[0]["params"]["sessionId"], "sess-1");
        assert_eq!(loads[1]["skip"], false);
        assert_eq!(loads[1]["params"]["sessionId"], "sess-1");
    }

    #[tokio::test]
    async fn antigravity_full_access_before_first_turn_starts_fresh_session() {
        let directory = tempfile::tempdir().unwrap();
        let args_log = directory.path().join("args.log");
        let rpc_log = directory.path().join("rpc.log");
        let program = mock_antigravity_acp(directory.path(), &args_log, &rpc_log);
        let (input, events, task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Antigravity,
            program,
            directory.path().into(),
            Vec::new(),
            None,
            Fork::default(),
        );

        let _ = wait_for_ready(&events).await;
        let (reply, session_id) = run_mock_turn(
            &input,
            &events,
            "first turn in full access",
            Settings {
                access: Some("full-access".into()),
                confirmed_access: true,
                ..Settings::default()
            },
        )
        .await;
        assert_eq!(reply, "skip=True mode=default model=m1");
        assert_eq!(session_id.as_deref(), Some("sess-2"));

        let _ = input.send(Input::End).await;
        task.await.unwrap();

        let launches: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(launches, vec!["acp", "acp --dangerously-skip-permissions"]);

        let rpcs: Vec<Value> = std::fs::read_to_string(&rpc_log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            !rpcs.iter().any(|entry| entry["method"] == "session/load"),
            "expected fresh session/new before first turn: {rpcs:?}"
        );
    }

    #[tokio::test]
    #[ignore = "runs the installed Antigravity CLI and its account"]
    async fn live_antigravity_switches_to_full_access_and_preserves_session() {
        let program = PathBuf::from(
            String::from_utf8(
                std::process::Command::new("sh")
                    .args(["-c", "command -v agy"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        );
        let directory = tempfile::tempdir().unwrap();
        let (input, events, _task) = start(
            &tokio::runtime::Handle::current(),
            Provider::Antigravity,
            program,
            directory.path().into(),
            std::env::vars().collect(),
            None,
            Fork::default(),
        );
        let catalog = wait_for_ready(&events).await;
        assert_eq!(catalog.access.current.as_deref(), Some("default"));
        assert!(catalog
            .access
            .choices
            .iter()
            .any(|choice| choice.id == "full-access" && choice.label == "Full Access"));

        input
            .send(Input::Send {
                message: Message {
                    text: "Remember the word MANGO. Run the shell command `printf ok` and then reply with only OK.".into(),
                    images: Vec::new(),
                },
                settings: Settings {
                    access: Some("full-access".into()),
                    confirmed_access: true,
                    ..Settings::default()
                },
            })
            .await
            .unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(180), events.recv())
                .await
                .expect("antigravity answers in time")
                .unwrap()
            {
                Event::Prompt(prompt) => {
                    panic!("unexpected permission prompt in Full Access: {prompt:?}");
                }
                Event::Finished { status, detail } => {
                    assert_eq!(status, "Completed", "{detail:?}");
                    break;
                }
                Event::Rejected(error) | Event::Offline(error) => panic!("{error}"),
                _ => {}
            }
        }

        let (answer, _, _) = live_turn(
            &input,
            &events,
            "Which word did I ask you to remember? Reply with only that word.",
            &Settings {
                access: Some("default".into()),
                ..Settings::default()
            },
        )
        .await;
        assert!(answer.to_uppercase().contains("MANGO"), "{answer}");
        let _ = input.send(Input::End).await;
    }

    #[test]
    fn session_setup_rpcs_get_longer_timeout() {
        assert_eq!(rpc_timeout("session/new"), Duration::from_secs(60));
        assert_eq!(rpc_timeout("session/load"), Duration::from_secs(60));
        assert_eq!(rpc_timeout("initialize"), Duration::from_secs(20));
        assert_eq!(rpc_timeout("session/set_model"), Duration::from_secs(20));
    }

    #[tokio::test]
    async fn catalog_probe_shuts_down_agent_cleanly_after_ready() {
        let directory = tempfile::tempdir().unwrap();
        let exit_marker = directory.path().join("clean-exit");
        let program = script(
            directory.path(),
            &format!(
                r#"#!/usr/bin/env python3
import json, pathlib, sys

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        result = {{"protocolVersion": 1}}
    elif method == "session/new":
        result = {{"sessionId": "probe", "models": {{"availableModels": [{{"modelId": "m1", "name": "M1"}}]}}}}
    else:
        continue
    print(json.dumps({{"jsonrpc": "2.0", "id": msg["id"], "result": result}}), flush=True)

pathlib.Path({exit_marker:?}).write_text("eof\n")
"#
            ),
        );
        let events = probe_catalog(
            &tokio::runtime::Handle::current(),
            Provider::Antigravity,
            program,
            directory.path().into(),
            Vec::new(),
        );
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("probe emits Ready")
            .unwrap();
        match event {
            Event::Ready(catalog) => {
                assert_eq!(catalog.models.choices.len(), 1);
                assert_eq!(catalog.models.choices[0].id, "m1");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
        // The probe channel closes right after Ready rather than keeping the agent alive.
        assert!(tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("probe channel closes")
            .is_err());
        // The marker exists before the agent has written it.
        let exited = || std::fs::read_to_string(&exit_marker).is_ok_and(|text| text == "eof\n");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !exited() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(exited(), "the probed agent did not see its input close");
    }
}
