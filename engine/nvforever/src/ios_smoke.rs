//! First iOS engine bootstrap: no copyrighted game assets or network services.
use bevy::prelude::*;
use bevy::app::AppExit;
use bevy::window::{MonitorSelection, WindowMode};
use bevy::render::{RenderPlugin, settings::WgpuSettings};
use std::{fs, io::Write, path::{Path, PathBuf}};

const VERSION: &str = "0.0.5.1";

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
struct StatusText;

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
    let _ = fs::write(&log, format!("Project Mojave {VERSION}\nNative Rust entry: PASS\nTarget: aarch64-apple-ios\nGame data: not required for this test\nNetwork: no requests\n"));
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
    app.insert_resource(StartupLog(log.clone()))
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
        .add_systems(Update, (spin, frame_checkpoint));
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
    commands.spawn((Camera3d::default(), Transform::from_xyz(4.0, 3.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y)));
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
    ));
    commands.spawn((
        PointLight { intensity: 2_000_000.0, range: 30.0, ..default() },
        Transform::from_xyz(4.0, 6.0, 4.0),
    ));
    commands.spawn((
        Text::new("PROJECT MOJAVE  0.0.5.1\nRust / Bevy / Metal\nWaiting for update frames..."),
        TextFont { font_size: FontSize::Px(16.0), ..default() },
        TextColor(Color::srgb(0.63, 0.95, 0.58)),
        Node { position_type: PositionType::Absolute, top: Val::Px(65.0), left: Val::Px(18.0), ..default() },
        StatusText,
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
            text.0 = "PROJECT MOJAVE  0.0.5.1\nRust / Bevy update: PASS\nMetal presentation: check rotating cube\nLog: Files > Mojave".into();
        }
    }
}
