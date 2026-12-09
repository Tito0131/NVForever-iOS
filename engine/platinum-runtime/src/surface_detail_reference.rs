//! Source-faithful MikkTSpace reconstruction and isotropic display BRDF
//! subexpressions. Explicit DFG inputs; no assumption about live LUT selection.
const CASES:usize=8;
#[repr(C)]
#[derive(Clone,Copy,Debug)]
pub struct Input{
    pub normal:[f32;4],pub tangent:[f32;4],pub texel:[f32;4],
    pub view:[f32;4],pub light:[f32;4],pub params:[f32;4],
    pub dfg:[f32;4],pub flags:[u32;4],
}
const _:()=assert!(std::mem::size_of::<Input>()==128);
#[repr(C)]
#[derive(Clone,Copy)]
pub struct Fixture{pub status:i32,pub inputs:[Input;CASES],pub expected:[[f32;4];CASES*2]}
const _:()=assert!(std::mem::size_of::<Fixture>()==1284);
const _:()=assert!(std::mem::offset_of!(Fixture,expected)==1028);
fn xyz(v:[f32;4])->[f64;3]{[v[0]as f64,v[1]as f64,v[2]as f64]}
fn dot(a:[f64;3],b:[f64;3])->f64{(0..3).map(|j|a[j]*b[j]).sum()}
fn unit(a:[f64;3])->Option<[f64;3]>{let d=dot(a,a).sqrt();(d.is_finite()&&d>1e-12).then(||a.map(|v|v/d))}
fn cross(a:[f64;3],b:[f64;3])->[f64;3]{[a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]]}
pub fn evaluate(i:Input)->Option<[[f32;4];2]>{
    if ![i.normal,i.tangent,i.texel,i.view,i.light,i.params,i.dfg].iter().flatten().all(|x|x.is_finite())
        ||i.flags.iter().any(|&v|v>1)||i.texel.iter().any(|&x|!(0. ..=1.).contains(&x))
        ||i.params.iter().any(|&x|x<0.)||i.dfg[0]<=0.||i.dfg[1]<=0.{return None;}
    let n=xyz(i.normal);let t=xyz(i.tangent);let b=cross(n,t).map(|v|v*f64::from(i.tangent[3]));
    let mut nt=xyz(i.texel).map(|x|2.*x-1.);
    if i.flags[0]!=0{nt[2]=(1.-nt[0]*nt[0]-nt[1]*nt[1]).max(0.).sqrt();}
    if i.flags[1]!=0{nt[1]= -nt[1];}
    if i.flags[2]!=0{nt=nt.map(|v|-v);}
    // Do not normalize the interpolated basis before reconstruction.
    let n=unit(std::array::from_fn(|j|nt[0]*t[j]+nt[1]*b[j]+nt[2]*n[j]))?;
    let v=unit(xyz(i.view))?;let l=unit(xyz(i.light))?;
    let h=unit(std::array::from_fn(|j|v[j]+l[j]))?;
    let nv=dot(n,v).max(0.0001);let nl=dot(n,l).clamp(0.,1.);let nh=dot(n,h).clamp(0.,1.);
    let rough=f64::from(i.params[0]).clamp(0.089,1.).powi(2);
    let r=f64::from(i.params[1])*if i.flags[3]!=0{f64::from(i.texel[3])*0.5}else{1.};
    let f0=0.16*r*r;
    let a2=rough*rough;
    let d=a2/(std::f64::consts::PI*(1.+nh*nh*(a2-1.)).powi(2));
    let vis=0.5/(nl*(nv*nv*(1.-a2)+a2).sqrt()+nv*(nl*nl*(1.-a2)+a2).sqrt());
    let fr=f64::from(i.params[2])*d*vis*f0*(1.+f0*(1./(f64::from(i.dfg[0])+f64::from(i.dfg[1]))-1.));
    let rgb=(f64::from(i.params[3])*f64::from(i.dfg[2])).max(0.).powf(2.2);
    let out=[[n[0]as f32,n[1]as f32,n[2]as f32,f0 as f32],[d as f32,vis as f32,fr as f32,(fr*nl*rgb)as f32]];
    out.iter().flatten().all(|x|x.is_finite()).then_some(out)
}
pub fn fixture()->Fixture{
    let base=Input{normal:[0.1,0.05,0.85,0.],tangent:[0.9,0.12,0.08,1.],
        texel:[0.68,0.32,0.92,0.65],view:[0.2,-0.1,1.,0.],light:[0.4,0.15,1.,0.],
        params:[0.48,0.8,1.,0.65],dfg:[0.72,0.04,1.25,0.],flags:[0;4]};
    let mut inputs=[base;CASES];
    inputs[1].flags=[1,1,0,0];inputs[2].tangent[3]=-1.;inputs[2].flags=[0,1,0,1];
    inputs[3].flags=[1,0,0,1];inputs[3].texel=[0.98,0.96,0.,0.4];
    inputs[4].flags=[0,1,1,0];inputs[4].view=[-0.2,0.1,-1.,0.];inputs[4].light=[-0.4,-0.15,-1.,0.];
    inputs[5].flags=[0,0,0,1];inputs[5].texel[3]=0.;
    inputs[6].params[0]=0.03;inputs[6].params[1]=0.3;inputs[6].texel=[0.5,0.5,1.,1.];
    inputs[7].params[3]=0.12;inputs[7].dfg=[0.45,0.02,0.6,0.];inputs[7].params[0]=0.9;
    let mut f=Fixture{status:-1,inputs,expected:[[0.;4];CASES*2]};
    for (j,&i) in inputs.iter().enumerate(){let Some(r)=evaluate(i)else{return f;};f.expected[j*2]=r[0];f.expected[j*2+1]=r[1];}
    f.status=0;f
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn source_rules_and_mask(){
        let f=fixture();assert_eq!(f.status,0);
        assert_ne!(f.expected[0][..3],f.expected[2][..3]);
        assert_eq!(f.expected[10][3],0.);assert_eq!(f.expected[11][2],0.);
        assert!(f.expected[0][3]>f.expected[4][3]);
        for p in f.expected.chunks_exact(2){let n=p[0];assert!((n[..3].iter().map(|v|v*v).sum::<f32>()-1.).abs()<1e-5);}
    }
}
