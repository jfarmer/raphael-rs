use super::*;
use crate::{all, one_if, per_node};

#[test]
fn equal_budgets_can_have_different_last_layers() {
    let stop = AtomicFlag::new();
    let graph = Graph::explore(0, 2, &stop, |node, out| {
        out.to(1, if node == 0 { 3 } else { 1 });
    })
    .unwrap();
    let table = per_node(&graph, |_| 5)
        .fill_order(|node, b| b + if node == 0 { 0 } else { 2 })
        .max_plus(|moves, b, value| {
            moves.best(|a| a.gain * (value(a.to, b - *a.edge) + one_if(true)))
        })
        .unwrap()
        .layout(&scratch(&stop))
        .unwrap()
        .earns(Capped { cap: 10 }, |_| 1)
        .unwrap()
        .fill_compact(&stop, |_| 10)
        .unwrap();
    assert_eq!(table.bound(at(0, 5, 0)), Bound::AtMost(3));
    assert_eq!(table.bound(at(1, 5, 0)), Bound::AtMost(5));
    assert_eq!(table.bound(at(1, 6, 0)), Bound::Unknown);
}

#[test]
fn compact_rows_match_dense_across_mask_and_chunk_boundaries() {
    let stop = AtomicFlag::new();
    let mut rng = StdRng::seed_from_u64(87);
    let graph = Graph::explore(0_usize, 259, &stop, |node, out| {
        if node < 258 {
            out.include(node + 1);
        }
        for _ in 0..rng.random_range(0..=6) {
            let edge = Edge {
                needs: rng.random_range(1..=5),
                spends: rng.random_range(1..=3),
                covers: rng.random_range(0..=65),
                to: rng.random_range(0..259),
                ends: rng.random(),
                scores: [rng.random_range(-3..=15); 4],
            };
            out.to(edge.to, edge);
        }
    })
    .unwrap();
    for demand in [0, 15, 16, 31, 64, 69] {
        let plan = per_node(&graph, |node| (node % 9) as u16)
            .demand(demand)
            .max_plus(|moves, b, d, value| {
                moves.best(|a| {
                    let left = b.require(a.edge.needs) - a.edge.spends;
                    let need = d.saturating_sub(a.edge.covers);
                    a.gain * (value(a.to, left, need) + one_if(need.is_zero() & a.edge.ends))
                })
            })
            .unwrap()
            .layout(&scratch(&stop))
            .unwrap()
            .earns(Capped { cap: 35 }, |e| e.scores[0])
            .unwrap();
        let dense = plan.reserve().unwrap().fill(&stop).unwrap();
        let exact = plan.clone().fill_compact(&stop, |_| 35).unwrap();
        let loose = plan.fill_compact(&stop, |n| (n % 21) as i32).unwrap();
        for node in 0..graph.node_count() {
            let place = exact.place(&node).unwrap();
            for budget in -1..=9 {
                for d in -1..=demand + 1 {
                    let p = at(node, budget, d);
                    let bound = dense.bound(p);
                    assert_eq!(exact.bound(p), bound, "{p:?}");
                    let fast = at(place, budget, d);
                    assert_eq!(exact.bound_at(fast, -1), dense.bound_at(fast, -1), "{p:?}");
                    match (bound, loose.bound(p)) {
                        (Bound::AtMost(a), Bound::AtMost(b)) => assert!(a <= b),
                        (a, b) => assert_eq!(a, b),
                    }
                }
            }
        }
    }
}

#[test]
fn saturated_tails_are_visible_to_later_moves_and_direct_lookups() {
    let stop = AtomicFlag::new();
    let graph = Graph::explore(0, 2, &stop, |node, out| {
        out.to(1, if node == 0 { (4, 1) } else { (1, 5) });
    })
    .unwrap();
    let plan = all(&graph)
        .budget(200)
        .demand(1)
        .max_plus(|moves, budget, demand, score| {
            moves.best(|a| {
                let need = demand.saturating_sub(1);
                a.gain * (score(a.to, budget - a.edge.0, need) + one_if(need.is_zero()))
            })
        })
        .unwrap()
        .layout(&scratch(&stop))
        .unwrap()
        .earns(Capped { cap: 20 }, |edge| edge.1)
        .unwrap();
    let table = plan
        .fill_compact(&stop, |&node| if node == 0 { 20 } else { 5 })
        .unwrap();
    assert_eq!(table.bound(at(1, 0, 1)), Bound::NoWalk);
    assert_eq!(table.bound(at(1, 2, 1)), Bound::AtMost(20));
    assert_eq!(table.bound(at(0, 4, 1)), Bound::AtMost(1));
    assert_eq!(table.bound(at(0, 5, 1)), Bound::AtMost(20));
    assert_eq!(table.bound(at(0, 200, 1)), Bound::AtMost(20));
    assert_eq!(table.bound(at(0, 201, 1)), Bound::Unknown);
}

#[test]
fn a_partial_row_keeps_harder_demands_and_saturates_the_rest() {
    let stop = AtomicFlag::new();
    let graph = Graph::explore(0, 2, &stop, |node, out| {
        if node == 0 {
            out.to(1, (0, 1));
        } else {
            for action in [(1, 9), (2, 5), (3, 2)] {
                out.to(1, action);
            }
        }
    })
    .unwrap();
    let plan = all(&graph)
        .budget(2)
        .demand(4)
        .max_plus(|moves, budget, demand, score| {
            moves.best(|a| {
                let need = demand.saturating_sub(a.edge.0);
                a.gain * (score(a.to, budget - 1, need) + one_if(need.is_zero()))
            })
        })
        .unwrap()
        .layout(&scratch(&stop))
        .unwrap()
        .earns(Capped { cap: 20 }, |edge| edge.1)
        .unwrap();
    let exact = plan.clone().fill_compact(&stop, |_| 20).unwrap();
    let compact = plan
        .fill_compact(&stop, |&n| if n == 1 { 5 } else { 20 })
        .unwrap();
    assert!(compact.stored_words() < exact.stored_words());
    assert_eq!(compact.bound(at(1, 1, 4)), Bound::NoWalk);
    assert_eq!(compact.bound(at(1, 1, 3)), Bound::AtMost(2));
    assert_eq!(compact.bound(at(1, 1, 2)), Bound::AtMost(20));
    assert_eq!(compact.bound(at(1, 1, 1)), Bound::AtMost(20));
    assert_eq!(compact.bound(at(0, 2, 3)), Bound::AtMost(3));
    assert_eq!(compact.bound(at(0, 2, 2)), Bound::AtMost(20));
}

#[test]
fn compact_fill_rejects_unsupported_layouts_and_honors_interruption() {
    let stop = AtomicFlag::new();
    let graph = Problem(vec![vec![Outcomes::Single(step(0, 1))]]).graph();
    let plan = all(&graph)
        .budget(3)
        .max_plus(|moves, b, value| moves.best(|a| a.gain * (value(a.to, b - 1) + one_if(true))))
        .unwrap()
        .layout(&scratch(&stop))
        .unwrap()
        .earns(Capped { cap: 9 }, |_| 2)
        .unwrap();
    let shared = plan.clone().share_budgets(NonZeroUsize::new(2).unwrap());
    assert_eq!(
        shared.fill_compact(&stop, |_| 9).err(),
        Some(Refusal::UnsupportedCompactLayout.into())
    );
    stop.set();
    assert_eq!(
        plan.fill_compact(&stop, |_| 9).err(),
        Some(BuildError::Interrupted)
    );
}
