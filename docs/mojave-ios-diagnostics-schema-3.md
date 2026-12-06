# Project Mojave — iOS diagnostics schema 3
Development follow-up to build 40 (0.0.29). No simulation, rendering quality, timing policy, or save format changes in this checkpoint.

## Reading a report
- Five-second windows retain FPS, p50/p95/p99, frame budget misses, thermal state, CPU consumption, memory headroom, allocation samples, stream counters, settings and raw events.
- `profile_span` reports named wall-time measurements in microseconds. Counts, means, maxima and bounded histogram percentile estimates are independent of the old frame-duration histogram. System spans can overlap on workers; do not sum them as CPU time.
- `main_stall` retains the eight worst main frame intervals over 25 ms, with menu/page context, main schedule work, hand-off including wait, actual limiter sleep, unattributed residual, six Update segments and eighteen named engine/gameplay workloads.
- `render_stall` retains the eight worst render schedules over 20 ms, using the extracted main-frame ID. Seven render stages and drawable acquisition/present-call measurements are recorded; adjacent windows may hold corresponding frames. Render wall time includes overlapping work and waiting.
- `drawable_calls` is the delta of existing swapchain cumulative measurements. Present calls are not hardware presentation timestamps; drawable acquisition may wait for either GPU backpressure or display synchronization.
- `gpu_timestamp_features` reports device-enabled capabilities. `render_pass` reports fresh imported CPU or GPU samples separately, never inventing GPU values when the backend lacks timestamp support.
- `gpu_queue_probe` samples completion notification delay for already submitted work, with one outstanding sample at a time, no forced device poll, blocking, or synchronization. This is not GPU execution duration.
- `pipeline_cache` is sampled every 30 render frames, not a per-frame count.
- Diagnostics IO is asynchronous via a bounded four-report queue; missed timing records, dropped reports, and write errors are explicit. The final queued report may be lost on abrupt termination. Collection itself is timed.
- Percentile bounds, missing samples, asynchronous GPU readback and overlapping system times must be accounted for. Do not claim measured GPU hardware utilization or exact Metal pass time where no timestamps exist.

## On-device validation
1. Confirm schema 3 header and named profile spans after loading a save.
2. Match the previous graphics settings, frame cap, location and camera; record idle outdoor play, continuous traversal, interior travel, combat, Pip-Boy scrolling, container/barter and terminal operation.
3. Repeat for 10–15 minutes to observe sustained frame pacing and thermal behavior; note whether auto-resolution changes.
4. Compare frame-budget misses, main stalls and their matching render IDs; check sample availability, dropped report counts and collection overhead.
5. If GPU timing is unavailable, use drawable waits, render wall timing, queue notification delay and controlled rendering-quality comparisons to narrow the bottleneck; native Metal command-buffer instrumentation would require additional backend work and validation.

Source integration and histogram/peak unit-test definitions are not native compilation or device validation. Preserve prior build artifacts and save compatibility.
