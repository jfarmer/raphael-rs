use super::{
    model::{Budget, Columns, Edge, Potential, Specialists},
    refusal::TableError,
    row::Scale,
};
use crate::AtomicFlag;
use crate::tropical::CheckedSettings;
use crate::tropical::contour::policy;
use crate::tropical::graph::{self, LossLevel, Moves, NodeId, Outcomes};
use dp_tables::{
    memory::vec_bytes,
    table::{self, Layout, Need},
};
use raphael_sim::{Effects, SimulationState, SpecialQualityState};
use rayon::prelude::*;
use std::num::NonZeroU16;
use tropical_algebra::{
    Monomial,
    skyline::{self, Skyline},
};

/// A node of the table, which fills its rows in this order. Only reachable nodes get a row.
#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct TableNode(u32);

impl From<TableNode> for NodeId {
    fn from(row: TableNode) -> Self {
        Self(row.0 as usize)
    }
}

// The sweeps read every edge many times. In measurements on 64-bit targets they took twice as
// long with a `NodeId`, which makes this 16 bytes.
#[derive(Clone, Copy)]
struct EdgeCost {
    child: u32,
    /// The budget layers that the edge uses, before the offsets of its two nodes.
    layers: i32,
}

/// The costs of the edges of node `i` are `costs[origins[i]..origins[i + 1]]`.
struct EdgeCosts {
    costs: Vec<EdgeCost>,
    origins: Vec<usize>,
}

impl EdgeCosts {
    fn node_count(&self) -> usize {
        self.origins.len() - 1
    }

    fn of(&self, NodeId(i): NodeId) -> &[EdgeCost] {
        &self.costs[self.origins[i]..self.origins[i + 1]]
    }

    fn required_offset(&self, offset: &[i32], i: usize) -> i32 {
        // Compute one maximum against a fixed row input. A self-edge
        // can only increase it if no positive-delay schedule exists.
        let mut best = offset[i];
        for e in self.of(NodeId(i)) {
            best = best.max(offset[e.child as usize] + 1 - e.layers);
        }
        best
    }

    fn sweep(&self, offset: &mut [i32]) -> bool {
        let mut changed = false;
        for i in (0..self.node_count()).rev() {
            let best = self.required_offset(offset, i);
            if best > offset[i] {
                offset[i] = best;
                changed = true;
            }
        }
        changed
    }

    fn offsets(&self) -> Option<Vec<i32>> {
        let mut offset = vec![0; self.node_count()];
        // Every edge needs a positive delay. A sweep with no changes
        // certifies all edges at once, including free ticks and refunds.
        for _ in 0..policy::MAX_RELAXATIONS {
            if !self.sweep(&mut offset) {
                return Some(offset);
            }
        }
        None
    }
}

/// Groups of nodes with the same effects.
struct Partition {
    /// The nodes with the effects of each node, see `Nodes::find_levels`.
    same_effects: Vec<[Option<NodeId>; LossLevel::COUNT]>,
    /// The first node of the group of each node, in the order of their levels.
    first: Vec<NodeId>,
}

impl Partition {
    /// One group for all nodes with the same effects.
    fn by_effects(nodes: &Nodes) -> Self {
        let same_effects: Vec<_> = (nodes.by_id().par_iter())
            .map(|node| nodes.find_levels(node.effects))
            .collect();
        let first = same_effects.iter().map(|nodes| {
            let first = nodes.iter().flatten().next();
            *first.expect("a node is one of the nodes with its effects")
        });
        Self {
            first: first.collect(),
            same_effects,
        }
    }

    /// Split the groups until all nodes of a group are `same`. `same` can depend on the groups.
    fn refine_until_stable(mut self, same: impl Fn(&Self, NodeId, NodeId) -> bool + Sync) -> Self {
        loop {
            let finer = self.split(|a, b| same(&self, a, b));
            if finer == self.first {
                return self;
            }
            self.first = finer;
        }
    }

    /// `first` after each group is split into the nodes that are `same`.
    fn split(&self, same: impl Fn(NodeId, NodeId) -> bool + Sync) -> Vec<NodeId> {
        (0..self.first.len())
            .into_par_iter()
            .map(|i| {
                let node = NodeId(i);
                let group = self.same_effects[i].into_iter().flatten();
                let mut group = group.filter(|other| self.first[other.0] == self.first[i]);
                (group.find(|&other| other == node || same(other, node)))
                    .expect("a node is in its own group")
            })
            .collect()
    }
}

/// The nodes of a group have equal moves to the same groups, so they have equal values. Such nodes
/// differ in a loss that no touch can use up, for example.
fn equal_nodes(nodes: &Nodes, edges: &[Moves<Edge>]) -> Partition {
    Partition::by_effects(nodes).refine_until_stable(|groups, NodeId(a), NodeId(b)| {
        merged_moves(&edges[a], &groups.first).eq(merged_moves(&edges[b], &groups.first))
    })
}

/// The moves with `first[i]` instead of each child i. If both outcomes of a pair then lead to the
/// same node, only the second one is kept. It has less quality, so its value is the smaller one.
fn merged_moves(moves: &Moves<Edge>, first: &[NodeId]) -> impl Iterator<Item = Outcomes<Edge>> {
    let with_child = |edge: &Edge| Edge {
        child: first[edge.child.0],
        ..*edge
    };
    let single = (moves.single.iter()).map(move |edge| Outcomes::Single(with_child(edge)));
    let either = moves.either.iter().map(move |pair| {
        let [lower, higher] = pair.each_ref().map(with_child);
        if lower.child == higher.child {
            Outcomes::Single(higher)
        } else {
            Outcomes::Either([lower, higher])
        }
    });
    single.chain(either)
}

pub(super) type Nodes = graph::Nodes<Specialists>;

pub(super) struct Graph {
    pub(super) nodes: Nodes,
    edges: Vec<Moves<Edge>>,
}

impl Graph {
    pub(super) fn compile(
        settings: CheckedSettings,
        stop: &AtomicFlag,
    ) -> Result<Self, TableError> {
        let graph::Graph {
            mut nodes,
            mut edges,
            tick,
        } = graph::Graph::build(Specialists, settings, policy::GRAPH_LIMIT, stop)?;
        for (i, (row, child)) in edges.iter_mut().zip(tick).enumerate() {
            if child != NodeId(i) {
                row.single.push(Edge {
                    child,
                    ..Edge::default()
                });
            }
        }
        // Without adversarial mode no node has a possible loss, so all nodes have different effects.
        if settings.simulator_settings.adversarial {
            let Partition { first, .. } = equal_nodes(&nodes, &edges);
            nodes.replace(&first);
            for (i, row) in edges.iter_mut().enumerate() {
                let mut merged = Moves::new();
                // No edge leads to a replaced node, so its moves are not needed.
                if first[i] == NodeId(i) {
                    merged_moves(row, &first).for_each(|outcomes| merged.push(outcomes));
                }
                *row = merged;
            }
        }
        Ok(Self { nodes, edges })
    }

    fn edge_costs(&self, budget: Budget, phases: &[i32]) -> EdgeCosts {
        let mut costs = Vec::with_capacity(self.edges.iter().map(|e| e.iter().count()).sum());
        let mut origins = vec![0];
        for (i, edges) in self.edges.iter().enumerate() {
            for e in edges.iter() {
                let NodeId(child) = e.child;
                costs.push(EdgeCost {
                    child: u32::try_from(child).expect("`GRAPH_LIMIT` fits"),
                    layers: budget.edge_cost(e, phases[i], phases[child]),
                });
            }
            origins.push(costs.len());
        }
        EdgeCosts { costs, origins }
    }

    /// Return `None` if no offsets were found that make every delay positive.
    pub(super) fn index_rows(&self) -> Option<RowIndex<'_>> {
        let sim = &self.nodes.settings.simulator_settings;
        let budget = Budget::new(sim);
        let nodes = self.nodes.by_id().iter();
        let phases: Vec<_> = nodes.map(|node| budget.phase(node.effects)).collect();
        let costs = self.edge_costs(budget, &phases);
        let potentials: Vec<_> = (phases.into_iter())
            .zip(costs.offsets()?)
            .map(|(phase, offset)| Potential { phase, offset })
            .collect();
        let root = budget.state(SimulationState::new(sim), potentials[0]);
        let limits = Limits::new(budget, &potentials, &costs, root);
        Some(RowIndex::new(self, budget, potentials, &limits))
    }

    #[cfg(test)]
    pub(super) fn edges(&self) -> &[Moves<Edge>] {
        &self.edges
    }
}

#[derive(Copy, Clone)]
pub(super) struct Arc {
    /// The least budget layer with this arc. It is at least `delay`.
    pub(super) start: u16,
    /// Formal verification needs a positive delay, so that a layer reads only earlier layers.
    pub(super) delay: NonZeroU16,
    pub(super) child: TableNode,
    /// In progress columns.
    pub(super) gain: u16,
    pub(super) quality: u16,
}

// Every budget layer scans these arcs. Keep all fields packed.
const _: () = assert!(size_of::<Arc>() == size_of::<TableNode>() + 4 * size_of::<u16>());

impl Skyline<3> for Arc {
    type Context = ();

    // Each run has one destination.
    fn same_run(self, other: Self) -> bool {
        self.child == other.child
    }

    // In this relaxation more budget and less remaining demand can only
    // increase the best suffix value. A larger positive gain also preserves
    // the terminal option. The real search must still try the original edges.
    fn term(self, (): ()) -> Monomial<3> {
        let [delay, start, gain] = [self.delay.get(), self.start, self.gain].map(i32::from);
        Monomial::new(self.quality.into(), [-delay, -start, gain])
    }
}

fn covers_pair(a: &[Arc; 2], b: &[Arc; 2]) -> bool {
    (a.iter().zip(b)).all(|(a, b)| a.same_run(*b) && a.term(()).covers(b.term(())))
}

/// Keep `new` unless a kept pair covers it, and drop the kept pairs that it covers.
fn insert_pair(either: &mut Vec<[Arc; 2]>, new: [Arc; 2]) {
    if !either.iter().any(|old| covers_pair(old, &new)) {
        either.retain(|old| !covers_pair(&new, old));
        either.push(new);
    }
}

/// The group of a row for `Need::group`. There are far fewer groups than rows. The rows of a group
/// differ only in effects on quality. Rows with another offset or phase convert CP and
/// durability to budget differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Group {
    effects: Effects,
    potential: Potential,
}

impl Group {
    pub(super) fn new(effects: Effects, potential: Potential) -> Self {
        Self {
            effects: effects
                .strip_quality_effects()
                .with_special_quality_state(SpecialQualityState::Normal),
            potential,
        }
    }
}

/// The rows for one width of the progress columns. `arcs` and `needs` are indexed by `TableNode`.
pub(super) struct PackedRows {
    pub(super) columns: Columns,
    pub(super) arcs: Vec<Moves<Arc>>,
    pub(super) needs: Vec<Need<Group>>,
}

// Only active effects have a row. Keep its address and the corresponding
// budget transformation in a single lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) potential: Potential,
    pub(super) row: table::Row,
}

pub(super) struct Schedule {
    pub(super) scale: Scale,
    pub(super) budget: Budget,
    pub(super) columns: Columns,
    /// Indexed by the `NodeId` of the graph.
    pub(super) places: Vec<Option<Place>>,
}

impl Schedule {
    /// The memory that the schedule has allocated.
    pub(super) fn bytes(&self) -> usize {
        vec_bytes(&self.places)
    }
}

/// An edge from layer `t` of the parent reads layer `t - delay` of the child. `cost` is
/// `EdgeCost::layers`, which can be negative for a refund.
fn delay(parent_offset: i32, cost: i32, child_offset: i32) -> i32 {
    parent_offset + cost - child_offset
}

/// Both are indexed by the `NodeId` of the graph.
struct Limits {
    /// The highest layer of each node, which is negative if the node has no row.
    last: Vec<i32>,
    /// At least the longest delay with which an arc reads each node. Packing can drop the edge with
    /// this delay.
    reads: Vec<usize>,
}

impl Limits {
    /// `root` is the layer in which the walks begin.
    fn new(budget: Budget, potentials: &[Potential], costs: &EdgeCosts, root: i32) -> Self {
        let mut hi = vec![-1; costs.node_count()];
        let mut reads = vec![0; costs.node_count()];
        let mut heap = std::collections::BinaryHeap::new();
        hi[0] = root;
        heap.push((hi[0], NodeId(0)));
        // Largest effective budget reachable at each projected effect. Each
        // reduced cost is positive, so the first maximal pop is definitive.
        while let Some((t, NodeId(i))) = heap.pop() {
            let Potential { phase, offset } = potentials[i];
            if t != hi[i] || t < offset + budget.min_live_cost(phase) {
                continue;
            }
            for e in costs.of(NodeId(i)) {
                let child = e.child as usize;
                if t - offset < e.layers {
                    continue;
                }
                let delay = delay(offset, e.layers, potentials[child].offset);
                debug_assert!(delay > 0);
                reads[child] = reads[child].max(delay as usize);
                let next = t - delay;
                if next > hi[child] {
                    hi[child] = next;
                    heap.push((next, NodeId(child)));
                }
            }
        }
        Self { last: hi, reads }
    }
}

/// A node of the graph with a row in the table.
#[derive(Clone, Copy)]
struct Filled {
    node: NodeId,
    /// The highest layer that has the row.
    last: i32,
}

// Row numbers, time coordinates and reachability limits belong to a
// single build. Arc packing borrows them together. They do not depend on the
// progress columns.
pub(super) struct RowIndex<'a> {
    pub(super) graph: &'a Graph,
    pub(super) budget: Budget,
    /// Indexed by the `NodeId` of the graph.
    potentials: Vec<Potential>,
    /// Indexed by `TableNode`.
    filled: Vec<Filled>,
    /// The row of each node of the graph. Every node that `Limits` reaches has one.
    rows: Vec<Option<TableNode>>,
}

enum Packed {
    Inactive,
    Active(Arc),
}

impl<'a> RowIndex<'a> {
    fn new(
        graph: &'a Graph,
        budget: Budget,
        potentials: Vec<Potential>,
        Limits { last, reads }: &Limits,
    ) -> Self {
        let nodes = last.iter().enumerate();
        let mut filled: Vec<_> = nodes
            .filter(|&(_, &last)| last >= 0)
            .map(|(i, &last)| Filled {
                node: NodeId(i),
                last,
            })
            .collect();
        // Consecutive rows with similar effects read children that are close in memory. Rows that
        // differ only in Inner Quiet are consecutive, because it is in the lowest bits of
        // `Effects`.
        let key = |row: &Filled| {
            let node = graph.nodes.by_id()[row.node.0];
            (node.loss, node.effects)
        };
        table::sort_nodes(&mut filled, |row| reads[row.node.0], key);
        let mut rows = vec![None; last.len()];
        for (row, filled) in (0..).zip(&filled) {
            rows[filled.node.0] = Some(TableNode(row));
        }
        Self {
            graph,
            budget,
            potentials,
            filled,
            rows,
        }
    }

    /// The place of each node of the graph in a table with `layout`.
    pub(super) fn places(&self, layout: &Layout) -> Vec<Option<Place>> {
        let nodes = self.potentials.iter().zip(&self.rows);
        nodes
            .map(|(&potential, row)| {
                row.map(|row| Place {
                    potential,
                    row: layout.row(row.into()),
                })
            })
            .collect()
    }

    fn pack(&self, columns: Columns, parent: Filled, e: &Edge) -> Option<Packed> {
        let NodeId(child) = e.child;
        let budget = self.budget;
        let Potential { phase, offset } = self.potentials[parent.node.0];
        let to = self.potentials[child];
        let cost = budget.edge_cost(e, phase, to.phase);
        let start = offset + cost.max(budget.min_live_cost(phase));
        if start > parent.last {
            return Some(Packed::Inactive);
        }
        let delay = delay(offset, cost, to.offset);
        // Every budget layer rereads these fields. Decline all rows if the
        // arc does not fit.
        Some(Packed::Active(Arc {
            start: u16::try_from(start).ok()?,
            delay: NonZeroU16::new(u16::try_from(delay).ok()?)
                .expect("the offsets make it positive"),
            child: self.rows[child].expect("`Limits` reaches the child of an active edge"),
            gain: u16::try_from(columns.demand(e.progress)).ok()?,
            quality: u16::try_from(e.quality).ok()?,
        }))
    }

    fn singles(&self, columns: Columns, parent: Filled, edges: &[Edge]) -> Option<Vec<Arc>> {
        let mut arcs = Vec::new();
        for e in edges {
            if let Packed::Active(arc) = self.pack(columns, parent, e)? {
                arcs.push(arc);
            }
        }
        // Group the smaller, packed arcs after removing inactive edges.
        arcs.sort_unstable_by_key(|e| e.child);
        let kept = skyline::remove_covered(&mut arcs, ());
        arcs.truncate(kept);
        Some(arcs)
    }

    fn pairs(
        &self,
        columns: Columns,
        parent: Filled,
        edges: &[[Edge; 2]],
    ) -> Option<Vec<[Arc; 2]>> {
        let mut either: Vec<[Arc; 2]> = Vec::new();
        for [lower, higher] in edges {
            if let (Packed::Active(lower), Packed::Active(higher)) = (
                self.pack(columns, parent, lower)?,
                self.pack(columns, parent, higher)?,
            ) {
                // The outcomes have the same cost, and `Budget::phase` reads only effects.
                debug_assert_eq!(lower.start, higher.start);
                insert_pair(&mut either, [lower, higher]);
            }
        }
        Some(either)
    }

    fn row(&self, columns: Columns, row: Filled) -> Option<(Moves<Arc>, Need<Group>)> {
        let NodeId(i) = row.node;
        let edges = &self.graph.edges[i];
        let single = self.singles(columns, row, &edges.single)?;
        let either = self.pairs(columns, row, &edges.either)?;
        let effects = self.graph.nodes.by_id()[i].effects;
        let need = Need {
            last: usize::try_from(row.last).expect("a row has a layer"),
            group: Group::new(effects, self.potentials[i]),
        };
        Some((Moves { single, either }, need))
    }

    /// `width` is that of a column, in thousandths of the base progress. Return `None` if a value
    /// does not fit its packed type.
    pub(super) fn pack_rows(&self, width: i32) -> Option<PackedRows> {
        let columns = Columns::new(&self.graph.nodes.settings.simulator_settings, width);
        let rows = self.filled.par_iter().map(|&row| self.row(columns, row));
        let (arcs, needs) = rows.collect::<Option<_>>()?;
        Some(PackedRows {
            columns,
            arcs,
            needs,
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::tropical::graph::LossSamples;
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, Combo, Condition};

    pub(in super::super) fn adversarial(actions: &[Action]) -> CheckedSettings {
        let mut settings = settings(actions);
        settings.simulator_settings.adversarial = true;
        CheckedSettings::new(settings).unwrap()
    }

    pub(in super::super) fn compile(settings: CheckedSettings) -> Graph {
        let stop = AtomicFlag::new();
        Graph::compile(settings, &stop).unwrap()
    }

    /// Touches with losses at every level.
    pub(in super::super) const TOUCHES: [Action; 5] = [
        Action::BasicTouch,
        Action::PreparatoryTouch,
        Action::ByregotsBlessing,
        Action::Innovation,
        Action::GreatStrides,
    ];

    #[test]
    fn four_steps_cover_the_largest_loss() {
        let settings = adversarial(&TOUCHES);
        let sim = &settings.simulator_settings;
        let graph = compile(settings);
        let mut largest = 0;
        for node in graph.nodes.by_id() {
            let mut state = SimulationState::new(sim);
            state.effects = node.effects;
            for action in TOUCHES {
                if let Ok(after) = state.use_action(action, Condition::Normal, sim) {
                    largest = largest.max(after.unreliable_quality);
                }
            }
        }
        assert_eq!(largest, sim.base_quality * 15 / 2);
        let step = 2 * sim.base_quality;
        assert!(largest < 4 * step);
        assert_eq!(graph.nodes.loss_samples, LossSamples::multiples_of(step));
    }

    #[test]
    fn nodes_with_equal_moves_share_a_row() {
        // With only Basic Touch, some nodes differ only in the node that one step leads to.
        for (actions, merges) in [(&TOUCHES[..], true), (&[Action::BasicTouch], false)] {
            let settings = adversarial(actions);
            let graph::Graph { nodes, edges, tick } = graph::Graph::build(
                Specialists,
                settings,
                policy::GRAPH_LIMIT,
                &AtomicFlag::new(),
            )
            .unwrap();
            let graph = compile(settings);
            let find = |&node| graph.nodes.find(node).unwrap();
            let first: Vec<_> = nodes.by_id().iter().map(find).collect();
            for (i, &NodeId(first_id)) in first.iter().enumerate() {
                assert_eq!(nodes.by_id()[i].effects, nodes.by_id()[first_id].effects);
                let [a, b] = [i, first_id].map(|i| merged_moves(&edges[i], &first));
                assert!(a.eq(b));
                let [a, b] = [i, first_id].map(|i| first[tick[i].0]);
                assert_eq!(a, b);
            }
            let merged = (0..)
                .map(NodeId)
                .zip(&first)
                .any(|(id, first)| id != *first);
            assert_eq!(merged, merges);
            let mut pairs = graph.edges.iter().flat_map(|row| &row.either);
            assert!(pairs.all(|[lower, higher]| lower.child != higher.child));
        }
    }

    #[test]
    fn a_pair_that_leads_to_one_node_keeps_the_smaller_outcome() {
        let edge = |child, quality| Edge {
            child: NodeId(child),
            quality,
            ..Edge::default()
        };
        let pair = [edge(1, 20), edge(2, 10)];
        let mut moves = Moves::new();
        moves.push(Outcomes::Either(pair));
        let merged = |first: [usize; 3]| merged_moves(&moves, &first.map(NodeId)).next();
        assert_eq!(merged([0, 1, 2]), Some(Outcomes::Either(pair)));
        assert_eq!(merged([0, 1, 1]), Some(Outcomes::Single(edge(1, 10))));
    }

    #[test]
    fn a_sufficient_offset_is_one_with_a_positive_delay() {
        for layers in -3..=4 {
            let costs = EdgeCosts {
                costs: vec![EdgeCost { child: 1, layers }],
                origins: vec![0, 1, 1],
            };
            for parent in 0..6 {
                for child in 0..6 {
                    let required = costs.required_offset(&[parent, child], 0);
                    assert!(required >= parent && delay(required, layers, child) > 0);
                    assert_eq!(required == parent, delay(parent, layers, child) > 0);
                }
            }
        }
    }

    #[test]
    fn limits_and_packing_agree_on_the_first_layer_with_an_edge() {
        // A repair makes durability cheap enough for a refund to have a negative cost.
        let settings = CheckedSettings::new(settings(&[Action::MasterMend])).unwrap();
        let graph = compile(settings);
        let sim = &settings.simulator_settings;
        let budget = Budget::new(sim);
        let columns = Columns::new(sim, policy::WIDTHS[0]);
        for phase in [[0, 0], [0, 1], [1, 0]] {
            for (cp, dur) in [(-20, 1), (0, 1), (0, 4), (7, 2), (18, 0), (24, 4)] {
                let edge = Edge {
                    child: NodeId(1),
                    cp,
                    dur,
                    ..Edge::default()
                };
                let layers = budget.edge_cost(&edge, phase[0], phase[1]);
                let costs = EdgeCosts {
                    costs: vec![EdgeCost { child: 1, layers }],
                    origins: vec![0, 1, 1],
                };
                assert_eq!(layers < 0, cp < 0);
                for child_offset in [0, 3] {
                    let offset = [costs.required_offset(&[0, child_offset], 0), child_offset];
                    let potentials = [0, 1].map(|i| Potential {
                        phase: phase[i],
                        offset: offset[i],
                    });
                    let start = offset[0] + layers.max(budget.min_live_cost(phase[0]));
                    for root in start - 1..start + 3 {
                        let limits = Limits::new(budget, &potentials, &costs, root);
                        let index = RowIndex::new(&graph, budget, potentials.to_vec(), &limits);
                        let Limits { last, reads } = limits;
                        let parent = Filled {
                            node: NodeId(0),
                            last: root,
                        };
                        match index.pack(columns, parent, &edge).unwrap() {
                            Packed::Inactive => {
                                assert!(root < start);
                                assert_eq!(last, [root, -1]);
                                assert_eq!(reads, [0, 0]);
                            }
                            Packed::Active(arc) => {
                                assert_eq!(i32::from(arc.start), start);
                                let delay = arc.delay.get();
                                assert_eq!(last, [root, root - i32::from(delay)]);
                                assert_eq!(reads, [0, delay.into()]);
                                assert!(arc.start >= delay && last[1] >= 0);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_group_ignores_only_effects_on_quality() {
        let effects = Effects::new();
        let potential = Potential {
            phase: 0,
            offset: 0,
        };
        let same = |other| Group::new(effects, potential) == Group::new(other, potential);
        assert!(same(effects.with_inner_quiet(5)));
        assert!(same(effects.with_innovation(3)));
        assert!(same(effects.with_great_strides(2)));
        assert!(!same(effects.with_veneration(3)));
        assert!(!same(effects.with_waste_not(3)));
        assert!(!same(effects.with_heart_and_soul_active(true)));
        assert!(!same(effects.with_combo(Combo::SynthesisBegin)));
    }
}
