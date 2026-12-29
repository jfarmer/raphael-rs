//! The graph of effects behind both bounds. Only adversarial mode uses the second
//! outcome of a touch and the second case of a state.
use super::CheckedSettings;
use crate::actions::{ActionCombo, FULL_SEARCH_ACTIONS, use_action_combo};
use crate::{AtomicFlag, SolverException};
pub(super) use dp_tables::NodeId;
use dp_tables::{
    memory::{OutOfMemory, map_bytes, vec_bytes},
    reach::ReachError,
    table::FillError,
};
use dp_tables_next::BuildError;
use raphael_sim::{
    Action, Combo, Effects, LimitedUse, Settings, SimulationState, TricksOfTheTrade,
};
use rustc_hash::FxHashMap;
use std::ops::Deref;

const CP: u16 = 2000;
const DUR: u16 = 100;

/// The `unreliable_quality` of a node that covers any loss from Poor. It is kept until a touch uses
/// it or it expires.
const ANY_LOSS: u16 = u16::MAX;

/// How much lower the quality is if the last touch that Poor could hit was Poor instead of Normal.
/// This is `SimulationState::unreliable_quality`, as an index into `LossSamples`.
#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq, Hash)]
pub(super) struct LossLevel(u8);

impl LossLevel {
    pub(super) const NONE: Self = Self(0);
    pub(super) const COUNT: usize = 5;

    pub(super) fn index(self) -> usize {
        self.0.into()
    }
}

/// The possible losses for which a bound has values, in ascending order.
///
/// Let F(u) be the most quality that a state can still gain if its possible loss is u.
/// 1. F(u) never falls as u grows, because a larger possible loss never makes a state worse at the
///    same quality.
/// 2. F(u) never grows faster than u. With u - p more quality and the possible loss p instead of u,
///    the state has the same quality after Normal and more after Poor.
///
/// Every sample p therefore gives the upper bound F(p) + max(0, u - p) for F(u). For exact values
/// of F the samples next to u give the smallest bounds. More samples give a tighter bound with more
/// nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LossSamples([u16; LossLevel::COUNT]);

impl LossSamples {
    /// The only samples are no loss and any loss. The two cases of a state are then that the last
    /// touch was Normal and that it was Poor.
    pub(super) const NONE_AND_ANY: Self = Self([0, ANY_LOSS, ANY_LOSS, ANY_LOSS, ANY_LOSS]);

    /// Multiples of `step`, and any loss.
    pub(super) fn multiples_of(step: u16) -> Self {
        let [a, b, c] = [1, 2, 3].map(|i| step.saturating_mul(i));
        Self([0, a, b, c, ANY_LOSS])
    }

    fn loss(self, level: LossLevel) -> u32 {
        self.0[level.index()].into()
    }

    /// The lowest level with at least the loss `u`.
    #[inline]
    fn level(self, u: u32) -> LossLevel {
        LossLevel(self.0.map(|p| u8::from(u32::from(p) < u)).into_iter().sum())
    }

    /// The lowest level that covers any loss.
    pub(super) fn any_loss(self) -> LossLevel {
        self.level(ANY_LOSS.into())
    }
}

/// Effects of a node in the graph of a bound, and the possible loss from Poor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), derive(Hash))]
pub(super) struct Node {
    pub(super) effects: Effects,
    pub(super) loss: LossLevel,
}

#[cfg(test)]
thread_local! {
    /// The hash lookups of nodes in this thread, in `NodeIndex` and in the maps of `dp_tables_next`.
    pub(super) static NODE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl std::hash::Hash for Node {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        NODE_LOOKUPS.set(NODE_LOOKUPS.get() + 1);
        self.effects.hash(state);
        self.loss.hash(state);
    }
}

/// What an action leads to from a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Outcome<N> {
    pub(super) child: N,
    pub(super) quality: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcomes<T> {
    Single(T),
    /// The two cases of a touch that Poor can hit, see `LossSamples`. The value of the touch is at
    /// most the smaller of the two. The case with the smaller possible loss comes first.
    Either([T; 2]),
}

impl<T> Outcomes<T> {
    pub(super) fn map<U>(self, mut f: impl FnMut(T) -> U) -> Outcomes<U> {
        match self {
            Self::Single(outcome) => Outcomes::Single(f(outcome)),
            Self::Either(pair) => Outcomes::Either(pair.map(f)),
        }
    }

    /// The smaller value of the outcomes.
    #[inline]
    pub(super) fn least<V: Ord>(self, mut value: impl FnMut(T) -> V) -> V {
        match self {
            Self::Single(outcome) => value(outcome),
            Self::Either([a, b]) => value(a).min(value(b)),
        }
    }

    pub(super) fn as_slice(&self) -> &[T] {
        match self {
            Self::Single(outcome) => std::slice::from_ref(outcome),
            Self::Either(pair) => pair,
        }
    }
}

impl Node {
    pub(super) fn initial(sim: &Settings) -> Self {
        Self {
            effects: Effects::initial(sim),
            loss: LossLevel::NONE,
        }
    }

    pub(super) fn state(self, cp: u16, durability: u16, samples: LossSamples) -> SimulationState {
        SimulationState {
            effects: self.effects,
            cp,
            durability,
            progress: 0,
            quality: 0,
            unreliable_quality: samples.0[self.loss.index()],
        }
    }

    pub(super) fn tick_down(self) -> Self {
        Self {
            effects: self.effects.tick_down().with_combo(Combo::None),
            loss: if self.effects.adversarial_guard_active() {
                self.loss
            } else {
                LossLevel::NONE
            },
        }
    }

    /// The outcomes of an action that led from `Node::state` to `after`.
    pub(super) fn outcomes(
        after: SimulationState,
        samples: LossSamples,
    ) -> Outcomes<Outcome<Self>> {
        WorstCase::split(after.unreliable_quality, samples).map(|case| Outcome {
            child: case.node(after.effects),
            quality: u16::try_from(case.earned(after.quality)).unwrap_or(u16::MAX),
        })
    }
}

/// The moves out of one node, or one value for each of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Moves<E> {
    pub(super) single: Vec<E>,
    /// See `Outcomes::Either`.
    pub(super) either: Vec<[E; 2]>,
}

impl<E> Moves<E> {
    pub(super) fn new() -> Self {
        Self {
            single: Vec::new(),
            either: Vec::new(),
        }
    }

    /// The memory that the moves have allocated.
    pub(super) fn bytes(&self) -> usize {
        vec_bytes(&self.single) + vec_bytes(&self.either)
    }

    pub(super) fn push(&mut self, outcomes: Outcomes<E>) {
        match outcomes {
            Outcomes::Single(e) => self.single.push(e),
            Outcomes::Either(pair) => self.either.push(pair),
        }
    }

    /// Every move, including both outcomes of each pair.
    pub(super) fn iter(&self) -> impl Iterator<Item = &E> {
        self.single.iter().chain(self.either.iter().flatten())
    }

    #[cfg(test)]
    pub(super) fn map<U>(&self, mut f: impl FnMut(&E) -> U) -> Moves<U> {
        Moves {
            single: self.single.iter().map(&mut f).collect(),
            either: self
                .either
                .iter()
                .map(|pair| pair.each_ref().map(&mut f))
                .collect(),
        }
    }
}

/// The memory that the moves of all nodes have allocated.
pub(super) fn moves_bytes<E>(moves: &Vec<Moves<E>>) -> usize {
    vec_bytes(moves) + moves.iter().map(Moves::bytes).sum::<usize>()
}

/// One of the two cases of a state, see `LossSamples`. The value of a state is at most the smaller
/// value of its cases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WorstCase {
    loss: LossLevel,
    /// The quality of the case above that of the state.
    extra: u32,
}

impl WorstCase {
    /// The cases of a state with the possible loss `u` at the samples next to `u`, or the only one if
    /// `u` is a sample.
    #[inline]
    pub(super) fn split(u: impl Into<u32>, samples: LossSamples) -> Outcomes<Self> {
        let u = u.into().min(ANY_LOSS.into());
        let loss = samples.level(u);
        let higher = Self { loss, extra: 0 };
        if samples.loss(loss) == u {
            return Outcomes::Single(higher);
        }
        let loss = LossLevel(loss.0 - 1);
        let extra = u - samples.loss(loss);
        Outcomes::Either([Self { loss, extra }, higher])
    }

    #[inline]
    pub(super) fn node(self, effects: Effects) -> Node {
        Node {
            effects,
            loss: self.loss,
        }
    }

    #[inline]
    pub(super) fn loss(self) -> LossLevel {
        self.loss
    }

    #[inline]
    pub(super) fn earned(self, quality: impl Into<u32>) -> u32 {
        quality.into() + self.extra
    }
}

struct NodeIndex {
    /// One map for each `LossLevel`.
    by_effects: [FxHashMap<Effects, NodeId>; LossLevel::COUNT],
    by_id: Vec<Node>,
}

impl NodeIndex {
    fn new() -> Self {
        Self {
            by_effects: Default::default(),
            by_id: Vec::new(),
        }
    }

    #[inline]
    fn get(&self, node: Node) -> Option<NodeId> {
        #[cfg(test)]
        NODE_LOOKUPS.set(NODE_LOOKUPS.get() + 1);
        self.by_effects[node.loss.index()]
            .get(&node.effects)
            .copied()
    }

    fn bytes(&self) -> usize {
        let maps = self.by_effects.iter().map(map_bytes);
        vec_bytes(&self.by_id) + maps.sum::<usize>()
    }

    fn get_or_insert(&mut self, node: Node) -> NodeId {
        let by_effects = &mut self.by_effects[node.loss.index()];
        *by_effects.entry(node.effects).or_insert_with(|| {
            let id = NodeId(self.by_id.len());
            self.by_id.push(node);
            id
        })
    }
}

/// What an action costs and the progress it adds. `progress` includes the credit for
/// Muscle Memory, and `synthesis` tells whether there is any without that credit.
#[derive(Clone, Copy)]
pub(super) struct Step {
    pub(super) action: ActionCombo,
    pub(super) cp: i32,
    pub(super) dur: i32,
    pub(super) progress: i32,
    pub(super) synthesis: bool,
}

impl Step {
    /// The limited use that the step spends. Trained Perfection is left out. `Nodes::key` clears
    /// it, because each bound accounts for it separately.
    pub(super) fn limited_use(self) -> Option<LimitedUse> {
        let actions = self.action.actions().iter();
        let mut uses = actions
            .filter_map(|action| action.limited_use())
            .filter(|&limited_use| limited_use != LimitedUse::TrainedPerfection);
        let limited_use = uses.next();
        debug_assert!(uses.next().is_none(), "{:?} spends two", self.action);
        limited_use
    }
}

/// The states that a bound does not distinguish.
pub(super) trait Merging: Copy {
    /// Merge effects that the bound does not distinguish.
    fn key(self, effects: Effects) -> Effects;

    fn loss_samples(self, sim: &Settings) -> LossSamples;
}

/// The differences between the graphs of the two bounds.
pub(super) trait Relaxation: Merging {
    type Edge;

    fn edge(self, step: Step, outcome: Outcome<NodeId>) -> Self::Edge;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GraphError {
    Interrupted,
    /// More nodes than the limit.
    TooLarge,
}

/// Why a search has no bound of some kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoundError {
    Interrupted,
    /// The settings do not support the bound, its table is too large or does not fit its
    /// types, or it excludes every length that Horizon tries. A search can continue without it.
    Unavailable,
}

impl BoundError {
    /// Replace an unavailable bound with `None`.
    pub(super) fn optional<T>(
        result: Result<T, impl Into<Self>>,
    ) -> Result<Option<T>, SolverException> {
        match result.map_err(Into::into) {
            Ok(bound) => Ok(Some(bound)),
            Err(Self::Unavailable) => Ok(None),
            Err(Self::Interrupted) => Err(SolverException::Interrupted),
        }
    }
}

impl From<GraphError> for BoundError {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Interrupted => Self::Interrupted,
            GraphError::TooLarge => Self::Unavailable,
        }
    }
}

impl From<ReachError> for BoundError {
    fn from(error: ReachError) -> Self {
        match error {
            ReachError::Interrupted => Self::Interrupted,
            ReachError::TooLarge | ReachError::OutOfMemory => Self::Unavailable,
        }
    }
}

impl From<BuildError> for BoundError {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Interrupted => Self::Interrupted,
            BuildError::NoWalk(_) | BuildError::Refused(_) => Self::Unavailable,
        }
    }
}

impl From<OutOfMemory> for BoundError {
    fn from(OutOfMemory: OutOfMemory) -> Self {
        Self::Unavailable
    }
}

impl From<FillError> for BoundError {
    fn from(error: FillError) -> Self {
        match error {
            FillError::Interrupted => Self::Interrupted,
            FillError::OutOfMemory => Self::Unavailable,
        }
    }
}

/// What the graph of a bound depends on.
#[derive(Clone, Copy)]
pub(super) struct Model<R> {
    pub(super) relaxation: R,
    pub(super) settings: CheckedSettings,
    pub(super) loss_samples: LossSamples,
    /// The most progress that Muscle Memory can add.
    mm: u16,
}

pub(super) struct Nodes<R> {
    model: Model<R>,
    index: NodeIndex,
}

impl<R> Deref for Nodes<R> {
    type Target = Model<R>;

    fn deref(&self) -> &Model<R> {
        &self.model
    }
}

pub(super) struct Graph<R: Relaxation> {
    pub(super) nodes: Nodes<R>,
    pub(super) edges: Vec<Moves<R::Edge>>,
    /// The child of each node when one step passes without an action.
    pub(super) tick: Vec<NodeId>,
}

impl<R: Relaxation> Graph<R> {
    pub(super) fn build(
        relaxation: R,
        settings: CheckedSettings,
        node_limit: usize,
        stop: &AtomicFlag,
    ) -> Result<Self, GraphError> {
        let model = Model::new(relaxation, settings);
        let mut graph = Self {
            nodes: Nodes {
                model,
                index: NodeIndex::new(),
            },
            edges: Vec::new(),
            tick: Vec::new(),
        };
        graph.nodes.index.get_or_insert(model.start());
        while let Some(&node) = graph.nodes.by_id().get(graph.edges.len()) {
            if stop.is_set() {
                return Err(GraphError::Interrupted);
            }
            if graph.nodes.by_id().len() > node_limit {
                return Err(GraphError::TooLarge);
            }
            let tick = graph.nodes.index.get_or_insert(model.tick(node));
            graph.tick.push(tick);
            let mut row = Moves::new();
            model.for_each_action(node, |step, outcomes| {
                row.push(outcomes.map(|Outcome { child, quality }| {
                    let child = graph.nodes.index.get_or_insert(child);
                    relaxation.edge(step, Outcome { child, quality })
                }));
            });
            graph.edges.push(row);
        }
        Ok(graph)
    }
}

impl<R: Merging> Model<R> {
    pub(super) fn new(relaxation: R, settings: CheckedSettings) -> Self {
        let sim = &settings.simulator_settings;
        Self {
            relaxation,
            settings,
            loss_samples: relaxation.loss_samples(sim),
            mm: crate::utils::maximum_muscle_memory_utilization(sim) + 1,
        }
    }

    pub(super) fn start(&self) -> Node {
        self.merged(Node::initial(&self.settings.simulator_settings))
    }

    /// The node after a step without an action.
    pub(super) fn tick(&self, node: Node) -> Node {
        self.merged(node.tick_down())
    }

    /// The node of the graph that stands for `node`.
    #[inline]
    pub(super) fn merged(&self, node: Node) -> Node {
        let effects = self.key(node.effects);
        Node { effects, ..node }
    }

    /// Call `each` for every action that is possible in `node`, except those that do no more than
    /// `tick`.
    pub(super) fn for_each_action(
        &self,
        node: Node,
        mut each: impl FnMut(Step, Outcomes<Outcome<Node>>),
    ) {
        let mut sim = *self.settings;
        // The simulator limits CP to `max_cp`, so leave room for the CP that Tricks restores.
        sim.simulator_settings.max_cp = CP + TricksOfTheTrade::CP_RESTORE;
        sim.simulator_settings.max_durability = DUR;
        sim.simulator_settings.max_progress = u16::MAX;
        let tick = self.tick(node);
        let samples = self.loss_samples;
        for action in FULL_SEARCH_ACTIONS {
            // Trained Eye reads accumulated quality. Its opener guard can
            // survive only Heart and Soul and Quick Innovation, both worth zero.
            let Ok(after) = use_action_combo(&sim, node.state(CP, DUR, samples), action) else {
                continue;
            };
            let step = Step {
                action,
                cp: i32::from(CP) - i32::from(after.cp),
                dur: i32::from((DUR - after.durability) / 5),
                progress: i32::from(after.progress) + i32::from(self.muscle_memory(after.effects)),
                synthesis: after.progress > 0,
            };
            let outcomes = Node::outcomes(after, samples).map(|outcome| Outcome {
                child: self.merged(outcome.child),
                ..outcome
            });
            // A step without an action leads to the same node for free. Each bound pays for
            // repairs and Trained Perfection separately.
            if action.steps() == 1
                && step.cp >= 0
                && step.progress == 0
                && outcomes
                    == Outcomes::Single(Outcome {
                        child: tick,
                        quality: 0,
                    })
            {
                continue;
            }
            each(step, outcomes);
            // A final action may consume five durability beyond the
            // remaining budget. Underfunded Groundwork loses half its gain.
            if action == ActionCombo::Single(Action::Groundwork) && node.effects.waste_not() == 0 {
                let short = Step {
                    dur: 2,
                    // A saturated gain completes every craft, but its half may be too low.
                    progress: if after.progress == u16::MAX {
                        step.progress
                    } else {
                        step.progress / 2
                    },
                    ..step
                };
                each(short, outcomes);
            }
        }
    }

    /// Clear or merge the effects that neither bound distinguishes. Both bounds pay for repairs
    /// and Trained Perfection separately, `Nodes::muscle_memory` counts Muscle Memory, and more
    /// turns of Great Strides are never worse. Both also allow each specialist action any number of
    /// times.
    #[inline]
    fn key(&self, mut effects: Effects) -> Effects {
        effects.set_manipulation(0);
        effects.set_trained_perfection_active(false);
        effects.set_trained_perfection_available(false);
        effects.set_muscle_memory(0);
        effects.set_heart_and_soul_available(true);
        effects.set_quick_innovation_available(true);
        if effects.great_strides() > 0 {
            effects.set_great_strides(3);
        }
        self.relaxation.key(effects)
    }

    /// The progress that a state with `effects` and no progress needs besides the bonus of Muscle
    /// Memory.
    #[inline]
    pub(super) fn progress_needed(&self, effects: Effects) -> i32 {
        i32::from(self.settings.max_progress()) - i32::from(self.muscle_memory(effects))
    }

    /// Credit for the progress that an active Muscle Memory can still add.
    #[inline]
    pub(super) fn muscle_memory(&self, effects: Effects) -> u16 {
        if effects.muscle_memory() > 0 {
            self.mm
        } else {
            0
        }
    }
}

impl<R: Relaxation> Nodes<R> {
    #[inline]
    pub(super) fn find(&self, node: Node) -> Option<NodeId> {
        self.index.get(self.merged(node))
    }

    /// The node of each `LossLevel` with `effects`.
    pub(super) fn find_levels(&self, effects: Effects) -> [Option<NodeId>; LossLevel::COUNT] {
        let effects = self.key(effects);
        (self.index.by_effects.each_ref()).map(|nodes| nodes.get(&effects).copied())
    }

    /// Let `find` return `replacement[i]` instead of node i. The replaced nodes keep their place in
    /// `by_id`.
    pub(super) fn replace(&mut self, replacement: &[NodeId]) {
        for id in self
            .index
            .by_effects
            .iter_mut()
            .flat_map(|map| map.values_mut())
        {
            *id = replacement[id.0];
        }
    }

    /// The memory that the nodes have allocated.
    pub(super) fn bytes(&self) -> usize {
        self.index.bytes()
    }

    pub(super) fn by_id(&self) -> &[Node] {
        &self.index.by_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_are_numbered_by_first_discovery() {
        let settings = crate::tropical::tests::settings(&[]);
        let root = Node::initial(&settings.simulator_settings);
        let mut other = root;
        other.effects.set_great_strides(3);
        let mut nodes = NodeIndex::new();
        let ids = [root, other, root, other].map(|node| nodes.get_or_insert(node));
        assert_eq!(ids, [0, 1, 0, 1].map(NodeId));
        assert_eq!(nodes.by_id, [root, other]);
    }
}
