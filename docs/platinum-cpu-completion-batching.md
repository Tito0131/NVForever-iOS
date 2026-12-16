# Stage 1: CPU scheduling — completion-wake consolidation

Baseline: iPhone18,2, Platinum 0.0.38, build 451 attempt 1, source
`bf0876b031a8b9569a95a66329c1d3ae9bd75b43`. The 26m31s engine
session recorded 92,118 update frames, 276,307 native cleanup wake requests
and 170,149 completion-driven worker polls. Decoded Apple Power Profiler
intervals averaged CPU impact 18.48 vs GPU impact 4.79; these are Apple impact
units, not watts. This does not attribute a specific wattage to cleanup work.

## Source finding

The native Metal queue already publishes a per-submission fence and wgpu
performs maintenance during Queue::submit. The dedicated completion worker
was additionally unparked for each native fence callback, about three wake
requests per engine update in this trace. The existing unpark token can
coalesce simultaneous calls but not ones separated by a worker poll; every
callback also takes the registration lock. The existing iOS 16/32 ms
busy/idle watchdog covers mapping, delayed registration, and shutdown.

## Architecture

On a registered completion-driven iOS poller, scope a cleanup notification
batch to one pipelined render-world update. An initial atomic slot keeps
registration open; each admitted submission reserves one slot before its
existing native callback is installed. Each callback signals its own fence
and graph admission immediately, then retires its slot. The render scope's
RAII guard seals the batch and retires the initial slot. Exactly one last
retirement may notify the worker, even if every GPU callback precedes the
seal. Empty batches do not notify. Explicit finalization/readback,
out-of-scope and other-thread submissions remain immediate. The watchdog
and normal queue maintenance are unchanged, so a failed or stalled frame
cannot suppress progress indefinitely. No command buffer or GPU wait added.
Non-iOS behavior is unchanged. No simulation cadence, resolution, pooling
size, thermal threshold or QoS priority changed.

The benchmark key `completion_batching: false` restores the previous
per-submission wake notifications without disabling the existing
completion-driven worker. New diagnostic `native_gpu_cleanup_batching`
reports opened scopes, registered submits, completed callbacks and batch
notification requests. Compare these with the existing cumulative wake
and poll counts per frame and measured CPU impact. These counters are not
measurements of kernel wakeups or power saved.

## Validation and acceptance

- Host policy suite imports the exact production atomic counter module.
  Test empty scopes, callbacks before seal, seal before callbacks, and
  concurrent callback/seal races.
- Compare A/B at identical resolution, scene, brightness and starting
  thermal state; run at least 30 min, capture engine diagnostics and
  Power Profiler. Keep the original watchdog and immediate readback path.
- Verify no lost/duplicate fence progress, screenshot/readback or mapping
  regression, loading hangs or elevated pending GPU work. Compare
  frame intervals, CPU time/instructions, peak memory and CPU power impact.
- The theoretical best case for fully admitted three-submit scopes is one
  wake request instead of three. The true runtime count includes immediate
  submissions, watchdogs and completion ordering; no fixed energy saving
  is claimed.

References: Apple Developer, Scheduling CPU work efficiently
(https://developer.apple.com/documentation/xcode/scheduling-cpu-work-efficiently);
Tune CPU job scheduling for Apple silicon games
(https://developer.apple.com/videos/play/tech-talks/110147/).

This isolated change deliberately does not adjust compute/Rayon worker budgets
or the frame-rate governor based on unverified assumptions. Broader pool and
core occupancy changes require the next on-device measurements; the independent
Metal submit consolidation is Stage 2.
