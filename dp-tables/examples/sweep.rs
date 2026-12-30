//! Every lever is a value, so a benchmark is a loop over plans. A speed lever must not change
//! `checksum`. A precision lever can.
mod craft;

use craft::{Effects, SETTINGS};
use dp_tables::{
    AtomicFlag, Bound, BuildError, Capped, Complete, Cost, Cover, Plan, Position, Scope, Scratch,
    Table, Time,
};
use std::{num::NonZeroUsize, time::Instant};

const BUDGET: u16 = 400;
const DEMAND: u16 = 62;

fn checksum(table: &Table<Effects, Capped>) -> i64 {
    let cells = (0..=BUDGET).flat_map(|budget| (0..=DEMAND).map(move |demand| (budget, demand)));
    cells
        .map(|(budget, demand)| {
            match table.bound(Position {
                node: Effects::START,
                budget: budget.into(),
                demand: demand.into(),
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
            Time::budget_plus(Effects::refund_left),
            |_, action, _| Cost::new((action.cp + 2 * action.durability).div_euclid(2)),
        )?
        .covers(DEMAND, &scratch, |action| {
            Cover::new((action.progress + 107) / 108, action.end())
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
            base.clone()
                .share_budgets(NonZeroUsize::new(amounts).expect("not 0")),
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
