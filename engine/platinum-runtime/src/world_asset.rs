//! Phase 3 preparation: lossless, bounded static triangle payload contract.
//! No asset IO, Bevy dependency, gameplay mutation, Metal handle or render takeover.
//! The caller supplies the admitted loader arrays and authoritative revision.
//! Deliberately rejects unsupported/missing attributes rather than fabricating them.
use super::{memory::{self,Budget,Class,typed::{Buffer,ReadLease,Scratch}},scene::{AssetKey,Bounds}};

pub const SCHEMA_VERSION:u32=1;
/// Explicit little-endian ABI: position3, normal3, tangent4, uv2, color4 f32.
/// 64 bytes; not a Rust struct layout. A later measured compact format is separate.
pub const VERTEX_STRIDE:usize=64;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum IndexFormat{U16,U32}
impl IndexFormat{pub fn bytes(self)->usize{match self{Self::U16=>2,Self::U32=>4}}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{InvalidKey,Empty,AttributeCount,NonFinite,InvalidIndex,InvalidTriangles,Overflow,Capacity,Memory(memory::Error)}
impl From<memory::Error> for Error{fn from(e:memory::Error)->Self{Self::Memory(e)}}
pub struct StaticTriangles<'a>{
    pub positions:&'a [[f32;3]],pub normals:&'a [[f32;3]],pub tangents:&'a [[f32;4]],
    pub uv0:&'a [[f32;2]],pub colors:&'a [[f32;4]],pub indices:&'a [u32],
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Layout{
    pub key:AssetKey,pub vertex_count:u32,pub index_count:u32,pub index_format:IndexFormat,
    pub index_offset:usize,pub total_bytes:usize,pub bounds:Bounds,
}
/// Owning immutable byte lease: accounting lives until the last consumer drops it.
#[derive(Clone)]
pub struct PreparedMesh{layout:Layout,bytes:ReadLease<u8>}
impl PreparedMesh{
    pub fn layout(&self)->Layout{self.layout}
    pub fn bytes(&self)->&[u8]{self.bytes.read()}
    pub fn vertices(&self)->&[u8]{&self.bytes()[..self.layout.index_offset]}
    pub fn indices(&self)->&[u8]{&self.bytes()[self.layout.index_offset..]}
    pub fn reserved_bytes(&self)->usize{self.bytes.reserved_bytes()}
}
fn finite<const N:usize>(v:&[[f32;N]])->bool{v.iter().flatten().all(|x|x.is_finite())}
/// Validate lengths, indices and finiteness before any allocation. No topology
/// changes, vertex welding, winding conversion or coordinate transform here.
fn inspect_geometry(key:AssetKey,positions:&[[f32;3]],indices:&[u32],limit:usize)->Result<Layout,Error>{
    if key.key==0||key.revision==0{return Err(Error::InvalidKey);}
    let n=positions.len();let count=indices.len();
    if n==0||count==0{return Err(Error::Empty);}
    if count%3!=0{return Err(Error::InvalidTriangles);}
    let vertex_count=u32::try_from(n).map_err(|_|Error::Overflow)?;
    let index_count=u32::try_from(count).map_err(|_|Error::Overflow)?;
    let index_offset=n.checked_mul(VERTEX_STRIDE).ok_or(Error::Overflow)?;
    // Reject obviously oversized input before walking its arrays.
    let minimum=index_offset.checked_add(count.checked_mul(2).ok_or(Error::Overflow)?).ok_or(Error::Overflow)?;
    let limit=limit.min(memory::MAX_ARENA_BYTES);
    if minimum>limit{return Err(Error::Capacity);}
    let mut max_index=0;
    for &i in indices{if i>=vertex_count{return Err(Error::InvalidIndex);}max_index=max_index.max(i);}
    let index_format=if max_index<=u16::MAX as u32{IndexFormat::U16}else{IndexFormat::U32};
    let total_bytes=index_offset.checked_add(count.checked_mul(index_format.bytes()).ok_or(Error::Overflow)?).ok_or(Error::Overflow)?;
    if total_bytes>limit{return Err(Error::Capacity);}
    if !finite(positions){return Err(Error::NonFinite);}
    let mut bounds=Bounds{min:positions[0],max:positions[0]};
    for p in positions{for (i,&value) in p.iter().enumerate(){bounds.min[i]=bounds.min[i].min(value);bounds.max[i]=bounds.max[i].max(value);}}
    Ok(Layout{key,vertex_count,index_count,index_format,index_offset,total_bytes,bounds})
}
pub fn inspect(key:AssetKey,input:&StaticTriangles<'_>,limit:usize)->Result<Layout,Error>{
    let layout=inspect_geometry(key,input.positions,input.indices,limit)?;
    if [input.normals.len(),input.tangents.len(),input.uv0.len(),input.colors.len()].iter().any(|&m|m!=input.positions.len()){return Err(Error::AttributeCount);}
    if !finite(input.normals)||!finite(input.tangents)||!finite(input.uv0)||!finite(input.colors){return Err(Error::NonFinite);}
    Ok(layout)
}
/// Geometry-only diagnostic payload. Position and topology are exact. The
/// remaining vertex lanes are zero and MUST NOT be used by a material shader.
/// Separate type prevents confusing this with the lossless static mesh contract.
pub struct GeometryOnly(PreparedMesh);
impl GeometryOnly{
    pub fn layout(&self)->Layout{self.0.layout()}
    pub fn bytes(&self)->&[u8]{self.0.bytes()}
}
pub fn prepare_geometry_only(budget:&Budget,key:AssetKey,positions:&[[f32;3]],indices:&[u32],limit:usize)->Result<GeometryOnly,Error>{
    let layout=inspect_geometry(key,positions,indices,limit)?;
    let mut out=Buffer::new(budget,Class::Streaming,layout.total_bytes,0u8)?;
    if out.reserved_bytes()>limit{return Err(Error::Capacity);}
    let (vertices,dst)=out.try_write()?.split_at_mut(layout.index_offset);
    for (p,v) in positions.iter().zip(vertices.chunks_exact_mut(VERTEX_STRIDE)){
        for (&x,b) in p.iter().zip(v[..12].chunks_exact_mut(4)){b.copy_from_slice(&x.to_le_bytes());}
    }
    match layout.index_format{
        IndexFormat::U16=>for (b,&i) in dst.chunks_exact_mut(2).zip(indices){b.copy_from_slice(&(i as u16).to_le_bytes());},
        IndexFormat::U32=>for (b,&i) in dst.chunks_exact_mut(4).zip(indices){b.copy_from_slice(&i.to_le_bytes());},
    }
    Ok(GeometryOnly(PreparedMesh{layout,bytes:out.into_lease()}))
}
/// Billboard vertex ABI: foot3, picture UV2, corner offset2, nine zero lanes.
pub struct BillboardMesh(PreparedMesh);
impl BillboardMesh{
    pub fn layout(&self)->Layout{self.0.layout()}
    pub fn bytes(&self)->&[u8]{self.0.bytes()}
}
pub fn prepare_billboard(b:&Budget,key:AssetKey,positions:&[[f32;3]],uv:&[[f32;2]],corners:&[[f32;2]],indices:&[u32],limit:usize)->Result<BillboardMesh,Error>{
    let mut layout=inspect_geometry(key,positions,indices,limit)?;
    if uv.len()!=positions.len()||corners.len()!=positions.len(){return Err(Error::AttributeCount);}
    if !finite(uv)||!finite(corners){return Err(Error::NonFinite);}
    // Conservative horizontal sweep of every authored corner, with z-up.
    for (p,c) in positions.iter().zip(corners){
        if c[1]<0.{return Err(Error::NonFinite);}
        let radius=c[0].abs();
        for i in 0..2{layout.bounds.min[i]=layout.bounds.min[i].min(p[i]-radius);layout.bounds.max[i]=layout.bounds.max[i].max(p[i]+radius);}
        layout.bounds.max[2]=layout.bounds.max[2].max(p[2]+c[1]);
    }
    if !(0..3).all(|i|layout.bounds.min[i].is_finite()&&layout.bounds.max[i].is_finite()&&layout.bounds.min[i]<=layout.bounds.max[i]){return Err(Error::NonFinite);}
    let mut out=Buffer::new(b,Class::Streaming,layout.total_bytes,0u8)?;
    if out.reserved_bytes()>limit{return Err(Error::Capacity);}
    let (vertices,dst)=out.try_write()?.split_at_mut(layout.index_offset);
    for (i,v) in vertices.chunks_exact_mut(VERTEX_STRIDE).enumerate(){
        for (bytes,&x) in v.chunks_exact_mut(4).zip(positions[i].iter().chain(&uv[i]).chain(&corners[i])){bytes.copy_from_slice(&x.to_le_bytes());}
    }
    match layout.index_format{
        IndexFormat::U16=>for (d,&i) in dst.chunks_exact_mut(2).zip(indices){d.copy_from_slice(&(i as u16).to_le_bytes());},
        IndexFormat::U32=>for (d,&i) in dst.chunks_exact_mut(4).zip(indices){d.copy_from_slice(&i.to_le_bytes());},
    }
    Ok(BillboardMesh(PreparedMesh{layout,bytes:out.into_lease()}))
}
/// Distinct 64-byte folded terrain ABI: position3, UV2, opacity6, tint3,
/// two zero lanes. Decode raw LAND paint, not precomputed vertex shares.
pub struct FoldedTriangles<'a>{
    pub positions:&'a [[f32;3]],pub colors:&'a [[f32;4]],pub uv0:&'a [[f32;2]],pub uv1:&'a [[f32;2]],
    pub tangents:&'a [[f32;4]],pub indices:&'a [u32],pub count:u32,pub tile:f32,
}
pub struct FoldedMesh(PreparedMesh);
impl FoldedMesh{
    pub fn layout(&self)->Layout{self.0.layout()}
    pub fn bytes(&self)->&[u8]{self.0.bytes()}
}
pub fn prepare_folded(budget:&Budget,key:AssetKey,input:&FoldedTriangles<'_>,limit:usize)->Result<FoldedMesh,Error>{
    let layout=inspect_geometry(key,input.positions,input.indices,limit)?;
    if [input.colors.len(),input.uv0.len(),input.uv1.len(),input.tangents.len()].iter().any(|&n|n!=input.positions.len()){return Err(Error::AttributeCount);}
    let mut out=Buffer::new(budget,Class::Streaming,layout.total_bytes,0u8)?;
    if out.reserved_bytes()>limit{return Err(Error::Capacity);}
    let (vertices,indices)=out.try_write()?.split_at_mut(layout.index_offset);
    for (i,v) in vertices.chunks_exact_mut(VERTEX_STRIDE).enumerate(){
        let p=super::terrain_paint::decode(input.count,input.tile,input.positions[i],input.colors[i],input.uv0[i],input.uv1[i],input.tangents[i][3]).ok_or(Error::NonFinite)?;
        let values=input.positions[i].iter().chain(&p.uv).chain(&p.opacity).chain(&p.tint);
        for (bytes,&value) in v.chunks_exact_mut(4).zip(values){bytes.copy_from_slice(&value.to_le_bytes());}
    }
    match layout.index_format{
        IndexFormat::U16=>for (dst,&i) in indices.chunks_exact_mut(2).zip(input.indices){dst.copy_from_slice(&(i as u16).to_le_bytes());},
        IndexFormat::U32=>for (dst,&i) in indices.chunks_exact_mut(4).zip(input.indices){dst.copy_from_slice(&i.to_le_bytes());},
    }
    Ok(FoldedMesh(PreparedMesh{layout,bytes:out.into_lease()}))
}
/// No intermediate copy/Vec beyond the existing charged byte allocation.
/// Validation failure or allocation denial cannot publish partial output.
pub fn prepare(budget:&Budget,key:AssetKey,input:&StaticTriangles<'_>,limit:usize)->Result<PreparedMesh,Error>{
    let layout=inspect(key,input,limit)?;
    let mut out=Buffer::new(budget,Class::Streaming,layout.total_bytes,0u8)?;
    if out.reserved_bytes()>limit{return Err(Error::Capacity);}
    encode_static(layout,input,out.try_write()?);
    Ok(PreparedMesh{layout,bytes:out.into_lease()})
}
fn encode_static(layout:Layout,input:&StaticTriangles<'_>,out:&mut [u8]){
    let (vertices,indices)=out.split_at_mut(layout.index_offset);
    for (i,dst) in vertices.chunks_exact_mut(VERTEX_STRIDE).enumerate(){
        let values=input.positions[i].iter().chain(&input.normals[i]).chain(&input.tangents[i]).chain(&input.uv0[i]).chain(&input.colors[i]);
        for (bytes,&v) in dst.chunks_exact_mut(4).zip(values){bytes.copy_from_slice(&v.to_le_bytes());}
    }
    match layout.index_format{
        IndexFormat::U16=>for (dst,&i) in indices.chunks_exact_mut(2).zip(input.indices){dst.copy_from_slice(&(i as u16).to_le_bytes());},
        IndexFormat::U32=>for (dst,&i) in indices.chunks_exact_mut(4).zip(input.indices){dst.copy_from_slice(&i.to_le_bytes());},
    }
}
/// Owned typed snapshot and destination capacity reserved before worker dispatch.
/// A worker receives only charged arrays, never an ECS asset or Budget.
pub struct StaticPreparation {
    key:AssetKey,limit:usize,positions:Scratch<[f32;3]>,normals:Scratch<[f32;3]>,
    tangents:Scratch<[f32;4]>,uv0:Scratch<[f32;2]>,colors:Scratch<[f32;4]>,
    indices:Scratch<u32>,output:Scratch<u8>,
}
pub enum SourceIndices<'a>{U16(&'a [u16]),U32(&'a [u32])}
impl StaticPreparation {
    pub fn snapshot(b:&Budget,key:AssetKey,positions:&[[f32;3]],normals:&[[f32;3]],tangents:&[[f32;4]],uv0:&[[f32;2]],colors:&[[f32;4]],indices:SourceIndices<'_>,limit:usize)->Result<Self,Error>{
        let n=positions.len();let count=match &indices{SourceIndices::U16(v)=>v.len(),SourceIndices::U32(v)=>v.len()};
        if key.key==0||key.revision==0{return Err(Error::InvalidKey);}
        if n==0||count==0{return Err(Error::Empty);}
        if count%3!=0{return Err(Error::InvalidTriangles);}
        if [normals.len(),tangents.len(),uv0.len(),colors.len()].iter().any(|&x|x!=n){return Err(Error::AttributeCount);}
        let capacity=n.checked_mul(VERTEX_STRIDE).and_then(|v|v.checked_add(count.checked_mul(4)?)).ok_or(Error::Overflow)?;
        if capacity>limit.min(memory::MAX_ARENA_BYTES){return Err(Error::Capacity);}
        fn copy<T:Copy+Send+'static>(b:&Budget,src:&[T])->Result<Scratch<T>,Error>{
            let mut d=Scratch::new(b,Class::Streaming,src.len(),src[0])?;
            d.write().copy_from_slice(src);Ok(d)
        }
        let mut index=Scratch::new(b,Class::Streaming,count,0u32)?;
        match indices{SourceIndices::U16(v)=>for (d,&x) in index.write().iter_mut().zip(v){*d=u32::from(x);},SourceIndices::U32(v)=>index.write().copy_from_slice(v)}
        let output=Scratch::new(b,Class::Streaming,capacity,0u8)?;
        if output.reserved_bytes()>limit{return Err(Error::Capacity);}
        Ok(Self{key,limit,positions:copy(b,positions)?,normals:copy(b,normals)?,tangents:copy(b,tangents)?,uv0:copy(b,uv0)?,colors:copy(b,colors)?,indices:index,output})
    }
    pub fn finish(mut self)->Result<PreparedMesh,Error>{
        let input=StaticTriangles{positions:self.positions.read(),normals:self.normals.read(),tangents:self.tangents.read(),uv0:self.uv0.read(),colors:self.colors.read(),indices:self.indices.read()};
        let layout=inspect(self.key,&input,self.limit)?;
        encode_static(layout,&input,&mut self.output.write()[..layout.total_bytes]);
        Ok(PreparedMesh{layout,bytes:self.output.freeze_prefix(layout.total_bytes)?})
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    use super::super::memory::{Limits,CLASS_COUNT,Pressure};
    const KEY:AssetKey=AssetKey{key:3,revision:2};
    const POS:[[f32;3];3]=[[0.0,1.0,0.0],[-1.0,0.0,2.0],[3.0,-2.0,1.0]];
    const NORMAL:[[f32;3];3]=[[0.0,0.0,1.0];3];
    const TANGENT:[[f32;4];3]=[[1.0,0.0,0.0,-1.0];3];
    const UV:[[f32;2];3]=[[0.0,1.0],[0.5,0.5],[1.0,0.0]];
    const COLOR:[[f32;4];3]=[[1.0,0.5,0.25,0.125];3];
    const INDEX:[u32;3]=[2,0,1];
    fn input()->StaticTriangles<'static>{StaticTriangles{positions:&POS,normals:&NORMAL,tangents:&TANGENT,uv0:&UV,colors:&COLOR,indices:&INDEX}}
    fn budget(n:usize)->Budget{Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]}).unwrap()}
    #[test] fn geometry_only_preserves_positions_topology_and_rejects_invalid(){
        let b=budget(4096);let g=prepare_geometry_only(&b,KEY,&POS,&INDEX,4096).unwrap();
        let l=g.layout();assert_eq!(l.index_offset,192);assert_eq!(l.bounds,Bounds{min:[-1.,-2.,0.],max:[3.,1.,2.]});
        for (i,v) in g.bytes()[..l.index_offset].chunks_exact(64).enumerate(){
            for (j,x) in POS[i].iter().enumerate(){assert_eq!(&v[j*4..j*4+4],&x.to_le_bytes());}
            assert!(v[12..].iter().all(|&x|x==0));
        }
        assert_eq!(&g.bytes()[192..],&[2,0,0,0,1,0]);
        assert!(matches!(prepare_geometry_only(&b,KEY,&POS,&[0,1,3],4096),Err(Error::InvalidIndex)));
    }
    #[test] fn billboard_abi_and_swept_bounds(){
        let b=budget(4096);let pos=[[10.,20.,30.];4];let uv=[[0.,1.],[1.,1.],[1.,0.],[0.,0.]];
        let corners=[[-2.,0.],[2.,0.],[2.,8.],[-2.,8.]];let idx=[0,1,2,0,2,3];
        let mesh=prepare_billboard(&b,KEY,&pos,&uv,&corners,&idx,4096).unwrap();
        assert_eq!(mesh.layout().bounds,Bounds{min:[8.,18.,30.],max:[12.,22.,38.]});
        let first:Vec<f32>=mesh.bytes()[..64].chunks_exact(4).map(|v|f32::from_le_bytes(v.try_into().unwrap())).collect();
        assert_eq!(first,[10.,20.,30.,0.,1.,-2.,0.,0.,0.,0.,0.,0.,0.,0.,0.,0.]);
        assert_eq!(&mesh.bytes()[256..],&[0,0,1,0,2,0,0,0,2,0,3,0]);
        drop(mesh);assert_eq!(b.snapshot().current,0);
        assert!(prepare_billboard(&b,KEY,&pos,&uv,&[[-2.,f32::NAN];4],&idx,4096).is_err());
    }
    #[test] fn folded_abi_preserves_opacity_and_coordinates(){
        let b=budget(4096);
        let color=[[0.8,0.7,0.6,0.25];3];let uv0=[[0.5,1.];3];let uv1=[[0.5,0.75];3];let tangents=[[1.,0.,0.,-1.5];3];
        let input=FoldedTriangles{positions:&POS,colors:&color,uv0:&uv0,uv1:&uv1,tangents:&tangents,indices:&INDEX,count:6,tile:2.};
        let mesh=prepare_folded(&b,KEY,&input,4096).unwrap();
        let first:Vec<f32>=mesh.bytes()[..64].chunks_exact(4).map(|x|f32::from_le_bytes(x.try_into().unwrap())).collect();
        assert_eq!(first,[0.,1.,0.,0.,0.5,0.25,0.5,0.75,0.5,0.5,1.,0.8,0.7,0.6,0.,0.]);
        assert_eq!(&mesh.bytes()[192..],&[2,0,0,0,1,0]);
        drop(mesh);assert_eq!(b.snapshot().current,0);
        let bad=FoldedTriangles{count:7,..input};assert!(prepare_folded(&b,KEY,&bad,4096).is_err());assert_eq!(b.snapshot().current,0);
    }
    #[test] fn exact_abi_and_lease(){
        let b=budget(4096);let mesh=prepare(&b,KEY,&input(),4096).unwrap();let l=mesh.layout();
        assert_eq!(l.index_offset,192);assert_eq!(l.total_bytes,198);assert_eq!(l.index_format,IndexFormat::U16);
        assert_eq!(l.bounds,Bounds{min:[-1.0,-2.0,0.0],max:[3.0,1.0,2.0]});
        let first:Vec<f32>=mesh.vertices()[..64].chunks_exact(4).map(|x|f32::from_le_bytes(x.try_into().unwrap())).collect();
        assert_eq!(first,[0.0,1.0,0.0,0.0,0.0,1.0,1.0,0.0,0.0,-1.0,0.0,1.0,1.0,0.5,0.25,0.125]);
        assert_eq!(mesh.indices(),[2,0,0,0,1,0]);let held=mesh.clone();let n=mesh.reserved_bytes();drop(mesh);
        assert_eq!(b.snapshot().current,n);drop(held);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn worker_preparation_matches_sync_and_retains_charge(){
        let b=budget(4096);
        let expected=prepare(&b,KEY,&input(),4096).unwrap();
        let job=StaticPreparation::snapshot(&b,KEY,&POS,&NORMAL,&TANGENT,&UV,&COLOR,SourceIndices::U16(&[2,0,1]),4096).unwrap();
        let actual=std::thread::spawn(move||job.finish().unwrap()).join().unwrap();
        assert_eq!(actual.layout(),expected.layout());assert_eq!(actual.bytes(),expected.bytes());
        assert!(actual.reserved_bytes()>=204);
        assert_eq!(b.snapshot().current,expected.reserved_bytes()+actual.reserved_bytes());
        drop(expected);drop(actual);assert_eq!(b.snapshot().current,0);
        let bad=StaticPreparation::snapshot(&b,KEY,&POS,&NORMAL,&TANGENT,&UV,&COLOR,SourceIndices::U32(&[0,1,3]),4096).unwrap();
        assert!(matches!(std::thread::spawn(move||bad.finish()).join().unwrap(),Err(Error::InvalidIndex)));
        assert_eq!(b.snapshot().current,0);
        let nan=[[f32::NAN,0.,0.];3];
        let bad=StaticPreparation::snapshot(&b,KEY,&nan,&NORMAL,&TANGENT,&UV,&COLOR,SourceIndices::U32(&INDEX),4096).unwrap();
        assert!(matches!(bad.finish(),Err(Error::NonFinite)));assert_eq!(b.snapshot().current,0);
        let abandoned=StaticPreparation::snapshot(&b,KEY,&POS,&NORMAL,&TANGENT,&UV,&COLOR,SourceIndices::U32(&INDEX),4096).unwrap();
        drop(abandoned);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn malformed_rejected_without_allocation(){
        let b=budget(4096);let mut a=input();a.indices=&[0,1,3];assert_eq!(inspect(KEY,&a,4096),Err(Error::InvalidIndex));
        a.indices=&[0,1];assert_eq!(inspect(KEY,&a,4096),Err(Error::InvalidTriangles));
        a=input();a.normals=&[];assert_eq!(inspect(KEY,&a,4096),Err(Error::AttributeCount));
        let bad=[[f32::NAN,0.0,0.0];3];a=input();a.positions=&bad;assert!(matches!(prepare(&b,KEY,&a,4096),Err(Error::NonFinite)));
        assert_eq!(inspect(AssetKey{key:0,revision:1},&input(),4096),Err(Error::InvalidKey));
        assert_eq!(inspect(KEY,&input(),197),Err(Error::Capacity));assert_eq!(b.snapshot().current,0);
    }
    #[test] fn budget_and_pressure(){
        let b=budget(197);assert!(matches!(prepare(&b,KEY,&input(),4096),Err(Error::Memory(memory::Error::Budget))));
        let b=budget(4096);b.set_pressure(Pressure::Critical);
        assert!(matches!(prepare(&b,KEY,&input(),4096),Err(Error::Memory(memory::Error::Pressure))));assert_eq!(b.snapshot().current,0);
    }
    #[test] fn wide_indices_never_truncate(){
        let n=65537;let p=vec![[0.0;3];n];let t=vec![[0.0;4];n];let uv=vec![[0.0;2];n];
        let a=StaticTriangles{positions:&p,normals:&p,tangents:&t,uv0:&uv,colors:&t,indices:&[65536,1,0]};
        let b=budget(8*1024*1024);let m=prepare(&b,KEY,&a,8*1024*1024).unwrap();assert_eq!(m.layout().index_format,IndexFormat::U32);
        assert_eq!(&m.indices()[..4],&65536u32.to_le_bytes());
        let a=StaticTriangles{indices:&[65535,1,0],..a};assert_eq!(inspect(KEY,&a,8*1024*1024).unwrap().index_format,IndexFormat::U16);
    }
}
