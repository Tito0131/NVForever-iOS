//! Background rolling region preparation and original teleport-door interior preview.
use bevy::{prelude::*,input::touch::Touches};
use std::{collections::BTreeMap,path::PathBuf,sync::{mpsc,Mutex,Arc,atomic::{AtomicBool,Ordering}},time::{Duration,Instant}};
use super::{ios_world as world,DataScan,Walk,ViewerCamera,WorldRoot,DataText,StartupLog,checkpoint};

#[derive(Clone)]
enum Request { Region{world:u32,grid:(i32,i32),origin:Vec3}, Door{door:world::Door,origin:Option<Vec3>} }
struct Reply{request:Request,result:Result<world::Scene,String>}
#[derive(Resource,Default)]
pub(super) struct Stream{
    tx:Option<mpsc::Sender<Request>>,
    rx:Option<Mutex<mpsc::Receiver<Reply>>>,
    pending:bool,
    cancel:Arc<AtomicBool>,
    door_requested_at:Option<Instant>,
    last:Option<Instant>,
    origins:BTreeMap<u32,Vec3>,
    queued_door:Option<world::Door>,
    door_loading:bool,
    previous_camera:Option<(Vec3,Instant)>,
    requested_grid:Option<(i32,i32)>,
    staging:Option<Stage>,
    initial:Option<world::Scene>,
    live:RenderCache,
    saved:std::collections::BTreeMap<u32,fnv_phys::BodyState>,
}

fn worker(game:PathBuf,schemas:PathBuf,rx:mpsc::Receiver<Request>,tx:mpsc::Sender<Reply>,cancel:Arc<AtomicBool>){
    world::set_cancel(cancel);
    // Wait for first transition before mounting another read-only world context.
    let Ok(first)=rx.recv() else{return;};
    let result=(||{
        let game=fnv_install::GameInstall::open(&game).map_err(|e|e.to_string())?;
        let schema=fnv_esm::Schema::load_dir(schemas.join("fnv")).map_err(|e|e.to_string())?;
        let nif=fnv_nif::Schema::load_dir(&schemas.join("nif")).map_err(|e|e.to_string())?;
        let mut files=BTreeMap::new();
        for item in std::fs::read_dir(&game.data).map_err(|e|e.to_string())?.flatten(){
            if item.file_type().is_ok_and(|t|t.is_file()){files.insert(item.file_name().to_string_lossy().to_ascii_lowercase(),item.path());}
        }
        let mut plugins=Vec::new();
        for name in fnv_vfs::DEFAULT_PLUGINS{
            let path=files.get(&name.to_ascii_lowercase()).ok_or_else(||format!("Missing master {name}"))?;
            let mut p=fnv_esm::Plugin::open(path).map_err(|e|e.to_string())?;p.name=name.into();plugins.push(p);
        }
        let lo=fnv_esm::LoadOrder::new(&plugins).map_err(|e|e.to_string())?;
        let ix=fnv_world::WorldIndex::build(&lo,&schema);
        let order=fnv_vfs::Vfs::archive_order(&game.data,&fnv_vfs::DEFAULT_ARCHIVE_LIST,&fnv_vfs::DEFAULT_PLUGINS);
        let archives:Vec<_>=order.iter().filter_map(|n|files.get(&n.to_ascii_lowercase()).map(|p|(n.clone(),p.clone()))).collect();
        let vfs=fnv_vfs::Vfs::open_files(&game.data,&archives).map_err(|e|e.to_string())?;
        let (progress,_ignored)=mpsc::channel::<String>();
        // Drop receiver: progress messages are deliberately not accumulated.
        drop(_ignored);
        for request in std::iter::once(first.clone()).chain(rx.iter()){
            let prep=Instant::now();
            let mut result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||match &request{
                Request::Region{world,grid,origin}=>world::region(&vfs,&nif,&lo,&ix,&schema,*world,*grid,*origin,&progress),
                Request::Door{door,origin}=>world::destination(&vfs,&nif,&lo,&ix,&schema,door,*origin,&progress),
            })).unwrap_or_else(|_|Err("World worker preparation panicked".into()));
            if let Ok(scene)=&mut result{scene.detail.push_str(&format!("Worker preparation: {:.1} ms\n",prep.elapsed().as_secs_f32()*1000.0));}
            if tx.send(Reply{request,result}).is_err(){break;}
        }
        Ok::<(),String>(())
    })();
    if let Err(err)=result{let _=tx.send(Reply{request:first,result:Err(err)});}
}

type MaterialKey=(Option<String>,Option<String>,u8,Option<u8>,bool,u8);
fn material_key(draw:&world::Draw)->MaterialKey{(draw.shape.texture.clone(),draw.shape.look.normal.clone(),draw.shape.look.roughness,draw.shape.alpha.map(|v|(v*255.0) as u8),draw.terrain,draw.shape.look.flags)}
#[derive(Default)]
struct RenderCache{
    images:BTreeMap<String,Handle<Image>>,
    meshes:BTreeMap<(String,usize),Handle<Mesh>>,
    materials:BTreeMap<MaterialKey,Handle<StandardMaterial>>,
}
#[derive(Component)]
pub(super) struct StableDraw(String);
#[derive(Component)]
pub(super) struct PlacedRef(pub u32);
fn signature(d:&world::Draw)->Option<String>{
    if d.dynamic.is_some()||d.shape.motion.is_some()||d.shape.look.morph.is_some()||d.shape.look.local_door{return None;}
    Some(format!("{}|{:?}|{:?}|{}|{:?}|{}",d.stable.as_ref()?,d.shape.texture,d.shape.look.normal,d.shape.look.roughness,d.shape.alpha,d.shape.look.flags))
}
struct Stage{
    initial:bool,
    scene:world::Scene,
    request:Request,
    root:Entity,
    images:std::collections::VecDeque<(String,Image)>,
    draws:std::collections::VecDeque<world::Draw>,
    cache:RenderCache,
    reuse:BTreeMap<String,Entity>,
    retained:Vec<Entity>,
    started:Instant,
    ready_frames:u8,
}
fn put_image(cache:&mut RenderCache,old:&RenderCache,images:&mut Assets<Image>,key:String,image:Image){
    let handle=old.images.get(&key).cloned().unwrap_or_else(||images.add(image));
    cache.images.insert(key,handle);
}
fn put_draw(commands:&mut Commands,root:Entity,cache:&mut RenderCache,old:&RenderCache,meshes:&mut Assets<Mesh>,materials:&mut Assets<StandardMaterial>,draw:world::Draw){
    let signature=signature(&draw);
    let tex=draw.shape.texture.as_ref().and_then(|k|cache.images.get(k)).cloned();
    let normal=draw.shape.look.normal.as_ref().and_then(|k|cache.images.get(k)).cloned();
    let key=material_key(&draw);let flags=draw.shape.look.flags;
    let material=cache.materials.entry(key.clone()).or_insert_with(||{
        // If texture was retained, the old material references that same handle.
        old.materials.get(&key).cloned().unwrap_or_else(||materials.add(StandardMaterial{
            base_color:if tex.is_some(){Color::WHITE}else if draw.terrain{Color::srgb(0.48,0.39,0.26)}else{Color::srgb(0.65,0.65,0.65)},
            base_color_texture:tex,normal_map_texture:normal,flip_normal_map_y:true,perceptual_roughness:(draw.shape.look.roughness as f32/255.0).max(if draw.terrain{0.9}else{0.60}),reflectance:if flags&4!=0&&flags&3==0{0.24}else{0.0},unlit:flags&2!=0,depth_bias:if flags&1!=0{nvf_assets::nif_material::DECAL_BIAS as f32}else{0.0},cull_mode:None,
            alpha_mode:if flags&16!=0{AlphaMode::Add}else if flags&32!=0{AlphaMode::Multiply}else if flags&8!=0{AlphaMode::Blend}else{draw.shape.alpha.map(AlphaMode::Mask).unwrap_or(AlphaMode::Opaque)},..default()
        }))
    }).clone();
    let distant=draw.stable.as_ref().is_some_and(|k|k.starts_with("far:")||k.starts_with("lod:"));
    let reference=draw.stable.as_deref().and_then(|k|k.strip_prefix("ref:")).and_then(|k|k.split(':').next()).and_then(|id|u32::from_str_radix(id,16).ok());
    let local_door=draw.shape.look.local_door;
    let morph=draw.shape.look.morph.clone();
    let motion=draw.shape.motion;
    let mesh=if let Some(key)=draw.key{cache.meshes.entry(key.clone()).or_insert_with(||old.meshes.get(&key).cloned().unwrap_or_else(||meshes.add(draw.shape.mesh))).clone()}else{meshes.add(draw.shape.mesh)};
    let entity=commands.spawn((Mesh3d(mesh),MeshMaterial3d(material),draw.transform)).id();
    if distant||flags&11!=0{commands.entity(entity).insert(bevy::light::NotShadowCaster);}
    if let Some(id)=reference{commands.entity(entity).insert(PlacedRef(id));}
    if let Some(morph)=morph{commands.entity(entity).insert(super::ios_assets::MorphDraw(morph));}
    if let Some(id)=draw.dynamic{commands.entity(entity).insert(super::ios_physics::DynamicDraw{id,base:draw.transform});}
    else if let Some(motion)=motion{if local_door{if let Some(id)=reference{commands.entity(entity).insert(super::ios_gameplay::DoorDraw{id,motion,base:draw.transform});}}else{commands.entity(entity).insert(super::ios_assets::AnimatedDraw{motion,base:draw.transform});}}
    if let Some(key)=signature{commands.entity(entity).insert(StableDraw(key));}
    commands.entity(root).add_child(entity);
}
#[allow(dead_code)]
pub(super) fn spawn_world(commands:&mut Commands,meshes:&mut Assets<Mesh>,images:&mut Assets<Image>,materials:&mut Assets<StandardMaterial>,draws:Vec<world::Draw>,textures:BTreeMap<String,Image>,environment:super::ios_environment::Environment){
    let root=commands.spawn((WorldRoot,Transform::IDENTITY,Visibility::Visible)).id();
    let mut cache=RenderCache::default();let old=RenderCache::default();
    for (key,image) in textures{put_image(&mut cache,&old,images,key,image);}
    for draw in draws{put_draw(commands,root,&mut cache,&old,meshes,materials,draw);}
    super::ios_environment::spawn(commands,root,meshes,materials,&cache.images,environment);
}

impl Stream{
    pub(super) fn begin(&mut self,scene:world::Scene){
        *self=Self::default();self.initial=Some(scene);self.pending=true;
    }
    pub(super) fn loading_first(&self)->bool{self.initial.is_some()||self.staging.as_ref().is_some_and(|s|s.initial)}
}
fn send(state:&mut Stream,scan:&DataScan,request:Request)->bool{
    if state.tx.is_none(){
        let (tx,rx)=mpsc::channel();
        let (reply,reader)=mpsc::channel();
        let game=scan.game.clone();let schemas=scan.schemas.clone();let cancel=state.cancel.clone();
        if std::thread::Builder::new().name("mojave-world-stream".into()).stack_size(8*1024*1024).spawn(move||worker(game,schemas,rx,reply,cancel)).is_err(){return false;}
        state.tx=Some(tx);state.rx=Some(Mutex::new(reader));
    }
    state.cancel.store(false,Ordering::Relaxed);
    state.last=Some(Instant::now());state.door_loading=matches!(&request,Request::Door{..});
    state.requested_grid=match &request{Request::Region{grid,..}=>Some(*grid),_=>None};
    if state.tx.as_ref().is_some_and(|tx|tx.send(request).is_ok()){state.pending=true;true}
    else{state.tx=None;state.rx=None;state.door_loading=false;false}
}

fn send_door(state:&mut Stream,scan:&DataScan,door:world::Door)->bool{
    let origin=door.world.and_then(|id|state.origins.get(&id).copied());
    send(state,scan,Request::Door{door,origin})
}
pub(super) fn tick(mut state:ResMut<Stream>,scan:Res<DataScan>,mut walk:ResMut<Walk>,mut camera:Query<&mut Transform,With<ViewerCamera>>,touches:Res<Touches>,windows:Query<&Window>,roots:Query<Entity,With<WorldRoot>>,mut commands:Commands,mut meshes:ResMut<Assets<Mesh>>,mut images:ResMut<Assets<Image>>,mut materials:ResMut<Assets<StandardMaterial>>,mut texts:Query<&mut Text,With<DataText>>,mut clear:ResMut<ClearColor>,log:Res<StartupLog>,stable:Query<(Entity,&StableDraw)>,actors:Query<(Entity,&super::ios_actors::ActorRoot)>){
    if scan.pending.is_some()||(!walk.active&&!state.loading_first()){
        if state.tx.is_some()||state.staging.is_some()||state.initial.is_some(){*state=Stream::default();}
        return;
    }
    let Some(mut cam)=camera.iter_mut().next() else{return;};
    // Read interaction before any pending/staging early return. A door is a higher-priority request.
    let forward=cam.rotation*Vec3::NEG_Z;
    let door=walk.doors.iter().filter_map(|d|super::ios_gameplay::aim(cam.translation,forward,d.pos+Vec3::Y*0.8,3.8,0.75).map(|score|(score,d))).min_by(|a,b|a.0.total_cmp(&b.0)).map(|(_,d)|d.clone()).filter(|d|d.destination_ref!=0);
    let use_pressed=windows.iter().next().is_some_and(|w|touches.iter_just_pressed().any(|t|t.position().distance(Vec2::new(w.width()-95.0,w.height()-139.0))<=39.0));
    if walk.active&&!walk.loading&&!walk.input_blocked&&!walk.game.panel&&!state.door_loading&&use_pressed{if let Some(door)=door.clone(){
        checkpoint(&log.0,&format!("Door requested {:08X} -> {:08X}",door.source,door.destination_ref));
        walk.loading=true;walk.loading_label=format!("Loading {}",door.label);walk.stick=Vec2::ZERO;
        state.queued_door=Some(door);
        state.door_requested_at=Some(Instant::now());
        if let Some(stage)=state.staging.take(){commands.entity(stage.root).despawn();state.pending=false;}
        else if state.pending{state.cancel.store(true,Ordering::Relaxed);checkpoint(&log.0,"Door priority: cancelling exterior preparation");}
    }}
    if !state.pending{if let Some(door)=state.queued_door.take(){if !send_door(&mut state,&scan,door){walk.loading=false;walk.interaction="Unable to start destination load".into();}}}
    let now=Instant::now();let velocity=state.previous_camera.map(|(p,t)|{let dt=now.duration_since(t).as_secs_f32();if dt>0.0001&&dt<0.2{(cam.translation-p)/dt}else{Vec3::ZERO}}).unwrap_or(Vec3::ZERO);
    state.previous_camera=Some((cam.translation,now));
    let actual_grid=world::grid_at(walk.origin,cam.translation);
    let planar=Vec3::new(velocity.x,0.0,velocity.z);
    // Preparation measured 8–11 s on device; anticipate a full cell while running.
    let predicted=world::grid_at(walk.origin,cam.translation+planar.normalize_or_zero()*(if walk.running{105.0}else{55.0}));
    let grid_distance=|a:(i32,i32),b:(i32,i32)|(a.0-b.0).abs().max((a.1-b.1).abs());
     let current_game=walk.origin+Vec3::new(cam.translation.x,-cam.translation.z,cam.translation.y)/world::UNIT;
    let edge=fnv_world::CELL_SIZE;let margin=6.0/world::UNIT;
    let crossed=current_game.x<walk.grid.0 as f32*edge-margin||current_game.x>(walk.grid.0+1) as f32*edge+margin||current_game.y<walk.grid.1 as f32*edge-margin||current_game.y>(walk.grid.1+1) as f32*edge+margin;
    if let Some(mut scene)=state.initial.take(){
        if let Some(boot)=scene.bootstrap.take(){walk.game=boot.state;walk.loading_tip=boot.tip;walk.loading_image=boot.art.map(|im|images.add(im));}
        walk.loading=true;walk.loading_label="Loading Goodsprings".into();
        let root=commands.spawn((WorldRoot,Transform::IDENTITY,Visibility::Hidden)).id();
        let images=std::mem::take(&mut scene.textures).into_iter().collect();
        let draws=std::mem::take(&mut scene.draws).into();
        let request=Request::Region{world:scene.world.unwrap_or(0x000DA726),grid:scene.grid,origin:scene.origin};
        state.staging=Some(Stage{initial:true,scene,request,root,images,draws,cache:RenderCache::default(),reuse:BTreeMap::new(),retained:Vec::new(),started:Instant::now(),ready_frames:0});
    }
    if let Some(mut stage)=state.staging.take(){
        let ordinary=!stage.initial&&matches!(&stage.request,Request::Region{..});
        if ordinary&&grid_distance(actual_grid,stage.scene.grid)>world::NEAR_RADIUS&&actual_grid!=walk.grid{
            commands.entity(stage.root).despawn();state.pending=false;state.requested_grid=None;
            checkpoint(&log.0,&format!("Discarded obsolete staged region {:?}; actual {:?}",stage.scene.grid,actual_grid));return;
        }
         let start=Instant::now();
        // Upload at most 8 MiB of fresh texture data or eight images per update.
        let mut bytes=0usize;let mut count=0;
        let (image_limit,byte_limit,draw_limit)=if stage.initial||state.door_loading{(8,8*1024*1024,64)}else{(6,6*1024*1024,48)};
        while count<image_limit&&bytes<byte_limit&&start.elapsed()<Duration::from_millis(3){
            let Some((key,image))=stage.images.pop_front()else{break;};
            if !state.live.images.contains_key(&key){bytes+=image.data.as_ref().map_or(0,|d|d.len());count+=1;}
            put_image(&mut stage.cache,&state.live,&mut images,key,image);
        }
        if stage.images.is_empty(){
            let mut fresh=0;
            while fresh<draw_limit{
                if start.elapsed()>Duration::from_millis(4){break;}
                let Some(draw)=stage.draws.pop_front()else{break;};
                if draw.stable.as_deref().and_then(|k|k.strip_prefix("ref:")).and_then(|k|k.split(':').next()).and_then(|k|u32::from_str_radix(k,16).ok()).is_some_and(|id|walk.game.collected.contains(&id)){continue;}
                if let Some(entity)=signature(&draw).and_then(|k|stage.reuse.remove(&k)){
                    if let Some(key)=draw.key.as_ref(){if let Some(h)=state.live.meshes.get(key){stage.cache.meshes.insert(key.clone(),h.clone());}}
                    let key=material_key(&draw);if let Some(h)=state.live.materials.get(&key){stage.cache.materials.insert(key,h.clone());}
                    stage.retained.push(entity);
                }else{fresh+=1;put_draw(&mut commands,stage.root,&mut stage.cache,&state.live,&mut meshes,&mut materials,draw);}
            }
        }
        if !stage.images.is_empty()||!stage.draws.is_empty()||stage.ready_frames<3{
            if stage.images.is_empty()&&stage.draws.is_empty(){stage.ready_frames+=1;}
            if stage.initial{for mut txt in &mut texts{txt.0=format!("Loading Goodsprings...\n{} images | {} meshes remaining",stage.images.len(),stage.draws.len());}}
            state.staging=Some(stage);walk.interaction=if state.door_loading||state.queued_door.is_some(){"Loading door destination...".into()}else{door.as_ref().map(|d|format!("USE: {}",d.label)).unwrap_or_default()};return;
        }
        // A ready prediction is not a world transition until its destination is current.
        // Keep the entire old world visible (and interactive) while waiting at the boundary.
        if ordinary&&(!crossed||grid_distance(actual_grid,stage.scene.grid)>world::NEAR_RADIUS||grid_distance(actual_grid,stage.scene.grid)>=grid_distance(actual_grid,walk.grid)){
            if stage.started.elapsed()>Duration::from_secs(20){commands.entity(stage.root).despawn();state.pending=false;state.requested_grid=None;}
            else{state.staging=Some(stage);}
            return;
        }
        let scene=stage.scene;
        let teleport=matches!(&stage.request,Request::Door{..});
        let same_world=!scene.interior&&!walk.interior&&scene.world==walk.world&&scene.origin==walk.origin;
        if !stage.initial&&!scene.interior&&!teleport&&world::ground(&scene.heights,scene.origin,cam.translation.x,cam.translation.z).is_none(){
            commands.entity(stage.root).despawn();state.pending=false;
            checkpoint(&log.0,"Prepared region no longer covers player; previous world retained");
        }else{
            let started=Instant::now();
            // Reparent common static draws before retiring outgoing roots.
            for &entity in &stage.retained{commands.entity(stage.root).add_child(entity);}
            let mut retained_actors=0;
            if !stage.initial&&!teleport&&same_world{
                for (entity,actor) in &actors{
                    if scene.actors.iter().any(|p|p.id==actor.0){commands.entity(stage.root).add_child(entity);retained_actors+=1;}
                }
            }
            checkpoint(&log.0,&format!("Actor transition: {retained_actors} retained"));
            for e in &roots{if e!=stage.root{commands.entity(e).despawn();}}
            commands.entity(stage.root).insert(Visibility::Visible);
            super::ios_environment::spawn(&mut commands,stage.root,&mut meshes,&mut materials,&stage.cache.images,scene.environment);
            if stage.initial||teleport{cam.translation=scene.start;walk.yaw=scene.heading;walk.pitch=if stage.initial{-0.10}else{0.0};cam.rotation=Quat::from_euler(EulerRot::YXZ,walk.yaw,walk.pitch,0.0);}
            if stage.initial{walk.active=true;}
            commands.insert_resource(super::ios_actors::Region{root:stage.root,plans:scene.actors});
            if !walk.interior{if let Some(old)=walk.physics.as_ref(){old.capture(&mut state.saved);}}
            let mut next=super::ios_physics::Player::new(scene.physics,scene.origin,cam.translation,scene.interior);
            if !scene.interior{if let Some(p)=next.as_mut(){p.restore(&state.saved,&scene.heights);if same_world&&!teleport{if let Some(old)=walk.physics.as_ref(){p.continue_character(old);}}}}
            if let Some(id)=scene.world{state.origins.insert(id,scene.origin);}
            walk.world=scene.world;walk.origin=scene.origin;walk.grid=scene.grid;walk.heights=scene.heights;walk.physics=next;walk.doors=scene.doors;walk.interior=scene.interior;walk.game.items=scene.items;
            { let w=&mut *walk; for d in &w.doors{if d.destination_ref==0{w.game.open.entry(d.source).or_insert(d.default_open);}} }
            let collected:Vec<_>=walk.game.collected.iter().copied().collect();
            let open:Vec<_>=walk.doors.iter().filter(|d|d.destination_ref==0&&walk.game.open.get(&d.source)==Some(&true)).map(|d|d.source).collect();
            if let Some(physics)=walk.physics.as_mut(){for id in collected{physics.remove_pickup(id);}for id in open{physics.door_open(id,true);}}
            if stage.initial||teleport{walk.loading=false;walk.input_blocked=true;walk.stick=Vec2::ZERO;}
            walk.interaction.clear();
            walk.velocity=0.0;walk.grounded=true;
            state.live=stage.cache;state.pending=false;state.door_loading=false;state.requested_grid=None;state.previous_camera=None;
            clear.0=if walk.interior{Color::srgb(0.045,0.045,0.04)}else{Color::srgb(0.53,0.62,0.70)};
            for mut t in &mut texts{t.0=format!("{} | {} cells | {} objects\n{} triangles | {} textured draws",scene.name,scene.cells,scene.placed,scene.triangles,scene.textured);}
            checkpoint(&log.0,&format!("World transition PASS: {} grid {:?} | {} cells | {} objects | {} triangles | interior {}",scene.name,scene.grid,scene.cells,scene.placed,scene.triangles,scene.interior));
            checkpoint(&log.0,&format!("Streaming: {} retained draws | {:.1} ms staged | {:.1} ms commit | {} live images | {} saved exterior bodies",stage.retained.len(),stage.started.elapsed().as_secs_f32()*1000.0,started.elapsed().as_secs_f32()*1000.0,state.live.images.len(),state.saved.len()));
            checkpoint(&log.0,&scene.detail);
            if teleport{if let Some(t)=state.door_requested_at.take(){checkpoint(&log.0,&format!("Door total latency: {:.1} ms",t.elapsed().as_secs_f32()*1000.0));}}
            // Camera and world identity may have changed during a teleport. Never
            // schedule another request using coordinates sampled before that commit.
            return;
        }
    }
    let received=state.rx.as_ref().and_then(|r|r.lock().ok().map(|r|r.try_recv()));
    match received{
        Some(Ok(reply))=>{
            // A door selected while a region decoded is never lost behind that region.
            if let Some(door)=state.queued_door.take(){state.pending=false;if !send_door(&mut state,&scan,door){walk.loading=false;walk.interaction="Unable to start destination load".into();}return;}
            match reply.result{
            Ok(mut scene)=>{
                if matches!(&reply.request,Request::Region{..})&&grid_distance(actual_grid,scene.grid)>world::NEAR_RADIUS&&actual_grid!=walk.grid{
                    state.pending=false;state.requested_grid=None;checkpoint(&log.0,&format!("Discarded obsolete worker region {:?}; actual {:?}",scene.grid,actual_grid));return;
                }
                let same_world=!scene.interior&&!walk.interior&&scene.world==walk.world&&scene.origin==walk.origin;
                if !same_world{
                    // Texture keys are archive paths (baked terrain also includes world ID).
                    // Preserve those GPU handles during a door transition, but never reuse
                    // world-space mesh keys across different origins.
                    state.live.meshes.clear();
                }
                let reuse=if same_world&&!state.live.images.is_empty(){stable.iter().map(|(e,k)|(k.0.clone(),e)).collect()}else{BTreeMap::new()};
                let root=commands.spawn((WorldRoot,Transform::IDENTITY,Visibility::Hidden)).id();
                let images=std::mem::take(&mut scene.textures).into_iter().collect();
                let draws=std::mem::take(&mut scene.draws).into();
                state.staging=Some(Stage{initial:false,scene,request:reply.request,root,images,draws,cache:RenderCache::default(),reuse,retained:Vec::new(),started:Instant::now(),ready_frames:0});
                walk.interaction=if state.door_loading{"Loading door destination...".into()}else{door.as_ref().map(|d|format!("USE: {}",d.label)).unwrap_or_default()};return;
            }
            Err(e)=>{state.pending=false;state.door_loading=false;walk.loading=false;walk.input_blocked=true;checkpoint(&log.0,&format!("World transition FAIL: {e}"));walk.interaction=format!("Load failed: {e}");state.last=Some(Instant::now());return;}
        }},
        Some(Err(mpsc::TryRecvError::Disconnected))=>{state.pending=false;state.door_loading=false;walk.loading=false;walk.input_blocked=true;state.tx=None;state.rx=None;state.last=Some(Instant::now());checkpoint(&log.0,"World worker disconnected; old scene retained");}
        _=>{}
    }
    if state.pending{
        walk.interaction=if state.door_loading||state.queued_door.is_some(){"Loading door destination...".into()}else{door.as_ref().map(|d|format!("USE: {}",d.label)).unwrap_or_default()};
        return;
    }
    walk.interaction=door.as_ref().map(|d|format!("USE: {}",d.label)).unwrap_or_default();
    if walk.interior||walk.loading||walk.game.panel{return;}
    let Some(world)=walk.world else{return;};
    // Predict only a neighboring cell, but use the actual cell if already across.
    // A six metre deadband avoids jitter-driven oscillation at a cell boundary.
    let game=walk.origin+Vec3::new(cam.translation.x,-cam.translation.z,cam.translation.y)/world::UNIT;
    let edge=fnv_world::CELL_SIZE;
    let margin=6.0/world::UNIT;
    let outside=game.x<(walk.grid.0 as f32)*edge-margin||game.x>((walk.grid.0+1) as f32)*edge+margin||game.y<(walk.grid.1 as f32)*edge-margin||game.y>((walk.grid.1+1) as f32)*edge+margin;
    let grid=if planar.length()>=0.4&&planar.length()<=12.0&&grid_distance(predicted,actual_grid)<=world::NEAR_RADIUS{predicted}else if outside{actual_grid}else{return;};
    let delta=Vec3::new((grid.0-walk.grid.0) as f32,0.0,-(grid.1-walk.grid.1) as f32);
    if grid!=walk.grid&&(outside||planar.dot(delta)>0.25)&&state.last.is_none_or(|t|t.elapsed()>Duration::from_millis(700)){
        send(&mut state,&scan,Request::Region{world,grid,origin:walk.origin});
    }
}
