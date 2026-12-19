//! Experimental native Metal translation of existing GPU-generated indexed
//! indirect arguments. This path deliberately preserves wgpu render-pass and
//! pipeline bindings. It does not expose MULTI_DRAW_INDIRECT_COUNT or change
//! the existing fallback loop.
use super::*;
use objc2_foundation::{NSRange, NSString};
use objc2_metal::{
    MTLArgumentEncoder, MTLBlitCommandEncoder, MTLCommandEncoder, MTLCompileOptions, MTLGPUFamily,
    MTLIndirectCommandBuffer, MTLIndirectCommandBufferDescriptor, MTLIndirectCommandType,
    MTLPixelFormat, MTLRenderPipelineDescriptor, MTLResourceOptions, MTLFunction, MTLHazardTrackingMode,
};
use core::{cell::Cell, ffi::c_void, num::NonZeroU64, ptr::NonNull};

// One startup-selected threshold shared by producer, index and consumer.
// Lower values are an A/B candidate, not an assumed energy win: every
// native ICB has preparation and execution overhead.
pub fn platinum_icb_min_batch() -> u32 {
    static MIN: OnceLock<u32> = OnceLock::new();
    *MIN.get_or_init(|| match std::env::var("NVF_PLATINUM_ICB_MIN_BATCH").ok().as_deref() {
        Some("16") => 16,
        Some("24") => 24,
        _ => 32,
    })
}
const MAX: u32 = 2048;
const MAX_SLOTS: usize = 64;
const MAX_CAPACITY: u32 = 16_384;
// Depth can be useful on devices whose textured main pipelines reject ICBs.
// Keep its independent, conservative capacity budget regardless of main admission.
const MAX_DEPTH_CAPACITY: u32 = 4096;
const MAX_DEPTH_SLOTS: u32 = 16;
static MAIN_ADMITTED: atomic::AtomicBool = atomic::AtomicBool::new(true);
static DEPTH_ADMITTED: atomic::AtomicBool = atomic::AtomicBool::new(true);
static MAIN_SUSPEND_REASON: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static DEPTH_SUSPEND_REASON: atomic::AtomicU64 = atomic::AtomicU64::new(0);

pub fn platinum_main_icb_enabled() -> bool {
    platinum_icb_enabled() && MAIN_ADMITTED.load(atomic::Ordering::Relaxed)
}

pub fn platinum_icb_phase_enabled(phase: PlatinumIcbPhase) -> bool {
    if phase.is_depth() { platinum_depth_icb_enabled() } else { platinum_main_icb_enabled() }
}

/// Phase-local admission state, separate from fatal device/kernel suspension.
pub fn platinum_icb_phase_suspend_reasons() -> (u64, u64) {
    (MAIN_SUSPEND_REASON.load(atomic::Ordering::Relaxed),
     DEPTH_SUSPEND_REASON.load(atomic::Ordering::Relaxed))
}
pub fn platinum_depth_icb_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    platinum_icb_enabled() && DEPTH_ADMITTED.load(atomic::Ordering::Relaxed)
        && *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_DEPTH_ICB").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlatinumIcbPhase { Main, EarlyDepth, LateDepth }
impl PlatinumIcbPhase {
    pub(super) fn from_label(label: Option<&str>) -> Option<Self> {
        match label {
            Some("main_opaque_pass_3d") => Some(Self::Main),
            Some("early prepass") => Some(Self::EarlyDepth),
            Some("late prepass") => Some(Self::LateDepth),
            _ => None,
        }
    }
    fn is_depth(self) -> bool { self != Self::Main }
}
// The bridge is experimental. Never keep submitting conversion work if the
// actual Metal consumer consistently rejects every prepared batch.
const MAX_EMPTY_CONSUMER_FRAMES: u8 = 8;
// One blit encoder amortized across a sufficiently large set of commands.
// Require a proven consumer before spending additional GPU work on compaction.
const MIN_COMPACTION_ARGUMENTS: u32 = 128;
fn compaction_worth_trying(prepared: u32, executed: u32) -> bool {
    prepared != 0 && executed.saturating_mul(4) >= prepared.saturating_mul(3)
}
fn compaction_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_ICB_COMPACTION").as_deref()
        != Some(std::ffi::OsStr::new("0")))
}
static COMPACTION_LOGGED: atomic::AtomicBool = atomic::AtomicBool::new(false);
static SUSPENDED: atomic::AtomicBool = atomic::AtomicBool::new(false);
static RECEIPT_MISSES: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static PIPELINE_REJECTIONS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static MAIN_EXECUTIONS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static DEPTH_EXECUTIONS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static OPTIMIZED_BATCHES: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static PIPELINE_REQUESTS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static PIPELINE_SUPPORTED: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static PIPELINE_ERRORS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static PIPELINE_SUPPORT_MISSING: atomic::AtomicU64 = atomic::AtomicU64::new(0);
static PRODUCER_SKIPS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
// The last probe is telemetry only. Each device chooses its own bindings.
static DEVICE_PROBE: atomic::AtomicU8 = atomic::AtomicU8::new(0);
static TEXTURED_PROBE: atomic::AtomicU32 = atomic::AtomicU32::new(0);
pub fn platinum_icb_textured_probe() -> [u8; 4] {
    TEXTURED_PROBE.load(atomic::Ordering::Relaxed).to_le_bytes()
}

pub(super) fn compatibility(shared: &AdapterShared) -> (u8, [u8; 4]) {
    *shared.platinum_probes.get_or_init(|| autoreleasepool(|_| {
        let device = probe_device(shared);
        let textured = if device == 1 { probe_textured_pipelines(shared) } else { [0; 4] };
        DEVICE_PROBE.store(device, atomic::Ordering::Relaxed);
        TEXTURED_PROBE.store(u32::from_le_bytes(textured), atomic::Ordering::Relaxed);
        (device, textured)
    }))
}
// Separate vertex-only, depth/coverage-fragment, and color-fragment
// pipelines. The simple device probe is not proof of real shader support.
static PIPELINE_CLASSES: [[atomic::AtomicU64; 4]; 3] =
    [const { [const { atomic::AtomicU64::new(0) }; 4] }; 3];
static PIPELINE_FAILURE_EXAMPLES: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

pub(super) fn note_pipeline_class(class: usize, outcome: usize) {
    PIPELINE_CLASSES[class][outcome].fetch_add(1, atomic::Ordering::Relaxed);
}

pub(super) fn record_pipeline_failure_example(detail: &str) {
    let mut examples = PIPELINE_FAILURE_EXAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    if examples.len() < 16 {
        let bounded: String = detail.chars().take(768).map(|ch| if ch.is_control() { ' ' } else { ch }).collect();
        if !examples.contains(&bounded) { examples.push(bounded); }
    }
}

pub fn platinum_icb_pipeline_classes() -> [[u64; 4]; 3] {
    core::array::from_fn(|i| core::array::from_fn(|j| PIPELINE_CLASSES[i][j].load(atomic::Ordering::Relaxed)))
}

pub fn platinum_icb_failure_examples() -> Vec<String> {
    PIPELINE_FAILURE_EXAMPLES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlatinumIcbPipeline(NonZeroU64);

// wgpu 30 exposes no render-pipeline as_hal. Capture the result of its
// synchronous creation call on the calling thread, including Bevy task workers.
// Do not infer pipeline support from a descriptor label or cached Bevy ID.
std::thread_local! {
    static PIPELINE_CAPTURE: Cell<Option<PlatinumIcbPipeline>> = const { Cell::new(None) };
}

pub fn platinum_capture_icb_pipeline<T>(create: impl FnOnce() -> T) -> (T, Option<PlatinumIcbPipeline>) {
    struct Restore(Option<PlatinumIcbPipeline>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PIPELINE_CAPTURE.set(self.0);
        }
    }
    let _restore = Restore(PIPELINE_CAPTURE.take());
    let pipeline = create();
    (pipeline, PIPELINE_CAPTURE.take())
}

pub(super) fn begin_pipeline_request() -> PlatinumIcbPipeline {
    let id = PIPELINE_REQUESTS.fetch_add(1, atomic::Ordering::Relaxed) + 1;
    PlatinumIcbPipeline(NonZeroU64::new(id).unwrap())
}

pub(super) fn confirm_pipeline_support(pipeline: PlatinumIcbPipeline) {
    PIPELINE_SUPPORTED.fetch_add(1, atomic::Ordering::Relaxed);
    PIPELINE_CAPTURE.set(Some(pipeline));
}

pub(super) fn log_pipeline_failure(metal_error: bool) -> bool {
    let count = if metal_error { &PIPELINE_ERRORS } else { &PIPELINE_SUPPORT_MISSING };
    count.fetch_add(1, atomic::Ordering::Relaxed) < 8
}

pub fn platinum_icb_note_producer_skip() {
    PRODUCER_SKIPS.fetch_add(1, atomic::Ordering::Relaxed);
}

pub fn platinum_icb_pipeline_totals() -> (u8, [u64; 5]) {
    use atomic::Ordering::Relaxed;
    (DEVICE_PROBE.load(Relaxed), [PIPELINE_REQUESTS.load(Relaxed),
        PIPELINE_SUPPORTED.load(Relaxed), PIPELINE_ERRORS.load(Relaxed),
        PIPELINE_SUPPORT_MISSING.load(Relaxed), PRODUCER_SKIPS.load(Relaxed)])
}
// 0 = not suspended, 1 = indirect validation, 2 = main receipt failure,
// 3 = native kernel creation failure, 4 = unsupported device/queue,
// 5 = repeated preparation or pipeline admission failure, 6 = HAL labels unavailable.
static SUSPEND_REASON: atomic::AtomicU64 = atomic::AtomicU64::new(0);
pub fn platinum_icb_audit_totals() -> [u64; 6] {
    use atomic::Ordering::Relaxed;
    [SUSPEND_REASON.load(Relaxed), RECEIPT_MISSES.load(Relaxed),
        PIPELINE_REJECTIONS.load(Relaxed), MAIN_EXECUTIONS.load(Relaxed),
        DEPTH_EXECUTIONS.load(Relaxed), OPTIMIZED_BATCHES.load(Relaxed)]
}

// wgpu's optional indirect validation substitutes a different GPU argument
// buffer. The native producer cannot see that buffer or its validated contents.
// Keep validation intact, and avoid producing unusable commands in this mode.
pub fn platinum_icb_suspend_for_indirect_validation() {
    if platinum_icb_enabled() {
        SUSPEND_REASON.store(1, atomic::Ordering::Relaxed);
        SUSPENDED.store(true, atomic::Ordering::Relaxed);
        log::warn!("platinum native ICB unavailable with wgpu indirect validation; preserving normal validated draws");
    }
}

pub fn platinum_icb_suspend_for_missing_labels() {
    if platinum_icb_enabled() {
        SUSPEND_REASON.store(6, atomic::Ordering::Relaxed);
        SUSPENDED.store(true, atomic::Ordering::Relaxed);
        log::warn!("platinum native ICB unavailable without HAL pass labels; preserving ordinary indirect draws");
    }
}

pub(super) fn note_pipeline_rejection(count: u32) {
    if platinum_icb_enabled() && (platinum_icb_min_batch()..=MAX).contains(&count) {
        PIPELINE_REJECTIONS.fetch_add(1, atomic::Ordering::Relaxed);
    }
}

// A new scene can use a previously compiled compatible pipeline. Retry
// parked admission lanes at a bounded frame cadence even without a new
// pipeline generation; receipt failures still require new support.
const SCENE_RETRY_FRAMES: u32 = 1800;
static PHASE_RETRIES: [[atomic::AtomicU64; 2]; 2] =
    [const { [const { atomic::AtomicU64::new(0) }; 2] }; 2];

pub fn platinum_icb_phase_retry_totals() -> [[u64; 2]; 2] {
    core::array::from_fn(|i| core::array::from_fn(|j| PHASE_RETRIES[i][j].load(atomic::Ordering::Relaxed)))
}

fn phase_retry_reason(disabled_at_support: Option<u64>, current_support: u64,
                      parked_frames: u32, reason: u64) -> Option<usize> {
    let old=disabled_at_support?;
    if current_support > old { Some(0) }
    else if reason == 5 && current_support != 0 && parked_frames >= SCENE_RETRY_FRAMES { Some(1) }
    else { None }
}

fn next_empty_consumer_frames(previous: u8, prepared: bool, executed: bool) -> u8 {
    if executed { 0 } else if prepared { previous.saturating_add(1) } else { previous }
}
static TOTALS: [atomic::AtomicU64;6] = [const { atomic::AtomicU64::new(0) };6];
fn add(i: usize, n: u64) { TOTALS[i].fetch_add(n, atomic::Ordering::Relaxed); }

pub fn platinum_icb_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    !SUSPENDED.load(atomic::Ordering::Relaxed) && *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_GAMEPLAY_RENDERER").as_deref()
        != Some(std::ffi::OsStr::new("0"))
        && std::env::var_os("NVF_PLATINUM_NATIVE_ICB").as_deref()
            == Some(std::ffi::OsStr::new("1")))
}

pub fn platinum_icb_totals() -> (bool, [u64;6]) {
    (platinum_icb_enabled(), core::array::from_fn(|i| TOTALS[i].load(atomic::Ordering::Relaxed)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    arguments: usize, indices: usize, offset: u64, count: u32, stride: u32, phase: PlatinumIcbPhase,
    pipeline: PlatinumIcbPipeline,
}

fn address(raw: &ProtocolObject<dyn MTLBuffer>) -> usize {
    (raw as *const ProtocolObject<dyn MTLBuffer>) as *const () as usize
}

/// Copy one native resource reference while its wgpu guard is held, so
/// callers never recursively acquire the same device's resource lock.
pub struct PlatinumIcbBuffer {
    raw: Retained<ProtocolObject<dyn MTLBuffer>>,
    size: u64,
}
impl PlatinumIcbBuffer {
    pub fn retain(buffer: &Buffer) -> Self {
        Self { raw: buffer.raw.clone(), size: buffer.size }
    }
}

// Own the native objects across the wgpu as_hal guard's lifetime; the normal
// draw path also retains the same wgpu resources. Raw recording only uses the
// same device's retained-reference queue and Metal-tracked resource hazards.
pub struct PlatinumIcbJob {
    key: Key,
    arguments: Retained<ProtocolObject<dyn MTLBuffer>>,
    indices: Retained<ProtocolObject<dyn MTLBuffer>>,
    index_elements: u32,
}

impl PlatinumIcbJob {
    pub fn new(arguments: PlatinumIcbBuffer, indices: PlatinumIcbBuffer, offset: u64, count: u32, format: wgt::IndexFormat, phase: PlatinumIcbPhase, pipeline: PlatinumIcbPipeline) -> Option<Self> {
        let stride = match format { wgt::IndexFormat::Uint16 => 2, wgt::IndexFormat::Uint32 => 4 };
        let arg_stride = core::mem::size_of::<wgt::DrawIndexedIndirectArgs>() as u64;
        if !(platinum_icb_min_batch()..=MAX).contains(&count) || offset % arg_stride != 0
            || offset.checked_add(u64::from(count) * arg_stride)? > arguments.size
            || offset / arg_stride + u64::from(count) > u64::from(u32::MAX) {
            return None;
        }
        // Raw producer bypasses wgpu's usage tracker. Only use device
        // resources with Metal's own hazard tracking, never untracked heaps.
        if arguments.raw.hazardTrackingMode() != MTLHazardTrackingMode::Tracked
            || indices.raw.hazardTrackingMode() != MTLHazardTrackingMode::Tracked {
            return None;
        }
        let index_elements = u32::try_from(indices.size / u64::from(stride)).ok()?;
        if index_elements == 0 { return None; }
        Some(Self {
            key: Key { arguments: address(&*arguments.raw), indices: address(&*indices.raw), offset, count, stride, phase, pipeline },
            arguments: arguments.raw, indices: indices.raw, index_elements,
        })
    }
}

const SHADER: &str = include_str!("platinum_icb.metal");

#[derive(Debug)]
struct Kernel {
    u16_pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    u32_pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    argument_encoder: Retained<ProtocolObject<dyn MTLArgumentEncoder>>,
}
impl Kernel {
    fn new(shared: &AdapterShared) -> Option<Self> {
        let device = &shared.device;
        let options = MTLCompileOptions::new();
        options.setLanguageVersion(shared.private_caps.msl_version);
        let library = match device.newLibraryWithSource_options_error(&NSString::from_str(SHADER), Some(&options)) {
            Ok(library) => library,
            Err(error) => { log::warn!("platinum native ICB kernel unavailable: {error:?}"); return None; }
        };
        let f16 = library.newFunctionWithName(&NSString::from_str("platinum_icb_u16"))?;
        let f32 = library.newFunctionWithName(&NSString::from_str("platinum_icb_u32"))?;
        let compile = |function: &ProtocolObject<dyn MTLFunction>| {
            match device.newComputePipelineStateWithFunction_error(function) {
                Ok(pipeline) => Some(pipeline),
                Err(error) => { log::warn!("platinum native ICB pipeline unavailable: {error:?}"); None }
            }
        };
        let u16_pipeline = compile(&f16)?;
        let u32_pipeline = compile(&f32)?;
        let argument_encoder = unsafe { f16.newArgumentEncoderWithBufferIndex(0) };
        Some(Self { u16_pipeline, u32_pipeline, argument_encoder })
    }
}

#[derive(Debug)]
struct Slot {
    icb: Retained<ProtocolObject<dyn MTLIndirectCommandBuffer>>,
    argument_buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    capacity: u32,
    used: bool,
    optimized: bool,
}

impl Slot {
    fn new(device: &ProtocolObject<dyn MTLDevice>, encoder: &ProtocolObject<dyn MTLArgumentEncoder>, capacity: u32) -> Option<Self> {
        let icb = new_indexed_icb(device, capacity)?;
        let argument_buffer = device.newBufferWithLength_options(encoder.encodedLength(),
            MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeTracked)?;
        unsafe {
            encoder.setArgumentBuffer_offset(Some(&argument_buffer), 0);
            encoder.setIndirectCommandBuffer_atIndex(Some(&icb), 0);
        }
        Some(Self { icb, argument_buffer, capacity, used: true, optimized: false })
    }
}

fn new_indexed_icb(device: &ProtocolObject<dyn MTLDevice>, capacity: u32) -> Option<Retained<ProtocolObject<dyn MTLIndirectCommandBuffer>>> {
    let desc = MTLIndirectCommandBufferDescriptor::new();
    desc.setCommandTypes(MTLIndirectCommandType::DrawIndexed);
    desc.setInheritPipelineState(true);
    desc.setInheritBuffers(true);
    unsafe {
        device.newIndirectCommandBufferWithDescriptor_maxCommandCount_options(
            &desc, capacity as usize,
            MTLResourceOptions::StorageModePrivate | MTLResourceOptions::HazardTrackingModeTracked,
        )
    }
}

// One-time bounded pipeline creation experiment using the same shader
// fixture as the standalone GPU parity test. No rendering, wait or readback.
fn probe_textured_pipelines(shared: &AdapterShared) -> [u8; 4] {
    let device = &shared.device;
    let options = MTLCompileOptions::new();
    options.setLanguageVersion(shared.private_caps.msl_version);
    let source = NSString::from_str(include_str!("platinum_icb_textured_probe.metal"));
    let library = match device.newLibraryWithSource_options_error(&source, Some(&options)) {
        Ok(library) => library,
        Err(error) => {
            log::warn!(target: "platinum_icb", "Textured ICB probe library: {}", error.localizedDescription());
            return [3; 4];
        }
    };
    let Some(vertex) = library.newFunctionWithName(&NSString::from_str("pgti_vertex")) else {
        return [3; 4];
    };
    let names = ["pgti_direct", "pgti_direct_mask", "pgti_argument", "pgti_argument_mask"];
    core::array::from_fn(|i| {
        let Some(fragment) = library.newFunctionWithName(&NSString::from_str(names[i])) else {
            return 3;
        };
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        // Match the objc2 Metal API contract used by production pipeline creation.
        // The function belongs to this device's library and has a fragment entry.
        unsafe { descriptor.setFragmentFunction(Some(&fragment)) };
        let colors = descriptor.colorAttachments();
        unsafe { colors.objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::RGBA8Unorm);
        if let Err(error) = device.newRenderPipelineStateWithDescriptor_error(&descriptor) {
            log::warn!(target: "platinum_icb", "Textured probe ordinary {}: {}", names[i], error.localizedDescription());
            return 6;
        }
        descriptor.setSupportIndirectCommandBuffers(true);
        match device.newRenderPipelineStateWithDescriptor_error(&descriptor) {
            Ok(pipeline) if pipeline.supportIndirectCommandBuffers() => 1,
            Ok(_) => 4,
            Err(error) => {
                log::info!(target: "platinum_icb", "Textured probe ICB {}: {}", names[i], error.localizedDescription());
                5
            }
        }
    })
}

// Isolate simple indexed-ICB/pipeline availability from the real Bevy
// pipelines. No command-buffer submission, readback or GPU wait.
fn probe_device(shared: &AdapterShared) -> u8 {
    let device = &shared.device;
    if new_indexed_icb(device, 1).is_none() {
        return 2;
    }
    let source = NSString::from_str("vertex float4 platinum_icb_probe(uint i [[vertex_id]]) { return float4(float(i), 0.0, 0.0, 1.0); }");
    let options = MTLCompileOptions::new();
    options.setLanguageVersion(shared.private_caps.msl_version);
    let library = match device.newLibraryWithSource_options_error(&source, Some(&options)) {
        Ok(library) => library,
        Err(error) => {
            log::warn!(target: "platinum_icb", "Metal ICB probe library failed: {}", error.localizedDescription());
            return 3;
        }
    };
    let Some(vertex) = library.newFunctionWithName(&NSString::from_str("platinum_icb_probe")) else {
        return 3;
    };
    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setVertexFunction(Some(&vertex));
    descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);
    descriptor.setSupportIndirectCommandBuffers(true);
    match device.newRenderPipelineStateWithDescriptor_error(&descriptor) {
        Ok(pipeline) if pipeline.supportIndirectCommandBuffers() => 1,
        Ok(_) => 4,
        Err(error) => {
            log::warn!(target: "platinum_icb", "Metal ICB probe pipeline failed: {}", error.localizedDescription());
            5
        }
    }
}

/// One device/queue, bounded persistent resources, exact one-shot frame receipts.
/// The GPU overwrites/reset commands after prior frame work on the same queue;
/// CPU argument-buffer bindings are written only at slot creation.
#[derive(Debug, Default)]
pub(super) struct Pool {
    attempted: bool,
    kernel: Option<Kernel>,
    slots: Vec<Slot>,
    pending: HashMap<Key, usize>,
    capacity: u32,
    prepared_this_frame: u32,
    executed_this_frame: u32,
    previous_frame_compaction: bool,
    empty_consumer_frames: u8,
    main_prepared: u32,
    main_attempted: bool,
    empty_preparation_frames: u8,
    main_executed: u32,
    depth_prepared: u32,
    depth_attempted: bool,
    depth_executed: u32,
    depth_empty_frames: u8,
    depth_empty_preparation_frames: u8,
    main_disabled_at_support: Option<u64>,
    depth_disabled_at_support: Option<u64>,
    main_parked_frames: u32,
    depth_parked_frames: u32,
    depth_capacity: u32,
    depth_slots: u32,
}
// All Objective-C objects are Metal resources/pipelines; mutation of the
// argument encoder and slot metadata is serialized by AdapterShared's Mutex.
unsafe impl Send for Pool {}

impl Device {
    /// Count an eligible producer before HAL buffer conversion, including
    /// rejected or unavailable native resources. Empty candidate sets are idle.
    pub fn platinum_icb_note_attempt(&self, phase: PlatinumIcbPhase) {
        if !platinum_icb_phase_enabled(phase) { return; }
        let mut pool = self.shared.platinum_icb.lock();
        if phase.is_depth() { pool.depth_attempted = true; }
        else { pool.main_attempted = true; }
    }

    /// Retire unused receipts only after the camera's deferred HAL draws
    /// have finished encoding. Keep slots reserved for queued GPU work.
    pub fn platinum_icb_end_camera(&self) {
        let mut pool = self.shared.platinum_icb.lock();
        add(5, pool.pending.len() as u64);
        pool.pending.clear();
    }

    /// A new logical producer supersedes any unconsumed receipts for its
    /// phase. Keep the underlying slot reserved for the frame: earlier
    /// encoded GPU work can still reference it. Count retired receipts
    /// here so frame-end accounting cannot count them twice.
    pub fn platinum_icb_begin_phase(&self, phase: PlatinumIcbPhase) {
        if !platinum_icb_phase_enabled(phase) { return; }
        let mut pool = self.shared.platinum_icb.lock();
        let before = pool.pending.len();
        pool.pending.retain(|key, _| key.phase != phase);
        add(5, (before - pool.pending.len()) as u64);
    }

    /// Called once before this frame's camera graph starts. No GPU wait or
    /// CPU rewrite of resources still in flight; normal queue ordering and
    /// tracked ICB access serialize reset/write/read across frames.
    pub fn platinum_icb_begin_frame(&self) {
        if !platinum_icb_enabled() { return; }
        if !self.shared.settings.retain_command_buffer_references
            || !self.shared.device.supportsFamily(MTLGPUFamily::Apple7) {
            SUSPEND_REASON.store(4, atomic::Ordering::Relaxed);
            SUSPENDED.store(true, atomic::Ordering::Relaxed);
            log::warn!("platinum native ICB suspended: unsupported device or queue retention");
            return;
        }
        compatibility(&self.shared);
        let mut p = self.shared.platinum_icb.lock();
        add(5, p.pending.len() as u64);
        p.empty_consumer_frames = next_empty_consumer_frames(
            p.empty_consumer_frames, p.main_prepared != 0, p.main_executed != 0);
        p.previous_frame_compaction = compaction_worth_trying(p.prepared_this_frame, p.executed_this_frame);
        p.depth_empty_frames = next_empty_consumer_frames(
            p.depth_empty_frames, p.depth_prepared != 0, p.depth_executed != 0);
        p.depth_empty_preparation_frames = next_empty_consumer_frames(
            p.depth_empty_preparation_frames, p.depth_attempted, p.depth_prepared != 0);
        // Main and depth have independent admission. In particular, a textured
        // color pipeline rejecting ICB support must not disable compatible
        // depth-only pipelines. Retry only on a new supported pipeline or
        // a low-frequency scene probe for preparation/admission failures.
        let support = PIPELINE_SUPPORTED.load(atomic::Ordering::Relaxed);
        if p.main_disabled_at_support.is_some() { p.main_parked_frames=p.main_parked_frames.saturating_add(1); }
        if p.depth_disabled_at_support.is_some() { p.depth_parked_frames=p.depth_parked_frames.saturating_add(1); }
        if let Some(reason)=phase_retry_reason(p.main_disabled_at_support, support, p.main_parked_frames,
            MAIN_SUSPEND_REASON.load(atomic::Ordering::Relaxed)) {
            PHASE_RETRIES[0][reason].fetch_add(1, atomic::Ordering::Relaxed);
            p.main_disabled_at_support = None;
            p.main_parked_frames=0;
            p.empty_consumer_frames = 0;
            p.empty_preparation_frames = 0;
            p.main_attempted=false;
            p.main_prepared=0;
            p.main_executed=0;
            MAIN_SUSPEND_REASON.store(0, atomic::Ordering::Relaxed);
        }
        if let Some(reason)=phase_retry_reason(p.depth_disabled_at_support, support, p.depth_parked_frames,
            DEPTH_SUSPEND_REASON.load(atomic::Ordering::Relaxed)) {
            PHASE_RETRIES[1][reason].fetch_add(1, atomic::Ordering::Relaxed);
            p.depth_disabled_at_support = None;
            p.depth_parked_frames=0;
            p.depth_empty_frames = 0;
            p.depth_empty_preparation_frames = 0;
            DEPTH_SUSPEND_REASON.store(0, atomic::Ordering::Relaxed);
        }
        p.empty_preparation_frames = next_empty_consumer_frames(
            p.empty_preparation_frames, p.main_attempted, p.main_prepared != 0);
        p.main_attempted = false;
        p.main_prepared = 0;
        p.main_executed = 0;
        p.depth_prepared = 0;
        p.depth_attempted = false;
        p.depth_executed = 0;
        p.depth_capacity = 0;
        p.depth_slots = 0;
        p.prepared_this_frame = 0;
        p.executed_this_frame = 0;
        p.pending.clear();
        for s in &mut p.slots { s.used = false; }
        if p.main_disabled_at_support.is_none() {
            let reason = if p.empty_consumer_frames >= MAX_EMPTY_CONSUMER_FRAMES { 2 }
                else if p.empty_preparation_frames >= MAX_EMPTY_CONSUMER_FRAMES { 5 }
                else { 0 };
            if reason != 0 {
                p.main_disabled_at_support = Some(support);
                p.main_parked_frames=0;
                MAIN_SUSPEND_REASON.store(reason, atomic::Ordering::Relaxed);
                log::warn!("platinum main ICB lane suspended: reason={reason}, support_generation={support}; preserving ordinary indirect draws and independent depth admission");
            }
        }
        if p.depth_disabled_at_support.is_none() {
            let reason=if p.depth_empty_frames >= MAX_EMPTY_CONSUMER_FRAMES {2}
                else if p.depth_empty_preparation_frames >= MAX_EMPTY_CONSUMER_FRAMES {5}
                else {0};
            if reason!=0 {
                p.depth_disabled_at_support = Some(support);
                p.depth_parked_frames=0;
                DEPTH_SUSPEND_REASON.store(reason, atomic::Ordering::Relaxed);
                log::warn!("platinum depth ICB lane suspended: reason={reason}, support_generation={support}; preserving ordinary indirect draws");
            }
        }
        MAIN_ADMITTED.store(p.main_disabled_at_support.is_none(), atomic::Ordering::Relaxed);
        DEPTH_ADMITTED.store(p.depth_disabled_at_support.is_none(), atomic::Ordering::Relaxed);
    }
}

impl CommandEncoder {
    /// Record on a fresh raw-only wgpu command encoder, submitted after the
    /// normal main indirect-argument producer and before the main render pass.
    /// The caller must use the same queue, preserve graph order, and keep the
    /// owning wgpu buffers valid for this frame.
    pub unsafe fn platinum_prepare_indexed_icbs(&mut self, jobs: &[PlatinumIcbJob]) -> usize {
        if jobs.is_empty() || !platinum_icb_phase_enabled(jobs[0].key.phase)
            || jobs.iter().any(|job| job.key.phase != jobs[0].key.phase)
            || !self.shared.settings.retain_command_buffer_references
            || !self.shared.device.supportsFamily(MTLGPUFamily::Apple7)
            || self.state.render.is_some() || self.state.compute.is_some()
            || self.state.blit.is_some() || self.state.acceleration_structure_builder.is_some()
        { return 0; }
        let mut pool = self.shared.platinum_icb.lock();
        pool.main_attempted |= jobs.iter().any(|job| job.key.phase == PlatinumIcbPhase::Main);
        pool.depth_attempted |= jobs.iter().any(|job| job.key.phase.is_depth());
        if !pool.attempted {
            pool.attempted = true;
            pool.kernel = Kernel::new(&self.shared);
            if pool.kernel.is_none() {
                SUSPEND_REASON.store(3, atomic::Ordering::Relaxed);
                SUSPENDED.store(true, atomic::Ordering::Relaxed);
                log::warn!("platinum native ICB suspended: kernel unavailable; preserving ordinary indirect draws");
            }
        }
        let Some(kernel) = pool.kernel.as_ref() else { return 0; };
        let u16_pipeline = kernel.u16_pipeline.clone();
        let u32_pipeline = kernel.u32_pipeline.clone();
        let arg_encoder = kernel.argument_encoder.clone();
        let Some(raw) = self.raw_command_buffer() else { return 0; };
        // Reserve slots before recording so an optimized persistent slot can
        // be reset with a blit encoder before GPU command translation begins.
        let mut selected: Vec<(usize, &PlatinumIcbJob)> = Vec::with_capacity(jobs.len().min(MAX_SLOTS));
        for job in jobs.iter().take(MAX_SLOTS) {
            if pool.pending.contains_key(&job.key)
                || selected.iter().any(|(_, prior)| prior.key == job.key) { continue; }
            let depth = job.key.phase.is_depth();
            if depth && (!platinum_depth_icb_enabled()
                || pool.depth_slots >= MAX_DEPTH_SLOTS
                || pool.depth_capacity.saturating_add(job.key.count.next_power_of_two()) > MAX_DEPTH_CAPACITY) {
                continue;
            }
            let chosen = pool.slots.iter().enumerate()
                .filter(|(_,s)| !s.used && s.capacity >= job.key.count)
                .min_by_key(|(_,s)| s.capacity).map(|(i,_)| i);
            let i = if let Some(i) = chosen {
                pool.slots[i].used = true;
                i
            } else {
                let capacity = job.key.count.next_power_of_two();
                if pool.slots.len() < MAX_SLOTS && pool.capacity.saturating_add(capacity) <= MAX_CAPACITY {
                    let Some(slot) = Slot::new(&self.shared.device, &arg_encoder, capacity) else { continue; };
                    let i = pool.slots.len();
                    pool.slots.push(slot);
                    pool.capacity += capacity;
                    add(4, 1);
                    i
                } else {
                    // Replace an unused smaller slot if it makes this batch fit.
                    // Previously encoded buffers retain their own resources;
                    // never replace a slot with a receipt in this frame.
                    let replacement = pool.slots.iter().enumerate()
                        .filter(|(_,s)| !s.used && s.capacity < capacity
                            && pool.capacity - s.capacity + capacity <= MAX_CAPACITY)
                        .max_by_key(|(_,s)| s.capacity).map(|(i,_)| i);
                    let Some(i) = replacement else { continue; };
                    let Some(slot) = Slot::new(&self.shared.device, &arg_encoder, capacity) else { continue; };
                    pool.capacity = pool.capacity - pool.slots[i].capacity + capacity;
                    pool.slots[i] = slot;
                    add(4, 1);
                    i
                }
            };
            if depth {
                // An oversized recycled slot is charged at its actual size.
                // Do not consume the main pass reserve.
                let capacity = pool.slots[i].capacity;
                if pool.depth_capacity.saturating_add(capacity) > MAX_DEPTH_CAPACITY {
                    pool.slots[i].used = false;
                    continue;
                }
                pool.depth_capacity += capacity;
                pool.depth_slots += 1;
            }
            selected.push((i, job));
        }
        if selected.is_empty() { return 0; }

        // Metal optimization may coalesce/reset internal command records.
        // Reset the entire optimized slot before writing new commands, not
        // just the current batch range. Use the same retained-reference CB.
        if selected.iter().any(|(i, _)| pool.slots[*i].optimized) {
            if let Some(blit) = raw.blitCommandEncoder() {
                blit.setLabel(Some(&NSString::from_str("platinum ICB reset")));
                for (i, _) in &selected {
                    let slot = &mut pool.slots[*i];
                    if slot.optimized {
                        unsafe { blit.resetCommandsInBuffer_withRange(&slot.icb,
                            NSRange { location: 0, length: slot.capacity as usize }); }
                    }
                }
                blit.endEncoding();
            } else {
                // A failed reset cannot expose an old optimized command.
                selected.retain(|(i, _)| !pool.slots[*i].optimized);
            }
        }
        if selected.is_empty() { return 0; }
        let Some(compute) = raw.computeCommandEncoder() else { return 0; };
        // Only clear reset bookkeeping once the producer can record work.
        // A discarded reset-only encoder must leave prior optimized slots
        // marked for reset when selected again.
        for (i, _) in &selected { pool.slots[*i].optimized = false; }
        compute.setLabel(Some(&NSString::from_str("platinum native indexed ICB translation")));
        let mut prepared = 0usize;
        let mut prepared_arguments = 0u32;
        for &(i, job) in &selected {
            let slot = &pool.slots[i];
            let pipeline = if job.key.stride == 2 { &u16_pipeline } else { &u32_pipeline };
            compute.setComputePipelineState(pipeline);
            compute.useResource_usage(ProtocolObject::from_ref(&*slot.icb), MTLResourceUsage::Write);
            let params = [(job.key.offset / core::mem::size_of::<wgt::DrawIndexedIndirectArgs>() as u64) as u32,
                job.key.count, job.index_elements, 0];
            unsafe {
                compute.setBuffer_offset_atIndex(Some(&slot.argument_buffer), 0, 0);
                compute.setBuffer_offset_atIndex(Some(&job.arguments), 0, 1);
                compute.setBuffer_offset_atIndex(Some(&job.indices), 0, 2);
                compute.setBytes_length_atIndex(NonNull::new_unchecked(params.as_ptr() as *mut c_void),
                    core::mem::size_of_val(&params), 3);
                let width = job.key.count as usize;
                compute.dispatchThreads_threadsPerThreadgroup(
                    MTLSize { width, height: 1, depth: 1 },
                    MTLSize { width: width.min(64), height: 1, depth: 1 },
                );
            }
            pool.pending.insert(job.key, i);
            if job.key.phase.is_depth() { pool.depth_prepared += 1; }
            else { pool.main_prepared += 1; }
            prepared += 1;
            prepared_arguments = prepared_arguments.saturating_add(job.key.count);
            add(1, u64::from(job.key.count));
        }
        compute.endEncoding();

        // Apple's optimizeIndirectCommandBuffer removes redundant/empty
        // commands without changing ordering. All execute ranges start at 0.
        // Do not add a submission: the blit is on the producer's existing CB.
        if compaction_enabled() && pool.previous_frame_compaction
            && prepared_arguments >= MIN_COMPACTION_ARGUMENTS
        {
            if let Some(blit) = raw.blitCommandEncoder() {
                blit.setLabel(Some(&NSString::from_str("platinum ICB compaction")));
                for &(i, job) in &selected {
                    let slot = &mut pool.slots[i];
                    unsafe { blit.optimizeIndirectCommandBuffer_withRange(&slot.icb,
                        NSRange { location: 0, length: job.key.count as usize }); }
                    slot.optimized = true;
                }
                blit.endEncoding();
                OPTIMIZED_BATCHES.fetch_add(selected.len() as u64, atomic::Ordering::Relaxed);
                if !COMPACTION_LOGGED.swap(true, atomic::Ordering::Relaxed) {
                    log::info!("platinum ICB compaction admitted after proven consumer: {} batches, {} arguments", prepared, prepared_arguments);
                }
            }
        }
        add(0, prepared as u64);
        pool.prepared_this_frame = pool.prepared_this_frame.saturating_add(prepared as u32);
        prepared
    }

    pub(super) fn platinum_try_execute_icb(&mut self, buffer: &Buffer, offset: u64, count: u32, phase: PlatinumIcbPhase, pipeline: PlatinumIcbPipeline) -> bool {
        // Existing ICB-capable pipelines outlive session suspension. Do not
        // lock the pool or report false receipt misses on the fallback path.
        if !(platinum_icb_min_batch()..=MAX).contains(&count) || !platinum_icb_phase_enabled(phase) { return false; }
        let Some(index) = self.state.index.as_ref() else { return false; };
        let Some(render) = self.state.render.as_ref() else { return false; };
        if index.offset != 0 || !matches!(index.stride, 2 | 4) { return false; }
        let key = Key { arguments: address(&*buffer.raw),
            indices: index.buffer_ptr.as_ptr() as *const () as usize, offset, count, stride: index.stride as u32, phase, pipeline };
        let icb = {
            let mut pool = self.shared.platinum_icb.lock();
            let Some(i) = pool.pending.remove(&key) else {
                RECEIPT_MISSES.fetch_add(1, atomic::Ordering::Relaxed);
                return false;
            };
            pool.slots[i].icb.clone()
        };
        // The ICB indirectly references the same index slab used by the
        // ordinary draw. Explicit residency/hazards are required for ICBs.
        unsafe {
            render.useResource_usage_stages(ProtocolObject::from_ref(&*icb), MTLResourceUsage::Read, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
            render.useResource_usage_stages(ProtocolObject::from_ref(index.buffer_ptr.as_ref()), MTLResourceUsage::Read, MTLRenderStages::Vertex);
            render.executeCommandsInBuffer_withRange(&icb, NSRange { location: 0, length: count as usize });
        }
        // ICB residency calls remain explicit. Invalidate any overlapping
        // argument-table receipts, rather than discarding unrelated textures.
        if platinum_resource_declaration_reuse_enabled() {
            self.temp.declaration_cache.invalidate_external_resource(&*icb as *const _ as *const () as usize);
            self.temp.declaration_cache.invalidate_external_resource(index.buffer_ptr.as_ptr() as *const () as usize);
        }
        {
            let mut pool = self.shared.platinum_icb.lock();
            pool.executed_this_frame = pool.executed_this_frame.saturating_add(1);
            if phase.is_depth() {
                pool.depth_executed += 1;
                DEPTH_EXECUTIONS.fetch_add(1, atomic::Ordering::Relaxed);
            } else {
                pool.main_executed += 1;
                MAIN_EXECUTIONS.fetch_add(1, atomic::Ordering::Relaxed);
            }
        }
        add(2, 1);
        add(3, u64::from(count - 1));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compaction_requires_a_proven_consumer() {
        assert!(!compaction_worth_trying(0, 0));
        assert!(!compaction_worth_trying(100, 0));
        assert!(!compaction_worth_trying(100, 74));
        assert!(compaction_worth_trying(100, 75));
        assert!(compaction_worth_trying(100, 100));
    }

    #[test]
    fn unused_translation_is_bounded_and_idle_frames_are_neutral() {
        let mut frames = 0;
        for _ in 0..MAX_EMPTY_CONSUMER_FRAMES {
            frames = next_empty_consumer_frames(frames, true, false);
        }
        assert_eq!(frames, MAX_EMPTY_CONSUMER_FRAMES);
        assert_eq!(next_empty_consumer_frames(frames, false, false), frames);
        assert_eq!(next_empty_consumer_frames(frames, true, true), 0);
    }

    #[test]
    fn repeated_native_preparation_failure_is_bounded_and_idle_is_neutral() {
        let mut misses = 0;
        for _ in 0..MAX_EMPTY_CONSUMER_FRAMES {
            misses = next_empty_consumer_frames(misses, true, false);
        }
        assert_eq!(misses, MAX_EMPTY_CONSUMER_FRAMES);
        assert_eq!(next_empty_consumer_frames(misses, false, false), misses);
        assert_eq!(next_empty_consumer_frames(misses, true, true), 0);
    }

    #[test]
    fn phase_retry_is_bounded_and_receipt_failures_require_new_support() {
        assert_eq!(phase_retry_reason(None,20,SCENE_RETRY_FRAMES,5),None);
        assert_eq!(phase_retry_reason(Some(20),20,SCENE_RETRY_FRAMES-1,5),None);
        assert_eq!(phase_retry_reason(Some(20),20,SCENE_RETRY_FRAMES,5),Some(1));
        assert_eq!(phase_retry_reason(Some(0),0,SCENE_RETRY_FRAMES,5),None);
        assert_eq!(phase_retry_reason(Some(20),20,SCENE_RETRY_FRAMES,2),None);
        assert_eq!(phase_retry_reason(Some(20),21,0,2),Some(0));
    }

    #[test]
    fn native_receipts_require_the_entire_draw_identity() {
        let a = Key { arguments: 1, indices: 2, offset: 20, count: 64, stride: 2, phase: PlatinumIcbPhase::Main,
            pipeline: PlatinumIcbPipeline(NonZeroU64::new(1).unwrap()) };
        assert_ne!(a, Key { phase: PlatinumIcbPhase::EarlyDepth, ..a });
        assert_ne!(Key { phase: PlatinumIcbPhase::EarlyDepth, ..a }, Key { phase: PlatinumIcbPhase::LateDepth, ..a });
        assert_ne!(a, Key { offset: 40, ..a });
        assert_ne!(a, Key { indices: 3, ..a });
        assert_ne!(a, Key { stride: 4, ..a });
        assert_ne!(a, Key { count: 63, ..a });
        assert_ne!(a, Key { pipeline: PlatinumIcbPipeline(NonZeroU64::new(2).unwrap()), ..a });
        let mut pending = HashMap::new();
        pending.insert(a, 0usize);
        pending.insert(Key { phase: PlatinumIcbPhase::EarlyDepth, ..a }, 1);
        pending.retain(|key, _| key.phase != PlatinumIcbPhase::Main);
        assert!(!pending.contains_key(&a));
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn pipeline_capture_does_not_reuse_another_creation_result() {
        let outer = PlatinumIcbPipeline(NonZeroU64::new(10).unwrap());
        let inner = PlatinumIcbPipeline(NonZeroU64::new(11).unwrap());
        let (_, captured) = platinum_capture_icb_pipeline(|| {
            PIPELINE_CAPTURE.set(Some(outer));
            let (_, nested) = platinum_capture_icb_pipeline(|| {
                PIPELINE_CAPTURE.set(Some(inner));
            });
            assert_eq!(nested, Some(inner));
        });
        assert_eq!(captured, Some(outer));
        assert_eq!(platinum_capture_icb_pipeline(|| ()).1, None);
    }
}
