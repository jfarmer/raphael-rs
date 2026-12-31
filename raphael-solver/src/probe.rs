//! Counts and phase times for the measurements of `horizon-probe`. Not for merging.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// One bit for each field in which more is at least as good: durability, Inner Quiet, Manipulation,
/// Great Strides, unused actions, Steady Hand, Waste Not, Innovation, and the limit at the cap.
/// Then: only labels with equal CP, equal quality, equal slow steps. Last: drop the worse of two orders.
pub static VARIANT: AtomicU16 = AtomicU16::new(0);

macro_rules! counters {
    ($($name:ident),*) => {
        #[derive(Clone, Copy)]
        #[repr(usize)]
        #[allow(non_camel_case_types)]
        pub enum Count { $($name),* }
        const NAMES: &[&str] = &[$(stringify!($name)),*];
    };
}
counters!(
    horizon_expanded,
    layers,
    chunks,
    runs,
    short_runs,
    short_run_labels,
    layer_effects,
    solve_effects,
    counts_unused_solved,
    counts_unused_strict,
    counts_used,
    removed,
    before_removal,
    pairs,
    swaps,
    not_swapped,
    t_bound,
    t_prices,
    t_prepare,
    t_prune,
    t_remove,
    t_parts,
    t_record,
    t_expand,
    t_merge,
    t_contour_bound,
    t_prune_full,
    t_durability,
    t_horizon,
    t_total
);

static VALUES: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
static LENGTHS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAYERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static EFFECTS: Mutex<std::collections::BTreeSet<u64>> =
    Mutex::new(std::collections::BTreeSet::new());

pub fn add(count: Count, n: usize) {
    VALUES[count as usize].fetch_add(n as u64, Relaxed);
}

/// Adds the microseconds until it is dropped.
pub struct Phase(Count, Instant);

impl Phase {
    pub fn new(count: Count) -> Self {
        Self(count, Instant::now())
    }
}

impl Drop for Phase {
    fn drop(&mut self) {
        add(self.0, self.1.elapsed().as_nanos() as usize);
    }
}

pub fn length(line: String) {
    LENGTHS.lock().unwrap().push(line);
    LAYERS.lock().unwrap().clear();
}

pub fn layer_sizes() -> String {
    format!("{:?}", LAYERS.lock().unwrap()).replace(' ', "")
}

#[inline(never)]
pub fn probe_layer(size: usize, effects: &[u64]) {
    LAYERS.lock().unwrap().push(size);
    add(Count::layers, 1);
    add(Count::layer_effects, effects.len());
    EFFECTS.lock().unwrap().extend(effects);
}

pub fn report() -> String {
    add(Count::solve_effects, EFFECTS.lock().unwrap().len());
    let values: Vec<_> = (NAMES.iter().zip(&VALUES))
        .map(|(name, value)| format!(r#""{name}":{}"#, value.load(Relaxed)))
        .collect();
    let lengths: Vec<_> = LENGTHS
        .lock()
        .unwrap()
        .iter()
        .map(|x| format!("{x:?}"))
        .collect();
    format!(
        r#"{{{}}},"lengths":[{}]"#,
        values.join(","),
        lengths.join(",")
    )
}
