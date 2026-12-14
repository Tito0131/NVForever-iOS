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

## Stage 3 — native textured ICB feasibility and parity gate

The game now records four synthetic normal-versus-ICB pipeline creation outcomes once, on the existing device probe path: direct texture/sampler opaque and alpha mask, then argument-buffer opaque and alpha mask. Results do not admit production pipelines, replace the working depth bridge, or change a frame's render passes. A single startup compilation cost is intentional. The same MSL source is mirrored in the standalone graphics fixture (source parity checked when staging).

The standalone graphics fixture adds a separate textured_icb result: GPU-generated two-slot indexed ICB (one drawable, one zero-instance reset), inherited pipeline and buffer state, CPU-encoded argument buffer with real texture and sampler, explicit indirect residency, and six 32x32 readbacks across opaque/alpha-mask and direct-binding/direct-argument/ICB paths. Every pixel must match a known CPU texel pattern and direct-reference pixels, including discarded coverage. The separate result must be explicitly green before production argument-buffer integration. The existing graphics-fixture pass flag retains its original scope; unsupported devices report an explicit skip, not a success. This is a probe, not the production shader translation or resource residency migration. No production ICB thresholds, graphics settings or frame caps changed.

Source: https://developer.apple.com/documentation/metal/mtlindirectrendercommand/setfragmentbuffer(_:offset:at:) ; https://developer.apple.com/documentation/metal/managing-groups-of-resources-with-argument-buffers ; https://developer.apple.com/documentation/metal/encoding-indirect-command-buffers-on-the-gpu .

Validation sequence: compile the native probe and next game build only when authorized. Inspect native_icb_textured_probe in the game export; run the standalone graphics fixture and inspect textured_icb.passed, per-path pixel mismatches, and coverage. If the argument-buffer variants compile and pass, implement an explicitly scoped material binding path with a complete layout ABI, encoder/residency contract and fallback before enabling it for actual scene materials. No native compilation or GPU execution was performed during this stage.

## Stage 4 — resource-aware native Metal pass packing

Source audit found that the existing camera command-buffer packing gate rejects all later render/compute passes whenever *any* prior attachment has been discarded, regardless of whether the next pass uses that resource. Discard records persist until initialization or command-buffer completion. This can fragment the 3D graph even when the passes use disjoint resources.

Replace the global rejection with a conservative whole-texture identity proof against current color, depth/stencil and resolve attachments and all recorded bind-group texture-init actions. Treat any render bundle as a conflict while prior discards exist. Compute passes check all explicit bind groups. Do not remove pending discard records, change initialization semantics, relax current-pass Store restrictions, bypass query or indirect validation, or change the Metal queue/ICB ordering. Existing unexpected-pre-pass-fixup checks remain active. An unrelated discarded texture no longer forces the normal split/transition-buffer path; a matching texture, including another view of it, does. No scan is performed on the fast path with no prior discards. Add four admission/conflict counters to normal game diagnostics; actual appended passes and native commits per presentation remain the outcome metrics.

The raw-only ICB translation producer still splits the normal wgpu command stream at explicit graph boundaries. Combining raw HAL recording with wgpu encoding on the same encoder is prohibited by its EncodingApi contract; no unsafe bypass or speculative merge is included. MSAA transmission resolves still need a correctly ordered source image and cannot resolve into the same attachment currently being sampled. Those are separate architectural work, not fixes accomplished by this stage. Reference: https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html and https://developer.apple.com/documentation/metal/resource-synchronization .

Validation: compile only on authorization. Compare native_metal_discard_packing safe counts, native_metal_pass_packing appended counts, native command-buffer commits/presentation and image parity in matched scenes. Exercise MSAA, depth/alpha masks, render bundles, resize, UI, shadows, texture discard then re-read, and suspend/resume. Roll back with existing metal_pass_packing=false benchmark override if necessary. No thermal/performance guarantee or on-device testing yet.

## Stage 5 — transmission snapshot bandwidth and proof

Build 420 ended with 40077 full copies, 17970 reduced copies, 9423521910 logical texels avoided; 56075 late-reader views and 3009 real-reader views. Late-reader blocker counts show explicit material readers, not missing resources. NIF display-space additive shading intentionally samples the opaque snapshot; eliminating that read or approximating it with destination-color blending would change lighting and layered effects. Water and NIF refraction likewise need real snapshots. The main opaque view bind group includes the transmission texture, so attaching it as a direct opaque resolve target without changing bindings could violate attachment/read usage. No such unsafe merge attempted.

Extend the existing viewport-bounded copy to real/stepped readers only with explicit material proof. NIF replacement and water shaders were inspected: every scene-color sample uses transmission_uv, clamped to active viewport texel centers. Real proof defaults false, is explicitly owned by an extension replacing the fragment shader, and is required for every real reader plus proof/no-read for every late reader. No extra real-reader material walk on full-size views. Copy source and destination use identical origin/extent, retain texture dimensions and one-texel guard, including nonzero-origin viewports. Invalid rectangles, unknown materials, MSAA and disabled demand keep their existing full copy/resolve behavior. Preserve all steps and draw order. Retain unchanged transmission component when reserved texture/view/sampler identities and proof match; still reserve in TextureCache each frame. New counters distinguish unproven, invalid, full-size, reduced late, reduced real and MSAA operations. Added geometry regression cases, not executed here.

Potential gains depend on actual active viewport vs texture size and material proof. Full-size additive snapshots remain a major outstanding cost; a future tile-local/dedicated snapshot architecture must preserve the opaque reference (not the progressively blended destination), and prove real residency and image parity. No quality changes or native build authorization.

## Stage 6 — fixed-slot indirect parameter dispatch planning

The tested iOS ICB bridge uses fixed-count indexed commands; GPU-side counters are not needed by that path. Existing build logic still preflights three compute pipelines for every view, even if reset is disabled or one mesh class has no work. It also walks global phase groups twice and ties ICB eligibility to a reset bind group that the bridge does not consume. Split fixed-slot iOS dispatch planning from the original counted/desktop path. Visit the current view's consumer metadata, preflight only nonempty build classes, preserve exact per-range offsets, then emit one compute pass with no unused reset pipeline dependency and no redundant consecutive pipeline binds. Retain all-or-nothing required pipeline readiness; unknown/custom phase routing, counted reset behavior, original shader and output ABI remain unchanged. ICB still requires its existing phase resources and receipt checks. The broader preprocess readiness gate remains unchanged.

Fixed slots are independent by absolute index. Canonicalize only out-of-order disjoint ranges before existing contiguous coalescing, and omit empty dispatch jobs. Overlapping or malformed lists retain original ordering; counted/desktop never reorder. This can reduce repeated dispatches where allocation produced out-of-order adjacent ranges, but will not merge ranges separated by live batches in other views or phases. Add separate emitted-dispatch/workgroup/pipeline-bind and range counters to the diagnostic; no measured reduction asserted. Source regression cases for range ordering and overlap fallback added, native Rust tests not executed. Full GPU job-table/producer fusion is deferred pending proof of exact per-view ownership and ICB consumer ordering. Preserve world resolution, frame caps and build authorization.
