//! Measurement only: which cells of the finest table the search reads, and what they depend on.
use super::{
    schedule::{ActiveRow, Rows, Schedule},
    strip::W,
};
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};

/// For each layer and row, the lowest and the highest column that was read.
pub(super) struct Probe {
    rows: Rows,
    /// By `FillRow`.
    low: Vec<AtomicU16>,
    high: Vec<AtomicU16>,
}

impl Probe {
    pub(super) fn new(rows: Rows, layers: usize) -> Self {
        let cells = layers * rows.filled.len();
        Self {
            low: (0..cells).map(|_| AtomicU16::new(u16::MAX)).collect(),
            high: (0..cells).map(|_| AtomicU16::new(0)).collect(),
            rows,
        }
    }

    #[inline]
    pub(super) fn mark(&self, t: usize, row: ActiveRow, column: usize) {
        let row = usize::from(self.rows.by_id[row.index()]);
        let cell = t * self.rows.filled.len() + row;
        let column = column as u16;
        if self.low[cell].load(Relaxed) > column {
            self.low[cell].fetch_min(column, Relaxed);
        }
        if self.high[cell].load(Relaxed) < column {
            self.high[cell].fetch_max(column, Relaxed);
        }
    }

    /// Log the work of filling everything, the marked rows and what they depend on, and only the
    /// columns that those need. Then remove the marks.
    pub(super) fn report(&self, name: &str, schedule: &Schedule) {
        let n = self.rows.filled.len();
        let strips = &schedule.strips;
        let mut need: Vec<[u16; 2]> = (self.low.iter().zip(&self.high))
            .map(|(low, high)| [low.swap(u16::MAX, Relaxed), high.swap(0, Relaxed)])
            .collect();
        let used = |[low, high]: [u16; 2]| low <= high;
        let read = need.iter().filter(|&&x| used(x)).count();
        let top = need.iter().rposition(|&x| used(x)).map_or(0, |i| i / n);
        let (mut all, mut below, mut by_row, mut by_column) = (0_u64, 0_u64, 0_u64, 0_u64);
        let (mut rows, mut needed) = (0_u64, 0_u64);
        for t in (0..strips.len()).rev() {
            let strip = strips[t];
            for (i, row) in self.rows.filled.iter().enumerate() {
                if (row.limit as usize) < t {
                    continue;
                }
                let arcs = || row.arcs.iter().filter(|arc| usize::from(arc.start) <= t);
                let count = arcs().count() as u64;
                let work = count * strip.width() as u64;
                rows += 1;
                all += work;
                if t <= top {
                    below += work;
                }
                let [low, high] = need[t * n + i];
                if !used([low, high]) {
                    continue;
                }
                needed += 1;
                by_row += work;
                let lanes = usize::from(high) / W - usize::from(low) / W + 1;
                by_column += count * (lanes * W) as u64;
                for arc in arcs() {
                    let child = t - usize::from(arc.delay.get());
                    let to = strips[child];
                    let low = usize::from(low.saturating_sub(arc.added.gain)).max(to.lo());
                    let high = usize::from(high.saturating_sub(arc.added.gain))
                        .min(to.lo() + to.width() - 1);
                    if low <= high {
                        let cell = &mut need[child * n + usize::from(arc.child)];
                        *cell = [cell[0].min(low as u16), cell[1].max(high as u16)];
                    }
                }
            }
        }
        log::debug!(
            "beam reads {name} layers {} top {top} rows {rows} read {read} needed {needed} \
             all {all} below {below} by_row {by_row} by_column {by_column}",
            strips.len()
        );
    }
}
