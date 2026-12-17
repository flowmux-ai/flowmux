// SPDX-License-Identifier: GPL-3.0-or-later
//! Pane and surface lifecycle command dispatch on the GTK main thread.

use super::*;

const OPEN_TIG_SHELL_COMMAND: &str = "tig\r";

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[gtk::test]
    async fn starting_snapshot_waits_for_connection_instead_of_reporting_exit() {
        use flowmux_ipc::agent_host::{AgentInstance, ProcessState};
        let (controller, _, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.StartingAgentView",
        )
        .await;
        let binding = flowmux_core::AgentViewBinding {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
        };
        let (_, _, surface, _) = controller
            .store
            .ensure_agent_view(pane, binding, "Starting Agent".into(), "/tmp".into())
            .await
            .unwrap();
        // Use the fixture's live terminal without creating a relay or a Host.
        let terminal = controller
            .pane_registry
            .borrow()
            .active_terminal(pane)
            .unwrap()
            .clone();
        assert!(terminal.pid.get().is_some());
        controller
            .pane_registry
            .borrow_mut()
            .terminals
            .insert(surface, terminal);
        controller.bridge.agent_registry.send_modify(|snapshot| {
            snapshot.available = true;
            snapshot.agents = vec![AgentInstance {
                instance: binding.instance,
                epoch: binding.epoch,
                provider: "fixture".into(),
                label: "Starting Agent".into(),
                cwd: "/tmp".into(),
                pid: None,
                process_start: None,
                boot_id: None,
                state: ProcessState::Starting,
                force_terminate_allowed: false,
                exit_status: None,
                view: None,
                attachment: None,
                view_owner: None,
                error: None,
                presence: None,
                shell: false,
            }];
        });
        let waiting = controller.wait_for_agent_view(pane, surface, binding);
        let mut waiting = std::pin::pin!(waiting);
        for state in [ProcessState::Starting, ProcessState::Running] {
            controller
                .bridge
                .agent_registry
                .send_modify(|snapshot| snapshot.agents[0].state = state);
            assert!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(
                    std::future::Future::poll(waiting.as_mut(), cx).is_pending()
                ))
                .await,
                "{state:?} must wait for the relay"
            );
            glib::timeout_future(Duration::from_millis(110)).await;
        }
        controller
            .bridge
            .agent_registry
            .send_modify(|snapshot| snapshot.agents[0].state = ProcessState::Exited);
        assert_eq!(
            waiting.await.unwrap_err(),
            "Agent ended before the view connected"
        );
        controller
            .pane_registry
            .borrow_mut()
            .terminals
            .remove(&surface);
    }
}

impl WindowController {
    pub(super) async fn open_agent_view(
        &self,
        pane: PaneId,
        agent: flowmux_ipc::agent_host::AgentInstance,
    ) -> Result<(PaneId, SurfaceId), String> {
        let binding = flowmux_core::AgentViewBinding {
            instance: agent.instance,
            epoch: agent.epoch,
        };
        let (pane, surface) = self.open_agent_view_at(pane, agent, None).await?;
        self.wait_for_agent_view(pane, surface, binding).await
    }

    async fn wait_for_agent_view(
        &self,
        pane: PaneId,
        surface: SurfaceId,
        binding: flowmux_core::AgentViewBinding,
    ) -> Result<(PaneId, SurfaceId), String> {
        let generation = self
            .pane_registry
            .borrow()
            .terminals
            .get(&surface)
            .ok_or("Agent view closed before connection")?
            .program_status_generation;
        let started = std::time::Instant::now();
        loop {
            if self.store.surface_host_binding(pane, surface).await != Some(binding) {
                return Err("Agent destination changed before connection".into());
            }
            if !self
                .pane_registry
                .borrow()
                .terminals
                .get(&surface)
                .is_some_and(|terminal| {
                    terminal.program_status_generation == generation && terminal.pid.get().is_some()
                })
            {
                return Err("Agent view disconnected. The execution was not stopped; reopen it from Agents to retry.".into());
            }
            let agent = {
                let registry = self.bridge.agent_registry.borrow();
                registry
                    .available
                    .then(|| {
                        registry
                            .agents
                            .iter()
                            .find(|agent| {
                                agent.instance == binding.instance && agent.epoch == binding.epoch
                            })
                            .cloned()
                    })
                    .flatten()
            };
            if let Some(agent) = agent {
                // The management snapshot can still predate the successful launch reply.
                if !matches!(
                    agent.state,
                    flowmux_ipc::agent_host::ProcessState::Starting
                        | flowmux_ipc::agent_host::ProcessState::Running
                ) {
                    return Err("Agent ended before the view connected".into());
                }
                if self
                    .verified_agent_location(&agent)
                    .await
                    .is_some_and(|location| location.pane == pane && location.surface == surface)
                {
                    self.refresh_agent_connections().await;
                    return Ok((pane, surface));
                }
            }
            if started.elapsed() >= flowmux_ipc::agent_host::ATTACH_TIMEOUT {
                return Err("Agent view connection timed out. Close this tab and reopen it from Agents to retry.".into());
            }
            // Wake the management connection: its next snapshot would otherwise wait
            // for the one-second view poll, which is most of an agent's start time.
            self.publish_agent_views().await;
            gtk::glib::timeout_future(std::time::Duration::from_millis(100)).await;
        }
    }

    pub(super) async fn open_agent_view_at(
        &self,
        pane: PaneId,
        agent: flowmux_ipc::agent_host::AgentInstance,
        tab_anchor: Option<(SurfaceId, bool)>,
    ) -> Result<(PaneId, SurfaceId), String> {
        if let Some((target, _)) = tab_anchor {
            if !self
                .pane_registry
                .borrow()
                .surface_tabs
                .get(&pane)
                .is_some_and(|tabs| tabs.iter().any(|(id, _)| *id == target))
            {
                return Err("Agent destination tab closed".into());
            }
        }
        let binding = flowmux_core::AgentViewBinding {
            instance: agent.instance,
            epoch: agent.epoch,
        };
        let takeover = agent
            .attachment
            .as_ref()
            .filter(|attachment| attachment.ready)
            .map(|attachment| attachment.key);
        let takeover = if self.verified_agent_location(&agent).await.is_none() {
            let workspace = self
                .store
                .workspace_for_pane(pane)
                .await
                .ok_or("Agent destination pane closed")?;
            Some(crate::ui::agent_connection::AgentViewTakeover {
                previous: takeover,
                token: uuid::Uuid::new_v4(),
                pane,
                workspace,
            })
        } else {
            None
        };
        // A terminal's shell comes back as the terminal it was, whether nobody shows it or
        // another window does.
        let reopened_shell = agent.shell && takeover.is_some();
        let (workspace, source, surface, created) =
            if reopened_shell && self.store.agent_view(binding).await.is_none() {
                let previous = agent.view_owner.map(|owner| owner.surface);
                let (workspace, source, surface) = self
                    .store
                    .reopen_shell_view(pane, binding, agent.label, agent.cwd, previous)
                    .await?;
                (workspace, source, surface, true)
            } else {
                self.store
                    .ensure_agent_view(pane, binding, agent.label, agent.cwd)
                    .await?
            };
        let disconnected = self
            .pane_registry
            .borrow()
            .terminals
            .get(&surface)
            .is_some_and(|terminal| terminal.pid.get().is_none());
        if disconnected || takeover.is_some() {
            self.pane_registry
                .borrow_mut()
                .detach_surface_widget(source, surface);
        }
        if !self.pane_registry.borrow().has_surface(source, surface) {
            if let Some(takeover) = takeover {
                self.pane_registry
                    .borrow_mut()
                    .pending_agent_takeovers
                    .insert(surface, takeover);
            }
            if let Err(error) = self
                .attach_or_rerender_surface(workspace, source, surface, None)
                .await
            {
                self.pane_registry
                    .borrow_mut()
                    .pending_agent_takeovers
                    .remove(&surface);
                if created {
                    self.store.close_surface(source, surface).await;
                }
                return Err(error);
            }
        }
        // Reconnecting a detached widget can change the strip's positions.
        let target_index = match tab_anchor {
            Some((target, after)) => {
                let registry = self.pane_registry.borrow();
                let tabs = registry
                    .surface_tabs
                    .get(&pane)
                    .ok_or("Agent destination pane closed")?;
                let target_index = tabs
                    .iter()
                    .position(|(id, _)| *id == target)
                    .ok_or("Agent destination tab closed")?;
                let src_index = tabs.iter().position(|(id, _)| *id == surface);
                if target == surface {
                    target_index
                } else {
                    crate::ui::workspace_view::tab_drop_final_index(target_index, after, src_index)
                }
            }
            None => usize::MAX,
        };
        if source != pane || tab_anchor.is_some() {
            self.move_surface(source, surface, None, pane, target_index)
                .await?;
        }
        self.store.set_active_surface(pane, surface).await;
        let workspace = self
            .store
            .workspace_for_pane(pane)
            .await
            .ok_or("Agent destination pane closed")?;
        self.sync_pane_active_from_store(workspace, pane).await;
        self.focus_pane(pane);
        if takeover.is_none() {
            let store = self.store.clone();
            self.tokio_handle
                .as_ref()
                .ok_or("Agent Host runtime unavailable")?
                .spawn(async move { store.save_now().await })
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| format!("Unable to save Agent destination: {error}"))?;
        }
        Ok((pane, surface))
    }

    pub(super) async fn open_managed_agent(
        &self,
        pane: Option<PaneId>,
        tab_anchor: Option<(SurfaceId, bool)>,
        payload: crate::ui::workspace_view::ManagedAgentDndPayload,
    ) -> Result<(), String> {
        let agent = self.lookup_managed_agent(&payload).await?;
        let existing_view = self
            .store
            .agent_view(flowmux_core::AgentViewBinding {
                instance: agent.instance,
                epoch: agent.epoch,
            })
            .await;
        let pane = if let Some(pane) = pane {
            pane
        } else if let Some((workspace, pane, surface)) = existing_view {
            self.close_agent_office();
            self.dismiss_workspace_overview_immediately();
            self.activate_workspace_at(workspace, Some((pane, Some(surface))))
                .await;
            self.workspace_window(workspace).present();
            if self
                .verified_agent_location(&agent)
                .await
                .is_some_and(|location| location.pane == pane && location.surface == surface)
            {
                return self
                    .wait_for_agent_view(
                        pane,
                        surface,
                        flowmux_core::AgentViewBinding {
                            instance: agent.instance,
                            epoch: agent.epoch,
                        },
                    )
                    .await
                    .map(|_| ());
            }
            pane
        } else {
            self.show_managed_agent_destination(payload, agent).await;
            return Ok(());
        };
        let workspace = self
            .store
            .workspace_for_pane(pane)
            .await
            .ok_or("Agent destination pane closed")?;
        if self.pane_registry.borrow().ssh.contains_key(&workspace) {
            return Err("Local agents cannot open in an SSH pane".into());
        }
        let binding = flowmux_core::AgentViewBinding {
            instance: agent.instance,
            epoch: agent.epoch,
        };
        let (_, surface) = self.open_agent_view_at(pane, agent, tab_anchor).await?;
        self.wait_for_agent_view(pane, surface, binding).await?;
        self.refresh_agent_displays().await;
        Ok(())
    }

    pub(super) async fn dispatch_pane_command(&self, cmd: GtkCommand) {
        let zoomed = self.zoomed_pane();
        let clears_zoom = match &cmd {
            // Pane-targeted commands only unzoom when they change the zoomed
            // pane's own workspace; a background workspace keeps the zoom.
            GtkCommand::TeamSpawn { pane, .. }
            | GtkCommand::SplitPane { pane, .. }
            | GtkCommand::ResizePane { pane, .. }
            | GtkCommand::CloseFocused { pane, .. }
            | GtkCommand::CloseSurface { pane, .. }
            | GtkCommand::CloseSurfaceButton { pane, .. }
            | GtkCommand::CloseMovedAgentView { pane, .. }
            | GtkCommand::ConfirmCloseSurface { pane, .. }
            | GtkCommand::CloseTerminatedSurface { pane, .. } => zoomed.is_some_and(|zoom| {
                let registry = self.pane_registry.borrow();
                registry.workspace_of_pane(*pane) == registry.workspace_of_pane(zoom)
            }),
            GtkCommand::SplitFocused { .. }
            | GtkCommand::FocusDirection { .. }
            | GtkCommand::TearOffSurface { .. }
            | GtkCommand::ReturnSurfaceToMainWindow { .. }
            | GtkCommand::MoveSurfaceToPane { .. }
            | GtkCommand::MoveSurfaceToWorkspace { .. }
            | GtkCommand::SplitSurfaceIntoPane { .. } => zoomed.is_some(),
            GtkCommand::FocusPane { pane, .. } => zoomed.is_some_and(|zoom| {
                let registry = self.pane_registry.borrow();
                zoom != *pane
                    && registry.workspace_of_pane(*pane) == registry.workspace_of_pane(zoom)
            }),
            _ => false,
        };
        if clears_zoom {
            self.clear_pane_zoom();
        }

        match cmd {
            GtkCommand::OpenManagedAgent {
                pane,
                tab_anchor,
                payload,
                ack,
            } => {
                let controller = self.clone();
                gtk::glib::spawn_future_local(async move {
                    let result = controller
                        .open_managed_agent(pane, tab_anchor, payload)
                        .await;
                    if let Err(error) = &result {
                        controller.clipboard_toast.show_with_message(error);
                    }
                    let _ = ack.send(result);
                });
            }
            GtkCommand::OpenAgentView { pane, agent, ack } => {
                let binding = flowmux_core::AgentViewBinding {
                    instance: agent.instance,
                    epoch: agent.epoch,
                };
                // Apply guarded effects now; waiting for ready must not block close/cancel commands.
                match self.open_agent_view_at(pane, agent, None).await {
                    Ok((pane, surface)) => {
                        let controller = self.clone();
                        gtk::glib::spawn_future_local(async move {
                            let result =
                                controller.wait_for_agent_view(pane, surface, binding).await;
                            let _ = ack.send(result);
                        });
                    }
                    Err(error) => {
                        let _ = ack.send(Err(error));
                    }
                }
            }
            GtkCommand::CloseTerminatedSurface { pane, surface, ack } => {
                let current_pane = self
                    .pane_registry
                    .borrow()
                    .terminals
                    .get(&surface)
                    .filter(|t| t.pid.get().is_none())
                    .map(|t| t.id());
                if let Some(current_pane) = current_pane {
                    self.close_surface_command(current_pane, surface, false, ack)
                        .await;
                } else {
                    tracing::debug!(%pane, %surface, "terminated tab was already removed or replaced");
                    let _ = ack.send(Ok(()));
                }
            }
            GtkCommand::TeamSpawn {
                pane,
                cwd,
                shell,
                role,
                ack,
            } => {
                let result = async {
                    flowmux_terminal::validate_shell_command(&shell).map_err(|e| e.to_string())?;
                    let (workspace, child, surface) =
                        self.store.spawn_team_worker(pane, cwd, shell, role).await?;
                    self.apply_split_incremental_or_rerender(
                        workspace,
                        pane,
                        child,
                        SplitDirection::Vertical,
                    )
                    .await?;
                    // Worker creation must not redirect the user's workspace or keyboard focus.
                    Ok((child, surface))
                }
                .await;
                let _ = ack.send(result);
            }
            GtkCommand::SplitPane {
                pane,
                direction,
                ack,
            } => {
                let _ = ack.send(self.split_pane(pane, direction).await);
            }
            GtkCommand::SplitFocused {
                pane,
                direction,
                ack,
            } => {
                let result = self.split_pane(pane, direction).await;
                if let Ok(new_pane) = result {
                    let registry = self.pane_registry.clone();
                    glib::idle_add_local_once(move || {
                        let r = registry.borrow();
                        if let Some(term) = r.active_terminal(new_pane) {
                            term.grab_focus();
                        } else if let Some(browser) = r.active_browser(new_pane) {
                            browser.grab_focus();
                        } else if let Some(editor) = r.active_editor(new_pane) {
                            editor.grab_focus();
                        }
                    });
                }
                let _ = ack.send(result);
            }
            GtkCommand::CloseFocused { pane, ack } => {
                // Peek before mutating: if this is the only pane in
                // the workspace, closing it would also drop the
                // workspace. Confirm with the user first.
                if let Some((ws_id, count)) = self.store.workspace_pane_count_for(pane).await {
                    if count == 1 && !self.confirm_close_workspace(ws_id).await {
                        let _ = ack.send(Err("Pane close cancelled".into()));
                        return;
                    }
                }
                let closing_surfaces = self
                    .pane_registry
                    .borrow()
                    .surface_tabs
                    .get(&pane)
                    .map(|tabs| tabs.iter().map(|(surface, _)| *surface).collect::<Vec<_>>())
                    .unwrap_or_default();
                if !self.confirm_dirty_surfaces(&closing_surfaces).await {
                    self.forget_chat_close_choices(&closing_surfaces);
                    let _ = ack.send(Err("Pane close cancelled".into()));
                    return;
                }
                self.close_hosted_shells(&closing_surfaces);
                let outcome = self.store.close_pane(pane).await;
                if outcome.is_some()
                    && !matches!(
                        outcome,
                        Some(flowmux_daemon::CloseOutcome::WorkspaceRemoved { .. })
                    )
                {
                    self.forget_closed_surfaces_ui_state(&closing_surfaces);
                }
                match outcome {
                    None => {
                        let _ = ack.send(Err(format!("pane not found: {pane}")));
                    }
                    Some(flowmux_daemon::CloseOutcome::PaneRemoved { workspace }) => {
                        // Collapse incrementally to preserve sibling PTYs and browser state.
                        self.apply_close_pane_incremental_or_rerender(workspace, pane)
                            .await;
                        self.focus_after_close(workspace, pane).await;
                        self.sync_workspace_agent_status_from_store(workspace).await;
                        let _ = ack.send(Ok(()));
                    }
                    Some(flowmux_daemon::CloseOutcome::SurfaceRemoved { workspace }) => {
                        // A workspace-level surface was removed; render its surviving surface.
                        if let Some(ws) = self.store.get_workspace(workspace).await {
                            self.rerender_workspace(&ws);
                            self.sync_workspace_agent_status_from_store(workspace).await;
                        }
                        let _ = ack.send(Ok(()));
                    }
                    Some(flowmux_daemon::CloseOutcome::WorkspaceRemoved { workspace }) => {
                        self.drop_workspace(workspace);
                        self.activate_active_or_show_empty().await;
                        let _ = ack.send(Ok(()));
                    }
                }
            }
            GtkCommand::FocusDirection { from, dir } => {
                self.focus_direction_from_command(from, dir).await;
            }
            GtkCommand::NewSurface { pane } => {
                let cwd = {
                    let r = self.pane_registry.borrow();
                    r.active_terminal(pane).and_then(|term| term.current_dir())
                };
                if let Some((ws_id, surface_id)) =
                    self.store.add_terminal_surface_to_pane(pane, cwd).await
                {
                    if let Err(error) = self
                        .attach_or_rerender_surface(ws_id, pane, surface_id, None)
                        .await
                    {
                        self.store.close_surface(pane, surface_id).await;
                        self.clipboard_toast.show_with_message(&error);
                    }
                }
            }
            GtkCommand::OpenTig { pane } => {
                let cwd = {
                    let registry = self.pane_registry.borrow();
                    registry
                        .active_terminal(pane)
                        .and_then(|terminal| terminal.current_dir())
                };
                if let Some((workspace, surface)) =
                    self.store.add_terminal_surface_to_pane(pane, cwd).await
                {
                    if let Err(error) = self
                        .attach_or_rerender_surface(workspace, pane, surface, None)
                        .await
                    {
                        self.store.close_surface(pane, surface).await;
                        self.clipboard_toast.show_with_message(&error);
                        return;
                    }
                    let terminal = self.pane_registry.borrow().terminals.get(&surface).cloned();
                    if let Some(terminal) = terminal {
                        glib::timeout_add_local_once(Duration::from_millis(250), move || {
                            if let Err(error) =
                                terminal.write_input(OPEN_TIG_SHELL_COMMAND.as_bytes())
                            {
                                tracing::warn!(%pane, %surface, %error, "failed to start tig");
                            }
                        });
                    } else {
                        tracing::warn!(%pane, %surface, "tig tab was not attached");
                    }
                }
            }
            GtkCommand::CreateSurface {
                workspace,
                cwd,
                shell,
                ack,
            } => {
                let focused = self.focused_pane.get();
                let pane = match focused {
                    Some(pane) if self.store.workspace_for_pane(pane).await == Some(workspace) => {
                        Some(pane)
                    }
                    // `focus-pane` on a background workspace only records its
                    // target; `new-tab --workspace` must still land there.
                    _ => match self.remembered_pane(workspace) {
                        Some(pane) => Some(pane),
                        None => self
                            .store
                            .get_workspace(workspace)
                            .await
                            .and_then(|workspace| {
                                workspace.surfaces.first()?.root_pane.first_leaf_id()
                            }),
                    },
                };
                let previous = match pane {
                    Some(pane) => self
                        .store
                        .get_workspace(workspace)
                        .await
                        .and_then(|ws| active_surface_from_workspace(&ws, pane)),
                    None => None,
                };
                let result = match pane {
                    Some(pane) => match self
                        .store
                        .add_terminal_surface_to_pane_with_shell(pane, cwd, shell)
                        .await
                    {
                        Some((ws_id, surface)) => {
                            match self
                                .attach_or_rerender_surface(ws_id, pane, surface, previous)
                                .await
                            {
                                Ok(()) => Ok((pane, surface)),
                                Err(error) => {
                                    self.store.close_surface(pane, surface).await;
                                    Err(error)
                                }
                            }
                        }
                        None => Err(format!("workspace has no tab-capable pane: {workspace}")),
                    },
                    None => Err(format!("workspace not found: {workspace}")),
                };
                let _ = ack.send(result);
            }
            GtkCommand::NewChatSurface { pane } => {
                let controller = self.clone();
                glib::spawn_future_local(async move {
                    controller.show_new_chat_dialog(pane).await;
                });
            }
            GtkCommand::RestartChat {
                pane,
                history,
                agent,
                cwd,
                catalog,
                settings,
                carried,
                copy,
                keep,
            } => {
                let controller = self.clone();
                glib::spawn_future_local(async move {
                    let previous = controller
                        .pane_registry
                        .borrow()
                        .chats
                        .iter()
                        .find(|(_, chat)| chat.history_id() == history)
                        .map(|(surface, _)| *surface);
                    // A copied history loads and connects like a reopened chat.
                    if let Some(copy) = copy {
                        let Some(chat) = controller
                            .add_chat_surface(pane, agent, cwd, Some(copy))
                            .await
                        else {
                            return;
                        };
                        chat.carry_over(*carried);
                        if let Some(surface) = previous.filter(|_| !keep) {
                            let (ack, _) = tokio::sync::oneshot::channel();
                            controller
                                .dispatch(GtkCommand::CloseSurface { pane, surface, ack })
                                .await;
                        }
                        return;
                    }
                    // The previous conversation stays in its history and in Agent sessions.
                    if let Some(chat) = controller.add_chat_surface(pane, agent, cwd, None).await {
                        chat.connect_started(*catalog, settings);
                        chat.carry_over(*carried);
                        if let Some(surface) = previous {
                            let (ack, _) = tokio::sync::oneshot::channel();
                            controller
                                .dispatch(GtkCommand::CloseSurface { pane, surface, ack })
                                .await;
                        }
                    }
                });
            }
            GtkCommand::NewBrowserSurface { pane } => {
                if let Some((ws_id, surface_id)) = self
                    .store
                    .add_browser_surface_to_pane(pane, "about:blank".into())
                    .await
                {
                    if let Err(error) = self
                        .attach_or_rerender_surface(ws_id, pane, surface_id, None)
                        .await
                    {
                        self.store.close_surface(pane, surface_id).await;
                        self.clipboard_toast.show_with_message(&error);
                    }
                }
            }
            GtkCommand::ActivateSurface { pane, surface, ack } => {
                if let Err(error) = self.activate_surface_now(pane, surface).await {
                    if let Some(ack) = ack {
                        let _ = ack.send(Err(error));
                    }
                    return;
                }
                if !self.pane_in_visible_workspace(pane) {
                    // The tab switched inside its pane; keyboard focus stays
                    // with the visible workspace.
                    if let Some(ack) = ack {
                        let _ = ack.send(Ok(()));
                    }
                    return;
                }
                // Focus the newly active surface after GTK has mounted it.
                let registry = self.pane_registry.clone();
                glib::idle_add_local_once(move || {
                    let r = registry.borrow();
                    if let Some(term) = r.terminals.get(&surface) {
                        term.grab_focus();
                    } else if let Some(browser) = r.browsers.get(&surface) {
                        browser.grab_focus();
                    } else if let Some(editor) = r.editors.get(&surface) {
                        editor.grab_focus();
                    } else if let Some(chat) = r.chats.get(&surface) {
                        chat.grab_focus();
                    }
                    if let Some(ack) = ack {
                        let _ = ack.send(Ok(()));
                    }
                });
            }
            GtkCommand::CloseSurface { pane, surface, ack } => {
                self.close_surface_command(pane, surface, true, ack).await;
            }
            GtkCommand::CloseSurfaceButton { pane, surface, ack } => {
                // Only the tab's own close button asks; CLI closes keep detaching silently.
                match self.confirm_close_running_tab(pane, surface).await {
                    Some(false) => {
                        let _ = ack.send(Err("Tab close cancelled".into()));
                    }
                    // The agent prompt was the confirmation, also for a workspace's only tab.
                    Some(true) => self.close_surface_command(pane, surface, false, ack).await,
                    None => self.close_surface_command(pane, surface, true, ack).await,
                }
            }
            GtkCommand::CloseMovedAgentView { pane, surface, .. } => {
                let (ack, _) = oneshot::channel();
                self.close_surface(pane, surface, false, false, ack).await;
            }
            GtkCommand::ConfirmCloseSurface { pane, surface, ack } => {
                // An agent or chat tab asks once, about the agent; nothing else follows it.
                let (close, confirm) = match self.confirm_close_running_tab(pane, surface).await {
                    Some(close) => (close, false),
                    None => (self.confirm_close_tab(pane, surface).await, true),
                };
                if close {
                    self.close_surface_command(pane, surface, confirm, ack)
                        .await;
                } else {
                    let _ = ack.send(Err("Tab close cancelled".into()));
                }
            }
            GtkCommand::RenameSurface {
                pane,
                surface,
                title,
                ack,
            } => match self
                .store
                .rename_surface(pane, surface, title.clone())
                .await
            {
                None => {
                    let _ = ack.send(Err(format!("surface not found: {surface}")));
                }
                Some(_) => {
                    self.pane_registry
                        .borrow()
                        .set_surface_title(surface, &title);
                    self.refresh_window_title().await;
                    let _ = ack.send(Ok(()));
                }
            },
            GtkCommand::ShowRenameSurfaceDialog { pane, surface } => {
                if let Some(title) = self.store.surface_title(pane, surface).await {
                    let window = self.pane_window(pane);
                    show_rename_surface_dialog(&window, pane, surface, &title, self.bridge.clone());
                }
            }
            GtkCommand::ReorderSurface {
                pane,
                surface,
                target_index,
                ack,
            } => {
                let result = self
                    .move_surface(pane, surface, None, pane, target_index)
                    .await;
                let _ = ack.send(result);
            }
            GtkCommand::ReturnSurfaceToMainWindow { pane, surface } => {
                if let Err(error) = self.return_surface_to_main_window(pane, surface).await {
                    tracing::warn!(%error, "tab return rejected");
                }
            }
            GtkCommand::TearOffSurface { pane, surface } => {
                self.tear_off_surface(pane, surface).await;
            }
            GtkCommand::MoveSurfaceToPane {
                src_pane,
                surface,
                surface_model,
                dst_pane,
                target_index,
                ack,
            } => {
                let res = self
                    .move_surface(src_pane, surface, surface_model, dst_pane, target_index)
                    .await;
                let _ = ack.send(res);
            }
            GtkCommand::MoveSurfaceToWorkspace {
                src_pane,
                surface,
                dst_workspace,
                ack,
            } => {
                let res = self
                    .move_surface_to_workspace(src_pane, surface, dst_workspace)
                    .await;
                let _ = ack.send(res);
            }
            GtkCommand::SplitSurfaceIntoPane {
                src_pane,
                surface,
                surface_model,
                dst_pane,
                direction,
                ack,
            } => {
                let res = self
                    .split_surface_into_pane(src_pane, surface, surface_model, dst_pane, direction)
                    .await;
                let _ = ack.send(res);
            }
            GtkCommand::TerminalCwdChanged { pane, surface, cwd } => {
                let ws_id = self.update_terminal_cwd(pane, surface, cwd).await;
                self.refresh_window_title().await;
                if let Some(ws_id) = ws_id {
                    self.sync_workspace_label(ws_id).await;
                }
                self.refresh_file_browser_from_focus().await;
                self.refresh_worktrees_from_focus().await;
                self.refresh_session_panel(false).await;
            }
            GtkCommand::BrowserUriChanged { pane, surface, url } => {
                let _ = self.store.update_browser_url(pane, surface, url).await;
            }
            GtkCommand::AddToChat { pane, text } => self.add_to_chat(pane, &text).await,
            GtkCommand::HandOffChat {
                pane,
                agent,
                cwd,
                draft,
            } => {
                // The dialog lists every agent; one that cannot chat here opens no tab.
                let installed = match (
                    flowmux_daemon::chat_runtime::Provider::parse(&agent),
                    self.tokio_handle.as_ref(),
                ) {
                    (Some(provider), Some(runtime)) => {
                        self.chat_availability.supports(runtime, provider).await
                    }
                    _ => false,
                };
                if !installed {
                    self.clipboard_toast.show_with_message(&format!(
                        "{agent} is not installed or does not support chat on this machine."
                    ));
                }
                // The new chat connects with its agent's defaults; the draft waits for review.
                else if let Some(chat) = self.add_chat_surface(pane, agent, cwd, None).await {
                    chat.resume();
                    chat.carry_over(crate::ui::pane_terminal::Carried {
                        queue: Vec::new(),
                        draft: flowmux_daemon::chat_runtime::Message {
                            text: draft,
                            images: Vec::new(),
                        },
                    });
                }
            }
            GtkCommand::ChatTitled {
                pane,
                history,
                title,
            } => {
                let surface = self
                    .pane_registry
                    .borrow()
                    .chats
                    .iter()
                    .find(|(_, chat)| chat.history_id() == history)
                    .map(|(surface, _)| *surface);
                let Some(surface) = surface else { return };
                // A tab the user named keeps its name.
                if let Some(ws_id) = self
                    .store
                    .update_surface_auto_title(pane, surface, title)
                    .await
                {
                    if let Some(latest) = self.store.surface_title(pane, surface).await {
                        self.pane_registry
                            .borrow()
                            .set_surface_title(surface, &latest);
                    }
                    self.refresh_window_title().await;
                    self.sync_workspace_label(ws_id).await;
                }
            }
            GtkCommand::BrowserTitleChanged {
                pane,
                surface,
                title,
            } => {
                if let Some(ws_id) = self
                    .store
                    .update_surface_auto_title(pane, surface, title)
                    .await
                {
                    if let Some(latest) = self.store.surface_title(pane, surface).await {
                        self.pane_registry
                            .borrow()
                            .set_surface_title(surface, &latest);
                    }
                    self.refresh_window_title().await;
                    self.sync_workspace_label(ws_id).await;
                }
            }
            GtkCommand::TerminalTitleChanged {
                pane,
                surface,
                title,
            } => {
                // VTE parsed an OSC 0/2 window title. Prompt-shaped shell
                // titles such as "user@host:~/path" restore cwd-driven labels,
                // and trim-empty or whitespace-only values are ignored. Everything
                // else follows BrowserTitleChanged semantics, respecting title_locked.
                if title.trim().is_empty() {
                    return;
                }
                let signal_title = title.clone();
                let titled = self
                    .store
                    .update_surface_auto_title(pane, surface, title)
                    .await;
                if titled.is_some() {
                    if let Some(latest) = self.store.surface_title(pane, surface).await {
                        self.pane_registry
                            .borrow()
                            .set_surface_title(surface, &latest);
                    }
                }
                // A status change already schedules the workspace display refresh.
                let synced = self
                    .refresh_agent_screen_status(surface, Some(signal_title))
                    .await;
                if let Some(ws_id) = titled.filter(|ws_id| synced != Some(*ws_id)) {
                    self.schedule_agent_display_refresh(ws_id);
                }
            }
            GtkCommand::TerminalContentsChanged { surface } => {
                self.refresh_agent_screen_status(surface, None).await;
            }
            GtkCommand::TerminalProgramOwnerChanged { surface } => {
                let terminal = self.pane_registry.borrow().terminals.get(&surface).cloned();
                match terminal {
                    Some(terminal) => {
                        if self
                            .store
                            .terminal_program_status(surface)
                            .await
                            .is_some_and(|snapshot| {
                                snapshot.generation != terminal.program_status_generation
                            })
                        {
                            self.store.forget_terminal_program_status(surface).await;
                        } else if terminal.pid.get().is_none() {
                            self.store.terminal_program_process_exited(surface).await;
                        }
                    }
                    None => self.store.forget_terminal_program_status(surface).await,
                }
                let workspace = self
                    .pane_registry
                    .borrow()
                    .surface_workspace
                    .get(&surface)
                    .copied();
                if let Some(workspace) = workspace {
                    self.sync_workspace_agent_status(workspace).await;
                }
            }
            GtkCommand::TerminalProgramStatusObserved {
                surface,
                snapshot,
                ack,
            } => {
                let matches = self
                    .pane_registry
                    .borrow()
                    .terminals
                    .get(&surface)
                    .is_some_and(|terminal| {
                        terminal.pid.get().and_then(|pid| u32::try_from(pid).ok())
                            == Some(snapshot.owner_pid)
                            && terminal.program_status_generation == snapshot.generation
                    });
                let result = if matches {
                    self.store
                        .report_terminal_program_status_with_visibility(
                            surface,
                            snapshot,
                            self.is_agent_surface_visible(surface),
                        )
                        .await
                        .map(|_| ())
                } else {
                    Err("terminal report belongs to a different or ended PTY".into())
                };
                if result.is_ok() {
                    let workspace = self
                        .pane_registry
                        .borrow()
                        .surface_workspace
                        .get(&surface)
                        .copied();
                    if let Some(workspace) = workspace {
                        self.sync_workspace_agent_status(workspace).await;
                    }
                }
                let _ = ack.send(result);
            }
            GtkCommand::TerminalOutputObserved {
                surface,
                alternate_screen,
                ack,
            } => {
                // Mapped VTE widgets already report their grid changes through
                // TerminalContentsChanged. The PTY-side signal exists for
                // hidden tabs/workspaces; skipping it here avoids extracting
                // and scanning the same visible screen twice.
                let terminal = self.pane_registry.borrow().terminals.get(&surface).cloned();
                if let (Some(terminal), Some(active)) = (&terminal, alternate_screen) {
                    terminal.set_alternate_screen(active);
                }
                let terminal_is_mapped =
                    terminal.is_some_and(|terminal| terminal.container.is_mapped());
                if !terminal_is_mapped {
                    self.refresh_agent_screen_status(surface, None).await;
                }
                let _ = ack.send(());
            }
            GtkCommand::RefreshWindowTitle => {
                self.refresh_window_title().await;
            }
            GtkCommand::PaneFocused { pane } => {
                self.on_pane_focused(pane).await;
                self.refresh_file_browser_from_focus().await;
                self.refresh_worktrees_from_focus().await;
                self.refresh_session_panel(false).await;
            }
            GtkCommand::BindShell {
                surface,
                binding,
                pid,
                ack,
            } => {
                let terminal = self.pane_registry.borrow().terminals.get(&surface).cloned();
                let result = match terminal {
                    Some(terminal) => {
                        self.store
                            .set_surface_shell_binding(surface, Some(binding))
                            .await;
                        // A reopened shell already carries its explicit admission.
                        let known = terminal
                            .agent_connection
                            .borrow()
                            .as_ref()
                            .is_some_and(|connection| connection.binding == binding);
                        if !known {
                            let mut connection = crate::ui::agent_connection::AgentConnection::new(
                                binding,
                                &terminal.container,
                            );
                            connection.shell = true;
                            connection.render(true, None);
                            *terminal.agent_connection.borrow_mut() = Some(connection);
                        }
                        // Known before the next Host poll: an agent resumed in this shell
                        // reports its session as soon as it starts.
                        if let (Some(pid), Some(connection)) =
                            (pid, terminal.agent_connection.borrow().as_ref())
                        {
                            connection.host_pid.set(Some(pid));
                        }
                        Ok(())
                    }
                    None => Err("terminal tab closed".to_string()),
                };
                let _ = ack.send(result);
            }
            GtkCommand::PaneSendKeys { pane, keys, ack } => {
                let registry = self.pane_registry.borrow();
                let res = match registry.active_terminal(pane) {
                    Some(p) => p.write_input(keys.as_bytes()).map_err(|e| e.to_string()),
                    None => Err(format!("pane not found: {pane}")),
                };
                let _ = ack.send(res);
            }
            GtkCommand::PaneReadScreen { pane, ack } => {
                let registry = self.pane_registry.borrow();
                let res = match registry.active_terminal(pane) {
                    Some(p) => Ok(p.screen_text()),
                    None => Err(format!("pane not found: {pane}")),
                };
                let _ = ack.send(res);
            }
            GtkCommand::FocusPane { pane, ack } => {
                // Existence check up front so a bad id is reported rather
                // than silently no-op'd by focus_pane. Reuses the same
                // grab-focus primitive the notification-click path uses.
                let (known, workspace) = {
                    let registry = self.pane_registry.borrow();
                    (
                        registry.pane_frame(pane).is_some(),
                        registry.workspace_of_pane(pane),
                    )
                };
                if !known {
                    let _ = ack.send(Err(format!("pane not found: {pane}")));
                } else if !self.pane_in_visible_workspace(pane) {
                    // Background workspace: remember the pane for that
                    // workspace's next activation instead of pulling keyboard
                    // focus away from the pane the user is typing in.
                    if let Some(ws_id) = workspace {
                        self.remember_pane_focus(ws_id, pane);
                    }
                    let _ = ack.send(Ok(()));
                } else {
                    self.focus_pane(pane);
                    self.on_pane_focused(pane).await;
                    let _ = ack.send(Ok(()));
                    self.refresh_file_browser_from_focus().await;
                    self.refresh_worktrees_from_focus().await;
                    self.refresh_session_panel(false).await;
                }
            }
            GtkCommand::TogglePaneZoom { pane } => {
                self.toggle_pane_zoom(pane);
            }
            GtkCommand::ResizePane { pane, ratio, ack } => {
                let res = self.resize_pane_ratio(pane, ratio).await;
                let _ = ack.send(res);
            }
            other => unreachable!("non-pane command routed to pane dispatcher: {other:?}"),
        }
    }
}

impl WindowController {
    /// The Host execution whose agent this tab shows: a managed agent's tab, or an
    /// ordinary terminal with an agent running in its shell. Share one fresh Host
    /// snapshot when confirming the closure of multiple tabs.
    pub(super) async fn surface_agent_execution(
        &self,
        pane: PaneId,
        surface: SurfaceId,
        host_snapshot: &mut Option<Vec<flowmux_ipc::agent_host::AgentInstance>>,
    ) -> Option<flowmux_core::AgentViewBinding> {
        if let Some(binding) = self.store.surface_agent_binding(pane, surface).await {
            return Some(binding);
        }
        let binding = self.store.surface_host_binding(pane, surface).await?;
        if host_snapshot.is_none() {
            *host_snapshot = Some(self.host_executions_for_close().await);
        }
        host_snapshot
            .iter()
            .flatten()
            .any(|agent| {
                agent.instance == binding.instance
                    && agent.epoch == binding.epoch
                    && agent.state == flowmux_ipc::agent_host::ProcessState::Running
                    && agent.presence.is_some()
            })
            .then_some(binding)
    }

    fn pane_window(&self, pane: PaneId) -> adw::ApplicationWindow {
        self.pane_registry
            .borrow()
            .workspace_of_pane(pane)
            .map(|id| self.workspace_window(id))
            .unwrap_or_else(|| self.window.clone())
    }

    /// A tab whose agent runs, a Host agent's or a chat's, asks once about that agent.
    /// Returns whether the tab should close, or `None` when no agent runs in it.
    async fn confirm_close_running_tab(&self, pane: PaneId, surface: SurfaceId) -> Option<bool> {
        let title = self.store.surface_title(pane, surface).await?;
        if let Some(binding) = self.surface_agent_execution(pane, surface, &mut None).await {
            return Some(
                self.confirm_close_agent_tab(&self.pane_window(pane), binding, &title)
                    .await,
            );
        }
        self.confirm_close_chat_tab(&self.pane_window(pane), surface, &title)
            .await
    }

    async fn confirm_close_tab(&self, pane: PaneId, surface: SurfaceId) -> bool {
        // Editors use the shared unsaved-changes prompt, just like the tab close button.
        if self.pane_registry.borrow().editors.contains_key(&surface) {
            return true;
        }
        let Some(title) = self.store.surface_title(pane, surface).await else {
            return false;
        };
        let last_tab = self.store.tab_count_in_pane(pane).await == Some(1);
        if last_tab
            && matches!(
                self.store.workspace_pane_count_for(pane).await,
                Some((_, 1))
            )
        {
            // The shared close path already asks before removing the workspace.
            return true;
        }
        let body = if last_tab {
            format!("This will close “{title}”, stop its running process, and remove this pane.")
        } else {
            format!("This will close “{title}” and stop its running process.")
        };
        let dialog = adw::AlertDialog::new(Some("Close tab?"), Some(&body));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("close", "Close");
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        let (tx, rx) = oneshot::channel();
        let tx = Cell::new(Some(tx));
        dialog.connect_response(None, move |_, response| {
            if let Some(tx) = tx.take() {
                let _ = tx.send(response == "close");
            }
        });
        let window = self.pane_window(pane);
        let _native_browser_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        dialog.present(Some(&window));
        rx.await.unwrap_or(false)
    }

    pub(super) async fn close_surface_command(
        &self,
        pane: PaneId,
        surface: SurfaceId,
        confirm: bool,
        ack: oneshot::Sender<Result<(), String>>,
    ) {
        self.close_surface(pane, surface, confirm, true, ack).await;
    }

    /// `ends_terminal`: closing this tab ends its hosted shell, as closing a terminal does.
    /// Retiring a view that another window took over must not: the shell now shows there.
    pub(super) async fn close_surface(
        &self,
        pane: PaneId,
        surface: SurfaceId,
        confirm: bool,
        ends_terminal: bool,
        ack: oneshot::Sender<Result<(), String>>,
    ) {
        // A successful in-process MOVE can rehome the surface before
        // DragSource::drag-end emits its fallback close for the old
        // pane. Reject that stale close before considering whether the
        // old pane is the workspace's last one; otherwise we present a
        // spurious workspace-close dialog and block the GTK dispatcher.
        if self.store.surface_title(pane, surface).await.is_none() {
            let _ = ack.send(Err(format!("surface not found: {surface}")));
            return;
        }
        // The last tab of the last pane also removes its workspace.
        let tabs = self.store.tab_count_in_pane(pane).await;
        let panes = self.store.workspace_pane_count_for(pane).await;
        if confirm && tabs == Some(1) {
            if let Some((ws_id, count)) = panes {
                if count == 1 && !self.confirm_close_workspace(ws_id).await {
                    let _ = ack.send(Err("Pane close cancelled".into()));
                    return;
                }
            }
        }
        if confirm && !self.confirm_dirty_surfaces(&[surface]).await {
            self.forget_chat_close_choices(&[surface]);
            let _ = ack.send(Err("Pane close cancelled".into()));
            return;
        }
        if ends_terminal {
            self.close_hosted_shells(&[surface]);
        }
        let outcome = self.store.close_surface(pane, surface).await;
        if outcome.is_some()
            && !matches!(
                outcome,
                Some(flowmux_daemon::CloseOutcome::WorkspaceRemoved { .. })
            )
        {
            self.forget_closed_surfaces_ui_state(&[surface]);
        }
        match outcome {
            None => {
                let _ = ack.send(Err(format!("surface not found: {surface}")));
            }
            Some(flowmux_daemon::CloseOutcome::WorkspaceRemoved { workspace }) => {
                self.drop_workspace(workspace);
                self.activate_active_or_show_empty().await;
                let _ = ack.send(Ok(()));
            }
            Some(flowmux_daemon::CloseOutcome::SurfaceRemoved { workspace }) => {
                // Only one surface in the same pane disappeared. Full
                // workspace rerender would lose other panes' shell and
                // browser state, so detach incrementally. If the store
                // moved active to a new surface, activate it to sync the
                // stack and tab highlight.
                self.pane_registry
                    .borrow_mut()
                    .detach_surface_widget(pane, surface);
                if let Some(ws) = self.store.get_workspace(workspace).await {
                    if let Some(active) = ws
                        .surfaces
                        .iter()
                        .find_map(|s| s.root_pane.active_surface_id(pane))
                    {
                        self.pane_registry
                            .borrow_mut()
                            .activate_surface(pane, active);
                    }
                    self.refresh_workspace_solo(&ws);
                }
                self.refresh_window_title().await;
                self.sync_workspace_agent_status_from_store(workspace).await;
                let _ = ack.send(Ok(()));
            }
            Some(flowmux_daemon::CloseOutcome::PaneRemoved { workspace }) => {
                // Incremental collapse — see
                // `apply_close_pane_incremental_or_rerender`
                // for the details. Keeps every other pane's
                // widget alive across the close.
                self.apply_close_pane_incremental_or_rerender(workspace, pane)
                    .await;
                // Alt+W on a single-tab pane lands here. Without this
                // call focus stays on the dead pane id, so arrow keys
                // / typing go nowhere until the user clicks a sibling.
                // CloseFocused already calls focus_after_close in the
                // same situation; keep the two close paths in sync.
                self.focus_after_close(workspace, pane).await;
                self.sync_workspace_agent_status_from_store(workspace).await;
                let _ = ack.send(Ok(()));
            }
        }
    }
}
