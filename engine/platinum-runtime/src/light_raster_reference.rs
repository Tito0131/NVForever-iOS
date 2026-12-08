//! Actual two-pass directional shadow + display-diffuse raster fixture.
//! Fixed orthographic light projection, nearest hard-shadow comparison;
//! point and spot lights are unshadowed. No live light/caster collection.
use super::display_light_reference::{self as light,Directional,LocalLight,Cone};
const SIDE:usize=32;
const IMAGE_BYTES:usize=SIDE*SIDE*4;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct LightRasterFixture{
    pub status:i32,pub caster:[[f32;4];2],pub params:[[f32;4];9],
    pub expected:[[u8;IMAGE_BYTES];2],
}
const _:()=assert!(std::mem::size_of::<LightRasterFixture>()==8372);
const _:()=assert!(std::mem::offset_of!(LightRasterFixture,expected)==180);
fn xyz(v:[f32;4])->[f32;3]{[v[0],v[1],v[2]]}
fn unorm(x:f32)->u8{(x.clamp(0.,1.)*255.).round() as u8}
pub fn fixture()->LightRasterFixture{
    // RGB values are exposure-scaled display light units; albedo is linear.
    // params 8: spot outer cosine, receiver depth, caster depth, unused.
    let mut f=LightRasterFixture{status:-1,caster:[[-0.75,-0.5,-0.25,0.5],[0.,-0.5,0.5,0.5]],
        params:[[0.6,0.3,0.15,0.],[0.18,0.22,0.28,0.],[0.55,0.5,0.4,0.],
                [0.,0.,1.5,2.],[0.25,0.12,0.06,0.],
                [0.5,-0.25,1.25,1.75],[0.08,0.18,0.35,0.],[0.,0.,-1.,0.95],[0.7,0.5,0.75,0.]],
        expected:[[0;IMAGE_BYTES];2]};
    for frame in 0..2{for y in 0..SIDE{for x in 0..SIDE{
        let Some((rgb,visibility))=pixel(f.params,f.caster[frame],x,y)else{return f;};
        let at=(y*SIDE+x)*4;
        f.expected[frame][at..at+4].copy_from_slice(&[unorm(rgb[0]),unorm(rgb[1]),unorm(rgb[2]),unorm(visibility)]);
    }}}
    f.status=0;f
}
pub(crate) fn pixel(p:[[f32;4];9],b:[f32;4],x:usize,y:usize)->Option<([f32;3],f32)>{
    let sun=Directional{toward:[0.,0.,1.],display:xyz(p[2])};
    let point=LocalLight{position:xyz(p[3]),range:p[3][3],display:xyz(p[4]),cone:None};
    let spot=LocalLight{position:xyz(p[5]),range:p[5][3],display:xyz(p[6]),cone:Some(Cone{axis:xyz(p[7]),inner_cos:p[7][3],outer_cos:p[8][0]})};
    let n=[0.,0.,1.];
            let v=[(x as f32+0.5)*2./SIDE as f32-1.,1.-(y as f32+0.5)*2./SIDE as f32,p[8][1]];
            // The caster covers exact whole texels. Pixel centers never tie.
            let depth=if v[0]>b[0]&&v[0]<b[2]&&v[1]>b[1]&&v[1]<b[3]{p[8][2]}else{0.};
            let visibility=if v[2]>=depth{1.}else{0.};
            let (Ok(a),Ok(q),Ok(s))=(sun.diffuse(n,visibility),point.diffuse(v,n,1.,1.),spot.diffuse(v,n,1.,1.))else{return None;};
            let direct=std::array::from_fn(|i|a[i]+q[i]+s[i]);
            let Ok(rgb)=light::compose_diffuse(xyz(p[0]),xyz(p[1]),direct,1.,1.)else{return None;};
    Some((rgb,visibility))
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn shadow_update_changes_correct_pixels(){
        let f=fixture();assert_eq!(f.status,0);
        for image in &f.expected{
            assert_eq!(image.chunks_exact(4).filter(|p|p[3]==0).count(),128);
            assert_eq!(image.chunks_exact(4).filter(|p|p[3]==255).count(),896);
            assert!(image.chunks_exact(4).all(|p|p[..3].iter().any(|&v|v!=0)));
        }
        let changed=f.expected[0].chunks_exact(4).zip(f.expected[1].chunks_exact(4)).filter(|(a,b)|a[3]!=b[3]).count();
        assert_eq!(changed,256);
        assert_ne!(f.expected[0],f.expected[1]);
    }
}
