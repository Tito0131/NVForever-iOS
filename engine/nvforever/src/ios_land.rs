//! Bounded CPU terrain diffuse bake: original BTXT/ATXT opacity grids.
use bevy::{asset::RenderAssetUsages,prelude::*,render::render_resource::{Extent3d,TextureDimension,TextureFormat}};
use fnv_world::land::{Land,land_texture};
use fnv_esm::{LoadOrder,Schema};
use fnv_vfs::Vfs;
use std::collections::BTreeMap;
const N:usize=512;
fn opacity(g:&[f32;289],u:f32,v:f32)->f32{
    let x=(u.floor() as usize).min(15);let y=(v.floor() as usize).min(15);
    let fx=u-x as f32;let fy=v-y as f32;
    let (a,b,c,d)=(g[y*17+x],g[y*17+x+1],g[(y+1)*17+x],g[(y+1)*17+x+1]);
    if fx>=fy{a+(b-a)*fx+(d-b)*fy}else{a+(d-c)*fx+(c-a)*fy}
}
fn sample(im:&Image,u:f32,v:f32)->Option<[f32;3]>{
    if !matches!(im.texture_descriptor.format,TextureFormat::Rgba8UnormSrgb|TextureFormat::Rgba8Unorm){return None;}
    let (w,h)=(im.width() as usize,im.height() as usize);
    if w==0||h==0{return None;}
    let i=((v.rem_euclid(1.0)*h as f32) as usize*w+(u.rem_euclid(1.0)*w as f32) as usize)*4;
    let d=im.data.as_ref()?.get(i..i+3)?;
    Some([d[0] as f32,d[1] as f32,d[2] as f32])
}
pub(super) fn blend(vfs:&Vfs,lo:&LoadOrder,schema:&Schema,land:&Land,q:u8,grid:(i32,i32),base:Option<&str>,textures:&mut BTreeMap<String,Image>)->Option<String>{
    let base=base?;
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
    let mut data=Vec::with_capacity(N*N*4);
    let base_image=textures.get(base)?;
    for y in 0..N{for x in 0..N{
        let u=(x as f32+0.5)/N as f32;let v=(y as f32+0.5)/N as f32;
        // A quadrant is 2048 game units; original diffuse repeats every 256.
        let mut color=sample(base_image,u*8.0,v*8.0)?;
        for (key,alpha) in &layers{
            let a=opacity(alpha,u*16.0,v*16.0);
            if a>0.0{if let Some(c)=textures.get(key).and_then(|im|sample(im,u*8.0,v*8.0)){for k in 0..3{color[k]+=a*(c[k]-color[k]);}}}
        }
        data.extend([color[0] as u8,color[1] as u8,color[2] as u8,255]);
    }}
    let key=format!("mojave-land-{}-{}-{q}",grid.0,grid.1);
    let image=Image::new(Extent3d{width:N as u32,height:N as u32,depth_or_array_layers:1},TextureDimension::D2,data,TextureFormat::Rgba8UnormSrgb,RenderAssetUsages::RENDER_WORLD);
    textures.insert(key.clone(),image);
    Some(key)
}
