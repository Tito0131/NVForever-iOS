//! Bounded CPU terrain diffuse bake: original BTXT/ATXT opacity grids.
use bevy::{asset::RenderAssetUsages,prelude::*,render::render_resource::{Extent3d,TextureDimension,TextureFormat}};
use fnv_world::land::{Land,land_texture};
use fnv_esm::{LoadOrder,Schema};
use fnv_vfs::Vfs;
use std::collections::BTreeMap;
const N:usize=512;
thread_local!{static BAKED:std::cell::RefCell<(BTreeMap<String,Image>,std::collections::VecDeque<String>)>=Default::default();}
fn opacity(g:&[f32;289],u:f32,v:f32)->f32{
    let x=(u.floor() as usize).min(15);let y=(v.floor() as usize).min(15);
    let fx=u-x as f32;let fy=v-y as f32;
    let (a,b,c,d)=(g[y*17+x],g[y*17+x+1],g[(y+1)*17+x],g[(y+1)*17+x+1]);
    if fx>=fy{a+(b-a)*fx+(d-b)*fy}else{a+(d-c)*fx+(c-a)*fy}
}
fn linear_table()->[f32;256]{std::array::from_fn(|i|{let v=i as f32/255.0;if v<=0.04045{v/12.92}else{((v+0.055)/1.055).powf(2.4)}})}
fn srgb(v:f32)->u8{
    static TABLE:std::sync::OnceLock<[u8;4097]>=std::sync::OnceLock::new();
    let table=TABLE.get_or_init(||std::array::from_fn(|i|{let v=i as f32/4096.0;((if v<=0.0031308{12.92*v}else{1.055*v.powf(1.0/2.4)-0.055})*255.0).round() as u8}));
    table[(v.clamp(0.0,1.0)*4096.0).round() as usize]
}
fn sample(im:&Image,u:f32,v:f32,lut:&[f32;256])->Option<[f32;3]>{
    if !matches!(im.texture_descriptor.format,TextureFormat::Rgba8UnormSrgb|TextureFormat::Rgba8Unorm){return None;}
    let (w,h)=(im.width() as usize,im.height() as usize);
    if w==0||h==0{return None;}
    let (x,y)=(u.rem_euclid(1.0)*w as f32-0.5,v.rem_euclid(1.0)*h as f32-0.5);
    let (ix,iy)=(x.floor() as i32,y.floor() as i32);
    let (fx,fy)=(x-x.floor(),y-y.floor());
    let data=im.data.as_ref()?;
    let pixel=|x:i32,y:i32|->Option<[f32;3]>{
        let i=(y.rem_euclid(h as i32) as usize*w+x.rem_euclid(w as i32) as usize)*4;
        let d=data.get(i..i+3)?;
        Some([lut[d[0] as usize],lut[d[1] as usize],lut[d[2] as usize]])
    };
    let (a,b,c,d)=(pixel(ix,iy)?,pixel(ix+1,iy)?,pixel(ix,iy+1)?,pixel(ix+1,iy+1)?);
    Some(std::array::from_fn(|k|(a[k]+(b[k]-a[k])*fx)*(1.0-fy)+(c[k]+(d[k]-c[k])*fx)*fy))
}
pub(super) fn blend(vfs:&Vfs,lo:&LoadOrder,schema:&Schema,land:&Land,q:u8,world:u32,grid:(i32,i32),base:Option<&str>,textures:&mut BTreeMap<String,Image>)->Option<String>{
    let base=base?;
    let key=format!("mojave-land-{world:08X}-{}-{}-{q}",grid.0,grid.1);
    if let Some(image)=BAKED.with(|c|{let mut c=c.borrow_mut();let image=c.0.get(&key).cloned()?;c.1.retain(|k|k!=&key);c.1.push_back(key.clone());Some(image)}){textures.insert(key.clone(),image);return Some(key);}
    let mut overlays:Vec<_>=land.layers.iter().filter(|l|!l.base&&l.quadrant==q&&!l.alpha.is_empty()).collect();
    if overlays.is_empty(){return None;}
    overlays.sort_by_key(|l|l.layer);
    let mut layers=Vec::new();
    for layer in overlays.into_iter().take(8){
        let raw=land_texture(lo,schema,layer.texture?)?.diffuse?;
        let Some(key)=super::ios_world::texture(vfs,&raw,textures)else{continue;};
        let mut alpha=[0.0;289];for &(i,a) in &layer.alpha{if let Some(v)=alpha.get_mut(i as usize){*v=a.clamp(0.0,1.0);}}
        layers.push((key,alpha));
    }
    if layers.is_empty(){return None;}
    let mut data=Vec::with_capacity(N*N*4);let lut=linear_table();
    let base_image=textures.get(base)?;
    // The eight repeated diffuse tiles have identical bilinear samples.
    // Sample each source once per tile, not once per quadrant pixel.
    const TILE:usize=N/8;
    let tile=|im:&Image|->Option<Vec<[f32;3]>>{
        (0..TILE*TILE).map(|i|sample(im,((i%TILE) as f32+0.5)/TILE as f32,((i/TILE) as f32+0.5)/TILE as f32,&lut)).collect()
    };
    let base_tile=tile(base_image)?;
    let tiles:Vec<_>=layers.iter().filter_map(|(key,alpha)|Some((tile(textures.get(key)?)?,alpha))).collect();
    for y in 0..N{
        if super::ios_world::cancelled(){return None;}
        for x in 0..N{
            let u=(x as f32+0.5)/N as f32;let v=(y as f32+0.5)/N as f32;
            let i=(y%TILE)*TILE+x%TILE;
            let mut color=base_tile[i];
            for (pixels,alpha) in &tiles{
                let a=opacity(alpha,u*16.0,v*16.0);
                if a>0.0{let c=pixels[i];for k in 0..3{color[k]+=a*(c[k]-color[k]);}}
            }
            data.extend([srgb(color[0]),srgb(color[1]),srgb(color[2]),255]);
        }
    }
    let mut image=Image::new(Extent3d{width:N as u32,height:N as u32,depth_or_array_layers:1},TextureDimension::D2,data,TextureFormat::Rgba8UnormSrgb,RenderAssetUsages::RENDER_WORLD);
    // A baked landscape quadrant needs its own full mip chain, not just the top level.
    let mut chain=image.data.take()?;let mut offset=0usize;let mut side=N;let mut levels=1;
    while side>1{let next=side/2;let mut mip=Vec::with_capacity(next*next*4);
        for y in 0..next{for x in 0..next{for ch in 0..3{let mut sum=0.0;for dy in 0..2{for dx in 0..2{sum+=lut[chain[offset+((y*2+dy)*side+x*2+dx)*4+ch] as usize];}}mip.push(srgb(sum*0.25));}mip.push(255);}}
        offset=chain.len();chain.extend(mip);side=next;levels+=1;
    }
    image.data=Some(chain);image.texture_descriptor.mip_level_count=levels;
    image.sampler=nvf_assets::texture::sampler();
    BAKED.with(|c|{let mut c=c.borrow_mut();while c.0.len()>=160{if let Some(old)=c.1.pop_front(){c.0.remove(&old);}else{break;}}c.0.insert(key.clone(),image.clone());c.1.push_back(key.clone());});
    textures.insert(key.clone(),image);
    Some(key)
}
