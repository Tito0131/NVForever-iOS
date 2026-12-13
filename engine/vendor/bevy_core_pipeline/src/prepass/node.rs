use bevy_camera::{MainPassResolutionOverride, Viewport};
use bevy_ecs::prelude::*;
use bevy_log::error;
#[cfg(feature = "trace")]
use bevy_log::info_span;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    occlusion_culling::OcclusionCulling,
    render_phase::ViewBinnedRenderPhases,
    render_resource::{PipelineCache, RenderPassDescriptor, StoreOp},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, NoIndirectDrawing, ViewDepthStencilTexture, ViewUniformOffset},
};

use crate::{
    mip_generation::experimental::depth::platinum_occlusion_history_reset,
    prepass::background_motion_vectors::{
        BackgroundMotionVectorsBindGroup, BackgroundMotionVectorsPipelineId,
    },
};

use super::{
    AlphaMask3dPrepass, DeferredPrepass, Opaque3dPrepass, PreviousViewUniformOffset,
    ViewPrepassTextures,
};

#[cfg(target_os = "ios")]
static PLATINUM_EARLY_DEPTH_COPIES_SKIPPED: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_early_depth_copies_skipped() -> u64 {
    PLATINUM_EARLY_DEPTH_COPIES_SKIPPED.load(core::sync::atomic::Ordering::Relaxed)
}
#[cfg(target_os = "ios")]
static PLATINUM_EARLY_DEPTH_BYTES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_EARLY_BACKGROUND_SKIPPED: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_prepass_elision_totals() -> (bool, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_final_prepass_enabled(), PLATINUM_EARLY_DEPTH_BYTES.load(Relaxed),
        PLATINUM_EARLY_BACKGROUND_SKIPPED.load(Relaxed))
}
fn platinum_final_prepass_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios") &&
        std::env::var_os("NVF_PLATINUM_FINAL_PREPASS_ONLY").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}

/// Type alias for the prepass view query.
type PrepassViewQueryData = (
    (
        &'static ExtractedCamera,
        &'static ExtractedView,
        &'static ViewDepthStencilTexture,
        &'static ViewPrepassTextures,
        &'static ViewUniformOffset,
    ),
    (
        Option<&'static DeferredPrepass>,
        Option<&'static BackgroundMotionVectorsPipelineId>,
        Option<&'static BackgroundMotionVectorsBindGroup>,
        Option<&'static PreviousViewUniformOffset>,
        Option<&'static MainPassResolutionOverride>,
    ),
    (Has<OcclusionCulling>, Has<NoIndirectDrawing>),
);

pub fn early_prepass(
    world: &World,
    view: ViewQuery<PrepassViewQueryData>,
    opaque_prepass_phases: Res<ViewBinnedRenderPhases<Opaque3dPrepass>>,
    alpha_mask_prepass_phases: Res<ViewBinnedRenderPhases<AlphaMask3dPrepass>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (
        (camera, extracted_view, view_depth_texture, view_prepass_textures, view_uniform_offset),
        (
            deferred_prepass,
            background_motion_vectors_pipeline,
            background_motion_vectors_bind_group,
            view_prev_uniform_offset,
            resolution_override,
        ),
        (occlusion_culling, no_indirect_drawing),
    ) = view.into_inner();

    // The two-phase occlusion path builds its early depth pyramid from the
    // LIVE depth attachment, not ViewPrepassTextures.depth. The late prepass
    // uses exactly the same phase resources and replaces that snapshot
    // before MainPass and post effects. Normal and motion attachments are
    // separate and remain stored across the two prepasses. Only the
    // game-specific SGSR2 contract can defer the snapshot. The last depth
    // pass publishes the completed snapshot.
    let depth_path = world.get::<crate::PlatinumLateSpatial>(view_entity);
    let defer_depth_copy = platinum_final_prepass_enabled()
        && occlusion_culling && !no_indirect_drawing
        // On a cut all frustum-visible meshes are prepared in the early phase.
        // Publish the depth and background motion here before skipping late.
        && platinum_occlusion_history_reset(depth_path) != Some(true)
        && deferred_prepass.is_none()
        && view_prepass_textures.deferred.is_none()
        && view_depth_texture.texture().sample_count() == 1
        && view_prepass_textures.depth.as_ref().is_some_and(|depth|
            depth.previous_frame_texture.is_none())
        && depth_path.is_some_and(|path| path.final_prepass_only());

    run_prepass_system(
        world,
        view_entity,
        camera,
        extracted_view,
        view_depth_texture,
        view_prepass_textures,
        view_uniform_offset,
        deferred_prepass,
        background_motion_vectors_pipeline,
        background_motion_vectors_bind_group,
        view_prev_uniform_offset,
        resolution_override,
        &opaque_prepass_phases,
        &alpha_mask_prepass_phases,
        &pipeline_cache,
        &mut ctx,
        "early prepass",
        defer_depth_copy,
    );
}

pub fn late_prepass(
    world: &World,
    view: ViewQuery<PrepassViewQueryData>,
    opaque_prepass_phases: Res<ViewBinnedRenderPhases<Opaque3dPrepass>>,
    alpha_mask_prepass_phases: Res<ViewBinnedRenderPhases<AlphaMask3dPrepass>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (
        (camera, extracted_view, view_depth_texture, view_prepass_textures, view_uniform_offset),
        (
            deferred_prepass,
            background_motion_vectors_pipeline,
            background_motion_vectors_bind_group,
            view_prev_uniform_offset,
            resolution_override,
        ),
        (occlusion_culling, no_indirect_drawing),
    ) = view.into_inner();

    if !occlusion_culling || no_indirect_drawing
        || platinum_occlusion_history_reset(world.get::<crate::PlatinumLateSpatial>(view_entity)) == Some(true)
    {
        return;
    }

    run_prepass_system(
        world,
        view_entity,
        camera,
        extracted_view,
        view_depth_texture,
        view_prepass_textures,
        view_uniform_offset,
        deferred_prepass,
        background_motion_vectors_pipeline,
        background_motion_vectors_bind_group,
        view_prev_uniform_offset,
        resolution_override,
        &opaque_prepass_phases,
        &alpha_mask_prepass_phases,
        &pipeline_cache,
        &mut ctx,
        "late prepass",
        false, // Always publish the completed depth snapshot.
    );
}

/// Shared implementation for prepass systems.
#[expect(
    clippy::too_many_arguments,
    reason = "render system with many view components"
)]
fn run_prepass_system(
    world: &World,
    view_entity: Entity,
    camera: &ExtractedCamera,
    extracted_view: &ExtractedView,
    view_depth_texture: &ViewDepthStencilTexture,
    view_prepass_textures: &ViewPrepassTextures,
    view_uniform_offset: &ViewUniformOffset,
    deferred_prepass: Option<&DeferredPrepass>,
    background_motion_vectors_pipeline: Option<&BackgroundMotionVectorsPipelineId>,
    background_motion_vectors_bind_group: Option<&BackgroundMotionVectorsBindGroup>,
    view_prev_uniform_offset: Option<&PreviousViewUniformOffset>,
    resolution_override: Option<&MainPassResolutionOverride>,
    opaque_prepass_phases: &ViewBinnedRenderPhases<Opaque3dPrepass>,
    alpha_mask_prepass_phases: &ViewBinnedRenderPhases<AlphaMask3dPrepass>,
    pipeline_cache: &PipelineCache,
    ctx: &mut RenderContext,
    label: &'static str,
    defer_depth_copy: bool,
) {
    let (Some(opaque_prepass_phase), Some(alpha_mask_prepass_phase)) = (
        opaque_prepass_phases.get(&extracted_view.retained_view_entity),
        alpha_mask_prepass_phases.get(&extracted_view.retained_view_entity),
    ) else {
        return;
    };

    #[cfg(feature = "trace")]
    let _prepass_span = info_span!("prepass").entered();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let color_attachments = [
        view_prepass_textures
            .normal
            .as_ref()
            .map(|normals_texture| normals_texture.get_attachment()),
        view_prepass_textures
            .motion_vectors
            .as_ref()
            .map(|motion_vectors_texture| motion_vectors_texture.get_attachment()),
        // Use None in place of deferred attachments
        None,
        None,
    ];

    // Depth-only passes do not allocate a heap-backed attachment list.
    let color_attachments = if color_attachments.iter().all(Option::is_none) {
        &color_attachments[..0]
    } else {
        &color_attachments[..]
    };

    let depth_stencil_attachment = Some(view_depth_texture.get_attachment(StoreOp::Store));

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(label),
        color_attachments,
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_pass, label);

    if let Some(viewport) =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
    {
        render_pass.set_camera_viewport(&viewport);
    }

    if !opaque_prepass_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _opaque_prepass_span = info_span!("opaque_prepass").entered();
        if let Err(err) = opaque_prepass_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the opaque prepass phase {err:?}");
        }
    }

    if !alpha_mask_prepass_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _alpha_mask_prepass_span = info_span!("alpha_mask_prepass").entered();
        if let Err(err) = alpha_mask_prepass_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the alpha mask prepass phase {err:?}");
        }
    }

    if let (
        Some(background_motion_vectors_pipeline),
        Some(background_motion_vectors_bind_group),
        Some(view_prev_uniform_offset),
    ) = (
        background_motion_vectors_pipeline,
        background_motion_vectors_bind_group,
        view_prev_uniform_offset,
    ) && let Some(pipeline) =
        pipeline_cache.get_render_pipeline(background_motion_vectors_pipeline.0)
    {
        if defer_depth_copy {
            // Background motion uses a depth-tested fullscreen triangle and
            // writes no depth. The late prepass supplies the final background
            // after newly visible geometry has written its own motion.
            // Do not shade the same background during the early phase.
            #[cfg(target_os = "ios")]
            PLATINUM_EARLY_BACKGROUND_SKIPPED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        } else {
            render_pass.set_render_pipeline(pipeline);
            render_pass.set_bind_group(
                0,
                &background_motion_vectors_bind_group.0,
                &[view_uniform_offset.offset, view_prev_uniform_offset.offset],
            );
            render_pass.draw(0..3, 0..1);
        }
    }

    pass_span.end(&mut render_pass);
    drop(render_pass);

    if deferred_prepass.is_none()
        && let Some(prepass_depth_texture) = &view_prepass_textures.depth
    {
        if defer_depth_copy {
            #[cfg(target_os = "ios")]
            {
                use core::sync::atomic::Ordering::Relaxed;
                PLATINUM_EARLY_DEPTH_COPIES_SKIPPED.fetch_add(1, Relaxed);
                // Depth32Float logical copy payload, not physical DRAM traffic.
                let size = view_prepass_textures.size;
                PLATINUM_EARLY_DEPTH_BYTES.fetch_add(
                    u64::from(size.width) * u64::from(size.height) * u64::from(size.depth_or_array_layers) * 4,
                    Relaxed);
            }
            return;
        }
        // TODO: Copy depth texture fails for WebGL2, https://github.com/bevyengine/bevy/issues/9710
        ctx.command_encoder().copy_texture_to_texture(
            view_depth_texture.texture().as_image_copy(),
            prepass_depth_texture.texture.texture.as_image_copy(),
            view_prepass_textures.size,
        );
    }
}
