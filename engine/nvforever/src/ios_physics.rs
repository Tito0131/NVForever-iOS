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
    pub fn new()->Self{Self{world:PhysWorld::new(PhysParams::default()),refs:0,colliders:0,errors:0,skipped:0}}
    pub fn add(&mut self,p:&fnv_world::Placement,objects:&[CollisionObject]){
        if objects.is_empty(){return;}
        if self.colliders>=1800||objects.len()>128||objects.iter().fold(0usize,|a,o|a.saturating_add(complexity(&o.shape,0)))>120_000{self.skipped+=1;return;}
        let mut objects=objects.to_vec();
        for o in &mut objects{o.motion=Motion::Static;}
        let r=self.world.add_ref(&RefPose::from_placement(p),&objects);
        self.colliders+=r.colliders;self.errors+=r.errors.len();
        if r.colliders>0{self.refs+=1;}
    }
}
pub(super) struct Player{
    world:PhysWorld,
    character:Character,
    origin:Vec3,
    accumulator:f32,
    jump:bool,
    safe:[f32;3],
    interior:bool,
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
        let feet=game_feet(origin,eye);
        let mut character=world.add_character(0x14,CharacterParams::default(),feet);
        let feet=world.character_spot(&character,feet).unwrap_or(feet);
        world.place_character(&mut character,feet);
        Some(Self{world,character,origin,accumulator:0.0,jump:false,safe:feet,interior})
    }
    pub fn advance(&mut self,dt:f32,velocity:Vec3,heading:Quat,jump:bool,heights:&std::collections::BTreeMap<(i32,i32),Vec<f32>>)->(Vec3,bool){
        self.accumulator=(self.accumulator+dt.max(0.0)).min(0.10);
        self.jump|=jump;
        let forward=heading*Vec3::NEG_Z;
        while self.accumulator>=1.0/60.0 {
            self.accumulator-=1.0/60.0;
            let prev=self.character.feet;
            let step=self.world.move_character(&mut self.character,CharacterInput{velocity:[velocity.x/UNIT,-velocity.z/UNIT],jump:std::mem::take(&mut self.jump),view:Some([forward.x,-forward.z]),..default()});
            self.world.step();
            let pos=render_eye(self.origin,step.feet);
            let missing=!self.interior&&super::ios_world::ground(heights,self.origin,pos.x,pos.z).is_none();
            if !pos.is_finite()||missing{
                self.world.place_character(&mut self.character,prev);
            }else if step.feet[2]<self.safe[2]-1800.0{
                self.world.place_character(&mut self.character,self.safe);
            }else if step.grounded{self.safe=step.feet;}
        }
        (render_eye(self.origin,self.character.feet),self.character.grounded)
    }
}
