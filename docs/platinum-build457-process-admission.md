# Platinum 457 — exact resident admission reuse

Parent: 549957ccfa51439621fca7c619e3b846c4da1e18. Source-only efficiency branch; no release promotion or IPA dispatch.

## Work removed

The resident loop still decides all actual AI transitions in its original order. It no longer needs to repeat unchanged local loaded-cell lookups, buffered-cell lookups, or the remaining-path point scan. Local area and route receipts keep weak allocation identities, and path progress can reuse a prior suffix scan until a route replacement, backwards progress or loaded-area replacement. The buffer uses a membership revision, not a frame counter; pending carries, capacity eviction, interior/exterior membership and reachable-door changes invalidate receipts. Co-op guest areas retain the old live high/path queries. Follow-goal leader promotion remains live. High actors keep the same per-frame game-calendar last-loaded time in their resident record, eliminating a separate hash-map write and retaining the original recent-travel filter. Shared path ownership preserves its serialized payload.

No process intervals, AI budgets, frame-rate, simulation time, selected render resolution or thermal thresholds were changed. No new save fields. The cache is runtime-only and rebuilds after world/route changes.

## Measurement

iOS default on; benchmark JSON `"retained_process_cells": false` restores live cell/path admission (not shared route storage or the direct last-loaded timestamp). Environment setting: `NVF_PLATINUM_RETAINED_PROCESS_CELLS`. The diagnostics row `resident_process_admission` reports cumulative local cell queries/reuses, buffer queries/reuses, path queries/reuses, actual scans and actual points tested. Compare counter deltas and CPU/power/frame-time in the same scene, route, thermal starting condition and duration. Counters are work counts, not time or watts. Benchmark no-cache uses the original forward scan; cold cached scan searches from the last leg to establish exact suffix reuse.

## Validation (2026-12-20)

- Rustfmt parser accepted the six changed source files (syntax check, not full app build).
- Offline arm64 iOS cargo check of fnv-ai including tests succeeded in a hydrated targeted checkout, with an extracted headless copy of production resident process_levels and buffer code type-checked against real AI/game/nav types. Bevy ECS and full engine linkage are not verified.
- Nine focused host tests passed using exact extracted production receipt and buffer code with compiled real fnv-nav, fnv-world, fnv-sim and serde_json dependencies: local membership and changed area/cell, route suffix, replacement and copy-on-write mutation, serialization payload, buffered revision, immediate carry, pending batch, capacity eviction and interior isolation. A 256-point unchanged distant route required 256 initial point checks and zero further checks for 600 repeated queries.
- Full fnv-ai host cargo test could not finish linking fnv-game due to workspace storage exhaustion; extracted tests above were run instead. Temporary harnesses and offline dependency adjustments are not part of this commit.
- No native iOS app link, IPA, device test, or measured thermal/FPS result. Before release, compare A/B diagnostics on device, test NPC entry/exit/door crossing and wait/sleep, follow packages, save/load, mod-created actors and co-op.
