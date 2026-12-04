//! First iOS engine bootstrap: no copyrighted game assets or network services.
use bevy::prelude::*;
use bevy::input::touch::Touches;
use std::sync::{mpsc, Mutex};
#[path = "ios_data.rs"]
mod ios_data;
#[path = "ios_assets.rs"]
mod ios_assets;
#[path = "ios_world.rs"]
mod ios_world;
use bevy::app::AppExit;
use bevy::window::{MonitorSelection, WindowMode};
use bevy::render::{RenderPlugin, settings::WgpuSettings};
use std::{fs, io::Write, path::{Path, PathBuf}};

const VERSION: &str = "0.0.8";

fn checkpoint(path: &Path, line: &str) {
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
        let _ = file.sync_data();
    }
}

#[derive(Resource)]
struct StartupLog(PathBuf);
#[derive(Component)]
struct Spin;
#[derive(Component)]
struct PreviewRoot;
#[derive(Component)]
struct WorldRoot;
#[derive(Component)]
struct PreviewFloor;
#[derive(Component)]
struct ViewerCamera;
#[derive(Resource,Default)]
struct Walk { active: bool, origin: Vec3, heights: std::collections::BTreeMap<(i32,i32),Vec<f32>>, yaw:f32, pitch:f32 }
#[derive(Component)]
struct StatusText;
#[derive(Resource)]
struct DataScan {
    game: PathBuf,
    schemas: PathBuf,
    report: PathBuf,
    pending: Option<Mutex<mpsc::Receiver<Result<ios_data::Report, String>>>>,
    progress: Option<Mutex<mpsc::Receiver<String>>>,
    started: bool,
}
#[derive(Component)]
struct DataText;

pub fn run() -> AppExit {
    // winit owns UIApplicationMain; never run UIKit's event loop a second time.
    let Some(container) = std::env::var_os("HOME").map(PathBuf::from).or_else(std::env::home_dir) else {
        std::eprintln!("Mojave: unable to locate the iOS sandbox");
        return AppExit::error();
    };
    let documents = container.join("Documents");
    if let Err(err) = fs::create_dir_all(&documents) {
        std::eprintln!("Mojave: Documents unavailable: {err}");
        return AppExit::error();
    }
    let log = documents.join("Mojave-Engine-Diagnostics.txt");
    let _ = fs::write(&log, format!("Project Mojave {VERSION}\nNative Rust entry: PASS\nTarget: aarch64-apple-ios\nGame data: separate read-only preflight\nNetwork: no requests\n"));
    let panic_log = log.clone();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        checkpoint(&panic_log, &format!("Rust panic: {info}"));
        previous(info);
    }));
    let home = fnv_install::EngineHome::new(documents.join("NVForever"));
    match home.create() {
        Ok(()) => checkpoint(&log, "NVForever EngineHome creation: PASS"),
        Err(err) => checkpoint(&log, &format!("NVForever EngineHome creation: FAIL ({err})")),
    }
    let probe = home.saves().join(".mojave-storage-probe");
    let storage_ok = fs::write(&probe, b"mojave").is_ok()
        && fs::read(&probe).map(|bytes| bytes.as_slice() == b"mojave").unwrap_or(false);
    let _ = fs::remove_file(probe);
    checkpoint(&log, if storage_ok { "NVForever save directory read/write: PASS" } else { "NVForever save directory read/write: FAIL" });
    let game = documents.join("Game").join("Data");
    match fs::create_dir_all(&game) {
        Ok(()) => checkpoint(&log, "Separate Game/Data directory: PASS"),
        Err(err) => checkpoint(&log, &format!("Separate Game/Data directory: FAIL ({err})")),
    }
    checkpoint(&log, "Creating Bevy app; requested backend: Metal only");
    let mut app = App::new();
    let schemas = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.join("schemas"))).unwrap_or_else(|| PathBuf::from("schemas"));
    app.insert_resource(DataScan { game: documents.join("Game"), schemas, report: documents.join("Mojave-Game-Diagnostics.txt"), pending: None, progress: None, started: false })
        .insert_resource(StartupLog(log.clone()))
        .init_resource::<Walk>()
        .insert_resource(ClearColor(Color::srgb(0.025, 0.045, 0.035)))
        .add_plugins(DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window { title: "Project Mojave".into(), mode: WindowMode::BorderlessFullscreen(MonitorSelection::Primary), ..default() }),
                ..default()
            })
            .set(RenderPlugin {
                render_creation: WgpuSettings {
                    backends: Some(wgpu::Backends::METAL),
                    ..default()
                }.into(),
                ..default()
            })
            .disable::<bevy::audio::AudioPlugin>())
        .add_systems(Startup, scene)
        .add_systems(Update, (spin, frame_checkpoint, data_scan, preview_motion, walk_camera));
    checkpoint(&log, "Bevy plugins added; entering iOS window event loop");
    app.run()
}

fn scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    log: Res<StartupLog>,
) {
    checkpoint(&log.0, "Bevy Startup schedule: PASS");
    commands.spawn((Camera3d::default(), ViewerCamera, Transform::from_xyz(4.0, 3.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y)));
    let cube = meshes.add(Cuboid::new(1.8, 1.8, 1.8));
    commands.spawn((
        Mesh3d(cube),
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::srgb(0.40, 0.90, 0.38), ..default() })),
        Transform::from_xyz(0.0, 0.4, 0.0),
        Spin,
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(6.0, 0.12, 6.0))),
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::srgb(0.18, 0.23, 0.19), ..default() })),
        Transform::from_xyz(0.0, -1.0, 0.0),
        PreviewFloor,
    ));
    commands.spawn((
        PointLight { intensity: 2_000_000.0, range: 30.0, ..default() },
        Transform::from_xyz(4.0, 6.0, 4.0),
    ));
    commands.spawn((
        Text::new("PROJECT MOJAVE  0.0.8\nTap header to rescan"),
        TextFont { font_size: FontSize::Px(16.0), ..default() },
        TextColor(Color::srgb(0.63, 0.95, 0.58)),
        Node { position_type: PositionType::Absolute, top: Val::Px(65.0), left: Val::Px(18.0), ..default() },
        StatusText,
    ));
    commands.spawn((
        Text::new("GAME DATA MANAGER\nPreparing scan..."),
        TextFont { font_size: FontSize::Px(14.0), ..default() },
        TextColor(Color::srgb(0.70, 0.95, 0.66)),
        BackgroundColor(Color::srgba(0.02, 0.04, 0.03, 0.94)),
        Node { position_type: PositionType::Absolute, top: Val::Px(114.0), left: Val::Px(18.0), right: Val::Px(18.0), padding: UiRect::all(Val::Px(8.0)), ..default() },
        DataText,
    ));
    checkpoint(&log.0, "3D scene entities spawned; visible rotating cube is presentation test");
}

fn spin(time: Res<Time>, mut cubes: Query<&mut Transform, With<Spin>>) {
    for mut transform in &mut cubes {
        transform.rotate_y(time.delta_secs() * 0.8);
        transform.rotate_x(time.delta_secs() * 0.35);
    }
}

fn frame_checkpoint(mut frames: Local<u32>, log: Res<StartupLog>, mut texts: Query<&mut Text, With<StatusText>>, windows: Query<&Window>) {
    if *frames >= 120 { return; }
    *frames += 1;
    if *frames == 1 { checkpoint(&log.0, "Bevy first Update frame: PASS"); }
    if *frames == 1 || *frames == 120 {
        for window in &windows {
            checkpoint(&log.0, &format!("Frame {}: window logical {:.1}x{:.1}, physical {}x{}, scale {:.2}", *frames, window.width(), window.height(), window.resolution.physical_width(), window.resolution.physical_height(), window.resolution.scale_factor()));
        }
    }
    if *frames == 120 {
        checkpoint(&log.0, "Bevy 120 Update frames: PASS (CPU schedule, not a GPU readback)");
        checkpoint(&log.0, "Check display for a rotating lit cube. Full game startup: NOT TESTED");
        for mut text in &mut texts {
            text.0 = "PROJECT MOJAVE  0.0.8\nMetal | Tap header to rescan".into();
        }
    }
}


fn data_scan(
    mut state: ResMut<DataScan>, touches: Res<Touches>, mouse: Res<ButtonInput<MouseButton>>,
    mut texts: Query<&mut Text, With<DataText>>,
    mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>, roots: Query<Entity, With<PreviewRoot>>,
    mut cubes: Query<&mut Visibility, Or<(With<Spin>,With<PreviewFloor>)>>, windows: Query<&Window>, log: Res<StartupLog>,
    world_roots: Query<Entity,With<WorldRoot>>, mut camera: Query<&mut Transform,With<ViewerCamera>>, mut walk: ResMut<Walk>, mut clear: ResMut<ClearColor>,
) {
    let header_touch = touches.iter_just_pressed().any(|t| t.position().y < 112.0);
    let header_click = mouse.just_pressed(MouseButton::Left) && windows.iter().any(|w| w.cursor_position().is_some_and(|p| p.y < 112.0));
    if !state.started || (state.pending.is_none() && (header_touch || header_click)) {
        for e in &roots { commands.entity(e).despawn(); }
        for e in &world_roots { commands.entity(e).despawn(); }
        *walk = Walk::default();
        clear.0=Color::srgb(0.025,0.045,0.035);
        for mut c in &mut camera { *c=Transform::from_xyz(4.0,3.0,6.0).looking_at(Vec3::ZERO,Vec3::Y); }
        for mut v in &mut cubes { *v = Visibility::Visible; }
        state.started = true;
        let game = state.game.clone();
        let schemas = state.schemas.clone();
        let report_path = state.report.clone();
        let (tx, rx) = mpsc::channel();
        let (ptx, prx) = mpsc::channel();
        state.pending = Some(Mutex::new(rx));
        state.progress = Some(Mutex::new(prx));
        for mut text in &mut texts { text.0 = "GAME DATA MANAGER\nScanning...".into(); }
        if let Err(err) = std::thread::Builder::new().name("mojave-data-scan".into()).stack_size(8*1024*1024).spawn(move || {
            let result = std::panic::catch_unwind(|| ios_data::scan(game, schemas, &ptx))
                .map_err(|_| "Scan worker panicked; see engine diagnostic log".to_string())
                .and_then(|report| {
                    let temp = report_path.with_extension("tmp");
                    fs::write(&temp, &report.detail).and_then(|_| fs::rename(&temp, &report_path))
                        .map_err(|e| format!("Could not save scan report: {e}"))?;
                    Ok(report)
                });
            let _ = tx.send(result);
        }) {
            state.pending = None;
            state.progress = None;
            for mut text in &mut texts { text.0 = format!("Scan could not start: {err}\nTap to retry."); }
        }
    }
    if let Some(progress) = &state.progress {
        if let Some(message) = progress.lock().ok().and_then(|rx| rx.try_iter().last()) {
            for mut text in &mut texts { text.0 = format!("GAME DATA MANAGER\n{message}\nKeep Mojave open."); }
        }
    }
    let result = state.pending.as_ref().and_then(|rx| rx.lock().ok().map(|rx| rx.try_recv()));
    let final_text = match result {
        Some(Ok(Ok(mut report))) => {
            if let Some(scene) = report.world.take() {
                let root=commands.spawn((WorldRoot,Transform::IDENTITY,Visibility::Visible)).id();
                let handles:std::collections::BTreeMap<_,_>=scene.textures.into_iter().map(|(k,im)|(k,images.add(im))).collect();
                let mut material_cache=std::collections::BTreeMap::new();
                for draw in scene.draws {
                    let tex=draw.shape.texture.as_ref().and_then(|k|handles.get(k)).cloned();
                    let key=(draw.shape.texture.clone(),draw.shape.alpha.map(|v|(v*255.0) as u8),draw.terrain);
                    let material=material_cache.entry(key).or_insert_with(||materials.add(StandardMaterial{
                        base_color:if tex.is_some(){Color::WHITE}else if draw.terrain{Color::srgb(0.48,0.39,0.26)}else{Color::srgb(0.65,0.65,0.65)},
                        base_color_texture:tex, perceptual_roughness:0.9, cull_mode:None,
                        alpha_mode:draw.shape.alpha.map(AlphaMode::Mask).unwrap_or(AlphaMode::Opaque),..default()
                    })).clone();
                    let entity=commands.spawn((Mesh3d(meshes.add(draw.shape.mesh)),MeshMaterial3d(material),draw.transform)).id();
                    commands.entity(root).add_child(entity);
                }
                let sun=commands.spawn((DirectionalLight{illuminance:12_000.0,shadow_maps_enabled:false,..default()},Transform::from_rotation(Quat::from_euler(EulerRot::XYZ,-0.9,-0.6,0.0)))).id();
                commands.entity(root).add_child(sun);
                for mut v in &mut cubes{*v=Visibility::Hidden;}
                clear.0=Color::srgb(0.53,0.62,0.70);
                *walk=Walk{active:true,origin:scene.origin,heights:scene.heights,yaw:scene.heading,pitch:-0.10};
                for mut c in &mut camera{c.translation=scene.start;c.rotation=Quat::from_euler(EulerRot::YXZ,walk.yaw,walk.pitch,0.0);}
                checkpoint(&log.0,&format!("Goodsprings scene submitted: {:?}, {} terrain cells, {} placed static refs, {} triangles, {} textured draws. Visual check required.",scene.grid,scene.cells,scene.placed,scene.triangles,scene.textured));
                Some(format!("GOODSPRINGS | WORLD PREVIEW\nGrid {:?} | {} cells | {} objects\n{} triangles | {} textured draws\nLeft drag: move | Right drag: look\nNo collision or gameplay | Logs in Files",scene.grid,scene.cells,scene.placed,scene.triangles,scene.textured))
            } else if let Some(preview) = report.preview.take() {
                let name = preview.path.rsplit('\\').next().unwrap_or(&preview.path).to_string();
                let count = preview.shapes.len();
                let textured = preview.textured;
                let tris = preview.triangles;
                let handles: std::collections::BTreeMap<_,_> = preview.textures.into_iter().map(|(key,image)| (key,images.add(image))).collect();
                let root = commands.spawn((PreviewRoot, Transform::from_xyz(0.0,0.48,0.0), Visibility::Visible)).id();
                for shape in preview.shapes {
                    let base = shape.texture.as_ref().and_then(|key| handles.get(key)).cloned();
                    let material = materials.add(StandardMaterial {
                        base_color: if base.is_some() { Color::WHITE } else { Color::srgb(0.65,0.65,0.65) },
                        base_color_texture: base,
                        alpha_mode: shape.alpha.map(AlphaMode::Mask).unwrap_or(AlphaMode::Opaque),
                        perceptual_roughness: 0.85,
                        cull_mode: None,
                        ..default()
                    });
                    let entity = commands.spawn((Mesh3d(meshes.add(shape.mesh)), MeshMaterial3d(material), Transform::IDENTITY)).id();
                    commands.entity(root).add_child(entity);
                }
                for mut v in &mut cubes { *v = Visibility::Hidden; }
                checkpoint(&log.0,&format!("Original asset submitted to render: {} | {count} shapes | {tris} triangles | {textured} textured shapes | {} images. Visual confirmation required.", preview.path, handles.len()));
                Some(format!("GAME DATA: PREFLIGHT PASS\nBase 8/8 | DLC 6/6 | ESM 10/10 | BSA 21/21\nMODEL: {name}\n{tris} triangles | {textured}/{count} textured\nDrag below to rotate | Pinch to zoom\nVisual check required. Logs: Files > Mojave"))
            } else {
                let extra = if report.passed { "\nWorld/model preparation failed; cube retained." } else { "" };
                Some(format!("GAME DATA MANAGER\n{}{extra}\nTap header to rescan.", report.summary.replace("Tap to rescan.", "").replace("Tap to scan again.", "")))
            }
        },
        Some(Ok(Err(err))) => Some(format!("GAME DATA MANAGER\n{err}\nTap to retry.")),
        Some(Err(mpsc::TryRecvError::Disconnected)) => Some("Scan interrupted. Tap to retry.".into()),
        _ => None,
    };
    if let Some(text) = final_text {
        state.pending = None;
        state.progress = None;
        for mut item in &mut texts { item.0 = text.clone(); }
    }
}


fn preview_motion(time: Res<Time>, touches: Res<Touches>, mut roots: Query<&mut Transform, With<PreviewRoot>>) {
    // Only touches starting below the header are model gestures.
    let mut active = touches.iter().filter(|t| t.start_position().y >= 112.0);
    let first = active.next();
    let second = active.next();
    for mut root in &mut roots {
        if let (Some(a), Some(b)) = (first,second) {
            let old = a.previous_position().distance(b.previous_position());
            let new = a.position().distance(b.position());
            if old > 4.0 && new.is_finite() {
                root.scale = Vec3::splat((root.scale.x * new / old).clamp(0.5,2.0));
            }
        } else if let Some(t) = first {
            let delta = t.delta();
            root.rotate_y(delta.x * 0.012);
            root.rotate_local_x(delta.y * 0.012);
        } else {
            root.rotate_y(time.delta_secs() * 0.35);
        }
    }
}


fn walk_camera(time:Res<Time>, touches:Res<Touches>, windows:Query<&Window>, mut walk:ResMut<Walk>, mut camera:Query<&mut Transform,With<ViewerCamera>>) {
    if !walk.active {return;}
    let width=windows.iter().next().map_or(440.0,|w|w.width());
    let mut move_vec=Vec2::ZERO;
    for t in touches.iter().filter(|t|t.start_position().y>=230.0) {
        if t.start_position().x<width*0.5 {
            move_vec=((t.position()-t.start_position())/55.0).clamp_length_max(1.0);
        } else {
            let delta=t.delta();walk.yaw-=delta.x*0.006;walk.pitch=(walk.pitch-delta.y*0.006).clamp(-1.35,1.35);
        }
    }
    let rotation=Quat::from_rotation_y(walk.yaw);
    for mut c in &mut camera {
        c.rotation=Quat::from_euler(EulerRot::YXZ,walk.yaw,walk.pitch,0.0);
        let step=rotation*Vec3::new(move_vec.x,0.0,move_vec.y)*5.0*time.delta_secs().min(0.05);
        let next=c.translation+step;
        if let Some(y)=ios_world::ground(&walk.heights,walk.origin,next.x,next.z) {
            c.translation=Vec3::new(next.x,y+2.2,next.z);
        }
    }
}
