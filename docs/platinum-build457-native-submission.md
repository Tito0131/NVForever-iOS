# Build 457 follow-up: eliminate redundant native submission work

## Evidence and platform guidance

The prior 457 capture identified about 8.29 native commits per presented frame (the original window counters use standalone present commits as denominator, not displayed frames). Apple recommends submitting as few command buffers as possible without starving the GPU. Metal's command buffer presentation API lets a final rendering command buffer schedule the drawable when that command buffer is scheduled for execution.

The code audit found two distinct paths. A19 defaults to the direct drawable path and ordinarily runs an explicit empty, no-readback frame-finalization submit; even if wgpu has nothing to upload, the Metal HAL creates an extra native signal command buffer. The late acquisition path already merges this flush with the late copy/draw on eligible frames, but even that path still commits a standalone Metal presentation command buffer afterwards. Do not disable direct output or force late acquisition to gain a presentation-fusion counter.

## Candidate A: poll instead of an empty finalization submit

Only the renderer's explicit empty frame finalization (which discards the returned submission index) can request this path. A thread-local, one-shot token cannot survive into callbacks or ordinary queue submissions. Core holds the existing command-index and pending-write locks for admission. Require a real previous successful submission, valid device, no active trace capture, a retained-reference Metal queue without staged external events or a strict relay, and no recording or pending buffer, texture, BLAS or temporary-resource work. If admitted, drop both locks, perform the existing nonblocking device maintenance and fire the same callbacks. Return the existing real submission index; do not allocate a new index, fabricate a fence signal, add a phantom lifetime entry or change normal Queue::submit([]). If admission fails, the original submit path handles all work. Frame finalizations with screenshot or GPU readback use their original path.

## Candidate B: present on the final late-output buffer

The late-output call site owns a freshly acquired drawable under the shared surface guard. Only a scoped submit followed immediately by the ordinary present can opt in. HAL verifies exactly one acquired surface in the submission, a final native-work buffer, retained ordered queue, no external waits/signals or strict relay, no transaction-mediated presentation, no previous presentation receipt and existing transition authority. External waits or signals discovered while draining also cancel admission. Attach presentDrawable to the last real native command buffer after all encoding and fence setup but before commit. A per-acquisition receipt on the HAL SurfaceTexture prevents the ordinary core-present call from issuing a second native commit; core still validates the device, initializes/transitions if needed, consumes the acquired texture and runs its normal lifetime path. Sample actual presentation once, before scheduling. The normal transaction, imported queue, multiple surface, invalid/missed drawable and unsupported paths remain unchanged. No normal graph submission is eligible.

Both candidates are enabled on the isolated development branch and independently reversible using Mojave-Benchmark.json: `"idle_finalization": false` and `"fused_present": false`. The already-enabled late-flush merging and direct/late drawable policy are untouched.

## Measurement contract

- A successful idle finalization removes precisely one dummy native signal command buffer; a successful late presentation removes precisely one standalone native present command buffer. These counters do not imply GPU timing, FPS, CPU time or power savings.
- `native_frame_submission` exposes cumulative logical presentation requests, fused presents and finalizations serviced by poll, alongside the existing empty/full finalization request totals so the poll admission fraction is measurable. `native_submission_window` counts all actual native commit categories and divides by logical presentation requests (not standalone present commits). The old standalone-present ratio remains available for historical comparisons but is not a valid denominator for fused frames. Neither requests nor commits are proof of displayed frames; retain the native drawable timing counters and process CPU per present.
- At sustained 60 FPS, one eligible omitted commit/frame is at most 60 fewer native commits/second on that path. Actual admissions depend on staged work and the selected drawable strategy. No promise of a specific power or temperature reduction.
- Compare all toggle combinations with the same save, path, resolution, frame cap and starting thermal state. Check direct and late acquisition, menu and scene changes, screenshots, save shots, GPU readbacks, drawable misses, background/resume and resize, ordering, completion callbacks and error handling. Preserve graph/occlusion and motion dependencies.

## Technical references

- https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html
- https://developer.apple.com/documentation/metal/mtlcommandbuffer/present(_:)
- https://developer.apple.com/documentation/metal/synchronizing-cpu-and-gpu-work
- https://developer.apple.com/documentation/metal/resource-synchronization

## Validation results

- 61 standalone production-policy tests pass, including four new tests for one-shot/nested/thread-local/unwind behavior and exhaustive admission combinations. The iOS source preflight and Git diff checks pass.
- ARM64 iOS-target Rust checks for vendored wgpu-hal and wgpu-core with the Metal feature pass. The broader Bevy render integration check stops in the existing blake3 build script because this Linux environment has neither clang nor Apple's xcrun/iphoneos SDK. This is not an iOS app or IPA compilation result.
- No release branch change, IPA build or device performance claim. Promote only after the real Apple build and matched device validation above.
