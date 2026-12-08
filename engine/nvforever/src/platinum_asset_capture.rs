//! Opt-in measurement of actual admitted model payloads, not a renderer.
//! No file rereads, handles retained, shader conversion or world mutation.
//! The sample key is capture-local, NEVER the authoritative scene AssetKey.
use bevy::{prelude::*,mesh::{Indices,PrimitiveTopology,VertexAttributeValues}};
use nvf_assets::model::geometry::{self,AdmittedShapeSample};
use platinum_runtime::{memory::{Budget,Limits,CLASS_COUNT,Class,typed::Scratch},scene::AssetKey,world_asset::{self,StaticTriangles}};
use std::{sync::atomic::{AtomicU64,Ordering::Relaxed},time::{Duration,Instant}};

const LIMIT:u64=128;
const CONCURRENT:u64=2;
const PAYLOAD_LIMIT:usize=1024*1024;
const LOCAL_BUDGET:usize=2*1024*1024;
static SEEN:AtomicU64=AtomicU64::new(0);
static ACTIVE:AtomicU64=AtomicU64::new(0);
static ATTEMPT:AtomicU64=AtomicU64::new(0);
static FINISHED:AtomicU64=AtomicU64::new(0);
static BUSY:AtomicU64=AtomicU64::new(0);
static CAPPED:AtomicU64=AtomicU64::new(0);
static SUPPORTED:AtomicU64=AtomicU64::new(0);
static ATTRIBUTES:AtomicU64=AtomicU64::new(0);
static TOPOLOGY:AtomicU64=AtomicU64::new(0);
static MATERIAL:AtomicU64=AtomicU64::new(0);
static REJECTED:AtomicU64=AtomicU64::new(0);
static VERTICES:AtomicU64=AtomicU64::new(0);
static TRIANGLES:AtomicU64=AtomicU64::new(0);
static BYTES:AtomicU64=AtomicU64::new(0);
static PEAK:AtomicU64=AtomicU64::new(0);
static MICROSECONDS:AtomicU64=AtomicU64::new(0);
static MAX_US:AtomicU64=AtomicU64::new(0);
static U16_PACKED:AtomicU64=AtomicU64::new(0);
static TEXTURED:AtomicU64=AtomicU64::new(0);
static NORMAL_MAPPED:AtomicU64=AtomicU64::new(0);
static CUTOUT:AtomicU64=AtomicU64::new(0);
static SWAPPED:AtomicU64=AtomicU64::new(0);

struct Permit;
impl Drop for Permit {
    fn drop(&mut self){ACTIVE.fetch_sub(1,Relaxed);}
}
struct Attempt{start:Instant}
impl Drop for Attempt{
    fn drop(&mut self){
        let us=self.start.elapsed().as_micros().min(u64::MAX as u128) as u64;
        MICROSECONDS.fetch_add(us,Relaxed);MAX_US.fetch_max(us,Relaxed);
        FINISHED.fetch_add(1,std::sync::atomic::Ordering::Release);
    }
}
fn bump(a:&AtomicU64){a.fetch_add(1,Relaxed);}
fn capture(sample:AdmittedShapeSample<'_>){
    bump(&SEEN);
    if ATTEMPT.load(Relaxed)>=LIMIT{bump(&CAPPED);return;}
    if ACTIVE.fetch_update(Relaxed,Relaxed,|n|(n<CONCURRENT).then_some(n+1)).is_err(){bump(&BUSY);return;}
    let _permit=Permit;
    let Ok(seq)=ATTEMPT.fetch_update(Relaxed,Relaxed,|n|(n<LIMIT).then_some(n+1))else{bump(&CAPPED);return;};
    let _attempt=Attempt{start:Instant::now()};
    let mesh=sample.mesh;let material=sample.material;
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList{bump(&TOPOLOGY);return;}
    let mask=match material.base.alpha_mode{
        AlphaMode::Opaque=>false,
        AlphaMode::Mask(v) if v.is_finite()&&(0.0..=1.0).contains(&v)=>true,
        _=>{bump(&MATERIAL);return;}
    };
    // Record geometry for ordinary opaque/cutout candidates, not an assertion
    // that their specialized material features already have a native shader.
    let (Some(VertexAttributeValues::Float32x3(p)),
         Some(VertexAttributeValues::Float32x3(n)),
         Some(VertexAttributeValues::Float32x4(t)),
         Some(VertexAttributeValues::Float32x2(uv)),
         Some(VertexAttributeValues::Float32x4(c)))=(
        mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_NORMAL).ok().flatten(),
        mesh.try_attribute_option(Mesh::ATTRIBUTE_TANGENT).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),
        mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR).ok().flatten())
    else{bump(&ATTRIBUTES);return;};
    let Some(raw)=mesh.try_indices_option().ok().flatten()else{bump(&TOPOLOGY);return;};
    // A cheap lower bound before any scratch allocation or array traversal.
    let min=p.len().checked_mul(world_asset::VERTEX_STRIDE).and_then(|v|raw.len().checked_mul(2).and_then(|i|v.checked_add(i)));
    if min.is_none_or(|v|v>PAYLOAD_LIMIT){bump(&REJECTED);return;}
    let Ok(budget)=Budget::new(Limits{total:LOCAL_BUDGET,classes:[LOCAL_BUDGET;CLASS_COUNT]})else{bump(&REJECTED);return;};
    let widened;
    let indices:&[u32]=match raw{
        Indices::U32(v)=>v,
        Indices::U16(v)=>{
            let Ok(mut scratch)=Scratch::new(&budget,Class::Streaming,v.len(),0u32)else{bump(&REJECTED);return;};
            for (dst,&src) in scratch.write().iter_mut().zip(v){*dst=u32::from(src);}
            widened=scratch;widened.read()
        }
    };
    let input=StaticTriangles{positions:p,normals:n,tangents:t,uv0:uv,colors:c,indices};
    let key=AssetKey{key:seq+1,revision:1};
    let Ok(payload)=world_asset::prepare(&budget,key,&input,PAYLOAD_LIMIT)else{bump(&REJECTED);return;};
    let layout=payload.layout();
    if payload.bytes().len()!=layout.total_bytes||payload.vertices().len()!=layout.index_offset{
        bump(&REJECTED);return;
    }
    // Immutable bytes are actually produced from game data and then dropped.
    // No live render identity, persistent caching or Metal submission yet.
    bump(&SUPPORTED);
    VERTICES.fetch_add(u64::from(layout.vertex_count),Relaxed);
    TRIANGLES.fetch_add(u64::from(layout.index_count)/3,Relaxed);
    BYTES.fetch_add(layout.total_bytes as u64,Relaxed);
    PEAK.fetch_max(budget.snapshot().peak as u64,Relaxed);
    if layout.index_format==world_asset::IndexFormat::U16{bump(&U16_PACKED);}
    if material.base.base_color_texture.is_some(){bump(&TEXTURED);}
    if material.base.normal_map_texture.is_some(){bump(&NORMAL_MAPPED);}
    if mask{bump(&CUTOUT);}
    if !sample.swaps.is_empty(){bump(&SWAPPED);}
    // Keep no paths, texture names, bytes or source records in the log.
}
pub(crate) fn install(app:&mut App){
    if !geometry::install_platinum_observer(capture){return;}
    crate::ios_platform::append_diagnostics(format!("Platinum asset capture enabled scope=admitted_static_model_candidates sample_limit={LIMIT} concurrent={CONCURRENT} payload_limit={PAYLOAD_LIMIT} per_sample_budget={LOCAL_BUDGET} native_gpu=false\n"));
    app.add_systems(Last,report);
}
fn report(mut last:Local<(Option<Instant>,u64,u64)>){
    let seen=SEEN.load(Relaxed);
    let done=FINISHED.load(std::sync::atomic::Ordering::Acquire);
    if last.1==seen&&last.2==done{return;}
    let now=Instant::now();
    if last.0.is_some_and(|t|now.duration_since(t)<Duration::from_secs(5)){return;}
    *last=(Some(now),seen,done);
    // Atomic counters are cumulative snapshots and can be between worker completions.
    crate::ios_platform::append_diagnostics(format!(
        "Platinum asset capture seen={seen} attempted={} finished={done} active={} busy_skips={} cap_skips={} packed={} missing_or_incompatible_attributes={} topology_excluded={} alpha_excluded={} rejected={} vertices={} triangles={} payload_bytes={} peak_sample_bytes={} pack_total_us={} pack_max_us={} u16_packed={} textured={} normal_mapped={} cutout={} swapped={} native_gpu=false\n",
        ATTEMPT.load(Relaxed),ACTIVE.load(Relaxed),BUSY.load(Relaxed),CAPPED.load(Relaxed),SUPPORTED.load(Relaxed),ATTRIBUTES.load(Relaxed),TOPOLOGY.load(Relaxed),MATERIAL.load(Relaxed),REJECTED.load(Relaxed),VERTICES.load(Relaxed),TRIANGLES.load(Relaxed),BYTES.load(Relaxed),PEAK.load(Relaxed),MICROSECONDS.load(Relaxed),MAX_US.load(Relaxed),U16_PACKED.load(Relaxed),TEXTURED.load(Relaxed),NORMAL_MAPPED.load(Relaxed),CUTOUT.load(Relaxed),SWAPPED.load(Relaxed)));
}
