//! Separate opt-in draw-only terrain/LOD sidecar. Does not enter the validated
//! gameplay reference registry or control source LOD selection / readiness.
use bevy::{prelude::*,asset::{AssetId,AssetEvent},ecs::message::{MessageCursor,Messages},mesh::{Indices,PrimitiveTopology,VertexAttributeValues}};
use platinum_runtime::{Runtime,memory::{Budget,Limits,CLASS_COUNT,Class,typed::Scratch},scene::{AssetKey,legacy,spatial},world_asset::{self,GeometryOnly},world_draw::FrameView};
use crate::platinum_game_metal::{Uploads,DrawGroup,TEXTURE_DOMAIN};
use crate::terrain::TerrainMaterial;
use platinum_runtime::world_texture::PreparedTexture;
use nvf_assets::{model::ModelCache,texture::TextureUsage};
use std::cell::RefCell;
const SLOTS:usize=6;
const PER_SOURCE:usize=2;
use platinum_runtime::streaming::{Credits,RetryWindow,PublicationBatch};
use std::sync::{Mutex,atomic::{AtomicBool,AtomicU64,Ordering}};
type LandBatch=PublicationBatch<AssetId<Mesh>,Source,64>;
type FoldedBatch=PublicationBatch<AssetId<Mesh>,AssetId<TerrainMaterial>,32>;
static LAND_HANDOFF:Mutex<LandBatch>=Mutex::new(LandBatch::new());
static FOLDED_HANDOFF:Mutex<FoldedBatch>=Mutex::new(FoldedBatch::new());
static HANDOFF_ENABLED:AtomicBool=AtomicBool::new(false);
static HANDOFF_DROPS:AtomicU64=AtomicU64::new(0);

const INITIAL_CREDITS:u8=12;
const SOURCE_CREDITS:u8=2;
const RETRY_SAMPLES:u64=8;
const PAYLOAD:usize=1024*1024;
const BUDGET:usize=8*1024*1024;
const VISITS:usize=32768;
#[derive(Component,Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) enum Source{Near,DistantTerrain,DistantObject}
impl Source{fn index(self)->usize{match self{Self::Near=>0,Self::DistantTerrain=>1,Self::DistantObject=>2}}}
pub(crate) type LandQuery<'w,'s>=Query<'w,'s,(&'static Source,&'static Mesh3d,&'static GlobalTransform,&'static InheritedVisibility,Option<&'static MeshMaterial3d<TerrainMaterial>>)>;
struct Entry{id:AssetId<Mesh>,source:Source,key:AssetKey,payload:GeometryOnly,added:bool,selected:bool,replaceable:bool}
struct Store{
    draw_scratch:Vec<DrawGroup>,entries:Vec<Entry>,budget:Budget,uploads:Uploads,cursor:MessageCursor<AssetEvent<Mesh>>,
    credits:[Credits;3],sample:u64,publication_evictions:u64,retry:RetryWindow<(AssetId<Mesh>,Source),32>,
    attempts:[usize;3],packed:[usize;3],excluded:[usize;3],serial:u64,gaps:u64,stopped:bool,paint_attempts:u64,paint_valid:u64,paint_vertices:u64,cpu_unavailable:[usize;3],source_copy_attempts:u64,source_copy_packed:u64,handoff_packed:u64,folded_handoff_packed:u64,folded:Option<FoldedStore>,
}
thread_local!{static LAND:RefCell<Option<Store>>=const{RefCell::new(None)};}
pub(crate) fn install(){
    let Ok(budget)=Budget::new(Limits{total:BUDGET,classes:[BUDGET;CLASS_COUNT]})else{return;};
    let Some(uploads)=Uploads::new("terrain_lod")else{return;};let mut entries=Vec::new();if entries.try_reserve_exact(SLOTS).is_err(){return;}
    let mut draw_scratch=Vec::new();if draw_scratch.try_reserve_exact(SLOTS).is_err(){return;}
    LAND.with(|s|*s.borrow_mut()=Some(Store{draw_scratch,entries,budget,uploads,cursor:MessageCursor::default(),credits:[Credits::new(INITIAL_CREDITS);3],sample:0,publication_evictions:0,retry:RetryWindow::new(),attempts:[0;3],packed:[0;3],excluded:[0;3],serial:0,gaps:0,stopped:false,paint_attempts:0,paint_valid:0,paint_vertices:0,cpu_unavailable:[0;3],source_copy_attempts:0,source_copy_packed:0,handoff_packed:0,folded_handoff_packed:0,folded:FoldedStore::new()}));
    HANDOFF_ENABLED.store(true,Ordering::Release);
    crate::ios_platform::append_diagnostics("Platinum land geometry-only diagnostic enabled near+distant, CPU=8MiB GPU ledger=13MiB legacy_renderer=true\n".to_string());
}
pub(crate) fn folded_paint(mesh:&Mesh,mat:&crate::terrain::TerrainMaterial){
    LAND.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{return;};
        if s.stopped||s.paint_attempts>=12||mat.extension.count==0{return;}
        s.paint_attempts+=1;
        let (Some(VertexAttributeValues::Float32x3(pos)),Some(VertexAttributeValues::Float32x4(color)),
             Some(VertexAttributeValues::Float32x2(uv)),Some(VertexAttributeValues::Float32x2(uv1)),
             Some(VertexAttributeValues::Float32x4(tan)))=(mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR).ok().flatten(),
             mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_1).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_TANGENT).ok().flatten())else{return;};
        let n=pos.len();if n==0||n>32768||[color.len(),uv.len(),uv1.len(),tan.len()].iter().any(|&v|v!=n){return;}
        for i in 0..n{
            let Some(p)=platinum_runtime::terrain_paint::decode(mat.extension.count,mat.extension.tile,pos[i],color[i],uv[i],uv1[i],tan[i][3])else{return;};
            let Some(shares)=platinum_runtime::terrain_paint::ordered_shares(p.opacity)else{return;};
            if (shares.iter().sum::<f32>()-1.).abs()>1e-5{return;}
        }
        s.paint_valid+=1;s.paint_vertices+=n as u64;
    });
}
pub(crate) fn mark(commands:&mut Commands,e:Entity,source:Source){
    // Source publication can run on another ECS worker. Tagging must not
    // depend on that thread having an installed owner-local capture store.
    if crate::ios_platform::platinum_shadow_enabled()&&crate::ios_platform::platinum_asset_capture_enabled(){commands.entity(e).insert(source);}
}
pub(crate) fn published(meshes:&Assets<Mesh>,id:AssetId<Mesh>,source:Source){observe(meshes,id,source,false)}
// Owner-local bounded capture before legacy GPU extraction. Never extend
// the legacy CPU asset lifetime or capture on an unregistered worker.
pub(crate) fn published_folded(meshes:&Assets<Mesh>,id:AssetId<Mesh>,mid:AssetId<TerrainMaterial>,materials:&Assets<TerrainMaterial>,images:&Assets<Image>){
    LAND.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};
        let Some(s)=state.as_mut()else{
            if HANDOFF_ENABLED.load(Ordering::Acquire)&&!FOLDED_HANDOFF.try_lock().is_ok_and(|mut q|q.push(id,mid)){HANDOFF_DROPS.fetch_add(1,Ordering::Relaxed);}
            return;
        };
        let Some(f)=s.folded.as_mut()else{return;};
        if f.stopped||f.entry.is_some()||!f.publication_credit||f.attempts>=(1u64<<59)-1{return;}
        f.publication_credit=false;f.attempts+=1;f.publication_attempts+=1;
        let result=meshes.get(id).zip(materials.get(mid)).ok_or("source_missing")
            .and_then(|(mesh,mat)|capture_folded(&f.budget,f.attempts,id,mid,mesh,mat,images,false));
        match result{
            Ok(mut entry)=>{entry.mesh_added=false;entry.material_added=false;entry.image_added.fill(false);f.last_rejection=if entry.complete(){"none"}else{"texture_dependencies_pending"};f.entry=Some(entry);f.packed+=1;f.publication_packed+=1;}
            Err(reason)=>{f.excluded+=1;f.last_rejection=reason;}
        }
    });
}
pub(crate) fn existing(meshes:&Assets<Mesh>,id:AssetId<Mesh>,source:Source){observe(meshes,id,source,true)}
fn observe(meshes:&Assets<Mesh>,id:AssetId<Mesh>,source:Source,existing:bool){
    LAND.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{
            if !existing&&HANDOFF_ENABLED.load(Ordering::Acquire)&&!LAND_HANDOFF.try_lock().is_ok_and(|mut q|q.push(id,source)){HANDOFF_DROPS.fetch_add(1,Ordering::Relaxed);}
            return;
        };
        let Some(mesh)=meshes.get(id)else{return;};
        s.capture(id,source,mesh,existing);
    });
}
impl Store{
    fn capture(&mut self,id:AssetId<Mesh>,source:Source,mesh:&Mesh,existing:bool)->bool{
        let i=source.index();
        if self.stopped||self.entries.iter().any(|e|e.id==id)||!self.retry.allows((id,source),self.sample){return false;}
        let victim=if self.entries.iter().filter(|e|e.source==source).count()>=PER_SOURCE{self.entries.iter().position(|e|e.source==source&&e.replaceable&&e.added)}else{None};
        if self.entries.iter().filter(|e|e.source==source).count()>=PER_SOURCE&&victim.is_none(){return false;}
        if !self.credits[i].take()||self.serial>=TEXTURE_DOMAIN-1{return false;}
        self.attempts[i]=self.attempts[i].saturating_add(1);self.serial+=1;self.retry.record((id,source),self.sample,RETRY_SAMPLES);
        let key=AssetKey{key:self.serial,revision:1};
        if mesh.try_attributes().is_err(){self.cpu_unavailable[i]+=1;self.excluded[i]+=1;return false;}
        let Some(payload)=pack(&self.budget,key,mesh)else{self.excluded[i]+=1;return false;};
        self.packed[i]+=1;
        if let Some(i)=victim{let old=self.entries.swap_remove(i);self.uploads.invalidate(old.key);self.publication_evictions+=1;}
        self.entries.push(Entry{id,source,key,payload,added:existing,selected:false,replaceable:false});
        true
    }
}
fn pack(b:&Budget,key:AssetKey,mesh:&Mesh)->Option<GeometryOnly>{
    // Asset presence does not imply retained CPU vertex/index data (Bevy extraction).
    if mesh.try_attributes().is_err(){return None;}
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList||mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_INDEX).ok().flatten().is_some()||mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_WEIGHT).ok().flatten().is_some(){return None;}
    let VertexAttributeValues::Float32x3(pos)=mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten()?else{return None;};
    let raw=mesh.try_indices_option().ok().flatten()?;
    if pos.len().checked_mul(world_asset::VERTEX_STRIDE)?.checked_add(raw.len().checked_mul(2)?)?>PAYLOAD{return None;}
    let widened;
    let indices:&[u32]=match raw{
        Indices::U32(v)=>v,
        Indices::U16(v)=>{let mut scratch=Scratch::new(b,Class::Streaming,v.len(),0u32).ok()?;for (d,&x) in scratch.write().iter_mut().zip(v){*d=u32::from(x);}widened=scratch;widened.read()}
    };
    world_asset::prepare_geometry_only(b,key,pos,indices,PAYLOAD).ok()
}
pub(crate) fn reset(){LAND.with(|slot|{if let Some(s)=slot.borrow_mut().as_mut(){s.retry.clear();for e in &mut s.entries{e.selected=false;e.replaceable=e.added;}s.uploads.reset();if let Some(f)=&mut s.folded{f.uploads.reset();f.publication_credit=false;}}});}
pub(crate) fn events(runtime:&Runtime,messages:&Messages<AssetEvent<Mesh>>,images:&Messages<AssetEvent<Image>>,materials:Option<&Messages<AssetEvent<TerrainMaterial>>>,live_meshes:&Assets<Mesh>,live_images:&Assets<Image>,live_materials:Option<&Assets<TerrainMaterial>>){
    LAND.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        let mut handoff=LAND_HANDOFF.try_lock().map(|mut q|std::mem::replace(&mut *q,LandBatch::new())).unwrap_or_else(|_|LandBatch::new());
        let mut folded=FOLDED_HANDOFF.try_lock().map(|mut q|std::mem::replace(&mut *q,FoldedBatch::new())).unwrap_or_else(|_|FoldedBatch::new());
        if let Some(f)=&mut s.folded{f.events(runtime,messages,images,materials);}
        if s.stopped{s.uploads.poll(runtime,|_|false);return;}
        if s.cursor.missed_messages(messages)!=0||s.cursor.len(messages)>VISITS{
            s.cursor.clear(messages);s.entries.clear();s.uploads.reset();s.uploads.poll(runtime,|_|false);s.gaps+=1;s.stopped=true;HANDOFF_ENABLED.store(false,Ordering::Release);return;
        }
        let has_land=!handoff.is_empty();let has_folded=!folded.is_empty();
        for event in s.cursor.read(messages){
            let (id,added)=match *event{
                AssetEvent::Added{id}=>(id,true),
                AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false),
            };
            if has_land{handoff.event(id,added);}if has_folded{folded.event(id,added);}
            if let Some(i)=s.entries.iter().position(|e|e.id==id){
                if added&&!s.entries[i].added{s.entries[i].added=true;}else{let old=s.entries.swap_remove(i);s.uploads.invalidate(old.key);}
            }
        }
        for (id,source) in handoff.accepted(){
            if let Some(mesh)=live_meshes.get(id){if s.capture(id,source,mesh,true){s.handoff_packed+=1;}}
        }
        // Read current dependency stores only after all three event cursors
        // have drained. The live scene must still match the exact material.
        if let (Some(f),Some(mats))=(&mut s.folded,live_materials){
            if !f.stopped&&materials.is_some()&&f.entry.is_none()&&f.publication_credit&&f.attempts<(1u64<<59)-1{
                if let Some((id,mid))=folded.accepted().next(){
                    f.publication_credit=false;f.attempts+=1;f.publication_attempts+=1;
                    match live_meshes.get(id).zip(mats.get(mid)).ok_or("source_missing").and_then(|(mesh,mat)|capture_folded(&f.budget,f.attempts,id,mid,mesh,mat,live_images,true)){
                        Ok(entry)=>{f.last_rejection=if entry.complete(){"none"}else{"texture_dependencies_pending"};f.entry=Some(entry);f.packed+=1;f.publication_packed+=1;s.folded_handoff_packed+=1;}
                        Err(reason)=>{f.excluded+=1;f.last_rejection=reason;}
                    }
                }
            }
        }
        let entries=&s.entries;s.uploads.poll(runtime,|k|entries.iter().any(|e|e.selected&&e.key==k));
    });
}
pub(crate) fn sample(runtime:&Runtime,view:&FrameView,land:&LandQuery,meshes:&Assets<Mesh>,images:&Assets<Image>,materials:Option<&Assets<TerrainMaterial>>,resident:bool,model_cache:Option<&ModelCache>){
    LAND.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if let (Some(f),Some(materials))=(&mut s.folded,materials){f.sample(runtime,view,land,meshes,images,materials,resident);}
        if s.stopped{return;}
        let Some(ticket)=runtime.admit_work()else{return;};
        if !resident{if !s.uploads.allow_sample(){for c in &mut s.credits{c.refill(0);}return;}
        s.sample=s.sample.saturating_add(1);for c in &mut s.credits{c.refill(SOURCE_CREDITS);}}
        // The original full object block may retain its own exact CPU mesh.
        // Recover only a visible authored handle with a confirmed publication
        // fingerprint; split/generated pieces without this proof stay excluded.
        if !resident{if let Some(cache)=model_cache{
            let mut lookups=0;
            for (visit,(source,mesh,_,visible,_)) in land.iter().enumerate(){
                if visit>=VISITS||lookups>=2{break;}
                let id=mesh.0.id();
                if *source!=Source::DistantObject||!visible.get()||s.entries.iter().any(|e|e.id==id)||
                    !s.retry.allows((id,*source),s.sample)||!meshes.get(id).is_some_and(|m|m.try_attributes().is_err())||
                    !crate::platinum_published_assets::has_mesh_proof(id){continue;}
                if s.entries.iter().filter(|e|e.source==*source).count()>=PER_SOURCE&&!s.entries.iter().any(|e|e.source==*source&&e.added&&e.replaceable){break;}
                lookups+=1;s.source_copy_attempts+=1;
                if let Some(cpu)=crate::platinum_published_assets::verified_cpu_mesh(cache,id){
                    if s.capture(id,*source,cpu,true){s.source_copy_packed+=1;}
                }
                s.retry.record((id,*source),s.sample,RETRY_SAMPLES);
            }
        }}
        let frustum=view;
        let uploads=&mut s.uploads;
        if !resident{s.entries.retain(|e|{if meshes.get(e.id).is_some(){true}else{uploads.invalidate(e.key);false}});}
        let mut groups:[Option<DrawGroup>;SLOTS]=std::array::from_fn(|_|None);
        let mut observed=[0usize;3];let mut selected=[0usize;3];let mut excluded=0usize;let mut overflow=false;
        for (visit,(source,mesh,transform,visible,_)) in land.iter().enumerate(){
            if visit==VISITS{overflow=true;break;}
            let i=source.index();observed[i]+=1;
            if !visible.get(){continue;}
            let Some((j,e))=s.entries.iter().enumerate().find(|(_,e)|e.added&&(!resident||e.selected)&&e.source==*source&&e.id==mesh.0.id()&&meshes.get(e.id).is_some())else{continue;};
            let a=transform.affine();
            let Ok(affine)=legacy::game_affine([a.matrix3.x_axis.to_array(),a.matrix3.y_axis.to_array(),a.matrix3.z_axis.to_array(),a.translation.to_array()])else{excluded+=1;continue;};
            let layout=e.payload.layout();
            let Ok(bounds)=spatial::transform_bounds(affine,layout.bounds)else{excluded+=1;continue;};
            if !frustum.intersects(bounds){continue;}
            let Some(matrix)=view.clip_rows(affine)else{excluded+=1;continue;};
            let g=groups[j].get_or_insert_with(||DrawGroup{key:e.key,texture:None,material:None,layers:[None;6],layer_count:0,billboard_camera:None,source_mesh:Some(e.id),layout,matrices:[[[0.;4];4];8],rigid:[None;8],phase4_material:None,phase4_normal:None,phase4_sampler:None,count:0});
            if g.count<8{g.matrices[g.count]=matrix;g.count+=1;selected[i]+=1;}
        }
        if overflow{if !resident{s.uploads.reset();for e in &mut s.entries{e.selected=false;}}return;}
        // A sample records the source's selected visible transforms, not a
        // promise of present-frame visibility or exact fade/paint fidelity.
        if !resident{for (j,e) in s.entries.iter_mut().enumerate(){
            let live=groups[j].is_some();
            if e.selected&&!live{s.uploads.invalidate(e.key);}
            e.selected=live;e.replaceable=e.added&&!live;
        }
        // Fair initial admission: one candidate per source before any second.
        for pass in 0..PER_SOURCE{for source in 0..3{
            if let Some(e)=s.entries.iter().filter(|e|e.selected&&e.source.index()==source).nth(pass){s.uploads.mesh(runtime,ticket,e.key,e.payload.bytes());}
        }}}
        let ready=&mut s.draw_scratch;ready.clear();
        for g in groups.into_iter().flatten(){if s.uploads.ready(runtime,ticket,g.key){ready.push(g);}}
        if resident{s.uploads.draw_resident(runtime,ticket,ready);ready.clear();return;}
        s.uploads.draw(runtime,ticket,ready);ready.clear();
        crate::ios_platform::append_diagnostics(format!("Platinum land publication handoff packed={} folded_packed={} dropped={}\n",s.handoff_packed,s.folded_handoff_packed,HANDOFF_DROPS.load(Ordering::Relaxed)));
        crate::ios_platform::append_diagnostics(format!("Platinum land source recovery attempts={} packed={}\n",s.source_copy_attempts,s.source_copy_packed));
        crate::ios_platform::append_diagnostics(format!("Platinum land geometry_only=true observed_near={} observed_far_terrain={} observed_far_objects={} selected_near={} selected_far_terrain={} selected_far_objects={} attempts={:?} packed={:?} excluded={:?} cpu_unavailable={:?} retained={} invalid_transforms={excluded} event_gaps={} cpu_bytes={} cpu_peak={} paint_attempts={} paint_valid={} paint_vertices={} streaming_samples={} publication_evictions={} {} legacy_renderer=true\n",observed[0],observed[1],observed[2],selected[0],selected[1],selected[2],s.attempts,s.packed,s.excluded,s.cpu_unavailable,s.entries.len(),s.gaps,s.budget.snapshot().current,s.budget.snapshot().peak,s.paint_attempts,s.paint_valid,s.paint_vertices,s.sample,s.publication_evictions,s.uploads.report()));
    });
}

// One complete folded quadrant at a time; independent ledger, exact dependency
// set, immutable payloads until invalidation. Never changes source draw order.
struct FoldedEntry{
    id:AssetId<Mesh>,material:AssetId<TerrainMaterial>,mesh:world_asset::FoldedMesh,key:AssetKey,
    images:[Option<(AssetId<Image>,PreparedTexture)>;7],keys:[Option<AssetKey>;7],required:[Option<AssetId<Image>>;7],image_added:[bool;7],material_added:bool,count:u32,base:[f32;4],simplified:bool,mesh_added:bool,
}
struct FoldedStore{
    entry:Option<FoldedEntry>,budget:Budget,uploads:Uploads,mesh_cursor:MessageCursor<AssetEvent<Mesh>>,
    image_cursor:MessageCursor<AssetEvent<Image>>,material_cursor:MessageCursor<AssetEvent<TerrainMaterial>>,
    attempts:u64,packed:u64,excluded:u64,gaps:u64,invalidated:u64,stopped:bool,
    publication_credit:bool,publication_attempts:u64,publication_packed:u64,last_rejection:&'static str,dependency_wait:u8,dependency_timeouts:u64,
}
fn event_id<A:Asset>(e:&AssetEvent<A>)->AssetId<A>{
    match *e{AssetEvent::Added{id}|AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>id}
}
impl FoldedStore{
    fn new()->Option<Self>{
        let n=9*1024*1024;let budget=Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]}).ok()?;
        Some(Self{entry:None,budget,uploads:Uploads::with_slots("folded_terrain",8)?,mesh_cursor:MessageCursor::default(),image_cursor:MessageCursor::default(),material_cursor:MessageCursor::default(),attempts:0,packed:0,excluded:0,gaps:0,invalidated:0,stopped:false,publication_credit:true,publication_attempts:0,publication_packed:0,last_rejection:"none",dependency_wait:0,dependency_timeouts:0})
    }
    fn clear(&mut self){self.entry=None;self.dependency_wait=0;self.uploads.reset();}
    fn events(&mut self,r:&Runtime,meshes:&Messages<AssetEvent<Mesh>>,images:&Messages<AssetEvent<Image>>,materials:Option<&Messages<AssetEvent<TerrainMaterial>>>){
        let Some(materials)=materials else{self.clear();self.uploads.poll(r,|_|false);return;};
        if !self.stopped{
            let gap=self.mesh_cursor.missed_messages(meshes)!=0||self.image_cursor.missed_messages(images)!=0||self.material_cursor.missed_messages(materials)!=0
                ||self.mesh_cursor.len(meshes)>VISITS||self.image_cursor.len(images)>VISITS||self.material_cursor.len(materials)>VISITS;
            if gap{self.gaps+=1;self.stopped=true;self.clear();}
            else{
                let mut mesh_changed=false;
                for event in self.mesh_cursor.read(meshes){
                    if let Some(p)=self.entry.as_mut().filter(|p|event_id(event)==p.id){
                        // Only first Added of a freshly published exact ID is expected.
                        if matches!(event,AssetEvent::Added{..})&&!p.mesh_added{p.mesh_added=true;}else{mesh_changed=true;}
                    }
                }
                let mut image_changed=false;let mut material_changed=false;
                for event in self.image_cursor.read(images){if let Some(p)=self.entry.as_mut(){
                    for i in 0..p.required.len(){if p.required[i]!=Some(event_id(event)){continue;}
                        if matches!(event,AssetEvent::Added{..})&&!p.image_added[i]{p.image_added[i]=true;}else{image_changed=true;}
                    }
                }}
                for event in self.material_cursor.read(materials){if let Some(p)=self.entry.as_mut().filter(|p|p.material==event_id(event)){
                    if matches!(event,AssetEvent::Added{..})&&!p.material_added{p.material_added=true;}else{material_changed=true;}
                }}
                if mesh_changed||image_changed||material_changed{self.invalidated+=1;self.clear();}
            }
            self.mesh_cursor.clear(meshes);self.image_cursor.clear(images);self.material_cursor.clear(materials);
        }
        let entry=&self.entry;
        self.uploads.poll(r,|k|entry.as_ref().is_some_and(|e|e.key==k||e.keys.contains(&Some(k))));
    }
    fn sample(&mut self,r:&Runtime,view:&FrameView,land:&LandQuery,meshes:&Assets<Mesh>,images:&Assets<Image>,materials:&Assets<TerrainMaterial>,resident:bool){
        if self.stopped{return;}
        let Some(ticket)=r.admit_work()else{return;};
        if !resident{if !self.uploads.allow_sample(){self.publication_credit=false;return;}self.publication_credit=true;}
        let frustum=view;
        let mut candidates=[None;8];let mut n=0usize;let mut selected=None;let mut overflow=false;
        for (i,(source,mesh,transform,visible,material)) in land.iter().enumerate(){
            if i==VISITS{overflow=true;break;}
            if *source!=Source::Near||!visible.get(){continue;}
            let Some(material)=material else{continue;};
            let id=mesh.0.id();let mid=material.0.id();
            let a=transform.affine();
            let Ok(affine)=legacy::game_affine([a.matrix3.x_axis.to_array(),a.matrix3.y_axis.to_array(),a.matrix3.z_axis.to_array(),a.translation.to_array()])else{continue;};
            let Some(matrix)=view.clip_rows(affine)else{continue;};
            if let Some(e)=self.entry.as_ref().filter(|e|e.mesh_added&&e.id==id&&e.material==mid){
                if spatial::transform_bounds(affine,e.mesh.layout().bounds).is_ok_and(|b|frustum.intersects(b)){selected=Some(matrix);}
            }else if !resident&&n<candidates.len()&&meshes.get(id).is_some_and(|m|m.try_attributes().is_ok())&&materials.get(mid).is_some(){
                candidates[n]=Some((id,mid,affine,matrix));n+=1;
            }
        }
        if overflow{if !resident{self.clear();}return;}
        if !resident&&selected.is_none()&&!self.entry.as_ref().is_some_and(|e|!e.mesh_added){
            self.clear();
            if n>0&&self.attempts<(1u64<<59)-1{
                let (id,mid,affine,matrix)=candidates[self.attempts as usize%n].unwrap();
                self.attempts+=1;
                match meshes.get(id).zip(materials.get(mid)).ok_or("source_missing").and_then(|(mesh,mat)|capture_folded(&self.budget,self.attempts,id,mid,mesh,mat,images,true)){
                    Ok(entry) if spatial::transform_bounds(affine,entry.mesh.layout().bounds).is_ok_and(|b|frustum.intersects(b))=>{self.packed+=1;self.entry=Some(entry);selected=Some(matrix);}
                    Ok(_)=>{self.excluded+=1;self.last_rejection="outside_frustum";}
                    Err(reason)=>{self.excluded+=1;self.last_rejection=reason;}
                }
            }
        }
        if !resident&&selected.is_some(){if let Some(e)=self.entry.as_mut(){
            // Post-event-drain only: retry exact missing color dependencies without
            // asking Bevy to retain extracted mesh data or repacking geometry.
            e.resolve_textures(&self.budget,images,true);
            if e.complete(){self.dependency_wait=0;self.last_rejection="none";}else{self.dependency_wait=self.dependency_wait.saturating_add(1);self.last_rejection="texture_dependencies_pending";}
        }}
        // Do not let one permanently unavailable layer block future captures.
        // Eight eligible samples, not eight frames; old GPU work retires normally.
        if !resident&&self.dependency_wait>=8{self.dependency_timeouts=self.dependency_timeouts.saturating_add(1);self.clear();self.last_rejection="texture_dependency_timeout";selected=None;}
        if let (Some(e),Some(matrix))=(&self.entry,selected){
            if !e.complete(){if !resident{crate::ios_platform::append_diagnostics(format!("Platinum folded dependencies pending={} geometry_retained=true\n",e.required.iter().zip(e.keys.iter()).filter(|(id,k)|id.is_some()&&k.is_none()).count()));}}
            else{
            if !resident{self.uploads.mesh(r,ticket,e.key,e.mesh.bytes());
            for (_,texture) in e.images.iter().flatten(){self.uploads.texture(r,ticket,texture.layout().desc.key,texture);}}
            if self.uploads.ready(r,ticket,e.key)&&e.keys.iter().flatten().all(|&k|self.uploads.ready(r,ticket,k)){
                let mut matrices=[[[0.;4];4];8];matrices[0]=matrix;
                let layers=std::array::from_fn(|i|e.keys[i+1]);
                let groups=[DrawGroup{key:e.key,texture:e.keys[0],material:Some((e.base,0.)),layers,layer_count:e.count,billboard_camera:None,source_mesh:Some(e.id),layout:e.mesh.layout(),matrices,rigid:[None;8],phase4_material:None,phase4_normal:None,phase4_sampler:None,count:1}];
                if resident{self.uploads.draw_resident(r,ticket,&groups);}else{self.uploads.draw(r,ticket,&groups);}
            }
            }
        }
        if resident{return;}
        crate::ios_platform::append_diagnostics(format!("Platinum folded terrain attempts={} packed={} excluded={} publication_attempts={} publication_packed={} last_rejection={} dependency_wait={} dependency_timeouts={} event_gaps={} invalidated={} retained={} layers={} simplified={} cpu_bytes={} cpu_peak={} {} legacy_renderer=true\n",
            self.attempts,self.packed,self.excluded,self.publication_attempts,self.publication_packed,self.last_rejection,self.dependency_wait,self.dependency_timeouts,self.gaps,self.invalidated,usize::from(self.entry.is_some()),self.entry.as_ref().map_or(0,|e|e.count),self.entry.as_ref().is_some_and(|e|e.simplified),self.budget.snapshot().current,self.budget.snapshot().peak,self.uploads.report()));
    }
}
fn capture_folded(b:&Budget,serial:u64,id:AssetId<Mesh>,material:AssetId<TerrainMaterial>,mesh:&Mesh,mat:&TerrainMaterial,images:&Assets<Image>,allow_observed:bool)->Result<FoldedEntry,&'static str>{
    if mesh.try_attributes().is_err(){return Err("mesh_cpu_unavailable");}
    let x=&mat.extension;let n=x.count as usize;
    if !(1..=6).contains(&n)||mesh.primitive_topology()!=PrimitiveTopology::TriangleList{return Err("layer_count_or_topology");}
    let (Some(VertexAttributeValues::Float32x3(pos)),Some(VertexAttributeValues::Float32x4(color)),Some(VertexAttributeValues::Float32x2(uv)),Some(VertexAttributeValues::Float32x2(uv1)),Some(VertexAttributeValues::Float32x4(tan)))=
        (mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_1).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_TANGENT).ok().flatten())else{return Err("vertex_attributes");};
    let raw=mesh.try_indices_option().ok().flatten().ok_or("indices_unavailable")?;
    if pos.len().checked_mul(world_asset::VERTEX_STRIDE).and_then(|n|raw.len().checked_mul(2).and_then(|m|n.checked_add(m))).ok_or("payload_size")?>PAYLOAD{return Err("payload_limit");}
    let widened;
    let indices:&[u32]=match raw{
        Indices::U32(v)=>v,
        Indices::U16(v)=>{let mut scratch=Scratch::new(b,Class::Streaming,v.len(),0u32).map_err(|_|"index_scratch_budget")?;for (d,&v) in scratch.write().iter_mut().zip(v){*d=u32::from(v);}widened=scratch;widened.read()}
    };
    let key=AssetKey{key:serial,revision:1};
    let mesh=world_asset::prepare_folded(b,key,&world_asset::FoldedTriangles{positions:pos,colors:color,uv0:uv,uv1,tangents:tan,indices,count:x.count,tile:x.tile},PAYLOAD).map_err(|_|"folded_mesh_prepare")?;
    let c=mat.base.base_color.to_linear();let base=[c.red,c.green,c.blue,c.alpha];
    if !base.iter().all(|v|v.is_finite()&&*v>=0.)||base[3]>1.{return Err("base_color");}
    let handles=[&mat.base.base_color_texture,&x.diffuse0,&x.diffuse1,&x.diffuse2,&x.diffuse3,&x.diffuse4,&x.diffuse5];
    let mut required=[None;7];
    for (i,h) in handles.iter().take(n+1).enumerate(){required[i]=Some(h.as_ref().ok_or("missing_diffuse_handle")?.id());}
    let mut entry=FoldedEntry{id,material,mesh,key,images:std::array::from_fn(|_|None),keys:[None;7],required,image_added:[true;7],material_added:true,count:x.count,base,simplified:x.height_blend||x.anti_tiling||x.parallax||x.burn.is_some(),mesh_added:true};
    entry.resolve_textures(b,images,allow_observed);
    Ok(entry)
}
impl FoldedEntry{
    fn complete(&self)->bool{self.required.iter().zip(self.keys.iter()).all(|(id,key)|id.is_none()||key.is_some())}
    fn resolve_textures(&mut self,b:&Budget,images:&Assets<Image>,allow_observed:bool){
        for i in 0..self.required.len(){
            let Some(id)=self.required[i]else{continue;};if self.keys[i].is_some(){continue;}
            if let Some((_,t))=self.images.iter().flatten().find(|(other,_)|*other==id){self.keys[i]=Some(t.layout().desc.key);continue;}
            let tk=AssetKey{key:TEXTURE_DOMAIN|(self.key.key*8+i as u64),revision:1};
            let Some(image)=images.get(id)else{continue;};
            let prepared=if allow_observed{crate::platinum_published_assets::prepare_color_dependency(b,tk,id,image)}else{crate::platinum_published_assets::prepare_image(b,tk,image,TextureUsage::Color)};
            if let Some(t)=prepared{self.images[i]=Some((id,t));self.keys[i]=Some(tk);}
        }
    }
}

#[cfg(test)]
mod extraction_regression {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    #[test]
    fn extracted_mesh_is_not_packed() {
        let b=Budget::new(Limits{total:4096,classes:[4096;CLASS_COUNT]}).unwrap();
        let mut mesh=Mesh::new(PrimitiveTopology::TriangleList,RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION,vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.]])
            .with_inserted_indices(Indices::U16(vec![0,1,2]));
        let key=AssetKey{key:1,revision:1};
        assert!(pack(&b,key,&mesh).is_some());
        let extracted=mesh.take_gpu_data().unwrap();
        assert!(mesh.try_attributes().is_err());
        assert!(pack(&b,key,&mesh).is_none());
        assert!(pack(&b,key,&extracted).is_some());
        assert_eq!(b.snapshot().current,0);
    }
}
