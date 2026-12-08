//! Phase 4 preparation: CPU reference for the current four-influence skin
//! shader. Existing game animation owns joint transforms, inverse binds,
//! morphs and timing. No renderer, ECS, GPU allocation or gameplay calls.
//! Explicit row-major ABI; adapters must transpose column-major source data.
//! f64 reference arithmetic is not bit-exact GPU arithmetic.
pub const MAX_JOINTS:usize=256;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error{Invalid,Index,Overflow,MissingPalette}
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Matrix(pub [[f32;4];4]);
const _:()=assert!(std::mem::size_of::<Matrix>()==64);
impl Matrix{
    pub const IDENTITY:Self=Self([[1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.]]);
    fn valid(self)->bool{self.0.iter().flatten().all(|v|v.is_finite())}
    pub fn multiply(self,b:Self)->Result<Self,Error>{
        if !self.valid()||!b.valid(){return Err(Error::Invalid);}
        let m=Self(std::array::from_fn(|i|std::array::from_fn(|j|(0..4).map(|k|f64::from(self.0[i][k])*f64::from(b.0[k][j])).sum::<f64>() as f32)));
        m.valid().then_some(m).ok_or(Error::Overflow)
    }
    pub fn transform(self,p:[f32;4])->Result<[f32;4],Error>{
        if !self.valid()||!p.iter().all(|v|v.is_finite()){return Err(Error::Invalid);}
        let out=self.0.map(|r|(0..4).map(|i|f64::from(r[i])*f64::from(p[i])).sum::<f64>() as f32);
        out.iter().all(|v|v.is_finite()).then_some(out).ok_or(Error::Overflow)
    }
}
/// The vendored renderer computes global joint transform * inverse bind.
/// No extra model/world transform may be applied to this world-space palette.
pub fn joint_matrix(global_joint:Matrix,inverse_bind:Matrix)->Result<Matrix,Error>{global_joint.multiply(inverse_bind)}
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Influence{pub joints:[u32;4],pub weights:[f32;4]}
const _:()=assert!(std::mem::size_of::<Influence>()==32);
impl Influence{
    /// Preserve authored weights exactly; do not normalize or silently replace
    /// missing joints. All four indices must be in range even at zero weight,
    /// matching the four explicit matrix reads in skin_model.
    pub fn blend(self,palette:&[Matrix])->Result<Matrix,Error>{
        if palette.is_empty()||palette.len()>MAX_JOINTS{return Err(Error::MissingPalette);}
        if !self.weights.iter().all(|v|v.is_finite()&&*v>=0.){return Err(Error::Invalid);}
        let mut selected=[Matrix::IDENTITY;4];
        for (i,&joint) in self.joints.iter().enumerate(){
            selected[i]=*palette.get(joint as usize).ok_or(Error::Index)?;
            if !selected[i].valid(){return Err(Error::Invalid);}
        }
        let m=Matrix(std::array::from_fn(|i|std::array::from_fn(|j|(0..4).map(|k|f64::from(self.weights[k])*f64::from(selected[k].0[i][j])).sum::<f64>() as f32)));
        m.valid().then_some(m).ok_or(Error::Overflow)
    }
}
fn dot(a:[f64;3],b:[f64;3])->f64{(0..3).map(|i|a[i]*b[i]).sum()}
fn cross(a:[f64;3],b:[f64;3])->[f64;3]{[a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]]}
/// Match the vendored inverse-transpose normal path, including its explicit
/// singular-matrix identity fallback and zero-normal +Z fallback.
pub fn normal(matrix:Matrix,n:[f32;3])->Result<[f32;3],Error>{
    if !matrix.valid()||!n.iter().all(|v|v.is_finite()){return Err(Error::Invalid);}
    let col=|j:usize|->[f64;3]{std::array::from_fn(|i|f64::from(matrix.0[i][j]))};
    let a=col(0);let b=col(1);let c=col(2);
    let x=cross(b,c);let y=cross(c,a);let z=cross(a,b);let det=dot(c,z);
    let n=n.map(f64::from);
    let t=if det==0.{n}else{std::array::from_fn(|i|(x[i]*n[0]+y[i]*n[1]+z[i]*n[2])/det)};
    if !t.iter().all(|v|v.is_finite()){return Err(Error::Overflow);}
    let scale=t.iter().fold(0.0f64,|a,v|a.max(v.abs()));
    if scale==0.{return Ok([0.,0.,1.]);}
    let u=t.map(|v|v/scale);let len=dot(u,u).sqrt();
    Ok(u.map(|v|(v/len) as f32))
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct PosedVertex{pub current:[f32;4],pub previous:[f32;4],pub normal:[f32;3]}
/// A missing/invalidated previous pose uses current pose for both, as in
/// the legacy shader. The caller must validate pose identity and continuity.
/// Morph deformation, when required, is applied by the source before skinning.
pub fn pose(influence:Influence,position:[f32;3],local_normal:[f32;3],current:&[Matrix],previous:Option<&[Matrix]>)->Result<PosedVertex,Error>{
    let now=influence.blend(current)?;
    let prior=match previous{
        Some(p) if p.len()==current.len()=>influence.blend(p)?,
        Some(_)=>return Err(Error::MissingPalette),
        None=>now,
    };
    let p=[position[0],position[1],position[2],1.];
    Ok(PosedVertex{current:now.transform(p)?,previous:prior.transform(p)?,normal:normal(now,local_normal)?})
}
#[cfg(test)]
mod tests{
    use super::*;
    fn translate(x:f32,y:f32,z:f32)->Matrix{let mut m=Matrix::IDENTITY;m.0[0][3]=x;m.0[1][3]=y;m.0[2][3]=z;m}
    fn weights()->Influence{Influence{joints:[0,1,0,1],weights:[0.25,0.75,0.,0.]}}
    #[test]fn palette_order_and_no_double_world_transform(){
        let global=Matrix([[0.,-1.,0.,10.],[1.,0.,0.,20.],[0.,0.,1.,30.],[0.,0.,0.,1.]]);
        let j=joint_matrix(global,translate(2.,0.,0.)).unwrap();
        assert_eq!(j.transform([1.,0.,0.,1.]).unwrap(),[10.,23.,30.,1.]);
    }
    #[test]fn four_influences_current_and_previous(){
        let current=[translate(0.,0.,0.),translate(8.,4.,0.)];
        let previous=[translate(0.,0.,0.),translate(4.,0.,0.)];
        let p=pose(weights(),[1.,2.,3.],[0.,0.,1.],&current,Some(&previous)).unwrap();
        assert_eq!(p.current,[7.,5.,3.,1.]);assert_eq!(p.previous,[4.,2.,3.,1.]);
        assert_eq!(pose(weights(),[1.,2.,3.],[0.,0.,1.],&current,None).unwrap().previous,p.current);
        let i=Influence{joints:[0,1,2,3],weights:[0.1,0.2,0.3,0.4]};
        let v=i.blend(&[translate(0.,0.,0.),translate(10.,0.,0.),translate(20.,0.,0.),translate(30.,0.,0.)]).unwrap().transform([0.,0.,0.,1.]).unwrap();
        assert!((v[0]-20.).abs()<1e-5);
    }
    #[test]fn nonuniform_scale_and_singular_normal_fallback(){
        let m=Matrix([[2.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,4.,0.],[0.,0.,0.,1.]]);
        let n=normal(m,[1.,1.,0.]).unwrap();assert!((n[0]-0.4472136).abs()<1e-6);assert!((n[1]-0.8944272).abs()<1e-6);
        let singular=Matrix([[0.;4];4]);
        assert_eq!(normal(singular,[0.,1.,0.]).unwrap(),[0.,1.,0.]);
        assert_eq!(normal(singular,[0.;3]).unwrap(),[0.,0.,1.]);
    }
    #[test]fn zero_and_non_normalized_weights_are_not_rewritten(){
        let i=Influence{joints:[0;4],weights:[0.5,0.,0.,0.]};
        assert_eq!(i.blend(&[Matrix::IDENTITY]).unwrap().transform([2.,4.,6.,1.]).unwrap(),[1.,2.,3.,0.5]);
        let p=pose(Influence{weights:[0.;4],..i},[2.,4.,6.],[0.;3],&[Matrix::IDENTITY],None).unwrap();
        assert_eq!(p.current,[0.;4]);assert_eq!(p.normal,[0.,0.,1.]);
    }
    #[test]fn reject_invalid_palette_even_for_zero_weight(){
        assert_eq!(Influence{joints:[0,0,0,99],weights:[1.,0.,0.,0.]}.blend(&[Matrix::IDENTITY]),Err(Error::Index));
        assert!(Influence{weights:[f32::NAN;4],..weights()}.blend(&[Matrix::IDENTITY;2]).is_err());
        assert!(pose(weights(),[0.;3],[0.,0.,1.],&[Matrix::IDENTITY;2],Some(&[Matrix::IDENTITY])).is_err());
        assert!(weights().blend(&[Matrix::IDENTITY;257]).is_err());
    }
}
