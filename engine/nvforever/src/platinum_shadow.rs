//! C1 opt-in sampled read-only gameplay shadow. No renderer takeover.
//! Scope: rigid non-actor placed references in loaded physics cells, NIF
//! material, loaded assets and explicit Aabb. All other meshes counted as
//! excluded. No production generation/dirty journal/asset event claims.
use bevy::{app::MainScheduleOrder,ecs::schedule::ScheduleLabel,prelude::*,
    asset::AssetId,camera::primitives::Aabb,mesh::skinning::SkinnedMesh};
use nvf_assets::{NifMaterial,morph::MorphUser};
use nvf_play::{DrawOnly,Location,PlayerCamera,PlayState,RefVisual,loading::Loading,
    main_menu::MainMenu,phys::{PhysState,cells::PhysCell},sim::SimState};
use platinum_runtime::{Runtime,Event,memory::{Budget,Limits,Class,Reservation},
    scene::{Record,AssetKey,IdentityKind,VisualKind,Presence,
        integration::{Bridge,Capture,Mode},discovery::{IdentityRegistry,Owner},legacy::{self,SourceCell,Perspective,Geometry,Visual}}};
use std::{collections::HashMap,time::Instant};
const CAP:usize=8192;
const MAX_VISITS:usize=131072;
const STRIDE:u64=120;
#[derive(ScheduleLabel,Clone,Debug,PartialEq,Eq,Hash)]
struct ShadowCapture;
#[derive(Clone,Copy)]
struct Pending{cap:Capture,location:Location,created_epoch:u64}
struct Shadow{
    runtime:Runtime,bridge:Bridge,ids:IdentityRegistry,
    rows:Vec<Record>,meshes:HashMap<AssetId<Mesh>,AssetKey>,materials:HashMap<AssetId<NifMaterial>,AssetKey>,
    pending:Option<Pending>,frame:u64,attempt:u64,budget:Budget,
    // Rows charged at actual reserved capacity. Typed maps are capped and
    // pre-reserved but outside Platinum's managed allocation ledger.
    _rows_charge:Reservation,
}
impl Shadow{
    fn new()->Result<Self,String>{
        let mib=1024*1024;let budget=Budget::new(Limits{total:32*mib,classes:[24*mib,16*mib,0,0,0]}).map_err(|e|format!("{e:?}"))?;
        let mut runtime=Runtime::new().map_err(|e|format!("{e:?}"))?;
        runtime.transition(Event::Ready).map_err(|e|format!("{e:?}"))?;
        runtime.transition(Event::BecomeActive).map_err(|e|format!("{e:?}"))?;
        let bridge=Bridge::new(&budget,CAP,512,2).map_err(|e|format!("{e:?}"))?;
        let ids=IdentityRegistry::new(&budget,CAP).map_err(|e|format!("{e:?}"))?;
        let mut rows=Vec::<Record>::new();rows.try_reserve_exact(CAP).map_err(|e|e.to_string())?;
        let rows_charge=budget.reserve(Class::Frame,rows.capacity()*std::mem::size_of::<Record>()).map_err(|e|format!("{e:?}"))?;
        let mut meshes=HashMap::new();let mut materials=HashMap::new();
        meshes.try_reserve(CAP).map_err(|e|e.to_string())?;materials.try_reserve(CAP).map_err(|e|e.to_string())?;
        Ok(Self{runtime,bridge,ids,rows,meshes,materials,pending:None,frame:0,attempt:0,budget,_rows_charge:rows_charge})
    }
    fn reset(&mut self){self.pending=None;self.bridge.invalidate();}
}
pub(crate) fn install(app:&mut App){
    let start=Instant::now();
    let shadow=match Shadow::new(){Ok(s)=>s,Err(e)=>{crate::ios_platform::append_diagnostics(format!("Platinum shadow C1 disabled: {e}\n"));return;}};
    crate::ios_platform::append_diagnostics(format!("Platinum shadow C1 enabled scope=rigid_placed_physics_cell capacity={CAP} stride={STRIDE} setup_us={} managed_bytes={} mesh_map_capacity={} material_map_capacity={}\n",
        start.elapsed().as_micros(),shadow.budget.snapshot().current,shadow.meshes.capacity(),shadow.materials.capacity()));
    app.insert_non_send_resource(shadow);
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
    sim:Res<SimState>,phys:Res<PhysState>,location:Res<Location>){
    shadow.reset();shadow.frame=shadow.frame.saturating_add(1);
    if shadow.frame%STRIDE!=0||!eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location){return;}
    // Each sample is an isolated diagnostic generation, NOT a game world
    // transaction or a real app-lifecycle observation. Never retain data
    // between samples or accept asynchronous resource results.
    let s=&mut *shadow;
    let Ok(tx)=s.runtime.begin_world_transition()else{return;};
    if s.runtime.finish_world_transition(&tx).is_err(){return;}
    let Ok(cap)=s.bridge.begin(&s.runtime,Mode::Playing,true)else{return;};
    s.pending=Some(Pending{cap,location:*location,created_epoch:sim.world.created_epoch()});
}
fn columns(t:&GlobalTransform)->[[f32;3];4]{
    let a=t.affine();
    [a.matrix3.x_axis.to_array(),a.matrix3.y_axis.to_array(),a.matrix3.z_axis.to_array(),a.translation.to_array()]
}
// Typed full AssetId equality, not a truncated hash. These sample-local
// ordinal keys are deliberately not native resource/cache keys. No cross-
// frame content revision claims. Separate odd/even namespaces.
fn sample_key<T:Asset>(map:&mut HashMap<AssetId<T>,AssetKey>,id:AssetId<T>,role:u64)->AssetKey{
    let next=AssetKey{key:map.len() as u64*2+role,revision:1};
    *map.entry(id).or_insert(next)
}
type MeshQuery<'w,'s>=Query<'w,'s,(Entity,Option<&'static RefVisual>,&'static Mesh3d,
    Option<&'static MeshMaterial3d<NifMaterial>>,Option<&'static GlobalTransform>,Option<&'static Aabb>,
    Option<&'static InheritedVisibility>,Has<DrawOnly>,Has<SkinnedMesh>,Has<MorphUser>),With<Mesh3d>>;
#[derive(Default)]
struct Counts{visited:usize,non_ref:usize,draw_only:usize,actor_or_created:usize,unresident:usize,unsupported:usize,unready:usize,converted:usize}
fn capture(mut shadow:NonSendMut<Shadow>,
    state:Res<State<PlayState>>,loading:Res<Loading>,menu:Option<Res<MainMenu>>,
    sim:Res<SimState>,phys:Res<PhysState>,location:Res<Location>,
    cameras:Query<(&Camera,&GlobalTransform,&Projection),With<PlayerCamera>>,
    visuals:MeshQuery,meshes:Res<Assets<Mesh>>,materials:Res<Assets<NifMaterial>>){
    let s=&mut *shadow;
    let Some(pending)=s.pending.take()else{return;};s.attempt=s.attempt.saturating_add(1);
    let start=Instant::now();let mut counts=Counts::default();let mut convert_us=0u128;let mut publish_us=0u128;
    let result=(||->Result<(),&'static str>{
        if !eligible(&state,&loading,menu.as_deref(),&sim,&phys,*location)||pending.location!=*location||pending.created_epoch!=sim.world.created_epoch(){return Err("readiness_changed");}
        let mut active=cameras.iter().filter(|(c,_,_)|c.is_active);
        let Some((_,transform,Projection::Perspective(proj)))=active.next()else{return Err("no_perspective_player_camera");};
        if active.next().is_some(){return Err("multiple_player_cameras");}
        let loc=location.interior.map_or(legacy::Location::Exterior{worldspace:location.world},|cell|legacy::Location::Interior{cell});
        // No authoritative monotonic simulation revision exposed at this
        // boundary yet. Zero is an unknown sample-local revision, not a tick.
        let h=legacy::header(0,loc,Perspective{world_columns:columns(transform),vertical_fov_rad:proj.fov,aspect:proj.aspect_ratio,near:proj.near,far:proj.far}).map_err(|_|"camera_conversion")?;
        s.ids.clear();s.rows.clear();s.meshes.clear();s.materials.clear();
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
            let mesh_key=sample_key(&mut s.meshes,mesh.id(),1);let mat_key=sample_key(&mut s.materials,mat.0.id(),2);
            let logical=sim.present(id)&&visible.get();
            let v=Visual{id:visual_id,cell,kind:if phys.placed_dynamic.contains_key(&id){VisualKind::Dynamic}else{VisualKind::Static},
                world_columns:columns(gt),geometry:Geometry::Rigid{center:aabb.center.to_array(),half_extents:aabb.half_extents.to_array()},
                presence:Presence{gameplay_resident:true,logical_visible:logical,draw_only:false,prepared:false,drawable:false,pick_proxy:logical},
                mesh:Some(mesh_key),material:Some(mat_key)};
            // No native GPU readiness. A converted row is diagnostic metadata,
            // not proof of an actual draw or collision hit.
            let row=legacy::convert(h.space,v).map_err(|_|"record_conversion")?.record;
            s.rows.push(row);counts.converted+=1;
        }
        s.rows.sort_unstable_by_key(|r|r.id);
        convert_us=start.elapsed().as_micros();
        let t=Instant::now();s.bridge.commit_full(&s.runtime,pending.cap,h,&s.rows).map_err(|_|"publication")?;
        publish_us=t.elapsed().as_micros();
        let p=s.bridge.presentation(&s.runtime).map_err(|_|"presentation")?;
        if p.header!=h||p.records!=s.rows.as_slice(){return Err("copy_parity");}
        if counts.visited!=counts.non_ref+counts.draw_only+counts.actor_or_created+counts.unresident+counts.unsupported+counts.unready+counts.converted{return Err("coverage_accounting");}
        Ok(())
    })();
    s.bridge.invalidate();
    crate::ios_platform::append_diagnostics(format!("Platinum shadow C1 frame={} attempt={} result={} world={} interior={:?} visited={} non_ref={} draw_only={} actor_created_or_unknown={} unresident={} unsupported={} unready={} converted={} mesh_keys={} material_keys={} capture_sort_us={} publish_us={} total_us={} managed_bytes={}\n",
        s.frame,s.attempt,result.err().unwrap_or("ok"),location.world,location.interior,counts.visited,counts.non_ref,counts.draw_only,counts.actor_or_created,counts.unresident,counts.unsupported,counts.unready,counts.converted,s.meshes.len(),s.materials.len(),convert_us,publish_us,start.elapsed().as_micros(),s.budget.snapshot().current));
}
