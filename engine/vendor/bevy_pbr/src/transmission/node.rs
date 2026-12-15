use crate::{ScreenSpaceTransmission, Transmissive3d, ViewTransmissionTexture};

use bevy_camera::{MainPassResolutionOverride, Viewport};
use bevy_core_pipeline::core_3d::Transparent3d;
use bevy_ecs::prelude::*;
use bevy_image::ToExtents;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_phase::ViewSortedRenderPhases,
    render_resource::{Origin3d, RenderPassDescriptor, StoreOp},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
};
use core::ops::Range;
use tracing::error;
#[cfg(feature = "trace")]
use tracing::info_span;

/// NVForever one resolve (2026-11-10, engine/vendor/README.md). With multisampling the
/// opaque, transmissive and transparent passes each resolve the whole main target when
/// they end, and the transmissive pass copies the resolved picture besides. Only two of
/// those are read: the picture behind the transmissive shapes, and the last one of the
/// frame. So when the view's transparent pass is going to run (it has items), the passes
/// before it keep their samples unresolved ([`ViewTarget::set_resolve_deferred`]), the
/// transmissive pass resolves straight into the transmission texture instead of copying
/// ([`main_transmissive_pass_3d`]), and the transparent pass resolves once, as upstream.
/// A view with a main-pass resolution override (the game's FSR passes read the resolved
/// picture between these passes) and a view without multisampling keep upstream's path.
pub fn begin_deferred_resolve(
    view: ViewQuery<(&ExtractedView, &ViewTarget, Has<MainPassResolutionOverride>)>,
    transparent_phases: Res<ViewSortedRenderPhases<Transparent3d>>,
    transmissive_phases: Res<ViewSortedRenderPhases<Transmissive3d>>,
    world: &World,
) {
    let view_entity = view.entity();
    let (extracted_view, target, resolution_override) = view.into_inner();
    // A transmissive pass may draw decals and sample a copy of opaque color.
    // It MUST precede the transparent pass whenever its phase has any items.
    if let Some(contract) = world.get::<bevy_core_pipeline::PlatinumLateSpatial>(view_entity) {
        contract.permit_main_fusion(false);
        if let Some(phase) = transmissive_phases.get(&extracted_view.retained_view_entity) {
            // A transparent reader needs a snapshot between opaque/decals
            // and transparent draws. Keep those passes separate in that case.
            let late_copy = world.get::<ViewTransmissionTexture>(view_entity).is_some_and(|t| t.late_copy_only);
            if phase.items.is_empty() && !late_copy {
                contract.permit_main_fusion(true);
            }
            #[cfg(target_os = "ios")]
            if phase.items.values().next().is_some_and(|item| item.before_copy)
                && world.get::<ScreenSpaceTransmission>(view_entity).is_some_and(|settings|
                    settings.steps > 0 || phase.items.values().all(|item| item.before_copy))
                && world.get::<ExtractedCamera>(view_entity)
                    .is_some_and(|camera| camera.physical_target_size.is_some())
                && world.get_resource::<bevy_core_pipeline::PlatinumDecalPhase>().is_some()
            {
                let all_decals = phase.items.values().all(|item| item.before_copy);
                contract.permit_decal_prefix_fusion(all_decals && !late_copy);
            }
        }
    }
    let transparent_follows = transparent_phases
        .get(&extracted_view.retained_view_entity)
        .is_some_and(|phase| !phase.items.is_empty());
    target.set_resolve_deferred(transparent_follows && !resolution_override);
}

/// NVForever one resolve: the passes from here on resolve again ([`begin_deferred_resolve`]).
pub fn end_deferred_resolve(view: ViewQuery<&ViewTarget>) {
    view.into_inner().set_resolve_deferred(false);
}

// The same sorted phase and draw commands as the standalone decal-only
// path. Recheck admission before recording; never sample/copy main color.
#[cfg(target_os = "ios")]
pub(crate) fn platinum_record_decals<'w>(
    world: &'w World,
    entity: Entity,
    pass: &mut bevy_render::render_phase::TrackedRenderPass<'w>,
) -> usize {
    let Some(view) = world.get::<ExtractedView>(entity) else { return 0; };
    let Some(phase) = world.get_resource::<ViewSortedRenderPhases<Transmissive3d>>()
        .and_then(|phases| phases.get(&view.retained_view_entity)) else { return 0; };
    let Some(settings) = world.get::<ScreenSpaceTransmission>(entity) else { return 0; };
    let count = phase.items.values().take_while(|item| item.before_copy).count();
    if count == 0 || (settings.steps == 0 && count != phase.items.len()) { return 0; }
    if let Err(err) = phase.render_range(pass, world, entity, 0..count) {
        error!("Error rendering the fused decal phase {err:?}");
    }
    // Match standalone error handling: do not replay a partially drawn phase.
    count
}

pub fn main_transmissive_pass_3d(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ScreenSpaceTransmission,
        &ViewTarget,
        Option<&ViewTransmissionTexture>,
        &ViewDepthStencilTexture,
        Option<&MainPassResolutionOverride>,
    )>,
    transmissive_phases: Res<ViewSortedRenderPhases<Transmissive3d>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();

    #[cfg(target_os = "ios")]
    if world.get::<bevy_core_pipeline::PlatinumLateSpatial>(view_entity)
        .is_some_and(|contract| contract.main_transmission_recorded())
    {
        return;
    }

    let (
        camera,
        extracted_view,
        transmission_settings,
        target,
        transmission,
        depth,
        resolution_override,
    ) = view.into_inner();

    let Some(transmissive_phase) = transmissive_phases.get(&extracted_view.retained_view_entity)
    else {
        return;
    };

    let late_copy = transmission.filter(|t| t.late_copy_only);
    // No dummy draw. A view with only late readers takes the same snapshot
    // after opaque drawing, with no transmissive render pass at all.
    if transmissive_phase.items.is_empty() {
        if let (Some(copy), Some(size)) = (late_copy, camera.physical_target_size) {
            copy_scene_for_transmission(&mut ctx, target, copy, size, extracted_view, resolution_override);
        }
        return;
    }

    let Some(physical_target_size) = camera.physical_target_size else {
        return;
    };

    #[cfg(feature = "trace")]
    let _main_transmissive_pass_3d_span = info_span!("main_transmissive_pass_3d").entered();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let render_pass_descriptor = RenderPassDescriptor {
        label: Some("main_transmissive_pass_3d"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    };

    if !transmissive_phase.items.is_empty() {
        let steps = transmission_settings.steps;
        if steps > 0 {
            // Bed decals blend onto the opaque receiver before refraction samples it.
            // These items keep their own back-to-front order at the start of the phase.
            let first_reader = transmissive_phase.items.values().take_while(|item| item.before_copy).count();
            #[cfg(target_os = "ios")]
            let recorded_prefix = world.get::<bevy_core_pipeline::PlatinumLateSpatial>(view_entity)
                .map_or(0, |contract| contract.main_decal_prefix_recorded()).min(first_reader);
            #[cfg(not(target_os = "ios"))]
            let recorded_prefix = 0;
            if recorded_prefix < first_reader {
                let mut pass = ctx.begin_tracked_render_pass(render_pass_descriptor.clone());
                if let Some(viewport) =
                    Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
                {
                    pass.set_camera_viewport(&viewport);
                }
                if let Err(err) = transmissive_phase.render_range(&mut pass, world, view_entity, recorded_prefix..first_reader) {
                    error!("Error rendering the scene before transmission {err:?}");
                }
                drop(pass);
            }
            if first_reader == transmissive_phase.items.len() {
                if let Some(copy) = late_copy {
                    copy_scene_for_transmission(&mut ctx, target, copy, physical_target_size, extracted_view, resolution_override);
                }
                return;
            }
            let transmission =
                transmission.expect("`ViewTransmissionTexture` should exist at this point");

            // `transmissive_phase.items` are depth sorted, so we split them into N = `steps`
            // ranges, rendering them back-to-front in multiple steps, allowing multiple levels of transparency.
            // The last refractive step and ordinary transparency use the
            // same already-copied scene texture. On the audited single-sample
            // path, no new scene copy or resolve is scheduled between them.
            #[cfg(target_os = "ios")]
            let tail = world.get::<bevy_core_pipeline::PlatinumLateSpatial>(view_entity)
                .filter(|c| c.main_fusion_candidate() && !c.main_transparency_recorded()
                    && bevy_core_pipeline::core_3d::platinum_fusion_enabled()
                    && !transmission.late_copy_only && !target.resolve_deferred()
                    && depth.texture().sample_count() == 1 && target.sampled_main_texture().is_none()
                    && world.get::<bevy_core_pipeline::oit::OrderIndependentTransparencySettings>(view_entity).is_none()
                    && world.get::<bevy_core_pipeline::prepass::ViewPrepassTextures>(view_entity)
                        .is_some_and(|p| p.depth.is_some() && p.deferred.is_none()))
                .and_then(|c| world.get_resource::<ViewSortedRenderPhases<Transparent3d>>()
                    .and_then(|p| p.get(&extracted_view.retained_view_entity))
                    .filter(|p| !p.items.is_empty()).map(|p| (c, p)));
            for range in split_range(first_reader..transmissive_phase.items.len(), steps) {
                #[cfg(target_os = "ios")]
                let last_step = range.end == transmissive_phase.items.len();
                copy_scene_for_transmission(&mut ctx, target, transmission, physical_target_size, extracted_view, resolution_override);

                let mut render_pass = ctx.begin_tracked_render_pass(render_pass_descriptor.clone());
                let pass_span =
                    diagnostics.pass_span(&mut render_pass, "main_transmissive_pass_3d");

                // NVForever FSR integration (2026-11-05): the stepped transmission
                // path must use the same render viewport as the opaque pass.
                if let Some(viewport) =
                    Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
                {
                    render_pass.set_camera_viewport(&viewport);
                }

                if let Err(err) =
                    transmissive_phase.render_range(&mut render_pass, world, view_entity, range)
                {
                    error!("Error encountered while rendering the transmissive phase {err:?}");
                }

                #[cfg(target_os = "ios")]
                if last_step {
                    if let Some((contract, phase)) = tail {
                        // Match a fresh transparent pass, including tracking,
                        // viewport, scissor, blend constant and stencil ref.
                        let raw = render_pass.wgpu_pass();
                        raw.set_scissor_rect(0, 0, depth.texture().width(), depth.texture().height());
                        raw.set_blend_constant(bevy_render::render_resource::WgpuColor::TRANSPARENT);
                        raw.set_stencil_reference(0);
                        if let Some(viewport) = Viewport::from_viewport_and_override(
                            camera.viewport.as_ref(), resolution_override) {
                            render_pass.set_camera_viewport(&viewport);
                        } else {
                            render_pass.wgpu_pass().set_viewport(0.0, 0.0,
                                depth.texture().width() as f32, depth.texture().height() as f32, 0.0, 1.0);
                        }
                        if let Err(err) = phase.render(&mut render_pass, world, view_entity) {
                            error!("Error rendering the fused transmission-tail transparency {err:?}");
                        }
                        contract.mark_main_transparency_recorded();
                        bevy_core_pipeline::core_3d::platinum_note_fused_transparency();
                    }
                }
                pass_span.end(&mut render_pass);
            }
        } else {
            let mut render_pass = ctx.begin_tracked_render_pass(render_pass_descriptor);
            let pass_span = diagnostics.pass_span(&mut render_pass, "main_transmissive_pass_3d");

            if let Some(viewport) =
                Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
            {
                render_pass.set_camera_viewport(&viewport);
            }

            if let Err(err) = transmissive_phase.render(&mut render_pass, world, view_entity) {
                error!("Error encountered while rendering the transmissive phase {err:?}");
            }

            pass_span.end(&mut render_pass);
        }
    }
}

// Count copy commands and logical texels, not measured memory bandwidth.
static PLATINUM_COPY_REGION: [core::sync::atomic::AtomicU64; 3] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 3];
pub fn platinum_transmission_copy_region_totals() -> [u64; 3] {
    core::array::from_fn(|i| PLATINUM_COPY_REGION[i].load(core::sync::atomic::Ordering::Relaxed))
}

// Separate counters for full copies vs actual reduced late/real snapshots.
// [unproven, invalid rectangle, full-size rectangle, reduced late, reduced real, MSAA resolve].
static PLATINUM_COPY_CAUSES: [core::sync::atomic::AtomicU64; 6] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 6];
pub fn platinum_transmission_copy_causes() -> [u64; 6] {
    core::array::from_fn(|i| PLATINUM_COPY_CAUSES[i].load(core::sync::atomic::Ordering::Relaxed))
}

fn transmission_copy_region(full: bevy_math::UVec2, viewport: bevy_math::UVec4, proven: bool)
    -> (bevy_math::UVec2, bevy_math::UVec2, usize)
{
    use bevy_math::UVec2;
    // Preserve full-size texture coordinates. Copy the same source/destination
    // rectangle, with a one-texel guard on each available edge.
    if !proven { return (UVec2::ZERO, full, 0); }
    let (Some(end_x), Some(end_y)) = (viewport.x.checked_add(viewport.z), viewport.y.checked_add(viewport.w))
    else { return (UVec2::ZERO, full, 1); };
    if viewport.z == 0 || viewport.w == 0 || end_x > full.x || end_y > full.y {
        return (UVec2::ZERO, full, 1);
    }
    let origin = UVec2::new(viewport.x.saturating_sub(1), viewport.y.saturating_sub(1));
    let end = UVec2::new(end_x.saturating_add(1).min(full.x), end_y.saturating_add(1).min(full.y));
    let extent = end - origin;
    (origin, extent, if extent == full { 2 } else { 3 })
}

/// Use the same guarded copy rectangle for allocation and recording.
pub(crate) fn platinum_snapshot_extent(full: bevy_math::UVec2, viewport: bevy_math::UVec4, proof: bool) -> bevy_math::UVec2 {
    if !proof || viewport.x != 0 || viewport.y != 0 { return full; }
    let (origin, extent, _) = transmission_copy_region(full, viewport, true);
    debug_assert_eq!(origin, bevy_math::UVec2::ZERO);
    extent
}

/// Preserve the established resolve/copy semantics, without drawing an anchor.
fn copy_scene_for_transmission(
    ctx: &mut RenderContext,
    target: &ViewTarget,
    transmission: &ViewTransmissionTexture,
    physical_target_size: bevy_math::UVec2,
    view: &ExtractedView,
    resolution_override: Option<&MainPassResolutionOverride>,
) {
    if target.resolve_deferred() {
        #[cfg(target_os = "ios")]
        PLATINUM_COPY_CAUSES[5].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let mut attachment = target.get_color_attachment();
        attachment.resolve_target = Some(&transmission.view);
        drop(ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("resolve_to_transmission_texture"),
            color_attachments: &[Some(attachment)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        }));
    } else {
        let (origin, extent, cause) = transmission_copy_region(physical_target_size,
            view.main_pass_viewport(resolution_override),
            cfg!(target_os = "ios") && transmission.platinum_viewport_copy_safe
                && target.sampled_main_texture().is_none());
        if cfg!(target_os = "ios") {
            use core::sync::atomic::Ordering::Relaxed;
            let reduced = extent != physical_target_size;
            PLATINUM_COPY_REGION[usize::from(reduced)].fetch_add(1, Relaxed);
            PLATINUM_COPY_CAUSES[if cause == 3 && !transmission.late_copy_only { 4 } else { cause }]
                .fetch_add(1, Relaxed);
            let area = |size: bevy_math::UVec2| u64::from(size.x) * u64::from(size.y);
            PLATINUM_COPY_REGION[2].fetch_add(area(physical_target_size).saturating_sub(area(extent)), Relaxed);
        }
        let origin = Origin3d { x: origin.x, y: origin.y, z: 0 };
        let mut source = target.main_texture().as_image_copy();
        let mut destination = transmission.texture.as_image_copy();
        source.origin = origin;
        destination.origin = origin;
        ctx.command_encoder().copy_texture_to_texture(source, destination, extent.to_extents());
    }
}

/// Splits a [`Range`] into at most `max_num_splits` sub-ranges without overlaps
///
/// Properly takes into account remainders of inexact divisions (by adding extra
/// elements to the initial sub-ranges as needed)
fn split_range(range: Range<usize>, max_num_splits: usize) -> impl Iterator<Item = Range<usize>> {
    let len = range.end - range.start;
    assert!(len > 0, "to be split, a range must not be empty");
    assert!(max_num_splits > 0, "max_num_splits must be at least 1");
    let num_splits = max_num_splits.min(len);
    let step = len / num_splits;
    let mut rem = len % num_splits;
    let mut start = range.start;

    (0..num_splits).map(move |_| {
        let extra = if rem > 0 {
            rem -= 1;
            1
        } else {
            0
        };
        let end = (start + step + extra).min(range.end);
        let result = start..end;
        start = end;
        result
    })
}

#[cfg(test)]
mod platinum_copy_region_tests {
    use super::{transmission_copy_region, platinum_snapshot_extent};
    use bevy_math::{UVec2, UVec4};
    #[test]
    fn compact_snapshot_requires_proof_and_zero_origin() {
        let full = UVec2::new(1434, 660);
        let active = UVec4::new(0, 0, 956, 440);
        assert_eq!(platinum_snapshot_extent(full, active, true), UVec2::new(957, 441));
        assert_eq!(platinum_snapshot_extent(full, active, false), full);
        assert_eq!(platinum_snapshot_extent(full, UVec4::new(1, 0, 956, 440), true), full);
        assert_eq!(platinum_snapshot_extent(full, UVec4::new(0, 0, 1435, 660), true), full);
    }

    #[test]
    fn only_proven_valid_viewports_reduce_copy_area() {
        let full = UVec2::new(1434,660);
        let active = UVec4::new(0,0,956,440);
        assert_eq!(transmission_copy_region(full,active,true),(UVec2::ZERO,UVec2::new(957,441),3));
        assert_eq!(transmission_copy_region(full,active,false),(UVec2::ZERO,full,0));
        assert_eq!(transmission_copy_region(full,UVec4::new(20,30,956,440),true),(UVec2::new(19,29),UVec2::new(958,442),3));
        assert_eq!(transmission_copy_region(full,UVec4::new(0,0,0,440),true),(UVec2::ZERO,full,1));
        assert_eq!(transmission_copy_region(full,UVec4::new(0,0,1435,660),true),(UVec2::ZERO,full,1));
        assert_eq!(transmission_copy_region(full,UVec4::new(u32::MAX,0,1,440),true),(UVec2::ZERO,full,1));
        assert_eq!(transmission_copy_region(full,UVec4::new(0,0,1434,660),true),(UVec2::ZERO,full,2));
    }
}
