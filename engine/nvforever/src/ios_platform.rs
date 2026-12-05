//! iOS boundary for the shared NVForever runtime. One UIApplicationMain, Metal,
//! read-only imported game, sandboxed state. No desktop child-process restart.
use bevy::prelude::*;
use bevy::app::AppExit;
use std::{fs,path::{Path,PathBuf}};
const VERSION: &str = "0.0.22";
fn documents() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).or_else(std::env::home_dir).map(|p|p.join("Documents"))
}
fn marker() -> Option<PathBuf> { documents().map(|p|p.join("NVForever").join("mojave-next-launch.json")) }
/// The original save system writes saves normally; iOS cannot launch a successor process.
pub(crate) fn queue_restart(save: Option<&Path>) -> Result<(),String> {
    let p=marker().ok_or("sandbox unavailable")?;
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
    let mut args=vec!["mojave".into(),"--data".into(),game.display().to_string(),"--play".into(),"--window".into(),"borderless".into(),"--msaa".into(),"1".into(),"--graphics".into(),"vanilla".into(),"--no-grass".into(),"--no-sun-shadows".into(),"--no-lodgen".into(),"--upscaler".into(),"off".into(),"--frame-generation".into(),"off".into()];
    // Use authored New Game / save restoration rather than a fabricated quest checkpoint.
    let next=marker().and_then(|p| {let bytes=fs::read(&p).ok()?;let value=serde_json::from_slice::<Option<PathBuf>>(&bytes).ok()?;let _=fs::remove_file(p);Some(value)}).flatten();
    if let Some(save)=next {args.extend(["--load".into(),save.display().to_string()]);} else {args.push("--menu".into());}
    crate::run_with_args(args)
}
