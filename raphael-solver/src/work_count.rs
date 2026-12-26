//! Counts the partial macros that each solver expands, and why the other solver would not. For one experiment.
use std::sync::{Mutex, OnceLock};

use raphael_sim::SimulationState;
use rayon::prelude::*;

use crate::{AtomicFlag, QualityUbSolver, SolverSettings, macro_solver::ParetoFront, tropical::OtherBound};

pub(crate) struct Item {
    pub state: SimulationState,
    pub steps: u16,
    pub duration: u16,
    pub upper: u16,
}

pub(crate) fn cost(steps: u16, duration: u16) -> u32 {
    assert!(steps < 64 && duration < 256);
    u32::from(steps) << 8 | u32::from(duration)
}

struct Work {
    best: u16,
    stock: QualityUbSolver<'static>,
    tropical: OtherBound,
    same_effects: ParetoFront,
    any_effects: ParetoFront,
    /// By estimate below, equal to or above the best quality, then by three yes or no questions.
    counts: [[u64; 8]; 3],
    steps: Vec<[u64; 2]>,
    passes: Vec<(u16, u64)>,
    /// Sums of the two estimates minus the best quality, and the number of labels.
    gaps: [i64; 3],
}

static WORK: OnceLock<Mutex<Work>> = OnceLock::new();
/// Whether stock's dominance rule also compares steps and duration.
pub(crate) static SOUND: OnceLock<bool> = OnceLock::new();

pub fn start(settings: SolverSettings, best: u16, sound: bool, observe: bool) {
    SOUND.set(sound).unwrap();
    if !observe {
        return;
    }
    let mut stock = QualityUbSolver::new(settings, AtomicFlag::new(), Box::leak(Box::default()));
    stock.precompute().unwrap();
    let tropical = OtherBound::new(settings);
    let root = SimulationState::new(&settings.simulator_settings);
    println!("root estimate: stock {:?}, tropical {:?}, best {best}", stock.quality_upper_bound(root).unwrap(), tropical.upper(root));
    let work = Work { best, stock, tropical, same_effects: ParetoFront::with_exact_effects(), any_effects: ParetoFront::default(),
        counts: [[0; 8]; 3], steps: vec![[0; 2]; 80], passes: Vec::new(), gaps: [0; 3] };
    assert!(WORK.set(Mutex::new(work)).is_ok());
}

/// `floor` is the pass of Tropical. Stock has one pass.
pub(crate) fn expand(items: Vec<Item>, floor: u16) {
    let Some(work) = WORK.get() else { return };
    let work = &mut *work.lock().unwrap();
    if items.is_empty() {
        return;
    }
    if work.passes.last().is_none_or(|pass| pass.0 != floor) {
        work.passes.push((floor, 0));
    }
    work.passes.last_mut().unwrap().1 += items.len() as u64;
    let keep = |front: &mut ParetoFront| {
        let indexed: Vec<(SimulationState, usize)> = items.iter().enumerate().map(|(i, item)| (item.state, i)).collect();
        let mut kept = vec![false; items.len()];
        let costs = |x: &(SimulationState, usize)| cost(items[x.1].steps, items[x.1].duration);
        for (_, i) in front.insert_batch(indexed, |x| &x.0, costs) {
            kept[i] = true;
        }
        kept
    };
    let same = keep(&mut work.same_effects);
    let any = keep(&mut work.any_effects);
    let bounds: Vec<(u16, u16)> = items.par_iter().map(|item| {
        let stock = work.stock.quality_upper_bound(item.state).unwrap().unwrap_or(0).min(item.upper);
        let tropical = work.tropical.upper(item.state).unwrap_or(0).min(item.upper);
        (stock, tropical)
    }).collect();
    for (i, item) in items.iter().enumerate() {
        let (stock, tropical) = bounds[i];
        let other = stock.min(tropical);
        let relation = (item.upper.cmp(&work.best) as i8 + 1) as usize;
        let row = usize::from(!same[i]) | usize::from(!any[i]) << 1 | usize::from(other < work.best) << 2;
        work.counts[relation][row] += 1;
        work.steps[usize::from(item.steps)][usize::from(!same[i])] += 1;
        work.gaps[0] += i64::from(stock) - i64::from(work.best);
        work.gaps[1] += i64::from(tropical) - i64::from(work.best);
        work.gaps[2] += 1;
    }
}

pub fn report() {
    let Some(work) = WORK.get() else { return };
    let work = work.lock().unwrap();
    println!("rows: beaten by an earlier macro with the same buffs +1, with any buffs +2, other estimate below best +4");
    for (name, row) in ["below", "equal", "above"].iter().zip(work.counts) {
        println!("estimate {name} best: {row:?}");
    }
    let [stock, tropical, n] = work.gaps;
    println!("mean estimate minus best: stock {:.1}, tropical {:.1}, macros {n}", stock as f64 / n.max(1) as f64, tropical as f64 / n.max(1) as f64);
    println!("passes (floor, macros): {:?}", work.passes);
    println!("by steps (kept, beaten with the same buffs): {:?}", work.steps.iter().filter(|x| x[0] + x[1] > 0).collect::<Vec<_>>());
}
