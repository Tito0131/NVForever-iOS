# Platinum Engine 0.0.33: native Metal diagnostics

Baseline: 0.0.32 build 45 (255fece19620cbb1ab5d6a448038cf8d9004bdc0).

## Changes
- Sample existing Metal command buffers after completion, using GPUStartTime/GPUEndTime (public Metal API).
- Tag the Bevy FlushCommands submission and the late drawable copy submission separately. Other submissions (including internal presentation and readbacks) are not tagged.
- Sample first and every 60th tagged nonempty HAL submission per category; at most 16 buffers per sampled submit and 64 outstanding globally. Unsampled submits do not lock the statistics mutex. No additional GPU commands, polling, or GPU waits for this probe.
- Retire the timestamp-only compute bracket that produced zero on the tested iPhone. Keep the existing queue-notification delay and CPU spans; the legacy histogram slot remains reserved for schema compatibility.
- Count the logical one-direction byte payload of submitted surface copies using the actual format footprint. Double that figure for logical read plus write bytes. This is not a hardware bandwidth counter.
- Leave the tested late presentation path and conventional fallback, save files, thermal policy, settings and physics unchanged.

## Report interpretation
native_metal_gpu kind=render_graph|late_copy reports cumulative counters: tagged_submits, sampled_submits, valid_cb, invalid_cb, sum_us, max_us, skipped_cb, pending_cb, mean_us. Mean is per sampled command buffer, not a frame, GPU utilization, or sum of non-overlapping work. Compare consecutive counter deltas for session intervals. Zero or invalid samples do not establish GPU execution time. A graph flush can contain multiple buffers, and other GPU work is not included. Completion may lag collection.

late_copy_payload bytes_total and unknown_format_copies_total describe the successful submitted copy path, not physical DRAM traffic.

## Acceptance gates
1. Compile and package on the existing iOS workflow. Confirm 0.0.33 binary version and app identity.
2. At native resolution, using the existing Mojave-Benchmark.json with late_drawable=true, confirm positive tagged and valid counts for graph and copy, bounded pending/skipped counts, and no new validation errors.
3. Repeat with late_drawable=false (same save, route, device thermal state); graph timing should remain available and copy count should remain zero.
4. Compare matched settled gameplay windows, frame pacing, CPU spans, thermal residency and logical copy bytes per second. Run a separate 15–30 minute endurance session.
5. Do not claim actual GPU utilization, frame-wide GPU time, power savings, or copy elimination based solely on these samples.

## Deferred
A copy-free late-acquire path needs careful handling of final output attachment lifetime, render graph ordering, UI and screenshot paths. Do not change swapchain scheduling until native timing data establishes the cost. No native display-link integration or broader shader/culling changes in this stage. Device testing and compilation are required.
