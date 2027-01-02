//! How the bound is built from the price tables.
use super::{
    buff_classes::BuffClasses,
    price_tables::{PricePlan, PriceTables},
    prices::{Prices, RootCuts},
    remaining_steps::RemainingLayers,
    state::Requirement,
    template_graph::TemplateGraph,
};
use crate::tropical::{
    CellUpdates, Statistics,
    contour::quality_bound::QualityBoundPlan,
    horizon::{DEFAULT_HORIZON, HorizonSettings, NoAnswer, Reason, RewardRule, Verdict},
    report_invalid,
};
use crate::{AtomicFlag, SolverException};
use dp_tables::BuildError;
use dp_tables::memory::{MemoryBudget, OutOfMemory};
use std::{num::NonZeroU8, ops::RangeInclusive};

/// The first table has only zero prices and excludes few states, so one table is not enough.
const LARGE_SEARCH_PRICES: usize = 3;

pub struct RewardInSteps {
    pub(super) price_tables: PriceTables,
    pub(super) spent_work: CellUpdates,
    /// Filling Contour's table takes no more work than filling these tables did.
    pub contour_is_cheaper: bool,
    pub candidate_lengths: RangeInclusive<u8>,
}

impl RewardInSteps {
    pub fn build(
        settings: HorizonSettings,
        requirement: Requirement,
        reward_in_exact_steps: RewardRule,
        is_contour_cheaper: impl Fn(CellUpdates) -> Result<bool, SolverException>,
        memory: &MemoryBudget,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Self, NoAnswer> {
        let graph =
            TemplateGraph::new(*settings, requirement, reward_in_exact_steps, memory, stop)?;
        let plan = PricePlan::for_shape(&graph.exact).ok_or(Reason::NoBound)?;
        let mut horizon = DEFAULT_HORIZON;
        let mut price_tables = PriceTables::new(graph, plan)?;
        let mut current = 1;
        let small_work = QualityBoundPlan::small_work(
            &settings.simulator_settings,
            price_tables.graph.change_count(),
        );
        let mut first_round = true;
        price_tables.add(Prices::default())?;
        let contour_is_cheaper = loop {
            while price_tables.check_length(current, stop, stats)? == Verdict::Impossible {
                current += 1;
                if current > horizon {
                    horizon = plan.horizon_after(horizon).ok_or(Reason::NoLengthLeft)?;
                }
            }
            let work = price_tables.filled_work();
            if work > small_work && is_contour_cheaper(work)? {
                break true;
            }
            let Some(proposal) = price_tables.propose(&mut RootCuts::new(current)) else {
                break false;
            };
            if first_round
                && let Some(proof) =
                    BuffClasses::new(&price_tables.graph).prove_max_quality_unreachable(stop)?
            {
                return Err(settings.no_answer(proof));
            }
            first_round = false;
            if price_tables.is_full(current)
                || optional(price_tables.add(proposal.price))?.is_none()
            {
                break false;
            }
        };
        let last_candidate_length = if horizon == DEFAULT_HORIZON {
            plan.extended_horizon(price_tables.tables.len())
        } else {
            horizon
        };
        Ok(Self {
            price_tables,
            spent_work: CellUpdates::default(),
            contour_is_cheaper,
            candidate_lengths: current..=last_candidate_length,
        })
    }

    /// Filling the new tables takes at most `search_work` in the whole search.
    pub fn check_length(
        &mut self,
        steps: NonZeroU8,
        search_work: CellUpdates,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Verdict, SolverException> {
        let k = steps.get();
        let price_tables = &mut self.price_tables;
        let work = price_tables.table_work(k);
        let affordable = |CellUpdates(chosen)| work.0 <= search_work.0.saturating_sub(chosen);
        if !affordable(self.spent_work) {
            return Ok(Verdict::Unknown);
        }
        price_tables.least_tables = LARGE_SEARCH_PRICES;
        if optional(price_tables.extend_to(k, stop, stats))?.is_none() {
            return Ok(Verdict::Unknown);
        }
        let mut cuts = RootCuts::new(k);
        while !price_tables.rules_out(k) {
            if !affordable(self.spent_work) {
                return Ok(Verdict::Unknown);
            }
            let Some(proposal) = price_tables.propose(&mut cuts) else {
                return Ok(Verdict::Unknown);
            };
            self.spent_work.0 += work.0;
            if optional(price_tables.replace(&proposal, stop, stats))?.is_none() {
                return Ok(Verdict::Unknown);
            }
        }
        Ok(Verdict::Impossible)
    }

    pub fn prepare(
        &mut self,
        horizon: NonZeroU8,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<RemainingLayers<'_>, BuildError> {
        // The first action spends at least one step.
        self.price_tables
            .extend_to(horizon.get() - 1, stop, stats)?;
        Ok(RemainingLayers {
            bound: self,
            steps_left: horizon,
        })
    }

    pub fn candidate_lengths(&self) -> impl Iterator<Item = NonZeroU8> + use<> {
        self.candidate_lengths.clone().filter_map(NonZeroU8::new)
    }

    pub fn requirement(&self) -> Requirement {
        self.price_tables.graph.model.terms.requirement
    }

    pub fn layer_size(&self) -> usize {
        self.price_tables.graph.exact.cells_per_budget()
    }

    pub fn free_least_useful(&mut self) -> Result<(), OutOfMemory> {
        self.price_tables.free_oldest()
    }
}

pub fn optional<T>(table: Result<T, BuildError>) -> Result<Option<T>, SolverException> {
    match table {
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
