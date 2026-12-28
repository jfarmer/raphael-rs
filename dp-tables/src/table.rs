//! One table for walks through a graph. A cell has the best value of a walk that starts in a node,
//! can spend the cost of the layer, and must cover the columns that are left.
use crate::{
    AtomicFlag,
    length_table::NodeId,
    memory::OutOfMemory,
    recurrence::FillError,
    row::{PartialRow, Source, Value},
    strip::Strip,
};
use bytemuck::{Zeroable, allocation::try_zeroed_vec};
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::VecDeque,
    num::{NonZeroU16, NonZeroUsize},
};

/// Whether a walk can end with a move. It ends only if the move covers all columns that are left.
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

/// How the cells of a table are stored.
#[derive(Clone, Debug)]
pub struct Layout {
    strips: Vec<Strip>,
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
    /// The columns and the number of rows of each group of layers.
    groups: Vec<(Strip, usize)>,
}

impl Layout {
    /// Every node reads the row that is filled for `owner(node)`. Its values must be upper bounds
    /// for the node. `owner` must return itself for the nodes that it returns.
    pub fn new(needed: Needed, owner: impl Fn(NodeId) -> NodeId, shared: NonZeroUsize) -> Self {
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
        let mut groups: Vec<(Strip, usize)> = Vec::new();
        for (t, &strip) in strips.iter().enumerate() {
            if t.div_ceil(shared.get()) == groups.len() {
                let live = stored.partition_point(|&position| last_of(position) >= t);
                groups.push((strip, live));
            } else if let Some((group, _)) = groups.last_mut() {
                *group = group.union(strip);
            }
        }
        Self {
            rows: rows.collect(),
            strips,
            owners,
            filled,
            stored,
            shared,
            groups,
        }
    }

    pub fn row(&self, NodeId(node): NodeId) -> Row {
        self.rows[node]
    }

    /// The number of stored cells of all layers.
    pub fn cells(&self) -> usize {
        let groups = self.groups.iter();
        groups.map(|(strip, rows)| strip.width() * rows).sum()
    }

    /// The group of layer `t`.
    #[inline]
    fn group(&self, t: usize) -> usize {
        if self.shared == NonZeroUsize::MIN {
            t
        } else {
            t.div_ceil(self.shared.get())
        }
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
    /// The columns that the layer needs.
    needed: Strip,
    /// The column of the first one of `cells`.
    first: usize,
    cells: &'a [V],
    /// The value if no walk covers the columns.
    none: V,
}

impl<V: Copy> Cells<'_, V> {
    #[inline]
    pub fn at(&self, column: usize) -> Cell<V> {
        if column < self.needed.lo() {
            Cell::Unneeded
        } else if self.needed.contains(column) {
            Cell::Value(self.cells[column - self.first])
        } else {
            Cell::Value(self.none)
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

pub struct Table<R: Rules> {
    rules: R,
    layout: Layout,
    /// The cells of each group.
    groups: Vec<Vec<R::Value>>,
    /// The last layers in the order of `Layout::owners`, the newest one first. Empty if `groups` has
    /// the same cells, or if the table is complete.
    recent: VecDeque<Vec<R::Value>>,
    /// The most layers that `recent` needs.
    longest_delay: usize,
    /// The number of layers that are filled.
    count: usize,
}

/// The layers before layer `t`.
struct Earlier<'a, R: Rules> {
    table: &'a Table<R>,
    t: usize,
    to: Strip,
}

impl<R: Rules> Earlier<'_, R> {
    /// The values that `m` gives to layer `t`, or `None` if it needs more.
    // This is called at three places, so the compiler does not inline it by itself.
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
            cells: &cells[layout.filled[m.child.0] * strip.width()..][..strip.width()],
        };
        let end = (m.end == End::Allowed).then(|| rules.end(layer));
        Some(row.moved(self.to, m.gain, m.weight, end, R::MOST))
    }
}

impl<R: Rules> Table<R> {
    pub fn new(rules: R, layout: Layout) -> Self {
        let longest_delay = if layout.stores_layers() {
            0
        } else {
            let nodes = layout.owners.iter();
            let delays = nodes.flat_map(|&node| {
                let pairs = rules.pairs(node).flatten();
                rules.moves(node).chain(pairs).map(|m| m.delay.get())
            });
            delays.max().unwrap_or(0).into()
        };
        Self {
            rules,
            layout,
            groups: Vec::new(),
            recent: VecDeque::new(),
            longest_delay,
            count: 0,
        }
    }

    /// Fill the layers up to `end`. After an error, the table still has the layers that were
    /// finished, and another call continues with the next one.
    ///
    /// # Panics
    ///
    /// Panics if the layout does not have layer `end`.
    pub fn extend(&mut self, end: usize, stop: &AtomicFlag) -> Result<(), FillError> {
        while self.count <= end {
            if stop.is_set() {
                return Err(FillError::Interrupted);
            }
            let layer = self.fill_layer(self.count)?;
            self.store(layer)?;
            self.count += 1;
        }
        if self.count == self.layout.strips.len() {
            self.recent = VecDeque::new();
        }
        Ok(())
    }

    fn fill_layer(&self, t: usize) -> Result<Vec<R::Value>, OutOfMemory> {
        let to = self.layout.strips[t];
        let Layout { owners, rows, .. } = &self.layout;
        // If the layer is stored as it is, the rows that it needs come first.
        let rows_filled = if self.longest_delay == 0 {
            self.layout.groups[t].1
        } else {
            owners.len()
        };
        // Native programs get zeroed memory from the operating system. Writing the initial values of
        // all rows here would move the first rows out of the cache before they are filled.
        let mut layer = try_zeroed_vec(rows_filled * to.width()).map_err(|()| OutOfMemory)?;
        let earlier = Earlier { table: self, t, to };
        (layer.par_chunks_mut(to.width()).zip(owners))
            // No move from a needed cell leads to the rows that are left out.
            .filter(|(_, node)| t <= rows[node.0].last)
            .for_each(|(cells, &node)| {
                cells.fill(R::NONE);
                for source in self.rules.moves(node).filter_map(|m| earlier.read(m)) {
                    source.relax(cells);
                }
                for [a, b] in self.rules.pairs(node) {
                    if let (Some(a), Some(b)) = (earlier.read(a), earlier.read(b)) {
                        a.relax_worse(b, cells);
                    }
                }
            });
        Ok(layer)
    }

    fn store(&mut self, layer: Vec<R::Value>) -> Result<(), OutOfMemory> {
        let t = self.count;
        if self.longest_delay == 0 {
            self.groups.try_reserve(1)?;
            self.groups.push(layer);
            return Ok(());
        }
        let group = self.layout.group(t);
        let (strip, live) = self.layout.groups[group];
        if group == self.groups.len() {
            let mut cells = Vec::new();
            cells.try_reserve_exact(live * strip.width())?;
            cells.resize(live * strip.width(), R::NONE);
            self.groups.try_reserve(1)?;
            self.groups.push(cells);
        }
        let from = self.layout.strips[t];
        let Layout {
            owners,
            rows,
            stored,
            ..
        } = &self.layout;
        let live = stored.partition_point(|&position| rows[owners[position].0].last >= t);
        (self.groups[group].par_chunks_exact_mut(strip.width()))
            .zip(&stored[..live])
            .for_each(|(cells, &position)| {
                let cells = &mut cells[from.lo() - strip.lo()..][..from.width()];
                for (cell, &value) in cells.iter_mut().zip(&layer[position * from.width()..]) {
                    *cell += value;
                }
            });
        self.recent.truncate(self.longest_delay - 1);
        self.recent.push_front(layer);
        Ok(())
    }

    /// Free the layers above `end`. `extend` fills them again.
    pub fn shorten_to(&mut self, end: usize) {
        if end + 1 >= self.count {
            return;
        }
        self.groups.truncate(self.layout.group(end) + 1);
        self.count = if self.longest_delay == 0 {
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

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The number of layers that are filled.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The memory of the cells.
    pub fn bytes(&self) -> usize {
        let layers = self.groups.iter().chain(&self.recent);
        layers.map(Vec::len).sum::<usize>() * size_of::<R::Value>()
    }

    /// Upper bounds for the values of the walks from `row` that can spend `t`. They are exact for the
    /// cells that a walk from the root needs, if no nodes and no layers share cells. Return `None` if
    /// the layout does not need the row in this layer.
    ///
    /// # Panics
    ///
    /// Panics if the layer is not filled.
    #[inline]
    pub fn cells(&self, t: usize, row: Row) -> Option<Cells<'_, R::Value>> {
        if t > row.last {
            return None;
        }
        let group = self.layout.group(t);
        let (strip, _) = self.layout.groups[group];
        Some(Cells {
            needed: self.layout.strips[t],
            first: strip.lo(),
            cells: &self.groups[group][row.index * strip.width()..][..strip.width()],
            none: R::NONE,
        })
    }

    /// The cell of `node` in layer `t`. See `cells`.
    #[inline]
    pub fn read(&self, t: usize, node: NodeId, column: usize) -> Cell<R::Value> {
        let cells = self.cells(t, self.layout.row(node));
        cells.map_or(Cell::Unneeded, |cells| cells.at(column))
    }

    /// The value of a walk that begins with `m`, and whether it ends there.
    fn value(&self, t: usize, m: MoveOf<R>, column: usize) -> Option<(R::Value, bool)> {
        let layer = t.checked_sub(m.start.into())? + usize::from(m.start - m.delay.get());
        if m.end == End::Allowed && m.gain >= column {
            let end = self.rules.end(layer);
            let mut best = end;
            if let Cell::Value(value) = self.read(layer, m.child, 0) {
                best += value;
            }
            return Some((best * m.weight, best == end));
        }
        match self.read(layer, m.child, column.saturating_sub(m.gain)) {
            Cell::Value(value) => Some((value * m.weight, false)),
            Cell::Unneeded => None,
        }
    }

    /// A walk from `node` with the value of its cell. If a row is shared, the walk is one of the node
    /// that owns it. At a tie, prefer the first move, and moves over pairs.
    ///
    /// # Panics
    ///
    /// Panics if no walk covers the columns, or if layers share cells.
    pub fn best_walk(&self, mut t: usize, mut node: NodeId, mut column: usize) -> Vec<Step> {
        assert!(self.layout.shared == NonZeroUsize::MIN);
        let mut walk = Vec::new();
        loop {
            node = self.layout.owners[self.layout.filled[node.0]];
            let Cell::Value(best) = self.read(t, node, column) else {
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
            let mut layouts = vec![Layout::new(everything, |node| node, NonZeroUsize::MIN)];
            if let Some(needed) = bag.needed(H, TARGET) {
                for shared in 1..=4 {
                    let shared = NonZeroUsize::new(shared).unwrap();
                    layouts.push(Layout::new(needed.clone(), |node| node, shared));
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
                    for c in 0..=TARGET {
                        let best = bag.best(&mut memo, t, node, c).max(NONE);
                        let is_reached = reached.contains(&(t, node, c));
                        match table.read(t, NodeId(node), c) {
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
            let layout = Layout::new(everything.clone(), owner, NonZeroUsize::MIN);
            let mut table = Table::new(bag.clone(), layout);
            table.extend(H, &never).unwrap();
            table
        };
        let (full, shared) = (table(&|node| node), table(&owner));
        assert_eq!(shared.bytes() * 6, full.bytes() * 5);
        assert!(shared.recent.is_empty());
        for (t, node) in (0..=H).flat_map(|t| (0..6).map(move |node| (t, NodeId(node)))) {
            for c in 0..20 {
                assert_eq!(shared.read(t, node, c), full.read(t, node, c));
            }
        }
    }
}
