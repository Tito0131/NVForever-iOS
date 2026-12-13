#![expect(missing_docs, reason = "Not all docs are written yet, see #3492.")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]

pub mod blit;
pub mod core_2d;
pub mod core_3d;
pub mod deferred;
pub mod fullscreen_material;
pub mod mip_generation;
pub mod oit;
pub mod prepass;
pub mod schedule;
pub mod skybox;
pub mod tonemapping;
pub mod upscaling;

// Render-world per-view contract for the iOS spatial path. The extracted
// candidate is reset every frame; only the early upscaler can arm it.
// Coordinates are a top-left rectangle in the existing full-size targets.
#[derive(bevy_ecs::component::Component)]
pub struct PlatinumLateSpatial {
    pub eligible: bool,
    // Independent of whether late spatial scaling/pointwise grading is legal.
    main_fusion_candidate: bool,
    // No consumers of the intermediate prepass snapshot or background
    // motion before the second occlusion pass on this game-specific path.
    final_prepass_only: bool,
    // 0 = unprepared, 1 = continuous view, 2 = camera/history cut.
    occlusion_history: core::sync::atomic::AtomicU8,
    size: core::sync::atomic::AtomicU64,
    fused: core::sync::atomic::AtomicBool,
    full_grade_ready: core::sync::atomic::AtomicBool,
    main_transparency_recorded: core::sync::atomic::AtomicBool,
    main_transmission_recorded: core::sync::atomic::AtomicBool,
    main_decal_prefix_recorded: core::sync::atomic::AtomicUsize,
    main_fusion_permitted: core::sync::atomic::AtomicBool,
    main_fusion_has_decals: core::sync::atomic::AtomicBool,
}
impl PlatinumLateSpatial {
    pub fn new(eligible: bool) -> Self {
        Self { eligible, main_fusion_candidate: eligible, final_prepass_only: eligible, occlusion_history: core::sync::atomic::AtomicU8::new(0), size: core::sync::atomic::AtomicU64::new(0), fused: core::sync::atomic::AtomicBool::new(false), full_grade_ready: core::sync::atomic::AtomicBool::new(false), main_transparency_recorded: core::sync::atomic::AtomicBool::new(false), main_transmission_recorded: core::sync::atomic::AtomicBool::new(false), main_decal_prefix_recorded: core::sync::atomic::AtomicUsize::new(0), main_fusion_permitted: core::sync::atomic::AtomicBool::new(false), main_fusion_has_decals: core::sync::atomic::AtomicBool::new(false) }
    }
    /// Admission for the main scene pass, independent of later post effects.
    pub fn with_main_fusion_candidate(mut self, candidate: bool) -> Self {
        self.main_fusion_candidate = candidate;
        self
    }
    /// Opt in independently of spatial grading and main pass fusion.
    pub fn with_final_prepass_only(mut self, candidate: bool) -> Self {
        self.final_prepass_only = candidate;
        self
    }
    pub(crate) fn final_prepass_only(&self) -> bool { self.final_prepass_only }
    pub fn prepare_occlusion_history(&self, reset: bool) {
        if self.final_prepass_only {
            self.occlusion_history.store(1 + u8::from(reset), core::sync::atomic::Ordering::Relaxed);
        }
    }
    pub(crate) fn occlusion_history_reset(&self) -> Option<bool> {
        match self.occlusion_history.load(core::sync::atomic::Ordering::Relaxed) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }
    pub fn arm(&self, width: u32, height: u32) {
        self.size.store((u64::from(width) << 32) | u64::from(height), core::sync::atomic::Ordering::Relaxed);
    }
    // Independent of the reduced-rectangle path: temporal reconstruction
    // has already produced a full-size scene. Never arm late spatial scaling.
    pub fn arm_full_grade(&self) {
        self.full_grade_ready.store(self.eligible, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn full_grade_ready(&self) -> bool {
        self.full_grade_ready.load(core::sync::atomic::Ordering::Relaxed)
    }
    pub fn mark_grade_fused(&self) { self.fused.store(true, core::sync::atomic::Ordering::Relaxed); }
    // PBR must prove the intervening phase is empty or consists entirely
    // of pre-copy decals. Missing proof defaults to separate passes.
    pub fn permit_main_fusion(&self, permitted: bool) {
        self.main_fusion_has_decals.store(false, core::sync::atomic::Ordering::Relaxed);
        self.main_decal_prefix_recorded.store(0, core::sync::atomic::Ordering::Relaxed);
        self.main_transmission_recorded.store(false, core::sync::atomic::Ordering::Relaxed);
        self.main_transparency_recorded.store(false, core::sync::atomic::Ordering::Relaxed);
        self.main_fusion_permitted.store(permitted, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn permit_decal_fusion(&self) {
        self.permit_decal_prefix_fusion(true);
    }
    /// A prefix can share opaque attachments even when a later scene copy
    /// prevents merging transparency into that same pass.
    pub fn permit_decal_prefix_fusion(&self, whole_main: bool) {
        self.main_fusion_has_decals.store(true, core::sync::atomic::Ordering::Relaxed);
        self.main_fusion_permitted.store(whole_main, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn main_fusion_candidate(&self) -> bool { self.main_fusion_candidate }
    pub(crate) fn mark_main_decal_prefix_recorded(&self, count: usize) {
        self.main_decal_prefix_recorded.store(count, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn main_decal_prefix_recorded(&self) -> usize {
        self.main_decal_prefix_recorded.load(core::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn main_fusion_has_decals(&self) -> bool {
        self.main_fusion_has_decals.load(core::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn mark_main_transmission_recorded(&self) {
        self.main_transmission_recorded.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn main_transmission_recorded(&self) -> bool {
        self.main_transmission_recorded.load(core::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn main_fusion_permitted(&self) -> bool {
        self.main_fusion_candidate && self.main_fusion_permitted.load(core::sync::atomic::Ordering::Relaxed)
    }
    pub fn mark_main_transparency_recorded(&self) {
        self.main_transparency_recorded.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn main_transparency_recorded(&self) -> bool {
        self.main_transparency_recorded.load(core::sync::atomic::Ordering::Relaxed)
    }
    pub fn grade_fused(&self) -> bool { self.fused.load(core::sync::atomic::Ordering::Relaxed) }
    pub fn rect(&self) -> Option<(u32,u32)> {
        let packed = self.size.load(core::sync::atomic::Ordering::Relaxed);
        let (width,height)=((packed >> 32) as u32, packed as u32);
        (width != 0 && height != 0).then_some((width,height))
    }
}

// PBR provides this adapter without creating a dependency cycle. It records
// only the ordered pre-copy decal prefix into an already open main pass.
// Zero means nothing was recorded; otherwise the returned prefix is skipped.
#[cfg(target_os = "ios")]
#[derive(bevy_ecs::resource::Resource)]
pub struct PlatinumDecalPhase(pub for<'w> fn(
    &'w bevy_ecs::world::World,
    bevy_ecs::entity::Entity,
    &mut bevy_render::render_phase::TrackedRenderPass<'w>,
) -> usize);

use bevy_ecs::schedule::IntoScheduleConfigs;
pub use bevy_light::Skybox;
pub use fullscreen_vertex_shader::FullscreenShader;
pub use schedule::{Core2d, Core2dSystems, Core3d, Core3dSystems};

mod fullscreen_vertex_shader;
#[cfg(any(target_os = "ios", test))]
mod platinum_cache;

use crate::schedule::{
    camera_driver, handle_uncovered_swap_chains, submit_pending_command_buffers,
};
use crate::{
    blit::BlitPlugin, core_2d::Core2dPlugin, core_3d::Core3dPlugin,
    deferred::copy_lighting_id::CopyDeferredLightingIdPlugin, mip_generation::MipGenerationPlugin,
    prepass::BackgroundMotionVectorsPlugin, tonemapping::TonemappingPlugin,
    upscaling::UpscalingPlugin,
};
use bevy_app::{App, Plugin};
use bevy_render::renderer::{RenderGraph, RenderGraphSystems};
use bevy_render::RenderApp;
use bevy_shader::load_shader_library;
use oit::OrderIndependentTransparencyPlugin;

#[derive(Default)]
pub struct CorePipelinePlugin;

impl Plugin for CorePipelinePlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "fullscreen_vertex_shader.wesl");
        load_shader_library!(app, "tonemapping.wesl");

        app.add_plugins((Core2dPlugin, Core3dPlugin, CopyDeferredLightingIdPlugin))
            .add_plugins((
                BlitPlugin,
                TonemappingPlugin,
                UpscalingPlugin,
                OrderIndependentTransparencyPlugin,
                MipGenerationPlugin,
                BackgroundMotionVectorsPlugin,
            ));
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app.init_resource::<FullscreenShader>().add_systems(
            RenderGraph,
            (
                camera_driver.in_set(RenderGraphSystems::Render),
                #[cfg(not(target_os = "ios"))]
                (submit_pending_command_buffers, handle_uncovered_swap_chains)
                    .chain()
                    .in_set(RenderGraphSystems::Submit),
                #[cfg(target_os = "ios")]
                (handle_uncovered_swap_chains, submit_pending_command_buffers)
                    .chain()
                    .in_set(RenderGraphSystems::Submit),
            ),
        );
    }
}
