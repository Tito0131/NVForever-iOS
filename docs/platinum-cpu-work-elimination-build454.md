# Platinum — CPU work elimination after Build 454

Baseline: `d934ef129b62ce7c2a616c91373b917e9b0b970c`, branch
`platinum-thermal-isolation`. The December 19 device capture made CPU work the
priority: 75,796,536 geometric NPC candidates in 36,702 separation passes,
5,874,464 pairs actually tested, and 9,088,135 ICB below-minimum-count
rejections. Power Profiler CPU/GPU impact scores are **not** watts. Thermal
protection, cap transitions, the world resolution policy, AI process cadence
and simulation time remain unchanged.

## Source changes and invariants

- The agent map exposes read-only BTreeMap behavior and records all successful
  mutable accesses / inserts / removals. No mutable deref bypass; replacement
  maps have independent epochs. Separation consumes its own dirty journal.
- The retained spatial index updates exact body snapshots and neighboring
  cell pairs only when relevant actors change. Compaction preserves ascending
  FormID pair order, live presence/physics/death/height/mobile checks, follower
  arrival and navmesh placement. Furniture membership is updated through the
  same journal. No-pair residents have no dense solver rows. Invalid coordinates,
  small populations and exceptionally dense clusters use the original solver;
  the persistent pair memory cap remains 65,536. No proximity-based NPC removal.
- The resident mover independently consumes activity changes for the same
  pre-step search/chat snapshots. Joining touches only newly appended
  residents; a restored world constructs a fresh core. Speech holds are
  evaluated on current speaker/listener IDs using the existing predicate;
  seat transitions remain live. Creature combat checks visit the smaller
  of the creature and awareness indexes.
- Native ICB classification is produced alongside the existing multidraw
  batch-set preparation, only for a phase requested by the preceding consumer.
  It records candidate offsets and grouped rejected-row census counts, with
  identical order and limit semantics. Mixed custom batches, missing/empty
  bins, changed thresholds or an incomplete key/set mapping use the old
  traversal. No cross-frame indirect offset, GPU buffer, pipeline readiness,
  ICB receipt, resource lifetime or command ordering is cached. No shadow-only
  or parked lane is required to build the index on the next frame.
- HUD health shares one exact natural maximum calculation, while still
  applying scripted base overrides, permanent and temporary modifiers and
  damage on each read. Armor uses the live equipped index and unchanged slot
  conflict rule with no duplicated condition reads.
- CPU reports include independently sampled render-coordinator and GPU-poll
  thread clocks, sample ages and iteration intervals. They are not aligned
  exactly to the main/process clock window and must not be subtracted from
  that window. Poll iterations are not render frames. New counters separate
  actor records inspected, solver rows, fallback passes and actual ICB
  detailed consumer rows from the legacy census.

## Verification

Host AI tests: 330 tests passed across all original suites plus the two
retained spatial solver differential tests. The final carry integration
suite passed 223 tests, including new external mutation/activity-journal and
HUD health override tests. A subsequent real 32+ actor fixture test verified
external position, furniture and space changes and fixed physics ownership
(333 distinct AI tests across the suites). The
ICB index's exact order/census test passed from the actual helper in an
isolated host Rust test. All 53 existing standalone iOS/runtime policy tests
also passed.

A synthetic optimized Linux host harness drove 2,065 bodies, 32 potentially
changed actors per frame over 10,000 passes, including grid crossings. Initial retained index construction was excluded from the warm-loop counts. It
exercised the source PairPlan and retained SpatialIndex implementations,
with a mock population and no actual game/nav/physics/Metal. Both traversed
3,230,657 candidate pairs; baseline gathered 20,650,000 actor records and
initialized 20,650,000 solver rows, retained gathered 320,000 records and
initialized 4,787,893 rows. This is a 98.45% reduction in records inspected
and 76.81% in solver rows for this synthetic scenario, **not** an iPhone
power or whole-engine performance result. Differential tests explicitly
cover order, admission, mobility, furniture/removal, negative coordinates,
small/dense/unbounded fallbacks and recovery.

The locked Rust 1.100.1 arm64 iOS `bevy_render` type check passed with
`DOCS_RS=1` (the tracing-oslog crate's documented no-Xcode build-script
path) and `CARGO_FEATURE_NO_NEON=1` on Linux. The complete `nvforever --bin mojave-ios --features sysinfo/unknown-ci`
locked ARM64 Rust metadata check subsequently passed as well: only the
unavailable native SDK compile/link section in a temporary local copy of
`nvforever/build.rs` was bypassed for this check, with the original script
restored byte-for-byte before staging and publishing. This is not an
SDK-linked Apple build; no local check-only settings or script changes
should be used for the production IPA.

## Remaining device gates

At identical graphics settings and 60 FPS on the device, capture matched
cold-start gameplay segments, exterior and interior combat, crowded NPC
locations, menu transitions, waiting/sleeping and save/reload. Run for at
least 30 minutes and preferably 60; log nominal/fair/serious transitions,
60 FPS frame-time distribution, CPU time per frame, independent render and
poll CPU samples, new work counters, and Power Profiler scores. Compare
counter deltas per frame (not cumulative totals between sessions) and ensure
no new fallback concentration or persistent ICB rejection. Verify absence
of body overlap, stale seat state, path schedule or HUD value regressions.

Do not force unsafe queue/command-buffer merging just to reduce commit
counts: existing raw ICB consumer boundaries, resource transitions, fence
signaling and present ordering are independent obligations. Further
submission consolidation must use per-lane CPU attribution and exact
resource boundaries. Do not change worker pool count, priorities or AI
frequency without a matched A/B showing a benefit; fewer threads can
introduce deadline misses. The pinned LLVM exposes apple-a17 and apple-m5
but no apple-a19 target name; do not assume M5 is an equivalent iPhone
target or break the apple-a11 compatibility contract. PGO requires real
representative profiles plus measured validation, not speculative flags.

No IPA or validation workflow was explicitly dispatched in this change.
