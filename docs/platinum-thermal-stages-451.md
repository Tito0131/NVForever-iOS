# Build 451 sustained performance follow-up

The 26-minute capture reached Serious after around 24m46s. CPU power impact averaged 18.48 and GPU impact 4.79 in the decoded Apple relative-unit trace. These are instrument readings, not watts. Frame rate stayed near 60 until thermal protection reduced it. The goal is lower actual work at the existing selected world resolution and simulation cadence.

## Changes

- Review Stage 1 completion notification batching. Every native fence still completes independently. The CPU scope owns an initial pending slot and the last callback or scope release wakes the poller; the watchdog and immediate readback notification remain.
- Stage 2 -- late presentation averaged three user Metal buffers per presented frame in the baseline. Extend proven-empty elision to late output. Avoid allocating the submit-time Transit buffer on retained renderer queues unless a real initialization clear is required. Consume both trackers and surface Present transitions; keep all resource ownership, initialization and discard bookkeeping. Untagged, readback and external-sync queues remain eager. New `native_metal_transitions_avoided` counts allocations avoided.
- Stage 3 -- the baseline recorded zero main ICB executes and 180,836 depth executes. Direct textured opaque and mask ICB pipeline probes rejected support; both argument-buffer probes passed. On known A19 devices choose the argument-table ABI only when the device, tier, MSL, reference-retention and both opaque/mask probes qualify. The choice is stable for the adapter even when ICB admission later suspends. Per-production-pipeline support, job size, receipts, fallback and residency checks remain. `native_icb_fragment_tables` reports path and real tables created. Most main candidates were below the existing break-even size; hardware results must justify changing that threshold.
- Stage 4 -- retain NPC broad-phase and scratch storage, defer death/physics ownership/presence lookups until a geometric overlap can matter, and never cache live mobility across frames. Preserve the pair order, exact distances, navmesh checks, process rates and live follower promotion. Avoid publishing unchanged buffered-cell snapshots, including refreshing on a new world epoch. A joystick-offset-only update moves the retained knob without repainting the other controls. Diagnostics distinguish full, unchanged and knob-only paints and actor checks.
- Stage 5 -- allow native 30 and 60 Hz admission and require matching ownership after cap changes. Keep timer pacing for other caps and the bounded fallback while a link is not delivering valid ticks. Serious/Critical protection also enables the existing bounded outstanding-graph wait when two submissions are still pending. Preserve the selected resolution, 60 FPS in Nominal/Fair, immediate release on confirmed recovery, manual lower caps and Critical protection.

## Validation and field acceptance

Use the same route, resolution, initial device temperature, display brightness and capture configuration as build 451. Review CPU power impact, 60 FPS duration and OS thermal residency, native buffer counts per presentation, actual main/depth execution and errors, separation checks, UI knob-only counts and native pacing at 30/60. Exercise loading, save/reload, following, combat, touch gestures, screenshots and pause/resume. No measured energy or frame-time gain is claimed for the new code until device testing.

Local Rust 1.100.1 validation includes the iOS ARM64 type-check of wgpu-core/wgpu-hal and winit, production policy tests, extracted CPU/pacing/geometry/cell kernels and source preflight. The full game requires Apple's iPhoneOS SDK, unavailable on the Linux host. The isolated macOS thermal audit is the appropriate full Rust integration check. Native Metal shader execution and energy/visual validation require a real device.

Rollback comparisons use the existing benchmark fields `empty_graph_elision:false`, `fragment_argument_buffers:false`, and `native_display_pacing:false` individually. Keep thermal safeguards active.

## References

- [Apple Metal command buffer best practices](https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html)
- [Apple argument buffers and CPU performance](https://developer.apple.com/documentation/metal/improving-cpu-performance-by-using-argument-buffers)
- [Apple argument buffer resource residency](https://developer.apple.com/documentation/metal/tracking-the-resource-residency-of-argument-buffers)
- [Apple rendering efficiency](https://developer.apple.com/documentation/xcode/improving-your-app-s-rendering-efficiency)
- [Apple CADisplayLink cadence](https://developer.apple.com/documentation/quartzcore/cadisplaylink/preferredframeraterange)
