//! Bounded immutable cache and explicitly off-frame CPU reclamation.
//! Only uniquely owned cache values retire; in-flight readers pin their charge.
use super::{Budget,Class,Error,Reservation,typed::ReadLease};
use std::{collections::VecDeque,marker::PhantomData,rc::Rc,sync::{Arc,Mutex,Condvar,TryLockError},thread::{self,JoinHandle}};
pub const MAX_ENTRIES:usize=256;
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct RetireStats{pub pending:usize,pub bytes:usize,pub peak_bytes:usize,pub reclaimed:u64}
struct State<T:Copy+Send+Sync+'static>{queue:VecDeque<ReadLease<T>>,stats:RetireStats,closed:bool}
struct Shared<T:Copy+Send+Sync+'static>{state:Mutex<State<T>>,wake:Condvar,_metadata:Reservation}
pub struct Reclaimer<T:Copy+Send+Sync+'static>{
    shared:Arc<Shared<T>>,thread:Option<JoinHandle<()>>,limit:usize,byte_limit:usize,_owner:PhantomData<Rc<()>>,
}
impl<T:Copy+Send+Sync+'static> Reclaimer<T>{
    pub fn new(budget:&Budget,limit:usize,byte_limit:usize)->Result<Self,Error>{
        if !(1..=MAX_ENTRIES).contains(&limit)||byte_limit==0{return Err(Error::InvalidConfig);}
        let mut metadata=budget.reserve(Class::Persistent,limit*std::mem::size_of::<ReadLease<T>>())?;
        let mut queue=VecDeque::new();queue.try_reserve_exact(limit).map_err(|_|Error::Allocation)?;
        metadata.extend_to(queue.capacity().checked_mul(std::mem::size_of::<ReadLease<T>>()).ok_or(Error::Overflow)?)?;
        let shared=Arc::new(Shared{state:Mutex::new(State{queue,stats:RetireStats::default(),closed:false}),wake:Condvar::new(),_metadata:metadata});
        let worker=Arc::clone(&shared);
        let handle=thread::Builder::new().name("platinum-reclaim".into()).spawn(move||{
            loop{
                let value={
                    let mut s=worker.state.lock().unwrap_or_else(|p|p.into_inner());
                    while s.queue.is_empty()&&!s.closed{s=worker.wake.wait(s).unwrap_or_else(|p|p.into_inner());}
                    match s.queue.pop_front(){Some(v)=>v,None=>return}
                };
                let bytes=value.reserved_bytes();drop(value);
                let mut s=worker.state.lock().unwrap_or_else(|p|p.into_inner());
                s.stats.pending-=1;s.stats.bytes-=bytes;s.stats.reclaimed=s.stats.reclaimed.saturating_add(1);
            }
        }).map_err(|_|Error::Allocation)?;
        Ok(Self{shared,thread:Some(handle),limit,byte_limit,_owner:PhantomData})
    }
    /// Never drop rejected value; caller retains ownership. Capacity includes
    /// the one value currently being destroyed, not just the queue.
    pub fn try_retire(&mut self,value:ReadLease<T>)->Result<(),(Error,ReadLease<T>)>{
        if !value.same_ledger(&self.shared._metadata){return Err((Error::InvalidConfig,value));}
        if !value.is_unique(){return Err((Error::Busy,value));}
        let mut s=match self.shared.state.try_lock(){Ok(s)=>s,Err(TryLockError::WouldBlock)=>return Err((Error::Busy,value)),Err(TryLockError::Poisoned(_))=>return Err((Error::Busy,value))};
        if s.closed{return Err((Error::InvalidConfig,value));}
        let Some(bytes)=s.stats.bytes.checked_add(value.reserved_bytes())else{return Err((Error::Overflow,value));};
        if s.stats.pending>=self.limit||bytes>self.byte_limit{return Err((Error::Full,value));}
        s.queue.push_back(value);s.stats.pending+=1;s.stats.bytes=bytes;s.stats.peak_bytes=s.stats.peak_bytes.max(bytes);
        drop(s);self.shared.wake.notify_one();Ok(())
    }
    pub fn try_stats(&self)->Result<RetireStats,Error>{self.shared.state.try_lock().map(|s|s.stats).map_err(|_|Error::Busy)}
    /// Control-plane shutdown only. Drains queue, then exits.
    pub fn close(&mut self){
        self.shared.state.lock().unwrap_or_else(|p|p.into_inner()).closed=true;self.shared.wake.notify_one();
    }
    pub fn try_join(&mut self)->Result<(),Error>{
        if self.thread.as_ref().is_some_and(|t|!t.is_finished()){return Err(Error::Busy);}
        if let Some(t)=self.thread.take(){t.join().map_err(|_|Error::InvalidConfig)?;}Ok(())
    }
}
impl<T:Copy+Send+Sync+'static> Drop for Reclaimer<T>{fn drop(&mut self){self.close();}}
struct Entry<K,T:Copy+Send+Sync+'static>{key:K,value:ReadLease<T>,last:u64}
pub struct Cache<K:Copy+Eq,T:Copy+Send+Sync+'static>{
    entries:Vec<Option<Entry<K,T>>>,clock:u64,bytes:usize,byte_limit:usize,_metadata:Reservation,_owner:PhantomData<Rc<()>>,
}
impl<K:Copy+Eq,T:Copy+Send+Sync+'static> Cache<K,T>{
    pub fn new(budget:&Budget,entries:usize,byte_limit:usize)->Result<Self,Error>{
        if !(1..=MAX_ENTRIES).contains(&entries)||byte_limit==0{return Err(Error::InvalidConfig);}
        let item=std::mem::size_of::<Option<Entry<K,T>>>();let mut metadata=budget.reserve(Class::Persistent,entries.checked_mul(item).ok_or(Error::Overflow)?)?;
        let mut slots=Vec::new();slots.try_reserve_exact(entries).map_err(|_|Error::Allocation)?;
        metadata.extend_to(slots.capacity().checked_mul(item).ok_or(Error::Overflow)?)?;slots.resize_with(entries,||None);
        Ok(Self{entries:slots,clock:0,bytes:0,byte_limit,_metadata:metadata,_owner:PhantomData})
    }
    pub fn bytes(&self)->usize{self.bytes}
    pub fn get(&mut self,key:K)->Result<Option<ReadLease<T>>,Error>{
        let Some(entry)=self.entries.iter_mut().flatten().find(|e|e.key==key)else{return Ok(None);};
        let next=self.clock.checked_add(1).ok_or(Error::Overflow)?;self.clock=next;entry.last=next;Ok(Some(entry.value.clone()))
    }
    /// Explicit insertion; never automatically evict or lose supplied storage.
    pub fn try_insert(&mut self,key:K,value:ReadLease<T>)->Result<(),(Error,ReadLease<T>)>{
        if value.class()!=Class::Cache||!value.same_ledger(&self._metadata)||self.entries.iter().flatten().any(|e|e.key==key){return Err((Error::InvalidConfig,value));}
        // Unique transfer prevents two cache entries permanently pinning one another.
        if !value.is_unique(){return Err((Error::Busy,value));}
        let Some(next)=self.clock.checked_add(1)else{return Err((Error::Overflow,value));};
        let Some(bytes)=self.bytes.checked_add(value.reserved_bytes())else{return Err((Error::Overflow,value));};
        if bytes>self.byte_limit{return Err((Error::Full,value));}
        let Some(slot)=self.entries.iter_mut().find(|s|s.is_none())else{return Err((Error::Full,value));};
        *slot=Some(Entry{key,value,last:next});self.clock=next;self.bytes=bytes;Ok(())
    }
    /// One bounded LRU scan. Pinned values remain resident. Failure to enqueue
    /// restores the original entry and all accounting. Retired bytes remain
    /// charged to ledger until the background destructor actually runs.
    pub fn try_evict(&mut self,reclaimer:&mut Reclaimer<T>)->Result<Option<K>,Error>{
        let index=self.entries.iter().enumerate().filter_map(|(i,e)|e.as_ref().filter(|e|e.value.is_unique()).map(|e|(i,e.last))).min_by_key(|&(_,last)|last).map(|(i,_)|i);
        let Some(index)=index else{return Ok(None);};
        let Entry{key,value,last}=self.entries[index].take().ok_or(Error::InvalidHandle)?;
        let bytes=value.reserved_bytes();
        match reclaimer.try_retire(value){
            Ok(())=>{self.bytes-=bytes;Ok(Some(key))}
            Err((error,value))=>{self.entries[index]=Some(Entry{key,value,last});Err(error)}
        }
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Limits,CLASS_COUNT,typed::Buffer,Pressure};
    use std::time::{Duration,Instant};
    fn budget()->Budget{Budget::new(Limits{total:1<<20,classes:[1<<20;CLASS_COUNT]}).unwrap()}
    fn retry<T>(mut f:impl FnMut()->Result<T,Error>)->Result<T,Error>{
        let until=Instant::now()+Duration::from_secs(3);
        loop{match f(){Err(Error::Busy) if Instant::now()<until=>thread::yield_now(),v=>return v}}
    }
    #[test] fn lru_pins_and_background_charge_release(){
        let b=budget();let mut cache=Cache::new(&b,3,4096).unwrap();let mut retire=Reclaimer::new(&b,3,4096).unwrap();let metadata=b.snapshot().current;
        for key in 1..=3{let v=Buffer::new(&b,Class::Cache,32,key).unwrap().into_lease();assert!(cache.try_insert(key,v).is_ok());}
        let pin=cache.get(1).unwrap().unwrap();drop(cache.get(2).unwrap());b.set_pressure(Pressure::Critical);
        assert_eq!(retry(||cache.try_evict(&mut retire)),Ok(Some(3)));assert_eq!(retry(||cache.try_evict(&mut retire)),Ok(Some(2)));
        assert_eq!(retry(||cache.try_evict(&mut retire)),Ok(None));assert_eq!(pin.read(),[1;32]);drop(pin);
        assert_eq!(retry(||cache.try_evict(&mut retire)),Ok(Some(1)));retire.close();retry(||retire.try_join()).unwrap();
        assert_eq!(retire.try_stats().unwrap().reclaimed,3);assert_eq!(cache.bytes(),0);assert_eq!(b.snapshot().current,metadata);
        drop(cache);drop(retire);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn rejected_retirement_preserves_entry(){
        let b=budget();let mut cache=Cache::new(&b,1,1024).unwrap();let mut retire=Reclaimer::new(&b,1,1).unwrap();
        let v=Buffer::new(&b,Class::Cache,16,7u64).unwrap().into_lease();assert!(cache.try_insert(1,v).is_ok());
        let before=b.snapshot();assert_eq!(retry(||cache.try_evict(&mut retire)),Err(Error::Full));assert_eq!(b.snapshot(),before);
        assert_eq!(cache.get(1).unwrap().unwrap().read(),[7;16]);
    }
    #[test] fn rejects_foreign_ledger_and_aliased_insert(){
        let b=budget();let foreign=budget();let mut c=Cache::new(&b,2,1024).unwrap();
        let mut retire=Reclaimer::new(&foreign,2,1024).unwrap();
        let v=Buffer::new(&foreign,Class::Cache,8,7u64).unwrap().into_lease();
        let (e,v)=c.try_insert(1,v).err().unwrap();assert_eq!(e,Error::InvalidConfig);assert_eq!(v.read(),[7;8]);drop(v);
        let owner=Buffer::new(&b,Class::Cache,8,9u64).unwrap();let v=owner.lease();
        let (e,v)=c.try_insert(1,v).err().unwrap();assert_eq!(e,Error::Busy);drop(v);
        assert!(c.try_insert(1,owner.into_lease()).is_ok());
        let pin=c.get(1).unwrap().unwrap();let (e,pin)=c.try_insert(2,pin).err().unwrap();assert_eq!(e,Error::Busy);drop(pin);
        let before=b.snapshot();assert_eq!(c.try_evict(&mut retire),Err(Error::InvalidConfig));assert_eq!(b.snapshot(),before);
        assert_eq!(c.get(1).unwrap().unwrap().read(),[9;8]);assert_eq!(c.bytes(),64);
    }
    #[test] fn cache_capacity_and_duplicate_keep_value(){
        let b=budget();let mut c=Cache::new(&b,1,128).unwrap();
        assert!(c.try_insert(1,Buffer::new(&b,Class::Cache,8,1u64).unwrap().into_lease()).is_ok());
        let v=Buffer::new(&b,Class::Cache,8,2u64).unwrap().into_lease();
        let (e,v)=c.try_insert(1,v).err().unwrap();assert_eq!(e,Error::InvalidConfig);
        let (e,v)=c.try_insert(2,v).err().unwrap();assert_eq!(e,Error::Full);assert_eq!(v.read(),[2;8]);assert_eq!(c.bytes(),64);
    }
}
