# Native Metal indexed indirect command bridge

Experimental iOS opt-in: set `"native_icb": true` in Documents/Mojave-Benchmark.json (maps to NVF_PLATINUM_NATIVE_ICB=1 at startup). The standard wgpu draw path remains the default. Preserve any other benchmark fields; set false or remove the key to roll back.

Apple WWDC23 "Bring your game to Mac, Part 3: Render with Metal" recommends translating GPU-generated indirect draw arguments into ICBs with a small compute kernel between the argument producer and rendering consumer. The bridge follows that architecture, not CPU readback or a render-pass split.

Scope: opaque and alpha-mask triangle-list indexed fixed-count multidraw groups, 32–2048 commands, Apple7 or newer, single-view pipeline, same retained-reference Metal queue. Existing render pipeline/vertex/material state is inherited. Both 16- and 32-bit index slabs are supported. The kernel resets empty/cull-rejected draws and preserves first index, base vertex, instance count and base instance. Argument buffer and ICB slots are persistent and bounded to 64 slots/16384 allocated command capacity; no per-frame CPU rewrite of existing slots. Receipts match exact argument buffer, byte offset, count, index slab and index stride, consumed once in the main opaque encoder. Every mismatch, unavailable pipeline, allocation failure, unsupported type, or changed validated argument buffer uses the original indirect loop.

Native producer is a separate raw-only WGPU encoder; RenderContext.add_command_buffer seals the existing main indirect argument producer and orders conversion before the main pass. Metal tracks resource hazards and native references; no extra framebuffer load/store or mid-render compute encoder. A frame-begin reset drops stale CPU receipts without waiting for GPU; same-queue order serializes ICB writes and reads.

Diagnostics: native_metal_icb counters report prepared batches/arguments, actual execute encoding calls, native draw API calls avoided, pool allocations and unused receipts. Native draw census counts ICB execution as one encoded API call (not one executed GPU draw).

Not yet validated on iOS. Enable only for an instrumented device build, compare image parity and frame timings with the rollback path. Other passes, nonindexed commands, counted indirect drawing, broad cross-pipeline ICB batching and GPU ICB compaction remain outside this initial bridge.
