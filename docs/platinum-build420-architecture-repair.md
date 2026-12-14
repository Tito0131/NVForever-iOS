# Sustained architecture repair — build 420 baseline

Tested source 82e15470c2d31759e99b42d2f957479595c4e5f2, run 420, Platinum 0.0.38. Branch platinum-sustained-efficiency. This is the first repair slice, not a validated device release.

## Evidence
- 1320.19 s session; Serious thermal state at final sample, effective 30 FPS ceiling and 29.54 measured FPS; no OS thermal recovery in test.
- Main indexed ICB zero accepted jobs; depth ICB accepted 132244 jobs. 192/254 pipeline requests rejected. HAL requested ICB capability even for UI, post, sprite and blit pipelines.
- Both ordinary and admitted continuous Hi-Z reductions recorded zero successful dispatches; 44341 continuous early attempts reported not ready. This is a pipeline readiness defect before any reuse decision.
- Portal shared mesh decision counts are reuse counters, not 138 million individual mesh tests; changed membership checks are separate (5338413).
- All main tile-memory fusion admissions blocked by MSAA or scene/transmission proof; do not bypass correctness checks.

## First repair slice
- Scope ICB support requests away from known unrelated rendering pipelines; preserve standard fallback and valid mesh candidates. Main ICB is not yet repaired.
- Return packed Hi-Z shader optimization to opt-in baseline comparison; expose the four pipeline readiness states and first permanent error for each in exported diagnostics. Do not claim baseline shader compilation is fixed until actual dispatch is recorded.
- Suppress repeated room bounds/membership component writes on identical values. No scene visibility or gameplay policy change.
- Center iOS captions using bounded text layout and symmetric button-relative positioning; retain touch geometry and existing controls.

## Gates
- No new IPA authorization in this slice. Preserve selected world/output resolution, 60 FPS target and OS safety limits.
- Require standard depth variants ready and nonzero encoded reductions before re-enabling the packed variant by default; validate fresh depth and late rechecks, camera cuts and portal transitions.
- Require nonzero main ICB accepted jobs and execute receipts before claiming main ICB success; preserve direct and indirect fallback and compare matched scenes.
- Compare same save, route, brightness, charging state and settings across 45–60 minute sessions; measure commits/sec, per-phase draws, CPU occupancy and thermal-state residence. Frame time alone is not energy.
- Next architectural targets: main shader compatibility and resource admission; native submission boundaries and transmission copies; independent CPU and GPU workload isolation. No speculative thermal threshold changes.
- Native ARM64 compilation and device verification remain outstanding.

## Stage 2 — native submission boundaries and main ICB compatibility audit

Build 420's final counters: main examined 214762 below-minimum batch sets, 477 unsupported/pending eligible pipelines, 499 missing phase resources and zero accepted jobs; early and late depth accepted 66142 + 66102 jobs. 62103 root finish barriers, 131318 camera finish barriers, zero avoided, zero cross-camera tails reclaimed. These are CPU recording boundaries, not native commit counts.

Source confirms Naga/wgpu maps non-array textures and samplers directly to MSL resource slots, while binding arrays use buffers. Apple ICB resource model uses buffers and argument buffers; driver rejects many fragment shaders. This is an architectural resource-binding issue, not something to fix by forcing supportIndirectCommandBuffers. Add exact entry-point direct texture/sampler/external resource counts to rejection examples and weighted below-minimum argument counts, preserving the exact batch/receipt checks and existing threshold. A full argument-buffer migration requires paired shader translation, binding layout, sampler support, residency, lifetime and consumer parity tests. Do not claim it has been implemented.

Remove unnecessary ICB finish/retirement boundaries only for audited Core2d schedules. Allow adjacent 2D shared encoder tails even with depth ICB active. Finish the deferred non-ICB prefix before any later potential producer; preserve all 3D/custom schedule boundaries, ordering, fences, fallback and receipt correctness. No GPU wait or new submission is added. This can reduce CPU finish barriers and can consolidate adjacent 2D cameras; it does not guarantee fewer 3D commits. Root finish counter now also includes deferred-prefix barriers.

References: https://developer.apple.com/documentation/metal/encoding-indirect-command-buffers-on-the-gpu ; https://developer.apple.com/documentation/metal/improving-cpu-performance-by-using-argument-buffers ; https://developer-mdn.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html .

No IPA or validation workflow authorization; native compilation and on-device testing remain outstanding. Next: dedicated textured argument-buffer proof before changing the main renderer, then ordered ICB producer consolidation and transmission/render-graph pass work.
