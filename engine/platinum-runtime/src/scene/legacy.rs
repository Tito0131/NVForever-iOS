//! Stage 1.6 B2: normalized legacy visual input and exact asset revision keys.
//! Pure CPU conversion. Source hooks must supply actual committed values;
//! no Bevy types, asset contents, shader interpretation or GPU readiness.
use super::{Affine,AssetKey,Bounds,Camera,Cell,Header,IdentityKind,Presence,Record,Space,VisualId,VisualKind,MAX_RECORDS,spatial::{self,SpatialError}};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),Spatial(SpatialError),InvalidSpace,InvalidIdentity,InvalidPresence,InvalidCamera,InvalidBounds,InvalidAsset,UnsupportedGeometry,Capacity,Overflow,MissingAsset}
impl From<MemError> for Error{fn from(e:MemError)->Self{Self::Memory(e)}}
impl From<SpatialError> for Error{fn from(e:SpatialError)->Self{Self::Spatial(e)}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Location{Exterior{worldspace:u32},Interior{cell:u32}}
impl Location{
    pub fn space(self)->Result<Space,Error>{
        let s=match self{Self::Exterior{worldspace}=>Space::Exterior{worldspace},Self::Interior{cell}=>Space::Interior{cell}};
        if s.valid(){Ok(s)}else{Err(Error::InvalidSpace)}
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum SourceCell{Exterior{worldspace:u32,x:i32,y:i32},Interior{cell:u32}}
impl SourceCell{
    pub fn convert(self,space:Space)->Result<Cell,Error>{
        match(self,space){
            (Self::Exterior{worldspace,x,y},Space::Exterior{worldspace:w}) if worldspace==w&&w!=0=>Ok(Cell::Exterior{x,y}),
            (Self::Interior{cell},Space::Interior{cell:c}) if cell==c&&c!=0=>Ok(Cell::Interior),
            _=>Err(Error::InvalidSpace),
        }
    }
}
/// Columns of the original local-to-legacy-world affine, including translation.
/// Source must use propagated GlobalTransform, not parent-relative Transform.
/// Preserve local vertex basis; apply world basis conversion exactly once.
pub fn game_affine(columns:[[f32;3];4])->Result<Affine,Error>{
    let a=Affine{rows:std::array::from_fn(|i|std::array::from_fn(|j|columns[j][i]))};
    Ok(spatial::legacy_world_affine(a)?)
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Perspective{
    pub world_columns:[[f32;3];4],
    pub vertical_fov_rad:f32,pub aspect:f32,pub near:f32,pub far:f32,
}
/// Legacy camera looks down local -Z with local +Y up. Reject nonrigid
/// camera axes instead of inventing an orientation. Near/far are source
/// distances, not a statement about Metal's future depth mapping.
pub fn camera(p:Perspective)->Result<Camera,Error>{
    let [right,up,back,position]=p.world_columns;
    let c=Camera{position:spatial::legacy_to_game(position)?,forward:spatial::legacy_to_game(back.map(|v|-v))?,up:spatial::legacy_to_game(up)?,
        vertical_fov_rad:p.vertical_fov_rad,aspect:p.aspect,near:p.near,far:p.far};
    let expected=[up[1]*back[2]-up[2]*back[1],up[2]*back[0]-up[0]*back[2],up[0]*back[1]-up[1]*back[0]];
    if !c.valid()||!right.iter().zip(expected).all(|(&r,e)|r.is_finite()&&(r-e).abs()<=0.001){return Err(Error::InvalidCamera);}
    Ok(c)
}
pub fn header(revision:u64,location:Location,p:Perspective)->Result<Header,Error>{
    Ok(Header{simulation_revision:revision,space:location.space()?,camera:camera(p)?})
}
/// Explicit source classification. Actor/equipment transforms alone do not
/// represent skinning, and effect emitters are not rigid mesh instances.
/// These variants retain metadata only; actual deforming payloads are later.
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Geometry{
    Rigid{center:[f32;3],half_extents:[f32;3]},
    Deformed{legacy_world_bounds:Bounds,pose_revision:u64},
    Unsupported,
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Coverage{RigidMetadata,DeformedMetadata}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Visual{
    pub id:VisualId,pub cell:SourceCell,pub kind:VisualKind,
    pub world_columns:[[f32;3];4],pub geometry:Geometry,
    /// Source-observed gameplay residency, logical visibility and draw-only
    /// flags. Do not use ViewVisibility/frustum results for these facts.
    pub presence:Presence,pub mesh:Option<AssetKey>,pub material:Option<AssetKey>,
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Converted{pub record:Record,pub coverage:Coverage}
fn outward(v:f64,lower:bool)->Result<f32,Error>{
    let x=v as f32;if !x.is_finite(){return Err(Error::InvalidBounds);}
    let x=if lower&&f64::from(x)>v{x.next_down()}else if !lower&&f64::from(x)<v{x.next_up()}else{x};
    if x.is_finite(){Ok(x)}else{Err(Error::InvalidBounds)}
}
fn local_bounds(center:[f32;3],half:[f32;3])->Result<Bounds,Error>{
    let mut min=[0.0;3];let mut max=[0.0;3];
    for i in 0..3{
        if !center[i].is_finite()||!half[i].is_finite()||half[i]<0.0{return Err(Error::InvalidBounds);}
        min[i]=outward(f64::from(center[i])-f64::from(half[i]),true)?;
        max[i]=outward(f64::from(center[i])+f64::from(half[i]),false)?;
    }Ok(Bounds{min,max})
}
pub fn convert(space:Space,v:Visual)->Result<Converted,Error>{
    if !v.id.valid(){return Err(Error::InvalidIdentity);}
    if matches!(v.kind,VisualKind::Terrain|VisualKind::Water|VisualKind::Effect)&&v.id.kind!=IdentityKind::SceneOnly{
        return Err(Error::InvalidIdentity);
    }
    if !v.presence.valid(v.id)||v.presence.prepared&&v.mesh.is_none(){return Err(Error::InvalidPresence);}
    if v.mesh.is_some_and(|k|!k.valid())||v.material.is_some_and(|k|!k.valid()){return Err(Error::InvalidAsset);}
    let cell=v.cell.convert(space)?;
    let transform=game_affine(v.world_columns)?;
    let(bounds,pose_revision,coverage)=match v.geometry{
        Geometry::Rigid{center,half_extents}=>(spatial::transform_bounds(transform,local_bounds(center,half_extents)?)?,0,Coverage::RigidMetadata),
        Geometry::Deformed{legacy_world_bounds,pose_revision}=>{
            if pose_revision==0{return Err(Error::UnsupportedGeometry);}
            (spatial::legacy_world_bounds(legacy_world_bounds)?,pose_revision,Coverage::DeformedMetadata)
        },
        Geometry::Unsupported=>return Err(Error::UnsupportedGeometry),
    };
    let record=Record{id:v.id,cell,kind:v.kind,presence:v.presence,transform,bounds,mesh:v.mesh,material:v.material,pose_revision};
    debug_assert!(record.valid(space));Ok(Converted{record,coverage})
}
/// Lossless source asset identity: adapter assigns a nonzero namespace for
/// each concrete asset type AND representation (index+generation vs UUID).
/// The full bits are retained; no hash used as identity. Asset content changes
/// under a handle require an explicit modified event, not only handle changes.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct AssetIdentity{pub namespace:u32,pub bits:u128}
#[derive(Clone,Copy)]
struct Entry{identity:AssetIdentity,key:AssetKey}
fn hash(x:u64)->u64{
    let x=x.wrapping_add(0x9e3779b97f4a7c15);let x=(x^(x>>30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x=(x^(x>>27)).wrapping_mul(0x94d049bb133111eb);x^(x>>31)
}
fn bucket(id:AssetIdentity,mask:usize)->usize{
    (hash(id.bits as u64)^hash((id.bits>>64)as u64)^hash(u64::from(id.namespace)))as usize&mask
}
/// Fixed owner-confined asset version registry, <=50% load. No payloads,
/// IO, reverse dependency index or GPU objects. Removal uses backshift;
/// re-add gets a fresh never-reused key, including same source handle.
/// Do not replace registry within a live world generation.
pub struct AssetRegistry{
    entries:Scratch<Option<Entry>>,capacity:usize,len:usize,next:u64,
    _owner:std::marker::PhantomData<std::rc::Rc<()>>,
}
impl AssetRegistry{
    pub fn new(b:&Budget,capacity:usize)->Result<Self,Error>{
        if !(1..=MAX_RECORDS).contains(&capacity){return Err(MemError::InvalidConfig.into());}
        let count=capacity.checked_mul(2).and_then(usize::checked_next_power_of_two).ok_or(Error::Overflow)?;
        Ok(Self{entries:Scratch::new(b,Class::Persistent,count,None)?,capacity,len:0,next:1,_owner:std::marker::PhantomData})
    }
    fn locate(&self,id:AssetIdentity)->Result<usize,usize>{
        let rows=self.entries.read();let mask=rows.len()-1;let start=bucket(id,mask);
        for step in 0..rows.len(){
            let i=(start+step)&mask;
            match rows[i]{Some(e) if e.identity==id=>return Ok(i),None=>return Err(i),_=>{}}
        }unreachable!("registry is at most half full")
    }
    pub fn len(&self)->usize{self.len}
    pub fn is_empty(&self)->bool{self.len==0}
    pub fn key(&self,id:AssetIdentity)->Option<AssetKey>{
        self.locate(id).ok().and_then(|p|self.entries.read()[p].map(|e|e.key))
    }
    /// Attach known source asset identity (not proof of loaded content).
    pub fn observe(&mut self,id:AssetIdentity)->Result<AssetKey,Error>{
        if id.namespace==0{return Err(Error::InvalidAsset);}
        let p=match self.locate(id){Ok(p)=>return Ok(self.entries.read()[p].expect("located").key),Err(p)=>p};
        if self.len==self.capacity{return Err(Error::Capacity);}
        let next=self.next.checked_add(1).ok_or(Error::Overflow)?;
        let key=AssetKey{key:self.next,revision:1};self.entries.write()[p]=Some(Entry{identity:id,key});
        self.next=next;self.len+=1;Ok(key)
    }
    /// Call on each observed content mutation, even when final handle is
    /// unchanged. Caller must journal every dependent visual or force baseline.
    pub fn modified(&mut self,id:AssetIdentity)->Result<AssetKey,Error>{
        let p=self.locate(id).map_err(|_|Error::MissingAsset)?;
        let e=self.entries.write()[p].as_mut().expect("located");
        let revision=e.key.revision.checked_add(1).ok_or(Error::Overflow)?;
        e.key.revision=revision;Ok(e.key)
    }
    pub fn remove(&mut self,id:AssetIdentity)->Option<AssetKey>{
        let mut hole=self.locate(id).ok()?;let rows=self.entries.write();let mask=rows.len()-1;
        let key=rows[hole].take()?.key;self.len-=1;
        let mut scan=(hole+1)&mask;
        while let Some(e)=rows[scan]{
            let home=bucket(e.identity,mask);
            if (hole.wrapping_sub(home)&mask)<(scan.wrapping_sub(home)&mask){rows[hole]=Some(e);rows[scan]=None;hole=scan;}
            scan=(scan+1)&mask;
        }Some(key)
    }
    /// Only under explicit full resynchronization. Preserve key serial.
    pub fn clear(&mut self){self.entries.write().fill(None);self.len=0;}
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::tests::{budget,record};
    fn cols()->[[f32;3];4]{[[1.0,0.0,0.0],[0.0,1.0,0.0],[0.0,0.0,1.0],[10.0,30.0,-20.0]]}
    fn space()->Space{Space::Exterior{worldspace:5}}
    fn visual()->Visual{let r=record(1,0);Visual{id:r.id,cell:SourceCell::Exterior{worldspace:5,x:-2,y:4},kind:VisualKind::Static,
        world_columns:cols(),geometry:Geometry::Rigid{center:[0.0;3],half_extents:[1.0,2.0,3.0]},presence:r.presence,mesh:r.mesh,material:r.material}}
    #[test] fn world_affine_and_camera_mapping(){
        let a=game_affine(cols()).unwrap();assert_eq!(a.rows,[[1.0,0.0,0.0,10.0],[-0.0,-0.0,-1.0,20.0],[0.0,1.0,0.0,30.0]]);
        let mut p=Perspective{world_columns:cols(),vertical_fov_rad:1.0,aspect:2.0,near:1.0,far:1000.0};
        let c=header(7,Location::Exterior{worldspace:5},p).unwrap().camera;
        assert_eq!(c.position,[10.0,20.0,30.0]);assert_eq!(c.forward,[0.0,1.0,0.0]);assert_eq!(c.up,[0.0,0.0,1.0]);
        p.world_columns[0]=[-1.0,0.0,0.0];assert_eq!(camera(p),Err(Error::InvalidCamera));
        p.world_columns=cols();p.aspect=0.0;assert_eq!(camera(p),Err(Error::InvalidCamera));
    }
    #[test] fn rigid_bounds_match_source_corners(){
        let mut v=visual();v.world_columns=[[2.0,0.3,0.0],[-0.5,1.0,1.0],[0.0,0.2,-3.0],[10.0,30.0,-20.0]];
        let q=convert(space(),v).unwrap();assert_eq!(q.coverage,Coverage::RigidMetadata);
        let mut lo=[f64::INFINITY;3];let mut hi=[f64::NEG_INFINITY;3];
        for mask in 0..8{let p:[f64;3]=std::array::from_fn(|i|[1.0,2.0,3.0][i]*if mask&(1<<i)==0{-1.0}else{1.0});
            let w:[f64;3]=std::array::from_fn(|i|f64::from(v.world_columns[3][i])+(0..3).map(|j|f64::from(v.world_columns[j][i])*p[j]).sum::<f64>());
            let g=[w[0],-w[2],w[1]];for i in 0..3{lo[i]=lo[i].min(g[i]);hi[i]=hi[i].max(g[i]);}}
        for i in 0..3{assert!(f64::from(q.record.bounds.min[i])<=lo[i]&&f64::from(q.record.bounds.max[i])>=hi[i]);}
        v.geometry=Geometry::Rigid{center:[0.0;3],half_extents:[-1.0,0.0,0.0]};assert_eq!(convert(space(),v),Err(Error::InvalidBounds));
    }
    #[test] fn exact_cell_and_space_validation(){
        let mut v=visual();v.cell=SourceCell::Exterior{worldspace:6,x:0,y:0};assert_eq!(convert(space(),v),Err(Error::InvalidSpace));
        v.cell=SourceCell::Interior{cell:7};assert_eq!(convert(Space::Interior{cell:8},v),Err(Error::InvalidSpace));
        assert_eq!(convert(Space::Interior{cell:7},v).unwrap().record.cell,Cell::Interior);
    }
    #[test] fn semantic_presence_and_missing_mesh(){
        let mut v=visual();v.presence.prepared=false;v.presence.drawable=false;v.mesh=None;
        let r=convert(space(),v).unwrap().record;assert!(r.presence.gameplay_resident&&r.presence.pick_proxy);
        v.presence.draw_only=true;assert_eq!(convert(space(),v),Err(Error::InvalidPresence));
        v.presence.gameplay_resident=false;v.presence.pick_proxy=false;assert!(convert(space(),v).is_ok());
        v.kind=VisualKind::Water;assert_eq!(convert(space(),v),Err(Error::InvalidIdentity));
        v.id=VisualId{kind:IdentityKind::SceneOnly,reference:3,incarnation:1,part:1};assert!(convert(space(),v).is_ok());
    }
    #[test] fn deforming_geometry_requires_explicit_bounds_revision(){
        let mut v=visual();v.kind=VisualKind::Actor;
        let bounds=Bounds{min:[1.0,2.0,3.0],max:[4.0,5.0,6.0]};
        v.geometry=Geometry::Deformed{legacy_world_bounds:bounds,pose_revision:9};
        let q=convert(space(),v).unwrap();assert_eq!(q.coverage,Coverage::DeformedMetadata);assert_eq!(q.record.pose_revision,9);
        assert_eq!(q.record.bounds,Bounds{min:[1.0,-6.0,2.0],max:[4.0,-3.0,5.0]});
        v.geometry=Geometry::Deformed{legacy_world_bounds:bounds,pose_revision:0};assert_eq!(convert(space(),v),Err(Error::UnsupportedGeometry));
        v.geometry=Geometry::Unsupported;assert_eq!(convert(space(),v),Err(Error::UnsupportedGeometry));
    }
    #[test] fn asset_namespaces_full_bits_revisions_and_reuse(){
        let b=budget();let mut r=AssetRegistry::new(&b,3).unwrap();let charge=b.snapshot().current;
        let a=AssetIdentity{namespace:1,bits:7};let z=AssetIdentity{namespace:2,bits:7};let w=AssetIdentity{namespace:1,bits:(1u128<<100)|7};
        let x=r.observe(a).unwrap();let y=r.observe(z).unwrap();let q=r.observe(w).unwrap();assert_ne!(x,y);assert_ne!(x,q);
        assert_eq!(r.observe(a),Ok(x));let m=r.modified(a).unwrap();assert_eq!(m.key,x.key);assert_eq!(m.revision,2);
        assert_eq!(r.modified(a).unwrap().revision,3);assert_eq!(r.key(z),Some(y));
        assert_eq!(r.observe(AssetIdentity{namespace:3,bits:7}),Err(Error::Capacity));
        assert_eq!(r.remove(a).unwrap().revision,3);assert_eq!(r.modified(a),Err(Error::MissingAsset));assert_ne!(r.observe(a).unwrap().key,x.key);
        assert_eq!(r.key(w),Some(q));r.clear();assert_eq!(r.key(w),None);assert_ne!(r.observe(w).unwrap().key,q.key);
        assert_eq!(b.snapshot().current,charge);drop(r);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn asset_registry_collision_churn(){
        let b=budget();let mut r=AssetRegistry::new(&b,8).unwrap();
        let ids:Vec<_>=(0..10000u128).map(|bits|AssetIdentity{namespace:1,bits}).filter(|&id|bucket(id,15)==15).take(8).collect();
        let keys:Vec<_>=ids.iter().map(|&id|r.observe(id).unwrap()).collect();
        let mut live=[true;8];
        for i in [3,0,6,2,7,1,5,4]{assert_eq!(r.remove(ids[i]),Some(keys[i]));live[i]=false;
            for j in 0..8{assert_eq!(r.key(ids[j]),live[j].then_some(keys[j]));}}
        for n in 0..512u128{let id=AssetIdentity{namespace:1,bits:n};let key=r.observe(id).unwrap();assert_eq!(r.remove(id),Some(key));}
    }
}
