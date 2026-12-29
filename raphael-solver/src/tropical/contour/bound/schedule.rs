use super::{
    model::{Budget, Edge, Grid, Potential, Specialists},
    refusal::TableError,
    row::Scale,
};
use crate::AtomicFlag;
use crate::tropical::CheckedSettings;
use crate::tropical::contour::policy;
use crate::tropical::graph::{self, LossLevel, Moves, NodeId, Outcomes};
use dp_tables::{memory::vec_bytes, table};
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

impl TableNode {
    #[cfg(test)]
    pub(super) fn new(row: u32) -> Self {
        Self(row)
    }
}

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
        specialists: Specialists,
        node_limit: usize,
    ) -> Result<Self, TableError> {
        let graph::Graph {
            mut nodes,
            mut edges,
            tick,
        } = graph::Graph::build(specialists, settings, node_limit, stop)?;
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

    fn phases(&self, budget: Budget) -> Vec<i32> {
        let mut phase = Vec::with_capacity(self.nodes.by_id().len());
        for node in self.nodes.by_id() {
            phase.push(budget.phase(node.effects));
        }
        phase
    }

    fn edge_costs(&self, budget: Budget, phase: &[i32]) -> Option<EdgeCosts> {
        let mut costs = Vec::with_capacity(self.edges.iter().map(|e| e.iter().count()).sum());
        let mut origins = vec![0];
        for (i, edges) in self.edges.iter().enumerate() {
            for e in edges.iter() {
                let NodeId(child) = e.child;
                costs.push(EdgeCost {
                    child: u32::try_from(child).ok()?,
                    layers: budget.cost(e.cp, e.dur, phase[i] - phase[child]),
                });
            }
            origins.push(costs.len());
        }
        Some(EdgeCosts { costs, origins })
    }

    /// The schedule and the limits of its nodes.
    fn budget_schedule(&self, grid: Grid) -> Option<(BudgetSchedule, Limits)> {
        let sim = &self.nodes.settings.simulator_settings;
        let budget = Budget::new(sim, grid, self.nodes.relaxation);
        let phase = self.phases(budget);
        let costs = self.edge_costs(budget, &phase)?;
        let offset = costs.offsets()?;
        let root = Potential {
            phase: phase[0],
            offset: offset[0],
        };
        let root_budget = usize::try_from(budget.state(SimulationState::new(sim), root)).ok()?;
        let schedule = BudgetSchedule {
            budget,
            phase,
            offset,
            root_budget,
        };
        let limits = schedule.limits(&costs);
        Some((schedule, limits))
    }

    fn reindex(&self, grid: Grid) -> Option<RowIndex<'_>> {
        let (budget_schedule, Limits { last, reads }) = self.budget_schedule(grid)?;
        // The limit of a node without a row is negative.
        let mut filled: Vec<_> = (0..last.len())
            .filter(|&i| last[i] >= 0)
            .map(NodeId)
            .collect();
        let filled_reads: Vec<_> = filled.iter().map(|&NodeId(i)| reads[i]).collect();
        let full_layers = table::full_layers(&filled_reads);
        // Consecutive rows with similar effects read children that are close in memory. Rows that
        // differ only in Inner Quiet are consecutive, because it is in the lowest bits of
        // `Effects`. The rows that long moves read come first, because the table keeps only the first
        // rows of old layers.
        filled.sort_unstable_by_key(|&NodeId(i)| {
            let node = self.nodes.by_id()[i];
            (reads[i] <= full_layers, node.loss, node.effects)
        });
        let places = budget_schedule.places(&filled)?;
        Some(RowIndex {
            graph: self,
            budget_schedule,
            filled,
            places,
            limits: last,
        })
    }

    pub(super) fn pack_rows(&self, grid: Grid) -> Option<PackedRows> {
        let index = self.reindex(grid)?;
        let mut rows = index.rows()?;
        let RowIndex {
            budget_schedule: BudgetSchedule { budget, .. },
            places,
            ..
        } = index;
        let mut places = places;
        reorder(&mut rows, &mut places);
        Some(PackedRows {
            budget,
            places,
            rows,
        })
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

/// `reach` merges the rows of a group, because there are far fewer groups than rows. The rows of a
/// group differ only in effects on quality. Rows with another offset or phase convert CP and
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

pub(super) struct PackedRow {
    /// The highest layer that has the row.
    pub(super) limit: u32,
    pub(super) group: Group,
    arcs: Moves<Arc>,
}

impl PackedRow {
    pub(super) fn new(limit: u32, group: Group, mut arcs: Moves<Arc>) -> Self {
        arcs.single.sort_unstable_by_key(|arc| arc.start);
        // Both arcs of a pair have the same start.
        arcs.either.sort_unstable_by_key(|[arc, _]| arc.start);
        Self { limit, group, arcs }
    }

    /// The arcs in the order of their starts.
    #[inline]
    pub(super) fn arcs(&self) -> &Moves<Arc> {
        &self.arcs
    }
}

/// The rows of a table and what the search needs to find them.
pub(super) struct PackedRows {
    pub(super) budget: Budget,
    /// Indexed by the `NodeId` of the graph.
    pub(super) places: Vec<Option<Place<TableNode>>>,
    /// Indexed by `TableNode`.
    pub(super) rows: Vec<PackedRow>,
}

// Only active effects have a row. Keep its address and the corresponding
// budget transformation in a single lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place<R = table::Row> {
    pub(super) potential: Potential,
    pub(super) row: R,
}

pub(super) struct Schedule {
    pub(super) scale: Scale,
    pub(super) budget: Budget,
    /// Indexed by the `NodeId` of the graph.
    pub(super) places: Vec<Option<Place>>,
}

impl Schedule {
    /// The memory that the schedule has allocated.
    pub(super) fn bytes(&self) -> usize {
        vec_bytes(&self.places)
    }
}

struct BudgetSchedule {
    budget: Budget,
    phase: Vec<i32>,
    offset: Vec<i32>,
    root_budget: usize,
}

/// Both are indexed by the `NodeId` of the graph.
struct Limits {
    /// The highest layer of each node, which is negative if the node has no row.
    last: Vec<i32>,
    /// The longest delay with which an edge reads each node.
    reads: Vec<usize>,
}

/// An edge from layer `t` of the parent reads layer `t - delay` of the child. `cost` is
/// `EdgeCost::layers`, which can be negative for a refund.
fn delay(parent_offset: i32, cost: i32, child_offset: i32) -> i32 {
    parent_offset + cost - child_offset
}

impl BudgetSchedule {
    /// The place of each node. `filled` has the node of each `TableNode`.
    fn places(&self, filled: &[NodeId]) -> Option<Vec<Option<Place<TableNode>>>> {
        let mut places = vec![None; self.phase.len()];
        for (row, &NodeId(i)) in filled.iter().enumerate() {
            places[i] = Some(Place {
                potential: Potential {
                    phase: self.phase[i],
                    offset: self.offset[i],
                },
                row: TableNode(u32::try_from(row).ok()?),
            });
        }
        Some(places)
    }

    fn limits(&self, costs: &EdgeCosts) -> Limits {
        let budget = self.budget;
        let offset = &self.offset;
        let phase = &self.phase;
        let h = self.root_budget;
        let mut hi = vec![-1; costs.node_count()];
        let mut reads = vec![0; costs.node_count()];
        let mut heap = std::collections::BinaryHeap::new();
        hi[0] = h as i32;
        heap.push((hi[0], NodeId(0)));
        // Largest effective budget reachable at each projected effect. Each
        // reduced cost is positive, so the first maximal pop is definitive.
        while let Some((t, NodeId(i))) = heap.pop() {
            if t != hi[i] || t < offset[i] + budget.min_live_cost(phase[i]) {
                continue;
            }
            for e in costs.of(NodeId(i)) {
                let child = e.child as usize;
                let y = t - offset[i] - e.layers;
                let next = y + offset[child];
                if y < 0 {
                    continue;
                }
                debug_assert!(next < t);
                reads[child] = reads[child].max((t - next) as usize);
                if next > hi[child] {
                    hi[child] = next;
                    heap.push((next, NodeId(child)));
                }
            }
        }
        Limits { last: hi, reads }
    }
}

// Row numbers, time coordinates and reachability limits belong to a
// single build. Arc packing borrows them together.
struct RowIndex<'a> {
    graph: &'a Graph,
    budget_schedule: BudgetSchedule,
    /// The node of each `TableNode`.
    filled: Vec<NodeId>,
    places: Vec<Option<Place<TableNode>>>,
    /// The highest layer of each node.
    limits: Vec<i32>,
}

enum Packed {
    Inactive,
    Active(Arc),
}

impl RowIndex<'_> {
    fn pack(&self, NodeId(parent): NodeId, e: &Edge) -> Option<Packed> {
        let NodeId(child) = e.child;
        let budget_schedule = &self.budget_schedule;
        let Potential { phase, offset } = self.places[parent]?.potential;
        let budget = budget_schedule.budget;
        let cost = budget.cost(e.cp, e.dur, phase - budget_schedule.phase[child]);
        let start = offset + cost.max(budget.min_live_cost(phase));
        let limit = self.limits[parent];
        if start > limit {
            return Some(Packed::Inactive);
        }
        let child_limit = self.limits[child];
        let child = self.places[child]?;
        let delay = delay(offset, cost, child.potential.offset);
        // `Layout::new` needs the child in every layer that this arc reads.
        if limit - delay > child_limit {
            return None;
        }
        // Every budget layer rereads these fields. A grid that cannot
        // be represented must be declined intact.
        Some(Packed::Active(Arc {
            start: u16::try_from(start).ok()?,
            delay: NonZeroU16::new(u16::try_from(delay).ok()?)?,
            child: child.row,
            gain: u16::try_from(budget.demand(e.progress)).ok()?,
            quality: u16::try_from(e.quality).ok()?,
        }))
    }

    fn singles(&self, parent: NodeId, edges: &[Edge]) -> Option<Vec<Arc>> {
        let mut arcs = Vec::new();
        for e in edges {
            if let Packed::Active(arc) = self.pack(parent, e)? {
                arcs.push(arc);
            }
        }
        // Group the smaller, packed arcs after removing inactive edges.
        arcs.sort_unstable_by_key(|e| e.child);
        let kept = skyline::remove_covered(&mut arcs, ());
        arcs.truncate(kept);
        Some(arcs)
    }

    fn pairs(&self, parent: NodeId, edges: &[[Edge; 2]]) -> Option<Vec<[Arc; 2]>> {
        let mut either: Vec<[Arc; 2]> = Vec::new();
        for [lower, higher] in edges {
            if let (Packed::Active(lower), Packed::Active(higher)) =
                (self.pack(parent, lower)?, self.pack(parent, higher)?)
            {
                // The outcomes have the same cost, and `Budget::phase` reads only effects.
                debug_assert_eq!(lower.start, higher.start);
                insert_pair(&mut either, [lower, higher]);
            }
        }
        Some(either)
    }

    fn row(&self, node: NodeId) -> Option<PackedRow> {
        let NodeId(i) = node;
        let edges = &self.graph.edges[i];
        let arcs = self.singles(node, &edges.single)?;
        let either = self.pairs(node, &edges.either)?;
        Some(PackedRow::new(
            u32::try_from(self.limits[i]).ok()?,
            Group::new(
                self.graph.nodes.by_id()[i].effects,
                self.places[i]?.potential,
            ),
            Moves {
                single: arcs,
                either,
            },
        ))
    }

    fn rows(&self) -> Option<Vec<PackedRow>> {
        self.filled.par_iter().map(|&node| self.row(node)).collect()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::tropical::graph::LossSamples;
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, Combo, Condition};

    #[test]
    fn packing_keeps_rows_on_both_sides_of_the_u16_boundary_distinct() {
        let last = usize::from(u16::MAX);
        let nodes: Vec<_> = (0..=last + 1).map(NodeId).collect();
        let sim = settings(&[]).simulator_settings;
        let grid = Grid {
            cp_step: 1,
            progress_scale: policy::WIDTHS[0],
        };
        let schedule = BudgetSchedule {
            budget: Budget::new(&sim, grid, Specialists::Exact),
            phase: vec![0; nodes.len()],
            offset: vec![0; nodes.len()],
            root_budget: 0,
        };
        let row = |places: &[Option<Place<TableNode>>], i: usize| places[i].map(|place| place.row);
        let places = schedule.places(&nodes[..=last]).unwrap();
        assert_eq!(row(&places, last), Some(TableNode(u32::from(u16::MAX))));
        assert_eq!(row(&places, last + 1), None);
        let places = schedule.places(&nodes).unwrap();
        assert_eq!(row(&places, 0), Some(TableNode(0)));
        assert_eq!(
            row(&places, last + 1),
            Some(TableNode(u32::from(u16::MAX) + 1))
        );
    }

    pub(in super::super) fn adversarial(actions: &[Action]) -> CheckedSettings {
        let mut settings = settings(actions);
        settings.simulator_settings.adversarial = true;
        CheckedSettings::new(settings).unwrap()
    }

    pub(in super::super) fn compile(settings: CheckedSettings) -> Graph {
        let stop = AtomicFlag::new();
        Graph::compile(settings, &stop, Specialists::Exact, policy::GRAPH_LIMIT).unwrap()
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
                Specialists::Exact,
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
        for cp_step in [1, 2] {
            let grid = Grid {
                cp_step,
                progress_scale: policy::WIDTHS[0],
            };
            let budget = Budget::new(&settings.simulator_settings, grid, Specialists::Exact);
            for phase in [[0, 0], [0, 1], [1, 0]] {
                for (cp, dur) in [(-20, 1), (0, 1), (0, 4), (7, 2), (18, 0), (24, 4)] {
                    let edge = Edge {
                        child: NodeId(1),
                        cp,
                        dur,
                        ..Edge::default()
                    };
                    let layers = budget.cost(cp, dur, phase[0] - phase[1]);
                    let costs = EdgeCosts {
                        costs: vec![EdgeCost { child: 1, layers }],
                        origins: vec![0, 1, 1],
                    };
                    assert_eq!(layers < 0, cp < 0);
                    for child_offset in [0, 3] {
                        let offset =
                            vec![costs.required_offset(&[0, child_offset], 0), child_offset];
                        let start = offset[0] + layers.max(budget.min_live_cost(phase[0]));
                        for root in start - 1..start + 3 {
                            let budget_schedule = BudgetSchedule {
                                budget,
                                phase: phase.to_vec(),
                                offset: offset.clone(),
                                root_budget: root as usize,
                            };
                            let hi = budget_schedule.limits(&costs).last;
                            let filled: Vec<_> =
                                (0..2).filter(|&i| hi[i] >= 0).map(NodeId).collect();
                            let index = RowIndex {
                                graph: &graph,
                                places: budget_schedule.places(&filled).unwrap(),
                                limits: hi.clone(),
                                budget_schedule,
                                filled,
                            };
                            match index.pack(NodeId(0), &edge).unwrap() {
                                Packed::Inactive => {
                                    assert!(root < start);
                                    assert_eq!(hi, [root, -1]);
                                }
                                Packed::Active(arc) => {
                                    assert_eq!(i32::from(arc.start), start);
                                    assert_eq!(hi, [root, root - i32::from(arc.delay.get())]);
                                    assert!(arc.start >= arc.delay.get() && hi[1] >= 0);
                                }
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

/// Change the order of the rows, see `ORDER` in the experiment.
fn reorder(rows: &mut Vec<PackedRow>, places: &mut [Option<Place<TableNode>>]) {
    let mode = std::env::var("ORDER").map_or(0, |mode| mode.parse().unwrap());
    if mode == 0 {
        return;
    }
    let reads: Vec<Vec<(u16, u32)>> = (rows.par_iter())
        .map(|row| {
            let arcs = row.arcs.single.iter().chain(row.arcs.either.iter().flatten());
            let used = arcs.filter(|arc| u32::from(arc.start) <= row.limit);
            used.map(|arc| (arc.delay.get(), arc.child.0)).collect()
        })
        .collect();
    let mut longest = vec![0; rows.len()];
    for &(delay, child) in reads.iter().flatten() {
        let longest = &mut longest[child as usize];
        *longest = usize::from(delay).max(*longest);
    }
    let full = table::full_layers(&longest);
    // `order[i]` is the old number of row i, and `place` is the inverse.
    let mut order: Vec<u32> = (0..rows.len() as u32).collect();
    let mut place = order.clone();
    let update = |order: &[u32], place: &mut [u32]| {
        for (i, &row) in order.iter().enumerate() {
            place[row as usize] = i as u32;
        }
    };
    if mode == 2 || mode == 4 {
        for _ in 0..8 {
            let mean: Vec<f64> = (0..rows.len())
                .into_par_iter()
                .map(|row| {
                    let sum: f64 = (reads[row].iter())
                        .map(|&(_, child)| f64::from(place[child as usize]))
                        .sum();
                    (sum + f64::from(place[row])) / (reads[row].len() + 1) as f64
                })
                .collect();
            order.par_sort_unstable_by(|&a, &b| {
                let key = |row: u32| longest[row as usize] <= full;
                (key(a).cmp(&key(b)))
                    .then(mean[a as usize].total_cmp(&mean[b as usize]))
                    .then(a.cmp(&b))
            });
            update(&order, &mut place);
        }
    }
    for _ in 0..[0, 1, 0, 2, 1][mode] {
        let keys: Vec<Vec<(u16, u32)>> = (reads.par_iter())
            .map(|reads| reads.iter().map(|&(d, child)| (d, place[child as usize])).collect())
            .collect();
        order.par_sort_unstable_by(|&a, &b| {
            let key = |row: u32| longest[row as usize] <= full;
            (key(a).cmp(&key(b)))
                .then_with(|| keys[a as usize].cmp(&keys[b as usize]))
                .then(a.cmp(&b))
        });
        update(&order, &mut place);
    }
    let mut old: Vec<Option<PackedRow>> = std::mem::take(rows).into_iter().map(Some).collect();
    rows.extend(order.iter().map(|&row| old[row as usize].take().unwrap()));
    rows.par_iter_mut().for_each(|row| {
        let arcs = row.arcs.single.iter_mut();
        for arc in arcs.chain(row.arcs.either.iter_mut().flatten()) {
            arc.child = TableNode(place[arc.child.0 as usize]);
        }
    });
    for entry in places.iter_mut().flatten() {
        entry.row = TableNode(place[entry.row.0 as usize]);
    }
}
