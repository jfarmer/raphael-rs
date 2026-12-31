//! Every step of making a table says how much memory it takes. This makes random tables, counts what
//! the steps allocate, and prints the lines that hold the memory if a step takes more than it said.
use dp_tables::{
    AtomicFlag, BuildError, Capped, Encoding, FourPoints, Graph, MoveStorage, Points, Scratch, all,
    from_root, memory::Memory, one_if,
};
use rand::{Rng, SeedableRng, rngs::StdRng};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    backtrace::Backtrace,
    cell::Cell,
    collections::HashMap,
    num::NonZeroUsize,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
};

struct Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// Whether to remember which line made each allocation.
static TRACE: AtomicBool = AtomicBool::new(false);
/// The live allocations of the traced step, and the ones at its peak.
static SITES: Mutex<Option<Sites>> = Mutex::new(None);
thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
struct Sites {
    live: HashMap<usize, (usize, Backtrace)>,
    bytes: usize,
    peak: usize,
    at_peak: HashMap<String, usize>,
}

/// The lines of this crate that the allocation comes from, the last call first.
fn site(trace: &Backtrace) -> String {
    let trace = trace.to_string();
    let lines = trace
        .lines()
        .filter_map(|line| line.split_once("at ./src/"));
    let lines: Vec<_> = (lines.map(|(_, line)| line.rsplit_once(':').map_or(line, |x| x.0)))
        .take(3)
        .collect();
    lines.join(" < ")
}

fn trace(f: impl FnOnce(&mut Sites)) {
    if TRACE.load(SeqCst) && !INSIDE.replace(true) {
        if let Some(sites) = SITES.lock().unwrap().as_mut() {
            f(sites);
        }
        INSIDE.set(false);
    }
}

unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let at = unsafe { System.alloc(layout) };
        let live = LIVE.fetch_add(layout.size(), SeqCst) + layout.size();
        PEAK.fetch_max(live, SeqCst);
        trace(|sites| {
            let trace = Backtrace::force_capture();
            sites.live.insert(at as usize, (layout.size(), trace));
            sites.bytes += layout.size();
            if sites.bytes >= sites.peak {
                sites.peak = usize::MAX;
                for (size, trace) in sites.live.values() {
                    *sites.at_peak.entry(site(trace)).or_default() += size;
                }
            }
        });
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), SeqCst);
        trace(|sites| {
            if let Some((size, _)) = sites.live.remove(&(at as usize)) {
                sites.bytes -= size;
            }
        });
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static METER: Meter = Meter;

/// One step: what it said, and what the allocator counted.
struct Step {
    name: &'static str,
    said: usize,
    took: usize,
}

thread_local! {
    /// The number of calls of `count` until the one to trace, and the peak of that one.
    static TRACED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// The most bytes that `f` has allocated at one time, and the bytes that it keeps.
fn count<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    let traced = TRACED.get();
    TRACED.set(traced.and_then(|(calls, peak)| Some((calls.checked_sub(1)?, peak))));
    if let Some((0, peak)) = traced {
        *SITES.lock().unwrap() = Some(Sites {
            peak,
            ..Sites::default()
        });
        TRACE.store(true, SeqCst);
    }
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    let result = f();
    TRACE.store(false, SeqCst);
    let kept = LIVE.load(SeqCst).saturating_sub(before);
    (result, PEAK.load(SeqCst) - before, kept)
}

#[derive(Clone, Copy, Debug)]
struct Case {
    seed: u64,
    nodes: u32,
    moves: u32,
    budget: u16,
    demand: u16,
    shared_moves: bool,
    everything: bool,
    amounts: usize,
    scratch: usize,
}

impl Case {
    fn random(seed: u64, size: u32) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        Self {
            seed,
            nodes: rng.random_range(1..=size),
            moves: rng.random_range(1..=12),
            budget: rng.random_range(1..=60),
            demand: rng.random_range(0..=600),
            shared_moves: rng.random(),
            everything: rng.random(),
            amounts: if rng.random() {
                1
            } else {
                rng.random_range(2..=8)
            },
            scratch: 1 << rng.random_range(8..=26),
        }
    }

    fn steps<C: Encoding>(self, cells: C, score: impl Fn(&Move) -> C::Score + Sync) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut step = |name, said, took| steps.push(Step { name, said, took });
        let stop = AtomicFlag::new();
        let mut rng = StdRng::seed_from_u64(self.seed);
        let graph = Graph::explore(0_u32, usize::MAX, &stop, |node, out| {
            // The first move makes every node reachable.
            for i in 0..self.moves {
                let to = if i == 0 {
                    (node + 1) % self.nodes
                } else {
                    rng.random_range(0..self.nodes)
                };
                let edge = Move {
                    cost: rng.random_range(1..=9),
                    cover: rng.random_range(0..=40),
                    gain: rng.random_range(0..100),
                };
                out.to(to, edge);
            }
        });
        let graph = graph.unwrap();
        let domain = if self.everything {
            all(&graph)
        } else {
            from_root(&graph)
        };
        let recurrence = domain.budget(self.budget).demand(self.demand).max_plus(
            |moves, left, missing, value| {
                moves.best(|a| {
                    let left = left - a.edge.cost;
                    let missing = missing.saturating_sub(a.edge.cover);
                    a.gain * (value(a.to, left, missing) + one_if(missing.is_zero()))
                })
            },
        );
        let recurrence = recurrence.unwrap();
        let scratch = Scratch {
            bytes: self.scratch,
            stop: &stop,
        };
        let storage = if self.shared_moves {
            MoveStorage::SharedShape
        } else {
            MoveStorage::Own
        };
        let (shape, took, kept) = count(|| {
            recurrence
                .layout(&scratch)
                .map(|shape| shape.move_storage(storage))
        });
        let shape = match shape {
            Ok(shape) => shape,
            Err(BuildError::NoWalk(_) | BuildError::Refused(_)) => {
                step("layout that was refused", self.scratch, took);
                return steps;
            }
            Err(error) => panic!("{error:?}"),
        };
        let shape_bytes = shape.bytes() + shape.cost_and_cover_bytes();
        step("layout, during", self.scratch + shape_bytes, took);
        step("layout, after", shape.bytes(), kept);
        let mut estimate = None;
        let (table, took, kept) = count(|| {
            let plan = shape.earns(cells, &score).unwrap();
            let plan = plan.share_budgets(NonZeroUsize::new(self.amounts).unwrap());
            estimate = Some(plan.estimate());
            plan.reserve(&Memory::limited_to(usize::MAX))
                .unwrap()
                .fill(&stop)
                .unwrap()
        });
        let estimate = estimate.unwrap();
        step(
            "fill, during",
            estimate.peak_bytes - estimate.shared_bytes,
            took,
        );
        step("fill, after", table.own_bytes(), kept);
        step(
            "the estimate of the table",
            estimate.own_bytes,
            table.own_bytes(),
        );
        drop(table);
        // Whatever the estimate says, the cells must fit in the limit or be refused.
        let plan = shape.earns(cells, &score).unwrap();
        let plan = plan.share_budgets(NonZeroUsize::new(self.amounts).unwrap());
        let limit = rng.random_range(0..=estimate.peak_bytes);
        let memory = Memory::limited_to(limit);
        let (_, took, _) = count(|| plan.reserve(&memory).map(|plan| plan.fill(&stop).unwrap()));
        step("fill with a limit", limit, took);
        assert_eq!(memory.left(), limit, "all buffers were freed");
        let base = LIVE.load(SeqCst);
        let (mut table, _, kept) = count(|| {
            shape
                .earns(cells, &score)
                .unwrap()
                .into_growing(&Memory::limited_to(usize::MAX))
        });
        step("growing, empty", table.own_bytes(), kept);
        for budget in [self.budget / 3, self.budget / 2, self.budget] {
            let old = table.own_bytes();
            let ((), took, _) = count(|| table.extend_to(budget, &stop).unwrap());
            step(
                "growing, during",
                table.own_bytes().saturating_sub(old),
                took,
            );
            step(
                "growing, after",
                table.own_bytes(),
                LIVE.load(SeqCst) - base,
            );
        }
        steps
    }

    fn run(self) -> Vec<Step> {
        match self.seed % 3 {
            0 => self.steps(Points, |a| a.gain),
            1 => self.steps(Capped { cap: 1000 }, |a| a.gain),
            _ => self.steps(FourPoints, |a| [a.gain; 4]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Move {
    cost: i32,
    cover: i32,
    gain: i32,
}

/// Threads allocate a little for their own work.
const SLACK: usize = 32 << 10;

#[test]
fn no_step_takes_more_than_it_said() {
    // The first case also allocates what the threads keep.
    Case::random(0, 1000).run();
    let mut worst: Vec<(Step, Case)> = Vec::new();
    for seed in 0..600 {
        let case = Case::random(seed, [10, 100, 1000][seed as usize / 200]);
        for step in case.run() {
            let by = |step: &Step| step.took as i64 - step.said as i64;
            match worst.iter_mut().find(|(other, _)| other.name == step.name) {
                Some((other, _)) if by(other) >= by(&step) => {}
                Some(entry) => *entry = (step, case),
                None => worst.push((step, case)),
            }
        }
    }
    let mut undercounted = Vec::new();
    for (Step { name, said, took }, case) in worst {
        println!(
            "{name:26} said {:8.1} KiB, took {:8.1} KiB {}",
            said as f64 / 1024.,
            took as f64 / 1024.,
            if took > said + SLACK {
                "<-- UNDERCOUNT"
            } else {
                ""
            }
        );
        if took > said + SLACK {
            undercounted.push(name);
        }
        let call = ["layout", "fill, during", "growing, during"]
            .iter()
            .position(|x| name.starts_with(x));
        if let Some(call) = call.filter(|_| took > said + SLACK) {
            println!("    {case:?}");
            // The three calls that extend the table come after the one that makes it.
            for call in if call == 2 { 4..7 } else { call..call + 1 } {
                TRACED.set(Some((call, took - took / 50)));
                case.run();
                let sites = SITES.lock().unwrap().take();
                let mut sites: Vec<_> = sites.unwrap().at_peak.into_iter().collect();
                sites.sort_by_key(|&(_, size)| std::cmp::Reverse(size));
                for (site, size) in sites.iter().take(5) {
                    println!("    {:8.1} KiB  {site}", *size as f64 / 1024.);
                }
            }
        }
    }
    // `Scratch::bytes` does not limit the moves that `layout` packs, and `Growing` does not say what
    // `extend_to` takes.
    let known = [
        "layout, during",
        "growing, during",
        "layout that was refused",
    ];
    assert_eq!(undercounted, known);
}
