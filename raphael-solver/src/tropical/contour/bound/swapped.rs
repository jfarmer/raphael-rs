//! Experiment: the least budget that reaches a progress and a quality, at several prices.
use super::{
    model::{Budget, Edge, Price},
    repairs::most_repair_cp,
    schedule::Graph,
};
use crate::tropical::contour::{Label, policy};
use crate::tropical::graph::{LossLevel, NodeId, WorstCase};
use crate::tropical::layer::PendingLabel;
use crate::tropical::repair::{Repair, whole_repairs};
use raphael_sim::*;
use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const PRICES: [i32; 3] = [policy::REPAIR_PRICES[0], 8, policy::REPAIR_PRICES[1]];
const P: usize = PRICES.len();
const NEVER: u16 = u16::MAX;

struct Arc {
    row: u32,
    progress: u16,
    quality: u16,
    cost: [u16; P],
}

struct Row {
    /// The moves that add progress, then the others.
    single: [Vec<Arc>; 2],
    either: [Vec<[Arc; 2]>; 2],
    /// The least budget to act.
    live: [u16; P],
    /// Added to the budget, so that no cost is negative.
    credit: i32,
}

pub(super) struct Swapped {
    graph: Graph,
    row_of: Vec<Option<u32>>,
    rows: Vec<Row>,
    budgets: [Budget; P],
    repairs: Vec<Repair>,
    values: Vec<u16>,
    /// The quality of one column.
    unit: u32,
    /// The columns of a strip.
    strip: usize,
}

/// Lower `best` to the budget of an arc.
#[inline]
fn relax(best: &mut [u16], child: &[u16], shift: usize, cost: u16) {
    let shift = shift.min(best.len());
    let (reached, rest) = best.split_at_mut(shift);
    let first = child[0].saturating_add(cost);
    for b in reached {
        *b = (*b).min(first);
    }
    for (b, c) in rest.iter_mut().zip(child) {
        *b = (*b).min(c.saturating_add(cost));
    }
}

/// `relax` for a finished craft, which needs no more budget.
fn finish(best: &mut [u16], quality: usize, cost: u16) {
    for b in best.iter_mut().take(quality + 1) {
        *b = (*b).min(cost);
    }
}

impl Swapped {
    pub(super) fn build(
        graph: Graph,
        live: &[bool],
        budget: Budget,
        most: u32,
        columns: usize,
    ) -> Self {
        let sim = graph.nodes.settings.simulator_settings;
        let (grid, relaxation) = (budget.grid, graph.nodes.relaxation);
        let budgets = PRICES.map(|e| Budget::new(&sim, grid, relaxation, Price::WholeRepairs(e)));
        let unit = most.div_ceil(columns as u32).max(1);
        let strip = most.div_ceil(unit) as usize + 1;
        let credit = |i: usize| {
            let e = graph.nodes.by_id()[i].effects;
            budgets[0].cp_units(i32::from(TricksOfTheTrade::CP_RESTORE))
                * (i32::from(e.heart_and_soul_available()) + i32::from(e.heart_and_soul_active()))
        };
        let order = Self::order(&graph, live, budget);
        let mut row_of = vec![None; live.len()];
        for (row, &i) in order.iter().enumerate() {
            row_of[i] = Some(row as u32);
        }
        let arc = |i: usize, e: &Edge| {
            let NodeId(child) = e.child;
            Some(Arc {
                row: row_of[child]?,
                progress: budget.demand(e.progress) as u16,
                quality: (e.quality as u32).div_ceil(unit).min(strip as u32) as u16,
                cost: budgets.map(|b| {
                    u16::try_from(b.raw_cost(e.cp, e.dur) + credit(i) - credit(child)).unwrap()
                }),
            })
        };
        let rows: Vec<_> = (order.iter())
            .map(|&i| {
                let mut row = Row {
                    single: [vec![], vec![]],
                    either: [vec![], vec![]],
                    live: budgets.map(|b| (b.raw_cost(0, 2) + credit(i)) as u16),
                    credit: credit(i),
                };
                for e in &graph.edges[i].single {
                    if let Some(a) = arc(i, e) {
                        row.single[usize::from(a.progress == 0)].push(a);
                    }
                }
                for [a, b] in &graph.edges[i].either {
                    if let (Some(a), Some(b)) = (arc(i, a), arc(i, b)) {
                        row.either[usize::from(a.progress == 0)].push([a, b]);
                    }
                }
                row
            })
            .collect();
        let target = budget.demand(i32::from(sim.max_progress)) as usize;
        let mut this = Self {
            row_of,
            budgets,
            repairs: whole_repairs(&sim, most_repair_cp(&sim)),
            values: vec![NEVER; (target + 1) * rows.len() * P * strip],
            graph,
            rows,
            unit,
            strip,
        };
        this.fill(target);
        this
    }

    /// The live nodes, children first along the moves that add no progress.
    fn order(graph: &Graph, live: &[bool], budget: Budget) -> Vec<usize> {
        let mut seen = vec![false; live.len()];
        let mut order = Vec::new();
        for start in 0..live.len() {
            if seen[start] || !live[start] {
                continue;
            }
            seen[start] = true;
            let mut stack = vec![(start, false)];
            while let Some((i, done)) = stack.pop() {
                if done {
                    order.push(i);
                    continue;
                }
                stack.push((i, true));
                for e in graph.edges[i].iter() {
                    let NodeId(child) = e.child;
                    if budget.demand(e.progress) == 0 && live[child] && !seen[child] {
                        seen[child] = true;
                        stack.push((child, false));
                    }
                }
            }
        }
        order
    }

    fn fill(&mut self, target: usize) {
        let start = std::time::Instant::now();
        let Self {
            rows,
            strip,
            values,
            ..
        } = self;
        let (rows, strip) = (&*rows, *strip);
        let level = rows.len() * P * strip;
        let gains = rows.iter().flat_map(|row| {
            let either = row.either[0].iter().flatten();
            row.single[0]
                .iter()
                .chain(either)
                .map(|a| usize::from(a.progress))
        });
        let together = gains.min().unwrap_or(1);
        let (updates, visits) = (AtomicU64::new(0), AtomicU64::new(0));
        let mut p = 1;
        while p <= target {
            let (before, after) = values.split_at_mut(p * level);
            let before = &*before;
            (after.par_chunks_mut(level).take(together).enumerate()).for_each(|(k, cells)| {
                let (u, v) = fill_level(rows, strip, before, cells, p + k);
                updates.fetch_add(u, Ordering::Relaxed);
                visits.fetch_add(v, Ordering::Relaxed);
            });
            p += together;
        }
        let used = values.par_iter().filter(|&&v| v != NEVER).count();
        log::info!(
            "beam swapped table: {} rows, {target} progress, {strip} quality, {P} prices, {} MiB, {together} together, {:.0} M updates, {:.2} visits of a row, {:.2} finite, {:.2} s",
            rows.len(),
            values.len() >> 19,
            updates.into_inner() as f64 * (strip * P) as f64 / 1e6,
            visits.into_inner() as f64 / (rows.len() * target) as f64,
            used as f64 / values.len() as f64,
            start.elapsed().as_secs_f64(),
        );
    }

    /// Whether a label may still gain enough for a total quality of `min_upper`.
    pub(super) fn may_reach(&self, label: &Label, min_upper: i32) -> bool {
        let s = label.state();
        let nodes = &self.graph.nodes;
        let effects = s.effects;
        let progress = i32::from(nodes.settings.max_progress())
            - i32::from(s.progress)
            - i32::from(nodes.muscle_memory(effects));
        let p = self.budgets[0].demand(progress) as usize;
        if p == 0 {
            return true;
        }
        let heart = effects.heart_and_soul_available() || effects.heart_and_soul_active();
        let most = i32::from(s.cp) + if heart { 20 } else { 0 };
        let sets = &self.repairs[..self.repairs.partition_point(|set| set.cp <= most)];
        let levels = nodes.find_levels(effects);
        let budgets = self.budgets.map(|b| {
            b.scaled(
                i32::from(s.cp),
                i32::from(s.durability),
                b.account(effects, 0),
            )
        });
        let possible = |case: WorstCase| {
            let Some(NodeId(i)) = levels[case.loss().index()] else {
                return true;
            };
            let Some(row) = self.row_of[i] else {
                return true;
            };
            let need = min_upper - case.earned(s.quality) as i32;
            let q = (need.max(0) as u32).div_ceil(self.unit) as usize;
            if q >= self.strip {
                return false;
            }
            let credit = self.rows[row as usize].credit;
            let first = (p * self.rows.len() + row as usize) * P * self.strip + q;
            let least: [u16; P] = std::array::from_fn(|w| self.values[first + w * self.strip]);
            sets.iter().any(|&set| {
                (0..P).all(|w| {
                    least[w] != NEVER
                        && budgets[w] + credit + self.budgets[w].gain(set) >= i32::from(least[w])
                })
            })
        };
        const { assert!(LossLevel::COUNT > 0) };
        WorstCase::split(s.unreliable_quality, nodes.loss_samples).least(possible)
    }
}

/// Return the arcs that were applied, for one price, and the visits of rows.
fn fill_level(
    rows: &[Row],
    strip: usize,
    before: &[u16],
    cells: &mut [u16],
    p: usize,
) -> (u64, u64) {
    let size = P * strip;
    let level = rows.len() * size;
    let (mut updates, mut visits) = (0, 0);
    let (mut one, mut two) = (vec![0; strip], vec![0; strip]);
    // The moves that add progress read finished columns.
    for (row, cells) in rows.iter().zip(cells.chunks_mut(size)) {
        for (w, best) in cells.chunks_mut(strip).enumerate() {
            let apply = |best: &mut [u16], a: &Arc| match p
                .checked_sub(a.progress.into())
                .filter(|&p| p > 0)
            {
                Some(p) => {
                    let at = p * level + a.row as usize * size + w * strip;
                    relax(best, &before[at..at + strip], a.quality.into(), a.cost[w]);
                }
                None => finish(best, a.quality.into(), a.cost[w]),
            };
            for a in &row.single[0] {
                apply(best, a);
            }
            for [a, b] in &row.either[0] {
                one.fill(NEVER);
                two.fill(NEVER);
                apply(&mut one, a);
                apply(&mut two, b);
                for ((best, a), b) in best.iter_mut().zip(&one).zip(&two) {
                    *best = (*best).min(*a.max(b));
                }
            }
            best.iter_mut().for_each(|b| *b = (*b).max(row.live[w]));
        }
        updates += (row.single[0].len() + 2 * row.either[0].len()) as u64;
    }
    // The other moves stay in this column. Repeat the rows with a changed child.
    let mut changed_at = vec![1_u32; rows.len()];
    let mut visited_at = vec![0_u32; rows.len()];
    let mut clock = 1;
    let mut next = vec![0; size];
    loop {
        let mut settled = true;
        for (r, row) in rows.iter().enumerate() {
            let either = row.either[1].iter().flatten();
            let mut children = row.single[1].iter().chain(either);
            if !children.any(|a| changed_at[a.row as usize] > visited_at[r]) {
                continue;
            }
            clock += 1;
            visited_at[r] = clock;
            visits += 1;
            updates += (row.single[1].len() + 2 * row.either[1].len()) as u64;
            next.copy_from_slice(&cells[r * size..][..size]);
            for (w, best) in next.chunks_mut(strip).enumerate() {
                let child = |a: &Arc| &cells[a.row as usize * size + w * strip..][..strip];
                for a in &row.single[1] {
                    relax(best, child(a), a.quality.into(), a.cost[w]);
                }
                for [a, b] in &row.either[1] {
                    one.fill(NEVER);
                    two.fill(NEVER);
                    relax(&mut one, child(a), a.quality.into(), a.cost[w]);
                    relax(&mut two, child(b), b.quality.into(), b.cost[w]);
                    for ((best, a), b) in best.iter_mut().zip(&one).zip(&two) {
                        *best = (*best).min(*a.max(b));
                    }
                }
                best.iter_mut().for_each(|b| *b = (*b).max(row.live[w]));
            }
            let old = &mut cells[r * size..][..size];
            if *old != *next {
                old.copy_from_slice(&next);
                clock += 1;
                changed_at[r] = clock;
                settled = false;
            }
        }
        if settled {
            return (updates, visits);
        }
    }
}
