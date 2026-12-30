// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use flowmux_core::{EditorFileState, EditorSessionState, SurfaceKind};
use std::{collections::HashSet, path::Path};

// Bound process and thread creation separately from tool tabs.
pub const MAX_TERMINALS: usize = 128;
pub const MAX_LAYOUT_BYTES: u64 = 8 * 1024 * 1024;

pub fn check_dir(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && !path.to_string_lossy().starts_with(r"\\") && path.is_dir(),
        "Invalid local folder: {}",
        path.display()
    );
    Ok(())
}
pub fn check_program(program: &str) -> Result<()> {
    if let Some(dest) = program.strip_prefix("ssh:") {
        ensure!(dest.len() <= 255, "SSH destination is too long");
        flowmux_core::SshTarget::parse(dest).map_err(anyhow::Error::msg)?;
    } else {
        ensure!(
            matches!(
                program,
                "codex" | "claude" | "gemini" | "opencode" | "agy" | "cline"
            ),
            "Unsupported program"
        );
    }
    Ok(())
}
fn single_file(path: PathBuf) -> EditorSessionState {
    EditorSessionState {
        active_file: Some(path.clone()),
        open_files: vec![EditorFileState {
            path,
            cursor_line: 1,
            cursor_column: 1,
            scroll_top: 0.0,
        }],
        ..Default::default()
    }
}

// Early desktop profiles used the file itself as the workspace root.
fn migrate_editors(pane: &mut Pane) {
    match pane {
        Pane::Split { first, second, .. } => {
            migrate_editors(first);
            migrate_editors(second);
        }
        Pane::Leaf {
            content: PaneContent::Tabs { surfaces, .. },
            ..
        } => {
            for t in surfaces {
                if let SurfaceKind::Editor {
                    workspace_root,
                    session,
                } = &mut t.kind
                {
                    if session.open_files.is_empty() && workspace_root.is_file() {
                        *session = single_file(workspace_root.clone());
                        workspace_root.pop();
                    }
                }
            }
        }
        _ => {}
    }
}

impl Layout {
    pub fn directory(&mut self, id: SurfaceId, cwd: PathBuf) -> Result<bool> {
        let (i, p) = self.locate(id)?;
        Ok(self.spaces[i].root.set_surface_cwd(p, id, cwd))
    }
    // A fork can finish after a tab switch or move. Resolve the source
    // again and never bind the branch to an unrelated active chat.
    pub fn chat_branch(&mut self, source: SurfaceId) -> Result<SurfaceId> {
        let (index, pane) = self.locate(source)?;
        let space = &mut self.spaces[index];
        ensure!(space.background.is_none(), "Reopen the conversation first");
        let root = &mut space.root;
        let Some(PaneContent::Tabs { active, surfaces }) = root.find_leaf_content(pane) else {
            anyhow::bail!("No chat tabs");
        };
        let at = surfaces
            .iter()
            .position(|t| t.id == source)
            .ok_or_else(|| anyhow!("Chat closed"))?;
        let SurfaceKind::Chat { agent, cwd, .. } = &surfaces[at].kind else {
            anyhow::bail!("Select a chat to fork");
        };
        let tab = PaneSurface::chat(agent.clone(), cwd.clone());
        let child = root
            .insert_surface_into_leaf(pane, tab, at + 1)
            .ok_or_else(|| anyhow!("Missing chat pane"))?;
        if active != source {
            root.set_active_surface(pane, active);
        }
        Ok(child)
    }
    pub fn surface(
        &mut self,
        pane: PaneId,
        kind: &str,
        value: String,
        folder: Option<PathBuf>,
    ) -> Result<SurfaceId> {
        let i = self.pane(pane)?;
        let cwd = if let Some(path) = folder {
            ensure!(kind == "chat", "Only a chat can supply a saved project");
            check_dir(&path)?;
            path
        } else {
            self.spaces[i].tab_cwd(pane)
        };
        let space = self.spaces[i].cwd.clone();
        let root = &mut self.spaces[i].root;
        let tab = match kind {
            "browser" => PaneSurface::browser("Browser", value),
            "chat"
                if matches!(
                    value.as_str(),
                    "codex" | "claude" | "gemini" | "opencode" | "agy" | "cline"
                ) =>
            {
                PaneSurface::chat(value, cwd)
            }
            "editor" => {
                let path = PathBuf::from(value);
                ensure!(
                    path.is_absolute() && path.is_file(),
                    "Choose an existing file"
                );
                // As in GTK, the editor covers the workspace, not a terminal's `cd`.
                // Files lists resolved paths, so also compare the resolved folder.
                let resolved = std::fs::canonicalize(&space).unwrap_or_else(|_| space.clone());
                let base = if let Some(folder) = [space, resolved, cwd]
                    .into_iter()
                    .find(|folder| path.starts_with(folder))
                {
                    folder
                } else {
                    path.parent()
                        .ok_or_else(|| anyhow!("Missing editor folder"))?
                        .to_owned()
                };
                let mut tab = PaneSurface::editor(
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    base,
                );
                if let SurfaceKind::Editor { session, .. } = &mut tab.kind {
                    *session = single_file(path);
                }
                tab
            }
            _ => return Err(anyhow!("Unknown tab kind")),
        };
        let id = tab.id;
        root.add_surface_to_leaf(pane, tab)
            .ok_or_else(|| anyhow!("Invalid pane"))?;
        self.activate(id)?;
        Ok(id)
    }
    pub fn load_layout(file: &Path) -> Result<(Self, Vec<Launch>)> {
        let file = File::open(file)?;
        ensure!(
            file.metadata()?.len() <= MAX_LAYOUT_BYTES,
            "Layout too large"
        );
        let mut layout: Self = serde_json::from_reader(file)?;
        let launches = layout.launches()?;
        Ok((layout, launches))
    }
    fn launches(&mut self) -> Result<Vec<Launch>> {
        let mut workspaces = HashSet::new();
        let mut leaves = HashSet::new();
        let mut ids = HashSet::new();
        let mut launches = vec![];
        let mut ssh_tabs = 0;
        let mut relays = Vec::new();
        for w in &mut self.spaces {
            ensure!(workspaces.insert(w.id), "Duplicate workspace");
            // Older profiles kept destinations only in the per-tab map.
            if w.ssh.is_none() {
                w.ssh = w
                    .root
                    .active_surface_id(w.focus)
                    .and_then(|id| self.ssh.get(&id))
                    .cloned();
            }
            if let Some(connection) = &w.ssh {
                connection.target()?;
            }
            migrate_editors(&mut w.root);
            let mut panes = vec![];
            w.root.for_each_leaf(|p| panes.push(p));
            ensure!(panes.contains(&w.focus), "Invalid focus");
            for pane in panes {
                ensure!(leaves.insert(pane), "Duplicate pane");
                let Some(PaneContent::Tabs { active, surfaces }) = w.root.find_leaf_content(pane)
                else {
                    return Err(anyhow!("Invalid tabs"));
                };
                ensure!(
                    surfaces.iter().any(|t| t.id == active),
                    "Missing active tab"
                );
                for tab in surfaces {
                    ensure!(ids.insert(tab.id), "Duplicate tab");
                    // Older profiles only saved paths on individual surfaces.
                    if w.cwd.as_os_str().is_empty() {
                        match &tab.kind {
                            SurfaceKind::Terminal {
                                cwd: Some(path), ..
                            }
                            | SurfaceKind::Chat { cwd: path, .. }
                            | SurfaceKind::Editor {
                                workspace_root: path,
                                ..
                            } if check_dir(path).is_ok() => w.cwd = path.clone(),
                            _ => {}
                        }
                    }
                    if let SurfaceKind::Terminal { cwd, .. } = tab.kind {
                        // A clean restart must neither take over a live view elsewhere
                        // nor silently replace a relay with a local shell.
                        if tab.agent_binding.is_some() {
                            relays.push(tab.id);
                            continue;
                        }
                        if let Some(dest) = self.ssh.get(&tab.id) {
                            dest.target()?;
                            ssh_tabs += 1;
                            // Never initiate network access just by loading saved state.
                            continue;
                        }
                        ensure!(launches.len() < MAX_TERMINALS, "Too many desktop terminals");
                        let cwd = cwd
                            .filter(|c| check_dir(c).is_ok())
                            .or_else(|| check_dir(&w.cwd).ok().map(|_| w.cwd.clone()))
                            .unwrap_or(std::env::current_dir()?);
                        w.root.set_surface_cwd(pane, tab.id, cwd.clone());
                        launches.push(Launch {
                            team_agent: false,
                            #[cfg(windows)]
                            direct: false,
                            storage: None,
                            #[cfg(unix)]
                            resume: false,
                            args: vec![],
                            shell: None,
                            workspace: w.id,
                            pane,
                            id: tab.id,
                            cwd,
                            program: None,
                        });
                    }
                }
            }
            if w.cwd.as_os_str().is_empty() {
                w.cwd = std::env::current_dir()?;
            }
        }
        ensure!(
            self.current.is_some_and(|id| workspaces.contains(&id)),
            "Invalid workspace"
        );
        ensure!(ssh_tabs == self.ssh.len(), "Invalid SSH tab");
        for id in relays {
            self.close(id);
        }
        Ok(launches)
    }
}
impl Host {
    pub fn restore(
        &mut self,
        file: &Path,
        mut saved: HashMap<SurfaceId, native::restore_agents::Saved>,
    ) -> Result<()> {
        let (mut layout, launches) = Layout::load_layout(file)?;
        let mut children = vec![];
        let mut resumed = vec![];
        for launch in launches {
            let child = match saved.remove(&launch.id).map(|s| s.spawn(&launch)) {
                Some(Ok(child)) => {
                    resumed.push(launch.id);
                    child
                }
                Some(Err(error)) => {
                    eprintln!("Cannot resume terminal agent: {error}");
                    platform::spawn(&launch)?
                }
                None => platform::spawn(&launch)?,
            };
            layout.record_child(launch.id, &child);
            children.push((launch.id, child));
        }
        self.state = layout;
        if !resumed.is_empty() {
            self.out
                .json(&serde_json::json!({"resumedAgents":resumed}))?;
        }
        self.out.layout(&mut self.state)?;
        for (id, child) in children {
            self.sessions.insert(
                id,
                child.attach(id, self.out.clone(), self.events.clone(), false),
            );
        }
        Ok(())
    }
}
#[test]
fn restoring_old_editor_converts_file_root_once_and_keeps_tab_identity() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let path = std::env::current_exe().unwrap();
    let old = PaneSurface::editor("legacy", path.clone());
    let id = old.id;
    layout.spaces[0]
        .root
        .add_surface_to_leaf(first.pane, old)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(layout.launches().unwrap().len(), 1);
        let Some(PaneContent::Tabs { surfaces, .. }) =
            layout.spaces[0].root.find_leaf_content(first.pane)
        else {
            panic!("missing pane")
        };
        let tab = surfaces.iter().find(|t| t.id == id).unwrap();
        let SurfaceKind::Editor {
            workspace_root,
            session,
        } = &tab.kind
        else {
            panic!("missing editor")
        };
        assert_eq!(workspace_root, path.parent().unwrap());
        assert_eq!(session, &single_file(path.clone()));
    }
}

#[test]
fn editor_covers_the_workspace_after_the_terminal_changes_folder() {
    let temp = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(temp.path()).unwrap();
    std::fs::create_dir(project.join("src")).unwrap();
    std::fs::create_dir(project.join("other")).unwrap();
    for name in ["notes.md", "src/main.rs", "other/file.txt"] {
        std::fs::write(project.join(name), "").unwrap();
    }
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let mut root = |space: PathBuf, shell: &str, file: &str| {
        layout.spaces[0].cwd = space;
        layout.directory(first.id, project.join(shell)).unwrap();
        let file = project.join(file).to_string_lossy().into_owned();
        let id = layout.surface(first.pane, "editor", file, None).unwrap();
        let tab = layout.spaces[0].root.find_surface_ref(first.pane, id);
        let SurfaceKind::Editor { workspace_root, .. } = &tab.unwrap().kind else {
            panic!("missing editor")
        };
        workspace_root.clone()
    };
    assert_eq!(root(project.clone(), "src", "src/main.rs"), project);
    assert_eq!(root(project.clone(), "src", "notes.md"), project);
    // A workspace saved through a link still contains the resolved file.
    #[cfg(unix)]
    {
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&project, &link).unwrap();
        assert_eq!(root(link, "src", "notes.md"), project);
    }
    // Outside the workspace, keep the terminal's folder, then the file's own.
    let src = project.join("src");
    assert_eq!(
        root(src.clone(), "other", "other/file.txt"),
        project.join("other")
    );
    assert_eq!(root(src, "src", "notes.md"), project);
}

#[test]
fn branch_keeps_source_agent_and_path_even_after_a_tab_switch() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    assert!(layout.chat_branch(first.id).is_err());
    let cwd = std::env::current_dir().unwrap().join("project");
    let parent = PaneSurface::chat("claude".into(), cwd.clone());
    let id = parent.id;
    layout.spaces[0]
        .root
        .add_surface_to_leaf(first.pane, parent)
        .unwrap();
    let child = layout.chat_branch(id).unwrap();
    assert_eq!(
        layout.spaces[0].root.active_surface_id(first.pane),
        Some(child)
    );
    let second = layout.chat_branch(id).unwrap();
    let Some(PaneContent::Tabs { active, surfaces }) =
        layout.spaces[0].root.find_leaf_content(first.pane)
    else {
        panic!()
    };
    assert_eq!(active, child);
    assert_eq!(surfaces[2].id, second);
    assert!(
        matches!(&surfaces[2].kind, SurfaceKind::Chat { agent, cwd: path, .. } if agent=="claude" && path==&cwd)
    );
    let root = &mut layout.spaces[0].root;
    assert!(!root.switch_chat_agent(first.pane, first.id, "claude", "codex"));
    assert!(!root.switch_chat_agent(first.pane, id, "claude", "other"));
    assert!(root.switch_chat_agent(first.pane, id, "claude", "codex"));
    assert!(!root.switch_chat_agent(first.pane, id, "claude", "codex"));
    assert_eq!(root.active_surface_id(first.pane), Some(child));
    assert_eq!(root.surface_title(first.pane, id), Some("codex Chat"));
    root.rename_surface(first.pane, id, "Design".into());
    assert!(root.switch_chat_agent(first.pane, id, "codex", "claude"));
    assert_eq!(root.surface_title(first.pane, id), Some("Design"));
}

#[test]
fn restart_drops_relays_without_replaying_or_replacing_them() {
    let mut layout = Layout::default();
    let t = layout.add(None, None).unwrap();
    let binding = flowmux_core::AgentViewBinding {
        instance: flowmux_core::AgentInstanceId::new(),
        epoch: uuid::Uuid::new_v4(),
    };
    for pane in [Some(t.pane), None] {
        layout
            .add_bound(pane, None, Some((binding, t.cwd.clone())))
            .unwrap();
    }
    let mut restored: Layout =
        serde_json::from_value(serde_json::to_value(layout).unwrap()).unwrap();
    let launches = restored.launches().unwrap();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].id, t.id);
    assert_eq!(restored.spaces.len(), 1);
    assert_eq!(restored.current, Some(t.workspace));
    assert_eq!(
        restored.spaces[0].root.active_surface_id(t.pane),
        Some(t.id)
    );
}

#[test]
fn restore_counts_only_terminals_and_still_rejects_duplicate_tabs() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    for _ in 1..MAX_TERMINALS {
        layout.add(Some(first.pane), None).unwrap();
    }
    layout
        .surface(first.pane, "browser", "about:blank".into(), None)
        .unwrap();
    assert_eq!(layout.launches().unwrap().len(), MAX_TERMINALS);
    let extra = layout.add(Some(first.pane), None).unwrap();
    assert!(layout.launches().is_err());
    layout.close(extra.id);
    let mut saved = serde_json::to_value(layout).unwrap();
    let tabs = &mut saved["spaces"][0]["root"]["content"]["surfaces"];
    tabs[1]["id"] = tabs[0]["id"].clone();
    let mut invalid: Layout = serde_json::from_value(saved).unwrap();
    assert!(invalid.launches().is_err());
}

#[test]
fn old_layout_recovers_workspace_directory_before_the_terminal_closes() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let project = std::env::temp_dir();
    layout.directory(first.id, project.clone()).unwrap();
    layout
        .surface(first.pane, "browser", "about:blank".into(), None)
        .unwrap();
    let mut saved = serde_json::to_value(layout).unwrap();
    saved["spaces"][0].as_object_mut().unwrap().remove("cwd");
    let mut restored: Layout = serde_json::from_value(saved).unwrap();
    restored.launches().unwrap();
    restored.close(first.id);
    assert_eq!(restored.add(Some(first.pane), None).unwrap().cwd, project);
}

#[test]
fn restore_skips_tools_and_ignores_stale_pids() {
    let mut l = Layout::default();
    let first = l.add(None, None).unwrap();
    l.surface(first.pane, "chat", "codex".into(), None).unwrap();
    l.surface(first.pane, "browser", "about:blank".into(), None)
        .unwrap();
    l.pids.insert(first.id, 1);
    let mut restored: Layout = serde_json::from_value(serde_json::to_value(l).unwrap()).unwrap();
    assert!(restored.pids.is_empty());
    assert_eq!(restored.launches().unwrap().len(), 1);
    assert!(check_program("ssh:-oProxyCommand").is_err());
    assert!(check_program("ssh:user@host;pwd").is_err());
}
