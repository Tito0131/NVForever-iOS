//! Process levels: how much of the AI an actor gets by where it is (owner's playtest
//! 2026-10-11: Fiends near Camp McCarran were heard talking from Crimson Caravan).
//!
//! The original processes actors in levels [documented: GECK wiki (JIP)
//! GetActorsByProcessingLevel and GetActorProcessingLevel]:
//! - **High**: the actors of the loaded interior cell or of the exterior cells around
//!   (and including) the player's, uGridsToLoad (5 × 5 by default); "processed every
//!   frame";
//! - **Mid-High**: actors in exterior cells not loaded but visited recently and still
//!   in memory, "processed every ~18 seconds";
//! - **Mid-Low**: actors in interiors not visited but reached by doors from the loaded
//!   cells ("unknown at this time");
//! - **Low**: everyone else, "every ~120 seconds".
//!
//! An actor whose base has "No Low Level Processing" "does not update its AI unless it
//! is in the loaded area of the player" [documented: GECK wiki Category:NPC]; and with
//! SetSceneIsComplex "low and middle-low process levels do not update … they will not go
//! through load doors" [documented: GECK wiki SetSceneIsComplex], so outside it they do.
//!
//! Here the engine says where each actor is ([`Ai::set_level`], a [`ProcessLevel`]); the
//! AI keeps three levels [design, after the original's]:
//! - **high** (the loaded area): everything (packages, walks, sandboxes, combat states,
//!   Dialogue packages, hellos and random conversations), every update;
//! - **low**, out of the loaded area: an update now and then, in which it takes up its
//!   current package and walks on as far as the time owed since the last takes it, on
//!   the navmesh (doors as if open), as in an hour passed in the Wait menu
//!   ([`crate::Ai::pass_time`]): nothing that needs the player near: no sandbox
//!   behaviour, no combat state, no hello, no random conversation; a Dialogue package
//!   without a wait location only takes the actor towards its target, the talking waits
//!   for the high process.
//!   How often depends on where:
//!   - [`ProcessLevel::MidHigh`], cells left recently and still in the cell buffer (the
//!     engine keeps it: `uExterior Cell Buffer`, `uInterior Cell Buffer`): every
//!     [`LOW_PROCESS_SECONDS`];
//!   - [`ProcessLevel::Low`], everyone else: every [`FAR_PROCESS_SECONDS`];
//!   - [`ProcessLevel::Coming`], whatever the cell, an actor whose walk leads into the
//!     loaded area (the engine looks at the rest of its path): every frame, so it
//!     arrives when it would have walking in sight.
//!
//!   At each such update, and once in each hour of a wait, the actor's script runs its
//!   GameMode block where it is ([`Game::run_far_frame`], only for a block that tests
//!   "not in the player's cell") before the walk: a MoveTo or an
//!   EvaluatePackage there is what the update goes on from [hypothesis from the data,
//!   observer check 135: Beyond the Beef's Chauncey leaves his Must Complete patrol only
//!   through his own GameMode block, written for when the player is in another cell,
//!   issue #2445].
//!
//!   The original's Mid-Low (interiors reached by doors from the loaded cells, never
//!   visited, "unknown" rate) is [`ProcessLevel::Low`] here: the engine hands the AI
//!   the actors of those interiors with the loaded cells' own (Boone leaves his room
//!   for the dinosaur's mouth at 21:00 without the player having been in; owner
//!   2026-10-26). Actors farther away join when their cell loads, or a script moves
//!   them.
//!
//! How the original carries an actor at the Low level to the player, watched with the AI
//! observer [observed 2026-10-24: Malcolm Holmes after the first star cap,
//! `tools/capture/observe/holmes_far_travel.campaign.json` and `holmes_far_moving`,
//! docs/spec-notes/ai-observer.md §13]: he stood still between jumps once per game hour
//! (one [`FAR_PROCESS_SECONDS`] at TimeScale 30) of 9,050–10,170 units along a route, not
//! a straight line: about a walk's worth (86.8 units/s), though his package has Always
//! Run. The jump that would have taken him into the loaded area stopped short at its
//! edge (5,330 units), and from there he ran in the high process. So here:
//! - at the Low level an actor walks, whatever its package says [hypothesis: one actor
//!   seen];
//! - a low-process walk stops where it comes into the loaded area ([`Ai::set_loaded`]),
//!   dropping the rest of the time owed;
//! - a Dialogue package without a wait location goes towards its target out of the high
//!   process too, on the route planned when it set off (`Ai::talk_step_far`); one with a
//!   wait location keeps its actor there [hypothesis: Ringo stays in the gas station].
//!
//! An actor whose base has "No Low Level Processing" gets no update at all out of the
//! loaded area, not even for hours passed in the Wait menu.
//!
//! Going low ends what needs the loaded area: a random conversation it walks to or waits
//! for (the other one goes back to its package), a search. Low actors' updates are
//! spread over the interval (each starts with a share of it owed, by its FormID), so a
//! crowd leaving the loaded area is not updated in one frame.

use crate::carry::{Activity, Ai, Mover};
use crate::social::Chat;
use fnv_game::game::Game;
use fnv_nav::{NavGraph, Path, PathError, PathParams, Place, Space};
use fnv_sim::FormId;
use serde::Serialize;
use std::{cmp::Ordering, collections::{BTreeMap, BTreeSet}};

/// An actor out of the loaded area but in the cell buffer is updated this often,
/// seconds [documented: GECK wiki (JIP) GetActorProcessingLevel, Mid-High "processed
/// every ~18 seconds"].
pub const LOW_PROCESS_SECONDS: f32 = 18.0;

/// An actor neither in the loaded area nor in the cell buffer is updated this often,
/// seconds [documented: GECK wiki (JIP) GetActorProcessingLevel, Low "processed every
/// ~120 seconds"].
pub const FAR_PROCESS_SECONDS: f32 = 120.0;

/// Where an actor is, for its process level (the engine tells, [`Ai::set_level`])
/// [documented: GECK wiki (JIP) GetActorsByProcessingLevel].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
pub enum ProcessLevel {
    /// In the loaded interior, or the exterior cells loaded around the player.
    High,
    /// In a cell not loaded but "recently visited by the player and still buffered in
    /// memory".
    MidHigh,
    /// In a cell "neither currently loaded nor buffered".
    Low,
    /// Out of the loaded area but on its way into it (the rest of its path ends there):
    /// moved every frame, as in the low process (no sandbox, combat state or
    /// conversation; doors as if open), so it comes through the door when it would
    /// [design, owner's playtest list 4 item 13: Ringo, sent from the gas station to the
    /// Powder Ganger fight by RingoTravelPackage, came out only after it ended; the
    /// original's rule for actors heading to the player's area is not documented].
    Coming,
}

impl ProcessLevel {
    fn interval(self) -> f32 {
        match self {
            Self::MidHigh => LOW_PROCESS_SECONDS,
            Self::Low => FAR_PROCESS_SECONDS,
            Self::High | Self::Coming => 0.0,
        }
    }
}

/// A low-process update walks the time owed in steps this long, seconds [our choice: as
/// coarse as the walker's path following allows; Wait-menu hours use 0.25].
pub const LOW_STEP_SECONDS: f32 = 0.5;

#[derive(Clone, Copy)]
struct Deadline(f64);

impl PartialEq for Deadline {
    fn eq(&self, other: &Self) -> bool { self.cmp(other) == Ordering::Equal }
}

impl Eq for Deadline {}

impl PartialOrd for Deadline {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) }
}

impl Ord for Deadline {
    fn cmp(&self, other: &Self) -> Ordering { self.0.total_cmp(&other.0) }
}

/// Only the actors due now are touched. The clock advances on live AI updates,
/// independently of the calendar and of the explicit wait/sleep simulation.
#[derive(Default)]
pub(crate) struct LowSchedule {
    clock: f64,
    actors: BTreeMap<FormId, Option<Deadline>>,
    due: BTreeSet<(Deadline, FormId)>,
}

impl LowSchedule {
    pub(crate) fn contains(&self, actor: FormId) -> bool { self.actors.contains_key(&actor) }

    pub(crate) fn frozen(&self, actor: FormId) -> bool { self.actors.get(&actor) == Some(&None) }

    fn len(&self) -> usize { self.actors.len() }

    pub(crate) fn active(&self) -> impl Iterator<Item = FormId> + '_ {
        self.actors.iter().filter_map(|(&actor, due)| due.is_some().then_some(actor))
    }

    fn remove(&mut self, actor: FormId) {
        if let Some(Some(deadline)) = self.actors.remove(&actor) {
            self.due.remove(&(deadline, actor));
        }
    }

    fn set(&mut self, actor: FormId, interval: f32, owed: Option<f32>) {
        self.remove(actor);
        let deadline = owed.map(|owed| Deadline(self.clock + f64::from(interval) - f64::from(owed)));
        self.actors.insert(actor, deadline);
        if let Some(deadline) = deadline {
            self.due.insert((deadline, actor));
        }
    }

    fn owed(&self, actor: FormId, interval: f32) -> Option<f32> {
        let deadline = self.actors.get(&actor).copied().flatten()?;
        Some((self.clock - deadline.0 + f64::from(interval)).max(0.0) as f32)
    }

    fn advance(&mut self, dt: f32) -> Vec<FormId> {
        self.clock += f64::from(dt);
        let mut due: Vec<_> = self.due.range(..=(Deadline(self.clock), FormId(u32::MAX)))
            .map(|&(_, actor)| actor).collect();
        // Far scripts may affect other actors. Keep the old FormID order when
        // several actors become due during one update.
        due.sort_unstable();
        due
    }
}

/// A low-process catch-up can walk the same two marker legs many times in a
/// single update. Match exact endpoints and routing rules within the borrowed
/// graph. Each arrival still runs its usual scripts, topics and wait logic.
#[derive(Default)]
pub(crate) struct PatrolPaths {
    legs: Vec<PatrolLeg>,
}

struct PatrolLeg {
    from: Place,
    to: Place,
    params: PathParams,
    path: Path,
}

impl PatrolPaths {
    pub(crate) fn plan(&mut self, nav: &NavGraph, from: Place, to: Place, params: &PathParams) -> Result<(Path, bool), PathError> {
        if let Some(leg) = self.legs.iter().find(|leg| leg.from == from && leg.to == to && leg.params == *params) {
            return Ok((leg.path.clone(), true));
        }
        let path = nav.find_path(from, to, params)?;
        if self.legs.len() < 8 && matches!(path.legs.as_slice(), [leg] if
            leg.door.is_none() && leg.door_stops.is_empty() && leg.hops.is_empty())
        {
            self.legs.push(PatrolLeg { from, to, params: params.clone(), path: path.clone() });
        }
        Ok((path, false))
    }
}

/// What the process levels did, for the engine's summary.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProcessStats {
    /// Actors that left the high process, and came back to it.
    pub left: usize,
    pub came_back: usize,
    /// Low-process updates given, and the walking steps in them.
    pub low_updates: usize,
    pub low_steps: usize,
    /// The most actors in the high process at once, and out of it.
    pub most_high: usize,
    pub most_low: usize,
    /// Random conversations and searches given up because their actor left the loaded
    /// area.
    pub dropped: usize,
    /// Times an actor with "No Low Level Processing" left the loaded area (it is not
    /// updated out of it).
    pub frozen: usize,
    /// Times an actor fell to the Low level (out of the cell buffer), the low-process
    /// updates given at that level, and the most actors at it at once.
    pub fell_far: usize,
    pub far_updates: usize,
    pub most_far: usize,
    /// Times an actor out of the loaded area set off into it ([`ProcessLevel::Coming`]),
    /// and the updates given to such actors.
    pub coming: usize,
    pub coming_updates: usize,
    /// Low-process walks cut short where they came into the loaded area.
    pub reached_loaded: usize,
    /// GameMode runs of the scripts of actors out of the loaded cells
    /// ([`Game::run_far_frame`]): at their low-process updates and in each hour of a wait.
    pub far_scripts: usize,
    /// Exact patrol legs used again in one catch-up update without another search.
    pub reused_patrol_paths: usize,
}

/// The loaded area, as the engine has it ([`Ai::set_loaded`]): an interior, or the
/// exterior cells loaded around the player in one worldspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedArea {
    pub space: Space,
    /// The loaded cells (grid X, Y) of an exterior; empty for an interior.
    pub cells: std::collections::BTreeSet<(i32, i32)>,
}

impl LoadedArea {
    /// Whether a place is in the loaded area.
    pub fn holds(&self, space: Space, feet: [f32; 3]) -> bool {
        space == self.space && (matches!(space, Space::Interior(_)) || self.cells.contains(&fnv_world::cell_of(feet[0], feet[1])))
    }

    fn holds_cell(&self, cell: ProcessCell) -> bool {
        match (self.space, cell) {
            (Space::Interior(loaded), ProcessCell::Interior(cell)) => loaded == cell,
            (Space::World(loaded), ProcessCell::Exterior(world, cell)) => loaded == world && self.cells.contains(&cell),
            _ => false,
        }
    }
}

/// Exact cell membership key; the interior position is deliberately irrelevant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessCell {
    Exterior(u32, (i32, i32)),
    Interior(u32),
}

impl ProcessCell {
    pub fn at(space: Space, feet: [f32; 3]) -> Self {
        match space {
            Space::Interior(c) => Self::Interior(c),
            Space::World(w) => Self::Exterior(w, fnv_world::cell_of(feet[0], feet[1])),
        }
    }
}

use std::sync::{Arc, Weak};

/// Retain the previous exact cell result for the same immutable local area.
/// A weak reference keeps allocation identity distinct across area replacements
/// without keeping the old cell set alive.
#[derive(Default)]
pub struct LoadedCellReceipt {
    area: Weak<LoadedArea>,
    result: Option<(ProcessCell, bool)>,
}

impl LoadedCellReceipt {
    fn query(&mut self, area: &Arc<LoadedArea>, cell: ProcessCell) -> (bool, bool) {
        if self.area.as_ptr() == Arc::as_ptr(area) {
            if let Some((old, held)) = self.result.filter(|(old, _)| *old == cell) {
                debug_assert_eq!(old, cell);
                return (held, true);
            }
        } else {
            self.area = Arc::downgrade(area);
        }
        let held = area.holds_cell(cell);
        self.result = Some((cell, held));
        (held, false)
    }
}

/// Membership receipts for the engine's buffered cells. A new revision is
/// required for any mutation that may change membership (including a pending
/// carry). None means the caller cannot prove the revision and must query live.
#[derive(Default)]
pub struct BufferedCellReceipt {
    result: Option<(u64, ProcessCell, bool)>,
}

impl BufferedCellReceipt {
    pub fn query(&mut self, stamp: Option<u64>, cell: ProcessCell, live: impl FnOnce() -> bool) -> (bool, bool) {
        if let Some((revision, old, held)) = self.result {
            if stamp == Some(revision) && old == cell {
                return (held, true);
            }
        }
        let held = live();
        self.result = stamp.map(|stamp| (stamp, cell, held));
        (held, false)
    }

    pub fn invalidate(&mut self) {
        self.result = None;
    }
}

/// Result of a remaining-path query and the actual work performed on this call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncomingPathQuery {
    pub coming: bool,
    pub reused: bool,
    pub points_tested: usize,
}

/// A path and loaded area are exact immutable shared allocations; a weak
/// receipt prevents address reuse even after either allocation's data is freed.
/// Remember the last matching leg, so moving to a later leg needs no rescan.
#[derive(Default)]
pub struct IncomingPathReceipt {
    area: Weak<LoadedArea>,
    path: Weak<Path>,
    scanned_from: usize,
    last_matching: Option<usize>,
}

impl IncomingPathReceipt {
    fn query(&mut self, area: &Arc<LoadedArea>, follower: &fnv_nav::Follower) -> IncomingPathQuery {
        let path = &follower.path;
        let from = follower.leg;
        let reused = self.area.as_ptr() == Arc::as_ptr(area)
            && self.path.as_ptr() == Arc::as_ptr(path)
            && from >= self.scanned_from;
        let mut points_tested = 0;
        if !reused {
            self.area = Arc::downgrade(area);
            self.path = Arc::downgrade(path);
            self.scanned_from = from;
            // Search from the last leg backwards. The last matching leg
            // establishes the answer for every subsequent suffix; as before,
            // all points of a leg are considered, not only the next corner.
            self.last_matching = path.legs.iter().enumerate().skip(from).rev()
                .find(|(_, leg)| leg.points.iter().any(|p| {
                    points_tested += 1;
                    area.holds(leg.space, *p)
                })).map(|(index, _)| index);
        }
        IncomingPathQuery {
            coming: self.last_matching.is_some_and(|last| from <= last),
            reused,
            points_tested,
        }
    }
}

/// [`crate::Ai::update_low`]'s mover: the walker's own steps, every door open.
struct Low;

impl Mover for Low {}

impl crate::carry::Agent {
    /// Only a Follow goal can promote a nominally Low actor. Recheck the
    /// leader every tick even if this actor hasn't changed cells.
    pub fn needs_leader_check(&self) -> bool {
        matches!(self.goal.as_ref(), Some(crate::goal::Goal::Follow(_)))
    }
}

impl Ai {
    /// The engine says what is loaded, so that a low-process walk stops where it comes
    /// into the loaded area ([`Ai::low_update`]). `None`: nothing is (headless runs).
    pub fn set_loaded(&mut self, loaded: Option<LoadedArea>) {
        self.loaded = loaded.map(Arc::new);
    }

    /// The loaded area last given by [`Ai::set_loaded`].
    pub fn loaded(&self) -> Option<&LoadedArea> {
        self.loaded.as_deref()
    }

    /// Local-area membership only. Co-op guest areas are not represented here.
    pub fn loaded_cell_cached(&self, cell: ProcessCell, receipt: &mut LoadedCellReceipt) -> (bool, bool) {
        self.loaded.as_ref().map_or((false, false), |area| receipt.query(area, cell))
    }

    /// Local-area path test only. The engine must use its live path test when
    /// it also simulates independent guest areas.
    pub fn incoming_path_cached(&self, follower: &fnv_nav::Follower, receipt: &mut IncomingPathReceipt) -> IncomingPathQuery {
        self.loaded.as_ref().map_or(IncomingPathQuery { coming: false, reused: false, points_tested: 0 },
            |area| receipt.query(area, follower))
    }

    /// Whether `actor` is in the high process (an actor the AI does not look after is).
    pub fn is_high(&self, actor: FormId) -> bool {
        !self.low.contains(actor)
    }

    /// How many of the actors the AI looks after are in the high process, and out of it.
    pub fn process_counts(&self) -> (usize, usize) {
        let low = self.agents.keys().filter(|&&a| self.low.contains(a)).count();
        (self.agents.len() - low, low)
    }

    /// The process level of `actor` (an actor the AI does not look after is high).
    pub fn level(&self, actor: FormId) -> ProcessLevel {
        // Preserve the original precedence without probing sets whose result
        // cannot affect the returned level (especially already-high residents).
        if self.is_high(actor) {
            ProcessLevel::High
        } else if self.coming.contains(&actor) {
            ProcessLevel::Coming
        } else if self.far.contains(&actor) {
            ProcessLevel::Low
        } else {
            ProcessLevel::MidHigh
        }
    }

    /// An actor following another one (a Follow or Accompany package) out of the loaded
    /// area is processed at least as often as its leader, up to Mid-High [design,
    /// coordinator 2026-10-12: teleports (fast travel, MoveTo) can leave a follower
    /// beyond the cell buffer while its leader is near: Cheyenne after Sunny Smiles].
    fn with_leader(&self, actor: FormId, level: ProcessLevel) -> ProcessLevel {
        // The follower rule can only promote Low. Other levels cannot
        // change, so avoid the actor/leader lookups entirely for them.
        if level != ProcessLevel::Low {
            return level;
        }
        let Some(leader) = self.leader_of(actor) else { return level };
        match self.level(leader) {
            ProcessLevel::High | ProcessLevel::MidHigh | ProcessLevel::Coming => ProcessLevel::MidHigh,
            ProcessLevel::Low => level,
        }
    }

    /// The one `actor` follows on a Follow or Accompany package, when the AI looks
    /// after it.
    fn leader_of(&self, actor: FormId) -> Option<FormId> {
        match self.agents.get(&actor).and_then(|a| a.goal.as_ref()) {
            Some(crate::goal::Goal::Follow(f)) if self.agents.contains_key(&f.target) => Some(f.target),
            _ => None,
        }
    }

    /// Whether `actor` follows one in the loaded area or coming into it: out of the
    /// loaded area such a follower comes in frame by frame ([`ProcessLevel::Coming`]) from
    /// beyond the cell buffer too, not in the far walk's jumps at a walk [design: as
    /// [`Ai::with_leader`]; smoke sunny-wells on main 8ec4062d: Cheyenne, beyond the
    /// buffer in the saloon, took about 20 game minutes to come out after Sunny Smiles,
    /// who had gone on to the wells].
    pub fn follows_near_leader(&self, actor: FormId) -> bool {
        self.leader_of(actor).is_some_and(|l| matches!(self.level(l), ProcessLevel::High | ProcessLevel::Coming))
    }

    /// How many of the actors the AI looks after are at the Low level.
    pub fn far_count(&self) -> usize {
        self.far.iter().filter(|a| self.agents.contains_key(a)).count()
    }

    /// Put `actor` at `level`. Returns whether its level changed. Between the two
    /// levels out of the loaded area only the rate changes, and the share of its
    /// interval it is owed.
    pub fn set_level(&mut self, game: &Game, actor: FormId, level: ProcessLevel) -> bool {
        let level = self.with_leader(actor, level);
        if !self.agents.contains_key(&actor) || level == self.level(actor) {
            return false;
        }
        self.set_high(game, actor, level == ProcessLevel::High);
        if level == ProcessLevel::High {
            return true;
        }
        let old_level = self.level(actor);
        let owed = self.low.owed(actor, old_level.interval());
        let was_far = self.far.contains(&actor);
        if level == ProcessLevel::Coming {
            self.coming.insert(actor);
            self.process_stats.coming += 1;
        } else {
            self.coming.remove(&actor);
        }
        if level == ProcessLevel::Low {
            self.far.insert(actor);
            self.process_stats.fell_far += 1;
        } else {
            self.far.remove(&actor);
        }
        // The share of its interval owed stays (updates stay spread over the interval).
        let rate = match (was_far, level) {
            (false, ProcessLevel::Low) => FAR_PROCESS_SECONDS / LOW_PROCESS_SECONDS,
            (true, ProcessLevel::MidHigh) => LOW_PROCESS_SECONDS / FAR_PROCESS_SECONDS,
            _ => 1.0,
        };
        // A walk coming into view moves in real time without catching up its old debt.
        let owed = owed.map(|owed| if level == ProcessLevel::Coming { 0.0 } else { owed * rate });
        self.low.set(actor, level.interval(), owed);
        true
    }

    /// Put `actor` in the high process (it is in the loaded area) or out of it (at the
    /// Mid-High level unless [`Ai::set_level`] puts it lower). Returns whether it went
    /// in or out.
    pub fn set_high(&mut self, game: &Game, actor: FormId, high: bool) -> bool {
        if !self.agents.contains_key(&actor) || high == self.is_high(actor) {
            return false;
        }
        if high {
            self.low.remove(actor);
            self.far.remove(&actor);
            self.coming.remove(&actor);
            self.high.insert(actor);
            self.process_stats.came_back += 1;
            return true;
        }
        // Spread over the interval [design]: a share of it is owed already. "No Low Level
        // Processing": no update at all.
        let share = (actor.0.wrapping_mul(0x9E37_79B9) >> 8) as f32 / (1u32 << 24) as f32;
        let owed = (!game.no_low_level_processing(actor)).then_some(share * LOW_PROCESS_SECONDS);
        self.process_stats.frozen += usize::from(owed.is_none());
        self.high.remove(&actor);
        self.low.set(actor, LOW_PROCESS_SECONDS, owed);
        self.process_stats.left += 1;
        self.leave_loaded_area(actor);
        true
    }

    pub(crate) fn process_owed(&self, actor: FormId) -> Option<f32> {
        self.low.owed(actor, self.level(actor).interval())
    }

    pub(crate) fn restore_process(&mut self, actor: FormId, level: ProcessLevel, owed: Option<f32>) {
        self.low.remove(actor);
        self.far.remove(&actor);
        self.coming.remove(&actor);
        if level == ProcessLevel::High {
            self.high.insert(actor);
        } else {
            self.high.remove(&actor);
            self.low.set(actor, level.interval(), owed);
        }
        if level == ProcessLevel::Low {
            self.far.insert(actor);
        } else if level == ProcessLevel::Coming {
            self.coming.insert(actor);
        }
    }

    pub(crate) fn hold_process_after_script_move(&mut self, actor: FormId) {
        let level = self.level(actor);
        if matches!(level, ProcessLevel::MidHigh | ProcessLevel::Low) {
            let every = level.interval();
            if let Some(owed) = self.low.owed(actor, every) {
                let cap = (every - crate::arrive::SCRIPT_MOVE_HOLD as f32).max(0.0);
                self.low.set(actor, every, Some(owed.min(cap)));
            }
        }
    }

    /// What needs the loaded area ends: a random conversation (the partner, or the
    /// starter walking up to it, goes back to its package at its next update), a search.
    fn leave_loaded_area(&mut self, actor: FormId) {
        let Some(a) = self.agents.get_mut(&actor) else { return };
        let chat = a.chat.take();
        let search = a.search.take();
        if search.is_some() && a.activity == Activity::Travelling {
            a.walker.follower = None;
            a.activity = Activity::None;
            // Its package is taken up afresh at its next update.
            a.package = None;
        }
        let partner = match chat {
            Some(Chat::Going { partner, .. }) => {
                if a.activity == Activity::Travelling {
                    a.walker.follower = None;
                    a.activity = Activity::None;
                    a.package = None;
                }
                Some(partner)
            }
            Some(Chat::Waiting { starter }) => Some(starter),
            Some(Chat::Talking { with }) => Some(with),
            None => None,
        };
        // The other one: a starter walking to it gives up when it finds nobody waiting
        // (`crate::social`); a partner waiting for it stops waiting.
        if let Some(p) = partner.and_then(|p| self.agents.get_mut(&p)) {
            if matches!(p.chat, Some(Chat::Waiting { starter }) if starter == actor) {
                p.chat = None;
            }
        }
        if chat.is_some() || search.is_some() {
            self.process_stats.dropped += 1;
        }
    }

    /// The low-process updates due after `dt` more seconds ([`Ai::update_moved`] calls
    /// this after the high-process update).
    pub(crate) fn update_low(&mut self, game: &mut Game, nav: &NavGraph, dt: f32) {
        let low = self.low.len();
        self.process_stats.most_high = self.process_stats.most_high.max(self.agents.len().saturating_sub(low));
        self.process_stats.most_low = self.process_stats.most_low.max(low);
        self.process_stats.most_far = self.process_stats.most_far.max(self.far.len());
        let due = self.low.advance(dt);
        // Reset the whole batch before scripts can relocate or otherwise affect
        // another actor that is also due this frame.
        let mut updates = Vec::with_capacity(due.len());
        for actor in due {
            let interval = self.level(actor).interval();
            let owed = self.low.owed(actor, interval).expect("scheduled actor has a deadline");
            self.low.set(actor, interval, Some(0.0));
            updates.push((actor, owed));
        }
        for (actor, owed) in updates {
            self.process_stats.far_updates += usize::from(self.far.contains(&actor));
            self.process_stats.coming_updates += usize::from(self.coming.contains(&actor));
            self.low_update(game, nav, actor, owed);
        }
    }

    /// One low-process update of `actor` for `seconds` (module notes).
    fn low_update(&mut self, game: &mut Game, nav: &NavGraph, actor: FormId, seconds: f32) {
        self.process_stats.low_updates += 1;
        // Its script runs where it is, before it takes up its package: a MoveTo or an
        // EvaluatePackage there is what this update goes on from (`Game::run_far_frame`).
        self.process_stats.far_scripts += usize::from(game.run_far_frame(actor));
        // Put somewhere by it (MoveTo): it goes on from there now, and the engine still
        // hears of the move (`Ai::moved_by_scripts`).
        if game.teleported.contains(&actor) && self.agents.contains_key(&actor) {
            self.relocate(game, actor);
        }
        if !self.agents.contains_key(&actor) {
            return;
        }
        // Re-check the actor's package before walking a whole low-process interval so a
        // quest flag or schedule change that happened since the last periodic choice takes
        // effect before path planning (issue #3041) [design].
        if game.runs_packages() && game.present(actor) && !game.extra.get(&actor).is_some_and(|e| e.dead) && !game.ai_off(actor) {
            game.update_package(actor);
        }
        let mut left = seconds;
        let package = self.agents.get(&actor).and_then(|a| a.package);
        let far = self.far.contains(&actor);
        let walk = self.calm_speeds(actor).walk;
        if seconds > LOW_STEP_SECONDS {
            self.catchup_patrol_paths = Some(PatrolPaths::default());
        }
        while left > 0.0 {
            let step = LOW_STEP_SECONDS.min(left);
            // At the Low level it goes at a walk, also when its package runs (module notes).
            let kept = self.agents.get_mut(&actor).filter(|_| far).map(|a| {
                let kept = a.walker.speed;
                a.walker.speed = kept.min(walk);
                (kept, a.walker.speed)
            });
            self.step_actor(game, nav, actor, step, &mut Low, true);
            self.process_stats.low_steps += 1;
            left -= step;
            let Some(a) = self.agents.get_mut(&actor) else { break };
            // A speed the step set (a new walk) is the one kept.
            if let Some((kept, capped)) = kept {
                if a.walker.speed == capped {
                    a.walker.speed = kept;
                }
            }
            if a.activity != Activity::Travelling {
                break;
            }
            // Into the loaded area: the rest of the time owed is dropped, and the engine
            // puts it in the high process from there (module notes).
            if self.loaded.as_ref().is_some_and(|l| l.holds(a.walker.space, a.walker.feet)) {
                self.process_stats.reached_loaded += 1;
                break;
            }
            // A walk just begun (a new package) waits for the next update with the rest of
            // the time owed, so the engine can see where it leads first: into the loaded
            // area, it is walked frame by frame ([`ProcessLevel::Coming`]) [design, owner's
            // playtest list 4 item 13: Ringo's whole trip out of the gas station was walked
            // in one update].
            if a.package != package {
                let interval = self.level(actor).interval();
                if let Some(owed) = self.low.owed(actor, interval) {
                    self.low.set(actor, interval, Some(owed + left));
                }
                break;
            }
        }
        self.catchup_patrol_paths = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(legs: &[(Space, Vec<[f32; 3]>)]) -> fnv_nav::Follower {
        fnv_nav::Follower::new(Path {
            legs: legs.iter().map(|(space, points)| fnv_nav::Leg {
                space: *space, points: points.clone(), corridor: Vec::new(), door: None,
                door_stops: Vec::new(), hops: Vec::new(),
            }).collect(),
            length: 0.0, expanded: 0, start_snap: 0.0, goal_snap: 0.0,
        })
    }

    #[test]
    fn retained_local_cells_match_live_membership_across_area_and_cell_changes() {
        let mut receipt = LoadedCellReceipt::default();
        let area = Arc::new(LoadedArea { space: Space::World(7), cells: [(0, 0), (-1, 0)].into() });
        for (space, pos, hit) in [
            (Space::World(7), [0.0, 0.0, 0.0], false),
            (Space::World(7), [4095.9, 0.0, 200.0], true),
            (Space::World(7), [-0.1, 0.0, 0.0], false),
            (Space::World(8), [-0.1, 0.0, 0.0], false),
            (Space::Interior(7), [0.0, 0.0, 0.0], false),
        ] {
            assert_eq!(receipt.query(&area, ProcessCell::at(space, pos)), (area.holds(space, pos), hit));
        }
        let changed = Arc::new(LoadedArea { space: Space::Interior(7), cells: Default::default() });
        assert_eq!(receipt.query(&changed, ProcessCell::Interior(7)), (true, false));
        assert_eq!(receipt.query(&changed, ProcessCell::at(Space::Interior(7), [20000.0; 3])), (true, true));
        // Same numeric world/cell ID and an empty exterior are not the interior.
        let other = Arc::new(LoadedArea { space: Space::World(7), cells: Default::default() });
        assert_eq!(receipt.query(&other, ProcessCell::Interior(7)), (false, false));
    }

    #[test]
    fn retained_path_suffix_matches_live_scan_and_invalidates_on_route_or_area_change() {
        let local = Arc::new(LoadedArea { space: Space::World(7), cells: [(0, 0)].into() });
        let other = Arc::new(LoadedArea { space: Space::Interior(9), cells: Default::default() });
        let mut follower = route(&[
            (Space::World(8), vec![[0.0; 3]]),
            (Space::World(7), vec![[9000.0, 0.0, 0.0], [10.0, 10.0, 0.0]]),
            (Space::Interior(9), vec![[0.0; 3]]),
        ]);
        let reference = |f: &fnv_nav::Follower, a: &LoadedArea| f.path.legs.iter()
            .skip(f.leg).any(|l| l.points.iter().any(|p| a.holds(l.space, *p)));
        let mut receipt = IncomingPathReceipt::default();
        for (leg, reused) in [(0, false), (0, true), (1, true), (2, true), (3, true)] {
            follower.leg = leg;
            let q = receipt.query(&local, &follower);
            assert_eq!(q.coming, reference(&follower, &local));
            assert_eq!(q.reused, reused);
            if reused { assert_eq!(q.points_tested, 0); }
        }
        // A copy-on-write mutation must detach the old weak receipt even
        // when the path's leg count and progress are unchanged.
        follower.leg = 1;
        Arc::make_mut(&mut follower.path).legs[1].points[1] = [9000.0, 0.0, 0.0];
        let q = receipt.query(&local, &follower);
        assert!(!q.reused && !q.coming);
        assert_eq!(q.coming, reference(&follower, &local));
        assert!(receipt.query(&other, &follower).coming);
        // Earlier suffix than was scanned must be reconsidered, including
        // empty legs and an out-of-range progress index.
        follower.leg = 0;
        let q = receipt.query(&other, &follower);
        assert!(!q.reused && q.coming);
        let replacement = route(&[(Space::Interior(9), Vec::new())]);
        assert!(!receipt.query(&other, &replacement).coming);
        // Arc's Serialize retains the same Path payload in a Follower.
        assert_eq!(serde_json::to_value(&follower).unwrap()["path"], serde_json::to_value(follower.path.as_ref()).unwrap());
    }

    #[test]
    fn unchanged_long_path_performs_no_more_point_tests() {
        let local = Arc::new(LoadedArea { space: Space::World(7), cells: [(0, 0)].into() });
        let path = route(&[(Space::World(7), vec![[16384.0, 0.0, 0.0]; 256])]);
        let mut receipt = IncomingPathReceipt::default();
        let initial = receipt.query(&local, &path);
        assert_eq!((initial.coming, initial.points_tested), (false, 256));
        for _ in 0..600 {
            let q = receipt.query(&local, &path);
            assert_eq!((q.coming, q.reused, q.points_tested), (false, true, 0));
        }
    }

    #[test]
    fn buffered_receipt_requires_exact_cell_and_live_revision() {
        let mut receipt = BufferedCellReceipt::default();
        let a = ProcessCell::Exterior(1, (0, 0));
        let b = ProcessCell::Interior(1);
        assert_eq!(receipt.query(Some(0), a, || false), (false, false));
        assert_eq!(receipt.query(Some(0), a, || panic!("stable cell must not query")), (false, true));
        assert_eq!(receipt.query(Some(1), a, || true), (true, false));
        assert_eq!(receipt.query(Some(1), b, || false), (false, false));
        assert_eq!(receipt.query(None, b, || true), (true, false));
        assert_eq!(receipt.query(None, b, || false), (false, false));
        receipt.invalidate();
        assert_eq!(receipt.query(Some(1), a, || true), (true, false));
    }

    #[test]
    fn restored_debt_and_level_changes_keep_the_deadlines_in_order() {
        let (regional, distant, frozen) = (FormId(2), FormId(1), FormId(3));
        let mut schedule = LowSchedule::default();
        schedule.set(regional, LOW_PROCESS_SECONDS, Some(16.0));
        schedule.set(distant, FAR_PROCESS_SECONDS, Some(119.0));
        schedule.set(frozen, FAR_PROCESS_SECONDS, None);
        assert!(schedule.advance(0.5).is_empty());
        assert_eq!(schedule.owed(regional, LOW_PROCESS_SECONDS), Some(16.5));
        assert_eq!(schedule.advance(1.5), [distant, regional]);

        let owed = schedule.owed(distant, FAR_PROCESS_SECONDS);
        schedule.remove(distant);
        schedule.set(regional, LOW_PROCESS_SECONDS, Some(0.0));
        assert!(schedule.advance(0.0).is_empty());
        schedule.set(distant, 0.0, Some(0.0));
        assert_eq!(schedule.advance(0.25), [distant]);
        assert_eq!(schedule.owed(distant, 0.0), Some(0.25));
        assert!(schedule.frozen(frozen));
        assert_eq!(owed, Some(121.0));
    }

    #[test]
    fn patrol_paths_are_reused_only_for_the_same_feet_destination_and_rules() {
        let space = Space::Interior(1);
        let mesh = fnv_nav::NavMeshRecord {
            form_id: 1,
            vertices: vec![[0.0, 0.0, 0.0], [200.0, 0.0, 0.0], [0.0, 200.0, 0.0]],
            triangles: vec![fnv_nav::Triangle { v: [0, 1, 2], edges: [-1; 3], flags: 0, cover: 0 }],
            ..Default::default()
        };
        let nav = NavGraph::assemble(&[(&mesh, Some(1), Some(space))]);
        let from = Place { space, pos: [40.0, 40.0, 0.0] };
        let to = Place { space, pos: [80.0, 40.0, 0.0] };
        let params = PathParams::default();
        let mut paths = PatrolPaths::default();
        let actual = nav.find_path(from, to, &params).unwrap();
        assert_eq!(paths.plan(&nav, from, to, &params).unwrap(), (actual.clone(), false));
        assert_eq!(paths.plan(&nav, from, to, &params).unwrap(), (actual, true));
        assert!(!paths.plan(&nav, to, from, &params).unwrap().1);
        let wider = PathParams { radius: 26.0, ..params };
        assert!(!paths.plan(&nav, from, to, &wider).unwrap().1);
    }
}
