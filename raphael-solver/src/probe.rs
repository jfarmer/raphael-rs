//! Counts and times of the work on new labels in Contour (experiment, not for merging).
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

pub const OFF: u8 = 0;
pub const TIME: u8 = 1;
pub const COUNT: u8 = 2;
pub const VARIANTS: u8 = 3;
static MODE: AtomicU8 = AtomicU8::new(OFF);
/// Whether the depth that is searched has more than `SMALL_LAYER` labels.
static LARGE: AtomicBool = AtomicBool::new(false);

pub const NAMES: [&str; 51] = [
    // Wall time, only the calling thread.
    "contour",
    "expand",
    "accept",
    "record",
    "prune_pending",
    "cut_new",
    "prune_new",
    "compare",
    "merge",
    "split",
    "free",
    "history",
    "take_best",
    // The time of all threads, inside `prune_new` and `prune_pending`.
    "cpu_collect",
    "cpu_sort",
    "cpu_cover",
    "cpu_shrink",
    // The time of all threads, inside `compare`.
    "cpu_back",
    "cpu_last_waiting",
    "cpu_new_shorter",
    "cpu_new_same",
    "cpu_new_waiting",
    "cpu_waiting_new",
    // Counts.
    "takes",
    "generated",
    "finished",
    "new",
    "pruned",
    "after_shorter",
    "after_same",
    "after_waiting",
    "arrived_covered",
    "removed_later",
    "removed_later_cp_order",
    "runs",
    "runs_of_one",
    "blocks_kept_scan",
    "blocks_later_scan",
    "blocks_cp_order",
    "classes",
    "removable_in_batch",
    // Times of other ways to prune the same labels.
    "v_old_sort",
    "v_old_cover",
    "v_std_sort",
    "v_cp_sort",
    "v_cp_cover",
    "v_packed_sort",
    "v_packed_cover",
    "v_class_sort",
    "v_class_cover",
    "v_labels",
];

const LEN: usize = NAMES.len();
static VALUES: [[AtomicU64; LEN]; 2] = [const { [const { AtomicU64::new(0) }; LEN] }; 2];

pub fn start(mode: &str) {
    let mode = match mode {
        "off" => OFF,
        "time" => TIME,
        "count" => COUNT,
        "variants" => VARIANTS,
        _ => panic!("unknown mode {mode}"),
    };
    MODE.store(mode, Relaxed);
}

/// The values of small and large depths.
pub fn finish() -> [[u64; LEN]; 2] {
    [0, 1].map(|large: usize| std::array::from_fn(|i| VALUES[large][i].load(Relaxed)))
}

pub(crate) fn is(mode: u8) -> bool {
    MODE.load(Relaxed) == mode
}

pub(crate) fn set_large(large: bool) {
    LARGE.store(large, Relaxed);
}

/// Forget the values from before Contour, because Horizon uses the same `Layer`.
pub(crate) fn reset() {
    for value in VALUES.iter().flatten() {
        value.store(0, Relaxed);
    }
}

const fn index(name: &str) -> usize {
    let name = name.as_bytes();
    let mut i = 0;
    while i < LEN {
        let other = NAMES[i].as_bytes();
        if other.len() == name.len() {
            let mut j = 0;
            while j < name.len() && name[j] == other[j] {
                j += 1;
            }
            if j == name.len() {
                return i;
            }
        }
        i += 1;
    }
    panic!("unknown name")
}

/// The index of a name in `NAMES`, as a type, so that a wrong name does not compile.
pub(crate) const fn id(name: &str) -> usize {
    index(name)
}

pub(crate) fn add(id: usize, value: usize) {
    VALUES[usize::from(LARGE.load(Relaxed))][id].fetch_add(value as u64, Relaxed);
}

pub(crate) fn clock<T>(id: usize, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = work();
    add(id, start.elapsed().as_nanos() as usize);
    result
}

pub(crate) fn timed<T>(id: usize, work: impl FnOnce() -> T) -> T {
    if is(TIME) { clock(id, work) } else { work() }
}

pub(crate) fn count(id: usize, value: impl FnOnce() -> usize) {
    if is(COUNT) {
        add(id, value());
    }
}
