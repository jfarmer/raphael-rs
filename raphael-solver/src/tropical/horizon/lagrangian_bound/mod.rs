//! An upper bound on the reward that a craft can still earn in a number of steps, by Lagrangian
//! relaxation: a macro can use more CP, durability, waits and Heart and Soul than the craft has,
//! but each unit costs reward.
mod any_length;
mod cutting_planes;
mod steps;
mod subproblem;

pub(super) use cutting_planes::Unreachable;
pub(super) use steps::{Edge, Requirement};

use super::{HorizonSettings, NoAnswer, Reason, Verdict};
use crate::SolverException;
use crate::tropical::{
    CellUpdates, SolveContext,
    bound_table::{BoundTable, Finished, FrozenBound},
    contour::quality_bound::QualityBoundPlan,
    report_invalid,
    state_block::States,
};
use cutting_planes::{CuttingPlanes, Stopped, SubproblemLimits, UNIT};
use dp_tables::{BuildError, memory::OutOfMemory};
use raphael_sim::{Effects, SimulationState};
use std::{num::NonZeroU8, ops::RangeInclusive};
use steps::{
    AFTER_NORMAL, AFTER_POOR, Missing, Places, Resources, TemplateGraph, UNRELIABLE_LEVELS,
};
use tropical_algebra::number::Number;
use wide::{CmpGt, CmpLt, i32x8};

pub struct LagrangianBound {
    planes: CuttingPlanes,
    candidate_lengths: RangeInclusive<u8>,
    contour_is_cheaper: bool,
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
        let mut planes = CuttingPlanes::new(graph, limits)?;
        let (candidate_lengths, stopped) =
            planes.find_candidate_lengths(context, settings, |work| {
                Ok(work > small_work && is_contour_cheaper(work)?)
            })?;
        Ok(Self {
            planes,
            candidate_lengths,
            contour_is_cheaper: stopped == Stopped::ContourIsCheaper,
        })
    }

    /// The new subproblems take at most `search_work` in the whole search.
    pub fn check_length(
        &mut self,
        context: &SolveContext<'_>,
        length: NonZeroU8,
        search_work: CellUpdates,
    ) -> Result<Verdict, SolverException> {
        self.planes.check_length(context, length.get(), search_work)
    }

    pub fn completion_bounds(
        &mut self,
        context: &SolveContext<'_>,
        length: NonZeroU8,
    ) -> Result<CompletionBounds<'_>, BuildError> {
        // The first action spends at least one step.
        let longest_child = length.get() - 1;
        (self.planes).solve_all_freeing_oldest(context, longest_child)?;
        Ok(CompletionBounds {
            bound: self,
            steps_left: length,
        })
    }

    pub fn first_length(&self) -> u8 {
        *self.candidate_lengths.start()
    }

    pub fn candidate_lengths(&self) -> impl Iterator<Item = NonZeroU8> + use<> {
        self.candidate_lengths.clone().filter_map(NonZeroU8::new)
    }

    pub fn contour_is_cheaper(&self) -> bool {
        self.contour_is_cheaper
    }

    pub fn requirement(&self) -> Requirement {
        self.planes.graph.roles.requirement
    }

    pub fn layer_size(&self) -> usize {
        self.planes.graph.exact.cells_per_budget()
    }

    pub fn free_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        self.planes.free_oldest_subproblem()
    }
}

/// The subproblems are solved for every length below `steps_left`.
pub struct CompletionBounds<'a> {
    bound: &'a mut LagrangianBound,
    steps_left: NonZeroU8,
}

impl CompletionBounds<'_> {
    pub fn layer_bound(&self) -> LayerBound<'_> {
        LayerBound {
            bound: self.bound,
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
        self.bound.planes.bytes()
    }

    pub fn free_unused_lengths(&mut self) {
        let longest_child = self.steps_left.get() - 1;
        self.bound.planes.free_lengths_above(longest_child);
    }

    pub fn free_unused_lengths_or_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        let bytes = self.bytes();
        self.free_unused_lengths();
        if self.bytes() < bytes {
            return Ok(());
        }
        self.bound.free_oldest_subproblem()
    }
}

/// For the children of the labels with `steps_left`.
#[derive(Clone, Copy)]
pub struct LayerBound<'a> {
    bound: &'a LagrangianBound,
    steps_left: NonZeroU8,
}

pub enum Child<'a> {
    Last,
    Unfinished(CompletionBound<'a>),
}

#[derive(Clone, Copy)]
pub struct CompletionBound<'a> {
    bound: &'a LagrangianBound,
    steps_left: NonZeroU8,
}

impl<'a> LayerBound<'a> {
    pub fn layer_size(self) -> usize {
        self.bound.layer_size()
    }

    pub fn requirement(self) -> Requirement {
        self.bound.requirement()
    }

    pub fn spent_work(self) -> CellUpdates {
        self.bound.planes.spent_work
    }

    #[inline]
    pub fn after(self, steps: NonZeroU8) -> Option<Child<'a>> {
        let left = self.steps_left.get().checked_sub(steps.get())?;
        Some(NonZeroU8::new(left).map_or(Child::Last, |steps_left| {
            Child::Unfinished(CompletionBound {
                bound: self.bound,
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
        let graph = &self.bound.planes.graph;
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
        let CompletionBound { bound, steps_left } = self.child;
        let graph = &bound.planes.graph;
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
            for subproblem in bound.planes.newest_first() {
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
        let graph = &self.bound.planes.graph;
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
        let graph = &self.bound.planes.graph;
        let progress = graph.progress_needed(state.effects) - i32::from(state.progress);
        let Missing { demand, reward } = graph.roles.missing(
            progress.max(0),
            (i32::from(graph.settings.max_quality()) - earned).max(0),
        );
        (self.bound.planes.newest_first()).all(|subproblem| {
            subproblem.completion_bound(state, length, places, demand) >= reward * UNIT
        })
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
