//! One table for walks through a graph. A cell has the best value of a walk that starts in a node,
//! can spend the cost of the layer, and must cover the columns that are left.
pub use crate::row::End;
use crate::{
    AtomicFlag,
    length_table::NodeId,
    memory::OutOfMemory,
    recurrence::FillError,
    row::{Rows, Source, Value},
    strip::Strip,
};
use bytemuck::{Zeroable, allocation::try_zeroed_vec};
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::VecDeque,
    num::{NonZeroU16, NonZeroUsize},
};

/// The fewest rows that a thread fills or stores. Every layer waits for all of its rows, so waking
/// threads for less would cost more than it saves.
const LEAST_ROWS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move<W> {
    pub child: NodeId,
    /// The columns that the move covers.
    pub gain: usize,
    /// The cost of the move.
    pub delay: NonZeroU16,
    /// The least cost that must be available for the move. It is at least `delay`.
    pub start: u16,
    pub end: End,
    pub weight: W,
}

impl<W> Move<W> {
    pub fn with_weight<X>(self, weight: X) -> Move<X> {
        let Self {
            child,
            gain,
            delay,
            start,
            end,
            weight: _,
        } = self;
        Move {
            child,
            gain,
            delay,
            start,
            end,
            weight,
        }
    }
}

pub type MoveOf<R> = Move<<<R as Rules>::Value as Value>::Weight>;

/// What a table needs to know about a problem.
pub trait Rules: Sync {
    type Value: Value + Zeroable;

    /// The least value of a cell. It is the value if no walk covers the columns.
    const LEAST: Self::Value;
    /// At least the value of every walk.
    const MOST: Self::Value;

    /// The value at the end of a walk that leaves `left` of the cost unspent, or `None` if a walk
    /// cannot end there.
    fn end(&self, left: usize) -> Option<Self::Value>;

    fn moves(&self, node: NodeId) -> impl Iterator<Item = MoveOf<Self>>;

    /// The moves with two outcomes. Each has the worse value of the two.
    fn pairs(&self, _node: NodeId) -> impl Iterator<Item = [MoveOf<Self>; 2]> {
        std::iter::empty()
    }
}

/// The stored row of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    index: usize,
    /// The highest layer that has the row.
    last: usize,
}

/// The cells that a table needs. Every move from one of them must lead to another one, to fewer
/// columns than the layer has, or to more columns than can be covered.
#[derive(Clone, Debug)]
pub struct Needed {
    /// The columns of each layer. The first column never decreases from one layer to the next.
    pub strips: Vec<Strip>,
    /// The highest layer of each node.
    pub last: Vec<usize>,
}

impl Needed {
    pub fn everything(nodes: usize, width: usize, layers: usize) -> Self {
        Self {
            strips: vec![Strip::first(width); layers],
            last: vec![layers - 1; nodes],
        }
    }
}

/// The place of a layer in its group.
#[derive(Clone, Copy, Debug)]
struct Layer {
    /// The columns that are needed.
    needed: Strip,
    group: usize,
    /// The columns of the group.
    stored: Strip,
}

/// Layers that share cells.
#[derive(Clone, Copy, Debug)]
struct Group {
    columns: Strip,
    rows: usize,
}

/// How the cells of a table are stored.
#[derive(Clone, Debug)]
pub struct Layout {
    layers: Vec<Layer>,
    /// The nodes whose moves fill a row. A layer is filled in this order.
    owners: Vec<NodeId>,
    /// The position in `owners` of the node whose row each node reads.
    filled: Vec<usize>,
    /// The stored row that each node reads.
    rows: Vec<Row>,
    /// The position in `owners` of each stored row, from the highest last layer to the lowest.
    stored: Vec<usize>,
    /// The number of layers that share cells. Each cell has the best of their values. Layer 0 shares
    /// with no other layer.
    shared: NonZeroUsize,
    groups: Vec<Group>,
}

impl Layout {
    /// Every node reads the row that is filled for `owner(node)`. Its values must be upper bounds
    /// for the node. `owner` must return itself for the nodes that it returns.
    pub fn new(needed: Needed, owner: impl Fn(NodeId) -> NodeId) -> Self {
        let Needed { strips, mut last } = needed;
        let mut owners = Vec::new();
        let mut position = vec![usize::MAX; last.len()];
        for node in 0..last.len() {
            let NodeId(owned) = owner(NodeId(node));
            last[owned] = last[owned].max(last[node]);
            if owned == node {
                position[node] = owners.len();
                owners.push(NodeId(node));
            }
        }
        let filled: Vec<_> = (0..last.len())
            .map(|node| position[owner(NodeId(node)).0])
            .collect();
        let last_of = |position: usize| last[owners[position].0];
        let mut stored: Vec<_> = (0..owners.len()).collect();
        stored.sort_by_key(|&position| Reverse(last_of(position)));
        let mut index = vec![0; owners.len()];
        for (row, &position) in stored.iter().enumerate() {
            index[position] = row;
        }
        let rows = filled.iter().map(|&position| Row {
            index: index[position],
            last: last_of(position),
        });
        // Every layer is a group until `share` changes that.
        let layers = strips.into_iter().enumerate().map(|(group, needed)| Layer {
            needed,
            group,
            stored: needed,
        });
        let mut layout = Self {
            rows: rows.collect(),
            layers: layers.collect(),
            owners,
            filled,
            stored,
            shared: NonZeroUsize::MIN,
            groups: Vec::new(),
        };
        layout.share(NonZeroUsize::MIN);
        layout
    }

    /// The number of layers of each group that shares cells.
    pub fn shared(&self) -> NonZeroUsize {
        self.shared
    }

    /// Let groups of `layers` layers share cells.
    pub fn share(&mut self, layers: NonZeroUsize) {
        self.shared = layers;
        self.groups.clear();
        for t in 0..self.layers.len() {
            let Layer { needed, .. } = self.layers[t];
            let group = t.div_ceil(layers.get());
            self.layers[t].group = group;
            if group == self.groups.len() {
                // The first layer of a group has the most rows.
                self.groups.push(Group {
                    columns: needed,
                    rows: self.live(t),
                });
            } else {
                let Group { columns, .. } = &mut self.groups[group];
                *columns = columns.union(needed);
            }
        }
        for layer in &mut self.layers {
            layer.stored = self.groups[layer.group].columns;
        }
    }

    /// The number of rows that layer `t` needs. They are the first ones of `stored`.
    fn live(&self, t: usize) -> usize {
        let last = |&position: &usize| self.rows[self.owners[position].0].last;
        self.stored.partition_point(|position| last(position) >= t)
    }

    /// The number of layers.
    pub fn layers(&self) -> usize {
        self.layers.len()
    }

    /// The columns that layer `t` needs.
    pub fn needed(&self, t: usize) -> Strip {
        self.layers[t].needed
    }

    #[inline]
    pub fn row(&self, NodeId(node): NodeId) -> Row {
        self.rows[node]
    }

    /// The number of cells that are filled in layer `t`.
    pub fn filled_cells(&self, t: usize) -> usize {
        self.owners.len() * self.layers[t].needed.width()
    }

    /// The number of stored cells of all layers, or `usize::MAX` if it is larger.
    pub fn cells(&self) -> usize {
        let groups = self.groups.iter();
        let cells = groups.map(|group| group.columns.width().saturating_mul(group.rows));
        cells.fold(0, usize::saturating_add)
    }

    /// The number of cells of a buffer that holds layer `t` and then every `count`th layer after it.
    fn buffer_cells(&self, t: usize, count: usize) -> usize {
        let layers = self.layers.iter().skip(t).step_by(count);
        let widest = layers.map(|layer| layer.needed.width()).max();
        self.owners.len().saturating_mul(widest.unwrap_or(0))
    }

    /// Whether the stored cells are those of each layer, in the order in which they are filled.
    fn stores_layers(&self) -> bool {
        self.shared == NonZeroUsize::MIN && self.stored.is_sorted()
    }
}

/// What a table has at a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell<V> {
    Value(V),
    /// The layout leaves this cell out, because no walk from the root needs it.
    Unneeded,
}

/// The cells of a node in one layer.
#[derive(Clone, Copy, Debug)]
pub struct Cells<'a, V> {
    /// The first column that the layer needs.
    first: usize,
    /// The columns that the layer needs.
    cells: &'a [V],
    /// The value if no walk covers the columns.
    least: V,
}

impl<V: Copy> Cells<'_, V> {
    #[inline]
    pub fn at(&self, column: usize) -> Cell<V> {
        match column.checked_sub(self.first) {
            Some(i) => Cell::Value(self.cells.get(i).copied().unwrap_or(self.least)),
            None => Cell::Unneeded,
        }
    }
}

/// A move in the order of `Rules::moves`, or an outcome in the order of `Rules::pairs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Move(usize),
    Pair(usize, usize),
}

/// One move of a walk, and the node before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub node: NodeId,
    pub choice: Choice,
}

/// The filled layers of a table.
pub struct Values<V> {
    layout: Layout,
    /// The cells of each group.
    groups: Vec<Vec<V>>,
    /// The number of layers that are filled.
    count: usize,
    /// `Rules::LEAST`.
    least: V,
}

impl<V: Value> Values<V> {
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The number of layers that are filled.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The memory of the cells.
    pub fn bytes(&self) -> usize {
        self.groups.iter().map(Vec::len).sum::<usize>() * size_of::<V>()
    }

    /// Upper bounds for the values of the walks from `row` that can spend `t`. They are exact for the
    /// cells that a walk from the root needs, if no nodes and no layers share cells. Return `None` if
    /// the layout does not need the row in this layer.
    ///
    /// # Panics
    ///
    /// Panics if the layer is not filled.
    #[inline]
    pub fn cells(&self, t: usize, row: Row) -> Option<Cells<'_, V>> {
        if t > row.last {
            return None;
        }
        let Layer {
            needed,
            group,
            stored,
        } = self.layout.layers[t];
        let first = row.index * stored.width() + needed.lo() - stored.lo();
        Some(Cells {
            first: needed.lo(),
            cells: &self.groups[group][first..][..needed.width()],
            least: self.least,
        })
    }

    /// The cell of `node` in layer `t`. See `cells`.
    #[inline]
    pub fn read(&self, t: usize, node: NodeId, column: usize) -> Cell<V> {
        let cells = self.cells(t, self.layout.row(node));
        cells.map_or(Cell::Unneeded, |cells| cells.at(column))
    }
}

/// Fills the layers from the rules of a problem.
pub struct Table<R: Rules> {
    rules: R,
    values: Values<R::Value>,
    /// Whether `values` does not have the cells of each layer in the order of `Layout::owners`.
    keeps_recent: bool,
    /// The last layers in the order of `Layout::owners`, the newest one first. Empty if
    /// `keeps_recent` is false or the table is complete.
    recent: VecDeque<Vec<R::Value>>,
    /// The memory of a layer that `recent` no longer needs. The next layer uses it.
    spare: Vec<R::Value>,
    /// The number of earlier layers that a layer can read.
    longest_delay: NonZeroUsize,
}

/// The layers before layer `t`.
struct Earlier<'a, V> {
    t: usize,
    /// `Layout::filled`.
    filled: &'a [usize],
    /// The newest one first.
    layers: Vec<Rows<'a, V>>,
}

impl<V: Value> Earlier<'_, V> {
    /// The values that `m` gives to layer `t`, or `None` if it needs more.
    #[inline(always)]
    fn read(&self, m: Move<V::Weight>) -> Option<Source<'_, V>> {
        if usize::from(m.start) > self.t {
            return None;
        }
        let rows = &self.layers[usize::from(m.delay.get()) - 1];
        Some(rows.source(self.filled[m.child.0], m.gain, m.weight, m.end))
    }
}

impl<R: Rules> Table<R> {
    pub fn new(rules: R, layout: Layout) -> Self {
        let delays = layout.owners.iter().flat_map(|&node| {
            let pairs = rules.pairs(node).flatten();
            rules.moves(node).chain(pairs).map(|m| m.delay)
        });
        let longest_delay = delays.max().unwrap_or(NonZeroU16::MIN).into();
        Self {
            rules,
            keeps_recent: !layout.stores_layers(),
            values: Values {
                layout,
                groups: Vec::new(),
                count: 0,
                least: R::LEAST,
            },
            recent: VecDeque::new(),
            spare: Vec::new(),
            longest_delay,
        }
    }

    /// Let groups of `layers` layers share cells. This frees all layers.
    pub fn share(&mut self, layers: NonZeroUsize) {
        self.clear();
        self.values.layout.share(layers);
        self.keeps_recent = !self.values.layout.stores_layers();
    }

    /// Free all layers.
    pub fn clear(&mut self) {
        self.values.groups = Vec::new();
        self.values.count = 0;
        self.free_recent();
    }

    fn free_recent(&mut self) {
        self.recent = VecDeque::new();
        self.spare = Vec::new();
    }

    pub fn longest_delay(&self) -> NonZeroUsize {
        self.longest_delay
    }

    /// The memory that filling all layers needs, or `usize::MAX` if it is larger.
    pub fn bytes(&self) -> usize {
        let layout = &self.values.layout;
        let buffers = if self.keeps_recent {
            self.longest_delay.get() + 1
        } else {
            0
        };
        let buffers = (0..buffers).map(|t| layout.buffer_cells(t, buffers));
        let cells = buffers.fold(layout.cells(), usize::saturating_add);
        cells.saturating_mul(size_of::<R::Value>())
    }

    /// The cells of each row times its moves, added up over all layers. Filling all layers updates a
    /// cell at most once for each move.
    pub fn work(&self) -> u64 {
        let layout = &self.values.layout;
        let mut sum = 0;
        let widths = layout.layers.iter().map(|layer| {
            sum += layer.needed.width() as u64;
            sum
        });
        // The cells of a row in all layers up to each one.
        let cells: Vec<_> = widths.collect();
        let rows = layout.owners.iter().map(|&node| {
            let moves = self.rules.moves(node).count() + 2 * self.rules.pairs(node).count();
            moves as u64 * cells[layout.rows[node.0].last]
        });
        rows.sum()
    }

    /// Fill the layers up to `end`. After an error, the table still has the layers that were
    /// finished, and another call continues with the next one.
    ///
    /// # Panics
    ///
    /// Panics if the layout does not have layer `end`.
    pub fn extend(&mut self, end: usize, stop: &AtomicFlag) -> Result<(), FillError> {
        while self.values.count <= end {
            if stop.is_set() {
                return Err(FillError::Interrupted);
            }
            let layer = self.next_layer()?;
            let layer = self.fill_layer(self.values.count, layer);
            self.store(layer)?;
            self.values.count += 1;
        }
        if self.values.count == self.values.layout.layers.len() {
            self.free_recent();
        }
        Ok(())
    }

    /// The memory for the next layer. The values of its cells are not specified.
    fn next_layer(&mut self) -> Result<Vec<R::Value>, OutOfMemory> {
        let Values {
            layout, count: t, ..
        } = &self.values;
        let t = *t;
        let width = layout.layers[t].needed.width();
        if !self.keeps_recent {
            // The rows that the layer needs come first.
            let size = layout.groups[t]
                .rows
                .checked_mul(width)
                .ok_or(OutOfMemory)?;
            // Native programs get zeroed memory from the operating system. Writing the initial
            // values of all rows here would move the first rows out of the cache before they are
            // filled.
            return try_zeroed_vec(size).map_err(|()| OutOfMemory);
        }
        let mut layer = std::mem::take(&mut self.spare);
        if layer.capacity() == 0 {
            layer.try_reserve_exact(layout.buffer_cells(t, self.longest_delay.get() + 1))?;
        }
        layer.resize(layout.owners.len() * width, R::LEAST);
        Ok(layer)
    }

    fn fill_layer(&self, t: usize, mut layer: Vec<R::Value>) -> Vec<R::Value> {
        let layout = &self.values.layout;
        let to = layout.layers[t].needed;
        let layers = (0..t).rev().take(self.longest_delay.get()).enumerate();
        let layers = layers.map(|(i, t)| {
            let cells = self.recent.get(i).unwrap_or_else(|| &self.values.groups[t]);
            Rows::new(
                cells,
                layout.layers[t].needed,
                to,
                self.rules.end(t),
                R::MOST,
            )
        });
        let earlier = Earlier {
            t,
            filled: &layout.filled,
            layers: layers.collect(),
        };
        (layer.par_chunks_mut(to.width()).zip(&layout.owners))
            .with_min_len(LEAST_ROWS)
            // No move from a needed cell leads to the rows that are left out.
            .filter(|(_, node)| t <= layout.rows[node.0].last)
            .for_each(|(cells, &node)| {
                cells.fill(R::LEAST);
                // With a `for` loop, the compiler does not inline `moves`.
                let moves = self.rules.moves(node);
                moves.for_each(|m| {
                    if let Some(source) = earlier.read(m) {
                        source.relax(cells);
                    }
                });
                for [a, b] in self.rules.pairs(node) {
                    if let (Some(a), Some(b)) = (earlier.read(a), earlier.read(b)) {
                        a.relax_worse(b, cells);
                    }
                }
            });
        layer
    }

    fn store(&mut self, layer: Vec<R::Value>) -> Result<(), OutOfMemory> {
        let Values {
            layout,
            groups,
            count: t,
            ..
        } = &mut self.values;
        let t = *t;
        if !self.keeps_recent {
            groups.try_reserve(1)?;
            groups.push(layer);
            return Ok(());
        }
        let Layer {
            needed: from,
            group,
            stored: strip,
        } = layout.layers[t];
        if group == groups.len() {
            let size = layout.groups[group]
                .rows
                .checked_mul(strip.width())
                .ok_or(OutOfMemory)?;
            let mut cells = Vec::new();
            cells.try_reserve_exact(size)?;
            // Use all threads, because this is the first write to the memory.
            cells.par_extend(rayon::iter::repeat_n(R::LEAST, size));
            groups.try_reserve(1)?;
            groups.push(cells);
        }
        (groups[group].par_chunks_exact_mut(strip.width()))
            .zip(&layout.stored[..layout.live(t)])
            .with_min_len(LEAST_ROWS)
            .for_each(|(cells, &position)| {
                let cells = &mut cells[from.lo() - strip.lo()..][..from.width()];
                let values = &layer[position * from.width()..][..from.width()];
                for (cell, &value) in cells.iter_mut().zip(values) {
                    *cell += value;
                }
            });
        self.recent.push_front(layer);
        if self.recent.len() > self.longest_delay.get() {
            self.spare = self.recent.pop_back().unwrap_or_default();
        }
        Ok(())
    }

    /// Free the layers above `end`. `extend` fills them again.
    pub fn shorten_to(&mut self, end: usize) {
        let Values {
            layout,
            groups,
            count,
            ..
        } = &mut self.values;
        if end + 1 >= *count {
            return;
        }
        groups.truncate(layout.layers[end].group + 1);
        *count = if !self.keeps_recent {
            end + 1
        } else {
            // The cells of a group do not tell the values of each of its layers, so filling begins
            // with layer 0 again.
            0
        };
        self.recent.clear();
    }

    pub fn rules(&self) -> &R {
        &self.rules
    }

    pub fn values(&self) -> &Values<R::Value> {
        &self.values
    }

    /// Keep only what is needed to read the cells.
    pub fn into_values(self) -> Values<R::Value> {
        self.values
    }

    /// The value of a walk that begins with `m`, and whether it ends there.
    fn value(&self, t: usize, m: MoveOf<R>, column: usize) -> Option<(R::Value, bool)> {
        if t < m.start.into() {
            return None;
        }
        let layer = t - usize::from(m.delay.get());
        let next = match self
            .values
            .read(layer, m.child, column.saturating_sub(m.gain))
        {
            Cell::Value(value) => Some(value),
            Cell::Unneeded => None,
        };
        let end = if m.end == End::Allowed && m.gain >= column {
            self.rules.end(layer)
        } else {
            None
        };
        let best = match (next, end) {
            (Some(mut best), Some(end)) => {
                best += end;
                best
            }
            (next, end) => next.or(end)?,
        };
        Some((best * m.weight, end == Some(best)))
    }

    /// A walk from `node` with the value of its cell. If a row is shared, the walk is one of the node
    /// that owns it. At a tie, prefer the first move, and moves over pairs.
    ///
    /// # Panics
    ///
    /// Panics if no walk covers the columns, or if layers share cells.
    pub fn best_walk(&self, mut t: usize, mut node: NodeId, mut column: usize) -> Vec<Step> {
        let layout = &self.values.layout;
        assert!(layout.shared == NonZeroUsize::MIN);
        let mut walk = Vec::new();
        loop {
            node = layout.owners[layout.filled[node.0]];
            let Cell::Value(best) = self.values.read(t, node, column) else {
                panic!("the table does not have layer {t} column {column}");
            };
            let moves = (self.rules.moves(node).enumerate())
                .map(|(i, m)| (Choice::Move(i), m, self.value(t, m, column)));
            let pairs = (self.rules.pairs(node).enumerate()).filter_map(|(i, pair)| {
                let [a, b] = pair.map(|m| self.value(t, m, column));
                let outcome = usize::from(a?.0.worse(b?.0) != a?.0);
                Some((Choice::Pair(i, outcome), pair[outcome], [a, b][outcome]))
            });
            let (choice, m, ends) = moves
                .chain(pairs)
                .find_map(|(choice, m, value)| match value {
                    Some((value, ends)) if value == best => Some((choice, m, ends)),
                    _ => None,
                })
                .expect("a move has the value of the cell");
            walk.push(Step { node, choice });
            if ends {
                return walk;
            }
            t -= usize::from(m.delay.get());
            node = m.child;
            column = column.saturating_sub(m.gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach::{self, Merged, Reach};
    use rand::{Rng, SeedableRng, rngs::StdRng};
    use std::collections::HashSet;
    use tropical_algebra::MaxPlus;

    type Value = MaxPlus<i32>;

    /// A lower value means that no walk covers the columns.
    const NONE: i32 = -500_000;

    /// Pack a bag with the most worth: the items can weigh at most `t`, and must have at least `c`
    /// pieces. After each item, only some items can follow.
    #[derive(Clone)]
    struct Bag {
        items: Vec<Vec<Move<Value>>>,
        pairs: Vec<Vec<[Move<Value>; 2]>>,
    }

    impl Rules for Bag {
        type Value = Value;
        const LEAST: Value = MaxPlus(-1_000_000);
        const MOST: Value = MaxPlus(1_000_000);

        fn end(&self, _: usize) -> Option<Value> {
            Some(MaxPlus(0))
        }

        fn moves(&self, NodeId(node): NodeId) -> impl Iterator<Item = Move<Value>> {
            self.items[node].iter().copied()
        }

        fn pairs(&self, NodeId(node): NodeId) -> impl Iterator<Item = [Move<Value>; 2]> {
            self.pairs[node].iter().copied()
        }
    }

    impl Bag {
        fn all(&self, node: usize) -> impl Iterator<Item = Move<Value>> {
            let pairs = self.pairs[node].iter().flatten();
            self.items[node].iter().chain(pairs).copied()
        }

        fn random(rng: &mut StdRng, nodes: usize) -> Self {
            let mut items = || {
                let gain = rng.random_range(0..12);
                let delay = rng.random_range(1..6);
                Move {
                    child: NodeId(rng.random_range(0..nodes)),
                    gain,
                    delay: NonZeroU16::new(delay).unwrap(),
                    start: delay + rng.random_range(0..3),
                    end: if rng.random_bool(0.7) {
                        End::Allowed
                    } else {
                        End::Forbidden
                    },
                    weight: MaxPlus(rng.random_range(-5..20)),
                }
            };
            Self {
                items: (0..nodes)
                    .map(|_| (0..3).map(|_| items()).collect())
                    .collect(),
                pairs: (0..nodes)
                    .map(|_| {
                        let [a, b] = [items(), items()];
                        vec![[
                            a,
                            Move {
                                delay: a.delay,
                                start: a.start,
                                ..b
                            },
                        ]]
                    })
                    .collect(),
            }
        }

        /// The value of `walk`, which must be possible and cover `c` columns.
        fn follow(&self, walk: &[Step], mut t: usize, mut node: usize, mut c: usize) -> i32 {
            let mut value = 0;
            for (i, step) in walk.iter().enumerate() {
                assert_eq!(step.node, NodeId(node));
                let m = match step.choice {
                    Choice::Move(i) => self.items[node][i],
                    Choice::Pair(i, outcome) => self.pairs[node][i][outcome],
                };
                assert!(usize::from(m.start) <= t);
                assert!(i + 1 < walk.len() || m.end == End::Allowed);
                t -= usize::from(m.delay.get());
                node = m.child.0;
                c = c.saturating_sub(m.gain);
                value += m.weight.0;
            }
            assert_eq!(c, 0);
            value
        }

        /// The definition of a cell, without a table.
        fn best(&self, memo: &mut Vec<Option<i32>>, t: usize, node: usize, c: usize) -> i32 {
            let at = (t * self.items.len() + node) * 64 + c;
            if let Some(best) = memo[at] {
                return best;
            }
            let mut value = |m: Move<Value>| {
                let left = t - usize::from(m.delay.get());
                let end = if m.end == End::Allowed && m.gain >= c {
                    0
                } else {
                    Self::LEAST.0
                };
                self.best(memo, left, m.child.0, c.saturating_sub(m.gain))
                    .max(end)
                    + m.weight.0
            };
            let mut best = Self::LEAST.0;
            for &m in self.items[node]
                .iter()
                .filter(|m| usize::from(m.start) <= t)
            {
                best = best.max(value(m));
            }
            for &[a, b] in self.pairs[node]
                .iter()
                .filter(|[a, _]| usize::from(a.start) <= t)
            {
                best = best.max(value(a).min(value(b)));
            }
            memo[at] = Some(best);
            best
        }

        /// The cells that a walk from node 0 with cost `h` and `target` columns can need.
        fn needed(&self, h: usize, target: usize) -> Option<Needed> {
            let rows = (0..self.items.len()).map(|node| {
                let moves = self.all(node).map(|m| reach::Move {
                    child: m.child,
                    gain: m.gain as u16,
                    delay: m.delay.get(),
                    start: m.start,
                });
                (NodeId(node), node, moves)
            });
            let merged = Merged::new(rows);
            let reach = Reach::new(&merged, h, usize::MAX, &AtomicFlag::new()).unwrap();
            let mut last = vec![None; self.items.len()];
            let mut todo = vec![(0, h)];
            while let Some((node, t)) = todo.pop() {
                if last[node].is_none_or(|last| last < t) {
                    last[node] = Some(t);
                    let moves = self.all(node).filter(|m| usize::from(m.start) <= t);
                    todo.extend(moves.map(|m| (m.child.0, t - usize::from(m.delay.get()))));
                }
            }
            let last = last.into_iter().map(|last| last.unwrap_or(0)).collect();
            Some(Needed {
                strips: reach.strips(target)?,
                last,
            })
        }
    }

    /// The cells that walks from node 0 with cost `h` and `target` columns reach.
    fn reached(bag: &Bag, h: usize, target: usize) -> HashSet<(usize, usize, usize)> {
        let mut reached = HashSet::from([(h, 0, target)]);
        let mut todo = vec![(h, 0, target)];
        while let Some((t, node, c)) = todo.pop() {
            for m in bag.all(node).filter(|m| usize::from(m.start) <= t) {
                let left = t - usize::from(m.delay.get());
                let next = (left, m.child.0, c.saturating_sub(m.gain));
                if reached.insert(next) {
                    todo.push(next);
                }
            }
        }
        reached
    }

    #[test]
    fn one_table_serves_every_layout() {
        const H: usize = 30;
        const TARGET: usize = 40;
        let never = AtomicFlag::new();
        let mut rng = StdRng::seed_from_u64(0);
        let (mut left_out, mut above, mut walks) = (0, 0, 0);
        for _ in 0..40 {
            let bag = Bag::random(&mut rng, 6);
            let reached = reached(&bag, H, TARGET);
            let mut memo = vec![None; (H + 1) * 6 * 64];
            let everything = Needed::everything(6, TARGET + 1, H + 1);
            let mut layouts = vec![(Layout::new(everything, |node| node), 1)];
            if let Some(needed) = bag.needed(H, TARGET) {
                layouts.extend((1..=4).map(|n| (Layout::new(needed.clone(), |node| node), n)));
            }
            for (layout, shared) in layouts {
                let exact = shared == 1;
                let mut table = Table::new(bag.clone(), layout);
                table.share(shared.try_into().unwrap());
                let bytes = table.bytes();
                // Filling in parts, and filling again after layers were freed, gives the same cells.
                for end in [3, 11, H] {
                    table.extend(end, &never).unwrap();
                }
                assert!(table.values().bytes() <= bytes);
                let once = table.values.groups.clone();
                table.shorten_to(7);
                table.extend(H, &never).unwrap();
                assert!(table.values.groups == once);
                let cells: usize = table.values.groups.iter().map(Vec::len).sum();
                assert_eq!(cells, table.values().layout().cells());
                for (t, node) in (0..=H).flat_map(|t| (0..6).map(move |node| (t, node))) {
                    for c in 0..=TARGET {
                        let best = bag.best(&mut memo, t, node, c).max(NONE);
                        let is_reached = reached.contains(&(t, node, c));
                        match table.values().read(t, NodeId(node), c) {
                            Cell::Value(MaxPlus(value)) => {
                                let value = value.max(NONE);
                                assert!(value >= best);
                                assert!(value == best || !(exact && is_reached));
                                above += usize::from(is_reached && value > best);
                                if exact && is_reached && best > NONE {
                                    let walk = table.best_walk(t, NodeId(node), c);
                                    assert_eq!(bag.follow(&walk, t, node, c), best);
                                    walks += 1;
                                }
                            }
                            Cell::Unneeded => {
                                assert!(!is_reached);
                                left_out += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(left_out > 0 && above > 0 && walks > 0);
    }

    #[test]
    fn nodes_with_the_same_moves_can_share_a_row() {
        const H: usize = 20;
        let never = AtomicFlag::new();
        let mut rng = StdRng::seed_from_u64(1);
        let mut bag = Bag::random(&mut rng, 6);
        bag.items[4] = bag.items[2].clone();
        bag.pairs[4] = bag.pairs[2].clone();
        let owner = |NodeId(node)| NodeId(if node == 4 { 2 } else { node });
        let everything = Needed::everything(6, 20, H + 1);
        let table = |owner: &dyn Fn(NodeId) -> NodeId| {
            let layout = Layout::new(everything.clone(), owner);
            let mut table = Table::new(bag.clone(), layout);
            table.extend(H, &never).unwrap();
            table
        };
        let (full, shared) = (table(&|node| node), table(&owner));
        assert_eq!(shared.values().bytes() * 6, full.values().bytes() * 5);
        assert!(shared.recent.is_empty());
        for (t, node) in (0..=H).flat_map(|t| (0..6).map(move |node| (t, NodeId(node)))) {
            for c in 0..20 {
                assert_eq!(
                    shared.values().read(t, node, c),
                    full.values().read(t, node, c)
                );
            }
        }
    }
}
