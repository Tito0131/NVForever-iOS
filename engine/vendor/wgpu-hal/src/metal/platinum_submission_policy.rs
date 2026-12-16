//! Keep optimization opt-in by renderer scope. Pending writes, untagged users
//! and readbacks must never acquire an implicit exception to queue ordering.
pub(super) fn transition_scope(kind: u8, enabled: bool) -> bool {
    enabled && matches!(kind, 1 | 2)
}

pub(super) fn defer_transitions(retained: bool, relay: bool, waits: bool, signals: bool) -> bool {
    retained && !(relay || waits || signals)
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
}
