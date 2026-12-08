//! Isolated HDR bright-pass and LDR sharpening raster reference.
//! Source: nvforever post.wesl and post.rs, vendored Reinhard tone map.
//! Fixed synthetic scene, neutral grading, no autoexposure or HDR display.
const SIDE:usize=32;
const LOW:usize=8;
const BYTES:usize=SIDE*SIDE*4;
type Rgb=[f32;3];
#[repr(C)]
#[derive(Clone,Copy)]
pub struct PostRasterFixture{pub status:i32,pub params:[f32;4],pub expected:[[u8;BYTES];2]}
const _:()=assert!(std::mem::size_of::<PostRasterFixture>()==8212);
const _:()=assert!(std::mem::offset_of!(PostRasterFixture,expected)==20);
fn quant(v:f32)->u8{(v.clamp(0.,1.)*255.).round()as u8}
fn source(x:usize,y:usize)->Rgb{
    if (12..16).contains(&x)&&(12..16).contains(&y){[24.,12.,3.]}
    else if (20..24).contains(&x)&&(4..8).contains(&y){[10.,2.,0.5]}
    else{[0.125+x as f32/64.,0.25+y as f32/64.,0.5]}
}
fn bright(c:Rgb,t:f32,k:f32)->Rgb{
    let m=c.iter().copied().fold(0.,f32::max);let k=k.max(1e-4);
    let soft=(m-t+k).clamp(0.,2.*k);
    c.map(|v|v*(soft*soft/(4.*k)).max(m-t)/m.max(1e-4))
}
fn blur(src:&[Rgb;LOW*LOW],axis:usize)->[Rgb;LOW*LOW]{
    const W:[f32;5]=[0.1964,0.1748,0.1232,0.0688,0.0304];
    let sum=W[0]+2.*W[1..].iter().sum::<f32>();
    std::array::from_fn(|i|{
        let x=i%LOW;let y=i/LOW;
        let sample=|d:isize|{
            let shift=|v:usize|(v as isize+d).clamp(0,LOW as isize-1)as usize;
            src[if axis==0{y*LOW+shift(x)}else{shift(y)*LOW+x}]
        };
        let mut c=sample(0).map(|v|v*W[0]);
        for (i,&w) in W.iter().enumerate().skip(1){
            let a=sample(i as isize);let b=sample(-(i as isize));
            for k in 0..3{c[k]+=(a[k]+b[k])*w;}
        }
        c.map(|v|v/sum)
    })
}
fn linear_low(src:&[Rgb;LOW*LOW],x:usize,y:usize)->Rgb{
    let u=(x as f32+0.5)*LOW as f32/SIDE as f32-0.5;
    let v=(y as f32+0.5)*LOW as f32/SIDE as f32-0.5;
    let at=|dx:isize,dy:isize|src[((v.floor()as isize+dy).clamp(0,LOW as isize-1)as usize)*LOW+(u.floor()as isize+dx).clamp(0,LOW as isize-1)as usize];
    let a=at(0,0);let b=at(1,0);let c=at(0,1);let d=at(1,1);
    let s=u-u.floor();let t=v-v.floor();
    std::array::from_fn(|k|(a[k]*(1.-s)+b[k]*s)*(1.-t)+(c[k]*(1.-s)+d[k]*s)*t)
}
pub fn fixture()->PostRasterFixture{
    let mut f=PostRasterFixture{status:-1,params:[7.,0.25,0.8,0.5],expected:[[0;BYTES];2]};
    f.expected=render_modes(source,f.params);
    f.status=0;f
}
pub(crate) fn render_modes(source:impl Fn(usize,usize)->Rgb,p:[f32;4])->[[u8;BYTES];2]{
    let mut expected=[[0;BYTES];2];
    // Quarter-size bright pass: the four bilinear taps exactly cover each
    // 4x4 source block. Cap the brightest component of each TAP at 16.
    let extracted:[Rgb;LOW*LOW]=std::array::from_fn(|i|{
        let mut c=[0.;3];
        for dy in [0,2]{for dx in [0,2]{
            let mut tap=[0.;3];
            for sy in 0..2{for sx in 0..2{let v=source(i%LOW*4+dx+sx,i/LOW*4+dy+sy);for k in 0..3{tap[k]+=v[k]*0.25;}}}
            let scale=(16./tap.iter().copied().fold(0.,f32::max).max(1e-4)).min(1.);
            for k in 0..3{c[k]+=tap[k]*scale*0.25;}
        }}
        bright(c,p[0],p[1])
    });
    let glow=blur(&blur(&extracted,0),1);
    for mode in 0..2{
        // Reinhard RGB is explicitly selected for this fixture, not a claim
        // about the production setting. Quantize intermediate LDR attachment.
        let ldr:[Rgb;SIDE*SIDE]=std::array::from_fn(|i|{
            let x=i%SIDE;let y=i/SIDE;let c=source(x,y);let b=linear_low(&glow,x,y);
            std::array::from_fn(|k|{let v=c[k]+if mode==1{b[k]*p[2]}else{0.};f32::from(quant(v/(1.+v)))/255.})
        });
        for y in 0..SIDE{for x in 0..SIDE{
            let at=y*SIDE+x;let c=ldr[at];
            let n=ldr[y.saturating_sub(1)*SIDE+x];let s=ldr[(y+1).min(SIDE-1)*SIDE+x];
            let w=ldr[y*SIDE+x.saturating_sub(1)];let e=ldr[y*SIDE+(x+1).min(SIDE-1)];
            let lo:Rgb=std::array::from_fn(|i|c[i].min(n[i]).min(s[i]).min(w[i]).min(e[i]));
            let hi:Rgb=std::array::from_fn(|i|c[i].max(n[i]).max(s[i]).max(w[i]).max(e[i]));
            let contrast=(0..3).map(|i|hi[i]-lo[i]).fold(0.,f32::max);
            let t=((contrast-0.1)/0.5).clamp(0.,1.);
            let amount=if mode==1{p[3]*0.25*(1.-t*t*(3.-2.*t))}else{0.};
            let out:[u8;3]=std::array::from_fn(|i|quant((c[i]+(4.*c[i]-n[i]-w[i]-e[i]-s[i])*amount).clamp(lo[i]*0.85,hi[i]*1.15)));
            expected[mode][at*4..at*4+4].copy_from_slice(&[out[0],out[1],out[2],255]);
        }}
    }
    expected
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hdr_glow_spreads_and_bypass_is_distinct(){
        let f=fixture();assert_eq!(f.status,0);assert_ne!(f.expected[0],f.expected[1]);
        assert!(f.expected.iter().all(|im|im.chunks_exact(4).all(|p|p[3]==255)));
        let near=(10*SIDE+10)*4;assert!(f.expected[1][near]>f.expected[0][near]);
        assert_eq!(bright([1.,0.5,0.25],7.,0.25),[0.;3]);
        assert!(bright([16.,8.,2.],7.,0.25)[0]>8.);
    }
}
