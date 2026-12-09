//! Opt-in, bounded owner-side capture at actual model mesh publication.
//! Exact Bevy AssetId, observed Added event, and committed scene key required.
//! No render takeover or persistent disk export. Bounded diagnostic GPU uploads. Provisional
//! payload key is never authoritative; binding is separate and revoked on gaps.
use bevy::{prelude::*,asset::{AssetId,AssetEvent},ecs::message::{MessageCursor,Messages},mesh::{Indices,PrimitiveTopology,VertexAttributeValues}};
use platinum_runtime::{Runtime,WorkTicket,memory::{Budget,Limits,CLASS_COUNT,Class,typed::Scratch},scene::{AssetKey,Record,asset_changes::AssetChanges,legacy::AssetIdentity},world_asset::{self,PreparedMesh,StaticTriangles}};
use std::{cell::RefCell,time::Instant};
use bevy::tasks::{Task,futures::check_ready};
use crate::platinum_game_metal::{Uploads,DrawGroup,TEXTURE_DOMAIN};
use bevy::render::render_resource::{TextureDimension,TextureFormat};
use nvf_assets::{GameData,NifMaterial,model::ModelCache,texture::{TextureCache,TextureUsage}};
use std::hash::{Hash,Hasher};
use platinum_runtime::memory::Reservation;
use platinum_runtime::world_texture::{self,Descriptor,Format,Role,PreparedTexture};
// Bounded publication pool, independent of active GPU working set.
const SLOTS:usize=24;
const WORKING_SET:usize=8;
const INITIAL_CREDITS:u8=16;
const INITIAL_MESH_CREDITS:u8=32;
const INITIAL_PRIORITY_CREDITS:u8=32;
const MESH_RETAIN_LIMIT:usize=8*1024*1024;
const PUBLICATION_CREDITS:u8=4;
const RETRY_SAMPLES:u64=8;
use platinum_runtime::streaming::{Credits,RetryWindow,Nearest,PublicationBatch};
use std::sync::{Mutex,atomic::{AtomicBool,AtomicU64,Ordering}};
const HANDOFF_SLOTS:usize=64;
type MeshBatch=PublicationBatch<AssetId<Mesh>,Option<AssetId<Image>>,HANDOFF_SLOTS>;
type ColorBatch=PublicationBatch<AssetId<Image>,(),HANDOFF_SLOTS>;
static MESH_HANDOFF:Mutex<MeshBatch>=Mutex::new(MeshBatch::new());
static COLOR_HANDOFF:Mutex<ColorBatch>=Mutex::new(ColorBatch::new());
type NormalBatch=PublicationBatch<AssetId<Image>,TextureUsage,32>;
static NORMAL_HANDOFF:Mutex<NormalBatch>=Mutex::new(NormalBatch::new());
fn handoff_normal(id:AssetId<Image>,usage:TextureUsage){
    if !HANDOFF_ENABLED.load(Ordering::Acquire){return;}
    if !NORMAL_HANDOFF.try_lock().is_ok_and(|mut q|q.push(id,usage)){HANDOFF_DROPS.fetch_add(1,Ordering::Relaxed);}
}
fn take_normal_handoff()->NormalBatch{
    NORMAL_HANDOFF.try_lock().map(|mut q|std::mem::replace(&mut *q,NormalBatch::new())).unwrap_or_else(|_|NormalBatch::new())
}
static HANDOFF_ENABLED:AtomicBool=AtomicBool::new(false);
static HANDOFF_DROPS:AtomicU64=AtomicU64::new(0);
fn handoff_mesh(id:AssetId<Mesh>,diffuse:Option<AssetId<Image>>){
    if !HANDOFF_ENABLED.load(Ordering::Acquire){return;}
    if !MESH_HANDOFF.try_lock().is_ok_and(|mut q|q.push(id,diffuse)){HANDOFF_DROPS.fetch_add(1,Ordering::Relaxed);}
}
fn handoff_color(id:AssetId<Image>){
    if !HANDOFF_ENABLED.load(Ordering::Acquire){return;}
    if !COLOR_HANDOFF.try_lock().is_ok_and(|mut q|q.push(id,())){HANDOFF_DROPS.fetch_add(1,Ordering::Relaxed);}
}
fn take_handoffs()->(MeshBatch,ColorBatch){
    // Never hold either lock while processing asset events or allocating.
    let meshes=MESH_HANDOFF.try_lock().map(|mut q|std::mem::replace(&mut *q,MeshBatch::new())).unwrap_or_else(|_|MeshBatch::new());
    let colors=COLOR_HANDOFF.try_lock().map(|mut q|std::mem::replace(&mut *q,ColorBatch::new())).unwrap_or_else(|_|ColorBatch::new());
    (meshes,colors)
}
static OFF_OWNER_MESH:AtomicU64=AtomicU64::new(0);
static OFF_OWNER_COLOR:AtomicU64=AtomicU64::new(0);
const MAX_PAYLOAD:usize=1024*1024;
const BUDGET_BYTES:usize=18*1024*1024;
// Keep the same 18 MiB byte ceiling; additional metadata slots permit small
// diffuse textures to survive until exact mesh/material admission.
const TEXTURE_SLOTS:usize=24;
const GENERIC_TEXTURE_SLOTS:usize=8;
const COLOR_PROOFS:usize=96;
const COLOR_REQUESTS:usize=16;
const COLOR_RECOVERY_CHARGE:usize=6*1024*1024;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct ColorProof{ id:AssetId<Image>,width:u32,height:u32,mips:u32,format:TextureFormat,bytes:usize,digest:u64,added:bool }
fn color_digest(bytes:&[u8])->u64{let mut h=std::collections::hash_map::DefaultHasher::new();bytes.hash(&mut h);h.finish()}
impl ColorProof{
    fn of(id:AssetId<Image>,image:&Image,added:bool)->Option<Self>{
        let td=&image.texture_descriptor;
        let bytes=image.data.as_deref()?;
        if bytes.is_empty()||bytes.len()>MAX_PAYLOAD||td.dimension!=TextureDimension::D2||td.size.depth_or_array_layers!=1||td.sample_count!=1||!image_format(td.format)?.srgb(){return None;}
        Some(Self{id,width:td.size.width,height:td.size.height,mips:td.mip_level_count,format:td.format,bytes:bytes.len(),digest:color_digest(bytes),added})
    }
    fn descriptor_matches(&self,image:&Image)->bool{
        let td=&image.texture_descriptor;td.dimension==TextureDimension::D2&&td.size.depth_or_array_layers==1&&td.sample_count==1&&td.size.width==self.width&&td.size.height==self.height&&td.mip_level_count==self.mips&&td.format==self.format
    }
    fn matches(&self,image:&Image)->bool{self.descriptor_matches(image)&&image.data.as_deref().is_some_and(|b|b.len()==self.bytes&&color_digest(b)==self.digest)}
}
// Reservation follows worker output; field order drops bytes before charge.
struct ColorResult{image:Option<Image>,_charge:Reservation}
struct ColorJob{proof:ColorProof,ticket:WorkTicket,valid:bool,task:Task<ColorResult>}

const MESH_PROOFS:usize=96;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct MeshProof{id:AssetId<Mesh>,digest:u64,added:bool}
fn mesh_digest(mesh:&Mesh)->Option<u64>{
    if mesh.try_attributes().is_err()||mesh.primitive_topology()!=PrimitiveTopology::TriangleList||
        mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_INDEX).ok().flatten().is_some()||
        mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_WEIGHT).ok().flatten().is_some(){return None;}
    let VertexAttributeValues::Float32x3(pos)=mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten()?else{return None;};
    let indices=mesh.try_indices_option().ok().flatten()?;
    if pos.is_empty()||indices.len()==0||pos.len().checked_mul(world_asset::VERTEX_STRIDE)?.checked_add(indices.len().checked_mul(4)?)?>MAX_PAYLOAD{return None;}
    let mut h=std::collections::hash_map::DefaultHasher::new();
    fn feed<const N:usize>(h:&mut impl Hasher,v:&[[f32;N]]){v.len().hash(h);for a in v{for x in a{x.to_bits().hash(h);}}}
    feed(&mut h,pos);
    macro_rules! attr {($key:expr,$kind:ident)=>{match mesh.try_attribute_option($key).ok()?{
        Some(VertexAttributeValues::$kind(v)) if v.len()==pos.len()=>{1u8.hash(&mut h);feed(&mut h,v);},
        None=>0u8.hash(&mut h),_=>return None,
    }}}
    attr!(Mesh::ATTRIBUTE_NORMAL,Float32x3);
    attr!(Mesh::ATTRIBUTE_TANGENT,Float32x4);
    attr!(Mesh::ATTRIBUTE_UV_0,Float32x2);
    attr!(Mesh::ATTRIBUTE_COLOR,Float32x4);
    indices.len().hash(&mut h);
    match indices{Indices::U16(v)=>for &i in v{u32::from(i).hash(&mut h);},Indices::U32(v)=>for &i in v{i.hash(&mut h);}}
    Some(h.finish())
}
fn checked_cpu_mesh<'a>(cache:&'a ModelCache,id:AssetId<Mesh>,proof:MeshProof)->Option<&'a Mesh>{
    if !proof.added||proof.id!=id{return None;}
    let mesh=cache.platinum_cpu_mesh(id)?;
    (mesh_digest(mesh)==Some(proof.digest)).then_some(mesh)
}
pub(crate) fn has_mesh_proof(id:AssetId<Mesh>)->bool{
    STORE.with(|slot|slot.try_borrow().ok().is_some_and(|state|state.as_ref().is_some_and(|s|!s.stopped&&s.mesh_proofs.iter().flatten().any(|p|p.id==id&&p.added))))
}
pub(crate) fn verified_cpu_mesh<'a>(cache:&'a ModelCache,id:AssetId<Mesh>)->Option<&'a Mesh>{
    let proof=STORE.with(|slot|{let state=slot.try_borrow().ok()?;let s=state.as_ref()?;if s.stopped{return None;}s.mesh_proofs.iter().flatten().find(|p|p.id==id&&p.added).copied()})?;
    checked_cpu_mesh(cache,id,proof)
}
const MATERIAL_LIMIT:usize=32;
const RESIDENT_ROWS:usize=64;
use platinum_runtime::material_reference as pm;
type Surface=(AssetKey,Option<AssetId<Image>>,[f32;4],f32,Option<pm::MaterialUniform>);
// Preserve source settings; unsupported requirements are not equivalent to
// absent maps. No new draw is admitted by this metadata-only bridge.
fn phase4_material(mat:&NifMaterial,base:[f32;4],cutoff:f32)->Option<pm::MaterialUniform>{
    let b=&mat.base;let x=&mat.extension;
    let mut flags=0u32;let mut needs=0u32;
    if b.base_color_texture.is_some(){flags|=pm::DIFFUSE;}
    if matches!(b.alpha_mode,AlphaMode::Mask(_)){flags|=pm::MASK;if !x.hard_edges{needs|=pm::SOFT_MASK;}}
    if b.unlit{flags|=pm::UNLIT;}if b.fog_enabled{flags|=pm::FOG;}if b.double_sided{flags|=pm::DOUBLE_SIDED;}
    if b.flip_normal_map_y{flags|=pm::FLIP_NORMAL_Y;}if x.hard_edges{flags|=pm::HARD_EDGES;}if x.shade_light{flags|=pm::SHADE_LIGHT;}
    if b.normal_map_texture.is_some(){needs|=pm::NORMAL_MAP;}
    if b.emissive_texture.is_some()||[b.emissive.red,b.emissive.green,b.emissive.blue].iter().any(|&v|v!=0.){needs|=pm::EMISSIVE;}
    if b.metallic_roughness_texture.is_some()||b.occlusion_texture.is_some()||b.depth_map.is_some()||b.specular_tint_texture.is_some()||b.specular_texture.as_ref().is_some_and(|h|b.normal_map_texture.as_ref().is_none_or(|n|n.id()!=h.id())){needs|=pm::PBR_MAPS;}
    if b.base_color_texture.is_some()&&!matches!(b.base_color_channel,bevy::mesh::UvChannel::Uv0){needs|=pm::SECOND_UV;}
    if x.emissive_rule.z!=0.{needs|=pm::VERTEX_DISPLAY;}
    if b.diffuse_transmission!=0.||b.specular_transmission!=0.{needs|=pm::TRANSMISSION;}
    if b.clearcoat!=0.||b.anisotropy_strength!=0.||b.metallic!=0.{needs|=pm::PBR_FEATURES;}
    if x.refract||x.decal||x.first_person||x.pipboy_screen||x.holes_texture.is_some()||x.holes.x>=0.||x.facegen_offset.is_some()||
        x.terrain_repeat!=0.||x.anti_tiling||x.env_cube.is_some()||x.env_mask.is_some()||x.env.x!=0.||x.skin||x.foliage||x.eye||x.hair||
        x.outfit_kind!=0.||x.skin_body||x.height_overlay||x.emissive_rule.w!=0.||x.soft.x!=0.||x.falloff.z!=1.||x.falloff.w!=1.||
        x.alpha_cut!=0.||b.depth_bias!=0.{needs|=pm::SPECIAL;}
    let uv=b.uv_transform;
    let cull=match b.cull_mode{None=>0,Some(bevy::render::render_resource::Face::Front)=>1,Some(bevy::render::render_resource::Face::Back)=>2};
    let m=pm::MaterialUniform{
        base,emissive:[b.emissive.red,b.emissive.green,b.emissive.blue,b.emissive.alpha],
        parameters:[cutoff,b.perceptual_roughness,b.metallic,b.reflectance],
        uv_rows:[[uv.matrix2.x_axis.x,uv.matrix2.y_axis.x,uv.translation.x,0.],[uv.matrix2.x_axis.y,uv.matrix2.y_axis.y,uv.translation.y,0.]],
        emissive_rule:x.emissive_rule.to_array(),flags:[flags,needs,cull,0],
    };
    m.valid().then_some(m)
}
// Exact source bindings from the already audited scene, not global asset-store prefixes.
#[derive(Clone,Copy)]
pub(crate) struct SourceBinding{pub mesh:AssetId<Mesh>,pub mesh_key:AssetKey,pub material:AssetId<NifMaterial>,pub material_key:AssetKey}
const EVENT_LIMIT:usize=32768;
struct Held{
    id:AssetId<Mesh>,payload:PreparedMesh,added:bool,bound:Option<(AssetKey,WorkTicket)>,replaceable:bool,
}
struct HeldTexture{id:AssetId<Image>,payload:PreparedTexture,key:AssetKey,added:bool,allow_added:bool,priority:bool,matched:bool,replaceable:bool}
// CPU normal retention is separate from diffuse slots and shares the
// existing 18 MiB ledger. Never evict drawable color/mesh data for normals.
const NORMAL_SLOTS:usize=4;
const NORMAL_RETAIN_LIMIT:usize=2*1024*1024;
struct HeldNormal{id:AssetId<Image>,payload:PreparedTexture,added:bool}
// Exact explicit DDS sampler subset. Code 0 is reserved for an absent map.
// Codes 1..64 encode U/V repeat bits and requested 1..16 anisotropy.
fn phase4_sampler_code(s:&bevy::image::ImageSampler)->Option<u32>{
    use bevy::image::{ImageAddressMode as A,ImageFilterMode as F,ImageSampler as S};
    let S::Descriptor(d)=s else{return None;};
    if d.mag_filter!=F::Linear||d.min_filter!=F::Linear||d.mipmap_filter!=F::Linear||
        d.address_mode_w!=A::ClampToEdge||d.lod_min_clamp!=0.||d.lod_max_clamp!=32.||
        d.compare.is_some()||d.border_color.is_some()||!(1..=16).contains(&d.anisotropy_clamp){return None;}
    let address=|a:&A|match a{A::ClampToEdge=>Some(0u32),A::Repeat=>Some(1u32),_=>None};
    Some(1+4*(u32::from(d.anisotropy_clamp)-1)+address(&d.address_mode_u)?+2*address(&d.address_mode_v)?)
}
#[cfg(test)]
mod phase4_sampler_tests{
    use super::phase4_sampler_code;
    use bevy::image::{ImageAddressMode as A,ImageFilterMode as F,ImageSampler as S,ImageSamplerDescriptor as D};
    #[test]
    fn dds_sampler_codes_and_rejections(){
        let mut d=D{address_mode_u:A::Repeat,address_mode_v:A::Repeat,mag_filter:F::Linear,min_filter:F::Linear,mipmap_filter:F::Linear,anisotropy_clamp:1,..D::linear()};
        assert_eq!(phase4_sampler_code(&S::Descriptor(d.clone())),Some(4));
        d.anisotropy_clamp=16;assert_eq!(phase4_sampler_code(&S::Descriptor(d.clone())),Some(64));
        d.address_mode_v=A::ClampToEdge;assert_eq!(phase4_sampler_code(&S::Descriptor(d.clone())),Some(62));
        d.mag_filter=F::Nearest;assert_eq!(phase4_sampler_code(&S::Descriptor(d.clone())),None);
        d.mag_filter=F::Linear;d.lod_max_clamp=4.;assert_eq!(phase4_sampler_code(&S::Descriptor(d)),None);
        assert_eq!(phase4_sampler_code(&S::Default),None);
    }
}
fn normal_usage(image:&Image)->Option<TextureUsage>{
    let role=world_texture::normal_role(image_format(image.texture_descriptor.format)?)?;
    Some(match role{Role::Normal=>TextureUsage::Normal,Role::NormalTwoChannel=>TextureUsage::NormalTwoChannel,_=>return None})
}
fn normal_descriptor_matches(e:&HeldNormal,image:&Image)->bool{
    let d=e.payload.layout().desc;let td=&image.texture_descriptor;
    td.dimension==TextureDimension::D2&&td.sample_count==1&&td.size.depth_or_array_layers==1&&
        td.size.width==d.width&&td.size.height==d.height&&td.mip_level_count==u32::from(d.mip_count)&&
        image_format(td.format)==Some(d.format)
}
#[derive(Clone,Copy)]
struct NormalNeed{material:AssetKey,image:AssetId<Image>,mask:bool}

struct MeshJob{id:AssetId<Mesh>,key:AssetKey,ticket:WorkTicket,valid:bool,task:Task<(Option<PreparedMesh>,u64)>}
struct Store{
    resident_rows:[Option<Record>;RESIDENT_ROWS],resident_surface:[Option<Surface>;MATERIAL_LIMIT],resident_groups:Vec<DrawGroup>,
    material_ids:[Option<AssetId<NifMaterial>>;MATERIAL_LIMIT],material_revocations:u64,unrelated_material_events:u64,
    textures:Vec<HeldTexture>,image_cursor:MessageCursor<AssetEvent<Image>>,
    normals:Vec<HeldNormal>,normal_wanted:[Option<AssetId<Image>>;NORMAL_SLOTS],normal_active:Option<AssetKey>,normal_credits:Credits,normal_retry:RetryWindow<AssetId<Image>,16>,normal_stats:[u64;5],
    color_proofs:[Option<ColorProof>;COLOR_PROOFS],proof_next:usize,proof_credits:Credits,color_requests:[Option<AssetId<Image>>;COLOR_REQUESTS],color_job:Option<ColorJob>,color_retry:RetryWindow<AssetId<Image>,32>,color_recovery:[u64;4],
    texture_attempts:u64,texture_packed:u64,texture_excluded:u64,priority_requests:u64,priority_packed:u64,priority_hits:u64,priority_credits:Credits,
    uploads:Uploads,
    budget:Budget,entries:Vec<Held>,cursor:MessageCursor<AssetEvent<Mesh>>,
    mesh_proofs:[Option<MeshProof>;MESH_PROOFS],mesh_proof_next:usize,mesh_proof_credits:Credits,cpu_copy_attempts:u64,cpu_copy_snapshots:u64,
    attempts:u64,packed:u64,excluded:u64,invalidated:u64,resets:u64,gaps:u64,pack_us:u64,
    mesh_job:Option<MeshJob>,mesh_ready:Option<(AssetId<Mesh>,AssetKey,WorkTicket,PreparedMesh)>,worker_submitted:u64,worker_finished:u64,worker_stale:u64,worker_failed:u64,worker_us:u64,snapshot_us:u64,snapshot_reject:[u64;6],handoff_mesh_added:u64,handoff_color_added:u64,handoff_mesh_packed:u64,handoff_color_packed:u64,
    sample:u64,publication_mesh:Credits,publication_texture:Credits,mesh_retry:RetryWindow<AssetKey,32>,texture_retry:RetryWindow<AssetId<Image>,32>,publication_evictions:u64,
    stopped:bool,rolling_mesh_attempts:u64,rolling_mesh_packed:u64,rolling_texture_attempts:u64,rolling_texture_packed:u64,
}
thread_local!{static STORE:RefCell<Option<Store>>=const{RefCell::new(None)};}
pub(crate) fn install(){
    let Ok(budget)=Budget::new(Limits{total:BUDGET_BYTES,classes:[BUDGET_BYTES;CLASS_COUNT]})else{return;};
    let mut entries=Vec::new();if entries.try_reserve_exact(SLOTS).is_err(){return;}
    let Some(uploads)=Uploads::new("objects")else{return;};
    let mut textures=Vec::new();if textures.try_reserve_exact(TEXTURE_SLOTS).is_err(){return;}
    let mut normals=Vec::new();if normals.try_reserve_exact(NORMAL_SLOTS).is_err(){return;}
    let mut resident_groups=Vec::new();if resident_groups.try_reserve_exact(8).is_err(){return;}
    STORE.with(|s|*s.borrow_mut()=Some(Store{resident_rows:[None;RESIDENT_ROWS],resident_surface:[None;MATERIAL_LIMIT],resident_groups,material_ids:[None;MATERIAL_LIMIT],material_revocations:0,unrelated_material_events:0,textures,image_cursor:MessageCursor::default(),normals,normal_wanted:[None;NORMAL_SLOTS],normal_active:None,normal_credits:Credits::new(4),normal_retry:RetryWindow::new(),normal_stats:[0;5],color_proofs:[None;COLOR_PROOFS],proof_next:0,proof_credits:Credits::new(32),color_requests:[None;COLOR_REQUESTS],color_job:None,color_retry:RetryWindow::new(),color_recovery:[0;4],texture_attempts:0,texture_packed:0,texture_excluded:0,priority_requests:0,priority_packed:0,priority_hits:0,priority_credits:Credits::new(INITIAL_PRIORITY_CREDITS),uploads,budget,entries,cursor:MessageCursor::default(),mesh_proofs:[None;MESH_PROOFS],mesh_proof_next:0,mesh_proof_credits:Credits::new(32),cpu_copy_attempts:0,cpu_copy_snapshots:0,attempts:0,packed:0,excluded:0,invalidated:0,resets:0,gaps:0,pack_us:0,mesh_job:None,mesh_ready:None,worker_submitted:0,worker_finished:0,worker_stale:0,worker_failed:0,worker_us:0,snapshot_us:0,snapshot_reject:[0;6],handoff_mesh_added:0,handoff_color_added:0,handoff_mesh_packed:0,handoff_color_packed:0,sample:0,publication_mesh:Credits::new(INITIAL_MESH_CREDITS),publication_texture:Credits::new(INITIAL_CREDITS),mesh_retry:RetryWindow::new(),texture_retry:RetryWindow::new(),publication_evictions:0,stopped:false,rolling_mesh_attempts:0,rolling_mesh_packed:0,rolling_texture_attempts:0,rolling_texture_packed:0}));
    if !nvf_assets::model::geometry::install_platinum_published_observer(observe){
        STORE.with(|s|*s.borrow_mut()=None);return;
    }
    if !nvf_assets::texture::install_platinum_image_observer(observe_image){STORE.with(|s|*s.borrow_mut()=None);return;}
    HANDOFF_ENABLED.store(true,Ordering::Release);
    crate::ios_platform::append_diagnostics(format!("Platinum published asset capture enabled texture_slots={TEXTURE_SLOTS} slots={SLOTS} working_set={WORKING_SET} initial_mesh_credits={INITIAL_MESH_CREDITS} initial_credits={INITIAL_CREDITS} publication_credits={PUBLICATION_CREDITS} budget={BUDGET_BYTES} native_gpu_upload_diagnostic=true legacy_renderer=true\n"));
}
fn observe(id:AssetId<Mesh>,mesh:&Mesh,diffuse:Option<(AssetId<Image>,&Image)>){
    STORE.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};
        let Some(s)=state.as_mut()else{
            OFF_OWNER_MESH.fetch_add(1,Ordering::Relaxed);
            handoff_mesh(id,diffuse.map(|(id,_)|id));return;
        };
        s.capture_mesh(id,mesh,diffuse,false);
    });
}
impl Store{
    fn capture_mesh(&mut self,id:AssetId<Mesh>,mesh:&Mesh,diffuse:Option<(AssetId<Image>,&Image)>,added:bool){
        if self.stopped{return;}
        self.revoke_mesh_job(id);
        self.note_mesh_proof(id,mesh,added);
        if let Some(i)=self.entries.iter().position(|e|e.id==id){
            // An owner handoff follows event validation; no need to replace
            // an already retained current copy. Direct publication revokes.
            if added{return;}
            let e=self.entries.swap_remove(i);if let Some((k,_))=e.bound{self.uploads.invalidate(k);}self.invalidated+=1;return;
        }
        let victim=if self.entries.len()>=SLOTS{self.entries.iter().position(|e|e.replaceable&&e.added)}else{None};
        if self.entries.len()>=SLOTS&&victim.is_none(){return;}
        if !self.publication_mesh.take()||self.attempts>=TEXTURE_DOMAIN-1{return;}
        self.attempts+=1;let start=Instant::now();
        let payload=pack(&self.budget,mesh,self.attempts);
        self.pack_us=self.pack_us.saturating_add(start.elapsed().as_micros().min(u64::MAX as u128)as u64);
        if let Some(payload)=payload{
            if !self.make_mesh_room(&payload){self.excluded+=1;return;}
            self.entries.push(Held{id,payload,added,bound:None,replaceable:false});self.packed+=1;
            if let Some((id,image))=diffuse{self.priority_color(id,image);}
        }else{self.excluded+=1;}
    }
}
fn pack(b:&Budget,mesh:&Mesh,serial:u64)->Option<PreparedMesh>{
    if mesh.try_attributes().is_err()||mesh.primitive_topology()!=PrimitiveTopology::TriangleList{return None;}
    // The scene admission independently excludes skinned/morphing objects;
    // reject explicit joint attributes here too. No synthesized attributes.
    if mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_INDEX).ok().flatten().is_some()||mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_WEIGHT).ok().flatten().is_some(){return None;}
    let (Some(VertexAttributeValues::Float32x3(p)),
         Some(VertexAttributeValues::Float32x3(n)),
         Some(VertexAttributeValues::Float32x4(t)),
         Some(VertexAttributeValues::Float32x2(uv)),
         Some(VertexAttributeValues::Float32x4(c)))=(
        mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_NORMAL).ok().flatten(),
        mesh.try_attribute_option(Mesh::ATTRIBUTE_TANGENT).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR).ok().flatten())
    else{return None;};
    let raw=mesh.try_indices_option().ok().flatten()?;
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
// Distinguish extracted CPU assets from layout/attribute/budget rejection.
fn snapshot_mesh(b:&Budget,mesh:&Mesh,key:AssetKey)->Result<world_asset::StaticPreparation,usize>{
    if mesh.try_attributes().is_err(){return Err(0);}
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList||mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_INDEX).ok().flatten().is_some()||mesh.try_attribute_option(Mesh::ATTRIBUTE_JOINT_WEIGHT).ok().flatten().is_some(){return Err(1);}
    let (Some(VertexAttributeValues::Float32x3(p)),Some(VertexAttributeValues::Float32x3(n)),Some(VertexAttributeValues::Float32x4(t)),Some(VertexAttributeValues::Float32x2(uv)),Some(VertexAttributeValues::Float32x4(c)))=(
        mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_NORMAL).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_TANGENT).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR).ok().flatten())else{return Err(2);};
    let indices=match mesh.try_indices_option().ok().flatten().ok_or(3usize)?{Indices::U16(v)=>world_asset::SourceIndices::U16(v),Indices::U32(v)=>world_asset::SourceIndices::U32(v)};
    world_asset::StaticPreparation::snapshot(b,key,p,n,t,uv,c,indices,MAX_PAYLOAD).map_err(|e|match e{world_asset::Error::Memory(_)=>5, _=>4})
}
impl Store{
    fn note_mesh_proof(&mut self,id:AssetId<Mesh>,mesh:&Mesh,added:bool){
        if let Some(i)=self.mesh_proofs.iter().position(|p|p.is_some_and(|p|p.id==id)){
            if added&&self.mesh_proofs[i].is_some_and(|p|p.added){return;}
            self.mesh_proofs[i]=None;
            if added{return;}
        }
        if !self.mesh_proof_credits.take(){return;}
        let Some(digest)=mesh_digest(mesh)else{return;};
        self.mesh_proofs[self.mesh_proof_next]=Some(MeshProof{id,digest,added});
        self.mesh_proof_next=(self.mesh_proof_next+1)%MESH_PROOFS;
    }
    fn make_mesh_room(&mut self,payload:&PreparedMesh)->bool{
        let mut retained=self.entries.iter().map(|e|e.payload.reserved_bytes()).sum::<usize>();
        let mut count=self.entries.len();let mut victims=[false;SLOTS];
        for (i,e) in self.entries.iter().enumerate(){
            if count<SLOTS&&retained.saturating_add(payload.reserved_bytes())<=MESH_RETAIN_LIMIT{break;}
            if e.replaceable&&e.added{victims[i]=true;count-=1;retained=retained.saturating_sub(e.payload.reserved_bytes());}
        }
        if count>=SLOTS||retained.saturating_add(payload.reserved_bytes())>MESH_RETAIN_LIMIT{return false;}
        for i in (0..self.entries.len()).rev(){if victims[i]{let e=self.entries.swap_remove(i);if let Some((k,_))=e.bound{self.uploads.invalidate(k);}self.publication_evictions+=1;}}
        true
    }
    fn note_color_proof(&mut self,id:AssetId<Image>,image:&Image,added:bool){
        if let Some(i)=self.color_proofs.iter().position(|p|p.is_some_and(|p|p.id==id)){self.color_proofs[i]=None;if added{return;}}
        if !self.proof_credits.take(){return;}
        let Some(proof)=ColorProof::of(id,image,added)else{return;};
        self.color_proofs[self.proof_next]=Some(proof);self.proof_next=(self.proof_next+1)%COLOR_PROOFS;
    }
    fn request_color(&mut self,id:AssetId<Image>){
        if self.color_requests.contains(&Some(id))||!self.color_proofs.iter().flatten().any(|p|p.id==id&&p.added){return;}
        if let Some(slot)=self.color_requests.iter_mut().find(|v|v.is_none()){*slot=Some(id);}
    }
    fn poll_color(&mut self,r:&Runtime,images:&Assets<Image>){
        if let Some(j)=&mut self.color_job{if !r.accepts(j.ticket){j.valid=false;}}
        let Some(j)=&mut self.color_job else{return;};
        let Some(result)=check_ready(&mut j.task)else{return;};
        let Some(j)=self.color_job.take()else{return;};
        // Keep the result intact on every return: Image drops before its
        // reservation, even for stale or invalid worker completions.
        if !j.valid||self.stopped||!r.accepts(j.ticket)||!self.color_proofs.contains(&Some(j.proof))||!images.get(j.proof.id).is_some_and(|im|j.proof.descriptor_matches(im)&&im.data.is_none()){
            self.color_recovery[3]+=1;return;
        }
        let Some(image)=result.image.as_ref() else{self.color_recovery[2]+=1;return;};
        if self.textures.iter().any(|e|e.id==j.proof.id){self.color_recovery[3]+=1;return;}
        if !j.proof.matches(image){self.color_recovery[2]+=1;return;}
        let before=self.priority_packed;
        self.priority_color(j.proof.id,image);
        if let Some(e)=self.textures.iter_mut().find(|e|e.id==j.proof.id){e.allow_added=false;}
        if self.priority_packed>before{self.color_recovery[1]+=1;}else{self.color_recovery[2]+=1;}
        drop(result);
    }
    fn start_color(&mut self,r:&Runtime,ticket:WorkTicket,images:&Assets<Image>,cache:&TextureCache,data:&GameData){
        if self.color_job.is_some()||self.stopped||!r.accepts(ticket){return;}
        let mut lookups=0;
        for id in std::mem::replace(&mut self.color_requests,[None;COLOR_REQUESTS]).into_iter().flatten(){
            if self.textures.iter().any(|e|e.id==id)||!self.color_retry.allows(id,self.sample){continue;}
            let Some(proof)=self.color_proofs.iter().flatten().find(|p|p.id==id&&p.added).copied()else{continue;};
            if !images.get(id).is_some_and(|im|im.data.is_none()&&proof.descriptor_matches(im)){continue;}
            if lookups>=2{self.request_color(id);continue;}
            lookups+=1;self.color_retry.record(id,self.sample,RETRY_SAMPLES);
            let Some(path)=cache.platinum_color_path(id)else{continue;};
            let Ok(charge)=self.budget.reserve(Class::Streaming,COLOR_RECOVERY_CHARGE)else{continue;};
            let data=data.clone();
            let task=nvf_assets::read_pool::read_pool().spawn(async move{
                let image=nvf_assets::texture::platinum_recover_color(&data,&path,proof.width,proof.height,proof.mips,proof.format);
                ColorResult{image,_charge:charge}
            });
            self.color_job=Some(ColorJob{proof,ticket,valid:true,task});self.color_recovery[0]+=1;break;
        }
    }
    fn revoke_mesh_job(&mut self,id:AssetId<Mesh>){
        if let Some(j)=&mut self.mesh_job{if j.id==id{j.valid=false;}}
        if self.mesh_ready.as_ref().is_some_and(|j|j.0==id){self.mesh_ready=None;self.worker_stale+=1;}
    }
    fn revoke_all_jobs(&mut self){
        if let Some(j)=&mut self.mesh_job{j.valid=false;}
        if self.mesh_ready.take().is_some(){self.worker_stale+=1;}
    }
    // Poll each event frame, even when sampling paused. Never admit a
    // replacement while invalidated work still holds its reservation.
    fn poll_worker(&mut self,r:&Runtime){
        if let Some(j)=&mut self.mesh_job{if !r.accepts(j.ticket){j.valid=false;}}
        if self.mesh_ready.as_ref().is_some_and(|j|!r.accepts(j.2)){self.mesh_ready=None;self.worker_stale+=1;}
        let Some(j)=&mut self.mesh_job else{return;};
        let Some((result,us))=check_ready(&mut j.task)else{return;};
        let Some(j)=self.mesh_job.take()else{return;};self.worker_finished+=1;self.worker_us=self.worker_us.saturating_add(us);
        if !j.valid||self.stopped||!r.accepts(j.ticket){self.worker_stale+=1;return;}
        if let Some(payload)=result{self.mesh_ready=Some((j.id,j.key,j.ticket,payload));}else{self.worker_failed+=1;}
    }
}
fn observe_image(id:AssetId<Image>,image:&Image,usage:TextureUsage){
    STORE.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{if usage==TextureUsage::Color{OFF_OWNER_COLOR.fetch_add(1,Ordering::Relaxed);handoff_color(id);}else if matches!(usage,TextureUsage::Normal|TextureUsage::NormalTwoChannel){handoff_normal(id,usage);}return;};
        if s.stopped{return;}
        if matches!(usage,TextureUsage::Normal|TextureUsage::NormalTwoChannel){
            if let Some(i)=s.normals.iter().position(|e|e.id==id){s.remove_normal(i,false);return;}
            s.capture_normal(id,image,false);return;
        }
        // Height/other linear data cannot be inferred to be normal maps.
        if usage!=TextureUsage::Color{return;}
        s.note_color_proof(id,image,false);
        if let Some(i)=s.textures.iter().position(|e|e.id==id){let e=s.textures.swap_remove(i);s.uploads.invalidate(e.key);return;}
        let generic_full=s.textures.iter().filter(|e|!e.priority).count()>=GENERIC_TEXTURE_SLOTS;
        let victim=if generic_full||s.textures.len()>=TEXTURE_SLOTS{s.textures.iter().position(|e|!e.priority&&e.replaceable&&e.added)}else{None};
        if (generic_full||s.textures.len()>=TEXTURE_SLOTS)&&victim.is_none(){return;}
        if !s.publication_texture.take()||s.texture_attempts>=(1u64<<62)-1{return;}
        s.texture_attempts+=1;
        let key=AssetKey{key:TEXTURE_DOMAIN|s.texture_attempts,revision:1};
        let prepared=prepare_image(&s.budget,key,image,usage);
        if let Some(payload)=prepared{
            if let Some(i)=victim{let e=s.textures.swap_remove(i);s.uploads.invalidate(e.key);s.publication_evictions+=1;}
            s.textures.push(HeldTexture{id,payload,key,added:false,allow_added:false,priority:false,matched:false,replaceable:false});s.texture_packed+=1;
        }
        else{s.texture_excluded+=1;}
    });
}
// Exact diffuse source hint from admitted mesh or terrain material construction.
// This does not admit the mesh/material for drawing; scene and event validation still apply.
pub(crate) fn observe_source_color(id:AssetId<Image>,image:&Image){
    STORE.with(|slot|{if let Ok(mut state)=slot.try_borrow_mut(){if let Some(s)=state.as_mut(){s.priority_color(id,image);}else{OFF_OWNER_COLOR.fetch_add(1,Ordering::Relaxed);}}});
}
impl Store{
    fn remove_normal(&mut self,i:usize,evicted:bool){
        let e=self.normals.swap_remove(i);let k=e.payload.layout().desc.key;
        if self.normal_active==Some(k){self.normal_active=None;}
        self.uploads.invalidate(k);
        self.normal_stats[if evicted{4}else{3}]+=1;
    }
    fn clear_normal_selection(&mut self){
        if let Some(k)=self.normal_active.take(){self.uploads.invalidate(k);}
    }
    fn capture_normal(&mut self,id:AssetId<Image>,image:&Image,added:bool){
        if self.stopped||self.normals.iter().any(|e|e.id==id)||image.data.is_none(){return;}
        let Some(usage)=normal_usage(image)else{return;};
        let victim=if self.normals.len()>=NORMAL_SLOTS{self.normals.iter().position(|e|e.added&&!self.normal_wanted.contains(&Some(e.id)))}else{None};
        if self.normals.len()>=NORMAL_SLOTS&&victim.is_none(){return;}
        if !self.normal_credits.take()||self.texture_attempts>=(1u64<<62)-1{return;}
        self.normal_stats[0]+=1;
        // Share the exact publication key sequence; do not invent another
        // overlapping GPU key space. Nothing in this cache is GPU-bound yet.
        self.texture_attempts+=1;
        let key=AssetKey{key:TEXTURE_DOMAIN|self.texture_attempts,revision:1};
        let Some(payload)=prepare_image(&self.budget,key,image,usage)else{self.normal_stats[2]+=1;return;};
        // Plan all evictions before mutating the cache, including byte-cap
        // rotation even when fewer than four entries are occupied.
        let mut remove=[false;NORMAL_SLOTS];if let Some(i)=victim{remove[i]=true;}
        let mut held=self.normals.iter().enumerate().filter(|(i,_)|!remove[*i]).map(|(_,e)|e.payload.reserved_bytes()).sum::<usize>();
        for (i,e) in self.normals.iter().enumerate(){
            if held.saturating_add(payload.reserved_bytes())<=NORMAL_RETAIN_LIMIT{break;}
            if !remove[i]&&e.added&&!self.normal_wanted.contains(&Some(e.id)){remove[i]=true;held=held.saturating_sub(e.payload.reserved_bytes());}
        }
        if held.saturating_add(payload.reserved_bytes())>NORMAL_RETAIN_LIMIT{self.normal_stats[2]+=1;return;}
        for i in (0..self.normals.len()).rev(){if remove[i]{self.remove_normal(i,true);}}
        self.normals.push(HeldNormal{id,payload,added});self.normal_stats[1]+=1;
    }
    fn priority_color(&mut self,id:AssetId<Image>,image:&Image){
        if self.stopped{return;}
        self.priority_requests=self.priority_requests.saturating_add(1);
        if let Some(e)=self.textures.iter_mut().find(|e|e.id==id){e.priority=true;self.priority_hits=self.priority_hits.saturating_add(1);return;}
        if image.data.is_none()||self.texture_attempts>=(1u64<<62)-1{return;}
        let victim=if self.textures.len()>=TEXTURE_SLOTS{self.textures.iter().position(|e|!e.priority&&!e.matched&&e.added).or_else(||self.textures.iter().position(|e|e.replaceable&&!e.matched&&e.added))}else{None};
        if self.textures.len()>=TEXTURE_SLOTS&&victim.is_none(){return;}
        if !self.priority_credits.take(){return;}
        self.texture_attempts+=1;
        let key=AssetKey{key:TEXTURE_DOMAIN|self.texture_attempts,revision:1};
        let Some(payload)=prepare_image(&self.budget,key,image,TextureUsage::Color)else{self.texture_excluded+=1;return;};
        if let Some(i)=victim{let e=self.textures.swap_remove(i);self.uploads.invalidate(e.key);self.publication_evictions+=1;}
        // Captured current live bytes; an initial Added may already have been drained.
        // Accept at most one still-pending Added, never Modified/Removed/Unused.
        self.textures.push(HeldTexture{id,payload,key,added:true,allow_added:true,priority:true,matched:false,replaceable:false});
        self.texture_packed+=1;self.priority_packed+=1;
    }
}
// Reuse exact previously observed color bytes when Bevy has extracted an image.
// The receiver owns a separately budgeted copy with its own key. Its independent
// asset event cursor still invalidates the dependency on any mutation or gap.
pub(crate) fn prepare_color_dependency(b:&Budget,key:AssetKey,id:AssetId<Image>,image:&Image)->Option<PreparedTexture>{
    if image.data.is_some(){return prepare_image(b,key,image,TextureUsage::Color);}
    STORE.with(|slot|{
        let mut state=slot.try_borrow_mut().ok()?;let s=state.as_mut()?;if s.stopped{return None;}
        let Some(e)=s.textures.iter().find(|e|e.id==id&&e.added&&e.payload.layout().desc.role==Role::Color)else{s.request_color(id);return None;};
        let mut desc=e.payload.layout().desc;
        let td=&image.texture_descriptor;
        if td.dimension!=TextureDimension::D2||td.size.depth_or_array_layers!=1||td.sample_count!=1||td.size.width!=desc.width||td.size.height!=desc.height||td.mip_level_count!=u32::from(desc.mip_count){return None;}
        // Exact descriptor format, not an inferred conversion.
        if image_format(td.format)?!=desc.format{return None;}
        desc.key=key;
        world_texture::prepare(b,desc,e.payload.bytes(),MAX_PAYLOAD,crate::platinum_game_metal::texture_supported).ok()
    })
}
fn image_format(format:TextureFormat)->Option<Format>{
    Some(match format{
                TextureFormat::Rgba8Unorm=>Format::Rgba8,TextureFormat::Rgba8UnormSrgb=>Format::Rgba8Srgb,
                TextureFormat::R8Unorm=>Format::R8,TextureFormat::R8Snorm=>Format::R8Snorm,TextureFormat::Rg8Unorm=>Format::Rg8,TextureFormat::Rg8Snorm=>Format::Rg8Snorm,
                TextureFormat::Bc1RgbaUnorm=>Format::Bc1,TextureFormat::Bc1RgbaUnormSrgb=>Format::Bc1Srgb,
                TextureFormat::Bc2RgbaUnorm=>Format::Bc2,TextureFormat::Bc2RgbaUnormSrgb=>Format::Bc2Srgb,
                TextureFormat::Bc3RgbaUnorm=>Format::Bc3,TextureFormat::Bc3RgbaUnormSrgb=>Format::Bc3Srgb,
                TextureFormat::Bc4RUnorm=>Format::Bc4,TextureFormat::Bc4RSnorm=>Format::Bc4Snorm,
                TextureFormat::Bc5RgUnorm=>Format::Bc5,TextureFormat::Bc5RgSnorm=>Format::Bc5Snorm,
                TextureFormat::Bc7RgbaUnorm=>Format::Bc7,TextureFormat::Bc7RgbaUnormSrgb=>Format::Bc7Srgb,_=>return None})
}
pub(crate) fn prepare_image(b:&Budget,key:AssetKey,image:&Image,usage:TextureUsage)->Option<PreparedTexture>{
            let td=&image.texture_descriptor;
            if td.dimension!=TextureDimension::D2||td.size.depth_or_array_layers!=1||td.sample_count!=1{return None;}
            let format=image_format(td.format)?;
            let role=match usage{TextureUsage::Color=>Role::Color,TextureUsage::Linear=>Role::Linear,TextureUsage::Normal=>Role::Normal,TextureUsage::NormalTwoChannel=>Role::NormalTwoChannel,
                // Derived DXT5 alpha-height maps have specialized terrain semantics;
                // this diffuse diagnostic does not consume them.
                TextureUsage::AlphaHeight=>return None};
            let desc=Descriptor{key,width:td.size.width,height:td.size.height,mip_count:u8::try_from(td.mip_level_count).ok()?,format,role};
            world_texture::prepare(b,desc,image.data.as_deref()?,MAX_PAYLOAD,crate::platinum_game_metal::texture_supported).ok()
}

pub(crate) fn events(runtime:&Runtime,messages:&Messages<AssetEvent<Mesh>>,images:&Messages<AssetEvent<Image>>,materials:&Messages<AssetEvent<NifMaterial>>,material_cursor:&mut MessageCursor<AssetEvent<NifMaterial>>,live_meshes:&Assets<Mesh>,live_images:&Assets<Image>){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        let (mut mesh_handoff,mut color_handoff)=take_handoffs();let mut normal_handoff=take_normal_handoff();
        if s.stopped{s.poll_worker(runtime);s.poll_color(runtime,live_images);s.uploads.poll(runtime,|_|false);return;}
        if s.cursor.missed_messages(messages)!=0||s.cursor.len(messages)>EVENT_LIMIT
            ||s.image_cursor.missed_messages(images)!=0||s.image_cursor.len(images)>EVENT_LIMIT
            ||material_cursor.missed_messages(materials)!=0||material_cursor.len(materials)>EVENT_LIMIT{
            s.cursor.clear(messages);s.image_cursor.clear(images);material_cursor.clear(materials);
            s.revoke_all_jobs();if let Some(j)=&mut s.color_job{j.valid=false;}s.color_proofs.fill(None);s.mesh_proofs.fill(None);s.color_requests.fill(None);s.poll_worker(runtime);s.poll_color(runtime,live_images);s.entries.clear();s.textures.clear();s.normals.clear();s.normal_active=None;s.normal_wanted.fill(None);s.uploads.reset();s.uploads.poll(runtime,|_|false);s.gaps+=1;s.stopped=true;HANDOFF_ENABLED.store(false,Ordering::Release);return;
        }
        let mesh_pending=!mesh_handoff.is_empty();let color_pending=!color_handoff.is_empty();let normal_pending=!normal_handoff.is_empty();
        for event in s.cursor.read(messages){
            let (id,added)=match *event{
                AssetEvent::Added{id}=>(id,true),
                AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false),
            };
            if mesh_pending{mesh_handoff.event(id,added);}
            if let Some(i)=s.mesh_proofs.iter().position(|p|p.is_some_and(|p|p.id==id)){
                if added&&s.mesh_proofs[i].is_some_and(|p|!p.added){if let Some(p)=&mut s.mesh_proofs[i]{p.added=true;}}
                else{s.mesh_proofs[i]=None;}
            }
            if let Some(j)=&mut s.mesh_job{if j.id==id{j.valid=false;}}
            if s.mesh_ready.as_ref().is_some_and(|j|j.0==id){s.mesh_ready=None;s.worker_stale+=1;}
            if let Some(i)=s.entries.iter().position(|e|e.id==id){
                if added&&!s.entries[i].added{s.entries[i].added=true;}
                else{let e=s.entries.swap_remove(i);if let Some((k,_))=e.bound{s.uploads.invalidate(k);}s.invalidated+=1;}
            }
        }
        // Temporarily own the existing cursor so normal removal can borrow the
        // full store. Preserve its exact progress without allocating an event list.
        let mut image_cursor=std::mem::take(&mut s.image_cursor);
        for event in image_cursor.read(images){
            let (id,added)=match *event{
                AssetEvent::Added{id}=>(id,true),
                AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false),
            };
            if color_pending{color_handoff.event(id,added);}
            if normal_pending{normal_handoff.event(id,added);}
            if let Some(i)=s.normals.iter().position(|e|e.id==id){
                if added&&!s.normals[i].added{s.normals[i].added=true;}
                else{s.remove_normal(i,false);}
            }
            if let Some(i)=s.color_proofs.iter().position(|p|p.is_some_and(|p|p.id==id)){
                if added&&s.color_proofs[i].is_some_and(|p|!p.added){if let Some(p)=&mut s.color_proofs[i]{p.added=true;}}
                else{s.color_proofs[i]=None;if let Some(j)=&mut s.color_job{if j.proof.id==id{j.valid=false;}}}
            }
            if let Some(i)=s.textures.iter().position(|e|e.id==id){
                if added&&(!s.textures[i].added||s.textures[i].allow_added){s.textures[i].added=true;s.textures[i].allow_added=false;}
                else{let e=s.textures.swap_remove(i);s.uploads.invalidate(e.key);}
            }
        }
        s.image_cursor=image_cursor;
        // Only source materials represented by the sampled packet can revoke
        // that packet. Images have their own exact independent event cursor.
        let mut dirty=false;
        for event in material_cursor.read(materials){
            let id=match *event{AssetEvent::Added{id}|AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>id};
            if s.material_ids.contains(&Some(id)){dirty=true;}else{s.unrelated_material_events=s.unrelated_material_events.saturating_add(1);}
        }
        if dirty{
            s.material_revocations=s.material_revocations.saturating_add(1);
            s.uploads.revoke_draw();s.clear_normal_selection();s.resident_rows.fill(None);s.resident_surface.fill(None);
            // Material change does not mutate image bytes. Keep verified
            // textures until the next exact dependency census reselects them.
        }
        material_cursor.clear(materials);
        // Only exact Added receipts in this uninterrupted drain are accepted.
        // The owner reads still-live CPU arrays before Bevy extraction, using
        // the same publication credits and memory ledger as direct capture.
        for (id,diffuse) in mesh_handoff.accepted(){
            s.handoff_mesh_added+=1;
            if let Some(mesh)=live_meshes.get(id){
                let before=s.packed;
                // A mesh Added does not prove its diffuse image's publication.
                let _=diffuse;s.capture_mesh(id,mesh,None,true);
                s.handoff_mesh_packed+=s.packed-before;
            }
        }
        for (id,()) in color_handoff.accepted(){
            s.handoff_color_added+=1;
            if let Some(image)=live_images.get(id){
                let before=s.priority_packed;
                if !s.color_proofs.iter().flatten().any(|p|p.id==id&&p.added){s.note_color_proof(id,image,true);}
                s.priority_color(id,image);
                s.handoff_color_packed+=s.priority_packed-before;
                // This exact Added was already drained.
                if let Some(e)=s.textures.iter_mut().find(|e|e.id==id){e.allow_added=false;}
            }
        }
        for (id,usage) in normal_handoff.accepted(){
            if matches!(usage,TextureUsage::Normal|TextureUsage::NormalTwoChannel){if let Some(image)=live_images.get(id){s.capture_normal(id,image,true);}}
        }
        s.poll_worker(runtime);s.poll_color(runtime,live_images);
        let entries=&s.entries;let textures=&s.textures;let normals=&s.normals;let normal_active=s.normal_active;
        s.uploads.poll(runtime,|k|entries.iter().any(|e|e.bound.is_some_and(|(v,t)|v==k&&runtime.accepts(t)))||textures.iter().any(|e|e.matched&&e.key==k)||(normal_active==Some(k)&&normals.iter().any(|e|e.added&&e.payload.layout().desc.key==k)));
    });
}
pub(crate) fn reset(){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        // Revoke every scene binding and GPU allocation at reset. Immutable
        // publication bytes may remain unbound; the uninterrupted event cursors
        // still revoke stale CPU content, and the next scene must re-admit IDs.
        s.revoke_all_jobs();if let Some(j)=&mut s.color_job{j.valid=false;}s.color_requests.fill(None);s.color_retry.clear();s.mesh_retry.clear();s.texture_retry.clear();s.normal_retry.clear();s.normal_active=None;s.normal_wanted.fill(None);s.resident_rows.fill(None);s.resident_surface.fill(None);s.resident_groups.clear();s.material_ids.fill(None);
        for e in &mut s.entries{e.bound=None;e.replaceable=e.added;}
        for e in &mut s.textures{e.matched=false;e.replaceable=e.added;}
        s.uploads.reset();s.resets+=1;
    });
}
fn identity(id:AssetId<Mesh>)->AssetIdentity{
    match id{
        AssetId::Index{index,..}=>AssetIdentity{namespace:1,bits:u128::from(index.to_bits())},
        AssetId::Uuid{uuid}=>AssetIdentity{namespace:2,bits:uuid.as_u128()},
    }
}
pub(crate) fn match_scene(runtime:&Runtime,assets:&AssetChanges,rows:&[Record],sources:&[SourceBinding],meshes:&Assets<Mesh>,materials:&Assets<NifMaterial>,images:&Assets<Image>,view:&platinum_runtime::world_draw::FrameView,color_source:Option<(&TextureCache,&GameData)>,model_cache:Option<&ModelCache>){
    let camera=view.camera();
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        // Revoke any still-running object packet before replacing its exact
        // material identity set. Completed packets were polled before sampling.
        s.uploads.revoke_draw();s.material_ids.fill(None);
        s.resident_rows.fill(None);s.resident_surface.fill(None);
        let Some(ticket)=runtime.admit_work()else{return;};
        if s.stopped||!s.uploads.allow_sample(){s.publication_mesh.refill(0);s.publication_texture.refill(0);s.priority_credits.refill(0);s.normal_credits.refill(0);s.normals.clear();s.normal_active=None;s.normal_wanted.fill(None);s.proof_credits.refill(0);s.mesh_proof_credits.refill(0);s.revoke_all_jobs();if let Some(j)=&mut s.color_job{j.valid=false;}return;}
        s.sample=s.sample.saturating_add(1);s.publication_mesh.refill(PUBLICATION_CREDITS);s.publication_texture.refill(PUBLICATION_CREDITS);s.priority_credits.refill(PUBLICATION_CREDITS);s.normal_credits.refill(2);s.proof_credits.refill(8);s.mesh_proof_credits.refill(8);
        // Owner-side catch-up: only exact current committed visible mesh keys.
        // At most two new payload attempts per sample; no source file reads.
        let mut desired=Nearest::<AssetKey,WORKING_SET>::new();
        let mut cached=Nearest::<AssetKey,WORKING_SET>::new();
        // A missing nearest mesh must not displace a usable fallback.
        let retained:[Option<AssetKey>;SLOTS]=std::array::from_fn(|i|s.entries.get(i).filter(|e|e.added).and_then(|e|assets.key(identity(e.id))));
        for row in rows{
            if !row.presence.logical_visible||row.kind!=platinum_runtime::scene::VisualKind::Static||!view.intersects(row.bounds){continue;}
            let Some(k)=row.mesh.filter(|k|k.revision==1&&k.key<TEXTURE_DOMAIN)else{continue;};
            let mut d=0f64;for a in 0..3{let x=f64::from(camera.position[a]);let v=(f64::from(row.bounds.min[a])-x).max(x-f64::from(row.bounds.max[a])).max(0.);d+=v*v;}
            if retained.contains(&Some(k)){cached.offer(k,d);}
            else if s.mesh_retry.allows(k,s.sample)||s.mesh_job.as_ref().is_some_and(|j|j.key==k)||s.mesh_ready.as_ref().is_some_and(|j|j.1==k){desired.offer(k,d);}
        }
        for e in &mut s.entries{e.replaceable=e.added&&assets.key(identity(e.id)).is_none_or(|k|!cached.contains(k));}
        // Admit only on the current committed scene; worker results are not authoritative.
        if let Some((id,k,t,payload))=s.mesh_ready.take(){
            if runtime.accepts(t)&&assets.key(identity(id))==Some(k)&&desired.contains(k)&&meshes.get(id).is_some()&&!s.entries.iter().any(|e|e.id==id)&&s.make_mesh_room(&payload){
                s.entries.push(Held{id,payload,added:true,bound:Some((k,t)),replaceable:false});s.rolling_mesh_packed+=1;
                if let Some(d)=desired.distance(k){cached.offer(k,d);}
            }else{s.worker_stale+=1;}
        }
        // One rolling preparation at a time on the existing read pool. Source
        // arrays copied while CPU-resident, never borrowed across extraction.
        if s.mesh_job.is_none(){
            let mut scanned=0;
            // Walk the nearest desired keys, not arbitrary global store ordering.
            for k in desired.ordered().into_iter().flatten(){
                if scanned>=2{break;}
                let Some(id)=sources.iter().find(|v|v.mesh_key==k).map(|v|v.mesh)else{continue;};
                if assets.key(identity(id))!=Some(k)||s.entries.iter().any(|e|e.id==id)||!s.mesh_retry.allows(k,s.sample){continue;}
                let Some(mesh)=meshes.get(id)else{continue;};
                if s.entries.len()>=SLOTS&&!s.entries.iter().any(|e|e.replaceable){continue;}
                scanned+=1;s.rolling_mesh_attempts=s.rolling_mesh_attempts.saturating_add(1);s.mesh_retry.record(k,s.sample,RETRY_SAMPLES);
                let start=Instant::now();let mut snapshot=snapshot_mesh(&s.budget,mesh,k);
                if matches!(&snapshot,Err(0)){
                    s.snapshot_reject[0]=s.snapshot_reject[0].saturating_add(1);
                    if let Some((cache,proof))=model_cache.zip(s.mesh_proofs.iter().flatten().find(|p|p.id==id&&p.added).copied()){
                        s.cpu_copy_attempts+=1;
                        if let Some(cpu)=checked_cpu_mesh(cache,id,proof){
                            snapshot=snapshot_mesh(&s.budget,cpu,k);
                            if snapshot.is_ok(){s.cpu_copy_snapshots+=1;}
                        }
                    }
                }
                s.snapshot_us=s.snapshot_us.saturating_add(start.elapsed().as_micros().min(u64::MAX as u128)as u64);
                let snapshot=match snapshot{Ok(v)=>v,Err(reason)=>{if reason!=0{s.snapshot_reject[reason]=s.snapshot_reject[reason].saturating_add(1);}continue;}};
                let task=nvf_assets::read_pool::read_pool().spawn(async move{
                    let start=Instant::now();
                    let output=snapshot.finish().ok();
                    (output,start.elapsed().as_micros().min(u64::MAX as u128)as u64)
                });
                s.mesh_job=Some(MeshJob{id,key:k,ticket,valid:true,task});s.worker_submitted+=1;break;
            }
        }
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
            e.replaceable=!cached.contains(k);
            let n=if e.replaceable{0}else{rows.iter().filter(|r|r.mesh==Some(k)&&r.presence.logical_visible).count()};
            if n==0{if let Some((k,_))=e.bound.take(){uploads.invalidate(k);}return true;}
            e.bound=Some((k,ticket));matched+=1;instances+=n;bytes+=e.payload.bytes().len();true
        });
        s.invalidated=s.invalidated.saturating_add(revoked);
        // Bounded dependency census over the committed scene, never per frame.
        let mut material_keys=[None;MATERIAL_LIMIT];let mut count=0;
        for row in rows{
            if !row.presence.logical_visible||!view.intersects(row.bounds)||!s.entries.iter().any(|e|e.bound.is_some_and(|(k,_)|row.mesh==Some(k))){continue;}
            let Some(k)=row.material else{continue;};
            if count<MATERIAL_LIMIT&&!material_keys[..count].contains(&Some(k)){material_keys[count]=Some(k);count+=1;}
        }
        let mut wanted=[None;TEXTURE_SLOTS];let mut n=0usize;
        let mut normal_needs:[Option<NormalNeed>;MATERIAL_LIMIT]=[None;MATERIAL_LIMIT];let mut normal_count=0usize;let mut normal_unsupported=0usize;
        // Exact unlit albedo subset. Lighting, normal/height mapping, sampler
        // parity and special effects are not represented by this packet.
        let mut surface:[Option<Surface>;MATERIAL_LIMIT]=[None;MATERIAL_LIMIT];let mut surface_count=0usize;
        if count!=0{
            for k in material_keys[..count].iter().flatten().copied(){
                let Some(id)=sources.iter().find(|v|v.material_key==k).map(|v|v.material)else{continue;};
                let Some(mat)=materials.get(id)else{continue;};
                if !matches!(mat.base.alpha_mode,AlphaMode::Opaque|AlphaMode::Mask(_)){continue;}
                let mid=match id{AssetId::Index{index,..}=>AssetIdentity{namespace:3,bits:u128::from(index.to_bits())},AssetId::Uuid{uuid}=>AssetIdentity{namespace:4,bits:uuid.as_u128()}};
                if assets.key(mid)!=Some(k){continue;}
                let cutoff=match mat.base.alpha_mode{AlphaMode::Opaque=>0.,AlphaMode::Mask(v) if (0.0..=1.0).contains(&v)=>v,_=>continue};
                let x=&mat.extension;
                if x.refract||x.decal||x.first_person||x.pipboy_screen||x.holes_texture.is_some()||x.facegen_offset.is_some()||x.terrain_repeat!=0.||x.anti_tiling||x.env_cube.is_some()||x.skin||x.foliage||x.eye||x.hair||x.emissive_rule.z!=0.{continue;}
                let c=mat.base.base_color.to_linear();
                let base=[c.red,c.green,c.blue,c.alpha];
                if !base.iter().all(|v|v.is_finite()&&*v>=0.)||base[3]>1.{continue;}
                let diffuse=mat.base.base_color_texture.as_ref().map(|h|h.id());
                if let Some(h)=&mat.base.normal_map_texture{
                    let same_mask=mat.base.specular_texture.as_ref().is_some_and(|m|m.id()==h.id());
                    let valid=matches!(mat.base.normal_map_channel,bevy::mesh::UvChannel::Uv0)&&
                        mat.base.specular_tint_texture.is_none()&&mat.base.specular_texture.as_ref().is_none_or(|_|same_mask&&matches!(mat.base.specular_channel,bevy::mesh::UvChannel::Uv0));
                    if valid&&normal_count<MATERIAL_LIMIT{normal_needs[normal_count]=Some(NormalNeed{material:k,image:h.id(),mask:same_mask});normal_count+=1;}else{normal_unsupported+=1;}
                }
                if surface_count<MATERIAL_LIMIT{surface[surface_count]=Some((k,diffuse,base,cutoff,phase4_material(mat,base,cutoff)));s.material_ids[surface_count]=Some(id);surface_count+=1;}
                if let Some(id)=diffuse{if n<TEXTURE_SLOTS&&!wanted[..n].contains(&Some(id)){wanted[n]=Some(id);n+=1;}}
            }
        }
        // Prefer already retained exact normal dependencies, then bounded new
        // IDs. No normal entry is bound to a draw; this is a source census.
        s.normal_wanted.fill(None);let mut nn=0usize;
        for cached in [true,false]{for need in normal_needs.iter().flatten(){
            if nn==NORMAL_SLOTS{break;}
            if s.normal_wanted.contains(&Some(need.image))||s.normals.iter().any(|e|e.id==need.image&&e.added)!=cached{continue;}
            s.normal_wanted[nn]=Some(need.image);nn+=1;
        }}
        for i in (0..s.normals.len()).rev(){if !images.get(s.normals[i].id).is_some_and(|image|normal_descriptor_matches(&s.normals[i],image)){s.remove_normal(i,false);}}
        // Reserve the normal census behind existing diffuse admissions below.
        // Capture exact referenced color dependencies that are still CPU-resident.
        // Separate key range from publication observer serials.
        for e in &mut s.textures{e.replaceable=e.added&&!wanted[..n].contains(&Some(e.id));}
        let mut attempts=0;
        for id in wanted[..n].iter().flatten().copied(){
            if attempts>=2||s.rolling_texture_attempts>=(1u64<<62)-1{break;}
            if !s.texture_retry.allows(id,s.sample){continue;}
            if s.textures.iter().any(|e|e.id==id){continue;}
            let victim=if s.textures.len()>=TEXTURE_SLOTS{s.textures.iter().position(|e|!wanted[..n].contains(&Some(e.id)))}else{None};
            if s.textures.len()>=TEXTURE_SLOTS&&victim.is_none(){continue;}
            let Some(image)=images.get(id)else{continue;};
            if image.data.is_none(){s.request_color(id);continue;}
            attempts+=1;s.rolling_texture_attempts+=1;s.texture_retry.record(id,s.sample,RETRY_SAMPLES);
            let key=AssetKey{key:TEXTURE_DOMAIN|(1u64<<62)|s.rolling_texture_attempts,revision:1};
            let Some(payload)=prepare_image(&s.budget,key,image,TextureUsage::Color)else{continue;};
            if let Some(i)=victim{let e=s.textures.swap_remove(i);s.uploads.invalidate(e.key);}
            s.textures.push(HeldTexture{id,payload,key,added:true,allow_added:false,priority:true,matched:false,replaceable:false});s.rolling_texture_packed+=1;
        }
        let uploads=&mut s.uploads;
        s.textures.retain_mut(|e|{
            if images.get(e.id).is_none(){uploads.invalidate(e.key);return false;}
            let live=e.added&&wanted[..n].contains(&Some(e.id));
            if e.matched&&!live{uploads.invalidate(e.key);}
            e.matched=live;true
        });
        if let Some((cache,data))=color_source{s.start_color(runtime,ticket,images,cache,data);}
        for id in s.normal_wanted.into_iter().flatten(){
            if s.normals.iter().any(|e|e.id==id)||!s.normal_retry.allows(id,s.sample){continue;}
            let Some(image)=images.get(id)else{continue;};if image.data.is_none(){continue;}
            s.normal_retry.record(id,s.sample,RETRY_SAMPLES);s.capture_normal(id,image,true);
        }
        let mut normal_ready=0usize;let mut normal_masks=0usize;let mut normal_xy=0usize;let mut normal_missing=0usize;
        for need in normal_needs.iter().flatten(){
            if !material_keys[..count].contains(&Some(need.material)){continue;}
            let Some(e)=s.normals.iter().find(|e|e.id==need.image&&e.added)else{normal_missing+=1;continue;};
            let xy=e.payload.layout().desc.role==Role::NormalTwoChannel;
            // A two-channel format cannot preserve an authored alpha mask.
            if xy&&need.mask{normal_unsupported+=1;continue;}
            normal_ready+=1;normal_masks+=usize::from(need.mask);normal_xy+=usize::from(xy);
        }
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 normal source requested_materials={normal_count} retained={} ready_materials={normal_ready} missing={normal_missing} unsupported={normal_unsupported} xy={normal_xy} alpha_masks={normal_masks} bytes={} stats_attempt_packed_rejected_revoked_evicted={:?} meaning=cpu_source_only_not_gpu_binding\\n",s.normals.len(),s.normals.iter().map(|e|e.payload.reserved_bytes()).sum::<usize>(),s.normal_stats));
        let texture_matches=s.textures.iter().filter(|e|e.matched).count();
        // Sampled working set: prioritize in-frustum rigid meshes by distance
        // to bounds; favor a currently ready asset by a modest 20% bias.
        // Exact identities, no LOD substitutions or per-frame sorting.
        let mut scores=[f64::INFINITY;SLOTS];
        let mut best_texture=[None;SLOTS];
        {let f=view;
            for row in rows{
                if !row.presence.logical_visible||row.kind!=platinum_runtime::scene::VisualKind::Static||!f.intersects(row.bounds){continue;}
                let Some((i,_))=s.entries.iter().enumerate().find(|(_,e)|e.bound.is_some_and(|(k,_)|row.mesh==Some(k)))else{continue;};
                let Some((_,diffuse,_,_,_))=surface[..surface_count].iter().flatten().find(|(m,_,_,_,_)|row.material==Some(*m))else{continue;};
                let texture=if let Some(id)=diffuse{
                    let Some(x)=s.textures.iter().find(|e|e.matched&&e.id==*id&&e.payload.layout().desc.role==Role::Color)else{continue;};Some(x.key)
                }else{None};
                let mut dist=0f64;
                for a in 0..3{
                    let x=f64::from(camera.position[a]);let lo=f64::from(row.bounds.min[a]);let hi=f64::from(row.bounds.max[a]);
                    let delta=(lo-x).max(x-hi).max(0.);dist+=delta*delta;
                }
                if dist.is_finite()&&dist<scores[i]{scores[i]=dist;best_texture[i]=texture;}
            }
        }
        for (i,e) in s.entries.iter().enumerate(){if e.bound.is_some_and(|(k,t)|s.uploads.ready(runtime,t,k)){scores[i]*=0.8;}}
        let mut order:[usize;SLOTS]=std::array::from_fn(|i|i);
        order.sort_by(|&a,&b|scores[a].total_cmp(&scores[b]).then(a.cmp(&b)));
        let mut preferred=[AssetKey{key:0,revision:0};3];let mut preferred_count=0usize;
        // Admit a complete drawable mesh/material pair before a second mesh.
        // Three GPU slots allow two meshes only when their color dependencies fit.
        let mut texture_key=None;
        for i in order{
            if !scores[i].is_finite()||preferred_count>=2{break;}
            let Some(e)=s.entries.get(i)else{continue;};let Some((key,_))=e.bound else{continue;};
            if let Some(k)=best_texture[i]{if texture_key.is_some_and(|old|old!=k){continue;}texture_key=Some(k);}
            preferred[preferred_count]=key;preferred_count+=1;
        }
        let texture_choice=texture_key.and_then(|k|s.textures.iter().find(|e|e.key==k&&e.matched));
        if let Some(e)=texture_choice{preferred[preferred_count]=e.key;preferred_count+=1;}
        // Existing drawable set wins unchanged. Only consider a normal
        // after all its mesh/color keys are already ready, and only in a
        // spare slot. No additional residency budget or upload credits.
        let baseline_count=preferred_count;
        let normal_choice=if baseline_count>0&&baseline_count<preferred.len()&&preferred[..baseline_count].iter().all(|&k|s.uploads.ready(runtime,ticket,k)){
            let mut choice=None;let mut best=f64::INFINITY;
            for row in rows{
                if !row.presence.logical_visible||row.kind!=platinum_runtime::scene::VisualKind::Static||!view.intersects(row.bounds)||
                    !row.mesh.is_some_and(|k|preferred[..baseline_count].contains(&k)){continue;}
                let Some(material)=row.material else{continue;};
                let Some((_,diffuse,_,_,Some(m)))=surface[..surface_count].iter().flatten().find(|(k,_,_,_,_)|*k==material)else{continue;};
                if m.flags[1]!=pm::NORMAL_MAP{continue;}
                if let Some(id)=diffuse{if !s.textures.iter().any(|e|e.id==*id&&e.matched&&Some(e.key)==texture_key){continue;}}
                let Some(need)=normal_needs.iter().flatten().find(|n|n.material==material)else{continue;};
                let Some(e)=s.normals.iter().find(|e|e.id==need.image&&e.added)else{continue;};
                let xy=e.payload.layout().desc.role==Role::NormalTwoChannel;
                if xy&&need.mask{continue;}
                let mut distance=0f64;
                for a in 0..3{let x=f64::from(camera.position[a]);let d=(f64::from(row.bounds.min[a])-x).max(x-f64::from(row.bounds.max[a])).max(0.);distance+=d*d;}
                if distance.is_finite()&&distance<best{best=distance;choice=Some(e.payload.layout().desc.key);}
            }
            choice
        }else{None};
        s.normal_active=normal_choice;
        if let Some(k)=normal_choice{preferred[preferred_count]=k;preferred_count+=1;}
        s.uploads.prefer(ticket,&preferred[..preferred_count]);
        for k in &preferred[..preferred_count]{
            if let Some(e)=s.entries.iter().find(|e|e.bound.is_some_and(|(v,_)|v==*k)){s.uploads.mesh(runtime,ticket,*k,e.payload.bytes());}
        }
        if let Some(e)=texture_choice{s.uploads.texture(runtime,ticket,e.key,&e.payload);}
        if let Some(k)=normal_choice{if let Some(e)=s.normals.iter().find(|e|e.payload.layout().desc.key==k){s.uploads.texture(runtime,ticket,k,&e.payload);}}
        let normal_gpu_ready=normal_choice.is_some_and(|k|s.uploads.ready(runtime,ticket,k));
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 normal gpu selected={} ready={} baseline_slots={baseline_count} total_slots={preferred_count} meaning=resource_residency_not_shader_execution\n",normal_choice.is_some(),normal_gpu_ready));
        let compressed_retained=s.textures.iter().filter(|e|e.payload.layout().desc.format.compressed()).count();
        if crate::ios_platform::platinum_resident_draw_enabled(){
            s.resident_surface=surface;
            // Only exact sampled preferred meshes, at most 64 static rows.
            // Never copy the entire world or borrow Bevy data across frames.
            for (dst,row) in s.resident_rows.iter_mut().zip(rows.iter().filter(|r|r.presence.logical_visible&&r.kind==platinum_runtime::scene::VisualKind::Static&&r.mesh.is_some_and(|k|preferred[..preferred_count].contains(&k)))){*dst=Some(*row);}
        }
        // Collect distinct ready mesh/material groups in one traversal of the
        // committed rows, with fixed group and instance capacities.
        let mut visible_candidates=0usize;let mut frustum_rejected=0usize;
        let mut group_overflow=0usize;let mut instance_overflow=0usize;let mut material_missing=0usize;let mut dependency_missing=0usize;
        {let frustum=view;
            use platinum_runtime::scene::VisualKind;
            use crate::platinum_game_metal::DrawGroup;
            let mut groups=Vec::new();let mut pairs=[None;8];
            if groups.try_reserve_exact(8).is_ok(){
                let ready:[bool;SLOTS]=std::array::from_fn(|i|s.entries.get(i).and_then(|e|e.bound).is_some_and(|(k,t)|s.uploads.ready(runtime,t,k)));
                for row in rows{
                    if !row.presence.logical_visible||row.kind!=VisualKind::Static{continue;}
                    let Some((i,e))=s.entries.iter().enumerate().find(|(_,e)|e.bound.is_some_and(|(k,_)|row.mesh==Some(k)))else{continue;};
                    if !frustum.intersects(row.bounds){frustum_rejected+=1;continue;}
                    visible_candidates+=1;
                    if !ready[i]{continue;}
                    let Some((k,_))=e.bound else{continue;};
                    let pair=(k,row.material);
                    let Some(matrix)=view.clip_rows(row.transform)else{continue;};
                    let j=if let Some(j)=pairs[..groups.len()].iter().position(|p|*p==Some(pair)){j}else{
                        if groups.len()==8{group_overflow+=1;continue;}
                        let Some((_,diffuse,base,cutoff,phase4))=surface[..surface_count].iter().flatten().find(|(m,_,_,_,_)|row.material==Some(*m))else{material_missing+=1;continue;};
                        let texture=if let Some(id)=diffuse{
                            let Some(x)=s.textures.iter().find(|x|x.matched&&x.id==*id&&x.payload.layout().desc.role==Role::Color&&s.uploads.ready(runtime,ticket,x.key))else{dependency_missing+=1;continue;};
                            Some(x.key)
                        }else{None};
                        let phase4_normal=if let (Some(k),Some(need),Some(m))=(normal_choice,normal_needs.iter().flatten().find(|n|Some(n.material)==row.material),phase4){
                            s.normals.iter().find(|e|e.added&&e.id==need.image&&e.payload.layout().desc.key==k&&m.flags[1]==pm::NORMAL_MAP).and_then(|e|{
                                let role=e.payload.layout().desc.role;let xy=role==Role::NormalTwoChannel;
                                if !normal_gpu_ready||xy&&need.mask{return None;}
                                Some(crate::platinum_game_metal::Phase4Normal{key:k,xy,mask:need.mask,sampler:images.get(need.image).and_then(|image|phase4_sampler_code(&image.sampler))})
                            })
                        }else{None};
                        let phase4_sampler=match diffuse{Some(id)=>images.get(*id).and_then(|image|phase4_sampler_code(&image.sampler)),None=>Some(0)};
                        let j=groups.len();pairs[j]=Some(pair);
                        groups.push(DrawGroup{key:k,texture,material:Some((*base,*cutoff)),layers:[None;6],layer_count:0,billboard_camera:None,source_mesh:None,layout:e.payload.layout(),matrices:[[[0.;4];4];8],rigid:[None;8],phase4_material:*phase4,phase4_normal,phase4_sampler,count:0});j
                    };
                    let g=&mut groups[j];if g.count==8{instance_overflow+=1;continue;}
                    g.matrices[g.count]=matrix;g.rigid[g.count]=view.rigid_uniform(row.transform);g.count+=1;
                }
                s.uploads.draw(runtime,ticket,&groups);
            }
        }
        crate::ios_platform::append_diagnostics(format!("Platinum source acquisition snapshot_reject_order=cpu_unavailable,layout,attributes,indices,validation_or_limit,memory snapshot_reject={:?} off_owner_mesh={} off_owner_color={} mesh_retained_limit={}\n",s.snapshot_reject,OFF_OWNER_MESH.load(Ordering::Relaxed),OFF_OWNER_COLOR.load(Ordering::Relaxed),MESH_RETAIN_LIMIT));
        crate::ios_platform::append_diagnostics(format!("Platinum geometry recovery proof_count={} cpu_copy_attempts={} cpu_copy_snapshots={}\n",s.mesh_proofs.iter().flatten().count(),s.cpu_copy_attempts,s.cpu_copy_snapshots));
        crate::ios_platform::append_diagnostics(format!("Platinum color recovery submitted_packed_failed_stale={:?} proof_count={} pending={}\n",s.color_recovery,s.color_proofs.iter().flatten().count(),usize::from(s.color_job.is_some())));
        crate::ios_platform::append_diagnostics(format!("Platinum owner handoff mesh_added={} mesh_packed={} color_added={} color_packed={} dropped={}\n",s.handoff_mesh_added,s.handoff_mesh_packed,s.handoff_color_added,s.handoff_color_packed,HANDOFF_DROPS.load(Ordering::Relaxed)));
        crate::ios_platform::append_diagnostics(format!("Platinum source diffuse requests={} captured={} cache_hits={} priority_retained={} material_revocations={} unrelated_material_events={}\n",s.priority_requests,s.priority_packed,s.priority_hits,s.textures.iter().filter(|e|e.priority).count(),s.material_revocations,s.unrelated_material_events));
        crate::ios_platform::append_diagnostics(format!("Platinum published assets attempts={} packed={} excluded={} retained={} pending_added={pending} matched_meshes={matched} visible_instances={instances} matched_bytes={bytes} managed_bytes={} peak_bytes={} invalidated={} resets={} event_gaps={} stopped={} pack_total_us={} textures_attempted={} textures_packed={} textures_excluded={} texture_matches={texture_matches} compressed_retained={compressed_retained} preferred_assets={preferred_count} frustum_candidates={visible_candidates} frustum_rejected={frustum_rejected} group_overflow={group_overflow} instance_overflow={instance_overflow} material_missing={material_missing} dependency_missing={dependency_missing} rolling_mesh_attempts={} rolling_mesh_packed={} rolling_texture_attempts={} rolling_texture_packed={} worker_submitted={} worker_finished={} worker_stale={} worker_failed={} worker_us={} snapshot_us={} worker_pending={} worker_ready={} streaming_samples={} publication_evictions={} {} native_gpu_upload_diagnostic=true legacy_renderer=true\n",
            s.attempts,s.packed,s.excluded,s.entries.len(),s.budget.snapshot().current,s.budget.snapshot().peak,s.invalidated,s.resets,s.gaps,s.stopped,s.pack_us,s.texture_attempts,s.texture_packed,s.texture_excluded,s.rolling_mesh_attempts,s.rolling_mesh_packed,s.rolling_texture_attempts,s.rolling_texture_packed,s.worker_submitted,s.worker_finished,s.worker_stale,s.worker_failed,s.worker_us,s.snapshot_us,usize::from(s.mesh_job.is_some()),usize::from(s.mesh_ready.is_some()),s.sample,s.publication_evictions,s.uploads.report()));
    });
}

// Draw only already verified resident objects using a fresh camera and a
// bounded immutable copy of the last stable scene. The scheduler supplies
// the no-dirty-scene gate; owner events independently revoke GPU keys.
pub(crate) fn draw_resident(runtime:&Runtime,view:&platinum_runtime::world_draw::FrameView){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if s.stopped{return;}
        let Some(ticket)=runtime.admit_work()else{return;};
        let groups=&mut s.resident_groups;groups.clear();let mut pairs=[None;8];
        for row in s.resident_rows.iter().flatten(){
            if !view.intersects(row.bounds){continue;}
            let Some(k)=row.mesh else{continue;};
            let Some(e)=s.entries.iter().find(|e|e.bound==Some((k,ticket)))else{continue;};
            if !s.uploads.ready(runtime,ticket,k){continue;}
            let Some(matrix)=view.clip_rows(row.transform)else{continue;};
            let pair=(k,row.material);
            let j=if let Some(j)=pairs[..groups.len()].iter().position(|p|*p==Some(pair)){j}else{
                if groups.len()==8{continue;}
                let Some((_,diffuse,base,cutoff,_))=s.resident_surface.iter().flatten().find(|(m,_,_,_,_)|row.material==Some(*m))else{continue;};
                let texture=if let Some(id)=diffuse{
                    let Some(x)=s.textures.iter().find(|x|x.matched&&x.id==*id&&x.payload.layout().desc.role==Role::Color&&s.uploads.ready(runtime,ticket,x.key))else{continue;};Some(x.key)
                }else{None};
                let j=groups.len();pairs[j]=Some(pair);
                groups.push(DrawGroup{key:k,texture,material:Some((*base,*cutoff)),layers:[None;6],layer_count:0,billboard_camera:None,source_mesh:None,layout:e.payload.layout(),matrices:[[[0.;4];4];8],rigid:[None;8],phase4_material:None,phase4_normal:None,phase4_sampler:None,count:0});j
            };
            let g=&mut groups[j];if g.count<8{g.matrices[g.count]=matrix;g.count+=1;}
        }
        s.uploads.draw_resident(runtime,ticket,groups);groups.clear();
    });
}
