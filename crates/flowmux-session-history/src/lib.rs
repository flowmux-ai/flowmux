// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only discovery of native agent session histories.

use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

mod sqlite;

/// Parsed transcripts by path, keyed on size and mtime, so a repeated listing
/// re-reads only files that changed instead of every head and tail window.
/// Gemini's `.project_root` is read alongside its transcript and is not part
/// of the key; it is written once per project.
struct Parsed {
    modified: SystemTime,
    len: u64,
    session: Option<HistorySession>,
}

static PARSED: LazyLock<Mutex<HashMap<PathBuf, Parsed>>> = LazyLock::new(Default::default);

#[cfg(test)]
static PARSED_PATHS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn parsed_sessions(root: &Path, paths: Vec<PathBuf>, agent: SessionAgent) -> Vec<HistorySession> {
    let stamped: Vec<_> = paths
        .into_iter()
        .filter_map(|path| {
            let meta = fs::metadata(&path).ok()?;
            Some((path, meta.modified().ok()?, meta.len()))
        })
        .collect();
    let seen: std::collections::HashSet<&Path> =
        stamped.iter().map(|(path, _, _)| path.as_path()).collect();
    let mut sessions = Vec::new();
    let mut misses = Vec::new();
    {
        let mut cache = PARSED.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|path, _| !path.starts_with(root) || seen.contains(path.as_path()));
        for (path, modified, len) in &stamped {
            match cache.get(path) {
                Some(parsed) if parsed.modified == *modified && parsed.len == *len => {
                    sessions.extend(parsed.session.clone());
                }
                _ => misses.push((path.clone(), *modified, *len)),
            }
        }
    }
    let mut fresh = Vec::new();
    for (path, modified, len) in misses {
        #[cfg(test)]
        PARSED_PATHS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(path.clone());
        if let Ok(session) = session(path.clone(), agent) {
            sessions.extend(session.clone());
            fresh.push((
                path,
                Parsed {
                    modified,
                    len,
                    session,
                },
            ));
        }
    }
    if !fresh.is_empty() {
        PARSED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(fresh);
    }
    sessions
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionAgent {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
    Cline,
    Gemini,
}

impl SessionAgent {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "claude" | "claude code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "opencode" => Some(Self::OpenCode),
            "agy" | "antigravity" => Some(Self::Antigravity),
            "cline" => Some(Self::Cline),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity",
            Self::Cline => "Cline",
            Self::Gemini => "Gemini",
        }
    }

    /// `(command, flag, suffix)` of the native resume command line:
    /// `<command> <flag> <session id> <suffix…>`. Callers validate the id.
    pub fn resume_parts(self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Self::Claude => ("claude", "--resume", &[]),
            Self::Codex => ("codex", "resume", &[]),
            Self::OpenCode => ("opencode", "--session", &[]),
            Self::Antigravity => ("agy", "--conversation", &[]),
            Self::Cline => ("cline", "--id", &["--tui"]),
            Self::Gemini => ("gemini", "--resume", &[]),
        }
    }

    /// Flag or subcommand that forks a session, for CLIs with a verified
    /// external fork.
    pub fn fork_flag(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("--fork-session"),
            Self::Codex => Some("fork"),
            Self::OpenCode => Some("--fork"),
            Self::Antigravity | Self::Cline | Self::Gemini => None,
        }
    }

    pub fn home_variables(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["HOME", "CLAUDE_CONFIG_DIR"],
            Self::Codex => &["HOME", "CODEX_HOME"],
            Self::OpenCode => &[
                "HOME",
                "XDG_DATA_HOME",
                "XDG_CONFIG_HOME",
                "XDG_STATE_HOME",
                "XDG_CACHE_HOME",
                "OPENCODE_CONFIG",
                "OPENCODE_CONFIG_DIR",
                "OPENCODE_TUI_CONFIG",
            ],
            Self::Antigravity => &["HOME"],
            Self::Cline => &[
                "HOME",
                "CLINE_DIR",
                "CLINE_DATA_DIR",
                "CLINE_DB_DATA_DIR",
                "CLINE_SESSION_DATA_DIR",
            ],
            Self::Gemini => &["HOME", "GEMINI_CLI_HOME"],
        }
    }

    /// [`Self::history_home`] for this process's environment.
    pub fn env_history_home(self) -> Option<PathBuf> {
        self.history_home(|key| std::env::var_os(key).map(PathBuf::from))
    }

    pub fn history_home(self, value: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
        let home = || value("HOME");
        match self {
            Self::Claude => {
                value("CLAUDE_CONFIG_DIR").or_else(|| home().map(|p| p.join(".claude")))
            }
            Self::Codex => value("CODEX_HOME").or_else(|| home().map(|p| p.join(".codex"))),
            Self::OpenCode => value("XDG_DATA_HOME")
                .or_else(|| home().map(|p| p.join(".local/share")))
                .map(|p| p.join("opencode")),
            Self::Antigravity => home().map(|p| p.join(".gemini/antigravity-cli")),
            Self::Cline => value("CLINE_DB_DATA_DIR").or_else(|| {
                value("CLINE_DATA_DIR")
                    .or_else(|| {
                        value("CLINE_DIR")
                            .map(|p| p.join("data"))
                            .or_else(|| cline_default_data_dir(home()))
                    })
                    .map(|p| p.join("db"))
            }),
            Self::Gemini => value("GEMINI_CLI_HOME")
                .or_else(home)
                .map(|p| p.join(".gemini")),
        }
    }
}

/// Cline CLI builds differ in their default data root: upstream uses
/// `~/.cline` while the SR build uses `~/.cline-sr`. Prefer the root whose
/// `sessions.db` exists, breaking ties by the newest store modification time.
/// When neither store exists, keep the upstream default.
fn cline_default_data_dir(home: Option<PathBuf>) -> Option<PathBuf> {
    let home = home?;
    let data_dir = |root: &str| home.join(root).join("data");
    let store_time = |root: &str| {
        fs::metadata(data_dir(root).join("db").join("sessions.db"))
            .and_then(|m| m.modified())
            .ok()
    };
    let (upstream, sr) = (".cline", ".cline-sr");
    match (store_time(upstream), store_time(sr)) {
        (None, None) | (Some(_), None) => Some(data_dir(upstream)),
        (None, Some(_)) => Some(data_dir(sr)),
        (Some(upstream_time), Some(sr_time)) => Some(data_dir(if upstream_time >= sr_time {
            upstream
        } else {
            sr
        })),
    }
}
/// Whether `id` is a Cline identity `cline --id` can actually resume.
/// Cline CLI session ids are `<millis>_<suffix>` rows in `sessions.db`;
/// `conv_…` values are client conversation ids that the CLI rejects with
/// "Session not found", so they must never become resume commands.
pub fn valid_cline_resume_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && !id.starts_with("conv_")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

#[derive(Clone, Debug)]
pub struct HistorySession {
    pub agent: SessionAgent,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub cwd: PathBuf,
    pub modified: SystemTime,
    pub path: PathBuf,
}

impl HistorySession {
    /// Only validated native IDs can become terminal input; transcript text never can.
    pub fn resume_command(&self) -> io::Result<String> {
        self.agent.resume_command(&self.id)
    }
}

impl SessionAgent {
    pub fn resume_command(self, id: &str) -> io::Result<String> {
        let id = match self {
            SessionAgent::OpenCode => {
                if !id.starts_with("ses_")
                    || id.len() > 128
                    || id.len() <= 4
                    || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                {
                    return Err(invalid("Invalid OpenCode session ID"));
                }
                id.to_owned()
            }
            // Cline CLI session IDs are `<millis>_<suffix>`, not UUIDs and not
            // `conv_…` conversation ids. Keep the identifier conservative so it
            // can never inject shell input through the resumed terminal.
            SessionAgent::Cline => {
                if !valid_cline_resume_id(id) {
                    return Err(invalid("Invalid Cline session ID"));
                }
                id.to_owned()
            }
            _ => uuid::Uuid::parse_str(id)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid session ID"))?
                .to_string(),
        };
        let (command, flag, suffix) = self.resume_parts();
        Ok([command, flag, &id]
            .into_iter()
            .chain(suffix.iter().copied())
            .collect::<Vec<_>>()
            .join(" "))
    }
}

impl HistorySession {
    /// Explicit source selection only. Interactive-only branching is not safe to
    /// send into the source pane, so unsupported providers remain disabled.
    pub fn fork_command(&self) -> io::Result<String> {
        let resume = self.resume_command()?;
        let Some(fork) = self.agent.fork_flag() else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This agent does not expose a verified external fork command",
            ));
        };
        Ok(if self.agent == SessionAgent::Codex {
            // `codex fork <id>` is a subcommand, not a flag on resume.
            format!(
                "codex {fork} {}",
                uuid::Uuid::parse_str(&self.id).map_err(io::Error::other)?
            )
        } else {
            format!("{resume} {fork}")
        })
    }

    /// Read only an explicit native fork field. Parent/subagent IDs and copied
    /// conversation messages are not evidence of a fork. Codex thread IDs differ
    /// from session-tree IDs; `id` and `forked_from_id` are the matching pair.
    pub fn fork_parent(&self) -> io::Result<Option<String>> {
        if self.agent != SessionAgent::Codex {
            return Ok(None);
        }
        let (head, _) = read_window(&self.path, 256 * 1024, false)?;
        for record in records(&head) {
            if record["type"] != "session_meta" {
                continue;
            }
            let meta = &record["payload"];
            if meta["id"].as_str() != Some(self.id.as_str())
                || meta["source"].is_object()
                || meta["thread_source"].is_object()
                || meta["thread_source"] == "subagent"
            {
                return Ok(None);
            }
            return meta["forked_from_id"]
                .as_str()
                .map(|id| {
                    uuid::Uuid::parse_str(id)
                        .map(|id| id.to_string())
                        .map_err(io::Error::other)
                })
                .transpose();
        }
        Ok(None)
    }

    pub fn preview(&self) -> io::Result<String> {
        if matches!(
            self.agent,
            SessionAgent::OpenCode | SessionAgent::Antigravity | SessionAgent::Cline
        ) {
            return sqlite::preview(self);
        }
        // ponytail: bound GTK preview memory to the latest 2 MiB; use paged
        // transcript loading if browsing older messages becomes necessary.
        let (bytes, partial) = read_window(&self.path, 2 * 1024 * 1024, true)?;
        let mut text = if partial {
            "Earlier content omitted; showing the latest part of this session.\n\n".to_string()
        } else {
            String::new()
        };
        let header = text.len();
        let gemini = self.agent == SessionAgent::Gemini;
        // Gemini re-appends its latest message under the same `id` as it gains tool calls.
        let mut latest = (String::new(), header);
        for record in records(&bytes) {
            let nested = gemini
                .then(|| record["$set"]["messages"].as_array())
                .flatten();
            if nested.is_some() {
                // Gemini replaces its whole history with `$set.messages` on resume.
                // ponytail: `$rewindTo` is ignored, so rewound messages stay visible;
                // track message IDs here if that becomes confusing.
                text.truncate(header);
            }
            for record in nested.into_iter().flatten().chain([&record]) {
                if let Some((role, message)) = message(record, self.agent) {
                    if let Some(id) = record["id"].as_str().filter(|_| gemini) {
                        if id == latest.0 {
                            text.truncate(latest.1);
                        }
                        latest = (id.to_owned(), text.len());
                    }
                    text.push_str(role);
                    text.push('\n');
                    text.push_str(&message);
                    text.push_str("\n\n");
                }
            }
        }
        if text.is_empty() {
            text.push_str("No readable conversation messages in this session.");
        }
        Ok(text)
    }
}

/// One message of a saved conversation, as a chat shows it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryMessage {
    pub user: bool,
    pub text: String,
    /// The agent's ID of the message, such as Claude's `uuid`; a chat rewinds or forks there.
    pub id: Option<String>,
    /// When it was sent, in Unix milliseconds.
    pub at: Option<i64>,
}

impl HistorySession {
    /// The conversation's user and assistant messages, oldest first, from the latest
    /// `limit` bytes of its transcript; the flag says earlier ones were left out. Tool calls,
    /// reasoning and runtime context are left out, as in the preview. Agents that keep their
    /// history in a database give none.
    pub fn messages(&self, limit: usize) -> io::Result<(Vec<HistoryMessage>, bool)> {
        if !matches!(
            self.agent,
            SessionAgent::Claude | SessionAgent::Codex | SessionAgent::Gemini
        ) {
            return Ok((Vec::new(), false));
        }
        let (bytes, partial) = read_window(&self.path, limit, true)?;
        let gemini = self.agent == SessionAgent::Gemini;
        let mut messages: Vec<HistoryMessage> = Vec::new();
        for record in records(&bytes) {
            let nested = gemini
                .then(|| record["$set"]["messages"].as_array())
                .flatten();
            if nested.is_some() {
                messages.clear();
            }
            for record in nested.into_iter().flatten().chain([&record]) {
                let Some((role, text)) = message(record, self.agent) else {
                    continue;
                };
                let id = record["uuid"]
                    .as_str()
                    .or_else(|| record["id"].as_str())
                    .map(str::to_owned);
                // Gemini re-appends its latest message under the same `id` as it grows.
                if gemini && id.is_some() && messages.last().is_some_and(|last| last.id == id) {
                    messages.pop();
                }
                let at = record["timestamp"]
                    .as_str()
                    .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                    .map(|at| at.timestamp_millis());
                messages.push(HistoryMessage {
                    user: role == "You",
                    text,
                    id,
                    at,
                });
            }
        }
        Ok((messages, partial))
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Read complete JSONL records without allocating in proportion to file size.
fn read_window(path: &Path, limit: usize, tail: bool) -> io::Result<(Vec<u8>, bool)> {
    let mut file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Session transcript is not a regular file"));
    }
    let len = file.metadata()?.len();
    let partial = len > limit as u64;
    if tail && partial {
        file.seek(SeekFrom::Start(len - limit as u64))?;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    if tail && partial {
        let end = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        bytes.drain(..end);
    }
    Ok((bytes, partial))
}

fn records(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn short(text: &str) -> String {
    clean(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect()
}

fn content_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return clean(text);
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str()? {
            "text" | "input_text" | "output_text" => block["text"].as_str().map(clean),
            "image" | "input_image" => Some("[Image]".into()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn message(record: &Value, agent: SessionAgent) -> Option<(&'static str, String)> {
    let body = match agent {
        SessionAgent::Claude => {
            if record["isSidechain"] == true || record["isMeta"] == true {
                return None;
            }
            &record["message"]
        }
        SessionAgent::Codex => {
            if record["type"] != "response_item" || record["payload"]["type"] != "message" {
                return None;
            }
            &record["payload"]
        }
        SessionAgent::Gemini => {
            let role = match record["type"].as_str()? {
                "user" => "You",
                "gemini" => "Assistant",
                _ => return None,
            };
            // Parts carry `text` without a `type`; tool data is omitted.
            let text = match &record["content"] {
                Value::String(text) => clean(text),
                parts => parts
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| {
                        part["text"]
                            .as_str()
                            .map(clean)
                            .or_else(|| part.get("inlineData").map(|_| "[Image]".into()))
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            let start = text.trim_start();
            if start.is_empty()
                || start.starts_with("<session_context>")
                || start.starts_with("<hook_context>")
            {
                return None;
            }
            return Some((role, text));
        }
        _ => return None,
    };
    let role = match body["role"].as_str()? {
        "user" => "You",
        "assistant" => "Assistant",
        _ => return None,
    };
    let text = content_text(&body["content"]);
    // Runtime context records are not user conversation or useful summaries.
    if text.is_empty()
        || text.starts_with("# AGENTS.md instructions")
        || text.starts_with("<environment_context>")
        || text.starts_with("<system-reminder>")
        || (agent == SessionAgent::Claude
            && role == "You"
            && [
                "<command-name>",
                "<command-message>",
                "<command-args>",
                "<local-command-stdout>",
                "<local-command-stderr>",
            ]
            .iter()
            .any(|tag| text.trim_start().starts_with(tag)))
    {
        return None;
    }
    Some((role, text))
}

pub fn session(path: PathBuf, agent: SessionAgent) -> io::Result<Option<HistorySession>> {
    let (head, partial) = read_window(&path, 256 * 1024, false)?;
    let mut id = None;
    let mut cwd = None;
    let mut title = String::new();
    let mut summary = String::new();
    let tail = if partial {
        read_window(&path, 128 * 1024, true)?.0
    } else {
        Vec::new()
    };
    for record in records(&head).chain(records(&tail)) {
        match agent {
            SessionAgent::Codex if record["type"] == "session_meta" => {
                let meta = &record["payload"];
                if meta["source"].is_object()
                    || meta["thread_source"].is_object()
                    || meta["thread_source"] == "subagent"
                {
                    return Ok(None);
                }
                id = meta["id"]
                    .as_str()
                    .or_else(|| meta["session_id"].as_str())
                    .map(str::to_owned);
                cwd = meta["cwd"].as_str().map(PathBuf::from);
            }
            SessionAgent::Claude => {
                if record["isSidechain"] == true {
                    return Ok(None);
                }
                if id.is_none() {
                    id = record["sessionId"].as_str().map(str::to_owned);
                }
                if cwd.is_none() {
                    cwd = record["cwd"].as_str().map(PathBuf::from);
                }
                for key in ["summary", "customTitle", "aiTitle"] {
                    if let Some(value) = record[key].as_str().filter(|s| !s.trim().is_empty()) {
                        title = short(value);
                    }
                }
            }
            SessionAgent::Gemini => {
                if record["kind"].as_str().is_some_and(|kind| kind != "main") {
                    return Ok(None);
                }
                if id.is_none() {
                    id = record["sessionId"].as_str().map(str::to_owned);
                }
                // Appended as `$set.summary`; rewritten transcripts keep it in the header.
                if let Some(value) = record["$set"]["summary"]
                    .as_str()
                    .or_else(|| record["summary"].as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    title = short(value);
                }
            }
            _ => {}
        }
        // Gemini's `$set.messages` holds its history so far.
        let nested = (agent == SessionAgent::Gemini)
            .then(|| record["$set"]["messages"].as_array())
            .flatten();
        for record in nested.into_iter().flatten().chain([&record]) {
            if let Some((role, text)) = message(record, agent) {
                if title.is_empty() && role == "You" {
                    title = short(&text);
                }
                summary = short(&text);
            }
        }
    }
    if agent == SessionAgent::Gemini {
        // Every launch records a context-only transcript; Gemini cannot resume those.
        if summary.is_empty() {
            return Ok(None);
        }
        // Gemini keeps the project directory beside `chats/`, not in the transcript.
        cwd = path
            .parent()
            .and_then(Path::parent)
            .and_then(|project| read_window(&project.join(".project_root"), 4096, false).ok())
            .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
            .map(|root| PathBuf::from(root.trim()))
            .filter(|root| root.is_absolute());
    }
    let Some(id) = id
        .and_then(|id| uuid::Uuid::parse_str(&id).ok())
        .map(|id| id.to_string())
    else {
        return Ok(None);
    };
    let Some(cwd) = cwd else {
        return Ok(None);
    };
    if title.is_empty() {
        title = id.clone();
    }
    Ok(Some(HistorySession {
        agent,
        id,
        title,
        summary,
        cwd,
        modified: fs::metadata(&path)?.modified()?,
        path,
    }))
}

/// Discover only native top-level sessions, never archives or subagent logs.
/// Call on a worker thread. A missing store is a valid empty history.
pub fn list_sessions(agent: SessionAgent, home: &Path) -> io::Result<Vec<HistorySession>> {
    if matches!(
        agent,
        SessionAgent::OpenCode | SessionAgent::Antigravity | SessionAgent::Cline
    ) {
        return sqlite::list_sessions(agent, home);
    }
    let root = home.join(match agent {
        SessionAgent::Claude => "projects",
        SessionAgent::Codex => "sessions",
        // `tmp/<project>/chats/session-*.jsonl`
        SessionAgent::Gemini => "tmp",
        _ => unreachable!(),
    });
    let mut paths = Vec::new();
    collect(
        &root,
        match agent {
            SessionAgent::Codex => 3,
            SessionAgent::Gemini => 2,
            _ => 1,
        },
        &mut paths,
    )?;
    if agent == SessionAgent::Gemini {
        paths.retain(|path| {
            path.parent().is_some_and(|dir| dir.ends_with("chats"))
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("session-"))
        });
    }
    let mut sessions = HashMap::new();
    for item in parsed_sessions(&root, paths, agent) {
        let existing = sessions
            .entry(item.id.clone())
            .or_insert_with(|| item.clone());
        if item.modified > existing.modified {
            *existing = item;
        }
    }
    if agent == SessionAgent::Codex {
        // The append-only index holds user-assigned names; the last entry wins.
        if let Ok((bytes, _)) =
            read_window(&home.join("session_index.jsonl"), 4 * 1024 * 1024, true)
        {
            for entry in records(&bytes) {
                if let (Some(id), Some(title)) =
                    (entry["id"].as_str(), entry["thread_name"].as_str())
                {
                    if let Some(item) = sessions.get_mut(id) {
                        if !title.trim().is_empty() {
                            item.title = short(title);
                        }
                    }
                }
            }
        }
    }
    let mut sessions: Vec<_> = sessions.into_values().collect();
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
    Ok(sessions)
}

/// Thread name in a terminal tab title that Codex set. Once a thread has a
/// name the title reads `<thread name> | <project>`, behind a spinner while
/// working.
pub fn codex_title_thread(title: &str) -> Option<&str> {
    let name = title.rsplit_once(" | ")?.0;
    Some(name.trim_matches(|c: char| c.is_whitespace() || ('\u{2800}'..='\u{28ff}').contains(&c)))
}

/// Whether two paths name one directory; a shell reports the path it was
/// given, Codex the resolved one.
pub fn same_directory(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Codex sessions with their current thread names, oldest first.
pub fn codex_thread_names(home: &Path) -> Vec<(String, String)> {
    let index = read_window(&home.join("session_index.jsonl"), 4 * 1024 * 1024, true);
    let mut names: Vec<(String, String)> =
        records(&index.map(|(bytes, _)| bytes).unwrap_or_default())
            .filter_map(|entry| {
                let id = entry["id"].as_str()?.to_owned();
                Some((id, entry["thread_name"].as_str()?.trim().to_owned()))
            })
            .collect();
    // Append-only: the last entry of a session holds its current name.
    let mut seen = std::collections::HashSet::new();
    names.reverse();
    names.retain(|(id, _)| seen.insert(id.clone()));
    names.reverse();
    names
}

/// Directory a Codex session was started in.
pub fn codex_session_cwd(home: &Path, id: &str) -> Option<PathBuf> {
    codex_session_start_cwd(home, id, None)
}

/// A native root SessionStart can precede persistence. Existing child or invalid
/// transcripts must never fall back to the hook's directory.
pub fn codex_session_start_cwd(home: &Path, id: &str, cwd: Option<PathBuf>) -> Option<PathBuf> {
    let mut paths = Vec::new();
    collect(&home.join("sessions"), 3, &mut paths).ok()?;
    let suffix = format!("{id}.jsonl");
    let Some(path) = paths
        .into_iter()
        .find(|path| path.to_string_lossy().ends_with(&suffix))
    else {
        return cwd.filter(|cwd| cwd.is_absolute());
    };
    Some(session(path, SessionAgent::Codex).ok()??.cwd)
}

/// Codex session behind a terminal tab title that Codex set: the newest
/// session with the title's thread name that was started in `cwd`.
pub fn codex_session_for_title(home: &Path, title: &str, cwd: &Path) -> Option<String> {
    let name = codex_title_thread(title)?;
    let mut names = codex_thread_names(home);
    names.retain(|(_, known)| known == name);
    names
        .into_iter()
        .rev()
        .find_map(|(id, _)| same_directory(&codex_session_cwd(home, &id)?, cwd).then_some(id))
}

fn collect(directory: &Path, depth: usize, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            collect(&path, depth - 1, paths)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            paths.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn unchanged_transcripts_are_served_from_the_parse_cache() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/11/02");
        fs::create_dir_all(&day).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let path = day.join(format!("rollout-{id}.jsonl"));
        let meta = serde_json::json!({"type":"session_meta","payload":{
            "id":id,"source":"cli","cwd":home.path()
        }})
        .to_string();
        fs::write(&path, format!("{meta}\n")).unwrap();
        let parses = || {
            PARSED_PATHS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|parsed| **parsed == path)
                .count()
        };
        let first = list_sessions(SessionAgent::Codex, home.path()).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(parses(), 1);
        assert_eq!(
            list_sessions(SessionAgent::Codex, home.path())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(parses(), 1, "an unchanged transcript must not be re-read");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, format!("{meta}\n{meta}\n")).unwrap();
        let again = list_sessions(SessionAgent::Codex, home.path()).unwrap();
        assert_eq!(parses(), 2, "a changed transcript is parsed again");
        assert!(again[0].modified > first[0].modified);
        fs::remove_file(&path).unwrap();
        assert!(list_sessions(SessionAgent::Codex, home.path())
            .unwrap()
            .is_empty());
        assert!(!PARSED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&path));
    }

    #[test]
    fn native_history_directories_follow_override_precedence() {
        let mut env = std::collections::HashMap::from([("HOME", PathBuf::from("/home/test"))]);
        for (agent, path) in [
            (SessionAgent::OpenCode, "/home/test/.local/share/opencode"),
            (
                SessionAgent::Antigravity,
                "/home/test/.gemini/antigravity-cli",
            ),
            (SessionAgent::Cline, "/home/test/.cline/data/db"),
            (SessionAgent::Gemini, "/home/test/.gemini"),
        ] {
            assert_eq!(
                agent.history_home(|key| env.get(key).cloned()),
                Some(path.into())
            );
        }
        env.insert("XDG_DATA_HOME", "/custom/data".into());
        assert_eq!(
            SessionAgent::OpenCode.history_home(|key| env.get(key).cloned()),
            Some("/custom/data/opencode".into())
        );
        for (key, value, expected) in [
            ("CLINE_DIR", "/config", "/config/data/db"),
            ("CLINE_DATA_DIR", "/data", "/data/db"),
            ("CLINE_DB_DATA_DIR", "/database", "/database"),
        ] {
            env.insert(key, value.into());
            assert_eq!(
                SessionAgent::Cline.history_home(|key| env.get(key).cloned()),
                Some(expected.into())
            );
        }
    }

    #[test]
    fn cline_history_picks_the_newest_existing_default_store() {
        let home = tempfile::tempdir().unwrap();
        let no_overrides = |key: &str| (key == "HOME").then(|| home.path().to_path_buf());
        let default = |root: &str| {
            let dir = home.path().join(root).join("data").join("db");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("sessions.db"), b"x").unwrap();
        };
        // Neither store exists: keep the upstream default.
        assert_eq!(
            SessionAgent::Cline.history_home(no_overrides),
            Some(home.path().join(".cline").join("data").join("db"))
        );
        default(".cline-sr");
        assert_eq!(
            SessionAgent::Cline.history_home(no_overrides),
            Some(home.path().join(".cline-sr").join("data").join("db"))
        );
        // A newer upstream store wins the default back.
        std::thread::sleep(std::time::Duration::from_millis(20));
        default(".cline");
        assert_eq!(
            SessionAgent::Cline.history_home(no_overrides),
            Some(home.path().join(".cline").join("data").join("db"))
        );
    }

    #[test]
    fn cline_resume_accepts_native_ids_and_rejects_unsafe_text() {
        let base = || HistorySession {
            agent: SessionAgent::Cline,
            id: String::new(),
            title: String::new(),
            summary: String::new(),
            cwd: PathBuf::from("/repo"),
            modified: SystemTime::now(),
            path: "/unused".into(),
        };
        let mut session = base();
        session.id = "1794909262241_3rtal".into();
        assert_eq!(
            session.resume_command().unwrap(),
            "cline --id 1794909262241_3rtal --tui"
        );
        // `conv_…` ids are client conversation ids; `cline --id` cannot
        // resolve them, so they must never become resume commands.
        session.id = "conv_1794890971292_cdmi3t2".into();
        assert!(session.resume_command().is_err());
        let long = "x".repeat(129);
        for id in [
            "",
            "-flag",
            "a;id",
            "a b",
            "a\nb",
            "a$(b)",
            "a..b",
            long.as_str(),
        ] {
            session.id = id.to_string();
            assert!(
                session.resume_command().is_err(),
                "id {id:?} must be invalid"
            );
        }
    }

    use super::*;
    use serde_json::json;

    const ID: &str = "12345678-1234-4234-8234-123456789abc";
    fn write(path: &Path, values: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = values
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(path, format!("{text}\n")).unwrap();
    }

    #[test]
    fn codex_start_directory_fallback_never_accepts_existing_child_transcripts() {
        let home = tempfile::tempdir().unwrap();
        let cwd = Some(home.path().join("work/app"));
        assert_eq!(codex_session_cwd(home.path(), ID), None);
        assert_eq!(codex_session_start_cwd(home.path(), ID, cwd.clone()), cwd);
        assert_eq!(
            codex_session_start_cwd(home.path(), ID, Some("relative".into())),
            None
        );
        let path = home
            .path()
            .join(format!("sessions/2026/10/15/rollout-{ID}.jsonl"));
        write(
            &path,
            &[
                json!({"type":"session_meta","payload":{"id":ID,"cwd":cwd,"source":{"subagent":{}}}}),
            ],
        );
        assert_eq!(codex_session_start_cwd(home.path(), ID, cwd.clone()), None);
        write(
            &path,
            &[
                json!({"type":"session_meta","payload":{"id":ID,"cwd":home.path().join("original"),"source":"cli"}}),
            ],
        );
        assert_eq!(
            codex_session_start_cwd(home.path(), ID, cwd),
            Some(home.path().join("original"))
        );
    }

    #[test]
    fn codex_session_for_title_matches_current_name_and_directory() {
        const OTHER: &str = "22222222-2222-4222-8222-222222222222";
        const RENAMED: &str = "33333333-3333-4333-8333-333333333333";
        let home = tempfile::tempdir().unwrap();
        for (id, cwd) in [
            (ID, "/work/app"),
            (OTHER, "/work/other"),
            (RENAMED, "/work/app"),
        ] {
            write(
                &home.path().join(format!(
                    "sessions/2026/10/02/rollout-2026-10-02T12-00-00-{id}.jsonl"
                )),
                &[json!({"type":"session_meta","payload":{"id":id,"cwd":cwd,"source":"cli"}})],
            );
        }
        write(
            &home.path().join("session_index.jsonl"),
            &[
                json!({"id":RENAMED,"thread_name":"한글 작업"}),
                json!({"id":ID,"thread_name":"한글 작업"}),
                json!({"id":OTHER,"thread_name":"한글 작업"}),
                json!({"id":RENAMED,"thread_name":"Renamed"}),
            ],
        );
        let find =
            |title: &str, cwd: &str| codex_session_for_title(home.path(), title, Path::new(cwd));

        assert_eq!(find("한글 작업 | app", "/work/app").as_deref(), Some(ID));
        assert_eq!(find("⠋ 한글 작업 | app", "/work/app").as_deref(), Some(ID));
        assert_eq!(
            find("한글 작업 | other", "/work/other").as_deref(),
            Some(OTHER)
        );
        assert_eq!(find("Renamed | app", "/work/app").as_deref(), Some(RENAMED));
        assert_eq!(find("한글 작업 | app", "/work/elsewhere"), None);
        assert_eq!(find("한글 작업", "/work/app"), None);
        assert_eq!(find("app", "/work/app"), None);

        let names = codex_thread_names(home.path());
        assert_eq!(names.last().unwrap(), &(RENAMED.into(), "Renamed".into()));
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn codex_names_unicode_preview_and_native_command() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("sessions/2026/09/16/rollout.jsonl");
        write(
            &path,
            &[
                json!({"type":"session_meta","payload":{"id":ID,"cwd":"/한글 path","source":"cli"}}),
                json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"hidden instructions"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"한글 질문 🦀"},{"type":"input_image"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"답변\n두 번째 줄"}]}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":"duplicate"}}),
            ],
        );
        write(
            &home.path().join("session_index.jsonl"),
            &[
                json!({"id":ID,"thread_name":"Old"}),
                json!({"id":ID,"thread_name":"새 이름"}),
            ],
        );
        let items = list_sessions(SessionAgent::Codex, home.path()).unwrap();
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item.title, "새 이름");
        assert_eq!(item.summary, "답변 두 번째 줄");
        assert_eq!(item.cwd, Path::new("/한글 path"));
        assert_eq!(item.resume_command().unwrap(), format!("codex resume {ID}"));
        assert_eq!(
            item.preview().unwrap(),
            "You\n한글 질문 🦀\n[Image]\n\nAssistant\n답변\n두 번째 줄\n\n"
        );
        let mut invalid = item.clone();
        for id in [
            "",
            "--last",
            "abc\r/quit",
            "$(touch /tmp/injected)",
            "../../../other",
        ] {
            invalid.id = id.into();
            assert!(invalid.resume_command().is_err());
        }
    }

    #[test]
    fn gemini_reads_project_root_native_summary_and_resumed_history() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("tmp/proj");
        let context =
            json!({"id":"c","type":"user","content":[{"text":"<session_context>\nhidden"}]});
        let question = json!({"id":"q","type":"user","content":[{"text":"한글 질문 🦀"},{"inlineData":{"mimeType":"image/png"}}]});
        let answer =
            json!({"id":"a","type":"gemini","content":"답변","thoughts":[{"subject":"private"}]});
        write(
            &project.join("chats/session-2026-10-02T01-38-12345678.jsonl"),
            &[
                json!({"sessionId":ID,"startTime":"2026-10-02T01:38:53.141Z","kind":"main"}),
                json!({"$set":{"messages":[context.clone()]}}),
                question.clone(),
                json!({"$set":{"lastUpdated":"2026-10-02T01:38:53.649Z"}}),
                answer.clone(),
                // The latest message is appended again as it gains tool calls.
                json!({"id":"a","type":"gemini","content":"답변","toolCalls":[{"name":"edit"}]}),
                // A resume rewrites the history so far, then appends.
                json!({"$set":{"messages":[context.clone(), question.clone(), answer]}}),
                json!({"id":"i","type":"info","content":"hidden notice"}),
                json!({"id":"q2","type":"user","content":[{"text":"second"}]}),
                json!({"id":"a2","type":"gemini","content":"둘째 답"}),
                json!({"id":"a2","type":"gemini","content":"둘째 답변","toolCalls":[{"name":"edit"}]}),
                json!({"$set":{"summary":"Native summary"}}),
            ],
        );
        let root = home.path().join("한글 path");
        fs::write(
            project.join(".project_root"),
            format!("{}\n", root.display()),
        )
        .unwrap();
        write(
            &project.join("chats/session-2026-10-02T01-39-23456789.jsonl"),
            &[
                json!({"sessionId":"23456789-1234-4234-8234-123456789abc","kind":"subagent"}),
                json!({"id":"q","type":"user","content":[{"text":"child"}]}),
            ],
        );
        write(
            &project.join("chats/session-2026-10-02T01-44-56789abc.jsonl"),
            &[
                json!({"sessionId":"56789abc-1234-4234-8234-123456789abc","kind":"main"}),
                json!({"$set":{"messages":[context]}}),
            ],
        );
        // Not a session transcript, and a project without a recorded directory.
        write(
            &project.join("logs/session-other.jsonl"),
            &[json!({"sessionId":"3456789a-1234-4234-8234-123456789abc","kind":"main"})],
        );
        write(
            &home.path().join("tmp/rootless/chats/session-x.jsonl"),
            &[
                json!({"sessionId":"456789ab-1234-4234-8234-123456789abc","kind":"main"}),
                question,
            ],
        );
        let items = list_sessions(SessionAgent::Gemini, home.path()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Native summary");
        assert_eq!(items[0].summary, "둘째 답변");
        assert_eq!(items[0].cwd, root);
        assert_eq!(
            items[0].resume_command().unwrap(),
            format!("gemini --resume {ID}")
        );
        assert_eq!(
            items[0].preview().unwrap(),
            "You\n한글 질문 🦀\n[Image]\n\nAssistant\n답변\n\nYou\nsecond\n\nAssistant\n둘째 답변\n\n"
        );
        assert!(
            list_sessions(SessionAgent::Gemini, &home.path().join("missing"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn claude_command_records_do_not_hide_the_first_prompt() {
        let home = tempfile::tempdir().unwrap();
        let values = ["<command-name>/model</command-name>\n <command-message>model</command-message>",
            "<local-command-stdout>Set model to opus</local-command-stdout>", "real question"]
            .map(|content| json!({"type":"user","sessionId":ID,"cwd":"/repo","message":{"role":"user","content":content}}));
        write(&home.path().join("projects/-repo/session.jsonl"), &values);
        let items = list_sessions(SessionAgent::Claude, home.path()).unwrap();
        assert_eq!(items[0].title, "real question");
        assert_eq!(items[0].preview().unwrap(), "You\nreal question\n\n");
    }

    #[test]
    fn claude_filters_tools_children_and_accepts_string_and_block_content() {
        let home = tempfile::tempdir().unwrap();
        let values = [
            json!({"type":"user","sessionId":ID,"cwd":"/repo","message":{"role":"user","content":"question"}}),
            json!({"type":"user","sessionId":ID,"message":{"role":"user","content":[{"type":"tool_result","content":"secret tool output"}]}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"answer\u{1b}[31m"}]}}),
            json!({"type":"custom-title","customTitle":"Title","sessionId":ID}),
        ];
        write(&home.path().join("projects/-repo/session.jsonl"), &values);
        write(
            &home.path().join("projects/-repo/subagents/child.jsonl"),
            &values,
        );
        write(
            &home.path().join("projects/-repo/child.jsonl"),
            &[
                json!({"sessionId":"23456789-1234-4234-8234-123456789abc","cwd":"/repo","isSidechain":true}),
            ],
        );
        let items = list_sessions(SessionAgent::Claude, home.path()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Title");
        assert_eq!(
            items[0].resume_command().unwrap(),
            format!("claude --resume {ID}")
        );
        assert_eq!(
            items[0].preview().unwrap(),
            "You\nquestion\n\nAssistant\nanswer[31m\n\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn malformed_missing_archived_subagent_and_symlink_inputs() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        assert!(list_sessions(SessionAgent::Codex, home.path())
            .unwrap()
            .is_empty());
        let values =
            [json!({"type":"session_meta","payload":{"id":ID,"cwd":"/repo","source":"cli"}})];
        write(&home.path().join("archived_sessions/old.jsonl"), &values);
        write(
            &home.path().join("sessions/child.jsonl"),
            &[
                json!({"type":"session_meta","payload":{"id":ID,"cwd":"/repo","source":{"subagent":{}}}}),
            ],
        );
        fs::write(
            home.path().join("sessions/broken.jsonl"),
            b"{bad}\n\xff\xfe\n{\"partial\"",
        )
        .unwrap();
        symlink(
            home.path().join("archived_sessions/old.jsonl"),
            home.path().join("sessions/link.jsonl"),
        )
        .unwrap();
        assert!(list_sessions(SessionAgent::Codex, home.path())
            .unwrap()
            .is_empty());
        write(&home.path().join("sessions/good.jsonl"), &values);
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(home.path().join("sessions/good.jsonl"))
            .unwrap();
        f.write_all(b"{bad}\n{\"partial\"").unwrap();
        assert_eq!(
            list_sessions(SessionAgent::Codex, home.path())
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn large_records_are_bounded_and_recent_messages_survive() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("sessions/large.jsonl");
        write(
            &path,
            &[
                json!({"type":"session_meta","payload":{"id":ID,"cwd":"/repo","source":"cli"}}),
                json!({"type":"tool_output","text":"x".repeat(3 * 1024 * 1024)}),
                json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"recent"}]}}),
            ],
        );
        let items = list_sessions(SessionAgent::Codex, home.path()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].summary, "recent");
        let preview = items[0].preview().unwrap();
        assert!(preview.starts_with("Earlier content omitted"));
        assert!(preview.ends_with("Assistant\nrecent\n\n"));
        assert!(preview.len() < 200);
        fs::remove_file(path).unwrap();
        assert!(items[0].preview().is_err());
    }
}

#[cfg(test)]
mod messages_tests {
    use super::*;

    #[test]
    fn a_claude_conversation_keeps_its_messages_and_their_ids() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("s.jsonl");
        let id = "0b6f2a4e-1c1d-4b0e-9a8e-3f5d2c1b0a99";
        let lines = [
            serde_json::json!({"type":"user","sessionId":id,"cwd":"/w","uuid":"u1",
                "timestamp":"2026-11-01T10:00:00Z","message":{"role":"user","content":"Fix the bug"}}),
            serde_json::json!({"type":"assistant","sessionId":id,"uuid":"a1","message":{"role":"assistant",
                "content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":"Fixed."}]}}),
            // Tool results, meta records and runtime context are not conversation.
            serde_json::json!({"type":"user","sessionId":id,"uuid":"t1","message":{"role":"user",
                "content":[{"type":"tool_result","content":"ok"}]}}),
            serde_json::json!({"type":"user","sessionId":id,"isMeta":true,"uuid":"m1",
                "message":{"role":"user","content":"Caveat"}}),
            serde_json::json!({"type":"user","sessionId":id,"uuid":"u2","message":{"role":"user",
                "content":"<system-reminder>x</system-reminder>"}}),
        ];
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&path, text).unwrap();
        let session = session(path, SessionAgent::Claude).unwrap().unwrap();
        let (messages, partial) = session.messages(1024 * 1024).unwrap();
        assert!(!partial);
        assert_eq!(
            messages,
            [
                HistoryMessage {
                    user: true,
                    text: "Fix the bug".into(),
                    id: Some("u1".into()),
                    at: Some(1_793_527_200_000),
                },
                HistoryMessage {
                    user: false,
                    text: "Fixed.".into(),
                    id: Some("a1".into()),
                    at: None,
                },
            ]
        );
    }
}
