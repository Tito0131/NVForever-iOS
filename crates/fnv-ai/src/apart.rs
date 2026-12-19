//! Actors kept apart from each other [design; owner 2026-10-15: NPCs walked through each
//! other and two would take the same spot and end up inside each other].
//!
//! Where the character controller walks an actor it stops at the others' blocks
//! (`nvf_play::blocking`), but the navmesh walker ([`fnv_nav::Walker`]) meets nobody: it
//! walks the last stretch to every place, everything away from the player, and an actor
//! the controller gave up on. So after each update ([`Ai::keep_apart`]) two living actors
//! standing or walking closer than [`RADIUS`] each are moved apart, at no more than
//! [`SPEED`], along the navmesh: each goes half the way, or all of it when the other may
//! not be moved (walked by physics, rooted). Actors on furniture are left out: seats
//! stand close together. An actor near the end of its path that touches another counts
//! as arrived ([`ARRIVE_BESIDE`]) and stands beside it, instead of walking on the spot
//! towards a place that is taken.
//!
//! How the original keeps actors apart is not captured [hypothesis: a character
//! controller per actor, physics.md §6.8]; nothing here depends on it.

use crate::carry::{Activity, Agent, Ai, Agents};
use fnv_game::game::Game;
use fnv_nav::{NavGraph, Space};
use fnv_sim::FormId;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// An actor's radius for keeping apart, game units [design: about the player's 22 less a
/// little, so people standing in a queue or talking may come close].
pub const RADIUS: f32 = 18.0;
/// The most an actor is moved aside, game units per second [design: about a walk].
pub const SPEED: f32 = 80.0;
/// An actor this close to the end of its path (beyond touching) that touches another
/// counts as arrived, game units [design].
pub const ARRIVE_BESIDE: f32 = 2.0 * RADIUS + 16.0;

/// One actor as the rule sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    pub id: u32,
    pub space: Space,
    pub feet: [f32; 3],
    /// May be moved here (else only others are moved away from it).
    pub movable: bool,
}

/// The horizontal move of each body (same order) that takes overlapping bodies apart in
/// a step of `dt` seconds, and for each body whether it touched another.
pub fn separate(bodies: &[Body], dt: f32) -> (Vec<[f32; 2]>, Vec<bool>) {
    let (moves, touched, _) = separate_counted(bodies, dt);
    (moves, touched)
}

fn separate_counted(bodies: &[Body], dt: f32) -> (Vec<[f32; 2]>, Vec<bool>, usize) {
    separate_admitted(bodies, dt, |_| true)
}

/// Only consult presence for a geometrically overlapping pair. The caller may
/// memoize this read-only admission for the duration of this separation pass.
/// Keep the original pair order, including the coincident-body tie break.
fn separate_admitted(
    bodies: &[Body],
    dt: f32,
    admitted: impl FnMut(usize) -> bool,
) -> (Vec<[f32; 2]>, Vec<bool>, usize) {
    separate_with_plan(bodies, dt, &mut PairPlan::default(), admitted)
}

// Reuse only the ordered broad-phase membership. Distances, height,
// mobility, admission and accumulation are always evaluated live.
type Cell = (Space, i32, i32);
const MAX_CACHED_PAIRS: usize = 65_536;

fn cell(b: &Body) -> Cell {
    let diameter = f64::from(2.0 * RADIUS);
    (b.space, (f64::from(b.feet[0]) / diameter).floor() as i32,
        (f64::from(b.feet[1]) / diameter).floor() as i32)
}

fn bounded(b: &Body) -> bool {
    b.feet[0].abs() < 1.0e9 && b.feet[1].abs() < 1.0e9
}

fn body_cell(b: &Body) -> Option<Cell> { bounded(b).then(|| cell(b)) }

fn actor_body(id: FormId, a: Option<&Agent>) -> Option<Body> {
    let a = a?;
    a.using.is_none().then(|| Body {
        id: id.0, space: a.walker.space, feet: a.walker.feet, movable: !a.rooted,
    })
}

#[derive(Default)]
struct PairPlan {
    keys: Vec<Cell>,
    pairs: Vec<(usize, usize)>,
    valid: bool,
    reused: bool,
}

impl PairPlan {
    fn visit(&mut self, bodies: &[Body], mut compare: impl FnMut(usize, usize)) {
        self.reused = false;
        // On a hit compare directly against the plan. No second key vector,
        // no fresh hash buckets, and every live coordinate is still checked.
        if self.valid && self.keys.len() == bodies.len()
            && self.keys.iter().zip(bodies).all(|(&key, b)| bounded(b) && key == cell(b))
        {
            self.reused = true;
            for &(i, j) in &self.pairs { compare(i, j); }
            return;
        }
        if bodies.len() < 32 || !bodies.iter().all(bounded) {
            self.valid = false;
            for i in 0..bodies.len() {
                for j in i + 1..bodies.len() { compare(i, j); }
            }
            return;
        }
        self.keys.clear();
        self.keys.extend(bodies.iter().map(cell));
        self.pairs.clear();
        self.valid = true;
        let mut cells: HashMap<Cell, Vec<usize>> = HashMap::new();
        for (i, &key) in self.keys.iter().enumerate() {
            cells.entry(key).or_default().push(i);
        }
        let mut candidates = Vec::new();
        for (i, &(space, x, y)) in self.keys.iter().enumerate() {
            candidates.clear();
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(indices) = cells.get(&(space, x + dx, y + dy)) {
                        candidates.extend(indices.iter().copied().filter(|&j| j > i));
                    }
                }
            }
            candidates.sort_unstable();
            for &j in &candidates {
                compare(i, j);
                if self.valid {
                    if self.pairs.len() == MAX_CACHED_PAIRS {
                        // Dense scenes retain the streaming fallback; never
                        // allocate a quadratic persistent pair list.
                        self.valid = false;
                        self.pairs.clear();
                    } else { self.pairs.push((i, j)); }
                }
            }
        }
    }
}

/// All eligible bodies remain indexed, including distant/disabled/dead ones
/// (presence and death are still evaluated live). Only pairs in neighboring
/// cells are candidates. A dirty journal eliminates the full-world scan;
/// only bodies that change cell change the candidate topology.
///
/// On rare pathological inputs (non-finite coordinates, small worlds, or
/// dense cells exceeding the pair budget) the original solver remains the
/// authority. Compact indices are only used for the ordered sparse path.
struct SpatialIndex {
    epoch: Option<u64>,
    bodies: BTreeMap<u32, Body>,
    cells: HashMap<Cell, BTreeSet<u32>>,
    pairs: BTreeSet<(u32, u32)>,
    valid: bool,
    topology_changed: bool,
    compact_valid: bool,
    unbounded: usize,
    participants: Vec<u32>,
    compact_pairs: Vec<(usize, usize)>,
}

impl Default for SpatialIndex {
    fn default() -> Self {
        Self { epoch: None, bodies: BTreeMap::new(), cells: HashMap::new(),
            pairs: BTreeSet::new(), valid: true, topology_changed: true, compact_valid: false, unbounded: 0,
            participants: Vec::new(), compact_pairs: Vec::new() }
    }
}

impl SpatialIndex {
    fn pair(a: u32, b: u32) -> (u32, u32) { (a.min(b), a.max(b)) }

    fn neighbors(cells: &HashMap<Cell, BTreeSet<u32>>, (space, x, y): Cell)
        -> impl Iterator<Item = u32> + '_
    {
        (-1..=1).flat_map(move |dx| (-1..=1).filter_map(move |dy|
            cells.get(&(space, x + dx, y + dy))))
            .flat_map(|ids| ids.iter().copied())
    }

    fn update(&mut self, id: u32, next: Option<Body>) {
        let old = self.bodies.get(&id).copied();
        if old == next { return; }
        let (old_cell, new_cell) = (old.as_ref().and_then(body_cell), next.as_ref().and_then(body_cell));
        if old.is_some() && old_cell.is_none() { self.unbounded -= 1; }
        if next.is_some() && new_cell.is_none() { self.unbounded += 1; }
        if old_cell != new_cell || old.is_some() != next.is_some() {
            self.topology_changed = true;
            if let Some(key) = old_cell {
                if self.valid {
                    for other in Self::neighbors(&self.cells, key).filter(|&other| other != id) {
                        self.pairs.remove(&Self::pair(id, other));
                    }
                }
                if let Some(ids) = self.cells.get_mut(&key) {
                    ids.remove(&id);
                    if ids.is_empty() { self.cells.remove(&key); }
                }
            }
            if let Some(key) = new_cell {
                if self.valid {
                    for other in Self::neighbors(&self.cells, key) {
                        self.pairs.insert(Self::pair(id, other));
                        if self.pairs.len() > MAX_CACHED_PAIRS {
                            self.pairs.clear();
                            self.valid = false;
                            break;
                        }
                    }
                }
                self.cells.entry(key).or_default().insert(id);
            }
        }
        if let Some(body) = next { self.bodies.insert(id, body); }
        else { self.bodies.remove(&id); }
    }

    /// No full actor iteration unless the map was replaced. The journal is
    /// drained even when the solver falls back, so recovery is exact.
    fn sync(&mut self, agents: &mut Agents) -> usize {
        let mut scanned = 0;
        if self.epoch != Some(agents.epoch()) {
            *self = Self::default();
            self.epoch = Some(agents.epoch());
            for (&id, a) in agents.iter() {
                self.update(id.0, actor_body(id, Some(a)));
                scanned += 1;
            }
            // New/replaced map was just inspected in full.
            agents.changes().for_each(drop);
        } else {
            for (id, a) in agents.changes() {
                self.update(id.0, actor_body(id, a));
                scanned += 1;
            }
        }
        scanned
    }

    /// Rebuild compact offsets only on topology changes, not movement within
    /// a cell. The pair set's FormID order preserves accumulation exactly.
    fn prepare(&mut self, bodies: &mut Vec<Body>) -> (bool, bool) {
        let changed = std::mem::take(&mut self.topology_changed);
        if !self.valid && changed && self.unbounded == 0 {
            // A dense cluster may disperse. Retry once per topology change,
            // stopping immediately at the same bounded memory budget.
            self.valid = true;
            'cells: for (&key, ids) in &self.cells {
                for &id in ids {
                    for other in Self::neighbors(&self.cells, key).filter(|&other| other > id) {
                        self.pairs.insert((id, other));
                        if self.pairs.len() > MAX_CACHED_PAIRS {
                            self.valid = false;
                            self.pairs.clear();
                            break 'cells;
                        }
                    }
                }
            }
        }
        bodies.clear();
        if self.bodies.len() < 32 || self.unbounded != 0 || !self.valid {
            bodies.extend(self.bodies.values().copied());
            self.compact_valid = false;
            return (false, false);
        }
        let reused = !changed && self.compact_valid;
        if !reused {
            self.compact_valid = true;
            self.participants.clear();
            self.participants.extend(self.pairs.iter().flat_map(|&(a, b)| [a, b]));
            self.participants.sort_unstable();
            self.participants.dedup();
            self.compact_pairs.clear();
            self.compact_pairs.extend(self.pairs.iter().map(|&(a, b)| (
                self.participants.binary_search(&a).expect("participant"),
                self.participants.binary_search(&b).expect("participant"))));
        }
        bodies.extend(self.participants.iter().map(|id| self.bodies[id]));
        (true, reused)
    }
}

#[derive(Default)]
pub(crate) struct ApartScratch {
    index: SpatialIndex,
    plan: PairPlan,
    bodies: Vec<Body>,
    moves: Vec<[f32; 2]>,
    touched: Vec<bool>,
    // Unknown, excluded, or live with this tick's mobility.
    mobility: Vec<Option<Option<bool>>>,
    presence_stamp: Option<(u64, u64)>,
    presence: HashMap<u32, bool>,
}

impl ApartScratch {
    fn begin(&mut self, stamp: (u64, u64)) {
        if self.presence_stamp != Some(stamp) {
            self.presence.clear();
            self.presence_stamp = Some(stamp);
        }
        if self.presence.len() > 8192 { self.presence.clear(); }
    }
}

fn separate_with_plan(
    bodies: &[Body], dt: f32, plan: &mut PairPlan, mut admitted: impl FnMut(usize) -> bool,
) -> (Vec<[f32; 2]>, Vec<bool>, usize) {
    let (mut moves, mut touched) = (Vec::new(), Vec::new());
    let compared = separate_into(bodies, dt, plan, &mut moves, &mut touched,
        |i| admitted(i).then_some(bodies[i].movable));
    (moves, touched, compared)
}

fn separate_into(
    bodies: &[Body], dt: f32, plan: &mut PairPlan,
    moves: &mut Vec<[f32; 2]>, touched: &mut Vec<bool>,
    mobility: impl FnMut(usize) -> Option<bool>,
) -> usize {
    separate_using(bodies, dt, moves, touched, mobility, |compare| plan.visit(bodies, compare))
}

fn separate_using(
    bodies: &[Body], dt: f32, moves: &mut Vec<[f32; 2]>, touched: &mut Vec<bool>,
    mut mobility: impl FnMut(usize) -> Option<bool>,
    visit: impl FnOnce(&mut dyn FnMut(usize, usize)),
) -> usize {
    moves.clear();
    moves.resize(bodies.len(), [0.0; 2]);
    touched.clear();
    touched.resize(bodies.len(), false);
    let most = SPEED * dt;
    const DIAMETER: f32 = 2.0 * RADIUS;
    const DIAMETER_SQ: f32 = DIAMETER * DIAMETER;
    let mut compared = 0;
    let mut compare = |i: usize, j: usize| {
        compared += 1;
        let a = &bodies[i];
        let b = &bodies[j];
        // Different floors of one space are not in each other's way.
        if a.space != b.space || (a.feet[2] - b.feet[2]).abs() > 100.0 {
            return;
        }
        let d = [a.feet[0] - b.feet[0], a.feet[1] - b.feet[1]];
        if d[0].abs() >= DIAMETER || d[1].abs() >= DIAMETER {
            return;
        }
        let dist_sq = d[0] * d[0] + d[1] * d[1];
        if dist_sq >= DIAMETER_SQ {
            return;
        }
        let Some(movable_a) = mobility(i) else { return };
        let Some(movable_b) = mobility(j) else { return };
        let dist = dist_sq.sqrt();
        let overlap = DIAMETER - dist;
        touched[i] = true;
        touched[j] = true;
        let (share_a, share_b) = match (movable_a, movable_b) {
            (true, true) => (0.5, 0.5),
            (true, false) => (1.0, 0.0),
            (false, true) => (0.0, 1.0),
            (false, false) => return,
        };
        // Standing on the same point: a way apart that depends on who they are only.
        let n = if dist > 1e-3 {
            [d[0] / dist, d[1] / dist]
        } else {
            let angle = ((a.id ^ b.id) % 360) as f32 * std::f32::consts::PI / 180.0;
            [angle.cos(), angle.sin()]
        };
        let (ga, gb) = ((overlap * share_a).min(most), (overlap * share_b).min(most));
        moves[i] = [moves[i][0] + n[0] * ga, moves[i][1] + n[1] * ga];
        moves[j] = [moves[j][0] - n[0] * gb, moves[j][1] - n[1] * gb];
    };
    visit(&mut compare);
    // Several pushes on one body add up to no more than a step.
    for m in moves.iter_mut() {
        if most >= 0.0 && *m == [0.0, 0.0] { continue; }
        let len = m[0].hypot(m[1]);
        if len > most {
            *m = [m[0] / len * most, m[1] / len * most];
        }
    }
    compared
}

/// Separation passes ([`Ai::keep_apart`]) since [`probe::enable`], for attributing their
/// cost (diagnostics only: never read by the AI; a reader takes differences between two
/// reads). Nothing is counted until it is enabled.
pub mod probe {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    static ON: AtomicBool = AtomicBool::new(false);
    static PASSES: AtomicU64 = AtomicU64::new(0);
    static BODIES: AtomicU64 = AtomicU64::new(0);
    static PAIRS: AtomicU64 = AtomicU64::new(0);
    static PRESENCE_READS: AtomicU64 = AtomicU64::new(0);
    static ACTOR_CHECKS: AtomicU64 = AtomicU64::new(0);
    static DIRTY_SCANS: AtomicU64 = AtomicU64::new(0);
    static SOLVER_BODIES: AtomicU64 = AtomicU64::new(0);
    static FALLBACKS: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn incremental(scanned: usize, solver_bodies: usize, fallback: bool) {
        if !ON.load(Relaxed) { return; }
        DIRTY_SCANS.fetch_add(scanned as u64, Relaxed);
        SOLVER_BODIES.fetch_add(solver_bodies as u64, Relaxed);
        if fallback { FALLBACKS.fetch_add(1, Relaxed); }
    }

    /// (actor records inspected for change, solver body rows, fallback passes).
    pub fn incremental_counts() -> (u64, u64, u64) {
        (DIRTY_SCANS.load(Relaxed), SOLVER_BODIES.load(Relaxed), FALLBACKS.load(Relaxed))
    }

    /// Current-tick actor checks after exact overlap testing.
    pub fn actor_checks() -> u64 { ACTOR_CHECKS.load(Relaxed) }
    static REUSED_PLANS: AtomicU64 = AtomicU64::new(0);
    static PRESENCE_CACHE_HITS: AtomicU64 = AtomicU64::new(0);

    /// A pass over `n` bodies, with the number of pairs actually compared.
    pub(crate) fn separated(n: usize, pairs: usize, presence_reads: usize, reused: bool, presence_hits: usize, actor_checks: usize) {
        if !ON.load(Relaxed) {
            return;
        }
        let n = n as u64;
        PASSES.fetch_add(1, Relaxed);
        ACTOR_CHECKS.fetch_add(actor_checks as u64, Relaxed);
        BODIES.fetch_add(n, Relaxed);
        PAIRS.fetch_add(pairs as u64, Relaxed);
        PRESENCE_READS.fetch_add(presence_reads as u64, Relaxed);
        if reused { REUSED_PLANS.fetch_add(1, Relaxed); }
        PRESENCE_CACHE_HITS.fetch_add(presence_hits as u64, Relaxed);
    }

    /// Count from now on (the engine's `NVF_PLAY_TEST_PROFILE_COUNTS`).
    pub fn enable() {
        ON.store(true, Relaxed);
    }

    /// (passes, geometric body candidates, pairs) so far. Candidates may
    /// include disabled actors; actual interactions still require presence.
    pub fn separations() -> (u64, u64, u64) {
        (PASSES.load(Relaxed), BODIES.load(Relaxed), PAIRS.load(Relaxed))
    }

    /// Reused exact spatial plans and avoided world presence reads.
    pub fn reuse_counts() -> (u64, u64) {
        (REUSED_PLANS.load(Relaxed), PRESENCE_CACHE_HITS.load(Relaxed))
    }

    /// Actual world-presence reads performed by the geometric admission pass.
    pub fn presence_reads() -> u64 {
        PRESENCE_READS.load(Relaxed)
    }
}

impl Ai {
    /// Move apart the actors that stand or walk inside each other (see the module).
    /// `fixed`: actors whose position another system decides this frame (the character
    /// controller's, those on or getting off furniture); they are kept clear of but not
    /// moved. Returns how many actors were moved.
    pub fn keep_apart(&mut self, game: &Game, nav: &NavGraph, dt: f32, fixed: &HashSet<u32>) -> usize {
        if !self.cfg.keep_apart || dt <= 0.0 {
            return 0;
        }
        self.apart_scratch.begin((game.world.presence_epoch(), game.world.presence_serial()));
        let ApartScratch { index, plan, bodies, moves, touched, mobility, presence, .. } = &mut self.apart_scratch;
        let scanned = index.sync(&mut self.agents);
        let (compact, reused) = index.prepare(bodies);
        probe::incremental(scanned, bodies.len(), !compact);
        // Never carry death, physics ownership or rooted state across ticks.
        // Isolated actors require neither a game.extra nor a fixed-set lookup.
        mobility.clear();
        mobility.resize(bodies.len(), None);
        let (mut actor_checks, mut presence_reads, mut presence_queries) = (0, 0, 0);
        let compared = separate_using(bodies, dt, moves, touched, |index| {
            *mobility[index].get_or_insert_with(|| {
                actor_checks += 1;
                let body = &bodies[index];
                let id = FormId(body.id);
                if game.extra.get(&id).is_some_and(|e| e.dead) { return None; }
                presence_queries += 1;
                let live = *presence.entry(body.id).or_insert_with(|| {
                    presence_reads += 1;
                    game.present(id)
                });
                live.then(|| body.movable && !fixed.contains(&body.id))
            })
        }, |compare| {
            if compact {
                for &(i, j) in &index.compact_pairs { compare(i, j); }
            } else {
                plan.visit(bodies, compare);
            }
        });
        probe::separated(index.bodies.len(), compared, presence_reads, if compact { reused } else { plan.reused },
            presence_queries - presence_reads, actor_checks);
        let mut moved = 0;
        for ((b, &m), &t) in bodies.iter().zip(moves.iter()).zip(touched.iter()) {
            if !t && m == [0.0, 0.0] {
                continue;
            }
            let a = self.agents.get_mut(&FormId(b.id)).expect("listed");
            if t && a.activity == Activity::Travelling {
                // Near the end of its path and touching someone: arrived, beside them.
                if let Some(f) = a.walker.follower.as_mut() {
                    let last = f.path.legs.len().checked_sub(1);
                    if let Some(leg) = last.filter(|&l| f.leg == l && f.path.legs[l].door.is_none()).map(|l| &f.path.legs[l]) {
                        let end = leg.points.last().copied().unwrap_or(b.feet);
                        if (end[0] - b.feet[0]).hypot(end[1] - b.feet[1]) < ARRIVE_BESIDE {
                            f.next = leg.points.len();
                        }
                    }
                }
            }
            if m == [0.0, 0.0] {
                continue;
            }
            let to = [b.feet[0] + m[0], b.feet[1] + m[1], b.feet[2]];
            // Only onto the navmesh: a wall or a ledge keeps the actor where it is.
            if let Some(tri) = nav.locate(b.space, to, 64.0) {
                a.walker.feet = [to[0], to[1], nav.height_on(tri, to[0], to[1])];
                a.walker.tri = tri;
                moved += 1;
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    const HERE: Space = Space::Interior(1);

    fn body(id: u32, x: f32, y: f32, movable: bool) -> Body {
        Body { id, space: HERE, feet: [x, y, 0.0], movable }
    }

    /// Run the rule for `steps` steps; the bodies' positions after.
    fn run(mut bodies: Vec<Body>, steps: usize) -> Vec<Body> {
        for _ in 0..steps {
            let (moves, _) = separate(&bodies, DT);
            for (b, m) in bodies.iter_mut().zip(moves) {
                b.feet = [b.feet[0] + m[0], b.feet[1] + m[1], b.feet[2]];
            }
        }
        bodies
    }

    fn gap(a: &Body, b: &Body) -> f32 {
        (a.feet[0] - b.feet[0]).hypot(a.feet[1] - b.feet[1])
    }

    #[test]
    fn two_on_one_spot_end_up_touching_side_by_side() {
        let b = run(vec![body(0x10, 0.0, 0.0, true), body(0x11, 0.0, 0.0, true)], 60);
        assert!((gap(&b[0], &b[1]) - 2.0 * RADIUS).abs() < 0.5, "{}", gap(&b[0], &b[1]));
        // Each went half the way.
        assert!((b[0].feet[0].hypot(b[0].feet[1]) - RADIUS).abs() < 0.5);
    }

    #[test]
    fn apart_already_nothing_moves() {
        let (moves, touched) = separate(&[body(1, 0.0, 0.0, true), body(2, 2.0 * RADIUS + 1.0, 0.0, true)], DT);
        assert_eq!(moves, vec![[0.0, 0.0]; 2]);
        assert_eq!(touched, vec![false; 2]);
    }

    #[test]
    fn crowded_world_uses_only_nearby_pairs_and_keeps_push_order() {
        let local = [
            body(1, -37.0, 0.0, true),
            body(2, -20.0, 0.0, true),
            body(3, 0.0, 0.0, false),
            body(4, 0.0, 0.0, true),
            body(5, 20.0, 0.0, true),
        ];
        let (expected_moves, expected_touched) = separate(&local, DT);
        let mut world = local.to_vec();
        for id in 6..250 {
            let mut distant = body(id, id as f32 * 120.0, 0.0, true);
            if id % 2 == 0 {
                distant.space = Space::Interior(id);
            }
            world.push(distant);
        }
        let (moves, touched, compared) = separate_counted(&world, DT);
        assert_eq!(&moves[..local.len()], expected_moves.as_slice());
        assert_eq!(&touched[..local.len()], expected_touched.as_slice());
        assert!(touched[local.len()..].iter().all(|t| !t));
        assert!(compared < world.len());
    }

    #[test]
    fn lazy_presence_matches_eager_filter_across_bucket_threshold() {
        // The eager implementation filtered disabled actors before building
        // buckets. Compare both accumulation and touched state in original
        // index order, including disabled actors on occupied points.
        for n in [12usize, 31, 32, 96] {
            let mut bodies = Vec::new();
            for i in 0..n {
                let mut b = body(i as u32 + 1, ((i % 7) as f32 - 3.0) * 17.0,
                    ((i / 7) % 3) as f32 * 19.0, i % 4 != 0);
                if i % 11 == 0 { b.space = Space::Interior(2); }
                if i % 13 == 0 { b.feet[2] = 200.0; }
                bodies.push(b);
            }
            let enabled = |i: usize| i % 5 != 0;
            let eager: Vec<_> = bodies.iter().enumerate()
                .filter_map(|(i, b)| enabled(i).then_some(*b)).collect();
            let (expected_moves, expected_touched) = separate(&eager, DT);
            let (actual_moves, actual_touched, _) =
                separate_admitted(&bodies, DT, enabled);
            let mut j = 0;
            for i in 0..n {
                if enabled(i) {
                    assert_eq!(actual_moves[i], expected_moves[j]);
                    assert_eq!(actual_touched[i], expected_touched[j]);
                    j += 1;
                } else {
                    assert_eq!(actual_moves[i], [0.0, 0.0]);
                    assert!(!actual_touched[i]);
                }
            }
        }
    }

    #[test]
    fn deferred_actor_checks_match_eager_dead_fixed_and_presence_filters() {
        let mut plan = PairPlan::default();
        let (mut moves, mut touched) = (Vec::new(), Vec::new());
        for n in [1, 20, 31, 32, 48, 160, 1580, 0, 64] {
            let mut bodies: Vec<_> = (0..n).map(|i| body(i,
                if i < 60 { (i % 12) as f32 * 15.0 } else { i as f32 * 90.0 },
                (i % 5) as f32 * 13.0, i % 3 != 0)).collect();
            for frame in 0..9 {
                if n > 24 { bodies[14].feet[0] += 1.0; }
                let live = |i: u32| (i + frame) % 7 != 0 && (i + frame) % 11 != 0;
                let movable = |b: &Body| b.movable && (b.id + frame) % 5 != 0;
                let eager: Vec<_> = bodies.iter().filter(|b| live(b.id))
                    .map(|b| Body { movable: movable(b), ..*b }).collect();
                let (expected, contacts) = separate(&eager, DT);
                let mut visited = vec![false; bodies.len()];
                separate_into(&bodies, DT, &mut plan, &mut moves, &mut touched, |i| {
                    visited[i] = true;
                    live(bodies[i].id).then(|| movable(&bodies[i]))
                });
                assert!(visited.iter().skip(60).all(|&v| !v));
                let mut j = 0;
                for (i, b) in bodies.iter().enumerate() {
                    let want = if live(b.id) {
                        j += 1;
                        (expected[j-1], contacts[j-1])
                    } else { ([0.0, 0.0], false) };
                    assert_eq!((moves[i], touched[i]), want);
                }
            }
        }
    }

    #[test]
    fn cached_pairs_match_fresh_with_live_motion_admission_and_changes() {
        let mut bodies: Vec<_> = (0..160).map(|i| body(i, (i % 16) as f32 * 29.0,
            (i / 16) as f32 * 29.0, i % 3 != 0)).collect();
        let mut plan = PairPlan::default();
        for frame in 0..24 {
            if frame == 4 { bodies[3].feet[0] += 0.25; }
            if frame == 7 { bodies[3].feet[0] += 100.0; }
            if frame == 10 { bodies.swap(10, 100); }
            if frame == 13 { bodies.remove(10); }
            if frame == 16 { bodies[5].space = Space::Interior(2); }
            if frame == 19 { bodies[7].feet[2] = 200.0; }
            let admit = |i| (i + frame) % 5 != 0;
            assert_eq!(separate_with_plan(&bodies, DT, &mut plan, admit),
                separate_admitted(&bodies, DT, admit));
        }
        assert!(plan.valid);
        assert!(plan.reused);
    }

    #[test]
    fn dense_pairs_are_not_retained_and_small_world_falls_back() {
        let mut plan = PairPlan::default();
        let bodies: Vec<_> = (0..400).map(|i| body(i, 0.0, 0.0, true)).collect();
        let mut pairs = 0;
        plan.visit(&bodies, |_, _| pairs += 1);
        assert_eq!(pairs, 400 * 399 / 2);
        assert!(!plan.valid);
        assert!(plan.pairs.is_empty());
        let small = &bodies[..3];
        assert_eq!(separate_with_plan(small, DT, &mut plan, |_| true), separate_admitted(small, DT, |_| true));
    }

    fn compare_index(index: &mut SpatialIndex, frame: u32) -> (usize, bool) {
        let reference: Vec<_> = index.bodies.values().copied().collect();
        let admitted = |b: &Body| ((b.id + frame) % 7 != 0)
            .then_some(b.movable && (b.id + frame) % 5 != 0);
        let (mut expect_moves, mut expect_touch) = (Vec::new(), Vec::new());
        let compared = separate_into(&reference, DT, &mut PairPlan::default(),
            &mut expect_moves, &mut expect_touch, |i| admitted(&reference[i]));
        let (mut compact_bodies, mut actual_moves, mut actual_touch) = (Vec::new(), Vec::new(), Vec::new());
        let (compact, _) = index.prepare(&mut compact_bodies);
        let actual = separate_using(&compact_bodies, DT, &mut actual_moves, &mut actual_touch,
            |i| admitted(&compact_bodies[i]), |compare| {
                if compact {
                    for &(i, j) in &index.compact_pairs { compare(i, j); }
                } else {
                    PairPlan::default().visit(&compact_bodies, compare);
                }
            });
        assert_eq!(actual, compared);
        let mut row = 0;
        for (i, b) in reference.iter().enumerate() {
            let got = if compact_bodies.get(row).is_some_and(|x| x.id == b.id) {
                row += 1;
                (actual_moves[row - 1], actual_touch[row - 1])
            } else { ([0.0, 0.0], false) };
            assert_eq!(got, (expect_moves[i], expect_touch[i]), "frame {frame}, actor {}", b.id);
        }
        assert_eq!(row, compact_bodies.len());
        (row, compact)
    }

    #[test]
    fn incremental_sparse_solver_matches_full_solver_across_mutations() {
        let mut index = SpatialIndex::default();
        for id in 1..=2065 {
            let (x, y) = if id <= 80 { ((id % 10) as f32 * 23.0, (id / 10) as f32 * 30.0) }
                else { (id as f32 * 130.0, 0.0) };
            index.update(id, Some(body(id, x, y, id % 3 != 0)));
        }
        let mut seed = 1234567u32;
        for frame in 0..240 {
            for j in 0..12 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let id = if j < 6 { seed % 80 + 1 } else { seed % 2065 + 1 };
                let mut b = index.bodies.get(&id).copied().unwrap_or(body(id, 0.0, 0.0, true));
                match seed % 9 {
                    0 => { index.update(id, None); continue; } // furniture / removal
                    1 => b.space = Space::Interior(seed % 4),
                    2 => b.feet[0] += 47.0, // new grid cell
                    3 => b.feet[2] = if b.feet[2] == 0.0 { 110.0 } else { 0.0 },
                    4 => b.movable = !b.movable,
                    _ => b.feet[1] -= 0.125, // within grid cell
                }
                index.update(id, Some(b));
            }
            let (rows, compact) = compare_index(&mut index, frame);
            assert!(compact);
            assert!(rows < 200, "unnecessary rows: {rows}");
            // The next tick with no geometric edits reuses offsets, but live
            // death / physics checks can still differ via admission.
            let mut rows = Vec::new();
            assert_eq!(index.prepare(&mut rows), (true, true));
        }
    }

    #[test]
    fn incremental_fallbacks_recover_after_dense_unbounded_and_small_worlds() {
        let mut index = SpatialIndex::default();
        for id in 0..400 { index.update(id, Some(body(id, 0.0, 0.0, true))); }
        assert!(!compare_index(&mut index, 0).1);
        assert!(!index.valid && index.pairs.is_empty());
        assert!(!compare_index(&mut index, 1).1);
        for id in 3..400 { index.update(id, Some(body(id, id as f32 * 100.0, 0.0, true))); }
        assert!(compare_index(&mut index, 2).1);
        index.update(2, Some(body(2, 1.0e9, 0.0, true)));
        assert!(!compare_index(&mut index, 3).1);
        index.update(2, Some(body(2, 0.0, 0.0, true)));
        assert!(compare_index(&mut index, 4).1);
        for id in 3..400 { index.update(id, None); }
        assert!(!compare_index(&mut index, 5).1);
        for id in 3..64 { index.update(id, Some(body(id, id as f32 * 100.0, 0.0, true))); }
        assert!(compare_index(&mut index, 6).1);
    }

    #[test]
    fn presence_cache_invalidates_on_serial_and_world_epoch() {
        let mut scratch = ApartScratch::default();
        scratch.begin((1, 1));
        scratch.presence.insert(7, true);
        scratch.begin((1, 1));
        assert_eq!(scratch.presence.get(&7), Some(&true));
        scratch.begin((1, 2));
        assert!(scratch.presence.is_empty());
        scratch.presence.insert(7, false);
        scratch.begin((2, 2));
        assert!(scratch.presence.is_empty());
    }

    #[test]
    fn isolated_residents_need_no_presence_reads() {
        let bodies: Vec<_> = (0..256).map(|i| {
            let mut b = body(i + 1, i as f32 * 100.0, 0.0, true);
            if i % 2 == 0 { b.space = Space::Interior(i + 2); }
            b
        }).collect();
        let mut reads = 0;
        let (moves, touched, _) = separate_admitted(&bodies, DT, |_| {
            reads += 1;
            true
        });
        assert_eq!(reads, 0);
        assert!(moves.iter().all(|m| *m == [0.0, 0.0]));
        assert!(touched.iter().all(|t| !t));
    }

    #[test]
    fn one_that_may_not_move_pushes_the_other_all_the_way() {
        let b = run(vec![body(1, 0.0, 0.0, false), body(2, 10.0, 0.0, true)], 60);
        assert_eq!(b[0].feet, [0.0, 0.0, 0.0]);
        assert!((b[1].feet[0] - 2.0 * RADIUS).abs() < 0.5 && b[1].feet[1].abs() < 1e-4);
    }

    #[test]
    fn moved_aside_at_a_walk_not_at_once() {
        let (moves, _) = separate(&[body(1, 0.0, 0.0, true), body(2, 0.0, 0.0, true)], DT);
        for m in moves {
            assert!(m[0].hypot(m[1]) <= SPEED * DT + 1e-4);
        }
    }

    #[test]
    fn other_floors_and_spaces_are_not_in_the_way() {
        let mut up = body(2, 0.0, 0.0, true);
        up.feet[2] = 200.0;
        let mut other = body(3, 0.0, 0.0, true);
        other.space = Space::Interior(2);
        let (moves, touched) = separate(&[body(1, 0.0, 0.0, true), up, other], DT);
        assert_eq!(moves, vec![[0.0, 0.0]; 3]);
        assert_eq!(touched, vec![false; 3]);
    }

    #[test]
    fn a_crowd_spreads_out() {
        let crowd: Vec<Body> = (0..5).map(|i| body(0x20 + i, i as f32, 0.5 * i as f32, true)).collect();
        let b = run(crowd, 600);
        for i in 0..b.len() {
            for j in i + 1..b.len() {
                assert!(gap(&b[i], &b[j]) > 2.0 * RADIUS - 1.0, "{i} {j}: {}", gap(&b[i], &b[j]));
            }
        }
    }
}
