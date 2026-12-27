//! Performance choices. They determine work and memory.

use raphael_sim::TricksOfTheTrade;

// The pooled table is the first one that fits in TABLE_CELLS. Widen the
// progress columns only after trying the larger CP step, blocks of layers
// and priced specialist actions.
//
// Widths are in thousandths of base progress. Most actions are a multiple
// of the first. Rapid Synthesis is a multiple of the other two.
// If no table fits at these widths then `model::widths` doubles the last one.
pub(super) const WIDTHS: [i32; 3] = [300, 625, 1250];
const _: () = assert!(WIDTHS[0] < WIDTHS[1] && WIDTHS[1] < WIDTHS[2]);
// CP per budget layer. Try whole CP first.
pub(super) const QUANTA: [i32; 2] = [1, 2];
// Largest CP span of a stored block. A lookup in a block can round the
// budget up by almost this much. Blocks are used when single layers do not
// fit, and the smallest block that fits is taken.
// The limit of 6 was chosen by measuring 35 setups that need blocks.
pub(super) const BLOCK_CP: i32 = 6;
// The graph, its schedules and most of the buffers of `table::fill_layers` are allocated in
// addition to these cells.
pub(super) const TABLE_CELLS: usize = 1 << 29; // 1 GiB of u16 scores.
// Heart and Soul must cost more than the 20 CP Tricks refund.
// The two prices control how much extra use the relaxation permits.
// Both were chosen by measurement.
pub(super) fn heart_price() -> i32 {
    static PRICE: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *PRICE.get_or_init(|| {
        let price = read_price("HEART", 34);
        assert!(price > TricksOfTheTrade::CP_RESTORE as i32);
        price
    })
}
pub(super) fn innovation_price() -> i32 {
    static PRICE: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *PRICE.get_or_init(|| read_price("INNOV", 8))
}
fn read_price(name: &str, default: i32) -> i32 {
    std::env::var(name).map_or(default, |price| price.parse().unwrap())
}

// Most effect states in a graph. This stops a large graph before the size of
// its table is known.
pub(super) const GRAPH_LIMIT: usize = 240_000;
pub(super) const MAX_RELAXATIONS: usize = 65;

// Most actions spend durability in pairs of 5-point units. Half CP
// prices can make these transitions integral. The bound independently
// covers any overpayment for legal repairs.
pub(super) fn price(n: i32, d: i32) -> (i32, i32) {
    ((2 * n + d / 2) / d, 2)
}

// Each reduced budget layer is a barrier. Avoid waking workers for
// small effects graphs, and in `table::store` near the top where few rows are live.
pub(super) const ROW_GRAIN: usize = 16;

// CP tends to be even and ordinary touches spend ten durability
// per stack. Align these steps on whole cells when possible.
pub(super) fn phase(num: i32, stacks: u8) -> i32 {
    2 * num * i32::from(stacks)
}
