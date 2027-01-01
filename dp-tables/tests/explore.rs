use dp_tables::{
    AtomicFlag, BuildError, Graph, GraphBuilder,
    Outcomes::{self, Single, Worst},
    Refusal,
    memory::{Buffer, MemoryBudget, OutOfMemory},
};
use rayon::ThreadPoolBuilder;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Explore with the same closure for all batches.
fn explore_batches<I: IntoIterator<Item = Outcomes<(u32, ())>>>(
    limit: usize,
    stop: &AtomicFlag,
    expand: impl Fn(u32) -> I + Sync,
) -> Result<Graph<u32, ()>, BuildError> {
    let mut graph = GraphBuilder::new(0, limit, &MemoryBudget::unlimited(), stop)?;
    while let Some(batch) = graph.next_batch() {
        batch.expand(&expand)?;
    }
    Ok(graph.finish()?)
}

fn moves(node: u8) -> Vec<Outcomes<(u8, u8)>> {
    match node {
        0 => vec![Single((8, 1)), Worst([(3, 2), (8, 3)]), Single((0, 4))],
        8 => vec![Single((2, 5)), Single((2, 6)), Single((9, 7))],
        3 => vec![Worst([(9, 8), (4, 9)])],
        4 => vec![Single((0, 10))],
        _ => Vec::new(),
    }
}

#[test]
fn both_explorers_preserve_discovery_and_move_order_at_the_limit() {
    let stop = AtomicFlag::new();
    let order = [0, 8, 3, 2, 9, 4];
    let serial = Graph::explore(
        0,
        order.len(),
        &MemoryBudget::unlimited(),
        &stop,
        |node, out| {
            for m in moves(node) {
                match m {
                    Single((to, edge)) => out.to(to, edge),
                    Worst(pair) => out.worst_of(pair),
                }
            }
            if node == 0 {
                out.to(8, 1);
            }
        },
    )
    .unwrap();
    let memory = MemoryBudget::unlimited();
    let mut parallel = GraphBuilder::new(0, order.len(), &memory, &stop).unwrap();
    while let Some(batch) = parallel.next_batch() {
        batch.expand(moves).unwrap();
    }
    for graph in [serial, parallel.finish().unwrap()] {
        assert_eq!(graph.node_count(), order.len());
        for ((&node, row), expected) in graph.nodes().zip(order) {
            assert_eq!(node, expected);
            let row = row.map(|m| m.map(|(&to, &edge)| (to, edge)));
            assert_eq!(row.collect::<Vec<_>>(), moves(node), "moves of {node}");
        }
    }
}

#[test]
fn nodes_that_several_threads_find_have_the_same_numbers_as_without_threads() {
    let moves = |node: u32| {
        (0..=node % 7).map(move |i| {
            let to = (node * 7 + i) % 10_000 + 1;
            if i % 3 == 0 {
                Single((to, i))
            } else {
                // The node before is often the one that the last move leads to.
                Worst([(to - 1, i), ((node + 31 * i) % 10_000, node)])
            }
        })
    };
    // Without a `GraphBuilder`, because all graphs of this crate share its code.
    let mut nodes = vec![1];
    let mut rows = Vec::new();
    while let Some(&node) = nodes.get(rows.len()) {
        for outcomes in moves(node) {
            outcomes.map(|(to, _)| {
                if !nodes.contains(&to) {
                    nodes.push(to);
                }
            });
        }
        rows.push((node, moves(node).collect::<Vec<_>>()));
    }
    assert!(nodes.len() > 5_000);
    let stop = AtomicFlag::new();
    let memory = MemoryBudget::unlimited();
    let check = |graph: Graph<u32, u32>| {
        let found = graph.nodes().map(|(&node, row)| {
            let row = row.map(|outcomes| outcomes.map(|(&to, &edge)| (to, edge)));
            (node, row.collect())
        });
        assert!(found.eq(rows.iter().cloned()));
    };
    let serial = Graph::explore(1, nodes.len(), &memory, &stop, |node, out| {
        for m in moves(node) {
            match m {
                Single((to, edge)) => out.to(to, edge),
                Worst(pair) => out.worst_of(pair),
            }
        }
    });
    check(serial.unwrap());
    for threads in [1, 4] {
        let pool = ThreadPoolBuilder::new().num_threads(threads).build();
        pool.unwrap().install(|| {
            let mut graph = GraphBuilder::new(1, nodes.len(), &memory, &stop).unwrap();
            while let Some(batch) = graph.next_batch() {
                batch.expand(moves).unwrap();
            }
            check(graph.finish().unwrap());

            // The same moves, but each edge has the position of its value.
            let mut graph = GraphBuilder::new(1, nodes.len(), &memory, &stop).unwrap();
            while let Some(batch) = graph.next_batch() {
                let expand = |node, values: &mut Buffer<u32>| {
                    let mut row = Vec::new();
                    for outcomes in moves(node) {
                        let mut position = |(to, value)| {
                            values.push_or_grow(value)?;
                            Ok::<_, OutOfMemory>((to, values.len() - 1))
                        };
                        row.push(match outcomes {
                            Single(a) => Single(position(a)?),
                            Worst([a, b]) => Worst([position(a)?, position(b)?]),
                        });
                    }
                    Ok(row)
                };
                batch.expand_with_items(expand).unwrap();
            }
            let (graph, values) = graph
                .finish_with_items(|position, before| before + position)
                .unwrap();
            let edges = graph.nodes().flat_map(|(_, row)| row);
            let edges = edges.flat_map(|outcomes| match outcomes {
                Single((_, &edge)) => vec![edge],
                Worst([(_, &a), (_, &b)]) => vec![a, b],
            });
            assert!(edges.eq(0..values.len()));
            let expected = rows.iter().flat_map(|(_, row)| row);
            let expected = expected.flat_map(|outcomes| match *outcomes {
                Single((_, value)) => vec![value],
                Worst([(_, a), (_, b)]) => vec![a, b],
            });
            assert!(values.iter().copied().eq(expected));
        });
    }
}

#[test]
fn the_root_counts_towards_the_limit() {
    let stop = AtomicFlag::new();
    let memory = MemoryBudget::unlimited();
    let serial = Graph::<(), ()>::explore((), 0, &memory, &stop, |_, _| unreachable!());
    let refused = Some(BuildError::Refused(Refusal::TooManyNodes));
    assert_eq!(serial.err(), refused);
    let batches = GraphBuilder::<(), ()>::new((), 0, &memory, &stop);
    assert_eq!(batches.err(), refused);
}

#[test]
fn the_second_outcome_can_exceed_the_node_limit() {
    let graph = Graph::explore(
        0,
        2,
        &MemoryBudget::unlimited(),
        &AtomicFlag::new(),
        |_, out| {
            out.worst_of([(1, ()), (2, ())]);
        },
    );
    assert_eq!(
        graph.err(),
        Some(BuildError::Refused(Refusal::TooManyNodes))
    );
}

#[test]
fn a_batch_can_exceed_the_node_limit() {
    let row = |_| (1..=10_000).map(|child| Single((child, ())));
    for limit in [1, 10_000] {
        let graph = explore_batches(limit, &AtomicFlag::new(), row);
        assert_eq!(
            graph.err(),
            Some(BuildError::Refused(Refusal::TooManyNodes))
        );
    }
    let graph = explore_batches(10_001, &AtomicFlag::new(), row);
    assert_eq!(graph.unwrap().node_count(), 10_001);
}

#[test]
fn a_large_level_has_several_batches() {
    let stop = AtomicFlag::new();
    let mut graph = GraphBuilder::new(0, usize::MAX, &MemoryBudget::unlimited(), &stop).unwrap();
    let mut sizes = Vec::new();
    let mut nodes = Vec::new();
    while let Some(batch) = graph.next_batch() {
        sizes.push(batch.nodes().len());
        nodes.extend_from_slice(batch.nodes());
        let row = |node| if node == 0 { 1..10_001 } else { 0..0 };
        batch
            .expand(|node| row(node).map(|to| Single((to, ()))))
            .unwrap();
    }
    assert_eq!(graph.finish().unwrap().node_count(), 10_001);
    assert_eq!(sizes, [1, 4096, 4096, 1808]);
    assert!(nodes.into_iter().eq(0..10_001));
}

#[test]
fn a_dropped_batch_is_returned_again() {
    let stop = AtomicFlag::new();
    let mut graph = GraphBuilder::new(7, 1, &MemoryBudget::unlimited(), &stop).unwrap();
    let _ = graph.next_batch();
    let batch = graph.next_batch().unwrap();
    assert_eq!(batch.nodes(), [7]);
    batch.expand(|_| [Single((7, ()))]).unwrap();
    assert!(graph.next_batch().is_none());
}

#[test]
#[should_panic(expected = "a node is not expanded")]
fn a_graph_with_unexpanded_nodes_does_not_finish() {
    let stop = AtomicFlag::new();
    GraphBuilder::<_, ()>::new(0, 1, &MemoryBudget::unlimited(), &stop)
        .unwrap()
        .finish()
        .unwrap();
}

#[test]
fn a_graph_cannot_be_used_after_an_error_and_frees_its_memory() {
    const BYTES: usize = 16 << 10;
    let stop = AtomicFlag::new();
    // The first has no room for the children, and the second is refused before the row.
    for (children, refuse) in [(1..10_000, false), (1..2, true)] {
        let memory = MemoryBudget::new(BYTES);
        let mut graph = GraphBuilder::new(0, usize::MAX, &memory, &stop).unwrap();
        let batch = graph.next_batch().unwrap();
        let result = batch.expand_with_items(|_, _: &mut Buffer<()>| {
            if refuse {
                Err(OutOfMemory)
            } else {
                Ok(children.clone().map(|to| Single((to, ()))))
            }
        });
        assert_eq!(result, Err(BuildError::Refused(Refusal::OutOfMemory)));
        assert!(catch_unwind(AssertUnwindSafe(|| graph.next_batch().is_some())).is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| graph.finish())).is_err());
        assert_eq!(memory.left(), BYTES);
    }
}

#[test]
fn a_batch_without_enough_memory_frees_what_it_found() {
    let stop = AtomicFlag::new();
    let [mut refused, mut expanded] = [0; 2];
    // Each step of the expansion is the first one without enough memory for some of the budgets.
    for bytes in (1 << 10..32 << 10).step_by(64) {
        let memory = MemoryBudget::new(bytes);
        let mut graph = GraphBuilder::new(0, usize::MAX, &memory, &stop).unwrap();
        let batch = graph.next_batch().unwrap();
        match batch.expand(|_| (1..300).map(|to| Single((to, ())))) {
            Ok(()) => expanded += 1,
            Err(error) => {
                assert_eq!(error, Refusal::OutOfMemory.into());
                assert!(catch_unwind(AssertUnwindSafe(|| graph.next_batch().is_some())).is_err());
                refused += 1;
            }
        }
        drop(graph);
        assert_eq!(memory.left(), bytes);
    }
    assert!(refused > 50 && expanded > 50, "{refused} {expanded}");
}

#[test]
#[should_panic(expected = "an earlier batch returned an error")]
fn a_graph_does_not_finish_after_an_interruption_even_with_all_moves() {
    let stop = AtomicFlag::new();
    let mut graph = GraphBuilder::new(0, 1, &MemoryBudget::unlimited(), &stop).unwrap();
    let result = graph.next_batch().unwrap().expand(|_| {
        stop.set();
        [Single((0, ()))]
    });
    assert_eq!(result, Err(BuildError::Interrupted));
    graph.finish().unwrap();
}

#[test]
fn an_interrupted_batch_expands_nothing() {
    let stop = AtomicFlag::new();
    let mut graph = GraphBuilder::<_, ()>::new(0, 1, &MemoryBudget::unlimited(), &stop).unwrap();
    let batch = graph.next_batch().unwrap();
    stop.set();
    let result = batch.expand(|_| -> [_; 0] { unreachable!() });
    assert_eq!(result, Err(BuildError::Interrupted));
}

#[test]
fn a_node_above_the_limit_needs_no_memory() {
    let stop = AtomicFlag::new();
    let expand = |limit, bytes| {
        let mut graph = GraphBuilder::new(0, limit, &MemoryBudget::new(bytes), &stop)?;
        let batch = graph.next_batch().unwrap();
        batch.expand(|_| (1..8).map(|to| Single((to, ()))))
    };
    // The map of the nodes is full with 7 of them. Some budgets have room for everything except a larger
    // map.
    assert!((0..1 << 12).any(|bytes| {
        expand(7, bytes) == Err(BuildError::Refused(Refusal::TooManyNodes))
            && expand(8, bytes) == Err(BuildError::Refused(Refusal::OutOfMemory))
    }));
}

#[test]
fn interruption_takes_priority_over_the_node_limit_in_the_same_row() {
    let stop = AtomicFlag::new();
    let serial = Graph::explore(0, 1, &MemoryBudget::unlimited(), &stop, |_, moves| {
        moves.to(1, ());
        stop.set();
    });
    assert_eq!(serial.err(), Some(BuildError::Interrupted));

    stop.clear();
    let parallel = explore_batches(1, &stop, |_| {
        stop.set();
        [Single((1, ()))]
    });
    assert_eq!(parallel.err(), Some(BuildError::Interrupted));
}

#[test]
fn interruption_on_the_last_row_is_reported() {
    let stop = AtomicFlag::new();
    let serial =
        Graph::<(), ()>::explore((), 1, &MemoryBudget::unlimited(), &stop, |(), _| stop.set());
    assert_eq!(serial.err(), Some(BuildError::Interrupted));

    stop.clear();
    let parallel = explore_batches(1, &stop, |_| {
        stop.set();
        []
    });
    assert_eq!(parallel.err(), Some(BuildError::Interrupted));
}

/// The root has 100 children, so several tasks of `Batch::expand` share the next level.
fn expand_second_level(
    limit: usize,
    memory: &MemoryBudget,
    stop: &AtomicFlag,
    row: impl Fn(u32) -> std::ops::Range<u32> + Sync,
) -> Result<(), BuildError> {
    let mut graph = GraphBuilder::new(0, limit, memory, stop).unwrap();
    let root = graph.next_batch().unwrap();
    root.expand(|_| (1..101).map(|to| Single((to, ()))))
        .unwrap();
    let batch = graph.next_batch().unwrap();
    assert_eq!(batch.nodes().len(), 100);
    let result = batch.expand(|node| row(node).map(|to| Single((to, ()))));
    if result.is_err() {
        assert!(catch_unwind(AssertUnwindSafe(|| graph.next_batch().is_some())).is_err());
    }
    result
}

#[test]
fn a_late_task_can_exceed_the_node_limit() {
    let (memory, stop) = (MemoryBudget::new(1 << 20), AtomicFlag::new());
    // Only node 90 has children that the graph does not know.
    let row = |node| if node == 90 { 100..103 } else { 1..3 };
    let expand = |limit| expand_second_level(limit, &memory, &stop, row);
    assert_eq!(expand(103), Ok(()));
    let too_many = BuildError::Refused(Refusal::TooManyNodes);
    assert_eq!(expand(102), Err(too_many));
    assert_eq!(memory.left(), 1 << 20);
}

#[test]
fn interruption_inside_expand_takes_priority_over_the_node_limit() {
    let (memory, stop) = (MemoryBudget::new(1 << 20), AtomicFlag::new());
    for limit in [101, 1000] {
        stop.clear();
        let result = expand_second_level(limit, &memory, &stop, |node| {
            if node == 50 {
                stop.set();
            }
            node..node + 10
        });
        assert_eq!(result, Err(BuildError::Interrupted));
        assert_eq!(memory.left(), 1 << 20);
    }
}
