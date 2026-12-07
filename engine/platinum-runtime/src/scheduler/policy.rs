//! Provisional measured-policy interface. No automatic thermal bypass or
//! actual gameplay timing decisions. Costs are estimates supplied by owner.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Thermal {Nominal,Fair,Serious,Critical}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Choice {Defer,Direct,Pool{workers:usize,chunk:usize},Dispatch{chunks:usize}}
#[derive(Clone,Copy,Debug)]
pub struct Request{
    pub jobs:usize,pub estimated_serial_ns:u64,pub deadline_ns:u64,
    pub frame_critical:bool,pub thermal:Thermal,pub spare_workers:usize,
}
/// Conservative candidate policy, not calibrated production thresholds.
/// Direct requires a bounded pure kernel and a caller-provided time budget.
/// Defer means keep ownership/backpressure, never silently drop work.
pub fn choose(r:Request)->Choice{
    if r.jobs==0||r.jobs>super::MAX_BATCH||r.deadline_ns==0||r.estimated_serial_ns==0||r.thermal==Thermal::Critical{return Choice::Defer;}
    if !r.frame_critical&&r.thermal==Thermal::Serious{return Choice::Defer;}
    if r.jobs<=4&&r.estimated_serial_ns<=50_000&&r.estimated_serial_ns<=r.deadline_ns{return Choice::Direct;}
    let cap=r.spare_workers.min(if r.thermal==Thermal::Nominal{4}else{2}).min(r.jobs);
    if cap==0{return Choice::Defer;}
    let balanced=cap.min(2);
    let workers=if r.frame_critical&&r.estimated_serial_ns.div_ceil(balanced as u64)>r.deadline_ns{cap}else{balanced};
    // No dispatch choice until asynchronous adapter obeys the same ownership
    // and cancellation contracts. Keep the enum for matched native testing.
    Choice::Pool{workers,chunk:if r.frame_critical&&r.jobs>=32{4}else{1}}
}
/// Synchronous, bounded, owner-only execution for small pure tasks.
/// Scratch may be modified on error; the published output never is.
/// The estimate is an admission hint, not a guarantee of elapsed time.
pub fn execute_direct<I:Copy,O:Copy>(
    runtime:&super::super::Runtime,request:Request,kernel:super::Kernel<I,O>,
    inputs:&[I],scratch:&mut [O],out:&mut [O],cancel:&std::sync::atomic::AtomicBool
)->Result<(),super::Error>{
    use super::{Error,JobError};
    use std::sync::atomic::Ordering;
    if request.jobs!=inputs.len()||scratch.len()!=inputs.len()||out.len()!=inputs.len(){return Err(Error::OutputSize);}
    if choose(request)!=Choice::Direct{return Err(Error::Blocked);}
    if std::mem::size_of::<I>()>super::MAX_PAYLOAD_BYTES||std::mem::size_of::<O>()>super::MAX_PAYLOAD_BYTES{return Err(Error::Allocation);}
    let ticket=runtime.admit_work().ok_or(Error::Blocked)?;
    for (&input,slot) in inputs.iter().zip(scratch.iter_mut()){
        if cancel.load(Ordering::Acquire){return Err(Error::Job(JobError::Cancelled));}
        *slot=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||kernel(input,cancel))).unwrap_or(Err(JobError::Panicked)).map_err(Error::Job)?;
    }
    if cancel.load(Ordering::Acquire){return Err(Error::Job(JobError::Cancelled));}
    if !runtime.accepts(ticket){return Err(Error::Stale);}
    out.copy_from_slice(scratch);Ok(())
}
/// One instance per stable workload class, including size and thermal band.
/// Update only from successful, comparable batches; owner supplies samples.
#[derive(Clone,Copy,Default,Debug)]
pub struct CostHistory{balanced_ns:Option<u64>}
impl CostHistory{
    pub fn record_balanced(&mut self,elapsed_ns:u64){
        if elapsed_ns==0||elapsed_ns==u64::MAX{return;}
        self.balanced_ns=Some(match self.balanced_ns{None=>elapsed_ns,Some(old)=>((u128::from(old)*3+u128::from(elapsed_ns))/4) as u64});
    }
    pub fn balanced_ns(&self)->Option<u64>{self.balanced_ns}
    pub fn choose(&self,r:Request)->Choice{
        let selected=choose(r);
        if let Choice::Pool{chunk,..}=selected{
            if r.frame_critical&&r.thermal==Thermal::Nominal&&r.spare_workers>=4&&r.jobs>=4{
                if let Some(cost)=self.balanced_ns{return Choice::Pool{workers:if cost>r.deadline_ns{4}else{2},chunk};}
            }
        }
        selected
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn request()->Request{Request{jobs:64,estimated_serial_ns:3_500_000,deadline_ns:2_000_000,frame_critical:true,thermal:Thermal::Nominal,spare_workers:4}}
    #[test] fn balanced_and_pressure(){let mut r=request();assert_eq!(choose(r),Choice::Pool{workers:2,chunk:4});r.deadline_ns=1_000_000;assert_eq!(choose(r),Choice::Pool{workers:4,chunk:4});r.thermal=Thermal::Fair;assert_eq!(choose(r),Choice::Pool{workers:2,chunk:4});}
    #[test] fn direct_and_thermal_guard(){let mut r=request();r.estimated_serial_ns=20_000;r.jobs=1;assert_eq!(choose(r),Choice::Direct);r.thermal=Thermal::Critical;assert_eq!(choose(r),Choice::Defer);r.thermal=Thermal::Serious;r.frame_critical=false;assert_eq!(choose(r),Choice::Defer);}
    #[test] fn direct_execution_preserves_atomic_output(){
        use super::super::{Error,JobError};
        use super::super::super::{Runtime,Event};
        use std::sync::atomic::AtomicBool;
        fn kernel(x:u32,_:&AtomicBool)->Result<u32,JobError>{if x==9{Err(JobError::Failed)}else{Ok(x*2)}}
        let mut rt=Runtime::new().unwrap();rt.transition(Event::Ready).unwrap();rt.transition(Event::BecomeActive).unwrap();
        let mut req=request();req.jobs=2;req.estimated_serial_ns=20_000;
        let flag=AtomicBool::new(false);let mut scratch=[0;2];let mut out=[99;2];
        assert_eq!(execute_direct(&rt,req,kernel,&[1,9],&mut scratch,&mut out,&flag),Err(Error::Job(JobError::Failed)));
        assert_eq!(out,[99;2]);
        execute_direct(&rt,req,kernel,&[1,2],&mut scratch,&mut out,&flag).unwrap();assert_eq!(out,[2,4]);
        flag.store(true,std::sync::atomic::Ordering::Release);
        assert_eq!(execute_direct(&rt,req,kernel,&[3,4],&mut scratch,&mut out,&flag),Err(Error::Job(JobError::Cancelled)));assert_eq!(out,[2,4]);
        rt.transition(Event::ResignActive).unwrap();
        assert_eq!(execute_direct(&rt,req,kernel,&[3,4],&mut scratch,&mut out,&flag),Err(Error::Blocked));
    }
    #[test] fn history_is_bounded_and_respects_thermal_caps(){
        let mut h=CostHistory::default();let mut r=request();r.deadline_ns=1_000_000;
        h.record_balanced(800_000);assert_eq!(h.choose(r),Choice::Pool{workers:2,chunk:4});
        h.record_balanced(2_000_000);assert_eq!(h.balanced_ns(),Some(1_100_000));assert_eq!(h.choose(r),Choice::Pool{workers:4,chunk:4});
        h.record_balanced(u64::MAX);assert_eq!(h.balanced_ns(),Some(1_100_000));
        r.thermal=Thermal::Fair;assert_eq!(h.choose(r),Choice::Pool{workers:2,chunk:4});
    }
    #[test] fn budget_and_unknown_cost(){let mut r=request();r.spare_workers=0;assert_eq!(choose(r),Choice::Defer);r.estimated_serial_ns=0;assert_eq!(choose(r),Choice::Defer);r.jobs=0;assert_eq!(choose(r),Choice::Defer);}
}
