#[cfg(test)]
use super::{
    model::{Edge, Grid, Potential},
    schedule::{Graph, Nodes},
};
use super::{
    plan::{Blocks, FittingPlan, Plan},
    refusal::{Refusal, TableError},
    row::{Code, OutcomeRow, Scale, SourceRow, combine, raise_to_smaller, relax_strip},
    schedule::{ActiveRow, Arc, Row, Schedule},
    strip::{Strip, W},
};
use crate::AtomicFlag;
use crate::tropical::Statistics;
use crate::tropical::contour::policy;
#[cfg(test)]
use crate::tropical::graph::NodeId;
use rayon::prelude::*;

// A filled table. Only `build` creates one, so the cells always have the layout
// of the schedule.
pub(super) struct Table {
    schedule: Schedule,
    states: usize,
    blocks: Blocks,
    values: Vec<Code>,
}

impl Table {
    pub(super) fn build(
        plan: FittingPlan,
        stop: &AtomicFlag,
    ) -> Result<Self, (TableError, Box<Plan>)> {
        let plan = plan.into_plan();
        match fill(&plan, stop) {
            Ok(values) => Ok(Self {
                schedule: plan.schedule,
                states: plan.sizes.states,
                blocks: plan.blocks,
                values,
            }),
            Err(error) => Err((error, Box::new(plan))),
        }
    }

    #[cfg(test)]
    pub(super) fn try_grid(
        graph: &Graph,
        grid: Grid,
        layers: usize,
        stop: &AtomicFlag,
    ) -> Option<Self> {
        let plan = Plan::for_graph(graph, grid, stop).ok()?;
        let plan = plan.with_blocks(layers.try_into().ok()?)?.fitting().ok()?;
        Self::build(plan, stop).ok()
    }

    pub(super) fn count(&self, stats: &mut Statistics) {
        stats.bound_states = stats.bound_states.saturating_add(self.states);
        stats.bound_values = stats.bound_values.saturating_add(self.values.len());
    }

    #[inline]
    pub(super) fn schedule(&self) -> &Schedule {
        &self.schedule
    }

    #[inline]
    pub(super) fn read(&self, t: usize, cell: Lookup) -> Option<u32> {
        let Self {
            schedule, blocks, ..
        } = self;
        if cell.row.limit() < t {
            return Some(u32::from(schedule.scale.target));
        }
        let b = blocks.index(t);
        // Outside its own strip a layer has a known answer. Another layer
        // of the block may hold a value there that does not cover this one.
        let strip = if schedule.strips[t].contains(cell.demand) {
            blocks.strips[b]
        } else {
            schedule.strips[t]
        };
        read_cell(&self.values, blocks.origins[b], strip, cell, schedule.scale)
    }

    #[cfg(test)]
    pub(super) fn blocks(&self) -> impl Iterator<Item = &[Code]> {
        let ends = self.blocks.origins.windows(2);
        ends.map(|ends| &self.values[ends[0]..ends[1]])
    }

    #[cfg(test)]
    pub(super) fn check(&self, nodes: &Nodes) {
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
                        child = child.max(finish);
                    }
                    child.before(e.quality as u16)
                };
                for e in &g.edges()[i].single {
                    best = best.max(value(e));
                }
                for [normal, poor] in &g.edges()[i].either {
                    best = best.max(value(normal).min(value(poor)));
                }
            }
            assert_eq!(values[slot], best, "{t} {i} {y} {p}");
        }
    }
}

pub(super) struct Lookup {
    pub(super) row: ActiveRow,
    pub(super) demand: usize,
    pub(super) earned: u32,
}

// Return `None` if the cell cannot finish.
#[inline]
fn read_cell(
    values: &[Code],
    origin: usize,
    strip: Strip,
    cell: Lookup,
    scale: Scale,
) -> Option<u32> {
    let (lo, width) = (strip.lo(), strip.width());
    let Lookup {
        row,
        demand,
        earned,
    } = cell;
    if demand < lo {
        return Some(u32::from(scale.target));
    }
    if demand - lo >= width {
        return None;
    }
    let code = values[origin + row.index() * width + (demand - lo)];
    Some(earned + scale.quality(code)?)
}

fn fill(plan: &Plan, stop: &AtomicFlag) -> Result<Vec<Code>, TableError> {
    if stop.is_set() {
        return Err(TableError::Interrupted);
    }
    let len = plan.blocks.stored_cells();
    let mut values = Vec::new();
    if values.try_reserve_exact(len).is_err() {
        return Err(Refusal::OutOfMemory.into());
    }
    // Use all threads, because this is the first write to up to 1 GiB of memory.
    values.par_extend(rayon::iter::repeat_n(Code::CANNOT_FINISH, len));
    fill_layers(plan, stop, &mut values)?;
    Ok(values)
}

/// The cells of a sample of the rows, and how many values each way to compress them stores.
#[derive(Clone, Copy, Default)]
struct Repeats {
    cells: u64,
    rows: u64,
    /// Runs of equal cells along progress.
    runs: u64,
    /// Cells that differ from the same cell one layer lower, or that start a group of 64 layers.
    changes: u64,
    /// The same if qualities are rounded up to a twentieth of the base quality.
    rounded: u64,
}

impl std::ops::Add for Repeats {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self {
            cells: self.cells + o.cells,
            rows: self.rows + o.rows,
            runs: self.runs + o.runs,
            changes: self.changes + o.changes,
            rounded: self.rounded + o.rounded,
        }
    }
}

/// Fill the layers without storing them, and print how repetitive they are.
pub(super) fn report_repeats(plan: &Plan, name: &str) {
    const SAMPLE: usize = 8;
    let timer = web_time::Instant::now();
    let strips = &plan.schedule.strips;
    let sim_step = u32::from(plan.quality_step);
    let round = |code: Code| match code.raw() {
        code @ (0 | u16::MAX) => u32::from(code),
        code => u32::from(code).next_multiple_of(sim_step),
    };
    let rows = plan.rows.filled.len();
    let count = plan.sizes.longest_delay.get() + 1;
    let mut recent: Vec<Vec<Code>> = (0..count).map(|_| Vec::new()).collect();
    let mut sum = Repeats::default();
    for (t, strip) in strips.iter().enumerate() {
        recent.rotate_right(1);
        let (layer, past) = recent.split_at_mut(1);
        let layer = &mut layer[0];
        let cells = rows * strip.width();
        layer.reserve_exact(cells.saturating_sub(layer.len()));
        layer.resize(cells, Code::CANNOT_FINISH);
        fill_layer(plan, past, layer, t);
        let (layer, past) = (&*layer, &*past);
        sum = sum
            + plan.rows.by_id[..plan.sizes.live[t]]
                .par_iter()
                .step_by(SAMPLE)
                .map(|&row| {
                    let row = usize::from(row);
                    let cells = &layer[row * strip.width()..][..strip.width()];
                    let mut n = Repeats {
                        cells: cells.len() as u64,
                        rows: 1,
                        runs: 1,
                        ..Repeats::default()
                    };
                    n.runs += cells
                        .windows(2)
                        .filter(|w| w[0].raw() != w[1].raw())
                        .count() as u64;
                    for (i, &cell) in cells.iter().enumerate() {
                        let p = strip.lo() + i;
                        let old = (t % 64 != 0 && strips[t - 1].contains(p)).then(|| {
                            let width = strips[t - 1].width();
                            past[0][row * width + p - strips[t - 1].lo()]
                        });
                        n.changes += u64::from(old.is_none_or(|old| old.raw() != cell.raw()));
                        n.rounded += u64::from(old.is_none_or(|old| round(old) != round(cell)));
                    }
                    n
                })
                .reduce(Repeats::default, |a, b| a + b);
    }
    for (key, value) in [
        ("sampled", sum.cells),
        ("sampled_rows", sum.rows),
        ("runs", sum.runs),
        ("changes", sum.changes),
        ("rounded", sum.rounded),
    ] {
        eprintln!("timer {name}:{key} {value}");
    }
    eprintln!("timer {name}:seconds {}", timer.elapsed().as_secs_f64());
}

// Fill each layer in a buffer from the layers before it, and store it in its block.
fn fill_layers(plan: &Plan, stop: &AtomicFlag, values: &mut [Code]) -> Result<(), TableError> {
    let strips = &plan.schedule.strips;
    let rows = plan.rows.filled.len();
    // One buffer for each layer that an arc can read, and one for the layer being filled.
    // `rotate_right` below takes them from the end, so the last buffer is for layer 0.
    let count = plan.sizes.longest_delay.get() + 1;
    let mut recent = Vec::with_capacity(count);
    for first in (0..count).rev() {
        let widths = strips.iter().skip(first).step_by(count);
        let widest = widths.map(|strip| strip.width()).max().unwrap_or(0);
        let mut buffer = Vec::new();
        let cells = rows.checked_mul(widest);
        if cells.is_none_or(|cells| buffer.try_reserve_exact(cells).is_err()) {
            return Err(Refusal::OutOfMemory.into());
        }
        recent.push(buffer);
    }
    for (t, strip) in strips.iter().enumerate() {
        if stop.is_set() {
            return Err(TableError::Interrupted);
        }
        recent.rotate_right(1);
        let (layer, past) = recent.split_at_mut(1);
        let layer = &mut layer[0];
        layer.resize(rows * strip.width(), Code::CANNOT_FINISH);
        fill_layer(plan, past, layer, t);
        store(plan, values, layer, t);
    }
    Ok(())
}

// Fill layer t from the layers before it, starting with layer t - 1.
fn fill_layer(plan: &Plan, past: &[Vec<Code>], layer: &mut [Code], t: usize) {
    let Schedule { strips, scale, .. } = &plan.schedule;
    let update = FillLayer {
        past,
        strips,
        t,
        finish: scale.finish(),
    };
    parallel_chunks(layer, strips[t].width(), &plan.rows.filled, update);
}

fn store(plan: &Plan, values: &mut [Code], layer: &[Code], t: usize) {
    let Blocks {
        strips, origins, ..
    } = &plan.blocks;
    let b = plan.blocks.index(t);
    let strip = plan.schedule.strips[t];
    let skip = strip.lo() - strips[b].lo();
    let block = &mut values[origins[b]..origins[b + 1]];
    block
        .par_chunks_mut(strips[b].width())
        .zip(plan.rows.by_id[..plan.sizes.live[t]].par_iter())
        .with_min_len(policy::ROW_GRAIN)
        .for_each(|(dst, &row)| {
            let src = &layer[usize::from(row) * strip.width()..][..strip.width()];
            combine(&mut dst[skip..], src, 0);
        });
}

#[derive(Clone, Copy)]
struct FillLayer<'a> {
    // The layers before layer t that arcs can read, starting with layer t - 1. Each has a place for
    // every `FillRow`.
    past: &'a [Vec<Code>],
    strips: &'a [Strip],
    t: usize,
    finish: Code,
}

impl<'a> FillLayer<'a> {
    #[inline(always)]
    fn source(self, arc: &Arc) -> SourceRow<'a> {
        let delay = usize::from(arc.delay.get());
        let strip = self.strips[self.t - delay];
        let width = strip.width();
        let start = usize::from(arc.child) * width;
        SourceRow {
            strip,
            cells: &self.past[delay - 1][start..start + width],
        }
    }

    // Read only the completed layers. The caller has handed this task
    // exclusive access to one destination row, which starts at `CANNOT_FINISH`.
    #[inline(always)]
    fn fill_row(self, dst: &mut [Code], arcs: &[Arc]) {
        let Self {
            strips, t, finish, ..
        } = self;
        let to = strips[t];
        let mut i = 0;
        while i < arcs.len() {
            let a = &arcs[i];
            if a.start as usize > t {
                return;
            }
            relax_strip(dst, to, self.source(a), a.added, finish);
            i += 1;
        }
    }

    // Raise each cell to the smaller of the two outcomes of each touch that Poor can hit.
    #[cold]
    #[inline(never)]
    fn fill_either(self, dst: &mut [Code], touches: &[[Arc; 2]]) {
        let Self {
            strips, t, finish, ..
        } = self;
        let to = strips[t];
        let (blocks, tail) = dst.as_chunks_mut::<W>();
        debug_assert!(tail.is_empty() && blocks.len() * W == to.width());
        for touch in touches {
            if usize::from(touch[0].start) > t {
                return;
            }
            let [normal, poor] = touch
                .each_ref()
                .map(|arc| OutcomeRow::new(to, self.source(arc), arc.added, finish));
            raise_to_smaller(blocks, &normal, &poor);
        }
    }
}

impl ChunkUpdate<Row> for FillLayer<'_> {
    fn apply(&self, dst: &mut [Code], row: &Row) {
        // Above its limit, a row keeps the cells of an older layer. No arc reads them, because
        // `pack` refuses an arc whose child has too low a limit.
        if (row.limit as usize) < self.t {
            return;
        }
        dst.fill(Code::CANNOT_FINISH);
        self.fill_row(dst, &row.arcs.single);
        // This is empty in normal mode.
        if !row.arcs.either.is_empty() {
            self.fill_either(dst, &row.arcs.either);
        }
    }
}

trait ChunkUpdate<T>: Sync {
    fn apply(&self, dst: &mut [Code], row: &T);
}

fn parallel_chunks<T: Sync>(
    dst: &mut [Code],
    width: usize,
    rows: &[T],
    update: impl ChunkUpdate<T>,
) {
    dst.par_chunks_mut(width)
        .zip(rows.par_iter())
        .with_min_len(policy::ROW_GRAIN)
        .for_each(|(part, row)| update.apply(part, row));
}

#[cfg(test)]
mod tests {
    use super::super::{model::Specialists, tests::small_plan};
    use super::*;
    use crate::tropical::{CheckedSettings, tests::settings};
    use raphael_sim::{Action, ActionMask};

    #[test]
    fn read_cell_distinguishes_missing_lanes_from_zero() {
        let strip = Strip::unaligned(3, 0);
        let cell = |demand| Lookup {
            row: ActiveRow::new(0, 0),
            demand,
            earned: 0,
        };
        assert_eq!(
            read_cell(&[], 0, strip, cell(2), Scale { target: 13 }),
            Some(13)
        );
        assert_eq!(
            read_cell(&[], 0, strip, cell(3), Scale { target: 13 }),
            None
        );
        let one = Strip::unaligned(3, 1);
        let scale = Scale { target: 13 };
        assert_eq!(
            read_cell(&[scale.finish()], 0, one, cell(3), scale),
            Some(0)
        );
    }

    #[test]
    fn read_cell_reports_a_craft_that_cannot_finish_and_keeps_raw_quality() {
        let strip = Strip::unaligned(0, 1);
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
        let skipped = Code::CANNOT_FINISH;
        let below = scale.finish().before(4);
        let values = [skipped, skipped, skipped, below, Code::TARGET];
        let lo = usize::MAX - 1;
        let strip = Strip::unaligned(lo, 2);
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
        let graph = Graph::compile(
            CheckedSettings::new(settings).unwrap(),
            &stop,
            Specialists::Exact,
            policy::GRAPH_LIMIT,
        )
        .unwrap();
        let grid = Grid {
            cp_step: 1,
            progress_scale: policy::WIDTHS[0],
        };
        let exact = Table::try_grid(&graph, grid, 1, &stop).unwrap();
        let origins = &exact.blocks.origins;
        for (t, strip) in exact.schedule.strips.iter().enumerate() {
            for row in exact.values[origins[t]..origins[t + 1]].chunks(strip.width()) {
                // The cells that can finish come first. Formal verification of the shortcut in
                // `combine` needs this order.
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
                    expected[slot] = value.max(expected[slot]);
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
