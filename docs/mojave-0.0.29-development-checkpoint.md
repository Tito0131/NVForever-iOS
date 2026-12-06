# Project Mojave 0.0.29 — development checkpoint 1

Baseline: mojave-0.0.28-dev, commit 93b88ef5762a0e31880e5d3ab4661e2aa3f0e31d. Previous successful Actions run: 47620071252. Keep the baseline untouched.

## Implemented in source, pending compilation/device validation
- iOS container and barter share the normal touch release validator and hand-built presentation. A captured drag cannot also be a legacy pointer activation; physical input fallback retained.
- Continuous measured list offsets, clipping and approximately five visible rows in container/barter. Existing selection and trade verification retained.
- Quantity prompt uses touch-oriented hand-built presentation without desktop keyboard hint strings. Full redesign still pending.
- Terminal hacking: denser iOS layout, readable arrow labels, viewport clipping, fractional scrolling, scroll indicator, momentum release handling. Opaque native hacking view suppresses redundant 3D cameras and monitor creation; ordinary 3D terminal pages retained.
- Open/Close adaptive actions with cached door art; perspective caption reflects current POV; touch Aim/ADS+Fire requests weapon draw via normal control route.
- Removed upstream touch wheel quantization for Pip-Boy; downstream whole-row paths still need replacement.
- Streaming scratch storage reused without changing cell radius, collision or spawn order. Desktop-only item diagnostic formatting skipped on iOS.
- Thermal policy: temporary automatic 45 FPS cap at Fair, 30 FPS at Serious; existing hysteresis retained. Verify cadence at 45 FPS on device. Requested and effective cap distinguished in diagnostics, with active 3D camera and skinned mesh counts.
- Save and load implementation unchanged from 0.0.28.

## Outstanding work
- Complete true continuous Pip-Boy and remaining menu scrolling, improve quantity/touch sizing, diagnose and eliminate Pip-Boy legacy menu flash (earlier attempted change reverted to preserve live glance).
- Verify all container/barter gesture paths including rapid tap, drag, momentum, empty list, quantity confirmation, transfer direction, controller fallback. Verify terminal grid readability, clipping, hacking behavior, camera restoration, and all door/weapon/POV states.
- Actual GPU timing instrumentation when supported, renderer batching and allocation profiling, animation/visibility and streaming optimizations. Do not infer gains from code changes alone. Avoid visual quality reductions or gameplay changes.
- Compare matched routes and settings with baseline: sustained FPS, p95 frame time, >25ms frames, CPU/GPU time, memory and thermal transitions. Aim for sustained 60 FPS without serious heat.
- Verify original quests, DLC, world/physics/collision and in-process save restoration.

## Validation
First native ARM64 build uses existing incremental android-dev profile and unchanged cache settings. Compilation and IPA packaging checks are not device tests. No benchmark or regression result claimed until observed. This is a development checkpoint, not a finalized 0.0.29 release.
