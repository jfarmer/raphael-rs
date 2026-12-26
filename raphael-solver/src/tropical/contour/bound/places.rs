//! The position of each row in each layer of a table.

use super::FillRow;

/// A layer has the rows whose limit is at least its budget. It stores them in order and without
/// holes.
pub(super) struct Places {
    /// The number of groups in each layer.
    groups: usize,
    /// The groups of layer 0, then the groups of layer 1, and so on.
    layers: Vec<Group>,
}

/// 64 consecutive rows.
#[derive(Clone, Copy)]
struct Group {
    /// The rows that the layer has. Row `i` is bit `i % 64`.
    present: u64,
    /// The number of rows that the layer has in earlier groups.
    before: u32,
}

impl Places {
    /// `limits` has the highest layer of each row.
    pub(super) fn new(limits: &[u32]) -> Self {
        let highest = limits.iter().max().map_or(0, |&limit| limit as usize);
        let mut ending = vec![Vec::new(); highest + 1];
        let mut present = vec![0; limits.len().div_ceil(64)];
        for (i, &limit) in limits.iter().enumerate() {
            ending[limit as usize].push(i);
            present[i / 64] |= 1 << (i % 64);
        }
        let mut layers = Vec::with_capacity(ending.len() * present.len());
        for ending in ending {
            let mut before = 0;
            for &present in &present {
                layers.push(Group { present, before });
                before += present.count_ones();
            }
            for i in ending {
                present[i / 64] &= !(1 << (i % 64));
            }
        }
        Self {
            groups: present.len(),
            layers,
        }
    }

    fn layer(&self, t: usize) -> &[Group] {
        &self.layers[t * self.groups..][..self.groups]
    }

    /// The number of rows in layer `t`.
    pub(super) fn count(&self, t: usize) -> usize {
        self.layer(t).last().map_or(0, |group| {
            (group.before + group.present.count_ones()) as usize
        })
    }

    /// Change `rows` from the rows of the layer before `t` to the rows of layer `t`.
    pub(super) fn update(&self, rows: &mut Vec<FillRow>, t: usize) {
        // A layer has all rows of the next one.
        if rows.len() != self.count(t) {
            *rows = self.rows(t);
        }
    }

    /// The rows of layer `t` in the order of their positions.
    pub(super) fn rows(&self, t: usize) -> Vec<FillRow> {
        let mut rows = Vec::with_capacity(self.count(t));
        for (first, group) in (0..).step_by(64).zip(self.layer(t)) {
            let mut present = group.present;
            while present != 0 {
                rows.push(FillRow(first + present.trailing_zeros()));
                present &= present - 1;
            }
        }
        rows
    }

    /// The position of `row` in layer `t`, which must have this row.
    #[inline(always)]
    pub(super) fn position(&self, t: usize, row: FillRow) -> usize {
        let row = usize::from(row);
        let Group { present, before } = self.layers[t * self.groups + row / 64];
        let bit = 1 << (row % 64);
        debug_assert!(present & bit != 0);
        (before + (present & (bit - 1)).count_ones()) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng, rngs::StdRng};

    #[test]
    fn a_layer_has_the_rows_that_reach_it_in_order() {
        let mut rng = StdRng::seed_from_u64(0);
        for count in [1, 63, 64, 65, 200] {
            let limits: Vec<u32> = (0..count).map(|_| rng.random_range(0..=20)).collect();
            let places = Places::new(&limits);
            let mut rows = Vec::new();
            for t in 0..=*limits.iter().max().unwrap() {
                let expected: Vec<_> = (0..count)
                    .filter(|&i| limits[i as usize] >= t)
                    .map(FillRow)
                    .collect();
                let t = t as usize;
                places.update(&mut rows, t);
                assert_eq!(rows, expected);
                assert_eq!(places.count(t), expected.len());
                for (position, &row) in expected.iter().enumerate() {
                    assert_eq!(places.position(t, row), position);
                }
            }
        }
    }
}
