//! Keep optimization opt-in by renderer scope. Pending writes, untagged users
//! and readbacks must never acquire an implicit exception to queue ordering.
pub(super) fn transition_scope(kind: u8, enabled: bool) -> bool {
    enabled && matches!(kind, 1 | 2)
}

pub(super) fn defer_transitions(retained: bool, relay: bool, waits: bool, signals: bool) -> bool {
    retained && !(relay || waits || signals)
}

/// Private renderer requests are one-shot and thread-local. The scope is
/// deliberately separate from the broad GPU profiling tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    None,
    IdleFinalization,
    LatePresent,
}

std::thread_local! {
    // Outside a scope is distinct from an active, consumed/disabled scope.
    static REQUEST: core::cell::Cell<Option<Request>> = const { core::cell::Cell::new(None) };
}

pub(super) fn with_request<T>(request: Request, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Request>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REQUEST.with(|slot| slot.set(self.0));
        }
    }
    // An accidentally nested request must not consume its parent's token.
    let previous = REQUEST.with(|slot| {
        let previous = slot.get();
        slot.set(Some(if previous.is_none() { request } else { Request::None }));
        previous
    });
    let _restore = Restore(previous);
    f()
}

pub(super) fn take_request(expected: Request) -> bool {
    REQUEST.with(|slot| {
        if expected != Request::None && slot.get() == Some(expected) {
            slot.set(Some(Request::None));
            true
        } else {
            false
        }
    })
}

pub(super) fn idle_finalization_admitted(
    previous_submission: u64,
    staged_work: bool,
    retained_ordered_queue: bool,
) -> bool {
    previous_submission != 0 && !staged_work && retained_ordered_queue
}

pub(super) fn late_present_admitted(
    surface_count: usize,
    native_work: bool,
    transaction: bool,
    already_scheduled: bool,
    retained_ordered_queue: bool,
) -> bool {
    surface_count == 1 && native_work && !transaction
        && !already_scheduled && retained_ordered_queue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_graph_and_late_output_are_eligible() {
        for kind in 0..=u8::MAX {
            assert!(!transition_scope(kind, false));
            assert_eq!(transition_scope(kind, true), kind == 1 || kind == 2);
        }
    }

    #[test]
    fn every_external_sync_or_imported_queue_retains_eager_transitions() {
        for mask in 0..16 {
            assert_eq!(defer_transitions(mask & 1 != 0, mask & 2 != 0,
                mask & 4 != 0, mask & 8 != 0), mask == 1);
        }
    }
    #[test]
    fn scoped_request_is_one_shot_and_restores_on_exit() {
        assert!(!take_request(Request::IdleFinalization));
        with_request(Request::IdleFinalization, || {
            assert!(!take_request(Request::LatePresent));
            assert!(take_request(Request::IdleFinalization));
            assert!(!take_request(Request::IdleFinalization));
            with_request(Request::IdleFinalization, || {
                assert!(!take_request(Request::IdleFinalization));
            });
        });
        assert!(!take_request(Request::IdleFinalization));
        with_request(Request::LatePresent, || {
            with_request(Request::IdleFinalization, || {
                assert!(!take_request(Request::IdleFinalization));
                assert!(!take_request(Request::LatePresent));
                with_request(Request::LatePresent, || {
                    assert!(!take_request(Request::LatePresent));
                });
            });
            assert!(take_request(Request::LatePresent));
        });
    }

    #[test]
    fn request_is_thread_local_and_unwind_safe() {
        let _ = std::panic::catch_unwind(|| with_request(Request::LatePresent, || {
            assert!(!std::thread::spawn(|| take_request(Request::LatePresent)).join().unwrap());
            panic!("scope rollback");
        }));
        assert!(!take_request(Request::LatePresent));
    }

    #[test]
    fn idle_finalization_requires_real_predecessor_and_no_staged_work() {
        for previous in [0, 1, u64::MAX] {
            for staged in [false, true] {
                for ordered in [false, true] {
                    assert_eq!(idle_finalization_admitted(previous, staged, ordered),
                        previous > 0 && !staged && ordered);
                }
            }
        }
    }

    #[test]
    fn late_present_requires_exactly_one_retained_ordered_nontransactional_drawable() {
        for count in 0..=3 {
            for mask in 0..16 {
                let native = mask & 1 != 0;
                let transaction = mask & 2 != 0;
                let scheduled = mask & 4 != 0;
                let ordered = mask & 8 != 0;
                assert_eq!(late_present_admitted(count, native, transaction, scheduled, ordered),
                    count == 1 && mask == 9);
            }
        }
    }
}
