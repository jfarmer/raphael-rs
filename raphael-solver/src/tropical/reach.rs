//! The most progress of a walk within a budget. It limits the columns that a table needs.
//!
//! Each table decides which rows are merged (e.g., those that differ only in effects on quality),
//! because the walks need far fewer rows than the table.
//! A merged row has the moves of all its rows, so the result can be too high but never too low.
//! Formal verification therefore does not depend on which rows are merged.
use super::{
    algebra::Monomial,
    skyline::{self, Skyline},
    strip::{Lanes, Strip, W},
};
use crate::AtomicFlag;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::{hash::Hash, num::NonZeroU16};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReachError {
    Interrupted,
    /// More cells than the limit.
    TooLarge,
    OutOfMemory,
}

/// A move of a table without its value.
#[derive(Clone, Copy)]
pub(super) struct Move {
    pub(super) child: usize,
    pub(super) gain: u16,
    pub(super) delay: NonZeroU16,
    /// The least budget with this move.
    pub(super) start: u16,
}

impl Skyline<2> for Move {
    type Context = ();

    fn same_run(self, other: Self) -> bool {
        self.child == other.child
    }

    fn term(self, (): ()) -> Monomial<2> {
        let [delay, start] = [self.delay.get(), self.start].map(i32::from);
        Monomial::new(self.gain.into(), [-delay, -start])
    }
}

#[derive(Clone, Copy)]
enum Walk {
    /// A walk that led to a state and used the budget. `start` does not apply, because each action
    /// also had the budget that is left in that state.
    ToState,
    /// A walk that begins in a state with the budget.
    FromState,
}

impl Walk {
    /// The least budget with which the walk can make this move.
    fn need(self, m: Move) -> usize {
        match self {
            Self::ToState => m.delay.get().into(),
            Self::FromState => m.delay.get().max(m.start).into(),
        }
    }
}

/// The moves of each merged row. The first row contains the root.
pub(super) struct Merged(Vec<Vec<Move>>);

impl Merged {
    /// Merge the rows with the same group. `groups` has every row once and begins with the root.
    /// `moves` has the row of each move.
    pub(super) fn new<G: Eq + Hash>(
        groups: impl ExactSizeIterator<Item = (usize, G)>,
        moves: impl Iterator<Item = (usize, Move)>,
    ) -> Self {
        let mut index = FxHashMap::default();
        let mut ids = vec![0; groups.len()];
        for (row, group) in groups {
            let next = index.len();
            ids[row] = *index.entry(group).or_insert(next);
        }
        let mut merged = vec![Vec::new(); index.len()];
        for (row, m) in moves {
            let (id, child) = (ids[row], ids[m.child]);
            // Skip a move that adds no progress and stays in the same row.
            if m.gain != 0 || child != id {
                merged[id].push(Move { child, ..m });
            }
        }
        merged.par_iter_mut().for_each(|moves| {
            moves.sort_unstable_by_key(|m| m.child);
            let kept = skyline::remove_covered(moves, ());
            moves.truncate(kept);
        });
        Self(merged)
    }

    /// Compute the most progress of a walk from each row with each budget.
    fn fill(&self, walk: Walk, table: &mut Values, stop: &AtomicFlag) -> Result<(), ReachError> {
        table.reset();
        for t in (0..table.stride - W).step_by(W) {
            if stop.is_set() {
                return Err(ReachError::Interrupted);
            }
            // A move with a delay below `W` reads this block. Every delay is positive, so each
            // round completes at least one more budget, and the last round changes nothing.
            loop {
                let mut changed = false;
                // Most moves lead to a later row, so going backwards needs fewer rounds.
                for (i, moves) in self.0.iter().enumerate().rev() {
                    let at = table.position(i, t);
                    let old = table.block(at);
                    let new = moves.iter().fold(old, |best, &m| {
                        let need = walk.need(m);
                        if need >= t + W {
                            return best;
                        }
                        let from = table.position(m.child, t) - usize::from(m.delay.get());
                        let mut after = table.block(from).saturating_add(Lanes::splat(m.gain));
                        if need > t {
                            let mut valid = after.to_array();
                            valid[..need - t].fill(0);
                            after = Lanes::new(valid);
                        }
                        best.max(after)
                    });
                    if new != old {
                        table.values[at..at + W].copy_from_slice(&new.to_array());
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// A value for each budget of each merged row. Each row begins with an unused block, so that a
/// read from up to `W - 1` places before budget 0 stays inside the row.
///
/// Keeping `stride` with the values makes formal verification easier, because every position
/// depends on it.
struct Values {
    stride: usize,
    len: usize,
    values: Vec<u16>,
}

impl Values {
    fn new(rows: usize, h: usize, cell_limit: usize) -> Result<Self, ReachError> {
        let stride = (h + 1).next_multiple_of(W) + W;
        let len = (rows.checked_mul(stride))
            .filter(|&len| len <= cell_limit)
            .ok_or(ReachError::TooLarge)?;
        let mut values = Vec::new();
        (values.try_reserve_exact(len)).map_err(|_| ReachError::OutOfMemory)?;
        Ok(Self {
            stride,
            len,
            values,
        })
    }

    fn reset(&mut self) {
        self.values.clear();
        self.values.resize(self.len, 0);
    }

    fn position(&self, row: usize, t: usize) -> usize {
        row * self.stride + W + t
    }

    fn block(&self, at: usize) -> Lanes {
        let block = self.values[at..].first_chunk();
        Lanes::new(*block.expect("a position is at least `W` before the end"))
    }

    /// The values of each row from budget 0.
    fn rows(&self) -> impl Iterator<Item = &[u16]> {
        self.values.chunks_exact(self.stride).map(|row| &row[W..])
    }
}

/// An upper limit on progress. `u16::MAX` means that there is no limit.
///
/// The type makes formal verification easier, because only `within` interprets the number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Most(u16);

impl Most {
    /// The part of `target` that the limit allows.
    fn within(self, target: usize) -> usize {
        match self.0 {
            u16::MAX => target,
            value => target.min(value.into()),
        }
    }
}

/// The most progress with each budget up to the budget of the root.
pub(super) struct Reach {
    from_root: Vec<Most>,
    from_any: Vec<Most>,
    /// The most progress of a macro. The last value of `from_root` can be higher, because
    /// `Walk::ToState` ignores `Arc::start`.
    of_macro: Most,
}

impl Reach {
    /// `h` is the budget of the root.
    pub(super) fn new(
        merged: &Merged,
        h: usize,
        cell_limit: usize,
        stop: &AtomicFlag,
    ) -> Result<Self, ReachError> {
        let mut table = Values::new(merged.0.len(), h, cell_limit)?;
        merged.fill(Walk::ToState, &mut table, stop)?;
        let start = table.position(0, 0);
        let from_root = (table.values[start..=start + h].iter())
            .map(|&value| Most(value))
            .collect();
        merged.fill(Walk::FromState, &mut table, stop)?;
        let of_macro = Most(table.values[start + h]);
        let mut from_any = vec![0; h + 1];
        for row in table.rows() {
            for (most, &value) in from_any.iter_mut().zip(row) {
                *most = value.max(*most);
            }
        }
        Ok(Self {
            from_root,
            from_any: from_any.into_iter().map(Most).collect(),
            of_macro,
        })
    }

    /// The columns of the layer with budget `t`. A state in this layer still needs at least
    /// `target` minus the most progress made before it. It cannot finish if it needs more than
    /// the most progress that is still possible.
    fn strip(&self, t: usize, target: usize) -> Strip {
        let made = self.from_root[self.from_root.len() - 1 - t];
        Strip::covering(
            target - made.within(target),
            self.from_any[t].within(target),
        )
    }

    /// The columns of each layer up to the budget of the root. The first column never decreases
    /// from one layer to the next.
    ///
    /// Return `None` if no macro makes the progress of `target`. The limits can be too high, so a
    /// table can still show this for other crafts.
    pub(super) fn strips(&self, target: usize) -> Option<Vec<Strip>> {
        if self.of_macro.within(target) < target {
            return None;
        }
        let strips: Vec<_> = (0..self.from_any.len())
            .map(|t| self.strip(t, target))
            .collect();
        // Contour's `relax_strip` subtracts the first column of an earlier layer from that of a
        // later one.
        debug_assert!(strips.is_sorted_by_key(|strip| strip.lo()));
        Some(strips)
    }

    /// The last column of the layer with budget `t` before `strip` rounds it.
    #[cfg(test)]
    pub(super) fn last_column(&self, t: usize, target: usize) -> usize {
        self.from_any[t].within(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng, rngs::StdRng};

    fn a_move(child: usize, gain: u16, delay: u16, start: u16) -> Move {
        Move {
            child,
            gain,
            delay: delay.try_into().unwrap(),
            start,
        }
    }

    fn reach<G: Eq + Hash>(rows: &[Vec<Move>], group: impl Fn(usize) -> G, h: usize) -> Reach {
        let moves = rows.iter().enumerate();
        let moves = moves.flat_map(|(row, moves)| moves.iter().map(move |&m| (row, m)));
        let merged = Merged::new((0..rows.len()).map(|row| (row, group(row))), moves);
        Reach::new(&merged, h, usize::MAX, &AtomicFlag::new()).unwrap()
    }

    /// One budget and one row at a time.
    fn reference(rows: &[Vec<Move>], h: usize, walk: Walk) -> Vec<Vec<u16>> {
        let mut most = vec![vec![0u16; rows.len()]; h + 1];
        for t in 0..=h {
            for (i, moves) in rows.iter().enumerate() {
                for m in moves {
                    let delay = m.delay.get();
                    let need = match walk {
                        Walk::ToState => delay,
                        Walk::FromState => delay.max(m.start),
                    };
                    if usize::from(need) <= t {
                        let after = most[t - usize::from(delay)][m.child];
                        most[t][i] = most[t][i].max(after.saturating_add(m.gain));
                    }
                }
            }
        }
        most
    }

    #[test]
    fn the_limit_is_exact_and_merging_rows_only_raises_it() {
        let mut rng = StdRng::seed_from_u64(1);
        for _ in 0..200 {
            let n = rng.random_range(1..=12);
            let h = rng.random_range(0..=70);
            let rows: Vec<_> = (0..n)
                .map(|_| {
                    let random_move = |_| {
                        let (child, gain) = (rng.random_range(0..n), rng.random_range(0..=9));
                        let (delay, start) = (rng.random_range(1..=20), rng.random_range(0..=30));
                        a_move(child, gain, delay, start)
                    };
                    (0..4).map(random_move).collect()
                })
                .collect();
            let from_root = reference(&rows, h, Walk::ToState);
            let from_root: Vec<_> = from_root.iter().map(|row| Most(row[0])).collect();
            let from_any = reference(&rows, h, Walk::FromState);
            let of_macro = Most(from_any[h][0]);
            let from_any: Vec<_> = (from_any.iter())
                .map(|row| Most(*row.iter().max().unwrap()))
                .collect();

            let exact = reach(&rows, |row| row, h);
            assert_eq!(exact.from_root, from_root);
            assert_eq!(exact.from_any, from_any);
            assert_eq!(exact.of_macro, of_macro);

            let groups: Vec<_> = (0..n).map(|_| rng.random_range(0..3)).collect();
            let merged = reach(&rows, |row| groups[row], h);
            assert!(merged.from_root.iter().zip(from_root).all(|(&a, b)| a >= b));
            assert!(merged.from_any.iter().zip(from_any).all(|(&a, b)| a >= b));
            assert!(merged.of_macro >= of_macro);
        }
    }

    #[test]
    fn a_strip_covers_the_columns_between_the_two_limits() {
        let reach = Reach {
            from_root: [0, 8, 24, 40].map(Most).to_vec(),
            from_any: [0, 40, 48, 72].map(Most).to_vec(),
            of_macro: Most(72),
        };
        let strips = [0, 1, 2, 3].map(|t| {
            let strip = reach.strip(t, 50);
            strip.lo()..strip.lo() + strip.width()
        });
        // The demands are 10, 26 to 40, 42 to 48 and 50.
        assert_eq!(strips, [8..16, 24..48, 40..56, 48..56]);
    }

    #[test]
    fn an_action_before_a_state_can_need_more_budget_than_the_walk_used() {
        let reach = reach(&[vec![a_move(0, 50, 2, 10)]], |row| row, 10);
        assert_eq!(reach.from_root[..5], [0, 0, 50, 50, 100].map(Most));
        assert_eq!(reach.from_any[9..], [0, 50].map(Most));
        assert_eq!(reach.of_macro, Most(50));
        // One action uses 2 of the 10 units and lowers the demand from 70 to 20.
        assert!(reach.strip(8, 70).contains(20));
    }

    #[test]
    fn a_saturated_limit_keeps_every_column() {
        let strip = reach(&[vec![a_move(0, 40_000, 1, 1)]], |row| row, 4).strip(2, 70_000);
        assert!(strip.contains(0) && strip.contains(70_000));
    }
}
