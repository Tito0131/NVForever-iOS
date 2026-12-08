//! Phase 4 preparation: pure CPU reference for the legacy display-diffuse
//! equations in nvforever/lights/display_shader.rs. No live renderer calls.
//! Inputs are already in the same world basis and exposure-scaled units.
//! This deliberately excludes specular, shadows' generation, HDR post,
//! physical PBR, light selection, skinning and gameplay state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error { NonFinite, Range, Direction, Overflow }
pub type Rgb = [f32; 3];
fn finite(v: &[f32]) -> bool { v.iter().all(|x| x.is_finite()) }
fn nonnegative(v: &[f32]) -> bool { finite(v) && v.iter().all(|x| *x >= 0.) }
fn unit_interval(v: f32) -> bool { (0. ..=1.).contains(&v) }
fn dot(a: [f64;3], b: [f64;3]) -> f64 { (0..3).map(|i| a[i]*b[i]).sum() }
fn unit(v:[f32;3])->Result<[f64;3],Error>{
    if !finite(&v){return Err(Error::NonFinite);}
    let v=v.map(f64::from);let len=dot(v,v).sqrt();
    if (len-1.).abs()>1e-3{return Err(Error::Direction);}
    // Caller supplies normalized normals/directions. Normalize once to remove
    // roundoff, never substitute an invented normal for a zero vector.
    Ok(v.map(|x|x/len))
}
fn rgb_scaled(c:Rgb,k:f64)->Result<Rgb,Error>{
    if !nonnegative(&c)||!k.is_finite()||k<0.{return Err(Error::Range);}
    let result=c.map(|v|(f64::from(v)*k) as f32);
    finite(&result).then_some(result).ok_or(Error::Overflow)
}
/// Match the legacy display-light attenuation (not physical inverse square).
pub fn attenuation(distance_squared:f64,range:f32)->Result<f32,Error>{
    if !distance_squared.is_finite()||!range.is_finite(){return Err(Error::NonFinite);}
    if distance_squared<0.||range<=0.{return Err(Error::Range);}
    Ok((1.-distance_squared/f64::from(range).powi(2)).clamp(0.,1.) as f32)
}
/// An exposure-scaled display-value directional light, pointing TO the source.
#[derive(Clone,Copy,Debug)]
pub struct Directional{pub toward:[f32;3],pub display:Rgb}
impl Directional{
    pub fn diffuse(self,normal:[f32;3],visibility:f32)->Result<Rgb,Error>{
        if !unit_interval(visibility){return Err(Error::Range);}
        rgb_scaled(self.display,dot(unit(normal)?,unit(self.toward)?).clamp(0.,1.)*f64::from(visibility))
    }
}
/// Spot axis points FROM the light, inner/outer cosine boundaries.
#[derive(Clone,Copy,Debug)]
pub struct Cone{pub axis:[f32;3],pub inner_cos:f32,pub outer_cos:f32}
impl Cone{
    fn factor(self,toward:[f64;3])->Result<f64,Error>{
        if !(-1. ..=1.).contains(&self.outer_cos)||!(-1. ..=1.).contains(&self.inner_cos)||self.inner_cos<=self.outer_cos{return Err(Error::Range);}
        let cd=-dot(unit(self.axis)?,toward);
        Ok(((cd-f64::from(self.outer_cos))/(f64::from(self.inner_cos)-f64::from(self.outer_cos))).clamp(0.,1.).powi(2))
    }
}
/// Display RGB already contains fade, light unit and exposure/pi.
/// Position/range use game world units, not metres.
#[derive(Clone,Copy,Debug)]
pub struct LocalLight{pub position:[f32;3],pub range:f32,pub display:Rgb,pub cone:Option<Cone>}
impl LocalLight{
    pub fn diffuse(self,position:[f32;3],normal:[f32;3],visibility:f32,first_person_scale:f32)->Result<Rgb,Error>{
        if !finite(&self.position)||!finite(&position){return Err(Error::NonFinite);}
        if !unit_interval(visibility)||!unit_interval(first_person_scale){return Err(Error::Range);}
        let n=unit(normal)?;
        let delta=std::array::from_fn(|i|f64::from(self.position[i])-f64::from(position[i]));
        let d2=dot(delta,delta);
        let a=f64::from(attenuation(d2,self.range)?);
        // Legacy point shader bounds inverse sqrt at 0.0001. At the exact
        // source position its diffuse dot is zero; avoid undefined spot normalize.
        let toward=delta.map(|x|x/d2.max(0.0001).sqrt());
        let cone=match self.cone {
            Some(c)=>c.factor(if d2>0.{delta.map(|x|x/d2.sqrt())}else{[0.;3]})?,
            None=>1.,
        };
        rgb_scaled(self.display,a*dot(n,toward).clamp(0.,1.)*cone*f64::from(visibility)*f64::from(first_person_scale))
    }
}
fn to_display(x:f64)->f64{if x<=0.0031308{x*12.92}else{1.055*x.powf(1./2.4)-0.055}}
fn to_linear(x:f64)->f64{if x<=0.04045{x/12.92}else{((x+0.055)/1.055).powf(2.4)}}
/// Display-space diffuse composition; output is linear before the legacy
/// division by camera exposure. Ambient already includes exposure and
/// diffuse occlusion; direct is the accumulated display-value light sum.
/// This is the diffuse term only, not the final shaded pixel.
pub fn compose_diffuse(albedo_linear:Rgb,ambient:Rgb,direct:Rgb,ambient_weight:f32,direct_weight:f32)->Result<Rgb,Error>{
    if !nonnegative(&albedo_linear)||!nonnegative(&ambient)||!nonnegative(&direct)||!ambient_weight.is_finite()||!direct_weight.is_finite()||ambient_weight<0.||direct_weight<0.{return Err(Error::Range);}
    Ok(std::array::from_fn(|i|{
        let sum=f64::from(ambient_weight)*f64::from(ambient[i])+f64::from(direct_weight)*f64::from(direct[i]);
        to_linear((to_display(f64::from(albedo_linear[i]))*sum).clamp(0.,1.)) as f32
    }))
}
#[cfg(test)]
mod tests{
    use super::*;
    fn near(a:f32,b:f32){assert!((a-b).abs()<1e-5,"{a} != {b}");}
    #[test]fn legacy_falloff(){
        near(attenuation(0.,100.).unwrap(),1.);
        near(attenuation(2500.,100.).unwrap(),0.75);
        near(attenuation(10000.,100.).unwrap(),0.);
        near(attenuation(40000.,100.).unwrap(),0.);
        assert!(attenuation(-1.,1.).is_err());assert!(attenuation(1.,0.).is_err());assert!(attenuation(f64::NAN,1.).is_err());
    }
    #[test]fn directions_and_shadow_visibility(){
        let sun=Directional{toward:[0.,0.,1.],display:[1.,0.5,0.25]};
        assert_eq!(sun.diffuse([0.,0.,1.],0.5).unwrap(),[0.5,0.25,0.125]);
        assert_eq!(sun.diffuse([0.,0.,-1.],1.).unwrap(),[0.;3]);
        assert!(sun.diffuse([0.;3],1.).is_err());assert!(sun.diffuse([0.,0.,1.],1.1).is_err());
    }
    #[test]fn point_light_relative_positions_and_flashlight_scale(){
        let p=LocalLight{position:[100000.,-200000.,300050.],range:100.,display:[1.;3],cone:None};
        near(p.diffuse([100000.,-200000.,300000.],[0.,0.,1.],1.,1.).unwrap()[0],0.75);
        near(p.diffuse([100000.,-200000.,300000.],[0.,0.,1.],1.,0.15).unwrap()[0],0.1125);
        assert_eq!(p.diffuse(p.position,[0.,0.,1.],1.,1.).unwrap(),[0.;3]);
    }
    #[test]fn squared_cone(){
        let c=Cone{axis:[0.,0.,-1.],inner_cos:0.9,outer_cos:0.5};
        near(c.factor([0.,0.,1.]).unwrap() as f32,1.);
        near(c.factor([0.,0.,0.7]).unwrap() as f32,0.25);
        near(c.factor([0.,0.,-1.]).unwrap() as f32,0.);
        assert!(Cone{inner_cos:0.5,..c}.factor([0.,0.,1.]).is_err());
    }
    #[test]fn display_diffuse_composition(){
        let a=[0.1,0.5,0.9];let same=compose_diffuse(a,[1.;3],[0.;3],1.,1.).unwrap();
        for i in 0..3{near(same[i],a[i]);}
        near(compose_diffuse([1.;3],[0.5;3],[0.;3],1.,1.).unwrap()[0],0.21404114);
        assert_eq!(compose_diffuse([1.;3],[2.;3],[1.;3],1.,1.).unwrap(),[1.;3]);
        assert!(compose_diffuse([f32::INFINITY;3],[1.;3],[1.;3],1.,1.).is_err());
    }
}
