//! Bounded, read-only Goodsprings exterior preview, not the gameplay simulation.
use bevy::{asset::RenderAssetUsages, mesh::{Indices, PrimitiveTopology}, prelude::*};
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_world::{WorldIndex, CELL_SIZE, land::{load_land, land_texture, LandParts, SIDE, DEFAULT_DIFFUSE}, placed::{placement, base_object, Placement}};
use fnv_vfs::Vfs;
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, sync::mpsc::Sender};
use super::ios_assets::{self, Shape};

pub(super) const UNIT: f32 = 0.014;
const MAX_TEXTURES: usize = 480;
const TEXTURE_BYTES:usize=512*1024*1024;
pub(super) const NEAR_RADIUS:i32=2;
// A worker-local cancellation token leaves startup and ordinary data scans untouched.
thread_local!{static CANCEL:std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>=Default::default();}
pub(super) fn set_cancel(token:std::sync::Arc<std::sync::atomic::AtomicBool>){CANCEL.with(|c|*c.borrow_mut()=Some(token));}
pub(super) fn cancelled()->bool{CANCEL.with(|c|c.borrow().as_ref().is_some_and(|v|v.load(std::sync::atomic::Ordering::Relaxed)))}
fn check_cancel()->Result<(),String>{if cancelled(){Err("Region preparation superseded".into())}else{Ok(())}}

pub(super) struct Draw {
    pub stable:Option<String>,
    pub dynamic: Option<u32>,
    pub key: Option<(String,usize)>,
    pub shape: Shape,
    pub transform: Transform,
    pub terrain: bool,
}
pub(super) struct Scene {
    pub environment: super::ios_environment::Environment,
    pub items:Vec<super::ios_gameplay::Pickup>,
    pub bootstrap:Option<super::ios_gameplay::Bootstrap>,
    pub actors:Vec<super::ios_actors::Plan>,
    pub doors: Vec<Door>,
    pub interior: bool,
    pub world:Option<u32>,
    pub cell_id:u32,
    pub name: String,
    pub physics: super::ios_physics::ScenePhysics,
    pub draws: Vec<Draw>,
    pub textures: BTreeMap<String, Image>,
    pub heights: BTreeMap<(i32,i32),Vec<f32>>,
    pub grid: (i32,i32),
    pub origin: Vec3,
    pub cells: usize,
    pub placed: usize,
    pub textured: usize,
    pub triangles: usize,
    pub start: Vec3,
    pub heading: f32,
    pub detail: String,
}

fn convert(p: Vec3) -> Vec3 { Vec3::new(p.x,p.z,-p.y) }
fn enabled(lo: &LoadOrder, schema: &Schema, p: &Placement, depth: usize) -> bool {
    if p.deleted() || depth > 16 { return false; }
    match p.enable_parent {
        None => !p.initially_disabled(),
        Some((parent, opposite)) => placement(lo,schema,parent)
            .map_or(!opposite && !p.initially_disabled(), |pp| enabled(lo,schema,&pp,depth+1) != opposite),
    }
}
pub(super) fn texture(vfs: &Vfs, path: &str, textures: &mut BTreeMap<String,Image>) -> Option<String> {
    let key = fnv_vfs::texture_path(path);
    let key = if key.starts_with("textures\\") { key } else { format!("textures\\{key}") };
    if textures.contains_key(&key) { return Some(key); }
    if textures.len() >= MAX_TEXTURES || textures.values().map(|im|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>()>TEXTURE_BYTES-4*1024*1024 { return None; }
    let bytes = vfs.read_at_most(&key,16*1024*1024,16*1024*1024)?.ok()?;
    let dds = fnv_dds::Dds::parse(&bytes).ok()?;
    if dds.header.width > 1024 || dds.header.height > 1024 { return None; }
    let mut image = nvf_assets::texture::dds_image(&bytes,true,false).or_else(|_|nvf_assets::texture::dds_image_top(&bytes,true,false)).ok()?;
    image.sampler = nvf_assets::texture::sampler();
    textures.insert(key.clone(),image);
    Some(key)
}

impl Scene {
    pub(super) fn ground(&self, x:f32,z:f32) -> Option<f32> {
        ground(&self.heights,self.origin,x,z)
    }
}
pub(super) fn ground(heights:&BTreeMap<(i32,i32),Vec<f32>>,origin:Vec3,x:f32,z:f32) -> Option<f32> {
    let gx = x/UNIT + origin.x;
    let gy = -z/UNIT + origin.y;
    let cell = fnv_world::cell_of(gx,gy);
    let h = heights.get(&cell)?;
    let u = ((gx-cell.0 as f32*CELL_SIZE)/CELL_SIZE*(SIDE-1) as f32).clamp(0.0,(SIDE-1) as f32);
    let v = ((gy-cell.1 as f32*CELL_SIZE)/CELL_SIZE*(SIDE-1) as f32).clamp(0.0,(SIDE-1) as f32);
    let c=(u.floor() as usize).min(SIDE-2); let r=(v.floor() as usize).min(SIDE-2);
    let fx=u-c as f32; let fy=v-r as f32;
    let a=h[r*SIDE+c]; let b=h[r*SIDE+c+1]; let c0=h[(r+1)*SIDE+c]; let d=h[(r+1)*SIDE+c+1];
    let y=if fy<=fx { a+(b-a)*fx+(d-b)*fy } else { a+(d-c0)*fx+(c0-a)*fy };
    Some((y-origin.z)*UNIT)
}

pub(super) fn prepare(vfs:&Vfs, nif:&fnv_nif::Schema, paths:&BTreeMap<&str,PathBuf>, schema:&Schema, progress:&Sender<String>) -> Result<Scene,String> {
    let _=progress.send("Indexing original world records...".into());
    let mut plugins=Vec::new();
    for name in fnv_vfs::DEFAULT_PLUGINS {
        let p=paths.get(name).ok_or_else(|| format!("Missing master {name}"))?;
        let mut plugin=Plugin::open(p).map_err(|e| e.to_string())?;
        plugin.name=name.into(); plugins.push(plugin);
    }
    let lo=LoadOrder::new(&plugins).map_err(|e| e.to_string())?;
    let ix=WorldIndex::build(&lo,schema);
    let world=ix.world_by_name("WastelandNV").ok_or("WastelandNV not found")?;
    let cell=ix.cell_by_name("Goodsprings").filter(|c| c.world==Some(world.form_id) && c.grid.is_some())
        .or_else(|| ix.cells.values().filter(|c| c.world==Some(world.form_id) && c.grid.is_some() && c.land.is_some())
            .filter(|c| c.edid.as_ref().is_some_and(|n| n.to_ascii_lowercase().starts_with("goodsprings")))
            .min_by_key(|c| (c.edid.as_ref().map_or(usize::MAX,|n| n.len()), c.form_id)))
        .ok_or("No exterior Goodsprings cell found")?;
    let grid=cell.grid.ok_or("Goodsprings has no exterior grid")?;
    let center_id=cell.land.ok_or("Goodsprings LAND missing")?;
    let center_land=load_land(&lo,schema,center_id,LandParts::HEIGHTS).and_then(|l| l.heights).ok_or("Goodsprings heightmap unavailable")?;
    if center_land.len()!=SIDE*SIDE || center_land.iter().any(|h| !h.is_finite()) {return Err("Invalid center LAND heights".into());}
    let origin=Vec3::new((grid.0 as f32+0.5)*CELL_SIZE,(grid.1 as f32+0.5)*CELL_SIZE,center_land[SIDE*SIDE/2]);
    let mut scene=region(vfs,nif,&lo,&ix,schema,world.form_id,grid,origin,progress)?;
    // Use the original exit teleport from Doc Mitchell's interior, not a synthetic spawn.
    if let Some(exit)=placement(&lo,schema,0x00103E61).and_then(|p|door_link(&lo,&ix,schema,&p,origin)).filter(|d|d.world==Some(world.form_id)&&fnv_world::cell_of(d.entry.x,d.entry.y)==grid){
        scene.start=convert(exit.entry-origin)*UNIT+Vec3::Y*1.65;scene.heading=exit.heading;
        scene.detail.push_str("Post-character-generation test spawn: original Doc Mitchell exit XTEL\n");
    }
    scene.bootstrap=Some(super::ios_gameplay::bootstrap(vfs,&lo,schema,&mut scene.detail));
    Ok(scene)
}

pub(super) fn grid_at(origin:Vec3, eye:Vec3)->(i32,i32) {
    fnv_world::cell_of(eye.x/UNIT+origin.x,-eye.z/UNIT+origin.y)
}

pub(super) fn region(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,world_id:u32,grid:(i32,i32),origin:Vec3,progress:&Sender<String>)->Result<Scene,String>{
    let world=ix.worldspaces.get(&world_id).ok_or("Exterior worldspace unavailable")?;
    let cell=world.grid.get(&grid).and_then(|id|ix.cells.get(id)).ok_or("Exterior cell unavailable")?;
    let mut scene=Scene { environment:super::ios_environment::Environment::default(),actors:Vec::new(),items:Vec::new(),bootstrap:None, doors:Vec::new(), interior:false,world:Some(world_id),cell_id:cell.form_id, name:cell.name.clone().or_else(||cell.edid.clone()).unwrap_or_else(||"Mojave Wasteland".into()), physics:super::ios_physics::ScenePhysics::new(), draws:Vec::new(), textures:BTreeMap::new(), heights:BTreeMap::new(), grid,origin,cells:0,placed:0,textured:0,triangles:0,start:Vec3::ZERO,heading:0.0,detail:format!("World {:08X} | cell {:08X} {:?} | grid {:?} | index errors {}\n",world.form_id,cell.form_id,cell.edid,grid,ix.errors.len()) };
    let mut ids=BTreeSet::new();
    let _=progress.send("Preparing original Goodsprings terrain...".into());
    let half=(SIDE-1)/2;
    for dy in -NEAR_RADIUS..=NEAR_RADIUS { for dx in -NEAR_RADIUS..=NEAR_RADIUS {
        check_cancel()?;
        let g=(grid.0+dx,grid.1+dy);
        let Some(c)=world.grid.get(&g).and_then(|id| ix.cells.get(id)) else {continue};
        let Some(land)=c.land.and_then(|id| load_land(&lo,schema,id,LandParts::ALL)) else {continue};
        let Some(h)=land.heights.as_ref().filter(|h|h.len()==SIDE*SIDE && h.iter().all(|x|x.is_finite())) else {continue};
        for q in 0..4 {
            check_cancel()?;
            let ox=(q%2)*half; let oy=(q/2)*half;
            let n=half+1;
            let mut pos=Vec::new();let mut uv=Vec::new();let mut col=Vec::new();
            for y in 0..n { for x in 0..n {
                let xx=ox+x; let yy=oy+y; let i=yy*SIDE+xx;
                let gx=g.0 as f32*CELL_SIZE+xx as f32*CELL_SIZE/(SIDE-1) as f32;
                let gy=g.1 as f32*CELL_SIZE+yy as f32*CELL_SIZE/(SIDE-1) as f32;
                pos.push((convert(Vec3::new(gx,gy,h[i])-origin)*UNIT).to_array());
                uv.push([gx/256.0,gy/256.0]);
                let c=land.colors.as_ref().and_then(|c|c.get(i)).copied().unwrap_or([255;3]);
                col.push([c[0] as f32/255.0,c[1] as f32/255.0,c[2] as f32/255.0,1.0]);
            }}
            let mut idx=Vec::new();for y in 0..half {for x in 0..half {
                let a=(y*n+x) as u32; let b=a+1;let c=a+n as u32;let d=c+1;
                idx.extend([a,b,d,a,d,c]);
            }}
            let mut mesh=Mesh::new(PrimitiveTopology::TriangleList,RenderAssetUsages::RENDER_WORLD);
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION,pos);mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0,uv);mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR,col);
            scene.triangles+=idx.len()/3;mesh.insert_indices(Indices::U32(idx));mesh.compute_normals();
            let raw=land.layers.iter().find(|l|l.base && l.quadrant==q as u8).and_then(|l|l.texture)
                .and_then(|id|land_texture(&lo,schema,id)).and_then(|t|t.diffuse).unwrap_or_else(||DEFAULT_DIFFUSE.into());
            let mut tex=texture(vfs,&raw,&mut scene.textures).or_else(||texture(vfs,DEFAULT_DIFFUSE,&mut scene.textures));
            if let Some(baked)=super::ios_land::blend(vfs,lo,schema,&land,q as u8,world_id,g,tex.as_deref(),&mut scene.textures){
                let uv:Vec<[f32;2]>=(0..n*n).map(|i|[(i%n) as f32/half as f32,(i/n) as f32/half as f32]).collect();
                mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0,uv);tex=Some(baked);
            }
            if tex.is_some(){scene.textured+=1;}
            scene.draws.push(Draw{stable:Some(format!("land:{}:{}:{q}",g.0,g.1)),dynamic:None,key:Some((format!("land:{}:{}:{q}:{}",g.0,g.1,tex.as_deref().unwrap_or("")),0)),shape:Shape{mesh,texture:tex,alpha:None,look:Default::default(),motion:None},transform:Transform::IDENTITY,terrain:true});
        }
        scene.physics.world.add_terrain(g,h);
        scene.heights.insert(g,h.clone());scene.cells+=1;ids.extend(c.refs.iter().copied());
    }}
    if !scene.heights.contains_key(&grid) {return Err("Center terrain not prepared".into());}
    if let Some(p)=world.persistent_cell.and_then(|id|ix.cells.get(&id)){
        // Persistent children are indexed once by their actual coordinates instead of
        // decoding the entire worldspace persistent group every time a cell changes.
        PERSISTENT.with(|cache|{let mut cache=cache.borrow_mut();let by_grid=cache.entry(world_id).or_insert_with(||{
            let mut out:BTreeMap<(i32,i32),Vec<u32>>=BTreeMap::new();
            for &id in &p.refs{if let Some(p)=placement(lo,schema,id){if p.position.iter().all(|v|v.is_finite()){out.entry(fnv_world::cell_of(p.position[0],p.position[1])).or_default().push(id);}}}out
        });for g in scene.heights.keys(){if let Some(v)=by_grid.get(g){ids.extend(v.iter().copied());}}});
    }
    check_cancel()?;
    scene.environment=super::ios_environment::outdoor(vfs,nif,lo,schema,world.climate,&mut scene.textures);
    populate(vfs,nif,lo,ix,schema,&mut scene,ids,progress)?;
    check_cancel()?;
    super::ios_environment::distant(vfs,lo,ix,schema,world,&mut scene);
    check_cancel()?;
    if let Some(name)=world.edid.as_deref(){super::ios_environment::distant_objects(vfs,nif,&mut scene,&name.to_ascii_lowercase());}
    check_cancel()?;
    scene.detail.push_str(&format!("Environment: {} | distant cells {} | sky parts {} | placed lights {}\n",scene.environment.label,scene.environment.distant_cells,scene.environment.sky.len(),scene.environment.lights.len()));
    Ok(scene)
}

thread_local! {
    static PERSISTENT:std::cell::RefCell<BTreeMap<u32,BTreeMap<(i32,i32),Vec<u32>>>>=Default::default();
    static MODELS:std::cell::RefCell<(usize,BTreeMap<String,ios_assets::Preview>,std::collections::VecDeque<String>)>=Default::default();
}
fn decoded(vfs:&Vfs,nif:&fnv_nif::Schema,path:&str,key:&str,swaps:&[fnv_world::alt_textures::AltTexture],local_door:bool)->Option<ios_assets::Preview>{
    if let Some(m)=MODELS.with(|c|{let mut c=c.borrow_mut();let m=c.1.get(key).cloned()?;c.2.retain(|k|k!=key);c.2.push_back(key.into());Some(m)}){return Some(m);}
    let m=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||ios_assets::variant(vfs,nif,path,swaps,local_door))).ok().flatten()?;
    let bytes=m.triangles.saturating_mul(128)+m.textures.values().map(|im|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>();
    MODELS.with(|c|{
        let mut c=c.borrow_mut();
        if bytes<=12*1024*1024{
            while c.0+bytes>384*1024*1024||c.1.len()>=640{
                let Some(k)=c.2.pop_front()else{break;};
                if let Some(old)=c.1.remove(&k){c.0=c.0.saturating_sub(old.triangles.saturating_mul(128)+old.textures.values().map(|im|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>());}
            }
            c.0+=bytes;c.1.insert(key.to_string(),m.clone());c.2.push_back(key.into());
        }
    });
    Some(m)
}
fn populate(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,scene:&mut Scene,ids:BTreeSet<u32>,progress:&Sender<String>)->Result<(),String>{
    let origin=scene.origin;
    let focus=if scene.interior{origin.truncate()}else{Vec2::new((scene.grid.0 as f32+0.5)*CELL_SIZE,(scene.grid.1 as f32+0.5)*CELL_SIZE)};
    let (max_models,max_draws,max_triangles)=if scene.interior {(384,2100,1_000_000)}else{(512,4200,2_000_000)};
    let mut actor_refs=Vec::new();let mut furniture_refs=Vec::new();
    let mut counts=[0usize;5]; // eligible, decode failures, budget omissions, npc placements, unsupported
    let _=progress.send("Resolving nearby original static placements...".into());
    let mut refs=Vec::new();
    for id in ids {
        check_cancel()?;
        let Some(p)=placement(&lo,schema,id) else {continue};
        if !p.position.iter().chain(p.rotation.iter()).all(|v|v.is_finite()) || !p.scale.is_finite() || !(0.05..=10.0).contains(&p.scale) || !p.draws_base_model() {continue;}
        if (!scene.interior && !scene.heights.contains_key(&fnv_world::cell_of(p.position[0],p.position[1]))) || !enabled(lo,schema,&p,0){continue;}
        let Some(base)=p.base.and_then(|b|base_object(&lo,schema,b)) else {continue};
        if &base.sig==b"FURN"{furniture_refs.push(p.form_id);}
        if &base.sig==b"DOOR"&&p.teleport{if let Some(door)=door_link(lo,ix,schema,&p,origin){scene.doors.push(door);}}
        if &base.sig==b"LIGH" {super::ios_environment::placed_light(lo,schema,&p,origin,&mut scene.environment);}

        if matches!(&base.sig,b"NPC_"|b"CREA"|b"LVLN"|b"LVLC"){counts[3]+=1;actor_refs.push((p,matches!(&base.sig,b"CREA"|b"LVLC")));continue;}
        if !matches!(&base.sig,b"STAT"|b"SCOL"|b"MSTT"|b"FURN"|b"DOOR"|b"CONT"|b"ACTI"|b"WEAP"|b"ARMO"|b"MISC"|b"ALCH"|b"AMMO"|b"BOOK"|b"KEYM"|b"INGR"|b"TERM"|b"NOTE"|b"FLOR"){counts[4]+=1;continue;}
        let Some(path)=base.world_model_path().filter(|p|p.ends_with(".nif") && !p.contains("marker") && !p.contains("collision") && !p.contains("lod") && !p.contains("\\effects\\") && !p.contains("\\fx\\") && !p.contains("fxdust") && !p.contains("fxvulture")) else {continue};
        let size=base.bounds.map(|(a,b)|(Vec3::from_array(b)-Vec3::from_array(a)).abs().max_element()*p.scale).unwrap_or(0.0);
        let dist=(Vec2::new(p.position[0],p.position[1])-focus).length();
        let cell=fnv_world::cell_of(p.position[0],p.position[1]);
        let ring=(cell.0-scene.grid.0).abs().max((cell.1-scene.grid.1).abs());
        // Prefer larger architecture, then nearer objects; bounded to this scene.
        let architecture=path.contains("\\architecture\\") || path.contains("scolgs") || path.contains("goodsprings") || path.contains("house");
        let roads=path.contains("\\roads\\") || path.contains("scolroad");
        let structural=matches!(&base.sig,b"STAT"|b"SCOL"|b"DOOR");
        let close_item=matches!(&base.sig,b"MISC"|b"ALCH"|b"WEAP"|b"AMMO"|b"ARMO"|b"BOOK") && dist<1600.0;
        let score=if scene.interior {
            // Load structural pieces throughout the cell before clutter.
            dist * if p.teleport{0.02}else if structural{0.10}else{1.0}
        }else{
            (if ring>1{100_000.0}else{0.0})+dist/(size.clamp(80.0,1200.0).sqrt()) * if p.teleport {0.05} else if architecture {0.5} else if roads {0.7} else if close_item {0.45} else {1.0}
        };
        counts[0]+=1;
        let variant=if base.world_alt_textures.is_empty(){path.clone()}else{format!("{path}|base:{:08X}",base.form_id)};
        let local_door=&base.sig==b"DOOR"&&!p.teleport;
        let variant=if local_door{format!("{variant}|door")}else{variant};
        let item=if matches!(&base.sig,b"WEAP"|b"ARMO"|b"MISC"|b"ALCH"|b"AMMO"|b"BOOK"|b"KEYM"|b"INGR"|b"NOTE"){
            let name=fnv_world::fields::winner(lo,base.form_id).and_then(|(pi,r)|fnv_world::fields::Fields::new(r,pi,schema).ok()).and_then(|f|f.string(b"FULL")).filter(|s|!s.is_empty());
            name.map(|name|super::ios_gameplay::Pickup{id,base:base.form_id,name,weapon:&base.sig==b"WEAP",pos:convert(Vec3::from_array(p.position)-origin)*UNIT})
        }else{None};
        refs.push((score,id,p,path,size,variant,base.world_alt_textures,local_door,item));
    }
    refs.sort_by(|a,b|a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let max_refs=refs.len().min(if scene.interior{1000}else{2300});
    let population_started=std::time::Instant::now();
    let mut models=BTreeSet::new();let mut attempts=0;let mut target=None;
    let mut model_cache:BTreeMap<String,Option<ios_assets::Preview>>=BTreeMap::new();
    let mut cache_bytes=0usize;let mut cache_hits=0usize;
    let mut texture_bytes=scene.textures.values().map(|im|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>();
    let mut texture_count=scene.textures.len();
    let mut diffuse_omissions=BTreeSet::new();
    let mut missing_materials=BTreeSet::new();
    let mut morph_draws=0usize;
    let mut swap_refs=0usize;
    for (_,id,p,path,size,variant,swaps,local_door,item) in refs {
        check_cancel()?;
        if scene.placed>=max_refs || attempts>=max_refs*3 || scene.draws.len()>=max_draws {counts[2]+=1;continue;}
        if models.len()>=max_models && !models.contains(&variant) {counts[2]+=1;continue;}
        attempts+=1;
        let _=progress.send(format!("Preparing Goodsprings objects: {} placed",scene.placed));
        if model_cache.contains_key(&variant){cache_hits+=1;}
        // Cache repeated decoded geometry; textures are moved to the scene once.
        let mut model=if let Some(cached)=model_cache.get(&variant){
            let Some(cached)=cached else{continue};
            cached.clone()
        }else{
            let prepared=decoded(vfs,nif,&path,&variant,&swaps,local_door);
            let Some(model)=prepared else{counts[1]+=1;if model_cache.len()<384{model_cache.insert(variant.clone(),None);}if counts[1]<=30{scene.detail.push_str(&format!("Model skipped {id:08X}: {path}\n"));}continue;};
            model
        };
                if scene.triangles+model.triangles>max_triangles || scene.draws.len()+model.shapes.len()>max_draws {counts[2]+=1;continue;}
        // Do not discard an entire wall or door merely because its texture exceeds
        // the scene budget. Keep its geometry, report material fallback.
         // Diffuse images take precedence over optional normal maps, and
        // reserve half the maximum texture slots for subsequent diffuse maps.
        let mut all:Vec<_>=std::mem::take(&mut model.textures).into_iter().collect();
        // Share decoded geometry and original material names, not image copies.
        // The first accepted instance admits textures once for the entire scene.
        let bytes=model.triangles.saturating_mul(96);
        if !model_cache.contains_key(&variant)&&cache_bytes+bytes<96*1024*1024&&model_cache.len()<max_models{model_cache.insert(variant.clone(),Some(model.clone()));cache_bytes+=bytes;}
        all.sort_by_key(|(key,_)|key.starts_with("normal:"));
        for (key,im) in all{
            if scene.textures.contains_key(&key){continue;}
            let n=im.data.as_ref().map_or(0,|d|d.len());
            if texture_count>=MAX_TEXTURES||texture_bytes+n>TEXTURE_BYTES{if !key.starts_with("normal:"){diffuse_omissions.insert(key);}continue;}
            if key.starts_with("normal:")&&(texture_count>=MAX_TEXTURES-100||texture_bytes+n>TEXTURE_BYTES-160*1024*1024){continue;}
            texture_count+=1;texture_bytes+=n;model.textures.insert(key,im);
        }

        for shape in &mut model.shapes{
            if shape.texture.as_ref().is_some_and(|k|!scene.textures.contains_key(k)&&!model.textures.contains_key(k)){shape.texture=None;}
            if shape.texture.is_none()||shape.look.normal.as_ref().is_some_and(|k|!scene.textures.contains_key(k)&&!model.textures.contains_key(k)){shape.look.normal=None;}
        }
        for shape in &model.shapes{
            if let Some(raw)=shape.look.missing_diffuse.as_ref(){missing_materials.insert(format!("{path} -> {raw}"));}
            if shape.look.morph.is_some(){morph_draws+=1;}
        }
        model.textured=model.shapes.iter().filter(|s|s.texture.is_some()).count();
        let m=Mat3::from_cols_array(&fnv_world::transform::ref_rotation(p.rotation)).transpose();
        let basis=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let rotation=basis*Quat::from_mat3(&m).normalize()*basis.inverse();
        if !rotation.is_finite(){continue;}
        let translation=convert(Vec3::from_array(p.position)-origin)*UNIT;
        let transform=Transform{translation,rotation,scale:Vec3::splat(p.scale*UNIT)};
        if target.is_none() && size>300.0 && translation.xz().length()>3.0 && translation.xz().length()<40.0 {target=Some(translation);}
        // Use original NIF collision in game coordinates, not entire-building AABBs.
        // Dynamic objects are held fixed for this exploration-only stage.
        let cell=fnv_world::cell_of(p.position[0],p.position[1]);
        let close=scene.interior||(cell.0-scene.grid.0).abs().max((cell.1-scene.grid.1).abs())<=1;
        let movable=close&&(path.contains("tumbleweed")||p.sig==*b"REFR");
        if path.contains("signgoodsprings")||path.contains("gs-saloon-sign"){
            scene.detail.push_str(&format!("Sign collision {id:08X} {path}: {:?} | {} authored animated shapes\n",model.collision.iter().map(|c|(&c.node,c.motion)).collect::<Vec<_>>(),model.shapes.iter().filter(|s|s.motion.is_some()).count()));
        }
        let animated_door=local_door&&model.shapes.iter().any(|s|s.motion.is_some());
        let dynamic=scene.physics.add(&p,&model.collision,movable&&!local_door,path.contains("tumbleweed"));
        if animated_door{
            scene.physics.register_door(&p,&model.collision);
            scene.doors.push(Door{pos:translation,source:id,destination_ref:0,destination:scene.cell_id,world:scene.world,entry:Vec3::ZERO,heading:0.0,label:"Door".into(),default_open:p.open_by_default});
        }
        if let Some(item)=item{scene.items.push(item);}

        for (key,image) in model.textures {scene.textures.entry(key).or_insert(image);}
        scene.triangles+=model.triangles;scene.textured+=model.textured;
        for (index,mut shape) in model.shapes.into_iter().enumerate() {
            if !scene.interior&&!close{shape.look.normal=None;shape.look.flags&=!4;}
            if animated_door{shape.look.local_door=true;}
            if scene.interior&&(path.contains("\\dungeons\\")||path.contains("\\architecture\\")||path.contains("\\scol\\")){
                shape.look.flags&=!4;shape.look.normal=None;
            }
            scene.draws.push(Draw{stable:Some(format!("ref:{id:08X}:{path}:{index}")),dynamic:dynamic.then_some(id),key:Some((variant.clone(),index)),shape,transform,terrain:false});}
        scene.placed+=1;models.insert(variant);if !swaps.is_empty(){swap_refs+=1;}
        if scene.placed<=24{scene.detail.push_str(&format!("Placed {id:08X}: {path} at {:?}\n",p.position));}
    }
    scene.detail.push_str(&format!("Original alternate-texture references: {swap_refs}\n"));
    scene.detail.push_str(&format!("Authored vertex morph draws: {morph_draws} | unresolved material paths: {}\n",missing_materials.len()));
    for path in missing_materials.iter().take(32){scene.detail.push_str(&format!("Unresolved material: {path}\n"));}
    scene.detail.push_str(&format!("Diffuse budget omissions: {} unique paths\n",diffuse_omissions.len()));
    for path in diffuse_omissions.iter().take(24){scene.detail.push_str(&format!("Diffuse omitted: {path}\n"));}
    if !scene.interior {
        let gx=(scene.grid.0 as f32+0.5)*CELL_SIZE;let gy=(scene.grid.1 as f32+0.5)*CELL_SIZE;
        let x=(gx-origin.x)*UNIT;let z=-(gy-origin.y)*UNIT;
        scene.start=Vec3::new(x,scene.ground(x,z).unwrap_or(0.0)+1.8,z);
        if let Some(t)=target {scene.heading=(-t.x).atan2(-t.z);}
    }
    scene.detail.push_str(&format!("Terrain cells {} | static refs {} | unique models {} | draw meshes {} | triangles {} | textured draws {} | textures {}\n",scene.cells,scene.placed,models.len(),scene.draws.len(),scene.triangles,scene.textured,scene.textures.len()));
    scene.detail.push_str(&format!("Original collision: {} references | {} colliders | {} conversion errors | {} budget skips\n",scene.physics.refs,scene.physics.colliders,scene.physics.errors,scene.physics.skipped));
    scene.detail.push_str(&format!("Dynamic bodies: {} | authored lights {}\n",scene.physics.dynamic_count(),scene.environment.lights.len()));
    scene.detail.push_str(&format!("Selection: eligible {} | decode failures {} | budget omissions {} | NPC/creature placements {} | unsupported types {}\n",counts[0],counts[1],counts[2],counts[3],counts[4]));
    scene.detail.push_str(&format!("Material detail: {} normal-mapped draws | {} animated draws | {} MiB decoded texture data\n",scene.draws.iter().filter(|d|d.shape.look.normal.is_some()).count(),scene.draws.iter().filter(|d|d.shape.motion.is_some()).count(),scene.textures.values().map(|im|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>()/(1024*1024)));
    scene.detail.push_str(&format!("Placement preparation: {:.1} ms\n",population_started.elapsed().as_secs_f32()*1000.0));
    scene.actors=super::ios_actors::plans(lo,schema,actor_refs,origin,focus,scene.interior,&mut scene.detail);
    super::ios_actors::ground_plans(&mut scene.actors,&mut scene.physics,origin,&mut scene.detail);
    check_cancel()?;
    super::ios_actors::behavior_plans(vfs,nif,lo,ix,schema,&mut scene.actors,origin,scene.world,scene.cell_id,&furniture_refs,&mut scene.detail);
    for door in &scene.doors{scene.detail.push_str(&format!("Door link {:08X} -> {:08X} | cell {:08X} | {:?} | {}\n",door.source,door.destination_ref,door.destination,door.world,door.label));}
    scene.detail.push_str(&format!("Model cache hits: {cache_hits} | linked doors: {}\n",scene.doors.len()));
    Ok(())
}


#[derive(Clone)]
pub(super) struct Door {
    pub pos:Vec3,
    pub source:u32,
    pub destination_ref:u32,
    pub destination:u32,
    pub world:Option<u32>,
    pub entry:Vec3,
    pub heading:f32,
    pub label:String,
    pub default_open:bool,
}
fn door_link(lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,p:&Placement,origin:Vec3)->Option<Door>{
    use fnv_world::fields::{winner,Fields,global,formid_of,vec3};
    let (pi,r)=winner(lo,p.form_id)?;
    let fields=Fields::new(r,pi,schema).ok()?;
    let x=fields.get(b"XTEL")?;
    let dest=global(lo,pi,formid_of(x.get("door")?)?)?;
    let cell=ix.cells.get(&ix.refs.get(&dest)?.cell)?;
    let pr=x.get("pos_rot")?;
    let entry=Vec3::from_array(vec3(pr.get("position")?)?);
    let rot=vec3(pr.get("rotation_radians")?)?;
    if !entry.is_finite() || !rot[2].is_finite(){return None;}
    Some(Door{pos:convert(Vec3::from_array(p.position)-origin)*UNIT,source:p.form_id,destination_ref:dest,destination:cell.form_id,world:cell.world,entry,heading:-rot[2],
        label:if cell.world.is_some(){ix.worldspaces.get(&cell.world.unwrap()).and_then(|w|w.edid.clone()).filter(|n|!n.eq_ignore_ascii_case("WastelandNV")).unwrap_or_else(||"Mojave Wasteland".into())}else{cell.name.clone().or_else(||cell.edid.clone()).unwrap_or_else(||format!("Destination {:08X}",cell.form_id))},default_open:false})
}
pub(super) fn destination(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,door:&Door,known_origin:Option<Vec3>,progress:&Sender<String>)->Result<Scene,String>{
    if let Some(world)=door.world{
        let grid=fnv_world::cell_of(door.entry.x,door.entry.y);
        let origin=known_origin.unwrap_or(door.entry);
        let mut scene=region(vfs,nif,lo,ix,schema,world,grid,origin,progress)?;
        scene.start=convert(door.entry-origin)*UNIT+Vec3::Y*1.8;scene.heading=door.heading;
        scene.detail.push_str(&format!("XTEL {:08X} -> {:08X} | exterior arrival {:?}\n",door.source,door.destination_ref,door.entry));
        Ok(scene)
    }else{interior(vfs,nif,lo,ix,schema,door,progress)}
}
fn interior(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,door:&Door,progress:&Sender<String>)->Result<Scene,String>{
    let cell=ix.cells.get(&door.destination).filter(|c|c.world.is_none() && c.grid.is_none()).ok_or("Interior CELL unavailable")?;
    let mut scene=Scene{environment:super::ios_environment::Environment::default(),actors:Vec::new(),items:Vec::new(),bootstrap:None,doors:Vec::new(),interior:true,world:None,cell_id:cell.form_id,name:door.label.clone(),physics:super::ios_physics::ScenePhysics::new(),draws:Vec::new(),textures:BTreeMap::new(),heights:BTreeMap::new(),grid:(0,0),origin:door.entry,cells:1,placed:0,textured:0,triangles:0,start:Vec3::new(0.0,1.8,0.0),heading:door.heading,detail:format!("Interior CELL {:08X}: {} | XTEL entry {:?}\n",door.destination,door.label,door.entry)};
    scene.environment=super::ios_environment::indoor(lo,schema,cell.form_id);
    populate(vfs,nif,lo,ix,schema,&mut scene,cell.refs.iter().copied().filter(|id|ix.refs.get(id).is_some_and(|r|r.cell==cell.form_id)).collect(),progress)?;
    if scene.draws.is_empty(){return Err("No interior static geometry passed preparation".into());}
    Ok(scene)
}
