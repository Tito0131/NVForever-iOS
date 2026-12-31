#[cfg(feature = "raw_vulkan_init")]
pub mod raw_vulkan_init;
mod render_context;
mod render_device;
#[cfg(target_os = "ios")]
mod platinum_icb;
#[cfg(target_os = "ios")]
pub use platinum_icb::*;
mod wgpu_wrapper;

pub use render_context::{
    CurrentView, FlushCommands, PendingCommandBuffers, RenderContext, RenderContextState, ViewQuery,
};
pub use render_device::*;
#[cfg(target_os = "ios")]
pub use render_context::{platinum_batch_finish_totals, platinum_shared_camera_enabled,
    platinum_shared_camera_totals, platinum_record_camera, platinum_record_camera_non_icb, platinum_cross_camera_tails_reclaimed};

pub(crate) use wgpu_wrapper::wgpu_wrapper;

use crate::{
    settings::{RenderResources, WgpuSettings, WgpuSettingsPriority},
    sync_world::MainEntity,
    view::{screenshot::SubmitScreenshotCommandsState, ExtractedWindow, ViewTarget},
};
use bevy_camera::NormalizedRenderTarget;
use bevy_ecs::schedule::ScheduleLabel;
use bevy_ecs::{prelude::*, system::SystemState};
#[cfg(feature = "trace")]
use bevy_log::info_span;
use bevy_log::{debug, info, warn};
use bevy_render::camera::ExtractedCamera;
use bevy_window::RawHandleWrapperHolder;
use wgpu::{
    Adapter, AdapterInfo, Backends, DeviceType, ForceShaderModelToken, Instance, Queue,
    RequestAdapterOptions, Trace,
};

/// Schedule label for the root render graph schedule. This schedule runs once per frame
/// in the [`render_system`] system and is responsible for driving the entire rendering process.
///
/// The default bevy render graph is executed as follows:
/// ```ignore
/// RenderApp (App)
///   Render (Schedule)
///     RenderSystems::Render (SystemSet)
///       render_system (System)
///         RenderGraph (Schedule)
///           camera_driver (System)
///             Core2d (Schedule)
///             Core3d (Schedule)
///             CUSTOM_PIPELINE (Schedule)
/// ```
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct RenderGraph;

impl RenderGraph {
    pub fn base_schedule() -> Schedule {
        let mut schedule = Schedule::new(Self);
        schedule.configure_sets(
            (
                RenderGraphSystems::Begin,
                RenderGraphSystems::Render,
                RenderGraphSystems::Submit,
                RenderGraphSystems::Finish,
            )
                .chain_weak(),
        );
        schedule
    }
}

/// System sets for the root [`RenderGraph`] schedule.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum RenderGraphSystems {
    /// Runs before rendering. Used for per-frame setup.
    Begin,
    /// The main rendering phase.
    Render,
    /// Submits pending command buffers generated during [`RenderGraphSystems::Render`]
    Submit,
    /// Runs after rendering and submit. Used for per-frame finalization.
    Finish,
}

#[cfg(target_os = "ios")]
static PLATINUM_EMPTY_FINALIZATIONS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_FULL_FINALIZATIONS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static PLATINUM_MERGED_FINALIZATIONS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_merged_finalizations() -> u64 {
    PLATINUM_MERGED_FINALIZATIONS.load(core::sync::atomic::Ordering::Relaxed)
}
#[cfg(target_os = "ios")]
fn flush_empty_finalization(queue: &RenderQueue) {
    PLATINUM_EMPTY_FINALIZATIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    // This call explicitly discards its result. Core can poll the existing
    // fence only when it proves there are no staged writes or external events.
    wgpu::hal::metal::platinum_with_idle_finalization(|| {
        wgpu::hal::metal::platinum_profile_submit(3, || {
            queue.submit(core::iter::empty::<wgpu::CommandBuffer>());
        });
    });
}
#[cfg(target_os = "ios")]
fn merge_late_flush_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_MERGE_LATE_FLUSH").as_deref() == Some(std::ffi::OsStr::new("1")))
}
/// Tag the actual graph submit from bevy_core_pipeline without a new dependency.
#[cfg(target_os = "ios")]
pub fn platinum_profile_graph_submit<T>(f: impl FnOnce() -> T) -> T {
    wgpu::hal::metal::platinum_profile_submit(1, f)
}

/// Counts empty queue flushes that avoided a dummy encoder, and finalizations with work.
#[cfg(target_os = "ios")]
pub fn platinum_finalization_totals() -> (u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (PLATINUM_EMPTY_FINALIZATIONS.load(Relaxed), PLATINUM_FULL_FINALIZATIONS.load(Relaxed))
}

/// The main render system that drives the rendering process. This system runs the [`RenderGraph`]
/// schedule, runs any finalization commands like screenshot captures and GPU readbacks, and
/// calls present on swap chains that need to be presented.
pub fn render_system(
    world: &mut World,
    present_state: &mut SystemState<(
        Query<(&ViewTarget, &ExtractedCamera)>,
        Query<(MainEntity, &mut ExtractedWindow, Option<&crate::view::SurfaceData>)>,
        Res<RenderQueue>,
        Res<RenderDevice>,
    )>,
    screenshot_state: &mut SystemState<SubmitScreenshotCommandsState>,
) {
    #[cfg(feature = "trace")]
    let _span = info_span!("main_render_schedule").entered();
    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(23, format_args!("Bevy first render system entered"));

    // A stand-in is a render attachment + copy source, never a sampled
    // texture. Independent offscreen cameras do not write this window.
    // Admit one window-output camera only, with no known readback consumer.
    // The final node additionally checks exact attachment identity and
    // full replacement (no viewport/blending). Multiple window writers
    // retain normal composition and the copy path.
    #[cfg(target_os = "ios")]
    if crate::view::window::platinum_late_direct_enabled() {
        let allowed = !crate::view::screenshot::has_pending_screenshots(world)
            && !crate::gpu_readback::has_pending_readbacks(world);
        let (mut output_writers, mut writer) = (0usize, None);
        for sorted in &world.resource::<crate::camera::SortedCameras>().0 {
            // SortedCameras already carries the normalized target. Avoid
            // repeating the ECS lookup for each camera on every frame.
            if let Some(NormalizedRenderTarget::Window(target)) = &sorted.target {
                output_writers += 1;
                writer = Some(target.entity());
            }
        }
        if let Ok((_, mut windows, _, _)) = present_state.get_mut(world) {
            let one_window = windows.iter().count() == 1;
            for (entity, mut window, surface) in &mut windows {
                let eligible = allowed && one_window && output_writers == 1
                    && writer.is_some_and(|writer| writer == entity) && surface.is_some() && window.late_copy_ready();
                window.platinum_allow_late_direct(eligible);
            }
        }
    }
    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_profile_submit(1, || world.run_schedule(RenderGraph));
    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(24, format_args!("Bevy first render graph returned"));

    // Recheck consumers after graph execution. If a late output draw
    // needs materialization, record it in the readback encoder below,
    // immediately before the readback commands, not in a separate submit.
    #[cfg(target_os = "ios")]
    let needs_readback = crate::view::screenshot::has_pending_screenshots(world)
        || crate::gpu_readback::has_pending_readbacks(world);
    #[cfg(not(target_os = "ios"))]
    world.run_schedule(RenderGraph);

    #[cfg(target_os = "ios")]
    let mut pending_empty_flush = false;
    #[cfg(target_os = "ios")]
    let can_merge_late = crate::view::window::late_drawable_requested()
        && merge_late_flush_enabled() && present_state.get_mut(world).is_ok_and(|(_, windows, _, _)| {
        let mut windows = windows.iter();
        windows.next().is_some_and(|(_, window, surface)| surface.is_some() && window.late_copy_ready()) && windows.next().is_none()
    });
    {
        #[cfg(target_os = "ios")]
        {
            // Retain queue ordering, staged writes and callbacks even on
            // frames with no readback. Do not allocate a dummy encoder.
            if !needs_readback {
                if can_merge_late {
                    pending_empty_flush = true;
                } else {
                    flush_empty_finalization(world.resource::<RenderQueue>());
                }
            } else {
                wgpu::hal::metal::platinum_profile_submit(3, || {
                    PLATINUM_FULL_FINALIZATIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    let mut encoder = world.resource::<RenderDevice>().create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("platinum frame finalization"),
                    });
                    // Record the deferred output before any readback. The
                    // mutable window borrow ends before readback accesses
                    // the world. A missing job records no commands.
                    if crate::view::window::platinum_late_direct_enabled() {
                        if let Ok((_, mut windows, _, _)) = present_state.get_mut(world) {
                            for (_, mut window, _) in &mut windows {
                                window.platinum_materialize_late_blit(&mut encoder);
                            }
                        }
                    }
                    crate::view::screenshot::submit_screenshot_commands(world, screenshot_state, &mut encoder);
                    crate::gpu_readback::submit_readback_commands(world, &mut encoder);
                    world.resource::<RenderQueue>().submit([encoder.finish()]);
                });
            }
        }
        #[cfg(not(target_os = "ios"))]
        {
            let render_device = world.resource::<RenderDevice>();
            let render_queue = world.resource::<RenderQueue>();
            let mut encoder =
                render_device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    
            crate::view::screenshot::submit_screenshot_commands(world, screenshot_state, &mut encoder);
            crate::gpu_readback::submit_readback_commands(world, &mut encoder);
    
            render_queue.submit([encoder.finish()]);
        }
    }

    {
        #[cfg(feature = "trace")]
        let _span = info_span!("present_frames").entered();

        if let Ok((views, mut windows, render_queue, _render_device)) = present_state.get_mut(world) {
            for (window_entity, mut window, _surface) in &mut windows {
                let view_needs_present = views.iter().any(|(view_target, camera)| {
                    matches!(
                        camera.target,
                        Some(NormalizedRenderTarget::Window(w)) if w.entity() == window_entity
                    ) && view_target.needs_present()
                });

                if view_needs_present || window.needs_initial_present {
                    #[cfg(target_os = "ios")]
                    if let Some(surface) = _surface {
                        let was_pending = pending_empty_flush;
                        if window.present_late(surface,&_render_device,&render_queue,&mut pending_empty_flush) {
                            if was_pending && !pending_empty_flush {
                                PLATINUM_MERGED_FINALIZATIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                            }
                            continue;
                        }
                    }
                    #[cfg(target_os = "ios")]
                    if core::mem::take(&mut pending_empty_flush) {
                        flush_empty_finalization(&render_queue);
                    }
                    window.present(&render_queue);
                    window.needs_initial_present = false;
                }
            }
        }

        #[cfg(feature = "tracing-tracy")]
        bevy_log::event!(
            bevy_log::Level::INFO,
            message = "finished frame",
            tracy.frame_mark = true
        );
    }

    // A skipped presentation, drawable miss, resize or missing surface cannot
    // lose the queue flush. No readback or screenshot work is ever deferred.
    #[cfg(target_os = "ios")]
    if pending_empty_flush {
        flush_empty_finalization(world.resource::<RenderQueue>());
    }
    crate::view::screenshot::collect_screenshots(world);
    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(25, format_args!("Bevy render system finished first pass"));
}

wgpu_wrapper! {
    /// This queue is used to enqueue tasks for the GPU to execute asynchronously.
    #[derive(Resource, Clone)]
    pub struct RenderQueue(Queue);

    /// The handle to the physical device being used for rendering.
    /// See [`Adapter`] for more info.
    #[derive(Resource, Clone, Debug)]
    pub struct RenderAdapter(Adapter);

    /// The GPU instance is used to initialize the [`RenderQueue`] and [`RenderDevice`].
    #[derive(Resource, Clone)]
    pub struct RenderInstance(Instance);

    /// The [`AdapterInfo`] of the adapter in use by the renderer.
    #[derive(Resource, Clone)]
    pub struct RenderAdapterInfo(AdapterInfo);
}

const GPU_NOT_FOUND_ERROR_MESSAGE: &str = if cfg!(target_os = "linux") {
    "Unable to find a GPU! Make sure you have installed required drivers! For extra information, see: https://github.com/bevyengine/bevy/blob/latest/docs/linux_dependencies.md"
} else {
    "Unable to find a GPU! Make sure you have installed required drivers!"
};

#[cfg(not(target_family = "wasm"))]
async fn find_adapter_by_name(
    instance: &Instance,
    options: &WgpuSettings,
    compatible_surface: Option<&wgpu::Surface<'_>>,
    adapter_name: &str,
) -> Option<Adapter> {
    for adapter in instance
        .enumerate_adapters(options.backends.expect(
            "The `backends` field of `WgpuSettings` must be set to use a specific adapter.",
        ))
        .await
    {
        bevy_log::trace!("Checking adapter: {:?}", adapter.get_info());
        let info = adapter.get_info();
        if let Some(surface) = compatible_surface
            && !adapter.is_surface_supported(surface)
        {
            continue;
        }

        if info
            .name
            .to_lowercase()
            .contains(&adapter_name.to_lowercase())
        {
            return Some(adapter);
        }
    }
    None
}

/// Initializes the renderer by retrieving and preparing the GPU instance, device and queue
/// for the specified backend.
pub async fn initialize_renderer(
    backends: Backends,
    primary_window: Option<RawHandleWrapperHolder>,
    options: &WgpuSettings,
    #[cfg(feature = "raw_vulkan_init")]
    raw_vulkan_init_settings: raw_vulkan_init::RawVulkanInitSettings,
) -> RenderResources {
    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(26, format_args!("Bevy renderer initialization entered"));
    #[cfg(target_os = "ios")]
    if options.instance_flags.contains(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL) {
        wgpu::hal::metal::platinum_icb_suspend_for_indirect_validation();
    }
    #[cfg(target_os = "ios")]
    if options.instance_flags.contains(wgpu::InstanceFlags::DISCARD_HAL_LABELS) {
        wgpu::hal::metal::platinum_icb_suspend_for_missing_labels();
    }
    let instance_descriptor = wgpu::InstanceDescriptor {
        backends,
        flags: options.instance_flags,
        memory_budget_thresholds: options.instance_memory_budget_thresholds,
        display: None,
        backend_options: wgpu::BackendOptions {
            gl: wgpu::GlBackendOptions {
                gles_minor_version: options.gles3_minor_version,
                fence_behavior: wgpu::GlFenceBehavior::Normal,
                debug_fns: wgpu::GlDebugFns::Auto,
            },
            dx12: wgpu::Dx12BackendOptions {
                shader_compiler: options.dx12_shader_compiler.clone(),
                presentation_system: wgpu::wgt::Dx12SwapchainKind::from_env().unwrap_or_default(),
                latency_waitable_object: wgpu::wgt::Dx12UseFrameLatencyWaitableObject::from_env()
                    .unwrap_or_default(),
                force_shader_model: ForceShaderModelToken::default(),
                agility_sdk: None,
            },
            noop: wgpu::NoopBackendOptions {
                enable: false,
                ..Default::default()
            },
        },
    };

    #[cfg(not(feature = "raw_vulkan_init"))]
    let instance = Instance::new(instance_descriptor);
    #[cfg(feature = "raw_vulkan_init")]
    let mut additional_vulkan_features = raw_vulkan_init::AdditionalVulkanFeatures::default();
    // NVForever (2026-11-09): the raw Vulkan instance only when the backends include Vulkan;
    // otherwise `Instance::new`, as without the feature, so `WGPU_BACKEND=dx12` or `gl` is
    // honoured. Upstream creates the raw Vulkan instance whatever the backends say.
    #[cfg(feature = "raw_vulkan_init")]
    let instance = if backends.contains(Backends::VULKAN) {
        raw_vulkan_init::create_raw_vulkan_instance(
            instance_descriptor,
            &raw_vulkan_init_settings,
            &mut additional_vulkan_features,
        )
    } else {
        Instance::new(instance_descriptor)
    };

    let surface = primary_window.and_then(|wrapper| {
        let maybe_handle = wrapper
            .0
            .lock()
            .expect("Couldn't get the window handle in time for renderer initialization");
        if let Some(wrapper) = maybe_handle.as_ref() {
            // SAFETY: Plugins should be set up on the main thread.
            let handle = unsafe { wrapper.get_handle() };
            Some(
                instance
                    .create_surface(handle)
                    .expect("Failed to create wgpu surface"),
            )
        } else {
            None
        }
    });

    let force_fallback_adapter = std::env::var("WGPU_FORCE_FALLBACK_ADAPTER")
        .map_or(options.force_fallback_adapter, |v| {
            !(v.is_empty() || v == "0" || v == "false")
        });

    let desired_adapter_name = std::env::var("WGPU_ADAPTER_NAME")
        .as_deref()
        .map_or(options.adapter_name.clone(), |x| Some(x.to_lowercase()));

    let request_adapter_options = RequestAdapterOptions {
        power_preference: options.power_preference,
        compatible_surface: surface.as_ref(),
        force_fallback_adapter,
        apply_limit_buckets: false,
    };

    #[cfg(not(target_family = "wasm"))]
    let mut selected_adapter = if let Some(adapter_name) = desired_adapter_name {
        find_adapter_by_name(
            &instance,
            options,
            request_adapter_options.compatible_surface,
            &adapter_name,
        )
        .await
    } else {
        None
    };
    #[cfg(target_family = "wasm")]
    let mut selected_adapter = None;

    #[cfg(target_family = "wasm")]
    if desired_adapter_name.is_some() {
        warn!("Choosing an adapter is not supported on wasm.");
    }

    if selected_adapter.is_none() {
        debug!(
            "Searching for adapter with options: {:?}",
            request_adapter_options
        );
        selected_adapter = instance
            .request_adapter(&request_adapter_options)
            .await
            .ok();
    }

    let adapter = selected_adapter.expect(GPU_NOT_FOUND_ERROR_MESSAGE);
    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(27, format_args!("Bevy selected GPU adapter"));
    let adapter_info = adapter.get_info();
    info!("{:?}", adapter_info);

    if adapter_info.device_type == DeviceType::Cpu {
        warn!(
            "The selected adapter is using a driver that only supports software rendering. \
             This is likely to be very slow. See https://bevy.org/learn/errors/b0006/"
        );
    }

    // Maybe get features and limits based on what is supported by the adapter/backend
    let mut features = wgpu::Features::empty();
    let mut limits = options.limits.clone();
    if matches!(options.priority, WgpuSettingsPriority::Functionality) {
        features = adapter.features();
        if adapter_info.device_type == DeviceType::DiscreteGpu {
            // `MAPPABLE_PRIMARY_BUFFERS` can have a significant, negative performance impact for
            // discrete GPUs due to having to transfer data across the PCI-E bus and so it
            // should not be automatically enabled in this case. It is however beneficial for
            // integrated GPUs.
            features.remove(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        }

        limits = adapter.limits();
    }

    // Enforce the disabled features
    if let Some(disabled_features) = options.disabled_features {
        features.remove(disabled_features);
    }
    // NOTE: |= is used here to ensure that any explicitly-enabled features are respected.
    features |= options.features;

    // Enforce the limit constraints
    if let Some(constrained_limits) = options.constrained_limits.as_ref() {
        // NOTE: Respect the configured limits as an 'upper bound'. This means for 'max' limits, we
        // take the minimum of the calculated limits according to the adapter/backend and the
        // specified max_limits. For 'min' limits, take the maximum instead. This is intended to
        // err on the side of being conservative. We can't claim 'higher' limits that are supported
        // but we can constrain to 'lower' limits.
        limits = limits.or_worse_values_from(constrained_limits);
    }

    let device_descriptor = wgpu::DeviceDescriptor {
        label: options.device_label.as_ref().map(AsRef::as_ref),
        required_features: features,
        required_limits: limits,
        // SAFETY: TODO, see https://github.com/bevyengine/bevy/issues/22082
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        memory_hints: options.memory_hints.clone(),
        // See https://github.com/gfx-rs/wgpu/issues/5974
        trace: Trace::Off,
    };

    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(28, format_args!("Bevy requesting GPU logical device"));
    #[cfg(not(feature = "raw_vulkan_init"))]
    let (device, queue) = adapter.request_device(&device_descriptor).await.unwrap();

    #[cfg(feature = "raw_vulkan_init")]
    let (device, queue) = raw_vulkan_init::create_raw_device(
        &adapter,
        &device_descriptor,
        &raw_vulkan_init_settings,
        &mut additional_vulkan_features,
    )
    .await
    .unwrap();

    #[cfg(target_os = "ios")]
    wgpu::hal::metal::platinum_startup_trace(29, format_args!("Bevy GPU device and queue ready"));
    debug!("Configured wgpu adapter Limits: {:#?}", device.limits());
    debug!("Configured wgpu adapter Features: {:#?}", device.features());

    RenderResources(
        RenderDevice::from(device),
        RenderQueue::new(queue),
        RenderAdapterInfo::new(adapter_info),
        RenderAdapter::new(adapter),
        RenderInstance::new(instance),
        #[cfg(feature = "raw_vulkan_init")]
        additional_vulkan_features,
    )
}
