//! Conservative startup-only mip quality policy for ordinary world DDS images.
pub const QUALITY_NAMES: [&str;4] = ["Ultra","High","Medium","Low"];
pub const FILTER_NAMES: [&str;5] = ["Off","2x","4x","8x","16x"];
pub fn quality_named(name:&str)->Option<u16> {
    QUALITY_NAMES.iter().position(|s|s.eq_ignore_ascii_case(name.trim())).map(|n|n as u16)
}
pub fn filter_named(name:&str)->Option<u16> {
    match name.trim().to_ascii_lowercase().as_str() {
        "off"|"1x"|"false"|"no"|"0"=>Some(1),
        "2x"=>Some(2),"4x"=>Some(4),"8x"=>Some(8),
        "16x"|"1"|"true"|"yes"|"on"=>Some(16),_=>None,
    }
}
pub fn filter_name(level:u16)->&'static str {
    match level {1=>"Off",2=>"2x",4=>"4x",8=>"8x",_=>"16x"}
}
pub fn world_path(path:&str)->bool {
    // Resolved archive keys are normally lower-case backslash paths.
    let path=path.to_ascii_lowercase().replace('/', "\\");
    if !path.ends_with(".dds") {return false;}
    ["textures\\architecture\\","textures\\clutter\\","textures\\landscape\\"]
        .iter().any(|&p|path.starts_with(p))
        && !["\\plants\\","\\trees\\","\\lod\\","\\effects\\","\\interface\\","\\menus\\","\\fonts\\"]
        .iter().any(|&p|path.contains(p))
}
/// Only remove complete existing levels. Keep at least one level, a useful top
/// size, and block alignment for compressed textures.
pub fn skip_levels(quality:u16,w:u32,h:u32,mips:u32,bw:u32,bh:u32)->u32 {
    if w==0 || h==0 || mips<2 || bw==0 || bh==0 {return 0;}
    let floor=match quality {1=>1024,2=>512,3=>256,_=>return 0};
    let mut skip=0;
    while skip<u32::from(quality) && skip+1<mips {
        let (cw,ch)=((w>>skip).max(1),(h>>skip).max(1));
        if cw.max(ch)<=floor {break;}
        let (nw,nh)=((cw>>1).max(1),(ch>>1).max(1));
        if nw.min(nh)<128 || nw%bw!=0 || nh%bh!=0 {break;}
        skip+=1;
    }
    skip
}
pub fn prefix_bytes(w:u32,h:u32,skip:u32,bw:u32,bh:u32,block:usize)->Option<usize> {
    if bw==0 || bh==0 || skip>=32 {return None;}
    (0..skip).try_fold(0usize,|sum,m| {
        let x=(w>>m).max(1).div_ceil(bw) as usize;
        let y=(h>>m).max(1).div_ceil(bh) as usize;
        sum.checked_add(x.checked_mul(y)?.checked_mul(block)?)
    })
}
/// Match an original mip-chain suffix to a drawn texture, retaining exact
/// dimensions and mip counts; used by CPU texture-level readers.
pub fn source_offset(w:u32,h:u32,mips:u32,dw:u32,dh:u32,dmips:u32)->Option<u32> {
    let skip=mips.checked_sub(dmips)?;
    if dmips==0 || skip>=32 {return None;}
    (((w>>skip).max(1),(h>>skip).max(1))==(dw,dh)).then_some(skip)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn quality_mips_and_alignment() {
        assert_eq!(skip_levels(0,4096,4096,13,4,4),0);
        assert_eq!(skip_levels(1,2048,2048,12,4,4),1);
        assert_eq!(skip_levels(2,2048,2048,12,4,4),2);
        assert_eq!(skip_levels(3,2048,2048,12,4,4),3);
        assert_eq!(skip_levels(3,2048,2048,1,4,4),0);
        assert_eq!(skip_levels(3,1020,1020,10,4,4),0);
        assert_eq!(skip_levels(3,4096,128,13,4,4),0);
        assert_eq!(prefix_bytes(2048,2048,2,4,4,16),Some(5242880));
    }
    #[test] fn protected_paths_and_source_suffix() {
        assert!(world_path("textures/architecture/test.dds"));
        assert!(world_path("textures\\landscape\\rock.dds"));
        for p in ["textures/interface/test.dds","textures/characters/test.dds","textures/effects/fire.dds","textures/landscape/plants/test.dds","textures/landscape/lod/test.dds"] {assert!(!world_path(p));}
        assert_eq!(source_offset(2048,1024,12,512,256,10),Some(2));
        assert_eq!(source_offset(2048,1024,12,512,512,10),None);
        assert_eq!(source_offset(2048,1024,12,512,256,11),None);
        assert_eq!(filter_named("false"),Some(1));
        assert_eq!(filter_named("true"),Some(16));
        assert_eq!(filter_named("1"),Some(16));
        assert_eq!(filter_named("0"),Some(1));
        assert_eq!(filter_named("1x"),Some(1));
        assert_eq!(filter_named("8x"),Some(8));
    }
}
