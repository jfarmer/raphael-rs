//! An experiment: store a cell only where it differs from the same cell one layer lower.
//!
//! Layers are grouped by 64. Each cell of a group has one bit for each layer, which is set where
//! the value changes, and the position of its first value. The value in a layer is the one at the
//! number of changes up to that layer. A lookup therefore takes constant time.
use super::{plan::Plan, row::Code, strip::Strip};
use rayon::prelude::*;

const LAYERS: usize = 64;

/// The changes of one cell in the layers of a group. The bits are in two halves, so that this
/// takes 12 bytes.
#[derive(Clone, Copy, Default)]
struct Changes {
    bits: [u32; 2],
    /// The position of the first value in `Group::values`.
    first: u32,
}

struct Group {
    /// All columns that a layer of the group stores.
    strip: Strip,
    /// For each row in the order of `RowId`, and each column.
    changes: Vec<Changes>,
    values: Vec<Code>,
}

pub(super) struct Compressed {
    groups: Vec<Group>,
}

impl Compressed {
    pub(super) fn bytes(&self) -> usize {
        let bytes =
            |group: &Group| size_of_val(&group.changes[..]) + size_of_val(&group.values[..]);
        self.groups.iter().map(bytes).sum()
    }

    /// The cell of a row that is live in layer `t`. The strip of the layer must contain `demand`.
    #[inline]
    pub(super) fn get(&self, t: usize, row: usize, demand: usize) -> Code {
        let group = &self.groups[t / LAYERS];
        let column = demand - group.strip.lo();
        let changes = group.changes[row * group.strip.width() + column];
        let [low, high] = changes.bits.map(u64::from);
        let up_to = (high << 32 | low) << (LAYERS - 1 - t % LAYERS);
        group.values[changes.first as usize + up_to.count_ones() as usize - 1]
    }
}

/// Collects the layers of the table in ascending order.
pub(super) struct Compressor<'a> {
    plan: &'a Plan,
    strip: Strip,
    /// The rows that are live in the first layer of the group.
    rows: usize,
    /// For each row, the cells of each layer of the group.
    buffer: Vec<Code>,
    done: Compressed,
}

impl<'a> Compressor<'a> {
    pub(super) fn new(plan: &'a Plan) -> Self {
        Self {
            plan,
            strip: plan.schedule.strips[0],
            rows: 0,
            buffer: Vec::new(),
            done: Compressed { groups: Vec::new() },
        }
    }

    fn row_len(&self) -> usize {
        LAYERS * self.strip.width()
    }

    /// `layer` has the rows in the order of `FillRow`.
    pub(super) fn push(&mut self, layer: &[Code], t: usize) {
        let strips = &self.plan.schedule.strips;
        if t % LAYERS == 0 {
            let group = &strips[t..strips.len().min(t + LAYERS)];
            self.strip = group.iter().copied().reduce(Strip::union).unwrap();
            // The number of live rows never rises.
            self.rows = self.plan.sizes.live[t];
            let len = self.rows * self.row_len();
            if self.buffer.len() < len {
                self.buffer = Vec::new();
                self.buffer
                    .par_extend(rayon::iter::repeat_n(Code::CANNOT_FINISH, len));
            }
        }
        let (width, strip) = (self.strip.width(), strips[t]);
        let start = t % LAYERS * width + strip.lo() - self.strip.lo();
        let row_len = self.row_len();
        self.buffer
            .par_chunks_mut(row_len)
            .zip(&self.plan.rows.by_id[..self.plan.sizes.live[t]])
            .with_min_len(64)
            .for_each(|(buffer, &row)| {
                let source = &layer[usize::from(row) * strip.width()..][..strip.width()];
                buffer[start..start + strip.width()].copy_from_slice(source);
            });
        if t % LAYERS == LAYERS - 1 || t + 1 == strips.len() {
            self.finish_group(t / LAYERS * LAYERS, t);
        }
    }

    fn finish_group(&mut self, first: usize, last: usize) {
        let Plan {
            schedule, sizes, ..
        } = self.plan;
        let (group, width) = (self.strip, self.strip.width());
        let rows: Vec<(Vec<u64>, Vec<Code>)> = self.buffer[..self.rows * self.row_len()]
            .par_chunks(self.row_len())
            .enumerate()
            .with_min_len(16)
            .map(|(row, cells)| {
                let mut bits = vec![0u64; width];
                let mut current = vec![Code::CANNOT_FINISH; width];
                for t in (first..=last).take_while(|&t| row < sizes.live[t]) {
                    // The cells outside the strip of a layer are never read, so they keep the
                    // value of the layer before.
                    let strip = schedule.strips[t];
                    let lo = strip.lo() - group.lo();
                    let columns = lo..lo + strip.width();
                    let layer = &cells[(t - first) * width..][..width];
                    let cells = bits[columns.clone()]
                        .iter_mut()
                        .zip(&mut current[columns.clone()])
                        .zip(&layer[columns]);
                    for ((bits, current), &cell) in cells {
                        let changed = *bits == 0 || *current != cell;
                        *bits |= u64::from(changed) << (t - first);
                        *current = cell;
                    }
                }
                let count = bits.iter().map(|bits| bits.count_ones() as usize).sum();
                let mut values = Vec::with_capacity(count);
                for (column, &bits) in bits.iter().enumerate() {
                    let mut rest = bits;
                    while rest != 0 {
                        let layer = rest.trailing_zeros() as usize;
                        values.push(cells[layer * width + column]);
                        rest &= rest - 1;
                    }
                }
                (bits, values)
            })
            .collect();
        let mut changes = Vec::with_capacity(self.rows * width);
        let mut values = Vec::with_capacity(rows.iter().map(|(_, values)| values.len()).sum());
        for (bits, row) in rows {
            let mut next = u32::try_from(values.len()).expect("a group has fewer than 2^32 cells");
            for bits in bits {
                changes.push(Changes {
                    bits: [bits as u32, (bits >> 32) as u32],
                    first: next,
                });
                next += bits.count_ones();
            }
            values.extend(row);
        }
        self.done.groups.push(Group {
            strip: group,
            changes,
            values,
        });
    }

    pub(super) fn finish(self) -> Compressed {
        self.done
    }
}
