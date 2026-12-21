//! NPCs at scripted doors (docs/spec-notes/doors.md §5): an actor the AI walks through
//! a door whose script has an OnActivate block runs that block first, with itself as the
//! action reference, and goes through only if the block activates the door for it.
//!
//! - **The block runs for NPCs.** The original fires the activation event for NPCs that
//!   open doors, in unloaded cells too [observed: xNVSE OnActivate events naming NPCs at
//!   HVLevel1To2Door and vCCHQDoor, script-function-coverage.md §3.3]; the shipped door
//!   scripts are written for it: of the 214 scripted doors in the ten masters, 111 have
//!   a block that activates the door for whoever is not the player and VHDExteriorLadder
//!   moves an NPC to the ladder's linked marker itself [observed: the door survey,
//!   doors.md §5.1]; the GECK
//!   wiki's own IsActionRef example refuses the player and calls `Activate` for anyone
//!   else [documented: GECK wiki IsActionRef].
//! - **The extender hears every attempt, before the block.** Its OnActivate event
//!   (target the door, action reference the actor) "Runs BEFORE the OnActivate block
//!   occurs. Runs even if activation will be prevented" [documented: GECK wiki NVSE Event
//!   Handling, OnActivate row]; so it is dispatched as the actor is asked, whether the
//!   door has a block or not, is destroyed, refuses the actor or has a block for the
//!   player only (#2123). HVLevel1To2Door and vCCHQDoor, where the original's events
//!   named NPCs, are among the scripted doors with no OnActivate block [observed: the
//!   door survey, doors.md §5.1, read with script-function-coverage.md §3.3]. Heard once
//!   per crossing: the AI asks the door every step while the actor comes up to it and
//!   tells [`Game::npc_door_left`] on the step that goes through the door, or when the
//!   crossing is called off (the way changed or ended, another package), so its next crossing
//!   is heard again, kept answer or not; [`ASKED_SECONDS`] after it was heard a crossing
//!   the AI never closed counts as a new one. A block's `Activate` of the door for the
//!   actor is that same activation, not heard again; an extender handler is no part of
//!   the block, so its own `Activate` of the door is heard and does not let the actor
//!   through [design]. Whether the original fires it at doors with no script at all is
//!   not known [hypothesis: as at those two, whose scripts have no block; observer
//!   check 117].
//! - **The block decides.** An OnActivate block runs instead of the default activation;
//!   the door opens only when the block calls `Activate` [documented: GECK wiki Activate,
//!   "The OnActivate block of the object will be run instead of the default
//!   activation"]. That this holds for an NPC's walk through the door as for the player's
//!   hand is a [hypothesis]: no capture saw an NPC held at a door.
//! - **A load door lets it through anyway.** A teleport door (REFR XTEL) whose block
//!   activates nothing for an NPC still takes it to the other side; the block has run for
//!   its other doings. The packages say so: in FalloutNV.esm about 420 actor/package
//!   pairs walk through the Strip gates (VStripGate: the securitrons' gate posts and
//!   patrols, the NCR MPs' patrols, the Omerta thugs' VMS33ThugLeavePackage) and 15
//!   through Gomorrah's elevator doors (Nero's and Big Sal's ways between their rooms and
//!   the casino) [observed: `fnvtool ai reach`, `routes_through_door`], though their
//!   blocks call `Activate` for the player only [observed: the door survey]; refused,
//!   those packages would all be out of reach [hypothesis: the original moves an NPC
//!   through a load door its package goes through; refused through #729, 2026-10-25,
//!   until the owner's playtest].
//! - **A refused door** (one that opens in place) is closed to that actor's paths for [`REFUSED_SECONDS`], as a
//!   locked door without its key is (`fnv_nav::PathParams::refused_doors`); its package
//!   is taken up afresh and finds another way or is set aside as out of reach [design].
//! - **A block for the player only** (`Begin OnActivate player`, 12 of the scripted
//!   doors, IndDoorSmAnim01 among them) does not run for an NPC, so it cannot take its
//!   activation over: the NPC goes through as through a door without a script
//!   [hypothesis].
//! - **When it is asked**: once as the actor comes within reach of the door, then not
//!   again for [`ASKED_SECONDS`] (the walk through takes a few frames) [design]. The
//!   block's `Activate` lets the actor through without the default action: the AI moves
//!   it and opens the door, as for a door without a script. The door's activate children
//!   go off as on a default activation (`crate::traps`).
//!
//! Not saved [design: the answers last seconds; after a load the doors are asked again].

use crate::game::{event, Game};
use crate::trace::EventKind;
use fnv_script::vm::Value;
use fnv_sim::FormId;

/// How long a door's refusal keeps it out of the actor's paths: one game hour at the
/// default TimeScale of 30, game time seconds [design: the package retry's hour,
/// `fnv_ai::AiConfig::retry_hours`].
pub const REFUSED_SECONDS: f64 = 120.0;

/// How long a door that let an actor through is not asked again for it, game seconds
/// [design].
pub const ASKED_SECONDS: f64 = 10.0;

/// What a door said to an actor walking through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorAnswer {
    /// Its script has no OnActivate block (or it has no script): the actor goes through.
    NoBlock,
    /// The block activated the door for the actor.
    Let,
    /// The block ran and did not activate the door.
    Refused,
    /// The block ran and did not activate the door, but it is a load door: the actor goes
    /// through all the same (module notes).
    LoadDoor,
}

/// A door's last answer to one actor and until when it stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gate {
    pub answer: DoorAnswer,
    pub until: f64,
}

/// The block being run for an NPC at a door: who, which door, and whether the block
/// activated it ([`Game::npc_door_activated`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoorRun {
    pub actor: FormId,
    pub door: FormId,
    pub let_through: bool,
}

impl Game<'_> {
    /// Whether `door`'s script has an OnActivate block.
    pub fn door_has_activate_block(&self, door: FormId) -> bool {
        self.ref_script(door).and_then(|s| self.data.script(s)).is_some_and(|u| u.has_block(event::ON_ACTIVATE))
    }

    /// A physical door which is already open is passable without activating it
    /// again. Never apply this to teleport doors or a locked door.
    fn physical_door_open(&self, door: FormId) -> bool {
        self.world.placed.get(door).is_some_and(|p| p.teleport.is_none())
            && crate::functions::base_of(self, door).is_some_and(|b| self.data.sig(b).as_ref() == Some(b"DOOR"))
            && self.world.lock_status(door).ok() == Some(0)
            && self.world.peek(door).map_or_else(
                || self.world.check_default_open(door).unwrap_or(false),
                |state| state.open)
    }

    /// `actor` (an NPC the AI walks) is about to go through `door`: unless it was asked
    /// lately, the extender hears the activation and the door's OnActivate block runs for
    /// it; say whether it may go through.
    pub fn npc_door(&mut self, actor: FormId, door: FormId) -> DoorAnswer {
        // Traversing an open physical door is not a new activation: otherwise
        // a toggle script closes it on the NPC or player behind them.
        if self.physical_door_open(door) {
            self.door_gates.remove(&(actor, door));
            return DoorAnswer::Let;
        }
        // The extender hears the crossing first, block or none, refused or not, answer
        // kept or not (module notes), before the block's run is set up [design, #2123].
        self.hear_npc_door(actor, door);
        if let Some(g) = self.door_gates.get(&(actor, door)).filter(|g| self.time < g.until) {
            return g.answer;
        }
        if !self.door_has_activate_block(door) || self.activation_refused(door) {
            return DoorAnswer::NoBlock;
        }
        let outer = self.npc_door_run.replace(DoorRun { actor, door, let_through: false });
        let ran = self.ref_event(door, event::ON_ACTIVATE, Some(Value::Ref(actor.0)), Some(actor));
        let run = std::mem::replace(&mut self.npc_door_run, outer).expect("set above");
        // SetOpenState is also a valid way for an OnActivate block to allow
        // passage; the block need not call Activate again.
        let (answer, keep) = match (ran, run.let_through || self.physical_door_open(door)) {
            // `Begin OnActivate player`: the block is not for this actor.
            (false, _) => (DoorAnswer::NoBlock, ASKED_SECONDS),
            (true, true) => (DoorAnswer::Let, ASKED_SECONDS),
            (true, false) if self.world.placed.get(door).is_some_and(|p| p.teleport.is_some()) => (DoorAnswer::LoadDoor, ASKED_SECONDS),
            (true, false) => (DoorAnswer::Refused, REFUSED_SECONDS),
        };
        let base = crate::functions::base_of(self, door).map(|b| self.data.name(b)).unwrap_or_default();
        tracing::info!("npc doors: {} at door {door} ({base}): {answer:?}", self.data.name(actor));
        self.door_gates.insert((actor, door), Gate { answer, until: self.time + keep });
        answer
    }

    /// The extender's OnActivate for `actor` at `door`, unless this crossing was heard
    /// already: until [`Game::npc_door_left`], or [`ASKED_SECONDS`] as a safety net. Kept
    /// apart from the answers ([`Game::door_gates`], which a door without a block does
    /// not get); expired crossings are dropped here [design, #2123].
    fn hear_npc_door(&mut self, actor: FormId, door: FormId) {
        let now = self.time;
        if self.door_heard.get(&(actor, door)).is_some_and(|&until| now < until) {
            return;
        }
        self.door_heard.retain(|_, until| now < *until);
        self.door_heard.insert((actor, door), now + ASKED_SECONDS);
        self.activation_heard(actor, door);
    }

    /// `actor`'s crossing of `door` is over: the AI found the door no longer the next of
    /// its way (gone through, or the way changed or ended). A later walk through it is a
    /// new crossing, heard again; the door's kept answer is untouched [design, #2123].
    pub fn npc_door_left(&mut self, actor: FormId, door: FormId) {
        self.door_heard.remove(&(actor, door));
    }

    /// Whether [`Game::npc_door`] is running `target`'s block for `actor`.
    pub(crate) fn in_npc_door_run(&self, actor: FormId, target: FormId) -> bool {
        self.npc_door_run.is_some_and(|r| r.actor == actor && r.door == target)
    }

    /// Inside [`Game::npc_door`]'s block run: the block's `Activate` of the door for the
    /// actor walking through. It lets the actor through (the AI moves it and opens the
    /// door, so no default action here) and sets off the door's activate children.
    /// Whether this was that activation.
    pub(crate) fn npc_door_activated(&mut self, actor: FormId, target: FormId) -> bool {
        let Some(run) = self.npc_door_run.as_mut().filter(|r| r.actor == actor && r.door == target) else { return false };
        run.let_through = true;
        self.emit(EventKind::Activated { reference: target, by: actor, outcome: None });
        self.set_off_children(target);
        true
    }

    /// The doors that refused `actor` and still stand refused: kept out of its paths.
    pub fn refused_doors(&self, actor: FormId) -> Vec<u32> {
        self.door_gates
            .iter()
            .filter(|((a, door), g)| *a == actor && g.answer == DoorAnswer::Refused
                && self.time < g.until && !self.physical_door_open(*door))
            .map(|((_, d), _)| d.0)
            .collect()
    }
}
