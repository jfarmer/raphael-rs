//! One pass over increasing primitive lengths. The current labels are
//! removed before expansion. Every child is strictly deeper.
use super::{
    ContourSolver, Label, LabelsByDepth, Statistics, Trace,
    expand::{Expansion, SearchMode},
    frontier::{Frontier, LayerExpansion, Remembered},
    layers::{self, ExpandedLayer},
    policy,
};
use crate::SolverException;
use std::ops::ControlFlow::{self, Break};

/// The duration of a macro with more steps might not fit in a `u16`. No action takes more
/// than 3 seconds.
const MAX_STEPS: u16 = u16::MAX / 3;

#[derive(Clone, Copy)]
pub(super) struct Pass<'a> {
    pub solver: &'a ContourSolver<'a>,
    pub mode: SearchMode<'a>,
    pub floor: u16,
}

pub(super) struct SearchState {
    pub frontier: Frontier,
    pub saved: LabelsByDepth,
    pub trace: Trace,
    /// The last layer, if all its labels were expanded and the history does not contain them.
    pub last: ExpandedLayer,
}

impl SearchState {
    fn waiting(&self) -> bool {
        let pending = &self.frontier.pending;
        self.saved.reaches(pending.next_depth()) || pending.waiting()
    }

    /// Expand the next layer. `Break` ends a proposal that reached its work limit.
    fn step(
        &mut self,
        pass: Pass<'_>,
        stats: &mut Statistics,
    ) -> Result<ControlFlow<()>, SolverException> {
        let solver = pass.solver;
        let settings = *solver.query.settings();
        let cut = self
            .frontier
            .cut(settings.simulator_settings.max_quality, pass.floor);
        self.frontier.drop_unused(cut);
        let depth = self.frontier.pending.next_depth();
        // The longest action combo has 3 steps. Keep this check before `advance`. It makes formal
        // verification easier, because the depth then cannot overflow in `advance`.
        if depth > MAX_STEPS - 3 {
            return Err(SolverException::SearchQueueCapacityExceeded);
        }
        let mut queued = self.frontier.pending.advance();
        crate::tropical::clock::time("requeue", || queued.layer.push_list(self.saved.take(depth)))?;
        let last = std::mem::take(&mut self.last);
        let ceiling = solver.quality_bound.ceiling();
        let sources = layers::into_sources(queued, cut, ceiling, &last, self.frontier.history())?;
        drop(last);
        let expansion = Expansion {
            settings,
            depth,
            cut,
        };
        if matches!(pass.mode, SearchMode::Proposal) {
            let mut sources = sources.into_vec();
            policy::propose(&mut sources);
            if self.trace.len().saturating_add(sources.len()) > policy::PROPOSAL_LABELS {
                return Ok(Break(()));
            }
            return self.expand(pass, expansion, &sources, stats);
        }
        let remembered = crate::tropical::clock::time("history", || self.frontier.remember(depth, &sources))?;
        crate::tropical::clock::count(&crate::tropical::clock::EXPANDED, sources.len());
        let flow = self.expand(pass, expansion, sources.as_slice(), stats)?;
        if remembered == Remembered::No {
            self.last = ExpandedLayer {
                depth,
                labels: sources,
            };
        }
        Ok(flow)
    }

    fn expand(
        &mut self,
        pass: Pass<'_>,
        expansion: Expansion,
        sources: &[Label],
        stats: &mut Statistics,
    ) -> Result<ControlFlow<()>, SolverException> {
        // The closure makes formal verification easier than a method path does.
        #[expect(clippy::redundant_closure_for_method_calls)]
        let sources = crate::tropical::clock::time("trace", || self.trace.record(sources, |label| label.entry()))?;
        let layer = LayerExpansion {
            expansion,
            mode: pass.mode,
            quality_bound: pass.solver.quality_bound,
            stop: pass.solver.query.stop(),
        };
        layer.run(&sources, &self.trace, &mut self.frontier, stats)
    }

    pub fn exhaust(
        mut self,
        pass: Pass<'_>,
        stats: &mut Statistics,
    ) -> Result<Self, SolverException> {
        while self.waiting() {
            if pass.solver.query.stop().is_set() {
                return Err(SolverException::Interrupted);
            }
            match self.step(pass, stats) {
                // A proposal only looks for an incumbent, so keep the one found so far.
                Err(
                    SolverException::OutOfMemory | SolverException::SearchQueueCapacityExceeded,
                ) if matches!(pass.mode, SearchMode::Proposal) => {
                    break;
                }
                result => {
                    if result?.is_break() {
                        break;
                    }
                }
            }
            pass.solver.query.report(stats.expanded_labels);
        }
        Ok(self)
    }
}

#[test]
fn an_expanded_label_removes_labels_with_one_step_more() {
    use super::{LabelFields, layers::Expanded, quality_bound::Ceiling};
    use crate::tropical::{layer::Layer, layer::QueuedLayer, tests::settings};
    use raphael_sim::{Action, SimulationState};

    let state = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let cut = super::expand::Cut::new(super::expand::Limits {
        incumbent: 0,
        best_steps: u16::MAX,
        floor: 0,
        lowest: 0,
    });
    let sources = |depth, duration, last: &ExpandedLayer, history: Option<&Expanded>| {
        let mut layer = Layer::default();
        let label = Label::from(LabelFields {
            state,
            duration,
            upper: 100,
            parent: 0,
            action: None,
        });
        layer.push(label).unwrap();
        let queued = QueuedLayer { depth, layer };
        layers::into_sources(queued, cut, Ceiling::without_table(100), last, history).unwrap()
    };
    let none = ExpandedLayer::default();
    let slow = sources(3, 9, &none, None);
    let mut history = Expanded::new();
    history.add(3, &slow).unwrap();
    for (depth, left) in [(2, 1), (3, 1), (4, 0), (5, 1)] {
        assert_eq!(
            sources(depth, 6, &none, Some(&history)).len(),
            left,
            "{depth}"
        );
    }
    assert_eq!(sources(3, 9, &none, Some(&history)).len(), 0);
    let last = ExpandedLayer {
        depth: 3,
        labels: slow,
    };
    for (depth, left) in [(2, 1), (3, 1), (4, 0), (5, 1)] {
        assert_eq!(sources(depth, 6, &last, None).len(), left, "{depth}");
    }
}
