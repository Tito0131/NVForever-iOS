//! Platinum's main-run-loop display admission, not a second frame limiter.
//! Apple CADisplayLink supplies timing without acquiring a CAMetalDrawable;
//! CAMetalDisplayLink is deferred until the renderer owns drawable lifetime.
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use objc2_foundation::MainThreadMarker;

static REQUESTED: AtomicU32 = AtomicU32::new(0);
static OWNED_HZ: AtomicU32 = AtomicU32::new(0);
static CALLBACKS: AtomicU64 = AtomicU64::new(0);
static ADMITTED: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);
const WATCHDOG: Duration = Duration::from_millis(200);
const RETRY_DELAYS_SECS: [u64; 4] = [5, 15, 30, 60];

// Retry transient starvation without repeatedly stalling gameplay or
// recreating a source forever. Reset only at lifecycle/eligibility changes.
#[derive(Clone, Copy, Default)]
struct Recovery {
    failures: usize,
    retry_at: Option<Instant>,
}
impl Recovery {
    fn failed(&mut self, now: Instant) {
        self.retry_at = RETRY_DELAYS_SECS.get(self.failures)
            .map(|&secs| now + Duration::from_secs(secs));
        self.failures = self.failures.saturating_add(1);
    }
    fn ready(self, now: Instant) -> bool {
        self.failures == 0 || self.retry_at.is_some_and(|at| now >= at)
    }
}
// Use the display's target timestamps, not CPU arrival intervals. Allow
// sub-millisecond timestamp rounding while rejecting extra 120 Hz ticks.
fn native_rate(cap: u32) -> u32 {
    if matches!(cap, 30 | 60) { cap } else { 0 }
}
fn owns_target(requested: u32, admitted: u32) -> bool {
    requested != 0 && requested == admitted
}
const MAX_EXPIRED_TICKS: u8 = 4;
static RATE_REJECTS: AtomicU64 = AtomicU64::new(0);
static EXPIRED_TICKS: AtomicU64 = AtomicU64::new(0);
static DEADLINE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static LAST_HEADROOM_US: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tick { arrival: Instant, target: f64 }

fn valid_target(target: f64, media_now: f64) -> bool {
    target.is_finite() && media_now.is_finite() && target > media_now
}
fn cadence_allows(last: Option<f64>, target: f64, hz: u32) -> bool {
    native_rate(hz) != 0
        && last.is_none_or(|last| target - last >= 1.0 / f64::from(hz) - 0.0005)
}

type Obj = *mut c_void;
#[link(name = "QuartzCore", kind = "framework")]
extern "C" { fn CACurrentMediaTime() -> f64; }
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
unsafe fn double0(o: Obj, s: &std::ffi::CStr) -> f64 {
    let f: unsafe extern "C" fn(Obj, Obj) -> f64 = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(s.as_ptr())) }
}
unsafe fn set_range(o: Obj, hz: u32) {
    let rate = hz as f32;
    let f: unsafe extern "C" fn(Obj, Obj, FrameRateRange) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(o, sel_registerName(c"setPreferredFrameRateRange:".as_ptr()), FrameRateRange { minimum: rate, maximum: rate, preferred: rate }) }
}

thread_local! {
    static LAST_TICK: Cell<Option<Tick>> = const { Cell::new(None) };
    static LIFECYCLE_EPOCH: Cell<u64> = const { Cell::new(0) };
    static RATE: Cell<u32> = const { Cell::new(0) };
    static LINK: RefCell<Option<DisplayLink>> = const { RefCell::new(None) };
    static RECOVERY: Cell<Recovery> = const { Cell::new(Recovery { failures: 0, retry_at: None }) };
}
unsafe extern "C" fn display_tick(_target: Obj, _selector: Obj, link: Obj) {
    // No engine calls, event-loop re-entry, allocation or backlog in this callback.
    let target = unsafe { double0(link, c"targetTimestamp") };
    let _ = LAST_TICK.try_with(|tick| tick.set(Some(Tick { arrival: Instant::now(), target })));
    CALLBACKS.fetch_add(1, Relaxed);
}
struct DisplayLink {
    object: Obj, created: Instant, consumed: Option<Tick>,
    admitted_target: Option<f64>, expired_in_a_row: u8,
}
impl DisplayLink {
    fn new(_main: MainThreadMarker, hz: u32) -> Option<Self> {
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
            let result = Self { object, created: Instant::now(), consumed: None, admitted_target: None, expired_in_a_row: 0 };
            // iOS 16+ deployment target; preferredFrameRateRange is available from iOS 15.
            set_range(object, hz);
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

pub(crate) fn request(cap: u32) { REQUESTED.store(native_rate(cap), Relaxed); }
pub(crate) fn target_hz() -> u32 { REQUESTED.load(Relaxed) }
pub(crate) fn owns_frame() -> bool { owns_target(target_hz(), OWNED_HZ.load(Relaxed)) }
pub(crate) fn totals() -> (u64, u64, u64) {
    (CALLBACKS.load(Relaxed), ADMITTED.load(Relaxed), FALLBACKS.load(Relaxed))
}
pub(crate) fn timing_totals() -> (u64,u64,u64,u64) {
    (RATE_REJECTS.load(Relaxed), EXPIRED_TICKS.load(Relaxed),
        DEADLINE_FALLBACKS.load(Relaxed), LAST_HEADROOM_US.load(Relaxed))
}
pub(crate) fn step(eligible: bool) -> Option<(bool, Instant)> {
    OWNED_HZ.store(0, Relaxed);
    let main = MainThreadMarker::new()?;
    let epoch = super::event_loop::platinum_lifecycle_stamp();
    let hz = target_hz();
    let lifecycle_changed = LIFECYCLE_EPOCH.with(|previous| previous.replace(epoch) != epoch);
    let rate_changed = RATE.with(|previous| previous.replace(hz) != hz);
    let changed = lifecycle_changed || rate_changed;
    LINK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if changed || !eligible || hz == 0 || epoch & 7 != 1 {
            if slot.take().is_some() { LAST_TICK.with(|tick| tick.set(None)); }
            RECOVERY.with(|r| r.set(Recovery::default()));
            LAST_HEADROOM_US.store(0, Relaxed);
        }
        if !eligible || hz == 0 || epoch & 7 != 1 {
            return None;
        }
        let recovery = RECOVERY.with(Cell::get);
        if slot.is_none() {
            if !recovery.ready(Instant::now()) { return None; }
            *slot = DisplayLink::new(main, hz);
            if slot.is_none() {
                RECOVERY.with(|r| { let mut state = r.get(); state.failed(Instant::now()); r.set(state); });
                FALLBACKS.fetch_add(1, Relaxed);
                tracing::warn!("Platinum CADisplayLink unavailable; retaining timer pacing");
                return None;
            }
            tracing::info!("Platinum CADisplayLink requested at {hz} Hz");
        }
        let link = slot.as_mut().unwrap();
        let tick = LAST_TICK.with(Cell::get);
        let now = Instant::now();
        let deadline = tick.map_or(link.created, |t| t.arrival) + WATCHDOG;
        if now >= deadline {
            // Fail open to the established timer/handoff path. Never leave the
            // app waiting indefinitely for a lost native source.
            *slot = None;
            LAST_TICK.with(|t| t.set(None));
            RECOVERY.with(|r| { let mut state = r.get(); state.failed(Instant::now()); r.set(state); });
            FALLBACKS.fetch_add(1, Relaxed);
            tracing::warn!("Platinum CADisplayLink watchdog expired; retaining timer pacing");
            return None;
        }
        let mut admit = false;
        if let Some(tick) = tick.filter(|tick| Some(*tick) != link.consumed) {
            link.consumed = Some(tick);
            let media_now = unsafe { CACurrentMediaTime() };
            if !valid_target(tick.target, media_now) {
                EXPIRED_TICKS.fetch_add(1, Relaxed);
                LAST_HEADROOM_US.store(0, Relaxed);
                link.expired_in_a_row = link.expired_in_a_row.saturating_add(1);
                if link.expired_in_a_row >= MAX_EXPIRED_TICKS {
                    *slot = None;
                    LAST_TICK.with(|t| t.set(None));
                    RECOVERY.with(|r| { let mut state = r.get(); state.failed(Instant::now()); r.set(state); });
                    DEADLINE_FALLBACKS.fetch_add(1, Relaxed);
                    tracing::warn!("Platinum CADisplayLink repeatedly missed its target; retaining timer pacing");
                    return None;
                }
            } else {
                link.expired_in_a_row = 0;
                if cadence_allows(link.admitted_target, tick.target, hz) {
                    link.admitted_target = Some(tick.target);
                    LAST_HEADROOM_US.store(((tick.target-media_now)*1_000_000.0) as u64, Relaxed);
                    ADMITTED.fetch_add(1, Relaxed);
                    OWNED_HZ.store(hz, Relaxed);
                    admit = true;
                } else {
                    RATE_REJECTS.fetch_add(1, Relaxed);
                }
            }
        }
        // Both initial attachment and retries are probes until the first
        // usable callback. The timer remains the owner during this window:
        // starting a display link must not itself introduce a 200 ms stall.
        if !admit && link.admitted_target.is_none() {
            return None;
        }
        Some((admit, deadline))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_targets_admit_sixty_and_reject_extra_120_hz_ticks() {
        let t = 100.0;
        assert!(cadence_allows(None,t,60));
        assert!(!cadence_allows(Some(t),t + 1.0/120.0,60));
        assert!(cadence_allows(Some(t),t + 1.0/60.0,60));
        assert!(cadence_allows(Some(t),t + 1.0/30.0,60));
        assert!(!cadence_allows(Some(t),t,60));
    }
    #[test]
    fn supported_rates_and_ownership_follow_thermal_transitions() {
        for cap in [0, 20, 24, 45, 90, 120] {
            assert_eq!(native_rate(cap), 0);
            assert!(!owns_target(native_rate(cap), 60));
        }
        for hz in [30, 60] {
            assert_eq!(native_rate(hz), hz);
            assert!(owns_target(hz, hz));
            assert!(!owns_target(hz, 0));
            assert!(!owns_target(hz, if hz == 30 {60} else {30}));
        }
        assert!(!owns_target(0, 0));
    }
    #[test]
    fn thirty_hertz_rejects_extra_sixty_and_120_hertz_ticks() {
        let t=100.0;
        for divisor in [120.0, 60.0, 45.0] {
            assert!(!cadence_allows(Some(t), t + 1.0/divisor, 30));
        }
        assert!(cadence_allows(Some(t), t + 1.0/30.0, 30));
        assert!(cadence_allows(Some(t), t + 1.0/20.0, 30));
    }
    #[test]
    fn watchdog_recovery_is_bounded_and_respects_cooldown() {
        let now = Instant::now();
        let mut r = Recovery::default();
        assert!(r.ready(now));
        for delay in RETRY_DELAYS_SECS {
            r.failed(now);
            assert_ne!(r.failures, 0);
            assert!(!r.ready(now + Duration::from_secs(delay - 1)));
            assert!(r.ready(now + Duration::from_secs(delay)));
        }
        r.failed(now);
        assert!(!r.ready(now + Duration::from_secs(3600)));
        assert!(Recovery::default().ready(now));
    }
    #[test]
    fn expired_and_invalid_targets_are_not_admitted() {
        assert!(valid_target(1.016,1.0));
        assert!(!valid_target(1.0,1.0));
        assert!(!valid_target(1.0,1.016));
        assert!(!valid_target(f64::NAN,1.0));
    }
}
