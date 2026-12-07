# Platinum Engine 0.0.35 — thermal efficiency, first stage

Baseline: build 47, 0.0.34, fec3ddd988717806df1ba8be6c7707b002131822. Ambient test reported sustained outdoor performance losses after Fair thermal state; no causal proof of GPU clocks or power use. Benchmark was off and adaptive resolution active.

## Implemented
- Skip the legacy render-diagnostics resolve encoder, query-buffer copy and async map when no timestamps, pipeline statistics or explicit recorded GPU values exist. This is separate from the gameplay GPU readback system. CPU diagnostics still run and sum same-path spans. Reuse current diagnostic frame storage when its result is delivered synchronously. Any actual GPU query/value retains the old path.
- Reuse the empty completion channel owned by each exclusively checked-out staging buffer on iOS, instead of allocating a new bounded channel per readback. A buffer returns to the pool only after a successful result is received; mapping failures still retire it. Readback cadence, bytes, callback/event delivery and staging buffer eviction policy are unchanged.
- Count staging-buffer pool hits/misses, successful completed transfers and staging bytes by type, mapping failures and a bounded census of main-world readback entity IDs and names. Up to 24 source entries retained; overflow reported, top eight logged. Names may be missing. Completed bytes are not measured physical DRAM traffic. The finalization count alone cannot identify readback consumers or distinguish screenshots from readbacks.
- Preserve original RenderContext encoder labels. Rotate the existing sparse native Metal sample selection across graph buffers and collect bounded timing totals by original label (64 entries, top 12 by sampled time reported). Report actual user command-buffer totals per scope; internal present/fence/relay commands may not be included. Labels can be absent or changed by the backend; they do not guarantee exclusive pass timing.
- Keep the prior render graph order, late drawable path, frame caps, adaptive resolution thresholds, thermal safeguards, gameplay and bundle ID. No gameplay readback is disabled or throttled. No change to drawable ownership or surface synchronization.

## Acceptance
1. Compile/package; verify 0.0.35 binary, existing bundle ID and icon.
2. On device, confirm legacy_render_diagnostics CPU-only count grows with unavailable timestamp support, no new map/validation errors, and CPU spans remain fresh.
3. Inspect gpu_readback pool hits, failures, types, bytes, source labels and finalization counts. Validate normal menus, save/reload, combat, lighting, weather, screenshot/readback consumers and suspend/resume.
4. Compare native_metal_user_buffers and native_metal_graph_label counters over matched ambient gameplay routes and resolution ranks. Verify sampled pending counts remain bounded. Label totals are sampled durations, not full frame time or GPU utilization.
5. Compare nominal and Fair thermal phases on matched settings and routes; use normal room temperature, unplugged, stop if excessively hot. No FPS, wattage or endurance improvement is guaranteed.
6. Completion-channel reuse regression test added; compile/test execution and device validation pending.

## Deferred
Unidentified gameplay readbacks must be traced to their actual consumer before reducing cadence or removing them. General render graph command-buffer merging and nonblocking acquisition are deferred until dependencies and measured costs establish safe changes. Copy-free presentation, broad allocator/shader/culling optimization and native ProMotion are not implemented. No additional resolution degradation or changes to thermal limits.
