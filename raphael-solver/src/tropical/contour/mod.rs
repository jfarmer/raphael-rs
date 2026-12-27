//! Exact all-length optimization, including strict full-quality queries.
//! Each pass expands a limited number of labels per length. The others wait for the next pass.
mod beam;
mod bound;
mod expand;
mod layers;
mod policy;
mod progress;
mod quality_bound;

#[cfg(test)]
use std::cmp::Reverse;
use std::mem;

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
        Candidate, CheckedSettings, Query, Request, Score, Statistics,
        algebra::Monomial,
        label_list::append,
        layer::{EffectsKey, Pending, PendingLabel, PrunedLayer, QueuedLayer},
        skyline::{self, Skyline},
        trace::{Entry, Recorded, Trace},
    },
    utils::ScopedTimer,
};
use beam::{Beam, Pass};
use bound::FinestPlan;
pub(super) use bound::{ColumnWidth, PlannedBound};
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

#[derive(Clone, Copy)]
enum Steps {
    Same(Ceiling),
    /// Any finish of the longer label also works from the shorter one. It then gives at least the
    /// same quality in fewer steps, so the durations do not matter.
    Fewer,
}

// Removing covered labels is exact at a fixed depth, and also if the covering label has fewer
// steps and was expanded. Higher durability may
// upgrade an underfunded last Groundwork but cannot shorten a live prefix.
impl Skyline<4> for Label {
    type Context = Steps;

    fn same_run(self, other: Self) -> bool {
        self.key() == other.key()
    }

    // The final quality of any suffix is min(quality + b, best_quality + a), where
    // a and b depend only on the suffix, or `u16::MAX` if that is less. If both qualities
    // are greater then the final quality is greater, unless both final qualities reach the cap.
    fn term(self, steps: Steps) -> Monomial<4> {
        let (time, needed) = match steps {
            Steps::Same(ceiling) => {
                let time = i32::from(u16::MAX - self.duration);
                (time, if ceiling.below_cap() { 0 } else { time })
            }
            Steps::Fewer => (0, 0),
        };
        // One point of quality is worth more than any duration.
        let value = |quality: u16| ((i32::from(quality) - (1 << 15)) << 16) | time;
        Monomial::new(
            self.cp.into(),
            [
                self.durability.into(),
                value(self.quality),
                value(self.quality.saturating_add(self.unreliable_quality)),
                needed,
            ],
        )
    }
}

// The closure makes formal verification easier than a method path does.
#[expect(clippy::redundant_closure_for_method_calls)]
fn order_labels(v: &mut [Label]) {
    v.par_sort_unstable_by_key(|label| label.key());
}

fn prune(v: &mut Vec<Label>, ceiling: Ceiling) {
    order_labels(v);
    let used = skyline::remove_covered(v, Steps::Same(ceiling));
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
    request: &'a Request<'a>,
    quality_bound: PooledQualityBound,
    finest: Finest,
    /// The number of labels that this solver has expanded, for the proposal and for the proof.
    expanded: u64,
    passes: u32,
}

/// The plan of the finest table, which can replace the first one.
// A solve has one value of this type, so its size does not matter.
// Use `allow`, not `expect`, because clippy does not report this lint on 32-bit targets.
#[allow(clippy::large_enum_variant)]
enum Finest {
    /// `first_work` is the work of filling the first table.
    NotPlanned {
        first_work: u64,
    },
    Planned(FinestPlan),
    /// There is no first table or it cannot be replaced, the plan was refused, or its table was
    /// built or refused.
    Unavailable,
}

impl<'a> ContourSolver<'a> {
    fn new(query: &'a mut Query<'_>, stats: &mut Statistics) -> Result<Self, SolverException> {
        let (request, quality_bound) = query.take_quality_bound(stats)?;
        let finest = (quality_bound.replaceable_work()).map_or(Finest::Unavailable, |first_work| {
            Finest::NotPlanned { first_work }
        });
        Ok(Self {
            request,
            quality_bound,
            finest,
            expanded: 0,
            passes: 0,
        })
    }

    /// Replace the table by the finest one once this search has cost `policy::SEARCH_PER_FILL` times
    /// as much as filling that one. Keep the first table if the finest one is refused. This tries to
    /// fill it at most once. Return the bound if its table was replaced.
    fn refine_if_due(
        &mut self,
        beam: &Beam,
        stats: &mut Statistics,
    ) -> Result<Option<&PooledQualityBound>, SolverException> {
        let updates = self.expanded.saturating_mul(policy::UPDATES_PER_LABEL);
        // The work of the largest fill that is due.
        self.passes += 1;
        let first = std::env::var("FORCE").map_or(u32::MAX, |x| x.parse().unwrap());
        let due = if self.passes >= first {
            u64::MAX
        } else {
            updates / policy::SEARCH_PER_FILL
        };
        let state = match &self.finest {
            Finest::NotPlanned { first_work } => format!("first {first_work}"),
            Finest::Planned(plan) => format!("finest {}", plan.work()),
            Finest::Unavailable => "unavailable".into(),
        };
        log::debug!("beam due {due} {state}");
        let plan = match mem::replace(&mut self.finest, Finest::Unavailable) {
            // Planning takes time too. Filling the finest table usually takes at least as much work
            // as filling the first one.
            Finest::NotPlanned { first_work } if due < first_work => {
                self.finest = Finest::NotPlanned { first_work };
                None
            }
            Finest::NotPlanned { .. } => {
                FinestPlan::new(self.request.settings(), self.request.stop())?
            }
            Finest::Planned(plan) => Some(plan),
            Finest::Unavailable => None,
        };
        match plan {
            Some(plan) if due < plan.work() => {
                self.finest = Finest::Planned(plan);
                Ok(None)
            }
            Some(plan) => {
                let (work, start) = (plan.work(), std::time::Instant::now());
                let bound =
                    self.quality_bound
                        .refine(plan, beam.bytes(), self.request.stop(), stats);
                log::debug!(
                    "beam fill {work} {:.3} {}",
                    start.elapsed().as_secs_f64(),
                    matches!(bound, Ok(Some(_)))
                );
                bound
            }
            None => Ok(None),
        }
    }

    pub(super) fn solve(
        query: &'a mut Query<'_>,
        stats: &mut Statistics,
    ) -> Result<Candidate, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Contour");
        let mut solver = Self::new(query, stats)?;
        let best = solver.search(stats)?;
        if solver.request.stop().is_set() {
            return Err(SolverException::Interrupted);
        }
        best.ok_or(SolverException::NoSolution)
    }

    /// Run passes of increasing width until no label waits.
    fn search(&mut self, stats: &mut Statistics) -> Result<Option<Candidate>, SolverException> {
        let settings = self.request.settings();
        let breakpoints = Breakpoints::new(*settings);
        // A narrow pass finds a good macro, which excludes labels of the next pass. If full
        // quality is required then the first macro that a pass finds is already the shortest.
        // Without a table, all labels have the same upper bound, so no macro below full quality
        // excludes any.
        let narrow = settings.allow_non_max_quality_solutions && self.quality_bound.has_table();
        let mut width = if narrow { 1 } else { usize::MAX };
        let mut beam = Beam::new(vec![self.root()]);
        while !beam.is_finished() {
            let before = stats.expanded_labels;
            let pass = Pass {
                solver: self,
                breakpoints: &breakpoints,
                width,
            };
            beam.run(pass, stats)?;
            self.expanded += (stats.expanded_labels - before) as u64;
            log::debug!(
                "beam {} {} {} {}",
                width,
                stats.expanded_labels - before,
                (beam.incumbent.as_ref()).map_or(0, |best| best.score.quality),
                beam.is_finished(),
            );
            width = width.saturating_mul(2);
            if !beam.is_finished()
                && let Some(bound) = self.refine_if_due(&beam, stats)?
            {
                log::debug!("beam finer table");
                beam.tighten(bound);
                bound.report_reads("waiting");
            }
        }
        self.quality_bound.report_reads("search");
        Ok(beam.incumbent)
    }

    fn root(&self) -> Label {
        Label::from(LabelFields {
            state: SimulationState::new(&self.request.settings().simulator_settings),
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

#[test]
fn a_label_covers_another_one() {
    let root = Ceiling::from_root(10, Some(10)).unwrap();
    let below = Ceiling::from_root(10, Some(5)).unwrap();
    let max = u16::MAX;
    let label = |[cp, durability, quality, unreliable_quality, duration]: [u16; 5]| Label {
        effects: Effects::new(),
        parent: 0,
        cp,
        durability,
        progress: 0,
        quality,
        unreliable_quality,
        duration,
        upper: 0,
        action: None,
    };
    let a = [5, 5, 5, 5, 5];
    for (a, b, expected) in [
        (a, a, [true, true, true]),
        (a, [6, 5, 5, 5, 5], [false, false, false]),
        (a, [5, 6, 5, 5, 5], [false, false, false]),
        (a, [5, 5, 6, 4, 5], [false, false, false]),
        (a, [5, 5, 4, 7, 5], [false, false, false]),
        (a, [5, 5, 3, 6, 5], [true, true, true]),
        (a, [5, 5, 5, 5, 4], [false, false, true]),
        (a, [5, 5, 4, 5, 4], [false, true, true]),
        (a, [5, 5, 4, 6, 4], [false, false, true]),
        (a, [5, 5, 5, 4, 4], [false, false, true]),
        ([5, 5, max, 9, 5], [5, 5, max, 0, 5], [true, true, true]),
        ([0, 0, max, max, max], [0, 0, 0, 0, 0], [false, true, true]),
    ] {
        let steps = [Steps::Same(root), Steps::Same(below), Steps::Fewer];
        let covers = steps.map(|steps| label(a).term(steps).covers(label(b).term(steps)));
        assert_eq!(covers, expected, "{a:?} {b:?}");
    }
}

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
            let mut query = Query::new(s, &stop, ProgressReporter::new(&|_| {}))?;
            let best = ContourSolver::solve(&mut query, &mut Statistics::default())?;
            query.replay(best)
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
                let mut query =
                    Query::new(settings, &stop, ProgressReporter::new(&|_| {})).unwrap();
                let table = bound::Bound::build(&query, &mut stats).unwrap();
                let value = exact(&settings, SimulationState::new(sim), &table);
                for &scale in &policy::WIDTHS[1..] {
                    let coarse = bound::Bound::coarse(&query, scale, &mut stats).unwrap();
                    assert_eq!(value, exact(&settings, SimulationState::new(sim), &coarse));
                }
                let actions = ContourSolver::solve(&mut query, &mut stats)
                    .unwrap()
                    .actions;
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

    // Labels of the optimum wait in the narrow passes, so the answer comes from a later pass.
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
                let query = || Query::new(settings, &stop, ProgressReporter::new(&|_| {})).unwrap();
                let first = query();
                let bound = first.quality_bound(&mut stats).unwrap().table();
                let Some(best) = exact(&settings, SimulationState::new(sim), bound) else {
                    continue;
                };
                let mut taken = query();
                let solver = ContourSolver::new(&mut taken, &mut stats).unwrap();
                let breakpoints = Breakpoints::new(*solver.request.settings());
                for first in 1..5 {
                    let mut beam = Beam::new(vec![solver.root()]);
                    for width in first.. {
                        let pass = Pass {
                            solver: &solver,
                            breakpoints: &breakpoints,
                            width,
                        };
                        beam.run(pass, &mut stats).unwrap();
                        if beam.is_finished() {
                            break;
                        }
                        repeated += 1;
                    }
                    let winner = beam.incumbent.unwrap();
                    assert_eq!(winner.score.rank(sim.max_quality), best);
                    assert!(crate::tropical::query::replay_valid(
                        solver.request.settings(),
                        &winner
                    ));
                }
            }
        }
        assert!(repeated > 0);
    }
}
