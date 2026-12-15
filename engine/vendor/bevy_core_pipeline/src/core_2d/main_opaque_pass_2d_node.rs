use crate::core_2d::Opaque2d;
use bevy_ecs::prelude::*;
use bevy_log::error;
#[cfg(feature = "trace")]
use bevy_log::info_span;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_phase::ViewBinnedRenderPhases,
    render_resource::{RenderPassDescriptor, StoreOp},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
};

use super::AlphaMask2d;

pub fn main_opaque_pass_2d(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
    )>,
    opaque_phases: Res<ViewBinnedRenderPhases<Opaque2d>>,
    alpha_mask_phases: Res<ViewBinnedRenderPhases<AlphaMask2d>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, extracted_view, target, depth) = view.into_inner();

    let (Some(opaque_phase), Some(alpha_mask_phase)) = (
        opaque_phases.get(&extracted_view.retained_view_entity),
        alpha_mask_phases.get(&extracted_view.retained_view_entity),
    ) else {
        return;
    };

    #[cfg(feature = "trace")]
    let _span = info_span!("main_opaque_pass_2d").entered();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let color_attachments = [Some(target.get_color_attachment())];
    #[cfg(target_os = "ios")]
    let transient = super::platinum_transient_depth(depth);
    #[cfg(target_os = "ios")]
    let transparent_phase = if transient {
        // Preparation only selects transient depth when all phases exist.
        Some(world.resource::<bevy_render::render_phase::ViewSortedRenderPhases<super::Transparent2d>>()
            .get(&extracted_view.retained_view_entity)
            .expect("transient Core2d depth requires its transparent phase"))
    } else { None };
    #[cfg(target_os = "ios")]
    let depthless = transient && opaque_phase.is_empty() && alpha_mask_phase.is_empty()
        && transparent_phase.is_some_and(|phase| phase.items.is_empty());
    #[cfg(target_os = "ios")]
    if depthless && color_attachments.iter().flatten().all(|attachment|
        matches!(attachment.ops.load, bevy_render::render_resource::LoadOp::Load)
        && attachment.ops.store == StoreOp::Store && attachment.resolve_target.is_none())
    {
        // An empty standard 2D phase with no persistent depth, no clear
        // and no resolve has no observable attachment work. Preserve the
        // existing color contents for the following UI/postprocess passes.
        super::PLATINUM_2D_EMPTY_ELIDED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        return;
    }
    #[cfg(target_os = "ios")]
    let depth_stencil_attachment = if depthless {
        // UI-only cameras still clear/preserve their color target as usual,
        // but no 2D geometry reads or writes depth.
        super::PLATINUM_2D_DEPTHLESS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        None
    } else {
        if transient {
            // Memoryless depth has no contents outside this pass. Force
            // clear/discard rather than depending on shared first-use flags.
            let mut attachment = depth.get_attachment(StoreOp::Discard);
            if let Some(ops) = attachment.depth_ops.as_mut() {
                ops.load = bevy_render::render_resource::LoadOp::Clear(0.0);
            }
            Some(attachment)
        } else {
            Some(depth.get_attachment(StoreOp::Store))
        }
    };
    #[cfg(not(target_os = "ios"))]
    let depth_stencil_attachment = Some(depth.get_attachment(StoreOp::Store));

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("main_opaque_pass_2d"),
        color_attachments: &color_attachments,
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_pass, "main_opaque_pass_2d");

    if let Some(viewport) = camera.viewport.as_ref() {
        render_pass.set_camera_viewport(viewport);
    }

    if !opaque_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _opaque_span = info_span!("opaque_main_pass_2d").entered();
        if let Err(err) = opaque_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the 2d opaque phase {err:?}");
        }
    }

    if !alpha_mask_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _alpha_mask_span = info_span!("alpha_mask_main_pass_2d").entered();
        if let Err(err) = alpha_mask_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the 2d alpha mask phase {err:?}");
        }
    }

    #[cfg(target_os = "ios")]
    if let Some(phase) = transparent_phase.filter(|phase| !phase.items.is_empty()) {
        // Preserve the previous opaque -> alpha-mask -> transparent order.
        // Reset state that a separate native render pass would initialize.
        let raw = render_pass.wgpu_pass();
        raw.set_scissor_rect(0, 0, depth.texture().width(), depth.texture().height());
        raw.set_blend_constant(bevy_render::render_resource::WgpuColor::TRANSPARENT);
        raw.set_stencil_reference(0);
        if let Some(viewport) = camera.viewport.as_ref() {
            render_pass.set_camera_viewport(viewport);
        } else {
            render_pass.wgpu_pass().set_viewport(
                0.0, 0.0, depth.texture().width() as f32, depth.texture().height() as f32, 0.0, 1.0);
        }
        if let Err(err) = phase.render(&mut render_pass, world, view_entity) {
            error!("Error rendering the fused 2D transparent phase {err:?}");
        }
        super::PLATINUM_2D_FUSED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }

    pass_span.end(&mut render_pass);
}
