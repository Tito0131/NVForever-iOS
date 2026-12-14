//! The core rendering pipelines schedules. These schedules define the "default" render graph
//! for 2D and 3D rendering in Bevy.
//!
//! Rendering in Bevy is "camera driven", meaning that for each camera in the world, its
//! associated rendering schedule is executed. This allows different cameras to have different
//! rendering pipelines, for example a 3D camera with post-processing effects and a 2D camera
//! with a simple clear and sprite rendering.
//!
//! The [`camera_driver`] system is responsible for iterating over all cameras in the world
//! and executing their associated schedules. In this way, the schedule for each camera is a
//! sub-schedule or sub-graph of the root render graph schedule.
use core::fmt::{self, Display, Formatter};

use bevy_camera::{ClearColor, NormalizedRenderTarget};
use bevy_ecs::{
    entity::EntityHashSet,
    prelude::*,
    schedule::{InternedScheduleLabel, IntoScheduleConfigs, Schedule, ScheduleLabel, SystemSet},
    system::SystemState,
};
#[cfg(feature = "trace")]
use bevy_log::info_span;
use bevy_reflect::Reflect;
use bevy_render::{
    camera::{ExtractedCamera, SortedCameras},
    diagnostic::{DiagnosticsRecorder, RecordDiagnostics},
    render_resource::{
        CommandEncoderDescriptor, LoadOp, Operations, RenderPassColorAttachment,
        RenderPassDescriptor, StoreOp,
    },
    renderer::{CurrentView, PendingCommandBuffers, RenderDevice, RenderQueue},
    sync_world::MainEntity,
    view::ExtractedWindow,
};

/// Schedule label for the Core 3D rendering pipeline.
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Core3d;

/// System sets for the Core 3D rendering pipeline, defining the main stages of rendering.
/// These stages include and run in the following order:
/// - `Prepass`: Initial rendering operations, such as depth pre-pass.
/// - `MainPass`: The primary rendering operations, including drawing opaque and transparent objects.
/// - `EarlyPostProcess`: Initial post processing effects.
/// - `PostProcess`: Final rendering operations, such as post-processing effects.
///
/// Additional systems can be added to these sets to customize the rendering pipeline, or additional
/// sets can be created relative to these core sets.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum Core3dSystems {
    Prepass,
    MainPass,
    EarlyPostProcess,
    PostProcess,
}

impl Core3d {
    pub fn base_schedule() -> Schedule {
        use bevy_ecs::schedule::ScheduleBuildSettings;
        use Core3dSystems::*;

        let mut schedule = Schedule::new(Self);

        #[cfg(target_os = "ios")]
        if bevy_render::renderer::platinum_shared_camera_enabled() {
            schedule.set_executor(bevy_ecs::schedule::SingleThreadedExecutor::new());
        }

        schedule.set_build_settings(ScheduleBuildSettings {
            auto_insert_apply_deferred: false,
            ..Default::default()
        });

        schedule.configure_sets((Prepass, MainPass, EarlyPostProcess, PostProcess).chain_weak());

        schedule
    }
}

/// Schedule label for the Core 2D rendering pipeline.
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Core2d;

/// System sets for the Core 2D rendering pipeline, defining the main stages of rendering.
/// These stages include and run in the following order:
/// - `Prepass`: Initial rendering operations, such as depth pre-pass.
/// - `MainPass`: The primary rendering operations, including drawing 2D sprites and meshes.
/// - `EarlyPostProcess`: Initial post processing effects.
/// - `PostProcess`: Final rendering operations, such as post-processing effects.
///
/// Additional systems can be added to these sets to customize the rendering pipeline, or additional
/// sets can be created relative to these core sets.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum Core2dSystems {
    Prepass,
    MainPass,
    EarlyPostProcess,
    PostProcess,
}

impl Core2d {
    pub fn base_schedule() -> Schedule {
        use bevy_ecs::schedule::ScheduleBuildSettings;
        use Core2dSystems::*;

        let mut schedule = Schedule::new(Self);

        #[cfg(target_os = "ios")]
        if bevy_render::renderer::platinum_shared_camera_enabled() {
            schedule.set_executor(bevy_ecs::schedule::SingleThreadedExecutor::new());
        }

        schedule.set_build_settings(ScheduleBuildSettings {
            auto_insert_apply_deferred: false,
            ..Default::default()
        });

        schedule.configure_sets((Prepass, MainPass, EarlyPostProcess, PostProcess).chain_weak());

        schedule
    }
}

/// Holds the entity of windows that are a render target for a camera
#[derive(Resource)]
struct CameraWindows(EntityHashSet);

/// A render-world marker component for a view that corresponds to neither a
/// camera nor a camera-associated shadow map.
///
/// This is used for point light and spot light shadow maps, since these aren't
/// associated with views.
#[derive(Clone, Copy, Component, Debug, Reflect)]
#[reflect(Clone, Component)]
#[reflect(from_reflect = false)]
pub struct RootNonCameraView(#[reflect(ignore)] pub InternedScheduleLabel);

/// NVForever hosted shadow views (2026-11-25, engine/vendor/README.md "hosted shadow
/// views"): a [`RootNonCameraView`] that a camera's schedule draws this frame, so
/// [`camera_driver`] does not run a schedule for it. `bevy_pbr` sets it on the point and
/// spot lights' shadow views while the game holds their maps (light.rs
/// `nvf_host_shadow_views`); nothing else does.
#[derive(Clone, Copy, Component, Debug, Default)]
pub struct NvfHostedView;

/// The default entry point for camera driven rendering added to the root [`bevy_render::renderer::RenderGraph`]
/// schedule. This system iterates over all cameras in the world, executing their associated
/// rendering schedules defined by the [`bevy_render::camera::CameraRenderGraph`] component.
///
/// After executing all camera schedules, it submits any pending command buffers to the GPU
/// and clears any swap chains that were not covered by a camera. Users can order any additional
/// operations (e.g. one-off compute passes) before or after this system in the root render
/// graph schedule.
pub fn camera_driver(
    world: &mut World,
    state: &mut SystemState<Query<(MainEntity, &ExtractedWindow)>>,
) {
    // Gather up all cameras and auxiliary views not associated with a camera.
    let root_views: Vec<_> = {
        // NVForever hosted shadow views: not those a camera's schedule draws.
        let mut auxiliary_views =
            world.query_filtered::<Entity, (With<RootNonCameraView>, Without<NvfHostedView>)>();
        let sorted = world.resource::<SortedCameras>();
        auxiliary_views
            .iter(world)
            .map(RootView::Auxiliary)
            .chain(sorted.0.iter().map(|c| RootView::Camera {
                entity: c.entity,
                order: c.order,
            }))
            .collect()
    };

    let mut camera_windows = EntityHashSet::default();

    let diagnostics_enabled = world.contains_resource::<DiagnosticsRecorder>();
    let mut reached_root_camera = false;
    #[cfg(target_os = "ios")]
    let cpu_auxiliary_span = world.get_resource::<DiagnosticsRecorder>()
        .and_then(|recorder| recorder.platinum_begin_cpu_span("auxiliary_views".into()));
    #[cfg(not(target_os = "ios"))]
    let cpu_auxiliary_span: Option<u64> = None;
    if diagnostics_enabled && cpu_auxiliary_span.is_none() {
        let device = world.resource::<RenderDevice>().clone();
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("camera_driver_diagnostic_span"),
        });
        world
            .resource::<DiagnosticsRecorder>()
            .begin_time_span(&mut encoder, "auxiliary_views".into());
        world
            .resource_mut::<PendingCommandBuffers>()
            .push_encoder(encoder, "camera_driver_span_begin");
    }
    let end_time_span = |world: &mut World| {
        #[cfg(target_os = "ios")]
        if let Some(id) = cpu_auxiliary_span {
            world.resource::<DiagnosticsRecorder>().platinum_end_cpu_span(id);
            return;
        }
        let device = world.resource::<RenderDevice>().clone();
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("camera_driver_diagnostic_span"),
        });
        world
            .resource::<DiagnosticsRecorder>()
            .end_time_span(&mut encoder);
        world
            .resource_mut::<PendingCommandBuffers>()
            .push_encoder(encoder, "camera_driver_span_end");
    };

    // The tail is local to this camera-driver invocation, never to a later frame.
    #[cfg(target_os = "ios")]
    world.resource_mut::<PendingCommandBuffers>().platinum_break_camera_chain();
    // wgpu records HAL draws at finish(), not when a render pass is
    // dropped. Finish any preceding root work before publishing receipts.
    #[cfg(target_os = "ios")]
    // Snapshot admission for this driver invocation. A fatal error may turn
    // the bridge off mid-camera, but outstanding receipts still need retirement.
    // Parked lanes can only reopen during the next begin_frame.
    let icb_camera_barrier = bevy_render::renderer::platinum_icb_camera_barrier_required();
    #[cfg(target_os = "ios")]
    if icb_camera_barrier {
        world.resource_mut::<PendingCommandBuffers>().platinum_finish_icb_camera();
        PLATINUM_ICB_CAMERA_BOUNDARIES[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(target_os = "ios")]
    let mut deferred_non_icb = false;
    for root_view in root_views {
        let mut run_schedule = true;
        let (schedule, view_entity);

        match root_view {
            RootView::Camera {
                entity: camera_entity,
                ..
            } => {
                if diagnostics_enabled && !reached_root_camera {
                    reached_root_camera = true;
                    end_time_span(world);
                }
                let Some(camera) = world.get::<ExtractedCamera>(camera_entity) else {
                    continue;
                };

                schedule = camera.schedule;
                let target = camera.target.clone();

                if let Some(NormalizedRenderTarget::Window(window_ref)) = &target {
                    let window_entity = window_ref.entity();

                    if let Ok(windows) = state.get(world)
                        && windows
                            .iter()
                            .find(|(e, _)| *e == window_entity)
                            .is_some_and(|(_, w)| w.physical_width > 0 && w.physical_height > 0)
                    {
                        camera_windows.insert(window_entity);
                    } else {
                        run_schedule = false;
                    }
                    // prepare_view_targets already removes a ViewTarget when
                    // there is no output attachment and the camera clears it.
                    // Avoid running even mesh preparation for such a view.
                    // Preserve cameras with actual targets, including screenshot
                    // overrides, deferred output, and intermediate cameras.
                    #[cfg(target_os = "ios")]
                    if run_schedule
                        && world.get::<bevy_render::view::ViewTarget>(camera_entity).is_none()
                        && state.get(world).is_ok_and(|windows| windows.iter()
                            .find(|(e, _)| *e == window_entity)
                            .is_some_and(|(_, w)| w.swap_chain_texture_view.is_none()))
                    {
                        run_schedule = false;
                        PLATINUM_MISSING_TARGET_SKIPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    }
                }

                view_entity = camera_entity;
            }

            RootView::Auxiliary(auxiliary_view_entity) => {
                let Some(root_view) = world.get::<RootNonCameraView>(auxiliary_view_entity) else {
                    continue;
                };

                view_entity = auxiliary_view_entity;
                schedule = root_view.0;
            }
        }

        if run_schedule {
            #[cfg(target_os = "ios")]
            let non_icb_camera = matches!(&root_view, RootView::Camera { .. })
                && schedule == Core2d.intern();
            // A deferred 2D chain must never cross a potential ICB producer.
            // Keep the original finish/receipt ordering for all 3D and custom
            // schedules, including any fatal suspension during a camera.
            #[cfg(target_os = "ios")]
            if icb_camera_barrier && deferred_non_icb && !non_icb_camera {
                world.resource_mut::<PendingCommandBuffers>().platinum_finish_icb_camera();
                PLATINUM_ICB_CAMERA_BOUNDARIES[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                deferred_non_icb = false;
            }
            world.insert_resource(CurrentView(view_entity));

            #[cfg(feature = "trace")]
            let _span =
                bevy_log::info_span!("camera_schedule", camera = root_view.to_string()).entered();

            // Only the two audited camera schedules are configured for
            // ordered shared recording. Custom/auxiliary schedules keep
            // the original deferred recording path.
            #[cfg(target_os = "ios")]
            if bevy_render::renderer::platinum_shared_camera_enabled()
                && matches!(&root_view, RootView::Camera { .. })
                && (schedule == Core3d.intern() || schedule == Core2d.intern())
            {
                if non_icb_camera {
                    bevy_render::renderer::platinum_record_camera_non_icb(world, schedule);
                } else {
                    bevy_render::renderer::platinum_record_camera(world, schedule);
                }
            } else {
                // Custom/auxiliary schedules may record directly or submit
                // independently. Never reclaim a camera tail across them.
                world.resource_mut::<PendingCommandBuffers>().platinum_break_camera_chain();
                world.run_schedule(schedule);
                world.resource_mut::<PendingCommandBuffers>().platinum_break_camera_chain();
            }
            #[cfg(not(target_os = "ios"))]
            world.run_schedule(schedule);
            // Distinct early/late/main receipts can coexist within a camera,
            // but the next view may reuse the same indirect buffer and range.
            // Encode this camera's draws now, without submitting the queue.
            #[cfg(target_os = "ios")]
            if icb_camera_barrier && !non_icb_camera {
                world.resource_mut::<PendingCommandBuffers>().platinum_finish_icb_camera();
                bevy_render::renderer::platinum_icb_end_camera(world.resource::<RenderDevice>());
                PLATINUM_ICB_CAMERA_BOUNDARIES[1].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            } else {
                deferred_non_icb |= icb_camera_barrier && non_icb_camera;
                PLATINUM_ICB_CAMERA_BOUNDARIES[2].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    #[cfg(target_os = "ios")]
    world.resource_mut::<PendingCommandBuffers>().platinum_break_camera_chain();
    if diagnostics_enabled && !reached_root_camera {
        end_time_span(world);
    }

    world.remove_resource::<CurrentView>();

    world.insert_resource(CameraWindows(camera_windows));
}

#[cfg(target_os = "ios")]
static PLATINUM_MISSING_TARGET_SKIPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "ios")]
static PLATINUM_ICB_CAMERA_BOUNDARIES: [core::sync::atomic::AtomicU64; 3] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 3];

#[cfg(target_os = "ios")]
pub fn platinum_icb_camera_boundary_totals() -> [u64; 3] {
    core::array::from_fn(|i| PLATINUM_ICB_CAMERA_BOUNDARIES[i].load(core::sync::atomic::Ordering::Relaxed))
}

#[cfg(target_os = "ios")]
pub fn platinum_missing_target_skips() -> u64 {
    PLATINUM_MISSING_TARGET_SKIPS.load(core::sync::atomic::Ordering::Relaxed)
}

/// A view not associated with any other camera.
enum RootView {
    /// A camera.
    Camera { entity: Entity, order: isize },

    /// An auxiliary view not associated with a camera.
    ///
    /// This is currently used for point and spot light shadow maps.
    Auxiliary(Entity),
}

impl Display for RootView {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match *self {
            RootView::Camera { entity, order } => write!(f, "Camera {} ({:?})", order, entity),
            RootView::Auxiliary(entity) => write!(f, "Auxiliary View {:?}", entity),
        }
    }
}

pub(crate) fn submit_pending_command_buffers(
    world: &mut World,
    state: &mut SystemState<(ResMut<PendingCommandBuffers>, Res<RenderQueue>)>,
) {
    let (mut pending, queue) = state.get_mut(world).unwrap();
    #[cfg(feature = "trace")]
    let buffer_count = pending.len();
    let mut buffers = pending.finish().peekable();

    if buffers.peek().is_some() {
        #[cfg(feature = "trace")]
        let _span = info_span!("queue_submit", count = buffer_count).entered();
        #[cfg(target_os = "ios")]
        bevy_render::renderer::platinum_profile_graph_submit(|| queue.submit(buffers));
        #[cfg(not(target_os = "ios"))]
        queue.submit(buffers);
    }
}

pub(crate) fn handle_uncovered_swap_chains(world: &mut World) {
    let windows_to_clear: Vec<_> = {
        let clear_color = world.resource::<ClearColor>().0.to_linear();
        let Some(camera_windows) = world.remove_resource::<CameraWindows>() else {
            return;
        };

        world
            .query::<(MainEntity, &ExtractedWindow)>()
            .iter(world)
            .filter_map(|(window_entity, window)| {
                if camera_windows.0.contains(&window_entity.entity()) {
                    return None;
                }
                let swap_chain_texture = window.swap_chain_texture_view.as_ref()?;
                Some((swap_chain_texture.clone(), clear_color))
            })
            .collect()
    };

    if windows_to_clear.is_empty() {
        return;
    }

    let render_device = world.resource::<RenderDevice>();
    #[cfg(not(target_os = "ios"))]
    let render_queue = world.resource::<RenderQueue>();

    let mut encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("uncovered_swap_chain_clear"),
    });

    for (swap_chain_texture, clear_color) in &windows_to_clear {
        #[cfg(feature = "trace")]
        let _span = bevy_log::info_span!("no_camera_clear_pass").entered();

        let pass_descriptor = RenderPassDescriptor {
            label: Some("no_camera_clear_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: swap_chain_texture,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear((*clear_color).into()),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        };

        encoder.begin_render_pass(&pass_descriptor);
    }

    #[cfg(target_os = "ios")]
    {
        // This runs after all camera recording and diagnostic resolve, just
        // before graph submission. Append the clear in its original GPU order
        // instead of forcing another queue submission/fence.
        world.resource_mut::<PendingCommandBuffers>()
            .push_encoder(encoder, "uncovered_swap_chain_clear");
        PLATINUM_CLEAR_SUBMITS_MERGED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(not(target_os = "ios"))]
    render_queue.submit([encoder.finish()]);
}

#[cfg(target_os = "ios")]
static PLATINUM_CLEAR_SUBMITS_MERGED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_clear_submits_merged() -> u64 {
    PLATINUM_CLEAR_SUBMITS_MERGED.load(core::sync::atomic::Ordering::Relaxed)
}
