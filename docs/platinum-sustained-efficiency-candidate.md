# Platinum Engine — seven-stage sustained efficiency candidate

Runtime checkpoint: 3b13333fada5df63ef5a60cc4b2ae0e7956edcd2
Branch: platinum-sustained-efficiency

## Default-enabled new paths
- Bounded encoder finishing and empty graph command elision.
- Guarded main pass fusion, final prepass-only snapshots, scoped indirect work, persistent depth pyramids, rigid mesh input reuse.
- Conditional SGSR2 depth expansion elision, full-output grade fusion, marked alpha fusion.
- Sparse transform processing, persistent visibility and shadow candidates, parked workers, indexed game sync.
- Inactive skin uploads, empty buffer jobs, quiet menu pacing, inactive mesh bindings and live skeletal upload extent.

## Experimental, disabled by default
- Shared camera encoder (shared_camera_encoder)
- Transient 2D depth (transient_2d_depth)
- SGSR2 raw depth conversion (sgsr_fused_depth)
- Late direct output (late_direct_output)
- Bounded depth tail (bounded_depth_tail)

All retain independent benchmark switches. The ordinary device test should not use
Mojave-Benchmark.json, because benchmark mode changes thermal and menu policies.
Existing device graphics settings persist; the selected 956 x 440 world and
1434 x 660 output are test targets, not a new forced resolution.
Existing emergency thermal protection remains. No 120 FPS mode is reinstated.

## Build and test
Native IPA workflow: .github/workflows/ios-engine-smoke.yml, manual dispatch on
the sustained-efficiency branch or a head commit carrying the explicit IPA marker.
Keep working build 238 as fallback. Package version stays 0.0.38, with a new
workflow-generated build number. No signing, asset, deployment target or
compiler/profile changes. Separate fast check is deferred; mandatory build
preflight and compile are not bypassed.

After a successful IPA, compare with build 238 on the same route and settings:
60–90 minutes, including outdoor/indoor travel, Pip-Boy, search containers,
crafting/trading, grabbing, save/reload and background/foreground. Record
thermal-state residency, frame-time percentiles, effective resolution, CPU/GPU
timings, native command commits and logical avoidance counters. Inspect aliasing
and menu correctness. Do not equate encoded work avoidance with measured power.

Apple guidance:
https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html
https://developer.apple.com/documentation/xcode/scheduling-cpu-work-efficiently
https://developer.apple.com/documentation/metal/reducing-the-memory-footprint-of-metal-apps
https://developer.apple.com/documentation/xcode/optimizing-gpu-performance

Status: source candidate only, no successful native build or device results yet.

## Sustained fixed-resolution pressure control

Preserve confirmed pressure across thermal-state and cap transitions while discarding mixed measurement windows. Two consecutive complete quiet samples or four consecutive quiet samples with partial data are required to clear the latch. Six consecutive high nominal windows (normally about 30 seconds) may admit workload rank 2 before Fair; ranks 1 and 2 preserve the selected FPS ceiling, resolution, geometry and shadow resolution, but use the existing reduced shadow refresh cadence. Only Serious/Critical may reduce the gameplay FPS ceiling; a confirmed Fair/Nominal reading immediately restores the selected ceiling while retaining rank-2 workload savings. Missing OS feedback cannot release an active safety cap. For confirmed rank-2 GPU pressure at 60 FPS and Nominal/Fair, enable the existing late-drawable graph admission wait only if two graph submissions remain outstanding. The existing maximum 8 ms fail-open wait, fence callbacks and queue ordering are preserved; no extra GPU commands or thread are created. It disengages on missing GPU samples, cap change, menu/lifecycle boundary or non-gameplay. Benchmark opt-in sustained_workload:true permits controlled fixed-resolution endurance comparisons without enabling automatic resolution. Apple thermal states are categorical and these engineering thresholds are not temperatures. Device power/thermal and frame pacing validation remains necessary.
