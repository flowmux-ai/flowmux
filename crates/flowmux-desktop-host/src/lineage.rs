// SPDX-License-Identifier: GPL-3.0-or-later
//! Only a requested fork followed by a matching local provider hook is durable.
//! Live bindings, chat IDs and ordinary subagent IDs never populate this database.
use super::*;
use flowmux_core::session_flow::{Lineage, SessionKey};
use flowmux_session_history::{list_sessions, HistorySession, SessionAgent};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

pub struct Pending {
    provider: String,
    parent: String,
    store: Option<String>,
    cwd: PathBuf,
}

impl Pending {
    pub fn new(provider: &str, parent: &str, store: Option<String>, cwd: PathBuf) -> Self {
        Self {
            provider: provider.into(),
            parent: parent.into(),
            store,
            cwd,
        }
    }

    pub fn observe(
        self,
        provider: &str,
        child: &str,
        store: Option<&str>,
        cwd: &Path,
        writer: &mut Writer,
    ) -> Option<String> {
        if provider != self.provider
            || child == self.parent
            || cwd != self.cwd
            || store != self.store.as_deref()
        {
            return None;
        }
        // Legacy hooks without a verified store can only describe a live edge.
        if let Some(store) = store.filter(|s| **s == store_key::for_agent(provider)) {
            writer.record(Edge {
                provider: self.provider,
                store: store.into(),
                parent: self.parent.clone(),
                child: child.into(),
            });
        }
        Some(self.parent)
    }
}

struct Edge {
    provider: String,
    store: String,
    parent: String,
    child: String,
}

fn database() -> Option<PathBuf> {
    std::env::var_os("FLOWMUX_DESKTOP_AGENT_FILE")
        .map(|p| PathBuf::from(p).with_file_name("session-forks.sqlite"))
}

fn save(path: &Path, edge: &Edge) -> Result<()> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_millis(250))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS forks (
        provider TEXT NOT NULL, store TEXT NOT NULL, child TEXT NOT NULL, parent TEXT NOT NULL,
        PRIMARY KEY(provider,store,child)) WITHOUT ROWID",
    )?;
    db.execute(
        "INSERT OR IGNORE INTO forks VALUES (?1,?2,?3,?4)",
        params![edge.provider, edge.store, edge.child, edge.parent],
    )?;
    Ok(())
}

// Start on the first confirmed fork. Disk locks must not block PTY delivery.
#[derive(Default)]
pub struct Writer {
    worker: Option<(mpsc::Sender<Edge>, thread::JoinHandle<()>)>,
}

impl Writer {
    fn record(&mut self, edge: Edge) {
        let Some(path) = database() else { return };
        let (send, _) = self.worker.get_or_insert_with(|| {
            let (send, recv) = mpsc::channel();
            let worker = thread::spawn(move || {
                for edge in recv {
                    if let Err(err) = save(&path, &edge) {
                        eprintln!("Cannot record session fork: {err}")
                    }
                }
            });
            (send, worker)
        });
        let _ = send.send(edge);
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        if let Some((send, worker)) = self.worker.take() {
            drop(send);
            let _ = worker.join();
        }
    }
}

fn read_only(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(250))?;
    Ok(db)
}

fn stored(path: &Path, provider: &str, store: &str) -> Result<Vec<(String, String)>> {
    let db = read_only(path)?;
    let mut stmt = db.prepare("SELECT parent,child FROM forks WHERE provider=?1 AND store=?2")?;
    let rows = stmt.query_map(params![provider, store], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// The original FlowStore stores JSON SessionKeys. Never open it for writes or
// migrations, and never infer lineage from titles, common paths or timestamps.
fn gtk(path: &Path, provider: &str, home: &Path) -> Result<Vec<(String, String)>> {
    let db = read_only(path)?;
    let schema: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        (1..=4).contains(&schema),
        "Unsupported GTK Session Flow schema"
    );
    let mut stmt =
        db.prepare("SELECT parent,child FROM forks WHERE json_extract(child,'$.provider')=?1")?;
    let mut rows = stmt.query([provider])?;
    let mut edges = Vec::new();
    while let Some(row) = rows.next()? {
        let a: SessionKey = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let b: SessionKey = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if a.provider == provider && b.provider == provider && a.home == home && b.home == home {
            edges.push((a.id, b.id))
        }
    }
    Ok(edges)
}

/// Every recorded fork in the providers' own stores. The panel projects the
/// families of its open sessions; a project directory never decides membership.
pub fn collect(isolated: Option<&Path>) -> Result<Value> {
    let local = database().filter(|p| p.is_file());
    #[cfg(unix)]
    let gtk_path = if isolated.is_none() {
        flowmux_config::paths::data_dir().map(|p| p.join("session-flow.sqlite"))
    } else {
        None
    };
    #[cfg(windows)]
    let gtk_path: Option<PathBuf> = None;
    let mut rows = Vec::new();
    let mut warnings = Vec::new();
    for agent in [
        SessionAgent::Codex,
        SessionAgent::Claude,
        SessionAgent::OpenCode,
    ] {
        let provider = agent.name().to_ascii_lowercase();
        let home = history::home(agent, isolated)?;
        let mut edges = Vec::new();
        if let Some(path) = &local {
            match stored(path, &provider, &store_key::for_agent(&provider)) {
                Ok(saved) => edges.extend(saved),
                Err(err) => warnings.push(err.to_string()),
            }
        }
        if let Some(path) = gtk_path.as_ref().filter(|p| p.is_file()) {
            if let Ok(canonical) = home.canonicalize() {
                match gtk(path, &provider, &canonical) {
                    Ok(saved) => edges.extend(saved),
                    Err(err) => warnings.push(err.to_string()),
                }
            }
        }
        if agent != SessionAgent::Codex && edges.is_empty() {
            continue;
        }
        let sessions = match list_sessions(agent, &home) {
            Ok(items) => items,
            Err(err) => {
                warnings.push(err.to_string());
                continue;
            }
        };
        rows.extend(relate(agent, &home, &sessions, edges, &mut warnings));
    }
    Ok(json!({"rows":rows,"warnings":warnings}))
}

fn relate(
    agent: SessionAgent,
    home: &Path,
    sessions: &[HistorySession],
    edges: Vec<(String, String)>,
    warnings: &mut Vec<String>,
) -> Vec<Value> {
    let provider = agent.name().to_ascii_lowercase();
    let key = |id: &str| SessionKey {
        provider: provider.clone(),
        home: home.to_owned(),
        id: id.into(),
    };
    let mut graph = Lineage::default();
    for s in sessions {
        match s.fork_parent() {
            Ok(Some(parent)) => {
                if graph.link(key(&parent), key(&s.id)).is_err() {
                    warnings.push(format!("{provider} {}: invalid native fork", s.id))
                }
            }
            Ok(None) => {}
            Err(err) => warnings.push(format!("{provider} {}: {err}", s.id)),
        }
    }
    for (parent, child) in edges {
        if graph.link(key(&parent), key(&child)).is_err() {
            warnings.push(format!("{provider} {child}: conflicting session fork"));
        }
    }
    let known: HashMap<_, _> = sessions.iter().map(|s| (s.id.as_str(), s)).collect();
    let resumable = |id: &str| {
        known
            .get(id)
            .filter(|s| s.cwd.is_dir() && s.path.is_file() && s.resume_command().is_ok())
    };
    let parents: HashMap<_, _> = graph.edges().map(|(p, c)| (c, p)).collect();
    graph
        .nodes()
        .into_iter()
        .map(|node| {
            let parent = parents.get(node).map(|p| p.id.as_str());
            let session = known.get(node.id.as_str());
            // Claude saves nothing for a fork until its first prompt. The parent's
            // history and the reserved ID are enough to open that fork again.
            let source = parent
                .and_then(resumable)
                .filter(|p| session.is_none() && deferred_fork(p, &node.id));
            json!({"provider":provider,"sessionId":node.id,"parentId":parent,
                "title":session.map(|s| &s.title),"cwd":session.or(source).map(|s| &s.cwd),
                "available":resumable(&node.id).is_some(),"restore":source.map(|s| &s.id)})
        })
        .collect()
}

fn deferred_fork(parent: &HistorySession, child: &str) -> bool {
    parent.agent == SessionAgent::Claude
        && uuid::Uuid::parse_str(child).is_ok_and(|id| {
            parent
                .path
                .with_file_name(format!("{id}.jsonl"))
                .symlink_metadata()
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_span_projects_and_keep_missing_sessions_as_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        let [parent, saved, unsaved, other] = [1u128, 2, 3, 4]
            .map(|n| uuid::Uuid::from_u128(0x4000_8000_0000_0000_0000 + n).to_string());
        let session = |id: &str, cwd: &Path| {
            let path = dir.path().join(format!("{id}.jsonl"));
            std::fs::write(&path, "{}").unwrap();
            HistorySession {
                agent: SessionAgent::Claude,
                id: id.into(),
                title: format!("title {id}"),
                summary: String::new(),
                cwd: cwd.into(),
                modified: std::time::SystemTime::now(),
                path,
            }
        };
        let project = dir.path().join("worktree");
        std::fs::create_dir(&project).unwrap();
        let gone = dir.path().join("deleted project");
        let sessions = [
            session(&parent, dir.path()),
            session(&saved, &project),
            session(&other, &gone),
        ];
        let edges = [&saved, &unsaved, &other]
            .map(|child| (parent.clone(), child.clone()))
            .to_vec();
        let mut warnings = Vec::new();
        let rows = relate(
            SessionAgent::Claude,
            dir.path(),
            &sessions,
            edges,
            &mut warnings,
        );
        let row = |id: &str| rows.iter().find(|r| r["sessionId"] == id).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(rows.len(), 4);
        assert_eq!(row(&parent)["parentId"], Value::Null);
        assert_eq!(row(&saved)["available"], true);
        assert_eq!(row(&saved)["cwd"], json!(project));
        assert_eq!(row(&unsaved)["available"], false);
        assert_eq!(row(&unsaved)["restore"], json!(parent));
        assert_eq!(row(&unsaved)["cwd"], json!(dir.path()));
        assert_eq!(row(&other)["available"], false);
        assert_eq!(row(&other)["restore"], Value::Null);
        assert_eq!(
            native::restore_fork("claude", &parent, &unsaved).unwrap().1,
            [
                "--resume",
                &parent,
                "--fork-session",
                "--session-id",
                &unsaved
            ]
        );
        assert!(native::restore_fork("codex", &parent, &unsaved).is_err());
        assert!(native::restore_fork("claude", &parent, "--help").is_err());
        let rows = relate(
            SessionAgent::Codex,
            dir.path(),
            &[],
            vec![
                (parent.clone(), unsaved.clone()),
                (other.clone(), unsaved.clone()),
            ],
            &mut warnings,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(warnings.len(), 1);
        assert!(rows
            .iter()
            .all(|r| r["restore"].is_null() && r["available"] == false));
    }

    #[test]
    fn binding_must_match_requested_provider_home_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let request = || Pending::new("claude", "first", Some("original".into()), cwd.to_owned());
        let mut writer = Writer::default();
        for (provider, child, store, path) in [
            ("claude", "first", Some("original"), cwd.to_owned()),
            ("codex", "next", Some("original"), cwd.to_owned()),
            ("claude", "next", Some("other"), cwd.to_owned()),
            ("claude", "next", None, cwd.to_owned()),
            ("claude", "next", Some("original"), cwd.join("other")),
        ] {
            assert!(request()
                .observe(provider, child, store, &path, &mut writer)
                .is_none());
        }
        let legacy = Pending::new("claude", "first", None, cwd.to_owned());
        assert_eq!(
            legacy
                .observe("claude", "next", None, cwd, &mut writer)
                .as_deref(),
            Some("first")
        );
        assert!(writer.worker.is_none());
    }

    #[test]
    fn original_parent_survives_replay_and_store_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session-forks.sqlite");
        for (provider, store, parent) in [
            ("claude", "home", "a"),
            ("claude", "home", "b"),
            ("codex", "home", "c"),
            ("claude", "other", "d"),
        ] {
            save(
                &db,
                &Edge {
                    provider: provider.into(),
                    store: store.into(),
                    parent: parent.into(),
                    child: "child".into(),
                },
            )
            .unwrap();
        }
        assert_eq!(
            stored(&db, "claude", "home").unwrap(),
            [("a".into(), "child".into())]
        );
        assert_eq!(
            stored(&db, "codex", "home").unwrap(),
            [("c".into(), "child".into())]
        );
        assert_eq!(
            stored(&db, "claude", "other").unwrap(),
            [("d".into(), "child".into())]
        );
    }

    #[test]
    fn gtk_source_is_read_only_and_scoped_to_the_canonical_home() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-flow.sqlite");
        let home = dir.path().canonicalize().unwrap();
        let key = |provider: &str, id: &str, home: &Path| {
            serde_json::to_string(&SessionKey {
                provider: provider.into(),
                id: id.into(),
                home: home.into(),
            })
            .unwrap()
        };
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE forks (child TEXT PRIMARY KEY, parent TEXT NOT NULL); PRAGMA user_version=4;").unwrap();
        let parent = key("claude", "parent", &home);
        for child in [
            key("claude", "child", &home),
            key("codex", "child", &home),
            key("claude", "unrelated", &home.join("elsewhere")),
        ] {
            db.execute("INSERT INTO forks VALUES (?1,?2)", params![child, parent])
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            gtk(&path, "claude", &home).unwrap(),
            [("parent".into(), "child".into())]
        );
        assert!(gtk(&path, "codex", &home).unwrap().is_empty());
        assert_eq!(before, std::fs::read(&path).unwrap());
        db.execute_batch("PRAGMA user_version=5").unwrap();
        assert!(gtk(&path, "claude", &home).is_err());
    }
}
