//! An experiment: choose the repairs first, then bound the rest of the macro.
//!
//! For a fixed set of repairs, a macro obeys two limits: the CP that it uses besides the repairs,
//! and the durability that it uses. The sum of the limits is valid for every price of durability,
//! so the bound for the set is the least one over all prices. The bound of a state is the largest
//! one over all sets that its CP can pay for.
use super::{
    model::{Grid, Specialists},
    plan::Plan,
    schedule::Graph,
    table::root_values,
};
use crate::AtomicFlag;
use crate::tropical::CraftSettings;
use crate::tropical::contour::policy;
use crate::tropical::repair::Repair;
use raphael_sim::*;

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

pub(in crate::tropical) fn report_root(settings: CraftSettings, stop: &AtomicFlag) {
    let sim = &settings.simulator_settings;
    let state = SimulationState::new(sim);
    let heart = state.effects.heart_and_soul_available();
    let tricks = i32::from(TricksOfTheTrade::CP_RESTORE) * i32::from(heart);
    let plans = repair_plans(sim, i32::from(sim.max_cp) + tricks);
    let shown: Vec<_> = plans.iter().map(|plan| (plan.cp, plan.units)).collect();
    println!("plans {shown:?}");
    // The cheapest price in half CP for each unit of durability, as in `Budget::new`.
    let cheapest = Repair::options(sim)
        .into_iter()
        .flatten()
        .filter(|repair| repair.units > 0)
        .map(|repair| policy::price(repair.cp, repair.units).0)
        .min()
        .unwrap();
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
