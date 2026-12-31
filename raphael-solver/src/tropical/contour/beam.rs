//! A pass visits the macro lengths in increasing order and expands at most `width` labels of
//! each length. The other labels wait for the next pass, which has a larger width. The best
//! macro is optimal when no label waits.
use std::{collections::TryReserveError, num::NonZeroUsize, sync::Arc};

use crate::{
    SolverException,
    actions::{ActionCombo, finish_combo},
};
use raphael_sim::{Action, Combo, Condition, SimulationState};

use super::{
    Breakpoints, Candidate, Label, LabelFields, Pending, PooledQualityBound, Query, QueuedLayer, Score,
    Statistics, Trace,
    expand::{Cut, Expansion},
    layers::Layers,
};
use crate::probe::{self, Count, Local, Mode, Order, Phase, timed};
use dp_tables::memory::SearchMemory;

/// The duration of a macro with more steps might not fit in a `u16`. No action takes more
/// than 3 seconds.
const MAX_STEPS: u16 = u16::MAX / 3;

/// The labels that are expanded before their children are collected. The search checks
/// between two blocks whether it was cancelled or `pending` exceeds its limit.
const BLOCK: usize = 32_768;

pub(super) struct Beam<'a> {
    query: &'a Query<'a>,
    breakpoints: Arc<Breakpoints>,
    quality_bound: &'a PooledQualityBound,
    layers: Layers,
    pending: Pending<Label>,
    pub best_finish: Option<Candidate>,
    trace: Trace,
}

impl SearchMemory for Beam<'_> {
    fn bytes(&self) -> usize {
        self.layers.bytes() + self.pending.bytes() + self.trace.bytes()
    }

    fn free_least_useful(&mut self) -> Option<()> {
        self.layers.forget_expanded()
    }
}

impl<'a> Beam<'a> {
    pub fn from_root(query: &'a Query<'a>, quality_bound: &'a PooledQualityBound) -> Self {
        Self {
            query,
            quality_bound,
            breakpoints: Arc::new(Breakpoints::new(*query.settings())),
            layers: Layers::new(Label::root(query, quality_bound.ceiling())),
            pending: Pending::new(),
            best_finish: None,
            trace: Trace::new(),
        }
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
        self.pending = Pending::new();
        let ceiling = self.quality_bound.ceiling();
        let shares = if matches!(probe::mode(), Mode::Path | Mode::Mix) {
            self.shares()
        } else {
            Vec::new()
        };
        while let Some(layer) = self.next_length()? {
            let depth = layer.depth();
            let cut = self.score_to_beat();
            let best = self.best_finish.as_ref().map(|best| best.score.quality);
            let order = Order::new(
                best,
                ceiling.upper(),
                shares.get(usize::from(depth)).copied(),
            );
            let best = timed(Phase::take_best, || {
                self.layers.take_best(layer, width, cut, ceiling, order)
            })?;
            self.expand(best.as_slice(), depth, cut, stats)?;
        }
        Ok(())
    }

    /// The state and the duration after each step of `actions`, or `None` inside a combo.
    fn walk(&self, actions: &[Action]) -> Vec<Option<(SimulationState, u16)>> {
        let sim = &self.query.settings().simulator_settings;
        let mut state = SimulationState::new(sim);
        let mut duration = 0;
        let mut states = vec![Some((state, duration))];
        for &action in &actions[..actions.len() - 1] {
            state = state.use_action(action, Condition::Normal, sim).unwrap();
            duration += u16::from(action.time_cost());
            let outside = state.effects.combo() == Combo::None;
            states.push(outside.then(|| (finish_combo(state), duration)));
        }
        states
    }

    /// For each depth, what the best macro earned after it and what its bound promised there.
    fn shares(&self) -> Vec<(u32, u32)> {
        let Some(best) = &self.best_finish else {
            return Vec::new();
        };
        let cap = self.query.settings().max_quality();
        let mut upper = u32::from(self.quality_bound.ceiling().upper());
        let mut share = (1, 1);
        let states = self.walk(&best.actions).into_iter().map(|state| {
            if let Some((state, _)) = state {
                upper = upper.min(self.quality_bound.upper(state).unwrap_or(0));
                let earned = u32::from(best.score.quality.min(cap)).saturating_sub(state.quality.into());
                let promised = upper.saturating_sub(state.quality.into());
                share = if earned < promised { (earned, promised) } else { (1, 1) };
            }
            share
        });
        states.collect()
    }

    /// Search from each prefix of the best macro, with a part of `width`. Return whether that found a
    /// better macro.
    pub fn improve(
        &mut self,
        width: NonZeroUsize,
        stats: &mut Statistics,
    ) -> Result<bool, SolverException> {
        let Some(best) = &self.best_finish else {
            return Ok(false);
        };
        let (actions, score) = (best.actions.clone(), best.score);
        let width = NonZeroUsize::new(width.get() / actions.len()).unwrap_or(NonZeroUsize::MIN);
        for (depth, state) in self.walk(&actions).into_iter().enumerate().skip(1) {
            let Some((mut state, duration)) = state else {
                continue;
            };
            let upper = self.quality_bound.upper(state).unwrap_or(0);
            let upper = upper.min(self.quality_bound.ceiling().upper().into()) as u16;
            state.progress = self.breakpoints.round_down(state);
            let label = Label::from(LabelFields {
                state,
                duration,
                upper,
                parent: 0,
                action: None,
            });
            let start = Score {
                steps: score.steps - depth as u16,
                ..score
            };
            let mut beam = Beam {
                query: self.query,
                breakpoints: Arc::clone(&self.breakpoints),
                quality_bound: self.quality_bound,
                layers: Layers::new(label),
                pending: Pending::new(),
                best_finish: Some(Candidate {
                    score: start,
                    actions: Vec::new(),
                }),
                trace: Trace::new(),
            };
            beam.search_pass(width, stats)?;
            if let Some(found) = beam.best_finish
                && !found.actions.is_empty()
            {
                self.best_finish = Some(Candidate {
                    score: Score {
                        steps: found.score.steps + depth as u16,
                        ..found.score
                    },
                    actions: [&actions[..depth], &found.actions].concat(),
                });
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn score_to_beat(&self) -> Cut {
        let settings = self.query.settings();
        let cut = Cut::new(
            self.best_finish.as_ref(),
            settings.required_quality(),
            settings.max_quality(),
        );
        if matches!(probe::mode(), Mode::Known | Mode::KnownWide) {
            return cut.with_known(probe::answer(), settings.max_quality());
        }
        cut
    }

    fn accept(&mut self, depth: u16, children: Vec<Label>) -> Result<(), TryReserveError> {
        let sim = &self.query.settings().simulator_settings;
        for child in children {
            if child.progress >= sim.max_progress {
                let steps = child.action.map_or(0, ActionCombo::steps);
                let score = Score {
                    quality: child.quality,
                    steps: depth + u16::from(steps),
                    duration: child.duration,
                };
                (self.trace).consider(&mut self.best_finish, sim.max_quality, score, child.entry());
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
        depth: u16,
        batches: Vec<Vec<Label>>,
        stats: &mut Statistics,
    ) -> Result<(), TryReserveError> {
        if probe::counting() {
            let max_progress = self.query.settings().simulator_settings.max_progress;
            let (quality, best_steps) = probe::answer().unwrap();
            let mut local = Local::new();
            for child in batches.iter().flatten() {
                if child.progress >= max_progress {
                    local.add(Count::finishes, 1);
                    continue;
                }
                let depth = depth + child.action.map_or(0, |a| u16::from(a.steps()));
                local.add(Count::children, 1);
                local.add(Count::children_below, usize::from(child.upper < quality));
                let late = child.upper == quality && depth >= best_steps;
                local.add(Count::children_late, usize::from(late));
            }
        }
        for batch in batches {
            stats.generated_labels = stats.generated_labels.saturating_add(batch.len());
            self.accept(depth, batch)?;
        }
        Ok(())
    }

    fn expand(
        &mut self,
        prefixes: &[Label],
        depth: u16,
        cut: Cut,
        stats: &mut Statistics,
    ) -> Result<(), SolverException> {
        // The closure makes formal verification easier than a method path does.
        #[expect(clippy::redundant_closure_for_method_calls)]
        let recorded = timed(Phase::record, || {
            self.trace.record(prefixes, |label| label.entry())
        })?;
        for block in recorded.chunks(BLOCK) {
            if self.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            timed(Phase::room, || self.query.make_room(0, self))?;
            if probe::counting() {
                let (quality, best_steps) = probe::answer().unwrap();
                let live = self.score_to_beat();
                let mut local = Local::new();
                for label in block.labels() {
                    local.add(Count::expanded, 1);
                    local.add(Count::expanded_below, usize::from(label.upper < quality));
                    let equal = label.upper == quality;
                    local.add(Count::expanded_late, usize::from(equal && depth >= best_steps));
                    local.add(Count::expanded_equal, usize::from(equal && depth < best_steps));
                    local.add(Count::stale, usize::from(!live.eligible(label.upper, depth)));
                }
            }
            let expansion = Expansion::new(
                *self.query.settings(),
                &self.breakpoints,
                self.quality_bound,
                depth,
                cut,
            );
            let batches = timed(Phase::expand, || expansion.block(&block))?;
            stats.expanded_labels = stats.expanded_labels.saturating_add(block.labels().len());
            timed(Phase::accept, || self.accept_all(depth, batches, stats))?;
            if self.pending.exceeds_limit() {
                // A label that is dominated now cannot lead to a better result than the label
                // that dominates it, so it does not have to wait until its layer is taken.
                let ceiling = self.quality_bound.ceiling();
                timed(Phase::room, || self.pending.prune(ceiling))?;
            }
        }
        self.query.report(stats.expanded_labels);
        Ok(())
    }

    fn next_length(&mut self) -> Result<Option<QueuedLayer<Label>>, SolverException> {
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
        // This is an estimate. The selected labels can still fit if the estimate is too high.
        let copies = self.pending.next_bytes() + self.layers.waiting_bytes(depth);
        let _ = self.query.make_room(copies, self);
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
            ..Beam::from_root(&query, quality)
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
}
