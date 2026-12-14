//! Generation of hierarchical Z buffers for occlusion culling.
//!
//! Currently, this module only supports generation of hierarchical Z buffers
//! for occlusion culling.

use core::array;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::{mip_generation::DownsampleShaders, PlatinumLateSpatial};

use bevy_asset::Handle;
use bevy_camera::MainPassResolutionOverride;
use bevy_derive::{Deref, DerefMut};
use bevy_diagnostic::FrameCount;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    prelude::Without,
    query::{Or, With},
    resource::Resource,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_log::debug;
use bevy_math::{uvec2, URect, UVec2, Vec4Swizzles as _};
use bevy_render::{
    batching::gpu_preprocessing::GpuPreprocessingSupport,
    diagnostic::RecordDiagnostics,
    occlusion_culling::{
        OcclusionCulling, OcclusionCullingSubview, OcclusionCullingSubviewEntities,
    },
    render_resource::{
        binding_types::{sampler, texture_2d, texture_2d_multisampled, texture_storage_2d},
        BindGroup, BindGroupEntries, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutId, SamplerId, TextureId, TextureViewId,
        BindGroupLayoutEntries, CachedComputePipelineId, ComputePassDescriptor, ComputePipeline,
        ComputePipelineDescriptor, Extent3d, IntoBinding, PipelineCache, Sampler,
        SamplerBindingType, SamplerDescriptor, ShaderStages, SpecializedComputePipeline,
        SpecializedComputePipelines, StorageTextureAccess, TextureAspect, TextureDescriptor,
        Texture, TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
        TextureViewDescriptor, TextureViewDimension,
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    texture::TextureCache,
    view::{ExtractedView, NoIndirectDrawing, RetainedViewEntity, ViewDepthStencilTexture},
};
#[cfg(target_os = "ios")]
use bevy_render::render_resource::CachedPipelineState;
use bevy_shader::Shader;
use bevy_utils::default;
use bitflags::bitflags;
use bytemuck::{Pod, Zeroable};

/// The maximum number of mip levels that we can produce.
///
/// 2^12 is 4096, so that's the maximum size of the depth buffer that we
/// support.
pub const DEPTH_PYRAMID_MIP_COUNT: usize = 12;

// Shadow producer's explicit hold contract, including the exact layer view.
// Do not infer that a shadow map is unchanged from camera movement.
#[derive(Component, Clone, Copy)]
pub struct PlatinumHeldShadowDepth {
    pub held: bool,
    pub source: TextureViewId,
}

fn platinum_persistent_hiz_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_PERSISTENT_HIZ").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}

pub fn platinum_early_depth_reuse_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| platinum_persistent_hiz_enabled()
        && std::env::var_os("NVF_PLATINUM_REUSE_EARLY_DEPTH_PYRAMID").as_deref()
            == Some(std::ffi::OsStr::new("1")))
}

/// None selects the original pipeline. An admitted view can start without
/// history on a cut or use the previous frame only as an occlusion prediction.
pub fn platinum_occlusion_history_reset(view: Option<&PlatinumLateSpatial>) -> Option<bool> {
    if platinum_early_depth_reuse_enabled() {
        view.and_then(PlatinumLateSpatial::occlusion_history_reset)
    } else {
        None
    }
}

#[cfg(target_os = "ios")]
pub fn platinum_depth_reuse_totals() -> (bool, u64, u64) {
    (platinum_early_depth_reuse_enabled(), DEPTH_CUTS.load(Relaxed), LATE_PYRAMIDS_REUSED.load(Relaxed))
}

// Distinguish an absent admission marker from an admitted graph whose
// compute pipeline is not ready. Counts are recorded commands, not GPU completions.
static EARLY_HISTORY_OUTCOMES: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static LATE_HISTORY_OUTCOMES: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
fn note_history_outcome(counters: &[AtomicU64], index: usize) {
    if cfg!(target_os = "ios") { counters[index].fetch_add(1, Relaxed); }
}
#[cfg(target_os = "ios")]
pub fn platinum_depth_history_outcomes() -> ([u64; 6], [u64; 8]) {
    (core::array::from_fn(|i| EARLY_HISTORY_OUTCOMES[i].load(Relaxed)),
     core::array::from_fn(|i| LATE_HISTORY_OUTCOMES[i].load(Relaxed)))
}

// Four fixed variants: standard first/second, multisample first/second.
// Export readiness independently of history admission. Permanent errors are
// captured once per variant rather than formatted/logged in every render pass.
#[cfg(target_os = "ios")]
static DEPTH_PIPELINE_STATE: [core::sync::atomic::AtomicU8; 4] =
    [const { core::sync::atomic::AtomicU8::new(0) }; 4];
#[cfg(target_os = "ios")]
static DEPTH_PIPELINE_ERROR: [std::sync::OnceLock<String>; 4] =
    [const { std::sync::OnceLock::new() }; 4];

#[cfg(target_os = "ios")]
fn observe_depth_pipeline(cache: &PipelineCache, id: Option<CachedComputePipelineId>, slot: usize) {
    use bevy_shader::ShaderCacheError;
    let state = match id.map(|id| cache.get_compute_pipeline_state(id)) {
        None => 1,
        Some(CachedPipelineState::Queued) => 2,
        Some(CachedPipelineState::Creating(_)) => 3,
        Some(CachedPipelineState::Ok(_)) => 4,
        Some(CachedPipelineState::Err(ShaderCacheError::ShaderNotLoaded(_) |
            ShaderCacheError::ShaderImportNotYetAvailable)) => 5,
        Some(CachedPipelineState::Err(error)) => {
            DEPTH_PIPELINE_ERROR[slot].get_or_init(|| {
                error.to_string().chars().take(600).map(|c| if c.is_control() { ' ' } else { c }).collect()
            });
            6
        }
    };
    DEPTH_PIPELINE_STATE[slot].store(state, Relaxed);
}

#[cfg(target_os = "ios")]
pub fn platinum_depth_pipeline_status() -> ([u8; 4], [Option<&'static str>; 4]) {
    (core::array::from_fn(|i| DEPTH_PIPELINE_STATE[i].load(Relaxed)),
     core::array::from_fn(|i| DEPTH_PIPELINE_ERROR[i].get().map(String::as_str)))
}

static DEPTH_CUTS: AtomicU64 = AtomicU64::new(0);
static LATE_PYRAMIDS_REUSED: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_HIZ_ALLOCATIONS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_HIZ_REUSES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_HIZ_HELD_SKIPS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_hiz_totals() -> (bool, u64, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_persistent_hiz_enabled(), PLATINUM_HIZ_ALLOCATIONS.load(Relaxed),
        PLATINUM_HIZ_REUSES.load(Relaxed), PLATINUM_HIZ_HELD_SKIPS.load(Relaxed))
}

/// The size of the immediates that `downsample_depth.wesl` takes.
pub const DOWNSAMPLE_DEPTH_IMMEDIATE_SIZE: u32 = size_of::<DownsampleDepthConstants>() as u32;

/// Matches `Constants` in `downsample_depth.wesl`.
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct DownsampleDepthConstants {
    source_origin: UVec2,
    source_size: UVec2,
    max_mip_level: u32,
    _padding: u32,
}

/// Produces a hierarchical Z-buffer (depth pyramid) for occlusion culling.
///
/// This runs the single-pass downsampling (SPD) shader with the *min* filter in
/// order to generate a series of mipmaps for the Z buffer. The resulting
/// hierarchical Z-buffer can be used for occlusion culling.
///
/// The *early* downsample depth pass is the first hierarchical Z-buffer stage,
/// which runs after the early prepass and before the late prepass. It prepares
/// the Z-buffer for the bounding box tests that the late mesh preprocessing
/// stage will perform.
///
/// This system won't do anything if occlusion culling isn't on.
pub fn early_downsample_depth(
    view: ViewQuery<(
        &ViewDepthPyramid,
        &ViewDownsampleDepthBindGroup,
        &ViewDepthStencilTexture,
        Option<&OcclusionCullingSubviewEntities>,
        Option<&PlatinumLateSpatial>,
    )>,
    shadow_view_query: Query<
        (&ViewDepthPyramid, &ViewDownsampleDepthBindGroup, &OcclusionCullingSubview,
         Option<&PlatinumHeldShadowDepth>),
        With<OcclusionCullingSubview>,
    >,
    downsample_depth_pipelines: Option<Res<DownsampleDepthPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    frame: Res<FrameCount>,
    mut ctx: RenderContext,
) {
    let Some(downsample_depth_pipelines) = downsample_depth_pipelines.as_deref() else {
        note_history_outcome(&EARLY_HISTORY_OUTCOMES, 5);
        return;
    };

    let (
        view_depth_pyramid,
        view_downsample_depth_bind_group,
        view_depth_texture,
        maybe_view_light_entities,
        depth_path,
    ) = view.into_inner();
    let history_reset = platinum_occlusion_history_reset(depth_path);
    let skip_camera_pyramid = history_reset == Some(true);
    if skip_camera_pyramid { note_history_outcome(&EARLY_HISTORY_OUTCOMES, 2); }
    if skip_camera_pyramid && maybe_view_light_entities.is_none_or(|views| views.0.is_empty()) {
        return;
    }

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(
        ctx.command_encoder(),
        "mip_generation::early_downsample_depth",
    );

    // Downsample depth for the main Z-buffer.
    if !skip_camera_pyramid {
        let recorded = downsample_depth(
            "early_downsample_depth",
            &mut ctx,
            downsample_depth_pipelines,
            &pipeline_cache,
            view_depth_pyramid,
            view_downsample_depth_bind_group,
            view_depth_texture.texture().sample_count(),
        );
        let index = if history_reset.is_none() { if recorded { 0 } else { 1 } }
            else if recorded { 3 } else { 4 };
        note_history_outcome(&EARLY_HISTORY_OUTCOMES, index);
        if recorded && history_reset.is_some() {
            view_depth_pyramid.record_camera_reduction(frame.0);
        }
    }

    // Downsample depth for shadow maps that have occlusion culling enabled.
    if let Some(view_light_entities) = maybe_view_light_entities {
        for &view_light_entity in &view_light_entities.0 {
            let Ok((pyramid, bind_group, subview, held)) =
                shadow_view_query.get(view_light_entity)
            else {
                continue;
            };
            // Only skip a held shadow layer if this exact persistent pyramid
            // already contains its completed depth, from the same source view.
            if pyramid.can_reuse_held_shadow(held, subview.depth_texture_view.id()) {
                #[cfg(target_os = "ios")]
                PLATINUM_HIZ_HELD_SKIPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                continue;
            }
            pyramid.invalidate_shadow_history();
            let recorded = downsample_depth(
                "early_downsample_depth",
                &mut ctx,
                downsample_depth_pipelines,
                &pipeline_cache,
                pyramid,
                bind_group,
                1,
            );
            // An early reduction is not the completed shadow history.
            let _ = recorded;
        }
    }
    time_span.end(ctx.command_encoder());
}

/// Produces a hierarchical Z-buffer (depth pyramid) for occlusion culling.
///
/// This runs the single-pass downsampling (SPD) shader with the *min* filter in
/// order to generate a series of mipmaps for the Z buffer. The resulting
/// hierarchical Z-buffer can be used for occlusion culling.
///
/// The *late* downsample depth pass runs at the end of the main phase. It
/// prepares the Z-buffer for the occlusion culling that the early mesh
/// preprocessing phase of the *next* frame will perform.
///
/// This system won't do anything if occlusion culling isn't on.
pub fn late_downsample_depth(
    view: ViewQuery<(
        &ViewDepthPyramid,
        &ViewDownsampleDepthBindGroup,
        &ViewDepthStencilTexture,
        Option<&OcclusionCullingSubviewEntities>,
        Option<&PlatinumLateSpatial>,
    )>,
    shadow_view_query: Query<
        (&ViewDepthPyramid, &ViewDownsampleDepthBindGroup, &OcclusionCullingSubview,
         Option<&PlatinumHeldShadowDepth>),
        With<OcclusionCullingSubview>,
    >,
    downsample_depth_pipelines: Option<Res<DownsampleDepthPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    frame: Res<FrameCount>,
    mut ctx: RenderContext,
) {
    let Some(downsample_depth_pipelines) = downsample_depth_pipelines.as_deref() else {
        note_history_outcome(&LATE_HISTORY_OUTCOMES, 7);
        return;
    };

    let (
        view_depth_pyramid,
        view_downsample_depth_bind_group,
        view_depth_texture,
        maybe_view_light_entities,
        depth_path,
    ) = view.into_inner();

    let history_reset = platinum_occlusion_history_reset(depth_path);
    // The early reduction is already complete for this frame. It can seed
    // the next early prediction because every historical rejection is
    // checked against fresh current-frame occluders in the late phase.
    if history_reset == Some(false) && view_depth_pyramid.has_camera_reduction(frame.0) {
        LATE_PYRAMIDS_REUSED.fetch_add(1, Relaxed);
        note_history_outcome(&LATE_HISTORY_OUTCOMES, 4);
    } else {
        let recorded = downsample_depth(
            "late_downsample_depth",
            &mut ctx,
            downsample_depth_pipelines,
            &pipeline_cache,
            view_depth_pyramid,
            view_downsample_depth_bind_group,
            view_depth_texture.texture().sample_count(),
        );
        let index = match history_reset {
            None => if recorded { 0 } else { 1 },
            Some(true) => if recorded { 2 } else { 3 },
            Some(false) => if recorded { 5 } else { 6 },
        };
        note_history_outcome(&LATE_HISTORY_OUTCOMES, index);
        if recorded && history_reset.is_some() {
            view_depth_pyramid.record_camera_reduction(frame.0);
            if history_reset == Some(true) {
                DEPTH_CUTS.fetch_add(1, Relaxed);
            }
        }
    }

    // Downsample depth for shadow maps that have occlusion culling enabled.
    if let Some(view_light_entities) = maybe_view_light_entities {
        for &view_light_entity in &view_light_entities.0 {
            let Ok((pyramid, bind_group, subview, held)) =
                shadow_view_query.get(view_light_entity)
            else {
                continue;
            };
            // Only skip a held shadow layer if this exact persistent pyramid
            // already contains its completed depth, from the same source view.
            if pyramid.can_reuse_held_shadow(held, subview.depth_texture_view.id()) {
                #[cfg(target_os = "ios")]
                PLATINUM_HIZ_HELD_SKIPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                continue;
            }
            pyramid.invalidate_shadow_history();
            let recorded = downsample_depth(
                "late_downsample_depth",
                &mut ctx,
                downsample_depth_pipelines,
                &pipeline_cache,
                pyramid,
                bind_group,
                1,
            );
            if recorded { pyramid.publish_shadow_history(subview.depth_texture_view.id()); }
        }
    }
}

/// Produces a depth pyramid from the current depth buffer for a single view.
/// The resulting depth pyramid can be used for occlusion testing.
fn downsample_depth(
    label: &str,
    ctx: &mut RenderContext,
    downsample_depth_pipelines: &DownsampleDepthPipelines,
    pipeline_cache: &PipelineCache,
    view_depth_pyramid: &ViewDepthPyramid,
    view_downsample_depth_bind_group: &ViewDownsampleDepthBindGroup,
    sample_count: u32,
) -> bool {
    // Despite the name "single-pass downsampling", we actually need two
    // passes because of the lack of `coherent` buffers in WGPU/WGSL.
    // Between each pass, there's an implicit synchronization barrier.

    // Fetch the appropriate pipeline ID, depending on whether the depth
    // buffer is multisampled or not.
    let (first_id, second_id) = if sample_count > 1 {
        (downsample_depth_pipelines.first_multisample.pipeline_id,
         downsample_depth_pipelines.second_multisample.pipeline_id)
    } else {
        (downsample_depth_pipelines.first.pipeline_id,
         downsample_depth_pipelines.second.pipeline_id)
    };
    #[cfg(target_os = "ios")]
    {
        let slot = if sample_count > 1 { 2 } else { 0 };
        observe_depth_pipeline(pipeline_cache, first_id, slot);
        observe_depth_pipeline(pipeline_cache, second_id, slot + 1);
    }
    let (Some(first_downsample_depth_pipeline_id), Some(second_downsample_depth_pipeline_id)) =
        (first_id, second_id)
    else {
        return false;
    };

    // Fetch the pipelines for the two passes.
    let (Some(first_downsample_depth_pipeline), Some(second_downsample_depth_pipeline)) = (
        pipeline_cache.get_compute_pipeline(first_downsample_depth_pipeline_id),
        pipeline_cache.get_compute_pipeline(second_downsample_depth_pipeline_id),
    ) else {
        return false;
    };

    // Run the depth downsampling.
    view_depth_pyramid.downsample_depth_with_ctx(
        label,
        ctx,
        view_downsample_depth_bind_group,
        first_downsample_depth_pipeline,
        second_downsample_depth_pipeline,
    );
    true
}

/// A single depth downsample pipeline.
#[derive(Resource)]
pub struct DownsampleDepthPipeline {
    /// The bind group layout for this pipeline.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// A handle that identifies the compiled shader.
    pub pipeline_id: Option<CachedComputePipelineId>,
    /// The shader asset handle.
    shader: Handle<Shader>,
}

impl DownsampleDepthPipeline {
    /// Creates a new [`DownsampleDepthPipeline`] from a bind group layout and the downsample
    /// shader.
    ///
    /// This doesn't actually specialize the pipeline; that must be done
    /// afterward.
    fn new(
        bind_group_layout: BindGroupLayoutDescriptor,
        shader: Handle<Shader>,
    ) -> DownsampleDepthPipeline {
        DownsampleDepthPipeline {
            bind_group_layout,
            pipeline_id: None,
            shader,
        }
    }
}

/// Stores all depth buffer downsampling pipelines.
#[derive(Resource)]
pub struct DownsampleDepthPipelines {
    /// The first pass of the pipeline, when the depth buffer is *not*
    /// multisampled.
    pub first: DownsampleDepthPipeline,
    /// The second pass of the pipeline, when the depth buffer is *not*
    /// multisampled.
    pub second: DownsampleDepthPipeline,
    /// The first pass of the pipeline, when the depth buffer is multisampled.
    pub first_multisample: DownsampleDepthPipeline,
    /// The second pass of the pipeline, when the depth buffer is multisampled.
    pub second_multisample: DownsampleDepthPipeline,
    /// The sampler that the depth downsampling shader uses to sample the depth
    /// buffer.
    pub sampler: Sampler,
}

/// Creates the [`DownsampleDepthPipelines`] if downsampling is supported on the
/// current platform.
pub fn create_downsample_depth_pipelines(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mut specialized_compute_pipelines: ResMut<SpecializedComputePipelines<DownsampleDepthPipeline>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    downsample_depth_shader: Res<DownsampleShaders>,
    mut has_run: Local<bool>,
) {
    // Only run once.
    // We can't use a `resource_exists` or similar run condition here because
    // this function might fail to create downsample depth pipelines if the
    // current platform doesn't support compute shaders.
    if *has_run {
        return;
    }
    *has_run = true;

    if !gpu_preprocessing_support.is_culling_supported() {
        debug!("Downsample depth is not supported on this platform.");
        return;
    }

    // Create the bind group layouts. The bind group layouts are identical
    // between the first and second passes, so the only thing we need to
    // treat specially is the type of the first mip level (non-multisampled
    // or multisampled).
    let standard_bind_group_layout = create_downsample_depth_bind_group_layout(false);
    let multisampled_bind_group_layout = create_downsample_depth_bind_group_layout(true);

    // Create the depth pyramid sampler. This is shared among all shaders.
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        label: Some("depth pyramid sampler"),
        ..SamplerDescriptor::default()
    });

    // Initialize the pipelines.
    let mut downsample_depth_pipelines = DownsampleDepthPipelines {
        first: DownsampleDepthPipeline::new(
            standard_bind_group_layout.clone(),
            downsample_depth_shader.depth.clone(),
        ),
        second: DownsampleDepthPipeline::new(
            standard_bind_group_layout.clone(),
            downsample_depth_shader.depth.clone(),
        ),
        first_multisample: DownsampleDepthPipeline::new(
            multisampled_bind_group_layout.clone(),
            downsample_depth_shader.depth.clone(),
        ),
        second_multisample: DownsampleDepthPipeline::new(
            multisampled_bind_group_layout.clone(),
            downsample_depth_shader.depth.clone(),
        ),
        sampler,
    };

    // Specialize each pipeline with the appropriate
    // `DownsampleDepthPipelineKey`.
    downsample_depth_pipelines.first.pipeline_id = Some(specialized_compute_pipelines.specialize(
        &pipeline_cache,
        &downsample_depth_pipelines.first,
        DownsampleDepthPipelineKey::empty(),
    ));
    downsample_depth_pipelines.second.pipeline_id = Some(specialized_compute_pipelines.specialize(
        &pipeline_cache,
        &downsample_depth_pipelines.second,
        DownsampleDepthPipelineKey::SECOND_PHASE,
    ));
    downsample_depth_pipelines.first_multisample.pipeline_id =
        Some(specialized_compute_pipelines.specialize(
            &pipeline_cache,
            &downsample_depth_pipelines.first_multisample,
            DownsampleDepthPipelineKey::MULTISAMPLE,
        ));
    downsample_depth_pipelines.second_multisample.pipeline_id =
        Some(specialized_compute_pipelines.specialize(
            &pipeline_cache,
            &downsample_depth_pipelines.second_multisample,
            DownsampleDepthPipelineKey::SECOND_PHASE | DownsampleDepthPipelineKey::MULTISAMPLE,
        ));

    commands.insert_resource(downsample_depth_pipelines);
}

/// Creates a single bind group layout for the downsample depth pass.
fn create_downsample_depth_bind_group_layout(is_multisampled: bool) -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        if is_multisampled {
            "downsample multisample depth bind group layout"
        } else {
            "downsample depth bind group layout"
        },
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                // We only care about the multisample status of the depth buffer
                // for the first mip level. After the first mip level is
                // sampled, we drop to a single sample.
                if is_multisampled {
                    texture_2d_multisampled(TextureSampleType::Depth)
                } else {
                    texture_2d(TextureSampleType::Depth)
                },
                // All the mip levels follow:
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::ReadWrite),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                sampler(SamplerBindingType::NonFiltering),
            ),
        ),
    )
}

bitflags! {
    /// Uniquely identifies a configuration of the downsample depth shader.
    ///
    /// Note that meshlets maintain their downsample depth shaders on their own
    /// and don't use this infrastructure; thus there's no flag for meshlets in
    /// here, even though the shader has defines for it.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub struct DownsampleDepthPipelineKey: u8 {
        /// True if the depth buffer is multisampled.
        const MULTISAMPLE = 1;
        /// True if this shader is the second phase of the downsample depth
        /// process; false if this shader is the first phase.
        const SECOND_PHASE = 2;
    }
}

impl SpecializedComputePipeline for DownsampleDepthPipeline {
    type Key = DownsampleDepthPipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let mut shader_defs = vec![];
        // Build 420 never recorded a successful depth reduction. Use the
        // original reduction as the control; the packed variant must earn
        // its default through device readiness and timing evidence.
        if cfg!(target_os = "ios")
            && std::env::var_os("NVF_PLATINUM_PACKED_DEPTH_REDUCTION").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        {
            shader_defs.push("PLATINUM_DEPTH_REDUCTION".into());
        }
        // Independent A/B switch: compare actual GPU counters before
        // adopting the bounded tail as a release default.
        if cfg!(target_os = "ios") && key.contains(DownsampleDepthPipelineKey::SECOND_PHASE)
            && std::env::var_os("NVF_PLATINUM_BOUNDED_DEPTH_TAIL").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        {
            shader_defs.push("PLATINUM_BOUNDED_DEPTH_TAIL".into());
        }
        if key.contains(DownsampleDepthPipelineKey::MULTISAMPLE) {
            shader_defs.push("MULTISAMPLE".into());
        }

        let label = format!(
            "downsample depth{}{} pipeline",
            if key.contains(DownsampleDepthPipelineKey::MULTISAMPLE) {
                " multisample"
            } else {
                ""
            },
            if key.contains(DownsampleDepthPipelineKey::SECOND_PHASE) {
                " second phase"
            } else {
                " first phase"
            }
        )
        .into();

        ComputePipelineDescriptor {
            label: Some(label),
            layout: vec![self.bind_group_layout.clone()],
            immediate_size: DOWNSAMPLE_DEPTH_IMMEDIATE_SIZE,
            shader: self.shader.clone(),
            shader_defs,
            entry_point: Some(if key.contains(DownsampleDepthPipelineKey::SECOND_PHASE) {
                "downsample_depth_second".into()
            } else {
                "downsample_depth_first".into()
            }),
            ..default()
        }
    }
}

/// Stores a placeholder texture that can be bound to a depth pyramid binding if
/// no depth pyramid is needed.
#[derive(Resource, Deref, DerefMut)]
pub struct DepthPyramidDummyTexture(TextureView);

pub fn init_depth_pyramid_dummy_texture(mut commands: Commands, render_device: Res<RenderDevice>) {
    commands.insert_resource(DepthPyramidDummyTexture(
        create_depth_pyramid_dummy_texture(
            &render_device,
            "depth pyramid dummy texture",
            "depth pyramid dummy texture view",
        ),
    ));
}

/// Creates a placeholder texture that can be bound to a depth pyramid binding
/// if no depth pyramid is needed.
pub fn create_depth_pyramid_dummy_texture(
    render_device: &RenderDevice,
    texture_label: &'static str,
    texture_view_label: &'static str,
) -> TextureView {
    render_device
        .create_texture(&TextureDescriptor {
            label: Some(texture_label),
            size: Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R32Float,
            usage: TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        })
        .create_view(&TextureViewDescriptor {
            label: Some(texture_view_label),
            format: Some(TextureFormat::R32Float),
            dimension: Some(TextureViewDimension::D2),
            usage: None,
            aspect: TextureAspect::All,
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: 0,
            array_layer_count: Some(1),
        })
}

/// Stores a hierarchical Z-buffer for a view, which is a series of mipmaps
/// useful for efficient occlusion culling.
///
/// This will only be present on a view when occlusion culling is enabled.
#[derive(Component)]
pub struct ViewDepthPyramid {
    /// A texture view containing the entire depth texture.
    pub all_mips: TextureView,
    /// A series of texture views containing one mip level each.
    pub mips: [TextureView; DEPTH_PYRAMID_MIP_COUNT],
    /// The total number of mipmap levels.
    ///
    /// This is the base-2 logarithm of the greatest dimension of the pyramid,
    /// rounded up.
    pub mip_count: u32,
    /// The region of the depth buffer that the pyramid covers.
    source_rect: URect,
    // Unlike frame-local scratch textures, the completed pyramid is read
    // next frame. Own the allocation per retained view on iOS.
    persistent_owner: Option<RetainedViewEntity>,
    persistent_texture: Option<Texture>,
    shadow_history_source: std::sync::Mutex<Option<TextureViewId>>,
    camera_reduction_frame: AtomicU64,
}

impl ViewDepthPyramid {
    pub fn has_camera_reduction(&self, frame: u32) -> bool {
        self.camera_reduction_frame.load(Relaxed) == u64::from(frame) + 1
    }

    fn record_camera_reduction(&self, frame: u32) {
        self.camera_reduction_frame.store(u64::from(frame) + 1, Relaxed);
    }

    fn can_reuse_held_shadow(&self, held: Option<&PlatinumHeldShadowDepth>, source: TextureViewId) -> bool {
        self.persistent_texture.is_some()
            && held.is_some_and(|held| held.held && held.source == source)
            && *self.shadow_history_source.lock().unwrap_or_else(|e| e.into_inner()) == Some(source)
    }
    fn invalidate_shadow_history(&self) {
        if self.persistent_texture.is_some() {
            *self.shadow_history_source.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    fn publish_shadow_history(&self, source: TextureViewId) {
        if self.persistent_texture.is_some() {
            *self.shadow_history_source.lock().unwrap_or_else(|e| e.into_inner()) = Some(source);
        }
    }
    /// Allocates a new depth pyramid covering the given region of a depth buffer.
    pub fn new(
        render_device: &RenderDevice,
        texture_cache: &mut TextureCache,
        depth_pyramid_dummy_texture: &TextureView,
        source_rect: URect,
        texture_label: &'static str,
        texture_view_label: &'static str,
    ) -> ViewDepthPyramid {
        Self::new_reusing(render_device, texture_cache, depth_pyramid_dummy_texture,
            source_rect, texture_label, texture_view_label, None, None)
    }

    // Still acquire a TextureCache lease on every frame. Retaining a view
    // alone would allow another camera to take its backing allocation.
    fn new_reusing(
        render_device: &RenderDevice,
        texture_cache: &mut TextureCache,
        depth_pyramid_dummy_texture: &TextureView,
        source_rect: URect,
        texture_label: &'static str,
        texture_view_label: &'static str,
        old: Option<&Self>,
        persistent_owner: Option<RetainedViewEntity>,
    ) -> Self {
        // Calculate the size of the depth pyramid. This is the size of the
        // source region rounded down to the previous power of two.
        let size = source_rect.size();
        let depth_pyramid_size = Extent3d {
            width: previous_power_of_two(size.x),
            height: previous_power_of_two(size.y),
            depth_or_array_layers: 1,
        };

        // Calculate the number of mip levels we need.
        let depth_pyramid_mip_count = depth_pyramid_size.max_mips(TextureDimension::D2);

        // A stable owner avoids accidentally exchanging previous-frame
        // depth with a different same-sized camera or shadow view.
        if let Some(old) = old.filter(|old| persistent_owner.is_some()
            && old.persistent_owner == persistent_owner && old.persistent_texture.is_some()
            && old.source_rect == source_rect && old.mip_count == depth_pyramid_mip_count
            && old.mips.iter().skip(depth_pyramid_mip_count as usize)
                .all(|view| view.id() == depth_pyramid_dummy_texture.id()))
        {
            #[cfg(target_os = "ios")]
            PLATINUM_HIZ_REUSES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            return Self {
                all_mips: old.all_mips.clone(), mips: old.mips.clone(),
                mip_count: old.mip_count, source_rect, persistent_owner,
                persistent_texture: old.persistent_texture.clone(),
                shadow_history_source: std::sync::Mutex::new(
                    *old.shadow_history_source.lock().unwrap_or_else(|e| e.into_inner())),
                camera_reduction_frame: AtomicU64::new(old.camera_reduction_frame.load(Relaxed)),
            };
        }

        let descriptor = TextureDescriptor {
                label: Some(texture_label),
                size: depth_pyramid_size,
                mip_level_count: depth_pyramid_mip_count,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
        };
        let depth_pyramid = if persistent_owner.is_some() {
            let texture = render_device.create_texture(&descriptor);
            let default_view = texture.create_view(&TextureViewDescriptor::default());
            #[cfg(target_os = "ios")]
            PLATINUM_HIZ_ALLOCATIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            bevy_render::texture::CachedTexture { texture, default_view }
        } else {
            texture_cache.get(render_device, descriptor)
        };

        // Reuse exact mip views only when the cache returned the same
        // allocation and the same source rectangle. Keep all culling data
        // and shader dispatch dimensions unchanged.
        if let Some(old) = old.filter(|old|
            persistent_owner.is_none() && old.persistent_owner.is_none()
                && old.all_mips.id() == depth_pyramid.default_view.id()
                && old.source_rect == source_rect
                && old.mip_count == depth_pyramid_mip_count
                && old.mips.iter().skip(depth_pyramid_mip_count as usize)
                    .all(|view| view.id() == depth_pyramid_dummy_texture.id()))
        {
            return Self {
                all_mips: old.all_mips.clone(),
                mips: old.mips.clone(),
                mip_count: old.mip_count,
                source_rect,
                persistent_owner: None,
                persistent_texture: None,
                shadow_history_source: std::sync::Mutex::new(None),
                camera_reduction_frame: AtomicU64::new(0),
            };
        }

        // Create individual views for each level of the depth pyramid.
        let depth_pyramid_mips = array::from_fn(|i| {
            if (i as u32) < depth_pyramid_mip_count {
                depth_pyramid.texture.create_view(&TextureViewDescriptor {
                    label: Some(texture_view_label),
                    format: Some(TextureFormat::R32Float),
                    dimension: Some(TextureViewDimension::D2),
                    usage: None,
                    aspect: TextureAspect::All,
                    base_mip_level: i as u32,
                    mip_level_count: Some(1),
                    base_array_layer: 0,
                    array_layer_count: Some(1),
                })
            } else {
                (*depth_pyramid_dummy_texture).clone()
            }
        });

        // Create the view for the depth pyramid as a whole.
        let depth_pyramid_all_mips = depth_pyramid.default_view.clone();

        Self {
            all_mips: depth_pyramid_all_mips,
            mips: depth_pyramid_mips,
            mip_count: depth_pyramid_mip_count,
            source_rect,
            persistent_owner,
            persistent_texture: persistent_owner.map(|_| depth_pyramid.texture),
            shadow_history_source: std::sync::Mutex::new(None),
            camera_reduction_frame: AtomicU64::new(0),
        }
    }

    /// Creates a bind group that allows the depth buffer to be attached to the
    /// `downsample_depth.wesl` shader.
    pub fn create_bind_group<'a, R>(
        &'a self,
        render_device: &RenderDevice,
        label: &'static str,
        bind_group_layout: &BindGroupLayout,
        source_image: R,
        sampler: &'a Sampler,
    ) -> BindGroup
    where
        R: IntoBinding<'a>,
    {
        render_device.create_bind_group(
            label,
            bind_group_layout,
            &BindGroupEntries::sequential((
                source_image,
                &self.mips[0],
                &self.mips[1],
                &self.mips[2],
                &self.mips[3],
                &self.mips[4],
                &self.mips[5],
                &self.mips[6],
                &self.mips[7],
                &self.mips[8],
                &self.mips[9],
                &self.mips[10],
                &self.mips[11],
                sampler,
            )),
        )
    }

    pub fn downsample_depth_with_ctx(
        &self,
        label: &str,
        ctx: &mut RenderContext,
        downsample_depth_bind_group: &BindGroup,
        downsample_depth_first_pipeline: &ComputePipeline,
        downsample_depth_second_pipeline: &ComputePipeline,
    ) {
        // We need to make sure that every mip level the single-pass
        // downsampling (SPD) shader sees has lengths that are powers of two for
        // correct conservative depth buffer downsampling. To do this, we
        // maintain the fiction that we're downsampling a depth buffer scaled up
        // so that it has side lengths rounded up to the next power of two. (If
        // the depth buffer already has a side length that's a power of two,
        // then we double it anyway; this ensures that we don't lose any
        // precision in the top level of the depth pyramid.) The
        // `downsample_depth` shader's `load_mip_0` function returns the value
        // that sampling such a depth buffer would yield, without actually
        // having to construct such a scaled depth buffer.
        let source_size = self.source_rect.size();
        let virtual_view_size = uvec2(
            (source_size.x + 1).next_power_of_two(),
            (source_size.y + 1).next_power_of_two(),
        );

        let command_encoder = ctx.command_encoder();
        let mut downsample_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: None,
        });
        downsample_pass.set_pipeline(downsample_depth_first_pipeline);
        downsample_pass.set_immediates(
            0,
            bytemuck::bytes_of(&DownsampleDepthConstants {
                source_origin: self.source_rect.min,
                source_size,
                max_mip_level: self.mip_count,
                _padding: 0,
            }),
        );
        downsample_pass.set_bind_group(0, downsample_depth_bind_group, &[]);
        downsample_pass.dispatch_workgroups(
            virtual_view_size.x.div_ceil(64),
            virtual_view_size.y.div_ceil(64),
            1,
        );

        if self.mip_count >= 7 {
            downsample_pass.set_pipeline(downsample_depth_second_pipeline);
            downsample_pass.dispatch_workgroups(1, 1, 1);
        }
    }
}

/// Creates depth pyramids for views that have occlusion culling enabled.
pub fn prepare_view_depth_pyramids(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    depth_pyramid_dummy_texture: Res<DepthPyramidDummyTexture>,
    views: Query<
        (Entity, &ExtractedView, Option<&MainPassResolutionOverride>, Option<&ViewDepthPyramid>),
        (With<OcclusionCulling>, Without<NoIndirectDrawing>),
    >,
    stale_views: Query<Entity, (With<ViewDepthPyramid>, Or<(Without<OcclusionCulling>, With<NoIndirectDrawing>)>)>,
) {
    // Remove old resources when occlusion culling gets disabled
    for view_entity in &stale_views {
        commands
            .entity(view_entity)
            .remove::<(ViewDepthPyramid, ViewDownsampleDepthBindGroup, PlatinumDepthBindingKey)>();
    }

    for (view_entity, view, resolution_override, old) in &views {
        // The pyramid covers only the region the main pass renders to.
        let viewport = view.main_pass_viewport(resolution_override);
        commands.entity(view_entity).insert(ViewDepthPyramid::new_reusing(
            &render_device,
            &mut texture_cache,
            &depth_pyramid_dummy_texture,
            URect::from_corners(viewport.xy(), viewport.xy() + viewport.zw()),
            "view depth pyramid texture",
            "view depth pyramid texture view",
            old.filter(|_| cfg!(target_os = "ios")),
            platinum_persistent_hiz_enabled().then_some(view.retained_view_entity),
        ));
    }
}

/// The bind group that we use to attach the depth buffer and depth pyramid for
/// a view to the `downsample_depth.wesl` shader.
///
/// This will only be present for a view if occlusion culling is enabled.
#[derive(Component, Deref, DerefMut)]
pub struct ViewDownsampleDepthBindGroup(BindGroup);

// The main depth attachment constructs a fresh, equivalent DepthOnly view
// each frame; its full texture identity therefore identifies that binding.
// Shadow subviews can select a particular layer, so use exact view identity.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlatinumDepthSource {
    Main(TextureId),
    Shadow(TextureViewId),
}

#[derive(Component, PartialEq, Eq)]
pub struct PlatinumDepthBindingKey {
    source: PlatinumDepthSource,
    mips: [TextureViewId; DEPTH_PYRAMID_MIP_COUNT],
    layout: BindGroupLayoutId,
    sampler: SamplerId,
}

/// Creates the [`ViewDownsampleDepthBindGroup`]s for all views with occlusion
/// culling enabled.
pub fn prepare_downsample_depth_view_bind_groups(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    downsample_depth_pipelines: Res<DownsampleDepthPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_depth_textures: Query<
        (
            Entity,
            &ViewDepthPyramid,
            Option<&ViewDepthStencilTexture>,
            Option<&OcclusionCullingSubview>,
            Option<&ViewDownsampleDepthBindGroup>,
            Option<&PlatinumDepthBindingKey>,
        ),
        Or<(With<ViewDepthStencilTexture>, With<OcclusionCullingSubview>)>,
    >,
) {
    for (view_entity, view_depth_pyramid, view_depth_texture, shadow_occlusion_culling, old_group, old_key) in
        &view_depth_textures
    {
        let depth_view =
            view_depth_texture.map(|t| t.attachment.depth_stencil_views().depth_only_view());
        let source_image = match (depth_view, shadow_occlusion_culling) {
            (Some(Some(depth_view)), _) => depth_view,
            (Some(None), _) => {
                // Depth texture doesn't has depth aspect
                continue;
            }
            (None, Some(shadow_occlusion_culling)) => &shadow_occlusion_culling.depth_texture_view,
            (None, None) => {
                // No depth texture
                continue;
            }
        };
        let is_multisampled = view_depth_texture
            .is_some_and(|view_depth_texture| view_depth_texture.texture().sample_count() > 1);
        let layout = pipeline_cache.get_bind_group_layout(if is_multisampled {
            &downsample_depth_pipelines.first_multisample.bind_group_layout
        } else {
            &downsample_depth_pipelines.first.bind_group_layout
        });
        let key = PlatinumDepthBindingKey {
            source: match view_depth_texture {
                Some(depth) => PlatinumDepthSource::Main(depth.texture().id()),
                None => PlatinumDepthSource::Shadow(source_image.id()),
            },
            mips: array::from_fn(|i| view_depth_pyramid.mips[i].id()),
            layout: layout.id(),
            sampler: downsample_depth_pipelines.sampler.id(),
        };
        if cfg!(target_os = "ios") && old_group.is_some() && old_key == Some(&key) {
            continue;
        }
        commands
            .entity(view_entity)
            .insert(ViewDownsampleDepthBindGroup(
                view_depth_pyramid.create_bind_group(
                    &render_device,
                    if is_multisampled {
                        "downsample multisample depth bind group"
                    } else {
                        "downsample depth bind group"
                    },
                    &layout,
                    source_image,
                    &downsample_depth_pipelines.sampler,
                ),
            ));
        if cfg!(target_os = "ios") {
            commands.entity(view_entity).insert(key);
        }
    }
}

/// Returns the previous power of two of x, or, if x is exactly a power of two,
/// returns x unchanged.
fn previous_power_of_two(x: u32) -> u32 {
    1 << (31 - x.leading_zeros())
}
