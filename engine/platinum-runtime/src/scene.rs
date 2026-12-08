//! Stage 1.5 A: neutral immutable scene contract, bounded owner extraction.
//! No gameplay mutation, asset IO, GPU handles, visibility culling or clock advancement.
//! Source adapter must observe one committed simulation/visual sync boundary.
use super::{Runtime,WorkTicket,memory::{Budget,Error as MemError,frame::{FrameRing,PrefixLease}}};
pub mod index;
pub mod jobs;
pub mod spatial;
pub mod consumer;
pub mod integration;
pub mod discovery;
pub mod legacy;
pub mod reconcile;
pub mod asset_changes;
pub mod dependencies;
pub mod candidates;
pub mod sparse;
pub mod staging;
mod edits;
pub const SCHEMA_VERSION:u32=1;
/// Fixture safety ceiling, not a production scene capacity or memory target.
pub const MAX_RECORDS:usize=65536;

#[derive(Clone,Copy,Debug,Eq,PartialEq,Ord,PartialOrd)]
#[repr(u8)]
pub enum IdentityKind{Placed=1,Created=2,Player=3,SceneOnly=4}
/// Logical game FormID for placed/created references; incarnation is adapter
/// assigned for reuse, part distinguishes visual pieces of the same reference.
/// SceneOnly uses a separate nonzero local ID, never a gameplay FormID.
#[derive(Clone,Copy,Debug,Eq,PartialEq,Ord,PartialOrd)]
pub struct VisualId{pub kind:IdentityKind,pub reference:u32,pub incarnation:u32,pub part:u32}
impl VisualId{
    fn valid(self)->bool{
        self.reference!=0&&match self.kind{
            IdentityKind::Placed=>self.incarnation==0,
            IdentityKind::Created|IdentityKind::SceneOnly=>self.incarnation!=0,
            IdentityKind::Player=>self.incarnation==0,
        }
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Space{Exterior{worldspace:u32},Interior{cell:u32}}
impl Space{fn valid(self)->bool{match self{Self::Exterior{worldspace}=>worldspace!=0,Self::Interior{cell}=>cell!=0}}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Cell{Exterior{x:i32,y:i32},Interior}
impl Cell{fn matches(self,space:Space)->bool{matches!((self,space),(Self::Exterior{..},Space::Exterior{..})|(Self::Interior,Space::Interior{..}))}}
/// Opaque adapter-managed content identity, not GPU or legacy entity handle.
/// Revision must change when content changes under the same key.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct AssetKey{pub key:u64,pub revision:u32}
impl AssetKey{fn valid(self)->bool{self.key!=0&&self.revision!=0}}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Bounds{pub min:[f32;3],pub max:[f32;3]}
impl Bounds{fn valid(self)->bool{(0..3).all(|i|self.min[i].is_finite()&&self.max[i].is_finite()&&self.min[i]<=self.max[i])}}
/// Explicit row-major local-to-game affine transform, translation in final
/// column; source adapter converts from legacy coordinates. No GPU convention.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Affine{pub rows:[[f32;4];3]}
impl Affine{
    pub const IDENTITY:Self=Self{rows:[[1.0,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]]};
    fn valid(self)->bool{self.rows.iter().flatten().all(|v|v.is_finite())}
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Camera{
    pub position:[f32;3],pub forward:[f32;3],pub up:[f32;3],
    pub vertical_fov_rad:f32,pub aspect:f32,pub near:f32,pub far:f32,
}
impl Camera{
    fn valid(self)->bool{
        let dot=|a:[f32;3],b:[f32;3]|a.iter().zip(b).map(|(&x,y)|x*y).sum::<f32>();
        self.position.iter().chain(&self.forward).chain(&self.up).all(|v|v.is_finite())&&
        self.vertical_fov_rad.is_finite()&&self.vertical_fov_rad>0.0&&self.vertical_fov_rad<std::f32::consts::PI&&
        self.aspect.is_finite()&&self.aspect>0.0&&self.near.is_finite()&&self.far.is_finite()&&self.near>0.0&&self.far>self.near&&
        (dot(self.forward,self.forward)-1.0).abs()<=0.001&&(dot(self.up,self.up)-1.0).abs()<=0.001&&dot(self.forward,self.up).abs()<=0.001
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum VisualKind{Static,Actor,Dynamic,Terrain,Water,Effect}
/// Independent semantic states, never derived from GPU frustum/occlusion/LOD.
/// pick_proxy denotes source-defined candidate only; reach, LOS and collision
/// are evaluated by authoritative gameplay. Render bounds are not hit volumes.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Presence{
    pub gameplay_resident:bool,pub logical_visible:bool,pub draw_only:bool,
    pub prepared:bool,pub drawable:bool,pub pick_proxy:bool,
}
impl Presence{
    fn valid(self,id:VisualId)->bool{
        (!self.drawable||self.prepared)&&
        (!self.draw_only||(!self.gameplay_resident&&!self.pick_proxy))&&
        (id.kind!=IdentityKind::SceneOnly||(!self.gameplay_resident&&!self.pick_proxy))&&
        (!self.pick_proxy||(self.gameplay_resident&&self.logical_visible&&!self.draw_only))
    }
}
/// Fixed plain CPU record. World-space visual AABB is supplied by source.
/// Asset None is a valid unavailable visual, not a gameplay disappearance.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Record{
    pub id:VisualId,pub cell:Cell,pub kind:VisualKind,pub presence:Presence,
    pub transform:Affine,pub bounds:Bounds,pub mesh:Option<AssetKey>,pub material:Option<AssetKey>,
    pub pose_revision:u64,
}
impl Record{
    fn valid(self,space:Space)->bool{
        self.id.valid()&&self.cell.matches(space)&&self.presence.valid(self.id)&&self.transform.valid()&&self.bounds.valid()&&
        self.mesh.is_none_or(AssetKey::valid)&&self.material.is_none_or(AssetKey::valid)&&
        (!self.presence.prepared||self.mesh.is_some())
    }
    const EMPTY:Self=Self{id:VisualId{kind:IdentityKind::SceneOnly,reference:0,incarnation:0,part:0},cell:Cell::Interior,kind:VisualKind::Static,
        presence:Presence{gameplay_resident:false,logical_visible:false,draw_only:false,prepared:false,drawable:false,pick_proxy:false},
        transform:Affine::IDENTITY,bounds:Bounds{min:[0.0;3],max:[0.0;3]},mesh:None,material:None,pose_revision:0};
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Header{
    pub simulation_revision:u64,pub space:Space,pub camera:Camera,
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),Blocked,InvalidHeader,InvalidRecord{index:usize},Unordered{index:usize},RevisionRegression}
impl From<MemError> for Error{fn from(e:MemError)->Self{Self::Memory(e)}}
/// Owner confined ring, no global ECS/world clone. Retain through consumer drain.
/// A single successful publication is one coherent committed view. Ordered input
/// is a Phase A contract; source-side stable index and change tracking follow.
pub struct Extractor{
    ring:FrameRing<Record>,capacity:usize,last:Option<(WorkTicket,u64)>,
}
#[derive(Clone)]
pub struct Snapshot{
    data:PrefixLease<Record>,header:Header,ticket:WorkTicket,
}
impl Extractor{
    pub fn new(budget:&Budget,slots:usize,capacity:usize)->Result<Self,Error>{
        if !(1..=MAX_RECORDS).contains(&capacity){return Err(MemError::InvalidConfig.into());}
        Ok(Self{ring:FrameRing::new(budget,slots,capacity,Record::EMPTY)?,capacity,last:None})
    }
    pub fn capacity(&self)->usize{self.capacity}
    pub fn available(&self)->usize{self.ring.available()}
    /// Single bounded traversal, no sorting, allocations, locks or tail clearing.
    /// Iterator must yield exactly count records, sorted by unique VisualId.
    /// Caller supplies actual committed simulation revision, not render frame ID.
    /// Same revision permitted (camera-only changes); regressions within ticket
    /// rejected. On any failure previous immutable snapshots remain unchanged.
    pub fn extract(&mut self,runtime:&Runtime,header:Header,count:usize,records:impl IntoIterator<Item=Record>)->Result<Snapshot,Error>{
        let ticket=runtime.admit_work().ok_or(Error::Blocked)?;
        if !header.space.valid()||!header.camera.valid(){return Err(Error::InvalidHeader);}
        if self.last.is_some_and(|(old,rev)|old==ticket&&header.simulation_revision<rev){return Err(Error::RevisionRegression);}
        let data=self.ring.try_publish_prefix::<Error>(runtime,count,|dest|{
            let mut iter=records.into_iter();let mut previous=None;
            for (index,slot) in dest.iter_mut().enumerate(){
                let record=iter.next().ok_or(Error::InvalidRecord{index})?;
                if !record.valid(header.space){return Err(Error::InvalidRecord{index});}
                if previous.is_some_and(|id|id>=record.id){return Err(Error::Unordered{index});}
                previous=Some(record.id);*slot=record;
            }
            if iter.next().is_some(){return Err(Error::InvalidRecord{index:count});}
            Ok(())
        })?;
        self.last=Some((ticket,header.simulation_revision));
        Ok(Snapshot{data,header,ticket})
    }
    /// Only the private, validated SceneIndex may use this path. Its records
    /// were validated on seed/upsert and cannot be mutated outside its owner.
    /// Preserve admission, revision and capacity checks; bulk copy once.
    fn extract_validated(&mut self,runtime:&Runtime,header:Header,records:&[Record])->Result<Snapshot,Error>{
        let ticket=runtime.admit_work().ok_or(Error::Blocked)?;
        if !header.space.valid()||!header.camera.valid(){return Err(Error::InvalidHeader);}
        if self.last.is_some_and(|(old,rev)|old==ticket&&header.simulation_revision<rev){return Err(Error::RevisionRegression);}
        let data=self.ring.try_publish_prefix::<Error>(runtime,records.len(),|dest|{dest.copy_from_slice(records);Ok(())})?;
        self.last=Some((ticket,header.simulation_revision));
        Ok(Snapshot{data,header,ticket})
    }
}
impl Snapshot{
    pub fn schema_version(&self)->u32{SCHEMA_VERSION}
    pub fn sequence(&self)->u64{self.data.sequence()}
    pub fn header(&self)->Header{self.header}
    pub fn is_current(&self,runtime:&Runtime)->bool{runtime.accepts(self.ticket)}
    /// Reading old data is memory-safe; consumer admission must check ticket.
    pub fn records(&self)->&[Record]{self.data.read()}
    pub fn find(&self,id:VisualId)->Option<&Record>{self.records().binary_search_by_key(&id,|r|r.id).ok().map(|i|&self.records()[i])}
}

#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Event,memory::{Limits,CLASS_COUNT}};
    pub(super) fn budget()->Budget{Budget::new(Limits{total:16*1024*1024,classes:[16*1024*1024;CLASS_COUNT]}).unwrap()}
    pub(super) fn active()->Runtime{let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r}
    pub(super) fn header(rev:u64)->Header{Header{simulation_revision:rev,space:Space::Exterior{worldspace:1},camera:Camera{position:[0.0;3],forward:[0.0,1.0,0.0],up:[0.0,0.0,1.0],vertical_fov_rad:1.0,aspect:2.0,near:1.0,far:10000.0}}}
    pub(super) fn record(id:u32,part:u32)->Record{Record{id:VisualId{kind:IdentityKind::Placed,reference:id,incarnation:0,part},cell:Cell::Exterior{x:-2,y:3},kind:VisualKind::Static,presence:Presence{gameplay_resident:true,logical_visible:true,draw_only:false,prepared:true,drawable:true,pick_proxy:true},transform:Affine::IDENTITY,bounds:Bounds{min:[-1.0;3],max:[1.0;3]},mesh:Some(AssetKey{key:1,revision:1}),material:None,pose_revision:0}}
    #[test] fn ordered_parts_and_zero_copy_lookup(){
        let b=budget();let rt=active();let mut x=Extractor::new(&b,2,8).unwrap();
        let r=[record(1,0),record(1,1),record(2,0)];let s=x.extract(&rt,header(1),3,r).unwrap();
        assert_eq!(s.records(),&r);assert_eq!(s.find(r[1].id),Some(&r[1]));assert_eq!(s.schema_version(),1);
        let clone=s.clone();assert_eq!(clone.records().as_ptr(),s.records().as_ptr());assert!(s.is_current(&rt));
    }
    #[test] fn shrinking_and_empty_prefix_preserve_old_lease(){
        let b=budget();let rt=active();let mut x=Extractor::new(&b,2,8).unwrap();let charge=b.snapshot().current;
        let a=x.extract(&rt,header(1),3,[record(1,0),record(2,0),record(3,0)]).unwrap();
        let s=x.extract(&rt,header(2),1,[record(4,0)]).unwrap();assert_eq!(s.records().len(),1);
        assert!(matches!(x.extract(&rt,header(3),0,[]),Err(Error::Memory(MemError::Full))));drop(a);
        let empty=x.extract(&rt,header(3),0,[]).unwrap();assert!(empty.records().is_empty());assert_eq!(s.records(),[record(4,0)]);
        assert_eq!(b.snapshot().current,charge);drop(x);assert!(b.snapshot().current>0);drop(s);drop(empty);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn invalid_transaction_and_sequence(){
        let b=budget();let rt=active();let mut x=Extractor::new(&b,2,2).unwrap();
        let s=x.extract(&rt,header(3),1,[record(1,0)]).unwrap();
        assert!(matches!(x.extract(&rt,header(4),2,[record(2,0),record(2,0)]),Err(Error::Unordered{index:1})));
        assert!(matches!(x.extract(&rt,header(4),2,[record(3,0),record(2,0)]),Err(Error::Unordered{index:1})));
        assert!(matches!(x.extract(&rt,header(4),2,[record(2,0)]),Err(Error::InvalidRecord{index:1})));
        assert!(matches!(x.extract(&rt,header(4),1,[record(2,0),record(3,0)]),Err(Error::InvalidRecord{index:1})));
        assert!(matches!(x.extract(&rt,header(4),3,[]),Err(Error::Memory(MemError::Full))));
        assert!(matches!(x.extract(&rt,header(2),0,[]),Err(Error::RevisionRegression)));
        let t=x.extract(&rt,header(3),1,[record(4,0)]).unwrap();assert_eq!(t.sequence(),2);assert_eq!(s.records(),[record(1,0)]);
    }
    #[test] fn residency_distinctions(){
        let b=budget();let rt=active();let mut x=Extractor::new(&b,2,4).unwrap();let mut r=record(1,0);
        r.presence.prepared=false;r.presence.drawable=false;r.mesh=None;
        let s=x.extract(&rt,header(1),1,[r]).unwrap();assert!(s.records()[0].presence.pick_proxy);drop(s);
        r.presence.draw_only=true;assert!(matches!(x.extract(&rt,header(2),1,[r]),Err(Error::InvalidRecord{index:0})));
        r.presence.gameplay_resident=false;r.presence.pick_proxy=false;r.presence.prepared=true;r.presence.drawable=true;r.mesh=Some(AssetKey{key:1,revision:1});
        assert!(x.extract(&rt,header(2),1,[r]).is_ok());
        r.presence.prepared=false;assert!(matches!(x.extract(&rt,header(2),1,[r]),Err(Error::InvalidRecord{index:0})));
    }
    #[test] fn rejects_nonfinite_bounds_camera_and_wrong_space(){
        let b=budget();let rt=active();let mut x=Extractor::new(&b,2,4).unwrap();let mut r=record(1,0);
        r.bounds.max[0]=f32::NAN;assert!(matches!(x.extract(&rt,header(1),1,[r]),Err(Error::InvalidRecord{index:0})));
        r=record(1,0);r.transform.rows[0][0]=f32::INFINITY;assert!(matches!(x.extract(&rt,header(1),1,[r]),Err(Error::InvalidRecord{index:0})));
        let mut h=header(1);h.camera.up=h.camera.forward;assert!(matches!(x.extract(&rt,h,0,[]),Err(Error::InvalidHeader)));
        h=header(1);h.space=Space::Interior{cell:5};assert!(matches!(x.extract(&rt,h,1,[record(1,0)]),Err(Error::InvalidRecord{index:0})));
        r=record(1,0);r.cell=Cell::Interior;assert!(x.extract(&rt,h,1,[r]).is_ok());
    }
    #[test] fn lifecycle_and_world_invalidation(){
        let b=budget();let mut rt=active();let mut x=Extractor::new(&b,2,4).unwrap();
        let s=x.extract(&rt,header(9),1,[record(1,0)]).unwrap();
        let tx=rt.begin_world_transition().unwrap();assert!(!s.is_current(&rt));assert!(matches!(x.extract(&rt,header(0),0,[]),Err(Error::Blocked)));
        rt.finish_world_transition(&tx).unwrap();let t=x.extract(&rt,header(0),0,[]).unwrap();assert!(t.is_current(&rt));assert!(!s.is_current(&rt));
        rt.transition(Event::ResignActive).unwrap();assert!(!t.is_current(&rt));assert!(matches!(x.extract(&rt,header(1),0,[]),Err(Error::Blocked)));
    }
    #[test] fn created_incarnation_and_visual_namespace(){
        let b=budget();let rt=active();let mut x=Extractor::new(&b,2,4).unwrap();let mut r=record(1,0);
        r.id.kind=IdentityKind::Created;assert!(matches!(x.extract(&rt,header(1),1,[r]),Err(Error::InvalidRecord{index:0})));
        r.id.incarnation=1;let mut next=r;next.id.incarnation=2;
        assert!(x.extract(&rt,header(1),2,[r,next]).is_ok());
        r.id.kind=IdentityKind::SceneOnly;assert!(matches!(x.extract(&rt,header(1),1,[r]),Err(Error::InvalidRecord{index:0})));
    }
}
