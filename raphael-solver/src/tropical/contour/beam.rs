//! A pass visits the macro lengths in increasing order and expands at most `width` labels of
//! each length. The other labels wait for the next pass, which has a larger width. The best
//! macro is optimal when no label waits.
use std::num::NonZeroUsize;

use crate::{SolverException, actions::ActionCombo};

use super::{
    Breakpoints, Candidate, Label, Pending, PooledQualityBound, Query, QueuedLayer, Score,
    Statistics, Trace,
    expand::{BATCH, Cut, Expansion},
    layers::{Layers, SortedLabels},
};
use crate::tropical::bound_table::most_child_bytes;
use dp_tables::memory::{OutOfMemory, Reservation};

/// The duration of a macro with more steps might not fit in a `u16`. No action takes more
/// than 3 seconds.
const MAX_STEPS: u16 = u16::MAX / 3;

/// The labels that are expanded before their children are collected. The search checks
/// between two blocks whether it was cancelled or `pending` exceeds its limit.
const BLOCK: usize = 32_768;

pub(super) struct Beam<'a> {
    query: &'a Query<'a>,
    breakpoints: Breakpoints,
    quality_bound: &'a PooledQualityBound,
    layers: Layers,
    pending: Pending<Label>,
    pub best_finish: Option<Candidate>,
    trace: Trace,
    /// For the children of a block.
    _children: Reservation,
}

impl<'a> Beam<'a> {
    pub fn from_root(
        query: &'a Query<'a>,
        quality_bound: &'a PooledQualityBound,
    ) -> Result<Self, OutOfMemory> {
        let memory = query.memory();
        Ok(Self {
            query,
            quality_bound,
            breakpoints: Breakpoints::new(*query.settings()),
            layers: Layers::new(Label::root(query, quality_bound.ceiling()), memory)?,
            pending: Pending::new(memory)?,
            best_finish: None,
            trace: Trace::new(memory),
            _children: memory.reserve(most_child_bytes::<Label>(BLOCK))?,
        })
    }

    pub fn initial_width(&self) -> NonZeroUsize {
        // An early finish below the cap only prunes other prefixes if a table can bound them.
        if self.query.settings().allow_non_max_quality_solutions && self.quality_bound.has_table() {
            NonZeroUsize::MIN
        } else {
            NonZeroUsize::MAX
        }
    }

    pub fn has_waiting_prefixes(&self) -> bool {
        self.layers.has_waiting_prefixes()
    }

    pub fn search_pass(
        &mut self,
        width: NonZeroUsize,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        self.pending = Pending::new(self.query.memory())?;
        let ceiling = self.quality_bound.ceiling();
        while let Some(layer) = self.next_length(width)? {
            let depth = layer.depth();
            let cut = self.score_to_beat();
            let best = self.layers.take_best(layer, width, cut, ceiling)?;
            self.expand(&best, depth, cut, stats)?;
        }
        Ok(())
    }

    fn score_to_beat(&self) -> Cut {
        let settings = self.query.settings();
        Cut::new(
            self.best_finish.as_ref(),
            settings.required_quality(),
            settings.max_quality(),
        )
    }

    fn accept(&mut self, depth: u16, children: Vec<Label>) -> Result<(), OutOfMemory> {
        let sim = &self.query.settings().simulator_settings;
        for mut child in children {
            if child.progress >= sim.max_progress {
                let steps = child.action.map_or(0, ActionCombo::steps);
                let score = Score {
                    quality: child.quality,
                    steps: depth + u16::from(steps),
                    duration: child.duration,
                };
                (self.trace).consider(&mut self.best_finish, sim.max_quality, score, child.entry());
            } else {
                while let Err(refused) = self.pending.push(child) {
                    self.free_memory()?;
                    child = refused;
                }
            }
        }
        Ok(())
    }

    /// Aeneas cannot translate a loop with `?` inside another loop, so this is separate from
    /// `expand`.
    fn accept_all(
        &mut self,
        depth: u16,
        batches: Vec<Vec<Label>>,
        stats: &mut Statistics,
    ) -> Result<(), OutOfMemory> {
        for batch in batches {
            stats.generated_labels = stats.generated_labels.saturating_add(batch.len());
            self.accept(depth, batch)?;
        }
        Ok(())
    }

    fn expand(
        &mut self,
        prefixes: &SortedLabels,
        depth: u16,
        cut: Cut,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        self.make_room(Trace::record_bytes(prefixes.len()))?;
        // Each batch prepares its actions again, so the groups of a small layer share batches.
        let joined;
        let groups = if prefixes.len() <= BLOCK {
            joined = [prefixes.join(self.query.memory())?];
            joined.as_slice()
        } else {
            prefixes.groups()
        };
        let mut batches = Vec::new();
        for group in groups.iter().filter(|group| !group.is_empty()) {
            // The closure makes formal verification easier than a method path does.
            #[expect(clippy::redundant_closure_for_method_calls)]
            let recorded = self.trace.record(group, |label| label.entry())?;
            batches.extend(recorded.chunks(BATCH));
        }
        for block in batches.chunks(BLOCK / BATCH) {
            if self.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            let expansion = Expansion::new(
                *self.query.settings(),
                &self.breakpoints,
                self.quality_bound,
                depth,
                cut,
            );
            let children = expansion.block(block)?;
            let count = block.iter().map(|batch| batch.labels().len()).sum();
            stats.expanded_labels = stats.expanded_labels.saturating_add(count);
            self.accept_all(depth, children, stats)?;
            if self.pending.exceeds_limit() {
                // A label that is dominated now cannot lead to a better result than the label
                // that dominates it, so it does not have to wait until its layer is taken.
                self.pending.prune(self.quality_bound.ceiling())?;
            }
        }
        self.query.report(stats.expanded_labels);
        Ok(())
    }

    /// See `Layers::forget_expanded`.
    pub fn forget_expanded(&mut self) -> Option<()> {
        self.layers.forget_expanded()
    }

    /// Free the part of the memory that the search needs the least.
    fn free_memory(&mut self) -> Result<(), OutOfMemory> {
        match self.forget_expanded() {
            Some(()) => Ok(()),
            None => self.pending.prune_once(self.quality_bound.ceiling()),
        }
    }

    fn make_room(&mut self, bytes: usize) -> Result<(), OutOfMemory> {
        while self.query.memory().left() < bytes {
            self.free_memory()?;
        }
        Ok(())
    }

    fn next_length(
        &mut self,
        width: NonZeroUsize,
    ) -> Result<Option<QueuedLayer<Label>>, SolverException> {
        let depth = self.pending.next_depth();
        if !self.pending.waiting() && usize::from(depth) >= self.layers.depths() {
            return Ok(None);
        }
        if self.query.stop().is_set() {
            return Err(SolverException::Interrupted);
        }
        // The longest action combo has 3 steps. Keep this check before `advance`. It makes formal
        // verification easier, because the depth then cannot overflow in `advance`.
        if depth > MAX_STEPS - 3 {
            return Err(SolverException::SearchQueueCapacityExceeded);
        }
        while self.query.memory().left() + self.pending.advance_bytes()
            < self.layers.take_best_bytes(&self.pending, width)
        {
            // `take_best` can need less, because it first removes the labels that cannot improve
            // `best_finish`.
            if self.free_memory().is_err() {
                break;
            }
        }
        Ok(Some(self.pending.advance()))
    }
}

#[cfg(test)]
mod tests {
    use super::{super::tests::synthesis_only, *};
    use crate::{AtomicFlag, tropical::ProgressReporter};

    #[test]
    fn labels_beyond_the_width_wait_for_the_next_pass() {
        let mut settings = synthesis_only();
        settings.simulator_settings.max_progress = 3000;
        settings.simulator_settings.max_durability = 5;
        let stop = AtomicFlag::new();
        let query = Query::new(settings, &stop, ProgressReporter::new(&|_| {}))
            .unwrap()
            .without_table();
        let quality = query
            .quality_with_cp_and_durability(&mut Statistics::default())
            .unwrap();
        // Distinct progress prevents dominance. Every action exhausts durability, so only this layer
        // is expanded.
        let labels: Vec<_> = (0..10)
            .map(|progress| Label {
                progress,
                ..Label::root(&query, quality.ceiling())
            })
            .collect();
        let mut beam = Beam {
            layers: Layers::with_waiting(labels, quality.ceiling()),
            ..Beam::from_root(&query, quality).unwrap()
        };
        let mut stats = Statistics::default();
        for (width, expanded, finished) in [(4, 4, false), (5, 9, false), (6, 10, true)] {
            let width = NonZeroUsize::new(width).unwrap();
            beam.search_pass(width, &mut stats).unwrap();
            assert_eq!(
                (stats.expanded_labels, !beam.has_waiting_prefixes()),
                (expanded, finished)
            );
        }
    }

    /// The finish is better than all waiting labels, so taking the layer needs almost no memory.
    #[test]
    fn labels_that_cannot_improve_the_finish_need_no_memory() {
        let settings = synthesis_only();
        let stop = AtomicFlag::new();
        let query = Query::new(settings, &stop, ProgressReporter::new(&|_| {}))
            .unwrap()
            .without_table();
        let quality = query
            .quality_with_cp_and_durability(&mut Statistics::default())
            .unwrap();
        let labels: Vec<_> = (0..1000)
            .map(|progress| Label {
                progress,
                ..Label::root(&query, quality.ceiling())
            })
            .collect();
        let mut beam = Beam {
            layers: Layers::with_waiting(labels, quality.ceiling()),
            ..Beam::from_root(&query, quality).unwrap()
        };
        let score = Score {
            quality: query.settings().max_quality(),
            steps: 0,
            duration: 0,
        };
        let max_quality = query.settings().max_quality();
        (beam.trace).consider(&mut beam.best_finish, max_quality, score, None);
        assert!(beam.best_finish.is_some());
        let memory = query.memory();
        let _held = memory.reserve(memory.left() - (16 << 10)).unwrap();
        let result = beam.search_pass(NonZeroUsize::MAX, &mut Statistics::default());
        assert!(result.is_ok(), "{result:?}");
    }
}
