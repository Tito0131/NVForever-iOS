//! Platinum's framework-independent runtime ownership boundary.
//! Stage 1.1: lifecycle and stale-work rejection only. No gameplay or render
//! scheduling is performed here. Platform callbacks must be serialized on
//! the owner thread; background workers receive value-only tickets.
#![forbid(unsafe_code)]

use std::{marker::PhantomData, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase { Booting, Inactive, Active, Background, Stopped }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event { Ready, BecomeActive, ResignActive, EnterBackground, EnterForeground, Stop }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeError { InvalidTransition { phase: Phase, event: Event }, NotForeground, GenerationExhausted }

/// Identifies an admitted unit of work, not a job ID or permission to mutate gameplay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkTicket { lifecycle: u64, world: u64 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Transition { pub previous: Phase, pub current: Phase, pub invalidate_work: bool, pub reset_timing: bool }

/// Single owner, deliberately !Send and !Sync. No global state or shared locks.
/// Workers may carry tickets, never a mutable reference to this owner.
pub struct Runtime {
    phase: Phase,
    lifecycle: u64,
    world: u64,
    _owner_thread: PhantomData<Rc<()>>,
}

impl Default for Runtime {
    fn default() -> Self { Self::new() }
}

impl Runtime {
    pub fn new() -> Self {
        Self { phase: Phase::Booting, lifecycle: 1, world: 1, _owner_thread: PhantomData }
    }
    pub fn phase(&self) -> Phase { self.phase }
    pub fn world_generation(&self) -> u64 { self.world }

    /// Normalize platform notifications into an explicit state machine.
    /// Same-state duplicates are no-ops. Illegal out-of-order events are
    /// refused, rather than accidentally resuming work. A platform adapter
    /// must perform required startup/resume readiness checks before activation.
    pub fn transition(&mut self, event: Event) -> Result<Transition, RuntimeError> {
        use Event::*;
        use Phase::*;
        let previous = self.phase;
        let next = match (previous, event) {
            (Booting, Ready) => Inactive,
            (Inactive, Ready) => Inactive,
            (Inactive | Active, BecomeActive) => Active,
            (Active | Inactive, ResignActive) => Inactive,
            (Active | Inactive | Background, EnterBackground) => Background,
            (Background | Inactive, EnterForeground) => Inactive,
            (_, Stop) => Stopped,
            _ => return Err(RuntimeError::InvalidTransition { phase: previous, event }),
        };
        let changed = previous != next;
        // All changes revoke work, including resume. A previously admitted
        // ticket cannot become valid again when an app returns to Active.
        if changed {
            let epoch = self.lifecycle.checked_add(1).ok_or(RuntimeError::GenerationExhausted)?;
            self.lifecycle = epoch;
            self.phase = next;
        }
        Ok(Transition { previous, current: next, invalidate_work: changed, reset_timing: changed })
    }

    /// Travel/load/save restoration changes the authoritative world generation.
    /// Call at the transaction boundary, before admitting any new-world work.
    /// This is not itself a save/load implementation or readiness gate.
    pub fn replace_world(&mut self) -> Result<u64, RuntimeError> {
        if !matches!(self.phase, Phase::Active | Phase::Inactive) { return Err(RuntimeError::NotForeground); }
        let next = self.world.checked_add(1).ok_or(RuntimeError::GenerationExhausted)?;
        self.world = next;
        Ok(next)
    }

    /// Admission is active-only. Lifecycle control and asset cleanup remain
    /// owner responsibilities even when new gameplay/render work is suspended.
    pub fn admit_work(&self) -> Option<WorkTicket> {
        (self.phase == Phase::Active).then_some(WorkTicket { lifecycle: self.lifecycle, world: self.world })
    }

    /// Check on the owner thread immediately before applying a result.
    /// A ticket is local to this Runtime instance; it is not persisted or
    /// accepted from any other runtime. Later queue integration owns that boundary.
    pub fn accepts(&self, ticket: WorkTicket) -> bool {
        self.admit_work() == Some(ticket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn active() -> Runtime {
        let mut r = Runtime::new();
        r.transition(Event::Ready).unwrap();
        r.transition(Event::BecomeActive).unwrap();
        r
    }
    #[test] fn initial_state_rejects_jobs() {
        let r = Runtime::new();
        assert_eq!(r.phase(), Phase::Booting);
        assert_eq!(r.admit_work(), None);
    }
    #[test] fn activation_requires_readiness() {
        let mut r = Runtime::new();
        assert!(r.transition(Event::BecomeActive).is_err());
        assert_eq!(r.phase(), Phase::Booting);
        assert_eq!(r.transition(Event::Ready).unwrap().current, Phase::Inactive);
        assert_eq!(r.admit_work(), None);
        assert!(r.transition(Event::BecomeActive).unwrap().reset_timing);
        assert!(r.admit_work().is_some());
    }
    #[test] fn duplicate_activation_does_not_revoke_work() {
        let mut r = active();
        let t = r.admit_work().unwrap();
        let change = r.transition(Event::BecomeActive).unwrap();
        assert!(!change.invalidate_work && !change.reset_timing);
        assert!(r.accepts(t));
    }
    #[test] fn interruption_revokes_old_ticket_after_resume() {
        let mut r = active();
        let old = r.admit_work().unwrap();
        assert!(r.transition(Event::ResignActive).unwrap().invalidate_work);
        assert!(!r.accepts(old));
        r.transition(Event::BecomeActive).unwrap();
        assert!(!r.accepts(old));
        assert!(r.accepts(r.admit_work().unwrap()));
    }
    #[test] fn background_requires_foreground_before_activation() {
        let mut r = active();
        let old = r.admit_work().unwrap();
        r.transition(Event::EnterBackground).unwrap();
        assert!(r.transition(Event::BecomeActive).is_err());
        assert_eq!(r.phase(), Phase::Background);
        assert_eq!(r.admit_work(), None);
        r.transition(Event::EnterForeground).unwrap();
        assert_eq!(r.admit_work(), None);
        r.transition(Event::BecomeActive).unwrap();
        assert!(!r.accepts(old));
    }
    #[test] fn world_replacement_revokes_prior_world_only() {
        let mut r = active();
        let old = r.admit_work().unwrap();
        let epoch = r.lifecycle;
        assert_eq!(r.replace_world(), Ok(2));
        assert_eq!(r.lifecycle, epoch);
        assert!(!r.accepts(old));
        assert!(r.accepts(r.admit_work().unwrap()));
    }
    #[test] fn world_replacement_refused_outside_foreground() {
        let mut r = Runtime::new();
        assert_eq!(r.replace_world(), Err(RuntimeError::NotForeground));
        r.transition(Event::Ready).unwrap();
        r.transition(Event::EnterBackground).unwrap();
        assert_eq!(r.replace_world(), Err(RuntimeError::NotForeground));
        assert_eq!(r.world_generation(), 1);
    }
    #[test] fn stop_is_terminal_and_idempotent() {
        let mut r = active();
        let old = r.admit_work().unwrap();
        r.transition(Event::Stop).unwrap();
        assert!(!r.accepts(old));
        assert!(!r.transition(Event::Stop).unwrap().invalidate_work);
        for e in [Event::Ready, Event::BecomeActive, Event::ResignActive, Event::EnterBackground, Event::EnterForeground] {
            assert!(r.transition(e).is_err());
        }
        assert_eq!(r.phase(), Phase::Stopped);
    }
    #[test] fn overflow_fails_without_partial_change() {
        let mut r = active();
        r.lifecycle = u64::MAX;
        r.world = u64::MAX;
        let old = r.admit_work().unwrap();
        assert_eq!(r.transition(Event::ResignActive), Err(RuntimeError::GenerationExhausted));
        assert_eq!(r.replace_world(), Err(RuntimeError::GenerationExhausted));
        assert_eq!(r.phase(), Phase::Active);
        assert!(r.accepts(old));
    }
    #[test] fn tickets_are_worker_safe_values() {
        fn send_sync_copy<T: Send + Sync + Copy>() {}
        send_sync_copy::<WorkTicket>();
    }
}
