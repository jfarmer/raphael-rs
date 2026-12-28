//! A range of columns. The width is a multiple of the SIMD width and
//! every strip starts at such a multiple, so that whole blocks of two strips
//! line up.
pub const W: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strip {
    lo: usize,
    width: usize,
}

impl Strip {
    /// The columns from `lo` rounded down to at least `high`, or one block.
    pub fn covering(lo: usize, high: usize) -> Self {
        let lo = lo / W * W;
        let width = (lo.max(high) + 1 - lo).next_multiple_of(W);
        Self { lo, width }
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let lo = self.lo.min(other.lo);
        let end = (self.lo + self.width).max(other.lo + other.width);
        Self {
            lo,
            width: end - lo,
        }
    }

    #[inline]
    pub fn lo(self) -> usize {
        self.lo
    }

    #[inline]
    pub fn width(self) -> usize {
        self.width
    }

    #[inline]
    pub fn contains(self, column: usize) -> bool {
        column >= self.lo && column - self.lo < self.width
    }
}
