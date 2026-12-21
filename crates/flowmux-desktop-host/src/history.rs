// SPDX-License-Identifier: GPL-3.0-or-later
//! A panel-scoped reader. Only indices cross stdin, never transcript paths.
use super::*;
use flowmux_session_history::{list_sessions, SessionAgent};
use serde_json::{json, Value};

// GTK stores scoped launches only for Gemini and Cline. Never accept an
// arbitrary environment or arbitrary provider options from a saved profile.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    #[serde(skip)]
    variables: &'static [&'static str],
    pub environment: HashMap<String, String>,
    pub arguments: Vec<String>,
}
impl Storage {
    pub fn validate(&mut self, provider: &str) -> Result<()> {
        let agent = SessionAgent::from_name(provider).ok_or_else(|| anyhow!("Unknown agent"))?;
        ensure!(
            matches!(agent, SessionAgent::Gemini | SessionAgent::Cline),
            "Unexpected storage overrides"
        );
        self.variables = agent.home_variables();
        for (key, value) in &self.environment {
            let path = std::path::Path::new(value);
            ensure!(
                agent.home_variables().contains(&key.as_str())
                    && !value.chars().any(char::is_control)
                    && path.is_absolute()
                    && path.is_dir(),
                "Invalid agent storage path for {key}"
            );
        }
        let mut seen = std::collections::HashSet::new();
        for pair in self.arguments.chunks(2) {
            let key = match pair[0].as_str() {
                "--config" => "CLINE_DIR",
                "--data-dir" => "CLINE_DATA_DIR",
                _ => anyhow::bail!("Unknown storage flag"),
            };
            ensure!(
                agent == SessionAgent::Cline
                    && pair.len() == 2
                    && seen.insert(key)
                    && self.environment.get(key) == Some(&pair[1]),
                "Invalid Cline storage"
            );
        }
        Ok(())
    }

    pub fn clears(&self, key: &str) -> bool {
        key != "HOME" && self.variables.contains(&key)
    }
}

#[test]
fn scoped_resume_rechecks_paths_and_flags() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_string_lossy().to_string();
    let mut s = Storage {
        variables: &[],
        environment: HashMap::from([("CLINE_DIR".into(), path.clone())]),
        arguments: vec!["--config".into(), path.clone()],
    };
    s.validate("cline").unwrap();
    assert!(s.validate("gemini").is_err());
    s.arguments[0] = "--yolo".into();
    assert!(s.validate("cline").is_err());
    s.arguments.clear();
    s.environment = HashMap::from([("PATH".into(), path.clone())]);
    assert!(s.validate("cline").is_err());
    s.environment = HashMap::from([("GEMINI_CLI_HOME".into(), path)]);
    s.validate("gemini").unwrap();
    drop(root);
    assert!(s.validate("gemini").is_err());
}

pub fn resume(provider: &str, id: &str, yolo: bool) -> Result<(String, Vec<String>)> {
    let agent = SessionAgent::from_name(provider).ok_or_else(|| anyhow!("Unknown agent"))?;
    let command = agent.resume_command(id)?;
    let mut parts = command.split_ascii_whitespace().map(str::to_owned);
    let program = parts.next().unwrap();
    let mut args: Vec<_> = parts.collect();
    if yolo {
        args.extend(auto_flags(provider)?);
    }
    Ok((program, args))
}

pub fn auto_flags(provider: &str) -> Result<Vec<String>> {
    let agent = SessionAgent::from_name(provider).ok_or_else(|| anyhow!("Unknown agent"))?;
    let flags = match agent {
        SessionAgent::Claude => {
            "--allow-dangerously-skip-permissions --permission-mode bypassPermissions"
        }
        SessionAgent::Codex => "--dangerously-bypass-approvals-and-sandbox",
        SessionAgent::OpenCode => "--auto",
        SessionAgent::Antigravity => "--dangerously-skip-permissions",
        SessionAgent::Cline | SessionAgent::Gemini => "--yolo",
    };
    Ok(flags.split_ascii_whitespace().map(str::to_owned).collect())
}

fn reply(value: Value) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &value)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

pub fn home(agent: SessionAgent, isolated: Option<&std::path::Path>) -> Result<PathBuf> {
    agent
        .history_home(|key| {
            if let Some(root) = isolated {
                return (key == "HOME").then(|| root.to_owned());
            }
            std::env::var_os(key).map(PathBuf::from).or_else(|| {
                if key == "HOME" {
                    std::env::home_dir()
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| anyhow!("Missing history home"))
}

pub fn run(lineage: bool) -> Result<()> {
    let isolated = std::env::args_os().nth(3).map(PathBuf::from);
    if lineage {
        let cwd = std::env::args_os()
            .nth(2)
            .ok_or_else(|| anyhow!("Missing project"))?;
        return reply(lineage::collect(
            std::path::Path::new(&cwd),
            isolated.as_deref(),
        )?);
    }
    let agent = std::env::args()
        .nth(2)
        .and_then(|s| SessionAgent::from_name(&s))
        .ok_or_else(|| anyhow!("Unknown agent"))?;
    let sessions = list_sessions(agent, &home(agent, isolated.as_deref())?)?;
    let rows:Vec<_> = sessions.iter().enumerate().map(|(index,s)| json!({
        "index":index,"sessionId":s.id,"title":s.title,"summary":s.summary,"cwd":s.cwd,
        "updated":s.modified.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis()
    })).collect();
    reply(json!({"rows":rows}))?;
    drop(rows);
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let result = (|| -> Result<Value> {
            let s = request["index"]
                .as_u64()
                .and_then(|i| sessions.get(i as usize))
                .ok_or_else(|| anyhow!("Unknown session"))?;
            if request["action"] == "preview" {
                return Ok(json!({"preview":s.preview()?}));
            }
            desktop::check_dir(&s.cwd)?;
            s.resume_command()?;
            if request["action"] == "chat" {
                ensure!(
                    matches!(
                        agent,
                        SessionAgent::Codex | SessionAgent::Claude | SessionAgent::Gemini
                    ),
                    "Unsupported chat provider"
                );
                let (messages, _) = s.messages(2 * 1024 * 1024)?;
                let rows: Vec<_> = messages
                    .into_iter()
                    .map(|m| json!({"own":m.user,"body":m.text}))
                    .collect();
                return Ok(json!({"messages":rows}));
            }
            ensure!(request["action"] == "terminal", "Unknown history action");
            Ok(json!({}))
        })();
        reply(result.unwrap_or_else(|err| json!({"error":err.to_string()})))?;
    }
    Ok(())
}

#[test]
fn native_resume_uses_only_validated_provider_arguments() {
    let id = "e5cc1111-67a5-4310-99b9-4731259121ae";
    assert_eq!(
        resume("codex", id, false).unwrap(),
        ("codex".into(), vec!["resume".into(), id.into()])
    );
    assert_eq!(resume("claude", id, false).unwrap().1, ["--resume", id]);
    assert!(resume("opencode", "ses_bad;exit", false).is_err());
    assert!(resume("cmd", id, false).is_err());
    assert!(resume("codex", "--help", false).is_err());
    assert_eq!(
        resume("gemini", id, true).unwrap().1,
        ["--resume", id, "--yolo"]
    );
}
