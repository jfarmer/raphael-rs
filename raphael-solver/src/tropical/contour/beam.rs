//! A pass visits the macro lengths in increasing order and expands at most `width` labels of
//! each length. The other labels wait for the next pass, which has a larger width. The best
//! macro is optimal when no label waits.
use std::{collections::TryReserveError, num::NonZeroUsize};

use crate::{SolverException, actions::ActionCombo, tropical::trace::Recorded};

use super::{
    Candidate, ContourSolver, Label, Pending, Score, Statistics, Trace,
    expand::{Cut, Expansion},
    layers::Layers,
};
use dp_tables::memory::SearchMemory;

/// The duration of a macro with more steps might not fit in a `u16`. No action takes more
/// than 3 seconds.
const MAX_STEPS: u16 = u16::MAX / 3;

/// The labels that are expanded before their children are collected. The search checks
/// between two blocks whether it was cancelled or `pending` exceeds its limit.
const BLOCK: usize = 32_768;

pub(super) struct Beam {
    layers: Layers,
    pending: Pending<Label>,
    pub incumbent: Option<Candidate>,
    trace: Trace,
    pass: usize,
    /// The pass, the depth, the number of labels that this one stands for, and the label.
    pub samples: Vec<(usize, u16, f64, Label)>,
}

impl SearchMemory for Beam {
    fn bytes(&self) -> usize {
        self.layers.bytes() + self.pending.bytes() + self.trace.bytes()
    }

    fn free_least_useful(&mut self) -> Option<()> {
        self.layers.forget_expanded()
    }
}

impl Beam {
    pub fn new(solver: &ContourSolver<'_>) -> Self {
        Self {
            layers: Layers::new(solver.root()),
            pending: Pending::new(),
            incumbent: None,
            trace: Trace::new(),
            pass: 0,
            samples: Vec::new(),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.layers.is_finished()
    }

    fn accept(
        &mut self,
        expansion: Expansion<'_>,
        children: Vec<Label>,
    ) -> Result<(), TryReserveError> {
        let sim = &expansion.settings().simulator_settings;
        for child in children {
            if child.progress >= sim.max_progress {
                let steps = child.action.map_or(0, ActionCombo::steps);
                let score = Score {
                    quality: child.quality,
                    steps: expansion.depth() + u16::from(steps),
                    duration: child.duration,
                };
                (self.trace).consider(&mut self.incumbent, sim.max_quality, score, child.entry());
            } else {
                self.pending.push(child)?;
            }
        }
        Ok(())
    }

    /// Aeneas cannot translate a loop with `?` inside another loop, so this is separate from
    /// `expand`.
    fn accept_all(
        &mut self,
        expansion: Expansion<'_>,
        batches: Vec<Vec<Label>>,
        stats: &mut Statistics,
    ) -> Result<(), TryReserveError> {
        for batch in batches {
            stats.generated_labels = stats.generated_labels.saturating_add(batch.len());
            self.accept(expansion, batch)?;
        }
        Ok(())
    }

    fn expand(
        &mut self,
        solver: &ContourSolver<'_>,
        expansion: Expansion<'_>,
        sources: &Recorded<'_, Label>,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        for block in sources.chunks(BLOCK) {
            if solver.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            solver.query.make_room(0, self)?;
            let batches = expansion.block(&block)?;
            stats.expanded_labels = stats.expanded_labels.saturating_add(block.labels().len());
            self.accept_all(expansion, batches, stats)?;
            if self.pending.exceeds_limit() {
                // A label that is dominated now cannot lead to a better result than the label
                // that dominates it, so it does not have to wait until its layer is taken.
                self.pending.prune(solver.quality_bound.ceiling())?;
            }
        }
        Ok(())
    }

    fn step(
        &mut self,
        solver: &ContourSolver<'_>,
        width: NonZeroUsize,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        let settings = solver.query.settings();
        let cut = Cut::new(
            self.incumbent.as_ref(),
            settings.required_quality(),
            settings.max_quality(),
        );
        // The longest action combo has 3 steps. Keep this check before `advance`. It makes formal
        // verification easier, because the depth then cannot overflow in `advance`.
        if self.pending.next_depth() > MAX_STEPS - 3 {
            return Err(SolverException::SearchQueueCapacityExceeded);
        }
        // `Layers::advance` copies the labels of this depth. Ignore an error, because the copies can
        // still fit in the part of the memory that is left for them.
        let copies =
            self.pending.next_bytes() + self.layers.waiting_bytes(self.pending.next_depth());
        let _ = solver.query.make_room(copies, self);
        let queued = self.pending.advance();
        let expansion = Expansion::new(solver, queued.depth(), cut);
        let sources = (self.layers).advance(queued, width, cut, solver.quality_bound.ceiling())?;
        let (all, depth) = (sources.as_slice(), expansion.depth());
        let stride = all.len().div_ceil(64).max(1);
        let picked = all.iter().skip(stride / 2).step_by(stride);
        let count = picked.len().max(1);
        let weight = all.len() as f64 / count as f64;
        let pass = self.pass;
        self.samples.extend(picked.map(|&v| (pass, depth, weight, v)));
        // The closure makes formal verification easier than a method path does.
        #[expect(clippy::redundant_closure_for_method_calls)]
        let recorded = self
            .trace
            .record(sources.as_slice(), |label| label.entry())?;
        self.expand(solver, expansion, &recorded, stats)
    }

    pub fn run(
        &mut self,
        solver: &ContourSolver<'_>,
        width: NonZeroUsize,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        self.pending = Pending::new();
        self.pass += 1;
        while self.pending.waiting()
            || usize::from(self.pending.next_depth()) < self.layers.depths()
        {
            if solver.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            self.step(solver, width, stats)?;
            solver.query.report(stats.expanded_labels);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{super::tests::synthesis_only, *};
    use crate::{
        AtomicFlag,
        tropical::{ProgressReporter, Query},
    };

    #[test]
    fn labels_beyond_the_width_wait_for_the_next_pass() {
        let mut settings = synthesis_only();
        settings.simulator_settings.max_progress = 3000;
        settings.simulator_settings.max_durability = 5;
        let stop = AtomicFlag::new();
        let query = Query::new(settings, &stop, ProgressReporter::new(&|_| {}))
            .unwrap()
            .without_table();
        let solver = ContourSolver::new(&query, &mut Statistics::default()).unwrap();
        // Distinct progress prevents dominance. Every action exhausts durability, so only this layer
        // is expanded.
        let labels: Vec<_> = (0..10)
            .map(|progress| Label {
                progress,
                ..solver.root()
            })
            .collect();
        let mut beam = Beam {
            layers: Layers::with_waiting(labels, solver.quality_bound.ceiling()),
            ..Beam::new(&solver)
        };
        let mut stats = Statistics::default();
        for (width, expanded, finished) in [(4, 4, false), (5, 9, false), (6, 10, true)] {
            let width = NonZeroUsize::new(width).unwrap();
            beam.run(&solver, width, &mut stats).unwrap();
            assert_eq!(
                (stats.expanded_labels, beam.is_finished()),
                (expanded, finished)
            );
        }
    }
}
