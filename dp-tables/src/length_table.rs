use crate::memory::OutOfMemory;
use bytemuck::{Zeroable, allocation::try_zeroed_vec};
use rayon::prelude::*;

/// The index of a node. Each table can number its nodes in its own way.
#[derive(Clone, Copy, Debug, Default, PartialOrd, Ord, PartialEq, Eq)]
#[repr(transparent)]
pub struct NodeId(pub usize);

/// The dimensions of one length of a `LengthTable` in which no nodes share a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub nodes: usize,
    /// The number of values in the row of a node.
    pub width: usize,
}

impl Shape {
    /// The number of values, or `None` if it overflows.
    pub fn size(self) -> Option<usize> {
        self.nodes.checked_mul(self.width)
    }
}

/// Rows of values for each path length. Each node reads one row, and nodes can share a row. Every
/// length has its own allocation, so that freeing the longest lengths never allocates or moves the
/// others.
pub struct LengthTable<T> {
    width: usize,
    size: usize,
    /// The node for which each row is filled.
    owners: Vec<NodeId>,
    /// The row that each node reads, or `None` if node `i` reads row `i`.
    rows: Option<Vec<usize>>,
    lengths: Vec<Vec<T>>,
}

impl<T: Copy + Send + Sync + Zeroable> LengthTable<T> {
    /// Each node reads the row that is filled for `owner(node)`. `fill_first` fills each row of
    /// length 0.
    ///
    /// # Panics
    ///
    /// Panics if the shape has no columns, or if an owner is not in the shape.
    pub fn new(
        shape: Shape,
        owner: impl Fn(NodeId) -> NodeId,
        fill_first: impl Fn(&mut [T]) + Sync,
    ) -> Result<Self, OutOfMemory> {
        let mut owners = Vec::new();
        let mut row_of = vec![None; shape.nodes];
        let rows: Vec<_> = (0..shape.nodes)
            .map(|id| {
                let NodeId(owner) = owner(NodeId(id));
                *row_of[owner].get_or_insert_with(|| {
                    owners.push(NodeId(owner));
                    owners.len() - 1
                })
            })
            .collect();
        let size = owners.len().checked_mul(shape.width);
        let mut table = Self {
            width: shape.width,
            size: size.ok_or(OutOfMemory)?,
            // Without shared rows, the rows are in the order of the nodes.
            rows: (owners.len() < shape.nodes).then_some(rows),
            owners,
            lengths: Vec::new(),
        };
        table.add(|_, _, row| fill_first(row))?;
        Ok(table)
    }

    /// The number of values of each length.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The number of lengths. The longest one is `count() - 1`.
    pub fn count(&self) -> usize {
        self.lengths.len()
    }

    pub fn bytes(&self) -> usize {
        self.count() * self.size * size_of::<T>()
    }

    /// Add the next length. `fill` gets the shorter lengths, the owner of a row and its new row,
    /// which it must fill.
    pub(crate) fn add(
        &mut self,
        fill: impl Fn(&Self, NodeId, &mut [T]) + Sync,
    ) -> Result<(), OutOfMemory> {
        self.lengths.try_reserve(1)?;
        // Native programs get zeroed memory from the operating system. Writing the initial values of
        // all rows here would move the first rows out of the cache before they are filled.
        let mut values = try_zeroed_vec(self.size).map_err(|()| OutOfMemory)?;
        values
            .par_chunks_mut(self.width)
            .zip(&self.owners)
            .for_each(|(row, &owner)| fill(self, owner, row));
        self.lengths.push(values);
        Ok(())
    }

    /// Free the lengths above `end`.
    pub fn shorten_to(&mut self, end: usize) {
        self.lengths.truncate(end + 1);
    }

    /// # Panics
    ///
    /// Panics if the table does not have the length.
    #[inline]
    pub fn row(&self, length: usize, NodeId(id): NodeId) -> &[T] {
        let row = self.rows.as_ref().map_or(id, |rows| rows[id]);
        &self.lengths[length][row * self.width..][..self.width]
    }
}
