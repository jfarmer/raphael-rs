//! Fill one row of a table. Each cell gets the best over all moves of an earlier cell joined with
//! the weight of the move.
use crate::strip::{Strip, W};
use std::ops::{AddAssign, Mul};
use tropical_algebra::MaxPlus;
use wide::i32x4;

/// The value of a cell. `+=` keeps the better one of two values, and `*` joins the value with the
/// weight of a move that leads to the cell.
///
/// `+=` must be a maximum, because a cell can be raised to the same value twice.
pub trait Value:
    Copy + PartialEq + Send + Sync + AddAssign + Mul<Self::Weight, Output = Self>
{
    type Weight: Copy;

    #[must_use]
    fn worse(self, other: Self) -> Self;

    /// Raise each cell to the value next to it in `values`, joined with `weight`. Both slices must
    /// have the same length.
    #[inline]
    fn raise(cells: &mut [Self], values: &[Self], weight: Self::Weight) {
        raise_blocks(cells, values, weight, |cells, values| {
            for (cell, &value) in cells.iter_mut().zip(values) {
                *cell += value * weight;
            }
        });
    }

    /// Raise each cell to the worse one of the values next to it in `a` and `b`, each joined with
    /// its weight.
    #[inline]
    fn raise_to_worse(
        cells: &mut Block<Self>,
        a: (&Block<Self>, Self::Weight),
        b: (&Block<Self>, Self::Weight),
    ) {
        for ((cell, &x), &y) in cells.iter_mut().zip(a.0).zip(b.0) {
            *cell += (x * a.1).worse(y * b.1);
        }
    }
}

// Each SIMD lane is an independent value. `Ord::min` would pick one whole vector.
macro_rules! max_plus_value {
    ($ty:ty) => {
        impl Value for MaxPlus<$ty> {
            type Weight = Self;

            #[inline]
            fn worse(self, other: Self) -> Self {
                Self(self.0.min(other.0))
            }
        }
    };
}

max_plus_value!(i32);
max_plus_value!(i32x4);

/// The values that a move gives to the columns of a row. The move gives nothing to the columns
/// after `cells`.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a, V: Value> {
    /// The number of columns before those of `cells`.
    covered: usize,
    /// The value for each of these columns. It includes the weight of the move.
    covered_value: V,
    /// The earlier cells for the next columns.
    cells: &'a [V],
    weight: V::Weight,
}

impl<'a, V: Value> Source<'a, V> {
    /// The values from an earlier row with the same columns, which begin with column 0. The move
    /// covers `gain` columns, so column `c` reads column `c - gain`.
    ///
    /// # Panics
    ///
    /// Panics if `cells` is empty.
    #[inline]
    pub fn shifted(cells: &'a [V], gain: usize, weight: V::Weight) -> Self {
        let covered = gain.min(cells.len());
        Self {
            covered,
            covered_value: cells[0] * weight,
            cells: &cells[..cells.len() - covered],
            weight,
        }
    }

    /// The column after the last one with a value.
    fn end(&self) -> usize {
        self.covered + self.cells.len()
    }

    fn value(&self, column: usize) -> V {
        column
            .checked_sub(self.covered)
            .map_or(self.covered_value, |i| self.cells[i] * self.weight)
    }

    /// Raise each cell of `row` to the value of the move.
    #[inline]
    pub fn relax(self, row: &mut [V]) {
        let (covered, others) = row.split_at_mut(self.covered);
        // Most moves cover no columns.
        if !covered.is_empty() {
            raise_all(covered, self.covered_value);
        }
        V::raise(&mut others[..self.cells.len()], self.cells, self.weight);
    }

    /// Raise each cell of `row` to the worse value of the two moves.
    // Many tables have no pairs.
    #[cold]
    #[inline(never)]
    pub fn relax_worse(self, other: Self, row: &mut [V]) {
        // From this column on, one of the moves gives nothing.
        let end = self.end().min(other.end());
        let first = self.covered.max(other.covered).min(end);
        let (covered, others) = row[..end].split_at_mut(first);
        for (column, cell) in covered.iter_mut().enumerate() {
            *cell += self.value(column).worse(other.value(column));
        }
        // If a move covers all columns up to `end`, `others` is empty.
        let [a, b] = [&self, &other].map(|s| &s.cells[first.saturating_sub(s.covered)..]);
        let [a, b] = [a, b].map(|cells| &cells[..end - first]);
        let raise = |cells: &mut Block<V>, x: &Block<V>, y: &Block<V>| {
            V::raise_to_worse(cells, (x, self.weight), (y, other.weight));
        };
        let (Some(last_a), Some(last_b)) = (a.last_chunk(), b.last_chunk()) else {
            for ((cell, &x), &y) in others.iter_mut().zip(a).zip(b) {
                *cell += (x * self.weight).worse(y * other.weight);
            }
            return;
        };
        let (blocks, rest) = others.as_chunks_mut();
        let is_whole = rest.is_empty();
        for ((cells, x), y) in blocks.iter_mut().zip(a.as_chunks().0).zip(b.as_chunks().0) {
            raise(cells, x, y);
        }
        if !is_whole && let Some(cells) = others.last_chunk_mut() {
            raise(cells, last_a, last_b);
        }
    }
}

/// A row of an earlier layer that stores only the columns of a `Strip`.
#[derive(Clone, Copy, Debug)]
pub struct PartialRow<'a, V> {
    /// The column of the first cell.
    pub first: usize,
    pub cells: &'a [V],
}

/// The values that a `PartialRow` does not store.
#[derive(Clone, Copy, Debug)]
pub struct Unstored<V> {
    /// The value at the end of a walk, when no column is left. A move that covers no columns does
    /// not get this value, so it cannot be the last one.
    pub end: V,
    /// The value of the columns before the first one of a layer.
    pub before: V,
}

impl<'a, V: Value> PartialRow<'a, V> {
    /// The values that a move gives to a row with the columns of `to`, which must not begin before
    /// this row. Otherwise the values can be too low. The move covers `gain` columns, so column `c`
    /// reads column `c - gain` of this row.
    ///
    /// # Panics
    ///
    /// Panics if `cells` is empty.
    #[inline]
    pub fn source(
        self,
        to: Strip,
        gain: usize,
        weight: V::Weight,
        unstored: Unstored<V>,
    ) -> Source<'a, V> {
        let (first, width) = (to.lo(), to.width());
        let len = self.cells.len();
        if gain == 0 {
            let cells = &self.cells[(first - self.first).min(len)..];
            return Source {
                covered: 0,
                covered_value: unstored.before,
                cells: &cells[..cells.len().min(width)],
                weight,
            };
        }
        let shift = self.first + gain;
        let (covered_value, cut) = if self.first == 0 {
            let mut value = self.cells[0];
            value += unstored.end;
            // Column `gain` also reads column 0, so it gets the same value.
            (value * weight, shift + 1)
        } else {
            (unstored.before * weight, shift)
        };
        let covered = cut.saturating_sub(first).min(width);
        let start = (first.max(cut) - shift).min(len);
        let size = (width - covered).min(len - start);
        Source {
            covered,
            covered_value,
            cells: &self.cells[start..start + size],
            weight,
        }
    }
}

/// Whether a walk can end with a move. It ends only if the move covers all columns that are left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum End {
    Allowed,
    Forbidden,
}

/// The rows of an earlier layer, as the moves to a row of `width` columns read them.
#[derive(Clone, Copy, Debug)]
pub struct Rows<'a, V> {
    cells: &'a [V],
    /// The number of columns of each row in `cells`.
    len: usize,
    /// The value of the columns before the first one of these rows, or `None` if that is column 0.
    before: Option<V>,
    /// The value of a walk that ends in this layer, or `None` if no walk can or these rows do not
    /// have column 0.
    end: Option<V>,
    /// The number of columns of these rows before the first one of the new row.
    offset: usize,
    width: usize,
    /// Whether every move only shifts a row. This needs rows with the same columns, which begin with
    /// column 0, and a layer in which no walk ends.
    only_shifts: bool,
}

impl<'a, V: Value> Rows<'a, V> {
    /// `cells` has rows with the columns of `from`. `to` must not begin before `from`. Otherwise the
    /// values of a move can be too low. `before` is the value of the columns before `from`.
    pub fn new(cells: &'a [V], from: Strip, to: Strip, end: Option<V>, before: V) -> Self {
        let has_first = from.lo() == 0;
        Self {
            cells,
            len: from.width(),
            before: (!has_first).then_some(before),
            end: end.filter(|_| has_first),
            offset: to.lo() - from.lo(),
            width: to.width(),
            only_shifts: has_first && from == to && end.is_none(),
        }
    }

    /// The values that a move to `row` gives. The move covers `gain` columns, so column `c` reads
    /// column `c - gain` of `row`. If `end` allows it, a walk that has covered all columns can end
    /// with the move.
    // This is called at three places, so the compiler does not inline it by itself.
    #[inline(always)]
    pub fn source(&self, row: usize, gain: usize, weight: V::Weight, end: End) -> Source<'a, V> {
        let row = &self.cells[row * self.len..][..self.len];
        if self.only_shifts {
            return Source::shifted(row, gain, weight);
        }
        // Most moves cover no columns.
        if gain == 0 && end == End::Forbidden {
            let start = self.offset.min(row.len());
            let size = self.width.min(row.len() - start);
            return Source {
                covered: 0,
                covered_value: row[0],
                cells: &row[start..start + size],
                weight,
            };
        }
        let end = match end {
            End::Allowed => self.end,
            End::Forbidden => None,
        };
        // If a walk can end here, column `gain` gets the same value as the columns before it.
        let covered = gain + usize::from(end.is_some());
        if covered <= self.offset {
            let start = (self.offset - gain).min(row.len());
            let size = self.width.min(row.len() - start);
            return Source {
                covered: 0,
                covered_value: row[0],
                cells: &row[start..start + size],
                weight,
            };
        }
        let value = match end {
            Some(end) => {
                let mut value = row[0];
                value += end;
                value
            }
            None => self.before.unwrap_or(row[0]),
        };
        let start = covered - gain;
        let covered = (covered - self.offset).min(self.width);
        let size = (self.width - covered).min(row.len() - start);
        Source {
            covered,
            covered_value: value * weight,
            cells: &row[start..start + size],
            weight,
        }
    }
}

/// The cells that are raised together.
pub type Block<V> = [V; W];

/// Raise each cell to the value next to it, joined with `weight`. `raise_block` does this for a
/// block. Both slices must have the same length.
#[inline]
pub fn raise_blocks<V: Value>(
    cells: &mut [V],
    values: &[V],
    weight: V::Weight,
    raise_block: impl Fn(&mut Block<V>, &Block<V>),
) {
    // With equal lengths, the compiler counts the blocks only once.
    let values = &values[..cells.len()];
    let Some(last) = values.last_chunk() else {
        for (cell, &value) in cells.iter_mut().zip(values) {
            *cell += value * weight;
        }
        return;
    };
    let (blocks, rest) = cells.as_chunks_mut();
    let is_whole = rest.is_empty();
    for (block, values) in blocks.iter_mut().zip(values.as_chunks().0) {
        raise_block(block, values);
    }
    // The last block overlaps the one before it. Raising a cell twice changes nothing.
    if !is_whole && let Some(block) = cells.last_chunk_mut() {
        raise_block(block, last);
    }
}

#[inline]
fn raise_all<V: Value>(cells: &mut [V], value: V) {
    let raise = |cells: &mut [V]| cells.iter_mut().for_each(|cell| *cell += value);
    let (blocks, rest) = cells.as_chunks_mut::<W>();
    if blocks.is_empty() {
        raise(rest);
        return;
    }
    let is_whole = rest.is_empty();
    for block in blocks {
        raise(block);
    }
    if !is_whole && let Some(block) = cells.last_chunk_mut::<W>() {
        raise(block);
    }
}

#[test]
fn a_move_reads_a_partial_row_a_column_at_a_time() {
    let cells = std::array::from_fn::<_, 16, _>(|i| MaxPlus(100 - i as i32));
    let unstored = Unstored {
        end: MaxPlus(150),
        before: MaxPlus(200),
    };
    let weight = MaxPlus(-7);
    for first in [0, 8, 16] {
        for low in [first, first + 8, first + 40] {
            for gain in [0, 1, 7, 8, 20, 60] {
                let row = PartialRow {
                    first,
                    cells: &cells,
                };
                let to = Strip::covering(low, low + 23);
                let mut raised = [MaxPlus(-1000); 24];
                row.source(to, gain, weight, unstored).relax(&mut raised);
                for (column, value) in (low..).zip(raised) {
                    let left = column.saturating_sub(gain);
                    let expected = match left.checked_sub(first) {
                        None => 200 - 7,
                        Some(0) if first == 0 && gain > 0 => 150 - 7,
                        Some(i) => cells.get(i).map_or(-1000, |MaxPlus(value)| value - 7),
                    };
                    assert_eq!(value, MaxPlus(expected), "{first} {low} {gain} {column}");
                }
            }
        }
    }
}
