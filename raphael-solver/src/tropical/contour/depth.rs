//! One pass over increasing primitive lengths. The current labels are
//! removed before expansion. Every child is strictly deeper.
use super::{
    ContourSolver, Label, LabelList, LabelsByDepth, PendingLabel, PooledQualityBound, Statistics,
    Trace,
    expand::{Expansion, SearchMode},
    frontier::{Frontier, LayerExpansion},
    layers, policy,
};
use crate::SolverException;
use rayon::prelude::*;
use std::{
    collections::TryReserveError,
    ops::ControlFlow::{self, Break},
};

/// The duration of a macro with more steps might not fit in a `u16`. No action takes more
/// than 3 seconds.
const MAX_STEPS: u16 = u16::MAX / 3;

#[derive(Clone, Copy)]
pub(super) struct Pass<'a> {
    pub mode: SearchMode<'a>,
    pub floor: u16,
}

/// Lower the upper bound of each label to that of `bound`, and remove the labels that cannot finish.
fn tighten_labels(labels: &mut Vec<Label>, bound: &PooledQualityBound) {
    labels.retain_mut(|label| match bound.upper(label.state()) {
        Some(upper) => {
            label.upper = upper.min(label.upper.into()) as u16;
            true
        }
        None => false,
    });
}

pub(super) struct SearchState {
    pub frontier: Frontier,
    pub saved: LabelsByDepth,
    pub trace: Trace,
}

impl SearchState {
    fn waiting(&self) -> bool {
        let pending = &self.frontier.pending;
        self.saved.reaches(pending.next_depth()) || pending.waiting()
    }

    /// The memory of the labels and the trace.
    pub fn bytes(&self) -> usize {
        let labels = self.frontier.count() + self.saved.count();
        labels * size_of::<Label>() + self.trace.bytes()
    }

    /// Lower the upper bounds of the waiting labels to those of `bound`. A label can then belong
    /// to a lower band.
    fn tighten(&mut self, bound: &PooledQualityBound) -> Result<(), TryReserveError> {
        let labels = self.frontier.take_all().chain(self.saved.take_all());
        for (depth, mut list) in labels {
            list.chunks
                .par_iter_mut()
                .for_each(|chunk| tighten_labels(chunk, bound));
            self.save_list(depth, list)?;
        }
        Ok(())
    }

    /// Each chunk is freed before the next one is copied.
    ///
    /// Aeneas cannot translate a loop with `?` inside another loop, so `save_list` and `save_all`
    /// have one loop each.
    fn save_list(&mut self, depth: u16, list: LabelList<Label>) -> Result<(), TryReserveError> {
        for chunk in list.chunks {
            self.save_all(depth, &chunk)?;
        }
        Ok(())
    }

    fn save_all(&mut self, depth: u16, labels: &[Label]) -> Result<(), TryReserveError> {
        for &label in labels {
            self.save(depth, label)?;
        }
        Ok(())
    }

    /// Save a label in the lower band of its upper bound, or for this pass if it is in none. The
    /// limits on the number of labels count `pending` but not `saved`, so use `saved` only for the
    /// depths that `pending` cannot hold yet.
    pub fn save(&mut self, depth: u16, label: Label) -> Result<(), TryReserveError> {
        let Frontier { pending, lower, .. } = &mut self.frontier;
        match lower {
            Some(lower) if label.upper < lower.top => lower.save(depth, label),
            _ => match pending.layer_at(depth) {
                Some(layer) => layer.push(label),
                None => self.saved.save(depth, label),
            },
        }
    }

    /// Expand the next layer. `Break` ends a proposal that reached its work limit.
    fn step(
        &mut self,
        solver: &ContourSolver<'_>,
        pass: Pass<'_>,
        stats: &mut Statistics,
    ) -> Result<ControlFlow<()>, SolverException> {
        let settings = *solver.request.settings();
        let cut = self
            .frontier
            .cut(settings.simulator_settings.max_quality, pass.floor);
        self.frontier.drop_unused(cut);
        let depth = self.frontier.pending.next_depth();
        // The longest action combo has 3 steps. Keep this check before `advance`. It makes formal
        // verification easier, because the depth then cannot overflow in `advance`.
        if depth > MAX_STEPS - 3 {
            return Err(SolverException::SearchQueueCapacityExceeded);
        }
        let mut queued = self.frontier.pending.advance();
        queued.layer.push_list(self.saved.take(depth))?;
        let mut sources = layers::into_sources(queued, cut, solver.quality_bound.ceiling())?;
        self.frontier
            .admit(depth, &mut sources, solver.quality_bound.ceiling())?;
        let mut sources = sources.into_vec();
        if matches!(pass.mode, SearchMode::Proposal) {
            policy::propose(&mut sources);
            if self.trace.len().saturating_add(sources.len()) > policy::PROPOSAL_LABELS {
                return Ok(Break(()));
            }
        }
        // The closure makes formal verification easier than a method path does.
        #[expect(clippy::redundant_closure_for_method_calls)]
        let sources = self.trace.record(&sources, |label| label.entry())?;
        let layer = LayerExpansion {
            expansion: Expansion {
                settings,
                depth,
                cut,
            },
            mode: pass.mode,
            quality_bound: &solver.quality_bound,
            stop: solver.request.stop(),
        };
        layer.run(&sources, &self.trace, &mut self.frontier, stats)
    }

    pub fn exhaust(
        mut self,
        solver: &mut ContourSolver<'_>,
        pass: Pass<'_>,
        stats: &mut Statistics,
    ) -> Result<Self, SolverException> {
        while self.waiting() {
            if matches!(pass.mode, SearchMode::Exhaustive(_))
                && let Some(bound) = solver.refine_if_due(&self, stats)?
            {
                self.tighten(bound)?;
            }
            if solver.request.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            let before = stats.expanded_labels;
            let step = self.step(solver, pass, stats);
            solver.expanded += (stats.expanded_labels - before) as u64;
            match step {
                // A proposal only looks for an incumbent, so keep the one found so far.
                Err(
                    SolverException::OutOfMemory | SolverException::SearchQueueCapacityExceeded,
                ) if matches!(pass.mode, SearchMode::Proposal) => {
                    break;
                }
                result => {
                    if result?.is_break() {
                        break;
                    }
                }
            }
            solver.request.report(stats.expanded_labels);
        }
        Ok(self)
    }
}
