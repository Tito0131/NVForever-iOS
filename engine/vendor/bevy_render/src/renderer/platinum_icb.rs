//! Ordered, raw-only native ICB producer. The normal WGPU pass remains the
//! consumer and validates/binds every original batch, including fallback draws.
use super::{RenderContext, RenderDevice};
use crate::render_resource::Buffer;
use bevy_ecs::system::Res;

pub const PLATINUM_ICB_MIN_BATCH: u32 = 32;
pub const PLATINUM_ICB_MAX_BATCH: u32 = 2048;
pub const PLATINUM_ICB_MAX_JOBS: usize = 64;

pub use wgpu::hal::metal::{PlatinumIcbPhase, PlatinumIcbPipeline, platinum_depth_icb_enabled,
    platinum_main_icb_enabled, platinum_icb_phase_enabled, platinum_icb_note_producer_skip};
pub fn platinum_icb_enabled() -> bool { wgpu::hal::metal::platinum_icb_enabled() }

/// Session configuration is not evidence that a producer can publish a receipt.
/// Admission can reopen at the next frame boundary; keep begin_frame polling
/// even when both lanes are currently parked.
pub fn platinum_icb_camera_barrier_required() -> bool {
    platinum_main_icb_enabled() || platinum_depth_icb_enabled()
}

pub struct PlatinumIndexedIcbBatch<'a> {
    pub arguments: &'a Buffer,
    pub indices: &'a Buffer,
    pub offset: u64,
    pub count: u32,
    pub format: wgpu::IndexFormat,
    pub phase: PlatinumIcbPhase,
    pub pipeline: PlatinumIcbPipeline,
}

pub fn platinum_icb_begin_frame(device: Res<RenderDevice>) {
    if !platinum_icb_enabled() { return; }
    // The render graph's preceding frame has been submitted before Begin.
    if let Some(raw) = unsafe { device.wgpu_device().as_hal::<wgpu::hal::api::Metal>() } {
        raw.platinum_icb_begin_frame();
    }
}

/// Called after CPU-side encoder finishing, before the next camera.
pub fn platinum_icb_end_camera(device: &RenderDevice) {
    if let Some(raw) = unsafe { device.wgpu_device().as_hal::<wgpu::hal::api::Metal>() } {
        raw.platinum_icb_end_camera();
    }
}

/// Invalidate a superseded producer before rebuilding indirect arguments,
/// including when the new build has no eligible batches or fails.
pub fn platinum_icb_begin_phase(device: &RenderDevice, phase: PlatinumIcbPhase) {
    if !platinum_icb_phase_enabled(phase) { return; }
    if let Some(raw) = unsafe { device.wgpu_device().as_hal::<wgpu::hal::api::Metal>() } {
        raw.platinum_icb_begin_phase(phase);
    }
}

pub fn platinum_icb_note_attempt(device: &RenderDevice, phase: PlatinumIcbPhase) {
    if let Some(raw) = unsafe { device.wgpu_device().as_hal::<wgpu::hal::api::Metal>() } {
        raw.platinum_icb_note_attempt(phase);
    }
}

pub fn platinum_prepare_indexed_icbs(ctx: &mut RenderContext, batches: &[PlatinumIndexedIcbBatch<'_>]) {
    if batches.is_empty() || !platinum_icb_phase_enabled(batches[0].phase) { return; }
    // Each producer call has one phase. Count it before converting buffers,
    // so rejected resources cannot cause unbounded per-frame preparation.
    platinum_icb_note_attempt(ctx.render_device(), batches[0].phase);
    let mut jobs = Vec::with_capacity(batches.len().min(PLATINUM_ICB_MAX_JOBS));
    for batch in batches.iter().take(PLATINUM_ICB_MAX_JOBS) {
        // Retain separately, dropping each wgpu resource guard before
        // acquiring another. A pending writer must not deadlock nested reads.
        let a = unsafe { batch.arguments.as_hal::<wgpu::hal::api::Metal>() }
            .map(|raw| wgpu::hal::metal::PlatinumIcbBuffer::retain(&raw));
        let i = unsafe { batch.indices.as_hal::<wgpu::hal::api::Metal>() }
            .map(|raw| wgpu::hal::metal::PlatinumIcbBuffer::retain(&raw));
        let (Some(a), Some(i)) = (a,i) else { continue; };
        if let Some(job) = wgpu::hal::metal::PlatinumIcbJob::new(a, i, batch.offset, batch.count, batch.format, batch.phase, batch.pipeline) {
            jobs.push(job);
        }
    }
    if jobs.is_empty() { return; }
    // Never mix raw HAL encoding and regular WGPU encoding on one encoder.
    // The raw-only command buffer uses the same tracked Metal resources and
    // same queue. add_command_buffer seals the preceding WGPU producer and
    // places this buffer before the following main pass in submission order.
    let mut encoder = ctx.render_device().create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("platinum indexed ICB producer"),
    });
    let prepared = unsafe {
        encoder.as_hal_mut::<wgpu::hal::api::Metal, _, _>(|raw| {
            raw.map_or(0, |raw| raw.platinum_prepare_indexed_icbs(&jobs))
        })
    };
    // Do not seal the existing graph or submit an empty fallback encoder.
    if prepared != 0 {
        ctx.add_command_buffer(encoder.finish());
    }
}
