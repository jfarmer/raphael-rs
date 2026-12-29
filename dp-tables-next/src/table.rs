//! From a plan to the values.
use crate::{
    BuildError, Complete, Encoding, Graph, Interrupted, NoWalk, Node, OneScore, Outcomes, Position,
    Refusal, Walk, X8,
    fill::Moves,
    graph::{KnownNode, NodeId, NodeMap, unique_number},
    stages::{Move, Packed},
};
use dp_tables::{AtomicFlag, memory::vec_bytes};
use std::{num::NonZeroUsize, sync::Arc};

/// What a table will take, before it has any memory.
#[derive(Clone, Copy, Debug)]
pub struct Estimate {
    pub cells: usize,
    /// The table after the fill, without `shared_bytes`.
    pub own_bytes: usize,
    /// The parts that other tables of the same `Shape` also use.
    pub shared_bytes: usize,
    /// Everything during the fill: cells, moves, buffers and the shared parts.
    pub peak_bytes: usize,
    /// The cells of each row times its moves.
    pub updates: u64,
    /// The most budget that a lookup adds because layers share cells.
    pub budget_rounding: usize,
}

/// Where a node is in every table of one `Shape`. Reading a table with it does not hash the node.
///
/// The place of another shape could give a bound that is too low. In a debug build, every lookup checks
/// the shape.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub(crate) index: u32,
    /// See `Rows::shape`.
    shape: u32,
}

/// The rows of a shape. All of its plans and tables use this.
pub(crate) struct Rows<N> {
    pub node_map: Arc<NodeMap<N>>,
    /// The row that each node reads.
    pub of: Vec<u32>,
    pub count: usize,
    /// A different number for every shape. Lookups compare it with `Place::shape`.
    shape: u32,
}

impl<N: Node> Rows<N> {
    pub fn new<E>(graph: &Graph<N, E>, owners: &[NodeId]) -> Self {
        let mut own = vec![0; owners.len()];
        for (row, NodeId(node)) in (0..).zip(own_rows(owners)) {
            own[node as usize] = row;
        }
        let of = owners.iter().map(|&NodeId(owner)| own[owner as usize]);
        Self {
            node_map: Arc::clone(&graph.node_map),
            of: of.collect(),
            count: own_rows(owners).count(),
            shape: unique_number(),
        }
    }

    pub fn bytes(&self) -> usize {
        vec_bytes(&self.of)
    }

    pub fn place(&self, node: KnownNode) -> Option<Place> {
        let NodeId(node) = self.node_map.id(node);
        let &index = self.of.get(node as usize)?;
        let shape = self.shape;
        Some(Place { index, shape })
    }

    /// `place` for a caller that does not have a `KnownNode`.
    pub fn find(&self, node: &N) -> Option<Place> {
        self.place(self.node_map.find(node)?)
    }
}

/// The nodes that have their own row, in the order of the rows.
pub(crate) fn own_rows(owners: &[NodeId]) -> impl Iterator<Item = NodeId> {
    (0..)
        .map(NodeId)
        .zip(owners)
        .filter_map(|(node, &owner)| (node == owner).then_some(node))
}

/// See `Estimate::updates`. Layer 0 has none, because every move costs something.
pub(crate) fn updates(layers: usize, columns: usize, moves: usize) -> u64 {
    layers.saturating_sub(1) as u64 * columns as u64 * moves as u64
}

/// A table that is not filled. A plan is cheap to clone, so a solver can keep several.
pub struct Plan<N, C: Encoding> {
    pub(crate) cells: C,
    pub(crate) complete: Complete,
    pub(crate) moves: Arc<Moves<C::Weight>>,
    pub(crate) rows: Arc<Rows<N>>,
    pub(crate) layers: usize,
    pub(crate) columns: usize,
}

// `derive` would ask for `N: Clone`.
impl<N, C: Encoding> Clone for Plan<N, C> {
    fn clone(&self) -> Self {
        Self {
            cells: self.cells,
            complete: self.complete,
            moves: Arc::clone(&self.moves),
            rows: Arc::clone(&self.rows),
            layers: self.layers,
            columns: self.columns,
        }
    }
}

impl<N: Node, C: Encoding> Plan<N, C> {
    /// Lever, precision. Groups of `amounts` neighbouring amounts of budget store the best of their
    /// bounds. With 1, no amounts share cells.
    #[must_use]
    pub fn share_budgets(self, amounts: NonZeroUsize) -> Self {
        if amounts > NonZeroUsize::MIN {
            todo!("shared layers")
        }
        self
    }

    /// Lever, speed only. The fewest cells that a thread fills.
    #[must_use]
    pub fn task_cells(self, _cells: usize) -> Self {
        self
    }

    pub fn estimate(&self) -> Estimate {
        todo!()
    }

    /// Allocate everything that the fill needs. After this only the flag can end the fill, so the
    /// solver can drop the graph and the other plans.
    pub fn reserve(&self) -> Result<Reserved<N, C>, Refusal> {
        Ok(Reserved {
            layers: self.empty_layers(self.layers)?,
            plan: self.clone(),
        })
    }

    /// A table that grows with the budget and keeps its moves.
    ///
    /// # Panics
    ///
    /// Panics if amounts of budget share cells, because the crate cannot find a walk then.
    pub fn into_growing(self) -> Growing<N, C> {
        let table = self.empty_table();
        Growing { plan: self, table }
    }

    fn empty_table(&self) -> Table<N, C> {
        Table {
            cells: self.cells,
            rows: Arc::clone(&self.rows),
            layers: self.layers,
            columns: self.columns,
            values: Vec::new(),
        }
    }

    /// The memory for the cells of `count` layers.
    fn empty_layers(&self, count: usize) -> Result<Vec<Vec<C::Cell>>, Refusal> {
        let cells = self.rows.count.checked_mul(self.columns);
        let cells = cells.ok_or(Refusal::TooLarge)?;
        let layer = |_| {
            let mut layer = Vec::new();
            layer
                .try_reserve_exact(cells)
                .map_err(|_| Refusal::OutOfMemory)?;
            Ok(layer)
        };
        (0..count).map(layer).collect()
    }

    /// The value of a cell to which no move leads.
    pub(crate) fn nothing(&self) -> C::Cell {
        match self.complete {
            Complete::Whenever => self.cells.complete(),
            Complete::WithLeftovers | Complete::Exactly => self.cells.no_walk(),
        }
    }

    /// The best value of a walk that begins with `m`. `read` gets a layer, a row and a column.
    pub(crate) fn value(
        &self,
        read: impl Fn(usize, usize, usize) -> C::Cell,
        m: &Move<C::Weight>,
        budget: usize,
        demand: usize,
    ) -> C::Cell {
        match m.map(|(packed, _)| self.outcome_value(&read, packed, budget, demand)) {
            Outcomes::Single(value) => value,
            Outcomes::Worst([a, b]) => self.cells.worse(a, b),
        }
    }

    fn outcome_value(
        &self,
        read: impl Fn(usize, usize, usize) -> C::Cell,
        packed: Packed<C::Weight>,
        budget: usize,
        demand: usize,
    ) -> C::Cell {
        if usize::from(packed.needs) > budget {
            return self.cells.no_walk();
        }
        let left = budget - usize::from(packed.cost);
        let missing = demand.saturating_sub(packed.cover.into());
        let mut after = read(left, packed.child.row() as usize, missing);
        if self.can_end(packed, left, missing) {
            after = self.cells.better(after, self.cells.complete());
        }
        self.cells.earn(after, packed.weight)
    }

    /// Whether a walk can end with a move after which this budget and this demand are left.
    fn can_end(&self, packed: Packed<C::Weight>, left: usize, missing: usize) -> bool {
        match self.complete {
            Complete::WithLeftovers => packed.child.ends() && missing == 0,
            Complete::Exactly => packed.child.ends() && missing == 0 && left == 0,
            Complete::Whenever => true,
        }
    }
}

/// The memory of a table and what the fill reads.
pub struct Reserved<N, C: Encoding> {
    plan: Plan<N, C>,
    /// Empty, with the memory for the cells.
    layers: Vec<Vec<C::Cell>>,
}

impl<N: Node, C: Encoding> Reserved<N, C> {
    /// The table does not keep the moves.
    pub fn fill(self, stop: &AtomicFlag) -> Result<Table<N, C>, Interrupted> {
        let mut table = self.plan.empty_table();
        table.values.reserve_exact(self.layers.len());
        table.fill(&self.plan, self.layers, stop)?;
        Ok(table)
    }
}

/// The bounds. These rules apply to every lookup, in this order:
///
/// 1. A position with a budget below 0 has no walk.
/// 2. If the table does not have the node, or does not have it with this budget, the bound is unknown.
/// 3. A demand below 0 counts as 0, and one above the demand of the root counts as the demand of the
///    root. A walk that covers more also covers less, so this bound is never too low.
/// 4. If the table does not have the demand with this budget, the bound is unknown if the demand is
///    lower than the ones it has. If the demand is higher, the position has no walk.
pub struct Table<N, C: Encoding> {
    cells: C,
    rows: Arc<Rows<N>>,
    /// The number of layers when the table is complete. `values` has the filled ones.
    layers: usize,
    columns: usize,
    /// Each layer has the cells of all rows.
    values: Vec<Vec<C::Cell>>,
}

/// What a table says about the complete walks from a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound<A> {
    /// No complete walk earns more.
    AtMost(A),
    /// There is no complete walk. This is a proof.
    NoWalk,
    /// The table does not have the position, so anything is possible.
    Unknown,
}

impl<N: Node, C: Encoding> Table<N, C> {
    /// The bound of one position, for tests, setup and debugging.
    pub fn bound(&self, position: Position<N>) -> Bound<C::Score> {
        let Position {
            node,
            budget,
            demand,
        } = position;
        let Ok(budget) = usize::try_from(budget) else {
            return Bound::NoWalk;
        };
        self.assert_filled(budget);
        let (Some(place), true) = (self.rows.find(&node), budget < self.layers) else {
            return Bound::Unknown;
        };
        let demand = usize::try_from(demand).unwrap_or(0).min(self.columns - 1);
        let score = self
            .cells
            .score(self.cell(budget, place.index as usize, demand));
        score.map_or(Bound::NoWalk, Bound::AtMost)
    }

    /// See `NodeMap::find`.
    pub fn find(&self, node: &N) -> Option<KnownNode> {
        self.rows.node_map.find(node)
    }

    pub fn node_map(&self) -> &NodeMap<N> {
        &self.rows.node_map
    }

    /// The same as `Shape::place`, for a solver that has dropped the shape.
    pub fn place(&self, node: KnownNode) -> Option<Place> {
        self.rows.place(node)
    }

    /// `bound` for the inner loop of a search, as a plain number: `no_walk` if there is no complete
    /// walk, and the score of `Encoding::most` if the bound is unknown.
    #[inline]
    pub fn bound_at(&self, position: Position<Place>, no_walk: C::Score) -> C::Score {
        let Position {
            node: place,
            budget,
            demand,
        } = position;
        self.bounds(place, budget).bound(demand, no_walk)
    }

    /// The positions with one node and one budget, for a search that reads several of them together.
    ///
    /// # Panics
    ///
    /// Panics if a `Growing` table does not have this budget yet, and in a debug build if `place` is
    /// from another shape.
    #[inline]
    pub fn bounds(&self, place: Place, budget: i32) -> Bounds<'_, C> {
        let is_same = place.shape == self.rows.shape;
        debug_assert!(is_same, "the place is from another shape");
        let empty = |above| Bounds {
            cells: self.cells,
            most_demand: self.columns - 1,
            first: 0,
            row: &[],
            above,
        };
        let Ok(budget) = usize::try_from(budget) else {
            return empty(self.cells.no_walk());
        };
        self.assert_filled(budget);
        let Some(layer) = self.values.get(budget) else {
            return empty(self.cells.most());
        };
        Bounds {
            row: &layer[place.index as usize * self.columns..][..self.columns],
            ..empty(self.cells.no_walk())
        }
    }

    /// The memory that is freed if this table is dropped.
    pub fn own_bytes(&self) -> usize {
        vec_bytes(&self.values) + self.values.iter().map(vec_bytes).sum::<usize>()
    }

    /// The memory that this table shares with the other tables of its `Shape`, without the `NodeMap`,
    /// which the tables of all shapes share. A solver that adds up several tables counts it once, or
    /// not at all if it counts `Shape::bytes`.
    pub fn shared_bytes(&self) -> usize {
        self.rows.bytes()
    }

    fn cell(&self, layer: usize, row: usize, column: usize) -> C::Cell {
        self.values[layer][row * self.columns + column]
    }

    /// Fill one more layer for each one of `layers`, which are empty. After an error, the layers that
    /// are finished stay.
    fn fill(
        &mut self,
        plan: &Plan<N, C>,
        layers: Vec<Vec<C::Cell>>,
        stop: &AtomicFlag,
    ) -> Result<(), Interrupted> {
        for mut layer in layers {
            if stop.is_set() {
                return Err(Interrupted);
            }
            plan.fill_layer(&self.values, &mut layer);
            self.values.push(layer);
        }
        Ok(())
    }

    fn assert_filled(&self, budget: usize) {
        let is_missing = (self.values.len()..self.layers).contains(&budget);
        assert!(!is_missing, "the table is not filled up to budget {budget}");
    }
}

/// The bounds of the positions with one node and one budget, see `Table::bounds`.
#[derive(Clone, Copy)]
pub struct Bounds<'a, C: Encoding> {
    pub(crate) cells: C,
    /// The demand of the root.
    pub(crate) most_demand: usize,
    /// The demand of the first cell in `row`.
    pub(crate) first: usize,
    pub(crate) row: &'a [C::Cell],
    /// The cell of a higher demand than those of `row`: `Encoding::no_walk`, or `Encoding::most` if
    /// the table does not have the node with this budget.
    pub(crate) above: C::Cell,
}

impl<C: Encoding> Bounds<'_, C> {
    #[inline]
    pub fn bound(&self, demand: i32, no_walk: C::Score) -> C::Score {
        let demand = usize::try_from(demand).unwrap_or(0).min(self.most_demand);
        let cell = match demand.checked_sub(self.first) {
            Some(i) => self.row.get(i).copied().unwrap_or(self.above),
            None => self.cells.most(),
        };
        self.cells.score(cell).unwrap_or(no_walk)
    }

    #[inline]
    pub fn bounds_x8(&self, demand: X8, no_walk: C::Score) -> [C::Score; 8] {
        demand.map(|demand| self.bound(demand, no_walk))
    }
}

/// A table that keeps its moves. `table` has the bounds so far.
pub struct Growing<N, C: Encoding> {
    plan: Plan<N, C>,
    table: Table<N, C>,
}

impl<N: Node, C: Encoding> Growing<N, C> {
    /// Fill the table up to `budget`. After an error, the budgets that are filled stay.
    ///
    /// # Panics
    ///
    /// Panics if `budget` is above the one in `Scope`.
    pub fn extend_to(&mut self, budget: u16, stop: &AtomicFlag) -> Result<(), BuildError> {
        let layers = usize::from(budget) + 1;
        let most = self.plan.layers;
        assert!(layers <= most, "budget {budget} is above the scope");
        let missing = layers.saturating_sub(self.table.values.len());
        let layers = self.plan.empty_layers(missing)?;
        Ok(self.table.fill(&self.plan, layers, stop)?)
    }

    /// Free the memory of every budget above `budget`.
    pub fn shorten_to(&mut self, budget: u16) {
        self.table.values.truncate(usize::from(budget) + 1);
    }

    pub fn table(&self) -> &Table<N, C> {
        &self.table
    }

    /// The updates of the budgets that are filled, as in `Estimate::updates`.
    pub fn update_count(&self) -> u64 {
        let moves = self.plan.moves.count();
        updates(self.table.values.len(), self.plan.columns, moves)
    }

    /// The number of cells that are filled.
    pub fn filled_cells(&self) -> usize {
        self.table.values.len() * self.plan.rows.count * self.plan.columns
    }

    /// The memory of the cells and the moves, without the parts that other tables also use.
    pub fn own_bytes(&self) -> usize {
        self.table.own_bytes() + self.plan.moves.own_bytes()
    }

    /// A complete walk that earns the bound of `from`. If ending it is worth as much as going on, it
    /// ends.
    ///
    /// If several moves have the best value, the walk takes the first one in the order of the
    /// graph, with all moves of one outcome before those of two. See `Graph::sort_moves`.
    ///
    /// # Panics
    ///
    /// Panics if the bound is unknown, because `NoWalk` is a proof, and if the demand is above the one
    /// of the root.
    pub fn best_walk(&self, from: Position<N>) -> Result<Walk, NoWalk>
    where
        C: OneScore,
    {
        let Self { plan, table } = self;
        let Position {
            node,
            budget,
            demand,
        } = from;
        match table.bound(from) {
            Bound::AtMost(_) => {}
            Bound::NoWalk => return Err(NoWalk(())),
            Bound::Unknown => panic!("the table does not have the node with budget {budget}"),
        }
        let most = plan.columns as i32 - 1;
        assert!(demand <= most, "the demand is above the one of the root");
        let place = table.rows.find(&node).expect("the bound is known");
        let mut row = place.index as usize;
        let mut budget = budget as usize;
        let mut demand = demand.max(0) as usize;
        let complete = plan.cells.complete();
        let cell = |layer, row, column| table.cell(layer, row, column);
        let mut walk = Vec::new();
        loop {
            let best = cell(budget, row, demand);
            if plan.complete == Complete::Whenever && best == complete {
                return Ok(Walk(walk));
            }
            let m = (plan.moves.with_edges(row))
                .find(|m| plan.value(cell, m, budget, demand) == best)
                .expect("a move has the value of the cell");
            let (packed, edge) = match m {
                Outcomes::Single(outcome) => outcome,
                Outcomes::Worst([a, b]) => {
                    let value = plan.outcome_value(cell, a.0, budget, demand);
                    if value == best { a } else { b }
                }
            };
            walk.push(edge);
            budget -= usize::from(packed.cost);
            demand = demand.saturating_sub(packed.cover.into());
            row = packed.child.row() as usize;
            let next = cell(budget, row, demand);
            if plan.can_end(packed, budget, demand) && plan.cells.better(next, complete) == complete
            {
                return Ok(Walk(walk));
            }
        }
    }
}
