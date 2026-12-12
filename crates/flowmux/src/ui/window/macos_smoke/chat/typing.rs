// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the native composer without changing the user's system input source.
use super::*;
use crate::ui::chat_runtime::{Event, TextKind};
use gtk::glib::translate::ToGlibPtr;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
    NSWindow,
};
use objc2_foundation::{NSNotFound, NSPoint, NSRange, NSString};
use std::cell::Cell;
use std::rc::Rc;

unsafe extern "C" {
    fn gdk_macos_surface_get_native_window(
        surface: *mut gtk::gdk::ffi::GdkSurface,
    ) -> *mut std::ffi::c_void;
}

pub(super) async fn check(controller: &WindowController, pane: PaneId, root: &std::path::Path) {
    crate::ui::macos_ime::install_insert_text_accumulation();
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let surface = controller.window.surface().unwrap();
    let window = unsafe {
        &*gdk_macos_surface_get_native_window(surface.to_glib_none().0).cast::<NSWindow>()
    };
    window.makeKeyAndOrderFront(None);
    let chat = controller
        .add_chat_surface(pane, Provider::Gemini.name().into(), root.into(), None)
        .await
        .unwrap();
    wait_until("input chat ready", || chat.control_state() == "ready").await;
    let editor = find(chat.root.upcast_ref(), &|w| {
        w.widget_name() == "flowmux-chat-composer"
    })
    .and_downcast::<gtk::TextView>()
    .unwrap();
    editor.grab_focus();
    wait_until("input chat focused", || {
        editor.has_focus() && window.isKeyWindow()
    })
    .await;
    chat.control_send("Keep the turn running".into()).unwrap();
    wait_until("input turn started", || chat.control_state() == "working").await;
    let stream = |text: String| {
        chat.handle_for_test(Event::Text {
            id: "typing".into(),
            kind: TextKind::Answer,
            text,
            append: true,
            parent: None,
        });
        chat.flush_for_test();
    };
    stream("A long streaming answer. ".repeat(1400));
    let buffer = editor.buffer();
    let counts = Rc::new(Cell::new((0, 0)));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let pressed = counts.clone();
    keys.connect_key_pressed(move |_, _, _, _| {
        let (down, up) = pressed.get();
        pressed.set((down + 1, up));
        glib::Propagation::Proceed
    });
    let released = counts.clone();
    keys.connect_key_released(move |_, _, _, _| {
        let (down, up) = released.get();
        released.set((down, up + 1));
    });
    editor.add_controller(keys.clone());
    let changes = Rc::new(Cell::new(0));
    let changed = changes.clone();
    buffer.connect_changed(move |_| changed.set(changed.get() + 1));
    let text = NSString::from_str("1");
    let post = |kind, repeat| {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::new(0.0, 0.0), NSEventModifierFlags::empty(),
            glib::monotonic_time() as f64 / 1_000_000.0, window.windowNumber(),
            None, &text, &text, repeat, 18,
        ).unwrap();
        app.postEvent_atStart(&event, false);
    };
    // Separate taps followed by one held key. Queue the whole burst before yielding.
    for _ in 0..8 {
        post(NSEventType::KeyDown, false);
        post(NSEventType::KeyUp, false);
    }
    post(NSEventType::KeyDown, false);
    for _ in 0..7 {
        post(NSEventType::KeyDown, true);
    }
    post(NSEventType::KeyUp, false);
    wait_until("all key releases", || counts.get().1 >= 9).await;
    wait_for_paint(&chat.root).await;
    println!(
        "CHAT_KEYS down_up={:?} repeated=7 changes={}",
        counts.get(),
        changes.get()
    );
    assert_eq!(counts.get(), (16, 9));
    assert_eq!(changes.get(), 16);
    let draft = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    assert_eq!(draft().as_str(), "1".repeat(16));
    editor.remove_controller(&keys);

    // Hand the native text client a composing syllable, then a commit and
    // punctuation in the same main-loop iteration, as a Korean IME can do.
    let composing = Rc::new(std::cell::RefCell::new(String::new()));
    let preedit = composing.clone();
    editor.connect_preedit_changed(move |_, text| *preedit.borrow_mut() = text.to_owned());
    let view = window.contentView().unwrap();
    let replace = NSRange::new(NSNotFound as usize, 0);
    for syllable in ["ㅎ", "하", "한"] {
        unsafe {
            let _: () = msg_send![&*view, setMarkedText: &*NSString::from_str(syllable),
                selectedRange: NSRange::new(1, 0), replacementRange: replace];
        }
        wait_until("Korean preedit", || composing.borrow().as_str() == syllable).await;
        stream(" more".into());
    }
    stream(" during composition".into());
    wait_until("answer drawn during preedit", || {
        find(chat.root.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().ends_with("during composition"))
        })
        .is_some()
    })
    .await;
    assert_eq!(composing.borrow().as_str(), "한");
    assert_eq!(buffer.char_count(), 16);
    for part in ["한", ","] {
        unsafe {
            let _: () = msg_send![&*view, insertText: &*NSString::from_str(part), replacementRange: replace];
        }
    }
    wait_until("Korean commit", || {
        composing.borrow().is_empty() && buffer.char_count() >= 18
    })
    .await;
    wait_for_paint(&chat.root).await;
    assert_eq!(draft().as_str(), "1".repeat(16) + "한,");
    assert_eq!(chat.control_state(), "working");
    assert_eq!(chat.queued(), 0);
    assert!(editor.has_focus());
    buffer.set_text("");
    close_chat_with_choice(controller, pane, only_chat(controller), "stop").await;
    println!("MACOS_CHAT_INPUT_OK");
}
