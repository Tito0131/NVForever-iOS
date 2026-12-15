# Stage 5 — CPU-side Metal binding and fence work

Build 446 CPU profile: 613 inclusive Metal-related samples out of 4330
application samples (overlap with render and ECS stacks). No exact energy or
per-function wall-time attribution. Keep renderer work and resolution unchanged.

Implemented:
- Native indirect resource declarations are precomputed at immutable bind-group
  construction, grouped by exact usage and render stage masks. Compute batches
  include only the original compute-visible resources. No cross-bind or cross-pass
  deduplication; resource hazards and lifetime requirements remain intact.
- Contiguous direct texture/sampler slot ranges use Metal array APIs on vertex,
  fragment and compute stages. Single entries and task/mesh stages keep the
  original path. Dynamic buffer offsets, shader layouts and buffer size tracking
  are unchanged. Verified API signatures against objc2-metal 0.3.2 documentation.
- Fence polling no longer asks Objective-C for status of pending records at or
  below the latest already established completion value. Outstanding records
  still use the original status query and completion handling.
- Binding candidate is opt-in via batch_metal_bindings in Mojave-Benchmark.json,
  false by default until Metal validation and matched power measurements.
  Baseline avoids batch allocations. Cumulative native_metal_binding_batches
  reports indirect declarations vs calls, and directly batched slots vs calls.
  Encoder-local counts are published once at successful end_encoding; discarded
  recordings are excluded. Counts are CPU work indicators, not GPU execution,
  commit counts or time saved.
- Did not remove Queue::submit maintenance, merge present/empty signal submits,
  or alter completion worker wake contract: those paths protect pending writes,
  callbacks, GPU resource lifetimes and presentation ordering.

Validation: compile with iOS target and run Metal API validation, compare direct
binding and indirect argument-buffer paths, dynamic bindings and screenshot/readback.
Matched batch_metal_bindings=false vs true runs should hold all other settings,
  including fragment_argument_buffers, compute_workers and vector_reverb, constant.
Compare native binding counts, CPU impact, frame intervals, GPU impact and image
correctness. No claim of measured performance improvements; no IPA launch.

Apple references:
https://developer.apple.com/documentation/metal/tracking-the-resource-residency-of-argument-buffers
https://developer.apple.com/documentation/metal/mtlrendercommandencoder/useresources:count:usage:stages:
https://developer.apple.com/documentation/metal/managing-groups-of-resources-with-argument-buffers
