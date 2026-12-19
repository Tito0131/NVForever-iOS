//! wgpu's clean-up of finished GPU work, moved off the render thread (#1427).
//!
//! [documented: wgpu-core 30.0.1 `device/queue.rs` `Queue::submit`, `device/life.rs`
//! `triage_submissions`] Each `Queue::submit` ends by polling the device: the submissions
//! the GPU has finished since the last poll are dropped there, with every resource
//! reference their command buffers held ("drop command buffer trackers"). Bevy polls the
//! device nowhere else, so that work runs on the render thread inside every frame's
//! `queue_submit`. [observed 2026-11-03, docs/design/frame-rate-audit.md §5] It was about
//! 0.8 ms of `queue_submit`'s 1.2 ms at Goodsprings.
//!
//! A dedicated thread polls the device without waiting so finished submissions can
//! be dropped off the render thread. The desktop path polls periodically; the iOS
//! completion-driven path receives native fence notifications, batched per render
//! update when enabled, and retains its busy/idle watchdog. Queue submission also
//! maintains completed work. Fence signals, mappings and work-done notices retain
//! their normal contracts; nothing drawn changes.
//!
//! [`quiet`]: a caller that needs no Vulkan call from this thread for a while (DLSS Frame
//! Generation's live switch, `slSetFeatureLoaded`, "no other DXGI/D3D/Vulkan APIs should be
//! invoked in parallel", Streamline's `sl_core_api.h:130-131`) holds the gate's write side; each
//! poll holds its read side. Pipeline creation holds the same read side in vendored
//! `bevy_render::render_resource::pipeline_cache::create_pipeline_task`.
//!
//! [`stop`]: `main` ends the thread and waits for it once `App::run` has returned, before
//! `dlss::shutdown` and before `main` returns (#1825). Left running, it went on polling
//! while the process exited, and on Linux `exit` runs the libraries' destructors with every
//! other thread still going: NVIDIA's driver tore its state down under a poll in
//! `vkGetSemaphoreCounterValue` [observed: a player's core dump, RTX 4060, driver
//! 615.78.08, 2026-11-19: SIGSEGV at fault address 0xa0 in `libnvidia-glcore`, the `gpu poll`
//! thread in `wgpu_hal::vulkan` `get_fence_value`], so every run ended in SIGSEGV after
//! "the game exited normally". Windows ends the other threads before any DLL detaches,
//! which is why it never showed there [documented: Microsoft Learn, "Terminating a
//! Process": `ExitProcess` terminates the other threads, then sends `DLL_PROCESS_DETACH`].
//! The thread holds a clone of the device, dropped as it ends; Streamline keeps clones of its
//! own until after `slShutdown` (dlss/mod.rs "Shutdown"), so the device outlives that either way.

use bevy::prelude::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::{Render, RenderApp, RenderSystems};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLockWriteGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use bevy::render::render_resource::RENDER_DEVICE_API_GATE as GATE;

/// No poll or pipeline creation from task threads until the guard is dropped (the module comment).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn quiet() -> RwLockWriteGuard<'static, ()> {
    GATE.write().unwrap_or_else(PoisonError::into_inner)
}

/// How long the thread sleeps between polls.
const PERIOD: Duration = Duration::from_millis(1);
const IDLE_MAX:Duration=Duration::from_millis(4);
// Native completions are the primary wake source on iOS. A bounded watchdog
// still services map_async and submissions racing their registration, even
// when there is no new GPU completion. Never wait for the whole device.
const COMPLETION_BUSY_WATCHDOG:Duration=Duration::from_millis(16);
const COMPLETION_IDLE_WATCHDOG:Duration=Duration::from_millis(32);

fn completion_poll_delay(empty: bool) -> Duration {
    if empty { COMPLETION_IDLE_WATCHDOG } else { COMPLETION_BUSY_WATCHDOG }
}
#[cfg(target_os="ios")]
static COMPLETION_POLLS: std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os="ios")]
pub(crate) fn completion_poll_count()->u64 { COMPLETION_POLLS.load(Ordering::Relaxed) }
#[cfg(target_os="ios")]
struct CompletionRegistration;
#[cfg(target_os="ios")]
impl Drop for CompletionRegistration {
    fn drop(&mut self) { wgpu::hal::metal::platinum_set_completion_poller(None); }
}

fn next_poll_delay(adaptive:bool,empty:bool,last:Duration)->Duration {
    if adaptive&&empty {last.saturating_mul(2).min(IDLE_MAX)}else{PERIOD}
}

pub struct GpuPollPlugin;

impl Plugin for GpuPollPlugin {
    fn build(&self, app: &mut App) {
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(Render, start_poll.in_set(RenderSystems::Cleanup));
        }
    }
}

/// Starts the polling thread once the render device is there.
fn start_poll(device: Res<RenderDevice>, mut started: Local<bool>) {
    if std::mem::replace(&mut *started, true) {
        return;
    }
    let device = device.wgpu_device().clone();
    #[cfg(target_os="ios")]
    let adaptive=crate::ios_platform::a19_profile()&&crate::ios_platform::platinum_gameplay_renderer_enabled();
    #[cfg(not(target_os="ios"))]
    let adaptive=false;
    #[cfg(target_os="ios")]
    let completion_driven=adaptive && crate::ios_platform::completion_driven_gpu_poll();
    #[cfg(not(target_os="ios"))]
    let completion_driven=false;
    let spawned = Poller::spawn_with_policy(adaptive, completion_driven, move || {
        let _gate = GATE.read().unwrap_or_else(PoisonError::into_inner);
        device.poll(wgpu::PollType::Poll)
            .map(|status|status.is_queue_empty()).map_err(|e| e.to_string())
    });
    match spawned {
        Ok(p) => *POLLER.lock().unwrap_or_else(PoisonError::into_inner) = Some(p),
        Err(e) => warn!("gpu poll: no thread, {e}"),
    }
}

/// End the polling thread and wait for it (the module comment, [`stop`]). Does nothing when it
/// never started or has already been stopped.
pub fn stop() {
    let poller = POLLER.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(p) = poller {
        p.stop();
    }
}

/// The polling thread while it runs.
static POLLER: Mutex<Option<Poller>> = Mutex::new(None);

/// A dedicated cleanup thread using either periodic polls or native completion
/// notifications plus a bounded watchdog, until stopped or until polling fails.
struct Poller {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

#[cfg(target_os = "ios")]
pub(crate) static POLL_CPU: bevy::render::platinum_thread_cpu::ThreadCpuSamples =
    bevy::render::platinum_thread_cpu::ThreadCpuSamples::new();

impl Poller {
    #[cfg(test)]
    fn spawn(mut poll: impl FnMut() -> Result<(), String> + Send + 'static) -> std::io::Result<Self> {
        Self::spawn_with_idle(false, move ||poll().map(|_|false))
    }

    #[cfg(test)]
    fn spawn_with_idle(adaptive:bool,poll: impl FnMut() -> Result<bool, String> + Send + 'static) -> std::io::Result<Self> {
        Self::spawn_with_policy(adaptive,false,poll)
    }

    fn spawn_with_policy(adaptive:bool,completion_driven:bool,mut poll: impl FnMut() -> Result<bool, String> + Send + 'static) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::Builder::new().name("gpu poll".into()).spawn(move || {
            #[cfg(target_os="ios")]
            let _registration=if completion_driven {
                wgpu::hal::metal::platinum_set_completion_poller(Some(std::thread::current()));
                Some(CompletionRegistration)
            } else { None };
            #[cfg(target_os = "ios")]
            let mut cpu_meter = bevy::render::platinum_thread_cpu::ThreadCpuMeter::new(&POLL_CPU);
            let mut delay=PERIOD;
            while !stopping.load(Ordering::Acquire) {
                std::thread::park_timeout(delay);
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                #[cfg(target_os="ios")]
                if completion_driven { COMPLETION_POLLS.fetch_add(1,Ordering::Relaxed); }
                match poll() {
                    Ok(empty)=>{delay=if completion_driven { completion_poll_delay(empty) } else { next_poll_delay(adaptive,empty,delay) };}
                    Err(e)=>{warn!("gpu poll: stopped, {e}");break;}
                }
                #[cfg(target_os = "ios")]
                cpu_meter.completed(&POLL_CPU);
            }
            #[cfg(target_os = "ios")]
            POLL_CPU.clear();
        })?;
        Ok(Self { stop, thread })
    }

    /// Ask the thread to end and wait until it has: a poll under way finishes first, then
    /// `poll` (and the device it holds) is dropped on that thread.
    fn stop(self) {
        self.stop.store(true, Ordering::Release);
        self.thread.thread().unpark();
        if self.thread.join().is_err() {
            warn!("gpu poll: the thread panicked");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Poller;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Dropped when the poller's closure is: stands in for the device it holds.
    struct Held(Arc<AtomicUsize>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn idle_polling_backs_off_only_on_empty_queue() {
        use super::{next_poll_delay,PERIOD,IDLE_MAX};
        let idle=next_poll_delay(true,true,PERIOD);
        assert_eq!(idle,Duration::from_millis(2));
        assert_eq!(next_poll_delay(true,true,idle),IDLE_MAX);
        assert_eq!(next_poll_delay(true,true,IDLE_MAX),IDLE_MAX);
        assert_eq!(next_poll_delay(true,false,IDLE_MAX),PERIOD);
        assert_eq!(next_poll_delay(false,true,IDLE_MAX),PERIOD);
    }

    #[test]
    fn completion_watchdog_services_busy_and_idle_without_millisecond_polling() {
        use super::{completion_poll_delay, PERIOD};
        assert_eq!(completion_poll_delay(false), Duration::from_millis(16));
        assert_eq!(completion_poll_delay(true), Duration::from_millis(32));
        assert!(completion_poll_delay(false) > PERIOD);
    }

    #[test]
    fn stop_ends_the_thread_and_drops_what_it_holds_before_returning() {
        let polls = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let (p, held) = (Arc::clone(&polls), Held(Arc::clone(&dropped)));
        let poller = Poller::spawn(move || {
            let _ = &held;
            p.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        let start = Instant::now();
        while polls.load(Ordering::SeqCst) < 3 {
            assert!(start.elapsed() < Duration::from_secs(10), "the poller never polled");
            std::thread::yield_now();
        }
        poller.stop();
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "the closure (and so the device) is dropped by the time stop returns");
        let after = polls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(polls.load(Ordering::SeqCst), after, "no poll after stop");
    }

    #[test]
    fn a_failed_poll_ends_the_thread_and_stop_still_returns() {
        let poller = Poller::spawn(|| Err("device lost".into())).unwrap();
        poller.stop();
    }
}
