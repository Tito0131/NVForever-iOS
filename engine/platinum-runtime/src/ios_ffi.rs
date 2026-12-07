//! Narrow C ABI for the standalone UIKit lifecycle harness; no gameplay data.
//! Build directly as a static library with panic=abort. All calls are main-only.
#[path = "lib.rs"] pub mod runtime;
use runtime::{AppState, LifecycleAdapter, Phase};
use std::cell::RefCell;
thread_local! { static OWNER: RefCell<Option<LifecycleAdapter>> = const { RefCell::new(None) }; }
// pthread_main_np is a Darwin API. No pointer is passed and it has no ownership effects.
#[cfg(target_os = "ios")]
extern "C" { fn pthread_main_np() -> std::ffi::c_int; }
fn on_main() -> bool {
    #[cfg(target_os = "ios")]
    { unsafe { pthread_main_np() == 1 } }
    #[cfg(not(target_os = "ios"))]
    { false } // No pretend UIKit support on host.
}
fn with_owner(f: impl FnOnce(&mut Option<LifecycleAdapter>) -> i32) -> i32 {
    if !on_main() { return -1; }
    OWNER.try_with(|o| o.try_borrow_mut().map(|mut x| f(&mut x)).unwrap_or(-2)).unwrap_or(-2)
}
fn state(n: i32) -> Option<AppState> {
    match n { 0=>Some(AppState::Active),1=>Some(AppState::Inactive),2=>Some(AppState::Background),_=>None }
}
fn phase(a: &LifecycleAdapter) -> i32 {
    match a.runtime().phase() { Phase::Booting=>0, Phase::Inactive=>1, Phase::Active=>2, Phase::Background=>3, Phase::Stopped=>4 }
}
#[no_mangle]
pub extern "C" fn platinum_runtime_init(observed: i32) -> i32 {
    let Some(observed) = state(observed) else { return -3; };
    with_owner(|slot| {
        if slot.is_some() { return -4; }
        match LifecycleAdapter::new(observed) { Ok(a)=>{ *slot=Some(a); 0 }, Err(_)=>-5 }
    })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_observe(observed: i32) -> i32 {
    let Some(observed) = state(observed) else { return -3; };
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.observe(observed).map(|_| phase(a)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_ready() -> i32 {
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.ready().map(|_| phase(a)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_stop() -> i32 {
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.stop().map(|_| phase(a)).unwrap_or(-5),None=>-4 })
}

/// Release only after a terminal stop; reconnection gets a distinct session.
/// No worker references to OWNER are permitted.
#[no_mangle]
pub extern "C" fn platinum_runtime_release() -> i32 {
    with_owner(|slot| match slot.as_ref() {
        Some(a) if a.runtime().phase() == Phase::Stopped => { *slot = None; 0 },
        Some(_) => -6,
        None => -4,
    })
}
