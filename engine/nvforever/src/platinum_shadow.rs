//! C2b3a opt-in sampled read-only gameplay shadow with explicit source epoch gates.
//! Scope: rigid non-actor placed references in loaded physics cells, NIF
//! material, loaded assets and explicit Aabb. All other meshes counted as
//! excluded. Sample-to-sample metadata only; no production generation/dirty journal/asset event claims.
use bevy::{app::MainScheduleOrder,ecs::schedule::ScheduleLabel,prelude::*,
    asset::AssetId,camera::primitives::Aabb,mesh::skinning::SkinnedMesh};
use nvf_assets::{NifMaterial,morph::MorphUser};
use nvf_play::{DrawOnly,Location,PlayerCamera,PlayState,PlatinumWorldEpoch,RefVisual,loading::Loading,
    main_menu::MainMenu,phys::{PhysState,cells::PhysCell},sim::SimState};
use platinum_runtime::{Runtime,Event,memory::{Budget,Limits,Class,Reservation},
    scene::{Record,AssetKey,IdentityKind,VisualKind,Presence,
        integration::{Bridge,Capture,Mode},discovery::{IdentityRegistry,Owner},reconcile::{Reconciler,Counts as DiffCounts,Error as DiffError},legacy::{self,SourceCell,Perspective,Geometry,Visual}}};
use std::{collections::HashMap,time::Instant};
const CAP:usize=8192;
const MAX_VISITS:usize=131072;
const STRIDE:u64=120;
const MAX_DELTA:usize=512;
#[derive(ScheduleLabel,Clone,Debug,PartialEq,Eq,Hash)]
struct ShadowCapture;
#[derive(Clone,Copy)]
struct Pending{cap:Capture,location:Location,created_epoch:u64,source_epoch:u64}
struct Shadow{
    runtime:Runtime,bridge:Bridge,ids:IdentityRegistry,
    rows:Vec<Record>,previous:Vec<Record>,handles:Vec<u64>,previous_handles:Vec<u64>,reconcile:Reconciler,
    anchor:Option<(Location,u64,u64)>,meshes:HashMap<AssetId<Mesh>,AssetKey>,materials:HashMap<AssetId<NifMaterial>,AssetKey>,
    pending:Option<Pending>,frame:u64,attempt:u64,budget:Budget,
    // Rows charged at actual reserved capacity. Typed maps are capped and
    // pre-reserved but outside Platinum's managed allocation ledger.
    _rows_charge:Reservation,_previous_charge:Reservation,_handles_charge:Reservation,
}
impl Shadow{
    fn new()->Result<Self,String>{
        let mib=1024*1024;let budget=Budget::new(Limits{total:32*mib,classes:[24*mib,16*mib,0,0,0]}).map_err(|e|format!("{e:?}"))?;
        let mut runtime=Runtime::new().map_err(|e|format!("{e:?}"))?;
        runtime.transition(Event::Ready).map_err(|e|format!("{e:?}"))?;
        runtime.transition(Event::BecomeActive).map_err(|e|format!("{e:?}"))?;
        let bridge=Bridge::new(&budget,CAP,MAX_DELTA,2).map_err(|e|format!("{e:?}"))?;
        let ids=IdentityRegistry::new(&budget,CAP).map_err(|e|format!("{e:?}"))?;
        let mut rows=Vec::<Record>::new();rows.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let rows_charge=budget.reserve(Class::Frame,rows.capacity()*std::mem::size_of::<Record>()).map_err(|e|format!("{e:?}"))?;
        let mut previous=Vec::<Record>::new();previous.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let previous_charge=budget.reserve(Class::Frame,previous.capacity()*std::mem::size_of::<Record>()).map_err(|e|format!("{e:?}"))?;
        let mut handles=Vec::<u64>::new();let mut previous_handles=Vec::<u64>::new();
        handles.try_reserve_exact(CAP).map_err(|e|e.to_string())?;previous_handles.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let handles_charge=budget.reserve(Class::Frame,(handles.capacity()+previous_handles.capacity())*std::mem::size_of::<u64>()).map_err(|e|format!("{e:?}"))?;
        let reconcile=Reconciler::new(&budget,MAX_DELTA).map_err(|e|format!("{e:?}"))?;
        let mut meshes=HashMap::new();let mut materials=HashMap::new();
        meshes.try_reserve(CAP).map_err(|e|e.to_string())?;materials.try_reserve(CAP).map_err(|e|e.to_string())?;
        Ok(Self{runtime,bridge,ids,rows,previous,handles,previous_handles,reconcile,anchor:None,meshes,materials,pending:None,frame:0,attempt:0,budget,_rows_charge:rows_charge,_previous_charge:previous_charge,_handles_charge:handles_charge})
    }
    fn reset(&mut self){self.pending=None;self.bridge.invalidate();self.anchor=None;self.ids.clear();self.rows.clear();self.previous.clear();self.handles.clear();self.previous_handles.clear();self.meshes.clear();self.materials.clear();}
}
pub(crate) fn install(app:&mut App){
    let start=Instant::now();
    let shadow=match Shadow::new(){Ok(s)=>s,Err(e)=>{crate::ios_platform::append_diagnostics(format!("Platinum shadow C2b3a disabled: {e}\n"));return;}};
    crate::ios_platform::append_diagnostics(format!("Platinum shadow C2b3a enabled scope=rigid_placed_physics_cell capacity={CAP} stride={STRIDE} setup_us={} managed_bytes={} mesh_map_capacity={} material_map_capacity={}\n",
        start.elapsed().as_micros(),shadow.budget.snapshot().current,shadow.meshes.capacity(),shadow.materials.capacity()));
    app.insert_non_send(shadow);
    app.init_resource::<PlatinumWorldEpoch>();
    app.add_schedule(Schedule::new(ShadowCapture));
    app.world_mut().resource_mut::<MainScheduleOrder>().insert_after(Last,ShadowCapture);
    app.add_systems(First,begin);
    app.add_systems(ShadowCapture,capture);
}
fn eligible(state:&State<PlayState>,loading:&Loading,menu:Option<&MainMenu>,sim:&SimState,phys:&PhysState,location:Location)->bool{
    *state.get()==PlayState::Playing&&!loading.active()&&!menu.is_some_and(|m|m.open)&&
    sim.world.created_epoch()!=0&&phys.player.is_some()&&phys.worldspace==location.world&&phys.loading_done()
}
fn begin(mut shadow:NonSendMut<Shadow>,state:Res<State<PlayState>>,loading:Res<Loading>,menu:Option<Res<MainMenu>>,
    sim:Res<SimState>,phys:Res<PhysState>,location:Res<Location>,epoch:Res<PlatinumWorldEpoch>){
    let s=&mut *shadow;s.frame=s.frame.saturating_add(1);
    let Some(source_epoch)=epoch.serial()else{if s.anchor.is_some()||s.pending.is_some(){s.reset();}return;};
    let ready=eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location);
    let anchor=(*location,sim.world.created_epoch(),source_epoch);
    // First checks every frame. Source marker is advanced before the actual
    // save/travel mutation. This is not yet UIKit lifecycle or a general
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
// Exact typed identity persists only within a diagnostic segment. Retain
// keys until rebase (bounded unique handles); content revisions NOT tracked
// yet. No async resources, binding or GPU use. Hidden ABA is unverified.
fn sample_key<T:Asset>(map:&mut HashMap<AssetId<T>,AssetKey>,id:AssetId<T>,role:u64)->Result<AssetKey,&'static str>{
    if let Some(k)=map.get(&id){return Ok(*k);}
    if map.len()==CAP{return Err("asset_history_capacity");}
    let next=AssetKey{key:map.len() as u64*2+role,revision:1};
    map.insert(id,next);Ok(next)
}
type MeshQuery<'w,'s>=Query<'w,'s,(Entity,Option<&'static RefVisual>,&'static Mesh3d,
    Option<&'static MeshMaterial3d<NifMaterial>>,Option<&'static GlobalTransform>,Option<&'static Aabb>,
    Option<&'static InheritedVisibility>,Has<DrawOnly>,Has<SkinnedMesh>,Has<MorphUser>),With<Mesh3d>>;
#[derive(Default)]
struct Counts{visited:usize,non_ref:usize,draw_only:usize,actor_or_created:usize,unresident:usize,unsupported:usize,unready:usize,converted:usize}
fn capture(mut shadow:NonSendMut<Shadow>,
    state:Res<State<PlayState>>,loading:Res<Loading>,menu:Option<Res<MainMenu>>,
    sim:Res<SimState>,phys:Res<PhysState>,location:Res<Location>,epoch:Res<PlatinumWorldEpoch>,
    cameras:Query<(&Camera,&GlobalTransform,&Projection),With<PlayerCamera>>,
    visuals:MeshQuery,meshes:Res<Assets<Mesh>>,materials:Res<Assets<NifMaterial>>){
    let s=&mut *shadow;
    let Some(pending)=s.pending.take()else{return;};s.attempt=s.attempt.saturating_add(1);
    let start=Instant::now();let mut counts=Counts::default();let mut convert_us=0u128;let mut publish_us=0u128;let mut diff_us=0u128;let mut parity_us=0u128;let mut mode="none";let mut delta_counts=DiffCounts::default();
    let result=(||->Result<(),&'static str>{
        if !eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location)||pending.location!=*location||pending.created_epoch!=sim.world.created_epoch()||epoch.serial()!=Some(pending.source_epoch){return Err("readiness_or_source_epoch_changed");}
        let mut active=cameras.iter().filter(|(c,_,_)|c.is_active);
        let Some((_,transform,Projection::Perspective(proj)))=active.next()else{return Err("no_perspective_player_camera");};
        if active.next().is_some(){return Err("multiple_player_cameras");}
        let loc=location.interior.map_or(legacy::Location::Exterior{worldspace:location.world},|cell|legacy::Location::Interior{cell});
        // No authoritative monotonic simulation revision exposed at this
        // boundary yet. Zero is an unknown sample-local revision, not a tick.
        let h=legacy::header(0,loc,Perspective{world_columns:columns(transform),vertical_fov_rad:proj.fov,aspect:proj.aspect_ratio,near:proj.near,far:proj.far}).map_err(|_|"camera_conversion")?;
        s.rows.clear();s.handles.clear();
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
            let visual_id=s.ids.attach(entity.to_bits(),Owner{kind:IdentityKind::Placed,reference:id,incarnation:0}).map_err(|_|"identity")?;
            let mesh_key=sample_key(&mut s.meshes,mesh.id(),1)?;let mat_key=sample_key(&mut s.materials,mat.0.id(),2)?;
            let logical=sim.present(id)&&visible.get();
            let v=Visual{id:visual_id,cell,kind:if phys.placed_dynamic.contains_key(&id){VisualKind::Dynamic}else{VisualKind::Static},
                world_columns:columns(gt),geometry:Geometry::Rigid{center:aabb.center.to_array(),half_extents:aabb.half_extents.to_array()},
                presence:Presence{gameplay_resident:true,logical_visible:logical,draw_only:false,prepared:false,drawable:false,pick_proxy:logical},
                mesh:Some(mesh_key),material:Some(mat_key)};
            // No native GPU readiness. A converted row is diagnostic metadata,
            // not proof of an actual draw or collision hit.
            let row=legacy::convert(h.space,v).map_err(|_|"record_conversion")?.record;
            s.rows.push(row);s.handles.push(entity.to_bits());counts.converted+=1;
        }
        s.rows.sort_unstable_by_key(|r|r.id);s.handles.sort_unstable();
        // Retire missing attachments after complete scan. Capacity pressure
        // before retirement aborts/rebases instead of silently truncating.
        let mut j=0;
        for &old in &s.previous_handles{
            while j<s.handles.len()&&s.handles[j]<old{j+=1;}
            if s.handles.get(j)!=Some(&old){s.ids.detach(old).ok_or("identity_retirement")?;}
        }
        if s.ids.len()!=s.rows.len(){return Err("identity_accounting");}
        convert_us=start.elapsed().as_micros();
        if s.bridge.needs_baseline(&s.runtime){
            mode="baseline";let t=Instant::now();
            s.bridge.commit_full(&s.runtime,pending.cap,h,&s.rows).map_err(|_|"publication")?;
            publish_us=t.elapsed().as_micros();
        }else{
            let t=Instant::now();let delta=s.reconcile.compare(&s.previous,&s.rows);diff_us=t.elapsed().as_micros();
            let t=Instant::now();
            match delta{
                Ok(delta)=>{mode="delta";delta_counts=delta.counts;
                    s.bridge.commit_delta(&s.runtime,pending.cap,h,delta.changes).map_err(|_|"delta_publication")?;}
                Err(DiffError::Capacity)=>{mode="overflow_baseline";
                    s.bridge.commit_full(&s.runtime,pending.cap,h,&s.rows).map_err(|_|"publication")?;}
                Err(DiffError::Unsorted)=>return Err("snapshot_order"),
            }
            publish_us=t.elapsed().as_micros();
        }
        let t=Instant::now();
        let p=s.bridge.presentation(&s.runtime).map_err(|_|"presentation")?;
        if p.header!=h||p.records!=s.rows.as_slice(){return Err("full_snapshot_parity");}
        if mode=="delta"&&(delta_counts.inserted+delta_counts.updated+delta_counts.unchanged!=s.rows.len()||
            delta_counts.removed+delta_counts.updated+delta_counts.unchanged!=s.previous.len()){return Err("delta_accounting");}
        parity_us=t.elapsed().as_micros();
        if counts.visited!=counts.non_ref+counts.draw_only+counts.actor_or_created+counts.unresident+counts.unsupported+counts.unready+counts.converted{return Err("coverage_accounting");}
        Ok(())
    })();
    let previous_count=s.previous.len();let mesh_keys=s.meshes.len();let material_keys=s.materials.len();
    if result.is_ok(){
        s.bridge.withdraw_presentation();
        std::mem::swap(&mut s.rows,&mut s.previous);std::mem::swap(&mut s.handles,&mut s.previous_handles);
    }else{s.reset();}
    crate::ios_platform::append_diagnostics(format!("Platinum shadow C2b3a frame={} attempt={} result={} mode={mode} source_epoch={:?} world={} interior={:?} visited={} non_ref={} draw_only={} actor_created_or_unknown={} unresident={} unsupported={} unready={} converted={} previous={} inserted={} updated={} removed={} unchanged={} mesh_keys={} material_keys={} capture_sort_us={} diff_us={} publish_us={} parity_us={} total_us={} managed_bytes={}\n",
        s.frame,s.attempt,result.err().unwrap_or("ok"),epoch.serial(),location.world,location.interior,counts.visited,counts.non_ref,counts.draw_only,counts.actor_or_created,counts.unresident,counts.unsupported,counts.unready,counts.converted,previous_count,delta_counts.inserted,delta_counts.updated,delta_counts.removed,delta_counts.unchanged,mesh_keys,material_keys,convert_us,diff_us,publish_us,parity_us,start.elapsed().as_micros(),s.budget.snapshot().current));
}
