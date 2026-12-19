//! Title-screen-only mobile package manager. One worker imports off the UI thread;
//! no polling of disk or package parsing during gameplay. The loaded plan never mutates.
use crate::{
    main_menu::MainMenu,
    ui_pointer::{Button, PointerState},
};
use bevy::{prelude::*, ui::FocusPolicy};
use fnv_install::mobile_mods::{Manager, Plan};
use std::sync::{mpsc, Mutex};

#[derive(Resource)]
pub struct MobileMods {
    manager: Option<Manager>,
    loaded: Plan,
    blocked: bool,
    pub(crate) open: bool,
    imports: Vec<String>,
    tab: Tab,
    package: usize,
    plugin_page: usize,
    import_page: usize,
    status: String,
    dirty: bool,
    job: Option<Mutex<mpsc::Receiver<(Manager, Result<(), String>)>>>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Installed,
    Import,
}
#[derive(Component)]
pub(crate) struct Panel;
#[derive(Component, Clone)]
pub(crate) enum Action {
    Back,
    Installed,
    Imports,
    Refresh,
    PackPrev,
    PackNext,
    PluginPrev,
    PluginNext,
    ImportPrev,
    ImportNext,
    Import(String),
    Toggle(u64, String, bool),
    Move(u64, i32),
    Remove(u64),
    DisableAll,
}
impl MobileMods {
    pub fn new(
        manager: Result<Manager, String>,
        loaded: Plan,
        startup_error: Option<String>,
    ) -> Self {
        let blocked = startup_error.is_some() || manager.is_err();
        let (manager, status) = match manager {
            Ok(m) => (Some(m), startup_error.unwrap_or_default()),
            Err(e) => (None, e),
        };
        Self {
            manager,
            loaded,
            blocked,
            open: false,
            imports: Vec::new(),
            tab: Tab::Installed,
            package: 0,
            plugin_page: 0,
            import_page: 0,
            status,
            dirty: true,
            job: None,
        }
    }
    pub(crate) fn show(&mut self) {
        self.open = true;
        self.dirty = true;
    }
    pub(crate) fn pending(&self) -> bool {
        self.blocked
            || self
                .manager
                .as_ref()
                .is_some_and(|m| m.plan().map_or(true, |p| p != self.loaded))
    }
    pub(crate) fn show_pending(&mut self) {
        self.show();
        if !self.blocked {
            self.status="The selected mod profile differs from this session. Close and reopen the app before starting or loading a game.".into();
        }
    }
    fn refresh(&mut self) {
        if let Some(m) = self.manager.as_ref() {
            match m.imports() {
                Ok(v) => {
                    self.imports = v;
                    self.import_page = 0;
                }
                Err(e) => self.status = e,
            }
        }
    }
    fn edit(&mut self, f: impl FnOnce(&mut Manager) -> Result<(), String>) {
        if let Some(m) = self.manager.as_mut() {
            self.status = match f(m) {
                Ok(()) => "Profile saved.".into(),
                Err(e) => e,
            };
        }
    }
    fn action(&mut self, a: Action) {
        if self.job.is_some() {
            return;
        }
        self.dirty = true;
        match a {
            Action::Back => self.open = false,
            Action::Installed => self.tab = Tab::Installed,
            Action::Imports => {
                self.tab = Tab::Import;
                self.refresh();
            }
            Action::Refresh => self.refresh(),
            Action::PackPrev => {
                self.package = self.package.saturating_sub(1);
                self.plugin_page = 0;
            }
            Action::PackNext => {
                self.package = self.package.saturating_add(1);
                self.plugin_page = 0;
            }
            Action::PluginPrev => self.plugin_page = self.plugin_page.saturating_sub(1),
            Action::PluginNext => self.plugin_page = self.plugin_page.saturating_add(1),
            Action::ImportPrev => self.import_page = self.import_page.saturating_sub(1),
            Action::ImportNext => self.import_page = self.import_page.saturating_add(1),
            Action::Toggle(id, n, on) => self.edit(|m| m.set_enabled(id, &n, on)),
            Action::Move(id, delta) => {
                self.edit(|m| m.move_package(id, delta));
                if let Some(m) = &self.manager {
                    if let Some(i) = m.profile.packages.iter().position(|p| p.id == id) {
                        self.package = i;
                    }
                }
            }
            Action::Remove(id) => {
                self.edit(|m| m.remove_disabled(id));
                self.plugin_page = 0;
            }
            Action::DisableAll => self.edit(Manager::disable_all),
            Action::Import(name) => {
                let Some(mut m) = self.manager.clone() else {
                    return;
                };
                let (tx, rx) = mpsc::channel();
                match std::thread::Builder::new()
                    .name("mobile-mod-import".into())
                    .spawn(move || {
                        let result = m.import(&name);
                        let _ = tx.send((m, result));
                    }) {
                    Ok(_) => {
                        self.job = Some(Mutex::new(rx));
                        self.status = "Validating and copying package…".into();
                    }
                    Err(e) => self.status = e.to_string(),
                }
            }
        }
    }
    fn poll(&mut self) {
        let result = self
            .job
            .as_ref()
            .map(|rx| rx.lock().ok().map(|rx| rx.try_recv()));
        match result {
            Some(Some(Ok((m, result)))) => {
                self.manager = Some(m);
                self.job = None;
                self.dirty = true;
                self.status = match result {
                    Ok(()) => {
                        self.tab = Tab::Installed;
                        self.package = self
                            .manager
                            .as_ref()
                            .unwrap()
                            .profile
                            .packages
                            .len()
                            .saturating_sub(1);
                        self.plugin_page = 0;
                        "Imported, disabled by default.".into()
                    }
                    Err(e) => e,
                };
            }
            Some(Some(Err(mpsc::TryRecvError::Disconnected))) | Some(None) => {
                self.job = None;
                self.dirty = true;
                self.status="Import worker stopped; profile was not changed in this session. Restart to recheck.".into();
                self.blocked = true;
            }
            _ => {}
        }
    }
}
fn text(p: &mut ChildSpawnerCommands, s: impl Into<String>, size: f32, ink: Color) {
    p.spawn((
        Text::new(s.into()),
        TextFont {
            font_size: FontSize::Px(size),
            ..default()
        },
        TextColor(ink),
        Pickable::IGNORE,
    ));
}
fn button(p: &mut ChildSpawnerCommands, s: impl Into<String>, a: Action, enabled: bool) {
    let ink = Color::srgb(0.86, 0.91, 0.83);
    let node = Node {
        min_height: Val::Px(36.0),
        padding: UiRect::axes(Val::Px(10.0), Val::Px(4.0)),
        align_items: AlignItems::Center,
        justify_content: JustifyContent::Center,
        border_radius: BorderRadius::all(Val::Px(6.0)),
        ..default()
    };
    let mut child = p.spawn((
        node,
        BackgroundColor(if enabled {
            Color::srgb(0.15, 0.22, 0.18)
        } else {
            Color::srgb(0.12, 0.14, 0.13)
        }),
    ));
    if enabled {
        child.insert((Button, a));
    }
    child.with_children(|p| text(p, s, 15.0, ink.with_alpha(if enabled { 1.0 } else { 0.45 })));
}
fn row() -> Node {
    Node {
        width: Val::Percent(100.0),
        align_items: AlignItems::Center,
        column_gap: Val::Px(6.0),
        ..default()
    }
}
fn label(p: &mut ChildSpawnerCommands, s: impl Into<String>) {
    p.spawn(Node {
        flex_grow: 1.0,
        min_width: Val::Px(0.0),
        ..default()
    })
    .with_children(|p| text(p, s, 16.0, Color::WHITE));
}
fn paint(commands: &mut Commands, m: &mut MobileMods) {
    let ink = Color::srgb(0.80, 0.91, 0.76);
    let muted = Color::srgb(0.63, 0.72, 0.65);
    let busy = m.job.is_some();
    let next = m.manager.as_ref().and_then(|manager| manager.plan().ok());
    commands.spawn((Panel,Node{position_type:PositionType::Absolute,left:Val::Px(0.0),right:Val::Px(0.0),top:Val::Px(0.0),bottom:Val::Px(0.0),
        padding:UiRect{left:Val::Percent(9.0),right:Val::Percent(9.0),top:Val::Percent(3.0),bottom:Val::Percent(3.0)},
        flex_direction:FlexDirection::Column,row_gap:Val::Px(5.0),..default()},GlobalZIndex(3000),
        BackgroundColor(Color::srgb(0.035,0.055,0.043)),FocusPolicy::Block)).with_children(|p|{
        p.spawn(row()).with_children(|p|{
            label(p,"Mods");button(p,"Installed",Action::Installed,!busy&&m.tab!=Tab::Installed);
            button(p,"Add mods",Action::Imports,!busy&&m.tab!=Tab::Import);button(p,"Back",Action::Back,!busy);
        });
        if m.blocked || next.as_ref()!=Some(&m.loaded) {text(p,"Restart required — current game data is unchanged.",15.0,Color::srgb(1.0,0.76,0.38));}
        else {text(p,"Changes apply on relaunch. Keep a backup of your saves.",14.0,muted);}
        match m.tab {
            Tab::Installed=>{
                if let Some(manager)=&m.manager {
                    let n=manager.profile.packages.len();
                    m.package=m.package.min(n.saturating_sub(1));
                    if let Some(pack)=manager.profile.packages.get(m.package) {
                        p.spawn(row()).with_children(|p|{
                            button(p,"‹",Action::PackPrev,!busy&&m.package>0);
                            label(p,format!("{} / {}   {}",m.package+1,n,pack.name));
                            button(p,"›",Action::PackNext,!busy&&m.package+1<n);
                            button(p,"Earlier",Action::Move(pack.id,-1),!busy&&m.package>0);
                            button(p,"Later",Action::Move(pack.id,1),!busy&&m.package+1<n);
                        });
                        let page_count=pack.plugins.len().div_ceil(2);
                        m.plugin_page=m.plugin_page.min(page_count.saturating_sub(1));
                        for plugin in pack.plugins.iter().skip(m.plugin_page*2).take(2) {
                            p.spawn(row()).with_children(|p|{
                                let ord=next.as_ref().and_then(|plan|plan.plugins.iter().position(|n| n==&plugin.name)).map(|i|format!("  •  Next #{}",i+1)).unwrap_or_default();
                                label(p,format!("{}{ord}",plugin.name));
                                button(p,if plugin.enabled {"Disable"}else{"Enable"},Action::Toggle(pack.id,plugin.name.clone(),!plugin.enabled),!busy);
                            });
                        }
                        p.spawn(row()).with_children(|p|{
                            if page_count>1 {
                                button(p,"‹ Plugins",Action::PluginPrev,!busy&&m.plugin_page>0);
                                button(p,"Plugins ›",Action::PluginNext,!busy&&m.plugin_page+1<page_count);
                            }
                            label(p,format!("{} archive(s)  •  {}",pack.archives.len(),if pack.plugins.iter().any(|p|p.enabled){"Enabled for next launch"}else{"Disabled"}));
                            button(p,"Remove",Action::Remove(pack.id),!busy&&!pack.plugins.iter().any(|p|p.enabled));
                        });
                    } else {text(p,"No installed packages. Choose Add mods to import a folder.",18.0,ink);}
                    if manager.profile.packages.iter().any(|p|p.plugins.iter().any(|p|p.enabled)) {
                        p.spawn(row()).with_children(|p|button(p,"Disable all (safe mode)",Action::DisableAll,!busy));
                    }
                } else {text(p,"Mod profile unavailable. Close the app and rename NVForever/MobileMods/profile.json in Files to recover.",16.0,ink);}
            }
            Tab::Import=>{
                text(p,"In Files, extract your archive and move its folder into Platinum Engine / NVForever / MobileMods / Imports.",15.0,ink);
                p.spawn(row()).with_children(|p|{label(p,"Extracted folders");button(p,"Refresh",Action::Refresh,!busy);});
                let pages=m.imports.len().div_ceil(2);
                m.import_page=m.import_page.min(pages.saturating_sub(1));
                for name in m.imports.iter().skip(m.import_page*2).take(2) {
                    p.spawn(row()).with_children(|p|{label(p,name.clone());button(p,"Import",Action::Import(name.clone()),!busy);});
                }
                if m.imports.is_empty() {text(p,"No folders found. ZIP: tap to extract in Files. RAR: extract or convert first.",15.0,muted);}
                if pages>1 {p.spawn(row()).with_children(|p|{
                    button(p,"‹",Action::ImportPrev,!busy&&m.import_page>0);label(p,format!("{} / {}",m.import_page+1,pages));button(p,"›",Action::ImportNext,!busy&&m.import_page+1<pages);
                });}
            }
        }
        if !m.status.is_empty() {text(p,m.status.clone(),15.0,Color::srgb(0.95,0.82,0.54));}
    });
}
pub(crate) fn visible(mods: Option<Res<MobileMods>>) -> bool {
    mods.is_some_and(|m| m.open)
}

pub(crate) fn update(
    mut commands: Commands,
    menu: Res<MainMenu>,
    mods: Option<ResMut<MobileMods>>,
    roots: Query<Entity, With<Panel>>,
    actions: Query<(&PointerState, &Action), Changed<PointerState>>,
) {
    let Some(mut m) = mods else { return };
    if !menu.open {
        if m.open {
            m.open = false;
            m.dirty = true;
        }
    }
    if !m.open {
        for e in &roots {
            commands.entity(e).despawn();
        }
        return;
    }
    m.poll();
    if let Some((_, a)) = actions.iter().find(|(p, _)| **p == PointerState::Pressed) {
        m.action(a.clone());
    }
    if m.dirty {
        for e in &roots {
            commands.entity(e).despawn();
        }
        m.dirty = false;
        if m.open {
            paint(&mut commands, &mut m);
        }
    }
}
