//! Counts of `Layers::take_best` (experiment, not for merging).
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub static WAITING_TAKEN: AtomicU64 = AtomicU64::new(0);
pub static RUNS_TAKEN: AtomicU64 = AtomicU64::new(0);
pub static RUNS_LEFT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn add(counter: &AtomicU64, count: usize) {
    counter.fetch_add(count as u64, Relaxed);
}
