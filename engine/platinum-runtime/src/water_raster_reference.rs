//! Water composition fixture with synthetic opaque/mirror images.
//! Real render/copy/sample passes on GPU; independently composed CPU reference.
//! Source water body, refraction, reflection, surface and fog math only.
use super::environment_reference::{self as env,WaterBody};
const SIDE:usize=32;
const BYTES:usize=SIDE*SIDE*4;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct WaterRasterFixture{pub status:i32,pub params:[[f32;4];7],pub expected:[[u8;BYTES];2]}
const _:()=assert!(std::mem::size_of::<WaterRasterFixture>()==8308);
const _:()=assert!(std::mem::offset_of!(WaterRasterFixture,expected)==116);
fn rgb(v:[f32;4])->[f32;3]{[v[0],v[1],v[2]]}
fn quant(v:f32)->u8{(v.clamp(0.,1.)*255.).round()as u8}
fn pattern(x:usize,y:usize,mirror:bool)->[f32;3]{
    let rgb=if mirror{[180-3*y,32+5*x,64+4*y]}else{[32+5*x,64+3*y,200-4*x]};
    rgb.map(|v|v as f32/255.)
}
pub fn fixture()->WaterRasterFixture{
    let mut f=WaterRasterFixture{status:-1,params:[
        [0.18,0.48,0.35,0.],[0.025,0.09,0.16,0.],[5.,100.,0.8,0.],
        [0.8,0.75,0.,0.],[0.25,0.35,0.5,0.],[0.,200.,2.,0.7],[0.4,-0.2,160.,0.]],
        expected:[[0;BYTES];2]};
    for mode in 0..2{for y in 0..SIDE{for x in 0..SIDE{
        let Some(color)=compose_pixel(f.params,mode==0,x,y,|ix,iy|pattern(ix,iy,false))else{return f;};
        let at=(y*SIDE+x)*4;f.expected[mode][at..at+4].copy_from_slice(&color);
    }}}
    f.status=0;f
}
/// Use the same verified water reference with a caller-owned opaque snapshot.
pub(crate) fn compose_pixel(p:[[f32;4];7],above:bool,x:usize,y:usize,opaque:impl FnOnce(usize,usize)->[f32;3])->Option<[u8;4]>{
    let c=compose_linear(p,above,x,y,opaque)?;
    Some([quant(c[0]),quant(c[1]),quant(c[2]),255])
}
/// Linear scene-space composite, prior to attachment quantization or tone mapping.
pub(crate) fn compose_linear(p:[[f32;4];7],above:bool,x:usize,y:usize,opaque:impl FnOnce(usize,usize)->[f32;3])->Option<[f32;3]>{
    let body=WaterBody{shallow:rgb(p[0]),deep:rgb(p[1]),near:p[2][0],far:p[2][1],amount:p[2][2]};
            let uv=[(x as f32+0.5)/SIDE as f32,(y as f32+0.5)/SIDE as f32];
            let depth=if above{5.+80.*uv[0]}else{10.+70.*uv[1]};
            let ray=if above{depth+20.}else{depth};
            let distance=20.+p[6][2]*uv[1];
            let Ok(w)=body.sample(above,above,above,depth,ray)else{return None;};
            let Ok(shift)=env::refracted_uv(uv,[p[6][0],p[6][1]],ray,distance,[SIDE as u32;2])else{return None;};
            let ix=((shift[0]*SIDE as f32).floor()as usize).min(SIDE-1);
            let iy=((shift[1]*SIDE as f32).floor()as usize).min(SIDE-1);
            let mut transmitted=opaque(ix,iy);
            for i in 0..3{transmitted[i]*=w.transmission_tint[i];}
            let reflection=if above{env::reflection_share(uv[1],p[3][0],p[3][1])}else{env::underwater_reflection(uv[1])};
            let Ok(fr)=reflection else{return None;};
            let reflected=if above{pattern(x,y,true)}else{w.color};
            let edge=if above{(ray/80.).clamp(0.,1.)}else{1.};
            let Ok(surface)=env::surface(w.color,reflected,w.opacity,fr,edge)else{return None;};
            // Fog only the unpremultiplied water surface. The opaque copy
            // already represents the scene's displayed linear color.
            let straight=surface.premultiplied.map(|c|c/surface.alpha.max(1e-4));
            let Ok(share)=env::fog_share(p[5][0],p[5][1],p[5][2],distance,p[5][3])else{return None;};
            let Ok(fogged)=env::fog_blend(straight,rgb(p[4]),share,above)else{return None;};
            Some(std::array::from_fn(|i|fogged[i]*surface.alpha+transmitted[i]*(1.-surface.alpha)))
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn water_fixture_covers_both_sides_and_composites(){
        let f=fixture();assert_eq!(f.status,0);assert_ne!(f.expected[0],f.expected[1]);
        for im in &f.expected{
            assert!(im.chunks_exact(4).all(|p|p[3]==255));
            assert!(im.chunks_exact(4).filter(|p|p[..3]!=[0,0,0]).count()==SIDE*SIDE);
            let different=im.chunks_exact(4).enumerate().filter(|(i,p)|p[..3]!=pattern(i%SIDE,i/SIDE,false).map(quant)).count();
            assert!(different>1000);
        }
    }
}
