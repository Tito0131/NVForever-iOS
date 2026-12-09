//! Stage 1.1: dependency-free lifecycle, session and transaction ownership.
//! Independent timing primitives are in timing; no production gameplay/render scheduler.
#![forbid(unsafe_code)]
use std::{marker::PhantomData, rc::Rc, sync::atomic::{AtomicU64, Ordering}};

pub mod timing;
pub mod scheduler;
pub mod memory;
pub mod scene;
pub mod world_asset;
pub mod world_texture;
pub mod gpu_residency;
pub mod world_draw;
pub mod terrain_paint;
pub mod lifecycle_stamp;
pub mod streaming;
pub mod display_light_reference;
pub mod scene_lighting;
pub mod shadow_map_reference;
pub mod particle_instance_reference;
pub mod skinning_reference;
pub mod environment_reference;
pub mod graphics_frame_reference;
pub mod graphics_target_reference;
pub mod graphics_fixture;
pub mod particle_raster_reference;
pub mod skin_raster_reference;
pub mod rigid_raster_reference;
pub mod material_reference;
pub mod material_raster_reference;
pub mod lit_raster_reference;
pub mod surface_detail_reference;
pub mod detail_raster_reference;
pub mod light_raster_reference;
pub mod water_raster_reference;
pub mod post_raster_reference;
pub mod unified_frame_reference;

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase { Booting, Inactive, Active, Background, Stopped }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event { Ready, BecomeActive, ResignActive, EnterBackground, EnterForeground, Stop }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeError { InvalidTransition { phase: Phase, event: Event }, NotForeground, TransitionInProgress, InvalidTransaction, GenerationExhausted }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkTicket { session: u64, lifecycle: u64, world: u64 }
/// Non-Copy, owner-side token. Cannot be sent to a worker.
#[derive(Debug)]
pub struct WorldTransaction { session: u64, world: u64, _owner: PhantomData<Rc<()>> }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Transition { pub previous: Phase, pub current: Phase, pub invalidate_work: bool, pub reset_timing: bool }

/// Owner-thread confined by type, not inherently tied to the main thread.
/// The UIKit adapter enforces main-thread construction and use.
pub struct Runtime {
    phase: Phase, session: u64, lifecycle: u64, world: u64, world_pending: bool,
    _owner_thread: PhantomData<Rc<()>>,
}
impl Runtime {
    pub fn new() -> Result<Self, RuntimeError> {
        let session = NEXT_SESSION.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| RuntimeError::GenerationExhausted)?;
        Ok(Self { phase: Phase::Booting, session, lifecycle: 1, world: 1, world_pending: false, _owner_thread: PhantomData })
    }
    pub fn phase(&self) -> Phase { self.phase }
    pub fn world_generation(&self) -> u64 { self.world }
    pub fn world_pending(&self) -> bool { self.world_pending }
    pub fn transition(&mut self, event: Event) -> Result<Transition, RuntimeError> {
        use Event::*;
        use Phase::*;
        let previous = self.phase;
        let next = match (previous, event) {
            (Booting | Inactive, Ready) => Inactive,
            (Inactive | Active, BecomeActive) => Active,
            (Active | Inactive, ResignActive) => Inactive,
            (Active | Inactive | Background, EnterBackground) => Background,
            (Background | Inactive, EnterForeground) => Inactive,
            (_, Stop) => Stopped,
            _ => return Err(RuntimeError::InvalidTransition { phase: previous, event }),
        };
        let changed = previous != next;
        // On exhausted counters fail closed; stopping never requires another epoch.
        if changed {
            if next != Stopped {
                match self.lifecycle.checked_add(1) {
                    Some(n) => self.lifecycle = n,
                    None => { self.phase = Stopped; self.world_pending = false; return Err(RuntimeError::GenerationExhausted); }
                }
            } else { self.world_pending = false; }
            self.phase = next;
        }
        Ok(Transition { previous, current: next, invalidate_work: changed, reset_timing: changed })
    }
    /// Invalidate old work before the authoritative transaction starts.
    /// No general work admitted until the owner confirms commit/rollback readiness.
    pub fn begin_world_transition(&mut self) -> Result<WorldTransaction, RuntimeError> {
        if !matches!(self.phase, Phase::Active | Phase::Inactive) { return Err(RuntimeError::NotForeground); }
        if self.world_pending { return Err(RuntimeError::TransitionInProgress); }
        let Some(next) = self.world.checked_add(1) else {
            self.phase = Phase::Stopped; self.world_pending = false;
            return Err(RuntimeError::GenerationExhausted);
        };
        self.world = next;
        self.world_pending = true;
        Ok(WorldTransaction { session: self.session, world: next, _owner: PhantomData })
    }
    /// The caller must have finished the gameplay transaction or restored the
    /// previous state. Both outcomes keep the new generation. Dropping a token
    /// leaves the gate closed; the caller must stop on unrecoverable failure.
    /// Borrow token so a rejected finish does not destroy the recovery handle.
    pub fn finish_world_transition(&mut self, token: &WorldTransaction) -> Result<(), RuntimeError> {
        if !self.world_pending || token.session != self.session || token.world != self.world ||
            !matches!(self.phase, Phase::Active | Phase::Inactive) {
            return Err(RuntimeError::InvalidTransaction);
        }
        self.world_pending = false;
        Ok(())
    }
    pub fn admit_work(&self) -> Option<WorkTicket> {
        (self.phase == Phase::Active && !self.world_pending).then_some(WorkTicket {
            session: self.session, lifecycle: self.lifecycle, world: self.world
        })
    }
    /// Generation admission, not one-shot result consumption. Later scheduler
    /// must deduplicate per-job IDs and apply in gameplay-defined order.
    pub fn accepts(&self, ticket: WorkTicket) -> bool { self.admit_work() == Some(ticket) }
}

/// UIKit state snapshots are observations, not a queue of transition commands.
/// The platform translates ordered callbacks to their semantic state. Activation requires explicit readiness.
/// A background launch stays gated until readiness and foreground are observed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppState { Active, Inactive, Background }
pub struct LifecycleAdapter { runtime: Runtime, observed: AppState, ready: bool }
impl LifecycleAdapter {
    pub fn new(initial: AppState) -> Result<Self, RuntimeError> {
        Ok(Self { runtime: Runtime::new()?, observed: initial, ready: false })
    }
    pub fn runtime(&self) -> &Runtime { &self.runtime }
    pub fn begin_world_transition(&mut self) -> Result<WorldTransaction, RuntimeError> { self.runtime.begin_world_transition() }
    pub fn finish_world_transition(&mut self, token: &WorldTransaction) -> Result<(), RuntimeError> { self.runtime.finish_world_transition(token) }
    pub fn observe(&mut self, observed: AppState) -> Result<bool, RuntimeError> {
        self.observed = observed; self.reconcile()
    }
    pub fn ready(&mut self) -> Result<bool, RuntimeError> {
        if self.runtime.phase() == Phase::Stopped { return Ok(false); }
        self.ready = true;
        self.reconcile()
    }
    pub fn stop(&mut self) -> Result<bool, RuntimeError> {
        Ok(self.runtime.transition(Event::Stop)?.reset_timing)
    }
    fn reconcile(&mut self) -> Result<bool, RuntimeError> {
        use AppState as A;
        use Phase as P;
        if !self.ready || self.runtime.phase() == P::Stopped { return Ok(false); }
        let mut reset = false;
        if self.runtime.phase() == P::Booting { reset |= self.runtime.transition(Event::Ready)?.reset_timing; }
        match self.observed {
            A::Background => { reset |= self.runtime.transition(Event::EnterBackground)?.reset_timing; }
            A::Inactive | A::Active => {
                if self.runtime.phase() == P::Background {
                    reset |= self.runtime.transition(Event::EnterForeground)?.reset_timing;
                }
                let event = if self.observed == A::Active { Event::BecomeActive } else { Event::ResignActive };
                reset |= self.runtime.transition(event)?.reset_timing;
            }
        }
        Ok(reset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn active() -> Runtime {
        let mut r = Runtime::new().unwrap();
        r.transition(Event::Ready).unwrap(); r.transition(Event::BecomeActive).unwrap(); r
    }
    #[test] fn boot_requires_ready() {
        let mut r = Runtime::new().unwrap();
        assert_eq!(r.admit_work(), None);
        assert!(r.transition(Event::BecomeActive).is_err());
        r.transition(Event::Ready).unwrap();
        assert_eq!(r.admit_work(), None);
        assert!(r.transition(Event::BecomeActive).unwrap().reset_timing);
    }
    #[test] fn duplicate_activation_preserves_work() {
        let mut r = active(); let t = r.admit_work().unwrap();
        assert!(!r.transition(Event::BecomeActive).unwrap().reset_timing);
        assert!(r.accepts(t));
    }
    #[test] fn interruption_revokes_after_resume() {
        let mut r = active(); let t = r.admit_work().unwrap();
        r.transition(Event::ResignActive).unwrap(); assert!(!r.accepts(t));
        r.transition(Event::BecomeActive).unwrap(); assert!(!r.accepts(t));
    }
    #[test] fn background_requires_foreground() {
        let mut r = active(); r.transition(Event::EnterBackground).unwrap();
        assert!(r.transition(Event::BecomeActive).is_err());
        r.transition(Event::EnterForeground).unwrap(); assert_eq!(r.admit_work(), None);
    }
    #[test] fn distinct_sessions_reject_each_others_tickets() {
        let a = active(); let b = active(); assert!(!b.accepts(a.admit_work().unwrap()));
        assert!(!a.accepts(b.admit_work().unwrap()));
    }
    #[test] fn world_gate_invalidates_and_blocks_until_finish() {
        let mut r = active(); let old = r.admit_work().unwrap();
        let token = r.begin_world_transition().unwrap();
        assert!(r.world_pending()); assert_eq!(r.world_generation(), 2);
        assert!(!r.accepts(old)); assert_eq!(r.admit_work(), None);
        assert!(matches!(r.begin_world_transition(), Err(RuntimeError::TransitionInProgress)));
        r.finish_world_transition(&token).unwrap();
        assert!(!r.accepts(old)); assert!(r.admit_work().is_some());
        assert_eq!(r.finish_world_transition(&token), Err(RuntimeError::InvalidTransaction));
    }
    #[test] fn foreign_transaction_cannot_finish() {
        let mut a = active(); let mut b = active();
        let ta = a.begin_world_transition().unwrap(); let tb = b.begin_world_transition().unwrap();
        assert_eq!(b.finish_world_transition(&ta), Err(RuntimeError::InvalidTransaction));
        assert!(b.world_pending()); b.finish_world_transition(&tb).unwrap();
    }
    #[test] fn background_transaction_remains_gated_after_resume() {
        let mut r = active(); let token = r.begin_world_transition().unwrap();
        r.transition(Event::EnterBackground).unwrap();
        assert_eq!(r.finish_world_transition(&token), Err(RuntimeError::InvalidTransaction));
        r.transition(Event::EnterForeground).unwrap(); r.transition(Event::BecomeActive).unwrap();
        assert_eq!(r.admit_work(), None); r.finish_world_transition(&token).unwrap();
        assert!(r.admit_work().is_some());
    }
    #[test] fn abort_preserves_new_generation() {
        let mut r = active(); let t = r.admit_work().unwrap();
        let token = r.begin_world_transition().unwrap();
        // Owner has rolled back authoritative state before finish.
        r.finish_world_transition(&token).unwrap(); assert!(!r.accepts(t));
    }
    #[test] fn dropped_transaction_fails_closed() {
        let mut r = active(); drop(r.begin_world_transition().unwrap());
        assert_eq!(r.admit_work(), None); r.transition(Event::Stop).unwrap();
        assert!(!r.world_pending());
    }
    #[test] fn stop_is_terminal_and_idempotent() {
        let mut r = active(); let old = r.admit_work().unwrap();
        r.transition(Event::Stop).unwrap(); assert!(!r.accepts(old));
        assert!(!r.transition(Event::Stop).unwrap().invalidate_work);
        for e in [Event::Ready,Event::BecomeActive,Event::ResignActive,Event::EnterBackground,Event::EnterForeground] { assert!(r.transition(e).is_err()); }
    }
    #[test] fn lifecycle_overflow_stops() {
        let mut r = active(); r.lifecycle = u64::MAX; let old = r.admit_work().unwrap();
        assert_eq!(r.transition(Event::ResignActive), Err(RuntimeError::GenerationExhausted));
        assert_eq!(r.phase(),Phase::Stopped); assert!(!r.accepts(old));
    }
    #[test] fn world_overflow_stops() {
        let mut r = active(); r.world = u64::MAX; let old = r.admit_work().unwrap();
        assert!(matches!(r.begin_world_transition(),Err(RuntimeError::GenerationExhausted)));
        assert_eq!(r.phase(),Phase::Stopped); assert!(!r.accepts(old));
    }
    #[test] fn tickets_are_worker_safe() {
        fn check<T:Send+Sync+Copy>(){} check::<WorkTicket>();
        let r = active(); let t = r.admit_work().unwrap();
        let t = std::thread::spawn(move || t).join().unwrap(); assert!(r.accepts(t));
    }
    #[test] fn adapter_handles_active_before_ready() {
        let mut a = LifecycleAdapter::new(AppState::Inactive).unwrap();
        assert!(!a.observe(AppState::Active).unwrap());
        assert_eq!(a.runtime().phase(),Phase::Booting);
        assert!(a.ready().unwrap()); assert_eq!(a.runtime().phase(),Phase::Active);
    }
    #[test] fn adapter_handles_background_launch_and_duplicate_callbacks() {
        let mut a = LifecycleAdapter::new(AppState::Background).unwrap();
        assert!(a.ready().unwrap()); assert_eq!(a.runtime().phase(),Phase::Background);
        assert!(!a.observe(AppState::Background).unwrap());
        assert!(a.observe(AppState::Active).unwrap()); assert_eq!(a.runtime().phase(),Phase::Active);
        let t = a.runtime().admit_work().unwrap();
        assert!(!a.ready().unwrap()); assert!(a.runtime().accepts(t));
    }
    #[test] fn adapter_shutdown_cannot_resurrect() {
        let mut a = LifecycleAdapter::new(AppState::Active).unwrap();
        a.stop().unwrap(); assert!(!a.ready().unwrap()); assert!(!a.observe(AppState::Active).unwrap());
        assert_eq!(a.runtime().phase(),Phase::Stopped);
    }
    #[test] fn exhaustive_short_observation_sequences_preserve_gate() {
        let states = [AppState::Active,AppState::Inactive,AppState::Background];
        for a in states { for b in states { for c in states {
            let mut r = LifecycleAdapter::new(a).unwrap();
            r.observe(b).unwrap(); assert_eq!(r.runtime().admit_work(),None);
            r.ready().unwrap(); r.observe(c).unwrap();
            assert_eq!(r.runtime().admit_work().is_some(),c==AppState::Active);
            r.stop().unwrap(); assert_eq!(r.runtime().admit_work(),None);
        } } }
    }
}
