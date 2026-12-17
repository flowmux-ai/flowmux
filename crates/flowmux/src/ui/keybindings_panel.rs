// SPDX-License-Identifier: GPL-3.0-or-later
//! Keybindings tab inside the options dialog.
//!
//! Lists every editable [`ActionId`] with its currently bound
//! accelerators and lets the user edit, capture, unbind, or reset each
//! one. Every committed edit updates the shared overrides and immediately
//! asks the parent options dialog to persist and install the new bindings.
//!
//! Layout:
//!
//! * [Immediate-apply hint label]
//! * Scrollable [`gtk::ListBox`] grouped logically (pane / workspace /
//!   tabs / clipboard / window).
//! * "Reset all keybindings to defaults" footer button.
//!
//! Each row is an [`adw::ActionRow`] with the action label, a current
//! accel chip, and an Edit button. The edit dialog accepts a
//! comma-separated list of accel strings, plus a Capture button that
//! listens for one key press and writes the formatted accel back into
//! the entry.

use adw::prelude::*;
use flowmux_config::keybindings::{default_accels, ActionId, KeybindingOverrides};
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

/// Shared editable state passed in by the parent dialog.
pub type SharedOverrides = Rc<RefCell<KeybindingOverrides>>;

/// Build the keybindings tab widget.
///
pub fn build(state: SharedOverrides, on_change: Rc<dyn Fn()>) -> gtk::Box {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 8);
    outer.set_margin_top(16);
    outer.set_margin_bottom(16);
    outer.set_margin_start(20);
    outer.set_margin_end(20);

    let hint = gtk::Label::new(Some(
        "Changes take effect immediately. Use GTK accelerator syntax \
         (e.g. <Ctrl><Shift>c). Separate multiple \
         shortcuts with commas. Leave the field blank to unbind an action.",
    ));
    hint.set_wrap(true);
    hint.set_max_width_chars(56);
    hint.add_css_class("dim-label");
    hint.set_xalign(0.0);
    outer.append(&hint);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");

    // Track each row's accel label so the global Reset button can
    // refresh the visible chip after wiping the user map.
    let row_refresh: Rc<RefCell<Vec<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(Vec::new()));

    for action in ActionId::editable() {
        let (row, refresh) = build_row(action, state.clone(), on_change.clone());
        list.append(&row);
        row_refresh.borrow_mut().push(refresh);
    }

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_min_content_height(360);
    scroll.set_child(Some(&list));
    outer.append(&scroll);

    let reset_all = gtk::Button::with_label("Reset all keybindings to defaults");
    reset_all.add_css_class("destructive-action");
    {
        let state = state.clone();
        let row_refresh = row_refresh.clone();
        let on_change = on_change.clone();
        reset_all.connect_clicked(move |_| {
            state.borrow_mut().clear_all();
            for refresh in row_refresh.borrow().iter() {
                refresh();
            }
            on_change();
        });
    }
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);
    footer.append(&reset_all);
    outer.append(&footer);

    outer
}

/// Build one row for `action` and return both the row widget and a
/// closure the global Reset path calls to refresh the visible accel
/// chip after the underlying `KeybindingOverrides` changes.
fn build_row(
    action: ActionId,
    state: SharedOverrides,
    on_change: Rc<dyn Fn()>,
) -> (adw::ActionRow, Rc<dyn Fn()>) {
    let row = adw::ActionRow::new();
    row.set_title(action.label());
    row.set_subtitle(action.as_str());

    let accel_label = gtk::Label::new(None);
    accel_label.add_css_class("dim-label");
    accel_label.set_xalign(1.0);
    accel_label.set_selectable(false);
    refresh_accel_label(&accel_label, &state.borrow(), action);

    let edit_btn = gtk::Button::with_label("Edit");
    edit_btn.set_valign(gtk::Align::Center);

    row.add_suffix(&accel_label);
    row.add_suffix(&edit_btn);

    {
        let state = state.clone();
        let accel_label = accel_label.clone();
        let on_change = on_change.clone();
        edit_btn.connect_clicked(move |btn| {
            present_edit_dialog(
                btn,
                action,
                state.clone(),
                accel_label.clone(),
                on_change.clone(),
            );
        });
    }

    let refresh: Rc<dyn Fn()> = {
        let accel_label = accel_label.clone();
        let state = state.clone();
        Rc::new(move || {
            refresh_accel_label(&accel_label, &state.borrow(), action);
        })
    };

    (row, refresh)
}

fn refresh_accel_label(label: &gtk::Label, overrides: &KeybindingOverrides, action: ActionId) {
    let accels = match overrides.get(action) {
        Some(user) => user.to_vec(),
        None => default_accels(action)
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    };
    if accels.is_empty() {
        label.set_text("(unbound)");
    } else {
        label.set_text(&accels.join(", "));
    }
}

/// Modal "Edit shortcut" dialog. Reads the current accels for `action`,
/// lets the user retype them or capture a single press, then writes the
/// result into `state` and refreshes the row's accel chip.
fn present_edit_dialog(
    anchor: &gtk::Button,
    action: ActionId,
    state: SharedOverrides,
    accel_label: gtk::Label,
    on_change: Rc<dyn Fn()>,
) {
    let parent = anchor.root().and_then(|r| r.downcast::<gtk::Window>().ok());

    let dialog = gtk::Window::builder()
        .modal(true)
        .default_width(420)
        .default_height(220)
        .title(format!("Edit shortcut: {}", action.label()))
        .build();
    if let Some(p) = &parent {
        dialog.set_transient_for(Some(p));
    }

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_top(16);
    body.set_margin_bottom(16);
    body.set_margin_start(20);
    body.set_margin_end(20);

    let info = gtk::Label::new(Some(
        "Use GTK accelerator syntax. Comma-separate to bind several keys. \
         Empty means unbind.",
    ));
    info.set_wrap(true);
    info.set_max_width_chars(46);
    info.add_css_class("dim-label");
    info.set_xalign(0.0);
    body.append(&info);

    let initial = current_accels_for(&state.borrow(), action).join(", ");
    let entry = gtk::Entry::new();
    crate::ui::popover_pos::keep_text_menu_clicks(&entry);
    entry.set_text(&initial);
    entry.set_hexpand(true);
    body.append(&entry);

    let error_label = gtk::Label::new(None);
    error_label.add_css_class("error");
    error_label.set_xalign(0.0);
    error_label.set_visible(false);
    body.append(&error_label);

    let btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let capture_btn = gtk::Button::with_label("Capture key…");
    let reset_btn = gtk::Button::with_label("Reset");
    let unbind_btn = gtk::Button::with_label("Unbind");
    let cancel_btn = gtk::Button::with_label("Cancel");
    let ok_btn = gtk::Button::with_label("OK");
    ok_btn.add_css_class("suggested-action");
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    btn_row.append(&capture_btn);
    btn_row.append(&reset_btn);
    btn_row.append(&unbind_btn);
    btn_row.append(&spacer);
    btn_row.append(&cancel_btn);
    btn_row.append(&ok_btn);
    body.append(&btn_row);

    dialog.set_child(Some(&body));

    {
        let entry = entry.clone();
        unbind_btn.connect_clicked(move |_| {
            entry.set_text("");
        });
    }
    {
        let entry = entry.clone();
        reset_btn.connect_clicked(move |_| {
            entry.set_text(&default_accels(action).join(", "));
        });
    }
    {
        let dialog = dialog.clone();
        cancel_btn.connect_clicked(move |_| dialog.close());
    }
    {
        let entry = entry.clone();
        capture_btn.connect_clicked(move |btn| {
            present_capture_overlay(btn, entry.clone());
        });
    }
    {
        let dialog = dialog.clone();
        let state = state.clone();
        let entry = entry.clone();
        let accel_label = accel_label.clone();
        let error_label = error_label.clone();
        let on_change = on_change.clone();
        ok_btn.connect_clicked(move |_| {
            let raw = entry.text().to_string();
            match parse_accel_list(&raw) {
                Ok(accels) => {
                    let mut overrides = state.borrow().clone();
                    if accels_equal_to_default(&accels, action) {
                        // User typed back the default value — drop the
                        // override so the json file stays minimal.
                        overrides.clear(action);
                    } else {
                        overrides.set(action, accels);
                    }
                    if let Some(message) = shortcut_conflict(&overrides, action) {
                        error_label.set_text(&message);
                        error_label.set_visible(true);
                        return;
                    }
                    *state.borrow_mut() = overrides;
                    refresh_accel_label(&accel_label, &state.borrow(), action);
                    on_change();
                    dialog.close();
                }
                Err(bad) => {
                    error_label.set_text(&format!("Invalid accelerator: {bad}"));
                    error_label.set_visible(true);
                }
            }
        });
    }

    dialog.present();
}

/// Modal capture popup. Listens for one key press, formats it with
/// [`gtk::accelerator_name`], writes the result into `entry`, then
/// closes itself. Esc cancels without writing.
fn present_capture_overlay(anchor: &gtk::Button, entry: gtk::Entry) {
    let parent = anchor.root().and_then(|r| r.downcast::<gtk::Window>().ok());

    let dialog = gtk::Window::builder()
        .modal(true)
        .default_width(320)
        .default_height(140)
        .title("Press a shortcut")
        .build();
    if let Some(p) = &parent {
        dialog.set_transient_for(Some(p));
    }

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_margin_top(20);
    body.set_margin_bottom(20);
    body.set_margin_start(20);
    body.set_margin_end(20);

    let label = gtk::Label::new(Some(
        "Press the key combination you want to bind.\n(Esc cancels.)",
    ));
    label.set_xalign(0.5);
    body.append(&label);

    dialog.set_child(Some(&body));

    let key_ctl = gtk::EventControllerKey::new();
    {
        let dialog = dialog.clone();
        let entry = entry.clone();
        key_ctl.connect_key_pressed(move |_, keyval, _keycode, state| {
            // Drop pure-modifier presses so a stray Ctrl while reaching
            // for the real combo does not register as the shortcut.
            if is_modifier_key(keyval) {
                return glib::Propagation::Stop;
            }
            if keyval == gtk::gdk::Key::Escape {
                dialog.close();
                return glib::Propagation::Stop;
            }
            let mods = state & crate::keybindings::accelerator_mod_mask();
            let accel = gtk::accelerator_name(keyval, mods);
            let accel = accel.to_string();
            if !accel.is_empty() && gtk::accelerator_parse(&accel).is_some() {
                entry.set_text(&accel);
            }
            dialog.close();
            glib::Propagation::Stop
        });
    }
    dialog.add_controller(key_ctl);

    dialog.present();
}

/// Comma-split an accelerator entry, trim each piece, drop empties,
/// and validate every survivor. On the first invalid accel returns
/// the offending string for the caller to surface in the error label.
pub fn parse_accel_list(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for piece in raw.split(',') {
        let p = piece.trim();
        if p.is_empty() {
            continue;
        }
        if gtk::accelerator_parse(p).is_none() {
            return Err(p.to_string());
        }
        out.push(p.to_string());
    }
    Ok(out)
}

/// Same comparison the edit handler uses to drop overrides that match
/// the default — keeps `options.json` from filling up with redundant
/// entries when the user resets via the dialog.
fn accels_equal_to_default(accels: &[String], action: ActionId) -> bool {
    let def: Vec<&str> = default_accels(action).to_vec();
    if accels.len() != def.len() {
        return false;
    }
    accels.iter().zip(def.iter()).all(|(a, b)| a == *b)
}

fn current_accels_for(overrides: &KeybindingOverrides, action: ActionId) -> Vec<String> {
    overrides
        .get(action)
        .map(|user| user.to_vec())
        .unwrap_or_else(|| {
            default_accels(action)
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        })
}

/// Pure-modifier keyvals — pressing only Ctrl/Shift/Alt/Super on the
/// capture overlay should not register as the shortcut, otherwise the
/// user can never type a multi-modifier combo because the first
/// modifier press would close the dialog.
fn is_modifier_key(keyval: gtk::gdk::Key) -> bool {
    use gtk::gdk::Key;
    matches!(
        keyval,
        Key::Control_L
            | Key::Control_R
            | Key::Shift_L
            | Key::Shift_R
            | Key::Alt_L
            | Key::Alt_R
            | Key::Super_L
            | Key::Super_R
            | Key::Meta_L
            | Key::Meta_R
            | Key::Hyper_L
            | Key::Hyper_R
            | Key::ISO_Level3_Shift
    )
}

fn shortcut_conflict(overrides: &KeybindingOverrides, action: ActionId) -> Option<String> {
    let (accel, owners) = detect_conflicts(overrides)
        .into_iter()
        .find(|(_, owners)| owners.contains(&action))?;
    let other = owners.into_iter().find(|owner| *owner != action)?;
    Some(format!("{accel} is already used by {}.", other.label()))
}

/// Conflict report: every GTK accelerator bound to two or more actions
/// after applying the user's overrides.
pub fn detect_conflicts(overrides: &KeybindingOverrides) -> Vec<(String, Vec<ActionId>)> {
    use std::collections::BTreeMap;
    let mut by_accel: BTreeMap<String, Vec<ActionId>> = BTreeMap::new();
    for (action, accels) in overrides.resolve() {
        for accel in accels {
            let Some((key, modifiers)) = gtk::accelerator_parse(&accel) else {
                continue;
            };
            let canonical = gtk::accelerator_name(key, modifiers).to_string();
            let owners = by_accel.entry(canonical).or_default();
            if !owners.contains(&action) {
                owners.push(action);
            }
        }
    }
    by_accel
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1)
        .collect()
}

#[cfg(all(test, target_os = "macos", feature = "native-smoke"))]
pub(crate) fn check_native_aliases(app: &adw::Application) {
    for (first, alias) in [
        ("<Ctrl><Shift>F12", "<Shift><Control>F12"),
        ("<Ctrl>F11", "<Control>F11"),
    ] {
        let mut overrides = KeybindingOverrides::new();
        overrides.set(ActionId::SplitRight, vec![first.into(), alias.into()]);
        assert!(
            detect_conflicts(&overrides).is_empty(),
            "one action is not a conflict"
        );
        overrides.set(ActionId::SplitRight, vec![first.into()]);
        overrides.set(ActionId::CloseSurface, vec![alias.into()]);
        let conflicts = detect_conflicts(&overrides);
        assert_eq!(conflicts.len(), 1, "alias collision missed: {conflicts:?}");
        assert_eq!(conflicts[0].1.len(), 2);
        assert!(conflicts[0].1.contains(&ActionId::SplitRight));
        assert!(conflicts[0].1.contains(&ActionId::CloseSurface));
        let options = flowmux_config::options::Options {
            keybindings: overrides,
            ..Default::default()
        };
        crate::keybindings::install_accels(app, &options);
        let first_actions = app.actions_for_accel(first);
        assert_eq!(first_actions, app.actions_for_accel(alias));
        assert!(first_actions
            .iter()
            .any(|action| action == "win.split-right"));
        assert!(first_actions
            .iter()
            .any(|action| action == "win.close-surface"));
    }
    let mut overrides = KeybindingOverrides::new();
    overrides.set(ActionId::SplitRight, vec!["invalid-key-name".into()]);
    overrides.set(ActionId::CloseSurface, vec!["invalid-key-name".into()]);
    assert!(detect_conflicts(&overrides).is_empty());
    assert!(detect_conflicts(&KeybindingOverrides::new()).is_empty());
    crate::keybindings::install_accels(app, &flowmux_config::options::Options::default());
    println!("MACOS_KEYBINDING_ALIAS_OK");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn parse_accel_list_drops_empty_pieces_and_trims() {
        let parsed = parse_accel_list(" <Ctrl>c ,, <Ctrl>v , ").unwrap();
        assert_eq!(parsed, vec!["<Ctrl>c".to_string(), "<Ctrl>v".to_string()]);
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn parse_accel_list_returns_invalid_piece() {
        let err = parse_accel_list("<Ctrl>c, totally-not-an-accel").unwrap_err();
        assert_eq!(err, "totally-not-an-accel");
    }

    #[test]
    fn parse_accel_list_empty_input_yields_empty_vec() {
        // No GTK call on the empty paths — every piece is filtered out
        // before `gtk::accelerator_parse` runs, so this is safe to run
        // without an initialised display.
        assert!(parse_accel_list("").unwrap().is_empty());
        assert!(parse_accel_list("   ").unwrap().is_empty());
        assert!(parse_accel_list(",,,").unwrap().is_empty());
    }

    #[test]
    fn accels_equal_to_default_matches_built_in_defaults() {
        let copy_default = default_accels(ActionId::Copy)
            .iter()
            .map(|s| (*s).to_string())
            .collect::<Vec<_>>();
        assert!(accels_equal_to_default(&copy_default, ActionId::Copy));
        assert!(!accels_equal_to_default(
            &["<Ctrl>c".to_string()],
            ActionId::Copy
        ));
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn detect_conflicts_flags_duplicate_accel_across_actions() {
        let mut overrides = KeybindingOverrides::new();
        // Bind close-surface to split-right's default key (which differs per
        // platform). Both actions are user-editable, so the conflict surfaces
        // in the report.
        let split_right_key = default_accels(ActionId::SplitRight)[0].to_string();
        overrides.set(ActionId::CloseSurface, vec![split_right_key.clone()]);
        let conflicts = detect_conflicts(&overrides);
        assert!(
            conflicts.iter().any(|(accel, owners)| {
                gtk::accelerator_parse(accel) == gtk::accelerator_parse(&split_right_key)
                    && owners.contains(&ActionId::CloseSurface)
                    && owners.contains(&ActionId::SplitRight)
            }),
            "expected conflict between close-surface and split-right, got {:?}",
            conflicts
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn shortcut_edit_reports_the_other_owner_and_allows_unbinding() {
        let mut overrides = KeybindingOverrides::new();
        overrides.set(ActionId::SplitRight, vec!["<Control>n".into()]);
        assert!(shortcut_conflict(&overrides, ActionId::SplitRight)
            .unwrap()
            .contains("New workspace"));
        assert!(shortcut_conflict(&overrides, ActionId::CloseSurface).is_none());
        overrides.set(ActionId::NewWorkspace, vec![]);
        assert!(shortcut_conflict(&overrides, ActionId::SplitRight).is_none());
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    fn detect_conflicts_clean_when_overrides_are_empty() {
        let overrides = KeybindingOverrides::new();
        assert!(detect_conflicts(&overrides).is_empty());
    }
}
