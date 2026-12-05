//! iOS review sheet. All changes use the original Vigor::act rules.
use super::model::Action;
use bevy::prelude::*;
#[derive(Component)]
pub(super) struct MobileAction(pub Action);
#[cfg(target_os = "ios")]
use super::{model::{Page, STATS}, VigorMenu};
#[cfg(target_os = "ios")]
use crate::ui_pointer::Button;
#[cfg(target_os = "ios")]
use bevy::ui::FocusPolicy;
#[cfg(target_os = "ios")]
#[derive(Component)]
pub(super) struct Sheet;
#[cfg(target_os = "ios")]
#[derive(Component)]
pub(super) enum Value { Stat(usize), Remaining, Done }
#[cfg(target_os = "ios")]
const GREEN: Color = Color::srgb(0.72, 0.95, 0.64);
#[cfg(target_os = "ios")]
fn label(s: impl Into<String>, size: f32) -> impl Bundle {
    (Text::new(s.into()), TextFont { font_size: FontSize::Px(size), ..default() }, TextColor(GREEN), FocusPolicy::Pass)
}
#[cfg(target_os = "ios")]
pub(super) fn sync(mut commands: Commands, menu: Res<VigorMenu>, roots: Query<Entity, With<Sheet>>, mut values: Query<(&Value, &mut Text)>) {
    let Some(v) = menu.progress().filter(|v| v.page == Page::Review) else {
        for e in &roots { commands.entity(e).despawn(); }
        return;
    };
    let remaining=v.sheet.remaining();
    if roots.is_empty() {
        commands.spawn((Sheet, GlobalZIndex(3200), BackgroundColor(Color::srgba(0.015,0.035,0.02,0.96)), Node {
            position_type: PositionType::Absolute, right: Val::Percent(8.0), top: Val::Percent(4.0), bottom: Val::Percent(4.0), width: Val::Percent(43.0),
            padding: UiRect::all(Val::Px(8.0)), flex_direction: FlexDirection::Column, row_gap: Val::Px(3.0), ..default()
        })).with_children(|p| {
            p.spawn(label("VIT-O-MATIC  |  S.P.E.C.I.A.L.", 16.0));
            p.spawn((label(format!("Points remaining: {remaining}"), 15.0),Value::Remaining));
            for (i, name) in STATS.iter().enumerate() {
                p.spawn(Node { flex_grow:1.0, align_items: AlignItems::Center, column_gap:Val::Px(4.0), ..default() }).with_children(|r| {
                    r.spawn((Node {flex_grow:1.0,..default()}, FocusPolicy::Pass)).with_children(|l| { l.spawn(label(*name,15.0)); });
                    for (action, text) in [(Action::Lower(Some(i)), "-"), (Action::Raise(Some(i)), "+")] {
                        if matches!(action, Action::Raise(_)) {
                            r.spawn((label(v.sheet.values[i].to_string(),18.0),Value::Stat(i),Node { width:Val::Px(26.0),justify_content:JustifyContent::Center,..default() }));
                        }
                        r.spawn((Button, MobileAction(action), BackgroundColor(Color::srgb(0.12,0.24,0.14)), Node { width:Val::Px(42.0), height:Val::Percent(100.0), align_items:AlignItems::Center, justify_content:JustifyContent::Center,..default() })).with_children(|b| {b.spawn(label(text,22.0));});
                    }
                });
            }
            p.spawn((Button,MobileAction(Action::Done),BackgroundColor(Color::srgb(0.12,0.24,0.14)), Node {height:Val::Px(38.0),align_items:AlignItems::Center,justify_content:JustifyContent::Center,..default()})).with_children(|b| {
                b.spawn((label(if remaining==0 {"DONE"} else {"Allocate all points"},16.0),Value::Done));
            });
        });
    } else {
        for (kind,mut text) in &mut values {
            let next=match *kind { Value::Stat(i)=>v.sheet.values[i].to_string(), Value::Remaining=>format!("Points remaining: {remaining}"), Value::Done=>if remaining==0 {"DONE".into()} else {"Allocate all points".into()} };
            if text.0!=next {text.0=next;}
        }
    }
}
