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
#endif
