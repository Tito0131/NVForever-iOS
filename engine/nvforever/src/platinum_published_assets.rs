//! Opt-in, bounded owner-side capture at actual model mesh publication.
//! Exact Bevy AssetId, observed Added event, and committed scene key required.
//! No render takeover or persistent disk export. Bounded diagnostic GPU uploads. Provisional
//! payload key is never authoritative; binding is separate and revoked on gaps.
use bevy::{prelude::*,asset::{AssetId,AssetEvent},ecs::message::{MessageCursor,Messages},mesh::{Indices,PrimitiveTopology,VertexAttributeValues}};
use platinum_runtime::{Runtime,WorkTicket,memory::{Budget,Limits,CLASS_COUNT,Class,typed::Scratch},scene::{AssetKey,Record,asset_changes::AssetChanges,legacy::AssetIdentity},world_asset::{self,PreparedMesh,StaticTriangles}};
use std::{cell::RefCell,time::Instant};
use crate::platinum_game_metal::Uploads;
const SLOTS:usize=8;
const ATTEMPTS:u64=64;
const MAX_PAYLOAD:usize=1024*1024;
const BUDGET_BYTES:usize=10*1024*1024;
const EVENT_LIMIT:usize=32768;
struct Held{
    id:AssetId<Mesh>,payload:PreparedMesh,added:bool,bound:Option<(AssetKey,WorkTicket)>,
}
struct Store{
    uploads:Uploads,
    budget:Budget,entries:Vec<Held>,cursor:MessageCursor<AssetEvent<Mesh>>,
    attempts:u64,packed:u64,excluded:u64,invalidated:u64,resets:u64,gaps:u64,pack_us:u64,
    stopped:bool,
}
thread_local!{static STORE:RefCell<Option<Store>>=const{RefCell::new(None)};}
pub(crate) fn install(){
    let Ok(budget)=Budget::new(Limits{total:BUDGET_BYTES,classes:[BUDGET_BYTES;CLASS_COUNT]})else{return;};
    let mut entries=Vec::new();if entries.try_reserve_exact(SLOTS).is_err(){return;}
    let Some(uploads)=Uploads::new()else{return;};
    STORE.with(|s|*s.borrow_mut()=Some(Store{uploads,budget,entries,cursor:MessageCursor::default(),attempts:0,packed:0,excluded:0,invalidated:0,resets:0,gaps:0,pack_us:0,stopped:false}));
    if !nvf_assets::model::geometry::install_platinum_published_observer(observe){
        STORE.with(|s|*s.borrow_mut()=None);return;
    }
    crate::ios_platform::append_diagnostics(format!("Platinum published asset capture enabled slots={SLOTS} attempts={ATTEMPTS} budget={BUDGET_BYTES} native_gpu_upload_diagnostic=true legacy_renderer=true\n"));
}
fn observe(id:AssetId<Mesh>,mesh:&Mesh){
    STORE.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};
        let Some(s)=state.as_mut()else{return;};
        if s.stopped{return;}
        // A publication replacing an already captured exact ID invalidates it
        // immediately, even before Bevy's queued event is visible.
        if let Some(i)=s.entries.iter().position(|e|e.id==id){
            let e=s.entries.swap_remove(i);if let Some((k,_))=e.bound{s.uploads.invalidate(k);}s.invalidated+=1;return;
        }
        if s.entries.len()>=SLOTS||s.attempts>=ATTEMPTS{return;}
        s.attempts+=1;let start=Instant::now();
        let payload=pack(&s.budget,mesh,s.attempts);
        s.pack_us=s.pack_us.saturating_add(start.elapsed().as_micros().min(u64::MAX as u128)as u64);
        if let Some(payload)=payload{s.entries.push(Held{id,payload,added:false,bound:None});s.packed+=1;}
        else{s.excluded+=1;}
    });
}
fn pack(b:&Budget,mesh:&Mesh,serial:u64)->Option<PreparedMesh>{
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList{return None;}
    // The scene admission independently excludes skinned/morphing objects;
    // reject explicit joint attributes here too. No synthesized attributes.
    if mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some()||mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_some(){return None;}
    let (Some(VertexAttributeValues::Float32x3(p)),
         Some(VertexAttributeValues::Float32x3(n)),
         Some(VertexAttributeValues::Float32x4(t)),
         Some(VertexAttributeValues::Float32x2(uv)),
         Some(VertexAttributeValues::Float32x4(c)))=(
        mesh.attribute(Mesh::ATTRIBUTE_POSITION),mesh.attribute(Mesh::ATTRIBUTE_NORMAL),
        mesh.attribute(Mesh::ATTRIBUTE_TANGENT),mesh.attribute(Mesh::ATTRIBUTE_UV_0),mesh.attribute(Mesh::ATTRIBUTE_COLOR))
    else{return None;};
    let raw=mesh.indices()?;
    if p.len().checked_mul(world_asset::VERTEX_STRIDE)?.checked_add(raw.len().checked_mul(2)?)?>MAX_PAYLOAD{return None;}
    let widened;
    let indices:&[u32]=match raw{
        Indices::U32(v)=>v,
        Indices::U16(v)=>{
            let mut scratch=Scratch::new(b,Class::Streaming,v.len(),0u32).ok()?;
            for (dst,&src) in scratch.write().iter_mut().zip(v){*dst=u32::from(src);}
            widened=scratch;widened.read()
        }
    };
    world_asset::prepare(b,AssetKey{key:serial,revision:1},&StaticTriangles{positions:p,normals:n,tangents:t,uv0:uv,colors:c,indices},MAX_PAYLOAD).ok()
}
pub(crate) fn events(runtime:&Runtime,messages:&Messages<AssetEvent<Mesh>>){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if s.stopped{s.uploads.poll(runtime,|_|false);return;}
        if s.cursor.missed_messages(messages)!=0||s.cursor.len(messages)>EVENT_LIMIT{
            s.cursor.clear(messages);s.entries.clear();s.uploads.reset();s.uploads.poll(runtime,|_|false);s.gaps+=1;s.stopped=true;return;
        }
        for event in s.cursor.read(messages){
            let (id,added)=match *event{
                AssetEvent::Added{id}=>(id,true),
                AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false),
            };
            if let Some(i)=s.entries.iter().position(|e|e.id==id){
                if added&&!s.entries[i].added{s.entries[i].added=true;}
                else{let e=s.entries.swap_remove(i);if let Some((k,_))=e.bound{s.uploads.invalidate(k);}s.invalidated+=1;}
            }
        }
        let entries=&s.entries;
        s.uploads.poll(runtime,|k|entries.iter().any(|e|e.bound.is_some_and(|(v,t)|v==k&&runtime.accepts(t))));
    });
}
pub(crate) fn reset(){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        // Keep bounded unbound publication data only until the next reset.
        // Never reuse an already-bound payload across a scene generation.
        s.entries.clear();s.uploads.reset();s.resets+=1;
    });
}
fn identity(id:AssetId<Mesh>)->AssetIdentity{
    match id{
        AssetId::Index{index,..}=>AssetIdentity{namespace:1,bits:u128::from(index.to_bits())},
        AssetId::Uuid{uuid}=>AssetIdentity{namespace:2,bits:uuid.as_u128()},
    }
}
pub(crate) fn match_scene(runtime:&Runtime,assets:&AssetChanges,rows:&[Record],meshes:&Assets<Mesh>){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        let Some(ticket)=runtime.admit_work()else{return;};
        let mut matched=0usize;let mut instances=0usize;let mut bytes=0usize;let mut pending=0usize;
        let mut revoked=0u64;
        let uploads=&mut s.uploads;
        s.entries.retain_mut(|e|{
            if meshes.get(e.id).is_none(){if let Some((k,_))=e.bound{uploads.invalidate(k);}revoked+=1;return false;}
            if !e.added{pending+=1;return true;}
            let current=assets.key(identity(e.id));
            if e.bound.is_some_and(|(k,t)|Some(k)!=current||!runtime.accepts(t)){
                if let Some((k,_))=e.bound{uploads.invalidate(k);}revoked+=1;return false;
            }
            let Some(k)=current.filter(|k|k.revision==1)else{return true;};
            let n=rows.iter().filter(|r|r.mesh==Some(k)&&r.presence.logical_visible).count();
            if n==0{if let Some((k,_))=e.bound.take(){uploads.invalidate(k);}return true;}
            e.bound=Some((k,ticket));matched+=1;instances+=n;bytes+=e.payload.bytes().len();true
        });
        s.invalidated=s.invalidated.saturating_add(revoked);
        // Submit only exact matched assets, never declare scene draw readiness.
        for e in &s.entries{if let Some((k,t))=e.bound{s.uploads.mesh(runtime,t,k,e.payload.bytes());}}
        crate::ios_platform::append_diagnostics(format!("Platinum published assets attempts={} packed={} excluded={} retained={} pending_added={pending} matched_meshes={matched} visible_instances={instances} matched_bytes={bytes} managed_bytes={} peak_bytes={} invalidated={} resets={} event_gaps={} stopped={} pack_total_us={} {} native_gpu_upload_diagnostic=true legacy_renderer=true\n",
            s.attempts,s.packed,s.excluded,s.entries.len(),s.budget.snapshot().current,s.budget.snapshot().peak,s.invalidated,s.resets,s.gaps,s.stopped,s.pack_us,s.uploads.report()));
    });
}
