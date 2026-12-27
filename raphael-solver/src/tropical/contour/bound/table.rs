use super::{
    compressed::{self, Compressed, Compressor},
    plan::{Blocks, FittingPlan, Plan, Storage},
    refusal::{Refusal, TableError},
    row::{Code, OutcomeRow, Scale, SourceRow, Source, combine, raise_to_best, raise_to_smaller, relax_layers},
    schedule::{ActiveRow, Arc, FillRow, Row, Schedule},
    strip::{Strip, W},
};
use crate::AtomicFlag;
use crate::tropical::Statistics;
use crate::tropical::contour::policy;
use rayon::prelude::*;

// A filled table. Only `build` creates one, so the cells always have the layout
// of the schedule.
pub(super) struct Table {
    schedule: Schedule,
    cells: Cells,
}

enum Cells {
    Compressed(Compressed),
    Blocks { blocks: Blocks, values: Vec<Code> },
}

impl Table {
    pub(super) fn build(
        plan: FittingPlan,
        stop: &AtomicFlag,
    ) -> Result<Self, (TableError, Box<Plan>)> {
        let (plan, storage) = plan.into_parts();
        let cells = match storage {
            Storage::Compressed { limit } => {
                let start = std::time::Instant::now();
                let cells = compress(&plan, limit, stop).map(Cells::Compressed);
                log::debug!(
                    "beam finest {} seconds {:.3} rows {} layers {}",
                    cells.is_ok(),
                    start.elapsed().as_secs_f64(),
                    plan.rows.filled.len(),
                    plan.schedule.strips.len()
                );
                cells
            }
            Storage::Blocks(blocks) => {
                fill(&plan, &blocks, stop).map(|values| Cells::Blocks { blocks, values })
            }
        };
        match cells {
            Ok(cells) => Ok(Self {
                schedule: plan.schedule,
                cells,
            }),
            Err(error) => Err((error, Box::new(plan))),
        }
    }

    fn stored_cells(&self) -> usize {
        match &self.cells {
            Cells::Compressed(cells) => cells.stored_cells(),
            Cells::Blocks { values, .. } => values.len(),
        }
    }

    pub(super) fn count(&self, stats: &mut Statistics) {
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

static HOT: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
    std::env::var("HOT").map_or(usize::MAX, |rows| rows.parse().unwrap())
});

/// The number of layers of the finest table that are filled at once.
pub(super) const STEP: usize = 8;

/// Fill a table that stores each layer without repeated cells. Refuse it if it takes more than
/// `limit` bytes.
fn compress(plan: &Plan, limit: usize, stop: &AtomicFlag) -> Result<Compressed, TableError> {
    let mut compressor = Compressor::new(plan, limit)?;
    let keep = compressed::LAYERS / plan.rows.step;
    fill_blocks(plan, keep, stop, |filled| compressor.push(filled))?;
    if std::env::var("HOT").is_ok() {
        return Err(TableError::Interrupted);
    }
    Ok(compressor.finish())
}

fn fill(plan: &Plan, blocks: &Blocks, stop: &AtomicFlag) -> Result<Vec<Code>, TableError> {
    if stop.is_set() {
        return Err(TableError::Interrupted);
    }
    let mut values = filled(blocks.stored_cells(), Code::CANNOT_FINISH)?;
    fill_blocks(plan, 1, stop, |filled| {
        for t in filled.layers(plan, filled.last) {
            store(plan, blocks, &mut values, t, filled);
        }
        Ok(())
    })?;
    Ok(values)
}

/// The filled blocks that an arc can still read. A block has `Rows::step` consecutive layers. It
/// stores the layers of a row next to each other.
pub(super) struct Filled {
    /// The columns of all layers of each block.
    strips: Vec<Strip>,
    /// The cells of the last block, then of the block before it, and so on.
    recent: Vec<Vec<Code>>,
    pub(super) last: usize,
}

impl Filled {
    pub(super) fn layers(&self, plan: &Plan, block: usize) -> std::ops::Range<usize> {
        let step = plan.rows.step;
        block * step..plan.schedule.strips.len().min((block + 1) * step)
    }

    /// The strip of a block and the cells of all its layers.
    pub(super) fn row(&self, plan: &Plan, block: usize, row: FillRow) -> (Strip, &[Code]) {
        let strip = self.strips[block];
        let size = plan.rows.step * strip.width();
        let cells = &self.recent[self.last - block][usize::from(row) * size..][..size];
        (strip, cells)
    }
}

fn block_strips(plan: &Plan) -> Vec<Strip> {
    (plan.schedule.strips.chunks(plan.rows.step))
        .map(|strips| strips.iter().copied().reduce(Strip::union).unwrap())
        .collect()
}

/// The number of cells in each buffer of `fill_blocks`, or `None` if it does not fit in a `usize`.
/// There are at least `keep` buffers.
fn recent_cells(
    plan: &Plan,
    strips: &[Strip],
    keep: usize,
) -> impl ExactSizeIterator<Item = Option<usize>> {
    let step = plan.rows.step;
    let cells = plan.rows.filled.len().checked_mul(step);
    // One buffer for each block that an arc can read, and one for the block being filled.
    // `rotate_right` in `fill_blocks` takes them from the end, so the last buffer is for block 0.
    let count = keep.max(plan.sizes.longest_delay.get().div_ceil(step) + 1);
    (0..count).rev().map(move |first| {
        let widths = strips.iter().skip(first).step_by(count);
        let widest = widths.map(|strip| strip.width()).max().unwrap_or(0);
        cells?.checked_mul(widest)
    })
}

/// The memory in bytes of the buffers of `compress`.
pub(super) fn compressed_buffers(plan: &Plan) -> Option<usize> {
    let strips = block_strips(plan);
    let mut cells = 0usize;
    for buffer in recent_cells(plan, &strips, compressed::LAYERS / plan.rows.step) {
        cells = cells.checked_add(buffer?)?;
    }
    cells.checked_mul(size_of::<Code>())
}

// Fill each block in a buffer from the blocks before it, and call `store` after it.
fn fill_blocks(
    plan: &Plan,
    keep: usize,
    stop: &AtomicFlag,
    mut store: impl FnMut(&Filled) -> Result<(), Refusal>,
) -> Result<(), TableError> {
    let strips = block_strips(plan);
    let recent_cells = recent_cells(plan, &strips, keep);
    let mut recent = Vec::with_capacity(recent_cells.len());
    for cells in recent_cells {
        recent.push(with_capacity(cells.ok_or(Refusal::OutOfMemory)?)?);
    }
    let mut times = [0.0; 2];
    let mut filled = Filled {
        strips,
        recent,
        last: 0,
    };
    for b in 0..filled.strips.len() {
        if stop.is_set() {
            return Err(TableError::Interrupted);
        }
        filled.recent.rotate_right(1);
        filled.last = b;
        let (block, past) = filled.recent.split_at_mut(1);
        let start = std::time::Instant::now();
        fill_block(plan, &filled.strips, past, &mut block[0], b);
        times[0] += start.elapsed().as_secs_f64();
        let start = std::time::Instant::now();
        store(&filled)?;
        times[1] += start.elapsed().as_secs_f64();
    }
    let arcs: u64 = (plan.rows.filled.iter())
        .flat_map(|row| row.arcs.single.iter().map(|arc| u64::from(row.limit) + 1 - u64::from(arc.start)))
        .sum();
    let width: usize = filled.strips.iter().map(|strip| strip.width()).sum();
    log::debug!(
        "beam floor fill {:.3} store {:.3} rows {} layers {} arcs {arcs} blocks {} width {width}",
        times[0],
        times[1],
        plan.rows.filled.len(),
        plan.schedule.strips.len(),
        filled.strips.len()
    );
    Ok(())
}

// Fill block b from the blocks before it, starting with block b - 1. Fill the levels in order,
// because a row can read rows of the levels before it in the same block.
fn fill_block(plan: &Plan, strips: &[Strip], past: &[Vec<Code>], block: &mut Vec<Code>, b: usize) {
    let Plan { rows, schedule, .. } = plan;
    let size = rows.step * strips[b].width();
    resize(block, rows.filled.len() * size, Code::CANNOT_FINISH);
    let mut first = 0;
    for &count in &rows.levels {
        let (done, rest) = block.split_at_mut(first * size);
        let update = FillBlock {
            past,
            done,
            strips,
            step: rows.step,
            b,
            layers: schedule.strips.len(),
            finish: schedule.scale.finish(),
            at_once: rows.at_once,
        };
        let level = &rows.filled[first..first + count];
        parallel_chunks(&mut rest[..count * size], size, level, update);
        first += count;
    }
}

fn store(plan: &Plan, blocks: &Blocks, values: &mut [Code], t: usize, filled: &Filled) {
    let Blocks {
        strips, origins, ..
    } = blocks;
    let Plan {
        rows,
        sizes,
        schedule,
    } = plan;
    let b = blocks.index(t);
    let layer = schedule.strips[t];
    let skip = layer.lo() - strips[b].lo();
    let block = &mut values[origins[b]..origins[b + 1]];
    block
        .par_chunks_mut(strips[b].width())
        .zip(rows.by_id[..sizes.live[t]].par_iter())
        .with_min_len(policy::ROW_GRAIN)
        .for_each(|(dst, &row)| {
            let (strip, cells) = filled.row(plan, t / rows.step, row);
            let start = t % rows.step * strip.width() + layer.lo() - strip.lo();
            combine(&mut dst[skip..], &cells[start..][..layer.width()], 0);
        });
}

#[derive(Clone, Copy)]
struct FillBlock<'a> {
    // The blocks before block b that arcs can read, starting with block b - 1. Each has a place for
    // every `FillRow`.
    past: &'a [Vec<Code>],
    // The rows of block b that are filled.
    done: &'a [Code],
    strips: &'a [Strip],
    step: usize,
    b: usize,
    // The number of layers of the table.
    layers: usize,
    finish: Code,
    at_once: bool,
}

impl<'a> FillBlock<'a> {
    // The cells of row `child` in layer `t` and the later layers of its block.
    #[inline(always)]
    fn source(self, child: FillRow, t: usize) -> (Strip, &'a [Code]) {
        let block = t / self.step;
        let strip = self.strips[block];
        let cells = if block == self.b {
            self.done
        } else {
            &self.past[self.b - block - 1]
        };
        let child = usize::from(child) % *HOT;
        let first = child * self.step;
        let layers = first + t % self.step..first + self.step;
        (
            strip,
            &cells[layers.start * strip.width()..layers.end * strip.width()],
        )
    }

    // The caller has handed this task exclusive access to the layers of one row, which start at
    // `CANNOT_FINISH`.
    #[inline(always)]
    fn fill_row(self, dst: &mut [Code], arcs: &[Arc]) {
        let first = self.b * self.step;
        let to = self.strips[self.b];
        let end = first + dst.len() / to.width();
        for a in arcs {
            let mut t = first.max(a.start.into());
            if t >= end {
                return;
            }
            // The layers that the arc reads are in at most two blocks.
            while t < end {
                let (from, src) = self.source(a.child, t - usize::from(a.delay.get()));
                let count = (src.len() / from.width()).min(end - t);
                let dst = &mut dst[(t - first) * to.width()..][..count * to.width()];
                relax_layers(dst, to, src, from, a.added, self.finish);
                t += count;
            }
        }
    }

    // The same as `fill_row` if `finish` is above the quality of each arc.
    #[inline(always)]
    fn fill_row_at_once(self, dst: &mut [Code], arcs: &'a [Arc]) {
        let first = self.b * self.step;
        let to = self.strips[self.b];
        // The arcs without and with progress. Those without it mostly read the same columns.
        let mut sources = [Vec::with_capacity(arcs.len()), Vec::with_capacity(arcs.len())];
        for (t, dst) in (first..).zip(dst.chunks_exact_mut(to.width())) {
            sources.iter_mut().for_each(Vec::clear);
            for a in arcs {
                if usize::from(a.start) > t {
                    break;
                }
                let (strip, cells) = self.source(a.child, t - usize::from(a.delay.get()));
                let cells = &cells[..strip.width()];
                let source = Source::new(dst, to, SourceRow { strip, cells }, a.added, self.finish);
                sources[usize::from(a.added.gain != 0)].push(source);
            }
            let [still, progress] = &mut sources;
            still.append(progress);
            raise_to_best(dst, still, self.finish);
        }
    }

    // Raise each cell to the smaller of the two outcomes of each touch that Poor can hit.
    #[cold]
    #[inline(never)]
    fn fill_either(self, dst: &mut [Code], touches: &[[Arc; 2]]) {
        let first = self.b * self.step;
        let to = self.strips[self.b];
        for (t, dst) in (first..).zip(dst.chunks_exact_mut(to.width())) {
            let (blocks, tail) = dst.as_chunks_mut::<W>();
            debug_assert!(tail.is_empty() && blocks.len() * W == to.width());
            for touch in touches {
                if usize::from(touch[0].start) > t {
                    break;
                }
                let sources = touch.each_ref().map(|arc| {
                    let (strip, cells) = self.source(arc.child, t - usize::from(arc.delay.get()));
                    let cells = &cells[..strip.width()];
                    (SourceRow { strip, cells }, arc.added)
                });
                let [normal, poor] = sources
                    .map(|(source, added)| OutcomeRow::new(to, source, added, self.finish));
                raise_to_smaller(blocks, &normal, &poor);
            }
        }
    }
}

impl ChunkUpdate<Row> for FillBlock<'_> {
    fn apply(&self, dst: &mut [Code], row: &Row) {
        // Above its limit, a row keeps the cells of an older layer. No arc reads them, because
        // `pack` refuses an arc whose child has too low a limit.
        let first = self.b * self.step;
        let end = self.layers.min(row.limit as usize + 1);
        let count = end.saturating_sub(first).min(self.step);
        let dst = &mut dst[..count * self.strips[self.b].width()];
        dst.fill(Code::CANNOT_FINISH);
        if self.at_once {
            self.fill_row_at_once(dst, &row.arcs.single);
        } else {
            self.fill_row(dst, &row.arcs.single);
        }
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
