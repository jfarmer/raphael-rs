//! A pass visits the macro lengths in increasing order and expands at most `width` labels of
//! each length. The other labels wait for the next pass, which has a larger width. The best
//! macro is optimal when no label waits.
use std::{cmp::Reverse, collections::TryReserveError};

use crate::{SolverException, actions::ActionCombo, tropical::trace::Recorded};

use super::{
    Candidate, ContourSolver, Label, Pending, Score, Statistics, Trace,
    expand::{Cut, Expansion},
    layers::{Expanded, into_sources},
    order_labels,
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
    pending: Pending<Label>,
    pub incumbent: Option<Candidate>,
    trace: Trace,
}

/// Keep the `width` best labels, sorted by `Label::key`, and return the others.
fn split_off_worst(labels: &mut Vec<Label>, width: usize) -> Vec<Label> {
    if labels.len() <= width {
        return Vec::new();
    }
    labels.select_nth_unstable_by_key(width, |x| {
        (
            Reverse(x.upper),
            Reverse(x.quality),
            Reverse(x.cp),
            x.duration,
        )
    });
    let worst = labels.split_off(width);
    order_labels(labels);
    worst
}

impl Beam {
    pub fn new(roots: Vec<Label>) -> Self {
        Self {
            waiting: vec![roots],
            expanded: Expanded::new(),
            pending: Pending::new(),
            incumbent: None,
            trace: Trace::new(),
        }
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
        let settings = *pass.solver.query.settings();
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
        let mut sources = into_sources(queued, cut, ceiling)?;
        self.expanded.remove_dominated(depth, &mut sources, ceiling);
        self.waiting[row] = split_off_worst(&mut sources, pass.width);
        // A later pass adds labels to this layer only if labels of a shorter length wait.
        if self.waiting[..row].iter().all(Vec::is_empty) {
            self.expanded.free(depth);
        } else {
            self.expanded.add(depth, &sources)?;
        }
        let sources = self.trace.record(&sources, Label::entry)?;
        let expansion = Expansion {
            settings,
            breakpoints: pass.breakpoints,
            depth,
            cut,
        };
        self.expand(pass, expansion, &sources, stats)
    }

    pub fn run(&mut self, pass: Pass<'_>, stats: &mut Statistics) -> Result<(), SolverException> {
        self.pending = Pending::new();
        while self.pending.waiting() || usize::from(self.pending.next_depth()) < self.waiting.len()
        {
            if pass.solver.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            self.step(pass, stats)?;
            pass.solver.query.report(stats.expanded_labels);
        }
        Ok(())
    }
}
