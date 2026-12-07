# Stage 1.1 — independent runtime foundation
Initial source checkpoint ee7e0927867675ace2f2c0096c6eea3cb65ca9d8. Stage 0 closed under approved revised gates and user-attested fallback IPA (exact binary identity unverified).
## Implemented
- Owner-thread-confined Runtime, process-unique checked session IDs (one relaxed atomic RMW per creation), independent lifecycle and world epochs. No steady-state locks, no per-event heap allocation, no unsafe in core. Work tickets are Copy, Send, Sync; session ID prevents foreign-runtime acceptance. Tickets are process-local, never persisted. Ticket acceptance does not deduplicate jobs; Stage 1.3 owns job-level ordering/deduplication.
- Two-phase world gate: begin invalidates old tickets and blocks general admission; finish requires matching owner token and foreground plus caller-proven commit or rollback readiness. Background does not accidentally reopen transaction. Drop without finish remains closed. Overflow and Stop fail closed; never roll generation back. Preparation jobs with specialized permissions and readiness must be implemented at integration, not allowed via general admission.
- LifecycleAdapter accepts observed platform states, defers activation until initialization ready, handles background launch, skipped intermediate notifications, duplicate events and terminal stop. It reports reset requirement; Stage 1.2 must consume it before simulation advances. Runtime !Send/!Sync means owner-thread confined, not automatically main-thread bound.
- Standalone UIKit probe uses UIApplicationDelegate (no scenes), calls narrow Rust C ABI on Darwin main thread; pthread_main_np verified by ABI, thread-local RefCell owner prevents cross-thread/reentrant mutation. Error codes fail closed in probe. Rust FFI builds with panic=abort. No gameplay, Metal, original iOS runtime or save state touched. UIApplication termination is not guaranteed; no reliance on callback for save persistence. Probe initializes UI before Ready; actual gameplay readiness must be integrated later. UIKit app-state enum explicitly translated; will-transition delegate uses semantic state to avoid stale property. Real scene-based lifecycle integration is not implemented.
## Validation and audit
18 Rust tests authored, including 27 short lifecycle-state combinations in one test, cross-session ticket rejection, transaction across suspend/resume, stale/foreign token, epoch overflow, dropped token and worker transfer. Lightweight branch-specific workflow executes host tests with pinned Rust and cross-compiles/links an ARM64 UIKit probe on macOS; it never compiles Bevy or Fallout, produces no signed IPA, and is separate from existing IPA/cache workflow. Host test and iOS link result must be checked from CI; local environment lacks rustc and iOS SDK. No device execution. The probe binary is not a deployable app package; actual iPhone lifecycle testing remains outstanding. Explicitly keep Stage 1.1 OPEN until compiled host and native probe results plus actual lifecycle integration/device evidence reviewed. No new full IPA build. 

## Follow-up source audit and device probe packaging
Apple's current documentation states that iOS 27 apps built with its latest SDK must adopt the UIScene lifecycle: https://developer.apple.com/documentation/uikit/transitioning-to-the-uikit-scene-based-life-cycle . Replaced app-only delegate prototype with single UIWindowScene delegate and explicit Info.plist scene configuration. Native ABI owner may be released only when stopped; fresh connection gets a new session ID. Removed raw mutable runtime access from lifecycle adapter, exposed narrow world gate operations instead. The scene probe writes a bounded 64-event log on lifecycle callbacks (diagnostic only, not per-frame; new connection replaces log), shows recent transitions, and does not write game files. Separate bundle ID com.illusionz131.platinumprobe prevents replacing the game under normal signing (user must preserve distinct bundle ID). Lightweight CI now builds and packages the ad-hoc signed IPA and SHA256; user signing/provisioning and device testing still required. This supersedes initial app-only/linked-binary probe notes above. Host tests and native packaging are not yet confirmed; no actual game integration. Stage 1.1 remains OPEN. No Fallout build dispatched.

## First CI failure and corrective checkpoint
Run 47930954146: host compile rejected deprecated AtomicU64::fetch_update under -D warnings (Rust 1.100.1 renamed try_update); device static library compiled but link failed for CGRectZero without CoreGraphics. Replaced with pinned-toolchain try_update, explicitly linked CoreGraphics, exposed the core module to avoid private-module dead-code warnings without suppressing diagnostics. Probe logs carry source SHA and build version verified during packaging. Latest CI must pass; prior run did not execute Rust tests or yield a linked probe. Scene-based successor run 47931278324 superseded by this corrective commit. No full engine build or runtime edits.

## Final standalone audit and physical device checkpoint (2026-12-07)
User authorized proceeding after review of the device log. Standalone Stage 1.1 accepted; production integration remains a mandatory open Stage 1.6 gate. This supersedes the earlier standalone CI/device-pending status, not the integration requirements.
- Tested source: 152ab8f6841683e35a85c01d4ca1bc930b22e10b; recovery branch platinum-stage1-1-validated points to that source. CI run 47931423105, build 3.1, both host-tests and ios-probe succeeded, including execution of 18 Rust tests, offline validation self-tests, ARM64 compilation/linking, package/signature verification and artifact upload.
- IPA artifact 16109962158 (Platinum-Probe-Stage1.1-3-1); archive digest sha256:be86e28d94ee1b21d9c6efadb2a708820801ec5ed35d7e67711bd1a2c36fec9d; expiry 2027-03-07T22:11:59Z. This is the archive digest, not IPA checksum. Permanent local IPA retention is not independently verified. Save the downloaded archive and its included IPA checksum outside Actions storage.
- User-provided physical device log below matches tested SHA and build: 34 records across 134 seconds, 9 activations, 7 background entries, 6 completed background-to-active cycles, zero negative codes or reported failures. Last background entry is unpaired because collection ends there. 61 and 39 seconds from background to foreground entry in two longer intervals. Events support interruption/recovery behavior, not attribution to a specific physical action such as locking. No disconnect/stop callback recorded; OS termination is not guaranteed.
- Source re-audit: checked legal phase transitions, idempotent duplicates, boot readiness, terminal stop, overflow, world admission/rollback, distinct sessions and stale ticket rejection, main-thread ABI and reentry protection, scene callback mapping, bounded diagnostic history. No steady-state locks, heap allocation or unsafe operations in core lifecycle/work-admission methods identified. One checked atomic update per runtime creation; actual costs not measured on hardware. UIKit diagnostic formatting and atomic disk writes allocate and run on callback thread; acceptable only in standalone diagnostic probe, never on per-frame production path. Log overwrites on new connection; original session retained here. No proof of force-termination recovery beyond normal startup, no device measurement of CPU budget, no game integration, and no GPU performance claim.
- Mandatory integration: consume timing reset on every real lifecycle change; also invalidate timing on world-gate begin/finish and gameplay pause policy, even when foreground phase unchanged. Do not use FFI phase return alone as timing-reset evidence. Keep authoritative Runtime ownership narrow (do not bypass adapter readiness via direct core transitions). Work tickets are generation checks, not unique job IDs; enforce deduplication/ordered application in Stage 1.3. Specialized loading/preparation permission cannot bypass the general gate. Caller must prove world commit/rollback ready; no actual transaction integration yet. Production teardown/save persistence must not rely on termination callback. Stage 1.6 must establish deterministic replay and ordered gameplay/physics/pause/save parity, CPU critical path and overhead, native device integration and real world transitions before Stage 2.
- No source or game runtime modification in this audit. Stage 1.2 design may now proceed; no full game compilation. Keep earlier roadmap stages and final system audit intact.

### Archived user-provided lifecycle evidence (Platinum-Lifecycle(1).txt)
```text
Platinum Stage 1.1 build=3.1 commit=152ab8f6841683e35a85c01d4ca1bc930b22e10b
2026-12-07 22:18:23 +0000 connect phase=0 failed=0
2026-12-07 22:18:23 +0000 ready phase=1 failed=0
2026-12-07 22:18:23 +0000 foreground phase=1 failed=0
2026-12-07 22:18:23 +0000 active phase=2 failed=0
2026-12-07 22:18:27 +0000 inactive phase=1 failed=0
2026-12-07 22:18:29 +0000 background phase=3 failed=0
2026-12-07 22:19:30 +0000 foreground phase=1 failed=0
2026-12-07 22:19:31 +0000 active phase=2 failed=0
2026-12-07 22:19:32 +0000 inactive phase=1 failed=0
2026-12-07 22:19:33 +0000 background phase=3 failed=0
2026-12-07 22:19:34 +0000 foreground phase=1 failed=0
2026-12-07 22:19:34 +0000 active phase=2 failed=0
2026-12-07 22:19:35 +0000 inactive phase=1 failed=0
2026-12-07 22:19:36 +0000 background phase=3 failed=0
2026-12-07 22:19:37 +0000 foreground phase=1 failed=0
2026-12-07 22:19:37 +0000 active phase=2 failed=0
2026-12-07 22:19:38 +0000 inactive phase=1 failed=0
2026-12-07 22:19:39 +0000 background phase=3 failed=0
2026-12-07 22:19:40 +0000 foreground phase=1 failed=0
2026-12-07 22:19:40 +0000 active phase=2 failed=0
2026-12-07 22:19:41 +0000 inactive phase=1 failed=0
2026-12-07 22:19:41 +0000 background phase=3 failed=0
2026-12-07 22:19:42 +0000 foreground phase=1 failed=0
2026-12-07 22:19:42 +0000 active phase=2 failed=0
2026-12-07 22:19:45 +0000 inactive phase=1 failed=0
2026-12-07 22:19:45 +0000 active phase=2 failed=0
2026-12-07 22:19:45 +0000 inactive phase=1 failed=0
2026-12-07 22:19:45 +0000 background phase=3 failed=0
2026-12-07 22:20:24 +0000 foreground phase=1 failed=0
2026-12-07 22:20:25 +0000 active phase=2 failed=0
2026-12-07 22:20:27 +0000 inactive phase=1 failed=0
2026-12-07 22:20:30 +0000 active phase=2 failed=0
2026-12-07 22:20:30 +0000 inactive phase=1 failed=0
2026-12-07 22:20:37 +0000 background phase=3 failed=0
```
