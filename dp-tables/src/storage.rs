//! Completed layers. The fill reads dense cells and only the search reads runs.
use crate::{Refusal, memory::vec_bytes};
use bytemuck::{
    Pod, Zeroable, allocation::try_zeroed_vec, bytes_of, cast, cast_slice, cast_slice_mut,
};
use rayon::prelude::*;
use wide::{CmpEq, i16x8, i32x4, u8x16, u16x8};

/// Keep the dense vectors contiguous. A packed group leaves its vector
/// empty, so a successful bounds check is also the entire dense lookup.
pub(crate) struct Groups<T> {
    pub(crate) dense: Vec<Vec<T>>,
    runs: Vec<Option<Runs<T>>>,
}

/// Each lookup needs the change mask and the number of runs before it.
#[derive(Clone, Copy)]
#[repr(align(8))]
struct Block {
    changes: u32,
    before: u32,
}

const WIDTH: usize = u32::BITS as usize;

pub(crate) struct Runs<T> {
    blocks: Vec<Block>,
    values: Vec<T>,
}

impl<T: Copy> Runs<T> {
    pub(crate) fn bytes(&self) -> usize {
        vec_bytes(&self.blocks) + vec_bytes(&self.values)
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> T {
        let Block { changes, before } = self.blocks[index / WIDTH];
        let through = changes << (WIDTH - 1 - index % WIDTH);
        self.values[(before + through.count_ones() - 1) as usize]
    }
}

#[inline]
fn changes<T: Pod>(cells: &[T], start: usize) -> u32 {
    // Compare adjacent cells in parallel. Give every lane a distinct bit so a
    // single horizontal sum collects 32 comparisons for i32, or 16 for u16.
    if start != 0 && cells.len() - start >= WIDTH {
        let previous = cast_slice::<T, u8>(&cells[start - 1..]);
        let current = cast_slice::<T, u8>(&cells[start..]);
        let load = |p: &[u8], i| *p[i..].first_chunk::<16>().unwrap();
        if size_of::<T>() == 2 {
            let load = |p, i| u16x8::new(cast(load(p, i)));
            let neq = |i| !load(previous, i).simd_eq(load(current, i));
            let lo = u16x8::new([1, 2, 4, 8, 16, 32, 64, 128]);
            let hi = lo << 8u32;
            let pair =
                |i| cast::<u16x8, i16x8>((neq(i) & lo) | (neq(i + 16) & hi)).reduce_add() as u16;
            return u32::from(pair(0)) | (u32::from(pair(32)) << 16);
        }
        if size_of::<T>() == 4 {
            let load = |p, i| i32x4::new(cast(load(p, i)));
            let mut mask = i32x4::ZERO;
            for i in 0..8 {
                let select = i32x4::new([1, 2, 4, 8]) << (4 * i as u32);
                mask |= !load(previous, i * 16).simd_eq(load(current, i * 16)) & select;
            }
            return mask.reduce_add() as u32;
        }
    }
    let mut bits = 0;
    for i in start..cells.len().min(start + WIDTH) {
        if i == 0 || bytes_of(&cells[i]) != bytes_of(&cells[i - 1]) {
            bits |= 1 << (i - start);
        }
    }
    bits
}

// Each set bit selects one whole cell. The following store overwrites unused lanes.
const fn shuffles<const N: usize>(size: usize) -> [[u8; 16]; N] {
    let mut map = [[0; 16]; N];
    let mut mask = 0;
    while mask < N {
        let mut next = 0;
        let mut i = 0;
        while i < 16 {
            if mask & (1 << (i / size)) != 0 {
                map[mask][next] = i as u8;
                next += 1;
            }
            i += 1;
        }
        mask += 1;
    }
    map
}

static PAIRS: [[u8; 16]; 256] = shuffles(2);
static QUADS: [[u8; 16]; 16] = shuffles(4);

#[inline]
fn compress_block<T: Pod>(cells: &[T; WIDTH], mut bits: u32, output: &mut [T; WIDTH]) -> usize {
    let source = cast_slice::<T, u8>(cells);
    let target = cast_slice_mut::<T, u8>(output);
    let size = size_of::<T>();
    let mut dst = 0;
    for chunk in source.as_chunks::<16>().0 {
        let group = bits & ((1 << (16 / size)) - 1);
        let indices = if size == 2 {
            PAIRS[group as usize]
        } else {
            QUADS[group as usize]
        };
        let packed = u8x16::new(*chunk).swizzle_relaxed(u8x16::new(indices));
        target[dst..dst + 16].copy_from_slice(&packed.to_array());
        dst += group.count_ones() as usize * size;
        bits >>= 16 / size;
    }
    dst / size
}

/// Split the output at run boundaries. Each worker writes a disjoint range.
fn gather<T: Pod + Sync + Send>(cells: &[T], blocks: &[Block], output: &mut [T]) {
    if output.is_empty() {
        return;
    }
    if blocks.len() > 512 {
        let mid = blocks.len() / 2;
        let (a, b) = blocks.split_at(mid);
        let (x, y) = cells.split_at(mid * WIDTH);
        let (left, right) = output.split_at_mut((b[0].before - a[0].before) as usize);
        rayon::join(|| gather(x, a, left), || gather(y, b, right));
        return;
    }
    let mut output = output;
    for (block, cells) in blocks.iter().zip(cells.chunks(WIDTH)) {
        let mut bits = block.changes;
        if (size_of::<T>() == 2 || size_of::<T>() == 4)
            && cfg!(any(
                target_feature = "neon",
                target_feature = "simd128",
                target_feature = "ssse3"
            ))
            && let (Some(src), Some(dst)) = (
                cells.first_chunk::<WIDTH>(),
                output.first_chunk_mut::<WIDTH>(),
            )
        {
            let written = compress_block(src, bits, dst);
            output = &mut output[written..];
            continue;
        }
        while bits != 0 {
            output[0] = cells[bits.trailing_zeros() as usize];
            output = &mut output[1..];
            bits &= bits - 1;
        }
    }
    debug_assert!(output.is_empty());
}

/// On native platforms, zero pages distribute the first writes among the fill
/// workers. The WebAssembly allocator would have to write those zeros itself.
pub(crate) fn allocate<T: Zeroable>(count: usize, buffered: bool) -> Result<Vec<T>, Refusal> {
    if count == usize::MAX || count.saturating_mul(size_of::<T>()) > isize::MAX as usize {
        return Err(Refusal::TooLarge);
    }
    if !buffered && cfg!(not(target_family = "wasm")) {
        return try_zeroed_vec(count).map_err(|_| Refusal::OutOfMemory);
    }
    let mut group = Vec::new();
    group
        .try_reserve_exact(count)
        .map_err(|_| Refusal::OutOfMemory)?;
    Ok(group)
}

pub(crate) type Pack<T> = fn(&[T], usize) -> Result<Option<Runs<T>>, Refusal>;

/// A bounded fill counts the dense workspace and its replacement while both
/// exist. A growing table may hand back layers allocated by an earlier extension.
pub(crate) struct Packing<T> {
    pack: Pack<T>,
    spare: Vec<T>,
    remaining: Option<usize>,
}

impl<T: Copy + Zeroable> Packing<T> {
    pub(crate) fn new(pack: Pack<T>, remaining: Option<usize>) -> Self {
        Self {
            pack,
            spare: Vec::new(),
            remaining,
        }
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), Refusal> {
        if let Some(room) = &mut self.remaining {
            *room = room.checked_sub(bytes).ok_or(Refusal::TooLarge)?;
        }
        Ok(())
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        if let Some(room) = &mut self.remaining {
            *room += bytes;
        }
    }

    fn discard_spare(&mut self) {
        self.release(vec_bytes(&self.spare));
        self.spare = Vec::new();
    }

    pub(crate) fn start(&mut self, count: usize, buffered: bool) -> Result<Vec<T>, Refusal> {
        if self.spare.capacity() >= count {
            return Ok(std::mem::take(&mut self.spare));
        }
        self.discard_spare();
        self.charge(count.checked_mul(size_of::<T>()).ok_or(Refusal::TooLarge)?)?;
        allocate(count, buffered)
    }

    pub(crate) fn finish(&mut self, groups: &mut Groups<T>, group: usize) -> Result<(), Refusal> {
        self.discard_spare();
        let room = self.remaining.unwrap_or(usize::MAX);
        let cells = &mut groups.dense[group];
        if let Some(runs) = (self.pack)(cells, room)? {
            self.charge(runs.bytes())?;
            self.spare = std::mem::take(cells);
            groups.runs[group] = Some(runs);
        }
        Ok(())
    }
}

pub(crate) fn pack_runs<T: Pod + Send + Sync>(
    cells: &[T],
    room: usize,
) -> Result<Option<Runs<T>>, Refusal> {
    if size_of::<T>() == 0 || u32::try_from(cells.len()).is_err() {
        return Ok(None);
    }
    let n = cells.len().div_ceil(WIDTH);
    let budget = room.min(size_of_val(cells).saturating_sub(1));
    let headers = n * size_of::<Block>();
    if headers >= budget {
        return Ok(None);
    }
    let mut blocks = Vec::new();
    blocks
        .try_reserve_exact(n)
        .map_err(|_| Refusal::OutOfMemory)?;
    blocks.par_extend((0..n).into_par_iter().with_min_len(256).map(|i| Block {
        changes: changes::<T>(cells, i * WIDTH),
        before: 0,
    }));
    let mut count = 0;
    for block in &mut blocks {
        block.before = count;
        count += block.changes.count_ones();
    }
    if count as usize > (budget - headers) / size_of::<T>() {
        return Ok(None);
    }
    let mut values = try_zeroed_vec(count as usize).map_err(|_| Refusal::OutOfMemory)?;
    gather(cells, &blocks, &mut values);
    Ok(Some(Runs { blocks, values }))
}

#[derive(Clone, Copy)]
pub(crate) enum Row<'a, T> {
    Dense(&'a [T]),
    Runs {
        runs: &'a Runs<T>,
        start: usize,
        len: usize,
    },
}

impl<T: Copy> Row<'_, T> {
    #[inline]
    pub(crate) fn get(self, i: usize) -> Option<T> {
        match self {
            Self::Dense(row) => row.get(i).copied(),
            Self::Runs { runs, start, len } => (i < len).then(|| runs.get(start + i)),
        }
    }
}

impl<T: Copy> Groups<T> {
    pub(crate) fn new() -> Self {
        Self {
            dense: Vec::new(),
            runs: Vec::new(),
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        vec_bytes(&self.dense)
            + self.dense.iter().map(vec_bytes).sum::<usize>()
            + vec_bytes(&self.runs)
            + self.runs.iter().flatten().map(Runs::bytes).sum::<usize>()
    }

    pub(crate) fn compact_headers(count: usize) -> usize {
        count.saturating_mul(size_of::<Vec<T>>() + size_of::<Option<Runs<T>>>())
    }

    pub(crate) fn reserve_compact(&mut self, count: usize) -> Result<(), Refusal> {
        // A bounded fill allocates once at the size charged to the caller.
        // Further extensions only happen for a growing table.
        fn reserve_to<T>(slots: &mut Vec<T>, count: usize) -> Result<(), Refusal> {
            let additional = count.saturating_sub(slots.len());
            if slots.is_empty() {
                slots.try_reserve_exact(additional)
            } else {
                slots.try_reserve(additional)
            }
            .map_err(|_| Refusal::OutOfMemory)
        }
        reserve_to(&mut self.dense, count)?;
        reserve_to(&mut self.runs, count)?;
        self.runs.resize_with(count, || None);
        Ok(())
    }

    pub(crate) fn discard_unused_index(&mut self) {
        if self.runs.iter().all(Option::is_none) {
            self.runs = Vec::new();
        }
    }

    pub(crate) fn truncate(&mut self, count: usize) {
        self.dense.truncate(count);
        self.runs.truncate(count);
    }

    #[inline(never)]
    fn packed_cell(&self, group: usize, index: usize) -> T {
        self.runs[group]
            .as_ref()
            .expect("the group is packed")
            .get(index)
    }

    #[inline]
    pub(crate) fn cell(&self, group: usize, index: usize) -> T {
        self.dense[group]
            .get(index)
            .copied()
            .unwrap_or_else(|| self.packed_cell(group, index))
    }

    #[inline]
    pub(crate) fn row(&self, group: usize, start: usize, len: usize) -> Row<'_, T> {
        match self.dense[group].get(start..start + len) {
            Some(cells) => Row::Dense(cells),
            None => Row::Runs {
                runs: self.runs[group].as_ref().expect("the group is packed"),
                start,
                len,
            },
        }
    }

    /// A shortened table can need an older layer again when it grows.
    pub(crate) fn restore(&mut self, group: usize, len: usize) -> Result<(), Refusal> {
        let Some(runs) = &self.runs[group] else {
            return Ok(());
        };
        let cells = &mut self.dense[group];
        debug_assert!(cells.is_empty());
        cells
            .try_reserve_exact(len)
            .map_err(|_| Refusal::OutOfMemory)?;
        let mut value = runs.values[0];
        for (i, block) in runs.blocks.iter().enumerate() {
            let mut bits = block.changes;
            let mut index = block.before as usize;
            while bits != 0 {
                let start = i * WIDTH + bits.trailing_zeros() as usize;
                cells.resize(start, value);
                value = runs.values[index];
                index += 1;
                bits &= bits - 1;
            }
        }
        cells.resize(len, value);
        self.runs[group] = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fmt::Debug;

    fn roundtrip<T: Pod + Sync + Send + Debug + Eq>(values: &[T]) {
        let packed = pack_runs::<T>(values, usize::MAX).unwrap().unwrap();
        for (i, &cell) in values.iter().enumerate() {
            assert_eq!(packed.get(i), cell, "{i}");
        }
        assert!(packed.bytes() < size_of_val(values));
        let mut groups = Groups {
            dense: vec![Vec::new()],
            runs: vec![Some(packed)],
        };
        groups.restore(0, values.len()).unwrap();
        assert_eq!(groups.dense[0], values);
    }

    #[test]
    fn every_shuffle_mask_preserves_order_and_bits() {
        let mut value = 0u16;
        let mut data = vec![value; WIDTH];
        for mask in 0..=255 {
            for i in 0..8 {
                if mask & (1 << i) != 0 {
                    value = value.wrapping_add(33197);
                }
                data.push(value);
            }
        }
        data.extend_from_slice(&[u16::MAX; WIDTH * 2]);
        roundtrip(&data);
        roundtrip(
            &data
                .iter()
                .map(|&v| i32::from(v).wrapping_mul(i32::MIN + 13))
                .collect::<Vec<_>>(),
        );
    }

    #[test]
    fn bitmap_round_trip_with_tails_reversals_and_unchanged_blocks() {
        for n in (60..=99).chain([16384, 16385, 70001]) {
            let values: Vec<_> = (0..n)
                .map(|i| match i % 111 {
                    0..=29 => 9,
                    30 => 4,
                    31 | 63 => 17,
                    32..=54 => 1,
                    _ => 0,
                })
                .collect();
            roundtrip::<i32>(&values);
            roundtrip::<[i32; 4]>(&values.iter().map(|&i| [1, 2, i, 4]).collect::<Vec<_>>());
            roundtrip::<u16>(&values.iter().map(|&i| i as u16).collect::<Vec<_>>());
        }
        assert!(
            pack_runs::<i32>(&(0..512).collect::<Vec<_>>(), usize::MAX)
                .unwrap()
                .is_none()
        );
        assert!(pack_runs::<i32>(&[0; 30], 1).unwrap().is_none());
    }
}
