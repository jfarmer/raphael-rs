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
    reads: std::sync::Mutex<Vec<Read>>,
}

/// A state that was compared with the table.
#[derive(Clone, Copy)]
struct Read {
    row: u32,
    progress: u16,
    quality: u16,
    /// The most budget with any set of repairs.
    budget: [u16; P],
    excluded: bool,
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
        // The columns can be a share of the base quality, in percent, because most gains are multiples
        // of a small share of it.
        let share = super::repairs::setting("SHARE", option_env!("SHARE"), 0) as u32;
        let unit = if share > 0 {
            (u32::from(sim.base_quality) * share).div_ceil(100)
        } else {
            most.div_ceil(columns as u32).max(1)
        };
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
        let credit_of_root = credit(0);
        // Muscle Memory is paid by each state, so no state needs more.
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
            reads: std::sync::Mutex::default(),
        };
        let start = SimulationState::new(&sim);
        let sets = &this.repairs;
        let budget = budgets.map(|b| {
            let own: i32 = b.scaled::<i32>(
                start.cp.into(),
                start.durability.into(),
                b.account(start.effects, 0),
            );
            own + credit_of_root + sets.iter().map(|&set| b.gain(set)).max().unwrap()
        });
        let root = this.row_of[0].unwrap() as usize;
        this.fill(target, root, budget);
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

    fn fill(&mut self, target: usize, root: usize, budget: [i32; P]) {
        let start = std::time::Instant::now();
        let Self {
            rows,
            strip,
            values,
            ..
        } = self;
        let (rows, strip) = (&*rows, *strip);
        let n = rows.len();
        let level = n * P * strip;
        let mut parents = vec![Vec::new(); n];
        for (r, row) in rows.iter().enumerate() {
            for a in row.single[1].iter().chain(row.either[1].iter().flatten()) {
                parents[a.row as usize].push((r as u32, a.quality));
            }
        }
        let most = most_budget(rows, root, budget, target);
        let prepared = start.elapsed().as_secs_f64();
        let gains = rows.iter().flat_map(|row| {
            let either = row.either[0].iter().flatten();
            row.single[0]
                .iter()
                .chain(either)
                .map(|a| usize::from(a.progress))
        });
        let together = gains.min().unwrap_or(1);
        let mut lens = vec![[0_u16; P]; (target + 1) * n];
        let (updates, visits) = (AtomicU64::new(0), AtomicU64::new(0));
        let mut p = 1;
        while p <= target {
            let (before, after) = values.split_at_mut(p * level);
            let (lens_before, lens_after) = lens.split_at_mut(p * n);
            let before = (&*before, &*lens_before);
            (after
                .par_chunks_mut(level)
                .zip(lens_after.par_chunks_mut(n))
                .take(together)
                .enumerate())
            .for_each(|(k, (cells, lens))| {
                let p = p + k;
                let most = &most[p * n..][..n];
                let (u, v) = fill_level(rows, &parents, strip, before, cells, lens, most, p);
                updates.fetch_add(u, Ordering::Relaxed);
                visits.fetch_add(v, Ordering::Relaxed);
            });
            p += together;
        }
        let used: usize = lens.iter().flatten().map(|&len| usize::from(len)).sum();
        log::info!(
            "beam swapped table: {n} rows, {target} progress, {strip} quality, {P} prices, {} MiB, {together} together, {:.0} M updates, {:.2} visits, {:.3} of the cells used, {prepared:.2} s to prepare, {:.2} s",
            values.len() >> 19,
            updates.into_inner() as f64 / 1e6,
            visits.into_inner() as f64 / (n * target * P) as f64,
            used as f64 / values.len() as f64,
            start.elapsed().as_secs_f64(),
        );
    }

    /// Log how many cells the reads need.
    pub(super) fn spread(&self) {
        let reads = self.reads.lock().unwrap();
        let excluded = reads.iter().filter(|read| read.excluded).count();
        let n = self.rows.len();
        let cells = (self.values.len() - n * P * self.strip) as f64;
        log::info!(
            "beam spread: {} reads, {excluded} excluded, {:.0} M cells",
            reads.len(),
            cells / 1e6
        );
        let arcs = self.rows.iter().map(|row| {
            let singles = row.single.iter().map(Vec::len).sum::<usize>();
            singles + 2 * row.either.iter().map(Vec::len).sum::<usize>()
        });
        let levels = self.values.len() / (n * P * self.strip) - 1;
        let once = arcs.sum::<usize>() * levels * self.strip * P;
        log::info!(
            "beam spread: one full pass is {:.0} M updates",
            once as f64 / 1e6
        );
        for only_excluded in [false, true] {
            for start in [true, false] {
                let parts: Vec<_> = (0..P)
                    .into_par_iter()
                    .map(|w| self.spread_of(&reads, only_excluded, start, w))
                    .collect();
                let share: Vec<_> = (parts.iter())
                    .map(|part| (part[0] as f64 / cells * P as f64 * 1000.0).round() / 1000.0)
                    .collect();
                let sum = |i: usize, planes: &[usize]| {
                    planes.iter().map(|&w| parts[w][i]).sum::<u64>() as f64 / 1e6
                };
                log::info!(
                    "beam spread: excluded only {only_excluded}, start values {start}: share of the cells {share:?}, {:.0} M updates for 6 and 10, {:.0} M for 8, {:.0} k strips of {:.0} k",
                    sum(1, &[0, 2]),
                    sum(1, &[1]),
                    sum(2, &[0, 2]) * 1e3,
                    cells / self.strip as f64 / 1e3 * 2.0 / P as f64,
                );
            }
        }
    }

    /// The touched cells, their updates and the touched strips at one price.
    fn spread_of(&self, reads: &[Read], only_excluded: bool, start: bool, w: usize) -> [u64; 3] {
        let (n, strip) = (self.rows.len(), self.strip);
        let levels = self.values.len() / (n * P * strip);
        let mut budget = vec![0_u16; levels * n * strip];
        for read in reads.iter().filter(|read| read.excluded || !only_excluded) {
            let at = (usize::from(read.progress) * n + read.row as usize) * strip;
            let cell = &mut budget[at + usize::from(read.quality)];
            *cell = (*cell).max(read.budget[w]);
        }
        // A move costs at least `ratio / 8` of its cost at the price 8/8.
        let ratio = PRICES[w].min(8) as u32;
        let slack = |v: u16| {
            if v == NEVER {
                NEVER
            } else {
                (u32::from(v) * ratio / 8).saturating_sub(1) as u16
            }
        };
        let mut least = vec![0_u16; strip];
        let mut sent = vec![0_u16; strip];
        let mut result = [0; 3];
        for p in (1..levels).rev() {
            let mut queued: Vec<bool> = (0..n)
                .map(|r| {
                    budget[(p * n + r) * strip..][..strip]
                        .iter()
                        .any(|&b| b > 0)
                })
                .collect();
            // Parents come after their children in the order of the rows.
            let mut settled = false;
            while !settled {
                settled = true;
                for r in (0..n).rev() {
                    if !std::mem::take(&mut queued[r]) {
                        continue;
                    }
                    let at = (p * n + r) * strip;
                    let row = &self.rows[r];
                    self.least(p, r, w, start, &slack, &mut least);
                    for ((sent, &b), &l) in sent.iter_mut().zip(&budget[at..]).zip(&least) {
                        *sent = if b >= l { b } else { 0 };
                    }
                    if sent.iter().all(|&b| b == 0) {
                        continue;
                    }
                    let inside = row.single[1].iter().chain(row.either[1].iter().flatten());
                    for a in inside {
                        let to = (p * n + a.row as usize) * strip;
                        if send(&sent, &mut budget[to..to + strip], a, w) {
                            queued[a.row as usize] = true;
                            settled = false;
                        }
                    }
                }
            }
            for (r, row) in self.rows.iter().enumerate() {
                let at = (p * n + r) * strip;
                self.least(p, r, w, start, &slack, &mut least);
                let mut touched = 0;
                for ((sent, &b), &l) in sent.iter_mut().zip(&budget[at..]).zip(&least) {
                    *sent = if b > 0 && b >= l { b } else { 0 };
                    touched += u64::from(*sent > 0);
                }
                if touched == 0 {
                    continue;
                }
                let arcs = |i: usize| (row.single[i].len() + 2 * row.either[i].len()) as u64;
                result[0] += touched;
                result[1] += touched * (arcs(0) + arcs(1));
                result[2] += 1;
                for a in row.single[0].iter().chain(row.either[0].iter().flatten()) {
                    if let Some(q) = p.checked_sub(a.progress.into()).filter(|&q| q > 0) {
                        let to = (q * n + a.row as usize) * strip;
                        send(&sent, &mut budget[to..to + strip], a, w);
                    }
                }
            }
        }
        result
    }

    /// The values that a strip starts with, or its final ones.
    fn least(
        &self,
        p: usize,
        r: usize,
        w: usize,
        start: bool,
        slack: &impl Fn(u16) -> u16,
        out: &mut [u16],
    ) {
        let plane = if start { 1 } else { w };
        let at = ((p * self.rows.len() + r) * P + plane) * self.strip;
        for (out, &v) in out.iter_mut().zip(&self.values[at..]) {
            *out = if start { slack(v) } else { v };
        }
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
            let excluded = !sets.iter().any(|&set| {
                (0..P).all(|w| {
                    least[w] != NEVER
                        && budgets[w] + credit + self.budgets[w].gain(set) >= i32::from(least[w])
                })
            });
            let budget = std::array::from_fn(|w| {
                let gain = sets
                    .iter()
                    .map(|&set| self.budgets[w].gain(set))
                    .max()
                    .unwrap();
                (budgets[w] + credit + gain).max(0) as u16
            });
            self.reads.lock().unwrap().push(Read {
                row,
                progress: p as u16,
                quality: q as u16,
                budget,
                excluded,
            });
            !excluded
        };
        const { assert!(LossLevel::COUNT > 0) };
        WorstCase::split(s.unreliable_quality, nodes.loss_samples).least(possible)
    }
}

/// Give the child of an arc the budgets that are left. Return whether one of them rises.
fn send(from: &[u16], to: &mut [u16], a: &Arc, w: usize) -> bool {
    let shift = usize::from(a.quality).min(from.len() - 1);
    let mut risen = 0;
    for (to, from) in to.iter_mut().zip(&from[shift..]) {
        let left = from.saturating_sub(a.cost[w]);
        risen |= left & u16::from(left > *to).wrapping_neg();
        *to = (*to).max(left);
    }
    // Less need than the gain leaves none.
    let left = from[..shift]
        .iter()
        .max()
        .map_or(0, |b| b.saturating_sub(a.cost[w]));
    risen |= left & u16::from(left > to[0]).wrapping_neg();
    to[0] = to[0].max(left);
    risen > 0
}

/// The largest budget with which a state can arrive at each row, for each progress that it can still
/// need (or more) and each price. It is negative if no state arrives.
fn most_budget(rows: &[Row], root: usize, budget: [i32; P], target: usize) -> Vec<[i32; P]> {
    let n = rows.len();
    let mut most = vec![[-1; P]; (target + 1) * n];
    most[target * n + root] = budget;
    for p in (0..=target).rev() {
        let mut pending: Vec<usize> = (0..n).rev().filter(|r| most[p * n + r][0] >= 0).collect();
        let mut queued = vec![false; n];
        pending.iter().for_each(|&r| queued[r] = true);
        while let Some(r) = pending.pop() {
            queued[r] = false;
            let from = most[p * n + r];
            let row = &rows[r];
            for a in row
                .single
                .iter()
                .flatten()
                .chain(row.either.iter().flatten().flatten())
            {
                let q = p.saturating_sub(a.progress.into());
                let child = a.row as usize;
                let mut better = false;
                for w in 0..P {
                    let left = from[w] - i32::from(a.cost[w]);
                    // The child does not have to be able to act.
                    if from[w] >= i32::from(row.live[w]) && left > most[q * n + child][w] {
                        most[q * n + child][w] = left;
                        better = true;
                    }
                }
                if better && q == p && !queued[child] {
                    queued[child] = true;
                    pending.push(child);
                }
            }
        }
    }
    for i in n..most.len() {
        for w in 0..P {
            most[i][w] = most[i][w].max(most[i - n][w]);
        }
    }
    most
}

/// Apply an arc to the columns from `low` on, for a child whose first `len` columns are not `NEVER`.
/// Return the number of columns.
#[inline]
fn relax_from(
    best: &mut [u16],
    child: &[u16],
    shift: usize,
    cost: u16,
    low: usize,
    len: usize,
) -> usize {
    if len == 0 {
        return 0;
    }
    let shift = shift.min(best.len());
    let end = (shift + len).min(best.len());
    if low < shift {
        let first = child[0].saturating_add(cost);
        for b in &mut best[low..shift] {
            *b = (*b).min(first);
        }
    }
    let start = low.max(shift);
    if start < end {
        for (b, c) in best[start..end]
            .iter_mut()
            .zip(&child[start - shift..end - shift])
        {
            *b = (*b).min(c.saturating_add(cost));
        }
    }
    end.saturating_sub(low)
}

/// Return the updated cells and the visits of rows.
fn fill_level(
    rows: &[Row],
    parents: &[Vec<(u32, u16)>],
    strip: usize,
    before: (&[u16], &[[u16; P]]),
    cells: &mut [u16],
    lens: &mut [[u16; P]],
    most: &[[i32; P]],
    p: usize,
) -> (u64, u64) {
    let size = P * strip;
    let level = rows.len() * size;
    let (mut updates, mut visits) = (0, 0);
    let (mut one, mut two) = (vec![NEVER; strip], vec![NEVER; strip]);
    // Raise the budgets to the least one to act, drop those that no state has, and return the length.
    let close = |best: &mut [u16], live: u16, most: i32| {
        let mut len = 0;
        for b in best.iter_mut() {
            *b = (*b).max(live);
            len += u16::from(i32::from(*b) <= most);
        }
        best[len.into()..].fill(NEVER);
        len
    };
    let merge = |best: &mut [u16], one: &mut [u16], two: &mut [u16], low: usize| {
        for ((best, a), b) in best[low..]
            .iter_mut()
            .zip(&mut one[low..])
            .zip(&mut two[low..])
        {
            *best = (*best).min(*(&*a).max(&*b));
            (*a, *b) = (NEVER, NEVER);
        }
    };
    for (r, row) in rows.iter().enumerate() {
        for w in 0..P {
            if most[r][w] < i32::from(row.live[w]) {
                continue;
            }
            let best = &mut cells[r * size + w * strip..][..strip];
            let mut apply = |best: &mut [u16], a: &Arc| match p
                .checked_sub(a.progress.into())
                .filter(|&p| p > 0)
            {
                Some(p) => {
                    let at = p * level + a.row as usize * size + w * strip;
                    let len = before.1[p * rows.len() + a.row as usize][w];
                    updates += relax_from(
                        best,
                        &before.0[at..at + strip],
                        a.quality.into(),
                        a.cost[w],
                        0,
                        len.into(),
                    );
                }
                None => finish(best, a.quality.into(), a.cost[w]),
            };
            for a in &row.single[0] {
                apply(best, a);
            }
            for [a, b] in &row.either[0] {
                apply(&mut one, a);
                apply(&mut two, b);
                merge(best, &mut one, &mut two, 0);
            }
            lens[r][w] = close(best, row.live[w], most[r][w]);
        }
    }
    // The other moves stay in this column. Repeat the rows with a changed child, from the first
    // column that can change.
    const CLEAN: u16 = u16::MAX;
    let mut from = vec![[CLEAN; P]; rows.len()];
    let tell = |from: &mut Vec<[u16; P]>, r: usize, w: usize, low: usize| {
        for &(parent, quality) in &parents[r] {
            let first = if low == 0 {
                0
            } else {
                low + usize::from(quality)
            };
            if first < strip {
                let from = &mut from[parent as usize][w];
                *from = (*from).min(first as u16);
            }
        }
    };
    for r in 0..rows.len() {
        for w in 0..P {
            if lens[r][w] > 0 {
                tell(&mut from, r, w, 0);
            }
        }
    }
    let mut next = vec![0; strip];
    loop {
        let mut settled = true;
        for (r, row) in rows.iter().enumerate() {
            for w in 0..P {
                let low = usize::from(std::mem::replace(&mut from[r][w], CLEAN));
                if low >= strip || most[r][w] < i32::from(row.live[w]) {
                    continue;
                }
                visits += 1;
                let at = r * size + w * strip;
                next.copy_from_slice(&cells[at..at + strip]);
                let mut apply = |best: &mut [u16], a: &Arc| {
                    let child = a.row as usize;
                    let cells = &cells[child * size + w * strip..][..strip];
                    updates += relax_from(
                        best,
                        cells,
                        a.quality.into(),
                        a.cost[w],
                        low,
                        lens[child][w].into(),
                    );
                };
                for a in &row.single[1] {
                    apply(&mut next, a);
                }
                for [a, b] in &row.either[1] {
                    apply(&mut one, a);
                    apply(&mut two, b);
                    merge(&mut next, &mut one, &mut two, low);
                }
                let len = close(&mut next, row.live[w], most[r][w]);
                let old = &mut cells[at..at + strip];
                let first = old.iter().zip(&next).position(|(a, b)| a != b);
                if let Some(first) = first {
                    old.copy_from_slice(&next);
                    lens[r][w] = len;
                    tell(&mut from, r, w, first);
                    settled = false;
                }
            }
        }
        if settled {
            return (updates as u64, visits);
        }
    }
}
