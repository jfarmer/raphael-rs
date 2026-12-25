//! Exact fixed-length search for macros that reach the quality cap.
//!
//! For each length the real simulator determines legality. Relaxed remaining
//! rewards can reject a prefix, but only an exhausted layer can win.
//! Withdrawing from a length delegates the entire query to the all-lengths proof.
mod bound;
mod durability;
mod length_table;

use super::{
    Candidate, CheckedSettings, Query, Score, Statistics, best_quality, bound_table,
    contour::PooledQualityBound,
    graph::{BoundError, NodeId},
    label_list::append,
    layer::{Pending, PendingLabel, QueuedLayer},
    shared_action::SharedAction,
    trace::{Entry, Recorded, Trace},
};
use crate::{
    AtomicFlag, SolverException,
    actions::{ActionCombo, FULL_SEARCH_ACTIONS, use_action_combo},
    utils::ScopedTimer,
};
use bound::{Axis, Bound, Frozen, LayerBound};
use raphael_sim::{Action, SimulationState};
use rayon::prelude::*;
use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::TryReserveError;
use std::ops::Deref;

const DEFAULT_HORIZON: u8 = 30;
const MAX_HORIZON: u8 = 2 * DEFAULT_HORIZON;
/// A bound with more nodes is not built.
const NODE_LIMIT: usize = 24_000;
const MAXIMUM_TABLE_BYTES: usize = 1300 << 20;
const CHUNK: usize = 96;
/// Build the pooled bound before a length that is expected to expand more labels than this.
const LARGE_LENGTH: u64 = if cfg!(test) { 8 } else { 4_000_000 };

/// The settings with only the CP and durability that `MAX_HORIZON` steps can use. The search
/// and the bounds that it builds must agree on them.
#[derive(Clone, Copy)]
struct HorizonSettings(CheckedSettings);

impl HorizonSettings {
    fn new(settings: CheckedSettings) -> Self {
        Self(settings.for_steps(MAX_HORIZON))
    }
}

impl Deref for HorizonSettings {
    type Target = CheckedSettings;

    fn deref(&self) -> &CheckedSettings {
        &self.0
    }
}

const PART: usize = CHUNK * 512;

#[derive(Clone, Copy)]
struct Label {
    state: SimulationState,
    duration: u16,
    parent: u32,
    /// `None` for the initial state, which has no parent.
    action: Option<ActionCombo>,
}

impl PendingLabel for Label {
    fn state(&self) -> SimulationState {
        self.state
    }

    fn action(&self) -> Option<ActionCombo> {
        self.action
    }

    type Rule = ();

    fn prune(labels: &mut Vec<Self>, depth: u16, (): ()) {
        prune(labels, depth);
    }
}

impl Label {
    // A larger progress value can force premature completion. Keep it exact.
    fn key(&self) -> (u64, u16, u16) {
        (
            self.state.effects.into_bits(),
            self.state.progress,
            self.state.durability,
        )
    }
    fn entry(&self) -> Entry {
        self.action.map(|action| (self.parent, action))
    }
    fn covers(&self, other: &Self) -> bool {
        self.state.cp >= other.state.cp
            && self.state.quality >= other.state.quality
            && best_quality(self.state) >= best_quality(other.state)
            && self.duration <= other.duration
    }
}

// In each key group all earlier labels have at least as much CP.
// At equal CP, a shorter duration wins first, then greater quality.
// No later label can strictly dominate an earlier one.
fn prune(labels: &mut Vec<Label>, depth: u16) {
    if labels.is_empty() {
        return;
    }
    // `Pending::prune` also passes layers deeper than `MAX_HORIZON`, which are always empty.
    // Without them `depth` is at most `MAX_HORIZON`, so every index of `best` is in range. This
    // makes formal verification easier.
    debug_assert!(depth <= MAX_HORIZON.into());
    labels.par_sort_unstable_by_key(|x| {
        (
            x.key(),
            Reverse(x.state.cp),
            x.duration,
            Reverse(x.state.quality),
            Reverse(x.state.unreliable_quality),
        )
    });
    // Every action waits two or three seconds. best[t] includes all
    // waits through 2 * depth + t. Zero means no earlier label.
    let mut best = [0u32; MAX_HORIZON as usize + 1];
    let mut used = 0;
    let mut group = 0;
    for i in 0..labels.len() {
        let x = labels[i];
        if used == 0 || labels[used - 1].key() != x.key() {
            group = used;
            best[..=usize::from(depth)].fill(0);
        }
        let t = usize::from(x.duration - 2 * depth);
        let q = 1 + u32::from(x.state.quality);
        // `best` holds only `quality`, which is enough to cover a label without
        // `unreliable_quality`. For the others, look for one label that covers both.
        if best[t] >= q
            && (x.state.unreliable_quality == 0 || labels[group..used].iter().any(|y| y.covers(&x)))
        {
            continue;
        }
        for y in &mut best[t..=usize::from(depth)] {
            if *y >= q {
                break;
            }
            *y = q;
        }
        labels[used] = x;
        used += 1;
    }
    labels.truncate(used);
}

/// Prune the labels and split them into parts of at most `PART`. A part can hold several
/// small groups, so that a small layer is still expanded in one step.
fn into_parts(queued: QueuedLayer<Label>) -> Result<Vec<Vec<Label>>, TryReserveError> {
    let mut parts: Vec<Vec<Label>> = Vec::new();
    let QueuedLayer { depth, layer } = queued;
    for labels in layer.prune(depth, ())?.into_groups() {
        match parts.last_mut() {
            Some(part) if part.len() + labels.len() <= PART => append(part, &labels)?,
            _ => {
                for chunk in labels.chunks(PART) {
                    let mut part = Vec::new();
                    append(&mut part, chunk)?;
                    parts.try_reserve(1)?;
                    parts.push(part);
                }
            }
        }
    }
    Ok(parts)
}

// Worker threads borrow the prepared bounds, never the Query or its callback.
struct Checks<'a> {
    settings: HorizonSettings,
    bound: LayerBound<'a>,
    quality_bound: Option<&'a PooledQualityBound>,
    durability: Option<&'a durability::Table>,
    /// The most steps of 3 seconds in the macro, and the steps of the macro.
    slow: Option<(i32, u8)>,
}

impl Checks<'_> {
    fn expand(&self, labels: &Recorded<'_, Label>) -> Result<Vec<Label>, TryReserveError> {
        // An unfinished child cannot finish if its bound is negative.
        let min_upper = 0;
        bound_table::expand(
            &self.settings,
            labels,
            self.bound,
            min_upper,
            |v, parent, shared, _| self.child(v, parent, shared),
        )
    }

    #[inline]
    fn child(&self, v: &Label, parent: u32, shared: &SharedAction<Frozen<'_>>) -> Option<Label> {
        let sim = &self.settings.simulator_settings;
        let bound = self.bound.after(shared.steps())?;
        let child = shared.apply(&self.settings, v.state)?;
        let state = child.state();
        let slow_left = self.slow.map_or(0, |(slow, steps)| {
            let used = i32::from(steps - bound.steps_left());
            slow - (i32::from(v.duration + shared.duration()) - 2 * used)
        });
        if slow_left < i32::from(self.slow.is_some() && !bound.is_end()) {
            return None;
        }
        let keep = if state.is_final(sim) {
            bound.is_end() && state.progress >= sim.max_progress && state.quality >= sim.max_quality
        } else {
            !bound.is_end()
                && bound.may_finish_at_cap(child, slow_left)
                && self
                    .durability
                    .is_none_or(|b| b.allows(state, bound.steps_left()))
                && self.quality_bound.is_none_or(|b| b.may_reach_cap(state))
        };
        keep.then(|| Label {
            state,
            duration: v.duration + shared.duration(),
            parent,
            action: Some(shared.action()),
        })
    }
}

// Scheduling only. If the last two failed lengths took a and b
// expansions, continuing the growth rate predicts b*b/a next.
// The alphabet cap limits an unstable forecast when a was tiny.
// Neither the extrapolation nor its cap is a bound on live labels.
fn forecast_large(attempts: &[Attempt]) -> bool {
    let [.., older, recent] = attempts else {
        return false;
    };
    let n = recent.expanded as u64;
    let predicted = (n * n / older.expanded as u64).min(n * FULL_SEARCH_ACTIONS.len() as u64);
    predicted > LARGE_LENGTH
}

/// A length that has no solution.
#[derive(Clone, Copy)]
struct Attempt {
    /// The number of labels that the search expanded. It is not zero, because the search
    /// expands the initial state.
    expanded: usize,
    /// The number of optional bounds at the start.
    bounds: usize,
}

/// The work grows faster with each length until one succeeds. If the growth slows, full
/// quality is probably out of reach. A bound built during these lengths removes labels,
/// so the counts do not compare.
fn stalled(attempts: &[Attempt], bounds: usize) -> bool {
    let shrinks = matches!(attempts, [.., older, recent]
        if recent.expanded <= older.expanded && older.bounds == bounds);
    let slows = matches!(attempts, [.., oldest, older, recent]
        if recent.expanded + oldest.expanded <= 2 * older.expanded && oldest.bounds == bounds);
    shrinks || slows
}

pub(super) enum HorizonResult {
    Solved(Candidate),
    /// Only the query's cached bound and the counters survive a handoff.
    Handoff,
}

pub(super) struct HorizonSolver<'a> {
    query: &'a Query<'a>,
    settings: HorizonSettings,
    bound: Bound,
    durability: OnceCell<Option<durability::Table>>,
}

impl<'a> HorizonSolver<'a> {
    pub(super) fn solve(
        query: &'a Query<'a>,
        stats: &mut Statistics,
    ) -> Result<HorizonResult, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Horizon");
        let settings = query.settings();
        let horizon_settings = HorizonSettings::new(settings);
        let stop = query.stop();
        let sim = &settings.simulator_settings;
        let axis = Axis::select(sim);
        let timer = ScopedTimer::new("Tropical / Horizon / Envelope");
        let bound = BoundError::optional(Bound::build(horizon_settings, axis, stop, stats))?;
        drop(timer);
        // If no length up to the default horizon can finish, the required
        // progress may be out of reach at every length.
        let long = bound
            .as_ref()
            .is_none_or(|bound| *bound.candidate_lengths.start() > DEFAULT_HORIZON);
        if long && axis == Axis::Quality {
            let _timer = ScopedTimer::new("Tropical / Horizon / Progress Certificate");
            let upper =
                BoundError::optional(durability::progress_upper_bound(settings, stop, stats))?;
            if upper.is_some_and(|p| p < sim.max_progress) {
                return Err(SolverException::NoSolution);
            }
        }
        let Some(bound) = bound else {
            return Ok(HorizonResult::Handoff);
        };
        let mut solver = Self {
            query,
            settings: horizon_settings,
            bound,
            durability: OnceCell::new(),
        };
        match solver.search(stats) {
            // Contour can still solve the query once this search has freed its memory.
            Err(SolverException::OutOfMemory | SolverException::SearchQueueCapacityExceeded) => {
                Ok(HorizonResult::Handoff)
            }
            result => result,
        }
    }

    // Schedule only after enough work to justify the extra
    // projection. The two admissible bounds intersect in any order.
    // Charging a layer per price is a performance choice.
    fn durability_bound<'b>(
        settings: HorizonSettings,
        stop: &AtomicFlag,
        bound: LayerBound<'_>,
        durability: &'b OnceCell<Option<durability::Table>>,
        incoming: usize,
        stats: &mut Statistics,
    ) -> Result<Option<&'b durability::Table>, SolverException> {
        if bound.axis() != Axis::Quality
            || stats.expanded_labels + incoming <= 4 * bound.layer_size()
        {
            return Ok(None);
        }
        let table = match durability.get() {
            Some(table) => table,
            None => {
                let _timer = ScopedTimer::new("Tropical / Horizon / Durability Projection");
                let built = durability::Table::build(settings, stop, stats);
                let built = BoundError::optional(built)?;
                durability.get_or_init(|| built)
            }
        };
        Ok(table.as_ref())
    }

    // The number of bounds in use that were not built at the start.
    fn optional_bounds(&self) -> usize {
        usize::from(self.query.cached_quality_bound().is_some())
            + usize::from(self.durability.get().is_some_and(Option::is_some))
    }

    fn search(&mut self, stats: &mut Statistics) -> Result<HorizonResult, SolverException> {
        let query = self.query;
        let settings = self.settings;
        let stop = query.stop();
        let sim = &settings.simulator_settings;
        let initial = Label {
            state: SimulationState::new(sim),
            duration: 0,
            parent: 0,
            action: None,
        };
        // Both budgets are empirical. Only work at shorter, exhausted
        // lengths counts. Rejections require the actual bound.
        const MISSES: u8 = 4;
        let mut attempts: Vec<Attempt> = Vec::new();
        let lengths = self.bound.candidate_lengths.clone();
        let first = *lengths.start();
        let mut lengths = lengths;
        let mut passes: Vec<(i32, usize)> = Vec::new();
        let mut slow = None;
        let mut answer = None;
        let mut redo = None;
        while let Some(horizon) = redo.take().or_else(|| lengths.next()) {
            let started = std::time::Instant::now();
            let stalled = stalled(&attempts, self.optional_bounds());
            let untested =
                query.cached_quality_bound().is_none() && settings.allow_non_max_quality_solutions;
            if stalled && !untested {
                return Ok(HorizonResult::Handoff);
            }
            let probe = untested
                && (stalled
                    || horizon - first >= MISSES
                    || stats.expanded_labels > self.bound.layer_size()
                    || forecast_large(&attempts));
            if probe && !query.quality_bound(stats)?.root_may_reach_cap() {
                return Ok(HorizonResult::Handoff);
            }
            let before = stats.expanded_labels;
            let bounds = self.optional_bounds();
            let prepared = BoundError::optional(self.bound.prepare(horizon, stop, stats))?;
            let Some(mut layers) = prepared else {
                return Ok(HorizonResult::Handoff);
            };
            let mut pending = Pending::new();
            let mut trace = Trace::new();
            pending.push(initial)?;
            stats.generated_labels += 1;
            let mut best: Option<Label> = None;
            let mut written_bytes = 0;
            while let Some(bound) = layers.next_layer(written_bytes) {
                if stop.is_set() {
                    return Err(SolverException::Interrupted);
                }
                let current = into_parts(pending.advance())?;
                let count = current.iter().map(Vec::len).sum::<usize>();
                // The sum over all layers can exceed `usize` on the web.
                written_bytes =
                    written_bytes.saturating_add(count.saturating_mul(size_of::<Label>()));
                let durability =
                    Self::durability_bound(settings, stop, bound, &self.durability, count, stats)?;
                // Bound transient storage even when one layer fans out widely.
                for input in current {
                    if stop.is_set() {
                        return Err(SolverException::Interrupted);
                    }
                    let checks = Checks {
                        settings,
                        bound,
                        quality_bound: query.cached_quality_bound(),
                        durability,
                        slow,
                    };
                    let input = trace.record(&input, Label::entry)?;
                    let siblings = input
                        .par_chunks(CHUNK)
                        .map(|chunk| checks.expand(&chunk))
                        .collect::<Result<Vec<_>, _>>()?;
                    stats.expanded_labels += input.labels().len();
                    for out in siblings {
                        stats.generated_labels += out.len();
                        for v in out {
                            if v.state.progress >= sim.max_progress {
                                let score = |v: Label| (v.duration, Reverse(v.state.quality));
                                if best.is_none_or(|b| score(v) < score(b)) {
                                    best = Some(v);
                                }
                            } else {
                                pending.push(v)?;
                            }
                        }
                    }
                    if pending.exceeds_limit() {
                        let quality_bound = query.quality_bound(stats)?;
                        if !quality_bound.root_may_reach_cap() {
                            return Ok(HorizonResult::Handoff);
                        }
                        if checks.quality_bound.is_none() {
                            pending.retain(|v| quality_bound.may_reach_cap(v.state));
                        }
                        // A later batch cannot revive a dominated label.
                        pending.prune(())?;
                    }
                }
                query.report(stats.expanded_labels);
            }
            if stop.is_set() {
                return Err(SolverException::Interrupted);
            }
            let labels = stats.expanded_labels - before;
            if slow.is_none() && best.is_none() {
                crate::tropical::probe::note(format!("[\"fail\",{horizon},{labels}]"));
            }
            if let Some((limit, _)) = slow {
                let found = best.map_or(0, |b| b.duration);
                crate::tropical::probe::note(format!(
                    "[\"pass\",{limit},{found},{labels},{:.3}]",
                    started.elapsed().as_secs_f64()
                ));
            }
            if answer.is_none()
                && let Some(last) = best
            {
                let w = i32::from(last.duration) - 2 * i32::from(horizon);
                crate::tropical::probe::note(format!(
                    "[\"solved\",{horizon},{w},{labels},{:.3}]",
                    started.elapsed().as_secs_f64()
                ));
                passes = vec![(w - 2, 3), (w - 1, 3), (w, 6), (w, 3), (w, 1)];
                answer = Some(Candidate {
                    actions: trace.actions(last.entry()),
                    score: Score {
                        quality: last.state.quality,
                        steps: u16::from(horizon),
                        duration: last.duration,
                    },
                });
            }
            if answer.is_some()
                && let Some((limit, most)) = passes.pop()
            {
                let started = std::time::Instant::now();
                let built = self.bound.add_timed(horizon, limit, most, stop, stats);
                let slack = BoundError::optional(built)?.unwrap_or_default();
                crate::tropical::probe::note(format!(
                    "[\"tables\",{limit},{slack:?},{:.3}]",
                    started.elapsed().as_secs_f64()
                ));
                slow = Some((limit, horizon));
                redo = Some(horizon);
                continue;
            }
            if let Some(candidate) = answer {
                return Ok(HorizonResult::Solved(candidate));
            }
            attempts.push(Attempt {
                expanded: stats.expanded_labels - before,
                bounds,
            });
        }
        Ok(HorizonResult::Handoff)
    }
}

#[cfg(test)]
pub(super) mod tests;
