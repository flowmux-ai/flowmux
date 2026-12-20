// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot fallback if a host kept in the background dies before reconnection.
//! A live daemon reconnects to the original processes and never comes here.
use super::*;
use std::{fs, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Saved {
    agent: String,
    session: String,
    store: String,
    cwd: PathBuf,
}

type SavedTabs = HashMap<SurfaceId, Saved>;
const MAX_BYTES: u64 = 512 * 1024;

fn path() -> Option<PathBuf> {
    std::env::var_os("FLOWMUX_DESKTOP_AGENT_FILE").map(PathBuf::from)
}

fn take_file(path: &Path, enabled: bool) -> Result<SavedTabs> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(e.into()),
    };
    ensure!(meta.is_file(), "Expected regular session file");
    let data = if enabled && meta.len() <= MAX_BYTES {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        Some(bytes)
    } else {
        None
    };
    // Consume before interpreting anything. Disabling restore, a bad record,
    // or a failed provider launch must never cause a later retry.
    fs::remove_file(path)?;
    let Some(bytes) = data else {
        return Ok(HashMap::new());
    };
    ensure!(bytes.len() as u64 <= MAX_BYTES, "Session file too large");
    let records: SavedTabs = serde_json::from_slice(&bytes)?;
    ensure!(records.len() <= 128, "Too many saved terminal sessions");
    Ok(records)
}

pub(crate) fn discard() -> Result<()> {
    if let Some(path) = path() {
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn take() -> SavedTabs {
    let Some(path) = path() else {
        return HashMap::new();
    };
    take_file(
        &path,
        std::env::var("FLOWMUX_DESKTOP_RESUME_AGENTS").as_deref() == Ok("1"),
    )
    .unwrap_or_else(|e| {
        eprintln!("Cannot read saved terminal sessions: {e}");
        HashMap::new()
    })
}

impl Saved {
    fn capture(binding: &Binding, process: &Provider) -> Option<Self> {
        if !binding.live() || binding.provider != *process || process.birth.is_none() {
            return None;
        }
        let store = binding.store.as_ref()?;
        if *store != store_key::for_agent(&process.name) {
            return None;
        }
        Some(Self {
            agent: process.name.clone(),
            session: binding.session.clone(),
            store: store.clone(),
            cwd: binding.cwd.clone(),
        })
    }

    fn args(&self, cwd: &Path) -> Result<Vec<String>> {
        let args = resume_args(&self.agent, &self.session)?;
        ensure!(
            self.store == store_key::for_agent(&self.agent),
            "Provider home changed"
        );
        desktop::check_dir(&self.cwd)?;
        ensure!(self.cwd == cwd, "Terminal directory changed");
        Ok(args)
    }

    pub(crate) fn spawn(self, launch: &Launch) -> Result<Spawned> {
        let ctx = Launch {
            args: self.args(&launch.cwd)?,
            program: Some(program(&self.agent)?.into()),
            #[cfg(unix)]
            resume: true,
            ..launch.clone()
        };
        platform::spawn(&ctx)
    }
}

/// The provider's executable. Process scans name Antigravity `antigravity`,
/// but its CLI is `agy`.
fn program(agent: &str) -> Result<&'static str> {
    Ok(flowmux_session_history::SessionAgent::from_name(agent)
        .ok_or_else(|| anyhow!("Unsupported provider"))?
        .resume_parts()
        .0)
}

impl Host {
    pub(crate) fn save_agents(&self) -> Result<()> {
        let Some(path) = path() else { return Ok(()) };
        // Keep running can be chosen multiple times. Never reuse a stale binding.
        discard()?;
        if self.bindings.is_empty() {
            return Ok(());
        }
        // Poll again on shutdown. A CLI can return to the prompt between
        // regular scans, or another process can have taken its PID.
        let live = activity::scan(&self.state.pids);
        let mut saved = SavedTabs::new();
        for (id, binding) in &self.bindings {
            if let Some(record) = live.get(id).and_then(|p| Saved::capture(binding, p)) {
                saved.insert(*id, record);
            }
        }
        if saved.is_empty() {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&saved)?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "Too many saved session details"
        );
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path)?.write_all(&bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SESSION: &str = "31fb54ca-ac7c-43eb-a449-1cf605d73528";
    fn saved() -> Saved {
        Saved {
            agent: "codex".into(),
            session: SESSION.into(),
            store: store_key::for_agent("codex"),
            cwd: std::env::current_dir().unwrap(),
        }
    }
    #[test]
    fn restore_uses_only_provider_resume_forms_in_the_same_directory_and_store() {
        let mut s = saved();
        let cwd = s.cwd.clone();
        assert_eq!(s.args(&cwd).unwrap(), ["resume", SESSION]);
        assert!(s.args(&cwd.join("unrelated")).is_err());
        s.store.clear();
        assert!(s.args(&cwd).is_err());
        assert_eq!(
            resume_args("claude", SESSION).unwrap(),
            ["--resume", SESSION]
        );
        assert_eq!(
            resume_args("opencode", "ses_abc").unwrap(),
            ["--session", "ses_abc"]
        );
        for key in [
            "--last",
            "ses_a;echo",
            "ses_x y",
            "",
            "ABC",
            "00000000-0000-0000-0000-000000000000",
        ] {
            for agent in ["claude", "codex", "opencode"] {
                assert!(resume_args(agent, key).is_err());
            }
        }
        assert!(resume_args("ssh:example", SESSION).is_err());
        // Every provider GTK restores is relaunched with its own executable.
        for (agent, key, program_name, args) in [
            ("gemini", SESSION, "gemini", vec!["--resume", SESSION]),
            (
                "antigravity",
                SESSION,
                "agy",
                vec!["--conversation", SESSION],
            ),
            (
                "cline",
                "1760000000000_abc",
                "cline",
                vec!["--id", "1760000000000_abc", "--tui"],
            ),
        ] {
            assert_eq!(resume_args(agent, key).unwrap(), args, "{agent}");
            assert_eq!(program(agent).unwrap(), program_name);
        }
        assert!(resume_args("cline", "conv_abc").is_err());
        assert!(program("ssh:example").is_err());
    }
    #[test]
    fn missing_marker_ended_session_and_replaced_process_are_not_saved() {
        let process = Provider {
            name: "codex".into(),
            pid: 100,
            birth: Some(120),
        };
        let mut binding = Binding {
            provider: process.clone(),
            session: SESSION.into(),
            store: None,
            parent: None,
            epoch: 1,
            latest: 1,
            cwd: std::env::current_dir().unwrap(),
            turn: Turn::default(),
        };
        assert!(Saved::capture(&binding, &process).is_none());
        binding.store = Some(store_key::for_agent("codex"));
        assert!(Saved::capture(&binding, &process).is_some());
        assert!(Saved::capture(
            &binding,
            &Provider {
                birth: Some(121),
                ..process.clone()
            }
        )
        .is_none());
        binding.session.clear();
        assert!(Saved::capture(&binding, &process).is_none());
    }
    #[test]
    fn discard_disabled_and_invalid_records_and_never_reuse_an_id() {
        let id = SurfaceId::new();
        let file = std::env::temp_dir().join(format!("flowmux-resume-{id}.json"));
        for enabled in [true, false] {
            fs::write(
                &file,
                serde_json::to_vec(&HashMap::from([(id, saved())])).unwrap(),
            )
            .unwrap();
            assert_eq!(
                take_file(&file, enabled).unwrap().contains_key(&id),
                enabled
            );
            assert!(take_file(&file, true).unwrap().is_empty());
        }
        let mut malformed = serde_json::to_value(saved()).unwrap();
        malformed["command"] = json!("ignored");
        fs::write(
            &file,
            serde_json::to_vec(&HashMap::from([(id, malformed)])).unwrap(),
        )
        .unwrap();
        assert!(take_file(&file, true).is_err());
        assert!(!file.exists());
    }
}
