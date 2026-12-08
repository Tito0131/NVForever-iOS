//! Separate opt-in draw-only terrain/LOD sidecar. Does not enter the validated
//! gameplay reference registry or control source LOD selection / readiness.
use bevy::{prelude::*,asset::{AssetId,AssetEvent},ecs::message::{MessageCursor,Messages},mesh::{Indices,PrimitiveTopology,VertexAttributeValues}};
use platinum_runtime::{Runtime,memory::{Budget,Limits,CLASS_COUNT,Class,typed::Scratch},scene::{AssetKey,Camera,legacy,spatial},world_asset::{self,GeometryOnly},world_draw::{Frustum,clip_rows}};
use crate::platinum_game_metal::{Uploads,DrawGroup};
use std::cell::RefCell;
const SLOTS:usize=6;
const PER_SOURCE:usize=2;
const ATTEMPTS:usize=48;
const PAYLOAD:usize=1024*1024;
const BUDGET:usize=8*1024*1024;
const VISITS:usize=32768;
#[derive(Component,Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) enum Source{Near,DistantTerrain,DistantObject}
impl Source{fn index(self)->usize{match self{Self::Near=>0,Self::DistantTerrain=>1,Self::DistantObject=>2}}}
pub(crate) type LandQuery<'w,'s>=Query<'w,'s,(&'static Source,&'static Mesh3d,&'static GlobalTransform,&'static InheritedVisibility)>;
struct Entry{id:AssetId<Mesh>,source:Source,key:AssetKey,payload:GeometryOnly,added:bool,selected:bool}
struct Store{
    entries:Vec<Entry>,budget:Budget,uploads:Uploads,cursor:MessageCursor<AssetEvent<Mesh>>,
    attempts:[usize;3],packed:[usize;3],excluded:[usize;3],serial:u64,gaps:u64,stopped:bool,paint_attempts:u64,paint_valid:u64,paint_vertices:u64,
}
thread_local!{static LAND:RefCell<Option<Store>>=const{RefCell::new(None)};}
pub(crate) fn install(){
    let Ok(budget)=Budget::new(Limits{total:BUDGET,classes:[BUDGET;CLASS_COUNT]})else{return;};
    let Some(uploads)=Uploads::new("terrain_lod")else{return;};let mut entries=Vec::new();if entries.try_reserve_exact(SLOTS).is_err(){return;}
    LAND.with(|s|*s.borrow_mut()=Some(Store{entries,budget,uploads,cursor:MessageCursor::default(),attempts:[0;3],packed:[0;3],excluded:[0;3],serial:0,gaps:0,stopped:false,paint_attempts:0,paint_valid:0,paint_vertices:0}));
    crate::ios_platform::append_diagnostics("Platinum land geometry-only diagnostic enabled near+distant, CPU=8MiB GPU ledger=13MiB legacy_renderer=true\n".to_string());
}
pub(crate) fn folded_paint(mesh:&Mesh,mat:&crate::terrain::TerrainMaterial){
    LAND.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{return;};
        if s.stopped||s.paint_attempts>=12||mat.extension.count==0{return;}
        s.paint_attempts+=1;
        let (Some(VertexAttributeValues::Float32x3(pos)),Some(VertexAttributeValues::Float32x4(color)),
             Some(VertexAttributeValues::Float32x2(uv)),Some(VertexAttributeValues::Float32x2(uv1)),
             Some(VertexAttributeValues::Float32x4(tan)))=(mesh.attribute(Mesh::ATTRIBUTE_POSITION),mesh.attribute(Mesh::ATTRIBUTE_COLOR),
             mesh.attribute(Mesh::ATTRIBUTE_UV_0),mesh.attribute(Mesh::ATTRIBUTE_UV_1),mesh.attribute(Mesh::ATTRIBUTE_TANGENT))else{return;};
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
    if LAND.with(|s|s.borrow().as_ref().is_some_and(|s|!s.stopped)){commands.entity(e).insert(source);}
}
pub(crate) fn published(meshes:&Assets<Mesh>,id:AssetId<Mesh>,source:Source){observe(meshes,id,source,false)}
pub(crate) fn existing(meshes:&Assets<Mesh>,id:AssetId<Mesh>,source:Source){observe(meshes,id,source,true)}
fn observe(meshes:&Assets<Mesh>,id:AssetId<Mesh>,source:Source,existing:bool){
    LAND.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{return;};
        let i=source.index();
        if s.stopped||s.entries.iter().any(|e|e.id==id)||s.attempts[i]>=ATTEMPTS||s.entries.iter().filter(|e|e.source==source).count()>=PER_SOURCE{return;}
        s.attempts[i]+=1;s.serial+=1;
        let key=AssetKey{key:s.serial,revision:1};
        let Some(payload)=meshes.get(id).and_then(|mesh|pack(&s.budget,key,mesh))else{s.excluded[i]+=1;return;};
        s.packed[i]+=1;
        // For an existing mesh we sampled the actual current asset; any
        // subsequent event (including an undrained Added) invalidates it.
        s.entries.push(Entry{id,source,key,payload,added:existing,selected:false});
    });
}
fn pack(b:&Budget,key:AssetKey,mesh:&Mesh)->Option<GeometryOnly>{
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList||mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some()||mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_some(){return None;}
    let VertexAttributeValues::Float32x3(pos)=mesh.attribute(Mesh::ATTRIBUTE_POSITION)?else{return None;};
    let raw=mesh.indices()?;
    if pos.len().checked_mul(world_asset::VERTEX_STRIDE)?.checked_add(raw.len().checked_mul(2)?)?>PAYLOAD{return None;}
    let widened;
    let indices:&[u32]=match raw{
        Indices::U32(v)=>v,
        Indices::U16(v)=>{let mut scratch=Scratch::new(b,Class::Streaming,v.len(),0u32).ok()?;for (d,&x) in scratch.write().iter_mut().zip(v){*d=u32::from(x);}widened=scratch;widened.read()}
    };
    world_asset::prepare_geometry_only(b,key,pos,indices,PAYLOAD).ok()
}
pub(crate) fn reset(){LAND.with(|slot|{if let Some(s)=slot.borrow_mut().as_mut(){for e in &mut s.entries{e.selected=false;}s.uploads.reset();}});}
pub(crate) fn events(runtime:&Runtime,messages:&Messages<AssetEvent<Mesh>>){
    LAND.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if s.stopped{s.uploads.poll(runtime,|_|false);return;}
        if s.cursor.missed_messages(messages)!=0||s.cursor.len(messages)>VISITS{
            s.cursor.clear(messages);s.entries.clear();s.uploads.reset();s.uploads.poll(runtime,|_|false);s.gaps+=1;s.stopped=true;return;
        }
        for event in s.cursor.read(messages){
            let (id,added)=match *event{
                AssetEvent::Added{id}=>(id,true),
                AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false),
            };
            if let Some(i)=s.entries.iter().position(|e|e.id==id){
                if added&&!s.entries[i].added{s.entries[i].added=true;}else{let old=s.entries.swap_remove(i);s.uploads.invalidate(old.key);}
            }
        }
        let entries=&s.entries;s.uploads.poll(runtime,|k|entries.iter().any(|e|e.selected&&e.key==k));
    });
}
pub(crate) fn sample(runtime:&Runtime,camera:Camera,land:&LandQuery,meshes:&Assets<Mesh>){
    LAND.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if s.stopped{return;}
        let Some(ticket)=runtime.admit_work()else{return;};
        if !s.uploads.allow_sample(){return;}
        let Some(frustum)=Frustum::new(camera)else{return;};
        let uploads=&mut s.uploads;
        s.entries.retain(|e|{if meshes.get(e.id).is_some(){true}else{uploads.invalidate(e.key);false}});
        let mut groups:[Option<DrawGroup>;SLOTS]=std::array::from_fn(|_|None);
        let mut observed=[0usize;3];let mut selected=[0usize;3];let mut excluded=0usize;let mut overflow=false;
        for (visit,(source,mesh,transform,visible)) in land.iter().enumerate(){
            if visit==VISITS{overflow=true;break;}
            let i=source.index();observed[i]+=1;
            if !visible.get(){continue;}
            let Some((j,e))=s.entries.iter().enumerate().find(|(_,e)|e.added&&e.source==*source&&e.id==mesh.0.id())else{continue;};
            let a=transform.affine();
            let Ok(affine)=legacy::game_affine([a.matrix3.x_axis.to_array(),a.matrix3.y_axis.to_array(),a.matrix3.z_axis.to_array(),a.translation.to_array()])else{excluded+=1;continue;};
            let layout=e.payload.layout();
            let Ok(bounds)=spatial::transform_bounds(affine,layout.bounds)else{excluded+=1;continue;};
            if !frustum.intersects(bounds){continue;}
            let Some(matrix)=clip_rows(camera,affine)else{excluded+=1;continue;};
            let g=groups[j].get_or_insert_with(||DrawGroup{key:e.key,texture:None,material:None,layout,matrices:[[[0.;4];4];8],count:0});
            if g.count<8{g.matrices[g.count]=matrix;g.count+=1;selected[i]+=1;}
        }
        if overflow{s.uploads.reset();for e in &mut s.entries{e.selected=false;}return;}
        // A sample records the source's selected visible transforms, not a
        // promise of present-frame visibility or exact fade/paint fidelity.
        for (j,e) in s.entries.iter_mut().enumerate(){
            let live=groups[j].is_some();
            if e.selected&&!live{s.uploads.invalidate(e.key);}
            e.selected=live;
        }
        // Fair initial admission: one candidate per source before any second.
        for pass in 0..PER_SOURCE{for source in 0..3{
            if let Some(e)=s.entries.iter().filter(|e|e.selected&&e.source.index()==source).nth(pass){s.uploads.mesh(runtime,ticket,e.key,e.payload.bytes());}
        }}
        let mut ready=Vec::new();
        if ready.try_reserve_exact(SLOTS).is_ok(){
            for g in groups.into_iter().flatten(){if s.uploads.ready(runtime,ticket,g.key){ready.push(g);}}
            s.uploads.draw(runtime,ticket,&ready);
        }
        crate::ios_platform::append_diagnostics(format!("Platinum land geometry_only=true observed_near={} observed_far_terrain={} observed_far_objects={} selected_near={} selected_far_terrain={} selected_far_objects={} attempts={:?} packed={:?} excluded={:?} retained={} invalid_transforms={excluded} event_gaps={} cpu_bytes={} cpu_peak={} paint_attempts={} paint_valid={} paint_vertices={} {} legacy_renderer=true\n",observed[0],observed[1],observed[2],selected[0],selected[1],selected[2],s.attempts,s.packed,s.excluded,s.entries.len(),s.gaps,s.budget.snapshot().current,s.budget.snapshot().peak,s.paint_attempts,s.paint_valid,s.paint_vertices,s.uploads.report()));
    });
}
