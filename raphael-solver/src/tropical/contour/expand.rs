//! Expand one live label. The upper bound is queried before progress
//! normalization. Every retained child carries the tighter of its
//! parent's bound and its own, except that a finish has an exact score.
use std::collections::TryReserveError;

use super::{
    Candidate, CheckedSettings, ContourSolver, Label, LabelFields, PooledQualityBound, Recorded,
    progress::Breakpoints, quality_bound::FrozenQuality,
};
use crate::tropical::{bound_table, layer::PendingLabel, shared_action::SharedAction};

/// Labels that one task expands.
const BATCH: usize = 128;

/// Which labels can still improve the best macro so far.
#[derive(Clone, Copy)]
pub(super) struct Cut {
    threshold: u16,
    best_steps: u16,
}

impl Cut {
    pub fn new(incumbent: Option<&Candidate>, required_quality: u16, cap: u16) -> Self {
        // A finish below the required quality is not kept, so it is never the incumbent.
        incumbent.map_or(
            Self {
                threshold: required_quality,
                best_steps: u16::MAX,
            },
            |best| Self {
                threshold: best.score.quality.min(cap),
                best_steps: best.score.steps,
            },
        )
    }

    pub fn threshold(self) -> u16 {
        self.threshold
    }

    /// The least upper bound of a label at `depth` for which `eligible` is true.
    pub fn least_upper(self, depth: u16) -> u16 {
        (self.threshold).saturating_add(u16::from(depth >= self.best_steps))
    }

    pub fn eligible(self, upper: u16, depth: u16) -> bool {
        upper >= self.threshold && (upper > self.threshold || depth < self.best_steps)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Expansion<'a> {
    settings: CheckedSettings,
    breakpoints: &'a Breakpoints,
    quality_bound: &'a PooledQualityBound,
    depth: u16,
    cut: Cut,
}

impl<'a> Expansion<'a> {
    pub fn new(solver: &'a ContourSolver<'_>, depth: u16, cut: Cut) -> Self {
        Self {
            settings: *solver.query.settings(),
            breakpoints: &solver.breakpoints,
            quality_bound: solver.quality_bound,
            depth,
            cut,
        }
    }

    pub fn settings(&self) -> &CheckedSettings {
        &self.settings
    }

    pub fn depth(&self) -> u16 {
        self.depth
    }

    #[inline]
    fn child(
        self,
        source: &Label,
        parent: u32,
        shared: &SharedAction<FrozenQuality<'_>>,
        upper: Option<i32>,
    ) -> Option<Label> {
        let sim = &self.settings.simulator_settings;
        let mut state = shared.apply(&self.settings, source.state())?;
        let upper = if state.is_final(sim) {
            if state.progress < sim.max_progress {
                return None;
            }
            let upper = sim.max_quality.min(state.quality);
            if upper < self.cut.threshold {
                return None;
            }
            upper
        } else {
            let bound = upper.map_or_else(
                || (self.quality_bound).upper_from(state, self.cut.threshold),
                |upper| u32::try_from(upper).ok(),
            );
            // Two bounds above the target can differ, because only `state` saturates. Bounds below
            // the threshold can differ too.
            debug_assert_eq!(
                bound
                    .map(|bound| bound.min(source.upper.into()))
                    .filter(|&bound| bound >= self.cut.threshold.into()),
                self.quality_bound
                    .upper(state)
                    .map(|bound| bound.min(source.upper.into()))
                    .filter(|&bound| bound >= self.cut.threshold.into())
            );
            let upper = bound?.min(source.upper.into()) as u16;
            let depth = self.depth + u16::from(shared.steps().get());
            if !self.cut.eligible(upper, depth) {
                return None;
            }
            state.progress = self.breakpoints.round_down(state);
            upper
        };
        Some(Label::from(LabelFields {
            state,
            duration: source.duration + shared.duration(),
            upper,
            parent,
            action: Some(shared.action()),
        }))
    }

    // Position in the trace is determined by the source, independently
    // of Rayon scheduling and of how many children preceding labels emit.
    fn batch(self, sources: &Recorded<'_, Label>) -> Result<Vec<Label>, TryReserveError> {
        bound_table::expand(
            &self.settings,
            sources,
            self.quality_bound,
            self.cut.threshold.into(),
            |source, parent, shared, upper| self.child(source, parent, shared, upper),
        )
    }

    pub fn block(self, sources: &Recorded<'_, Label>) -> Result<Vec<Vec<Label>>, TryReserveError> {
        use rayon::prelude::*;

        sources
            .par_chunks(BATCH)
            .map(|batch| self.batch(&batch))
            .collect()
    }
}
