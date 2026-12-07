# Platinum Engine 0.1.0 — iOS architecture, stage 1
Baseline: successful Build 52 (0.0.38), 2d3232436b301037a9dc022124746f54c568ca86, preserved as platinum-0.0.38-build52-compiled-checkpoint. The separate 0.0.39 texture-quality staging branch is not merged or modified. This branch is diagnostic development, not a performance release.

## New opt-in workload isolation
Place Mojave-Benchmark.json in Documents, restart, use the same save/camera, resolution, cap, nominal thermal state, and no screen recording. Baseline:
```json
{"frame_cap":60,"fixed_resolution":true,"native_draw_counts":true}
```
Run separate tests adding ONE of hide_regular_particles, hide_effect_particles, skip_transparent_3d (true). The first two leave particle simulation running and hide the respective render entities, avoiding visible mesh rebuilds. The third skips the ordinary non-OIT Transparent3d phase for all 3D cameras, including auxiliary/menu cameras; it does not isolate only fire, and the image will intentionally be incomplete. OIT is unchanged. Never use these switches in normal play. Remove the file/restart to restore all workloads. Existing resolution, AA, shadows, reflections and occlusion options allow independent comparison without new shader changes. Keep thermal protection enabled.

## Native counts
CPU-side cumulative counts of Metal HAL direct, indexed, indirect, mesh draw and compute dispatch calls. Indirect multi-draw loops count the number of encoded calls, including potentially zero-work GPU arguments; direct vertex/index/instance counts are not measured. Unsupported indirect-count paths are not counted. Not a count of executed GPU draws, triangles, GPU time, or per-pass attribution. The eight relaxed atomic counters are opt-in; compare counted baseline against a normal run to check overhead. Snapshots are non-atomic across fields and may overlap encoding; use differences over multi-second windows, not per-frame identities.

## Next architectural milestones
GPU-instanced regular and effect particles (retain CPU simulation, ribbon fallback and ordering); baked distance-aware terrain materials; persistent spatial world batches; Apple tile-aware pass graph and attachment lifetime audit; native texture compression; CPU schedule restructuring; MetalFX/presentation. Stage 1 does not implement those rewrites and does not promise FPS gains. Preserve offline game data, save compatibility, UI, thermal safeguards and source/cache checkpoints.

## Validation
Exact source anchors and integration guards added. Full Rust compilation, host policies, Metal device validation and performance measurements remain required. The active build branch and automatic workflow branch filter remain unchanged.
