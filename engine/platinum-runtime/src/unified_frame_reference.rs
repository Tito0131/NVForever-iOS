//! Unified LDR diagnostic frame: real shadow, mirror, opaque skin/light,
//! snapshot, water, transparent particles and post. No gameplay data.
//! Reference uses validated CPU fixtures, not GPU readbacks.
use super::{graphics_frame_reference::{Plan,Request,Size,ColorMode,Shadows,Pass,Depth},skinning_reference::{Matrix,Influence,pose},particle_instance_reference::Basis,particle_raster_reference as particle,light_raster_reference as light,water_raster_reference as water};
const SIDE:usize=32;
const BYTES:usize=SIDE*SIDE*4;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct UnifiedFixture{
    pub status:i32,pub passes:[u32;7],pub payload:u32,
    pub positions:[[f32;4];4],pub normals:[[f32;4];4],pub influences:[Influence;4],pub palettes:[Matrix;2],
    /// Per frame: opaque snapshot, final post image.
    pub expected:[[[u8;BYTES];2];2],
}
const _:()=assert!(std::mem::size_of::<UnifiedFixture>()==16804);
const _:()=assert!(std::mem::offset_of!(UnifiedFixture,expected)==420);
fn quant(v:f32)->u8{(v.clamp(0.,1.)*255.).round()as u8}
fn rgb(im:&[u8;BYTES],x:usize,y:usize)->[f32;3]{
    let at=(y*SIDE+x)*4;std::array::from_fn(|i|f32::from(im[at+i])/255.)
}
fn sharpen(im:&[u8;BYTES],x:usize,y:usize)->[u8;4]{
    let c=rgb(im,x,y);let n=rgb(im,x,y.saturating_sub(1));let s=rgb(im,x,(y+1).min(SIDE-1));
    let w=rgb(im,x.saturating_sub(1),y);let e=rgb(im,(x+1).min(SIDE-1),y);
    let lo:[f32;3]=std::array::from_fn(|i|c[i].min(n[i]).min(s[i]).min(w[i]).min(e[i]));
    let hi:[f32;3]=std::array::from_fn(|i|c[i].max(n[i]).max(s[i]).max(w[i]).max(e[i]));
    let contrast=(0..3).map(|i|hi[i]-lo[i]).fold(0.,f32::max);
    let t=((contrast-0.1)/0.5).clamp(0.,1.);let amount=0.5*0.25*(1.-t*t*(3.-2.*t));
    let q:[u8;3]=std::array::from_fn(|i|quant((c[i]+(4.*c[i]-n[i]-w[i]-e[i]-s[i])*amount).clamp(lo[i]*0.85,hi[i]*1.15)));
    [q[0],q[1],q[2],255]
}
pub fn fixture()->UnifiedFixture{fixture_mode(false)}
pub fn hdr_fixture()->UnifiedFixture{fixture_mode(true)}
fn fixture_mode(hdr:bool)->UnifiedFixture{
    let inf=Influence{joints:[0;4],weights:[1.,0.,0.,0.]};
    let mut f=UnifiedFixture{status:-1,passes:[0;7],payload:0,
        positions:[[-0.25,-0.25,0.875,1.],[0.25,-0.25,0.875,1.],[0.25,0.25,0.875,1.],[-0.25,0.25,0.875,1.]],
        normals:[[0.,0.,1.,0.];4],influences:[inf;4],
        palettes:[Matrix::IDENTITY,Matrix([[1.,0.,0.,0.25],[0.,1.,0.,0.125],[0.,0.,1.,0.],[0.,0.,0.,1.]])],expected:[[[0;BYTES];2];2]};
    let size=Size{width:32,height:32};
    let Ok(plan)=Plan::new(Request{size,color:if hdr{ColorMode::HdrLinear}else{ColorMode::LdrLinear},shadows:Shadows::Refresh,water:true,mirror:Some(size),transparent:true,post:true})else{return f;};
    if plan.depth!=Depth::Stored||plan.passes().len()!=7{return f;}
    let Ok(payload)=plan.payload.total()else{return f;};let Ok(payload)=u32::try_from(payload)else{return f;};f.payload=payload;
    for (i,p) in plan.passes().iter().enumerate(){f.passes[i]=match p{
        Pass::ShadowRefresh=>1,Pass::Mirror=>2,Pass::Scene{transparent:false}=>3,Pass::OpaqueSnapshot=>4,
        Pass::WaterThenTransparent{transparent:true}=>5,Pass::ResolvePost=>6,Pass::Present=>7,_=>return f,
    };}
    let l=light::fixture();let w=water::fixture();let p=particle::fixture();
    if l.status!=0||w.status!=0||p.status!=0{return f;}
    let Ok(basis)=Basis::new([1.,0.,0.],[0.,1.,0.],[0.,0.,1.])else{return f;};
    for frame in 0..2{
        let mut depth=[0.5f32;SIDE*SIDE];let mut opaque=l.expected[frame];
        for px in opaque.chunks_exact_mut(4){px[3]=255;}
        let mut posed=[[0.;4];4];let mut normal=[0.;3];
        for i in 0..4{
            let a=f.positions[i];let n=f.normals[i];
            let Ok(v)=pose(f.influences[i],[a[0],a[1],a[2]],[n[0],n[1],n[2]],&[f.palettes[frame]],None)else{return f;};
            posed[i]=v.current;normal=v.normal;
        }
        let lo=posed[0];let hi=posed[2];
        for y in 0..SIDE{for x in 0..SIDE{
            let vx=(x as f32+0.5)*2./SIDE as f32-1.;let vy=1.-(y as f32+0.5)*2./SIDE as f32;
            if vx>lo[0]&&vx<hi[0]&&vy>lo[1]&&vy<hi[1]{
                let at=y*SIDE+x;depth[at]=lo[2];
                let c=normal.map(|n|quant(n*0.5+0.5));
                opaque[at*4..at*4+4].copy_from_slice(&[c[0],c[1],c[2],255]);
            }
        }}
        if hdr{
            let mut linear=[[0.;3];SIDE*SIDE];
            for y in 0..SIDE{for x in 0..SIDE{
                let at=y*SIDE+x;
                if depth[at]>0.75{linear[at]=normal.map(|n|n*0.5+0.5);}
                else{let Some((c,_))=light::pixel(l.params,l.caster[frame],x,y)else{return f;};linear[at]=c;}
                let c=linear[at].map(|v|quant(v/(1.+v)));
                f.expected[frame][0][at*4..at*4+4].copy_from_slice(&[c[0],c[1],c[2],255]);
            }}
            let mut scene=linear;
            for y in 0..SIDE{for x in 0..SIDE{
                let at=y*SIDE+x;
                if depth[at]>0.75{continue;}
                let Some(c)=water::compose_linear(w.params,frame==0,x,y,|ix,iy|linear[iy*SIDE+ix])else{return f;};
                scene[at]=c;
            }}
            // Additive HDR particles, not scaled LDR pixels. The first two
            // emitters use authored fixture radiance above display white.
            for (i,mut inst) in p.particles.into_iter().enumerate(){
                if i==0{inst.color=[48.,24.,12.,0.5];}
                if i==1{inst.color=[12.,36.,18.,0.75];}
                let Ok(v)=inst.expand(basis)else{return f;};let lo=v[0].position;let hi=v[2].position;
                for y in 0..SIDE{for x in 0..SIDE{
                    let at=y*SIDE+x;let vx=(x as f32+0.5)*2./SIDE as f32-1.;let vy=1.-(y as f32+0.5)*2./SIDE as f32;
                    if lo[2]<depth[at]||vx<=lo[0]||vx>=hi[0]||vy<=lo[1]||vy>=hi[1]{continue;}
                    let u=v[0].uv[0]+(v[1].uv[0]-v[0].uv[0])*(vx-lo[0])/(hi[0]-lo[0]);
                    let t=v[3].uv[1]+(v[0].uv[1]-v[3].uv[1])*(hi[1]-vy)/(hi[1]-lo[1]);
                    let ix=((u*2.).floor()as usize).min(1);let iy=((t*2.).floor()as usize).min(1);
                    let src:[f32;4]=std::array::from_fn(|k|f32::from(p.atlas[(iy*2+ix)*4+k])/255.*v[0].color[k]);
                    for k in 0..3{scene[at][k]+=src[k]*src[3];}
                }}
            }
            if !scene.iter().any(|c|c.iter().any(|&v|v>7.)){return f;}
            let outputs=super::post_raster_reference::render_modes(|x,y|scene[y*SIDE+x],[7.,0.25,0.8,0.5]);
            if outputs[0]==outputs[1]{return f;}
            f.expected[frame][1]=outputs[1];
            continue;
        }
        f.expected[frame][0]=opaque;
        let mut scene=opaque;
        for y in 0..SIDE{for x in 0..SIDE{
            let at=y*SIDE+x;
            if depth[at]>0.75{continue;}
            let Some(c)=water::compose_pixel(w.params,frame==0,x,y,|ix,iy|rgb(&opaque,ix,iy))else{return f;};
            scene[at*4..at*4+4].copy_from_slice(&c);
        }}
        for inst in p.particles{
            let Ok(v)=inst.expand(basis)else{return f;};let lo=v[0].position;let hi=v[2].position;
            for y in 0..SIDE{for x in 0..SIDE{
                let at=y*SIDE+x;let vx=(x as f32+0.5)*2./SIDE as f32-1.;let vy=1.-(y as f32+0.5)*2./SIDE as f32;
                if lo[2]<depth[at]||vx<=lo[0]||vx>=hi[0]||vy<=lo[1]||vy>=hi[1]{continue;}
                let u=v[0].uv[0]+(v[1].uv[0]-v[0].uv[0])*(vx-lo[0])/(hi[0]-lo[0]);
                let t=v[3].uv[1]+(v[0].uv[1]-v[3].uv[1])*(hi[1]-vy)/(hi[1]-lo[1]);
                let ix=((u*2.).floor()as usize).min(1);let iy=((t*2.).floor()as usize).min(1);
                let src:[f32;4]=std::array::from_fn(|i|f32::from(p.atlas[(iy*2+ix)*4+i])/255.*v[0].color[i]);
                let dst=rgb(&scene,x,y);
                for i in 0..3{scene[at*4+i]=quant(src[i]*src[3]+dst[i]*(1.-src[3]));}
            }}
        }
        for y in 0..SIDE{for x in 0..SIDE{
            let at=(y*SIDE+x)*4;f.expected[frame][1][at..at+4].copy_from_slice(&sharpen(&scene,x,y));
        }}
    }
    f.status=0;f
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hdr_frame_retains_radiance_and_resolves_once(){
        let f=hdr_fixture();assert_eq!(f.status,0);assert_eq!(f.payload,32768);
        assert_eq!(f.passes,[1,2,3,4,5,6,7]);
        assert_ne!(f.expected[0][0],f.expected[0][1]);assert_ne!(f.expected[0][1],f.expected[1][1]);
        assert!(f.expected.iter().flatten().all(|im|im.chunks_exact(4).all(|p|p[3]==255)));
    }
    #[test]fn full_frame_plan_and_two_pose_outputs(){
        let f=fixture();assert_eq!(f.status,0);assert_eq!(f.passes,[1,2,3,4,5,6,7]);assert_eq!(f.payload,20480);
        for frame in 0..2{
            assert_ne!(f.expected[frame][0],f.expected[frame][1]);
            assert!(f.expected[frame].iter().all(|im|im.chunks_exact(4).all(|p|p[3]==255)));
            // Opaque animated front rectangle is preserved through water and particles.
            let (x,y)=if frame==0{(16,16)}else{(20,14)};let at=(y*SIDE+x)*4;
            assert_eq!(&f.expected[frame][0][at..at+4],&[128,128,255,255]);
            assert_eq!(&f.expected[frame][1][at..at+4],&[128,128,255,255]);
        }
        assert_ne!(f.expected[0][0],f.expected[1][0]);assert_ne!(f.expected[0][1],f.expected[1][1]);
    }
}
