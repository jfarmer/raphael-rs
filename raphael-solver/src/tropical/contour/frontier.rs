//! Destination of one layer's expansion. A buffer records first crossings
//! for each lower interval. If one is dropped that interval must restart.
use std::{collections::VecDeque, num::NonZeroU16};

use super::{
    Candidate, Label, LabelsByDepth, Pending, Statistics, Trace,
    expand::{Cut, Expansion, SearchMode},
    policy,
};

/// Labels cut by the current floor, in one list per lower quality band. Band `k` holds
/// upper bounds from `top - (k + 1) * span` up to but excluding `top - k * span`.
pub(super) struct DeferredLabels {
    top: u16,
    span: u16,
    bands: VecDeque<(LabelsByDepth, usize)>,
    count: usize,
}

impl DeferredLabels {
    pub fn new(top: u16, span: NonZeroU16) -> Self {
        let bands = top.div_ceil(span.get());
        Self {
            top,
            span: span.get(),
            bands: (0..bands).map(|_| (LabelsByDepth::new(), 0)).collect(),
            count: 0,
        }
    }

    fn floor(&self) -> u16 {
        (0..self.bands.len()).fold(self.top, |floor, _| floor.saturating_sub(self.span))
    }

    fn save(&mut self, lines: u16, child: Label) {
        let band = usize::from((self.top - 1 - child.upper) / self.span);
        // A block can hold children of a band that was dropped after its cut was taken.
        if let Some((labels, count)) = self.bands.get_mut(band) {
            labels.save(lines, child);
            *count += 1;
            self.count += 1;
        }
    }

    /// Drop the lowest bands until at most `limit` labels are left.
    fn shrink(&mut self, limit: usize) {
        while self.count > limit
            && let Some((_, count)) = self.bands.pop_back()
        {
            self.count -= count;
        }
    }

    /// Take the labels of the highest band. The rest covers the bands below it.
    pub fn next_band(mut self) -> Option<(LabelsByDepth, Self)> {
        let (labels, count) = self.bands.pop_front()?;
        self.top = self.top.saturating_sub(self.span);
        self.count -= count;
        Some((labels, self))
    }
}

pub(super) struct Frontier {
    pub pending: Pending,
    pub incumbent: Option<Candidate>,
    pub deferred: Option<DeferredLabels>,
}

impl Frontier {
    // All blocks of a layer use this snapshot, even if an earlier block
    // has already supplied a better incumbent.
    pub fn cut(&self, cap: u16, floor: u16) -> Cut {
        let (current, best_length) = match &self.incumbent {
            Some(best) => {
                let value = best.score.quality.min(cap);
                // A shorter word below the floor cannot exclude longer winners.
                let length = if value >= floor {
                    best.score.steps
                } else {
                    u16::MAX
                };
                (value, length)
            }
            None => (0, u16::MAX),
        };
        let threshold = current.max(floor);
        let min_upper_to_keep = match &self.deferred {
            Some(deferred) => current.max(deferred.floor()),
            None => threshold,
        };
        Cut {
            threshold,
            best_length,
            min_upper_to_keep,
        }
    }

    fn accept(&mut self, expansion: Expansion, trace: &Trace, child: Label) {
        let sim = &expansion.settings.simulator_settings;
        let steps = child.action.steps();
        let lines = expansion.lines + u16::from(steps);
        if child.state.progress >= sim.max_progress {
            trace.consider(&mut self.incumbent, sim.max_quality, child, lines);
        } else if child.upper < expansion.cut.threshold {
            if let Some(deferred) = &mut self.deferred {
                deferred.save(lines, child);
            }
        } else {
            self.pending.queue(steps, child);
        }
    }

    fn merge(&mut self, expansion: Expansion, trace: &Trace, batch: &[Label]) {
        for child in batch {
            self.accept(expansion, trace, *child);
        }
    }

    pub fn collect(
        &mut self,
        expansion: Expansion,
        trace: &Trace,
        batches: &[Vec<Label>],
        stats: &mut Statistics,
    ) -> usize {
        for batch in batches {
            stats.generated_labels = stats.generated_labels.saturating_add(batch.len());
            self.merge(expansion, trace, batch);
        }
        let live = self.pending.count();
        if let Some(deferred) = &mut self.deferred {
            deferred.shrink(policy::CACHE_PENDING.saturating_sub(live));
        }
        live
    }
}

pub(super) enum Status {
    Complete,
    ProposalLimit,
    Interrupted,
}

// Immutable for every worker in this layer. A block reads its source's
// absolute trail position, independently of how many labels earlier blocks kept.
pub(super) struct Layer<'a> {
    pub expansion: Expansion,
    pub mode: SearchMode<'a>,
    pub quality_bound: &'a super::PooledQualityBound,
    pub stop: &'a crate::AtomicFlag,
}

impl Layer<'_> {
    pub fn run(
        self,
        sources: &[Label],
        trace: &Trace,
        base: usize,
        frontier: &mut Frontier,
        stats: &mut Statistics,
    ) -> Status {
        let mut start = 0;
        while start < sources.len() {
            if self.stop.is_set() {
                return Status::Interrupted;
            }
            let limit = start + 32_768;
            let end = if limit < sources.len() {
                limit
            } else {
                sources.len()
            };
            let block = &sources[start..end];
            let batches = self
                .expansion
                .block(self.quality_bound, self.mode, block, base + start);
            stats.expanded_labels = stats.expanded_labels.saturating_add(block.len());
            let live = frontier.collect(self.expansion, trace, &batches, stats);
            if matches!(self.mode, SearchMode::Proposal) && live > policy::PROPOSAL_PENDING {
                return Status::ProposalLimit;
            }
            start = end;
        }
        Status::Complete
    }
}

#[test]
fn crossing_the_pending_limit_discards_the_lowest_band() {
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, SimulationState};

    let settings = settings(&[Action::BasicTouch]);
    let label = |upper| Label {
        state: SimulationState::new(&settings.simulator_settings),
        action: super::ActionCombo::Single(Action::BasicTouch),
        duration: 3,
        parent: 0,
        upper,
    };
    // Bands 50..80, 20..50 and 0..20.
    let mut deferred = DeferredLabels::new(80, NonZeroU16::new(30).unwrap());
    for upper in [79, 50, 49, 20, 19, 0] {
        deferred.save(1, label(upper));
    }
    assert_eq!((deferred.floor(), deferred.count), (0, 6));
    deferred.shrink(5);
    assert_eq!((deferred.floor(), deferred.count), (20, 4));
    deferred.save(1, label(19));
    assert_eq!(deferred.count, 4);
    let (labels, rest) = deferred.next_band().unwrap();
    assert!(labels.has_labels());
    assert_eq!((rest.top, rest.floor(), rest.count), (50, 20, 2));
    let (_, rest) = rest.next_band().unwrap();
    assert!(rest.next_band().is_none());
}
