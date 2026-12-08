//! Bounded rotating CPU snapshots and linear frame scratch. Not a GPU fence.
use super::{Budget,Class,Error,Reservation,typed::{Buffer,ReadLease,Scratch}};
use super::super::{Runtime,WorkTicket,scheduler::{Pool,Lane,BatchHandle,Error as SError}};
pub const MAX_FRAMES:usize=4;
/// Retained owner buffers prevent last-reference destruction during harvest.
/// Drop the ring only after its submitted batches have drained or joined.
pub struct FrameRing<T:Copy+Send+Sync+'static>{
    slots:Vec<Buffer<T>>,next:usize,sequence:u64,
    _metadata:Reservation,
}
#[derive(Clone)]
pub struct FrameLease<T:Copy+Send+Sync+'static>{
    data:ReadLease<T>,ticket:WorkTicket,sequence:u64,
}
/// Prefix-only publication; unused capacity is deliberately not exposed.
#[derive(Clone)]
pub struct PrefixLease<T:Copy+Send+Sync+'static>{frame:FrameLease<T>,len:usize}
impl<T:Copy+Send+Sync+'static> PrefixLease<T>{
    pub fn read(&self)->&[T]{&self.frame.read()[..self.len]}
    pub fn sequence(&self)->u64{self.frame.sequence()}
    // Internal trusted scene adapter supplies checked logical range descriptors.
    // No public raw context or full-capacity slice on PrefixLease.
    pub(crate) fn submit_checked<I:Copy+Send+'static,O:Copy+Send+'static>(&self,pool:&mut Pool<I,O>,runtime:&Runtime,lane:Lane,inputs:&[I])->Result<BatchHandle,SError>{
        self.frame.submit(pool,runtime,lane,inputs)
    }
}
impl<T:Copy+Send+Sync+'static> FrameRing<T>{
    pub fn new(budget:&Budget,slots:usize,len:usize,initial:T)->Result<Self,Error>{
        if !(2..=MAX_FRAMES).contains(&slots){return Err(Error::InvalidConfig);}
        let mut metadata=budget.reserve(Class::Frame,slots*std::mem::size_of::<Buffer<T>>())?;
        let mut buffers=Vec::new();buffers.try_reserve_exact(slots).map_err(|_|Error::Allocation)?;
        metadata.extend_to(buffers.capacity().checked_mul(std::mem::size_of::<Buffer<T>>()).ok_or(Error::Overflow)?)?;
        for _ in 0..slots{buffers.push(Buffer::new(budget,Class::Frame,len,initial)?);}
        Ok(Self{slots:buffers,next:0,sequence:0,_metadata:metadata})
    }
    /// No allocation or wait. A producer must initialize the complete snapshot.
    /// Failure leaves no published lease and does not advance sequence.
    pub fn try_publish(&mut self,runtime:&Runtime,fill:impl FnOnce(&mut[T])->Result<(),Error>)->Result<FrameLease<T>,Error>{
        let ticket=runtime.admit_work().ok_or(Error::InvalidHandle)?;
        let sequence=self.sequence.checked_add(1).ok_or(Error::Overflow)?;
        let index=(0..self.slots.len()).map(|i|(self.next+i)%self.slots.len()).find(|&i|self.slots[i].is_unique()).ok_or(Error::Full)?;
        fill(self.slots[index].try_write()?)?;
        let data=self.slots[index].lease();
        self.sequence=sequence;self.next=(index+1)%self.slots.len();
        Ok(FrameLease{data,ticket,sequence})
    }
    /// Publish only a declared initialized prefix. Tail retains old storage
    /// privately, so variable scene size never requires clearing unused slots.
    /// No raw full-capacity scheduler context is exposed by PrefixLease.
    pub fn try_publish_prefix<E:From<Error>>(&mut self,runtime:&Runtime,len:usize,fill:impl FnOnce(&mut[T])->Result<(),E>)->Result<PrefixLease<T>,E>{
        let ticket=runtime.admit_work().ok_or(Error::InvalidHandle)?;
        if len>self.slots[0].read().len(){return Err(Error::Full.into());}
        let sequence=self.sequence.checked_add(1).ok_or(Error::Overflow)?;
        let index=(0..self.slots.len()).map(|i|(self.next+i)%self.slots.len()).find(|&i|self.slots[i].is_unique()).ok_or(Error::Full)?;
        fill(&mut self.slots[index].try_write()?[..len])?;
        let data=self.slots[index].lease();
        self.sequence=sequence;self.next=(index+1)%self.slots.len();
        Ok(PrefixLease{frame:FrameLease{data,ticket,sequence},len})
    }
    pub fn available(&self)->usize{self.slots.iter().filter(|b|b.is_unique()).count()}
}
impl<T:Copy+Send+Sync+'static> FrameLease<T>{
    pub fn read(&self)->&[T]{self.data.read()}
    pub fn sequence(&self)->u64{self.sequence}
    pub fn submit<I:Copy+Send+'static,O:Copy+Send+'static>(&self,pool:&mut Pool<I,O>,runtime:&Runtime,lane:Lane,inputs:&[I])->Result<BatchHandle,SError>{
        if !runtime.accepts(self.ticket){return Err(SError::Stale);}
        pool.try_submit_context(runtime,lane,inputs,self.data.context())
    }
}
/// Fixed contiguous typed linear scratch. Rust borrows prevent reset while
/// slices are live. No resize, allocator or pointer arithmetic on checkout.
pub struct FrameScratch<T:Copy+Send+'static>{storage:Scratch<T>,used:usize,peak:usize}
impl<T:Copy+Send+'static> FrameScratch<T>{
    pub fn new(budget:&Budget,len:usize,initial:T)->Result<Self,Error>{Ok(Self{storage:Scratch::new(budget,Class::Frame,len,initial)?,used:0,peak:0})}
    pub fn take(&mut self,count:usize,initial:T)->Result<&mut[T],Error>{
        if count==0{return Err(Error::InvalidConfig);}
        let end=self.used.checked_add(count).ok_or(Error::Overflow)?;
        if end>self.storage.read().len(){return Err(Error::Full);}
        let start=self.used;self.used=end;self.peak=self.peak.max(end);
        let out=&mut self.storage.write()[start..end];out.fill(initial);Ok(out)
    }
    pub fn reset(&mut self){self.used=0;}
    pub fn used(&self)->usize{self.used}
    pub fn peak(&self)->usize{self.peak}
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Limits,CLASS_COUNT};
    use super::super::super::{Event,scheduler::JobError};
    use std::{sync::atomic::{AtomicBool,Ordering},thread,time::{Duration,Instant}};
    fn budget()->Budget{Budget::new(Limits{total:1<<20,classes:[1<<20;CLASS_COUNT]}).unwrap()}
    fn active()->Runtime{let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r}
    fn retry<T>(mut f:impl FnMut()->Result<T,SError>)->Result<T,SError>{
        let until=Instant::now()+Duration::from_secs(3);
        loop{match f(){Err(SError::Busy|SError::Pending) if Instant::now()<until=>thread::yield_now(),v=>return v}}
    }
    #[test] fn rotation_full_failure_and_reuse(){
        let b=budget();let rt=active();let mut ring=FrameRing::new(&b,2,32,0u32).unwrap();
        let charged=b.snapshot().current;
        let a=ring.try_publish(&rt,|v|{v.fill(1);Ok(())}).unwrap();
        let c=ring.try_publish(&rt,|v|{v.fill(2);Ok(())}).unwrap();
        assert!(matches!(ring.try_publish(&rt,|_|Ok(())),Err(Error::Full)));
        assert_eq!(a.read(),[1;32]);drop(a);
        assert!(matches!(ring.try_publish(&rt,|v|{v[0]=9;Err(Error::InvalidConfig)}),Err(Error::InvalidConfig)));
        let d=ring.try_publish(&rt,|v|{v.fill(3);Ok(())}).unwrap();assert_eq!(d.sequence(),3);assert_eq!(c.read(),[2;32]);
        assert_eq!(d.read(),[3;32]);assert_eq!(b.snapshot().current,charged);
    }
    #[test] fn snapshot_context_pins_until_harvest_and_rejects_stale(){
        let b=budget();let mut rt=active();let mut ring=FrameRing::new(&b,2,16,0u64).unwrap();
        let mut p=Pool::configured_with_context_workers(2,8,8,2,false,|_|Ok(|index:usize,flag:&AtomicBool,ctx:Option<&super::super::super::scheduler::Context>|{
            if flag.load(Ordering::Acquire){return Err(JobError::Cancelled);}
            ReadLease::<u64>::read_context(ctx.ok_or(JobError::Failed)?).and_then(|v|v.get(index)).copied().ok_or(JobError::Failed)
        })).unwrap();
        let a=ring.try_publish(&rt,|v|{v.fill(11);Ok(())}).unwrap();
        let h=retry(||a.submit(&mut p,&rt,Lane::Frame,&[0,1,2])).unwrap();drop(a);
        let c=ring.try_publish(&rt,|v|{v.fill(22);Ok(())}).unwrap();assert_eq!(ring.available(),0);
        let mut out=[0;3];retry(||p.try_take(&rt,h,&mut out)).unwrap();assert_eq!(out,[11;3]);assert_eq!(ring.available(),1);
        let h=retry(||c.submit(&mut p,&rt,Lane::Streaming,&[0,1,2])).unwrap();
        let tx=rt.begin_world_transition().unwrap();rt.finish_world_transition(&tx).unwrap();
        assert_eq!(c.submit(&mut p,&rt,Lane::Frame,&[0]),Err(SError::Stale));
        out.fill(99);assert_eq!(retry(||p.try_take(&rt,h,&mut out)),Err(SError::Stale));assert_eq!(out,[99;3]);
        drop(c);retry(||p.try_shutdown()).unwrap();retry(||p.try_join()).unwrap();drop(p);
        assert_eq!(ring.available(),2);drop(ring);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn linear_scratch_reuses_and_bounds(){
        let b=budget();let mut s=FrameScratch::new(&b,8,0u32).unwrap();let ptr=s.take(3,1).unwrap().as_ptr();
        assert_eq!(s.take(5,2).unwrap(),[2;5]);assert_eq!(s.take(1,3),Err(Error::Full));assert_eq!(s.used(),8);
        s.reset();assert_eq!(s.take(3,9).unwrap().as_ptr(),ptr);assert_eq!(s.peak(),8);
    }
}
