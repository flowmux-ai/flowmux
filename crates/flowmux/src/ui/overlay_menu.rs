// SPDX-License-Identifier: GPL-3.0-or-later
//! Context menu drawn inside the window's own widget tree.
//!
//! GTK popovers are popup surfaces. On X11 hosts (observed on Ubuntu
//! 22.04 Xorg, with both the host toolkit and the GNOME 48 Flatpak
//! runtime) their input grab is unreliable: the menu renders but
//! pointer input reaches its items only intermittently, varying within
//! a single process run. This module sidesteps that whole class of
//! problems by drawing the menu as an ordinary widget inside the
//! toplevel's content `gtk::Overlay`. A capture-phase controller dismisses
//! the menu on outside presses while the underlying widget receives the same
//! press. In-window input routing avoids popup surfaces and pointer grabs.

use gtk::prelude::*;

pub enum MenuItem {
    Action {
        label: &'static str,
        activate: Box<dyn Fn() + 'static>,
    },
    Separator,
}

/// Show a context menu at `(x, y)` in `anchor`'s coordinate space.
///
/// The menu is hosted by the outermost `gtk::Overlay` above `anchor`
/// (the window's content overlay, which also hosts the clipboard
/// toast). If no such overlay exists the menu is dropped with a
/// warning — better no menu than a popover that eats clicks.
pub fn show_at(anchor: &impl IsA<gtk::Widget>, x: f64, y: f64, items: Vec<MenuItem>) {
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for item in items {
        match item {
            MenuItem::Separator => {
                menu.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            MenuItem::Action { label, activate } => {
                let b = gtk::Button::with_label(label);
                b.add_css_class("flat");
                b.set_halign(gtk::Align::Fill);
                b.set_hexpand(true);
                if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                    l.set_xalign(0.0);
                }
                let weak_menu = menu.downgrade();
                b.connect_clicked(move |_| {
                    if let Some(menu) = weak_menu.upgrade() {
                        dismiss(&menu);
                    }
                    activate();
                });
                menu.append(&b);
            }
        }
    }

    show_widget_at(anchor, x, y, &menu);
}

pub(super) fn dismiss(menu: &impl IsA<gtk::Widget>) {
    if let Some(overlay) = menu.parent().and_downcast::<gtk::Overlay>() {
        if let Some(root) = menu.root() {
            if root.focus().is_some_and(|focus| focus.is_ancestor(menu)) {
                root.set_focus(gtk::Widget::NONE);
            }
        }
        overlay.remove_overlay(menu);
    }
}

pub(super) fn show_widget_at(
    anchor: &impl IsA<gtk::Widget>,
    x: f64,
    y: f64,
    menu: &impl IsA<gtk::Widget>,
) {
    let anchor: &gtk::Widget = anchor.upcast_ref();
    let Some(overlay) = host_overlay(anchor) else {
        tracing::warn!("overlay-menu: no host gtk::Overlay ancestor; menu dropped");
        return;
    };
    let Some(window) = overlay.root().and_downcast::<gtk::Window>() else {
        return;
    };
    menu.add_css_class("flowmux-overlay-menu");

    // Translate the click point into overlay coordinates, then clamp
    // the menu fully inside the window — same convention as
    // `popover_pos`: shift up/left by the overflow, never flip.
    let pt = anchor
        .compute_point(&overlay, &gtk::graphene::Point::new(x as f32, y as f32))
        .unwrap_or_else(|| gtk::graphene::Point::new(x as f32, y as f32));
    let (_, nat_w, _, _) = menu.measure(gtk::Orientation::Horizontal, -1);
    let (_, nat_h, _, _) = menu.measure(gtk::Orientation::Vertical, -1);
    // Conservative floor — measure may report 0 before allocation.
    let mw = (nat_w as f32).max(160.0);
    let mh = (nat_h as f32).max(96.0);
    let ow = overlay.width().max(1) as f32;
    let oh = overlay.height().max(1) as f32;
    let mx = pt.x().min(ow - mw).max(0.0);
    let my = pt.y().min(oh - mh).max(0.0);
    if menu.direction() == gtk::TextDirection::Rtl {
        menu.set_halign(gtk::Align::End);
        menu.set_margin_end(mx as i32);
    } else {
        menu.set_halign(gtk::Align::Start);
        menu.set_margin_start(mx as i32);
    }
    menu.set_valign(gtk::Align::Start);
    menu.set_margin_top(my as i32);
    overlay.add_overlay(menu);
    let weak_menu = menu.downgrade();
    let anchor_unmap = std::cell::Cell::new(Some(anchor.connect_unmap(move |_| {
        if let Some(menu) = weak_menu.upgrade() {
            dismiss(&menu);
        }
    })));
    let weak_anchor = anchor.downgrade();
    menu.connect_unmap(move |_| {
        if let (Some(anchor), Some(handler)) = (weak_anchor.upgrade(), anchor_unmap.take()) {
            anchor.disconnect(handler);
        }
    });
    let weak_menu = menu.downgrade();
    super::popover_pos::install_context_menu_dismissal(
        &window,
        menu,
        anchor.downcast_ref::<gtk::Button>(),
        move || {
            if let Some(menu) = weak_menu.upgrade() {
                dismiss(&menu);
            }
        },
    );

    menu.child_focus(gtk::DirectionType::TabForward);
}

/// The outermost `gtk::Overlay` above `widget` — the window content
/// overlay, not any intermediate one (workspace rows are themselves
/// `gtk::Overlay`s for the hover close button).
fn host_overlay(widget: &gtk::Widget) -> Option<gtk::Overlay> {
    let mut found = None;
    let mut cur = widget.parent();
    while let Some(w) = cur {
        if let Ok(o) = w.clone().downcast::<gtk::Overlay>() {
            found = Some(o);
        }
        cur = w.parent();
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[gtk::test]
    async fn dismissed_overlay_menu_releases_widgets_and_action() {
        let window = gtk::Window::new();
        let overlay = gtk::Overlay::new();
        window.set_default_size(400, 300);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let anchor = gtk::Button::with_label("Menu");
        let behind = gtk::Button::with_label("Behind");
        behind.set_vexpand(true);
        content.append(&anchor);
        content.append(&behind);
        overlay.set_child(Some(&content));
        window.set_child(Some(&overlay));
        window.present();
        gtk::glib::timeout_future(std::time::Duration::from_millis(30)).await;
        let controllers = window.observe_controllers();
        let controller_count = controllers.n_items();
        for dismiss_kind in 0..3 {
            let sentinel = Rc::new(std::cell::Cell::new(false));
            let weak_action = Rc::downgrade(&sentinel);
            show_at(
                &anchor,
                0.0,
                0.0,
                vec![MenuItem::Action {
                    label: "Run",
                    activate: Box::new(move || sentinel.set(true)),
                }],
            );
            let menu = overlay.last_child().unwrap();
            let weak_menu = menu.downgrade();
            let button = menu
                .first_child()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            gtk::glib::timeout_future(std::time::Duration::from_millis(30)).await;
            let inside_point = button
                .compute_point(
                    &window,
                    &gtk::graphene::Point::new(
                        button.width() as f32 / 2.0,
                        button.height() as f32 / 2.0,
                    ),
                )
                .unwrap();
            let inside = window
                .pick(
                    f64::from(inside_point.x()),
                    f64::from(inside_point.y()),
                    gtk::PickFlags::DEFAULT,
                )
                .unwrap();
            assert!(inside == *button.upcast_ref::<gtk::Widget>() || inside.is_ancestor(&button));
            let outside_point = behind
                .compute_point(
                    &window,
                    &gtk::graphene::Point::new(10.0, behind.height() as f32 / 2.0),
                )
                .unwrap();
            let (x, y) = (f64::from(outside_point.x()), f64::from(outside_point.y()));
            let outside = window.pick(x, y, gtk::PickFlags::DEFAULT).unwrap();
            assert!(outside == *behind.upcast_ref::<gtk::Widget>() || outside.is_ancestor(&behind));
            assert_eq!(controllers.n_items(), controller_count + 2);
            match dismiss_kind {
                0 => button.emit_clicked(),
                1 => {
                    let key = (0..controllers.n_items())
                        .filter_map(|i| {
                            controllers
                                .item(i)
                                .and_downcast::<gtk::EventControllerKey>()
                        })
                        .find(|c| c.name().as_deref() == Some("flowmux-context-menu-escape"))
                        .unwrap();
                    assert!(key.emit_by_name::<bool>(
                        "key-pressed",
                        &[
                            &gtk::gdk::Key::Escape,
                            &0u32,
                            &gtk::gdk::ModifierType::empty(),
                        ]
                    ));
                }
                _ => {
                    let click = (0..controllers.n_items())
                        .filter_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
                        .find(|c| c.name().as_deref() == Some("flowmux-context-menu-outside-press"))
                        .unwrap();
                    click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
                }
            }
            assert_eq!(weak_action.upgrade().unwrap().get(), dismiss_kind == 0);
            assert!(menu.parent().is_none());
            drop(button);
            drop(menu);
            for _ in 0..40 {
                if weak_menu.upgrade().is_none() && controllers.n_items() == controller_count {
                    break;
                }
                gtk::glib::timeout_future(std::time::Duration::from_millis(25)).await;
            }
            assert!(weak_menu.upgrade().is_none(), "dismissed menu leaked");
            assert!(weak_action.upgrade().is_none(), "dismissed action leaked");
            assert_eq!(controllers.n_items(), controller_count);
        }
        window.close();
    }
}
