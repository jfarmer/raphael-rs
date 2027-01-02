//! An upper bound on the quality that a craft can still reach in a number of steps, by Lagrangian
//! relaxation: a macro can use more CP, durability and Heart and Soul than the craft has, but each
//! unit costs quality.
//!
//! | Craft | Relaxation |
//! |---|---|
//! | A macro, with any use of these resources | A walk in the `TemplateGraph` |
//! | The progress that is missing | The demand |
//! | The quality that it adds | The reward |
//! | What one CP or 5 durability is worth in quality | A multiplier |
//! | The best macro of each length when resources cost that much | The solution of a `Subproblem` |
//! | Its quality and what it leaves of each resource | A `Cut` |
//! | No repair is worth more than it costs | The `DualDomain` |
//! | The bound from the start of the craft | The dual function |
//! | The bound from a label of the search | The `CompletionBound` |
//!
//! With `Requirement::Quality`, progress and quality swap roles.
mod completion_bound;
mod dual;
mod multipliers;
mod state_space_relaxation;
mod subproblem;
mod template_graph;
mod translation;

pub(super) use completion_bound::{Child, CompletionBound, Frozen, LayerBound, SolvedLengths};
pub(super) use state_space_relaxation::Unreachable;
pub(super) use template_graph::Edge;
pub(super) use translation::Requirement;

use super::{DEFAULT_HORIZON, HorizonSettings, NoAnswer, Reason, Verdict};
use crate::SolverException;
use crate::tropical::{
    CellUpdates, SolveContext, contour::quality_bound::QualityBoundPlan, report_invalid,
};
use dp_tables::BuildError;
use dp_tables::memory::OutOfMemory;
use dual::{LagrangianDual, LengthStatus, MasterOutcome, SubproblemLimits};
use multipliers::Multipliers;
use state_space_relaxation::StateSpaceRelaxation;
use std::{num::NonZeroU8, ops::RangeInclusive};
use template_graph::TemplateGraph;

/// The first subproblem has multipliers of zero and excludes few states, so one is not enough.
const LEAST_SUBPROBLEMS_IN_SEARCH: usize = 3;

pub struct LagrangianBound {
    dual: LagrangianDual,
    spent_work: CellUpdates,
    candidate_lengths: RangeInclusive<u8>,
    stopped: Stopped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stopped {
    /// Filling Contour's table takes no more work than solving these subproblems did.
    ContourIsCheaper,
    GapClosed,
    NoNewMultipliers,
    NoMoreSubproblems,
}

impl LagrangianBound {
    pub fn build(
        context: &SolveContext<'_>,
        settings: HorizonSettings,
        requirement: Requirement,
        is_contour_cheaper: impl Fn(CellUpdates) -> Result<bool, SolverException>,
    ) -> Result<Self, NoAnswer> {
        let graph = TemplateGraph::new(
            *settings,
            requirement,
            context.reward_rule(),
            context.memory(),
            context.stop(),
        )?;
        let limits = SubproblemLimits::new(&graph).ok_or(Reason::NoBound)?;
        let small_work =
            QualityBoundPlan::small_work(&settings.simulator_settings, graph.change_count());
        let mut dual = LagrangianDual::new(graph, limits)?;
        let mut lengths = CandidateLengths::new(limits);
        dual.add_subproblem(Multipliers::ZERO)?;
        let mut first_iteration = true;
        let stopped = loop {
            let mut at_length = loop {
                match dual.solve_subproblems_until_one_rules_out(context, lengths.first)? {
                    LengthStatus::Impossible => lengths.skip_first()?,
                    LengthStatus::Unknown(at_length) => break at_length,
                }
            };
            let work = at_length.solved_work();
            if work > small_work && is_contour_cheaper(work)? {
                break Stopped::ContourIsCheaper;
            }
            let multipliers = match at_length.solve_master() {
                MasterOutcome::GapClosed => break Stopped::GapClosed,
                MasterOutcome::NoNewMultipliers => break Stopped::NoNewMultipliers,
                MasterOutcome::Next(multipliers, _) => multipliers,
            };
            if first_iteration
                && let Some(proof) = StateSpaceRelaxation::new(&dual.graph)
                    .prove_max_quality_unreachable(context.stop())?
            {
                return Err(settings.no_answer(proof));
            }
            first_iteration = false;
            if dual.is_full(lengths.first) || optional(dual.add_subproblem(multipliers))?.is_none()
            {
                break Stopped::NoMoreSubproblems;
            }
        };
        Ok(Self {
            candidate_lengths: lengths.range(dual.subproblems.len()),
            dual,
            spent_work: CellUpdates::default(),
            stopped,
        })
    }

    /// The new subproblems take at most `search_work` in the whole search.
    pub fn run_cutting_planes(
        &mut self,
        context: &SolveContext<'_>,
        length: NonZeroU8,
        search_work: CellUpdates,
    ) -> Result<Verdict, SolverException> {
        let work = self.dual.subproblem_work(length.get());
        let affordable = |CellUpdates(spent)| work.0 <= search_work.0.saturating_sub(spent);
        if !affordable(self.spent_work) {
            return Ok(Verdict::Unknown);
        }
        self.dual.least_subproblems = LEAST_SUBPROBLEMS_IN_SEARCH;
        let solved = (self.dual).solve_subproblems_freeing_oldest(context, length.get());
        let Some(mut at_length) = optional(solved)? else {
            return Ok(Verdict::Unknown);
        };
        while !at_length.rules_out() {
            if !affordable(self.spent_work) {
                return Ok(Verdict::Unknown);
            }
            let MasterOutcome::Next(multipliers, master) = at_length.solve_master() else {
                return Ok(Verdict::Unknown);
            };
            self.spent_work.0 += work.0;
            let added = at_length.add_or_replace_subproblem(context, multipliers, &master);
            if optional(added)?.is_none() {
                return Ok(Verdict::Unknown);
            }
        }
        Ok(Verdict::Impossible)
    }

    pub fn prepare(
        &mut self,
        context: &SolveContext<'_>,
        length: NonZeroU8,
    ) -> Result<SolvedLengths<'_>, BuildError> {
        // The first action spends at least one step.
        let longest_child = length.get() - 1;
        (self.dual).solve_subproblems_freeing_oldest(context, longest_child)?;
        Ok(SolvedLengths::new(self, length))
    }

    pub fn first_length(&self) -> u8 {
        *self.candidate_lengths.start()
    }

    pub fn candidate_lengths(&self) -> impl Iterator<Item = NonZeroU8> + use<> {
        self.candidate_lengths.clone().filter_map(NonZeroU8::new)
    }

    pub fn contour_is_cheaper(&self) -> bool {
        self.stopped == Stopped::ContourIsCheaper
    }

    pub fn requirement(&self) -> Requirement {
        self.dual.graph.model.roles.requirement
    }

    pub fn layer_size(&self) -> usize {
        self.dual.graph.exact.cells_per_budget()
    }

    pub fn free_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        self.dual.free_oldest_subproblem()
    }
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

pub fn optional<T>(built: Result<T, BuildError>) -> Result<Option<T>, SolverException> {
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
mod tests;
