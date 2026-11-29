// SPDX-License-Identifier: GPL-3.0-or-later
//! Routes pane widget callbacks into GTK commands.

use super::*;
use crate::ui::pane_terminal::TabDropCommand;

fn dispatch_detached(bridge: &Bridge, command: GtkCommand) {
    let bridge = bridge.clone();
    glib::MainContext::default().spawn_local(async move {
        let _ = bridge.tx.send(command).await;
    });
}

fn dispatch_with_ack<T: 'static>(
    bridge: &Bridge,
    build: impl FnOnce(oneshot::Sender<T>) -> GtkCommand + 'static,
) {
    let bridge = bridge.clone();
    glib::MainContext::default().spawn_local(async move {
        let (ack_tx, ack_rx) = oneshot::channel();
        if bridge.tx.send(build(ack_tx)).await.is_ok() {
            let _ = ack_rx.await;
        }
    });
}

fn dispatch_with_ack_result<T>(
    bridge: &Bridge,
    build: impl FnOnce(oneshot::Sender<T>) -> GtkCommand,
) -> Option<oneshot::Receiver<T>> {
    let (ack_tx, ack_rx) = oneshot::channel();
    bridge.tx.try_send(build(ack_tx)).ok()?;
    Some(ack_rx)
}

/// Owns the dependencies captured by pane callbacks and builds the callback
/// table consumed by terminal/browser pane widgets.
pub(super) struct PaneCallbackRouter {
    focused: FocusedPane,
    bridge: Bridge,
    options: Rc<RefCell<flowmux_config::options::Options>>,
    pane_registry: Rc<RefCell<PaneRegistry>>,
    workspace_titles: Rc<RefCell<Vec<(WorkspaceId, String)>>>,
    tab_drag_drop_seen: Rc<Cell<bool>>,
    tab_drag_drop_committed: Rc<Cell<bool>>,
}

impl PaneCallbackRouter {
    pub(super) fn new(
        focused: FocusedPane,
        bridge: Bridge,
        options: Rc<RefCell<flowmux_config::options::Options>>,
        pane_registry: Rc<RefCell<PaneRegistry>>,
        workspace_titles: Rc<RefCell<Vec<(WorkspaceId, String)>>>,
        tab_drag_drop_seen: Rc<Cell<bool>>,
        tab_drag_drop_committed: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            focused,
            bridge,
            options,
            pane_registry,
            workspace_titles,
            tab_drag_drop_seen,
            tab_drag_drop_committed,
        }
    }

    pub(super) fn into_callbacks(self) -> PaneCallbacks {
        let Self {
            focused,
            bridge,
            options,
            pane_registry,
            workspace_titles,
            tab_drag_drop_seen,
            tab_drag_drop_committed,
        } = self;
        use std::cell::RefCell;
        use std::rc::Rc;
        PaneCallbacks {
            on_terminal_lifecycle_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |surface| {
                    dispatch_detached(&bridge, GtkCommand::TerminalProgramOwnerChanged { surface });
                }))
            },
            on_child_exited: Rc::new(RefCell::new(|exit: crate::ui::pane_terminal::ChildExit| {
                tracing::info!(pane = %exit.pane, status = exit.status, "child exited");
            })),
            on_child_spawned: Rc::new(RefCell::new(|_| {})),
            on_close_pane: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_with_ack(&bridge, move |ack| GtkCommand::CloseFocused { pane, ack });
                }))
            },
            on_open_diff_review: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(&bridge, GtkCommand::OpenDiffReview { pane: Some(pane) });
                }))
            },
            on_toggle_pane_zoom: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(&bridge, GtkCommand::TogglePaneZoom { pane });
                }))
            },
            on_focus: {
                let bridge = bridge.clone();
                let focused = focused.clone();
                Rc::new(RefCell::new(move |pane| {
                    tracing::debug!(%pane, "pane focused");
                    focused.set(Some(pane));
                    let bridge = bridge.clone();
                    glib::MainContext::default().spawn_local(async move {
                        let _ = bridge.tx.send(GtkCommand::PaneFocused { pane }).await;
                        let _ = bridge.tx.send(GtkCommand::RefreshWindowTitle).await;
                    });
                }))
            },
            on_editor_focus_direction: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, direction| {
                    let dir = match direction {
                        flowmux_editor::EditorFocusDirection::Left => FocusDir::Left,
                        flowmux_editor::EditorFocusDirection::Right => FocusDir::Right,
                        flowmux_editor::EditorFocusDirection::Up => FocusDir::Up,
                        flowmux_editor::EditorFocusDirection::Down => FocusDir::Down,
                    };
                    dispatch_detached(
                        &bridge,
                        GtkCommand::FocusDirection {
                            from: Some(pane),
                            dir,
                        },
                    );
                }))
            },
            on_split_right: {
                let bridge = bridge.clone();
                let focused = focused.clone();
                Rc::new(RefCell::new(move |pane| {
                    let pane = focused.get().unwrap_or(pane);
                    dispatch_with_ack(&bridge, move |ack| GtkCommand::SplitFocused {
                        pane,
                        direction: flowmux_core::SplitDirection::Vertical,
                        ack,
                    });
                }))
            },
            on_split_down: {
                let bridge = bridge.clone();
                let focused = focused.clone();
                Rc::new(RefCell::new(move |pane| {
                    let pane = focused.get().unwrap_or(pane);
                    dispatch_with_ack(&bridge, move |ack| GtkCommand::SplitFocused {
                        pane,
                        direction: flowmux_core::SplitDirection::Horizontal,
                        ack,
                    });
                }))
            },
            on_activate_surface: {
                let bridge = bridge.clone();
                let focused = focused.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    focused.set(Some(pane));
                    dispatch_detached(
                        &bridge,
                        GtkCommand::ActivateSurface {
                            pane,
                            surface,
                            ack: None,
                        },
                    );
                }))
            },
            on_new_surface: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(&bridge, GtkCommand::NewSurface { pane });
                }))
            },
            chat_runtime: None,
            on_new_chat_surface: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(&bridge, GtkCommand::NewChatSurface { pane });
                }))
            },
            on_chat_activity_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(&bridge, GtkCommand::ChatActivityChanged { pane });
                }))
            },
            on_chat_restart: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(
                    move |restart: crate::ui::pane_terminal::ChatRestart| {
                        dispatch_detached(
                            &bridge,
                            GtkCommand::RestartChat {
                                pane: restart.pane,
                                history: restart.history,
                                agent: restart.agent,
                                cwd: restart.cwd,
                                catalog: Box::new(restart.catalog),
                                settings: restart.settings,
                                carried: Box::new(restart.carried),
                                copy: restart.copy,
                                keep: restart.keep,
                            },
                        );
                    },
                ))
            },
            on_chat_open_link: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, url| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::OpenUrlInBrowserTab {
                            pane,
                            url,
                            any_browser: true,
                        },
                    );
                }))
            },
            on_chat_open_file: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, path, line| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::OpenFileInEditor {
                            path,
                            source_pane: Some(pane),
                            line,
                        },
                    );
                }))
            },
            on_chat_peers: {
                let bridge = bridge.clone();
                Rc::new(move |surface| {
                    dispatch_with_ack_result(&bridge, move |reply| GtkCommand::ChatPeers {
                        surface,
                        reply,
                    })
                })
            },
            on_chat_send_to_peer: {
                let bridge = bridge.clone();
                Rc::new(move |target, prompt| {
                    dispatch_with_ack_result(&bridge, move |ack| GtkCommand::SendToChatPeer {
                        target,
                        prompt,
                        ack,
                    })
                })
            },
            on_chat_hand_off: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, agent, cwd, draft| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::HandOffChat {
                            pane,
                            agent,
                            cwd,
                            draft,
                        },
                    );
                }))
            },
            on_chat_continue_in_terminal: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, agent, cwd, id| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::SessionPanel(
                            crate::ui::session_panel::SessionPanelAction::ContinueChat {
                                pane,
                                agent,
                                cwd,
                                id,
                            },
                        ),
                    );
                }))
            },
            on_new_browser_surface: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(&bridge, GtkCommand::NewBrowserSurface { pane });
                }))
            },
            on_close_surface: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    dispatch_with_ack(&bridge, move |ack| GtkCommand::CloseSurfaceButton {
                        pane,
                        surface,
                        ack,
                    });
                }))
            },
            on_rename_surface: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::ShowRenameSurfaceDialog { pane, surface },
                    );
                }))
            },
            on_show_surface_folder: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    dispatch_detached(&bridge, GtkCommand::ShowSurfaceFolder { pane, surface });
                }))
            },
            on_copy_surface_text: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    dispatch_detached(&bridge, GtkCommand::CopySurfaceText { pane, surface });
                }))
            },
            fork_session_key: {
                let registry = Rc::downgrade(&pane_registry);
                Rc::new(move |surface| {
                    registry.upgrade().and_then(|registry| {
                        registry
                            .borrow()
                            .session_flow_forkable
                            .get(&surface)
                            .cloned()
                    })
                })
            },
            on_add_to_chat: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, text| {
                    dispatch_detached(&bridge, GtkCommand::AddToChat { pane, text });
                }))
            },
            on_view_session_flow: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::SessionFlow(crate::ui::session_flow::FlowAction::Show(pane)),
                    );
                }))
            },
            on_fork_session: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface, key| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::SessionFlow(crate::ui::session_flow::FlowAction::Fork {
                            pane,
                            surface,
                            key,
                        }),
                    );
                }))
            },
            on_copy_surface_session_id: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    dispatch_detached(&bridge, GtkCommand::CopySurfaceSessionId { pane, surface });
                }))
            },
            on_tab_drag_to_new_window: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    tracing::debug!(%pane, %surface, "tab drag requested tear-off window");
                    dispatch_detached(&bridge, GtkCommand::TearOffSurface { pane, surface });
                }))
            },
            on_return_surface_to_main_window: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::ReturnSurfaceToMainWindow { pane, surface },
                    );
                }))
            },
            on_move_surface_to_workspace: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |src_pane, surface, dst_workspace| {
                    dispatch_with_ack(&bridge, move |ack| GtkCommand::MoveSurfaceToWorkspace {
                        src_pane,
                        surface,
                        dst_workspace,
                        ack,
                    });
                }))
            },
            list_workspaces: {
                let workspace_titles = workspace_titles.clone();
                Rc::new(move || workspace_titles.borrow().clone())
            },
            workspace_of_pane: {
                let pane_registry = Rc::downgrade(&pane_registry);
                Rc::new(move |pane| {
                    let registry = pane_registry.upgrade()?;
                    let workspace = registry.borrow().workspace_of_pane(pane);
                    workspace
                })
            },
            is_ssh_pane: {
                let pane_registry = Rc::downgrade(&pane_registry);
                Rc::new(move |pane| {
                    pane_registry
                        .upgrade()
                        .is_some_and(|registry| registry.borrow().is_ssh_pane(pane))
                })
            },
            attach_file_to_chat: {
                let pane_registry = Rc::downgrade(&pane_registry);
                Rc::new(move |pane, path| {
                    let chat = pane_registry.upgrade().and_then(|registry| {
                        let registry = registry.borrow();
                        let surface = registry.active_surface(pane)?;
                        registry.chats.get(&surface).cloned()
                    });
                    chat.is_some_and(|chat| chat.attach_path(path))
                })
            },
            on_split_surface_into_pane: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(
                    move |src_pane, surface, surface_model, dst_pane, direction| {
                        dispatch_with_ack(&bridge, move |ack| GtkCommand::SplitSurfaceIntoPane {
                            src_pane,
                            surface,
                            surface_model,
                            dst_pane,
                            direction,
                            ack,
                        });
                    },
                ))
            },
            dispatch_tab_drop: {
                let bridge = bridge.clone();
                Rc::new(move |command| {
                    dispatch_with_ack_result(&bridge, |ack| match command {
                        TabDropCommand::OpenManagedAgent {
                            payload,
                            dst_pane,
                            tab_anchor,
                        } => GtkCommand::OpenManagedAgent {
                            pane: Some(dst_pane),
                            tab_anchor,
                            payload,
                            ack,
                        },
                        TabDropCommand::MoveToPane {
                            src_pane,
                            surface,
                            surface_model,
                            dst_pane,
                            target_index,
                        } => GtkCommand::MoveSurfaceToPane {
                            src_pane,
                            surface,
                            surface_model,
                            dst_pane,
                            target_index,
                            ack,
                        },
                        TabDropCommand::SplitIntoPane {
                            src_pane,
                            surface,
                            surface_model,
                            dst_pane,
                            direction,
                        } => GtkCommand::SplitSurfaceIntoPane {
                            src_pane,
                            surface,
                            surface_model,
                            dst_pane,
                            direction,
                            ack,
                        },
                        TabDropCommand::Reorder {
                            pane,
                            surface,
                            target_index,
                        } => GtkCommand::ReorderSurface {
                            pane,
                            surface,
                            target_index,
                            ack,
                        },
                    })
                })
            },
            tab_drag_drop_seen,
            tab_drag_drop_committed,
            tab_drag_split_candidate: Rc::new(RefCell::new(None)),
            on_terminal_cwd_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface, cwd| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::TerminalCwdChanged { pane, surface, cwd },
                    );
                }))
            },
            on_browser_feedback: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |surface, action| {
                    dispatch_detached(&bridge, GtkCommand::BrowserFeedback { surface, action });
                }))
            },
            on_browser_uri_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface, url| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::BrowserUriChanged { pane, surface, url },
                    );
                }))
            },
            on_browser_title_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface, title| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::BrowserTitleChanged {
                            pane,
                            surface,
                            title,
                        },
                    );
                }))
            },
            on_chat_titled: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, history, title| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::ChatTitled {
                            pane,
                            history,
                            title,
                        },
                    );
                }))
            },
            on_terminal_title_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, surface, title: String| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::TerminalTitleChanged {
                            pane,
                            surface,
                            title,
                        },
                    );
                }))
            },
            on_terminal_contents_changed: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |surface| {
                    dispatch_detached(&bridge, GtkCommand::TerminalContentsChanged { surface });
                }))
            },
            read_options: {
                let options = options.clone();
                Rc::new(move || options.borrow().clone())
            },
            host_execution_alive: {
                let bridge = bridge.clone();
                Rc::new(move |binding| {
                    crate::agent_host::execution_alive(
                        &bridge.agent_registry.borrow(),
                        binding,
                        || {
                            crate::agent_host::host_absent(
                                &flowmux_config::paths::agent_host_socket(),
                            )
                        },
                    )
                })
            },
            position_of_surface_in_pane: {
                let registry = Rc::downgrade(&pane_registry);
                Rc::new(move |pane, surface| {
                    let registry = registry.upgrade()?;
                    let r = registry.borrow();
                    r.surface_tabs
                        .get(&pane)?
                        .iter()
                        .position(|(id, _)| *id == surface)
                })
            },
            #[cfg(target_os = "macos")]
            pane_at_root_point: {
                let registry = Rc::downgrade(&pane_registry);
                Rc::new(move |root, x, y| {
                    let registry = registry.upgrade()?;
                    let pane = registry.borrow().pane_at_root_point(root, x, y);
                    pane
                })
            },
            #[cfg(target_os = "macos")]
            tab_at_root_point: {
                let registry = Rc::downgrade(&pane_registry);
                Rc::new(move |root, x, y| {
                    let registry = registry.upgrade()?;
                    let tab = registry.borrow().tab_at_root_point(root, x, y);
                    tab
                })
            },
            #[cfg(target_os = "macos")]
            tab_drag_preview: {
                let registry = Rc::downgrade(&pane_registry);
                Rc::new(move |pane, point| {
                    if let Some(registry) = registry.upgrade() {
                        registry.borrow().update_tab_drag_preview(Some(pane), point);
                    }
                })
            },
            on_open_url: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, url| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::OpenUrlInBrowserTab {
                            pane,
                            url,
                            any_browser: false,
                        },
                    );
                }))
            },
            on_open_browser_popup: {
                let bridge = bridge.clone();
                let registry = Rc::downgrade(&pane_registry);
                Rc::new(RefCell::new(
                    move |pane, surface, browser: crate::ui::browser_pane::BrowserPane| {
                        let Some(registry) = registry.upgrade() else {
                            browser.prepare_for_close();
                            return;
                        };
                        registry
                            .borrow_mut()
                            .pending_browser_popups
                            .insert(surface, browser);
                        dispatch_detached(&bridge, GtkCommand::OpenBrowserPopup { pane, surface });
                    },
                ))
            },
            on_open_image: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, path| {
                    dispatch_detached(&bridge, GtkCommand::OpenImageViewer { pane, path });
                }))
            },
            on_open_editor: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, path| {
                    dispatch_detached(
                        &bridge,
                        GtkCommand::OpenFileInEditor {
                            path,
                            source_pane: Some(pane),
                            line: None,
                        },
                    );
                }))
            },
            on_open_markdown: {
                let bridge = bridge.clone();
                Rc::new(RefCell::new(move |pane, path| {
                    dispatch_detached(&bridge, GtkCommand::OpenMarkdownViewer { pane, path });
                }))
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg_attr(target_os = "macos", test)]
    #[cfg_attr(not(target_os = "macos"), gtk::test)]
    fn pane_callbacks_do_not_retain_registry() {
        let registry = Rc::new(RefCell::new(PaneRegistry::default()));
        let surface = SurfaceId::new();
        let key = flowmux_core::session_flow::SessionKey {
            provider: "codex".into(),
            home: "/fixture".into(),
            id: "source".into(),
        };
        registry
            .borrow_mut()
            .session_flow_forkable
            .insert(surface, key.clone());
        let weak = Rc::downgrade(&registry);
        let (bridge, _rx) = Bridge::new();
        let callbacks = PaneCallbackRouter::new(
            Rc::new(Cell::new(None)),
            bridge,
            Rc::new(RefCell::new(flowmux_config::options::Options::default())),
            registry.clone(),
            Rc::new(RefCell::new(Vec::new())),
            Rc::new(Cell::new(false)),
            Rc::new(Cell::new(false)),
        )
        .into_callbacks();
        assert_eq!((callbacks.fork_session_key)(surface), Some(key));
        drop(registry);
        assert!(weak.upgrade().is_none(), "callbacks retained the registry");
        assert_eq!((callbacks.fork_session_key)(surface), None);
        let pane = PaneId::new();
        assert_eq!((callbacks.workspace_of_pane)(pane), None);
        assert_eq!(
            (callbacks.position_of_surface_in_pane)(pane, SurfaceId::new()),
            None
        );
        assert!(!(callbacks.is_ssh_pane)(pane));
    }

    #[cfg_attr(target_os = "macos", test)]
    #[cfg_attr(not(target_os = "macos"), gtk::test)]
    fn editor_focus_direction_routes_to_existing_pane_command() {
        let (bridge, command_rx) = Bridge::new();
        let pane = PaneId::new();
        let callbacks = PaneCallbackRouter::new(
            Rc::new(Cell::new(Some(pane))),
            bridge,
            Rc::new(RefCell::new(flowmux_config::options::Options::default())),
            Rc::new(RefCell::new(PaneRegistry::default())),
            Rc::new(RefCell::new(Vec::new())),
            Rc::new(Cell::new(false)),
            Rc::new(Cell::new(false)),
        )
        .into_callbacks();

        (callbacks.on_editor_focus_direction.borrow_mut())(
            pane,
            flowmux_editor::EditorFocusDirection::Up,
        );

        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        let command = command_rx.try_recv();

        assert!(matches!(
            command,
            Ok(GtkCommand::FocusDirection {
                from: Some(actual_pane),
                dir: FocusDir::Up,
            }) if actual_pane == pane
        ));
    }

    #[cfg_attr(target_os = "macos", test)]
    #[cfg_attr(not(target_os = "macos"), gtk::test)]
    fn split_icon_targets_the_focused_pane() {
        let (bridge, command_rx) = Bridge::new();
        let focused_pane = PaneId::new();
        let icon_pane = PaneId::new();
        let callbacks = PaneCallbackRouter::new(
            Rc::new(Cell::new(Some(focused_pane))),
            bridge,
            Rc::new(RefCell::new(flowmux_config::options::Options::default())),
            Rc::new(RefCell::new(PaneRegistry::default())),
            Rc::new(RefCell::new(Vec::new())),
            Rc::new(Cell::new(false)),
            Rc::new(Cell::new(false)),
        )
        .into_callbacks();

        (callbacks.on_split_right.borrow_mut())(icon_pane);

        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        let command = command_rx.try_recv().expect("queued split command");
        let GtkCommand::SplitFocused {
            pane,
            direction,
            ack,
        } = command
        else {
            panic!("expected split command");
        };
        assert_eq!(pane, focused_pane);
        assert_eq!(direction, flowmux_core::SplitDirection::Vertical);
        let _ = ack.send(Ok(PaneId::new()));
    }

    #[cfg_attr(target_os = "macos", test)]
    #[cfg_attr(not(target_os = "macos"), gtk::test)]
    fn diff_menu_targets_its_own_pane_even_when_another_is_focused() {
        let (bridge, command_rx) = Bridge::new();
        let menu_pane = PaneId::new();
        let callbacks = PaneCallbackRouter::new(
            Rc::new(Cell::new(Some(PaneId::new()))),
            bridge,
            Rc::new(RefCell::new(flowmux_config::options::Options::default())),
            Rc::new(RefCell::new(PaneRegistry::default())),
            Rc::new(RefCell::new(Vec::new())),
            Rc::new(Cell::new(false)),
            Rc::new(Cell::new(false)),
        )
        .into_callbacks();
        (callbacks.on_open_diff_review.borrow_mut())(menu_pane);
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        assert!(
            matches!(command_rx.try_recv(), Ok(GtkCommand::OpenDiffReview { pane: Some(pane) }) if pane == menu_pane)
        );
    }

    #[test]
    fn tab_drop_dispatch_exposes_controller_rejection() {
        let (bridge, command_rx) = Bridge::new();
        let pane = PaneId::new();
        let surface = SurfaceId::new();
        let mut result_rx =
            dispatch_with_ack_result(&bridge, move |ack| GtkCommand::ReorderSurface {
                pane,
                surface,
                target_index: 0,
                ack,
            })
            .expect("drop command should enter the bridge");

        assert!(matches!(
            result_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        let command = command_rx.try_recv().expect("queued drop command");
        let GtkCommand::ReorderSurface { ack, .. } = command else {
            panic!("expected reorder command");
        };
        ack.send(Err("move rejected".to_string()))
            .expect("drop receiver should still be alive");

        assert_eq!(
            result_rx.try_recv().expect("controller response"),
            Err("move rejected".to_string())
        );
    }
}
