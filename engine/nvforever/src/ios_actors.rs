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
    pub(super) id:u32,name:String,skeleton:String,parts:Vec<Part>,hat:bool,
    creature:bool,female:bool,transform:Transform,clip:Option<String>,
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
            out.push(Plan{id:p.form_id,name,skeleton,parts,hat,creature,female,transform,clip});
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
        let hits=queries.ray_all((game+Vec3::Z*35.0).to_array(),[0.0,0.0,-1.0],125.0,&filter);
        let hit=hits.iter().filter(|h|h.normal[2]>0.55&&h.point[2].is_finite()).min_by(|a,b|(a.point[2]-game.z).abs().total_cmp(&(b.point[2]-game.z).abs()));
        if let Some(hit)=hit{
            let delta=(hit.point[2]-game.z)*UNIT;
            if delta.abs()>0.025{p.transform.translation.y+=delta;adjusted+=1;detail.push_str(&format!("Actor grounding {:08X}: {delta:+.3} m\n",p.id));}
        }else{unsupported+=1;}
    }
    detail.push_str(&format!("Actor contact: {adjusted} corrected | {unsupported} no nearby supporting surface\n"));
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
    commands.entity(actor.root).insert(ActorRoot(p.id));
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
    let mut bound=0;
    if let (Some(path),Some(clip))=(idle.as_deref(),clip.as_ref()){
        let node=|name:&str|skel.by_name.get(name).copied().filter(|&i|i>0).and_then(|i|actor.nodes.get(i).copied());
        let mut playing=Playing::new(path,clip,node).in_place(clip,node).at_phase((p.id%97) as f32/97.0);
        playing.cycle_type=0;bound=playing.tracks.len();
        if bound>0{commands.entity(actor.root).insert(playing);}
    }
    if actor.drawn.is_empty(){commands.entity(actor.root).despawn();state.failed.insert(p.id);}else{state.live.insert(p.id,actor.root);}
    checkpoint(&log.0,&format!("Actor {:08X}: {} | {} drawn shapes | {} skeleton nodes | {} missing parts | {} bound idle tracks | {} live actors",p.id,p.name,actor.drawn.len(),skel.locals.len(),missing,bound,state.live.len()));
    checkpoint(&log.0,&format!("Actor spawn CPU: {:.2} ms",spawn_started.elapsed().as_secs_f32()*1000.0));
    state.pending=None;
}
pub(super) fn animate(time:Res<Time>,mut playing:Query<&mut Playing>,mut transforms:Query<&mut Transform>){
    for mut p in &mut playing{p.step(time.delta_secs().min(0.05),false,&mut transforms);}
}
