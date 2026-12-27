//! A table that stores a cell only in the layers where its value differs from the layer before.
//! Most cells of a table with one layer for each CP do not change from one layer to the next.
use super::{
    plan::Plan,
    refusal::Refusal,
    row::{Code, CodeBlock},
    strip::{Lanes, Strip, W},
    table::{self, Filled, with_capacity},
};
use rayon::prelude::*;
use std::ops::Range;

/// The number of layers of a group.
pub(super) const LAYERS: usize = u64::BITS as usize;

/// The layers of a group in which one cell changes. The first layer counts as a change.
// The bits are in two halves, so that this takes 12 bytes.
#[derive(Clone, Copy)]
struct Changes {
    bits: [u32; 2],
    /// The index in the list of `Group::values` of the value in the first layer.
    first: u32,
}

impl Changes {
    fn new(bits: u64, first: u32) -> Self {
        Self {
            bits: [bits as u32, (bits >> 32) as u32],
            first,
        }
    }

    fn bits(self) -> u64 {
        let [low, high] = self.bits;
        u64::from(high) << 32 | u64::from(low)
    }

    /// The index in `Group::values` of the value in a layer.
    #[inline]
    fn index(self, layer: usize) -> usize {
        let until_layer = self.bits() << (LAYERS - 1 - layer);
        self.first as usize + until_layer.count_ones() as usize - 1
    }
}

/// `LAYERS` consecutive layers, or fewer at the end of the table.
struct Group {
    /// The columns of all layers of the group.
    strip: Strip,
    /// For each row that is live in the first layer, in the order of `RowId`, and each column.
    changes: Vec<Changes>,
    /// The values of each `PART` rows.
    values: Vec<Box<[Code]>>,
}

impl Group {
    fn count(&self) -> usize {
        self.values.iter().map(|values| values.len()).sum()
    }

    fn bytes(&self) -> usize {
        group_bytes(self.changes.len(), self.count())
    }
}

pub(super) struct Compressed(Vec<Group>);

impl Compressed {
    /// Layer `t` must have the row and the column.
    #[inline]
    pub(super) fn get(&self, t: usize, row: usize, column: usize) -> Code {
        let group = &self.0[t / LAYERS];
        let cell = row * group.strip.width() + (column - group.strip.lo());
        group.values[row / PART][group.changes[cell].index(t % LAYERS)]
    }

    pub(super) fn stored_cells(&self) -> usize {
        self.0.iter().map(Group::count).sum()
    }

    fn bytes(&self) -> usize {
        self.0.iter().map(Group::bytes).sum()
    }
}

/// The bytes of a group with this many `Changes` and values.
fn group_bytes(changes: usize, values: usize) -> usize {
    let changes = changes.saturating_mul(size_of::<Changes>());
    changes.saturating_add(values.saturating_mul(size_of::<Code>()))
}

/// The layers, rows and columns of a group.
struct Extent {
    layers: Range<usize>,
    /// The number of rows that are live in the first layer. Later layers have no other live rows.
    rows: usize,
    /// The columns of all layers of the group.
    strip: Strip,
}

impl Extent {
    /// The group whose first layer is `first`.
    fn new(plan: &Plan, first: usize) -> Self {
        let strips = &plan.schedule.strips;
        let layers = first..strips.len().min(first + LAYERS);
        let mut strip = strips[first];
        for &other in &strips[layers.clone()] {
            strip = strip.union(other);
        }
        Self {
            layers,
            rows: plan.sizes.live[first],
            strip,
        }
    }

    /// The bytes of this group if no cell changes after the first layer.
    fn least_bytes(&self) -> usize {
        let cells = self.rows.saturating_mul(self.strip.width());
        group_bytes(cells, cells)
    }
}

/// The least bytes that the groups from layer `first` on can take.
pub(super) fn least_bytes(plan: &Plan, first: usize) -> usize {
    (first..plan.schedule.strips.len())
        .step_by(LAYERS)
        .map(|first| Extent::new(plan, first).least_bytes())
        .fold(0, usize::saturating_add)
}

/// The number of rows whose values are in one list.
const PART: usize = 64;

/// Collects the layers of a table, starting with layer 0.
pub(super) struct Compressor<'a> {
    plan: &'a Plan,
    /// The most bytes that the table can take.
    limit: usize,
    done: Compressed,
}

impl<'a> Compressor<'a> {
    pub(super) fn new(plan: &'a Plan, limit: usize) -> Result<Self, Refusal> {
        let groups = plan.schedule.strips.len().div_ceil(LAYERS);
        Ok(Self {
            plan,
            limit,
            done: Compressed(with_capacity(groups)?),
        })
    }

    /// Call this after the last layer.
    pub(super) fn finish(self) -> Compressed {
        self.done
    }

    /// Call this after each filled block.
    pub(super) fn push(&mut self, filled: &Filled) -> Result<(), Refusal> {
        let plan = self.plan;
        let next = filled.layers(plan, filled.last).end;
        if next % LAYERS != 0 && next != plan.schedule.strips.len() {
            return Ok(());
        }
        let extent = Extent::new(plan, self.done.0.len() * LAYERS);
        let width = extent.strip.width();
        let live = &plan.sizes.live[extent.layers.clone()];
        let step = plan.rows.step;
        let blocks = extent.layers.start / step..filled.last + 1;
        let mut changes = table::filled(extent.rows * width, Changes::new(1, 0))?;
        let values: Vec<Box<[Code]>> = changes
            .par_chunks_mut(PART * width)
            .zip(plan.rows.by_id[..extent.rows].par_chunks(PART))
            .enumerate()
            .map(|(part, (changes, rows))| {
                let mut values = Vec::with_capacity(PART * width * 4);
                let mut sources = Vec::with_capacity(blocks.len());
                for ((i, changes), &row) in changes.chunks_mut(width).enumerate().zip(rows) {
                    let row_id = part * PART + i;
                    let live = live.partition_point(|&live| row_id < live);
                    sources.clear();
                    for (first, block) in (0..live).step_by(step).zip(blocks.clone()) {
                        let (strip, cells) = filled.row(plan, block, row);
                        let count = step.min(live - first);
                        sources.push((strip, &cells[..count * strip.width()]));
                    }
                    for (i, changes) in changes.chunks_mut(W).enumerate() {
                        let column = extent.strip.lo() + i * W;
                        let bits = changed_layers(&sources, step, column);
                        for (i, (changes, bits)) in changes.iter_mut().zip(bits).enumerate() {
                            *changes = Changes::new(bits, values.len() as u32);
                            let mut bits = bits;
                            while bits != 0 {
                                let layer = bits.trailing_zeros() as usize;
                                let (strip, cells) = sources[layer / step];
                                values.push(if strip.contains(column) {
                                    let row = layer % step * strip.width();
                                    cells[row + column - strip.lo() + i]
                                } else {
                                    Code::CANNOT_FINISH
                                });
                                bits &= bits - 1;
                            }
                        }
                    }
                }
                values.into_boxed_slice()
            })
            .collect();
        let group = Group {
            strip: extent.strip,
            changes,
            values,
        };
        let bytes = (self.done.bytes())
            .saturating_add(group.bytes())
            .saturating_add(least_bytes(plan, next));
        if bytes > self.limit {
            return Err(Refusal::TableTooLarge);
        }
        self.done.0.push(group);
        Ok(())
    }
}

/// For each of the `W` columns from `column`, a bit for each layer that differs from the one
/// before it. The bit of the first layer is always set. Each source has the layers of a block. A
/// block without the columns has no changes.
fn changed_layers(sources: &[(Strip, &[Code])], step: usize, column: usize) -> [u64; W] {
    let mut bits = [1; W];
    let mut before = CodeBlock::load([Code::CANNOT_FINISH; W]);
    for (block, (strip, cells)) in sources.iter().enumerate() {
        if !strip.contains(column) {
            continue;
        }
        let mut changed = Lanes::splat(0);
        for (layer, cells) in cells.chunks_exact(strip.width()).enumerate() {
            let (cells, _) = cells[column - strip.lo()..].split_first_chunk().unwrap();
            let cells = CodeBlock::load(*cells);
            changed |= cells.differs(before, Lanes::splat(1 << layer));
            before = cells;
        }
        for (bits, changed) in bits.iter_mut().zip(changed.to_array()) {
            *bits |= u64::from(changed) << (block * step);
        }
    }
    bits
}
