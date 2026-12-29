//! A pooled table and the quality target used for its construction.
use super::{
    Effects, SimulationState, Statistics,
    bound::{
        BuiltBound, Frozen, FrozenRepairs, PlannedBound, PlannedRepairs, Refusals, RepairBound,
        Swapped, SwappedPlan,
    },
};
use crate::tropical::{
    bound_table::{BoundTable, Finished, FrozenBound},
    state_block::States,
};
use crate::utils::ScopedTimer;
use crate::{AtomicFlag, SolverException};
use std::num::NonZeroU8;
use wide::i32x8;

pub(in crate::tropical) struct PooledQualityBound {
    ceiling: Ceiling,
    bound: BuiltBound,
    /// Why better tables were not built.
    refusals: Refusals,
    /// A second bound, for the states that `bound` does not exclude.
    repairs: Option<RepairBound>,
    /// For the experiment: used instead of `repairs`.
    swapped: Option<Swapped>,
    /// See `PlannedBound::work`.
    work: Option<u64>,
}

#[derive(Clone, Copy)]
pub(super) struct Ceiling {
    target: u16,
    upper: u16,
}

impl Ceiling {
    /// The ceiling from the bound of the initial state. Return `None` if the bound is `None`,
    /// which means that the craft cannot finish.
    ///
    /// A missing table has its own function, `without_table`. This makes formal verification
    /// easier, because `without_table` cannot report that there is no solution.
    pub(super) fn from_root(target: u16, bound: Option<u32>) -> Option<Self> {
        let upper = bound?.min(u32::from(target)) as u16;
        Some(Self { target, upper })
    }

    /// The ceiling if there is no table. The craft might not be able to finish.
    pub(super) fn without_table(target: u16) -> Self {
        Self {
            target,
            upper: target,
        }
    }

    pub(super) fn upper(self) -> u16 {
        self.upper
    }

    // Only an upper bound below the cap guarantees that additional quality
    // will survive saturation. User permission to finish below the cap cannot.
    pub(super) fn below_cap(self) -> bool {
        self.upper < self.target
    }
}

/// This only writes to the log. Formal verification treats it as a function without a body, so
/// keep the logging out of `PooledQualityBound::build`.
fn warn_unavailable(refusals: &Refusals) {
    log::warn!("Searching without a pooled bound: {refusals:?}");
}

impl PooledQualityBound {
    /// Return `NoSolution` if the bound shows that the craft cannot finish.
    pub(in crate::tropical) fn build(
        planned: PlannedBound,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Self, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Pooled Bound");
        let sim = planned.settings().simulator_settings;
        let work = planned.work();
        let (bound, refusals) = planned.build(stop, stats)?;
        let target = sim.max_quality;
        let ceiling = match &bound {
            BuiltBound::Table(bound) => {
                let root = bound.upper(SimulationState::new(&sim));
                Ceiling::from_root(target, root).ok_or(SolverException::NoSolution)?
            }
            BuiltBound::SearchWithoutTable => {
                warn_unavailable(&refusals);
                Ceiling::without_table(target)
            }
        };
        Ok(Self {
            ceiling,
            bound,
            refusals,
            repairs: None,
            swapped: None,
            work,
        })
    }

    /// The work of filling the table, or `None` if there is no table or the other tables were added.
    pub(super) fn table_work(&self) -> Option<u64> {
        self.work
            .filter(|_| self.has_table() && self.repairs.is_none() && self.swapped.is_none())
    }

    /// Build the tables that count whole repairs. The ceiling stays the same, because the labels so
    /// far were compared with it.
    pub(in crate::tropical) fn add_repairs(
        &mut self,
        planned: PlannedRepairs,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        let _timer = ScopedTimer::new("Tropical / Pooled Bound / Whole Repairs");
        self.repairs = planned.build(stop, stats)?;
        Ok(())
    }

    /// The first table, if the swapped one should be added to it.
    fn first(&self) -> Option<&super::bound::Bound> {
        match &self.bound {
            BuiltBound::Table(first) => Some(first),
            BuiltBound::SearchWithoutTable => None,
        }
    }

    pub(super) fn plan_swapped(&self) -> Option<SwappedPlan> {
        SwappedPlan::fitting(self.first()?)
    }

    pub(in crate::tropical) fn wider(&self, plan: &SwappedPlan) -> Option<SwappedPlan> {
        plan.wider(self.first()?)
    }

    pub(in crate::tropical) fn add_swapped(&mut self, plan: SwappedPlan) {
        let _timer = ScopedTimer::new("Tropical / Pooled Bound / Whole Repairs");
        self.swapped = self.first().and_then(|first| Swapped::build(first, plan));
    }

    pub(in crate::tropical) fn ran_out_of_memory(&self) -> bool {
        self.refusals.out_of_memory()
    }

    #[cfg(test)]
    pub(in crate::tropical) fn unavailable(target: u16) -> Self {
        Self {
            ceiling: Ceiling::without_table(target),
            bound: BuiltBound::SearchWithoutTable,
            refusals: Refusals::table_too_large(),
            repairs: None,
            swapped: None,
            work: None,
        }
    }

    #[cfg(test)]
    pub(super) fn table(&self) -> &super::bound::Bound {
        match &self.bound {
            BuiltBound::Table(bound) => bound,
            BuiltBound::SearchWithoutTable => panic!("test requires a pooled table"),
        }
    }

    pub(in crate::tropical) fn has_table(&self) -> bool {
        matches!(self.bound, BuiltBound::Table(_))
    }

    pub(in crate::tropical) fn bytes(&self) -> usize {
        let first = match &self.bound {
            BuiltBound::Table(bound) => bound.bytes(),
            BuiltBound::SearchWithoutTable => 0,
        };
        first
            + self.repairs.as_ref().map_or(0, RepairBound::bytes)
            + self.swapped.as_ref().map_or(0, Swapped::bytes)
    }

    /// See `RepairBound::lower_all`. `labels` are the ones that a pass takes.
    pub(super) fn lower_taken(&self, labels: &mut Vec<super::Label>, min_upper: u16) {
        if let (Some(swapped), BuiltBound::Table(first)) = (&self.swapped, &self.bound) {
            swapped.retain(first, labels, min_upper.into());
        }
        if let Some(repairs) = self.repairs.as_ref().filter(|_| super::bound::lazy()) {
            repairs.lower_all(labels, min_upper.into());
        }
    }

    pub(super) fn ceiling(&self) -> Ceiling {
        self.ceiling
    }

    /// Return `None` if the state cannot finish.
    #[inline]
    pub(super) fn upper(&self, state: SimulationState) -> Option<u32> {
        self.upper_from(state, 0)
    }

    /// Like `upper`, but the result can be any lower value if it is below `min_upper`.
    #[inline]
    pub(super) fn upper_from(&self, state: SimulationState, min_upper: u16) -> Option<u32> {
        let first = match &self.bound {
            BuiltBound::Table(bound) => bound.upper(state)?,
            BuiltBound::SearchWithoutTable => u32::from(self.ceiling.target),
        };
        match &self.repairs {
            Some(repairs) if first >= min_upper.into() && !super::bound::lazy() => {
                Some(first.min(repairs.upper(state, min_upper.into())?))
            }
            _ => Some(first),
        }
    }

    pub(in crate::tropical) fn root_may_reach_cap(&self) -> bool {
        !self.ceiling().below_cap()
    }

    #[inline]
    pub(in crate::tropical) fn may_reach_cap(&self, state: SimulationState) -> bool {
        self.upper(state) >= Some(u32::from(self.ceiling.target))
    }
}

pub(in crate::tropical) enum FrozenQuality<'a> {
    Pooled(Frozen<'a>),
    Repairs(Frozen<'a>, FrozenRepairs<'a>),
}

impl FrozenBound for FrozenQuality<'_> {
    const FINISHED: Finished = Finished::Keep;

    #[inline]
    fn upper(&self, states: States, min_upper: i32) -> i32x8 {
        match self {
            Self::Pooled(frozen) => frozen.upper(states, min_upper),
            Self::Repairs(first, repairs) => {
                // Most children are below `min_upper` in the first table.
                repairs.lower(states, first.upper(states, min_upper), min_upper)
            }
        }
    }
}

impl<'a> BoundTable for &'a PooledQualityBound {
    type Frozen = FrozenQuality<'a>;

    fn freeze(self, effects: Effects, _: NonZeroU8) -> Option<FrozenQuality<'a>> {
        match &self.bound {
            BuiltBound::Table(bound) => {
                let first = bound.freeze(effects)?;
                let repairs = self
                    .repairs
                    .as_ref()
                    .filter(|_| !super::bound::lazy())
                    .and_then(|repairs| repairs.freeze(effects));
                Some(match repairs {
                    Some(repairs) => FrozenQuality::Repairs(first, repairs),
                    None => FrozenQuality::Pooled(first),
                })
            }
            BuiltBound::SearchWithoutTable => None,
        }
    }
}
