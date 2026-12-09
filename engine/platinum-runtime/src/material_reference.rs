//! Source material metadata and a deliberately limited prelighting color
//! reference. No inferred sampler, lighting model or final-pixel parity.
pub const DIFFUSE:u32=1;
pub const MASK:u32=2;
pub const UNLIT:u32=4;
pub const FOG:u32=8;
pub const DOUBLE_SIDED:u32=16;
pub const FLIP_NORMAL_Y:u32=32;
pub const HARD_EDGES:u32=64;
pub const SHADE_LIGHT:u32=128;
// Requirements which the present diffuse-only path cannot satisfy.
pub const NORMAL_MAP:u32=1;
pub const EMISSIVE:u32=2;
pub const PBR_MAPS:u32=4;
pub const SPECIAL:u32=8;
pub const SECOND_UV:u32=16;
pub const SOFT_MASK:u32=32;
pub const VERTEX_DISPLAY:u32=64;
pub const TRANSMISSION:u32=128;
pub const PBR_FEATURES:u32=256;
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct MaterialUniform{
    pub base:[f32;4],pub emissive:[f32;4],pub parameters:[f32;4],
    pub uv_rows:[[f32;4];2],pub emissive_rule:[f32;4],pub flags:[u32;4],
}
const _:()=assert!(std::mem::size_of::<MaterialUniform>()==112);
const _:()=assert!(std::mem::offset_of!(MaterialUniform,uv_rows)==48);
const _:()=assert!(std::mem::offset_of!(MaterialUniform,flags)==96);
impl MaterialUniform{
    pub fn valid(&self)->bool{
        self.base.iter().chain(self.emissive.iter()).chain(self.parameters.iter()).chain(self.uv_rows.iter().flatten()).chain(self.emissive_rule.iter()).all(|v|v.is_finite())
        && self.base.iter().all(|&v|v>=0.)&&self.base[3]<=1.
        &&self.emissive[..3].iter().all(|&v|v>=0.)
        &&(0. ..=1.).contains(&self.parameters[0])
        &&self.parameters[1..].iter().all(|&v|v>=0.)
        &&self.uv_rows.iter().all(|r|r[3]==0.)
        &&self.flags[0]&!255==0&&self.flags[1]&!511==0&&self.flags[2]<=2&&self.flags[3]==0
    }
    /// This only admits the basic albedo/alpha subexpression. It says
    /// nothing about sampler, culling, fog, exposure or full shading parity.
    pub fn basic_color_supported(&self)->bool{self.valid()&&self.flags[1]==0}
    pub fn uv(&self,uv:[f32;2])->Option<[f32;2]>{
        if !self.valid()||!uv.iter().all(|v|v.is_finite()){return None;}
        let out=self.uv_rows.map(|r|r[0]*uv[0]+r[1]*uv[1]+r[2]);
        out.iter().all(|v|v.is_finite()).then_some(out)
    }
    /// Caller supplies linear sampled texel, or None only for an absent map.
    /// Opaque ignores alpha; mask equality survives and writes alpha 1.
    /// Ok(None) is a discarded fragment, Err is unsupported/invalid.
    pub fn prelight(&self,vertex:[f32;4],texel:Option<[f32;4]>)->Result<Option<[f32;4]>,()>{
        if !self.basic_color_supported()||texel.is_some()!=(self.flags[0]&DIFFUSE!=0){return Err(());}
        let texel=texel.unwrap_or([1.;4]);
        if !vertex.iter().chain(texel.iter()).all(|&v|v.is_finite()&&v>=0.)||vertex[3]>1.||texel[3]>1.{return Err(());}
        let mut color:[f32;4]=std::array::from_fn(|i|self.base[i]*vertex[i]*texel[i]);
        if !color.iter().all(|v|v.is_finite()){return Err(());}
        if self.flags[0]&MASK!=0&&color[3]<self.parameters[0]{return Ok(None);}
        color[3]=1.;Ok(Some(color))
    }
}
#[cfg(test)]mod tests{
    use super::*;
    fn mat()->MaterialUniform{MaterialUniform{base:[0.5,0.25,1.,0.5],emissive:[0.,0.,0.,1.],parameters:[0.25,0.5,0.,0.5],uv_rows:[[2.,0.,0.25,0.],[0.,0.5,-0.25,0.]],emissive_rule:[0.;4],flags:[DIFFUSE|MASK,0,2,0]}}
    #[test]fn source_color_product_and_exact_cutoff(){
        let mut m=mat();assert_eq!(m.uv([0.25,0.5]),Some([0.75,0.]));
        assert_eq!(m.prelight([0.5,1.,0.25,1.],Some([0.5,0.5,0.5,0.5])),Ok(Some([0.125,0.125,0.125,1.])));
        assert_eq!(m.prelight([1.;4],Some([1.,1.,1.,0.49])),Ok(None));
        assert!(m.prelight([1.;4],None).is_err());
        m.flags[0]=0;assert_eq!(m.prelight([1.,1.,1.,0.],None),Ok(Some([0.5,0.25,1.,1.])));
        m.flags[1]=NORMAL_MAP;assert!(m.prelight([1.;4],None).is_err());
        m.flags[1]=0;m.base[0]=f32::NAN;assert!(!m.valid());
    }
}
