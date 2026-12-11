//! What of an actor's package progress a save keeps (docs/design/save-load.md §3.3, §5
//! item 4). The package itself, and whether its goal is met, are the game's and saved with
//! it (`fnv_game`); the AI starts a package again from where the actor stands after a
//! load. Two things would show as a jump back:
//!
//! - **A patrol's point.** One that does not repeat starts at its first point, so a
//!   patroller saved half-way walked back to the start [documented: GECK wiki, Patrol
//!   Package, for the start]; a repeatable one starts at the nearest point. The save keeps
//!   the point being walked to.
//! - **A sandbox's day.** Its sleep and meal times are rolled from random numbers that
//!   started again at a load, so a sandboxer could find itself due for bed at another hour
//!   on the same day. The save keeps the day's times and where the numbers stand
//!   ([`crate::sandbox::Schedule`]).
//!
//! Each is put back the first time the actor takes up the same package after the load; an
//! actor whose package changed meanwhile starts it afresh [design]. Not kept: a wait at a
//! patrol point (it waits its full time again), walks under way, furniture in use, a
//! Dialogue package's phase, errands (save-load.md §3.3: rebuilt from the packages)
//! [design].

use crate::carry::{Activity, Ai};
use crate::goal::Goal;
use crate::sandbox::{Schedule, SandboxCheckpoint};
use fnv_nav::{Place, Space};
use fnv_sim::FormId;
use serde::{Deserialize, Serialize};

/// One actor's progress with its package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub actor: FormId,
    pub package: FormId,
    /// The patrol point being walked to (an index into the package's route).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patrol_point: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Schedule>,
}

/// The stable part of a package's live goal. Unsupported script/errand/combat
/// behaviours fall back to the ordinary package reconstruction, not a guessed state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SavedGoal {
    Here,
    Near { place: Place, radius: f32, reference: Option<FormId> },
    Inside { space: Space, at: Place },
    Route(crate::goal::Route),
    Complex(Box<Goal>),
    Resolve,
}
impl SavedGoal {
    fn capture(goal: &Goal) -> Option<Self> {
        match goal {
            Goal::Here => Some(Self::Here),
            Goal::Near { place, radius, reference } if radius.is_finite() => Some(Self::Near { place: *place, radius: *radius, reference: *reference }),
            Goal::Inside { space, at } => Some(Self::Inside { space: *space, at: *at }),
            Goal::Route(route) => Some(Self::Route(route.clone())),
            g if checkpointable(g) => Some(Self::Complex(Box::new(g.clone()))),
            _ => Some(Self::Resolve),
        }
    }
    pub(crate) fn into_goal(self) -> Option<Goal> {
        Some(match self {
            Self::Here => Goal::Here,
            Self::Near { place, radius, reference } => Goal::Near { place, radius, reference },
            Self::Inside { space, at } => Goal::Inside { space, at },
            Self::Route(route) => Goal::Route(route),
            Self::Complex(goal) => *goal,
            Self::Resolve => return None,
        })
    }
}

fn checkpointable(goal: &Goal) -> bool {
    match goal {
        Goal::Missing(_) | Goal::NotCarriedOut(_) => false,
        Goal::Near { radius, .. } => radius.is_finite(),
        Goal::Talk(t) => checkpointable(&t.wait),
        Goal::Escort(e) => checkpointable(&e.to),
        Goal::Find(f) => checkpointable(&f.search),
        Goal::UseAt(u) => checkpointable(&u.at),
        Goal::Ambush(a) => checkpointable(&a.wait),
        Goal::Flee(f) => f.to.as_deref().is_none_or(checkpointable),
        _ => true,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityCheckpoint {
    pub actor: FormId,
    pub package: FormId,
    pub goal: SavedGoal,
    pub activity: Activity,
    pub destination: Option<Place>,
    pub route_at: usize,
    pub wait_until: Option<f64>,
    pub using: Option<FormId>,
    pub face_to: Option<f32>,
    pub speed: f32,
    pub sandbox: Option<SandboxCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::carry::AgentCheckpoint>,
}

impl Ai {
    pub fn activity_checkpoints(&self) -> Vec<ActivityCheckpoint> {
        let mut saved = self.restored_activity.clone();
        for (&actor, a) in &self.agents {
            let Some(package) = a.package else { continue };
            let goal = a.goal.as_ref().and_then(SavedGoal::capture);
            // A script's weapon command and in-air physics have separate
            // runtime owners; they still require their own save integration.
            if a.weapon_order.is_some() || a.walker.air.is_some() || a.activity == Activity::None || goal.is_none() {
                saved.remove(&actor);
                continue;
            }
            let destination = a.walker.trip.as_ref().map(|t| t.to).or_else(|| a.walker.follower.as_ref().and_then(|f| f.destination()));
            if a.activity == Activity::Travelling && destination.is_none() {
                saved.remove(&actor);
                continue;
            }
            saved.insert(actor, ActivityCheckpoint {
                actor, package, goal: goal.expect("checked"), activity: a.activity, destination,
                route_at: a.route_at, wait_until: a.wait_until, using: a.using,
                face_to: a.face_to, speed: a.walker.speed,
                sandbox: a.sandbox.as_ref().map(|s| s.checkpoint()),
                runtime: Some(self.checkpoint_agent(actor)),
            });
        }
        saved.into_values().collect()
    }

    pub fn restore_activities(&mut self, saved: Vec<ActivityCheckpoint>) {
        self.restored_activity = saved.into_iter().map(|p| (p.actor, p)).collect();
    }

    /// The progress of every actor that has some to keep, for a save.
    pub fn progress(&self) -> Vec<Progress> {
        // Saving again before visiting a previously saved actor must not erase
        // its pending patrol/sandbox progress. Live initialized agents take
        // precedence; actors not joined or not yet assigned a package retain it.
        let mut progress = self.restored.clone();
        for (&actor, a) in &self.agents {
            let Some(package) = a.package else { continue };
            let patrol_point = matches!(a.goal, Some(Goal::Route(_))).then_some(a.route_at);
            let sandbox = a.sandbox.as_ref().map(|s| s.schedule());
            if patrol_point.is_some() || sandbox.is_some() {
                progress.insert(actor, Progress { actor, package, patrol_point, sandbox });
            } else {
                progress.remove(&actor);
            }
        }
        progress.into_values().collect()
    }

    /// A loaded save's progress: kept until each actor takes up that package again.
    pub fn restore(&mut self, saved: Vec<Progress>) {
        self.restored = saved.into_iter().map(|p| (p.actor, p)).collect();
    }

    /// The patrol point a save had `actor` walk to on `package`'s route of `points`
    /// points, taken once. An actor on another package forgets what was kept for it.
    pub(crate) fn restored_patrol(&mut self, actor: FormId, package: FormId, points: usize) -> Option<usize> {
        let p = self.restored.get_mut(&actor)?;
        if p.package != package {
            self.restored.remove(&actor);
            return None;
        }
        let at = p.patrol_point.take().filter(|&i| i < points);
        self.forget_if_done(actor);
        at
    }

    /// The sandbox day a save kept for `actor` on `package`, taken once.
    pub(crate) fn restored_schedule(&mut self, actor: FormId, package: FormId) -> Option<Schedule> {
        let p = self.restored.get_mut(&actor)?;
        if p.package != package {
            self.restored.remove(&actor);
            return None;
        }
        let s = p.sandbox.take();
        self.forget_if_done(actor);
        s
    }

    fn forget_if_done(&mut self, actor: FormId) {
        if self.restored.get(&actor).is_some_and(|p| p.patrol_point.is_none() && p.sandbox.is_none()) {
            self.restored.remove(&actor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_activity_checkpoint_round_trips_and_survives_resave_before_join() {
        let actor = FormId(0x100);
        let package = FormId(0x200);
        let to = Place { space: Space::Interior(0x301), pos: [12.0, 34.0, 56.0] };
        let saved = ActivityCheckpoint {
            actor, package, goal: SavedGoal::Near { place: to, radius: 32.0, reference: Some(FormId(0x302)) },
            activity: Activity::There, destination: None, route_at: 0, wait_until: Some(128.0),
            using: Some(FormId(0x302)), face_to: Some(1.25), speed: 100.0, sandbox: None, runtime: None,
        };
        let json = serde_json::to_vec(&vec![saved.clone()]).unwrap();
        let mut ai = Ai::new(crate::AiConfig::default());
        ai.restore_activities(serde_json::from_slice(&json).unwrap());
        assert_eq!(ai.activity_checkpoints(), vec![saved]);
    }

    #[test]
    fn resaving_before_actor_joins_preserves_pending_patrol_progress() {
        let mut ai = Ai::new(crate::AiConfig::default());
        let actor = FormId(0x100);
        let package = FormId(0x200);
        let saved = Progress { actor, package, patrol_point: Some(3), sandbox: None };
        ai.restore(vec![saved.clone()]);
        assert_eq!(ai.progress(), vec![saved.clone()]);
        let mut reloaded = Ai::new(crate::AiConfig::default());
        reloaded.restore(ai.progress());
        assert_eq!(reloaded.restored_patrol(actor, package, 5), Some(3));
        assert!(reloaded.progress().is_empty());
    }
}
