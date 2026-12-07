#ifndef PLATINUM_RUNTIME_H
#define PLATINUM_RUNTIME_H
#include <stdint.h>
// Calls must be on the UIKit main thread. Negative result = error.
// Observed state: 0 active, 1 inactive, 2 background.
// Returned phase: 0 booting, 1 inactive, 2 active, 3 background, 4 stopped.
int32_t platinum_runtime_init(int32_t observed);
int32_t platinum_runtime_observe(int32_t observed);
int32_t platinum_runtime_ready(void);
int32_t platinum_runtime_stop(void);
int32_t platinum_runtime_release(void);
// All fields are value types; timing sample uses a monotonic ns timestamp.
// kind: 0 first, 1 rebase, 2 blocked, 3 world, 4 menu.
// Synthetic cadence: 60 grants/s, max 4 per world sample; 1e9 credits/grant.
typedef struct {
    int32_t status;
    uint32_t kind, granted, reserved;
    uint64_t wall_ns, active_ns, world_ns, pending_credit;
} PlatinumTimingReading;
PlatinumTimingReading platinum_timing_sample(uint64_t now_ns, uint32_t mode);
#endif
