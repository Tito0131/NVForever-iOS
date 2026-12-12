use crate::{
    core_3d::Opaque3d,
    skybox::{SkyboxBindGroup, SkyboxPipelineId},
};
use bevy_camera::{MainPassResolutionOverride, Viewport};
use bevy_ecs::prelude::*;
use bevy_log::error;
#[cfg(feature = "trace")]
use bevy_log::info_span;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_phase::ViewBinnedRenderPhases,
    render_resource::{PipelineCache, RenderPassDescriptor, StoreOp},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewDepthStencilTexture, ViewTarget, ViewUniformOffset},
};

use super::AlphaMask3d;

#[cfg(target_os = "ios")]
use super::Transparent3d;
#[cfg(target_os = "ios")]
use bevy_render::render_phase::ViewSortedRenderPhases;

#[cfg(target_os = "ios")]
static PLATINUM_FUSED_MAIN_PASSES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_FUSED_DECAL_PASSES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_fused_decal_passes() -> u64 {
    PLATINUM_FUSED_DECAL_PASSES.load(core::sync::atomic::Ordering::Relaxed)
}

#[cfg(target_os = "ios")]
pub fn platinum_fused_main_passes() -> u64 {
    PLATINUM_FUSED_MAIN_PASSES.load(core::sync::atomic::Ordering::Relaxed)
}
#[cfg(target_os = "ios")]
pub fn platinum_note_fused_transparency() {
    PLATINUM_FUSED_MAIN_PASSES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

// Counters report the first failed admission gate, not estimates of GPU time.
// [disabled, msaa, oit, deferred, missing contract, transmission/scene
// proof, missing transparent phase, no work, admitted].
#[cfg(target_os = "ios")]
static PLATINUM_FUSION_ADMISSION: [core::sync::atomic::AtomicU64;9] =
    [const { core::sync::atomic::AtomicU64::new(0) };9];
#[cfg(target_os = "ios")]
pub fn platinum_fusion_admission_totals() -> [u64;9] {
    core::array::from_fn(|i| PLATINUM_FUSION_ADMISSION[i].load(core::sync::atomic::Ordering::Relaxed))
}
#[cfg(target_os = "ios")]
fn note_admission(gate: usize) {
    PLATINUM_FUSION_ADMISSION[gate].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

// A single native pass avoids a color/depth store-load boundary on tile GPUs.
// Keep an independent fallback for diagnosis, evaluated once per process.
#[cfg(target_os = "ios")]
pub fn platinum_fusion_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_FUSED_MAIN_PASS").as_deref()
        != Some(std::ffi::OsStr::new("0")))
}

pub fn main_opaque_pass_3d(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
        Option<&SkyboxPipelineId>,
        Option<&SkyboxBindGroup>,
        &ViewUniformOffset,
        Option<&MainPassResolutionOverride>,
    )>,
    opaque_phases: Res<ViewBinnedRenderPhases<Opaque3d>>,
    alpha_mask_phases: Res<ViewBinnedRenderPhases<AlphaMask3d>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();

    let (
        camera,
        extracted_view,
        target,
        depth,
        skybox_pipeline,
        skybox_bind_group,
        view_uniform_offset,
        resolution_override,
    ) = view.into_inner();

    let (Some(opaque_phase), Some(alpha_mask_phase)) = (
        opaque_phases.get(&extracted_view.retained_view_entity),
        alpha_mask_phases.get(&extracted_view.retained_view_entity),
    ) else {
        return;
    };

    #[cfg(feature = "trace")]
    let _main_opaque_pass_3d_span = info_span!("main_opaque_pass_3d").entered();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let color_attachments = [Some(target.get_color_attachment())];
    let depth_stencil_attachment = Some(depth.get_attachment(StoreOp::Store));

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("main_opaque_pass_3d"),
        color_attachments: &color_attachments,
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_pass, "main_opaque_pass_3d");

    if let Some(viewport) =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
    {
        render_pass.set_camera_viewport(&viewport);
    }

    if !opaque_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _opaque_main_pass_3d_span = info_span!("opaque_main_pass_3d").entered();
        if let Err(err) = opaque_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the opaque phase {err:?}");
        }
    }

    if !alpha_mask_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _alpha_mask_main_pass_3d_span = info_span!("alpha_mask_main_pass_3d").entered();
        if let Err(err) = alpha_mask_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the alpha mask phase {err:?}");
        }
    }

    if let (Some(skybox_pipeline), Some(SkyboxBindGroup(skybox_bind_group))) =
        (skybox_pipeline, skybox_bind_group)
        && let Some(pipeline) = pipeline_cache.get_render_pipeline(skybox_pipeline.0)
    {
        render_pass.set_render_pipeline(pipeline);
        render_pass.set_bind_group(
            0,
            &skybox_bind_group.0,
            &[view_uniform_offset.offset, skybox_bind_group.1],
        );
        render_pass.draw(0..3, 0..1);
    }

    // The SGSR2 scene contract and an explicit proof of no scene-color
    // transmission readers permit fusion, including decal-only phases.
    // Depth/normal/motion prepass data is already produced; it is not a
    // main-pass attachment. Deferred rendering and OIT remain excluded.
    // The standalone transparent system skips only work recorded here.
    #[cfg(target_os = "ios")]
    let admission = {
        let contract = world.get::<crate::PlatinumLateSpatial>(view_entity);
        let phase = world.get_resource::<ViewSortedRenderPhases<Transparent3d>>()
            .and_then(|phases| phases.get(&extracted_view.retained_view_entity));
        let gate = if !platinum_fusion_enabled() { 0 }
        else if depth.texture().sample_count() != 1 || target.sampled_main_texture().is_some() { 1 }
        else if world.get::<crate::oit::OrderIndependentTransparencySettings>(view_entity).is_some() { 2 }
        else if !world.get::<crate::prepass::ViewPrepassTextures>(view_entity)
            .is_some_and(|prepass| prepass.depth.is_some() && prepass.deferred.is_none()) { 3 }
        else if contract.is_none() { 4 }
        else if !contract.is_some_and(|c| c.main_fusion_candidate()
            && (c.main_fusion_permitted() || c.main_fusion_has_decals())) { 5 }
        else if phase.is_none() { 6 }
        else if phase.is_some_and(|p| p.items.is_empty())
            && !contract.is_some_and(|c| c.main_fusion_has_decals()) { 7 }
        else { 8 };
        note_admission(gate);
        if gate == 8 { contract.zip(phase) } else { None }
    };
    #[cfg(target_os = "ios")]
    if let Some((contract, transparent_phase)) = admission
    {
        if contract.main_fusion_has_decals() {
            // Only the pre-copy prefix is admitted. Preserve draw order and
            // reset dynamic state between logical phases.
            let raw = render_pass.wgpu_pass();
            raw.set_scissor_rect(0, 0, depth.texture().width(), depth.texture().height());
            raw.set_blend_constant(bevy_render::render_resource::WgpuColor::TRANSPARENT);
            raw.set_stencil_reference(0);
            if let Some(viewport) =
                Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
            {
                render_pass.set_camera_viewport(&viewport);
            } else {
                render_pass.wgpu_pass().set_viewport(0.0, 0.0, depth.texture().width() as f32,
                    depth.texture().height() as f32, 0.0, 1.0);
            }
            let recorded = world.get_resource::<crate::PlatinumDecalPhase>()
                .map_or(0, |adapter| (adapter.0)(world, view_entity, &mut render_pass));
            if recorded == 0 {
                // Missing or stale proof: leave both scheduled passes intact.
                pass_span.end(&mut render_pass);
                return;
            }
            contract.mark_main_decal_prefix_recorded(recorded);
            if contract.main_fusion_permitted() { contract.mark_main_transmission_recorded(); }
            PLATINUM_FUSED_DECAL_PASSES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        // A scene-color reader requires its original copy after opaque and
        // decals. Only the prefix is fused on that path.
        if !contract.main_fusion_permitted() {
            pass_span.end(&mut render_pass);
            return;
        }
        // Start the logical transparent phase with fresh tracked bindings,
        // just as its standalone render pass would. Do not reorder draws.
        let raw = render_pass.wgpu_pass();
        // A fresh render pass defaults to the full attachment scissor and
        // transparent-black blend constant. Restore those dynamic states too.
        raw.set_scissor_rect(0, 0, depth.texture().width(), depth.texture().height());
        raw.set_blend_constant(bevy_render::render_resource::WgpuColor::TRANSPARENT);
        raw.set_stencil_reference(0);
        if let Some(viewport) =
            Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
        {
            render_pass.set_camera_viewport(&viewport);
        } else {
            // Full-target cameras have no explicit viewport. Restore the
            // default state of a fresh render pass rather than rejecting them.
            render_pass.wgpu_pass().set_viewport(0.0, 0.0, depth.texture().width() as f32,
                depth.texture().height() as f32, 0.0, 1.0);
        }
        if !transparent_phase.items.is_empty() {
            if let Err(err) = transparent_phase.render(&mut render_pass, world, view_entity) {
                error!("Error encountered while rendering the fused transparent phase {err:?}");
            }
            contract.mark_main_transparency_recorded();
            PLATINUM_FUSED_MAIN_PASSES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
    }

    pass_span.end(&mut render_pass);
}
