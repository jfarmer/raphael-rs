use super::{
    plan::{FittingPlan, Plan},
    refusal::TableError,
    row::{Code, Scale},
    schedule::{Arc, Arcs, Schedule},
};
use crate::AtomicFlag;
use crate::tropical::Statistics;
use dp_tables::{
    length_table::NodeId,
    table::{Cell, End, Move, MoveOf, Row, Rules, Values},
};

/// The arcs of the rows of a table. The weight of a move is the quality that it adds.
pub(super) struct QualityMoves {
    rows: Vec<Arcs>,
    /// The code of a finish without more quality.
    finish: Code,
}

impl QualityMoves {
    pub(super) fn new(rows: Vec<Arcs>, scale: Scale) -> Self {
        Self {
            rows,
            finish: scale.finish(),
        }
    }
}

impl From<Arc> for Move<u16> {
    #[inline]
    fn from(arc: Arc) -> Self {
        Self {
            child: arc.child.into(),
            gain: arc.gain.into(),
            delay: arc.delay,
            start: arc.start,
            // The last action of a craft adds progress.
            end: if arc.gain > 0 {
                End::Allowed
            } else {
                End::Forbidden
            },
            weight: arc.quality,
        }
    }
}

impl Rules for QualityMoves {
    type Value = Code;

    const LEAST: Code = Code::CANNOT_FINISH;
    const MOST: Code = Code::TARGET;

    fn end(&self, _: usize) -> Option<Code> {
        Some(self.finish)
    }

    #[inline]
    fn moves(&self, NodeId(row): NodeId) -> impl Iterator<Item = MoveOf<Self>> {
        self.rows[row].arcs().single.iter().map(|&arc| arc.into())
    }

    #[inline]
    fn pairs(&self, NodeId(row): NodeId) -> impl Iterator<Item = [MoveOf<Self>; 2]> {
        let either = self.rows[row].arcs().either.iter();
        either.map(|pair| pair.map(Move::from))
    }
}

/// A filled table and what lookups need to find its cells.
pub(super) struct Table {
    schedule: Schedule,
    values: Values<Code>,
}

impl Table {
    pub(super) fn build(
        plan: FittingPlan,
        stop: &AtomicFlag,
    ) -> Result<Self, (TableError, Box<Plan>)> {
        let mut plan = plan.into_plan();
        let last = plan.table.values().layout().layers() - 1;
        match plan.table.extend(last, stop) {
            Ok(()) => Ok(Self {
                schedule: plan.schedule,
                values: plan.table.into_values(),
            }),
            Err(error) => {
                plan.table.clear();
                Err((error.into(), Box::new(plan)))
            }
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.values.bytes()
    }

    pub(super) fn count(&self, stats: &mut Statistics) {
        let cells = self.values.layout().cells();
        stats.bound_values = stats.bound_values.saturating_add(cells);
    }

    #[inline]
    pub(super) fn schedule(&self) -> &Schedule {
        &self.schedule
    }

    /// The quality that a state has earned and can still add with the budget of layer `t`. `demand`
    /// is the progress that it needs. Return `None` if it cannot finish.
    #[inline]
    pub(super) fn upper(&self, t: usize, row: Row, demand: usize, earned: u32) -> Option<u32> {
        let scale = self.schedule.scale;
        match self.values.cells(t, row).map(|cells| cells.at(demand)) {
            Some(Cell::Value(code)) => Some(earned + scale.quality(code)?),
            Some(Cell::Unneeded) | None => Some(u32::from(scale.target)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        model::{Edge, Grid, Potential},
        schedule::{Graph, Nodes, tests::compile},
        tests::small_plan,
    };
    use super::*;
    use crate::tropical::{CheckedSettings, graph::NodeId, tests::settings};
    use dp_tables::strip::W;
    use raphael_sim::{Action, ActionMask};

    impl Table {
        pub(in crate::tropical::contour::bound) fn try_grid(
            graph: &Graph,
            grid: Grid,
            layers: usize,
            stop: &AtomicFlag,
        ) -> Option<Self> {
            let plan = Plan::for_graph(graph, grid, stop).ok()?;
            let plan = plan.with_blocks(layers.try_into().ok()?)?.fitting().ok()?;
            Self::build(plan, stop).ok()
        }

        pub(in crate::tropical::contour::bound) fn blocks(&self) -> impl Iterator<Item = &[Code]> {
            let ends = self.blocks.origins.windows(2);
            ends.map(|ends| &self.values[ends[0]..ends[1]])
        }

        pub(in crate::tropical::contour::bound) fn check(&self, nodes: &Nodes) {
            let Self {
                schedule,
                blocks,
                values,
                ..
            } = self;
            // The recurrence can be read back only when each layer is stored.
            if !blocks.store_each_layer() {
                return;
            }
            let origins = &blocks.origins;
            let finish = schedule.scale.finish();
            let stride = values.len().div_ceil(200000).max(1);
            let Nodes {
                settings,
                relaxation,
                ..
            } = *nodes;
            let g = Graph::compile(settings, &AtomicFlag::new(), relaxation, usize::MAX).unwrap();
            assert!(g.nodes.by_id() == nodes.by_id());
            // The node of each row.
            let mut nodes = vec![0; schedule.places.len()];
            for (i, place) in schedule.places.iter().enumerate() {
                if let Some(place) = place {
                    let phase = schedule.budget.phase(g.nodes.by_id()[i].effects);
                    assert_eq!(place.potential.phase, phase);
                    nodes[place.row.index()] = i;
                }
            }
            for slot in (0..values.len()).step_by(stride) {
                let t = origins.partition_point(|&v| v <= slot) - 1;
                let k = slot - origins[t];
                let row = schedule.strips[t];
                let j = k / row.width();
                let p = k % row.width() + row.lo();
                let i = nodes[j];
                let Potential { phase, offset } = schedule.places[i].unwrap().potential;
                let y = t as i32 - offset;
                let mut best = Code::CANNOT_FINISH;
                if y >= schedule.budget.cost(0, 2, phase) {
                    let value = |e: &Edge| {
                        let NodeId(child) = e.child;
                        let child_phase = schedule.budget.phase(g.nodes.by_id()[child].effects);
                        let cost = schedule.budget.cost(e.cp, e.dur, phase - child_phase);
                        if y < cost {
                            return Code::CANNOT_FINISH;
                        }
                        let place = schedule.places[child].unwrap();
                        let next = (y - cost + place.potential.offset) as usize;
                        let r = schedule.budget.demand(e.progress) as usize;
                        let row = schedule.strips[next];
                        let idx = p.saturating_sub(r);
                        if idx < row.lo() {
                            return Code::TARGET;
                        }
                        if idx - row.lo() >= row.width() {
                            return Code::CANNOT_FINISH;
                        }
                        let pos = origins[next] + place.row.index() * row.width() + idx - row.lo();
                        assert!(next < t && pos < origins[next + 1]);
                        let mut child = values[pos];
                        if p <= r && e.progress > 0 {
                            child += finish;
                        }
                        child * e.quality as u16
                    };
                    for e in &g.edges()[i].single {
                        best += value(e);
                    }
                    for [normal, poor] in &g.edges()[i].either {
                        best += value(normal).worse(value(poor));
                    }
                }
                assert_eq!(values[slot], best, "{t} {i} {y} {p}");
            }
        }
    }

    #[test]
    fn read_cell_distinguishes_missing_lanes_from_zero() {
        let strip = Strip::covering(W, W);
        let scale = Scale { target: 13 };
        let cell = |demand| Lookup {
            row: ActiveRow::new(0, 0),
            demand,
            earned: 0,
        };
        let values = [scale.finish()];
        assert_eq!(read_cell(&values, 0, strip, cell(W - 1), scale), Some(13));
        assert_eq!(read_cell(&values, 0, strip, cell(2 * W), scale), None);
        assert_eq!(read_cell(&values, 0, strip, cell(W), scale), Some(0));
    }

    #[test]
    fn read_cell_reports_a_craft_that_cannot_finish_and_keeps_raw_quality() {
        let strip = Strip::covering(0, 0);
        let cell = |earned| Lookup {
            row: ActiveRow::new(0, 0),
            demand: 0,
            earned,
        };
        for target in [0, 1000, u16::MAX] {
            let read = |code, earned| read_cell(&[code], 0, strip, cell(earned), Scale { target });
            assert_eq!(read(Code::CANNOT_FINISH, 0), None);
            assert_eq!(read(Code::CANNOT_FINISH, u32::from(target)), None);
            assert_eq!(read(Code::TARGET, 65535), Some(65535 + u32::from(target)));
        }
    }

    #[test]
    fn read_cell_subtracts_the_strip_origin_before_adding_the_row_offset() {
        let scale = Scale { target: 5 };
        let mut values = [Code::CANNOT_FINISH; 1 + 2 * W];
        values[1 + W] = scale.finish() * 4;
        values[2 * W] = Code::TARGET;
        let lo = usize::MAX - (W - 1);
        let strip = Strip::covering(lo, lo);
        let cell = |demand| Lookup {
            row: ActiveRow::new(1, 0),
            demand,
            earned: 4,
        };
        assert_eq!(read_cell(&values, 1, strip, cell(lo), scale), Some(8));
        assert_eq!(
            read_cell(&values, 1, strip, cell(usize::MAX), scale),
            Some(9)
        );
    }

    fn check_blocks(allowed_actions: ActionMask, max_progress: u16, adversarial: bool) {
        let stop = AtomicFlag::new();
        let mut settings = settings(&[]);
        let sim = &mut settings.simulator_settings;
        sim.max_cp = 120;
        sim.max_durability = 40;
        sim.max_progress = max_progress;
        sim.max_quality = 6000;
        sim.base_progress = 250;
        sim.base_quality = 250;
        sim.job_level = 100;
        sim.allowed_actions = allowed_actions;
        sim.adversarial = adversarial;
        let graph = compile(CheckedSettings::new(settings).unwrap());
        let grid = Grid {
            cp_step: 1,
            progress_scale: policy::WIDTHS[0],
        };
        let exact = Table::try_grid(&graph, grid, 1, &stop).unwrap();
        let origins = &exact.blocks.origins;
        for (t, strip) in exact.schedule.strips.iter().enumerate() {
            for row in exact.values[origins[t]..origins[t + 1]].chunks(strip.width()) {
                // The cells that can finish come first. Formal verification of the shortcut in
                // `Code::raise` needs this order.
                assert!(row.is_sorted_by_key(|&code| code == Code::CANNOT_FINISH));
            }
        }
        for size in [2, 3, 6] {
            let table = Table::try_grid(&graph, grid, size, &stop).unwrap();
            let blocks = &table.blocks;
            let mut expected = vec![Code::CANNOT_FINISH; table.values.len()];
            for (t, strip) in exact.schedule.strips.iter().enumerate() {
                let b = blocks.index(t);
                let block = blocks.strips[b];
                for (i, &value) in exact.values[origins[t]..origins[t + 1]].iter().enumerate() {
                    let demand = strip.lo() + i % strip.width();
                    let slot =
                        blocks.origins[b] + i / strip.width() * block.width() + demand - block.lo();
                    expected[slot] += value;
                }
            }
            assert!(table.values == expected, "{size} layers");
            // Read every cell, and one past each end of its strip.
            let mut outside = 0;
            for (t, strip) in exact.schedule.strips.iter().enumerate() {
                let block = blocks.strips[blocks.index(t)];
                outside += usize::from(block.lo() < strip.lo());
                for row in 0..(origins[t + 1] - origins[t]) / strip.width() {
                    for demand in strip.lo().saturating_sub(1)..=strip.lo() + strip.width() {
                        let cell = || Lookup {
                            row: ActiveRow::new(row as u32, u32::MAX),
                            demand,
                            earned: 0,
                        };
                        let value = exact.read(t, cell());
                        assert!(table.read(t, cell()) >= value, "{size} {t} {row} {demand}");
                    }
                }
            }
            assert!(outside > 0);
        }
    }

    #[test]
    fn a_block_stores_the_maximum_of_its_layers() {
        check_blocks(ActionMask::regular(), 5000, false);
    }

    // The longest delay here belongs to Preparatory Touch when Poor can hit it. The combo
    // of Basic Touch and Standard Touch replaces it everywhere else.
    #[test]
    fn blocks_keep_the_layers_that_only_a_pair_reads() {
        use Action::*;
        let actions = [
            BasicSynthesis,
            BasicTouch,
            StandardTouch,
            PreparatoryTouch,
            WasteNot,
        ];
        let mask = actions.iter().fold(ActionMask::none(), |m, &a| m.add(a));
        check_blocks(mask, 2000, true);
    }

    #[test]
    fn cancellation_stops_filling() {
        let stop = AtomicFlag::new();
        let plan = small_plan();
        let mut values = vec![Code::CANNOT_FINISH; plan.blocks.stored_cells()];
        stop.set();
        assert_eq!(
            fill_layers(&plan, &stop, &mut values),
            Err(TableError::Interrupted)
        );
        let error = Table::build(plan.fitting().ok().unwrap(), &stop).err();
        assert!(matches!(error, Some((TableError::Interrupted, _))));
    }
}
