//! Exact fixed-length search for macros that reach max quality. The simulator decides which
//! actions are legal, and the bounds can only rule out macros. If Horizon gives up at a length,
//! Contour solves the whole craft from the start.
mod expand;
mod length;
mod no_answer;
mod pareto_front;
mod progress_bound;
mod quality_limit;
pub(super) mod reward_in_steps;
mod settings;

use super::{
    CellUpdates, CheckedSettings, CraftSettings, Solution, SolveContext, Statistics,
    contour::quality_bound::{ColumnWidth, QualityBound},
    template_graph::Template,
};
use crate::{SolverException, actions::FULL_SEARCH_ACTIONS, utils::ScopedTimer};

use dp_tables::{BuildError, Graph, Recurrence, Transition, done_if};
use length::FixedLength;
pub(super) use no_answer::{NoAnswer, Reason};
use progress_bound::{ProgressGraph, ProgressInSteps};
use reward_in_steps::{Edge, Requirement, RewardInSteps, Verdict};
use settings::HorizonSettings;
use std::cell::OnceCell;
use std::num::NonZeroU8;
use std::ops::AddAssign;

const DEFAULT_HORIZON: u8 = 30;
const MAX_HORIZON: u8 = 2 * DEFAULT_HORIZON;
const NODE_LIMIT: usize = 24_000;
/// The median of 476 crafts in a native build on a GitHub runner.
const UPDATES_PER_LABEL: u64 = 3_900;

enum AtLength {
    Fastest(Solution),
    Exhausted(LabelCounts),
}

pub(super) type RewardRule =
    fn(&Graph<Template, Edge>, u16) -> Result<Recurrence<Template, Edge>, BuildError>;

struct HorizonSolver<'a> {
    context: &'a SolveContext<'a>,
    settings: HorizonSettings,
    bound: RewardInSteps,
    timing: BoundTiming,
    progress_graph: Option<ProgressGraph>,
    progress_bound: OnceCell<Option<ProgressInSteps>>,
}

pub(super) fn reward_in_exact_steps(
    graph: &Graph<Template, Edge>,
    demand: u16,
) -> Result<Recurrence<Template, Edge>, BuildError> {
    dp_tables::all(graph)
        .budget(MAX_HORIZON.into())
        .demand(demand)
        .max_plus(|actions, steps, demand_left, reward| {
            actions.best(|Transition { to, edge, gain }| {
                let steps = steps - edge.steps;
                let demand_left = demand_left.saturating_sub(edge.toward_demand);
                let can_stop = steps.is_zero() & demand_left.is_zero() & edge.can_end;
                gain * (reward(to, steps, demand_left) + done_if(can_stop))
            })
        })
}

impl<'a> HorizonSolver<'a> {
    fn solve(&mut self, stats: &mut Statistics) -> Result<Solution, NoAnswer> {
        let mut previous = None;
        for steps in self.bound.candidate_lengths() {
            let mut quality_bound = self.context.cached_quality_bound();
            if quality_bound.is_none() {
                self.timing = self.bound_timing(steps, previous, stats)?;
                if self.timing == BoundTiming::Now {
                    let bound = self.build_quality_bound(stats)?;
                    if previous.is_some_and(LabelCounts::stalled) && !bound.has_table() {
                        return Err(Reason::SearchStalled.into());
                    }
                    quality_bound = Some(bound);
                }
            }
            if quality_bound.is_some_and(|bound| !bound.root_may_reach_max_quality()) {
                return Err(Reason::MaxQualityOutOfReach.into());
            }
            if self.check_length(steps, stats)? == Verdict::Impossible {
                previous = None;
                continue;
            }
            match self.fastest_finish(steps, quality_bound, stats)? {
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

    fn fastest_finish(
        &mut self,
        steps: NonZeroU8,
        quality_bound: Option<&QualityBound>,
        stats: &mut Statistics,
    ) -> Result<AtLength, NoAnswer> {
        let context = self.context;
        let mut search = FixedLength::new(self, steps, stats)?;
        let mut quality_bound = quality_bound;
        let mut fastest = None;
        for steps_left in (1..=steps.get()).rev().filter_map(NonZeroU8::new) {
            let parts = search.start_layer(steps_left, fastest)?;
            let progress_bound = if search.needs_progress_bound(&parts, stats) {
                search.get_or_build_progress_bound(stats)?
            } else {
                None
            };
            for labels in parts {
                fastest = search.expand(&labels, progress_bound, quality_bound, fastest, stats)?;
                if fastest.is_none() && quality_bound.is_none() && search.is_expensive(stats)? {
                    let bound = search.build_quality_bound(stats)?;
                    if !bound.root_may_reach_max_quality() {
                        return Err(Reason::MaxQualityOutOfReach.into());
                    }
                    search.keep_promising(bound);
                    quality_bound = Some(bound);
                }
                search.prune_if_large(fastest)?;
            }
            context.report(stats.expanded_labels);
        }
        Ok(search.finish(fastest)?)
    }
}

pub(super) fn shortest_at_max_quality(
    context: &SolveContext<'_>,
    stats: &mut Statistics,
) -> Result<Solution, NoAnswer> {
    let _timer = ScopedTimer::new("Tropical / Horizon");
    // Horizon still runs if max quality is required, because it can prove that there is no solution.
    let craft = context.settings();
    if craft.allow_non_max_quality_solutions
        && quality_limit::check_max_quality(&craft) == Verdict::Impossible
    {
        return Err(Reason::MaxQualityOutOfReach.into());
    }
    let settings = HorizonSettings::new(craft);
    let requirement = Requirement::select(&craft.simulator_settings);
    let bound = build_price_bound(context, settings, requirement, stats);
    let may_lack_progress = match &bound {
        Ok(bound) => *bound.candidate_lengths.start() > DEFAULT_HORIZON,
        Err(NoAnswer::GaveUp(_)) => true,
        Err(NoAnswer::Failed(_)) => false,
    };
    let progress_graph = if requirement == Requirement::Quality && may_lack_progress {
        let graph = ProgressGraph::explore(craft, context.memory(), context.stop());
        reward_in_steps::optional(graph)?
    } else {
        None
    };
    if let Some(graph) = &progress_graph
        && graph.check_progress(context.stop(), stats)? == Verdict::Impossible
    {
        return Err(SolverException::NoSolution.into());
    }
    HorizonSolver::new(context, settings, bound?, progress_graph).solve(stats)
}

fn build_price_bound(
    context: &SolveContext<'_>,
    settings: HorizonSettings,
    requirement: Requirement,
    stats: &mut Statistics,
) -> Result<RewardInSteps, NoAnswer> {
    let _timer = ScopedTimer::new("Tropical / Horizon / Bound");
    // The search retries a failed estimate when it needs Contour's bound.
    let is_contour_cheaper = |work| {
        settings.allow_non_max_quality_solutions
            && match context.plan_quality_table() {
                Ok(table) => table.is_some_and(|table| table.work <= work),
                Err(_) => true,
            }
    };
    RewardInSteps::build(
        settings,
        requirement,
        context.reward_rule(),
        is_contour_cheaper,
        context.memory(),
        context.stop(),
        stats,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundTiming {
    Now,
    BeforeLength,
    AfterEqualWork,
}

impl CellUpdates {
    fn for_labels(labels: u64) -> Self {
        Self(labels.saturating_mul(UPDATES_PER_LABEL))
    }
}

fn search_work(stats: &Statistics) -> CellUpdates {
    CellUpdates::for_labels(stats.expanded_labels as u64)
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
    let table = context.plan_quality_table()?;
    Ok(table.is_none_or(|table| work >= table.work))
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

impl<'a> HorizonSolver<'a> {
    fn new(
        context: &'a SolveContext<'a>,
        settings: HorizonSettings,
        bound: RewardInSteps,
        progress_graph: Option<ProgressGraph>,
    ) -> Self {
        let timing = if !settings.allow_non_max_quality_solutions {
            BoundTiming::AfterEqualWork
        } else if bound.contour_is_cheaper {
            BoundTiming::Now
        } else {
            BoundTiming::BeforeLength
        };
        Self {
            context,
            settings,
            bound,
            timing,
            progress_graph,
            progress_bound: OnceCell::new(),
        }
    }

    fn check_length(
        &mut self,
        steps: NonZeroU8,
        stats: &mut Statistics,
    ) -> Result<Verdict, SolverException> {
        self.bound
            .check_length(steps, search_work(stats), self.context.stop(), stats)
    }

    fn bound_timing(
        &self,
        steps: NonZeroU8,
        previous: Option<LabelCounts>,
        stats: &Statistics,
    ) -> Result<BoundTiming, SolverException> {
        if !self.settings.allow_non_max_quality_solutions {
            return Ok(BoundTiming::AfterEqualWork);
        }
        if previous.is_some_and(LabelCounts::stalled) {
            return Ok(BoundTiming::Now);
        }
        if self.timing != BoundTiming::BeforeLength
            || !self.length_is_expensive(steps, previous, stats)?
        {
            return Ok(self.timing);
        }
        // Wide columns seldom rule out max quality. Wait until the search justifies the cost.
        let table = self.context.plan_quality_table()?;
        Ok(
            if table.is_some_and(|table| table.width == ColumnWidth::Wide) {
                BoundTiming::AfterEqualWork
            } else {
                BoundTiming::Now
            },
        )
    }

    fn build_quality_bound(
        &mut self,
        stats: &mut Statistics,
    ) -> Result<&'a QualityBound, SolverException> {
        let free = || self.bound.free_least_useful();
        self.context.build_quality_bound(free, stats)
    }

    fn length_is_expensive(
        &self,
        steps: NonZeroU8,
        previous: Option<LabelCounts>,
        stats: &Statistics,
    ) -> Result<bool, SolverException> {
        const MISSES: u8 = 4;
        let first = *self.bound.candidate_lengths.start();
        Ok(steps.get() - first >= MISSES
            || stats.expanded_labels > self.bound.layer_size()
            || match previous {
                Some(previous) => {
                    let work = CellUpdates::for_labels(previous.forecast());
                    quality_bound_is_due(self.context, self.bound.layer_size(), work)?
                }
                None => false,
            })
    }
}

#[cfg(test)]
pub(super) mod tests;
