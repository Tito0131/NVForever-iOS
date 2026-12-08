//! Phase 4 pre-integration reference. A fixed-size frame attachment plan,
//! not a Metal render graph, actual allocator, or gameplay renderer.
//! One authoritative frame/ticket; no independent effect-owned main targets.
//! All stages remain diagnostic until physical parity has been demonstrated.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Overflow}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Size{pub width:u32,pub height:u32}
impl Size{
    fn bytes(self,bpp:u64)->Result<u64,Error>{
        if self.width==0||self.height==0{return Err(Error::Invalid);}
        u64::from(self.width).checked_mul(u64::from(self.height)).and_then(|n|n.checked_mul(bpp)).ok_or(Error::Overflow)
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum ColorMode{LdrLinear,HdrLinear}
impl ColorMode{fn bpp(self)->u64{match self{Self::LdrLinear=>4,Self::HdrLinear=>8}}}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Shadows{Off,Held,Refresh}
/// Resolutions are supplied by the caller; this policy never scales them.
/// The caller must establish actual validated coverage for held maps,
/// complete skin/particle dependencies, and exact transparent draw order.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Request{
    pub size:Size,pub color:ColorMode,pub shadows:Shadows,
    pub water:bool,pub mirror:Option<Size>,pub transparent:bool,
    /// Additional post pass after the scene; HDR always requires a resolve.
    pub post:bool,
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Pass{
    ShadowRefresh,Mirror,
    /// Opaque+cutout, optionally transparent in the same encoder.
    Scene{transparent:bool},
    /// Copy opaque color before water reads it. Never read and write the
    /// same texture through this generic sampling path.
    OpaqueSnapshot,
    /// Load retained scene color/depth, sample the separate opaque copy,
    /// then draw ordinary transparent geometry in source order.
    WaterThenTransparent{transparent:bool},
    /// Resolve/tonemap once and perform supported post work in output space.
    /// May require additional scratch in real implementations.
    ResolvePost,Present,
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Depth{Memoryless,Stored}
#[derive(Clone,Copy,Debug,Default,Eq,PartialEq)]
pub struct Payload{
    pub scene_color:u64,pub scene_depth_stored:u64,pub opaque_snapshot:u64,
    pub mirror_color:u64,pub post_output:u64,
}
impl Payload{
    /// Lower bound only. Excludes shadow maps, GPU drawables, actual
    /// Metal alignment, MSAA, per-frame buffers and overlapping lifetimes.
    pub fn total(self)->Result<u64,Error>{
        [self.scene_color,self.scene_depth_stored,self.opaque_snapshot,self.mirror_color,self.post_output].into_iter().try_fold(0u64,|a,b|a.checked_add(b).ok_or(Error::Overflow))
    }
}
pub struct Plan{passes:[Pass;7],len:usize,pub depth:Depth,pub payload:Payload,pub color:ColorMode}
impl Plan{
    pub fn new(r:Request)->Result<Self,Error>{
        if r.mirror.is_some()&&!r.water{return Err(Error::Invalid);}
        let color=r.size.bytes(r.color.bpp())?;
        let scene_depth=r.size.bytes(4)?;
        let mirror=match r.mirror{Some(s)=>s.bytes(r.color.bpp())?,None=>0};
        let resolve=r.post||r.color==ColorMode::HdrLinear;
        let payload=Payload{scene_color:color,scene_depth_stored:if r.water{scene_depth}else{0},opaque_snapshot:if r.water{color}else{0},mirror_color:mirror,post_output:if resolve{r.size.bytes(4)?}else{0}};
        payload.total()?;
        let mut passes=[Pass::Present;7];let mut len=0;
        {
            let mut push=|p|{passes[len]=p;len+=1;};
            if r.shadows==Shadows::Refresh{push(Pass::ShadowRefresh);}
            if r.mirror.is_some(){push(Pass::Mirror);}
            push(Pass::Scene{transparent:r.transparent&&!r.water});
            if r.water{
                push(Pass::OpaqueSnapshot);
                push(Pass::WaterThenTransparent{transparent:r.transparent});
            }
            if resolve{push(Pass::ResolvePost);}
            push(Pass::Present);
        }
        Ok(Self{passes,len,depth:if r.water{Depth::Stored}else{Depth::Memoryless},payload,color:r.color})
    }
    pub fn passes(&self)->&[Pass]{&self.passes[..self.len]}
}
#[cfg(test)]
mod tests{
    use super::*;
    fn base()->Request{Request{size:Size{width:128,height:128},color:ColorMode::LdrLinear,shadows:Shadows::Off,water:false,mirror:None,transparent:false,post:false}}
    #[test]fn simple_frame_has_no_unneeded_stores(){
        let p=Plan::new(base()).unwrap();
        assert_eq!(p.passes(),&[Pass::Scene{transparent:false},Pass::Present]);
        assert_eq!(p.depth,Depth::Memoryless);assert_eq!(p.payload.total(),Ok(65536));
        let p=Plan::new(Request{transparent:true,..base()}).unwrap();
        assert_eq!(p.passes(),&[Pass::Scene{transparent:true},Pass::Present]);assert_eq!(p.depth,Depth::Memoryless);
    }
    #[test]fn water_requires_opaque_copy_and_depth_store(){
        let p=Plan::new(Request{water:true,transparent:true,..base()}).unwrap();
        assert_eq!(p.passes(),&[Pass::Scene{transparent:false},Pass::OpaqueSnapshot,Pass::WaterThenTransparent{transparent:true},Pass::Present]);
        assert_eq!(p.depth,Depth::Stored);assert_eq!(p.payload.total(),Ok(196608));
    }
    #[test]fn full_path_stays_bounded_and_hdr_resolves_once(){
        let p=Plan::new(Request{color:ColorMode::HdrLinear,shadows:Shadows::Refresh,water:true,mirror:Some(Size{width:64,height:64}),transparent:true,post:true,..base()}).unwrap();
        assert_eq!(p.passes(),&[Pass::ShadowRefresh,Pass::Mirror,Pass::Scene{transparent:false},Pass::OpaqueSnapshot,Pass::WaterThenTransparent{transparent:true},Pass::ResolvePost,Pass::Present]);
        assert_eq!(p.payload.total(),Ok(425984));
        let p=Plan::new(Request{color:ColorMode::HdrLinear,shadows:Shadows::Held,..base()}).unwrap();
        assert_eq!(p.passes(),&[Pass::Scene{transparent:false},Pass::ResolvePost,Pass::Present]);
    }
    #[test]fn invalid_dimensions_and_overflow(){
        assert!(matches!(Plan::new(Request{mirror:Some(base().size),..base()}),Err(Error::Invalid)));
        assert!(matches!(Plan::new(Request{size:Size{width:0,height:128},..base()}),Err(Error::Invalid)));
        assert!(matches!(Plan::new(Request{size:Size{width:u32::MAX,height:u32::MAX},..base()}),Err(Error::Overflow)));
    }
}
