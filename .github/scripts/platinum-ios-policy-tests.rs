// No Cargo dependency build: compile these exact production modules as host tests.
#[path = "../../engine/nvforever/src/mobile_performance_policy.rs"]
mod thermal;
#[path = "../../engine/nvforever/src/ios_hardware_policy.rs"]
mod hardware;
#[path = "../../engine/vendor/bevy_core_pipeline/src/platinum_cache.rs"]
mod cache;

#[path = "../../engine/nvforever/src/stream_scratch_policy.rs"]
mod stream_scratch;

#[path = "../../engine/vendor/bevy_render/src/platinum_handoff_policy.rs"]
mod handoff;

#[path = "../../engine/vendor/wgpu-hal/src/metal/platinum_completion_batch.rs"]
mod completion_batch;

#[path = "../../engine/vendor/wgpu-hal/src/metal/platinum_submission_policy.rs"]
mod submission_policy;

#[path = "../../engine/vendor/wgpu-hal/src/metal/platinum_fragment_policy.rs"]
mod fragment_policy;

#[path = "../../engine/vendor/wgpu-hal/src/metal/platinum_declaration_cache.rs"]
mod declaration_cache;


#[path = "../../engine/vendor/winit/src/platform_impl/ios/platinum_display_geometry.rs"]
mod display_geometry;

#[path = "../../engine/nvforever/src/touch/adaptive_controls.rs"]
mod adaptive_controls;

#[path = "../../engine/nvf-play/src/mobile_mods_layout.rs"]
mod mobile_mods_layout;
