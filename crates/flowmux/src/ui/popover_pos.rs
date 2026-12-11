// SPDX-License-Identifier: GPL-3.0-or-later
//! Position a context-menu Popover at the click point, shifting its anchor
//! up or left when the measured size would overflow the window.
//!
//! The pointing rectangle encodes horizontal placement. `set_position(Bottom)`
//! requests placement below it, and `set_halign(Fill)` resets prior alignment.

use gtk::prelude::*;
use gtk::{glib, graphene};

/// GTK's autohide grab can consume the first press outside the popup.
pub fn set_menu_popover(button: &gtk::MenuButton, popover: &gtk::Popover) {
    keep_outside_presses(popover, true);
    button.set_popover(Some(popover));
    button.connect_unmap(|button| button.popdown());
    let weak = button.downgrade();
    popover.connect_show(move |_| {
        if let Some(button) = weak.upgrade() {
            if let Some(root) = button.root() {
                close_other_menus(root.upcast_ref(), &button);
            }
        }
    });
}

// Keyboard opening has no outside press to dismiss the preceding menu.
fn close_other_menus(widget: &gtk::Widget, opening: &gtk::MenuButton) {
    if widget == opening.upcast_ref::<gtk::Widget>() {
        return;
    }
    if let Some(menu) = widget.downcast_ref::<gtk::MenuButton>() {
        if !opening.is_ancestor(menu) {
            menu.popdown();
            return;
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        close_other_menus(&widget, opening);
    }
}

/// Dismiss from a capture controller while letting the original press continue.
pub(super) fn keep_outside_presses(popover: &impl IsA<gtk::Popover>, toggle: bool) {
    use std::{cell::RefCell, rc::Rc};

    let popover = popover.as_ref();
    popover.set_autohide(false);
    let installed = Rc::new(RefCell::new(None));
    let mapped = installed.clone();
    popover.connect_map(move |popover| {
        let Some(window) = popover.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let previous_focus = gtk::prelude::RootExt::focus(&window).map(|focus| focus.downgrade());
        let events = gtk::EventControllerLegacy::new();
        events.set_propagation_phase(gtk::PropagationPhase::Capture);
        events.set_propagation_limit(gtk::PropagationLimit::None);
        let weak = popover.downgrade();
        let last_motion = RefCell::new(None::<gtk::gdk::Event>);
        events.connect_event(move |events, event| {
            let Some(popover) = weak.upgrade().filter(|p| p.is_mapped()) else {
                return glib::Propagation::Proceed;
            };
            // Without a grab, GTK 4.14 X11 can synthesize window motion while
            // the pointer is on the popup (any relayout, e.g. row hover, does it).
            // That makes the widget under the popup the click target; repeat the
            // popup's last real motion to give the pointer back to its row.
            // Ignore motions from nested popovers and re-entrant redelivery so
            // stacked popovers cannot bounce events back and forth until stack overflow.
            if !is_redelivering_motion()
                && matches!(
                    event.event_type(),
                    gtk::gdk::EventType::MotionNotify | gtk::gdk::EventType::EnterNotify
                )
            {
                if event.surface() == popover.surface() {
                    *last_motion.borrow_mut() = Some(event.clone());
                } else if is_ancestor_surface(&popover, event)
                    && !pointer_over_nested_popover(&popover, event)
                    && pointer_over_popover(&popover, event)
                {
                    let last = last_motion.borrow().clone();
                    if let Some(last) = last.filter(|last| last.surface() == popover.surface()) {
                        redeliver(&last);
                    }
                }
            }
            match event.event_type() {
                gtk::gdk::EventType::ButtonPress | gtk::gdk::EventType::TouchBegin => {
                    if event_target(event).is_some_and(|target| {
                        !inside(&target, popover.upcast_ref())
                            && !(toggle
                                && popover
                                    .parent()
                                    .is_some_and(|anchor| inside(&target, &anchor)))
                    }) {
                        popover.popdown();
                    }
                }
                gtk::gdk::EventType::KeyPress
                    if event
                        .downcast_ref::<gtk::gdk::KeyEvent>()
                        .is_some_and(|key| key.keyval() == gtk::gdk::Key::Escape) =>
                {
                    let focus = events
                        .widget()
                        .and_downcast::<gtk::Window>()
                        .and_then(|window| gtk::prelude::RootExt::focus(&window));
                    if focus
                        .and_then(|focus| focus.ancestor(gtk::Popover::static_type()))
                        .is_none_or(|menu| menu == *popover.upcast_ref::<gtk::Widget>())
                    {
                        popover.popdown();
                        if let Some(previous) =
                            previous_focus.as_ref().and_then(|focus| focus.upgrade())
                        {
                            previous.grab_focus();
                        }
                        return glib::Propagation::Stop;
                    }
                }
                _ => {}
            }
            glib::Propagation::Proceed
        });
        window.add_controller(events.clone());
        let weak = popover.downgrade();
        let deactivate = window.connect_is_active_notify(move |window| {
            if !window.is_active() {
                let window = window.downgrade();
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if window.upgrade().is_some_and(|window| !window.is_active()) {
                        if let Some(popover) = weak.upgrade() {
                            popover.popdown();
                        }
                    }
                });
            }
        });
        *mapped.borrow_mut() = Some((window.downgrade(), events, deactivate));
    });
    // Native autohide normally puts keyboard focus in the menu when it opens.
    popover.connect_show(|popover| {
        popover.child_focus(gtk::DirectionType::TabForward);
    });
    popover.connect_unmap(move |popover| {
        if let Some((window, events, deactivate)) = installed.borrow_mut().take() {
            events.set_propagation_phase(gtk::PropagationPhase::None);
            if let Some(window) = window.upgrade() {
                window.disconnect(deactivate);
                // GTK may be iterating the window's controllers for this press.
                glib::idle_add_local_once(move || window.remove_controller(&events));
            }
        }
        if popover.is_visible() {
            popover.popdown();
        }
    });
}

thread_local! {
    static REDELIVERING_MOTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn is_redelivering_motion() -> bool {
    REDELIVERING_MOTION.with(std::cell::Cell::get)
}

fn is_ancestor_surface(popover: &gtk::Popover, event: &gtk::gdk::Event) -> bool {
    let Some(surface) = event.surface() else {
        return false;
    };
    let Some(native) = gtk::Native::for_surface(&surface) else {
        return false;
    };
    native
        .dynamic_cast::<gtk::Widget>()
        .is_ok_and(|widget| popover.is_ancestor(&widget))
}

fn pointer_over_nested_popover(popover: &gtk::Popover, event: &gtk::gdk::Event) -> bool {
    fn walk(widget: &gtk::Widget, event: &gtk::gdk::Event) -> bool {
        let mut child = widget.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            if !current.is_mapped() {
                continue;
            }
            if let Some(nested) = current.downcast_ref::<gtk::Popover>() {
                if pointer_over_popover(nested, event) {
                    return true;
                }
            }
            if walk(&current, event) {
                return true;
            }
        }
        false
    }
    walk(popover.upcast_ref(), event)
}

fn pointer_over_popover(popover: &gtk::Popover, event: &gtk::gdk::Event) -> bool {
    let (Some(surface), Some(device)) = (popover.surface(), event.device()) else {
        return false;
    };
    surface.device_position(&device).is_some_and(|(x, y, _)| {
        let (dx, dy) = popover.surface_transform();
        popover
            .pick(x - dx, y - dy, gtk::PickFlags::DEFAULT)
            .is_some_and(|target| target != *popover.upcast_ref::<gtk::Widget>())
    })
}

/// Dispatch an event again through its surface, as GDK delivered it.
fn redeliver(event: &gtk::gdk::Event) {
    use gtk::glib::translate::ToGlibPtr;
    if REDELIVERING_MOTION.with(|flag| flag.replace(true)) {
        return;
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REDELIVERING_MOTION.with(|flag| flag.set(false));
        }
    }
    let _reset = Reset;
    let Some(surface) = event.surface() else {
        return;
    };
    let mut handled = gtk::glib::ffi::GFALSE;
    // SAFETY: GdkSurface::event takes one GdkEvent and returns a gboolean.
    unsafe {
        gtk::glib::gobject_ffi::g_signal_emit_by_name(
            surface.as_ptr().cast(),
            c"event".as_ptr(),
            ToGlibPtr::<*mut gtk::gdk::ffi::GdkEvent>::to_glib_none(event).0,
            &mut handled,
        );
    }
}

fn inside(target: &gtk::Widget, container: &gtk::Widget) -> bool {
    target == container || target.is_ancestor(container)
}

fn event_target(event: &gtk::gdk::Event) -> Option<gtk::Widget> {
    // Each nested popover has its own native surface and coordinate origin.
    let native = gtk::Native::for_surface(&event.surface()?)?;
    let (x, y) = event.position()?;
    let (dx, dy) = native.surface_transform();
    let widget = native.dynamic_cast::<gtk::Widget>().ok()?;
    Some(
        widget
            .pick(x - dx, y - dy, gtk::PickFlags::DEFAULT)
            .unwrap_or(widget),
    )
}

/// Keep GTK's own context menu, including its editing/link actions and keyboard entry.
/// GTK parents it synchronously before showing it for the first time.
pub(super) fn keep_text_menu_clicks(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.as_ref();
    let delegate = widget
        .dynamic_cast_ref::<gtk::Editable>()
        .and_then(|editable| editable.delegate())
        .and_then(|delegate| delegate.dynamic_cast::<gtk::Widget>().ok());
    let widget = delegate.as_ref().unwrap_or(widget);
    let children = widget.observe_children();
    for index in 0..children.n_items() {
        if let Some(menu) = children.item(index).and_downcast::<gtk::PopoverMenu>() {
            keep_outside_presses(&menu, false);
        }
    }
    children.connect_items_changed(|children, start, _, added| {
        for index in start..start + added {
            if let Some(menu) = children.item(index).and_downcast::<gtk::PopoverMenu>() {
                keep_outside_presses(&menu, false);
            }
        }
    });
    widget.connect_destroy(move |_| {
        let _keep_alive = &children;
    });
}

/// Keep dropdowns nonmodal and release the hidden list's native surface. On
/// GTK 4.14 a queued synthetic motion can otherwise retarget the next click.
pub fn configure_dropdown(dropdown: &gtk::DropDown) {
    fn search_entry(widget: gtk::Widget) -> Option<gtk::SearchEntry> {
        match widget.downcast::<gtk::SearchEntry>() {
            Ok(entry) => Some(entry),
            Err(widget) => {
                std::iter::successors(widget.first_child(), |child| child.next_sibling())
                    .find_map(search_entry)
            }
        }
    }

    let mut child = dropdown.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(popover) = widget.downcast::<gtk::Popover>() {
            keep_outside_presses(&popover, true);
            if let Some(search) = popover.child().and_then(search_entry) {
                keep_text_menu_clicks(&search);
            }
            popover.connect_closed(|popover| {
                let popover = popover.downgrade();
                // After the closing click is handled, before the next frame.
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    if let Some(popover) = popover.upgrade().filter(|p| !p.is_visible()) {
                        gtk::prelude::WidgetExt::unrealize(&popover);
                    }
                    glib::ControlFlow::Break
                });
            });
        }
    }
}

/// Detach a one-shot menu after GTK finishes hiding it. Clear its focus
/// first: GTK 4.14 defers focus movement until after paint, and hiding then
/// unparenting a focused widget can overwrite (and leak) that pending reference.
pub fn unparent_after_close(popover: &gtk::Popover) {
    if let Some(root) = popover.root() {
        if root.focus().is_some_and(|focus| focus.is_ancestor(popover)) {
            root.set_focus(gtk::Widget::NONE);
        }
    }
    let popover = popover.clone();
    gtk::glib::idle_add_local_once(move || {
        popover.unparent();
    });
}

/// One-shot context menus leave the underlying widget in the event path.
pub(super) fn install_context_menu_dismissal(
    window: &gtk::Window,
    menu: &impl IsA<gtk::Widget>,
    toggle: Option<&gtk::Button>,
    dismiss: impl Fn() + 'static,
) {
    let dismiss = std::rc::Rc::new(dismiss);
    let click = gtk::GestureClick::new();
    click.set_name(Some("flowmux-context-menu-outside-press"));
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak_menu = menu.as_ref().downgrade();
    let toggle = toggle.map(|button| button.downgrade());
    let outside = dismiss.clone();
    click.connect_pressed(move |click, _, x, y| {
        let (Some(window), Some(menu)) = (
            click.widget().and_downcast::<gtk::Window>(),
            weak_menu.upgrade(),
        ) else {
            return;
        };
        if !menu.is_mapped() {
            return;
        }
        // A press in a native popup cannot be picked in the window surface.
        if click
            .current_event()
            .and_then(|event| event.surface())
            .is_some_and(|surface| window.surface().as_ref() != Some(&surface))
        {
            return;
        }
        let target = window.pick(x, y, gtk::PickFlags::DEFAULT);
        if target
            .as_ref()
            .is_some_and(|t| *t == menu || t.is_ancestor(&menu))
        {
            return;
        }
        if toggle
            .as_ref()
            .and_then(|button| button.upgrade())
            .is_some_and(|button| {
                target.as_ref().is_some_and(|t| {
                    *t == *button.upcast_ref::<gtk::Widget>() || t.is_ancestor(&button)
                })
            })
        {
            // The creation button itself toggles the menu closed.
            click.set_state(gtk::EventSequenceState::Claimed);
        }
        outside();
    });
    window.add_controller(click.clone());

    let key = gtk::EventControllerKey::new();
    key.set_name(Some("flowmux-context-menu-escape"));
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let previous_focus = gtk::prelude::RootExt::focus(window).map(|widget| widget.downgrade());
    let escape = dismiss.clone();
    let weak_menu = menu.as_ref().downgrade();
    key.connect_key_pressed(move |_, keyval, _, _| {
        if keyval != gtk::gdk::Key::Escape || !weak_menu.upgrade().is_some_and(|m| m.is_mapped()) {
            return gtk::glib::Propagation::Proceed;
        }
        escape();
        if let Some(previous) = previous_focus.as_ref().and_then(|widget| widget.upgrade()) {
            previous.grab_focus();
        }
        gtk::glib::Propagation::Stop
    });
    window.add_controller(key.clone());

    let weak_menu = menu.as_ref().downgrade();
    let deactivate = window.connect_is_active_notify(move |window| {
        if !window.is_active() {
            let window = window.downgrade();
            let menu = weak_menu.clone();
            let dismiss = dismiss.clone();
            gtk::glib::idle_add_local_once(move || {
                if window.upgrade().is_some_and(|w| !w.is_active())
                    && menu.upgrade().is_some_and(|m| m.is_mapped())
                {
                    dismiss();
                }
            });
        }
    });
    let window = window.downgrade();
    let deactivate = std::cell::Cell::new(Some(deactivate));
    menu.connect_unmap(move |_| {
        if let (Some(window), Some(deactivate)) = (window.upgrade(), deactivate.take()) {
            window.disconnect(deactivate);
            let click = click.clone();
            let key = key.clone();
            // GTK may still be iterating the window controllers for this event.
            glib::idle_add_local_once(move || {
                window.remove_controller(&click);
                window.remove_controller(&key);
            });
        }
    });
}

pub fn popup_at_click(popover: &gtk::Popover, parent: &impl IsA<gtk::Widget>, x: f64, y: f64) {
    keep_outside_presses(popover, false);
    popover.set_parent(parent);
    anchor_at_click(popover, parent, x, y);
    popover.connect_closed(unparent_after_close);
    popover.popup();
}

pub fn anchor_at_click(popover: &gtk::Popover, parent: &impl IsA<gtk::Widget>, x: f64, y: f64) {
    let parent_widget: &gtk::Widget = parent.upcast_ref();

    let toplevel = parent_widget
        .root()
        .and_then(|r| r.dynamic_cast::<gtk::Window>().ok());
    let (ww, wh) = toplevel
        .as_ref()
        .map(|w| (w.width().max(1) as f32, w.height().max(1) as f32))
        .unwrap_or((1280.0, 800.0));

    let click_in_win = toplevel
        .as_ref()
        .and_then(|w| {
            let widget: &gtk::Widget = w.upcast_ref();
            parent_widget.compute_point(widget, &graphene::Point::new(x as f32, y as f32))
        })
        .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));

    let (_, nat_w, _, _) = popover.measure(gtk::Orientation::Horizontal, -1);
    let (_, nat_h, _, _) = popover.measure(gtk::Orientation::Vertical, -1);
    // Conservative floor — measure may report 0 for popovers that
    // haven't been allocated yet; small enough to be a no-op clamp
    // when the popover is in fact larger.
    let mw = (nat_w as f32).max(160.0);
    let mh = (nat_h as f32).max(96.0);

    let cx = click_in_win.x();
    let cy = click_in_win.y();
    let mut ax = cx;
    let mut ay = cy;
    if ax + mw > ww {
        ax = (ww - mw).max(0.0);
    }
    if ay + mh > wh {
        ay = (wh - mh).max(0.0);
    }

    let anchor_in_parent = toplevel
        .as_ref()
        .and_then(|w| {
            let widget: &gtk::Widget = w.upcast_ref();
            widget.compute_point(parent_widget, &graphene::Point::new(ax, ay))
        })
        .unwrap_or_else(|| graphene::Point::new(ax, ay));

    // 1×1 rect whose center is mw/2 right of the desired anchor —
    // the popover, centered horizontally on the rect, then sits with
    // its left edge exactly at the anchor.
    let rect_cx = (anchor_in_parent.x() + mw / 2.0) as i32;
    let rect_y = anchor_in_parent.y() as i32 - 1;
    let rect = gtk::gdk::Rectangle::new(rect_cx, rect_y, 1, 1);
    popover.set_pointing_to(Some(&rect));
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_halign(gtk::Align::Fill); // reset any prior halign
}

#[cfg(test)]
pub(crate) async fn menu_toggle_smoke() {
    use std::{cell::Cell, rc::Rc, time::Duration};
    async fn ready(mut predicate: impl FnMut() -> bool) {
        gtk::glib::future_with_timeout(Duration::from_secs(10), async {
            while !predicate() {
                gtk::glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("menu state did not settle");
    }
    let window = gtk::Window::builder()
        .default_width(500)
        .default_height(300)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let menu = gtk::MenuButton::builder().label("Toggle menu").build();
    let popover = gtk::Popover::new();
    let item = gtk::Button::with_label("Item");
    popover.set_child(Some(&item));
    set_menu_popover(&menu, &popover);
    let other_menu = gtk::MenuButton::builder().label("Other menu").build();
    let other_popup = gtk::Popover::new();
    other_popup.set_child(Some(&gtk::Label::new(Some("Other item"))));
    set_menu_popover(&other_menu, &other_popup);
    let entry = gtk::Entry::new();
    content.append(&other_menu);
    content.append(&menu);
    content.append(&entry);
    window.set_child(Some(&content));
    window.present();
    ready(|| menu.is_mapped() && menu.width() > 0).await;
    let count = window.observe_controllers().n_items();
    let opens = Rc::new(Cell::new(0));
    let observed = opens.clone();
    popover.connect_show(move |_| observed.set(observed.get() + 1));
    let button = menu
        .first_child()
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    for expected in 1..=4 {
        button.emit_clicked();
        ready(|| popover.is_mapped() && popover.width() > 0 && popover.height() > 0).await;
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert!(menu.is_active());
        button.emit_clicked();
        ready(|| !popover.is_mapped()).await;
        // Synthetic signals bypass the normal event/frame cadence. Let the
        // native popup finish unmapping before opening its surface again.
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        assert!(!menu.is_active());
        assert_eq!(opens.get(), expected, "closing must not reopen the popup");
    }
    // Unmap/remap must detach and install exactly one window controller.
    for _ in 0..3 {
        menu.popup();
        ready(|| popover.is_mapped() && popover.width() > 0 && popover.height() > 0).await;
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        menu.set_visible(false);
        assert!(!menu.is_active());
        ready(|| window.observe_controllers().n_items() == count).await;
        gtk::glib::timeout_future(Duration::from_millis(50)).await;
        menu.set_visible(true);
        ready(|| menu.is_mapped()).await;
        assert_eq!(window.observe_controllers().n_items(), count);
    }
    menu.popup();
    ready(|| popover.is_mapped()).await;
    gtk::glib::timeout_future(Duration::from_millis(50)).await;
    other_menu.popup();
    ready(|| other_popup.is_mapped()).await;
    assert!(
        !menu.is_active(),
        "keyboard opening must dismiss the previous menu"
    );
    other_menu.popdown();
    gtk::glib::timeout_future(Duration::from_millis(50)).await;
    window.destroy();
    println!("MENU_BUTTON_TOGGLE_DISMISS_REMAP_OK");
}

#[cfg(all(test, not(target_os = "macos")))]
#[gtk::test]
async fn menu_buttons_toggle_without_reopening_or_retaining_controllers() {
    menu_toggle_smoke().await;
}

#[cfg(all(test, not(target_os = "macos")))]
#[gtk::test]
async fn a_closed_drop_down_list_releases_its_popup_surface() {
    use std::time::Duration;
    async fn ready(predicate: impl Fn() -> bool) {
        gtk::glib::future_with_timeout(Duration::from_secs(10), async {
            while !predicate() {
                gtk::glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("list state did not settle");
    }
    let dropdown = gtk::DropDown::from_strings(&["One", "Two"]);
    configure_dropdown(&dropdown);
    let window = gtk::Window::builder().child(&dropdown).build();
    window.present();
    let popover = std::iter::successors(dropdown.first_child(), |w| w.next_sibling())
        .find_map(|w| w.downcast::<gtk::Popover>().ok())
        .unwrap();
    for _ in 0..2 {
        popover.popup();
        ready(|| popover.is_mapped()).await;
        popover.popdown();
        ready(|| !popover.is_realized()).await;
    }
    window.destroy();
}

#[cfg(all(test, not(target_os = "macos")))]
#[gtk::test]
async fn nested_menu_popovers_keep_surface_ancestry_and_release_controllers() {
    use std::time::Duration;
    async fn ready(predicate: impl Fn() -> bool) {
        gtk::glib::future_with_timeout(Duration::from_secs(10), async {
            while !predicate() {
                gtk::glib::timeout_future(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("nested menu state did not settle");
    }
    let outer_button = gtk::MenuButton::builder().label("Notifications").build();
    let outer_popover = gtk::Popover::new();
    let inner_button = gtk::MenuButton::builder().label("Actions").build();
    let inner_popover = gtk::Popover::new();
    let delete_btn = gtk::Button::with_label("Delete all notifications");
    inner_popover.set_child(Some(&delete_btn));
    set_menu_popover(&inner_button, &inner_popover);
    outer_popover.set_child(Some(&inner_button));
    set_menu_popover(&outer_button, &outer_popover);
    let window = gtk::Window::builder()
        .default_width(500)
        .default_height(300)
        .child(&outer_button)
        .build();
    window.present();
    ready(|| outer_button.is_mapped()).await;
    let base_controllers = window.observe_controllers().n_items();

    outer_button.popup();
    ready(|| outer_popover.is_mapped()).await;
    inner_button.popup();
    ready(|| inner_popover.is_mapped()).await;

    assert!(outer_popover.is_mapped());
    assert!(inner_popover.is_mapped());
    assert!(outer_popover.is_ancestor(&window));
    assert!(inner_popover.is_ancestor(&window));
    assert!(inner_popover.is_ancestor(&outer_popover));
    assert!(!outer_popover.is_ancestor(&inner_popover));

    assert!(!is_redelivering_motion());
    REDELIVERING_MOTION.with(|flag| flag.set(true));
    assert!(is_redelivering_motion());
    REDELIVERING_MOTION.with(|flag| flag.set(false));

    inner_button.popdown();
    ready(|| !inner_popover.is_mapped()).await;
    outer_button.popdown();
    ready(|| !outer_popover.is_mapped()).await;
    ready(|| window.observe_controllers().n_items() == base_controllers).await;
    window.destroy();
}
