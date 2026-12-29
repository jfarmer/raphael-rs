//! Performance choices. They determine work and memory.

use std::num::NonZeroUsize;

use raphael_sim::TricksOfTheTrade;

// The pooled table is the first one that fits in TABLE_BYTES. Widen the
// progress columns only after trying blocks of layers.
//
// Widths are in thousandths of base progress. Most actions are a multiple
// of the first. Rapid Synthesis is a multiple of the other two.
// If no table fits at these widths then `model::widths` doubles the last one.
pub(super) const WIDTHS: [i32; 3] = [300, 625, 1250];
const _: () = assert!(WIDTHS[0] < WIDTHS[1] && WIDTHS[1] < WIDTHS[2]);
// CP per budget layer. Layers of 1 CP give a tighter bound but take twice as
// long to fill. With them, 4,411 crafts that fill a table took 20% longer to
// solve. A craft whose cheapest repair restores over 750 durability has no table,
// because some actions then cost less than a layer.
pub(in crate::tropical) const CP_STEP: i32 = 2;
// Most layers in a stored block. A lookup in a block can round the budget up
// by almost the CP of its layers. Blocks are used when single layers do not
// fit, and the smallest block that fits is taken.
// The limit was chosen by measuring 35 setups that need blocks.
pub(super) const BLOCK_LAYERS: NonZeroUsize = NonZeroUsize::new(3).unwrap();
// Heart and Soul must cost more than the 20 CP Tricks refund.
// The two prices control how much extra use the relaxation permits.
// Both were chosen by measurement.
pub(super) const HEART_PRICE: i32 = 34;
pub(super) const INNOVATION_PRICE: i32 = 8;
const _: () = assert!(HEART_PRICE > TricksOfTheTrade::CP_RESTORE as i32);

// Costs are counted in half CP, see `price`.
pub(super) const UNITS_PER_CP: i32 = 2;

// Most effect states in a graph. This stops a large graph before the size of
// its table is known.
pub(super) const GRAPH_LIMIT: usize = 240_000;
pub(super) const MAX_RELAXATIONS: usize = 65;

// Most actions spend durability in pairs of 5-point units. Half CP
// prices can make these transitions integral. The bound independently
// covers any overpayment for legal repairs.
pub(super) fn price(n: i32, d: i32) -> i32 {
    (UNITS_PER_CP * n + d / 2) / d
}

// CP tends to be even and ordinary touches spend ten durability
// per stack. Align these steps on whole cells when possible.
pub(super) fn phase(num: i32, stacks: u8) -> i32 {
    2 * num * i32::from(stacks)
}
