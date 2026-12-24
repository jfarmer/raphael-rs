use crate::tropical::graph::NodeId;
use rayon::prelude::*;
use std::collections::TryReserveError;

/// The dimensions of one length of a `LengthTable`.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    width: usize,
    size: usize,
}

impl Shape {
    /// Return `None` if the number of values overflows.
    pub fn new(nodes: usize, width: usize) -> Option<Self> {
        let size = nodes.checked_mul(width)?;
        Some(Self { width, size })
    }

    /// The number of values.
    pub fn size(self) -> usize {
        self.size
    }
}

/// One row of values for each node and each path length. Every length has its own allocation, so
/// that freeing the longest lengths never allocates or moves the others.
pub(super) struct LengthTable<T> {
    shape: Shape,
    lengths: Vec<Vec<T>>,
}

impl<T: Copy + Send + Sync> LengthTable<T> {
    pub fn new(shape: Shape) -> Self {
        Self {
            shape,
            lengths: Vec::new(),
        }
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// The number of lengths. The longest one is `count() - 1`.
    pub fn count(&self) -> usize {
        self.lengths.len()
    }

    pub fn bytes(&self) -> usize {
        self.count() * self.shape.size * size_of::<T>()
    }

    /// Add the next length. `fill` gets the shorter lengths, a node and its new row, where every
    /// value is `initial`.
    pub fn add(
        &mut self,
        initial: T,
        fill: impl Fn(&Self, NodeId, &mut [T]) + Sync,
    ) -> Result<(), TryReserveError> {
        self.lengths.try_reserve(1)?;
        let mut values = Vec::new();
        values.try_reserve_exact(self.shape.size)?;
        values.resize(self.shape.size, initial);
        values
            .par_chunks_mut(self.shape.width)
            .enumerate()
            .for_each(|(id, row)| fill(self, NodeId(id), row));
        self.lengths.push(values);
        Ok(())
    }

    /// Free the lengths above `end`.
    pub fn shorten_to(&mut self, end: usize) {
        self.lengths.truncate(end + 1);
    }

    #[inline]
    pub fn row(&self, length: usize, NodeId(id): NodeId) -> &[T] {
        &self.lengths[length][id * self.shape.width..][..self.shape.width]
    }
}
