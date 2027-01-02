//! Exact all-length optimization, also for crafts that must reach max quality.
//! Each run of the beam search expands a limited number of labels per length. The others wait.
mod beam_search;
mod expand;
mod pareto_front;
mod progress;
pub(super) mod quality_bound;
mod search_queue;

use std::num::NonZeroUsize;

use raphael_sim::*;
use tropical_algebra::Monomial;

use crate::{
    SolverException,
    actions::ActionCombo,
    tropical::{
        CheckedSettings, Score, Solution, SolveContext, Statistics,
        layer::{EffectsKey, Pending, PendingLabel, QueuedLayer, SameDepth},
        reversed, sort_key,
        template_graph::Template,
        trace::{Entry, Recorded, Trace},
    },
    utils::ScopedTimer,
};
use beam_search::BeamSearch;
use dp_tables::{
    BuildError, Graph, Recurrence, Transition, done_if,
    memory::{Buffer, MemoryBudget, OutOfMemory},
};
use pareto_front::SortEntry;
use progress::Breakpoints;
pub(super) use quality_bound::QualityBound;
use quality_bound::{PooledEdge, RootBound};

const TWICE: NonZeroUsize = NonZeroUsize::new(2).unwrap();

pub(super) fn best_at_any_length(
    context: &mut SolveContext<'_>,
    stats: &mut Statistics,
) -> Result<Solution, SolverException> {
    let _timer = ScopedTimer::new("Tropical / Contour");
    context.drop_bound_that_ran_out_of_memory();
    let best = solve(context, stats)?;
    if context.stop().is_set() {
        return Err(SolverException::Interrupted);
    }
    best.ok_or(SolverException::NoSolution)
}

fn solve(
    context: &SolveContext<'_>,
    stats: &mut Statistics,
) -> Result<Option<Solution>, SolverException> {
    let quality = context.get_or_build_quality_bound(stats)?;
    let mut search = BeamSearch::new(context, quality)?;
    let mut beam_width = search.initial_width();
    let mut best = None;
    while search.has_waiting_labels() {
        best = search.run(beam_width, best, stats)?;
        beam_width = beam_width.saturating_mul(TWICE);
    }
    Ok(best)
}

/// The most quality a macro can still earn while finishing progress.
/// The table spends CP, durability and the value of certain buffs from one pool.
pub(super) fn quality_with_cp_and_durability(
    graph: &Graph<Template, PooledEdge>,
    pooled_cp: u16,
    progress: i32,
) -> Result<Recurrence<Template, PooledEdge>, BuildError> {
    dp_tables::from_root(graph)
        .budget(pooled_cp)
        // For a refund, free_moves_left must fall by more than the CP returned.
        .fill_order(|state, cp| cp + state.free_moves_left())
        .demand(progress)
        .max_plus(|actions, cp, progress, quality| {
            actions.best(|Transition { to, edge, gain }| {
                let cp = cp.require(edge.min_cp) - edge.cost;
                let progress = progress.saturating_sub(edge.progress);
                let can_stop = progress.is_zero() & edge.can_end;
                gain * (quality(to, cp, progress) + done_if(can_stop))
            })
        })
}

/// `SimulationState` ends in padding that would make a label 40 bytes, so its fields are separate.
#[derive(Clone, Copy)]
struct Label {
    effects: Effects,
    parent: u32,
    cp: u16,
    durability: u16,
    progress: u16,
    quality: u16,
    unreliable_quality: u16,
    duration: u16,
    upper: u16,
    action: Option<ActionCombo>,
}

const _: () = assert!(size_of::<Label>() == 32);

struct LabelFields {
    state: SimulationState,
    duration: u16,
    upper: u16,
    parent: u32,
    action: Option<ActionCombo>,
}

impl From<LabelFields> for Label {
    fn from(fields: LabelFields) -> Self {
        let LabelFields {
            state,
            duration,
            upper,
            parent,
            action,
        } = fields;
        let SimulationState {
            cp,
            durability,
            progress,
            quality,
            unreliable_quality,
            effects,
        } = state;
        Self {
            effects,
            parent,
            cp,
            durability,
            progress,
            quality,
            unreliable_quality,
            duration,
            upper,
            action,
        }
    }
}

impl Label {
    fn root(context: &SolveContext<'_>, root_bound: RootBound) -> Self {
        Self::from(LabelFields {
            state: SimulationState::new(&context.settings().simulator_settings),
            duration: 0,
            upper: root_bound.upper(),
            parent: 0,
            action: None,
        })
    }

    fn entry(&self) -> Entry {
        self.action.map(|action| (self.parent, action))
    }

    fn key(&self) -> (EffectsKey, u16) {
        (EffectsKey::new(self.effects), self.progress)
    }

    fn rank(&self) -> u64 {
        sort_key([self.upper, self.quality, self.cp, reversed(self.duration)])
    }

    // Removing dominated labels is exact at a fixed depth, and also if the dominating label has
    // fewer steps and was expanded. Higher durability may upgrade an underfunded last Groundwork
    // but cannot shorten a live prefix.
    //
    // The final quality of any suffix is min(quality + b, best_quality + a), where
    // a and b depend only on the suffix, or `u16::MAX` if that is less. If both qualities
    // are greater then the final quality is greater, unless both reach max quality.
    fn term(self, steps: Steps) -> Monomial<4> {
        TermFields {
            cp: self.cp,
            durability: self.durability,
            quality: self.quality,
            best_quality: self.quality.saturating_add(self.unreliable_quality),
            duration: self.duration,
        }
        .term(steps)
    }
}

impl PendingLabel for Label {
    fn state(&self) -> SimulationState {
        SimulationState {
            cp: self.cp,
            durability: self.durability,
            progress: self.progress,
            quality: self.quality,
            unreliable_quality: self.unreliable_quality,
            effects: self.effects,
        }
    }

    fn action(&self) -> Option<ActionCombo> {
        self.action
    }

    type Rule = RootBound;

    const INDEX_BYTES: usize = size_of::<SortEntry>() + size_of::<u32>();

    fn undominated(
        labels: SameDepth<'_, Self>,
        root_bound: RootBound,
        memory: &MemoryBudget,
    ) -> Result<Buffer<u32>, OutOfMemory> {
        pareto_front::undominated(
            labels.labels(),
            pareto_front::Older::default(),
            root_bound,
            memory,
        )
    }
}

#[derive(Clone, Copy)]
enum Steps {
    Same(RootBound),
    /// Any finish of the longer label also works from the shorter one. It then gives at least the
    /// same quality in fewer steps, so the durations do not matter.
    Fewer,
}

struct TermFields {
    cp: u16,
    durability: u16,
    quality: u16,
    best_quality: u16,
    duration: u16,
}

impl TermFields {
    fn term(self, steps: Steps) -> Monomial<4> {
        let (time, needed) = match steps {
            Steps::Same(root_bound) => {
                let time = i32::from(u16::MAX - self.duration);
                (
                    time,
                    if root_bound.below_max_quality() {
                        0
                    } else {
                        time
                    },
                )
            }
            Steps::Fewer => (u16::MAX.into(), u16::MAX.into()),
        };
        // One point of quality is worth more than any duration.
        let value = |quality: u16| ((i32::from(quality) - (1 << 15)) << 16) | time;
        Monomial::new(
            self.cp.into(),
            [
                self.durability.into(),
                value(self.quality),
                value(self.best_quality),
                needed,
            ],
        )
    }
}

#[cfg(test)]
mod independent;
#[cfg(test)]
mod tests;
