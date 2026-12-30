//! Exact fixed-length search for macros that reach the quality cap.
//!
//! For each length the real simulator determines legality. Relaxed remaining
//! rewards can reject a prefix, but only an exhausted layer can win.
//! If Horizon gives up at a length, Contour solves the whole craft from the start.
mod bound;
mod durability;
mod settings;

use super::{
    Candidate, CheckedSettings, CraftSettings, Query, Score, Statistics, best_quality,
    bound_table::{self, BoundTable, FrozenBound},
    contour::{ColumnWidth, PooledQualityBound},
    layer::{Pending, PendingLabel, PrunedLayer, SameDepth},
    reversed,
    shared_action::SharedAction,
    sort_key,
    state_block::{StateBlock, States},
    trace::{Entry, Recorded, Trace},
    view::{Edge, State},
};
use crate::{
    AtomicFlag, SolverException,
    actions::{ActionCombo, FULL_SEARCH_ACTIONS, duration, use_action_combo},
    utils::ScopedTimer,
};
use bound::{Axis, Bound, BoundError, Child, ChildBound, Frozen, LayerBound, Verdict};
use dp_tables::{
    BuildError, Graph, Recurrence, label_list::append, one_if, recurrence::Action as Transition,
};
use durability::{DurabilityGraph, ProgressInSteps};
use raphael_sim::{Action, SimulationState};
use rayon::prelude::*;
use settings::{CapExcluded, HorizonSettings};
use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::TryReserveError;
use std::num::NonZeroU8;
use std::ops::AddAssign;
use tropical_algebra::Monomial;

const DEFAULT_HORIZON: u8 = 30;
const MAX_HORIZON: u8 = 2 * DEFAULT_HORIZON;
/// A bound with more nodes is not built.
const NODE_LIMIT: usize = 24_000;
const CHUNK: usize = 96;
/// Build the pooled bound before a length that is expected to expand more labels than this, unless
/// the columns of its table are wide.
const LARGE_LENGTH: u64 = if cfg!(test) { 8 } else { 4_000_000 };
/// The number of cell updates (see `Estimate::updates`) that filling Contour's table does in the
/// time in which Horizon expands one label. This is the median of 476 crafts in a native build on
/// a GitHub runner. `Bound::choose_prices` assumes that updates of Horizon's tables take as long.
const UPDATES_PER_LABEL: u64 = 3_900;

const PART: usize = CHUNK * 512;

pub(super) enum HorizonResult {
    Solved(Candidate),
    /// Only the query's plan or bound and the counters survive a handoff.
    Handoff,
}

enum AtLength {
    Fastest(Candidate),
    Exhausted(LabelCounts),
    Handoff,
}

pub(super) type RewardRule =
    fn(&Graph<State, Edge>, u16) -> Result<Recurrence<State, Edge>, BuildError>;

pub(super) struct HorizonSolver<'a> {
    query: &'a Query<'a>,
    settings: HorizonSettings,
    bound: Bound,
    timing: BoundTiming,
    /// The graph for `durability`, if it was explored before the table is needed.
    durability_graph: Option<DurabilityGraph>,
    durability: OnceCell<Option<ProgressInSteps>>,
}

/// Cover the deficit on one axis and maximize the priced reward on the other.
pub(super) fn reward_in_exact_steps(
    graph: &Graph<State, Edge>,
    target: u16,
) -> Result<Recurrence<State, Edge>, BuildError> {
    dp_tables::all(graph)
        .budget(MAX_HORIZON.into())
        .demand(target)
        .max_plus(|actions, steps, need, reward| {
            actions.best(|Transition { to, edge, weight }| {
                let left = steps - edge.steps;
                let need = need.saturating_sub(edge.cover);
                let finish = left.is_zero() & need.is_zero() & edge.can_end;
                weight * (reward(to, left, need) + one_if(finish))
            })
        })
}

impl<'a> HorizonSolver<'a> {
    fn solve(&mut self, stats: &mut Statistics) -> Result<HorizonResult, SolverException> {
        let mut previous = None;
        for steps in self.bound.candidate_lengths() {
            if self.should_switch_to_contour(steps, previous.take(), stats)? {
                return Ok(HorizonResult::Handoff);
            }
            if self.prices_rule_out(steps, stats)? {
                continue;
            }
            match self.fastest_finish(steps, stats)? {
                AtLength::Fastest(winner) => return Ok(HorizonResult::Solved(winner)),
                AtLength::Exhausted(counts) => previous = Some(counts),
                AtLength::Handoff => return Ok(HorizonResult::Handoff),
            }
        }
        Ok(HorizonResult::Handoff)
    }

    pub(super) fn shortest_at_full_quality(
        query: &'a Query<'a>,
        stats: &mut Statistics,
    ) -> Result<HorizonResult, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Horizon");
        let Some(mut solver) = Self::for_full_quality(query, stats)? else {
            return Ok(HorizonResult::Handoff);
        };
        match solver.solve(stats) {
            // Contour can use the memory released by this search.
            Err(SolverException::OutOfMemory | SolverException::SearchQueueCapacityExceeded) => {
                Ok(HorizonResult::Handoff)
            }
            result => result,
        }
    }
}

#[derive(Clone, Copy)]
struct Label {
    state: SimulationState,
    /// The number of steps so far that take 3 seconds. The others take 2.
    slow_steps: u8,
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

    fn prune(labels: &mut SameDepth<Self>, (): ()) {
        prune(labels);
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
    /// A label is not needed if the term of another label with the same key covers its term.
    fn term(&self) -> Monomial<3> {
        Monomial::new(
            self.state.quality.into(),
            [
                self.state.cp.into(),
                best_quality(self.state) as i32,
                -i32::from(self.slow_steps),
            ],
        )
    }
    /// Whether this unfinished macro can still be better than the finished macro `best`, which has
    /// the same length. It still needs a final synthesis, which is a slow step.
    fn may_improve(&self, best: &Self) -> bool {
        self.slow_steps < best.slow_steps
    }
    /// Whether this finished macro is better than `other`, which has the same length.
    fn faster_than(&self, other: &Self) -> bool {
        let score = |v: &Self| (v.slow_steps, Reverse(v.state.quality));
        score(self) < score(other)
    }
}

// In each key group all earlier labels have at least as much CP.
// At equal CP, fewer slow steps win first, then greater quality.
// No later label can strictly dominate an earlier one.
fn prune(same_depth: &mut SameDepth<Label>) {
    let labels = same_depth.as_mut_slice();
    let Some(slowest) = labels.iter().map(|x| usize::from(x.slow_steps)).max() else {
        return;
    };
    labels.par_sort_unstable_by_key(|x| {
        let (effects, progress, durability) = x.key();
        let state = &x.state;
        (
            effects,
            sort_key([
                progress,
                durability,
                reversed(state.cp),
                x.slow_steps.into(),
            ]),
            sort_key([
                0,
                0,
                reversed(state.quality),
                reversed(state.unreliable_quality),
            ]),
        )
    });
    // best[t] is one more than the greatest quality of the earlier labels of this group with at
    // most t slow steps, or zero if there are none.
    let mut best = [0u32; u8::MAX as usize + 1];
    let mut used = 0;
    let mut group = 0;
    for i in 0..labels.len() {
        let x = labels[i];
        if used == 0 || labels[used - 1].key() != x.key() {
            group = used;
            best[..=slowest].fill(0);
        }
        let t = usize::from(x.slow_steps);
        let q = 1 + u32::from(x.state.quality);
        let term = x.term();
        // `best` holds only `quality`, which is enough to cover a label without
        // `unreliable_quality`. For the others, look for one label that covers both.
        if best[t] >= q
            && (x.state.unreliable_quality == 0
                || (labels[group..used].iter().rev()).any(|y| y.term().covers(term)))
        {
            continue;
        }
        for y in &mut best[t..=slowest] {
            if *y >= q {
                break;
            }
            *y = q;
        }
        labels[used] = x;
        used += 1;
    }
    same_depth.truncate(used);
}

/// Split the labels into parts of at most `PART`. A part can hold several
/// small groups, so that a small layer is still expanded in one step.
fn into_parts(layer: PrunedLayer<Label>) -> Result<Vec<Vec<Label>>, TryReserveError> {
    let mut parts: Vec<Vec<Label>> = Vec::new();
    for labels in layer.into_groups() {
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
    durability: Option<&'a ProgressInSteps>,
}

impl Checks<'_> {
    fn durability_allows(&self, bound: ChildBound<'_>, state: SimulationState) -> bool {
        self.durability
            .is_none_or(|b| b.allows(state, bound.steps_left().get()))
    }

    /// Contour's bound is not checked, because its result is the same for every number of steps.
    fn count(&self, labels: &[Label]) -> LabelCounts {
        let runs = || labels.chunk_by(|a, b| a.state.effects == b.state.effects);
        let allowed = |steps_fewer| runs().map(|run| self.count_run(run, steps_fewer)).sum();
        LabelCounts {
            expanded: labels.len(),
            one_fewer: allowed(NonZeroU8::MIN),
            two_fewer: allowed(const { NonZeroU8::new(2).unwrap() }),
        }
    }

    /// The number of labels in `run` that the bounds allow with `steps_fewer` steps fewer. All of
    /// them have the same effects.
    fn count_run(&self, run: &[Label], steps_fewer: NonZeroU8) -> usize {
        let Some(Child::Unfinished(bound)) = self.bound.after(steps_fewer) else {
            return 0;
        };
        let Some(frozen) = self.bound.freeze(run[0].state.effects, steps_fewer) else {
            let allowed =
                |v: &&Label| bound.allows(v.state) && self.durability_allows(bound, v.state);
            return run.iter().filter(allowed).count();
        };
        let counts = run.chunks(StateBlock::LEN).map(|labels| {
            let uppers = frozen.upper(States::new(labels.iter().map(|v| v.state)));
            (labels.iter().zip(uppers.to_array()))
                .filter(|&(v, upper)| upper >= 0 && self.durability_allows(bound, v.state))
                .count()
        });
        counts.sum()
    }

    fn expand(&self, labels: &Recorded<'_, Label>) -> Result<Vec<Label>, TryReserveError> {
        // An unfinished child cannot finish if its bound is negative.
        let min_upper = 0;
        bound_table::expand(
            &self.settings,
            labels,
            self.bound,
            min_upper,
            |v, parent, shared, upper| self.child(v, parent, shared, upper),
        )
    }

    #[inline]
    fn child(
        &self,
        v: &Label,
        parent: u32,
        shared: &SharedAction<Frozen<'_>>,
        upper: Option<i32>,
    ) -> Option<Label> {
        let sim = &self.settings.simulator_settings;
        let child = self.bound.after(shared.steps())?;
        let state = shared.apply(&self.settings, v.state)?;
        let allowed = match child {
            Child::Last => state.progress >= sim.max_progress && state.quality >= sim.max_quality,
            Child::Unfinished(_) if state.is_final(sim) => false,
            Child::Unfinished(bound) => {
                debug_assert!(upper.is_none() || bound.allows(state));
                (upper.is_some() || bound.allows(state))
                    && self.durability_allows(bound, state)
                    && self.quality_bound.is_none_or(|b| b.may_reach_cap(state))
            }
        };
        if !allowed {
            return None;
        }
        Some(Label {
            state,
            slow_steps: v.slow_steps + shared.slow_steps(),
            parent,
            action: Some(shared.action()),
        })
    }
}

/// When to build Contour's bound if the search has not stalled and memory does not run short.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundTiming {
    /// Before a length that is expected to be large, or after `MISSES` lengths without a solution.
    BeforeLength,
    /// Once the search has cost as much as filling the table of the bound. A craft that Horizon
    /// solves sooner pays at most for the plan.
    AfterEqualWork,
}

/// The number of cell updates that take as long as expanding the labels so far.
fn search_work(stats: &Statistics) -> u64 {
    (stats.expanded_labels as u64).saturating_mul(UPDATES_PER_LABEL)
}

/// Whether the search has cost as much as filling the table of Contour's bound. The tables that
/// `Bound::choose_prices` added are part of that cost.
fn quality_bound_is_due(
    query: &Query<'_>,
    bound: LayerBound<'_>,
    stats: &Statistics,
) -> Result<bool, SolverException> {
    // Planning takes time too, so do not plan the bound for a small search. Tests always plan it.
    let small = if cfg!(test) { 0 } else { bound.layer_size() };
    let work = search_work(stats).saturating_add(bound.chosen_work());
    if work <= (small as u64).saturating_mul(UPDATES_PER_LABEL) {
        return Ok(false);
    }
    // If no table fits then the bound costs nothing, and `search` stops once its work slows.
    let table_work = query.quality_bound_work()?;
    Ok(table_work.is_none_or(|table_work| work >= table_work))
}

/// The labels of a length that has no solution. The durability table can be built in the middle of
/// a length. The labels expanded before that count, even if this table excludes them.
#[derive(Clone, Copy, Default)]
struct LabelCounts {
    expanded: usize,
    /// How many of them the bounds of this length allow with one step fewer. The search of the
    /// shorter length can have expanded another number, because the bounds have changed since.
    one_fewer: usize,
    /// The same with two steps fewer.
    two_fewer: usize,
}

impl AddAssign for LabelCounts {
    fn add_assign(&mut self, other: Self) {
        self.expanded += other.expanded;
        self.one_fewer += other.one_fewer;
        self.two_fewer += other.two_fewer;
    }
}

impl LabelCounts {
    /// The work grows faster with each length until one succeeds. If the growth slows, full
    /// quality is probably out of reach. A length that the tables exclude counts as zero labels.
    fn stalled(self) -> bool {
        self.expanded + self.two_fewer <= 2 * self.one_fewer
    }

    // Scheduling only. If the last failed length took b expansions, and its
    // bounds allow a of them with one step fewer, continuing the growth rate
    // predicts b*b/a next.
    // The alphabet cap limits an unstable forecast when a was tiny.
    // Neither the extrapolation nor its cap is a bound on live labels.
    fn forecast_large(self) -> bool {
        let n = self.expanded as u64;
        let predicted =
            (n * n / self.one_fewer.max(1) as u64).min(n * FULL_SEARCH_ACTIONS.len() as u64);
        predicted > LARGE_LENGTH
    }
}

impl<'a> HorizonSolver<'a> {
    fn prices_rule_out(
        &mut self,
        steps: NonZeroU8,
        stats: &mut Statistics,
    ) -> Result<bool, SolverException> {
        let verdict =
            self.bound
                .choose_prices(steps, search_work(stats), self.query.stop(), stats)?;
        Ok(verdict == Verdict::Excluded)
    }

    fn should_switch_to_contour(
        &mut self,
        steps: NonZeroU8,
        previous: Option<LabelCounts>,
        stats: &mut Statistics,
    ) -> Result<bool, SolverException> {
        let stalled = previous.is_some_and(LabelCounts::stalled);
        if self.query.cached_quality_bound().is_some() {
            return Ok(stalled);
        }
        if !self.settings.allow_non_max_quality_solutions {
            return Ok(false);
        }

        const MISSES: u8 = 4;
        let first = *self.bound.candidate_lengths.start();
        let expensive = steps.get() - first >= MISSES
            || stats.expanded_labels > self.bound.layer_size()
            || previous.is_some_and(LabelCounts::forecast_large);
        // Wide columns seldom rule out full quality. Wait until the search justifies the cost.
        if expensive
            && self.timing == BoundTiming::BeforeLength
            && self.query.quality_bound_column_width()? == Some(ColumnWidth::Wide)
        {
            self.timing = BoundTiming::AfterEqualWork;
        }
        let due = expensive && self.timing == BoundTiming::BeforeLength;
        if !stalled && !self.bound.stopped_early && !due {
            return Ok(false);
        }
        let durability = self.durability.get().and_then(Option::as_ref);
        let graph = self.durability_graph.as_ref();
        let other =
            durability.map_or(0, ProgressInSteps::bytes) + graph.map_or(0, DurabilityGraph::bytes);
        let quality = self
            .query
            .build_quality_bound(other, &mut self.bound, stats)?;
        Ok(!quality.root_may_reach_cap() || stalled && !quality.has_table())
    }

    fn for_full_quality(
        query: &'a Query<'a>,
        stats: &mut Statistics,
    ) -> Result<Option<Self>, SolverException> {
        let craft = query.settings();
        let settings = HorizonSettings::new(craft);
        let axis = Axis::select(&craft.simulator_settings);
        let bound = Self::price_bound(query, settings, axis, stats)?;
        let first = bound.as_ref().map(|b| *b.candidate_lengths.start());
        let mut durability_graph = None;
        if axis == Axis::Quality && first.is_none_or(|steps| steps > DEFAULT_HORIZON) {
            // Even when Horizon has no candidate length, a progress proof can settle the craft.
            durability_graph = Self::check_progress(query, stats)?;
        }
        Ok(bound.map(|bound| Self {
            query,
            settings,
            bound,
            timing: if settings.allow_non_max_quality_solutions {
                BoundTiming::BeforeLength
            } else {
                BoundTiming::AfterEqualWork
            },
            durability_graph,
            durability: OnceCell::new(),
        }))
    }

    fn price_bound(
        query: &Query<'_>,
        settings: HorizonSettings,
        axis: Axis,
        stats: &mut Statistics,
    ) -> Result<Option<Bound>, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Horizon / Bound");
        let craft = query.settings();
        // The search retries a failed estimate when it needs Contour's bound.
        let contour_is_cheaper = |work| {
            craft.allow_non_max_quality_solutions
                && query
                    .quality_bound_work()
                    .map_or(true, |cost| cost.is_some_and(|cost| cost <= work))
        };
        match Bound::build(
            settings,
            axis,
            query.reward_rule(),
            contour_is_cheaper,
            query.stop(),
            stats,
        ) {
            Ok(bound) => Ok(Some(bound)),
            Err(BoundError::Interrupted) => Err(SolverException::Interrupted),
            Err(BoundError::CapExcluded(_)) if craft.required_quality() == craft.max_quality() => {
                Err(SolverException::NoSolution)
            }
            Err(BoundError::CapExcluded(_) | BoundError::Unavailable) => Ok(None),
        }
    }

    fn check_progress(
        query: &Query<'_>,
        stats: &mut Statistics,
    ) -> Result<Option<DurabilityGraph>, SolverException> {
        let _timer = ScopedTimer::new("Tropical / Horizon / Progress Certificate");
        let stop = query.stop();
        let graph = bound::optional(DurabilityGraph::explore(query.settings(), stop))?;
        if let Some(graph) = &graph
            && bound::optional(graph.check_progress(stop, stats))? == Some(Verdict::Excluded)
        {
            return Err(SolverException::NoSolution);
        }
        Ok(graph)
    }

    // Schedule only after enough work to justify the extra
    // projection. The two admissible bounds intersect in any order.
    // Charging a layer per price is a performance choice.
    fn durability_bound<'b>(
        settings: CraftSettings,
        stop: &AtomicFlag,
        bound: LayerBound<'_>,
        graph: &mut Option<DurabilityGraph>,
        durability: &'b OnceCell<Option<ProgressInSteps>>,
        incoming: usize,
        stats: &mut Statistics,
    ) -> Result<Option<&'b ProgressInSteps>, SolverException> {
        if bound.axis() != Axis::Quality
            || stats.expanded_labels + incoming <= 4 * bound.layer_size()
        {
            return Ok(None);
        }
        let table = match durability.get() {
            Some(table) => table,
            None => {
                let _timer = ScopedTimer::new("Tropical / Horizon / Durability Projection");
                let graph = match graph.take() {
                    Some(graph) => Ok(graph),
                    None => DurabilityGraph::explore(settings, stop),
                };
                let built = graph.and_then(|graph| ProgressInSteps::build(&graph, stop, stats));
                let built = bound::optional(built)?;
                durability.get_or_init(|| built)
            }
        };
        Ok(table.as_ref())
    }

    fn fastest_finish(
        &mut self,
        steps: NonZeroU8,
        stats: &mut Statistics,
    ) -> Result<AtLength, SolverException> {
        let query = self.query;
        let settings = self.settings;
        let sim = &settings.simulator_settings;
        let stop = query.stop();
        let prepared = bound::optional(self.bound.prepare(steps, stop, stats))?;
        let Some(mut layers) = prepared else {
            return Ok(AtLength::Handoff);
        };
        let mut pending = Pending::new();
        let mut trace = Trace::new();
        pending.push(Label {
            state: SimulationState::new(sim),
            slow_steps: 0,
            parent: 0,
            action: None,
        })?;
        stats.generated_labels += 1;
        let mut best: Option<Label> = None;
        let mut written_bytes = 0;
        let mut total = LabelCounts::default();
        while let Some(bound) = layers.next_layer(written_bytes) {
            if stop.is_set() {
                return Err(SolverException::Interrupted);
            }
            let (_, layer) = pending.advance().into_depth_and_layer();
            let current = into_parts(layer.prune(())?)?;
            let count = current.iter().map(Vec::len).sum::<usize>();
            // The sum over all layers can exceed `usize` on the web.
            written_bytes = written_bytes.saturating_add(count.saturating_mul(size_of::<Label>()));
            let durability = Self::durability_bound(
                query.settings(),
                stop,
                bound,
                &mut self.durability_graph,
                &self.durability,
                count,
                stats,
            )?;
            let durability_bytes = durability.map_or(0, ProgressInSteps::bytes)
                + (self.durability_graph.as_ref()).map_or(0, DurabilityGraph::bytes);
            let other_bytes = |labels: usize, pending: &Pending<Label>, trace: &Trace| {
                durability_bytes + labels * size_of::<Label>() + pending.bytes() + trace.bytes()
            };
            let mut left = count;
            // Bound transient storage even when one layer fans out widely.
            for input in current {
                if stop.is_set() {
                    return Err(SolverException::Interrupted);
                }
                query.make_room(other_bytes(left, &pending, &trace), &mut layers)?;
                let bound = layers.current();
                let checks = Checks {
                    settings,
                    bound,
                    quality_bound: query.cached_quality_bound(),
                    durability,
                };
                // The closure makes formal verification easier than a method path does.
                #[expect(clippy::redundant_closure_for_method_calls)]
                let input = trace.record(&input, |label| label.entry())?;
                let siblings = input
                    .par_chunks(CHUNK)
                    .map(|chunk| Ok((checks.expand(&chunk)?, checks.count(chunk.labels()))))
                    .collect::<Result<Vec<_>, TryReserveError>>()?;
                for (out, counts) in siblings {
                    total += counts;
                    stats.expanded_labels += counts.expanded;
                    stats.generated_labels += out.len();
                    for v in out {
                        if v.state.progress >= sim.max_progress {
                            if best.is_none_or(|best| v.faster_than(&best)) {
                                best = Some(v);
                            }
                        } else if best.is_none_or(|best| v.may_improve(&best)) {
                            pending.push(v)?;
                        }
                    }
                }
                // A solution proves that the cap can be reached. The bound could still remove
                // labels, but do not build it only for that.
                if best.is_none()
                    && checks.quality_bound.is_none()
                    && (pending.exceeds_limit()
                        || self.timing == BoundTiming::AfterEqualWork
                            && quality_bound_is_due(query, bound, stats)?)
                {
                    let other = other_bytes(left, &pending, &trace);
                    let quality_bound = query.build_quality_bound(other, &mut layers, stats)?;
                    if !quality_bound.root_may_reach_cap() {
                        return Ok(AtLength::Handoff);
                    }
                    pending.retain(|v| quality_bound.may_reach_cap(v.state));
                }
                if pending.exceeds_limit() {
                    // Remove the labels that were added before `best` was found and are slower.
                    if let Some(best) = best {
                        pending.retain(|v| v.may_improve(&best));
                    }
                    // A later batch cannot revive a dominated label.
                    pending.prune(())?;
                }
                left -= input.labels().len();
            }
            query.report(stats.expanded_labels);
        }
        if stop.is_set() {
            return Err(SolverException::Interrupted);
        }
        if let Some(last) = best {
            let candidate = Candidate {
                actions: trace.actions(last.entry()),
                score: Score {
                    quality: last.state.quality,
                    steps: u16::from(steps.get()),
                    duration: duration(steps.get(), last.slow_steps),
                },
            };
            return Ok(AtLength::Fastest(candidate));
        }
        Ok(AtLength::Exhausted(total))
    }
}

#[cfg(test)]
pub(super) mod tests;
