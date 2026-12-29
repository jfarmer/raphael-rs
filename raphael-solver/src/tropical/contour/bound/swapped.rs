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
use wide::u16x8;

const PRICES: [i32; 2] = policy::REPAIR_PRICES;
const P: usize = PRICES.len();
const NEVER: u16 = u16::MAX;
/// Moves are applied to this many cells at a time.
const LANES: usize = 8;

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

    /// The cells from one strip to the next. At least `LANES - 1` cells after a strip are `NEVER`.
    fn stride(self, sum: usize) -> usize {
        padded(self.lanes(sum).len())
    }

    /// `stride` for the arrays by the needed progress.
    fn columns(self) -> usize {
        padded(self.progress + 1)
    }
}

fn padded(cells: usize) -> usize {
    (cells + LANES - 1).next_multiple_of(LANES)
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
    /// The rows that moves without a gain connect.
    groups: Vec<Range<usize>>,
    /// Where the strips of each sum start. The order is sum, row, price, needed progress.
    starts: Vec<usize>,
    values: Vec<u16>,
    /// The cells that need no quality, in the order row, price, needed progress.
    bare: Vec<u16>,
}

/// The size of a table.
#[derive(Clone)]
pub(in crate::tropical) struct SwappedPlan {
    shape: Shape,
    /// The quality of one column.
    unit: u32,
    starts: Vec<usize>,
    cells: u64,
}

impl SwappedPlan {
    /// The most bytes of one allocation in WebAssembly are just under 2 GiB.
    const ALLOCATION: u64 = 1900 << 20;

    fn new(first: &Bound, unit: u32) -> Option<Self> {
        let schedule = first.table.schedule();
        let sim = first.nodes.settings.simulator_settings;
        let most = first
            .upper(SimulationState::new(&sim))?
            .min(sim.max_quality.into())
            + 1;
        let shape = Shape {
            rows: schedule.places.iter().flatten().count(),
            // Muscle Memory is paid by each state, so no state needs more.
            progress: schedule.budget.demand(i32::from(sim.max_progress)) as usize,
            quality: most.div_ceil(unit) as usize,
        };
        // No strip has a sum of 0 or 1.
        let mut starts = vec![0; 2];
        let mut cells = 0;
        for sum in 2..=shape.progress + shape.quality {
            starts.push(cells as usize);
            cells += (shape.rows * P * shape.stride(sum)) as u64;
        }
        Some(Self {
            shape,
            unit,
            starts,
            cells,
        })
    }

    /// The narrowest columns that fit into one allocation.
    pub(in crate::tropical::contour) fn fitting(first: &Bound) -> Option<Self> {
        // The columns are a share of the base quality, because most gains are multiples of a small
        // share of it.
        let share = setting("SHARE", option_env!("SHARE"), 50) as u32;
        let base = u32::from(first.nodes.settings.simulator_settings.base_quality);
        let mut plan = Self::new(first, (base * share).div_ceil(100))?;
        while plan.cells * 2 > Self::ALLOCATION {
            plan = plan.wider(first)?;
        }
        Some(plan)
    }

    pub(in crate::tropical::contour) fn wider(&self, first: &Bound) -> Option<Self> {
        Self::new(first, self.unit * 2)
    }

    /// The table, the used lanes and the cells by the needed progress.
    pub(in crate::tropical) fn bytes(&self) -> usize {
        let Shape {
            rows,
            progress,
            quality,
        } = self.shape;
        let sides =
            (progress + quality + 1) * rows * P * 4 + 4 * rows * P * self.shape.columns() * 2;
        self.cells as usize * 2 + sides
    }

    /// The cost of the fill in updates of the first table. On a Mac, a cell of this table took as long
    /// as about 60 updates there.
    pub(in crate::tropical) fn work(&self) -> u64 {
        self.cells * 60
    }
}

impl Swapped {
    pub(in crate::tropical::contour) fn build(first: &Bound, plan: SwappedPlan) -> Option<Self> {
        let SwappedPlan {
            shape,
            unit,
            starts,
            cells,
        } = plan;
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
        let (order, groups) = grouped(&graph, &live, order(&graph, &live, budget), budget);
        assert_eq!(order.len(), shape.rows);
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
        let mut this = Self {
            bound_rows,
            rows,
            budgets,
            sets,
            shape,
            unit,
            groups,
            starts,
            values: vec![0; cells as usize],
            bare: Vec::new(),
        };
        this.fill(root, own);
        Some(this)
    }

    pub(in crate::tropical::contour) fn bytes(&self) -> usize {
        size_of_val(&*self.values) + size_of_val(&*self.bare)
    }

    fn fill(&mut self, root: usize, own: [u16; P]) {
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
                (most, bare)
            })
            .collect();
        let most = by_row(std::array::from_fn(|w| &*edges[w].0), shape, 0);
        let bare = by_row(std::array::from_fn(|w| &*edges[w].1), shape, NEVER);
        drop(edges);
        let gains = rows.iter().flat_map(Row::arcs).map(Arc::gain);
        let together = gains.filter(|&gain| gain > 0).min().unwrap_or(1);
        let last = shape.progress + shape.quality;
        // The lanes of each strip that are not `NEVER`.
        let mut used = vec![[[0_u16; 2]; P]; (last + 1) * n];
        let [updates, still_updates, visits] = [const { AtomicU64::new(0) }; 3];
        let mut sum = 2;
        while sum <= last {
            let batch = sum..(sum + together).min(last + 1);
            let (done, mut cells) = self.values.split_at_mut(starts[sum]);
            let (used_done, used_now) = used.split_at_mut(sum * n);
            let mut tasks = Vec::new();
            for (sum, mut used) in batch.clone().zip(used_now.chunks_mut(n)) {
                for group in &self.groups {
                    let (now, rest) = cells.split_at_mut(group.len() * P * shape.stride(sum));
                    let (used_now, used_rest) = used.split_at_mut(group.len());
                    (cells, used) = (rest, used_rest);
                    tasks.push((sum, group.clone(), now, used_now));
                }
            }
            tasks.into_par_iter().for_each(|(sum, group, now, used)| {
                let strips = Strips {
                    rows,
                    shape,
                    starts,
                    done,
                    used: used_done,
                    most: &most,
                    bare: &bare,
                    group,
                    sum,
                };
                let [gains, still, visited] = strips.fill(&parents, now, used);
                updates.fetch_add(gains, Ordering::Relaxed);
                still_updates.fetch_add(still, Ordering::Relaxed);
                visits.fetch_add(visited, Ordering::Relaxed);
            });
            sum = batch.end;
        }
        let arcs = rows.iter().flat_map(Row::arcs).count();
        let pass = arcs * P * shape.progress * shape.quality;
        let used: usize = used
            .iter()
            .flatten()
            .map(|&[a, b]| usize::from(b - a))
            .sum();
        log::info!(
            "beam swapped table: {n} rows, {} progress, {} quality, {} MiB, {together} together, {} groups up to {}, {:.0} M updates, of these {:.0} M without a gain, {:.2} passes, {:.2} visits, {:.3} of the cells used",
            shape.progress,
            shape.quality,
            self.values.len() >> 19,
            self.groups.len(),
            self.groups.iter().map(Range::len).max().unwrap(),
            (updates.load(Ordering::Relaxed) + still_updates.load(Ordering::Relaxed)) as f64 / 1e6,
            still_updates.load(Ordering::Relaxed) as f64 / 1e6,
            (updates.into_inner() + still_updates.into_inner()) as f64 / pass as f64,
            visits.into_inner() as f64 / (n * (last - 1)) as f64,
            used as f64 / (n * P * shape.progress * shape.quality) as f64,
        );
        self.bare = bare;
    }

    #[inline]
    fn least(&self, row: usize, p: usize, q: usize) -> [u16; P] {
        if q == 0 {
            let columns = self.shape.columns();
            return std::array::from_fn(|w| self.bare[(row * P + w) * columns + p]);
        }
        let stride = self.shape.stride(p + q);
        let first = self.starts[p + q] + row * P * stride + p - self.shape.lanes(p + q).start;
        std::array::from_fn(|w| self.values[first + w * stride])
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

/// Put the rows that moves without a gain connect next to each other. Return the order and the rows
/// of each group.
fn grouped(
    graph: &Graph,
    live: &[bool],
    mut order: Vec<usize>,
    budget: Budget,
) -> (Vec<usize>, Vec<Range<usize>>) {
    let mut links = vec![Vec::new(); live.len()];
    for &i in &order {
        for e in graph.edges[i].iter() {
            let NodeId(child) = e.child;
            if live[child] && budget.demand(e.progress) == 0 && e.quality == 0 {
                links[i].push(child);
                links[child].push(i);
            }
        }
    }
    let mut group_of = vec![usize::MAX; live.len()];
    let mut sizes = Vec::new();
    for &start in &order {
        if group_of[start] != usize::MAX {
            continue;
        }
        group_of[start] = sizes.len();
        let mut found = vec![start];
        let mut next = 0;
        while let Some(&i) = found.get(next) {
            next += 1;
            for &j in &links[i] {
                if group_of[j] == usize::MAX {
                    group_of[j] = sizes.len();
                    found.push(j);
                }
            }
        }
        sizes.push(found.len());
    }
    order.sort_by_key(|&i| group_of[i]);
    let mut end = 0;
    let groups = sizes.into_iter().map(|size| {
        end += size;
        end - size..end
    });
    (order, groups.collect())
}

/// Change the order from (price, progress, row) to (row, price, progress).
fn by_row(cells: [&[u16]; P], shape: Shape, pad: u16) -> Vec<u16> {
    const BLOCK: usize = 64;
    let columns = shape.columns();
    let mut result = vec![pad; shape.rows * P * columns];
    (result.par_chunks_mut(BLOCK * P * columns).enumerate()).for_each(|(block, out)| {
        for (w, cells) in cells.iter().enumerate() {
            for (p, column) in cells.chunks(shape.rows).enumerate() {
                for (row, &cell) in out.chunks_mut(P * columns).zip(&column[block * BLOCK..]) {
                    row[w * columns + p] = cell;
                }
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

/// What the strips of a sum and a group are filled from.
struct Strips<'a> {
    rows: &'a [Row],
    shape: Shape,
    starts: &'a [usize],
    done: &'a [u16],
    used: &'a [[[u16; 2]; P]],
    most: &'a [u16],
    bare: &'a [u16],
    group: Range<usize>,
    sum: usize,
}

/// Lower `cells` cells of `best`, rounded up to `LANES`, to the budgets of a move.
#[inline]
fn relax(best: &mut [u16], child: &[u16], cells: usize, cost: u16) -> u64 {
    let cost = u16x8::splat(cost);
    let size = cells.next_multiple_of(LANES);
    let (best, _) = best[..size].as_chunks_mut::<LANES>();
    let (child, _) = child[..size].as_chunks::<LANES>();
    for (b, c) in best.iter_mut().zip(child) {
        *b = (u16x8::new(*b).min(u16x8::new(*c).saturating_add(cost))).to_array();
    }
    cells as u64
}

/// Lower `best` to the larger one of `one` and `two`, and make these `NEVER` again.
#[inline]
fn merge(best: &mut [u16], one: &mut [u16], two: &mut [u16]) {
    for ((best, a), b) in best.iter_mut().zip(&mut *one).zip(&mut *two) {
        *best = (*best).min((*a).max(*b));
        (*a, *b) = (NEVER, NEVER);
    }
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
    /// Lower `best`, the strips of a row, to the budgets of a move that gains something.
    #[inline]
    fn relax_gain(&self, best: &mut [u16], a: &Arc) -> u64 {
        let Self { sum, shape, .. } = *self;
        let (lanes, stride) = (shape.lanes(sum), shape.stride(sum));
        let (progress, quality) = (usize::from(a.progress), usize::from(a.quality));
        let child = a.row as usize;
        // From this lane on, the move gives all the quality.
        let enough = sum.saturating_sub(quality).clamp(lanes.start, lanes.end);
        // Up to this lane, the move finishes the progress.
        let finished = (progress + 1).clamp(lanes.start, lanes.end);
        let mut cells = 0;
        if enough < finished {
            for (best, &cost) in best.chunks_exact_mut(stride).zip(&a.cost) {
                for b in &mut best[enough - lanes.start..finished - lanes.start] {
                    *b = (*b).min(cost);
                }
                cells += (finished - enough) as u64;
            }
        }
        let from = enough.max(finished);
        if from < lanes.end {
            let columns = shape.columns();
            let bare = self.bare[child * P * columns..].chunks_exact(columns);
            for ((best, &cost), bare) in best.chunks_exact_mut(stride).zip(&a.cost).zip(bare) {
                let best = &mut best[from - lanes.start..];
                cells += relax(best, &bare[from - progress..], lanes.end - from, cost);
            }
        }
        if finished < enough {
            let below = sum - progress - quality;
            let (from, below_stride) = (shape.lanes(below), shape.stride(below));
            let strips = &self.done[self.starts[below] + child * P * below_stride..];
            let used = &self.used[below * shape.rows + child];
            let strips = strips.chunks_exact(below_stride).zip(used);
            for ((best, &cost), (strip, used)) in
                best.chunks_exact_mut(stride).zip(&a.cost).zip(strips)
            {
                let [first, last] = used.map(usize::from);
                let (first, last) = (finished.max(first + progress), enough.min(last + progress));
                if first < last {
                    let strip = &strip[first - progress - from.start..];
                    cells += relax(&mut best[first - lanes.start..], strip, last - first, cost);
                }
            }
        }
        cells
    }

    /// Whether no state can arrive at the strips of a row and act.
    fn is_dead(&self, r: usize) -> bool {
        // The most budget rises with the progress that is needed.
        let last = self.shape.lanes(self.sum).end - 1;
        let most = &self.most[r * P * self.shape.columns()..];
        (0..P).any(|w| most[w * self.shape.columns() + last] < self.rows[r].live[w])
    }

    /// Lower the strips of a row to `next`, without the budgets that no state has. Return whether a
    /// cell changed.
    #[inline]
    fn close(&self, r: usize, now: &mut [u16], next: &[u16], used: &mut [[u16; 2]; P]) -> bool {
        let (shape, live) = (self.shape, &self.rows[r].live);
        let (lanes, stride, columns) = (
            shape.lanes(self.sum),
            shape.stride(self.sum),
            shape.columns(),
        );
        let most = self.most[r * P * columns..].chunks_exact(columns);
        let strips = now.chunks_exact_mut(stride).zip(next.chunks_exact(stride));
        let mut changed = false;
        for (((now, next), most), (&live, used)) in strips.zip(most).zip(live.iter().zip(used)) {
            let now = &mut now[..lanes.len()];
            let mut lower = 0;
            for ((b, &next), &most) in now.iter_mut().zip(next).zip(&most[lanes.clone()]) {
                let least = next.max(live);
                let least = if least > most { NEVER } else { least };
                lower |= u16::from(least < *b);
                *b = (*b).min(least);
            }
            if lower > 0 {
                *used = used_lanes(now, lanes.start);
                changed = true;
            }
        }
        changed
    }

    /// Fill the strips. Return the updated cells of the moves whose outcomes all gain something, those
    /// of the other moves, and the visits of rows for the other moves.
    fn fill(&self, parents: &[Vec<u32>], now: &mut [u16], used: &mut [[[u16; 2]; P]]) -> [u64; 3] {
        let lanes = self.shape.lanes(self.sum);
        let size = P * self.shape.stride(self.sum);
        let [mut cells, mut still_cells, mut visits] = [0; 3];
        let mut next = vec![NEVER; size];
        let (mut one, mut two) = (next.clone(), next.clone());
        now.fill(NEVER);
        let rows = &self.rows[self.group.clone()];
        let mut changed = vec![false; rows.len()];
        for (i, row) in rows.iter().enumerate() {
            let r = self.group.start + i;
            if self.is_dead(r) {
                continue;
            }
            changed[i] = !row.still.is_empty() || !row.still_either.is_empty();
            next.fill(NEVER);
            for a in &row.single {
                cells += self.relax_gain(&mut next, a);
            }
            for [a, b] in &row.either {
                cells += self.relax_gain(&mut one, a) + self.relax_gain(&mut two, b);
                merge(&mut next, &mut one, &mut two);
            }
            self.close(r, &mut now[i * size..][..size], &next, &mut used[i]);
        }
        let mut settled = false;
        while !settled {
            settled = true;
            for (i, row) in rows.iter().enumerate() {
                if !std::mem::take(&mut changed[i]) {
                    continue;
                }
                visits += 1;
                next.fill(NEVER);
                let apply = |best: &mut [u16], a: &Arc| {
                    if a.gain() > 0 {
                        return self.relax_gain(best, a);
                    }
                    let child = a.row as usize - self.group.start;
                    let strips = now[child * size..].chunks_exact(size / P).zip(&used[child]);
                    let mut cells = 0;
                    for ((best, &cost), (strip, used)) in
                        best.chunks_exact_mut(size / P).zip(&a.cost).zip(strips)
                    {
                        let [first, last] = used.map(usize::from);
                        if first < last {
                            let first = first - lanes.start;
                            let count = last - lanes.start - first;
                            cells += relax(&mut best[first..], &strip[first..], count, cost);
                        }
                    }
                    cells
                };
                for a in &row.still {
                    still_cells += apply(&mut next, a);
                }
                for [a, b] in &row.still_either {
                    still_cells += apply(&mut one, a) + apply(&mut two, b);
                    merge(&mut next, &mut one, &mut two);
                }
                let r = self.group.start + i;
                if self.close(r, &mut now[i * size..][..size], &next, &mut used[i]) {
                    for &parent in &parents[r] {
                        let parent = parent as usize - self.group.start;
                        if !self.is_dead(self.group.start + parent) {
                            changed[parent] = true;
                            settled &= parent > i;
                        }
                    }
                }
            }
        }
        [cells, still_cells, visits]
    }
}
