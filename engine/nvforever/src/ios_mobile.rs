//! Landscape touch UI and bounded terrain-following movement.
use bevy::{prelude::*,input::touch::Touches};
use super::{Walk,ViewerCamera,StartupLog,checkpoint,ios_world};

#[derive(Component)]
pub(super) enum Hud { Ring, Knob, Jump, Run, Use, Prompt, Cross, Stats, InventoryButton, Inventory, Loading, LoadingText }
const GREEN:Color=Color::srgb(0.68,0.95,0.59);
const PANEL:Color=Color::srgba(0.02,0.09,0.035,0.48);
const RADIUS:f32=49.0;

pub(super) fn setup(mut commands:Commands) {
    commands.spawn((Node{position_type:PositionType::Absolute,width:Val::Percent(100.0),height:Val::Percent(100.0),..default()},BackgroundColor(Color::BLACK),ImageNode::default(),GlobalZIndex(100),Visibility::Hidden,Hud::Loading));
    commands.spawn((Text::new("Loading..."),TextFont{font_size:FontSize::Px(18.0),..default()},TextColor(Color::srgb(1.0,0.72,0.23)),BackgroundColor(Color::srgba(0.0,0.0,0.0,0.82)),Node{position_type:PositionType::Absolute,top:Val::Percent(7.0),left:Val::Percent(12.0),right:Val::Percent(12.0),padding:UiRect::all(Val::Px(12.0)),..default()},GlobalZIndex(101),Visibility::Hidden,Hud::LoadingText));
    commands.spawn((Text::new("ITEMS / DATA"),TextFont{font_size:FontSize::Px(14.0),..default()},TextColor(GREEN),BackgroundColor(PANEL),Node{position_type:PositionType::Absolute,top:Val::Px(45.0),right:Val::Px(64.0),padding:UiRect::all(Val::Px(9.0)),..default()},Visibility::Hidden,Hud::InventoryButton));
    commands.spawn((Text::new(""),TextFont{font_size:FontSize::Px(16.0),..default()},TextColor(GREEN),BackgroundColor(Color::srgba(0.01,0.03,0.02,0.97)),Node{position_type:PositionType::Absolute,left:Val::Percent(15.0),right:Val::Percent(15.0),top:Val::Percent(16.0),bottom:Val::Percent(12.0),padding:UiRect::all(Val::Px(15.0)),..default()},GlobalZIndex(20),Visibility::Hidden,Hud::Inventory));
    let ring=Node{position_type:PositionType::Absolute,width:Val::Px(98.0),height:Val::Px(98.0),left:Val::Px(64.0),bottom:Val::Px(30.0),border:UiRect::all(Val::Px(1.5)),border_radius:BorderRadius::MAX,..default()};
    commands.spawn((ring,BackgroundColor(PANEL),BorderColor::all(GREEN),Visibility::Hidden,Hud::Ring));
    commands.spawn((Node{position_type:PositionType::Absolute,width:Val::Px(38.0),height:Val::Px(38.0),left:Val::Px(94.0),bottom:Val::Px(60.0),border_radius:BorderRadius::MAX,..default()},BackgroundColor(Color::srgba(0.68,0.95,0.59,0.55)),Visibility::Hidden,Hud::Knob));
    for (label,right,bottom,kind) in [("JUMP",64.0,34.0,Hud::Jump),("RUN",136.0,22.0,Hud::Run),("USE",64.0,108.0,Hud::Use)] {
        commands.spawn((Node{position_type:PositionType::Absolute,right:Val::Px(right),bottom:Val::Px(bottom),width:Val::Px(62.0),height:Val::Px(62.0),border:UiRect::all(Val::Px(1.5)),border_radius:BorderRadius::MAX,align_items:AlignItems::Center,justify_content:JustifyContent::Center,..default()},BackgroundColor(PANEL),BorderColor::all(GREEN),Visibility::Hidden,kind))
            .with_children(|p|{p.spawn((Text::new(label),TextFont{font_size:FontSize::Px(13.0),..default()},TextColor(GREEN)));});
    }
    commands.spawn((Text::new(""),TextFont{font_size:FontSize::Px(13.0),..default()},TextColor(GREEN),BackgroundColor(PANEL),Node{position_type:PositionType::Absolute,left:Val::Percent(36.0),top:Val::Percent(56.0),padding:UiRect::all(Val::Px(5.0)),..default()},Visibility::Hidden,Hud::Prompt));
    commands.spawn((Text::new("+"),TextFont{font_size:FontSize::Px(22.0),..default()},TextColor(GREEN),Node{position_type:PositionType::Absolute,left:Val::Percent(50.0),top:Val::Percent(50.0),margin:UiRect{left:Val::Px(-7.0),top:Val::Px(-13.0),..default()},..default()},Visibility::Hidden,Hud::Cross));
    commands.spawn((Text::new(""),TextFont{font_size:FontSize::Px(13.0),..default()},TextColor(GREEN),BackgroundColor(PANEL),Node{position_type:PositionType::Absolute,right:Val::Px(64.0),top:Val::Px(12.0),padding:UiRect::all(Val::Px(5.0)),..default()},Visibility::Hidden,Hud::Stats));
}

fn button(p:Vec2,center:Vec2)->bool {p.distance(center)<=39.0}
pub(super) fn walk_camera(time:Res<Time>,touches:Res<Touches>,windows:Query<&Window>,mut walk:ResMut<Walk>,mut camera:Query<&mut Transform,(With<ViewerCamera>,Without<super::ios_actors::ActorRoot>)>,actors:Query<(&Transform,&super::ios_gameplay::ActorTarget),Without<ViewerCamera>>) {
    if !walk.active{return;}
    if walk.loading||walk.game.panel{walk.stick=Vec2::ZERO;return;}
    if walk.input_blocked{if touches.iter().next().is_none(){walk.input_blocked=false;}else{return;}}
    let Some(w)=windows.iter().next() else{return;};
    let (width,height)=(w.width(),w.height());
    if width<height {return;} // ignore gestures during initial orientation transition
    let stick_center=Vec2::new(113.0,height-79.0);
    let jump_center=Vec2::new(width-95.0,height-65.0);
    let run_center=Vec2::new(width-167.0,height-53.0);
    let use_center=Vec2::new(width-95.0,height-139.0);
    let mut jump=false;
    for t in touches.iter_just_pressed() {
        if button(t.position(),jump_center){jump=true;}
        if button(t.position(),run_center){walk.running=!walk.running;}
    }
    let mut input=Vec2::ZERO;
    for t in touches.iter() {
        let start=t.start_position();
        if button(start,jump_center)||button(start,run_center)||button(start,use_center){continue;}
        if start.distance(stick_center)<RADIUS+25.0 {
            input=((t.position()-stick_center)/RADIUS).clamp_length_max(1.0);
        } else if start.x>width*0.5 && start.y>50.0 && start.x<width-50.0 {
            let delta=t.delta();walk.yaw-=delta.x*0.005;walk.pitch=(walk.pitch-delta.y*0.005).clamp(-1.35,1.35);
        }
    }
    if input.length()<0.10 {input=Vec2::ZERO;}
    walk.stick=input;
    let dt=time.delta_secs().min(0.05);
    let rotation=Quat::from_rotation_y(walk.yaw);
    let speed=if walk.running{6.5}else{3.5};
    for mut c in &mut camera{
        c.rotation=Quat::from_euler(EulerRot::YXZ,walk.yaw,walk.pitch,0.0);
        let mut velocity=rotation*Vec3::new(input.x,0.0,input.y)*speed;
        // Player-side capsule approximation; leave the authoritative world solver in control.
        for (a,target) in &actors{if !target.solid|| (a.translation.y-(c.translation.y-1.65)).abs()>1.2{continue;}let offset=Vec3::new(c.translation.x-a.translation.x,0.0,c.translation.z-a.translation.z);let dist=offset.length();if dist<0.75&&dist>0.001{let n=offset/dist;let into=velocity.dot(n);if into<0.0{velocity-=n*into;}}}
        let walk=&mut *walk;
        if let Some(physics)=walk.physics.as_mut(){
            let (eye,grounded)=physics.advance(dt,velocity,rotation,jump,&walk.heights);
            c.translation=eye;walk.grounded=grounded;
            continue;
        }
        // Emergency preview fallback if an interior has no decoded solid shapes.
        let step=velocity*dt;
        // Axis-separated slide; allow walking out of a bound if spawned inside.
        for axis in [Vec3::new(step.x,0.0,0.0),Vec3::new(0.0,0.0,step.z)] {
            let mut next=c.translation+axis;
            if let Some(ground)=floor_at(&walk,next.x,next.z) {
                if ground+1.8>next.y+0.65 {continue;}
                next.y=next.y.max(ground+1.8);
                c.translation=next;
            }
        }
        if jump&&walk.grounded{walk.velocity=4.5;walk.grounded=false;}
        if let Some(ground)=floor_at(&walk,c.translation.x,c.translation.z) {
            let floor=ground+1.8;
            walk.velocity-=12.0*dt;
            let next=c.translation.y+walk.velocity*dt;
            if next<=floor {c.translation.y=floor;walk.velocity=0.0;walk.grounded=true;}
            else {c.translation.y=next;walk.grounded=false;}
        }
    }
}

#[derive(Default)]
pub(super) struct Perf { seconds:f32,frames:u32, peak:f32,report:f32,fps:f32,ms:f32,active:bool,interval_frames:u32,interval_peak:f32,slow:u32,very_slow:u32 }
pub(super) fn hud(time:Res<Time<Real>>,walk:Res<Walk>,windows:Query<&Window>,mut perf:Local<Perf>,log:Res<StartupLog>,mut ui:Query<(&Hud,&mut Visibility,&mut Node,Option<&mut Text>,Option<&mut BackgroundColor>,Option<&mut ImageNode>)>) {
    let dt=time.delta_secs();
    if !walk.active{perf.active=false;perf.seconds=0.0;perf.frames=0;perf.peak=0.0;perf.report=0.0;perf.interval_frames=0;perf.interval_peak=0.0;perf.slow=0;perf.very_slow=0;}
    let eligible=perf.active&&walk.active;
    perf.active=walk.active;
    if eligible&&dt>0.5{checkpoint(&log.0,&format!("Long frame or suspension: {:.1} ms",dt*1000.0));}
    if eligible&&dt>0.0 {
        perf.seconds+=dt;perf.frames+=1;perf.peak=perf.peak.max(dt*1000.0);perf.report+=dt;perf.interval_frames+=1;perf.interval_peak=perf.interval_peak.max(dt*1000.0);if dt>0.025{perf.slow+=1;}if dt>0.050{perf.very_slow+=1;}
        if perf.seconds>=1.0 {
            perf.fps=perf.frames as f32/perf.seconds;perf.ms=perf.peak;perf.seconds=0.0;perf.frames=0;perf.peak=0.0;
        }
        if perf.report>=10.0 {
            if let Some(w)=windows.iter().next(){checkpoint(&log.0,&format!("World update rate {:.1} FPS | max frame {:.1} ms | {}x{} physical | landscape {} | available process memory {} MiB | slow frames >25ms {} | >50ms {} | sample frames {}",perf.interval_frames as f32/perf.report,perf.interval_peak,w.resolution.physical_width(),w.resolution.physical_height(),w.width()>w.height(),available_memory_mib(),perf.slow,perf.very_slow,perf.interval_frames));}
            perf.report=0.0;perf.interval_frames=0;perf.interval_peak=0.0;perf.slow=0;perf.very_slow=0;
        }
    }
    for (kind,mut vis,mut node,text,background,image) in &mut ui{
        let show=match kind{Hud::Loading|Hud::LoadingText=>walk.loading,Hud::Inventory=>walk.active&&!walk.loading&&walk.game.panel,Hud::InventoryButton=>walk.active&&!walk.loading,_=>walk.active&&!walk.loading&&!walk.game.panel};
        let show=if show{Visibility::Visible}else{Visibility::Hidden};
        if *vis!=show{*vis=show;}
        if show==Visibility::Hidden{continue;}
        match kind{
            Hud::Loading=>{if let Some(mut im)=image{if let Some(h)=walk.loading_image.as_ref(){im.image=h.clone();}}}
            Hud::LoadingText=>{if let Some(mut t)=text{let value=format!("{}\n{}",walk.loading_label,walk.loading_tip);if t.0!=value{t.0=value;}}}
            Hud::Inventory=>{if let Some(mut t)=text{let value=walk.game.menu_text();if t.0!=value{t.0=value;}}}
            Hud::Knob=>{node.left=Val::Px(94.0+walk.stick.x*30.0);node.bottom=Val::Px(60.0-walk.stick.y*30.0);}
            Hud::Run=>{if let Some(mut bg)=background{bg.0=if walk.running{Color::srgba(0.35,0.65,0.3,0.75)}else{PANEL};}}
            Hud::Prompt=>{if let Some(mut t)=text{if t.0!=walk.interaction{t.0=walk.interaction.clone();}}if walk.interaction.is_empty(){*vis=Visibility::Hidden;}}
            Hud::Stats=>{if let Some(mut t)=text{let value=format!("{:.0} FPS | peak {:.1} ms",perf.fps,perf.ms);if t.0!=value{t.0=value;}}}
            _=>{}
        }
    }
}


fn floor_at(walk:&Walk,x:f32,z:f32)->Option<f32>{
    // Interior staging uses the authored door-entry height as a temporary floor.
    // Limit movement to a small test radius; not a substitute for collision geometry.
    if walk.interior {return (x.abs()<=20.0&&z.abs()<=20.0).then_some(0.0);}
    ios_world::ground(&walk.heights,walk.origin,x,z)
}

#[cfg(target_os="ios")]
fn available_memory_mib()->usize{
    extern "C"{fn os_proc_available_memory()->usize;}
    // iOS reports memory available to this process before its system limit.
    (unsafe{os_proc_available_memory()})/(1024*1024)
}
#[cfg(not(target_os="ios"))]
fn available_memory_mib()->usize{0}
