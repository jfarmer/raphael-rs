//! Which cells a table has.
use crate::BLOCK;

/// The demands of one layer. Strips from `covering` have whole blocks that line up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Strip {
    lo: usize,
    width: usize,
}

impl Strip {
    /// The demands from 0 to `last`.
    pub fn up_to(last: usize) -> Self {
        Self {
            lo: 0,
            width: last + 1,
        }
    }

    /// The demands from `lo` rounded down to at least `high`, or one block.
    pub fn covering(lo: usize, high: usize) -> Self {
        let lo = lo / BLOCK * BLOCK;
        let blocks = (lo.max(high) - lo) / BLOCK + 1;
        let width = blocks * BLOCK;
        Self { lo, width }
    }

    #[inline]
    pub fn lo(self) -> usize {
        self.lo
    }

    #[inline]
    pub fn width(self) -> usize {
        self.width
    }
}
