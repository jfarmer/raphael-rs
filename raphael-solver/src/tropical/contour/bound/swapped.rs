//! Experiment: the least budget that reaches a progress and a quality, at several prices.
//!
//! A strip holds the cells of a row with an equal sum of the progress and the quality that are
//! needed. Every move that gains something lowers the sum, so it reads only finished strips.
use super::{
    Bound,
    model::{Budget, Edge, Price},
    repairs::{most_repair_cp, setting},
    schedule::Graph,
};
use crate::AtomicFlag;
use crate::tropical::contour::{Label, policy};
use crate::tropical::graph::{LossLevel, NodeId, WorstCase};
use crate::tropical::layer::PendingLabel;
use crate::tropical::repair::{durability_units, whole_repairs};
use raphael_sim::*;
use rayon::prelude::*;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

const PRICES: [i32; 3] = [policy::REPAIR_PRICES[0], 8, policy::REPAIR_PRICES[1]];
const P: usize = PRICES.len();
const NEVER: u16 = u16::MAX;

#[derive(Clone, Copy)]
struct Arc {
    row: u32,
    progress: u16,
    quality: u16,
    cost: [u16; P],
}

impl Arc {
    fn gain(&self) -> usize {
        usize::from(self.progress) + usize::from(self.quality)
    }
}

#[derive(Default)]
struct Row {
    /// The moves whose outcomes all gain something.
    single: Vec<Arc>,
    either: Vec<[Arc; 2]>,
    /// The moves with an outcome that gains nothing.
    still: Vec<Arc>,
    still_either: Vec<[Arc; 2]>,
    /// The least budget to act.
    live: [u16; P],
    /// Added to the budget, so that no cost is negative.
    credit: i32,
}

impl Row {
    fn arcs(&self) -> impl Iterator<Item = &Arc> {
        let either = self.either.iter().chain(&self.still_either).flatten();
        self.single.iter().chain(&self.still).chain(either)
    }
}

/// The sizes of the table. `progress` and `quality` are the most columns that a state can need.
#[derive(Clone, Copy)]
struct Shape {
    rows: usize,
    progress: usize,
    quality: usize,
}

impl Shape {
    /// The needed progress of the cells of a strip. Both needs are at least 1.
    fn lanes(self, sum: usize) -> Range<usize> {
        sum.saturating_sub(self.quality).max(1)..self.progress.min(sum - 1) + 1
    }
}

pub(in crate::tropical::contour) struct Swapped {
    bound_rows: Vec<Option<u32>>,
    rows: Vec<Row>,
    budgets: [Budget; P],
    /// For each CP, what the sets of repairs that it can pay for add to the budgets.
    sets: Vec<Vec<[i32; P]>>,
    shape: Shape,
    /// The quality of one column.
    unit: u32,
    /// Where the strips of each sum start. The order is sum, price, row, needed progress.
    starts: Vec<usize>,
    values: Vec<u16>,
    /// The cells that need no quality, in the order price, row, needed progress.
    bare: Vec<u16>,
}

impl Swapped {
    /// Return `None` if the table would be too large.
    pub(in crate::tropical::contour) fn build(first: &Bound) -> Option<Self> {
        let schedule = first.table.schedule();
        let (sim, budget) = (first.nodes.settings.simulator_settings, schedule.budget);
        let relaxation = first.nodes.relaxation;
        let graph = Graph::compile(
            first.nodes.settings,
            &AtomicFlag::new(),
            relaxation,
            policy::GRAPH_LIMIT,
        )
        .ok()?;
        let live: Vec<_> = schedule.places.iter().map(Option::is_some).collect();
        let budgets =
            PRICES.map(|e| Budget::new(&sim, budget.grid, relaxation, Price::WholeRepairs(e)));
        let start = SimulationState::new(&sim);
        let most = first.upper(start)?.min(sim.max_quality.into()) + 1;
        // The columns are a share of the base quality, because most gains are multiples of a small
        // share of it.
        let share = setting("SHARE", option_env!("SHARE"), 50) as u32;
        let unit = (u32::from(sim.base_quality) * share).div_ceil(100);
        let order = order(&graph, &live, budget);
        let shape = Shape {
            rows: order.len(),
            // Muscle Memory is paid by each state, so no state needs more.
            progress: budget.demand(i32::from(sim.max_progress)) as usize,
            quality: most.div_ceil(unit) as usize,
        };
        let cells = shape.rows * P * shape.progress * shape.quality;
        if cells > 5 << 29 {
            log::info!("beam swapped table: too large, {} MiB", cells >> 19);
            return None;
        }
        let mut bound_rows = vec![None; live.len()];
        for (row, &i) in order.iter().enumerate() {
            bound_rows[i] = Some(row as u32);
        }
        let rows = compile(&graph, &order, &bound_rows, budget, budgets, unit, shape);
        let most_cp = most_repair_cp(&sim);
        let all = whole_repairs(&sim, most_cp);
        let sets = (0..=most_cp)
            .map(|cp| {
                let affordable = &all[..all.partition_point(|set| set.cp <= cp)];
                useful(affordable.iter().map(|&set| budgets.map(|b| b.gain(set))))
            })
            .collect::<Vec<_>>();
        let root = bound_rows[0]? as usize;
        let gains = &sets[(i32::from(start.cp) + heart_cp(start.effects)) as usize];
        let own: [u16; P] = std::array::from_fn(|w| {
            let b = budgets[w];
            let own: i32 = b.scaled(
                start.cp.into(),
                start.durability.into(),
                b.account(start.effects, 0),
            );
            let gain = gains.iter().map(|gain| gain[w]).max().unwrap();
            (own + rows[root].credit + gain).clamp(0, i32::from(NEVER) - 1) as u16
        });
        // No strip has a sum of 0 or 1.
        let mut starts = vec![0; 3];
        for sum in 2..shape.progress + shape.quality {
            starts.push(starts[sum] + strip_cells(shape, sum));
        }
        let mut this = Self {
            bound_rows,
            rows,
            budgets,
            sets,
            shape,
            unit,
            starts,
            values: vec![0; cells],
            bare: Vec::new(),
        };
        this.fill(root, own);
        Some(this)
    }

    pub(in crate::tropical::contour) fn bytes(&self) -> usize {
        size_of_val(&*self.values) + size_of_val(&*self.bare)
    }

    fn fill(&mut self, root: usize, own: [u16; P]) {
        let clock = std::time::Instant::now();
        let (rows, shape, starts) = (&*self.rows, self.shape, &*self.starts);
        let n = rows.len();
        let mut parents = vec![Vec::new(); n];
        for (r, row) in rows.iter().enumerate() {
            for a in row.still.iter().chain(row.still_either.iter().flatten()) {
                if a.gain() == 0 {
                    parents[a.row as usize].push(r as u32);
                }
            }
        }
        // The largest budget of a state in each cell, and the cells without quality.
        let edges: Vec<_> = (0..P)
            .into_par_iter()
            .map(|w| {
                let most = most_budget(rows, shape, root, own[w], w);
                let bare = bare_cells(rows, shape, &most, w);
                (by_row(&most, shape), by_row(&bare, shape))
            })
            .collect();
        let prepared = clock.elapsed().as_secs_f64();
        let gains = rows.iter().flat_map(Row::arcs).map(Arc::gain);
        let together = gains.filter(|&gain| gain > 0).min().unwrap_or(1);
        let last = shape.progress + shape.quality;
        // The lanes of each strip that are not `NEVER`.
        let mut used = vec![[0_u16; 2]; (last + 1) * P * n];
        let [updates, still_updates, visits] = [const { AtomicU64::new(0) }; 3];
        let mut sum = 2;
        while sum <= last {
            let batch = sum..(sum + together).min(last + 1);
            let (done, mut cells) = self.values.split_at_mut(starts[sum]);
            let (used_done, used_now) = used.split_at_mut(sum * P * n);
            let mut tasks = Vec::new();
            for (sum, used) in batch.clone().zip(used_now.chunks_mut(P * n)) {
                let (now, rest) = cells.split_at_mut(strip_cells(shape, sum));
                cells = rest;
                let size = now.len() / P;
                for (w, (now, used)) in now.chunks_mut(size).zip(used.chunks_mut(n)).enumerate() {
                    tasks.push((sum, w, now, used));
                }
            }
            tasks.into_par_iter().for_each(|(sum, w, now, used)| {
                let strips = Strips {
                    rows,
                    shape,
                    starts,
                    done,
                    used: used_done,
                    most: &edges[w].0,
                    bare: &edges[w].1,
                    w,
                    sum,
                };
                let first = strips.gains(now, used);
                let (still, visited) = strips.still(&parents, now, used);
                updates.fetch_add(first, Ordering::Relaxed);
                still_updates.fetch_add(still, Ordering::Relaxed);
                visits.fetch_add(visited, Ordering::Relaxed);
            });
            sum = batch.end;
        }
        let arcs = rows.iter().flat_map(Row::arcs).count();
        let pass = arcs * P * shape.progress * shape.quality;
        let used: usize = used.iter().map(|&[a, b]| usize::from(b - a)).sum();
        log::info!(
            "beam swapped table: {n} rows, {} progress, {} quality, {} MiB, {together} together, {:.0} M updates, of these {:.0} M without a gain, {:.2} passes, {:.2} visits, {:.3} of the cells used, {prepared:.2} s to prepare, {:.2} s",
            shape.progress,
            shape.quality,
            self.values.len() >> 19,
            (updates.load(Ordering::Relaxed) + still_updates.load(Ordering::Relaxed)) as f64 / 1e6,
            still_updates.load(Ordering::Relaxed) as f64 / 1e6,
            (updates.into_inner() + still_updates.into_inner()) as f64 / pass as f64,
            visits.into_inner() as f64 / (n * P * (last - 1)) as f64,
            used as f64 / self.values.len() as f64,
            clock.elapsed().as_secs_f64(),
        );
        self.bare = edges.into_iter().flat_map(|(_, bare)| bare).collect();
    }

    #[inline]
    fn least(&self, row: usize, p: usize, q: usize) -> [u16; P] {
        let n = self.shape.rows;
        if q == 0 {
            let columns = self.shape.progress + 1;
            return std::array::from_fn(|w| self.bare[(w * n + row) * columns + p]);
        }
        let lanes = self.shape.lanes(p + q);
        let first = self.starts[p + q] + row * lanes.len() + p - lanes.start;
        std::array::from_fn(|w| self.values[first + w * n * lanes.len()])
    }

    /// Drop the labels, which are sorted by their effects, that cannot gain enough for a total
    /// quality of `min_upper`.
    pub(in crate::tropical::contour) fn retain(
        &self,
        first: &Bound,
        labels: &mut Vec<Label>,
        min_upper: i32,
    ) {
        let kept: Vec<_> = (labels.par_chunks(1024))
            .flat_map_iter(|labels| {
                (labels.chunk_by(|a, b| a.effects() == b.effects())).flat_map(|run| {
                    let reader = Reader::new(self, first, run[0].effects());
                    run.iter()
                        .map(move |label| reader.may_reach(label.state(), min_upper))
                })
            })
            .collect();
        let mut kept = kept.into_iter();
        labels.retain(|_| kept.next().unwrap());
    }
}

fn strip_cells(shape: Shape, sum: usize) -> usize {
    shape.rows * P * shape.lanes(sum).len()
}

/// The CP that Tricks of the Trade can still add.
fn heart_cp(effects: Effects) -> i32 {
    let heart = effects.heart_and_soul_available() || effects.heart_and_soul_active();
    i32::from(TricksOfTheTrade::CP_RESTORE) * i32::from(heart)
}

/// The gains that no other one beats at all prices.
fn useful(gains: impl Iterator<Item = [i32; P]>) -> Vec<[i32; P]> {
    let mut kept: Vec<[i32; P]> = Vec::new();
    for gain in gains {
        let beats = |a: &[i32; P], b: &[i32; P]| a.iter().zip(b).all(|(a, b)| a >= b);
        if !kept.iter().any(|other| beats(other, &gain)) {
            kept.retain(|other| !beats(&gain, other));
            kept.push(gain);
        }
    }
    kept
}

/// The parts of a lookup that depend only on the effects.
struct Reader<'a> {
    table: &'a Swapped,
    first: &'a Bound,
    rows: [Option<u32>; LossLevel::COUNT],
    /// The budgets of a state without CP and durability.
    accounts: [i32; P],
    heart_cp: i32,
    progress_needed: i32,
}

impl<'a> Reader<'a> {
    fn new(table: &'a Swapped, first: &'a Bound, effects: Effects) -> Self {
        let nodes = &first.nodes;
        let rows = nodes
            .find_levels(effects)
            .map(|node| table.bound_rows[node?.0]);
        // The credit depends only on the effects.
        let credit =
            (rows.iter().flatten().next()).map_or(0, |&row| table.rows[row as usize].credit);
        Self {
            table,
            first,
            rows,
            accounts: table
                .budgets
                .map(|b| b.scaled::<i32>(0, 0, b.account(effects, 0)) + credit),
            heart_cp: heart_cp(effects),
            progress_needed: i32::from(nodes.settings.max_progress())
                - i32::from(nodes.muscle_memory(effects)),
        }
    }

    fn may_reach(&self, s: SimulationState, min_upper: i32) -> bool {
        let Self { table, .. } = self;
        let p = table.budgets[0].demand(self.progress_needed - i32::from(s.progress)) as usize;
        if p == 0 {
            return true;
        }
        let sets = &table.sets[(i32::from(s.cp) + self.heart_cp) as usize];
        let (cp, durability) = (i32::from(s.cp), durability_units(i32::from(s.durability)));
        let budgets: [i32; P] =
            std::array::from_fn(|w| self.accounts[w] + table.budgets[w].raw_cost(cp, durability));
        let possible = |case: WorstCase| {
            let Some(row) = self.rows[case.loss().index()] else {
                return true;
            };
            let need = min_upper - case.earned(s.quality) as i32;
            let q = (need.max(0) as u32).div_ceil(table.unit) as usize;
            if q > table.shape.quality {
                return false;
            }
            let least = table.least(row as usize, p, q);
            // No budget reaches `NEVER`.
            let missing: [i32; P] = std::array::from_fn(|w| i32::from(least[w]) - budgets[w]);
            !least.contains(&NEVER)
                && (sets.iter())
                    .any(|gain| gain.iter().zip(&missing).all(|(gain, need)| gain >= need))
        };
        WorstCase::split(s.unreliable_quality, self.first.nodes.loss_samples).least(possible)
    }
}

fn compile(
    graph: &Graph,
    order: &[usize],
    row_of: &[Option<u32>],
    budget: Budget,
    budgets: [Budget; P],
    unit: u32,
    shape: Shape,
) -> Vec<Row> {
    let credit = |i: usize| {
        let e = graph.nodes.by_id()[i].effects;
        budgets[0].cp_units(i32::from(TricksOfTheTrade::CP_RESTORE))
            * (i32::from(e.heart_and_soul_available()) + i32::from(e.heart_and_soul_active()))
    };
    let arc = |i: usize, e: &Edge| {
        let NodeId(child) = e.child;
        Some(Arc {
            row: row_of[child]?,
            progress: budget.demand(e.progress).min(shape.progress as i32) as u16,
            quality: (e.quality as u32).div_ceil(unit).min(shape.quality as u32) as u16,
            cost: budgets.map(|b| {
                u16::try_from(b.raw_cost(e.cp, e.dur) + credit(i) - credit(child)).unwrap()
            }),
        })
    };
    (order.iter())
        .map(|&i| {
            let mut row = Row {
                live: budgets.map(|b| (b.raw_cost(0, 2) + credit(i)) as u16),
                credit: credit(i),
                ..Row::default()
            };
            for a in graph.edges[i].single.iter().filter_map(|e| arc(i, e)) {
                // A move that only pays is never on a cheapest path.
                if a.gain() > 0 {
                    row.single.push(a);
                } else if row_of[i] != Some(a.row) {
                    row.still.push(a);
                }
            }
            for [a, b] in &graph.edges[i].either {
                if let (Some(a), Some(b)) = (arc(i, a), arc(i, b)) {
                    if a.gain() > 0 && b.gain() > 0 {
                        row.either.push([a, b]);
                    } else {
                        row.still_either.push([a, b]);
                    }
                }
            }
            row
        })
        .collect()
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

/// Change the order from (progress, row) to (row, progress).
fn by_row(cells: &[u16], shape: Shape) -> Vec<u16> {
    let mut result = vec![0; cells.len()];
    (result.par_chunks_mut(64 * (shape.progress + 1)).enumerate()).for_each(|(block, out)| {
        for (p, column) in cells.chunks(shape.rows).enumerate() {
            let rows = out.chunks_mut(shape.progress + 1);
            for (row, &cell) in rows.zip(&column[block * 64..]) {
                row[p] = cell;
            }
        }
    });
    result
}

/// The largest budget with which a state can arrive at each row, for each progress that it can still
/// need (or more). It is 0 if no state arrives.
fn most_budget(rows: &[Row], shape: Shape, root: usize, own: u16, w: usize) -> Vec<u16> {
    let n = rows.len();
    let mut most = vec![0_u16; (shape.progress + 1) * n];
    most[shape.progress * n + root] = own;
    let mut changed = vec![false; n];
    for p in (1..=shape.progress).rev() {
        for (changed, &most) in changed.iter_mut().zip(&most[p * n..]) {
            *changed = most > 0;
        }
        let mut settled = false;
        while !settled {
            settled = true;
            // Most children come before their parents.
            for (r, row) in rows.iter().enumerate().rev() {
                let from = most[p * n + r];
                if !std::mem::take(&mut changed[r]) || from < row.live[w] {
                    continue;
                }
                for a in row.arcs() {
                    let q = p.saturating_sub(a.progress.into());
                    let child = a.row as usize;
                    let left = from.saturating_sub(a.cost[w]);
                    let to = &mut most[q * n + child];
                    if left > *to {
                        *to = left;
                        if q == p {
                            changed[child] = true;
                            settled &= child < r;
                        }
                    }
                }
            }
        }
    }
    for i in n..most.len() {
        most[i] = most[i].max(most[i - n]);
    }
    most
}

/// The least budgets that finish without any quality.
fn bare_cells(rows: &[Row], shape: Shape, most: &[u16], w: usize) -> Vec<u16> {
    let n = rows.len();
    let mut bare = vec![NEVER; (shape.progress + 1) * n];
    bare[..n].fill(0);
    for p in 1..=shape.progress {
        let (done, now) = bare.split_at_mut(p * n);
        let read = |now: &[u16], a: &Arc| {
            let child = a.row as usize;
            let least = match p.saturating_sub(a.progress.into()) {
                0 => 0,
                q if q == p => now[child],
                q => done[q * n + child],
            };
            least.saturating_add(a.cost[w])
        };
        let mut settled = false;
        while !settled {
            settled = true;
            for (r, row) in rows.iter().enumerate() {
                let most = most[p * n + r];
                if most < row.live[w] {
                    continue;
                }
                let single = row.single.iter().chain(&row.still).map(|a| read(now, a));
                let either = (row.either.iter().chain(&row.still_either))
                    .map(|[a, b]| read(now, a).max(read(now, b)));
                let least = single.chain(either).min().unwrap_or(NEVER).max(row.live[w]);
                if least <= most && least < now[r] {
                    now[r] = least;
                    settled = false;
                }
            }
        }
    }
    bare
}

/// What the strips of a sum at a price are filled from.
struct Strips<'a> {
    rows: &'a [Row],
    shape: Shape,
    starts: &'a [usize],
    done: &'a [u16],
    used: &'a [[u16; 2]],
    most: &'a [u16],
    bare: &'a [u16],
    w: usize,
    sum: usize,
}

/// Lower `best` to the budgets of a move. Return the number of cells.
#[inline]
fn relax(best: &mut [u16], child: &[u16], cost: u16) -> u64 {
    for (b, c) in best.iter_mut().zip(child) {
        *b = (*b).min(c.saturating_add(cost));
    }
    best.len() as u64
}

/// The part of a strip that is not `NEVER`.
fn used_lanes(strip: &[u16], first: usize) -> [u16; 2] {
    let Some(start) = strip.iter().position(|&b| b != NEVER) else {
        return [0; 2];
    };
    let end = strip.iter().rposition(|&b| b != NEVER).unwrap() + 1;
    [(first + start) as u16, (first + end) as u16]
}

impl Strips<'_> {
    fn most_of(&self, r: usize) -> &[u16] {
        let lanes = self.shape.lanes(self.sum);
        &self.most[r * (self.shape.progress + 1)..][lanes]
    }

    /// Lower `best` to the budgets of a move that gains something.
    #[inline]
    fn relax_gain(&self, best: &mut [u16], a: &Arc) -> u64 {
        let Self { sum, w, shape, .. } = *self;
        let lanes = shape.lanes(sum);
        let (progress, quality) = (usize::from(a.progress), usize::from(a.quality));
        let child = a.row as usize;
        let cost = a.cost[w];
        // From this lane on, the move gives all the quality.
        let enough = sum.saturating_sub(quality).clamp(lanes.start, lanes.end);
        // Up to this lane, the move finishes the progress.
        let finished = (progress + 1).clamp(lanes.start, lanes.end);
        let mut cells = 0;
        if enough < finished {
            for b in &mut best[enough - lanes.start..finished - lanes.start] {
                *b = (*b).min(cost);
            }
            cells += (finished - enough) as u64;
        }
        let from = enough.max(finished);
        if from < lanes.end {
            let columns = shape.progress + 1;
            let bare = &self.bare[(child) * columns + from - progress..];
            cells += relax(&mut best[from - lanes.start..], bare, cost);
        }
        if finished < enough {
            let below = sum - progress - quality;
            let [first, last] = self.used[(below * P + w) * shape.rows + child].map(usize::from);
            let (first, last) = (finished.max(first + progress), enough.min(last + progress));
            if first < last {
                let from = shape.lanes(below);
                let strip = self.starts[below] + (w * shape.rows + child) * from.len();
                let at = strip + first - progress - from.start;
                let child = &self.done[at..at + last - first];
                cells += relax(
                    &mut best[first - lanes.start..last - lanes.start],
                    child,
                    cost,
                );
            }
        }
        cells
    }

    /// Fill the strips from the moves whose outcomes all gain something.
    fn gains(&self, now: &mut [u16], used: &mut [[u16; 2]]) -> u64 {
        let lanes = self.shape.lanes(self.sum);
        let width = lanes.len();
        (now.par_chunks_mut(width))
            .zip(used)
            .zip(self.rows)
            .enumerate()
            .with_min_len(512)
            .map_init(
                || [vec![NEVER; width], vec![NEVER; width]],
                |[one, two], (r, ((best, used), row))| {
                    best.fill(NEVER);
                    let most = self.most_of(r);
                    // The most budget rises with the progress that is needed.
                    if most[width - 1] < row.live[self.w] {
                        return 0;
                    }
                    let mut cells = 0;
                    for a in &row.single {
                        cells += self.relax_gain(best, a);
                    }
                    for [a, b] in &row.either {
                        one.fill(NEVER);
                        two.fill(NEVER);
                        cells += self.relax_gain(one, a) + self.relax_gain(two, b);
                        for ((best, a), b) in best.iter_mut().zip(&*one).zip(&*two) {
                            *best = (*best).min(*a.max(b));
                        }
                    }
                    for (b, &most) in best.iter_mut().zip(most) {
                        let least = (*b).max(row.live[self.w]);
                        *b = if least > most { NEVER } else { least };
                    }
                    *used = used_lanes(best, lanes.start);
                    cells
                },
            )
            .sum()
    }

    /// Apply the moves with an outcome that gains nothing until no cell changes. Return the updated
    /// cells and the visits of rows.
    fn still(&self, parents: &[Vec<u32>], now: &mut [u16], used: &mut [[u16; 2]]) -> (u64, u64) {
        let lanes = self.shape.lanes(self.sum);
        let (width, w) = (lanes.len(), self.w);
        let (mut cells, mut visits) = (0, 0);
        let mut next = vec![NEVER; width];
        let (mut one, mut two) = (vec![NEVER; width], vec![NEVER; width]);
        let mut changed: Vec<_> = (self.rows.iter())
            .map(|row| !row.still.is_empty() || !row.still_either.is_empty())
            .collect();
        let mut settled = false;
        while !settled {
            settled = true;
            for (r, row) in self.rows.iter().enumerate() {
                if !std::mem::take(&mut changed[r]) {
                    continue;
                }
                let most = self.most_of(r);
                if most[width - 1] < row.live[w] {
                    continue;
                }
                visits += 1;
                next.fill(NEVER);
                let apply = |best: &mut [u16], a: &Arc| {
                    if a.gain() > 0 {
                        return self.relax_gain(best, a);
                    }
                    let child = a.row as usize;
                    let [first, last] = used[child].map(usize::from);
                    if first == last {
                        return 0;
                    }
                    let part = first - lanes.start..last - lanes.start;
                    let child = &now[child * width..][part.clone()];
                    relax(&mut best[part], child, a.cost[w])
                };
                for a in &row.still {
                    cells += apply(&mut next, a);
                }
                for [a, b] in &row.still_either {
                    one.fill(NEVER);
                    two.fill(NEVER);
                    cells += apply(&mut one, a) + apply(&mut two, b);
                    for ((next, a), b) in next.iter_mut().zip(&one).zip(&two) {
                        *next = (*next).min(*a.max(b));
                    }
                }
                let best = &mut now[r * width..][..width];
                let mut lower = 0;
                for ((b, &next), &most) in best.iter_mut().zip(&next).zip(most) {
                    let least = next.max(row.live[w]);
                    let least = if least > most { NEVER } else { least };
                    lower |= u16::from(least < *b);
                    *b = (*b).min(least);
                }
                if lower > 0 {
                    used[r] = used_lanes(best, lanes.start);
                    for &parent in &parents[r] {
                        changed[parent as usize] = true;
                        settled &= parent as usize > r;
                    }
                }
            }
        }
        (cells, visits)
    }
}
