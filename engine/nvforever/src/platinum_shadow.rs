//! Consolidated CPU milestone: sampled authoritative scene handoff and sparse audit.
//! Scope: rigid non-actor placed references in loaded physics cells, NIF
//! material, loaded assets and explicit Aabb. All other meshes counted as
//! excluded. Metadata only; asset event routing audited against previous full rows.
//! No native resource binding or continuous object producer completeness claim.
use bevy::{app::MainScheduleOrder,ecs::schedule::ScheduleLabel,prelude::*,
    asset::{AssetId,AssetEvent},ecs::message::{MessageCursor,Messages},camera::primitives::Aabb,mesh::skinning::SkinnedMesh};
use nvf_assets::{NifMaterial,morph::MorphUser};
use nvf_play::{DrawOnly,Location,PlayerCamera,PlayState,PlatinumWorldEpoch,PlatinumAttachmentEvents,RefVisual,RefChanged,RefRepose,loading::Loading,
    main_menu::MainMenu,phys::{PhysState,PlatinumResidencyHistory,cells::PhysCell},sim::SimState,visual_root_cache::VisualRootCache};
use platinum_runtime::{Runtime,Event,Phase,lifecycle_stamp::LifecycleStamp,memory::{Budget,Limits,Class,Reservation},
    scene::{Record,IdentityKind,VisualKind,Presence,index::Change,candidates::Candidates,sparse::{Sparse,Counts as SparseCounts},staging::{Staging,Transaction},asset_changes::{AssetChanges,Event as AssetChange},dependencies::{Dependencies,Role},
        integration::{Bridge,Capture,Mode},discovery::{IdentityRegistry,Owner},reconcile::{Reconciler,Counts as DiffCounts,Error as DiffError},legacy::{self,AssetIdentity,SourceCell,Perspective,Geometry,Visual}}};
use std::time::Instant;
use bevy::{camera::{visibility::RenderLayers,Exposure},light::{AmbientLight,GlobalAmbientLight,RectLight,VolumetricLight}};
use platinum_runtime::scene_lighting as sl;
type LightQueries<'w,'s>=(
    Query<'w,'s,(&'static DirectionalLight,&'static GlobalTransform,&'static ViewVisibility,Option<&'static RenderLayers>,Has<VolumetricLight>),Without<SpotLight>>,
    Query<'w,'s,(&'static PointLight,&'static GlobalTransform,&'static ViewVisibility,Option<&'static RenderLayers>,Has<VolumetricLight>)>,
    Query<'w,'s,(&'static SpotLight,&'static GlobalTransform,&'static ViewVisibility,Option<&'static RenderLayers>,Has<VolumetricLight>)>,
    Query<'w,'s,(&'static ViewVisibility,Option<&'static RenderLayers>),With<RectLight>>,
);
fn light_flags(shadow:bool,contact:bool,flashlight:bool,volumetric:bool)->u32{
    (if shadow{sl::SHADOW}else{0})|(if contact{sl::CONTACT}else{0})|(if flashlight{sl::FLASHLIGHT}else{0})|(if volumetric{sl::VOLUMETRIC}else{0})
}
fn source_lights(camera:[f32;3],camera_layers:Option<&RenderLayers>,ambient_override:Option<&AmbientLight>,global:Option<&GlobalAmbientLight>,q:&LightQueries)->sl::LightSample{
    let mut out=sl::LightSample::new();let default=RenderLayers::default();let layers=camera_layers.unwrap_or(&default);
    let ambient=ambient_override.map(|a|(a.color,a.brightness)).or_else(||global.map(|a|(a.color,a.brightness)));
    if let Some((c,b))=ambient{let c=c.to_linear();out.set_ambient([c.red,c.green,c.blue,c.alpha],b,nvf_assets::authored::physical_pbr());}
    let included=|v:&ViewVisibility,l:Option<&RenderLayers>|v.get()&&layers.intersects(l.unwrap_or(&default));
    macro_rules! visit {()=>{out.visits+=1;if out.visits>4096{out.visit_limit=true;return out;}}}
    let rgb=|c:Color|{let c=c.to_linear();[c.red,c.green,c.blue]};
    let axis=|v:Vec3|[v.x,-v.z,v.y];
    for (l,t,v,ly,vol) in &q.0{
        visit!();if !included(v,ly){continue;}
        out.push(sl::LightUniform::directional(axis(*t.back()),rgb(l.color),l.illuminance,light_flags(l.shadow_maps_enabled,l.contact_shadows_enabled,false,vol)));
    }
    for (l,t,v,ly,vol) in &q.1{
        visit!();if !included(v,ly){continue;}
        out.push(sl::game_relative(t.translation().to_array(),camera).and_then(|p|sl::LightUniform::local(p,l.range,l.radius,rgb(l.color),l.intensity,None,light_flags(l.shadow_maps_enabled,l.contact_shadows_enabled,!l.affects_lightmapped_mesh_diffuse,vol))));
    }
    for (l,t,v,ly,vol) in &q.2{
        visit!();if !included(v,ly){continue;}
        out.push(sl::game_relative(t.translation().to_array(),camera).and_then(|p|sl::LightUniform::local(p,l.range,l.radius,rgb(l.color),l.intensity,Some((axis(*t.forward()),l.inner_angle,l.outer_angle)),light_flags(l.shadow_maps_enabled,l.contact_shadows_enabled,!l.affects_lightmapped_mesh_diffuse,vol))));
    }
    for (v,ly) in &q.3{visit!();if included(v,ly){out.unsupported+=1;}}
    out
}
const CAP:usize=8192;
const MAX_VISITS:usize=131072;
const STRIDE:u64=120;
const RESIDENT_STRIDE:u64=8;
const MAX_DELTA:usize=512;
const ASSET_CAP:usize=CAP*2;
const ASSET_NOTICES:usize=4096;
const MAX_ASSET_EVENTS_PER_FRAME:usize=32768;
const MAX_OBJECT_NOTICES_PER_FRAME:usize=32768;
const SPARSE_REFS:usize=512;
const SPARSE_PARTS:usize=256;
const SPARSE_WORK:usize=8192;
const SPARSE_LOOKUPS:usize=8192;
const ATTACHMENT_NOTICES:usize=8192;
const RESIDENCY_NOTICES:usize=8192;
#[derive(ScheduleLabel,Clone,Debug,PartialEq,Eq,Hash)]
struct ShadowCapture;
#[derive(Clone,Copy)]
struct Pending{cap:Capture,location:Location,created_epoch:u64,source_epoch:u64}
struct Shadow{
    runtime:Runtime,lifecycle:LifecycleStamp,bridge:Bridge,ids:IdentityRegistry,
    rows:Vec<Record>,previous:Vec<Record>,sources:Vec<crate::platinum_published_assets::SourceBinding>,handles:Vec<u64>,previous_handles:Vec<u64>,observed_keys:Vec<u64>,reconcile:Reconciler,
    anchor:Option<(Location,u64,u64)>,assets:AssetChanges,dependencies:Dependencies,
    asset_events:u64,asset_missed:u64,asset_faults:u64,
    candidates:Candidates,sparse:Sparse,staging:Staging,object_notices:u64,object_gaps:u64,object_collect_us:u64,object_duplicate_notices:u64,object_dynamic_notices:u64,
    residency_revision:Option<u64>,residency_changed:bool,residency_notices:u64,residency_gaps:u64,attachment_retired:u64,attachment_overflows:u64,
    resident_live_only:u64,resident_with_objects:u64,
    prior_unready:usize,resident_ready:bool,pending:Option<Pending>,frame:u64,attempt:u64,budget:Budget,
    // All scene, asset registry and dependency buffers charged at actual reserved capacity.
    _rows_charge:Reservation,_previous_charge:Reservation,_sources_charge:Reservation,_handles_charge:Reservation,_attachment_charge:Reservation,_keys_charge:Reservation,
}
impl Shadow{
    fn new(source_notice_bytes:usize)->Result<Self,String>{
        let mib=1024*1024;let budget=Budget::new(Limits{total:32*mib,classes:[24*mib,16*mib,0,0,0]}).map_err(|e|format!("{e:?}"))?;
        let attachment_charge=budget.reserve(Class::Frame,source_notice_bytes).map_err(|e|format!("{e:?}"))?;
        let mut runtime=Runtime::new().map_err(|e|format!("{e:?}"))?;
        runtime.transition(Event::Ready).map_err(|e|format!("{e:?}"))?;
        // Actual UIKit activation, not a fabricated startup state.
        let bridge=Bridge::new(&budget,CAP,MAX_DELTA,2).map_err(|e|format!("{e:?}"))?;
        let ids=IdentityRegistry::new(&budget,CAP).map_err(|e|format!("{e:?}"))?;
        let mut rows=Vec::<Record>::new();rows.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let rows_charge=budget.reserve(Class::Frame,rows.capacity()*std::mem::size_of::<Record>()).map_err(|e|format!("{e:?}"))?;
        let mut previous=Vec::<Record>::new();previous.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let previous_charge=budget.reserve(Class::Frame,previous.capacity()*std::mem::size_of::<Record>()).map_err(|e|format!("{e:?}"))?;
        let mut sources=Vec::<crate::platinum_published_assets::SourceBinding>::new();sources.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let sources_charge=budget.reserve(Class::Frame,sources.capacity()*std::mem::size_of::<crate::platinum_published_assets::SourceBinding>()).map_err(|e|format!("{e:?}"))?;
        let mut handles=Vec::<u64>::new();let mut previous_handles=Vec::<u64>::new();
        handles.try_reserve_exact(CAP).map_err(|e|e.to_string())?;previous_handles.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let handles_charge=budget.reserve(Class::Frame,(handles.capacity()+previous_handles.capacity())*std::mem::size_of::<u64>()).map_err(|e|format!("{e:?}"))?;
        let mut observed_keys=Vec::<u64>::new();observed_keys.try_reserve_exact(CAP*2).map_err(|e|e.to_string())?;
        let keys_charge=budget.reserve(Class::Frame,observed_keys.capacity()*std::mem::size_of::<u64>()).map_err(|e|format!("{e:?}"))?;
        let reconcile=Reconciler::new(&budget,MAX_DELTA).map_err(|e|format!("{e:?}"))?;
        let assets=AssetChanges::new(&budget,ASSET_CAP,ASSET_NOTICES).map_err(|e|format!("{e:?}"))?;
        let dependencies=Dependencies::new(&budget,CAP).map_err(|e|format!("{e:?}"))?;
        let candidates=Candidates::new(&budget,CAP).map_err(|e|format!("{e:?}"))?;
        let sparse=Sparse::new(&budget,SPARSE_REFS,SPARSE_PARTS,MAX_DELTA,SPARSE_WORK).map_err(|e|format!("{e:?}"))?;
        let staging=Staging::new(&budget,CAP,ASSET_CAP).map_err(|e|format!("{e:?}"))?;
        Ok(Self{runtime,lifecycle:LifecycleStamp::default(),bridge,ids,rows,previous,sources,handles,previous_handles,observed_keys,reconcile,anchor:None,assets,dependencies,asset_events:0,asset_missed:0,asset_faults:0,candidates,sparse,staging,object_notices:0,object_gaps:0,object_collect_us:0,object_duplicate_notices:0,object_dynamic_notices:0,residency_revision:None,residency_changed:false,residency_notices:0,residency_gaps:0,attachment_retired:0,attachment_overflows:0,resident_live_only:0,resident_with_objects:0,prior_unready:0,resident_ready:false,pending:None,frame:0,attempt:0,budget,_rows_charge:rows_charge,_previous_charge:previous_charge,_sources_charge:sources_charge,_handles_charge:handles_charge,_attachment_charge:attachment_charge,_keys_charge:keys_charge})
    }
    fn sync_lifecycle(&mut self)->bool{
        let stamp=winit::platform::ios::platinum_lifecycle_stamp();
        match self.lifecycle.observe(&mut self.runtime,stamp){
            Ok(true)=>{
                self.reset();
                crate::ios_platform::append_diagnostics(format!("Platinum shadow lifecycle stamp={stamp} phase={:?} frame={}\n",self.runtime.phase(),self.frame));
            }
            Ok(false)=>{},
            Err(e)=>{
                let _=self.runtime.transition(Event::Stop);self.reset();
                crate::ios_platform::append_diagnostics(format!("Platinum shadow lifecycle stopped error={e:?}\n"));
            }
        }
        self.runtime.phase()==Phase::Active
    }
    fn reset(&mut self){crate::platinum_land::reset();crate::platinum_published_assets::reset();crate::platinum_billboards::reset();crate::platinum_game_metal::world_reset();self.pending=None;self.bridge.invalidate();self.anchor=None;self.ids.clear();self.rows.clear();self.previous.clear();self.sources.clear();self.handles.clear();self.previous_handles.clear();self.assets.reset_for_baseline();self.dependencies.invalidate();self.candidates.clear();self.object_collect_us=0;self.residency_revision=None;self.residency_changed=false;self.prior_unready=0;self.resident_ready=false;self.observed_keys.clear();}
}
// Read only the producer's bounded current sample after render-resource
// preparation. No texture clone, raw handle, GPU readback or additional pass.
fn report_shadow_source(
    source:Res<bevy::pbr::PlatinumShadowSourceCapture>,
    views:Query<(&bevy::render::view::ExtractedView,&bevy::pbr::ViewShadowBindings,&bevy::pbr::ViewLightsUniformOffset)>,
){
    if !source.sampled{return;}
    let mut matched=0usize;let mut mismatch=0usize;let mut cascades=0usize;let mut invalid=0usize;let mut held=0usize;let mut local_holds=0usize;
    for s in source.views.iter().flatten(){
        if !views.get(s.render_view).is_ok_and(|(v,b,o)|s.matches_bindings(source.frame,v,b,o)){mismatch+=1;continue;}
        matched+=1;held+=s.hold_directional.count_ones()as usize;local_holds+=usize::from(s.hold_local);
        for l in 0..s.directional_count as usize{
            let Some((_,dir,normal,depth,overlap,soft))=s.directional_parameters(l)else{invalid+=1;continue;};
            if s.light_ids.get(l).is_none_or(|id|id.is_none())||!dir.is_finite()||![normal,depth,overlap,soft].iter().all(|v|v.is_finite()){invalid+=1;}
            // Stop at the first absent cascade; never infer texture contents.
            for c in 0..32{
                let Some((_,clip,texel,far))=s.cascade(l,c)else{break;};
                cascades+=1;if !clip.is_finite()||!texel.is_finite()||texel<=0.||!far.is_finite()||far<=0.{invalid+=1;}
            }
        }
    }
    crate::ios_platform::append_diagnostics(format!("Platinum phase4 shadow source frame={} matched_views={} mismatched_views={} cascades={} invalid={} held_bits={} local_hold_views={} overflow={} meaning=prepared_binding_identity_not_GPU_completion_or_visibility\n",source.frame,matched,mismatch,cascades,invalid,held,local_holds,source.overflow));
    use bevy::pbr::PlatinumLocalShadowKind as Kind;
    let mut kinds=[0usize;3];let mut prior_complete=0usize;let mut requested=0usize;let mut disabled=0usize;let mut static_faces=0usize;let mut negative=0usize;let mut local_invalid=0usize;let mut collisions=0usize;
    for (i,l) in source.locals.iter().flatten().enumerate(){
        kinds[match l.kind{Kind::PointNear=>0,Kind::PointFar=>1,Kind::Spot=>2}]+=1;
        let faces=l.expected_faces();
        prior_complete+=usize::from(l.prior_owner_faces==faces);
        requested+=(l.requested_hold_faces&faces).count_ones()as usize;
        static_faces+=((l.static_write_faces|l.static_composite_faces|l.static_quiet_faces)&faces).count_ones()as usize;
        disabled+=usize::from(!l.source_draw_enabled);
        negative+=usize::from(l.weighted_visibility(0.).is_some_and(|(display,_)|display<0.));
        let bound=source.views.iter().flatten().any(|v|match l.kind{
            Kind::PointNear=>v.point_texture==l.texture,
            Kind::PointFar=>v.far_texture==Some(l.texture),
            Kind::Spot=>v.directional_texture==l.texture,
        });
        if l.frame!=source.frame||!l.valid_layout()||!bound||(!l.source_draw_enabled&&l.prior_owner_faces!=faces){local_invalid+=1;}
        if source.locals[..i].iter().flatten().any(|p|p.texture==l.texture&&p.slot==l.slot&&p.kind==l.kind){collisions+=1;}
    }
    crate::ios_platform::append_diagnostics(format!("Platinum phase4 local shadow source frame={} seen={} near={} far={} spot={} prior_owner_complete={} requested_hold_faces={} disabled_draw={} static_policy_faces={} negative_display_weights={} invalid={} slot_collisions={} overflow={} meaning=global_source_slots_and_prior_records_not_completed_maps_or_cluster_membership\n",source.frame,source.local_seen,kinds[0],kinds[1],kinds[2],prior_complete,requested,disabled,static_faces,negative,local_invalid,collisions,source.local_overflow));
}
// The existing renderer owns both the texture and its hazard tracking. Run a
// tiny diagnostic on that same queue after the graph Submit set. No HAL/raw
// handles, CPU depth transfer, full map copy, wait or second shadow pass.
const PLATINUM_SHADOW_ACCESS_WGSL:&str=include_str!("platinum_shadow_access.wgsl");
// Storage layout: two vec4 headers, four 80-byte cascades, eight 80-byte
// cases. Explicit little-endian scalar encoding avoids Rust padding/ABI guesses.
const SHADOW_PACKET_BYTES:usize=992;
fn directional_shadow_packet(s:&bevy::pbr::PlatinumShadowSource)->Option<([u8;SHADOW_PACKET_BYTES],usize)>{
    let (_,direction,normal_bias,depth_bias,overlap,_)=s.directional_parameters(0)?;
    if !direction.is_finite()||direction.length_squared()<0.9||![normal_bias,depth_bias,overlap].iter().all(|v|v.is_finite())||!(0. ..1.).contains(&overlap){return None;}
    let mut cascades=[None;4];let mut count=0usize;let mut previous=0.;
    for (i,dst) in cascades.iter_mut().enumerate(){
        let Some((layer,clip,texel,far))=s.cascade(0,i)else{break;};
        if layer>=s.directional_layers||!clip.is_finite()||!clip.determinant().is_finite()||clip.determinant()==0.||!texel.is_finite()||texel<=0.||!far.is_finite()||far<=previous{return None;}
        *dst=Some((layer,clip,texel,far));previous=far;count+=1;
    }
    if count==0{return None;}
    let mut out=[0u8;SHADOW_PACKET_BYTES];
    let mut write=|offset:usize,values:&[f32]|{for (i,v) in values.iter().enumerate(){out[offset+4*i..offset+4*i+4].copy_from_slice(&v.to_le_bytes());}};
    write(0,&[direction.x,direction.y,direction.z,normal_bias]);
    write(16,&[depth_bias,overlap,count as f32,0.]);
    for (i,c) in cascades.iter().flatten().enumerate(){
        write(32+80*i,&c.1.to_cols_array());write(96+80*i,&[c.2,c.3,c.0 as f32,0.]);
    }
    // Independent CPU projection reference using f64 column-major products.
    let project=|c:(u32,Mat4,f32,f32),point:Vec3,n:Vec3|->Option<[f32;4]>{
        let p:[f64;4]=std::array::from_fn(|i|if i==3{1.}else{f64::from(point[i])+f64::from(normal_bias)*f64::from(c.2)*f64::from(n[i])+f64::from(depth_bias)*f64::from(direction[i])});
        let m=c.1.to_cols_array_2d();
        let q:[f64;4]=std::array::from_fn(|i|(0..4).map(|j|f64::from(m[j][i])*p[j]).sum());
        if !q.iter().all(|x|x.is_finite()){return None;}
        if q[3]<=0.{return Some([0.;4]);}
        let x=q[0]/q[3];let y=q[1]/q[3];let z=q[2]/q[3];
        if x.abs()>1.||y.abs()>1.||!(0. ..=1.).contains(&z){return Some([0.;4]);}
        Some([(x*0.5+0.5)as f32,(-y*0.5+0.5)as f32,z as f32,1.])
    };
    let mut cases=0usize;let mut in_bounds=0usize;
    for i in 0..count{
        let c=cascades[i]?;let lower=if i==0{0.}else{cascades[i-1]?.3};
        // Known clip-space interior point transformed through the real source
        // matrix. Synthetic receiver, not a claim of actual surface visibility.
        let world=c.1.inverse()*Vec4::new(0.17,-0.21,0.45,1.);
        if !world.is_finite()||world.w==0.{return None;}
        let point=world.truncate()/world.w;
        let n=direction.normalize();
        let blend_start=(1.-overlap)*c.3;
        let interior=(lower+blend_start.max(lower))*0.5;
        for (distance,weight) in [(interior,0.),((blend_start+ c.3)*0.5,0.5)]{
            if distance<lower||distance>=c.3||!distance.is_finite(){continue;}
            let actual_weight=if i+1<count&&overlap>0.&&distance>=blend_start{((distance-blend_start)/(c.3-blend_start)).clamp(0.,1.)}else{0.};
            if weight!=0.&&(i+1==count||overlap==0.){continue;}
            let a=project(c,point,n)?;
            let b=if actual_weight>0.{project(cascades[i+1]?,point,n)?}else{[0.;4]};
            in_bounds+=usize::from(a[3]==1.);
            let off=352+80*cases;
            write(off,&[point.x,point.y,point.z,distance]);write(off+16,&[n.x,n.y,n.z,0.]);
            write(off+32,&[i as f32,actual_weight,0.,0.]);write(off+48,&a);write(off+64,&b);cases+=1;
        }
    }
    if cases==0||in_bounds==0||cases>8{return None;}
    write(28,&[cases as f32]);Some((out,cases))
}

// Local receiver cases use light-relative coordinates to avoid losing precision
// at large world origins. Each packet is padded to the existing 992-byte buffer.
const LOCAL_SHADOW_ACCESS_WGSL:&str=include_str!("platinum_local_shadow_access.wgsl");
fn local_shadow_packet(l:&bevy::pbr::PlatinumLocalShadowSource,near_side:u32,side:u32)->Option<([u8;SHADOW_PACKET_BYTES],usize)>{
    use bevy::pbr::PlatinumLocalShadowKind as Kind;
    if !l.valid_layout()||near_side==0||side==0{return None;}
    let spot=l.kind==Kind::Spot;
    let scale=if l.kind==Kind::PointFar{f64::from(near_side)/f64::from(side)}else{1.};
    let mut out=[0u8;SHADOW_PACKET_BYTES];
    for (i,v) in [l.flags,l.slot,if spot{1}else{0},if spot{3}else{6}].iter().enumerate(){out[32+4*i..36+4*i].copy_from_slice(&v.to_le_bytes());}
    let mut write=|off:usize,values:&[f32]|{for (i,v) in values.iter().enumerate(){out[off+4*i..off+4*i+4].copy_from_slice(&v.to_le_bytes());}};
    write(0,&l.custom_data.to_array());write(16,&[l.depth_bias,l.normal_bias,l.near_z,l.spot_tan]);
    write(48,&[near_side as f32,l.weight(),scale as f32,0.]);
    let norm=|v:[f64;3]|->Option<[f64;3]>{let len=v.iter().map(|x|x*x).sum::<f64>().sqrt();(len.is_finite()&&len>0.).then(||v.map(|x|x/len))};
    let distance=(f64::from(l.range)*0.4).max(f64::from(l.near_z)*4.);
    if distance>=f64::from(l.range)||!distance.is_finite(){return None;}
    let mut axes=[[1.,0.13,-0.19],[-1.,0.13,0.19],[0.13,1.,0.19],[0.13,-1.,-0.19],[0.13,0.19,1.],[-0.13,0.19,-1.]];
    let mut forward=[0.;3];let mut right=[0.;3];let mut up=[0.;3];
    if spot{
        if l.spot_tan<=0.{return None;}
        let x=f64::from(l.custom_data.x);let z=f64::from(l.custom_data.y);
        let y=(1.-x*x-z*z).max(0.).sqrt()*if l.flags&2!=0{-1.}else{1.};
        forward=[-x,-y,-z];
        let sign=1f64.copysign(forward[2]);let a=-1./(sign+forward[2]);let b=forward[0]*forward[1]*a;
        right=[1.+sign*forward[0]*forward[0]*a,sign*b,-sign*forward[0]];
        up=[b,sign+forward[1]*forward[1]*a,-forward[1]];
        for (i,(u,v)) in [(0.,0.),(0.17,-0.23),(-0.19,0.13)].into_iter().enumerate(){axes[i]=std::array::from_fn(|j|-forward[j]+f64::from(l.spot_tan)*(u*right[j]+v*up[j]));}
    }
    let count=if spot{3}else{6};
    let dot=|a:[f64;3],b:[f64;3]|->f64{(0..3).map(|j|a[j]*b[j]).sum()};
    for i in 0..count{
        // Quantize inputs to the actual packet precision before the CPU reference.
        let p=axes[i].map(|v|(v*distance)as f32);
        let p64=p.map(f64::from);let toward=norm(p64.map(|v|-v))?;
        let n=toward.map(|v|v as f32);let n64=n.map(f64::from);
        let dist=if spot{dot(forward,p64.map(|v|-v))}else{p64.iter().map(|v|v.abs()).fold(0.,f64::max)};
        let q:[f64;3]=std::array::from_fn(|j|p64[j]+f64::from(l.depth_bias)*toward[j]+f64::from(l.normal_bias)*scale*dist*n64[j]);
        let expected=if spot{
            let z=-dot(q,forward);
            if z<=0.{return None;}
            let f=1./(f64::from(l.spot_tan)*z);
            [0.5+0.5*dot(q,right)*f,0.5-0.5*dot(q,up)*f,f64::from(l.near_z)/z,1.]
        }else{
            let major=q.iter().map(|v|v.abs()).fold(0.,f64::max);
            let dir=norm([q[0],q[1],-q[2]])?;
            let zw0=-major*f64::from(l.custom_data.x)+f64::from(l.custom_data.z);
            let zw1=-major*f64::from(l.custom_data.y)+f64::from(l.custom_data.w);
            [dir[0],dir[1],dir[2],zw0/zw1]
        };
        if !expected.iter().all(|v|v.is_finite())||if spot{expected[..3].iter().any(|v|!(0. ..=1.).contains(v))}else{!(0. ..=1.).contains(&expected[3])}{return None;}
        let off=64+48*i;
        write(off,&[p[0],p[1],p[2],0.]);write(off+16,&[n[0],n[1],n[2],0.]);write(off+32,&expected.map(|v|v as f32));
    }
    Some((out,count))
}
#[derive(Default)]
struct ShadowAccessProbe{
    pipeline:Option<wgpu::ComputePipeline>,
    point_pipeline:Option<wgpu::ComputePipeline>,
    spot_pipeline:Option<wgpu::ComputePipeline>,
    next_kind:usize,
    result:Option<wgpu::Buffer>,
    packet:Option<wgpu::Buffer>,
    readback:Option<wgpu::Buffer>,
    pending:Option<(u64,&'static str,std::sync::Arc<std::sync::atomic::AtomicU8>)>,
    last_frame:u64,submitted:u64,completed:u64,failed:u64,skipped:u64,
}
fn prove_shadow_access(
    source:Res<bevy::pbr::PlatinumShadowSourceCapture>,
    views:Query<(&bevy::render::view::ExtractedView,&bevy::pbr::ViewShadowBindings,&bevy::pbr::ViewLightsUniformOffset)>,
    device:Res<bevy::render::renderer::RenderDevice>,
    queue:Res<bevy::render::renderer::RenderQueue>,
    samplers:Option<Res<bevy::pbr::ShadowSamplers>>,
    mut probe:Local<ShadowAccessProbe>,
){
    use std::sync::{Arc,atomic::{AtomicU8,Ordering}};
    let p=&mut *probe;
    if let Some((frame,mode,state))=&p.pending{
        let status=state.load(Ordering::Acquire);
        if status==0{return;}
        let frame=*frame;let mode=*mode;
        p.pending=None;
        if status==1{p.completed+=1;}else{p.failed+=1;}
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 same_queue_shadow completion_frame={frame} mode={mode} valid={status} submitted={} completed={} failed={} meaning=ordered_GPU_probe_completion_not_gameplay_visibility_parity\n",p.submitted,p.completed,p.failed));
    }
    if !source.sampled||source.frame==p.last_frame||p.failed>=3{return;}
    p.last_frame=source.frame;
    // The original shadow array can be reused across camera views. Admit
    // only a single exact view and a freshly drawn directional layer zero.
    let mut candidates=source.views.iter().flatten();
    let Some(s)=candidates.next()else{return;};
    if source.overflow||candidates.next().is_some(){p.skipped+=1;return;}
    let Ok((v,b,o))=views.get(s.render_view)else{p.skipped+=1;return;};
    if !s.matches_bindings(source.frame,v,b,o)||b.directional_light_depth_texture.format()!=wgpu::TextureFormat::Depth32Float||
        !b.directional_light_depth_texture.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING){p.skipped+=1;return;}
    let Some(samplers)=samplers else{p.skipped+=1;return;};
    use bevy::pbr::PlatinumLocalShadowKind as Kind;
    let near_side=b.point_light_depth_texture.width();
    // Fair rotation between supported modes; missing or inadmissible modes do
    // not starve the others. Only one sample uses the shared status buffers.
    let mut selected=None;
    // Receipts are checked only at the post-submit boundary, not during preparation.
    let mut receipt_complete=0usize;let mut receipt_missing=0usize;let mut receipt_quiet=0usize;let mut receipt_failed=0usize;let mut receipt_copy=0usize;
    for l in source.locals.iter().flatten(){
        if let Some(r)=source.local_receipt(l){
            receipt_complete+=usize::from(r.complete(l.expected_faces()));
            receipt_missing+=(l.expected_faces()&!r.written).count_ones()as usize;
            receipt_quiet+=r.quiet.count_ones()as usize;receipt_copy+=r.static_copy.count_ones()as usize;
            receipt_failed+=(r.failed|r.mismatch).count_ones()as usize;
        }
    }
    crate::ios_platform::append_diagnostics(format!("Platinum phase4 local shadow receipts frame={} encoded_complete_lights={} missing_faces={} quiet_faces={} static_copies={} failed_or_mismatched_faces={} meaning=encoded_not_GPU_completed\n",source.frame,receipt_complete,receipt_missing,receipt_quiet,receipt_copy,receipt_failed));
    for offset in 0..4{
        let kind=(p.next_kind+offset)%4;
        if kind==0{
            if s.hold_directional==0&&s.cascade(0,0).is_some_and(|c|c.0==0){
                if let Some((packet,cases))=directional_shadow_packet(s){selected=Some((kind,packet,cases,None));break;}
            }
            continue;
        }
        if source.local_overflow||((kind==1||kind==2)&&cfg!(target_abi="sim")){continue;}
        let expected=match kind{1=>Kind::PointNear,2=>Kind::PointFar,_=>Kind::Spot};
        for l in source.locals.iter().flatten(){
            if l.frame!=source.frame||l.kind!=expected||!l.source_draw_enabled||l.requested_hold_faces!=0||
                !source.local_receipt(l).is_some_and(|r|r.complete(l.expected_faces()))||
                (l.static_write_faces|l.static_composite_faces|l.static_quiet_faces)!=0||
                source.locals.iter().flatten().any(|o|o.gpu_index!=l.gpu_index&&o.kind==l.kind&&o.slot==l.slot&&o.texture==l.texture){continue;}
            let matches=match expected{Kind::PointNear=>l.texture==s.point_texture,Kind::PointFar=>s.far_texture==Some(l.texture),Kind::Spot=>l.texture==s.directional_texture};
            if !matches{continue;}
            // For far cubes the GPU checks the true texture dimensions against
            // the exact producer-side size; never infer it from a near slot.
            if let Some((packet,cases))=local_shadow_packet(l,near_side,l.side){selected=Some((kind,packet,cases,Some(l)));break;}
        }
        if selected.is_some(){break;}
    }
    let Some((kind,packet,cases,local))=selected else{p.skipped+=1;return;};
    p.next_kind=(kind+1)%4;
    let mode=["directional","near_point","far_point","spot"][kind];
    let d=device.wgpu_device();
    let pipeline_slot=match kind{0=>&mut p.pipeline,3=>&mut p.spot_pipeline,_=>&mut p.point_pipeline};
    if pipeline_slot.is_none(){
        let shader=d.create_shader_module(wgpu::ShaderModuleDescriptor{
            label:Some("Platinum shadow access status"),source:wgpu::ShaderSource::Wgsl(if kind==0{PLATINUM_SHADOW_ACCESS_WGSL}else{LOCAL_SHADOW_ACCESS_WGSL}.into()),
        });
        let pipeline=d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor{
            label:Some("Platinum same queue shadow access"),layout:None,module:&shader,entry_point:Some(match kind{0=>"verify",3=>"verify_spot",_=>"verify_point"}),
            compilation_options:Default::default(),cache:None,
        });
        *pipeline_slot=Some(pipeline);
    }
    if p.result.is_none(){
        p.result=Some(d.create_buffer(&wgpu::BufferDescriptor{label:Some("Platinum shadow status"),size:8,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_SRC,mapped_at_creation:false}));
        p.readback=Some(d.create_buffer(&wgpu::BufferDescriptor{label:Some("Platinum shadow status readback"),size:8,usage:wgpu::BufferUsages::MAP_READ|wgpu::BufferUsages::COPY_DST,mapped_at_creation:false}));
        p.packet=Some(d.create_buffer(&wgpu::BufferDescriptor{label:Some("Platinum cascade packet"),size:SHADOW_PACKET_BYTES as u64,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_DST,mapped_at_creation:false}));
    }
    let (Some(pipeline),Some(result),Some(readback),Some(packet_buffer))=(pipeline_slot.as_ref(),&p.result,&p.readback,&p.packet)else{return;};
    queue.write_buffer(packet_buffer,0,&packet);
    let (binding,texture,comparison)=match kind{
        1=>(4,&b.point_light_depth_texture_view,&samplers.point_light_comparison_sampler),
        2=>(4,&b.nvf_point_light_far_depth_texture_view,&samplers.point_light_comparison_sampler),
        _=>(0,&b.directional_light_depth_texture_view,&samplers.directional_light_comparison_sampler),
    };
    let bindings=d.create_bind_group(&wgpu::BindGroupDescriptor{
        label:Some("Platinum exact current shadow bindings"),layout:&pipeline.get_bind_group_layout(0),
        entries:&[
            wgpu::BindGroupEntry{binding,resource:wgpu::BindingResource::TextureView(texture)},
            wgpu::BindGroupEntry{binding:1,resource:result.as_entire_binding()},
            wgpu::BindGroupEntry{binding:2,resource:packet_buffer.as_entire_binding()},
            wgpu::BindGroupEntry{binding:3,resource:wgpu::BindingResource::Sampler(comparison)},
        ],
    });
    let mut encoder=d.create_command_encoder(&wgpu::CommandEncoderDescriptor{label:Some("Platinum post-shadow access")});
    {
        let mut pass=encoder.begin_compute_pass(&wgpu::ComputePassDescriptor{label:Some("Platinum shadow access"),timestamp_writes:None});
        pass.set_pipeline(pipeline);pass.set_bind_group(0,&bindings,&[]);pass.dispatch_workgroups(1,1,1);
    }
    encoder.copy_buffer_to_buffer(result,0,readback,0,8);
    queue.submit([encoder.finish()]);
    let status=Arc::new(AtomicU8::new(0));
    let done=status.clone();let owned=readback.clone();
    readback.slice(..).map_async(wgpu::MapMode::Read,move |r|{
        let mut valid=false;
        if r.is_ok(){
            if let Ok(data)=owned.slice(..).get_mapped_range(){
                valid=data.len()==8&&data[..4]==0x504c4154u32.to_le_bytes()&&data[4..8]==0x53484457u32.to_le_bytes();
                drop(data);
            }
            owned.unmap();
        }
        done.store(if valid{1}else{2},Ordering::Release);
    });
    p.pending=Some((source.frame,mode,status));p.submitted+=1;
    crate::ios_platform::append_diagnostics(format!("Platinum phase4 same_queue_shadow submitted_frame={} mode={mode} local_index={:?} submitted={} skipped={} cases={} bytes_readback=8 meaning=synthetic_receivers_live_shadow_resources_no_depth_export\n",source.frame,local.map(|l|l.gpu_index),p.submitted,p.skipped,cases));
}
pub(crate) fn install(app:&mut App){
    let start=Instant::now();
    let attachments=match PlatinumAttachmentEvents::new(ATTACHMENT_NOTICES){Ok(q)=>q,Err(e)=>{crate::ios_platform::append_diagnostics(format!("Platinum shadow CPU-closure attachment allocation failed: {e}\n"));return;}};
    let residency=match PlatinumResidencyHistory::new(RESIDENCY_NOTICES){Ok(q)=>q,Err(e)=>{crate::ios_platform::append_diagnostics(format!("Platinum shadow residency allocation failed: {e}\n"));return;}};
    if !app.world().contains_resource::<PhysState>(){
        crate::ios_platform::append_diagnostics("Platinum shadow physics resource unavailable\n".to_string());return;
    }
    let shadow=match Shadow::new(attachments.reserved_bytes()+residency.reserved_bytes()){Ok(s)=>s,Err(e)=>{crate::ios_platform::append_diagnostics(format!("Platinum shadow CPU-closure disabled: {e}\n"));return;}};
    crate::ios_platform::append_diagnostics(format!("Platinum shadow CPU-closure enabled scope=rigid_placed_physics_cell capacity={CAP} stride={STRIDE} setup_us={} managed_bytes={} asset_capacity={ASSET_CAP} asset_notices={ASSET_NOTICES}\n",
        start.elapsed().as_micros(),shadow.budget.snapshot().current));
    app.world_mut().resource_mut::<PhysState>().install_platinum_residency(residency);
    app.insert_non_send(shadow);
    app.insert_resource(attachments);
    if crate::ios_platform::platinum_phase4_live_enabled(){
        crate::platinum_game_metal::capture_dfg_source(app);
        use bevy::render::{RenderApp,Render,RenderSystems,renderer::{RenderGraph,RenderGraphSystems}};
        if let Some(render)=app.get_sub_app_mut(RenderApp){
            render.init_resource::<bevy::pbr::PlatinumShadowSourceCapture>()
                .add_systems(Render,report_shadow_source.in_set(RenderSystems::PrepareResourcesFlush))
                .add_systems(RenderGraph,prove_shadow_access.in_set(RenderGraphSystems::Finish));
        }
    }
    app.init_resource::<PlatinumWorldEpoch>();
    app.add_schedule(Schedule::new(ShadowCapture));
    app.world_mut().resource_mut::<MainScheduleOrder>().insert_after(Last,ShadowCapture);
    app.add_systems(First,begin);
    app.add_systems(ShadowCapture,(collect_asset_events,collect_attachment_and_residency,collect_object_changes,capture).chain());
}
fn eligible(state:&State<PlayState>,loading:&Loading,menu:Option<&MainMenu>,sim:&SimState,phys:&PhysState,location:Location)->bool{
    *state.get()==PlayState::Playing&&!loading.active()&&!menu.is_some_and(|m|m.open)&&
    sim.world.created_epoch()!=0&&phys.player.is_some()&&phys.worldspace==location.world&&phys.loading_done()
}
fn begin(mut shadow:NonSendMut<Shadow>,state:Res<State<PlayState>>,loading:Res<Loading>,menu:Option<Res<MainMenu>>,
    sim:Res<SimState>,phys:Res<PhysState>,location:Res<Location>,epoch:Res<PlatinumWorldEpoch>){
    let s=&mut *shadow;s.frame=s.frame.saturating_add(1);
    if !s.sync_lifecycle(){return;}
    let Some(source_epoch)=epoch.serial()else{if s.anchor.is_some()||s.pending.is_some(){s.reset();}return;};
    let ready=eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location);
    let anchor=(*location,sim.world.created_epoch(),source_epoch);
    // First checks every frame. Source marker is advanced before the actual
    // save/travel mutation. UIKit lifecycle is separately checked, but this is not a general
    // producer completeness claim; no presentation retained between samples.
    if s.pending.is_some()||s.anchor.is_some_and(|a|!ready||a!=anchor){s.reset();}
    if !ready||s.frame%STRIDE!=0{return;}
    if s.anchor.is_none(){
        let Ok(tx)=s.runtime.begin_world_transition()else{return;};
        if s.runtime.finish_world_transition(&tx).is_err(){return;}
        s.anchor=Some(anchor);
    }
    let Ok(cap)=s.bridge.begin(&s.runtime,Mode::Playing,true)else{s.reset();return;};
    s.pending=Some(Pending{cap,location:*location,created_epoch:anchor.1,source_epoch:anchor.2});
}
fn columns(t:&GlobalTransform)->[[f32;3];4]{
    let a=t.affine();
    [a.matrix3.x_axis.to_array(),a.matrix3.y_axis.to_array(),a.matrix3.z_axis.to_array(),a.translation.to_array()]
}
// Preserve entire opaque generational index or UUID. Namespace separates
// concrete type and representation; never truncate to index or hash.
fn asset_identity<T:Asset>(id:AssetId<T>,namespace:u32)->AssetIdentity{
    match id{
        AssetId::Index{index,..}=>AssetIdentity{namespace,bits:u128::from(index.to_bits())},
        AssetId::Uuid{uuid}=>AssetIdentity{namespace:namespace+1,bits:uuid.as_u128()},
    }
}
fn apply_events<T:Asset>(assets:&mut AssetChanges,events:&Messages<AssetEvent<T>>,cursor:&mut MessageCursor<AssetEvent<T>>,namespace:u32)->Result<(),&'static str>{
    for event in cursor.read(events){
        let (id,kind)=match *event{
            AssetEvent::Added{id}=>(id,AssetChange::Added),
            AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}=>(id,AssetChange::Modified),
            // Unused is conservatively treated as revoked; a later CPU
            // observation allocates a fresh key if the asset still exists.
            AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,AssetChange::Removed),
        };
        assets.event(asset_identity(id,namespace),kind).map_err(|_|"asset_event_intake")?;
    }
    Ok(())
}
fn collect_asset_events(mut shadow:NonSendMut<Shadow>,
    mesh_events:Res<Messages<AssetEvent<Mesh>>>,mat_events:Res<Messages<AssetEvent<NifMaterial>>>,
    mut mesh_cursor:Local<MessageCursor<AssetEvent<Mesh>>>,mut mat_cursor:Local<MessageCursor<AssetEvent<NifMaterial>>>,
    image_events:Res<Messages<AssetEvent<Image>>>,mut upload_mat_cursor:Local<MessageCursor<AssetEvent<NifMaterial>>>,folded_events:Option<Res<Messages<AssetEvent<crate::terrain::TerrainMaterial>>>>,board_events:Option<Res<Messages<AssetEvent<crate::tree::BillboardMaterial>>>>,
    (live_meshes,live_images,live_folded,live_boards):(Res<Assets<Mesh>>,Res<Assets<Image>>,Option<Res<Assets<crate::terrain::TerrainMaterial>>>,Option<Res<Assets<crate::tree::BillboardMaterial>>>)){
    let s=&mut *shadow;
    crate::platinum_published_assets::events(&s.runtime,&mesh_events,&image_events,&mat_events,&mut upload_mat_cursor,&live_meshes,&live_images);
    crate::platinum_land::events(&s.runtime,&mesh_events,&image_events,folded_events.as_deref(),&live_meshes,&live_images,live_folded.as_deref());
    crate::platinum_billboards::events(&s.runtime,&mesh_events,&image_events,board_events.as_deref(),&live_meshes,&live_images,live_boards.as_deref());
    // Drain/advance every frame, including non-sample frames. No event
    // history needed without an admitted segment or pending capture.
    let missed=mesh_cursor.missed_messages(&mesh_events).saturating_add(mat_cursor.missed_messages(&mat_events));
    let count=mesh_cursor.len(&mesh_events).saturating_add(mat_cursor.len(&mat_events));
    s.asset_missed=s.asset_missed.saturating_add(missed as u64);
    s.asset_events=s.asset_events.saturating_add(count as u64);
    if s.anchor.is_none(){
        mesh_cursor.clear(&mesh_events);mat_cursor.clear(&mat_events);return;
    }
    let failure=if missed!=0{Some("asset_event_gap")}else if count>MAX_ASSET_EVENTS_PER_FRAME{Some("asset_event_frame_limit")}else{
        apply_events(&mut s.assets,&mesh_events,&mut mesh_cursor,1)
            .and_then(|_|apply_events(&mut s.assets,&mat_events,&mut mat_cursor,3)).err()
    };
    if let Some(reason)=failure{
        mesh_cursor.clear(&mesh_events);mat_cursor.clear(&mat_events);
        s.asset_faults=s.asset_faults.saturating_add(1);s.reset();
        crate::ios_platform::append_diagnostics(format!("Platinum shadow CPU-closure event_reset frame={} reason={reason} events={count} missed={missed}\n",s.frame));
    }
}
// Each existing membership revision bump now has an exact FormID notice.
// A missed or overwritten range disqualifies the sparse audit; the full
// scan still publishes. No world reset for ordinary streaming.
// RefVisual replacement hook supplies actual lifetime events, including ABA.
fn collect_attachment_and_residency(mut shadow:NonSendMut<Shadow>,phys:Res<PhysState>,
    mut attachments:ResMut<PlatinumAttachmentEvents>){
    let s=&mut *shadow;
    if attachments.overflowed(){
        s.attachment_overflows=s.attachment_overflows.saturating_add(1);
        s.reset();attachments.drain().for_each(drop);return;
    }
    if s.anchor.is_none(){attachments.drain().for_each(drop);return;}
    let Some(revision)=phys.platinum_residency_revision()else{
        s.residency_gaps=s.residency_gaps.saturating_add(1);s.candidates.invalidate();
        // Continue actual attachment retirement even with unknown residency.
        for handle in attachments.drain(){if s.ids.detach(handle).is_some(){s.attachment_retired=s.attachment_retired.saturating_add(1);}}
        return;
    };
    if let Some(old)=s.residency_revision.filter(|&old|old!=revision){
        s.residency_changed=true;
        // Created references are out of the current rigid placed scope.
        // Nonetheless consume their revision notices to detect gaps.
        let candidates=&mut s.candidates;
        match phys.platinum_residency_since(old,|id|{
            fnv_sim::FormId(id).is_dynamic()||candidates.note(id).is_ok()
        }){
            Some(n)=>s.residency_notices=s.residency_notices.saturating_add(n as u64),
            None=>{s.residency_gaps=s.residency_gaps.saturating_add(1);s.candidates.invalidate();}
        }
    }
    s.residency_revision=Some(revision);
    for handle in attachments.drain(){
        // Old committed rows stay available to reconciliation; only the
        // attachment identity is retired. A reinsert gets a fresh part.
        if let Some(id)=s.ids.detach(handle){
            s.attachment_retired=s.attachment_retired.saturating_add(1);
            let _=s.candidates.note(id.reference);
        }
    }
}

// Changed filters observe final ECS change ticks, not every intermediate
// write. Bevy may still visit matched archetypes; cost is measured separately.
// RemovedComponents readers are independent. No proof of all hidden ABA or
// physical residency changes; audit uncovered full-snapshot changes below.
type ChangedVisuals<'w,'s>=Query<'w,'s,(Entity,&'static RefVisual,Has<DrawOnly>,Has<SkinnedMesh>,Has<MorphUser>,Ref<'static,Mesh3d>,Option<Ref<'static,MeshMaterial3d<NifMaterial>>>),(With<Mesh3d>,Or<(
    Changed<RefVisual>,Changed<Mesh3d>,Changed<MeshMaterial3d<NifMaterial>>,
    Changed<GlobalTransform>,Changed<Aabb>,Changed<InheritedVisibility>,
    Changed<DrawOnly>,Changed<SkinnedMesh>,Changed<MorphUser>)>)>;
// Deduplicate at the collection boundary. Dynamic form IDs cannot enter the
// current placed-reference registry; previously attached owners are still retired.
fn note_candidate(s:&mut Shadow,id:u32){
    if fnv_sim::FormId(id).is_dynamic(){s.object_dynamic_notices=s.object_dynamic_notices.saturating_add(1);return;}
    if s.candidates.incomplete(){return;}
    if s.candidates.contains(id){s.object_duplicate_notices=s.object_duplicate_notices.saturating_add(1);return;}
    let _=s.candidates.note(id);
}
fn note_removed<T:Component>(s:&mut Shadow,removed:&mut RemovedComponents<T>,live:&Query<&RefVisual>,count:&mut usize,retire:bool){
    // Bound work before iterating; cursor loss can hide a lifetime change.
    // Reset instead of silently skipping removal of a committed attachment.
    if s.anchor.is_none(){removed.clear();return;}
    let missed=removed.messages().map_or(0,|m|removed.reader().missed_messages(m));
    let unread=removed.len();
    if missed!=0||unread>MAX_OBJECT_NOTICES_PER_FRAME.saturating_sub(*count){
        s.object_gaps=s.object_gaps.saturating_add(missed as u64).saturating_add(1);
        removed.clear();s.reset();return;
    }
    for entity in removed.read(){
        *count+=1;
        // Even if candidate coverage is incomplete, retire any observed
        // mesh/material attachment removal. Full publication is authoritative.
        let old=if retire{s.ids.detach(entity.to_bits())}else{s.ids.get(entity.to_bits())};
        if let Some(old)=old{
            if retire{s.attachment_retired=s.attachment_retired.saturating_add(1);}
            let _=s.candidates.note(old.reference);
        }
        if s.candidates.incomplete(){continue;}
        if let Ok(now)=live.get(entity){note_candidate(s,now.0);}
    }
}
fn collect_object_changes(mut shadow:NonSendMut<Shadow>,changed:ChangedVisuals,live:Query<&RefVisual>,sim:Res<SimState>,
    changed_refs:Res<Messages<RefChanged>>,reposed_refs:Option<Res<Messages<RefRepose>>>,
    mut changes:Local<MessageCursor<RefChanged>>,mut reposes:Local<MessageCursor<RefRepose>>,
    (mut removed_ref,mut removed_mesh,mut removed_mat,mut removed_gt,mut removed_aabb,mut removed_vis,mut removed_draw,mut removed_skin,mut removed_morph):
        (RemovedComponents<RefVisual>,RemovedComponents<Mesh3d>,RemovedComponents<MeshMaterial3d<NifMaterial>>,RemovedComponents<GlobalTransform>,RemovedComponents<Aabb>,RemovedComponents<InheritedVisibility>,RemovedComponents<DrawOnly>,RemovedComponents<SkinnedMesh>,RemovedComponents<MorphUser>)){
    let start=Instant::now();let s=&mut *shadow;let mut count=0usize;
    let missed=changes.missed_messages(&changed_refs).saturating_add(reposed_refs.as_deref().map_or(0,|m|reposes.missed_messages(m)));
    s.object_gaps=s.object_gaps.saturating_add(missed as u64);
    if s.anchor.is_none()||missed!=0{
        changes.clear(&changed_refs);if let Some(m)=reposed_refs.as_deref(){reposes.clear(m);}
        if missed!=0&&s.anchor.is_some(){s.candidates.invalidate();}
    }else{
        let unread=changes.len(&changed_refs).saturating_add(reposed_refs.as_deref().map_or(0,|m|reposes.len(m)));
        if unread>MAX_OBJECT_NOTICES_PER_FRAME{
            s.candidates.invalidate();changes.clear(&changed_refs);if let Some(m)=reposed_refs.as_deref(){reposes.clear(m);}
        }else{
            for m in changes.read(&changed_refs){count+=1;note_candidate(s,m.form_id);}
            if let Some(m)=reposed_refs.as_deref(){for r in reposes.read(m){count+=1;note_candidate(s,r.form_id);}}
        }
    }
    if s.anchor.is_some(){
        for (entity,reference,draw_only,skinned,morph,mesh,material) in &changed{
            count+=1;if count>MAX_OBJECT_NOTICES_PER_FRAME{s.reset();break;}
            // Conservatively retire observed handle-component writes, even
            // A->B->A coalesced into one change tick. Actual asset revisions
            // are separately recorded. False positives are safe rebinds.
            if mesh.is_changed()||material.as_ref().is_some_and(|m|m.is_changed()){
                if let Some(old)=s.ids.detach(entity.to_bits()){
                    s.attachment_retired=s.attachment_retired.saturating_add(1);
                    let _=s.candidates.note(old.reference);
                }
            }
            if s.candidates.incomplete(){continue;}
            // Already-dirty reference: no repeated actor/registry classification.
            // Handle retirement above always runs before this fast path.
            if s.candidates.contains(reference.0){s.object_duplicate_notices=s.object_duplicate_notices.saturating_add(1);continue;}
            // Avoid filling the candidate set with already-excluded objects.
            // Previously admitted entities must still report a transition
            // into an excluded class (e.g. new DrawOnly or morph).
            if s.ids.get(entity.to_bits()).is_none()&&
                (draw_only||skinned||morph||fnv_sim::FormId(reference.0).is_dynamic()||sim.is_actor(reference.0)||sim.refs.get(fnv_sim::FormId(reference.0)).is_none()){continue;}
            note_candidate(s,reference.0);
        }
    }
    note_removed(s,&mut removed_ref,&live,&mut count,true);note_removed(s,&mut removed_mesh,&live,&mut count,true);
    note_removed(s,&mut removed_mat,&live,&mut count,true);note_removed(s,&mut removed_gt,&live,&mut count,false);
    note_removed(s,&mut removed_aabb,&live,&mut count,false);note_removed(s,&mut removed_vis,&live,&mut count,false);
    note_removed(s,&mut removed_draw,&live,&mut count,false);note_removed(s,&mut removed_skin,&live,&mut count,false);
    note_removed(s,&mut removed_morph,&live,&mut count,false);
    s.object_notices=s.object_notices.saturating_add(count as u64);
    if s.anchor.is_some(){s.object_collect_us=s.object_collect_us.saturating_add(start.elapsed().as_micros().min(u128::from(u64::MAX))as u64);}
}
type MeshQuery<'w,'s>=Query<'w,'s,(Entity,Option<&'static RefVisual>,&'static Mesh3d,
    Option<&'static MeshMaterial3d<NifMaterial>>,Option<&'static GlobalTransform>,Option<&'static Aabb>,
    Option<&'static InheritedVisibility>,Has<DrawOnly>,Has<SkinnedMesh>,Has<MorphUser>),With<Mesh3d>>;
// Targeted retrieval through the actual gameplay reference cache BEFORE the
// full scan. New IDs/keys are staged exclusively, never published here.
// A failed sparse observation rolls back additions before the full fallback.
#[allow(clippy::too_many_arguments)]
fn observe_reference(reference:u32,out:&mut [Record],cache:&VisualRootCache,
    visuals:&MeshQuery,sim:&SimState,phys:&PhysState,meshes:&Assets<Mesh>,
    materials:&Assets<NifMaterial>,tx:&mut Transaction<'_>,
    space:platinum_runtime::scene::Space,lookups:&mut usize)->Result<usize,()>{
    let form=fnv_sim::FormId(reference);
    if form.is_dynamic()||sim.is_actor(reference)||sim.refs.get(form).is_none(){return Ok(0);}
    let Some(cell)=phys.ref_cell.get(&reference).copied()else{return Ok(0);};
    if !phys.cells.contains_key(&cell){return Ok(0);}
    let cell=match cell{PhysCell::Exterior(x,y)=>SourceCell::Exterior{worldspace:phys.worldspace,x,y},PhysCell::Interior(cell)=>SourceCell::Interior{cell}};
    let entities=cache.entities(reference);
    if entities.len()>SPARSE_LOOKUPS.saturating_sub(*lookups){return Err(());}
    let mut n=0;
    for &entity in entities{
        *lookups+=1;
        // Cache includes nonmesh roots, lights and draw-only entities.
        let Ok((e,owner,mesh,material,gt,aabb,visible,draw_only,skinned,morph))=visuals.get(entity)else{continue;};
        if owner.is_none_or(|r|r.0!=reference){return Err(());}
        if draw_only||skinned||morph{continue;}
        let (Some(mat),Some(gt),Some(aabb),Some(visible))=(material,gt,aabb,visible)else{continue;};
        if meshes.get(mesh.id()).is_none()||materials.get(mat.0.id()).is_none(){continue;}
        let id=tx.attach(e.to_bits(),Owner{kind:IdentityKind::Placed,reference,incarnation:0}).map_err(|_|())?;
        let mesh=tx.observe(asset_identity(mesh.id(),1)).map_err(|_|())?;
        let material=tx.observe(asset_identity(mat.0.id(),3)).map_err(|_|())?;
        let logical=sim.present(reference)&&visible.get();
        let visual=Visual{id,cell,kind:if phys.placed_dynamic.contains_key(&reference){VisualKind::Dynamic}else{VisualKind::Static},
            world_columns:columns(gt),geometry:Geometry::Rigid{center:aabb.center.to_array(),half_extents:aabb.half_extents.to_array()},
            presence:Presence{gameplay_resident:true,logical_visible:logical,draw_only:false,prepared:false,drawable:false,pick_proxy:logical},
            mesh:Some(mesh),material:Some(material)};
        let row=legacy::convert(space,visual).map_err(|_|())?.record;
        *out.get_mut(n).ok_or(())?=row;n+=1;
    }
    out[..n].sort_unstable_by_key(|r|r.id);Ok(n)
}
#[derive(Default)]
struct Counts{visited:usize,non_ref:usize,draw_only:usize,actor_or_created:usize,unresident:usize,unsupported:usize,unready:usize,converted:usize}
fn capture(mut shadow:NonSendMut<Shadow>,
    state:Res<State<PlayState>>,loading:Res<Loading>,menu:Option<Res<MainMenu>>,
    sim:Res<SimState>,phys:Res<PhysState>,location:Res<Location>,epoch:Res<PlatinumWorldEpoch>,
    cameras:Query<(&Camera,&GlobalTransform,&Projection,Option<&RenderLayers>,Option<&AmbientLight>,Option<&Exposure>),With<PlayerCamera>>,
    // Group immutable asset stores into one Bevy SystemParam tuple; the
    // capture system must remain within Bevy's function-parameter arity limit.
    visuals:MeshQuery,(meshes,materials,images):(Res<Assets<Mesh>>,Res<Assets<NifMaterial>>,Res<Assets<Image>>),cache:Option<Res<VisualRootCache>>,land:crate::platinum_land::LandQuery,folded:Option<Res<Assets<crate::terrain::TerrainMaterial>>>,boards:crate::platinum_billboards::BoardQuery,
    (texture_cache,game_data,model_cache,ambient,light_queries):(Option<Res<nvf_assets::texture::TextureCache>>,Option<Res<nvf_assets::GameData>>,Option<Res<nvf_assets::model::ModelCache>>,Option<Res<GlobalAmbientLight>>,LightQueries)){
    let s=&mut *shadow;
    let active=s.sync_lifecycle();
    let resident_enabled=crate::ios_platform::platinum_resident_draw_enabled();
    let live_eligible=active&&s.resident_ready&&s.anchor.is_some_and(|a|a.0==*location&&a.1==sim.world.created_epoch()&&Some(a.2)==epoch.serial())
        &&eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location);
    // Cached object rows require the strict global scene gate. Terrain and cards
    // instead re-query live transforms, visibility and exact IDs at admission.
    // Their owner event cursors and GPU pins independently revoke resource changes.
    // Resident work is an offscreen, frame-scoped completion diagnostic only.
    let stable=live_eligible&&!s.residency_changed&&s.candidates.is_empty()&&!s.candidates.incomplete()&&!s.assets.has_pending_changes();
    if resident_enabled&&!stable{crate::platinum_game_metal::world_revoke_resident(live_eligible);}
    crate::platinum_game_metal::world_poll(&s.runtime);
    if !active{return;}
    let Some(pending)=s.pending.take()else{
        if resident_enabled&&live_eligible&&s.frame%RESIDENT_STRIDE==0{
            let mut cameras=cameras.iter().filter(|(c,_,_,_,_,_)|c.is_active);
            if let Some((_,transform,Projection::Perspective(proj),_,_,_))=cameras.next(){
                if cameras.next().is_none(){
                    let loc=location.interior.map_or(legacy::Location::Exterior{worldspace:location.world},|cell|legacy::Location::Interior{cell});
                    if let Ok(h)=legacy::header(0,loc,Perspective{world_columns:columns(transform),vertical_fov_rad:proj.fov,aspect:proj.aspect_ratio,near:proj.near,far:proj.far}){
                        if let Some(view)=platinum_runtime::world_draw::FrameView::new(h.camera){
                            if crate::platinum_game_metal::world_begin_resident(&s.runtime,h.camera.aspect){
                                if stable{s.resident_with_objects=s.resident_with_objects.saturating_add(1);crate::platinum_published_assets::draw_resident(&s.runtime,&view);}else{s.resident_live_only=s.resident_live_only.saturating_add(1);}
                                crate::platinum_land::sample(&s.runtime,&view,&land,&meshes,&images,folded.as_deref(),true,None);
                                crate::platinum_billboards::sample(&s.runtime,&view,&boards,&meshes,&images,true);
                                crate::platinum_game_metal::world_finish(&s.runtime);
                            }
                        }
                    }
                }
            }
        }
        return;
    };s.attempt=s.attempt.saturating_add(1);
    let start=Instant::now();let mut counts=Counts::default();let mut convert_us=0u128;let mut diff_us=0u128;let mut parity_us=0u128;let mut mode="none";let mut delta_counts=DiffCounts::default();let mut routed_keys=0;let mut routed_edges=0;let mut route_us=0u128;let mut candidate_covered=0usize;let mut candidate_missed=0usize;let mut candidate_audited=0usize;
    let mut sparse_status="not_attempted";let mut sparse_counts=SparseCounts::default();let mut sparse_lookups=0usize;let mut sparse_changes=0usize;let mut sparse_us=0u128;let mut sparse_new_ids=0usize;let mut sparse_new_assets=0usize;let mut full_scan_us=0u128;let mut coordinated_us=0u128;let mut sparse_first_missing=None;let mut sparse_first_extra=None;let mut sparse_first_different=None;let mut pruned_ids=0usize;let mut pruned_assets=0usize;
    let mut committed_camera=None;let mut committed_viewport=None;let mut committed_lights=None;
    let result=(||->Result<(),&'static str>{
        if !eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location)||pending.location!=*location||pending.created_epoch!=sim.world.created_epoch()||epoch.serial()!=Some(pending.source_epoch){return Err("readiness_or_source_epoch_changed");}
        let mut active=cameras.iter().filter(|(c,_,_,_,_,_)|c.is_active);
        let Some((player_camera,transform,Projection::Perspective(proj),camera_layers,ambient_override,exposure))=active.next()else{return Err("no_perspective_player_camera");};
        if active.next().is_some(){return Err("multiple_player_cameras");}
        let loc=location.interior.map_or(legacy::Location::Exterior{worldspace:location.world},|cell|legacy::Location::Interior{cell});
        // No authoritative monotonic simulation revision exposed at this
        // boundary yet. Zero is an unknown sample-local revision, not a tick.
        let h=legacy::header(0,loc,Perspective{world_columns:columns(transform),vertical_fov_rad:proj.fov,aspect:proj.aspect_ratio,near:proj.near,far:proj.far}).map_err(|_|"camera_conversion")?;
        // Route accumulated events against the prior committed dependency
        // sidecar, and independently compare exact edge count to prior rows.
        // No prior baseline => no prior edges; first sample seeds sidecar.
        let route_start=Instant::now();
        if !s.bridge.needs_baseline(&s.runtime){
            let prior=&s.previous;let deps=&mut s.dependencies;let candidates=&mut s.candidates;
            routed_keys=s.assets.route(|keys|{
                if keys.is_empty(){return !deps.needs_baseline();}
                let expected=prior.iter().map(|r|[r.mesh,r.material].into_iter().flatten().filter(|k|keys.binary_search(&k.key).is_ok()).count()).sum::<usize>();
                match deps.route(keys,|id,role|{
                    let _=candidates.note(id.reference);
                    prior.binary_search_by_key(&id,|r|r.id).ok().is_some_and(|i|{
                        let r=&prior[i];let k=match role{Role::Mesh=>r.mesh,Role::Material=>r.material};
                        k.is_some_and(|k|keys.binary_search(&k.key).is_ok())
                    })
                }){Ok(n)=>{routed_edges=n;n==expected},Err(_)=>false}
            }).map_err(|_|"asset_route_parity")?;
        }else{
            s.assets.route(|keys|keys.is_empty()).map_err(|_|"asset_baseline_events")?;
        }
        route_us=route_start.elapsed().as_micros();
        let baseline=s.bridge.needs_baseline(&s.runtime);
        let mut tx=s.staging.begin(&mut s.ids,&mut s.assets).map_err(|_|"staging_begin")?;
        // Resolve BEFORE the independent full ECS traversal. Keep the
        // provisional additions in the same exclusive transaction so exact
        // IDs/keys are comparable. Failure discards them, preserving serials.
        let mut planned=None;
        if !baseline{
            let t=Instant::now();
            // Previously excluded unready objects have no reverse edge.
            // Do not claim sparse completeness until a full scan confirms
            // their readiness; avoid building a second speculative cache.
            if s.prior_unready!=0{sparse_status="readiness_fallback";}
            else if let Some(cache)=cache.as_deref(){
                match s.sparse.resolve(&s.candidates,&s.previous,h.space,|reference,out|
                    observe_reference(reference,out,cache,&visuals,&sim,&phys,&meshes,&materials,&mut tx,h.space,&mut sparse_lookups)){
                    Ok(plan)=>{
                        sparse_counts=plan.counts;sparse_changes=plan.changes.len();
                        (sparse_new_ids,sparse_new_assets)=tx.additions();
                        planned=Some(plan);
                        sparse_status="prepared";
                    }
                    Err(e)=>{
                        sparse_status=match e{
                            platinum_runtime::scene::sparse::Error::Incomplete=>"incomplete",
                            platinum_runtime::scene::sparse::Error::ReferenceCapacity=>"reference_capacity",
                            platinum_runtime::scene::sparse::Error::WorkLimit=>"work_limit",
                            platinum_runtime::scene::sparse::Error::ObservationUnavailable=>"observation_unavailable",
                            platinum_runtime::scene::sparse::Error::InvalidObservation=>"invalid_observation",
                            platinum_runtime::scene::sparse::Error::ChangeCapacity=>"change_capacity",
                        };
                        (sparse_new_ids,sparse_new_assets)=tx.additions();
                        drop(tx);
                        tx=s.staging.begin(&mut s.ids,&mut s.assets).map_err(|_|"staging_restart")?;
                    }
                }
            }else{sparse_status="cache_unavailable";}
            sparse_us=t.elapsed().as_micros();
        }
        let full_start=Instant::now();
        s.rows.clear();s.handles.clear();s.sources.clear();
        for(entity,reference,mesh,material,gt,aabb,visible,draw_only,skinned,morph)in &visuals{
            counts.visited+=1;if counts.visited>MAX_VISITS{return Err("visit_limit");}
            let Some(reference)=reference else{counts.non_ref+=1;continue;};
            if draw_only{counts.draw_only+=1;continue;}
            let id=reference.0;let form=fnv_sim::FormId(id);
            if form.is_dynamic()||sim.is_actor(id)||sim.refs.get(form).is_none(){counts.actor_or_created+=1;continue;}
            let Some(cell)=phys.ref_cell.get(&id).copied()else{counts.unresident+=1;continue;};
            if !phys.cells.contains_key(&cell){counts.unresident+=1;continue;}
            if skinned||morph{counts.unsupported+=1;continue;}
            let (Some(mat),Some(gt),Some(aabb),Some(visible))=(material,gt,aabb,visible)else{counts.unsupported+=1;continue;};
            if meshes.get(mesh.id()).is_none()||materials.get(mat.0.id()).is_none(){counts.unready+=1;continue;}
            if s.rows.len()==CAP{return Err("record_capacity");}
            let cell=match cell{PhysCell::Exterior(x,y)=>SourceCell::Exterior{worldspace:phys.worldspace,x,y},PhysCell::Interior(cell)=>SourceCell::Interior{cell}};
            let visual_id=tx.attach(entity.to_bits(),Owner{kind:IdentityKind::Placed,reference:id,incarnation:0}).map_err(|_|"identity")?;
            let mesh_key=tx.observe(asset_identity(mesh.id(),1)).map_err(|_|"mesh_asset_key")?;
            let mat_key=tx.observe(asset_identity(mat.0.id(),3)).map_err(|_|"material_asset_key")?;
            let logical=sim.present(id)&&visible.get();
            let v=Visual{id:visual_id,cell,kind:if phys.placed_dynamic.contains_key(&id){VisualKind::Dynamic}else{VisualKind::Static},
                world_columns:columns(gt),geometry:Geometry::Rigid{center:aabb.center.to_array(),half_extents:aabb.half_extents.to_array()},
                presence:Presence{gameplay_resident:true,logical_visible:logical,draw_only:false,prepared:false,drawable:false,pick_proxy:logical},
                mesh:Some(mesh_key),material:Some(mat_key)};
            // No native GPU readiness. A converted row is diagnostic metadata,
            // not proof of an actual draw or collision hit.
            let row=legacy::convert(h.space,v).map_err(|_|"record_conversion")?.record;
            if row.presence.logical_visible&&row.kind==VisualKind::Static{s.sources.push(crate::platinum_published_assets::SourceBinding{mesh:mesh.id(),mesh_key,material:mat.0.id(),material_key:mat_key});}
            s.rows.push(row);s.handles.push(entity.to_bits());counts.converted+=1;
        }
        s.rows.sort_unstable_by_key(|r|r.id);s.handles.sort_unstable();
        // Only actual full observations may retain tentative bindings.
        // Skip scratch collection entirely when nothing new was staged.
        if tx.additions()!=(0,0){
            s.observed_keys.clear();
            for row in &s.rows{for key in [row.mesh,row.material].into_iter().flatten(){s.observed_keys.push(key.key);}}
            s.observed_keys.sort_unstable();s.observed_keys.dedup();
            (pruned_ids,pruned_assets)=tx.retain_observed(&s.handles,&s.observed_keys).map_err(|_|"prune_staging")?;
        }
        full_scan_us=full_start.elapsed().as_micros();
        convert_us=start.elapsed().as_micros();
        // Full observation remains the authority. Publish via the new
        // coordinated gate; sparse parity is diagnostic, not a takeover.
        if baseline{
            mode="baseline";let t=Instant::now();
            s.bridge.commit_coordinated_full(&s.runtime,pending.cap,h,&s.rows,&mut s.dependencies,tx).map_err(|_|"coordinated_baseline")?;
            coordinated_us=t.elapsed().as_micros();
        }else{
            let t=Instant::now();let delta=s.reconcile.compare(&s.previous,&s.rows);diff_us=t.elapsed().as_micros();
            match delta{
                Ok(delta)=>{mode="delta";delta_counts=delta.counts;
                    candidate_audited=delta.changes.len();
                    for change in delta.changes{
                        if s.candidates.contains(change.id().reference){candidate_covered+=1;}else{candidate_missed+=1;}
                    }
                    if let Some(plan)=planned{
                        sparse_status=if plan.changes==delta.changes{"match"}else{"mismatch"};
                        if sparse_status=="mismatch"{
                            for change in delta.changes{
                                match plan.changes.binary_search_by_key(&change.id(),|c|c.id()){
                                    Err(_)=>{if sparse_first_missing.is_none(){sparse_first_missing=Some(change.id());}},
                                    Ok(j) if plan.changes[j]!=*change=>{if sparse_first_different.is_none(){sparse_first_different=Some(change.id());}},
                                    _=>{},
                                }
                            }
                            for change in plan.changes{
                                if delta.changes.binary_search_by_key(&change.id(),|c|c.id()).is_err(){sparse_first_extra=Some(change.id());break;}
                            }
                        }
                    }
                    let t=Instant::now();
                    s.bridge.commit_coordinated_delta(&s.runtime,pending.cap,h,delta.changes,&mut s.dependencies,tx).map_err(|_|"coordinated_delta")?;
                    coordinated_us=t.elapsed().as_micros();
                }
                Err(DiffError::Capacity)=>{
                    mode="overflow_baseline";
                    if planned.is_some(){sparse_status="full_delta_capacity";}
                    let t=Instant::now();
                    s.bridge.commit_coordinated_full(&s.runtime,pending.cap,h,&s.rows,&mut s.dependencies,tx).map_err(|_|"coordinated_overflow")?;
                    coordinated_us=t.elapsed().as_micros();
                }
                Err(DiffError::Unsorted)=>return Err("snapshot_order"),
            }
        }
        // The transaction is consumed. Retire identities omitted by the
        // authoritative full traversal. An orphan speculative attachment
        // must fail closed before the owner reads the presentation.
        let mut j=0;
        for &old in &s.previous_handles{
            while j<s.handles.len()&&s.handles[j]<old{j+=1;}
            if s.handles.get(j)!=Some(&old){let _=s.ids.detach(old);}
        }
        if s.ids.len()!=s.rows.len(){return Err("identity_accounting");}
        let t=Instant::now();
        let p=s.bridge.presentation(&s.runtime).map_err(|_|"presentation")?;
        if p.header!=h||p.records!=s.rows.as_slice(){return Err("full_snapshot_parity");}
        if mode=="delta"&&(delta_counts.inserted+delta_counts.updated+delta_counts.unchanged!=s.rows.len()||
            delta_counts.removed+delta_counts.updated+delta_counts.unchanged!=s.previous.len()){return Err("delta_accounting");}
        if s.dependencies.len()!=s.rows.iter().map(|r|usize::from(r.mesh.is_some())+usize::from(r.material.is_some())).sum::<usize>(){return Err("dependency_count");}
        parity_us=t.elapsed().as_micros();
        if counts.visited!=counts.non_ref+counts.draw_only+counts.actor_or_created+counts.unresident+counts.unsupported+counts.unready+counts.converted{return Err("coverage_accounting");}
        committed_camera=Some(h.camera);
        let mut lights=source_lights(h.camera.position,camera_layers,ambient_override,ambient.as_deref(),&light_queries);
        // Match Bevy extract_cameras: same active camera and same default if absent.
        lights.set_exposure(exposure.map(Exposure::exposure).unwrap_or_else(||Exposure::default().exposure()));
        committed_lights=Some(lights);
        committed_viewport=player_camera.physical_viewport_size().map(|s|platinum_runtime::graphics_frame_reference::Size{width:s.x,height:s.y});
        Ok(())
    })();
    let previous_count=s.previous.len();let asset_keys=s.assets.len();let dependency_edges=s.dependencies.len();
    let candidate_count=s.candidates.len();let candidate_incomplete=s.candidates.incomplete();let object_collect_us=s.object_collect_us;let residency_changed=s.residency_changed;
    if result.is_ok(){
        if let Some(view)=committed_camera.and_then(platinum_runtime::world_draw::FrameView::new){
            let t=Instant::now();crate::platinum_game_metal::world_begin(&s.runtime,view.camera().aspect,committed_viewport.and_then(|size|view.reverse_z_uniform(size)),committed_lights);
            let begin_us=t.elapsed().as_micros();let t=Instant::now();
            crate::platinum_published_assets::match_scene(&s.runtime,&s.assets,&s.rows,&s.sources,&meshes,&materials,&images,&view,texture_cache.as_deref().zip(game_data.as_deref()),model_cache.as_deref());
            let objects_us=t.elapsed().as_micros();let t=Instant::now();
            crate::platinum_land::sample(&s.runtime,&view,&land,&meshes,&images,folded.as_deref(),false,model_cache.as_deref());
            let terrain_us=t.elapsed().as_micros();let t=Instant::now();
            crate::platinum_billboards::sample(&s.runtime,&view,&boards,&meshes,&images,false);
            let boards_us=t.elapsed().as_micros();let t=Instant::now();crate::platinum_game_metal::world_finish(&s.runtime);
            let encode_us=t.elapsed().as_micros();
            crate::ios_platform::append_diagnostics(format!("Platinum sample breakdown frame={} begin_us={begin_us} objects_us={objects_us} terrain_us={terrain_us} boards_us={boards_us} encode_us={encode_us} duplicate_notices={} dynamic_notices={} meaning=cpu_wall_time_including_diagnostics_not_gpu_time\n",s.frame,s.object_duplicate_notices,s.object_dynamic_notices));
        }
        s.bridge.withdraw_presentation();
        std::mem::swap(&mut s.rows,&mut s.previous);std::mem::swap(&mut s.handles,&mut s.previous_handles);
        s.candidates.clear();s.object_collect_us=0;s.residency_changed=false;s.prior_unready=counts.unready;s.resident_ready=true;
    }else{s.reset();}
    if resident_enabled{crate::ios_platform::append_diagnostics(format!("Platinum resident admission live_only={} with_object_gate={} meaning=coordinator_admissions_not_completed_draws\n",s.resident_live_only,s.resident_with_objects));}
    crate::ios_platform::append_diagnostics(format!("Platinum shadow CPU-closure frame={} attempt={} result={} mode={mode} source_epoch={:?} world={} interior={:?} visited={} non_ref={} draw_only={} actor_created_or_unknown={} unresident={} unsupported={} unready={} converted={} previous={} inserted={} updated={} removed={} unchanged={} asset_keys={} dependency_edges={} events_total={} missed_total={} event_faults={} object_notices={} object_gaps={} candidate_count={candidate_count} candidate_incomplete={candidate_incomplete} candidate_audited={candidate_audited} candidate_covered={candidate_covered} candidate_missed={candidate_missed} object_collect_us={object_collect_us} residency_changed={residency_changed} residency_revision={} observer_residency_revision={:?} residency_notices={} residency_gaps={} attachment_retired={} attachment_overflows={} sparse_status={sparse_status} sparse_first_missing={sparse_first_missing:?} sparse_first_extra={sparse_first_extra:?} sparse_first_different={sparse_first_different:?} sparse_refs={} sparse_prior={} sparse_observed={} sparse_changes={sparse_changes} sparse_lookups={sparse_lookups} sparse_us={sparse_us} sparse_new_ids={sparse_new_ids} sparse_new_assets={sparse_new_assets} pruned_ids={pruned_ids} pruned_assets={pruned_assets} full_scan_us={full_scan_us} coordinated_us={coordinated_us} routed_keys={routed_keys} routed_edges={routed_edges} route_us={route_us} capture_sort_us={} diff_us={} parity_us={} total_us={} managed_bytes={}\n",
        s.frame,s.attempt,result.err().unwrap_or("ok"),epoch.serial(),location.world,location.interior,counts.visited,counts.non_ref,counts.draw_only,counts.actor_or_created,counts.unresident,counts.unsupported,counts.unready,counts.converted,previous_count,delta_counts.inserted,delta_counts.updated,delta_counts.removed,delta_counts.unchanged,asset_keys,dependency_edges,s.asset_events,s.asset_missed,s.asset_faults,s.object_notices,s.object_gaps,phys.ref_cell_or_created_rev(),phys.platinum_residency_revision(),s.residency_notices,s.residency_gaps,s.attachment_retired,s.attachment_overflows,sparse_counts.references,sparse_counts.prior,sparse_counts.observed,convert_us,diff_us,parity_us,start.elapsed().as_micros(),s.budget.snapshot().current));
}
