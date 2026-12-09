//! Actual normal-texture raster verification with directional specular only.
//! The CPU oracle uses the known diagonal source transforms and f64 equations;
//! it does not execute the GPU helpers or quantize diffuse before adding specular.
use super::{lit_raster_reference::{self,LitRasterFixture},material_raster_reference,
    material_reference::{NORMAL_MAP,FLIP_NORMAL_Y,UNLIT}};
#[repr(C)]
#[derive(Clone,Copy)]
pub struct DetailUniform{pub flags:[u32;4],pub dfg:[f32;4]}
const _:()=assert!(std::mem::size_of::<DetailUniform>()==32);
#[repr(C)]
#[derive(Clone,Copy)]
pub struct DetailRasterFixture{pub lit:LitRasterFixture,pub normal_atlas:[u8;16],pub detail:[DetailUniform;5]}
const _:()=assert!(std::mem::size_of::<DetailRasterFixture>()==19064);
const _:()=assert!(std::mem::offset_of!(DetailRasterFixture,detail)==18904);
const ATLAS:[u8;16]=[128,210,225,0,180,200,225,192,75,190,240,255,128,220,225,64];
const DFG:[f64;2]=[0.72,0.04];
fn dot(a:[f64;3],b:[f64;3])->f64{(0..3).map(|k|a[k]*b[k]).sum()}
fn unit(a:[f64;3])->[f64;3]{let d=dot(a,a).sqrt();a.map(|v|v/d)}
fn mapped(mode:usize,idx:usize)->[f64;3]{
    let n=unit([1./1.5,0.,1./0.75]);let t=unit([1.5,0.,-0.75]);
    let x=f64::from(ATLAS[idx])/127.5-1.;let y=1.-f64::from(ATLAS[idx+1])/127.5;
    let z=if mode==1{(1.-x*x-y*y).max(0.).sqrt()}else{f64::from(ATLAS[idx+2])/127.5-1.};
    unit([x*t[0]+z*n[0],y,x*t[2]+z*n[2]])
}
fn directional_specular(n:[f64;3],p:[f64;3],reflectance:f64,exposure:f64)->[f64;3]{
    let v=unit(p.map(|x|-x));let h=unit([v[0],v[1],v[2]+1.]);
    let nv=dot(n,v).max(0.0001);let nl=n[2].clamp(0.,1.);let nh=dot(n,h).clamp(0.,1.);
    let a2=0.5f64.powi(4);
    let d=a2/(std::f64::consts::PI*(1.+nh*nh*(a2-1.)).powi(2));
    let visibility=0.5/(nl*(nv*nv*(1.-a2)+a2).sqrt()+nv*(nl*nl*(1.-a2)+a2).sqrt());
    let f0=0.16*reflectance*reflectance;
    let fr=d*visibility*f0*(1.+f0*(1./(DFG[0]+DFG[1])-1.));
    [0.45f64,0.35,0.25].map(|c|fr*nl*(c*exposure).powf(2.2))
}
fn shade(mode:usize,instance:usize,p:[f64;3],color:[f64;3],sample:Option<usize>)->[f64;3]{
    if mode==2&&instance==0{return color;}
    if instance==1{return lit_raster_reference::shade_normal(mode,p,color,unit([-1.,0.,1./1.5]));}
    let idx=sample.unwrap();let n=mapped(mode,idx);
    let diffuse=lit_raster_reference::shade_normal(mode,p,color,n);
    let reflectance=0.5*if mode==1{f64::from(ATLAS[idx+3])/255.*0.5}else{1.};
    let spec=directional_specular(n,p,reflectance,if mode==0{f64::from(0.8f32)}else{1.25});
    std::array::from_fn(|k|diffuse[k]+spec[k])
}
pub fn fixture()->DetailRasterFixture{
    let mut lit=lit_raster_reference::fixture();
    lit.material=material_raster_reference::fixture_with_texel_shade(shade);
    for m in &mut lit.material.materials[..2]{m.flags[0]|=FLIP_NORMAL_Y;m.flags[1]=NORMAL_MAP;}
    lit.material.materials[2].flags[0]|=UNLIT;
    let none=DetailUniform{flags:[0;4],dfg:[0.72,0.04,0.,0.]};
    let mut detail=[none;5];detail[0].flags=[1,0,1,0];detail[1].flags=[2,1,1,0];
    DetailRasterFixture{lit,normal_atlas:ATLAS,detail}
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn normal_texture_and_specular_change_output(){
        let f=fixture();let old=lit_raster_reference::fixture();assert_eq!(f.lit.material.status,0);
        assert_ne!(f.lit.material.expected[0],old.material.expected[0]);assert_ne!(f.lit.material.expected[1],old.material.expected[1]);
        assert_eq!(f.lit.material.expected[2],old.material.expected[2]);assert_eq!(f.lit.material.expected[3],old.material.expected[3]);
        let n=mapped(1,0);assert_eq!(directional_specular(n,[0.,3.,0.],0.,1.),[0.;3]);
        assert!(directional_specular(n,[0.,3.,0.],0.5,1.)[0]>0.);
    }
}
