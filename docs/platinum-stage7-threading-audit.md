# Stage 7: synchronization audit

Apple references:
- https://developer.apple.com/videos/play/tech-talks/110147/
- https://developer.apple.com/documentation/apple-silicon/tuning-your-code-s-performance-for-apple-silicon/
- https://developer.apple.com/documentation/xcode/scheduling-cpu-work-efficiently

The iOS parked transform traversal path used an MPSC channel inside a receiver
mutex. Replace that combination with a persistent deque and a busy-batch
counter under one mutex. Publication, claim and termination use the same
predicate. Notifications occur after releasing the mutex; waiters recheck
the predicate after every wake. Root seeding uses exclusive access without
locking. Existing batch sizes, worker limits, hierarchy traversal and legacy
rollback path remain unchanged.

Keep the main-thread render handoff executor pump: the render world can need
main-thread services before returning. Only the dedicated render thread parks
when it has already relinquished ownership. The shared-camera encoder remains
opt-in; no additional CPU/GPU completion wait is introduced.

Added queue accounting regression test source; the existing cross-thread
publication/completion test now exercises the deque. No native build or
thread sanitizer run was performed. Actual contention and power impact
remain to be measured with System Trace and sustained gameplay.
