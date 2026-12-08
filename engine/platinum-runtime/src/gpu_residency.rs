//! Owner-side GPU resource lifetime policy. Backend resources are generic;
//! no Metal API or GPU completion is fabricated by this module. Only the
//! backend may report actual completion. Keep frame leases until GPU retirement.
use super::{Runtime,WorkTicket,memory::{self,Budget,Class,Reservation},scene::AssetKey};
use std::rc::Rc;
pub const MAX_ENTRIES:usize=4096;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Stale,Duplicate,Full,Overflow,Allocation,Memory(memory::Error)}
impl From<memory::Error> for Error{fn from(e:memory::Error)->Self{Self::Memory(e)}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct UploadToken{serial:u64,slot:usize}
struct Held<R>{resource:R,_charge:Reservation}
/// Owner-confined pin. Keep alive until all submitted GPU work using the
/// resource completes; do not clone raw backend handles outside this contract.
pub struct FrameLease<R>{held:Rc<Held<R>>}
impl<R> FrameLease<R>{pub fn resource(&self)->&R{&self.held.resource}}
struct Entry<R>{key:AssetKey,ticket:WorkTicket,serial:u64,held:Rc<Held<R>>,pending:bool,retiring:bool}
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct Stats{pub occupied:usize,pub pending:usize,pub ready:usize,pub retiring:usize,pub pinned:usize,pub charged_bytes:usize}
pub struct Residency<R>{slots:Vec<Option<Entry<R>>>,budget:Budget,_metadata:Reservation,next:u64}
impl<R> Residency<R>{
    pub fn new(budget:&Budget,capacity:usize)->Result<Self,Error>{
        if !(1..=MAX_ENTRIES).contains(&capacity){return Err(Error::Invalid);}
        let mut slots=Vec::new();slots.try_reserve_exact(capacity).map_err(|_|Error::Allocation)?;
        let bytes=slots.capacity().checked_mul(std::mem::size_of::<Option<Entry<R>>>()).ok_or(Error::Overflow)?;
        let metadata=budget.reserve(Class::Persistent,bytes)?;slots.resize_with(capacity,||None);
        Ok(Self{slots,budget:budget.clone(),_metadata:metadata,next:1})
    }
    /// Reserve the caller's conservative byte ceiling BEFORE backend creation.
    /// Factory returns actual backend-reported allocated bytes. The full ceiling
    /// stays charged (conservative); it is not a device-wide allocation limit.
    /// A failed factory must release any internally created resources.
    pub fn begin(&mut self,runtime:&Runtime,ticket:WorkTicket,key:AssetKey,ceiling:usize,
        allocate:impl FnOnce()->Result<(R,usize),Error>)->Result<UploadToken,Error>{
        if key.key==0||key.revision==0||ceiling==0{return Err(Error::Invalid);}
        if !runtime.accepts(ticket){return Err(Error::Stale);}
        if self.slots.iter().flatten().any(|e|e.key==key&&e.ticket==ticket&&!e.retiring){return Err(Error::Duplicate);}
        let slot=self.slots.iter().position(Option::is_none).ok_or(Error::Full)?;
        let next=self.next.checked_add(1).ok_or(Error::Overflow)?;
        let charge=self.budget.reserve(Class::Cache,ceiling)?;
        let (resource,actual)=allocate()?;
        if actual==0||actual>ceiling{return Err(Error::Invalid);}
        let serial=self.next;self.next=next;
        self.slots[slot]=Some(Entry{key,ticket,serial,held:Rc::new(Held{resource,_charge:charge}),pending:true,retiring:false});
        Ok(UploadToken{serial,slot})
    }
    pub fn uploading(&self,token:UploadToken)->Option<&R>{
        let e=self.slots.get(token.slot)?.as_ref()?;
        (e.serial==token.serial&&e.pending&&!e.retiring).then_some(&e.held.resource)
    }
    /// Poll outstanding commands even after revocation. Never use to draw.
    pub fn completion_resource(&self,token:UploadToken)->Option<&R>{
        let e=self.slots.get(token.slot)?.as_ref()?;
        (e.serial==token.serial&&e.pending).then_some(&e.held.resource)
    }
    /// Call exactly once after real completion (or a known pre-submit failure).
    /// Revalidate runtime ticket and currently authoritative exact asset revision.
    pub fn complete(&mut self,runtime:&Runtime,token:UploadToken,current:Option<AssetKey>,ok:bool)->Result<bool,Error>{
        let e=self.slots.get_mut(token.slot).and_then(Option::as_mut).ok_or(Error::Stale)?;
        if e.serial!=token.serial||!e.pending{return Err(Error::Stale);}
        e.pending=false;
        if !ok||!runtime.accepts(e.ticket)||current!=Some(e.key){e.retiring=true;}
        Ok(!e.retiring)
    }
    /// Exact revision and current ticket required. No implicit stale fallback.
    pub fn pin(&self,runtime:&Runtime,ticket:WorkTicket,key:AssetKey)->Option<FrameLease<R>>{
        if !runtime.accepts(ticket){return None;}
        let e=self.slots.iter().flatten().find(|e|e.key==key&&e.ticket==ticket&&!e.pending&&!e.retiring)?;
        Some(FrameLease{held:Rc::clone(&e.held)})
    }
    /// Detect an admitted exact resource, including pending uploads.
    pub fn contains(&self,ticket:WorkTicket,key:AssetKey)->bool{
        self.slots.iter().flatten().any(|e|e.key==key&&e.ticket==ticket&&!e.retiring)
    }
    /// Retire entries not in the bounded current working set. Pending
    /// commands and frame leases still protect allocations until retirement.
    pub fn retain_wanted(&mut self,ticket:WorkTicket,wanted:&[AssetKey])->usize{
        let mut count=0;
        for e in self.slots.iter_mut().flatten(){
            if !e.retiring&&(e.ticket!=ticket||!wanted.contains(&e.key)){e.retiring=true;count+=1;}
        }
        count
    }
    /// Source revision/removal invalidates all versions of the logical asset.
    pub fn invalidate_asset(&mut self,key:u64){for e in self.slots.iter_mut().flatten(){if e.key.key==key{e.retiring=true;}}}
    pub fn invalidate_stale(&mut self,runtime:&Runtime){for e in self.slots.iter_mut().flatten(){if !runtime.accepts(e.ticket){e.retiring=true;}}}
    pub fn trim_all(&mut self){for e in self.slots.iter_mut().flatten(){e.retiring=true;}}
    /// Explicit bounded reclamation on owner/control path. Never reclaim
    /// an upload still in flight or a resource pinned by a submitted frame.
    pub fn collect_one(&mut self)->bool{
        let Some(i)=self.slots.iter().position(|e|e.as_ref().is_some_and(|e|e.retiring&&!e.pending&&Rc::strong_count(&e.held)==1))else{return false;};
        drop(self.slots[i].take());true
    }
    pub fn stats(&self)->Stats{
        let mut s=Stats::default();for e in self.slots.iter().flatten(){
            s.occupied+=1;s.pending+=usize::from(e.pending);s.retiring+=usize::from(e.retiring);
            s.ready+=usize::from(!e.pending&&!e.retiring);s.pinned+=usize::from(Rc::strong_count(&e.held)>1);
            s.charged_bytes+=e.held._charge.bytes();
        }s
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Event,memory::{Limits,CLASS_COUNT,Pressure}};
    const K:AssetKey=AssetKey{key:7,revision:1};
    fn setup()->(Runtime,Budget){let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();(r,Budget::new(Limits{total:4096,classes:[4096;CLASS_COUNT]}).unwrap())}
    #[test]fn working_set_eviction_keeps_pending_and_pinned(){
        let (r,b)=setup();let t=r.admit_work().unwrap();let mut m=Residency::new(&b,2).unwrap();
        let k2=AssetKey{key:8,revision:1};
        let u=m.begin(&r,t,K,64,||Ok((1,64))).unwrap();
        let v=m.begin(&r,t,k2,64,||Ok((2,64))).unwrap();
        assert!(m.contains(t,K));assert_eq!(m.complete(&r,u,Some(K),true),Ok(true));
        let p=m.pin(&r,t,K).unwrap();
        assert_eq!(m.retain_wanted(t,&[]),2);assert!(!m.contains(t,K));assert!(!m.collect_one());
        assert_eq!(m.complete(&r,v,Some(k2),true),Ok(false));assert!(m.collect_one());assert!(!m.collect_one());
        drop(p);assert!(m.collect_one());assert_eq!(m.stats(),Stats::default());
    }
    #[test]fn ready_only_after_completion_and_pin_blocks_retirement(){
        let (r,b)=setup();let t=r.admit_work().unwrap();let mut m=Residency::new(&b,2).unwrap();let baseline=b.snapshot().current;
        let u=m.begin(&r,t,K,128,||Ok((17u32,100))).unwrap();assert_eq!(m.uploading(u),Some(&17));assert!(m.pin(&r,t,K).is_none());
        assert_eq!(m.complete(&r,u,Some(K),true),Ok(true));assert_eq!(m.complete(&r,u,Some(K),true),Err(Error::Stale));
        let p=m.pin(&r,t,K).unwrap();assert_eq!(*p.resource(),17);
        m.invalidate_asset(K.key);assert!(m.pin(&r,t,K).is_none());assert!(!m.collect_one());assert_eq!(b.snapshot().current,baseline+128);
        drop(p);assert!(m.collect_one());assert_eq!(b.snapshot().current,baseline);assert_eq!(m.stats(),Stats::default());
    }
    #[test]fn revision_and_lifecycle_reject_late_completion(){
        let (mut r,b)=setup();let t=r.admit_work().unwrap();let mut m=Residency::new(&b,1).unwrap();
        let u=m.begin(&r,t,K,64,||Ok((1,64))).unwrap();r.transition(Event::ResignActive).unwrap();m.invalidate_stale(&r);
        assert!(!m.collect_one());assert_eq!(m.complete(&r,u,Some(K),true),Ok(false));assert!(m.collect_one());
        r.transition(Event::BecomeActive).unwrap();let t=r.admit_work().unwrap();
        let u2=m.begin(&r,t,K,64,||Ok((2,64))).unwrap();assert_ne!(u,u2);assert_eq!(m.complete(&r,u,Some(K),true),Err(Error::Stale));
        assert_eq!(m.complete(&r,u2,Some(AssetKey{revision:2,..K}),true),Ok(false));assert!(m.collect_one());
    }
    #[test]fn pressure_duplicate_and_failed_factory(){
        let (r,b)=setup();let t=r.admit_work().unwrap();let mut m=Residency::<u32>::new(&b,1).unwrap();let base=b.snapshot().current;
        b.set_pressure(Pressure::Critical);assert_eq!(m.begin(&r,t,K,64,||panic!("no allocation")),Err(Error::Memory(memory::Error::Pressure)));
        b.set_pressure(Pressure::Normal);assert_eq!(m.begin(&r,t,K,64,||Ok((1,65))),Err(Error::Invalid));assert_eq!(b.snapshot().current,base);
        assert_eq!(m.begin(&r,t,K,64,||Err(Error::Allocation)),Err(Error::Allocation));assert_eq!(b.snapshot().current,base);
        let u=m.begin(&r,t,K,64,||Ok((1,64))).unwrap();assert_eq!(m.begin(&r,t,K,64,||panic!("duplicate")),Err(Error::Duplicate));
        m.trim_all();assert!(!m.collect_one());assert!(m.uploading(u).is_none());assert_eq!(m.completion_resource(u),Some(&1));assert_eq!(m.complete(&r,u,Some(K),true),Ok(false));assert!(m.collect_one());assert!(m.completion_resource(u).is_none());
    }
}
