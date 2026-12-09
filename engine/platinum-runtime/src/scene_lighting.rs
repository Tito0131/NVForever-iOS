//! Fixed source sample with camera exposure; clustering and shadow evaluation remain separate.
pub const DIRECTIONAL_CAP:usize=4;
pub const LOCAL_CAP:usize=32;
pub const LIGHT_CAP:usize=DIRECTIONAL_CAP+LOCAL_CAP;
pub const SHADOW:u32=1;
pub const CONTACT:u32=2;
pub const FLASHLIGHT:u32=4;
pub const VOLUMETRIC:u32=8;
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct LightUniform{
    pub position_range:[f32;4],pub direction_kind:[f32;4],pub color:[f32;4],pub cone:[f32;4],pub flags:[u32;4],
}
const _:()=assert!(std::mem::size_of::<LightUniform>()==80);
const EMPTY:LightUniform=LightUniform{position_range:[0.;4],direction_kind:[0.;4],color:[0.;4],cone:[0.;4],flags:[0;4]};
fn unit(v:[f32;3])->Option<[f32;3]>{
    if !v.iter().all(|x|x.is_finite()){return None;}
    let d=v.iter().map(|&x|f64::from(x).powi(2)).sum::<f64>().sqrt();
    if d<=1e-12{return None;}Some(v.map(|x|(f64::from(x)/d)as f32))
}
fn light_color(rgb:[f32;3],intensity:f32,divisor:f64)->Option<[f32;4]>{
    if !intensity.is_finite()||intensity<0.||!rgb.iter().all(|&v|v.is_finite()&&v>=0.){return None;}
    let c=rgb.map(|x|(f64::from(x)*f64::from(intensity)/divisor)as f32);
    c.iter().all(|x|x.is_finite()).then_some([c[0],c[1],c[2],0.])
}
pub fn game_relative(world:[f32;3],camera:[f32;3])->Option<[f32;3]>{
    let a=[world[0],-world[2],world[1]];
    let p:[f32;3]=std::array::from_fn(|i|(f64::from(a[i])-f64::from(camera[i]))as f32);
    p.iter().all(|v|v.is_finite()).then_some(p)
}
impl LightUniform{
    pub fn directional(toward:[f32;3],rgb:[f32;3],lux:f32,flags:u32)->Option<Self>{
        let d=unit(toward)?;
        Some(Self{direction_kind:[d[0],d[1],d[2],0.],color:light_color(rgb,lux,std::f64::consts::PI)?,flags:[flags,0,0,0],..EMPTY})
    }
    pub fn local(position:[f32;3],range:f32,radius:f32,rgb:[f32;3],lumens:f32,spot:Option<([f32;3],f32,f32)>,flags:u32)->Option<Self>{
        if !position.iter().all(|v|v.is_finite())||!range.is_finite()||range<=0.||!radius.is_finite()||radius<0.{return None;}
        let (dir,cone)=if let Some((axis,inner,outer))=spot{
            if !inner.is_finite()||!outer.is_finite()||inner<0.||outer<=0.{return None;}
            let outer=outer.min(std::f32::consts::FRAC_PI_2-1e-4);
            let inner=inner.min(outer);let d=unit(axis)?;
            let scale=1./(inner.cos()-outer.cos()).max(1e-4);
            ([d[0],d[1],d[2],2.],[scale,-outer.cos()*scale,radius,0.])
        }else{([0.,0.,0.,1.],[0.,0.,radius,0.])};
        Some(Self{position_range:[position[0],position[1],position[2],range],direction_kind:dir,color:light_color(rgb,lumens,4.*std::f64::consts::PI.powi(2))?,cone,flags:[flags,0,0,0]})
    }
}
#[repr(C)]
#[derive(Clone,Copy)]
pub struct DiffusePacket{
    pub header:super::lit_raster_reference::LightHeader,
    pub lights:[LightUniform;LIGHT_CAP],
}
const _:()=assert!(std::mem::size_of::<DiffusePacket>()==2912&&std::mem::offset_of!(DiffusePacket,lights)==32);
#[derive(Clone,Copy)]
pub struct LightSample{
    pub ambient:Option<[f32;4]>,pub exposure:Option<f32>,pub display_model:bool,pub directional:[LightUniform;DIRECTIONAL_CAP],
    pub local:[LightUniform;LOCAL_CAP],pub directional_count:usize,pub local_count:usize,
    pub rejected:u32,pub overflow:u32,pub unsupported:u32,pub visits:u32,pub visit_limit:bool,
}
impl LightSample{
    pub fn new()->Self{Self{ambient:None,exposure:None,display_model:false,directional:[EMPTY;DIRECTIONAL_CAP],local:[EMPTY;LOCAL_CAP],directional_count:0,local_count:0,rejected:0,overflow:0,unsupported:0,visits:0,visit_limit:false}}
    pub fn set_ambient(&mut self,rgba:[f32;4],brightness:f32,physical:bool){
        if !brightness.is_finite()||brightness<0.||!rgba.iter().all(|v|v.is_finite())||rgba[..3].iter().any(|&v|v<0.){self.rejected+=1;return;}
        let c=rgba.map(|x|x*brightness);
        if !c.iter().all(|v|v.is_finite()){self.rejected+=1;return;}
        self.display_model=!physical&&c[3]<0.;self.ambient=Some(c);
    }
    pub fn push(&mut self,light:Option<LightUniform>){
        let Some(l)=light else{self.rejected=self.rejected.saturating_add(1);return;};
        if l.direction_kind[3]==0.{
            if let Some(s)=self.directional.get_mut(self.directional_count){*s=l;self.directional_count+=1;}else{self.overflow=self.overflow.saturating_add(1);}
        }else if let Some(s)=self.local.get_mut(self.local_count){*s=l;self.local_count+=1;}else{self.overflow=self.overflow.saturating_add(1);}
    }
    pub fn set_exposure(&mut self,exposure:f32){self.exposure=(exposure.is_finite()&&exposure>0.).then_some(exposure);}
    /// A bounded unshadowed diffuse diagnostic only. Never assume visibility,
    /// truncate lights, invent exposure or substitute another lighting model.
    pub fn diffuse_packet(&self)->Option<DiffusePacket>{
        if !self.complete_source()||self.directional_count>DIRECTIONAL_CAP||self.local_count>LOCAL_CAP{return None;}
        let ambient=self.ambient?;let exposure=self.exposure?;
        if !exposure.is_finite()||exposure<=0.||!ambient[..3].iter().all(|v|v.is_finite()&&*v>=0.){return None;}
        let count=self.directional_count+self.local_count;
        let mut lights=[EMPTY;LIGHT_CAP];
        for (dst,src) in lights.iter_mut().zip(self.directional[..self.directional_count].iter().chain(&self.local[..self.local_count])){
            if src.flags!=[0;4]{return None;}*dst=*src;
        }
        Some(DiffusePacket{header:super::lit_raster_reference::LightHeader{ambient_exposure:[ambient[0],ambient[1],ambient[2],exposure],counts:[count as u32,0,0,0]},lights})
    }
    /// Source coverage only, never shading admission.
    pub fn complete_source(&self)->bool{self.ambient.is_some()&&self.display_model&&self.rejected==0&&self.overflow==0&&self.unsupported==0&&!self.visit_limit}
    pub fn shadow_required(&self)->usize{self.directional[..self.directional_count].iter().chain(&self.local[..self.local_count]).filter(|l|l.flags[0]&(SHADOW|CONTACT)!=0).count()}
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn diffuse_packet_requires_exact_supported_source(){
        let mut s=LightSample::new();s.set_ambient([0.2,0.3,0.4,-1.],2.,false);
        assert!(s.diffuse_packet().is_none());s.set_exposure(f32::NAN);assert!(s.diffuse_packet().is_none());
        s.set_exposure(0.75);let empty=s.diffuse_packet().unwrap();assert_eq!(empty.header.counts,[0;4]);
        let local=LightUniform::local([1.,2.,3.],16.,0.,[1.;3],1.,None,0).unwrap();
        let sun=LightUniform::directional([0.,0.,1.],[1.;3],1.,0).unwrap();
        s.push(Some(local));s.push(Some(sun));let p=s.diffuse_packet().unwrap();
        assert_eq!(p.header.ambient_exposure,[0.4,0.6,0.8,0.75]);assert_eq!(p.header.counts,[2,0,0,0]);assert_eq!(p.lights[0],sun);assert_eq!(p.lights[1],local);
        let mut shadow=s;shadow.push(LightUniform::directional([0.,0.,1.],[1.;3],1.,SHADOW));assert!(shadow.diffuse_packet().is_none());
        let mut unsupported=s;unsupported.unsupported=1;assert!(unsupported.diffuse_packet().is_none());
        let mut physical=s;physical.display_model=false;assert!(physical.diffuse_packet().is_none());
        let mut overflow=s;overflow.overflow=1;assert!(overflow.diffuse_packet().is_none());
        let mut invalid=s;invalid.directional_count=DIRECTIONAL_CAP+1;assert!(invalid.diffuse_packet().is_none());
    }
    #[test]fn units_coordinates_and_cone(){
        let p=game_relative([1002.,30.,-2004.],[1000.,2000.,20.]).unwrap();assert_eq!(p,[2.,4.,10.]);
        let d=LightUniform::directional([0.,0.,2.],[1.,0.5,0.],std::f32::consts::PI,SHADOW).unwrap();
        assert_eq!(d.direction_kind,[0.,0.,1.,0.]);assert!((d.color[0]-1.).abs()<1e-6);
        let l=LightUniform::local(p,16.,0.5,[1.;3],4.*std::f32::consts::PI.powi(2),Some(([0.,1.,0.],0.3,0.6)),0).unwrap();
        assert!((l.color[0]-1.).abs()<1e-6);assert!((0.6f32.cos()*l.cone[0]+l.cone[1]).abs()<1e-5);
        assert!(LightUniform::local(p,0.,0.,[1.;3],1.,None,0).is_none());
        let mut s=LightSample::new();s.set_ambient([0.2,0.3,0.4,-1.],2.,false);s.push(Some(d));assert!(s.complete_source());assert_eq!(s.shadow_required(),1);
        for _ in 0..=LOCAL_CAP{s.push(Some(l));}assert_eq!(s.local_count,LOCAL_CAP);assert_eq!(s.overflow,1);assert!(!s.complete_source());
    }
}
