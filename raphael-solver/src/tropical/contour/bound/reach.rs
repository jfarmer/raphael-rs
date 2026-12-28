//! The columns that each layer of the table needs.
use super::{refusal::TableError, row::Code, schedule::Arcs};
use crate::AtomicFlag;
use crate::tropical::contour::policy;
use dp_tables::{
    length_table::NodeId,
    reach::{Merged, Move, Reach, ReachError},
    strip::Strip,
};
use std::cmp::Reverse;

fn reach(rows: &[Arcs], stop: &AtomicFlag) -> Result<Reach, ReachError> {
    let mut nodes: Vec<_> = (0..rows.len()).map(NodeId).collect();
    // All delays are positive, so only the root has the highest limit.
    nodes.sort_by_key(|node| Reverse(rows[node.0].limit));
    let merged = Merged::new(nodes.iter().map(|&node| {
        let row = &rows[node.0];
        let moves = row.arcs().iter().map(|arc| Move {
            child: arc.child.into(),
            gain: arc.gain,
            delay: arc.delay.get(),
            start: arc.start,
        });
        (node, row.group, moves)
    }));
    let h = rows[nodes[0].0].limit as usize;
    Reach::new(&merged, h, policy::TABLE_CELLS * size_of::<Code>(), stop)
}

/// The columns of each layer, or `NoSolution` if `Reach::strips` has none.
pub(super) fn strips(
    rows: &[Arcs],
    target: usize,
    stop: &AtomicFlag,
) -> Result<Vec<Strip>, TableError> {
    let strips = reach(rows, stop)?.strips(target);
    strips.ok_or(TableError::NoSolution)
}

#[cfg(test)]
mod tests {
    use super::super::{
        model::{Grid, Potential},
        plan::Plan,
        row::Code,
        schedule::{Arc, FillRow, Group, Row, tests::compile},
        table::Table,
    };
    use super::*;
    use crate::actions::{ActionCombo, FULL_SEARCH_ACTIONS};
    use crate::tropical::{CheckedSettings, graph::Moves, tests::settings};
    use rand::{Rng, SeedableRng, rngs::StdRng, seq::IndexedRandom};
    use raphael_sim::{Action, Effects};

    fn group(offset: i32) -> Group {
        Group::new(Effects::new(), Potential { phase: 0, offset })
    }

    fn row(limit: u32, single: Vec<Arc>) -> Row {
        let either = Vec::new();
        Row::new(limit, group(0), Moves { single, either })
    }

    fn arc(child: u32, gain: u16, delay: u16, start: u16) -> Arc {
        Arc {
            child: FillRow::new(child),
            delay: delay.try_into().unwrap(),
            start,
            gain,
            quality: 0,
        }
    }

    /// Rows for which `FillRow` and `RowId` are the same order.
    fn rows(filled: Vec<Row>) -> Rows {
        let by_id = (0..filled.len() as u32).map(FillRow::new).collect();
        let counted_limits = filled.iter().map(|row| row.limit).collect();
        Rows {
            filled,
            by_id,
            counted_limits,
        }
    }

    // The limit is compared before `strip` rounds it to `W` columns, which would hide small
    // mistakes.
    #[test]
    fn no_column_beyond_the_limit_can_finish() {
        let actions = FULL_SEARCH_ACTIONS.map(|combo| match combo {
            ActionCombo::Single(action) => action,
            _ => Action::CarefulSynthesis,
        });
        let stop = AtomicFlag::new();
        let mut rng = StdRng::seed_from_u64(2);
        let mut tables = 0;
        for _ in 0..40 {
            let mut chosen: Vec<_> = actions.choose_multiple(&mut rng, 10).copied().collect();
            chosen.push(Action::BasicSynthesis);
            let mut settings = settings(&chosen);
            let sim = &mut settings.simulator_settings;
            sim.max_cp = rng.random_range(10..=80);
            sim.max_durability = 5 * rng.random_range(2..=8);
            sim.max_progress = rng.random_range(100..=1500);
            sim.adversarial = rng.random();
            let settings = CheckedSettings::new(settings).unwrap();
            let graph = compile(settings);
            let grid = Grid {
                cp_step: rng.random_range(1..=2),
                progress_scale: policy::WIDTHS[0],
            };
            let plan = match Plan::for_graph(&graph, grid, &stop) {
                Err(TableError::NoSolution) => continue,
                plan => plan.unwrap(),
            };
            tables += 1;
            let reach = reach(&plan.rows, &stop).unwrap();

            let target = plan
                .schedule
                .budget
                .demand(i32::from(settings.max_progress()));
            let every_column = Strip::covering(0, target as usize);
            let plan = plan.with_strip(every_column).unwrap();
            let plan = plan.fitting().ok().unwrap();
            let table = Table::build(plan, &stop).ok().unwrap();
            for (t, layer) in table.blocks().enumerate() {
                let limit = reach.last_column(t, every_column.width());
                for row in layer.chunks(every_column.width()) {
                    let last = row.iter().rposition(|&code| code != Code::CANNOT_FINISH);
                    assert!(last.is_none_or(|column| column <= limit));
                }
            }
        }
        assert!(tables > 0);
    }

    #[test]
    fn a_craft_without_enough_budget_has_no_solution() {
        // Five actions fit in the budget.
        let rows = rows(vec![row(10, vec![arc(0, 50, 2, 2)])]);
        let stop = AtomicFlag::new();
        assert!(strips(&rows, 250, &stop).is_ok());
        let result = strips(&rows, 251, &stop);
        assert!(matches!(result, Err(TableError::NoSolution)));
    }

    #[test]
    fn a_move_needs_its_whole_start_budget() {
        // The second of two moves has 8 of the 10 units left, which is less than its start.
        let single = arc(0, 50, 2, 10);
        let either = [arc(0, 40, 2, 10); 2];
        for (single, either, most) in [(vec![single], vec![], 50), (vec![], vec![either], 40)] {
            let row = Row::new(10, group(0), Moves { single, either });
            let rows = rows(vec![row]);
            let stop = AtomicFlag::new();
            assert!(strips(&rows, most, &stop).is_ok());
            let result = strips(&rows, most + 1, &stop);
            assert!(matches!(result, Err(TableError::NoSolution)));
        }
    }

    #[test]
    fn cancellation_abandons_strip_construction() {
        let stop = AtomicFlag::new();
        stop.set();
        let result = strips(&rows(vec![row(419, Vec::new())]), 112, &stop);
        assert!(matches!(result, Err(TableError::Interrupted)));
    }
}
