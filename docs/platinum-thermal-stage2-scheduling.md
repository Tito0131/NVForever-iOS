# Stage 2 — scheduling isolation and bounded native pacing recovery

Baseline: build 446, Apple Power Profiler sample counts and QoS report in
platinum-build446-symbolicated-cpu-profile.md. Three common Bevy workers account
for 1,404/4,330 samples; 461 inclusive stacks include synchronization/parking.
A sampled waiting stack alone does not establish spin, waste or energy. The
main Update schedule is already single-threaded; its internal parallel jobs
remain intact. The render thread already blocks on its idle receive path; the
main render-world return must pump main-thread tasks to avoid deadlock.

## Changes
- Winit native display admission now permits at most four retries per
  eligible lifecycle epoch after failure, with cooldowns 5/15/30/60 seconds.
  While a retry is probing without an admitted valid target, timer admission
  continues. After exhaustion, timer admission remains until eligibility
  changes. Existing target validity, 60 Hz cadence and 45/30 thermal safety
  gates remain. This repairs a confirmed permanent-fallback path, not proven
  energy savings. Check actual present intervals during recovery on device.
- Benchmark compute_workers accepts 1, 2 or 3 for the existing A19 policy.
  Default remains 3; invalid counts fall back to 3. The I/O pool (1), async
  pool (2), Rayon budget (3), priority classes and OS core placement remain
  unchanged. Diagnostic startup reports the requested count. This control
  requires a new binary; it does not work in build 446.
- Source tests cover bounded cooldown and worker policy validation; not yet
  compiled or executed. No IPA workflow dispatch.

## Controlled verification
After integration, compare compute_workers=3 against 2; try 1 only if useful.
Keep all other settings and scene constant; preserve_output_resolution=true,
sustained_workload=true, thermal_speculation=true, and explicit identical
presentation/ICB settings on both sides. Use native_display_pacing=false
for the pool-only comparison; separately compare pacing enabled vs disabled.
Measure Apple CPU/GPU impact, app core-seconds, worker sample distribution,
FPS/p95/p99, native callbacks/admissions/fallbacks and present intervals.
Do not deliberately continue at Serious. Reject changes that degrade
frame stability or cause task starvation. No blanket QoS reduction, no core
pinning and no unsafe change to the executor-pumping handoff.
References: https://developer.apple.com/videos/play/tech-talks/110147/
and https://developer.apple.com/documentation/quartzcore/cadisplaylink .
