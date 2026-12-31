/*!
# Metal API internals.

## Pipeline Layout

In Metal, immediates, vertex buffers, and resources in the bind groups
are all placed together in the native resource bindings, which work similarly to D3D11:
there are tables of textures, buffers, and samplers.

We put immediates first (if any) in the table, followed by bind group 0
resources, followed by other bind groups. The vertex buffers are bound at the very
end of the VS buffer table.

!*/

#[allow(
    deprecated,
    reason = "MTLFeatureSet` is superseded by `MTLGpuFamily`.
        However, `MTLGpuFamily` is only supported starting MacOS 10.15, whereas our minimum target is MacOS 10.13,
        See https://github.com/gpuweb/gpuweb/issues/1069 for minimum spec.
        TODO: Eventually all deprecated features should be abstracted and use new api when available."
)]
mod adapter;
mod command;
mod conv;
mod device;
#[cfg(target_os = "ios")]
mod platinum_completion_batch;
#[cfg(target_os = "ios")]
mod platinum_declaration_cache;
#[cfg(target_os = "ios")]
mod platinum_submission_policy;
#[cfg(target_os = "ios")]
mod platinum_fragment_policy;
#[cfg(target_os = "ios")]
pub use device::platinum_fragment_table_totals;
#[cfg(target_os = "ios")]
mod platinum_icb;
#[cfg(target_os = "ios")]
pub use platinum_icb::{
    platinum_capture_icb_pipeline, platinum_depth_icb_enabled, platinum_icb_audit_totals,
    platinum_icb_enabled, platinum_main_icb_enabled, platinum_icb_phase_enabled, platinum_icb_min_batch,
    platinum_icb_phase_suspend_reasons, platinum_icb_note_producer_skip, platinum_icb_pipeline_totals,
    platinum_icb_pipeline_classes, platinum_icb_failure_examples, platinum_icb_phase_retry_totals,
    platinum_icb_textured_probe,
    platinum_icb_suspend_for_indirect_validation, platinum_icb_suspend_for_missing_labels,
    platinum_icb_totals, PlatinumIcbBuffer, PlatinumIcbJob, PlatinumIcbPhase, PlatinumIcbPipeline,
};
mod library_from_metallib;
mod surface;
mod time;

/// Bounded launch breadcrumbs for the diagnostic IPA. Each stage is written once.
/// All callers use distinct bit positions; disabled builds never touch the filesystem.
#[cfg(target_os = "ios")]
pub fn platinum_startup_trace(stage: u32, message: core::fmt::Arguments<'_>) {
    use std::io::Write as _;
    use core::sync::atomic::{AtomicU64, Ordering};
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static SEEN: AtomicU64 = AtomicU64::new(0);
    if !*ENABLED.get_or_init(|| std::env::var("NVF_IOS_STARTUP_METAL_TRACE").is_ok_and(|v| v == "1")) { return; }
    let Some(bit) = 1u64.checked_shl(stage) else { return; };
    if SEEN.load(Ordering::Relaxed) & bit != 0 || SEEN.fetch_or(bit, Ordering::Relaxed) & bit != 0 { return; }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).or_else(std::env::home_dir);
    if let Some(home) = home {
        let path = home.join("Documents").join("Mojave-Engine-Diagnostics.txt");
        if let Ok(mut out) = std::fs::OpenOptions::new().append(true).open(path) {
            let _ = writeln!(out, "metal startup [{stage}]: {message}");
        }
    }
}

#[cfg(target_os = "ios")]
pub const PLATINUM_PACKED_CAMERA_LABEL: &str = "platinum ordered camera";

#[cfg(target_os = "ios")]
pub fn platinum_metal_pass_packing_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("NVF_PLATINUM_METAL_PASS_PACKING").as_deref()
            == Some(std::ffi::OsStr::new("1"))
    })
}

#[cfg(target_os = "ios")]
static PLATINUM_PACKED_TRANSFERS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_APPENDED_TRANSFERS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_PRESENT_TRANSITIONS_ELIDED: atomic::AtomicU64 = atomic::AtomicU64::new(0);

#[cfg(target_os = "ios")]
pub fn platinum_record_packed_transfer(appended: bool) {
    PLATINUM_PACKED_TRANSFERS.fetch_add(1, atomic::Ordering::Relaxed);
    if appended {
        PLATINUM_APPENDED_TRANSFERS.fetch_add(1, atomic::Ordering::Relaxed);
    }
}

#[cfg(target_os = "ios")]
pub fn platinum_record_present_transition_elision() {
    PLATINUM_PRESENT_TRANSITIONS_ELIDED.fetch_add(1, atomic::Ordering::Relaxed);
}

#[cfg(target_os = "ios")]
pub fn platinum_submission_consolidation_totals() -> [u64; 3] {
    use atomic::Ordering::Relaxed;
    [PLATINUM_PACKED_TRANSFERS.load(Relaxed),
        PLATINUM_APPENDED_TRANSFERS.load(Relaxed),
        PLATINUM_PRESENT_TRANSITIONS_ELIDED.load(Relaxed)]
}

#[cfg(target_os = "ios")]
static PLATINUM_PACKED_PASSES: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_APPENDED_PASSES: atomic::AtomicU64 = atomic::AtomicU64::new(0);

#[cfg(target_os = "ios")]
pub fn platinum_record_packed_pass(appended: bool) {
    PLATINUM_PACKED_PASSES.fetch_add(1, atomic::Ordering::Relaxed);
    if appended {
        PLATINUM_APPENDED_PASSES.fetch_add(1, atomic::Ordering::Relaxed);
    }
}

// Prior-discard candidates only: [render safe, render conflict,
// compute safe, compute conflict]. An admission is not a native commit count.
#[cfg(target_os = "ios")]
static PLATINUM_DISCARD_PACKING: [atomic::AtomicU64; 4] =
    [const { atomic::AtomicU64::new(0) }; 4];
#[cfg(target_os = "ios")]
pub fn platinum_note_discard_packing(compute: bool, safe: bool) {
    PLATINUM_DISCARD_PACKING[usize::from(compute) * 2 + usize::from(!safe)]
        .fetch_add(1, atomic::Ordering::Relaxed);
}
#[cfg(target_os = "ios")]
pub fn platinum_discard_packing_totals() -> [u64; 4] {
    core::array::from_fn(|i| PLATINUM_DISCARD_PACKING[i].load(atomic::Ordering::Relaxed))
}

// [render pre-pass allocation avoided, compute pre-pass allocation avoided,
// current-discard packed, current-discard rejected].
#[cfg(target_os = "ios")]
static PLATINUM_PASS_PREFIX: [atomic::AtomicU64; 4] =
    [const { atomic::AtomicU64::new(0) }; 4];
#[cfg(target_os = "ios")]
pub fn platinum_note_pass_transition_elision(compute: bool) {
    PLATINUM_PASS_PREFIX[usize::from(compute)].fetch_add(1, atomic::Ordering::Relaxed);
}
#[cfg(target_os = "ios")]
pub fn platinum_note_current_discard_packing(packed: bool) {
    PLATINUM_PASS_PREFIX[2 + usize::from(!packed)].fetch_add(1, atomic::Ordering::Relaxed);
}
#[cfg(target_os = "ios")]
pub fn platinum_pass_prefix_totals() -> [u64; 4] {
    core::array::from_fn(|i| PLATINUM_PASS_PREFIX[i].load(atomic::Ordering::Relaxed))
}

#[cfg(target_os = "ios")]
pub fn platinum_pass_packing_totals() -> (bool, u64, u64) {
    (platinum_metal_pass_packing_enabled(),
        PLATINUM_PACKED_PASSES.load(atomic::Ordering::Relaxed),
        PLATINUM_APPENDED_PASSES.load(atomic::Ordering::Relaxed))
}

use alloc::{
    string::{String, ToString as _},
    sync::Arc,
    vec::Vec,
};
use core::{fmt, iter, ops, ptr::NonNull, sync::atomic};
use std::sync::OnceLock;

use bitflags::bitflags;
use hashbrown::HashMap;
use naga::FastHashMap;
use objc2::{
    available,
    rc::{autoreleasepool, Retained},
    runtime::ProtocolObject,
};
use objc2_foundation::ns_string;
use objc2_metal::{
    MTLAccelerationStructure, MTLAccelerationStructureCommandEncoder, MTLArgumentBuffersTier,
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCounterSampleBuffer, MTLCullMode,
    MTLDepthClipMode, MTLDepthStencilState, MTLDevice, MTLDrawable, MTLIndexType,
    MTLLanguageVersion, MTLLibrary, MTLPrimitiveType, MTLReadWriteTextureTier,
    MTLRenderCommandEncoder, MTLRenderPipelineState, MTLRenderStages, MTLResource,
    MTLResourceUsage, MTLSamplerState, MTLSharedEvent, MTLSize, MTLTexture, MTLTextureType,
    MTLTriangleFillMode, MTLWinding,
};
use objc2_quartz_core::CAMetalLayer;
use parking_lot::{Condvar, Mutex, RwLock};

#[derive(Clone, Debug)]
pub struct Api;

type ResourceIndex = u32;

impl crate::Api for Api {
    const VARIANT: wgt::Backend = wgt::Backend::Metal;

    type Instance = Instance;
    type Surface = Surface;
    type Adapter = Adapter;
    type Device = Device;

    type Queue = Queue;
    type CommandEncoder = CommandEncoder;
    type CommandBuffer = CommandBuffer;

    type Buffer = Buffer;
    type Texture = Texture;
    type SurfaceTexture = SurfaceTexture;
    type TextureView = TextureView;
    type Sampler = Sampler;
    type QuerySet = QuerySet;
    type Fence = Fence;

    type BindGroupLayout = BindGroupLayout;
    type BindGroup = BindGroup;
    type PipelineLayout = PipelineLayout;
    type ShaderModule = ShaderModule;
    type RenderPipeline = RenderPipeline;
    type RayTracingPipeline = RayTracingPipeline;
    type ComputePipeline = ComputePipeline;
    type PipelineCache = PipelineCache;

    type AccelerationStructure = AccelerationStructure;
}

crate::impl_dyn_resource!(
    Adapter,
    AccelerationStructure,
    BindGroup,
    BindGroupLayout,
    Buffer,
    CommandBuffer,
    CommandEncoder,
    ComputePipeline,
    Device,
    Fence,
    Instance,
    PipelineCache,
    PipelineLayout,
    QuerySet,
    Queue,
    RenderPipeline,
    RayTracingPipeline,
    Sampler,
    ShaderModule,
    Surface,
    SurfaceTexture,
    Texture,
    TextureView
);

/// Provides availability information about Mac APIs.
///
/// This may include Metal features that depend only on software support.
/// Features with varying hardware support are in [`CapabilitiesQuery`]
///
/// When feature detection is only needed once, it may also be done inline.
struct OsFeatures;

impl OsFeatures {
    fn display_sync() -> bool {
        // https://developer.apple.com/documentation/quartzcore/cametallayer/displaysyncenabled
        available!(macos = 10.13) || cfg!(target_abi = "macabi")
    }
}

#[derive(Debug)]
pub struct Instance {
    flags: wgt::InstanceFlags,
}

impl Instance {
    pub fn create_surface_from_layer(&self, layer: &CAMetalLayer) -> Surface {
        Surface::from_layer(layer)
    }
}

impl crate::Instance for Instance {
    type A = Api;

    unsafe fn init(desc: &crate::InstanceDescriptor<'_>) -> Result<Self, crate::InstanceError> {
        profiling::scope!("Init Metal Backend");
        #[cfg(target_os = "ios")]
        platinum_startup_trace(0, format_args!("Metal backend instance initialization"));
        // We do not enable metal validation based on the validation flags as it affects the entire
        // process. Instead, we enable the validation inside the test harness itself in tests/src/native.rs.
        Ok(Instance { flags: desc.flags })
    }

    unsafe fn create_surface(
        &self,
        display_handle: raw_window_handle::RawDisplayHandle,
        window_handle: raw_window_handle::RawWindowHandle,
    ) -> Result<Surface, crate::InstanceError> {
        #[cfg(target_os = "ios")]
        platinum_startup_trace(1, format_args!("creating Metal surface from native window handle"));
        let layer = match (display_handle, window_handle) {
            (
                raw_window_handle::RawDisplayHandle::AppKit(_),
                raw_window_handle::RawWindowHandle::AppKit(handle),
            ) => unsafe { raw_window_metal::Layer::from_ns_view(handle.ns_view) },
            (
                raw_window_handle::RawDisplayHandle::UiKit(_),
                raw_window_handle::RawWindowHandle::UiKit(handle),
            ) => unsafe { raw_window_metal::Layer::from_ui_view(handle.ui_view) },
            _ => {
                return Err(crate::InstanceError::new(format!(
                    "window handle {window_handle:?} is not a Metal-compatible handle"
                )))
            }
        };

        // SAFETY: The layer is an initialized instance of `CAMetalLayer`, and
        // we transfer the retain count to `Retained` using `into_raw`.
        let layer = unsafe {
            Retained::from_raw(layer.into_raw().cast::<CAMetalLayer>().as_ptr()).unwrap()
        };

        #[cfg(target_os = "ios")]
        platinum_startup_trace(2, format_args!("CAMetalLayer obtained from native window"));
        Ok(Surface::new(layer))
    }

    unsafe fn enumerate_adapters(
        &self,
        _surface_hint: Option<&Surface>,
    ) -> Vec<crate::ExposedAdapter<Api>> {
        #[cfg(target_os = "ios")]
        platinum_startup_trace(3, format_args!("enumerating Metal devices"));
        let devices = objc2_metal::MTLCopyAllDevices();
        #[cfg(target_os = "ios")]
        platinum_startup_trace(4, format_args!("Metal device enumeration returned"));
        let instance_flags = self.flags;
        let mut adapters: Vec<crate::ExposedAdapter<Api>> = devices
            .into_iter()
            .map(|d| AdapterShared::expose(d, instance_flags))
            .collect();
        adapters.sort_by_key(|ad| {
            (
                ad.adapter.shared.private_caps.low_power,
                ad.adapter.shared.private_caps.headless,
            )
        });
        #[cfg(target_os = "ios")]
        platinum_startup_trace(5, format_args!("Metal adapters exposed: {}", adapters.len()));
        adapters
    }
}

bitflags!(
    /// Similar to `MTLCounterSamplingPoint`, but a bit higher abstracted for our purposes.
    #[derive(Debug, Copy, Clone)]
    pub struct TimestampQuerySupport: u32 {
        /// On creating Metal encoders.
        const STAGE_BOUNDARIES = 1 << 1;
        /// Within existing draw encoders.
        const ON_RENDER_ENCODER = Self::STAGE_BOUNDARIES.bits() | (1 << 2);
        /// Within existing dispatch encoders.
        const ON_COMPUTE_ENCODER = Self::STAGE_BOUNDARIES.bits() | (1 << 3);
        /// Within existing blit encoders.
        const ON_BLIT_ENCODER = Self::STAGE_BOUNDARIES.bits() | (1 << 4);

        /// Within any wgpu render/compute pass.
        const INSIDE_WGPU_PASSES = Self::ON_RENDER_ENCODER.bits() | Self::ON_COMPUTE_ENCODER.bits();
    }
);

#[allow(dead_code)]
struct CapabilitiesQuery {
    msl_version: MTLLanguageVersion,
    fragment_rw_storage: bool,
    read_write_texture_tier: MTLReadWriteTextureTier,
    msaa_desktop: bool,
    msaa_apple3: bool,
    msaa_apple7: bool,
    resource_heaps: bool,
    argument_buffers: Option<MTLArgumentBuffersTier>,
    mutable_comparison_samplers: bool,
    sampler_clamp_to_border: bool,
    indirect_draw_dispatch: bool,
    base_vertex_first_instance_drawing: bool,
    dual_source_blending: bool,
    low_power: bool,
    headless: bool,
    layered_rendering: bool,
    function_specialization: bool,
    depth_clip_mode: bool,
    texture_cube_array: bool,
    supports_float_filtering: bool,
    format_depth24_stencil8: bool,
    format_depth32_stencil8_filter: bool,
    format_depth32_stencil8_none: bool,
    format_min_srgb_channels: u8,
    format_b5: bool,
    format_bc: bool,
    format_eac_etc: bool,
    format_astc: bool,
    format_astc_hdr: bool,
    format_astc_3d: bool,
    format_any8_unorm_srgb_all: bool,
    format_any8_unorm_srgb_no_write: bool,
    format_any8_snorm_all: bool,
    format_r16_norm_all: bool,
    format_r32_all: bool,
    format_r32_no_write: bool,
    format_r32float_no_write_no_filter: bool,
    format_r32float_no_filter: bool,
    format_r32float_all: bool,
    format_rgba8_srgb_all: bool,
    format_rgba8_srgb_no_write: bool,
    format_rgb10a2_unorm_all: bool,
    format_rgb10a2_unorm_no_write: bool,
    format_rgb10a2_uint_write: bool,
    format_rg11b10_all: bool,
    format_rg11b10_no_write: bool,
    format_rgb9e5_all: bool,
    format_rgb9e5_no_write: bool,
    format_rgb9e5_filter_only: bool,
    format_rg32_color: bool,
    format_rg32_color_write: bool,
    format_rg32float_all: bool,
    format_rg32float_color_blend: bool,
    format_rg32float_no_filter: bool,
    format_rgba32int_color: bool,
    format_rgba32int_color_write: bool,
    format_rgba32float_color: bool,
    format_rgba32float_color_write: bool,
    format_rgba32float_all: bool,
    format_depth16unorm: bool,
    format_depth16unorm_filter: bool,
    format_depth32float_filter: bool,
    format_depth32float_none: bool,
    format_bgr10a2_all: bool,
    format_bgr10a2_no_write: bool,
    max_textures_per_stage: (ResourceIndex, ResourceIndex),
    max_binding_array_elements: ResourceIndex,
    max_sampler_binding_array_elements: ResourceIndex,
    buffer_alignment: u64,
    constant_buffer_offset_alignment: u32,
    max_buffer_size: u64,
    max_texture_size: u64,
    max_texture_3d_size: u64,
    max_texture_layers: u64,
    max_fragment_input_components: u64,
    max_color_render_targets: u8,
    max_color_attachment_bytes_per_sample: u8,
    max_inter_stage_shader_variables: u32,
    max_threads_per_group: u32,
    max_total_threadgroup_memory: u32,
    sample_count_mask: crate::TextureFormatCapabilities,
    supports_debug_markers: bool,
    supports_binary_archives: bool,
    supports_arrays_of_textures: bool,
    supports_arrays_of_textures_write: bool,
    supports_depth_clip_control: bool,
    supports_shader_primitive_index: bool,
    has_unified_memory: Option<bool>,
    timestamp_query_support: TimestampQuerySupport,
    supports_simd_scoped_operations: bool,
    supports_cooperative_matrix: bool,
    int64: bool,
    int64_atomics_min_max: bool,
    int64_atomics: bool,
    float_atomics: bool,
    mesh_shaders: bool,
    max_task_workgroup_count: u32,
    max_mesh_workgroup_count: u32,
    max_task_payload_size: u32,
    supported_vertex_amplification_factor: u32,
    shader_barycentrics: bool,
    supports_memoryless_storage: bool,
    supports_raytracing: bool,
    shader_per_vertex: bool,
    supports_multisample_array: bool,
}

#[derive(Debug)]
struct PrivateCapabilities {
    msl_version: MTLLanguageVersion,
    low_power: bool,
    headless: bool,
    has_unified_memory: Option<bool>,
    timestamp_query_support: TimestampQuerySupport,
    supports_memoryless_storage: bool,
    mesh_shaders: bool,
}

#[derive(Debug)]
struct PrivateTextureFormatCapabilities {
    read_write_texture_tier: MTLReadWriteTextureTier,
    sample_count_mask: crate::TextureFormatCapabilities,
    int64_atomics: bool,
    msaa_desktop: bool,
    msaa_apple3: bool,
    msaa_apple7: bool,
    format_r32float_all: bool,
    format_rgba8_srgb_all: bool,
    format_rgb10a2_uint_write: bool,
    format_rgb10a2_unorm_all: bool,
    format_rg11b10_all: bool,
    format_rg32float_all: bool,
    format_rgba32float_all: bool,
    format_depth16unorm: bool,
    format_depth16unorm_filter: bool,
    format_depth32float_filter: bool,
    format_depth24_stencil8: bool,
    format_bc: bool,
    format_eac_etc: bool,
    format_astc: bool,
    format_astc_hdr: bool,
}

#[derive(Clone, Debug)]
struct PrivateDisabilities {
    /// Near depth is not respected properly on some Intel GPUs.
    broken_viewport_near_depth: bool,
    /// Multi-target clears don't appear to work properly on Intel GPUs.
    #[allow(dead_code)]
    broken_layered_clear_image: bool,
}

#[derive(Debug)]
struct Settings {
    retain_command_buffer_references: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            retain_command_buffer_references: true,
        }
    }
}

#[derive(Debug)]
struct AdapterShared {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    disabilities: PrivateDisabilities,
    private_caps: PrivateCapabilities,
    private_texture_format_caps: PrivateTextureFormatCapabilities,
    settings: Settings,
    presentation_timer: time::PresentationTimer,
    #[cfg(target_os = "ios")]
    platinum_icb: Mutex<platinum_icb::Pool>,
    #[cfg(target_os = "ios")]
    platinum_probes: OnceLock<(u8, [u8; 4])>,
    #[cfg(target_os = "ios")]
    platinum_fragment_path: OnceLock<platinum_fragment_policy::FragmentPath>,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(AdapterShared: Send, Sync);

impl AdapterShared {
    fn new(
        device: Retained<ProtocolObject<dyn MTLDevice>>,
        capabilities_query: &CapabilitiesQuery,
    ) -> Self {
        let private_caps = capabilities_query.private_capabilities();
        let private_texture_format_caps = capabilities_query.private_texture_format_capabilities();
        log::debug!("{private_caps:#?}");
        log::debug!("{private_texture_format_caps:#?}");

        Self {
            disabilities: PrivateDisabilities::new(&device),
            private_caps,
            private_texture_format_caps,
            device,
            settings: Settings::default(),
            presentation_timer: time::PresentationTimer::new(),
            #[cfg(target_os = "ios")]
            platinum_icb: Mutex::new(platinum_icb::Pool::default()),
            #[cfg(target_os = "ios")]
            platinum_probes: OnceLock::new(),
            #[cfg(target_os = "ios")]
            platinum_fragment_path: OnceLock::new(),
        }
    }

    fn expose(
        device: Retained<ProtocolObject<dyn MTLDevice>>,
        instance_flags: wgt::InstanceFlags,
    ) -> crate::ExposedAdapter<Api> {
        autoreleasepool(|_| {
            let name = device.name().to_string();
            let capabilities_query = CapabilitiesQuery::new(&device);
            let shared = AdapterShared::new(device, &capabilities_query);
            let features = capabilities_query.features();
            let capabilities = capabilities_query.capabilities(instance_flags);
            crate::ExposedAdapter {
                info: wgt::AdapterInfo {
                    name,
                    // These are hardcoded based on typical values for Metal devices
                    //
                    // See <https://github.com/gpuweb/gpuweb/blob/main/proposals/subgroups.md#adapter-info>
                    // for more information.
                    subgroup_min_size: 4,
                    subgroup_max_size: 64,
                    transient_saves_memory: Some(shared.private_caps.supports_memoryless_storage),
                    ..wgt::AdapterInfo::new(shared.private_caps.device_type(), wgt::Backend::Metal)
                },
                features,
                capabilities,
                adapter: Adapter::new(Arc::new(shared)),
            }
        })
    }
}

#[derive(Debug)]
pub struct Adapter {
    shared: Arc<AdapterShared>,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(Adapter: Send, Sync);

#[derive(Debug)]
pub struct Queue {
    shared: Arc<QueueShared>,
    timestamp_period: f32,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(Queue: Send, Sync);

impl Queue {
    /// Only the ordinary retained-reference Metal queue with no staged
    /// external synchronization can omit a transition-only present submit.
    /// The caller also proves that no clear or pending-write recording exists.
    #[cfg(target_os = "ios")]
    pub fn platinum_can_elide_present_transition(&self) -> bool {
        platinum_gpu::empty_graph_elision_enabled()
            && platinum_submission_policy::defer_transitions(
                self.shared.platinum_retained_present_queue,
                self.shared.relay.get().is_some(),
                !self.shared.pending_waits.lock().is_empty(),
                !self.shared.pending_signals.lock().is_empty(),
            )
    }

    /// The core additionally holds the submission and pending-write locks and
    /// proves that an actual predecessor exists with no staged resources.
    #[cfg(target_os = "ios")]
    pub fn platinum_idle_finalization_admitted(&self, previous: u64, staged_work: bool) -> bool {
        platinum_submission_policy::idle_finalization_admitted(previous, staged_work,
            self.shared.platinum_retained_present_queue && self.shared.relay.get().is_none()
            && self.shared.pending_waits.lock().is_empty()
            && self.shared.pending_signals.lock().is_empty())
    }

    pub unsafe fn queue_from_raw(
        raw: Retained<ProtocolObject<dyn MTLCommandQueue>>,
        timestamp_period: f32,
    ) -> Self {
        Self {
            shared: Arc::new(QueueShared {
                raw,
                // An imported queue has no proven wgpu reference-retention policy.
                #[cfg(target_os = "ios")]
                platinum_retained_present_queue: false,
                command_buffer_created_not_submitted: atomic::AtomicUsize::new(0),
                pending_waits: Mutex::new(Vec::new()),
                pending_signals: Mutex::new(Vec::new()),
                relay: OnceLock::new(),
            }),
            timestamp_period,
        }
    }

    pub fn as_raw(&self) -> &ProtocolObject<dyn MTLCommandQueue> {
        &self.shared.raw
    }

    /// Enable strict GPU-side ordering for [`Self::add_wait_event`].
    ///
    /// By default, `add_wait_event` encodes the wait on a separate
    /// internal command buffer. Metal allows independent command
    /// buffers in a queue to overlap on the GPU, so a wait CB does
    /// not strictly gate subsequent user command buffers when those
    /// CBs share no Metal-tracked resources with it. Single-stream
    /// pipelines often serialize anyway because the GPU has no other
    /// concurrent work to fill the slot, but mixed workloads (decode
    /// + compute + render) can race.
    ///
    /// When enabled, every [`crate::CommandEncoder::begin_encoding`]
    /// pre-encodes a wait on an internal `MTLSharedEvent` at the start
    /// of the new command buffer; every [`crate::Queue::submit`] then
    /// signals that event after draining the staged external waits.
    /// All command buffers since the previous submit are released in
    /// lockstep once the foreign signals arrive, regardless of GPU
    /// concurrency.
    ///
    /// Costs one extra `encodeWaitForEvent` per command buffer plus
    /// one extra internal command buffer per submit on this queue.
    /// Other queues are unaffected.
    ///
    /// Idempotent. Cannot be disabled - once enabled, the queue stays
    /// in strict mode for its lifetime, since command buffers already
    /// encoded would be stranded if the relay stopped firing.
    pub fn enable_strict_event_sync(&self) -> Result<(), crate::DeviceError> {
        if self.shared.relay.get().is_some() {
            return Ok(());
        }
        let event = self
            .shared
            .raw
            .device()
            .newSharedEvent()
            .ok_or(crate::DeviceError::OutOfMemory)?;
        let _ = self.shared.relay.set(Relay {
            event,
            next_release_value: atomic::AtomicU64::new(1),
            commit_lock: Mutex::new(()),
        });
        Ok(())
    }

    /// Stage an `MTLCommandBuffer::encodeWaitForEvent(event, value)` for
    /// the next [`crate::Queue::submit`]. Lets external producers be waited
    /// on without a CPU block.
    ///
    /// By default the wait is encoded onto a dedicated internal command
    /// buffer committed before the submit's user CBs - best-effort under
    /// cross-CB GPU concurrency, see [`Self::enable_strict_event_sync`]
    /// for strict gating. With strict mode enabled, the wait is chained
    /// through an internal relay event that gates every user command
    /// buffer encoded since the previous submit.
    ///
    /// Staging is queue-wide, not per-thread or per-submit: any
    /// `add_wait_event` call is consumed by whichever
    /// [`crate::Queue::submit`] runs next on this queue. If you stage
    /// events from multiple threads, coordinate the staging and the
    /// submit yourself, or another thread's submit may drain your
    /// pending waits.
    pub fn add_wait_event(&self, event: Retained<ProtocolObject<dyn MTLSharedEvent>>, value: u64) {
        self.shared.pending_waits.lock().push((event, value));
    }

    /// Remove `event` from the pending wait list if it is still present.
    /// Returns `true` if it was found and removed.
    pub fn remove_wait_event(&self, event: &ProtocolObject<dyn MTLSharedEvent>) -> bool {
        let target: *const ProtocolObject<dyn MTLSharedEvent> = event;
        let mut waits = self.shared.pending_waits.lock();
        let before = waits.len();
        waits.retain(|(e, _)| Retained::as_ptr(e) != target);
        waits.len() != before
    }

    /// Stage an `MTLCommandBuffer::encodeSignalEvent(event, value)` for
    /// the next [`crate::Queue::submit`]. The signal is encoded after
    /// the submit's own completion signal, so a foreign API waiting on
    /// `(event, value)` observes the wgpu work as done.
    ///
    /// Staging is queue-wide, not per-thread or per-submit: see
    /// [`Self::add_wait_event`] for the threading caveat.
    pub fn add_signal_event(
        &self,
        event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
        value: u64,
    ) {
        self.shared.pending_signals.lock().push((event, value));
    }

    /// Remove `event` from the pending signal list if it is still present.
    /// Returns `true` if it was found and removed.
    pub fn remove_signal_event(&self, event: &ProtocolObject<dyn MTLSharedEvent>) -> bool {
        let target: *const ProtocolObject<dyn MTLSharedEvent> = event;
        let mut signals = self.shared.pending_signals.lock();
        let before = signals.len();
        signals.retain(|(e, _)| Retained::as_ptr(e) != target);
        signals.len() != before
    }
}

type PendingEvents = Mutex<Vec<(Retained<ProtocolObject<dyn MTLSharedEvent>>, u64)>>;

/// Internal relay used by [`Queue::enable_strict_event_sync`] to chain
/// staged waits across all CBs in a submit.
///
/// `begin_encoding` reads `next_release_value` and pre-encodes
/// `encodeWaitForEvent(event, expected)` at the start of each CB.
/// `submit` claims the value via `fetch_add`, encodes the foreign
/// waits + `encodeSignalEvent(event, claimed)` on a wait CB, and
/// commits it. `commit_lock` serializes the claim+commit pair so
/// concurrent submits land their signals in monotonic *commit* order
/// on the CPU. GPU-side execution of the resulting wait CBs may still
/// reorder under concurrency; see the comment in `submit` for why
/// that's harmless.
#[derive(Debug)]
struct Relay {
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    next_release_value: atomic::AtomicU64,
    commit_lock: Mutex<()>,
}

#[derive(Debug)]
pub struct QueueShared {
    raw: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    // Immutable admission proof for skipping a transition-only present submit.
    #[cfg(target_os = "ios")]
    platinum_retained_present_queue: bool,
    // Tracks command buffers created via `CommandEncoder::begin_encoding` that
    // have not yet been submitted or discarded. Used to proactively fail
    // before hitting Metal's `maxCommandBufferCount`.
    //
    // (In a few places we call `.commandBuffer{,WithUnretainedReferences}` directly
    // to create command buffers for internal purposes. In those cases we always
    // commit the buffer immediately, so we don't adjust the counter for them.)
    command_buffer_created_not_submitted: atomic::AtomicUsize,
    pending_waits: PendingEvents,
    pending_signals: PendingEvents,
    relay: OnceLock<Relay>,
}

#[derive(Debug)]
pub struct Device {
    shared: Arc<AdapterShared>,
    features: wgt::Features,
    counters: Arc<wgt::HalCounters>,
    limits: wgt::Limits,
}

#[derive(Debug)]
pub struct Surface {
    render_layer: Mutex<Retained<CAMetalLayer>>,
    swapchain_format: RwLock<Option<wgt::TextureFormat>>,
    extent: RwLock<wgt::Extent3d>,
}

unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}

#[derive(Debug)]
pub struct SurfaceTexture {
    texture: Texture,
    // Useful for UI-intensive applications that are sensitive to
    // window resizing.
    drawable: Retained<ProtocolObject<dyn MTLDrawable>>,
    present_with_transaction: bool,
    // Receipt belongs to this acquisition, not a global drawable pointer.
    #[cfg(target_os = "ios")]
    platinum_present_scheduled: atomic::AtomicBool,
}

impl crate::DynSurfaceTexture for SurfaceTexture {}

impl core::borrow::Borrow<Texture> for SurfaceTexture {
    fn borrow(&self) -> &Texture {
        &self.texture
    }
}

impl core::borrow::Borrow<dyn crate::DynTexture> for SurfaceTexture {
    fn borrow(&self) -> &dyn crate::DynTexture {
        &self.texture
    }
}

unsafe impl Send for SurfaceTexture {}
unsafe impl Sync for SurfaceTexture {}

// Platinum Engine: sample real Metal command buffers, including submissions
// outside the explicit Bevy flush hook. Classify original encoder labels before
// the HAL changes the last buffer's label to "(wgpu internal) Signal".
#[cfg(target_os = "ios")]
mod platinum_gpu {
    use super::*;
    use core::cell::Cell;
    use atomic::Ordering::Relaxed;
    std::thread_local! {
        static KIND: Cell<u8> = const { Cell::new(0) };
    }
    struct Reset(u8);
    impl Drop for Reset {
        fn drop(&mut self) { KIND.with(|k| k.set(self.0)); }
    }
    pub(super) fn tagged<T>(kind: u8, f: impl FnOnce() -> T) -> T {
        let _reset = Reset(KIND.with(|k| k.replace(kind.min(3))));
        f()
    }
    // Finalization may contain screenshot or readback callbacks. Keep that
    // path on its original immediate cleanup wake rather than batching it.
    pub(super) fn immediate_cleanup() -> bool {
        KIND.with(|kind| kind.get() == 3)
    }
    // Reuse the existing native fence completion handler to count nonempty
    // graph submissions in flight. This does not count displayed frames.
    // The wait is only used by the late-drawable path, which otherwise has
    // no drawable-pool throttle before recording the next scene.
    #[derive(Default)]
    struct GraphAdmission {
        pending: u64,
        peak_pending: u64,
        submitted: u64,
        completed: u64,
        waits: u64,
        wait_us: u64,
        deadline_exhausted: u64,
    }
    static GRAPH_ADMISSION: Mutex<GraphAdmission> = Mutex::new(GraphAdmission {
        pending: 0, peak_pending: 0, submitted: 0, completed: 0,
        waits: 0, wait_us: 0, deadline_exhausted: 0,
    });
    static GRAPH_COMPLETED: Condvar = Condvar::new();
    static THERMAL_GRAPH_PACING: atomic::AtomicBool = atomic::AtomicBool::new(false);
    pub(super) fn set_thermal_graph_pacing(active: bool) {
        THERMAL_GRAPH_PACING.store(active, Relaxed);
    }

    pub(super) fn track_graph_submission(nonempty: bool) -> bool {
        if !nonempty || KIND.with(|k| k.get()) != 1 { return false; }
        let mut state = GRAPH_ADMISSION.lock();
        state.pending += 1;
        state.submitted += 1;
        state.peak_pending = state.peak_pending.max(state.pending);
        true
    }
    pub(super) fn finish_graph_submission() {
        let mut state = GRAPH_ADMISSION.lock();
        state.pending = state.pending.saturating_sub(1);
        state.completed += 1;
        GRAPH_COMPLETED.notify_all();
    }
    pub(super) fn wait_for_graph_room() {
        use std::time::{Duration, Instant};
        // Normal operation is nonblocking. Only wait when two real graph
        // submissions still have unfinished native fence callbacks. Never
        // wait indefinitely on a suspended or lost device.
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if !*ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_GRAPH_BACKPRESSURE")
            .as_deref() == Some(std::ffi::OsStr::new("1")))
            && !THERMAL_GRAPH_PACING.load(Relaxed) { return; }
        let mut state = GRAPH_ADMISSION.lock();
        if state.pending < 2 { return; }
        let started = Instant::now();
        let deadline = started + Duration::from_millis(8);
        state.waits += 1;
        while state.pending >= 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { break; }
            GRAPH_COMPLETED.wait_for(&mut state, remaining);
        }
        state.wait_us = state.wait_us.saturating_add(started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64);
        if state.pending >= 2 { state.deadline_exhausted += 1; }
        // Fail open after the bounded wait. Never drop simulation, draw
        // commands or a presentation because a callback was delayed.
    }
    pub(super) fn graph_admission_totals() -> [u64; 7] {
        let s = GRAPH_ADMISSION.lock();
        [s.pending, s.peak_pending, s.submitted, s.completed, s.waits, s.wait_us, s.deadline_exhausted]
    }

    // Sample adjacent native presentation timestamps, not CPU submit
    // cadence. Retain only one pair, tolerate callback reordering and dropped
    // drawables (presentedTime == 0). No extra command buffers or waits.
    #[derive(Default)]
    struct PresentPair {
        group: u64,
        times: [Option<f64>; 2],
        finished: [bool; 2],
    }
    static PRESENT_SEQUENCE: atomic::AtomicU64 = atomic::AtomicU64::new(0);
    static PRESENT_PAIR: Mutex<PresentPair> = Mutex::new(PresentPair {
        group: 0, times: [None; 2], finished: [false; 2],
    });
    // completed pairs, valid intervals, invalid pairs, sum us, max us,
    // intervals over 25 ms, over 33.34 ms, abandoned incomplete pairs.
    static PRESENT_TIMING: Mutex<[u64; 8]> = Mutex::new([0; 8]);
    pub(super) fn present_timing() -> [u64; 8] { *PRESENT_TIMING.lock() }
    pub(super) fn sample_present(drawable: &ProtocolObject<dyn MTLDrawable>) {
        let seq = PRESENT_SEQUENCE.fetch_add(1, Relaxed);
        let slot = (seq % 30) as usize;
        if slot > 1 { return; }
        let group = seq / 30;
        if slot == 0 {
            let mut pair = PRESENT_PAIR.lock();
            if group != 0 && !pair.finished.iter().all(|&v| v) {
                PRESENT_TIMING.lock()[7] += 1;
            }
            *pair = PresentPair { group, ..Default::default() };
        }
        let block = block2::RcBlock::new(move |ptr: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            let raw = unsafe { ptr.as_ref() };
            let timestamp: f64 = unsafe { objc2::msg_send![raw, presentedTime] };
            let mut pair = PRESENT_PAIR.lock();
            if pair.group != group || pair.finished[slot] { return; }
            pair.finished[slot] = true;
            if timestamp.is_finite() && timestamp > 0.0 {
                pair.times[slot] = Some(timestamp);
            }
            if pair.finished.iter().all(|&v| v) {
                let mut totals = PRESENT_TIMING.lock();
                totals[0] += 1;
                if let [Some(first), Some(second)] = pair.times {
                    let delta = second - first;
                    if delta.is_finite() && delta > 0.0 && delta <= 1.0 {
                        let us = (delta * 1_000_000.0).round() as u64;
                        totals[1] += 1;
                        totals[3] = totals[3].saturating_add(us);
                        totals[4] = totals[4].max(us);
                        totals[5] += u64::from(us > 25_000);
                        totals[6] += u64::from(us > 33_340);
                        return;
                    }
                }
                totals[2] += 1;
            }
        });
        // The Objective-C API copies the block for asynchronous delivery.
        unsafe { let _: () = objc2::msg_send![drawable, addPresentedHandler: block2::RcBlock::as_ptr(&block)]; }
    }

    // Submission groups: untagged, graph scope, late copy, finalization.
    // [nonempty submits, sampled submits, sampled CBs skipped].
    static SUBMITS: [atomic::AtomicU64; 4] = [const { atomic::AtomicU64::new(0) }; 4];
    static BUFFERS: [atomic::AtomicU64; 4] = [const { atomic::AtomicU64::new(0) }; 4];
    // [user commits, internal waits, empty-submit signals, present commits, idle waits].
    static COMMITS: [atomic::AtomicU64; 5] = [const { atomic::AtomicU64::new(0) }; 5];
    static EMPTY_GRAPH_ELIDED: atomic::AtomicU64 = atomic::AtomicU64::new(0);
    pub(super) fn empty_graph_elision_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        let enabled = *ENABLED.get_or_init(||
            std::env::var_os("NVF_PLATINUM_EMPTY_GRAPH_ELISION").as_deref() != Some(std::ffi::OsStr::new("0")));
        platinum_submission_policy::transition_scope(KIND.with(Cell::get), enabled)
    }
    pub(super) fn record_empty_elision(count: usize) { EMPTY_GRAPH_ELIDED.fetch_add(count as u64, Relaxed); }
    pub(super) fn empty_elided() -> u64 { EMPTY_GRAPH_ELIDED.load(Relaxed) }
    // [render pass begins, attachment load, clear, dontcare, store, discard, resolve].
    static ATTACHMENTS: [atomic::AtomicU64; 7] = [const { atomic::AtomicU64::new(0) }; 7];
    pub(super) fn commit(kind: usize, count: u64) {
        COMMITS[kind].fetch_add(count, Relaxed);
    }
    pub(super) fn attachments_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var("NVF_IOS_METAL_ATTACHMENT_DIAGNOSTICS").ok().as_deref() != Some("0"))
    }
    pub(super) fn attachments(counts: [u64; 7]) {
        for (counter, count) in ATTACHMENTS.iter().zip(counts) {
            if count != 0 { counter.fetch_add(count, Relaxed); }
        }
    }
    pub(super) fn operations() -> ([u64; 5], [u64; 7]) {
        (core::array::from_fn(|i| COMMITS[i].load(Relaxed)),
         core::array::from_fn(|i| ATTACHMENTS[i].load(Relaxed)))
    }
    // Bound label cardinality. Indices are stable for the lifetime of the process.
    // [valid, invalid, sum us, max us, pending].
    static LABELS: Mutex<Vec<(String, [u64; 5])>> = Mutex::new(Vec::new());
    static UNTRACKED_LABELS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
    pub(super) fn buffer_counts() -> [u64; 4] {
        core::array::from_fn(|i| BUFFERS[i].load(Relaxed))
    }
    pub(super) fn labels() -> ([u64; 4], Vec<(String, [u64; 5])>, u64) {
        (buffer_counts(),
         LABELS.lock().clone(), UNTRACKED_LABELS.load(Relaxed))
    }
    static SAMPLES: Mutex<[[u64; 2]; 4]> = Mutex::new([[0; 2]; 4]);
    // Original encoder roles: graph, copy, finalization, other/unknown.
    // [valid, invalid, sum us, max us, pending]. No inferred GPU utilization.
    static ROLES: Mutex<[[[u64; 5]; 4]; 4]> = Mutex::new([[[0; 5]; 4]; 4]);

    pub(super) fn snapshot() -> ([[u64; 3]; 4], [[[u64; 5]; 4]; 4]) {
        let samples = *SAMPLES.lock();
        let mut submits = [[0; 3]; 4];
        for i in 0..4 {
            submits[i] = [SUBMITS[i].load(Relaxed), samples[i][0], samples[i][1]];
        }
        (submits, *ROLES.lock())
    }

    // A complete sampled graph submission span, not the sum of overlapping
    // command-buffer durations and not the time of the entire displayed frame.
    // [samples, valid samples, rejected samples, sum span us, max span us,
    // sum execution us, sum valid CBs, sum invalid CBs].
    static GRAPH_SPANS: Mutex<[u64; 8]> = Mutex::new([0; 8]);
    static GRAPH_SPAN_PENDING: atomic::AtomicBool = atomic::AtomicBool::new(false);
    // [empty buffers excluded, all-empty submissions, oversize submissions,
    // busy samples, partial spans, partial span us, partial execution us].
    // Partial data must never be mixed with fully observed graph durations.
    static GRAPH_COVERAGE: Mutex<[u64; 7]> = Mutex::new([0; 7]);
    pub(super) fn graph_coverage() -> [u64; 7] { *GRAPH_COVERAGE.lock() }
    #[derive(Default)]
    struct GraphSpan {
        remaining: usize,
        earliest: Option<f64>,
        latest: f64,
        execution_us: u64,
        valid: u64,
        invalid: u64,
    }
    pub(super) fn graph_spans() -> ([u64; 8], bool) {
        (*GRAPH_SPANS.lock(), GRAPH_SPAN_PENDING.load(Relaxed))
    }
    fn sample_graph_span(buffers: &[&CommandBuffer]) {
        // A transition-only or otherwise proven empty native command buffer
        // has no GPU work to timestamp. In the previous policy a single zero
        // timestamp rejected an entire graph, even when every real pass timed.
        // Keep unknown/external recording in the sample conservatively.
        let work_count = buffers.iter().filter(|b| b.platinum_has_native_work).count();
        {
            let mut coverage = GRAPH_COVERAGE.lock();
            coverage[0] += (buffers.len() - work_count) as u64;
            if work_count == 0 { coverage[1] += 1; return; }
            if work_count > 128 { coverage[2] += 1; return; }
            if GRAPH_SPAN_PENDING.swap(true, atomic::Ordering::AcqRel) {
                coverage[3] += 1;
                return;
            }
        }
        let sample = Arc::new(Mutex::new(GraphSpan {
            remaining: work_count,
            ..Default::default()
        }));
        for buffer in buffers.iter().filter(|b| b.platinum_has_native_work) {
            let sample = Arc::clone(&sample);
            let block = block2::RcBlock::new(move |ptr: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let raw = unsafe { ptr.as_ref() };
                let start: f64 = unsafe { objc2::msg_send![raw, GPUStartTime] };
                let end: f64 = unsafe { objc2::msg_send![raw, GPUEndTime] };
                let delta = end - start;
                let mut s = sample.lock();
                if raw.status() == MTLCommandBufferStatus::Completed
                    && start.is_finite() && end.is_finite()
                    && start > 0.0 && delta > 0.0 && delta <= 10.0
                {
                    s.earliest = Some(s.earliest.map_or(start, |v| v.min(start)));
                    s.latest = s.latest.max(end);
                    s.execution_us = s.execution_us.saturating_add((delta * 1_000_000.0).round() as u64);
                    s.valid += 1;
                } else {
                    s.invalid += 1;
                }
                s.remaining -= 1;
                if s.remaining == 0 {
                    let mut totals = GRAPH_SPANS.lock();
                    totals[0] += 1;
                    totals[6] += s.valid;
                    totals[7] += s.invalid;
                    if let Some(first) = s.earliest {
                        let span = s.latest - first;
                        if s.invalid == 0 && span.is_finite() && span > 0.0 && span <= 10.0 {
                            let us = (span * 1_000_000.0).round() as u64;
                            totals[1] += 1;
                            totals[3] = totals[3].saturating_add(us);
                            totals[4] = totals[4].max(us);
                            totals[5] = totals[5].saturating_add(s.execution_us);
                        } else {
                            totals[2] += 1;
                            if s.invalid != 0 && span.is_finite() && span > 0.0 && span <= 10.0 {
                                let mut coverage = GRAPH_COVERAGE.lock();
                                coverage[4] += 1;
                                coverage[5] = coverage[5].saturating_add((span * 1_000_000.0).round() as u64);
                                coverage[6] = coverage[6].saturating_add(s.execution_us);
                            }
                        }
                    } else { totals[2] += 1; }
                    GRAPH_SPAN_PENDING.store(false, atomic::Ordering::Release);
                }
            });
            unsafe { buffer.raw.addCompletedHandler(block2::RcBlock::as_ptr(&block)) };
        }
    }

    pub(super) fn sample(buffers: &[&CommandBuffer]) {
        if buffers.is_empty() { return; }
        let group = KIND.with(|k| usize::from(k.get()));
        // Include untagged submissions; the old explicit hook was never hit.
        BUFFERS[group].fetch_add(buffers.len() as u64, Relaxed);
        let sequence = SUBMITS[group].fetch_add(1, Relaxed);
        if group == 1 && sequence % 30 == 0 {
            sample_graph_span(buffers);
        }
        if sequence % 60 != 0 { return; }
        let mut roles = ROLES.lock();
        let pending: u64 = roles.iter().flatten().map(|r| r[4]).sum();
        let count = buffers.len().min(16).min(64u64.saturating_sub(pending) as usize);
        {
            let mut samples = SAMPLES.lock();
            samples[group][0] = samples[group][0].saturating_add(1);
            samples[group][1] = samples[group][1].saturating_add((buffers.len() - count) as u64);
        }
        // Evenly sample large submissions, including their last CB. No label
        // string conversion or mutex on unsampled submits.
        for i in 0..count {
            // Rotate the evenly spaced selection so constant-size graph submits
            // do not permanently hide the same encoder positions.
            let index = if count == buffers.len() { i } else {
                (i * buffers.len() / count + (sequence / 60) as usize % buffers.len()) % buffers.len()
            };
            let buffer = buffers[index];
            let label = buffer.raw.label().map(|s| s.to_string());
            let role = match label.as_deref() {
                Some("platinum render graph") => 0,
                Some("mojave late present copy") => 1,
                Some("platinum frame finalization") => 2,
                _ => 3,
            };
            roles[group][role][4] += 1;
            let label_slot = if group == 1 {
                let name = label.as_deref().unwrap_or("(unlabeled)");
                let mut rows = LABELS.lock();
                let slot = if let Some(idx) = rows.iter().position(|row| row.0 == name) {
                    Some(idx)
                } else if rows.len() < 64 {
                    rows.push((name.to_string(), [0; 5]));
                    Some(rows.len() - 1)
                } else {
                    UNTRACKED_LABELS.fetch_add(1, Relaxed);
                    None
                };
                if let Some(idx) = slot { rows[idx].1[4] += 1; }
                slot
            } else { None };
            let block = block2::RcBlock::new(move |ptr: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let raw = unsafe { ptr.as_ref() };
                let start: f64 = unsafe { objc2::msg_send![raw, GPUStartTime] };
                let end: f64 = unsafe { objc2::msg_send![raw, GPUEndTime] };
                let delta = end - start;
                let mut roles = ROLES.lock();
                let row = &mut roles[group][role];
                row[4] = row[4].saturating_sub(1);
                if raw.status() == MTLCommandBufferStatus::Completed && start.is_finite()
                    && end.is_finite() && start > 0.0 && delta > 0.0 && delta <= 10.0 {
                    let us = (delta * 1_000_000.0).round() as u64;
                    row[0] = row[0].saturating_add(1);
                    row[2] = row[2].saturating_add(us);
                    row[3] = row[3].max(us);
                } else {
                    row[1] = row[1].saturating_add(1);
                }
                if let Some(idx) = label_slot {
                    let mut labels = LABELS.lock();
                    let row = &mut labels[idx].1;
                    row[4] = row[4].saturating_sub(1);
                    if raw.status() == MTLCommandBufferStatus::Completed && start.is_finite()
                        && end.is_finite() && start > 0.0 && delta > 0.0 && delta <= 10.0 {
                        let us = (delta * 1_000_000.0).round() as u64;
                        row[0] = row[0].saturating_add(1);
                        row[2] = row[2].saturating_add(us);
                        row[3] = row[3].max(us);
                    } else {
                        row[1] = row[1].saturating_add(1);
                    }
                }
            });
            // Uncommitted buffers cannot complete while this lock is held.
            unsafe { buffer.raw.addCompletedHandler(block2::RcBlock::as_ptr(&block)) };
        }
    }
}

// Presentation requests are logical presents, not native command-buffer commits.
#[cfg(target_os = "ios")]
static PLATINUM_PRESENT_REQUESTS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_FUSED_PRESENTS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_IDLE_FINALIZATIONS_POLLED: atomic::AtomicU64 = atomic::AtomicU64::new(0);

#[cfg(target_os = "ios")]
pub fn platinum_idle_finalization_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_IDLE_FINALIZATION")
        .as_deref() != Some(std::ffi::OsStr::new("0")))
}

#[cfg(target_os = "ios")]
pub fn platinum_fused_present_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_FUSED_PRESENT")
        .as_deref() != Some(std::ffi::OsStr::new("0")))
}

/// Only the renderer's ignored-result, empty finalization may poll instead of
/// creating a new fence. Never alter normal Queue::submit([]) semantics.
#[cfg(target_os = "ios")]
pub fn platinum_with_idle_finalization<T>(f: impl FnOnce() -> T) -> T {
    let request = if platinum_idle_finalization_enabled() {
        platinum_submission_policy::Request::IdleFinalization
    } else { platinum_submission_policy::Request::None };
    platinum_submission_policy::with_request(request, f)
}

#[cfg(target_os = "ios")]
pub fn platinum_take_idle_finalization() -> bool {
    platinum_submission_policy::take_request(platinum_submission_policy::Request::IdleFinalization)
}

/// Called only around the late-output submit of a freshly acquired drawable,
/// followed immediately by the ordinary wgpu present of that same surface.
#[cfg(target_os = "ios")]
pub fn platinum_with_late_present<T>(f: impl FnOnce() -> T) -> T {
    let request = if platinum_fused_present_enabled() {
        platinum_submission_policy::Request::LatePresent
    } else { platinum_submission_policy::Request::None };
    platinum_submission_policy::with_request(request, f)
}

#[cfg(target_os = "ios")]
pub fn platinum_record_idle_finalization_poll() {
    PLATINUM_IDLE_FINALIZATIONS_POLLED.fetch_add(1, atomic::Ordering::Relaxed);
}

#[cfg(target_os = "ios")]
pub fn platinum_frame_submission_totals() -> [u64; 3] {
    use atomic::Ordering::Relaxed;
    [PLATINUM_PRESENT_REQUESTS.load(Relaxed), PLATINUM_FUSED_PRESENTS.load(Relaxed),
        PLATINUM_IDLE_FINALIZATIONS_POLLED.load(Relaxed)]
}

/// Tag a synchronous queue submission; the native fallback also samples untagged work.
#[cfg(target_os = "ios")]
pub fn platinum_profile_submit<T>(kind: u8, f: impl FnOnce() -> T) -> T {
    platinum_gpu::tagged(kind, f)
}

/// Submission counters by scope and native timing counters by original encoder role.
#[cfg(target_os = "ios")]
pub fn platinum_gpu_totals() -> ([[u64; 3]; 4], [[[u64; 5]; 4]; 4]) {
    platinum_gpu::snapshot()
}

/// Native displayed-frame interval samples (adjacent drawable pairs).
#[cfg(target_os = "ios")]
pub fn platinum_present_timing() -> [u64; 8] {
    platinum_gpu::present_timing()
}

/// Soft backpressure for the iOS late-drawable renderer. Does not issue
/// commands or wait for a whole device, and is called outside queue locks.
#[cfg(target_os = "ios")]
pub fn platinum_wait_for_graph_room() {
    platinum_gpu::wait_for_graph_room();
}

/// Session-only pressure signal. The existing late-drawable wait remains
/// bounded and fail-open; it does not change frame caps or render resolution.
#[cfg(target_os = "ios")]
pub fn platinum_set_thermal_graph_pacing(active: bool) {
    platinum_gpu::set_thermal_graph_pacing(active);
}

#[cfg(target_os = "ios")]
pub fn platinum_graph_admission_totals() -> [u64; 7] {
    platinum_gpu::graph_admission_totals()
}

/// Bounded native graph-submission timing; excludes presentation and other
/// submits. Reject incomplete timestamp sets rather than reporting a partial
/// GPU span as the full submission.
#[cfg(target_os = "ios")]
pub fn platinum_graph_spans() -> ([u64; 8], bool) {
    platinum_gpu::graph_spans()
}
#[cfg(target_os = "ios")]
pub fn platinum_graph_coverage() -> [u64; 7] { platinum_gpu::graph_coverage() }

/// Cumulative actual commit calls and render attachment actions, not memory traffic.
#[cfg(target_os = "ios")]
pub fn platinum_empty_graph_elided() -> u64 { platinum_gpu::empty_elided() }

#[cfg(target_os = "ios")]
static SKIPPED_TRANSITIONS: [atomic::AtomicU64; 2] = [const { atomic::AtomicU64::new(0) }; 2];
#[cfg(target_os = "ios")]
pub fn platinum_note_skipped_transition(present: bool) {
    SKIPPED_TRANSITIONS[present as usize].fetch_add(1, atomic::Ordering::Relaxed);
}
#[cfg(target_os = "ios")]
pub fn platinum_skipped_transitions() -> [u64; 2] {
    core::array::from_fn(|i| SKIPPED_TRANSITIONS[i].load(atomic::Ordering::Relaxed))
}

#[cfg(target_os = "ios")]
pub fn platinum_metal_operations() -> ([u64; 5], [u64; 7]) {
    platinum_gpu::operations()
}

/// Actual user command buffer counts without cloning or locking graph labels.
#[cfg(target_os = "ios")]
pub fn platinum_gpu_buffer_counts() -> [u64; 4] {
    platinum_gpu::buffer_counts()
}

/// Actual user command buffer counts by submit scope and bounded sampled graph labels.
#[cfg(target_os = "ios")]
pub fn platinum_gpu_labels() -> ([u64; 4], Vec<(String, [u64; 5])>, u64) {
    platinum_gpu::labels()
}

// Wake the existing wgpu cleanup worker from the existing Metal command
// buffer completion handler. Each native fence and graph admission signal is
// still published separately; only the extra cleanup-worker wake is batched.
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_POLLER: Mutex<Option<std::thread::Thread>> = Mutex::new(None);
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_POLLER_ACTIVE: atomic::AtomicBool = atomic::AtomicBool::new(false);
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_WAKE_COUNT: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_BATCHES: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_BATCHED_SUBMITS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_BATCHED_CALLBACKS: atomic::AtomicU64 = atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_COMPLETION_BATCH_NOTIFICATIONS: atomic::AtomicU64 = atomic::AtomicU64::new(0);

#[cfg(target_os = "ios")]
std::thread_local! {
    static PLATINUM_RENDER_COMPLETION_BATCH: core::cell::RefCell<Option<Arc<platinum_completion_batch::CompletionBatch>>> =
        const { core::cell::RefCell::new(None) };
}

/// Register or remove the engine-owned cleanup worker. The existing bounded
/// watchdog still handles non-submit work, failed submits and shutdown.
#[cfg(target_os = "ios")]
pub fn platinum_set_completion_poller(worker: Option<std::thread::Thread>) {
    let mut slot = PLATINUM_COMPLETION_POLLER.lock();
    let active = worker.is_some();
    *slot = worker;
    PLATINUM_COMPLETION_POLLER_ACTIVE.store(active, atomic::Ordering::Release);
}
#[cfg(target_os = "ios")]
pub fn platinum_completion_wake_count() -> u64 {
    PLATINUM_COMPLETION_WAKE_COUNT.load(atomic::Ordering::Relaxed)
}
#[cfg(target_os = "ios")]
pub fn platinum_completion_batching_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("NVF_PLATINUM_COMPLETION_BATCHING").as_deref()
            == Some(std::ffi::OsStr::new("1"))
    })
}
#[cfg(target_os = "ios")]
pub fn platinum_completion_batch_totals() -> [u64; 4] {
    use atomic::Ordering::Relaxed;
    [
        PLATINUM_COMPLETION_BATCHES.load(Relaxed),
        PLATINUM_COMPLETION_BATCHED_SUBMITS.load(Relaxed),
        PLATINUM_COMPLETION_BATCHED_CALLBACKS.load(Relaxed),
        PLATINUM_COMPLETION_BATCH_NOTIFICATIONS.load(Relaxed),
    ]
}
#[cfg(target_os = "ios")]
fn platinum_wake_completion_poller() {
    if let Some(worker) = PLATINUM_COMPLETION_POLLER.lock().as_ref() {
        PLATINUM_COMPLETION_WAKE_COUNT.fetch_add(1, atomic::Ordering::Relaxed);
        worker.unpark();
    }
}
#[cfg(target_os = "ios")]
fn platinum_release_completion_batch(batch: &platinum_completion_batch::CompletionBatch) {
    if batch.release() {
        PLATINUM_COMPLETION_BATCH_NOTIFICATIONS.fetch_add(1, atomic::Ordering::Relaxed);
        platinum_wake_completion_poller();
    }
}

/// Scope one render-world update, including preparation and presentation.
/// The last callback or scope closure requests cleanup once. The watchdog
/// continues polling independently, so a stalled or failed frame cannot
/// starve buffer mappings, resource destruction or work-done callbacks.
/// Submissions outside this thread/scope retain their original wake behavior.
#[cfg(target_os = "ios")]
pub fn platinum_with_completion_batch<T>(f: impl FnOnce() -> T) -> T {
    if !platinum_completion_batching_enabled()
        || !PLATINUM_COMPLETION_POLLER_ACTIVE.load(atomic::Ordering::Acquire)
        || PLATINUM_RENDER_COMPLETION_BATCH.with(|slot| slot.borrow().is_some())
    {
        return f();
    }

    struct Seal;
    impl Drop for Seal {
        fn drop(&mut self) {
            let batch = PLATINUM_RENDER_COMPLETION_BATCH.with(|slot| slot.borrow_mut().take());
            if let Some(batch) = batch {
                platinum_release_completion_batch(&batch);
            }
        }
    }
    PLATINUM_RENDER_COMPLETION_BATCH.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(platinum_completion_batch::CompletionBatch::new()));
    });
    PLATINUM_COMPLETION_BATCHES.fetch_add(1, atomic::Ordering::Relaxed);
    let _seal = Seal;
    f()
}

#[cfg(target_os = "ios")]
fn platinum_register_completion_batch() -> Option<Arc<platinum_completion_batch::CompletionBatch>> {
    // Explicit finalization (including screenshots/readbacks) stays immediate.
    if platinum_gpu::immediate_cleanup() {
        return None;
    }
    PLATINUM_RENDER_COMPLETION_BATCH.with(|slot| {
        let batch = slot.borrow().as_ref().cloned()?;
        batch.register();
        PLATINUM_COMPLETION_BATCHED_SUBMITS.fetch_add(1, atomic::Ordering::Relaxed);
        Some(batch)
    })
}

#[cfg(target_os = "ios")]
fn platinum_notify_completion(batch: Option<&platinum_completion_batch::CompletionBatch>) {
    if let Some(batch) = batch {
        PLATINUM_COMPLETION_BATCHED_CALLBACKS.fetch_add(1, atomic::Ordering::Relaxed);
        platinum_release_completion_batch(batch);
    } else {
        platinum_wake_completion_poller();
    }
}

impl crate::Queue for Queue {
    type A = Api;

    unsafe fn submit(
        &self,
        command_buffers: &[&CommandBuffer],
        _surface_textures: &[&SurfaceTexture],
        (signal_fence, signal_value): (&Fence, crate::FenceValue),
    ) -> Result<(), crate::DeviceError> {
        autoreleasepool(|_| {
            // Metal resource transitions are no-ops. wgpu can nonetheless
            // produce a native command buffer for them. Remove only buffers
            // proven to contain no native encoders, queries, debug groups or
            // externally exposed recording. Keep the original order and a
            // final native buffer even if the entire submit is empty, so the
            // ordinary completion/fence contract remains intact. No elision
            // on queues with external/relay synchronization staged.
            #[cfg(target_os = "ios")]
            let retained;
            #[cfg(target_os = "ios")]
            let command_buffers = if command_buffers.len() > 1
                && self.platinum_can_elide_present_transition()
                && command_buffers.iter().any(|cb| !cb.platinum_has_native_work)
            {
                let mut kept: Vec<&CommandBuffer> = command_buffers.iter().copied()
                    .filter(|cb| cb.platinum_has_native_work).collect();
                if kept.is_empty() { kept.push(*command_buffers.last().unwrap()); }
                platinum_gpu::record_empty_elision(command_buffers.len() - kept.len());
                // Elided buffers remain owned by wgpu; their existing Drop
                // path releases their outstanding native allocation count.
                retained = kept;
                retained.as_slice()
            } else { command_buffers };
            // The final late-output command really references one acquired
            // surface; the ordinary wgpu present still consumes it afterwards.
            // No transaction mode, external synchronization or unretained queue.
            #[cfg(target_os = "ios")]
            let mut fused_present = if platinum_submission_policy::take_request(
                platinum_submission_policy::Request::LatePresent)
                && _surface_textures.len() == 1
            {
                let texture = _surface_textures[0];
                platinum_submission_policy::late_present_admitted(
                    _surface_textures.len(),
                    command_buffers.last().is_some_and(|cb| cb.platinum_has_native_work),
                    texture.present_with_transaction,
                    texture.platinum_present_scheduled.load(atomic::Ordering::Acquire),
                    self.platinum_can_elide_present_transition(),
                ).then_some(texture)
            } else { None };

            // Drain caller-staged waits onto a dedicated command buffer
            // committed before the user CBs.
            //
            // When strict event sync is enabled, this CB also signals
            // the relay event to release every user CB encoded since
            // the previous submit (see `Queue::enable_strict_event_sync`).
            // The `commit_lock` is held across `fetch_add` + `commit` so
            // concurrent submits land their relay signals in monotonic
            // *commit* order on the CPU side; otherwise a later-claimed
            // signal could commit first and the subsequent backward
            // signal would temporarily regress the relay's signaledValue.
            //
            // GPU-side ordering across independent wait CBs remains
            // best-effort: Metal may run them in parallel, so a wait CB
            // with foreign waits can fire its signal after a later
            // submit's wait-free signal. CBs already released stay
            // released (`MTLSharedEvent` waits are `>=`), and future
            // submits' signals catch the value back up, so the regression
            // is harmless - but users wanting strict GPU-side ordering
            // across concurrent submits must serialize submits themselves.
            //
            // Without strict mode, we only emit a wait CB when there are
            // pending waits - keeps the common-case submit overhead-free.
            {
                let relay = self.shared.relay.get();
                let mut waits = self.shared.pending_waits.lock();
                if relay.is_some() || !waits.is_empty() {
                    #[cfg(target_os = "ios")]
                    { fused_present = None; }
                    let _commit_guard = relay.map(|r| r.commit_lock.lock());
                    // We do not bother adjusting `command_buffer_created_not_submitted`
                    // because we immediately commit this buffer.
                    let wait_cb = self
                        .shared
                        .raw
                        .commandBufferWithUnretainedReferences()
                        .ok_or(crate::DeviceError::Lost)?;
                    wait_cb.setLabel(Some(ns_string!("(wgpu internal) Wait")));
                    for (event, value) in waits.drain(..) {
                        wait_cb.encodeWaitForEvent_value(event.as_ref(), value);
                    }
                    if let Some(relay) = relay {
                        let release = relay
                            .next_release_value
                            .fetch_add(1, atomic::Ordering::AcqRel);
                        wait_cb.encodeSignalEvent_value(relay.event.as_ref(), release);
                    }
                    wait_cb.commit();
                    #[cfg(target_os = "ios")]
                    platinum_gpu::commit(1, 1);
                }
            }

            #[cfg(target_os = "ios")]
            platinum_gpu::sample(command_buffers);

            let extra_command_buffer = {
                let fence_sync = Arc::clone(&signal_fence.sync);
                let raw = match command_buffers.last() {
                    Some(&cmd_buf) => cmd_buf.raw.clone(),
                    None => {
                        // We do not bother adjusting `command_buffer_created_not_submitted`
                        // because we immediately commit this buffer.
                        self.shared
                            .raw
                            .commandBufferWithUnretainedReferences()
                            .ok_or(crate::DeviceError::Lost)?
                    }
                };
                // Register completion accounting only after native acquisition
                // succeeds. Preserve the existing per-submit graph fence tracking.
                #[cfg(target_os = "ios")]
                let tracked_graph = platinum_gpu::track_graph_submission(!command_buffers.is_empty());
                #[cfg(target_os = "ios")]
                let completion_batch = platinum_register_completion_batch();
                let block = block2::RcBlock::new(move |_cmd_buf| {
                    *fence_sync.0.lock() = signal_value;
                    fence_sync.1.notify_all();
                    #[cfg(target_os = "ios")]
                    if tracked_graph { platinum_gpu::finish_graph_submission(); }
                    #[cfg(target_os = "ios")]
                    platinum_notify_completion(completion_batch.as_deref());
                });

                raw.setLabel(Some(ns_string!("(wgpu internal) Signal")));
                unsafe { raw.addCompletedHandler(block2::RcBlock::as_ptr(&block)) };

                signal_fence.maintain();
                signal_fence
                    .pending_command_buffers
                    .write()
                    .push((signal_value, raw.clone()));

                if let Some(shared_event) = &signal_fence.shared_event {
                    raw.encodeSignalEvent_value(shared_event.as_ref(), signal_value);
                }

                // Drain caller-staged signals after our own signal so each
                // additional event value publishes once the submit completes.
                {
                    let mut signals = self.shared.pending_signals.lock();
                    #[cfg(target_os = "ios")]
                    if !signals.is_empty() { fused_present = None; }
                    for (event, value) in signals.drain(..) {
                        raw.encodeSignalEvent_value(event.as_ref(), value);
                    }
                }

                // only return an extra one if it's extra
                match command_buffers.last() {
                    Some(_) => None,
                    None => Some(raw),
                }
            };

            #[cfg(target_os = "ios")]
            if let Some(texture) = fused_present {
                platinum_startup_trace(19, format_args!("scheduling fused drawable presentation"));
                // All encoding is complete. Attach the drawable to the final
                // real command buffer (which also carries the existing fence).
                let raw = &command_buffers.last().expect("admitted native work").raw;
                if available!(ios = 10.3) {
                    platinum_gpu::sample_present(&texture.drawable);
                }
                raw.presentDrawable(&texture.drawable);
                texture.platinum_present_scheduled.store(true, atomic::Ordering::Release);
            }

            for cmd_buffer in command_buffers {
                #[cfg(target_os = "ios")]
                platinum_startup_trace(17, format_args!("committing first native work command buffer"));
                cmd_buffer.raw.commit();
                #[cfg(target_os = "ios")]
                platinum_startup_trace(18, format_args!("native work command buffer commit returned"));
                // One command buffer per `end_encoding` call moves from the
                // "created but not yet submitted" bucket into the submitted
                // set, so update the counter.
                let previous = self
                    .shared
                    .command_buffer_created_not_submitted
                    .fetch_sub(1, atomic::Ordering::AcqRel);
                debug_assert!(previous > 0);
            }

            #[cfg(target_os = "ios")]
            if !command_buffers.is_empty() { platinum_gpu::commit(0, command_buffers.len() as u64); }
            if let Some(raw) = extra_command_buffer {
                raw.commit();
                #[cfg(target_os = "ios")]
                platinum_gpu::commit(2, 1);
            }
            Ok(())
        })
    }
    unsafe fn present(
        &self,
        _surface: &Surface,
        texture: SurfaceTexture,
    ) -> Result<(), crate::SurfaceError> {
        autoreleasepool(|_| {
            #[cfg(target_os = "ios")]
            {
                PLATINUM_PRESENT_REQUESTS.fetch_add(1, atomic::Ordering::Relaxed);
                if texture.platinum_present_scheduled.load(atomic::Ordering::Acquire) {
                    // This exact acquisition was scheduled on its final work
                    // buffer. Do not schedule twice or sample a second time.
                    PLATINUM_FUSED_PRESENTS.fetch_add(1, atomic::Ordering::Relaxed);
                    platinum_startup_trace(20, format_args!("drawable already scheduled on final work buffer"));
                    return;
                }
            }
            #[cfg(target_os = "ios")]
            platinum_startup_trace(21, format_args!("scheduling ordinary drawable presentation"));
            // We do not bother adjusting `command_buffer_created_not_submitted`
            // because we immediately commit this buffer.
            let command_buffer = self.shared.raw.commandBuffer().unwrap();
            command_buffer.setLabel(Some(ns_string!("(wgpu internal) Present")));
            #[cfg(target_os = "ios")]
            if available!(ios = 10.3) {
                platinum_gpu::sample_present(&texture.drawable);
            }

            // https://developer.apple.com/documentation/quartzcore/cametallayer/1478157-presentswithtransaction?language=objc
            if !texture.present_with_transaction {
                command_buffer.presentDrawable(&texture.drawable);
            }

            command_buffer.commit();
            #[cfg(target_os = "ios")]
            platinum_gpu::commit(3, 1);

            if texture.present_with_transaction {
                command_buffer.waitUntilScheduled();
                texture.drawable.present();
            }
        });
        #[cfg(target_os = "ios")]
        platinum_startup_trace(22, format_args!("drawable presentation submission returned"));
        Ok(())
    }

    unsafe fn get_timestamp_period(&self) -> f32 {
        self.timestamp_period
    }

    unsafe fn wait_for_idle(&self) -> Result<(), crate::DeviceError> {
        autoreleasepool(|_| {
            let command_buffer = self.shared.raw.commandBuffer().unwrap();
            command_buffer.setLabel(Some(ns_string!("(wgpu internal) wait_for_idle")));
            command_buffer.commit();
            #[cfg(target_os = "ios")]
            platinum_gpu::commit(4, 1);
            command_buffer.waitUntilCompleted();
        });
        Ok(())
    }
}

#[derive(Debug)]
pub struct Buffer {
    raw: Retained<ProtocolObject<dyn MTLBuffer>>,
    size: wgt::BufferAddress,
}

unsafe impl Send for Buffer {}
unsafe impl Sync for Buffer {}

impl crate::DynBuffer for Buffer {}

impl Buffer {
    fn as_raw(&self) -> NonNull<ProtocolObject<dyn MTLBuffer>> {
        unsafe { NonNull::new_unchecked(Retained::as_ptr(&self.raw) as *mut _) }
    }
}

impl crate::BufferBinding<'_, Buffer> {
    fn resolve_size(&self) -> wgt::BufferAddress {
        match self.size {
            Some(size) => size.get(),
            None => self.buffer.size - self.offset,
        }
    }
}

#[derive(Debug)]
pub struct Texture {
    raw: Retained<ProtocolObject<dyn MTLTexture>>,
    format: wgt::TextureFormat,
    raw_type: MTLTextureType,
    array_layers: u32,
    mip_levels: u32,
    copy_size: crate::CopyExtent,

    // The `drop_guard` field must be the last field of this struct so it is dropped last.
    // Do not add new fields after it.
    _drop_guard: Option<crate::DropGuard>,
}

impl Texture {
    pub fn raw_handle(&self) -> &ProtocolObject<dyn MTLTexture> {
        &self.raw
    }
}

impl crate::DynTexture for Texture {}

unsafe impl Send for Texture {}
unsafe impl Sync for Texture {}

#[derive(Debug)]
pub struct TextureView {
    raw: Retained<ProtocolObject<dyn MTLTexture>>,
    aspects: crate::FormatAspects,
}

impl crate::DynTextureView for TextureView {}

unsafe impl Send for TextureView {}
unsafe impl Sync for TextureView {}

impl TextureView {
    fn as_raw(&self) -> NonNull<ProtocolObject<dyn MTLTexture>> {
        unsafe { NonNull::new_unchecked(Retained::as_ptr(&self.raw) as *mut _) }
    }
}

#[derive(Debug)]
pub struct Sampler {
    raw: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

impl crate::DynSampler for Sampler {}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(Sampler: Send, Sync);

impl Sampler {
    fn as_raw(&self) -> NonNull<ProtocolObject<dyn MTLSamplerState>> {
        unsafe { NonNull::new_unchecked(Retained::as_ptr(&self.raw) as *mut _) }
    }
}

#[derive(Debug)]
pub struct BindGroupLayout {
    /// Sorted list of BGL entries.
    entries: Arc<[wgt::BindGroupLayoutEntry]>,
    // One immutable resource-ID table for all scalar sampled fragment handles.
    // Stored on the layout so bind-group creation and pipeline specialization
    // cannot disagree about the chosen binding ABI.
    platinum_fragment_argument_count: u32,
}

impl crate::DynBindGroupLayout for BindGroupLayout {}

#[derive(Clone, Debug, Default)]
struct ResourceData<T> {
    buffers: T,
    textures: T,
    samplers: T,
}

#[derive(Clone, Debug, Default)]
struct MultiStageData<T> {
    vs: T,
    fs: T,
    cs: T,
    ts: T,
    ms: T,
}

const NAGA_STAGES: MultiStageData<naga::ShaderStage> = MultiStageData {
    vs: naga::ShaderStage::Vertex,
    fs: naga::ShaderStage::Fragment,
    cs: naga::ShaderStage::Compute,
    ts: naga::ShaderStage::Task,
    ms: naga::ShaderStage::Mesh,
};

impl<T> ops::Index<naga::ShaderStage> for MultiStageData<T> {
    type Output = T;
    fn index(&self, stage: naga::ShaderStage) -> &T {
        match stage {
            naga::ShaderStage::Vertex => &self.vs,
            naga::ShaderStage::Fragment => &self.fs,
            naga::ShaderStage::Compute => &self.cs,
            naga::ShaderStage::Task => &self.ts,
            naga::ShaderStage::Mesh => &self.ms,
            naga::ShaderStage::RayGeneration
            | naga::ShaderStage::AnyHit
            | naga::ShaderStage::ClosestHit
            | naga::ShaderStage::Miss => unimplemented!(),
        }
    }
}

impl<T> MultiStageData<T> {
    fn map_ref<Y>(&self, fun: impl Fn(&T) -> Y) -> MultiStageData<Y> {
        MultiStageData {
            vs: fun(&self.vs),
            fs: fun(&self.fs),
            cs: fun(&self.cs),
            ts: fun(&self.ts),
            ms: fun(&self.ms),
        }
    }
    fn map<Y>(self, fun: impl Fn(T) -> Y) -> MultiStageData<Y> {
        MultiStageData {
            vs: fun(self.vs),
            fs: fun(self.fs),
            cs: fun(self.cs),
            ts: fun(self.ts),
            ms: fun(self.ms),
        }
    }
    fn iter<'a>(&'a self) -> impl Iterator<Item = &'a T> {
        iter::once(&self.vs)
            .chain(iter::once(&self.fs))
            .chain(iter::once(&self.cs))
            .chain(iter::once(&self.ts))
            .chain(iter::once(&self.ms))
    }
    fn iter_mut<'a>(&'a mut self) -> impl Iterator<Item = &'a mut T> {
        iter::once(&mut self.vs)
            .chain(iter::once(&mut self.fs))
            .chain(iter::once(&mut self.cs))
            .chain(iter::once(&mut self.ts))
            .chain(iter::once(&mut self.ms))
    }
}

type MultiStageResourceCounters = MultiStageData<ResourceData<ResourceIndex>>;
type MultiStageResources = MultiStageData<naga::back::msl::EntryPointResources>;

#[derive(Debug)]
struct BindGroupLayoutInfo {
    base_resource_indices: MultiStageResourceCounters,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct ImmediateDataInfo {
    count: u32,
    buffer_index: ResourceIndex,
}

#[derive(Debug)]
pub struct PipelineLayout {
    bind_group_infos: [Option<BindGroupLayoutInfo>; crate::MAX_BIND_GROUPS],
    immediates_infos: MultiStageData<Option<ImmediateDataInfo>>,
    total_immediates: u32,
    per_stage_map: MultiStageResources,
    binding_array_length_map: FastHashMap<naga::ResourceBinding, u32>,
}

impl crate::DynPipelineLayout for PipelineLayout {}

#[derive(Debug)]
enum BufferLikeResource {
    Buffer {
        ptr: NonNull<ProtocolObject<dyn MTLBuffer>>,
        offset: wgt::BufferAddress,
        dynamic_index: Option<u32>,

        /// The buffer's size, if it is a [`Storage`] binding. Otherwise `None`.
        ///
        /// Buffers with the [`wgt::BufferBindingType::Storage`] binding type can
        /// hold WGSL runtime-sized arrays. When one does, we must pass its size to
        /// shader entry points to implement bounds checks and WGSL's `arrayLength`
        /// function. See `device::CompiledShader::sized_bindings` for details.
        ///
        /// [`Storage`]: wgt::BufferBindingType::Storage
        binding_size: Option<wgt::BufferSize>,

        binding_location: u32,
    },

    /// Bindless storage `binding_array`: one argument [`MTLBuffer`] (pointer table) plus element
    /// byte sizes `(array index, size)` for `_buffer_sizes` / runtime-sized arrays.
    ///
    /// [`MTLBuffer`]: objc2_metal::MTLBuffer
    StorageBindingArray {
        ptr: NonNull<ProtocolObject<dyn MTLBuffer>>,
        array_element_sizes: Vec<(u32, wgt::BufferSize)>,
        binding_location: u32,
    },
    AccelerationStructure(NonNull<ProtocolObject<dyn MTLAccelerationStructure>>),
}

#[derive(Debug)]
struct UseResourceInfo {
    uses: MTLResourceUsage,
    stages: MTLRenderStages,
    visible_in_compute: bool,
}

impl Default for UseResourceInfo {
    fn default() -> Self {
        Self {
            uses: MTLResourceUsage::empty(),
            stages: MTLRenderStages::empty(),
            visible_in_compute: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct BindGroup {
    counters: MultiStageResourceCounters,
    buffers: Vec<BufferLikeResource>,
    samplers: Vec<NonNull<ProtocolObject<dyn MTLSamplerState>>>,
    textures: Vec<NonNull<ProtocolObject<dyn MTLTexture>>>,

    argument_buffers: Vec<Retained<ProtocolObject<dyn MTLBuffer>>>,
    resources_to_use: HashMap<NonNull<ProtocolObject<dyn MTLResource>>, UseResourceInfo>,
    #[cfg(target_os = "ios")]
    render_use_batches: Vec<ResourceUseBatch>,
    #[cfg(target_os = "ios")]
    compute_use_batches: Vec<ResourceUseBatch>,
    #[cfg(target_os = "ios")]
    declaration_id: u64,
    #[cfg(target_os = "ios")]
    render_declarations_read_only: bool,
}

// Group only identical declarations, never widen usage or shader stages.
// These pointers have the same lifetime contract as resources_to_use.
#[cfg(target_os = "ios")]
#[derive(Debug)]
struct ResourceUseBatch {
    uses: MTLResourceUsage,
    stages: MTLRenderStages,
    resources: Vec<NonNull<ProtocolObject<dyn MTLResource>>>,
}

#[cfg(target_os = "ios")]
fn append_resource_use_batch(
    batches: &mut Vec<ResourceUseBatch>,
    resource: NonNull<ProtocolObject<dyn MTLResource>>,
    uses: MTLResourceUsage,
    stages: MTLRenderStages,
) {
    if let Some(batch) = batches.iter_mut().find(|b| b.uses == uses && b.stages == stages) {
        batch.resources.push(resource);
    } else {
        batches.push(ResourceUseBatch { uses, stages, resources: vec![resource] });
    }
}

#[cfg(target_os = "ios")]
impl BindGroup {
    fn prepare_resource_use_batches(&mut self) {
        static NEXT_ID: atomic::AtomicU64 = atomic::AtomicU64::new(1);
        if platinum_resource_declaration_reuse_enabled() {
            self.declaration_id = NEXT_ID.fetch_add(1, atomic::Ordering::Relaxed);
        }
        for (&resource, info) in &self.resources_to_use {
            append_resource_use_batch(&mut self.render_use_batches, resource, info.uses, info.stages);
            if info.visible_in_compute {
                append_resource_use_batch(&mut self.compute_use_batches, resource, info.uses, MTLRenderStages::empty());
            }
        }
        self.render_declarations_read_only = !self.render_use_batches.is_empty()
            && self.render_use_batches.iter().all(ResourceUseBatch::read_only);
    }
}

#[cfg(target_os = "ios")]
impl ResourceUseBatch {
    fn read_only(&self) -> bool {
        !self.uses.is_empty() && (MTLResourceUsage::Read | MTLResourceUsage::Sample).contains(self.uses)
    }
}

#[cfg(target_os = "ios")]
pub fn platinum_resource_declaration_reuse_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| platinum_resource_batching_enabled()
        && std::env::var_os("NVF_PLATINUM_REUSE_METAL_DECLARATIONS").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}

#[cfg(target_os = "ios")]
static DECLARATION_REUSE_COUNTS: [atomic::AtomicU64; 3] =
    [const { atomic::AtomicU64::new(0) }; 3];

#[cfg(target_os = "ios")]
fn platinum_publish_declaration_reuse_counts(counts: [u64; 3]) {
    for (total, count) in DECLARATION_REUSE_COUNTS.iter().zip(counts) {
        if count != 0 { total.fetch_add(count, atomic::Ordering::Relaxed); }
    }
}

#[cfg(target_os = "ios")]
pub fn platinum_declaration_reuse_counts() -> [u64; 3] {
    core::array::from_fn(|i| DECLARATION_REUSE_COUNTS[i].load(atomic::Ordering::Relaxed))
}

// Separate benchmark gate: the original native binding path remains
// available without changing ICB, fragment argument buffers or scheduling.
#[cfg(target_os = "ios")]
pub fn platinum_resource_batching_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_BATCH_METAL_BINDINGS").as_deref()
        == Some(std::ffi::OsStr::new("1")))
}

// Work census, not GPU timing: declaration count and actual native calls.
#[cfg(target_os = "ios")]
static RESOURCE_USE_COUNTS: [atomic::AtomicU64; 4] =
    [const { atomic::AtomicU64::new(0) }; 4];

#[cfg(target_os = "ios")]
fn platinum_publish_resource_use_counts(counts: [u64; 4]) {
    for (total, count) in RESOURCE_USE_COUNTS.iter().zip(counts) {
        if count != 0 { total.fetch_add(count, atomic::Ordering::Relaxed); }
    }
}

#[cfg(target_os = "ios")]
pub fn platinum_resource_use_counts() -> [u64; 4] {
    core::array::from_fn(|i| RESOURCE_USE_COUNTS[i].load(atomic::Ordering::Relaxed))
}

impl crate::DynBindGroup for BindGroup {}

unsafe impl Send for BindGroup {}
unsafe impl Sync for BindGroup {}

#[derive(Debug)]
pub enum ShaderModuleSource {
    Naga(crate::NagaShader),
    Passthrough(PassthroughShader),
}

#[derive(Debug)]
pub struct PassthroughShader {
    pub library: Retained<ProtocolObject<dyn MTLLibrary>>,
    pub num_workgroups: HashMap<String, (u32, u32, u32)>,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(PassthroughShader: Send, Sync);

#[derive(Debug)]
pub struct ShaderModule {
    source: ShaderModuleSource,
    runtime_checks: wgt::ShaderRuntimeChecks,
}

impl crate::DynShaderModule for ShaderModule {}

#[derive(Debug)]
struct PipelineStageInfo {
    #[allow(dead_code)]
    library: Option<Retained<ProtocolObject<dyn MTLLibrary>>>,
    immediates: Option<ImmediateDataInfo>,

    /// The buffer argument table index at which we pass runtime-sized arrays' buffer sizes.
    ///
    /// See `device::CompiledShader::sized_bindings` for more details.
    sizes_slot: Option<naga::back::msl::Slot>,

    /// Bindings of all WGSL `storage` globals that contain runtime-sized arrays.
    ///
    /// See `device::CompiledShader::sized_bindings` for more details.
    sized_bindings: Vec<(naga::ResourceBinding, u32)>,

    /// Info on all bound vertex buffers.
    vertex_buffer_mappings: Vec<naga::back::msl::VertexBufferMapping>,

    /// The workgroup size for compute, task or mesh stages
    raw_wg_size: MTLSize,

    /// The workgroup memory sizes for compute task or mesh stages
    work_group_memory_sizes: Vec<u32>,
}

// TODO(madsmtm): Derive this when a release with
// https://github.com/madsmtm/objc2/issues/804 is available (likely 0.4).
impl Default for PipelineStageInfo {
    fn default() -> Self {
        Self {
            library: Default::default(),
            immediates: Default::default(),
            sizes_slot: Default::default(),
            sized_bindings: Default::default(),
            vertex_buffer_mappings: Default::default(),
            raw_wg_size: MTLSize {
                width: 0,
                height: 0,
                depth: 0,
            },
            work_group_memory_sizes: Default::default(),
        }
    }
}

impl PipelineStageInfo {
    fn clear(&mut self) {
        self.immediates = None;
        self.sizes_slot = None;
        self.sized_bindings.clear();
        self.vertex_buffer_mappings.clear();
        self.library = None;
        self.work_group_memory_sizes.clear();
        self.raw_wg_size = MTLSize {
            width: 0,
            height: 0,
            depth: 0,
        };
    }

    fn assign_from(&mut self, other: &Self) {
        self.immediates = other.immediates;
        self.sizes_slot = other.sizes_slot;
        self.sized_bindings.clear();
        self.sized_bindings.extend_from_slice(&other.sized_bindings);
        self.vertex_buffer_mappings.clear();
        self.vertex_buffer_mappings
            .extend_from_slice(&other.vertex_buffer_mappings);
        self.library = Some(other.library.as_ref().unwrap().clone());
        self.raw_wg_size = other.raw_wg_size;
        self.work_group_memory_sizes.clear();
        self.work_group_memory_sizes
            .extend_from_slice(&other.work_group_memory_sizes);
    }
}

#[derive(Debug)]
pub struct RenderPipeline {
    raw: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    #[cfg(target_os = "ios")]
    platinum_icb_pipeline: Option<PlatinumIcbPipeline>,
    vs_info: Option<PipelineStageInfo>,
    fs_info: Option<PipelineStageInfo>,
    ts_info: Option<PipelineStageInfo>,
    ms_info: Option<PipelineStageInfo>,
    raw_primitive_type: MTLPrimitiveType,
    raw_triangle_fill_mode: MTLTriangleFillMode,
    raw_front_winding: MTLWinding,
    raw_cull_mode: MTLCullMode,
    raw_depth_clip_mode: Option<MTLDepthClipMode>,
    depth_stencil: Option<(
        Retained<ProtocolObject<dyn MTLDepthStencilState>>,
        wgt::DepthBiasState,
    )>,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(RenderPipeline: Send, Sync);

impl crate::DynRenderPipeline for RenderPipeline {}

#[derive(Debug)]
pub struct ComputePipeline {
    raw: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    cs_info: PipelineStageInfo,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(ComputePipeline: Send, Sync);

impl crate::DynComputePipeline for ComputePipeline {}

#[derive(Debug)]
pub struct RayTracingPipeline {}

impl crate::DynRayTracingPipeline for RayTracingPipeline {}

#[derive(Debug, Clone)]
pub struct QuerySet {
    raw_buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    //Metal has a custom buffer for counters.
    counter_sample_buffer: Option<Retained<ProtocolObject<dyn MTLCounterSampleBuffer>>>,
    ty: wgt::QueryType,
}

impl crate::DynQuerySet for QuerySet {}

unsafe impl Send for QuerySet {}
unsafe impl Sync for QuerySet {}

#[derive(Debug)]
pub struct Fence {
    sync: Arc<(Mutex<crate::FenceValue>, Condvar)>,
    /// The pending fence values have to be ascending.
    pending_command_buffers: RwLock<Vec<PendingCommandBuffer>>,
    shared_event: Option<Retained<ProtocolObject<dyn MTLSharedEvent>>>,
}

type PendingCommandBuffer = (
    crate::FenceValue,
    Retained<ProtocolObject<dyn MTLCommandBuffer>>,
);

impl crate::DynFence for Fence {}

unsafe impl Send for Fence {}
unsafe impl Sync for Fence {}

impl Fence {
    fn get_latest(&self) -> crate::FenceValue {
        let mut max_value = *self.sync.0.lock();
        let pending_command_buffers = self.pending_command_buffers.read();
        for &(value, ref cmd_buf) in pending_command_buffers.iter() {
            // The completion callback already proves these earlier fence
            // values. Avoid Objective-C status queries for that prefix.
            if value <= max_value { continue; }
            match cmd_buf.status() {
                MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error => {
                    max_value = value;
                }
                _ => {}
            }
        }
        max_value
    }

    fn maintain(&self) {
        let latest = self.get_latest();
        self.pending_command_buffers
            .write()
            .retain(|&(value, _)| value > latest);
    }

    pub fn raw_shared_event(&self) -> Option<&ProtocolObject<dyn MTLSharedEvent>> {
        self.shared_event.as_deref()
    }
}

struct IndexState {
    buffer_ptr: NonNull<ProtocolObject<dyn MTLBuffer>>,
    offset: wgt::BufferAddress,
    stride: wgt::BufferAddress,
    raw_type: MTLIndexType,
}

#[derive(Default)]
struct Temp {
    binding_sizes: Vec<u32>,
    #[cfg(target_os = "ios")]
    resource_use_counts: [u64; 4],
    #[cfg(target_os = "ios")]
    declaration_cache: platinum_declaration_cache::DeclarationCache,
    #[cfg(target_os = "ios")]
    declaration_scratch: Vec<NonNull<ProtocolObject<dyn MTLResource>>>,
    #[cfg(target_os = "ios")]
    declaration_reuse_counts: [u64; 3],
}

// Any state in this struct that may be dirty after an abandoned encoding must
// be reset in `discard_encoding` for possible encoder reuse.
struct CommandState {
    blit: Option<Retained<ProtocolObject<dyn MTLBlitCommandEncoder>>>,
    acceleration_structure_builder:
        Option<Retained<ProtocolObject<dyn MTLAccelerationStructureCommandEncoder>>>,
    render: Option<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>>,
    compute: Option<Retained<ProtocolObject<dyn MTLComputeCommandEncoder>>>,
    raw_primitive_type: MTLPrimitiveType,
    #[cfg(target_os = "ios")]
    platinum_raster: command::PlatinumRasterState,
    #[cfg(target_os = "ios")]
    platinum_icb_pipeline: Option<PlatinumIcbPipeline>,
    index: Option<IndexState>,
    stage_infos: MultiStageData<PipelineStageInfo>,

    /// Sizes of currently bound [`wgt::BufferBindingType::Storage`] buffers.
    ///
    /// Specifically:
    ///
    /// - The keys are [`ResourceBinding`] values (that is, the WGSL `@group`
    ///   and `@binding` attributes) for `var<storage>` global variables in the
    ///   current module that contain runtime-sized arrays.
    ///
    /// - The values are the actual sizes of the buffers currently bound to
    ///   provide those globals' contents, which are needed to implement bounds
    ///   checks and the WGSL `arrayLength` function.
    ///
    /// For each stage `S` in `stage_infos`, we consult this to find the sizes
    /// of the buffers listed in `stage_infos.S.sized_bindings`, which we must
    /// pass to the entry point.
    ///
    /// See `device::CompiledShader::sized_bindings` for more details.
    ///
    /// [`ResourceBinding`]: naga::ResourceBinding
    storage_buffer_length_map: FastHashMap<(naga::ResourceBinding, u32), wgt::BufferSize>,

    vertex_buffer_size_map: FastHashMap<u32, wgt::BufferSize>,

    immediates: Vec<u32>,

    /// Timer query that should be executed when the next pass starts.
    pending_timer_queries: Vec<(QuerySet, u32)>,
}

// Native command census: pass classes x (passes, direct calls, direct
// instances, indirect calls, mesh task calls). Encoder-local counters avoid
// an atomic operation on every draw. Discarded encoders are excluded.
#[cfg(target_os = "ios")]
static PLATINUM_DRAW_COUNTS: [[atomic::AtomicU64; 5]; 8] =
    [const { [const { atomic::AtomicU64::new(0) }; 5] }; 8];

#[cfg(target_os = "ios")]
fn platinum_draw_role(label: Option<&str>) -> usize {
    let Some(label) = label else { return 0; };
    if label.contains("shadow") { 1 }
    else if label.contains("prepass") || label.contains("pre_pass") { 2 }
    else if label.contains("main_opaque_pass_3d") { 3 }
    else if label.contains("transmiss") { 4 }
    else if label.contains("main_transparent_pass_3d") { 5 }
    else if label.starts_with("ui_") || label.contains("main_opaque_pass_2d") || label.contains("main_transparent_pass_2d") { 6 }
    else { 7 }
}

#[cfg(target_os = "ios")]
fn platinum_publish_draw_counts(counts: [[u64; 5]; 8]) {
    for (totals, row) in PLATINUM_DRAW_COUNTS.iter().zip(counts) {
        for (total, value) in totals.iter().zip(row) {
            if value != 0 { total.fetch_add(value, atomic::Ordering::Relaxed); }
        }
    }
}

#[cfg(target_os = "ios")]
pub fn platinum_native_draw_counts() -> [[u64; 5]; 8] {
    core::array::from_fn(|r| core::array::from_fn(|c| {
        PLATINUM_DRAW_COUNTS[r][c].load(atomic::Ordering::Relaxed)
    }))
}

// Any state in this struct that may be dirty after an abandoned encoding must
// be reset in `discard_encoding` for possible encoder reuse.
pub struct CommandEncoder {
    shared: Arc<AdapterShared>,
    queue_shared: Arc<QueueShared>,
    raw_cmd_buf: Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>>,
    #[cfg(target_os = "ios")]
    platinum_has_native_work: atomic::AtomicBool,
    // Per-encoder attachment telemetry. Publish once on finish or discard
    // rather than contending on shared atomics at every render pass.
    #[cfg(target_os = "ios")]
    platinum_attachment_actions: [u64; 7],
    #[cfg(target_os = "ios")]
    platinum_draw_counts: [[u64; 5]; 8],
    #[cfg(target_os = "ios")]
    platinum_draw_role: usize,
    #[cfg(target_os = "ios")]
    platinum_icb_phase: Option<PlatinumIcbPhase>,
    state: CommandState,
    temp: Temp,
    counters: Arc<wgt::HalCounters>,
}

impl fmt::Debug for CommandEncoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandEncoder")
            .field("raw_cmd_buf", &self.raw_cmd_buf)
            .finish()
    }
}

unsafe impl Send for CommandEncoder {}
unsafe impl Sync for CommandEncoder {}

#[derive(Debug)]
pub struct CommandBuffer {
    raw: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    queue_shared: Arc<QueueShared>,
    #[cfg(target_os = "ios")]
    platinum_has_native_work: bool,
}

impl crate::DynCommandBuffer for CommandBuffer {}

unsafe impl Send for CommandBuffer {}
unsafe impl Sync for CommandBuffer {}

#[derive(Debug)]
pub struct PipelineCache;

impl crate::DynPipelineCache for PipelineCache {}

#[derive(Debug)]
pub struct AccelerationStructure {
    raw: Retained<ProtocolObject<dyn MTLAccelerationStructure>>,
}

impl AccelerationStructure {
    fn as_raw(&self) -> NonNull<ProtocolObject<dyn MTLAccelerationStructure>> {
        unsafe { NonNull::new_unchecked(Retained::as_ptr(&self.raw) as *mut _) }
    }
}

impl crate::DynAccelerationStructure for AccelerationStructure {}
unsafe impl Send for AccelerationStructure {}
unsafe impl Sync for AccelerationStructure {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsType {
    Macos,
    Ios,
    Tvos,
    VisionOs,
}
