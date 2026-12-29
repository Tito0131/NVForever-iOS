//! Single-scene UIKit bridge for the engine's single persistent game session.
//! The fold/unfold path is a view resize, not a new world or event loop.
use std::cell::{Cell, RefCell};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, declare_class, msg_send, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_foundation::{CGRect, MainThreadMarker, NSObject, NSString};
use objc2_ui_kit::UIScreen;
use super::{app_state, event_loop, window::WinitUIWindow};
use crate::event::{Event, WindowEvent};
use crate::window::WindowId as RootWindowId;

thread_local! {
    static SCENE: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static WINDOW: RefCell<Option<Retained<WinitUIWindow>>> = const { RefCell::new(None) };
    static LAUNCHED: Cell<bool> = const { Cell::new(false) };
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
pub(super) fn remember_window(window: &Retained<WinitUIWindow>) {
    if enabled() { WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone())); }
}
pub(super) fn register() {
    if enabled() {
        // The manifest asks UIKit for a UIWindowSceneDelegate. Register the
        // Objective-C class and its formal protocol before UIApplicationMain.
        extern "C" {
            fn objc_getProtocol(name: *const std::ffi::c_char) -> *const std::ffi::c_void;
            fn class_addProtocol(class: *const std::ffi::c_void, protocol: *const std::ffi::c_void) -> bool;
        }
        let class=PlatinumSceneDelegate::class();
        unsafe {
            let protocol=objc_getProtocol(b"UIWindowSceneDelegate\0".as_ptr().cast());
            if !protocol.is_null() { let _=class_addProtocol((class as *const objc2::runtime::AnyClass).cast(), protocol); }
        }
    }
}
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
fn suspend(mtm: MainThreadMarker) {
    if event_loop::platinum_lifecycle_stamp() & 7 == 1 {
        event_loop::platinum_lifecycle_note(2);
        app_state::handle_nonuser_event(mtm, app_state::EventWrapper::StaticEvent(Event::Suspended));
    }
}

declare_class!(
    pub(crate) struct PlatinumSceneDelegate;
    unsafe impl ClassType for PlatinumSceneDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "PlatinumSceneDelegate";
    }
    impl DeclaredClass for PlatinumSceneDelegate {}
    unsafe impl PlatinumSceneDelegate {
        #[method(scene:willConnectToSession:options:)]
        fn connect(&self, scene: &AnyObject, _session: &AnyObject, _options: &AnyObject) {
            let mtm = MainThreadMarker::new().unwrap();
            let retained = unsafe { Retained::retain(scene as *const AnyObject as *mut AnyObject) }.expect("scene retained");
            SCENE.with(|slot| *slot.borrow_mut() = Some(retained));
            event_loop::platinum_lifecycle_note(2);
            if !LAUNCHED.with(|v| v.replace(true)) {
                app_state::did_finish_launching(mtm);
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
                app_state::handle_nonuser_event(MainThreadMarker::new().unwrap(), app_state::EventWrapper::StaticEvent(Event::Resumed));
            }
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
            SCENE.with(|slot| *slot.borrow_mut() = None);
        }
    }
);
