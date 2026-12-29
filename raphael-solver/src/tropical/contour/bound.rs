//! An upper bound for every finishing suffix, over all lengths.
//! A discrete budget pools CP and durability. Progress is rounded to a grid.
//! If no table fits, the quality cap is the upper bound of every state.
mod model;
mod plan;
mod reach;
mod refusal;
mod repairs;
mod row;
mod schedule;
mod swapped;
mod table;

use crate::tropical::bound_table::{Finished, FrozenBound};
use crate::tropical::graph::{LossLevel, Node, NodeId, WorstCase};
use crate::tropical::state_block::States;
use crate::tropical::{CraftSettings, Statistics};
use crate::utils::ScopedTimer;
use crate::{AtomicFlag, SolverException};
pub(in crate::tropical) use model::ColumnWidth;
use model::{Account, Potential, Price};
use plan::{EstimatedPlan, Selection, select};
use raphael_sim::*;
pub(super) use refusal::Refusals;
pub(super) use repairs::RepairBound;
pub(in crate::tropical) use repairs::{FrozenRepairs, PlannedRepairs, READS, lazy, setting};
use schedule::{Nodes, Place, Schedule};
pub(super) use swapped::Swapped;
pub(in crate::tropical) use swapped::SwappedPlan;
use table::{Lookup, Table};
use tropical_algebra::number::Number;
use wide::{CmpGt, i32x8};

/// The first table that fits, before it is filled.
pub(in crate::tropical) struct PlannedBound {
    settings: CraftSettings,
    price: Price,
    first: Selection<EstimatedPlan>,
}

impl PlannedBound {
    pub(in crate::tropical) fn new(
        settings: CraftSettings,
        stop: &AtomicFlag,
    ) -> Result<Self, SolverException> {
        Self::with_price(settings, Price::Cheapest, &mut Vec::new(), stop)
    }

    fn with_price(
        settings: CraftSettings,
        price: Price,
        graphs: &mut Vec<schedule::Graph>,
        stop: &AtomicFlag,
    ) -> Result<Self, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Pooled Bound / Plan");
        let first = select(settings, price, graphs, stop, |plan| {
            Ok(EstimatedPlan::new(plan))
        })?;
        Ok(Self {
            settings,
            price,
            first,
        })
    }

    pub(super) fn settings(&self) -> CraftSettings {
        self.settings
    }

    /// See `FittingPlan::work`. Return `None` if no table fits.
    pub(in crate::tropical) fn work(&self) -> Option<u64> {
        let accepted = self.first.accepted.as_ref();
        accepted.map(|(_, plan)| plan.work())
    }

    /// The memory that `build` needs for the table and for filling it.
    pub(in crate::tropical) fn bytes(&self) -> usize {
        let accepted = self.first.accepted.as_ref();
        accepted.map_or(0, |(_, plan)| plan.fitting().bytes())
    }

    /// Return `None` if no table fits.
    pub(in crate::tropical) fn column_width(&self) -> Option<ColumnWidth> {
        let (_, plan) = self.first.accepted.as_ref()?;
        Some(plan.fitting().column_width())
    }

    pub(in crate::tropical) fn ran_out_of_memory(&self) -> bool {
        self.first.refusals.out_of_memory()
    }

    pub(super) fn build(
        self,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(BuiltBound, Refusals), SolverException> {
        let Selection { accepted, refusals } = self.first;
        let Some((nodes, plan)) = accepted else {
            return Ok((BuiltBound::SearchWithoutTable, refusals));
        };
        let error = match Table::build(plan.into_fitting(), stop) {
            Ok(table) => {
                let bound = Bound::new(nodes, table, stats);
                return Ok((BuiltBound::Table(bound), refusals));
            }
            Err((error, _)) => error,
        };
        error.refusal()?;
        // There was not enough memory for this table. Fill the first one for which there is. This
        // compiles the graphs again.
        drop(nodes);
        let Selection { accepted, refusals } =
            select(self.settings, self.price, &mut Vec::new(), stop, |plan| {
                Table::build(plan, stop)
            })?;
        let bound = match accepted {
            Some((nodes, table)) => BuiltBound::Table(Bound::new(nodes, table, stats)),
            None => BuiltBound::SearchWithoutTable,
        };
        Ok((bound, refusals))
    }
}

/// The bound that `PlannedBound::build` returns. This is not an `Option`, because `Bound::upper`
/// already returns `None` for a state that cannot finish.
// A solve has at most one value of this type at a time, so its size does not matter.
// Use `allow`, not `expect`, because clippy does not report this lint on 32-bit targets.
#[allow(clippy::large_enum_variant)]
pub(super) enum BuiltBound {
    Table(Bound),
    /// No table fits. The craft may still have a solution, so the search continues with the quality
    /// cap as the upper bound of every state.
    SearchWithoutTable,
}

pub(super) struct Bound {
    nodes: Nodes,
    table: Table,
}

/// What the table needs besides the states after an action.
pub(in crate::tropical) struct Frozen<'a> {
    bound: &'a Bound,
    account: Account,
    /// `None` if the table has no row for the level.
    by_loss: [Option<Place>; LossLevel::COUNT],
    /// The progress that a state without progress needs besides the bonus of Muscle Memory.
    progress_needed: i32,
}

impl Bound {
    fn new(nodes: Nodes, table: Table, stats: &mut Statistics) -> Self {
        debug_assert_eq!(nodes.by_id().len(), table.schedule().places.len());
        debug_assert_eq!(nodes.relaxation, table.schedule().budget.specialists);
        table.count(stats);
        #[cfg(test)]
        table.check(&nodes);
        Self { nodes, table }
    }

    pub(super) fn bytes(&self) -> usize {
        self.table.bytes()
    }

    /// Return `None` if the table has no row for `effects`.
    pub(super) fn freeze(&self, effects: Effects) -> Option<Frozen<'_>> {
        self.freeze_nodes(effects, self.nodes.find_levels(effects))
    }

    fn freeze_nodes(
        &self,
        effects: Effects,
        levels: [Option<NodeId>; LossLevel::COUNT],
    ) -> Option<Frozen<'_>> {
        let nodes = &self.nodes;
        let Schedule { budget, places, .. } = self.table.schedule();
        let by_loss = levels.map(|node| places[node?.0]);
        // All levels have the same phase, because it depends only on the effects.
        let Potential { phase, .. } = by_loss.iter().flatten().next()?.potential;
        Some(Frozen {
            bound: self,
            account: budget.account(effects, phase),
            by_loss,
            progress_needed: i32::from(nodes.settings.max_progress())
                - i32::from(nodes.muscle_memory(effects)),
        })
    }

    /// Return `None` if the state cannot finish.
    pub(super) fn upper(&self, s: SimulationState) -> Option<u32> {
        // `None` is less than every value.
        WorstCase::split(s.unreliable_quality, self.nodes.loss_samples)
            .least(|case| self.upper_in(s, case))
    }

    // `case` must be one of the cases of `s`.
    fn upper_in(&self, s: SimulationState, case: WorstCase) -> Option<u32> {
        match self.locate(case.node(s.effects)) {
            Some(place) => self.upper_at(place, s, case.earned(s.quality)),
            None => Some(u32::from(self.table.schedule().scale.target)),
        }
    }

    fn locate(&self, node: Node) -> Option<Place> {
        let NodeId(i) = self.nodes.find(node)?;
        self.table.schedule().places[i]
    }

    #[inline]
    fn upper_at(&self, place: Place, s: SimulationState, earned: u32) -> Option<u32> {
        let nodes = &self.nodes;
        let budget = self.table.schedule().budget;
        let t = budget.state(s, place.potential) as usize;
        let need = i32::from(nodes.settings.max_progress())
            - i32::from(s.progress)
            - i32::from(nodes.muscle_memory(s.effects));
        let cell = Lookup {
            row: place.row,
            demand: budget.demand(need) as usize,
            earned,
        };
        self.table.read(t, cell)
    }
}

impl FrozenBound for Frozen<'_> {
    const FINISHED: Finished = Finished::Keep;

    /// The unit is one point of quality. This is -1 if a state cannot finish.
    #[inline]
    fn upper(&self, states: States, _: i32) -> i32x8 {
        let table = &self.bound.table;
        let Schedule { budget, scale, .. } = table.schedule();
        let target = i32::from(scale.target);
        let demand = budget.demand(i32x8::splat(self.progress_needed) - states.progress);
        let demand = demand.to_array();
        let layer = budget.layer(states.cp.at_least(0), states.durability, self.account);
        let quality = states.quality.to_array();
        let read = |i: usize, row, layer, earned| {
            let demand = demand[i] as usize;
            let cell = Lookup {
                row,
                demand,
                earned,
            };
            table
                .read(layer as usize, cell)
                .map_or(-1, |value| value as i32)
        };
        if !states.unreliable_quality.simd_gt(i32x8::ZERO).any() {
            let Some(Place { row, potential }) = self.by_loss[LossLevel::NONE.index()] else {
                return i32x8::splat(target);
            };
            let layer = (layer + potential.offset).to_array();
            return i32x8::new(std::array::from_fn(|i| {
                read(i, row, layer[i], quality[i] as u32)
            }));
        }
        let layer = layer.to_array();
        let read_case = |i: usize, case: WorstCase| {
            self.by_loss[case.loss().index()].map_or(target, |Place { row, potential }| {
                read(
                    i,
                    row,
                    layer[i] + potential.offset,
                    case.earned(quality[i] as u32),
                )
            })
        };
        let unreliable_quality = states.unreliable_quality.to_array();
        let samples = self.bound.nodes.loss_samples;
        i32x8::new(std::array::from_fn(|i| {
            WorstCase::split(unreliable_quality[i] as u32, samples).least(|case| read_case(i, case))
        }))
    }
}

#[cfg(test)]
mod tests;
