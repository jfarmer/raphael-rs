use crate::{
    SolverException, SolverSettings,
    actions::ActionCombo,
    macros::internal_error,
    utils::{self, ProgressScale, QualityCurve, QualityCurveBuilder},
};

use bump_scope::BumpPool;
use raphael_sim::*;
use rayon::prelude::*;

use super::{
    first_bound::{FirstBoundError, FirstBoundSolver},
    state::{ReducedState, Template},
    template_graph::{Node, TemplateGraph},
};

#[derive(Default, Debug, Clone, Copy)]
pub struct QualityUbSolverStats {
    pub states: usize,
    pub values: usize,
}

impl QualityUbSolverStats {
    fn add<'a, 'alloc: 'a>(
        &mut self,
        curves: impl Iterator<Item = &'a QualityCurve<'alloc, u16>>,
        scale: &ProgressScale,
    ) {
        for curve in curves {
            self.states += 1;
            self.values += curve.num_values(scale);
        }
    }
}

#[derive(Clone)]
pub struct QualityUbSolverContext<'alloc> {
    pub(super) allocator: &'alloc BumpPool,
    settings: SolverSettings,
    interrupt_signal: utils::AtomicFlag,
    min_quality_lut: utils::MinQualityLut,
    durability_cost: u16,
    largest_progress_increase: u16,
    pub(super) scale: ProgressScale,
}

impl<'alloc> QualityUbSolverContext<'alloc> {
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

    fn curve_index(&self, cp: u16) -> Option<usize> {
        Some(usize::from(cp.checked_sub(self.min_cp())? / 2))
    }

    fn max_useful_quality(&self, template: Template) -> u16 {
        let current_quality = self.min_quality_lut.get(template.effects);
        self.settings.max_quality().saturating_sub(current_quality)
    }

    /// `get_curve` returns the curve of the state with the given template and CP.
    pub(super) fn solve_state<'a, E: From<SolverException>>(
        &self,
        node: &Node,
        cp: u16,
        curve_builder: &'a mut QualityCurveBuilder<u16>,
        mut get_curve: impl FnMut(usize, u16) -> Result<QualityCurve<'alloc, u16>, E>,
    ) -> Result<QualityCurve<'a, u16>, E> {
        let max_useful_quality = self.max_useful_quality(node.template);
        curve_builder.clear();
        for edge in &node.edges {
            let Some(child_cp) = cp.checked_add_signed(edge.cp_change) else {
                continue;
            };
            let child_cp = child_cp.next_multiple_of(2);
            if child_cp >= self.min_cp() {
                let child_curve = get_curve(edge.child, child_cp)?;
                curve_builder.push(child_curve, edge.progress, edge.quality);
            } else if edge.progress != 0 {
                curve_builder.push_final(edge.progress, edge.quality);
            }
            if curve_builder.is_maximal(max_useful_quality) {
                break;
            }
        }
        let curve = curve_builder.finish(max_useful_quality).ok_or_else(|| {
            internal_error!(
                "QualityUbSolver state has no actions.",
                self.settings,
                node.template,
                cp
            )
        })?;
        Ok(curve)
    }

    fn is_maximal(&self, curve: QualityCurve<u16>, template: Template) -> bool {
        curve
            .get(self.settings.max_progress(), &self.scale)
            .is_some_and(|quality| quality >= self.max_useful_quality(template))
    }
}

/// The solved states of one template, in order of ascending CP.
struct SolvedTemplate<'alloc> {
    curves: Vec<QualityCurve<'alloc, u16>>,
    /// Whether more CP than that of the last curve has no benefit.
    is_maximal: bool,
}

impl<'alloc> SolvedTemplate<'alloc> {
    fn curve(&self, index: usize) -> Option<QualityCurve<'alloc, u16>> {
        let maximal_curve = self.curves.last().filter(|_| self.is_maximal);
        self.curves.get(index).or(maximal_curve).copied()
    }
}

/// Templates that can lead to each other and do not have all their curves yet.
struct UnsolvedGroup {
    ids: Vec<usize>,
    num_independent_layers: usize,
    /// All lower CP values are solved.
    cp: u16,
}

pub struct QualityUbSolver<'alloc> {
    context: QualityUbSolverContext<'alloc>,
    initial_state: ReducedState,
    graph: TemplateGraph,
    /// Has one entry for each node of `graph` once the graph is complete.
    solved_templates: Vec<SolvedTemplate<'alloc>>,
    /// The next group to solve is the last one.
    unsolved_groups: Vec<UnsolvedGroup>,
    is_precomputed: bool,
    stats: QualityUbSolverStats,
    first_bound_stats: QualityUbSolverStats,
}

impl<'alloc> QualityUbSolver<'alloc> {
    pub fn new(
        mut settings: SolverSettings,
        interrupt_signal: utils::AtomicFlag,
        allocator: &'alloc BumpPool,
    ) -> Self {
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
            if hs_allowed && tricks_allowed { 20 } else { 0 }
        };
        settings.simulator_settings.max_cp = initial_reduced_state.cp + tricks_headroom;
        Self {
            context: QualityUbSolverContext {
                allocator,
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
            graph: TemplateGraph::new(initial_reduced_state),
            solved_templates: Vec::new(),
            unsolved_groups: Vec::new(),
            is_precomputed: false,
            stats: QualityUbSolverStats::default(),
            first_bound_stats: QualityUbSolverStats::default(),
        }
    }

    /// Returns whether the bound of the initial state is max Quality. Also returns `false` if the
    /// full table is needed to find out.
    pub fn initial_state_is_maximal(&mut self) -> Result<bool, SolverException> {
        let mut solver = FirstBoundSolver::new(&self.context, &mut self.graph);
        let curve = solver.solve(TemplateGraph::INITIAL_ID, self.initial_state.cp);
        self.first_bound_stats
            .add(solver.curves(), &self.context.scale);
        match curve {
            Ok(curve) => Ok((self.context).is_maximal(curve, self.initial_state.template)),
            Err(FirstBoundError::TooMuchWork) => Ok(false),
            Err(FirstBoundError::Solver(error)) => Err(error),
        }
    }

    pub fn precompute(&mut self) -> Result<(), SolverException> {
        self.precompute_up_to(usize::MAX)?;
        Ok(())
    }

    /// Continues to precompute until the full table is known to take at least `work`.
    /// Resolving a template, solving a state and expanding a search node count as 1 each, because
    /// they all go over the same actions once.
    /// Returns `true` if this call has completed the table.
    pub fn precompute_up_to(&mut self, work: usize) -> Result<bool, SolverException> {
        if self.is_precomputed {
            return Ok(false);
        }
        while self.graph.nodes().len() + self.stats.states < work {
            if self.graph.resolve_next(&self.context) {
                continue;
            }
            if self.solved_templates.is_empty() {
                self.create_groups();
            }
            let Some(group) = self.unsolved_groups.pop() else {
                self.is_precomputed = true;
                return Ok(true);
            };
            self.solve_next_layers(group)?;
        }
        Ok(false)
    }

    fn create_groups(&mut self) {
        self.solved_templates = (self.graph.nodes().iter())
            .map(|node| {
                let last_index = self.context.curve_index(node.max_cp);
                SolvedTemplate {
                    curves: Vec::with_capacity(last_index.map_or(0, |index| index + 1)),
                    is_maximal: false,
                }
            })
            .collect();
        self.unsolved_groups = (self.graph.groups().into_iter().rev())
            .map(|ids| UnsolvedGroup {
                num_independent_layers: self.num_independent_layers(&ids),
                cp: self.context.min_cp(),
                ids,
            })
            .collect();
    }

    fn solve_next_layers(&mut self, mut group: UnsolvedGroup) -> Result<(), SolverException> {
        if self.context.interrupt_signal.is_set() {
            return Err(SolverException::Interrupted);
        }
        group.ids.retain(|&id| self.needs_curve(id, group.cp));
        if group.ids.is_empty() {
            return Ok(());
        }
        let cp_values: Vec<_> = (group.cp..=self.context.settings.max_cp())
            .step_by(2)
            .take(group.num_independent_layers)
            .collect();
        for (id, solved_layers) in self.solve_group(&group.ids, &cp_values)? {
            self.add_layers(id, solved_layers);
        }
        group.cp += 2 * cp_values.len() as u16;
        self.unsolved_groups.push(group);
        Ok(())
    }

    fn needs_curve(&self, id: usize, cp: u16) -> bool {
        cp <= self.graph.nodes()[id].max_cp && !self.solved_templates[id].is_maximal
    }

    /// The number of consecutive CP values for which states of `group` never lead to each other.
    /// Solving them together is faster because their children are next to each other in memory.
    fn num_independent_layers(&self, group: &[usize]) -> usize {
        let nodes = self.graph.nodes();
        let group_id = |id: usize| nodes[id].template.group_id();
        (group.iter())
            .flat_map(|&id| nodes[id].edges.iter().map(move |edge| (id, edge)))
            .filter(|(id, edge)| group_id(*id) == group_id(edge.child))
            .map(|(_, edge)| usize::from(edge.cp_change.min(0).unsigned_abs() / 2))
            .min()
            .unwrap_or(1)
            .max(1)
    }

    /// Requires that all earlier groups and all lower CP values are already solved.
    fn solve_group(
        &self,
        group: &[usize],
        cp_values: &[u16],
    ) -> Result<Vec<(usize, SolvedTemplate<'alloc>)>, SolverException> {
        let create_worker_data = || {
            (
                QualityCurveBuilder::new(&self.context.scale),
                self.context.allocator.get(),
            )
        };
        group
            .par_iter()
            .with_min_len(16)
            .map_init(create_worker_data, |(curve_builder, allocator), &id| {
                let node = &self.graph.nodes()[id];
                let mut solved_layers = SolvedTemplate {
                    curves: Vec::with_capacity(cp_values.len()),
                    is_maximal: false,
                };
                for &cp in cp_values.iter().take_while(|cp| **cp <= node.max_cp) {
                    let curve = (self.context)
                        .solve_state(node, cp, curve_builder, |id, cp| self.get_curve(id, cp))?;
                    solved_layers.curves.push(curve.copy_to(allocator));
                    if self.context.is_maximal(curve, node.template) {
                        solved_layers.is_maximal = true;
                        break;
                    }
                }
                Ok((id, solved_layers))
            })
            .collect()
    }

    fn add_layers(&mut self, id: usize, solved_layers: SolvedTemplate<'alloc>) {
        (self.stats).add(solved_layers.curves.iter(), &self.context.scale);
        let solved_template = &mut self.solved_templates[id];
        solved_template.curves.extend(solved_layers.curves);
        solved_template.is_maximal = solved_layers.is_maximal;
    }

    fn get_curve(&self, id: usize, cp: u16) -> Result<QualityCurve<'alloc, u16>, SolverException> {
        (self.context.curve_index(cp))
            .and_then(|index| self.solved_templates[id].curve(index))
            .ok_or_else(|| {
                internal_error!(
                    "State missing from QualityUbSolver precompute.",
                    self.context.settings,
                    self.graph.nodes()[id].template,
                    cp
                )
            })
    }

    /// Returns `None` if it can be shown that `state` cannot reach max Progress.
    /// May still return `Some(...)` even when it is impossible to reach max Progress.
    /// Always returns max Quality if the table is not completely precomputed.
    pub fn quality_upper_bound(
        &self,
        mut state: SimulationState,
    ) -> Result<Option<u16>, SolverException> {
        if !self.is_precomputed {
            return Ok(Some(self.context.settings.max_quality()));
        }

        let mut required_progress = self.context.settings.max_progress() - state.progress;
        if state.effects.muscle_memory() != 0 {
            // Assume MuscleMemory can be used to its max potential and remove the effect to reduce the number of states that need to be solved.
            required_progress =
                required_progress.saturating_sub(self.context.largest_progress_increase);
            state.effects.set_muscle_memory(0);
        }

        let reduced_state =
            ReducedState::from_state(state, &self.context.settings, self.context.durability_cost);
        let id = self.graph.get_id(reduced_state.template).ok_or_else(|| {
            internal_error!(
                "Template missing from QualityUbSolver precompute.",
                self.context.settings,
                reduced_state
            )
        })?;
        let curve = self.get_curve(id, reduced_state.cp)?;
        let quality = curve.get(required_progress, &self.context.scale);
        Ok(quality.map(|quality| {
            std::cmp::min(
                self.context.settings.max_quality(),
                state.quality.saturating_add(quality),
            )
        }))
    }

    pub fn runtime_stats(&self) -> QualityUbSolverStats {
        QualityUbSolverStats {
            states: self.first_bound_stats.states + self.stats.states,
            values: self.first_bound_stats.values + self.stats.values,
        }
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
