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
