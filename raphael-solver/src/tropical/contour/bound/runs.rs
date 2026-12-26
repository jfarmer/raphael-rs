use super::{
    row::{Code, changes},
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

    pub(super) fn stored_cells(&self) -> usize {
        self.values.len()
    }

    pub(super) fn bytes(&self) -> usize {
        size_of_val(&self.groups[..]) + size_of_val(&self.values[..])
    }
}

fn add_row(row: &[Code], groups: &mut Vec<Group>, values: &mut Vec<Code>) {
    let (blocks, tail) = row.as_chunks::<W>();
    debug_assert!(tail.is_empty());
    for (g, blocks) in blocks.chunks(COLUMNS / W).enumerate() {
        let start = g * COLUMNS;
        // The first cell of a row always starts a run.
        let mut starts = u64::from(g == 0);
        for (i, &cells) in blocks.iter().enumerate() {
            let column = start + i * W;
            let before = match column {
                0 => {
                    let [a, b, c, d, e, f, g, _] = cells;
                    [a, a, b, c, d, e, f, g]
                }
                _ => *row[column - 1..].first_chunk().unwrap(),
            };
            starts |= u64::from(changes(cells, before)) << (i * W);
        }
        let first = values.len() as u32 + (starts & 1) as u32 - 1;
        let cells = &row[start..];
        let mut rest = starts;
        values.extend((0..starts.count_ones()).map(|_| {
            let cell = cells[rest.trailing_zeros() as usize];
            rest &= rest - 1;
            cell
        }));
        let changes = starts & !1;
        groups.push(Group {
            changes: [changes as u32, (changes >> 32) as u32],
            first,
        });
    }
}
