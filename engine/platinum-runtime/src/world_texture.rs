//! Native texture/material payload contract. No decoder, GPU capability claim,
//! implicit colorspace conversion, mip generation, or sampler/shader parity claim.
use super::{memory::{self,Budget,Class,typed::{Buffer,ReadLease}},scene::AssetKey};
pub const MAX_MIPS:usize=15;
pub const MAX_SIDE:u32=16384;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Format{Rgba8,Rgba8Srgb,R8,R8Snorm,Rg8,Rg8Snorm,Bc1,Bc1Srgb,Bc2,Bc2Srgb,Bc3,Bc3Srgb,Bc4,Bc4Snorm,Bc5,Bc5Snorm,Bc7,Bc7Srgb}
impl Format{
    fn block(self)->(usize,usize){match self{
        Self::Rgba8|Self::Rgba8Srgb=>(1,4),
        Self::R8|Self::R8Snorm=>(1,1),Self::Rg8|Self::Rg8Snorm=>(1,2),
        Self::Bc1|Self::Bc1Srgb|Self::Bc4|Self::Bc4Snorm=>(4,8),
        _=>(4,16)
    }}
    pub fn srgb(self)->bool{matches!(self,Self::Rgba8Srgb|Self::Bc1Srgb|Self::Bc2Srgb|Self::Bc3Srgb|Self::Bc7Srgb)}
    pub fn compressed(self)->bool{self.block().0!=1}
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Role{Color,Linear,Normal,NormalTwoChannel}
/// Determine shader decode only for an explicitly authored normal-map
/// dependency. Never reinterpret an arbitrary linear texture as a normal.
pub fn normal_role(format:Format)->Option<Role>{
    match format{Format::Rgba8|Format::Bc1|Format::Bc2|Format::Bc3|Format::Bc7=>Some(Role::Normal),Format::Rg8|Format::Bc5=>Some(Role::NormalTwoChannel),_=>None}
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Key,Dimensions,MipCount,Role,Length,Capacity,Overflow,UnsupportedFormat,Material,Memory(memory::Error)}
impl From<memory::Error> for Error{fn from(e:memory::Error)->Self{Self::Memory(e)}}
fn valid(key:AssetKey)->bool{key.key!=0&&key.revision!=0}
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct Mip{pub width:u32,pub height:u32,pub offset:usize,pub row_bytes:usize,pub bytes:usize}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Descriptor{pub key:AssetKey,pub width:u32,pub height:u32,pub mip_count:u8,pub format:Format,pub role:Role}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Layout{pub desc:Descriptor,pub total_bytes:usize,mips:[Mip;MAX_MIPS]}
impl Layout{pub fn mips(&self)->&[Mip]{&self.mips[..usize::from(self.desc.mip_count)]}}
/// Exact tight, mip-major 2D data. Metal blit row alignment is a separate
/// staging concern; block edge extents use rounded-up blocks even at 1x1.
pub fn inspect(desc:Descriptor,byte_len:usize,limit:usize,supported:impl FnOnce(Format)->bool)->Result<Layout,Error>{
    if !valid(desc.key){return Err(Error::Key);}
    if desc.width==0||desc.height==0||desc.width>MAX_SIDE||desc.height>MAX_SIDE{return Err(Error::Dimensions);}
    let max_levels=u32::BITS-desc.width.max(desc.height).leading_zeros();
    if desc.mip_count==0||u32::from(desc.mip_count)>max_levels||usize::from(desc.mip_count)>MAX_MIPS{return Err(Error::MipCount);}
    // Legacy decoder determines intent, not the original DDS header's hint.
    let role_ok=match desc.role{
        Role::Color=>desc.format.srgb(),
        Role::Linear=>!desc.format.srgb(),
        Role::Normal=>matches!(desc.format,Format::Rgba8|Format::Bc1|Format::Bc2|Format::Bc3|Format::Bc7),
        Role::NormalTwoChannel=>matches!(desc.format,Format::Rg8|Format::Bc5),
    };
    if !role_ok{return Err(Error::Role);}
    if !supported(desc.format){return Err(Error::UnsupportedFormat);}
    let mut mips=[Mip::default();MAX_MIPS];let mut total=0usize;
    let (block,bpb)=desc.format.block();
    for (level,mip) in mips.iter_mut().take(usize::from(desc.mip_count)).enumerate(){
        let w=(desc.width>>level).max(1);let h=(desc.height>>level).max(1);
        let row=(w as usize).div_ceil(block).checked_mul(bpb).ok_or(Error::Overflow)?;
        let bytes=row.checked_mul((h as usize).div_ceil(block)).ok_or(Error::Overflow)?;
        *mip=Mip{width:w,height:h,offset:total,row_bytes:row,bytes};
        total=total.checked_add(bytes).ok_or(Error::Overflow)?;
        if total>limit.min(memory::MAX_ARENA_BYTES){return Err(Error::Capacity);}
    }
    if total!=byte_len{return Err(Error::Length);}
    Ok(Layout{desc,total_bytes:total,mips})
}
#[derive(Clone)]
pub struct PreparedTexture{layout:Layout,bytes:ReadLease<u8>}
impl PreparedTexture{
    pub fn layout(&self)->&Layout{&self.layout}
    pub fn bytes(&self)->&[u8]{self.bytes.read()}
    pub fn mip(&self,n:usize)->Option<&[u8]>{let m=self.layout.mips().get(n)?;self.bytes().get(m.offset..m.offset+m.bytes)}
    pub fn reserved_bytes(&self)->usize{self.bytes.reserved_bytes()}
}
pub fn prepare(budget:&Budget,desc:Descriptor,data:&[u8],limit:usize,supported:impl FnOnce(Format)->bool)->Result<PreparedTexture,Error>{
    let layout=inspect(desc,data.len(),limit,supported)?;
    let mut out=Buffer::new(budget,Class::Streaming,layout.total_bytes,0u8)?;
    if out.reserved_bytes()>limit{return Err(Error::Capacity);}
    out.try_write()?.copy_from_slice(data);
    Ok(PreparedTexture{layout,bytes:out.into_lease()})
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Alpha{Opaque,Cutout(f32)}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Cull{None,Front,Back}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct TextureRef{pub key:AssetKey,pub role:Role}
/// First static subset: original material values, not a promise of full NIF
/// shading. The adapter MUST explicitly identify features outside this subset.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Material{
    pub key:AssetKey,pub base_linear:[f32;4],pub alpha:Alpha,pub cull:Cull,
    pub diffuse:Option<TextureRef>,pub normal:Option<TextureRef>,
    pub roughness:f32,pub metallic:f32,pub unsupported_features:bool,
}
impl Material{
    pub fn validate(self)->Result<Self,Error>{
        if !valid(self.key){return Err(Error::Key);}
        if self.unsupported_features||!self.base_linear.iter().all(|v|v.is_finite()&&*v>=0.0)
            ||self.base_linear[3]>1.0||!(0.0..=1.0).contains(&self.roughness)||!(0.0..=1.0).contains(&self.metallic)
            ||matches!(self.alpha,Alpha::Cutout(v) if !(0.0..=1.0).contains(&v)){return Err(Error::Material);}
        if self.diffuse.is_some_and(|t|!valid(t.key)||t.role!=Role::Color)
            ||self.normal.is_some_and(|t|!valid(t.key)||!matches!(t.role,Role::Normal|Role::NormalTwoChannel)){return Err(Error::Role);}
        Ok(self)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::memory::{Limits,CLASS_COUNT};
    const KEY:AssetKey=AssetKey{key:1,revision:1};
    fn desc(format:Format,role:Role)->Descriptor{Descriptor{key:KEY,width:8,height:4,mip_count:4,format,role}}
    fn budget()->Budget{Budget::new(Limits{total:4096,classes:[4096;CLASS_COUNT]}).unwrap()}
    #[test]fn normal_roles_preserve_decoder_format_and_alpha_contract(){
        for f in [Format::Rgba8,Format::Bc1,Format::Bc2,Format::Bc3,Format::Bc7]{assert_eq!(normal_role(f),Some(Role::Normal));}
        for f in [Format::Rg8,Format::Bc5]{assert_eq!(normal_role(f),Some(Role::NormalTwoChannel));}
        for f in [Format::Bc5Snorm,Format::Rg8Snorm,Format::Rgba8Srgb,Format::Bc3Srgb,Format::R8]{assert_eq!(normal_role(f),None);}
        let d=desc(Format::Bc5,Role::NormalTwoChannel);let l=inspect(d,80,4096,|_|true).unwrap();assert_eq!(l.total_bytes,80);
    }
    #[test]fn block_mip_tail_and_exact_bytes(){
        let d=desc(Format::Bc1Srgb,Role::Color);let b=budget();let bytes=[37u8;40];
        let t=prepare(&b,d,&bytes,4096,|_|true).unwrap();
        assert_eq!(t.layout().mips().iter().map(|m|m.bytes).collect::<Vec<_>>(),[16,8,8,8]);
        assert_eq!(t.mip(3),Some(&bytes[32..]));assert_eq!(t.mip(4),None);
        let pin=t.clone();let n=t.reserved_bytes();drop(t);assert_eq!(b.snapshot().current,n);drop(pin);assert_eq!(b.snapshot().current,0);
    }
    #[test]fn odd_dimensions_and_uncompressed(){
        let d=Descriptor{width:5,height:3,mip_count:3,..desc(Format::Rgba8,Role::Linear)};
        let l=inspect(d,72,4096,|_|true).unwrap();
        assert_eq!(l.mips().iter().map(|m|(m.width,m.height,m.row_bytes,m.bytes)).collect::<Vec<_>>(),[(5,3,20,60),(2,1,8,8),(1,1,4,4)]);
    }
    #[test]fn reject_bad_roles_format_mips_and_size(){
        let d=desc(Format::Bc1Srgb,Role::Color);
        assert_eq!(inspect(d,39,4096,|_|true),Err(Error::Length));
        assert_eq!(inspect(d,40,39,|_|true),Err(Error::Capacity));
        assert_eq!(inspect(d,40,4096,|_|false),Err(Error::UnsupportedFormat));
        assert_eq!(inspect(Descriptor{mip_count:5,..d},40,4096,|_|true),Err(Error::MipCount));
        assert_eq!(inspect(Descriptor{role:Role::Normal,..d},40,4096,|_|true),Err(Error::Role));
        assert_eq!(inspect(desc(Format::Bc5Snorm,Role::NormalTwoChannel),80,4096,|_|true),Err(Error::Role));
    }
    #[test]fn material_rejects_invalid_or_unsupported(){
        let m=Material{key:KEY,base_linear:[1.0;4],alpha:Alpha::Cutout(0.5),cull:Cull::Back,diffuse:Some(TextureRef{key:KEY,role:Role::Color}),normal:None,roughness:0.7,metallic:0.0,unsupported_features:false};
        assert_eq!(m.validate(),Ok(m));assert_eq!(Material{unsupported_features:true,..m}.validate(),Err(Error::Material));
        assert_eq!(Material{alpha:Alpha::Cutout(f32::NAN),..m}.validate(),Err(Error::Material));
        assert_eq!(Material{normal:Some(TextureRef{key:KEY,role:Role::Color}),..m}.validate(),Err(Error::Role));
    }
}
