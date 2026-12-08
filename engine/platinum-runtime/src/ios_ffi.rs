//! Main-thread-only C ABI for isolated UIKit runtime and timing probe.
#[path = "lib.rs"] pub mod runtime;
#[cfg(target_os = "ios")]
#[path = "scheduler_bench.rs"] mod scheduler_bench;
#[cfg(target_os = "ios")]
#[path = "memory_bench.rs"] mod memory_bench;
#[cfg(target_os = "ios")]
#[path = "scene_bench.rs"] mod scene_bench;
use runtime::{AppState, LifecycleAdapter, Phase};
use runtime::timing::{Clock, Cadence, Mode, SampleKind};
use std::cell::RefCell;
struct Owner {
    lifecycle: LifecycleAdapter,
    clock: Clock,
    cadence: Cadence,
}
thread_local! { static OWNER: RefCell<Option<Owner>> = const { RefCell::new(None) }; }
#[cfg(target_os = "ios")]
extern "C" { fn pthread_main_np() -> std::ffi::c_int; }
fn on_main() -> bool {
    #[cfg(target_os = "ios")]
    { unsafe { pthread_main_np() == 1 } }
    #[cfg(not(target_os = "ios"))]
    { false }
}
fn with_owner(f: impl FnOnce(&mut Option<Owner>) -> i32) -> i32 {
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
        match (LifecycleAdapter::new(observed), Cadence::new(60)) {
            (Ok(lifecycle), Ok(cadence)) => {
                *slot=Some(Owner { lifecycle, clock:Clock::new(), cadence }); 0
            }
            _=>-5
        }
    })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_observe(observed: i32) -> i32 {
    let Some(observed) = state(observed) else { return -3; };
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.lifecycle.observe(observed).map(|_| phase(&a.lifecycle)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_ready() -> i32 {
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.lifecycle.ready().map(|_| phase(&a.lifecycle)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_stop() -> i32 {
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.lifecycle.stop().map(|_| phase(&a.lifecycle)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_release() -> i32 {
    with_owner(|slot| match slot.as_ref() {
        Some(a) if a.lifecycle.runtime().phase() == Phase::Stopped => { *slot = None; 0 },
        Some(_) => -6,
        None => -4,
    })
}

/// By-value C ABI: no pointer ownership, shared buffers or borrowed references.
/// Cadence is synthetic 60Hz work permission only, never a real gameplay tick.
#[repr(C)]
#[derive(Default)]
pub struct TimingReading {
    pub status: i32,
    pub kind: u32,
    pub granted: u32,
    pub reserved: u32,
    pub wall_ns: u64,
    pub active_ns: u64,
    pub world_ns: u64,
    pub pending_credit: u64,
}
#[no_mangle]
pub extern "C" fn platinum_timing_sample(now_ns: u64, mode: u32) -> TimingReading {
    let mut out = TimingReading::default();
    let mode = match mode { 0=>Mode::World,1=>Mode::Menu,_=>{out.status=-3;return out;} };
    out.status = with_owner(|slot| {
        let Some(owner) = slot.as_mut() else { return -4; };
        let Ok(sample) = owner.clock.sample(now_ns, owner.lifecycle.runtime(), mode) else {
            return -7;
        };
        if sample.kind == SampleKind::World {
            let Ok(grants) = owner.cadence.offer(sample.world_candidate_ns(), 4) else {
                return -8;
            };
            out.granted = grants.granted;
        }
        out.kind = match sample.kind {
            SampleKind::First=>0, SampleKind::Rebase=>1, SampleKind::Blocked=>2,
            SampleKind::World=>3, SampleKind::Menu=>4,
        };
        out.wall_ns=sample.wall_ns;
        out.active_ns=sample.active_ns();
        out.world_ns=sample.world_candidate_ns();
        out.pending_credit=owner.cadence.pending_credit();
        0
    });
    out
}
