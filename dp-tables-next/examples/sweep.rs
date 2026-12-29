//! Every lever is a value, so a benchmark is a loop over plans. A speed lever must not change
//! `checksum`. A precision lever can.
mod craft;

use craft::{Effects, SETTINGS};
use dp_tables::AtomicFlag;
use dp_tables_next::{
    Bound, BuildError, Capped, Complete, Cost, Cover, Plan, Position, Scope, Scratch, Table,
};
use std::time::Instant;

const BUDGET: i32 = 400;
const DEMAND: i32 = 62;

fn checksum(table: &Table<Effects, Capped>) -> i64 {
    let cells = (0..=BUDGET).flat_map(|budget| (0..=DEMAND).map(move |demand| (budget, demand)));
    cells
        .map(|(budget, demand)| {
            match table.bound(Position {
                node: Effects::START,
                budget,
                demand,
            }) {
                Bound::AtMost(quality) => i64::from(quality),
                Bound::NoWalk => -1,
                Bound::Unknown => 0,
            }
        })
        .sum()
}

fn main() -> Result<(), BuildError> {
    let stop = AtomicFlag::new();
    let scratch = Scratch {
        bytes: 1 << 28,
        stop: &stop,
    };
    let base: Plan<Effects, Capped> = craft::graph(&stop)?
        .costs(
            Scope::Everything(BUDGET),
            Complete::WithLeftovers,
            |_, action, _| Cost::new((action.cp + 2 * action.durability).div_euclid(2)),
        )?
        .covers(DEMAND, &scratch, |action| {
            Cover::new((action.progress + 107) / 108)
        })?
        .earns(
            Capped {
                cap: SETTINGS.max_quality,
            },
            |action| action.quality,
        )?;

    let speed =
        [256, 1024, 4096].map(|cells| (format!("task {cells}"), base.clone().task_cells(cells)));
    let precision = [1, 2, 3].map(|amounts| {
        (
            format!("share {amounts}"),
            base.clone().share_budgets(amounts),
        )
    });
    for (name, plan) in speed.into_iter().chain(precision) {
        let predicted = plan.estimate();
        let start = Instant::now();
        let table = plan.reserve()?.fill(&stop)?;
        let time = start.elapsed();
        println!("{name}: {predicted:?} {time:?} {}", checksum(&table));
    }
    Ok(())
}
