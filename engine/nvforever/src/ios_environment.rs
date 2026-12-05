//! Mobile presentation of authored weather, cell lights and distant LAND.
use bevy::{asset::RenderAssetUsages,mesh::{Indices,PrimitiveTopology},prelude::*,pbr::{DistanceFog,FogFalloff}};
use fnv_esm::{LoadOrder,Schema};
use fnv_world::{WorldIndex,CELL_SIZE,land::{load_land,LandParts,SIDE,DEFAULT_DIFFUSE},sky::{self,ColorType}};
use fnv_vfs::Vfs;
use std::collections::BTreeMap;
use super::ios_world::{Scene,Draw,UNIT};
use super::ios_assets::Shape;

pub(super) struct SkyPart{mesh:Mesh,texture:Option<String>,blend:bool}
pub(super) struct Lamp{position:Vec3,color:Color,radius:f32,intensity:f32}
#[derive(Resource)]
pub(super) struct ViewLight{ambient:Color,brightness:f32,fog:Color,near:f32,far:f32}
pub(super) struct Environment{
    pub label:String,pub distant_cells:usize,pub sky:Vec<SkyPart>,pub lights:Vec<Lamp>,
    view:ViewLight,sun:Color,direction:Vec3,lux:f32,shadows:bool,
}
impl Default for Environment{
    fn default()->Self{Self{label:"fallback daylight".into(),distant_cells:0,sky:Vec::new(),lights:Vec::new(),
        view:ViewLight{ambient:Color::WHITE,brightness:1000.0,fog:Color::srgb(0.53,0.62,0.70),near:250.0,far:1050.0},
        sun:Color::WHITE,direction:Vec3::new(0.5,0.8,-0.3).normalize(),lux:12000.0,shadows:true}}
}
fn light_unit()->f32{1.0/bevy::camera::Exposure::default().exposure()}
fn interior_light_from(xy:i32,z:i32)->Vec3{
    let (az,el)=((xy as f32).to_radians(),(z as f32).to_radians());
    -Vec3::new(az.sin()*el.cos(),az.cos()*el.cos(),el.sin())
}
fn lumens(brightness:f32,unit:f32)->f32{4.0*std::f32::consts::PI.powi(2)*brightness*unit}
fn dome_color(w:[f32;3],l:[f32;3],h:[f32;3],u:[f32;3])->[f32;3]{
    let display=|v:f32|if v<=0.0031308{12.92*v}else{1.055*v.powf(1.0/2.4)-0.055};
    let linear=|v:f32|if v<=0.04045{v/12.92}else{((v+0.055)/1.055).powf(2.4)};
    std::array::from_fn(|i|linear(w[0]*display(h[i])+w[1]*display(l[i])+w[2]*display(u[i])))
}
fn convert(p:Vec3)->Vec3{Vec3::new(p.x,p.z,-p.y)}
fn linear(c:[f32;3])->Color{Color::linear_rgb(c[0].clamp(0.0,1.0),c[1].clamp(0.0,1.0),c[2].clamp(0.0,1.0))}
fn rgb(c:[u8;3])->Color{Color::srgb_u8(c[0],c[1],c[2])}
fn valid_fog(near:f32,far:f32,fallback:(f32,f32))->(f32,f32){
    if near.is_finite()&&far.is_finite()&&far>near&&far>0.0{(near.max(0.0)*UNIT,far*UNIT)}else{fallback}
}
pub(super) fn indoor(lo:&LoadOrder,schema:&Schema,id:u32)->Environment{
    let mut e=Environment::default();e.label="interior fallback".into();e.shadows=false;e.lux=0.0;e.view.brightness=600.0;e.view.ambient=Color::srgb(0.45,0.40,0.35);e.view.fog=Color::NONE;e.view.near=0.0;e.view.far=1000.0;
    if let Some(l)=fnv_world::lighting::cell_lighting(lo,schema,id){
        e.label=format!("CELL {id:08X} lighting");e.view.ambient=rgb(l.ambient);e.view.brightness=light_unit()*1.20;
        e.sun=rgb(l.directional);e.lux=std::f32::consts::PI*light_unit()*l.directional_fade.clamp(0.0,1.0);
        e.direction=convert(interior_light_from(l.directional_rotation_xy,l.directional_rotation_z)).normalize_or(Vec3::Y);
        if l.fog_far>l.fog_near{e.view.fog=rgb(l.fog_color);(e.view.near,e.view.far)=valid_fog(l.fog_near,l.fog_far,(0.0,1000.0));}
    }e
}
pub(super) fn placed_light(lo:&LoadOrder,schema:&Schema,p:&fnv_world::Placement,origin:Vec3,e:&mut Environment){
    if e.lights.len()>=48{return;}
    let Some(l)=p.base.and_then(|b|fnv_world::lighting::light_data(lo,schema,b))else{return;};
    use fnv_world::lighting::light_flags::*;
    if l.flags&(NEGATIVE|OFF_BY_DEFAULT)!=0||l.color==[0;3]||!l.fade.is_finite()||l.fade<=0.0{return;}
    let radius=fnv_world::lighting::placed_light_radius(l.radius,fnv_world::lighting::ref_xrds(lo,schema,p.form_id))*UNIT;
    if !radius.is_finite()||radius<=0.0{return;}
    e.lights.push(Lamp{position:convert(Vec3::from_array(p.position)-origin)*UNIT,color:rgb(l.color),radius:radius.clamp(0.3,60.0),intensity:lumens(l.fade.clamp(0.0,4.0)*p.scale,light_unit()).clamp(0.0,1_200_000.0)});
}
fn sky_shapes(vfs:&Vfs,nif:&fnv_nif::Schema,path:&str)->Vec<fnv_nif::scene::MeshData>{
    let Some(Ok(bytes))=vfs.read_at_most(path,8*1024*1024,8*1024*1024)else{return vec![];};
    let Ok(file)=fnv_nif::NifFile::parse(&bytes,Some(nif))else{return vec![];};
    let dec=fnv_nif::scene::Decoded::new(&file,&bytes,nif);
    fnv_nif::scene::scene_objects(&file,&dec).iter().filter(|o|!o.is_node).filter_map(|o|{
        let shape=dec.blocks[o.block].as_ref().ok()?;
        let md=fnv_nif::scene::mesh_data(dec.get(shape.block_ref("data")?)?);
        (!md.positions.is_empty()&&!md.triangles.is_empty()).then_some(md)
    }).take(4).collect()
}
fn mesh(md:fnv_nif::scene::MeshData,radius:f32,colors:Vec<[f32;4]>)->Option<Mesh>{
    let n=md.positions.len();if n>100_000||colors.len()!=n{return None;}
    let extent=md.positions.iter().map(|p|Vec3::from_array(*p).length()).fold(0.0f32,f32::max);
    if !extent.is_finite()||extent<0.01{return None;}
    let pos=md.positions.iter().map(|p|(convert(Vec3::from_array(*p))*radius/extent).to_array()).collect::<Vec<_>>();
    let uv=md.uv_sets.into_iter().next().filter(|u|u.len()==n).unwrap_or_else(||vec![[0.0;2];n]);
    let idx=md.triangles.into_iter().filter(|t|t.iter().all(|i|(*i as usize)<n)).flatten().collect::<Vec<_>>();
    if idx.is_empty(){return None;}
    let mut m=Mesh::new(PrimitiveTopology::TriangleList,RenderAssetUsages::RENDER_WORLD);
    m.insert_attribute(Mesh::ATTRIBUTE_POSITION,pos);m.insert_attribute(Mesh::ATTRIBUTE_NORMAL,vec![[0.0,1.0,0.0];n]);m.insert_attribute(Mesh::ATTRIBUTE_COLOR,colors);m.insert_attribute(Mesh::ATTRIBUTE_UV_0,uv);m.insert_indices(Indices::U32(idx));Some(m)
}
pub(super) fn outdoor(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,schema:&Schema,climate:Option<u32>,textures:&mut BTreeMap<String,Image>)->Environment{
    let mut e=Environment::default();
    // Fixed authored 12:00 daylight sample until the game clock is connected.
    let hour=12.0;
    let Some(c)=climate.and_then(|id|sky::climate(lo,schema,id))else{return e;};
    let Some(w)=sky::default_weather(&c,|_|None).and_then(|id|sky::weather(lo,schema,id)).or_else(||c.weathers.iter().max_by_key(|w|w.chance).and_then(|w|sky::weather(lo,schema,w.weather)))else{return e;};
    e.label=format!("{} at noon",w.edid.as_deref().unwrap_or("authored weather"));
    let color=|t|w.color(&c,t,hour);
    e.sun=linear(color(ColorType::Sunlight));e.view.ambient=linear(color(ColorType::Ambient));e.view.brightness=light_unit()*1.24;
    e.direction=convert(Vec3::from_array(sky::sun_direction(&c,hour,9.0f32.to_radians()))).normalize_or(Vec3::Y);
    e.lux=std::f32::consts::PI*light_unit()*1.05;
    e.view.fog=linear(color(ColorType::Fog));(e.view.near,e.view.far)=valid_fog(w.fog[0],w.fog[1],(250.0,1050.0));
    // Original atmosphere uses RGB vertex weights for horizon/lower/upper.
    let (h,l,u)=(color(ColorType::Horizon),color(ColorType::SkyLower),color(ColorType::SkyUpper));
    for md in sky_shapes(vfs,nif,"meshes\\sky\\atmosphere.nif").into_iter().take(1){
        let colors=md.positions.iter().enumerate().map(|(i,p)|{
            let weights=md.colors.get(i).copied().unwrap_or_else(||{let t=(Vec3::from_array(*p).normalize_or_zero().z*2.0).clamp(0.0,1.0);[0.0,1.0-t,t,1.0]});
            let v=dome_color([weights[0],weights[1],weights[2]],l,h,u);[v[0],v[1],v[2],1.0]
        }).collect();
        if let Some(mesh)=mesh(md,1800.0,colors){e.sky.push(SkyPart{mesh,texture:None,blend:false});}
    }
    for (i,md) in sky_shapes(vfs,nif,"meshes\\sky\\clouds.nif").into_iter().enumerate(){
        let Some(raw)=w.cloud_textures.get(i).and_then(|t|t.as_deref())else{continue;};
        let Some(tex)=super::ios_world::texture(vfs,raw,textures)else{continue;};
        let col=w.cloud_color(&c,i,hour);
        let colors=(0..md.positions.len()).map(|j|[col[0],col[1],col[2],md.colors.get(j).map_or(1.0,|v|v[3])]).collect();
        if let Some(mesh)=mesh(md,1750.0-i as f32*5.0,colors){e.sky.push(SkyPart{mesh,texture:Some(tex),blend:true});}
    }
    e
}

// Distant render-only landscape made from actual LAND heights, not invented mountains.
// Merge into one mesh and leave the verified 3x3 collision/streaming region unchanged.
thread_local!{
    static HEIGHTS:std::cell::RefCell<BTreeMap<u32,Vec<f32>>>=Default::default();
}
fn far_heights(lo:&LoadOrder,schema:&Schema,id:u32)->Option<Vec<f32>>{
    if let Some(h)=HEIGHTS.with(|c|c.borrow().get(&id).cloned()){return Some(h);}
    let h=load_land(lo,schema,id,LandParts::HEIGHTS)?.heights?;
    if h.len()!=SIDE*SIDE||h.iter().any(|z|!z.is_finite()){return None;}
    HEIGHTS.with(|c|{let mut c=c.borrow_mut();if c.len()>=2048{if let Some(k)=c.keys().next().copied(){c.remove(&k);}}c.insert(id,h.clone());});
    Some(h)
}
pub(super) fn distant(vfs:&Vfs,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,world:&fnv_world::index::Worldspace,scene:&mut Scene){
    // Fixed 4x4-cell chunks allow overlapping render assets to survive a cell change.
    let mut chunks:BTreeMap<(i32,i32),Vec<((i32,i32),u32)>>=BTreeMap::new();
    let (cx,cy)=(scene.grid.0.div_euclid(4),scene.grid.1.div_euclid(4));
    for y in (cy-3)*4..(cy+4)*4{for x in (cx-3)*4..(cx+4)*4{
        let g=(x,y);
        if scene.heights.contains_key(&g){continue;}
        let Some(id)=world.grid.get(&g).and_then(|id|ix.cells.get(id)).and_then(|c|c.land)else{continue;};
        chunks.entry((g.0.div_euclid(4),g.1.div_euclid(4))).or_default().push((g,id));
    }}
    let tex=super::ios_world::texture(vfs,DEFAULT_DIFFUSE,&mut scene.textures);
    for ((cx,cy),cells) in chunks{
        if super::ios_world::cancelled(){return;}
        let mut pos=Vec::new();let mut uv=Vec::new();let mut colors=Vec::new();let mut idx=Vec::new();let mut mask=0u16;let mut skirts=0u64;
        for (g,id) in cells{
            let Some(h)=far_heights(lo,schema,id)else{continue;};
            mask|=1u16<<((g.0.rem_euclid(4)*4+g.1.rem_euclid(4)) as u32);
            // A stable intermediate band uses 16x16 terrain squares per cell;
            // distant chunks retain the lower detail grid. Chunk anchoring avoids
            // changing resolution every time the player crosses a cell.
            let mid=(cx-scene.grid.0.div_euclid(4)).abs().max((cy-scene.grid.1.div_euclid(4)).abs())<=1;
            let step=if mid{2usize}else{4usize};let n=(SIDE-1)/step+1;let first=pos.len() as u32;
            for y in 0..n{for x in 0..n{
                let xx=x*step;let yy=y*step;
                let gx=g.0 as f32*CELL_SIZE+xx as f32*CELL_SIZE/(SIDE-1) as f32;
                let gy=g.1 as f32*CELL_SIZE+yy as f32*CELL_SIZE/(SIDE-1) as f32;
                pos.push((convert(Vec3::new(gx,gy,h[yy*SIDE+xx])-scene.origin)*UNIT).to_array());
                uv.push([gx/512.0,gy/512.0]);colors.push([0.82,0.80,0.75,1.0]);
            }}
            for y in 0..n-1{for x in 0..n-1{let a=first+(y*n+x) as u32;let b=a+1;let c=a+n as u32;let d=c+1;idx.extend([a,b,d,a,d,c]);}}
            // Seam skirts at the high-detail boundary only. Original cell heights
            // are unchanged; these close vertical cracks caused by decimation.
            for (neighbor,edge) in [((g.0-1,g.1),0),((g.0+1,g.1),1),((g.0,g.1-1),2),((g.0,g.1+1),3)]{
                let near_chunk=|g:(i32,i32)|(g.0.div_euclid(4)-scene.grid.0.div_euclid(4)).abs().max((g.1.div_euclid(4)-scene.grid.1.div_euclid(4)).abs())<=1;
                if !scene.heights.contains_key(&neighbor)&&near_chunk(neighbor)==mid{continue;}
                let cell_bit=(g.0.rem_euclid(4)*4+g.1.rem_euclid(4)) as u32;
                skirts|=1u64<<(cell_bit*4+edge as u32);
                for k in 0..n-1{
                    let at=|k:usize|->u32{first+match edge{0=>k*n,1=>k*n+n-1,2=>k,_=>(n-1)*n+k} as u32};
                    let a=at(k);let b=at(k+1);let c=pos.len() as u32;let d=c+1;
                    for j in [a,b]{let mut p=pos[j as usize];p[1]-=3.0;pos.push(p);uv.push(uv[j as usize]);colors.push(colors[j as usize]);}
                    idx.extend([a,b,d,a,d,c]);
                }
            }
            scene.environment.distant_cells+=1;
        }
        if idx.is_empty(){continue;}
        let mut mesh=Mesh::new(PrimitiveTopology::TriangleList,RenderAssetUsages::RENDER_WORLD);
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION,pos);mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0,uv);mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR,colors);
        scene.triangles+=idx.len()/3;mesh.insert_indices(Indices::U32(idx));mesh.compute_normals();
        if tex.is_some(){scene.textured+=1;}
        // Exact terrain membership and seam topology, not the moving region center.
        let tier=if (cx-scene.grid.0.div_euclid(4)).abs().max((cy-scene.grid.1.div_euclid(4)).abs())<=1{2}else{4};
        let key=format!("far:{cx}:{cy}:{mask}:{skirts:016x}:{tier}");
        scene.draws.push(Draw{stable:Some(key.clone()),dynamic:None,key:Some((key,0)),shape:Shape{mesh,texture:tex.clone(),alpha:None,look:Default::default(),motion:None},transform:Transform::IDENTITY,terrain:true});
    }
}

// Read original object-block NIFs, retaining their authored world transforms.
// Fully distant blocks only: never overlay the near 3x3 world or its physics.
thread_local!{static LOD_CACHE:std::cell::RefCell<(BTreeMap<String,super::ios_assets::Preview>,std::collections::VecDeque<String>,usize)>=Default::default();}
fn lod_model(vfs:&Vfs,nif:&fnv_nif::Schema,path:&str)->Option<super::ios_assets::Preview>{
    if let Some(m)=LOD_CACHE.with(|c|{let mut c=c.borrow_mut();let m=c.0.get(path).cloned()?;c.1.retain(|k|k!=path);c.1.push_back(path.into());Some(m)}){return Some(m);}
    let m=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||super::ios_assets::lod_candidate(vfs,nif,path))).ok().flatten()?;
    let size=|m:&super::ios_assets::Preview|m.triangles*128+m.textures.values().map(|i|i.data.as_ref().map_or(0,|d|d.len())).sum::<usize>();
    let n=size(&m);if n<=16*1024*1024{LOD_CACHE.with(|c|{let mut c=c.borrow_mut();while c.2+n>96*1024*1024||c.0.len()>=64{let Some(k)=c.1.pop_front()else{break;};if let Some(old)=c.0.remove(&k){c.2=c.2.saturating_sub(size(&old));}}c.2+=n;c.0.insert(path.into(),m.clone());c.1.push_back(path.into());});}Some(m)
}
pub(super) fn distant_objects(vfs:&Vfs,nif:&fnv_nif::Schema,scene:&mut Scene,world_name:&str){
    let mut count=0;let mut triangles=0usize;let mut found=0;let mut failed=0;let mut limited=0;
    let (gx,gy)=scene.grid;
    let mut blocks=Vec::new();
    for y in (gy.div_euclid(4)-3)..=(gy.div_euclid(4)+3){for x in (gx.div_euclid(4)-3)..=(gx.div_euclid(4)+3){
        let (cx,cy)=(x*4,y*4);
        // Include overlapping blocks, but remove triangles in the active full cells.
        // Quantize the selection centre to the 4x4 LOD grid, preventing unrelated distant swaps every cell.
        let (ax,ay)=(gx.div_euclid(4)*4+2,gy.div_euclid(4)*4+2);
        blocks.push(((cx+2-ax).pow(2)+(cy+2-ay).pow(2),cx,cy));
    }}
    blocks.sort();
    for (_,x,y) in blocks{
        if super::ios_world::cancelled(){return;}
        if count>=36||triangles>=360_000{break;}
        let path=format!("meshes\\landscape\\lod\\{world_name}\\blocks\\{world_name}.level4.x{x}.y{y}.nif");
        if !vfs.exists(&path){continue;}
        found+=1;
        let Some(mut m)=lod_model(vfs,nif,&path)else{failed+=1;if failed<=4{scene.detail.push_str(&format!("LOD decode skipped: {path}\n"));}continue;};
        if triangles+m.triangles>360_000{limited+=1;continue;}
        let bits=(0..16).fold(0u16,|mask,i|if scene.heights.contains_key(&(x+i%4,y+i/4)){mask|(1u16<<i)}else{mask});
        let overlap=bits!=0;
        let mask=if overlap{format!(":{bits:04x}")}else{String::new()};
        if overlap{
            for shape in &mut m.shapes{
                use bevy::mesh::VertexAttributeValues;
                let Some(VertexAttributeValues::Float32x3(pos))=shape.mesh.attribute(Mesh::ATTRIBUTE_POSITION)else{continue;};
                let Some(Indices::U32(indices))=shape.mesh.indices()else{continue;};
                let kept:Vec<u32>=indices.chunks_exact(3).filter(|tri|{
                    let v=(Vec3::from_array(pos[tri[0] as usize])+Vec3::from_array(pos[tri[1] as usize])+Vec3::from_array(pos[tri[2] as usize]))/3.0;
                    let cell=fnv_world::cell_of(v.x,-v.z);
                    !scene.heights.contains_key(&cell)
                }).flatten().copied().collect();
                shape.mesh.insert_indices(Indices::U32(kept));
            }
            m.triangles=m.shapes.iter().map(|s|s.mesh.indices().map_or(0,|i|i.len()/3)).sum();
        }
        if m.triangles==0{continue;}
        // LOD is optional; do not displace the near world's texture allocation.
        let mut bytes=scene.textures.values().map(|im|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>();
        for (key,image) in std::mem::take(&mut m.textures){
            let n=image.data.as_ref().map_or(0,|d|d.len());
            if !scene.textures.contains_key(&key)&&scene.textures.len()<520&&bytes+n<=576*1024*1024{scene.textures.insert(key,image);bytes+=n;}
        }
        for (i,mut shape) in m.shapes.into_iter().enumerate(){
            if shape.mesh.indices().is_some_and(|i|i.len()==0){continue;}
            // Missing cutout atlas must not turn distant foliage into opaque planes.
            if shape.texture.as_ref().is_none_or(|k|!scene.textures.contains_key(k)){continue;}
            scene.textured+=1;
            scene.draws.push(Draw{stable:Some(format!("lod:{path}{mask}:{i}")),dynamic:None,key:Some((format!("{path}{mask}"),i)),shape,transform:Transform::from_translation(-convert(scene.origin)*UNIT).with_scale(Vec3::splat(UNIT)),terrain:false});
        }
        triangles+=m.triangles;scene.triangles+=m.triangles;count+=1;
    }
    scene.detail.push_str(&format!("Original distant object blocks: {count} | {triangles} triangles | {found} archive matches | {failed} decode failures | {limited} budget skips\n"));
}
#[derive(Component)]
pub(super) struct SkyFollow;
#[derive(Component)]
pub(super) struct CloudDrift(f32);
pub(super) fn spawn(commands:&mut Commands,root:Entity,meshes:&mut Assets<Mesh>,materials:&mut Assets<StandardMaterial>,handles:&BTreeMap<String,Handle<Image>>,e:Environment){
    let sun=commands.spawn((DirectionalLight{color:e.sun,illuminance:e.lux,shadow_maps_enabled:e.shadows,shadow_depth_bias:bevy::light::DirectionalLight::DEFAULT_SHADOW_DEPTH_BIAS*1.25,shadow_normal_bias:bevy::light::DirectionalLight::DEFAULT_SHADOW_NORMAL_BIAS*1.20,..default()},bevy::light::CascadeShadowConfigBuilder{num_cascades:2,first_cascade_far_bound:15.0,maximum_distance:100.0,minimum_distance:0.15,..default()}.build(),Transform::IDENTITY.looking_to(-e.direction,if e.direction.y.abs()>0.98{Vec3::Z}else{Vec3::Y}))).id();
    commands.entity(root).add_child(sun);
    for lamp in e.lights{
        let ent=commands.spawn((PointLight{color:lamp.color,intensity:lamp.intensity,range:lamp.radius,..default()},Transform::from_translation(lamp.position))).id();
        commands.entity(root).add_child(ent);
    }
    for (i,part) in e.sky.into_iter().enumerate(){
        let cloud=part.blend;
        let tex=part.texture.as_ref().and_then(|k|handles.get(k)).cloned();
        let ent=commands.spawn((SkyFollow,bevy::light::NotShadowCaster,bevy::light::NotShadowReceiver,Mesh3d(meshes.add(part.mesh)),MeshMaterial3d(materials.add(StandardMaterial{unlit:true,fog_enabled:false,cull_mode:None,base_color_texture:tex,alpha_mode:if part.blend{AlphaMode::Blend}else{AlphaMode::Opaque},..default()})),Transform::IDENTITY)).id();
        if cloud{commands.entity(ent).insert(CloudDrift(0.0008*(i as f32+1.0)));}
        commands.entity(root).add_child(ent);
    }
    commands.insert_resource(e.view);
}
pub(super) fn apply(mut commands:Commands,walk:Res<super::Walk>,view:Option<Res<ViewLight>>,mut ambient:ResMut<GlobalAmbientLight>,camera:Query<(Entity,&Transform),With<super::ViewerCamera>>,time:Res<Time>,mut sky:Query<(&mut Transform,Option<&CloudDrift>),(With<SkyFollow>,Without<super::ViewerCamera>)>){
    let Some((entity,cam))=camera.iter().next()else{return;};
    if !walk.active{
        if view.is_some(){commands.remove_resource::<ViewLight>();commands.entity(entity).remove::<DistanceFog>();*ambient=GlobalAmbientLight::default();}
        return;
    }
    if let Some(view)=view{if view.is_changed(){
        ambient.color=view.ambient;ambient.brightness=view.brightness;
        commands.entity(entity).insert(DistanceFog{color:view.fog,falloff:FogFalloff::Linear{start:view.near,end:view.far},..default()});
    }}
    for (mut t,cloud) in &mut sky{if t.translation!=cam.translation{t.translation=cam.translation;}if let Some(c)=cloud{t.rotation=Quat::from_rotation_y((time.elapsed_secs()*c.0).rem_euclid(std::f32::consts::TAU));}}
}
