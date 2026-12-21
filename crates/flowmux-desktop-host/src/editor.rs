// SPDX-License-Identifier: GPL-3.0-or-later
//! On-demand stdio worker shared by the desktop's Monaco surfaces. Only
//! filenames and view state travel to the PTY host, never document content.
use anyhow::{anyhow, ensure, Result};
use flowmux_core::{EditorFileState, EditorSessionState, SurfaceId};
use flowmux_editor::{
    index_workspace_files, parse_editor_message, search_workspace, EditorMessage, EditorSession,
    EditorViewState, HostMessage, RecoveryStore, SearchCancellation, EDITOR_ZOOM_DEFAULT,
    EDITOR_ZOOM_MAX, EDITOR_ZOOM_MIN,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Request {
    id: SurfaceId,
    epoch: u64,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum Action {
    Mount {
        root: PathBuf,
        session: EditorSessionState,
    },
    Message {
        raw: String,
    },
    Poll,
    Refresh,
    Finish {
        request: String,
        choice: Choice,
    },
    Close,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Check,
    Save,
    Discard,
}

// As GTK, the last zoom a user chose is the default for the next editor.
const LAST_ZOOM: &str = "last-editor-zoom";

fn last_zoom(profile: &Path) -> u16 {
    std::fs::read_to_string(profile.join(LAST_ZOOM))
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|z| (EDITOR_ZOOM_MIN..=EDITOR_ZOOM_MAX).contains(z))
        .unwrap_or(EDITOR_ZOOM_DEFAULT)
}

struct Editor {
    profile: PathBuf,
    root: PathBuf,
    state: EditorSessionState,
    session: EditorSession,
    recovery: RecoveryStore,
    search: Option<(String, SearchCancellation)>,
}

fn reply(id: SurfaceId, epoch: u64, mut body: Value) -> Result<()> {
    body["editor"] = json!(id);
    body["epoch"] = json!(epoch);
    let mut writer = io::stdout().lock();
    serde_json::to_writer(&mut writer, &body)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

impl Editor {
    fn open(
        profile: &Path,
        id: SurfaceId,
        root: PathBuf,
        mut state: EditorSessionState,
    ) -> Result<Self> {
        state.zoom_percent.get_or_insert_with(|| last_zoom(profile));
        let recovery = RecoveryStore::new_scoped(profile, &root, &id.to_string())?;
        let mut session = EditorSession::with_recovery_store(&root, recovery.clone())?;
        let mut first_error = None;
        for file in &state.open_files {
            if let Err(e) = session.restore_document(
                &file.path,
                EditorViewState {
                    cursor_line: file.cursor_line,
                    cursor_column: file.cursor_column,
                    scroll_top: file.scroll_top,
                },
            ) {
                first_error.get_or_insert(e);
            }
        }
        if let Some(e) = first_error {
            if session.session_snapshot().open_files.is_empty() {
                return Err(e.into());
            }
        }
        if let Some(path) = &state.active_file {
            session.activate_path(path)
        }
        Ok(Self {
            profile: profile.to_owned(),
            root,
            state,
            session,
            recovery,
            search: None,
        })
    }

    fn recover(&mut self) -> Result<()> {
        for op in self.session.take_recovery_operations() {
            self.recovery.apply(&op)?;
        }
        Ok(())
    }

    fn cancel(&mut self) {
        if let Some((_, cancel)) = self.search.take() {
            cancel.cancel()
        }
    }

    fn search(
        &mut self,
        id: SurfaceId,
        epoch: u64,
        request_id: String,
        query: Option<(String, flowmux_editor::SearchOptions)>,
    ) -> Result<()> {
        self.cancel();
        let cancellation = SearchCancellation::default();
        self.search = Some((request_id.clone(), cancellation.clone()));
        let root = self.root.clone();
        let documents = if query.is_some() {
            self.session.search_documents()
        } else {
            Vec::new()
        };
        std::thread::Builder::new()
            .name("editor-search".into())
            .spawn(move || {
                let response = if let Some((query, mut options)) = query {
                    options.max_results = options
                        .max_results
                        .min(flowmux_editor::DEFAULT_MAX_SEARCH_RESULTS);
                    options.max_file_bytes = options
                        .max_file_bytes
                        .min(flowmux_editor::DEFAULT_MAX_SEARCH_FILE_BYTES);
                    let (result, error) = match search_workspace(
                        &root,
                        &query,
                        &options,
                        &documents,
                        &cancellation,
                    ) {
                        Ok(result) => (result, None),
                        Err(e) => (Default::default(), Some(e.to_string())),
                    };
                    HostMessage::WorkspaceSearchCompleted {
                        request_id,
                        result,
                        error,
                    }
                } else {
                    let mut paths = index_workspace_files(&root, 2001, &cancellation);
                    let truncated = paths.len() > 2000;
                    paths.truncate(2000);
                    let paths = paths
                        .into_iter()
                        .filter_map(|p| {
                            let relative = p.strip_prefix(&root).ok()?.to_str()?;
                            #[cfg(windows)]
                            let relative = relative.replace(std::path::MAIN_SEPARATOR, "/");
                            Some(relative.to_owned())
                        })
                        .collect();
                    HostMessage::QuickOpenCompleted {
                        request_id,
                        paths,
                        truncated,
                    }
                };
                if !cancellation.is_cancelled() {
                    let _ = reply(id, epoch, json!({"messages":[response]}));
                }
            })?;
        Ok(())
    }

    fn dispatch(&mut self, id: SurfaceId, epoch: u64, action: Action) -> Result<()> {
        let mut finish = None;
        let messages = match action {
            Action::Mount { .. } => {
                self.cancel();
                let mut out = self
                    .session
                    .initialize_messages(self.state.zoom_percent.unwrap_or(EDITOR_ZOOM_DEFAULT));
                out.extend(self.session.pending_recovery_messages());
                out
            }
            Action::Message { raw } => {
                let (surface, message) = parse_editor_message(&raw)?;
                ensure!(surface == id.to_string(), "Wrong editor surface");
                match message {
                    EditorMessage::QuickOpenRequested { request_id } => {
                        return self.search(id, epoch, request_id, None)
                    }
                    EditorMessage::WorkspaceSearchRequested {
                        request_id,
                        query,
                        options,
                    } => return self.search(id, epoch, request_id, Some((query, options))),
                    EditorMessage::SearchCancelled { request_id } => {
                        if self
                            .search
                            .as_ref()
                            .is_some_and(|(key, _)| key == &request_id)
                        {
                            self.cancel()
                        }
                        return Ok(());
                    }
                    EditorMessage::SearchResultOpenRequested {
                        path,
                        line,
                        column,
                        length,
                    } => self.session.open_search_result(
                        self.root.join(path),
                        line,
                        column,
                        length,
                    )?,
                    EditorMessage::AddToChatRequested {
                        text,
                        path,
                        first_line,
                        last_line,
                    } => {
                        let relative = Path::new(&path);
                        ensure!(
                            relative
                                .components()
                                .all(|c| matches!(c, std::path::Component::Normal(_))),
                            "Invalid selection path"
                        );
                        let path = self.root.join(relative.components().collect::<PathBuf>());
                        let active = self
                            .session
                            .session_snapshot()
                            .active_file
                            .ok_or_else(|| anyhow!("No active file"))?;
                        ensure!(
                            active == path
                                || active
                                    .strip_prefix(std::fs::canonicalize(&self.root)?)
                                    .is_ok_and(|p| p == relative),
                            "Selection is no longer active"
                        );
                        let lines = if first_line == last_line {
                            first_line.to_string()
                        } else {
                            format!("{first_line}-{last_line}")
                        };
                        let snippet = format!(
                            "`{}:{lines}`\n```\n{}\n```\n",
                            path.display(),
                            text.trim_end_matches('\n')
                        );
                        return reply(id, epoch, json!({"snippet":snippet}));
                    }
                    EditorMessage::ZoomChanged { zoom_percent } => {
                        self.state.zoom_percent = Some(zoom_percent);
                        // A lost default only affects the next new editor.
                        let _ =
                            std::fs::write(self.profile.join(LAST_ZOOM), zoom_percent.to_string());
                        return reply(id, epoch, json!({"session":self.state}));
                    }
                    other => self.session.handle_editor_message(other)?,
                }
            }
            Action::Finish { request, choice } => {
                let (messages, error) = match choice {
                    Choice::Check => (Vec::new(), None),
                    Choice::Save => {
                        let (messages, result) = self.session.save_all_dirty();
                        (messages, result.err().map(|e| e.to_string()))
                    }
                    Choice::Discard => {
                        self.session.discard_all_dirty();
                        (Vec::new(), None)
                    }
                };
                finish = Some((request, error));
                messages
            }
            Action::Poll | Action::Refresh => {
                let (messages, result) = if matches!(action, Action::Refresh) {
                    self.session.poll_external_changes_after_fs_event()
                } else {
                    self.session.poll_external_changes()
                };
                result?;
                if messages.is_empty() {
                    return Ok(());
                }
                messages
            }
            Action::Close => unreachable!(),
        };
        let snapshot = self.session.session_snapshot();
        let state = EditorSessionState {
            active_file: snapshot.active_file,
            open_files: snapshot
                .open_files
                .into_iter()
                .map(|file| EditorFileState {
                    path: file.path,
                    cursor_line: file.view.cursor_line,
                    cursor_column: file.view.cursor_column,
                    scroll_top: file.view.scroll_top,
                })
                .collect(),
            zoom_percent: self.state.zoom_percent,
        };
        let changed = self.session.dirty_document_paths();
        let mut body = json!({"dirty":!changed.is_empty()});
        if let Some((request, error)) = finish {
            body["request"] = json!(request);
            body["files"] = json!(changed
                .iter()
                .map(|p| p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy())
                .collect::<Vec<_>>());
            if let Some(error) = error {
                body["warning"] = json!(error)
            }
        }
        if state != self.state {
            body["session"] = json!(state);
            self.state = state;
        }
        // Always acknowledge an edit even if the profile's recovery storage failed.
        if let Err(e) = self.recover() {
            body["warning"] = json!(e.to_string());
        }
        for message in messages {
            reply(id, epoch, json!({"messages":[message]}))?;
        }
        reply(id, epoch, body)
    }
}

pub fn run() -> Result<()> {
    let profile = PathBuf::from(
        std::env::args_os()
            .nth(2)
            .ok_or_else(|| anyhow!("Missing editor profile"))?,
    );
    let mut editors: HashMap<SurfaceId, Editor> = HashMap::new();
    for line in io::stdin().lock().lines() {
        let Request { id, epoch, action } = serde_json::from_str(&line?)?;
        if matches!(action, Action::Close) {
            if let Some(mut editor) = editors.remove(&id) {
                editor.cancel();
                editor.session.discard_all_dirty();
                let _ = editor.recover();
            }
            continue;
        }
        let request = match &action {
            Action::Finish { request, .. } => Some(request.clone()),
            _ => None,
        };
        let result = (|| {
            if let Action::Mount {
                ref root,
                ref session,
            } = action
            {
                if let std::collections::hash_map::Entry::Vacant(entry) = editors.entry(id) {
                    entry.insert(Editor::open(&profile, id, root.clone(), session.clone())?);
                }
            }
            editors
                .get_mut(&id)
                .ok_or_else(|| anyhow!("Editor not mounted"))?
                .dispatch(id, epoch, action)
        })();
        if let Err(error) = result {
            reply(
                id,
                epoch,
                json!({"warning":error.to_string(),"request":request}),
            )?
        }
    }
    Ok(())
}

#[test]
fn a_new_editor_starts_at_the_last_chosen_zoom() {
    let profile = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let open = |zoom| {
        let session = EditorSessionState {
            zoom_percent: zoom,
            ..Default::default()
        };
        Editor::open(
            profile.path(),
            SurfaceId::new(),
            root.path().into(),
            session,
        )
        .unwrap()
        .state
        .zoom_percent
    };
    assert_eq!(open(None), Some(EDITOR_ZOOM_DEFAULT));
    std::fs::write(profile.path().join(LAST_ZOOM), "130").unwrap();
    assert_eq!(open(None), Some(130));
    assert_eq!(open(Some(90)), Some(90));
    std::fs::write(profile.path().join(LAST_ZOOM), "900").unwrap();
    assert_eq!(open(None), Some(EDITOR_ZOOM_DEFAULT));
}
