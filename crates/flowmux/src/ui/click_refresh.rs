// SPDX-License-Identifier: GPL-3.0-or-later

use gtk::prelude::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

/// A pointer resting this long counts as parked rather than aiming at a row.
// ponytail: fixed cap also covers macOS crossing events that never report leave.
const AIM_IDLE: Duration = Duration::from_secs(3);

/// Keep the target of an in-progress click in place until GTK delivers release,
/// and keep rows from moving under a pointer that is aiming at them.
pub(super) struct ClickRefresh {
    click: gtk::GestureClick,
    /// Last pointer motion inside the widget; `None` once it leaves or when
    /// the widget does not track aiming.
    motion: Rc<Cell<Option<Instant>>>,
    pending: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
    flushing: Rc<Cell<bool>>,
}

impl ClickRefresh {
    pub(super) fn new(widget: &impl IsA<gtk::Widget>) -> Self {
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        widget.add_controller(click.clone());
        Self {
            click,
            motion: Rc::new(Cell::new(None)),
            pending: Rc::new(RefCell::new(None)),
            flushing: Rc::new(Cell::new(false)),
        }
    }

    /// Also hold refreshes while the pointer moves over `widget`, for lists
    /// whose rows change height.
    pub(super) fn tracking_aim(widget: &impl IsA<gtk::Widget>) -> Self {
        let this = Self::new(widget);
        let motion = this.motion.clone();
        let pointer = gtk::EventControllerMotion::new();
        let seen = motion.clone();
        pointer.connect_enter(move |_, _, _| seen.set(Some(Instant::now())));
        let seen = motion.clone();
        pointer.connect_motion(move |_, _, _| seen.set(Some(Instant::now())));
        let seen = motion.clone();
        pointer.connect_leave(move |_| seen.set(None));
        widget.add_controller(pointer);
        this
    }

    pub(super) fn is_pressed(&self) -> bool {
        self.click.is_active()
    }

    /// The pointer is over the widget and has moved recently.
    pub(super) fn is_aiming(&self) -> bool {
        aiming(&self.motion)
    }

    /// Run `refresh` once no click is held and no pointer is aiming.
    pub(super) fn replace_pending(&self, refresh: impl FnOnce() + 'static) {
        self.pending.replace(Some(Box::new(refresh)));
        if self.flushing.replace(true) {
            return;
        }
        let click = self.click.downgrade();
        let motion = self.motion.clone();
        let pending = self.pending.clone();
        let flushing = self.flushing.clone();
        gtk::glib::timeout_add_local(Duration::from_millis(50), move || {
            let Some(click) = click.upgrade() else {
                flushing.set(false);
                return gtk::glib::ControlFlow::Break;
            };
            if click.is_active() || aiming(&motion) {
                return gtk::glib::ControlFlow::Continue;
            }
            flushing.set(false);
            let refresh = pending.borrow_mut().take();
            if let Some(refresh) = refresh {
                refresh();
            }
            gtk::glib::ControlFlow::Break
        });
    }

    pub(super) fn clear_pending(&self) {
        self.pending.borrow_mut().take();
    }
}

fn aiming(motion: &Cell<Option<Instant>>) -> bool {
    motion.get().is_some_and(|at| at.elapsed() < AIM_IDLE)
}
