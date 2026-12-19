// SPDX-License-Identifier: GPL-3.0-or-later
//! Background polling: terminal cwd, agent processes, launcher badge.

use super::*;

pub(super) const EDITOR_SESSION_REFRESH_INTERVAL: Duration = Duration::from_millis(250);

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

/// Release reclaimable glibc arena pages after transient GTK allocation bursts.
/// Long-lived allocations can otherwise keep RSS above the live allocation size.
/// Run off the GTK main thread so arena traversal does not stall UI input.
#[cfg(target_env = "gnu")]
pub(super) fn install_heap_trim() {
    let in_flight = Rc::new(Cell::new(false));
    glib::timeout_add_seconds_local(60, move || {
        if in_flight.replace(true) {
            return glib::ControlFlow::Continue;
        }
        let in_flight = in_flight.clone();
        glib::spawn_future_local(async move {
            let _ = gtk::gio::spawn_blocking(|| {
                unsafe { libc::malloc_trim(0) };
            })
            .await;
            in_flight.set(false);
        });
        glib::ControlFlow::Continue
    });
}

/// macOS malloc also retains freed arena pages after large terminal snapshot
/// bursts. Ask every zone to release all currently reclaimable pages on the
/// same bounded cadence as the glibc path.
#[cfg(target_os = "macos")]
pub(super) fn install_heap_trim() {
    glib::timeout_add_seconds_local(60, || {
        unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
        glib::ControlFlow::Continue
    });
}

#[cfg(not(any(target_env = "gnu", target_os = "macos")))]
pub(super) fn install_heap_trim() {}

fn install_poll(
    window: &adw::ApplicationWindow,
    interval: Duration,
    mut poll: impl AsyncFnMut() + 'static,
) {
    // A slow filesystem/process query must not accumulate another task every tick.
    let task = glib::spawn_future_local(async move {
        loop {
            glib::timeout_future(interval).await;
            poll().await;
        }
    });
    let task = RefCell::new(Some(task));
    window.connect_unrealize(move |_| {
        if let Some(task) = task.borrow_mut().take() {
            task.abort();
        }
    });
}

impl WindowController {
    pub(super) async fn update_terminal_cwd(
        &self,
        pane: PaneId,
        surface: SurfaceId,
        cwd: std::path::PathBuf,
    ) -> Option<WorkspaceId> {
        let ws_id = self.store.update_surface_cwd(pane, surface, cwd).await?;
        if let Some(title) = self.store.surface_title(pane, surface).await {
            self.pane_registry
                .borrow()
                .set_surface_title(surface, &title);
        }
        Some(ws_id)
    }
    pub(super) fn flush_terminal_cwds_blocking(&self) {
        let cwd_entries = self.pane_registry.borrow().terminal_cwds();
        for (pane, surface, cwd) in cwd_entries {
            let _ = self.store.update_surface_cwd_blocking(pane, surface, cwd);
        }
    }

    pub(super) fn flush_terminal_scrollback_blocking(&self) {
        if !self.options.borrow().restore_terminal_scrollback {
            return;
        }
        let registry = self.pane_registry.borrow();
        for (surface, terminal) in &registry.terminals {
            if let Some(snapshot) = terminal.scrollback_snapshot() {
                let _ = self.store.update_surface_scrollback_blocking(
                    terminal.id(),
                    *surface,
                    snapshot,
                );
            }
        }
    }

    pub(super) fn flush_editor_sessions_blocking(&self) {
        let snapshots = self.pane_registry.borrow().editor_session_snapshots();
        for (pane, surface, session) in snapshots {
            let _ = self
                .store
                .update_editor_session_blocking(pane, surface, session);
        }
    }

    pub(super) fn install_editor_session_persistence(&self) {
        let controller = self.clone();
        install_poll(
            &self.window,
            EDITOR_SESSION_REFRESH_INTERVAL,
            async move || {
                controller.persist_editor_sessions().await;
            },
        );
    }

    pub(super) async fn persist_editor_sessions(&self) {
        let snapshots = self.pane_registry.borrow().editor_session_snapshots();
        let mut changed_workspaces = std::collections::HashSet::new();
        for (pane, surface, session) in snapshots {
            if let Some(workspace) = self
                .store
                .update_editor_session(pane, surface, session)
                .await
            {
                changed_workspaces.insert(workspace);
                if let Some(title) = self.store.surface_title(pane, surface).await {
                    self.pane_registry
                        .borrow()
                        .set_surface_title(surface, &title);
                }
            }
        }
        if changed_workspaces.is_empty() {
            return;
        }
        self.refresh_window_title().await;
        for workspace in changed_workspaces {
            self.sync_workspace_label(workspace).await;
        }
    }

    /// Capture terminal history periodically so a crash or power loss loses at
    /// most one short interval. StateStore de-duplicates identical snapshots
    /// and debounces disk writes.
    pub(super) fn install_scrollback_persistence(&self) {
        let controller = self.clone();
        install_poll(&self.window, Duration::from_secs(15), async move || {
            if controller.options.borrow().restore_terminal_scrollback {
                // Hold identifiers only; closed tabs must not survive a pending capture.
                let surfaces: Vec<_> = controller
                    .pane_registry
                    .borrow()
                    .terminals
                    .keys()
                    .copied()
                    .collect();
                for surface in surfaces {
                    let raw = controller
                        .pane_registry
                        .borrow()
                        .terminals
                        .get(&surface)
                        .and_then(|terminal| {
                            terminal
                                .take_dirty_scrollback_html()
                                .map(|html| (terminal.id(), html))
                        });
                    if let Some((pane, (html, trimmed_prompt))) = raw {
                        let parsed = gtk::gio::spawn_blocking(move || {
                            crate::ui::terminal_scrollback::snapshot_from_vte_html(
                                &html,
                                trimmed_prompt,
                            )
                        })
                        .await;
                        let snapshot = match parsed {
                            Ok(Ok(snapshot)) => Some(snapshot),
                            Ok(Err(error)) => {
                                tracing::warn!(%error, "failed to parse VTE styled scrollback; falling back");
                                controller
                                    .pane_registry
                                    .borrow()
                                    .terminals
                                    .get(&surface)
                                    .and_then(|terminal| terminal.scrollback_snapshot())
                            }
                            Err(_) => None,
                        };
                        if let Some(snapshot) = snapshot {
                            let _ = controller
                                .store
                                .update_surface_scrollback(pane, surface, snapshot)
                                .await;
                            glib::timeout_future(Duration::from_millis(1)).await;
                        }
                    }
                }
            }
        });
    }
    /// Relying only on VTE OSC 7 (`current-directory-uri::notify`) misses shells
    /// without OSC 7 integration, such as Ubuntu's default bash spawned by
    /// flowmux; after `cd`, no notify ever arrives and the tab name stays stale.
    /// Poll once per second to reuse TerminalPane::current_dir()'s
    /// `/proc/<pid>/cwd` fallback. The OSC 7 event path remains immediate, and
    /// polling is a safety net for OSC-7-naive shells.
    pub(super) fn install_cwd_polling_fallback(&self) {
        let controller = self.clone();
        install_poll(&self.window, Duration::from_secs(1), async move || {
            controller.poll_terminal_cwds().await;
        });
    }
    /// Agent Bar presence is driven primarily by process truth. Keep the 2s
    /// cadence even when another tab has hooks so starts and exits do not lag.
    pub(super) fn install_agent_process_polling(&self) {
        let controller = self.clone();
        install_poll(&self.window, Duration::from_secs(2), async move || {
            controller.poll_agent_processes().await;
        });
        // Native history can be saved after the final lifecycle event.
        let controller = self.clone();
        install_poll(&self.window, Duration::from_secs(30), async move || {
            controller.refresh_session_flow(false).await;
        });
    }
    pub(super) fn install_agent_view_polling(&self) {
        let controller = self.clone();
        install_poll(&self.window, Duration::from_secs(1), async move || {
            controller.refresh_agent_connections().await;
            controller.publish_agent_views().await;
        });
        let reports = self.bridge.agent_view_reports.clone();
        self.window.connect_unrealize(move |_| {
            reports.send_replace(Vec::new());
        });
    }

    pub(super) async fn poll_agent_processes(&self) {
        let pids = self.pane_registry.borrow().terminal_agent_pids();
        if pids.is_empty() {
            return;
        }
        let generation = self.agent_poll_generation.get().wrapping_add(1);
        self.agent_poll_generation.set(generation);
        let surfaces = pids.iter().map(|(surface, _)| *surface).collect::<Vec<_>>();
        let observed = self
            .store
            .agent_process_reconciliation_snapshot(&surfaces)
            .await;
        let started = Instant::now();
        let detected = match gtk::gio::spawn_blocking(move || {
            pids.into_iter()
                .map(|(surface, pid)| (surface, flowmux_procmon::agent_process_tree(pid)))
                .collect::<Vec<_>>()
        })
        .await
        {
            Ok(detected) => detected,
            Err(_) => {
                tracing::warn!(generation, "agent process poll worker panicked");
                return;
            }
        };
        if self.agent_poll_generation.get() != generation {
            tracing::debug!(generation, "discarding stale agent process poll");
            return;
        }
        tracing::debug!(
            generation,
            surfaces = detected.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "agent process poll completed"
        );
        let screen_fallback = detected
            .iter()
            .filter_map(|(surface, tree)| tree.screen_fallback.then_some(*surface))
            .collect::<Vec<_>>();
        let detected = detected
            .into_iter()
            .map(|(surface, tree)| (surface, tree.agents))
            .collect::<Vec<_>>();
        let changed = self
            .store
            .reconcile_process_agent_candidates_if_unchanged(&detected, &observed, &screen_fallback)
            .await;
        for (workspace, _) in changed {
            self.sync_workspace_agent_status(workspace).await;
        }
        // A ready terminal stops repainting; revisit pending native boundaries.
        for surface in self.store.pending_provider_surfaces().await {
            self.refresh_agent_screen_status(surface, None).await;
        }
        self.refresh_pending_claude_sessions().await;
    }
    pub(super) async fn poll_terminal_cwds(&self) {
        let inputs = self.pane_registry.borrow().terminal_cwd_poll_inputs();
        if inputs.is_empty() {
            return;
        }
        let generation = self.cwd_poll_generation.get().wrapping_add(1);
        self.cwd_poll_generation.set(generation);
        let started = Instant::now();
        let results = match gtk::gio::spawn_blocking(move || {
            inputs
                .into_iter()
                .map(|(pane, surface, announced, pid)| {
                    let cwd = announced
                        .or_else(|| pid.and_then(|pid| flowmux_procmon::process_cwd(pid as u32)));
                    (pane, surface, cwd)
                })
                .collect::<Vec<_>>()
        })
        .await
        {
            Ok(results) => results,
            Err(_) => {
                tracing::warn!(generation, "terminal cwd poll worker panicked");
                return;
            }
        };
        if self.cwd_poll_generation.get() != generation {
            tracing::debug!(generation, "discarding stale terminal cwd poll");
            return;
        }
        let cwd_entries = self
            .pane_registry
            .borrow()
            .apply_terminal_cwd_poll_results(results);
        tracing::debug!(
            generation,
            changed = cwd_entries.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "terminal cwd poll completed"
        );
        let mut changed_workspaces: std::collections::HashSet<WorkspaceId> =
            std::collections::HashSet::new();
        for (pane, surface, cwd) in cwd_entries {
            // terminal_cwds() already diffs against each pane's last polled cwd,
            // so this list holds only panes whose cwd actually changed — idle
            // terminals never reach the daemon state mutex below.
            // When the folder name changes, update the store and tab label immediately.
            if let Some(ws_id) = self.store.update_surface_cwd(pane, surface, cwd).await {
                if let Some(title) = self.store.surface_title(pane, surface).await {
                    self.pane_registry
                        .borrow()
                        .set_surface_title(surface, &title);
                }
                changed_workspaces.insert(ws_id);
            }
        }
        if !changed_workspaces.is_empty() {
            self.refresh_window_title().await;
            // For shells without OSC 7, this polling is the only cwd-change
            // signal. Side-panel workspace names/subtitles are updated only via
            // sync_workspace_label, so polling must use the same path to follow cd.
            for ws_id in changed_workspaces {
                self.sync_workspace_label(ws_id).await;
            }
            // OSC-7-less shells reach the file browser only through polling, so
            // mirror the OSC 7 path (TerminalCwdChanged) and re-root the panel on
            // the focused pane's new cwd.
            self.refresh_file_browser_from_focus().await;
        }
    }
    /// Republish the unread-notification count to the dock via the
    /// Unity LauncherEntry signal. `org.gtk.Notifications.RemoveNotification`
    /// clears the GNOME message-tray dot, but Ubuntu Dock's *number
    /// circle* on the launcher icon is driven exclusively by this
    /// Unity-vintage signal — without re-emitting after each
    /// mark-read sweep, the circle stays pinned at the last published
    /// value. An in-flight publish task acts as the single publisher;
    /// further refreshes set `badge_dirty`, and the task re-reads
    /// `unread_count()` after each `await` so bursty pushes/sweeps
    /// always converge to the freshest value.
    pub(super) fn refresh_launcher_badge(&self) {
        let unread = self
            .notifications
            .entries()
            .into_iter()
            .filter(|entry| !entry.read)
            .collect::<Vec<_>>();
        let workspaces = unread
            .iter()
            .filter_map(|entry| entry.workspace)
            .collect::<HashSet<_>>();
        let panes = unread
            .iter()
            .filter_map(|entry| entry.pane)
            .collect::<HashSet<_>>();
        self.sidebar.refresh_notification_popover();
        self.sidebar.set_notification_workspaces(&workspaces);
        self.pane_registry.borrow().set_notification_panes(&panes);
        self.notifications.refresh_launcher_badge();
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[gtk::test]
    async fn slow_poll_does_not_overlap_and_destroy_releases_pending_work() {
        adw::init().unwrap();
        let window = adw::ApplicationWindow::builder().build();
        window.present();
        let starts = Rc::new(Cell::new(0));
        let count = starts.clone();
        let lifetime = Rc::new(());
        let weak = Rc::downgrade(&lifetime);
        let (resume, pending) = async_channel::bounded::<()>(1);
        install_poll(&window, Duration::from_millis(10), async move || {
            let _keep_alive = &lifetime;
            count.set(count.get() + 1);
            let _ = pending.recv().await;
        });
        glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(starts.get(), 1, "a stalled poll must not accumulate tasks");
        window.set_visible(false);
        assert!(
            weak.upgrade().is_some(),
            "hiding a window must keep polling"
        );
        resume.send(()).await.unwrap();
        glib::future_with_timeout(Duration::from_secs(2), async {
            while starts.get() < 2 {
                glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        window.destroy();
        glib::timeout_future(Duration::from_millis(100)).await;
        assert_eq!(starts.get(), 2, "destroyed windows must stop polling");
        assert!(
            weak.upgrade().is_none(),
            "pending poll retained its captures"
        );
    }
}
