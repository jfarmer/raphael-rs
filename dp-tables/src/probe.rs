//! Experiment only: a log of what a solve does, with the time and an instruction count at each entry.
use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Instant,
};

pub struct Entry {
    pub name: &'static str,
    pub instructions: u64,
    pub time: Instant,
    pub values: Vec<u64>,
}

static COUNTER: OnceLock<fn() -> u64> = OnceLock::new();
static SKETCHES: AtomicBool = AtomicBool::new(false);
static PLANNING: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// `counter` returns the instructions of this process so far. With `sketches`, a plan also computes
/// early estimates of its result, in stages of their own.
pub fn start(counter: fn() -> u64, sketches: bool) {
    COUNTER.get_or_init(|| counter);
    SKETCHES.store(sketches, Relaxed);
}

pub fn sketches() -> bool {
    SKETCHES.load(Relaxed) && PLANNING.load(Relaxed)
}

pub fn set_planning(planning: bool) {
    PLANNING.store(planning, Relaxed);
}

pub fn note(name: &'static str, values: &[u64]) {
    let entry = Entry {
        name,
        instructions: COUNTER.get().map_or(0, |counter| counter()),
        time: Instant::now(),
        values: values.to_vec(),
    };
    LOG.lock().unwrap().push(entry);
}

/// The end of a stage of a plan. Horizon's tables use the same code, so this does nothing for them.
pub fn stage(name: &'static str) {
    if PLANNING.load(Relaxed) {
        note(name, &[]);
    }
}

pub fn take() -> Vec<Entry> {
    std::mem::take(&mut LOG.lock().unwrap())
}
