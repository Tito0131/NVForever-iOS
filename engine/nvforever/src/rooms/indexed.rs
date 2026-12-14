//! Retained membership for portal-only visibility. An exact room membership
//! set can share a decision. Moving objects, layer changes and retired cells
//! still use the original per-mesh admission and restore rules.

use super::*;
use bevy::ecs::system::SystemParam;
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc,
};

pub(super) type RoomMesh = (
    Entity,
    &'static mut InRooms,
    &'static mut GameBounds,
    Ref<'static, GlobalTransform>,
    Ref<'static, Aabb>,
    Has<RoomHidden>,
    Option<&'static RenderLayers>,
);

pub(super) type ChangedRoomMesh = (
    With<InRooms>,
    With<GameBounds>,
    With<GlobalTransform>,
    With<Aabb>,
    Or<(
        Changed<InRooms>,
        Changed<GameBounds>,
        Changed<GlobalTransform>,
        Changed<Aabb>,
        Changed<RenderLayers>,
        Changed<RoomHidden>,
        Changed<Unroomed>,
    )>,
);

// ParamSet retains its inner parameter types when Bevy rebinds the outer
// world/state lifetimes. Keep those query marker lifetimes static; pN()
// still returns a query borrowed for the current invocation.
pub(super) type RoomMeshQueries<'w, 's> = ParamSet<'w, 's, (
    Query<'static, 'static, RoomMesh, Without<Unroomed>>,
    Query<'static, 'static, Entity, ChangedRoomMesh>,
    Query<'static, 'static, (Entity, Option<&'static RenderLayers>), With<RoomHidden>>,
    Query<'static, 'static, (Entity, Option<&'static RenderLayers>), (With<RoomHidden>, Or<(Without<InRooms>, Without<GameBounds>, Without<GlobalTransform>, Without<Aabb>, With<Unroomed>)>)>,
)>;

#[derive(SystemParam)]
pub(super) struct RoomRemovals<'w, 's> {
    memberships: RemovedComponents<'w, 's, InRooms>,
    bounds: RemovedComponents<'w, 's, GameBounds>,
    transforms: RemovedComponents<'w, 's, GlobalTransform>,
    aabbs: RemovedComponents<'w, 's, Aabb>,
    layers: RemovedComponents<'w, 's, RenderLayers>,
    hidden: RemovedComponents<'w, 's, RoomHidden>,
    unroomed: RemovedComponents<'w, 's, Unroomed>,
}

impl RoomRemovals<'_, '_> {
    fn collect(&mut self, changed: &mut Vec<Entity>) {
        changed.extend(self.memberships.read());
        changed.extend(self.bounds.read());
        changed.extend(self.transforms.read());
        changed.extend(self.aabbs.read());
        changed.extend(self.layers.read());
        changed.extend(self.hidden.read());
        changed.extend(self.unroomed.read());
    }
}

struct RoomGroup {
    members: HashSet<Entity>,
    hidden: bool,
}

#[derive(Default)]
pub(super) struct RoomGroups {
    active: bool,
    changed: Vec<Entity>,
    groups: HashMap<Arc<InRooms>, RoomGroup>,
    memberships: HashMap<Entity, Arc<InRooms>>,
    // Same intended-hidden membership count returned by the original group
    // walk (custom layers retain their existing behavior).
    hidden_members: usize,
}

static TOTALS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static STABLE_TOTALS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[cfg(target_os = "ios")]
pub(super) fn stable_totals() -> [u64; 3] {
    STABLE_TOTALS.each_ref().map(|total| total.load(Relaxed))
}

#[cfg(target_os = "ios")]
pub(super) fn totals() -> [u64; 4] {
    TOTALS.each_ref().map(|total| total.load(Relaxed))
}

impl RoomGroups {
    pub(super) fn clear(&mut self) {
        if self.active {
            self.groups.clear();
            self.memberships.clear();
            self.hidden_members = 0;
            self.active = false;
        }
    }

    fn remove(&mut self, entity: Entity) {
        let Some(key) = self.memberships.remove(&entity) else { return };
        if let Some(group) = self.groups.get_mut(&key) {
            if group.members.remove(&entity) && group.hidden {
                self.hidden_members -= 1;
            }
            if group.members.is_empty() {
                self.groups.remove(&key);
            }
        }
    }

    fn set_membership(&mut self, entity: Entity, rooms: &InRooms, hidden: bool) {
        if self.memberships.get(&entity).is_some_and(|key| key.as_ref() == rooms) {
            return;
        }
        self.remove(entity);
        let key = self.groups.get_key_value(rooms).map_or_else(
            || Arc::new(rooms.clone()),
            |(key, _)| key.clone(),
        );
        let group = self.groups.entry(key.clone()).or_insert_with(|| RoomGroup {
            members: HashSet::new(),
            hidden,
        });
        if group.members.insert(entity) && group.hidden {
            self.hidden_members += 1;
        }
        self.memberships.insert(entity, key);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn cull(
        &mut self,
        commands: &mut Commands,
        meshes: &mut RoomMeshQueries<'_, '_>,
        removed: &mut RoomRemovals<'_, '_>,
        rooms: &[RoomBox],
        visible: Option<&HashSet<Space>>,
        cell_changed: bool,
        visibility_changed: bool,
    ) -> usize {
        self.changed.clear();
        removed.collect(&mut self.changed);
        if !self.active || cell_changed {
            self.clear();
            self.active = true;
            self.changed.extend(meshes.p0().iter().map(|mesh| mesh.0));
            self.changed.extend(meshes.p2().iter().map(|(entity, _)| entity));
        } else {
            self.changed.extend(meshes.p1().iter());
        }
        self.changed.sort_unstable();
        self.changed.dedup();

        let mut checked = 0u64;
        let mut detached = Vec::new();
        let mut all = meshes.p0();
        for i in 0..self.changed.len() {
            let entity = self.changed[i];
            let Ok((_, mut in_rooms, mut bounds, transform, aabb, was_hidden, layers)) = all.get_mut(entity) else {
                self.remove(entity);
                detached.push(entity);
                continue;
            };
            if transform.is_changed() || aabb.is_changed() || cell_changed {
                let (min, max) = game_bounds(&transform, &aabb);
                // A changed transform tick can still produce identical bounds.
                // Avoid making this query's own Changed filters dirty again.
                let bounds_changed = bounds.0 != min || bounds.1 != max;
                if bounds_changed {
                    *bounds = GameBounds(min, max);
                }
                if bounds_changed || cell_changed {
                    let next = InRooms::of(rooms, min, max);
                    if *in_rooms != next {
                        *in_rooms = next;
                    }
                }
            }
            let valid = bounds.0.is_finite() && bounds.1.is_finite() && bounds.0.cmple(bounds.1).all();
            let hidden = valid && visible.is_some_and(|spaces| !in_rooms.seen_in(spaces));
            set_room_visibility(commands, entity, !hidden, was_hidden, layers);
            if valid {
                self.set_membership(entity, &in_rooms, hidden);
                checked += 1;
            } else {
                self.remove(entity);
            }
        }

        let mut transitions = 0;
        let mut visited = 0;
        // Membership changes already updated hidden_members. Re-evaluate
        // group visibility only when the exact visible-space set changes.
        if visibility_changed {
            for (key, group) in &mut self.groups {
                visited += 1;
                let hide = visible.is_some_and(|spaces| !key.seen_in(spaces));
                if group.hidden != hide {
                    if hide { self.hidden_members += group.members.len(); }
                    else { self.hidden_members -= group.members.len(); }
                    group.hidden = hide;
                    transitions += 1;
                    for &entity in &group.members {
                        if self.changed.binary_search(&entity).is_ok() {
                            continue;
                        }
                        if let Ok((_, _, _, _, _, was_hidden, layers)) = all.get_mut(entity) {
                            set_room_visibility(commands, entity, !hide, was_hidden, layers);
                        }
                    }
                }
            }
        } else {
            STABLE_TOTALS[0].fetch_add(1, Relaxed);
            STABLE_TOTALS[1].fetch_add(self.groups.len() as u64, Relaxed);
            if self.changed.is_empty() { STABLE_TOTALS[2].fetch_add(1, Relaxed); }
        }
        let previously_hidden = meshes.p2();
        for entity in detached {
            // Losing culling data must restore visibility. Keep a custom
            // layer if another system replaced our cull layer.
            if let Ok((_, layers)) = previously_hidden.get(entity) {
                set_room_visibility(commands, entity, true, true, layers);
            }
        }
        let reused = (self.memberships.len() as u64).saturating_sub(checked);
        for (total, value) in TOTALS.iter().zip([visited, reused, checked, transitions]) {
            total.fetch_add(value, Relaxed);
        }
        self.hidden_members
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regrouping_removes_previous_membership_and_preserves_current_neighbors() {
        let mut index = RoomGroups::default();
        let mut world = World::new();
        let a = world.spawn_empty().id();
        let b = world.spawn_empty().id();
        let room = InRooms(vec![0], false);
        let doorway = InRooms(vec![0, 1], true);

        index.set_membership(a, &room, true);
        index.set_membership(b, &room, true);
        index.set_membership(a, &doorway, false);

        assert_eq!(index.hidden_members, 1);
        assert_eq!(index.groups.get(&room).unwrap().members, HashSet::from([b]));
        assert_eq!(index.groups.get(&doorway).unwrap().members, HashSet::from([a]));
        index.remove(b);
        assert!(!index.groups.contains_key(&room));
        assert_eq!(index.hidden_members, 0);
        index.active = true;
        index.set_membership(b, &room, true);
        assert_eq!(index.hidden_members, 1);
        index.clear();
        assert_eq!(index.hidden_members, 0);
    }
}
