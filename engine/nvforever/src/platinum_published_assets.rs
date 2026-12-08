//! Opt-in, bounded owner-side capture at actual model mesh publication.
//! Exact Bevy AssetId, observed Added event, and committed scene key required.
//! No render takeover or persistent disk export. Bounded diagnostic GPU uploads. Provisional
//! payload key is never authoritative; binding is separate and revoked on gaps.
use bevy::{prelude::*,asset::{AssetId,AssetEvent},ecs::message::{MessageCursor,Messages},mesh::{Indices,PrimitiveTopology,VertexAttributeValues}};
use platinum_runtime::{Runtime,WorkTicket,memory::{Budget,Limits,CLASS_COUNT,Class,typed::Scratch},scene::{AssetKey,Record,asset_changes::AssetChanges,legacy::AssetIdentity},world_asset::{self,PreparedMesh,StaticTriangles}};
use std::{cell::RefCell,time::Instant};
use crate::platinum_game_metal::{Uploads,TEXTURE_DOMAIN};
use bevy::render::render_resource::{TextureDimension,TextureFormat};
use nvf_assets::{NifMaterial,texture::TextureUsage};
use platinum_runtime::world_texture::{self,Descriptor,Format,Role,PreparedTexture};
const SLOTS:usize=8;
const ATTEMPTS:u64=64;
const MAX_PAYLOAD:usize=1024*1024;
const BUDGET_BYTES:usize=18*1024*1024;
const TEXTURE_SLOTS:usize=8;
const TEXTURE_ATTEMPTS:u64=64;
const MATERIAL_LIMIT:usize=32;
const MATERIAL_SCAN_LIMIT:usize=4096;
const EVENT_LIMIT:usize=32768;
struct Held{
    id:AssetId<Mesh>,payload:PreparedMesh,added:bool,bound:Option<(AssetKey,WorkTicket)>,
}
struct HeldTexture{id:AssetId<Image>,payload:PreparedTexture,key:AssetKey,added:bool,matched:bool}
struct Store{
    textures:Vec<HeldTexture>,image_cursor:MessageCursor<AssetEvent<Image>>,
    texture_attempts:u64,texture_packed:u64,texture_excluded:u64,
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
    let mut textures=Vec::new();if textures.try_reserve_exact(TEXTURE_SLOTS).is_err(){return;}
    STORE.with(|s|*s.borrow_mut()=Some(Store{textures,image_cursor:MessageCursor::default(),texture_attempts:0,texture_packed:0,texture_excluded:0,uploads,budget,entries,cursor:MessageCursor::default(),attempts:0,packed:0,excluded:0,invalidated:0,resets:0,gaps:0,pack_us:0,stopped:false}));
    if !nvf_assets::model::geometry::install_platinum_published_observer(observe){
        STORE.with(|s|*s.borrow_mut()=None);return;
    }
    if !nvf_assets::texture::install_platinum_image_observer(observe_image){STORE.with(|s|*s.borrow_mut()=None);return;}
    crate::ios_platform::append_diagnostics(format!("Platinum published asset capture enabled texture_slots={TEXTURE_SLOTS} slots={SLOTS} attempts={ATTEMPTS} budget={BUDGET_BYTES} native_gpu_upload_diagnostic=true legacy_renderer=true\n"));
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
fn observe_image(id:AssetId<Image>,image:&Image,usage:TextureUsage){
    STORE.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{return;};
        if s.stopped{return;}
        if let Some(i)=s.textures.iter().position(|e|e.id==id){let e=s.textures.swap_remove(i);s.uploads.invalidate(e.key);return;}
        if s.textures.len()>=TEXTURE_SLOTS||s.texture_attempts>=TEXTURE_ATTEMPTS{return;}
        s.texture_attempts+=1;
        let key=AssetKey{key:TEXTURE_DOMAIN|s.texture_attempts,revision:1};
        let prepared=(||{
            let td=&image.texture_descriptor;
            if td.dimension!=TextureDimension::D2||td.size.depth_or_array_layers!=1||td.sample_count!=1{return None;}
            let format=match td.format{TextureFormat::Rgba8Unorm=>Format::Rgba8,TextureFormat::Rgba8UnormSrgb=>Format::Rgba8Srgb,_=>return None};
            let role=match usage{TextureUsage::Color=>Role::Color,TextureUsage::Normal|TextureUsage::NormalTwoChannel=>Role::Normal,_=>return None};
            let desc=Descriptor{key,width:td.size.width,height:td.size.height,mip_count:u8::try_from(td.mipmap_level_count).ok()?,format,role};
            world_texture::prepare(&s.budget,desc,image.data.as_deref()?,MAX_PAYLOAD,|_|true).ok()
        })();
        if let Some(payload)=prepared{s.textures.push(HeldTexture{id,payload,key,added:false,matched:false});s.texture_packed+=1;}
        else{s.texture_excluded+=1;}
    });
}
pub(crate) fn events(runtime:&Runtime,messages:&Messages<AssetEvent<Mesh>>,images:&Messages<AssetEvent<Image>>,materials:&Messages<AssetEvent<NifMaterial>>,material_cursor:&mut MessageCursor<AssetEvent<NifMaterial>>){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if s.stopped{s.uploads.poll(runtime,|_|false);return;}
        if s.cursor.missed_messages(messages)!=0||s.cursor.len(messages)>EVENT_LIMIT
            ||s.image_cursor.missed_messages(images)!=0||s.image_cursor.len(images)>EVENT_LIMIT
            ||material_cursor.missed_messages(materials)!=0||material_cursor.len(materials)>EVENT_LIMIT{
            s.cursor.clear(messages);s.image_cursor.clear(images);material_cursor.clear(materials);
            s.entries.clear();s.textures.clear();s.uploads.reset();s.uploads.poll(runtime,|_|false);s.gaps+=1;s.stopped=true;return;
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
        for event in s.image_cursor.read(images){
            let (id,added)=match *event{
                AssetEvent::Added{id}=>(id,true),
                AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false),
            };
            if let Some(i)=s.textures.iter().position(|e|e.id==id){
                if added&&!s.textures[i].added{s.textures[i].added=true;}
                else{let e=s.textures.swap_remove(i);s.uploads.invalidate(e.key);}
            }
        }
        // Conservatively revoke texture dependencies on material mutation.
        // Current committed materials will rebind on a later sampled scene.
        if material_cursor.read(materials).any(|e|!matches!(e,AssetEvent::Added{..})){
            for e in &mut s.textures{if e.matched{s.uploads.invalidate(e.key);e.matched=false;}}
        }
        material_cursor.clear(materials);
        let entries=&s.entries;let textures=&s.textures;
        s.uploads.poll(runtime,|k|entries.iter().any(|e|e.bound.is_some_and(|(v,t)|v==k&&runtime.accepts(t)))||textures.iter().any(|e|e.matched&&e.key==k));
    });
}
pub(crate) fn reset(){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        // Revoke every scene binding and GPU allocation at reset. Immutable
        // publication bytes may remain unbound; the uninterrupted event cursors
        // still revoke stale CPU content, and the next scene must re-admit IDs.
        for e in &mut s.entries{e.bound=None;}
        for e in &mut s.textures{e.matched=false;}
        s.uploads.reset();s.resets+=1;
    });
}
fn identity(id:AssetId<Mesh>)->AssetIdentity{
    match id{
        AssetId::Index{index,..}=>AssetIdentity{namespace:1,bits:u128::from(index.to_bits())},
        AssetId::Uuid{uuid}=>AssetIdentity{namespace:2,bits:uuid.as_u128()},
    }
}
pub(crate) fn match_scene(runtime:&Runtime,assets:&AssetChanges,rows:&[Record],meshes:&Assets<Mesh>,materials:&Assets<NifMaterial>,images:&Assets<Image>,camera:platinum_runtime::scene::Camera){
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
            let Some(k)=current.filter(|k|k.revision==1&&k.key<TEXTURE_DOMAIN)else{return true;};
            let n=rows.iter().filter(|r|r.mesh==Some(k)&&r.presence.logical_visible).count();
            if n==0{if let Some((k,_))=e.bound.take(){uploads.invalidate(k);}return true;}
            e.bound=Some((k,ticket));matched+=1;instances+=n;bytes+=e.payload.bytes().len();true
        });
        s.invalidated=s.invalidated.saturating_add(revoked);
        // Bounded dependency census over the committed scene, never per frame.
        let mut material_keys=[None;MATERIAL_LIMIT];let mut count=0;
        for row in rows{
            if !row.presence.logical_visible||!s.entries.iter().any(|e|e.bound.is_some_and(|(k,_)|row.mesh==Some(k))){continue;}
            let Some(k)=row.material else{continue;};
            if count<MATERIAL_LIMIT&&!material_keys[..count].contains(&Some(k)){material_keys[count]=Some(k);count+=1;}
        }
        let mut wanted=[None;TEXTURE_SLOTS];let mut n=0usize;
        let mut diffuse=[None;MATERIAL_LIMIT];let mut diffuse_count=0usize;
        if count!=0{
            for (id,mat) in materials.iter().take(MATERIAL_SCAN_LIMIT){
                if n==TEXTURE_SLOTS{break;}
                if !matches!(mat.base.alpha_mode,AlphaMode::Opaque|AlphaMode::Mask(_)){continue;}
                let mid=match id{AssetId::Index{index,..}=>AssetIdentity{namespace:3,bits:u128::from(index.to_bits())},AssetId::Uuid{uuid}=>AssetIdentity{namespace:4,bits:uuid.as_u128()}};
                let Some(k)=assets.key(mid)else{continue;};
                if !material_keys[..count].contains(&Some(k)){continue;}
                let cutoff=match mat.base.alpha_mode{AlphaMode::Opaque=>Some(0.),AlphaMode::Mask(v) if (0.0..=1.0).contains(&v)=>Some(v),_=>None};
                if let (Some(h),Some(cut))=(&mat.base.base_color_texture,cutoff){if diffuse_count<MATERIAL_LIMIT{diffuse[diffuse_count]=Some((k,h.id(),cut));diffuse_count+=1;}}
                for h in [&mat.base.base_color_texture,&mat.base.normal_map_texture].into_iter().flatten(){
                    let id=h.id();
                    if n<TEXTURE_SLOTS&&s.textures.iter().any(|e|e.id==id)&&!wanted[..n].contains(&Some(id)){wanted[n]=Some(id);n+=1;}
                }
            }
        }
        let uploads=&mut s.uploads;
        s.textures.retain_mut(|e|{
            if images.get(e.id).is_none(){uploads.invalidate(e.key);return false;}
            let live=e.added&&wanted[..n].contains(&Some(e.id));
            if e.matched&&!live{uploads.invalidate(e.key);}
            e.matched=live;true
        });
        let texture_matches=s.textures.iter().filter(|e|e.matched).count();
        // Prioritize one texture and then matched meshes; never claim drawable.
        if let Some(e)=s.textures.iter().find(|e|e.matched&&e.payload.layout().desc.role==Role::Color).or_else(||s.textures.iter().find(|e|e.matched)){s.uploads.texture(runtime,ticket,e.key,&e.payload);}
        for e in &s.entries{if let Some((k,t))=e.bound{s.uploads.mesh(runtime,t,k,e.payload.bytes());}}
        // Build one bounded instance batch using identical mesh and material
        // revisions. Do not combine different material variants or reorder
        // transparent draws. All bounds crossing the frustum remain candidates.
        let mut visible_candidates=0usize;let mut frustum_rejected=0usize;
        if let Some(frustum)=platinum_runtime::world_draw::Frustum::new(camera){
            use platinum_runtime::scene::VisualKind;
            // This pass visits at most the committed scene capacity. Only
            // retain 8 transforms for a selected exact mesh/material group.
            for row in rows{
                if !row.presence.logical_visible||row.kind!=VisualKind::Static||!s.entries.iter().any(|e|e.bound.is_some_and(|(k,_)|row.mesh==Some(k))){continue;}
                if frustum.intersects(row.bounds){visible_candidates+=1;}else{frustum_rejected+=1;}
            }
            let mut groups=0;
            // At most 8 distinct candidate pairs tried, deterministic row order.
            let mut tried=[None;8];
            for row in rows{
                if !row.presence.logical_visible||row.kind!=VisualKind::Static||!frustum.intersects(row.bounds){continue;}
                let Some(e)=s.entries.iter().find(|e|e.bound.is_some_and(|(k,_)|row.mesh==Some(k)))else{continue;};
                let Some((k,t))=e.bound else{continue;};
                let pair=(k,row.material);
                if tried[..groups].contains(&Some(pair)){continue;}
                if groups==tried.len(){break;}
                tried[groups]=Some(pair);groups+=1;
                let mut matrices=[[[0f32;4];4];8];let mut count=0;
                for instance in rows{
                    if instance.mesh!=Some(k)||instance.material!=row.material||instance.kind!=VisualKind::Static||!instance.presence.logical_visible||!frustum.intersects(instance.bounds){continue;}
                    if let Some(matrix)=platinum_runtime::world_draw::clip_rows(camera,instance.transform){
                        matrices[count]=matrix;count+=1;if count==matrices.len(){break;}
                    }
                }
                let texture=diffuse[..diffuse_count].iter().flatten().find(|(m,_,_)|row.material==Some(*m)).and_then(|(_,id,cut)|s.textures.iter().find(|x|x.matched&&x.id==*id&&x.payload.layout().desc.role==Role::Color).map(|x|(x.key,*cut)));
                if s.uploads.draw(runtime,t,k,texture,e.payload.layout(),&matrices[..count]){break;}
            }
        }
        crate::ios_platform::append_diagnostics(format!("Platinum published assets attempts={} packed={} excluded={} retained={} pending_added={pending} matched_meshes={matched} visible_instances={instances} matched_bytes={bytes} managed_bytes={} peak_bytes={} invalidated={} resets={} event_gaps={} stopped={} pack_total_us={} textures_attempted={} textures_packed={} textures_excluded={} texture_matches={texture_matches} frustum_candidates={visible_candidates} frustum_rejected={frustum_rejected} {} native_gpu_upload_diagnostic=true legacy_renderer=true\n",
            s.attempts,s.packed,s.excluded,s.entries.len(),s.budget.snapshot().current,s.budget.snapshot().peak,s.invalidated,s.resets,s.gaps,s.stopped,s.pack_us,s.texture_attempts,s.texture_packed,s.texture_excluded,s.uploads.report()));
    });
}
