// SPDX-License-Identifier: GPL-3.0-or-later
//! How full the agent's context is: a ring and a percentage.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

pub(super) struct ContextGauge {
    pub(super) root: gtk::Box,
    ring: gtk::DrawingArea,
    percent: gtk::Label,
    fraction: Rc<Cell<f64>>,
    usage: Cell<Option<(u64, u64)>>,
    /// The chat's totals so far, shown below the context use.
    session: std::cell::RefCell<Option<String>>,
}

impl ContextGauge {
    pub(super) fn new() -> Self {
        let fraction = Rc::new(Cell::new(0.0));
        let ring = gtk::DrawingArea::new();
        ring.set_content_width(14);
        ring.set_content_height(14);
        ring.set_valign(gtk::Align::Center);
        ring.set_draw_func({
            let fraction = fraction.clone();
            move |area, cr, width, height| {
                let color = area.color();
                let (x, y) = (width as f64 / 2.0, height as f64 / 2.0);
                let radius = x.min(y) - 1.5;
                cr.set_line_width(2.5);
                cr.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    0.25,
                );
                cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
                let start = -std::f64::consts::FRAC_PI_2;
                cr.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    color.alpha().into(),
                );
                cr.arc(
                    x,
                    y,
                    radius,
                    start,
                    start + std::f64::consts::TAU * fraction.get(),
                );
                let _ = cr.stroke();
            }
        });
        let percent = gtk::Label::new(None);
        percent.add_css_class("dim-label");
        percent.add_css_class("numeric");
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        root.set_margin_start(8);
        root.set_valign(gtk::Align::Center);
        root.append(&ring);
        root.append(&percent);
        root.set_visible(false);
        Self {
            root,
            ring,
            percent,
            fraction,
            usage: Cell::new(None),
            session: std::cell::RefCell::new(None),
        }
    }

    pub(super) fn usage(&self) -> Option<(u64, u64)> {
        self.usage.get()
    }

    pub(super) fn set(&self, used: u64, window: u64) {
        self.usage.set(Some((used, window)));
        let fraction = (used as f64 / window.max(1) as f64).clamp(0.0, 1.0);
        self.fraction.set(fraction);
        let text = format!("{}%", (fraction * 100.0).round() as u32);
        self.percent.set_label(&text);
        self.show_detail();
        self.ring.queue_draw();
        self.root.set_visible(true);
    }

    /// Shows the chat's totals, such as tokens and cost so far, below the context use.
    pub(super) fn set_session(&self, session: Option<String>) {
        if *self.session.borrow() != session {
            *self.session.borrow_mut() = session;
            self.show_detail();
        }
    }

    fn show_detail(&self) {
        let Some((used, window)) = self.usage.get() else {
            return;
        };
        let mut detail = format!("Context: {} of {} tokens", tokens(used), tokens(window));
        if let Some(session) = self.session.borrow().as_deref() {
            detail.push('\n');
            detail.push_str(session);
        }
        self.root.set_tooltip_text(Some(&detail));
        self.root
            .update_property(&[gtk::accessible::Property::Label(&format!(
                "{detail}, {}",
                self.percent.label()
            ))]);
    }
}

fn tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{:.0}k", count as f64 / 1_000.0),
        _ => format!("{:.1}M", count as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn token_counts_read_as_short_numbers() {
        assert_eq!(super::tokens(950), "950");
        assert_eq!(super::tokens(40_527), "41k");
        assert_eq!(super::tokens(1_000_000), "1M");
        assert_eq!(super::tokens(1_500_000), "1.5M");
    }
}
