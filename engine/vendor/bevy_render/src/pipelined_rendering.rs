use core::panic::AssertUnwindSafe;
use std::panic::{catch_unwind, resume_unwind};

use async_channel::{Receiver, Sender};

use bevy_app::{App, AppExit, Plugin, SubApp};
use bevy_derive::AppLabel;
use bevy_ecs::{
    resource::Resource,
    schedule::MainThreadExecutor,
    world::{Mut, World},
};
use bevy_tasks::ComputeTaskPool;

use crate::RenderApp;

#[cfg(target_os = "ios")]
#[path = "platinum_handoff_policy.rs"]
mod platinum_handoff_policy;

/// Explicit mobile frame admission. The main world selects the cap; the
/// returned render world is paced immediately before its next channel send.
#[cfg(target_os = "ios")]
#[derive(Resource, Default)]
pub struct PlatinumFrameAdmission {
    cap: u32,
    last_send: Option<std::time::Instant>,
    timer_credit: std::time::Duration,
}

#[cfg(target_os = "ios")]
impl PlatinumFrameAdmission {
    pub fn set_cap(&mut self, cap: u32) {
        if cap != self.cap { self.timer_credit = std::time::Duration::ZERO; }
        // A zero cap delegates pacing (e.g. to CADisplayLink); it does not
        // erase the previous physical handoff. A new thermal/manual cap
        // must apply to that actual handoff, including the first transition.
        self.cap = cap;
    }
    pub fn active(&self) -> bool { self.cap != 0 }
    fn note_send(&mut self, now: std::time::Instant) { self.last_send = Some(now); }
}

#[cfg(all(target_os = "ios", test))]
mod platinum_owner_transition_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn native_handoffs_preserve_the_first_thermal_timer_deadline() {
        let t = Instant::now();
        let mut pace = PlatinumFrameAdmission::default();
        pace.set_cap(60);
        pace.note_send(t);
        pace.timer_credit = Duration::from_micros(400);
        pace.set_cap(0);
        assert!(!pace.active());
        assert_eq!(pace.timer_credit, Duration::ZERO);
        let native_send = t + Duration::from_millis(17);
        pace.note_send(native_send);
        assert_eq!(platinum_handoff_policy::corrected_remaining(
            pace.last_send, pace.cap, native_send, pace.timer_credit), Duration::ZERO);
        pace.set_cap(30);
        assert_eq!(platinum_handoff_policy::corrected_remaining(
            pace.last_send, pace.cap, native_send + Duration::from_millis(10), pace.timer_credit),
            Duration::from_secs_f64(1.0/30.0) - Duration::from_millis(10));
        // A resume after a long gap must not create catch-up debt.
        assert_eq!(platinum_handoff_policy::corrected_remaining(
            pace.last_send, pace.cap, native_send + Duration::from_secs(2), pace.timer_credit),
            Duration::ZERO);
    }
}

#[cfg(target_os = "ios")]
pub static PLATINUM_RENDER_CPU: crate::platinum_thread_cpu::ThreadCpuSamples =
    crate::platinum_thread_cpu::ThreadCpuSamples::new();

#[cfg(target_os = "ios")]
static ADMISSION_SLEEP_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static ADMISSION_WAITS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static IDLE_PARK_WAITS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_idle_park_waits() -> u64 {
    IDLE_PARK_WAITS.load(core::sync::atomic::Ordering::Relaxed)
}
#[cfg(target_os = "ios")]
pub fn platinum_admission_sleep_us() -> u64 {
    ADMISSION_SLEEP_US.swap(0, core::sync::atomic::Ordering::Relaxed)
}
#[cfg(target_os = "ios")]
pub fn platinum_admission_waits() -> u64 {
    ADMISSION_WAITS.load(core::sync::atomic::Ordering::Relaxed)
}

#[cfg(target_os = "ios")]
fn pace_render_admission(world: &mut World) {
    use core::sync::atomic::Ordering::Relaxed;
    use std::time::Instant;
    let Some(mut pace) = world.get_resource_mut::<PlatinumFrameAdmission>() else { return; };
    let now = Instant::now();
    let wait = platinum_handoff_policy::corrected_remaining(pace.last_send, pace.cap, now, pace.timer_credit);
    // A workload-late frame must not carry timing credit forward.
    pace.timer_credit = std::time::Duration::ZERO;
    if !wait.is_zero() {
        std::thread::sleep(wait);
        let elapsed = now.elapsed();
        pace.timer_credit = platinum_handoff_policy::timer_credit(pace.cap, wait, elapsed);
        ADMISSION_SLEEP_US.store(elapsed.as_micros() as u64, Relaxed);
        ADMISSION_WAITS.fetch_add(1, Relaxed);
    }
}

/// A Label for the sub app that runs the parts of pipelined rendering that need to run on the main thread.
///
/// The Main schedule of this app can be used to run logic after the render schedule starts, but
/// before I/O processing. This can be useful for something like frame pacing.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, AppLabel, Default)]
pub struct RenderExtractApp;

/// Channels used by the main app to send and receive the render app.
#[derive(Resource)]
pub struct RenderAppChannels {
    app_to_render_sender: Sender<SubApp>,
    render_to_app_receiver: Receiver<SubApp>,
    render_app_in_render_thread: bool,
    /// Pumped during shutdown so the render app's main-thread tasks can finish.
    main_thread_executor: MainThreadExecutor,
}

impl RenderAppChannels {
    /// Create a `RenderAppChannels` from a [`async_channel::Receiver`] and [`async_channel::Sender`].
    ///
    /// `main_thread_executor` must be the [`MainThreadExecutor`] shared with the render world.
    /// It is pumped during shutdown so the final render update can complete.
    pub fn new(
        app_to_render_sender: Sender<SubApp>,
        render_to_app_receiver: Receiver<SubApp>,
        main_thread_executor: MainThreadExecutor,
    ) -> Self {
        Self {
            app_to_render_sender,
            render_to_app_receiver,
            render_app_in_render_thread: false,
            main_thread_executor,
        }
    }

    /// Send the `render_app` to the rendering thread.
    pub fn send_blocking(&mut self, render_app: SubApp) {
        self.app_to_render_sender.send_blocking(render_app).unwrap();
        self.render_app_in_render_thread = true;
    }

    /// A completed render world can be received without spawning a wait task.
    /// Empty/closed channels leave ownership unchanged; caller uses the
    /// existing executor-pumping receive to handle waits and thread failure.
    #[cfg(any(target_os="ios",test))]
    fn try_recv_ready(&mut self)->Option<SubApp>{
        let render_app=self.render_to_app_receiver.try_recv().ok()?;
        self.render_app_in_render_thread=false;
        Some(render_app)
    }

    /// Receive the `render_app` from the rendering thread.
    /// Return `None` if the render thread has panicked.
    pub async fn recv(&mut self) -> Option<SubApp> {
        let render_app = self.render_to_app_receiver.recv().await.ok()?;
        self.render_app_in_render_thread = false;
        Some(render_app)
    }
}

impl Drop for RenderAppChannels {
    fn drop(&mut self) {
        if self.render_app_in_render_thread {
            // The render world's non-send data was initialized on the main thread,
            // so wait for the render app to return and drop it here.
            //
            // A blocking receive would deadlock if the final render update has queued
            // main-thread tasks. Pump their executor while waiting, as renderer_extract does.
            let result = catch_unwind(AssertUnwindSafe(|| {
                ComputeTaskPool::get().scope_with_executor(
                    true,
                    Some(&self.main_thread_executor.0),
                    |scope| {
                        scope.spawn(async { self.render_to_app_receiver.recv().await.ok() });
                    },
                );
            }));

            if let Err(payload) = result {
                if std::thread::panicking() {
                    // The scope and the recovered render app's destructors can panic.
                    // Preserve an existing panic instead of aborting with a double panic.
                    // Even dropping the new panic's payload could panic again.
                    core::mem::forget(payload);
                } else {
                    resume_unwind(payload);
                }
            }
        }
    }
}

/// The [`PipelinedRenderingPlugin`] can be added to your application to enable pipelined rendering.
///
/// This moves rendering into a different thread, so that the Nth frame's rendering can
/// be run at the same time as the N + 1 frame's simulation.
///
/// ```text
/// |--------------------|--------------------|--------------------|--------------------|
/// | simulation thread  | frame 1 simulation | frame 2 simulation | frame 3 simulation |
/// |--------------------|--------------------|--------------------|--------------------|
/// | rendering thread   |                    | frame 1 rendering  | frame 2 rendering  |
/// |--------------------|--------------------|--------------------|--------------------|
/// ```
///
/// The plugin is dependent on the [`RenderApp`] added by [`crate::RenderPlugin`] and so must
/// be added after that plugin. If it is not added after, the plugin will do nothing.
///
/// A single frame of execution looks something like below
///
/// ```text
/// |---------------------------------------------------------------------------|
/// |      |         | RenderExtractApp schedule | winit events | main schedule |
/// | sync | extract |----------------------------------------------------------|
/// |      |         | extract commands | rendering schedule                    |
/// |---------------------------------------------------------------------------|
/// ```
///
/// - `sync` is the step where the entity-entity mapping between the main and render world is updated.
///   This is run on the main app's thread. For more information checkout [`SyncWorldPlugin`].
/// - `extract` is the step where data is copied from the main world to the render world.
///   This is run on the main app's thread.
/// - On the render thread, we first apply the `extract commands`. This is not run during extract, so the
///   main schedule can start sooner.
/// - Then the `rendering schedule` is run. See [`RenderSystems`](crate::RenderSystems) for the standard steps in this process.
/// - In parallel to the rendering thread the [`RenderExtractApp`] schedule runs. By
///   default, this schedule is empty. But it is useful if you need something to run before I/O processing.
/// - Next all the `winit events` are processed.
/// - And finally the `main app schedule` is run.
/// - Once both the `main app schedule` and the `render schedule` are finished running, `extract` is run again.
///
/// [`SyncWorldPlugin`]: bevy_extract::sync_world::SyncWorldPlugin
#[derive(Default)]
pub struct PipelinedRenderingPlugin;

impl Plugin for PipelinedRenderingPlugin {
    fn build(&self, app: &mut App) {
        // Don't add RenderExtractApp if RenderApp isn't initialized.
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        app.insert_resource(MainThreadExecutor::new());

        let mut sub_app = SubApp::new();
        sub_app.set_extract(renderer_extract);
        app.insert_sub_app(RenderExtractApp, sub_app);
    }

    // Sets up the render thread and inserts resources into the main app used for controlling the render thread.
    fn cleanup(&self, app: &mut App) {
        // skip setting up when headless
        if app.get_sub_app(RenderExtractApp).is_none() {
            return;
        }

        let (app_to_render_sender, app_to_render_receiver) = async_channel::bounded::<SubApp>(1);
        let (render_to_app_sender, render_to_app_receiver) = async_channel::bounded::<SubApp>(1);

        let mut render_app = app
            .remove_sub_app(RenderApp)
            .expect("Unable to get RenderApp. Another plugin may have removed the RenderApp before PipelinedRenderingPlugin");

        // clone main thread executor to render world
        let executor = app.world().resource::<MainThreadExecutor>().clone();
        render_app.world_mut().insert_resource(executor.clone());

        render_to_app_sender.send_blocking(render_app).unwrap();

        app.insert_resource(RenderAppChannels::new(
            app_to_render_sender,
            render_to_app_receiver,
            executor,
        ));

        std::thread::Builder::new()
            .name("Render thread".into())
            .spawn(move || {
                #[cfg(target_os = "ios")]
                if std::env::var_os("NVF_IOS_NATIVE_WORKER_QOS").as_deref() == Some(std::ffi::OsStr::new("1")) {
                    // Public Darwin QoS: the render worker is deadline-sensitive
                    // but not the UI event thread. Preserve ordinary OS scheduling
                    // on failure and never pin it to a specific core.
                    unsafe extern "C" { fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: std::ffi::c_int) -> std::ffi::c_int; }
                    let result = unsafe { pthread_set_qos_class_self_np(0x19, 0) };
                    if result == 0 { bevy_log::info!("native iOS worker QoS: render UserInitiated"); }
                    else { bevy_log::warn!("native iOS worker QoS: render UserInitiated failed ({result})"); }
                }
                #[cfg(feature = "trace")]
                let _span = bevy_log::info_span!("render thread").entered();

                let compute_task_pool = ComputeTaskPool::get();
                #[cfg(target_os="ios")]
                let fast_receive=std::env::var_os("NVF_PLATINUM_GAMEPLAY_RENDERER").as_deref()!=Some(std::ffi::OsStr::new("0"));
                #[cfg(not(target_os="ios"))]
                let fast_receive=false;
                // Park only the dedicated render thread when it has returned its world.
                // Never replace the main-thread receive/executor pump: the active render
                // world may still need main-thread services while it is being returned.
                #[cfg(target_os="ios")]
                let idle_park=fast_receive && std::env::var_os("NVF_PLATINUM_RENDER_IDLE_PARK").as_deref()==Some(std::ffi::OsStr::new("1"));
                #[cfg(not(target_os="ios"))]
                let idle_park=false;
                #[cfg(target_os = "ios")]
                let mut cpu_meter = crate::platinum_thread_cpu::ThreadCpuMeter::new(&PLATINUM_RENDER_CPU);
                loop {
                    // Take an already queued world directly. While waiting,
                    // keep the original scope so this thread can still help
                    // compute tasks, and retain the existing closed-channel exit.
                    let ready=if fast_receive {app_to_render_receiver.try_recv().ok()}else{None};
                    let sent_app = if let Some(app)=ready {Some(Ok(app))}else if idle_park {
                        // The world is owned by the main thread now. Block until the next
                        // world is sent (or the channel closes); no scope/task wakeups.
                        #[cfg(target_os="ios")]
                        IDLE_PARK_WAITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                        Some(app_to_render_receiver.recv_blocking())
                    } else {
                        compute_task_pool.scope(|s| {
                            s.spawn(async { app_to_render_receiver.recv().await });
                        }).pop()
                    };
                    let Some(Ok(mut render_app)) = sent_app else {
                        break;
                    };

                    {
                        #[cfg(feature = "trace")]
                        let _sub_app_span =
                            bevy_log::info_span!("sub app", name = ?RenderApp).entered();
                        #[cfg(target_os="ios")]
                        let update_at=std::time::Instant::now();
                        #[cfg(target_os = "ios")]
                        wgpu::hal::metal::platinum_with_completion_batch(|| render_app.update());
                        #[cfg(not(target_os = "ios"))]
                        render_app.update();
                        // Publish before the channel send. The next update cannot
                        // begin until the consumer returns this exact SubApp.
                        #[cfg(target_os="ios")]
                        RENDER_UPDATE_US.store(update_at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,core::sync::atomic::Ordering::Relaxed);
                    }

                    if render_to_app_sender.send_blocking(render_app).is_err() {
                        break;
                    }
                    #[cfg(target_os = "ios")]
                    cpu_meter.completed(&PLATINUM_RENDER_CPU);
                }

                #[cfg(target_os = "ios")]
                PLATINUM_RENDER_CPU.clear();
                bevy_log::debug!("exiting pipelined rendering thread");
            })
            .expect("Failed to create render thread");
    }
}

// iOS diagnostics: latest receive, extraction and channel send wall durations.
// Receiving pumps main-thread tasks, so this is not an exclusive idle measurement.
#[cfg(target_os="ios")]
static HANDOFF_PHASE_US:[core::sync::atomic::AtomicU64;3]=[const{core::sync::atomic::AtomicU64::new(0)};3];
#[cfg(target_os="ios")]
static RENDER_UPDATE_US:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os="ios")]
static READY_RETURNS:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os="ios")]
static WAIT_RETURNS:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os="ios")]
static RETURNED_UPDATE_US:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
/// Latest successfully returned render update (zero for initial world) and
/// cumulative ready/wait path counts. Durations overlap main simulation.
#[cfg(target_os="ios")]
pub fn platinum_return_metrics()->(u64,u64,u64){
    use core::sync::atomic::Ordering::Relaxed;
    (RETURNED_UPDATE_US.swap(0,Relaxed),READY_RETURNS.load(Relaxed),WAIT_RETURNS.load(Relaxed))
}
#[cfg(target_os="ios")]
pub fn mojave_handoff_phases_us()->[u64;3] {
    core::array::from_fn(|i|HANDOFF_PHASE_US[i].swap(0,core::sync::atomic::Ordering::Relaxed))
}
#[cfg(target_os="ios")]
fn handoff_phase(i:usize,at:std::time::Instant){
    HANDOFF_PHASE_US[i].store(at.elapsed().as_micros() as u64,core::sync::atomic::Ordering::Relaxed);
}
// This function waits for the rendering world to be received,
// runs extract, and then sends the rendering world back to the render thread.
fn renderer_extract(app_world: &mut World, _world: &mut World) {
    app_world.resource_scope(|world, main_thread_executor: Mut<MainThreadExecutor>| {
        world.resource_scope(|world, mut render_channels: Mut<RenderAppChannels>| {
            // we use a scope here to run any main thread tasks that the render world still needs to run
            // while we wait for the render world to be received.
            #[cfg(target_os="ios")]
            let receive_at=std::time::Instant::now();
            #[cfg(target_os="ios")]
            let ready=render_channels.try_recv_ready();
            #[cfg(not(target_os="ios"))]
            let ready:Option<SubApp>=None;
            #[cfg(target_os="ios")]
            let was_ready=ready.is_some();
            let returned=ready.or_else(||ComputeTaskPool::get()
                .scope_with_executor(true, Some(&*main_thread_executor.0), |s| {
                    s.spawn(async { render_channels.recv().await });
                })
                .pop()
                .unwrap());
            if let Some(mut render_app) = returned {
                #[cfg(target_os="ios")]
                {
                    use core::sync::atomic::Ordering::Relaxed;
                    handoff_phase(0,receive_at);
                    if was_ready{READY_RETURNS.fetch_add(1,Relaxed);}else{WAIT_RETURNS.fetch_add(1,Relaxed);}
                    RETURNED_UPDATE_US.store(RENDER_UPDATE_US.swap(0,Relaxed),Relaxed);
                }
                #[cfg(target_os="ios")]
                let extract_at=std::time::Instant::now();
                render_app.extract(world);
                #[cfg(target_os="ios")]
                handoff_phase(1,extract_at);
                // The previous render world has returned and extraction has
                // completed, so no renderer main-thread work can be waiting here.
                #[cfg(target_os="ios")]
                pace_render_admission(world);
                #[cfg(target_os="ios")]
                let send_at=std::time::Instant::now();
                render_channels.send_blocking(render_app);
                #[cfg(target_os="ios")]
                {
                    handoff_phase(2,send_at);
                    if let Some(mut pace)=world.get_resource_mut::<PlatinumFrameAdmission>() {
                        pace.note_send(std::time::Instant::now());
                    }
                }
            } else {
                // Renderer thread panicked
                world.write_message(AppExit::error());
            }
        });
    });
}

#[cfg(all(test, feature = "multi_threaded"))]
mod tests {
    use super::*;
    use bevy_tasks::{block_on, TaskPool};
    use core::time::Duration;
    use std::{
        sync::mpsc,
        thread::{self, JoinHandle, ThreadId},
    };

    const TIMEOUT: Duration = Duration::from_secs(10);

    // The executor must be created and ticked on the synthetic main thread.
    // Keep the test thread free to time out even if shutdown deadlocks.
    fn run_on_main_thread(test: impl FnOnce() + Send + 'static) {
        ComputeTaskPool::get_or_init(TaskPool::new);
        let (done_sender, done_receiver) = mpsc::channel();
        let main_thread = thread::spawn(move || {
            test();
            done_sender.send(()).unwrap();
        });

        done_receiver
            .recv_timeout(TIMEOUT)
            .expect("render shutdown did not finish");
        main_thread.join().unwrap();
    }

    fn start_render_thread(render_app: SubApp) -> (RenderAppChannels, JoinHandle<()>) {
        let main_thread_id = thread::current().id();
        let executor = MainThreadExecutor::new();
        let render_executor = executor.clone();
        let (app_to_render_sender, app_to_render_receiver) = async_channel::bounded::<SubApp>(1);
        let (render_to_app_sender, render_to_app_receiver) = async_channel::bounded::<SubApp>(1);
        let mut channels =
            RenderAppChannels::new(app_to_render_sender, render_to_app_receiver, executor);
        channels.send_blocking(render_app);

        let (queued_sender, queued_receiver) = mpsc::channel();
        let render_thread = thread::spawn(move || {
            let render_app = app_to_render_receiver.recv_blocking().unwrap();
            let task = render_executor.0.spawn(async move {
                assert_eq!(thread::current().id(), main_thread_id);
            });
            queued_sender.send(()).unwrap();
            block_on(task);
            render_to_app_sender.send_blocking(render_app).unwrap();
        });

        // Ensure shutdown encounters pending main-thread work, regardless of scheduling.
        queued_receiver.recv_timeout(TIMEOUT).unwrap();
        (channels, render_thread)
    }

    struct NotifyOnDrop(mpsc::Sender<ThreadId>);

    impl Drop for NotifyOnDrop {
        fn drop(&mut self) {
            self.0.send(thread::current().id()).unwrap();
        }
    }

    struct PanicOnDrop;

    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("render app drop panic");
        }
    }

    #[test]
    fn parked_render_receiver_wakes_for_worlds_and_channel_close() {
        let (send, recv) = async_channel::bounded::<SubApp>(1);
        let (done, finished) = mpsc::channel();
        let thread = thread::spawn(move || {
            let mut count = 0;
            while let Ok(_world) = recv.recv_blocking() { count += 1; }
            done.send(count).unwrap();
        });
        for _ in 0..3 { send.send_blocking(SubApp::new()).ok().unwrap(); }
        drop(send);
        assert_eq!(finished.recv_timeout(TIMEOUT).unwrap(), 3);
        thread.join().unwrap();
    }

    #[test]
    fn ready_receive_preserves_ownership_on_empty_and_clears_it_on_success() {
        run_on_main_thread(|| {
            let (to_render,_receiver)=async_channel::bounded::<SubApp>(1);
            let (sender,from_render)=async_channel::bounded::<SubApp>(1);
            let mut channels=RenderAppChannels::new(to_render,from_render,MainThreadExecutor::new());
            channels.render_app_in_render_thread=true;
            assert!(channels.try_recv_ready().is_none());
            assert!(channels.render_app_in_render_thread);
            sender.send_blocking(SubApp::new()).ok().unwrap();
            assert!(channels.try_recv_ready().is_some());
            assert!(!channels.render_app_in_render_thread);
            assert!(channels.try_recv_ready().is_none());
        });
    }

    #[test]
    fn drop_pumps_main_thread_executor_to_avoid_shutdown_deadlock() {
        run_on_main_thread(|| {
            let main_thread_id = thread::current().id();
            let (dropped_sender, dropped_receiver) = mpsc::channel();
            let mut render_app = SubApp::new();
            render_app
                .world_mut()
                .insert_non_send(NotifyOnDrop(dropped_sender));
            let (channels, render_thread) = start_render_thread(render_app);

            drop(channels);

            render_thread.join().unwrap();
            assert_eq!(
                dropped_receiver.recv_timeout(TIMEOUT).unwrap(),
                main_thread_id
            );
        });
    }

    #[test]
    fn drop_suppresses_render_app_drop_panic_during_unwind() {
        run_on_main_thread(|| {
            let mut render_app = SubApp::new();
            render_app.world_mut().insert_non_send(PanicOnDrop);
            let (channels, render_thread) = start_render_thread(render_app);

            let result = catch_unwind(AssertUnwindSafe(move || {
                let _channels = channels;
                panic!("main app panic");
            }));

            assert_eq!(
                result.unwrap_err().downcast_ref::<&str>(),
                Some(&"main app panic")
            );
            render_thread.join().unwrap();
        });
    }

    #[test]
    fn drop_propagates_render_app_drop_panic_without_existing_panic() {
        run_on_main_thread(|| {
            let mut render_app = SubApp::new();
            render_app.world_mut().insert_non_send(PanicOnDrop);
            let (channels, render_thread) = start_render_thread(render_app);

            let result = catch_unwind(AssertUnwindSafe(|| drop(channels)));

            assert_eq!(
                result.unwrap_err().downcast_ref::<&str>(),
                Some(&"render app drop panic")
            );
            render_thread.join().unwrap();
        });
    }
}
