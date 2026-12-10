use crate::tonemapping::{PlatinumPointGrade, TonemappingLuts, TonemappingPipeline, ViewTonemappingPipeline};

use bevy_ecs::prelude::*;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::{ComponentUniforms, DynamicUniformIndex},
    render_asset::RenderAssets,
    render_resource::{
        BindGroup, BindGroupEntries, BufferId, LoadOp, Operations, PipelineCache,
        RenderPassColorAttachment, RenderPassDescriptor, StoreOp, TextureViewId,
    },
    renderer::{RenderContext, ViewQuery},
    texture::{FallbackImage, GpuImage},
    view::{ViewTarget, ViewUniformOffset, ViewUniforms},
};

use super::{get_lut_bindings, Tonemapping};

/// Cached bind group state for tonemapping.
#[derive(Default)]
pub struct TonemappingBindGroupCache {
    #[cfg(not(target_os = "ios"))]
    cached: Option<(BufferId, TextureViewId, TextureViewId, BindGroup)>,
    #[cfg(not(target_os = "ios"))]
    last_tonemapping: Option<Tonemapping>,
    #[cfg(target_os = "ios")]
    cached: crate::platinum_cache::Cache<(BufferId, TextureViewId, TextureViewId, bevy_render::render_resource::SamplerId, bevy_render::render_resource::SamplerId, bevy_render::render_resource::BindGroupLayoutId), BindGroup, 4>,
}

#[cfg(target_os = "ios")]
static PLATINUM_FULL_GRADE_DRAWS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_full_grade_draws() -> u64 {
    PLATINUM_FULL_GRADE_DRAWS.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn tonemapping(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewUniformOffset,
        &ViewTarget,
        &ViewTonemappingPipeline,
        &Tonemapping,
        Option<&crate::PlatinumLateSpatial>,
        Option<&DynamicUniformIndex<PlatinumPointGrade>>,
    )>,
    pipeline_cache: Res<PipelineCache>,
    tonemapping_pipeline: Res<TonemappingPipeline>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    fallback_image: Res<FallbackImage>,
    view_uniforms: Res<ViewUniforms>,
    tonemapping_luts: Res<TonemappingLuts>,
    mut cache: Local<TonemappingBindGroupCache>,
    point_uniforms: Res<ComponentUniforms<PlatinumPointGrade>>,
    mut point_binding: Local<Option<(BufferId, bevy_render::render_resource::BindGroupLayoutId, BindGroup)>>,
    mut ctx: RenderContext,
) {
    let (camera, view_uniform_offset, target, view_tonemapping_pipeline, tonemapping, late_spatial, point_index) =
        view.into_inner();

    if !tonemapping.is_enabled() {
        return;
    }

    if !camera.hdr {
        return;
    }

    // Never skip the separate grade unless the complete fused draw is recorded.
    let fused = late_spatial.filter(|late| late.rect().is_some() || late.full_grade_ready())
        .and_then(|_| point_index)
        .and_then(|index| {
            let pipeline = pipeline_cache.get_render_pipeline(view_tonemapping_pipeline.1?)?;
            let uniforms = point_uniforms.uniforms();
            let buffer = uniforms.buffer()?;
            let binding = uniforms.binding()?;
            let layout = pipeline_cache.get_bind_group_layout(&tonemapping_pipeline.point_grade_layout);
            let key = (buffer.id(), layout.id());
            if point_binding.as_ref().is_none_or(|(b,l,_)| (*b,*l) != key) {
                let group = ctx.render_device().create_bind_group(
                    "platinum point grade uniform", &layout, &BindGroupEntries::sequential((binding,)),
                );
                *point_binding = Some((key.0,key.1,group));
            }
            Some((pipeline,index.index()))
        });
    let Some(pipeline) = fused.as_ref().map(|(pipeline,_)| *pipeline)
        .or_else(|| pipeline_cache.get_render_pipeline(view_tonemapping_pipeline.0)) else { return; };

    let view_uniforms_buffer = &view_uniforms.uniforms;
    let view_uniforms_id = view_uniforms_buffer.buffer().unwrap().id();

    let post_process = target.post_process_write();
    let source = post_process.source;
    let destination = post_process.destination;

    // Look up the currently available LUT even on a cache hit, so loading or
    // replacing the fallback image invalidates by actual texture/sampler identity.
    #[cfg(target_os = "ios")]
    let bind_group = {
        let lut = get_lut_bindings(&gpu_images, &tonemapping_luts, tonemapping, &fallback_image);
        let layout = pipeline_cache.get_bind_group_layout(&tonemapping_pipeline.texture_bind_group);
        let key = (view_uniforms_id, source.id(), lut.0.id(), lut.1.id(), tonemapping_pipeline.sampler.id(), layout.id());
        cache.cached.get_or_insert(key, || ctx.render_device().create_bind_group(
            None,
            &layout,
            &BindGroupEntries::sequential((view_uniforms_buffer, source, &tonemapping_pipeline.sampler, lut.0, lut.1)),
        ))
    };
    #[cfg(not(target_os = "ios"))]
    let tonemapping_changed = cache.last_tonemapping != Some(*tonemapping);
    #[cfg(not(target_os = "ios"))]
    if tonemapping_changed {
        cache.last_tonemapping = Some(*tonemapping);
    }

    #[cfg(not(target_os = "ios"))]
    let bind_group = match &mut cache.cached {
        Some((buffer_id, texture_id, lut_id, bind_group))
            if view_uniforms_id == *buffer_id
                && source.id() == *texture_id
                && *lut_id != fallback_image.d3.texture_view.id()
                && !tonemapping_changed =>
        {
            bind_group
        }
        cached => {
            let lut_bindings =
                get_lut_bindings(&gpu_images, &tonemapping_luts, tonemapping, &fallback_image);

            let bind_group = ctx.render_device().create_bind_group(
                None,
                &pipeline_cache.get_bind_group_layout(&tonemapping_pipeline.texture_bind_group),
                &BindGroupEntries::sequential((
                    view_uniforms_buffer,
                    source,
                    &tonemapping_pipeline.sampler,
                    lut_bindings.0,
                    lut_bindings.1,
                )),
            );

            let (_, _, _, bind_group) = cached.insert((
                view_uniforms_id,
                source.id(),
                lut_bindings.0.id(),
                bind_group,
            ));
            bind_group
        }
    };

    let pass_descriptor = RenderPassDescriptor {
        label: Some("tonemapping"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Default::default()), // TODO shouldn't need to be cleared
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "tonemapping");

    {
        let mut render_pass = ctx.command_encoder().begin_render_pass(&pass_descriptor);

        // Keep the full viewport so interpolated UVs still address the same
        // source texels. Only shade the valid reduced-resolution rectangle.
        if let Some((width,height))=late_spatial.and_then(|late|late.rect()) {
            render_pass.set_scissor_rect(0,0,width,height);
        }
        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, bind_group, &[view_uniform_offset.offset]);
        if let Some((_,index))=fused {
            render_pass.set_bind_group(1, &point_binding.as_ref().expect("fused binding prepared").2, &[index]);
        }
        render_pass.draw(0..3, 0..1);
    }

    time_span.end(ctx.command_encoder());
    if fused.is_some() {
        if let Some(late)=late_spatial {
            late.mark_grade_fused();
            #[cfg(target_os = "ios")]
            if late.full_grade_ready() && late.rect().is_none() {
                PLATINUM_FULL_GRADE_DRAWS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}
