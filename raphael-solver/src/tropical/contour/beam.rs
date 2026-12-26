//! A pass visits the macro lengths in increasing order and expands at most `width` labels of
//! each length. It is a proof if no label that it dropped could improve the best macro.
//! Otherwise `ContourSolver::search` repeats the pass with a larger width.
use std::{cmp::Reverse, collections::TryReserveError};

use crate::{SolverException, actions::ActionCombo, tropical::trace::Recorded};

use super::{
    Candidate, ContourSolver, Label, Pending, Score, Statistics, Trace,
    expand::{Cut, Expansion},
    into_sources, order_labels,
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
    pub pending: Pending<Label>,
    pub incumbent: Option<Candidate>,
    trace: Trace,
    /// The depth and the highest upper bound of the labels that each truncated layer dropped.
    dropped: Vec<(u16, u16)>,
}

/// Keep the `width` best labels in their order. Return the highest upper bound of the others.
fn truncate(labels: &mut Vec<Label>, width: usize) -> Option<u16> {
    if labels.len() <= width {
        return None;
    }
    let (_, best_dropped, _) = labels.select_nth_unstable_by_key(width, |x| {
        (
            Reverse(x.upper),
            Reverse(x.quality),
            Reverse(x.cp),
            x.duration,
        )
    });
    let upper = best_dropped.upper;
    labels.truncate(width);
    order_labels(labels);
    Some(upper)
}

impl Beam {
    pub fn new(root: Label, incumbent: Option<Candidate>) -> Result<Self, TryReserveError> {
        let mut pending = Pending::new();
        pending.push(root)?;
        Ok(Self {
            pending,
            incumbent,
            trace: Trace::new(),
            dropped: Vec::new(),
        })
    }

    fn cut(&self, pass: Pass<'_>) -> Cut {
        let settings = pass.solver.query.settings();
        Cut::new(
            self.incumbent.as_ref(),
            settings.required_quality(),
            settings.max_quality(),
        )
    }

    /// Whether no dropped label could improve the best macro.
    pub fn is_proof(&self, pass: Pass<'_>) -> bool {
        let cut = self.cut(pass);
        !(self.dropped.iter()).any(|&(depth, upper)| cut.eligible(upper, depth))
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
        let quality_bound = pass.solver.quality_bound;
        for block in sources.chunks(BLOCK) {
            if pass.solver.query.stop().is_set() {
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
        // All blocks of the layer use this cut, even if an earlier block finds a better macro.
        let cut = self.cut(pass);
        // The longest action combo has 3 steps.
        if self.pending.next_depth() > MAX_STEPS - 3 {
            return Err(SolverException::SearchQueueCapacityExceeded);
        }
        let queued = self.pending.advance();
        let depth = queued.depth;
        let mut sources = into_sources(queued, cut, pass.solver.quality_bound.ceiling())?;
        if let Some(upper) = truncate(&mut sources, pass.width) {
            self.dropped.push((depth, upper));
        }
        let sources = self.trace.record(&sources, Label::entry)?;
        let expansion = Expansion {
            settings: *pass.solver.query.settings(),
            breakpoints: pass.breakpoints,
            depth,
            cut,
        };
        self.expand(pass, expansion, &sources, stats)
    }

    pub fn run(mut self, pass: Pass<'_>, stats: &mut Statistics) -> Result<Self, SolverException> {
        while self.pending.waiting() {
            if pass.solver.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            self.step(pass, stats)?;
            pass.solver.query.report(stats.expanded_labels);
        }
        Ok(self)
    }
}
