// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding words in the conversation: every match is marked, and the current one is scrolled
//! into view.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::{gdk, glib, graphene, pango, prelude::*};

use super::{selection, View};

/// A text widget and the characters `start..end` of it that match.
type Match = (gtk::Widget, i32, i32);

const MATCH: &str = "flowmux-chat-find";
const CURRENT: &str = "flowmux-chat-find-current";

pub(super) struct Find {
    pub bar: gtk::Box,
    entry: gtk::SearchEntry,
    count: gtk::Label,
    view: Weak<View>,
    matches: RefCell<Vec<Match>>,
    current: Cell<usize>,
    /// The next search for newly arrived text.
    refresh: RefCell<Option<glib::SourceId>>,
}

impl Find {
    pub fn new(view: &Rc<View>) -> Rc<Self> {
        let entry = gtk::SearchEntry::new();
        crate::ui::popover_pos::keep_text_menu_clicks(&entry);
        entry.set_placeholder_text(Some("Find in conversation"));
        entry.update_property(&[gtk::accessible::Property::Label("Find in conversation")]);
        entry.set_width_chars(22);
        let count = gtk::Label::new(None);
        count.add_css_class("dim-label");
        count.add_css_class("numeric");
        let button = |icon: &str, tip: &str| {
            let button = gtk::Button::from_icon_name(icon);
            button.add_css_class("flat");
            button.set_tooltip_text(Some(tip));
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            button
        };
        let previous = button("go-up-symbolic", "Previous match");
        let next = button("go-down-symbolic", "Next match");
        let close = button("window-close-symbolic", "Close find");
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("flowmux-chat-find");
        bar.add_css_class("toolbar");
        bar.add_css_class("osd");
        bar.set_halign(gtk::Align::End);
        bar.set_valign(gtk::Align::Start);
        bar.set_margin_top(6);
        bar.set_margin_end(16);
        bar.set_visible(false);
        for widget in [
            entry.upcast_ref::<gtk::Widget>(),
            count.upcast_ref(),
            previous.upcast_ref(),
            next.upcast_ref(),
            close.upcast_ref(),
        ] {
            bar.append(widget);
        }
        let find = Rc::new(Self {
            bar,
            entry,
            count,
            view: Rc::downgrade(view),
            matches: RefCell::default(),
            current: Cell::new(0),
            refresh: RefCell::new(None),
        });
        let weak = Rc::downgrade(&find);
        find.entry.connect_search_changed(move |_| {
            if let Some(find) = weak.upgrade() {
                find.search();
            }
        });
        for (signal, delta) in [("activate", 1), ("next-match", 1), ("previous-match", -1)] {
            let weak = Rc::downgrade(&find);
            find.entry.connect_local(signal, false, move |_| {
                if let Some(find) = weak.upgrade() {
                    find.step(delta);
                }
                None
            });
        }
        // Shift+Enter goes back, as in other find bars.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&find);
        keys.connect_key_pressed(move |_, key, _, state| {
            let back = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && state.contains(gdk::ModifierType::SHIFT_MASK);
            match weak.upgrade().filter(|_| back) {
                Some(find) => {
                    find.step(-1);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        find.entry.add_controller(keys);
        for (button, delta) in [(&previous, -1), (&next, 1)] {
            let weak = Rc::downgrade(&find);
            button.connect_clicked(move |_| {
                if let Some(find) = weak.upgrade() {
                    find.step(delta);
                }
            });
        }
        let weak = Rc::downgrade(&find);
        close.connect_clicked(move |_| {
            if let Some(find) = weak.upgrade() {
                find.close();
            }
        });
        let weak = Rc::downgrade(&find);
        find.entry.connect_stop_search(move |_| {
            if let Some(find) = weak.upgrade() {
                find.close();
            }
        });
        find
    }

    /// Shows the bar with its words selected, and finds them again.
    pub fn open(&self) {
        self.bar.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.search();
    }

    fn close(&self) {
        // A find of newly arrived text still waiting would paint the matches again.
        if let Some(pending) = self.refresh.take() {
            pending.remove();
        }
        self.clear();
        self.bar.set_visible(false);
        if let Some(view) = self.view.upgrade() {
            view.scroller.grab_focus();
        }
    }

    /// Finds the words again in text that arrived, keeping the current match and the
    /// reader's place.
    pub fn refresh_later(self: &Rc<Self>) {
        if !self.has_query() || self.refresh.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let pending = glib::timeout_add_local_once(Duration::from_millis(300), move || {
            let Some(find) = weak.upgrade() else { return };
            find.refresh.take();
            if !find.bar.is_visible() {
                return;
            }
            let Some(view) = find.view.upgrade() else {
                return;
            };
            let current = find.current.get();
            find.clear();
            *find.matches.borrow_mut() = find.collect(&view);
            let count = find.matches.borrow().len();
            find.current.set(current.min(count.saturating_sub(1)));
            find.show(&view, false);
        });
        self.refresh.replace(Some(pending));
    }

    fn collect(&self, view: &View) -> Vec<Match> {
        let query = lower(&self.entry.text());
        let mut leaves = Vec::new();
        selection::collect(view.history.upcast_ref(), &mut leaves);
        let mut matches = Vec::new();
        for leaf in leaves {
            for (start, end) in occurrences(&leaf_text(&leaf), &query) {
                matches.push((leaf.clone(), start, end));
            }
        }
        matches
    }

    pub(super) fn has_query(&self) -> bool {
        self.bar.is_visible() && !self.entry.text().is_empty()
    }

    pub(super) fn search(&self) {
        self.clear();
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let text = self.entry.text();
        let query = lower(&text);
        if query.is_empty() {
            self.count.set_label("");
            return;
        }
        // Earlier turns that hold the words are shown, so their text can be found.
        let words = text.to_lowercase();
        let earliest = view
            .turns
            .borrow()
            .iter()
            .position(|turn| turn.searched().contains(&words));
        if let Some(index) = earliest {
            view.reveal(index);
        }
        unfold(view.history.upcast_ref(), &query);
        let matches = self.collect(&view);
        // The first match from where the reader is.
        let top = view.scroller.vadjustment().value();
        let current = matches
            .iter()
            .position(|found| y_of(&view, found).is_some_and(|y| y >= top))
            .unwrap_or(0);
        *self.matches.borrow_mut() = matches;
        self.current.set(current);
        self.show(&view, true);
    }

    fn step(&self, delta: isize) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let count = self.matches.borrow().len();
        if count == 0 {
            return;
        }
        let current = (self.current.get() as isize + delta).rem_euclid(count as isize);
        self.current.set(current as usize);
        self.show(&view, true);
    }

    /// Marks every match, the current one apart, and with `scroll` brings it into view.
    fn show(&self, view: &View, scroll: bool) {
        let matches = self.matches.borrow();
        let current = self.current.get();
        self.count.set_label(&if matches.is_empty() {
            "No matches".into()
        } else {
            format!("{} of {}", current + 1, matches.len())
        });
        let mut painted: Vec<&gtk::Widget> = Vec::new();
        for (widget, ..) in matches.iter() {
            if painted.contains(&widget) {
                continue;
            }
            painted.push(widget);
            let ranges: Vec<_> = matches
                .iter()
                .enumerate()
                .filter(|(_, found)| found.0 == *widget)
                .map(|(index, found)| (found.1, found.2, index == current))
                .collect();
            paint(widget, &ranges);
        }
        let Some(found) = matches.get(current).filter(|_| scroll) else {
            return;
        };
        // A long code block scrolls inside its own frame; bring the match's line into it.
        if let Some(text) = found.0.downcast_ref::<gtk::TextView>() {
            let place = text.iter_location(&text.buffer().iter_at_offset(found.1));
            if let Some(inner) = text.vadjustment() {
                let top = f64::from(place.y()) - inner.page_size() / 3.0;
                inner.set_value(top.clamp(
                    inner.lower(),
                    (inner.upper() - inner.page_size()).max(inner.lower()),
                ));
            }
        }
        let Some(y) = y_of(view, found) else {
            return;
        };
        let adjustment = view.scroller.vadjustment();
        view.follow.set(false);
        view.latest.set_visible(true);
        let target = (y - adjustment.page_size() / 3.0).clamp(
            adjustment.lower(),
            adjustment.upper() - adjustment.page_size(),
        );
        adjustment.set_value(target);
    }

    fn clear(&self) {
        let mut cleared: Vec<gtk::Widget> = Vec::new();
        for (widget, ..) in self.matches.take() {
            if !cleared.contains(&widget) {
                paint(&widget, &[]);
                cleared.push(widget);
            }
        }
        self.count.set_label("");
    }
}

/// Opens the user's long messages that hold more of the words than the part they show.
fn unfold(widget: &gtk::Widget, query: &[char]) {
    if widget.widget_name() == super::FOLDED {
        let whole = widget.downcast_ref::<gtk::Label>().map(gtk::Label::text);
        let button = widget.next_sibling().and_downcast::<gtk::Button>();
        if let (Some(whole), Some(button)) = (whole, button) {
            let mut leaves = Vec::new();
            if let Some(body) = widget.prev_sibling() {
                selection::collect(&body, &mut leaves);
            }
            let shown: usize = leaves
                .iter()
                .map(|leaf| occurrences(&leaf_text(leaf), query).len())
                .sum();
            if button.label().as_deref() == Some("Show full message")
                && occurrences(&whole, query).len() > shown
            {
                button.emit_clicked();
            }
        }
        return;
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        unfold(&widget, query);
        child = widget.next_sibling();
    }
}

fn leaf_text(widget: &gtk::Widget) -> String {
    match widget.downcast_ref::<gtk::Label>() {
        Some(label) => label.text().into(),
        None => {
            let buffer = widget.downcast_ref::<gtk::TextView>().unwrap().buffer();
            buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .into()
        }
    }
}

/// Where a match's line starts in the conversation, as the scroller's value.
fn y_of(view: &View, (widget, start, _): &Match) -> Option<f64> {
    let y = if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        let text = label.text();
        let byte = text
            .char_indices()
            .nth(*start as usize)
            .map_or(text.len(), |(byte, _)| byte);
        let (_, top) = label.layout_offsets();
        top + label.layout().index_to_pos(byte as i32).y() / pango::SCALE
    } else {
        let text = widget.downcast_ref::<gtk::TextView>().unwrap();
        let place = text.iter_location(&text.buffer().iter_at_offset(*start));
        text.buffer_to_window_coords(gtk::TextWindowType::Widget, 0, place.y())
            .1
    };
    let point = widget.compute_point(&view.history, &graphene::Point::new(0.0, y as f32))?;
    Some(f64::from(point.y()) + f64::from(view.history.margin_top()))
}

fn paint(widget: &gtk::Widget, ranges: &[(i32, i32, bool)]) {
    // Matches are dark text on yellow, the current one on orange, in either theme.
    let color = |current: bool| {
        if current {
            [0xffff, 0x9500, 0x0000]
        } else {
            [0xffff, 0xe000, 0x5000]
        }
    };
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        label.set_attributes(None);
        // Reparsing the markup drops highlights GTK merged into it; see selection.rs.
        if label.uses_markup() {
            let markup = label.label();
            label.set_markup("");
            label.set_markup(&markup);
        }
        if ranges.is_empty() {
            return;
        }
        let text = label.text();
        // Each character's byte offset, read once for all the matches.
        let bytes: Vec<u32> = text.char_indices().map(|(byte, _)| byte as u32).collect();
        let byte = |offset: i32| {
            bytes
                .get(offset as usize)
                .copied()
                .unwrap_or(text.len() as u32)
        };
        let attributes = pango::AttrList::new();
        for &(start, end, current) in ranges {
            let [r, g, b] = color(current);
            for mut attribute in [
                pango::AttrColor::new_background(r, g, b).upcast(),
                pango::AttrColor::new_foreground(0, 0, 0).upcast(),
            ] {
                attribute.set_start_index(byte(start));
                attribute.set_end_index(byte(end));
                attributes.insert(attribute);
            }
        }
        label.set_attributes(Some(&attributes));
    } else {
        let buffer = widget.downcast_ref::<gtk::TextView>().unwrap().buffer();
        for name in [MATCH, CURRENT] {
            if let Some(tag) = buffer.tag_table().lookup(name) {
                buffer.remove_tag(&tag, &buffer.start_iter(), &buffer.end_iter());
            }
        }
        for &(start, end, current) in ranges {
            let name = if current { CURRENT } else { MATCH };
            let tag = buffer.tag_table().lookup(name).or_else(|| {
                let [r, g, b] = color(current).map(|part| f32::from(part) / f32::from(u16::MAX));
                buffer.create_tag(
                    Some(name),
                    &[
                        ("background-rgba", &gdk::RGBA::new(r, g, b, 1.0)),
                        ("foreground-rgba", &gdk::RGBA::BLACK),
                    ],
                )
            });
            if let Some(tag) = tag {
                if current {
                    // The current match draws above the others.
                    tag.set_priority(buffer.tag_table().size() - 1);
                }
                buffer.apply_tag(
                    &tag,
                    &buffer.iter_at_offset(start),
                    &buffer.iter_at_offset(end),
                );
            }
        }
    }
}

/// Characters lowercased one for one, so offsets stay those of the text.
fn lower(text: &str) -> Vec<char> {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

/// The character ranges of `text` that match `query`, ignoring case, without overlaps.
fn occurrences(text: &str, query: &[char]) -> Vec<(i32, i32)> {
    let text = lower(text);
    let mut found = Vec::new();
    let mut at = 0;
    while !query.is_empty() && at + query.len() <= text.len() {
        if text[at..at + query.len()] == *query {
            found.push((at as i32, (at + query.len()) as i32));
            at += query.len();
        } else {
            at += 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_ignore_case_and_count_characters() {
        assert_eq!(
            occurrences("Apple, apple, APPLE", &lower("apple")),
            [(0, 5), (7, 12), (14, 19)]
        );
        // Offsets count characters, not bytes.
        assert_eq!(
            occurrences("한글 apple 한글", &lower("한글")),
            [(0, 2), (9, 11)]
        );
        assert_eq!(occurrences("aaaa", &lower("aa")), [(0, 2), (2, 4)]);
        assert!(occurrences("apple", &[]).is_empty());
    }
}
