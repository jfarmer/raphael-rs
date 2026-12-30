use crate::{
    SolverException, SolverSettings,
    actions::ActionCombo,
    macros::internal_error,
    utils::{self, ProgressScale},
};

use dp_tables::{Capped, Compact, Position, Scratch, Transition, one_if as done_if};
use raphael_sim::*;

use super::{
    state::{ReducedState, Template},
    template_graph::TemplateGraph,
};

#[derive(Default, Debug, Clone, Copy)]
pub struct QualityUbSolverStats {
    /// Rows in the table, including markers for unreachable or saturated rows.
    pub states: usize,
    /// 16-bit words used by scores and their change masks.
    pub values: usize,
}

#[derive(Clone)]
pub struct QualityUbSolverContext {
    settings: SolverSettings,
    pub(super) interrupt_signal: utils::AtomicFlag,
    min_quality_lut: utils::MinQualityLut,
    durability_cost: u16,
    largest_progress_increase: u16,
    scale: ProgressScale,
}

impl QualityUbSolverContext {
    pub fn use_action(
        &self,
        state: ReducedState,
        action: ActionCombo,
    ) -> Option<(ReducedState, u16, u16)> {
        state.use_action(
            action,
            &self.settings,
            self.durability_cost,
            self.largest_progress_increase,
        )
    }

    pub fn use_virtual_ticker(&self, state: ReducedState) -> ReducedState {
        state.use_virtual_ticker(&self.settings, self.durability_cost)
    }

    /// States with less CP have no durability left and are therefore final.
    fn min_cp(&self) -> u16 {
        2 * self.durability_cost
    }
}

pub struct QualityUbSolver {
    context: QualityUbSolverContext,
    initial_state: ReducedState,
    table: Option<Compact<Template>>,
    stats: QualityUbSolverStats,
}

impl QualityUbSolver {
    pub fn new(mut settings: SolverSettings, interrupt_signal: utils::AtomicFlag) -> Self {
        let durability_cost = durability_cost(&settings.simulator_settings);
        let initial_reduced_state = {
            let initial_state = SimulationState::new(&settings.simulator_settings);
            ReducedState::from_state(initial_state, &settings, durability_cost)
        };
        let tricks_headroom = {
            let hs_allowed = settings
                .simulator_settings
                .is_action_allowed::<HeartAndSoul>();
            let tricks_allowed = settings
                .simulator_settings
                .is_action_allowed::<TricksOfTheTrade>();
            if hs_allowed && tricks_allowed {
                TricksOfTheTrade::CP_RESTORE
            } else {
                0
            }
        };
        settings.simulator_settings.max_cp = initial_reduced_state.cp + tricks_headroom;
        Self {
            context: QualityUbSolverContext {
                settings,
                interrupt_signal,
                min_quality_lut: utils::MinQualityLut::new(&settings),
                durability_cost,
                largest_progress_increase: utils::maximum_muscle_memory_utilization(
                    &settings.simulator_settings,
                ),
                scale: ProgressScale::new(&settings),
            },
            initial_state: initial_reduced_state,
            table: None,
            stats: QualityUbSolverStats::default(),
        }
    }

    pub fn precompute(&mut self) -> Result<(), SolverException> {
        let context = &self.context;
        let stop = &context.interrupt_signal;
        let (graph, limit) = TemplateGraph::explore(self.initial_state, context)?.into_graph();
        let min_cp = i32::from(context.min_cp() / 2);
        let rule = dp_tables::per_node(&graph, limit)
            .fill_order(|node, cp| cp + node.offset())
            .demand(context.scale.max_units)
            .max_plus(|actions, cp, progress, quality| {
                actions.best(|Transition { to, edge, gain }| {
                    let cost = -i32::from(edge.cp_change);
                    let required = min_cp.max((cost + 1).div_euclid(2));
                    let cp = cp.require(required) - cost.div_euclid(2);
                    let progress = progress.saturating_sub(context.scale.round_up(edge.progress));
                    let can_stop = progress.is_zero() & (edge.progress != 0);
                    gain * (quality(to, cp, progress) + done_if(can_stop))
                })
            })?;
        let cells = Capped {
            cap: context.settings.max_quality(),
        };
        let plan = rule
            .layout(&Scratch { bytes: 0, stop })?
            .earns(cells, |e| e.quality.into())?;
        drop(rule);
        drop(graph);
        let table = plan.fill_compact(stop, |template| {
            let least = context.min_quality_lut.get(template.effects);
            cells.cap.saturating_sub(least).into()
        })?;
        self.stats = QualityUbSolverStats {
            states: table.stored_rows(),
            values: table.stored_words(),
        };
        self.table = Some(table);
        Ok(())
    }

    /// Returns `None` if it can be shown that `state` cannot reach max Progress.
    /// May still return `Some(...)` even when it is impossible to reach max Progress.
    pub fn quality_upper_bound(
        &self,
        mut state: SimulationState,
    ) -> Result<Option<u16>, SolverException> {
        let mut required_progress = self.context.settings.max_progress() - state.progress;
        if state.effects.muscle_memory() != 0 {
            // Assume MuscleMemory can be used to its max potential and remove the effect to reduce the number of states that need to be solved.
            required_progress =
                required_progress.saturating_sub(self.context.largest_progress_increase);
            state.effects.set_muscle_memory(0);
        }

        let reduced_state =
            ReducedState::from_state(state, &self.context.settings, self.context.durability_cost);
        let table = self.table.as_ref().ok_or_else(|| {
            internal_error!(
                "Quality table has not been filled.",
                self.context.settings,
                reduced_state
            )
        })?;
        let node = table.place(&reduced_state.template).ok_or_else(|| {
            internal_error!(
                "Template missing from QualityUbSolver precompute.",
                self.context.settings,
                reduced_state
            )
        })?;
        let position = Position {
            node,
            budget: i32::from(reduced_state.cp / 2),
            demand: self.context.scale.round_up(required_progress),
        };
        let quality = u16::try_from(table.bound_at(position, -1)).ok();
        Ok(quality.map(|quality| {
            std::cmp::min(
                self.context.settings.max_quality(),
                state.quality.saturating_add(quality),
            )
        }))
    }

    pub fn runtime_stats(&self) -> QualityUbSolverStats {
        self.stats
    }
}

/// Calculates the CP cost to "magically" restore 5 durability
fn durability_cost(settings: &Settings) -> u16 {
    let max_durability_restore = (settings.max_durability.div_ceil(5) - 1).max(1);
    let mut cost = 100;
    if settings.is_action_allowed::<MasterMend>() {
        let cost_per_five = MasterMend::CP_COST / max_durability_restore.min(6);
        cost = std::cmp::min(cost, cost_per_five);
    }
    if settings.is_action_allowed::<Manipulation>() {
        let cost_per_five = Manipulation::CP_COST / 8;
        cost = std::cmp::min(cost, cost_per_five);
    }
    if settings.is_action_allowed::<ImmaculateMend>() {
        let cost_per_five = ImmaculateMend::CP_COST / max_durability_restore;
        cost = std::cmp::min(cost, cost_per_five);
    }
    cost
}
