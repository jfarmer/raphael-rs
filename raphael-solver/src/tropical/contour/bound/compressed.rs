//! A table that stores a cell only in the layers where its value differs from the layer before.
//! Most cells of a table with one layer for each CP do not change from one layer to the next.
use super::{
    plan::Plan,
    refusal::Refusal,
    row::Code,
    strip::{Strip, W},
};
use crate::tropical::contour::policy;
use rayon::prelude::*;

const LAYERS: usize = u64::BITS as usize;

/// The layers of a group in which one cell changes. The first layer counts as a change.
// The bits are in two halves, so that this takes 12 bytes.
#[derive(Clone, Copy, Default)]
struct Changes {
    bits: [u32; 2],
    /// The index in `Group::values` of the value in the first layer.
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
        let [low, high] = self.bits.map(u64::from);
        high << 32 | low
    }

    fn count(self) -> u32 {
        self.bits().count_ones()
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
    values: Vec<Code>,
}

pub(super) struct Compressed(Vec<Group>);

impl Compressed {
    /// Layer `t` must have the row and the column.
    #[inline]
    pub(super) fn get(&self, t: usize, row: usize, column: usize) -> Code {
        let group = &self.0[t / LAYERS];
        let cell = row * group.strip.width() + (column - group.strip.lo());
        group.values[group.changes[cell].index(t % LAYERS)]
    }

    pub(super) fn stored_cells(&self) -> usize {
        self.0.iter().map(|group| group.values.len()).sum()
    }

    fn bytes(&self) -> usize {
        let bytes =
            |group: &Group| size_of_val(&group.changes[..]) + size_of_val(&group.values[..]);
        self.0.iter().map(bytes).sum()
    }
}

/// Collects the layers of a table, starting with layer 0.
pub(super) struct Compressor<'a> {
    plan: &'a Plan,
    /// The columns of all layers of the current group.
    strip: Strip,
    /// For each row that is live in the first layer of the group, the cells of all its layers.
    buffer: Vec<Code>,
    done: Compressed,
}

impl<'a> Compressor<'a> {
    pub(super) fn new(plan: &'a Plan) -> Self {
        Self {
            plan,
            strip: plan.schedule.strips[0],
            buffer: Vec::new(),
            done: Compressed(Vec::new()),
        }
    }

    pub(super) fn finish(self) -> Compressed {
        self.done
    }

    /// Add layer `t`, whose rows are in the order of `FillRow`.
    pub(super) fn push(&mut self, layer: &[Code], t: usize) -> Result<(), Refusal> {
        let Plan {
            schedule,
            rows,
            sizes,
            ..
        } = self.plan;
        if t.is_multiple_of(LAYERS) {
            self.start_group(t)?;
        }
        let strip = schedule.strips[t];
        let width = self.strip.width();
        let start = strip.lo() - self.strip.lo();
        self.buffer
            .par_chunks_mut(LAYERS * width)
            .zip(&rows.by_id[..sizes.live[t]])
            .with_min_len(policy::ROW_GRAIN)
            .for_each(|(layers, &row)| {
                let (before, rest) = layers.split_at_mut(t % LAYERS * width);
                let cells = &mut rest[..width];
                // Lookups in this layer do not read the columns outside its strip. Without a
                // change they need no space.
                match before.rchunks(width).next() {
                    Some(before) => cells.copy_from_slice(before),
                    None => cells.fill(Code::CANNOT_FINISH),
                }
                let source = &layer[usize::from(row) * strip.width()..][..strip.width()];
                cells[start..start + strip.width()].copy_from_slice(source);
            });
        if t % LAYERS == LAYERS - 1 || t + 1 == schedule.strips.len() {
            self.finish_group(t / LAYERS * LAYERS)?;
        }
        Ok(())
    }

    fn start_group(&mut self, first: usize) -> Result<(), Refusal> {
        let strips = self.plan.schedule.strips[first..].iter().take(LAYERS);
        self.strip = strips.copied().reduce(Strip::union).unwrap();
        // The number of live rows never increases.
        let rows = self.plan.sizes.live[first];
        let cells = rows
            .checked_mul(LAYERS * self.strip.width())
            .filter(|&cells| u32::try_from(cells).is_ok())
            .ok_or(Refusal::TableTooLarge)?;
        resize(&mut self.buffer, cells, Code::CANNOT_FINISH)
    }

    fn finish_group(&mut self, first: usize) -> Result<(), Refusal> {
        let width = self.strip.width();
        let live = &self.plan.sizes.live[first..];
        let live = &live[..live.len().min(LAYERS)];
        let mut changes = Vec::new();
        let cells = self.buffer.len() / LAYERS;
        resize(&mut changes, cells, Changes::default())?;
        changes
            .par_chunks_mut(width)
            .zip(self.buffer.par_chunks(LAYERS * width))
            .enumerate()
            .with_min_len(policy::ROW_GRAIN)
            .for_each(|(row, (changes, layers))| {
                let layers = &layers[..width * live.partition_point(|&live| row < live)];
                for (i, changes) in changes.chunks_mut(W).enumerate() {
                    let bits = changed_layers(layers, width, i * W);
                    for (changes, bits) in changes.iter_mut().zip(bits) {
                        *changes = Changes::new(bits, 0);
                    }
                }
            });
        let mut next = 0;
        for changes in &mut changes {
            changes.first = next;
            next += changes.count();
        }
        let mut values = Vec::new();
        resize(&mut values, next as usize, Code::CANNOT_FINISH)?;
        let mut rest = &mut values[..];
        let rows: Vec<_> = changes
            .chunks(width)
            .map(|changes| {
                let count = changes.iter().map(|changes| changes.count() as usize).sum();
                rest.split_off_mut(..count)
                    .expect("`values` has a place for each change")
            })
            .collect();
        rows.into_par_iter()
            .zip(changes.par_chunks(width))
            .zip(self.buffer.par_chunks(LAYERS * width))
            .with_min_len(policy::ROW_GRAIN)
            .for_each(|((values, changes), layers)| {
                let mut values = values.iter_mut();
                for (column, changes) in changes.iter().enumerate() {
                    let mut bits = changes.bits();
                    for value in values.by_ref().take(changes.count() as usize) {
                        *value = layers[bits.trailing_zeros() as usize * width + column];
                        bits &= bits - 1;
                    }
                }
            });
        self.done.0.push(Group {
            strip: self.strip,
            changes,
            values,
        });
        if self.done.bytes() > policy::COMPRESSED_BYTES {
            return Err(Refusal::TableTooLarge);
        }
        Ok(())
    }
}

/// For each of the `W` columns from `column`, a bit for each layer that differs from the one
/// before it. The bit of the first layer is always set.
fn changed_layers(layers: &[Code], width: usize, column: usize) -> [u64; W] {
    let mut bits = [1; W];
    let cells = |layer: usize| -> &[Code; W] {
        let (cells, _) = layers[layer * width + column..]
            .split_first_chunk()
            .unwrap();
        cells
    };
    for layer in 1..layers.len() / width {
        let (before, cells) = (cells(layer - 1), cells(layer));
        for i in 0..W {
            bits[i] |= u64::from(cells[i] != before[i]) << layer;
        }
    }
    bits
}

/// `Vec::resize` with all threads, because this can be the first write to hundreds of megabytes.
fn resize<T: Copy + Send + Sync>(list: &mut Vec<T>, len: usize, value: T) -> Result<(), Refusal> {
    list.truncate(len);
    let more = len - list.len();
    list.try_reserve_exact(more)
        .map_err(|_| Refusal::OutOfMemory)?;
    list.par_extend(rayon::iter::repeat_n(value, more));
    Ok(())
}
