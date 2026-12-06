//! iOS boundary for the shared NVForever runtime. One UIApplicationMain, Metal,
//! read-only imported game, sandboxed state. No desktop child-process restart.
use bevy::prelude::*;
use bevy::app::AppExit;
use std::{fs,path::{Path,PathBuf}};
const VERSION: &str = "0.0.25";
static RESTART_NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
pub(crate) fn notice(message: String) { if let Ok(mut n) = RESTART_NOTICE.lock() { *n = Some(message); } }
#[derive(Component)]
pub(crate) struct RestartNotice;
pub(crate) fn show_restart_notice(mut commands: Commands, old: Query<Entity, With<RestartNotice>>) {
    let message = RESTART_NOTICE.lock().ok().and_then(|mut n| n.take());
    let Some(message) = message else { return; };
    for e in &old { commands.entity(e).despawn(); }
    commands.spawn((RestartNotice, Text::new(message), TextFont { font_size: FontSize::Px(17.0), ..default() }, TextColor(Color::WHITE), BackgroundColor(Color::srgba(0.02,0.08,0.03,0.96)), Node { position_type: PositionType::Absolute, left: Val::Percent(16.0), right: Val::Percent(16.0), top: Val::Percent(15.0), padding: UiRect::all(Val::Px(12.0)), ..default() }, GlobalZIndex(5000), Pickable::IGNORE));
}
fn documents() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).or_else(std::env::home_dir).map(|p|p.join("Documents"))
}
fn marker() -> Option<PathBuf> { documents().map(|p|p.join("NVForever").join("mojave-next-launch.json")) }
/// The original save system writes saves normally; iOS cannot launch a successor process.
pub(crate) fn queue_restart(save: Option<&Path>) -> Result<(),String> {
    let p=marker().ok_or("sandbox unavailable")?;
    if let Some(save) = save { if !save.is_file() { return Err(format!("Save not found: {}", save.display())); } }
    if let Some(parent) = p.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    let bytes=serde_json::to_vec(&save).map_err(|e|e.to_string())?;
    let temp=p.with_extension("tmp");
    fs::write(&temp,bytes).map_err(|e|e.to_string())?;
    fs::rename(&temp,&p).map_err(|e|e.to_string())
}
pub fn run() -> AppExit {
    let Some(doc)=documents() else { return AppExit::error(); };
    let home=doc.join("NVForever");
    let game=doc.join("Game");
    if fs::create_dir_all(&home).and_then(|_|fs::create_dir_all(game.join("Data"))).is_err() { return AppExit::error(); }
    let log=doc.join("Mojave-Engine-Diagnostics.txt");
    let _=fs::write(&log,format!("Project Mojave {VERSION}\nShared NVForever runtime\nNative ARM64 / Metal\nGame data read-only\n"));
    // Before the engine creates worker threads. Keep the established iOS landscape adapter.
    std::env::set_var("MOJAVE_LANDSCAPE","1");
    std::env::set_var("NVFOREVER_HOME",&home);
    std::env::set_var("NVF_REPORTS","0");
    std::env::set_var("WGPU_BACKEND","metal");
    let install=fnv_install::GameInstall::open(&game).and_then(|i|{i.check_files()?;Ok(i)});
    if let Err(e)=install {
        let message=format!("PROJECT MOJAVE {VERSION}\n\nImport your own Fallout New Vegas files into\nMojave / Game / Data in Files.\nClose and reopen Mojave after copying.\n\n{e}");
        let _=fs::write(&log,&message);
        let mut app=App::new();
        app.add_plugins(DefaultPlugins.set(WindowPlugin{primary_window:Some(Window{title:"Mojave".into(),mode:bevy::window::WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Primary),prefers_status_bar_hidden:true,prefers_home_indicator_hidden:true,..default()}),..default()}));
        app.add_systems(Startup,move |mut commands:Commands|{commands.spawn(Camera2d);commands.spawn((Text::new(message.clone()),TextFont{font_size:FontSize::Px(18.0),..default()},Node{position_type:PositionType::Absolute,left:Val::Px(45.0),top:Val::Px(45.0),right:Val::Px(45.0),..default()}));});
        return app.run();
    }
    let mut args=vec!["mojave".into(),"--data".into(),game.display().to_string(),"--play".into(),"--window".into(),"borderless".into(),"--msaa".into(),"1".into(),"--graphics".into(),"vanilla".into(),"--no-grass".into(),"--no-sun-shadows".into(),"--no-lodgen".into(),"--upscaler".into(),"sgsr2".into(),"--upscaler-quality".into(),"balanced".into(),"--frame-generation".into(),"off".into()];
    // Use authored New Game / save restoration rather than a fabricated quest checkpoint.
    let next=marker().and_then(|p| {let bytes=fs::read(&p).ok()?;let value=serde_json::from_slice::<Option<PathBuf>>(&bytes).ok()?;let _=fs::remove_file(p);Some(value)}).flatten();
    if let Some(save)=next {args.extend(["--load".into(),save.display().to_string()]);} else {args.push("--menu".into());}
    crate::run_with_args(args)
}

/// Real frame intervals, not simulation time. Bounded diagnostics; no per-frame I/O.
#[derive(Default)]
pub(crate) struct PerformanceSample { elapsed: f32, frames: u32, peak: f32, slow: u32, samples: u32 }
pub(crate) fn sample_performance(time: Res<Time<Real>>, windows: Query<&Window, With<bevy::window::PrimaryWindow>>, mut s: Local<PerformanceSample>) {
    let Ok(w) = windows.single() else { return; };
    let dt = time.delta_secs();
    if !w.focused || !dt.is_finite() || dt <= 0.0 || dt > 2.0 { s.elapsed=0.0; s.frames=0; s.peak=0.0; s.slow=0; return; }
    if s.samples >= 720 { return; }
    s.elapsed += dt; s.frames += 1; s.peak = s.peak.max(dt); if dt > 0.025 { s.slow += 1; }
    if s.elapsed < 10.0 { return; }
    extern "C" { fn os_proc_available_memory() -> usize; }
    let available = unsafe { os_proc_available_memory() } / (1024 * 1024);
    let line = format!("Frame sample: {:.1} FPS | peak {:.1} ms | >25ms {}/{} | {}x{} | process memory headroom {} MiB\n", s.frames as f32 / s.elapsed, s.peak * 1000.0, s.slow, s.frames, w.physical_width(), w.physical_height(), available);
    if let Some(doc)=documents() { use std::io::Write; if let Ok(mut out)=fs::OpenOptions::new().append(true).open(doc.join("Mojave-Engine-Diagnostics.txt")) { let _=out.write_all(line.as_bytes()); } }
    s.samples += 1; s.elapsed=0.0; s.frames=0; s.peak=0.0; s.slow=0;
}
