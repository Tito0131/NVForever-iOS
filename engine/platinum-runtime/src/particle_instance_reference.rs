//! Phase 4 preparation: reference ABI for ordinary camera-facing particle
//! instances. Matches the quad geometry in nvforever particles.rs and
//! effect_particles.rs; no simulation, allocation, sorting or GPU calls.
//! Ribbon/strip effects remain on their separate geometry path.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Basis,Overflow}
pub const QUAD_INDICES:[u16;6]=[0,1,2,0,2,3];
pub const LEGACY_BYTES_PER_QUAD:usize=4*(3+3+2+4)*4+6*4;
/// Exact scalar float layout, 56 bytes. Metal must use packed float fields
/// or scalar loads; no implicit float3 alignment. Color is already converted
/// by the authoritative particle source, including keyed alpha and tint.
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Instance{
    pub center_half:[f32;4],
    pub sin_cos:[f32;2],
    /// Legacy rectangle ordering: u, width, v, height.
    pub rect:[f32;4],
    pub color:[f32;4],
}
pub const INSTANCE_BYTES:usize=std::mem::size_of::<Instance>();
const _:()=assert!(INSTANCE_BYTES==56);
fn finite(v:&[f32])->bool{v.iter().all(|x|x.is_finite())}
fn dot(a:[f32;3],b:[f32;3])->f64{(0..3).map(|i|f64::from(a[i])*f64::from(b[i])).sum()}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Basis{right:[f32;3],up:[f32;3],back:[f32;3]}
impl Basis{
    pub fn new(right:[f32;3],up:[f32;3],back:[f32;3])->Result<Self,Error>{
        if !finite(&right)||!finite(&up)||!finite(&back){return Err(Error::Basis);}
        if [right,up,back].iter().any(|&v|(dot(v,v)-1.).abs()>1e-3)||[dot(right,up),dot(right,back),dot(up,back)].iter().any(|v|v.abs()>1e-3){return Err(Error::Basis);}
        Ok(Self{right,up,back})
    }
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Vertex{pub position:[f32;3],pub normal:[f32;3],pub uv:[f32;2],pub color:[f32;4]}
impl Instance{
    pub fn new(center:[f32;3],half:f32,angle:f32,rect:[f32;4],color:[f32;4])->Result<Self,Error>{
        if !angle.is_finite(){return Err(Error::Invalid);}
        let (s,c)=angle.sin_cos();
        let v=Self{center_half:[center[0],center[1],center[2],half],sin_cos:[s,c],rect,color};
        v.validate()?;Ok(v)
    }
    pub fn validate(self)->Result<(),Error>{
        if !finite(&self.center_half)||!finite(&self.sin_cos)||!finite(&self.rect)||!finite(&self.color){return Err(Error::Invalid);}
        let [s,c]=self.sin_cos;
        if (f64::from(s).powi(2)+f64::from(c).powi(2)-1.).abs()>1e-3{return Err(Error::Invalid);}
        // Do not clamp signed half sizes, authored UVs, or color values;
        // the existing renderer determines these, including special values.
        let [u,w,v,h]=self.rect;
        if !(u+w).is_finite()||!(v+h).is_finite(){return Err(Error::Overflow);}
        Ok(())
    }
    /// CPU reference for the shader's four vertex-ID corners. Preserve
    /// source operation order and UV winding, never reorder transparent draws.
    pub fn expand(self,basis:Basis)->Result<[Vertex;4],Error>{
        self.validate()?;
        let [s,c]=self.sin_cos;let [px,py,pz,half]=self.center_half;let p=[px,py,pz];
        let x:[f32;3]=std::array::from_fn(|i|(basis.right[i]*c+basis.up[i]*s)*half);
        let y:[f32;3]=std::array::from_fn(|i|(basis.up[i]*c-basis.right[i]*s)*half);
        let [u,w,v,h]=self.rect;
        let corners=[[-1.,-1.],[1.,-1.],[1.,1.],[-1.,1.]];
        let uv=[[u,v+h],[u+w,v+h],[u+w,v],[u,v]];
        let vertices=std::array::from_fn(|j|Vertex{position:std::array::from_fn(|i|p[i]+(corners[j][0]*x[i]+corners[j][1]*y[i])),normal:basis.back,uv:uv[j],color:self.color});
        if vertices.iter().any(|v|!finite(&v.position)){return Err(Error::Overflow);}
        Ok(vertices)
    }
}
/// Effect-shader atlas frame addressing, matching squares() in effect_particles.rs.
/// Reject empty grid instead of dividing by zero. Preserve wrap behavior.
pub fn atlas_rect(frame:u32,columns:u32,rows:u32)->Result<[f32;4],Error>{
    if columns==0||rows==0{return Err(Error::Invalid);}
    let w=1./columns as f32;let h=1./rows as f32;
    Ok([(frame%columns) as f32*w,w,(frame/columns%rows) as f32*h,h])
}
/// Payload bytes only, not measured transfer size. Excludes constant basis,
/// static indices, padding outside ABI, driver allocations and draw metadata.
pub fn payload_bytes(count:usize)->Option<(usize,usize)>{
    Some((count.checked_mul(LEGACY_BYTES_PER_QUAD)?,count.checked_mul(INSTANCE_BYTES)?))
}
#[cfg(test)]
mod tests{
    use super::*;
    fn basis()->Basis{Basis::new([1.,0.,0.],[0.,0.,1.],[0.,-1.,0.]).unwrap()}
    #[test]fn quad_order_uv_and_color(){
        let i=Instance::new([10.,20.,30.],2.,0.,[0.25,0.5,0.,0.25],[0.8,0.2,0.1,0.4]).unwrap();
        let v=i.expand(basis()).unwrap();
        assert_eq!(v.map(|v|v.position),[[8.,20.,28.],[12.,20.,28.],[12.,20.,32.],[8.,20.,32.]]);
        assert_eq!(v.map(|v|v.uv),[[0.25,0.25],[0.75,0.25],[0.75,0.],[0.25,0.]]);
        assert!(v.iter().all(|v|v.normal==[0.,-1.,0.]&&v.color==i.color));
        assert_eq!(QUAD_INDICES,[0,1,2,0,2,3]);
    }
    #[test]fn rotated_camera_and_particle(){
        let b=Basis::new([0.,1.,0.],[0.,0.,1.],[1.,0.,0.]).unwrap();
        let i=Instance::new([0.;3],1.,std::f32::consts::FRAC_PI_2,[0.,1.,0.,1.],[1.;4]).unwrap();
        let v=i.expand(b).unwrap();
        let expected=[[0.,1.,-1.],[0.,1.,1.],[0.,-1.,1.],[0.,-1.,-1.]];
        for j in 0..4{for k in 0..3{assert!((v[j].position[k]-expected[j][k]).abs()<1e-6);}}
    }
    #[test]fn atlas_and_payload(){
        assert_eq!(atlas_rect(6,4,2).unwrap(),[0.5,0.25,0.5,0.5]);
        assert_eq!(atlas_rect(14,4,2).unwrap(),atlas_rect(6,4,2).unwrap());
        assert!(atlas_rect(0,0,2).is_err());
        assert_eq!(payload_bytes(1000),Some((216000,56000)));
        assert_eq!(payload_bytes(usize::MAX),None);
    }
    #[test]fn validation_and_degenerate_geometry(){
        assert!(Basis::new([0.;3],[0.,0.,1.],[0.,-1.,0.]).is_err());
        assert!(Instance::new([0.;3],1.,f32::NAN,[0.,1.,0.,1.],[1.;4]).is_err());
        let i=Instance::new([1.,2.,3.],0.,0.,[0.,1.,0.,1.],[1.;4]).unwrap();
        assert!(i.expand(basis()).unwrap().iter().all(|v|v.position==[1.,2.,3.]));
        assert!(Instance{sin_cos:[0.;2],..i}.expand(basis()).is_err());
        assert!(Instance::new([f32::MAX;3],f32::MAX,0.,[0.,1.,0.,1.],[1.;4]).unwrap().expand(basis()).is_err());
    }
}
