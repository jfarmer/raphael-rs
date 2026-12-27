//! Measurement only: the seconds of each part of a pass and the labels that it handles.
use std::{sync::atomic::{AtomicU64, Ordering::Relaxed}, time::Instant};

const NAMES: [&str; 20] = ["table", "requeue", "cut", "prune", "compare", "join", "select", "history", "trace", "expand", "collect", "pending", "longest", "cpu", "copy", "last", "shorter", "same", "oldnew", "newold"];
static NANOS: [AtomicU64; 20] = [const { AtomicU64::new(0) }; 20];
pub static WAITED: AtomicU64 = AtomicU64::new(0);
pub static QUEUED: AtomicU64 = AtomicU64::new(0);
pub static LEFT: AtomicU64 = AtomicU64::new(0);
pub static EXPANDED: AtomicU64 = AtomicU64::new(0);
pub static OLD: AtomicU64 = AtomicU64::new(0);

pub fn time<T>(name: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = f();
    let phase = NAMES.iter().position(|x| *x == name).unwrap();
    NANOS[phase].fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
    result
}

pub fn add(name: &str, nanos: u64) {
    let phase = NAMES.iter().position(|x| *x == name).unwrap();
    NANOS[phase].fetch_add(nanos, Relaxed);
}

pub fn count(counter: &AtomicU64, n: usize) {
    counter.fetch_add(n as u64, Relaxed);
}

/// Log the values since the last call.
pub fn report(name: &str) {
    let counts = [&WAITED, &QUEUED, &LEFT, &EXPANDED, &OLD].map(|x| x.swap(0, Relaxed));
    let times: Vec<String> = NAMES.iter().zip(&NANOS).map(|(name, x)| format!("{name}={:.3}", x.swap(0, Relaxed) as f64 / 1e9)).collect();
    log::debug!("beam {name} waited={} queued={} left={} expanded={} history={} {}", counts[0], counts[1], counts[2], counts[3], counts[4], times.join(" "));
}
