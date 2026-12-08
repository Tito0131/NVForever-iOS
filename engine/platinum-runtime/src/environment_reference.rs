//! Phase 4 preparation: isolated environmental math reference derived from
//! nvforever fog.rs, water.wesl and reflection.rs. No render graph, texture
//! lookup, GPU resources, world simulation or live callers.
//! Colors use the source's linear values, distances use game units;
//! water-plane reflection uses Bevy's Y-up basis. f64 reference, not bit-exact GPU.
pub type Rgb=[f32;3];
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Overflow}
fn finite(v:&[f32])->bool{v.iter().all(|x|x.is_finite())}
fn rgb(v:Rgb)->bool{finite(&v)&&v.iter().all(|x|*x>=0.)}
fn unit(v:f32)->bool{(0. ..=1.).contains(&v)}
fn ramp(value:f32,near:f32,far:f32,floor:f64)->f64{
    ((f64::from(value)-f64::from(near))/(f64::from(far)-f64::from(near)).max(floor)).clamp(0.,1.)
}
fn smooth(x:f64)->f64{x*x*(3.-2.*x)}
fn mix(a:f64,b:f64,t:f64)->f64{a*(1.-t)+b*t}
fn out(v:[f64;3])->Result<Rgb,Error>{
    let x=v.map(|v|v as f32);rgb(x).then_some(x).ok_or(Error::Overflow)
}
/// Weather or interior distance fog. Mirrors fog.rs share(), including
/// linear fallback for nonpositive power and minimum one-unit ramp.
pub fn fog_share(near:f32,far:f32,power:f32,distance:f32,strength:f32)->Result<f32,Error>{
    if !finite(&[near,far,power,distance])||distance<0.||!unit(strength){return Err(Error::Invalid);}
    let t=ramp(distance,near,far,1.);
    let p=if power>0.{f64::from(power)}else{1.};
    Ok((t.powf(p)*f64::from(strength)) as f32)
}
/// Base distance fog only: display mode uses source gamma 2.2, NOT sRGB
/// transfer; indoor linear mode blends without gamma. Haze/aerial excluded.
pub fn fog_blend(scene:Rgb,fog:Rgb,share:f32,display:bool)->Result<Rgb,Error>{
    if !rgb(scene)||!rgb(fog)||!unit(share){return Err(Error::Invalid);}
    let t=f64::from(share);
    out(std::array::from_fn(|i|{
        let a=f64::from(scene[i]);let b=f64::from(fog[i]);
        if display{mix(a.powf(1./2.2),b.powf(1./2.2),t).powf(2.2)}else{mix(a,b,t)}
    }))
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct WaterBody{pub shallow:Rgb,pub deep:Rgb,pub near:f32,pub far:f32,pub amount:f32}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct WaterSample{pub color:Rgb,pub opacity:f32,pub transmission_tint:Rgb}
impl WaterBody{
    /// Supply source shader's fog_depth and fog_distance separately:
    /// above water, vertical depth controls color, ray length controls opacity.
    /// Below water, both must be equal to the camera/surface distance.
    /// extra_column is the source's under_fog.w > 0.5 flag, not a new setting.
    pub fn sample(self,above:bool,placed:bool,extra_column:bool,depth:f32,ray:f32)->Result<WaterSample,Error>{
        if !rgb(self.shallow)||!rgb(self.deep)||!finite(&[self.near,self.far,self.amount,depth,ray])||depth<0.||ray<0.||(!above&&depth!=ray){return Err(Error::Invalid);}
        let d=ramp(depth,self.near,self.far,1.);let r=ramp(ray,self.near,self.far,1.);
        let mut opacity=r;let mut tint=[1.;3];
        let start=self.near.max(0.);
        if above&&extra_column&&self.far>start{
            let column=smooth(((f64::from(depth)-f64::from(start))/(f64::from(self.far)-f64::from(start))).clamp(0.,1.));
            opacity+=(1.-r)*r*column;opacity=1.-(1.-opacity)*(1.-r);
            let max=self.shallow.iter().copied().fold(1e-3f32,f32::max);
            let through=(-f64::from(ray)/90.).exp();
            tint=out(self.shallow.map(|v|mix(f64::from(v)/f64::from(max)*0.62,1.,through)))?;
        }
        if above&&placed{opacity*=f64::from(self.amount.clamp(0.,1.));}
        let color=out(std::array::from_fn(|i|mix(f64::from(self.shallow[i]),f64::from(self.deep[i]),d)))?;
        Ok(WaterSample{color,opacity:opacity as f32,transmission_tint:tint})
    }
}
/// Schlick reflection share above water; source authored Fresnel amount is
/// not silently changed. The final product is clamped just as water.wesl.
pub fn reflection_share(normal_dot_view:f32,reflectivity:f32,fresnel:f32)->Result<f32,Error>{
    if !finite(&[normal_dot_view,reflectivity,fresnel]){return Err(Error::Invalid);}
    let c=f64::from(normal_dot_view.clamp(0.,1.));let schlick=0.02+0.98*(1.-c).powi(5);
    Ok((f64::from(reflectivity)*mix(1.,schlick,f64::from(fresnel))).clamp(0.,1.) as f32)
}
/// Below-water Snell-window approximation in the source shader.
pub fn underwater_reflection(normal_dot_view:f32)->Result<f32,Error>{
    if !normal_dot_view.is_finite(){return Err(Error::Invalid);}
    Ok((1.-smooth(((f64::from(normal_dot_view.clamp(0.,1.))-0.62)/0.08).clamp(0.,1.))) as f32)
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Surface{pub premultiplied:Rgb,pub alpha:f32}
/// Water-body plus reflection before distance fog and tonemapping. Do not
/// composite a pre-tonemapped transmission texture in this color space.
pub fn surface(lit:Rgb,reflected:Rgb,body_alpha:f32,reflection:f32,edge:f32)->Result<Surface,Error>{
    if !rgb(lit)||!rgb(reflected)||!unit(body_alpha)||!unit(reflection)||!unit(edge){return Err(Error::Invalid);}
    let fr=f64::from(reflection);let a=(1.-fr)*f64::from(body_alpha);let e=f64::from(edge);
    let premultiplied=out(std::array::from_fn(|i|(fr*f64::from(reflected[i])+a*f64::from(lit[i]))*e))?;
    Ok(Surface{premultiplied,alpha:((fr+a)*e) as f32})
}
/// Source viewport-relative refraction offset and half-pixel clamp.
/// Depth reconstruction and offset receiver validation remain caller-owned.
pub fn refracted_uv(uv:[f32;2],tilt:[f32;2],ray:f32,distance:f32,size:[u32;2])->Result<[f32;2],Error>{
    if !finite(&uv)||!finite(&tilt)||!finite(&[ray,distance])||ray<0.||distance<0.||size.contains(&0){return Err(Error::Invalid);}
    let scale=(f64::from(ray.min(distance))/200.).clamp(0.,1.)*0.08;
    Ok(std::array::from_fn(|i|{let half=0.5/f64::from(size[i]);(f64::from(uv[i])+f64::from(tilt[i])*scale*if i==0{1.}else{-1.}).clamp(half,1.-half) as f32}))
}
/// Reflect a position across a horizontal Y-up plane, not a full mirrored
/// camera/projection. Preserve reflection handedness in the future adapter.
pub fn mirror_position(position:[f32;3],height:f32)->Result<[f32;3],Error>{
    if !finite(&position)||!height.is_finite(){return Err(Error::Invalid);}
    let p=[position[0],(2.*f64::from(height)-f64::from(position[1])) as f32,position[2]];
    finite(&p).then_some(p).ok_or(Error::Overflow)
}
#[cfg(test)]
mod tests{
    use super::*;
    fn close(a:f32,b:f32){assert!((a-b).abs()<1e-5,"{a} != {b}");}
    fn body()->WaterBody{WaterBody{shallow:[0.2,0.4,0.6],deep:[0.6,0.2,0.1],near:0.,far:100.,amount:0.75}}
    #[test]fn fog_power_and_colors(){
        close(fog_share(0.,100.,2.,50.,1.).unwrap(),0.25);
        close(fog_share(0.,100.,0.,50.,0.8).unwrap(),0.4);
        assert_eq!(fog_share(10.,10.,1.,10.,1.).unwrap(),0.);
        assert_eq!(fog_blend([0.;3],[1.;3],0.5,false).unwrap(),[0.5;3]);
        close(fog_blend([0.;3],[1.;3],0.5,true).unwrap()[0],0.21763764);
    }
    #[test]fn separate_depth_ray_and_placed_cap(){
        let shallow=body().sample(true,false,false,25.,100.).unwrap();
        close(shallow.color[0],0.3);assert_eq!(shallow.opacity,1.);
        assert_eq!(body().sample(true,true,false,25.,100.).unwrap().opacity,0.75);
        assert_eq!(body().sample(false,true,false,100.,100.).unwrap().opacity,1.);
        assert!(body().sample(false,false,false,25.,100.).is_err());
    }
    #[test]fn enhanced_column_and_tint_endpoints(){
        let a=body().sample(true,false,true,0.,0.).unwrap();assert_eq!(a.opacity,0.);assert_eq!(a.transmission_tint,[1.;3]);
        let mid=body().sample(true,false,true,50.,50.).unwrap();close(mid.opacity,0.8125);assert!(mid.transmission_tint.iter().all(|&v|v<1.));
        assert_eq!(body().sample(true,false,true,100.,100.).unwrap().opacity,1.);
    }
    #[test]fn reflection_and_surface(){
        close(reflection_share(1.,1.,1.).unwrap(),0.02);close(reflection_share(0.,1.,1.).unwrap(),1.);
        close(reflection_share(1.,0.4,0.).unwrap(),0.4);close(underwater_reflection(0.66).unwrap(),0.5);
        assert_eq!(underwater_reflection(0.5).unwrap(),1.);assert_eq!(underwater_reflection(0.8).unwrap(),0.);
        let s=surface([1.,0.,0.],[0.,1.,0.],0.5,0.5,0.5).unwrap();
        assert_eq!(s,Surface{premultiplied:[0.125,0.25,0.],alpha:0.375});
    }
    #[test]fn refraction_viewport_and_mirror(){
        let uv=refracted_uv([0.5,0.5],[1.,1.],100.,1000.,[100,200]).unwrap();close(uv[0],0.54);close(uv[1],0.46);
        let uv=refracted_uv([0.,1.],[-1.,-1.],200.,200.,[100,200]).unwrap();close(uv[0],0.005);close(uv[1],0.9975);
        let p=[100000.,10.,-200000.];let m=mirror_position(p,2.).unwrap();assert_eq!(m,[100000.,-6.,-200000.]);assert_eq!(mirror_position(m,2.).unwrap(),p);
        assert!(refracted_uv([0.;2],[0.;2],1.,1.,[0,100]).is_err());assert!(fog_share(0.,1.,f32::NAN,1.,1.).is_err());
    }
}
