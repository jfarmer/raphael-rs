//! A pass visits the macro lengths in increasing order and expands at most `width` labels of
//! each length. The other labels wait for the next pass, which has a larger width. The best
//! macro is optimal when no label waits.
use std::collections::TryReserveError;

use crate::{
    SolverException,
    actions::ActionCombo,
    tropical::{layer::PendingLabel, trace::Recorded},
};
use rayon::prelude::*;

use super::{
    Candidate, ContourSolver, Label, Pending, PooledQualityBound, Score, Statistics, Trace,
    expand::{Cut, Expansion},
    layers::{Expanded, ExpandedLayer, into_sources},
    progress::Breakpoints,
};

/// The duration of a macro with more steps might not fit in a `u16`. No action takes more
/// than 3 seconds.
const MAX_STEPS: u16 = u16::MAX / 3;

/// The labels that are expanded before their children are collected. The search checks
/// between two blocks whether it was cancelled or there are too many waiting labels.
const BLOCK: usize = 32_768;

#[derive(Clone, Copy)]
pub(super) struct Pass<'a> {
    pub solver: &'a ContourSolver<'a>,
    pub breakpoints: &'a Breakpoints,
    pub width: usize,
}

pub(super) struct Beam {
    /// The labels of each depth that no pass has expanded yet.
    waiting: Vec<Vec<Label>>,
    expanded: Expanded,
    /// The last layer of this pass, if `expanded` does not contain it.
    last: ExpandedLayer,
    pending: Pending<Label>,
    pub incumbent: Option<Candidate>,
    trace: Trace,
}

impl Beam {
    pub fn new(roots: Vec<Label>) -> Self {
        Self {
            waiting: vec![roots],
            expanded: Expanded::new(),
            last: ExpandedLayer::default(),
            pending: Pending::new(),
            incumbent: None,
            trace: Trace::new(),
        }
    }

    /// The memory of the labels and the trace between two passes.
    pub fn bytes(&self) -> usize {
        let waiting: usize = self.waiting.iter().map(Vec::len).sum();
        (waiting + self.expanded.count()) * size_of::<Label>() + self.trace.bytes()
    }

    /// Lower the upper bounds of the waiting labels to those of `bound`, and remove the labels that
    /// cannot finish. Between two passes, no other labels wait.
    pub fn tighten(&mut self, bound: &PooledQualityBound) {
        self.waiting.par_iter_mut().for_each(|labels| {
            labels.retain_mut(|label| {
                bound.upper(label.state()).is_some_and(|upper| {
                    label.upper = upper.min(label.upper.into()) as u16;
                    true
                })
            });
        });
    }

    pub fn is_finished(&self) -> bool {
        self.waiting.iter().all(Vec::is_empty)
    }

    fn accept(
        &mut self,
        expansion: Expansion<'_>,
        children: Vec<Label>,
    ) -> Result<(), TryReserveError> {
        let sim = &expansion.settings.simulator_settings;
        for child in children {
            if child.progress >= sim.max_progress {
                let steps = child.action.map_or(0, ActionCombo::steps);
                let score = Score {
                    quality: child.quality,
                    steps: expansion.depth + u16::from(steps),
                    duration: child.duration,
                };
                (self.trace).consider(&mut self.incumbent, sim.max_quality, score, child.entry());
            } else {
                self.pending.push(child)?;
            }
        }
        Ok(())
    }

    fn expand(
        &mut self,
        pass: Pass<'_>,
        expansion: Expansion<'_>,
        sources: &Recorded<'_, Label>,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        let quality_bound = &pass.solver.quality_bound;
        for block in sources.chunks(BLOCK) {
            if pass.solver.request.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            let batches = expansion.block(quality_bound, &block)?;
            stats.expanded_labels = stats.expanded_labels.saturating_add(block.labels().len());
            for batch in batches {
                stats.generated_labels = stats.generated_labels.saturating_add(batch.len());
                self.accept(expansion, batch)?;
            }
            if self.pending.exceeds_limit() {
                // A label that is dominated now cannot lead to a better result than the label
                // that dominates it, so it does not have to wait until its layer is taken.
                self.pending.prune(quality_bound.ceiling())?;
            }
        }
        Ok(())
    }

    /// Expand the next layer.
    fn step(&mut self, pass: Pass<'_>, stats: &mut Statistics) -> Result<(), SolverException> {
        let settings = *pass.solver.request.settings();
        let ceiling = pass.solver.quality_bound.ceiling();
        // All blocks of the layer use this cut, even if an earlier block finds a better macro.
        let cut = Cut::new(
            self.incumbent.as_ref(),
            settings.required_quality(),
            settings.max_quality(),
        );
        // The longest action combo has 3 steps.
        if self.pending.next_depth() > MAX_STEPS - 3 {
            return Err(SolverException::SearchQueueCapacityExceeded);
        }
        let mut queued = self.pending.advance();
        let depth = queued.depth;
        let row = usize::from(depth);
        if self.waiting.len() <= row {
            self.waiting.push(Vec::new());
        }
        queued
            .layer
            .push_list(std::mem::take(&mut self.waiting[row]).into())?;
        let last = std::mem::take(&mut self.last);
        let mut sources = into_sources(queued, cut, ceiling, &last, &self.expanded)?;
        drop(last);
        self.waiting[row] = sources.split_off_worst(pass.width);
        // A later pass adds labels to this layer only if labels of a shorter length wait.
        let complete = self.waiting[..row].iter().all(Vec::is_empty);
        if complete {
            self.expanded.free(depth);
        } else {
            self.expanded.add(depth, &sources)?;
        }
        // The closure makes formal verification easier than a method path does.
        #[expect(clippy::redundant_closure_for_method_calls)]
        let recorded = self
            .trace
            .record(sources.as_slice(), |label| label.entry())?;
        let expansion = Expansion {
            settings,
            breakpoints: pass.breakpoints,
            depth,
            cut,
        };
        self.expand(pass, expansion, &recorded, stats)?;
        if complete {
            self.last = ExpandedLayer {
                depth,
                labels: sources,
            };
        }
        Ok(())
    }

    pub fn run(&mut self, pass: Pass<'_>, stats: &mut Statistics) -> Result<(), SolverException> {
        self.pending = Pending::new();
        self.last = ExpandedLayer::default();
        while self.pending.waiting() || usize::from(self.pending.next_depth()) < self.waiting.len()
        {
            if pass.solver.request.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            self.step(pass, stats)?;
            pass.solver.request.report(stats.expanded_labels);
        }
        Ok(())
    }
}
