//! The most columns that a walk can cover within a budget. It limits the columns that a table needs.
//!
//! Each table chooses which rows to merge. A merged row has the moves of all its rows, so the result
//! can be too high but never too low.
use super::{
    strip::{Strip, W},
    table,
};
use crate::{AtomicFlag, NodeId};
use bytemuck::allocation::try_zeroed_vec;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::hash::Hash;
use tropical_algebra::{
    Monomial,
    skyline::{self, Skyline},
};
use wide::u16x8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReachError {
    Interrupted,
    /// The table needs more bytes than the limit.
    TooLarge,
    OutOfMemory,
}

/// A move without its value. Unlike a move that fills a table, it can have no cost.
#[derive(Clone, Copy, Debug)]
pub struct Move {
    pub child: NodeId,
    pub gain: u16,
    pub delay: u16,
    /// The least budget with this move.
    pub start: u16,
}

impl<T> From<table::Move<T>> for Move {
    fn from(m: table::Move<T>) -> Self {
        Self {
            child: m.child,
            gain: m.gain,
            delay: m.delay.get(),
            start: m.start,
        }
    }
}

impl Skyline<2> for Move {
    type Context = ();

    fn same_run(self, other: Self) -> bool {
        self.child == other.child
    }

    fn term(self, (): ()) -> Monomial<2> {
        let [delay, start] = [self.delay, self.start].map(i32::from);
        Monomial::new(self.gain.into(), [-delay, -start])
    }
}

#[derive(Clone, Copy)]
enum Walk {
    /// A walk that led to a state and used the budget. `start` does not apply, because each move
    /// also had the budget that is left in that state.
    ToState,
    /// A walk that begins in a state with the budget.
    FromState,
}

impl Walk {
    /// The least budget with which the walk can make this move.
    fn need(self, m: Move) -> usize {
        match self {
            Self::ToState => m.delay.into(),
            Self::FromState => m.delay.max(m.start).into(),
        }
    }
}

/// The moves of a graph whose rows with the same group are merged.
#[derive(Debug)]
pub struct Merged {
    /// The moves of each row, in the order of their delays. The first row contains the root.
    rows: Vec<Vec<Move>>,
    /// Every row once. Each of the first `ordered` rows comes after the rows that it reads in the
    /// same block. The others read each other in a cycle, or read such a row.
    order: Vec<usize>,
    ordered: usize,
}

/// The moves that read the block that is being filled. The other moves read earlier blocks.
fn near(moves: &[Move]) -> &[Move] {
    &moves[..moves.partition_point(|m| usize::from(m.delay) < W)]
}

impl Merged {
    /// Merge the rows with the same group. `rows` has the node, the group and the moves of every
    /// row, and begins with the root. The nodes are the numbers from 0, each of them once.
    pub fn new<G: Eq + Hash, M: Iterator<Item = Move>>(
        rows: impl ExactSizeIterator<Item = (NodeId, G, M)> + Clone,
    ) -> Self {
        let mut index = FxHashMap::default();
        let mut ids = vec![usize::MAX; rows.len()];
        for (NodeId(row), group, _) in rows.clone() {
            let next = index.len();
            ids[row] = *index.entry(group).or_insert(next);
        }
        let mut merged = vec![Vec::new(); index.len()];
        for (NodeId(row), _, moves) in rows {
            let id = ids[row];
            for m in moves {
                let child = ids[m.child.0];
                // Skip a move that covers no columns and stays in the same row.
                if m.gain != 0 || child != id {
                    merged[id].push(Move {
                        child: NodeId(child),
                        ..m
                    });
                }
            }
        }
        merged.par_iter_mut().for_each(|moves| {
            moves.sort_unstable_by_key(|m| m.child);
            let kept = skyline::remove_covered(moves, ());
            moves.truncate(kept);
            moves.sort_unstable_by_key(|m| m.delay);
        });
        let mut readers = vec![Vec::new(); merged.len()];
        let mut unread: Vec<_> = merged.iter().map(|moves| near(moves).len()).collect();
        for (row, moves) in merged.iter().enumerate() {
            for m in near(moves) {
                readers[m.child.0].push(row);
            }
        }
        let rows = 0..merged.len();
        let mut order: Vec<_> = rows.clone().filter(|&row| unread[row] == 0).collect();
        let mut done = 0;
        while let Some(&child) = order.get(done) {
            done += 1;
            for &row in &readers[child] {
                unread[row] -= 1;
                if unread[row] == 0 {
                    order.push(row);
                }
            }
        }
        // Most moves lead to a later row, so going backwards needs fewer rounds.
        order.extend(rows.rev().filter(|&row| unread[row] != 0));
        Self {
            rows: merged,
            order,
            ordered: done,
        }
    }

    /// Whether a walk that begins in the root with budget `h` can cover `target` columns.
    pub fn reaches(
        &self,
        target: usize,
        h: usize,
        byte_limit: usize,
        stop: &AtomicFlag,
    ) -> Result<bool, ReachError> {
        let mut table = Values::new(self.rows.len(), h, byte_limit)?;
        for t in table.budget_blocks() {
            self.fill_block(Walk::FromState, t, &mut table, stop)?;
            // More budget never covers fewer columns.
            let most = Most(table.values[table.position(0, h.min(t + W - 1))]);
            if most.covers(target) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Compute the most gain of a walk from each row with each budget. Every value of `table` must
    /// be 0.
    fn fill(&self, walk: Walk, table: &mut Values, stop: &AtomicFlag) -> Result<(), ReachError> {
        (table.budget_blocks()).try_for_each(|t| self.fill_block(walk, t, table, stop))
    }

    /// Fill the budgets of the block at `t`. The blocks before it must be filled.
    fn fill_block(
        &self,
        walk: Walk,
        t: usize,
        table: &mut Values,
        stop: &AtomicFlag,
    ) -> Result<(), ReachError> {
        if stop.is_set() {
            return Err(ReachError::Interrupted);
        }
        let (ordered, others) = self.order.split_at(self.ordered);
        for &row in ordered {
            raise(row, &self.rows[row], walk, t, table);
        }
        // The first round of the other rows needs all moves. Later rounds need only the moves
        // that read this block. The values only increase and are at most `u16::MAX`, so there
        // is a round that changes nothing.
        let mut changed = false;
        for &row in others {
            changed |= raise(row, &self.rows[row], walk, t, table);
        }
        while changed {
            if stop.is_set() {
                return Err(ReachError::Interrupted);
            }
            changed = false;
            for &row in others {
                changed |= raise(row, near(&self.rows[row]), walk, t, table);
            }
        }
        Ok(())
    }
}

/// Raise the values of `row` in the block at `t` to the best value of `moves`. Return whether a
/// value changed.
fn raise(row: usize, moves: &[Move], walk: Walk, t: usize, table: &mut Values) -> bool {
    let at = table.position(row, t);
    let old = table.block(at);
    let new = moves.iter().fold(old, |best, &m| {
        let need = walk.need(m);
        if need >= t + W {
            return best;
        }
        let from = table.position(m.child.0, t) - usize::from(m.delay);
        let mut after = table.block(from).saturating_add(u16x8::splat(m.gain));
        if need > t {
            let mut valid = after.to_array();
            valid[..need - t].fill(0);
            after = u16x8::new(valid);
        }
        best.max(after)
    });
    table.values[at..at + W].copy_from_slice(&new.to_array());
    new != old
}

/// A value for each budget of each merged row. Each row begins with an unused block, so that a
/// read from up to `W - 1` places before budget 0 stays inside the row.
///
/// Keeping `stride` with the values makes formal verification easier, because every position
/// depends on it.
struct Values {
    stride: usize,
    values: Vec<u16>,
}

impl Values {
    fn new(rows: usize, h: usize, byte_limit: usize) -> Result<Self, ReachError> {
        let stride = (h / W + 2).checked_mul(W).ok_or(ReachError::TooLarge)?;
        let len = (rows.checked_mul(stride))
            .filter(|&len| len <= byte_limit / size_of::<u16>())
            .ok_or(ReachError::TooLarge)?;
        let values = try_zeroed_vec(len).map_err(|()| ReachError::OutOfMemory)?;
        Ok(Self { stride, values })
    }

    /// The first budget of each block.
    fn budget_blocks(&self) -> impl Iterator<Item = usize> + use<> {
        (0..self.stride - W).step_by(W)
    }

    fn position(&self, row: usize, t: usize) -> usize {
        row * self.stride + W + t
    }

    fn block(&self, at: usize) -> u16x8 {
        let block = self.values[at..].first_chunk();
        u16x8::new(*block.expect("a position is at least `W` before the end"))
    }

    /// The values of each row from budget 0.
    fn rows(&self) -> impl Iterator<Item = &[u16]> {
        self.values.chunks_exact(self.stride).map(|row| &row[W..])
    }
}

/// An upper limit on the gain of a walk. `u16::MAX` means that there is no limit.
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

    fn covers(self, target: usize) -> bool {
        self.within(target) == target
    }
}

/// The most gain with each budget up to the budget of the root.
#[derive(Debug)]
pub struct Reach {
    from_root: Vec<Most>,
    from_any: Vec<Most>,
    /// The most gain of a walk from the root. The last value of `from_root` can be higher, because
    /// `Walk::ToState` ignores `Move::start`.
    of_whole_walk: Most,
}

impl Reach {
    /// `h` is the budget of the root.
    pub fn new(
        merged: &Merged,
        h: usize,
        byte_limit: usize,
        stop: &AtomicFlag,
    ) -> Result<Self, ReachError> {
        let mut table = Values::new(merged.rows.len(), h, byte_limit)?;
        merged.fill(Walk::ToState, &mut table, stop)?;
        let start = table.position(0, 0);
        let from_root = (table.values[start..=start + h].iter())
            .map(|&value| Most(value))
            .collect();
        table.values.fill(0);
        merged.fill(Walk::FromState, &mut table, stop)?;
        let of_whole_walk = Most(table.values[start + h]);
        let mut from_any = vec![0; h + 1];
        for row in table.rows() {
            for (most, &value) in from_any.iter_mut().zip(row) {
                *most = value.max(*most);
            }
        }
        Ok(Self {
            from_root,
            from_any: from_any.into_iter().map(Most).collect(),
            of_whole_walk,
        })
    }

    /// The columns of the layer with budget `t`. A state in this layer still needs at least
    /// `target` minus the most gain before it. It cannot finish if it needs more than the most gain
    /// that is still possible.
    fn strip(&self, t: usize, target: usize) -> Strip {
        let made = self.from_root[self.from_root.len() - 1 - t];
        Strip::covering(target - made.within(target), self.last_column(t, target))
    }

    /// The columns of each layer up to the budget of the root. The first column never decreases
    /// from one layer to the next.
    ///
    /// Return `None` if the limits show that no walk covers `target`. They can be too high, so a
    /// table can still show this for other graphs.
    pub fn strips(&self, target: usize) -> Option<Vec<Strip>> {
        if !self.of_whole_walk.covers(target) {
            return None;
        }
        let strips: Vec<_> = (0..self.from_any.len())
            .map(|t| self.strip(t, target))
            .collect();
        // `Rows::new` subtracts the first column of an earlier layer from that of a later one.
        // Otherwise the values of a table could be too low.
        assert!(strips.is_sorted_by_key(|strip| strip.lo()));
        Some(strips)
    }

    /// The last column of the layer with budget `t` before `strip` rounds it.
    pub fn last_column(&self, t: usize, target: usize) -> usize {
        self.from_any[t].within(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng, rngs::StdRng};

    fn a_move(child: usize, gain: u16, delay: u16, start: u16) -> Move {
        Move {
            child: NodeId(child),
            gain,
            delay,
            start,
        }
    }

    fn reach<G: Eq + Hash>(rows: &[Vec<Move>], group: impl Fn(usize) -> G, h: usize) -> Reach {
        let numbered = rows.iter().enumerate();
        let merged =
            Merged::new(numbered.map(|(row, m)| (NodeId(row), group(row), m.iter().copied())));
        Reach::new(&merged, h, usize::MAX, &AtomicFlag::new()).unwrap()
    }

    /// One budget and one row at a time. A move without a delay must lead to a later row.
    fn reference(rows: &[Vec<Move>], h: usize, walk: Walk) -> Vec<Vec<u16>> {
        let mut most = vec![vec![0u16; rows.len()]; h + 1];
        for t in 0..=h {
            for (i, moves) in rows.iter().enumerate().rev() {
                for m in moves {
                    let delay = m.delay;
                    let need = match walk {
                        Walk::ToState => delay,
                        Walk::FromState => delay.max(m.start),
                    };
                    if usize::from(need) <= t {
                        let after = most[t - usize::from(delay)][m.child.0];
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
                .map(|row| {
                    let random_move = |_| {
                        let (child, gain) = (rng.random_range(0..n), rng.random_range(0..=9));
                        let least = u16::from(child <= row);
                        let (delay, start) =
                            (rng.random_range(least..=20), rng.random_range(0..=30));
                        a_move(child, gain, delay, start)
                    };
                    (0..4).map(random_move).collect()
                })
                .collect();
            let from_root = reference(&rows, h, Walk::ToState);
            let from_root: Vec<_> = from_root.iter().map(|row| Most(row[0])).collect();
            let from_any = reference(&rows, h, Walk::FromState);
            let of_whole_walk = Most(from_any[h][0]);
            let from_any: Vec<_> = (from_any.iter())
                .map(|row| Most(*row.iter().max().unwrap()))
                .collect();

            let exact = reach(&rows, |row| row, h);
            assert_eq!(exact.from_root, from_root);
            assert_eq!(exact.from_any, from_any);
            assert_eq!(exact.of_whole_walk, of_whole_walk);
            let separate = Merged::new(
                rows.iter()
                    .enumerate()
                    .map(|(i, m)| (NodeId(i), i, m.iter().copied())),
            );
            let most = usize::from(of_whole_walk.0);
            for (target, expected) in [(0, true), (most, true), (most + 1, false)] {
                let reaches = separate.reaches(target, h, usize::MAX, &AtomicFlag::new());
                assert_eq!(reaches, Ok(expected), "{target} of {most}");
            }

            let groups: Vec<_> = (0..n).map(|_| rng.random_range(0..3)).collect();
            let merged = reach(&rows, |row| groups[row], h);
            assert!(merged.from_root.iter().zip(from_root).all(|(&a, b)| a >= b));
            assert!(merged.from_any.iter().zip(from_any).all(|(&a, b)| a >= b));
            assert!(merged.of_whole_walk >= of_whole_walk);
        }
    }

    #[test]
    fn a_strip_covers_the_columns_between_the_two_limits() {
        let reach = Reach {
            from_root: [0, 8, 24, 40].map(Most).to_vec(),
            from_any: [0, 40, 48, 72].map(Most).to_vec(),
            of_whole_walk: Most(72),
        };
        let strips = [0, 1, 2, 3].map(|t| {
            let strip = reach.strip(t, 50);
            strip.lo()..strip.lo() + strip.width()
        });
        // The first columns are 10, 26 to 40, 42 to 48 and 50.
        assert_eq!(strips, [8..16, 24..48, 40..56, 48..56]);
    }

    #[test]
    fn the_largest_budget_is_too_large() {
        let rows = [(NodeId(0), (), [a_move(0, 1, 1, 1)].into_iter())];
        let merged = Merged::new(rows.into_iter());
        let reaches = |h| merged.reaches(1, h, 64, &AtomicFlag::new());
        assert_eq!(reaches(1), Ok(true));
        assert_eq!(reaches(usize::MAX), Err(ReachError::TooLarge));
    }

    #[test]
    fn a_move_before_a_state_can_need_more_budget_than_the_walk_used() {
        let reach = reach(&[vec![a_move(0, 50, 2, 10)]], |row| row, 10);
        assert_eq!(reach.from_root[..5], [0, 0, 50, 50, 100].map(Most));
        assert_eq!(reach.from_any[9..], [0, 50].map(Most));
        assert_eq!(reach.of_whole_walk, Most(50));
        // One move uses 2 of the 10 units and covers 50 of the 70 columns.
        assert!(reach.strip(8, 70).contains(20));
    }

    #[test]
    fn a_loop_without_a_delay_that_covers_columns_has_no_limit() {
        let reach = reach(&[vec![a_move(0, 9000, 0, 0)]], |row| row, 4);
        assert_eq!(reach.of_whole_walk, Most(u16::MAX));
    }

    #[test]
    fn a_saturated_limit_keeps_every_column() {
        let strip = reach(&[vec![a_move(0, 40_000, 1, 1)]], |row| row, 4).strip(2, 70_000);
        assert!(strip.contains(0) && strip.contains(70_000));
    }
}
