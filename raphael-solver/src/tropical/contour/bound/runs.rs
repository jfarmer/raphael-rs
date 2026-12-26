use super::{
    row::{Code, changes, to_front},
    strip::{Strip, W},
};
use rayon::prelude::*;

const COLUMNS: usize = u64::BITS as usize;

/// 64 columns of a row.
#[derive(Clone, Copy)]
struct Group {
    /// The two halves of a bit for each column whose cell differs from the cell before it, which
    /// makes the group 12 bytes instead of 16. The bit of the first column is always 0.
    changes: [u32; 2],
    /// The place of the first column's cell in `values`.
    first: u32,
}

/// The rows of a block of layers. Each run of equal cells in a row is stored once.
pub(super) struct Runs {
    groups_per_row: usize,
    groups: Vec<Group>,
    values: Vec<Code>,
}

impl Runs {
    /// Every row must have the width of `strip`.
    pub(super) fn new<'a>(
        strip: Strip,
        rows: impl IndexedParallelIterator<Item = &'a [Code]>,
    ) -> Self {
        let groups_per_row = strip.width().div_ceil(COLUMNS);
        let parts: Vec<(Vec<Group>, Vec<Code>)> = rows
            .with_min_len(64)
            .fold(Default::default, |(mut groups, mut values), row| {
                add_row(row, &mut groups, &mut values);
                (groups, values)
            })
            .collect();
        let mut groups = Vec::with_capacity(parts.iter().map(|(groups, _)| groups.len()).sum());
        let mut values = Vec::with_capacity(parts.iter().map(|(_, values)| values.len()).sum());
        for (part, cells) in parts {
            let start = values.len() as u32;
            groups.extend(part.into_iter().map(|group| Group {
                first: start + group.first,
                ..group
            }));
            values.extend(cells);
        }
        Self {
            groups_per_row,
            groups,
            values,
        }
    }

    #[inline(always)]
    pub(super) fn cell(&self, row: usize, column: usize) -> Code {
        let group = self.groups[row * self.groups_per_row + column / COLUMNS];
        let [low, high] = group.changes.map(u64::from);
        let changes = (low | high << 32) << (COLUMNS - 1 - column % COLUMNS);
        self.values[(group.first + changes.count_ones()) as usize]
    }

    pub(super) fn bytes(&self) -> usize {
        size_of_val(&self.groups[..]) + size_of_val(&self.values[..])
    }
}

fn add_row(row: &[Code], groups: &mut Vec<Group>, values: &mut Vec<Code>) {
    let (blocks, tail) = row.as_chunks::<W>();
    debug_assert!(tail.is_empty());
    // The cell before the block, and nothing before the first one, which always starts a run.
    let mut last = None;
    for blocks in blocks.chunks(COLUMNS / W) {
        let mut starts = 0u64;
        // `to_front` writes a whole block, also after the last value.
        let mut kept = [Code::CANNOT_FINISH; COLUMNS + W];
        let mut count = 0;
        for (i, &cells) in blocks.iter().enumerate() {
            let [a, b, c, d, e, f, g, h] = cells;
            let set =
                changes(cells, [last.unwrap_or(a), a, b, c, d, e, f, g]) | u8::from(last.is_none());
            last = Some(h);
            *kept[count..].first_chunk_mut().unwrap() = to_front(cells, set);
            count += set.count_ones() as usize;
            starts |= u64::from(set) << (i * W);
        }
        let first = values.len() as u32 + (starts & 1) as u32 - 1;
        values.extend_from_slice(&kept[..count]);
        let changes = starts & !1;
        groups.push(Group {
            changes: [changes as u32, (changes >> 32) as u32],
            first,
        });
    }
}
