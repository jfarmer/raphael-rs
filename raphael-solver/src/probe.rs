//! A log of Horizon's price tables, and how much memory `PricePlan` thinks they take. This is for an
//! experiment and not for merging.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
};

/// The size of a table in the memory plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    /// All demands.
    #[default]
    Whole,
    /// The demands that enough steps are left for.
    Top,
    /// The demands that a search of `DEFAULT_HORIZON` steps can use.
    Range,
}

static SIZE: Mutex<Size> = Mutex::new(Size::Whole);
static LOG_RANGES: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static NEXT_TABLE: AtomicUsize = AtomicUsize::new(0);
/// The lowest demand that was read with each number of steps left, since the last `log_reads`.
static READS: [AtomicU32; 64] = [const { AtomicU32::new(u32::MAX) }; 64];

/// `log_ranges` logs the demands that each number of steps needs, which takes extra work.
pub fn start(size: Size, log_ranges: bool) {
    *SIZE.lock().unwrap() = size;
    LOG_RANGES.store(log_ranges, Relaxed);
    LOG.lock().unwrap().clear();
}

pub fn take_log() -> Vec<String> {
    log_reads();
    std::mem::take(&mut LOG.lock().unwrap())
}

pub(crate) fn size() -> Size {
    *SIZE.lock().unwrap()
}

pub(crate) fn needs_ranges() -> bool {
    size() != Size::Whole || LOG_RANGES.load(Relaxed)
}

pub(crate) fn log(event: String) {
    LOG.lock().unwrap().push(event);
}

pub(crate) fn next_table() -> usize {
    NEXT_TABLE.fetch_add(1, Relaxed)
}

#[inline]
pub(crate) fn read(steps: u8, demand: i32) {
    if cfg!(feature = "log-reads") {
        READS[usize::from(steps)].fetch_min(demand.max(0) as u32, Relaxed);
    }
}

/// Log the lowest demand read with each number of steps left, or -1, since the last call.
pub(crate) fn log_reads() {
    if cfg!(feature = "log-reads") {
        let lowest = READS.each_ref().map(|x| x.swap(u32::MAX, Relaxed));
        let lowest = lowest.map(|x| if x == u32::MAX { -1 } else { i64::from(x) });
        log(format!("reads {lowest:?}"));
    }
}
