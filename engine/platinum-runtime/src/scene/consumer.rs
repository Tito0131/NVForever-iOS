//! Bounded presentation-side mirror, independent from authoritative gameplay.
//! Only accepts opaque validated baseline/delta leases from the source index.
//! No asset loading, GPU handles or mutation of gameplay presence.
use super::{Record,VisualId,AssetKey,Header,Space,MAX_RECORDS,index::{Baseline,Delta,Change,MAX_CHANGES},spatial::{View,SpatialError}};
use super::super::{Runtime,WorkTicket,memory::{Budget,Class,Error as MemError,typed::Scratch}};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),Spatial(SpatialError),Stale,Gap,Foreign,Capacity,InvalidDelta,Unseeded,MissingAsset}
impl From<MemError> for Error{fn from(v:MemError)->Self{Self::Memory(v)}}
impl From<SpatialError> for Error{fn from(v:SpatialError)->Self{Self::Spatial(v)}}
#[derive(Clone,Copy)]
struct State{ticket:WorkTicket,stream:u64,revision:u64,header:Header,view:View}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum AssetRole{Mesh,Material}
/// Exact content request in one consumer stream and runtime generation.
/// Camera/pose changes do not invalidate unchanged content identities.
/// Same key+revision MUST denote identical content; no GPU readiness implied.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct ResourceRequest{ticket:WorkTicket,stream:u64,owner:VisualId,role:AssetRole,key:AssetKey}
impl ResourceRequest{pub fn key(self)->AssetKey{self.key}pub fn role(self)->AssetRole{self.role}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Binding{pub owner:VisualId,pub role:AssetRole,pub key:AssetKey}
pub struct Consumer{
    current:Scratch<Record>,staging:Scratch<Record>,positions:Scratch<usize>,len:usize,state:Option<State>,gap:bool,
    _owner:std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Consumer{
    pub fn new(b:&Budget,capacity:usize,max_changes:usize)->Result<Self,Error>{
        if !(1..=MAX_RECORDS).contains(&capacity)||!(1..=MAX_CHANGES).contains(&max_changes){return Err(MemError::InvalidConfig.into());}
        Ok(Self{current:Scratch::new(b,Class::Persistent,capacity,Record::EMPTY)?,staging:Scratch::new(b,Class::Frame,capacity,Record::EMPTY)?,
            positions:Scratch::new(b,Class::Frame,max_changes,0usize)?,len:0,state:None,gap:false,_owner:std::marker::PhantomData})
    }
    /// Explicit stream detach. No allocation or clearing; stale data hidden.
    pub fn reset(&mut self){self.state=None;self.len=0;self.gap=false;}
    fn live(&self,rt:&Runtime)->Result<State,Error>{
        let s=self.state.ok_or(Error::Unseeded)?;
        if !rt.accepts(s.ticket){return Err(Error::Stale);}
        if self.gap{return Err(Error::Gap);}Ok(s)
    }
    pub fn records(&self,rt:&Runtime)->Result<&[Record],Error>{self.live(rt)?;Ok(&self.current.read()[..self.len])}
    pub fn header(&self,rt:&Runtime)->Result<Header,Error>{Ok(self.live(rt)?.header)}
    pub fn view(&self,rt:&Runtime)->Result<View,Error>{Ok(self.live(rt)?.view)}
    pub fn revision(&self,rt:&Runtime)->Result<u64,Error>{Ok(self.live(rt)?.revision)}
    pub fn find(&self,rt:&Runtime,id:VisualId)->Result<Option<&Record>,Error>{
        let rows=self.records(rt)?;Ok(rows.binary_search_by_key(&id,|r|r.id).ok().map(|i|&rows[i]))
    }
    /// Full baseline or gap recovery; reject rollback within live stream.
    /// Switching source streams requires reset, except after runtime invalidation.
    pub fn accept_baseline(&mut self,rt:&Runtime,b:&Baseline)->Result<(),Error>{
        let snapshot=b.snapshot();if !snapshot.is_current(rt){return Err(Error::Stale);}
        let ticket=rt.admit_work().ok_or(Error::Stale)?;
        if let Some(s)=self.state.filter(|s|rt.accepts(s.ticket)){
            if s.stream!=b.stream(){return Err(Error::Foreign);}
            if b.revision()<s.revision{return Err(Error::Stale);}
        }
        let rows=snapshot.records();if rows.len()>self.current.read().len(){return Err(Error::Capacity);}
        let header=snapshot.header();let view=View::new(header.camera)?;
        self.current.write()[..rows.len()].copy_from_slice(rows);self.len=rows.len();
        self.state=Some(State{ticket,stream:b.stream(),revision:b.revision(),header,view});self.gap=false;Ok(())
    }
    /// Trusted source has already validated records. Validate consumer-specific
    /// capacity, membership and revisions before writes. No heap growth.
    pub fn accept_delta(&mut self,rt:&Runtime,d:&Delta)->Result<(),Error>{
        let old=self.live(rt)?;
        if !d.is_current(rt){return Err(Error::Stale);}
        if d.stream()!=old.stream{return Err(Error::Foreign);}
        if d.base_revision()<old.revision{return Err(Error::Stale);}
        if !d.follows(rt,old.stream,old.revision){self.gap=true;return Err(Error::Gap);}
        let h=d.header();
        if old.header.space!=h.space||h.simulation_revision<old.header.simulation_revision{return Err(Error::InvalidDelta);}
        let view=if h.camera==old.header.camera{old.view}else{View::new(h.camera)?};
        let changes=d.changes();if changes.len()>self.positions.read().len(){return Err(Error::Capacity);}
        let current=&self.current.read()[..self.len];let(mut added,mut removed)=(0usize,0usize);
        for(i,c)in changes.iter().enumerate(){
            match (c,current.binary_search_by_key(&c.id(),|r|r.id)){
                (Change::Upsert(_),Ok(p))=>self.positions.write()[i]=p,
                (Change::Upsert(_),Err(_))=>added+=1,
                (Change::Remove(_),Ok(_))=>removed+=1,
                (Change::Remove(_),Err(_))=>return Err(Error::InvalidDelta),
            }
        }
        let len=self.len.checked_sub(removed).and_then(|n|n.checked_add(added)).ok_or(Error::Capacity)?;
        if len>self.current.read().len(){return Err(Error::Capacity);}
        if added!=0||removed!=0{
            let dest=&mut self.staging.write()[..len];let(mut a,mut c,mut o)=(0,0,0);
            while a<current.len()||c<changes.len(){
                match(current.get(a),changes.get(c)){
                    (Some(r),Some(ch)) if r.id<ch.id()=>{dest[o]=*r;o+=1;a+=1;}
                    (Some(r),Some(ch)) if r.id==ch.id()=>{if let Change::Upsert(v)=ch{dest[o]=*v;o+=1;}a+=1;c+=1;}
                    (_,Some(ch))=>{if let Change::Upsert(v)=ch{dest[o]=*v;o+=1;}c+=1;}
                    (Some(r),None)=>{dest[o]=*r;o+=1;a+=1;}
                    (None,None)=>break,
                }
            }
            debug_assert_eq!(o,len);std::mem::swap(&mut self.current,&mut self.staging);
        }else{
            for(i,c)in changes.iter().enumerate(){if let Change::Upsert(r)=c{self.current.write()[self.positions.read()[i]]=*r;}}
        }
        self.len=len;self.state=Some(State{header:h,view,revision:d.revision(),..old});Ok(())
    }
    pub fn space(&self,rt:&Runtime)->Result<Space,Error>{Ok(self.live(rt)?.header.space)}
    fn asset(r:&Record,role:AssetRole)->Option<AssetKey>{match role{AssetRole::Mesh=>r.mesh,AssetRole::Material=>r.material}}
    pub fn request(&self,rt:&Runtime,owner:VisualId,role:AssetRole)->Result<ResourceRequest,Error>{
        let s=self.live(rt)?;let r=self.find(rt,owner)?.ok_or(Error::MissingAsset)?;
        let key=Self::asset(r,role).ok_or(Error::MissingAsset)?;
        Ok(ResourceRequest{ticket:s.ticket,stream:s.stream,owner,role,key})
    }
    /// Caller supplies the actual completed content key (not a guessed one).
    /// Returns a binding candidate, never changes prepared/drawable/gameplay.
    pub fn accept_resource(&self,rt:&Runtime,request:ResourceRequest,completed:AssetKey)->Result<Binding,Error>{
        let s=self.live(rt)?;
        if request.ticket!=s.ticket||request.stream!=s.stream||request.key!=completed{return Err(Error::Stale);}
        let r=self.find(rt,request.owner)?.ok_or(Error::Stale)?;
        if Self::asset(r,request.role)!=Some(completed){return Err(Error::Stale);}
        Ok(Binding{owner:request.owner,role:request.role,key:completed})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Extractor,index::SceneIndex,tests::{budget,active,header,record}};
    use super::super::super::Event;
    #[test] fn mirror_sparse_membership_and_camera_parity(){
        let b=budget();let rt=active();let mut src=SceneIndex::new(&b,8,4,2).unwrap();let mut x=Extractor::new(&b,2,8).unwrap();let mut dst=Consumer::new(&b,8,4).unwrap();
        src.seed(&rt,header(1),&[record(1,0),record(3,0)]).unwrap();dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();let charge=b.snapshot().current;
        let mut r=record(3,0);r.pose_revision=1;
        let d=src.apply(&rt,header(2),&[Change::Upsert(r)]).unwrap();dst.accept_delta(&rt,&d).unwrap();
        let d=src.apply(&rt,header(3),&[Change::Remove(record(1,0).id),Change::Upsert(record(2,0))]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        let mut h=header(3);h.camera.position[0]=1.0;
        let d=src.apply(&rt,h,&[]).unwrap();dst.accept_delta(&rt,&d).unwrap();assert_eq!(dst.header(&rt).unwrap(),h);
        assert_eq!(dst.records(&rt).unwrap(),src.records());assert_eq!(b.snapshot().current,charge);
    }
    #[test] fn missed_delta_requires_fresh_baseline(){
        let b=budget();let rt=active();let mut src=SceneIndex::new(&b,4,4,2).unwrap();let mut x=Extractor::new(&b,2,4).unwrap();let mut dst=Consumer::new(&b,4,4).unwrap();
        src.seed(&rt,header(1),&[]).unwrap();let old=src.baseline(&rt,&mut x).unwrap();dst.accept_baseline(&rt,&old).unwrap();
        let a=src.apply(&rt,header(2),&[Change::Upsert(record(1,0))]).unwrap();dst.accept_delta(&rt,&a).unwrap();drop(a);
        drop(src.apply(&rt,header(3),&[]).unwrap());
        let d=src.apply(&rt,header(4),&[]).unwrap();assert_eq!(dst.accept_delta(&rt,&d),Err(Error::Gap));
        assert_eq!(dst.records(&rt),Err(Error::Gap));assert_eq!(dst.accept_baseline(&rt,&old),Err(Error::Stale));
        dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();assert_eq!(dst.records(&rt).unwrap(),src.records());
        assert_eq!(dst.accept_delta(&rt,&d),Err(Error::Stale));
    }
    #[test] fn capacity_and_foreign_stream_atomic(){
        let b=budget();let rt=active();let mut src=SceneIndex::new(&b,4,4,2).unwrap();let mut other=SceneIndex::new(&b,4,4,2).unwrap();let mut x=Extractor::new(&b,2,4).unwrap();let mut dst=Consumer::new(&b,1,4).unwrap();
        src.seed(&rt,header(1),&[record(1,0)]).unwrap();dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();
        other.seed(&rt,header(1),&[]).unwrap();assert_eq!(dst.accept_baseline(&rt,&other.baseline(&rt,&mut x).unwrap()),Err(Error::Foreign));
        let d=src.apply(&rt,header(2),&[Change::Upsert(record(2,0))]).unwrap();assert_eq!(dst.accept_delta(&rt,&d),Err(Error::Capacity));
        assert_eq!(dst.records(&rt).unwrap(),[record(1,0)]);assert_eq!(dst.revision(&rt),Ok(1));
        dst.reset();dst.accept_baseline(&rt,&other.baseline(&rt,&mut x).unwrap()).unwrap();assert!(dst.records(&rt).unwrap().is_empty());
    }
    #[test] fn resource_revision_and_world_guard(){
        let b=budget();let mut rt=active();let mut src=SceneIndex::new(&b,4,4,2).unwrap();let mut x=Extractor::new(&b,2,4).unwrap();let mut dst=Consumer::new(&b,4,4).unwrap();
        let mut r=record(1,0);r.presence.prepared=false;r.presence.drawable=false;
        src.seed(&rt,header(1),&[r]).unwrap();dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();
        let q=dst.request(&rt,r.id,AssetRole::Mesh).unwrap();let key=q.key();
        let d=src.apply(&rt,header(2),&[]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        assert_eq!(dst.accept_resource(&rt,q,key).unwrap().key,key);
        assert!(!dst.find(&rt,r.id).unwrap().unwrap().presence.drawable);assert!(dst.find(&rt,r.id).unwrap().unwrap().presence.pick_proxy);
        r.mesh=Some(AssetKey{key:key.key,revision:2});
        let d=src.apply(&rt,header(3),&[Change::Upsert(r)]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        assert_eq!(dst.accept_resource(&rt,q,key),Err(Error::Stale));
        let q=dst.request(&rt,r.id,AssetRole::Mesh).unwrap();assert_eq!(dst.accept_resource(&rt,q,key),Err(Error::Stale));
        let tx=rt.begin_world_transition().unwrap();rt.finish_world_transition(&tx).unwrap();
        assert_eq!(dst.accept_resource(&rt,q,q.key()),Err(Error::Stale));assert_eq!(dst.records(&rt),Err(Error::Stale));
        src.seed(&rt,header(0),&[r]).unwrap();dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();
        assert_eq!(dst.accept_resource(&rt,q,q.key()),Err(Error::Stale));
        rt.transition(Event::ResignActive).unwrap();assert_eq!(dst.records(&rt),Err(Error::Stale));
    }
}
