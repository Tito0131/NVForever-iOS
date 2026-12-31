//! iOS boundary for the shared NVForever runtime. One UIApplicationMain, Metal,
//! read-only imported game, sandboxed state. No desktop child-process restart.
use bevy::prelude::*;
pub(crate) mod profiler;
pub(crate) fn install_profiler(app:&mut App){profiler::install(app);}
use bevy::app::AppExit;
use std::{fs,path::{Path,PathBuf}};
const VERSION: &str = "0.0.38";
// Compiled into the executable, rather than inferred from the name of the IPA.
const BUILD_ID: &str = match option_env!("MOJAVE_BUILD_ID") { Some(id)=>id, None=>"local build; identity unavailable" };
// Optional reproducible testing configuration, loaded once at launch from Documents.
// Never changes saved graphics settings or overrides the thermal safety cap.
#[derive(serde::Deserialize,Default)]
#[serde(default,deny_unknown_fields)]
struct Benchmark { metal_pass_packing:Option<bool>, hierarchical_occlusion:Option<bool>, static_lod_batching:Option<bool>, reuse_early_depth_pyramid:Option<bool>, sustained_workload:Option<bool>, native_icb_compaction:Option<bool>, native_depth_icb:Option<bool>, cross_camera_encoder:Option<bool>, drawable_latency:Option<u32>, fixed_resolution:bool, preserve_output_resolution:bool, frame_cap:Option<u32>, late_drawable:Option<bool>, graph_backpressure:Option<bool>, handoff_pacing:Option<bool>, native_display_pacing:Option<bool>, completion_gpu_poll:Option<bool>, completion_batching:Option<bool>, render_idle_park:Option<bool>, merge_late_flush:Option<bool>, idle_finalization:Option<bool>, fused_present:Option<bool>, baseline_cpu_pools:bool, compute_workers:Option<usize>, vector_reverb:Option<bool>, batch_metal_bindings:Option<bool>, reuse_metal_declarations:Option<bool>, icb_min_batch:Option<u32>, covered_particle_builds:Option<bool>, indexed_created_actors:Option<bool>, retained_process_cells:Option<bool>, retained_living_pose:Option<bool>, prepass_batching:Option<bool>, material_free_motion:Option<bool>, parallel_update:bool, full_render_diagnostics:bool, gpu_occlusion:Option<bool>, taa_resource_reuse:Option<bool>, indexed_first_person_culling:Option<bool>, blur_resource_reuse:Option<bool>, stream_scratch_reuse:Option<bool>, bounded_cell_admission:Option<bool>, thermal_speculation:Option<bool>, indexed_texture_publication:Option<bool>, indexed_model_completion:Option<bool>, indexed_actor_completion:Option<bool>, metal_attachment_diagnostics:Option<bool>, platinum_shadow:bool, platinum_asset_capture:bool, platinum_preview:bool, platinum_resident_draw:bool, platinum_gpu_preview:bool, platinum_phase4_live:bool, platinum_gameplay_renderer:Option<bool>, shared_camera_encoder:Option<bool>, batch_encoder_finish:Option<bool>, empty_graph_elision:Option<bool>, fused_main_pass:Option<bool>, transient_2d_depth:Option<bool>, final_prepass_only:Option<bool>, indirect_consumer_scope:Option<bool>, native_icb:Option<bool>, fragment_argument_buffers:Option<bool>, persistent_hiz:Option<bool>, rigid_residency:Option<bool>, sgsr_fused_depth:Option<bool>, sgsr_skip_depth_expansion:Option<bool>, compact_depth_expansion:Option<bool>, full_output_grade_fusion:Option<bool>, late_direct_output:Option<bool>, sgsr_marked_alpha:Option<bool>, sparse_transforms:Option<bool>, visibility_reuse:Option<bool>, shadow_candidate_reuse:Option<bool>, transform_worker_park:Option<bool>, indexed_game_sync:Option<bool>, idle_skin:Option<bool>, idle_buffer_jobs:Option<bool>, group_geometry_uploads:Option<bool>, quiet_menu:Option<bool>, idle_mesh_bindings:Option<bool>, bounded_depth_tail:Option<bool>, skin_extent:Option<bool>, dirty_skin_upload:Option<bool>, dirty_raw_uploads:Option<bool>, direct_sparse_uploads:Option<bool>, batched_dirty_trees:Option<bool>, demand_transmission:Option<bool> }
static BENCHMARK: std::sync::OnceLock<Benchmark> = std::sync::OnceLock::new();
// fixed_resolution remains accepted for older benchmark files; benchmarks hold the selected resolution.
pub(crate) fn benchmark_parallel_update()->bool { BENCHMARK.get().is_some_and(|b|b.parallel_update) }
fn device_model() -> Option<String> {
    let mut name: libc::utsname=unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut name) } != 0 { return None; }
    let end=name.machine.iter().position(|&c|c==0)?;
    let bytes:Vec<u8>=name.machine[..end].iter().map(|&c|c as u8).collect();
    String::from_utf8(bytes).ok()
}
#[path = "ios_hardware_policy.rs"]
mod hardware_policy;
use hardware_policy::select_a19_profile;
pub(crate) use hardware_policy::{A19_IO,A19_ASYNC,A19_COMPUTE,A19_RAYON,A19_BEVY_TOTAL};
static A19_PROFILE:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
static DUO_DISPLAY_PROFILE:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
pub(crate) fn duo_display_profile()->bool {
    *DUO_DISPLAY_PROFILE.get_or_init(|| {
        #[cfg(target_abi="sim")]
        if let Ok(model)=std::env::var("SIMULATOR_MODEL_IDENTIFIER") {
            return hardware_policy::select_duo_display(&model);
        }
        hardware_policy::select_duo_display(&device_model().unwrap_or_default())
    })
}
pub(crate) fn a19_profile()->bool { *A19_PROFILE.get_or_init(||select_a19_profile(&device_model().unwrap_or_default(),std::thread::available_parallelism().ok().map(|n|n.get()),BENCHMARK.get().is_some_and(|b|b.baseline_cpu_pools))) }
pub(crate) fn benchmark_cap(requested:u32)->u32 { crate::mobile_performance::ios_frame_cap(BENCHMARK.get().and_then(|b|b.frame_cap).unwrap_or(requested)) }
pub(crate) fn a19_compute_workers()->usize { hardware_policy::compute_workers(BENCHMARK.get().and_then(|b|b.compute_workers)) }
pub(crate) fn benchmark_active()->bool { BENCHMARK.get().is_some() }
pub(crate) fn thermal_speculation_enabled()->bool {
    platinum_gameplay_renderer_enabled() && BENCHMARK.get().map_or(true, |b| b.thermal_speculation.unwrap_or(b.sustained_workload.unwrap_or(false)))
}
pub(crate) fn benchmark_sustained_workload()->bool { BENCHMARK.get().and_then(|b|b.sustained_workload).unwrap_or(false) }
pub(crate) fn handoff_pacing_enabled()->bool {
    a19_profile() && platinum_gameplay_renderer_enabled()
        && BENCHMARK.get().and_then(|b|b.handoff_pacing).unwrap_or(true)
}
// Stage 10: request native admission on the eligible A19 gameplay path.
// Timer admission remains the watchdog and fallback for other caps or benchmarks.
pub(crate) fn native_display_pacing_requested()->bool {
    handoff_pacing_enabled()
        && BENCHMARK.get().map_or(true,|b|b.native_display_pacing.unwrap_or(!b.full_render_diagnostics))
}
pub(crate) fn completion_driven_gpu_poll()->bool {
    BENCHMARK.get().and_then(|b|b.completion_gpu_poll).unwrap_or(true)
}
pub(crate) fn platinum_gameplay_renderer_enabled()->bool { BENCHMARK.get().and_then(|b|b.platinum_gameplay_renderer).unwrap_or(true) }
pub(crate) fn platinum_shadow_enabled()->bool { BENCHMARK.get().is_some_and(|b|b.platinum_shadow) }
pub(crate) fn platinum_asset_capture_enabled()->bool { BENCHMARK.get().is_some_and(|b|b.platinum_asset_capture) }
pub(crate) fn platinum_preview_enabled()->bool { BENCHMARK.get().is_some_and(|b|b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_preview&&!b.platinum_gpu_preview) }
pub(crate) fn platinum_resident_draw_enabled()->bool { BENCHMARK.get().is_some_and(|b|b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_resident_draw&&!b.platinum_preview&&!b.platinum_gpu_preview) }
pub(crate) fn platinum_phase4_live_enabled()->bool { BENCHMARK.get().is_some_and(|b|b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_phase4_live&&!b.platinum_preview&&!b.platinum_gpu_preview&&!b.platinum_resident_draw) }
pub(crate) fn platinum_gpu_preview_enabled()->bool { BENCHMARK.get().is_some_and(|b|b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_gpu_preview) }
// Independent rollback of TAA allocation/binding reuse without a new IPA.
pub(crate) fn taa_resource_reuse()->bool { BENCHMARK.get().and_then(|b|b.taa_resource_reuse).unwrap_or(true) }
pub(crate) fn indexed_first_person_culling()->bool { BENCHMARK.get().and_then(|b|b.indexed_first_person_culling).unwrap_or(true) }
pub(crate) fn blur_resource_reuse()->bool { BENCHMARK.get().and_then(|b|b.blur_resource_reuse).unwrap_or(true) }
pub(crate) fn stream_scratch_reuse()->bool { BENCHMARK.get().and_then(|b|b.stream_scratch_reuse).unwrap_or(true) }
pub(crate) fn bounded_cell_admission_enabled()->bool { BENCHMARK.get().map_or(true,|b|b.bounded_cell_admission.unwrap_or(!b.baseline_cpu_pools && !b.full_render_diagnostics)) }
// Temporary diagnostic IPA: only the detected Duo opts into this instrumentation.
// Revert this switch for the production performance build after the startup investigation.
const DUO_STARTUP_DIAGNOSTIC_BUILD: bool = true;
fn duo_startup_diagnostic() -> bool { DUO_STARTUP_DIAGNOSTIC_BUILD && duo_display_profile() }
pub(crate) fn metal_attachment_diagnostics()->bool { duo_startup_diagnostic() || BENCHMARK.get().is_some_and(|b|b.metal_attachment_diagnostics.unwrap_or(b.full_render_diagnostics)) }
fn benchmark_setup(doc:&Path)->String {
    // Config B: three drawables, direct output. Retain the previous path on other hardware.
    // Hardware selection is independent of the benchmark CPU-pool override.
    let direct_default=select_a19_profile(&device_model().unwrap_or_default(),std::thread::available_parallelism().ok().map(|n|n.get()),false);
    let default_late=!direct_default;
    std::env::set_var("NVF_SWAPCHAIN_LATENCY","2");
    std::env::set_var("NVF_IOS_LATE_DRAWABLE",if default_late {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_GRAPH_BACKPRESSURE","0");
    std::env::set_var("NVF_PLATINUM_RENDER_IDLE_PARK","1");
    std::env::set_var("NVF_PLATINUM_COMPLETION_BATCHING","1");
    std::env::set_var("NVF_PLATINUM_INDEXED_TEXTURE_PUBLICATION","1");
    std::env::set_var("NVF_PLATINUM_INDEXED_MODEL_COMPLETION","1");
    std::env::set_var("NVF_PLATINUM_INDEXED_ACTOR_COMPLETION","1");
    std::env::set_var("NVF_PLATINUM_MERGE_LATE_FLUSH","1");
    std::env::set_var("NVF_PLATINUM_IDLE_FINALIZATION","1");
    std::env::set_var("NVF_PLATINUM_FUSED_PRESENT","1");
    std::env::set_var("NVF_IOS_CPU_DIAGNOSTIC_STRIDE","4");
    let startup_diagnostic = duo_startup_diagnostic();
    std::env::set_var("NVF_IOS_STARTUP_METAL_TRACE", if startup_diagnostic {"1"} else {"0"});
    std::env::set_var("NVF_IOS_METAL_ATTACHMENT_DIAGNOSTICS",if startup_diagnostic {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_GAMEPLAY_RENDERER","1");
    // A19 comparison: ordered camera recording reduces actual Metal
    // submissions, not just CPU encoder-finish tasks. Older devices retain
    // their established path; benchmark overrides are applied below.
    std::env::set_var("NVF_PLATINUM_SHARED_CAMERA_ENCODER",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_BATCH_FINISH","1");
    std::env::set_var("NVF_PLATINUM_METAL_PASS_PACKING",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_EMPTY_GRAPH_ELISION","1");
    std::env::set_var("NVF_PLATINUM_FUSED_MAIN_PASS","1");
    std::env::set_var("NVF_PLATINUM_DEMAND_TRANSMISSION","1");
    std::env::set_var("NVF_PLATINUM_TRANSIENT_2D",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_FINAL_PREPASS_ONLY","1");
    std::env::set_var("NVF_PLATINUM_INDIRECT_SCOPE","1");
    // Native ICB is requested by default on iOS; the HAL retains hardware,
    // validation, preparation and consumer gates and the ordinary draw fallback.
    // Explicit native_icb:false in the Documents benchmark file rolls it back.
    std::env::set_var("NVF_PLATINUM_NATIVE_ICB","1");
    // Only the known A19 profile tries automatic detection. Metal checks
    // ordinary and ICB variants before committing to an adapter-wide layout.
    let fragment_mode = if direct_default { "auto" } else { "0" };
    std::env::set_var("NVF_PLATINUM_FRAGMENT_ARGUMENT_BUFFERS", fragment_mode);
    std::env::set_var("NVF_PLATINUM_PERSISTENT_HIZ","1");
    std::env::set_var("NVF_PLATINUM_REUSE_EARLY_DEPTH_PYRAMID",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_RIGID_RESIDENCY","1");
    std::env::set_var("NVF_PLATINUM_SGSR_FUSED_DEPTH",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_SGSR_SKIP_EXPANSION","1");
    std::env::set_var("NVF_PLATINUM_COMPACT_DEPTH_EXPANSION","1");
    std::env::set_var("NVF_PLATINUM_FULL_GRADE","1");
    // Preserve late drawable acquisition but render the final replace pass
    // directly to it whenever the graph proves a single output writer.
    std::env::set_var("NVF_PLATINUM_LATE_DIRECT",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_SGSR_MARKED_ALPHA","1");
    std::env::set_var("NVF_PLATINUM_SPARSE_TRANSFORMS","1");
    std::env::set_var("NVF_PLATINUM_VISIBILITY_REUSE","1");
    std::env::set_var("NVF_PLATINUM_SHADOW_CANDIDATE_REUSE","1");
    std::env::set_var("NVF_PLATINUM_TRANSFORM_WORKER_PARK","1");
    std::env::set_var("NVF_PLATINUM_INDEXED_GAME_SYNC","1");
    std::env::set_var("NVF_PLATINUM_IDLE_SKIN","1");
    std::env::set_var("NVF_PLATINUM_IDLE_BUFFER_JOBS","1");
    std::env::set_var("NVF_PLATINUM_QUIET_MENU","1");
    std::env::set_var("NVF_PLATINUM_IDLE_MESH_BINDINGS","1");
    std::env::set_var("NVF_PLATINUM_BOUNDED_DEPTH_TAIL",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_SKIN_EXTENT","1");
    std::env::set_var("NVF_PLATINUM_DIRTY_SKIN",if direct_default {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_DIRTY_RAW_UPLOADS","1");
    std::env::set_var("NVF_PLATINUM_DIRECT_SPARSE","1");
    std::env::set_var("NVF_PLATINUM_BATCHED_DIRTY_TREES",if direct_default {"1"} else {"0"});
    let path=doc.join("Mojave-Benchmark.json");
    if !path.exists(){return format!("benchmark=off drawable_latency=2 late_drawable_requested={default_late} gpu_occlusion_override=None taa_resource_reuse=true indexed_first_person_culling=true blur_resource_reuse=true stream_scratch_reuse=true metal_attachment_diagnostics={startup_diagnostic} startup_metal_trace={startup_diagnostic} cpu_only_render_publish_stride=4 native_icb_requested=true fragment_argument_buffers_mode={fragment_mode}");}
    let value=fs::metadata(&path).ok().filter(|m|m.len()<=4096).and_then(|_|fs::read(&path).ok())
        .and_then(|data|serde_json::from_slice::<Benchmark>(&data).ok())
        .filter(|b|b.drawable_latency.is_none_or(|n|matches!(n,1|2)) && b.frame_cap.is_none_or(|n|matches!(n,30|60|90|120)));
    let Some(mut b)=value else {return format!("benchmark=invalid_config_ignored drawable_latency=2 late_drawable_requested={default_late} gpu_occlusion_override=None taa_resource_reuse=true indexed_first_person_culling=true blur_resource_reuse=true stream_scratch_reuse=true metal_attachment_diagnostics={startup_diagnostic} startup_metal_trace={startup_diagnostic} cpu_only_render_publish_stride=4 native_icb_requested=true fragment_argument_buffers_mode={fragment_mode}");};
    // Keep other fields in older benchmark files; obsolete high caps become 60.
    b.frame_cap=b.frame_cap.map(crate::mobile_performance::ios_frame_cap);
    if let Some(n)=b.drawable_latency { std::env::set_var("NVF_SWAPCHAIN_LATENCY",n.to_string()); }
    let late=b.late_drawable.unwrap_or(default_late);
    if let Some(on)=b.gpu_occlusion { std::env::set_var("NVF_OCCLUSION_CULLING",if on {"1"} else {"0"}); }
    std::env::set_var("NVF_IOS_LATE_DRAWABLE",if late {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_GRAPH_BACKPRESSURE",if b.graph_backpressure.unwrap_or(false) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_RENDER_IDLE_PARK",if b.render_idle_park.unwrap_or(!b.baseline_cpu_pools) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_COMPLETION_BATCHING",if b.completion_batching.unwrap_or(!b.baseline_cpu_pools) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_INDEXED_TEXTURE_PUBLICATION",if b.indexed_texture_publication.unwrap_or(!b.baseline_cpu_pools && !b.full_render_diagnostics) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_INDEXED_MODEL_COMPLETION",if b.indexed_model_completion.unwrap_or(!b.baseline_cpu_pools && !b.full_render_diagnostics) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_INDEXED_ACTOR_COMPLETION",if b.indexed_actor_completion.unwrap_or(!b.baseline_cpu_pools && !b.full_render_diagnostics) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_MERGE_LATE_FLUSH",if b.merge_late_flush.unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_IDLE_FINALIZATION",if b.idle_finalization.unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_FUSED_PRESENT",if b.fused_present.unwrap_or(true) {"1"} else {"0"});
    let attachment_diagnostics = startup_diagnostic || b.metal_attachment_diagnostics.unwrap_or(b.full_render_diagnostics);
    std::env::set_var("NVF_IOS_METAL_ATTACHMENT_DIAGNOSTICS",if attachment_diagnostics {"1"} else {"0"});
    let stride=if b.full_render_diagnostics {1} else {4};
    std::env::set_var("NVF_IOS_CPU_DIAGNOSTIC_STRIDE",stride.to_string());
    let report=format!("benchmark=on drawable_latency={:?} fixed_resolution={} requested_cap_override={:?} late_drawable_requested={} thermal_protection=active baseline_cpu_pools={} parallel_update={} cpu_only_render_publish_stride={stride} gpu_occlusion_override={:?} taa_resource_reuse={} indexed_first_person_culling={} blur_resource_reuse={} stream_scratch_reuse={} metal_attachment_diagnostics={attachment_diagnostics} startup_metal_trace={startup_diagnostic}",b.drawable_latency.or(Some(2)),b.fixed_resolution,b.frame_cap,late,b.baseline_cpu_pools,b.parallel_update,b.gpu_occlusion,b.taa_resource_reuse.unwrap_or(true),b.indexed_first_person_culling.unwrap_or(true),b.blur_resource_reuse.unwrap_or(true),b.stream_scratch_reuse.unwrap_or(true));
    let gpu_preview=b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_gpu_preview;
    let preview=b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_preview&&!gpu_preview;
    let resident=b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_resident_draw&&!b.platinum_preview&&!gpu_preview;
    let phase4_live=b.platinum_shadow&&b.platinum_asset_capture&&b.platinum_phase4_live&&!b.platinum_preview&&!b.platinum_gpu_preview&&!b.platinum_resident_draw;
    let gameplay=b.platinum_gameplay_renderer.unwrap_or(true);
    std::env::set_var("NVF_PLATINUM_GAMEPLAY_RENDERER",if gameplay{"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SHARED_CAMERA_ENCODER",if b.shared_camera_encoder.unwrap_or(direct_default && gameplay && !b.baseline_cpu_pools && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_BATCH_FINISH",if b.batch_encoder_finish.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_METAL_PASS_PACKING",
        if gameplay && b.metal_pass_packing.unwrap_or(direct_default && !b.full_render_diagnostics && !b.baseline_cpu_pools) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_EMPTY_GRAPH_ELISION",if b.empty_graph_elision.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_FUSED_MAIN_PASS",if b.fused_main_pass.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_DEMAND_TRANSMISSION",if b.demand_transmission.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_TRANSIENT_2D",if b.transient_2d_depth.unwrap_or(direct_default && gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_FINAL_PREPASS_ONLY",if b.final_prepass_only.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_INDIRECT_SCOPE",if b.indirect_consumer_scope.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_HIERARCHICAL_OCCLUSION",if b.hierarchical_occlusion.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_STATIC_LOD_BATCHING",if b.static_lod_batching.unwrap_or(true){"1"}else{"0"});
    let native_icb_requested = gameplay && b.native_icb.unwrap_or(true);
    std::env::set_var("NVF_PLATINUM_NATIVE_ICB",if native_icb_requested{"1"}else{"0"});
    let fragment_mode = match (native_icb_requested, b.fragment_argument_buffers) {
        (false, _) | (_, Some(false)) => "0",
        (true, Some(true)) => "1",
        (true, None) if b.baseline_cpu_pools || b.full_render_diagnostics => "0",
        _ => fragment_mode,
    };
    std::env::set_var("NVF_PLATINUM_FRAGMENT_ARGUMENT_BUFFERS", fragment_mode);
    std::env::set_var("NVF_PLATINUM_ICB_COMPACTION",if b.native_icb_compaction.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_DEPTH_ICB",if b.native_depth_icb.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_CROSS_CAMERA_ENCODER",if b.cross_camera_encoder.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_PERSISTENT_HIZ",if b.persistent_hiz.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_REUSE_EARLY_DEPTH_PYRAMID",
        if gameplay && b.reuse_early_depth_pyramid.unwrap_or(direct_default && !b.full_render_diagnostics && !b.baseline_cpu_pools) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_RIGID_RESIDENCY",if b.rigid_residency.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SGSR_FUSED_DEPTH",if b.sgsr_fused_depth.unwrap_or(direct_default && gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SGSR_SKIP_EXPANSION",if b.sgsr_skip_depth_expansion.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_COMPACT_DEPTH_EXPANSION",if b.compact_depth_expansion.unwrap_or(gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_FULL_GRADE",if b.full_output_grade_fusion.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_LATE_DIRECT",if b.late_direct_output.unwrap_or(direct_default && gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SGSR_MARKED_ALPHA",if b.sgsr_marked_alpha.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SPARSE_TRANSFORMS",if b.sparse_transforms.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_VISIBILITY_REUSE",if b.visibility_reuse.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SHADOW_CANDIDATE_REUSE",if b.shadow_candidate_reuse.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_TRANSFORM_WORKER_PARK",if b.transform_worker_park.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_INDEXED_GAME_SYNC",if b.indexed_game_sync.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_IDLE_SKIN",if b.idle_skin.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_IDLE_BUFFER_JOBS",if b.idle_buffer_jobs.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_GROUP_GEOMETRY_UPLOADS",if b.group_geometry_uploads.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_QUIET_MENU",if b.quiet_menu.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_IDLE_MESH_BINDINGS",if b.idle_mesh_bindings.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_BOUNDED_DEPTH_TAIL",if b.bounded_depth_tail.unwrap_or(direct_default && gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_SKIN_EXTENT",if b.skin_extent.unwrap_or(true){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_DIRTY_SKIN",if b.dirty_skin_upload.unwrap_or(direct_default && gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_DIRTY_RAW_UPLOADS",if b.dirty_raw_uploads.unwrap_or(gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_DIRECT_SPARSE",if b.direct_sparse_uploads.unwrap_or(gameplay && !b.full_render_diagnostics){"1"}else{"0"});
    std::env::set_var("NVF_PLATINUM_BATCHED_DIRTY_TREES",if b.batched_dirty_trees.unwrap_or(direct_default && gameplay && !b.baseline_cpu_pools && !b.full_render_diagnostics){"1"}else{"0"});
    let _=BENCHMARK.set(b);
    format!("{report} platinum_preview={preview} platinum_resident_draw={resident} platinum_gpu_preview={gpu_preview} platinum_phase4_live={phase4_live} platinum_gameplay_renderer={gameplay} native_icb_requested={native_icb_requested} fragment_argument_buffers_mode={fragment_mode}")
}
static RESTART_NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
pub(crate) fn notice(message: String) { if let Ok(mut n) = RESTART_NOTICE.lock() { *n = Some(message); } }
#[derive(Component)]
pub(crate) struct RestartNotice;
pub(crate) fn show_restart_notice(mut commands: Commands, old: Query<Entity, With<RestartNotice>>) {
    let message = RESTART_NOTICE.lock().ok().and_then(|mut n| n.take());
    let Some(message) = message else { return; };
    for e in &old { commands.entity(e).despawn(); }
    commands.spawn((RestartNotice, Text::new(message), TextFont { font_size: FontSize::Px(17.0), ..default() }, TextColor(Color::WHITE), BackgroundColor(Color::srgba(0.02,0.08,0.03,0.96)), Node { position_type: PositionType::Absolute, left: Val::Percent(16.0), right: Val::Percent(16.0), top: Val::Percent(15.0), padding: UiRect::all(Val::Px(12.0)), ..default() }, GlobalZIndex(5000), Pickable::IGNORE));
}
/// winit's iOS event loop cannot be unwound like a desktop window. Honor
/// an explicit successful AppExit only after the save writer and clean-exit
/// log have run. No private UIKit selector, second UIApplicationMain or restart.
pub(crate) fn finish_user_exit(mut exit: MessageReader<AppExit>) {
    if exit.read().any(|event| *event == AppExit::Success) {
        crate::gpu_poll::stop();
        std::process::exit(0);
    }
}

fn documents() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).or_else(std::env::home_dir).map(|p|p.join("Documents"))
}
fn marker() -> Option<PathBuf> { documents().map(|p|p.join("NVForever").join("mojave-next-launch.json")) }
/// The original save system writes saves normally; iOS cannot launch a successor process.
pub(crate) fn queue_restart(save: Option<&Path>) -> Result<(),String> {
    let p=marker().ok_or("sandbox unavailable")?;
    if let Some(save) = save { if !save.is_file() { return Err(format!("Save not found: {}", save.display())); } }
    if let Some(parent) = p.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    let bytes=serde_json::to_vec(&save).map_err(|e|e.to_string())?;
    let temp=p.with_extension("tmp");
    fs::write(&temp,bytes).map_err(|e|e.to_string())?;
    fs::rename(&temp,&p).map_err(|e|e.to_string())
}
// Synchronous, startup-only checkpoints survive ordinary early exits and
// process termination even before the normal run logger has been installed.
pub(crate) fn startup_checkpoint(message: &str) {
    use std::io::Write as _;
    if let Some(doc) = documents() {
        if let Ok(mut out) = fs::OpenOptions::new().append(true).open(doc.join("Mojave-Engine-Diagnostics.txt")) {
            let _ = writeln!(out, "startup: {}", crate::crash::redact(message));
        }
    }
}

pub fn run() -> AppExit {
    let Some(doc)=documents() else { return AppExit::error(); };
    let home=doc.join("NVForever");
    let game=doc.join("Game");
    if fs::create_dir_all(&home).and_then(|_|fs::create_dir_all(game.join("Data"))).is_err() { return AppExit::error(); }
    let benchmark=benchmark_setup(&doc);
    std::env::set_var("NVF_PLATINUM_BATCH_METAL_BINDINGS",if BENCHMARK.get().and_then(|b|b.batch_metal_bindings).unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_REUSE_METAL_DECLARATIONS",if BENCHMARK.get().and_then(|b|b.reuse_metal_declarations).unwrap_or(true) {"1"} else {"0"});
    let icb_min = BENCHMARK.get().and_then(|b|b.icb_min_batch).filter(|n|matches!(*n,16|24|32)).unwrap_or(32);
    std::env::set_var("NVF_PLATINUM_ICB_MIN_BATCH",icb_min.to_string());
    std::env::set_var("NVF_PLATINUM_COVERED_PARTICLES",if BENCHMARK.get().and_then(|b|b.covered_particle_builds).unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_INDEXED_CREATED_ACTORS",if BENCHMARK.get().and_then(|b|b.indexed_created_actors).unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_RETAINED_PROCESS_CELLS",if BENCHMARK.get().and_then(|b|b.retained_process_cells).unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_RETAINED_LIVING_POSE",if BENCHMARK.get().and_then(|b|b.retained_living_pose).unwrap_or(true) {"1"} else {"0"});

    std::env::set_var("NVF_PLATINUM_PREPASS_BATCHING",if BENCHMARK.get().and_then(|b|b.prepass_batching).unwrap_or(true) {"1"} else {"0"});
    std::env::set_var("NVF_PLATINUM_MATERIAL_FREE_MOTION",if BENCHMARK.get().and_then(|b|b.material_free_motion).unwrap_or(true) {"1"} else {"0"});
    // Candidate is independently selectable for matched scalar/SIMD traces.
    // Keep the default scalar until equivalence and power tests pass.
    nvf_play::reverb::configure_vector_combs(BENCHMARK.get().and_then(|b|b.vector_reverb).unwrap_or(false));
    // Count separation work once per pass, not once per actor or pair.
    fnv_ai::apart::probe::enable();
    let model=device_model().unwrap_or_else(||"unknown".into());
    let profile=if a19_profile() {"a19-compute-balanced"} else {"baseline"};
    // Shared with the vendored render thread, before any worker starts.
    std::env::set_var("NVF_IOS_NATIVE_WORKER_QOS", if a19_profile() {"1"} else {"0"});
    let log=doc.join("Mojave-Engine-Diagnostics.txt");
    let _=fs::write(&log,format!("Platinum Engine {VERSION}\nDiagnostics schema 3\nBuild identity: {BUILD_ID}\n{benchmark}\nShared NVForever runtime\nNative ARM64 / Metal\nGame data read-only\nSession start unix_ms={}\n", unix_ms()));
    // Record the build's declared target and the actual compile-time feature flags once.
    // The available parallelism is an OS estimate, not measured P/E-core residency.
    use std::io::Write as _;
    if let Ok(mut out) = fs::OpenOptions::new().append(true).open(&log) {
        let _ = writeln!(out, "compiler profile={} requested_cpu={} neon={} debug_assertions={} available_parallelism={:?}",
            option_env!("PLATINUM_IOS_PROFILE").unwrap_or("unspecified"),
            option_env!("PLATINUM_IOS_CPU").unwrap_or("unspecified"),
            cfg!(target_feature = "neon"), cfg!(debug_assertions),
            std::thread::available_parallelism().ok().map(|n| n.get()));
        let pools=if a19_profile(){format!("io={A19_IO},async={A19_ASYNC},compute={},rayon_default={A19_RAYON}",a19_compute_workers())}else{"bevy_default".into()};
        let _=writeln!(out,"hardware model={} runtime_cpu_profile={} requested_pools={} parallel_update_benchmark={} affinity=os_managed native_worker_qos_requested={}",model,profile,pools,benchmark_parallel_update(),a19_profile());
        let _=writeln!(out,"audio_dsp vector_reverb={} silent_late_network_bypass=true",nvf_play::reverb::vector_combs_enabled());
    }
    // Before the engine creates worker threads. Keep the established iOS landscape adapter.
    std::env::set_var("MOJAVE_LANDSCAPE","1");
    // Only the Duo enables the new foldable orientation/control policy.
    // The common scene lifecycle and all performance defaults remain universal.
    if duo_display_profile() {
        std::env::set_var("NVF_IOS_ADAPTIVE_ORIENTATIONS","1");
    } else {
        std::env::remove_var("NVF_IOS_ADAPTIVE_ORIENTATIONS");
    }
    if let Ok(mut out)=fs::OpenOptions::new().append(true).open(&log) {
        let _=writeln!(out,"display_profile={}",if duo_display_profile() {"duo-adaptive"} else {"conventional-landscape"});
    }
    std::env::set_var("NVFOREVER_HOME",&home);
    std::env::set_var("NVF_REPORTS","0");
    std::env::set_var("WGPU_BACKEND","metal");
    // Apply output scale to the actual UIKit view before Winit/Metal creation.
    // Existing benchmark configs keep native backing resolution for comparisons.
    let output=nvf_play::settings::SettingsFile::for_run(false).0
        .and_then(|p|fs::read_to_string(p).ok())
        .and_then(|ini|fnv_install::ini_get(&ini,nvf_play::settings::SECTION,"mobile-output-resolution"))
        .and_then(|name|crate::mobile_performance::OutputResolution::from_name(&name))
        .unwrap_or_default();
    let benchmark_native_override=benchmark_active()
        && !BENCHMARK.get().is_some_and(|b|b.preserve_output_resolution);
    let output_scale=if benchmark_native_override {None}else{output.content_scale()};
    if let Some(scale)=output_scale {std::env::set_var("NVF_IOS_OUTPUT_CONTENT_SCALE",scale);}
    else {std::env::remove_var("NVF_IOS_OUTPUT_CONTENT_SCALE");}
    // The earlier direct-output A19 baseline used an accidentally native-sized
    // Low drawable. At the corrected 1.5x output the late copy has one quarter
    // of that pixel payload. Queue the scene before requesting the drawable.
    // Keep explicit benchmark choices and direct output at higher A19 sizes.
    std::env::remove_var("NVF_IOS_LATE_DRAWABLE_MAX_PIXELS");
    if !benchmark_active() && output_scale == Some("1.5") {
        std::env::set_var("NVF_IOS_LATE_DRAWABLE","1");
        // Fail back to direct output if UIKit ever reports an unexpectedly
        // large backing texture. This is a copy-cost ceiling, NOT a resolution
        // limit; do not alter the user's requested output or world dimensions.
        std::env::set_var("NVF_IOS_LATE_DRAWABLE_MAX_PIXELS","1500000");
    }
    let late_requested=std::env::var("NVF_IOS_LATE_DRAWABLE").is_ok_and(|v|v=="1");
    let graph_backpressure=std::env::var("NVF_PLATINUM_GRAPH_BACKPRESSURE").is_ok_and(|v|v=="1");
    if let Ok(mut out)=fs::OpenOptions::new().append(true).open(&log) {
        let _=writeln!(out,"output_resolution_startup={} content_scale={:?} benchmark_native_override={benchmark_native_override} late_drawable_final_request={late_requested} graph_backpressure={graph_backpressure}",output.name(),output_scale);
    }
    // Apply saved texture detail before any image loader or worker can run.
    // The ordinary settings loader reads the same canonical key later.
    let detail=nvf_play::settings::SettingsFile::for_run(false).0
        .and_then(|p|fs::read_to_string(p).ok())
        .and_then(|ini|fnv_install::ini_get(&ini,nvf_play::settings::SECTION,"mobile-texture-detail"));
    nvf_assets::texture::initialize_mobile_texture_detail(match detail.as_deref().map(str::trim) {
        Some("Half")=>1,Some("Quarter")=>2,
        None if !benchmark_active()=>2,
        _=>0,
    });
    if let Ok(mut out)=fs::OpenOptions::new().append(true).open(&log) {
        let _=writeln!(out,"texture_detail_startup_mip_skip={}",nvf_assets::texture::mobile_texture_detail());
    }
    // Preserve the existing panic handler until the ordinary crash reporter replaces it.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        startup_checkpoint(&format!("early panic: {info}"));
        previous_hook(info);
    }));
    startup_checkpoint("validating imported game data");
    let install=fnv_install::GameInstall::open(&game).and_then(|i|{i.check_files()?;Ok(i)});
    if let Err(e)=install {
        let message=format!("PLATINUM ENGINE {VERSION}\n{BUILD_ID}\n\nImport your own Fallout New Vegas files into\nPlatinum Engine / Game / Data in Files.\nClose and reopen Platinum Engine after copying.\n\n{e}");
        startup_checkpoint(&format!("game data validation failed: {e}"));
        startup_checkpoint("creating import-instructions app");
        let mut app=App::new();
        app.add_plugins(DefaultPlugins.set(WindowPlugin{primary_window:Some(Window{title:"Platinum Engine".into(),mode:bevy::window::WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Primary),prefers_status_bar_hidden:true,prefers_home_indicator_hidden:true,..default()}),..default()}));
        app.add_systems(Startup,move |mut commands:Commands|{commands.spawn(Camera2d);commands.spawn((Text::new(message.clone()),TextFont{font_size:FontSize::Px(18.0),..default()},Node{position_type:PositionType::Absolute,left:Val::Px(45.0),top:Val::Px(45.0),right:Val::Px(45.0),..default()}));});
        startup_checkpoint("running import-instructions app");
        let exit = app.run();
        startup_checkpoint(&format!("import-instructions app returned: success={}", exit == AppExit::Success));
        return exit;
    }
    startup_checkpoint("game data validated");
    let mut args=vec!["mojave".into(),"--data".into(),game.display().to_string(),"--play".into(),"--window".into(),"borderless".into(),"--msaa".into(),"1".into(),"--graphics".into(),"vanilla".into(),"--no-grass".into(),"--no-sun-shadows".into(),"--no-lodgen".into(),"--upscaler".into(),"off".into(),"--frame-generation".into(),"off".into()];
    // Start with the iOS factory 60 FPS / Low output / 60% world profile
    // before the settings rows are loaded. Existing saved choices remain canonical.
    if !benchmark_active() {
        let stored=nvf_play::settings::SettingsFile::for_run(false).0
            .and_then(|path|fs::read_to_string(path).ok()).unwrap_or_default();
        let has=|key|fnv_install::ini_get(&stored,nvf_play::settings::SECTION,key).is_some();
        if !has("upscaler") && !has("fsr-upscaling") {
            if let Some(index)=args.iter().position(|arg|arg=="--upscaler") {
                args[index+1]="sgsr2".into();
                args.extend(["--upscaler-quality".into(),"balanced".into()]);
            }
        }
        if !has("frame-cap") { args.extend(["--frame-cap".into(),"60".into()]); }
    }
    // Use authored New Game / save restoration rather than a fabricated quest checkpoint.
    let next=marker().and_then(|p| {let bytes=fs::read(&p).ok()?;let value=serde_json::from_slice::<Option<PathBuf>>(&bytes).ok()?;let _=fs::remove_file(p);Some(value)}).flatten();
    if let Some(save)=next {args.extend(["--load".into(),save.display().to_string()]);} else {args.push("--menu".into());}
    startup_checkpoint("entering shared runtime");
    let exit = crate::run_with_args(args);
    startup_checkpoint(&format!("shared runtime returned: success={}", exit == AppExit::Success));
    exit
}

// Public iOS thermal state via Foundation. The Objective-C message returns NSInteger.
#[link(name = "Foundation", kind = "framework")]
extern "C" {}
#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn sel_registerName(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn objc_msgSend(receiver: *mut std::ffi::c_void, selector: *mut std::ffi::c_void) -> usize;
}
// Apple's public pthread QoS API gives the scheduler workload intent, not
// core affinity. Set it once from the worker itself. Only independent
// diagnostic I/O is utility; mixed pools can service critical dependencies.
// Apple: https://developer.apple.com/videos/play/tech-talks/110147/
#[derive(Clone, Copy, Debug)]
pub(crate) enum WorkerQos { UserInitiated, Default, Utility }

pub(crate) fn apply_worker_qos(role: &str, qos: WorkerQos) {
    // Values from Darwin's public sys/qos.h (qos_class_t unsigned enum).
    extern "C" { fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: std::ffi::c_int) -> std::ffi::c_int; }
    let class = match qos {
        WorkerQos::UserInitiated => 0x19,
        WorkerQos::Default => 0x15,
        WorkerQos::Utility => 0x11,
    };
    let result = unsafe { pthread_set_qos_class_self_np(class, 0) };
    if result == 0 { bevy::log::info!("native iOS worker QoS: {role} {qos:?}"); }
    else { bevy::log::warn!("native iOS worker QoS: {role} {qos:?} failed ({result}); OS scheduling retained"); }
}

// Apple's public notification is delivered on an unspecified thread.
// The callback only increments an atomic; the main update reads Foundation.
static THERMAL_NOTIFICATION_GENERATION:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
unsafe extern "C" fn thermal_changed(_target:*mut std::ffi::c_void,_selector:*mut std::ffi::c_void,_notification:*mut std::ffi::c_void) {
    THERMAL_NOTIFICATION_GENERATION.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
}
pub(crate) fn thermal_notification_generation()->u64 {
    static REGISTERED:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    let _=REGISTERED.get_or_init(register_thermal_notification);
    THERMAL_NOTIFICATION_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}
fn register_thermal_notification()->bool {
    use std::ffi::{c_char,c_void};
    type Obj=*mut c_void;
    #[link(name="Foundation",kind="framework")]
    extern "C" { static NSProcessInfoThermalStateDidChangeNotification:Obj; }
    #[link(name="objc")]
    extern "C" {
        fn objc_allocateClassPair(superclass:Obj,name:*const c_char,extra:usize)->Obj;
        fn objc_registerClassPair(cls:Obj);
        fn objc_disposeClassPair(cls:Obj);
        fn class_addMethod(cls:Obj,selector:Obj,imp:unsafe extern "C" fn(),types:*const c_char)->bool;
    }
    // Apple requires reading thermalState before observer registration.
    if thermal_state().is_none() {return false;}
    unsafe {
        let superclass=objc_getClass(c"NSObject".as_ptr());
        let center_class=objc_getClass(c"NSNotificationCenter".as_ptr());
        if superclass.is_null() || center_class.is_null() {return false;}
        let center=objc_msgSend(center_class,sel_registerName(c"defaultCenter".as_ptr())) as Obj;
        let name=NSProcessInfoThermalStateDidChangeNotification;
        if center.is_null() || name.is_null() {return false;}
        let cls=objc_allocateClassPair(superclass,c"PlatinumThermalObserver".as_ptr(),0);
        if cls.is_null() {return false;}
        let sel=sel_registerName(c"platinumThermalChanged:".as_ptr());
        let imp=std::mem::transmute::<unsafe extern "C" fn(Obj,Obj,Obj),unsafe extern "C" fn()>(thermal_changed);
        if !class_addMethod(cls,sel,imp,c"v@:@".as_ptr()) {objc_disposeClassPair(cls);return false;}
        objc_registerClassPair(cls);
        let target=objc_msgSend(cls,sel_registerName(c"new".as_ptr())) as Obj;
        if target.is_null() {return false;}
        let add:unsafe extern "C" fn(Obj,Obj,Obj,Obj,Obj,Obj)=std::mem::transmute(objc_msgSend as *const ());
        // Process-lifetime observer: retain the single object from new.
        // No timers, threads, blocks or engine calls in the callback.
        add(center,sel_registerName(c"addObserver:selector:name:object:".as_ptr()),target,sel,name,std::ptr::null_mut());
        true
    }
}
pub(crate) fn thermal_state() -> Option<usize> {
    unsafe {
        let class = objc_getClass(c"NSProcessInfo".as_ptr());
        if class.is_null() { return None; }
        let object = objc_msgSend(class,sel_registerName(c"processInfo".as_ptr())) as *mut std::ffi::c_void;
        if object.is_null() { return None; }
        let state = objc_msgSend(object,sel_registerName(c"thermalState".as_ptr()));
        (state<=3).then_some(state)
    }
}
fn unix_ms() -> u128 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0,|d|d.as_millis()) }
pub(crate) fn process_cpu_seconds()->Option<f64> {
    cpu_seconds(libc::CLOCK_PROCESS_CPUTIME_ID)
}
fn cpu_seconds(clock:libc::clockid_t) -> Option<f64> {
    let mut t:libc::timespec=unsafe{std::mem::zeroed()};
    (unsafe { libc::clock_gettime(clock,&mut t) }==0 && (0..1_000_000_000).contains(&t.tv_nsec))
        .then(|| t.tv_sec as f64+t.tv_nsec as f64/1e9)
}
fn main_cpu_seconds()->Option<f64> {
    // Never compare clocks belonging to different worker threads.
    if unsafe{libc::pthread_main_np()}!=1{return None;}
    cpu_seconds(libc::CLOCK_THREAD_CPUTIME_ID)
}
#[derive(Default)]
pub(crate) struct PerformanceSample {
    elapsed: f32, frames: u32, peak: f32, slow: u32, samples: u32,
    durations: Vec<f32>, cpu_at: Option<f64>, thread_at: Option<f64>, cpu_wall_at:Option<std::time::Instant>, events: String,
    swap_totals:Option<(u64,u64,u64,u64)>,
    native_draw_totals: Option<[[u64;5];8]>,
    native_work_window: Option<([u64;5],[u64;8],[u64;4],[u64;3])>,
    icb_failure_examples_count: usize,
    state_changes:u32,
    camera_samples:u32, skyward_frames:u32, camera_forward_y_bounds:Option<(f32,f32)>,
    visible_mesh_material_pairs:std::collections::HashSet<(bevy::asset::AssetId<Mesh>,bevy::asset::AssetId<nvf_assets::NifMaterial>)>,
    state: Option<nvf_play::PlayState>, thermal: Option<usize>,
}
#[derive(Resource,Default)]
pub(crate) struct PhaseMeter { last:Option<std::time::Instant>, sums:[f64;6], frames:u32, frame_us:[u64;6] }
pub(crate) fn phase<const N:usize>(mut m:ResMut<PhaseMeter>) {
    let now=std::time::Instant::now();
    if N==0 { m.frame_us=[0;6]; }
    if let Some(i)=N.checked_sub(1) {if let Some(last)=m.last {let d=now.duration_since(last);m.sums[i]+=d.as_secs_f64();m.frame_us[i]=d.as_micros() as u64;profiler::phase(i,m.frame_us[i]);}}
    if N==6 {m.frames+=1;}
    m.last=Some(now);
}
// One bounded nonblocking channel. File IO and log-tail collection never run on the game thread.
static REPORT_DROPS:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
static WRITE_ERRORS:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
pub(crate) fn append_diagnostics(line:String) {
    use std::sync::{OnceLock,mpsc::{self,SyncSender},atomic::Ordering::Relaxed};
    static WRITER:OnceLock<Option<SyncSender<String>>>=OnceLock::new();
    let sender=WRITER.get_or_init(|| {
        let doc=documents()?;
        let (tx,rx)=mpsc::sync_channel::<String>(4);
        std::thread::Builder::new().name("mojave-diagnostics".into()).spawn(move ||{
            if a19_profile() { apply_worker_qos("diagnostics", WorkerQos::Utility); }
            use std::io::{Read,Seek,SeekFrom,Write};
            let mut offset=0u64;
            for mut report in rx {
                if let Some(path)=crate::crash::run_log_path() {
                    if let Ok(mut f)=fs::File::open(path) {
                        let end=f.metadata().map_or(offset,|m|m.len());
                        let start=offset.min(end).max(end.saturating_sub(16384));
                        if start>offset {report.push_str("Engine log: older bytes omitted to bound report size\n");}
                        if f.seek(SeekFrom::Start(start)).is_ok(){
                            let mut bytes=Vec::new();
                            if (&mut f).take(end.saturating_sub(start).min(16384)).read_to_end(&mut bytes).is_ok()&&!bytes.is_empty(){
                                report.push_str("Engine events (runtime log; asynchronously collected):\n");
                                report.push_str(&String::from_utf8_lossy(&bytes));report.push('\n');
                            }
                        }
                        offset=end;
                    }
                }
                let ok=fs::OpenOptions::new().append(true).open(doc.join("Mojave-Engine-Diagnostics.txt"))
                    .and_then(|mut f|f.write_all(report.as_bytes())).is_ok();
                if !ok {WRITE_ERRORS.fetch_add(1,Relaxed);}
            }
        }).ok()?;
        Some(tx)
    });
    if sender.as_ref().is_none_or(|tx|tx.try_send(line).is_err()){REPORT_DROPS.fetch_add(1,Relaxed);}
}
pub(crate) fn sample_performance(
    _main: bevy::ecs::system::NonSendMarker,
    time: Res<Time<Real>>, windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut s: Local<PerformanceSample>,
    (play, drawn, status, graphics, pace, sky, performance_shadows): (Option<Res<State<nvf_play::PlayState>>>, Option<Res<crate::upscaler::UpscaleDrawn>>, Option<Res<crate::upscaler::UpscalerStatus>>, Option<Res<crate::graphics::Graphics>>, Option<Res<crate::frame_pace::FramePace>>, Option<Res<crate::sky::SkyState>>, Option<Res<crate::shadow_rate::PerformanceShadows>>),
    store: Option<Res<bevy::diagnostic::DiagnosticsStore>>,
    mut physics: Option<ResMut<nvf_play::phys_load::PhysLoad>>,
    refs: Query<&nvf_play::RefVisual>, mut phases:ResMut<PhaseMeter>,
    (thermal_runtime,spatial,residents,actor_anim): (Option<Res<crate::mobile_performance::ThermalRuntime>>, Option<Res<crate::upscaler::sgsr2::SpatialScaling>>, Option<Res<crate::residents::Residents>>, Option<Res<crate::locomotion::ActorAnimCost>>),
    cameras:Query<(&Camera,Option<&GlobalTransform>,Has<crate::fly::FlyCam>,Has<bevy::render::occlusion_culling::OcclusionCulling>,Has<crate::taa::TemporalAa>,Has<bevy::post_process::auto_exposure::AutoExposure>,Has<bevy::render::camera::TemporalJitter>),With<Camera3d>>,
    skins:Query<Option<&bevy::camera::visibility::ViewVisibility>,With<bevy::mesh::skinning::SkinnedMesh>>,
    (streamer,meshes,refresh,stream_pace,model_cache): (Option<Res<crate::world::Streamer>>, Query<(&Mesh3d,Option<&bevy::camera::visibility::ViewVisibility>,Option<&MeshMaterial3d<nvf_assets::NifMaterial>>,Has<bevy::render::batching::NoAutomaticBatching>,Has<bevy::mesh::skinning::SkinnedMesh>),With<Mesh3d>>, Option<Res<crate::frame_pace::Refresh>>, Option<Res<crate::stream_pace::StreamPace>>, Option<Res<nvf_assets::model::ModelCache>>),
) {
    use std::fmt::Write as _;
    let Ok(w)=windows.single() else {return;};
    let dt=time.delta_secs();
    if !w.focused || !dt.is_finite() || dt<=0.0 || dt>3.0 {
        s.elapsed=0.0;s.frames=0;s.peak=0.0;s.slow=0;s.durations.clear();s.cpu_at=None;s.thread_at=None;s.cpu_wall_at=None;s.native_draw_totals=None;s.native_work_window=None;s.camera_samples=0;s.skyward_frames=0;s.camera_forward_y_bounds=None;phases.sums=[0.0;6];phases.frames=0;let _=crate::crash::alloc_snapshot();return;
    }
    let now_state=play.as_deref().map(|v|*v.get());
    if now_state!=s.state {
        s.state=now_state;s.state_changes+=1;
        let _=writeln!(s.events,"unix_ms={} event=play_state value={:?}",unix_ms(),now_state);
    }
    if dt>0.1 && s.events.len()<16384 { let _=writeln!(s.events,"unix_ms={} event=frame_stall ms={:.1} state={:?}",unix_ms(),dt*1000.0,now_state); }
    if s.cpu_wall_at.is_none() { s.cpu_at=cpu_seconds(libc::CLOCK_PROCESS_CPUTIME_ID);s.thread_at=main_cpu_seconds();s.cpu_wall_at=Some(std::time::Instant::now()); }
    s.elapsed+=dt;s.frames+=1;s.peak=s.peak.max(dt);
    if dt>0.025 {s.slow+=1;}
    if s.durations.len()<2048 { s.durations.push(dt); }
    // Camera-only sample per frame; count meshes only once per report below.
    // Positive Y means looking upward in Bevy world space. 0.866 ~= sin(60 degrees).
    let world_camera=cameras.iter().find(|(camera,_,world,_,_,_,_)|camera.is_active && *world);
    if let Some((_,Some(transform),_,_,_,_,_))=world_camera {
        let y=transform.forward().as_vec3().y;
        if y.is_finite() {
            let y=y.clamp(-1.0,1.0);
            s.camera_samples+=1;
            if y>=0.8660254 {s.skyward_frames+=1;}
            s.camera_forward_y_bounds=Some(s.camera_forward_y_bounds.map_or((y,y),|(lo,hi)|(lo.min(y),hi.max(y))));
        }
    }
    // Instrumenting every allocation across all workers is a profiling-only cost.
    let full_diagnostics=BENCHMARK.get().is_some_and(|b|b.full_render_diagnostics);
    if full_diagnostics && s.samples%6==0 && s.elapsed>=4.0 {crate::crash::alloc_sample(true);}
    if s.elapsed<5.0 {return;}
    // End allocation sampling before report formatting and census allocations.
    let (allocs,bytes,frees)=crate::crash::alloc_snapshot();
    let _collection=profiler::span(24);
    extern "C" {fn os_proc_available_memory()->usize;}
    let available=unsafe{os_proc_available_memory()}/(1024*1024);
    let thermal=thermal_state();
    if thermal!=s.thermal {s.thermal=thermal;let _=writeln!(s.events,"unix_ms={} event=thermal state={:?}",unix_ms(),thermal);}
    let cpu_now=cpu_seconds(libc::CLOCK_PROCESS_CPUTIME_ID);
    let thread_now=main_cpu_seconds();
    let now=std::time::Instant::now();
    let cpu_window=s.cpu_wall_at.replace(now).map(|at|now.duration_since(at).as_secs_f64());
    let thread_delta=s.thread_at.zip(thread_now).map(|(a,b)|b-a);
    let thread_ms=thread_delta.zip(cpu_window).filter(|(delta,wall)|*delta>=0.0&&*delta<=*wall+0.002).map(|(delta,_)|delta*1000.0/f64::from(s.frames.max(1)));
    s.thread_at=thread_now;
    let mut usage:libc::rusage=unsafe{std::mem::zeroed()};
    let peak_rss=(unsafe{libc::getrusage(libc::RUSAGE_SELF,&mut usage)}==0).then(||usage.ru_maxrss as u64/(1024*1024));
    let cpu=s.cpu_at.zip(cpu_now).map(|(a,b)|(b-a).max(0.0)*1000.0/f64::from(s.frames.max(1)));
    s.cpu_at=cpu_now;
    s.durations.sort_unstable_by(f32::total_cmp);
    let n=s.durations.len();
    let percentile=|q:f32| if n==0 {0.0} else {s.durations[((n-1) as f32*q) as usize]*1000.0};
    let p50=percentile(0.5);let p95=percentile(0.95);let p99=percentile(0.99);
    let misses=[1000.0/120.0,1000.0/90.0,1000.0/60.0,25.0,1000.0/30.0,50.0,100.0].map(|ms|s.durations.iter().filter(|&&d|d*1000.0>ms).count());
    let mut line=format!("unix_ms={} elapsed_s={:.2} state={:?} FPS={:.2} frames={} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2} peak_ms={:.2} >25ms={}/{} display={}x{} headroom_MiB={} process_cpu_ms_per_frame={:?} thermal={:?} visual_refs={} cap={:?}\n",
        unix_ms(),time.elapsed_secs_f64(),now_state,s.frames as f32/s.elapsed,s.frames,p50,p95,p99,s.peak*1000.0,s.slow,s.frames,w.physical_width(),w.physical_height(),available,cpu,thermal,refs.iter().count(),pace.as_deref().map(|p|p.cap));
    let _=writeln!(line,"main_thread_cpu_ms_per_frame={:?} avg_occupied_cpu_cores={:?} peak_rss_MiB={:?}",thread_ms,cpu.zip(cpu_window).filter(|(_,wall)|*wall>0.0).map(|(ms,wall)|ms*f64::from(s.frames)/1000.0/wall),peak_rss);
    let _=writeln!(line,"cpu_sample_window_s={cpu_window:?} main_clock_valid={} main_clock_source=darwin_main_thread",thread_ms.is_some());
    for (name, samples) in [
        ("render_coordinator", &bevy::render::pipelined_rendering::PLATINUM_RENDER_CPU),
        ("gpu_poll", &crate::gpu_poll::POLL_CPU),
    ] {
        if let Some(sample) = samples.latest() {
            let _=writeln!(line,"thread_cpu name={} cpu_ms={:.3} sample_window_s={:.3} iterations={} sample_age_s={:.3} cpu_ms_per_iteration={:.3} meaning=independent_thread_clock_not_aligned_to_main_window",
                name, sample.cpu_seconds * 1000.0, sample.wall_seconds, sample.iterations,
                sample.sampled_at.elapsed().as_secs_f64(), sample.cpu_seconds * 1000.0 / sample.iterations.max(1) as f64);
        } else {
            let _=writeln!(line,"thread_cpu name={} unavailable=true",name);
        }
    }
    if let Some(residents) = residents.as_deref() {
        let ai = residents.process_stats();
        let _ = writeln!(line, "npc_process cumulative_regional_updates={} cumulative_distant_updates={} cumulative_incoming_updates={} cumulative_walk_steps={} cumulative_patrol_paths_reused={}",
            ai.low_updates - ai.far_updates - ai.coming_updates, ai.far_updates, ai.coming_updates, ai.low_steps, ai.reused_patrol_paths);
    }
    let (passes, candidates, pairs)=fnv_ai::apart::probe::separations();
    let _=writeln!(line,"npc_separation cumulative_passes={} cumulative_geometric_candidates={} cumulative_pairs_tested={} cumulative_presence_reads={} meaning=work_counts_not_cpu_time",passes,candidates,pairs,fnv_ai::apart::probe::presence_reads());
    let (spatial_reused, presence_hits)=fnv_ai::apart::probe::reuse_counts();
    let checks=fnv_ai::apart::probe::actor_checks();
    let _=writeln!(line,"npc_separation_admission cumulative_actor_checks={checks} cumulative_actor_checks_avoided={} candidates_include_dead=true",candidates.saturating_sub(checks));
    let _=writeln!(line,"npc_separation_reuse cumulative_spatial_reused={} cumulative_presence_hits={} meaning=work_counts_not_cpu_time",spatial_reused,presence_hits);
    let (dirty, solver, fallback)=fnv_ai::apart::probe::incremental_counts();
    let _=writeln!(line,"npc_separation_incremental cumulative_actor_records_inspected={} cumulative_solver_rows={} cumulative_fallback_passes={} meaning=actual_work_counts_not_cpu_time",dirty,solver,fallback);
    let trigger_work=nvf_play::script_trigger::candidate_work();
    let _=writeln!(line,"script_actor_candidate_work cumulative={:?} order=[rebuilds,reuses]",nvf_play::script_trigger::actor_candidate_work());
    let idle_work=crate::idles::cancellation_work();
    let _=writeln!(line,"script_candidate_index cumulative_rebuilds={} cumulative_reused_updates={} cumulative_records_scanned={} meaning=static_membership_only",trigger_work[0],trigger_work[1],trigger_work[2]);
    let _=writeln!(line,"created_actor_index enabled={} cumulative={:?} order=[queries,full_rebuilds,full_rows_scanned,dirty_rows_rechecked,unchanged_admissions] meaning=membership_work_not_cpu_time",fnv_sim::world::created_actor_index_enabled(),fnv_sim::world::created_actor_index_totals());
    let _=writeln!(line,"resident_process_admission enabled={} cumulative={:?} order=[local_cell_queries,local_cell_reuses,buffer_queries,buffer_reuses,path_queries,path_reuses,path_scans,path_points_tested] meaning=exact_membership_work_not_cpu_time",crate::residents::retained_process_admission_enabled(),crate::residents::process_admission_work());
    let _=writeln!(line,"idle_cancellation cumulative_drawn_rows={} cumulative_holstered_evaluations={} cumulative_gesture_evaluations={} meaning=work_counts_not_cpu_time",idle_work[0],idle_work[1],idle_work[2]);
    let effective=pace.as_ref().map(|p|thermal_runtime.as_ref().map_or(benchmark_cap(p.cap),|r|r.effective_cap(p.cap)));
    if let Some(runtime)=thermal_runtime.as_deref() {let _=writeln!(line,"{}",runtime.thermal_diagnostics());}
    let pitch_bounds=s.camera_forward_y_bounds.map(|(lo,hi)|(lo.asin().to_degrees(),hi.asin().to_degrees()));
    let _=writeln!(line,"camera_window pitch_degrees_min_max={pitch_bounds:?} skyward_frames={} camera_samples={} skyward_threshold_deg=60 meaning=main_camera_transform_samples",s.skyward_frames,s.camera_samples);
    // Keep native draw and thermal windows at five seconds. The expensive
    // full ECS geometry census runs every third report, or every report in
    // explicit full diagnostics. Never present stale counts as fresh.
    let mut skin_total=0usize;
    let mut skin_visible=0usize;
    for v in &skins {
        skin_total+=1;
        if v.is_some_and(|v|v.get()) {skin_visible+=1;}
    }
    let _=writeln!(line,"effective_cap={effective:?} active_3d_cameras={} skinned_meshes={} view_visible_skinned_meshes={} monitor_millihertz={:?} requested_sync={:?}",
        cameras.iter().filter(|(c,_,_,_,_,_,_)|c.is_active).count(),skin_total,skin_visible,refresh.as_ref().and_then(|r|r.millihertz),pace.as_ref().map(|p|p.sync));
    if full_diagnostics || s.samples%3==0 {
        s.visible_mesh_material_pairs.clear();
        let (mut total,mut visible,mut blocked,mut candidates,mut overflow)=(0usize,0usize,0usize,0usize,false);
        for (mesh,visibility,material,no_batch,skinned) in &meshes {
            total+=1;
            if !visibility.is_some_and(|v|v.get()) {continue;}
            visible+=1;
            if no_batch {blocked+=1;}
            if let Some(material)=material.filter(|_|!no_batch && !skinned) {
                candidates+=1;
                let pair=(mesh.id(),material.id());
                if s.visible_mesh_material_pairs.len()<8192 || s.visible_mesh_material_pairs.contains(&pair) {
                    s.visible_mesh_material_pairs.insert(pair);
                } else {overflow=true;}
            }
        }
        let _=writeln!(line,"visibility_snapshot mesh_entities_visible_any_view={} main_camera_occlusion_component={:?} main_camera_taa_component={:?} meaning=ecs_visibility_not_gpu_draw_count",visible,world_camera.map(|(_,_,_,occlusion,_,_,_)|occlusion),world_camera.map(|(_,_,_,_,taa,_,_)|taa));
        let _=writeln!(line,"geometry_census total_meshes={total} visible_no_automatic_batching={blocked} visible_unskinned_nif_batch_candidates={candidates} distinct_mesh_material_pairs={} pair_limit_reached={overflow} meaning=any_view_candidate_groups_not_actual_draws",s.visible_mesh_material_pairs.len());
    } else {
        let _=writeln!(line,"geometry_census skipped=true interval_reports=3 meaning=native_draw_window_still_sampled");
    }
    if let Some(cache)=model_cache.as_deref() {
        let (keys,reused)=cache.static_instance_stats();
        let _=writeln!(line,"static_instance_pool weak_keys={keys} cumulative_mesh_publications_avoided={reused} meaning=shared_geometry_not_measured_draw_savings");
    }
    let [groups,hits,fine]=crate::rooms::hierarchy_totals();
    let _=writeln!(line,"hierarchical_occlusion cumulative_clusters={groups} reused_cluster_decisions={hits} fine_mesh_tests={fine} meaning=cpu_occlusion_broad_phase_not_draw_count");
    let [room_tests,room_reused,room_mesh_tests,room_transitions]=crate::rooms::room_group_totals();
    let _=writeln!(line,"portal_room_groups cumulative_groups_processed={room_tests} cumulative_shared_mesh_decisions={room_reused} cumulative_mesh_updates={room_mesh_tests} cumulative_group_transitions={room_transitions}");
    let _=writeln!(line,"portal_stable_groups cumulative={:?} order=[unchanged_visibility_frames,group_visits_avoided,no_dirty_mesh_frames] meaning=group_walks_not_mesh_draws",crate::rooms::room_group_stable_totals());
    let _=writeln!(line,"npc_combat_frame_scratch cumulative={:?} order=[frames,rig_entries,active_fighters,weapon_entries] meaning=frame_lookup_work_not_cpu_time",crate::npc_combat::combat_scratch_totals());
    let _=writeln!(line,"lamp_thermal_work cumulative={:?} order=[protected_tier_frames,ordinary_draws_deferred,ordinary_draws_admitted] meaning=light_updates_not_draw_calls",crate::light_shadows::platinum_lamp_thermal_totals());
    let _=writeln!(line,"thermal_directional_cascades cumulative={:?} order=[admitted_frames,held_cascade_slots,refreshed_cascade_slots] meaning=policy_slots_not_gpu_draws",crate::shadow_rate::thermal_cascade_totals());
    let _=writeln!(line,"cpu_retained_presentation cumulative_touch_overlay={:?} resident_cell_admissions_reused={} order=[painted,unchanged_skipped,knob_only] meaning=exact_state_admissions_not_ms_saved",crate::touch::overlay_paint_totals(),crate::residents::resident_cell_reuse_total());
    let (duplicate,copy_only)=bevy::pbr::platinum_redundant_shadow_pass_totals();
    let _=writeln!(line,"redundant_shadow_passes cumulative_shared_cascade_passes_avoided={duplicate} cumulative_copy_only_passes_avoided={copy_only} meaning=recording_elision_not_gpu_timing");
    let (persistent_scene,[reuse,instances,repacks])=bevy::render::batching::gpu_preprocessing::platinum_persistent_scene_totals();
    let _=writeln!(line,"persistent_gpu_scene enabled={persistent_scene} cumulative_view_phase_reuses={reuse} cumulative_instance_records_not_repacked={instances} cumulative_repacks={repacks} meaning=cpu_scene_pack_reuse_not_native_draw_count");
    let [lod_avoided,lod_inputs,lod_geometry_skips,lod_material_skips]=crate::lod::static_lod_batch_totals();
    let _=writeln!(line,"static_lod_batches cumulative_piece_publications_avoided={lod_avoided} cumulative_inputs={lod_inputs} cumulative_geometry_rejected={lod_geometry_skips} cumulative_material_rejected={lod_material_skips} cumulative_material_publications_reused={} meaning=publication_counts_not_measured_frame_draw_savings",nvf_assets::model::shared_object_lod_materials());
    let _=writeln!(line,"graphics_requested_snapshot={:?} requested_drawable_latency={:?}",graphics.as_deref(),w.desired_maximum_frame_latency);
    // Once per existing five-second report. Requested flags do not prove
    // that an exposure or temporal camera component is actually installed.
    let _=writeln!(line,"lighting_snapshot sun_shadows={:?} performance_shadows={:?} shadow_layout={:?} shadow_distance={:?} main_camera_auto_exposure={:?} main_camera_temporal_jitter={:?} meaning=main_world_state_not_gpu_execution",
        sky.as_deref().map(|s|s.shadows),performance_shadows.as_deref().map(|s|s.0),
        sky.as_deref().map(|s|s.shadow_layout),sky.as_deref().map(|s|s.shadow_distance),
        world_camera.map(|(_,_,_,_,_,exposure,_)|exposure),world_camera.map(|(_,_,_,_,_,_,jitter)|jitter));
    let (native_spatial_skips,sgsr2_upload_skips)=crate::upscaler::sgsr2::efficiency_totals();
    let _=writeln!(line,"gpu_work_avoidance cumulative_native_spatial_passes_skipped={native_spatial_skips} cumulative_sgsr2_parameter_uploads_skipped={sgsr2_upload_skips} cumulative_taa_uniform_uploads_skipped={}",crate::taa::ios_upload_skips());
    let (taa_hits,taa_misses,taa_uncached)=crate::taa::ios_binding_totals();
    let _=writeln!(line,"taa_bindings cumulative_hits={taa_hits} cumulative_misses={taa_misses} cumulative_uncached={taa_uncached} reuse_enabled={}",taa_resource_reuse());
    let _=writeln!(line,"frame_budget_misses thresholds_ms=[8.33,11.11,16.67,25,33.33,50,100] counts={misses:?} sampled={n} state_changes={} writer_drops={} writer_errors={}",s.state_changes,REPORT_DROPS.load(std::sync::atomic::Ordering::Relaxed),WRITE_ERRORS.load(std::sync::atomic::Ordering::Relaxed));
    if let Some(pace)=stream_pace {
        let (enabled,held_back,frames)=pace.mobile_budget_diagnostics();
        let _=writeln!(line,"stream_budget enabled={enabled} cumulative_shared_budget_frames={frames} cumulative_held_back_frames={held_back} meaning=cooperative_streaming_budget_not_hard_frame_limit");
    }
    if let Some(st)=streamer {
        let _=writeln!(line,"stream_context loaded_cells={} spawning_cells={} fading_cells={} pending_actor_spawns={} pending_despawns={} interior={} settled={} cell_starts_total={} reference_attempts_total={} cells_waited_total={} cells_forced_total={} load_ms_total={:.2}",st.loaded.len(),st.spawning.len(),st.fades.len(),st.waiting.len(),st.dying.len(),st.interior.is_some(),st.settled,st.stats.cell_starts,st.stats.reference_attempts,st.stats.cells_waited,st.stats.cells_forced,st.stats.load_ms);
    }
    // Same report cadence as the existing frame-time and thermal sample.
    // This is an average of completed native recordings, not executed draws
    // or display presents: queued encoders can cross a sampling boundary.
    let native_now = wgpu::hal::metal::platinum_native_draw_counts();
    if let Some(previous) = s.native_draw_totals.replace(native_now) {
        let frames = f64::from(s.frames.max(1));
        let mut total = [0u64;5];
        for (i, role) in ["unlabeled","shadow","prepass","main_opaque_3d_includes_fused","transmissive","main_transparent_3d","ui_2d","other"].into_iter().enumerate() {
            let delta: [u64;5] = core::array::from_fn(|j| native_now[i][j].saturating_sub(previous[i][j]));
            for j in 0..5 { total[j] = total[j].saturating_add(delta[j]); }
            let calls = delta[1].saturating_add(delta[3]).saturating_add(delta[4]);
            let _=writeln!(line,"native_draw_window role={role} frames={} passes={} direct_calls={} direct_instances={} indirect_calls={} mesh_task_calls={} encoded_calls_per_sampled_frame={:.2} meaning=finished_encoding_not_gpu_executed",s.frames,delta[0],delta[1],delta[2],delta[3],delta[4],calls as f64/frames);
        }
        let calls = total[1].saturating_add(total[3]).saturating_add(total[4]);
        let _=writeln!(line,"native_draw_window_total frames={} encoded_calls={} encoded_calls_per_sampled_frame={:.2} render_passes_per_sampled_frame={:.2}",s.frames,calls,calls as f64/frames,total[0] as f64/frames);
    } else {
        let _=writeln!(line,"native_draw_window baseline_only=true");
    }
    // Compare short windows, not lifetime averages that hide thermal
    // regressions or mix 30/45/60 FPS phases. Queue counters are sampled
    // asynchronously; a present commit is not proof of a displayed frame.
    let (commits_now,_)=wgpu::hal::metal::platinum_metal_operations();
    let (graph_now,_)=wgpu::hal::metal::platinum_graph_spans();
    let scope_now=wgpu::hal::metal::platinum_gpu_buffer_counts();
    let frame_submissions=wgpu::hal::metal::platinum_frame_submission_totals();
    if let Some((old_commits,old_graph,old_scope,old_frame_submissions))=s.native_work_window.replace((commits_now,graph_now,scope_now,frame_submissions)) {
        let commits:[u64;5]=core::array::from_fn(|i|commits_now[i].saturating_sub(old_commits[i]));
        let scopes:[u64;4]=core::array::from_fn(|i|scope_now[i].saturating_sub(old_scope[i]));
        let valid=graph_now[1].saturating_sub(old_graph[1]);
        let rejected=graph_now[2].saturating_sub(old_graph[2]);
        let span=graph_now[3].saturating_sub(old_graph[3]);
        let per_present=(commits[3]!=0).then(||commits[0] as f64/commits[3] as f64);
        let frame_delta:[u64;3]=core::array::from_fn(|i|frame_submissions[i].saturating_sub(old_frame_submissions[i]));
        let all_commits=commits.iter().copied().sum::<u64>();
        let all_per_request=(frame_delta[0]!=0).then(||all_commits as f64/frame_delta[0] as f64);
        let user_per_request=(frame_delta[0]!=0).then(||commits[0] as f64/frame_delta[0] as f64);
        let _=writeln!(line,"native_submission_window actual_commits={all_commits} commit_categories={commits:?} presentation_requests={} fused_presents={} idle_finalizations_polled={} actual_commits_per_presentation_request={all_per_request:?} user_commits_per_presentation_request={user_per_request:?} meaning=logical_present_requests_not_displayed_frames",frame_delta[0],frame_delta[1],frame_delta[2]);
        let per_second=cpu_window.filter(|v|*v>0.0).map(|v|commits[0] as f64/v);
        let graph_ms=(valid!=0).then(||span as f64/valid as f64/1000.0);
        let _=writeln!(line,"native_work_window user_commits={} present_commits={} user_commits_per_present_commit={per_present:?} user_commits_per_second={per_second:?} scope_delta={scopes:?} scope_order=[untagged,graph,copy,finalization] graph_valid_samples={valid} graph_rejected_samples={rejected} mean_graph_span_ms={graph_ms:?} meaning=standalone_present_commit_ratio_not_fused_or_displayed_frame_gpu_time",commits[0],commits[3]);
    } else {
        let _=writeln!(line,"native_work_window baseline_only=true");
    }
    if let Some(a) = actor_anim.as_deref() {
        let _ = writeln!(line,"actor_animation retained_living={} cumulative_pose_reuses={} cumulative_actor_samples={} cumulative_tracks={} cumulative_serial_batches={} cumulative_parallel_tasks={}", crate::locomotion::retained_living_pose_enabled(), a.living_pose_reuses, a.actor_frames, a.tracks, a.serial_batches, a.parallel_batches);
    }
    profiler::report(&mut line,&mut s.swap_totals);
    let n=phases.frames.max(1) as f64;
    let _=writeln!(line,"Update schedule wall segments (include concurrent work, not exclusive CPU): {:?} ms/frame [input,physics,activation,scripts,UI,sync]",phases.sums.map(|v|v*1000.0/n));
    phases.sums=[0.0;6];phases.frames=0;
    if full_diagnostics && s.samples%6==0 {let _=writeln!(line,"Allocator activity (final ~1s every 30s; requested bytes, not resident memory): {} alloc/realloc calls, {} bytes, {} frees",allocs,bytes,frees);}
    let _=writeln!(line,"renderer requested={:?} effective={:?} render_world={:?}",graphics.as_deref().map(|g|g.upscaler),status.as_deref().map(|v|v.effective()),drawn.as_deref().and_then(|v|v.get()));
    let _=writeln!(line,"late_spatial_completed_passes={} fused_grade_completed_passes={}",crate::upscaler::sgsr2::late_spatial_frames(),crate::upscaler::sgsr2::fused_grade_frames());
    let (shadow_candidates, candidate_lists, candidate_entities, candidate_rebuilds)=crate::light_shadow_casters::persistent_candidate_totals();
    let _=writeln!(line,"cpu_shadow_candidates enabled={shadow_candidates} cumulative_lists_retained={candidate_lists} cumulative_candidate_entries_retained={candidate_entities} cumulative_lists_rebuilt={candidate_rebuilds}");
    let (visibility_reuse, retained_lists, retained_pairs, reused_capacity)=bevy::render::view::visibility::platinum_visibility_totals();
    let _=writeln!(line,"cpu_visibility enabled={visibility_reuse} cumulative_unchanged_lists_retained={retained_lists} cumulative_unchanged_pairs_retained={retained_pairs} cumulative_changed_lists_capacity_reused={reused_capacity}");
    let (idle_skin, skin_uploads, skin_bytes, skin_scans)=bevy::pbr::platinum_idle_skin_totals();
    let (skin_extent, trailing_skin_bytes, extent_recomputes)=bevy::pbr::platinum_skin_extent_totals();
    let _=writeln!(line,"skin_upload_extent enabled={skin_extent} cumulative_logical_trailing_bytes_skipped={trailing_skin_bytes} cumulative_extent_recomputes={extent_recomputes}");
    let (dirty_skin,dirty_skin_bytes,dirty_skin_writes)=bevy::pbr::platinum_dirty_skin_totals();
    let _=writeln!(line,"skin_dirty_upload enabled={dirty_skin} cumulative_logical_live_bytes_skipped={dirty_skin_bytes} cumulative_whole_uploads_skipped={dirty_skin_writes}");
    let (idle_jobs, empty_jobs)=bevy::render::batching::gpu_preprocessing::platinum_idle_buffer_jobs_totals();
    let _=writeln!(line,"geometry_upload_grouping enabled={}",std::env::var_os("NVF_PLATINUM_GROUP_GEOMETRY_UPLOADS").as_deref()!=Some(std::ffi::OsStr::new("0")));
    let _=writeln!(line,"geometry_upload_tasks cumulative={:?} order=[legacy_indirect_task_slots,actual_indirect_tasks,scene_metadata_tasks_avoided,empty_component_operations] meaning=scheduled_tasks_not_hardware_wakeups",bevy::render::batching::gpu_preprocessing::platinum_upload_task_totals());
    let (idle_bindings, empty_binding_phases)=bevy::pbr::platinum_idle_mesh_binding_totals();
    let _=writeln!(line,"idle_mesh_bindings enabled={idle_bindings} cumulative_empty_phases_skipped={empty_binding_phases}");
    let _=writeln!(line,"idle_render skin_enabled={idle_skin} cumulative_skin_uploads_skipped={skin_uploads} cumulative_skin_bytes_skipped={skin_bytes} cumulative_joint_scans_skipped={skin_scans} buffer_jobs_enabled={idle_jobs} cumulative_empty_jobs_skipped={empty_jobs}");
    let (indexed_sync, sync_refs, sync_candidates, sync_scans)=nvf_play::moved::platinum_indexed_sync_totals();
    let _=writeln!(line,"cpu_game_sync indexed_enabled={indexed_sync} cumulative_indexed_refs={sync_refs} cumulative_candidate_visits={sync_candidates} cumulative_legacy_scene_scans={sync_scans}");
    let (indexed_actors,actor_polls_avoided,actor_notice_polls)=nvf_assets::actor::platinum_actor_completion_totals();
    let _=writeln!(line,"cpu_actor_completion indexed={indexed_actors} cumulative_task_polls_avoided={actor_polls_avoided} cumulative_notice_polls={actor_notice_polls}");
    let (indexed_models,model_polls_avoided,model_notice_polls)=nvf_assets::model::platinum_model_completion_totals();
    let _=writeln!(line,"cpu_model_completion indexed={indexed_models} cumulative_task_polls_avoided={model_polls_avoided} cumulative_notice_polls={model_notice_polls}");
    let (indexed_textures,idle_texture_collects,texture_keys)=nvf_assets::texture::platinum_texture_publication_totals();
    let _=writeln!(line,"cpu_texture_publication indexed={indexed_textures} cumulative_idle_collections_skipped={idle_texture_collects} cumulative_pending_keys={texture_keys}");
    let _=writeln!(line,"thermal_cell_speculation enabled={} cumulative_outer_ring_deferrals={}",thermal_speculation_enabled(),crate::world::thermal_cell_speculation_deferrals());
    let (model_fanout_cells,model_fanout_entries,model_fanout_resumed)=crate::world::thermal_model_fanout_totals();
    let _=writeln!(line,"thermal_model_fanout cumulative_cells_deferred={model_fanout_cells} cumulative_model_entries_deferred={model_fanout_entries} cumulative_cells_resumed={model_fanout_resumed}");
    let (npc_ring_deferrals,npc_plans_removed)=crate::readahead::thermal_actor_speculation_totals();
    let _=writeln!(line,"thermal_npc_speculation cumulative_deferral_entries={npc_ring_deferrals} cumulative_unresolved_plans_removed={npc_plans_removed}");
    let (cell_held,cell_peak)=crate::world::foreground_cell_admission_totals();
    let _=writeln!(line,"cpu_cell_admission enabled={} cumulative_cap_stops={cell_held} peak_admitted_per_owner={cell_peak}",bounded_cell_admission_enabled() && a19_profile() && stream_scratch_reuse() && platinum_gameplay_renderer_enabled());
    let (transform_worker_park, worker_waits)=bevy::transform::systems::platinum_transform_worker_totals();
    let _=writeln!(line,"cpu_transform_workers parking_enabled={transform_worker_park} cumulative_blocking_waits={worker_waits}");
    let (sparse_transforms, sparse_passes, sparse_marks, dense_passes)=bevy::transform::systems::platinum_transform_totals();
    let _=writeln!(line,"cpu_transform enabled={sparse_transforms} cumulative_sparse_passes={sparse_passes} cumulative_unique_dirty_marks={sparse_marks} cumulative_dense_fallbacks={dense_passes}");
    let (batched_dirty,batched_passes,batched_marks)=bevy::transform::systems::platinum_batched_dirty_totals();
    let _=writeln!(line,"cpu_transform_batched enabled={batched_dirty} cumulative_channel_free_passes={batched_passes} cumulative_unique_marks={batched_marks}");
    let _=writeln!(line,"image_sgsr_marked_alpha enabled={} cumulative_restore_draws_skipped={}",crate::upscaler::sgsr2::platinum_marked_upscale_enabled(),crate::upscaler::sgsr2::marked_alpha_draws_skipped());
    let (late_direct, direct_presents, direct_copy_bytes, direct_fallbacks)=bevy::render::view::window::platinum_late_direct_totals();
    let (direct_eligible,direct_deferred)=bevy::render::view::window::platinum_late_direct_admission_totals();
    let _=writeln!(line,"image_late_direct_admission cumulative_eligible={direct_eligible} cumulative_deferred={direct_deferred}");
    let _=writeln!(line,"image_late_direct enabled={late_direct} cumulative_presents={direct_presents} cumulative_logical_copy_bytes_skipped={direct_copy_bytes} cumulative_materialized_fallbacks={direct_fallbacks}");
    let _=writeln!(line,"image_full_output_grade enabled={} cumulative_fused_draws={}",crate::upscaler::sgsr2::platinum_full_grade_enabled(),bevy::core_pipeline::tonemapping::platinum_full_grade_draws());
    let (sgsr_fused, sgsr_skip_expand, sgsr_fused_frames, sgsr_expand_skips, sgsr_copy_bytes)=crate::upscaler::sgsr2::depth_pipeline_totals();
    let _=writeln!(line,"image_sgsr_corrected_attachment cumulative_logical_depth_output_bytes_skipped={}",crate::upscaler::sgsr2::fused_depth_payload());
    let _=writeln!(line,"image_sgsr_depth fused_enabled={sgsr_fused} expansion_elision_enabled={sgsr_skip_expand} cumulative_corrected_passes_skipped={sgsr_fused_frames} cumulative_expansions_skipped={sgsr_expand_skips} cumulative_logical_copy_bytes_skipped={sgsr_copy_bytes}");
    let (compact_frames,compact_bytes)=crate::upscaler::prep::compact_depth_totals();
    let _=writeln!(line,"image_sgsr_compact_depth cumulative_encoded_expansions={compact_frames} cumulative_intermediate_payload_bytes_reduced={compact_bytes}");
    let (direct_writes,direct_elements,direct_indices)=bevy::render::render_resource::platinum_direct_sparse_totals();
    let _=writeln!(line,"geometry_direct_sparse cumulative_direct_writes={direct_writes} cumulative_elements={direct_elements} cumulative_index_bytes_avoided={direct_indices}");
    let (raw_partial,raw_saved)=bevy::render::render_resource::platinum_raw_upload_totals();
    let _=writeln!(line,"geometry_raw_uploads cumulative_partial_writes={raw_partial} cumulative_logical_upload_bytes_skipped={raw_saved} cumulative_whole_uploads_skipped={} includes_exact_byte_matches=true",bevy::render::render_resource::platinum_raw_whole_uploads_skipped());
    let _=writeln!(line,"geometry_build_job_uploads cumulative={:?} order=[nonempty_tables,requested_logical_bytes,avoided_logical_bytes,whole_uploads_avoided] meaning=read_only_uniform_tables_not_indirect_output",bevy::render::batching::gpu_preprocessing::platinum_build_job_upload_totals());
    let (rigid_residency, rigid_inputs, rigid_bounds, empty_mesh_tasks)=bevy::pbr::platinum_rigid_residency_totals();
    let _=writeln!(line,"geometry_residency enabled={rigid_residency} cumulative_identical_rigid_inputs_retained={rigid_inputs} cumulative_identical_bounds_retained={rigid_bounds} cumulative_empty_worker_jobs_skipped={empty_mesh_tasks}");
    let (persistent_hiz, hiz_allocations, hiz_reuses, held_hiz_skips)=bevy::core_pipeline::mip_generation::experimental::depth::platinum_hiz_totals();
    let _=writeln!(line,"geometry_hiz persistent_enabled={persistent_hiz} cumulative_allocations={hiz_allocations} cumulative_view_reuses={hiz_reuses} cumulative_held_shadow_reductions_skipped={held_hiz_skips}");
    let (depth_reuse, single_prepass_frames, reused_pyramids) =
        bevy::core_pipeline::mip_generation::experimental::depth::platinum_depth_reuse_totals();
    let _=writeln!(line,"depth_history_reuse enabled={depth_reuse} cumulative_camera_cuts_with_final_pyramid={single_prepass_frames} cumulative_steady_final_reductions_skipped={reused_pyramids}");
    let _=writeln!(line,"depth_history_admission cumulative={:?} order=[disabled,no_depth_prepass,no_occlusion,deferred,double_buffered_depth,no_indirect,skip_gpu_preprocess,other_backend,no_contract,contract_denied,cut_admitted,continuous_admitted,unsuitable_view,no_policy] meaning=per_prepared_view",crate::upscaler::prep::platinum_depth_admission_totals());
    let (depth_pipeline_states,depth_pipeline_errors)=bevy::core_pipeline::mip_generation::experimental::depth::platinum_depth_pipeline_status();
    let _=writeln!(line,"depth_pipeline_readiness states={depth_pipeline_states:?} errors={depth_pipeline_errors:?} slots=[standard_first,standard_second,multisample_first,multisample_second] codes=0:unobserved,1:no_id,2:queued,3:creating,4:ready,5:waiting_shader,6:permanent_error packed_requested={}",std::env::var_os("NVF_PLATINUM_PACKED_DEPTH_REDUCTION").as_deref()==Some(std::ffi::OsStr::new("1")));
    let (early_depth,late_depth)=bevy::core_pipeline::mip_generation::experimental::depth::platinum_depth_history_outcomes();
    let _=writeln!(line,"depth_history_graph early={early_depth:?} early_order=[unadmitted_recorded,unadmitted_not_ready,cut_skipped,continuous_recorded,continuous_not_ready,no_pipeline_resource] late={late_depth:?} late_order=[unadmitted_recorded,unadmitted_not_ready,cut_recorded,cut_not_ready,reused,continuous_fallback_recorded,continuous_fallback_not_ready,no_pipeline_resource] meaning=encoded_reductions_not_gpu_completion");
    let _=writeln!(line,"dynamic_uniform_upload cumulative={:?} order=[writer_calls,partial_extent_writes,logical_bytes_uploaded,logical_capacity_bytes_avoided] meaning=queued_staging_payload_not_physical_bandwidth",bevy::render::render_resource::platinum_dynamic_uniform_writer_totals());
    let _=writeln!(line,"geometry_preprocess_dispatch cumulative={:?} rows=[uniform_allocation,bin_unpacking,late_mesh_preprocessing] columns=[nonempty_passes,empty_passes_avoided,dispatches,direct_workgroups,pipeline_not_ready] meaning=recorded_compute_not_gpu_completion",bevy::pbr::platinum_preprocess_dispatch_totals());
    let (indirect_scope, skipped_phases, skipped_jobs)=bevy::pbr::platinum_indirect_scope_totals();
    let _=writeln!(line,"geometry_indirect_scope enabled={indirect_scope} cumulative_phase_builds_skipped={skipped_phases} cumulative_build_dispatches_skipped={skipped_jobs}");
    let _=writeln!(line,"geometry_fixed_slot_build cumulative={:?} order=[empty_plans,required_pipeline_not_ready,encoded_passes,visited_consumer_phases,dispatches,workgroups,pipeline_binds,missing_resource_classes] meaning=encoded_work_not_gpu_completion",bevy::pbr::platinum_fixed_slot_build_totals());
    let _=writeln!(line,"geometry_fixed_slot_ranges cumulative={:?} order=[input_ranges,reordered_lists,emitted_nonempty_jobs,empty_jobs_elided] meaning=cpu_plan_counts",bevy::render::batching::gpu_preprocessing::platinum_fixed_slot_range_totals());
    let _=writeln!(line,"native_metal_binding_batches enabled={} cumulative={:?} order=[indirect_resources,indirect_native_calls,direct_batched_slots,direct_batch_calls] meaning=encoded_work_not_gpu_time",wgpu::hal::metal::platinum_resource_batching_enabled(),wgpu::hal::metal::platinum_resource_use_counts());
    let _=writeln!(line,"covered_particle_builds enabled={} cumulative={:?} order=[regular,effect] meaning=skipped_geometry_systems_not_simulation",crate::particles::covered_particle_builds_enabled(),crate::particles::PLATINUM_COVERED_PARTICLE_BUILDS.each_ref().map(|v|v.load(std::sync::atomic::Ordering::Relaxed)));
    let _=writeln!(line,"depth_pipeline_batching enabled={} material_free_motion_enabled={} cumulative_material_free_specializations={} cumulative={:?} order=[exact_descriptor_aliases,new_interned_pipelines,capacity_fallbacks] meaning=cold_pipeline_specialization_not_draw_counts",bevy::pbr::platinum_prepass_batching_enabled(),bevy::pbr::platinum_material_free_motion_enabled(),bevy::pbr::platinum_material_free_motion_total(),bevy::render::render_resource::platinum_prepass_pipeline_totals());
    let _=writeln!(line,"native_metal_declaration_reuse enabled={} cumulative={:?} order=[whole_groups_skipped,resource_declarations_skipped,native_batch_calls_skipped] meaning=encoded_work_not_gpu_time",wgpu::hal::metal::platinum_resource_declaration_reuse_enabled(),wgpu::hal::metal::platinum_declaration_reuse_counts());
    let (pass_packing,packed_passes,appended_passes)=wgpu::hal::metal::platinum_pass_packing_totals();
    let _=writeln!(line,"native_metal_pass_packing enabled={pass_packing} cumulative_packed_passes={packed_passes} cumulative_appended_passes={appended_passes}");
    let _=writeln!(line,"native_metal_discard_packing cumulative={:?} order=[render_safe,render_conflict,compute_safe,compute_conflict] meaning=prior_discard_candidates_not_commit_savings",wgpu::hal::metal::platinum_discard_packing_totals());
    let _=writeln!(line,"native_metal_pass_prefix cumulative={:?} order=[render_transition_allocations_avoided,compute_transition_allocations_avoided,current_discard_packed,current_discard_rejected] meaning=cpu_recording_not_commit_savings",wgpu::hal::metal::platinum_pass_prefix_totals());
    let _=writeln!(line,"compass_presentation cumulative={:?} order=[in_place_updates,topology_rebuilds]",nvf_play::compass::presentation_totals());
    let (final_prepass, depth_bytes, background_skips)=bevy::core_pipeline::prepass::node::platinum_prepass_elision_totals();
    let _=writeln!(line,"depth_prepass cumulative_early_snapshot_copies_skipped={} final_only_enabled={final_prepass} cumulative_logical_depth_copy_bytes_skipped={depth_bytes} cumulative_early_background_draws_skipped={background_skips}",bevy::core_pipeline::prepass::node::platinum_early_depth_copies_skipped());
    let _=writeln!(line,"tile_memory cumulative_fused_main_passes={} cumulative_fused_decal_passes={}",bevy::core_pipeline::core_3d::platinum_fused_main_passes(),bevy::core_pipeline::core_3d::platinum_fused_decal_passes());
    let _=writeln!(line,"tile_main_fusion_admission cumulative={:?} order=[disabled,msaa,oit,prepass_contract,missing_scene_contract,scene_or_transmission_proof,missing_phase,empty,admitted]",bevy::core_pipeline::core_3d::platinum_fusion_admission_totals());
    let icb_audit=wgpu::hal::metal::platinum_icb_audit_totals();
    let (main_icb_reason,depth_icb_reason)=wgpu::hal::metal::platinum_icb_phase_suspend_reasons();
    let _=writeln!(line,"native_icb_phase_admission main_active={} depth_active={} main_suspend_reason={} depth_suspend_reason={} phase_reason_codes=0:none,2:receipt_failure,5:preparation_or_admission_failure",wgpu::hal::metal::platinum_main_icb_enabled(),wgpu::hal::metal::platinum_depth_icb_enabled(),main_icb_reason,depth_icb_reason);
    let _=writeln!(line,"native_icb_audit active={} depth_admitted={} suspend_reason={} receipt_misses={} pipeline_rejections={} main_execute={} depth_execute={} optimized_batches={} reason_codes=0:none,1:indirect_validation,2:main_receipts,3:kernel,4:unsupported_device_or_queue,5:preparation_or_admission_failure,6:missing_hal_labels",wgpu::hal::metal::platinum_icb_enabled(),wgpu::hal::metal::platinum_depth_icb_enabled(),icb_audit[0],icb_audit[1],icb_audit[2],icb_audit[3],icb_audit[4],icb_audit[5]);
    let (icb_probe, [requested, supported, errors, missing_support, skipped]) =
        wgpu::hal::metal::platinum_icb_pipeline_totals();
    let _=writeln!(line,"native_icb_pipeline device_probe={icb_probe} cumulative_requested={requested} cumulative_supported={supported} cumulative_metal_errors={errors} cumulative_missing_support={missing_support} cumulative_producer_skips={skipped} probe_codes=0:pending_or_disabled,1:supported,2:allocation_failed,3:shader_failed,4:missing_support,5:pipeline_failed");
    let _=writeln!(line,"native_icb_pipeline_classes cumulative={:?} rows=[vertex_only,fragment_without_color,color_fragment] columns=[requested,supported,metal_error,missing_support]",wgpu::hal::metal::platinum_icb_pipeline_classes());
    let [path, tables, members] = wgpu::hal::metal::platinum_fragment_table_totals();
    let _=writeln!(line,"native_icb_fragment_tables path={path} cumulative_tables={tables} cumulative_members={members} path_codes=0:pending,1:off,2:unsupported,3:failed_probe,4:direct,5:auto,6:explicit");
    let _=writeln!(line,"native_icb_textured_probe outcomes={:?} order=[direct_opaque,direct_mask,argument_opaque,argument_mask] codes=0:not_run,1:supported,3:shader_failed,4:missing_support,5:icb_pipeline_rejected,6:ordinary_pipeline_rejected meaning=synthetic_pipeline_creation_only",wgpu::hal::metal::platinum_icb_textured_probe());
    let _=writeln!(line,"native_icb_retry cumulative={:?} rows=[main,depth] columns=[new_supported_pipeline,bounded_scene_probe] retry_frames=1800",wgpu::hal::metal::platinum_icb_phase_retry_totals());
    let _=writeln!(line,"native_icb_candidates min_batch={} cumulative={:?} rows=[main,early_depth,late_depth] columns=[not_multidraw,nonindexed,below_min,above_max,missing_range,placeholder,unsupported_or_pending,compatible_pipeline,missing_phase_resources,missing_mesh_resources,unsupported_topology_or_index_format,accepted_jobs,below_min_arguments] meaning=examined_candidates_not_total_scene_batches",wgpu::hal::metal::platinum_icb_min_batch(),bevy::pbr::platinum_icb_candidate_census());
    let _=writeln!(line,"native_icb_candidate_index cumulative={:?} order=[indexed_consumer_calls,detailed_candidate_rows,preclassified_rows_skipped,fallback_consumer_calls] meaning=actual_consumer_work_not_gpu_time",bevy::render::render_phase::platinum_icb_index_work());
    let examples=wgpu::hal::metal::platinum_icb_failure_examples();
    if !examples.is_empty() && (examples.len()!=s.icb_failure_examples_count || s.samples%12==0) {
        for detail in &examples { let _=writeln!(line,"native_icb_failure_example {detail}"); }
        s.icb_failure_examples_count=examples.len();
    }
    let demand=bevy::pbr::platinum_transmission_totals();
    let _=writeln!(line,"transmission_demand enabled={} cumulative_no_copy={} cumulative_late_reader_copy={} cumulative_real_reader_copy={} meaning=per_view_admission_not_gpu_time",bevy::pbr::platinum_demand_transmission_enabled(),demand[0],demand[1],demand[2]);
    let _=writeln!(line,"transmission_late_reader cumulative={:?} order=[none,explicit_material_reader,missing_instance,missing_prepared_material] meaning=one_blocker_per_late_candidate_view",bevy::pbr::platinum_late_reader_totals());
    let _=writeln!(line,"transmission_copy_region cumulative={:?} order=[full_copy_commands,reduced_copy_commands,logical_texels_avoided] meaning=encoded_copy_not_physical_bandwidth",bevy::pbr::platinum_transmission_copy_region_totals());
    let _=writeln!(line,"transmission_copy_causes cumulative={:?} order=[unproven,invalid_rectangle,full_size,reduced_late,reduced_real,msaa_resolve] meaning=encoded_operations_not_gpu_time",bevy::pbr::platinum_transmission_copy_causes());
    let compact=bevy::pbr::platinum_compact_snapshot_totals();
    let _=writeln!(line,"transmission_compact_snapshot cumulative_views={} cumulative_logical_backing_texels_avoided={} meaning=per_view_footprint_not_unique_allocations",compact[0],compact[1]);
    let _=writeln!(line,"tile_memory_2d_empty_passes_elided cumulative={} meaning=no_geometry_no_clear_no_resolve_no_persistent_depth",bevy::core_pipeline::core_2d::platinum_empty_2d_passes_elided());
    let (transient_2d, fused_2d, depthless_2d)=bevy::core_pipeline::core_2d::platinum_tile_2d_totals();
    let _=writeln!(line,"tile_memory_2d transient_requested={transient_2d} cumulative_fused_passes={fused_2d} cumulative_depthless_passes={depthless_2d}");
    let _=writeln!(line,"handoff_pacing_enabled={} cumulative_admission_waits={} render_idle_park_requested={} full_render_diagnostics={full_diagnostics}",handoff_pacing_enabled(),bevy::render::pipelined_rendering::platinum_admission_waits(),std::env::var_os("NVF_PLATINUM_RENDER_IDLE_PARK").as_deref()==Some(std::ffi::OsStr::new("1")));
    let _=writeln!(line,"render_idle_park cumulative_waits={}",bevy::render::pipelined_rendering::platinum_idle_park_waits());
    let _=writeln!(line,"native_gpu_cleanup completion_driven_requested={} cumulative_completion_wakes={} cumulative_polls={} watchdog_busy_ms=16 watchdog_idle_ms=32",a19_profile()&&platinum_gameplay_renderer_enabled()&&completion_driven_gpu_poll(),wgpu::hal::metal::platinum_completion_wake_count(),crate::gpu_poll::completion_poll_count());
    let _=writeln!(line,"native_gpu_cleanup_batching enabled={} cumulative={:?} order=[render_scopes,batched_submits,batched_callbacks,batch_notifications] meaning=cleanup_notification_requests_not_cpu_time",a19_profile()&&platinum_gameplay_renderer_enabled()&&completion_driven_gpu_poll()&&wgpu::hal::metal::platinum_completion_batching_enabled(),wgpu::hal::metal::platinum_completion_batch_totals());
    let (callbacks,admitted,fallbacks)=winit::platform::ios::platinum_display_totals();
    let _=writeln!(line,"native_display_link requested={} owns_current_frame={} cumulative_callbacks={callbacks} cumulative_admitted={admitted} cumulative_watchdog_fallbacks={fallbacks} target_hz={}",native_display_pacing_requested(),winit::platform::ios::platinum_display_owns_frame(),winit::platform::ios::platinum_display_target_hz());
    let (rate_rejects,expired_targets,deadline_fallbacks,headroom_us)=winit::platform::ios::platinum_display_timing_totals();
    let _=writeln!(line,"native_display_timing cumulative_rate_rejects={rate_rejects} cumulative_expired_targets={expired_targets} cumulative_deadline_fallbacks={deadline_fallbacks} last_admission_headroom_us={headroom_us} meaning=display_target_not_gpu_completion");
    let _=writeln!(line,"late_flush_merge cumulative_merged={} requested={}",bevy::render::renderer::platinum_merged_finalizations(),std::env::var_os("NVF_PLATINUM_MERGE_LATE_FLUSH").as_deref()==Some(std::ffi::OsStr::new("1")));
    let (empty_finalizations,full_finalizations)=bevy::render::renderer::platinum_finalization_totals();
    let _=writeln!(line,"native_frame_submission idle_finalization_enabled={} fused_present_enabled={} cumulative={frame_submissions:?} order=[presentation_requests,fused_presents,idle_finalizations_polled] cumulative_empty_finalization_requests={empty_finalizations} cumulative_full_finalization_requests={full_finalizations} meaning=omitted_native_commits_not_gpu_time",wgpu::hal::metal::platinum_idle_finalization_enabled(),wgpu::hal::metal::platinum_fused_present_enabled());
    let _=writeln!(line,"native_icb_camera_boundaries cumulative={:?} order=[root_finish_barriers,camera_finish_barriers,camera_barriers_avoided] cross_camera_tails_reclaimed={} meaning=cpu_recording_boundaries_not_gpu_commits",bevy::core_pipeline::schedule::platinum_icb_camera_boundary_totals(),bevy::render::renderer::platinum_cross_camera_tails_reclaimed());
    let (direct_timeouts,deferred_reconfigures)=bevy::render::view::window::platinum_direct_recovery_totals();
    let _=writeln!(line,"presentation_recovery cumulative_direct_timeouts={direct_timeouts} cumulative_deferred_reconfigures={deferred_reconfigures} cumulative_missing_target_camera_skips={}",bevy::core_pipeline::schedule::platinum_missing_target_skips());
    if let (Some(g),Some(v))=(graphics.as_deref(),status.as_deref()) {let _=writeln!(line,"upscaler_status={}",v.describe(g.upscaler));}
    let _=writeln!(line,"mobile_texture_detail_requested_skip={} applied_skip={} spatial_scaling_requested={} spatial_scaling_selected_with_sgsr2={}",
        nvf_assets::texture::mobile_texture_detail(),nvf_assets::texture::mobile_texture_applied_detail(),spatial.as_ref().is_some_and(|s|s.0),
        spatial.as_ref().is_some_and(|s|s.0)&&status.as_ref().is_some_and(|s|s.effective().sgsr2().is_some()));
    if let Some(store)=store {
        let now=std::time::Instant::now();
        let cutoff=now.checked_sub(std::time::Duration::from_secs_f32(s.elapsed)).unwrap_or(now);
        let mut passes:Vec<_>=store.iter().filter(|d|d.path().as_str().starts_with("render/")&&(d.path().as_str().ends_with("/elapsed_gpu")||d.path().as_str().ends_with("/elapsed_cpu"))).filter_map(|d|{
            let mut sum=0.0f64;let mut max=0.0f64;let mut count=0u32;
            for m in d.measurements().filter(|m|m.time>=cutoff&&m.value.is_finite()){sum+=m.value;max=max.max(m.value);count+=1;}
            (count>0).then(||(d.path().as_str(),sum/f64::from(count),max,count))
        }).collect();
        passes.sort_unstable_by(|a,b|b.1.total_cmp(&a.1));
        for suffix in ["/elapsed_gpu","/elapsed_cpu"] {
            let mut emitted=0;
            for (name,mean,max,count) in passes.iter().filter(|p|p.0.ends_with(suffix)).take(32){let _=writeln!(line,"render_pass {name} fresh_mean_ms={mean:.3} max_ms={max:.3} samples={count}");emitted+=1;}
            if emitted==0 {let _=writeln!(line,"render_pass {suffix} unavailable_or_no_fresh_samples");}
        }
    } else {line.push_str("render_pass_timings=unavailable\n");}
    if let Some(ref mut phys)=physics {if let Some(physical)=phys.take_line(){let _=writeln!(line,"{physical}");}}
    if !s.events.is_empty(){line.push_str(&s.events);s.events.clear();}
    append_diagnostics(line);
    s.state_changes=0;
    s.samples+=1;s.elapsed=0.0;s.frames=0;s.peak=0.0;s.slow=0;s.durations.clear();s.camera_samples=0;s.skyward_frames=0;s.camera_forward_y_bounds=None;
}
