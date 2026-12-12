// SPDX-License-Identifier: GPL-3.0-or-later
//! flowmux GUI entrypoint.
//!
//! Boots libadwaita, brings up the IPC server and the state store on a
//! tokio runtime, and wires GTK-affecting verbs to the GTK main loop
//! through an [`async_channel`] bridge.
#![allow(clippy::too_many_arguments, clippy::type_complexity)]
// macOS GTK tests and their helpers run in the separate main-thread harness.
#![cfg_attr(all(test, target_os = "macos"), allow(dead_code, unused_imports))]

mod activity;
mod agent_host;
mod bridge;
mod browser_automation;
mod builtin_icons;
#[cfg(target_os = "linux")]
mod gtk_icon_preload;
mod ipc_handler;
mod keybindings;
mod notifications;
mod platform;
#[cfg(target_os = "linux")]
mod process_scope;
mod termination;
mod theme;
mod ui;
mod update;
mod usage;

use adw::prelude::*;
use bridge::Bridge;
use flowmux_config::paths;
use flowmux_daemon::{DaemonHandler, StateStore};
use ipc_handler::GuiHandler;
use std::cell::RefCell;
#[cfg(not(target_os = "macos"))]
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use tracing::info;
use ui::{spawn_dispatch_loop, WindowController};

const APP_ID: &str = "com.flowmux.App";

/// Compile-time guard: the GApplication `application_id`, the FDO
/// `desktop-entry` hint, and the LauncherEntry `app_uri` must all key
/// off the same `.desktop` basename so the dock can correlate the
/// notification with our launcher icon. If they drift, GNOME Shell
/// closes the toast on a different app id than the badge tracker
/// watches and the dock dot survives every "mark read" sweep.
const _: () = {
    let lhs = APP_ID.as_bytes();
    let rhs = flowmux_notify::DESKTOP_FILE_BASENAME.as_bytes();
    assert!(
        lhs.len() == rhs.len(),
        "APP_ID and flowmux_notify::DESKTOP_FILE_BASENAME must match the installed .desktop basename"
    );
    let mut i = 0;
    while i < lhs.len() {
        assert!(
            lhs[i] == rhs[i],
            "APP_ID and flowmux_notify::DESKTOP_FILE_BASENAME must match the installed .desktop basename"
        );
        i += 1;
    }
};

#[cfg(target_os = "macos")]
mod macos_webdriver;

#[cfg(target_os = "macos")]
mod macos_input;

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    if let Some(address) = std::env::var_os("FLOWMUX_WEBDRIVER_SERVER") {
        return macos_webdriver::run(&address.to_string_lossy());
    }
    // ponytail: two glibc arenas cap long-lived per-thread fragmentation;
    // raise the limit only if allocator contention shows up in profiles.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    flowmux_config::diagnostics::install_panic_hook();
    let default_filter = if cfg!(debug_assertions) {
        "info,flowmux=debug"
    } else {
        "error"
    };
    let log_guard = flowmux_config::diagnostics::init_logging("flowmux.log", default_filter)?;
    if std::env::var("FLOWMUX_DEBUG_PANIC").as_deref() == Ok("1") {
        panic!("FLOWMUX_DEBUG_PANIC requested");
    }

    update::install::recover_interrupted_release_install()?;

    if delegate_to_cli_if_needed()? {
        return Ok(());
    }
    if let Err(error) = update::skills::refresh_installed() {
        tracing::error!(%error, "automatic skill update failed; check Options → Skills");
    }
    let webkit_automation = browser_automation::requested()?;
    let first_screen = is_first_screen(&std::env::args_os().skip(1).collect::<Vec<_>>());

    #[cfg(target_os = "linux")]
    install_gtk_wayland_surface_workaround();
    install_platform_renderer();

    let previous_crash = match flowmux_config::diagnostics::take_unreported_crash() {
        Ok(path) => path,
        Err(error) => {
            tracing::warn!(%error, "could not inspect previous crash reports");
            None
        }
    };

    // Keep WebKitGTK's DMA-BUF renderer enabled when GTK GL works. Its SHM
    // fallback makes Monaco cursor repaints several times slower on scaled
    // displays. When GTK cannot initialize GL, `install_webkit_dmabuf_workaround`
    // below falls back to `WEBKIT_DISABLE_DMABUF_RENDERER=1` so WebKitGTK does
    // not abort while probing GBM EGL. Explicit overrides always win.

    // CJK preedit — the "composing" text shown while a Hangul / Kana /
    // Pinyin syllable is still being assembled — is drawn by VTE's own
    // internal GTK IMContext. It only appears when GTK4 has loaded an
    // immodule that delivers `preedit-changed` events inline; in
    // practice that is the `ibus` immodule, which talks to ibus-daemon
    // directly. Several common setups never load it and so render
    // *nothing* until a syllable commits — exactly the "composing state
    // is invisible until the syllable is finished" symptom:
    //   * WSL2 + WSLg ships a Weston compositor that does not bridge the
    //     Wayland text-input protocol to a session IME, so the wayland
    //     immodule never receives the preedit channel.
    //   * The Flatpak sandbox has no route to the host IBus unless it is
    //     granted (see `--talk-name=org.freedesktop.portal.IBus` in
    //     `packaging/flatpak/com.flowmux.App.yml`); GTK4 otherwise falls
    //     back to the `simple` immodule.
    //   * Ubuntu 22.04's mutter 42 + IBus 1.5.26 bridges commits but not
    //     inline preedit over text-input-v3 on Wayland, and on X11 GTK4
    //     may pick the `simple` / `xim` immodule.
    //
    // Forcing `GTK_IM_MODULE=ibus` makes GTK4 load the ibus immodule,
    // which connects to ibus-daemon over its own socket / the IBus
    // portal and reports preedit inline on every one of those setups.
    // The override is gated so setups with another real IME such as
    // fcitx keep working, while known non-preedit modules (`wayland`,
    // `simple`, `xim`) are corrected when ibus is reachable. Inside
    // Flatpak we trust the manifest's portal grant; otherwise we require
    // a live IBus socket. Without one, force GTK's built-in `simple`
    // input method so it cannot auto-select a stale IBus address.
    let ibus_reachable = flowmux_config::paths::is_flatpak_sandbox()
        || ibus_daemon_available(std::env::var("IBUS_ADDRESS").ok().as_deref());
    let gtk_im_module = std::env::var("GTK_IM_MODULE").ok();
    if should_force_simple_im_module(
        gtk_im_module.as_deref(),
        ibus_reachable,
        cfg!(target_os = "macos"),
    ) {
        std::env::set_var("GTK_IM_MODULE", "simple");
    } else if should_force_ibus_im_module(gtk_im_module.as_deref(), ibus_reachable) {
        std::env::set_var("GTK_IM_MODULE", "ibus");
    }
    if gtk_im_module_is_ibus(std::env::var("GTK_IM_MODULE").ok().as_deref()) {
        if std::env::var_os("XMODIFIERS").is_none() {
            std::env::set_var("XMODIFIERS", "@im=ibus");
        }
        // The ibus immodule processes key events asynchronously by
        // default: a keypress is forwarded to ibus-daemon over D-Bus and
        // the resulting commit-text comes back on a later turn. When a
        // Hangul syllable is still in preedit and the user hits Enter,
        // VTE handles the (unfiltered) Enter and feeds `\r` to the PTY
        // *before* the async commit of the composed syllable arrives, so
        // the line breaks in front of the last character and that
        // character lands on the next line ("\n한" instead of "한\n").
        // `IBUS_ENABLE_SYNC_MODE=1` makes the immodule block for the
        // daemon's reply inside the key filter, so the commit is fed
        // ahead of the Enter and the ordering is correct. WSLg's IBus
        // portal path rejects the sync-mode PostProcessKeyEvent call on
        // Ubuntu 24.04, though, so leave it async there and rely on the
        // terminal-pane ordering/bypass workarounds below.
        if std::env::var_os("IBUS_ENABLE_SYNC_MODE").is_none() && !platform::running_under_wsl() {
            std::env::set_var("IBUS_ENABLE_SYNC_MODE", "1");
        }
    }

    #[cfg(target_os = "linux")]
    install_webkit_dmabuf_workaround();

    // One socket per GUI process so several flowmux windows can run
    // side-by-side without their notifications crossing over. The
    // `FLOWMUX_SOCKET_PATH` env we inject into every PTY carries this
    // exact path, so terminal-side hooks (Claude/Codex/OpenCode) talk
    // back to the GUI that spawned them.
    let socket = paths::runtime_socket_for_pid(std::process::id());
    info!(?socket, "flowmux starting");
    // Make sure the parent directory exists. Inside Flatpak
    // `runtime_socket_for_pid` returns `$HOME/.cache/flowmux/…` which
    // is not auto-created by the runtime, so the IPC server's bind
    // would fail with ENOENT and the GUI would silently lose hooks.
    if let Some(parent) = socket.parent() {
        use std::os::unix::fs::DirBuilderExt;
        if let Err(e) = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
        {
            tracing::warn!(error = %e, path = %parent.display(), "could not create socket parent dir");
        }
    }
    cleanup_stale_runtime_sockets(&socket);
    // Refresh the "current" socket pointer so a host-side process
    // (e.g. OpenCode plugin spawned with `flatpak run --command=
    // flowmuxctl …`) can find this daemon without knowing the PID.
    // Outside Flatpak `runtime_socket()` returns the legacy
    // `flowmux.sock` path and points at this same daemon for the
    // same reason — multi-window users keep using `FLOWMUX_SOCKET_PATH`
    // to scope to the right window.
    refresh_runtime_socket_pointer(&socket);

    // Tokio runtime hosts the IPC server, the state store, and any
    // async desktop-bus interactions.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _notification_action_router = match rt.block_on(register_notification_action_router(APP_ID))
    {
        Ok(connection) => Some(connection),
        Err(error) => {
            tracing::warn!(%error, "could not register desktop notification action router");
            None
        }
    };

    #[cfg(target_os = "linux")]
    let scope_isolation = rt.block_on(async {
        let options = flowmux_config::options::load();
        let isolation = process_scope::probe(
            options.process_isolation == flowmux_config::options::ProcessIsolation::Auto,
        )
        .await;
        if let Some(reason) = isolation.unavailable_reason() {
            info!(%reason, "terminal process isolation unavailable");
        } else {
            let maintenance = async {
                if let Err(error) = process_scope::sweep_failed_scopes(&isolation).await {
                    tracing::warn!(%error, "could not reset stale terminal scopes");
                }
                if let Err(error) = process_scope::avoid_managed_oom_for_self(&isolation).await {
                    tracing::warn!(%error, "could not set GUI OOM preference");
                }
            };
            if tokio::time::timeout(std::time::Duration::from_secs(1), maintenance)
                .await
                .is_err()
            {
                tracing::warn!("scope maintenance timed out");
            }
        }
        isolation
    });

    // Each process claims only workspaces left by exited owners. Every save
    // briefly locks state.json, reloads it, replaces this window's slice, and
    // preserves slices owned by other live windows.
    let owner = flowmux_state::WindowOwner::current();
    let (store, session_save_error) = match flowmux_state::claim_window(owner) {
        Ok(mut initial) => {
            // Without any Host the saved executions are gone. Restore their tabs as
            // ordinary terminals so the usual session resume applies to them.
            let socket = paths::agent_host_socket();
            if agent_host::host_absent(&socket)
                && rt
                    .block_on(agent_host::other_live_hosts(&socket))
                    .is_empty()
            {
                let cleared = flowmux_state::agent_views::clear_bindings(&mut initial);
                if cleared > 0 {
                    info!(
                        cleared,
                        "no Agent Host; restoring managed tabs as ordinary tabs"
                    );
                }
            }
            info!(
                workspaces = initial.workspaces.len(),
                "claimed persisted workspaces for this window"
            );
            (StateStore::new_lazy_window(initial, owner), None)
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not claim persisted state, running ephemeral");
            (
                StateStore::new_lazy_ephemeral(flowmux_state::State::default()),
                Some(e.to_string()),
            )
        }
    };
    store.spawn_persist(rt.handle());

    let (bridge, rx) = Bridge::new();
    bridge
        .agent_idle_timeout
        .send_replace(flowmux_config::options::load().agent_idle_timeout_minutes);
    let _agent_host_management = rt.block_on(agent_host::start(
        paths::agent_host_socket(),
        bridge.agent_idle_timeout.subscribe(),
        bridge.agent_view_reports.subscribe(),
        bridge.agent_registry.clone(),
        bridge.tx.clone(),
    ));
    let daemon_handler = DaemonHandler::new(store.clone());
    // Hand the GTK controller the same notifier cell the daemon
    // handler uses to send `AddNotification`. gnome-shell's
    // `org.gtk.Notifications` keys entries by `(sender, app_id)`, so a
    // withdraw issued through a second `Connection::session()` never
    // matches and the dock badge stays pinned after the user acks.
    let shared_notifier = daemon_handler.notifier_handle();
    let handler = Arc::new(GuiHandler::new(daemon_handler, bridge.clone()));

    let socket_clone = socket.clone();
    rt.spawn(async move {
        if let Err(e) = flowmux_ipc::server::run(&socket_clone, handler).await {
            tracing::error!(error = %e, "ipc server exited");
        }
    });

    // Agent liveness sweep. SessionEnd clears a presence on a clean
    // exit, but Ctrl+C / hard kill / closed terminal may never fire it;
    // keep the check short so the Agent Bar drops dead sessions promptly.
    // Cheap `/proc` stat on Linux and kill(0) elsewhere.
    {
        let sweep_store = store.clone();
        let sweep_tx = bridge.tx.clone();
        rt.spawn(async move {
            let mut tick = tokio::time::interval(tokio::time::Duration::from_secs(2));
            tick.tick().await; // consume the immediate first tick
            loop {
                tick.tick().await;
                for (_, surface, pid) in sweep_store.live_agent_presences().await {
                    if !flowmux_procmon::pid_alive(pid) {
                        let Some(removed) =
                            sweep_store.clear_dead_agent_presence(surface, pid).await
                        else {
                            continue;
                        };
                        let workspace = removed.workspace;
                        let _ = sweep_tx
                            .send(crate::bridge::GtkCommand::AddActivity {
                                entry: crate::activity::ActivityEntry::session_ended(
                                    removed,
                                    "flowmux:proc",
                                ),
                            })
                            .await;
                        let _ = sweep_tx
                            .send(crate::bridge::GtkCommand::SetAgentStatus { workspace })
                            .await;
                    }
                }
            }
        });
    }

    // GTK's quartz immodule drops a committed CJK syllable when the IME
    // commits it together with the next key; patch its insert-text staging
    // before the first key event can hit it.
    #[cfg(target_os = "macos")]
    ui::macos_ime::install_insert_text_accumulation();
    // GDK leaves freshly re-tiled window layers without contents outside the
    // frame's damage, which shows the desktop through panes while an
    // in-window dialog animates; refresh every tile on such frames.
    #[cfg(target_os = "macos")]
    ui::macos_layer::install_tile_refresh();

    // GTK runs on the main thread.
    let app = build_application();
    #[cfg(target_os = "macos")]
    app.connect_window_removed(|app, _| {
        if !app.windows().is_empty() {
            return;
        }
        let app = app.downgrade();
        // Deferred file-panel events can start menu tracking after the last window closes.
        gtk::glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
            if app.upgrade().is_none_or(|app| !app.windows().is_empty()) {
                return gtk::glib::ControlFlow::Break;
            }
            let native = objc2_app_kit::NSApplication::sharedApplication(
                objc2::MainThreadMarker::new().unwrap(),
            );
            if let Some(menu) = native.mainMenu() {
                menu.cancelTrackingWithoutAnimation();
            }
            gtk::glib::ControlFlow::Continue
        });
    });
    let store_for_activate = store.clone();
    let rx_for_activate = rx.clone();
    let bridge_for_activate = bridge.clone();
    // The GTK main thread is not a Tokio worker, but every D-Bus path
    // dispatched from there (desktop notification close, dock launcher badge
    // republish) goes through `zbus` with the `tokio` feature, which
    // needs an active runtime context for every `await`. Hand the
    // controller a clone of the runtime handle so it can `enter()` it
    // from inside `glib::spawn_local`. Without this, every D-Bus
    // `await` panics with "no reactor running", the panic is swallowed
    // by GLib's task wrapper, and the dock badge / notification close
    // path silently never runs.
    let tokio_handle_for_activate = rt.handle().clone();
    let shared_notifier_for_activate = shared_notifier;
    let previous_crash_for_activate = previous_crash;
    let active_window_for_activate: Rc<
        RefCell<Option<gtk::glib::WeakRef<adw::ApplicationWindow>>>,
    > = Rc::new(RefCell::new(None));
    app.connect_activate(move |app| {
        if let Some(window) = active_window_for_activate
            .borrow()
            .as_ref()
            .and_then(|window| window.upgrade())
        {
            // macOS can emit another application activation while presenting
            // a secondary window. Do not raise the main window over an image
            // viewer (or another flowmux window) that is already active.
            let active_window_is_active = app
                .active_window()
                .as_ref()
                .is_some_and(|window| window.is_active());
            if should_present_existing_main_window(active_window_is_active) {
                window.present();
            }
            return;
        }

        builtin_icons::install();
        gtk::Window::set_default_icon_name(APP_ID);

        // Resolve the visual theme once per activation so a config edit
        // picks up after the user re-launches.
        let theme = std::sync::Arc::new(theme::ResolvedTheme::load());

        // Force libadwaita's color scheme to match our background. Web pages
        // in browser tabs keep the system preference.
        #[cfg(not(target_os = "macos"))]
        if let Some(display) = gtk::gdk::Display::default() {
            ui::browser_color_scheme::install(&display);
        }
        let style = adw::StyleManager::default();
        if theme.is_dark() {
            style.set_color_scheme(adw::ColorScheme::ForceDark);
        } else {
            style.set_color_scheme(adw::ColorScheme::ForceLight);
        }

        // Install the global CSS for pane frames + sidebar tint. Seed it with
        // the current focus border options; the options dialog later reloads
        // this same provider so changes apply immediately.
        let initial_options = flowmux_config::options::load();
        // Apply user keybinding overrides. install_accels validates each
        // accelerator through gtk::accelerator_parse, so it must run after
        // GTK has been initialised by the activate callback — calling it
        // before app.run() panics with "GTK has not been initialized".
        keybindings::install_accels(app, &initial_options);
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&theme.css_for_options(&initial_options));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let mut controller = WindowController::new(
            app,
            store_for_activate.clone(),
            theme,
            bridge_for_activate.clone(),
            provider,
            Some(tokio_handle_for_activate.clone()),
        );
        #[cfg(target_os = "linux")]
        {
            ui::ghostty_pane::set_spawn_policy(spawn_policy_for(
                scope_isolation.unavailable_reason().is_none(),
                initial_options.child_oom_score_adj_or_none(),
            ));
            controller.use_process_isolation(scope_isolation.clone());
        }
        #[cfg(not(target_os = "linux"))]
        ui::ghostty_pane::set_spawn_policy(ui::ghostty_pane::SpawnPolicy::default());
        controller.use_shared_notifier(shared_notifier_for_activate.clone());
        #[cfg(target_os = "linux")]
        if webkit_automation {
            controller.enable_webkit_automation();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = webkit_automation;
        if let Some(error) = session_save_error.as_deref() {
            controller.show_session_save_error(error);
        }
        keybindings::install_actions(&controller, bridge_for_activate.clone());
        spawn_dispatch_loop(rx_for_activate.clone(), controller.clone());
        let controller_for_init = controller.clone();
        gtk::glib::MainContext::default().spawn_local(async move {
            controller_for_init.restore_from_store().await;
            controller_for_init.show_status_when_empty();
            controller_for_init.preload_chat_agents();
            if !webkit_automation {
                ui::welcome::present_if_needed(&controller_for_init.window, first_screen);
            }
        });
        *active_window_for_activate.borrow_mut() = Some(controller.window.downgrade());
        controller.window.present();
        if let Some(path) = previous_crash_for_activate.as_ref() {
            controller.clipboard_toast().show_with_message_for(
                &format!(
                    "Previous session ended unexpectedly — log: {}",
                    path.display()
                ),
                std::time::Duration::from_secs(8),
            );
        }
    });

    // GUI-only flags must not reach GApplication's option parser.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let app = app.downgrade();
        gtk::glib::unix_signal_add_local(signal, move || {
            if let Some(app) = app.upgrade() {
                if let Some(window) = app.active_window() {
                    // A signalled window closes without questions; its agents keep running.
                    ui::set_unattended_close();
                    // An open dialog takes a close request for itself and leaves the window open.
                    if let Some(dialog) =
                        gtk::prelude::Cast::downcast_ref::<adw::ApplicationWindow>(&window)
                            .and_then(adw::prelude::AdwApplicationWindowExt::visible_dialog)
                    {
                        adw::prelude::AdwDialogExt::force_close(&dialog);
                    }
                    window.close();
                }
            }
            gtk::glib::ControlFlow::Continue
        });
    }
    let exit_code = app.run_with_args::<&str>(&[]);
    tracing::debug!("GTK application stopped; shutting down runtime");
    drop(rt);
    tracing::debug!("runtime stopped");
    release_runtime_socket_pointer(&socket);
    drop(log_guard);
    std::process::exit(exit_code.into());
}

#[cfg(any(target_os = "linux", test))]
fn spawn_policy_for(
    isolation_available: bool,
    child_oom_score_adj: Option<i32>,
) -> ui::ghostty_pane::SpawnPolicy {
    ui::ghostty_pane::SpawnPolicy {
        oom_score_adj: if isolation_available {
            None
        } else {
            child_oom_score_adj
        },
    }
}

/// Build the libadwaita application with the flags every other piece of the
/// multi-window story already relies on.
///
/// `NON_UNIQUE` is load-bearing: per-PID IPC socket (`runtime_socket_for_pid`),
/// per-window state ownership, and the per-process `Bridge` channel all assume
/// each flowmux window is its own OS process. Without this flag,
/// GApplication's default singleton behavior makes a second `flowmux` launch
/// hand off to the existing process via D-Bus and exit, so the second
/// `connect_activate` opens a window inside the same process — sharing the
/// same `Bridge`. `async_channel` is MPMC, so a workspace click in window A
/// then races with window B's dispatcher and sometimes flips the wrong
/// window's active workspace.
fn build_application() -> adw::Application {
    adw::Application::builder()
        .application_id(APP_ID)
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build()
}

/// GTK 4.12+ can abort when Wayland delivers a frame callback after its surface
/// was destroyed (GNOME/gtk#5880). Prefer advertised XWayland, while retaining
/// Wayland as a startup fallback; an explicit `GDK_BACKEND` remains authoritative.
#[cfg(target_os = "linux")]
fn install_gtk_wayland_surface_workaround() {
    let gtk_version = (
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
    );
    if needs_x11_workaround(
        gtk_version,
        std::env::var_os("GDK_BACKEND").is_some_and(|value| !value.is_empty()),
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()),
        std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
    ) {
        gtk::gdk::set_allowed_backends("x11,wayland");
        tracing::warn!("GTK Wayland surface crash workaround requested; preferring X11");
    }
}

#[cfg(target_os = "linux")]
fn needs_x11_workaround(
    gtk_version: (u32, u32, u32),
    backend_overridden: bool,
    wayland_available: bool,
    x11_available: bool,
) -> bool {
    matches!(gtk_version, (4, 12.., _)) && !backend_overridden && wayland_available && x11_available
}

/// WebKitGTK's DMA-BUF renderer aborts the UI process (`Could not create GBM
/// EGL display: EGL_NOT_INITIALIZED`) before reaching its GL fallback when GTK
/// itself cannot initialize GL (for example after an NVIDIA driver upgrade
/// before reboot, or on broken EGL/GLX stacks). Probe GTK GL before spawning
/// worker threads or any WebView so healthy GPUs keep DMA-BUF while broken GL
/// hosts fall back to SHM cleanly. Explicit `WEBKIT_DISABLE_DMABUF_RENDERER`
/// values remain authoritative.
#[cfg(target_os = "linux")]
fn install_webkit_dmabuf_workaround() {
    let dmabuf_overridden =
        std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_some_and(|value| !value.is_empty());
    let renderer_overridden =
        std::env::var_os("GSK_RENDERER").is_some_and(|value| !value.is_empty());
    if dmabuf_overridden && renderer_overridden {
        return;
    }
    if let Err(error) = gtk::init() {
        tracing::debug!(%error, "skipping WebKit DMA-BUF GL probe; GTK init failed");
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let gl_error = display.prepare_gl().err();
    if let Some(error) = gl_error {
        if should_disable_webkit_dmabuf(dmabuf_overridden, false) {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        // When GL initialization fails, GTK otherwise retries NGL and GL on every
        // newly realized popup surface (tooltips, menus, completion popovers),
        // stalling the UI thread on repeated failing EGL/GLX probes.
        if should_set_gl_fallback_renderer(renderer_overridden, false) {
            std::env::set_var("GSK_RENDERER", "vulkan");
        }
        tracing::warn!(
            %error,
            "GTK GL initialization failed; disabling WebKit DMA-BUF renderer and skipping GL GSK fallback"
        );
    }
}

#[cfg(target_os = "linux")]
fn should_disable_webkit_dmabuf(dmabuf_overridden: bool, gl_ready: bool) -> bool {
    !dmabuf_overridden && !gl_ready
}

#[cfg(target_os = "linux")]
fn should_set_gl_fallback_renderer(renderer_overridden: bool, gl_ready: bool) -> bool {
    !renderer_overridden && !gl_ready
}

/// Cairo's partial redraws on macOS can briefly lose unchanged terminal text
/// while an agent TUI repaints. Default to GL, preserving an explicit renderer
/// override (including Cairo for low memory).
#[cfg(target_os = "macos")]
fn install_platform_renderer() {
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "gl");
    }
}

#[cfg(not(target_os = "macos"))]
fn install_platform_renderer() {}

fn should_present_existing_main_window(active_window_is_active: bool) -> bool {
    !active_window_is_active
}

#[cfg(not(target_os = "macos"))]
const APP_OBJECT_PATH: &str = "/com/flowmux/App";

#[cfg(not(target_os = "macos"))]
struct NotificationActionRouter;

#[cfg(not(target_os = "macos"))]
#[zbus::interface(name = "org.freedesktop.Application")]
impl NotificationActionRouter {
    async fn activate_action(
        &self,
        action_name: &str,
        parameters: Vec<zbus::OwnedVariant>,
        _platform_data: HashMap<String, zbus::OwnedVariant>,
    ) {
        if action_name != flowmux_notify::OPEN_NOTIFICATION_ACTION {
            return;
        }
        let Some(target) = parameters
            .first()
            .and_then(|value| <&str>::try_from(value).ok())
        else {
            tracing::warn!("desktop notification action omitted its target");
            return;
        };
        open_notification_target(target).await;
    }
}

async fn open_notification_target(target: &str) {
    let Some((pid, id)) = parse_notification_action_target(target) else {
        tracing::warn!(%target, "invalid desktop notification action target");
        return;
    };

    let socket = paths::runtime_socket_for_pid(pid);
    let result = async {
        let client = flowmux_ipc::client::Client::connect(&socket).await?;
        client
            .call(flowmux_ipc::protocol::Request::NotificationOpen { id })
            .await
    }
    .await;
    match result {
        Ok(flowmux_ipc::protocol::Response::NotificationState { changed: true }) => {}
        Ok(response) => {
            tracing::warn!(?response, ?socket, %id, "notification target was not opened")
        }
        Err(error) => {
            tracing::warn!(%error, ?socket, %id, "notification target is unavailable")
        }
    }
}

#[cfg(not(target_os = "macos"))]
async fn register_notification_action_router(app_id: &str) -> zbus::Result<zbus::Connection> {
    let connection = zbus::connection::Builder::session()
        .serve_at(APP_OBJECT_PATH, NotificationActionRouter)
        .build()
        .await?;
    // Queue behind the current window without replacing its notification router.
    let reply = connection
        .request_name_with_flags(app_id, zbus::fdo::RequestNameFlags::empty())
        .await?;
    tracing::debug!(?reply, "desktop notification action router registered");
    Ok(connection)
}

#[cfg(target_os = "macos")]
async fn register_notification_action_router(_app_id: &str) -> zbus::Result<()> {
    let runtime = tokio::runtime::Handle::current();
    flowmux_notify::sender::register_action_router(move |target| {
        runtime.spawn(async move { open_notification_target(&target).await });
    })
}

fn parse_notification_action_target(target: &str) -> Option<(u32, flowmux_core::NotificationId)> {
    let (pid, id) = target.split_once(':')?;
    Some((pid.parse().ok()?, id.parse().ok()?))
}

/// Refresh the stable "current daemon" pointer used by env-less CLI
/// invocations and (on Flatpak) by the host-side OpenCode plugin.
///
/// Uses a symlink so clients can connect directly to the per-process socket.
///
/// Last-writer wins: when two flowmux GUIs are alive at once the
/// pointer points at whichever started most recently. Per-PID
/// sockets keep working for terminals inside the earlier window
/// because the PTY env carries the explicit `FLOWMUX_SOCKET_PATH`.
/// The pointer is only consulted by callers that have no env (host
/// plugin process, manual `flowmuxctl notify` from outside any pane).
fn refresh_runtime_socket_pointer(target: &std::path::Path) {
    let pointer = paths::runtime_socket();
    if pointer == target {
        // Outside Flatpak with no XDG runtime dir this can collapse
        // onto the same path; nothing to do.
        return;
    }
    if let Some(parent) = pointer.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            tracing::warn!(error = %e, path = %parent.display(), "could not create socket pointer parent");
            return;
        }
    }
    // Remove the old pointer before creating the symlink; ignore NotFound.
    if let Err(e) = std::fs::remove_file(&pointer) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(error = %e, path = %pointer.display(), "could not remove stale socket pointer");
        }
    }
    if let Err(e) = std::os::unix::fs::symlink(target, &pointer) {
        tracing::warn!(error = %e, from = %pointer.display(), to = %target.display(), "could not write socket pointer symlink");
    } else {
        tracing::info!(pointer = %pointer.display(), target = %target.display(), "current-daemon socket pointer refreshed");
    }
}

/// Hand the stable pointer to another running window when it names this one,
/// so CLI calls made outside a pane keep reaching a window after this one closes.
fn release_runtime_socket_pointer(own: &std::path::Path) {
    let pointer = paths::runtime_socket();
    if std::fs::read_link(&pointer).ok().as_deref() != Some(own) {
        return;
    }
    match newest_other_window_socket(own, paths::window_sockets()) {
        Some(next) => refresh_runtime_socket_pointer(&next),
        None => {
            let _ = std::fs::remove_file(&pointer);
        }
    }
}

/// The most recently bound socket of another live window.
fn newest_other_window_socket(
    own: &std::path::Path,
    sockets: Vec<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    sockets
        .into_iter()
        .filter(|socket| socket != own)
        .filter(|socket| {
            socket
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(pid_from_runtime_socket_name)
                .is_some_and(process_exists)
        })
        .max_by_key(|socket| std::fs::metadata(socket).and_then(|m| m.modified()).ok())
}

fn cleanup_stale_runtime_sockets(current: &std::path::Path) {
    let Some(dir) = current.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == current {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(pid) = pid_from_runtime_socket_name(name) else {
            continue;
        };
        if process_exists(pid) {
            continue;
        }
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, path = %path.display(), "could not remove stale runtime socket");
            }
        } else {
            tracing::debug!(path = %path.display(), pid, "removed stale runtime socket");
        }
    }
}

fn pid_from_runtime_socket_name(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".sock")?;
    let pid = stem
        .strip_prefix("flowmux-")
        .or_else(|| stem.rsplit_once("-flowmux-").map(|(_, pid)| pid))?;
    pid.parse().ok()
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn process_exists(_pid: u32) -> bool {
    true
}

/// Locate the `flowmuxctl` binary that pairs with this GUI build:
/// sibling of the executable, the private `lib/flowmux/` install dir,
/// or bare `flowmuxctl` from PATH as a last resort.
fn flowmuxctl_program() -> PathBuf {
    let current_exe = std::env::current_exe().ok();
    let sibling = current_exe
        .as_ref()
        .map(|p| p.with_file_name("flowmuxctl"))
        .filter(|p| p.is_file());
    let private_install = current_exe
        .as_ref()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|prefix| prefix.join("lib").join("flowmux").join("flowmuxctl"))
        .filter(|p| p.is_file());
    sibling
        .or(private_install)
        .unwrap_or_else(|| PathBuf::from("flowmuxctl"))
}

fn delegate_to_cli_if_needed() -> anyhow::Result<bool> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.is_empty() || is_first_screen(&args) {
        return Ok(false);
    }

    let program = flowmuxctl_program();

    #[cfg(unix)]
    {
        use anyhow::Context;
        use std::os::unix::process::CommandExt;

        let err = Command::new(&program).args(args).exec();
        Err::<(), _>(err).with_context(|| format!("launch {}", program.display()))?;
    }

    #[cfg(not(unix))]
    {
        use anyhow::Context;

        let status = Command::new(&program)
            .args(args)
            .status()
            .with_context(|| format!("launch {}", program.display()))?;
        std::process::exit(status.code().unwrap_or(1));
    }

    Ok(true)
}

fn is_first_screen(args: &[OsString]) -> bool {
    args.len() == 1 && args[0] == "--first-screen"
}

/// True when IBus advertises a live Unix socket. A stale daemon can keep
/// running after its socket is unlinked; forcing `GTK_IM_MODULE=ibus` in that
/// state makes the immodule swallow every printable key.
fn ibus_daemon_available(address: Option<&str>) -> bool {
    if cfg!(target_os = "linux") && address.is_some_and(ibus_address_is_reachable) {
        return true;
    }
    let Some(ibus) = ["/usr/bin/ibus", "/usr/local/bin/ibus", "/bin/ibus"]
        .into_iter()
        .find(|path| Path::new(path).exists())
    else {
        return false;
    };
    Command::new(ibus)
        .arg("address")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .is_some_and(|output| ibus_address_is_reachable(&String::from_utf8_lossy(&output.stdout)))
}

fn ibus_address_is_reachable(address: &str) -> bool {
    address
        .trim()
        .split(',')
        .find_map(|part| part.strip_prefix("unix:path="))
        .is_some_and(|path| std::os::unix::net::UnixStream::connect(path).is_ok())
}

fn should_force_ibus_im_module(current: Option<&str>, ibus_reachable: bool) -> bool {
    if !ibus_reachable {
        return false;
    }
    match current.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some("wayland" | "simple" | "xim") => true,
        Some(_) => false,
    }
}

/// Never on macOS: there GTK's `quartz` immodule drives the native IME, and
/// forcing `simple` disables Hangul / CJK composition entirely.
fn should_force_simple_im_module(current: Option<&str>, ibus_reachable: bool, macos: bool) -> bool {
    !macos && !ibus_reachable && matches!(current.map(str::trim), None | Some("" | "ibus"))
}

fn gtk_im_module_is_ibus(current: Option<&str>) -> bool {
    matches!(current.map(str::trim), Some("ibus"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn spawn_policy_raises_oom_score_only_without_isolation() {
        assert_eq!(super::spawn_policy_for(true, Some(500)).oom_score_adj, None);
        assert_eq!(
            super::spawn_policy_for(false, Some(500)).oom_score_adj,
            Some(500)
        );
        assert_eq!(super::spawn_policy_for(false, None).oom_score_adj, None);
    }

    use super::*;
    #[cfg(not(target_os = "macos"))]
    use gtk::gio::ApplicationFlags;

    #[test]
    fn first_screen_is_a_standalone_gui_flag() {
        assert!(is_first_screen(&["--first-screen".into()]));
        assert!(!is_first_screen(&[]));
        assert!(!is_first_screen(&["doctor".into()]));
        assert!(!is_first_screen(&[
            "send-keys".into(),
            "--first-screen".into()
        ]));
    }

    struct NotificationOpenHandler(tokio::sync::mpsc::Sender<flowmux_core::NotificationId>);

    impl flowmux_ipc::server::Handler for NotificationOpenHandler {
        fn handle<'a>(
            &'a self,
            request: flowmux_ipc::protocol::Request,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = flowmux_ipc::protocol::Response> + Send + 'a>,
        > {
            Box::pin(async move {
                match request {
                    flowmux_ipc::protocol::Request::NotificationOpen { id } => {
                        let _ = self.0.send(id).await;
                        flowmux_ipc::protocol::Response::NotificationState { changed: true }
                    }
                    _ => flowmux_ipc::protocol::Response::Ok,
                }
            })
        }
    }

    #[cfg(not(target_os = "macos"))]
    async fn activate_notification(
        caller: &zbus::Connection,
        app_id: &str,
        target: String,
    ) -> zbus::Result<()> {
        let proxy = zbus::Proxy::new(
            caller,
            app_id,
            APP_OBJECT_PATH,
            "org.freedesktop.Application",
        )
        .await?;
        let parameters = vec![zbus::OwnedVariant::from(zbus::Str::from(target))];
        let _: () = proxy
            .call(
                "ActivateAction",
                &(
                    flowmux_notify::OPEN_NOTIFICATION_ACTION,
                    parameters,
                    HashMap::<String, zbus::OwnedVariant>::new(),
                ),
            )
            .await?;
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn application_uses_non_unique_so_each_window_runs_in_its_own_process() {
        adw::init().expect("libadwaita initialization failed; run under Xvfb + D-Bus");
        let app = build_application();
        assert!(
            app.flags().contains(ApplicationFlags::NON_UNIQUE),
            "build_application() must set NON_UNIQUE so two flowmux launches \
             produce two processes (per-PID socket, state.lock, Bridge all \
             assume this); got flags = {:?}",
            app.flags()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gtk_wayland_surface_workaround_is_scoped_and_overrideable() {
        assert!(needs_x11_workaround((4, 12, 0), false, true, true));
        assert!(!needs_x11_workaround((4, 14, 5), true, true, true));
        assert!(!needs_x11_workaround((4, 10, 5), false, true, true));
        assert!(!needs_x11_workaround((4, 14, 5), false, true, false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn webkit_dmabuf_workaround_only_disables_when_gl_fails_without_override() {
        assert!(should_disable_webkit_dmabuf(false, false));
        assert!(!should_disable_webkit_dmabuf(false, true));
        assert!(!should_disable_webkit_dmabuf(true, false));
        assert!(!should_disable_webkit_dmabuf(true, true));
        assert!(should_set_gl_fallback_renderer(false, false));
        assert!(!should_set_gl_fallback_renderer(false, true));
        assert!(!should_set_gl_fallback_renderer(true, false));
        assert!(!should_set_gl_fallback_renderer(true, true));
    }

    #[test]
    fn notification_action_target_restores_pid_and_entry_id() {
        let id = flowmux_core::NotificationId::new();
        assert_eq!(
            parse_notification_action_target(&format!("4242:{id}")),
            Some((4242, id))
        );
        assert_eq!(parse_notification_action_target("missing-pid"), None);
        assert_eq!(parse_notification_action_target("nope:not-a-uuid"), None);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn native_notification_target_opens_the_source_pid_socket() {
        let socket = paths::runtime_socket_for_pid(std::process::id());
        assert!(!socket.exists());
        let (opened_tx, mut opened_rx) = tokio::sync::mpsc::channel(1);
        let server_socket = socket.clone();
        let server = tokio::spawn(async move {
            flowmux_ipc::server::run(&server_socket, Arc::new(NotificationOpenHandler(opened_tx)))
                .await
        });
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(socket.exists());
        let id = flowmux_core::NotificationId::new();
        open_notification_target(&format!("{}:{id}", std::process::id())).await;
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), opened_rx.recv())
                .await
                .unwrap(),
            Some(id)
        );
        server.abort();
        let _ = server.await;
        assert!(!socket.exists());
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn queued_notification_router_takes_over_and_targets_the_source_pid_socket() {
        let socket = paths::runtime_socket_for_pid(std::process::id());
        assert!(
            !socket.exists(),
            "test PID socket already exists: {socket:?}"
        );

        let (opened_tx, mut opened_rx) = tokio::sync::mpsc::channel(2);
        let server_socket = socket.clone();
        let server = tokio::spawn(async move {
            flowmux_ipc::server::run(&server_socket, Arc::new(NotificationOpenHandler(opened_tx)))
                .await
        });
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(socket.exists(), "test IPC server did not start");

        let app_id = format!("{APP_ID}.NotificationRouterTest{}", std::process::id());
        let primary = register_notification_action_router(&app_id).await.unwrap();
        let queued = register_notification_action_router(&app_id).await.unwrap();
        let caller = zbus::Connection::session().await.unwrap();
        let bus = zbus::fdo::DBusProxy::new(&caller).await.unwrap();
        let bus_name = app_id.as_str().try_into().unwrap();
        assert_eq!(
            bus.get_name_owner(bus_name).await.unwrap().as_str(),
            primary.unique_name().unwrap().as_str()
        );

        let first_id = flowmux_core::NotificationId::new();
        activate_notification(
            &caller,
            &app_id,
            format!("{}:{first_id}", std::process::id()),
        )
        .await
        .unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), opened_rx.recv())
                .await
                .unwrap(),
            Some(first_id)
        );

        assert!(primary.release_name(app_id.as_str()).await.unwrap());
        for _ in 0..100 {
            let owner = bus
                .get_name_owner(app_id.as_str().try_into().unwrap())
                .await;
            if owner.as_ref().ok().map(|name| name.as_str())
                == Some(queued.unique_name().unwrap().as_str())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            bus.get_name_owner(app_id.as_str().try_into().unwrap())
                .await
                .unwrap()
                .as_str(),
            queued.unique_name().unwrap().as_str()
        );

        let second_id = flowmux_core::NotificationId::new();
        activate_notification(
            &caller,
            &app_id,
            format!("{}:{second_id}", std::process::id()),
        )
        .await
        .unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), opened_rx.recv())
                .await
                .unwrap(),
            Some(second_id)
        );

        server.abort();
        let _ = server.await;
        assert!(!socket.exists());
    }

    #[test]
    fn ibus_im_module_override_targets_only_missing_or_non_preedit_modules() {
        assert!(should_force_ibus_im_module(None, true));
        assert!(should_force_ibus_im_module(Some(""), true));
        assert!(should_force_ibus_im_module(Some("wayland"), true));
        assert!(should_force_ibus_im_module(Some("simple"), true));
        assert!(should_force_ibus_im_module(Some("xim"), true));

        assert!(!should_force_ibus_im_module(Some("ibus"), true));
        assert!(!should_force_ibus_im_module(Some("fcitx"), true));
        assert!(!should_force_ibus_im_module(Some("fcitx5"), true));
        assert!(!should_force_ibus_im_module(None, false));
        assert!(!should_force_ibus_im_module(Some("wayland"), false));
        assert!(should_force_simple_im_module(None, false, false));
        assert!(should_force_simple_im_module(Some(""), false, false));
        assert!(should_force_simple_im_module(Some("ibus"), false, false));
        assert!(!should_force_simple_im_module(Some("ibus"), true, false));
        assert!(!should_force_simple_im_module(Some("fcitx"), false, false));
        assert!(!should_force_simple_im_module(None, false, true));
    }

    #[test]
    fn activation_does_not_raise_main_over_an_active_viewer() {
        assert!(!should_present_existing_main_window(true));
        assert!(should_present_existing_main_window(false));
    }

    #[test]
    fn ibus_sync_mode_applies_when_gtk_im_module_is_ibus() {
        assert!(gtk_im_module_is_ibus(Some("ibus")));
        assert!(gtk_im_module_is_ibus(Some(" ibus ")));
        assert!(!gtk_im_module_is_ibus(None));
        assert!(!gtk_im_module_is_ibus(Some("wayland")));
    }

    #[test]
    fn ibus_reachability_rejects_an_unlinked_socket() {
        let path = std::env::temp_dir().join(format!("flowmux-ibus-{}.sock", std::process::id()));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let address = format!("unix:path={},guid=test", path.display());
        assert!(ibus_address_is_reachable(&address));
        #[cfg(target_os = "linux")]
        assert!(ibus_daemon_available(Some(&address)));

        drop(listener);
        std::fs::remove_file(&path).unwrap();
        assert!(!ibus_address_is_reachable(&address));
    }

    #[test]
    fn a_closing_window_hands_the_pointer_to_a_live_window() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("flowmux-1.sock");
        let live = dir
            .path()
            .join(format!("flowmux-{}.sock", std::process::id()));
        let dead = dir.path().join(format!("flowmux-{}.sock", i32::MAX));
        for path in [&own, &live, &dead] {
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(
            newest_other_window_socket(&own, vec![own.clone(), live.clone(), dead.clone()]),
            Some(live)
        );
        assert_eq!(
            newest_other_window_socket(&own, vec![own.clone(), dead]),
            None
        );
    }

    #[test]
    fn runtime_socket_pid_parser_accepts_linux_and_temp_fallback_names() {
        assert_eq!(
            pid_from_runtime_socket_name("flowmux-1234.sock"),
            Some(1234)
        );
        assert_eq!(
            pid_from_runtime_socket_name("junsu-flowmux-5678.sock"),
            Some(5678)
        );
        assert_eq!(pid_from_runtime_socket_name("notflowmux-1234.sock"), None);
        assert_eq!(pid_from_runtime_socket_name("flowmux.sock"), None);
        assert_eq!(pid_from_runtime_socket_name("flowmux-current.sock"), None);
        assert_eq!(pid_from_runtime_socket_name("flowmux-abc.sock"), None);
    }
}
