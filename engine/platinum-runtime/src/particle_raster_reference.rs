//! Standalone particle raster fixture. Fixed orthographic, axis-aligned quads,
//! linear RGBA8 target, nearest atlas sampling, reverse depth and no writes.
//! CPU image is generated from expanded legacy vertices and blend equations.
//! No game assets or runtime scene access.
use super::particle_instance_reference::{Instance,Basis};
pub const SIDE:usize=32;
pub const IMAGE_BYTES:usize=SIDE*SIDE*4;
pub const MODES:usize=3;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct RasterFixture{
    pub status:i32,
    pub particles:[Instance;3],
    pub atlas:[u8;16],
    pub clear:[f32;4],
    pub expected:[[u8;IMAGE_BYTES];MODES],
}
const _:()=assert!(std::mem::size_of::<RasterFixture>()==12492);
const _:()=assert!(std::mem::offset_of!(RasterFixture,expected)==204);
fn unorm(v:f32)->u8{(v.clamp(0.,1.)*255.).round() as u8}
pub fn fixture()->RasterFixture{
    let template=Instance{center_half:[-0.25,0.,0.75,0.5],sin_cos:[0.,1.],rect:[0.,1.,0.,1.],color:[1.,0.5,0.25,0.5]};
    let mut f=RasterFixture{status:-1,particles:[template,Instance{center_half:[0.25,0.,0.625,0.5],color:[0.25,1.,0.5,0.75],..template},Instance{center_half:[0.,0.,0.25,1.],color:[1.;4],..template}],
        atlas:[255,64,128,128,64,255,128,255,128,64,255,192,255,128,64,128],
        clear:[0.125,0.25,0.375,1.],expected:[[0;IMAGE_BYTES];MODES]};
    let Ok(basis)=Basis::new([1.,0.,0.],[0.,1.,0.],[0.,0.,1.])else{return f;};
    for image in &mut f.expected{for px in image.chunks_exact_mut(4){px.copy_from_slice(&f.clear.map(unorm));}}
    for p in f.particles{
        let Ok(v)=p.expand(basis)else{return f;};
        // Fixture quads are deliberately axis-aligned, same depth at every
        // corner. Pixel centers never land on quad or nearest-texel boundaries.
        if v[0].position[2]<0.5{continue;}
        let lo=v[0].position;let hi=v[2].position;
        for y in 0..SIDE{for x in 0..SIDE{
            let px=(x as f32+0.5)*2./SIDE as f32-1.;
            let py=1.-(y as f32+0.5)*2./SIDE as f32;
            if px<=lo[0]||px>=hi[0]||py<=lo[1]||py>=hi[1]{continue;}
            let u=v[0].uv[0]+(v[1].uv[0]-v[0].uv[0])*(px-lo[0])/(hi[0]-lo[0]);
            let t=v[3].uv[1]+(v[0].uv[1]-v[3].uv[1])*(hi[1]-py)/(hi[1]-lo[1]);
            let ix=((u*2.).floor() as usize).min(1);let iy=((t*2.).floor() as usize).min(1);
            let src:[f32;4]=std::array::from_fn(|i|f32::from(f.atlas[(iy*2+ix)*4+i])/255.*v[0].color[i]);
            let off=(y*SIDE+x)*4;
            for (mode,image) in f.expected.iter_mut().enumerate(){
                let dst:[f32;4]=std::array::from_fn(|i|f32::from(image[off+i])/255.);
                for i in 0..3{let value=match mode{0=>src[i]*src[3]+dst[i]*(1.-src[3]),1=>src[i]*src[3]+dst[i],_=>dst[i]*(src[i]*src[3]+1.-src[3])};image[off+i]=unorm(value);}
                image[off+3]=unorm(if mode==1{dst[3]}else{src[3]+dst[3]*(1.-src[3])});
            }
        }}
    }
    f.status=0;f
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn raster_fixture_has_coverage_and_distinct_blends(){
        let f=fixture();assert_eq!(f.status,0);
        for im in &f.expected{assert_eq!(im[..4],[32,64,96,255]);assert_eq!(im.chunks_exact(4).filter(|p|*p!=[32,64,96,255]).count(),384);}
        assert_ne!(f.expected[0],f.expected[1]);assert_ne!(f.expected[1],f.expected[2]);
        // overlap, both visible despite second particle's lower depth.
        let i=(12*SIDE+16)*4;assert_ne!(f.expected[0][i..i+4],[32,64,96,255]);
    }
}
