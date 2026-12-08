//! Owner-side consumption of packed native lifecycle snapshots. A changed
//! callback epoch invalidates even if the final state is unchanged; no
//! need to replay intermediate callbacks or infer duration from timestamps.
use super::{Runtime,Event,Phase,RuntimeError};
#[derive(Default)]
pub struct LifecycleStamp{last:Option<u64>}
impl LifecycleStamp{
    pub fn last(&self)->Option<u64>{self.last}
    /// Unknown startup remains inactive; malformed/regressed input or
    /// termination stops admission permanently. Returns true for any
    /// observed stamp change, including same-state callback cycles.
    pub fn observe(&mut self,rt:&mut Runtime,stamp:u64)->Result<bool,RuntimeError>{
        if rt.phase()==Phase::Stopped{return Ok(false);}
        if self.last==Some(stamp){return Ok(false);}
        let state=stamp&7;let serial=stamp>>3;
        let invalid=state>4||(state==0&&serial!=0)||(state!=0&&serial==0)||
            self.last.is_some_and(|old|serial<=old>>3);
        self.last=Some(stamp);
        if invalid||state==4{rt.transition(Event::Stop)?;return Ok(true);}
        if rt.phase()==Phase::Booting{rt.transition(Event::Ready)?;}
        // Force a new active generation when intermediate events could
        // have occurred while the owner was suspended. No stale ticket
        // survives Active -> ... -> Active even if no frame ran between.
        if rt.phase()==Phase::Active{rt.transition(Event::ResignActive)?;}
        if state==3{rt.transition(Event::EnterBackground)?;}
        else{
            if rt.phase()==Phase::Background{rt.transition(Event::EnterForeground)?;}
            if state==1{rt.transition(Event::BecomeActive)?;}
        }
        Ok(true)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn stamp(epoch:u64,state:u64)->u64{epoch<<3|state}
    #[test] fn unknown_startup_and_background_gate(){
        let mut rt=Runtime::new().unwrap();let mut s=LifecycleStamp::default();
        assert!(s.observe(&mut rt,0).unwrap());assert_eq!(rt.phase(),Phase::Inactive);assert!(rt.admit_work().is_none());
        s.observe(&mut rt,stamp(1,3)).unwrap();assert_eq!(rt.phase(),Phase::Background);
        s.observe(&mut rt,stamp(2,2)).unwrap();assert!(rt.admit_work().is_none());
        s.observe(&mut rt,stamp(3,1)).unwrap();assert!(rt.admit_work().is_some());
    }
    #[test] fn hidden_cycle_revokes_active_ticket_and_duplicate_read_is_free(){
        let mut rt=Runtime::new().unwrap();let mut s=LifecycleStamp::default();
        s.observe(&mut rt,stamp(1,1)).unwrap();let old=rt.admit_work().unwrap();
        assert!(!s.observe(&mut rt,stamp(1,1)).unwrap());assert!(rt.accepts(old));
        assert!(s.observe(&mut rt,stamp(5,1)).unwrap());assert!(!rt.accepts(old));
        assert!(rt.admit_work().is_some());
    }
    #[test] fn regression_malformed_and_termination_are_terminal(){
        for bad in [stamp(1,2),stamp(3,7),stamp(3,0),stamp(3,4)]{
            let mut rt=Runtime::new().unwrap();let mut s=LifecycleStamp::default();
            s.observe(&mut rt,stamp(2,1)).unwrap();s.observe(&mut rt,bad).unwrap();
            assert_eq!(rt.phase(),Phase::Stopped);assert!(rt.admit_work().is_none());
            assert!(!s.observe(&mut rt,stamp(4,1)).unwrap());assert_eq!(rt.phase(),Phase::Stopped);
        }
    }
    #[test] fn pending_world_transition_remains_blocked_after_resume(){
        let mut rt=Runtime::new().unwrap();let mut s=LifecycleStamp::default();
        s.observe(&mut rt,stamp(1,1)).unwrap();let tx=rt.begin_world_transition().unwrap();
        s.observe(&mut rt,stamp(2,3)).unwrap();s.observe(&mut rt,stamp(4,1)).unwrap();
        assert!(rt.admit_work().is_none());rt.finish_world_transition(&tx).unwrap();assert!(rt.admit_work().is_some());
    }
}
