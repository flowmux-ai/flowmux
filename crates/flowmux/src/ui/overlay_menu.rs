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
use std::rc::Rc;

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
    let anchor: &gtk::Widget = anchor.upcast_ref();
    let Some(overlay) = host_overlay(anchor) else {
        tracing::warn!("overlay-menu: no host gtk::Overlay ancestor; menu dropped");
        return;
    };
    let Some(window) = overlay.root().and_downcast::<gtk::Window>() else {
        return;
    };

    let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
    menu.add_css_class("flowmux-overlay-menu");

    let dismiss: Rc<dyn Fn()> = {
        let overlay = overlay.downgrade();
        let menu = menu.downgrade();
        Rc::new(move || {
            if let (Some(overlay), Some(menu)) = (overlay.upgrade(), menu.upgrade()) {
                if menu.parent().is_some() {
                    overlay.remove_overlay(&menu);
                }
            }
        })
    };

    let mut first_button: Option<gtk::Button> = None;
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
                let dismiss = dismiss.clone();
                b.connect_clicked(move |_| {
                    dismiss();
                    activate();
                });
                if first_button.is_none() {
                    first_button = Some(b.clone());
                }
                menu.append(&b);
            }
        }
    }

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
    overlay.add_overlay(&menu);
    super::popover_pos::install_context_menu_dismissal(
        &window,
        &menu,
        anchor.downcast_ref::<gtk::Button>(),
        move || dismiss(),
    );

    // Focus the first item so Escape and arrow-key navigation work
    // immediately; in-window focus is reliable everywhere.
    if let Some(b) = first_button {
        b.grab_focus();
    }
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
            let inside = overlay.pick(10.0, 10.0, gtk::PickFlags::DEFAULT).unwrap();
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
            assert_eq!(controllers.n_items(), controller_count);
            drop(button);
            drop(menu);
            for _ in 0..40 {
                if weak_menu.upgrade().is_none() {
                    break;
                }
                gtk::glib::timeout_future(std::time::Duration::from_millis(25)).await;
            }
            assert!(weak_menu.upgrade().is_none(), "dismissed menu leaked");
            assert!(weak_action.upgrade().is_none(), "dismissed action leaked");
        }
        window.close();
    }
}
