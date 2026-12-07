// SPDX-License-Identifier: GPL-3.0-or-later

use gtk::prelude::*;
use std::{cell::RefCell, rc::Rc};

/// Keep the target of an in-progress click in place until GTK delivers release.
pub(super) struct ClickRefresh {
    click: gtk::GestureClick,
    pending: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
}

impl ClickRefresh {
    pub(super) fn new(widget: &impl IsA<gtk::Widget>) -> Self {
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let pending = Rc::new(RefCell::new(None::<Box<dyn FnOnce()>>));
        let run_pending = {
            let pending = pending.clone();
            move |click: &gtk::GestureClick, _: Option<&gtk::gdk::EventSequence>| {
                if pending.borrow().is_none() {
                    return;
                }
                let click = click.downgrade();
                let pending = pending.clone();
                gtk::glib::idle_add_local_once(move || {
                    if !click.upgrade().is_some_and(|click| click.is_active()) {
                        let refresh = pending.borrow_mut().take();
                        if let Some(refresh) = refresh {
                            refresh();
                        }
                    }
                });
            }
        };
        click.connect_end(run_pending.clone());
        click.connect_cancel(run_pending);
        widget.add_controller(click.clone());
        Self { click, pending }
    }

    pub(super) fn is_pressed(&self) -> bool {
        self.click.is_active()
    }

    pub(super) fn replace_pending(&self, refresh: impl FnOnce() + 'static) {
        self.pending.replace(Some(Box::new(refresh)));
    }

    pub(super) fn clear_pending(&self) {
        self.pending.borrow_mut().take();
    }
}
