//! Fill a `LengthTable` from the moves of its nodes. The value of a cell is the best over all moves
//! of the value of the move joined with an earlier cell.
use crate::{
    AtomicFlag,
    length_table::{LengthTable, NodeId},
    memory::OutOfMemory,
    row::{Source, Value},
};
use bytemuck::Zeroable;

/// The cells that a move reads, and its weight. Column `c` reads column `c - gain`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Read<N, W> {
    /// This layer must be before the one that is being filled.
    pub layer: usize,
    pub node: N,
    pub gain: usize,
    pub weight: W,
}

pub type ReadOf<R> = Read<<R as Recurrence>::Node, <<R as Recurrence>::Value as Value>::Weight>;

/// The moves of a table. A move leads to a node in an earlier layer.
pub trait Recurrence: Sync {
    type Node: Copy;
    type Value: Value;

    /// The value of a cell before any move.
    const EMPTY: Self::Value;

    fn moves(&self, layer: usize, node: Self::Node) -> impl Iterator<Item = ReadOf<Self>>;

    /// The moves with two outcomes. Each has the worse value of the two.
    fn pairs(&self, _layer: usize, _node: Self::Node) -> impl Iterator<Item = [ReadOf<Self>; 2]> {
        std::iter::empty()
    }
}

/// The layers before the one that is being filled. How they store their cells is up to them.
pub trait Layers<R: Recurrence> {
    /// The values that a move gives to a row of the layer that is being filled.
    ///
    /// `fill_row` calls this once for moves and twice for pairs, so the compiler does not inline it
    /// by itself. As a call, it costs up to 20% more instructions in WebAssembly. Implementations
    /// therefore use `#[inline(always)]`.
    fn read(&self, read: ReadOf<R>) -> Source<'_, R::Value>;
}

#[inline]
pub fn fill_row<R: Recurrence>(
    recurrence: &R,
    layer: usize,
    node: R::Node,
    row: &mut [R::Value],
    earlier: &impl Layers<R>,
) {
    row.fill(R::EMPTY);
    let moves = recurrence.moves(layer, node);
    moves.for_each(|read| earlier.read(read).relax(row));
    for pair in recurrence.pairs(layer, node) {
        let [a, b] = pair.map(|read| earlier.read(read));
        a.relax_worse(b, row);
    }
}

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

impl<V: Value + Zeroable, R: Recurrence<Node = NodeId, Value = V>> Layers<R> for LengthTable<V> {
    #[inline(always)]
    fn read(&self, read: ReadOf<R>) -> Source<'_, V> {
        Source::shifted(self.row(read.layer, read.node), read.gain, read.weight)
    }
}

impl<V: Value + Zeroable> LengthTable<V> {
    /// Add the lengths up to `end`. After an error, the table still has the lengths that were
    /// finished, and another call continues with the next one.
    pub fn extend<R: Recurrence<Node = NodeId, Value = V>>(
        &mut self,
        recurrence: &R,
        end: usize,
        stop: &AtomicFlag,
    ) -> Result<(), FillError> {
        for length in self.count()..=end {
            if stop.is_set() {
                return Err(FillError::Interrupted);
            }
            self.add(|past, node, row| fill_row(recurrence, length, node, row, past))?;
        }
        Ok(())
    }
}
