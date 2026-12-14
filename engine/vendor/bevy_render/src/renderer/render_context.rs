use crate::diagnostic::internal::DiagnosticsRecorder;
use crate::render_phase::TrackedRenderPass;
use crate::render_resource::{CommandEncoder, RenderPassDescriptor};
use crate::renderer::{wgpu_wrapper, RenderDevice};
use alloc::borrow::Cow;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::change_detection::Tick;
use bevy_ecs::component::ComponentId;
use bevy_ecs::prelude::*;
use bevy_ecs::query::{QueryData, QueryFilter, QueryState};
use bevy_ecs::system::{
    Deferred, SystemAccess, SystemBuffer, SystemMeta, SystemName, SystemParam,
    SystemParamValidationError,
};
use bevy_ecs::world::unsafe_world_cell::UnsafeWorldCell;
use bevy_ecs::world::DeferredWorld;
#[cfg(feature = "trace")]
use bevy_log::info_span;
#[cfg(not(target_arch = "wasm32"))]
use bevy_tasks::ComputeTaskPool;
use core::marker::PhantomData;
use wgpu::CommandBuffer;

#[derive(Default)]
struct PendingCommandBuffersInner {
    commands: Vec<PendingCommandBuffer>,
    #[cfg(target_os = "ios")]
    shared_camera_tail: Option<usize>,
}

enum PendingCommandBuffer {
    Buffer(CommandBuffer),
    Encoder {
        encoder: CommandEncoder,
        #[cfg(feature = "trace")]
        name: Cow<'static, str>,
    },
    // NVForever early finish (#1427): an encoder whose system is done, already handed to
    // the compute threads to finish while the render thread records the systems after it.
    #[cfg(not(target_arch = "wasm32"))]
    Early(alloc::sync::Arc<early::EarlyFinish>),
}

/// NVForever early finish (#1427). Upstream finishes every pending encoder at once, in
/// `submit_pending_command_buffers`, while the render thread waits. Here an encoder is
/// handed to the compute threads as soon as the system that recorded it is done
/// ([`RenderContextState`]'s `queue`), so most are finished by the time the frame is
/// submitted. Whichever of a compute thread or the submission reaches an encoder first
/// finishes it; the submission waits only for one already being finished. The command
/// buffers are submitted in the same order as upstream.
#[cfg(not(target_arch = "wasm32"))]
mod early {
    use super::*;
    use alloc::sync::Arc;
    use std::sync::{Condvar, Mutex};

    enum State {
        Waiting {
            encoder: CommandEncoder,
            #[cfg(feature = "trace")]
            name: Cow<'static, str>,
        },
        Running,
        Done(CommandBuffer),
        Taken,
    }

    pub(super) struct EarlyFinish {
        state: Mutex<State>,
        done: Condvar,
    }

    /// Marks the slot taken if the finishing thread unwinds, so the submission panics
    /// instead of waiting for ever.
    struct UnwindGuard<'a>(&'a EarlyFinish, bool);

    impl Drop for UnwindGuard<'_> {
        fn drop(&mut self) {
            if !self.1 {
                *self.0.state.lock().unwrap_or_else(|e| e.into_inner()) = State::Taken;
                self.0.done.notify_all();
            }
        }
    }

    fn finish(
        encoder: CommandEncoder,
        #[cfg(feature = "trace")] name: &Cow<'static, str>,
    ) -> CommandBuffer {
        #[cfg(feature = "trace")]
        let _span = info_span!("finish_command_buffer", system = name.as_ref()).entered();
        encoder.finish()
    }

    impl EarlyFinish {
        /// Hands `encoder` to the compute threads.
        pub(super) fn start(
            encoder: CommandEncoder,
            #[cfg(feature = "trace")] name: Cow<'static, str>,
        ) -> Arc<Self> {
            let slot = Arc::new(Self {
                state: Mutex::new(State::Waiting {
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                }),
                done: Condvar::new(),
            });
            let task_slot = slot.clone();
            ComputeTaskPool::get()
                .spawn(async move { task_slot.run() })
                .detach();
            slot
        }

        /// On a compute thread: finishes the encoder unless the submission took it first.
        fn run(&self) {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(*guard, State::Waiting { .. }) {
                return;
            }
            let State::Waiting {
                encoder,
                #[cfg(feature = "trace")]
                name,
            } = core::mem::replace(&mut *guard, State::Running)
            else {
                unreachable!()
            };
            drop(guard);
            let mut unwind = UnwindGuard(self, false);
            let buffer = finish(
                encoder,
                #[cfg(feature = "trace")]
                &name,
            );
            unwind.1 = true;
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = State::Done(buffer);
            self.done.notify_all();
        }

        /// The command buffer if a compute thread has finished it.
        pub(super) fn try_take(&self) -> Option<CommandBuffer> {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(*guard, State::Done(_)) {
                return None;
            }
            let State::Done(buffer) = core::mem::replace(&mut *guard, State::Taken) else {
                unreachable!()
            };
            Some(buffer)
        }

        /// The command buffer: finished here if no compute thread has started on it,
        /// else waited for.
        pub(super) fn wait(&self) -> CommandBuffer {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match core::mem::replace(&mut *guard, State::Taken) {
                    State::Waiting {
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    } => {
                        drop(guard);
                        return finish(
                            encoder,
                            #[cfg(feature = "trace")]
                            &name,
                        );
                    }
                    State::Done(buffer) => return buffer,
                    State::Running => {
                        *guard = State::Running;
                        guard = self.done.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    State::Taken => {
                        panic!("finishing a command encoder failed on a compute thread")
                    }
                }
            }
        }
    }
}

// Each recording lease is restricted to a single ordered camera schedule.
// Consecutive audited camera schedules may reclaim the exact pending tail,
// never across worker threads, explicit buffers, submits or tracing spans.
#[cfg(target_os = "ios")]
#[derive(Default)]
struct PlatinumRecording {
    encoder: Option<CommandEncoder>,
    commands: Vec<PendingCommandBuffer>,
    leased: bool,
}

#[cfg(target_os = "ios")]
std::thread_local! {
    static PLATINUM_RECORDING: core::cell::RefCell<Option<PlatinumRecording>> =
        const { core::cell::RefCell::new(None) };
}

#[cfg(target_os = "ios")]
static SHARED_VIEWS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static SHARED_CONTEXTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static SHARED_REUSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static SHARED_SEALS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static CROSS_CAMERA_TAILS_RECLAIMED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_cross_camera_tails_reclaimed() -> u64 {
    CROSS_CAMERA_TAILS_RECLAIMED.load(core::sync::atomic::Ordering::Relaxed)
}

/// Ordered recording is selected at startup by the device profile or the
/// explicit benchmark override. Keep full encoder tracing on its separate
/// path so pass attribution cannot be mistaken for shared-buffer timing.
#[cfg(target_os = "ios")]
pub fn platinum_shared_camera_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| !cfg!(feature = "tracing-tracy") && !encoder_spans_on()
        && std::env::var_os("NVF_PLATINUM_SHARED_CAMERA_ENCODER").as_deref()
            == Some(std::ffi::OsStr::new("1")))
}

#[cfg(target_os = "ios")]
pub fn platinum_shared_camera_totals() -> (bool, [u64; 4]) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_shared_camera_enabled(), [
        SHARED_VIEWS.load(Relaxed), SHARED_CONTEXTS.load(Relaxed),
        SHARED_REUSES.load(Relaxed), SHARED_SEALS.load(Relaxed),
    ])
}

#[cfg(target_os = "ios")]
impl PlatinumRecording {
    fn seal(&mut self) {
        assert!(!self.leased, "shared camera encoder still leased at explicit queue boundary");
        if let Some(encoder) = self.encoder.take() {
            self.commands.push(PendingCommandBuffer::Encoder {
                encoder,
                #[cfg(feature = "trace")]
                name: "platinum shared camera encoder".into(),
            });
            SHARED_SEALS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
    }
}

// Clear abandoned work if a camera schedule unwinds. Never leak an encoder
// into the next view or frame after a failed recording.
#[cfg(target_os = "ios")]
struct PlatinumRecordingGuard;
#[cfg(target_os = "ios")]
impl Drop for PlatinumRecordingGuard {
    fn drop(&mut self) { PLATINUM_RECORDING.with(|s| { s.borrow_mut().take(); }); }
}

/// Reclaim only an untouched, unfinished encoder from the preceding audited
/// camera. No previously encoded work may be moved ahead of another buffer.
#[cfg(target_os = "ios")]
fn platinum_cross_camera_enabled(known_non_icb: bool) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // wgpu 30 defers HAL draw encoding until CommandEncoder::finish.
    // Native ICB receipts must be consumed before the next camera's producer
    // can retire or replace them. Never share a tail across those cameras.
    platinum_shared_camera_enabled() && platinum_batch_finish_enabled()
        && (known_non_icb || !super::platinum_icb_camera_barrier_required())
        && *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_CROSS_CAMERA_ENCODER").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}

#[cfg(any(target_os = "ios", test))]
fn is_exact_camera_tail(mark: Option<usize>, len: usize) -> bool {
    len.checked_sub(1).is_some_and(|last| mark == Some(last))
}

#[cfg(test)]
#[test]
fn platinum_camera_tail_cannot_cross_an_appended_buffer() {
    assert!(is_exact_camera_tail(Some(2), 3));
    assert!(!is_exact_camera_tail(Some(2), 4));
    assert!(!is_exact_camera_tail(Some(2), 0));
    assert!(!is_exact_camera_tail(None, 3));
}

/// Call only for schedules configured with SingleThreadedExecutor. Preserve
/// the root graph's deferred command order; only the exact tail may be reused.
#[cfg(target_os = "ios")]
pub fn platinum_record_camera(world: &mut World, schedule: impl bevy_ecs::schedule::ScheduleLabel) {
    platinum_record_camera_impl(world, schedule, false);
}

/// Only for the audited Core2d schedule: it has no early/late/main indexed
/// ICB consumer or producer. The driver closes this chain before any other
/// schedule can publish receipts.
#[cfg(target_os = "ios")]
pub fn platinum_record_camera_non_icb(world: &mut World, schedule: impl bevy_ecs::schedule::ScheduleLabel) {
    platinum_record_camera_impl(world, schedule, true);
}

#[cfg(target_os = "ios")]
fn platinum_record_camera_impl(world: &mut World, schedule: impl bevy_ecs::schedule::ScheduleLabel, known_non_icb: bool) {
    let cross_camera = platinum_cross_camera_enabled(known_non_icb);
    let tail = if cross_camera {
        world.resource_mut::<PendingCommandBuffers>().platinum_take_camera_tail()
    } else { None };
    if tail.is_some() {
        CROSS_CAMERA_TAILS_RECLAIMED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    PLATINUM_RECORDING.with(|s| {
        let mut state = s.borrow_mut();
        assert!(state.is_none(), "nested shared camera recording");
        *state = Some(PlatinumRecording { encoder: tail, ..Default::default() });
    });
    let _guard = PlatinumRecordingGuard;
    world.run_schedule(schedule);
    let mut state = PLATINUM_RECORDING.with(|s| s.borrow_mut().take().expect("camera recording scope"));
    if cross_camera {
        assert!(!state.leased);
        let mut pending = world.resource_mut::<PendingCommandBuffers>();
        pending.append(&mut state.commands);
        if let Some(encoder) = state.encoder.take() {
            pending.platinum_park_camera_tail(encoder);
        }
    } else {
        state.seal();
        world.resource_mut::<PendingCommandBuffers>().append(&mut state.commands);
    }
    SHARED_VIEWS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

wgpu_wrapper!(struct WgpuPendingCommandBuffersInner(PendingCommandBuffersInner));

/// A resource that holds command buffers and encoders that are pending submission to the render queue.
#[derive(Resource)]
pub struct PendingCommandBuffers(WgpuPendingCommandBuffersInner);

impl Default for PendingCommandBuffers {
    fn default() -> Self {
        Self(WgpuPendingCommandBuffersInner::new(
            PendingCommandBuffersInner::default(),
        ))
    }
}

impl PendingCommandBuffers {
    /// Close the cross-camera opportunity without finishing or submitting
    /// the encoder. It remains in its original position in the queue.
    #[cfg(target_os = "ios")]
    pub fn platinum_break_camera_chain(&mut self) {
        if self.0.shared_camera_tail.take().is_some() {
            SHARED_SEALS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
    }

    #[cfg(target_os = "ios")]
    fn platinum_park_camera_tail(&mut self, encoder: CommandEncoder) {
        debug_assert!(self.0.shared_camera_tail.is_none());
        let index = self.0.commands.len();
        self.0.commands.push(PendingCommandBuffer::Encoder {
            encoder,
            #[cfg(feature = "trace")]
            name: "platinum shared camera group".into(),
        });
        self.0.shared_camera_tail = Some(index);
    }

    #[cfg(target_os = "ios")]
    fn platinum_take_camera_tail(&mut self) -> Option<CommandEncoder> {
        if !is_exact_camera_tail(self.0.shared_camera_tail, self.0.commands.len()) {
            self.platinum_break_camera_chain();
            return None;
        }
        self.0.shared_camera_tail = None;
        match self.0.commands.pop() {
            Some(PendingCommandBuffer::Encoder { encoder, .. }) => Some(encoder),
            _ => unreachable!("camera tail must be its original unfinished encoder"),
        }
    }

    #[cfg(target_os = "ios")]
    fn platinum_flush_recording(&mut self) {
        self.platinum_break_camera_chain();
        PLATINUM_RECORDING.with(|s| {
            if let Some(state) = s.borrow_mut().as_mut() {
                state.seal();
                self.0.commands.append(&mut state.commands);
            }
        });
    }

    /// Complete CPU-side native recording before another camera can publish
    /// ICB receipts. This is NOT a GPU submission or completion wait.
    /// Keep the finished prefix in place, with all buffers in original order.
    #[cfg(target_os = "ios")]
    pub fn platinum_finish_icb_camera(&mut self) {
        self.platinum_flush_recording();
        let Some(first) = self.0.commands.iter()
            .position(|command| !matches!(command, PendingCommandBuffer::Buffer(_)))
        else { return; };
        let finished: Vec<_> = self.0.commands.drain(first..)
            .map(|command| PendingCommandBuffer::Buffer(finish_one(command)))
            .collect();
        self.0.commands.extend(finished);
    }

    pub fn push(&mut self, buffers: impl IntoIterator<Item = CommandBuffer>) {
        #[cfg(target_os = "ios")]
        self.platinum_flush_recording();
        self.0
            .commands
            .extend(buffers.into_iter().map(PendingCommandBuffer::Buffer));
    }

    fn append(&mut self, commands: &mut Vec<PendingCommandBuffer>) {
        #[cfg(target_os = "ios")]
        self.platinum_flush_recording();
        self.0.commands.append(commands);
    }

    pub fn push_encoder(&mut self, encoder: CommandEncoder, name: impl Into<Cow<'static, str>>) {
        #[cfg(target_os = "ios")]
        self.platinum_flush_recording();
        #[cfg(not(feature = "trace"))]
        let _ = name;

        self.0.commands.push(PendingCommandBuffer::Encoder {
            encoder,
            #[cfg(feature = "trace")]
            name: name.into(),
        });
    }

    pub fn finish(&mut self) -> impl Iterator<Item = CommandBuffer> {
        #[cfg(target_os = "ios")]
        self.platinum_flush_recording();
        #[cfg(feature = "trace")]
        let _finish_command_buffers_span = info_span!("finish_command_buffers").entered();

        let commands = self.0.commands.drain(..);

        #[cfg(target_arch = "wasm32")]
        {
            finish_sequential(commands)
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            finish_parallel(commands)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        let count = self.0.commands.len();
        #[cfg(target_os = "ios")]
        let count = count + PLATINUM_RECORDING.with(|s| {
            s.borrow().as_ref().map_or(0, |state|
                state.commands.len() + usize::from(state.encoder.is_some()))
        });
        count
    }
}

/// Finishes pending command buffers sequentially, preserving their order.
///
/// Used on wasm, where wgpu command encoders and buffers are `!Send` and so
/// cannot be finished across task pool threads.
#[cfg(target_arch = "wasm32")]
fn finish_sequential(
    commands: impl Iterator<Item = PendingCommandBuffer>,
) -> impl Iterator<Item = CommandBuffer> {
    commands.into_iter().map(|command| match command {
        PendingCommandBuffer::Buffer(command_buffer) => command_buffer,
        PendingCommandBuffer::Encoder { encoder, .. } => encoder.finish(),
    })
}

/// Finishes pending command encoders in parallel on the [`ComputeTaskPool`],
/// then reassembles the command buffers in their original order.
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
fn finish_parallel(
    commands: impl Iterator<Item = PendingCommandBuffer>,
) -> impl Iterator<Item = CommandBuffer> {
    let mut command_buffers = Vec::with_capacity(commands.size_hint().0);
    let mut finished_encoders = ComputeTaskPool::get().scope(|scope| {
        for (index, command) in commands.into_iter().enumerate() {
            match command {
                PendingCommandBuffer::Buffer(command_buffer) => {
                    command_buffers.push((index, command_buffer));
                }
                // NVForever early finish (#1427): most are done by now.
                PendingCommandBuffer::Early(slot) => match slot.try_take() {
                    Some(command_buffer) => command_buffers.push((index, command_buffer)),
                    None => scope.spawn(async move { (index, slot.wait()) }),
                },
                PendingCommandBuffer::Encoder {
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                } => {
                    scope.spawn(async move {
                        #[cfg(feature = "trace")]
                        let _span =
                            info_span!("finish_command_buffer", system = name.as_ref()).entered();
                        (index, encoder.finish())
                    });
                }
            }
        }
    });

    command_buffers.append(&mut finished_encoders);
    command_buffers.sort_unstable_by_key(|(index, _)| *index);
    command_buffers
        .into_iter()
        .map(|(_, command_buffer)| command_buffer)
}

// iOS sustained-efficiency policy: finish ordered groups rather than launch a
// task, Arc, mutex and condition variable for each tiny encoder. The legacy
// early-finish path remains available for controlled device comparison.
#[cfg(target_os = "ios")]
fn platinum_batch_finish_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_BATCH_FINISH").as_deref()
        != Some(std::ffi::OsStr::new("0")))
}

#[cfg(target_os = "ios")]
static PLATINUM_BATCH_FINISH_COMMANDS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_BATCH_FINISH_TASKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_BATCH_FINISH_GROUPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "ios")]
pub fn platinum_batch_finish_totals() -> (bool, [u64; 3]) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_batch_finish_enabled(), [
        PLATINUM_BATCH_FINISH_COMMANDS.load(Relaxed),
        PLATINUM_BATCH_FINISH_TASKS.load(Relaxed),
        PLATINUM_BATCH_FINISH_GROUPS.load(Relaxed),
    ])
}

#[cfg(target_os = "ios")]
fn finish_one(command: PendingCommandBuffer) -> CommandBuffer {
    match command {
        PendingCommandBuffer::Buffer(buffer) => buffer,
        PendingCommandBuffer::Early(slot) => slot.wait(),
        PendingCommandBuffer::Encoder { encoder, #[cfg(feature = "trace")] name } => {
            #[cfg(feature = "trace")]
            let _span = info_span!("finish_command_buffer", system = name.as_ref()).entered();
            encoder.finish()
        }
    }
}

// Bound task fan-out independently of the number of render systems. A small
// submit finishes locally; a large submit uses at most four ordered groups.
#[cfg(target_os = "ios")]
fn platinum_finish_group_size(len: usize) -> usize {
    len.div_ceil(4).max(8)
}

#[cfg(target_os = "ios")]
fn finish_parallel(
    commands: impl Iterator<Item = PendingCommandBuffer>,
) -> alloc::vec::IntoIter<CommandBuffer> {
    use core::sync::atomic::Ordering::Relaxed;
    if !platinum_batch_finish_enabled() {
        return finish_parallel_legacy(commands).collect::<Vec<_>>().into_iter();
    }
    let mut commands: Vec<_> = commands.collect();
    let count = commands.len();
    if count == 0 { return Vec::new().into_iter(); }
    PLATINUM_BATCH_FINISH_COMMANDS.fetch_add(count as u64, Relaxed);
    PLATINUM_BATCH_FINISH_GROUPS.fetch_add(1, Relaxed);
    let size = platinum_finish_group_size(count);
    // No worker wakeups for small submissions or already-finished buffers.
    if count <= size || commands.iter().all(|c| matches!(c, PendingCommandBuffer::Buffer(_))) {
        return commands.into_iter().map(finish_one).collect::<Vec<_>>().into_iter();
    }
    let mut groups = Vec::with_capacity(4);
    // Split backwards so the first group retains its allocation. Restore
    // original order explicitly; worker completion order is never GPU order.
    while commands.len() > size {
        let split_at = commands.len() - size;
        groups.push(commands.split_off(split_at));
    }
    groups.push(commands);
    groups.reverse();
    PLATINUM_BATCH_FINISH_TASKS.fetch_add(groups.len() as u64, Relaxed);
    let mut finished = ComputeTaskPool::get().scope(|scope| {
        for (index, group) in groups.into_iter().enumerate() {
            scope.spawn(async move {
                (index, group.into_iter().map(finish_one).collect::<Vec<_>>())
            });
        }
    });
    finished.sort_unstable_by_key(|(index, _)| *index);
    let mut ordered = Vec::with_capacity(count);
    for (_, mut group) in finished { ordered.append(&mut group); }
    ordered.into_iter()
}

#[cfg(all(target_os = "ios", test))]
#[test]
fn platinum_finish_groups_are_bounded() {
    for len in 1usize..=1024 {
        let size = platinum_finish_group_size(len);
        assert!(len.div_ceil(size) <= 4);
        assert!(size >= 8);
        if len <= 8 { assert_eq!(len.div_ceil(size), 1); }
    }
}

#[cfg(target_os = "ios")]
fn finish_parallel_legacy(
    commands: impl Iterator<Item = PendingCommandBuffer>,
) -> impl Iterator<Item = CommandBuffer> {
    let mut ready = Vec::with_capacity(commands.size_hint().0);
    let mut pending = Vec::new();
    for (index, command) in commands.enumerate() {
        match command {
            PendingCommandBuffer::Buffer(buffer) => ready.push((index, buffer)),
            PendingCommandBuffer::Early(slot) => match slot.try_take() {
                Some(buffer) => ready.push((index, buffer)),
                None => pending.push((index, PendingCommandBuffer::Early(slot))),
            },
            other => pending.push((index, other)),
        }
    }
    if pending.len() == 1 {
        // No parallel finish work to distribute. An early slot can be taken
        // directly or waited for without creating a second task-pool job.
        let (index, command) = pending.pop().unwrap();
        let buffer = match command {
            PendingCommandBuffer::Early(slot) => slot.wait(),
            PendingCommandBuffer::Encoder { encoder, #[cfg(feature = "trace")] name } => {
                #[cfg(feature = "trace")]
                let _span = info_span!("finish_command_buffer", system = name.as_ref()).entered();
                encoder.finish()
            }
            PendingCommandBuffer::Buffer(buffer) => buffer,
        };
        ready.push((index, buffer));
        ready.sort_unstable_by_key(|(index, _)| *index);
    } else if !pending.is_empty() {
        let mut completed = ComputeTaskPool::get().scope(|scope| {
            for (index, command) in pending {
                match command {
                    PendingCommandBuffer::Early(slot) => scope.spawn(async move { (index, slot.wait()) }),
                    PendingCommandBuffer::Encoder { encoder, #[cfg(feature = "trace")] name } => {
                        scope.spawn(async move {
                            #[cfg(feature = "trace")]
                            let _span = info_span!("finish_command_buffer", system = name.as_ref()).entered();
                            (index, encoder.finish())
                        });
                    }
                    PendingCommandBuffer::Buffer(_) => unreachable!("finished buffers were collected"),
                }
            }
        });
        ready.append(&mut completed);
        ready.sort_unstable_by_key(|(index, _)| *index);
    }
    ready.into_iter().map(|(_, buffer)| buffer)
}

#[derive(Default)]
struct RenderContextStateInner {
    command_encoder: Option<CommandEncoder>,
    // NVForever encoder spans: ID of the GPU time span currently open on `command_encoder`.
    encoder_span_id: Option<u64>,
    commands: Vec<PendingCommandBuffer>,
    render_device: Option<RenderDevice>,
    #[cfg(target_os = "ios")]
    platinum_leased: bool,
}

impl RenderContextStateInner {
    fn flush_encoder(&mut self) {
        if let Some(encoder) = self.command_encoder.take() {
            self.commands.push(PendingCommandBuffer::Encoder {
                encoder,
                #[cfg(feature = "trace")]
                name: "RenderContextState::flush_encoder".into(),
            });
        }
    }
}

wgpu_wrapper!(struct WgpuRenderContextStateInner(RenderContextStateInner));

/// A resource that holds the current render context state, including command encoder and command buffers.
/// This is used internally by the [`RenderContext`] system parameter. Implements [`SystemBuffer`] to
/// append command buffers and unfinished encoders in topological system order. Pending encoders are
/// finished in parallel immediately before submission.
pub struct RenderContextState(WgpuRenderContextStateInner);

impl Default for RenderContextState {
    fn default() -> Self {
        Self(WgpuRenderContextStateInner::new(
            RenderContextStateInner::default(),
        ))
    }
}

impl RenderContextState {
    fn flush_encoder(&mut self) {
        self.0.flush_encoder();
    }

    fn command_encoder(&mut self, label: &str) -> &mut CommandEncoder {
        // Most callers already have a live encoder for this system. Do not
        // clone the device handle merely to obtain that encoder again.
        let inner = &mut *self.0;
        let render_device = inner.render_device.as_ref()
            .expect("RenderDevice must be set before accessing command_encoder");
        #[cfg(target_os = "ios")]
        let label = if inner.platinum_leased && wgpu::hal::metal::platinum_metal_pass_packing_enabled() {
            wgpu::hal::metal::PLATINUM_PACKED_CAMERA_LABEL
        } else {
            label
        };
        inner.command_encoder.get_or_insert_with(|| {
            render_device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
        })
    }
}

impl SystemBuffer for RenderContextState {
    fn queue(&mut self, _system_meta: &SystemMeta, mut world: DeferredWorld) {
        #[cfg(feature = "trace")]
        let _span =
            info_span!("RenderContextState::apply", system = %_system_meta.name()).entered();

        let inner = &mut *self.0;

        inner.flush_encoder();

        #[cfg(feature = "trace")]
        for command in &mut inner.commands {
            if let PendingCommandBuffer::Encoder { name, .. } = command {
                *name = _system_meta.name().clone().into();
            }
        }

        // Keep graph ordering in the existing deferred queue; only the
        // strategy for finishing the encoders changes on iOS.
        #[cfg(target_os = "ios")]
        if !inner.commands.is_empty() {
            let mut pending = world.resource_mut::<PendingCommandBuffers>();
            if platinum_batch_finish_enabled() {
                pending.append(&mut inner.commands);
            } else {
                pending.platinum_flush_recording();
                pending.0.commands.extend(inner.commands.drain(..).map(|command| match command {
                    PendingCommandBuffer::Encoder {
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    } => PendingCommandBuffer::Early(early::EarlyFinish::start(
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    )),
                    other => other,
                }));
            }
        }

        #[cfg(not(target_os = "ios"))]
        {
            // NVForever early finish (#1427): the system is done recording, so its encoders
            // can be finished now, on the compute threads.
            #[cfg(not(target_arch = "wasm32"))]
            {
                inner.commands = inner
                    .commands
                    .drain(..)
                    .map(|command| match command {
                        PendingCommandBuffer::Encoder {
                            encoder,
                            #[cfg(feature = "trace")]
                            name,
                        } => PendingCommandBuffer::Early(early::EarlyFinish::start(
                            encoder,
                            #[cfg(feature = "trace")]
                            name,
                        )),
                        other => other,
                    })
                    .collect();
            }
    
            if !inner.commands.is_empty() {
                let mut pending = world.resource_mut::<PendingCommandBuffers>();
                pending.append(&mut inner.commands);
            }
    
        }

        inner.render_device = None;
        inner.encoder_span_id = None;
    }
}

/// NVForever encoder spans (measurement aid, `NVF_PLAY_TEST_PROFILE_ENCODERS=1`): a GPU
/// time span around everything each render system records, named `enc:<system>`, so the
/// work between and after the passes' own spans (copies, resolves, passes without a
/// span) is timed too. The passes' spans nest inside it.
fn encoder_spans_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PLAY_TEST_PROFILE_ENCODERS").is_ok_and(|v| v == "1"))
}

impl Drop for RenderContext<'_, '_> {
    fn drop(&mut self) {
        self.end_encoder_span();
        #[cfg(target_os = "ios")]
        if self.state.0.platinum_leased {
            let inner = &mut *self.state.0;
            PLATINUM_RECORDING.with(|s| {
                let mut slot = s.borrow_mut();
                let state = slot.as_mut().expect("active camera recording");
                assert!(state.leased);
                state.commands.append(&mut inner.commands);
                assert!(state.encoder.is_none());
                state.encoder = inner.command_encoder.take();
                state.leased = false;
            });
            inner.platinum_leased = false;
        }
    }
}

/// A system parameter that provides access to a command encoder and render device for issuing
/// rendering commands inside any system running beneath the root [`super::RenderGraph`] schedule in the
/// [`super::render_system`] system.
#[derive(SystemParam)]
pub struct RenderContext<'w, 's> {
    state: Deferred<'s, RenderContextState>,
    system_name: SystemName,
    render_device: Res<'w, RenderDevice>,
    diagnostics_recorder: Option<Res<'w, DiagnosticsRecorder>>,
}

impl<'w, 's> RenderContext<'w, 's> {
    fn ensure_device(&mut self) {
        if self.state.0.render_device.is_none() {
            self.state.0.render_device = Some(self.render_device.clone());
        }
        #[cfg(target_os = "ios")]
        if !self.state.0.platinum_leased && platinum_shared_camera_enabled() {
            let inner = &mut *self.state.0;
            PLATINUM_RECORDING.with(|s| {
                let mut slot = s.borrow_mut();
                if let Some(state) = slot.as_mut() {
                    assert!(!state.leased, "nested camera render contexts");
                    assert!(inner.command_encoder.is_none() && inner.commands.is_empty());
                    state.leased = true;
                    inner.platinum_leased = true;
                    inner.command_encoder = state.encoder.take();
                    use core::sync::atomic::Ordering::Relaxed;
                    SHARED_CONTEXTS.fetch_add(1, Relaxed);
                    if inner.command_encoder.is_some() { SHARED_REUSES.fetch_add(1, Relaxed); }
                }
            });
        }
    }

    /// Returns the render device associated with this render context.
    pub fn render_device(&self) -> &RenderDevice {
        &self.render_device
    }

    /// Returns the diagnostics recorder, if available.
    pub fn diagnostic_recorder(&self) -> Option<Res<'w, DiagnosticsRecorder>> {
        self.diagnostics_recorder.as_ref().map(Res::clone)
    }

    /// Returns the current command encoder, creating one if it does not already exist.
    pub fn command_encoder(&mut self) -> &mut CommandEncoder {
        self.ensure_device();
        self.begin_encoder_span();
        self.state.command_encoder(self.system_name.as_str())
    }

    // NVForever encoder spans: see `encoder_spans_on`.
    fn begin_encoder_span(&mut self) {
        if self.state.0.command_encoder.is_some() || !encoder_spans_on() {
            return;
        }
        let Some(recorder) = self.diagnostics_recorder.as_deref() else {
            return;
        };
        let name = self.system_name.as_str();
        let short = name.split('<').next().unwrap_or(name);
        let short = short.rsplit("::").next().unwrap_or(short);
        let span_name = alloc::format!("enc:{short}");
        let encoder = self.state.command_encoder(name);
        let id = crate::diagnostic::RecordDiagnostics::begin_time_span_id(
            recorder,
            encoder,
            span_name.into(),
        );
        self.state.0.encoder_span_id = Some(id);
    }

    fn end_encoder_span(&mut self) {
        let Some(span_id) = self.state.0.encoder_span_id.take() else {
            return;
        };
        if let (Some(recorder), Some(encoder)) = (
            self.diagnostics_recorder.as_deref(),
            self.state.0.command_encoder.as_mut(),
        ) {
            crate::diagnostic::RecordDiagnostics::end_time_span_id(recorder, encoder, span_id);
        }
    }

    /// Begins a tracked render pass with the given descriptor.
    pub fn begin_tracked_render_pass<'a>(
        &'a mut self,
        descriptor: RenderPassDescriptor<'_>,
    ) -> TrackedRenderPass<'a> {
        self.ensure_device();
        self.begin_encoder_span();

        let command_encoder = self.state.command_encoder(self.system_name.as_str());
        let render_pass = command_encoder.begin_render_pass(&descriptor);
        TrackedRenderPass::new(&self.render_device, render_pass)
    }

    /// NVForever split encoders (2026-11-25, engine/vendor/README.md "hosted shadow views"):
    /// what the system records from here goes into a new command encoder, submitted after
    /// the one so far. A system's encoders are finished side by side on the compute threads
    /// (early finish, above), so a system that records much can split what it records and
    /// not have the submission wait for one long encoder.
    pub fn nvf_split_encoder(&mut self) {
        // This API is an optional parallel-finish hint, not a synchronization
        // boundary. On iOS keep the system's work in a single encoder to avoid
        // additional Metal command buffers. Explicit add_command_buffer and
        // actual graph/system ordering boundaries are unchanged.
        #[cfg(not(target_os = "ios"))]
        {
            self.end_encoder_span();
            self.state.flush_encoder();
        }
    }

    /// Adds a finished command buffer to be submitted later.
    pub fn add_command_buffer(&mut self, command_buffer: CommandBuffer) {
        // An explicitly finished buffer is a hard recording boundary. First
        // take any prior shared work so it is ordered ahead of that buffer.
        #[cfg(target_os = "ios")]
        self.ensure_device();
        self.end_encoder_span();
        self.state.flush_encoder();
        self.state
            .0
            .commands
            .push(PendingCommandBuffer::Buffer(command_buffer));
    }
}

/// A system parameter that can be used to explicitly flush pending command buffers to the render queue.
/// This is typically not necessary, as command buffers are automatically flushed at the end of each
/// render system. However, in some cases it may be useful to flush command buffers earlier.
#[derive(SystemParam)]
pub struct FlushCommands<'w> {
    pending: ResMut<'w, PendingCommandBuffers>,
    queue: Res<'w, super::RenderQueue>,
}

impl<'w> FlushCommands<'w> {
    /// Flushes all pending command buffers to the render queue.
    pub fn flush(&mut self) {
        let mut buffers = self.pending.finish().peekable();
        if buffers.peek().is_some() {
            #[cfg(target_os = "ios")]
            wgpu::hal::metal::platinum_profile_submit(1, || self.queue.submit(buffers));
            #[cfg(not(target_os = "ios"))]
            self.queue.submit(buffers);
        }
    }
}

/// The entity corresponding to the current view being rendered.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Deref, DerefMut)]
pub struct CurrentView(pub Entity);

/// A query that fetches components for the entity corresponding to the current view being rendered,
/// as defined by the [`CurrentView`] resource, equivalent to `query.get(current_view.entity())`.
pub struct ViewQuery<'w, 's, D: QueryData, F: QueryFilter = ()> {
    entity: Entity,
    item: D::Item<'w, 's>,
    _filter: PhantomData<F>,
}

impl<'w, 's, D: QueryData, F: QueryFilter> ViewQuery<'w, 's, D, F> {
    #[inline]
    pub fn entity(&self) -> Entity {
        self.entity
    }

    #[inline]
    pub fn into_inner(self) -> D::Item<'w, 's> {
        self.item
    }
}

pub struct ViewQueryState<D: QueryData, F: QueryFilter> {
    resource_id: ComponentId,
    query_state: QueryState<D, F>,
}

// SAFETY: ViewQuery accesses the CurrentView resource (read) and query components.
// Access is properly registered in init_access.
unsafe impl<'a, D: QueryData + 'static, F: QueryFilter + 'static> SystemParam
    for ViewQuery<'a, '_, D, F>
{
    type State = ViewQueryState<D, F>;
    type Item<'w, 's> = ViewQuery<'w, 's, D, F>;

    fn init_state(world: &mut World) -> Self::State {
        ViewQueryState {
            resource_id: world
                .components_registrator()
                .register_component::<CurrentView>(),
            query_state: QueryState::new(world),
        }
    }

    fn init_access(
        state: &Self::State,
        system_meta: &mut SystemMeta,
        system_access: &mut SystemAccess,
        world: &mut World,
    ) {
        let component_access_set = system_access.require_shared_access::<Self>(system_meta);
        component_access_set.add_resource_read(state.resource_id);

        <Query<'_, '_, D, F> as SystemParam>::init_access(
            &state.query_state,
            system_meta,
            system_access,
            world,
        );
    }

    #[inline]
    unsafe fn get_param<'w, 's>(
        state: &'s mut Self::State,
        _system_meta: &SystemMeta,
        world: UnsafeWorldCell<'w>,
        _change_tick: Tick,
    ) -> Result<Self::Item<'w, 's>, SystemParamValidationError> {
        // SAFETY: We have registered resource read access in init_access
        let current_view = unsafe { world.get_resource::<CurrentView>() };

        let Some(current_view) = current_view else {
            return Err(SystemParamValidationError::skipped::<Self>(
                "CurrentView resource not present",
            ));
        };

        let entity = current_view.entity();

        // SAFETY: Query state access is properly registered in init_access.
        // The caller ensures the world matches the one used in init_state.
        let item = unsafe { state.query_state.get_unchecked(world, entity) }.map_err(|_| {
            SystemParamValidationError::skipped::<Self>("Current view entity does not match query")
        })?;

        Ok(ViewQuery {
            entity,
            item,
            _filter: PhantomData,
        })
    }
}

// SAFETY: ViewQuery with ReadOnlyQueryData only reads from the world.
unsafe impl<'w, 's, D: bevy_ecs::query::ReadOnlyQueryData + 'static, F: QueryFilter + 'static>
    bevy_ecs::system::ReadOnlySystemParam for ViewQuery<'w, 's, D, F>
{
}
