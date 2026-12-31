//! The numbers of bytes are what the allocator counts. It counts each thread separately, because the
//! test harness and rayon can allocate at any time in other threads.
use dp_tables::{
    AtomicFlag, Bound, BuildError, Graph, MoveStorage, Points, Position, Refusal, Scratch, all,
    one, one_if,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Count;
thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.set(LIVE.get().wrapping_add(layout.size()));
        PEAK.set(PEAK.get().max(LIVE.get()));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.set(LIVE.get().wrapping_sub(layout.size()));
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNT: Count = Count;

fn live() -> usize {
    LIVE.get()
}

/// The bytes that `f` allocates and does not free.
fn allocated<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = live();
    let result = f();
    (result, live() - before)
}

/// The bytes that the allocator counts in addition to the numbers, for a graph with this many nodes:
/// for two shapes, for two tables of each and for the graph.
fn uncounted(nodes: u32, storage: MoveStorage) -> [usize; 5] {
    let stop = AtomicFlag::new();
    let (graph, with_map) = allocated(|| {
        let graph = Graph::explore(0, 1 << 20, &stop, |node: u32, out| {
            for step in 1..=node % 5 + 1 {
                out.to((node + step) % nodes, step);
            }
            out.worst_of([((node * 7 + 3) % nodes, 1), (0, 2)]);
        });
        graph.unwrap()
    });
    assert_eq!(graph.node_count(), nodes as usize);
    let map = graph.node_map().bytes();
    let (exact, exact_bytes) = allocated(|| {
        let scratch = Scratch {
            bytes: 1 << 20,
            stop: &stop,
        };
        let recurrence =
            all(&graph)
                .budget(20)
                .demand(30)
                .max_plus(|moves, left, missing, value| {
                    moves.best(|a| {
                        let left = left - 1;
                        let missing = missing.saturating_sub(*a.edge as i32);
                        let done = left.is_zero() & missing.is_zero();
                        a.gain * (value(a.to, left, missing) + one_if(done))
                    })
                });
        let shape = recurrence.unwrap().layout(&scratch);
        shape.unwrap().move_storage(storage)
    });
    let (free, free_bytes) = allocated(|| exact.stand_in(|&node| node));
    let table = |shape: &dp_tables::Shape<u32, u32>| {
        let (table, bytes) = allocated(|| {
            let plan = shape.earns(Points, |&step| step as i32).unwrap();
            let mut table = plan.into_growing();
            table.extend_to(20, &stop).unwrap();
            table.shorten_to(15);
            table
        });
        let uncounted = bytes - table.own_bytes();
        (table, uncounted)
    };
    let (first, first_table) = table(&exact);
    let (_second, second_table) = table(&free);
    assert!(first.table().shared_bytes() <= exact.bytes());
    let shapes = [
        exact_bytes - exact.bytes() - exact.cost_and_cover_bytes(),
        free_bytes - free.bytes(),
    ];
    drop((exact, free));
    // The tables keep the map.
    let before = live();
    let graph_bytes = graph.bytes();
    drop(graph);
    let freed = before - live();
    let map_bytes = with_map - freed;
    // The node map has one allocation of a constant size besides its places.
    assert!(map_bytes <= map + 100, "{map_bytes} {map}");
    [
        shapes[0],
        shapes[1],
        first_table,
        second_table,
        freed - graph_bytes,
    ]
}

/// What no number counts is the fixed part of each object, which does not depend on the graph.
#[test]
fn numbers_match_the_allocator() {
    // `install` runs everything in the only thread of the pool.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
    pool.unwrap().install(|| {
        for storage in [MoveStorage::Own, MoveStorage::SharedShape] {
            // The first call also allocates what the threads keep.
            uncounted(100, storage);
            let small = uncounted(100, storage);
            let large = uncounted(20_000, storage);
            println!("{storage:?}: {small:?}");
            assert_eq!(small, large);
            assert!(small.iter().all(|&bytes| bytes < 300), "{small:?}");
        }
    });
}

enum Fill {
    Dense,
    Packed,
    DenseFallback,
}

/// A single cell per layer cannot pay for a run index. Increasing the cost
/// increases only the number of earlier layers the fill must be able to read.
fn uncounted_at_peak(cost: i32, fill: Fill) -> usize {
    const BUDGET: u16 = 128;
    let stop = AtomicFlag::new();
    let graph = Graph::explore((), 1, &stop, |_, out| out.to((), cost)).unwrap();
    let rule = all(&graph)
        .budget(BUDGET)
        .max_plus(|moves, left, value| one() + moves.best(|a| a.gain * value((), left - *a.edge)))
        .unwrap();
    let shape = rule
        .layout(&Scratch {
            bytes: 1 << 20,
            stop: &stop,
        })
        .unwrap();
    let start = live();
    let plan = shape.earns(Points, |_| 1).unwrap();
    let estimate = plan.estimate();
    let mut limit = estimate.peak_bytes;
    match fill {
        Fill::Dense => {}
        // A run index adds one more vector header per group than a dense reservation.
        Fill::Packed => limit += (usize::from(BUDGET) + 1) * size_of::<Vec<i32>>(),
        Fill::DenseFallback => assert!(matches!(
            plan.clone().compact().fill_within(limit - 1, &stop),
            Err(BuildError::Refused(Refusal::TooLarge))
        )),
    }
    PEAK.set(live());
    let table = match fill {
        Fill::Dense => {
            let reserved = plan.reserve().unwrap();
            drop(plan);
            reserved.fill(&stop).unwrap()
        }
        Fill::Packed | Fill::DenseFallback => plan.compact().fill_within(limit, &stop).unwrap(),
    };
    let peak = PEAK.get() - start + estimate.shared_bytes;
    let position = Position {
        node: (),
        budget: BUDGET.into(),
        demand: 0,
    };
    assert_eq!(
        table.bound(position),
        Bound::AtMost(i32::from(BUDGET) / cost)
    );
    assert_eq!(table.own_bytes(), estimate.own_bytes);
    peak - limit
}

#[test]
fn both_fills_count_the_layers_read_at_peak() {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    pool.install(|| {
        uncounted_at_peak(1, Fill::Packed);
        let fixed = uncounted_at_peak(1, Fill::Packed);
        assert!(fixed < 300, "{fixed}");
        assert_eq!(uncounted_at_peak(100, Fill::Packed), fixed);
        for cost in [1, 100] {
            assert_eq!(uncounted_at_peak(cost, Fill::Dense), fixed);
            assert_eq!(uncounted_at_peak(cost, Fill::DenseFallback), fixed);
        }
    });
}

#[test]
fn a_late_refusal_reuses_the_same_plan_for_a_dense_table() {
    const BUDGET: u16 = 128;
    let stop = AtomicFlag::new();
    let graph = Graph::explore(0u8, 32, &stop, |node, out| out.to((node + 1) % 32, ())).unwrap();
    // Every earlier layer must stay dense until the last move can read it.
    let rule = all(&graph)
        .budget(BUDGET)
        .max_plus(|moves, left, value| {
            one() + moves.best(|a| a.gain * value(a.to, left - i32::from(BUDGET)))
        })
        .unwrap();
    let shape = rule
        .layout(&Scratch {
            bytes: 1 << 20,
            stop: &stop,
        })
        .unwrap();
    let plan = shape.earns(Points, |_| 1).unwrap();
    let size = plan.estimate();
    let headers = (usize::from(BUDGET) + 1) * size_of::<Vec<i32>>();
    let packed = plan
        .clone()
        .compact()
        .fill_within(size.peak_bytes + headers, &stop)
        .unwrap();
    assert!(packed.own_bytes() < size.own_bytes);
    let fallback = plan.compact().fill_within(size.peak_bytes, &stop).unwrap();
    assert_eq!(fallback.own_bytes(), size.own_bytes);
    for budget in 0..=BUDGET {
        let pos = Position {
            node: 0,
            budget: budget.into(),
            demand: 0,
        };
        assert_eq!(
            fallback.bound(pos),
            Bound::AtMost(i32::from(budget == BUDGET))
        );
        assert_eq!(fallback.bound(pos), packed.bound(pos));
    }
}
