//! Whether a label can still be completed in the steps that it has left.
use super::{
    LagrangianBound,
    multipliers::UNIT,
    state::{Missing, Requirement, Resources},
    template_graph::{AFTER_NORMAL, AFTER_POOR, Places, TemplateGraph, UNRELIABLE_LEVELS},
};
use crate::tropical::{
    CellUpdates,
    bound_table::{BoundTable, Finished, FrozenBound},
    state_block::States,
};
use dp_tables::memory::OutOfMemory;
use raphael_sim::{Effects, SimulationState};
use std::num::NonZeroU8;
use tropical_algebra::number::Number;
use wide::{CmpGt, CmpLt, i32x8};

/// The subproblems are solved for every length below `steps_left`.
pub struct SolvedLengths<'a> {
    pub(super) bound: &'a mut LagrangianBound,
    steps_left: NonZeroU8,
}

impl<'a> SolvedLengths<'a> {
    pub(super) fn new(bound: &'a mut LagrangianBound, steps_left: NonZeroU8) -> Self {
        Self { bound, steps_left }
    }

    pub fn layer_bound(&self) -> LayerBound<'_> {
        LayerBound {
            bound: self.bound,
            steps_left: self.steps_left,
        }
    }

    pub fn shorten_to(&mut self, steps_left: NonZeroU8) {
        assert!(
            steps_left <= self.steps_left,
            "longer lengths may not be solved"
        );
        self.steps_left = steps_left;
    }

    /// Includes the graph.
    pub fn bytes(&self) -> usize {
        self.bound.dual.bytes()
    }

    pub fn free_unused_lengths(&mut self) {
        let longest_child = self.steps_left.get() - 1;
        self.bound.dual.free_lengths_above(longest_child);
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
    pub(super) bound: &'a LagrangianBound,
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
        self.bound.spent_work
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
            poor: (graph.model.settings.simulator_settings.adversarial)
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
        let graph = &self.bound.dual.graph;
        Some(Frozen {
            child,
            cases: Cases::find(graph, effects)?,
            effects,
            progress_needed: graph.model.progress_needed(effects),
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
        let model = &bound.dual.graph.model;
        let length = steps_left.get();
        let quality = i32x8::splat(model.settings.max_quality().into());
        let progress = (i32x8::splat(self.progress_needed) - states.progress).at_least(0);
        let resources = Resources::from(states);
        self.cases.least(&states, |places, earned| {
            let Missing { demand, reward } =
                (model.terms).missing(progress, (quality - earned).at_least(0));
            let demand = demand.to_array();
            let target = reward * UNIT;
            let mut excess = i32x8::MAX;
            for subproblem in bound.dual.newest_first() {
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
        let graph = &self.bound.dual.graph;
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
        let model = &self.bound.dual.graph.model;
        let progress = model.progress_needed(state.effects) - i32::from(state.progress);
        let Missing { demand, reward } = model.terms.missing(
            progress.max(0),
            (i32::from(model.settings.max_quality()) - earned).max(0),
        );
        (self.bound.dual.newest_first()).all(|subproblem| {
            subproblem.completion_bound(state, length, places, demand) >= reward * UNIT
        })
    }
}
