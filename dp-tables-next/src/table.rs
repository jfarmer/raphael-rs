//! From a plan to the values.
use crate::{
    BuildError, Complete, Encoding, Interrupted, NoWalk, Node, OneScore, Outcomes, Position,
    Refusal, Walk, X8,
    fill::Moves,
    graph::{KnownNode, NodeId, NodeMap, unique_number},
    layout::Strip,
    stages::{Layers, Move, Packed},
};
use dp_tables::{AtomicFlag, memory::vec_bytes};
use std::{num::NonZeroUsize, ops::Range, sync::Arc};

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
    pub(crate) layers: NodeLayers,
}

/// The layers of a node.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeLayers {
    /// The layer of budget 0. See `Graph::costs`.
    pub shift: u16,
    /// The highest layer that the table has for the node.
    pub last: u16,
}

impl NodeLayers {
    /// The layer of the node with this budget, or `None` if the table does not have it.
    #[inline]
    pub fn layer(self, budget: usize) -> Option<usize> {
        let layer = budget.checked_add(self.shift.into())?;
        (layer <= self.last.into()).then_some(layer)
    }
}

/// The rows of a shape. All of its plans and tables use this.
pub(crate) struct Rows<N> {
    pub node_map: Arc<NodeMap<N>>,
    /// Where each node is, or `None` if no walk in the scope reaches it.
    pub places: Vec<Option<Place>>,
    /// The node whose moves each row has.
    pub nodes: Vec<NodeId>,
    /// The highest layer that a node of each row needs.
    pub last: Vec<u16>,
    /// A different number for every shape. Lookups compare it with `Place::shape`.
    shape: u32,
}

impl<N: Node> Rows<N> {
    /// Each node reads the row of its owner, which has the same shift.
    pub fn new(
        node_map: &Arc<NodeMap<N>>,
        owners: &[NodeId],
        node_layers: &[Option<NodeLayers>],
    ) -> Self {
        let in_scope = (0..).map(NodeId).zip(owners).zip(node_layers);
        let own = in_scope.filter(|((node, owner), layers)| node == *owner && layers.is_some());
        let nodes: Vec<_> = own.map(|((node, _), _)| node).collect();
        let mut own = vec![0; owners.len()];
        for (row, &NodeId(node)) in (0..).zip(&nodes) {
            own[node as usize] = row;
        }
        let shape = unique_number();
        let mut last = vec![0; nodes.len()];
        let places = owners.iter().zip(node_layers).map(|(owner, layers)| {
            let layers = (*layers)?;
            let index = own[owner.0 as usize];
            let last = &mut last[index as usize];
            *last = layers.last.max(*last);
            Some(Place {
                index,
                shape,
                layers,
            })
        });
        Self {
            node_map: Arc::clone(node_map),
            places: places.collect(),
            nodes,
            last,
            shape,
        }
    }

    pub fn bytes(&self) -> usize {
        vec_bytes(&self.places) + vec_bytes(&self.nodes) + vec_bytes(&self.last)
    }

    pub fn place(&self, NodeId(node): NodeId) -> Option<Place> {
        self.places[node as usize]
    }

    /// The layers of the row that a node reads. The node needs only a part of them if another node
    /// of the row has more budget.
    pub fn row_layers(&self, node: NodeId) -> NodeLayers {
        let place = self.place(node).expect("the scope has the node");
        NodeLayers {
            last: self.last[place.index as usize],
            ..place.layers
        }
    }

    /// `place` for a caller that does not have a `NodeId`.
    pub fn find(&self, node: &N) -> Option<Place> {
        self.place(self.node_map.id(self.node_map.find(node)?))
    }
}

/// See `Estimate::updates`. Layer 0 has none, because every move costs something.
pub(crate) fn updates(strips: &[Strip], moves: usize) -> u64 {
    let cells = strips.iter().skip(1).map(|strip| strip.width() as u64);
    cells.sum::<u64>() * moves as u64
}

/// A table that is not filled. A plan is cheap to clone, so a solver can keep several.
pub struct Plan<N, C: Encoding> {
    pub(crate) cells: C,
    pub(crate) complete: Complete,
    pub(crate) moves: Arc<Moves<C::Weight>>,
    pub(crate) rows: Arc<Rows<N>>,
    pub(crate) layers: Layers,
    /// See `Shape::strips`.
    pub(crate) strips: Vec<Strip>,
    /// The demand of the root.
    pub(crate) most_demand: usize,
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
            strips: self.strips.clone(),
            most_demand: self.most_demand,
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
            layers: self.empty_layers(0..self.layers.count)?,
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
            strips: self.strips.clone(),
            most_demand: self.most_demand,
            values: Vec::new(),
        }
    }

    /// The memory for the cells of these layers.
    fn empty_layers(&self, layers: Range<usize>) -> Result<Vec<Vec<C::Cell>>, Refusal> {
        let layer = |strip: &Strip| {
            let cells = self.rows.nodes.len().checked_mul(strip.width());
            let cells = cells.ok_or(Refusal::TooLarge)?;
            let mut layer = Vec::new();
            layer
                .try_reserve_exact(cells)
                .map_err(|_| Refusal::OutOfMemory)?;
            Ok(layer)
        };
        self.strips[layers].iter().map(layer).collect()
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
        layer: usize,
        demand: usize,
    ) -> C::Cell {
        match m.map(|(packed, _)| self.outcome_value(&read, packed, layer, demand)) {
            Outcomes::Single(value) => value,
            Outcomes::Worst([a, b]) => self.cells.worse(a, b),
        }
    }

    fn outcome_value(
        &self,
        read: impl Fn(usize, usize, usize) -> C::Cell,
        packed: Packed<C::Weight>,
        layer: usize,
        demand: usize,
    ) -> C::Cell {
        if usize::from(packed.needs) > layer {
            return self.cells.no_walk();
        }
        let left = layer - usize::from(packed.cost);
        let missing = demand.saturating_sub(packed.cover.into());
        let mut after = read(left, packed.child.row() as usize, missing);
        if self.can_end(packed, left, missing) {
            after = self.cells.better(after, self.cells.complete());
        }
        self.cells.earn(after, packed.weight)
    }

    /// Whether a walk can end with a move after which this demand is left and that leads to layer
    /// `left`. `Complete::Exactly` has no refunds, so its layers are the budgets.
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
    /// See `Shape::strips`.
    strips: Vec<Strip>,
    most_demand: usize,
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
        let Some(place) = self.rows.find(&node) else {
            return Bound::Unknown;
        };
        let Some(layer) = place.layers.layer(budget) else {
            return Bound::Unknown;
        };
        self.assert_filled(layer, budget);
        let demand = usize::try_from(demand).unwrap_or(0).min(self.most_demand);
        let Some(cell) = self.cell(layer, place.index as usize, demand) else {
            return Bound::Unknown;
        };
        (self.cells.score(cell)).map_or(Bound::NoWalk, Bound::AtMost)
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
        self.rows.place(self.rows.node_map.id(node))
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
            most_demand: self.most_demand,
            first: 0,
            row: &[],
            above,
        };
        let Ok(budget) = usize::try_from(budget) else {
            return empty(self.cells.no_walk());
        };
        let Some(layer) = place.layers.layer(budget) else {
            return empty(self.cells.most());
        };
        self.assert_filled(layer, budget);
        let strip = self.strips[layer];
        Bounds {
            first: strip.lo(),
            row: &self.values[layer][place.index as usize * strip.width()..][..strip.width()],
            ..empty(self.cells.no_walk())
        }
    }

    /// The memory that is freed if this table is dropped.
    pub fn own_bytes(&self) -> usize {
        vec_bytes(&self.strips)
            + vec_bytes(&self.values)
            + self.values.iter().map(vec_bytes).sum::<usize>()
    }

    /// The memory that this table shares with the other tables of its `Shape`, without the `NodeMap`,
    /// which the tables of all shapes share. A solver that adds up several tables counts it once, or
    /// not at all if it counts `Shape::bytes`.
    pub fn shared_bytes(&self) -> usize {
        self.rows.bytes()
    }

    /// `None` if the layer leaves out the demand.
    fn cell(&self, layer: usize, row: usize, demand: usize) -> Option<C::Cell> {
        let strip = self.strips[layer];
        let column = demand.checked_sub(strip.lo())?;
        Some(if column < strip.width() {
            self.values[layer][row * strip.width() + column]
        } else {
            self.cells.no_walk()
        })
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

    fn assert_filled(&self, layer: usize, budget: usize) {
        let is_filled = layer < self.values.len();
        assert!(is_filled, "the table is not filled up to budget {budget}");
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
    /// Fill the table up to `budget`. With `Scope::FromRoot`, this is the budget of the root. After an
    /// error, the budgets that are filled stay.
    ///
    /// # Panics
    ///
    /// Panics if `budget` is above the one in `Scope`.
    pub fn extend_to(&mut self, budget: u16, stop: &AtomicFlag) -> Result<(), BuildError> {
        let layers = self.plan.layers.up_to(budget);
        let most = self.plan.layers.count;
        assert!(layers <= most, "budget {budget} is above the scope");
        let filled = self.table.values.len();
        let layers = self.plan.empty_layers(filled..layers.max(filled))?;
        Ok(self.table.fill(&self.plan, layers, stop)?)
    }

    /// Free the memory of every budget above `budget`.
    pub fn shorten_to(&mut self, budget: u16) {
        self.table.values.truncate(self.plan.layers.up_to(budget));
    }

    pub fn table(&self) -> &Table<N, C> {
        &self.table
    }

    /// The updates of the budgets that are filled, as in `Estimate::updates`.
    pub fn update_count(&self) -> u64 {
        let moves = self.plan.moves.count();
        updates(&self.plan.strips[..self.table.values.len()], moves)
    }

    /// The number of cells that are filled.
    pub fn filled_cells(&self) -> usize {
        self.table.values.iter().map(Vec::len).sum()
    }

    /// The memory of the cells and the moves, without the parts that other tables also use.
    pub fn own_bytes(&self) -> usize {
        self.table.own_bytes() + self.plan.moves.own_bytes() + vec_bytes(&self.plan.strips)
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
    /// of the root. Panics with `Scope::FromRoot` if the walk reads a demand that the table leaves out.
    /// No walk from the root does.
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
        let most = plan.most_demand;
        assert!(
            demand <= most as i32,
            "the demand is above the one of the root"
        );
        let place = table.rows.find(&node).expect("the bound is known");
        let mut row = place.index as usize;
        let layer = place.layers.layer(budget as usize);
        let mut layer = layer.expect("the bound is known");
        let mut demand = demand.max(0) as usize;
        let complete = plan.cells.complete();
        let cell = |layer, row, demand| {
            let cell = table.cell(layer, row, demand);
            cell.expect("the table has every demand that the walk reads")
        };
        let mut walk = Vec::new();
        loop {
            let best = cell(layer, row, demand);
            if plan.complete == Complete::Whenever && best == complete {
                return Ok(Walk(walk));
            }
            let m = (plan.moves.with_edges(row))
                .find(|m| plan.value(cell, m, layer, demand) == best)
                .expect("a move has the value of the cell");
            let (packed, edge) = match m {
                Outcomes::Single(outcome) => outcome,
                Outcomes::Worst([a, b]) => {
                    let value = plan.outcome_value(cell, a.0, layer, demand);
                    if value == best { a } else { b }
                }
            };
            walk.push(edge);
            layer -= usize::from(packed.cost);
            demand = demand.saturating_sub(packed.cover.into());
            row = packed.child.row() as usize;
            let next = cell(layer, row, demand);
            if plan.can_end(packed, layer, demand) && plan.cells.better(next, complete) == complete
            {
                return Ok(Walk(walk));
            }
        }
    }
}
