//! Stage 1.2 independent clock primitives. No gameplay policy or renderer ownership.
use super::{Runtime, WorkTicket};
use std::{marker::PhantomData, rc::Rc};
pub const NS_PER_SECOND: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode { World, Menu }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleKind { First, Rebase, Blocked, World, Menu }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sample {
    /// Host monotonic timestamp; not a GPU presentation timestamp.
    pub timestamp_ns: u64,
    /// Raw interval, including excluded time. First sample is zero.
    pub wall_ns: u64,
    pub kind: SampleKind,
}
impl Sample {
    pub fn active_ns(self) -> u64 {
        if matches!(self.kind, SampleKind::World | SampleKind::Menu) { self.wall_ns } else { 0 }
    }
    /// Candidate interval only: legacy virtual speed/clamp and calendar rules remain authoritative.
    pub fn world_candidate_ns(self) -> u64 {
        if self.kind == SampleKind::World { self.wall_ns } else { 0 }
    }
    pub fn excluded_ns(self) -> u64 { self.wall_ns - self.active_ns() }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockError { Regressed, InvalidCadence, Overflow }

/// The owner samples one shared monotonic source. No allocation, lock or OS read
/// inside this core. Runtime ticket detects lifecycle AND world discontinuities
/// even when no sample happened between suspension and resumption.
pub struct Clock {
    last_ns: Option<u64>,
    gate: Option<(WorkTicket, Mode)>,
    _owner: PhantomData<Rc<()>>,
}
impl Default for Clock { fn default() -> Self { Self::new() } }
impl Clock {
    pub const fn new() -> Self {
        Self { last_ns: None, gate: None, _owner: PhantomData }
    }
    /// Explicit same-generation discontinuity (save restore, pause policy change).
    /// The next interval is reported as excluded, never silently caught up.
    /// Do not call for a duplicate notification.
    pub fn invalidate(&mut self) { self.gate = None; }
    /// A regressed sample fails without changing the clock; caller must resolve
    /// the bad source or stop. Equal timestamps are legal zero-length intervals.
    pub fn sample(&mut self, timestamp_ns: u64, runtime: &Runtime, mode: Mode) -> Result<Sample, ClockError> {
        let gate = runtime.admit_work().map(|ticket| (ticket, mode));
        let (wall_ns, kind) = match self.last_ns {
            None => (0, SampleKind::First),
            Some(last) => {
                let elapsed = timestamp_ns.checked_sub(last).ok_or(ClockError::Regressed)?;
                let kind = if gate.is_none() { SampleKind::Blocked }
                    else if gate != self.gate { SampleKind::Rebase }
                    else if mode == Mode::World { SampleKind::World }
                    else { SampleKind::Menu };
                (elapsed, kind)
            }
        };
        self.last_ns = Some(timestamp_ns);
        self.gate = gate;
        Ok(Sample { timestamp_ns, wall_ns, kind })
    }
}

/// Optional integer rational-cadence accounting, NOT the legacy physics stepper.
/// Intended for independently budgeted work and synthetic timing fixtures. Each
/// elapsed nanosecond adds hz credit units; one grant consumes 1e9 units.
/// Grants are permission, not proof of execution. Authoritative callers must
/// account for execution separately and never feed this into scripts/physics
/// before replay parity. Backlog is retained, not silently dropped.
#[derive(Debug)]
pub struct Cadence {
    hz: u32,
    credit: u64,
    _owner: PhantomData<Rc<()>>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Grants {
    pub granted: u32,
    pub debt_steps: u64,
    pub fractional_credit: u64,
}
impl Cadence {
    pub fn new(hz: u32) -> Result<Self, ClockError> {
        if !(1..=240).contains(&hz) { return Err(ClockError::InvalidCadence); }
        Ok(Self { hz, credit: 0, _owner: PhantomData })
    }
    pub fn pending_credit(&self) -> u64 { self.credit }
    /// Explicit reset returns all outstanding credit for accounting.
    /// Caller decides disposition; never discard authoritative game events here.
    pub fn take_pending_credit(&mut self) -> u64 { std::mem::take(&mut self.credit) }
    /// Bounded O(1) grant calculation. On overflow, state is unchanged.
    /// Zero budget is legal (observe/accumulate without granting).
    pub fn offer(&mut self, elapsed_ns: u64, budget: u32) -> Result<Grants, ClockError> {
        let added = elapsed_ns.checked_mul(u64::from(self.hz)).ok_or(ClockError::Overflow)?;
        let total = self.credit.checked_add(added).ok_or(ClockError::Overflow)?;
        let granted = (total / NS_PER_SECOND).min(u64::from(budget)) as u32;
        self.credit = total - u64::from(granted) * NS_PER_SECOND;
        Ok(Grants { granted, debt_steps: self.credit / NS_PER_SECOND, fractional_credit: self.credit % NS_PER_SECOND })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Event, AppState, LifecycleAdapter};
    fn active() -> Runtime {
        let mut r = Runtime::new().unwrap();
        r.transition(Event::Ready).unwrap();
        r.transition(Event::BecomeActive).unwrap();
        r
    }
    #[test] fn initial_equal_and_regressed() {
        let r = active(); let mut c = Clock::new();
        assert_eq!(c.sample(100, &r, Mode::World).unwrap().kind, SampleKind::First);
        assert_eq!(c.sample(100, &r, Mode::World).unwrap().active_ns(), 0);
        assert_eq!(c.sample(99, &r, Mode::World), Err(ClockError::Regressed));
        assert_eq!(c.sample(150, &r, Mode::World).unwrap().world_candidate_ns(), 50);
    }
    #[test] fn suspend_resume_without_intermediate_sample() {
        let mut r = active(); let mut c = Clock::new();
        c.sample(1, &r, Mode::World).unwrap();
        r.transition(Event::EnterBackground).unwrap();
        r.transition(Event::EnterForeground).unwrap();
        r.transition(Event::BecomeActive).unwrap();
        let s = c.sample(61 * NS_PER_SECOND, &r, Mode::World).unwrap();
        assert_eq!(s.kind, SampleKind::Rebase);
        assert_eq!(s.excluded_ns(), 61 * NS_PER_SECOND - 1);
        assert_eq!(c.sample(61 * NS_PER_SECOND + 10, &r, Mode::World).unwrap().active_ns(), 10);
    }
    #[test] fn blocked_intervals_and_ready() {
        let mut a = LifecycleAdapter::new(AppState::Background).unwrap();
        let mut c = Clock::new();
        c.sample(0, a.runtime(), Mode::World).unwrap();
        a.ready().unwrap();
        assert_eq!(c.sample(10, a.runtime(), Mode::World).unwrap().kind, SampleKind::Blocked);
        a.observe(AppState::Active).unwrap();
        assert_eq!(c.sample(20, a.runtime(), Mode::World).unwrap().excluded_ns(), 10);
        a.observe(AppState::Active).unwrap();
        assert_eq!(c.sample(30, a.runtime(), Mode::World).unwrap().active_ns(), 10);
    }
    #[test] fn world_gate_even_without_intermediate_sample() {
        let mut r = active(); let mut c = Clock::new();
        c.sample(0, &r, Mode::World).unwrap();
        let t = r.begin_world_transition().unwrap();
        r.finish_world_transition(&t).unwrap();
        assert_eq!(c.sample(100, &r, Mode::World).unwrap().kind, SampleKind::Rebase);
        let t = r.begin_world_transition().unwrap();
        assert_eq!(c.sample(200, &r, Mode::World).unwrap().kind, SampleKind::Blocked);
        r.finish_world_transition(&t).unwrap();
        assert_eq!(c.sample(300, &r, Mode::World).unwrap().kind, SampleKind::Rebase);
    }
    #[test] fn menu_clock_and_explicit_discontinuity() {
        let r = active(); let mut c = Clock::new();
        c.sample(0, &r, Mode::World).unwrap();
        assert_eq!(c.sample(10, &r, Mode::Menu).unwrap().kind, SampleKind::Rebase);
        let s = c.sample(30, &r, Mode::Menu).unwrap();
        assert_eq!((s.active_ns(), s.world_candidate_ns()), (20,0));
        assert_eq!(c.sample(40, &r, Mode::World).unwrap().excluded_ns(),10);
        c.invalidate();
        assert_eq!(c.sample(80, &r, Mode::World).unwrap().excluded_ns(),40);
        assert_eq!(c.sample(90, &r, Mode::World).unwrap().world_candidate_ns(),10);
    }
    #[test] fn new_session_and_stop() {
        let mut r = active(); let mut c = Clock::new();
        c.sample(0, &r, Mode::World).unwrap();
        r.transition(Event::Stop).unwrap();
        assert_eq!(c.sample(10, &r, Mode::World).unwrap().kind, SampleKind::Blocked);
        let other = active();
        assert_eq!(c.sample(20, &other, Mode::World).unwrap().kind, SampleKind::Rebase);
    }
    #[test] fn all_elapsed_accounted_at_large_timestamp() {
        let r = active(); let mut c = Clock::new();
        c.sample(0, &r, Mode::World).unwrap();
        let s = c.sample(u64::MAX, &r, Mode::World).unwrap();
        assert_eq!(s.active_ns() + s.excluded_ns(), u64::MAX);
    }
    #[test] fn cadence_no_drift_at_different_callback_rates() {
        for fps in [30_u64, 60, 90, 120] {
            let mut c = Cadence::new(60).unwrap();
            let mut granted = 0_u64; let mut last = 0;
            for i in 1..=fps*600 {
                let now = i * NS_PER_SECOND / fps;
                granted += u64::from(c.offer(now-last, 8).unwrap().granted);
                last = now;
            }
            assert_eq!(granted, 36_000);
            assert_eq!(c.pending_credit(), 0);
        }
    }
    #[test] fn cadence_keeps_overload_and_fraction() {
        let mut c = Cadence::new(60).unwrap();
        let g = c.offer(NS_PER_SECOND + 1, 4).unwrap();
        assert_eq!(g, Grants { granted:4, debt_steps:56, fractional_credit:60 });
        let g = c.offer(0, 56).unwrap();
        assert_eq!(g.debt_steps, 0); assert_eq!(g.granted, 56);
        assert_eq!(c.take_pending_credit(), 60); assert_eq!(c.pending_credit(), 0);
    }
    #[test] fn cadence_invalid_and_overflow_atomic() {
        assert!(matches!(Cadence::new(0), Err(ClockError::InvalidCadence)));
        assert!(matches!(Cadence::new(241), Err(ClockError::InvalidCadence)));
        let mut c = Cadence::new(240).unwrap();
        c.offer(7, 0).unwrap();
        assert_eq!(c.offer(u64::MAX, 1), Err(ClockError::Overflow));
        assert_eq!(c.pending_credit(),1680);
        let mut c = Cadence::new(1).unwrap();
        c.offer(u64::MAX,0).unwrap();
        assert_eq!(c.offer(1,1),Err(ClockError::Overflow));
        assert_eq!(c.pending_credit(),u64::MAX);
    }
    #[test] fn deterministic_irregular_replay() {
        fn replay() -> (Vec<Sample>, Vec<Grants>) {
            let r = active(); let mut c = Clock::new(); let mut k = Cadence::new(60).unwrap();
            let mut samples = Vec::new(); let mut grants = Vec::new();
            for (t,mode) in [(0,Mode::World),(17_000_000,Mode::World),(34_000_000,Mode::World),(500_000_000,Mode::Menu),(600_000_000,Mode::Menu),(900_000_000,Mode::World),(1_000_000_000,Mode::World)] {
                let s=c.sample(t,&r,mode).unwrap();
                grants.push(k.offer(s.world_candidate_ns(),3).unwrap()); samples.push(s);
            }
            (samples,grants)
        }
        assert_eq!(replay(),replay());
    }
}
