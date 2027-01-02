//! Single-scene UIKit bridge for the engine's single persistent game session.
//! The fold/unfold path is a view resize, not a new world or event loop.
use std::cell::{Cell, RefCell};
use std::io::Write;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, declare_class, msg_send, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_foundation::{CGRect, MainThreadMarker, NSObject, NSString};
use objc2_ui_kit::{UIInterfaceOrientationMask, UIResponder, UIScreen};
use super::platinum_display_geometry::{wide_axis, WideAxis};
use super::{app_state, event_loop, window::WinitUIWindow};
use crate::event::{Event, WindowEvent};
use crate::window::WindowId as RootWindowId;

thread_local! {
    static SCENE: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static WINDOW: RefCell<Option<Retained<WinitUIWindow>>> = const { RefCell::new(None) };
    static LAUNCHED: Cell<bool> = const { Cell::new(false) };
    static ENGINE_RESUMED: Cell<bool> = const { Cell::new(false) };
    static DUO_MASK: Cell<Option<UIInterfaceOrientationMask>> = const { Cell::new(None) };
    static DUO_REQUEST: Cell<Option<UIInterfaceOrientationMask>> = const { Cell::new(None) };
    static DUO_SYNCING: Cell<bool> = const { Cell::new(false) };
}

// Opt in by the actual packaged manifest, not an assumed OS version or model.
pub(super) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let bundle: Retained<AnyObject> = unsafe { msg_send_id![class!(NSBundle), mainBundle] };
        let key = NSString::from_str("UIApplicationSceneManifest");
        let manifest: Option<Retained<AnyObject>> = unsafe { msg_send_id![&*bundle, objectForInfoDictionaryKey: &*key] };
        manifest.is_some()
    })
}

pub(super) fn current() -> Option<Retained<AnyObject>> {
    SCENE.with(|slot| slot.borrow().clone())
}
pub(super) fn screen_and_bounds() -> Option<(Retained<UIScreen>, CGRect)> {
    let scene = current()?;
    let screen: Retained<UIScreen> = unsafe { msg_send_id![&*scene, screen] };
    let space: Retained<AnyObject> = unsafe { msg_send_id![&*scene, coordinateSpace] };
    let bounds: CGRect = unsafe { msg_send![&*space, bounds] };
    Some((screen, bounds))
}
// Do not infer a fold from the current rotated view's aspect ratio. UIKit's
// fixed screen coordinate space supplies the portrait-up axes of the active panel.
fn duo_preferred_mask() -> Option<UIInterfaceOrientationMask> {
    if !super::view::duo_adaptive_view() { return None; }
    let (screen, _) = screen_and_bounds()?;
    let space: Retained<AnyObject> = unsafe { msg_send_id![&*screen, fixedCoordinateSpace] };
    let fixed: CGRect = unsafe { msg_send![&*space, bounds] };
    match wide_axis(fixed.size.width as f64, fixed.size.height as f64)? {
        WideAxis::PortraitUp => Some(UIInterfaceOrientationMask::Portrait),
        WideAxis::Landscape => Some(UIInterfaceOrientationMask::Landscape),
    }
}

pub(super) fn duo_orientation_mask() -> Option<UIInterfaceOrientationMask> {
    duo_preferred_mask().or_else(|| DUO_MASK.with(Cell::get))
}

// Called by scene geometry/activation callbacks, not the game frame loop.
// Keep the same scene, window and game session; UIKit rotates the entire view,
// so the drawable, safe areas and touch coordinates share one coordinate system.
pub(super) fn sync_duo_geometry() {
    if !super::view::duo_adaptive_view() || event_loop::platinum_lifecycle_stamp() & 7 != 1 { return; }
    if DUO_SYNCING.with(|v| v.replace(true)) { return; }
    sync_duo_geometry_inner();
    DUO_SYNCING.with(|v| v.set(false));
}

fn sync_duo_geometry_inner() {
    let (Some(scene), Some(window), Some(mask), Some((_, bounds))) =
        (current(), window(), duo_orientation_mask(), screen_and_bounds()) else { return; };
    if !bounds.size.width.is_finite() || !bounds.size.height.is_finite()
        || bounds.size.width <= 0.0 || bounds.size.height <= 0.0 { return; }

    let changed = DUO_MASK.with(|v| v.replace(Some(mask))) != Some(mask);
    if changed {
        DUO_REQUEST.with(|v| v.set(None));
        diagnostic_trace(&format!("Duo orientation policy: scene={}x{} target_mask={}", bounds.size.width, bounds.size.height, mask.bits()));
        if let Some(controller) = window.rootViewController() {
            let _: () = unsafe { msg_send![&*controller, setNeedsUpdateOfSupportedInterfaceOrientations] };
        }
    }

    // The window fills the scene; don't derive its size from safe-area bounds.
    if window.frame() != bounds { window.setFrame(bounds); }
    let orientation: isize = unsafe { msg_send![&*scene, interfaceOrientation] };
    let matches = match orientation {
        1 => mask == UIInterfaceOrientationMask::Portrait,
        3 | 4 => mask == UIInterfaceOrientationMask::Landscape,
        _ => false,
    };
    if matches && bounds.size.width >= bounds.size.height {
        DUO_REQUEST.with(|v| v.set(None));
        return;
    }
    if DUO_REQUEST.with(|v| v.replace(Some(mask))) == Some(mask) { return; }

    diagnostic_trace(&format!(
        "Duo orientation request: scene={}x{} orientation={} target_mask={}",
        bounds.size.width, bounds.size.height, orientation, mask.bits()));
    // Resolve the public UIKit class dynamically and handle a nil initializer
    // rather than turning an unavailable geometry API into a startup panic.
    let Some(preferences_class) = AnyClass::get("UIWindowSceneGeometryPreferencesIOS") else {
        diagnostic_trace("Duo orientation preferences unavailable");
        return;
    };
    let preferences: Option<Retained<AnyObject>> = unsafe {
        let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![preferences_class, alloc];
        msg_send_id![allocated, initWithInterfaceOrientations: mask]
    };
    let Some(preferences) = preferences else {
        diagnostic_trace("Duo orientation preferences initialization returned nil");
        return;
    };
    let handler = block2::RcBlock::new(|error: *mut AnyObject| {
        if let Some(error) = unsafe { error.as_ref() } {
            let description: Option<Retained<NSString>> = unsafe { msg_send_id![error, localizedDescription] };
            if let Some(description) = description {
                diagnostic_trace(&format!("Duo orientation request denied: {}", description));
            } else {
                diagnostic_trace("Duo orientation request denied");
            }
        }
    });
    let _: () = unsafe { msg_send![&*scene, requestGeometryUpdateWithPreferences: &*preferences, errorHandler: &*handler] };
}

pub(super) fn remember_window(window: &Retained<WinitUIWindow>) {
    if enabled() { WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone())); }
}
// Keep the launch trace independent of the periodic engine diagnostics writer.
fn startup_trace(message: &str, reset: bool) {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).or_else(std::env::home_dir);
    if let Some(home) = home {
        let path = home.join("Documents").join("Platinum-Startup.txt");
        if std::env::var("NVF_IOS_STARTUP_METAL_TRACE").is_ok_and(|v| v == "1") {
            if let Ok(mut out) = std::fs::OpenOptions::new().append(true).open(home.join("Documents").join("Mojave-Engine-Diagnostics.txt")) {
                let _ = writeln!(out, "UIKit startup: {message}");
            }
        }
        if let Ok(mut out) = std::fs::OpenOptions::new().create(true).write(true)
            .append(!reset).truncate(reset).open(path)
        {
            let _ = writeln!(out, "{message}");
        }
    }
}

pub(super) fn diagnostic_trace(message: &str) {
    if std::env::var("NVF_IOS_STARTUP_METAL_TRACE").is_ok_and(|v| v == "1") {
        startup_trace(message, false);
    }
}

fn add_protocol(class: &objc2::runtime::AnyClass, name: &[u8]) {
    extern "C" {
        fn objc_getProtocol(name: *const std::ffi::c_char) -> *const std::ffi::c_void;
        fn class_addProtocol(class: *const std::ffi::c_void, protocol: *const std::ffi::c_void) -> bool;
    }
    unsafe {
        let protocol = objc_getProtocol(name.as_ptr().cast());
        if !protocol.is_null() { let _ = class_addProtocol((class as *const objc2::runtime::AnyClass).cast(), protocol); }
    }
}

pub(super) fn register() -> Option<Retained<NSString>> {
    if !enabled() { return None; }
    startup_trace("scene startup: registering UIKit delegates", true);
    add_protocol(PlatinumApplicationDelegate::class(), b"UIApplicationDelegate\0");
    add_protocol(PlatinumSceneDelegate::class(), b"UIWindowSceneDelegate\0");
    startup_trace("scene startup: entering UIApplicationMain", false);
    Some(NSString::from_str("PlatinumApplicationDelegate"))
}

declare_class!(
    pub(crate) struct PlatinumApplicationDelegate;
    unsafe impl ClassType for PlatinumApplicationDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "PlatinumApplicationDelegate";
    }
    impl DeclaredClass for PlatinumApplicationDelegate {}
);

fn window() -> Option<Retained<WinitUIWindow>> {
    WINDOW.with(|slot| slot.borrow().clone())
}
fn publish_occlusion(mtm: MainThreadMarker, occluded: bool) {
    if let Some(window) = window() {
        app_state::handle_nonuser_event(mtm, app_state::EventWrapper::StaticEvent(Event::WindowEvent {
            window_id: RootWindowId(window.id()), event: WindowEvent::Occluded(occluded),
        }));
    }
}
fn resume(mtm: MainThreadMarker) {
    if !ENGINE_RESUMED.with(|v| v.replace(true)) {
        app_state::handle_nonuser_event(mtm, app_state::EventWrapper::StaticEvent(Event::Resumed));
    }
}
fn suspend(mtm: MainThreadMarker) {
    if event_loop::platinum_lifecycle_stamp() & 7 == 1 {
        event_loop::platinum_lifecycle_note(2);
    }
    if ENGINE_RESUMED.with(|v| v.replace(false)) {
        app_state::handle_nonuser_event(mtm, app_state::EventWrapper::StaticEvent(Event::Suspended));
    }
}

declare_class!(
    pub(crate) struct PlatinumSceneDelegate;
    unsafe impl ClassType for PlatinumSceneDelegate {
        #[inherits(NSObject)]
        type Super = UIResponder;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "PlatinumSceneDelegate";
    }
    impl DeclaredClass for PlatinumSceneDelegate {}
    unsafe impl PlatinumSceneDelegate {
        #[method_id(window)]
        fn scene_window(&self) -> Option<Retained<WinitUIWindow>> {
            window()
        }
        #[method(scene:willConnectToSession:options:)]
        fn connect(&self, scene: &AnyObject, _session: &AnyObject, _options: &AnyObject) {
            let mtm = MainThreadMarker::new().unwrap();
            let retained = unsafe { Retained::retain(scene as *const AnyObject as *mut AnyObject) }.expect("scene retained");
            SCENE.with(|slot| *slot.borrow_mut() = Some(retained));
            event_loop::platinum_lifecycle_note(2);
            if !LAUNCHED.with(|v| v.replace(true)) {
                startup_trace("scene startup: willConnect entered", false);
                app_state::did_finish_launching(mtm);
                startup_trace("scene startup: winit Init dispatched", false);
                // Bevy creates its initial UIWindow on Resumed. Attach it before
                // returning from willConnect, as UIKit expects; GPU pacing still
                // uses the real scene activation stamp, which remains inactive.
                resume(mtm);
                if window().is_some() {
                    startup_trace("scene startup: root window attached", false);
                } else {
                    startup_trace("scene startup: no root window after Resumed", false);
                }
            } else if let Some(window) = window() {
                // Reconnect the existing window and gameplay session, never relaunch Bevy.
                let _: () = unsafe { msg_send![&*window, setWindowScene: scene] };
                window.makeKeyAndVisible();
            }
        }
        #[method(sceneDidBecomeActive:)]
        fn active(&self, _scene: &AnyObject) {
            if event_loop::platinum_lifecycle_stamp() & 7 != 1 {
                event_loop::platinum_lifecycle_note(1);
                startup_trace("scene lifecycle: didBecomeActive", false);
                resume(MainThreadMarker::new().unwrap());
            }
            DUO_REQUEST.with(|v| v.set(None));
            sync_duo_geometry();
        }
        #[method(windowScene:didUpdateEffectiveGeometry:)]
        fn effective_geometry_changed(&self, _scene: &AnyObject, _previous: &AnyObject) {
            sync_duo_geometry();
        }
        #[method(windowScene:didUpdateCoordinateSpace:interfaceOrientation:traitCollection:)]
        fn coordinate_space_changed(&self, _scene: &AnyObject, _previous: &AnyObject, _orientation: isize, _traits: &AnyObject) {
            sync_duo_geometry();
        }
        #[method(sceneWillResignActive:)]
        fn inactive(&self, _scene: &AnyObject) {
            suspend(MainThreadMarker::new().unwrap());
        }
        #[method(sceneWillEnterForeground:)]
        fn foreground(&self, _scene: &AnyObject) {
            event_loop::platinum_lifecycle_note(2);
            publish_occlusion(MainThreadMarker::new().unwrap(), false);
        }
        #[method(sceneDidEnterBackground:)]
        fn background(&self, _scene: &AnyObject) {
            let mtm = MainThreadMarker::new().unwrap();
            suspend(mtm);
            event_loop::platinum_lifecycle_note(3);
            publish_occlusion(mtm, true);
        }
        #[method(sceneDidDisconnect:)]
        fn disconnect(&self, _scene: &AnyObject) {
            let mtm = MainThreadMarker::new().unwrap();
            suspend(mtm);
            event_loop::platinum_lifecycle_note(3);
            publish_occlusion(mtm, true);
            DUO_MASK.with(|v| v.set(None));
            DUO_REQUEST.with(|v| v.set(None));
            SCENE.with(|slot| *slot.borrow_mut() = None);
        }
    }
);
