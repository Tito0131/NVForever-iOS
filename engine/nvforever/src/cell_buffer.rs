//! The cell buffer: which cells the player left recently enough to be "still buffered in
//! memory", for the AI's process levels (`fnv_ai::process`, docs/design/actor-behaviour.md
//! §5.9).
//!
//! - Actors in exterior cells "not currently loaded, but which have recently been
//!   visited by the player and are still buffered in memory" are at the original's
//!   Mid-High level (updated about every 18 s); actors in cells "neither currently loaded
//!   nor buffered" at Low (about every 120 s); entering a casino puts the Strip's exterior
//!   actors at Mid-High [documented: GECK wiki (JIP) GetActorsByProcessingLevel].
//! - The buffers' sizes are INI settings: `uExterior Cell Buffer=36`, `uInterior Cell
//!   Buffer=3` with `uGridsToLoad=5` [observed: the owner's install, Fallout_default.ini
//!   and Fallout.ini].
//! - What a buffer holds [hypothesis]: the cells drawn most recently, the drawn ones
//!   included (36 = the 5 × 5 loaded cells and the 11 left last; the interior buffer is
//!   the interior the player is in and the two before). An interior does not touch the
//!   exterior buffer (the Strip example) nor the other way round.
//! - Actors in "interior cells that have not been visited, but are accessible through
//!   teleport doors within player's loaded cell grid" are at Mid-Low, and "once actor's
//!   level goes up to Mid-Low, it never seems to go back to Low" (Chet in Goodsprings)
//!   [documented: same page]. Its rate is "unknown at this time" [documented:
//!   GetActorProcessingLevel]: here such an interior counts as buffered, every 18 s
//!   [design: the rate those actors had before the Low level existed]. The interiors are
//!   the destinations of the load doors placed in the exterior cells drawn this session.
//! - An actor walking out of the loaded area (or, already out, into another cell) takes
//!   the cell it walks into into the buffer, as if drawn then [hypothesis: an actor being
//!   processed keeps its surroundings in memory; design: otherwise an actor walking out
//!   of the grid into cells never drawn would drop at once to the 120 s rate, which left
//!   Sunny Smiles's dog behind her]. Such a cell leaves the buffer like any other.

use bevy::prelude::*;
use fnv_nav::Space;
use fnv_ai::process::{BufferedCellReceipt, ProcessCell as Key};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::world::{Streamer, WorldData};
use fnv_sim::{FormId, RefTable};
use std::collections::HashSet;

/// Exterior cells kept [observed: `uExterior Cell Buffer`, Fallout_default.ini].
pub const EXTERIOR_CELLS: usize = 36;
/// Interior cells kept [observed: `uInterior Cell Buffer`, Fallout_default.ini].
pub const INTERIOR_CELLS: usize = 3;

/// The cells drawn most recently (module notes).
#[derive(Debug, Default)]
pub struct CellBuffer {
    /// Exterior cells (worldspace, grid square) and interior cells, with the frame each
    /// was last drawn in.
    exterior: HashMap<(u32, (i32, i32)), u64>,
    interior: HashMap<u32, u64>,
    frame: u64,
    /// Interiors behind the load doors of the exterior cells drawn so far (Mid-Low),
    /// and the exterior cells whose doors were looked at.
    behind_doors: HashSet<u32>,
    doors_seen: HashSet<(u32, (i32, i32))>,
    /// Cells actors walked into this frame ([`CellBuffer::carry`]), taken in at the next
    /// [`CellBuffer::remember`].
    carried: std::sync::Mutex<Vec<Key>>,
    has_carried: std::sync::atomic::AtomicBool,
    /// Only membership changes matter, not the frame stamp of a remembered cell.
    /// Zero identifies every pristine (empty) buffer; subsequent values are global.
    membership: AtomicU64,
}

impl CellBuffer {
    fn membership_changed(&self) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.membership.store(NEXT.fetch_add(1, Ordering::Relaxed), Ordering::Release);
    }

    fn membership_stamp(&self) -> Option<u64> {
        (!self.carried.is_poisoned()).then(|| self.membership.load(Ordering::Acquire))
    }

    /// The cells kept: exterior grid squares by worldspace, and interiors.
    pub fn cells(&self) -> (impl Iterator<Item = (u32, (i32, i32))> + '_, impl Iterator<Item = u32> + '_) {
        (self.exterior.keys().copied(), self.interior.keys().copied())
    }

    /// The cells drawn in this frame: an interior, or the exterior grid squares of
    /// worldspace `world`.
    pub fn remember(&mut self, world: u32, interior: Option<u32>, exterior: impl Iterator<Item = (i32, i32)>) {
        self.frame += 1;
        *self.has_carried.get_mut() = false;
        let carried = self.carried.get_mut().map(std::mem::take).unwrap_or_default();
        // A pending carry can expire when the capacity is enforced. Treat
        // consuming any pending batch conservatively as a membership change.
        let mut changed = !carried.is_empty();
        for k in carried {
            match k {
                Key::Exterior(w, c) => self.exterior.insert((w, c), self.frame),
                Key::Interior(i) => self.interior.insert(i, self.frame),
            };
        }
        match interior {
            Some(i) => {
                changed |= self.interior.insert(i, self.frame).is_none();
            }
            None => {
                for c in exterior {
                    changed |= self.exterior.insert((world, c), self.frame).is_none();
                }
            }
        }
        changed |= keep_newest(&mut self.exterior, EXTERIOR_CELLS);
        changed |= keep_newest(&mut self.interior, INTERIOR_CELLS);
        if changed { self.membership_changed(); }
    }

    /// An actor walked into the cell at `feet` in `space`: the cell counts as buffered
    /// from now (module notes).
    pub fn carry(&self, space: Space, feet: [f32; 3]) {
        if let Ok(mut c) = self.carried.lock() {
            c.push(Key::at(space, feet));
            self.has_carried.store(true, std::sync::atomic::Ordering::Release);
            self.membership_changed();
        }
    }

    /// Note the interiors the load doors of the drawn exterior cells of `world` lead to
    /// (each cell looked at once).
    pub fn note_doors(&mut self, refs: &RefTable, world: u32, exterior: impl Iterator<Item = (i32, i32)>) {
        let Some(grid) = refs.world_grid.get(&FormId(world)) else { return };
        let mut changed = false;
        for c in exterior {
            if !self.doors_seen.insert((world, c)) {
                continue;
            }
            let Some(cell) = grid.get(&c) else { continue };
            for r in refs.by_cell.get(cell).into_iter().flatten() {
                let to = refs.get(*r).and_then(|p| p.teleport.as_ref()).and_then(|t| refs.teleport_cell(t));
                if let Some(to) = to.filter(|&t| refs.world_of(t).is_none()) {
                    changed |= self.behind_doors.insert(to.0);
                }
            }
        }
        if changed { self.membership_changed(); }
    }

    /// Whether the cell at `feet` in `space` is in the buffer (or an interior behind the
    /// doors of the cells drawn so far, module notes).
    pub fn holds(&self, space: Space, feet: [f32; 3]) -> bool {
        self.holds_key(Key::at(space, feet))
    }

    /// Reuse only the exact cell and current buffer membership. A racing carry
    /// cannot publish a stale receipt: invalidate if the stamp moved while reading.
    pub(crate) fn holds_cached(&self, key: Key, receipt: &mut BufferedCellReceipt) -> (bool, bool) {
        let stamp = self.membership_stamp();
        let result = receipt.query(stamp, key, || self.holds_key(key));
        if !result.1 && self.membership_stamp() != stamp { receipt.invalidate(); }
        result
    }

    fn holds_key(&self, k: Key) -> bool {
        // The established buffer is immutable while borrowed. Its hits need
        // neither a mutex acquisition nor a scan of newly carried cells.
        let remembered = match k {
            Key::Interior(c) => self.interior.contains_key(&c) || self.behind_doors.contains(&c),
            Key::Exterior(w, cell) => self.exterior.contains_key(&(w, cell)),
        };
        remembered || (self.has_carried.load(std::sync::atomic::Ordering::Acquire)
            && self.carried.lock().is_ok_and(|c| c.contains(&k)))
    }

    #[cfg(test)]
    fn len(&self) -> (usize, usize) {
        (self.exterior.len(), self.interior.len())
    }
}

/// Drop the oldest entries beyond `n` (among cells left in the same frame, any).
fn keep_newest<K: Copy + Eq + std::hash::Hash>(m: &mut HashMap<K, u64>, n: usize) -> bool {
    if m.len() <= n {
        return false;
    }
    let mut by_age: Vec<(u64, K)> = m.iter().map(|(k, f)| (*f, *k)).collect();
    by_age.sort_unstable_by_key(|e| std::cmp::Reverse(e.0));
    for (_, k) in &by_age[n..] {
        m.remove(k);
    }
    true
}

/// Note the cells drawn this frame (after `world::stream`), and the interiors behind
/// their doors (the placed references: the played game's, else the residents' own).
pub fn remember(mut streamer: ResMut<Streamer>, world: Res<WorldData>, sim: Option<Res<nvf_play::sim::SimState>>, residents: Option<ResMut<crate::residents::Residents>>) {
    let refs: Option<&'static RefTable> = match sim {
        Some(s) => Some(s.refs),
        None => residents.and_then(|mut r| r.own_game().map(|g| g.world.placed)),
    };
    let s = &mut *streamer;
    // The loading screen's placeholder key is no cell.
    let loaded = &s.loaded;
    let interior = s.interior;
    let buffer = &mut s.buffer;
    let drawn = || loaded.keys().copied().filter(|&(x, _)| x != i32::MIN);
    if let (Some(refs), None) = (refs, interior) {
        buffer.note_doors(refs, world.world, drawn());
    }
    buffer.remember(world.world, interior, drawn());
}

/// Tell the scripts' game the cells kept, when they change (GetBufferedCells,
/// GetCellBuffered; `fnv_game::nvse_jip12`): the exterior squares as their cells.
pub fn tell_game(streamer: Res<Streamer>, script: Option<ResMut<nvf_play::script::ScriptState>>,
    mut told: Local<Vec<(u32, (i32, i32))>>, mut told_in: Local<Vec<u32>>,
    mut last_epoch: Local<Option<u64>>,
) {
    let Some(mut script) = script else { *last_epoch = None; return };
    let Some(rt) = script.rt.as_ref() else { *last_epoch = None; return };
    let epoch = rt.game.world.presence_epoch();
    let buffer = &streamer.buffer;
    // Exact set equality avoids two allocations, two sorts and an ECS
    // change tick on ScriptState for every unchanged frame. A newly loaded
    // world still receives a snapshot even with the same cell coordinates.
    if *last_epoch == Some(epoch)
        && told.len() == buffer.exterior.len() && told_in.len() == buffer.interior.len()
        && told.iter().all(|k| buffer.exterior.contains_key(k))
        && told_in.iter().all(|k| buffer.interior.contains_key(k))
    {
        return;
    }
    *last_epoch = Some(epoch);
    let (ext, int) = buffer.cells();
    told.clear();
    told.extend(ext);
    told_in.clear();
    told_in.extend(int);
    let g = &mut script.rt.as_mut().expect("checked above").game;
    let mut cells: std::collections::BTreeSet<fnv_sim::FormId> = told_in.iter().map(|&c| fnv_sim::FormId(c)).collect();
    for &(w, xy) in told.iter() {
        if let Some(c) = g.world.placed.world_grid.get(&fnv_sim::FormId(w)).and_then(|grid| grid.get(&xy)) {
            cells.insert(*c);
        }
    }
    g.set_buffered_cells(cells);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(x0: i32, y0: i32) -> impl Iterator<Item = (i32, i32)> {
        (-2..=2).flat_map(move |dx| (-2..=2).map(move |dy| (x0 + dx, y0 + dy)))
    }

    fn feet(c: (i32, i32)) -> [f32; 3] {
        [c.0 as f32 * 4096.0 + 100.0, c.1 as f32 * 4096.0 + 100.0, 0.0]
    }

    #[test]
    fn retained_buffer_membership_changes_only_when_needed_and_observes_carry_at_once() {
        let mut b = CellBuffer::default();
        let cell = Key::Exterior(7, (0, -3));
        let mut receipt = BufferedCellReceipt::default();
        assert_eq!(b.holds_cached(cell, &mut receipt), (false, false));
        assert_eq!(b.holds_cached(cell, &mut receipt), (false, true));
        b.remember(7, None, grid(0, 0));
        assert_eq!(b.holds_cached(cell, &mut receipt), (false, false));
        let stamp = b.membership_stamp();
        // Refreshing cell ages does not change membership.
        b.remember(7, None, grid(0, 0));
        assert_eq!(b.membership_stamp(), stamp);
        assert_eq!(b.holds_cached(cell, &mut receipt), (false, true));
        b.carry(Space::World(7), feet((0, -3)));
        assert_eq!(b.holds_cached(cell, &mut receipt), (true, false));
        assert_eq!(b.holds_cached(cell, &mut receipt), (true, true));
        b.remember(7, None, grid(0, 0));
        assert_eq!(b.holds_cached(cell, &mut receipt), (true, false));
        for y in 1..=4 { b.remember(7, None, grid(0, y)); }
        assert_eq!(b.holds_cached(cell, &mut receipt), (false, false));
        // A replacement buffer cannot reuse the old nonempty revision.
        let replacement = CellBuffer::default();
        assert_eq!(replacement.holds_cached(cell, &mut receipt), (false, false));
    }

    #[test]
    fn cells_left_stay_until_newer_ones_push_them_out() {
        let mut b = CellBuffer::default();
        b.remember(7, None, grid(0, 0));
        // One step north: the southern row (y = -2) is no longer drawn, but buffered.
        b.remember(7, None, grid(0, 1));
        assert!(b.holds(Space::World(7), feet((0, -2))));
        assert_eq!(b.len().0, 30);
        // More steps: 25 drawn and 11 left, the oldest go.
        b.remember(7, None, grid(0, 2));
        assert_eq!(b.len().0, 35);
        b.remember(7, None, grid(0, 3));
        assert_eq!(b.len().0, 36);
        b.remember(7, None, grid(0, 4));
        assert!(!b.holds(Space::World(7), feet((0, -2))), "pushed out");
        assert!(b.holds(Space::World(7), feet((0, 0))), "a row left later is still in");
        assert!(!b.holds(Space::World(8), feet((0, 3))), "another worldspace");
    }

    #[test]
    fn a_cell_an_actor_walks_into_is_buffered_until_newer_ones_push_it_out() {
        let mut b = CellBuffer::default();
        b.remember(7, None, grid(0, 0));
        assert!(!b.holds(Space::World(7), feet((0, -3))));
        b.carry(Space::World(7), feet((0, -3)));
        assert!(b.holds(Space::World(7), feet((0, -3))), "at once");
        b.remember(7, None, grid(0, 0));
        assert!(b.holds(Space::World(7), feet((0, -3))), "kept");
        for y in 1..=4 {
            b.remember(7, None, grid(0, y));
        }
        assert!(!b.holds(Space::World(7), feet((0, -3))), "pushed out");
    }

    #[test]
    fn pending_carry_admission_stays_live_and_resets_after_remember() {
        let mut b = CellBuffer::default();
        let where_at = Space::World(7);
        let carried = feet((-10, 12));
        assert!(!b.holds(where_at, carried));
        assert!(!*b.has_carried.get_mut());
        b.carry(where_at, carried);
        assert!(b.holds(where_at, carried));
        assert!(!b.holds(Space::World(8), carried));
        b.remember(7, None, grid(0, 0));
        assert!(!*b.has_carried.get_mut());
        assert!(b.holds(where_at, carried));
        assert!(!b.holds(where_at, feet((-11, 12))));
    }

    #[test]
    fn an_interior_keeps_the_exterior_buffer_and_three_interiors_are_kept() {
        let mut b = CellBuffer::default();
        b.remember(7, None, grid(0, 0));
        for i in 1..=4 {
            b.remember(7, Some(100 + i), std::iter::empty());
        }
        assert!(b.holds(Space::World(7), feet((2, 2))), "the exterior stays buffered");
        assert!(!b.holds(Space::Interior(101), [0.0; 3]));
        assert!((102..=104).all(|i| b.holds(Space::Interior(i), [0.0; 3])));
    }
}
