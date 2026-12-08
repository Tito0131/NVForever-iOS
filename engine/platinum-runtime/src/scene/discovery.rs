//! Stage 1.6 B: bounded source identity mapping and dirty notice resolution.
//! The live adapter supplies complete generation-bearing entity handles and
//! authoritative owner incarnations. No truncation/hash-as-identity, ECS scan,
//! simulation mutation, or actual producer hooks in this module.
use super::{VisualId,IdentityKind,Record,index::{Change,MAX_CHANGES},MAX_RECORDS,integration::Capture};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Owner{pub kind:IdentityKind,pub reference:u32,pub incarnation:u32}
impl Owner{
    fn part(self,part:u32)->VisualId{VisualId{kind:self.kind,reference:self.reference,incarnation:self.incarnation,part}}
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),InvalidIdentity,OwnerChanged,Capacity,Overflow,WrongCapture,NeedsBaseline,InvalidObservation}
impl From<MemError> for Error{fn from(e:MemError)->Self{Self::Memory(e)}}
#[derive(Clone,Copy)]
struct Entry{handle:u64,owner:Owner,id:VisualId}
/// Fixed open-addressed registry; maximum 50% load, backshift deletion,
/// bounded probing and no tombstone accumulation. One registry per bridge
/// lifetime; replacing it requires a new world generation. Full entity handle
/// is compared, not just an index or hash. A reattached visual gets a new part
/// even when the logical placed reference is unchanged.
pub struct IdentityRegistry{
    slots:Scratch<Option<Entry>>,capacity:usize,len:usize,next_part:u32,
    _owner:std::marker::PhantomData<std::rc::Rc<()>>,
}
fn bucket(handle:u64,mask:usize)->usize{
    let x=handle.wrapping_add(0x9e3779b97f4a7c15);
    let x=(x^(x>>30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x=(x^(x>>27)).wrapping_mul(0x94d049bb133111eb);
    ((x^(x>>31)) as usize)&mask
}
impl IdentityRegistry{
    pub fn new(b:&Budget,capacity:usize)->Result<Self,Error>{
        if !(1..=MAX_RECORDS).contains(&capacity){return Err(MemError::InvalidConfig.into());}
        let slots=capacity.checked_mul(2).and_then(usize::checked_next_power_of_two).ok_or(Error::Overflow)?;
        Ok(Self{slots:Scratch::new(b,Class::Persistent,slots,None)?,capacity,len:0,next_part:1,_owner:std::marker::PhantomData})
    }
    pub fn len(&self)->usize{self.len}
    pub fn is_empty(&self)->bool{self.len==0}
    fn locate(&self,handle:u64)->Result<usize,usize>{
        let slots=self.slots.read();let mask=slots.len()-1;let start=bucket(handle,mask);
        for step in 0..slots.len(){
            let i=(start+step)&mask;
            match slots[i]{Some(e) if e.handle==handle=>return Ok(i),None=>return Err(i),_=>{}}
        }
        unreachable!("registry never exceeds half load");
    }
    pub fn get(&self,handle:u64)->Option<VisualId>{self.locate(handle).ok().and_then(|i|self.slots.read()[i].map(|e|e.id))}
    pub fn attach(&mut self,handle:u64,owner:Owner)->Result<VisualId,Error>{
        if !owner.part(1).valid(){return Err(Error::InvalidIdentity);}
        let pos=match self.locate(handle){
            Ok(i)=>{let e=self.slots.read()[i].expect("located");return if e.owner==owner{Ok(e.id)}else{Err(Error::OwnerChanged)};},
            Err(i)=>i,
        };
        if self.len==self.capacity{return Err(Error::Capacity);}
        let next=self.next_part.checked_add(1).ok_or(Error::Overflow)?;
        let id=owner.part(self.next_part);self.slots.write()[pos]=Some(Entry{handle,owner,id});self.len+=1;self.next_part=next;Ok(id)
    }
    /// The caller must journal removal of this old identity before reattach.
    pub fn detach(&mut self,handle:u64)->Option<VisualId>{
        let mut hole=self.locate(handle).ok()?;
        let slots=self.slots.write();let mask=slots.len()-1;
        let id=slots[hole].take()?.id;self.len-=1;
        let mut scan=(hole+1)&mask;
        while let Some(e)=slots[scan]{
            let home=bucket(e.handle,mask);
            if (hole.wrapping_sub(home)&mask)<(scan.wrapping_sub(home)&mask){
                slots[hole]=Some(e);slots[scan]=None;hole=scan;
            }
            scan=(scan+1)&mask;
        }
        Some(id)
    }
    /// Full control-plane reseed only; preserve monotonic part serial. Existing
    /// identities intentionally invalidated; caller must request full baseline.
    pub fn clear(&mut self){self.slots.write().fill(None);self.len=0;}
}
/// A dirty notice says re-read final committed visual state, not replay an
/// event. A producer that observes a hidden resource lifetime transition
/// (including A->B->A in one frame) MUST call require_baseline, or reattach
/// with a fresh identity. Ordinary final key changes can remain deltas.
pub struct DirtyJournal{
    notices:Scratch<VisualId>,changes:Scratch<Change>,len:usize,capture:Option<Capture>,fault:bool,
    _owner:std::marker::PhantomData<std::rc::Rc<()>>,
}
impl DirtyJournal{
    pub fn new(b:&Budget,capacity:usize)->Result<Self,Error>{
        if !(1..=MAX_CHANGES).contains(&capacity){return Err(MemError::InvalidConfig.into());}
        Ok(Self{notices:Scratch::new(b,Class::Frame,capacity,Record::EMPTY.id)?,
            changes:Scratch::new(b,Class::Frame,capacity,Change::Remove(Record::EMPTY.id))?,
            len:0,capture:None,fault:false,_owner:std::marker::PhantomData})
    }
    pub fn begin(&mut self,cap:Capture){self.len=0;self.capture=Some(cap);self.fault=false;}
    pub fn require_baseline(&mut self){self.fault=true;}
    /// O(1) append; capacity counts raw notifications, including duplicates.
    /// Overflow is sticky for this capture, never silently drops changes.
    pub fn mark(&mut self,cap:Capture,id:VisualId)->Result<(),Error>{
        if self.capture!=Some(cap){return Err(Error::WrongCapture);}
        if !id.valid(){self.fault=true;return Err(Error::InvalidIdentity);}
        if self.fault{return Err(Error::NeedsBaseline);}
        if self.len==self.notices.read().len(){self.fault=true;return Err(Error::Capacity);}
        self.notices.write()[self.len]=id;self.len+=1;Ok(())
    }
    /// Consume a capture once. Sort only dirty IDs, deduplicate, compare prior
    /// committed record to final observed record. No whole-scene scan, no heap
    /// growth. Resolver must be authoritative; absence means actually absent,
    /// not unavailable/unready. Errors abort publication and require baseline.
    pub(super) fn resolve(&mut self,cap:Capture,mut before:impl FnMut(VisualId)->Option<Record>,mut after:impl FnMut(VisualId)->Result<Option<Record>,Error>)->Result<&[Change],Error>{
        if self.capture!=Some(cap){return Err(Error::WrongCapture);}
        self.capture=None;
        if self.fault{return Err(Error::NeedsBaseline);}
        let ids=&mut self.notices.write()[..self.len];ids.sort_unstable();
        let mut previous=None;let mut count=0;
        for &id in ids.iter(){
            if previous==Some(id){continue;}previous=Some(id);
            let a=before(id);let z=after(id)?;
            if a.is_some_and(|r|r.id!=id)||z.is_some_and(|r|r.id!=id){return Err(Error::InvalidObservation);}
            if a==z{continue;}
            self.changes.write()[count]=match z{Some(r)=>Change::Upsert(r),None=>Change::Remove(id)};count+=1;
        }
        Ok(&self.changes.read()[..count])
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{integration::{Bridge,Mode,Error as BridgeError},tests::{budget,active,header,record}};
    fn owner(reference:u32)->Owner{Owner{kind:IdentityKind::Placed,reference,incarnation:0}}
    #[test] fn full_handle_and_multi_part_identity(){
        let b=budget();let mut r=IdentityRegistry::new(&b,4).unwrap();let charge=b.snapshot().current;
        let a=r.attach(1,owner(7)).unwrap();let c=r.attach(1u64<<32|1,owner(7)).unwrap();
        assert_ne!(a,c);assert_eq!(r.attach(1,owner(7)),Ok(a));assert_eq!(r.attach(1,owner(8)),Err(Error::OwnerChanged));
        assert_eq!(r.detach(1),Some(a));let next=r.attach(1,owner(7)).unwrap();assert_ne!(next,a);assert_eq!(r.get(1u64<<32|1),Some(c));
        assert_eq!(b.snapshot().current,charge);r.clear();assert!(r.is_empty());assert_ne!(r.attach(1,owner(7)).unwrap(),next);
    }
    #[test] fn collision_wrap_and_churn(){
        let b=budget();let mut r=IdentityRegistry::new(&b,8).unwrap();
        let keys:Vec<_>=(0..10000u64).filter(|&h|bucket(h,15)==15).take(9).collect();
        let mut ids=Vec::new();for &h in &keys[..8]{ids.push(r.attach(h,owner(7)).unwrap());}
        assert_eq!(r.attach(keys[8],owner(7)),Err(Error::Capacity));
        for k in [0usize,3,7,1,2,4,5,6]{assert_eq!(r.detach(keys[k]),Some(ids[k]));for j in 0..8{if let Some(id)=r.get(keys[j]){assert_eq!(id,ids[j]);}}}
        assert!(r.is_empty());
        for n in 0..512u64{let a=r.attach(n,owner(7)).unwrap();let c=r.attach(n+1000,owner(8)).unwrap();assert_eq!(r.detach(n),Some(a));assert_eq!(r.get(n+1000),Some(c));assert_eq!(r.detach(n+1000),Some(c));}
    }
    #[test] fn created_and_scene_only_require_incarnation(){
        let b=budget();let mut r=IdentityRegistry::new(&b,4).unwrap();
        let mut o=Owner{kind:IdentityKind::Created,reference:0xff000001,incarnation:0};
        assert_eq!(r.attach(1,o),Err(Error::InvalidIdentity));o.incarnation=1;let a=r.attach(1,o).unwrap();
        o.incarnation=2;assert_eq!(r.attach(1,o),Err(Error::OwnerChanged));r.detach(1);assert_ne!(r.attach(1,o).unwrap(),a);
        o.kind=IdentityKind::SceneOnly;o.incarnation=0;assert_eq!(r.attach(2,o),Err(Error::InvalidIdentity));
    }
    #[test] fn unordered_duplicate_notices_resolve_once_and_skip_unchanged(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,8,8,2).unwrap();let mut j=DirtyJournal::new(&b,8).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[record(1,0),record(3,0)]).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();j.begin(cap);let charge=b.snapshot().current;
        for id in [3,2,1,3,2]{j.mark(cap,record(id,0).id).unwrap();}
        let mut calls=0;a.commit_observed(&rt,cap,header(2),&mut j,|id|{calls+=1;Ok(match id.reference{1=>None,2|3=>Some(record(id.reference,0)),_=>unreachable!()})}).unwrap();
        assert_eq!(calls,3);assert_eq!(a.presentation(&rt).unwrap().records,[record(2,0),record(3,0)]);
        assert_eq!(b.snapshot().current,charge);
    }
    #[test] fn overflow_and_hidden_lifetime_fail_closed(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,4,4,2).unwrap();let mut j=DirtyJournal::new(&b,1).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[record(1,0)]).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();j.begin(cap);j.mark(cap,record(1,0).id).unwrap();
        assert_eq!(j.mark(cap,record(1,0).id),Err(Error::Capacity));
        assert_eq!(a.commit_observed(&rt,cap,header(2),&mut j,|_|panic!("must not resolve overflow")),Err(BridgeError::Discovery(Error::NeedsBaseline)));
        assert!(a.presentation(&rt).is_err());assert!(a.needs_baseline(&rt));
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(2),&[record(1,0)]).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();j.begin(cap);j.require_baseline();
        assert_eq!(a.commit_observed(&rt,cap,header(3),&mut j,|_|Ok(None)),Err(BridgeError::Discovery(Error::NeedsBaseline)));
    }
    #[test] fn foreign_capture_and_invalid_resolver(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,4,4,2).unwrap();let mut j=DirtyJournal::new(&b,4).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[]).unwrap();
        let old=a.begin(&rt,Mode::Playing,true).unwrap();j.begin(old);
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();
        assert_eq!(j.mark(cap,record(1,0).id),Err(Error::WrongCapture));j.begin(cap);
        assert_eq!(a.commit_observed(&rt,old,header(2),&mut j,|_|Ok(None)),Err(BridgeError::InvalidCapture));
        a.commit_full(&rt,cap,header(2),&[]).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();j.begin(cap);j.mark(cap,record(1,0).id).unwrap();
        assert_eq!(a.commit_observed(&rt,cap,header(3),&mut j,|_|Ok(Some(record(2,0)))),Err(BridgeError::Discovery(Error::InvalidObservation)));
        assert!(a.needs_baseline(&rt));
    }
}
