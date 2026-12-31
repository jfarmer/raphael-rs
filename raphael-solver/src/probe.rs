//! Counts and times of Contour's expansion (experiment, not for merging).
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Count,
    Time,
    /// Contour knows the score of the answer from the start.
    Known,
    /// The same, and its first pass has no limit.
    KnownWide,
    /// Other ranks. See `Order`.
    Estimate,
    Half,
    Key,
    Path,
    Mix,
    /// After each pass, search from every prefix of the best macro.
    Prefixes,
}

/// How a pass chooses labels.
#[derive(Clone, Copy)]
pub(crate) enum Order {
    /// The upper bound first, as today.
    Upper,
    /// `quality + (upper - quality) * part / whole` first.
    Part { part: u32, whole: u32 },
    /// The best label of each key first, then the second one of each key.
    Key,
    /// Half of the labels with `Upper`, then half of the others with `Part`.
    Mix { part: u32, whole: u32 },
}

impl Order {
    /// `best` is the quality of the best macro so far, and `ceiling` the bound of the initial state.
    /// `share` is what the best macro earned after this depth, and what its bound promised there.
    pub fn new(best: Option<u16>, ceiling: u16, share: Option<(u32, u32)>) -> Self {
        match (mode(), best) {
            (Mode::Path, Some(_)) => {
                let (part, whole) = share.unwrap_or((1, 1));
                Self::Part { part, whole }
            }
            (Mode::Mix, Some(_)) => {
                let (part, whole) = share.unwrap_or((1, 1));
                Self::Mix { part, whole }
            }
            (Mode::Estimate, Some(best)) if best < ceiling => Self::Part {
                part: best.into(),
                whole: ceiling.into(),
            },
            (Mode::Half, _) => Self::Part { part: 1, whole: 2 },
            (Mode::Key, _) => Self::Key,
            _ => Self::Upper,
        }
    }
}

static MODE: OnceLock<(Mode, Option<(u16, u16)>)> = OnceLock::new();
static CONTOUR: AtomicBool = AtomicBool::new(false);

macro_rules! names {
    ($name:ident, $names:ident: $($x:ident)*) => {
        #[derive(Clone, Copy)]
        #[allow(non_camel_case_types)]
        pub enum $name { $($x),* }
        pub const $names: &[&str] = &[$(stringify!($x)),*];
    };
}

names! { Phase, PHASES:
    take_best record expand accept room setup check children
}
names! { Count, COUNTS:
    expanded expanded_below expanded_late expanded_equal stale
    children children_below children_late finishes
    batches runs short_runs short_labels actions
    lanes unpaid finished
    kept fast slow_live slow_dead slow_error slow_finish_low slow_finish
    short short_live short_dead short_error short_finish_low short_finish cut
    blocks0 dropped0 dropped_low0 corner0
    blocks1 dropped1 dropped_low1 corner1
    blocks2 dropped2 dropped_low2 corner2
    run_blocks run_corner corner_wrong
}

const N: usize = Phase::children as usize + 1;
const M: usize = Count::corner_wrong as usize + 1;
static NANOS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static NUMBERS: [AtomicU64; M] = [const { AtomicU64::new(0) }; M];

pub struct Pass {
    pub width: usize,
    /// Quality and steps of the best macro after the pass.
    pub best: Option<(u16, u16)>,
    pub nanos: u64,
    /// The labels expanded since the start.
    pub expanded: usize,
    /// The nanoseconds and the expanded labels of the searches from the prefixes.
    pub extra: (u64, usize),
    pub phases: Vec<u64>,
    pub counts: Vec<u64>,
}

pub static PASSES: Mutex<Vec<Pass>> = Mutex::new(Vec::new());
pub static CONTOUR_NANOS: AtomicU64 = AtomicU64::new(0);

pub fn start(mode: &str, answer: Option<(u16, u16)>) {
    let mode = match mode {
        "off" => Mode::Off,
        "count" => Mode::Count,
        "time" => Mode::Time,
        "known" => Mode::Known,
        "known-wide" => Mode::KnownWide,
        "estimate" => Mode::Estimate,
        "half" => Mode::Half,
        "key" => Mode::Key,
        "path" => Mode::Path,
        "mix" => Mode::Mix,
        "prefixes" => Mode::Prefixes,
        _ => panic!("unknown mode {mode}"),
    };
    assert!(MODE.set((mode, answer)).is_ok());
}

pub(crate) fn mode() -> Mode {
    MODE.get().unwrap().0
}

pub(crate) fn answer() -> Option<(u16, u16)> {
    MODE.get().unwrap().1
}

pub(crate) fn enter_contour() {
    CONTOUR.store(true, Relaxed);
}

pub(crate) fn counting() -> bool {
    mode() == Mode::Count && CONTOUR.load(Relaxed)
}

pub(crate) fn timing() -> bool {
    mode() == Mode::Time && CONTOUR.load(Relaxed)
}

pub(crate) fn timed<T>(phase: Phase, work: impl FnOnce() -> T) -> T {
    if !timing() {
        return work();
    }
    let start = Instant::now();
    let result = work();
    add_nanos(phase, start.elapsed().as_nanos() as u64);
    result
}

pub(crate) fn add_nanos(phase: Phase, nanos: u64) {
    NANOS[phase as usize].fetch_add(nanos, Relaxed);
}

/// Counts of one thread.
pub(crate) struct Local(pub [u64; M]);

impl Local {
    pub fn new() -> Self {
        Self([0; M])
    }

    pub fn add(&mut self, count: Count, n: usize) {
        self.0[count as usize] += n as u64;
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        for (total, &n) in NUMBERS.iter().zip(&self.0) {
            if n != 0 {
                total.fetch_add(n, Relaxed);
            }
        }
    }
}

pub(crate) fn end_pass(width: usize, best: Option<(u16, u16)>, nanos: u64, expanded: usize, extra: (u64, usize)) {
    let take = |values: &[AtomicU64]| values.iter().map(|x| x.swap(0, Relaxed)).collect();
    PASSES.lock().unwrap().push(Pass {
        width,
        best,
        nanos,
        expanded,
        extra,
        phases: take(&NANOS),
        counts: take(&NUMBERS),
    });
}
