//! Pure deadline policy for iOS render-world admission. Repay only bounded
//! timer oversleep, never missed workload deadlines.
use std::time::{Duration, Instant};

pub(crate) fn remaining(last: Option<Instant>, cap: u32, now: Instant) -> Duration {
    if cap == 0 { return Duration::ZERO; }
    last.map_or(Duration::ZERO, |last| {
        let period=Duration::from_secs_f64(1.0 / f64::from(cap));
        (last+period).saturating_duration_since(now)
    })
}

/// A bounded correction for a previous actual sleep overrun. Do not repay
/// rendering, extraction, suspension or thermal-cap transition delays.
pub(crate) fn corrected_remaining(last: Option<Instant>, cap: u32, now: Instant,
                                  credit: Duration) -> Duration {
    if cap == 0 { return Duration::ZERO; }
    let period = Duration::from_secs_f64(1.0 / f64::from(cap));
    let credit = credit.min(period.mul_f64(0.03)).min(Duration::from_micros(500));
    last.map_or(Duration::ZERO, |last| {
        (last + period - credit).saturating_duration_since(now)
    })
}

pub(crate) fn timer_credit(cap: u32, requested: Duration, elapsed: Duration) -> Duration {
    if cap == 0 || requested.is_zero() { return Duration::ZERO; }
    let period = Duration::from_secs_f64(1.0 / f64::from(cap));
    let overrun = elapsed.saturating_sub(requested);
    // A large delay is a missed deadline, not ordinary timer jitter.
    if overrun > Duration::from_millis(2) { return Duration::ZERO; }
    overrun.min(period.mul_f64(0.03)).min(Duration::from_micros(500))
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
    fn small_timer_overruns_are_repaid_without_catch_up_bursts() {
        let t=Instant::now();
        let credit=timer_credit(60,Duration::from_millis(4),Duration::from_micros(4350));
        assert_eq!(credit,Duration::from_micros(350));
        assert_eq!(corrected_remaining(Some(t),60,t,credit),
            Duration::from_secs_f64(1.0/60.0)-credit);
        assert_eq!(timer_credit(60,Duration::ZERO,Duration::from_millis(30)),Duration::ZERO);
        assert_eq!(timer_credit(60,Duration::from_millis(4),Duration::from_millis(20)),Duration::ZERO);
    }
    #[test]
    fn correction_is_bounded_at_high_caps_and_missed_work_never_waits() {
        let t=Instant::now();
        let period=Duration::from_secs_f64(1.0/120.0);
        assert_eq!(corrected_remaining(Some(t),120,t,Duration::from_secs(2)),period-period.mul_f64(0.03));
        assert_eq!(corrected_remaining(Some(t),60,t+Duration::from_millis(35),Duration::from_micros(500)),Duration::ZERO);
        assert_eq!(corrected_remaining(Some(t),0,t,Duration::from_secs(1)),Duration::ZERO);
    }
    #[test]
    fn thermal_cap_changes_apply_to_previous_actual_send() {
        let t=Instant::now();
        assert_eq!(remaining(Some(t),20,t+Duration::from_millis(10)),Duration::from_millis(40));
    }
}
