//! FFXIV crafting Lagrangian relaxation: relaxes CP, durability, waits and Heart & Soul with
//! multipliers chosen by Kelley's cutting-plane method (`tropical_algebra::lagrangian`).
mod any_length;
mod cutting_planes;
mod steps;
mod subproblem;

pub(super) use cutting_planes::{Multipliers, SubproblemLimits, Unreachable};
pub(super) use steps::Requirement;

use crate::{
    AtomicFlag,
    tropical::{
        CellUpdates, CheckedSettings,
        bound_table::{BoundTable, Finished, FrozenBound},
        state_block::States,
    },
};
use cutting_planes::{CuttingPlanes, UNIT};
use dp_tables::{
    BuildError, Interrupted, Refusal,
    memory::{MemoryBudget, OutOfMemory},
};
use raphael_sim::{Effects, SimulationState};
use std::num::NonZeroU8;
use steps::{
    AFTER_NORMAL, AFTER_POOR, Missing, Places, Resources, TemplateGraph, UNRELIABLE_LEVELS,
};
use tropical_algebra::number::Number;
use wide::{CmpGt, CmpLt, i32x8};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Impossible,
    Unknown,
}

/// FFXIV craft relaxation built on `tropical_algebra::lagrangian::LagrangianRelaxation`.
///
/// Knows nothing about Horizon's search schedule, Contour, or `SolveContext`.
pub struct MacroLagrangian {
    planes: CuttingPlanes,
    stop: AtomicFlag,
}

impl MacroLagrangian {
    /// Build the relaxation for `settings` and seed it with the zero-multiplier baseline.
    pub fn new(
        settings: CheckedSettings,
        requirement: Requirement,
        memory: &MemoryBudget,
        stop: AtomicFlag,
    ) -> Result<Self, BuildError> {
        let graph = TemplateGraph::new(settings, requirement, memory, &stop)?;
        let limits = SubproblemLimits::new(&graph).ok_or(Refusal::TooLarge)?;
        let mut planes = CuttingPlanes::new(graph, limits).map_err(|_| Refusal::TooLarge)?;
        planes.add_subproblem(Multipliers::ZERO)?;
        Ok(Self { planes, stop })
    }

    pub fn layer_size(&self) -> usize {
        self.planes.graph.exact.cells_per_budget()
    }

    pub fn change_count(&self) -> usize {
        self.planes.graph.change_count()
    }

    pub fn limits(&self) -> SubproblemLimits {
        self.planes.limits
    }

    pub fn subproblem_count(&self) -> usize {
        self.planes.relaxation.len()
    }

    pub fn solved_work(&self) -> CellUpdates {
        self.planes.solved_work()
    }

    /// DP cells filled since the last call.
    pub fn take_bound_values(&mut self) -> usize {
        std::mem::take(&mut self.planes.bound_values)
    }

    /// Extend retained subproblems to `length` until one rules it out.
    pub fn evaluate_length(&mut self, length: u8) -> Result<Verdict, BuildError> {
        self.planes.solve_until_one_rules_out(length, &self.stop)
    }

    /// Propose the next multiplier vector for `length` via Kelley's master LP.
    pub fn next_multipliers(&mut self, length: u8) -> Option<Multipliers> {
        self.planes
            .next_multipliers(length, &mut Vec::new())
            .map(|(multipliers, _)| multipliers)
    }

    pub fn add_subproblem(&mut self, multipliers: Multipliers) -> Result<(), BuildError> {
        self.planes.add_subproblem(multipliers)
    }

    /// Prove that no macro of any length reaches max quality (separate 9-resource relaxation).
    pub fn prove_unreachable(&self) -> Result<Option<Unreachable>, Interrupted> {
        cutting_planes::prove_max_quality_unreachable(&self.planes.graph, &self.stop)
    }

    /// The new subproblems take at most `work_limit` in the whole search.
    pub fn check_length(
        &mut self,
        length: NonZeroU8,
        work_limit: CellUpdates,
    ) -> Result<Verdict, Interrupted> {
        self.planes
            .check_length(length.get(), &self.stop, work_limit)
    }

    pub fn completion_bounds(
        &mut self,
        length: NonZeroU8,
    ) -> Result<CompletionBounds<'_>, BuildError> {
        // The first action spends at least one step.
        let longest_child = length.get() - 1;
        self.planes
            .solve_all_freeing_oldest(longest_child, &self.stop)?;
        Ok(CompletionBounds {
            planes: &mut self.planes,
            steps_left: length,
        })
    }

    pub fn free_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        self.planes.free_oldest_subproblem()
    }
}

/// The subproblems are solved for every length below `steps_left`.
pub struct CompletionBounds<'a> {
    planes: &'a mut CuttingPlanes,
    steps_left: NonZeroU8,
}

impl CompletionBounds<'_> {
    pub fn take_bound_values(&mut self) -> usize {
        std::mem::take(&mut self.planes.bound_values)
    }

    pub fn layer_bound(&self) -> LayerBound<'_> {
        LayerBound {
            planes: self.planes,
            steps_left: self.steps_left,
        }
    }

    pub fn shorten_to(&mut self, steps_left: NonZeroU8) {
        assert!(
            steps_left <= self.steps_left,
            "a length above `steps_left` may be freed"
        );
        self.steps_left = steps_left;
    }

    pub fn bytes(&self) -> usize {
        self.planes.bytes()
    }

    pub fn free_unused_lengths(&mut self) {
        let longest_child = self.steps_left.get() - 1;
        self.planes.free_lengths_above(longest_child);
    }

    pub fn free_unused_lengths_or_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        let bytes = self.bytes();
        self.free_unused_lengths();
        if self.bytes() < bytes {
            return Ok(());
        }
        self.planes.free_oldest_subproblem()
    }
}

/// For the children of the labels with `steps_left`.
#[derive(Clone, Copy)]
pub struct LayerBound<'a> {
    planes: &'a CuttingPlanes,
    steps_left: NonZeroU8,
}

pub enum Child<'a> {
    Last,
    Unfinished(CompletionBound<'a>),
}

#[derive(Clone, Copy)]
pub struct CompletionBound<'a> {
    planes: &'a CuttingPlanes,
    steps_left: NonZeroU8,
}

impl<'a> LayerBound<'a> {
    pub fn settings(self) -> CheckedSettings {
        self.planes.graph.settings
    }

    pub fn layer_size(self) -> usize {
        self.planes.graph.exact.cells_per_budget()
    }

    pub fn requirement(self) -> Requirement {
        self.planes.graph.roles.requirement
    }

    pub fn spent_work(self) -> CellUpdates {
        self.planes.spent_work
    }

    #[inline]
    pub fn after(self, steps: NonZeroU8) -> Option<Child<'a>> {
        let left = self.steps_left.get().checked_sub(steps.get())?;
        Some(NonZeroU8::new(left).map_or(Child::Last, |steps_left| {
            Child::Unfinished(CompletionBound {
                planes: self.planes,
                steps_left,
            })
        }))
    }
}

struct Cases {
    normal: Places,
    /// Always `None` without adversarial mode.
    poor: Option<Places>,
}

impl Cases {
    fn find(graph: &TemplateGraph, effects: Effects) -> Option<Self> {
        Some(Self {
            normal: graph.find(effects, AFTER_NORMAL)?,
            poor: (graph.settings.simulator_settings.adversarial)
                .then(|| graph.find(effects, AFTER_POOR))
                .flatten(),
        })
    }

    /// The cases are those of `UnreliableLevels::cases` for `UNRELIABLE_LEVELS`.
    #[inline]
    fn least(&self, states: &States, value: impl Fn(Places, i32x8) -> i32x8) -> i32x8 {
        let normal = value(self.normal, states.quality + states.unreliable_quality);
        let Some(poor) = self.poor else {
            return normal;
        };
        let has_poor = states.unreliable_quality.simd_gt(i32x8::ZERO);
        let excluded = normal.simd_lt(i32x8::ZERO);
        if !(has_poor & !excluded).any() {
            return normal;
        }
        has_poor.blend(normal.min(value(poor, states.quality)), normal)
    }
}

pub struct Frozen<'a> {
    child: CompletionBound<'a>,
    cases: Cases,
    effects: Effects,
    /// The progress that a state without progress needs besides the bonus of Muscle Memory.
    progress_needed: i32,
}

impl<'a> BoundTable for LayerBound<'a> {
    type Frozen = Frozen<'a>;

    fn freeze(self, effects: Effects, steps: NonZeroU8) -> Option<Frozen<'a>> {
        let Child::Unfinished(child) = self.after(steps)? else {
            return None;
        };
        let graph = &self.planes.graph;
        Some(Frozen {
            child,
            cases: Cases::find(graph, effects)?,
            effects,
            progress_needed: graph.progress_needed(effects),
        })
    }
}

impl FrozenBound for Frozen<'_> {
    /// `freeze` returns `None` if no steps are left, so a finished child is too short.
    const FINISHED: Finished = Finished::Drop;

    /// Negative if a subproblem excludes the state. In units of `1 / UNIT`.
    #[inline]
    fn upper(&self, states: States) -> i32x8 {
        let CompletionBound { planes, steps_left } = self.child;
        let graph = &planes.graph;
        let length = steps_left.get();
        let quality = i32x8::splat(graph.settings.max_quality().into());
        let progress = (i32x8::splat(self.progress_needed) - states.progress).at_least(0);
        let resources = Resources::from(states);
        self.cases.least(&states, |places, earned| {
            let Missing { demand, reward } =
                (graph.roles).missing(progress, (quality - earned).at_least(0));
            let demand = demand.to_array();
            let target = reward * UNIT;
            let mut excess = i32x8::MAX;
            for subproblem in planes.newest_first() {
                let walks = subproblem.longest_walks(length, places).cells_x8(demand);
                let held = subproblem.value_of_resources(resources, self.effects, length);
                excess = excess.min(i32x8::new(walks) + held - target);
                if excess.simd_lt(i32x8::ZERO).all() {
                    break;
                }
            }
            excess
        })
    }
}

impl CompletionBound<'_> {
    #[inline]
    pub fn steps_left(self) -> NonZeroU8 {
        self.steps_left
    }

    #[inline]
    pub fn allows(self, state: SimulationState) -> bool {
        let graph = &self.planes.graph;
        let allows = |(unreliable_level, more): (u8, i32)| {
            (graph.find(state.effects, unreliable_level)).is_none_or(|places| {
                self.places_allow(places, state, i32::from(state.quality) + more)
            })
        };
        let [a, b] = UNRELIABLE_LEVELS.cases(state.unreliable_quality);
        allows(a) && (a == b || allows(b))
    }

    #[inline]
    fn places_allow(self, places: Places, state: SimulationState, earned: i32) -> bool {
        let length = self.steps_left.get();
        let graph = &self.planes.graph;
        let progress = graph.progress_needed(state.effects) - i32::from(state.progress);
        let Missing { demand, reward } = graph.roles.missing(
            progress.max(0),
            (i32::from(graph.settings.max_quality()) - earned).max(0),
        );
        (self.planes.newest_first()).all(|subproblem| {
            subproblem.completion_bound(state, length, places, demand) >= reward * UNIT
        })
    }
}

#[cfg(test)]
mod tests;
