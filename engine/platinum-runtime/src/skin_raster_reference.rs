//! Standalone skinned mesh raster comparison. Two poses, immutable vertices
//! and indices, two joints, overlapping triangles, reverse-Z opaque depth.
//! Normal visualization isolates skinning/interpolation from lighting.
use super::{skinning_reference::{Matrix,Influence,pose},graphics_target_reference::ViewUniform};
const SIDE:usize=32;
const PIXELS:usize=SIDE*SIDE;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct SkinRasterFixture{
    pub status:i32,pub palettes:[[Matrix;2];2],pub influences:[Influence;6],
    pub positions:[[f32;4];6],pub normals:[[f32;4];6],pub view:ViewUniform,
    pub expected:[[u8;PIXELS*4];2],pub compare_mask:[[u8;PIXELS];2],
}
const _:()=assert!(std::mem::size_of::<SkinRasterFixture>()==10980);
const _:()=assert!(std::mem::offset_of!(SkinRasterFixture,expected)==740);
const _:()=assert!(std::mem::offset_of!(SkinRasterFixture,compare_mask)==8932);
fn quantize(x:f64)->u8{(x.clamp(0.,1.)*255.).round() as u8}
fn edge(a:[f64;2],b:[f64;2],p:[f64;2])->f64{(b[0]-a[0])*(p[1]-a[1])-(b[1]-a[1])*(p[0]-a[0])}
pub fn fixture()->SkinRasterFixture{
    let a=Matrix([[1.,0.,0.,0.125],[0.,0.75,0.,0.125],[0.,0.,1.5,0.],[0.,0.,0.,1.]]);
    let b=Matrix([[1.,0.,0.,0.375],[0.,0.75,0.,-0.125],[0.,0.,1.5,0.],[0.,0.,0.,1.]]);
    let inf=Influence{joints:[0,1,0,1],weights:[1.,0.,0.,0.]};
    let half=Influence{weights:[0.25,0.5,0.25,0.],..inf};
    let full=Influence{weights:[0.,0.75,0.,0.25],..inf};
    let mut f=SkinRasterFixture{status:-1,palettes:[[Matrix::IDENTITY,a],[Matrix::IDENTITY,b]],influences:[half,full,half,inf,inf,inf],
        positions:[[-0.75,-0.625,0.5,1.],[0.25,-0.5,0.5,1.],[-0.25,0.75,0.5,1.],[-0.5,-0.75,0.25,1.],[0.75,-0.5,0.25,1.],[0.375,0.625,0.25,1.]],
        normals:[[1.,0.,1.,0.],[0.,1.,1.,0.],[-1.,0.,1.,0.],[0.,0.,1.,0.],[0.,0.,1.,0.],[0.,0.,1.,0.]],
        view:ViewUniform{clip_rows:Matrix::IDENTITY.0,camera_origin:[0.;4],viewport:[0.,0.,32.,32.]},
        expected:[[0;PIXELS*4];2],compare_mask:[[1;PIXELS];2]};
    if !f.view.valid(){return f;}
    for frame in 0..2{
        let mut xyz=[[0.;3];6];let mut normal=[[0.;3];6];
        for i in 0..6{
            let p=f.positions[i];let n=f.normals[i];
            let Ok(v)=pose(f.influences[i],[p[0],p[1],p[2]],[n[0],n[1],n[2]],&f.palettes[frame],None)else{return f;};
            // This fixture uses an identity orthographic projection and w=1.
            if v.current[3]!=1.||v.current[2]<0.||v.current[2]>1.{return f;}
            xyz[i]=[f64::from(v.current[0]),f64::from(v.current[1]),f64::from(v.current[2])];normal[i]=v.normal.map(f64::from);
        }
        for y in 0..SIDE{for x in 0..SIDE{
            let at=y*SIDE+x;let p=[(x as f64+0.5)*2./SIDE as f64-1.,1.-(y as f64+0.5)*2./SIDE as f64];
            let mut depth=0.;let mut color=[0,0,0,255];
            for j in [0usize,3]{
                let a=[xyz[j][0],xyz[j][1]];let b=[xyz[j+1][0],xyz[j+1][1]];let c=[xyz[j+2][0],xyz[j+2][1]];
                let area=edge(a,b,c);if area.abs()<1e-6{return f;}
                let w=[edge(b,c,p)/area,edge(c,a,p)/area,edge(a,b,p)/area];
                // Do not claim parity at hardware rasterization edge ties or
                // subpixel rounding. Interior/exterior samples remain mandatory.
                if w.iter().all(|&v|v>=-0.004)&&w.iter().any(|v|v.abs()<0.004){f.compare_mask[frame][at]=0;}
                if w.iter().any(|&v|v<0.){continue;}
                let z=(0..3).map(|i|w[i]*xyz[j+i][2]).sum::<f64>();if z<depth{continue;}depth=z;
                for k in 0..3{color[k]=quantize((0..3).map(|i|w[i]*normal[j+i][k]).sum::<f64>()*0.5+0.5);}
            }
            f.expected[frame][at*4..at*4+4].copy_from_slice(&color);
        }}
    }
    f.status=0;f
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn poses_change_visible_geometry_and_preserve_background(){
        let f=fixture();assert_eq!(f.status,0);
        assert_ne!(f.expected[0],f.expected[1]);
        for frame in 0..2{
            assert_eq!(&f.expected[frame][..4],&[0,0,0,255]);
            assert!(f.compare_mask[frame].iter().filter(|&&x|x==1).count()>980);
            assert!(f.expected[frame].chunks_exact(4).filter(|p|*p!=[0,0,0,255]).count()>200);
            assert!(f.expected[frame].chunks_exact(4).any(|p|p==[128,128,255,255]));
            assert!(f.expected[frame].chunks_exact(4).any(|p|p[2]>0&&p[2]<255));
        }
    }
}
