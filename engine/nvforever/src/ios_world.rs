//! Bounded, read-only Goodsprings exterior preview, not the gameplay simulation.
use bevy::{asset::RenderAssetUsages, mesh::{Indices, PrimitiveTopology}, prelude::*};
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_world::{WorldIndex, CELL_SIZE, land::{load_land, land_texture, LandParts, SIDE, DEFAULT_DIFFUSE}, placed::{placement, base_object, Placement}};
use fnv_vfs::Vfs;
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, sync::mpsc::Sender};
use super::ios_assets::{self, Shape};

pub(super) const UNIT: f32 = 0.014;
const MAX_REFS: usize = 84;
const MAX_MODELS: usize = 48;
const MAX_TEXTURES: usize = 64;

pub(super) struct Draw {
    pub key: Option<(String,usize)>,
    pub shape: Shape,
    pub transform: Transform,
    pub terrain: bool,
}
pub(super) struct Scene {
    pub doors: Vec<Door>,
    pub interior: bool,
    pub name: String,
    pub solids: Vec<Solid>,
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
fn texture(vfs: &Vfs, path: &str, textures: &mut BTreeMap<String,Image>) -> Option<String> {
    let key = fnv_vfs::texture_path(path);
    let key = if key.starts_with("textures\\") { key } else { format!("textures\\{key}") };
    if textures.contains_key(&key) { return Some(key); }
    if textures.len() >= MAX_TEXTURES { return None; }
    let bytes = vfs.read_at_most(&key,16*1024*1024,16*1024*1024)?.ok()?;
    let dds = fnv_dds::Dds::parse(&bytes).ok()?;
    if dds.header.width > 1024 || dds.header.height > 1024 { return None; }
    let mut image = nvf_assets::texture::dds_image_top(&bytes,true,false).ok()?;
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
    region(vfs,nif,&lo,&ix,schema,grid,origin,progress)
}

pub(super) fn grid_at(origin:Vec3, eye:Vec3)->(i32,i32) {
    fnv_world::cell_of(eye.x/UNIT+origin.x,-eye.z/UNIT+origin.y)
}

pub(super) fn region(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,grid:(i32,i32),origin:Vec3,progress:&Sender<String>)->Result<Scene,String>{
    let world=ix.world_by_name("WastelandNV").ok_or("WastelandNV not found")?;
    let cell=world.grid.get(&grid).and_then(|id|ix.cells.get(id)).ok_or("Exterior cell unavailable")?;
    let mut scene=Scene { doors:Vec::new(), interior:false, name:cell.name.clone().or_else(||cell.edid.clone()).unwrap_or_else(||"Mojave Wasteland".into()), solids:Vec::new(), draws:Vec::new(), textures:BTreeMap::new(), heights:BTreeMap::new(), grid,origin,cells:0,placed:0,textured:0,triangles:0,start:Vec3::ZERO,heading:0.0,detail:format!("World {:08X} | cell {:08X} {:?} | grid {:?} | index errors {}\n",world.form_id,cell.form_id,cell.edid,grid,ix.errors.len()) };
    let mut ids=BTreeSet::new();
    let _=progress.send("Preparing original Goodsprings terrain...".into());
    let half=(SIDE-1)/2;
    for dy in -1..=1 { for dx in -1..=1 {
        let g=(grid.0+dx,grid.1+dy);
        let Some(c)=world.grid.get(&g).and_then(|id| ix.cells.get(id)) else {continue};
        let Some(land)=c.land.and_then(|id| load_land(&lo,schema,id,LandParts::ALL)) else {continue};
        let Some(h)=land.heights.as_ref().filter(|h|h.len()==SIDE*SIDE && h.iter().all(|x|x.is_finite())) else {continue};
        for q in 0..4 {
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
            let tex=texture(vfs,&raw,&mut scene.textures).or_else(||texture(vfs,DEFAULT_DIFFUSE,&mut scene.textures));
            if tex.is_some(){scene.textured+=1;}
            scene.draws.push(Draw{key:None,shape:Shape{mesh,texture:tex,alpha:None},transform:Transform::IDENTITY,terrain:true});
        }
        scene.heights.insert(g,h.clone());scene.cells+=1;ids.extend(c.refs.iter().copied());
    }}
    if !scene.heights.contains_key(&grid) {return Err("Center terrain not prepared".into());}
    if let Some(p)=world.persistent_cell.and_then(|id|ix.cells.get(&id)) {ids.extend(p.refs.iter().copied());}
    populate(vfs,nif,lo,ix,schema,&mut scene,ids,progress)?;
    Ok(scene)
}

fn populate(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,scene:&mut Scene,ids:BTreeSet<u32>,progress:&Sender<String>)->Result<(),String>{
    let origin=scene.origin;
    let _=progress.send("Resolving nearby original static placements...".into());
    let mut refs=Vec::new();
    for id in ids {
        let Some(p)=placement(&lo,schema,id) else {continue};
        if !p.position.iter().chain(p.rotation.iter()).all(|v|v.is_finite()) || !p.scale.is_finite() || !(0.05..=10.0).contains(&p.scale) || !p.draws_base_model() {continue;}
        if (!scene.interior && !scene.heights.contains_key(&fnv_world::cell_of(p.position[0],p.position[1]))) || !enabled(lo,schema,&p,0){continue;}
        let Some(base)=p.base.and_then(|b|base_object(&lo,schema,b)) else {continue};
        if p.teleport && &base.sig==b"DOOR" {
            if let Some(door)=door_link(lo,ix,schema,&p,origin) {scene.doors.push(door);}
        }
        if !matches!(&base.sig,b"STAT"|b"SCOL"|b"MSTT"|b"FURN"|b"DOOR"|b"CONT"|b"ACTI"){continue;}
        let Some(path)=base.world_model_path().filter(|p|p.ends_with(".nif") && !p.contains("marker") && !p.contains("collision") && !p.contains("lod") && !p.contains("\\effects\\") && !p.contains("\\fx\\") && !p.contains("fxdust") && !p.contains("fxvulture")) else {continue};
        let size=base.bounds.map(|(a,b)|(Vec3::from_array(b)-Vec3::from_array(a)).abs().max_element()*p.scale).unwrap_or(0.0);
        let dist=(Vec2::new(p.position[0],p.position[1])-origin.truncate()).length();
        // Prefer larger architecture, then nearer objects; bounded to this scene.
        let architecture=path.contains("\\architecture\\") || path.contains("scolgs") || path.contains("goodsprings") || path.contains("house");
        let roads=path.contains("\\roads\\") || path.contains("scolroad");
        let score=dist/(size.clamp(80.0,1200.0).sqrt()) * if architecture {0.40} else if roads {1.7} else {1.0};
        refs.push((score,id,p,path,size,base.bounds));
    }
    refs.sort_by(|a,b|a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut models=BTreeSet::new();let mut attempts=0;let mut target=None;
    let mut model_cache:BTreeMap<String,Option<ios_assets::Preview>>=BTreeMap::new();
    let mut cache_bytes=0usize;let mut cache_hits=0usize;
    for (_,id,p,path,size,bounds) in refs {
        if scene.placed>=MAX_REFS || attempts>=180 || scene.draws.len()>=540 {break;}
        if models.len()>=MAX_MODELS && !models.contains(&path) {continue;}
        attempts+=1;
        let _=progress.send(format!("Preparing Goodsprings objects: {} placed",scene.placed));
        if model_cache.contains_key(&path){cache_hits+=1;}
        // Cache repeated decoded geometry; textures are moved to the scene once.
        let mut model=if let Some(cached)=model_cache.get(&path){
            let Some(cached)=cached else{continue};
            cached.clone()
        }else{
            let prepared=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||ios_assets::candidate(vfs,nif,&path,false))).ok().flatten();
            let Some(model)=prepared else{if model_cache.len()<128{model_cache.insert(path.clone(),None);}continue;};
            model
        };
        if scene.triangles+model.triangles>450_000 || scene.draws.len()+model.shapes.len()>540 {continue;}
        if scene.textures.len()+model.textures.keys().filter(|k|!scene.textures.contains_key(*k)).count()>MAX_TEXTURES {continue;}
        let texture_bytes=scene.textures.values().map(|im| im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>()
            +model.textures.iter().filter(|(k,_)|!scene.textures.contains_key(*k)).map(|(_,im)|im.data.as_ref().map_or(0,|d|d.len())).sum::<usize>();
        if texture_bytes>192*1024*1024 {continue;}
        let m=Mat3::from_cols_array(&fnv_world::transform::ref_rotation(p.rotation)).transpose();
        let basis=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let rotation=basis*Quat::from_mat3(&m).normalize()*basis.inverse();
        if !rotation.is_finite(){continue;}
        let translation=convert(Vec3::from_array(p.position)-origin)*UNIT;
        let transform=Transform{translation,rotation,scale:Vec3::splat(p.scale*UNIT)};
        if target.is_none() && size>300.0 && translation.xz().length()>3.0 && translation.xz().length()<40.0 {target=Some(translation);}
        // Coarse collision only for clearly solid static objects. Original base bounds
        // are local game coordinates; use the same placement transform as the mesh.
        let solid=path.contains("house") || path.contains("scolgs") || path.contains("\\vehicles\\") || path.contains("\\nv_rocks\\");
        if solid && !scene.interior {
            if let Some((a,b))=bounds {
                let a=convert(Vec3::from_array(a)); let b=convert(Vec3::from_array(b));
                let lo=a.min(b); let hi=a.max(b);
                if lo.is_finite() && hi.is_finite() && (hi-lo).min_element()>1.0 && (hi-lo).max_element()<12000.0 {
                    scene.solids.push(Solid { translation, rotation, scale:p.scale*UNIT, lo, hi });
                }
            }
        }
        let bytes=model.triangles.saturating_mul(96);
        if !model_cache.contains_key(&path) && cache_bytes+bytes<32*1024*1024 && model_cache.len()<MAX_MODELS {
            let textures=std::mem::take(&mut model.textures);
            model_cache.insert(path.clone(),Some(model.clone()));model.textures=textures;cache_bytes+=bytes;
        }
        for (key,image) in model.textures {scene.textures.entry(key).or_insert(image);}
        scene.triangles+=model.triangles;scene.textured+=model.textured;
        for (index,shape) in model.shapes.into_iter().enumerate() {scene.draws.push(Draw{key:Some((path.clone(),index)),shape,transform,terrain:false});}
        scene.placed+=1;models.insert(path.clone());
        scene.detail.push_str(&format!("Placed {id:08X}: {path} at {:?}\n",p.position));
    }
    if !scene.interior {
        let gx=(scene.grid.0 as f32+0.5)*CELL_SIZE;let gy=(scene.grid.1 as f32+0.5)*CELL_SIZE;
        let x=(gx-origin.x)*UNIT;let z=-(gy-origin.y)*UNIT;
        scene.start=Vec3::new(x,scene.ground(x,z).unwrap_or(0.0)+1.8,z);
        if let Some(t)=target {scene.heading=(-t.x).atan2(-t.z);}
    }
    scene.detail.push_str(&format!("Terrain cells {} | static refs {} | unique models {} | draw meshes {} | triangles {} | textured draws {} | textures {}\n",scene.cells,scene.placed,models.len(),scene.draws.len(),scene.triangles,scene.textured,scene.textures.len()));
    scene.detail.push_str(&format!("Coarse solid bounds: {}\n",scene.solids.len()));
    scene.detail.push_str(&format!("Model cache hits: {cache_hits} | linked doors: {}\n",scene.doors.len()));
    Ok(())
}


/// Conservative oriented bounding volume; not the source Havok collision mesh.
pub(super) struct Solid {
    translation:Vec3, rotation:Quat, scale:f32, lo:Vec3, hi:Vec3,
}
impl Solid {
    pub(super) fn contains(&self, eye:Vec3)->bool {
        // Sample feet, torso and head; expand the bounds by player radius.
        let pad=0.28/self.scale;
        [0.2f32,0.9,1.6].iter().any(|height| {
            let p=self.rotation.inverse()*(eye-Vec3::Y*(1.8-*height)-self.translation)/self.scale;
            p.cmpge(self.lo-Vec3::splat(pad)).all() && p.cmple(self.hi+Vec3::splat(pad)).all()
        })
    }
}


#[derive(Clone)]
pub(super) struct Door {
    pub pos:Vec3,
    pub destination:u32,
    pub entry:Vec3,
    pub heading:f32,
    pub label:String,
}
fn door_link(lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,p:&Placement,origin:Vec3)->Option<Door>{
    use fnv_world::fields::{winner,Fields,global,formid_of,vec3};
    let (pi,r)=winner(lo,p.form_id)?;
    let fields=Fields::new(r,pi,schema).ok()?;
    let x=fields.get(b"XTEL")?;
    let dest=global(lo,pi,formid_of(x.get("door")?)?)?;
    let cell=ix.cells.get(&ix.refs.get(&dest)?.cell)?;
    if cell.world.is_some() || cell.grid.is_some(){return None;}
    let pr=x.get("pos_rot")?;
    let entry=Vec3::from_array(vec3(pr.get("position")?)?);
    let rot=vec3(pr.get("rotation_radians")?)?;
    if !entry.is_finite() || !rot[2].is_finite(){return None;}
    Some(Door{pos:convert(Vec3::from_array(p.position)-origin)*UNIT,destination:cell.form_id,entry,heading:-rot[2],
        label:cell.name.clone().or_else(||cell.edid.clone()).unwrap_or_else(||format!("Interior {:08X}",cell.form_id))})
}
pub(super) fn interior(vfs:&Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&WorldIndex,schema:&Schema,door:&Door,progress:&Sender<String>)->Result<Scene,String>{
    let cell=ix.cells.get(&door.destination).filter(|c|c.world.is_none() && c.grid.is_none()).ok_or("Interior CELL unavailable")?;
    let mut scene=Scene{doors:Vec::new(),interior:true,name:door.label.clone(),solids:Vec::new(),draws:Vec::new(),textures:BTreeMap::new(),heights:BTreeMap::new(),grid:(0,0),origin:door.entry,cells:1,placed:0,textured:0,triangles:0,start:Vec3::new(0.0,1.8,0.0),heading:door.heading,detail:format!("Interior CELL {:08X}: {} | XTEL entry {:?}\n",door.destination,door.label,door.entry)};
    populate(vfs,nif,lo,ix,schema,&mut scene,cell.refs.iter().copied().collect(),progress)?;
    if scene.draws.is_empty(){return Err("No interior static geometry passed preparation".into());}
    Ok(scene)
}
