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

use crate::carry::{Activity, Ai};
use fnv_game::game::Game;
use fnv_nav::{NavGraph, Space};
use fnv_sim::FormId;
use std::collections::{HashMap, HashSet};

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

#[derive(Default)]
struct PairPlan {
    keys: Vec<Cell>,
    next_keys: Vec<Cell>,
    pairs: Vec<(usize, usize)>,
    valid: bool,
    reused: bool,
}

impl PairPlan {
    fn visit(&mut self, bodies: &[Body], mut compare: impl FnMut(usize, usize)) {
        self.reused = false;
        if bodies.len() < 32 || !bodies.iter().all(|b| b.feet[..2].iter().all(|p| p.abs() < 1.0e9)) {
            self.valid = false;
            for i in 0..bodies.len() {
                for j in i + 1..bodies.len() { compare(i, j); }
            }
            return;
        }
        let diameter = f64::from(2.0 * RADIUS);
        self.next_keys.clear();
        self.next_keys.extend(bodies.iter().map(|b| (b.space,
            (f64::from(b.feet[0]) / diameter).floor() as i32,
            (f64::from(b.feet[1]) / diameter).floor() as i32)));
        if self.valid && self.keys == self.next_keys {
            self.reused = true;
            for &(i, j) in &self.pairs { compare(i, j); }
            return;
        }
        std::mem::swap(&mut self.keys, &mut self.next_keys);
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

#[derive(Default)]
pub(crate) struct ApartScratch {
    plan: PairPlan,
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
    let mut moves = vec![[0.0f32; 2]; bodies.len()];
    let mut touched = vec![false; bodies.len()];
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
        if !admitted(i) || !admitted(j) {
            return;
        }
        let dist = dist_sq.sqrt();
        let overlap = DIAMETER - dist;
        touched[i] = true;
        touched[j] = true;
        let (share_a, share_b) = match (a.movable, b.movable) {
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
    plan.visit(bodies, &mut compare);
    // Several pushes on one body add up to no more than a step.
    for m in &mut moves {
        let len = m[0].hypot(m[1]);
        if len > most {
            *m = [m[0] / len * most, m[1] / len * most];
        }
    }
    (moves, touched, compared)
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
    static REUSED_PLANS: AtomicU64 = AtomicU64::new(0);
    static PRESENCE_CACHE_HITS: AtomicU64 = AtomicU64::new(0);

    /// A pass over `n` bodies, with the number of pairs actually compared.
    pub(crate) fn separated(n: usize, pairs: usize, presence_reads: usize, reused: bool, presence_hits: usize) {
        if !ON.load(Relaxed) {
            return;
        }
        let n = n as u64;
        PASSES.fetch_add(1, Relaxed);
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
        let bodies: Vec<Body> = self
            .agents
            .iter()
            // Presence may traverse enable-parent chains. Do not do that for
            // isolated residents who cannot interact with another body.
            .filter(|(id, a)| a.using.is_none() && !game.extra.get(*id).is_some_and(|e| e.dead))
            .map(|(id, a)| Body { id: id.0, space: a.walker.space, feet: a.walker.feet, movable: !a.rooted && !fixed.contains(&id.0) })
            .collect();
        // Game::present depends only on the world's documented presence
        // serial. The epoch also invalidates every entry on load/new world.
        self.apart_scratch.begin((game.world.presence_epoch(), game.world.presence_serial()));
        let ApartScratch { plan, presence, .. } = &mut self.apart_scratch;
        let mut present = vec![None; bodies.len()];
        let mut presence_reads = 0;
        let mut presence_queries = 0;
        let (moves, touched, compared) = separate_with_plan(&bodies, dt, plan, |index| {
            *present[index].get_or_insert_with(|| {
                presence_queries += 1;
                let id = bodies[index].id;
                *presence.entry(id).or_insert_with(|| {
                    presence_reads += 1;
                    game.present(FormId(id))
                })
            })
        });
        probe::separated(bodies.len(), compared, presence_reads, plan.reused, presence_queries - presence_reads);
        let mut moved = 0;
        for ((b, m), t) in bodies.iter().zip(moves).zip(touched) {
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
