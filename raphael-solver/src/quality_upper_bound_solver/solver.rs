use std::collections::BinaryHeap;

use crate::{
    SolverException, SolverSettings,
    actions::FULL_SEARCH_ACTIONS,
    macros::internal_error,
    utils::{self, ProgressScale, QualityCurve, QualityCurveBuilder},
};

use bump_scope::{BumpPool, BumpPoolGuard};
use raphael_sim::*;
use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use rustc_hash::FxHashMap;

use super::state::ReducedState;

#[derive(Default, Debug, Clone, Copy)]
pub struct QualityUbSolverStats {
    pub states: usize,
    pub values: usize,
}

#[derive(Clone)]
struct QualityUbSolverContext<'alloc> {
    allocator: &'alloc BumpPool,
    settings: SolverSettings,
    interrupt_signal: utils::AtomicFlag,
    iq_quality_lut: [u16; 11],
    durability_cost: u16,
    largest_progress_increase: u16,
    scale: ProgressScale,
    initial_template_data: TemplateData,
    initial_reduced_cp: u16,
}

impl QualityUbSolverContext<'_> {
    /// Returns the transition of each action that can be used at max CP.
    /// `template_index` returns the index of a template, and adds the template if it is new.
    fn transitions(
        &self,
        data: TemplateData,
        mut template_index: impl FnMut(TemplateData) -> u32,
    ) -> Box<[Transition]> {
        let max_cp = self.settings.max_cp();
        let mut settings = self.settings;
        // Don't limit the CP restored by TricksOfTheTrade.
        settings.simulator_settings.max_cp = u16::MAX;
        let state = ReducedState {
            cp: max_cp,
            compressed_unreliable_quality: data.compressed_unreliable_quality,
            effects: data.effects,
        };
        FULL_SEARCH_ACTIONS
            .into_iter()
            .filter_map(|action| {
                let (new_state, progress, quality) = state.use_action(
                    action,
                    &settings,
                    self.durability_cost,
                    self.largest_progress_increase,
                )?;
                Some(Transition {
                    record_index: template_index(TemplateData::new(
                        new_state.effects,
                        new_state.compressed_unreliable_quality,
                    )),
                    cp_cost: max_cp.wrapping_sub(new_state.cp).cast_signed(),
                    progress,
                    quality,
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default)]
struct TemplateRecord<'alloc> {
    /// Indexed by `(cp - min_solved_cp) / 2`
    slots: Vec<Option<QualityCurve<'alloc, u16>>>,
    /// Minimum CP at which the template reaches max Progress and max Quality,
    /// or `None` if it never does.
    ///
    /// This also takes into account the minimum existing Quality of the state (e.g. a template with 10 Inner Quiet must already have some Quality, so it's not necessary for the template to reach max Quality on its own).
    required_cp_for_max: Option<u16>,
}

/// The result of using an action on a template. It is the same for every CP value with which the
/// action can be used.
#[derive(Debug, Clone, Copy)]
struct Transition {
    /// Index into `records`.
    record_index: u32,
    /// Negative if the action restores CP.
    cp_cost: i16,
    progress: u16,
    quality: u16,
}

impl Transition {
    /// Returns `None` if `cp` is not enough to use the action.
    /// The result is rounded up because templates are only solved for even CP values.
    fn new_cp(&self, cp: u16) -> Option<u16> {
        Some(cp.checked_sub_signed(self.cp_cost)?.next_multiple_of(2))
    }
}

pub struct QualityUbSolver<'alloc> {
    context: QualityUbSolverContext<'alloc>,
    /// Indices into `records`.
    templates: FxHashMap<TemplateData, u32>,
    records: Vec<TemplateRecord<'alloc>>,
    stats: QualityUbSolverStats,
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
                iq_quality_lut: utils::compute_iq_quality_lut(&settings),
                durability_cost,
                largest_progress_increase: utils::maximum_muscle_memory_utilization(
                    &settings.simulator_settings,
                ),
                scale: ProgressScale::new(&settings),
                initial_template_data: TemplateData::new(
                    initial_reduced_state.effects,
                    initial_reduced_state.compressed_unreliable_quality,
                ),
                initial_reduced_cp: initial_reduced_state.cp,
            },
            templates: FxHashMap::default(),
            records: Vec::new(),
            stats: QualityUbSolverStats::default(),
        }
    }

    fn generate_precompute_templates(&self) -> (Vec<Template>, FxHashMap<TemplateData, u32>) {
        let mut templates = Vec::<Template>::new();
        let mut template_indices = FxHashMap::<TemplateData, u32>::default();
        let mut heap = BinaryHeap::<(u16, u32)>::default();

        let mut template_index = |templates: &mut Vec<Template>, data| {
            *template_indices.entry(data).or_insert_with(|| {
                let index = templates.len() as u32;
                templates.push(Template::new(index, data));
                index
            })
        };

        heap.push((
            self.context.initial_reduced_cp,
            template_index(&mut templates, self.context.initial_template_data),
        ));

        while let Some((cp, index)) = heap.pop() {
            let template = &mut templates[index as usize];
            if cp <= template.max_instantiated_cp {
                continue;
            }
            template.max_instantiated_cp = cp;
            let data = template.data;
            let mut transitions = std::mem::take(&mut template.transitions);
            if transitions.is_empty() {
                transitions = self
                    .context
                    .transitions(data, |data| template_index(&mut templates, data));
            }
            let mut push_successor = |templates: &mut Vec<Template>, cp, data: TemplateData| {
                // Need to cover `cuq - 1` as well because of rounding.
                let cuq = data.compressed_unreliable_quality;
                for cuq in cuq.saturating_sub(1)..=cuq {
                    let index = template_index(templates, TemplateData::new(data.effects, cuq));
                    if cp > templates[index as usize].max_instantiated_cp {
                        heap.push((cp, index));
                    }
                }
            };
            for transition in &transitions {
                if let Some(new_cp) = transition.new_cp(cp) {
                    let new_data = templates[transition.record_index as usize].data;
                    push_successor(&mut templates, new_cp, new_data);
                }
            }
            let state = templates[index as usize].instantiate(cp);
            let new_state =
                state.use_virtual_ticker(&self.context.settings, self.context.durability_cost);
            let new_data =
                TemplateData::new(new_state.effects, new_state.compressed_unreliable_quality);
            push_successor(&mut templates, new_state.cp, new_data);
            templates[index as usize].transitions = transitions;
        }

        (templates, template_indices)
    }

    fn min_solved_cp(&self) -> u16 {
        2 * self.context.durability_cost
    }

    fn lookup_slot(&self, record_index: u32, cp: u16) -> Option<QualityCurve<'alloc, u16>> {
        let record = &self.records[record_index as usize];
        let cp = record
            .required_cp_for_max
            .map_or(cp, |required_cp| cp.min(required_cp));
        let index = usize::from(cp.checked_sub(self.min_solved_cp())? / 2);
        *record.slots.get(index)?
    }

    pub fn precompute(&mut self) -> Result<(), SolverException> {
        let min_solved_cp = self.min_solved_cp();
        let (mut all_templates, template_indices) = self.generate_precompute_templates();

        self.templates = template_indices;
        self.records = all_templates
            .iter()
            .map(|template| {
                let num_slots = 1 + template
                    .max_instantiated_cp
                    .saturating_sub(min_solved_cp)
                    .div_ceil(2);
                TemplateRecord {
                    slots: vec![None; usize::from(num_slots)],
                    required_cp_for_max: None,
                }
            })
            .collect();

        // States are computed in order of less CP to more CP.
        // States currently being computed assume that child states have already been computed.
        // This is the reason why states with HeartAndSoul and QuickInnovation available must be computed separately.
        // HeartAndSoul enables the use of TricksOfTrade, which restores CP.
        // QuickInnovation requires no CP (and no durability, so durability cost in terms of CP is 0).
        all_templates.sort_unstable_by_key(|template| remaining_uses(template.data.effects));
        for templates in all_templates
            .chunk_by(|a, b| remaining_uses(a.data.effects) == remaining_uses(b.data.effects))
        {
            let mut templates: Vec<_> = templates.iter().collect();
            // 2 * durability_cost is the minimum CP a state must have to not be considered "final".
            // See `ReducedState::is_final` for details.
            for cp in (min_solved_cp..=self.context.settings.max_cp()).step_by(2) {
                if self.context.interrupt_signal.is_set() {
                    return Err(SolverException::Interrupted);
                }
                // Drop the templates that don't need to be solved with this much CP.
                templates.retain(|template| {
                    let record = &self.records[template.record_index as usize];
                    cp <= template.max_instantiated_cp && record.required_cp_for_max.is_none()
                });
                if templates.is_empty() {
                    break;
                }
                let solved_states = templates
                    .par_iter()
                    // Avoid initializing too many builders and allocators.
                    .with_min_len(16)
                    .map_init(
                        || {
                            (
                                QualityCurveBuilder::new(&self.context.scale),
                                self.context.allocator.get(),
                            )
                        },
                        |(curve_builder, allocator), template| -> Result<_, SolverException> {
                            let (curve, template_is_maximal) = self.solve_precompute_state(
                                curve_builder,
                                allocator,
                                template,
                                cp,
                            )?;
                            Ok((template.record_index, curve, template_is_maximal))
                        },
                    )
                    .collect::<Result<Vec<_>, SolverException>>()?;
                self.stats.states += solved_states.len();
                for (record_index, curve, template_is_maximal) in solved_states {
                    self.stats.values += curve.num_values(&self.context.scale);
                    let record = &mut self.records[record_index as usize];
                    let index = usize::from((cp - min_solved_cp) / 2);
                    record.slots[index] = Some(curve);
                    if template_is_maximal {
                        record.required_cp_for_max = Some(cp);
                    }
                }
            }
        }
        Ok(())
    }

    /// Also returns whether the template is "maximal".
    /// A template is "maximal" if there is no benefit of solving it with higher CP
    fn solve_precompute_state(
        &self,
        curve_builder: &mut QualityCurveBuilder<u16>,
        allocator: &BumpPoolGuard<'alloc>,
        template: &Template,
        cp: u16,
    ) -> Result<(QualityCurve<'alloc, u16>, bool), SolverException> {
        let state = template.instantiate(cp);
        let max_useful_quality =
            self.context.settings.max_quality().saturating_sub(
                self.context.iq_quality_lut[usize::from(state.effects.inner_quiet())],
            );
        curve_builder.clear();
        for transition in &template.transitions {
            let Some(new_cp) = transition.new_cp(cp) else {
                continue;
            };
            if !ReducedState::is_final(new_cp, self.context.durability_cost) {
                if let Some(child_curve) = self.lookup_slot(transition.record_index, new_cp) {
                    curve_builder.push(child_curve, transition.progress, transition.quality);
                } else {
                    return Err(internal_error!(
                        "Required precompute state does not exist.",
                        self.context.settings,
                        state,
                        transition
                    ));
                }
            } else if transition.progress != 0 {
                curve_builder.push_final(transition.progress, transition.quality);
            }
            if curve_builder.is_maximal(max_useful_quality) {
                break;
            }
        }
        let template_is_maximal = curve_builder.is_maximal(max_useful_quality);
        curve_builder
            .finish(max_useful_quality)
            .map(|curve| (curve.copy_to(allocator), template_is_maximal))
            .ok_or_else(|| {
                internal_error!(
                    "QualityUbSolver state has no actions.",
                    self.context.settings,
                    state
                )
            })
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

        let template_data = TemplateData::new(
            reduced_state.effects,
            reduced_state.compressed_unreliable_quality,
        );
        let record_index = self.templates.get(&template_data).copied();
        if let Some(record_index) = record_index
            && let Some(required_cp_for_max) =
                self.records[record_index as usize].required_cp_for_max
            && reduced_state.cp >= required_cp_for_max
        {
            let reduced_state = ReducedState {
                cp: required_cp_for_max,
                ..reduced_state
            };
            if let Some(curve) = self.lookup_slot(record_index, reduced_state.cp)
                && let Some(quality) =
                    curve.get(self.context.settings.max_progress(), &self.context.scale)
                && quality.saturating_add(state.quality) >= self.context.settings.max_quality()
            {
                return Ok(Some(self.context.settings.max_quality()));
            } else {
                return Err(internal_error!(
                    "Maximal template list is inconsistent with actual solved states.",
                    self.context.settings,
                    reduced_state
                ));
            }
        }

        let curve = record_index
            .and_then(|record_index| self.lookup_slot(record_index, reduced_state.cp))
            .ok_or_else(|| {
                internal_error!(
                    "State missing from QualityUbSolver precompute.",
                    self.context.settings,
                    reduced_state
                )
            })?;
        let quality = curve.get(required_progress, &self.context.scale);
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

/// `LimitedUse::TrainedPerfection` is missing because `ReducedState` never has any uses of it.
fn remaining_uses(effects: Effects) -> [u8; 3] {
    [
        LimitedUse::HeartAndSoul,
        LimitedUse::QuickInnovation,
        LimitedUse::StellarSteadyHand,
    ]
    .map(|limited_use| effects.remaining_uses(limited_use))
}

/// Calculates the CP cost to "magically" restore 5 durability
fn durability_cost(settings: &Settings) -> u16 {
    let mut cost = 100;
    if settings.is_action_allowed::<MasterMend>() {
        let cost_per_five =
            MasterMend::CP_COST / std::cmp::min(6, settings.max_durability.div_ceil(5) - 1);
        cost = std::cmp::min(cost, cost_per_five);
    }
    if settings.is_action_allowed::<Manipulation>() {
        let cost_per_five = Manipulation::CP_COST / 8;
        cost = std::cmp::min(cost, cost_per_five);
    }
    if settings.is_action_allowed::<ImmaculateMend>() {
        let cost_per_five = ImmaculateMend::CP_COST / (settings.max_durability.div_ceil(5) - 1);
        cost = std::cmp::min(cost, cost_per_five);
    }
    cost
}

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Ord, Eq, Hash)]
struct TemplateData {
    effects: Effects,
    compressed_unreliable_quality: u8,
}

impl TemplateData {
    pub fn new(effects: Effects, compressed_unreliable_quality: u8) -> Self {
        Self {
            effects,
            compressed_unreliable_quality,
        }
    }
}

struct Template {
    /// The maximum amount of CP the template can be instantiated with.
    ///
    /// The purpose of this limit is to avoid instantiating unreachable states.
    /// For example, if the solve configuration has a max CP of 500, then instantiating a template with Waste Not II at 450 CP is not useful as the instantiated state cannot be reached from the initial state using any action sequence.
    max_instantiated_cp: u16,

    /// Index into `records`.
    record_index: u32,

    data: TemplateData,

    /// Empty until the template is first visited.
    transitions: Box<[Transition]>,
}

impl Template {
    pub fn new(record_index: u32, data: TemplateData) -> Self {
        Self {
            max_instantiated_cp: 0,
            record_index,
            data,
            transitions: Box::default(),
        }
    }

    pub fn instantiate(&self, cp: u16) -> ReducedState {
        ReducedState {
            cp,
            compressed_unreliable_quality: self.data.compressed_unreliable_quality,
            effects: self.data.effects,
        }
    }
}
