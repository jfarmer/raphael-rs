//! From a graph to a plan. Each stage fixes one part of a move, so a solver that tries several
//! values of a later part does the earlier work once.
use crate::{
    Bound, BuildError, Encoding, Graph, NoWalk, Node, Points, Position, Refusal,
    fill::Moves,
    graph::{EdgeId, NodeId, Outcomes},
    table::{Place, Plan, Rows, own_rows, updates},
};
use dp_tables::AtomicFlag;
use std::{hash::Hash, sync::Arc};

/// What a move takes from the budget.
#[derive(Clone, Copy, Debug)]
pub struct Cost {
    pub(crate) spends: i32,
    pub(crate) needs: i32,
}

impl Cost {
    /// A negative cost gives budget back. Such a move still needs a budget of at least 0.
    pub fn new(spends: i32) -> Self {
        Self {
            spends,
            needs: spends.max(0),
        }
    }

    /// The least budget that must be available for the move, if that is more than it spends.
    #[must_use]
    pub fn needs(self, budget: i32) -> Self {
        Self {
            needs: self.needs.max(budget),
            ..self
        }
    }
}

/// Whether a walk can end with a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Allowed,
    Forbidden,
}

/// How much of the demand a move covers.
#[derive(Clone, Copy, Debug)]
pub struct Cover {
    pub(crate) demand: i32,
    pub(crate) end: End,
}

impl Cover {
    /// A walk can end with the move if the move covers something.
    pub fn new(demand: i32) -> Self {
        Self {
            demand,
            end: if demand > 0 {
                End::Allowed
            } else {
                End::Forbidden
            },
        }
    }

    /// Set this if the default of `new` is wrong. (e.g., a walk can end with a move that covers
    /// nothing)
    #[must_use]
    pub fn end(self, end: End) -> Self {
        Self { end, ..self }
    }
}

/// When a walk is complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Complete {
    /// The demand is covered. Budget can be left.
    WithLeftovers,
    /// The demand is covered and the budget is spent.
    Exactly,
    /// At any time. A demand that is left does not matter, so every position has a complete walk.
    Whenever,
}

impl Complete {
    /// Whether a position with more budget is always at least as good. If not, a move that costs less
    /// is not a better move.
    pub fn more_budget_helps(self) -> bool {
        match self {
            Self::WithLeftovers | Self::Whenever => true,
            Self::Exactly => false,
        }
    }
}

/// Which cells the table must have.
#[derive(Clone, Copy, Debug)]
pub enum Scope {
    /// Those that a walk from the root with this budget can read.
    FromRoot(i32),
    /// All nodes with every budget up to this one, for a solver that reads the root with every
    /// budget.
    Everything(i32),
}

/// The limits for work that is thrown away again. This does not limit the table.
pub struct Scratch<'a> {
    pub bytes: usize,
    pub stop: &'a AtomicFlag,
}

/// `read` for every edge, in the order of `EdgeId`.
pub(crate) fn read_edges<N: Node, E, T>(
    graph: &Graph<N, E>,
    read: impl Fn(&N, &E, &N) -> T,
) -> Vec<T> {
    let mut all = Vec::new();
    for (from, moves) in graph.nodes() {
        for outcomes in moves {
            outcomes.map(|(to, edge)| all.push(read(from, edge, to)));
        }
    }
    all
}

impl<N: Node, E> Graph<N, E> {
    /// Fix the budget of a table. `cost` gets the node before the move, the edge and the node
    /// after it.
    ///
    /// If a move costs nothing or gives budget back, the crate shifts the layers of each node so that
    /// every move leads to an earlier layer. Lookups apply the same shift, so a solver never sees it.
    /// The shifts are the least ones that work, so nodes with equal moves have equal shifts. They
    /// cancel in a cycle, so this returns `Refusal::CheapCycle` if a cycle of `k` moves
    /// costs less than `k`.
    pub fn costs(
        self: &Arc<Self>,
        scope: Scope,
        complete: Complete,
        cost: impl Fn(&N, &E, &N) -> Cost,
    ) -> Result<Costed<N, E>, BuildError> {
        let Scope::Everything(budget) = scope else {
            todo!("Scope::FromRoot")
        };
        // `Packed` has a `u16` for a cost. A cost of `u16::MAX` must be more than any budget.
        if budget >= i32::from(u16::MAX) {
            return Err(Refusal::TooLarge.into());
        }
        let costs = read_edges(self, cost);
        if costs.iter().any(|cost| cost.spends <= 0) {
            if complete == Complete::Exactly {
                return Err(Refusal::RefundWithExactBudget.into());
            }
            todo!("refunds")
        }
        Ok(Costed {
            graph: Arc::clone(self),
            complete,
            costs: Arc::new(costs),
            layers: usize::try_from(budget + 1).unwrap_or(0),
        })
    }
}

/// A graph with a budget. It has everything that depends only on costs.
pub struct Costed<N, E> {
    graph: Arc<Graph<N, E>>,
    complete: Complete,
    /// The cost of each edge.
    costs: Arc<Vec<Cost>>,
    layers: usize,
}

impl<N: Node, E> Costed<N, E> {
    /// Lever, speed only. The crate puts nodes that long moves read first, because that makes the
    /// buffers smallest. `key` orders the others.
    #[must_use]
    pub fn node_order<K: Ord>(self, _key: impl Fn(&N) -> K) -> Self {
        self
    }

    /// Lever, speed and memory only. Nodes of a group share a row while the crate computes which demands
    /// each budget needs. A group whose nodes cover different amounts makes the table wider than
    /// necessary. The crate never puts nodes with different shifts in one group.
    #[must_use]
    pub fn reach_group<G: Eq + Hash>(self, _group: impl Fn(&N) -> G) -> Self {
        self
    }

    /// Fix the most demand of a table. A move that covers more counts as covering `demand`.
    ///
    /// This returns `BuildError::NoWalk` if it finds a proof that no walk from the root covers
    /// `demand`.
    pub fn covers(
        &self,
        demand: i32,
        scratch: &Scratch<'_>,
        cover: impl Fn(&E) -> Cover,
    ) -> Result<Shape<N, E>, BuildError> {
        // `Packed` has a `u16` for what a move covers.
        let demand = u16::try_from(demand.max(0)).map_err(|_| Refusal::TooLarge)?;
        let shape = self.shape(demand, self.graph.edges.iter().map(cover).collect());
        let cells = shape.layers * shape.rows.count * shape.columns();
        if cells.saturating_mul(size_of::<i32>()) > scratch.bytes {
            return Err(Refusal::TooLarge.into());
        }
        // Without scores, a cell only says whether a walk covers its demand.
        let table = shape.earns(Points, |_| 0)?.reserve()?.fill(scratch.stop)?;
        let node = self.graph.nodes[0];
        let demand = demand.into();
        let is_covered = |budget| {
            let root = Position {
                node,
                budget,
                demand,
            };
            table.bound(root) != Bound::NoWalk
        };
        if !(0..self.layers as i32).any(is_covered) {
            return Err(NoWalk(()).into());
        }
        Ok(shape)
    }

    /// A table without a demand. A walk can end with every move.
    pub fn without_demand(&self) -> Shape<N, E> {
        let covers = self
            .graph
            .edges
            .iter()
            .map(|_| Cover::new(0).end(End::Allowed));
        self.shape(0, covers.collect())
    }

    fn shape(&self, demand: u16, covers: Vec<Cover>) -> Shape<N, E> {
        let owners: Vec<_> = (0..self.graph.nodes.len() as u32).map(NodeId).collect();
        Shape {
            rows: Arc::new(Rows::new(&self.graph, &owners)),
            graph: Arc::clone(&self.graph),
            complete: self.complete,
            costs: Arc::clone(&self.costs),
            covers: Arc::new(covers),
            layers: self.layers,
            demand,
            owners,
            storage: MoveStorage::Own,
        }
    }
}

/// Everything about a table except what its moves are worth.
pub struct Shape<N, E> {
    graph: Arc<Graph<N, E>>,
    complete: Complete,
    costs: Arc<Vec<Cost>>,
    covers: Arc<Vec<Cover>>,
    layers: usize,
    /// The demand of the root.
    demand: u16,
    /// The node whose row each node reads.
    owners: Vec<NodeId>,
    /// Every plan and table of this shape uses the same rows.
    rows: Arc<Rows<N>>,
    storage: MoveStorage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStorage {
    /// Each plan has its own finished moves, without the beaten ones.
    Own,
    /// The plans of a shape share all moves, and each plan has only its weights. This keeps the
    /// beaten moves, because other weights can beat other moves. `Growing::best_walk` can then return
    /// another walk with the same score.
    SharedShape,
}

impl<N: Node, E> Shape<N, E> {
    /// Lever, speed and memory only.
    #[must_use]
    pub fn move_storage(self, storage: MoveStorage) -> Self {
        Self { storage, ..self }
    }

    /// Where the tables have a node, or `None` if no walk in the scope reaches it. The place is valid
    /// for every table of this shape, so a search can find it once and then read many tables.
    pub fn place(&self, node: &N) -> Option<Place> {
        self.rows.of.get(node).copied()
    }

    /// The number of moves that a fill reads for each amount of budget. A move with two outcomes counts
    /// twice.
    pub fn move_count(&self) -> usize {
        let moves =
            own_rows(&self.owners).flat_map(|NodeId(node)| &self.graph.moves[node as usize]);
        moves.map(|outcomes| outcomes.as_slice().len()).sum()
    }

    /// The cell updates that fill a table up to `budget`, as in `Estimate::updates`.
    pub fn update_count(&self, budget: i32) -> u64 {
        let filled = usize::try_from(budget.saturating_add(1)).unwrap_or(0);
        updates(filled.min(self.layers), self.columns(), self.move_count())
    }

    /// The most memory that a table needs for one amount of budget. A solver uses this to decide how
    /// many tables it wants.
    pub fn bytes_per_budget<C: Encoding>(&self, _cells: C) -> usize {
        todo!()
    }

    /// Nodes share a row if their moves have equal edges, costs and covers and lead to nodes that
    /// share a row. Every value stays the same. The scores are not known yet, but equal edges get
    /// equal scores, so all plans of the new shape have the same rows. `E` should have only what the
    /// closures read, because any other difference keeps rows apart.
    ///
    /// The nodes of a row have the same shift, see `Graph::costs`. Their last layers can differ, and
    /// each `Place` keeps the one of its node.
    #[must_use]
    pub fn merge_equal(&self) -> Self
    where
        E: Eq,
    {
        todo!()
    }

    /// CLAIM by the solver: `stand_in(s)` is worth at least as much as `s`. The row of `s` is
    /// dropped, and its lookups read the row of `stand_in(s)`. If the claim is wrong, the bound is too
    /// low and the solver can lose the best walk. A node keeps its row if the graph does not have
    /// its stand-in.
    ///
    /// The claim can depend on the weights. In a debug build `earns` checks that a move of the
    /// stand-in beats each move of `s`. It compares the costs before the shifts, and the children
    /// after both are replaced by their own stand-ins.
    ///
    /// # Panics
    ///
    /// Panics if a stand-in has another node as its own stand-in.
    #[must_use]
    pub fn stand_in(&self, stand_in: impl Fn(&N) -> N) -> Self {
        let find = |NodeId(id): NodeId| {
            let stand_in = stand_in(&self.graph.nodes[id as usize]);
            let own = NodeId(id);
            self.graph.ids.get(&stand_in).copied().unwrap_or(own)
        };
        let owners: Vec<_> = self.owners.iter().map(|&owner| find(owner)).collect();
        for &NodeId(owner) in &owners {
            let is_last = owners[owner as usize] == NodeId(owner);
            assert!(is_last, "a stand-in has another node as its own stand-in");
        }
        Self {
            rows: Arc::new(Rows::new(&self.graph, &owners)),
            graph: Arc::clone(&self.graph),
            complete: self.complete,
            costs: Arc::clone(&self.costs),
            covers: Arc::clone(&self.covers),
            layers: self.layers,
            demand: self.demand,
            owners,
            storage: self.storage,
        }
    }

    /// Fix what the moves are worth and how a cell stores it. The plan does not need the graph, which
    /// can be dropped before the table is filled.
    ///
    /// This drops beaten moves. The others stay in the order in which `Graph::explore` got them, and
    /// the first one of equal moves stays. `Growing::best_walk` depends on this order.
    pub fn earns<C: Encoding>(
        &self,
        cells: C,
        score: impl Fn(&E) -> C::Score,
    ) -> Result<Plan<N, C>, BuildError> {
        let moves_of = |node| self.moves_of(node, |edge| cells.weight(score(edge)));
        if cfg!(debug_assertions) {
            for (node, &owner) in (0..).map(NodeId).zip(&self.owners) {
                let better = moves_of(owner);
                // A walk cannot make a move that needs more than the whole budget.
                let is_possible = |m: &Move<C::Weight>| {
                    let mut outcomes = m.as_slice().iter();
                    outcomes.all(|(packed, _)| usize::from(packed.needs) < self.layers)
                };
                for m in moves_of(node).into_iter().filter(is_possible) {
                    let is_beaten = better
                        .iter()
                        .any(|other| beats(other, &m, self.complete, cells));
                    assert!(is_beaten, "a stand-in is worse than its node");
                }
            }
        }
        let mut moves: Vec<_> = own_rows(&self.owners).map(moves_of).collect();
        let weights: Vec<_> = (moves.iter().flatten())
            .flat_map(Outcomes::as_slice)
            .map(|(packed, _)| packed.weight)
            .collect();
        // Every move costs at least one layer.
        if !cells.has_headroom(self.layers.saturating_sub(1), &weights) {
            return Err(Refusal::NoHeadroom.into());
        }
        if self.storage == MoveStorage::Own {
            for moves in &mut moves {
                *moves = without_beaten(moves, self.complete, cells);
            }
        }
        Ok(Plan {
            cells,
            complete: self.complete,
            moves: Arc::new(Moves::new(&moves)),
            rows: Arc::clone(&self.rows),
            layers: self.layers,
            columns: self.columns(),
        })
    }

    fn columns(&self) -> usize {
        usize::from(self.demand) + 1
    }

    /// The moves of a node, first those with one outcome and then those with two.
    fn moves_of<W: Copy>(&self, node: NodeId, weight: impl Fn(&E) -> W) -> Vec<Move<W>> {
        let pack = |(NodeId(to), id): (NodeId, EdgeId)| {
            let edge = id.0 as usize;
            let (cost, cover) = (self.costs[edge], self.covers[edge]);
            let NodeId(owner) = self.owners[to as usize];
            let row = self.rows.of[&self.graph.nodes[owner as usize]];
            // `costs` accepts only budgets below `u16::MAX`.
            let [spends, needs] =
                [cost.spends, cost.needs].map(|cost| u16::try_from(cost).unwrap_or(u16::MAX));
            let packed = Packed {
                child: Child::new(row.index as u32, cover.end == End::Allowed),
                cost: spends,
                needs,
                cover: cover.demand.clamp(0, self.demand.into()) as u16,
                weight: weight(&self.graph.edges[edge]),
            };
            (packed, id)
        };
        let moves = &self.graph.moves[node.0 as usize];
        let is_single = |outcomes: &&Outcomes<_>| matches!(outcomes, Outcomes::Single(_));
        let single = moves.iter().filter(is_single);
        let moves = single.chain(moves.iter().filter(|outcomes| !is_single(outcomes)));
        moves.map(|outcomes| outcomes.map(pack)).collect()
    }
}

/// What the fill reads about a move, and its edge.
pub(crate) type Move<W> = Outcomes<(Packed<W>, EdgeId)>;

fn beats<C: Encoding>(
    a: &Move<C::Weight>,
    b: &Move<C::Weight>,
    complete: Complete,
    cells: C,
) -> bool {
    let [a, b] = [a, b].map(|m| m.map(|(packed, _)| packed));
    a.beats(&b, complete, cells)
}

/// The moves that no other one beats. The first one of equal moves stays.
fn without_beaten<C: Encoding>(
    moves: &[Move<C::Weight>],
    complete: Complete,
    cells: C,
) -> Vec<Move<C::Weight>> {
    let is_beaten = |i: usize| {
        let mut others = moves.iter().enumerate().filter(|&(j, _)| j != i);
        others.any(|(j, other)| {
            beats(other, &moves[i], complete, cells)
                && (j < i || !beats(&moves[i], other, complete, cells))
        })
    };
    let kept = (0..moves.len()).filter(|&i| !is_beaten(i));
    kept.map(|i| moves[i]).collect()
}

/// A move as the fill reads it. Every row reads its moves again in each layer, so this has nothing
/// that the fill does not use.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Packed<W> {
    pub child: Child,
    /// At least 1, so a layer reads only earlier layers.
    pub cost: u16,
    pub needs: u16,
    pub cover: u16,
    pub weight: W,
}

// The fill reads every move of a row in each layer.
const _: () = assert!(size_of::<Packed<u16>>() == 12);

/// The row that a move reads, and whether a walk can end with the move. Both are in one number
/// because a `bool` would make `Packed<u16>` 16 bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Child(u32);

impl Child {
    pub fn new(row: u32, ends: bool) -> Self {
        assert!(row <= u32::MAX >> 1);
        Self(row << 1 | u32::from(ends))
    }

    pub fn row(self) -> u32 {
        self.0 >> 1
    }

    pub fn ends(self) -> bool {
        self.0 & 1 == 1
    }
}

impl<W: Copy> Packed<W> {
    /// Whether this move is worth at least as much as `other` in every cell.
    pub fn beats<C: Encoding<Weight = W>>(
        &self,
        other: &Self,
        complete: Complete,
        cells: C,
    ) -> bool {
        let is_as_cheap = if complete.more_budget_helps() {
            self.cost <= other.cost
        } else {
            self.cost == other.cost
        };
        self.child.row() == other.child.row()
            && is_as_cheap
            && self.needs <= other.needs
            && self.cover >= other.cover
            && (self.child.ends() || !other.child.ends())
            && cells.is_at_least(self.weight, other.weight)
    }
}

impl<W: Copy> Outcomes<Packed<W>> {
    /// `Packed::beats` for moves with one or two outcomes. The value of a pair is the worse one of
    /// its outcomes. So a pair must beat `other` with both outcomes, and it is enough to beat one
    /// outcome of `other`.
    pub(crate) fn beats<C: Encoding<Weight = W>>(
        &self,
        other: &Self,
        complete: Complete,
        cells: C,
    ) -> bool {
        self.as_slice().iter().all(|a| {
            let mut others = other.as_slice().iter();
            others.any(|b| a.beats(b, complete, cells))
        })
    }
}

impl<T> Outcomes<T> {
    pub(crate) fn as_slice(&self) -> &[T] {
        match self {
            Self::Single(outcome) => std::slice::from_ref(outcome),
            Self::Worst(pair) => pair,
        }
    }
}
