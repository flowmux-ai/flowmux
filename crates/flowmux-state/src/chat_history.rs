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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub diff: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Prompt {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub choices: Vec<String>,
    pub questions: Vec<Question>,
    /// The detail is Markdown, such as a plan, rather than a command or input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub markdown: bool,
}

/// The tokens a turn read and wrote, and what it cost, as its agent reported them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spent {
    pub input: u64,
    pub output: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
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
        let db = Connection::open(path)?;
        // Every running chat appends each streamed piece of text; one waits for another.
        db.busy_timeout(Duration::from_secs(2))?;
        // Readers of a long history then never hold off those appends. Switching
        // needs the database to itself, so an older Flowmux still holding it
        // leaves the journal as it is until next time.
        let _ = db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chats (
                id TEXT PRIMARY KEY, agent TEXT NOT NULL, cwd BLOB NOT NULL,
                title TEXT NOT NULL, modified INTEGER NOT NULL, native_id TEXT
            );
            CREATE TABLE IF NOT EXISTS chat_records (
                chat_id TEXT NOT NULL REFERENCES chats(id), payload TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS chat_records_by_chat ON chat_records(chat_id);",
        )?;
        if db.prepare("SELECT settings FROM chats LIMIT 0").is_err() {
            db.execute_batch("ALTER TABLE chats ADD COLUMN settings TEXT")?;
        }
        if db.prepare("SELECT usage FROM chats LIMIT 0").is_err() {
            db.execute_batch("ALTER TABLE chats ADD COLUMN usage TEXT")?;
        }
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
        let path = Self::path()?;
        if !path.try_exists()? {
            return Ok(None);
        }
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_millis(150))?;
        Ok(Some(Self(db)))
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
        // A chat that resumes an agent's session can hold its ID before any record.
        let native_id = self
            .0
            .query_row(
                "SELECT native_id FROM chats WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let mut history = History {
            native_id,
            records: Vec::new(),
        };
        let mut statement = self.0.prepare(
            "SELECT payload FROM chat_records
             WHERE chat_id = ?1 AND (?2 IS NULL OR rowid <= ?2)
             ORDER BY rowid",
        )?;
        let mut rows = statement.query(params![id.to_string(), through])?;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(0)?;
            history.records.push(serde_json::from_str(&payload)?);
        }
        drop_repeated_final_text(&mut history.records);
        Ok(history)
    }

    pub fn last_record(&self, id: SurfaceId) -> Result<i64, Error> {
        Ok(self.0.query_row(
            "SELECT COALESCE(MAX(rowid), 0) FROM chat_records WHERE chat_id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )?)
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
                        detail: String::new(),
                        running: false,
                        failed: false,
                        read: false,
                        changes: vec![Change {
                            path: "a.txt".into(),
                            diff: "+saved".into(),
                        }],
                        check: None,
                        parent: None,
                        agent: None,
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
