// SPDX-License-Identifier: GPL-3.0-or-later
//! Follows options that other Flowmux windows save, where a stale copy would be unsafe.

use super::*;
use flowmux_config::options::Options;

impl WindowController {
    /// Flowmux uses default settings while the options file is invalid, and Settings cannot
    /// save over it, so say so once the window shows instead of only logging it.
    pub(super) fn report_invalid_options(&self) {
        let Some(error) = flowmux_config::options::load_error() else {
            return;
        };
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            if !window.is_mapped() {
                let (tx, rx) = oneshot::channel();
                let tx = Cell::new(Some(tx));
                let handler = window.connect_map(move |_| {
                    if let Some(tx) = tx.take() {
                        let _ = tx.send(());
                    }
                });
                let shown = rx.await.is_ok();
                window.disconnect(handler);
                if !shown {
                    return;
                }
            }
            let detail = format!(
                "{error}\n\nFlowmux is using default settings. Changes made in Settings are not \
                 saved until the file is fixed."
            );
            super::show_error_dialog(&window, "The options file is invalid", &detail).await;
        });
    }

    /// Each window is its own process: it reads the options file as it starts and then keeps
    /// its own copy, which only its Options dialog updates. The experimental option that
    /// allows chat permission requests without asking must not stay on in this window after
    /// another window turns it off, so this window follows that option in the file.
    pub(super) fn install_chat_auto_allow_watch(&self) {
        let Some(path) = flowmux_config::options::options_path() else {
            return;
        };
        let monitor = match gtk::gio::File::for_path(&path).monitor_file(
            gtk::gio::FileMonitorFlags::WATCH_MOVES,
            gtk::gio::Cancellable::NONE,
        ) {
            Ok(monitor) => monitor,
            Err(error) => {
                tracing::warn!(%error, "unable to follow the chat options other windows save");
                return;
            }
        };
        let options = Rc::downgrade(&self.options);
        let registry = Rc::downgrade(&self.pane_registry);
        // Any change, including the rename that replaces the file, reads it again; an
        // unchanged option changes nothing.
        monitor.connect_changed(move |_, _, _, _| {
            let (Some(options), Some(registry)) = (options.upgrade(), registry.upgrade()) else {
                return;
            };
            let saved = flowmux_config::options::load();
            if !follow_chat_auto_allow(&mut options.borrow_mut(), &saved) {
                return;
            }
            let chats: Vec<_> = registry.borrow().chats.values().cloned().collect();
            for chat in chats {
                chat.options_changed();
            }
        });
        let monitor = RefCell::new(Some(monitor));
        self.window.connect_unrealize(move |_| {
            if let Some(monitor) = monitor.borrow_mut().take() {
                monitor.cancel();
            }
        });
    }
}

/// Takes the saved choice of whether and for which agents chat permission requests are
/// allowed without asking. Reports whether it changed.
fn follow_chat_auto_allow(current: &mut Options, saved: &Options) -> bool {
    if current.chat_auto_allow == saved.chat_auto_allow
        && current.chat_auto_allow_agents == saved.chat_auto_allow_agents
    {
        return false;
    }
    current.chat_auto_allow = saved.chat_auto_allow;
    current
        .chat_auto_allow_agents
        .clone_from(&saved.chat_auto_allow_agents);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_follows_only_the_saved_chat_auto_allow_choice() {
        let mut current = Options {
            chat_auto_allow: true,
            chat_auto_allow_agents: vec!["Claude".into()],
            zoom_percent: 120,
            ..Options::default()
        };
        // Another window changed only something else.
        let mut saved = Options {
            zoom_percent: 80,
            ..current.clone()
        };
        assert!(!follow_chat_auto_allow(&mut current, &saved));
        assert_eq!(current.zoom_percent, 120);

        // Another window turned the option off: this window stops allowing as well, and
        // keeps the rest of its own options.
        saved.chat_auto_allow = false;
        assert!(follow_chat_auto_allow(&mut current, &saved));
        assert!(!current.chat_auto_allow);
        assert_eq!(current.chat_auto_allow_agents, ["Claude"]);
        assert_eq!(current.zoom_percent, 120);

        saved.chat_auto_allow = true;
        saved.chat_auto_allow_agents = vec!["Codex".into()];
        assert!(follow_chat_auto_allow(&mut current, &saved));
        assert!(current.chat_auto_allow);
        assert_eq!(current.chat_auto_allow_agents, ["Codex"]);
        assert!(!follow_chat_auto_allow(&mut current, &saved));
    }
}
