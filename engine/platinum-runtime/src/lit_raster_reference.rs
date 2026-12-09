//! Unified rigid, material and display-diffuse fixture. The oracle uses
//! independent f64 source equations and the existing exact raster coverage.
//! Only the exposure-scaled diffuse term is tested, not final gameplay shade.
use super::{material_raster_reference::{self,MaterialRasterFixture},material_reference::UNLIT,
    scene_lighting::LightUniform};
#[repr(C)]
#[derive(Clone,Copy)]
pub struct LightHeader{pub ambient_exposure:[f32;4],pub counts:[u32;4]}
const _:()=assert!(std::mem::size_of::<LightHeader>()==32);
#[repr(C)]
#[derive(Clone,Copy)]
pub struct LitRasterFixture{
    pub material:MaterialRasterFixture,pub headers:[LightHeader;4],pub lights:[LightUniform;3],
}
const _:()=assert!(std::mem::size_of::<LitRasterFixture>()==18888);
const _:()=assert!(std::mem::offset_of!(LitRasterFixture,headers)==18520);
const _:()=assert!(std::mem::offset_of!(LitRasterFixture,lights)==18648);
const AMBIENT:[f64;3]=[0.28,0.20,0.36];
const SUN:[f64;3]=[0.45,0.35,0.25];
const POINT:[f64;3]=[0.52,0.24,0.36];
const SPOT:[f64;3]=[0.30,0.50,0.20];
const POINT_POS:[f64;3]=[0.,2.,2.5];
const SPOT_POS:[f64;3]=[0.,1.,3.5];
const EXPOSURE:[f32;4]=[0.8,1.25,1.,1.];
fn dot(a:[f64;3],b:[f64;3])->f64{(0..3).map(|k|a[k]*b[k]).sum()}
fn normalized(a:[f64;3])->[f64;3]{let d=dot(a,a).sqrt();a.map(|x|x/d)}
fn local(p:[f64;3],n:[f64;3],at:[f64;3],range:f64,spot:bool)->f64{
    let d=std::array::from_fn(|k|at[k]-p[k]);let d2=dot(d,d);
    let lambert=dot(n,d.map(|v|v/d2.max(0.0001).sqrt())).clamp(0.,1.);
    let cone=if spot&&d2>0.{
        let cd=-dot(normalized([0.,1.,-1.]),normalized(d));
        ((cd-0.9f64.cos())/(0.35f64.cos()-0.9f64.cos())).clamp(0.,1.).powi(2)
    }else if spot{0.}else{1.};
    (1.-d2/(range*range)).clamp(0.,1.)*lambert*cone
}
fn display(x:f64)->f64{if x<=0.0031308{x*12.92}else{1.055*x.powf(1./2.4)-0.055}}
fn linear(x:f64)->f64{if x<=0.04045{x/12.92}else{((x+0.055)/1.055).powf(2.4)}}
fn shade(mode:usize,instance:usize,p:[f64;3],color:[f64;3])->[f64;3]{
    if mode==2&&instance==0{return color;} // true unlit foreground
    let n=normalized(if instance==0{[1./1.5,0.,1./0.75]}else{[-1.,0.,1./1.5]});
    shade_normal(mode,p,color,n)
}
pub(crate) fn shade_normal(mode:usize,p:[f64;3],color:[f64;3],n:[f64;3])->[f64;3]{
    let sun=n[2].max(0.);
    let point=if mode==0{0.}else{local(p,n,POINT_POS,5.,false)};
    let spot=if mode==0{0.}else{local(p,n,SPOT_POS,6.,true)};
    std::array::from_fn(|k|linear((display(color[k])*f64::from(EXPOSURE[mode])*(AMBIENT[k]+SUN[k]*sun+POINT[k]*point+SPOT[k]*spot)).clamp(0.,1.)))
}
pub fn fixture()->LitRasterFixture{
    let mut material=material_raster_reference::fixture_with_shade(shade);
    material.materials[2].flags[0]|=UNLIT;
    let headers=std::array::from_fn(|i|LightHeader{ambient_exposure:[AMBIENT[0]as f32,AMBIENT[1]as f32,AMBIENT[2]as f32,EXPOSURE[i]],counts:[if i==0{1}else{3},0,0,0]});
    let rgb=|a:[f64;3]|a.map(|v|v as f32);
    let power=4.*std::f32::consts::PI.powi(2);
    let lights=[
        LightUniform::directional([0.,0.,1.],rgb(SUN),std::f32::consts::PI,0).unwrap(),
        LightUniform::local(rgb(POINT_POS),5.,0.,rgb(POINT),power,None,0).unwrap(),
        LightUniform::local(rgb(SPOT_POS),6.,0.,rgb(SPOT),power,Some(([0.,1.,-1.],0.35,0.9)),0).unwrap(),
    ];
    LitRasterFixture{material,headers,lights}
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn shaded_raster_and_local_contribution(){
        let f=fixture();let plain=material_raster_reference::fixture();
        assert_eq!(f.material.status,0);assert_ne!(f.material.expected[0],plain.expected[0]);assert_ne!(f.material.expected[1],plain.expected[1]);
        let n=normalized([1./1.5,0.,1./0.75]);
        assert!(local([0.,3.,0.],n,POINT_POS,5.,false)>0.);
        assert!(local([0.,3.,0.],n,SPOT_POS,6.,true)>0.);
        assert_eq!(local([0.,-10.,0.],n,SPOT_POS,6.,true),0.);
        assert_eq!(shade(2,0,[0.;3],[0.2,0.3,0.4]),[0.2,0.3,0.4]);
    }
}
