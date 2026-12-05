//! iOS gameplay foundation: original-record test checkpoint, pickups, equipment selection,
//! contextual activation and authored local door motion. Full script/dialogue simulation is
//! not yet connected; never imply that the checkpoint is an original save.
use bevy::{prelude::*,input::touch::Touches};
use fnv_esm::{LoadOrder,Schema};
use fnv_vfs::Vfs;
use std::collections::{BTreeMap,BTreeSet};
use super::{Walk,ViewerCamera,StartupLog,checkpoint,ios_assets,ios_stream::PlacedRef};
#[derive(Clone)]
pub(super) struct Pickup{pub id:u32,pub base:u32,pub name:String,pub weapon:bool,pub pos:Vec3}
#[derive(Clone)]
struct Stack{name:String,count:u32,weapon:bool}
#[derive(Default)]
pub(super) struct State{
    pub panel:bool,pub items:Vec<Pickup>,pub collected:BTreeSet<u32>,pub open:BTreeMap<u32,bool>,
    inventory:BTreeMap<u32,Stack>,equipped:Option<u32>,
    quests:BTreeMap<u32,(String,fnv_game::quest::QuestState)>,selected_actor:Option<(u32,String)>,
}
pub(super) struct Bootstrap{pub state:State,pub tip:String,pub art:Option<Image>}
pub(super) fn bootstrap(vfs:&Vfs,lo:&LoadOrder,schema:&Schema,detail:&mut String)->Bootstrap{
    let mut state=State::default();
    // Observed original post-intro state: docs/spec-notes/layer5-captures.md.
    // Resolve each quest against the mounted winning records before applying it.
    let wanted=[("VCG00",100,false,false),("VCG01",200,false,true),("VMQ01",10,true,false),("VCG02",5,true,false)];
    let mut seen=BTreeSet::new();
    for (pi,records) in lo.records.iter().enumerate(){
        for r in records.iter().filter(|r|&r.header.sig==b"QUST"){
            let Some(id)=lo.to_global(pi,r.header.form_id)else{continue;};
            if !seen.insert(id){continue;}
            let Some((pi,r))=fnv_world::fields::winner(lo,id)else{continue;};
            let Ok(f)=fnv_world::fields::Fields::new(r,pi,schema)else{continue;};
            let Some(edid)=f.string(b"EDID")else{continue;};
            let Some((_,stage,running,completed))=wanted.iter().find(|(name,_,_,_)|edid.eq_ignore_ascii_case(name)).copied()else{continue;};
            let verified=f.subs.iter().any(|sub|&sub.sig==b"INDX"&&sub.data.get(..2).is_some_and(|v|i16::from_le_bytes([v[0],v[1]]) as i32==stage));
            if !verified{detail.push_str(&format!("Checkpoint quest {edid}: stage {stage} not verified; omitted\n"));continue;}
            let mut q=fnv_game::quest::QuestState::default();q.stages_done.insert(stage);q.running=running;q.completed=completed;
            if edid.eq_ignore_ascii_case("VMQ01"){for i in [10,25,30]{q.objectives.entry(i).or_default().displayed=true;}}
            let name=f.string(b"FULL").filter(|v|!v.is_empty()).unwrap_or(edid.clone());
            state.quests.insert(id,(name,q));
            detail.push_str(&format!("Checkpoint quest {edid} {id:08X}: stage {stage} running {running} completed {completed}\n"));
        }
    }
    let mut art=None;let mut tip=String::new();
    for screen in fnv_world::loadscreen::load_screens(lo,schema).into_iter().filter(|s|!s.main_menu&&s.locations.is_empty()){
        let Some(raw)=screen.texture else{continue;};
        let path=nvf_assets::texture::resolved_path(&raw,|p|vfs.exists(p));
        let Some(Ok(bytes))=vfs.read_at_most(&path,16*1024*1024,16*1024*1024)else{continue;};
        let Ok(im)=nvf_assets::texture::dds_image_top(&bytes,true,false)else{continue;};
        art=Some(im);tip=screen.text;detail.push_str(&format!("Original loading picture: {path}\n"));break;
    }
    Bootstrap{state,tip,art}
}
impl State{
    pub fn menu_text(&self)->String{
        let mut s=String::from("ITEMS / DATA   |   Tap ITEMS / DATA to close\n");
        if let Some((_,name))=&self.selected_actor{s.push_str(&format!("Selected NPC: {name}\n"));}
        if self.inventory.is_empty(){s.push_str("Inventory empty — aim at an item and tap USE.\n");}
        else{for (&id,item) in self.inventory.iter().take(9){s.push_str(&format!("{} x{}{}\n",item.name,item.count,if self.equipped==Some(id){" [EQUIPPED]"}else{""}));}}
        s.push_str("\nQUEST CHECKPOINT\n");
        for (name,q) in self.quests.values(){s.push_str(&format!("{} — {} (stage {})\n",name,if q.completed{"completed"}else if q.running{"active"}else{"stopped"},q.stages_done.iter().next_back().copied().unwrap_or(0)));}
        s.push_str("\nTap lower-right area to cycle equipped weapon.");
        s
    }
}
#[derive(Component)]
pub(super) struct ActorTarget{pub name:String,pub solid:bool}
#[derive(Component)]
pub(super) struct DoorDraw{pub id:u32,pub motion:ios_assets::Motion,pub base:Transform}
pub(super) fn aim(eye:Vec3,forward:Vec3,at:Vec3,max:f32,min_dot:f32)->Option<f32>{
    let d=at-eye;let distance=d.length();let dot=forward.dot(d.normalize_or_zero());
    if distance>max||dot<min_dot{return None;}Some(distance+(1.0-dot)*5.0)
}
pub(super) fn interact(mut walk:ResMut<Walk>,touches:Res<Touches>,windows:Query<&Window>,camera:Query<&Transform,With<ViewerCamera>>,actors:Query<(&super::ios_actors::ActorRoot,&ActorTarget,&Transform)>,refs:Query<(Entity,&PlacedRef)>,mut commands:Commands,log:Res<StartupLog>){
    if !walk.active||walk.loading||walk.input_blocked{return;}
    let Some(w)=windows.iter().next()else{return;};
    let pressed=touches.iter_just_pressed().any(|t|t.position().x>w.width()-185.0&&t.position().x<w.width()-45.0&&t.position().y>40.0&&t.position().y<85.0);
    if pressed{walk.game.panel=!walk.game.panel;walk.stick=Vec2::ZERO;return;}
    if walk.game.panel{
        if touches.iter_just_pressed().any(|t|t.position().x>w.width()*0.65&&t.position().y>w.height()*0.65){
            let weapons:Vec<_>=walk.game.inventory.iter().filter(|(_,v)|v.weapon).map(|(&id,_)|id).collect();
            walk.game.equipped=if weapons.is_empty(){None}else{Some(weapons[walk.game.equipped.and_then(|id|weapons.iter().position(|v|*v==id)).map_or(0,|i|(i+1)%weapons.len())])};
        }return;
    }
    let Some(cam)=camera.iter().next()else{return;};let forward=cam.rotation*Vec3::NEG_Z;
    let activate=touches.iter_just_pressed().any(|t|t.position().distance(Vec2::new(w.width()-95.0,w.height()-139.0))<=39.0);
    let door=walk.doors.iter().filter_map(|d|aim(cam.translation,forward,d.pos+Vec3::Y*0.8,3.8,0.75).map(|score|(score,d.clone()))).min_by(|a,b|a.0.total_cmp(&b.0));
    let item=walk.game.items.iter().filter(|p|!walk.game.collected.contains(&p.id)).filter_map(|p|aim(cam.translation,forward,p.pos+Vec3::Y*0.1,2.8,0.88).map(|score|(score,p.clone()))).min_by(|a,b|a.0.total_cmp(&b.0));
    let npc=actors.iter().filter(|(_,a,_)|a.solid).filter_map(|(r,a,t)|aim(cam.translation,forward,t.translation+Vec3::Y*0.9,3.0,0.84).map(|score|(score,r.0,a.name.clone()))).min_by(|a,b|a.0.total_cmp(&b.0));
    let ds=door.as_ref().map_or(f32::INFINITY,|d|d.0);let is=item.as_ref().map_or(f32::INFINITY,|i|i.0);let ns=npc.as_ref().map_or(f32::INFINITY,|n|n.0);
    if ds<=is&&ds<=ns{if let Some((_,d))=door{
        if d.destination_ref==0{
            let opened=walk.game.open.get(&d.source).copied().unwrap_or(d.default_open);
            walk.interaction=if opened{"Close Door".into()}else{"Open Door".into()};
            if activate{
                // Do not close on the player's capsule.
                if opened&&cam.translation.distance(d.pos+Vec3::Y*0.8)<0.9{return;}
                walk.game.open.insert(d.source,!opened);
                if let Some(p)=walk.physics.as_mut(){p.door_open(d.source,!opened);}
                checkpoint(&log.0,&format!("Local door {:08X} open {}",d.source,!opened));
            }
        }else{walk.interaction=format!("Open door to {}",d.label);}
        return;
    }}
    if is<=ns{if let Some((_,p))=item{
        walk.interaction=format!("Take {}",p.name);
        if activate&&walk.game.collected.insert(p.id){
            let stack=walk.game.inventory.entry(p.base).or_insert(Stack{name:p.name.clone(),count:0,weapon:p.weapon});
            stack.count=stack.count.saturating_add(1);
            if let Some(physics)=walk.physics.as_mut(){physics.remove_pickup(p.id);}
            for (e,r) in &refs{if r.0==p.id{commands.entity(e).despawn();}}
            checkpoint(&log.0,&format!("Picked up {:08X} base {:08X}: {}",p.id,p.base,p.name));
            walk.interaction.clear();
        }return;
    }}
    if let Some((_,id,name))=npc{walk.interaction=format!("Interact: {name}");if activate{walk.game.selected_actor=Some((id,name));walk.game.panel=true;}}
    else if !walk.interaction.starts_with("Load failed"){walk.interaction.clear();}
}
pub(super) fn animate_doors(walk:Res<Walk>,time:Res<Time>,mut q:Query<(&DoorDraw,&mut Transform)>,mut fractions:Local<BTreeMap<u32,f32>>){
    if walk.loading{return;}
    let mut seen=BTreeSet::new();
    for (d,mut t) in &mut q{
        let target=if walk.game.open.get(&d.id)==Some(&true){1.0}else{0.0};
        let f=fractions.entry(d.id).or_insert(target);
        if seen.insert(d.id){let step=time.delta_secs().min(0.05)*1.25;*f+=(target-*f).clamp(-step,step);}
        if let Some(delta)=d.motion.door_delta(*f){let m=Mat4::from_scale_rotation_translation(d.base.scale,d.base.rotation,d.base.translation)*delta;if m.is_finite(){*t=Transform::from_matrix(m);}}
    }
    fractions.retain(|id,_|seen.contains(id));
}
