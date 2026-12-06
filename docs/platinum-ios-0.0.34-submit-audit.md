# Platinum Engine 0.0.34: submission profiling and CPU overhead

Baseline: 0.0.33 build 46, fbbbe4c883473c76488b65af6224258caa8770b0.

## Root cause and changes
The 0.0.33 FlushCommands hook was not used by the default CorePipeline submission. The actual submit_pending_command_buffers function is in bevy_core_pipeline/src/schedule.rs. Tag that submission explicitly; retain optional flush tagging, add a synchronous graph scope and sample untagged nonempty HAL submissions independently. Thread-local scopes alone do not propagate to worker threads.

Identify iOS RenderContext user encoders with a fixed graph label. Read original labels in the HAL before it overwrites the last command buffer label with its fence signal label. Keep timing rows by submission scope and encoder role, including unknown/auxiliary buffers. Label attribution remains conditional on wgpu forwarding labels. A label identifies the original encoder, not exclusive GPU operations; fence commands can share that buffer. Native timing schema 2 is distinct from CPU diagnostic schema 3.

Sample first and every 60th nonempty submission per scope, at most 16 buffers per sample, 64 pending globally. Spread selection across large submissions. No extra GPU commands or waits; zero/invalid samples are not treated as durations. Ordinary submissions use relaxed counter increments, not the statistics mutex.

Avoid the temporary per-system collected pending-command vector on iOS by draining directly into the shared ordered vector. Preserve early-finish tasks, order and retained source capacity. When no screenshot or GPU readback is requested, skip the dummy finalization encoder but retain an empty queue submit to preserve pending upload flushes, callbacks and fences. Actual readbacks/screenshots keep their full path. This does not remove the finalization submission or guarantee removal of all HAL signal buffers. Counters track both paths.

## Drawable audit
Metal surface acquire calls CAMetalLayer.nextDrawable under the layer lock. The backend ignores the requested timeout and configures allowsNextDrawableTimeout=false; it maps maximum_frame_latency to maximumDrawableCount = latency + 1. No nonblocking acquire API is established by this source. Do not enable latency 1 (previously regressed), add unbounded queues, move surface ownership across threads, or alter texture-copy ordering in this stage. Leave the tested late drawable/fallback and thermal policy unchanged.

## Acceptance gates
- Compile and package 0.0.34. Verify unchanged bundle ID, save paths, icon and defaults.
- Test at fixed native resolution with benchmark enabled, verify positive graph scope submission counts and valid graph encoder timings; inspect unknown roles if labels not forwarded. Compare late copy role versus auxiliary roles; do not equate the mean with whole-frame time.
- Check dummy_encoders_avoided_total increases during ordinary play; test screenshots/readbacks, save/reload, menus, world travel and suspend/resume. Confirm no Metal validation errors or increasing pending count.
- Compare matched native-resolution A/B routes, CPU frame timing, drawable stalls, thermal state and frame budget misses. Measure at least 15 minutes separately for endurance. No FPS gain asserted before measurement.
- Native Metal GPU utilization, individual pass timings, nonblocking acquisition, physical memory bandwidth, and copy-free presentation remain unresolved.
