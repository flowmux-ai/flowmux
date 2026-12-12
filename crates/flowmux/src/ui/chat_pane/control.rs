// SPDX-License-Identifier: GPL-3.0-or-later
//! Chat operations for the `flowmux chat` CLI. They act on the visible chat,
//! so the user sees every message and state change, and never touch the
//! user's draft or confirm elevated access on the user's behalf.

use super::*;

impl ChatPane {
    /// The chat's connection and turn state.
    pub(crate) fn control_state(&self) -> &'static str {
        let ui = &self.ui;
        if ui.loading_history.get() {
            "loading"
        } else if ui.connecting.get() {
            "connecting"
        } else if ui.commands.borrow().is_none() {
            "offline"
        } else if !ui.busy.get() {
            if ui.ready.get() {
                "ready"
            } else {
                "connecting"
            }
        } else if ui.stopping.get() {
            "stopping"
        } else if ui.waiting() > 0 {
            "waiting_input"
        } else {
            "working"
        }
    }

    /// Marks this chat as a fork of `from` waiting for its own session, as opening a copy
    /// does; native smoke checks only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn save_fork_for_test(&self, from: &str) {
        super::drafts::save_fork(
            self.ui.history_id,
            &runtime::Fork {
                from: Some(from.into()),
                at: None,
            },
        );
    }

    /// Stands in for the Host relay: what the chat sends its agent arrives on the receiver.
    #[cfg(all(test, any(not(target_os = "macos"), feature = "native-smoke")))]
    pub(crate) fn connect_for_test(&self) -> async_channel::Receiver<runtime::Input> {
        let (input, sent) = async_channel::unbounded();
        *self.ui.commands.borrow_mut() = Some(input);
        self.ui.notice.set_visible(false);
        sent
    }

    /// Feeds an agent event as if the runtime sent it; native smoke checks only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn handle_for_test(&self, event: runtime::Event) {
        self.ui.handle(event);
    }

    /// Draws text that arrived, as the chat does after each batch of events; native smoke
    /// checks only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn flush_for_test(&self) {
        self.ui.transcript.flush_text();
    }

    /// Steps the chat's text size as Primary+Plus and Primary+Minus do; native smoke checks
    /// only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn zoom_for_test(&self, step: isize) {
        self.ui.zoom(step);
    }

    /// What a secondary click on the conversation offers for the pane; native smoke checks
    /// only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn pane_menu_labels_for_test(&self) -> Vec<String> {
        use gtk::prelude::*;
        let menu = &self.ui.transcript.pane_menu;
        let mut labels = Vec::new();
        let mut add = |model: &gtk::gio::MenuModel| {
            for index in 0..model.n_items() {
                if let Some(label) = model
                    .item_attribute_value(index, "label", None)
                    .and_then(|value| value.get::<String>())
                {
                    labels.push(label);
                }
            }
        };
        add(menu.upcast_ref());
        for index in 0..menu.n_items() {
            if let Some(section) = menu.item_link(index, "section") {
                add(&section);
            }
        }
        labels
    }

    /// Continues the chat's session in a terminal as its settings button does; native smoke
    /// checks only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn continue_in_terminal_for_test(&self) {
        self.ui.continue_in_terminal();
    }

    /// Opens the find bar as Primary+F does; native smoke checks only.
    #[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
    pub(crate) fn find_for_test(&self) -> bool {
        self.ui.transcript.find()
    }

    /// The context use the chat shows: (used, window) tokens.
    pub(crate) fn context_usage(&self) -> Option<(u64, u64)> {
        self.ui.context.usage()
    }

    /// The notice the chat shows, such as why it went offline.
    pub(crate) fn notice(&self) -> Option<String> {
        let notice = &self.ui.notice;
        notice.is_visible().then(|| notice.label().into())
    }

    pub(crate) fn queued(&self) -> usize {
        self.ui.queue.borrow().len()
    }

    /// Whether the queue waits to be sent again instead of going on by itself.
    pub(crate) fn queue_paused(&self) -> bool {
        self.ui.queue_paused.get()
    }

    /// Sends `text` with the chat's current settings, or queues it behind a
    /// running turn.
    pub(crate) fn control_send(&self, text: String) -> Result<Submitted, String> {
        let ui = &self.ui;
        if text.trim().is_empty() {
            return Err("The message is empty.".into());
        }
        if text.len() > 128 * 1024 {
            return Err("The message is too long. Limit messages to 128 KiB.".into());
        }
        if !ui.ready.get() {
            let state = self.control_state();
            if state != "offline" {
                return Err(format!("The chat is {state}, not ready."));
            }
            // An offline chat connects, as its Send button would; the message is sent again.
            self.resume();
            return Err(
                "The chat was offline and is connecting; send again when its state is ready."
                    .into(),
            );
        }
        let mut settings = ui.draft_settings();
        settings.confirmed_access |= settings.access.is_some()
            && ui.confirmed_access.borrow().as_ref() == settings.access.as_ref();
        if ui.needs_confirmation(&settings) {
            return Err("The selected access needs confirmation in the chat first.".into());
        }
        ui.submit(
            Message {
                text,
                ..Message::default()
            },
            settings,
            true,
        )
    }

    pub(crate) fn control_stop(&self) -> Result<(), String> {
        if !self.ui.busy.get() {
            return Err("No turn is running.".into());
        }
        if self.ui.stop() {
            Ok(())
        } else {
            Err("The agent did not accept Stop.".into())
        }
    }

    /// Ends the agent session; the conversation stays in Agent sessions.
    pub(crate) fn control_end(&self) -> Result<(), String> {
        let ui = &self.ui;
        if ui.commands.borrow().is_none() {
            return Err("The chat is not connected.".into());
        }
        ui.queue_paused.set(true);
        if !ui.try_input(Input::End) {
            return Err("The agent did not accept End session.".into());
        }
        ui.refresh_queue();
        Ok(())
    }
}
