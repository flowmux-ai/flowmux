// SPDX-License-Identifier: GPL-3.0-or-later
//! Closing a view detaches; stopping an execution requires an explicit action.

use super::*;
use flowmux_ipc::agent_host::{
    AgentInstance, AttachmentKey, ClientRole, HostClient, HostRequest, HostResponse, TerminateMode,
};
use std::os::unix::fs::{FileTypeExt, MetadataExt};

/// Agents and native chats in this window that the user chose to stop when closing it.
#[derive(Default)]
pub(super) struct CloseAgentTargets {
    pub(super) agents: Vec<AttachmentKey>,
    pub(super) chats: Vec<crate::ui::chat_pane::ChatPane>,
}

impl CloseAgentTargets {
    pub(super) fn is_empty(&self) -> bool {
        self.agents.is_empty() && self.chats.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.agents.len() + self.chats.len()
    }
}

impl WindowController {
    pub(crate) fn show_stop_other_agent_host_dialog(&self, window: &adw::ApplicationWindow) {
        let controller = self.clone();
        let window = window.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = controller.stop_other_agent_host(&window).await {
                show_error_dialog(&window, "Cannot stop Agent Host", &format!("{error:#}")).await;
            }
        });
    }

    async fn stop_other_agent_host(&self, window: &adw::ApplicationWindow) -> anyhow::Result<()> {
        let current = flowmux_config::paths::agent_host_socket();
        let hosts: Vec<_> = self
            .bridge
            .agent_registry
            .borrow()
            .other_hosts
            .iter()
            .filter(|socket| **socket != current)
            .filter_map(|socket| Some((socket.clone(), socket_identity(socket)?)))
            .collect();
        let paths: Vec<_> = hosts
            .iter()
            .map(|(socket, _)| socket.to_string_lossy())
            .collect();
        let body = "Stopping this Host ends its agents and the shells of its terminal tabs. Work in progress may be lost.";
        let body = match paths.as_slice() {
            [] => return Ok(()),
            [path] => format!("{body}\n\n{path}"),
            _ => format!("Choose which Host to stop. {body}"),
        };
        let dialog = adw::AlertDialog::new(Some("Stop other Agent Host?"), Some(&body));
        let picker = gtk::DropDown::from_strings(
            &paths.iter().map(|path| path.as_ref()).collect::<Vec<_>>(),
        );
        crate::ui::popover_pos::configure_dropdown(&picker);
        if hosts.len() > 1 {
            picker.update_property(&[gtk::accessible::Property::Label("Agent Host socket")]);
            dialog.set_extra_child(Some(&picker));
        }
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("stop", "Stop Host");
        dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let response = {
            let _native_view_suspend =
                crate::ui::browser_pane::suspend_native_browser_views_for_window(
                    window.upcast_ref(),
                );
            dialog.choose_future(window).await
        };
        if response != "stop" {
            return Ok(());
        }
        let Some((socket, identity)) = hosts.into_iter().nth(picker.selected() as usize) else {
            return Ok(());
        };
        if !self
            .bridge
            .agent_registry
            .borrow()
            .other_hosts
            .contains(&socket)
        {
            return Ok(());
        }
        let handle = self
            .tokio_handle
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Agent Host runtime unavailable"))?;
        let stopped = handle
            .spawn(async move {
                match socket_identity(&socket) {
                    None => return Ok(false),
                    Some(found) if found != identity => {
                        anyhow::bail!("The Agent Host changed. Reopen the dialog to stop it.")
                    }
                    _ => {}
                }
                let result = tokio::time::timeout(
                    Duration::from_secs(3),
                    HostClient::stop_all(&socket, false),
                )
                .await
                .map_err(|_| {
                    anyhow::anyhow!("Stop result unknown. Check Agents before retrying.")
                })?;
                if result.as_ref().is_err_and(|error| {
                    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                        matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                        )
                    })
                }) {
                    return Ok(false);
                }
                result.map(|()| true)
            })
            .await??;
        if stopped {
            self.clipboard_toast
                .show_with_message("Stop requested for the selected Agent Host.");
        }
        Ok(())
    }

    pub(super) async fn control_managed_agent(
        &self,
        binding: flowmux_core::AgentViewBinding,
        mode: TerminateMode,
    ) -> Result<(), String> {
        {
            let registry = self.bridge.agent_registry.borrow();
            if !registry.available {
                return Err("Agent Host is unavailable; execution state is unknown.".into());
            }
            if !registry
                .agents
                .iter()
                .any(|agent| agent.instance == binding.instance && agent.epoch == binding.epoch)
            {
                return Err("Agent is no longer in this Host".into());
            }
        }
        self.send_agent_control(binding, mode).await?;
        self.clipboard_toast.show_with_message(match mode {
            TerminateMode::Interrupt => "Ctrl+C sent. Waiting for the agent's next state.",
            TerminateMode::Terminate => {
                "Termination requested. Force termination becomes available if it times out."
            }
            TerminateMode::Force => "Force termination requested. Waiting for process exit.",
        });
        Ok(())
    }

    async fn send_agent_control(
        &self,
        binding: flowmux_core::AgentViewBinding,
        mode: TerminateMode,
    ) -> Result<(), String> {
        let handle = self
            .tokio_handle
            .as_ref()
            .ok_or("Agent Host runtime unavailable")?;
        let socket = flowmux_config::paths::agent_host_socket();
        handle
            .spawn(async move {
                flowmux_cli::agent_host::control(&socket, binding, mode)
                    .await
                    .map_err(|error| format!("{error:#}"))
            })
            .await
            .map_err(|error| {
                format!("Control result unknown: {error}. Check Agents before retrying.")
            })?
    }

    /// Agents the Host is running: managed ones and terminals with an agent in their shell.
    pub(super) fn running_agents(&self) -> Vec<AgentInstance> {
        let registry = self.bridge.agent_registry.borrow();
        if !registry.available {
            return Vec::new();
        }
        registry
            .agents
            .iter()
            .filter(|agent| agent.is_running_agent())
            .cloned()
            .collect()
    }

    pub(super) async fn host_executions_for_close(&self) -> Vec<AgentInstance> {
        // The display snapshot can lag the Host's detection of a new agent.
        if let Some(handle) = &self.tokio_handle {
            if let Ok(Ok(Ok(agents))) = handle
                .spawn(async {
                    tokio::time::timeout(
                        Duration::from_secs(1),
                        crate::agent_host::list_executions(
                            &flowmux_config::paths::agent_host_socket(),
                        ),
                    )
                    .await
                })
                .await
            {
                return agents;
            }
        }
        self.bridge.agent_registry.borrow().agents.clone()
    }

    /// Running native chat tabs in workspaces owned by this window.
    fn running_chats_for_close(
        &self,
        window: &adw::ApplicationWindow,
    ) -> Vec<crate::ui::chat_pane::ChatPane> {
        let workspaces: Vec<_> = self
            .surfaces
            .borrow()
            .keys()
            .copied()
            .filter(|id| self.workspace_window(*id) == *window)
            .collect();
        let registry = self.pane_registry.borrow();
        workspaces
            .into_iter()
            .flat_map(|id| registry.surface_ids_in_workspace(id))
            .filter_map(|surface| registry.chats.get(&surface))
            .filter(|chat| chat.runs())
            .cloned()
            .collect()
    }

    /// Capture the attachments and running chats covered by the question. A later close step may
    /// be cancelled, or an agent may move to another window before its stop reaches the Host.
    pub(super) async fn confirm_close_with_agents(
        &self,
        window: &adw::ApplicationWindow,
    ) -> Option<CloseAgentTargets> {
        let mut agents = Vec::new();
        for agent in self
            .host_executions_for_close()
            .await
            .into_iter()
            .filter(AgentInstance::is_running_agent)
        {
            if self
                .verified_agent_location(&agent)
                .await
                .is_some_and(|location| self.workspace_window(location.workspace) == *window)
            {
                agents.push(agent.attachment.expect("verified attachment").key);
            }
        }
        let chats = self.running_chats_for_close(window);
        let total = agents.len() + chats.len();
        if total == 0 {
            return Some(CloseAgentTargets::default());
        }
        match std::env::var("FLOWMUX_CLOSE_AGENTS").as_deref() {
            Ok("keep") => return Some(CloseAgentTargets::default()),
            Ok("stop") => return Some(CloseAgentTargets { agents, chats }),
            _ => {}
        }
        if crate::ui::is_unattended_close() {
            return Some(CloseAgentTargets::default());
        }
        let dialog = close_with_agents_dialog(total);
        let _native_view_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        match dialog.choose_future(window).await.as_str() {
            "keep" => Some(CloseAgentTargets::default()),
            "stop" => Some(CloseAgentTargets { agents, chats }),
            _ => None,
        }
    }

    pub(super) async fn stop_viewed_agents(
        &self,
        targets: Vec<AttachmentKey>,
    ) -> anyhow::Result<()> {
        let handle = self
            .tokio_handle
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Agent Host runtime unavailable"))?;
        let socket = flowmux_config::paths::agent_host_socket();
        handle
            .spawn(async move {
                let client = tokio::time::timeout(
                    Duration::from_secs(3),
                    HostClient::connect(&socket, ClientRole::Relay),
                )
                .await??;
                for key in targets {
                    let reply = tokio::time::timeout(
                        Duration::from_secs(3),
                        client.call(HostRequest::StopViewedAgent { key }),
                    )
                    .await??;
                    anyhow::ensure!(
                        matches!(reply, HostResponse::Ok),
                        "Unexpected response to the agent stop request"
                    );
                }
                Ok(())
            })
            .await?
    }

    /// Closing a managed tab only detaches, so ask whether the agent should keep running.
    /// Returns whether the tab should close.
    pub(super) async fn confirm_close_agent_tab(
        &self,
        window: &adw::ApplicationWindow,
        binding: flowmux_core::AgentViewBinding,
        title: &str,
    ) -> bool {
        // Nothing to decide for an ended or unobservable execution.
        if self.managed_session_agent(binding).is_none() {
            return true;
        }
        let dialog = adw::AlertDialog::new(
            Some("Close agent tab?"),
            Some(&format!(
                "“{title}” is still running. Keep it running in Background and reopen it from Agents, or terminate it. Terminating may lose work in progress."
            )),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("stop", "Terminate agent");
        dialog.add_response("keep", "Keep running");
        dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("cancel");
        let _native_view_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        match dialog.choose_future(window).await.as_str() {
            "keep" => true,
            "stop" => match self
                .send_agent_control(binding, TerminateMode::Terminate)
                .await
            {
                Ok(()) => true,
                Err(error) => {
                    show_error_dialog(window, "Cannot terminate agent", &error).await;
                    false
                }
            },
            _ => false,
        }
    }

    /// A chat's agent runs in the Host, which can keep it after its tab closes, so ask
    /// whether it should keep running. Returns whether the tab should close, or `None`
    /// when no agent runs the tab's chat.
    pub(super) async fn confirm_close_chat_tab(
        &self,
        window: &adw::ApplicationWindow,
        surface: SurfaceId,
        title: &str,
    ) -> Option<bool> {
        // A clone held past the close would keep the chat attached to this window.
        let chat = self
            .pane_registry
            .borrow()
            .chats
            .get(&surface)
            .filter(|chat| chat.runs())
            .cloned()?;
        let dialog = close_chat_tab_dialog(title);
        let _native_view_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        let end = match dialog.choose_future(window).await.as_str() {
            "keep" => false,
            "stop" => true,
            _ => return Some(false),
        };
        chat.release_with_tab(end);
        Some(true)
    }

    /// Closing a workspace only detaches its agents, so ask whether they should keep running.
    /// A chat's answer applies as its tab closes, after any later question of that close.
    /// Returns whether the workspace should close.
    pub(super) async fn confirm_close_workspace_agents(
        &self,
        window: &adw::ApplicationWindow,
        title: &str,
        agents: &[flowmux_core::AgentViewBinding],
        chats: &[crate::ui::chat_pane::ChatPane],
    ) -> bool {
        let dialog = close_workspace_with_agents_dialog(title, agents.len(), chats.len());
        let _native_view_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        let end = match dialog.choose_future(window).await.as_str() {
            "keep" => false,
            "stop" => {
                for binding in agents {
                    if let Err(error) = self
                        .send_agent_control(*binding, TerminateMode::Terminate)
                        .await
                    {
                        show_error_dialog(window, "Cannot terminate agent", &error).await;
                        return false;
                    }
                }
                true
            }
            _ => return false,
        };
        for chat in chats {
            chat.choose_on_close(Some(end));
        }
        true
    }
}

fn close_workspace_with_agents_dialog(
    title: &str,
    agents: usize,
    chats: usize,
) -> adw::AlertDialog {
    let count = agents + chats;
    let (running, them, stop) = if count == 1 {
        ("1 running agent".to_owned(), "it", "Terminate agent")
    } else {
        (
            format!("{count} running agents"),
            "them",
            "Terminate agents",
        )
    };
    let dialog = adw::AlertDialog::new(
        Some("Close workspace?"),
        Some(&format!(
            "“{title}” has {running}. Keep {them} running in Background and reopen {them} from Agents, or terminate {them}. Terminating may lose work in progress."
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("stop", stop);
    dialog.add_response("keep", "Keep running");
    dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
    // Preserve the explicit choice for a workspace containing only chats.
    dialog.set_default_response(Some(if agents == 0 { "cancel" } else { "keep" }));
    dialog.set_close_response("cancel");
    dialog
}

fn close_chat_tab_dialog(title: &str) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(
        Some("Close chat tab?"),
        Some(&format!(
            "“{title}” is still running. Keep it running in Background and reopen it from Agents, or terminate it. Terminating stops a running turn and may lose work in progress."
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("stop", "Terminate agent");
    dialog.add_response("keep", "Keep running");
    dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
    // Require an explicit choice to keep or terminate the chat.
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

fn socket_identity(socket: &std::path::Path) -> Option<(u64, u64)> {
    let metadata = std::fs::symlink_metadata(socket).ok()?;
    metadata
        .file_type()
        .is_socket()
        .then(|| (metadata.dev(), metadata.ino()))
}

/// The one question a closing window asks about the agents it would leave behind.
pub(super) fn close_with_agents_dialog(count: usize) -> adw::AlertDialog {
    let (heading, them) = if count == 1 {
        ("1 agent is still running".to_owned(), "it")
    } else {
        (format!("{count} agents are still running"), "them")
    };
    let dialog = adw::AlertDialog::new(
        Some(&heading),
        Some(&format!(
            "Keep {them} working in Background, or stop {them} when this window closes. Stopping may lose work in progress."
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("stop", "Stop agents");
    dialog.add_response("keep", "Keep running");
    dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("keep"));
    dialog.set_close_response("cancel");
    dialog
}

/// Asked when the session cannot be saved after the user chose to stop this window's agents.
/// Only the agents this window shows stop; the Host ignores ones another window holds.
pub(super) fn close_unsaved_with_agents_dialog(
    count: usize,
    error: &impl std::fmt::Display,
) -> adw::AlertDialog {
    let (agents, stop) = if count == 1 {
        ("its agent".to_owned(), "Stop agent and close")
    } else {
        (format!("its {count} agents"), "Stop agents and close")
    };
    let dialog = adw::AlertDialog::new(
        Some("Could not save session"),
        Some(&format!(
            "Close this window without saving and stop {agents}? Workspace and layout changes since the last successful save will be lost. Stopping may lose work in progress.\n\n{error}"
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("close", stop);
    dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[gtk::test]
    fn closing_window_asks_about_agents_with_keep_as_default_and_cancel_on_dismiss() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let dialog = close_with_agents_dialog(2);
        assert_eq!(
            dialog.heading().as_deref(),
            Some("2 agents are still running")
        );
        assert_eq!(
            close_with_agents_dialog(1).heading().as_deref(),
            Some("1 agent is still running")
        );
        assert_eq!(dialog.default_response().as_deref(), Some("keep"));
        assert_eq!(dialog.close_response(), "cancel");
        assert_eq!(
            dialog.response_appearance("stop"),
            adw::ResponseAppearance::Destructive
        );
        for response in ["cancel", "stop", "keep"] {
            assert!(dialog.has_response(response), "missing response {response}");
        }
    }

    #[gtk::test]
    fn unsaved_close_offers_stopping_agents_with_cancel_as_default() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let dialog = close_unsaved_with_agents_dialog(2, &"schema version 5 is newer");
        assert_eq!(dialog.heading().as_deref(), Some("Could not save session"));
        assert!(dialog.body().contains("stop its 2 agents"));
        assert!(dialog.body().contains("schema version 5 is newer"));
        assert!(close_unsaved_with_agents_dialog(1, &"e")
            .body()
            .contains("stop its agent?"));
        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
        assert_eq!(dialog.close_response(), "cancel");
        assert_eq!(
            dialog.response_appearance("close"),
            adw::ResponseAppearance::Destructive
        );
    }

    #[gtk::test]
    async fn closing_a_running_chat_tab_asks_whether_its_agent_keeps_running() {
        use flowmux_daemon::chat_runtime::Input;
        let (controller, _, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.CloseChatTab",
        )
        .await;
        let (bridge, rx) = Bridge::new();
        spawn_dispatch_loop(rx, controller.clone());
        controller.window.present();
        let previous: RefCell<Option<adw::AlertDialog>> = RefCell::default();
        // Closes `surface` through the tab's button or the shortcut, answering any question.
        let close = |surface: SurfaceId, button: bool, response: Option<&'static str>| {
            let (bridge, controller, previous) = (&bridge, &controller, &previous);
            async move {
                let (ack, closed) = oneshot::channel();
                bridge
                    .tx
                    .send(if button {
                        GtkCommand::CloseSurfaceButton { pane, surface, ack }
                    } else {
                        GtkCommand::ConfirmCloseSurface { pane, surface, ack }
                    })
                    .await
                    .unwrap();
                if let Some(response) = response {
                    let dialog = glib::future_with_timeout(Duration::from_secs(2), async {
                        loop {
                            // The answered dialog stays visible while it animates closed.
                            if let Some(dialog) = controller
                                .window
                                .visible_dialog()
                                .and_downcast::<adw::AlertDialog>()
                                .filter(|dialog| previous.borrow().as_ref() != Some(dialog))
                            {
                                break dialog;
                            }
                            glib::timeout_future(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    assert_eq!(dialog.heading().as_deref(), Some("Close chat tab?"));
                    assert!(dialog.body().contains("from Agents"), "{}", dialog.body());
                    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                    assert_eq!(dialog.close_response(), "cancel");
                    dialog.emit_by_name::<()>("response", &[&response]);
                    dialog.close();
                    *previous.borrow_mut() = Some(dialog);
                }
                glib::future_with_timeout(Duration::from_secs(2), closed)
                    .await
                    .expect("the close finished without another question")
                    .unwrap()
            }
        };
        let open = || async {
            let chat = controller
                .add_chat_surface(pane, "Codex".into(), std::env::temp_dir(), None)
                .await
                .unwrap();
            let surface = controller
                .pane_registry
                .borrow()
                .active_surface(pane)
                .unwrap();
            (surface, chat.connect_for_test())
        };
        let shown = |surface| {
            controller
                .pane_registry
                .borrow()
                .chats
                .contains_key(&surface)
        };

        let (surface, sent) = open().await;
        assert!(close(surface, true, Some("cancel")).await.is_err());
        assert!(shown(surface));
        assert!(
            sent.is_empty() && !sent.is_closed(),
            "Cancel leaves the agent alone"
        );
        // Keep sends nothing and lets go of the chat, so the Host keeps it available from Agents.
        assert!(close(surface, false, Some("keep")).await.is_ok());
        assert!(!shown(surface));
        assert!(sent.is_empty() && sent.is_closed(), "{:?}", sent.try_recv());

        let (surface, sent) = open().await;
        assert!(close(surface, true, Some("stop")).await.is_ok());
        assert!(!shown(surface));
        assert!(matches!(sent.try_recv(), Ok(Input::End)));
        assert!(sent.is_empty(), "Terminate ends the chat once, now");

        // A chat no agent runs closes without asking.
        let chat = controller
            .add_chat_surface(pane, "Codex".into(), std::env::temp_dir(), None)
            .await
            .unwrap();
        assert!(!chat.runs());
        drop(chat);
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        assert!(close(surface, true, None).await.is_ok());
        assert!(!shown(surface));
        controller.window.destroy();
    }

    #[gtk::test]
    async fn closing_a_workspace_settles_its_running_chats_as_their_tabs_close() {
        use flowmux_daemon::chat_runtime::Input;
        let (controller, workspace, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.CloseWorkspaceChats",
        )
        .await;
        let (bridge, rx) = Bridge::new();
        spawn_dispatch_loop(rx, controller.clone());
        controller.window.present();
        let mut open = Vec::new();
        for _ in 0..3 {
            let chat = controller
                .add_chat_surface(pane, "Codex".into(), std::env::temp_dir(), None)
                .await
                .unwrap();
            let surface = controller
                .pane_registry
                .borrow()
                .active_surface(pane)
                .unwrap();
            open.push((surface, chat.connect_for_test(), chat));
        }
        let [(kept, kept_sent, _), (forgotten, forgotten_sent, _), (_, ended_sent, ended)] =
            <[_; 3]>::try_from(open).ok().unwrap();
        // A chosen end applies as the tab closes, and once.
        ended.choose_on_close(Some(true));
        ended.end_with_tab();
        assert!(matches!(ended_sent.try_recv(), Ok(Input::End)));
        assert!(ended_sent.is_empty() && ended_sent.is_closed());
        drop(ended);

        let asked = {
            let controller = controller.clone();
            glib::spawn_future_local(
                async move { controller.confirm_close_workspace(workspace).await },
            )
        };
        let dialog = glib::future_with_timeout(Duration::from_secs(2), async {
            loop {
                if let Some(dialog) = controller
                    .window
                    .visible_dialog()
                    .and_downcast::<adw::AlertDialog>()
                {
                    break dialog;
                }
                glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // The ended chat no longer counts.
        assert!(
            dialog.body().contains("has 2 running agents"),
            "{}",
            dialog.body()
        );
        assert!(dialog.body().contains("from Agents"), "{}", dialog.body());
        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
        dialog.emit_by_name::<()>("response", &[&"keep"]);
        dialog.close();
        assert!(asked.await.unwrap());
        // The answer waits for the close; a cancelled close forgets it.
        assert!(kept_sent.is_empty() && !kept_sent.is_closed());
        controller.forget_chat_close_choices(&[forgotten]);

        let (ack, closed) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RemoveWorkspace {
                id: workspace,
                confirm: false,
                ack,
            })
            .await
            .unwrap();
        glib::future_with_timeout(Duration::from_secs(2), closed)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!controller.pane_registry.borrow().chats.contains_key(&kept));
        assert!(
            kept_sent.is_empty() && kept_sent.is_closed(),
            "kept running"
        );
        assert!(matches!(forgotten_sent.try_recv(), Ok(Input::EndAfterTurn)));
        controller.window.destroy();
    }

    /// A workspace close cancelled at the unsaved-changes question leaves its chat as it was.
    #[gtk::test]
    async fn a_cancelled_workspace_close_forgets_its_chats_answer() {
        use flowmux_daemon::chat_runtime::Input;
        use webkit6::prelude::*;
        let (controller, workspace, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.CancelWorkspaceChats",
        )
        .await;
        let (bridge, rx) = Bridge::new();
        spawn_dispatch_loop(rx, controller.clone());
        controller.window.present();
        let chat = controller
            .add_chat_surface(pane, "Codex".into(), std::env::temp_dir(), None)
            .await
            .unwrap();
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        let sent = chat.connect_for_test();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("unsaved.txt");
        std::fs::write(&file, "original").unwrap();
        let (_, editor_id) = controller
            .store
            .add_editor_surface_to_pane(pane, root.path().into())
            .await
            .unwrap();
        controller
            .attach_or_rerender_surface(workspace, pane, editor_id, None)
            .await
            .unwrap();
        let editor = controller.pane_registry.borrow().editors[&editor_id].clone();
        editor.open_file(&file).await.unwrap();
        editor.flush_pending_changes().await.unwrap();
        editor.grab_focus();
        editor
            .focus_widget()
            .downcast::<webkit6::WebView>()
            .unwrap()
            .execute_editing_command_with_argument("InsertText", "unsaved");
        glib::future_with_timeout(Duration::from_secs(5), async {
            while editor.dirty_document_paths().is_empty() {
                glib::timeout_future(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the editor holds an unsaved change");

        // Answers the next question after `shown`, whose heading holds `heading`.
        let answer =
            |shown: Option<adw::AlertDialog>, heading: &'static str, response: &'static str| {
                let controller = controller.clone();
                async move {
                    let dialog = glib::future_with_timeout(Duration::from_secs(5), async {
                        loop {
                            if let Some(dialog) = controller
                                .window
                                .visible_dialog()
                                .and_downcast::<adw::AlertDialog>()
                                .filter(|dialog| shown.as_ref() != Some(dialog))
                            {
                                break dialog;
                            }
                            glib::timeout_future(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap_or_else(|_| panic!("no {heading:?} question"));
                    assert!(
                        dialog.heading().as_deref().unwrap_or("").contains(heading),
                        "{:?}",
                        dialog.heading()
                    );
                    dialog.emit_by_name::<()>("response", &[&response]);
                    dialog.close();
                    dialog
                }
            };
        let (ack, closed) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::RemoveWorkspace {
                id: workspace,
                confirm: true,
                ack,
            })
            .await
            .unwrap();
        let asked = answer(None, "Close workspace?", "keep").await;
        answer(Some(asked), "", "cancel").await;
        let result = glib::future_with_timeout(Duration::from_secs(5), closed)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err(), "the unsaved change cancelled the close");
        assert!(controller.store.get_workspace(workspace).await.is_some());
        assert!(
            chat.runs(),
            "Keep running did not let go of a chat that stays"
        );
        assert!(sent.is_empty() && !sent.is_closed());

        // Closed later without a question, the chat ends as any closed chat does.
        drop(chat);
        let (ack, closed) = oneshot::channel();
        bridge
            .tx
            .send(GtkCommand::CloseSurface { pane, surface, ack })
            .await
            .unwrap();
        glib::future_with_timeout(Duration::from_secs(5), closed)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(sent.try_recv(), Ok(Input::EndAfterTurn)));
        editor.discard_all_dirty().await.unwrap();
        controller.window.destroy();
    }

    #[gtk::test]
    fn closing_workspace_names_where_kept_agents_and_chats_reopen() {
        adw::init().expect("libadwaita should initialize in GTK test");
        let body = |agents, chats| close_workspace_with_agents_dialog("ws", agents, chats).body();
        assert!(body(1, 0).contains(
            "has 1 running agent. Keep it running in Background and reopen it from Agents"
        ));
        assert!(body(0, 2).contains(
            "has 2 running agents. Keep them running in Background and reopen them from Agents"
        ));
        assert!(body(1, 1).contains("reopen them from Agents"));
        // Closing chats alone still requires an explicit choice.
        let default = |agents, chats| {
            close_workspace_with_agents_dialog("ws", agents, chats)
                .default_response()
                .map(|response| response.to_string())
        };
        assert_eq!(default(1, 0).as_deref(), Some("keep"));
        assert_eq!(default(1, 1).as_deref(), Some("keep"));
        assert_eq!(default(0, 2).as_deref(), Some("cancel"));
        assert_eq!(
            close_chat_tab_dialog("chat").default_response().as_deref(),
            Some("cancel")
        );
    }

    #[gtk::test]
    async fn closing_workspace_asks_about_its_agents() {
        use flowmux_ipc::agent_host::{AgentInstance, ProcessState};
        let (controller, workspace, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.CloseWorkspaceAgents",
        )
        .await;
        let surface = controller
            .pane_registry
            .borrow()
            .active_surface(pane)
            .unwrap();
        // An ordinary terminal whose shell runs an agent in the Host.
        let binding = flowmux_core::AgentViewBinding {
            instance: flowmux_core::AgentInstanceId::new(),
            epoch: uuid::Uuid::new_v4(),
        };
        controller
            .store
            .set_surface_shell_binding(surface, Some(binding))
            .await;
        controller.bridge.agent_registry.send_modify(|snapshot| {
            snapshot.available = true;
            snapshot.agents = vec![AgentInstance {
                instance: binding.instance,
                epoch: binding.epoch,
                provider: "bash".into(),
                label: "shell".into(),
                cwd: "/tmp".into(),
                pid: None,
                process_start: None,
                boot_id: None,
                state: ProcessState::Running,
                force_terminate_allowed: false,
                exit_status: None,
                view: None,
                attachment: None,
                view_owner: None,
                error: None,
                presence: Some(flowmux_core::AgentPresence::new(
                    "claude",
                    flowmux_core::AgentActivity::Running,
                    None,
                )),
                shell: true,
            }];
        });
        let (bridge, rx) = Bridge::new();
        spawn_dispatch_loop(rx, controller.clone());
        controller.window.present();
        let mut previous: Option<adw::AlertDialog> = None;
        for response in ["cancel", "keep"] {
            let (ack, closed) = oneshot::channel();
            bridge
                .tx
                .send(GtkCommand::RemoveWorkspace {
                    id: workspace,
                    confirm: true,
                    ack,
                })
                .await
                .unwrap();
            let dialog = glib::future_with_timeout(Duration::from_secs(2), async {
                loop {
                    // The answered dialog stays visible while it animates closed.
                    if let Some(dialog) = controller
                        .window
                        .visible_dialog()
                        .and_downcast::<adw::AlertDialog>()
                        .filter(|dialog| previous.as_ref() != Some(dialog))
                    {
                        break dialog;
                    }
                    glib::timeout_future(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(
                dialog.body().contains("has 1 running agent"),
                "{}",
                dialog.body()
            );
            assert_eq!(dialog.default_response().as_deref(), Some("keep"));
            assert!(dialog.has_response("stop"));
            dialog.emit_by_name::<()>("response", &[&response]);
            dialog.close();
            previous = Some(dialog);
            let result = glib::future_with_timeout(Duration::from_secs(2), closed)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result.is_ok(), response == "keep", "{response}: {result:?}");
            assert_eq!(
                controller.store.get_workspace(workspace).await.is_some(),
                response == "cancel"
            );
        }
        controller.window.destroy();
    }

    #[gtk::test]
    async fn closing_window_with_running_chats_asks_whether_to_keep_or_stop() {
        use flowmux_daemon::chat_runtime::Input;
        let (controller, _, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.CloseWindowChats",
        )
        .await;
        controller.window.present();

        // Offline chats do not prompt on window close.
        let _offline = controller
            .add_chat_surface(pane, "Antigravity".into(), std::env::temp_dir(), None)
            .await
            .unwrap();
        let none = controller
            .confirm_close_with_agents(&controller.window)
            .await
            .unwrap();
        assert!(none.is_empty());

        let chat = controller
            .add_chat_surface(pane, "Antigravity".into(), std::env::temp_dir(), None)
            .await
            .unwrap();
        let sent = chat.connect_for_test();

        let previous: RefCell<Option<adw::AlertDialog>> = RefCell::default();
        let ask = |response: &'static str| {
            let (controller, previous) = (&controller, &previous);
            async move {
                let responder = controller.clone();
                let prev = previous.borrow().clone();
                let (dialog_tx, dialog_rx) = oneshot::channel();
                glib::spawn_future_local(async move {
                    let dialog = glib::future_with_timeout(Duration::from_secs(2), async {
                        loop {
                            if let Some(dialog) = responder
                                .window
                                .visible_dialog()
                                .and_downcast::<adw::AlertDialog>()
                                .filter(|dialog| prev.as_ref() != Some(dialog))
                            {
                                break dialog;
                            }
                            glib::timeout_future(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    assert_eq!(
                        dialog.heading().as_deref(),
                        Some("1 agent is still running")
                    );
                    dialog.emit_by_name::<()>("response", &[&response]);
                    dialog.close();
                    let _ = dialog_tx.send(dialog);
                });
                let result = controller
                    .confirm_close_with_agents(&controller.window)
                    .await;
                *previous.borrow_mut() = Some(dialog_rx.await.unwrap());
                result
            }
        };

        assert!(ask("cancel").await.is_none());
        assert!(sent.try_recv().is_err());

        let keep = ask("keep").await.unwrap();
        assert!(keep.is_empty());
        assert!(sent.try_recv().is_err());

        let stop = ask("stop").await.unwrap();
        assert_eq!(stop.len(), 1);
        assert_eq!(stop.chats.len(), 1);
        assert!(sent.try_recv().is_err(), "stop waits until close commits");

        let recv_task = glib::spawn_future_local(async move {
            let received = sent.recv().await.unwrap();
            assert!(matches!(received, Input::End));
            drop(sent);
        });
        for chat in stop.chats {
            chat.stop_for_window_close().await;
        }
        recv_task.await.unwrap();
        assert!(!chat.runs());

        controller.window.destroy();
    }
}
