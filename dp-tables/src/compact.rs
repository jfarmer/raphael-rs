//! Store just the changes in a monotone row of capped scores.
use crate::{
    AtomicFlag, Bound, BuildError, Capped, Complete, Encoding, Node, Place, Plan, Position,
    Refusal,
    fill::{MoveList, Moves},
    stages::Packed,
    table::Rows,
};
use rayon::prelude::*;
use std::sync::Arc;

const ROWS: usize = 128;
const FULL: u32 = u32::MAX;
const EMPTY: u32 = u32::MAX - 1;

struct Layer {
    starts: Vec<u32>,
    data: Vec<u16>,
}

impl Layer {
    fn pack(mut starts: Vec<u32>, chunks: Vec<Vec<u16>>) -> Result<Self, Refusal> {
        let len = chunks.iter().map(|c| c.len() as u64).sum::<u64>();
        if len > u64::from(EMPTY) {
            return Err(Refusal::TooLarge);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len as usize)
            .map_err(|_| Refusal::OutOfMemory)?;
        for (offsets, chunk) in starts.chunks_mut(ROWS).zip(chunks) {
            for offset in offsets {
                if *offset < EMPTY {
                    *offset += data.len() as u32;
                }
            }
            data.extend_from_slice(&chunk);
        }
        Ok(Self { starts, data })
    }
}

/// A capped table that stores the distinct values of each row. See [Plan::fill_compact].
pub struct Compact<N> {
    rows: Arc<Rows<N>>,
    cells: Capped,
    demand: usize,
    layers: Vec<Layer>,
}

enum Row<'a> {
    Empty,
    Full,
    Changes { mask: &'a [u16], values: &'a [u16] },
}

// Bit zero represents the largest demand. Going right can only raise the value.
#[inline]
fn row_at(layer: &Layer, row: usize, words: usize) -> Row<'_> {
    match layer.starts.get(row) {
        None | Some(&FULL) => Row::Full,
        Some(&EMPTY) => Row::Empty,
        Some(&start) => {
            let (mask, values) = layer.data[start as usize..].split_at(words);
            Row::Changes { mask, values }
        }
    }
}

impl Row<'_> {
    #[inline]
    fn get(self, index: usize) -> u16 {
        match self {
            Self::Empty => 0,
            Self::Full => u16::MAX,
            Self::Changes { mask, values } => {
                let word = index / 16;
                let count: u32 = mask[..word].iter().map(|v| v.count_ones()).sum();
                let last = (mask[word] << (15 - index % 16)).count_ones();
                (count + last)
                    .checked_sub(1)
                    .map_or(0, |i| values[i as usize])
            }
        }
    }
}

impl<N: Node> Compact<N> {
    pub fn place(&self, node: &N) -> Option<Place> {
        self.rows.find(node)
    }

    /// Number of row entries, including markers for empty and saturated rows.
    pub fn stored_rows(&self) -> usize {
        self.layers.iter().map(|l| l.starts.len()).sum()
    }

    /// The number of stored 16-bit words, including the masks.
    pub fn stored_words(&self) -> usize {
        self.layers.iter().map(|l| l.data.len()).sum()
    }

    pub fn bound(&self, pos: Position<N>) -> Bound<i32> {
        if pos.budget < 0 {
            return Bound::NoWalk;
        }
        let Some(place) = self.place(&pos.node) else {
            return Bound::Unknown;
        };
        self.lookup(place, pos.budget as usize, pos.demand)
    }

    /// A hash-free lookup. Unknown positions return the cap.
    #[inline]
    pub fn bound_at(&self, pos: Position<Place>, no_walk: i32) -> i32 {
        let Ok(budget) = usize::try_from(pos.budget) else {
            return no_walk;
        };
        match self.lookup(pos.node, budget, pos.demand) {
            Bound::NoWalk => no_walk,
            Bound::AtMost(v) => v,
            Bound::Unknown => self.cells.cap.into(),
        }
    }

    #[inline]
    fn lookup(&self, place: Place, budget: usize, demand: i32) -> Bound<i32> {
        debug_assert!(self.rows.owns(place), "the place is from another shape");
        let Some(layer) = place.layers.layer(budget) else {
            return Bound::Unknown;
        };
        let Some(layer) = self.layers.get(layer) else {
            return Bound::AtMost(self.cells.cap.into());
        };
        let index = self.demand.saturating_sub(demand.max(0) as usize);
        let words = (self.demand + 1).div_ceil(16);
        let value = row_at(layer, place.index as usize, words).get(index);
        self.cells.score(value).map_or(Bound::NoWalk, Bound::AtMost)
    }
}

impl<N: Node> Plan<N, Capped> {
    /// Store changes in the bound as demand falls. Once a score reaches `enough(node)`,
    /// report the cap for that demand and all smaller ones. If this covers the entire row,
    /// skip the node at larger budgets too. Use the cap as the threshold to retain exact
    /// capped scores.
    ///
    /// This requires leftover budget, full demand rows in fill order, unshared budgets and
    /// owned moves with one outcome. Memory is allocated as each layer is filled.
    /// Each layer uses 32-bit word offsets with two reserved markers. A layer with
    /// more than `u32::MAX - 1` words returns [Refusal::TooLarge].
    pub fn fill_compact(
        self,
        stop: &AtomicFlag,
        enough: impl Fn(&N) -> i32,
    ) -> Result<Compact<N>, BuildError> {
        let Moves::Own(moves) = &*self.moves else {
            return Err(Refusal::UnsupportedCompactLayout.into());
        };
        let width = self.most_demand + 1;
        if self.complete != Complete::WithLeftovers
            || self.layout.is_shared()
            || moves.has_pairs()
            || !self.rows.stored_as_filled()
            || self
                .layout
                .layers
                .iter()
                .any(|l| l.needed.lo() != 0 || l.needed.width() != width)
        {
            return Err(Refusal::UnsupportedCompactLayout.into());
        }
        let mut thresholds = vec![0; self.rows.nodes.len()];
        for (n, id) in self.rows.node_map.entries() {
            if let Some(place) = self.rows.place(id) {
                let bound = self
                    .cells
                    .earn(self.cells.complete(), self.cells.weight(enough(n)));
                let threshold = &mut thresholds[place.index as usize];
                *threshold = bound.max(*threshold);
            }
        }
        let mut layers = Vec::new();
        let mut active = thresholds.len();
        for l in &self.layout.layers {
            if stop.is_set() {
                return Err(BuildError::Interrupted);
            }
            active = active.min(l.rows);
            if active == 0 {
                break;
            }
            let fill = Fill {
                layers: &layers,
                width,
                moves,
                complete: self.cells.complete(),
            };
            let mut starts = vec![EMPTY; active];
            let chunks = starts
                .par_chunks_mut(ROWS)
                .zip(thresholds[..active].par_chunks(ROWS))
                .enumerate()
                .map(|(i, (offsets, enough))| fill.chunk(i * ROWS, offsets, enough))
                .collect::<Result<Vec<_>, _>>()?;
            // Higher budgets never need more rows. A saturated suffix stays at the cap.
            active = starts
                .iter()
                .rposition(|&start| start != FULL)
                .map_or(0, |i| i + 1);
            layers.push(Layer::pack(starts, chunks)?);
        }
        Ok(Compact {
            rows: self.rows,
            cells: self.cells,
            demand: self.most_demand,
            layers,
        })
    }
}

struct Fill<'a> {
    layers: &'a [Layer],
    width: usize,
    moves: &'a MoveList<u16>,
    complete: u16,
}

impl Fill<'_> {
    fn chunk(
        &self,
        first_row: usize,
        starts: &mut [u32],
        enough: &[u16],
    ) -> Result<Vec<u16>, BuildError> {
        let previous = self
            .layers
            .last()
            .map(|l| &l.starts[first_row..][..starts.len()]);
        if previous.is_some_and(|last| last.iter().all(|&start| start == FULL)) {
            starts.fill(FULL);
            return Ok(Vec::new());
        }
        let mut data = Vec::new();
        let mut buffer = vec![0; self.width];
        let words = self.width.div_ceil(16);
        for (i, &threshold) in enough.iter().enumerate() {
            if previous.is_some_and(|last| last[i] == FULL) {
                starts[i] = FULL;
                continue;
            }
            buffer.fill(0);
            let mut first = self.width;
            for &m in self.moves.singles(first_row + i) {
                if usize::from(m.needs) <= self.layers.len() {
                    self.add(&mut buffer, &mut first, words, m);
                    if buffer[0] >= threshold {
                        break;
                    }
                }
            }
            if first == self.width {
                continue;
            }
            if buffer[0] >= threshold {
                starts[i] = FULL;
                continue;
            }
            // At most 128 rows, each with at most 65,536 scores and 4,096 mask words.
            starts[i] = data.len() as u32;
            data.try_reserve(words + self.width - first)
                .map_err(|_| Refusal::OutOfMemory)?;
            let offset = data.len();
            data.resize(offset + words, 0);
            let mut best = 0;
            for (j, &value) in buffer.iter().enumerate().skip(first) {
                if value > best {
                    data[offset + j / 16] |= 1 << (j % 16);
                    if value >= threshold {
                        data.push(u16::MAX);
                        break;
                    }
                    data.push(value);
                    best = value;
                }
            }
        }
        Ok(data)
    }

    #[inline]
    fn add(&self, buffer: &mut [u16], first: &mut usize, words: usize, m: Packed<u16>) {
        let layer = &self.layers[self.layers.len() - usize::from(m.cost)];
        let child = row_at(layer, m.child.row() as usize, words);
        let cover = usize::from(m.cover);
        let mut raise = |index: usize, score: u16| {
            let target = index.saturating_sub(cover);
            buffer[target] = buffer[target].max(score.saturating_add(m.weight));
            *first = (*first).min(target);
        };
        if m.child.ends() {
            raise(self.width - 1, self.complete);
        }
        match child {
            Row::Empty => {}
            Row::Full => raise(0, u16::MAX),
            Row::Changes { mask, values } => {
                let mut i = 0;
                for (word, &bits) in mask.iter().enumerate() {
                    let mut bits = bits;
                    while bits != 0 {
                        raise(word * 16 + bits.trailing_zeros() as usize, values[i]);
                        bits &= bits - 1;
                        i += 1;
                    }
                }
            }
        }
    }
}
