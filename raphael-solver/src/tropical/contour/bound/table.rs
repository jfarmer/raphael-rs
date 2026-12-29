use super::{
    plan::{FittingPlan, Plan},
    refusal::TableError,
    row::{Code, Scale},
    schedule::{Arc, PackedRow, Schedule},
};
use crate::AtomicFlag;
use crate::tropical::Statistics;
use dp_tables::{
    NodeId,
    memory::vec_bytes,
    table::{Cell, End, Move, MoveOf, Row, Rules, Values},
};

/// The arcs of the rows of a table. The weight of a move is the quality that it adds.
struct Split {
    whole: [Vec<dp_tables::row::WholeMove<u16>>; 2],
    starts: [Vec<u16>; 2],
    edges: Vec<dp_tables::row::WholeMove<u16>>,
    edge_starts: Vec<u16>,
}

pub(super) struct QualityMoves {
    rows: Vec<PackedRow>,
    split: Vec<Split>,
    /// The code of a finish without more quality.
    finish: Code,
}

impl QualityMoves {
    pub(super) fn new(rows: Vec<PackedRow>, scale: Scale) -> Self {
        let split = rows.iter().map(|row| {
            let mut s = Split { whole: [Vec::new(), Vec::new()], starts: [Vec::new(), Vec::new()], edges: Vec::new(), edge_starts: Vec::new() };
            for &arc in &row.arcs().single {
                let i = usize::from(arc.quality != 0);
                let m = dp_tables::row::WholeMove { child: NodeId::from(arc.child).0 as u32, delay: arc.delay.get(), gain: arc.gain, weight: arc.quality };
                s.whole[i].push(m);
                s.starts[i].push(arc.start);
                if arc.gain > 0 {
                    s.edges.push(m);
                    s.edge_starts.push(arc.start);
                }
            }
            s
        }).collect();
        Self {
            split,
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
            gain: arc.gain,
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
    fn whole(&self, NodeId(row): NodeId, t: usize) -> Option<[&[dp_tables::row::WholeMove<u16>]; 2]> {
        let s = &self.split[row];
        Some([0, 1].map(|i| {
            let starts = &s.starts[i];
            let n = if starts.last().is_none_or(|&s| usize::from(s) <= t) { starts.len() } else { starts.partition_point(|&s| usize::from(s) <= t) };
            &s.whole[i][..n]
        }))
    }

    #[inline]
    fn edges(&self, NodeId(row): NodeId, t: usize) -> &[dp_tables::row::WholeMove<u16>] {
        let s = &self.split[row];
        let n = if s.edge_starts.last().is_none_or(|&s| usize::from(s) <= t) { s.edges.len() } else { s.edge_starts.partition_point(|&s| usize::from(s) <= t) };
        &s.edges[..n]
    }

    #[inline]
    fn pairs(&self, NodeId(row): NodeId) -> impl Iterator<Item = [MoveOf<Self>; 2]> {
        let either = self.rows[row].arcs().either.iter();
        either.map(|pair| pair.map(Move::from))
    }

    fn bytes(&self) -> usize {
        let arcs = self.rows.iter().map(|row| row.arcs().bytes());
        vec_bytes(&self.rows) + arcs.sum::<usize>()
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
        let Plan { schedule, table } = plan.into_plan();
        {
            let l = table.values().layout();
            let (mut calls, mut arcs, mut narrow) = (0u64, 0u64, 0u64);
            for r in &table.rules().rows {
                let n = (r.limit as usize).min(l.layers() - 1);
                for a in r.arcs().iter() { arcs += 1; calls += (n + 1).saturating_sub(a.start as usize) as u64; if a.gain == 0 { narrow += 1; } }
            }
            let mut k = [0u64; 5];
            for r in &table.rules().rows {
                let n = (r.limit as usize).min(l.layers() - 1);
                let c = |start: u16| (n + 1).saturating_sub(start as usize) as u64;
                for a in &r.arcs().single { k[if a.gain > 0 { 2 } else if a.quality > 0 { 1 } else { 0 }] += c(a.start); }
                for a in &r.arcs().either { k[3] += c(a[0].start); }
                k[4] += n as u64;
            }
            println!("KINDS one/quality/shift/pair/rows M {:?}", k.map(|x| x as f64 / 1e6));
            let w: Vec<_> = (0..l.layers()).map(|t| l.needed(t)).collect();
            println!("FILL calls_M={:.1} cells_M={:.1} rows={} arcs={arcs} gain0={narrow} layers={} mean_w={:.1} max_w={} lo0={} stored_MB={}", calls as f64 / 1e6, table.work() as f64 / 1e6, table.rules().rows.len(), l.layers(), w.iter().map(|s| s.width()).sum::<usize>() as f64 / w.len() as f64, w.iter().map(|s| s.width()).max().unwrap(), w.iter().filter(|s| s.lo() == 0).count(), l.cells() >> 19);
        }
        let timer = crate::utils::ScopedTimer::new("C fill");
        let filled = table.fill(stop);
        drop(timer);
        println!("PARTS M fill/first write/store/keep old/resize {:?}", std::mem::take(&mut *dp_tables::table::PARTS.lock().unwrap()).map(|x| x / 1_000_000));
        match filled {
            Ok(values) => Ok(Self { schedule, values }),
            Err((error, table)) => Err((
                error.into(),
                Box::new(Plan {
                    schedule,
                    table: *table,
                }),
            )),
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.schedule.bytes() + self.values.bytes()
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
    /// is the progress that it needs. This is the target if `demand` is below the columns of the
    /// layer. Return `None` if the state cannot finish.
    #[inline]
    pub(super) fn upper(&self, t: usize, row: Row, demand: usize, earned: u32) -> Option<u32> {
        let scale = self.schedule.scale;
        match self.values.read(t, row, demand) {
            Cell::Value(code) => Some(earned + scale.quality(code)?),
            Cell::Unneeded => Some(u32::from(scale.target)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        model::{Edge, Grid, Potential},
        schedule::{Graph, Nodes, Place, tests::compile},
        tests::small_plan,
    };
    use super::*;
    use crate::tropical::{CheckedSettings, contour::policy, tests::settings};
    use dp_tables::row::Value;
    use raphael_sim::{Action, ActionMask};
    use std::num::NonZeroUsize;

    impl Table {
        pub(in crate::tropical::contour::bound) fn try_grid(
            graph: &Graph,
            grid: Grid,
            layers: usize,
            stop: &AtomicFlag,
        ) -> Option<Self> {
            let mut plan = Plan::for_graph(graph, grid, stop).ok()?;
            plan.share(layers.try_into().ok()?);
            Self::build(plan.fitting().ok()?, stop).ok()
        }

        pub(in crate::tropical::contour::bound) fn values(&self) -> &Values<Code> {
            &self.values
        }

        /// The needed cells of every row in every layer.
        pub(in crate::tropical::contour::bound) fn rows(
            &self,
        ) -> impl Iterator<Item = (usize, Row, Vec<Code>)> {
            let layout = self.values.layout();
            let rows = self.schedule.places.iter().flatten().map(|place| place.row);
            (0..layout.layers()).flat_map(move |t| {
                rows.clone().filter_map(move |row| {
                    self.values.cells(t, row)?;
                    let strip = layout.needed(t);
                    let columns = strip.lo()..strip.lo() + strip.width();
                    let cells = columns.map(|column| match self.values.read(t, row, column) {
                        Cell::Value(code) => code,
                        Cell::Unneeded => unreachable!("the strip has the column"),
                    });
                    Some((t, row, cells.collect()))
                })
            })
        }

        pub(in crate::tropical::contour::bound) fn check(&self, nodes: &Nodes) {
            let Self { schedule, values } = self;
            let layout = values.layout();
            // The recurrence can be read back only when each layer is stored.
            if layout.shared() != NonZeroUsize::MIN {
                return;
            }
            let finish = schedule.scale.finish();
            let stride = layout.cells().div_ceil(200000).max(1);
            let g = Graph::compile(nodes.settings, &AtomicFlag::new()).unwrap();
            assert!(g.nodes.by_id() == nodes.by_id());
            let check = |t: usize, i: usize, p: usize| {
                let Place { potential, row } = schedule.places[i].unwrap();
                let Cell::Value(cell) = values.read(t, row, p) else {
                    unreachable!("the layer needs the row");
                };
                let Potential { phase, offset } = potential;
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
                        assert!(next < t && values.cells(next, place.row).is_some());
                        let r = schedule.budget.demand(e.progress) as usize;
                        match values.read(next, place.row, p.saturating_sub(r)) {
                            Cell::Value(mut child) => {
                                if p <= r && e.progress > 0 {
                                    child += finish;
                                }
                                child * e.quality as u16
                            }
                            Cell::Unneeded => Code::TARGET,
                        }
                    };
                    for e in &g.edges()[i].single {
                        best += value(e);
                    }
                    for [normal, poor] in &g.edges()[i].either {
                        best += value(normal).worse(value(poor));
                    }
                }
                assert_eq!(cell, best, "{t} {i} {y} {p}");
            };
            let mut skipped = 0;
            for t in 0..layout.layers() {
                let strip = layout.needed(t);
                for (i, place) in schedule.places.iter().enumerate() {
                    let Some(place) = place else { continue };
                    if values.cells(t, place.row).is_none() {
                        continue;
                    }
                    let phase = schedule.budget.phase(g.nodes.by_id()[i].effects);
                    assert_eq!(place.potential.phase, phase);
                    for p in (skipped..strip.width()).step_by(stride) {
                        check(t, i, strip.lo() + p);
                    }
                    let checked = strip.width().saturating_sub(skipped).div_ceil(stride);
                    skipped = skipped + checked * stride - strip.width();
                }
            }
        }
    }

    fn check_shared_layers(allowed_actions: ActionMask, max_progress: u16, adversarial: bool) {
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
        for (_, _, cells) in exact.rows() {
            // The cells that can finish come first. Formal verification of the shortcut in
            // `Code::raise` needs this order.
            assert!(cells.is_sorted_by_key(|&code| code == Code::CANNOT_FINISH));
        }
        for size in [2, 3, 6] {
            let table = Table::try_grid(&graph, grid, size, &stop).unwrap();
            assert!(table.bytes() < exact.bytes());
            for (t, row, cells) in exact.rows() {
                let first = exact.values.layout().needed(t).lo();
                // Read one more column at each end.
                for demand in first.saturating_sub(1)..=first + cells.len() {
                    let [value, upper] = [&exact, &table].map(|x| x.upper(t, row, demand, 0));
                    assert!(upper >= value, "{size} {t} {row:?} {demand}");
                    // Quality above the target does not count.
                    let target = u32::from(table.schedule.scale.target);
                    let after = table.upper(t, row, demand, u16::MAX.into());
                    assert_eq!(after.map(|after| after.min(target)), upper.map(|_| target));
                }
            }
        }
    }

    #[test]
    fn shared_layers_are_upper_bounds() {
        check_shared_layers(ActionMask::regular(), 5000, false);
    }

    // The longest delay here belongs to Preparatory Touch when Poor can hit it. The combo
    // of Basic Touch and Standard Touch replaces it everywhere else.
    #[test]
    fn shared_layers_keep_the_layers_that_only_a_pair_reads() {
        use Action::*;
        let actions = [
            BasicSynthesis,
            BasicTouch,
            StandardTouch,
            PreparatoryTouch,
            WasteNot,
        ];
        let mask = actions.iter().fold(ActionMask::none(), |m, &a| m.add(a));
        check_shared_layers(mask, 2000, true);
    }

    #[test]
    fn cancellation_stops_filling() {
        let stop = AtomicFlag::new();
        let plan = small_plan();
        stop.set();
        let error = Table::build(plan.fitting().ok().unwrap(), &stop).err();
        assert!(matches!(error, Some((TableError::Interrupted, _))));
    }
}
