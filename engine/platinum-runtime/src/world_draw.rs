//! Local asset coordinates -> Metal clip coordinates for sampled rigid draws.
//! The scene affine already converts the world basis; never rotate vertices again.
//! Forward-Z [0,1] depth, explicit row-major ABI; not legacy reversed-Z parity.
use crate::scene::{Affine,Camera,spatial::View};
pub fn clip_rows(c:Camera,a:Affine)->Option<[[f32;4];4]>{
    View::new(c).ok()?;
    let f=c.forward.map(f64::from);let up=c.up.map(f64::from);
    let dot=|x:[f64;3],y:[f64;3]|x.iter().zip(y).map(|(&x,y)|x*y).sum::<f64>();
    let cross=|x:[f64;3],y:[f64;3]|[x[1]*y[2]-x[2]*y[1],x[2]*y[0]-x[0]*y[2],x[0]*y[1]-x[1]*y[0]];
    let unit=|x:[f64;3]|{let n=dot(x,x).sqrt();x.map(|v|v/n)};
    let f=unit(f);let r=unit(cross(f,up));let u=cross(r,f);
    let tan=(f64::from(c.vertical_fov_rad)*0.5).tan();let n=f64::from(c.near);let far=f64::from(c.far);
    let q=far/(far-n);
    // Subtract the camera before projection using f64, avoiding cancellation
    // of large world translations in a GPU f32 matrix multiply.
    let relative:[f64;3]=std::array::from_fn(|i|f64::from(a.rows[i][3])-f64::from(c.position[i]));
    let project=|axis:[f64;3]|-> [f64;4]{
        std::array::from_fn(|j|if j==3{dot(axis,relative)}else{dot(axis,std::array::from_fn(|i|f64::from(a.rows[i][j])))})
    };
    let x=project(r).map(|v|v/(tan*f64::from(c.aspect)));
    let y=project(u).map(|v|v/tan);
    let w=project(f);let mut z=w.map(|v|v*q);z[3]-=n*q;
    let rows=[x,y,z,w].map(|row|row.map(|v|v as f32));
    rows.iter().flatten().all(|v|v.is_finite()).then_some(rows)
}
#[cfg(test)]
mod tests{
    use super::*;
    fn camera()->Camera{Camera{position:[10.,20.,30.],forward:[0.,1.,0.],up:[0.,0.,1.],vertical_fov_rad:std::f32::consts::FRAC_PI_2,aspect:2.,near:1.,far:10.}}
    fn at(p:[f32;3])->Affine{let mut a=Affine::IDENTITY;for (r,v) in a.rows.iter_mut().zip(p){r[3]=v;}a}
    fn apply(m:[[f32;4];4],p:[f32;3])->[f32;4]{m.map(|r|r[0]*p[0]+r[1]*p[1]+r[2]*p[2]+r[3])}
    #[test]fn camera_projection_and_depth(){
        let c=camera();let m=clip_rows(c,at(c.position)).unwrap();
        let near=apply(m,[0.,1.,0.]);assert!(near[2].abs()<1e-6&&near[3]==1.);
        let far=apply(m,[0.,10.,0.]);assert!((far[2]/far[3]-1.).abs()<1e-6);
        let p=apply(m,[2.,2.,1.]);assert!((p[0]/p[3]-0.5).abs()<1e-6&&(p[1]/p[3]-0.5).abs()<1e-6);
        assert!(apply(m,[0.,-1.,0.])[3]<0.);
    }
    #[test]fn preserve_local_basis_and_relative_translation(){
        let c=camera();let a=Affine{rows:[[0.,-2.,0.,12.],[1.,0.,0.,24.],[0.,0.,3.,31.]]};
        let m=clip_rows(c,a).unwrap();let p=apply(m,[1.,0.,0.]);
        let expected=View::new(c).unwrap().project([12.,25.,31.]).unwrap();
        assert!((p[0]/p[3]-expected.ndc[0]).abs()<1e-6&&(p[1]/p[3]-expected.ndc[1]).abs()<1e-6);
        let mut bad=a;bad.rows[0][0]=f32::NAN;assert!(clip_rows(c,bad).is_none());
    }
}
