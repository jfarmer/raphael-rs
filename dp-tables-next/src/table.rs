//! From a plan to the values.
use crate::{
    BuildError, Complete, Encoding, Graph, Interrupted, NoWalk, Node, OneScore, Outcomes, Position,
    Refusal, Walk, X8,
    graph::{Map, NodeId},
    plain::Layer,
    stages::Move,
};
use dp_tables::AtomicFlag;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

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

/// Where a node is in every table of one `Shape`. Finding the place hashes the node, and reading a
/// table with it does not.
///
/// The place of another shape could give a bound that is too low. In a debug build, every lookup checks
/// the shape.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub(crate) index: usize,
    /// See `Rows::shape`.
    shape: u32,
}

/// The rows of a shape. All of its plans and tables use this.
pub(crate) struct Rows<N> {
    pub of: Map<N, Place>,
    pub count: usize,
    /// A different number for every shape. Lookups compare it with `Place::shape`.
    shape: u32,
}

impl<N: Node> Rows<N> {
    pub fn new<E>(graph: &Graph<N, E>, owners: &[NodeId]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let shape = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut of = Map::new();
        for node in own_rows(owners) {
            let index = of.len();
            of.insert(graph.nodes[node.0 as usize], Place { index, shape });
        }
        let count = of.len();
        for (node, &NodeId(owner)) in graph.nodes.iter().zip(owners) {
            let row = of[&graph.nodes[owner as usize]];
            of.insert(*node, row);
        }
        Self { of, count, shape }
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
    /// The moves of each row.
    pub(crate) moves: Arc<Vec<Vec<Move<C::Weight>>>>,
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
    /// bounds. 0 and 1 both mean that no amounts share cells.
    #[must_use]
    pub fn share_budgets(self, amounts: usize) -> Self {
        if amounts > 1 {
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
        Ok(Reserved { plan: self.clone() })
    }

    /// A table that grows with the budget and keeps its moves.
    ///
    /// # Panics
    ///
    /// Panics if amounts of budget share cells, because the crate cannot find a walk then.
    pub fn into_growing(self) -> Growing<N, C> {
        let table = Table {
            cells: self.cells,
            rows: Arc::clone(&self.rows),
            layers: self.layers,
            columns: self.columns,
            values: Vec::new(),
        };
        Growing { plan: self, table }
    }
}

/// The memory of a table and what the fill reads.
pub struct Reserved<N, C: Encoding> {
    plan: Plan<N, C>,
}

impl<N: Node, C: Encoding> Reserved<N, C> {
    /// The table does not keep the moves.
    pub fn fill(self, stop: &AtomicFlag) -> Result<Table<N, C>, Interrupted> {
        let mut growing = self.plan.into_growing();
        growing.fill_layers(growing.plan.layers, stop)?;
        Ok(growing.table)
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
    values: Vec<Layer<C::Cell>>,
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
        let (Some(place), Some(layer)) = (self.place(&node), self.values.get(budget)) else {
            return Bound::Unknown;
        };
        let demand = usize::try_from(demand).unwrap_or(0).min(self.columns - 1);
        let score = self.cells.score(layer[place.index][demand]);
        score.map_or(Bound::NoWalk, Bound::AtMost)
    }

    /// The same as `Shape::place`, for a solver that has dropped the shape.
    pub fn place(&self, node: &N) -> Option<Place> {
        self.rows.of.get(node).copied()
    }

    /// `bound` for the inner loop of a search, as a plain number: `no_walk` if there is no complete
    /// walk, and the score of `Encoding::most` if the bound is unknown.
    #[inline]
    pub fn bound_at(&self, place: Place, budget: i32, demand: i32, no_walk: C::Score) -> C::Score {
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
            row: &layer[place.index],
            ..empty(self.cells.no_walk())
        }
    }

    /// The memory that is freed if this table is dropped.
    pub fn own_bytes(&self) -> usize {
        todo!()
    }

    /// The memory that this table shares with the other tables of its `Shape`. A solver that adds up
    /// several tables counts it once.
    pub fn shared_bytes(&self) -> usize {
        todo!()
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
    pub fn extend_to(&mut self, budget: i32, stop: &AtomicFlag) -> Result<(), BuildError> {
        let layers = usize::try_from(budget.saturating_add(1)).unwrap_or(0);
        let most = self.plan.layers;
        assert!(layers <= most, "budget {budget} is above the scope");
        Ok(self.fill_layers(layers, stop)?)
    }

    fn fill_layers(&mut self, layers: usize, stop: &AtomicFlag) -> Result<(), Interrupted> {
        while self.table.values.len() < layers {
            if stop.is_set() {
                return Err(Interrupted);
            }
            let layer = self.plan.next_layer(&self.table.values);
            self.table.values.push(layer);
        }
        Ok(())
    }

    /// Free the memory of every budget above `budget`.
    pub fn shorten_to(&mut self, budget: i32) {
        let layers = usize::try_from(budget.saturating_add(1)).unwrap_or(0);
        self.table.values.truncate(layers);
    }

    pub fn table(&self) -> &Table<N, C> {
        &self.table
    }

    /// The updates of the budgets that are filled, as in `Estimate::updates`.
    pub fn update_count(&self) -> u64 {
        let moves = self.plan.moves.iter().flatten();
        let moves = moves.map(|outcomes| outcomes.as_slice().len()).sum();
        updates(self.table.values.len(), self.plan.columns, moves)
    }

    /// The number of cells that are filled.
    pub fn filled_cells(&self) -> usize {
        self.table.values.len() * self.plan.rows.count * self.plan.columns
    }

    /// The memory of the cells and the moves, without the parts that other tables also use.
    pub fn own_bytes(&self) -> usize {
        todo!()
    }

    /// A complete walk that earns the bound of `from`. If ending it is worth as much as going on, it
    /// ends.
    ///
    /// If several moves have the best value, the walk takes the first one in the order in which
    /// `Graph::explore` got them, with all moves of one outcome before those of two.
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
        let mut row = table.place(&node).expect("the bound is known").index;
        let mut budget = budget as usize;
        let mut demand = demand.max(0) as usize;
        let complete = plan.cells.complete();
        let layers = &table.values;
        let mut walk = Vec::new();
        loop {
            let best = layers[budget][row][demand];
            if plan.complete == Complete::Whenever && best == complete {
                return Ok(Walk(walk));
            }
            let m = (plan.moves[row].iter())
                .find(|m| plan.value(layers, m, budget, demand) == best)
                .expect("a move has the value of the cell");
            let (packed, edge) = match *m {
                Outcomes::Single(outcome) => outcome,
                Outcomes::Worst([a, b]) => {
                    let value = plan.outcome_value(layers, a.0, budget, demand);
                    if value == best { a } else { b }
                }
            };
            walk.push(edge);
            budget -= usize::from(packed.cost);
            demand = demand.saturating_sub(packed.cover.into());
            row = packed.child.row() as usize;
            let next = layers[budget][row][demand];
            if plan.can_end(packed, budget, demand) && plan.cells.better(next, complete) == complete
            {
                return Ok(Walk(walk));
            }
        }
    }
}
