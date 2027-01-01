//! One unit is five points of durability.
use tropical_algebra::number::Number;

/// `durability.div_ceil(5)`. This can be 1 too high from 43688, which only loosens a bound.
#[inline]
pub(super) fn durability_units<N: Number>(durability: N) -> N {
    ((durability + 4) * 26215) >> 17
}

#[test]
fn durability_units_round_up() {
    for durability in 0..=i32::from(u16::MAX) {
        let expected = (durability as u32).div_ceil(5) as i32;
        let units = durability_units(durability);
        assert!(units == expected || (durability >= 43_688 && units == expected + 1));
    }
}
