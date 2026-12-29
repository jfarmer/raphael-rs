//! The fill. Each cell gets the best over all moves of an earlier cell plus the score of the move.
use crate::{
    BLOCK, Complete, Encoding, Node, Outcomes, Plan,
    graph::EdgeId,
    stages::{Move, Packed},
};
use dp_tables::memory::vec_bytes;
use rayon::prelude::*;
use std::{ops::Range, sync::Arc};

/// The fewest cells that a thread fills. Every layer waits for all of its rows, so waking threads
/// for less would cost more than it saves.
const LEAST_CELLS: usize = 1024;

/// The moves of the rows of a plan.
pub(crate) enum Moves<W> {
    /// See `MoveStorage::Own`.
    Own(MoveList<W>),
    /// See `MoveStorage::SharedShape`.
    Shared {
        list: Arc<MoveList<()>>,
        /// The weights of `MoveList::singles`.
        singles: Vec<W>,
        /// The weights of `MoveList::pairs`.
        pairs: Vec<[W; 2]>,
    },
}

/// The moves of all rows. The edges are in lists of their own, because the fill does not read them.
pub(crate) struct MoveList<W> {
    singles: Vec<Packed<W>>,
    single_edges: Vec<EdgeId>,
    pairs: Vec<[Packed<W>; 2]>,
    pair_edges: Vec<[EdgeId; 2]>,
    /// Where the moves of each row end in `singles` and `pairs`. The first entry is for the moves
    /// before row 0.
    ends: Vec<[usize; 2]>,
}

impl<W> MoveList<W> {
    pub fn new(rows: impl Iterator<Item = Vec<Move<W>>>) -> Self {
        let mut all = Self {
            singles: Vec::new(),
            single_edges: Vec::new(),
            pairs: Vec::new(),
            pair_edges: Vec::new(),
            ends: vec![[0; 2]],
        };
        for moves in rows {
            for outcomes in moves {
                match outcomes {
                    Outcomes::Single((packed, edge)) => {
                        all.singles.push(packed);
                        all.single_edges.push(edge);
                    }
                    Outcomes::Worst([(a, edge_a), (b, edge_b)]) => {
                        all.pairs.push([a, b]);
                        all.pair_edges.push([edge_a, edge_b]);
                    }
                }
            }
            all.ends.push([all.singles.len(), all.pairs.len()]);
        }
        all
    }

    /// Where the moves of `row` are in `singles` and in `pairs`.
    fn ranges(&self, row: usize) -> [Range<usize>; 2] {
        let [from, to] = [self.ends[row], self.ends[row + 1]];
        [from[0]..to[0], from[1]..to[1]]
    }

    /// A move with two outcomes counts twice.
    fn count(&self) -> usize {
        self.singles.len() + 2 * self.pairs.len()
    }

    pub fn bytes(&self) -> usize {
        let Self {
            singles,
            single_edges,
            pairs,
            pair_edges,
            ends,
        } = self;
        vec_bytes(singles)
            + vec_bytes(single_edges)
            + vec_bytes(pairs)
            + vec_bytes(pair_edges)
            + vec_bytes(ends)
    }
}

impl<W: Copy> Moves<W> {
    /// The moves of `list` with the weights that `weight` gives to their edges.
    pub fn shared(list: &Arc<MoveList<()>>, weight: impl Fn(EdgeId) -> W) -> Self {
        let singles = list.single_edges.iter().map(|&edge| weight(edge));
        let pairs = list.pair_edges.iter().map(|pair| pair.map(&weight));
        Self::Shared {
            singles: singles.collect(),
            pairs: pairs.collect(),
            list: Arc::clone(list),
        }
    }

    /// The moves of `row` with their edges, first those with one outcome and then those with two.
    pub fn with_edges(&self, row: usize) -> impl Iterator<Item = Move<W>> {
        let [singles, pairs] = match self {
            Self::Own(list) => list.ranges(row),
            Self::Shared { list, .. } => list.ranges(row),
        };
        let single = |i: usize| match self {
            Self::Own(list) => (list.singles[i], list.single_edges[i]),
            Self::Shared { list, singles, .. } => (
                list.singles[i].with_weight(singles[i]),
                list.single_edges[i],
            ),
        };
        let pair = |i: usize| {
            [0, 1].map(|outcome| match self {
                Self::Own(list) => (list.pairs[i][outcome], list.pair_edges[i][outcome]),
                Self::Shared { list, pairs, .. } => (
                    list.pairs[i][outcome].with_weight(pairs[i][outcome]),
                    list.pair_edges[i][outcome],
                ),
            })
        };
        let singles = singles.map(move |i| Outcomes::Single(single(i)));
        singles.chain(pairs.map(move |i| Outcomes::Worst(pair(i))))
    }

    /// A move with two outcomes counts twice.
    pub fn count(&self) -> usize {
        match self {
            Self::Own(list) => list.count(),
            Self::Shared { list, .. } => list.count(),
        }
    }

    /// The memory of the moves, without the list that other plans also use.
    pub fn own_bytes(&self) -> usize {
        match self {
            Self::Own(list) => list.bytes(),
            Self::Shared { singles, pairs, .. } => vec_bytes(singles) + vec_bytes(pairs),
        }
    }
}

/// The values that a move gives to the columns of a row.
struct Source<'a, C: Encoding> {
    /// The first columns all get `covered_value`, which includes the weight.
    covered: usize,
    covered_value: C::Cell,
    /// The earlier cells for the other columns.
    cells: &'a [C::Cell],
    weight: C::Weight,
}

impl<C: Encoding> Source<'_, C> {
    fn value(&self, encoding: C, column: usize) -> C::Cell {
        column
            .checked_sub(self.covered)
            .map_or(self.covered_value, |i| {
                encoding.earn(self.cells[i], self.weight)
            })
    }

    #[inline]
    fn raise(&self, encoding: C, row: &mut [C::Cell]) {
        let (covered, others) = row.split_at_mut(self.covered);
        for cell in covered {
            *cell = encoding.better(*cell, self.covered_value);
        }
        encoding.raise(others, self.cells, self.weight);
    }

    /// Raise each cell of `row` to the worse value of the two moves.
    // Many tables have no moves with two outcomes.
    #[cold]
    #[inline(never)]
    fn raise_to_worse(&self, other: &Self, encoding: C, row: &mut [C::Cell]) {
        let first = self.covered.max(other.covered);
        let worse = |column| {
            let [a, b] = [self, other].map(|source| source.value(encoding, column));
            encoding.worse(a, b)
        };
        // The last columns are fewer than a block.
        let blocks_end = row.len() - (row.len() - first) % BLOCK;
        for column in (0..first).chain(blocks_end..row.len()) {
            row[column] = encoding.better(row[column], worse(column));
        }
        let [a, b] = [self, other].map(|source| source.cells[first - source.covered..].as_chunks());
        let blocks = row[first..blocks_end].as_chunks_mut().0;
        for ((block, x), y) in blocks.iter_mut().zip(a.0).zip(b.0) {
            encoding.raise_to_worse(block, (x, self.weight), (y, other.weight));
        }
    }
}

impl<N: Node, C: Encoding> Plan<N, C> {
    /// The values that `m` gives to the layer after `earlier`, or `None` if it needs more budget.
    #[inline]
    fn source<'a>(
        &self,
        earlier: &'a [Vec<C::Cell>],
        m: Packed<C::Weight>,
    ) -> Option<Source<'a, C>> {
        let budget = earlier.len();
        if usize::from(m.needs) > budget {
            return None;
        }
        let left = budget - usize::from(m.cost);
        let from = &earlier[left][m.child.row() as usize * self.columns..][..self.columns];
        let ends = m.child.ends()
            && match self.complete {
                Complete::WithLeftovers => true,
                Complete::Exactly => left == 0,
                // Every cell already allows a walk to end.
                Complete::Whenever => false,
            };
        // If a walk can end here, column `cover` gets the same value as the columns before it.
        let first = usize::from(ends);
        let covered = (usize::from(m.cover) + first).min(self.columns);
        let after = if ends {
            self.cells.better(from[0], self.cells.complete())
        } else {
            from[0]
        };
        Some(Source {
            covered,
            covered_value: self.cells.earn(after, m.weight),
            cells: &from[first..][..self.columns - covered],
            weight: m.weight,
        })
    }

    /// Write the layer after `earlier` into `layer`, which is empty.
    pub(crate) fn fill_layer(&self, earlier: &[Vec<C::Cell>], layer: &mut Vec<C::Cell>) {
        match &*self.moves {
            Moves::Own(list) => self.fill_rows(earlier, layer, |row| {
                let [singles, pairs] = list.ranges(row);
                let singles = list.singles[singles].iter().copied();
                (singles, list.pairs[pairs].iter().copied())
            }),
            Moves::Shared {
                list,
                singles: single_weights,
                pairs: pair_weights,
            } => self.fill_rows(earlier, layer, |row| {
                let [singles, pairs] = list.ranges(row);
                let single_weights = &single_weights[singles.clone()];
                let pair_weights = &pair_weights[pairs.clone()];
                let singles = list.singles[singles].iter().zip(single_weights);
                let pairs = list.pairs[pairs].iter().zip(pair_weights);
                (
                    singles.map(|(packed, &weight)| packed.with_weight(weight)),
                    pairs.map(|([a, b], &[x, y])| [a.with_weight(x), b.with_weight(y)]),
                )
            }),
        }
    }

    /// `moves` returns the moves with one outcome and those with two of a row.
    fn fill_rows<S, P>(
        &self,
        earlier: &[Vec<C::Cell>],
        layer: &mut Vec<C::Cell>,
        moves: impl Fn(usize) -> (S, P) + Sync,
    ) where
        S: Iterator<Item = Packed<C::Weight>>,
        P: Iterator<Item = [Packed<C::Weight>; 2]>,
    {
        layer.resize(self.rows.nodes.len() * self.columns, self.nothing());
        layer
            .par_chunks_exact_mut(self.columns)
            .enumerate()
            .with_min_len(LEAST_CELLS.div_ceil(self.columns))
            .for_each(|(row, cells)| {
                let (singles, pairs) = moves(row);
                for m in singles {
                    if let Some(source) = self.source(earlier, m) {
                        source.raise(self.cells, cells);
                    }
                }
                for [a, b] in pairs {
                    if let (Some(a), Some(b)) = (self.source(earlier, a), self.source(earlier, b)) {
                        a.raise_to_worse(&b, self.cells, cells);
                    }
                }
            });
    }
}
