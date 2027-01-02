//! Exact fixed-length search for macros that reach max quality. The simulator decides which
//! actions are legal, and the bounds can only rule out macros. If Horizon gives up at a length,
//! Contour solves the whole craft from the start.
mod expand;
mod lagrangian_bound;
mod length;
mod no_answer;
mod pareto_front;
mod progress_bound;

use super::{
    CellUpdates, Solution, SolveContext,
    contour::quality_bound::{ColumnWidth, QualityBound, QualityBoundPlan},
    polyfill::{MAX_STEP_CP, MAX_STEP_DURABILITY},
    report_invalid,
};
use crate::{SolverException, actions::FULL_SEARCH_ACTIONS, utils::ScopedTimer};

use dp_tables::BuildError;
use lagrangian_bound::{MacroLagrangian, Requirement, SubproblemLimits, Verdict};
use length::FixedLength;
pub(super) use no_answer::{NoAnswer, Reason};
use progress_bound::{ProgressGraph, ProgressInSteps};
use std::cell::OnceCell;
use std::num::NonZeroU8;
use std::ops::{AddAssign, RangeInclusive};

const DEFAULT_HORIZON: u8 = 30;
const MAX_HORIZON: u8 = 2 * DEFAULT_HORIZON;
const MAX_HORIZON_CP: u16 = MAX_HORIZON as u16 * MAX_STEP_CP;
const MAX_HORIZON_DURABILITY: u16 = (MAX_HORIZON as u16 + 1) * MAX_STEP_DURABILITY;
const NODE_LIMIT: usize = 24_000;
/// The median of 476 crafts in a native build on a GitHub runner.
const UPDATES_PER_LABEL: u64 = 3_900;

pub(super) fn shortest_at_max_quality(context: &SolveContext<'_>) -> Result<Solution, NoAnswer> {
    let _timer = ScopedTimer::new("Tropical / Horizon");
    let settings = context.settings();
    if settings.max_cp() > MAX_HORIZON_CP || settings.max_durability() > MAX_HORIZON_DURABILITY {
        return Err(Reason::NoLengthLeft.into());
    }
    let requirement = Requirement::select(&settings.simulator_settings);
    let prepared = prepare_bound(context, requirement);
    let may_lack_progress = match &prepared {
        Ok(prepared) => *prepared.candidate_lengths.start() > DEFAULT_HORIZON,
        Err(NoAnswer::GaveUp(_)) => true,
        Err(NoAnswer::Failed(_)) => false,
    };
    let progress_graph = if requirement == Requirement::Quality && may_lack_progress {
        optional(ProgressGraph::explore(context))?
    } else {
        None
    };
    if let Some(graph) = &progress_graph
        && graph.check_progress(context)? == Verdict::Impossible
    {
        return Err(SolverException::NoSolution.into());
    }
    HorizonSolver::new(context, prepared?, progress_graph).solve()
}

struct PreparedBound {
    bound: MacroLagrangian,
    candidate_lengths: RangeInclusive<u8>,
    contour_is_cheaper: bool,
}

fn prepare_bound(
    context: &SolveContext<'_>,
    requirement: Requirement,
) -> Result<PreparedBound, NoAnswer> {
    let _timer = ScopedTimer::new("Tropical / Horizon / Bound");
    let settings = context.settings();
    let mut bound = MacroLagrangian::new(
        settings,
        requirement,
        context.memory(),
        context.stop().clone(),
    )
    .inspect_err(|error| {
        if let BuildError::Invalid(invalid) = error {
            report_invalid(*invalid);
        }
    })?;
    let small_work = settings.allow_non_max_quality_solutions.then(|| {
        QualityBoundPlan::small_work(&settings.simulator_settings, bound.change_count())
    });
    let result = find_candidate_lengths(context, &mut bound, small_work);
    context.count_bound_values(bound.take_bound_values());
    let (candidate_lengths, contour_is_cheaper) = result?;
    Ok(PreparedBound {
        bound,
        candidate_lengths,
        contour_is_cheaper,
    })
}

/// Skips lengths that cannot reach max quality and lowers the bound of the first remaining one.
fn find_candidate_lengths(
    context: &SolveContext<'_>,
    bound: &mut MacroLagrangian,
    small_work: Option<CellUpdates>,
) -> Result<(RangeInclusive<u8>, bool), NoAnswer> {
    let mut lengths = CandidateLengths::new(bound.limits());
    let mut first_iteration = true;
    let contour_is_cheaper = loop {
        while bound.evaluate_length(lengths.first)? == Verdict::Impossible {
            lengths.skip_first()?;
        }
        if let Some(small_work) = small_work
            && bound.solved_work() > small_work
            && (context.estimate_quality_table()?)
                .is_some_and(|estimate| estimate.work <= bound.solved_work())
        {
            break true;
        }
        let Some(multipliers) = bound.next_multipliers(lengths.first) else {
            break false;
        };
        if first_iteration
            && bound
                .prove_unreachable()
                .map_err(|_| SolverException::Interrupted)?
                .is_some()
        {
            let settings = context.settings();
            return Err(if settings.required_quality() == settings.max_quality() {
                SolverException::NoSolution.into()
            } else {
                Reason::MaxQualityOutOfReach.into()
            });
        }
        first_iteration = false;
        let is_full = bound.subproblem_count() >= bound.limits().subproblems_at(lengths.first);
        if is_full || optional(bound.add_subproblem(multipliers))?.is_none() {
            break false;
        }
    };
    Ok((lengths.range(bound.subproblem_count()), contour_is_cheaper))
}

struct CandidateLengths {
    first: u8,
    /// The last length, if every length up to `DEFAULT_HORIZON` is impossible.
    extended_to: Option<u8>,
    limits: SubproblemLimits,
}

impl CandidateLengths {
    fn new(limits: SubproblemLimits) -> Self {
        Self {
            first: 1,
            extended_to: None,
            limits,
        }
    }

    fn skip_first(&mut self) -> Result<(), Reason> {
        self.first += 1;
        if self.first > self.extended_to.unwrap_or(DEFAULT_HORIZON) {
            if self.extended_to.is_some() {
                return Err(Reason::NoLengthLeft);
            }
            // The search cannot use a bound that excludes every length.
            let longer = self.limits.longer_horizon();
            self.extended_to = Some(longer.ok_or(Reason::NoLengthLeft)?);
        }
        Ok(())
    }

    fn range(&self, subproblems: usize) -> RangeInclusive<u8> {
        let last = (self.extended_to).unwrap_or_else(|| self.limits.horizon_with(subproblems));
        self.first..=last
    }
}

struct HorizonSolver<'a> {
    context: &'a SolveContext<'a>,
    bound: MacroLagrangian,
    candidate_lengths: RangeInclusive<u8>,
    contour_is_cheaper: bool,
    timing: BoundTiming,
    progress_graph: Option<ProgressGraph>,
    progress_bound: OnceCell<Option<ProgressInSteps>>,
}

impl<'a> HorizonSolver<'a> {
    fn new(
        context: &'a SolveContext<'a>,
        prepared: PreparedBound,
        progress_graph: Option<ProgressGraph>,
    ) -> Self {
        Self {
            context,
            bound: prepared.bound,
            candidate_lengths: prepared.candidate_lengths,
            contour_is_cheaper: prepared.contour_is_cheaper,
            timing: BoundTiming::Undecided,
            progress_graph,
            progress_bound: OnceCell::new(),
        }
    }

    fn first_length(&self) -> u8 {
        *self.candidate_lengths.start()
    }

    fn solve(&mut self) -> Result<Solution, NoAnswer> {
        let mut previous = None;
        for steps in self.candidate_lengths.clone().filter_map(NonZeroU8::new) {
            if self.context.cached_quality_bound().is_none() {
                self.timing = self.bound_timing(steps, previous)?;
                if self.timing == BoundTiming::Now {
                    let bound = self.build_quality_bound()?;
                    if !bound.root_may_reach_max_quality() {
                        return Err(Reason::MaxQualityOutOfReach.into());
                    }
                    if previous.is_some_and(LabelCounts::stalled) && !bound.has_table() {
                        return Err(Reason::SearchStalled.into());
                    }
                }
            }
            if self.check_length(steps)? == Verdict::Impossible {
                previous = None;
                continue;
            }
            match self.fastest_finish(steps)? {
                AtLength::Fastest(winner) => return Ok(winner),
                AtLength::Exhausted(counts) => {
                    if counts.stalled() && self.context.cached_quality_bound().is_some() {
                        return Err(Reason::SearchStalled.into());
                    }
                    previous = Some(counts);
                }
            }
        }
        Err(Reason::NoLengthLeft.into())
    }

    fn bound_timing(
        &self,
        steps: NonZeroU8,
        previous: Option<LabelCounts>,
    ) -> Result<BoundTiming, SolverException> {
        if !self.context.settings().allow_non_max_quality_solutions {
            return Ok(BoundTiming::AfterEqualWork);
        }
        if self.contour_is_cheaper || previous.is_some_and(LabelCounts::stalled) {
            return Ok(BoundTiming::Now);
        }
        if self.timing != BoundTiming::Undecided || !self.length_is_expensive(steps, previous)? {
            return Ok(self.timing);
        }
        // Wide columns seldom rule out max quality. Wait until the search justifies the cost.
        let estimate = self.context.estimate_quality_table()?;
        Ok(
            if estimate.is_some_and(|estimate| estimate.width == ColumnWidth::Wide) {
                BoundTiming::AfterEqualWork
            } else {
                BoundTiming::Now
            },
        )
    }

    fn length_is_expensive(
        &self,
        steps: NonZeroU8,
        previous: Option<LabelCounts>,
    ) -> Result<bool, SolverException> {
        const MISSES: u8 = 4;
        let first = self.first_length();
        Ok(steps.get() - first >= MISSES
            || self.context.expanded_labels() > self.bound.layer_size()
            || match previous {
                Some(previous) => {
                    let work = CellUpdates::for_labels(previous.forecast());
                    quality_bound_is_due(self.context, self.bound.layer_size(), work)?
                }
                None => false,
            })
    }

    fn build_quality_bound(&mut self) -> Result<&'a QualityBound, SolverException> {
        let free = || self.bound.free_oldest_subproblem();
        self.context.build_quality_bound(free)
    }

    fn check_length(&mut self, steps: NonZeroU8) -> Result<Verdict, SolverException> {
        let result = self.bound.check_length(steps, search_work(self.context));
        self.context
            .count_bound_values(self.bound.take_bound_values());
        result.map_err(|_| SolverException::Interrupted)
    }

    fn fastest_finish(&mut self, steps: NonZeroU8) -> Result<AtLength, NoAnswer> {
        let context = self.context;
        let mut quality_bound = context.cached_quality_bound();
        let mut search = match FixedLength::new(self, steps) {
            Ok(search) => search,
            Err(error) => {
                context.count_bound_values(self.bound.take_bound_values());
                return Err(error);
            }
        };
        let mut fastest = None;
        for _ in 0..steps.get() {
            search.make_room_for_next_layer(fastest);
            let parts = search.next_layer()?;
            let progress_bound = if search.needs_progress_bound(&parts) {
                search.get_or_build_progress_bound()?
            } else {
                None
            };
            for labels in parts {
                fastest = search.expand(&labels, progress_bound, quality_bound, fastest)?;
                if fastest.is_none() && quality_bound.is_none() && search.needs_quality_bound()? {
                    let bound = search.build_quality_bound()?;
                    if !bound.root_may_reach_max_quality() {
                        return Err(Reason::MaxQualityOutOfReach.into());
                    }
                    search.keep_promising(bound);
                    quality_bound = Some(bound);
                }
                search.prune_if_large(fastest)?;
            }
            context.report_progress();
        }
        Ok(search.finish(fastest)?)
    }
}

enum AtLength {
    Fastest(Solution),
    Exhausted(LabelCounts),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundTiming {
    Now,
    Undecided,
    AfterEqualWork,
}

#[derive(Clone, Copy, Default)]
struct LabelCounts {
    expanded: usize,
    /// How many of them the bounds of this length allow with one step fewer.
    one_fewer: usize,
    two_fewer: usize,
}

impl AddAssign for LabelCounts {
    fn add_assign(&mut self, other: Self) {
        self.expanded += other.expanded;
        self.one_fewer += other.one_fewer;
        self.two_fewer += other.two_fewer;
    }
}

impl LabelCounts {
    /// The growth increases with each length until one succeeds.
    fn stalled(self) -> bool {
        self.expanded + self.two_fewer <= 2 * self.one_fewer
    }

    fn forecast(self) -> u64 {
        let n = self.expanded as u64;
        (n * n / self.one_fewer.max(1) as u64).min(n * FULL_SEARCH_ACTIONS.len() as u64)
    }
}

impl CellUpdates {
    fn for_labels(labels: u64) -> Self {
        Self(labels.saturating_mul(UPDATES_PER_LABEL))
    }
}

fn search_work(context: &SolveContext<'_>) -> CellUpdates {
    CellUpdates::for_labels(context.expanded_labels() as u64)
}

fn quality_bound_is_due(
    context: &SolveContext<'_>,
    layer_size: usize,
    work: CellUpdates,
) -> Result<bool, SolverException> {
    // Planning takes time too. Tests always plan.
    let small = if cfg!(test) { 0 } else { layer_size };
    if work <= CellUpdates::for_labels(small as u64) {
        return Ok(false);
    }
    let estimate = context.estimate_quality_table()?;
    Ok(estimate.is_none_or(|estimate| work >= estimate.work))
}

fn optional<T>(built: Result<T, BuildError>) -> Result<Option<T>, SolverException> {
    match built {
        Ok(value) => Ok(Some(value)),
        Err(BuildError::NoWalk(_) | BuildError::Refused(_)) => Ok(None),
        Err(BuildError::Invalid(error)) => {
            report_invalid(error);
            Ok(None)
        }
        Err(BuildError::Interrupted) => Err(SolverException::Interrupted),
    }
}

#[cfg(test)]
pub(super) mod tests;
