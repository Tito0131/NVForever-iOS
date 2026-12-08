//! Stage 1.4: owner-controlled memory ledger, reusable CPU blocks and typed leases.
//! No global allocator replacement or Metal resources yet.
//! All accounting is for explicitly registered reserved capacities, not RSS.
use std::{marker::PhantomData,rc::Rc,sync::{Arc,Mutex,MutexGuard,atomic::{AtomicU64,Ordering}}};
pub mod typed;
pub mod frame;
pub mod cache;
static NEXT_POOL:AtomicU64=AtomicU64::new(1);
pub const CLASS_COUNT:usize=5;
pub const MAX_BLOCKS:usize=4096;
pub const MAX_BLOCK_BYTES:usize=1024*1024;
pub const MAX_ARENA_BYTES:usize=64*1024*1024;

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
#[repr(usize)]
pub enum Class{Persistent=0,Frame=1,Streaming=2,Cache=3,Transfer=4}
impl Class{
    fn index(self)->usize{self as usize}
    fn optional(self)->bool{matches!(self,Self::Streaming|Self::Cache)}
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Pressure{Normal,Warning,Critical}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{InvalidConfig,Overflow,Budget,Pressure,Allocation,Full,InvalidHandle,Busy}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Limits{pub total:usize,pub classes:[usize;CLASS_COUNT]}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Snapshot{
    pub current:usize,pub peak:usize,pub classes:[usize;CLASS_COUNT],
    pub class_peaks:[usize;CLASS_COUNT],pub pressure:Pressure,
}
struct Ledger{limits:Limits,state:Mutex<Snapshot>}
impl Ledger{
    // No user callbacks while locked; only checked accounting transitions.
    fn lock(&self)->MutexGuard<'_,Snapshot>{self.state.lock().unwrap_or_else(|p|p.into_inner())}
}
/// Admission/pressure changes remain owner-confined. The internal ledger can
/// outlive the owner so the final cross-thread lease releases its own charge.
/// Lock only at allocation, accounting queries, pressure changes and final
/// reclamation, never when reading leased elements or acquiring arena blocks.
#[derive(Clone)]
pub struct Budget{ledger:Arc<Ledger>,_owner:PhantomData<Rc<()>>}
impl Budget{
    pub fn new(limits:Limits)->Result<Self,Error>{
        if limits.total==0||limits.classes.iter().any(|&n|n>limits.total){return Err(Error::InvalidConfig);}
        Ok(Self{ledger:Arc::new(Ledger{limits,state:Mutex::new(Snapshot{current:0,peak:0,classes:[0;CLASS_COUNT],class_peaks:[0;CLASS_COUNT],pressure:Pressure::Normal})}),_owner:PhantomData})
    }
    pub fn snapshot(&self)->Snapshot{*self.ledger.lock()}
    pub fn limits(&self)->Limits{self.ledger.limits}
    /// Pressure never invalidates live resources. Owner may drop optional pools.
    /// Warning lowers optional class admission to half its configured ceiling;
    /// critical denies new optional reservations. Existing charges remain intact.
    pub fn set_pressure(&self,pressure:Pressure){
        self.ledger.lock().pressure=pressure;
    }
    pub fn reserve(&self,class:Class,bytes:usize)->Result<Reservation,Error>{
        if bytes==0{return Err(Error::InvalidConfig);}
        self.ledger.charge(class,bytes)?;
        Ok(Reservation{ledger:Arc::clone(&self.ledger),class,bytes})
    }
}
impl Ledger{
    fn charge(&self,class:Class,bytes:usize)->Result<(),Error>{
        let mut s=self.lock();let i=class.index();
        let total=s.current.checked_add(bytes).ok_or(Error::Overflow)?;
        let local=s.classes[i].checked_add(bytes).ok_or(Error::Overflow)?;
        if total>self.limits.total||local>self.limits.classes[i]{return Err(Error::Budget);}
        if class.optional()&&(s.pressure==Pressure::Critical||
            s.pressure==Pressure::Warning&&local>self.limits.classes[i]/2){return Err(Error::Pressure);}
        s.current=total;s.classes[i]=local;s.peak=s.peak.max(total);s.class_peaks[i]=s.class_peaks[i].max(local);
        Ok(())
    }
    fn uncharge(&self,class:Class,bytes:usize){
        let mut s=self.lock();let i=class.index();
        // Invariant: only a live non-Copy reservation can uncharge its own bytes.
        s.current-=bytes;s.classes[i]-=bytes;
    }
}
/// Non-Copy RAII accounting token. Drop backing storage before releasing charge.
/// External resource owners must retain the token for the entire resource lifetime.
#[must_use]
pub struct Reservation{ledger:Arc<Ledger>,class:Class,bytes:usize}
impl Reservation{
    pub fn bytes(&self)->usize{self.bytes}
    pub fn class(&self)->Class{self.class}
    fn same_ledger(&self,other:&Reservation)->bool{Arc::ptr_eq(&self.ledger,&other.ledger)}
    fn extend_to(&mut self,bytes:usize)->Result<(),Error>{
        if bytes<self.bytes{return Err(Error::InvalidConfig);}
        if bytes==self.bytes{return Ok(());}
        self.ledger.charge(self.class,bytes-self.bytes)?;self.bytes=bytes;Ok(())
    }
}
impl Drop for Reservation{fn drop(&mut self){self.ledger.uncharge(self.class,self.bytes);}}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct BlockHandle{pool:u64,index:usize,generation:u64}
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct ArenaStats{pub capacity:usize,pub live:usize,pub peak_live:usize,pub block_bytes:usize,pub reserved_bytes:usize}
/// One fixed-size CPU block class. Allocate outside frame loop. No heap growth
/// during acquire/release/reset. Acquisition clears the full block for isolation.
/// Byte alignment is not a GPU alignment contract. Owner borrows cannot outlive
/// the arena; handles alone do not pin storage or allow cross-thread access.
pub struct BlockArena{
    id:u64,next_generation:u64,block_bytes:usize,
    data:Vec<u8>,generations:Vec<u64>,free:Vec<usize>,
    peak_live:usize,
    // Declared last so backing allocations are dropped before accounting.
    reservation:Reservation,
    _owner:PhantomData<Rc<()>>,
}
fn storage_bytes(blocks:usize,block_bytes:usize)->Result<usize,Error>{
    blocks.checked_mul(block_bytes.checked_add(std::mem::size_of::<u64>()).and_then(|n|n.checked_add(std::mem::size_of::<usize>())).ok_or(Error::Overflow)?).ok_or(Error::Overflow)
}
impl BlockArena{
    pub fn new(budget:&Budget,class:Class,blocks:usize,block_bytes:usize)->Result<Self,Error>{
        if !(1..=MAX_BLOCKS).contains(&blocks)||!(1..=MAX_BLOCK_BYTES).contains(&block_bytes){return Err(Error::InvalidConfig);}
        let len=blocks.checked_mul(block_bytes).ok_or(Error::Overflow)?;
        let requested=storage_bytes(blocks,block_bytes)?;
        if requested>MAX_ARENA_BYTES{return Err(Error::InvalidConfig);}
        let id=NEXT_POOL.try_update(Ordering::Relaxed,Ordering::Relaxed,|n|n.checked_add(1)).map_err(|_|Error::Overflow)?;
        let mut reservation=budget.reserve(class,requested)?;
        let mut data=Vec::new();let mut generations=Vec::new();let mut free=Vec::new();
        data.try_reserve_exact(len).map_err(|_|Error::Allocation)?;
        generations.try_reserve_exact(blocks).map_err(|_|Error::Allocation)?;
        free.try_reserve_exact(blocks).map_err(|_|Error::Allocation)?;
        let actual=data.capacity().checked_add(generations.capacity().checked_mul(std::mem::size_of::<u64>()).ok_or(Error::Overflow)?)
            .and_then(|n|n.checked_add(free.capacity().checked_mul(std::mem::size_of::<usize>())?)).ok_or(Error::Overflow)?;
        if actual>MAX_ARENA_BYTES{return Err(Error::InvalidConfig);}
        reservation.extend_to(actual)?;
        data.resize(len,0);generations.resize(blocks,0);
        free.extend((0..blocks).rev());
        Ok(Self{id,next_generation:1,block_bytes,data,generations,free,peak_live:0,reservation,_owner:PhantomData})
    }
    pub fn stats(&self)->ArenaStats{ArenaStats{capacity:self.generations.len(),live:self.generations.len()-self.free.len(),peak_live:self.peak_live,block_bytes:self.block_bytes,reserved_bytes:self.reservation.bytes()}}
    pub fn acquire(&mut self)->Result<BlockHandle,Error>{
        let h=self.checkout()?;
        self.write(h)?.fill(0);Ok(h)
    }
    /// Complete overwrite of already initialized storage, without a redundant
    /// zero pass. No old contents exposed; wrong length consumes no slot.
    pub fn acquire_copy(&mut self,source:&[u8])->Result<BlockHandle,Error>{
        if source.len()!=self.block_bytes{return Err(Error::InvalidConfig);}
        let h=self.checkout()?;self.write(h)?.copy_from_slice(source);Ok(h)
    }
    fn checkout(&mut self)->Result<BlockHandle,Error>{
        let index=*self.free.last().ok_or(Error::Full)?;
        let generation=self.next_generation;
        let next=generation.checked_add(1).ok_or(Error::Overflow)?;
        self.free.pop();self.next_generation=next;self.generations[index]=generation;
        self.peak_live=self.peak_live.max(self.generations.len()-self.free.len());
        Ok(BlockHandle{pool:self.id,index,generation})
    }
    fn validate(&self,h:BlockHandle)->Result<usize,Error>{
        if h.pool!=self.id||h.generation==0||self.generations.get(h.index)!=Some(&h.generation){return Err(Error::InvalidHandle);}
        Ok(h.index)
    }
    pub fn read(&self,h:BlockHandle)->Result<&[u8],Error>{
        let i=self.validate(h)?;Ok(&self.data[i*self.block_bytes..(i+1)*self.block_bytes])
    }
    pub fn write(&mut self,h:BlockHandle)->Result<&mut [u8],Error>{
        let i=self.validate(h)?;Ok(&mut self.data[i*self.block_bytes..(i+1)*self.block_bytes])
    }
    pub fn release(&mut self,h:BlockHandle)->Result<(),Error>{
        let i=self.validate(h)?;self.generations[i]=0;self.free.push(i);Ok(())
    }
    /// Explicit owner reset invalidates every outstanding handle; never resets
    /// generation identity or high-water accounting. No borrowed slices survive.
    pub fn reset(&mut self){self.generations.fill(0);self.free.clear();self.free.extend((0..self.generations.len()).rev());}
}
#[cfg(test)]
mod tests{
    use super::*;
    fn budget(total:usize)->Budget{Budget::new(Limits{total,classes:[total;CLASS_COUNT]}).unwrap()}
    #[test] fn shared_ledger_and_raii(){
        let b=budget(1000);let a=b.reserve(Class::Frame,400).unwrap();let c=b.clone();
        let d=c.reserve(Class::Cache,500).unwrap();
        assert_eq!(b.snapshot().current,900);assert_eq!(b.snapshot().classes,[0,400,0,500,0]);
        assert!(matches!(c.reserve(Class::Frame,101),Err(Error::Budget)));
        drop(a);assert_eq!(b.snapshot().current,500);drop(d);assert_eq!(b.snapshot().current,0);assert_eq!(b.snapshot().peak,900);
    }
    #[test] fn class_cap_and_failed_transaction(){
        let b=Budget::new(Limits{total:1000,classes:[1000,200,500,100,1000]}).unwrap();
        let _r=b.reserve(Class::Frame,200).unwrap();let before=b.snapshot();
        assert!(matches!(b.reserve(Class::Frame,1),Err(Error::Budget)));assert_eq!(b.snapshot(),before);
        assert!(matches!(b.reserve(Class::Cache,0),Err(Error::InvalidConfig)));assert_eq!(b.snapshot(),before);
    }
    #[test] fn pressure_does_not_revoke_live_storage(){
        let b=budget(1000);let live=b.reserve(Class::Cache,600).unwrap();
        b.set_pressure(Pressure::Warning);assert!(matches!(b.reserve(Class::Cache,1),Err(Error::Pressure)));
        b.set_pressure(Pressure::Critical);assert!(matches!(b.reserve(Class::Streaming,1),Err(Error::Pressure)));
        let _frame=b.reserve(Class::Frame,100).unwrap();assert_eq!(live.bytes(),600);
        drop(live);b.set_pressure(Pressure::Normal);assert!(b.reserve(Class::Cache,500).is_ok());
    }
    #[test] fn overflow_is_atomic(){
        let b=budget(usize::MAX);let _r=b.reserve(Class::Frame,usize::MAX).unwrap();let before=b.snapshot();
        assert!(matches!(b.reserve(Class::Cache,1),Err(Error::Overflow)));assert_eq!(before,b.snapshot());
    }
    #[test] fn arena_accounting_and_reuse(){
        let b=budget(65536);
        let mut a=BlockArena::new(&b,Class::Frame,8,256).unwrap();let reserved=a.stats().reserved_bytes;
        assert_eq!(b.snapshot().current,reserved);assert!(reserved>=8*(256+16));
        for _ in 0..256{
            let h=a.acquire().unwrap();assert!(a.read(h).unwrap().iter().all(|&v|v==0));
            a.write(h).unwrap().fill(42);a.release(h).unwrap();assert_eq!(a.read(h),Err(Error::InvalidHandle));
        }
        assert_eq!(a.stats().peak_live,1);assert_eq!(a.stats().live,0);assert_eq!(b.snapshot().current,reserved);
        drop(a);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn capacity_foreign_stale_and_reset(){
        let b=budget(65536);let mut a=BlockArena::new(&b,Class::Frame,2,32).unwrap();let mut c=BlockArena::new(&b,Class::Frame,2,32).unwrap();
        let h=a.acquire().unwrap();let j=a.acquire().unwrap();let k=c.acquire().unwrap();
        assert_eq!(a.acquire(),Err(Error::Full));assert_eq!(a.read(k),Err(Error::InvalidHandle));
        a.release(h).unwrap();assert_eq!(a.release(h),Err(Error::InvalidHandle));
        let n=a.acquire().unwrap();assert_ne!(h,n);assert_eq!(a.read(h),Err(Error::InvalidHandle));
        a.reset();assert_eq!(a.read(n),Err(Error::InvalidHandle));assert_eq!(a.read(j),Err(Error::InvalidHandle));
        assert_eq!(a.stats().peak_live,2);assert_eq!(a.stats().live,0);assert_ne!(a.acquire().unwrap(),h);
    }
    #[test] fn independent_blocks_and_failed_arena_creation(){
        let b=budget(8192);let before=b.snapshot();
        assert!(matches!(BlockArena::new(&b,Class::Frame,0,32),Err(Error::InvalidConfig)));assert_eq!(b.snapshot(),before);
        assert!(matches!(BlockArena::new(&b,Class::Frame,64,256),Err(Error::Budget)));assert_eq!(b.snapshot(),before);
        let mut a=BlockArena::new(&b,Class::Frame,2,32).unwrap();let h=a.acquire().unwrap();let j=a.acquire().unwrap();
        a.write(h).unwrap().fill(1);a.write(j).unwrap().fill(2);assert_eq!(a.read(h).unwrap(),[1;32]);assert_eq!(a.read(j).unwrap(),[2;32]);
    }
    #[test] fn complete_overwrite_and_zeroed_reuse(){
        let b=budget(4096);let mut a=BlockArena::new(&b,Class::Frame,1,32).unwrap();
        let before=a.stats();assert_eq!(a.acquire_copy(&[1;31]),Err(Error::InvalidConfig));assert_eq!(a.stats(),before);
        let h=a.acquire_copy(&[7;32]).unwrap();assert_eq!(a.read(h).unwrap(),[7;32]);
        a.release(h).unwrap();let j=a.acquire_copy(&[9;32]).unwrap();assert_ne!(h,j);
        assert_eq!(a.read(h),Err(Error::InvalidHandle));assert_eq!(a.read(j).unwrap(),[9;32]);
        a.release(j).unwrap();let k=a.acquire().unwrap();assert_eq!(a.read(k).unwrap(),[0;32]);
    }
    #[test] fn generation_exhaustion_does_not_consume_slot(){
        let b=budget(4096);let mut a=BlockArena::new(&b,Class::Frame,1,16).unwrap();
        a.next_generation=u64::MAX;assert_eq!(a.acquire(),Err(Error::Overflow));assert_eq!(a.stats().live,0);
    }
}
