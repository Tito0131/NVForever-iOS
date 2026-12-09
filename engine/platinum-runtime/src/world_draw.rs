//! Local asset coordinates -> Metal clip coordinates for sampled rigid draws.
//! The scene affine already converts the world basis; never rotate vertices again.
//! Forward-Z [0,1] depth, explicit row-major ABI; not legacy reversed-Z parity.
use super::scene::{Affine,Bounds,Camera,spatial::View};
// Derive the camera basis once for an entire native frame. Keep f64
// camera-relative arithmetic and the original forward-Z Metal projection.
pub struct FrameView{
    camera:Camera,position:[f64;3],right:[f64;3],up:[f64;3],forward:[f64;3],
    tan:f64,aspect:f64,depth_scale:f64,near:f64,frustum:Frustum,
}
fn dot(x:[f64;3],y:[f64;3])->f64{x.iter().zip(y).map(|(&x,y)|x*y).sum::<f64>()}
fn cross(x:[f64;3],y:[f64;3])->[f64;3]{[x[1]*y[2]-x[2]*y[1],x[2]*y[0]-x[0]*y[2],x[0]*y[1]-x[1]*y[0]]}
fn unit(x:[f64;3])->[f64;3]{let n=dot(x,x).sqrt();x.map(|v|v/n)}
impl FrameView{
    pub fn new(c:Camera)->Option<Self>{
        View::new(c).ok()?;
        let forward=unit(c.forward.map(f64::from));
        let right=unit(cross(forward,c.up.map(f64::from)));let up=cross(right,forward);
        let tan=(f64::from(c.vertical_fov_rad)*0.5).tan();let aspect=f64::from(c.aspect);
        let near=f64::from(c.near);let far=f64::from(c.far);let depth_scale=far/(far-near);
        let position=c.position.map(f64::from);
        let side=|axis:[f64;3],s:f64,k:f64|std::array::from_fn(|i|forward[i]*k+s*axis[i]);
        let planes=[(forward,-near),(forward.map(|v|-v),far),(side(right,1.,tan*aspect),0.),(side(right,-1.,tan*aspect),0.),(side(up,1.,tan),0.),(side(up,-1.,tan),0.)];
        if !planes.iter().all(|(n,d)|n.iter().all(|v|v.is_finite())&&d.is_finite()){return None;}
        Some(Self{camera:c,position,right,up,forward,tan,aspect,depth_scale,near,frustum:Frustum{position,planes}})
    }
    pub fn camera(&self)->Camera{self.camera}
    /// Phase 4 camera bridge: game-world positions, camera-relative rows,
    /// finite reverse-Z [0,1]. Existing Phase 3 forward-Z path unchanged.
    /// The caller supplies the actual viewport; this never scales it.
    pub fn reverse_z_uniform(&self,size:super::graphics_frame_reference::Size)->Option<super::graphics_target_reference::ViewUniform>{
        if size.width==0||size.height==0{return None;}
        let far=f64::from(self.camera.far);
        let z_scale=-self.near/(far-self.near);
        let row=|axis:[f64;3],scale:f64,offset:f64|[axis[0]*scale,axis[1]*scale,axis[2]*scale,offset].map(|v|v as f32);
        let result=super::graphics_target_reference::ViewUniform{
            clip_rows:[
                row(self.right,1./(self.tan*self.aspect),0.),
                row(self.up,1./self.tan,0.),
                row(self.forward,z_scale,self.near*self.depth_scale),
                row(self.forward,1.,0.),
            ],
            camera_origin:[self.camera.position[0],self.camera.position[1],self.camera.position[2],0.],
            viewport:[0.,0.,size.width as f32,size.height as f32],
        };
        result.valid().then_some(result)
    }
    /// Preserve original affine independently of the projected Phase 3 rows.
    pub fn rigid_uniform(&self,a:Affine)->Option<super::graphics_target_reference::RigidUniform>{
        if !a.rows.iter().flatten().all(|v|v.is_finite()){return None;}
        let cols:[[f64;3];3]=std::array::from_fn(|j|std::array::from_fn(|i|f64::from(a.rows[i][j])));
        let scale=cols.iter().flatten().fold(0f64,|s,x|s.max(x.abs()));
        if scale==0.||!scale.is_finite(){return None;}
        let [x,y,z]=cols.map(|c|c.map(|v|v/scale));
        let cof=[cross(y,z),cross(z,x),cross(x,y)];
        let det=dot(x,cof[0]);
        if !det.is_finite()||det.abs()<1e-12{return None;}
        let normal_rows=std::array::from_fn(|i|std::array::from_fn(|j|if j==3{0.}else{(cof[j][i]/(det*scale))as f32}));
        let mut world_rows=a.rows;
        for i in 0..3{world_rows[i][3]=(f64::from(a.rows[i][3])-self.position[i])as f32;}
        let uniform=super::graphics_target_reference::RigidUniform{world_rows,normal_rows,orientation:[if det<0.{-1.}else{1.},0.,0.,0.]};
        uniform.valid().then_some(uniform)
    }
    pub fn intersects(&self,b:Bounds)->bool{self.frustum.intersects(b)}
    pub fn clip_rows(&self,a:Affine)->Option<[[f32;4];4]>{
        let relative:[f64;3]=std::array::from_fn(|i|f64::from(a.rows[i][3])-self.position[i]);
        let project=|axis:[f64;3]|-> [f64;4]{
            std::array::from_fn(|j|if j==3{dot(axis,relative)}else{dot(axis,std::array::from_fn(|i|f64::from(a.rows[i][j])))})
        };
        let x=project(self.right).map(|v|v/(self.tan*self.aspect));
        let y=project(self.up).map(|v|v/self.tan);
        let w=project(self.forward);let mut z=w.map(|v|v*self.depth_scale);z[3]-=self.near*self.depth_scale;
        let rows=[x,y,z,w].map(|row|row.map(|v|v as f32));
        rows.iter().flatten().all(|v|v.is_finite()).then_some(rows)
    }
}
pub fn clip_rows(c:Camera,a:Affine)->Option<[[f32;4];4]>{FrameView::new(c)?.clip_rows(a)}
/// Conservative camera-relative frustum. AABB rejection requires the
/// entire box to lie outside at least one plane; intersecting boxes stay.
/// This is a visual candidate filter, never a gameplay residency decision.
pub struct Frustum{position:[f64;3],planes:[([f64;3],f64);6]}
impl Frustum{
    pub fn new(c:Camera)->Option<Self>{Some(FrameView::new(c)?.frustum)}
    /// Invalid bounds are uncertain, not a justification for rejection.
    pub fn intersects(&self,b:Bounds)->bool{
        if !(0..3).all(|i|b.min[i].is_finite()&&b.max[i].is_finite()&&b.min[i]<=b.max[i]){return true;}
        for (normal,d) in &self.planes{
            let mut max=*d;let mut scale=d.abs();
            for i in 0..3{
                let p=f64::from(if normal[i]>=0.{b.max[i]}else{b.min[i]});
                max+=normal[i]*(p-self.position[i]);
                scale+=normal[i].abs()*(p.abs()+self.position[i].abs());
            }
            // Conservative numeric guard for camera conversion and f64 rounding.
            if max.is_finite()&&max< -(scale*1e-12+1e-7){return false;}
        }
        true
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn camera()->Camera{Camera{position:[10.,20.,30.],forward:[0.,1.,0.],up:[0.,0.,1.],vertical_fov_rad:std::f32::consts::FRAC_PI_2,aspect:2.,near:1.,far:10.}}
    fn at(p:[f32;3])->Affine{let mut a=Affine::IDENTITY;for (r,v) in a.rows.iter_mut().zip(p){r[3]=v;}a}
    fn apply(m:[[f32;4];4],p:[f32;3])->[f32;4]{m.map(|r|r[0]*p[0]+r[1]*p[1]+r[2]*p[2]+r[3])}
    #[test]fn frustum_conservative_edges(){
        let f=Frustum::new(camera()).unwrap();
        let b=|min,max|Bounds{min,max};
        assert!(f.intersects(b([9.,22.,29.],[11.,24.,31.])));
        assert!(!f.intersects(b([9.,18.,29.],[11.,19.,31.])));
        assert!(!f.intersects(b([9.,31.,29.],[11.,32.,31.])));
        assert!(!f.intersects(b([30.,22.,29.],[32.,23.,31.])));
        // Center outside, but one side crosses the frustum: do not drop it.
        assert!(f.intersects(b([13.,22.,29.],[30.,23.,31.])));
        assert!(f.intersects(b([9.,20.,29.],[11.,22.,31.])));
        assert!(f.intersects(b([f32::NAN,0.,0.],[1.,1.,1.])));
    }
    #[test]fn reverse_z_uniform_matches_scene_view_and_depth(){
        use super::super::graphics_frame_reference::Size;
        let size=Size{width:1920,height:960};
        let mut c=camera();c.position=[100000.,-200000.,300000.];
        for forward in [[0.,1.,0.],[1.,0.,0.]]{
            c.forward=forward;
            let frame=FrameView::new(c).unwrap();
            let u=frame.reverse_z_uniform(size).unwrap();
            assert_eq!(u.camera_origin,[c.position[0],c.position[1],c.position[2],0.]);
            assert_eq!(u.viewport,[0.,0.,1920.,960.]);
            let project=|delta:[f32;3]|{
                let p:[f32;3]=std::array::from_fn(|i|c.position[i]+delta[i]);
                let relative=std::array::from_fn(|i|p[i]-u.camera_origin[i]);
                (p,apply(u.clip_rows,relative))
            };
            let (_,n)=project(forward);
            let (_,f)=project(forward.map(|v|v*10.));
            assert!((n[2]/n[3]-1.).abs()<1e-6);
            assert!((f[2]/f[3]).abs()<1e-6);
            let (_,mid)=project(forward.map(|v|v*2.));
            assert!(mid[2]/mid[3]>f[2]/f[3]&&mid[2]/mid[3]<n[2]/n[3]);
            let (_,behind)=project(forward.map(|v|-v));assert!(behind[3]<0.);
            let (p,q)=project([forward[0]*4.+forward[1],forward[1]*4.-forward[0],1.]);
            let expected=View::new(c).unwrap().project(p).unwrap();
            assert!((q[0]/q[3]-expected.ndc[0]).abs()<1e-6);
            assert!((q[1]/q[3]-expected.ndc[1]).abs()<1e-6);
            assert!(frame.reverse_z_uniform(Size{width:0,height:960}).is_none());
        }
        c.up=c.forward;assert!(FrameView::new(c).is_none());
    }
    #[test]fn rigid_uniform_preserves_relative_projection_and_inverse_transpose(){
        use super::super::graphics_frame_reference::Size;
        let mut c=camera();c.position=[100000.,-200000.,300000.];
        let v=FrameView::new(c).unwrap();
        let u=v.reverse_z_uniform(Size{width:128,height:64}).unwrap();
        let a=Affine{rows:[[0.,-2.,0.,100002.],[1.,0.,0.,-199996.],[0.,0.,-3.,300001.]]};
        let r=v.rigid_uniform(a).unwrap();
        assert_eq!(r.world_rows,[[0.,-2.,0.,2.],[1.,0.,0.,4.],[0.,0.,-3.,1.]]);
        assert_eq!(r.orientation,[-1.,0.,0.,0.]);
        let p=[1.,0.,0.];
        let relative=r.world_rows.map(|row|row[0]*p[0]+row[1]*p[1]+row[2]*p[2]+row[3]);
        let rev=apply(u.clip_rows,relative);let fwd=apply(v.clip_rows(a).unwrap(),p);
        for i in [0,1,3]{assert!((rev[i]-fwd[i]).abs()<1e-6);}
        assert!((rev[2]+fwd[2]-fwd[3]).abs()<1e-6);
        let n=r.normal_rows.map(|row|row[0]+row[1]);
        assert_eq!(n,[-0.5,1.,0.]);assert!((n[0]*2.+n[1]).abs()<1e-6);
        let mut singular=a;singular.rows[2][2]=0.;assert!(v.rigid_uniform(singular).is_none());
        let mut nonfinite=a;nonfinite.rows[0][0]=f32::INFINITY;assert!(v.rigid_uniform(nonfinite).is_none());
        assert_eq!(v.rigid_uniform(Affine::IDENTITY).unwrap().orientation[0],1.);
    }
    #[test]fn camera_projection_and_depth(){
        let c=camera();let m=clip_rows(c,at(c.position)).unwrap();
        let near=apply(m,[0.,1.,0.]);assert!(near[2].abs()<1e-6&&near[3]==1.);
        let far=apply(m,[0.,10.,0.]);assert!((far[2]/far[3]-1.).abs()<1e-6);
        let p=apply(m,[2.,2.,1.]);assert!((p[0]/p[3]-0.5).abs()<1e-6&&(p[1]/p[3]-0.5).abs()<1e-6);
        assert!(apply(m,[0.,-1.,0.])[3]<0.);
    }
    #[test]fn shared_frame_view_reuses_camera_for_multiple_assets(){
        let mut c=camera();c.position=[100000.,-200000.,300000.];c.forward=[1.,0.,0.];c.up=[0.,0.,1.];
        let view=FrameView::new(c).unwrap();assert_eq!(view.camera(),c);
        let reference=View::new(c).unwrap();
        for delta in [[2.,0.,0.],[4.,1.,-1.],[8.,-2.,2.]]{
            let p=std::array::from_fn(|i|c.position[i]+delta[i]);
            let m=view.clip_rows(at(p)).unwrap();let q=apply(m,[0.,0.,0.]);
            let expected=reference.project(p).unwrap();
            assert!((q[0]/q[3]-expected.ndc[0]).abs()<1e-6);
            assert!((q[1]/q[3]-expected.ndc[1]).abs()<1e-6);
            assert!((q[3]-expected.depth).abs()<1e-6);
            assert!(view.intersects(Bounds{min:p,max:p}));
        }
        let behind=[c.position[0]-2.,c.position[1],c.position[2]];
        assert!(!view.intersects(Bounds{min:behind,max:behind}));
        c.aspect=0.;assert!(FrameView::new(c).is_none());
    }
    #[test]fn preserve_local_basis_and_relative_translation(){
        let c=camera();let a=Affine{rows:[[0.,-2.,0.,12.],[1.,0.,0.,24.],[0.,0.,3.,31.]]};
        let m=clip_rows(c,a).unwrap();let p=apply(m,[1.,0.,0.]);
        let expected=View::new(c).unwrap().project([12.,25.,31.]).unwrap();
        assert!((p[0]/p[3]-expected.ndc[0]).abs()<1e-6&&(p[1]/p[3]-expected.ndc[1]).abs()<1e-6);
        let mut bad=a;bad.rows[0][0]=f32::NAN;assert!(clip_rows(c,bad).is_none());
    }
}
