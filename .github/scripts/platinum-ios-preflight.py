#!/usr/bin/env python3
"""Fast source-level checks before the expensive ARM64 optimized compilation.

This does not replace Rust/WESL compilation or device testing.
"""
from pathlib import Path
import re
import struct
import sys
def check_mach_o(path):
    # Read only the load commands. rustc --emit=obj and the final executable
    # both use thin, little-endian ARM64 Mach-O files; vtool supports only the latter.
    with Path(path).open("rb") as binary:
        header = binary.read(32)
        assert len(header) == 32, "Truncated Mach-O header"
        magic, cpu, _, filetype, ncmds, sizeofcmds, _, _ = struct.unpack("<8I", header)
        assert magic == 0xfeedfacf and cpu == 0x0100000c, "Not a thin ARM64 Mach-O"
        assert filetype in (1, 2), "Expected object or executable"
        assert 0 < sizeofcmds <= 16 * 1024 * 1024 and ncmds <= sizeofcmds // 8
        commands = binary.read(sizeofcmds)
    assert len(commands) == sizeofcmds, "Truncated Mach-O load commands"
    offset = 0
    versions = []
    for _ in range(ncmds):
        assert offset + 8 <= len(commands)
        cmd, size = struct.unpack_from("<II", commands, offset)
        assert size >= 8 and size % 4 == 0 and offset + size <= len(commands)
        if cmd == 0x32:  # LC_BUILD_VERSION
            assert size >= 24
            platform, minimum = struct.unpack_from("<II", commands, offset + 8)
            assert platform == 2, f"Expected physical iOS platform 2, got {platform}"
            versions.append(minimum)
        elif cmd == 0x25:  # LC_VERSION_MIN_IPHONEOS (legacy form)
            assert size >= 16
            versions.append(struct.unpack_from("<I", commands, offset + 8)[0])
        offset += size
    assert offset == len(commands), "Inconsistent load command size"
    assert versions and all(v == 0x00100000 for v in versions), f"Expected iOS 16.0, got {versions}"
    print(f"Verified ARM64 iOS 16.0 Mach-O (filetype={filetype}): {path}")

if len(sys.argv) == 3 and sys.argv[1] == "--mach-o":
    check_mach_o(sys.argv[2])
    sys.exit(0)
assert len(sys.argv) == 1, "Expected no arguments or --mach-o PATH"

root = Path(__file__).resolve().parents[2]
def read(p):
    return (root / p).read_text(encoding="utf-8")

# Cargo metadata checks the actual manifest parser later. Check the exact
# profile here without requiring Python 3.11's tomllib on every runner.
manifest = read("engine/Cargo.toml")
profile = re.search(r'(?ms)^\[profile\.ios-performance\]\s*\n(.*?)(?=^\[|\Z)', manifest)
assert profile is not None, "Missing iOS performance profile"
for setting in ('inherits = "release"', 'opt-level = 3', 'lto = "thin"',
                'incremental = false', 'codegen-units = 16', 'debug = 0'):
    assert setting in profile.group(1).splitlines(), setting

workflow = read(".github/workflows/ios-engine-smoke.yml")
for path in ("engine/target/aarch64-apple-ios/ios-performance",
             "engine/target/ios-performance"):
    assert workflow.count(path) >= 2, f"Missing restore/save path: {path}"
assert "--profile ios-performance" in workflow
assert workflow.count("engine/target/aarch64-apple-ios/ios-performance/mojave-ios") == 2
assert workflow.count("platinum-ios-perf-a11-ios16-v1-") >= 4
assert "IPHONEOS_DEPLOYMENT_TARGET: '16.0'" in workflow
assert '--mach-o "$PROBE/probe.o"' in workflow
assert '--mach-o "$BIN"' in workflow
assert "grep -Fx 'release: 1.100.1'" in workflow
assert "CARGO_TARGET_AARCH64_APPLE_IOS_RUSTFLAGS: '-C target-cpu=apple-a11'" in workflow
assert "rustc --print target-cpus --target aarch64-apple-ios" in workflow
assert 'target_feature="neon"' in workflow
assert 'lipo "$PROBE/probe.o" -verify_arch arm64' in workflow
assert workflow.index("Validate Apple CPU target and SIMD") < workflow.index("Restore optimized iOS artifacts")
assert "android-dev" not in workflow
assert "mojave-native-v2-" not in workflow
assert "mojave-native-v3-" not in workflow
assert "CARGO_INCREMENTAL: '0'" in workflow
assert "CARGO_BUILD_JOBS: '3'" in workflow
ios_source = read("engine/nvforever/src/ios_platform.rs")
version = re.search(r'const VERSION: &str = "([^"]+)";', ios_source).group(1)
# Validate the real shared launch builder used by iOS, not a stale source location.
main_source = read("engine/nvforever/src/main.rs")
launch_start = main_source.index("fn ios_startup_line(")
launch_end = main_source.index("\n}", launch_start)
launch_body = main_source[launch_start:launch_end]
launch = re.search(r'let mut args:\s*Vec<String>\s*=\s*vec!\[(.*?)\];', launch_body, re.S)
assert launch, "Missing iOS launch arguments"
assert re.search(r'"--upscaler"\.into\(\),\s*"off"\.into\(\)', launch.group(1)), "Expected native default"
assert '"--upscaler-quality"' not in launch.group(1), "Off takes no quality argument"
assert 'crate::ios_startup_line(&game,next.as_deref(),&stored,benchmark)' in ios_source
assert '"--frame-cap"' not in launch_body and '"--log-frame-times"' not in launch_body, "iOS startup must not inject benchmark-only flags"
assert 'args.frame_cap.unwrap_or(if cfg!(target_os = "ios") { 60 } else { 0 })' in main_source
assert 'fn ios_startup_arguments_parse_without_frame_time_benchmarking()' in main_source
assert 'std::env::set_var("NVF_SWAPCHAIN_LATENCY","2")' in ios_source
assert 'let default_late=!direct_default;' in ios_source
assert 'gpu_occlusion:Option<bool>' in ios_source
assert 'taa_resource_reuse:Option<bool>' in ios_source
assert 'b.late_drawable.unwrap_or(default_late)' in ios_source
assert 'b.gpu_occlusion' in ios_source
assert 'NVF_OCCLUSION_CULLING' in ios_source
assert 'old.uniform.write_buffer(&device, &queue)' in read("engine/nvforever/src/taa.rs")
assert "Validate standalone runtime policies" in workflow
assert workflow.index("Validate standalone runtime policies") < workflow.index("Restore optimized iOS artifacts")
assert f"<string>{version}</string>" in workflow
assert f"Platinum-Engine-{version}" in workflow
assert f"p['CFBundleShortVersionString'] == '{version}'" in workflow
assert "com.illusionz131.mojave" in workflow
assert "<key>CADisableMinimumFrameDurationOnPhone</key><false/>" in workflow
assert "<key>LSSupportsGameMode</key><true/>" in workflow
assert "<key>GCSupportsGameMode</key><true/>" in workflow
assert "<key>LSApplicationCategoryType</key><string>public.app-category.games</string>" in workflow
assert "p[\'CADisableMinimumFrameDurationOnPhone\'] is False" in workflow
assert "p[\'LSSupportsGameMode\'] is True" in workflow
assert "p[\'GCSupportsGameMode\'] is True" in workflow
assert "p[\'LSApplicationCategoryType\'] == \'public.app-category.games\'" in workflow

base = "engine/vendor/bevy_post_process/src/auto_exposure/"
assert 'PLATINUM_IOS_SPARSE_HISTOGRAM' in read(base + "pipeline.rs")
shader = read(base + "auto_exposure.wesl")
assert '@if(PLATINUM_IOS_SPARSE_HISTOGRAM)' in shader
assert 'pixel = pixel * 2u + phase;' in shader
assert 'globals.frame_count & 1u' in shader
assert 'pixel.x < dim.x && pixel.y < dim.y' in shader
dispatch = read(base + "mod.rs")
assert 'let coverage = if cfg!(target_os = "ios") { 32 } else { 16 };' in dispatch
assert 'viewport.z.div_ceil(coverage)' in dispatch
assert 'viewport.w.div_ceil(coverage)' in dispatch
# Model the shader's coordinates, bounds check, and dispatch sizes on small,
# odd/even and representative dimension ranges. Independent x/y coverage
# implies rectangular coverage without a huge Cartesian-product allocation.
for dim in (1, 2, 15, 16, 17, 31, 32, 33, 89, 90, 127, 255, 256,
            660, 792, 880, 1320, 1434, 1721, 1912, 2868):
    groups = (dim + 31) // 32
    phases = []
    for phase in (0, 1):
        pixels = [i * 2 + phase for i in range(groups * 16)
                  if i * 2 + phase < dim]
        assert pixels == list(range(phase, dim, 2)), (dim, phase)
        phases.extend(pixels)
    assert sorted(phases) == list(range(dim)), dim
# Shader invariants: the reset writes both outputs before any depth/history reads;
# center reuse does not change neighborhood accumulation order.
taa = read("engine/nvforever/src/taa.wesl")
assert taa.index("if taa.params.z > 0.5") < taa.index("let own = textureLoad(depth")
assert "out.picture = here;" in taa and "out.history = vec4(here.rgb, 1.0);" in taa
assert "if x != 0 || y != 0 || any(q != p)" in taa
assert "m1 += c;" in taa and "m2 += c * c;" in taa
grade = read("engine/nvforever/src/imagespace.wesl")
assert "if !marked && !neutral_grade" in grade
assert "select(src.a, 1.0, marked)" in grade
assert "c = photo_look(c, in.uv);" in grade
assert "grade.fade.a" in grade and "grade.vats_tint.a" in grade
recorder = read("engine/vendor/bevy_render/src/diagnostic/internal.rs")
assert 'if cfg!(feature = "tracing-tracy") { return None; }' in recorder
assert "if frame.supports_timestamps_inside_encoders { return None; }" in recorder
schedule = read("engine/vendor/bevy_core_pipeline/src/schedule.rs")
assert "diagnostics_enabled && cpu_auxiliary_span.is_none()" in schedule
assert "platinum_end_cpu_span(id)" in schedule
occlusion = read("engine/nvforever/src/gpu_occlusion.rs")
assert "Added<Mesh3d>, Changed<RenderLayers>" in occlusion
assert "RemovedComponents<NoFrustumCulling>" in occlusion
assert "indexed_first_person_culling()" in occlusion
assert "for (e, layers) in &meshes" in occlusion
draw_state = read("engine/vendor/bevy_render/src/render_phase/draw_state.rs")
assert "SmallVec<[u32; 4]>" in draw_state
assert "bind_groups.resize(max_bind_groups" in draw_state
assert "vertex_buffers.resize(max_vertex_buffers, None)" in draw_state
assert "dynamic_indices == current_bind_group.1.as_slice()" in draw_state
assert "group.1.extend(dynamic_indices.iter().copied());" in draw_state
assert "group.1.extend(dynamic_indices);" not in draw_state
assert "any_view_candidate_groups_not_actual_draws" in ios_source
assert "visible_mesh_material_pairs.len()<8192" in ios_source
transmission = read("engine/vendor/bevy_pbr/src/transmission/texture.rs")
assert "shared_sampler.get_or_insert_with(create_sampler).clone()" in transmission
blur = read("engine/nvforever/src/imagespace.rs")
assert "blur_resource_reuse()" in blur and "layout.id()" in blur
assert "uniforms.uniforms().buffer()" in blur and "index.index()" in blur
upscale = read("engine/vendor/bevy_core_pipeline/src/upscaling/node.rs")
assert upscale.index("let Some(pipeline) = pipeline else") < upscale.index("let main_texture_view = target.main_texture_view()")
metal = read("engine/vendor/wgpu-hal/src/metal/mod.rs")
for role in ("commit(0, command_buffers.len() as u64)", "commit(1, 1)", "commit(2, 1)", "commit(3, 1)", "commit(4, 1)"):
    assert role in metal
# A no-work frame finalization may poll only through its explicit one-shot
# authorization. A present receipt belongs to an acquired surface texture.
queue_core = read("engine/vendor/wgpu-core/src/device/queue.rs")
idle_start = queue_core.index("if hal::metal::platinum_take_idle_finalization() && command_buffers.is_empty()")
idle_end = queue_core.index("let mut submission = self", idle_start)
idle = queue_core[idle_start:idle_end]
assert all(field in idle for field in ("pending.is_recording", "pending.temp_resources.is_empty()", "pending.dst_buffers.is_empty()", "pending.dst_textures.is_empty()", "pending.copied_blas_s.is_empty()", "last_successful_submission_index.load", "drop(pending)", "drop(indices)", "self.device.maintain(wgt::PollType::Poll, snatch_guard)", "closures.fire()", "return Ok(previous)"))
assert "allocate_submission(" not in idle and "track_submission(" not in idle
assert "platinum_with_idle_finalization(||" in read("engine/vendor/bevy_render/src/renderer/mod.rs")
window = read("engine/vendor/bevy_render/src/view/window/mod.rs")
assert "platinum_with_late_present(||" in window
assert window.index("platinum_with_late_present(||") < window.index("guard.present(queue,frame)")
assert "platinum_present_scheduled: atomic::AtomicBool" in metal
assert "raw.presentDrawable(&texture.drawable);" in metal
assert "platinum_present_scheduled.store(true" in metal
assert "PLATINUM_PRESENT_REQUESTS.fetch_add" in metal
assert "PLATINUM_FUSED_PRESENTS.fetch_add" in metal
assert "actual_commits_per_presentation_request" in ios_source
assert "idle_finalization:Option<bool>" in ios_source and "fused_present:Option<bool>" in ios_source
metal_command = read("engine/vendor/wgpu-hal/src/metal/command.rs")
assert "record_attachment(at.ops, at.resolve_target.is_some())" in metal_command
assert "record_attachment(at.depth_ops, false)" in metal_command
assert "record_attachment(at.stencil_ops, false)" in metal_command
assert "self.platinum_attachment_actions.iter_mut().zip(actions)" in metal_command
assert metal_command.count("platinum_gpu::attachments(core::mem::take(&mut self.platinum_attachment_actions))") == 2
assert "platinum_attachment_actions: [u64; 7]" in metal
assert "platinum_attachment_actions: [0; 7]" in read("engine/vendor/wgpu-hal/src/metal/device.rs")
stream = read("engine/nvforever/src/world.rs")
assert "want.refresh(centre,r,reuse)" in stream
assert "far_scratch.drain(..)" in stream and "done.drain(..)" in stream
assert "world.grid_cell(c)" in stream and "check_ready(task)" in stream
mesh_sync = read("engine/nvforever/src/mesh_asset_sync.rs")
assert "UniqueEvents<AssetId<Mesh>>" in mesh_sync
assert "modified.values()" in mesh_sync
assert "stream_scratch_reuse:Option<bool>" in ios_source
assert ios_source.index("let (allocs,bytes,frees)=crate::crash::alloc_snapshot()") < ios_source.index("let _collection=profiler::span(24)")
assert "stream_scratch_policy.rs" in read(".github/scripts/platinum-ios-policy-tests.rs")
taa_rust = read("engine/nvforever/src/taa.rs")
assert "read_id != previous_write || old.format != format" in taa_rust
assert "if !same_pair || old.format != format" in taa_rust
assert "if !marked && neutral_grade" in grade
assert "if count_attachments {\n                for (total, count) in self.platinum_attachment_actions.iter_mut().zip(actions)" in metal_command
assert "metal_attachment_diagnostics:Option<bool>" in ios_source
assert "NVF_IOS_METAL_ATTACHMENT_DIAGNOSTICS" in metal

# Runtime haze/aerial patches replace the atmospheric fog call using the ray
# variables declared in apply_fog. Rust type checking cannot detect a shader
# scope regression. Reject moving that call into a different helper until
# both production hooks have been updated and compiler-tested together.
pbr = read("engine/vendor/bevy_pbr/src/render/pbr_functions.wesl")
fog_anchor = "return package::render::fog::atmospheric_fog(fog_params, input_color, distance, scattering);"
assert pbr.count(fog_anchor) == 1, "Atmospheric fog hook must have one target"
fog_head = "@if(DISTANCE_FOG)\nfn apply_fog("
assert pbr.count(fog_head) == 1
# Function closing braces are at column zero in this vendored module.
fog_body = pbr.split(fog_head, 1)[1].split("\n}\n", 1)[0]
assert "view_world_position: vec3<f32>" in fog_body
assert "let view_to_world = fragment_world_position.xyz - view_world_position.xyz;" in fog_body
assert "let distance = length(view_to_world);" in fog_body
assert "var scattering = vec3<f32>(0.0);" in fog_body
assert fog_anchor in fog_body, "Atmospheric fog hook lost its ray scope"
assert fog_body.index("let view_to_world =") < fog_body.index(fog_anchor)
haze = read("engine/nvforever/src/haze.rs")
aerial = read("engine/nvforever/src/aerial.rs")
assert "nvf_haze(fog_params, view_to_world, view_world_position, distance, scattering)" in haze
assert "nvf_aerial(fog_params, input_color, view_to_world, distance," in aerial

# Sustained-efficiency integration guards: these deliberately check cross-
# component contracts, not just whether a feature's implementation exists.
thermal_runtime = read("engine/nvforever/src/mobile_performance.rs")
assert "let cap=self.workload.cap(requested);" in thermal_runtime
assert "self.workload.cap(self.policy.ios_cap(requested))" not in thermal_runtime
assert "let cap=runtime.effective_cap(pace.as_ref().map_or(60,|p|p.cap));" in thermal_runtime
assert "runtime.workload.update(now,enabled,status);" in thermal_runtime
assert "thermal_notification_generation()" in thermal_runtime
assert "runtime.workload.interrupt();" in thermal_runtime
assert "self.context!=Some((cap,status))" in thermal_runtime
assert "runtime.sample.filter(|s|s.usable())" in thermal_runtime
assert "let enabled=true;" in thermal_runtime
assert "NSProcessInfoThermalStateDidChangeNotification" in ios_source
assert "THERMAL_NOTIFICATION_GENERATION.fetch_add" in ios_source

# Transient attachments must be cleared and discarded in a single pass;
# any other usage is invalid on memoryless Apple GPU storage.
core2d = read("engine/vendor/bevy_core_pipeline/src/core_2d/mod.rs")
opaque2d = read("engine/vendor/bevy_core_pipeline/src/core_2d/main_opaque_pass_2d_node.rs")
transparent2d = read("engine/vendor/bevy_core_pipeline/src/core_2d/main_transparent_pass_2d_node.rs")
assert "camera.schedule == Core2d.intern()" in core2d
assert "target_counts.get(&camera.target) == Some(&1)" in core2d
assert "TextureUsages::TRANSIENT_ATTACHMENT" in core2d
assert "depth.get_attachment(StoreOp::Discard)" in opaque2d
assert "LoadOp::Clear(0.0)" in opaque2d
assert "platinum_transient_depth" in transparent2d

renderer = read("engine/vendor/bevy_render/src/renderer/mod.rs")
window = read("engine/vendor/bevy_render/src/view/window/mod.rs")
assert "output_writers == 1" in renderer
assert "platinum_materialize_late_blit(&mut encoder)" in renderer
assert renderer.index("platinum_materialize_late_blit(&mut encoder)") < renderer.index("crate::view::screenshot::submit_screenshot_commands")
assert "frame.texture.usage().contains(TextureUsages::RENDER_ATTACHMENT)" in window
assert "platinum_wake_completion_poller();" in metal
assert "pending_current" in read("engine/vendor/bevy_pbr/src/render/skin.rs")
assert "mem::swap(&mut uniform.pending_current, &mut uniform.pending_previous);" in read("engine/vendor/bevy_pbr/src/render/skin.rs")
assert "id: sustained-package" in workflow
assert "steps.sustained-package.outcome == 'success'" in workflow
assert workflow.index("Upload signed iOS IPA") < workflow.index("Package Apple Sustained Execution comparison IPA") if "Upload signed iOS IPA" in workflow else workflow.index("Package Apple Sustained Execution comparison IPA") > workflow.index("codesign --force --sign -")

# Keep the Duo orientation and Mods menu protections in the actual build inputs.
duo_scene = read("engine/vendor/winit/src/platform_impl/ios/platinum_scene.rs")
duo_view = read("engine/vendor/winit/src/platform_impl/ios/view.rs")
duo_controller = read("engine/vendor/winit/src/platform_impl/ios/view_controller.rs")
mods = read("engine/nvf-play/src/mobile_mods.rs")
mods_layout = read("engine/nvf-play/src/mobile_mods_layout.rs")
policies = read(".github/scripts/platinum-ios-policy-tests.rs")
assert "fixedCoordinateSpace" in duo_scene
assert "requestGeometryUpdateWithPreferences" in duo_scene
assert "windowScene:didUpdateEffectiveGeometry:" in duo_scene
assert "duo_adaptive_view()" in duo_scene and "duo_orientation_mask()" in duo_controller
assert "if duo_adaptive_view() && previous_size" in duo_view
assert all(x in workflow for x in ("UIInterfaceOrientationPortrait", "UIInterfaceOrientationLandscapeLeft", "UIInterfaceOrientationLandscapeRight"))
assert "TextLayout::linebreak(LineBreak::NoWrap)" in mods
assert "min_width: Val::Px(width)" in mods and "flex_wrap: FlexWrap::Wrap" in mods
assert "rows_for_viewport(" in mods and "mobile_mods_layout.rs" in policies
assert "actions_reserve_a_single_line_and_touch_target" in mods_layout
assert "platinum_display_geometry.rs" in policies

print(f"Platinum Engine {version}: profile, cache, packaging, shader, visibility, Metal, streaming and lifetime guards passed.")
