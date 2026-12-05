// SPDX-License-Identifier: GPL-3.0-or-later

//! The full view of one subagent: its prompt, what it said, the steps it ran and its reply.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::{
    agent_state, duration_label, expander, kind_label, label, markdown, model_label, natural_rows,
    text_label, token_label, LogEntry, Row, View, WorkRow,
};

pub(super) struct AgentView {
    /// The agent shown, and the agents above it that opened it.
    key: RefCell<String>,
    trail: RefCell<Vec<String>>,
    dialog: adw::Dialog,
    heading: adw::WindowTitle,
    back: gtk::Button,
    stop: gtk::Button,
    body: gtk::Box,
    scroller: gtk::ScrolledWindow,
    prompt_open: Rc<Cell<bool>>,
    open_steps: Rc<RefCell<HashSet<String>>>,
    redraw_pending: Cell<bool>,
}

/// Opens the agent whose row is `key` over the chat.
pub(super) fn open(view: &Rc<View>, key: &str) {
    let previous = view.agent_view.borrow_mut().take();
    if let Some(previous) = previous {
        previous.dialog.close();
    }
    let dialog = adw::Dialog::new();
    if let Some(window) = view.root.root().and_downcast::<gtk::Window>() {
        dialog.set_content_width((window.width() * 9 / 10).clamp(360, 960));
        dialog.set_content_height((window.height() * 4 / 5).max(320));
    }
    let heading = adw::WindowTitle::new("", "");
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&heading));
    let back = gtk::Button::from_icon_name("go-previous-symbolic");
    back.set_visible(false);
    let weak = Rc::downgrade(view);
    back.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            let previous = view
                .agent_view
                .borrow()
                .as_ref()
                .and_then(|shown| shown.trail.borrow_mut().pop());
            if let Some(previous) = previous {
                switch(&view, previous);
            }
        }
    });
    header.pack_start(&back);
    let stop = gtk::Button::with_label("Stop agent");
    stop.set_tooltip_text(Some("Stop this agent"));
    stop.add_css_class("destructive-action");
    let weak = Rc::downgrade(view);
    stop.connect_clicked(move |button| {
        if let Some(view) = weak.upgrade() {
            let Some(key) = view
                .agent_view
                .borrow()
                .as_ref()
                .map(|shown| shown.key.borrow().clone())
            else {
                return;
            };
            button.set_sensitive(false);
            button.set_label("Stopping…");
            let stop_agent = view.stop_agent.borrow().clone();
            stop_agent(key.strip_prefix("work:").unwrap_or(&key));
        }
    });
    header.pack_end(&stop);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_start(18);
    body.set_margin_end(18);
    body.set_margin_top(12);
    body.set_margin_bottom(18);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&natural_rows(&body))
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar));
    let weak = Rc::downgrade(view);
    dialog.connect_closed(move |closed| {
        if let Some(view) = weak.upgrade() {
            let mut shown = view.agent_view.borrow_mut();
            if shown.as_ref().is_some_and(|shown| shown.dialog == *closed) {
                shown.take();
            }
        }
    });
    *view.agent_view.borrow_mut() = Some(AgentView {
        key: RefCell::new(key.to_owned()),
        trail: RefCell::default(),
        dialog: dialog.clone(),
        heading,
        back,
        stop,
        body,
        scroller,
        prompt_open: Rc::new(Cell::new(false)),
        open_steps: Rc::default(),
        redraw_pending: Cell::new(false),
    });
    render(view);
    dialog.present(Some(&view.root));
}

/// Shows the agent whose row is `key` in the open view, as one the shown agent started.
fn open_nested(view: &Rc<View>, key: String) {
    if let Some(shown) = view.agent_view.borrow().as_ref() {
        let current = shown.key.borrow().clone();
        shown.trail.borrow_mut().push(current);
    }
    switch(view, key);
}

fn switch(view: &Rc<View>, key: String) {
    if let Some(shown) = view.agent_view.borrow().as_ref() {
        *shown.key.borrow_mut() = key;
        // Stopping was asked for the agent shown before, not this one.
        shown.stop.set_sensitive(true);
        shown.stop.set_label("Stop agent");
        shown.prompt_open.set(false);
        shown.open_steps.borrow_mut().clear();
        shown.scroller.vadjustment().set_value(0.0);
    }
    render(view);
}

/// Shows changes to any of `keys` when the open view shows one of them.
pub(super) fn changed(view: &Rc<View>, keys: &[&str]) {
    let open = view.agent_view.borrow();
    let Some(shown) = open.as_ref() else { return };
    if !keys.contains(&shown.key.borrow().as_str()) || shown.redraw_pending.replace(true) {
        return;
    }
    let weak = Rc::downgrade(view);
    glib::timeout_add_local_once(std::time::Duration::from_millis(32), move || {
        if let Some(view) = weak.upgrade() {
            if view
                .agent_view
                .borrow()
                .as_ref()
                .is_some_and(|shown| shown.redraw_pending.get())
            {
                render(&view);
            }
        }
    });
}

/// The running agent's clock in the view's heading.
pub(super) fn tick(view: &View) {
    let shown = view.agent_view.borrow();
    let Some(shown) = shown.as_ref() else {
        return;
    };
    let turns = view.turns.borrow();
    let key = shown.key.borrow().clone();
    if let Some(row) = find(&turns, &key) {
        heading(shown, row);
    }
}

fn find<'a>(turns: &'a [super::Turn], key: &str) -> Option<&'a WorkRow> {
    turns
        .iter()
        .rev()
        .find_map(|turn| match turn.rows.get(key) {
            Some(Row::Work(row)) => Some(row),
            _ => None,
        })
}

fn heading(shown: &AgentView, row: &WorkRow) {
    let title = &row.work.title;
    shown
        .heading
        .set_title(title.strip_prefix("Agent · ").unwrap_or(title));
    let mut status = vec![agent_state(&row.work).to_owned()];
    let elapsed = row.elapsed();
    if elapsed >= std::time::Duration::from_secs(1) {
        status.push(duration_label(elapsed));
    }
    if let Some(agent) = row.work.agent.as_ref().filter(|agent| agent.tokens > 0) {
        status.push(format!("{} tokens", token_label(agent.tokens)));
    }
    shown.heading.set_subtitle(&status.join(" · "));
    let stoppable = row.work.running
        && row
            .work
            .agent
            .as_ref()
            .is_some_and(|a| a.background || a.stoppable);
    if !stoppable {
        shown.stop.set_sensitive(true);
        shown.stop.set_label("Stop agent");
    }
    shown.stop.set_visible(stoppable);
}

fn render(view: &Rc<View>) {
    let shown = view.agent_view.borrow();
    let Some(shown) = shown.as_ref() else {
        return;
    };
    shown.redraw_pending.set(false);
    let key = shown.key.borrow().clone();
    let turns = view.turns.borrow();
    let Some((turn, row)) = turns
        .iter()
        .rev()
        .find_map(|turn| match turn.rows.get(&key) {
            Some(Row::Work(row)) => Some((turn, row)),
            _ => None,
        })
    else {
        return;
    };
    let (Some(agent), Some(parts)) = (row.work.agent.as_ref(), row.agent.as_ref()) else {
        return;
    };
    heading(shown, row);
    let parent = shown
        .trail
        .borrow()
        .last()
        .and_then(|parent| find(&turns, parent));
    shown.back.set_visible(parent.is_some());
    if let Some(parent) = parent {
        let title = &parent.work.title;
        let tooltip = format!(
            "Back to {}",
            title.strip_prefix("Agent · ").unwrap_or(title)
        );
        shown.back.set_tooltip_text(Some(&tooltip));
        shown
            .back
            .update_property(&[gtk::accessible::Property::Label(&tooltip)]);
    }
    let adjustment = shown.scroller.vadjustment();
    let at_end = adjustment.value() + adjustment.page_size() >= adjustment.upper() - 8.0;
    let value = adjustment.value();
    while let Some(child) = shown.body.first_child() {
        shown.body.remove(&child);
    }

    let mut facts = Vec::new();
    let kind = kind_label(&agent.kind);
    if !kind.is_empty() {
        facts.push(kind);
    }
    if !agent.model.is_empty() {
        facts.push(model_label(&agent.model));
    }
    if agent.tool_uses > 0 {
        let noun = if agent.tool_uses == 1 {
            "tool use"
        } else {
            "tool uses"
        };
        facts.push(format!("{} {noun}", agent.tool_uses));
    }
    if agent.background {
        facts.push("Background".into());
    }
    if !facts.is_empty() {
        let line = label(&facts.join(" · "));
        line.add_css_class("dim-label");
        shown.body.append(&line);
    }
    if !agent.prompt.trim().is_empty() {
        let prompt = expander("Prompt");
        let text = text_label(&agent.prompt.replace('\0', ""));
        text.set_margin_start(12);
        prompt.set_child(Some(&text));
        prompt.set_expanded(shown.prompt_open.get());
        let open = shown.prompt_open.clone();
        prompt.connect_expanded_notify(move |prompt| open.set(prompt.is_expanded()));
        shown.body.append(&prompt);
    }

    let log = parts.log.borrow();
    let mut last_said = None;
    for entry in log.iter() {
        match entry {
            LogEntry::Said { text, .. } => {
                shown
                    .body
                    .append(&markdown::message(&text.replace('\0', ""), &view.base));
                last_said = Some(text.trim());
            }
            LogEntry::Step(key) => {
                let Some(Row::Work(step)) = turn.rows.get(key) else {
                    continue;
                };
                last_said = None;
                // An agent this one started opens in its place, with a way back.
                if step.agent.is_some() {
                    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    let title = label(&step.title());
                    title.set_hexpand(true);
                    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    line.append(&title);
                    let open = gtk::Button::with_label("Open agent");
                    open.set_valign(gtk::Align::Center);
                    let (weak, key) = (Rc::downgrade(view), key.clone());
                    open.connect_clicked(move |_| {
                        if let Some(view) = weak.upgrade() {
                            // The view re-renders, removing this button; let its click end first.
                            let key = key.clone();
                            glib::idle_add_local_once(move || open_nested(&view, key));
                        }
                    });
                    line.append(&open);
                    if step.work.failed {
                        line.add_css_class("error");
                    }
                    shown.body.append(&line);
                    continue;
                }
                let row = expander(&step.title());
                if step.work.failed {
                    row.add_css_class("error");
                }
                let detail = text_label(&step.work.detail.replace('\0', ""));
                detail.add_css_class("monospace");
                detail.set_margin_start(12);
                row.set_child(Some(
                    &gtk::ScrolledWindow::builder()
                        .child(&detail)
                        .max_content_height(240)
                        .propagate_natural_height(true)
                        .hscrollbar_policy(gtk::PolicyType::Never)
                        .build(),
                ));
                row.set_expanded(shown.open_steps.borrow().contains(key));
                let (open, key) = (shown.open_steps.clone(), key.clone());
                row.connect_expanded_notify(move |row| {
                    if row.is_expanded() {
                        open.borrow_mut().insert(key.clone());
                    } else {
                        open.borrow_mut().remove(&key);
                    }
                });
                shown.body.append(&row);
            }
        }
    }

    let report = agent.report.trim();
    let ending = if row.work.running {
        log.is_empty().then_some(("", "No steps yet."))
    } else if agent.stopped {
        Some(("", "Stopped before replying."))
    } else if report.is_empty() {
        Some(("", "Ended without a reply."))
    } else if last_said == Some(report) {
        // Its last words are its reply; they already show above.
        None
    } else if row.work.failed {
        Some(("Failed", report))
    } else {
        Some(("Result", report))
    };
    if let Some((title, text)) = ending {
        if title.is_empty() {
            let note = label(text);
            note.add_css_class("dim-label");
            shown.body.append(&note);
        } else {
            let heading = label(title);
            heading.add_css_class("heading");
            shown.body.append(&heading);
            shown
                .body
                .append(&markdown::message(&text.replace('\0', ""), &view.base));
        }
    }
    glib::idle_add_local_once(move || {
        let end = adjustment.upper() - adjustment.page_size();
        adjustment.set_value(if at_end { end } else { value.min(end) });
    });
}
