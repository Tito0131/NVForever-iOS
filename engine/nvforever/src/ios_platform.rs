//! iOS boundary for the shared NVForever runtime. One UIApplicationMain, Metal,
//! read-only imported game, sandboxed state. No desktop child-process restart.
use bevy::prelude::*;
use bevy::app::AppExit;
use std::{fs,path::{Path,PathBuf}};
const VERSION: &str = "0.0.26";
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
    let _=fs::write(&log,format!("Project Mojave {VERSION}\nDiagnostics schema 2\nShared NVForever runtime\nNative ARM64 / Metal\nGame data read-only\nSession start unix_ms={}\n", unix_ms()));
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

// Public iOS thermal state via Foundation. The Objective-C message returns NSInteger.
#[link(name = "Foundation", kind = "framework")]
extern "C" {}
#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn sel_registerName(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn objc_msgSend(receiver: *mut std::ffi::c_void, selector: *mut std::ffi::c_void) -> usize;
}
pub(crate) fn thermal_state() -> Option<usize> {
    unsafe {
        let class = objc_getClass(c"NSProcessInfo".as_ptr());
        if class.is_null() { return None; }
        let object = objc_msgSend(class,sel_registerName(c"processInfo".as_ptr())) as *mut std::ffi::c_void;
        if object.is_null() { return None; }
        let state = objc_msgSend(object,sel_registerName(c"thermalState".as_ptr()));
        (state<=3).then_some(state)
    }
}
fn unix_ms() -> u128 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0,|d|d.as_millis()) }
#[repr(C)]
struct Timespec { seconds: i64, nanos: i64 }
fn process_cpu_seconds() -> Option<f64> {
    extern "C" { fn clock_gettime(clock: i32, ts: *mut Timespec) -> i32; }
    let mut t=Timespec{seconds:0,nanos:0};
    // Darwin CLOCK_PROCESS_CPUTIME_ID (12).
    (unsafe { clock_gettime(12,&mut t) }==0).then(|| t.seconds as f64+t.nanos as f64/1e9)
}
#[derive(Default)]
pub(crate) struct PerformanceSample {
    elapsed: f32, frames: u32, peak: f32, slow: u32, samples: u32,
    durations: Vec<f32>, cpu_at: Option<f64>, events: String,
    state: Option<nvf_play::PlayState>, thermal: Option<usize>,
}
fn append_diagnostics(line: &str) {
    if let Some(doc)=documents() { use std::io::Write; if let Ok(mut out)=fs::OpenOptions::new().append(true).open(doc.join("Mojave-Engine-Diagnostics.txt")) { let _=out.write_all(line.as_bytes()); } }
}
pub(crate) fn sample_performance(
    time: Res<Time<Real>>, windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut s: Local<PerformanceSample>,
    (play, drawn, status, graphics, pace): (Option<Res<State<nvf_play::PlayState>>>, Option<Res<crate::upscaler::UpscaleDrawn>>, Option<Res<crate::upscaler::UpscalerStatus>>, Option<Res<crate::graphics::Graphics>>, Option<Res<crate::frame_pace::FramePace>>),
    store: Option<Res<bevy::diagnostic::DiagnosticsStore>>,
    mut physics: Option<ResMut<nvf_play::phys_load::PhysLoad>>,
    refs: Query<&nvf_play::RefVisual>,
) {
    use std::fmt::Write as _;
    let Ok(w)=windows.single() else {return;};
    let dt=time.delta_secs();
    if !w.focused || !dt.is_finite() || dt<=0.0 {
        s.elapsed=0.0;s.frames=0;s.peak=0.0;s.slow=0;s.durations.clear();s.cpu_at=None;return;
    }
    let now_state=play.as_deref().map(|v|*v.get());
    if now_state!=s.state {
        s.state=now_state;
        let _=writeln!(s.events,"unix_ms={} event=play_state value={:?}",unix_ms(),now_state);
    }
    if dt>0.1 && s.events.len()<16384 { let _=writeln!(s.events,"unix_ms={} event=frame_stall ms={:.1} state={:?}",unix_ms(),dt*1000.0,now_state); }
    if s.cpu_at.is_none() { s.cpu_at=process_cpu_seconds(); }
    s.elapsed+=dt;s.frames+=1;s.peak=s.peak.max(dt);
    if dt>0.025 {s.slow+=1;}
    if s.durations.len()<2048 { s.durations.push(dt); }
    if s.elapsed<5.0 {return;}
    extern "C" {fn os_proc_available_memory()->usize;}
    let available=unsafe{os_proc_available_memory()}/(1024*1024);
    let thermal=thermal_state();
    if thermal!=s.thermal {s.thermal=thermal;let _=writeln!(s.events,"unix_ms={} event=thermal state={:?}",unix_ms(),thermal);}
    let cpu_now=process_cpu_seconds();
    let cpu=s.cpu_at.zip(cpu_now).map(|(a,b)|(b-a).max(0.0)*1000.0/f64::from(s.frames.max(1)));
    s.cpu_at=cpu_now;
    s.durations.sort_unstable_by(f32::total_cmp);
    let n=s.durations.len();
    let percentile=|q:f32| if n==0 {0.0} else {s.durations[((n-1) as f32*q) as usize]*1000.0};
    let p50=percentile(0.5);let p95=percentile(0.95);let p99=percentile(0.99);
    let mut line=format!("unix_ms={} elapsed_s={:.2} state={:?} FPS={:.2} frames={} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2} peak_ms={:.2} >25ms={}/{} display={}x{} headroom_MiB={} process_cpu_ms_per_frame={:?} thermal={:?} visual_refs={} cap={:?}\n",
        unix_ms(),time.elapsed_secs_f64(),now_state,s.frames as f32/s.elapsed,s.frames,p50,p95,p99,s.peak*1000.0,s.slow,s.frames,w.physical_width(),w.physical_height(),available,cpu,thermal,refs.iter().count(),pace.as_deref().map(|p|p.cap));
    let _=writeln!(line,"renderer requested={:?} effective={:?} render_world={:?}",graphics.as_deref().map(|g|g.upscaler),status.as_deref().map(|v|v.effective()),drawn.as_deref().and_then(|v|v.get()));
    if let (Some(g),Some(v))=(graphics.as_deref(),status.as_deref()) {let _=writeln!(line,"upscaler_status={}",v.describe(g.upscaler));}
    if let Some(store)=store {
        let mut passes:Vec<_>=store.iter().filter(|d|d.path().as_str().starts_with("render/")&&(d.path().as_str().ends_with("/elapsed_gpu")||d.path().as_str().ends_with("/elapsed_cpu"))).filter_map(|d|Some((d.path().as_str(),d.average()?))).collect();
        passes.sort_unstable_by(|a,b|b.1.total_cmp(&a.1));
        if passes.is_empty(){line.push_str("render_pass_timings=unavailable\n");}
        for (name,ms) in passes.into_iter().take(24){let _=writeln!(line,"render_pass {name} avg_ms={ms:.3}");}
    } else {line.push_str("render_pass_timings=unavailable\n");}
    if let Some(ref mut phys)=physics {if let Some(physical)=phys.take_line(){let _=writeln!(line,"{physical}");}}
    if !s.events.is_empty(){line.push_str(&s.events);s.events.clear();}
    append_diagnostics(&line);
    s.samples+=1;s.elapsed=0.0;s.frames=0;s.peak=0.0;s.slow=0;s.durations.clear();
}
