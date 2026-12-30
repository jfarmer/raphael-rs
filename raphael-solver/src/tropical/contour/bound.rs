//! An upper bound for every finishing suffix, over all lengths.
//! A discrete budget pools CP and durability. Progress is rounded to a grid.
//! If no table fits, the quality cap is the upper bound of every state.
mod model;
mod plan;
mod refusal;
mod row;
mod schedule;
mod table;

use crate::tropical::bound_table::{Finished, FrozenBound};
use crate::tropical::contour::policy;
use crate::tropical::graph::{LossLevel, Node, NodeId, WorstCase};
use crate::tropical::state_block::States;
use crate::tropical::view::{self, BoxedView, ContourTable, PlannedContour};
use crate::tropical::{CraftSettings, Statistics, TABLE_BYTES};
use crate::utils::ScopedTimer;
use crate::{AtomicFlag, SolverException};
use dp_tables::strip;
use dp_tables_next::BuildError;
pub(in crate::tropical) use model::ColumnWidth;
use model::{Account, Potential};
use plan::{EstimatedPlan, Selection, select};
use raphael_sim::*;
pub(super) use refusal::Refusals;
use schedule::{Nodes, Place, Schedule};
use table::Table;
use tropical_algebra::number::Number;
use wide::{CmpGt, i32x8};

/// The first table that fits, before it is filled.
pub(in crate::tropical) struct PlannedBound {
    settings: CraftSettings,
    first: Selection<EstimatedPlan>,
    /// The table from the function `view::contour`, with the variable `DP_TABLES_VIEW`. `first` has
    /// no table then.
    view: Option<PlannedContour>,
}

impl PlannedBound {
    pub(in crate::tropical) fn new(
        settings: CraftSettings,
        stop: &AtomicFlag,
    ) -> Result<Self, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Pooled Bound / Plan");
        if std::env::var_os("DP_TABLES_VIEW").is_some() {
            let first = Selection {
                accepted: None,
                refusals: Refusals::default(),
            };
            let view = match view::first_table(&settings.simulator_settings, TABLE_BYTES.0, stop) {
                Ok(view) => view,
                Err(error) => {
                    view_refusal(error)?;
                    None
                }
            };
            return Ok(Self {
                settings,
                first,
                view,
            });
        }
        let first = select(settings, stop, |plan| Ok(EstimatedPlan::new(plan)))?;
        Ok(Self {
            settings,
            first,
            view: None,
        })
    }

    pub(super) fn settings(&self) -> CraftSettings {
        self.settings
    }

    /// See `Table::work` in `dp_tables`. Return `None` if no table fits.
    pub(in crate::tropical) fn work(&self) -> Option<u64> {
        if let Some(view) = &self.view {
            return Some(view.table.estimate().updates);
        }
        let accepted = self.first.accepted.as_ref();
        accepted.map(|(_, plan)| plan.work())
    }

    /// Filling a table of this bound seldom takes fewer cell updates than this. The table has at
    /// least `strip::W` columns in every layer. `moves` is the number of moves in the graph of
    /// Horizon, which is similar, but merges the nodes for each number of unused charges. There are
    /// only some of these nodes before a charge is used, so those do not count.
    pub(in crate::tropical) fn small_work(sim: &Settings, moves: usize) -> u64 {
        let layers = i32::from(sim.max_cp) / policy::CP_STEP;
        let charges = sim.stellar_steady_hand_charges.max(1);
        moves as u64 * u64::from(charges) * strip::W as u64 * layers as u64
    }

    /// The memory that `build` needs for the table and for filling it.
    pub(in crate::tropical) fn bytes(&self) -> usize {
        if let Some(view) = &self.view {
            return view.table.estimate().peak_bytes;
        }
        let accepted = self.first.accepted.as_ref();
        accepted.map_or(0, |(nodes, plan)| nodes.bytes() + plan.fitting().bytes())
    }

    /// Return `None` if no table fits.
    pub(in crate::tropical) fn column_width(&self) -> Option<ColumnWidth> {
        if let Some(view) = &self.view {
            return Some(ColumnWidth::of(view.width));
        }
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
        if let Some(view) = self.view {
            let bound = match view.table.fill(stop) {
                Ok(table) => BuiltBound::View(table),
                Err(error) => {
                    view_refusal(error)?;
                    BuiltBound::SearchWithoutTable
                }
            };
            return Ok((bound, Refusals::default()));
        }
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
        // compiles the graph again.
        drop(nodes);
        let Selection { accepted, refusals } =
            select(self.settings, stop, |plan| Table::build(plan, stop))?;
        let bound = match accepted {
            Some((nodes, table)) => BuiltBound::Table(Bound::new(nodes, table, stats)),
            None => BuiltBound::SearchWithoutTable,
        };
        Ok((bound, refusals))
    }
}

/// Return `Ok` if the search can go on without the table.
fn view_refusal(error: BuildError) -> Result<(), SolverException> {
    match error {
        BuildError::Refused(_) => Ok(()),
        BuildError::Interrupted => Err(SolverException::Interrupted),
        BuildError::NoWalk(_) => Err(SolverException::NoSolution),
    }
}

/// The bound that `PlannedBound::build` returns. This is not an `Option`, because `Bound::upper`
/// already returns `None` for a state that cannot finish.
// A solve has at most one value of this type at a time, so its size does not matter.
// Use `allow`, not `expect`, because clippy does not report this lint on 32-bit targets.
#[allow(clippy::large_enum_variant)]
pub(super) enum BuiltBound {
    Table(Bound),
    /// The same bound from the function `view::contour`, with the variable `DP_TABLES_VIEW`.
    View(ContourTable),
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
    /// See `Nodes::progress_needed`.
    progress_needed: i32,
}

impl Bound {
    fn new(nodes: Nodes, table: Table, stats: &mut Statistics) -> Self {
        debug_assert_eq!(nodes.by_id().len(), table.schedule().places.len());
        table.count(stats);
        #[cfg(test)]
        table.check(&nodes);
        Self { nodes, table }
    }

    pub(super) fn bytes(&self) -> usize {
        self.nodes.bytes() + self.table.bytes()
    }

    /// Return `None` if the table has no row for `effects`.
    pub(super) fn freeze(&self, effects: Effects) -> Option<Frozen<'_>> {
        let nodes = &self.nodes;
        let Schedule { budget, places, .. } = self.table.schedule();
        let by_loss = nodes.find_levels(effects).map(|node| places[node?.0]);
        // All levels have the same phase, because it depends only on the effects.
        let Potential { phase, .. } = by_loss.iter().flatten().next()?.potential;
        Some(Frozen {
            bound: self,
            account: budget.account(effects, phase),
            by_loss,
            progress_needed: nodes.progress_needed(effects),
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
        let Schedule {
            budget, columns, ..
        } = self.table.schedule();
        let t = budget.state(s, place.potential) as usize;
        let need = self.nodes.progress_needed(s.effects) - i32::from(s.progress);
        let demand = columns.demand(need) as usize;
        self.table.upper(t, place.row, demand, earned)
    }
}

impl FrozenBound for Frozen<'_> {
    const FINISHED: Finished = Finished::Keep;

    /// The unit is one point of quality. This is -1 if a state cannot finish.
    #[inline]
    fn upper(&self, states: States) -> i32x8 {
        let table = &self.bound.table;
        let Schedule {
            budget,
            columns,
            scale,
            ..
        } = table.schedule();
        let target = i32::from(scale.target);
        let demand = columns.demand(i32x8::splat(self.progress_needed) - states.progress);
        let demand = demand.to_array();
        let layer = budget.layer(states.cp.at_least(0), states.durability, self.account);
        let quality = states.quality.to_array();
        let read = |i: usize, row, layer, earned| {
            let upper = table.upper(layer as usize, row, demand[i] as usize, earned);
            upper.map_or(-1, |value| value as i32)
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

/// `BuiltBound` for the states after one action.
pub(in crate::tropical) enum FrozenBuilt<'a> {
    Table(Frozen<'a>),
    View(view::Frozen<'a, BoxedView>),
}

impl FrozenBound for FrozenBuilt<'_> {
    const FINISHED: Finished = Finished::Keep;

    #[inline]
    fn upper(&self, states: States) -> i32x8 {
        match self {
            Self::Table(frozen) => frozen.upper(states),
            Self::View(frozen) => frozen.upper(states),
        }
    }
}

#[cfg(test)]
mod tests;
