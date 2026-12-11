//! Qualcomm's two-pass temporal upscaler. The WGSL and its pinned GLSL references
//! are in engine/vendor/sgsr2. View sizing and depth handling are shared with FSR and DLSS.

use std::sync::{atomic::Ordering, Mutex};

use bevy::camera::Hdr;
use bevy::core_pipeline::{
    prepass::{DepthPrepass, MotionVectorPrepass, ViewPrepassTextures},
    Core3d, Core3dSystems,
};
use bevy::math::DMat4;
use bevy::prelude::*;
use bevy::render::{
    camera::{MipBias, TemporalJitter},
    diagnostic::RecordDiagnostics,
    renderer::{RenderAdapter, RenderContext, RenderDevice, RenderQueue, ViewQuery},
    view::{ExtractedView, ViewTarget},
    Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
};

use super::{
    prep::{self, Allocation, Policy, PreparedUpscale, UpscaleRenderer, UpscaleSettings},
    UpscaleQuality,
};

const WORKGROUP: u32 = 8;
const PARAM_BYTES: u64 = 96;
const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const PACKED: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
const WORK_TEXTURE: wgpu::TextureUsages =
    wgpu::TextureUsages::STORAGE_BINDING.union(wgpu::TextureUsages::TEXTURE_BINDING);

#[derive(Component)]
#[require(Hdr, DepthPrepass, MotionVectorPrepass, TemporalJitter, MipBias)]
pub(crate) struct Sgsr2Upscaling(pub(crate) UpscaleQuality);

#[derive(Resource)]
pub(crate) struct Support(pub(crate) bool);

// Optional iOS low-bandwidth path. Extract one consistent choice for the
// entire render frame; do not read mutable settings mid-command encoding.
#[derive(Resource, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpatialScaling(pub(crate) bool);
impl Default for SpatialScaling {
    fn default() -> Self { Self(cfg!(target_os="ios") && ios_spatial_default()) }
}
fn ios_spatial_default() -> bool {
    #[cfg(target_os="ios")]
    { !crate::ios_platform::benchmark_active() }
    #[cfg(not(target_os="ios"))]
    { false }
}
fn extract_spatial(source: Extract<Res<SpatialScaling>>, mut target: ResMut<SpatialScaling>) {
    target.set_if_neq(SpatialScaling(source.0));
}
pub(crate) struct Sgsr2Plugin;

impl Plugin for Sgsr2Plugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SpatialScaling>();
        let Some(render) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render
            .init_resource::<Sgsr2Pipelines>()
            .init_resource::<SpatialScaling>()
            .add_systems(ExtractSchedule,extract_spatial)
            .add_systems(
                Render,
                prepare
                    .in_set(RenderSystems::PrepareViews)
                    .after(prep::prepare),
            )
            .add_systems(
                Core3d,
                (
                    sgsr2_pass
                        .in_set(Core3dSystems::EarlyPostProcess)
                        .before(crate::fsr::fsr_pass)
                        .before(bevy::post_process::bloom::bloom)
                        .before(crate::post::bright_pass_hdr),
                    late_spatial_pass
                        .after(Core3dSystems::PostProcess)
                        .before(nvf_play::save::SaveShotSystems)
                        .before(crate::hdr::hdr_expand)
                        .before(crate::frame_gen::capture_hudless)
                        .before(bevy::ui_render::ui_pass)
                        .before(bevy::core_pipeline::upscaling::upscaling),
                ),
            );
    }

    fn finish(&self, app: &mut App) {
        let supported = app.get_sub_app(RenderApp).is_some_and(|render| {
            let world = render.world();
            let (Some(adapter), Some(device)) = (
                world.get_resource::<RenderAdapter>(),
                world.get_resource::<RenderDevice>(),
            ) else {
                return false;
            };
            adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
                && supports_limits(&device.limits())
                && [HDR, PACKED].into_iter().all(|format| {
                    let expected = if format == HDR {
                        WORK_TEXTURE | wgpu::TextureUsages::RENDER_ATTACHMENT
                    } else {
                        WORK_TEXTURE
                    };
                    adapter
                        .get_texture_format_features(format)
                        .allowed_usages
                        .contains(expected)
                })
        });
        app.insert_resource(Support(supported));
    }
}

fn supports_limits(limits: &wgpu::Limits) -> bool {
    limits.max_compute_workgroup_size_x >= WORKGROUP
        && limits.max_compute_workgroup_size_y >= WORKGROUP
        && limits.max_compute_invocations_per_workgroup >= WORKGROUP * WORKGROUP
        && limits.max_storage_textures_per_shader_stage >= 2
        && limits.max_sampled_textures_per_shader_stage >= 3
        && limits.max_samplers_per_shader_stage >= 1
        && limits.max_uniform_buffers_per_shader_stage >= 1
        && limits.max_uniform_buffer_binding_size >= PARAM_BYTES
        && limits.max_bind_groups >= 1
        && limits.max_bindings_per_bind_group >= 7
}

pub(crate) fn policy(
    quality: UpscaleQuality,
    output: UVec2,
    limits: &wgpu::Limits,
) -> Option<Policy> {
    if output.min_element() == 0
        || output.max_element() > limits.max_texture_dimension_2d
        || output.max_element().div_ceil(WORKGROUP) > limits.max_compute_workgroups_per_dimension
    {
        return None;
    }
    let render_size = if cfg!(target_os = "ios") && quality == UpscaleQuality::Balanced { (output.as_vec2() * 0.60).round().as_uvec2().max(UVec2::ONE) } else { quality.render_size(output) };
    Some(Policy {
        render_size,
        jitter_phases: wgpu_ffx::get_jitter_phase_count(render_size.x as i32, output.x as i32),
        // Temporal reconstruction recovers subpixel coverage over frames.
        // On mobile the old additional full negative mip level could feed
        // unstable high-frequency detail into history. Retain the scale-
        // derived bias and use a half-level rather than full-level offset.
        // Reduced texture detail still gets no extra bias. Desktop unchanged.
        mip_bias: (render_size.x as f32 / output.x as f32).log2()
            - if cfg!(target_os="ios") {
                if nvf_assets::texture::mobile_texture_applied_detail()!=0 {0.0}else{0.5}
            }else{1.0},
    })
}

// Per prepared camera, keep at most four exact binding combinations per pass.
// The temporal history and main targets can independently ping-pong. Never key
// by dimensions or history parity alone: resource recreation can keep both.
struct CachedComputeGroup {
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    sampler: wgpu::Sampler,
    views: [wgpu::TextureView; 5],
    alpha_source: Option<wgpu::TextureView>,
    group: wgpu::BindGroup,
}
#[derive(Default)]
struct ComputeGroups {
    slots: Vec<CachedComputeGroup>,
    next: usize,
}

struct ComputePass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

impl ComputePass {
    fn new(device: &wgpu::Device, name: &str, entry: &str, source: &'static str) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(name),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(name),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: default(),
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        Self { pipeline, layout }
    }

    fn dispatch(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        size: UVec2,
        label: &str,
        params: &wgpu::Buffer,
        views: [&wgpu::TextureView; 5],
        alpha_source: Option<&wgpu::TextureView>,
        sampler: &wgpu::Sampler,
        cache: &mut ComputeGroups,
    ) {
        use wgpu::BindingResource::{Sampler, TextureView};
        let make_group = || {
            let bindings = [
                params.as_entire_binding(),
                TextureView(views[0]),
                TextureView(views[1]),
                TextureView(views[2]),
                Sampler(sampler),
                TextureView(views[3]),
                TextureView(views[4]),
                TextureView(alpha_source.unwrap_or(views[0])),
            ];
            let mut entries = bindings.map(|resource| wgpu::BindGroupEntry {
                binding: 0,
                resource,
            });
            for (binding, entry) in entries.iter_mut().enumerate() {
                entry.binding = binding as u32;
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.layout,
                entries: &entries[..if alpha_source.is_some() { 8 } else { 7 }],
            })
        };
        #[cfg(target_os = "ios")]
        let reuse = crate::ios_platform::platinum_gameplay_renderer_enabled();
        #[cfg(not(target_os = "ios"))]
        let reuse = false;
        let group = if !reuse {
            make_group()
        } else if let Some(entry) = cache.slots.iter().find(|entry| {
            &entry.layout == &self.layout && &entry.params == params
                && &entry.sampler == sampler
                && entry.alpha_source.as_ref() == alpha_source
                && entry.views.iter().zip(views).all(|(old, new)| old == new)
        }) {
            entry.group.clone()
        } else {
            let group = make_group();
            let entry = CachedComputeGroup {
                layout: self.layout.clone(),
                params: params.clone(),
                sampler: sampler.clone(),
                views: views.map(|view| view.clone()),
                alpha_source: alpha_source.cloned(),
                group: group.clone(),
            };
            if cache.slots.len() < 4 {
                cache.slots.push(entry);
            } else {
                cache.slots[cache.next] = entry;
                cache.next = (cache.next + 1) % 4;
            }
            group
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.x.div_ceil(WORKGROUP), size.y.div_ceil(WORKGROUP), 1);
    }
}

#[derive(Resource, Default)]
pub(crate) struct Sgsr2Pipelines(
    Option<(ComputePass, ComputePass)>,
    Option<ComputePass>, // marked output
    Option<ComputePass>, // raw depth conversion, opt-in
);

#[derive(Default)]
struct History {
    index: usize,
    clip_from_world: Option<DMat4>,
    convert_groups: ComputeGroups,
    upscale_groups: ComputeGroups,
    marked_groups: ComputeGroups,
    // Cache the exact uploaded bytes per prepared camera, never across buffers.
    #[cfg(target_os="ios")]
    uploaded_params: Option<[u8; PARAM_BYTES as usize]>,
}

#[derive(Component)]
pub(crate) struct PreparedSgsr2 {
    render_size: UVec2,
    output_size: UVec2,
    params: wgpu::Buffer,
    guides: wgpu::TextureView,
    packed_color: wgpu::TextureView,
    history: [wgpu::TextureView; 2],
    state: Mutex<History>,
}

impl PreparedSgsr2 {
    fn new(device: &wgpu::Device, render_size: UVec2, output_size: UVec2) -> Self {
        let texture = |label, size, format| {
            Allocation {
                label,
                size,
                format,
                usage: WORK_TEXTURE,
            }
            .create(device)
            .create_view(&default())
        };
        Self {
            render_size,
            output_size,
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sgsr2_params"),
                size: PARAM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            guides: texture("sgsr2_motion_depth_scale", render_size, HDR),
            packed_color: texture("sgsr2_ycocg", render_size, PACKED),
            history: ["sgsr2_history_a", "sgsr2_history_b"]
                .map(|label| texture(label, output_size, HDR)),
            state: Mutex::default(),
        }
    }
}

#[allow(clippy::type_complexity)]
fn prepare(
    mut commands: Commands,
    device: Res<RenderDevice>,
    mut pipelines: ResMut<Sgsr2Pipelines>,
    spatial: Option<Res<SpatialScaling>>,
    views: Query<
        (Entity, Option<&PreparedUpscale>, Option<&PreparedSgsr2>),
        Or<(With<PreparedUpscale>, With<PreparedSgsr2>)>,
    >,
) {
    for (entity, view, old) in &views {
        let Some(view) = view.filter(|v| matches!(v.camera.settings, UpscaleSettings::Sgsr2(_))
            && !spatial.as_ref().is_some_and(|s|s.0))
        else {
            if old.is_some() {
                commands.entity(entity).remove::<PreparedSgsr2>();
            }
            continue;
        };
        let device = device.wgpu_device();
        pipelines.0.get_or_insert_with(|| {
            (
                ComputePass::new(
                    device,
                    "sgsr2_convert",
                    "convert",
                    include_str!("../../../vendor/sgsr2/convert.wgsl"),
                ),
                ComputePass::new(
                    device,
                    "sgsr2_upscale",
                    "upscale",
                    include_str!("../../../vendor/sgsr2/upscale.wgsl"),
                ),
            )
        });
        // Only compile the raw-depth specialization when explicitly enabled.
        // Normal temporal conversion retains its original binding interface.
        if platinum_fused_depth_enabled() {
            pipelines.2.get_or_insert_with(|| ComputePass::new(
                device, "sgsr2_convert_raw_depth", "convert_raw_depth",
                include_str!("../../../vendor/sgsr2/convert.wgsl")));
        }
        // Compile this extra entry only when the game needs the screen
        // marker and the device supports its one additional sampled texture.
        let limits = device.limits();
        if view.camera.screen_mark && platinum_marked_upscale_enabled()
            && limits.max_sampled_textures_per_shader_stage >= 4
            && limits.max_bindings_per_bind_group >= 8
        {
            pipelines.1.get_or_insert_with(|| ComputePass::new(
                device, "sgsr2_upscale_marked", "upscale_marked",
                include_str!("../../../vendor/sgsr2/upscale.wgsl")));
        }
        if old.is_none_or(|old| {
            old.render_size != view.render_size || old.output_size != view.output_size
        }) {
            commands.entity(entity).insert(PreparedSgsr2::new(
                device,
                view.render_size,
                view.output_size,
            ));
        }
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn sgsr2_pass(
    view: ViewQuery<(
        &ViewTarget,
        &ExtractedView,
        &PreparedUpscale,
        Option<&PreparedSgsr2>,
        Option<&ViewPrepassTextures>,
        &TemporalJitter,
        Option<&bevy::core_pipeline::PlatinumLateSpatial>,
        Option<&crate::imagespace::ImageSpaceGrade>,
    )>,
    pipelines: Res<Sgsr2Pipelines>,
    spatial: Option<Res<SpatialScaling>>,
    shared: Res<UpscaleRenderer>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let (target, view, prepared, sgsr, prepass, jitter, late, grade) = view.into_inner();
    let UpscaleSettings::Sgsr2(quality) = prepared.camera.settings else {
        return;
    };
    let Some(common) = &shared.0 else { return };
    let device = device.wgpu_device();
    // The extracted viewport and the actual backing attachment must both
    // describe a complete output. Never infer full coverage from sizes alone.
    let full_output = view.viewport.x == 0 && view.viewport.y == 0
        && view.viewport.z == prepared.output_size.x && view.viewport.w == prepared.output_size.y
        && target.main_texture().width() == prepared.output_size.x
        && target.main_texture().height() == prepared.output_size.y;
    if spatial.as_ref().is_some_and(|s|s.0) {
        // No temporal jitter, compute reconstruction, history allocation or
        // corrected-depth pass. Retain the expanded depth for later effects.
        prepared.history_valid.store(false, Ordering::Relaxed);
        // Spatial mode has no jitter or temporal reconstruction. At 1:1
        // the full-screen pass is an identity (including the nearest alpha
        // marker). Keep the current ping-pong target rather than copy it.
        #[cfg(target_os="ios")]
        if prepared.render_size == prepared.output_size && full_output
        {
            NATIVE_SPATIAL_SKIPS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Some(late)=late.filter(|late|late.eligible && full_output
            && !prepared.camera.screen_mark
            && prepared.render_size != prepared.output_size
            && prepared.render_size.cmple(prepared.output_size).all()
            && grade.is_some_and(|grade|grade.platinum_pointwise_frame())) {
            // Tone mapping and the pointwise image-space grade run only in
            // this rectangle. The final spatial pass restores a complete
            // frame before the HUD, thumbnails, HDR expansion and blit.
            late.arm(prepared.render_size.x,prepared.render_size.y);
            return;
        }
        let diagnostics = ctx.diagnostic_recorder();
        let encoder = ctx.command_encoder();
        let diagnostics = diagnostics.as_deref();
        let span = diagnostics.time_span(encoder,"platinum_spatial_scaling");
        common.spatial(device,encoder,prepared,target);
        if let Some(depth)=prepass.and_then(|p|p.depth.as_ref()) {
            common.expand_depth(device,encoder,prepared,&depth.texture.texture);
        }
        span.end(encoder);
        return;
    }
    let (Some((convert,upscale)),Some(sgsr))=(&pipelines.0,sgsr) else {
        // A transition must not leave the reduced render rectangle unscaled.
        prepared.history_valid.store(false, Ordering::Relaxed);
        common.fallback(device,ctx.command_encoder(),prepared,target);
        if let Some(depth)=prepass.and_then(|p|p.depth.as_ref()) {
            common.expand_depth(device,ctx.command_encoder(),prepared,&depth.texture.texture);
        }
        return;
    };
    let inputs =
        prepass.and_then(|prepass| prepass.depth.as_ref().zip(prepass.motion_vectors.as_ref()));
    let Some((depth, motion)) = inputs else {
        prepared.history_valid.store(false, Ordering::Relaxed);
        common.fallback(device, ctx.command_encoder(), prepared, target);
        if let Some(depth) = prepass.and_then(|prepass| prepass.depth.as_ref()) {
            common.expand_depth(
                device,
                ctx.command_encoder(),
                prepared,
                &depth.texture.texture,
            );
        }
        return;
    };

    let mut history = sgsr.state.lock().unwrap();
    let now =
        view.clip_from_view.as_dmat4() * view.world_from_view.to_matrix().as_dmat4().inverse();
    let reset = prepared.reset
        || history.clip_from_world.is_none()
        || !prepared.history_valid.load(Ordering::Relaxed);
    let previous = history.clip_from_world.filter(|_| !reset).unwrap_or(now);
    let same_camera = now == previous;
    let reproject = if same_camera {
        Mat4::IDENTITY
    } else {
        (previous * now.inverse()).as_mat4()
    };
    let (render_size, output_size) = (prepared.render_size, prepared.output_size);
    let horizontal_fov = 2.0 * (1.0 / view.clip_from_view.x_axis.x).atan();
    let displacement = -jitter.offset;
    // FSR/DLSS and frame generation retain their own corrected-depth
    // contract. SGSR2 alone can consume the original depth directly.
    let raw_depth = &depth.texture.texture;
    let fused_depth = platinum_fused_depth_enabled() && pipelines.2.is_some()
        && raw_depth.format() == wgpu::TextureFormat::Depth32Float
        && raw_depth.sample_count() == 1
        && raw_depth.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
        && render_size.x > 0 && render_size.y > 0
        && raw_depth.width() >= render_size.x && raw_depth.height() >= render_size.y
        && view.viewport.x == 0 && view.viewport.y == 0;
    let flags = u32::from(reset) | (u32::from(same_camera) << 1);
    let words = [
        render_size.x,
        render_size.y,
        output_size.x,
        output_size.y,
        displacement.x.to_bits(),
        displacement.y.to_bits(),
        horizontal_fov.to_bits(),
        flags,
    ]
    .into_iter()
    .chain(reproject.to_cols_array().map(f32::to_bits));
    let mut params = [0u8; PARAM_BYTES as usize];
    for (bytes, word) in params.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    #[cfg(target_os="ios")]
    {
        if history.uploaded_params.as_ref() != Some(&params) {
            queue.write_buffer(&sgsr.params, 0, &params);
            history.uploaded_params = Some(params);
        } else {
            PARAM_UPLOAD_SKIPS.fetch_add(1, Ordering::Relaxed);
        }
    }
    #[cfg(not(target_os="ios"))]
    queue.write_buffer(&sgsr.params, 0, &params);

    let diagnostics = ctx.diagnostic_recorder();
    let encoder = ctx.command_encoder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(encoder, "nvf_sgsr_2");
    let depth_view: &wgpu::TextureView = if fused_depth {
        #[cfg(target_os = "ios")]
        {
            FUSED_DEPTH_FRAMES.fetch_add(1, Ordering::Relaxed);
            // One eliminated Depth32Float output per render pixel. This
            // is logical attachment payload, not measured DRAM traffic.
            FUSED_DEPTH_BYTES.fetch_add(u64::from(render_size.x) * u64::from(render_size.y) * 4, Ordering::Relaxed);
        }
        &depth.texture.default_view
    } else {
        common.corrected_depth(device, encoder, prepared, &depth.texture.texture);
        &prepared.corrected_depth_target(device).1
    };
    let conversion = if fused_depth {
        pipelines.2.as_ref().expect("raw depth pipeline admitted")
    } else { convert };
    conversion.dispatch(
        device,
        encoder,
        render_size,
        if fused_depth { "sgsr2_convert_raw_depth" } else { "sgsr2_convert" },
        &sgsr.params,
        [target.main_texture_view(), depth_view, &motion.texture.default_view,
            &sgsr.guides, &sgsr.packed_color],
        None,
        &common.sampler,
        &mut history.convert_groups,
    );
    let next = 1 - history.index;
    let previous_index = history.index;
    let views: [&wgpu::TextureView; 5] = [&sgsr.history[previous_index], &sgsr.guides, &sgsr.packed_color,
        target.main_texture_other_view(), &sgsr.history[next]];
    let marked = pipelines.1.as_ref().filter(|_| prepared.camera.screen_mark
        && full_output && platinum_marked_upscale_enabled()
        && target.main_texture().width() >= render_size.x
        && target.main_texture().height() >= render_size.y
        && view.viewport.x == 0 && view.viewport.y == 0
        && target.main_texture().id() != target.main_texture_other().id());
    if let Some(marked) = marked {
        marked.dispatch(device, encoder, output_size, "sgsr2_upscale_marked",
            &sgsr.params, views, Some(target.main_texture_view()), &common.sampler,
            &mut history.marked_groups);
        #[cfg(target_os = "ios")]
        MARKED_ALPHA_DRAWS_SKIPPED.fetch_add(1, Ordering::Relaxed);
    } else {
        upscale.dispatch(device, encoder, output_size, "sgsr2_upscale",
            &sgsr.params, views, None, &common.sampler, &mut history.upscale_groups);
        if prepared.camera.screen_mark {
            common.restore_alpha(device, encoder, prepared, target);
        }
    }
    target.post_process_write();
    // The same conservative effect whitelist used by late spatial scaling
    // proves that no later pass needs output-sized prepass depth. The
    // temporal path still writes full output color and history as usual.
    let skip_expansion = platinum_depth_expansion_elision_enabled()
        && full_output && !prepared.camera.screen_mark
        && late.is_some_and(|path| path.eligible)
        && grade.is_some_and(|grade| grade.platinum_pointwise_frame())
        && render_size != output_size;
    if skip_expansion {
        #[cfg(target_os = "ios")]
        {
            DEPTH_EXPANSIONS_SKIPPED.fetch_add(1, Ordering::Relaxed);
            DEPTH_EXPANSION_BYTES_SKIPPED.fetch_add(
                u64::from(output_size.x) * u64::from(output_size.y) * 4, Ordering::Relaxed);
        }
    } else {
        common.expand_depth(device, encoder, prepared, &depth.texture.texture);
    }
    span.end(encoder);
    if history.clip_from_world.is_none() {
        info!(
            "SGSR 2 dispatch active: {}, {}x{} -> {}x{}",
            quality.name(),
            render_size.x,
            render_size.y,
            output_size.x,
            output_size.y
        );
    }
    history.clip_from_world = Some(now);
    history.index = next;
    prepared.history_valid.store(true, Ordering::Relaxed);
    // Only a completed temporal reconstruction may admit the full-output
    // variant. The extracted contract excludes intervening image effects;
    // the normal tonemapper still falls back if its fused pipeline or
    // uniform isn't ready. This does not set the reduced-resolution rect.
    if platinum_full_grade_enabled()
        && target.main_texture().format() == wgpu::TextureFormat::Rgba16Float
        && full_output && !prepared.camera.screen_mark
        && grade.is_some_and(|g| g.platinum_pointwise_frame())
    {
        if let Some(path) = late.filter(|path| path.eligible) {
            path.arm_full_grade();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_resolution_and_all_modes_fit_the_compute_grid() {
        let output = UVec2::new(1281, 721);
        let limits = wgpu::Limits::downlevel_defaults();
        assert!(supports_limits(&limits));
        for (quality, width) in UpscaleQuality::ALL
            .into_iter()
            .zip([1281, 854, 753, 640, 427])
        {
            let policy = policy(quality, output, &limits).unwrap();
            assert_eq!(policy.render_size.x, width);
            assert!(policy.jitter_phases >= 8);
            assert!(policy.mip_bias <= -1.0);
        }
        assert!(policy(UpscaleQuality::NativeAa, UVec2::ZERO, &limits).is_none());
    }
}


pub(crate) fn platinum_marked_upscale_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_SGSR_MARKED_ALPHA").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}
#[cfg(target_os = "ios")]
static MARKED_ALPHA_DRAWS_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub(crate) fn marked_alpha_draws_skipped() -> u64 {
    MARKED_ALPHA_DRAWS_SKIPPED.load(Ordering::Relaxed)
}
pub(crate) fn platinum_full_grade_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_FULL_GRADE").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}
fn platinum_fused_depth_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_SGSR_FUSED_DEPTH").as_deref()
            == Some(std::ffi::OsStr::new("1")))
}
fn platinum_depth_expansion_elision_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_SGSR_SKIP_EXPANSION").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}
#[cfg(target_os = "ios")]
static FUSED_DEPTH_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static DEPTH_EXPANSIONS_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static DEPTH_EXPANSION_BYTES_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static FUSED_DEPTH_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub(crate) fn fused_depth_payload() -> u64 { FUSED_DEPTH_BYTES.load(Ordering::Relaxed) }
#[cfg(target_os = "ios")]
pub(crate) fn depth_pipeline_totals() -> (bool, bool, u64, u64, u64) {
    (platinum_fused_depth_enabled(), platinum_depth_expansion_elision_enabled(),
        FUSED_DEPTH_FRAMES.load(Ordering::Relaxed), DEPTH_EXPANSIONS_SKIPPED.load(Ordering::Relaxed),
        DEPTH_EXPANSION_BYTES_SKIPPED.load(Ordering::Relaxed))
}

#[cfg(target_os="ios")]
static NATIVE_SPATIAL_SKIPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os="ios")]
static PARAM_UPLOAD_SKIPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os="ios")]
pub(crate) fn efficiency_totals() -> (u64,u64) {
    (NATIVE_SPATIAL_SKIPS.load(Ordering::Relaxed), PARAM_UPLOAD_SKIPS.load(Ordering::Relaxed))
}
// Count completed late-spatial passes rather than inferred eligibility.
// Cumulative counter is reported with the existing iOS diagnostics.
static LATE_SPATIAL_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn late_spatial_frames() -> u64 { LATE_SPATIAL_FRAMES.load(Ordering::Relaxed) }
static FUSED_GRADE_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn fused_grade_frames() -> u64 { FUSED_GRADE_FRAMES.load(Ordering::Relaxed) }

fn late_spatial_pass(
    view: ViewQuery<(&ViewTarget,&PreparedUpscale,&bevy::core_pipeline::PlatinumLateSpatial)>,
    shared: Res<UpscaleRenderer>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target,prepared,late)=view.into_inner();
    if late.rect().is_none() { return; }
    let Some(common)=&shared.0 else { return; };
    let diagnostics=ctx.diagnostic_recorder();
    let encoder=ctx.command_encoder();
    let diagnostics=diagnostics.as_deref();
    let span=diagnostics.time_span(encoder,"platinum_late_spatial");
    common.spatial(device.wgpu_device(),encoder,prepared,target);
    span.end(encoder);
    LATE_SPATIAL_FRAMES.fetch_add(1,Ordering::Relaxed);
    if late.grade_fused() { FUSED_GRADE_FRAMES.fetch_add(1,Ordering::Relaxed); }
}
