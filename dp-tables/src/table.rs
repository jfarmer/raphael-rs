//! One table for walks through a graph. A cell has the best value of a walk that starts in a node,
//! can spend the cost of the layer, and must cover the columns that are left.
use crate::{
    AtomicFlag, NodeId,
    memory::{MemoryBudget, OutOfMemory, vec_bytes},
    reach::{Merged, Reach, ReachError},
    row::{Rows, Source, Value},
    strip::Strip,
};
use bytemuck::{Zeroable, allocation::try_zeroed_vec};
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::VecDeque,
    hash::Hash,
    num::{NonZeroU16, NonZeroUsize},
};

/// The fewest cells that a thread fills or stores. Every layer waits for all of its rows, so waking
/// threads for less would cost more than it saves.
const LEAST_CELLS: usize = 1024;

/// Whether a walk can end with a move. It ends only if the move covers all columns that are left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum End {
    Allowed,
    Forbidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move<W> {
    pub child: NodeId,
    /// The columns that the move covers.
    pub gain: u16,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillError {
    Interrupted,
    OutOfMemory,
}

impl From<OutOfMemory> for FillError {
    fn from(OutOfMemory: OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

/// What a table needs to know about a problem.
pub trait Rules: Sync {
    type Value: Value + Zeroable;

    /// Every cell begins with this value. If no walk covers the columns, the cell still gets this
    /// value joined with the weights of moves. The rules must be able to tell that from the value of
    /// a walk.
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

    /// The memory that the rules have allocated, without parts that they share.
    fn bytes(&self) -> usize;
}

/// What `Table::for_walks` needs to know about a node.
#[derive(Clone, Copy, Debug)]
pub struct Need<G> {
    /// The highest layer that needs the node.
    pub last: usize,
    /// The columns are computed with the moves of all nodes of a group in one row. That is faster,
    /// but if these moves cover different columns then the table gets more columns than it needs.
    pub group: G,
}

/// The stored row of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    index: usize,
    /// The highest layer that has the row.
    last: usize,
}

/// The place of a layer in its group.
#[derive(Clone, Copy, Debug)]
struct Layer {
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

impl Group {
    /// The number of cells, or `usize::MAX` if it is larger.
    fn cells(self) -> usize {
        self.columns.width().saturating_mul(self.rows)
    }
}

/// The memory of the cells of a layer in which all rows have these columns, or `usize::MAX` if it is
/// larger.
pub fn layer_bytes<V>(rows: usize, columns: Strip) -> usize {
    let cells = Group { columns, rows }.cells();
    cells.saturating_mul(size_of::<V>())
}

/// Which cells a table needs, and how they are stored.
#[derive(Clone, Debug)]
pub struct Layout {
    layers: Vec<Layer>,
    /// The stored row of each node.
    rows: Vec<Row>,
    /// The node of each stored row, in descending order of `Row::last`, so that the rows that a layer
    /// needs come first. Filling is faster in the order of the nodes.
    stored: Vec<NodeId>,
    /// The number of layers that share cells. Each cell has the best of their values. Layer 0 shares
    /// with no other layer.
    shared: NonZeroUsize,
    groups: Vec<Group>,
}

impl Layout {
    /// Layer `t` needs the columns `strips[t]`, and node `n` is needed in the layers up to
    /// `last[n]`. Every move from one of these cells must lead to another one, to fewer columns than
    /// the layer has, or to more columns than can be covered.
    ///
    /// # Panics
    ///
    /// Panics if a layer begins before the columns of an earlier one, or if a node is needed in a
    /// layer that does not exist.
    fn new(strips: Vec<Strip>, last: Vec<usize>) -> Self {
        let in_order = strips.is_sorted_by_key(|strip| strip.lo());
        assert!(in_order, "a layer begins before an earlier one");
        let exist = last.iter().all(|&last| last < strips.len());
        assert!(exist, "a node needs a layer that does not exist");
        let mut stored: Vec<_> = (0..last.len()).map(NodeId).collect();
        stored.sort_by_key(|node| Reverse(last[node.0]));
        let mut rows: Vec<_> = last
            .into_iter()
            .map(|last| Row { index: 0, last })
            .collect();
        for (index, node) in stored.iter().enumerate() {
            rows[node.0].index = index;
        }
        // Every layer is a group until `share` changes that.
        let count = strips.len();
        let layers = strips.into_iter().enumerate().map(|(group, needed)| Layer {
            needed,
            group,
            stored: needed,
        });
        let mut layout = Self {
            rows,
            layers: layers.collect(),
            stored,
            shared: NonZeroUsize::MIN,
            groups: Vec::with_capacity(count),
        };
        layout.share(NonZeroUsize::MIN);
        layout
    }

    /// The same columns and nodes in every layer. The table has no walk that covers more columns.
    pub fn everything(nodes: usize, columns: Strip, layers: usize) -> Self {
        Self::new(vec![columns; layers], vec![layers - 1; nodes])
    }

    /// The number of layers of each group that shares cells.
    pub fn shared(&self) -> NonZeroUsize {
        self.shared
    }

    /// Let groups of `layers` layers share cells.
    fn share(&mut self, layers: NonZeroUsize) {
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
        self.stored
            .partition_point(|node| self.rows[node.0].last >= t)
    }

    /// The number of layers.
    pub fn layers(&self) -> usize {
        self.layers.len()
    }

    pub fn needed(&self, t: usize) -> Strip {
        self.layers[t].needed
    }

    #[inline]
    pub fn row(&self, NodeId(node): NodeId) -> Row {
        self.rows[node]
    }

    /// The number of cells that are filled in layer `t`.
    pub fn filled_cells(&self, t: usize) -> usize {
        self.live(t) * self.layers[t].needed.width()
    }

    /// The number of stored cells of all layers, or `usize::MAX` if it is larger.
    pub fn cells(&self) -> usize {
        let cells = self.groups.iter().map(|group| group.cells());
        cells.fold(0, usize::saturating_add)
    }

    /// The memory of the layout itself, without the cells.
    pub fn bytes(&self) -> usize {
        let Self {
            layers,
            rows,
            stored,
            shared: _,
            groups,
        } = self;
        vec_bytes(layers) + vec_bytes(rows) + vec_bytes(stored) + vec_bytes(groups)
    }

    /// The cells of each row in the first `count` layers times its moves, added up over all rows.
    /// Filling these layers updates a cell at most once for each move. Layer 0 has no updates,
    /// because every move costs something.
    pub fn work(&self, count: usize, moves: impl Fn(NodeId) -> usize) -> u64 {
        // The cells of a row in the layers before each one, without layer 0.
        let mut cells = vec![0, 0];
        for layer in self.layers[..count].iter().skip(1) {
            cells.push(cells[cells.len() - 1] + layer.needed.width() as u64);
        }
        let rows = self.rows.iter().enumerate();
        rows.map(|(node, row)| moves(NodeId(node)) as u64 * cells[count.min(row.last + 1)])
            .sum()
    }

    /// The number of cells of a buffer that holds `rows` rows of layer `t` and then of every
    /// `count`th layer after it.
    fn buffer_cells(&self, rows: usize, t: usize, count: usize) -> usize {
        let layers = self.layers.iter().skip(t).step_by(count);
        let widest = layers.map(|layer| layer.needed.width()).max();
        rows.saturating_mul(widest.unwrap_or(0))
    }

    /// Whether the stored cells are those of each layer, in the order in which they are filled.
    fn stores_layers(&self) -> bool {
        self.shared == NonZeroUsize::MIN && self.stored.is_sorted()
    }
}

/// The cells of a node in one layer.
#[derive(Clone, Copy, Debug)]
pub struct Cells<'a, V> {
    /// The first column that the layer needs.
    first: usize,
    /// The columns that the layer needs.
    cells: &'a [V],
    /// The value of the columns after `cells`, which no walk covers.
    least: V,
    /// The value of the columns that the layer leaves out.
    most: V,
}

impl<V: Copy> Cells<'_, V> {
    #[inline]
    pub fn at(&self, column: usize) -> V {
        column.checked_sub(self.first).map_or(self.most, |i| {
            self.cells.get(i).copied().unwrap_or(self.least)
        })
    }
}

/// The index of a move in `Rules::moves`, or that of a pair in `Rules::pairs` with its worse
/// outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Move(usize),
    Pair { pair: usize, outcome: usize },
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
    /// The cells of each group. Each group has its own allocation, so freeing the last ones does not
    /// move the others.
    groups: Vec<Vec<V>>,
    /// The number of layers that are filled.
    count: usize,
    /// `Rules::LEAST`.
    least: V,
    /// `Rules::MOST`.
    most: V,
}

impl<V: Value> Values<V> {
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// The memory of the cells that are filled and of the layout.
    pub fn bytes(&self) -> usize {
        let cells = self.groups.iter().map(vec_bytes).sum::<usize>();
        self.layout.bytes() + vec_bytes(&self.groups) + cells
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
        let Layer {
            needed,
            group,
            stored,
        } = self.layer(t, row)?;
        let first = row.index * stored.width() + needed.lo() - stored.lo();
        Some(Cells {
            first: needed.lo(),
            cells: &self.groups[group][first..][..needed.width()],
            least: self.least,
            most: self.most,
        })
    }

    /// Layer `t`, or `None` if it does not need `row`.
    #[inline]
    fn layer(&self, t: usize, row: Row) -> Option<Layer> {
        if t > row.last {
            return None;
        }
        assert!(t < self.count, "the layer is not filled");
        Some(self.layout.layers[t])
    }

    /// The value of `row` in layer `t` for `column`. See `cells`. This is `Rules::MOST` if the layout
    /// leaves the cell out, because no walk from the root needs it.
    #[inline]
    pub fn read(&self, t: usize, row: Row, column: usize) -> V {
        self.needed(t, row, column).unwrap_or(self.most)
    }

    /// The value of a cell, or `None` if the layout leaves it out.
    #[inline]
    fn needed(&self, t: usize, row: Row, column: usize) -> Option<V> {
        let Layer {
            needed,
            group,
            stored,
        } = self.layer(t, row)?;
        // Another layer of the group can store a value outside `needed` that is too low for this one.
        if column < needed.lo() {
            return None;
        }
        if column - needed.lo() >= needed.width() {
            return Some(self.least);
        }
        Some(self.groups[group][row.index * stored.width() + column - stored.lo()])
    }
}

impl<V: Value> Values<V> {
    /// Raise the cells of layer `t` to the values in `layer`, which has the rows of all nodes.
    fn raise(&mut self, t: usize, layer: &[V]) {
        let layout = &self.layout;
        let Layer {
            needed: from,
            group,
            stored: strip,
        } = layout.layers[t];
        (self.groups[group].par_chunks_exact_mut(strip.width()))
            .zip(&layout.stored[..layout.live(t)])
            .with_min_len(LEAST_CELLS.div_ceil(from.width()))
            .for_each(|(cells, &NodeId(node))| {
                let cells = &mut cells[from.lo() - strip.lo()..][..from.width()];
                let values = &layer[node * from.width()..][..from.width()];
                for (cell, &value) in cells.iter_mut().zip(values) {
                    *cell += value;
                }
            });
    }
}

/// Sort the nodes of a table so that the buffers for filling it take the least memory.
/// `longest_read` is the longest delay with which a move reads a node. Nodes for which this makes no
/// difference are in the order of `key`.
pub fn sort_nodes<N, K: Ord>(
    nodes: &mut [N],
    longest_read: impl Fn(&N) -> usize,
    key: impl Fn(&N) -> K,
) {
    let mut reads: Vec<_> = nodes.iter().map(&longest_read).collect();
    reads.sort_unstable_by_key(|&delay| Reverse(delay));
    let full = full_layers(&reads);
    // `Window` keeps the first rows of old layers.
    nodes.sort_unstable_by_key(|node| (longest_read(node) <= full, key(node)));
}

/// The number of earlier layers that should keep all rows while a table is filled, so that the
/// buffers take the least memory. The layers before them keep only the rows that a move with a
/// longer delay reads. `reads` has the longest delay with which a move reads each row, in descending
/// order.
fn full_layers(reads: &[usize]) -> usize {
    let longest = reads.first().copied().unwrap_or(0);
    let rows = |full: usize| {
        let read_later = reads.partition_point(|&delay| delay > full);
        // One more buffer has the layer that is being filled.
        reads.len() as u64 * (full as u64 + 1) + read_later as u64 * (longest - full) as u64
    };
    (0..=longest).min_by_key(|&full| rows(full)).unwrap_or(0)
}

/// Which rows of the earlier layers the fill keeps.
#[derive(Clone, Copy, Debug)]
struct Window {
    /// The number of earlier layers with all rows.
    full: usize,
    /// The number of layers before them that a move can read.
    old: usize,
    /// The number of rows of these old layers. Later rows are only read from the full layers.
    old_rows: usize,
}

impl Window {
    /// `reads` has the longest delay with which a move reads each row.
    fn new(mut reads: Vec<usize>) -> Self {
        // An old layer keeps all rows before the last one that is read.
        let mut longest = 0;
        for delay in reads.iter_mut().rev() {
            longest = longest.max(*delay);
            *delay = longest;
        }
        let full = full_layers(&reads);
        Self {
            full,
            old: longest - full,
            old_rows: reads.partition_point(|&delay| delay > full),
        }
    }

    /// The number of cells of each buffer for the full layers, and then of each one for the old
    /// layers.
    fn buffers(self, layout: &Layout) -> [impl Iterator<Item = usize>; 2] {
        // One more buffer has the layer that is being filled.
        let rings = [
            (layout.rows.len(), self.full + 1),
            (self.old_rows, self.old),
        ];
        rings.map(|(rows, count)| (0..count).map(move |t| layout.buffer_cells(rows, t, count)))
    }
}

/// Buffers that layers use in turn.
struct Ring<V> {
    /// The newest one first.
    layers: VecDeque<Vec<V>>,
    /// The memory for the next layers.
    free: VecDeque<Vec<V>>,
}

impl<V> Default for Ring<V> {
    fn default() -> Self {
        Self {
            layers: VecDeque::new(),
            free: VecDeque::new(),
        }
    }
}

impl<V> Ring<V> {
    fn bytes(&self) -> usize {
        self.layers.iter().chain(&self.free).map(vec_bytes).sum()
    }

    /// Allocate the buffers that are missing. `cells` has the number of cells of each buffer.
    fn reserve(&mut self, cells: impl Iterator<Item = usize>) -> Result<(), OutOfMemory> {
        for cells in cells.skip(self.layers.len() + self.free.len()) {
            let mut buffer = Vec::new();
            buffer.try_reserve_exact(cells)?;
            self.free.push_back(buffer);
        }
        Ok(())
    }
}

/// The last layers that were filled, as they are before layers share cells.
struct Recent<V> {
    /// These have all rows.
    full: Ring<V>,
    /// The layers before `full`, with the first rows.
    old: Ring<V>,
}

impl<V> Default for Recent<V> {
    fn default() -> Self {
        Self {
            full: Ring::default(),
            old: Ring::default(),
        }
    }
}

impl<V: Value> Recent<V> {
    fn bytes(&self) -> usize {
        self.full.bytes() + self.old.bytes()
    }

    /// The newest one first.
    fn layers(&self) -> impl Iterator<Item = &Vec<V>> {
        self.full.layers.iter().chain(&self.old.layers)
    }

    /// Add layer `t`, and drop what no later layer can read.
    fn push(&mut self, layer: Vec<V>, t: usize, window: Window, layout: &Layout) {
        let Self { full, old } = self;
        full.layers.push_front(layer);
        if full.layers.len() <= window.full {
            return;
        }
        let layer = full.layers.pop_back().expect("a layer was added");
        if old.layers.len() == window.old {
            old.free.extend(old.layers.pop_back());
        }
        if let Some(mut rows) = old.free.pop_front() {
            let width = layout.layers[t - window.full].needed.width();
            rows.clear();
            rows.par_extend(&layer[..window.old_rows * width]);
            old.layers.push_front(rows);
        }
        full.free.push_back(layer);
    }
}

/// Fills the layers from the rules of a problem.
pub struct Table<R: Rules> {
    rules: R,
    values: Values<R::Value>,
    /// What the next layers read. This is `None` if they can read `values`, which then has the cells
    /// of each layer in the order of the nodes. It is empty if the table is complete.
    recent: Option<Recent<R::Value>>,
    window: Window,
}

/// The layers before layer `t`.
struct Earlier<'a, V> {
    t: usize,
    /// The newest one first.
    layers: Vec<Rows<'a, V>>,
}

impl<V: Value> Earlier<'_, V> {
    /// The values that `m` gives to layer `t`, or `None` if it needs more.
    // As a call, this costs up to 20% more instructions in WebAssembly.
    #[inline(always)]
    fn read(&self, m: Move<V::Weight>) -> Option<Source<'_, V>> {
        if usize::from(m.start) > self.t {
            return None;
        }
        let rows = &self.layers[usize::from(m.delay.get()) - 1];
        Some(rows.source(m.child.0, m.gain, m.weight, m.end))
    }
}

impl<R: Rules> Table<R> {
    /// # Panics
    ///
    /// Panics if a move costs more than its `start`, or if a layer that needs a node reads a layer
    /// that does not need the child.
    pub fn new(rules: R, layout: Layout) -> Self {
        let mut reads = vec![0; layout.rows.len()];
        for (node, row) in layout.rows.iter().enumerate() {
            let node = NodeId(node);
            let pairs = rules.pairs(node).flatten();
            for m in rules.moves(node).chain(pairs) {
                let delay = usize::from(m.delay.get());
                assert!(m.start >= m.delay.get(), "a move costs more than its start");
                if usize::from(m.start) <= row.last {
                    let has_child = row.last - delay <= layout.rows[m.child.0].last;
                    assert!(has_child, "a layer does not need a row that a move reads");
                    let longest = &mut reads[m.child.0];
                    *longest = delay.max(*longest);
                }
            }
        }
        Self {
            rules,
            recent: Self::empty_recent(&layout),
            values: Values {
                layout,
                groups: Vec::new(),
                count: 0,
                least: R::LEAST,
                most: R::MOST,
            },
            window: Window::new(reads),
        }
    }

    /// A table with the cells that a walk from the root can need. The root is the only node with the
    /// highest layer, and the walk begins there with the cost of that layer and `target` columns.
    /// `needs` has every node. `memory` limits the values that are computed to find these cells.
    ///
    /// Return `None` if the moves of the groups show that no walk covers `target`. If they do not,
    /// the filled table can still show it.
    ///
    /// # Panics
    ///
    /// Panics if two nodes have the highest layer. See also `new`.
    pub fn for_walks<G: Eq + Hash>(
        rules: R,
        needs: &[Need<G>],
        target: usize,
        memory: MemoryBudget,
        stop: &AtomicFlag,
    ) -> Result<Option<Self>, ReachError> {
        let mut nodes: Vec<_> = (0..needs.len()).map(NodeId).collect();
        // `Merged::new` needs fewer rounds if most moves lead to later rows.
        nodes.sort_by_key(|node| Reverse(needs[node.0].last));
        let highest = needs[nodes[0].0].last;
        let is_only = nodes[1..].iter().all(|node| needs[node.0].last < highest);
        assert!(is_only, "two nodes have the highest layer");
        let merged = Merged::new(nodes.iter().map(|&node| {
            let pairs = rules.pairs(node).flatten();
            let moves = rules.moves(node).chain(pairs).map(Into::into);
            (node, &needs[node.0].group, moves)
        }));
        let reach = Reach::new(&merged, highest, memory, stop)?;
        let strips = reach.strips(target);
        let last = needs.iter().map(|need| need.last).collect();
        Ok(strips.map(|strips| Self::new(rules, Layout::new(strips, last))))
    }

    fn empty_recent(layout: &Layout) -> Option<Recent<R::Value>> {
        (!layout.stores_layers()).then(Recent::default)
    }

    /// Let groups of `layers` layers share cells. This frees all layers.
    pub fn share(&mut self, layers: NonZeroUsize) {
        self.values.layout.share(layers);
        self.clear();
    }

    fn clear(&mut self) {
        self.values.groups = Vec::new();
        self.values.count = 0;
        self.recent = Self::empty_recent(&self.values.layout);
    }

    /// The memory of the table now. This includes the rules.
    pub fn bytes(&self) -> usize {
        let recent = self.recent.as_ref().map_or(0, Recent::bytes);
        self.rules.bytes() + self.values.bytes() + recent
    }

    /// The cells that filling all layers needs in addition to the stored cells, or `usize::MAX` if
    /// the number is larger.
    fn buffer_cells(&self) -> usize {
        if self.recent.is_none() {
            return 0;
        }
        let buffers = self.window.buffers(&self.values.layout);
        (buffers.into_iter().flatten()).fold(0, usize::saturating_add)
    }

    /// The most memory that the table has while all layers are filled, or `usize::MAX` if it is
    /// larger.
    pub fn bytes_to_fill(&self) -> usize {
        let layout = &self.values.layout;
        let groups = layout.groups.len() * size_of::<Vec<R::Value>>();
        let cells = layout.cells().saturating_add(self.buffer_cells());
        let cells = cells.saturating_mul(size_of::<R::Value>());
        cells.saturating_add(self.rules.bytes() + layout.bytes() + groups)
    }

    /// `Layout::work` for the first `count` layers.
    pub fn work(&self, count: usize) -> u64 {
        self.values.layout.work(count, |node| {
            self.rules.moves(node).count() + 2 * self.rules.pairs(node).count()
        })
    }

    /// Fill all layers. After an error, the table that is returned has none.
    pub fn fill(mut self, stop: &AtomicFlag) -> Result<Values<R::Value>, (FillError, Box<Self>)> {
        match self.extend(self.values.layout.layers(), stop) {
            Ok(()) => Ok(self.values),
            Err(error) => {
                self.clear();
                Err((error, Box::new(self)))
            }
        }
    }

    /// Fill the first `count` layers. After an error, the table still has the layers that were
    /// finished, and another call continues with the next one.
    ///
    /// # Panics
    ///
    /// Panics if the table has fewer layers.
    pub fn extend(&mut self, count: usize, stop: &AtomicFlag) -> Result<(), FillError> {
        if count <= self.values.count {
            return Ok(());
        }
        let mut groups = self.reserve(count)?.into_iter();
        let mut next_group = || groups.next().expect("each new group has memory");
        for t in self.values.count..count {
            if stop.is_set() {
                return Err(FillError::Interrupted);
            }
            let layer = match &mut self.recent {
                Some(recent) => {
                    let layout = &self.values.layout;
                    let mut layer = recent.full.free.pop_front().expect("a buffer is free");
                    let size = layout.rows.len() * layout.layers[t].needed.width();
                    layer.resize(size, R::LEAST);
                    layer
                }
                None => {
                    let mut layer = next_group();
                    let group = self.values.layout.layers[t].group;
                    // This writes nothing if `reserve` returned zeroed memory.
                    let size = self.values.layout.groups[group].cells();
                    layer.resize(size, R::Value::zeroed());
                    layer
                }
            };
            let layer = self.fill_layer(t, layer);
            let values = &mut self.values;
            if let Some(recent) = &mut self.recent {
                let group = values.layout.layers[t].group;
                if group == values.groups.len() {
                    let mut cells = next_group();
                    let size = values.layout.groups[group].cells();
                    // Use all threads, because this is the first write to the memory.
                    cells.par_extend(rayon::iter::repeat_n(R::LEAST, size));
                    values.groups.push(cells);
                }
                values.raise(t, &layer);
                recent.push(layer, t, self.window, &values.layout);
            } else {
                values.groups.push(layer);
            }
            values.count += 1;
        }
        if count == self.values.layout.layers.len() {
            self.recent = Self::empty_recent(&self.values.layout);
        }
        Ok(())
    }

    /// The memory for the new groups of the first `count` layers. All memory is allocated before a
    /// layer is filled, so that a table for which there is no memory fails at once.
    fn reserve(&mut self, count: usize) -> Result<Vec<Vec<R::Value>>, OutOfMemory> {
        let Values { layout, groups, .. } = &mut self.values;
        if let Some(Recent { full, old }) = &mut self.recent {
            let [full_cells, old_cells] = self.window.buffers(layout);
            full.reserve(full_cells)?;
            old.reserve(old_cells)?;
        }
        let last = layout.layers[count - 1].group;
        let new = &layout.groups[groups.len()..=last];
        groups.try_reserve_exact(new.len())?;
        let cells = new.iter().map(|group| {
            // Native programs get zeroed memory from the operating system. In WebAssembly the
            // allocator writes the zeros. Writing all layers here would move the first ones out of
            // the cache before they are filled.
            if self.recent.is_none() && cfg!(not(target_family = "wasm")) {
                return try_zeroed_vec(group.cells()).map_err(|()| OutOfMemory);
            }
            let mut cells = Vec::new();
            cells.try_reserve_exact(group.cells())?;
            Ok(cells)
        });
        cells.collect()
    }

    fn fill_layer(&self, t: usize, mut layer: Vec<R::Value>) -> Vec<R::Value> {
        let layout = &self.values.layout;
        let to = layout.layers[t].needed;
        let cells: Vec<_> = match &self.recent {
            Some(recent) => recent.layers().collect(),
            None => (self.values.groups.iter().rev())
                .take(self.window.full + self.window.old)
                .collect(),
        };
        let layers = (0..t).rev().zip(cells).map(|(t, cells)| {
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
            layers: layers.collect(),
        };
        (layer
            .par_chunks_mut(to.width())
            .zip(&layout.rows)
            .enumerate())
        .with_min_len(LEAST_CELLS.div_ceil(to.width()))
        // No move from a needed cell leads to the rows that are left out.
        .filter(|(_, (_, row))| t <= row.last)
        .for_each(|(node, (cells, _))| {
            let node = NodeId(node);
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

    /// Free all but the first `count` layers. `extend` fills them again. It begins with layer 0 again
    /// if the layers were filled in buffers, because those are gone.
    pub fn shorten_to(&mut self, count: usize) {
        if count >= self.values.count {
            return;
        }
        if self.recent.is_some() {
            return self.clear();
        }
        self.values.groups.truncate(count);
        self.values.count = count;
    }

    pub fn rules(&self) -> &R {
        &self.rules
    }

    pub fn values(&self) -> &Values<R::Value> {
        &self.values
    }

    /// The value of a walk that begins with `m`, and whether it ends there.
    fn value(&self, t: usize, m: MoveOf<R>, column: usize) -> Option<(R::Value, bool)> {
        if t < m.start.into() {
            return None;
        }
        let layer = t - usize::from(m.delay.get());
        let next = self.values.needed(
            layer,
            self.values.layout.row(m.child),
            column.saturating_sub(m.gain.into()),
        );
        let end = if m.end == End::Allowed && usize::from(m.gain) >= column {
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

    /// A walk from `row` with the value of its cell. At a tie, prefer the first move, and moves over
    /// pairs.
    ///
    /// # Panics
    ///
    /// Panics if no walk covers the columns, or if layers share cells.
    pub fn best_walk(&self, mut t: usize, row: Row, mut column: usize) -> Vec<Step> {
        let layout = &self.values.layout;
        assert!(layout.shared == NonZeroUsize::MIN);
        let mut node = layout.stored[row.index];
        let mut walk = Vec::new();
        loop {
            let Some(best) = self.values.needed(t, layout.row(node), column) else {
                panic!("the table does not have layer {t} column {column}");
            };
            let moves = (self.rules.moves(node).enumerate())
                .map(|(i, m)| (Choice::Move(i), m, self.value(t, m, column)));
            let pairs = (self.rules.pairs(node).enumerate()).filter_map(|(i, pair)| {
                let [a, b] = pair.map(|m| self.value(t, m, column));
                let outcome = usize::from(a?.0.worse(b?.0) != a?.0);
                Some((
                    Choice::Pair { pair: i, outcome },
                    pair[outcome],
                    [a, b][outcome],
                ))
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
            column = column.saturating_sub(m.gain.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

        // Layers in which no walk ends are read in another way.
        fn end(&self, left: usize) -> Option<Value> {
            (left % 4 != 1).then_some(MaxPlus(0))
        }

        fn moves(&self, NodeId(node): NodeId) -> impl Iterator<Item = Move<Value>> {
            self.items[node].iter().copied()
        }

        fn pairs(&self, NodeId(node): NodeId) -> impl Iterator<Item = [Move<Value>; 2]> {
            self.pairs[node].iter().copied()
        }

        fn bytes(&self) -> usize {
            let items = self.items.iter().map(vec_bytes).sum::<usize>();
            let pairs = self.pairs.iter().map(vec_bytes).sum::<usize>();
            vec_bytes(&self.items) + items + vec_bytes(&self.pairs) + pairs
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
                    Choice::Pair { pair, outcome } => self.pairs[node][pair][outcome],
                };
                assert!(usize::from(m.start) <= t);
                assert!(i + 1 < walk.len() || m.end == End::Allowed);
                t -= usize::from(m.delay.get());
                node = m.child.0;
                c = c.saturating_sub(m.gain.into());
                value += m.weight.0;
            }
            assert_eq!(c, 0);
            assert!(self.end(t).is_some());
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
                let end = if m.end == End::Allowed && usize::from(m.gain) >= c {
                    self.end(left).unwrap_or(Self::LEAST).0
                } else {
                    Self::LEAST.0
                };
                self.best(memo, left, m.child.0, c.saturating_sub(m.gain.into()))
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

        /// A table with the cells that a walk from node 0 with cost `h` and `target` columns can
        /// need.
        fn table(&self, h: usize, target: usize) -> Option<Table<Self>> {
            let mut last = vec![None; self.items.len()];
            let mut todo = vec![(0, h)];
            while let Some((node, t)) = todo.pop() {
                if last[node].is_none_or(|last| last < t) {
                    last[node] = Some(t);
                    let moves = self.all(node).filter(|m| usize::from(m.start) <= t);
                    todo.extend(moves.map(|m| (m.child.0, t - usize::from(m.delay.get()))));
                }
            }
            let needs: Vec<_> = (last.into_iter().enumerate())
                .map(|(group, last)| Need {
                    last: last.unwrap_or(0),
                    group,
                })
                .collect();
            let memory = MemoryBudget(usize::MAX);
            Table::for_walks(self.clone(), &needs, target, memory, &AtomicFlag::new()).unwrap()
        }
    }

    /// The cells that walks from node 0 with cost `h` and `target` columns reach.
    fn reached(bag: &Bag, h: usize, target: usize) -> HashSet<(usize, usize, usize)> {
        let mut reached = HashSet::from([(h, 0, target)]);
        let mut todo = vec![(h, 0, target)];
        while let Some((t, node, c)) = todo.pop() {
            for m in bag.all(node).filter(|m| usize::from(m.start) <= t) {
                let left = t - usize::from(m.delay.get());
                let next = (left, m.child.0, c.saturating_sub(m.gain.into()));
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
        let (mut left_out, mut above, mut walks, mut dropped) = (0, 0, 0, 0);
        for _ in 0..40 {
            let bag = Bag::random(&mut rng, 6);
            let reached = reached(&bag, H, TARGET);
            let mut memo = vec![None; (H + 1) * 6 * 64];
            let everything = Layout::everything(6, Strip::first(TARGET + 1), H + 1);
            let mut layouts = vec![(everything, 1)];
            if let Some(table) = bag.table(H, TARGET) {
                let layout = table.values().layout();
                layouts.extend((1..=4).map(|n| (layout.clone(), n)));
            }
            let mut separate = None;
            for (layout, shared) in layouts {
                let exact = shared == 1;
                let mut table = Table::new(bag.clone(), layout);
                table.share(shared.try_into().unwrap());
                dropped += usize::from(!exact && table.window.old_rows < 6 && table.window.old > 0);
                let most = table.bytes_to_fill();
                // Filling in parts, and filling again after layers were freed, gives the same cells.
                for count in [4, 12, H, H + 1] {
                    table.extend(count, &never).unwrap();
                    assert!(table.bytes() <= most);
                }
                // A complete table has everything but the buffers.
                let buffers = table.buffer_cells() * size_of::<Value>();
                assert_eq!(table.bytes(), most - buffers);
                let once = table.values.groups.clone();
                for count in [usize::MAX, 8, 0] {
                    table.shorten_to(count);
                    table.extend(H + 1, &never).unwrap();
                    assert!(table.values.groups == once);
                }
                let cells: usize = table.values.groups.iter().map(Vec::len).sum();
                let layout = table.values().layout();
                assert_eq!(cells, layout.cells());
                // A shared cell has the best value of its layers.
                if !exact && let Some(separate) = &separate {
                    let mut best = table.values.groups.clone();
                    best.iter_mut().for_each(|cells| cells.fill(Bag::LEAST));
                    let separate: &Table<Bag> = separate;
                    let layout = &separate.values.layout;
                    for (t, row) in (0..=H).flat_map(|t| layout.rows.iter().map(move |r| (t, r))) {
                        let Some(from) = separate.values.cells(t, *row) else {
                            continue;
                        };
                        let Layer {
                            needed,
                            group,
                            stored,
                        } = table.values.layout.layers[t];
                        let first = row.index * stored.width() + needed.lo() - stored.lo();
                        for (cell, &value) in best[group][first..].iter_mut().zip(from.cells) {
                            *cell += value;
                        }
                    }
                    assert!(best == table.values.groups);
                }
                for (t, node) in (0..=H).flat_map(|t| (0..6).map(move |node| (t, node))) {
                    for c in 0..=TARGET {
                        let best = bag.best(&mut memo, t, node, c).max(NONE);
                        let is_reached = reached.contains(&(t, node, c));
                        match table.values().needed(t, layout.row(NodeId(node)), c) {
                            Some(MaxPlus(value)) => {
                                let value = value.max(NONE);
                                assert!(value >= best);
                                assert!(value == best || !(exact && is_reached));
                                above += usize::from(is_reached && value > best);
                                if exact && is_reached && best > NONE {
                                    let walk = table.best_walk(t, layout.row(NodeId(node)), c);
                                    assert_eq!(bag.follow(&walk, t, node, c), best);
                                    walks += 1;
                                }
                            }
                            None => {
                                assert!(!is_reached);
                                left_out += 1;
                            }
                        }
                    }
                }
                if exact {
                    separate = Some(table);
                }
            }
        }
        assert!(left_out > 0 && above > 0 && walks > 0 && dropped > 0);
    }

    fn one_item(gain: u16, delay: u16, start: u16) -> Move<Value> {
        Move {
            child: NodeId(0),
            gain,
            delay: delay.try_into().unwrap(),
            start,
            end: End::Allowed,
            weight: MaxPlus(1),
        }
    }

    fn table_for_walks(
        items: Vec<Move<Value>>,
        pairs: Vec<[Move<Value>; 2]>,
        target: usize,
        stop: &AtomicFlag,
    ) -> Result<Option<Table<Bag>>, ReachError> {
        let bag = Bag {
            items: vec![items],
            pairs: vec![pairs],
        };
        let need = Need { last: 10, group: 0 };
        Table::for_walks(bag, &[need], target, MemoryBudget(usize::MAX), stop)
    }

    #[test]
    fn there_is_no_table_if_no_walk_covers_the_columns() {
        let never = AtomicFlag::new();
        // Five of the first item fit. The second of two others has 8 of the 10 units left, which is
        // less than its start.
        let long = one_item(40, 2, 10);
        for (items, pairs, most) in [
            (vec![one_item(50, 2, 2)], vec![], 250),
            (vec![one_item(50, 2, 10)], vec![], 50),
            (vec![], vec![[long, long]], 40),
        ] {
            let has_table = |target| {
                let table = table_for_walks(items.clone(), pairs.clone(), target, &never);
                table.unwrap().is_some()
            };
            assert!(has_table(most) && !has_table(most + 1), "{most}");
        }
    }

    #[test]
    fn cancellation_stops_the_search_for_the_cells() {
        let stop = AtomicFlag::new();
        stop.set();
        let result = table_for_walks(vec![one_item(50, 2, 2)], vec![], 250, &stop);
        assert_eq!(result.err(), Some(ReachError::Interrupted));
    }

    #[test]
    fn full_layers_need_the_least_memory() {
        for (reads, expected) in [
            (vec![], 0),
            (vec![0, 0], 0),
            (vec![9, 9, 9], 0),
            // 3 * 3 + 7 rows. With one full layer less it is 3 * 2 + 3 * 8.
            (vec![9, 2, 2], 2),
            (vec![9, 5, 2, 2, 2, 2], 2),
        ] {
            assert_eq!(full_layers(&reads), expected);
        }
    }

    #[test]
    fn nodes_that_long_moves_read_come_first() {
        let reads = [2, 9, 1, 5, 2, 2];
        let mut nodes = [5, 4, 3, 2, 1, 0];
        // Two full layers need the least memory. Within them, only `key` counts.
        sort_nodes(&mut nodes, |&node| reads[node], |&node| node);
        assert_eq!(nodes, [1, 3, 0, 2, 4, 5]);
    }

    #[test]
    #[should_panic(expected = "the layer is not filled")]
    fn a_layer_cannot_be_read_before_it_is_filled() {
        let bag = Bag::random(&mut StdRng::seed_from_u64(0), 6);
        let mut table = Table::new(bag, Layout::everything(6, Strip::first(8), 9));
        table.share(4.try_into().unwrap());
        table.extend(2, &AtomicFlag::new()).unwrap();
        // Layer 1 has the same cells.
        let values = table.values();
        values.read(3, values.layout().row(NodeId(0)), 0);
    }
}
