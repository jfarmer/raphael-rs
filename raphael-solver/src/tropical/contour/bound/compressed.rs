//! A table that stores a cell only in the layers where its value differs from the layer before.
//! Most cells of a table with one layer for each CP do not change from one layer to the next.
use super::{
    plan::Plan,
    refusal::Refusal,
    row::{Code, changes},
    strip::{Strip, W},
    table::FilledLayer,
};
use crate::tropical::contour::policy;
use rayon::prelude::*;
use std::ops::Range;

/// The number of layers of a group.
pub(super) const LAYERS: usize = u64::BITS as usize;

/// The layers of a group in which one cell changes. The first layer counts as a change.
// The bits are in two halves, so that this takes 12 bytes.
#[derive(Clone, Copy)]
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
        let [low, high] = self.bits;
        u64::from(high) << 32 | u64::from(low)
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

    pub(super) fn bytes(&self) -> usize {
        let bytes =
            |group: &Group| size_of_val(&group.changes[..]) + size_of_val(&group.values[..]);
        self.0.iter().map(bytes).sum()
    }
}

/// Print how many values other ways to share or shorten them would store. For one experiment.
pub(super) fn report(cells: &Compressed) {
    let counts = cells.0.par_iter().map(|group| {
        let width = group.strip.width();
        let mut n = [0u64; 9];
        let mut histories = rustc_hash::FxHashSet::default();
        let mut shapes = rustc_hash::FxHashSet::default();
        let mut bits = rustc_hash::FxHashSet::default();
        let values = |changes: Changes| {
            let first = changes.first as usize;
            &group.values[first..first + changes.count() as usize]
        };
        for row in group.changes.chunks_exact(width) {
            let mut left: Option<Changes> = None;
            for &cell in row {
                let own = values(cell);
                let len = own.len() as u64;
                n[0] += 1;
                n[1] += len;
                // The same history as the cell to the left.
                let same =
                    left.is_some_and(|left| left.bits() == cell.bits() && values(left) == own);
                n[2] += if same { 0 } else { len };
                left = Some(cell);
                // The same history as any earlier cell of the group. The keys are 128-bit hashes.
                let raw = own.iter().map(|code| code.raw());
                let steps = own
                    .windows(2)
                    .map(|pair| pair[1].raw().wrapping_sub(pair[0].raw()));
                if histories.insert((hash(cell.bits(), raw.clone(), 1), hash(cell.bits(), raw, 2)))
                {
                    n[3] += len;
                }
                // The same bits, and values that differ by one amount.
                if shapes.insert((
                    hash(cell.bits(), steps.clone(), 1),
                    hash(cell.bits(), steps.clone(), 2),
                )) {
                    n[4] += len;
                    n[5] += 1;
                }
                n[6] += u64::from(bits.insert(cell.bits()));
                n[7] += steps.clone().filter(|&step| step < 256).count() as u64;
                n[8] += steps.count() as u64;
            }
        }
        n
    });
    let n = counts.reduce(|| [0; 9], |a, b| std::array::from_fn(|i| a[i] + b[i]));
    for (name, n) in [
        "cells",
        "values",
        "values_left",
        "values_any",
        "values_shapes",
        "shapes",
        "bits",
        "small_steps",
        "steps",
    ]
    .iter()
    .zip(n)
    {
        eprintln!("timer count_{name} {n}");
    }
}

fn hash(bits: u64, values: impl Iterator<Item = u16>, seed: u64) -> u64 {
    use std::hash::Hasher;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write_u64(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    hasher.write_u64(bits);
    for value in values {
        hasher.write_u16(value);
    }
    hasher.finish()
}

/// The layers, rows and columns of a group.
#[derive(Clone)]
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

    /// The number of cells of the buffer for this group. Return `None` if a `Changes` might not be
    /// able to store the index of each value.
    fn cells(&self) -> Option<usize> {
        let cells = self.rows.checked_mul(LAYERS * self.strip.width())?;
        u32::try_from(cells).is_ok().then_some(cells)
    }
}

/// The number of cells of the buffer of a `Compressor`. Return `None` if the plan has a group that
/// is too large.
pub(super) fn buffer_cells(plan: &Plan) -> Option<usize> {
    let mut most = 0;
    for first in (0..plan.schedule.strips.len()).step_by(LAYERS) {
        most = most.max(Extent::new(plan, first).cells()?);
    }
    Some(most)
}

/// Collects the layers of a table, starting with layer 0.
pub(super) struct Compressor<'a> {
    plan: &'a Plan,
    /// The most bytes that the table can take.
    limit: usize,
    /// The next layer.
    next: usize,
    group: Extent,
    /// For each row of the group, the cells of all its layers.
    buffer: Vec<Code>,
    done: Compressed,
}

impl<'a> Compressor<'a> {
    pub(super) fn new(plan: &'a Plan, limit: usize) -> Result<Self, Refusal> {
        let cells = buffer_cells(plan).ok_or(Refusal::TableTooLarge)?;
        Ok(Self {
            plan,
            limit,
            next: 0,
            group: Extent::new(plan, 0),
            buffer: with_capacity(cells)?,
            done: Compressed(with_capacity(plan.schedule.strips.len().div_ceil(LAYERS))?),
        })
    }

    /// Call this after the last layer.
    pub(super) fn finish(self) -> Compressed {
        debug_assert_eq!(self.next, self.plan.schedule.strips.len());
        self.done
    }

    pub(super) fn push(&mut self, layer: FilledLayer<'_>) -> Result<(), Refusal> {
        let FilledLayer { t, strip, .. } = layer;
        debug_assert_eq!(t, self.next);
        self.next = t + 1;
        if t == self.group.layers.end {
            self.group = Extent::new(self.plan, t);
        }
        let width = self.group.strip.width();
        let index = t - self.group.layers.start;
        if index == 0 {
            resize(
                &mut self.buffer,
                self.group.rows * LAYERS * width,
                Code::CANNOT_FINISH,
            );
        }
        let start = strip.lo() - self.group.strip.lo();
        let end = start + strip.width();
        let Plan { rows, sizes, .. } = self.plan;
        self.buffer
            .par_chunks_mut(LAYERS * width)
            .zip(&rows.by_id[..sizes.live[t]])
            .with_min_len(policy::ROW_GRAIN)
            .for_each(|(layers, &row)| {
                let (before, rest) = layers.split_at_mut(index * width);
                let cells = &mut rest[..width];
                cells[start..end].copy_from_slice(layer.row(row));
                // Lookups in this layer do not read the columns outside its strip. Without a
                // change they need no space.
                if index == 0 {
                    cells[..start].fill(Code::CANNOT_FINISH);
                    cells[end..].fill(Code::CANNOT_FINISH);
                } else {
                    let before = &before[(index - 1) * width..];
                    cells[..start].copy_from_slice(&before[..start]);
                    cells[end..].copy_from_slice(&before[end..]);
                }
            });
        if self.next == self.group.layers.end {
            self.finish_group()?;
        }
        Ok(())
    }

    fn finish_group(&mut self) -> Result<(), Refusal> {
        let Extent {
            layers,
            rows,
            strip,
        } = self.group.clone();
        let width = strip.width();
        let live = &self.plan.sizes.live[layers];
        let mut changes = with_capacity(rows * width)?;
        resize(&mut changes, rows * width, Changes::new(1, 0));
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
        // This fits in a `u32`, because `Extent::cells` checked the number of buffered cells.
        let mut count = 0;
        for changes in &mut changes {
            changes.first = count;
            count += changes.count();
        }
        let count = count as usize;
        let bytes = (self.done.bytes())
            .saturating_add(size_of_val(&changes[..]))
            .saturating_add(count * size_of::<Code>());
        if bytes > self.limit {
            return Err(Refusal::TableTooLarge);
        }
        let mut values = with_capacity(count)?;
        resize(&mut values, count, Code::CANNOT_FINISH);
        // The values of each row.
        let mut parts = with_capacity(rows)?;
        let mut rest = &mut values[..];
        for changes in changes.chunks(width) {
            let count = changes.iter().map(|changes| changes.count() as usize).sum();
            let (part, others) = rest.split_at_mut(count);
            parts.push(part);
            rest = others;
        }
        parts
            .into_par_iter()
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
            strip,
            changes,
            values,
        });
        Ok(())
    }
}

/// Some rows of a group, while its layers are filled.
#[derive(Default)]
struct Part {
    rows: Range<usize>,
    /// The last value of each cell.
    last: Vec<Code>,
    /// For each layer, live row and `W` columns, a bit for each cell that changes.
    changed: Vec<u8>,
    /// The new value of each of these cells.
    values: Vec<Code>,
}

impl Part {
    fn bytes(&self) -> usize {
        size_of_val(&self.last[..]) + self.changed.len() + size_of_val(&self.values[..])
    }

    /// Call `f` with the layer, the cell and the index in `values` of each change.
    fn for_each(&self, live: &[usize], width: usize, mut f: impl FnMut(usize, usize, usize)) {
        let mut sets = self.changed.iter();
        let mut value = 0;
        for (layer, &live) in live.iter().enumerate() {
            let rows = live.min(self.rows.end).saturating_sub(self.rows.start);
            for (block, &set) in sets.by_ref().take(rows * width / W).enumerate() {
                let mut rest = set;
                while rest != 0 {
                    f(layer, block * W + rest.trailing_zeros() as usize, value);
                    value += 1;
                    rest &= rest - 1;
                }
            }
        }
    }

    /// The changes and values sorted by cell.
    fn sort(&self, live: &[usize], width: usize) -> (Vec<Changes>, Vec<Code>) {
        let mut bits = vec![0u64; self.last.len()];
        self.for_each(live, width, |layer, cell, _| bits[cell] |= 1 << layer);
        let mut first = 0;
        let changes: Vec<Changes> = (bits.iter())
            .map(|&bits| {
                let changes = Changes::new(bits, first);
                first += changes.count();
                changes
            })
            .collect();
        let mut next: Vec<u32> = changes.iter().map(|changes| changes.first).collect();
        let mut values = vec![Code::CANNOT_FINISH; self.values.len()];
        self.for_each(live, width, |_, cell, value| {
            values[next[cell] as usize] = self.values[value];
            next[cell] += 1;
        });
        (changes, values)
    }
}

/// A `Compressor` that keeps only the changes of the layers of a group.
pub(super) struct ChangeCompressor<'a> {
    plan: &'a Plan,
    limit: usize,
    group: Extent,
    parts: Vec<Part>,
    done: Compressed,
    /// The most bytes of `parts`.
    pub(super) most_bytes: usize,
}

impl<'a> ChangeCompressor<'a> {
    pub(super) fn new(plan: &'a Plan, limit: usize) -> Self {
        Self {
            plan,
            limit,
            group: Extent::new(plan, 0),
            parts: Vec::new(),
            done: Compressed(Vec::new()),
            most_bytes: 0,
        }
    }

    pub(super) fn finish(self) -> Compressed {
        self.done
    }

    pub(super) fn push(&mut self, layer: FilledLayer<'_>) -> Result<(), Refusal> {
        let FilledLayer { t, strip, .. } = layer;
        let Plan { rows, sizes, .. } = self.plan;
        if t % LAYERS == 0 {
            self.group = Extent::new(self.plan, t);
            let rows = self.group.rows;
            let len = rows
                .div_ceil(4 * rayon::current_num_threads())
                .max(policy::ROW_GRAIN);
            let cells = self.group.strip.width();
            let part = |start| {
                let rows = start..rows.min(start + len);
                Part {
                    last: vec![Code::CANNOT_FINISH; rows.len() * cells],
                    rows,
                    ..Part::default()
                }
            };
            self.parts = (0..rows).step_by(len).map(part).collect();
        }
        let width = self.group.strip.width();
        let start = strip.lo() - self.group.strip.lo();
        self.parts.par_iter_mut().for_each(|part| {
            let ids = &rows.by_id[..sizes.live[t]];
            let ids = ids.get(part.rows.start..).unwrap_or_default();
            for (last, &row) in part.last.chunks_exact_mut(width).zip(ids) {
                let source = layer.row(row);
                if t % LAYERS == 0 {
                    last[start..start + source.len()].copy_from_slice(source);
                    part.changed.resize(part.changed.len() + width / W, u8::MAX);
                    part.values.extend_from_slice(last);
                    continue;
                }
                // The columns outside the strip of the layer keep their values.
                let before = part.changed.len();
                part.changed.resize(before + width / W, 0);
                let changed = &mut part.changed[before + start / W..];
                let (last, _) = last[start..].as_chunks_mut::<W>();
                let (source, _) = source.as_chunks::<W>();
                for ((changed, last), &cells) in changed.iter_mut().zip(last).zip(source) {
                    let set = changes(cells, *last);
                    *changed = set;
                    *last = cells;
                    let mut rest = set;
                    while rest != 0 {
                        part.values.push(cells[rest.trailing_zeros() as usize]);
                        rest &= rest - 1;
                    }
                }
            }
        });
        if t + 1 == self.group.layers.end {
            self.finish_group()?;
        }
        Ok(())
    }

    fn finish_group(&mut self) -> Result<(), Refusal> {
        let width = self.group.strip.width();
        let live = &self.plan.sizes.live[self.group.layers.clone()];
        let buffered = self.parts.iter().map(Part::bytes).sum();
        self.most_bytes = self.most_bytes.max(buffered);
        let count: usize = self.parts.iter().map(|part| part.values.len()).sum();
        let cells = self.group.rows * width;
        let group = cells * size_of::<Changes>() + count * size_of::<Code>();
        if self.done.bytes() + group + buffered > self.limit {
            return Err(Refusal::TableTooLarge);
        }
        let sorted: Vec<_> = std::mem::take(&mut self.parts)
            .into_par_iter()
            .map(|part| part.sort(live, width))
            .collect();
        let mut changes = with_capacity(cells)?;
        let mut values = with_capacity(count)?;
        for (part, codes) in sorted {
            let start = values.len() as u32;
            changes.extend(part.into_iter().map(|part| Changes {
                first: start + part.first,
                ..part
            }));
            values.extend(codes);
        }
        self.done.0.push(Group {
            strip: self.group.strip,
            changes,
            values,
        });
        Ok(())
    }
}

/// For each of the `W` columns from `column`, a bit for each layer that differs from the one
/// before it. The bit of the first layer is always set.
fn changed_layers(layers: &[Code], width: usize, column: usize) -> [u64; W] {
    let mut bits = [1; W];
    let read = |layer: usize| -> &[Code; W] {
        let (cells, _) = layers[layer * width + column..]
            .split_first_chunk()
            .unwrap();
        cells
    };
    for layer in 1..layers.len() / width {
        let (before, cells) = (read(layer - 1), read(layer));
        for i in 0..W {
            bits[i] |= u64::from(cells[i] != before[i]) << layer;
        }
    }
    bits
}

fn with_capacity<T>(len: usize) -> Result<Vec<T>, Refusal> {
    let mut list = Vec::new();
    list.try_reserve_exact(len)
        .map_err(|_| Refusal::OutOfMemory)?;
    Ok(list)
}

/// `Vec::resize` with all threads, because this can be the first write to hundreds of megabytes.
/// The list must have the capacity.
fn resize<T: Copy + Send + Sync>(list: &mut Vec<T>, len: usize, value: T) {
    debug_assert!(len <= list.capacity());
    list.truncate(len);
    let more = len - list.len();
    list.par_extend(rayon::iter::repeat_n(value, more));
}
