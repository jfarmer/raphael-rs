use std::num::NonZeroU8;

use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::state::{ReducedState, ResourceUsage};
use crate::SolverSettings;

/// No effect lasts longer than this many steps, so larger budgets do not shorten any effect.
const MAX_EFFECT_DURATION: usize = 8;

pub type TemplateId = u32;

/// An action that can be used in a template.
#[derive(Debug, Clone, Copy)]
pub struct Transition {
    /// `None` if the synthesis ends.
    pub child: Option<TemplateId>,
    /// `child` with one less `cuq`, which is needed as well because of rounding.
    pub rounded_child: Option<TemplateId>,
    pub steps: u8,
    pub progress: u16,
    pub usage: ResourceUsage,
}

/// A template is a `ReducedState` without the step budget.
#[derive(Default, Clone)]
pub struct TemplateGraph {
    ids: FxHashMap<ReducedState, TemplateId>,
    states: Vec<ReducedState>,
    transitions: Vec<Option<Box<[Transition]>>>,
    /// For each short step budget, the first template of each group of templates that are equal
    /// once their effects are limited to the budget.
    limited_ids: [FxHashMap<ReducedState, TemplateId>; MAX_EFFECT_DURATION],
    limited: [Vec<Option<TemplateId>>; MAX_EFFECT_DURATION],
}

impl TemplateGraph {
    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn state(&self, id: TemplateId) -> ReducedState {
        self.states[id as usize]
    }

    pub fn transitions(&self, id: TemplateId) -> &[Transition] {
        self.transitions[id as usize].as_deref().unwrap_or_default()
    }

    /// Returns the template that stands for `state`, which must be limited to its step budget.
    pub fn find(&self, state: ReducedState) -> Option<TemplateId> {
        let ids = (self.limited_ids)
            .get(usize::from(state.steps_budget.get()))
            .unwrap_or(&self.ids);
        ids.get(&state.with_steps_budget(NonZeroU8::MAX)).copied()
    }

    /// Returns the template that stands for `id` when `steps_budget` steps are left.
    pub fn get_limited(&self, id: TemplateId, steps_budget: u8) -> Option<TemplateId> {
        match self.limited.get(usize::from(steps_budget)) {
            Some(limited) => limited.get(id as usize).copied().flatten(),
            None => Some(id),
        }
    }

    pub fn limit(&mut self, id: TemplateId, steps_budget: NonZeroU8) -> TemplateId {
        if let Some(limited) = self.get_limited(id, steps_budget.get()) {
            return limited;
        }
        let state = (self.state(id).limit_effects(steps_budget)).with_steps_budget(NonZeroU8::MAX);
        let budget = usize::from(steps_budget.get());
        let limited = *self.limited_ids[budget].entry(state).or_insert(id);
        if self.limited[budget].len() < self.states.len() {
            self.limited[budget].resize(self.states.len(), None);
        }
        self.limited[budget][id as usize] = Some(limited);
        limited
    }

    pub fn insert(&mut self, state: ReducedState) -> TemplateId {
        *self.ids.entry(state).or_insert_with(|| {
            self.states.push(state);
            self.transitions.push(None);
            (self.states.len() - 1) as TemplateId
        })
    }

    /// Uses each action once in each of `templates` that has no transitions yet.
    pub fn expand(&mut self, templates: &[TemplateId], settings: &SolverSettings) {
        let children: Vec<_> = (templates.par_iter())
            .filter(|&&id| self.transitions[id as usize].is_none())
            .map(|&id| {
                let children: Vec<_> = (self.state(id).transitions(settings))
                    .map(|(steps, child, usage)| {
                        let state = (!child.is_final(&settings.simulator_settings))
                            .then(|| ReducedState::from_state(child, NonZeroU8::MAX, settings));
                        (state, steps, child.progress, usage)
                    })
                    .collect();
                (id, children)
            })
            .collect();
        for (id, children) in children {
            let transitions = (children.into_iter())
                .map(|(child, steps, progress, usage)| Transition {
                    child: child.map(|child| self.insert(child)),
                    rounded_child: child.and_then(|child| {
                        let cuq = child.cuq.checked_sub(1)?;
                        Some(self.insert(ReducedState { cuq, ..child }))
                    }),
                    steps,
                    progress,
                    usage,
                })
                .collect();
            self.transitions[id as usize] = Some(transitions);
        }
    }
}
