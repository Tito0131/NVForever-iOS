use bevy_core_pipeline::core_3d::{AlphaMask3d, Opaque3d, Transparent3d};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_image::ToExtents;
use bevy_platform::collections::HashMap;
use bevy_render::{
    erased_render_asset::ErasedRenderAssets,
    camera::ExtractedCamera,
    render_phase::{ViewBinnedRenderPhases, ViewSortedRenderPhases},
    render_resource::{
        FilterMode, Sampler, SamplerDescriptor, Texture, TextureDescriptor, TextureDimension,
        TextureUsages, TextureView,
    },
    renderer::RenderDevice,
    texture::TextureCache,
    view::{ExtractedView, Msaa},
};

use crate::{PreparedMaterial, RenderMaterialInstances, ScreenSpaceTransmission, Transmissive3d};

#[derive(Component)]
pub struct ViewTransmissionTexture {
    pub texture: Texture,
    pub view: TextureView,
    pub sampler: Sampler,
    /// A transparent shader needs the opaque copy but no transmissive item reads it.
    pub late_copy_only: bool,
    /// Every scene-color reader in this view has an audited viewport-clamped shader.
    pub platinum_viewport_copy_safe: bool,
}

// These counts are per view, not GPU execution timings.
static COPY_PLAN: [core::sync::atomic::AtomicU64; 3] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 3];
pub fn platinum_transmission_totals() -> [u64; 3] {
    core::array::from_fn(|i| COPY_PLAN[i].load(core::sync::atomic::Ordering::Relaxed))
}

// First blocking reader per view, not a count of transparent draws.
static LATE_READER_REASON: [core::sync::atomic::AtomicU64; 4] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 4];
pub fn platinum_late_reader_totals() -> [u64; 4] {
    core::array::from_fn(|i| LATE_READER_REASON[i].load(core::sync::atomic::Ordering::Relaxed))
}

// Logical backing footprint per admitted view, not unique allocations or measured bandwidth.
static COMPACT_SNAPSHOTS: [core::sync::atomic::AtomicU64; 2] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 2];
pub fn platinum_compact_snapshot_totals() -> [u64; 2] {
    core::array::from_fn(|i| COMPACT_SNAPSHOTS[i].load(core::sync::atomic::Ordering::Relaxed))
}

fn copy_plan(steps: usize, real_reader: bool, late_reader: bool) -> (bool, bool) {
    (steps > 0 && (real_reader || late_reader), steps > 0 && !real_reader && late_reader)
}

pub fn prepare_core_3d_transmission_textures(
    mut commands: Commands,
    mut texture_cache: ResMut<TextureCache>,
    render_device: Res<RenderDevice>,
    #[cfg(target_os = "ios")] mut shared_sampler: Local<Option<Sampler>>,
    opaque_3d_phases: Res<ViewBinnedRenderPhases<Opaque3d>>,
    alpha_mask_3d_phases: Res<ViewBinnedRenderPhases<AlphaMask3d>>,
    transmissive_3d_phases: Res<ViewSortedRenderPhases<Transmissive3d>>,
    transparent_3d_phases: Res<ViewSortedRenderPhases<Transparent3d>>,
    render_materials: Res<ErasedRenderAssets<PreparedMaterial>>,
    render_material_instances: Res<RenderMaterialInstances>,
    views_3d: Query<(
        Entity,
        &ExtractedCamera,
        &ScreenSpaceTransmission,
        &ExtractedView,
        Option<&ViewTransmissionTexture>,
        Option<&bevy_camera::MainPassResolutionOverride>,
        &Msaa,
    )>,
) {
    let mut textures = <HashMap<_, _>>::default();
    let demand_enabled = crate::platinum_demand_transmission_enabled();
    for (entity, camera, transmission, view, old, resolution_override, msaa) in &views_3d {
        if !opaque_3d_phases.contains_key(&view.retained_view_entity)
            || !alpha_mask_3d_phases.contains_key(&view.retained_view_entity)
            || !transparent_3d_phases.contains_key(&view.retained_view_entity)
        {
            continue;
        };

        let Some(transmissive_3d_phase) = transmissive_3d_phases.get(&view.retained_view_entity)
        else {
            continue;
        };

        let Some(physical_target_size) = camera.physical_target_size else {
            continue;
        };

        // Sorted before PrepareResources: items reading the copy follow those contributing to it.
        let real_reader = transmissive_3d_phase.items.last().is_some_and(|(_, item)| !item.before_copy);
        // Use the actual retained phase, not just newly queued meshes. A missing
        // material is conservatively a reader. No second whole-scene visibility scan.
        let mut late_reader = false;
        let mut viewport_copy_safe = true;
        let mut compact_safe = true;
        let mut blocker = 0usize;
        if demand_enabled && transmission.steps > 0 && !real_reader {
            if let Some(phase) = transparent_3d_phases.get(&view.retained_view_entity) {
                for item in phase.items.values() {
                    let (reason, safe, compact) = match render_material_instances.instances.get(&item.entity.1) {
                        None => (2, false, false),
                        Some(instance) => match render_materials.get(instance.asset_id) {
                            None => (3, false, false),
                            Some(material) if material.reads_transmission_in_transparent_pass =>
                                (1, material.platinum_late_transmission_viewport_safe, material.platinum_compact_transmission_safe),
                            Some(_) => continue,
                        },
                    };
                    late_reader = true;
                    if blocker == 0 || !safe { blocker = reason; }
                    viewport_copy_safe &= safe;
                    compact_safe &= compact;
                    // Once a full copy is necessary, later items cannot make it smaller.
                    if !viewport_copy_safe { break; }
                }
                LATE_READER_REASON[blocker].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }
        }
        // A real reader's snapshot may also be used by the late transparent
        // phase, including after the final stepped copy. Prove *all* consumers.
        // Avoid the extra material walk when the active viewport is already
        // full size or when this is the normal desktop path.
        let viewport = view.main_pass_viewport(resolution_override);
        let real_copy_safe = demand_enabled && real_reader && transmission.steps > 0
            && (viewport.x != 0 || viewport.y != 0 || viewport.z < physical_target_size.x
                || viewport.w < physical_target_size.y)
            && transmissive_3d_phase.items.values().filter(|item| !item.before_copy).all(|item| {
                render_material_instances.instances.get(&item.entity.1)
                    .and_then(|instance| render_materials.get(instance.asset_id))
                    .is_some_and(|material| material.platinum_real_transmission_viewport_safe)
            })
            && transparent_3d_phases.get(&view.retained_view_entity).is_some_and(|phase| {
                phase.items.values().all(|item| {
                    render_material_instances.instances.get(&item.entity.1)
                        .and_then(|instance| render_materials.get(instance.asset_id))
                        .is_some_and(|material| !material.reads_transmission_in_transparent_pass
                            || material.platinum_late_transmission_viewport_safe)
                })
            });
        let (needed, late_copy_only) = copy_plan(transmission.steps, real_reader, late_reader);
        if demand_enabled {
            let slot = if !needed { 0 } else if late_copy_only { 1 } else { 2 };
            COPY_PLAN[slot].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        if !needed {
            // Drop the previous frame's stale component, so a reused view
            // cannot accidentally keep requesting a scene copy.
            if demand_enabled && old.is_some() {
                commands.entity(entity).remove::<ViewTransmissionTexture>();
            }
            continue;
        }

        let copy_safe = (late_copy_only && viewport_copy_safe) || real_copy_safe;
        // Do not resize the actual scene or alter texture coordinates. Compact
        // backing is legal only for a single-sample zero-origin viewport and
        // a stronger, explicit pixel-coordinate proof for every reader.
        let compact_proof = cfg!(target_os = "ios") && copy_safe && msaa.samples() == 1
            && viewport.x == 0 && viewport.y == 0
            && (if late_copy_only { compact_safe } else {
                transmissive_3d_phase.items.values().filter(|item| !item.before_copy).all(|item| {
                    render_material_instances.instances.get(&item.entity.1)
                        .and_then(|instance| render_materials.get(instance.asset_id))
                        .is_some_and(|material| material.platinum_compact_transmission_safe)
                }) && transparent_3d_phases.get(&view.retained_view_entity).is_some_and(|phase| {
                    phase.items.values().all(|item| {
                        render_material_instances.instances.get(&item.entity.1)
                            .and_then(|instance| render_materials.get(instance.asset_id))
                            .is_some_and(|material| !material.reads_transmission_in_transparent_pass
                                || material.platinum_compact_transmission_safe)
                    })
                })
            });
        let snapshot_size = super::node::platinum_snapshot_extent(physical_target_size, viewport, compact_proof);
        if snapshot_size != physical_target_size {
            COMPACT_SNAPSHOTS[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let area = |v: bevy_math::UVec2| u64::from(v.x) * u64::from(v.y);
            COMPACT_SNAPSHOTS[1].fetch_add(area(physical_target_size) - area(snapshot_size), core::sync::atomic::Ordering::Relaxed);
        }
        let cached_texture = textures
            .entry((camera.target.clone(), snapshot_size, view.target_format))
            .or_insert_with(|| {
                // NVForever one resolve: RENDER_ATTACHMENT, so the multisampled main
                // texture can be resolved straight into it (node.rs).
                let usage = TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_DST
                    | TextureUsages::RENDER_ATTACHMENT;

                let descriptor = TextureDescriptor {
                    label: Some("view_transmission_texture"),
                    // The size of the transmission texture
                    size: snapshot_size.to_extents(),
                    mip_level_count: 1,
                    sample_count: 1, // No need for MSAA, as we'll only copy the main texture here
                    dimension: TextureDimension::D2,
                    format: view.target_format,
                    usage,
                    view_formats: &[],
                };

                texture_cache.get(&render_device, descriptor)
            })
            .clone();

        let create_sampler = || render_device.create_sampler(&SamplerDescriptor {
            label: Some("view_transmission_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        // Immutable descriptor shared by all transmission views. Stable sampler
        // identity also avoids invalidating dependent view bindings unnecessarily.
        #[cfg(target_os = "ios")]
        let sampler = shared_sampler.get_or_insert_with(create_sampler).clone();
        #[cfg(not(target_os = "ios"))]
        let sampler = create_sampler();

        // TextureCache.get above still reserves this texture for the current
        // frame. Do not dirty the component if the reserved handles and proof
        // are identical, which would only force another ECS publication.
        #[cfg(target_os = "ios")]
        if old.is_some_and(|old| old.texture.id() == cached_texture.texture.id()
            && old.view.id() == cached_texture.default_view.id()
            && old.sampler.id() == sampler.id()
            && old.late_copy_only == late_copy_only
            && old.platinum_viewport_copy_safe == copy_safe) {
            continue;
        }
        commands.entity(entity).insert(ViewTransmissionTexture {
            texture: cached_texture.texture,
            view: cached_texture.default_view,
            sampler,
            late_copy_only,
            platinum_viewport_copy_safe: copy_safe,
        });
    }
}

#[cfg(test)]
mod demand_tests {
    use super::*;
    #[test]
    fn copies_only_when_the_current_view_has_a_reader() {
        assert_eq!(copy_plan(1, false, false), (false, false));
        assert_eq!(copy_plan(1, false, true), (true, true));
        assert_eq!(copy_plan(1, true, false), (true, false));
        assert_eq!(copy_plan(1, true, true), (true, false));
        assert_eq!(copy_plan(0, true, true), (false, false));
    }
}
