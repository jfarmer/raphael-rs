//! A range of columns. Strips from `covering` start at a multiple of the SIMD width and have such a
//! width, so that whole blocks of two strips line up.
pub const W: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strip {
    lo: usize,
    width: usize,
}

impl Strip {
    /// The columns `0..width`. Rows are filled fastest if `width` is a multiple of `W`.
    ///
    /// # Panics
    ///
    /// Panics if there are no columns.
    pub fn first(width: usize) -> Self {
        assert!(width > 0);
        Self { lo: 0, width }
    }

    /// The columns from `lo` rounded down to at least `high`, or one block.
    ///
    /// # Panics
    ///
    /// Panics if the number of columns does not fit in a `usize`.
    pub fn covering(lo: usize, high: usize) -> Self {
        let lo = lo / W * W;
        let blocks = (lo.max(high) - lo) / W + 1;
        let width = blocks.checked_mul(W).expect("the width fits");
        Self { lo, width }
    }

    /// The columns from the first one of both strips to the last one.
    ///
    /// # Panics
    ///
    /// Panics if the number of columns does not fit in a `usize`.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let lo = self.lo.min(other.lo);
        // The column after the last one may not fit in a `usize`.
        let last = |strip: Self| strip.lo + (strip.width - 1);
        let width = (last(self).max(last(other)) - lo).checked_add(1);
        Self {
            lo,
            width: width.expect("the width fits"),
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

#[test]
fn strips_can_have_the_last_column() {
    let last = Strip::covering(usize::MAX, usize::MAX);
    assert_eq!((last.lo(), last.width()), (usize::MAX - 7, W));
    let both = last.union(Strip::covering(usize::MAX - 15, usize::MAX - 15));
    assert_eq!((both.lo(), both.width()), (usize::MAX - 15, 2 * W));
    assert!(both.contains(usize::MAX));
}
