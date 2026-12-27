use super::{
    compressed::{self, Compressed, Compressor},
    plan::{Blocks, FittingPlan, Plan},
    refusal::{Refusal, TableError},
    row::{Code, OutcomeRow, Scale, SourceRow, combine, raise_to_smaller, relax_strip},
    schedule::{ActiveRow, Arc, FillRow, Row, Schedule},
    strip::{Strip, W},
};
#[cfg(test)]
use super::{
    model::{Edge, Grid, Potential},
    schedule::{Graph, Nodes},
};
use crate::AtomicFlag;
use crate::tropical::Statistics;
use crate::tropical::contour::policy;
#[cfg(test)]
use crate::tropical::graph::NodeId;
use rayon::prelude::*;

// A filled table. Only `build` and `build_compressed` create one, so the cells always have the
// layout of the schedule.
pub(super) struct Table {
    schedule: Schedule,
    states: usize,
    /// See `Plan::work`.
    work: u64,
    cells: Cells,
}

enum Cells {
    Blocks {
        blocks: Blocks,
        values: Vec<Code>,
    },
    /// Each layer on its own.
    Compressed(Compressed),
}

impl Table {
    pub(super) fn build(
        plan: FittingPlan,
        stop: &AtomicFlag,
    ) -> Result<Self, (TableError, Box<Plan>)> {
        let values = fill(&plan, stop);
        let (plan, blocks) = plan.into_parts();
        match values {
            Ok(values) => Ok(Self {
                schedule: plan.schedule,
                states: plan.sizes.states,
                work: plan.work,
                cells: Cells::Blocks { blocks, values },
            }),
            Err(error) => Err((error, Box::new(plan))),
        }
    }

    /// Fill a table that stores each layer, without repeated cells. Refuse it if it takes more
    /// than `limit` bytes.
    pub(super) fn build_compressed(
        plan: Plan,
        limit: usize,
        stop: &AtomicFlag,
    ) -> Result<Self, TableError> {
        let mut compressor = Compressor::new(&plan, limit)?;
        fill_layers(&plan, stop, |layer| compressor.push(layer))?;
        let cells = Cells::Compressed(compressor.finish());
        Ok(Self {
            schedule: plan.schedule,
            states: plan.sizes.states,
            work: plan.work,
            cells,
        })
    }

    /// Whether the table has the finest grid and stores each layer on its own.
    pub(super) fn is_finest(&self) -> bool {
        let each_layer = match &self.cells {
            Cells::Blocks { blocks, .. } => blocks.store_each_layer(),
            Cells::Compressed(_) => true,
        };
        each_layer && self.schedule.budget.is_finest()
    }

    pub(super) fn work(&self) -> u64 {
        self.work
    }

    fn stored_cells(&self) -> usize {
        match &self.cells {
            Cells::Blocks { values, .. } => values.len(),
            Cells::Compressed(cells) => cells.stored_cells(),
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
        let plan = plan.fitting(layers.try_into().ok()?).ok()?;
        Self::build(plan, stop).ok()
    }

    pub(super) fn count(&self, stats: &mut Statistics) {
        stats.bound_states = stats.bound_states.saturating_add(self.states);
        stats.bound_values = stats.bound_values.saturating_add(self.stored_cells());
    }

    #[inline]
    pub(super) fn schedule(&self) -> &Schedule {
        &self.schedule
    }

    #[inline]
    pub(super) fn read(&self, t: usize, cell: Lookup) -> Option<u32> {
        let schedule = &self.schedule;
        if cell.row.limit() < t {
            return Some(u32::from(schedule.scale.target));
        }
        match &self.cells {
            Cells::Blocks { blocks, values } => {
                let b = blocks.index(t);
                // Outside its own strip a layer has a known answer. Another layer
                // of the block may hold a value there that does not cover this one.
                let strip = if schedule.strips[t].contains(cell.demand) {
                    blocks.strips[b]
                } else {
                    schedule.strips[t]
                };
                let origin = blocks.origins[b];
                let code =
                    |row, column| values[origin + row * strip.width() + (column - strip.lo())];
                read_cell(code, strip, cell, schedule.scale)
            }
            Cells::Compressed(cells) => {
                let code = |row, column| cells.get(t, row, column);
                read_cell(code, schedule.strips[t], cell, schedule.scale)
            }
        }
    }

    #[cfg(test)]
    fn uncompressed(&self) -> (&Blocks, &[Code]) {
        match &self.cells {
            Cells::Blocks { blocks, values } => (blocks, values),
            Cells::Compressed(_) => panic!("test requires a table that is not compressed"),
        }
    }

    #[cfg(test)]
    pub(super) fn blocks(&self) -> impl Iterator<Item = &[Code]> {
        let (blocks, values) = self.uncompressed();
        let ends = blocks.origins.windows(2);
        ends.map(|ends| &values[ends[0]..ends[1]])
    }

    #[cfg(test)]
    pub(super) fn check(&self, nodes: &Nodes) {
        let schedule = &self.schedule;
        // `check_blocks` compares a compressed table with one that is checked here.
        let Cells::Blocks { blocks, values } = &self.cells else {
            return;
        };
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

// Return `None` if the cell cannot finish. `code` returns the cell of a row and a column of `strip`.
#[inline]
fn read_cell(
    code: impl FnOnce(usize, usize) -> Code,
    strip: Strip,
    cell: Lookup,
    scale: Scale,
) -> Option<u32> {
    let Lookup {
        row,
        demand,
        earned,
    } = cell;
    if demand < strip.lo() {
        return Some(u32::from(scale.target));
    }
    if !strip.contains(demand) {
        return None;
    }
    Some(earned + scale.quality(code(row.index(), demand))?)
}

pub(super) fn with_capacity<T>(len: usize) -> Result<Vec<T>, Refusal> {
    let mut list = Vec::new();
    list.try_reserve_exact(len)
        .map_err(|_| Refusal::OutOfMemory)?;
    Ok(list)
}

/// A list of `len` copies of `value`.
pub(super) fn filled<T: Copy + Send + Sync>(len: usize, value: T) -> Result<Vec<T>, Refusal> {
    let mut list = with_capacity(len)?;
    resize(&mut list, len, value);
    Ok(list)
}

/// `Vec::resize` for a list that has the capacity.
pub(super) fn resize<T: Copy + Send + Sync>(list: &mut Vec<T>, len: usize, value: T) {
    debug_assert!(len <= list.capacity());
    list.truncate(len);
    let more = len - list.len();
    // Use all threads, because this can be the first write to up to 1 GiB of memory.
    list.par_extend(rayon::iter::repeat_n(value, more));
}

fn fill(plan: &FittingPlan, stop: &AtomicFlag) -> Result<Vec<Code>, TableError> {
    if stop.is_set() {
        return Err(TableError::Interrupted);
    }
    let mut values = filled(plan.blocks().stored_cells(), Code::CANNOT_FINISH)?;
    fill_layers(plan.plan(), stop, |layer| {
        store(plan, &mut values, layer);
        Ok(())
    })?;
    Ok(values)
}

/// A layer whose rows are all filled.
pub(super) struct FilledLayer<'a> {
    pub(super) t: usize,
    pub(super) strip: Strip,
    cells: &'a [Code],
}

impl FilledLayer<'_> {
    pub(super) fn row(&self, row: FillRow) -> &[Code] {
        let width = self.strip.width();
        &self.cells[usize::from(row) * width..][..width]
    }
}

/// The number of cells in each buffer of `fill_layers`, or `None` if it does not fit in a `usize`.
fn recent_cells(plan: &Plan) -> impl ExactSizeIterator<Item = Option<usize>> {
    let strips = &plan.schedule.strips;
    let rows = plan.rows.filled.len();
    // One buffer for each layer that an arc can read, and one for the layer being filled.
    // `rotate_right` in `fill_layers` takes them from the end, so the last buffer is for layer 0.
    let count = plan.sizes.longest_delay.get() + 1;
    (0..count).rev().map(move |first| {
        let widths = strips.iter().skip(first).step_by(count);
        let widest = widths.map(|strip| strip.width()).max().unwrap_or(0);
        rows.checked_mul(widest)
    })
}

/// The memory in bytes of the buffers of `build_compressed`.
pub(super) fn compressed_buffers(plan: &Plan) -> Option<usize> {
    let mut cells = compressed::buffer_cells(plan)?;
    for buffer in recent_cells(plan) {
        cells = cells.checked_add(buffer?)?;
    }
    cells.checked_mul(size_of::<Code>())
}

// Fill each layer in a buffer from the layers before it, and call `store` with it.
fn fill_layers(
    plan: &Plan,
    stop: &AtomicFlag,
    mut store: impl FnMut(FilledLayer<'_>) -> Result<(), Refusal>,
) -> Result<(), TableError> {
    let strips = &plan.schedule.strips;
    let rows = plan.rows.filled.len();
    let recent_cells = recent_cells(plan);
    let mut recent = Vec::with_capacity(recent_cells.len());
    for cells in recent_cells {
        recent.push(Recent {
            cells: with_capacity(cells.ok_or(Refusal::OutOfMemory)?)?,
            changed: filled(rows, 0)?,
        });
    }
    let mut work = Work::default();
    let start = std::time::Instant::now();
    let mut storing = std::time::Duration::ZERO;
    for (t, &strip) in strips.iter().enumerate() {
        if stop.is_set() {
            return Err(TableError::Interrupted);
        }
        recent.rotate_right(1);
        let (layer, past) = recent.split_at_mut(1);
        let layer = &mut layer[0];
        layer
            .cells
            .resize(rows * strip.width(), Code::CANNOT_FINISH);
        work = work.add(fill_layer(plan, past, layer, t));
        let filled = std::time::Instant::now();
        store(FilledLayer {
            t,
            strip,
            cells: &layer.cells,
        })?;
        storing += filled.elapsed();
    }
    log::debug!(
        "beam delta fill {:.3} store {:.3} rows {} changed {} arcs {} read {} blocks {} of {}",
        (start.elapsed() - storing).as_secs_f64(),
        storing.as_secs_f64(),
        work.rows,
        work.changed,
        work.arcs,
        work.read,
        work.read_blocks,
        work.blocks
    );
    Ok(())
}

/// A layer that later layers can read.
struct Recent {
    cells: Vec<Code>,
    /// For each row, the blocks of `W` columns that differ from the layer before.
    changed: Vec<u64>,
}

#[derive(Clone, Copy, Default)]
struct Work {
    rows: u64,
    changed: u64,
    arcs: u64,
    read: u64,
    blocks: u64,
    read_blocks: u64,
}

impl Work {
    fn add(self, other: Self) -> Self {
        Self {
            rows: self.rows + other.rows,
            changed: self.changed + other.changed,
            arcs: self.arcs + other.arcs,
            read: self.read + other.read,
            blocks: self.blocks + other.blocks,
            read_blocks: self.read_blocks + other.read_blocks,
        }
    }
}

// Fill layer t from the layers before it, starting with layer t - 1.
fn fill_layer(plan: &Plan, past: &[Recent], layer: &mut Recent, t: usize) -> Work {
    let Schedule { strips, scale, .. } = &plan.schedule;
    let update = FillLayer {
        past,
        strips,
        t,
        finish: scale.finish(),
    };
    layer
        .cells
        .par_chunks_mut(strips[t].width())
        .zip(&mut layer.changed)
        .zip(plan.rows.filled.par_iter().enumerate())
        .with_min_len(policy::ROW_GRAIN)
        .map(|((dst, changed), (i, row))| update.apply(dst, changed, i, row))
        .reduce(Work::default, Work::add)
}

fn store(plan: &FittingPlan, values: &mut [Code], layer: FilledLayer<'_>) {
    let blocks = plan.blocks();
    let Blocks {
        strips, origins, ..
    } = blocks;
    let Plan { rows, sizes, .. } = plan.plan();
    let b = blocks.index(layer.t);
    let skip = layer.strip.lo() - strips[b].lo();
    let block = &mut values[origins[b]..origins[b + 1]];
    block
        .par_chunks_mut(strips[b].width())
        .zip(rows.by_id[..sizes.live[layer.t]].par_iter())
        .with_min_len(policy::ROW_GRAIN)
        .for_each(|(dst, &row)| {
            combine(&mut dst[skip..], layer.row(row), 0);
        });
}

#[derive(Clone, Copy)]
struct FillLayer<'a> {
    // The layers before layer t that arcs can read, starting with layer t - 1. Each has a place for
    // every `FillRow`.
    past: &'a [Recent],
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
            cells: &self.past[delay - 1].cells[start..start + width],
        }
    }

    /// The blocks of the source row that can raise a cell above its value in layer `t - 1`. That
    /// layer has read the layer before the one that the arc reads now.
    #[inline(always)]
    fn new_blocks(self, arc: &Arc) -> u64 {
        if usize::from(arc.start) == self.t {
            return u64::MAX;
        }
        let delay = usize::from(arc.delay.get());
        let t = self.t - delay;
        // The columns below a strip count as `TARGET`.
        if self.strips[t].lo() != self.strips[t - 1].lo() {
            return u64::MAX;
        }
        self.past[delay - 1].changed[usize::from(arc.child)]
    }

    // Read only the completed layers. The caller has handed this task
    // exclusive access to one destination row, which starts at `CANNOT_FINISH`.
    #[inline(always)]
    fn fill_row(self, dst: &mut [Code], arcs: &[Arc], work: &mut Work) {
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
            work.arcs += 1;
            let blocks = self.new_blocks(a);
            let count = (self.source(a).strip.width() / W) as u64;
            work.blocks += count;
            work.read_blocks += u64::from(blocks.count_ones()).min(count);
            if blocks != 0 {
                work.read += 1;
                relax_strip(dst, to, self.source(a), a.added, finish);
            }
            i += 1;
        }
    }

    // Raise each cell to the smaller of the two outcomes of each touch that Poor can hit.
    #[cold]
    #[inline(never)]
    fn fill_either(self, dst: &mut [Code], touches: &[[Arc; 2]], work: &mut Work) {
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
            work.arcs += 2;
            if !touch.iter().any(|arc| self.new_blocks(arc) != 0) {
                continue;
            }
            work.read += 2;
            let [normal, poor] = touch
                .each_ref()
                .map(|arc| OutcomeRow::new(to, self.source(arc), arc.added, finish));
            raise_to_smaller(blocks, &normal, &poor);
        }
    }
}

impl FillLayer<'_> {
    fn apply(self, dst: &mut [Code], changed: &mut u64, i: usize, row: &Row) -> Work {
        // Above its limit, a row keeps the cells of an older layer. No arc reads them, because
        // `pack` refuses an arc whose child has too low a limit.
        if (row.limit as usize) < self.t {
            return Work::default();
        }
        let mut work = Work {
            rows: 1,
            ..Work::default()
        };
        // A larger budget never lowers a cell, so start with the cells of the layer before.
        let before = self.before(i);
        let (same, more) = dst.split_at_mut(before.len());
        same.copy_from_slice(before);
        more.fill(Code::CANNOT_FINISH);
        self.fill_row(dst, &row.arcs.single, &mut work);
        // This is empty in normal mode.
        if !row.arcs.either.is_empty() {
            self.fill_either(dst, &row.arcs.either, &mut work);
        }
        assert!(dst.len() <= 64 * W);
        *changed = 0;
        for (i, cells) in dst.chunks(W).enumerate() {
            let old = |j: usize| before.get(i * W + j).copied();
            let new = (cells.iter().enumerate())
                .any(|(j, &code)| code != old(j).unwrap_or(Code::CANNOT_FINISH));
            *changed |= u64::from(new) << i;
        }
        work.changed += u64::from(*changed != 0);
        work
    }

    /// The cells of row `i` in the layer before, from the first column of this layer on.
    fn before(&self, i: usize) -> &[Code] {
        let Some(before) = self.t.checked_sub(1) else {
            return &[];
        };
        let (from, to) = (self.strips[before], self.strips[self.t]);
        let row = &self.past[0].cells[i * from.width()..][..from.width()];
        let row = &row[(to.lo() - from.lo()).min(row.len())..];
        &row[..row.len().min(to.width())]
    }
}

#[cfg(test)]
mod tests {
    use super::super::{model::Specialists, tests::small_plan};
    use super::*;
    use crate::tropical::{CheckedSettings, tests::settings};
    use raphael_sim::{Action, ActionMask};
    use std::num::NonZeroUsize;

    #[test]
    fn read_cell_distinguishes_missing_lanes_from_zero() {
        let strip = Strip::unaligned(3, 0);
        let cell = |demand| Lookup {
            row: ActiveRow::new(0, 0),
            demand,
            earned: 0,
        };
        let missing = |_, _| panic!("the strip has no such cell");
        assert_eq!(
            read_cell(missing, strip, cell(2), Scale { target: 13 }),
            Some(13)
        );
        assert_eq!(
            read_cell(missing, strip, cell(3), Scale { target: 13 }),
            None
        );
        let one = Strip::unaligned(3, 1);
        let scale = Scale { target: 13 };
        assert_eq!(
            read_cell(|_, _| scale.finish(), one, cell(3), scale),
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
            let read = |code, earned| read_cell(|_, _| code, strip, cell(earned), Scale { target });
            assert_eq!(read(Code::CANNOT_FINISH, 0), None);
            assert_eq!(read(Code::CANNOT_FINISH, u32::from(target)), None);
            assert_eq!(read(Code::TARGET, 65535), Some(65535 + u32::from(target)));
        }
    }

    #[test]
    fn read_cell_passes_the_column_and_adds_the_earned_quality() {
        let scale = Scale { target: 5 };
        let below = scale.finish().before(4);
        let lo = usize::MAX - 1;
        let strip = Strip::unaligned(lo, 2);
        let code = |row, column| {
            assert_eq!(row, 1);
            [below, Code::TARGET][column - lo]
        };
        let cell = |demand| Lookup {
            row: ActiveRow::new(1, 0),
            demand,
            earned: 4,
        };
        assert_eq!(read_cell(code, strip, cell(lo), scale), Some(8));
        assert_eq!(read_cell(code, strip, cell(usize::MAX), scale), Some(9));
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
        let grid = Grid::FINEST;
        let exact = Table::try_grid(&graph, grid, 1, &stop).unwrap();
        exact.check(&graph.nodes);
        let (exact_blocks, exact_values) = exact.uncompressed();
        let origins = &exact_blocks.origins;
        for (t, strip) in exact.schedule.strips.iter().enumerate() {
            for row in exact_values[origins[t]..origins[t + 1]].chunks(strip.width()) {
                // The cells that can finish come first. Formal verification of the shortcut in
                // `combine` needs this order.
                assert!(row.is_sorted_by_key(|&code| code == Code::CANNOT_FINISH));
            }
        }
        let plan = Plan::for_graph(&graph, grid, &stop).unwrap();
        // The table has several groups, a shorter last group, and rows that end inside a group.
        let layers = plan.sizes.live.len();
        assert!(layers > compressed::LAYERS && !layers.is_multiple_of(compressed::LAYERS));
        let mut groups = plan.sizes.live.chunks(compressed::LAYERS);
        assert!(groups.any(|live| live[0] > live[live.len() - 1]));
        // The table is refused at the first group in which a cell changes.
        let least = compressed::least_bytes(&plan, 0);
        let mut compressor = Compressor::new(&plan, least).unwrap();
        let mut filled = 0;
        let refused = fill_layers(&plan, &stop, |layer| {
            compressor.push(layer)?;
            filled += 1;
            Ok(())
        });
        assert_eq!(refused, Err(Refusal::TableTooLarge.into()));
        assert!(filled > 0);
        let compressed = Table::build_compressed(plan, usize::MAX, &stop).unwrap();
        assert!(compressed.stored_cells() < exact_values.len() / 2);
        // Read every cell, and one past each end of its strip.
        for (t, strip) in exact.schedule.strips.iter().enumerate() {
            for row in 0..(origins[t + 1] - origins[t]) / strip.width() {
                for demand in strip.lo().saturating_sub(1)..=strip.lo() + strip.width() {
                    let cell = || Lookup {
                        row: ActiveRow::new(row as u32, u32::MAX),
                        demand,
                        earned: 0,
                    };
                    let value = exact.read(t, cell());
                    assert_eq!(compressed.read(t, cell()), value, "{t} {row} {demand}");
                }
            }
        }
        for size in [2, 3, 6] {
            let table = Table::try_grid(&graph, grid, size, &stop).unwrap();
            let (blocks, values) = table.uncompressed();
            let mut expected = vec![Code::CANNOT_FINISH; values.len()];
            for (t, strip) in exact.schedule.strips.iter().enumerate() {
                let b = blocks.index(t);
                let block = blocks.strips[b];
                for (i, &value) in exact_values[origins[t]..origins[t + 1]].iter().enumerate() {
                    let demand = strip.lo() + i % strip.width();
                    let slot =
                        blocks.origins[b] + i / strip.width() * block.width() + demand - block.lo();
                    expected[slot] = value.max(expected[slot]);
                }
            }
            assert!(values == expected, "{size} layers");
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
        stop.set();
        assert_eq!(
            fill_layers(&plan, &stop, |_| panic!("no layer is filled")),
            Err(TableError::Interrupted)
        );
        let plan = plan.fitting(NonZeroUsize::MIN).ok().unwrap();
        let error = Table::build(plan, &stop).err();
        assert!(matches!(error, Some((TableError::Interrupted, _))));
    }
}
