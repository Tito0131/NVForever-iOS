//! Title-screen-only mobile package manager. One worker imports off the UI thread;
//! no polling of disk or package parsing during gameplay. The loaded plan never mutates.
use crate::{
    main_menu::MainMenu,
    ui_pointer::{Button, PointerState},
};
use bevy::{
    prelude::*,
    text::LineBreak,
    ui::{FocusPolicy, UiScale},
    window::PrimaryWindow,
};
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
    folder: Option<u64>,
    folder_page: usize,
    order_page: usize,
    rows: usize,
    plugin_page: usize,
    import_page: usize,
    status: String,
    dirty: bool,
    job: Option<Mutex<mpsc::Receiver<(Manager, Result<(), String>)>>>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Installed,
    Order,
    Import,
}
#[derive(Component)]
pub(crate) struct Panel;
#[derive(Component, Clone)]
pub(crate) enum Action {
    Back,
    Installed,
    Order,
    Imports,
    Refresh,
    OpenFolder(u64),
    FolderPrev,
    FolderNext,
    OrderPrev,
    OrderNext,
    PluginPrev,
    PluginNext,
    ImportPrev,
    ImportNext,
    Import(String),
    Toggle(u64, String, bool),
    ToggleFolder(u64, bool),
    MovePlugin(String, i32),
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
            folder: None,
            folder_page: 0,
            order_page: 0,
            rows: 3,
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
            Action::Back => {
                if self.tab == Tab::Installed && self.folder.is_some() {
                    self.folder = None;
                } else {
                    self.open = false;
                }
            }
            Action::Installed => {
                self.tab = Tab::Installed;
                self.folder = None;
            }
            Action::Order => self.tab = Tab::Order,
            Action::Imports => {
                self.tab = Tab::Import;
                self.refresh();
            }
            Action::Refresh => self.refresh(),
            Action::OpenFolder(id) => {
                self.folder = Some(id);
                self.plugin_page = 0;
            }
            Action::FolderPrev => self.folder_page = self.folder_page.saturating_sub(1),
            Action::FolderNext => self.folder_page = self.folder_page.saturating_add(1),
            Action::OrderPrev => self.order_page = self.order_page.saturating_sub(1),
            Action::OrderNext => self.order_page = self.order_page.saturating_add(1),
            Action::PluginPrev => self.plugin_page = self.plugin_page.saturating_sub(1),
            Action::PluginNext => self.plugin_page = self.plugin_page.saturating_add(1),
            Action::ImportPrev => self.import_page = self.import_page.saturating_sub(1),
            Action::ImportNext => self.import_page = self.import_page.saturating_add(1),
            Action::Toggle(id, n, on) => self.edit(|m| m.set_enabled(id, &n, on)),
            Action::ToggleFolder(id, on) => self.edit(|m| m.set_package_enabled(id, on)),
            Action::MovePlugin(name, delta) => {
                self.edit(|m| m.move_plugin(&name, delta));
                if let Some(i) = self
                    .manager
                    .as_ref()
                    .and_then(|m| m.plan().ok())
                    .and_then(|p| p.plugins.iter().position(|n| n == &name))
                {
                    self.order_page = i / self.rows;
                }
            }
            Action::Remove(id) => {
                self.edit(|m| m.remove_disabled(id));
                if self
                    .manager
                    .as_ref()
                    .is_some_and(|m| !m.profile.packages.iter().any(|p| p.id == id))
                {
                    self.folder = None;
                }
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
                        self.status = "Validating and copying folder...".into();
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
                        self.folder = self
                            .manager
                            .as_ref()
                            .and_then(|m| m.profile.packages.last())
                            .map(|p| p.id);
                        self.folder_page = self.manager.as_ref().map_or(0, |m| {
                            m.profile.packages.len().saturating_sub(1) / self.rows
                        });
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
const INK: Color = Color::srgb(0.88, 0.94, 0.85);
const MUTED: Color = Color::srgb(0.66, 0.76, 0.68);
const AMBER: Color = Color::srgb(1.0, 0.76, 0.38);

fn text(p: &mut ChildSpawnerCommands, s: impl Into<String>, size: f32, ink: Color) {
    p.spawn((
        Text::new(s.into()),
        TextFont {
            font_size: FontSize::Px(size),
            ..default()
        },
        TextLayout::linebreak(LineBreak::WordOrCharacter),
        TextColor(ink),
        Node {
            min_width: Val::Px(0.0),
            ..default()
        },
        Pickable::IGNORE,
    ));
}
// Fixed ASCII action labels use the same 15px font. Reserve enough space
// before flex layout: min-content measurement otherwise shrinks wrapped
// labels to a single glyph, making the whole menu grow vertically.
const ACTION_FONT_SIZE: f32 = 15.0;
const ACTION_PAD_X: f32 = 10.0;
fn action_width(label: &str) -> f32 {
    (label.chars().count() as f32 * ACTION_FONT_SIZE * 0.75 + ACTION_PAD_X * 2.0).max(44.0)
}
fn button(p: &mut ChildSpawnerCommands, s: impl Into<String>, a: Action, enabled: bool) {
    styled_button(p, s, a, enabled, false);
}
fn styled_button(
    p: &mut ChildSpawnerCommands,
    s: impl Into<String>,
    a: Action,
    enabled: bool,
    selected: bool,
) {
    let label = s.into();
    let width = action_width(&label);
    let mut child = p.spawn((
        Node {
            width: Val::Px(width),
            min_width: Val::Px(width),
            min_height: Val::Px(44.0),
            flex_shrink: 0.0,
            padding: UiRect::axes(Val::Px(ACTION_PAD_X), Val::Px(3.0)),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(Val::Px(6.0)),
            ..default()
        },
        BackgroundColor(if selected {
            Color::srgb(0.28, 0.43, 0.29)
        } else if enabled {
            Color::srgb(0.15, 0.25, 0.19)
        } else {
            Color::srgb(0.08, 0.11, 0.09)
        }),
    ));
    if enabled {
        child.insert((Button, a));
    }
    child.with_children(|p| {
        p.spawn((
            Text::new(label),
            TextFont { font_size: FontSize::Px(ACTION_FONT_SIZE), ..default() },
            TextLayout::linebreak(LineBreak::NoWrap),
            TextColor(INK.with_alpha(if enabled || selected { 1.0 } else { 0.5 })),
            Node { flex_shrink: 0.0, ..default() },
            Pickable::IGNORE,
        ));
    });
}
fn row() -> Node {
    Node {
        width: Val::Percent(100.0),
        flex_shrink: 0.0,
        align_items: AlignItems::Center,
        flex_wrap: FlexWrap::Wrap,
        column_gap: Val::Px(7.0),
        row_gap: Val::Px(3.0),
        ..default()
    }
}
fn card_row() -> Node {
    Node {
        min_height: Val::Px(46.0),
        padding: UiRect::axes(Val::Px(8.0), Val::Px(1.0)),
        border_radius: BorderRadius::all(Val::Px(6.0)),
        ..row()
    }
}
fn labels(p: &mut ChildSpawnerCommands, title: impl Into<String>, subtitle: impl Into<String>) {
    p.spawn(Node {
        flex_grow: 1.0,
        flex_basis: Val::Px(96.0),
        min_width: Val::Px(96.0),
        flex_direction: FlexDirection::Column,
        ..default()
    })
    .with_children(|p| {
        text(p, title, 17.0, INK);
        let subtitle = subtitle.into();
        if !subtitle.is_empty() {
            text(p, subtitle, 13.0, MUTED);
        }
    });
}
fn pager(
    p: &mut ChildSpawnerCommands,
    page: usize,
    count: usize,
    prev: Action,
    next: Action,
    busy: bool,
) {
    if count <= 1 {
        return;
    }
    p.spawn(row()).with_children(|p| {
        button(p, "Previous", prev, !busy && page > 0);
        labels(p, format!("Page {} of {}", page + 1, count), "");
        button(p, "Next", next, !busy && page + 1 < count);
    });
}
fn group_buttons(
    p: &mut ChildSpawnerCommands,
    pack: &fnv_install::mobile_mods::Package,
    busy: bool,
) {
    let active = pack.plugins.iter().filter(|p| p.enabled).count();
    button(
        p,
        "Enable all",
        Action::ToggleFolder(pack.id, true),
        !busy && active < pack.plugins.len(),
    );
    button(
        p,
        "Disable all",
        Action::ToggleFolder(pack.id, false),
        !busy && active > 0,
    );
}
fn paint(commands: &mut Commands, m: &mut MobileMods) {
    let busy = m.job.is_some();
    let next = m.manager.as_ref().map(Manager::plan);
    let plan = next.as_ref().and_then(|p| p.as_ref().ok());
    let restart = m.blocked || plan != Some(&m.loaded);
    commands.spawn((
        Panel,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(0.0), right: Val::Px(0.0), top: Val::Px(0.0), bottom: Val::Px(0.0),
            padding: UiRect { left: Val::Percent(7.0), right: Val::Percent(7.0), top: Val::Px(8.0), bottom: Val::Px(8.0) },
            flex_direction: FlexDirection::Column, row_gap: Val::Px(3.0), ..default()
        },
        GlobalZIndex(3000),
        BackgroundColor(Color::srgb(0.035, 0.055, 0.043)),
        FocusPolicy::Block,
    )).with_children(|p| {
        p.spawn(row()).with_children(|p| {
            labels(p, "Mods", "");
            styled_button(p, if m.tab == Tab::Installed && m.folder.is_some() { "All folders" } else { "Folders" }, Action::Installed, !busy && (m.tab != Tab::Installed || m.folder.is_some()), m.tab == Tab::Installed);
            styled_button(p, "Load order", Action::Order, !busy && m.tab != Tab::Order, m.tab == Tab::Order);
            styled_button(p, "Import", Action::Imports, !busy && m.tab != Tab::Import, m.tab == Tab::Import);
            button(p, "Back", Action::Back, !busy);
        });
        if restart {
            text(p, "Restart required. Changes apply after closing and reopening the app.", 14.0, AMBER);
        } else {
            text(p, "Changes apply on relaunch. Back up your saves before changing mods.", 14.0, MUTED);
        }
        match m.tab {
            Tab::Installed => {
                if let Some(manager) = &m.manager {
                    let packs = &manager.profile.packages;
                    let total_plugins: usize = packs.iter().map(|p| p.plugins.len()).sum();
                    let enabled = packs.iter().flat_map(|p| &p.plugins).filter(|p| p.enabled).count();
                    if let Some(pack) = m.folder.and_then(|id| packs.iter().find(|p| p.id == id)) {
                        let active = pack.plugins.iter().filter(|p| p.enabled).count();
                        p.spawn(row()).with_children(|p| {
                            labels(p, pack.name.clone(), format!("{active}/{} enabled | {} {}", pack.plugins.len(), pack.archives.len(), if pack.archives.len() == 1 { "archive" } else { "archives" }));
                            group_buttons(p, pack, busy);
                            button(p, "Remove", Action::Remove(pack.id), !busy && active == 0);
                        });
                        let pages = pack.plugins.len().div_ceil(m.rows);
                        m.plugin_page = m.plugin_page.min(pages.saturating_sub(1));
                        for plugin in pack.plugins.iter().skip(m.plugin_page * m.rows).take(m.rows) {
                            p.spawn((card_row(), BackgroundColor(Color::srgb(0.07, 0.12, 0.09))))
                                .with_children(|p| {
                                    let state = if !plugin.enabled { "Disabled".to_owned() }
                                        else if let Some(i) = plan.and_then(|p| p.plugins.iter().position(|n| n == &plugin.name)) {
                                            format!("Enabled | Mod load order #{}", i + 1)
                                        } else { "Enabled | Order unavailable".into() };
                                    labels(p, plugin.name.clone(), state);
                                    button(p, if plugin.enabled { "Disable" } else { "Enable" },
                                        Action::Toggle(pack.id, plugin.name.clone(), !plugin.enabled), !busy);
                                });
                        }
                        pager(p, m.plugin_page, pages, Action::PluginPrev, Action::PluginNext, busy);
                    } else {
                        m.folder = None;
                        p.spawn(row()).with_children(|p| {
                            labels(p, format!("{} installed {}", packs.len(), if packs.len() == 1 { "folder" } else { "folders" }), format!("{enabled}/{total_plugins} plugins enabled"));
                            // Recovery must also remain available after invalid startup.
                            button(p, "Disable every mod", Action::DisableAll, !busy && enabled > 0);
                        });
                        let pages = packs.len().div_ceil(m.rows);
                        m.folder_page = m.folder_page.min(pages.saturating_sub(1));
                        for pack in packs.iter().skip(m.folder_page * m.rows).take(m.rows) {
                            let active = pack.plugins.iter().filter(|p| p.enabled).count();
                            p.spawn((card_row(), BackgroundColor(Color::srgb(0.07, 0.12, 0.09))))
                                .with_children(|p| {
                                    labels(p, pack.name.clone(), format!("{active}/{} enabled - {}", pack.plugins.len(), if active == 0 { "Disabled" } else if active == pack.plugins.len() { "Enabled" } else { "Partial" }));
                                    button(p, "Open", Action::OpenFolder(pack.id), !busy);
                                    group_buttons(p, pack, busy);
                                });
                        }
                        if packs.is_empty() { text(p, "No installed folders. Choose Import to add mods.", 17.0, INK); }
                        pager(p, m.folder_page, pages, Action::FolderPrev, Action::FolderNext, busy);
                    }
                } else {
                    text(p, "Mod profile unavailable. Close the app and rename NVForever/MobileMods/profile.json in Files to recover.", 16.0, INK);
                }
            }
            Tab::Order => {
                text(p, "Enabled plugins, first to last, after the base game and DLC. Required masters stay earlier.", 14.0, MUTED);
                if let (Some(manager), Some(plan)) = (&m.manager, plan) {
                    let pages = plan.plugins.len().div_ceil(m.rows);
                    m.order_page = m.order_page.min(pages.saturating_sub(1));
                    for (i, name) in plan.plugins.iter().enumerate().skip(m.order_page * m.rows).take(m.rows) {
                        let folder = manager.profile.packages.iter().find(|p| p.plugins.iter().any(|p| &p.name == name))
                            .map(|p| p.name.as_str()).unwrap_or("");
                        p.spawn((card_row(), BackgroundColor(Color::srgb(0.07, 0.12, 0.09))))
                            .with_children(|p| {
                                labels(p, format!("#{}  {name}", i + 1), folder.to_owned());
                                button(p, "Earlier", Action::MovePlugin(name.clone(), -1), !busy && i > 0);
                                button(p, "Later", Action::MovePlugin(name.clone(), 1), !busy && i + 1 < plan.plugins.len());
                            });
                    }
                    if plan.plugins.is_empty() { text(p, "Enable plugins in Folders to manage their load order.", 17.0, INK); }
                    pager(p, m.order_page, pages, Action::OrderPrev, Action::OrderNext, busy);
                } else {
                    text(p, "Load order unavailable. Resolve the profile error in Folders.", 16.0, AMBER);
                }
            }
            Tab::Import => {
                text(p, "Extract the archive in Files and copy its folder to NVForever / MobileMods / Imports.", 14.0, INK);
                p.spawn(row()).with_children(|p| {
                    labels(p, "Available folders", "");
                    button(p, "Refresh", Action::Refresh, !busy);
                });
                let pages = m.imports.len().div_ceil(m.rows);
                m.import_page = m.import_page.min(pages.saturating_sub(1));
                for name in m.imports.iter().skip(m.import_page * m.rows).take(m.rows) {
                    p.spawn((card_row(), BackgroundColor(Color::srgb(0.07, 0.12, 0.09))))
                        .with_children(|p| {
                            labels(p, name.clone(), "");
                            button(p, "Import", Action::Import(name.clone()), !busy && m.manager.is_some());
                        });
                }
                if m.imports.is_empty() { text(p, "No folders found. Extract ZIP files in Files; extract or convert RAR files first.", 14.0, MUTED); }
                pager(p, m.import_page, pages, Action::ImportPrev, Action::ImportNext, busy);
            }
        }
        if !m.status.is_empty() {
            text(p, m.status.clone(), 14.0, AMBER);
        } else if let Some(Err(error)) = next.as_ref() {
            text(p, error.clone(), 14.0, AMBER);
        }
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
    windows: Query<&Window, With<PrimaryWindow>>,
    scale: Option<Res<UiScale>>,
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
    // Leave room for header, status and pagination on compact landscape phones.
    // Only repaint on size class changes, never every frame.
    if let Ok(window) = windows.single() {
        let ui_scale = scale.as_ref().map_or(1.0, |s| s.0.max(0.1));
        let height = window.height() / ui_scale;
        let content_width = window.width() / ui_scale * 0.86;
        let rows: usize = match height {
            h if h >= 700.0 => 7,
            h if h >= 500.0 => 4,
            h if h >= 400.0 => 3,
            _ => 2,
        };
        // Narrow scenes can wrap entire actions to an extra row. Reserve that
        // height for the header and controls rather than overflowing the pager.
        let rows = if content_width < 560.0 && height < 500.0 {
            rows.saturating_sub(1).max(1)
        } else { rows };
        if rows != m.rows {
            m.rows = rows;
            m.dirty = true;
        }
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

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn actions_reserve_a_single_line_and_touch_target() {
        for label in ["Folders", "All folders", "Load order", "Import", "Back",
            "Enable all", "Disable all", "Disable every mod", "Open", "Remove",
            "Refresh", "Previous", "Next", "Earlier", "Later", "Enable", "Disable"] {
            let width = action_width(label);
            assert!(width >= 44.0);
            assert!(width - 2.0 * ACTION_PAD_X >= label.chars().count() as f32 * ACTION_FONT_SIZE * 0.75);
        }
        let header = ["All folders", "Load order", "Import", "Back"].iter()
            .map(|label| action_width(label)).sum::<f32>() + 96.0 + 4.0 * 7.0;
        assert!(header < 560.0);
    }
}
