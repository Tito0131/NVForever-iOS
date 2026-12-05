//! Background rolling region preparation and original teleport-door interior preview.
use bevy::{prelude::*,input::touch::Touches};
use std::{collections::BTreeMap,path::PathBuf,sync::{mpsc,Mutex},time::{Duration,Instant}};
use super::{ios_world as world,ios_assets,DataScan,Walk,ViewerCamera,WorldRoot,DataText,StartupLog,checkpoint};

#[derive(Clone)]
enum Request { Region{grid:(i32,i32),origin:Vec3}, Interior(world::Door) }
struct Reply{request:Request,result:Result<world::Scene,String>}
#[derive(Resource,Default)]
pub(super) struct Stream{
    tx:Option<mpsc::Sender<Request>>,
    rx:Option<Mutex<mpsc::Receiver<Reply>>>,
    pending:bool,
    last:Option<Instant>,
    exterior:Option<(Vec3,Transform,(i32,i32),f32,f32)>,
}

fn worker(game:PathBuf,schemas:PathBuf,rx:mpsc::Receiver<Request>,tx:mpsc::Sender<Reply>){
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
            let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||match &request{
                Request::Region{grid,origin}=>world::region(&vfs,&nif,&lo,&ix,&schema,*grid,*origin,&progress),
                Request::Interior(door)=>world::interior(&vfs,&nif,&lo,&ix,&schema,door,&progress),
            })).unwrap_or_else(|_|Err("World worker preparation panicked".into()));
            if tx.send(Reply{request,result}).is_err(){break;}
        }
        Ok::<(),String>(())
    })();
    if let Err(err)=result{let _=tx.send(Reply{request:first,result:Err(err)});}
}

pub(super) fn spawn_world(commands:&mut Commands,meshes:&mut Assets<Mesh>,images:&mut Assets<Image>,materials:&mut Assets<StandardMaterial>,draws:Vec<world::Draw>,textures:BTreeMap<String,Image>,environment:super::ios_environment::Environment){
    let root=commands.spawn((WorldRoot,Transform::IDENTITY,Visibility::Visible)).id();
    let handles:BTreeMap<_,_>=textures.into_iter().map(|(key,im)|(key,images.add(im))).collect();
    let mut material_cache=BTreeMap::new();
    let mut mesh_cache:BTreeMap<(String,usize),Handle<Mesh>>=BTreeMap::new();
    for draw in draws{
        let tex=draw.shape.texture.as_ref().and_then(|k|handles.get(k)).cloned();
        let key=(draw.shape.texture.clone(),draw.shape.alpha.map(|v|(v*255.0) as u8),draw.terrain);
        let material=material_cache.entry(key).or_insert_with(||materials.add(StandardMaterial{
            base_color:if tex.is_some(){Color::WHITE}else if draw.terrain{Color::srgb(0.48,0.39,0.26)}else{Color::srgb(0.65,0.65,0.65)},
            base_color_texture:tex,perceptual_roughness:0.9,cull_mode:None,
            alpha_mode:draw.shape.alpha.map(AlphaMode::Mask).unwrap_or(AlphaMode::Opaque),..default()
        })).clone();
        let mesh=if let Some(key)=draw.key{mesh_cache.entry(key).or_insert_with(||meshes.add(draw.shape.mesh)).clone()}else{meshes.add(draw.shape.mesh)};
        let entity=commands.spawn((Mesh3d(mesh),MeshMaterial3d(material),draw.transform)).id();
        if let Some(id)=draw.dynamic{commands.entity(entity).insert(super::ios_physics::DynamicDraw{id,base:draw.transform});}
        commands.entity(root).add_child(entity);
    }
    super::ios_environment::spawn(commands,root,meshes,materials,&handles,environment);
}

fn send(state:&mut Stream,scan:&DataScan,request:Request)->bool{
    if state.tx.is_none(){
        let (tx,rx)=mpsc::channel();
        let (reply,reader)=mpsc::channel();
        let game=scan.game.clone();let schemas=scan.schemas.clone();
        if std::thread::Builder::new().name("mojave-world-stream".into()).stack_size(8*1024*1024).spawn(move||worker(game,schemas,rx,reply)).is_err(){return false;}
        state.tx=Some(tx);state.rx=Some(Mutex::new(reader));
    }
    state.last=Some(Instant::now());
    if state.tx.as_ref().is_some_and(|tx|tx.send(request).is_ok()){state.pending=true;true}
    else{state.tx=None;state.rx=None;false}
}

pub(super) fn tick(mut state:ResMut<Stream>,scan:Res<DataScan>,mut walk:ResMut<Walk>,mut camera:Query<&mut Transform,With<ViewerCamera>>,touches:Res<Touches>,windows:Query<&Window>,roots:Query<Entity,With<WorldRoot>>,mut commands:Commands,mut meshes:ResMut<Assets<Mesh>>,mut images:ResMut<Assets<Image>>,mut materials:ResMut<Assets<StandardMaterial>>,mut texts:Query<&mut Text,With<DataText>>,mut clear:ResMut<ClearColor>,log:Res<StartupLog>){
    if !walk.active || scan.pending.is_some(){if state.tx.is_some(){*state=Stream::default();}return;}
    let Some(mut cam)=camera.iter_mut().next() else{return;};
    let received=state.rx.as_ref().and_then(|r|r.lock().ok().map(|r|r.try_recv()));
    match received{
        Some(Ok(reply))=>{
            state.pending=false;
            match reply.result{
                Ok(scene)=>{
                    let entering=matches!(&reply.request,Request::Interior(_));
                    let returning=walk.interior&&!scene.interior;
                    if !scene.interior&&!returning && world::ground(&scene.heights,scene.origin,cam.translation.x,cam.translation.z).is_none(){
                        checkpoint(&log.0,"Stream result no longer covers player; old region retained");
                    }else{
                        for e in &roots{commands.entity(e).despawn();}
                        spawn_world(&mut commands,&mut meshes,&mut images,&mut materials,scene.draws,scene.textures,scene.environment);
                        if entering{cam.translation=scene.start;walk.yaw=scene.heading;walk.pitch=0.0;}
                        if returning{if let Some((_,saved,_,yaw,pitch))=state.exterior.take(){*cam=saved;walk.yaw=yaw;walk.pitch=pitch;}}
                        walk.origin=scene.origin;walk.grid=scene.grid;walk.heights=scene.heights;let mut next_physics=super::ios_physics::Player::new(scene.physics,scene.origin,cam.translation,scene.interior);
                        if !entering&&!returning{if let (Some(next),Some(old))=(next_physics.as_mut(),walk.physics.as_ref()){next.inherit(old);}}
                        walk.physics=next_physics;walk.doors=scene.doors;walk.interior=scene.interior;
                        walk.velocity=0.0;walk.grounded=true;
                        clear.0=if walk.interior{Color::srgb(0.045,0.045,0.04)}else{Color::srgb(0.53,0.62,0.70)};
                        for mut t in &mut texts{t.0=format!("{} | {} cells | {} objects\n{} triangles | {} textured draws",scene.name,scene.cells,scene.placed,scene.triangles,scene.textured);}
                        checkpoint(&log.0,&format!("World transition PASS: {} grid {:?} | {} cells | {} objects | {} triangles | interior {}",scene.name,scene.grid,scene.cells,scene.placed,scene.triangles,scene.interior));
                        // Append scene record details to engine log; game preflight remains intact.
                        checkpoint(&log.0,&scene.detail);
                    }
                }
                Err(e)=>{checkpoint(&log.0,&format!("World transition FAIL: {e}"));walk.interaction=format!("Load failed: {e}");state.last=Some(Instant::now());return;}
            }
        }
        Some(Err(mpsc::TryRecvError::Disconnected))=>{state.pending=false;state.tx=None;state.rx=None;state.last=Some(Instant::now());checkpoint(&log.0,"World worker disconnected; old scene retained");}
        _=>{}
    }
    if state.pending{walk.interaction="Loading original world data...".into();return;}
    let use_pressed=windows.iter().next().is_some_and(|w|touches.iter_just_pressed().any(|t|t.position().distance(Vec2::new(w.width()-95.0,w.height()-139.0))<=39.0));
    if walk.interior{
        walk.interaction="Interior preview | USE: return outside".into();
        if use_pressed{if let Some((origin,_,grid,_,_))=state.exterior.as_ref(){let req=Request::Region{grid:*grid,origin:*origin};send(&mut state,&scan,req);}}
        return;
    }
    let forward=cam.rotation*Vec3::NEG_Z;
    let door=walk.doors.iter().filter_map(|d|{
        let offset=d.pos+Vec3::Y*0.8-cam.translation;let dist=offset.length();
        (dist<4.8 && forward.dot(offset.normalize_or_zero())>0.35).then_some((dist,d))
    }).min_by(|a,b|a.0.total_cmp(&b.0)).map(|(_,d)|d.clone());
    walk.interaction=door.as_ref().map(|d|format!("USE: {}",d.label)).unwrap_or_default();
    if use_pressed{if let Some(door)=door{
        state.exterior=Some((walk.origin,*cam,walk.grid,walk.yaw,walk.pitch));
        send(&mut state,&scan,Request::Interior(door));return;
    }}
    let grid=world::grid_at(walk.origin,cam.translation);
    if grid!=walk.grid&&state.last.is_none_or(|t|t.elapsed()>Duration::from_secs(3)){
        send(&mut state,&scan,Request::Region{grid,origin:walk.origin});
    }
}
