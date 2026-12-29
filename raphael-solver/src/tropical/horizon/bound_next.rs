//! An upper bound on what a craft can still reach in a number of steps.
//!
//! The graph keeps the exact number of steps and the last action that adds progress. CP, durability
//! and the uses of Heart and Soul have prices instead of limits.
use super::{CheckedSettings, NODE_LIMIT, bound::Axis};
use crate::{
    AtomicFlag,
    tropical::graph::{LossSamples, Merging, Model, Node, Outcome, Outcomes, Step},
};
use dp_tables_next::{BuildError, End, Graph, KnownNode, Refusal};
use raphael_sim::{Effects, LimitedUse, Settings};
use tropical_algebra::number::Number;

/// How actions and crafts look to the price tables: steps are the budget. The deficit on one axis is
/// the demand, and the other one is the reward.
#[derive(Clone, Copy)]
pub(super) struct Terms {
    axis: Axis,
    base: i32,
    stellar: bool,
}

impl Terms {
    fn new(sim: &Settings, axis: Axis) -> Self {
        let base = match axis {
            Axis::Progress => sim.base_progress,
            Axis::Quality => sim.base_quality,
        };
        Self {
            axis,
            base: 3 * i32::from(base),
            stellar: sim.stellar_steady_hand_charges != 0,
        }
    }

    /// The demand and the reward of an amount of progress and quality.
    ///
    /// A demand is rounded up. The sum of the rounded gains of a macro covers the rounded sum, so no
    /// demand is too high.
    #[inline]
    fn project<N: Number>(self, progress: N, quality: N) -> (N, N) {
        let (amount, reward) = match self.axis {
            Axis::Progress => (progress, quality),
            Axis::Quality => (quality, progress),
        };
        ((amount * 20 + (self.base - 1)).quotient(self.base), reward)
    }

    fn edge(self, step: Step, quality: u16) -> Edge {
        let (gain, reward) = self.project(step.progress, quality.into());
        Edge::Action(ActionEdge {
            steps: step.action.steps(),
            // `explore` limits the demand, so `u16::MAX` covers all of it.
            gain: gain.try_into().unwrap_or(u16::MAX),
            // Even a demand of zero needs an action that finishes the craft.
            end: if step.synthesis {
                End::Allowed
            } else {
                End::Forbidden
            },
            cp: step.cp,
            dur: step.dur,
            limited: step.limited_use(),
            reward,
        })
    }
}

impl Merging for Terms {
    fn key(self, mut e: Effects) -> Effects {
        // The remaining count gates only activation. Renewing a charge keeps every legal transition.
        // The timer and Expedience are exact.
        if self.stellar {
            e.set_stellar_steady_hand_charges(1);
        }
        e
    }

    fn loss_samples(self, _: &Settings) -> LossSamples {
        LossSamples::NONE_AND_ANY
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Edge {
    /// A step without an action. It cannot be the last one.
    Tick,
    Action(ActionEdge),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ActionEdge {
    pub(super) steps: u8,
    pub(super) gain: u16,
    pub(super) end: End,
    pub(super) cp: i32,
    pub(super) dur: i32,
    pub(super) limited: Option<LimitedUse>,
    pub(super) reward: i32,
}

pub(super) fn explore(
    settings: CheckedSettings,
    axis: Axis,
    stop: &AtomicFlag,
) -> Result<Graph<Node, Edge>, BuildError> {
    let sim = &settings.simulator_settings;
    let terms = Terms::new(sim, axis);
    let (demand, _) = terms.project::<i32>(sim.max_progress.into(), sim.max_quality.into());
    if u16::try_from(demand).is_err() {
        return Err(Refusal::TooLarge.into());
    }
    let model = Model::new(terms, settings);
    let mut graph = Graph::explore(model.start(), NODE_LIMIT, stop, |node, out| {
        out.to(model.tick(node), Edge::Tick);
        model.for_each_action(node, |step, outcomes| {
            let to = |Outcome { child, quality }| (child, terms.edge(step, quality));
            match outcomes.map(to) {
                Outcomes::Single((child, edge)) => out.to(child, edge),
                Outcomes::Either(pair) => out.worst_of(pair),
            }
        });
    })?;
    // `best_walk` takes the first of several best moves, and the prices of the next table come from
    // that walk. With the step without an action first, a walk never uses Waste Not if durability is
    // free.
    graph.sort_moves(|child: KnownNode, edge| match *edge {
        Edge::Tick => None,
        Edge::Action(a) => Some((
            child,
            a.steps,
            a.gain,
            a.cp,
            a.dur,
            a.limited,
            a.reward,
            a.end == End::Forbidden,
        )),
    });
    Ok(graph)
}
