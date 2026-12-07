# Platinum Engine 0.0.38 — stage 1

Base: Build 50 / 0.0.37 (29fea138e331aed81318eab7bf5b442b92dd19f5). Active build branch and compiled checkpoints are unchanged.

- Config B defaults on recognized A19-class hardware, three drawables requested; older/unrecognized hardware keeps the previous late-copy path. Explicit benchmark overrides remain available. No change to render resolution or thermal caps.
- `Mojave-Benchmark.json` accepts `gpu_occlusion: true/false` (opt-in override of existing engine setting; omitted leaves saved setting alone) and `taa_resource_reuse: true/false` (default true). Compare each independently, after restart. Existing A/B/C JSON files remain compatible. The TAA path retains per-view uniforms and up to four bind groups by exact GPU resource identity. No shader, history, or color changes.
- Device test required: compare sky/world, interiors, VATS, scoped aim, resize, TAA off/on, load/save, and 15–20 min thermal behavior. No claim of verified FPS gains. GPU occlusion effectiveness must be checked against adapter support. Future stages: actual visibility/draw diagnostics, image-space neutral path proof, render graph and static batching audit. Do not ship speculative pass fusion or shadow changes without correctness checks.

Example rollback of TAA reuse while keeping B: `{"drawable_latency":2,"late_drawable":false,"frame_cap":60,"taa_resource_reuse":false}`.

## Stage 2: instrumentation

Five-second report now includes world-camera pitch range and number of skyward frames, an any-view ECS mesh visibility snapshot (not draw calls), main-camera occlusion/TAA component presence, requested graphics configuration, requested drawable latency, GPU preprocessing capability, and TAA binding hit/miss/uncached counters. No readbacks or synchronous GPU waits added. Actual hardware draw counts, exclusive GPU pass duration and actual layer drawable count remain future work. No graphics changes in this stage.

## Stage 3: shader and diagnostic work reduction

TAA reset returns the same picture/history outputs before depth, neighborhood and reprojection work. On normal frames the center color/depth fetches are reused; neighborhood iteration and arithmetic order are unchanged. Neutral image grade skips only the luminance/tint/contrast transform, leaving the sRGB round trip, HDR excess, alpha marker, VATS, fade and photo effects intact (finite uniforms; small floating-point differences possible). The whole grade pass must not be skipped because it consumes the Pip-Boy alpha marker. On iOS without encoder timestamps, camera-driver auxiliary CPU timing uses an exact span ID instead of two diagnostic-only encoder objects; GPU timestamp-capable and Tracy paths remain unchanged. The renderer already skips empty transparent/transmissive draw phases. Changes require shader compilation and visual/device tests. No claim of actual driver command buffer savings until measured.

## Stage 4: existing batching and visibility efficiency

Audit: world::spawn_model shares PreparedModel mesh/material handles; model_swapped caches alternate-texture variants; emittance material variants are keyed by source and shared material; Bevy mesh pipeline already batches using mesh asset, material binding group, mesh slabs and lightmaps. No duplicate custom static merger or unsafe culling of entire loaded cells added. The iOS first-person exemption system now uses a startup scan, changed/added queries and removed-exemption events, preserving the legacy complete scan behind `indexed_first_person_culling:false`. Change filters can still scan ECS archetypes; this is not a spatial hierarchy. Render-pass tracking stores ordinary bind-group slots, dynamic offsets and vertex slots inline using existing smallvec dependency, with heap fallback for larger limits, preserving state semantics. Five-second geometry census reports visible NIF mesh/material candidate groups and explicit no-batch flags, bounded to 8192 distinct pairs; not actual draw calls. Device tests must check arms, weapons, warm poses, reflections, and culling off/on. Static geometry merger, actual draw-count instrumentation, and hierarchical spatial culling remain deferred pending evidence.
