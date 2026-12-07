# Stage 0 — approved validation scope revision
2026-12-07. User agreed to recommendation to close Stage 0 after preserving recovery IPA, then begin Stage 1; reassignment of validation requirements approved. This is approval of scope, not evidence of actual local backup or completed native tests.
- Stage 0 reference: accept existing Build 52 cool-start and serious-state benchmarks as descriptive baseline. No further extended legacy stress tests required.
- Stage 1: canonical deterministic gameplay replay, ordered event and physics/pause/save state parity, CPU critical-path/overhead measurements before changing runtime ownership. Substages 1.1 runtime foundation, 1.2 timing, 1.3 bounded task scheduling, 1.4 memory/data ownership, 1.5 scene snapshot bridge, 1.6 integration and audit. Each independently audited; native build and device validation before Stage 2. Provisional comparable-workload targets: main CPU consumption <=4 ms/frame, aggregate CPU <=15 ms/frame, extraction <=0.30 ms wall/frame; separate measured critical path and scheduling waits. These are hypotheses, not guarantees or interchangeable wall/CPU metrics.
- Stage 2: native GPU/present timing, resource/submission/draw counters and full instrumentation cost characterization, nonblocking evidence.
- Stage 7: matched fire/smoke/transparency tests, exact scene notes.
- Stage 9: matched sustained thermal/power tests with OS safety active.
- Stage 11: complete integrated gameplay parity including installed DLC, save/restore, travel, interactions.
- Stage 12: final sustained representative performance, visual and reliability validation.
- Cache inventory unavailable through connector; exact live cache identity/retention remains unknown. Preserve source, lockfiles and build recipe; record resolved keys and cache hits in subsequent builds. No claim that a future clean rebuild is bit-identical.
- Recovery condition remains open: verified GitHub Actions Build 52 success and artifacts 16093643940 (IPA archive), 16095585821 (diagnostics), unexpired until 2027-03-07T17:55:26Z. User must save permanent copy outside expiring Actions storage, preferably iPhone Files/iCloud Drive. Source recovery SHA 2d3232436b301037a9dc022124746f54c568ca86. Connector cannot download binary archives. Do not claim local backup from user's agreement.
- Stage 0 technical audit approved under revised measurement scope; formal exit and Stage 1 implementation conditional on backup confirmation. Stage 1 design may be prepared, not promoted. No runtime edits or new compile.

## Recovery confirmation
User stated possession of a fallback IPA. Accepted as user-attested fallback for development; specific Build 52 identity, archive checksum, and local diagnostic archive are not independently confirmed. Stage 0 closed under revised scope. Stage 1.1 may begin; no later validation gate waived.
