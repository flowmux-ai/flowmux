// SPDX-License-Identifier: GPL-3.0-or-later
//! Production [`Handler`] for the flowmux IPC server.
//!
//! Owns the [`StateStore`] and dispatches verbs against it. Verbs that
//! depend on a GTK runtime (terminal spawn, browser open, pane split
//! materializing widgets) return [`RpcError::Unimplemented`] in the
//! headless context — the GUI binary wraps `DaemonHandler` to override
//! those verbs.

use crate::state_store::StateStore;
use flowmux_core::{Notification, NotificationId, PaneId};
use flowmux_ipc::protocol::{Request, Response, RpcError};
use flowmux_ipc::server::Handler;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tracing::{info, warn};

pub struct DaemonHandler {
    store: StateStore,
    notifier: Arc<tokio::sync::Mutex<Option<flowmux_notify::DesktopNotifier>>>,
}

impl DaemonHandler {
    pub fn new(store: StateStore) -> Self {
        Self {
            store,
            notifier: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    pub async fn validate_workspace_root(root: &std::path::Path) -> Result<(), RpcError> {
        if !tokio::fs::metadata(root).await.is_ok_and(|m| m.is_dir()) {
            return Err(RpcError::InvalidArgument(format!(
                "Workspace root must be an existing directory: {}",
                root.display()
            )));
        }
        Ok(())
    }

    pub fn store(&self) -> &StateStore {
        &self.store
    }

    /// Hand out a clone of the lazily-instantiated notifier cell so the
    /// GUI side can issue `RemoveNotification` through the **same**
    /// `Connection::session()` that this handler used to send the
    /// `AddNotification`. gnome-shell's `org.gtk.Notifications` keys
    /// each entry by `(sender bus name, app_id)`, so a withdraw from a
    /// second connection silently fails to match and the dock badge /
    /// message-tray entry stays pinned. Sharing the cell makes both
    /// sides reuse the first connection that wins the lazy init race.
    pub fn notifier_handle(
        &self,
    ) -> Arc<tokio::sync::Mutex<Option<flowmux_notify::DesktopNotifier>>> {
        self.notifier.clone()
    }

    async fn ensure_notifier(
        &self,
    ) -> Option<tokio::sync::MutexGuard<'_, Option<flowmux_notify::DesktopNotifier>>> {
        let mut guard = self.notifier.lock().await;
        if guard.is_none() {
            match flowmux_notify::DesktopNotifier::connect().await {
                Ok(n) => *guard = Some(n),
                Err(e) => {
                    warn!(error = %e, "could not connect to org.gtk.Notifications");
                    return None;
                }
            }
        }
        Some(guard)
    }

    /// Deliver a desktop notification whose click action routes back to `id`.
    /// The GUI passes its in-process notification id; headless callers generate
    /// one because they have no click target to restore.
    pub async fn send_notification(
        &self,
        id: NotificationId,
        pane: Option<PaneId>,
        title: String,
        body: String,
        level: flowmux_core::NotificationLevel,
    ) -> Response {
        let n = Notification {
            id,
            level,
            title,
            body,
            source_pane: pane,
            created_at: chrono::Utc::now(),
            read: false,
        };
        let mut desktop_id = None;
        if let Some(guard) = self.ensure_notifier().await {
            if let Some(notifier) = guard.as_ref() {
                match notifier.send(&n).await {
                    Ok(id) => {
                        desktop_id = Some(id.clone());
                    }
                    Err(e) => {
                        warn!(error = %e, "desktop notification failed");
                    }
                }
            }
        }
        Response::Notified { desktop_id }
    }
}

impl Handler for DaemonHandler {
    fn handle<'a>(&'a self, req: Request) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        Box::pin(async move {
            match req {
                Request::AgentHost { .. } => Response::Error(RpcError::Unimplemented(
                    "persistent agent requests require the agent Host socket".into(),
                )),
                Request::Ping => Response::Pong,

                Request::WorkspaceCreate {
                    name, root, team, ..
                } => {
                    if let Err(error) = Self::validate_workspace_root(&root).await {
                        return Response::Error(error);
                    }
                    let id = self
                        .store
                        .create_workspace_kind(name, root.clone(), team)
                        .await;
                    info!(%id, root = %root.display(), "workspace created");
                    // Best-effort enrichment.
                    self.store.spawn_git_refresh(id, root);
                    Response::WorkspaceCreated { id }
                }

                Request::WorkspaceList => {
                    let ids = self.store.list_workspaces().await;
                    Response::WorkspaceList { ids }
                }

                Request::WorkspaceTree => {
                    let workspaces = self.store.ordered_workspaces().await;
                    Response::Tree {
                        workspaces: flowmux_ipc::protocol::describe_workspaces(&workspaces),
                    }
                }

                Request::AgentExplain { surface } => Response::AgentExplanations {
                    agents: self.store.explain_agents(surface).await,
                },
                Request::TerminalProgramStatusQuery { surface } => {
                    Response::TerminalProgramStatus {
                        snapshot: self.store.terminal_program_status(surface).await,
                    }
                }

                Request::WorkspaceCurrent => Response::WorkspaceCurrent {
                    id: self.store.active_workspace().await,
                },

                Request::Notify {
                    pane,
                    surface: _,
                    title,
                    body,
                    level,
                } => {
                    self.send_notification(NotificationId::new(), pane, title, body, level)
                        .await
                }

                Request::CloseDesktopNotification { desktop_id } => {
                    if let Some(guard) = self.ensure_notifier().await {
                        if let Some(notifier) = guard.as_ref() {
                            if let Err(e) = notifier.close(&desktop_id).await {
                                // Closing an unknown id is benign — the
                                // notifications daemon may already have
                                // dropped the entry, e.g. because the
                                // user cleared the message tray by hand.
                                warn!(error = %e, %desktop_id, "close notification failed");
                            }
                        }
                    }
                    Response::Ok
                }

                Request::PaneResize { pane, ratio } => {
                    if let Err(error) = check_split_ratio(ratio) {
                        return Response::Error(error);
                    }
                    match self.store.resize_split(pane, ratio).await {
                        Some(_) => Response::Ok,
                        None => {
                            Response::Error(RpcError::NotFound(format!("pane not found: {pane}")))
                        }
                    }
                }

                Request::TmuxCompat { args, cwd } => {
                    // Headless: state mutations are real, widget work is
                    // logged. The GUI wrapper overrides this verb with a
                    // bridge-backed UI.
                    let ui = crate::tmux_compat::HeadlessTmuxUi { store: &self.store };
                    let out = crate::tmux_compat::execute(&self.store, &ui, &args, &cwd).await;
                    Response::TmuxCompatResult(out)
                }

                other => Response::Error(RpcError::Unimplemented(format!("{other:?}"))),
            }
        })
    }
}

/// Reject a ratio that cannot place a split divider.
pub fn check_split_ratio(ratio: f32) -> Result<(), RpcError> {
    if ratio.is_finite() && (0.0..1.0).contains(&ratio) {
        Ok(())
    } else {
        Err(RpcError::InvalidArgument(
            "ratio must be a finite value between 0 and 1".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowmux_core::{Pane, SplitDirection};
    use flowmux_state::State;

    #[tokio::test]
    async fn handles_ping_workspace_create_and_list() {
        let handler = DaemonHandler::new(StateStore::new_lazy(State::default()));

        assert!(matches!(
            handler.handle(Request::Ping).await,
            Response::Pong
        ));

        let root = std::env::temp_dir();
        let response = handler
            .handle(Request::WorkspaceCreate {
                team: false,
                background: false,
                name: Some("demo".into()),
                root,
            })
            .await;
        let id = match response {
            Response::WorkspaceCreated { id } => id,
            other => panic!("expected workspace creation, got {other:?}"),
        };

        let response = handler.handle(Request::WorkspaceList).await;
        assert!(matches!(response, Response::WorkspaceList { ids } if ids == vec![id]));
        assert!(
            matches!(handler.handle(Request::AgentExplain { surface: None }).await,
            Response::AgentExplanations { agents } if agents.is_empty())
        );
        assert_eq!(
            handler
                .store()
                .get_workspace(id)
                .await
                .unwrap()
                .display_title(),
            "demo"
        );
    }

    #[tokio::test]
    async fn invalid_workspace_roots_create_nothing() {
        let handler = DaemonHandler::new(StateStore::new_lazy(State::default()));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        for root in [file, dir.path().join("missing")] {
            let response = handler
                .handle(Request::WorkspaceCreate {
                    root,
                    name: None,
                    team: false,
                    background: false,
                })
                .await;
            assert!(matches!(
                response,
                Response::Error(RpcError::InvalidArgument(_))
            ));
        }
        assert!(handler.store().list_workspaces().await.is_empty());
    }

    #[tokio::test]
    async fn workspace_current_is_none_until_a_workspace_exists() {
        let handler = DaemonHandler::new(StateStore::new_lazy(State::default()));
        match handler.handle(Request::WorkspaceCurrent).await {
            Response::WorkspaceCurrent { id } => assert_eq!(id, None),
            other => panic!("expected current, got {other:?}"),
        }
        let created = match handler
            .handle(Request::WorkspaceCreate {
                team: false,
                background: false,
                name: None,
                root: std::env::temp_dir(),
            })
            .await
        {
            Response::WorkspaceCreated { id } => id,
            other => panic!("expected creation, got {other:?}"),
        };
        // The first workspace becomes the active one.
        match handler.handle(Request::WorkspaceCurrent).await {
            Response::WorkspaceCurrent { id } => assert_eq!(id, Some(created)),
            other => panic!("expected current, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn workspace_tree_reports_created_workspace_with_a_pane_and_tab() {
        let handler = DaemonHandler::new(StateStore::new_lazy(State::default()));
        let id = match handler
            .handle(Request::WorkspaceCreate {
                team: false,
                background: false,
                name: Some("demo".into()),
                root: std::env::temp_dir(),
            })
            .await
        {
            Response::WorkspaceCreated { id } => id,
            other => panic!("expected workspace creation, got {other:?}"),
        };

        let tree = match handler.handle(Request::WorkspaceTree).await {
            Response::Tree { workspaces } => workspaces,
            other => panic!("expected tree, got {other:?}"),
        };

        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].id, id);
        assert_eq!(tree[0].name, "demo");
        // A fresh workspace has one leaf pane hosting one terminal tab,
        // and exactly one tab is marked active.
        assert_eq!(tree[0].panes.len(), 1);
        let tabs = &tree[0].panes[0].tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].kind, "terminal");
        assert!(tabs[0].active);
    }

    #[tokio::test]
    async fn workspace_list_and_tree_follow_sidebar_order() {
        let handler = DaemonHandler::new(StateStore::new_lazy(State::default()));
        let a = handler
            .store()
            .create_workspace(Some("a".into()), "/tmp/a".into())
            .await;
        let b = handler
            .store()
            .create_workspace(Some("b".into()), "/tmp/b".into())
            .await;
        let c = handler
            .store()
            .create_workspace(Some("c".into()), "/tmp/c".into())
            .await;
        assert!(handler.store().reorder_workspace(a, 2).await);

        assert!(matches!(
            handler.handle(Request::WorkspaceList).await,
            Response::WorkspaceList { ids } if ids == vec![b, c, a]
        ));
        let tree = match handler.handle(Request::WorkspaceTree).await {
            Response::Tree { workspaces } => workspaces,
            other => panic!("expected tree, got {other:?}"),
        };
        assert_eq!(
            tree.iter()
                .map(|workspace| workspace.id)
                .collect::<Vec<_>>(),
            vec![b, c, a]
        );
    }

    #[tokio::test]
    async fn pane_resize_updates_parent_split_ratio() {
        let handler = DaemonHandler::new(StateStore::new_lazy(State::default()));
        let ws_id = handler
            .store()
            .create_workspace(
                Some("resize".into()),
                std::path::PathBuf::from("/tmp/resize"),
            )
            .await;
        let first_pane = handler.store().get_workspace(ws_id).await.unwrap().surfaces[0]
            .root_pane
            .first_leaf_id()
            .unwrap();
        let (_split_ws_id, second_pane) = handler
            .store()
            .split_pane(first_pane, SplitDirection::Vertical)
            .await
            .unwrap();
        let split_id = handler
            .store()
            .parent_split_for_pane(second_pane)
            .await
            .unwrap();

        assert!(matches!(
            handler
                .handle(Request::PaneResize {
                    pane: second_pane,
                    ratio: 0.7,
                })
                .await,
            Response::Ok
        ));

        let workspace = handler.store().get_workspace(ws_id).await.unwrap();
        let Pane::Split { id, ratio, .. } = &workspace.surfaces[0].root_pane else {
            panic!("expected split root");
        };
        assert_eq!(*id, split_id);
        assert!((*ratio - 0.7).abs() < f32::EPSILON);
    }
}
