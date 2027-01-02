//! At one fixed length, every finish reaches max quality. Minimize its duration.
use super::{
    AtLength, BoundTiming, HorizonSolver, LabelCounts, NoAnswer,
    expand::{CHUNK, Expansion, PART, into_parts},
    lagrangian_bound::{CompletionBounds, Requirement},
    optional,
    pareto_front::{Label, WasteNotRule},
    progress_bound::{ProgressGraph, ProgressInSteps},
    quality_bound_is_due, search_work,
};
use crate::{
    SolverException,
    tropical::{
        CheckedSettings, Score, Solution, SolveContext,
        bound_table::most_child_bytes,
        contour::quality_bound::QualityBound,
        layer::{Pending, copy_bytes},
        polyfill,
        trace::Trace,
    },
    utils::ScopedTimer,
};
use dp_tables::memory::{Buffer, MemoryBudget, OutOfMemory, Reservation};
use raphael_sim::SimulationState;
use rayon::prelude::*;
use std::{cell::OnceCell, num::NonZeroU8};

pub(super) struct FixedLength<'a> {
    steps: NonZeroU8,
    context: &'a SolveContext<'a>,
    waste_not_rule: WasteNotRule,
    timing: BoundTiming,
    completion_bounds: CompletionBounds<'a>,
    progress_graph: &'a mut Option<ProgressGraph>,
    progress_bound: &'a OnceCell<Option<ProgressInSteps>>,
    frontier: Frontier,
}

struct Frontier {
    pending: Pending<Label>,
    trace: Trace,
    _children: Reservation,
    counts: LabelCounts,
    written_bytes: usize,
}

fn count(parts: &[Buffer<Label>]) -> usize {
    parts.iter().map(|part| part.len()).sum()
}

impl<'a> FixedLength<'a> {
    pub(super) fn new(
        solver: &'a mut HorizonSolver<'_>,
        steps: NonZeroU8,
    ) -> Result<Self, NoAnswer> {
        let context = solver.context;
        let settings = context.settings();
        let mut completion_bounds = solver.bound.completion_bounds(steps)?;
        context.count_bound_values(completion_bounds.take_bound_values());
        let frontier = Frontier::new(settings, context.memory())?;
        context.count_generated(1);
        Ok(Self {
            steps,
            context,
            waste_not_rule: WasteNotRule::new(&settings.simulator_settings),
            timing: solver.timing,
            completion_bounds,
            progress_graph: &mut solver.progress_graph,
            progress_bound: &solver.progress_bound,
            frontier,
        })
    }

    fn steps_left(&self) -> NonZeroU8 {
        NonZeroU8::new(self.steps.get() - self.frontier.pending.next_depth() as u8)
            .expect("next_depth stays below steps")
    }

    pub(super) fn make_room_for_next_layer(&mut self, fastest: Option<Label>) {
        self.completion_bounds.shorten_to(self.steps_left());
        let refill_is_cheap = self.completion_bounds.bytes() < self.frontier.written_bytes;
        if refill_is_cheap {
            self.completion_bounds.free_unused_lengths();
        }
        while self.context.memory().left() + self.frontier.pending.bytes_freed_by_advance()
            < self.frontier.next_layer_bytes()
        {
            if self.free_memory(fastest).is_err() {
                break;
            }
        }
    }

    pub(super) fn next_layer(&mut self) -> Result<Vec<Buffer<Label>>, SolverException> {
        if self.context.stop().is_set() {
            return Err(SolverException::Interrupted);
        }
        let (_, layer) = self.frontier.pending.advance().into_depth_and_layer();
        let layer = layer.prune(self.waste_not_rule, PART)?;
        let parts = into_parts(layer, self.context.memory())?;
        self.frontier.record_size(count(&parts));
        Ok(parts)
    }

    pub(super) fn needs_progress_bound(&self, parts: &[Buffer<Label>]) -> bool {
        let bound = self.completion_bounds.layer_bound();
        bound.requirement() == Requirement::Quality
            && self.context.expanded_labels() + count(parts) > 4 * bound.layer_size()
    }

    pub(super) fn get_or_build_progress_bound(
        &mut self,
    ) -> Result<Option<&'a ProgressInSteps>, SolverException> {
        let table = match self.progress_bound.get() {
            Some(table) => table,
            None => {
                let _timer = ScopedTimer::new("Tropical / Horizon / Durability Projection");
                let context = self.context;
                let graph = match self.progress_graph.take() {
                    Some(graph) => Ok(graph),
                    None => ProgressGraph::explore(context),
                };
                let built = graph.and_then(|graph| ProgressInSteps::build(context, &graph));
                let built = optional(built)?;
                self.progress_bound.get_or_init(|| built)
            }
        };
        Ok(table.as_ref())
    }

    pub(super) fn expand(
        &mut self,
        labels: &[Label],
        progress_bound: Option<&ProgressInSteps>,
        quality_bound: Option<&QualityBound>,
        fastest: Option<Label>,
    ) -> Result<Option<Label>, SolverException> {
        if self.context.stop().is_set() {
            return Err(SolverException::Interrupted);
        }
        let memory = self.context.memory();
        memory.make_room(Trace::record_bytes(labels.len()), || {
            self.free_memory(fastest)
        })?;
        let expansion = Expansion {
            bound: self.completion_bounds.layer_bound(),
            quality_bound,
            progress_bound,
        };
        let children = self.frontier.record_and_expand(labels, &expansion)?;
        Ok(self.accept(children, fastest)?)
    }

    pub(super) fn build_quality_bound(&mut self) -> Result<&'a QualityBound, SolverException> {
        let context = self.context;
        context.build_quality_bound(|| self.free_memory(None))
    }

    pub(super) fn keep_promising(&mut self, quality_bound: &QualityBound) {
        (self.frontier.pending).retain(|v, _| quality_bound.may_reach_max_quality(v.state));
    }

    pub(super) fn prune_if_large(&mut self, fastest: Option<Label>) -> Result<(), OutOfMemory> {
        if self.frontier.pending.exceeds_limit() {
            if let Some(best) = fastest {
                (self.frontier.pending).retain(|v, _| v.may_improve(&best));
            }
            (self.frontier.pending).prune(self.waste_not_rule)?;
        }
        Ok(())
    }

    fn accept(
        &mut self,
        children: Vec<(Vec<Label>, LabelCounts)>,
        mut fastest: Option<Label>,
    ) -> Result<Option<Label>, OutOfMemory> {
        let max_progress = self.context.settings().max_progress();
        for (children, counts) in children {
            self.frontier.counts += counts;
            self.context.count_expanded(counts.expanded);
            self.context.count_generated(children.len());
            for mut child in children {
                if child.state.progress >= max_progress {
                    if fastest.is_none_or(|best| child.improves(&best)) {
                        fastest = Some(child);
                    }
                } else if fastest.is_none_or(|best| child.may_improve(&best)) {
                    while let Err(refused) = self.frontier.pending.push(child) {
                        self.free_memory(fastest)?;
                        child = refused;
                    }
                }
            }
        }
        Ok(fastest)
    }

    fn free_memory(&mut self, fastest: Option<Label>) -> Result<(), OutOfMemory> {
        (self
            .completion_bounds
            .free_unused_lengths_or_oldest_subproblem())
        .or_else(|OutOfMemory| self.frontier.free_slower(fastest))
        .or_else(|OutOfMemory| (self.frontier.pending).prune_once(self.waste_not_rule))
    }

    pub(super) fn needs_quality_bound(&self) -> Result<bool, SolverException> {
        let bound = self.completion_bounds.layer_bound();
        let work = search_work(self.context).saturating_add(bound.spent_work());
        Ok(self.frontier.pending.exceeds_limit()
            || self.timing == BoundTiming::AfterEqualWork
                && quality_bound_is_due(self.context, bound.layer_size(), work)?)
    }

    pub(super) fn finish(self, fastest: Option<Label>) -> Result<AtLength, SolverException> {
        if self.context.stop().is_set() {
            return Err(SolverException::Interrupted);
        }
        let Some(last) = fastest else {
            return Ok(AtLength::Exhausted(self.frontier.counts));
        };
        Ok(AtLength::Fastest(Solution {
            actions: self.frontier.trace.actions(last.entry()),
            score: Score {
                quality: last.state.quality,
                steps: u16::from(self.steps.get()),
                duration: polyfill::duration(self.steps.get(), last.slow_steps),
            },
        }))
    }
}

impl Frontier {
    fn new(settings: CheckedSettings, memory: &MemoryBudget) -> Result<Self, OutOfMemory> {
        let mut pending = Pending::new(memory);
        let root = Label {
            state: SimulationState::new(&settings.simulator_settings),
            slow_steps: 0,
            parent: 0,
            action: None,
        };
        pending.push(root).map_err(|_| OutOfMemory)?;
        Ok(Self {
            pending,
            trace: Trace::new(memory),
            _children: memory.reserve(most_child_bytes::<Label>(PART))?,
            counts: LabelCounts::default(),
            written_bytes: 0,
        })
    }

    fn next_layer_bytes(&self) -> usize {
        let counts = self.pending.next_counts();
        let part = counts.iter().sum::<usize>().min(PART) * size_of::<Label>();
        copy_bytes::<Label>(counts).max(part)
    }

    fn record_size(&mut self, count: usize) {
        self.written_bytes = self
            .written_bytes
            .saturating_add(count.saturating_mul(size_of::<Label>()));
    }

    fn free_slower(&mut self, fastest: Option<Label>) -> Result<(), OutOfMemory> {
        let best = fastest.ok_or(OutOfMemory)?;
        self.pending.free_except(|v, _| v.may_improve(&best))
    }

    fn record_and_expand(
        &mut self,
        labels: &[Label],
        expansion: &Expansion<'_>,
    ) -> Result<Vec<(Vec<Label>, LabelCounts)>, SolverException> {
        let input = self.trace.record(labels, Label::entry)?;
        let batches = input
            .par_chunks(CHUNK)
            .map(|chunk| Ok((expansion.expand(&chunk)?, expansion.count(chunk.labels()))));
        Ok(batches.collect::<Result<_, OutOfMemory>>()?)
    }
}
