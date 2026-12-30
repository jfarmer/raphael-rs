use std::num::NonZeroU8;

use crate::{
    SolverException, SolverSettings,
    macros::internal_error,
    utils::{self, ProgressScale},
};

use dp_tables::{
    BuildError, Graph, Growing, Points, Position, Scratch, Shape, Transition, one_if as done_if,
};
use raphael_sim::*;
use rustc_hash::FxHashMap;

use super::state::{ResourceUsage, Template};

const MAX_PRICE_UPDATES: usize = 10;

#[derive(Default, Debug, Clone, Copy)]
pub struct StepLbSolverStats {
    /// Filled rows at the final set of prices.
    pub states: usize,
    /// Dense score cells across all those rows.
    pub values: usize,
}

#[derive(Clone, Copy, PartialEq)]
struct Edge {
    steps: u8,
    progress: u16,
    usage: ResourceUsage,
    can_end: bool,
}

/// The node of a state without durability is `None`.
type Node = Option<Template>;

struct StepGraph {
    horizon: u8,
    shape: Shape<Node, Edge>,
}

/// Prices in units of Quality.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Prices {
    cp: i32,
    /// Price of 5 durability.
    durability: i32,
    /// The best score of any action that restores durability, or 0 for doing nothing.
    restoration_score: i32,
}

impl Prices {
    fn new(cp: i32, durability: i32, restorations: &[(u16, u16)]) -> Self {
        let restoration_score = (restorations.iter())
            .map(|&(cp_cost, restored)| i32::from(restored) * durability - i32::from(cp_cost) * cp)
            .fold(0, i32::max);
        Self {
            cp,
            durability,
            restoration_score,
        }
    }

    fn score(&self, usage: &ResourceUsage) -> i32 {
        usage.quality - usage.cp * self.cp - usage.durability * self.durability
            + usage.restoration_steps * self.restoration_score
    }

    /// The price of the resources that `state` has.
    fn credit(&self, state: &SimulationState, step_budget: NonZeroU8) -> i32 {
        // The last action can spend 5 durability more than what is left.
        let mut durability = i32::from(state.durability.div_ceil(5)) + 1;
        durability += i32::from(state.effects.manipulation().min(step_budget.get() - 1));
        let trained_perfection = if state.effects.trained_perfection_active() {
            4 * self.durability
        } else if state.effects.trained_perfection_available() {
            // The step to activate it does not restore durability.
            (4 * self.durability - self.restoration_score).max(0)
        } else {
            0
        };
        i32::from(state.cp) * self.cp + durability * self.durability + trained_perfection
    }
}

pub struct StepLbSolver {
    settings: SolverSettings,
    interrupt_signal: utils::AtomicFlag,
    initial_state: SimulationState,
    /// CP cost and restored units of 5 durability of each allowed action.
    restorations: Vec<(u16, u16)>,
    prices: Prices,
    largest_progress_increase: u16,
    scale: ProgressScale,
    graph: Option<StepGraph>,
    table: Option<Growing<Node, Points>>,
    /// The highest step budget that is solved.
    solved_budget: u8,
    is_precomputed: bool,
}

impl StepLbSolver {
    pub fn new(mut settings: SolverSettings, interrupt_signal: utils::AtomicFlag) -> Self {
        let initial_state = SimulationState::new(&settings.simulator_settings);
        let restorations = restorations(&settings.simulator_settings);
        Template::optimize_settings(&mut settings.simulator_settings);
        Self {
            settings,
            interrupt_signal,
            initial_state,
            restorations,
            prices: Prices::default(),
            largest_progress_increase: utils::maximum_muscle_memory_utilization(
                &settings.simulator_settings,
            ),
            scale: ProgressScale::new(&settings),
            graph: None,
            table: None,
            solved_budget: 0,
            is_precomputed: false,
        }
    }

    #[cfg(test)]
    pub fn set_prices(&mut self, cp: i32, durability: i32) {
        self.prices = Prices::new(cp, durability, &self.restorations);
        self.table = None;
    }

    fn explore(&self, horizon: u8) -> Result<StepGraph, BuildError> {
        let settings = &self.settings;
        let root = Template::from_state(self.initial_state, settings);
        let stop = &self.interrupt_signal;
        let mut limits = FxHashMap::default();
        let bounded = horizon != u8::MAX;
        if bounded {
            limits.insert(root, horizon);
        }
        let graph = Graph::explore(Some(root), usize::MAX, stop, |node: Node, out| {
            let Some(template) = node else {
                // The remaining steps are not needed.
                let wait = Edge {
                    steps: 1,
                    progress: 0,
                    usage: ResourceUsage::default(),
                    can_end: true,
                };
                return out.to(None, wait);
            };
            let available = if bounded { limits[&template] } else { horizon };
            for (steps, child, usage) in template.transitions(settings) {
                if steps > available {
                    continue;
                }
                let edge = Edge {
                    steps,
                    progress: child.progress,
                    usage,
                    can_end: child.progress != 0,
                };
                if steps == available || child.is_final(&settings.simulator_settings) {
                    if edge.can_end {
                        out.to(None, edge);
                    }
                    continue;
                }
                let child = Template::from_state(child, settings);
                for variant in child.rounding_variants() {
                    if bounded {
                        // Discovery is breadth first. Even a multi-step combo uses at least one step.
                        limits.entry(variant).or_insert(available - 1);
                    }
                    if variant == child {
                        out.to(Some(child), edge);
                    } else {
                        out.include(Some(variant));
                    }
                }
            }
        })?;
        let scratch = Scratch { bytes: 0, stop };
        let shape = dp_tables::per_node(&graph, |node| {
            let left = node.and_then(|template| limits.get(&template).copied());
            left.unwrap_or(horizon).into()
        })
        .demand(self.scale.max_units)
        .max_plus(|actions, steps, progress, quality| {
            actions.best(|Transition { to, edge, gain }| {
                let steps = steps - edge.steps;
                let progress = progress.saturating_sub(self.scale.round_up(edge.progress));
                let can_stop = steps.is_zero() & progress.is_zero() & edge.can_end;
                gain * (quality(to, steps, progress) + done_if(can_stop))
            })
        })?
        .layout(&scratch)?;
        Ok(StepGraph { horizon, shape })
    }

    fn solve(&mut self, step_budget: u8, from_root: bool) -> Result<(), SolverException> {
        let horizon = match (from_root, step_budget) {
            (true, 0..=2) => 2,
            (true, 3..=4) => 4,
            _ => u8::MAX,
        };
        if self.graph.as_ref().is_none_or(|g| g.horizon < horizon) {
            self.graph = Some(self.explore(horizon)?);
            self.table = None;
        }
        if self.table.is_none() {
            let graph = self.graph.as_ref().expect("a horizon was selected");
            let plan = graph
                .shape
                .earns(Points, |edge| self.prices.score(&edge.usage))?;
            self.table = Some(plan.into_growing());
            self.solved_budget = 0;
        }
        if step_budget > self.solved_budget {
            let table = self.table.as_mut().expect("the table was just set");
            table.extend_to(step_budget.into(), &self.interrupt_signal)?;
            self.solved_budget = step_budget;
        }
        Ok(())
    }

    /// Starts without prices and adjusts them to tighten the bound of the initial state.
    pub fn precompute(&mut self) -> Result<(), SolverException> {
        let mut initial_step_lb = self.solve_step_lower_bound(self.initial_state, 0)?;
        let mut macros = Vec::new();
        for _ in 0..MAX_PRICE_UPDATES {
            let step_budget = NonZeroU8::new(initial_step_lb).unwrap();
            macros.extend(self.best_macro(step_budget));
            let prices = self.next_prices(&macros, step_budget);
            if prices == self.prices {
                break;
            }
            log::debug!("Step LB Solver: {prices:?} at {initial_step_lb} steps");
            self.prices = prices;
            self.table = None;
            initial_step_lb = self.solve_step_lower_bound(self.initial_state, initial_step_lb)?;
        }
        self.is_precomputed = true;
        Ok(())
    }

    /// Returns what a macro with the best score gains and spends.
    fn best_macro(&self, step_budget: NonZeroU8) -> Option<ResourceUsage> {
        if step_budget.get() > self.solved_budget {
            return None;
        }
        let start = Position {
            node: Some(Template::from_state(self.initial_state, &self.settings)),
            budget: step_budget.get().into(),
            demand: self.scale.max_units.into(),
        };
        let walk = self.table.as_ref()?.best_walk(start).ok()?;
        let graph = self.graph.as_ref()?.shape.graph();
        let mut macro_usage = ResourceUsage::default();
        for edge in walk.edges(graph) {
            macro_usage += edge.usage;
        }
        Some(macro_usage)
    }

    /// Returns the prices for which the best of `macros` is as bad as possible.
    fn next_prices(&self, macros: &[ResourceUsage], step_budget: NonZeroU8) -> Prices {
        let base_quality = i32::from(self.settings.base_quality());
        (0..=200)
            .step_by(2)
            .flat_map(|cp| {
                (0..=2000)
                    .step_by(10)
                    .map(move |durability| (cp, durability))
            })
            .map(|(cp_permille, durability_permille)| {
                Prices::new(
                    cp_permille * base_quality / 1000,
                    durability_permille * base_quality / 1000,
                    &self.restorations,
                )
            })
            .min_by_key(|prices| {
                let best_score = macros.iter().map(|usage| prices.score(usage)).max();
                best_score.unwrap_or(0) + prices.credit(&self.initial_state, step_budget)
            })
            .unwrap_or_default()
    }

    /// Extends the precomputed state space so that all states reachable within `total_budget`
    /// steps from the initial state are solved.
    pub fn extend_precompute(&mut self, total_budget: u8) -> Result<(), SolverException> {
        if self.is_precomputed && total_budget != u8::MAX {
            self.solve(total_budget, true)?;
        }
        Ok(())
    }

    /// Solves any states that are missing.
    pub fn solve_step_lower_bound(
        &mut self,
        state: SimulationState,
        hint: u8,
    ) -> Result<u8, SolverException> {
        let mut hint = hint.max(1);
        loop {
            self.solve(hint, state == self.initial_state)?;
            let step_lb = self.step_lower_bound(state, hint)?;
            if step_lb <= self.solved_budget || step_lb == u8::MAX {
                return Ok(step_lb);
            }
            hint = step_lb;
        }
    }

    /// This function never solves any states. It only looks up already-solved states. If every step
    /// budget that is solved is too low, the next one is returned.
    pub fn step_lower_bound(
        &self,
        mut state: SimulationState,
        hint: u8,
    ) -> Result<u8, SolverException> {
        if self.interrupt_signal.is_set() {
            return Err(SolverException::Interrupted);
        }
        if !state.effects.quality_actions_allowed() && state.quality < self.settings.max_quality() {
            return Ok(u8::MAX);
        }
        let mut required_progress = self.settings.max_progress() - state.progress;
        if state.effects.muscle_memory() != 0 {
            // Assume MuscleMemory can be used to its max potential and remove the effect
            // to reduce the number of states that need to be solved.
            required_progress = required_progress.saturating_sub(self.largest_progress_increase);
            state.effects.set_muscle_memory(0);
        }
        let hint = hint.max(1);
        let Some(table) = self.table.as_ref().map(Growing::table) else {
            return Ok(hint);
        };
        let template = Template::from_state(state, &self.settings);
        let Some(node) = (table.find(&Some(template))).and_then(|node| table.place(node)) else {
            if self.graph.as_ref().is_some_and(|g| g.horizon < u8::MAX) {
                return Ok(hint);
            }
            return Err(internal_error!(
                "Template missing from StepLbSolver.",
                self.settings,
                template
            ));
        };
        let demand = self.scale.round_up(required_progress);
        let missing_quality = i32::from(self.settings.max_quality()) - i32::from(state.quality);
        let is_enough = |step_budget: NonZeroU8| {
            let budget = step_budget.get().into();
            let position = Position {
                node,
                budget,
                demand,
            };
            let score = table.bound_at(position, i32::MIN);
            score != i32::MIN && score + self.prices.credit(&state, step_budget) >= missing_quality
        };
        let mut budgets = (hint..=self.solved_budget).filter_map(NonZeroU8::new);
        let next = hint.max(self.solved_budget.saturating_add(1));
        Ok(budgets
            .find(|&steps| is_enough(steps))
            .map_or(next, NonZeroU8::get))
    }

    pub fn runtime_stats(&self) -> StepLbSolverStats {
        let values = self.table.as_ref().map_or(0, Growing::filled_cells);
        StepLbSolverStats {
            states: values / (usize::from(self.scale.max_units) + 1),
            values,
        }
    }
}

/// CP cost and restored units of 5 durability of each allowed action.
fn restorations(settings: &Settings) -> Vec<(u16, u16)> {
    // At least 5 durability is left before restoring, so the rest is the most to be restored.
    let max_restored = settings.max_durability.div_ceil(5) - 1;
    let mut restorations = Vec::new();
    if settings.is_action_allowed::<MasterMend>() {
        restorations.push((MasterMend::CP_COST, max_restored.min(6)));
    }
    if settings.is_action_allowed::<Manipulation>() {
        restorations.push((Manipulation::CP_COST, 8));
    }
    if settings.is_action_allowed::<ImmaculateMend>() {
        restorations.push((ImmaculateMend::CP_COST, max_restored));
    }
    restorations
}

#[test]
fn short_horizons_give_the_full_graphs_root_bounds() {
    let settings = SolverSettings {
        simulator_settings: Settings {
            max_progress: 800,
            max_quality: 1200,
            max_durability: 40,
            max_cp: 540,
            base_progress: 200,
            base_quality: 300,
            job_level: 100,
            allowed_actions: crate::test_utils::WITH_SPECIALIST_ACTIONS.add(Action::TrainedEye),
            adversarial: true,
            backload_progress: false,
            stellar_steady_hand_charges: 1,
        },
        allow_non_max_quality_solutions: true,
    };
    let solver = StepLbSolver::new(settings, utils::AtomicFlag::new());
    let state = solver.initial_state;
    let root = Some(Template::from_state(state, &solver.settings));
    let full = solver.explore(u8::MAX).unwrap();
    let table = |graph: &StepGraph, prices: Prices, budget: u8| {
        let mut t = graph
            .shape
            .earns(Points, |edge| prices.score(&edge.usage))
            .unwrap()
            .into_growing();
        t.extend_to(budget.into(), &solver.interrupt_signal)
            .unwrap();
        t
    };
    for limit in [1, 2, 4] {
        let short = solver.explore(limit).unwrap();
        assert!(short.shape.graph().node_count() < full.shape.graph().node_count());
        for prices in [Prices::default(), Prices::new(8, 96, &solver.restorations)] {
            let actual = table(&short, prices, limit);
            let expected = table(&full, prices, limit);
            for budget in 1..=limit {
                for demand in 0..=solver.scale.max_units {
                    let pos = Position {
                        node: root,
                        budget: budget.into(),
                        demand: demand.into(),
                    };
                    assert_eq!(
                        actual.table().bound(pos),
                        expected.table().bound(pos),
                        "{pos:?}"
                    );
                }
            }
        }
    }
}
