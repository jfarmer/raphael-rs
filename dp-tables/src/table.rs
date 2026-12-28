//! One table for walks through a graph. A cell has the best value of a walk that starts in a node,
//! can spend the cost of the layer, and must cover the columns that are left.
use crate::{
    AtomicFlag,
    length_table::NodeId,
    memory::OutOfMemory,
    recurrence::FillError,
    row::{PartialRow, Source, Unstored, Value},
    strip::Strip,
};
use bytemuck::Zeroable;
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::VecDeque,
    num::{NonZeroU16, NonZeroUsize},
};

/// Whether a walk can end with a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Allowed,
    Forbidden,
}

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

pub type MoveOf<R> = Move<<<R as Rules>::Value as Value>::Weight>;

/// What a table needs to know about a problem.
pub trait Rules: Sync {
    type Value: Value + Zeroable;

    /// The value if no walk covers the columns.
    const NONE: Self::Value;
    /// At least the value of every walk.
    const MOST: Self::Value;

    /// The value of a walk that ends with `left` of the cost not spent.
    fn end(&self, left: usize) -> Self::Value;

    fn moves(&self, node: NodeId) -> impl Iterator<Item = MoveOf<Self>>;

    /// The moves with two outcomes. Each has the worse value of the two.
    fn pairs(&self, _node: NodeId) -> impl Iterator<Item = [MoveOf<Self>; 2]> {
        std::iter::empty()
    }
}

/// The row of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    index: usize,
    last: usize,
}

/// The cells of a table and how they are stored.
#[derive(Clone, Debug)]
pub struct Layout {
    /// The columns of each layer.
    strips: Vec<Strip>,
    /// Indexed by `NodeId`.
    rows: Vec<Row>,
    /// The node of each row, from the highest last layer to the lowest.
    nodes: Vec<NodeId>,
    /// The number of layers that share cells. Each cell has the best of their values. Layer 0 shares
    /// with no other layer.
    shared: NonZeroUsize,
    /// The columns and the number of rows of each group of layers.
    groups: Vec<(Strip, usize)>,
    longest_delay: NonZeroUsize,
}

impl Layout {
    /// `strips` has the columns that each layer needs, and `last` the highest layer that each node
    /// needs. Every move from a cell of the layout must lead to the layout, to fewer columns than it
    /// has, or to more columns than can be covered.
    pub fn new(
        strips: Vec<Strip>,
        last: &[usize],
        longest_delay: NonZeroUsize,
        shared: NonZeroUsize,
    ) -> Self {
        let mut nodes: Vec<_> = (0..last.len()).map(NodeId).collect();
        nodes.sort_by_key(|&NodeId(node)| Reverse(last[node]));
        let mut rows: Vec<_> = last.iter().map(|&last| Row { index: 0, last }).collect();
        for (index, &NodeId(node)) in nodes.iter().enumerate() {
            rows[node].index = index;
        }
        let mut groups: Vec<(Strip, usize)> = Vec::new();
        for (t, &strip) in strips.iter().enumerate() {
            if t.div_ceil(shared.get()) == groups.len() {
                let live = nodes.partition_point(|&NodeId(node)| last[node] >= t);
                groups.push((strip, live));
            } else if let Some((group, _)) = groups.last_mut() {
                *group = group.union(strip);
            }
        }
        Self {
            strips,
            rows,
            nodes,
            shared,
            groups,
            longest_delay,
        }
    }

    /// A layout with every cell.
    pub fn full(nodes: usize, width: usize, layers: usize, longest_delay: NonZeroUsize) -> Self {
        let strips = vec![Strip::covering(0, width - 1); layers];
        Self::new(
            strips,
            &vec![layers - 1; nodes],
            longest_delay,
            NonZeroUsize::MIN,
        )
    }

    pub fn row(&self, NodeId(node): NodeId) -> Row {
        self.rows[node]
    }

    /// The number of stored cells.
    pub fn cells(&self) -> usize {
        let groups = self.groups.iter();
        groups.map(|(strip, rows)| strip.width() * rows).sum()
    }

    fn group(&self, t: usize) -> usize {
        t.div_ceil(self.shared.get())
    }

    /// Whether the stored cells of a layer are those of the layer itself, in the order of the nodes.
    fn stores_layers(&self) -> bool {
        let in_order = (self.rows.iter().enumerate()).all(|(node, row)| row.index == node);
        self.shared == NonZeroUsize::MIN && in_order
    }
}

/// What a table has at a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell<V> {
    Value(V),
    /// The layout leaves this cell out, because no walk from the root needs it.
    Unneeded,
}

pub struct Table<R: Rules> {
    rules: R,
    layout: Layout,
    /// The cells of each group.
    groups: Vec<Vec<R::Value>>,
    /// The last layers in the order of the nodes, the newest one first. Empty if `groups` has the
    /// same cells, or if the table is complete.
    recent: VecDeque<Vec<R::Value>>,
    /// The next layer to fill.
    next: usize,
}

/// The layers before layer `t`.
struct Earlier<'a, R: Rules> {
    table: &'a Table<R>,
    t: usize,
    to: Strip,
}

impl<R: Rules> Earlier<'_, R> {
    /// The values that `m` gives to layer `t`, or `None` if it needs more.
    #[inline(always)]
    fn read(&self, m: MoveOf<R>) -> Option<Source<'_, R::Value>> {
        if usize::from(m.start) > self.t {
            return None;
        }
        let Table {
            layout,
            groups,
            recent,
            rules,
            ..
        } = self.table;
        let delay = usize::from(m.delay.get());
        let layer = self.t - delay;
        let cells = recent.get(delay - 1).unwrap_or_else(|| &groups[layer]);
        let strip = layout.strips[layer];
        let row = PartialRow {
            first: strip.lo(),
            cells: &cells[m.child.0 * strip.width()..][..strip.width()],
        };
        let end = match m.end {
            End::Allowed => rules.end(layer),
            End::Forbidden => R::NONE,
        };
        let unstored = Unstored {
            end,
            before: R::MOST,
        };
        Some(row.source(self.to, m.gain, m.weight, unstored))
    }
}

impl<R: Rules> Table<R> {
    pub fn new(rules: R, layout: Layout) -> Self {
        Self {
            rules,
            layout,
            groups: Vec::new(),
            recent: VecDeque::new(),
            next: 0,
        }
    }

    /// Fill the layers up to `end`.
    pub fn extend(&mut self, end: usize, stop: &AtomicFlag) -> Result<(), FillError> {
        let last = self.layout.strips.len() - 1;
        while self.next <= end.min(last) {
            if stop.is_set() {
                return Err(FillError::Interrupted);
            }
            let layer = self.fill_layer(self.next)?;
            self.store(layer)?;
            self.next += 1;
        }
        if self.next > last {
            self.recent.clear();
        }
        Ok(())
    }

    fn fill_layer(&self, t: usize) -> Result<Vec<R::Value>, OutOfMemory> {
        let to = self.layout.strips[t];
        let len = self.layout.rows.len() * to.width();
        let mut layer = Vec::new();
        layer.try_reserve_exact(len)?;
        layer.resize(len, R::NONE);
        let earlier = Earlier { table: self, t, to };
        (layer.par_chunks_mut(to.width()).zip(&self.layout.rows))
            .enumerate()
            .filter(|(_, (_, row))| t <= row.last)
            .for_each(|(node, (cells, _))| {
                for m in self.rules.moves(NodeId(node)) {
                    if let Some(source) = earlier.read(m) {
                        source.relax(cells);
                    }
                }
                for [a, b] in self.rules.pairs(NodeId(node)) {
                    if let (Some(a), Some(b)) = (earlier.read(a), earlier.read(b)) {
                        a.relax_worse(b, cells);
                    }
                }
            });
        Ok(layer)
    }

    fn store(&mut self, layer: Vec<R::Value>) -> Result<(), OutOfMemory> {
        if self.layout.stores_layers() {
            self.groups.push(layer);
            return Ok(());
        }
        let group = self.layout.group(self.next);
        let (strip, live) = self.layout.groups[group];
        if group == self.groups.len() {
            let mut cells = Vec::new();
            cells.try_reserve_exact(live * strip.width())?;
            cells.resize(live * strip.width(), R::NONE);
            self.groups.push(cells);
        }
        let from = self.layout.strips[self.next];
        let Layout { nodes, rows, .. } = &self.layout;
        for (cells, &NodeId(node)) in
            (self.groups[group].chunks_exact_mut(strip.width())).zip(nodes)
        {
            if rows[node].last >= self.next {
                let cells = &mut cells[from.lo() - strip.lo()..][..from.width()];
                for (cell, &value) in cells.iter_mut().zip(&layer[node * from.width()..]) {
                    *cell += value;
                }
            }
        }
        self.recent.truncate(self.layout.longest_delay.get() - 1);
        self.recent.push_front(layer);
        Ok(())
    }

    /// Free the layers above `end`. `extend` fills them again.
    pub fn shorten_to(&mut self, end: usize) {
        if end + 1 >= self.next {
            return;
        }
        if self.layout.stores_layers() {
            self.groups.truncate(end + 1);
            self.next = end + 1;
        } else {
            // The cells of a group do not tell the values of each of its layers, so filling begins
            // with layer 0 again.
            self.groups.truncate(self.layout.group(end) + 1);
            self.recent.clear();
            self.next = 0;
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// An upper bound for the value of a walk. It is exact if no layers share cells.
    #[inline]
    pub fn read(&self, t: usize, row: Row, column: usize) -> Cell<R::Value> {
        let own = self.layout.strips[t];
        if t > row.last || column < own.lo() {
            return Cell::Unneeded;
        }
        if !own.contains(column) {
            return Cell::Value(R::NONE);
        }
        let group = self.layout.group(t);
        let (strip, _) = self.layout.groups[group];
        Cell::Value(self.groups[group][row.index * strip.width() + column - strip.lo()])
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
        const NONE: Value = MaxPlus(-1_000_000);
        const MOST: Value = MaxPlus(1_000_000);

        fn end(&self, _: usize) -> Value {
            MaxPlus(0)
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
                    end: if gain > 0 {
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
                    Self::NONE.0
                };
                self.best(memo, left, m.child.0, c.saturating_sub(m.gain))
                    .max(end)
                    + m.weight.0
            };
            let mut best = Self::NONE.0;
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
        fn needed(&self, h: usize, target: usize) -> Option<(Vec<Strip>, Vec<usize>)> {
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
            Some((reach.strips(target)?, last))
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
        let (never, longest) = (AtomicFlag::new(), NonZeroUsize::new(5).unwrap());
        let mut rng = StdRng::seed_from_u64(0);
        let (mut left_out, mut above) = (0, 0);
        for _ in 0..40 {
            let bag = Bag::random(&mut rng, 6);
            let reached = reached(&bag, H, TARGET);
            let mut memo = vec![None; (H + 1) * 6 * 64];
            let mut layouts = vec![Layout::full(6, TARGET + 1, H + 1, longest)];
            if let Some((strips, last)) = bag.needed(H, TARGET) {
                for shared in 1..=4 {
                    let shared = NonZeroUsize::new(shared).unwrap();
                    layouts.push(Layout::new(strips.clone(), &last, longest, shared));
                }
            }
            for layout in layouts {
                let exact = layout.shared == NonZeroUsize::MIN;
                let mut table = Table::new(bag.clone(), layout);
                // Filling in parts, and filling again after layers were freed, gives the same cells.
                for end in [3, 11, H] {
                    table.extend(end, &never).unwrap();
                }
                let once = table.groups.clone();
                table.shorten_to(7);
                table.extend(H, &never).unwrap();
                assert!(table.groups == once);
                let cells: usize = table.groups.iter().map(Vec::len).sum();
                assert_eq!(cells, table.layout().cells());
                for (t, node) in (0..=H).flat_map(|t| (0..6).map(move |node| (t, node))) {
                    let row = table.layout().row(NodeId(node));
                    for c in 0..=TARGET {
                        let best = bag.best(&mut memo, t, node, c).max(NONE);
                        let is_reached = reached.contains(&(t, node, c));
                        match table.read(t, row, c) {
                            Cell::Value(MaxPlus(value)) => {
                                let value = value.max(NONE);
                                assert!(value >= best);
                                assert!(value == best || !(exact && is_reached));
                                above += usize::from(is_reached && value > best);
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
        assert!(left_out > 0 && above > 0);
    }
}
