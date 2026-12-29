use bytemuck::Zeroable;
use dp_tables::row::{Block, Value, WholeMove, WholeRows, raise_blocks};
use std::ops::{AddAssign, Mul};
use wide::u16x8;

/// A cell of the table: whether the craft can finish from a state, and an upper bound on
/// the quality that it can still add. `Scale` converts a cell to quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Zeroable)]
#[repr(transparent)]
pub(super) struct Code(u16);

impl Code {
    pub(super) const CANNOT_FINISH: Self = Self(0);
    /// The target quality or more.
    pub(super) const TARGET: Self = Self(u16::MAX);
}

impl AddAssign for Code {
    #[inline]
    fn add_assign(&mut self, other: Self) {
        self.0 = self.0.max(other.0);
    }
}

impl Mul<u16> for Code {
    type Output = Self;

    #[inline]
    fn mul(self, quality: u16) -> Self {
        match self {
            Self::CANNOT_FINISH => self,
            Self(code) => Self(code.saturating_add(quality)),
        }
    }
}

impl Value for Code {
    /// The quality that an action adds.
    type Weight = u16;

    #[inline]
    fn worse(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }

    // In `values`, the cells that can finish come first, because they need less progress.
    #[inline]
    fn raise(cells: &mut [Self], values: &[Self], quality: u16) {
        let added = u16x8::splat(quality);
        let store = |cells: &mut Block<Self>, codes: u16x8| {
            *cells = lanes(cells).max(codes).to_array().map(Self);
        };
        if quality == 0 {
            // Skip the addition, because most actions add no quality.
            raise_blocks(cells, values, quality, |to, from| store(to, lanes(from)));
        } else if values.last() != Some(&Self::CANNOT_FINISH) {
            debug_assert!(!values.contains(&Self::CANNOT_FINISH));
            raise_blocks(cells, values, quality, |to, from| {
                store(to, lanes(from).saturating_add(added));
            });
        } else {
            raise_blocks(cells, values, quality, |to, from| {
                store(to, before(lanes(from), added));
            });
        }
    }

    #[inline]
    fn raise_tile<const N: usize, const ONE: bool>(
        cells: &mut [Block<Self>; N],
        moves: &[WholeMove<u16>],
        layers: &[WholeRows<'_, Self>],
        at: usize,
    ) {
        let mut best = cells.each_ref().map(lanes);
        for m in moves {
            let values: &[Block<Self>; N] = m.read(layers, at);
            let added = u16x8::splat(m.weight);
            for i in 0..N {
                let codes = lanes(&values[i]);
                best[i] = best[i].max(if ONE { codes } else { before(codes, added) });
            }
        }
        *cells = best.map(|codes| codes.to_array().map(Self));
    }

    #[inline]
    fn raise_to_worse(cells: &mut Block<Self>, a: (&Block<Self>, u16), b: (&Block<Self>, u16)) {
        let [a, b] = [a, b].map(|(codes, added)| before(lanes(codes), u16x8::splat(added)));
        *cells = lanes(cells).max(a.min(b)).to_array().map(Self);
    }
}

// LLVM handles the cells of a single block one at a time without these vectors, because of the
// check for `CANNOT_FINISH`.
#[inline]
fn lanes(codes: &Block<Code>) -> u16x8 {
    u16x8::new(codes.map(|Code(code)| code))
}

/// Multiply each code by `quality`.
#[inline]
fn before(codes: u16x8, quality: u16x8) -> u16x8 {
    let cannot_finish = codes.simd_eq(u16x8::splat(Code::CANNOT_FINISH.0));
    !cannot_finish & codes.saturating_add(quality)
}

/// The codes for a target quality. A finish without more quality is `u16::MAX - target`,
/// so that the target is `u16::MAX`. If the target is `u16::MAX`, that finish is 1 instead,
/// because 0 is taken. Every bound below the target is then one point too high.
///
/// Keeping `finish` and `quality` in one type makes formal verification easier, because both
/// must use the same target.
#[derive(Clone, Copy)]
pub(super) struct Scale {
    pub(super) target: u16,
}

impl Scale {
    fn offset(self) -> u16 {
        u16::MAX - self.target
    }

    pub(super) fn finish(self) -> Code {
        Code(self.offset().max(1))
    }

    /// Return `None` if the craft cannot finish. The code must come from this scale.
    #[inline]
    pub(super) fn quality(self, code: Code) -> Option<u32> {
        match code {
            Code::CANNOT_FINISH => None,
            // This cannot underflow, because other codes are not below `finish`.
            Code(code) => Some(u32::from(code - self.offset())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dp_tables::{
        row::{End, Rows},
        strip::Strip,
    };

    #[test]
    fn packed_updates_match_a_cell_at_a_time_across_strip_boundaries() {
        // Include states that cannot finish and sums that saturate.
        let row = [
            5, 12, 65500, 65535, 6, 8, 7, 99, 8, 65534, 9, 6, 5, 70, 7, 6,
        ];
        for finishable in [0, 3, 8, 12, 16] {
            let mut src = row;
            src[finishable..].fill(0);
            // At the first target, the lowest code is 5, which is also the smallest one in `row`.
            for target in [u16::MAX - 5, u16::MAX] {
                check_packed_updates(src, target);
            }
        }
    }

    fn check_packed_updates(src: [u16; 16], target: u16) {
        let finish = Scale { target }.finish();
        let start: [u16; 24] = std::array::from_fn(|i| if i % 3 == 0 { 7 } else { 0 });
        // Each earlier case: `low`, the first source column, the gain and quality of the arc, and the
        // expected cells.
        let mut others: Vec<(usize, usize, [u16; 2], [u16; 24])> = Vec::new();
        for (low, from) in [(0, 0), (8, 0), (8, 8), (16, 8)] {
            for gain in [0, 1, 3, 8, 11, 24] {
                for quality in [0, 1, 100] {
                    let mut dst = start.map(Code);
                    let mut expected = start;
                    for (i, cell) in expected.iter_mut().enumerate() {
                        let demand = low + i;
                        let remaining = demand.saturating_sub(usize::from(gain));
                        if remaining < from {
                            *cell = u16::MAX;
                        } else if let Some(&suffix) = src.get(remaining - from) {
                            let terminal = gain > 0 && remaining == 0;
                            let value = suffix.max(if terminal { finish.0 } else { 0 });
                            if value != 0 {
                                *cell = (*cell).max(value.saturating_add(quality));
                            }
                        }
                    }
                    let cells = &src.map(Code);
                    let to = Strip::covering(low, low + start.len() - 1);
                    let source = |first: usize, [gain, quality]: [u16; 2]| {
                        let from = Strip::covering(first, first + cells.len() - 1);
                        let rows =
                            Rows::new(cells, cells.len(), from, to, Some(finish), Code::TARGET);
                        let end = if gain > 0 {
                            End::Allowed
                        } else {
                            End::Forbidden
                        };
                        rows.source(0, gain, quality, end)
                    };
                    let added = [gain, quality];
                    others.push((low, from, added, expected));
                    for &(_, first, other, cells) in others.iter().filter(|other| other.0 == low) {
                        let mut raised = start.map(Code);
                        source(from, added).relax_worse(source(first, other), &mut raised);
                        let smaller = std::array::from_fn(|i| Code(expected[i].min(cells[i])));
                        assert_eq!(
                            raised, smaller,
                            "low={low}, from={from}, {gain} {}",
                            other[0]
                        );
                    }
                    source(from, added).relax(&mut dst);
                    assert_eq!(
                        dst,
                        expected.map(Code),
                        "low={low}, from={from}, gain={gain}, quality={quality}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_scale_covers_every_quality_up_to_its_target() {
        for target in [0, 1, 1000, u16::MAX - 1, u16::MAX] {
            let scale = Scale { target };
            // Only the largest target has no room for `CANNOT_FINISH`.
            let excess = u32::from(target == u16::MAX);
            assert_eq!(scale.quality(Code::CANNOT_FINISH), None);
            assert_eq!(scale.quality(Code::TARGET), Some(u32::from(target)));
            for quality in 0..=target {
                let bound = scale.quality(scale.finish() * quality).unwrap();
                assert_eq!(bound, (u32::from(quality) + excess).min(u32::from(target)));
            }
        }
    }
}
