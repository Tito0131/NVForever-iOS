# Platinum Engine 0.0.38 — stage 1

Base: Build 50 / 0.0.37 (29fea138e331aed81318eab7bf5b442b92dd19f5). Active build branch and compiled checkpoints are unchanged.

- Config B defaults on recognized A19-class hardware, three drawables requested; older/unrecognized hardware keeps the previous late-copy path. Explicit benchmark overrides remain available. No change to render resolution or thermal caps.
- `Mojave-Benchmark.json` accepts `gpu_occlusion: true/false` (opt-in override of existing engine setting; omitted leaves saved setting alone) and `taa_resource_reuse: true/false` (default true). Compare each independently, after restart. Existing A/B/C JSON files remain compatible. The TAA path retains per-view uniforms and up to four bind groups by exact GPU resource identity. No shader, history, or color changes.
- Device test required: compare sky/world, interiors, VATS, scoped aim, resize, TAA off/on, load/save, and 15–20 min thermal behavior. No claim of verified FPS gains. GPU occlusion effectiveness must be checked against adapter support. Future stages: actual visibility/draw diagnostics, image-space neutral path proof, render graph and static batching audit. Do not ship speculative pass fusion or shadow changes without correctness checks.

Example rollback of TAA reuse while keeping B: `{"drawable_latency":2,"late_drawable":false,"frame_cap":60,"taa_resource_reuse":false}`.

## Stage 2: instrumentation

Five-second report now includes world-camera pitch range and number of skyward frames, an any-view ECS mesh visibility snapshot (not draw calls), main-camera occlusion/TAA component presence, requested graphics configuration, requested drawable latency, GPU preprocessing capability, and TAA binding hit/miss/uncached counters. No readbacks or synchronous GPU waits added. Actual hardware draw counts, exclusive GPU pass duration and actual layer drawable count remain future work. No graphics changes in this stage.
