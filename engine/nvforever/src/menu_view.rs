//! The main menu draws no 3D (issue #4918).
//!
//! The game opens as a new game in Doc Mitchell's house with the main menu over it
//! (`nvf_play::main_menu`), held as under the pause menu. The menu's slideshow covers the
//! whole window, but the world camera went on drawing the house behind it every frame:
//! its depth prepass, sun shadow cascades, post-processing and the rest [observed: player
//! report R-5NDGPRFB, an RX 6700 XT at 73 % on the menu alone; changing Quality there
//! allocated the directional shadow maps, about 470 MiB in one second].
//!
//! While the menu is open, every active 3D camera is switched off and a 2D camera of the
//! window's draws the interface alone ([`MenuUiCamera`], the default UI camera then, since
//! the interface is otherwise drawn through the player's camera). From the frame after the menu closes the
//! 2D camera goes and the cameras switched off here are switched on again; a camera another
//! system switched on meanwhile (the water's reflection) is switched off again each frame,
//! so the menu holds them all [design]. Cameras that were already off (the Pip-Boy's, the
//! terminal's) are left as they are.
//!
//! Log: `main menu: 3D view off (<n> cameras)` and `main menu: 3D view on again (<n> cameras)`.

use bevy::prelude::*;
use bevy::ui::IsDefaultUiCamera;
use nvf_play::interface::OpaqueMobileMenu;

/// The 2D camera that draws the interface while the main menu is open.
#[derive(Component)]
pub struct MenuUiCamera;

/// A 3D camera switched off by the main menu, to be switched on when it closes.
#[derive(Component)]
pub struct MenuHeld;

/// Whether the main menu holds the 3D view now: while it is open.
pub fn holds_view(menu: Option<&nvf_play::main_menu::MainMenu>) -> bool {
    menu.is_some_and(|m| m.open)
}

/// Only the opaque hacking presentation can safely replace every 3D camera.
/// Normal terminal pages still show the modeled monitor and keep their original path.
pub(crate) fn flat_hacking(settings:Option<&nvf_play::terminal::touch::Settings>,screen:Option<&nvf_play::terminal::TerminalScreen>)->bool {
    cfg!(target_os="ios") && settings.is_some_and(|s|s.enabled)
        && screen.and_then(|s|s.0.as_ref()).is_some_and(|s|matches!(&s.page,nvf_play::terminal::Page::Hacking(_)))
}

/// The 3D cameras of the window (not the menu's interface camera).
type WorldCameras<'w, 's> = Query<'w, 's, (Entity, &'static mut Camera, Has<MenuHeld>), (With<Camera3d>, Without<MenuUiCamera>)>;
/// The 3D cameras the menu switched off.
type HeldCameras<'w, 's> = Query<'w, 's, (Entity, &'static mut Camera), (With<MenuHeld>, Without<MenuUiCamera>)>;

/// While the menu is open: the interface camera, and every active 3D camera off.
fn hold(
    mut commands: Commands,
    menu: Option<Res<nvf_play::main_menu::MainMenu>>,
    terminal:Option<Res<nvf_play::terminal::TerminalScreen>>,
    terminal_settings:Option<Res<nvf_play::terminal::touch::Settings>>,
    mut cameras: WorldCameras,
    ui: Query<(), With<MenuUiCamera>>,
    opaque: Query<(), With<OpaqueMobileMenu>>,
) {
    if !holds_view(menu.as_deref()) && !flat_hacking(terminal_settings.as_deref(),terminal.as_deref()) && opaque.is_empty() {
        return;
    }
    if ui.is_empty() {
        // Above every other camera of the window, clearing to black under the menu.
        commands.spawn((Camera2d, Camera { order: 1000, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() }, IsDefaultUiCamera, MenuUiCamera, Name::new("Main menu interface camera")));
    }
    let mut n = 0;
    for (e, mut cam, held) in &mut cameras {
        if cam.is_active {
            cam.is_active = false;
            if !held {
                commands.entity(e).insert(MenuHeld);
                n += 1;
            }
        }
    }
    if n > 0 {
        info!("main menu: 3D view off ({n} cameras)");
    }
}

/// Once the menu has closed: the held cameras on again and the interface camera gone. In
/// `First`, so the frame's PostUpdate works out the cameras' views (the sun's shadow
/// cascades among them) before they are drawn: switched on after it, bevy_pbr found no
/// cascades for the view and stopped [observed: smoke script-runner-menu, 2026-11-28].
fn release(
    mut commands: Commands,
    menu: Option<Res<nvf_play::main_menu::MainMenu>>,
    terminal:Option<Res<nvf_play::terminal::TerminalScreen>>,
    terminal_settings:Option<Res<nvf_play::terminal::touch::Settings>>,
    mut cameras: HeldCameras,
    ui: Query<Entity, With<MenuUiCamera>>,
    opaque: Query<(), With<OpaqueMobileMenu>>,
) {
    if holds_view(menu.as_deref()) || flat_hacking(terminal_settings.as_deref(),terminal.as_deref()) || !opaque.is_empty() || ui.is_empty() {
        return;
    }
    for e in &ui {
        commands.entity(e).despawn();
    }
    let mut n = 0;
    for (e, mut cam) in &mut cameras {
        cam.is_active = true;
        commands.entity(e).remove::<MenuHeld>();
        n += 1;
    }
    info!("main menu: 3D view on again ({n} cameras)");
}

// Frame-rate reduction is an explicit idle policy, not a claim that an
// arbitrary UI tree is immutable. Continue rendering every admitted frame,
// and restore the selected cap on any activity or presentation transition.
#[derive(Default)]
struct QuietMenu {
    surface: Option<Entity>,
    since: Option<std::time::Duration>,
    #[cfg(target_os = "ios")]
    last_admission: Option<&'static str>,
    #[cfg(target_os = "ios")]
    last_idle: bool,
}
impl QuietMenu {
    fn update(&mut self, surface: Option<Entity>, now: std::time::Duration, activity: bool) -> bool {
        if surface.is_none() {
            self.surface = None;
            self.since = None;
            return false;
        }
        if activity || self.surface != surface || self.since.is_none_or(|since| now < since) {
            self.surface = surface;
            self.since = Some(now);
            return false;
        }
        self.since.is_some_and(|since| now.saturating_sub(since) >= std::time::Duration::from_millis(750))
    }
}

#[cfg(target_os = "ios")]
fn quiet_menu_admission(
    time: Res<Time<Real>>,
    mut runtime: Option<ResMut<crate::mobile_performance::ThermalRuntime>>,
    (play, next): (Option<Res<State<nvf_play::PlayState>>>, Option<Res<NextState<nvf_play::PlayState>>>),
    opaque: Query<Entity, With<OpaqueMobileMenu>>,
    ui: Query<&Camera, With<MenuUiCamera>>,
    world_cameras: Query<&Camera, With<Camera3d>>,
    loading: Option<Res<nvf_play::loading::Loading>>,
    terminal: Option<Res<nvf_play::terminal::TerminalScreen>>,
    form: Option<Res<nvf_play::pause::FormOver>>,
    touches: Option<Res<bevy::input::touch::Touches>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    (mut touch_events, mut keyboard_events, mut mouse_events, mut cursor_events,
        mut wheel_events, mut pad_events, mut resized, mut focus, mut lifecycle): (
        MessageReader<bevy::input::touch::TouchInput>,
        MessageReader<bevy::input::keyboard::KeyboardInput>,
        MessageReader<bevy::input::mouse::MouseButtonInput>,
        MessageReader<bevy::window::CursorMoved>,
        MessageReader<bevy::input::mouse::MouseWheel>,
        MessageReader<bevy::input::gamepad::RawGamepadEvent>,
        MessageReader<bevy::window::WindowResized>,
        MessageReader<bevy::window::WindowFocused>,
        MessageReader<bevy::window::AppLifecycle>,
    ),
    mut quiet: Local<QuietMenu>,
) {
    // Drain every reader even if another already reported input.
    let activity = (touch_events.read().count() != 0)
        | (keyboard_events.read().count() != 0)
        | (mouse_events.read().count() != 0)
        | (cursor_events.read().count() != 0)
        | (wheel_events.read().count() != 0)
        | (pad_events.read().count() != 0)
        | (resized.read().count() != 0)
        | (focus.read().count() != 0)
        | (lifecycle.read().count() != 0)
        | touches.as_ref().is_some_and(|t| t.iter().next().is_some())
        | keys.as_ref().is_some_and(|k| k.get_pressed().next().is_some())
        | buttons.as_ref().is_some_and(|b| b.get_pressed().next().is_some());
    let Some(runtime) = runtime.as_deref_mut() else { return; };
    if !crate::mobile_performance::quiet_menu_enabled() { return; }
    // Never infer opacity from PlayState::Menu alone. Exclude loading,
    // terminal puzzles, overlapping opaque roots and form overlays.
    // Report only changes of admission category, not per-frame polling.
    // Pending gameplay/loading transitions retire the menu ceiling immediately.
    let reason = if !runtime.quiet_menu_allowed() { "runtime blocked" }
        else if !play.as_deref().is_some_and(|s| *s.get() == nvf_play::PlayState::Menu) { "not a menu" }
        else if next.as_deref().is_some_and(|n| matches!(n, NextState::Pending(state) if *state != nvf_play::PlayState::Menu)) { "leaving menu" }
        else if loading.as_ref().is_some_and(|l| l.active()) { "loading" }
        else if terminal.as_ref().is_some_and(|t| t.0.is_some()) { "live terminal" }
        else if form.as_ref().is_some_and(|f| f.0) { "form overlay" }
        else if opaque.is_empty() { "no opaque surface" }
        else if opaque.single().is_err() { "overlapping opaque surfaces" }
        else if !ui.single().is_ok_and(|cam| cam.is_active) { "UI camera not ready" }
        else if world_cameras.iter().any(|cam| cam.is_active) { "live 3D camera" }
        else { "opaque UI only" };
    if quiet.last_admission != Some(reason) {
        info!("quiet menu admission: {reason}");
        quiet.last_admission = Some(reason);
    }
    let surface = if reason == "opaque UI only" { opaque.single().ok() } else { None };
    let idle = quiet.update(surface, time.elapsed(), activity);
    if idle != quiet.last_idle {
        info!("quiet menu: {}", if idle { "idle ceiling admitted" } else { "idle ceiling released" });
        quiet.last_idle = idle;
    }
    runtime.set_quiet_menu(idle);
}

pub struct MenuViewPlugin;

impl Plugin for MenuViewPlugin {
    fn build(&self, app: &mut App) {
        // Held in Last: after every system of the frame that switches a camera on (the
        // reflection's in PostUpdate), before the frame is drawn.
        app.add_systems(First, release);
        #[cfg(target_os = "ios")]
        app.add_systems(Last, (hold, quiet_menu_admission
            .run_if(bevy::ecs::schedule::common_conditions::resource_exists::<crate::mobile_performance::ThermalRuntime>)).chain());
        #[cfg(not(target_os = "ios"))]
        app.add_systems(Last, hold);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(open: bool) -> App {
        let mut app = App::new();
        let mut menu = nvf_play::main_menu::MainMenu::default();
        menu.open = open;
        app.insert_resource(menu).add_plugins(MenuViewPlugin);
        app
    }

    #[test]
    fn the_open_menu_switches_the_3d_view_off_and_back_on() {
        let mut app = app(true);
        let world_cam = app.world_mut().spawn((Camera3d::default(), Camera::default())).id();
        let off_cam = app.world_mut().spawn((Camera3d::default(), Camera { is_active: false, ..default() })).id();
        app.update();
        app.update();
        assert!(!app.world().get::<Camera>(world_cam).unwrap().is_active);
        let mut ui = app.world_mut().query_filtered::<Entity, With<MenuUiCamera>>();
        assert_eq!(ui.iter(app.world()).count(), 1, "one interface camera");
        // Something switches the world camera on while the menu is open: off again.
        app.world_mut().get_mut::<Camera>(world_cam).unwrap().is_active = true;
        app.update();
        assert!(!app.world().get::<Camera>(world_cam).unwrap().is_active);
        // New Game: the menu closes.
        app.world_mut().resource_mut::<nvf_play::main_menu::MainMenu>().open = false;
        app.update();
        assert!(app.world().get::<Camera>(world_cam).unwrap().is_active, "on again at the start of the next frame");
        assert!(!app.world().get::<Camera>(off_cam).unwrap().is_active, "a camera that was off stays off");
        assert_eq!(ui.iter(app.world()).count(), 0, "the interface camera is gone");
    }

    #[test]
    fn opaque_mobile_surfaces_share_camera_hold_and_restore() {
        let mut app=app(false);
        let world=app.world_mut().spawn((Camera3d::default(),Camera::default())).id();
        let inactive=app.world_mut().spawn((Camera3d::default(),Camera{is_active:false,..default()})).id();
        let a=app.world_mut().spawn(OpaqueMobileMenu).id();
        let b=app.world_mut().spawn(OpaqueMobileMenu).id();
        app.update();
        assert!(!app.world().get::<Camera>(world).unwrap().is_active);
        app.world_mut().despawn(a);
        app.update();
        assert!(!app.world().get::<Camera>(world).unwrap().is_active);
        app.world_mut().despawn(b);
        app.update();
        assert!(app.world().get::<Camera>(world).unwrap().is_active);
        assert!(!app.world().get::<Camera>(inactive).unwrap().is_active);
        let mut ui=app.world_mut().query_filtered::<Entity,With<MenuUiCamera>>();
        assert_eq!(ui.iter(app.world()).count(),0);
    }

    #[test]
    fn quiet_menu_requires_dwell_and_resets_on_input_or_surface_change() {
        use std::time::Duration;
        let mut q = QuietMenu::default();
        let a = Some(Entity::from_bits(1));
        let b = Some(Entity::from_bits(2));
        let ms = Duration::from_millis;
        assert!(!q.update(a, ms(0), false));
        assert!(!q.update(a, ms(749), false));
        assert!(q.update(a, ms(750), false));
        assert!(!q.update(a, ms(751), true));
        assert!(!q.update(a, ms(1500), false));
        assert!(q.update(a, ms(1501), false));
        assert!(!q.update(b, ms(1502), false));
        assert!(!q.update(None, ms(2500), false));
        assert!(!q.update(b, ms(2501), false));
        assert!(!q.update(b, ms(1), false));
    }

    #[test]
    fn no_menu_leaves_the_view_alone() {
        let mut app = App::new();
        app.add_plugins(MenuViewPlugin);
        let cam = app.world_mut().spawn((Camera3d::default(), Camera::default())).id();
        app.update();
        assert!(app.world().get::<Camera>(cam).unwrap().is_active);
    }
}
