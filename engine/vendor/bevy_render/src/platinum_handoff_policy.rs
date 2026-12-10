//! Pure deadline policy for iOS render-world admission. No accumulated debt.
use std::time::{Duration, Instant};

pub(crate) fn remaining(last: Option<Instant>, cap: u32, now: Instant) -> Duration {
    if cap == 0 { return Duration::ZERO; }
    last.map_or(Duration::ZERO, |last| {
        let period=Duration::from_secs_f64(1.0 / f64::from(cap));
        (last+period).saturating_duration_since(now)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_and_first_send_never_wait() {
        let t=Instant::now();
        assert_eq!(remaining(None,60,t),Duration::ZERO);
        assert_eq!(remaining(Some(t),0,t),Duration::ZERO);
    }
    #[test]
    fn elapsed_render_and_extract_work_counts_toward_budget() {
        let t=Instant::now();
        assert_eq!(remaining(Some(t),50,t+Duration::from_millis(8)),Duration::from_millis(12));
        assert_eq!(remaining(Some(t),50,t+Duration::from_millis(20)),Duration::ZERO);
    }
    #[test]
    fn a_late_send_does_not_create_catch_up_debt() {
        let t=Instant::now();
        let late=t+Duration::from_millis(70);
        assert_eq!(remaining(Some(t),50,late),Duration::ZERO);
        assert_eq!(remaining(Some(late),50,late+Duration::from_millis(2)),Duration::from_millis(18));
    }
    #[test]
    fn thermal_cap_changes_apply_to_previous_actual_send() {
        let t=Instant::now();
        assert_eq!(remaining(Some(t),20,t+Duration::from_millis(10)),Duration::from_millis(40));
    }
}
