//! Original record-driven appearance, skeletal attachment and KF playback.
use bevy::prelude::*;
use fnv_actor::{ActorForms,Resolver,Part};
use fnv_sim::{FormId,FormStore};
use fnv_esm::{LoadOrder,Schema};
use fnv_world::Placement;
use nvf_assets::{actor::{ActorCtx,ActorParts,PartUse,spawn_actor},model::ModelCtx,anim_play::Playing,NifMaterial};
use std::collections::{BTreeMap,BTreeSet};
use super::{StartupLog,ViewerCamera,Walk,checkpoint,ios_world::UNIT};
const ACTIVE:usize=12;
pub(super) struct Plan{
    pub(super) id:u32,base:u32,name:String,skeleton:String,parts:Vec<Part>,hat:bool,
    creature:bool,female:bool,transform:Transform,clip:Option<String>,behavior:Option<BehaviorPlan>,
}
#[derive(Resource)]
pub(super) struct Region{pub root:Entity,pub plans:Vec<Plan>}
#[derive(Component)]
pub(super) struct ActorRoot(pub u32);
thread_local!{
    static FORMS:std::cell::RefCell<Option<(ActorForms,FormStore)>>=Default::default();
}
pub(super) fn plans(lo:&LoadOrder,schema:&Schema,mut refs:Vec<(Placement,bool)>,origin:Vec3,focus:Vec2,interior:bool,detail:&mut String)->Vec<Plan>{
    if refs.is_empty(){return Vec::new();}
    let started=std::time::Instant::now();
    refs.sort_by(|(a,_),(b,_)|{
        let d=|p:&Placement|Vec2::new(p.position[0],p.position[1]).distance_squared(focus);
        d(a).total_cmp(&d(b)).then(a.form_id.cmp(&b.form_id))
    });
    FORMS.with(|f|{
        let mut f=f.borrow_mut();
        if f.is_none(){*f=Some((ActorForms::build(lo,schema),FormStore::build(lo,schema)));}
        let Some((actors,forms))=f.as_ref()else{return Vec::new();};
        let resolver=Resolver{actors,forms};let mut out=Vec::new();let mut unresolved=0;
        for (p,creature) in refs.into_iter().take(if interior{24}else{48}){
            let Some(base)=p.base else{continue;};
            let (name,skeleton,parts,scale,hat,female,clip)=if creature{
                let Ok(a)=resolver.resolve_creature(FormId(base),FormId(p.form_id))else{unresolved+=1;continue;};
                let clip=a.anims.iter().find(|p|p.rsplit('\\').next().is_some_and(|s|s.eq_ignore_ascii_case("mtidle.kf"))).map(|p|p.to_string());
                (a.edid.unwrap_or_else(||format!("{base:08X}")),a.skeleton,a.parts,a.base_scale,false,false,clip)
            }else{
                let Ok(a)=resolver.resolve(FormId(base),FormId(p.form_id))else{unresolved+=1;continue;};
                (a.edid.unwrap_or_else(||format!("{base:08X}")),a.skeleton,a.parts,a.height*a.race_height,a.hat,a.female,None)
            };
            if parts.is_empty()||parts.len()>32||!scale.is_finite()||!(0.1..=10.0).contains(&scale){unresolved+=1;continue;}
            let pos=Vec3::from_array(p.position)-origin;
            let rotation=Quat::from_mat3(&Mat3::from_cols_array(&fnv_world::transform::ref_rotation(p.rotation)).transpose()).normalize();
            let basis=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
            let transform=Transform{translation:Vec3::new(pos.x,pos.z,-pos.y)*UNIT,rotation:basis*rotation,scale:Vec3::splat(p.scale*scale as f32*UNIT)};
            if !transform.translation.is_finite()||!transform.rotation.is_finite(){unresolved+=1;continue;}
            detail.push_str(&format!("Actor plan {:08X}: {name} | {skeleton} | {} original parts\n",p.form_id,parts.len()));
            out.push(Plan{id:p.form_id,base,name,skeleton,parts,hat,creature,female,transform,clip,behavior:None});
        }
        detail.push_str(&format!("Actor foundation: {} appearance plans | {} unresolved | {:.1} ms preparation\n",out.len(),unresolved,started.elapsed().as_secs_f32()*1000.0));
        out
    })
}
pub(super) fn ground_plans(plans:&mut [Plan],physics:&mut super::ios_physics::ScenePhysics,origin:Vec3,detail:&mut String){
    let filter=fnv_phys::Filter{no_dynamic:true,no_actors:true,..default()};
    let queries=physics.world.queries_no_hitvol();
    let mut adjusted=0;let mut unsupported=0;
    for p in plans{
        if p.skeleton.contains("raven"){continue;}
        let pos=p.transform.translation;
        let game=origin+Vec3::new(pos.x,-pos.z,pos.y)/UNIT;
        let hits=queries.ray_all((game+Vec3::Z*35.0).to_array(),[0.0,0.0,-1.0],if p.creature{125.0}else{210.0},&filter);
        let hit=hits.iter().filter(|h|h.normal[2]>0.55&&h.point[2].is_finite()).min_by(|a,b|(a.point[2]-game.z).abs().total_cmp(&(b.point[2]-game.z).abs()));
        if let Some(hit)=hit{
            let delta=(hit.point[2]-game.z)*UNIT;
            if delta.abs()>0.025{p.transform.translation.y+=delta;adjusted+=1;detail.push_str(&format!("Actor grounding {:08X}: {delta:+.3} m\n",p.id));}
        }else{unsupported+=1;}
    }
    detail.push_str(&format!("Actor contact: {adjusted} corrected | {unsupported} no nearby supporting surface\n"));
}
#[derive(Clone)]
struct SeatPlan{entry:fnv_actor::furniture::EntryPoint,on:String,stay:String}
struct BehaviorPlan{route:Vec<Vec3>,seat:Option<SeatPlan>,repeat:bool}
thread_local!{
    static NAV:std::cell::RefCell<Option<fnv_nav::NavGraph>>=Default::default();
    static FURN:std::cell::RefCell<Option<fnv_actor::furniture::UseIdles>>=Default::default();
}
fn game_pos(origin:Vec3,p:Vec3)->Vec3{origin+Vec3::new(p.x,-p.z,p.y)/UNIT}
fn render_pos(origin:Vec3,p:[f32;3])->Vec3{let v=Vec3::from_array(p)-origin;Vec3::new(v.x,v.z,-v.y)*UNIT}
fn read_u32(data:&[u8],at:usize)->Option<u32>{Some(u32::from_le_bytes(data.get(at..at+4)?.try_into().ok()?))}
fn fields<'a>(lo:&LoadOrder,schema:&'a Schema,id:u32)->Option<fnv_world::fields::Fields<'a>>{let (pi,r)=fnv_world::fields::winner(lo,id)?;fnv_world::fields::Fields::new(r,pi,schema).ok()}
fn package_list(lo:&LoadOrder,schema:&Schema,base:u32)->Vec<u32>{
    let Some(f)=fields(lo,schema,base)else{return Vec::new();};
    f.subs.iter().filter(|s|&s.sig==b"PKID").filter_map(|s|fnv_world::fields::global(lo,f.plugin,read_u32(&s.data,0)?)).collect()
}
fn destination_ref(lo:&LoadOrder,schema:&Schema,p:&fnv_world::fields::Fields,actor:u32,tag:&[u8;4],linked_code:u32)->Option<u32>{
    let r=p.raw(tag)?;let code=read_u32(&r.data,0)?;
    if code==0{fnv_world::fields::global(lo,p.plugin,read_u32(&r.data,4)?)}
    else if code==linked_code{fields(lo,schema,actor)?.formid(b"XLKR",lo)}
    else{None}
}
fn seat_plan(vfs:&fnv_vfs::Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,schema:&Schema,p:&Plan,reference:u32,from:[f32;3])->Option<SeatPlan>{
    use fnv_actor::furniture as f;
    let placed=fnv_world::placed::placement(lo,schema,reference)?;let base=placed.base?;
    if placed.deleted()||placed.initially_disabled(){return None;}
    let record=fields(lo,schema,base)?;
    if &record.sig!=b"FURN"{return None;}
    let flags=read_u32(&record.raw(b"MNAM")?.data,0)?;
    if flags&0x4000_0000==0{return None;}
    let path=fnv_world::placed::base_object(lo,schema,base)?.world_model_path()?;
    let bytes=vfs.read_at_most(&path,16*1024*1024,16*1024*1024)?.ok()?;
    let markers=fnv_actor::furniture_facts::read_markers(&bytes,nif)?;
    let points=f::entry_points(&markers,placed.position,placed.rotation[2],placed.scale);
    let entry=f::nearest_entry(&points,from,|p|p.index<30&&flags&(1<<p.index)!=0&&(11..=20).contains(&p.marker_id))?;
    FURN.with(|tree|{
        let mut tree=tree.borrow_mut();if tree.is_none(){*tree=Some(f::UseIdles::build(&fnv_actor::idle::Idles::build(lo,schema),lo));}
        let tree=tree.as_ref()?;
        let mut user=f::User{state:f::state::GETTING_ON,marker_id:entry.marker_id,furniture_ref:FormId(reference),furniture_base:FormId(base),actor_base:FormId(p.base),first_person:false,female:p.female,child:false,alerted:false,attacked:false,random_percent:(p.id%100) as u8};
        let on=tree.pick(&user)?.clip;user.state=f::state::LOOP;let stay=tree.pick(&user)?.clip;
        if !vfs.exists(&on)||!vfs.exists(&stay){return None;}
        Some(SeatPlan{entry,on,stay})
    })
}
pub(super) fn behavior_plans(vfs:&fnv_vfs::Vfs,nif:&fnv_nif::Schema,lo:&LoadOrder,ix:&fnv_world::WorldIndex,schema:&Schema,plans:&mut [Plan],origin:Vec3,world:Option<u32>,cell:u32,furniture:&[u32],detail:&mut String){
    let space=world.map(fnv_nav::Space::World).unwrap_or(fnv_nav::Space::Interior(cell));
    let mut reserved=BTreeSet::new();
    for p in plans.iter_mut().filter(|p|!p.creature){
        let from=game_pos(origin,p.transform.translation);
        // Scope: authored, condition-free noon packages. Do not guess quest state,
        // execute scripts, or force a later package when an earlier condition is unknown.
        for id in package_list(lo,schema,p.base){
            let Some(pkg)=fields(lo,schema,id)else{continue;};
            let Some(raw)=pkg.raw(b"PKDT")else{continue;};
            let Some(&kind)=raw.data.get(4)else{continue;};
            if let Some(schedule)=pkg.raw(b"PSDT"){
                if schedule.data.len()<8{break;}
                let b=&schedule.data;
                let hour=b[3] as i8;let duration=read_u32(b,4).unwrap_or(0) as f32;
                if hour>=0&&(12.0-hour as f32).rem_euclid(24.0)>=duration{continue;}
                if b[0] as i8>=0||b[1] as i8>=0||b[2] as i8>0{detail.push_str(&format!("Actor {:08X} package {id:08X}: calendar required; deferred\n",p.id));continue;}
            }
            let name=pkg.string(b"EDID").unwrap_or_default();
            if pkg.subs.iter().take_while(|s|!matches!(&s.sig,b"POBA"|b"POEA"|b"POCA")).any(|s|&s.sig==b"CTDA"){
                detail.push_str(&format!("Actor {:08X} package {id:08X} {name}: conditional package deferred (exploration fallback)\n",p.id));continue;
            }
            let flags=raw.data.get(8..10).and_then(|b|b.try_into().ok()).map(u16::from_le_bytes).unwrap_or(0);
            let loc=destination_ref(lo,schema,&pkg,p.id,b"PLDT",6);
            let target=destination_ref(lo,schema,&pkg,p.id,b"PTDT",3);
            let in_space=|id:u32|ix.refs.get(&id).and_then(|r|ix.cells.get(&r.cell)).is_some_and(|c|match world{Some(w)=>c.world==Some(w),None=>c.form_id==cell});
            let anchor=loc.filter(|id|in_space(*id)).and_then(|id|fnv_world::placed::placement(lo,schema,id)).map(|r|Vec3::from_array(r.position));
            let location_type=pkg.raw(b"PLDT").and_then(|r|read_u32(&r.data,0));
            let cell_target=pkg.raw(b"PLDT").filter(|_|location_type==Some(1)).and_then(|r|fnv_world::fields::global(lo,pkg.plugin,read_u32(&r.data,4)?));
            if let Some(target)=cell_target{if target!=cell&&!world.is_some_and(|w|ix.cells.get(&target).is_some_and(|c|c.world==Some(w))){continue;}}
            let stored_radius=pkg.raw(b"PLDT").and_then(|r|read_u32(&r.data,8)).unwrap_or(0).min(4000) as f32;
            // In-cell sandboxes may have zero radius: stay inside the authored cell.
            let radius=if location_type==Some(1)&&stored_radius==0.0{1200.0}else{stored_radius};
            let mut seat=None;let mut goal=None;
            if (matches!(kind,5|12)&&flags&(1<<4)==0&&radius>0.0)||(kind==3&&radius>0.0){
                let center=anchor.unwrap_or(from);
                let mut candidates:Vec<_>=furniture.iter().filter(|id|!reserved.contains(*id)).filter_map(|id|{let q=fnv_world::placed::placement(lo,schema,*id)?;let dist=Vec3::from_array(q.position).distance(center);(dist<=radius).then_some((dist,*id))}).collect();
                candidates.sort_by(|a,b|a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                for (_,r) in candidates.into_iter().take(8){if let Some(plan)=seat_plan(vfs,nif,lo,schema,p,r,from.to_array()){goal=Some(Vec3::from_array(plan.entry.pos));seat=Some((r,plan));break;}}
            }else if kind==8&&flags&(1<<2)!=0{
                if let Some(r)=target.or(loc).filter(|r|in_space(*r)&&!reserved.contains(r)){if let Some(plan)=seat_plan(vfs,nif,lo,schema,p,r,from.to_array()){goal=Some(Vec3::from_array(plan.entry.pos));seat=Some((r,plan));}}
            }
            if goal.is_none()&&matches!(kind,6|13|14){let target=target.or_else(||if kind==13{fields(lo,schema,p.id)?.formid(b"XLKR",lo)}else{None});goal=anchor.or_else(||target.filter(|id|in_space(*id)).and_then(|id|fnv_world::placed::placement(lo,schema,id)).map(|r|Vec3::from_array(r.position)));}
            // For sandbox/wander with no available furniture, choose a bounded point within
            // the original package radius, but only walk when the original navmesh gives a route.
            if goal.is_none()&&matches!(kind,5|12)&&flags&(1<<5)==0&&radius>40.0{
                let center=anchor.unwrap_or(from);let angle=(p.id%360) as f32*std::f32::consts::PI/180.0;
                goal=Some(center+Vec3::new(angle.cos(),angle.sin(),0.0)*radius.min(350.0)*0.6);
            }
            let Some(goal)=goal.filter(|g|g.is_finite()&&g.distance(from)<=2500.0)else{detail.push_str(&format!("Actor {:08X} package {id:08X} {name}: unsupported or nonlocal goal\n",p.id));continue;};
            let route=NAV.with(|nav|{
                let mut nav=nav.borrow_mut();
                if nav.is_none(){*nav=Some(fnv_nav::NavGraph::build(lo,schema,ix,&fnv_nav::NavRecords::read(lo)));}
                let params=fnv_nav::PathParams{doors:false,opens_doors:false,max_expanded:16000,..default()};
                let path=nav.as_ref()?.find_path(fnv_nav::Place{space,pos:from.to_array()},fnv_nav::Place{space,pos:goal.to_array()},&params).ok()?;
                if path.start_snap>90.0||path.goal_snap>90.0||path.legs.len()!=1||!path.legs[0].door_stops.is_empty()||!path.legs[0].hops.is_empty(){return None;}
                Some(path.legs[0].points.iter().map(|x|render_pos(origin,*x)).collect::<Vec<_>>())
            });
            if let Some(route)=route{
                if let Some((r,_))=seat.as_ref(){reserved.insert(*r);}
                detail.push_str(&format!("Actor {:08X} package {id:08X} {name}: {} navmesh points | furniture {:?}\n",p.id,route.len(),seat.as_ref().map(|(r,_)|*r)));
                let repeat=matches!(kind,5|12)&&seat.is_none()&&route.len()>1;
                p.behavior=Some(BehaviorPlan{route,seat:seat.map(|(_,s)|s),repeat});
                break;
            }else{detail.push_str(&format!("Actor {:08X} package {id:08X} {name}: no safe local route\n",p.id));}

        }
    }
}
fn walk_clip(p:&Plan,data:&nvf_assets::GameData)->Option<String>{
    use fnv_actor::locomotion::{Body,Move,clip_candidates};
    let folder=p.skeleton.rsplit_once('\\')?.0;
    clip_candidates(folder,if p.female{Body::Female}else{Body::Male},"mt",Move::Forward).into_iter().find(|k|data.vfs.exists(k))
}
#[derive(Component)]
pub(super) struct FootContact{feet:Vec<Entity>,ground:f32,frames:u8,id:u32}
#[derive(Component)]
pub(super) struct Behavior{
    route:Vec<Vec3>,index:usize,origin:Vec3,seat:Option<(fnv_actor::furniture::UseFrames,Playing,Playing,Option<Entity>)>,settling:Option<(fnv_actor::furniture::Frame,Playing,Option<Entity>)>,idle:Option<Playing>,repeat:bool,pause:f32,
}
fn clip_body(clip:&nvf_assets::anim_play::Clip,t:f32)->fnv_actor::furniture::BodyAt{
    let track=|n:&str|clip.tracks.iter().find(|(name,_)|name==n).map(|(_,t)|t);
    let yaw=|n:&str|track(n).and_then(|t2|t2.rotation_at(t)).map_or(0.0,fnv_actor::locomotion::yaw_of);
    fnv_actor::furniture::BodyAt{bip01:track("Bip01").and_then(|t2|t2.translation.sample(t)).unwrap_or([0.0;3]),yaw:yaw("Bip01")+yaw("Bip01 NonAccum")}
}
fn idle_path(p:&Plan,data:&nvf_assets::GameData)->Option<String>{
    let folder=p.skeleton.rsplit_once('\\')?.0;
    let mut choices=Vec::new();
    if let Some(k)=p.clip.as_ref(){
        if k.starts_with("meshes\\"){choices.push(k.clone());}else{choices.push(format!("{folder}\\{k}"));}
    }
    if p.female{choices.push(format!("{folder}\\female\\locomotion\\mtidle.kf"));choices.push(format!("{folder}\\female\\mtidle.kf"));}
    choices.push(format!("{folder}\\locomotion\\mtidle.kf"));choices.push(format!("{folder}\\mtidle.kf"));
    if !p.creature{choices.push("meshes\\characters\\_male\\locomotion\\mtidle.kf".into());choices.push("meshes\\characters\\_male\\mtidle.kf".into());}
    choices.into_iter().find(|k|data.vfs.exists(k))
}
#[derive(Default)]
pub(super) struct State{
    root:Option<Entity>,live:BTreeMap<u32,Entity>,failed:BTreeSet<u32>,
    pending:Option<u32>,regions:usize,timer:f32,
    materials:std::collections::HashMap<bevy::asset::AssetId<NifMaterial>,Handle<StandardMaterial>>,
}
pub(super) fn load(
    mut commands:Commands,region:Option<Res<Region>>,walk:Res<Walk>,camera:Query<&Transform,With<ViewerCamera>>,
    time:Res<Time>,log:Res<StartupLog>,mut state:Local<State>,
    mut cache:ResMut<ActorParts>,mut models:ModelCtx,mut standard:ResMut<Assets<StandardMaterial>>,
    roots:Query<(Entity,&ActorRoot)>,
){
    let Some(region)=region else{return;};
    if !walk.active{return;}
    let Some(cam)=camera.iter().next()else{return;};
    if state.root!=Some(region.root){
        state.root=Some(region.root);state.live=roots.iter().filter(|(_,r)|region.plans.iter().any(|p|p.id==r.0)).map(|(entity,r)|(r.0,entity)).collect();state.failed.clear();state.pending=None;state.regions+=1;
        checkpoint(&log.0,&format!("Actor region reuse: {} retained",state.live.len()));
        // Bounded caches; do not evict the entire actor cache at every few cells.
        if state.regions%12==0&&state.live.is_empty(){*cache=ActorParts::default();*models.cache=Default::default();*models.textures=Default::default();state.materials.clear();}
    }
    cache.take_fetched(&mut models,time.elapsed_secs_f64());
    state.timer+=time.delta_secs();
    if state.timer<0.15{return;}state.timer=0.0;
    let distance=|p:&Plan|p.transform.translation.distance(cam.translation);
    let radius=if walk.interior{55.0}else{65.0};
    let mut near:Vec<_>=region.plans.iter().filter(|p|distance(p)<radius+if state.live.contains_key(&p.id){15.0}else{0.0}).collect();
    let rank=|p:&Plan|distance(p)-if state.live.contains_key(&p.id){10.0}else{0.0};
    near.sort_by(|a,b|rank(a).total_cmp(&rank(b)).then(a.id.cmp(&b.id)));
    near.truncate(ACTIVE);
    let wanted:BTreeSet<_>=near.iter().map(|p|p.id).collect();
    let gone:Vec<_>=state.live.keys().filter(|id|!wanted.contains(id)).copied().collect();
    for id in gone{if let Some(entity)=state.live.remove(&id){commands.entity(entity).despawn();}}
    let next=state.pending.and_then(|id|near.iter().copied().find(|p|p.id==id&&!state.live.contains_key(&id)&&!state.failed.contains(&id))).or_else(||near.into_iter().find(|p|!state.live.contains_key(&p.id)&&!state.failed.contains(&p.id)));
    let Some(p)=next else{state.pending=None;return;};
    state.pending=Some(p.id);
    let mut ctx=ActorCtx{cache:&mut cache,models:&mut models};
    // Original background asset preparation; only one actor enters the preparation queue at once.
    if !ctx.parts_ready(p.parts.iter().map(|p|p.model.as_str()),&p.skeleton){return;}
    if !ctx.textures_ready(p.parts.iter().filter_map(|p|p.texture.as_deref())){return;}
    let idle=idle_path(p,&ctx.models.data);
    if let Some(path)=idle.as_deref(){if !ctx.clip_ready(path){return;}}
    let moving=p.behavior.as_ref().and_then(|_|walk_clip(p,&ctx.models.data));
    if let Some(path)=moving.as_deref(){if !ctx.clip_ready(path){return;}}
    if let Some(seat)=p.behavior.as_ref().and_then(|b|b.seat.as_ref()){if !ctx.clip_ready(&seat.on)||!ctx.clip_ready(&seat.stay){return;}}
    let Some(skel)=ctx.skeleton(&p.skeleton)else{state.failed.insert(p.id);state.pending=None;checkpoint(&log.0,&format!("Actor {:08X}: skeleton failed",p.id));return;};
    if skel.locals.is_empty()||skel.locals.len()>512{state.failed.insert(p.id);state.pending=None;return;}
    let mut parts=Vec::new();let mut missing=0;
    for part in &p.parts{
        let Some(prepared)=ctx.part(&part.model)else{missing+=1;continue;};
        let targets=prepared.texture_targets();
        let mut mats=Vec::new();let mut hidden=Vec::new();
        for (i,shape) in prepared.shapes.iter().enumerate(){
            if let Some(name)=shape.name.as_deref(){
                let lower=name.to_ascii_lowercase();
                if fnv_actor::mesh::hidden_for_pipboy(name,false)||(part.role=="hair"&&((!p.hat&&lower.starts_with("hat"))||(p.hat&&lower.starts_with("nohat")))){hidden.push(name.to_string());}
            }
            let mat=if targets.get(i).copied().unwrap_or(false){part.texture.as_deref().map(|tex|ctx.material_with_texture(&part.model,&prepared,i,tex)).unwrap_or_else(||shape.material.clone())}else{shape.material.clone()};
            mats.push(mat);
        }
        parts.push(PartUse{part:prepared,materials:mats,layers:Vec::new(),meshes:Vec::new(),hidden_shapes:hidden,by_ancestor:p.creature,no_shadow:part.role.contains("mouth")||part.role.contains("eye")});
    }
    if parts.is_empty(){state.failed.insert(p.id);state.pending=None;checkpoint(&log.0,&format!("Actor {:08X}: no parts",p.id));return;}
    let clip=idle.as_deref().and_then(|path|ctx.clip(path));
    let spawn_started=std::time::Instant::now();
    let actor=spawn_actor(&mut commands,region.root,p.transform,&skel,&parts);
    commands.entity(actor.root).insert((ActorRoot(p.id),super::ios_gameplay::ActorTarget{name:p.name.clone(),solid:!p.creature||(!p.skeleton.contains("raven")&&!p.skeleton.contains("blowfly")&&!p.skeleton.contains("nvvoid"))}));
    // Reuse the original skeleton, skinning, and material preparation, but use the
    // verified StandardMaterial Metal pipeline rather than enabling desktop shaders.
    for ((&entity,&pi),&si) in actor.drawn.iter().zip(&actor.part_of).zip(&actor.shape_of){
        let Some(part)=parts.get(pi)else{continue;};
        let Some(handle)=part.materials.get(si)else{continue;};
        if let Some(mat)=ctx.models.materials.get(handle){
            if state.materials.len()>=512{state.materials.clear();}
            let material=state.materials.entry(handle.id()).or_insert_with(||{
                let mut base=mat.base.clone();base.perceptual_roughness=base.perceptual_roughness.max(0.65);base.reflectance=base.reflectance.min(0.25);
                standard.add(base)
            }).clone();
            commands.entity(entity).remove::<MeshMaterial3d<NifMaterial>>().insert(MeshMaterial3d(material));
        }
    }
    let mut bound=0;let mut idle_play=None;
    if let (Some(path),Some(clip))=(idle.as_deref(),clip.as_ref()){
        let node=|name:&str|skel.by_name.get(name).copied().filter(|&i|i>0).and_then(|i|actor.nodes.get(i).copied());
        let mut playing=Playing::new(path,clip,node).in_place(clip,node).at_phase((p.id%97) as f32/97.0);
        playing.cycle_type=0;bound=playing.tracks.len();
        if bound>0{idle_play=Some(playing);}
    }
    let node=|name:&str|skel.by_name.get(name).copied().filter(|&i|i>0).and_then(|i|actor.nodes.get(i).copied());
    let mut started=false;
    if let (Some(plan),Some(path))=(&p.behavior,moving.as_deref()){
        if let Some(clip)=ctx.clip(path){
            let mut walking=Playing::new(path,&clip,node).in_place(&clip,node);walking.cycle_type=0;
            if !walking.tracks.is_empty()&&!plan.route.is_empty(){
                let seat=plan.seat.as_ref().and_then(|seat|{
                    let on=ctx.clip(&seat.on)?;let stay=ctx.clip(&seat.stay)?;
                    let ends=fnv_actor::furniture::ClipEnds{start:clip_body(&on,on.start),stop:clip_body(&on,on.stop)};
                    let frames=fnv_actor::furniture::UseFrames::new(&seat.entry,&ends,clip_body(&stay,stay.start).yaw);
                    let mut entry=Playing::new(&seat.on,&on,node);entry.cycle_type=2;
                    let mut playing=Playing::new(&seat.stay,&stay,node);playing.cycle_type=0;
                    (!entry.tracks.is_empty()&&!playing.tracks.is_empty()).then_some((frames,entry,playing,node("Bip01")))
                });
                commands.entity(actor.root).insert((walking,Behavior{route:plan.route.clone(),index:0,origin:walk.origin,seat,settling:None,idle:idle_play.take(),repeat:plan.repeat,pause:0.0}));started=true;
            }
        }
    }
    if !started{if let Some(playing)=idle_play{commands.entity(actor.root).insert(playing);}}
    else{checkpoint(&log.0,&format!("Actor behavior started {:08X}",p.id));}
    if !p.creature{
            let feet:Vec<_>=skel.names.iter().enumerate().filter_map(|(i,n)|{let name=n.as_deref()?.to_ascii_lowercase();(name.contains("toe0")&&!name.contains("nub")).then(||actor.nodes[i])}).collect();
            if !feet.is_empty(){commands.entity(actor.root).insert(FootContact{feet,ground:p.transform.translation.y,frames:0,id:p.id});}
        }
    if actor.drawn.is_empty(){commands.entity(actor.root).despawn();state.failed.insert(p.id);}else{state.live.insert(p.id,actor.root);}
    checkpoint(&log.0,&format!("Actor {:08X}: {} | {} drawn shapes | {} skeleton nodes | {} missing parts | {} bound idle tracks | {} live actors",p.id,p.name,actor.drawn.len(),skel.locals.len(),missing,bound,state.live.len()));
    checkpoint(&log.0,&format!("Actor spawn CPU: {:.2} ms",spawn_started.elapsed().as_secs_f32()*1000.0));
    state.pending=None;
}
pub(super) fn drive(mut commands:Commands,time:Res<Time>,walk:Res<Walk>,log:Res<StartupLog>,mut actors:Query<(Entity,&mut Transform,&mut Behavior,&mut Playing),With<ActorRoot>>,mut bones:Query<&mut Transform,Without<ActorRoot>>){
    if walk.loading||walk.game.panel{return;}
    let dt=time.delta_secs().min(0.05);
    for (entity,mut t,mut b,mut playing) in &mut actors{
        if b.settling.is_some(){
            if playing.time+0.0001<playing.stop{continue;}
            if let Some((frame,stay,bip))=b.settling.take(){
                t.translation=render_pos(b.origin,frame.pos);t.rotation=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)*Quat::from_rotation_z(-frame.heading);
                if let Some(bip)=bip{if let Ok(mut bone)=bones.get_mut(bip){bone.translation.x=0.0;bone.translation.y=0.0;}}
                *playing=stay;checkpoint(&log.0,"Furniture transition: entry clip completed; seated loop");
            }
            commands.entity(entity).remove::<Behavior>();continue;
        }
        if b.pause>0.0{
            b.pause=(b.pause-dt).max(0.0);
            if b.pause>0.0{continue;}
            if let Some(idle)=b.idle.as_mut(){std::mem::swap(&mut *playing,idle);}
        }
        let Some(target)=b.route.get(b.index).copied()else{
            // A sandbox is a persistent activity, not a one-shot travel package.
            // Reuse the validated navmesh route in reverse after a short idle.
            if b.repeat{
                b.route.reverse();b.index=0;
                if let Some(idle)=b.idle.as_mut(){std::mem::swap(&mut *playing,idle);b.pause=5.0;}
                continue;
            }
            if let Some((frames,entry,stay,bip))=b.seat.take(){
                t.translation=render_pos(b.origin,frames.clip.pos);t.rotation=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)*Quat::from_rotation_z(-frames.clip.heading);
                *playing=entry;b.settling=Some((frames.on,stay,bip));checkpoint(&log.0,"Furniture transition: playing authored getting-on clip");continue;
            }
            else if let Some(idle)=b.idle.take(){commands.entity(entity).insert(idle);}
            commands.entity(entity).remove::<Behavior>();continue;
        };
        let delta=target-t.translation;let distance=delta.length();
        if distance<0.08{b.index+=1;continue;}
        let step=(1.35*dt).min(distance);t.translation+=delta.normalize_or_zero()*step;
        let horizontal=Vec3::new(delta.x,0.0,delta.z);if horizontal.length()>0.01{let yaw=(-horizontal.x).atan2(-horizontal.z);let basis=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);t.rotation=t.rotation.slerp(Quat::from_rotation_y(yaw)*basis,(dt*9.0).min(1.0));}
    }
}
pub(super) fn contact(mut commands:Commands,log:Res<StartupLog>,mut actors:Query<(Entity,&mut Transform,&mut FootContact,Option<&mut Behavior>)>,bones:Query<&GlobalTransform>){
    for (entity,mut root,mut contact,behavior) in &mut actors{
        contact.frames=contact.frames.saturating_add(1);if contact.frames<5{continue;}
        let y=contact.feet.iter().filter_map(|e|bones.get(*e).ok().map(|b|b.translation().y)).filter(|y|y.is_finite()).min_by(f32::total_cmp);
        if let Some(y)=y{let ground=if behavior.is_some(){root.translation.y}else{contact.ground};let delta=ground+0.035-y;if delta.abs()>0.06&&delta.abs()<=1.2{root.translation.y+=delta;if let Some(mut behavior)=behavior{for point in &mut behavior.route{point.y+=delta;}}checkpoint(&log.0,&format!("Actor visual foot contact {:08X}: {delta:+.3} m",contact.id));}}
        commands.entity(entity).remove::<FootContact>();
    }
}
pub(super) fn animate(time:Res<Time>,walk:Res<Walk>,mut playing:Query<&mut Playing>,mut transforms:Query<&mut Transform>){
    if walk.loading||walk.game.panel{return;}
    for mut p in &mut playing{p.step(time.delta_secs().min(0.05),false,&mut transforms);}
}
