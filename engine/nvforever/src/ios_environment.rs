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
    view:ViewLight,sun:Color,direction:Vec3,lux:f32,
}
impl Default for Environment{
    fn default()->Self{Self{label:"fallback daylight".into(),distant_cells:0,sky:Vec::new(),lights:Vec::new(),
        view:ViewLight{ambient:Color::WHITE,brightness:1000.0,fog:Color::srgb(0.53,0.62,0.70),near:250.0,far:1050.0},
        sun:Color::WHITE,direction:Vec3::new(0.5,0.8,-0.3).normalize(),lux:12000.0}}
}
fn convert(p:Vec3)->Vec3{Vec3::new(p.x,p.z,-p.y)}
fn linear(c:[f32;3])->Color{Color::linear_rgb(c[0].clamp(0.0,1.0),c[1].clamp(0.0,1.0),c[2].clamp(0.0,1.0))}
fn rgb(c:[u8;3])->Color{Color::srgb_u8(c[0],c[1],c[2])}
fn valid_fog(near:f32,far:f32,fallback:(f32,f32))->(f32,f32){
    if near.is_finite()&&far.is_finite()&&far>near&&far>0.0{(near.max(0.0)*UNIT,far*UNIT)}else{fallback}
}
pub(super) fn indoor(lo:&LoadOrder,schema:&Schema,id:u32)->Environment{
    let mut e=Environment::default();e.label="interior fallback".into();e.lux=0.0;e.view.brightness=600.0;e.view.ambient=Color::srgb(0.45,0.40,0.35);e.view.fog=Color::NONE;e.view.near=0.0;e.view.far=1000.0;
    if let Some(l)=fnv_world::lighting::cell_lighting(lo,schema,id){
        e.label=format!("CELL {id:08X} lighting");e.view.ambient=rgb(l.ambient);e.view.brightness=crate::sky::light_unit();
        e.sun=rgb(l.directional);e.lux=std::f32::consts::PI*crate::sky::light_unit()*l.directional_fade.clamp(0.0,1.0);
        e.direction=convert(crate::sky::interior_light_from(l.directional_rotation_xy,l.directional_rotation_z)).normalize_or(Vec3::Y);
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
    e.lights.push(Lamp{position:convert(Vec3::from_array(p.position)-origin)*UNIT,color:rgb(l.color),radius:radius.clamp(0.3,60.0),intensity:crate::lights::lumens(l.fade.clamp(0.0,4.0)*p.scale,crate::sky::light_unit()).clamp(0.0,2_000_000.0)});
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
    e.sun=linear(color(ColorType::Sunlight));e.view.ambient=linear(color(ColorType::Ambient));e.view.brightness=crate::sky::light_unit()*0.9;
    e.direction=convert(Vec3::from_array(sky::sun_direction(&c,hour,9.0f32.to_radians()))).normalize_or(Vec3::Y);
    e.lux=std::f32::consts::PI*crate::sky::light_unit()*0.75;
    e.view.fog=linear(color(ColorType::Fog));(e.view.near,e.view.far)=valid_fog(w.fog[0],w.fog[1],(250.0,1050.0));
    // Original atmosphere uses RGB vertex weights for horizon/lower/upper.
    let (h,l,u)=(color(ColorType::Horizon),color(ColorType::SkyLower),color(ColorType::SkyUpper));
    for md in sky_shapes(vfs,nif,"meshes\\sky\\atmosphere.nif").into_iter().take(1){
        let colors=md.positions.iter().enumerate().map(|(i,p)|{
            let weights=md.colors.get(i).copied().unwrap_or_else(||{let t=(Vec3::from_array(*p).normalize_or_zero().z*2.0).clamp(0.0,1.0);[0.0,1.0-t,t,1.0]});
            let v=crate::sky::dome_color([weights[0],weights[1],weights[2]],l,h,u);[v[0],v[1],v[2],1.0]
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
pub(super) fn distant(vfs:&Vfs,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,world:&fnv_world::index::Worldspace,scene:&mut Scene){
    let mut pos=Vec::new();let mut uv=Vec::new();let mut colors=Vec::new();let mut idx=Vec::new();let mut count=0usize;
    for dy in -12i32..=12{for dx in -12i32..=12{
        let ring=dx.abs().max(dy.abs());if ring<=1{continue;}
        let g=(scene.grid.0+dx,scene.grid.1+dy);
        let Some(c)=world.grid.get(&g).and_then(|id|ix.cells.get(id))else{continue;};
        let Some(h)=c.land.and_then(|id|load_land(lo,schema,id,LandParts::HEIGHTS)).and_then(|l|l.heights)else{continue;};
        if h.len()!=SIDE*SIDE||h.iter().any(|z|!z.is_finite()){continue;}
        // Same step at every far-cell boundary. A narrow skirt covers the near/far seam.
        let step=4usize;let n=(SIDE-1)/step+1;let first=pos.len() as u32;
        for y in 0..n{for x in 0..n{
            let xx=x*step;let yy=y*step;
            let gx=g.0 as f32*CELL_SIZE+xx as f32*CELL_SIZE/(SIDE-1) as f32;
            let gy=g.1 as f32*CELL_SIZE+yy as f32*CELL_SIZE/(SIDE-1) as f32;
            pos.push((convert(Vec3::new(gx,gy,h[yy*SIDE+xx])-scene.origin)*UNIT).to_array());
            uv.push([gx/512.0,gy/512.0]);colors.push([0.82,0.80,0.75,1.0]);
        }}
        for y in 0..n-1{for x in 0..n-1{let a=first+(y*n+x) as u32;let b=a+1;let c=a+n as u32;let d=c+1;idx.extend([a,b,d,a,d,c]);}}
        count+=1;
    }}
    if idx.is_empty(){return;}
    let mut mesh=Mesh::new(PrimitiveTopology::TriangleList,RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION,pos);mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0,uv);mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR,colors);
    scene.triangles+=idx.len()/3;mesh.insert_indices(Indices::U32(idx));mesh.compute_normals();
    let tex=super::ios_world::texture(vfs,DEFAULT_DIFFUSE,&mut scene.textures);
    if tex.is_some(){scene.textured+=1;}
    scene.draws.push(Draw{dynamic:None,key:None,shape:Shape{mesh,texture:tex,alpha:None},transform:Transform::IDENTITY,terrain:true});
    scene.environment.distant_cells=count;
}
#[derive(Component)]
pub(super) struct SkyFollow;
pub(super) fn spawn(commands:&mut Commands,root:Entity,meshes:&mut Assets<Mesh>,materials:&mut Assets<StandardMaterial>,handles:&BTreeMap<String,Handle<Image>>,e:Environment){
    let sun=commands.spawn((DirectionalLight{color:e.sun,illuminance:e.lux,shadow_maps_enabled:false,..default()},Transform::IDENTITY.looking_to(-e.direction,if e.direction.y.abs()>0.98{Vec3::Z}else{Vec3::Y}))).id();
    commands.entity(root).add_child(sun);
    for lamp in e.lights{
        let ent=commands.spawn((PointLight{color:lamp.color,intensity:lamp.intensity,range:lamp.radius,..default()},Transform::from_translation(lamp.position))).id();
        commands.entity(root).add_child(ent);
    }
    for part in e.sky{
        let tex=part.texture.as_ref().and_then(|k|handles.get(k)).cloned();
        let ent=commands.spawn((SkyFollow,Mesh3d(meshes.add(part.mesh)),MeshMaterial3d(materials.add(StandardMaterial{unlit:true,fog_enabled:false,cull_mode:None,base_color_texture:tex,alpha_mode:if part.blend{AlphaMode::Blend}else{AlphaMode::Opaque},..default()})),Transform::IDENTITY)).id();
        commands.entity(root).add_child(ent);
    }
    commands.insert_resource(e.view);
}
pub(super) fn apply(mut commands:Commands,walk:Res<super::Walk>,view:Option<Res<ViewLight>>,mut ambient:ResMut<GlobalAmbientLight>,camera:Query<(Entity,&Transform),With<super::ViewerCamera>>,mut sky:Query<&mut Transform,(With<SkyFollow>,Without<super::ViewerCamera>)>){
    let Some((entity,cam))=camera.iter().next()else{return;};
    if !walk.active{
        if view.is_some(){commands.remove_resource::<ViewLight>();commands.entity(entity).remove::<DistanceFog>();*ambient=GlobalAmbientLight::default();}
        return;
    }
    if let Some(view)=view{if view.is_changed(){
        ambient.color=view.ambient;ambient.brightness=view.brightness;
        commands.entity(entity).insert(DistanceFog{color:view.fog,falloff:FogFalloff::Linear{start:view.near,end:view.far},..default()});
    }}
    for mut t in &mut sky{if t.translation!=cam.translation{t.translation=cam.translation;}}
}
