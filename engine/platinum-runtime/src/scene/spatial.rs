//! CPU coordinate and camera contracts. No GPU matrix ABI or culling policy.
//! Legacy nvf-play/space.rs: game (x,y,z) -> Bevy (x,z,-y), same game units.
use super::{Affine,Bounds,Camera};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum SpatialError{NonFinite,InvalidBounds,InvalidCamera,BehindCamera}
fn narrow(v:f64)->Result<f32,SpatialError>{
    let n=v as f32;if n.is_finite(){Ok(n)}else{Err(SpatialError::NonFinite)}
}
pub fn legacy_to_game(v:[f32;3])->Result<[f32;3],SpatialError>{
    if !v.iter().all(|x|x.is_finite()){return Err(SpatialError::NonFinite);}
    Ok([v[0],-v[2],v[1]])
}
pub fn game_to_legacy(v:[f32;3])->Result<[f32;3],SpatialError>{
    if !v.iter().all(|x|x.is_finite()){return Err(SpatialError::NonFinite);}
    Ok([v[0],v[2],-v[1]])
}
/// Input maps unchanged local mesh coordinates into legacy world space.
/// Convert WORLD basis only; never also rotate the local asset basis here.
pub fn legacy_world_affine(a:Affine)->Result<Affine,SpatialError>{
    if !a.valid(){return Err(SpatialError::NonFinite);}
    Ok(Affine{rows:[a.rows[0],a.rows[2].map(|v|-v),a.rows[1]]})
}
pub fn legacy_world_bounds(b:Bounds)->Result<Bounds,SpatialError>{
    if !b.valid(){return Err(SpatialError::InvalidBounds);}
    Ok(Bounds{min:[b.min[0],-b.max[2],b.min[1]],max:[b.max[0],-b.min[2],b.max[1]]})
}
/// Analytic affine AABB (center/extent) with f64 intermediate arithmetic.
/// Conservative outward rounding to f32, including mirrored and sheared axes.
/// Visual bounds only, never a physics or hit-volume replacement.
pub fn transform_bounds(a:Affine,b:Bounds)->Result<Bounds,SpatialError>{
    if !a.valid(){return Err(SpatialError::NonFinite);}
    if !b.valid(){return Err(SpatialError::InvalidBounds);}
    let center:[f64;3]=std::array::from_fn(|i|(f64::from(b.min[i])+f64::from(b.max[i]))*0.5);
    let extent:[f64;3]=std::array::from_fn(|i|(f64::from(b.max[i])-f64::from(b.min[i]))*0.5);
    let mut min=[0.0;3];let mut max=[0.0;3];
    for i in 0..3{
        let row=a.rows[i];let mut c=f64::from(row[3]);let mut e=0.0;
        for j in 0..3{c+=f64::from(row[j])*center[j];e+=f64::from(row[j]).abs()*extent[j];}
        // Pad for accumulated f64 rounding/cancellation before outward cast.
        let scale=f64::from(row[3]).abs()+(0..3).map(|j|f64::from(row[j]).abs()*(center[j].abs()+extent[j])).sum::<f64>();
        let pad=scale*f64::EPSILON*16.0;
        let lo=c-e-pad;let hi=c+e+pad;
        let l=narrow(lo)?;let h=narrow(hi)?;
        min[i]=if f64::from(l)>lo{l.next_down()}else{l};
        max[i]=if f64::from(h)<hi{h.next_up()}else{h};
    }
    let out=Bounds{min,max};if !out.valid(){return Err(SpatialError::NonFinite);}Ok(out)
}
fn dot(a:[f64;3],b:[f64;3])->f64{a[0]*b[0]+a[1]*b[1]+a[2]*b[2]}
fn cross(a:[f64;3],b:[f64;3])->[f64;3]{[a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]]}
fn normalize(a:[f64;3])->[f64;3]{let n=dot(a,a).sqrt();a.map(|v|v/n)}
/// Derived once per camera change; positive view depth, +X right/+Y up.
/// Projected x/y use [-1,1] convention, not pixel coordinates, depth in game
/// units. No Metal depth range, reversed-Z, temporal jitter or clipping policy.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct View{position:[f64;3],right:[f64;3],up:[f64;3],forward:[f64;3],tan_y:f64,aspect:f64,near:f64,far:f64}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Projected{pub ndc:[f32;2],pub depth:f32,pub inside_depth:bool}
impl View{
    pub fn new(c:Camera)->Result<Self,SpatialError>{
        if !c.valid(){return Err(SpatialError::InvalidCamera);}
        let forward=normalize(c.forward.map(f64::from));
        let right=normalize(cross(forward,c.up.map(f64::from)));
        let up=cross(right,forward);
        let tan_y=(f64::from(c.vertical_fov_rad)*0.5).tan();
        if !tan_y.is_finite()||tan_y<=0.0{return Err(SpatialError::InvalidCamera);}
        Ok(Self{position:c.position.map(f64::from),right,up,forward,tan_y,aspect:f64::from(c.aspect),near:f64::from(c.near),far:f64::from(c.far)})
    }
    pub fn project(self,p:[f32;3])->Result<Projected,SpatialError>{
        if !p.iter().all(|v|v.is_finite()){return Err(SpatialError::NonFinite);}
        let d=std::array::from_fn(|i|f64::from(p[i])-self.position[i]);let depth=dot(d,self.forward);
        if depth<=0.0{return Err(SpatialError::BehindCamera);}
        Ok(Projected{ndc:[narrow(dot(d,self.right)/(depth*self.tan_y*self.aspect))?,narrow(dot(d,self.up)/(depth*self.tan_y))?],depth:narrow(depth)?,inside_depth:depth>=self.near&&depth<=self.far})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::tests::header;
    #[test] fn source_basis_and_bounds(){
        let p=[1.0,2.0,3.0];assert_eq!(legacy_to_game(game_to_legacy(p).unwrap()).unwrap(),p);
        let a=Affine{rows:[[1.0,2.0,3.0,4.0],[5.0,6.0,7.0,8.0],[9.0,10.0,11.0,12.0]]};
        assert_eq!(legacy_world_affine(a).unwrap().rows,[a.rows[0],[-9.0,-10.0,-11.0,-12.0],a.rows[1]]);
        let b=Bounds{min:[-1.0,-2.0,-3.0],max:[4.0,5.0,6.0]};
        assert_eq!(legacy_world_bounds(b).unwrap(),Bounds{min:[-1.0,-6.0,-2.0],max:[4.0,3.0,5.0]});
    }
    #[test] fn transformed_bounds_cover_all_corners(){
        let b=Bounds{min:[-2.0,-3.0,-1.0],max:[4.0,6.0,2.0]};
        for a in [Affine::IDENTITY,Affine{rows:[[-2.0,0.5,0.0,100.0],[0.3,1.0,2.0,-5.0],[0.0,-1.0,0.25,20.0]]}]{
            let out=transform_bounds(a,b).unwrap();
            let mut lo=[f64::INFINITY;3];let mut hi=[f64::NEG_INFINITY;3];
            for mask in 0..8{
                let p:[f64;3]=std::array::from_fn(|i|f64::from(if mask&(1<<i)==0{b.min[i]}else{b.max[i]}));
                for i in 0..3{
                    let row=a.rows[i];let x=f64::from(row[3])+(0..3).map(|j|f64::from(row[j])*p[j]).sum::<f64>();
                    lo[i]=lo[i].min(x);hi[i]=hi[i].max(x);
                }
            }
            for i in 0..3{assert!(f64::from(out.min[i])<=lo[i]&&f64::from(out.max[i])>=hi[i]);assert!((f64::from(out.min[i])-lo[i]).abs()<0.001);assert!((f64::from(out.max[i])-hi[i]).abs()<0.001);}
        }
        let huge=Affine{rows:[[f32::MAX,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]]};
        assert_eq!(transform_bounds(huge,b),Err(SpatialError::NonFinite));
    }
    #[test] fn projection_and_invalid_inputs(){
        let mut c=header(1).camera;c.vertical_fov_rad=std::f32::consts::FRAC_PI_2;c.aspect=2.0;c.near=1.0;c.far=10.0;
        let v=View::new(c).unwrap();let p=v.project([2.0,2.0,1.0]).unwrap();
        assert!((p.ndc[0]-0.5).abs()<1e-6&&(p.ndc[1]-0.5).abs()<1e-6&&p.depth==2.0&&p.inside_depth);
        assert!(!v.project([0.0,0.5,0.0]).unwrap().inside_depth);
        assert_eq!(v.project([0.0,-1.0,0.0]),Err(SpatialError::BehindCamera));
        assert_eq!(v.project([f32::NAN,1.0,0.0]),Err(SpatialError::NonFinite));
        c.up=c.forward;assert_eq!(View::new(c),Err(SpatialError::InvalidCamera));
    }
}
