// SPDX-License-Identifier: GPL-3.0-or-later
//! File browser and window chrome command dispatch on the GTK main thread.

use super::*;

/// Read the Session field of a visible Codex /status card. Conversation text
/// or a UUID elsewhere in the terminal is not a session binding.
fn displayed_codex_session(screen: &str) -> Option<uuid::Uuid> {
    let mut saw_model = false;
    let mut in_status_fields = false;
    let mut displayed = None;
    for line in screen.lines() {
        let line = line.trim().trim_matches('│').trim();
        let Some((field, value)) = line.split_once(':') else {
            saw_model = false;
            in_status_fields = false;
            continue;
        };
        match field {
            "Model" => {
                saw_model = true;
                in_status_fields = false;
            }
            "Directory" => in_status_fields = saw_model,
            // A short pane may show only the last fields of the card.
            "Collaboration mode" => in_status_fields = true,
            "Session" if in_status_fields => {
                let id = uuid::Uuid::parse_str(value.trim()).ok()?;
                if displayed.replace(id).is_some_and(|previous| previous != id) {
                    return None;
                }
            }
            _ => {}
        }
    }
    displayed
}

fn options_dialog_for(window: &adw::ApplicationWindow) -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|dialog| {
            dialog.widget_name() == "flowmux-options-dialog"
                && dialog.transient_for().as_ref() == Some(window.upcast_ref())
        })
}

impl WindowController {
    pub(super) async fn dispatch_window_chrome_command(&self, cmd: GtkCommand) {
        match cmd {
            GtkCommand::CloseWindow => self.close_window().await,
            GtkCommand::ShowOptionsDialog => {
                if let Some(dialog) = options_dialog_for(&self.window) {
                    dialog.close();
                    return;
                }
                let current = self.options.borrow().clone();
                let previous_dialog = RefCell::new(current.clone());
                let save_error_shown = Cell::new(false);
                let options_cell = self.options.clone();
                let window = self.window.clone();
                let controller = self.clone();
                let theme = self.current_theme();
                let default_font_family = theme.font_family();
                let default_font_size = theme.font_size();
                let update_banner = self.workspace_presenter.sidebar.update_banner();
                let update_check_banner = update_banner.clone();
                let install_origin = update_banner.install_origin();
                let update_state = update_banner.state();
                // The agents a chat can start with, for the experimental auto-allow option.
                let chat_agents = {
                    let availability = self.chat_availability.clone();
                    let runtime = self.tokio_handle.clone();
                    async move {
                        let mut names = Vec::new();
                        if let Some(runtime) = &runtime {
                            for provider in crate::ui::chat_runtime::Provider::ALL {
                                if availability.supports(runtime, provider).await {
                                    names.push(provider.name().to_owned());
                                }
                            }
                        }
                        names
                    }
                };
                crate::ui::options_dialog::present(
                    &self.window,
                    current,
                    default_font_family,
                    default_font_size,
                    move |opts| {
                        let saved = match flowmux_config::options::save_changes(
                            &previous_dialog.borrow(),
                            &opts,
                        ) {
                            Ok(saved) => saved,
                            Err(e) => {
                                tracing::warn!(error = %e, "options save failed");
                                if !save_error_shown.replace(true) {
                                    let detail = flowmux_config::options::load_error()
                                        .unwrap_or_else(|| e.to_string());
                                    gtk::AlertDialog::builder()
                                        .message("Settings were not saved")
                                        .detail(detail)
                                        .modal(true)
                                        .build()
                                        .show(options_dialog_for(&window).as_ref());
                                }
                                return;
                            }
                        };
                        *previous_dialog.borrow_mut() = opts;
                        let opts = saved;
                        *options_cell.borrow_mut() = opts.clone();
                        controller
                            .bridge
                            .agent_idle_timeout
                            .send_replace(opts.agent_idle_timeout_minutes);
                        controller.sidebar.set_agent_bar_mode(opts.agent_bar_mode);
                        controller.sidebar.set_agent_sort_mode(opts.agent_sort_mode);
                        controller
                            .sidebar
                            .usage
                            .set_bar_enabled(opts.usage_bar_enabled);
                        controller
                            .sidebar
                            .usage
                            .set_pins(opts.usage_bar_pins.clone());
                        // Re-resolves the theme (preset + overrides), repaints
                        // every terminal, reapplies the effective font, and
                        // reloads the CSS provider.
                        controller.apply_runtime_theme(&opts);
                        let registry = controller.pane_registry.borrow();
                        for terminal in registry.terminals.values() {
                            terminal
                                .set_cursor_blink(opts.cursor_blink, opts.cursor_blink_interval_ms);
                        }
                        for browser in registry.browsers.values() {
                            browser.set_zoom_level(opts.zoom_factor());
                        }
                        let chats: Vec<_> = registry.chats.values().cloned().collect();
                        drop(registry);
                        for chat in chats {
                            chat.options_changed();
                        }
                        // Re-install keybindings so the user does not have to
                        // restart for shortcut edits to take effect.
                        // set_accels_for_action overwrites the same keys so a
                        // second pass on the live ApplicationWindow's app is safe.
                        if let Some(app) = window
                            .application()
                            .and_then(|a| a.downcast::<adw::Application>().ok())
                        {
                            crate::keybindings::install_accels(&app, &opts);
                            controller
                                .pane_registry
                                .borrow()
                                .refresh_pane_tool_tooltips();
                        } else {
                            tracing::warn!(
                            "options applied without keybinding re-install — window had no Application; restart to pick up shortcut changes"
                        );
                        }
                        tracing::info!(
                            zoom_percent = opts.zoom_percent,
                            engine = ?opts.default_browser_engine,
                            focus_border_color = %opts.focus_border_color,
                            focus_border_opacity = opts.focus_border_opacity,
                            agent_bar_mode = opts.agent_bar_mode,
                            keybindings_overrides = opts.keybindings.len(),
                            "options applied"
                        );
                        let controller = controller.clone();
                        glib::MainContext::default().spawn_local(async move {
                            controller.refresh_agent_displays().await;
                        });
                    },
                    install_origin,
                    update_state,
                    move |on_complete| update_check_banner.check_now(on_complete),
                    move |version| update_banner.start_install(version),
                    chat_agents,
                );
            }
            GtkCommand::ShowCommandPalette => {
                self.show_command_palette().await;
            }
            GtkCommand::ShowTerminalOutputSearch => {
                self.show_terminal_output_search();
            }
            GtkCommand::ToggleWorkspaceOverview => {
                self.toggle_workspace_overview();
            }
            GtkCommand::ToggleAgentOffice => {
                self.toggle_agent_office().await;
            }

            GtkCommand::FileBrowserFocusOut { dir } => {
                self.focus_out_of_file_browser(dir);
            }
            GtkCommand::FileBrowserCloseAndRestoreFocus => {
                self.close_file_browser_and_restore_focus();
            }
            GtkCommand::OpenFileInEditor {
                path,
                source_pane,
                line,
            } => {
                self.open_file_in_editor_at(path, source_pane, line).await;
            }
            GtkCommand::ToggleWorktreePanel { pane } => {
                if self.worktrees.panel.widget().is_visible() {
                    self.close_worktree_panel_and_restore_focus();
                } else if let Some(pane) = pane.or_else(|| self.focused_pane.get()) {
                    self.show_worktrees_for_pane(pane).await;
                }
            }
            GtkCommand::RefreshWorktrees => {
                self.refresh_worktrees(true).await;
            }
            GtkCommand::WorktreesLoaded { generation, result } => {
                self.apply_worktrees_loaded(generation, result).await;
            }
            GtkCommand::ShowWorktreeInfo { path } => {
                self.show_worktree_info(path);
            }
            GtkCommand::RemoveWorktree { path } => {
                self.request_worktree_removal(path).await;
            }
            GtkCommand::WorktreeRemovalFinished {
                path,
                force,
                result,
            } => {
                self.finish_worktree_removal(path, force, result).await;
            }
            GtkCommand::WorktreePanelFocusOut { dir } => {
                self.focus_out_of_worktree_panel(dir);
            }
            GtkCommand::WorktreePanelCloseAndRestoreFocus => {
                self.close_worktree_panel_and_restore_focus();
            }
            GtkCommand::ToggleFileBrowser { pane } => {
                // `None` comes from the side-panel footer button / Ctrl+Alt+F,
                // which have no pane context — target the focused pane.
                // Already visible → close; otherwise open for that pane.
                if self.file_browser.panel.widget().is_visible() {
                    self.close_file_browser_and_restore_focus();
                } else if let Some(pane) = pane.or_else(|| self.focused_pane.get()) {
                    self.show_file_browser_for_pane(pane).await;
                }
            }
            GtkCommand::OpenImageViewer { pane, path } => {
                if self.pane_registry.borrow().is_ssh_pane(pane) {
                    return;
                }
                tracing::info!(%pane, path = %path.display(), "opening terminal image path");
                crate::ui::image_viewer::open_image_viewer(&self.window, path);
            }
            GtkCommand::OpenMarkdownViewer { pane, path } => {
                if self.pane_registry.borrow().is_ssh_pane(pane) {
                    return;
                }
                tracing::info!(%pane, path = %path.display(), "opening terminal markdown path");
                if let Err(err) = crate::ui::file_browser::launch_markdown_viewer(&path) {
                    tracing::warn!(error = %err, path = %path.display(), "failed to open Markdown viewer from terminal path");
                }
            }
            GtkCommand::ShowSurfaceFolder { pane, surface } => {
                let cwd = self
                    .pane_registry
                    .borrow()
                    .terminals
                    .get(&surface)
                    .and_then(|t| t.current_dir())
                    .or_else(|| {
                        self.pane_registry
                            .borrow()
                            .editors
                            .get(&surface)
                            .map(|editor| editor.workspace_root().to_path_buf())
                    });
                let workspace_for_pane = self.pane_registry.borrow().workspace_of_pane(pane);
                let stored = match workspace_for_pane {
                    Some(workspace) => self
                        .store
                        .get_workspace(workspace)
                        .await
                        .and_then(|ws| stored_terminal_cwd_from_workspace(&ws, pane, surface)),
                    None => None,
                };
                match cwd.or(stored) {
                    Some(p) => crate::ui::show_in_folder::open_directory(&p),
                    None => {
                        tracing::info!(%pane, %surface, "show-in-folder: surface has no resolvable cwd");
                    }
                }
            }
            GtkCommand::CopySurfaceText { pane, surface } => {
                let text = self.copyable_surface_text(pane, surface).await;
                match text {
                    Some(text) => {
                        self.window.clipboard().set_text(&text.value);
                        self.clipboard_toast
                            .show_with_message(&format!("Copied {}: {}", text.kind, text.value));
                    }
                    None => {
                        tracing::info!(%pane, %surface, "copy-surface-text: no path/url");
                        self.clipboard_toast.show_with_message("Nothing to copy");
                    }
                }
            }
            GtkCommand::CopySurfaceSessionId { pane, surface } => {
                self.copy_surface_session_id(pane, surface).await;
            }
            GtkCommand::CopyFocusedPaneText { workspace } => {
                let ws = self.store.get_workspace(workspace).await;
                let Some(ws) = ws else {
                    tracing::info!(%workspace, "copy-focused-pane-text: workspace not found");
                    return;
                };
                let focused = self.focused_pane.get().filter(|p| {
                    self.pane_registry.borrow().workspace_of_pane(*p) == Some(workspace)
                });
                let candidate_panes: Vec<PaneId> = focused
                    .into_iter()
                    .chain(
                        ws.surfaces
                            .first()
                            .and_then(|s| s.root_pane.first_leaf_id()),
                    )
                    .collect();
                let mut resolved = None;
                for pane in candidate_panes {
                    let surface = self.pane_registry.borrow().active_surface(pane);
                    let Some(surface) = surface else {
                        continue;
                    };
                    if let Some(text) = self.copyable_surface_text(pane, surface).await {
                        resolved = Some(text);
                        break;
                    }
                }
                let text = resolved.unwrap_or_else(|| CopyableText {
                    value: ws.location.display(),
                    kind: "location",
                    live_terminal_cwd: None,
                });
                self.window.clipboard().set_text(&text.value);
                self.clipboard_toast
                    .show_with_message(&format!("Copied {}: {}", text.kind, text.value));
            }
            GtkCommand::ShowFocusedPaneFolder { workspace } => {
                // Resolution order:
                //   1. Globally focused pane, if it belongs to this workspace —
                //      its active terminal's cwd.
                //   2. Workspace's first leaf pane — its active terminal's cwd.
                //   3. Workspace's stored `root_dir` — guarantees we open
                //      *something* for a workspace whose panes are all browsers
                //      or whose terminals haven't reported a cwd yet.
                let ws = self.store.get_workspace(workspace).await;
                let Some(ws) = ws else {
                    tracing::info!(%workspace, "show-in-folder: workspace not found");
                    return;
                };
                let focused = self.focused_pane.get().filter(|p| {
                    self.pane_registry.borrow().workspace_of_pane(*p) == Some(workspace)
                });
                let candidate_panes: Vec<PaneId> = focused
                    .into_iter()
                    .chain(
                        ws.surfaces
                            .first()
                            .and_then(|s| s.root_pane.first_leaf_id()),
                    )
                    .collect();
                let path = {
                    let r = self.pane_registry.borrow();
                    candidate_panes.iter().find_map(|pane| {
                        let surface = r
                            .active_surface(*pane)
                            .or_else(|| active_surface_from_workspace(&ws, *pane))?;
                        r.active_terminal(*pane)
                            .and_then(|t| t.current_dir())
                            .or_else(|| stored_terminal_cwd_from_workspace(&ws, *pane, surface))
                    })
                }
                .or_else(|| ws.local_root().map(PathBuf::from));
                if let Some(path) = path {
                    crate::ui::show_in_folder::open_directory(&path);
                }
            }
            other => unreachable!("non-chrome command routed to window dispatcher: {other:?}"),
        }
    }

    async fn copy_surface_session_id(&self, pane: PaneId, surface: SurfaceId) {
        let chat = self.pane_registry.borrow().chats.get(&surface).cloned();
        let id = if let Some(chat) = chat {
            chat.native_session_id()
        } else {
            let Some(agent) = self
                .store
                .located_agent_presence(surface)
                .await
                .filter(|a| a.pane == pane)
            else {
                self.clipboard_toast.show_with_message("No agent");
                return;
            };
            let id = agent.presence.session_id.filter(|id| !id.trim().is_empty());
            if id.is_none() && agent.presence.name.eq_ignore_ascii_case("codex") {
                self.offer_codex_status_id(pane, surface);
                return;
            }
            id
        };
        if let Some(id) = id.filter(|id| !id.trim().is_empty()) {
            self.window.clipboard().set_text(&id);
            self.clipboard_toast
                .show_with_message(&format!("Copied session ID: {id}"));
        } else {
            self.clipboard_toast
                .show_with_message("Session ID unavailable");
        }
    }

    fn offer_codex_status_id(&self, pane: PaneId, surface: SurfaceId) {
        let terminal = self.pane_registry.borrow().terminals.get(&surface).cloned();
        let terminal = terminal.filter(|t| t.id() == pane && t.widget.is_mapped());
        let id = terminal
            .as_ref()
            .and_then(|t| displayed_codex_session(&t.screen_text()?));
        let (Some(terminal), Some(id)) = (terminal, id) else {
            self.clipboard_toast.show_with_message_for(
                "Run /status in this Codex tab, then copy the session ID again.",
                Duration::from_secs(5),
            );
            return;
        };
        // A visible /status can predate a fork, so let the user copy that specific ID.
        let dialog = adw::AlertDialog::new(
            Some("Copy session ID from /status?"),
            Some(&format!("{id}\n\nThis ID is visible in this tab. If you switched conversations, run /status again to see the current ID.")),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("copy", "Copy displayed ID");
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("copy"));
        let clipboard = terminal.widget.clipboard();
        let toast = self.clipboard_toast.clone();
        dialog.connect_response(Some("copy"), move |_, _| {
            clipboard.set_text(&id.to_string());
            toast.show_with_message(&format!("Copied session ID from /status: {id}"));
        });
        dialog.present(Some(&terminal.widget));
    }

    fn close_worktree_panel_and_restore_focus(&self) {
        self.worktrees
            .generation
            .set(self.worktrees.generation.get().wrapping_add(1));
        self.worktrees.loading.set(false);
        self.worktrees.active.set(false);
        self.worktrees.panel.hide();
        if let Some(pane) = self
            .worktrees
            .source_pane
            .get()
            .or_else(|| self.focused_pane.get())
        {
            self.focused_pane.set(Some(pane));
            self.focus_pane(pane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::displayed_codex_session;

    #[test]
    fn displayed_codex_id_requires_unambiguous_status_fields() {
        let id = uuid::Uuid::new_v4();
        let card = format!("│ >_ OpenAI Codex (v0.173.0) │\n\n│ Model: GPT │\n│ Directory: /work │\n│ Session: {id} │");
        assert_eq!(displayed_codex_session(&card), Some(id));
        assert_eq!(displayed_codex_session(&format!("Session: {id}")), None);
        assert_eq!(
            displayed_codex_session(&card.replace("Directory:", "Prompt:")),
            None
        );
        assert_eq!(
            displayed_codex_session(&card.replace(&id.to_string(), "unknown")),
            None
        );
        let clipped = format!("Collaboration mode: Default\nSession: {id}");
        assert_eq!(displayed_codex_session(&clipped), Some(id));
        assert_eq!(
            displayed_codex_session(&format!("{card}\n{clipped}")),
            Some(id)
        );
        let other = clipped.replace(&id.to_string(), &uuid::Uuid::new_v4().to_string());
        assert_eq!(displayed_codex_session(&format!("{card}\n{other}")), None);
    }
}
