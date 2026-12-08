//! Bounded presentation-side mirror, independent from authoritative gameplay.
//! Only accepts opaque validated baseline/delta leases from the source index.
//! No asset loading, GPU handles or mutation of gameplay presence.
use super::{Record,VisualId,AssetKey,Header,Space,MAX_RECORDS,index::{Baseline,Delta,Change,MAX_CHANGES},spatial::{View,SpatialError}};
use super::super::{Runtime,WorkTicket,memory::{Budget,Class,Error as MemError,typed::Scratch}};
use super::edits::{self,Edit};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),Spatial(SpatialError),Stale,Gap,Foreign,Capacity,InvalidDelta,Unseeded,MissingAsset,Overflow}
impl From<MemError> for Error{fn from(v:MemError)->Self{Self::Memory(v)}}
impl From<SpatialError> for Error{fn from(v:SpatialError)->Self{Self::Spatial(v)}}
#[derive(Clone,Copy)]
struct State{ticket:WorkTicket,stream:u64,revision:u64,attachment:u64,header:Header,view:View}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum AssetRole{Mesh,Material}
impl AssetRole{fn column(self)->usize{match self{Self::Mesh=>0,Self::Material=>1}}}
/// Exact content request in one consumer attachment, resource lifetime and runtime generation.
/// Camera/pose changes do not invalidate unchanged content identities.
/// Same key+revision MUST denote identical content; no GPU readiness implied.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct ResourceRequest{ticket:WorkTicket,stream:u64,consumer:u64,attachment:u64,lifetime:u64,owner:VisualId,role:AssetRole,key:AssetKey}
impl ResourceRequest{pub fn key(self)->AssetKey{self.key}pub fn role(self)->AssetRole{self.role}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Binding{pub owner:VisualId,pub role:AssetRole,pub key:AssetKey,request:ResourceRequest}
static NEXT_CONSUMER:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(1);
pub struct Consumer{
    current:Scratch<Record>,lifetimes:Scratch<[u64;2]>,positions:Scratch<Edit>,len:usize,state:Option<State>,gap:Option<u64>,identity:u64,attachment_serial:u64,
    _owner:std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Consumer{
    pub fn new(b:&Budget,capacity:usize,max_changes:usize)->Result<Self,Error>{
        if !(1..=MAX_RECORDS).contains(&capacity)||!(1..=MAX_CHANGES).contains(&max_changes){return Err(MemError::InvalidConfig.into());}
        let identity=NEXT_CONSUMER.try_update(std::sync::atomic::Ordering::Relaxed,std::sync::atomic::Ordering::Relaxed,|n|n.checked_add(1)).map_err(|_|Error::Overflow)?;
        Ok(Self{current:Scratch::new(b,Class::Persistent,capacity,Record::EMPTY)?,
            lifetimes:Scratch::new(b,Class::Persistent,capacity,[0;2])?,
            positions:Scratch::new(b,Class::Frame,max_changes,Edit::EMPTY)?,len:0,state:None,gap:None,identity,attachment_serial:0,_owner:std::marker::PhantomData})
    }
    /// Explicit stream detach. No allocation or clearing; stale data hidden.
    pub fn reset(&mut self){self.state=None;self.len=0;self.gap=None;}
    fn live(&self,rt:&Runtime)->Result<State,Error>{
        let s=self.state.ok_or(Error::Unseeded)?;
        if !rt.accepts(s.ticket){return Err(Error::Stale);}
        if self.gap.is_some(){return Err(Error::Gap);}Ok(s)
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
            if b.revision()<s.revision||self.gap.is_some_and(|minimum|b.revision()<minimum){return Err(Error::Stale);}
            // Identical opaque baseline is idempotent, keeps valid requests.
            if b.revision()==s.revision&&self.gap.is_none(){return Ok(());}
        }
        let rows=snapshot.records();if rows.len()>self.current.read().len(){return Err(Error::Capacity);}
        let header=snapshot.header();let view=View::new(header.camera)?;
        let attachment=self.attachment_serial.checked_add(1).ok_or(Error::Overflow)?;
        self.current.write()[..rows.len()].copy_from_slice(rows);
        self.lifetimes.write()[..rows.len()].fill([b.revision();2]);self.len=rows.len();
        self.attachment_serial=attachment;
        self.state=Some(State{ticket,stream:b.stream(),revision:b.revision(),attachment,header,view});self.gap=None;Ok(())
    }
    /// Trusted source has already validated records. Validate consumer-specific
    /// capacity, membership and revisions before writes. No heap growth.
    pub fn accept_delta(&mut self,rt:&Runtime,d:&Delta)->Result<(),Error>{
        let old=self.state.ok_or(Error::Unseeded)?;
        if !rt.accepts(old.ticket)||!d.is_current(rt){return Err(Error::Stale);}
        if d.stream()!=old.stream{return Err(Error::Foreign);}
        if let Some(minimum)=self.gap{self.gap=Some(minimum.max(d.revision()));return Err(Error::Gap);}
        if d.base_revision()<old.revision{return Err(Error::Stale);}
        if !d.follows(rt,old.stream,old.revision){self.gap=Some(d.revision());return Err(Error::Gap);}
        let h=d.header();
        if old.header.space!=h.space||h.simulation_revision<old.header.simulation_revision{return Err(Error::InvalidDelta);}
        let view=if h.camera==old.header.camera{old.view}else{View::new(h.camera)?};
        let changes=d.changes();if changes.len()>self.positions.read().len(){return Err(Error::Capacity);}
        let current=&self.current.read()[..self.len];let(mut added,mut removed)=(0usize,0usize);
        for(i,c)in changes.iter().enumerate(){
            let found=current.binary_search_by_key(&c.id(),|r|r.id);
            self.positions.write()[i]=Edit::from_lookup(found,removed);
            match (c,found){
                (Change::Upsert(_),Ok(_))=>{},
                (Change::Upsert(_),Err(_))=>added+=1,
                (Change::Remove(_),Ok(_))=>removed+=1,
                (Change::Remove(_),Err(_))=>return Err(Error::InvalidDelta),
            }
        }
        let len=self.len.checked_sub(removed).and_then(|n|n.checked_add(added)).ok_or(Error::Capacity)?;
        if len>self.current.read().len(){return Err(Error::Capacity);}
        let plan=&self.positions.read()[..changes.len()];
        // Stamp only changed resource roles; pose, camera and presence-only
        // changes retain their lifetimes. New membership gets fresh stamps.
        // Keep the original record array intact while editing sidecar columns.
        let revision=d.revision();
        edits::apply_fields(self.lifetimes.write(),self.len,len,removed,changes,plan,|r,pos,stamp|{
            match (pos,stamp){
                (Some(p),Some(mut old))=>{
                    if current[p].mesh!=r.mesh{old[0]=revision;}
                    if current[p].material!=r.material{old[1]=revision;}
                    old
                },
                _=>[revision;2],
            }
        });
        edits::apply(self.current.write(),self.len,len,removed,changes,plan);
        self.len=len;self.state=Some(State{header:h,view,revision:d.revision(),..old});Ok(())
    }
    pub fn space(&self,rt:&Runtime)->Result<Space,Error>{Ok(self.live(rt)?.header.space)}
    fn asset(r:&Record,role:AssetRole)->Option<AssetKey>{match role{AssetRole::Mesh=>r.mesh,AssetRole::Material=>r.material}}
    pub fn request(&self,rt:&Runtime,owner:VisualId,role:AssetRole)->Result<ResourceRequest,Error>{
        let s=self.live(rt)?;
        let pos=self.current.read()[..self.len].binary_search_by_key(&owner,|r|r.id).map_err(|_|Error::MissingAsset)?;
        let key=Self::asset(&self.current.read()[pos],role).ok_or(Error::MissingAsset)?;
        Ok(ResourceRequest{ticket:s.ticket,stream:s.stream,consumer:self.identity,attachment:s.attachment,
            lifetime:self.lifetimes.read()[pos][role.column()],owner,role,key})
    }
    fn check_resource(&self,rt:&Runtime,request:ResourceRequest,completed:AssetKey)->Result<(),Error>{
        let s=self.live(rt)?;
        if request.ticket!=s.ticket||request.stream!=s.stream||request.consumer!=self.identity||
            request.attachment!=s.attachment||request.key!=completed{return Err(Error::Stale);}
        let pos=self.current.read()[..self.len].binary_search_by_key(&request.owner,|r|r.id).map_err(|_|Error::Stale)?;
        if self.lifetimes.read()[pos][request.role.column()]!=request.lifetime||
            Self::asset(&self.current.read()[pos],request.role)!=Some(completed){return Err(Error::Stale);}
        Ok(())
    }
    /// Caller supplies the actual validated completed content key. Candidate
    /// is an idempotent value, not an owning GPU/asset handle or one-shot token.
    /// Revalidate at final binding if scene processing intervened.
    pub fn accept_resource(&self,rt:&Runtime,request:ResourceRequest,completed:AssetKey)->Result<Binding,Error>{
        self.check_resource(rt,request,completed)?;
        Ok(Binding{owner:request.owner,role:request.role,key:completed,request})
    }
    pub fn validate_binding(&self,rt:&Runtime,binding:&Binding)->Result<(),Error>{
        if binding.owner!=binding.request.owner||binding.role!=binding.request.role||binding.key!=binding.request.key{return Err(Error::Stale);}
        self.check_resource(rt,binding.request,binding.key)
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
        let a=src.apply(&rt,header(2),&[Change::Upsert(record(1,0))]).unwrap();dst.accept_delta(&rt,&a).unwrap();drop(a);drop(old);
        let old=src.baseline(&rt,&mut x).unwrap();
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
    #[test] fn resource_lifetime_role_aba_and_binding_recheck(){
        let b=budget();let rt=active();let mut src=SceneIndex::new(&b,8,8,2).unwrap();let mut x=Extractor::new(&b,2,8).unwrap();let mut dst=Consumer::new(&b,8,8).unwrap();
        let mut r=record(2,0);r.material=Some(AssetKey{key:9,revision:1});
        let other=record(4,0);src.seed(&rt,header(1),&[r,other]).unwrap();
        dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();let charge=b.snapshot().current;
        let mesh=dst.request(&rt,r.id,AssetRole::Mesh).unwrap();let mat=dst.request(&rt,r.id,AssetRole::Material).unwrap();
        let other_q=dst.request(&rt,other.id,AssetRole::Mesh).unwrap();
        let binding=dst.accept_resource(&rt,mesh,mesh.key()).unwrap();
        let mut update=r;update.pose_revision=7;update.mesh=Some(AssetKey{key:mesh.key().key,revision:2});
        let d=src.apply(&rt,header(2),&[Change::Upsert(record(1,0)),Change::Upsert(update)]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        assert_eq!(dst.validate_binding(&rt,&binding),Err(Error::Stale));
        assert!(dst.accept_resource(&rt,mat,mat.key()).is_ok());assert!(dst.accept_resource(&rt,other_q,other_q.key()).is_ok());
        let d=src.apply(&rt,header(3),&[Change::Remove(record(1,0).id),Change::Upsert(r)]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        assert_eq!(dst.accept_resource(&rt,mesh,mesh.key()),Err(Error::Stale));assert!(dst.accept_resource(&rt,mat,mat.key()).is_ok());
        let q=dst.request(&rt,r.id,AssetRole::Mesh).unwrap();
        let d=src.apply(&rt,header(4),&[Change::Remove(r.id)]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        let d=src.apply(&rt,header(5),&[Change::Upsert(r)]).unwrap();dst.accept_delta(&rt,&d).unwrap();drop(d);
        assert_eq!(dst.accept_resource(&rt,q,q.key()),Err(Error::Stale));assert_eq!(dst.accept_resource(&rt,mat,mat.key()),Err(Error::Stale));
        assert!(dst.accept_resource(&rt,other_q,other_q.key()).is_ok());assert_eq!(dst.records(&rt).unwrap(),src.records());assert_eq!(b.snapshot().current,charge);
    }
    #[test] fn consumer_attachment_and_foreign_completion(){
        let b=budget();let rt=active();let mut src=SceneIndex::new(&b,4,4,2).unwrap();let mut x=Extractor::new(&b,2,4).unwrap();
        let(mut a,mut z)=(Consumer::new(&b,4,4).unwrap(),Consumer::new(&b,4,4).unwrap());
        let r=record(1,0);src.seed(&rt,header(1),&[r]).unwrap();let baseline=src.baseline(&rt,&mut x).unwrap();
        a.accept_baseline(&rt,&baseline).unwrap();z.accept_baseline(&rt,&baseline).unwrap();let q=a.request(&rt,r.id,AssetRole::Mesh).unwrap();
        assert_eq!(z.accept_resource(&rt,q,q.key()),Err(Error::Stale));
        a.accept_baseline(&rt,&baseline).unwrap();assert!(a.accept_resource(&rt,q,q.key()).is_ok());
        a.reset();a.accept_baseline(&rt,&baseline).unwrap();assert_eq!(a.accept_resource(&rt,q,q.key()),Err(Error::Stale));
        let q=a.request(&rt,r.id,AssetRole::Mesh).unwrap();drop(baseline);
        src.seed(&rt,header(2),&[r]).unwrap();a.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();
        assert_eq!(a.accept_resource(&rt,q,q.key()),Err(Error::Stale));
    }
    #[test] fn gap_high_watermark_advances_while_blocked(){
        let b=budget();let rt=active();let mut src=SceneIndex::new(&b,4,4,2).unwrap();let mut x=Extractor::new(&b,2,4).unwrap();let mut dst=Consumer::new(&b,4,4).unwrap();
        src.seed(&rt,header(1),&[]).unwrap();dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();
        drop(src.apply(&rt,header(2),&[]).unwrap());let d=src.apply(&rt,header(3),&[]).unwrap();
        assert_eq!(dst.accept_delta(&rt,&d),Err(Error::Gap));drop(d);
        let old=src.baseline(&rt,&mut x).unwrap();let d=src.apply(&rt,header(4),&[]).unwrap();
        assert_eq!(dst.accept_delta(&rt,&d),Err(Error::Gap));assert_eq!(dst.accept_baseline(&rt,&old),Err(Error::Stale));
        dst.accept_baseline(&rt,&src.baseline(&rt,&mut x).unwrap()).unwrap();assert_eq!(dst.revision(&rt),Ok(4));
    }
}
