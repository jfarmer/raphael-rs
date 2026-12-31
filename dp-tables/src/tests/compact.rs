use super::*;

#[test]
fn a_plan_can_describe_more_than_u32_max_cells() {
    let stop = AtomicFlag::new();
    let graph = Graph::explore(0_u8, 256, &stop, |node, out| {
        out.to(node.wrapping_add(1), ());
    })
    .unwrap();
    let shape = graph
        .costs_by_least(
            Scope::Everything(255),
            Complete::WithLeftovers,
            |_, _, _| Cost::new(1),
        )
        .unwrap()
        .covers(u16::MAX, &scratch(&stop), |_| Cover::new(1, End::Allowed))
        .unwrap();
    let plan = shape.earns(Points, |_| 0).unwrap();
    assert_eq!(shape.cells_per_budget(), 1_u64 << 24);
    assert_eq!(plan.estimate().cells, 1_u64 << 32);
    assert_eq!(
        shape.cell_bytes::<Points>(NonZeroUsize::MIN),
        usize::try_from(1_u64 << 34).unwrap_or(usize::MAX)
    );
}

#[test]
fn a_group_can_exceed_the_address_space_before_allocation() {
    use crate::layout::{Layout, Strip};
    let layout = Layout::new(
        std::iter::once((Strip::up_to(65_535), 65_536)),
        NonZeroUsize::MIN,
    );
    assert_eq!(layout.group_cells().next(), Some(1_u64 << 32));
}

#[test]
fn compact_matches_dense_with_refunds_and_shared_layers() {
    let stop = AtomicFlag::new();
    for_random_shapes(87, 45, |graph, shape| {
        let plan = shape.earns(Capped { cap: 100 }, |e| e.scores[0]).unwrap();
        for amounts in 1..=3 {
            let shared = plan
                .clone()
                .share_budgets(NonZeroUsize::new(amounts).unwrap());
            let dense = fill(&shared);
            let compact = shared.compact().fill_within(usize::MAX, &stop).unwrap();
            for position in all_positions(graph) {
                assert_eq!(
                    compact.bound(position),
                    dense.bound(position),
                    "{position:?}"
                );
                let Some(place) = dense.place(graph.find(&position.node).unwrap()) else {
                    continue;
                };
                let Position { budget, demand, .. } = position;
                let expected = dense.bound_at(at(place, budget, demand), -1);
                assert_eq!(compact.bound_at(at(place, budget, demand), -1), expected);
                assert_eq!(compact.row(place, budget).bound(demand, -1), expected);
            }
        }
    });
}

#[test]
fn growing_restores_the_fill_window_and_the_same_walk() {
    let stop = AtomicFlag::new();
    let graph = Problem(vec![vec![
        Outcomes::Single(Edge {
            covers: 35,
            ..step(0, -13)
        }),
        Outcomes::Worst([
            Edge {
                covers: 17,
                ..step(0, 27)
            },
            Edge {
                covers: 15,
                ..step(0, 36)
            },
        ]),
        Outcomes::Single(Edge {
            spends: 3,
            needs: 3,
            covers: 60,
            ..step(0, 98)
        }),
    ]])
    .graph();
    let costed = graph
        .costs_by_least(Scope::Everything(21), Complete::Exactly, |_, e, _| e.cost())
        .unwrap();
    let shape = costed.covers(193, &scratch(&stop), Edge::cover).unwrap();
    let plan = shape.earns(Points, |e| e.scores[0]).unwrap();
    let mut dense = plan.clone().into_growing();
    dense.extend_to(21, &stop).unwrap();
    let mut compact = plan.compact().into_growing();
    for (shorten, extend) in [(0, 10), (6, 21), (4, 17), (2, 21)] {
        compact.shorten_to(shorten);
        stop.set();
        assert_eq!(
            compact.extend_to(extend, &stop),
            Err(BuildError::Interrupted)
        );
        stop.clear();
        compact.extend_to(extend, &stop).unwrap();
        let place = shape.place(graph.find(&0).unwrap()).unwrap();
        for budget in 0..=i32::from(extend) {
            let lanes = [0, 1, 31, 32, 63, 64, 192, 193];
            let expected = dense.row(place, budget).cells_x8(lanes);
            let row = compact.row(place, budget);
            assert_eq!(row.cells_x8(lanes), expected);
            for (demand, value) in lanes.into_iter().zip(expected) {
                assert_eq!(row.cells_x8([demand; 8]), [value; 8]);
            }
            for demand in -1..=194 {
                let start = at(0, budget, demand);
                assert_eq!(compact.table().bound(start), dense.table().bound(start));
                if (0..=193).contains(&demand) {
                    let edges = |w: crate::Walk| w.edges(&graph).copied().collect::<Vec<_>>();
                    assert_eq!(
                        compact.best_walk(start).map(edges),
                        dense.best_walk(start).map(edges)
                    );
                }
            }
        }
    }
    assert!(compact.own_bytes() < dense.own_bytes());
    assert_eq!(compact.filled_cells(), dense.filled_cells());
    assert_eq!(compact.update_count(), dense.update_count());
}

#[test]
fn compact_can_fit_below_the_dense_size_or_refuse() {
    let stop = AtomicFlag::new();
    let graph = Problem(vec![vec![Outcomes::Single(step(0, 7))]]).graph();
    let shape = graph
        .costs_by_least(Scope::Everything(50), Complete::WithLeftovers, |_, e, _| {
            e.cost()
        })
        .unwrap()
        .covers(4096, &scratch(&stop), Edge::cover)
        .unwrap();
    let plan = shape.earns(Points, |e| e.scores[0]).unwrap();
    let budget = plan.estimate().own_bytes / 3;
    assert!(matches!(
        plan.clone().compact().fill_within(0, &stop),
        Err(BuildError::Refused(Refusal::TooLarge))
    ));
    stop.set();
    assert!(matches!(
        plan.clone().compact().fill_within(budget, &stop),
        Err(BuildError::Interrupted)
    ));
    stop.clear();
    let compact = plan.compact().fill_within(budget, &stop).unwrap();
    assert!(compact.own_bytes() < budget);
    assert_eq!(compact.bound(at(0, 50, 50)), Bound::AtMost(350));
    assert_eq!(compact.bound(at(0, 50, 51)), Bound::NoWalk);
}

#[test]
fn one_lookup_batch_can_span_dense_and_packed_groups() {
    let stop = AtomicFlag::new();
    let graph = Problem(vec![vec![
        Outcomes::Single(step(0, 1)),
        Outcomes::Single(Edge {
            covers: 0,
            ..step(0, 2)
        }),
    ]])
    .graph();
    let shape = graph
        .costs_by_least(
            Scope::Everything(288),
            Complete::WithLeftovers,
            |_, e, _| e.cost(),
        )
        .unwrap()
        .covers(255, &scratch(&stop), Edge::cover)
        .unwrap();
    let plan = shape
        .earns(Capped { cap: 1000 }, |edge| edge.scores[0])
        .unwrap()
        .share_budgets(NonZeroUsize::new(2).unwrap());
    let dense = fill(&plan);
    let compact = plan.compact().fill_within(usize::MAX, &stop).unwrap();
    assert!(compact.own_bytes() < dense.own_bytes());
    assert_eq!(compact.bound(at(0, 2, 3)), Bound::NoWalk);
    assert_eq!(compact.bound(at(0, 288, 255)), Bound::AtMost(321));
    let place = shape.place(graph.find(&0).unwrap()).unwrap();
    let budgets = [-1, 0, 2, 31, 128, 255, 288, 289];
    for d in -1..=256 {
        let expected = budgets.map(|b| dense.bound_at(at(place, b, d), -1));
        assert_eq!(compact.upper8([place; 8], budgets, [d; 8], -1), expected);
        let rows = budgets.map(|b| compact.row(place, b).bound(d, -1));
        assert_eq!(rows, expected);
    }
}
