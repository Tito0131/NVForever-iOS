# Build 457 follow-up: incremental live created-actor admission

## Why this stage follows the Metal candidates

Build 457 still spent about 20.23 ms summed process CPU per active gameplay
frame. The previous candidate reduces repeated native declarations, depth
pipeline fragmentation and eligible submissions. This stage targets redundant
simulation bookkeeping rather than changing simulation cadence. The old
`Game::created_actors` walks every dynamic world reference (including dropped
items, markers and deleted references), and the resident driver may perform
that search twice in an ordinary frame. Unlike the existing non-actor index,
this query also has to handle mutable base identity and deletion exactly.

Apple's [battery efficiency guidance](https://developer.apple.com/documentation/xcode/reducing-your-app-s-battery-use)
prioritizes removing unnecessary computation before optimizing the remaining
work. The 457 capture does not separately time actor discovery; the source
audit proves the repeated enumeration, not the size of its device benefit.

## Candidate behavior

- Maintain a lazy, per-World ordered live created-actor index. Build it from
  the original dynamic reference enumeration on the first read. Only dynamic
  reference mutations (including mutable borrows, placement/drop, removal)
  enter the dirty ledger. Reconcile their final base and deletion state on
  read; deduplicate touched IDs. The 4096-entry dirty ledger limit falls back
  to one exact rebuild, not an incomplete index. An alternate FormStore also
  invalidates the index. Disabled actors still appear, as they did before.
- An opaque World-instance/membership receipt allows resident discovery to
  return no candidate vector on steady-state frames, even when actor positions
  are updated. A new world/restored save cannot reuse an old receipt. Ordering,
  known-reference filtering and normal actor placement/spacing are preserved.
  The same ordered admission list drives spacing and resident insertion;
  spacing writes position only and does not change actor membership.
- The append-only resident list now has a frontier for one-time creature
  rooted/immobile classification, analogous to the existing join frontier.
  A fresh resident Core resets it. No NPC package choices, physics updates,
  wait/sleep events, movement, or scripting schedules are skipped.
- The startup benchmark option `"indexed_created_actors": false` restores
  the full ordered dynamic actor query, without maintaining the index. The
  single admission-list reuse and rooted frontier remain independent of this
  switch. No graphics, thermal policy, FPS cap, or resolution change.

## Verification and next device evidence

44 headless simulation unit tests passed, including the new differential
ordered-membership/mutation/restore test and bounded dirty-ledger test. One
existing test was ignored. The offline registry lacks proptest; the unrelated
inventory property test and its dev dependency were omitted **only in the
temporary test checkout**, not in the committed source. All five modified Rust
source files parsed with rustfmt. `cargo check --offline --target aarch64-apple-ios -p fnv-game`
passed, including the new fnv-sim iOS code, with the current game/install layer
sources. This is a Rust metadata/type check, not app linking. The full app and real Metal runtime still
require Apple SDK compilation and on-device validation.

The iOS diagnostics row `created_actor_index` exposes cumulative queries,
full rebuilds, full rows scanned, dirty rows rechecked and unchanged admission
receipts. Those are work counts, not elapsed CPU time or power. Compare matched
vanilla save/route sessions (same resolution, cap, starting thermal state and
charging condition), including script-created actors, disable/delete/re-enable,
save/load, cell transition and modded placed actors. Verify unchanged admissions
grow on steady frames, and rechecked rows remain materially below the original
enumeration cost. Judge sustained device benefit using process CPU/frame,
instructions/s, native submissions/draws, thermal residency and rendered FPS.
No IPA launch or release promotion in this source-only candidate.
