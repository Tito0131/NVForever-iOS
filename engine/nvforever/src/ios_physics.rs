//! Existing NVForever Z-up physics, kept separate from Bevy's Y-up presentation.
use bevy::prelude::*;
use fnv_phys::{PhysWorld,PhysParams,RefPose,Character,CharacterParams,CharacterInput};
use fnv_collide::{CollisionObject,Motion,Shape};
use super::ios_world::UNIT;

pub(super) struct ScenePhysics {
    pub world:PhysWorld,
    pub refs:usize,
    pub colliders:usize,
    pub errors:usize,
    pub skipped:usize,
    doors:std::collections::BTreeMap<u32,(fnv_world::Placement,Vec<CollisionObject>)>,
    dynamic:std::collections::BTreeMap<u32,(fnv_phys::BodyState,bool)>,
}
fn complexity(shape:&Shape,depth:usize)->usize{
    if depth>32{return 1_000_001;}
    match shape{
        Shape::TriMesh{triangles,..}=>triangles.len(),
        Shape::ConvexHull{points}=>points.len(),
        Shape::Compound{children}=>children.iter().fold(0usize,|a,(_,s)|a.saturating_add(complexity(s,depth+1))),
        _=>1,
    }
}
impl ScenePhysics{
    pub fn new()->Self{Self{world:PhysWorld::new(PhysParams::default()),refs:0,colliders:0,errors:0,skipped:0,doors:Default::default(),dynamic:Default::default()}}
    pub fn add(&mut self,p:&fnv_world::Placement,objects:&[CollisionObject],movable:bool,wind:bool)->bool{
        if objects.is_empty(){return false;}
        if self.colliders>=3600||objects.len()>128||objects.iter().fold(0usize,|a,o|a.saturating_add(complexity(&o.shape,0)))>120_000{self.skipped+=1;return false;}
        let mut objects=objects.to_vec();
        let dynamic=movable&&objects.len()==1&&objects[0].motion==Motion::Dynamic&&self.dynamic.len()<96;
        if !dynamic{for o in &mut objects{o.motion=Motion::Static;}}
        let r=self.world.add_ref(&RefPose::from_placement(p),&objects);
        self.colliders+=r.colliders;self.errors+=r.errors.len();
        if r.colliders>0{self.refs+=1;}
        if dynamic&&r.colliders>0{if let Some(b)=self.world.ref_bodies(p.form_id).first().copied(){self.dynamic.insert(p.form_id,(b,wind));return true;}}
        false
    }
    pub fn register_door(&mut self,p:&fnv_world::Placement,objects:&[CollisionObject]){self.doors.insert(p.form_id,(p.clone(),objects.to_vec()));}
    pub fn dynamic_count(&self)->usize{self.dynamic.len()}
}
pub(super) struct Player{
    world:PhysWorld,
    character:Character,
    origin:Vec3,
    accumulator:f32,
    jump:bool,
    safe:[f32;3],
    previous_feet:[f32;3],
    interior:bool,
    doors:std::collections::BTreeMap<u32,(fnv_world::Placement,Vec<CollisionObject>)>,
    dynamic:std::collections::BTreeMap<u32,(fnv_phys::BodyState,bool)>,
}
const EYE:f32=1.65;
fn game_feet(origin:Vec3,eye:Vec3)->[f32;3]{
    (origin+Vec3::new(eye.x,-eye.z,eye.y-EYE)/UNIT).to_array()
}
fn render_eye(origin:Vec3,feet:[f32;3])->Vec3{
    let p=(Vec3::from_array(feet)-origin)*UNIT;
    Vec3::new(p.x,p.z+EYE,-p.y)
}
impl Player{
    pub fn new(scene:ScenePhysics,origin:Vec3,eye:Vec3,interior:bool)->Option<Self>{
        if interior&&scene.colliders==0{return None;}
        let mut world=scene.world;
        for (&id,&(_,wind)) in &scene.dynamic {if wind {world.set_ref_velocity(id,0,35.0);}}
        let feet=game_feet(origin,eye);
        let mut character=world.add_character(0x14,CharacterParams::default(),feet);
        let feet=world.character_spot(&character,feet).unwrap_or(feet);
        world.place_character(&mut character,feet);
        Some(Self{world,character,origin,accumulator:0.0,jump:false,safe:feet,previous_feet:feet,interior,doors:scene.doors,dynamic:scene.dynamic})
    }
    pub(super) fn remove_pickup(&mut self,id:u32){self.world.remove_ref(id);self.dynamic.remove(&id);}
    pub(super) fn door_open(&mut self,id:u32,open:bool){
        let Some((p,objects))=self.doors.get(&id)else{return;};
        self.world.remove_ref(id);
        if !open{let mut objects=objects.clone();for o in &mut objects{o.motion=Motion::Static;}self.world.add_ref(&RefPose::from_placement(p),&objects);}
    }
    pub fn advance(&mut self,dt:f32,velocity:Vec3,heading:Quat,jump:bool,heights:&std::collections::BTreeMap<(i32,i32),Vec<f32>>)->(Vec3,bool){
        self.accumulator=(self.accumulator+dt.max(0.0)).min(0.10);
        self.jump|=jump;
        let forward=heading*Vec3::NEG_Z;
        while self.accumulator>=1.0/60.0 {
            self.accumulator-=1.0/60.0;
            let prev=self.character.feet;self.previous_feet=prev;
            let step=self.world.move_character(&mut self.character,CharacterInput{velocity:[velocity.x/UNIT,-velocity.z/UNIT],jump:std::mem::take(&mut self.jump),view:Some([forward.x,-forward.z]),..default()});
            if !self.interior {for (&id,&(_,wind)) in &self.dynamic {if wind {self.world.blow(id,[125.0,45.0],85.0,1.0/60.0);}}}
            self.world.step();
            let pos=render_eye(self.origin,step.feet);
            let missing=!self.interior&&super::ios_world::ground(heights,self.origin,pos.x,pos.z).is_none();
            if !pos.is_finite()||missing{
                self.world.place_character(&mut self.character,prev);
            }else if step.feet[2]<self.safe[2]-1800.0{
                self.world.place_character(&mut self.character,self.safe);
            }else if step.grounded{self.safe=step.feet;}
        }
        let current=Vec3::from_array(self.character.feet);
        let previous=Vec3::from_array(self.previous_feet);
        // Reset interpolation across large safety teleports; keep solver state authoritative.
        let feet=if previous.distance(current)*UNIT>0.8{current}else{previous.lerp(current,(self.accumulator*60.0).clamp(0.0,1.0))};
        (render_eye(self.origin,feet.to_array()),self.character.grounded)
    }
}


#[derive(Component)]
pub(super) struct DynamicDraw {pub id:u32,pub base:Transform}
fn body_pose(b:&fnv_phys::BodyState,origin:Vec3)->(Vec3,Quat){
    let p=(Vec3::from_array(b.translation)-origin)*UNIT;
    let q=Quat::from_mat3(&Mat3::from_cols_array(&b.rotation).transpose()).normalize();
    let basis=Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    (Vec3::new(p.x,p.z,-p.y),basis*q*basis.inverse())
}
impl Player{
    fn delta(&self,id:u32)->Option<(Vec3,Vec3,Quat)>{
        let (initial,_)=self.dynamic.get(&id)?;
        let current=self.world.drawn_ref_body(id,0,(self.accumulator*60.0).clamp(0.0,1.0)).or_else(||self.world.ref_bodies(id).first().copied())?;
        let (a,qa)=body_pose(initial,self.origin);let (b,qb)=body_pose(&current,self.origin);
        let rot=qb*qa.inverse();
        (a.is_finite()&&b.is_finite()&&rot.is_finite()&&b.distance(a)<180.0).then_some((a,b,rot))
    }
    // Keep single-body clutter state in overlapping streamed regions; restore only
    // bodies present in the new physics scene, no save-file changes.
    pub(super) fn capture(&self,out:&mut std::collections::BTreeMap<u32,fnv_phys::BodyState>){
        for &id in self.dynamic.keys(){
            if let Some(b)=self.world.ref_bodies(id).first().copied(){
                if !out.contains_key(&id)&&out.len()>=2048{if let Some(k)=out.keys().next().copied(){out.remove(&k);}}
                out.insert(id,b);
            }
        }
    }
    pub(super) fn restore(&mut self,saved:&std::collections::BTreeMap<u32,fnv_phys::BodyState>,heights:&std::collections::BTreeMap<(i32,i32),Vec<f32>>){
        for (&id,&(initial,_)) in &self.dynamic{
            let Some(b)=saved.get(&id)else{continue;};
            let p=Vec3::from_array(b.translation);
            if !p.is_finite()||p.distance(Vec3::from_array(initial.translation))*UNIT>150.0{continue;}
            let eye=render_eye(self.origin,b.translation);
            if super::ios_world::ground(heights,self.origin,eye.x,eye.z).is_none(){continue;}
            if self.world.place_ref_body(id,b.translation,&b.rotation)&&!b.sleeping{
                for (axis,v) in b.linvel.iter().enumerate(){if v.is_finite(){self.world.set_ref_velocity(id,axis,v.clamp(-1500.0,1500.0));}}
            }
        }
    }
    // Carry authoritative controller state across ordinary region changes only.
    // The new world has new rigid-body handles, so never copy the Character itself.
    pub(super) fn continue_character(&mut self,old:&Player){
        if self.origin!=old.origin||self.interior||old.interior{return;}
        self.world.place_character(&mut self.character,old.character.feet);
        self.character.vertical_speed=old.character.vertical_speed;
        self.character.grounded=old.character.grounded;
        self.character.velocity=old.character.velocity;
        self.character.air_full=old.character.air_full;
        self.character.air_time=old.character.air_time;
        self.character.since_landing=old.character.since_landing;
        self.character.walked_off_z=old.character.walked_off_z;
        self.character.air_top_z=old.character.air_top_z;
        self.character.gap=old.character.gap;
        self.previous_feet=old.previous_feet;self.safe=old.safe;
        self.accumulator=old.accumulator;self.jump=old.jump;
    }
    #[allow(dead_code)]
    pub(super) fn inherit(&mut self,old:&Player){
        for &id in self.dynamic.keys(){
            if !old.dynamic.contains_key(&id){continue;}
            if let Some(b)=old.world.ref_bodies(id).first(){
                if b.translation.iter().all(|x|x.is_finite()){
                    self.world.place_ref_body(id,b.translation,&b.rotation);
                    for (axis,v) in b.linvel.iter().enumerate(){if v.is_finite()&&v.abs()>0.5{self.world.set_ref_velocity(id,axis,*v);}}
                }
            }
        }
    }
}
pub(super) fn sync_dynamic(walk:Res<super::Walk>,mut draws:Query<(&DynamicDraw,&mut Transform)>){
    let Some(p)=walk.physics.as_ref()else{return;};
    let mut poses=std::collections::BTreeMap::new();
    for (d,mut t) in &mut draws{
        let pose=poses.entry(d.id).or_insert_with(||p.delta(d.id));
        if let Some((a,b,q))=*pose{
            let next=Transform{translation:b+q*(d.base.translation-a),rotation:q*d.base.rotation,scale:d.base.scale};
            if *t!=next{*t=next;}
        }
    }
}
