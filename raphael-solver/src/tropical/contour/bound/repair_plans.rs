//! An experiment: choose the repairs first, then bound the rest of the macro.
//!
//! For a fixed set of repairs, a macro obeys two limits: the CP that it uses besides the repairs,
//! and the durability that it uses. The sum of the limits is valid for every price of durability,
//! so the bound for the set is the least one over all prices. The bound of a state is the largest
//! one over all sets that its CP can pay for.
use super::{
    Bound,
    model::{Grid, Specialists},
    plan::Plan,
    schedule::Graph,
    table::{Lookup, Table, root_values},
};
use crate::AtomicFlag;
use crate::tropical::CraftSettings;
use crate::tropical::contour::policy;
use crate::tropical::graph::WorstCase;
use crate::tropical::repair::Repair;
use crate::tropical::{SolverSettings, Statistics};
use raphael_sim::*;
use rayon::prelude::*;
use std::sync::{Mutex, OnceLock};

/// Every set of repairs that costs at most `cp`, without the sets that restore no more than
/// another set that costs no more.
fn repair_plans(sim: &Settings, cp: i32) -> Vec<Repair> {
    let mut plans = vec![Repair {
        cp: 0,
        units: 0,
        slow: 0,
    }];
    for repair in Repair::options(sim).into_iter().flatten() {
        let mut i = 0;
        while i < plans.len() {
            let plan = plans[i];
            if plan.cp + repair.cp <= cp {
                plans.push(Repair {
                    cp: plan.cp + repair.cp,
                    units: plan.units + repair.units,
                    slow: 0,
                });
            }
            i += 1;
        }
    }
    plans.sort_by_key(|plan| (plan.cp, -plan.units));
    let mut most = -1;
    plans.retain(|plan| {
        let better = plan.units > most;
        most = most.max(plan.units);
        better
    });
    plans
}

/// The cheapest price in half CP for each unit of durability, as in `Budget::new`.
fn cheapest(sim: &Settings) -> i32 {
    Repair::options(sim)
        .into_iter()
        .flatten()
        .filter(|repair| repair.units > 0)
        .map(|repair| policy::price(repair.cp, repair.units).0)
        .min()
        .unwrap()
}

/// One table for each price, and every set of repairs.
struct PlanBound {
    tables: Vec<Bound>,
    plans: Vec<Repair>,
}

impl PlanBound {
    fn new(
        settings: CraftSettings,
        priced: bool,
        cp_step: i32,
        percents: &[i32],
        cells: usize,
    ) -> Self {
        let sim = &settings.simulator_settings;
        let stop = AtomicFlag::new();
        let plans = repair_plans(sim, i32::from(sim.max_cp) + 20);
        let specialists = if priced {
            Specialists::priced(sim).unwrap()
        } else {
            Specialists::Exact
        };
        let tables = percents
            .iter()
            .map(|percent| {
                let clock = std::time::Instant::now();
                let num = (cheapest(sim) * percent + 50) / 100;
                let mut graph = Graph::compile(*settings, &stop, specialists, 1_000_000).unwrap();
                let gain = |plan: &Repair| plan.units * num - plan.cp * 2;
                graph.weight = Some((num, plans.iter().map(gain).max().unwrap()));
                let grid = Grid {
                    cp_step,
                    progress_scale: policy::WIDTHS[0],
                };
                let plan = Plan::for_graph(&graph, grid, &stop).unwrap();
                let plan = plan.within(cells).expect("no block is large enough");
                println!("count_table {percent} {}", plan.describe());
                let table = Table::build(plan, &stop)
                    .map_err(|(error, _)| error)
                    .unwrap();
                println!("count_filled {:.1}", clock.elapsed().as_secs_f64());
                Bound::new(graph.nodes, table, &mut Statistics::default())
            })
            .collect();
        Self { tables, plans }
    }

    /// The bound with each subset of the tables. The bits of the index choose the tables.
    fn upper(&self, s: SimulationState) -> Vec<Option<u32>> {
        let subsets = 1 << self.tables.len();
        let mut best = vec![None; subsets];
        let heart = s.effects.heart_and_soul_available() || s.effects.heart_and_soul_active();
        let cp = i32::from(s.cp) + 20 * i32::from(heart);
        for plan in self.plans.iter().take_while(|plan| plan.cp <= cp) {
            let mut least = vec![Some(u32::MAX); subsets];
            for (i, bound) in self.tables.iter().enumerate() {
                let value = bound.upper_with(s, *plan);
                for (subset, least) in least.iter_mut().enumerate() {
                    if subset >> i & 1 == 1 {
                        // `None` is the smallest value.
                        *least = value.min(*least);
                    }
                }
            }
            for (best, least) in best.iter_mut().zip(least) {
                *best = least.max(*best);
            }
        }
        best
    }
}

impl Bound {
    /// The bound of `s` if the rest of the macro uses exactly the repairs of `plan`.
    fn upper_with(&self, s: SimulationState, plan: Repair) -> Option<u32> {
        let (normal, poor) = WorstCase::split(s);
        let schedule = self.table.schedule();
        let sim = &self.nodes.settings.simulator_settings;
        let upper_in = |case: WorstCase| {
            let Some(place) = self.locate(case.node(s.effects)) else {
                return Some(u32::from(sim.max_quality));
            };
            let gain = schedule.budget.gain(plan);
            let t = usize::try_from(schedule.budget.state_with(s, place.potential, gain)).ok()?;
            let need = i32::from(sim.max_progress)
                - i32::from(s.progress)
                - i32::from(self.nodes.muscle_memory(s.effects));
            let cell = Lookup {
                row: place.row,
                demand: schedule.budget.demand(need) as usize,
                earned: case.earned(),
            };
            self.table.read(t, cell)
        };
        let bound = upper_in(normal);
        poor.map_or(bound, |poor| bound.min(upper_in(poor)))
    }
}

/// How the bound relates to the best quality, for the labels since the last restart.
#[derive(Default)]
struct Counts {
    labels: u64,
    sampled: u64,
    /// By today's bound below, equal to or above the best quality.
    today: [u64; 3],
    /// The same for each subset of the tables.
    new: Vec<[u64; 3]>,
}

struct Work {
    bound: PlanBound,
    best: u16,
    restarts: Vec<Counts>,
}

static WORK: OnceLock<Mutex<Work>> = OnceLock::new();

pub(in crate::tropical) fn start_count(
    settings: CraftSettings,
    best: u16,
    priced: bool,
    cp_step: i32,
    percents: &[i32],
    cells: usize,
) {
    let bound = PlanBound::new(settings, priced, cp_step, percents, cells);
    let root = bound.upper(SimulationState::new(&settings.simulator_settings));
    println!("count_root {root:?}");
    let work = Work {
        bound,
        best,
        restarts: Vec::new(),
    };
    assert!(WORK.set(Mutex::new(work)).is_ok());
}

pub(in crate::tropical) fn count_restart() {
    if let Some(work) = WORK.get() {
        work.lock().unwrap().restarts.push(Counts::default());
    }
}

/// Count one of every 64 labels that are about to be expanded.
pub(in crate::tropical) fn count(labels: impl Iterator<Item = (SimulationState, u16)>) {
    let Some(work) = WORK.get() else { return };
    let work = &mut *work.lock().unwrap();
    let mut n = 0;
    let sample: Vec<_> = labels.inspect(|_| n += 1).step_by(64).collect();
    let best = u32::from(work.best);
    let relation = |value: Option<u32>| match value {
        Some(value) if value > best => 2,
        Some(value) if value == best => 1,
        _ => 0,
    };
    let bound = &work.bound;
    let rows: Vec<_> = sample
        .par_iter()
        .map(|&(state, today)| {
            let new = bound.upper(state);
            let new: Vec<_> = (new.into_iter())
                .map(|value| relation(value.min(Some(today.into()))))
                .collect();
            (relation(Some(today.into())), new)
        })
        .collect();
    let counts = work.restarts.last_mut().unwrap();
    counts.labels += n;
    counts.sampled += rows.len() as u64;
    for (today, new) in rows {
        counts.today[today] += 1;
        counts.new.resize(new.len(), [0; 3]);
        for (counts, relation) in counts.new.iter_mut().zip(new) {
            counts[relation] += 1;
        }
    }
}

/// Print the counts and check the bound along the best macro.
pub(in crate::tropical) fn report_count(settings: SolverSettings, actions: &[Action]) {
    let work = WORK.get().unwrap().lock().unwrap();
    for counts in &work.restarts {
        println!(
            "count labels={} sampled={} today={:?} new={:?}",
            counts.labels, counts.sampled, counts.today, counts.new
        );
    }
    let sim = &settings.simulator_settings;
    let end = SimulationState::from_macro(sim, actions).unwrap();
    assert_eq!(end.quality.min(sim.max_quality), work.best);
    for length in 0..actions.len() {
        let state = SimulationState::from_macro(sim, &actions[..length]).unwrap();
        for (subset, value) in work.bound.upper(state).into_iter().enumerate() {
            assert!(
                value >= Some(work.best.into()),
                "step {length}, tables {subset}: {value:?}"
            );
        }
    }
    println!("count_sound {} steps", actions.len());
}

pub(in crate::tropical) fn report_root(settings: CraftSettings, stop: &AtomicFlag) {
    let sim = &settings.simulator_settings;
    let state = SimulationState::new(sim);
    let heart = state.effects.heart_and_soul_available();
    let tricks = i32::from(TricksOfTheTrade::CP_RESTORE) * i32::from(heart);
    let plans = repair_plans(sim, i32::from(sim.max_cp) + tricks);
    let shown: Vec<_> = plans.iter().map(|plan| (plan.cp, plan.units)).collect();
    println!("plans {shown:?}");
    let cheapest = cheapest(sim);
    let kinds = [
        (Some(Specialists::Exact), "exact", 1),
        (Specialists::priced(sim), "priced", 1),
        (Specialists::priced(sim), "priced", 2),
    ];
    for (specialists, name, cp_step) in kinds {
        let Some(specialists) = specialists else {
            continue;
        };
        let mut graph = match Graph::compile(*settings, stop, specialists, 1_000_000) {
            Ok(graph) => graph,
            Err(error) => {
                println!("skip {name} {error:?}");
                continue;
            }
        };
        let grid = Grid {
            cp_step,
            progress_scale: policy::WIDTHS[0],
        };
        for percent in [50, 75, 100, 125, 150, 200, 300, 400] {
            let num = (cheapest * percent + 50) / 100;
            let gain = |plan: &Repair| plan.units * num - plan.cp * 2;
            graph.weight = Some((num, plans.iter().map(gain).max().unwrap()));
            let clock = std::time::Instant::now();
            let plan = match Plan::for_graph(&graph, grid, stop) {
                Ok(plan) => plan,
                Err(error) => {
                    println!("skip {name} {cp_step} {percent} {error:?}");
                    continue;
                }
            };
            let budget = plan.schedule.budget;
            let place = plan.schedule.places[0].unwrap();
            let need =
                i32::from(sim.max_progress) - i32::from(graph.nodes.muscle_memory(state.effects));
            let demand = budget.demand(need) as usize;
            let values = match root_values(&plan, demand, stop) {
                Ok(values) => values,
                Err(error) => {
                    println!("skip {name} {cp_step} {percent} {error:?}");
                    continue;
                }
            };
            let row: Vec<i64> = plans
                .iter()
                .map(|&repairs| {
                    let gain = budget.gain(repairs);
                    let layer = budget.state_with(state, place.potential, gain);
                    let value = usize::try_from(layer).ok().and_then(|layer| values[layer]);
                    value.map_or(-1, |value| i64::from(value.min(sim.max_quality.into())))
                })
                .collect();
            println!(
                "table {name} {cp_step} {percent} rows={} layers={} cells={} seconds={:.1} {row:?}",
                plan.rows.by_id.len(),
                values.len(),
                plan.cells(),
                clock.elapsed().as_secs_f64()
            );
        }
    }
}
