//! Bounded standalone GPU comparison packet. Expected output is generated
//! by the actual Phase 4 CPU references, not a second shader implementation.
use super::{particle_instance_reference::{Instance,Basis},skinning_reference::{Matrix,Influence,pose},graphics_target_reference::ViewUniform,display_light_reference as light,environment_reference as env};
#[repr(C)]
#[derive(Clone,Copy)]
pub struct GraphicsFixture{
    pub status:i32,
    pub particles:[Instance;3],pub basis:[[f32;4];2],
    pub palette:[Matrix;4],pub influences:[Influence;5],
    pub positions:[[f32;4];5],pub normals:[[f32;4];5],
    pub view:ViewUniform,
    pub particle_expected:[[f32;4];24],pub skin_expected:[[f32;4];10],pub math_expected:[[f32;4];3],
}
const _:()=assert!(std::mem::size_of::<GraphicsFixture>()==1468);
const _:()=assert!(std::mem::offset_of!(GraphicsFixture,particle_expected)==876);
fn point(v:[f32;3],w:f32)->[f32;4]{[v[0],v[1],v[2],w]}
pub fn fixture()->GraphicsFixture{
    let template=Instance{center_half:[4.,-2.,7.,2.],sin_cos:[0.,1.],rect:[0.25,0.5,0.125,0.25],color:[0.7,0.5,0.9,0.6]};
    let particles=[template,Instance{sin_cos:[1.,0.],..template},Instance{center_half:[-3.,5.,1.,-1.5],sin_cos:[0.6,0.8],..template}];
    let palette=[Matrix::IDENTITY,Matrix([[2.,0.,0.,4.],[0.,3.,0.,-2.],[0.,0.,0.5,1.],[0.,0.,0.,1.]]),
        Matrix([[0.,-1.,0.,2.],[1.,0.,0.,1.],[0.,0.,1.,-3.],[0.,0.,0.,1.]]),
        Matrix([[0.,0.,0.,3.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.]])];
    let influences=[Influence{joints:[0,0,0,0],weights:[1.,0.,0.,0.]},
        Influence{joints:[0,1,2,3],weights:[0.1,0.4,0.3,0.2]},
        Influence{joints:[3,0,0,0],weights:[1.,0.,0.,0.]},
        Influence{joints:[1,0,0,0],weights:[1.,0.,0.,0.]},
        Influence{joints:[0,4,0,0],weights:[1.,0.,0.,0.]}];
    let mut out=GraphicsFixture{status:-1,particles,basis:[[0.,1.,0.,0.],[0.,0.,1.,0.]],palette,influences,
        positions:[[2.,-3.,4.,1.];5],normals:[[0.3,0.4,0.5,0.],[1.,2.,3.,0.],[1.,2.,3.,0.],[0.;4],[1.,0.,0.,0.]],
        view:ViewUniform{clip_rows:[[2.,0.,0.,0.5],[0.,3.,0.,-0.25],[0.,0.,0.5,0.],[0.,0.,1.,1.]],camera_origin:[1024.,-2048.,4096.,0.],viewport:[0.,0.,128.,128.]},
        particle_expected:[[0.;4];24],skin_expected:[[0.;4];10],math_expected:[[0.;4];3]};
    let Ok(basis)=Basis::new([0.,1.,0.],[0.,0.,1.],[1.,0.,0.])else{return out;};
    for (i,p) in particles.into_iter().enumerate(){
        let Ok(vertices)=p.expand(basis)else{return out;};
        for (j,v) in vertices.into_iter().enumerate(){out.particle_expected[i*8+j*2]=point(v.position,1.);out.particle_expected[i*8+j*2+1]=[v.uv[0],v.uv[1],0.,0.];}
    }
    for i in 0..5{
        let p=out.positions[i];let n=out.normals[i];
        match pose(influences[i],[p[0],p[1],p[2]],[n[0],n[1],n[2]],&palette,None){
            Ok(v) if i<4=>{out.skin_expected[i*2]=v.current;out.skin_expected[i*2+1]=point(v.normal,1.);}
            Err(super::skinning_reference::Error::Index) if i==4=>{}, // shader rejection sentinel
            _=>return out,
        }
    }
    let (Ok(att),Ok(fog),Ok(face),Ok(graze),Ok(diffuse))=(light::attenuation(2500.,100.),env::fog_share(0.,100.,2.,50.,1.),env::reflection_share(1.,1.,1.),env::reflection_share(0.,1.,1.),light::compose_diffuse([1.;3],[0.5;3],[0.;3],1.,1.))else{return out;};
    if !out.view.valid(){return out;}
    let Ok(clip)=Matrix(out.view.clip_rows).transform([1.,2.,3.,1.])else{return out;};
    out.math_expected=[[att,fog,face,graze],point(diffuse,1.),clip];out.status=0;out
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn fixture_is_complete_and_nontrivial(){
        let f=fixture();assert_eq!(f.status,0);
        assert_eq!(f.particle_expected[0],[4.,-4.,5.,1.]);
        assert_eq!(f.particle_expected[8],[4.,0.,5.,1.]);
        assert_ne!(f.particle_expected[16],f.particle_expected[0]);
        assert_eq!(f.skin_expected[0],[2.,-3.,4.,1.]);
        assert_eq!(f.skin_expected[7],[0.,0.,1.,1.]);
        assert_eq!(f.skin_expected[8..10],[[0.;4];2]);
        assert_eq!(f.math_expected[0],[0.75,0.25,0.02,1.]);
        assert_eq!(f.math_expected[2],[2.5,5.75,1.5,4.]);
    }
}
