# Platinum development build gates

## Why
The full iOS IPA is the device-validation gate, not a routine type-check gate. Build 53.1 compiled for 30m16s before failing on one API error; its successful dependency cache was retained. Build 54.2 proved that the full optimized build can be recovered without changing app identity. C2a Build 55 was already running when this policy was introduced; it is not cancelled or replaced.

## Routine development (platinum-native-reconstruction)
- On engine, runtime, dependency, schema, build-input or check-workflow changes, run **Platinum Engine - Fast iOS Integration Check**. It uses the exact ARM64 iOS target, pinned Rust 1.100.1, Xcode 26.3, Apple A11 minimum CPU/NEON, iOS 16 deployment target, ios-performance profile, existing nvforever/mojave-ios binary and sysinfo/unknown-ci feature set, with the locked dependency graph. The same library is type-checked through the real binary, not a fake shim. Build scripts and proc macros still compile; no final game machine-code generation/link/sign/package. Do not interpret a check as a native build or executable test.
- Keep the independent foundation host tests and cumulative UIKit probe workflow. A physical probe is appropriate for isolated platform-independent CPU systems. No extra app identity or signing certificate is requested.
- Separate check target/cache namespace and byte-verified source timestamps. Never write the optimized IPA cache from a check job. Both caches share GitHub's repository cache quota; retention and cache hits are not guaranteed. First check may be cold. Measure actual first/warm times and cache hit logs before claiming improvement.
- Require the applicable automated tests, type check, review and source audit to pass for each subphase before advancing. Group related validated subphases for physical game validation, but do not move past a stage gate with unverified device behavior. Earlier device measurements are not evidence for new code.

## Explicit device build
The established **Platinum Engine - Native iOS IPA** workflow now skips its expensive job for ordinary reconstruction pushes. Other development branches retain their existing triggers. Full-build requests:
- Manually dispatch the existing workflow for the reconstruction branch in Actions, using the existing cache/default Intel runner.
- Or push an explicit head commit containing the literal marker [platinum-ipa] in its commit message, with a change matching the workflow's path filters. For a docs-only milestone, edit docs/platinum-ipa-milestone.txt with the intended checked source commit and purpose. This is a deliberate trigger, not a separate build of unrelated source. The full workflow checks out the pushed milestone commit; the actual build identity includes that commit. A skipped workflow can consume a run number without building an IPA.
- Keep the full profile/cache keys, package ID, executable, minimum iOS, signing workflow, diagnostics and output format unchanged. Full build must complete executable verification and packaging, then perform required physical-device tests. The same cache restore/save and source fingerprint validation apply.
- Both iOS game workflows retry the pinned Rust toolchain installation up to three times to mitigate transient DNS/download failures. No compiler version fallback or security weakening.

## Gate limitations
Cargo check can catch type/API/feature/borrow errors and build-script failures, not all codegen/LLVM/linker errors, native ABI issues, runtime behavior, signing/packaging defects, timing, thermals or parity. Check-only output is not an IPA. Do not use it to claim physical validation. C2a full Build 55 and its live device audit remain required before accepting C2a.
