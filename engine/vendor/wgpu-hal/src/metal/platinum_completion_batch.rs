//! A render update can submit several independent native command buffers.
//! Each fence still completes immediately. This counter only combines the
//! cleanup worker's notification, and does not change GPU execution order.
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(super) struct CompletionBatch {
    // The initial slot is owned by the CPU render scope. It prevents a GPU
    // completion racing a later submit from notifying before the scope seals.
    pending: AtomicUsize,
    has_submission: AtomicBool,
}

impl CompletionBatch {
    pub(super) fn new() -> Self {
        Self {
            pending: AtomicUsize::new(1),
            has_submission: AtomicBool::new(false),
        }
    }

    /// Only the owning, still-open render scope may register a submission.
    pub(super) fn register(&self) {
        self.has_submission.store(true, Ordering::Relaxed);
        self.pending.fetch_add(1, Ordering::Relaxed);
    }

    /// Consume either a callback's slot or the render scope's initial slot.
    /// Exactly one caller can observe the last slot; empty scopes never wake.
    pub(super) fn release(&self) -> bool {
        let previous = self.pending.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "completion batch released twice");
        previous == 1 && self.has_submission.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::CompletionBatch;
    use std::sync::{atomic::{AtomicUsize, Ordering}, Arc, Barrier};

    #[test]
    fn no_submission_does_not_wake() {
        assert!(!CompletionBatch::new().release());
    }

    #[test]
    fn callbacks_before_scope_seal_cannot_wake_early() {
        let batch = CompletionBatch::new();
        batch.register();
        assert!(!batch.release()); // first completion while recording
        batch.register();
        assert!(!batch.release()); // second completion while recording
        assert!(batch.release()); // scope seal
    }

    #[test]
    fn sealed_batch_waits_for_every_callback() {
        let batch = CompletionBatch::new();
        for _ in 0..3 { batch.register(); }
        assert!(!batch.release()); // scope seal
        assert!(!batch.release());
        assert!(!batch.release());
        assert!(batch.release());
    }

    #[test]
    fn seal_and_out_of_order_callbacks_race_to_one_notification() {
        for _ in 0..64 {
            let batch = Arc::new(CompletionBatch::new());
            let start = Arc::new(Barrier::new(4));
            let wakes = Arc::new(AtomicUsize::new(0));
            for _ in 0..3 { batch.register(); }
            std::thread::scope(|scope| {
                for _ in 0..3 {
                    let (batch, start, wakes) = (batch.clone(), start.clone(), wakes.clone());
                    scope.spawn(move || {
                        start.wait();
                        if batch.release() { wakes.fetch_add(1, Ordering::Relaxed); }
                    });
                }
                start.wait();
                if batch.release() { wakes.fetch_add(1, Ordering::Relaxed); }
            });
            assert_eq!(wakes.load(Ordering::Relaxed), 1);
        }
    }
}
