# Platinum Engine — post-457 source-work reduction candidate

Baseline: build 457.1, f9cc5b69bc66a9a905127eaa4cc57a0bf9d351a5.
The Dec 19 Power Profiler session reports roughly 6.67 billion instructions/s,
75.5% of sampled CPU time on performance cores, and 21.8% kernel CPU time.
Active gameplay consumed about 20.23 ms of process CPU per presented frame
(sum over threads, not frame latency), with about 8.29 native Metal commits
and 823 encoded draw/execute calls per present, of which 461 were depth.
The same session reached serious thermal pressure after approximately 13m19s;
this is not a controlled before/after comparison. Menu samples consumed
around 1.19 cores, including about 1.14 without an active 3D camera.
Do not conflate power-proxy instruction counts or native API counters with
measured energy. The archive does not contain usable per-process Energy Impact.

## Landed candidate
1. Exact render-pass resource declaration reuse. Build 457 census at the end
   of the run: 330,292,917 indirect resource declarations and 12,407,826
   native declaration calls. Keep the first declaration and any changed or
   writable declaration; cache read-only receipts only for the current
   render pass and exact usage/stage masks. A changed mask invalidates
   receipts. Native ICB explicit declarations remain and invalidate
   overlapping cached pointers. Compute dispatch keeps the previous batching
   path (usage scopes may change between dispatches). No residency-set
   substitution, hazard tracking relaxation, or change to resource lifetimes.
   Startup A/B `"reuse_metal_declarations": false` restores prior batching.
2. Proven-hidden particle geometry. The existing no-camera visibility
   fallback considers everything visible. On iOS only, an active menu UI
   camera with no active 3D cameras suppresses regular and effect particle
   mesh building; still consume the pending basis, retain simulation and
   visibility, and rebuild normally on release. An absent or uninitialized
   camera without an active menu UI retains the fail-open behavior. Benchmark
   `"covered_particle_builds": false` restores the original path.
3. Consistent ICB admission A/B. In 457, the 3 depth/main candidate lanes
   encountered approximately 8.53M below-minimum candidate rows (average
   around 3.17 arguments/row). This does not prove 16 is profitable. Configure
   `"icb_min_batch": 16`, 24 or 32 in the existing benchmark JSON. Producer
   preclassification, extraction, native job checks, and consumer all share
   the same startup threshold, existing capacity/receipt/fallback limits.
   Default remains 32 until controlled evidence supports a lower setting.
   No quality, resolution, simulation frequency or normal gameplay cap change.

Diagnostic counters: native_metal_declaration_reuse (groups, logical resources,
native calls skipped), covered_particle_builds (regular/effect system skips),
native_icb_candidates (selected minimum, existing census). They report encoded
or omitted work, not energy or GPU completion.

## Verification
- Host offline policy test suite: 57 passing (including four new declaration
  tests); compile the exact production policy with the existing test harness.
- ARM64 iOS-target cargo check of vendored wgpu-hal passed.
- Full Bevy renderer/app integration check was blocked in Linux by missing
  Apple SDK/xcrun (and clang); not an app compilation success. No IPA launched.
  Device API validation required: alternating bind groups, changed stages,
  ICB/fallback draws, water, alpha and depth material transitions, menu
  enter/exit, loading, save/load, scoped cameras and particle effects.

## Next implementation order and device gates
- Test one switch at a time on the same scene, frame cap and resolution,
  starting at the same nominal temperature, identical duration and charging
  state. Record process CPU ms/present, instructions/s, P/E time share,
  native commits/present, GPU times, actual presented FPS and thermal timeline.
  Compare declaration skip counters against total declarations rather than
  assuming reduction in CPU time. If regressions occur restore the gate.
- Geometry/depth: larger compatible static batches, remove redundant depth
  and indirect argument jobs only when eligibility, depth consumers (Hi-Z,
  shadows, depth-aware effects) and draw continuity are proven. Depth was
  56% of encoded work. Do not indiscriminately disable prepasses or culling.
  16/24 ICB A/B is an experiment, not the full solution to small batches.
- Split native camera/graph submissions by dependency boundaries: 8.29
  commits/present suggests work remains; validate queue and producer/consumer
  ordering before merging, preserve the early depth pyramid and completion.
  Apple tile rendering rewards fewer load/store trips but pass fusion must
  preserve attachment semantics. Transmission late-reader census confirmed
  explicit material readers rather than absent records; no blanket copy
  deletion. Need an audited scene-color consumer strategy.
- CPU main schedule: NPC reconciliation handles pending hours, load epochs,
  movement/created refs, trip requests and scripts even at zero delta.
  Separate changed-data reconciliation from per-tick simulation before
  gating; avoid dropping wait/sleep and save/load events. Animation pose
  change-driven admission must preserve bone writers and presentation.
- Scheduling: use existing compute_workers 1/2/3 test controls; compare total
  process CPU and frame deadline rather than force affinity or blanket QoS.
  Keep normal 60 FPS, selected output/world resolution, thermal protections.
- Targets contingent on evidence: 12–15 ms summed CPU/present, 4–5B
  instructions/s, 3–5 commits/present, fewer than 500 encoded draws/present.
  These are targets and not a performance prediction or admission gate.

## Primary technical references
- Apple Metal render encoder useResource (usage/stage declarations; last
  declaration may reconfigure access):
  https://developer.apple.com/documentation/metal/mtlrendercommandencoder/useresource(_:usage:stages:)
- Apple resource residency sets (not a hazard tracker):
  https://developer.apple.com/documentation/metal/mtlresidencyset
- Apple GPU-driven ICB producer:
  https://developer.apple.com/documentation/metal/encoding-indirect-command-buffers-on-the-gpu
- Apple GPU tile-based render pass/attachment architecture:
  https://developer.apple.com/documentation/metal/tailor-your-apps-for-apple-gpus-and-tile-based-deferred-rendering
