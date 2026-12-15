# Platinum CPU-first thermal follow-up

Baseline: Build 448 source `5046660b25105767f0bc93aedd13cbaf3f5fef84`. The purpose of this follow-up is less recurring CPU work at the same simulation, rendering and audio quality, not lower resolution, frame rate, actor update rate or thermal safety limits. Native type-check and controlled device measurements are required before declaring a sustained-power improvement.

## 1. CPU scheduling and geometry uploads

Apple's [CPU scheduling guidance](https://developer.apple.com/documentation/xcode/scheduling-cpu-work-efficiently) prioritizes eliminating unnecessary work and scheduling overhead. The existing empty-class gate still submits independent active-class jobs. Group the same class buffer writes across phases into at most three ordinary scoped tasks (zero when there is only one class). Preserve every existing indirect parameter and GPU-writable batch-set operation and the join before the consumer. The original path remains available with benchmark JSON `"group_geometry_uploads": false`. The existing `geometry_upload_tasks` count is task submissions, not hardware wakeups.

## 2. NPC simulation

Spatial coherence and broad-phase pruning are established techniques (e.g. [Box2D collision broad phase](https://box2d.org/documentation/md_collision.html)). The existing ordered 36-unit spatial buckets had been rebuilt on every separation pass. Reuse the candidate pair plan only if the entire ordered sequence of spatial keys is identical. Current positions, vertical separation, admission, movable state, push order, path arrival, navmesh projection and speed cap are unchanged. Dense scenes retain the streaming fallback and never retain more than 65,536 pairs. Cache the exact world-presence query by documented world epoch and presence serial; no cached death, position or activity state. Process classification reads cell-buffer membership once per actor, re-reading after a carry. Monitor `npc_separation_reuse` alongside existing work counts.

## 3. UI

Apple's [rendering efficiency guidance](https://developer.apple.com/documentation/xcode/improving-your-app-s-rendering-efficiency) recommends avoiding computations for unchanged display regions. The hidden enemy HUD need not traverse its entire descendant tree to apply colors; on its first visible frame the original pass still runs after drawing/text/pip updates. Preserve all visible hostility changes and alpha. The existing paint-key and text-change gates remain. Do not reduce input responsiveness, animation cadence or HUD update rates.

## 4. CPU-side Metal

Apple's [argument-buffer guidance](https://developer.apple.com/documentation/metal/managing-groups-of-resources-with-argument-buffers) recommends fewer CPU commands, and the [multi-resource API](https://developer.apple.com/documentation/metal/mtlrendercommandencoder/useresources:count:usage:stages:) preserves declarations for subsequent draws. The previously implemented iOS resource batching is enabled by the normal iOS benchmark configuration; grouping uses identical usage and stage masks, and direct textures/samplers use their existing contiguous slots. The existing `batch_metal_bindings: false` opt-out is retained. No shader layout, ICB eligibility, hazard declaration, command-buffer ordering or residency lifetime change. Compare native call counts and device launch/rendering before treating this as a verified energy gain.

## 5. Audio

Apple's [real-time audio guidance](https://developer.apple.com/documentation/avfaudio/building-a-signal-generator) avoids allocation and locks in the callback; [Accelerate](https://developer.apple.com/accelerate/) documents energy-efficient vector math. Keep the eight independent comb delay rings, coefficients, accumulation order and FTZ behavior. Pack their feedback states so ARM64's existing optional SIMD path loads/stores them directly rather than gathering/scattering from individual filters. Scalar and vector paths share the same feedback state. Existing `vector_reverb` opt-in stays opt-in until real ARM64 equivalence and performance measurement; no audio quality reduction. Test the packed scalar recurrence bit-for-bit.

## 6. Scripts and animation

Reuse immutable actor candidate membership for trigger evaluation only when the placed-reference table identity and exact loaded/moved sets match. Preserve FormID ordering and deduplication. Every frame still checks live presence, death, loaded cell, position, scale, intersection and events. Add separate actor membership rebuild/reuse diagnostics. No blanket script or animation throttling; prioritize measured hot work over inexpensive idle animation.

## Validation

- Standalone production kernel tests cover exact NPC pair-plan invalidation, bounded dense fallback, presence revision, audio recurrence equivalence, geometry grouping and existing pacing policies.
- Native integration audit extends its existing kernel checks with geometry grouping and type-checks the actual iOS entry point using the locked Apple target/profile.
- Device A/B: same save/route, screen brightness, resolution, FPS cap, ambient temperature, charging state and recording duration. Compare CPU instruction rate/power impact, high-QoS and P-core occupancy, frame time, GPU drawable time, thermal progression, geometry tasks, NPC plan reuse, script membership reuse and Metal native-call counts. Verify loading, combat, NPC behavior, trigger dispatch, UI and reverb. The existing temperature protections remain active. Do not interpret synthetic kernel timings or work counts as watts or guaranteed FPS.
