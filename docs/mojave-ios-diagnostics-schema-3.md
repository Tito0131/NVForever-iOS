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

## 0.0.30 — controlled rendering investigation

- Retain build 41 as the successful runtime baseline. 0.0.30 packages a run/attempt-specific IPA and verifies the compiled source identity before packaging.
- The main CPU sample runs on the main thread, uses named Darwin clocks, and rejects impossible deltas. Report the actual wall-clock window. Add 8.33 and 11.11 ms frame-budget thresholds.
- Separate render-world return (including executor work), ECS extraction, and channel send; do not treat the first as pure idle CPU time.
- A sampled GPU bracket uses timestamp-only compute pass descriptors around the graph's submissions, only with device-enabled TIMESTAMP_QUERY. One asynchronous readback slot, no forced GPU polling. The measured GPU timeline span includes gaps, is not GPU busy utilization, and may be unavailable. Pass-level timing is not promised.
- The normal game still uses the previously validated rendering and thermal policy; no unconditional swapchain latency change.

### Benchmark procedure
Optionally place Mojave-Benchmark.json in the app's Documents directory (beside Mojave-Engine-Diagnostics.txt). Restart the app to apply or remove it. Example:
```json
{"drawable_latency":2,"fixed_resolution":true,"frame_cap":60}
```
Select native rendering in the existing graphics settings before a run. This file does not persistently change graphics or cap settings; fixed_resolution keeps the selected rendering mode rather than forcing native. Thermal cap protection remains active when the normal thermal option is enabled. Only latency 1 or 2 and requested cap 30, 60, 90 or 120 are accepted. Compare 2 versus 1 at the same save, camera direction, temperature and settings; change only one variable. Do not screen-record the benchmark; repeat the test after cooling to nominal thermal state. A 120 Hz display mode is not proof of 120 presented FPS. Report measured frame intervals, drawable waits, main schedule, render schedule, GPU bracket availability and latency; compare p50/p95/p99 and worst-frame evidence.

Source integration is not native compilation or on-device validation. No claim of FPS improvement is made. More aggressive presentation changes must be justified by controlled results.


## 0.0.31: late drawable experiment and safe overhead reductions

Test A (requested latency 2) had 30.68 outdoor FPS; Test B (requested latency 1) 14.45 outdoor FPS. Test B started warm (effective cap 45), so this is directional evidence, not a controlled estimate of buffering's isolated impact. Retain latency 2.

The default presentation path remains unchanged. For an opt-in late-acquisition test, use:
```json
{"drawable_latency":2,"fixed_resolution":true,"frame_cap":60,"late_drawable":true}
```
Restart and select native resolution. The surface must support COPY_DST. When supported, render the normal graph at native size into one reusable texture with the surface's exact format and sRGB view; after screenshot/readback commands, acquire a drawable, submit a full-size texture copy on the same queue, then present. No frame generation, rescaling, or CPU GPU-completion wait is added. A stale/lost surface is marked for the normal reconfiguration path; a mismatched size or format is never copied. No extra asynchronous presentation queue is introduced. Unsupported COPY_DST retains direct rendering. The experiment moves the blocking call; it does not necessarily reduce its cost or unblock the game thread. One additional native-sized surface-format texture and GPU copy can increase bandwidth, memory and heat. Check screenshots, saves, resume and orientation/lifecycle behavior on device before enabling by default.

Compare with the same config minus late_drawable (or false), identical save/camera, nominal thermal state, same scene, thermal protection enabled, no recording. The report's late_present copied_total confirms actual use; acquire_or_size_misses_total reports failed acquisitions and mismatches. Zero copies may mean unsupported surface capability or no successful presentation. The existing render_submit_present span includes the late acquisition/copy in this mode, so compare total schedule and frame time, not just the earlier render_views span. Retry acquisition after a surface reconfiguration now contributes to the drawable counters.

The GPU timestamp bracket logs raw sample values and stops after three invalid results with no successful measurement (or a map failure), rather than repeatedly submitting known-unproductive probe work. This is a safety/overhead fix, not successful native Metal GPU timing. The map_buffers drain now moves directly into the existing mapped vector without collecting a temporary vector, retaining requested capacity. Pipeline disk saves were already performed on a dedicated worker; do not duplicate that subsystem.

Native GPU pass measurements, asynchronous presentation, ProMotion pacing changes and larger world-streaming changes remain pending. Source-only inspection is not native compilation or device validation. No FPS gain has been established.

Build #43 stopped at E0716 in the late target view format descriptor. The retry uses core::slice::from_ref(&view_format), matching the existing stand-in path. Version remains 0.0.31; native compilation and device validation remain pending.
