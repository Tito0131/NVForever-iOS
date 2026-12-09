//! Physical-probe reference for the actual packed static vertex/instance ABI.
//! Two overlapping triangles use one indexed mesh and distinct live-bridge
//! transforms. Independent diagonal-affine math, constant depth per instance;
//! no claim of general perspective raster or game material parity.
use super::{graphics_target_reference::{RigidUniform,ViewUniform},graphics_frame_reference::Size,
    memory::{Budget,Limits,CLASS_COUNT},scene::{Affine,Camera,AssetKey},world_draw::FrameView,
    world_asset::{self,StaticTriangles}};
const SIDE:usize=32;
const PIXELS:usize=SIDE*SIDE;
const MODES:usize=4;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct RigidRasterFixture{
    pub status:i32,pub view:ViewUniform,pub instances:[RigidUniform;2],
    pub vertices:[u8;192],pub indices:[u8;6],pub pad:[u8;2],
    pub expected:[[u8;PIXELS*4];MODES],pub compare_mask:[u8;PIXELS],
}
const _:()=assert!(std::mem::size_of::<RigidRasterFixture>()==17932);
const _:()=assert!(std::mem::offset_of!(RigidRasterFixture,vertices)==324);
const _:()=assert!(std::mem::offset_of!(RigidRasterFixture,expected)==524);
const _:()=assert!(std::mem::offset_of!(RigidRasterFixture,compare_mask)==16908);
fn q(x:f64)->u8{(x.clamp(0.,1.)*255.).round() as u8}
fn edge(a:[f64;2],b:[f64;2],p:[f64;2])->f64{(b[0]-a[0])*(p[1]-a[1])-(b[1]-a[1])*(p[0]-a[0])}
fn unit(v:[f64;3])->[f64;3]{let n=v.iter().map(|x|x*x).sum::<f64>().sqrt();v.map(|x|x/n)}
pub fn fixture()->RigidRasterFixture{
    let empty=RigidUniform{world_rows:[[0.;4];3],normal_rows:[[0.;4];3],orientation:[0.;4]};
    let mut f=RigidRasterFixture{status:-1,view:ViewUniform{clip_rows:[[0.;4];4],camera_origin:[0.;4],viewport:[0.;4]},instances:[empty;2],vertices:[0;192],indices:[0;6],pad:[0;2],expected:[[0;PIXELS*4];MODES],compare_mask:[1;PIXELS]};
    let camera=Camera{position:[100000.,-200000.,300000.],forward:[0.,1.,0.],up:[0.,0.,1.],vertical_fov_rad:std::f32::consts::FRAC_PI_2,aspect:1.,near:1.,far:10.};
    let Some(view)=FrameView::new(camera)else{return f;};
    let Some(v)=view.reverse_z_uniform(Size{width:32,height:32})else{return f;};f.view=v;
    let scales:[[f32;3];2]=[[1.5,1.,0.75],[-1.,1.,1.5]];
    // Exact binary fractions remain representable at this world magnitude.
    let offsets:[[f32;3];2]=[[-0.625,3.,0.125],[0.75,4.,-0.25]];
    for i in 0..2{
        let mut a=Affine::IDENTITY;
        for j in 0..3{a.rows[j][j]=scales[i][j];a.rows[j][3]=camera.position[j]+offsets[i][j];}
        let Some(u)=view.rigid_uniform(a)else{return f;};f.instances[i]=u;
    }
    let positions=[[-1.5,0.,-1.25],[1.5,0.,-1.],[0.,0.,1.625]];
    let normals=[[1.,0.,1.];3];let tangents=[[1.,0.,-1.,1.];3];
    let uv=[[0.,0.],[1.,0.],[0.5,1.]];
    let colors=[[0.8,0.2,0.4,1.],[0.2,0.8,0.6,1.],[0.4,0.3,0.9,1.]];
    let Ok(b)=Budget::new(Limits{total:65536,classes:[65536;CLASS_COUNT]})else{return f;};
    let Ok(mesh)=world_asset::prepare(&b,AssetKey{key:1,revision:1},&StaticTriangles{positions:&positions,normals:&normals,tangents:&tangents,uv0:&uv,colors:&colors,indices:&[0,1,2]},4096)else{return f;};
    if mesh.vertices().len()!=192||mesh.indices().len()!=6{return f;}
    f.vertices.copy_from_slice(mesh.vertices());f.indices.copy_from_slice(mesh.indices());
    let mut xy=[[[0f64;2];3];2];let mut z=[[0f64;3];2];let mut n=[[0f64;3];2];let mut t=n;
    for i in 0..2{
        let sx=f64::from(scales[i][0]);let sz=f64::from(scales[i][2]);let w=f64::from(offsets[i][1]);
        n[i]=unit([1./sx,0.,1./sz]);t[i]=unit([sx,0.,-sz]);
        for j in 0..3{
            let x=f64::from(positions[j][0])*sx+f64::from(offsets[i][0]);
            z[i][j]=f64::from(positions[j][2])*sz+f64::from(offsets[i][2]);xy[i][j]=[x/w,z[i][j]/w];
        }
    }
    let mut winners=[0usize;2];let mut overlap=0usize;
    for y in 0..SIDE{for x in 0..SIDE{
        let at=y*SIDE+x;let p=[(x as f64+0.5)*2./32.-1.,1.-(y as f64+0.5)*2./32.];
        let mut winner=None;let mut hits=0;
        for i in 0..2{
            let [a,b,c]=xy[i];let area=edge(a,b,c);
            let weights=[edge(b,c,p)/area,edge(c,a,p)/area,edge(a,b,p)/area];
            if weights.iter().all(|&w|w>=-0.004)&&weights.iter().any(|w|w.abs()<0.004){f.compare_mask[at]=0;}
            if weights.iter().all(|&w|w>=0.){hits+=1;if winner.is_none(){winner=Some((i,weights));}}
        }
        // Near instance 0 is drawn first; far instance 1 must fail reverse-Z.
        if let Some((i,w))=winner{
            if f.compare_mask[at]!=0{winners[i]+=1;if hits==2{overlap+=1;}}
            let alpha=if i==0{0.75}else{0.25};
            let normal=[q(n[i][0]*0.5+0.5),q(n[i][1]*0.5+0.5),q(n[i][2]*0.5+0.5),q(alpha)];
            let tangent=[q(t[i][0]*0.5+0.5),q(t[i][1]*0.5+0.5),q(t[i][2]*0.5+0.5),q(alpha)];
            let sample=|k:usize|(0..3).map(|j|w[j]*f64::from(uv[j][k])).sum::<f64>();
            let position=(0..3).map(|j|w[j]*z[i][j]).sum::<f64>();
            let varying=[q(sample(0)),q(sample(1)),q(position*0.125+0.5),255];
            let color=std::array::from_fn(|k|q((0..3).map(|j|w[j]*f64::from(colors[j][k])).sum::<f64>()));
            for (mode,pixel) in [normal,tangent,varying,color].into_iter().enumerate(){f.expected[mode][at*4..at*4+4].copy_from_slice(&pixel);}
        }
    }}
    if winners.iter().any(|&v|v<25)||overlap<10||f.compare_mask.iter().filter(|&&v|v!=0).count()<960{return f;}
    f.status=0;f
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn actual_packed_geometry_and_distinct_visible_instances(){
        let f=fixture();assert_eq!(f.status,0);assert_eq!(f.indices,[0,0,1,0,2,0]);
        assert_eq!(f.instances[0].orientation[0],1.);assert_eq!(f.instances[1].orientation[0],-1.);
        assert!(f.expected[0].chunks_exact(4).any(|p|p[3]==64));
        assert!(f.expected[0].chunks_exact(4).any(|p|p[3]==191));
        assert_ne!(f.expected[0],f.expected[1]);assert_ne!(f.expected[2],f.expected[3]);
    }
}
