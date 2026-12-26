//! Exact all-length optimization, including strict full-quality queries.
//! Each pass keeps a limited number of labels per length. The last pass is one that did not
//! drop any label that could improve the result.
mod beam;
mod bound;
mod expand;
mod layers;
mod policy;
mod progress;
mod quality_bound;

#[cfg(test)]
use std::cmp::Reverse;

use raphael_sim::*;
use rayon::prelude::*;

#[cfg(test)]
use crate::{
    AtomicFlag, SolverSettings,
    actions::{FULL_SEARCH_ACTIONS, use_action_combo},
};
use crate::{
    SolverException,
    actions::ActionCombo,
    tropical::{
        Candidate, CheckedSettings, CraftSettings, Query, Score, Statistics, best_quality,
        label_list::append,
        layer::{EffectsKey, Pending, PendingLabel, PrunedLayer, QueuedLayer},
        skyline::{self, Skyline},
        trace::{Entry, Recorded, Trace},
    },
    utils::ScopedTimer,
};
use beam::{Beam, Pass};
pub(super) use bound::{ColumnWidth, PlannedBound};
use layers::into_sources;
use progress::Breakpoints;
use quality_bound::Ceiling;
pub(super) use quality_bound::PooledQualityBound;

/// A search holds millions of labels. The fields of the state are stored directly, because
/// `SimulationState` ends in padding that would make a label 40 bytes.
#[derive(Clone, Copy)]
struct Label {
    effects: Effects,
    parent: u32,
    cp: u16,
    durability: u16,
    progress: u16,
    quality: u16,
    unreliable_quality: u16,
    duration: u16,
    upper: u16,
    /// `None` for the initial state, which has no parent.
    action: Option<ActionCombo>,
}

/// The fields of a `Label` with the state as one value.
struct LabelFields {
    state: SimulationState,
    duration: u16,
    upper: u16,
    parent: u32,
    action: Option<ActionCombo>,
}

const _: () = assert!(size_of::<Label>() == 32);

// The allocation bounds in the depth proof use these lower bounds on stride.
const _: () = assert!(size_of::<Label>() >= 24);
const _: () = assert!(size_of::<Entry>() >= 1);

impl PendingLabel for Label {
    fn state(&self) -> SimulationState {
        SimulationState {
            cp: self.cp,
            durability: self.durability,
            progress: self.progress,
            quality: self.quality,
            unreliable_quality: self.unreliable_quality,
            effects: self.effects,
        }
    }

    fn action(&self) -> Option<ActionCombo> {
        self.action
    }

    type Rule = Ceiling;

    fn prune(labels: &mut Vec<Self>, _depth: u16, ceiling: Ceiling) {
        prune(labels, ceiling);
    }
}

impl From<LabelFields> for Label {
    fn from(fields: LabelFields) -> Self {
        let LabelFields {
            state,
            duration,
            upper,
            parent,
            action,
        } = fields;
        let SimulationState {
            cp,
            durability,
            progress,
            quality,
            unreliable_quality,
            effects,
        } = state;
        Self {
            effects,
            parent,
            cp,
            durability,
            progress,
            quality,
            unreliable_quality,
            duration,
            upper,
            action,
        }
    }
}

impl Label {
    fn entry(&self) -> Entry {
        self.action.map(|action| (self.parent, action))
    }

    fn key(&self) -> (EffectsKey, u16) {
        (EffectsKey::new(self.effects), self.progress)
    }
}

// Removing covered labels is exact at a fixed depth. Higher durability may
// upgrade an underfunded last Groundwork but cannot shorten a live prefix.
impl Skyline for Label {
    type Context = Ceiling;

    fn same_run(self, other: Self) -> bool {
        self.key() == other.key()
    }

    // The final quality of any suffix is min(quality + b, best_quality + a), where
    // a and b depend only on the suffix. Compare both, and require both to be
    // greater before a longer duration is allowed.
    fn covers(self, r: Self, ceiling: Ceiling) -> bool {
        let a = self.state();
        let b = r.state();
        a.cp >= b.cp
            && a.durability >= b.durability
            && a.quality >= b.quality
            && best_quality(a) >= best_quality(b)
            && (self.duration <= r.duration
                || ceiling.below_cap()
                    && a.quality > b.quality
                    && best_quality(a) > best_quality(b))
    }
}

// The closure makes formal verification easier than a method path does.
#[expect(clippy::redundant_closure_for_method_calls)]
fn order_labels(v: &mut [Label]) {
    v.par_sort_unstable_by_key(|label| label.key());
}

fn prune(v: &mut Vec<Label>, ceiling: Ceiling) {
    order_labels(v);
    let used = skyline::remove_covered(v, ceiling);
    v.truncate(used);
}

#[cfg(test)]
type Rank = (u16, Reverse<u16>, Reverse<u16>, u16);

#[cfg(test)]
impl Score {
    fn rank(self, target: u16) -> Rank {
        (
            self.quality.min(target),
            Reverse(self.steps),
            Reverse(self.duration),
            self.quality,
        )
    }
}

/// Start from the original state, even if Horizon has already built the bound.
pub(super) struct ContourSolver<'a> {
    query: &'a Query<'a>,
    quality_bound: &'a PooledQualityBound,
}

impl<'a> ContourSolver<'a> {
    fn new(query: &'a Query<'a>, stats: &mut Statistics) -> Result<Self, SolverException> {
        Ok(Self {
            query,
            quality_bound: query.quality_bound(stats)?,
        })
    }

    pub(super) fn solve(
        query: &'a Query<'a>,
        stats: &mut Statistics,
    ) -> Result<Candidate, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Contour");
        let solver = Self::new(query, stats)?;
        let best = solver.search(stats)?;
        if query.stop().is_set() {
            return Err(SolverException::Interrupted);
        }
        best.ok_or(SolverException::NoSolution)
    }

    /// Repeat the pass with a larger width until it is a proof.
    fn search(&self, stats: &mut Statistics) -> Result<Option<Candidate>, SolverException> {
        let settings = self.query.settings();
        let breakpoints = Breakpoints::new(*settings);
        // A narrow pass finds a good macro, which excludes labels of the next pass. If full
        // quality is required then the first macro that a pass finds is already the shortest.
        // Without a table, all labels have the same upper bound, so no macro below full quality
        // excludes any.
        let narrow = settings.allow_non_max_quality_solutions && self.quality_bound.has_table();
        let mut pass = Pass {
            solver: self,
            breakpoints: &breakpoints,
            width: if narrow {
                policy::first_width()
            } else {
                usize::MAX
            },
        };
        let mut incumbent = None;
        loop {
            let before = stats.expanded_labels;
            let beam = Beam::new(self.root(), incumbent)?.run(pass, stats)?;
            let proof = beam.is_proof(pass);
            incumbent = beam.incumbent;
            log::debug!(
                "beam {} {} {} {proof}",
                pass.width,
                stats.expanded_labels - before,
                incumbent.as_ref().map_or(0, |best| best.score.quality),
            );
            if proof {
                return Ok(incumbent);
            }
            pass.width = pass.width.saturating_mul(policy::growth());
        }
    }

    fn root(&self) -> Label {
        Label::from(LabelFields {
            state: SimulationState::new(&self.query.settings().simulator_settings),
            duration: 0,
            upper: self.quality_bound.ceiling().upper(),
            parent: 0,
            action: None,
        })
    }
}

#[cfg(test)]
mod independent;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod feasibility {
    use super::*;
    use crate::tropical::ProgressReporter;

    #[test]
    fn a_zero_quality_finish_beats_an_empty_language() {
        let mut settings = SolverSettings {
            simulator_settings: Settings {
                max_cp: 40,
                max_durability: 10,
                max_progress: 120,
                max_quality: 1000,
                base_progress: 100,
                base_quality: 100,
                job_level: 100,
                allowed_actions: ActionMask::none().add(Action::BasicSynthesis),
                stellar_steady_hand_charges: 0,
                backload_progress: false,
                adversarial: false,
            },
            allow_non_max_quality_solutions: true,
        };
        let stop = AtomicFlag::new();
        let run = |s| {
            let query = Query::new(s, &stop, ProgressReporter::new(&|_| {}))?;
            query.replay(ContourSolver::solve(&query, &mut Statistics::default())?)
        };
        assert_eq!(run(settings), Ok(vec![Action::BasicSynthesis]));
        settings.simulator_settings.max_progress += 1;
        assert_eq!(run(settings), Err(SolverException::NoSolution));
    }
}

#[cfg(test)]
mod stellar {
    use super::*;
    use crate::tropical::ProgressReporter;

    // In this alphabet every action consumes CP, durability or a charge.
    // Enumerate without dominance, progress classes or a time horizon.
    fn exact(settings: &SolverSettings, s: SimulationState, bound: &bound::Bound) -> Option<Rank> {
        if s.is_final(&settings.simulator_settings) {
            return (s.progress >= settings.max_progress()).then_some((
                s.quality.min(settings.max_quality()),
                Reverse(0),
                Reverse(0),
                s.quality,
            ));
        }
        let mut best = None;
        for action in FULL_SEARCH_ACTIONS {
            if let Ok(next) = use_action_combo(settings, s, action)
                && let Some((q, Reverse(n), Reverse(t), raw)) = exact(settings, next, bound)
            {
                best = best.max(Some((
                    q,
                    Reverse(n + u16::from(action.steps())),
                    Reverse(t + u16::from(action.duration())),
                    raw,
                )));
            }
        }
        if let Some((q, ..)) = best {
            assert!(bound.upper(s) >= Some(u32::from(q)), "{s:?}");
        }
        best
    }

    #[test]
    fn rapid_and_daring_suffixes_survive_the_resource_projection() {
        use Action::*;
        let actions = [
            BasicSynthesis,
            BasicTouch,
            RapidSynthesis,
            StellarSteadyHand,
            HastyTouch,
            DaringTouch,
            Veneration,
        ];
        let mut settings = SolverSettings {
            simulator_settings: Settings {
                max_cp: 24,
                max_durability: 40,
                max_progress: 520,
                max_quality: 1600,
                base_progress: 101,
                base_quality: 100,
                job_level: 100,
                allowed_actions: actions.iter().fold(ActionMask::none(), |m, &a| m.add(a)),
                stellar_steady_hand_charges: 1,
                backload_progress: false,
                adversarial: false,
            },
            allow_non_max_quality_solutions: true,
        };
        let stop = AtomicFlag::new();
        for charges in [1, 2] {
            settings.simulator_settings.stellar_steady_hand_charges = charges;
            for progress in [505, 506, 765] {
                settings.simulator_settings.max_progress = progress;
                let sim = &settings.simulator_settings;
                let mut stats = Statistics::default();
                let query = Query::new(settings, &stop, ProgressReporter::new(&|_| {})).unwrap();
                let table = bound::Bound::build(&query, &mut stats).unwrap();
                let value = exact(&settings, SimulationState::new(sim), &table);
                for &scale in &policy::WIDTHS[1..] {
                    let coarse = bound::Bound::coarse(&query, scale, &mut stats).unwrap();
                    assert_eq!(value, exact(&settings, SimulationState::new(sim), &coarse));
                }
                let actions = ContourSolver::solve(&query, &mut stats).unwrap().actions;
                let s = SimulationState::from_macro(sim, &actions).unwrap();
                assert!(s.progress >= progress);
                assert_eq!(
                    value,
                    Some((
                        s.quality.min(sim.max_quality),
                        Reverse(actions.len() as u16),
                        Reverse(actions.iter().map(|a| u16::from(a.time_cost())).sum()),
                        s.quality,
                    ))
                );
            }
        }
    }

    // Narrow passes drop the optimum, so the answer comes from a later pass.
    #[test]
    fn every_first_width_leads_to_the_same_score() {
        use Action::*;
        let stop = AtomicFlag::new();
        let mut repeated = 0;
        let actions = [
            BasicSynthesis,
            CarefulSynthesis,
            BasicTouch,
            StandardTouch,
            Innovation,
            GreatStrides,
            TrainedPerfection,
        ];
        for cp in [0, 7, 17, 18, 24, 35, 36, 43, 50, 54, 61, 72, 89] {
            for progress in [115, 121, 182, 235, 301] {
                let settings = SolverSettings {
                    simulator_settings: Settings {
                        max_cp: cp,
                        max_durability: 30,
                        max_progress: progress,
                        max_quality: 1600,
                        base_progress: 101,
                        base_quality: 100,
                        job_level: 100,
                        allowed_actions: actions.iter().fold(ActionMask::none(), |m, &a| m.add(a)),
                        stellar_steady_hand_charges: 0,
                        backload_progress: false,
                        adversarial: false,
                    },
                    allow_non_max_quality_solutions: true,
                };
                let sim = &settings.simulator_settings;
                let mut stats = Statistics::default();
                let query = Query::new(settings, &stop, ProgressReporter::new(&|_| {})).unwrap();
                let bound = query.quality_bound(&mut stats).unwrap().table();
                let Some(best) = exact(&settings, SimulationState::new(sim), bound) else {
                    continue;
                };
                let solver = ContourSolver::new(&query, &mut stats).unwrap();
                let breakpoints = Breakpoints::new(*query.settings());
                let mut incumbent = None;
                for width in 1.. {
                    let pass = Pass {
                        solver: &solver,
                        breakpoints: &breakpoints,
                        width,
                    };
                    let beam = Beam::new(solver.root(), incumbent).unwrap();
                    let beam = beam.run(pass, &mut stats).unwrap();
                    let proof = beam.is_proof(pass);
                    incumbent = beam.incumbent;
                    if proof {
                        break;
                    }
                    let score = incumbent.as_ref().map(|w| w.score.rank(sim.max_quality));
                    assert!(score <= Some(best));
                    repeated += 1;
                }
                let winner = incumbent.unwrap();
                assert_eq!(winner.score.rank(sim.max_quality), best);
                assert!(crate::tropical::query::replay_valid(
                    query.settings(),
                    &winner
                ));
            }
        }
        assert!(repeated > 0);
    }
}
