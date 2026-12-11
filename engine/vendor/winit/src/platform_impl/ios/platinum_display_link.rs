//! Platinum's main-run-loop display admission, not a second frame limiter.
//! Apple CADisplayLink supplies timing without acquiring a CAMetalDrawable;
//! CAMetalDisplayLink is deferred until the renderer owns drawable lifetime.
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use objc2_foundation::MainThreadMarker;

static REQUESTED: AtomicBool = AtomicBool::new(false);
static OWNS_FRAME: AtomicBool = AtomicBool::new(false);
static CALLBACKS: AtomicU64 = AtomicU64::new(0);
static ADMITTED: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);
const WATCHDOG: Duration = Duration::from_millis(200);
// Reject callbacks above the requested 60 Hz (e.g. a 120 Hz display).
// Leave tolerance for normal callback jitter. The link itself requests 60.
const MIN_INTERVAL: Duration = Duration::from_millis(14);

type Obj = *mut c_void;
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}
#[link(name = "Foundation", kind = "framework")]
extern "C" {
    static NSRunLoopCommonModes: Obj;
}
#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Obj;
    fn objc_allocateClassPair(superclass: Obj, name: *const c_char, extra: usize) -> Obj;
    fn objc_registerClassPair(cls: Obj);
    fn objc_disposeClassPair(cls: Obj);
    fn class_addMethod(cls: Obj, name: Obj, imp: unsafe extern "C" fn(), types: *const c_char) -> bool;
    fn sel_registerName(name: *const c_char) -> Obj;
    fn objc_msgSend();
}

// Correctly typed Objective-C sends; all object use is confined to the main
// thread. The frame-rate range is three floats (Apple CAFrameRateRange).
#[repr(C)]
#[derive(Clone, Copy)]
struct FrameRateRange { minimum: f32, maximum: f32, preferred: f32 }
unsafe fn obj0(o: Obj, s: &std::ffi::CStr) -> Obj {
    let f: unsafe extern "C" fn(Obj, Obj) -> Obj = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(s.as_ptr())) }
}
unsafe fn void0(o: Obj, s: &std::ffi::CStr) {
    let f: unsafe extern "C" fn(Obj, Obj) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(s.as_ptr())) }
}
unsafe fn obj2(o: Obj, s: &std::ffi::CStr, a: Obj, b: Obj) -> Obj {
    let f: unsafe extern "C" fn(Obj, Obj, Obj, Obj) -> Obj = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(s.as_ptr()), a, b) }
}
unsafe fn void2(o: Obj, s: &std::ffi::CStr, a: Obj, b: Obj) {
    let f: unsafe extern "C" fn(Obj, Obj, Obj, Obj) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(s.as_ptr()), a, b) }
}
unsafe fn set_range(o: Obj) {
    let f: unsafe extern "C" fn(Obj, Obj, FrameRateRange) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(c"setPreferredFrameRateRange:".as_ptr()), FrameRateRange { minimum: 60.0, maximum: 60.0, preferred: 60.0 }) }
}

thread_local! {
    static LAST_TICK: Cell<Option<Instant>> = const { Cell::new(None) };
    static LINK: RefCell<Option<DisplayLink>> = const { RefCell::new(None) };
    static FAILED: Cell<bool> = const { Cell::new(false) };
}
unsafe extern "C" fn display_tick(_target: Obj, _selector: Obj, _link: Obj) {
    // No engine calls, event-loop re-entry, allocation or backlog in this callback.
    let _ = LAST_TICK.try_with(|tick| tick.set(Some(Instant::now())));
    CALLBACKS.fetch_add(1, Relaxed);
}
struct DisplayLink { object: Obj, created: Instant, consumed: Option<Instant>, admitted: Option<Instant> }
impl DisplayLink {
    fn new(_main: MainThreadMarker) -> Option<Self> {
        unsafe {
            let mut cls = objc_getClass(c"PlatinumDisplayTickTarget".as_ptr());
            if cls.is_null() {
                let superclass = objc_getClass(c"NSObject".as_ptr());
                if superclass.is_null() { return None; }
                cls = objc_allocateClassPair(superclass, c"PlatinumDisplayTickTarget".as_ptr(), 0);
                if cls.is_null() { return None; }
                let imp: unsafe extern "C" fn() = std::mem::transmute(display_tick as unsafe extern "C" fn(Obj, Obj, Obj));
                if !class_addMethod(cls, sel_registerName(c"platinumDisplayTick:".as_ptr()), imp, c"v@:@".as_ptr()) {
                    objc_disposeClassPair(cls);
                    return None;
                }
                objc_registerClassPair(cls);
            }
            let target = obj0(cls, c"new");
            if target.is_null() { return None; }
            let link_cls = objc_getClass(c"CADisplayLink".as_ptr());
            let object = if link_cls.is_null() { std::ptr::null_mut() } else {
                obj2(link_cls, c"displayLinkWithTarget:selector:", target, sel_registerName(c"platinumDisplayTick:".as_ptr()))
            };
            if !object.is_null() { let _ = obj0(object, c"retain"); }
            void0(target, c"release");
            if object.is_null() { return None; }
            let result = Self { object, created: Instant::now(), consumed: None, admitted: None };
            // iOS 16+ deployment target; preferredFrameRateRange is available from iOS 15.
            set_range(object);
            let runloop = obj0(objc_getClass(c"NSRunLoop".as_ptr()), c"mainRunLoop");
            let mode = NSRunLoopCommonModes;
            if runloop.is_null() || mode.is_null() { return None; }
            LAST_TICK.with(|tick| tick.set(None));
            void2(object, c"addToRunLoop:forMode:", runloop, mode);
            Some(result)
        }
    }
}
impl Drop for DisplayLink {
    fn drop(&mut self) {
        // Created and destroyed on the UIKit main thread. Invalidation removes
        // the source from its run loop and breaks the display-link target retain.
        unsafe { void0(self.object, c"invalidate"); void0(self.object, c"release"); }
    }
}

pub(crate) fn request(on: bool) { REQUESTED.store(on, Relaxed); }
pub(crate) fn owns_frame() -> bool { REQUESTED.load(Relaxed) && OWNS_FRAME.load(Relaxed) }
pub(crate) fn totals() -> (u64, u64, u64) {
    (CALLBACKS.load(Relaxed), ADMITTED.load(Relaxed), FALLBACKS.load(Relaxed))
}
pub(crate) fn step(eligible: bool) -> Option<(bool, Instant)> {
    OWNS_FRAME.store(false, Relaxed);
    let main = MainThreadMarker::new()?;
    LINK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !eligible || !REQUESTED.load(Relaxed) {
            if slot.take().is_some() { LAST_TICK.with(|tick| tick.set(None)); }
            return None;
        }
        if FAILED.with(Cell::get) { return None; }
        if slot.is_none() {
            *slot = DisplayLink::new(main);
            if slot.is_none() {
                FAILED.with(|f| f.set(true));
                FALLBACKS.fetch_add(1, Relaxed);
                tracing::warn!("Platinum CADisplayLink unavailable; retaining timer pacing");
                return None;
            }
            tracing::info!("Platinum CADisplayLink requested at 60 Hz");
        }
        let link = slot.as_mut().unwrap();
        let tick = LAST_TICK.with(Cell::get);
        let now = Instant::now();
        let deadline = tick.unwrap_or(link.created) + WATCHDOG;
        if now >= deadline {
            // Fail open to the established timer/handoff path. Never leave the
            // app waiting indefinitely for a lost native source.
            *slot = None;
            LAST_TICK.with(|t| t.set(None));
            FAILED.with(|f| f.set(true));
            FALLBACKS.fetch_add(1, Relaxed);
            tracing::warn!("Platinum CADisplayLink watchdog expired; retaining timer pacing");
            return None;
        }
        let fresh = tick.is_some() && tick != link.consumed;
        let mut admit = false;
        if fresh {
            link.consumed = tick;
            admit = link.admitted.is_none_or(|last| now.saturating_duration_since(last) >= MIN_INTERVAL);
            if admit {
                link.admitted = Some(now);
                ADMITTED.fetch_add(1, Relaxed);
                OWNS_FRAME.store(true, Relaxed);
            }
        }
        Some((admit, deadline))
    })
}
