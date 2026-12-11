//! Sandboxing: what an actor under a Sandbox (or Wander) package does once it is in the
//! package's area. It looks at what is around it and picks one thing after another: a
//! seat, an idle marker, a walk to somewhere near; a bed at night; a seat at mealtimes.
//!
//! What is documented [GECK wiki, Sandbox Package] and followed here:
//! - the package's flags switch behaviours off (record bits "No Eating", "No Sleeping",
//!   "No Conversation", "No Idle Markers", "No Furniture", "No Wandering");
//! - objects are taken from within the package's radius; an object just used is not
//!   chosen again at once; each kind of behaviour has a weight that drops to zero when
//!   the kind was just chosen and grows back while others are;
//! - sleep: a start time rolled between `fSandboxSleepStartMin` (19) and
//!   `fSandboxSleepStartMax` (1), a duration between `fSandboxSleepDurationMin` (6) and
//!   `fSandboxSleepDurationMax` (10) hours, rolled when the package starts and again
//!   each day;
//! - meals: breakfast starting 6–9, lunch 11–14, dinner 17–20, lasting 0.5–2 hours
//!   (`fSandboxBreakfastMin` …), rolled the same way;
//! - low-energy actors spend more time sitting and eating, high-energy ones wandering
//!   and idling.
//!
//! What is ours, because the documentation gives no numbers ("various gamesettings and
//! formulas"): how an object is scored (nearer is better), how fast weights grow back,
//! how long each behaviour lasts, how long an object with no way to it stays out of the
//! choices (`RETRY_DELAYS`), when the object just used comes back as the only one open
//! (`SOLE_OBJECT_AGAIN_AFTER`, #1505), that an actor without a bed in its area does not
//! sleep, that an actor does not choose an idle marker whose idles are all another
//! skeleton's clips (`clip_fits`: a person at a robot's marker, #1660), and that a meal is
//! taken only on a free seat: with none, the actor goes on with its other choices through
//! the meal window (#2011). Not done: conversations between actors, picking up and eating
//! food (an eating actor sits down, as an Eat package's does), and the idles an idle
//! marker lists (the actor goes there and faces its way).

use crate::furniture::Eligibility;
use crate::goal::{self, Goal};
use fnv_game::ai::SandboxPhase;
use fnv_game::game::Game;
use fnv_game::package::{furniture, type_flags, PackageDef};
use fnv_nav::graph::NONE;
use fnv_nav::{NavGraph, Place};
use fnv_sim::FormId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The skeleton folder a model path lies in, as the first two folders under `meshes\`
/// in lower case (`characters\_male`, `creatures\protectron`); `None` for a path
/// without two folders.
fn skeleton_family(path: &str) -> Option<String> {
    let p = path.to_ascii_lowercase().replace('/', "\\");
    let p = p.strip_prefix("meshes\\").unwrap_or(&p);
    let mut parts = p.split('\\').filter(|s| !s.is_empty());
    let (a, b) = (parts.next()?, parts.next()?);
    // A file name is not a folder.
    parts.next()?;
    Some(format!("{a}\\{b}"))
}

/// Whether an idle clip at `clip` is one an actor with the skeleton model `skeleton` can
/// play: false only when both lie in known folders and the folders differ. A clip binds to
/// the actor's bones by name and the protectron's skeleton shares the biped's names, so
/// another skeleton's clip moves a person's head and neck to the robot's [observed:
/// #1660]. The original's rule is not known [design].
pub fn clip_fits(skeleton: &str, clip: &str) -> bool {
    match (skeleton_family(skeleton), skeleton_family(clip)) {
        (Some(s), Some(c)) => s == c,
        _ => true,
    }
}

/// Whether an actor with the skeleton model `skeleton` may choose an idle marker of base
/// `base`: unless every idle it lists names a `.kf` from another skeleton's folder
/// (`clip_fits`). One with no idles, or an idle naming no clip, stays open. A script's
/// SetIdleMarkerAnimation(s) list is the one read when there is one.
fn marker_fits(game: &Game, skeleton: &str, base: FormId) -> bool {
    let Some(c) = game.other.idle_markers.get(&base).or_else(|| game.data.idle_markers.get(&base)) else { return true };
    let clips: Vec<&str> = c.idles.iter().filter_map(|i| game.data.idles.get(i)?.model.as_deref()).filter(|m| m.to_ascii_lowercase().ends_with(".kf")).collect();
    clips.is_empty() || clips.len() < c.idles.len() || clips.iter().any(|m| clip_fits(skeleton, m))
}

/// Reach of a sandbox whose location has no radius of its own, game units [our choice;
/// the default sandbox packages use 512].
pub const DEFAULT_RADIUS: f32 = 512.0;

/// The behaviours a package leaves on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Allowed {
    pub eating: bool,
    pub sleeping: bool,
    pub conversation: bool,
    pub idle_markers: bool,
    pub furniture: bool,
    pub wandering: bool,
}

impl Allowed {
    /// [design, #2715] The sole-marker exemption requires every other package
    /// behaviour off, even when an allowed alternative has no available objects.
    fn only_idle_markers(self) -> bool {
        self.idle_markers && !self.eating && !self.sleeping && !self.conversation && !self.furniture && !self.wandering
    }

    pub fn of(def: &PackageDef) -> Allowed {
        Allowed {
            eating: !def.sandbox_flag(type_flags::NO_EATING),
            sleeping: !def.sandbox_flag(type_flags::NO_SLEEPING),
            conversation: !def.sandbox_flag(type_flags::NO_CONVERSATION),
            idle_markers: !def.sandbox_flag(type_flags::NO_IDLE_MARKERS),
            furniture: !def.sandbox_flag(type_flags::NO_FURNITURE),
            wandering: !def.sandbox_flag(type_flags::NO_WANDERING),
        }
    }
}

/// What a sandboxing actor is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "doing", content = "object", rename_all = "snake_case")]
pub enum Doing {
    /// Nothing in particular (nothing around to use, or between two things).
    Standing,
    /// Walked to a spot in the area.
    Wandering,
    Sitting(FormId),
    AtIdleMarker(FormId),
    Sleeping(FormId),
    /// A meal, on a seat. The sandbox chooses a meal only when a seat is free (#2011);
    /// `None` is not chosen any more.
    Eating(Option<FormId>),
}

impl Doing {
    /// The furniture the behaviour uses.
    pub fn furniture(&self) -> Option<FormId> {
        match self {
            Doing::Sitting(f) | Doing::Sleeping(f) | Doing::Eating(Some(f)) => Some(*f),
            _ => None,
        }
    }

    fn object(&self) -> Option<FormId> {
        match self {
            Doing::AtIdleMarker(m) => Some(*m),
            d => d.furniture(),
        }
    }
}

/// When the current behaviour is over.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Until {
    /// `Game::time`, seconds.
    Time(f64),
    /// GameDaysPassed (sleep and meals run on the game's clock).
    Day(f32),
}

/// A behaviour chosen and what it takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub doing: Doing,
    /// Where to go first, if anywhere.
    pub target: Option<Place>,
    /// The way to face there (an idle marker's).
    pub heading: Option<f32>,
    until: Until,
}

/// A small deterministic generator (SplitMix64): a sandbox must not disturb the script
/// runtime's random numbers, and runs must repeat.
#[derive(Debug, Clone)]
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }

    pub(crate) fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }
}

/// The kinds of behaviour that take turns.
const FURNITURE: usize = 0;
const IDLE_MARKER: usize = 1;
const WANDER: usize = 2;

/// How long an object with no way to it stays out of the choices, seconds of `Game::time`
/// from each failure, longer with each failure in a row and capped at the last [design:
/// our balance of how soon an actor notices a restored way against what failed searches
/// cost; neither the documentation nor the original gives numbers].
const RETRY_DELAYS: [f64; 5] = [60.0, 120.0, 240.0, 480.0, 600.0];

/// Random points a guard's wander tries before it takes a triangle centre
/// ([`Sandbox::guard`]) [design, #2027].
const POINT_TRIES: usize = 8;

/// How long an actor does something else (stands or wanders) before the object it used
/// last may be chosen again when it is the only object open, seconds of `Game::time` from
/// the first other behaviour begun [design, #1505: the maintainer's handed-off choice, about
/// a short seat's or a default idle marker's stint (45 s, 30 s); under review in
/// owner-review.md]. The GECK wiki documents a related setting,
/// `iSandBoxPreventRepeatedActionTime`, default 30: a sandboxer does not repeat an action on
/// the same object until that many seconds have passed [documented: GECK wiki,
/// iSandBoxPreventRepeatedActionTime]. This rule is not that setting and claims no parity
/// with it: it applies only to the sole object, and counts from the other behaviour.
/// [design, #2715] `Allowed::only_idle_markers` exempts its sole eligible last marker.
pub const SOLE_OBJECT_AGAIN_AFTER: f64 = 60.0;

/// An object there was no way to, the last time the actor tried.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct FailedObject {
    /// `Game::time` from which it may be chosen again.
    retry_at: f64,
    /// Which of [`RETRY_DELAYS`] its last failure waits.
    stage: usize,
}

pub struct Sandbox {
    pub allowed: Allowed,
    centre: Place,
    /// Objects and wander spots within this of the centre; infinite for an "in cell"
    /// location (the whole cell).
    radius: f32,
    rng: Rng,
    weights: [f32; 3],
    last_object: Option<FormId>,
    /// `Game::time` when the first behaviour without an object began since the last object's
    /// ([`SOLE_OBJECT_AGAIN_AFTER`]); none until one has. Not saved, like `last_object`.
    other_since: Option<f64>,
    /// Objects there was no way to. An entry stays after its wait is over, to keep its
    /// stage, until the object's behaviour begins [design]. Not saved: a load starts it
    /// empty.
    failed_objects: BTreeMap<FormId, FailedObject>,
    /// The day the sleep and meal times were rolled for.
    day: i32,
    /// Start hour and duration in hours.
    sleep: (f32, f32),
    meals: [(f32, f32); 3],
    /// Energy level, 0 to 1.
    energy: f32,
    pub doing: Doing,
    until: Until,
    /// Chosen, and being walked to.
    pub(crate) pending: Option<Choice>,
    /// `Game::time` when the last choice was made.
    chosen_at: f64,
    /// It got up from furniture for its last choice, which has not begun yet
    /// ([`Sandbox::phase`]).
    pub(crate) got_up: bool,
    /// Another behaviour took control; cancellation runs once until the next choice.
    interrupted: bool,
    /// Wander spots are random points of the navmesh within the radius, not triangle
    /// centres ([`Sandbox::guard`]).
    points: bool,
    /// Choices made in a meal window with no free seat, so no meal (#2011): for reports
    /// and smoke tests. Not saved.
    seatless_meals: u32,
}

/// A sandbox's day as a save keeps it ([`crate::progress`]): where its random numbers
/// stand, the day its sleep and meal times were rolled for, those times, and its energy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub rng: u64,
    pub day: i32,
    pub sleep: (f32, f32),
    pub meals: [(f32, f32); 3],
    pub energy: f32,
}

/// Live sandbox activity, not just the day's randomized timetable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxCheckpoint {
    schedule: Schedule,
    centre: Place,
    // JSON cannot represent an infinite radius or negative infinite deadline.
    radius: Option<f32>,
    weights: [f32; 3],
    last_object: Option<FormId>,
    other_since: Option<f64>,
    failed_objects: BTreeMap<FormId, FailedObject>,
    doing: Doing,
    until: Option<Until>,
    pending: Option<Choice>,
    chosen_at: f64,
    got_up: bool,
    interrupted: bool,
    points: bool,
}

fn setting(game: &Game, name: &str, default: f32) -> f32 {
    game.world.forms.setting_f32(name).unwrap_or(default)
}

fn hdist(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Sandbox {
    /// The sandbox of `actor` under `def`, starting at `at` (where the actor arrived).
    pub fn start(game: &Game, actor: FormId, package: FormId, def: &PackageDef, goal: &Goal, at: Place) -> Sandbox {
        let (centre, radius) = match goal {
            Goal::Near { place, radius, .. } => (*place, if *radius > 0.0 { *radius } else { DEFAULT_RADIUS }),
            Goal::Inside { .. } => (at, f32::INFINITY),
            _ => (at, def.location.map(|l| l.radius as f32).filter(|r| *r > 0.0).unwrap_or(DEFAULT_RADIUS)),
        };
        let energy = game.world.placed.get(actor).and_then(|p| game.data.actors.get(&p.base)).and_then(|a| a.energy).map_or(0.5, |e| (e as f32 / 100.0).clamp(0.0, 1.0));
        let mut s = Sandbox {
            allowed: Allowed::of(def),
            centre,
            radius,
            rng: Rng((actor.0 as u64) << 32 | package.0 as u64),
            weights: [1.0; 3],
            last_object: None,
            other_since: None,
            failed_objects: BTreeMap::new(),
            day: i32::MIN,
            sleep: (0.0, 0.0),
            meals: [(0.0, 0.0); 3],
            energy,
            doing: Doing::Standing,
            until: Until::Time(f64::NEG_INFINITY),
            pending: None,
            got_up: false,
            interrupted: false,
            chosen_at: 0.0,
            points: false,
            seatless_meals: 0,
        };
        s.roll(game);
        s
    }

    /// Roll the day's sleep and meal times (when the package starts, then once a day).
    fn roll(&mut self, game: &Game) {
        let Some(c) = game.ai_calendar() else { return };
        let day = c.days_passed.floor() as i32;
        if day == self.day {
            return;
        }
        self.day = day;
        // The start may be after midnight (19:00 to 01:00): the maximum wraps.
        let (lo, mut hi) = (setting(game, "fSandboxSleepStartMin", 19.0), setting(game, "fSandboxSleepStartMax", 1.0));
        if hi < lo {
            hi += 24.0;
        }
        self.sleep = (self.rng.range(lo, hi).rem_euclid(24.0), self.rng.range(setting(game, "fSandboxSleepDurationMin", 6.0), setting(game, "fSandboxSleepDurationMax", 10.0)));
        let meal = [("fSandboxBreakfastMin", 6.0, "fSandboxBreakfastMax", 9.0), ("fSandboxLunchMin", 11.0, "fSandboxLunchMax", 14.0), ("fSandboxDinnerMin", 17.0, "fSandboxDinnerMax", 20.0)];
        for (i, (a, da, b, db)) in meal.into_iter().enumerate() {
            let start = self.rng.range(setting(game, a, da), setting(game, b, db));
            let hours = self.rng.range(setting(game, "fSandboxMealDurationMin", 0.5), setting(game, "fSandboxMealDurationMax", 2.0));
            self.meals[i] = (start, hours);
        }
    }

    /// The day as a save keeps it ([`crate::progress`]).
    pub fn schedule(&self) -> Schedule {
        Schedule { rng: self.rng.0, day: self.day, sleep: self.sleep, meals: self.meals, energy: self.energy }
    }

    /// Put back the day a save kept: the same times today, and the same rolls on the
    /// days after ([`crate::progress`]).
    pub fn set_schedule(&mut self, s: &Schedule) {
        self.rng = Rng(s.rng);
        self.day = s.day;
        self.sleep = s.sleep;
        self.meals = s.meals;
        self.energy = s.energy;
    }

    pub fn checkpoint(&self) -> SandboxCheckpoint {
        SandboxCheckpoint {
            schedule: self.schedule(), centre: self.centre,
            radius: self.radius.is_finite().then_some(self.radius),
            weights: self.weights, last_object: self.last_object, other_since: self.other_since,
            failed_objects: self.failed_objects.clone(), doing: self.doing,
            until: match self.until { Until::Time(t) if !t.is_finite() => None, u => Some(u) },
            pending: self.pending.clone(), chosen_at: self.chosen_at,
            got_up: self.got_up, interrupted: self.interrupted, points: self.points,
        }
    }

    pub fn restore_checkpoint(&mut self, s: SandboxCheckpoint) {
        self.set_schedule(&s.schedule);
        self.centre = s.centre;
        self.radius = s.radius.unwrap_or(f32::INFINITY);
        self.weights = s.weights;
        self.last_object = s.last_object;
        self.other_since = s.other_since;
        self.failed_objects = s.failed_objects;
        self.doing = s.doing;
        self.until = s.until.unwrap_or(Until::Time(f64::NEG_INFINITY));
        self.pending = s.pending;
        self.chosen_at = s.chosen_at;
        self.got_up = s.got_up;
        self.interrupted = s.interrupted;
        self.points = s.points;
    }

    /// The day's sleep window (start hour, hours) and meals, for reports and tests.
    pub fn times(&self) -> ((f32, f32), [(f32, f32); 3]) {
        (self.sleep, self.meals)
    }

    /// How many choices this sandbox made inside a meal window with no free seat, so
    /// without a meal (#2011; reports and smoke tests).
    pub fn seatless_meal_choices(&self) -> u32 {
        self.seatless_meals
    }

    /// Whether the behaviour in hand is over.
    pub fn due(&self, game: &Game) -> bool {
        match self.until {
            Until::Time(t) => game.time >= t,
            Until::Day(d) => game.ai_calendar().map_or(true, |c| c.days_passed >= d),
        }
    }

    /// Give up the current choice when another behaviour takes control [design].
    /// The next package update chooses afresh, retaining the day, random sequence and
    /// object-selection history. This is neither an arrival nor a failed route.
    /// Returns true only on the first interruption, so the caller can relinquish the
    /// sandbox's movement without clearing the interrupting behaviour's later walks.
    pub(crate) fn interrupt(&mut self) -> bool {
        if self.interrupted {
            return false;
        }
        self.interrupted = true;
        self.pending = None;
        self.got_up = false;
        self.doing = Doing::Standing;
        self.until = Until::Time(f64::NEG_INFINITY);
        true
    }

    /// Hours left of a window that started at `start` and lasts `hours`, at `hour`.
    fn left(start: f32, hours: f32, hour: f32) -> Option<f32> {
        let since = (hour - start).rem_euclid(24.0);
        (since < hours).then_some(hours - since)
    }

    /// The objects of the area: references of the centre's cell within the radius, at
    /// about the actor's height, present, not waiting out a failed way to them, not given
    /// to another actor.
    fn objects(&self, game: &Game, taken: &BTreeMap<FormId, FormId>, actor: FormId, at: Place) -> Vec<(FormId, [f32; 3], f32)> {
        let refs = game.world.placed;
        let Some(cell) = goal::cell_of_place(refs, &self.centre) else { return Vec::new() };
        refs.by_cell
            .get(&cell)
            .into_iter()
            .flatten()
            .filter(|r| self.failed_objects.get(r).is_none_or(|f| game.time >= f.retry_at) && taken.get(r).is_none_or(|a| *a == actor))
            .filter_map(|r| {
                let p = refs.get(*r)?;
                let near = self.radius.is_infinite() || hdist(p.pos, self.centre.pos) <= self.radius;
                (near && (p.pos[2] - at.pos[2]).abs() < 200.0 && game.present(*r)).then_some((*r, p.pos, p.rot[2]))
            })
            .collect()
    }

    /// A spot of the navmesh to wander to: a triangle of the actor's walkable area
    /// within the radius, picked at random.
    fn wander_spot(&mut self, nav: &NavGraph, at: Place) -> Option<Place> {
        let here = nav.locate(at.space, at.pos, 256.0).or_else(|| nav.nearest(at.space, at.pos, 256.0).map(|n| n.0))?;
        let area = nav.area[here as usize];
        if area == NONE {
            return None;
        }
        // The whole cell is at most this far away [our choice for "in cell"].
        let reach = if self.radius.is_infinite() { 2048.0 } else { self.radius };
        let centre = self.centre.pos;
        let step = self.min_step();
        // A guard's small area holds few triangle centres (outdoors one or two within 128
        // units of a Goodsprings settler's editor location [observed: `fnvtool nav near`]):
        // a random point of the actor's walkable area within the radius, else a centre as
        // below [design, #2027].
        if self.points {
            for _ in 0..POINT_TRIES {
                let (turn, out) = (self.rng.next() * std::f32::consts::TAU, reach * self.rng.next().sqrt());
                let (x, y) = (centre[0] + out * turn.cos(), centre[1] + out * turn.sin());
                let Some(t) = nav.locate(at.space, [x, y, centre[2]], 256.0) else { continue };
                let pos = [x, y, nav.height_on(t, x, y)];
                if nav.area[t as usize] == area && (pos[2] - at.pos[2]).abs() < 400.0 && hdist(pos, at.pos) > step {
                    return Some(Place { space: at.space, pos });
                }
            }
        }
        let spots: Vec<u32> = nav
            .triangles_near(at.space, centre[0], centre[1], reach)
            .into_iter()
            .filter(|t| nav.area[*t as usize] == area && nav.usable(*t))
            .filter(|t| {
                let c = nav.centre(*t);
                hdist(c, centre) <= reach && (c[2] - at.pos[2]).abs() < 400.0 && hdist(c, at.pos) > step
            })
            .collect();
        if spots.is_empty() {
            return None;
        }
        let pick = spots[((self.rng.next() * spots.len() as f32) as usize).min(spots.len() - 1)];
        Some(Place { space: at.space, pos: nav.centre(pick) })
    }

    /// Choose what to do next, standing at `at`.
    pub fn next(&mut self, game: &Game, nav: &NavGraph, taken: &BTreeMap<FormId, FormId>, actor: FormId, at: Place, eligibility: &mut Eligibility) -> Choice {
        self.interrupted = false;
        self.roll(game);
        self.chosen_at = game.time;
        let cal = game.ai_calendar();
        let (hour, days) = cal.map_or((12.0, 0.0), |c| (c.hour, c.days_passed));
        let data = game.data;
        let refs = game.world.placed;
        let objects = self.objects(game, taken, actor, at);
        // Of the seats and beds only: the idle markers are in the same list.
        let excluded = eligibility.excluded_casual(game, actor, objects.iter().map(|o| o.0));
        let flags = |r: FormId| refs.get(r).filter(|_| !excluded.contains(&r)).and_then(|p| data.furniture.get(&p.base)).copied();
        let nearest = |want: u32| {
            objects.iter().filter(|o| flags(o.0).is_some_and(|f| f & want != 0)).min_by(|a, b| hdist(a.1, at.pos).total_cmp(&hdist(b.1, at.pos))).copied()
        };
        let place = |pos: [f32; 3]| Some(Place { space: at.space, pos });
        // Night: to bed, if there is one.
        if self.allowed.sleeping {
            if let (Some(left), Some(bed)) = (Self::left(self.sleep.0, self.sleep.1, hour), nearest(furniture::SLEEP)) {
                return Choice { doing: Doing::Sleeping(bed.0), target: place(bed.1), heading: None, until: Until::Day(days + left / 24.0) };
            }
        }
        // Mealtimes: on a seat, and only when one is free. With none (no seat in the area,
        // each one kept for another actor, waiting out a failed way, or furniture off) the
        // meal is not chosen and the day's other choices go on [design, #2011: the original
        // reported no EAT procedure under Sandbox packages that allow eating, ~240
        // actor-hours, observed: docs/spec-notes/npc-behaviour-compare.md §6a; until
        // 2026-11-11 a seatless meal held the actor standing to the window's end].
        if self.allowed.eating {
            if let Some(left) = self.meals.iter().find_map(|m| Self::left(m.0, m.1, hour)) {
                if let Some(seat) = nearest(furniture::SIT).filter(|_| self.allowed.furniture) {
                    return Choice { doing: Doing::Eating(Some(seat.0)), target: place(seat.1), heading: None, until: Until::Day(days + left / 24.0) };
                }
                self.seatless_meals += 1;
            }
        }
        // [design, #1505, #2715] Candidates per kind, without
        // the object just used, unless it is the only one open and the actor has done
        // something else for a while since (#1505), with the idle-only exception below.
        let fresh = |o: &&(FormId, [f32; 3], f32)| Some(o.0) != self.last_object;
        let seats: Vec<&(FormId, [f32; 3], f32)> = objects.iter().filter(|o| flags(o.0).is_some_and(|f| f & furniture::SIT != 0)).collect();
        // Not a marker whose idles are all another skeleton's (`marker_fits`): a person
        // left at a robot's marker played the protectron's clips (#1660).
        let skeleton = std::cell::OnceCell::new();
        let fits = |base: FormId| marker_fits(game, skeleton.get_or_init(|| fnv_game::nvse_nx::skeleton_model(game, actor)), base);
        let markers: Vec<&(FormId, [f32; 3], f32)> =
            objects.iter().filter(|o| refs.get(o.0).is_some_and(|p| data.idle_markers.contains_key(&p.base) && fits(p.base))).collect();
        let another = (self.allowed.furniture && seats.iter().any(fresh)) || (self.allowed.idle_markers && markers.iter().any(fresh));
        // [design, #2715] With only idle markers allowed and only the last marker
        // open, keep using it instead of inserting Standing. The action-type rule
        // allows repetition "unless it has no other options" [documented: GECK wiki,
        // Sandbox Package, Action Selection]. The object exemption is provisional
        // [hypothesis: the original scene is unmeasured; observer check 208].
        let sole_idle_marker = self.allowed.only_idle_markers() && markers.len() == 1 && Some(markers[0].0) == self.last_object;
        let again = !another && (sole_idle_marker || self.other_since.is_some_and(|t| game.time - t >= SOLE_OBJECT_AGAIN_AFTER));
        let seats: Vec<_> = seats.into_iter().filter(|o| again || fresh(o)).collect();
        let markers: Vec<_> = markers.into_iter().filter(|o| again || fresh(o)).collect();
        let spot = if self.allowed.wandering { self.wander_spot(nav, at) } else { None };
        // Energy: the less of it, the more sitting; the more, the more walking about.
        let e = self.energy;
        let lean = [1.5 - e, 0.5 + e, 0.5 + e];
        let open = [self.allowed.furniture && !seats.is_empty(), self.allowed.idle_markers && !markers.is_empty(), spot.is_some()];
        let mut w = [0.0f32; 3];
        for k in 0..3 {
            if open[k] {
                w[k] = self.weights[k] * lean[k];
            }
        }
        // A kind just chosen has weight zero; it is still taken when nothing else is open.
        if w.iter().sum::<f32>() <= 0.0 {
            for k in 0..3 {
                if open[k] {
                    w[k] = 1.0;
                }
            }
        }
        let total: f32 = w.iter().sum();
        if total <= 0.0 {
            return Choice { doing: Doing::Standing, target: None, heading: None, until: Until::Time(game.time + 10.0) };
        }
        let mut roll = self.rng.next() * total;
        let kind = (0..3).find(|k| {
            roll -= w[*k];
            roll < 0.0
        });
        let kind = kind.unwrap_or_else(|| (0..3).rfind(|k| w[*k] > 0.0).unwrap_or(WANDER));
        for (k, wk) in self.weights.iter_mut().enumerate() {
            *wk = if k == kind { 0.0 } else { (*wk + 0.5).min(1.0) };
        }
        // Within a kind, nearer objects are likelier.
        let jitter = self.rng.range(0.75, 1.25) as f64;
        let chance = self.rng.next();
        let wander_stay = self.rng.range(4.0, 12.0) as f64;
        let pick = |list: &[&(FormId, [f32; 3], f32)]| -> (FormId, [f32; 3], f32) {
            let score = |o: &&(FormId, [f32; 3], f32)| 1.0 / (1.0 + hdist(o.1, at.pos) / 256.0);
            let mut roll = chance * list.iter().map(score).sum::<f32>();
            **list
                .iter()
                .find(|o| {
                    roll -= score(o);
                    roll < 0.0
                })
                .unwrap_or(&list[list.len() - 1])
        };
        match kind {
            FURNITURE => {
                let o = pick(&seats);
                let seconds = (45.0 + 120.0 * (1.0 - e) as f64) * jitter;
                Choice { doing: Doing::Sitting(o.0), target: place(o.1), heading: None, until: Until::Time(game.time + seconds) }
            }
            IDLE_MARKER => {
                let o = pick(&markers);
                // The marker's idle timer times its idles, when it has them.
                let listed = refs.get(o.0).and_then(|p| data.idle_markers.get(&p.base)).map(|c| c.timer as f64 * c.idles.len().max(1) as f64).filter(|s| *s > 0.0);
                let seconds = listed.unwrap_or(30.0).clamp(15.0, 90.0) * jitter;
                Choice { doing: Doing::AtIdleMarker(o.0), target: place(o.1), heading: Some(o.2), until: Until::Time(game.time + seconds) }
            }
            _ => Choice { doing: Doing::Wandering, target: spot, heading: None, until: Until::Time(game.time + wander_stay) },
        }
    }

    /// The behaviour of `choice` begins now (the actor is at its place).
    /// What the actor does, as GetCurrentAIProcedure reads it (`fnv_game::ai::SandboxPhase`;
    /// the codes, docs/spec-notes/packages.md §4, procedure codes): up from furniture until the next
    /// thing begins; walking to a spot of the area as wandering, to something to use as
    /// such; else what it does.
    pub fn phase(&self) -> SandboxPhase {
        if self.got_up {
            return SandboxPhase::GotUp;
        }
        let doing = match &self.pending {
            Some(c) if !matches!(c.doing, Doing::Standing | Doing::Wandering) => return SandboxPhase::ToObject,
            Some(c) => c.doing,
            None => self.doing,
        };
        match doing {
            Doing::Standing => SandboxPhase::Standing,
            Doing::Wandering => SandboxPhase::Wandering,
            Doing::Sitting(_) => SandboxPhase::Sitting,
            Doing::AtIdleMarker(_) => SandboxPhase::AtIdleMarker,
            Doing::Sleeping(_) => SandboxPhase::Sleeping,
            Doing::Eating(_) => SandboxPhase::Eating,
        }
    }

    pub(crate) fn begin(&mut self, game: &Game, choice: &Choice) {
        self.pending = None;
        self.got_up = false;
        self.doing = choice.doing;
        self.last_object = choice.doing.object().or(self.last_object);
        // The time away from the last object counts from the first other behaviour begun.
        self.other_since = match choice.doing.object() {
            Some(_) => None,
            None => self.other_since.or(Some(game.time)),
        };
        if let Some(object) = choice.doing.object() {
            self.failed_objects.remove(&object);
        }
        // The time a timed behaviour lasts counts from getting there.
        self.until = match choice.until {
            Until::Time(t) if choice.target.is_some() => Until::Time(game.time + (t - self.chosen_at).max(1.0)),
            u => u,
        };
    }

    /// Nothing came of a choice (no way to its object): stand a little, then choose again;
    /// the object waits out its next delay before it can be chosen.
    pub(crate) fn failed(&mut self, game: &Game, choice: &Choice) {
        self.pending = None;
        self.got_up = false;
        if let Some(object) = choice.doing.object() {
            let stage = self.failed_objects.get(&object).map_or(0, |f| (f.stage + 1).min(RETRY_DELAYS.len() - 1));
            self.failed_objects.insert(object, FailedObject { retry_at: game.time + RETRY_DELAYS[stage], stage });
        }
        self.doing = Doing::Standing;
        self.until = Until::Time(game.time + 5.0);
    }

    /// The wandering of a Guard package whose location has a radius over 0: "If it has a
    /// radius greater than 0, the actor will wander within that radius" [documented: GECK
    /// wiki, Guard Package, Guard Location]. A sandbox that only wanders, round `centre`
    /// within `radius` (over 0): no seats, idle markers, meals or beds, whatever the
    /// record's type-specific bits (they are not Sandbox switches on a Guard,
    /// `PackageDef::sandbox_flag`). Its spots are random points of the navmesh within the
    /// radius; its pauses (4 to 12 seconds at a spot) and walk are a sandbox's wander
    /// [design, #2027: the original's cadence is not measured, observer check 115].
    pub fn guard(game: &Game, actor: FormId, package: FormId, def: &PackageDef, centre: Place, radius: f32) -> Sandbox {
        let mut s = Sandbox::start(game, actor, package, def, &Goal::Near { place: centre, radius, reference: None }, centre);
        s.allowed = Allowed { eating: false, sleeping: false, conversation: false, idle_markers: false, furniture: false, wandering: true };
        s.points = true;
        s
    }

    /// Where the area is: its centre and radius (infinite for an "in cell" location), for
    /// reports and test aids.
    pub fn area(&self) -> (Place, f32) {
        (self.centre, self.radius)
    }

    /// How far a wander spot must be from where the actor stands: 64 units [our choice];
    /// for a guard's area half its radius when that is less, so that a radius of 32 or 64
    /// still has spots to go to [design, #2027].
    fn min_step(&self) -> f32 {
        if self.points {
            (self.radius * 0.5).min(64.0)
        } else {
            64.0
        }
    }

    /// How near a chosen spot counts as reached without a walk: `None` for the AI's own
    /// arrival distance (`AiConfig::arrive`); for a guard's area half its smallest step,
    /// which a small radius makes shorter [design, #2027].
    pub(crate) fn reach(&self) -> Option<f32> {
        self.points.then(|| self.min_step() * 0.5)
    }

    /// Whether `at` is off a guard's area: in another space (through a door) or outside
    /// its circle. False for every other sandbox.
    pub(crate) fn off_guard_area(&self, at: Place) -> bool {
        self.points && (at.space != self.centre.space || hdist(at.pos, self.centre.pos) > self.radius)
    }
}

#[cfg(test)]
mod tests {
    use super::clip_fits;

    #[test]
    fn a_person_does_not_play_the_protectrons_clips() {
        // The robot idle marker in front of the car at Vikki and Vance (#1660).
        let human = "Characters\\_Male\\skeleton.nif";
        assert!(!clip_fits(human, "Creatures\\Protectron\\IdleAnims\\MTSpecialIdle_Halt.kf"));
        assert!(!clip_fits("Creatures\\Protectron\\Skeleton.nif", "Characters\\_Male\\IdleAnims\\DLCAnims\\LeanTable.kf"));
    }

    #[test]
    fn a_clip_of_the_actors_own_folder_fits_whatever_the_case_and_prefix() {
        assert!(clip_fits("Characters\\_Male\\skeleton.nif", "characters\\_male\\idleanims\\talk_armscrossed.kf"));
        assert!(clip_fits("meshes\\Creatures\\Protectron\\Skeleton.nif", "Creatures/Protectron/IdleAnims/MTSpecialIdle_Activate.kf"));
    }

    #[test]
    fn what_is_not_known_stays_allowed() {
        // No skeleton read, or a path without two folders.
        assert!(clip_fits("", "Creatures\\Protectron\\IdleAnims\\MTSpecialIdle_Halt.kf"));
        assert!(clip_fits("Characters\\_Male\\skeleton.nif", "idle.kf"));
    }
}
