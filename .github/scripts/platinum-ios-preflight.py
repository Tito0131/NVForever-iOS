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
# command_line_choice rejects a quality argument when the upscaler is Off.
launch = re.search(r'let mut args=vec!\[(.*?)\];', ios_source, re.S)
assert launch, "Missing iOS launch arguments"
assert '"--upscaler".into(),"off".into()' in launch.group(1), "Expected native default"
assert '"--upscaler-quality"' not in launch.group(1), "Off takes no quality argument"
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
metal_command = read("engine/vendor/wgpu-hal/src/metal/command.rs")
assert "record_attachment(at.ops, at.resolve_target.is_some())" in metal_command
assert "record_attachment(at.depth_ops, false)" in metal_command
assert "record_attachment(at.stencil_ops, false)" in metal_command
assert "platinum_gpu::attachments(actions)" in metal_command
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
assert "if count_attachments { super::platinum_gpu::attachments(actions); }" in metal_command
assert "metal_attachment_diagnostics:Option<bool>" in ios_source
assert "NVF_IOS_METAL_ATTACHMENT_DIAGNOSTICS" in metal
# Stage 1: all benchmark options default off and the legacy path is retained.
for key in ("native_draw_counts", "hide_regular_particles", "hide_effect_particles", "skip_transparent_3d"):
    assert f"{key}:bool" in ios_source
assert 'NVF_IOS_NATIVE_DRAW_COUNTS","0"' in ios_source
assert 'NVF_IOS_SKIP_TRANSPARENT_3D","0"' in ios_source
assert 'let seen = !hide && alive' in read("engine/nvforever/src/particles.rs")
assert 'let seen = !hide && alive' in read("engine/nvforever/src/effect_particles.rs")
assert 'if !has_oit && *SKIP.get_or_init' in read("engine/vendor/bevy_core_pipeline/src/core_3d/main_transparent_pass_3d_node.rs")
for n in range(8):
    assert metal_command.count(f"platinum_workload::add({n},") == 1
assert "hal_encoded_calls_not_gpu_executed_draws" in read("engine/nvforever/src/ios_platform/profiler.rs")
# Stage 2: instance-rate record path, procedural six-vertex quad, and legacy fallback.
particle_source=read("engine/nvforever/src/platinum_particles.rs")
pbr_mesh=read("engine/vendor/bevy_pbr/src/render/mesh.rs")
pbr_shader=read("engine/vendor/bevy_pbr/src/render/mesh.wesl")
for key in ("particle_direct_views","particle_instancing"):
    assert f"{key}:bool" in ios_source
assert "VertexStepMode::Instance" in pbr_mesh
assert "pass.draw(first..end, 0..gpu_mesh.vertex_count)" in pbr_mesh
assert "batch_range.end.checked_sub(batch_range.start) != Some(1)" in pbr_mesh
assert "p.vertex_index / 6u" in pbr_shader and "p.vertex_index % 6u" in pbr_shader
assert "platinum_particle_vertex" in pbr_mesh
assert "NoAutomaticBatching" in read("engine/nvforever/src/particles.rs")
assert "NoAutomaticBatching" in read("engine/nvforever/src/effect_particles.rs")
assert "e.solid_core.is_none()" in particle_source
assert "platinum_particle_center(&mesh)" in read("engine/vendor/bevy_render/src/mesh/mod.rs")
assert "PLATINUM_PARTICLE_SKIPS.fetch_add" in pbr_mesh
assert "cumulative_guard_skips" in read("engine/nvforever/src/ios_platform/profiler.rs")
# Stage 3: scope guards, launch configuration and explicit-gradient shader path.
terrain_rust=read("engine/nvforever/src/terrain.rs")
terrain_shader=read("engine/nvforever/src/terrain.wesl")
terrain_weights=read("engine/nvforever/src/terrain_weights.wesl")
assert "terrain_mobile_mode:u8" in ios_source and "b.terrain_mobile_mode<=3" in ios_source
assert "key.surface_bake || key.height_blend || key.parallax || key.anti_tiling" in terrain_rust
assert "PLATINUM_TERRAIN_ORDERED" in terrain_rust and "PLATINUM_TERRAIN_NORMAL_LOD" in terrain_rust
assert "if mobile_remaining == 0.0" in terrain_shader
assert "if mobile_detail > 0.0 && (counts.y" in terrain_shader
assert "colour = mobile_colour + mobile_remaining * colour;" in terrain_shader
assert "normal = mix(plain, mobile_unit, mobile_detail);" in terrain_shader
assert "smoothstep(4194304.0, 16777216.0, distance_squared)" in terrain_weights
assert "PLATINUM_TERRAIN_BASE_PRUNING" in terrain_rust
assert "@if(SCREEN_SPACE_AMBIENT_OCCLUSION) mobile_need_base = true;" in terrain_shader
assert "mobile_base_share > 0.0 && mobile_normal_detail > 0.0" in terrain_shader
assert "let uv_dx = mobile_fp.dx;" in terrain_shader
print(f"Platinum Engine {version}: profile, cache, packaging, shader, visibility, Metal, streaming, lifetime, workload, particle and terrain guards passed.")
