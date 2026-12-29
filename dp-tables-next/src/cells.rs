//! How a cell stores a bound. An encoding is a value and not only a type, because `Capped` needs its
//! cap.

/// The number of cells that `Encoding::raise` handles together.
pub const BLOCK: usize = 8;

pub trait Encoding: Copy + Send + Sync {
    type Cell: Copy + Send + Sync;
    /// The packed form of a `Score` in a move.
    type Weight: Copy + Send + Sync;
    /// What the solver gives for a move and gets from a lookup.
    type Score: Copy;

    /// No walk completes.
    fn no_walk(self) -> Self::Cell;
    /// A walk that ends here.
    fn complete(self) -> Self::Cell;
    /// At least the value of every walk.
    fn most(self) -> Self::Cell;

    /// Pack the score of a move. If the weight cannot hold it exactly, the weight must be worth at
    /// least as much.
    fn weight(self, score: Self::Score) -> Self::Weight;

    fn earn(self, cell: Self::Cell, weight: Self::Weight) -> Self::Cell;
    fn better(self, a: Self::Cell, b: Self::Cell) -> Self::Cell;
    fn worse(self, a: Self::Cell, b: Self::Cell) -> Self::Cell;

    fn is_at_least(self, a: Self::Weight, b: Self::Weight) -> bool;

    /// Whether no walk of `moves` moves can make `no_walk` look like a score.
    fn has_headroom(self, moves: usize, weights: impl Iterator<Item = Self::Weight>) -> bool;

    /// `None` for `no_walk`.
    fn score(self, cell: Self::Cell) -> Option<Self::Score>;

    /// Raise each cell of `row` to the value next to it in `from` plus `weight`. This is the hot
    /// loop of the fill. An encoding can replace it with vector instructions. Both slices must have
    /// the same length.
    #[inline]
    fn raise(self, row: &mut [Self::Cell], from: &[Self::Cell], weight: Self::Weight) {
        let raise = |row: &mut [Self::Cell], from: &[Self::Cell]| {
            for (cell, &value) in row.iter_mut().zip(from) {
                *cell = self.better(*cell, self.earn(value, weight));
            }
        };
        // With equal lengths, the compiler counts the blocks only once.
        let from = &from[..row.len()];
        let Some(last) = from.last_chunk::<BLOCK>() else {
            raise(row, from);
            return;
        };
        let (blocks, rest) = row.as_chunks_mut::<BLOCK>();
        let is_whole = rest.is_empty();
        for (block, from) in blocks.iter_mut().zip(from.as_chunks::<BLOCK>().0) {
            raise(block, from);
        }
        // The last block overlaps the one before it. Raising a cell twice changes nothing.
        if !is_whole && let Some(block) = row.last_chunk_mut::<BLOCK>() {
            raise(block, last);
        }
    }

    /// `raise` for a block of a move with two outcomes. Each cell gets the worse one.
    #[inline]
    fn raise_to_worse(
        self,
        row: &mut [Self::Cell; BLOCK],
        a: (&[Self::Cell; BLOCK], Self::Weight),
        b: (&[Self::Cell; BLOCK], Self::Weight),
    ) {
        for ((cell, &x), &y) in row.iter_mut().zip(a.0).zip(b.0) {
            *cell = self.better(*cell, self.worse(self.earn(x, a.1), self.earn(y, b.1)));
        }
    }
}

/// An encoding with one score in each cell. `Growing::best_walk` finds a walk by its score. The cells
/// of `FourPoints` have the best scores of four different walks, so no single walk has them.
pub trait OneScore: Encoding<Cell: Eq> {}
impl OneScore for Points {}
impl OneScore for Capped {}

/// An `i32` that can be negative.
#[derive(Clone, Copy, Debug)]
pub struct Points;

const LEAST: i32 = -1_000_000_000;

impl Encoding for Points {
    type Cell = i32;
    type Weight = i32;
    type Score = i32;

    fn no_walk(self) -> i32 {
        LEAST
    }

    fn complete(self) -> i32 {
        0
    }

    fn most(self) -> i32 {
        -LEAST
    }

    fn weight(self, score: i32) -> i32 {
        score
    }

    fn earn(self, cell: i32, weight: i32) -> i32 {
        cell + weight
    }

    fn better(self, a: i32, b: i32) -> i32 {
        a.max(b)
    }

    fn worse(self, a: i32, b: i32) -> i32 {
        a.min(b)
    }

    fn is_at_least(self, a: i32, b: i32) -> bool {
        a >= b
    }

    /// The sum of the weights of a walk stays below a third of `LEAST`, so `score` can tell the two
    /// kinds of cells apart at a half.
    fn has_headroom(self, moves: usize, weights: impl Iterator<Item = i32>) -> bool {
        let largest = weights.map(i32::unsigned_abs).max();
        u64::from(largest.unwrap_or(0)) * (moves as u64) < u64::from(LEAST.unsigned_abs()) / 3
    }

    fn score(self, cell: i32) -> Option<i32> {
        (cell >= LEAST / 2).then_some(cell)
    }
}

/// A `u16` that counts up to `cap` and stops there.
#[derive(Clone, Copy, Debug)]
pub struct Capped {
    pub cap: u16,
}

impl Capped {
    fn offset(self) -> u16 {
        u16::MAX - self.cap
    }
}

impl Encoding for Capped {
    type Cell = u16;
    type Weight = u16;
    type Score = i32;

    fn no_walk(self) -> u16 {
        0
    }

    /// This is 1 if the cap is `u16::MAX`, because 0 is taken. The bound is then one too high.
    fn complete(self) -> u16 {
        self.offset().max(1)
    }

    fn most(self) -> u16 {
        u16::MAX
    }

    /// A score above the cap reaches it from every cell, so it counts as the cap. A negative
    /// score counts as 0, which can only raise the bound.
    fn weight(self, score: i32) -> u16 {
        score.clamp(0, i32::from(self.cap)) as u16
    }

    fn earn(self, cell: u16, weight: u16) -> u16 {
        // With an early return for 0, LLVM handles the cells one at a time.
        let earned = cell.saturating_add(weight);
        if cell == 0 { 0 } else { earned }
    }

    fn better(self, a: u16, b: u16) -> u16 {
        a.max(b)
    }

    fn worse(self, a: u16, b: u16) -> u16 {
        a.min(b)
    }

    fn is_at_least(self, a: u16, b: u16) -> bool {
        a >= b
    }

    /// `earn` leaves `no_walk` as it is.
    fn has_headroom(self, _: usize, _: impl Iterator<Item = u16>) -> bool {
        true
    }

    fn score(self, cell: u16) -> Option<i32> {
        (cell != 0).then(|| i32::from(cell - self.offset()))
    }
}

/// Four independent `Points` for each cell, for four questions about the same walks.
#[derive(Clone, Copy, Debug)]
pub struct FourPoints;

impl Encoding for FourPoints {
    type Cell = [i32; 4];
    type Weight = [i32; 4];
    type Score = [i32; 4];

    fn no_walk(self) -> [i32; 4] {
        [LEAST; 4]
    }

    fn complete(self) -> [i32; 4] {
        [0; 4]
    }

    fn most(self) -> [i32; 4] {
        [-LEAST; 4]
    }

    fn weight(self, score: [i32; 4]) -> [i32; 4] {
        score
    }

    fn earn(self, cell: [i32; 4], weight: [i32; 4]) -> [i32; 4] {
        std::array::from_fn(|i| cell[i] + weight[i])
    }

    fn better(self, a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
        std::array::from_fn(|i| a[i].max(b[i]))
    }

    fn worse(self, a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
        std::array::from_fn(|i| a[i].min(b[i]))
    }

    fn is_at_least(self, a: [i32; 4], b: [i32; 4]) -> bool {
        a.iter().zip(b).all(|(&a, b)| a >= b)
    }

    fn has_headroom(self, moves: usize, weights: impl Iterator<Item = [i32; 4]>) -> bool {
        Points.has_headroom(moves, weights.flatten())
    }

    /// Whether a walk exists does not depend on the weights, so all lanes agree.
    fn score(self, cell: [i32; 4]) -> Option<[i32; 4]> {
        Points.score(cell[0]).map(|_| cell)
    }
}
