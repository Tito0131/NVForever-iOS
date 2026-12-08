//! Typed contiguous CPU storage. No raw pointers, unsafe casts or GPU claims.
//! Data must be plain Copy values with no interior mutable/referenced payload
//! by caller contract. Send+Sync alone cannot enforce semantic immutability.
use super::{Budget,Class,Error,Reservation,MAX_ARENA_BYTES};
use std::{marker::PhantomData,rc::Rc,sync::Arc};

fn allocate<T:Copy>(budget:&Budget,class:Class,len:usize,initial:T)->Result<Storage<T>,Error>{
    let size=std::mem::size_of::<T>();
    let bytes=len.checked_mul(size).ok_or(Error::Overflow)?;
    if bytes==0||bytes>MAX_ARENA_BYTES{return Err(Error::InvalidConfig);}
    let mut reservation=budget.reserve(class,bytes)?;
    let mut values=Vec::new();
    values.try_reserve_exact(len).map_err(|_|Error::Allocation)?;
    let actual=values.capacity().checked_mul(size).ok_or(Error::Overflow)?;
    if actual>MAX_ARENA_BYTES{return Err(Error::InvalidConfig);}
    reservation.extend_to(actual)?;
    values.resize(len,initial);
    Ok(Storage{values,reservation})
}
struct Storage<T>{values:Vec<T>,reservation:Reservation}
/// Owner-side writer. Leases own the backing allocation, including its charge.
/// No copy-on-write or implicit reallocation: write fails while any lease lives.
pub struct Buffer<T:Copy+Send+Sync+'static>{storage:Arc<Storage<T>>,_owner:PhantomData<Rc<()>>}
impl<T:Copy+Send+Sync+'static> Buffer<T>{
    pub fn new(budget:&Budget,class:Class,len:usize,initial:T)->Result<Self,Error>{
        Ok(Self{storage:Arc::new(allocate(budget,class,len,initial)?),_owner:PhantomData})
    }
    pub fn read(&self)->&[T]{&self.storage.values}
    pub fn try_write(&mut self)->Result<&mut [T],Error>{
        Arc::get_mut(&mut self.storage).map(|s|s.values.as_mut_slice()).ok_or(Error::Busy)
    }
    pub fn lease(&self)->ReadLease<T>{ReadLease{storage:Arc::clone(&self.storage)}}
    pub fn reserved_bytes(&self)->usize{self.storage.reservation.bytes()}
    pub fn into_lease(self)->ReadLease<T>{ReadLease{storage:self.storage}}
    pub fn is_unique(&self)->bool{Arc::strong_count(&self.storage)==1}
}
/// Immutable owning lease; cloning copies only the Arc reference. Read has
/// no lock/refcount operation. Last release frees data then its ledger charge.
#[derive(Clone)]
pub struct ReadLease<T:Copy+Send+Sync+'static>{storage:Arc<Storage<T>>}
impl<T:Copy+Send+Sync+'static> ReadLease<T>{
    pub fn read(&self)->&[T]{&self.storage.values}
    pub fn reserved_bytes(&self)->usize{self.storage.reservation.bytes()}
    pub fn class(&self)->Class{self.storage.reservation.class()}
    pub(super) fn same_ledger(&self,other:&Reservation)->bool{self.storage.reservation.same_ledger(other)}
    pub fn is_unique(&self)->bool{Arc::strong_count(&self.storage)==1}
    pub(crate) fn context(&self)->Arc<super::super::scheduler::Context>{self.storage.clone()}
    pub fn read_context(context:&super::super::scheduler::Context)->Option<&[T]>{
        context.downcast_ref::<Storage<T>>().map(|s|s.values.as_slice())
    }
}
/// Fixed typed scratch, movable to one worker; no shared mutable storage.
/// Logical contents are retained; kernel must initialize what it reads.
pub struct Scratch<T:Copy+Send+'static>{storage:Storage<T>}
impl<T:Copy+Send+'static> Scratch<T>{
    pub fn new(budget:&Budget,class:Class,len:usize,initial:T)->Result<Self,Error>{Ok(Self{storage:allocate(budget,class,len,initial)?})}
    pub fn read(&self)->&[T]{&self.storage.values}
    pub fn write(&mut self)->&mut [T]{&mut self.storage.values}
    pub fn clear(&mut self,value:T){self.storage.values.fill(value);}
    pub fn reserved_bytes(&self)->usize{self.storage.reservation.bytes()}
    /// Freeze a worker-owned allocation, retaining the full capacity charge.
    pub fn freeze_prefix(mut self,len:usize)->Result<ReadLease<T>,Error> where T:Sync{
        if len==0||len>self.storage.values.len(){return Err(Error::InvalidConfig);}
        self.storage.values.truncate(len);
        Ok(ReadLease{storage:Arc::new(self.storage)})
    }
}
/// One allocation with three equal-length contiguous float columns. CPU
/// alignment follows f32; no cache-line, SIMD-width or Metal alignment claim.
pub struct Positions{buffer:Buffer<f32>,len:usize}
#[derive(Clone)]
pub struct PositionLease{lease:ReadLease<f32>,len:usize}
pub struct Columns<'a>{pub x:&'a[f32],pub y:&'a[f32],pub z:&'a[f32]}
pub struct ColumnsMut<'a>{pub x:&'a mut[f32],pub y:&'a mut[f32],pub z:&'a mut[f32]}
fn columns(data:&[f32],len:usize)->Columns<'_>{
    let (x,rest)=data.split_at(len);let (y,z)=rest.split_at(len);Columns{x,y,z}
}
impl Positions{
    pub fn new(budget:&Budget,class:Class,len:usize)->Result<Self,Error>{
        Ok(Self{buffer:Buffer::new(budget,class,len.checked_mul(3).ok_or(Error::Overflow)?,0.0)?,len})
    }
    pub fn columns(&self)->Columns<'_>{columns(self.buffer.read(),self.len)}
    pub fn try_columns_mut(&mut self)->Result<ColumnsMut<'_>,Error>{
        let (x,rest)=self.buffer.try_write()?.split_at_mut(self.len);let (y,z)=rest.split_at_mut(self.len);Ok(ColumnsMut{x,y,z})
    }
    pub fn lease(&self)->PositionLease{PositionLease{lease:self.buffer.lease(),len:self.len}}
    pub fn reserved_bytes(&self)->usize{self.buffer.reserved_bytes()}
}
/// Checked compact job descriptor, not a pointer or owning handle. It is
/// meaningful only against its bound lease. Runtime tickets still gate harvest.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Range{pub start:u32,pub count:u32}
impl PositionLease{
    pub fn columns(&self)->Columns<'_>{columns(self.lease.read(),self.len)}
    pub fn range(&self,r:Range)->Result<Columns<'_>,Error>{
        let start=r.start as usize;let end=start.checked_add(r.count as usize).ok_or(Error::Overflow)?;
        if r.count==0||end>self.len{return Err(Error::InvalidHandle);}
        let c=self.columns();Ok(Columns{x:&c.x[start..end],y:&c.y[start..end],z:&c.z[start..end]})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::super::scheduler::{Pool,Lane,JobError,Error as SError};
    use super::super::super::{Runtime,Event};
    use std::{sync::atomic::{AtomicBool,Ordering},thread,time::{Duration,Instant}};
    fn budget()->Budget{Budget::new(super::super::Limits{total:1024*1024,classes:[1024*1024;super::super::CLASS_COUNT]}).unwrap()}
    fn active()->Runtime{let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r}
    fn retry<T>(mut f:impl FnMut()->Result<T,SError>)->Result<T,SError>{
        let until=Instant::now()+Duration::from_secs(3);
        loop{match f(){Err(SError::Busy|SError::Pending|SError::Full) if Instant::now()<until=>thread::yield_now(),r=>return r}}
    }
    #[test] fn immutable_lease_blocks_write_without_copy(){
        let b=budget();let mut a=Buffer::new(&b,Class::Persistent,128,1u32).unwrap();
        a.try_write().unwrap()[2]=17;let l=a.lease();let l2=l.clone();
        assert_eq!(l.read().as_ptr(),a.read().as_ptr());assert_eq!(l2.read().as_ptr(),l.read().as_ptr());
        assert_eq!(a.try_write(),Err(Error::Busy));drop(l);assert!(!a.is_unique());drop(l2);
        a.try_write().unwrap()[2]=9;assert_eq!(a.read()[2],9);
    }
    #[test] fn worker_outlives_owner_and_retains_accounting(){
        let b=budget();let a=Buffer::new(&b,Class::Cache,128,7u64).unwrap();let n=a.reserved_bytes();
        let l=a.lease();let (send,recv)=std::sync::mpsc::channel();
        let t=thread::spawn(move||{recv.recv().unwrap();assert_eq!(l.read().iter().sum::<u64>(),896);});
        drop(a);assert_eq!(b.snapshot().current,n);
        b.set_pressure(super::super::Pressure::Critical);assert_eq!(b.snapshot().current,n);
        send.send(()).unwrap();t.join().unwrap();assert_eq!(b.snapshot().current,0);
    }
    #[test] fn typed_bounds_and_budget_rollback(){
        let b=budget();let before=b.snapshot();
        assert!(matches!(Buffer::new(&b,Class::Frame,0,1u32),Err(Error::InvalidConfig)));
        assert!(matches!(Buffer::new(&b,Class::Frame,2,()),Err(Error::InvalidConfig)));
        assert!(matches!(Buffer::new(&b,Class::Frame,usize::MAX,0u64),Err(Error::Overflow)));
        assert!(matches!(Buffer::new(&b,Class::Frame,1024*1024,0u64),Err(Error::Budget)));
        assert_eq!(b.snapshot(),before);
    }
    #[test] fn scratch_stable_and_charged(){
        let b=budget();let mut s=Scratch::new(&b,Class::Frame,64,0u64).unwrap();let ptr=s.read().as_ptr();
        for v in 0..128{s.clear(v);assert_eq!(s.read().as_ptr(),ptr);assert_eq!(s.read()[63],v);}
        assert_eq!(b.snapshot().current,s.reserved_bytes());drop(s);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn columns_and_range_checks(){
        let b=budget();let mut p=Positions::new(&b,Class::Persistent,8).unwrap();
        let c=p.try_columns_mut().unwrap();c.x[2]=3.0;c.y[2]=4.0;c.z[2]=5.0;
        let l=p.lease();assert!(matches!(p.try_columns_mut(),Err(Error::Busy)));
        let r=l.range(Range{start:2,count:1}).unwrap();assert_eq!((r.x,r.y,r.z),(&[3.0][..],&[4.0][..],&[5.0][..]));
        assert!(matches!(l.range(Range{start:8,count:1}),Err(Error::InvalidHandle)));
        assert!(matches!(l.range(Range{start:0,count:0}),Err(Error::InvalidHandle)));
        drop(l);assert!(p.try_columns_mut().is_ok());
    }
    #[test] fn factory_failure_releases_prepared_contexts(){
        let b=budget();let p=Pool::<u32,u32>::configured_with_workers(4,4,4,1,false,|i|{
            if i==2{return Err(SError::Allocation);}
            let mut scratch=Scratch::new(&b,Class::Frame,8,0u32).map_err(|_|SError::Allocation)?;
            Ok(move|x:u32,_:&AtomicBool|{scratch.write()[0]=x;Ok(scratch.read()[0])})
        });
        assert!(matches!(p,Err(SError::Allocation)));assert_eq!(b.snapshot().current,0);
    }
    #[test] fn scheduler_shared_columns_private_scratch_and_stale_world(){
        let b=budget();let mut p=Positions::new(&b,Class::Persistent,256).unwrap();
        let c=p.try_columns_mut().unwrap();for i in 0..256{c.x[i]=i as f32;c.y[i]=2.0;c.z[i]=3.0;}
        let data=p.reserved_bytes();
        let mut pool=Pool::configured_with_workers(4,16,16,4,false,|_|{
            let l=p.lease();let mut scratch=Scratch::new(&b,Class::Frame,16,0u32).map_err(|_|SError::Allocation)?;
            Ok(move|r:Range,cancel:&AtomicBool|{
                let c=l.range(r).map_err(|_|JobError::Failed)?;
                if c.x.len()>scratch.read().len(){return Err(JobError::Failed);}
                for i in 0..c.x.len(){
                    if cancel.load(Ordering::Acquire){return Err(JobError::Cancelled);}
                    scratch.write()[i]=(c.x[i]+c.y[i]+c.z[i]) as u32;
                }
                Ok(scratch.read()[..c.x.len()].iter().sum::<u32>())
            })
        }).unwrap();
        let charged=b.snapshot().current;assert!(charged>=data+4*16*4);
        assert!(matches!(p.try_columns_mut(),Err(Error::Busy)));drop(p);
        assert_eq!(b.snapshot().current,charged);
        let mut rt=active();let input:[Range;16]=std::array::from_fn(|i|Range{start:(16*i) as u32,count:16});
        let expected:[u32;16]=std::array::from_fn(|i|(16*i..16*i+16).map(|j|j as u32+5).sum());
        for _ in 0..16{
            let h=retry(||pool.try_submit(&rt,Lane::Frame,&input)).unwrap();
            pool.wait_ready_background(h,Duration::from_secs(2)).unwrap();let mut out=[0;16];
            retry(||pool.try_take(&rt,h,&mut out)).unwrap();assert_eq!(out,expected);assert_eq!(b.snapshot().current,charged);
        }
        let h=retry(||pool.try_submit(&rt,Lane::Frame,&input)).unwrap();let tx=rt.begin_world_transition().unwrap();rt.finish_world_transition(&tx).unwrap();
        let mut out=[99;16];assert_eq!(retry(||pool.try_take(&rt,h,&mut out)),Err(SError::Stale));assert_eq!(out,[99;16]);
        retry(||pool.try_shutdown()).unwrap();retry(||pool.try_join()).unwrap();drop(pool);
        assert_eq!(b.snapshot().current,0);
    }
}
