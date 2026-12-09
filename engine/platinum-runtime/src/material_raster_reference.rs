//! Isolated actual rigid vertex + prelight fragment verification. Uses a
//! two-by-two sRGB atlas (linear alpha), nearest repeat, and a known UV
//! affine. The background must remain visible through masked foreground.
use super::{graphics_target_reference::{RigidUniform,ViewUniform},
    material_reference::{MaterialUniform,DIFFUSE,MASK,HARD_EDGES,NORMAL_MAP},
    rigid_raster_reference};
const PIXELS:usize=1024;
const MODES:usize=4;
#[repr(C)]
#[derive(Clone,Copy)]
pub struct MaterialRasterFixture{
    pub status:i32,pub view:ViewUniform,pub instances:[RigidUniform;2],
    pub vertices:[u8;192],pub indices:[u8;6],pub pad:[u8;2],
    pub atlas:[u8;16],pub materials:[MaterialUniform;5],
    pub expected:[[u8;PIXELS*4];MODES],pub compare_mask:[u8;PIXELS],
    pub masked_holes:u32,pub revealed_far:u32,pub cutoff_equal:u32,
}
const _:()=assert!(std::mem::size_of::<MaterialRasterFixture>()==18520);
const _:()=assert!(std::mem::offset_of!(MaterialRasterFixture,materials)==540);
const _:()=assert!(std::mem::offset_of!(MaterialRasterFixture,expected)==1100);
const _:()=assert!(std::mem::offset_of!(MaterialRasterFixture,compare_mask)==17484);
fn srgb(v:u8)->f64{let x=f64::from(v)/255.;if x<=0.04045{x/12.92}else{((x+0.055)/1.055).powf(2.4)}}
fn quant(x:f64)->u8{(x.clamp(0.,1.)*255.).round()as u8}
fn edge(a:[f64;2],b:[f64;2],p:[f64;2])->f64{(b[0]-a[0])*(p[1]-a[1])-(b[1]-a[1])*(p[0]-a[0])}
pub fn fixture()->MaterialRasterFixture{fixture_with_shade(|_,_,_,c|c)}
/// Share the independent geometry and texture oracle without quantizing
/// albedo before lighting. Positions are camera-relative in game axes.
pub(crate) fn fixture_with_shade(mut shade:impl FnMut(usize,usize,[f64;3],[f64;3])->[f64;3])->MaterialRasterFixture{
    fixture_with_texel_shade(|mode,instance,p,c,_|shade(mode,instance,p,c))
}
pub(crate) fn fixture_with_texel_shade(mut shade:impl FnMut(usize,usize,[f64;3],[f64;3],Option<usize>)->[f64;3])->MaterialRasterFixture{
    let r=rigid_raster_reference::fixture();
    let opaque=MaterialUniform{base:[0.75,0.5,0.625,0.5],emissive:[0.,0.,0.,1.],
        parameters:[0.,0.5,0.,0.5],uv_rows:[[1.5,0.,-0.125,0.],[0.,1.25,0.125,0.]],
        emissive_rule:[0.;4],flags:[DIFFUSE,0,0,0]};
    let mut masked=opaque;masked.flags[0]|=MASK|HARD_EDGES;masked.parameters[0]=0.5;
    let mut plain=opaque;plain.flags[0]=0;plain.base=[0.25,0.75,1.,0.];
    let mut far=plain;far.base=[0.5,0.25,0.875,1.];
    let mut unsupported=masked;unsupported.flags[1]=NORMAL_MAP;
    let mut f=MaterialRasterFixture{status:-1,view:r.view,instances:r.instances,vertices:r.vertices,indices:r.indices,pad:[0;2],
        atlas:[224,96,48,255,48,192,128,0,128,64,240,255,192,224,64,64],
        materials:[opaque,masked,plain,unsupported,far],expected:[[0;PIXELS*4];MODES],compare_mask:r.compare_mask,masked_holes:0,revealed_far:0,cutoff_equal:0};
    if r.status!=0||!f.materials.iter().all(MaterialUniform::valid){return f;}
    // Independently reproduce the known source fixture's diagonal transforms.
    let xy=[[[-2.875/3.,-0.8125/3.],[1.625/3.,-0.625/3.],[-0.625/3.,1.34375/3.]],
            [[2.25/4.,-2.125/4.],[-0.75/4.,-1.75/4.],[0.75/4.,2.1875/4.]]];
    let uv=[[0.,0.],[1.,0.],[0.5,1.]];
    let colors=[[0.8,0.2,0.4],[0.2,0.8,0.6],[0.4,0.3,0.9]];
    for y in 0..32{for x in 0..32{
        let at=y*32+x;if f.compare_mask[at]==0{continue;}
        let p=[(x as f64+0.5)/16.-1.,1.-(y as f64+0.5)/16.];
        let mut weights=[None;2];
        for i in 0..2{let [a,b,c]=xy[i];let area=edge(a,b,c);
            let w=[edge(b,c,p)/area,edge(c,a,p)/area,edge(a,b,p)/area];
            if w.iter().all(|&v|v>=0.){weights[i]=Some(w);}
        }
        let interp=|w:[f64;3],k:usize|(0..3).map(|j|w[j]*colors[j][k]).sum::<f64>();
        let mut sample=None;
        if let Some(w)=weights[0]{
            let u=1.5*(0..3).map(|j|w[j]*uv[j][0]).sum::<f64>()-0.125;
            let v=1.25*(0..3).map(|j|w[j]*uv[j][1]).sum::<f64>()+0.125;
            // Exclude nearest-filter boundaries, not ordinary texels.
            if [u,v].iter().any(|s|(2.*s-(2.*s).round()).abs()<0.003){f.compare_mask[at]=0;continue;}
            let col=(u.rem_euclid(1.)*2.).floor()as usize;
            let row=(v.rem_euclid(1.)*2.).floor()as usize;
            sample=Some(4*(row*2+col));
        }
        if let Some(idx)=sample{
            if f.atlas[idx+3]!=255{f.masked_holes+=1;if weights[1].is_some(){f.revealed_far+=1;}}
            else{f.cutoff_equal+=1;}
        }
        for mode in 0..MODES{
            let near=weights[0].filter(|_|match mode{0|2=>true,1=>sample.is_some_and(|i|f.atlas[i+3]==255),_=>false});
            let px=if let Some(w)=near{
                let m=f.materials[mode];
                let color=std::array::from_fn(|k|f64::from(m.base[k])*interp(w,k)*if mode==2{1.}else{srgb(f.atlas[sample.unwrap()+k])});
                let c=shade(mode,0,[p[0]*3.,3.,p[1]*3.],color,sample).map(quant);[c[0],c[1],c[2],255]
            }else if let Some(w)=weights[1]{
                let color=std::array::from_fn(|k|f64::from(far.base[k])*interp(w,k));
                let c=shade(mode,1,[p[0]*4.,4.,p[1]*4.],color,None).map(quant);[c[0],c[1],c[2],255]
            }else{[0;4]};
            f.expected[mode][at*4..at*4+4].copy_from_slice(&px);
        }
    }}
    if f.masked_holes<10||f.revealed_far<5||f.cutoff_equal<10||f.compare_mask.iter().filter(|&&v|v!=0).count()<940{return f;}
    f.status=0;f
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn real_fixture_exercises_mask_depth_and_color(){
        let f=fixture();assert_eq!(f.status,0);
        assert!(f.masked_holes>=10&&f.revealed_far>=5&&f.cutoff_equal>=10);
        assert_ne!(f.expected[0],f.expected[1]);assert_ne!(f.expected[0],f.expected[2]);
        assert_ne!(f.expected[1],f.expected[3]);
        assert!(f.expected.iter().all(|p|p.chunks_exact(4).all(|c|c[3]==0||c[3]==255)));
    }
}
