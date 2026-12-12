// SPDX-License-Identifier: GPL-3.0-or-later

use flowmux_core::SurfaceId;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKind {
    Answer,
    Reasoning,
}

/// A diff header saying the file's lines ended with CRLF before the change, which the diff's
/// lines leave out.
pub const CRLF_HEADER: &str = "# CRLF line endings";
/// A diff header saying the file's lines ended with LF before a change that brought CRLF in.
pub const LF_HEADER: &str = "# LF line endings";

/// The header of a hunk whose lines are parts of lines, as an edit of a string within a line
/// shows; every other hunk holds whole lines.
pub const PARTIAL_HUNK: &str = "@@ within lines";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub diff: String,
}

/// The id of the work row that shows the turn's plan.
pub const PLAN_ID: &str = "turn-plan";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Work {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub running: bool,
    pub failed: bool,
    pub read: bool,
    pub changes: Vec<Change>,
    pub check: Option<String>,
    /// The subagent call that ran this one. Optional so older readers still load the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Set on a subagent call: what the agent was asked, does and reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Box<Subagent>>,
}

/// A subagent run as its provider reports it. Every field may be missing in older records.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Subagent {
    /// The provider's agent type, such as `general-purpose` or `Explore`.
    pub kind: String,
    pub prompt: String,
    /// What the agent does now, while it runs.
    pub activity: String,
    /// The agent's final reply, or why it ended without one.
    pub report: String,
    pub model: String,
    pub tokens: u64,
    pub tool_uses: u64,
    pub duration_ms: u64,
    pub background: bool,
    /// Can be stopped on its own while it runs, apart from its parent's turn.
    pub stoppable: bool,
    /// Ended by a stop request rather than by finishing or failing.
    pub stopped: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub title: String,
    pub options: Vec<String>,
    /// The answer is a secret, such as a password: typed hidden and never shown or saved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// What each option means, beside its label; empty where the agent gave none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub descriptions: Vec<String>,
    /// More than one option may be chosen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Prompt {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub choices: Vec<String>,
    pub questions: Vec<Question>,
    /// The detail is Markdown, such as a plan, rather than a command or input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub markdown: bool,
    /// The choice that allows this permission request once; none for a question, a plan,
    /// or a request that cannot be allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_once: Option<usize>,
    /// The Agent Host set `allow_once` itself, so a request without one has no choice to
    /// allow it once. A request from an older Host has neither, and only its labels tell.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_marked: bool,
}

/// The tokens a turn read and wrote, and what it cost, as its agent reported them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spent {
    pub input: u64,
    pub output: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
}

/// A local check requested by the user, independent of a provider's tool reports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verification {
    pub kind: String,
    pub command: String,
    pub cwd: String,
    pub revision: Option<String>,
    pub started: i64,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub output: String,
    pub images: Option<[String; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Begin {
        prompt: String,
        /// IDs of pasted PNGs in the chat image store.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
        /// Added to the running turn instead of starting one. A field rather than a variant so
        /// older readers of the shared history still load the record.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steer: bool,
        /// When the message was sent, in Unix milliseconds; absent in older histories.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
        /// The agent began this turn itself, such as to report a background agent; `prompt`
        /// says why rather than holding a user's message.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        own: bool,
    },
    Text {
        id: String,
        kind: TextKind,
        text: String,
        append: bool,
        /// The subagent call whose agent said this; such text stays out of the answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
    },
    Work(Work),
    Prompt(Prompt),
    Resolved {
        id: String,
        label: String,
        #[serde(default)]
        answers: Vec<String>,
    },
    Finished {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        verifications: Vec<Verification>,
        status: String,
        detail: Option<String>,
        elapsed: u64,
        /// Claude's last message of the turn, where a rewind to the next turn resumes. A field
        /// so older readers still load the record.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint: Option<String>,
        /// Claude's ID of the message that began the turn, from which its file changes can be
        /// rewound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<String>,
        /// What the turn read and wrote, and what it cost, when the agent reported it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spent: Option<Spent>,
    },
    Session {
        native_id: String,
    },
}

/// The chosen label, with a note when the experimental option chose it.
pub fn resolved_label(label: &str, automatic: bool) -> String {
    if automatic {
        format!("{label} · Allowed automatically by an experimental option")
    } else {
        label.to_owned()
    }
}

/// A saved conversation's messages as a chat's history: each user message begins a turn that
/// ends with the replies after it. Claude's message IDs mark where each turn can be rewound or
/// forked; other agents' earlier turns cannot be.
pub fn imported(messages: &[crate::session_history::HistoryMessage], claude: bool) -> Vec<Record> {
    let mut records = Vec::new();
    // The open turn: its first message, for a rewind of files, and its last reply.
    let mut open: Option<(Option<String>, Option<String>)> = None;
    let finish = |records: &mut Vec<Record>, turn: Option<(Option<String>, Option<String>)>| {
        if let Some((start, checkpoint)) = turn {
            records.push(Record::Finished {
                verifications: Vec::new(),
                status: "Completed".into(),
                detail: None,
                elapsed: 0,
                checkpoint,
                start,
                spent: None,
            });
        }
    };
    for (index, message) in messages.iter().enumerate() {
        let id = message.id.clone().filter(|_| claude);
        if message.user {
            finish(&mut records, open.take());
            records.push(Record::Begin {
                prompt: message.text.clone(),
                images: Vec::new(),
                steer: false,
                at: message.at,
                own: false,
            });
            open = Some((id, None));
        } else if let Some((_, checkpoint)) = open.as_mut() {
            records.push(Record::Text {
                id: format!("imported:{index}"),
                kind: TextKind::Answer,
                text: message.text.clone(),
                append: false,
                parent: None,
            });
            if id.is_some() {
                *checkpoint = id;
            }
        }
    }
    finish(&mut records, open);
    records
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub id: SurfaceId,
    pub agent: String,
    pub cwd: PathBuf,
    pub title: String,
    pub modified: SystemTime,
    pub native_id: Option<String>,
}

#[derive(Default)]
pub struct History {
    pub native_id: Option<String>,
    pub records: Vec<Record>,
}

/// Turns a chat loads at first and with each request for earlier ones.
pub const LOADED_TURNS: usize = 100;

/// The end of a chat's history, and what its earlier turns left out hold.
#[derive(Default)]
pub struct Tail {
    pub history: History,
    /// Turns before the loaded ones.
    pub skipped: usize,
    /// Saved completions preceding the loaded page, including agent-initiated turns.
    pub skipped_completed: usize,
    /// What the turns left out read, wrote and cost.
    pub skipped_spent: Spent,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("state directory is unavailable")]
    NoStateDir,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("saved chat metadata is invalid")]
    InvalidChat,
}

// A steered message belongs to the turn already in progress.
const TURN_START: &str =
    "payload LIKE '{\"type\":\"begin\"%' AND payload NOT LIKE '%\"steer\":true%'";

pub struct Store(Connection);

pub fn lock(id: SurfaceId) -> Result<crate::InstanceLock, crate::StateError> {
    let path = flowmux_config::paths::state_dir()
        .ok_or(crate::StateError::NoStateDir)?
        .join("chat-locks")
        .join(id.to_string())
        .join("chat");
    crate::instance_lock::try_acquire_for_state(&path)
}

impl Store {
    pub fn open() -> Result<Self, Error> {
        Self::open_at(&Self::path()?)
    }

    fn path() -> Result<PathBuf, Error> {
        Ok(flowmux_config::paths::state_dir()
            .ok_or(Error::NoStateDir)?
            .join("chat-history.sqlite3"))
    }

    fn open_at(path: &Path) -> Result<Self, Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        let mut db = Connection::open(path)?;
        // Every running chat appends each streamed piece of text; one waits for another.
        db.busy_timeout(Duration::from_secs(2))?;
        // Readers of a long history then never hold off those appends. Switching
        // needs the database to itself, so an older Flowmux still holding it
        // leaves the journal as it is until next time.
        let _ = db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let schema = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        schema.execute_batch(
            "CREATE TABLE IF NOT EXISTS chats (
                id TEXT PRIMARY KEY, agent TEXT NOT NULL, cwd BLOB NOT NULL,
                title TEXT NOT NULL, modified INTEGER NOT NULL, native_id TEXT
            );
            CREATE TABLE IF NOT EXISTS chat_records (
                chat_id TEXT NOT NULL REFERENCES chats(id), payload TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS chat_records_by_chat ON chat_records(chat_id);",
        )?;
        if schema
            .prepare("SELECT settings FROM chats LIMIT 0")
            .is_err()
        {
            schema.execute_batch("ALTER TABLE chats ADD COLUMN settings TEXT")?;
        }
        if schema.prepare("SELECT usage FROM chats LIMIT 0").is_err() {
            schema.execute_batch("ALTER TABLE chats ADD COLUMN usage TEXT")?;
        }
        schema.commit()?;
        Ok(Self(db))
    }

    /// Remembers the chat's last turn settings for the next launch.
    pub fn save_settings(&self, id: SurfaceId, settings: &impl Serialize) -> Result<(), Error> {
        self.0.execute(
            "UPDATE chats SET settings = ?2 WHERE id = ?1",
            params![id.to_string(), serde_json::to_string(settings)?],
        )?;
        Ok(())
    }

    /// Remembers the agent's last context use (used, window) for the next attach.
    pub fn save_usage(&self, id: SurfaceId, usage: (u64, u64)) -> Result<(), Error> {
        self.0.execute(
            "UPDATE chats SET usage = ?2 WHERE id = ?1",
            params![id.to_string(), serde_json::to_string(&usage)?],
        )?;
        Ok(())
    }

    pub fn usage(&self, id: SurfaceId) -> Result<Option<(u64, u64)>, Error> {
        let saved: Option<Option<String>> = self
            .0
            .query_row(
                "SELECT usage FROM chats WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(saved
            .flatten()
            .map(|json| serde_json::from_str(&json))
            .transpose()?)
    }

    pub fn settings<T: serde::de::DeserializeOwned>(
        &self,
        id: SurfaceId,
    ) -> Result<Option<T>, Error> {
        let saved: Option<Option<String>> = self
            .0
            .query_row(
                "SELECT settings FROM chats WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(saved
            .flatten()
            .map(|json| serde_json::from_str(&json))
            .transpose()?)
    }

    pub fn existing() -> Result<Option<Self>, Error> {
        Self::existing_at(&Self::path()?)
    }

    fn existing_at(path: &Path) -> Result<Option<Self>, Error> {
        if !path.try_exists()? {
            return Ok(None);
        }
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_millis(150))?;
        // The private database file exists before its creator commits the first schema.
        let ready: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='chat_records')",
            [],
            |row| row.get(0),
        )?;
        Ok(ready.then_some(Self(db)))
    }

    /// Starts a chat that has no message yet, such as one that resumes an agent's session
    /// started elsewhere; `title` names it until its first message.
    pub fn start(
        &mut self,
        id: SurfaceId,
        agent: &str,
        cwd: &Path,
        title: &str,
    ) -> Result<(), Error> {
        let title: String = title
            .trim()
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(100)
            .collect();
        self.0.execute(
            "INSERT OR IGNORE INTO chats (id, agent, cwd, title, modified) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.to_string(),
                agent,
                cwd.as_os_str().as_encoded_bytes(),
                title,
                chrono::Utc::now().timestamp_millis()
            ],
        )?;
        Ok(())
    }

    pub fn append(
        &mut self,
        id: SurfaceId,
        agent: &str,
        cwd: &Path,
        history: &[Record],
    ) -> Result<(), Error> {
        let id = id.to_string();
        let at = chrono::Utc::now().timestamp_millis();
        let first_prompt = history.iter().find_map(|r| match r {
            Record::Begin {
                prompt,
                images,
                steer: false,
                ..
            } => Some(if prompt.trim().is_empty() && !images.is_empty() {
                "Image"
            } else {
                prompt.as_str()
            }),
            _ => None,
        });
        let tx = self.0.transaction()?;
        if let Some(prompt) = first_prompt {
            let title: String = prompt
                .trim()
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(100)
                .collect();
            tx.execute(
                "INSERT OR IGNORE INTO chats (id, agent, cwd, title, modified) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, agent, cwd.as_os_str().as_encoded_bytes(), title, at],
            )?;
        }
        if tx.execute(
            "UPDATE chats SET modified = ?2 WHERE id = ?1",
            params![id, at],
        )? == 0
        {
            return Err(Error::InvalidChat);
        }
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO chat_records(chat_id, payload) VALUES (?1, ?2)")?;
            for record in history {
                if let Record::Session { native_id } = record {
                    tx.execute(
                        "UPDATE chats SET native_id = ?2 WHERE id = ?1",
                        params![id, native_id],
                    )?;
                } else {
                    insert.execute(params![id, serde_json::to_string(record)?])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load(&self, id: SurfaceId) -> Result<History, Error> {
        self.load_prefix(id, None)
    }

    pub fn load_prefix(&self, id: SurfaceId, through: Option<i64>) -> Result<History, Error> {
        self.load_range(id, None, through)
    }

    /// The records from `from` through `through`; a turn's records start at its first message.
    fn load_range(
        &self,
        id: SurfaceId,
        from: Option<i64>,
        through: Option<i64>,
    ) -> Result<History, Error> {
        let chat = id.to_string();
        // A chat that resumes an agent's session can hold its ID before any record.
        let native_id = self
            .0
            .prepare_cached("SELECT native_id FROM chats WHERE id = ?1")?
            .query_row([&chat], |row| row.get(0))
            .optional()?
            .flatten();
        let mut history = History {
            native_id,
            records: Vec::new(),
        };
        // Always bind a rowid range so SQLite seeks within this chat's index.
        let mut statement = self.0.prepare(
            "SELECT payload, CASE WHEN payload LIKE '{\"type\":\"prompt\"%'
                             THEN json_extract(payload, '$.automatic_choice') END
             FROM chat_records WHERE chat_id = ?1 AND rowid BETWEEN ?2 AND ?3 ORDER BY rowid",
        )?;
        let mut rows = statement.query(params![
            &chat,
            from.unwrap_or(i64::MIN),
            through.unwrap_or(i64::MAX),
        ])?;
        // An older Host confirms only the label. Match the saved choice to that confirmation.
        let mut automatic = std::collections::HashMap::new();
        while let Some(row) = rows.next()? {
            let payload: String = row.get(0)?;
            let mut record = serde_json::from_str(&payload)?;
            match &mut record {
                Record::Begin { steer: false, .. } | Record::Finished { .. } => automatic.clear(),
                Record::Prompt(prompt) => {
                    automatic.remove(&prompt.id);
                    let choice: Option<usize> = row.get(1)?;
                    if let Some(label) = choice.and_then(|index| prompt.choices.get(index)) {
                        automatic.insert(prompt.id.clone(), label.clone());
                    }
                }
                Record::Resolved { id, label, .. }
                    if automatic.remove(id).as_ref() == Some(label) =>
                {
                    *label = resolved_label(label, true);
                }
                _ => {}
            }
            history.records.push(record);
        }
        drop_repeated_final_text(&mut history.records);
        Ok(history)
    }

    fn first_of_last_turns(
        &self,
        chat: &str,
        through: Option<i64>,
        turns: usize,
    ) -> Result<Option<i64>, Error> {
        let Some(offset) = turns.checked_sub(1).and_then(|n| i64::try_from(n).ok()) else {
            return Ok(None);
        };
        Ok(self
            .0
            .query_row(
                &format!(
                    "SELECT rowid FROM chat_records WHERE chat_id = ?1 AND rowid <= ?2
                          AND {TURN_START} ORDER BY rowid DESC LIMIT 1 OFFSET ?3"
                ),
                params![chat, through.unwrap_or(i64::MAX), offset],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Reads recent turns for chat status and CLI polling without totaling older usage.
    pub fn recent_records(&self, id: SurfaceId, turns: usize) -> Result<Vec<Record>, Error> {
        if turns == 0 {
            return Ok(Vec::new());
        }
        let from = self.first_of_last_turns(&id.to_string(), None, turns)?;
        Ok(self.load_range(id, from, None)?.records)
    }

    /// Loads the chat's last `turns` turns through `through`, with how many earlier turns were
    /// left out and what those cost, so the chat's totals still count them.
    pub fn load_tail(
        &self,
        id: SurfaceId,
        through: Option<i64>,
        turns: usize,
    ) -> Result<Tail, Error> {
        let chat = id.to_string();
        let from = self.first_of_last_turns(&chat, through, turns)?;
        let history = self.load_range(id, from, through)?;
        let Some(from) = from else {
            return Ok(Tail {
                history,
                ..Tail::default()
            });
        };
        let mut skipped = 0;
        let mut skipped_completed = 0;
        let mut skipped_spent = Spent::default();
        let mut statement = self.0.prepare(&format!(
            "SELECT CASE WHEN payload LIKE ?3 THEN payload END
             FROM chat_records WHERE chat_id = ?1 AND rowid < ?2
               AND (({TURN_START}) OR payload LIKE ?3) ORDER BY rowid"
        ))?;
        let mut rows = statement.query(params![&chat, from, "{\"type\":\"finished\"%"])?;
        while let Some(row) = rows.next()? {
            let Some(payload) = row.get::<_, Option<String>>(0)? else {
                skipped += 1;
                continue;
            };
            let Ok(Record::Finished { status, spent, .. }) = serde_json::from_str(&payload) else {
                continue;
            };
            skipped_completed += usize::from(status == "Completed");
            if let Some(spent) = spent {
                skipped_spent.input += spent.input;
                skipped_spent.output += spent.output;
                if let Some(cost) = spent.cost {
                    *skipped_spent.cost.get_or_insert(0.0) += cost;
                }
            }
        }
        Ok(Tail {
            history,
            skipped,
            skipped_completed,
            skipped_spent,
        })
    }

    /// Joins each streamed piece of text from `from` on into its message's first record, so a
    /// finished answer is one record instead of one per piece. Pieces join only within their
    /// turn: an agent may reuse a message ID in a later turn.
    pub fn compact_texts(&mut self, id: SurfaceId, from: i64) -> Result<(), Error> {
        let tx = self.0.transaction()?;
        let mut merged: Vec<(i64, Record, Vec<i64>)> = Vec::new();
        // Where the current turn's messages start in `merged`.
        let mut turn = 0;
        {
            let mut statement = tx.prepare(
                "SELECT rowid, payload FROM chat_records
                 WHERE chat_id = ?1 AND rowid >= ?2
                   AND (payload LIKE '{\"type\":\"text\"%' OR payload LIKE '{\"type\":\"begin\"%')
                 ORDER BY rowid",
            )?;
            let mut rows = statement.query(params![id.to_string(), from])?;
            while let Some(row) = rows.next()? {
                let rowid: i64 = row.get(0)?;
                let record: Record = serde_json::from_str(&row.get::<_, String>(1)?)?;
                let (text_id, text, append) = match &record {
                    Record::Text {
                        id, text, append, ..
                    } => (id.clone(), text.clone(), *append),
                    // A steer joins the running turn; any other message begins a new one.
                    Record::Begin { steer: false, .. } => {
                        turn = merged.len();
                        continue;
                    }
                    _ => continue,
                };
                let first = merged[turn..].iter_mut().find(
                    |(_, record, _)| matches!(record, Record::Text { id, .. } if *id == text_id),
                );
                match first {
                    Some((_, Record::Text { text: existing, .. }, later)) => {
                        if append {
                            existing.push_str(&text);
                        } else {
                            *existing = text;
                        }
                        later.push(rowid);
                    }
                    _ => merged.push((rowid, record, Vec::new())),
                }
            }
        }
        for (rowid, record, later) in merged.iter().filter(|(_, _, later)| !later.is_empty()) {
            tx.execute(
                "UPDATE chat_records SET payload = ?2 WHERE rowid = ?1",
                params![rowid, serde_json::to_string(record)?],
            )?;
            for later in later {
                tx.execute("DELETE FROM chat_records WHERE rowid = ?1", [later])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Finds the exact outstanding request before the reply is sent. Providers can reuse
    /// request IDs in later turns. Current Hosts already save the origin of their replies.
    pub fn pending_legacy_permission(
        &self,
        chat: SurfaceId,
        request: &str,
    ) -> Result<Option<i64>, Error> {
        Ok(self.0.query_row(
            "SELECT CASE WHEN kind = 'prompt' AND payload ->> '$.allow_once' IS NULL THEN rowid END
             FROM (SELECT rowid, payload, payload ->> '$.type' AS kind FROM chat_records WHERE chat_id = ?1)
             WHERE (kind = 'begin' AND NOT coalesce(payload ->> '$.steer', 0)) OR kind = 'finished'
                OR (kind IN ('prompt', 'resolved') AND payload ->> '$.id' = ?2)
             ORDER BY rowid DESC LIMIT 1",
            params![chat.to_string(), request],
            |row| row.get(0),
        ).optional()?.flatten())
    }

    pub fn save_automatic_choice(
        &self,
        chat: SurfaceId,
        row: i64,
        selected: usize,
    ) -> Result<(), Error> {
        self.0.execute(
            "UPDATE chat_records SET payload = json_set(payload, '$.automatic_choice', ?3)
             WHERE chat_id = ?1 AND rowid = ?2",
            params![chat.to_string(), row, selected],
        )?;
        Ok(())
    }

    /// Count only completed replies. A refused send may have a UI row but no database
    /// record, and even saved refusals, steers and interrupted turns are not completions.
    pub fn save_verification(
        &self,
        chat: SurfaceId,
        completed_index: usize,
        check: &Verification,
    ) -> Result<Vec<Verification>, Error> {
        let saved: Option<String> = self
            .0
            .query_row(
                "UPDATE chat_records SET payload = json_insert(
                 json_insert(payload, '$.verifications', json_array()),
                 '$.verifications[#]', json(?3))
             WHERE rowid = (
                 SELECT rowid FROM chat_records WHERE chat_id = ?1
                 AND payload LIKE '{\"type\":\"finished\"%'
                 AND payload ->> '$.status' = 'Completed'
                 ORDER BY rowid LIMIT 1 OFFSET ?2)
             RETURNING payload -> '$.verifications'",
                params![
                    chat.to_string(),
                    completed_index,
                    serde_json::to_string(check)?
                ],
                |row| row.get(0),
            )
            .optional()?;
        Ok(serde_json::from_str(&saved.ok_or(Error::InvalidChat)?)?)
    }

    pub fn last_record(&self, id: SurfaceId) -> Result<i64, Error> {
        Ok(self.0.query_row(
            "SELECT COALESCE(MAX(rowid), 0) FROM chat_records WHERE chat_id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )?)
    }

    pub fn title(&self, id: SurfaceId) -> Result<Option<String>, Error> {
        Ok(self
            .0
            .query_row(
                "SELECT title FROM chats WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn list(&self, agent: Option<&str>) -> Result<Vec<Summary>, Error> {
        use std::os::unix::ffi::OsStringExt;
        let mut stmt = self.0.prepare(
            "SELECT id, agent, cwd, title, modified, native_id FROM chats
             WHERE ?1 IS NULL OR agent = ?1 ORDER BY modified DESC, id",
        )?;
        let mut rows = stmt.query([agent])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let at: i64 = row.get(4)?;
            result.push(Summary {
                id: row
                    .get::<_, String>(0)?
                    .parse()
                    .map_err(|_| Error::InvalidChat)?,
                agent: row.get(1)?,
                cwd: std::ffi::OsString::from_vec(row.get(2)?).into(),
                title: row.get(3)?,
                modified: chrono::DateTime::from_timestamp_millis(at)
                    .ok_or(Error::InvalidChat)?
                    .into(),
                native_id: row.get(5)?,
            });
        }
        Ok(result)
    }
}

/// Claude chats saved before its streamed and final text shared one ID hold
/// each answer after thinking twice: streamed as `message:1`, then final as
/// `message:0` with the same text. Keep the streamed copy.
fn drop_repeated_final_text(records: &mut Vec<Record>) {
    let mut streamed: Vec<(String, String)> = Vec::new();
    records.retain(|record| {
        let Record::Text {
            id, text, append, ..
        } = record
        else {
            if matches!(record, Record::Begin { steer: false, .. }) {
                streamed.clear();
            }
            return true;
        };
        if *append {
            match streamed.iter_mut().find(|(known, _)| known == id) {
                Some((_, existing)) => existing.push_str(text),
                None => streamed.push((id.clone(), text.clone())),
            }
            return true;
        }
        let message = |id: &str| id.rsplit_once(':').map(|(message, _)| message.to_owned());
        let repeated = message(id).is_some_and(|own| {
            streamed.iter().any(|(other, existing)| {
                other != id && existing == text && message(other).as_ref() == Some(&own)
            })
        });
        if !repeated {
            streamed.retain(|(known, _)| known != id);
            streamed.push((id.clone(), text.clone()));
        }
        !repeated
    });
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_turns_spending_is_saved_and_older_turns_still_load() {
        let saved = serde_json::to_string(&Record::Finished {
            verifications: Vec::new(),
            status: "Completed".into(),
            detail: None,
            elapsed: 2,
            checkpoint: None,
            start: None,
            spent: Some(Spent {
                input: 10,
                output: 2,
                cost: Some(0.5),
            }),
        })
        .unwrap();
        assert!(saved.contains("\"spent\":{\"input\":10,\"output\":2,\"cost\":0.5}"));
        let older: Record = serde_json::from_str(
            r#"{"type":"finished","status":"Completed","detail":null,"elapsed":2}"#,
        )
        .unwrap();
        assert!(matches!(older, Record::Finished { spent: None, .. }));
    }

    use super::*;

    #[test]
    fn history_is_readable_only_after_the_first_schema_is_committed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chats.sqlite3");
        assert!(Store::existing_at(&path).unwrap().is_none());
        let mut writer = Connection::open(&path).unwrap();
        let tx = writer.transaction().unwrap();
        tx.execute_batch("CREATE TABLE chat_records(chat_id TEXT, payload TEXT)")
            .unwrap();
        assert!(Store::existing_at(&path).unwrap().is_none());
        tx.rollback().unwrap();
        Store::open_at(&path).unwrap();
        let reader = Store::existing_at(&path).unwrap().unwrap();
        assert!(reader.load(SurfaceId::new()).unwrap().records.is_empty());
    }

    #[test]
    fn a_long_chat_loads_its_last_turns_and_counts_the_rest() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&directory.path().join("chats.sqlite3")).unwrap();
        let id = SurfaceId::new();
        let begin = |prompt: &str, steer| Record::Begin {
            prompt: prompt.into(),
            images: Vec::new(),
            steer,
            at: None,
            own: false,
        };
        let finished = |input| Record::Finished {
            verifications: Vec::new(),
            status: "Completed".into(),
            detail: None,
            elapsed: 1,
            checkpoint: None,
            start: None,
            spent: Some(Spent {
                input,
                output: 1,
                cost: Some(0.5),
            }),
        };
        let records = [
            begin("one", false),
            finished(10),
            begin("two", false),
            begin("steered", true),
            finished(20),
            begin("three", false),
            finished(30),
        ];
        store
            .append(id, "Claude", Path::new("/"), &records[..5])
            .unwrap();
        let through = store.last_record(id).unwrap();
        store
            .append(id, "Claude", Path::new("/"), &records[5..])
            .unwrap();
        let earlier = store.load_tail(id, Some(through), 1).unwrap();
        assert_eq!(
            serde_json::to_value(&earlier.history.records).unwrap(),
            serde_json::to_value(&records[2..5]).unwrap()
        );
        assert_eq!((earlier.skipped, earlier.skipped_spent.input), (1, 10));
        let tail = store.load_tail(id, None, 2).unwrap();
        assert_eq!(tail.skipped, 1);
        assert_eq!(tail.skipped_spent.input, 10);
        assert_eq!(tail.skipped_spent.cost, Some(0.5));
        // The steered message stays in its turn.
        assert!(
            matches!(&tail.history.records[0], Record::Begin { prompt, .. } if prompt == "two")
        );
        assert_eq!(tail.history.records.len(), 5);
        assert!(store.recent_records(id, 0).unwrap().is_empty());
        assert_eq!(
            serde_json::to_value(store.recent_records(id, 2).unwrap()).unwrap(),
            serde_json::to_value(&tail.history.records).unwrap()
        );
        // A chat with fewer turns loads whole.
        let all = store.load_tail(id, None, 10).unwrap();
        assert_eq!((all.skipped, all.history.records.len()), (0, 7));

        let mut check = Verification {
            kind: "Build".into(),
            command: "make".into(),
            cwd: "/".into(),
            revision: None,
            started: 1,
            elapsed_ms: 2,
            exit_code: Some(1),
            output: "failed".into(),
            images: None,
        };
        assert_eq!(store.save_verification(id, 1, &check).unwrap().len(), 1);
        check.exit_code = Some(0);
        let second = Store::open_at(&directory.path().join("chats.sqlite3")).unwrap();
        assert_eq!(second.save_verification(id, 1, &check).unwrap().len(), 2);
        let saved = store.recent_records(id, 2).unwrap();
        assert!(matches!(&saved[2], Record::Finished { verifications, .. }
            if verifications.len() == 2 && verifications[0].exit_code == Some(1) && verifications[1].exit_code == Some(0)));
        assert!(
            matches!(&saved[4], Record::Finished { verifications, .. } if verifications.is_empty())
        );
        assert!(store.save_verification(id, 3, &check).is_err());
        store
            .append(
                id,
                "Claude",
                Path::new("/"),
                &[
                    begin("interrupted", false),
                    begin("rejected", false),
                    Record::Finished {
                        status: "Not sent".into(),
                        verifications: Vec::new(),
                        detail: None,
                        elapsed: 0,
                        checkpoint: None,
                        start: None,
                        spent: None,
                    },
                    begin("next", false),
                    finished(5),
                ],
            )
            .unwrap();
        let tail = store.load_tail(id, None, 1).unwrap();
        assert_eq!((tail.skipped, tail.skipped_completed), (5, 3));
        store
            .save_verification(id, tail.skipped_completed, &check)
            .unwrap();
        assert!(matches!(store.recent_records(id, 1).unwrap().last(),
            Some(Record::Finished { verifications, .. }) if verifications.len() == 1));
        assert!(store.save_verification(id, 4, &check).is_err());
    }

    #[test]
    fn streamed_pieces_join_into_one_record_per_message() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&directory.path().join("chats.sqlite3")).unwrap();
        let id = SurfaceId::new();
        let text = |id: &str, text: &str, append| Record::Text {
            id: id.into(),
            kind: TextKind::Answer,
            text: text.into(),
            append,
            parent: None,
        };
        let records = [
            Record::Begin {
                prompt: "Hi".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            text("a", "Hel", true),
            text("a", "lo", true),
            text("b", "Other", false),
            text("a", "!", true),
        ];
        store
            .append(id, "Claude", Path::new("/"), &records)
            .unwrap();
        store.compact_texts(id, 0).unwrap();
        let loaded = store.load(id).unwrap().records;
        let texts: Vec<_> = loaded
            .iter()
            .filter_map(|record| match record {
                Record::Text { id, text, .. } => Some((id.as_str(), text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(texts, [("a", "Hello!"), ("b", "Other")]);
        // A later final text replaces what streamed before it.
        store
            .append(id, "Claude", Path::new("/"), &[text("b", "Final", false)])
            .unwrap();
        store.compact_texts(id, 0).unwrap();
        assert_eq!(store.load(id).unwrap().records.len(), 3);
        // The next turn reuses a message ID; its text stays its own.
        let next = Record::Begin {
            prompt: "Again".into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        };
        store
            .append(
                id,
                "Claude",
                Path::new("/"),
                &[next, text("a", "New", true)],
            )
            .unwrap();
        store.compact_texts(id, 0).unwrap();
        let texts: Vec<_> = store
            .load(id)
            .unwrap()
            .records
            .into_iter()
            .filter_map(|record| match record {
                Record::Text { id, text, .. } => Some((id, text)),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            [
                ("a".into(), "Hello!".into()),
                ("b".into(), "Final".into()),
                ("a".into(), "New".into())
            ]
        );
    }

    #[test]
    fn a_saved_conversation_becomes_turns_that_end_with_their_replies() {
        use crate::session_history::HistoryMessage;
        let message = |user, text: &str, id: &str| HistoryMessage {
            user,
            text: text.into(),
            id: Some(id.into()),
            at: None,
        };
        let records = imported(
            &[
                // A reply cut off from its question is left out.
                message(false, "orphan", "a0"),
                message(true, "Fix it", "u1"),
                message(false, "Looking", "a1"),
                message(false, "Fixed", "a2"),
                message(true, "Thanks", "u2"),
            ],
            true,
        );
        let shape: Vec<String> = records
            .iter()
            .map(|record| match record {
                Record::Begin { prompt, .. } => format!("begin {prompt}"),
                Record::Text { text, .. } => format!("text {text}"),
                Record::Finished {
                    checkpoint, start, ..
                } => format!("finished {checkpoint:?} {start:?}"),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "begin Fix it",
                "text Looking",
                "text Fixed",
                r#"finished Some("a2") Some("u1")"#,
                "begin Thanks",
                r#"finished None Some("u2")"#,
            ]
        );
        // Other agents' IDs do not name a place to rewind to.
        assert!(imported(&[message(true, "Hi", "x")], false)
            .iter()
            .all(|record| !matches!(record, Record::Finished { start: Some(_), .. })));
    }

    /// A chat that resumes an agent's session starts with no message, only the session.
    #[test]
    fn a_chat_can_start_from_a_session_alone() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&directory.path().join("chats.sqlite3")).unwrap();
        let id = SurfaceId::new();
        let session = Record::Session {
            native_id: "6f1c9e2a-0000-4000-8000-000000000001".into(),
        };
        // Without a start, a history with no message has no chat to join.
        assert!(matches!(
            store.append(
                id,
                "Claude",
                directory.path(),
                std::slice::from_ref(&session)
            ),
            Err(Error::InvalidChat)
        ));
        store
            .start(id, "Claude", directory.path(), "Fix the parser")
            .unwrap();
        store
            .append(
                id,
                "Claude",
                directory.path(),
                std::slice::from_ref(&session),
            )
            .unwrap();
        let history = store.load(id).unwrap();
        assert_eq!(
            history.native_id.as_deref(),
            Some("6f1c9e2a-0000-4000-8000-000000000001")
        );
        let listed = store.list(Some("Claude")).unwrap();
        assert!(listed
            .iter()
            .any(|chat| chat.id == id && chat.title == "Fix the parser"));
    }

    #[test]
    fn final_text_repeating_its_streamed_copy_loads_once() {
        let text = |id: &str, text: &str, append| Record::Text {
            id: id.into(),
            kind: TextKind::Answer,
            text: text.into(),
            append,
            parent: None,
        };
        let mut records = vec![
            Record::Begin {
                prompt: "q".into(),
                images: Vec::new(),
                steer: false,
                at: None,
                own: false,
            },
            text("m:1", "Hel", true),
            text("m:1", "lo", true),
            text("m:0", "Hello", false),
            text("n:0", "Hello", false),
            text("m:1", "Hello", false),
        ];
        drop_repeated_final_text(&mut records);
        let texts: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Text { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["m:1", "m:1", "n:0", "m:1"]);
    }

    #[test]
    fn ordinary_prompts_keep_the_format_older_readers_parse() {
        let begin = |steer| Record::Begin {
            prompt: "x".into(),
            images: Vec::new(),
            steer,
            at: None,
            own: false,
        };
        assert_eq!(
            serde_json::to_string(&begin(false)).unwrap(),
            r#"{"type":"begin","prompt":"x"}"#
        );
        let steered: Record =
            serde_json::from_str(&serde_json::to_string(&begin(true)).unwrap()).unwrap();
        assert!(matches!(steered, Record::Begin { steer: true, .. }));
    }

    #[test]
    fn readers_do_not_wait_for_an_open_append() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite3");
        let id = SurfaceId::new();
        let begin = Record::Begin {
            prompt: "q".into(),
            images: Vec::new(),
            steer: false,
            at: None,
            own: false,
        };
        let mut store = Store::open_at(&path).unwrap();
        store
            .append(id, "Codex", directory.path(), std::slice::from_ref(&begin))
            .unwrap();
        let mode: String = store
            .0
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let read_only = || {
            let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
            db.busy_timeout(Duration::from_millis(150)).unwrap();
            Store(db)
        };
        let writing = store.0.transaction().unwrap();
        writing
            .execute(
                "INSERT INTO chat_records (chat_id, payload) VALUES (?1, ?2)",
                [id.to_string(), serde_json::to_string(&begin).unwrap()],
            )
            .unwrap();
        assert_eq!(read_only().load(id).unwrap().records.len(), 1);
        writing.commit().unwrap();
        // With every writer closed, a read-only open still reads the history.
        drop(store);
        assert_eq!(read_only().load(id).unwrap().records.len(), 2);
    }

    #[test]
    fn replay_marks_only_the_matching_legacy_automatic_approval() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite3");
        let chat = SurfaceId::new();
        let mut store = Store::open_at(&path).unwrap();
        let begin: Record = serde_json::from_str(r#"{"type":"begin","prompt":"test"}"#).unwrap();
        let prompt: Record = serde_json::from_str(
            r#"{"type":"prompt","id":"p","title":"Allow?","detail":"ls","choices":["Deny","Allow"],"questions":[]}"#,
        ).unwrap();
        let resolved = |label: &str| Record::Resolved {
            id: "p".into(),
            label: label.into(),
            answers: Vec::new(),
        };
        let append = |store: &mut Store, records: &[Record]| {
            store
                .append(chat, "Claude", directory.path(), records)
                .unwrap();
        };

        append(&mut store, &[begin.clone(), prompt.clone()]);
        let original = store.pending_legacy_permission(chat, "p").unwrap().unwrap();
        append(&mut store, &[resolved("Allow")]);
        assert!(store
            .pending_legacy_permission(chat, "p")
            .unwrap()
            .is_none());
        // The Host may have already confirmed the choice or reused the request ID.
        append(
            &mut store,
            &[begin.clone(), prompt.clone(), resolved("Allow")],
        );
        store.save_automatic_choice(chat, original, 1).unwrap();
        append(&mut store, &[begin, prompt]);
        let cancelled = store.pending_legacy_permission(chat, "p").unwrap().unwrap();
        store.save_automatic_choice(chat, cancelled, 1).unwrap();
        append(&mut store, &[resolved("Cancelled")]);
        drop(store);

        let store = Store::existing_at(&path).unwrap().unwrap();
        let labels: Vec<_> = store
            .load_tail(chat, None, 3)
            .unwrap()
            .history
            .records
            .into_iter()
            .filter_map(|record| match record {
                Record::Resolved { label, .. } => Some(label),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            [
                "Allow · Allowed automatically by an experimental option",
                "Allow",
                "Cancelled"
            ]
        );
    }

    #[test]
    fn restores_record_order_and_native_id_after_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite3");
        let id = SurfaceId::new();
        let mut store = Store::open_at(&path).unwrap();
        store
            .append(
                id,
                "Codex",
                directory.path(),
                &[
                    Record::Begin {
                        prompt: "한글 prompt\nsecond line".into(),
                        images: vec!["0123456789abcdef0123456789abcdef".into()],
                        steer: false,
                        at: None,
                        own: false,
                    },
                    Record::Session {
                        native_id: "native-thread".into(),
                    },
                    Record::Work(Work {
                        id: "work".into(),
                        title: "Tests".into(),
                        changes: vec![Change {
                            path: "a.txt".into(),
                            diff: "+saved".into(),
                        }],
                        ..Default::default()
                    }),
                ],
            )
            .unwrap();
        store
            .append(
                id,
                "Codex",
                directory.path(),
                &[
                    Record::Resolved {
                        id: "question".into(),
                        label: "Answer".into(),
                        answers: vec!["제출한 답변".into()],
                    },
                    Record::Finished {
                        verifications: Vec::new(),
                        status: "Completed".into(),
                        detail: None,
                        elapsed: 3,
                        checkpoint: None,
                        start: None,
                        spent: None,
                    },
                ],
            )
            .unwrap();
        drop(store);

        let store = Store::open_at(&path).unwrap();
        let history = store.load(id).unwrap();
        assert_eq!(history.native_id.as_deref(), Some("native-thread"));
        assert!(matches!(history.records.as_slice(), [
            Record::Begin { prompt, images, steer: false, .. }, Record::Work(work),
            Record::Resolved { answers, .. }, Record::Finished { elapsed: 3, .. },
        ] if prompt == "한글 prompt\nsecond line"
            && images == &["0123456789abcdef0123456789abcdef"]
            && work.changes[0].diff == "+saved" && answers == &["제출한 답변"]));
        let chats = store.list(Some("Codex")).unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, id);
        assert_eq!(chats[0].cwd, directory.path());
        assert_eq!(chats[0].title, "한글 prompt");
        assert!(store.list(Some("Claude")).unwrap().is_empty());
    }

    #[test]
    fn adds_settings_to_an_existing_history_and_restores_them() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite3");
        let id = SurfaceId::new();
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE chats (
                    id TEXT PRIMARY KEY, agent TEXT NOT NULL, cwd BLOB NOT NULL,
                    title TEXT NOT NULL, modified INTEGER NOT NULL, native_id TEXT
                );
                INSERT INTO chats VALUES ('{id}', 'Claude', x'2f', 'old', 0, NULL);"
            ))
            .unwrap();

        let store = Store::open_at(&path).unwrap();
        assert_eq!(store.settings::<serde_json::Value>(id).unwrap(), None);
        let saved = serde_json::json!({"model": "opus", "access": "bypassPermissions"});
        store.save_settings(id, &saved).unwrap();
        assert_eq!(store.usage(id).unwrap(), None);
        store.save_usage(id, (43_050, 1_000_000)).unwrap();
        drop(store);

        let store = Store::open_at(&path).unwrap();
        assert_eq!(store.settings(id).unwrap(), Some(saved));
        assert_eq!(store.usage(id).unwrap(), Some((43_050, 1_000_000)));
        assert_eq!(store.load(id).unwrap().records.len(), 0);
    }
}
