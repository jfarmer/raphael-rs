//! Counts and times of `Layers::take_best` (experiment, not for merging).
use std::sync::{
    Mutex,
    atomic::{AtomicU8, AtomicU64, Ordering::Relaxed},
};
use std::time::Instant;

const OFF: u8 = 0;
const COUNT: u8 = 1;
const TIME: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(OFF);

/// The steps of `take_best`, in nanoseconds of wall time. The `Cpu` ones are the time of all
/// threads in the parts of `Compare`, which runs the groups of large layers on several threads.
#[derive(Clone, Copy)]
pub enum Phase {
    /// Drop the new labels that the cut excludes.
    CutNew,
    /// Sort the new labels and remove the covered ones.
    PruneNew,
    /// The wall time of all `Cpu` parts together.
    Compare,
    CpuTakeBack,
    CpuLastWaiting,
    CpuNew,
    CpuNewWaiting,
    Merge,
    Rank,
    Select,
    Copy,
    Free,
    /// `Expanded::add` and `Expanded::free_before`.
    History,
    TakeBest,
    Pass,
    Contour,
}

#[derive(Clone, Copy)]
pub enum Count {
    Waiting,
    WaitingEligible,
    WaitingAfterLast,
    WaitingKept,
    New,
    NewEligible,
    NewPruned,
    NewKept,
    Expanded,
    ExpandedWaiting,
}

const PHASES: usize = Phase::Contour as usize + 1;
const COUNTS: usize = Count::ExpandedWaiting as usize + 1;
static NANOS: [AtomicU64; PHASES] = [const { AtomicU64::new(0) }; PHASES];
static LABELS: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// One call of `take_best`: pass, depth, nanoseconds of the phases before `Pass`, counts.
type Take = (u64, u16, Vec<u64>, Vec<u64>);

#[derive(Default)]
pub struct Log {
    pub passes: u64,
    pub takes: Vec<Take>,
    pub pass_nanos: u64,
    pub contour_nanos: u64,
}

static LOG: Mutex<Log> = Mutex::new(Log {
    passes: 0,
    takes: Vec::new(),
    pass_nanos: 0,
    contour_nanos: 0,
});

pub fn start(mode: &str) {
    let mode = match mode {
        "off" => OFF,
        "count" => COUNT,
        "time" => TIME,
        _ => panic!("unknown mode {mode}"),
    };
    MODE.store(mode, Relaxed);
}

pub fn finish() -> Log {
    std::mem::take(&mut LOG.lock().unwrap())
}

pub(crate) fn counting() -> bool {
    MODE.load(Relaxed) == COUNT
}

pub(crate) fn timed<T>(phase: Phase, work: impl FnOnce() -> T) -> T {
    if MODE.load(Relaxed) != TIME {
        return work();
    }
    let start = Instant::now();
    let result = work();
    NANOS[phase as usize].fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
    result
}

pub(crate) fn count(count: Count, labels: usize) {
    if counting() {
        LABELS[count as usize].fetch_add(labels as u64, Relaxed);
    }
}

pub(crate) fn end_take(depth: u16) {
    if MODE.load(Relaxed) == OFF {
        return;
    }
    let take = |values: &[AtomicU64]| values.iter().map(|x| x.swap(0, Relaxed)).collect();
    let mut log = LOG.lock().unwrap();
    let pass = log.passes;
    let nanos = take(&NANOS[..Phase::Pass as usize]);
    log.takes.push((pass, depth, nanos, take(&LABELS)));
}

pub(crate) fn end_pass() {
    let mut log = LOG.lock().unwrap();
    log.passes += 1;
    log.pass_nanos += NANOS[Phase::Pass as usize].swap(0, Relaxed);
}

pub(crate) fn end_contour() {
    LOG.lock().unwrap().contour_nanos += NANOS[Phase::Contour as usize].swap(0, Relaxed);
}
