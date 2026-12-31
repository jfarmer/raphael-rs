//! A log of Horizon's price tables, and a limit on their number. This is for an experiment and not for
//! merging.
use std::{
    cell::Cell,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

static MOST_TABLES: AtomicUsize = AtomicUsize::new(usize::MAX);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static NEXT_TABLE: AtomicUsize = AtomicUsize::new(0);
pub(crate) static IS_BUILDING: AtomicBool = AtomicBool::new(false);

/// `most_tables` limits `Bound::build`.
pub fn start(most_tables: usize) {
    MOST_TABLES.store(most_tables, Relaxed);
}

pub(crate) fn most_tables() -> usize {
    MOST_TABLES.load(Relaxed)
}

pub fn take_log() -> Vec<String> {
    log_children();
    std::mem::take(&mut LOG.lock().unwrap())
}

pub(crate) fn log(event: String) {
    LOG.lock().unwrap().push(event);
}

pub(crate) fn next_table() -> usize {
    NEXT_TABLE.fetch_add(1, Relaxed)
}

/// What the lookups of children did with each table.
pub(crate) struct Counter {
    /// The table was read, because no newer one excluded the child.
    pub reads: AtomicU64,
    pub excluded: AtomicU64,
    /// No other table excluded the child.
    pub alone: AtomicU64,
}

pub(crate) const TABLES: usize = 64;
pub(crate) static CHILDREN: AtomicU64 = AtomicU64::new(0);
pub(crate) static KEPT: AtomicU64 = AtomicU64::new(0);
pub(crate) static COUNTERS: [Counter; TABLES] = [const {
    Counter {
        reads: AtomicU64::new(0),
        excluded: AtomicU64::new(0),
        alone: AtomicU64::new(0),
    }
}; TABLES];

thread_local! {
    /// `Checks::count` looks up labels a second time. Those lookups do not count.
    pub(crate) static IS_PAUSED: Cell<bool> = const { Cell::new(false) };
}

fn log_children() {
    if cfg!(feature = "count") {
        let tables = COUNTERS.iter().take(NEXT_TABLE.load(Relaxed));
        let tables: Vec<_> = tables
            .map(|x| [&x.reads, &x.excluded, &x.alone].map(|x| x.load(Relaxed)))
            .collect();
        log(format!(
            "children {} {} {tables:?}",
            CHILDREN.load(Relaxed),
            KEPT.load(Relaxed)
        ));
    }
}
