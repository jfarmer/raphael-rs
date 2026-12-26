//! The position of each row in each layer of a table.

use super::RowId;
use std::cmp::Reverse;

/// The number of consecutive rows in a group.
const GROUP: usize = 64;

/// Sort the rows of each group by `limit`, highest first. A layer then has the first rows of each
/// group. `Places::new` needs this order.
pub(super) fn sort_groups<T>(rows: &mut [T], limit: impl Fn(&T) -> u32) {
    for group in rows.chunks_mut(GROUP) {
        group.sort_by_key(|row| Reverse(limit(row)));
    }
}

/// A layer has the rows whose limit is at least its budget. It stores them in order and without
/// holes.
pub(super) struct Places {
    layers: usize,
    /// For each group, the number of rows in earlier groups that each layer has. One more group
    /// at the end has the number of all rows. The layers of a group are together, because lookups
    /// for the same effects differ only in the layer.
    before: Vec<u32>,
}

impl Places {
    /// `limits` has the highest layer of each row.
    pub(super) fn new(limits: &[u32]) -> Self {
        debug_assert!(
            limits
                .chunks(GROUP)
                .all(|group| group.is_sorted_by_key(|&limit| Reverse(limit)))
        );
        let layers = limits.iter().max().map_or(0, |&limit| limit as usize + 1);
        let mut count = vec![0; layers];
        let mut before = Vec::with_capacity((limits.len().div_ceil(GROUP) + 1) * layers);
        for group in limits.chunks(GROUP) {
            before.extend_from_slice(&count);
            for &limit in group {
                for count in &mut count[..=limit as usize] {
                    *count += 1;
                }
            }
        }
        before.extend(count);
        Self { layers, before }
    }

    /// The number of rows in layer `t`.
    pub(super) fn count(&self, t: usize) -> usize {
        self.before[self.before.len() - self.layers + t] as usize
    }

    /// Change `rows` from the rows of the layer before `t` to the rows of layer `t`.
    pub(super) fn update(&self, rows: &mut Vec<RowId>, t: usize) {
        // A layer has all rows of the next one.
        if rows.len() != self.count(t) {
            *rows = self.rows(t);
        }
    }

    /// The rows of layer `t` in the order of their positions.
    pub(super) fn rows(&self, t: usize) -> Vec<RowId> {
        let mut rows = Vec::with_capacity(self.count(t));
        let ends = self.before[self.layers..].iter().skip(t);
        for (first, &end) in (0..).step_by(GROUP).zip(ends.step_by(self.layers)) {
            let count = end - rows.len() as u32;
            rows.extend((first..first + count).map(RowId));
        }
        rows
    }

    /// The position of `row` in layer `t`, which must have this row.
    #[inline(always)]
    pub(super) fn position(&self, t: usize, row: RowId) -> usize {
        let row = usize::from(row);
        self.before[row / GROUP * self.layers + t] as usize + row % GROUP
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
            let mut limits: Vec<u32> = (0..count).map(|_| rng.random_range(0..=20)).collect();
            sort_groups(&mut limits, |&limit| limit);
            let places = Places::new(&limits);
            let mut rows = Vec::new();
            for t in 0..=*limits.iter().max().unwrap() {
                let expected: Vec<_> = (0..count)
                    .filter(|&i| limits[i as usize] >= t)
                    .map(RowId)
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
