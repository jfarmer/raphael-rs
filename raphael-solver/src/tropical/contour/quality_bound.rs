//! A pooled table and the quality target used for its construction.
use super::{
    Effects, SimulationState, Statistics,
    bound::{Bound, BuiltBound, Crossing, FinerPlan, Frozen, PlannedBound, Refusals},
};
use crate::tropical::bound_table::BoundTable;
use crate::tropical::query::CraftSettings;
use crate::utils::ScopedTimer;
use crate::{AtomicFlag, SolverException};
use std::num::NonZeroU8;
use std::sync::{Mutex, OnceLock};

pub(in crate::tropical) struct PooledQualityBound {
    ceiling: Ceiling,
    bound: BuiltBound,
    crossing: Option<Crossing>,
    /// Why better tables were not built.
    refusals: Refusals,
    /// The work of filling the first table.
    work: u64,
    finer: Finer,
}

/// A better table that replaces the first one once the search has cost as much as filling it.
struct Finer {
    settings: CraftSettings,
    /// It is made once the search has cost as much as the first table, because the better table
    /// costs more than that. It is `None` if there is no better table.
    plan: OnceLock<Option<(u64, Mutex<Option<FinerPlan>>)>>,
    bound: OnceLock<(Bound, Ceiling)>,
}

impl Finer {
    fn new(settings: CraftSettings) -> Self {
        Self {
            settings,
            plan: OnceLock::new(),
            bound: OnceLock::new(),
        }
    }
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
        let settings = planned.settings();
        let work = planned.work().unwrap_or(0);
        let (bound, refusals) = planned.build(stop, stats)?;
        let crossing = Crossing::new(settings);
        let target = sim.max_quality;
        let ceiling = match &bound {
            BuiltBound::Table(bound) => {
                let state = SimulationState::new(&sim);
                let mut root = bound.upper(state);
                if let Some(crossing) = &crossing {
                    root = root.min(crossing.upper(state));
                }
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
            crossing,
            refusals,
            work,
            finer: Finer::new(settings),
        })
    }

    pub(in crate::tropical) fn ran_out_of_memory(&self) -> bool {
        self.refusals.out_of_memory()
    }

    #[cfg(test)]
    pub(in crate::tropical) fn unavailable(target: u16) -> Self {
        Self {
            ceiling: Ceiling::without_table(target),
            bound: BuiltBound::SearchWithoutTable,
            crossing: None,
            refusals: Refusals::table_too_large(),
        }
    }

    #[cfg(test)]
    pub(super) fn table(&self) -> &super::bound::Bound {
        match &self.bound {
            BuiltBound::Table(bound) => bound,
            BuiltBound::SearchWithoutTable => panic!("test requires a pooled table"),
        }
    }

    /// Whether `updates`, the work of the search, is as much as filling the better table.
    pub(super) fn finer_is_due(&self, updates: u64) -> bool {
        if updates < self.work || self.finer.bound.get().is_some() || !self.has_table() {
            return false;
        }
        let plan = self.finer.plan.get_or_init(|| {
            let plan = FinerPlan::new(self.finer.settings)?;
            (plan.work() > self.work).then(|| (plan.work(), Mutex::new(Some(plan))))
        });
        plan.as_ref().is_some_and(|(work, _)| updates >= *work)
    }

    /// Replace the first table. Labels must not keep bounds of the first table after this.
    pub(super) fn build_finer(&self) -> Result<(), SolverException> {
        let plan = self.finer.plan.get().and_then(Option::as_ref);
        let plan = plan.and_then(|(_, plan)| plan.lock().unwrap().take());
        let bound = plan.expect("`finer_is_due` made the plan").build();
        let sim = &self.finer.settings.simulator_settings;
        let root = bound.upper(SimulationState::new(sim));
        let ceiling =
            Ceiling::from_root(self.ceiling.target, root).ok_or(SolverException::NoSolution)?;
        let _ = self.finer.bound.set((bound, ceiling));
        Ok(())
    }

    pub(in crate::tropical) fn has_table(&self) -> bool {
        matches!(self.bound, BuiltBound::Table(_))
    }

    pub(super) fn ceiling(&self) -> Ceiling {
        let finer = self.finer.bound.get();
        finer.map_or(self.ceiling, |(_, ceiling)| *ceiling)
    }

    /// Lower `upper` to the bound for sets of repairs, if there is one.
    #[inline]
    pub(super) fn tighten(&self, state: SimulationState, upper: u16) -> Option<u16> {
        match &self.crossing {
            Some(crossing) => Some(crossing.upper(state)?.min(upper.into()) as u16),
            None => Some(upper),
        }
    }

    /// Return `None` if the state cannot finish.
    #[inline]
    pub(in crate::tropical) fn upper(&self, state: SimulationState) -> Option<u32> {
        if let Some((bound, _)) = self.finer.bound.get() {
            return bound.upper(state);
        }
        match &self.bound {
            BuiltBound::Table(bound) => bound.upper(state),
            BuiltBound::SearchWithoutTable => Some(u32::from(self.ceiling.target)),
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

impl<'a> BoundTable for &'a PooledQualityBound {
    type Frozen = Frozen<'a>;

    fn freeze(self, effects: Effects, _: NonZeroU8) -> Option<Frozen<'a>> {
        if let Some((bound, _)) = self.finer.bound.get() {
            return bound.freeze(effects);
        }
        match &self.bound {
            BuiltBound::Table(bound) => bound.freeze(effects),
            BuiltBound::SearchWithoutTable => None,
        }
    }
}
