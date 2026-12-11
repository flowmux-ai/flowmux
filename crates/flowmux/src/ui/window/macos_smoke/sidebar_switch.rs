// SPDX-License-Identifier: GPL-3.0-or-later
//! Native side-panel clicks switch workspaces while an agent row spins.
use super::*;
use crate::ui::sidebar::{WorkspaceRowAgentBlock, WorkspaceRowDetails};
use gtk::glib::translate::ToGlibPtr;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
    NSWindow,
};
use objc2_foundation::{NSPoint, NSRect};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const std::ffi::c_void) -> *const std::ffi::c_void;
    fn CGEventGetLocation(event: *const std::ffi::c_void) -> NSPoint;
    fn CGWarpMouseCursorPosition(point: NSPoint) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> NSRect;
    fn CFRelease(value: *const std::ffi::c_void);
    fn gdk_macos_surface_get_native_window(
        surface: *mut gtk::gdk::ffi::GdkSurface,
    ) -> *mut std::ffi::c_void;
}
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn sel_registerName(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn class_getClassMethod(
        class: *mut std::ffi::c_void,
        selector: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn method_setImplementation(
        method: *mut std::ffi::c_void,
        imp: *const std::ffi::c_void,
    ) -> *const std::ffi::c_void;
}
// GDK reads held buttons from +[NSEvent pressedMouseButtons], which posted events
// leave untouched; report the left button while a posted click holds it.
static PRESSED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
extern "C" fn pressed_buttons(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> usize {
    PRESSED.load(std::sync::atomic::Ordering::Relaxed)
}

struct RestorePointer(NSPoint, *mut std::ffi::c_void, *const std::ffi::c_void);
impl Drop for RestorePointer {
    fn drop(&mut self) {
        PRESSED.store(0, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            method_setImplementation(self.1, self.2);
            CGWarpMouseCursorPosition(self.0);
        }
    }
}

fn working(text: &str) -> WorkspaceRowDetails {
    WorkspaceRowDetails {
        agent_blocks: vec![WorkspaceRowAgentBlock {
            agent_name: "claude".into(),
            status: flowmux_core::AgentStatus::Working,
            seen: true,
            status_text: text.into(),
            path: Some("~/src".into()),
            overflow_count: 0,
        }],
        path_lines: Vec::new(),
    }
}

async fn click_row(window: &gtk::Window, row: &gtk::ListBoxRow, dwell: Duration) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let surface = window.surface().unwrap();
    let native = unsafe {
        &*gdk_macos_surface_get_native_window(surface.to_glib_none().0).cast::<NSWindow>()
    };
    let point = row
        .compute_point(
            window,
            &gtk::graphene::Point::new(40.0, row.height() as f32 / 2.0),
        )
        .unwrap();
    let location = NSPoint::new(
        f64::from(point.x()),
        native.contentView().unwrap().frame().size.height - f64::from(point.y()),
    );
    let screen = native.convertPointToScreen(location);
    unsafe {
        CGWarpMouseCursorPosition(NSPoint::new(
            screen.x,
            CGDisplayBounds(CGMainDisplayID()).size.height - screen.y,
        ));
    }
    let event = |kind, clicks, pressure| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            location,
            NSEventModifierFlags::empty(),
            glib::monotonic_time() as f64 / 1_000_000.0,
            native.windowNumber(),
            None,
            0,
            clicks,
            pressure,
        )
        .unwrap()
    };
    app.postEvent_atStart(&event(NSEventType::MouseMoved, 0, 0.0), false);
    glib::timeout_future(dwell).await;
    PRESSED.store(1, std::sync::atomic::Ordering::Relaxed);
    app.postEvent_atStart(&event(NSEventType::LeftMouseDown, 1, 1.0), false);
    glib::timeout_future(Duration::from_millis(70)).await;
    app.postEvent_atStart(&event(NSEventType::LeftMouseUp, 1, 0.0), false);
    glib::timeout_future(Duration::from_millis(30)).await;
    PRESSED.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub(super) async fn check(app: &adw::Application) {
    let _restore = unsafe {
        let event = CGEventCreate(std::ptr::null());
        let point = CGEventGetLocation(event);
        CFRelease(event);
        let method = class_getClassMethod(
            objc_getClass(c"NSEvent".as_ptr()),
            sel_registerName(c"pressedMouseButtons".as_ptr()),
        );
        assert!(!method.is_null());
        let original = method_setImplementation(method, pressed_buttons as *const _);
        RestorePointer(point, method, original)
    };
    let native_app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    native_app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    native_app.finishLaunching();
    #[allow(deprecated)]
    native_app.activateIgnoringOtherApps(true);
    let store = StateStore::new_lazy_ephemeral(State::default());
    let mut workspaces = Vec::new();
    for index in 0..5 {
        let id = store
            .create_workspace(Some(format!("Switch {index}")), std::env::temp_dir())
            .await;
        workspaces.push(store.get_workspace(id).await.unwrap());
    }
    let (bridge, rx) = Bridge::new();
    let controller = WindowController::new(
        app,
        store,
        Arc::new(ResolvedTheme::load()),
        bridge,
        gtk::CssProvider::new(),
        None,
    );
    for ws in &workspaces {
        controller.render_workspace(ws);
    }
    spawn_dispatch_loop(rx, controller.clone());
    controller.window.set_default_size(1100, 760);
    controller.window.present();
    let window: gtk::Window = controller.window.clone().upcast();
    let spinning = workspaces[0].clone();
    controller
        .sidebar
        .set_agent_status(spinning.id, Some(flowmux_core::AgentStatus::Working));
    controller
        .sidebar
        .upsert_with_details(&spinning, working("Thinking… (0s)"));
    let ticks = Rc::new(Cell::new(0u32));
    let tick_source = glib::timeout_add_local(Duration::from_millis(1000), {
        let sidebar = controller.sidebar.clone();
        let ticks = ticks.clone();
        move || {
            ticks.set(ticks.get() + 1);
            sidebar
                .upsert_with_details(&spinning, working(&format!("Thinking… ({}s)", ticks.get())));
            glib::ControlFlow::Continue
        }
    });
    let rows: Vec<_> = workspaces
        .iter()
        .enumerate()
        .map(|(index, ws)| {
            (
                ws.id,
                controller.sidebar.list.row_at_index(index as i32).unwrap(),
            )
        })
        .collect();
    wait_until("side panel rows allocated", || {
        rows.iter()
            .all(|(_, row)| row.is_mapped() && row.height() > 0)
    })
    .await;
    let native = unsafe {
        &*gdk_macos_surface_get_native_window(window.surface().unwrap().to_glib_none().0)
            .cast::<NSWindow>()
    };
    native.makeKeyAndOrderFront(None);
    wait_until("switch window active", || native.isKeyWindow()).await;

    let trials = std::env::var("FLOWMUX_SIDEBAR_SWITCH_TRIALS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(40usize);
    let mut misses = Vec::new();
    for trial in 0..trials {
        let (id, row) = rows[trial % rows.len()].clone();
        let dwell = Duration::from_millis(if trial % 3 == 2 { 1300 } else { 120 });
        click_row(&window, &row, dwell).await;
        let stack = controller.workspace_stack(id);
        let switched = glib::future_with_timeout(Duration::from_millis(1500), async {
            while stack.visible_child_name().as_deref() != Some(id.to_string().as_str()) {
                glib::timeout_future(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok();
        if !switched {
            eprintln!(
                "SIDEBAR_SWITCH_MISS trial={trial} row={} dwell={}ms visible={:?} selected={:?}",
                trial % rows.len(),
                dwell.as_millis(),
                stack.visible_child_name(),
                controller.sidebar.selected_workspace(),
            );
            misses.push(trial);
        }
        glib::timeout_future(Duration::from_millis(150)).await;
    }
    tick_source.remove();
    println!("SIDEBAR_SWITCH trials={trials} misses={}", misses.len());
    assert!(
        misses.is_empty(),
        "side-panel clicks did not switch workspaces: {misses:?}"
    );
    println!("MACOS_SIDEBAR_SWITCH_OK");
}
