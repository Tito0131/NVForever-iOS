//! Bounded source-side ordered index. Updates are declarative final values,
//! not gameplay events. Never coalesce or replay authoritative script events.
use super::{Record,VisualId,Header,Space,Snapshot,Extractor,Error,MAX_RECORDS};
use super::super::{Runtime,WorkTicket,memory::{Budget,Class,Error as MemError,typed::Scratch,frame::{FrameRing,PrefixLease}}};
pub const MAX_CHANGES:usize=4096;
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Change{Upsert(Record),Remove(VisualId)}
impl Change{pub fn id(self)->VisualId{match self{Self::Upsert(r)=>r.id,Self::Remove(id)=>id}}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum IndexError{Scene(Error),Unseeded,Stale,SpaceChanged,Missing{index:usize},InvalidChange{index:usize},Unordered{index:usize},Capacity,Overflow}
impl From<Error> for IndexError{fn from(e:Error)->Self{Self::Scene(e)}}
impl From<MemError> for IndexError{fn from(e:MemError)->Self{Self::Scene(e.into())}}
#[derive(Clone,Copy)]
struct State{ticket:WorkTicket,header:Header,revision:u64}
/// Baseline and delta revision belong to this index instance, not a gameplay
/// revision or a snapshot ring sequence. Consumers must not mix index streams.
#[derive(Clone)]
pub struct Baseline{snapshot:Snapshot,revision:u64,stream:u64}
#[derive(Clone)]
pub struct Delta{data:PrefixLease<Change>,ticket:WorkTicket,header:Header,base:u64,next:u64,stream:u64}
impl Baseline{
    pub fn snapshot(&self)->&Snapshot{&self.snapshot}
    pub fn revision(&self)->u64{self.revision}
    pub fn stream(&self)->u64{self.stream}
}
impl Delta{
    pub fn changes(&self)->&[Change]{self.data.read()}
    pub fn header(&self)->Header{self.header}
    pub fn base_revision(&self)->u64{self.base}
    pub fn revision(&self)->u64{self.next}
    pub fn stream(&self)->u64{self.stream}
    pub fn is_current(&self,rt:&Runtime)->bool{rt.accepts(self.ticket)}
    /// A consumer must request a new full baseline after any missed delta.
    pub fn follows(&self,rt:&Runtime,stream:u64,revision:u64)->bool{self.is_current(rt)&&self.stream==stream&&self.base==revision}
}
static NEXT_STREAM:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(1);
/// Two preallocated record arrays: update-only path touches changed rows;
/// membership path linear merges into staging. Delta ring owns only changes.
/// Allocation, construction and destruction are control-plane operations.
pub struct SceneIndex{
    current:Scratch<Record>,staging:Scratch<Record>,positions:Scratch<usize>,
    len:usize,capacity:usize,max_changes:usize,delta_ring:FrameRing<Change>,
    state:Option<State>,serial:u64,stream:u64,
    _owner:std::marker::PhantomData<std::rc::Rc<()>>,
}
fn validate_header(h:Header)->Result<(),IndexError>{
    if !h.space.valid()||!h.camera.valid(){return Err(Error::InvalidHeader.into());}Ok(())
}
impl SceneIndex{
    pub fn new(b:&Budget,capacity:usize,max_changes:usize,slots:usize)->Result<Self,IndexError>{
        if !(1..=MAX_RECORDS).contains(&capacity)||!(1..=MAX_CHANGES).contains(&max_changes){return Err(MemError::InvalidConfig.into());}
        let stream=NEXT_STREAM.try_update(std::sync::atomic::Ordering::Relaxed,std::sync::atomic::Ordering::Relaxed,|n|n.checked_add(1)).map_err(|_|IndexError::Overflow)?;
        Ok(Self{current:Scratch::new(b,Class::Persistent,capacity,Record::EMPTY)?,
            staging:Scratch::new(b,Class::Frame,capacity,Record::EMPTY)?,
            positions:Scratch::new(b,Class::Frame,max_changes,0usize)?,
            len:0,capacity,max_changes,delta_ring:FrameRing::new(b,slots,max_changes,Change::Remove(Record::EMPTY.id))?,
            state:None,serial:0,stream,_owner:std::marker::PhantomData})
    }
    pub fn records(&self)->&[Record]{&self.current.read()[..self.len]}
    pub fn revision(&self)->Option<u64>{self.state.map(|s|s.revision)}
    pub fn space(&self)->Option<Space>{self.state.map(|s|s.header.space)}
    pub fn find(&self,id:VisualId)->Option<&Record>{self.records().binary_search_by_key(&id,|r|r.id).ok().map(|i|&self.records()[i])}
    fn live(&self,rt:&Runtime)->Result<State,IndexError>{
        let s=self.state.ok_or(IndexError::Unseeded)?;
        if !rt.accepts(s.ticket){return Err(IndexError::Stale);}Ok(s)
    }
    /// Full reseed transaction. Caller supplies committed sorted records.
    /// Existing deltas cannot follow the new serial; consumers need baseline.
    /// No delta publication. Failed seed leaves existing index untouched.
    pub fn seed(&mut self,rt:&Runtime,h:Header,records:&[Record])->Result<u64,IndexError>{
        let ticket=rt.admit_work().ok_or(Error::Blocked)?;validate_header(h)?;
        if records.len()>self.capacity{return Err(IndexError::Capacity);}
        if let Some(s)=self.state.filter(|s|s.ticket==ticket){
            if s.header.space!=h.space{return Err(IndexError::SpaceChanged);}
            if h.simulation_revision<s.header.simulation_revision{return Err(Error::RevisionRegression.into());}
        }
        let next=self.serial.checked_add(1).ok_or(IndexError::Overflow)?;
        for(i,r)in records.iter().enumerate(){
            if !r.valid(h.space){return Err(Error::InvalidRecord{index:i}.into());}
            if i>0&&records[i-1].id>=r.id{return Err(Error::Unordered{index:i}.into());}
        }
        self.current.write()[..records.len()].copy_from_slice(records);
        self.len=records.len();self.serial=next;self.state=Some(State{ticket,header:h,revision:next});Ok(next)
    }
    pub fn baseline(&self,rt:&Runtime,extractor:&mut Extractor)->Result<Baseline,IndexError>{
        let s=self.live(rt)?;
        let snapshot=extractor.extract(rt,s.header,self.len,self.records().iter().copied())?;
        Ok(Baseline{snapshot,revision:s.revision,stream:self.stream})
    }
    /// Commit sorted unique changes atomically with immutable delta publication.
    /// Updates O(k log n), structural edits O(n+k) after validation; camera-only
    /// changes need no record scan. No allocation/sort or whole-scene copy on
    /// update-only path. Caller supplies ordered net visual changes, not events.
    pub fn apply(&mut self,rt:&Runtime,h:Header,changes:&[Change])->Result<Delta,IndexError>{
        let old=self.live(rt)?;validate_header(h)?;
        if old.header.space!=h.space{return Err(IndexError::SpaceChanged);}
        if h.simulation_revision<old.header.simulation_revision{return Err(Error::RevisionRegression.into());}
        if changes.len()>self.max_changes{return Err(IndexError::Capacity);}
        if self.delta_ring.available()==0{return Err(MemError::Full.into());}
        let next=self.serial.checked_add(1).ok_or(IndexError::Overflow)?;
        let mut added=0usize;let mut removed=0usize;
        let current=&self.current.read()[..self.len];
        for(i,&c)in changes.iter().enumerate(){
            let id=c.id();
            if i>0&&changes[i-1].id()>=id{return Err(IndexError::Unordered{index:i});}
            if !id.valid(){return Err(IndexError::InvalidChange{index:i});}
            let found=current.binary_search_by_key(&id,|r|r.id);
            match c{
                Change::Upsert(r)=>{
                    if !r.valid(h.space){return Err(IndexError::InvalidChange{index:i});}
                    match found{Ok(pos)=>self.positions.write()[i]=pos,Err(_)=>added+=1}
                }
                Change::Remove(_)=>{if found.is_err(){return Err(IndexError::Missing{index:i});}removed+=1;}
            }
        }
        let new_len=self.len.checked_sub(removed).and_then(|n|n.checked_add(added)).ok_or(IndexError::Overflow)?;
        if new_len>self.capacity{return Err(IndexError::Capacity);}
        let structural=added!=0||removed!=0;
        if structural{
            let dest=&mut self.staging.write()[..new_len];
            let(mut a,mut c,mut out)=(0,0,0);
            while a<current.len()||c<changes.len(){
                match(current.get(a),changes.get(c)){
                    (Some(r),Some(ch)) if r.id<ch.id()=>{dest[out]=*r;out+=1;a+=1;}
                    (Some(r),Some(ch)) if r.id==ch.id()=>{if let Change::Upsert(v)=ch{dest[out]=*v;out+=1;}a+=1;c+=1;}
                    (_,Some(ch))=>{if let Change::Upsert(v)=ch{dest[out]=*v;out+=1;}c+=1;}
                    (Some(r),None)=>{dest[out]=*r;out+=1;a+=1;}
                    (None,None)=>break,
                }
            }
            debug_assert_eq!(out,new_len);
        }
        // All fallible work precedes mutation of current. If ring is pinned,
        // staged edits stay private; caller can retry the exact same changes.
        let data=self.delta_ring.try_publish_prefix::<IndexError>(rt,changes.len(),|dst|{dst.copy_from_slice(changes);Ok(())})?;
        if structural{
            std::mem::swap(&mut self.current,&mut self.staging);
        }else{
            for(i,c)in changes.iter().enumerate(){if let Change::Upsert(r)=c{self.current.write()[self.positions.read()[i]]=*r;}}
        }
        self.len=new_len;self.serial=next;self.state=Some(State{ticket:old.ticket,header:h,revision:next});
        Ok(Delta{data,ticket:old.ticket,header:h,base:old.revision,next,stream:self.stream})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::tests::{budget,active,header,record};
    use super::super::super::Event;
    #[test] fn sparse_updates_and_camera_only(){
        let b=budget();let rt=active();let mut i=SceneIndex::new(&b,8,4,2).unwrap();
        let mut x=Extractor::new(&b,2,8).unwrap();
        i.seed(&rt,header(1),&[record(1,0),record(2,0),record(3,0)]).unwrap();
        let baseline=i.baseline(&rt,&mut x).unwrap();let charge=b.snapshot().current;
        let mut r=record(2,0);r.transform.rows[0][3]=9.0;
        let d=i.apply(&rt,header(2),&[Change::Upsert(r)]).unwrap();
        assert!(d.follows(&rt,baseline.stream(),baseline.revision()));assert_eq!(i.records()[1],r);
        assert_eq!(baseline.snapshot().records()[1],record(2,0));assert_eq!(d.changes(),[Change::Upsert(r)]);
        let mut h=header(2);h.camera.position[0]=5.0;let q=i.apply(&rt,h,&[]).unwrap();
        assert!(q.follows(&rt,d.stream(),d.revision()));assert!(!q.follows(&rt,d.stream(),d.base_revision()));assert_eq!(q.header(),h);
        assert_eq!(b.snapshot().current,charge);
    }
    #[test] fn membership_merge_order_and_full_capacity_swap(){
        let b=budget();let rt=active();let mut i=SceneIndex::new(&b,3,4,2).unwrap();
        i.seed(&rt,header(1),&[record(1,0),record(3,0),record(5,0)]).unwrap();
        let d=i.apply(&rt,header(2),&[Change::Remove(record(1,0).id),Change::Upsert(record(2,0)),Change::Remove(record(5,0).id),Change::Upsert(record(6,0))]).unwrap();
        assert_eq!(i.records(),[record(2,0),record(3,0),record(6,0)]);assert_eq!(d.changes().len(),4);
        let q=i.apply(&rt,header(3),&[Change::Remove(record(2,0).id),Change::Remove(record(3,0).id),Change::Remove(record(6,0).id)]).unwrap();
        assert!(i.records().is_empty());assert_eq!(q.changes().len(),3);
    }
    #[test] fn failed_batches_are_atomic_and_retryable(){
        let b=budget();let rt=active();let mut i=SceneIndex::new(&b,2,4,2).unwrap();
        i.seed(&rt,header(1),&[record(1,0),record(2,0)]).unwrap();
        let rev=i.revision();let before=i.records().to_vec();
        assert!(matches!(i.apply(&rt,header(2),&[Change::Upsert(record(3,0))]),Err(IndexError::Capacity)));
        assert!(matches!(i.apply(&rt,header(2),&[Change::Remove(record(3,0).id)]),Err(IndexError::Missing{index:0})));
        assert!(matches!(i.apply(&rt,header(2),&[Change::Upsert(record(2,0)),Change::Upsert(record(1,0))]),Err(IndexError::Unordered{index:1})));
        assert_eq!(i.revision(),rev);assert_eq!(i.records(),before);
        let a=i.apply(&rt,header(2),&[]).unwrap();let c=i.apply(&rt,header(3),&[]).unwrap();
        let ch=[Change::Remove(record(1,0).id)];
        assert!(matches!(i.apply(&rt,header(4),&ch),Err(IndexError::Scene(Error::Memory(MemError::Full)))));
        assert_eq!(i.records(),before);drop(a);let d=i.apply(&rt,header(4),&ch).unwrap();
        assert!(d.follows(&rt,c.stream(),c.revision()));assert_eq!(i.records(),[record(2,0)]);
    }
    #[test] fn stale_world_requires_reseed_and_stream_identity(){
        let b=budget();let mut rt=active();let mut i=SceneIndex::new(&b,4,4,2).unwrap();let mut j=SceneIndex::new(&b,4,4,2).unwrap();
        let mut x=Extractor::new(&b,2,4).unwrap();
        i.seed(&rt,header(1),&[]).unwrap();j.seed(&rt,header(1),&[]).unwrap();let q=j.baseline(&rt,&mut x).unwrap();
        let d=i.apply(&rt,header(2),&[]).unwrap();assert!(!d.follows(&rt,q.stream(),q.revision()));
        let tx=rt.begin_world_transition().unwrap();rt.finish_world_transition(&tx).unwrap();
        assert!(!d.is_current(&rt));assert!(matches!(i.apply(&rt,header(0),&[]),Err(IndexError::Stale)));
        assert!(matches!(i.baseline(&rt,&mut x),Err(IndexError::Stale)));
        i.seed(&rt,header(0),&[record(2,0)]).unwrap();let s=i.baseline(&rt,&mut x).unwrap();assert!(s.snapshot().is_current(&rt));
        rt.transition(Event::ResignActive).unwrap();assert!(!s.snapshot().is_current(&rt));
    }
    #[test] fn repeated_sparse_and_membership_parity(){
        let b=budget();let rt=active();let mut i=SceneIndex::new(&b,128,16,3).unwrap();
        let mut expected:Vec<_>=(1..=64).map(|id|record(id,0)).collect();
        i.seed(&rt,header(0),&expected).unwrap();let charge=b.snapshot().current;
        for n in 1..=256u64{
            let pos=(n as usize)%expected.len();let mut r=expected[pos];r.pose_revision=n;expected[pos]=r;
            let d=i.apply(&rt,header(n),&[Change::Upsert(r)]).unwrap();assert_eq!(i.records(),expected);drop(d);
            if n%8==0{
                let removed=expected.remove(0);let new=record(64+n as u32,0);expected.push(new);
                let d=i.apply(&rt,header(n),&[Change::Remove(removed.id),Change::Upsert(new)]).unwrap();assert_eq!(i.records(),expected);drop(d);
            }
        }
        assert_eq!(b.snapshot().current,charge);drop(i);assert_eq!(b.snapshot().current,0);
    }
}
