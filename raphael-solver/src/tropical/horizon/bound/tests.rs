use super::*;
use crate::SolverSettings;
use crate::actions::{ActionCombo, FULL_SEARCH_ACTIONS, use_action_combo};
use crate::tropical::{
    CraftSettings,
    graph::{LossLevel, Node},
    horizon::Label,
    tests::settings,
};
use crate::tropical::{shared_action::SharedAction, state_block::StateBlock};
use rand::{Rng, SeedableRng, rngs::StdRng, seq::IndexedRandom};

pub(super) fn graph(s: SolverSettings, axis: Axis, heart: Heart) -> Graph {
    let s = CheckedSettings::new(s).unwrap();
    let mut g = Graph::compile(s, axis, &AtomicFlag::new()).unwrap();
    if heart == Heart::Exact && g.split_nodes().is_some() {
        g.split_heart();
    }
    g
}

fn row(table: &PriceTable, k: usize, node: NodeId) -> Vec<MaxPlus<i32>> {
    let row = table.row(k, node);
    let columns = 0..table.table.values().layout().needed(k).width();
    columns.map(|column| value(row, column)).collect()
}

/// The number of values of each length.
fn size(table: &PriceTable) -> usize {
    table.table.values().layout().filled_cells(0)
}

#[test]
fn a_tick_covers_repairs_and_active_great_strides() {
    let mut s = settings(&[Action::GreatStrides, Action::MasterMend]);
    // Enough for Master's Mend to restore durability to more than a node starts with.
    s.simulator_settings.max_durability = 1000;
    let g = graph(s, Axis::Progress, Heart::Priced);
    // The start, a node without effects and a node with Great Strides.
    let moves: Vec<_> = g.edges.iter().map(|row| row.single.len()).collect();
    assert_eq!(moves, [1, 1, 0]);
}

#[test]
fn find_ignores_effects_that_neither_bound_distinguishes() {
    let g = graph(
        settings(&[Action::GreatStrides]),
        Axis::Progress,
        Heart::Priced,
    );
    let find = |effects| {
        g.nodes.find(Node {
            effects,
            loss: LossLevel::NONE,
        })
    };
    let e = Effects::new()
        .with_special_quality_state(SpecialQualityState::Normal)
        .with_great_strides(3);
    assert!(find(e).is_some());
    for other in [
        e.with_manipulation(8),
        e.with_trained_perfection_active(true),
        e.with_trained_perfection_available(true),
        e.with_muscle_memory(5),
        e.with_great_strides(1),
    ] {
        assert_eq!(find(other), find(e), "{other:?}");
    }
}

#[test]
fn price_plan_accounts_for_length_zero_and_keeps_the_last_price() {
    assert!(PricePlan::new(30).is_none());
    for (layers, prices, last) in [
        (31, 1, 30),
        (50, 1, 49),
        (62, 2, 60),
        (93, 3, 45),
        (203, 6, 39),
    ] {
        let plan = PricePlan::new(layers).unwrap();
        assert_eq!(plan.price_limit(30), prices);
        assert_eq!(plan.extended_horizon(prices), last);
        assert!(plan.price_limit(usize::from(last)) >= (prices - 1).max(1));
    }
}

#[test]
fn continue_after_every_initial_length_is_excluded() {
    use Action::*;
    let mut s = settings(&[BasicSynthesis, BasicTouch, ImmaculateMend]);
    let sim = &mut s.simulator_settings;
    sim.max_cp = 1000;
    sim.max_durability = 100;
    sim.base_progress = 100;
    sim.max_quality = 50;
    let stop = AtomicFlag::new();
    for progress in [120, 3600] {
        s.simulator_settings.max_progress = progress;
        let checked = HorizonSettings::new(CraftSettings::new(s).unwrap());
        let mut stats = Statistics::default();
        let bound = Bound::build(checked, Axis::Progress, |_| false, &stop, &mut stats)
            .unwrap()
            .unwrap();
        if progress == 120 {
            assert_eq!(*bound.candidate_lengths.start(), 2);
        } else {
            // Thirty Basic Syntheses leave no step for quality.
            assert!(*bound.candidate_lengths.start() > DEFAULT_HORIZON);
            assert!(!bound.candidate_lengths.is_empty());
        }
    }
}

#[test]
fn drop_the_oldest_price_only_when_a_length_needs_its_memory() {
    let g = graph(
        settings(&[Action::BasicSynthesis]),
        Axis::Progress,
        Heart::Priced,
    );
    let stop = AtomicFlag::new();
    let mut stats = Statistics::default();
    let price = |cp| Prices {
        cp,
        ..Prices::default()
    };
    let mut prices = PriceTables::new(&g, PricePlan::new(203).unwrap()).unwrap();
    for cp in 0..6 {
        prices.add(price(cp)).unwrap();
    }
    // Six tables of 33 layers fit in 203 layers. Six of 34 do not.
    for (end, oldest) in [(30, 0), (32, 0), (33, 1), (39, 1), (40, 2)] {
        prices.extend_to(end, &stop, &mut stats, |_| true).unwrap();
        assert!(prices.tables.iter().map(|t| t.price.cp).eq(oldest..6));
        for table in &prices.tables {
            assert_eq!(table.table.values().count(), end + 1);
        }
    }
}

// `next_layer` must keep every length that the layer reads, and `prepare` must fill the others
// again.
#[test]
fn freed_lengths_do_not_change_the_bound() {
    let mut rng = StdRng::seed_from_u64(0);
    let stop = AtomicFlag::new();
    for (axis, adversarial) in [
        (Axis::Progress, false),
        (Axis::Quality, false),
        (Axis::Quality, true),
    ] {
        let mut s = settings(&[]);
        s.simulator_settings.allowed_actions = ActionMask::all();
        s.simulator_settings.max_progress = 1000;
        s.simulator_settings.max_quality = 1000;
        s.simulator_settings.adversarial = adversarial;
        let sim = s.simulator_settings;
        let checked = HorizonSettings::new(CraftSettings::new(s).unwrap());
        let mut stats = Statistics::default();
        let mut freed = Bound::build(checked, axis, |_| false, &stop, &mut stats)
            .unwrap()
            .unwrap();
        let mut full = Bound::build(checked, axis, |_| false, &stop, &mut stats)
            .unwrap()
            .unwrap();
        let (mut live, mut total) = (0, 0);
        for horizon in (14..=16).filter_map(NonZeroU8::new) {
            let mut expected = full.prepare(horizon, &stop, &mut stats).unwrap();
            let mut layers = freed.prepare(horizon, &stop, &mut stats).unwrap();
            let mut left = usize::from(horizon.get());
            let prices = &layers.bound.prices;
            for (table, expected) in prices.tables.iter().zip(&expected.bound.prices.tables) {
                for (k, id) in
                    (0..left).flat_map(|k| (0..prices.rows.exact.of.len()).map(move |id| (k, id)))
                {
                    let node = NodeId(id);
                    assert_eq!(row(table, k, node), row(expected, k, node));
                }
            }
            while let Some(expected) = expected.next_layer(0) {
                let layer = layers.next_layer(usize::MAX).unwrap();
                for table in &layer.bound.prices.tables {
                    assert_eq!(table.table.values().count(), left);
                }
                left -= 1;
                for _ in 0..100 {
                    let state = SimulationState {
                        cp: rng.random_range(0..=sim.max_cp),
                        durability: rng.random_range(1..=sim.max_durability),
                        progress: rng.random_range(0..sim.max_progress),
                        quality: rng.random_range(0..sim.max_quality),
                        ..SimulationState::new(&sim)
                    };
                    let steps = rng.random_range(1..=3).try_into().unwrap();
                    let (Some(Child::Unfinished(child)), Some(Child::Unfinished(expected))) =
                        (layer.after(steps), expected.after(steps))
                    else {
                        continue;
                    };
                    let allowed = child.allows(state);
                    assert_eq!(allowed, expected.allows(state));
                    live += usize::from(allowed);
                    total += 1;
                }
            }
            assert!(layers.next_layer(usize::MAX).is_none());
        }
        assert!(live > total / 20 && live < total, "{live} of {total}");
    }
}

#[test]
fn unread_lengths_are_freed_before_a_table() {
    let mut s = settings(&[]);
    s.simulator_settings.allowed_actions = ActionMask::all();
    let checked = HorizonSettings::new(CraftSettings::new(s).unwrap());
    let g = graph(s, Axis::Quality, Heart::Priced);
    let (stop, mut stats) = (AtomicFlag::new(), Statistics::default());
    let mut bound = Bound::build(checked, Axis::Quality, |_| false, &stop, &mut stats)
        .unwrap()
        .unwrap();
    let tables = [0, 100].map(|cp| {
        let price = Prices {
            cp,
            ..Prices::default()
        };
        PriceTable::build(&TableRows::new(&g), 8, price, &stop).unwrap()
    });
    bound.prices.tables = tables.into();
    let mut layers = bound
        .prepare(9.try_into().unwrap(), &stop, &mut stats)
        .unwrap();
    for _ in 0..3 {
        layers.next_layer(0).unwrap();
    }
    // Six steps are left after this layer, so it reads the lengths up to 6.
    for sizes in [&[7, 7][..], &[7]] {
        assert_eq!(layers.free_least_useful(), Some(()));
        let tables = layers.bound.prices.tables.iter();
        assert!(
            tables
                .map(|table| table.table.values().count())
                .eq(sizes.iter().copied())
        );
    }
    assert_eq!(layers.free_least_useful(), None);
}

#[test]
fn tables_of_every_length_fit_in_the_plan() {
    for layers in 31..=800 {
        let plan = PricePlan::new(layers).unwrap();
        for end in 0..=usize::from(plan.extended_horizon(plan.price_limit(30))) {
            assert!(
                plan.price_limit(end) * (end + 1) <= layers,
                "{layers} {end}"
            );
        }
    }
}

#[test]
fn a_table_is_refused_if_it_cannot_reach_the_longest_length() {
    let g = graph(
        settings(&[Action::BasicSynthesis]),
        Axis::Progress,
        Heart::Priced,
    );
    let stop = AtomicFlag::new();
    let mut stats = Statistics::default();
    let table = |tick| {
        let price = Prices {
            tick,
            ..Prices::default()
        };
        PriceTable::new(&TableRows::new(&g), price)
    };
    let largest = (-NEG / 3 - 1) / i32::from(MAX_HORIZON);
    assert!(table(largest + 1).is_none());
    let mut table = table(largest).unwrap();
    let end = usize::from(MAX_HORIZON);
    table.extend(end, &stop, &mut stats).unwrap();
    assert_eq!(table.table.values().count(), end + 1);
}

#[test]
fn rows_without_waste_not_bound_the_others_when_durability_is_free() {
    let stop = AtomicFlag::new();
    let mut prudent = settings(&[]);
    prudent.simulator_settings.allowed_actions = ActionMask::none()
        .add(Action::BasicSynthesis)
        .add(Action::PrudentTouch)
        .add(Action::WasteNot);
    let mut all = settings(&[]);
    all.simulator_settings.allowed_actions = ActionMask::all();
    let mut adversarial = all;
    adversarial.simulator_settings.adversarial = true;
    // Without Basic Touch, only a state without Waste Not can use a touch.
    for (s, axis, heart, exact) in [
        (all, Axis::Progress, Heart::Exact, true),
        (all, Axis::Quality, Heart::Priced, true),
        (adversarial, Axis::Quality, Heart::Exact, true),
        (adversarial, Axis::Progress, Heart::Priced, true),
        (prudent, Axis::Progress, Heart::Priced, false),
    ] {
        let g = graph(s, axis, heart);
        let root = SimulationState::new(&s.simulator_settings);
        let priced = Prices {
            cp: 100,
            dur: 0,
            tick: 50,
            heart: 70,
        };
        for price in [Prices::default(), priced] {
            let rows = TableRows::new(&g);
            let shared = PriceTable::build(&rows, 6, price, &stop).unwrap();
            let rows = TableRows {
                free_durability: Arc::clone(&rows.exact),
                ..rows
            };
            let full = PriceTable::build(&rows, 6, price, &stop).unwrap();
            assert!(size(&shared) < size(&full));
            let mut equal = true;
            for (k, id) in (0..=6).flat_map(|k| (0..g.edges.len()).map(move |id| (k, id))) {
                let rows = [&shared, &full].map(|table| row(table, k, NodeId(id)));
                for (a, b) in rows[0].iter().zip(&rows[1]) {
                    let [a, b] = [a.0, b.0].map(|v| v.max(NEG / 2));
                    assert!(a >= b, "{k} {id}");
                    equal &= a == b;
                }
            }
            assert_eq!(equal, exact);
            for (k, p) in
                (1..=6).flat_map(|k| (0..g.nodes.relaxation.columns.width()).map(move |p| (k, p)))
            {
                let [a, b] = [&shared, &full].map(|table| table.witness(root, k, p));
                assert_eq!(a, b, "{k} {p}");
            }
        }
    }
}

fn scalar_check(table: &PriceTable, g: &Graph) {
    let size = size(table);
    for index in 0..table.table.values().count() * size {
        let k = index / size;
        let id = (index % size) / g.nodes.relaxation.columns.width();
        let p = index % g.nodes.relaxation.columns.width();
        let mut best = NEG;
        if k > 1 {
            let MaxPlus(v) = value(table.row(k - 1, g.tick[id]), p);
            if v > NEG / 2 {
                best = v + table.price.tick;
            }
        }
        let after = |e: &Edge| {
            let column = p.saturating_sub(e.to.gain.into());
            let v = match k.checked_sub(e.to.start.into()) {
                None => NEG,
                Some(_) if k == e.to.delay.get().into() && column == 0 => 0,
                Some(_) => {
                    let rest = k - usize::from(e.to.delay.get());
                    value(table.row(rest, e.to.child), column).0
                }
            };
            if v < NEG / 2 {
                return NEG;
            }
            let x = table.price;
            v + UNIT * e.reward - x.cp * e.cp - x.dur * e.dur
        };
        for e in &g.edges[id].single {
            best = best.max(after(e));
        }
        for [normal, poor] in &g.edges[id].either {
            best = best.max(after(normal).min(after(poor)));
        }
        let MaxPlus(v) = value(table.row(k, NodeId(id)), p);
        assert_eq!(best, if v < NEG / 2 { NEG } else { v }, "{k} {id} {p}");
    }
}

#[test]
fn perfection_prices_both_witnesses_in_order_even_at_a_tie() {
    // Basic Touch, a credited tick and Groundwork.
    let path = Term::new(100, [-36, -6, 1, 0]);
    let alternatives = path * optional_perfection();
    assert!(
        alternatives
            .into_iter()
            .eq([path, Term::new(100, [-36, -2, 0, 0])])
    );
    let settings = settings(&[Action::BasicSynthesis, Action::TrainedPerfection]);
    let g = graph(settings, Axis::Progress, Heart::Priced);
    let mut state = SimulationState::new(&settings.simulator_settings);
    state.effects.set_manipulation(3);
    for tick in [5, 12, 20] {
        let price = Prices {
            cp: 1,
            dur: 3,
            tick,
            ..Prices::default()
        };
        let best = alternatives.eval(price.coordinates(), UNIT);
        assert_eq!(best.0, UNIT * 100 - 36 - 18 + tick.max(12));
        assert_eq!(best, price.value(path) * price.perfection(state.effects));

        let table = PriceTable::new(&TableRows::new(&g), price).unwrap();
        // Two remaining steps allow only one more Manipulation tick.
        let expected = i32::from(state.cp) + 3 * (i32::from(state.durability / 5) + 2);
        for (available, active, bonus) in [
            (true, false, (12 - tick).max(0)),
            (false, true, 12),
            (false, false, 0),
        ] {
            let mut state = state;
            state.effects.set_trained_perfection_available(available);
            state.effects.set_trained_perfection_active(active);
            let credit = table.credit(state.into(), state.effects, 2);
            assert_eq!(credit.0, expected + bonus);
        }
    }
}

#[test]
fn credit_counts_only_effects_that_the_state_has() {
    let settings = settings(&[Action::BasicSynthesis]);
    let g = graph(settings, Axis::Progress, Heart::Priced);
    let price = Prices {
        dur: 3,
        heart: 7,
        ..Prices::default()
    };
    let table = PriceTable::new(&TableRows::new(&g), price).unwrap();
    let mut state = SimulationState::new(&settings.simulator_settings);
    state.durability = 0;
    // A state may overdraw its durability by one unit.
    for (manipulation, heart, k, expected) in [
        (0, false, 6, 3),
        (3, false, 6, 3 * (1 + 3)),
        (3, false, 3, 3 * (1 + 2)),
        (0, true, 6, 3 + 7),
    ] {
        state.effects.set_manipulation(manipulation);
        state.effects.set_heart_and_soul_available(heart);
        assert_eq!(table.credit(state.into(), state.effects, k).0, expected);
    }
}

#[test]
fn signed_simd_cells_match_scalar_max_plus_and_attaining_walks() {
    use Action::*;
    let mut s = settings(&[
        Groundwork,
        BasicSynthesis,
        BasicTouch,
        StandardTouch,
        AdvancedTouch,
        TrainedPerfection,
        Veneration,
        Innovation,
        HeartAndSoul,
        TricksOfTheTrade,
        MasterMend,
    ]);
    for (adversarial, cp) in [false, true]
        .into_iter()
        .flat_map(|a| [0, 100, 3200].map(|cp| (a, cp)))
    {
        s.simulator_settings.adversarial = adversarial;
        let root = SimulationState::new(&s.simulator_settings);
        let g = graph(s, Axis::Progress, Heart::Priced);
        assert_eq!(
            g.edges.iter().any(|row| !row.either.is_empty()),
            adversarial
        );
        let x = PriceDomain::new(&s.simulator_settings, Heart::Priced)
            .unwrap()
            .prices(solution([cp, 4000, 0, 0], UNIT))
            .unwrap();
        let table = PriceTable::build(&TableRows::new(&g), 6, x, &AtomicFlag::new()).unwrap();
        scalar_check(&table, &g);
        let mut stats = Statistics::default();
        let mut delayed = PriceTable::new(&TableRows::new(&g), x).unwrap();
        for k in [1, 1, 4, 2, 6] {
            let used = delayed.table.values().count().max(k + 1);
            delayed.extend(k, &AtomicFlag::new(), &mut stats).unwrap();
            assert_eq!(delayed.table.values().count(), used);
            for (k, id) in (0..used).flat_map(|k| (0..g.edges.len()).map(move |id| (k, id))) {
                assert_eq!(row(&delayed, k, NodeId(id)), row(&table, k, NodeId(id)));
            }
            assert_eq!(stats.bound_values, used * size(&table));
        }
        for k in 1..=6 {
            for p in 0..g.nodes.relaxation.columns.width() {
                let cut = table.witness(root, k, p);
                assert_eq!(cut.is_some(), table.upper(root, k, NodeId(0), p) != NEG);
            }
        }
    }
}

fn solution(prices: [i64; 4], denominator: i32) -> Solution<4> {
    Solution {
        level: 0,
        prices,
        denominator: denominator.into(),
    }
}

#[test]
fn prices_keep_the_largest_credit() {
    let mut s = settings(&[]);
    s.simulator_settings.max_cp = 15_000;
    let domain = PriceDomain::new(&s.simulator_settings, Heart::Priced).unwrap();
    let largest = i64::from(LARGEST_CREDIT) / 15_000;
    assert!(domain.prices(solution([largest, 0, 0, 0], UNIT)).is_some());
    assert!(
        domain
            .prices(solution([largest + 1, 0, 0, 0], UNIT))
            .is_none()
    );
}

#[test]
fn kink_between_opposite_marginal_costs() {
    let s = settings(&[]);
    let domain = PriceDomain::new(&s.simulator_settings, Heart::Priced).unwrap();
    let lower = domain
        .lower(&[Term::new(100, [-2, 0, 0, 0]), Term::new(80, [1, 0, 0, 0])])
        .unwrap();
    assert_eq!(3 * lower.level, 260 * lower.denominator);
    assert_eq!(domain.prices(lower).unwrap().cp, (20 * UNIT + 1) / 3);
}

#[test]
fn kink_between_reuse_and_the_unused_credit() {
    let s = settings(&[]);
    let domain = PriceDomain::new(&s.simulator_settings, Heart::Priced).unwrap();
    // One walk uses Heart and Soul three times, and one never does.
    let lower = domain
        .lower(&[Term::new(100, [0, 0, 0, -2]), Term::new(40, [0, 0, 0, 1])])
        .unwrap();
    assert_eq!(lower.level, 60 * lower.denominator);
    assert_eq!(domain.prices(lower).unwrap().heart, 20 * UNIT);
}

#[test]
fn a_graph_with_too_many_columns_is_declined() {
    let mut s = settings(&[Action::BasicSynthesis, Action::TrainedEye]);
    s.simulator_settings.max_quality = u16::MAX;
    for (base_quality, declined) in [(6, true), (7, false)] {
        s.simulator_settings.base_quality = base_quality;
        let s = CheckedSettings::new(s).unwrap();
        let g = Graph::compile(s, Axis::Quality, &AtomicFlag::new());
        assert_eq!(g.is_err(), declined, "{base_quality}");
    }
}

#[test]
fn split_heart_needs_few_nodes_and_room_for_four_prices() {
    let layers = 4 * (usize::from(DEFAULT_HORIZON) + 1);
    let widest = TABLE_BYTES / size_of::<i32>() / layers / 7_520;
    for (nodes, width, split) in [
        (24_000, 4, true),
        (24_002, 4, false),
        (7_520, widest, true),
        (7_520, widest + 1, false),
    ] {
        let plan = PricePlan::for_split(nodes, Strip::first(width));
        assert_eq!(plan.is_some(), split, "{nodes} {width}");
    }
}

#[test]
fn split_heart_matches_a_graph_that_records_the_use() {
    let heart = ActionMask::regular().add(Action::HeartAndSoul);
    let both = heart.add(Action::QuickInnovation);
    for (case, allowed_actions, charges, adversarial, backload) in [
        ("normal", heart, 0, false, false),
        ("adversarial", heart, 0, true, false),
        ("backload", both, 0, false, true),
        ("all", both, 1, true, true),
    ] {
        for axis in [Axis::Progress, Axis::Quality] {
            let mut s = settings(&[]);
            let sim = &mut s.simulator_settings;
            sim.allowed_actions = allowed_actions;
            sim.stellar_steady_hand_charges = charges;
            sim.adversarial = adversarial;
            sim.backload_progress = backload;
            let mut grid = Grid::new(sim, axis);
            grid.heart = Heart::Exact;
            let checked = CheckedSettings::new(s).unwrap();
            let expected = Graph::build(grid, checked, usize::MAX, &AtomicFlag::new()).unwrap();
            let g = graph(s, axis, Heart::Exact);
            // `g` can have more nodes than `expected`, but no path from the start leads to them.
            let nodes = expected.nodes.by_id();
            assert_eq!(g.nodes.by_id()[0], nodes[0]);
            let ids: Vec<_> = nodes
                .iter()
                .map(|&node| {
                    g.nodes
                        .find(node)
                        .unwrap_or_else(|| panic!("{case} {axis:?} {node:?}"))
                })
                .collect();
            let same = |e: &Edge| Edge {
                to: Move {
                    child: ids[e.to.child.0],
                    ..e.to
                },
                ..*e
            };
            for (id, row) in expected.edges.iter().enumerate() {
                let NodeId(other) = ids[id];
                let context = || format!("{case} {axis:?} {:?}", nodes[id]);
                assert_eq!(g.tick[other], ids[expected.tick[id].0], "{}", context());
                let row = row.map(same);
                let split = &g.edges[other];
                for e in &row.single {
                    assert!(split.single.contains(e), "missing {e:?}, {}", context());
                }
                for e in &split.single {
                    assert!(row.single.contains(e), "wrong {e:?}, {}", context());
                }
                for pair in &row.either {
                    assert!(
                        split.either.contains(pair),
                        "missing {pair:?}, {}",
                        context()
                    );
                }
                for pair in &split.either {
                    assert!(row.either.contains(pair), "wrong {pair:?}, {}", context());
                }
            }
        }
    }
}

#[test]
fn exact_states_allow_one_heart_and_soul() {
    use Action::*;
    let s = settings(&[BasicSynthesis, HeartAndSoul, PreciseTouch]);
    let g = graph(s, Axis::Progress, Heart::Exact);
    let table = PriceTable::build(
        &TableRows::new(&g),
        5,
        Prices::default(),
        &AtomicFlag::new(),
    )
    .unwrap();
    let start = SimulationState::new(&s.simulator_settings);
    let after = [HeartAndSoul, PreciseTouch]
        .into_iter()
        .fold(start, |state, action| {
            use_action_combo(&s, state, ActionCombo::Single(action)).unwrap()
        });
    let find = |state: SimulationState| {
        g.nodes
            .find(
                WorstCase::split(state.unreliable_quality, LossSamples::NONE_AND_ANY).as_slice()[0]
                    .node(state.effects),
            )
            .unwrap()
    };
    let (unused, used) = (find(start), find(after));
    let reward = |NodeId(id), k: usize| row(&table, k, NodeId(id))[0].0;
    assert_eq!(reward(used, 5), 0);
    assert!(reward(unused, 3) > 0);
    // Resources are free here, and five steps have room for a second use.
    assert_eq!(reward(unused, 5), reward(unused, 3));
}

// For each reachable prefix and exact suffix length, maximize raw quality by
// enumeration. Every tested price must cover this value by itself.
struct Check<'a> {
    settings: SolverSettings,
    g: &'a Graph,
    tables: &'a [PriceTable],
    verified: usize,
}
impl Check<'_> {
    fn best(&mut self, state: SimulationState, k: usize) -> Option<u16> {
        if state.is_final(&self.settings.simulator_settings) {
            return (k == 0 && state.progress >= self.settings.max_progress())
                .then_some(state.quality);
        }
        let mut best = None;
        for a in FULL_SEARCH_ACTIONS {
            let steps = usize::from(a.steps());
            if steps <= k
                && let Ok(child) = use_action_combo(&self.settings, state, a)
            {
                best = best.max(self.best(child, k - steps));
            }
        }
        if let Some(quality) = best
            && let cases = WorstCase::split(state.unreliable_quality, LossSamples::NONE_AND_ANY)
            && let cases = cases.as_slice()
            && self.g.nodes.find(cases[0].node(state.effects)).is_some()
        {
            let demand = (self.settings.max_progress() - state.progress)
                .saturating_sub(self.g.nodes.muscle_memory(state.effects));
            // In the transposed table this exact suffix certifies that
            // the progress demand can be met at any smaller quality target.
            let q = if self.g.nodes.relaxation.axis == Axis::Quality {
                self.settings.max_quality().min(quality)
            } else {
                quality
            };
            for case in cases {
                let NodeId(id) = self.g.nodes.find(case.node(state.effects)).unwrap();
                let missing = u32::from(q).saturating_sub(case.earned(state.quality)) as u16;
                let (columns, reward) = self
                    .g
                    .nodes
                    .relaxation
                    .project(i32::from(demand), missing.into());
                for table in self.tables {
                    assert!(
                        table.upper(state, k, NodeId(id), columns as usize) >= reward * UNIT,
                        "{k} {state:?} {quality} {case:?} {:?}",
                        table.price
                    );
                }
            }
            self.verified += 1;
        }
        best
    }
}

#[test]
fn a_touch_has_the_outcomes_of_both_conditions() {
    let mut s = settings(&[Action::BasicTouch, Action::Innovation, Action::GreatStrides]);
    s.simulator_settings.adversarial = true;
    let g = graph(s, Axis::Progress, Heart::Priced);
    s.simulator_settings.adversarial = false;
    let mut checked = 0;
    for (&node, row) in g.nodes.by_id().iter().zip(&g.edges) {
        if node.loss != LossLevel::NONE {
            continue;
        }
        if node.effects.adversarial_guard_active() {
            assert!(row.either.is_empty());
            continue;
        }
        let state = node.state(2000, 100, LossSamples::NONE_AND_ANY);
        let outcomes = [Condition::Normal, Condition::Poor].map(|condition| {
            let after = state.use_action(Action::BasicTouch, condition, &s.simulator_settings);
            i32::from(after.unwrap().quality)
        });
        assert_eq!(row.either.len(), 1);
        assert_eq!(row.either[0].map(|e| e.reward), outcomes);
        checked += 1;
    }
    assert!(checked > 10);
}

#[test]
fn no_price_excludes_a_real_suffix() {
    use Action::*;
    for (d, backload, actions) in [
        (
            40,
            false,
            &[
                StellarSteadyHand,
                RapidSynthesis,
                HastyTouch,
                DaringTouch,
                BasicSynthesis,
                BasicTouch,
                Veneration,
                MuscleMemory,
                Manipulation,
                TrainedPerfection,
            ][..],
        ),
        (
            5,
            false,
            &[
                Groundwork,
                TrainedPerfection,
                MasterMend,
                Veneration,
                WasteNot,
            ][..],
        ),
        (
            40,
            false,
            &[
                Groundwork,
                MasterMend,
                ImmaculateMend,
                Manipulation,
                TrainedPerfection,
                BasicTouch,
                WasteNot,
                GreatStrides,
                BasicSynthesis,
            ][..],
        ),
        (
            30,
            false,
            &[
                Groundwork,
                DelicateSynthesis,
                MuscleMemory,
                Veneration,
                HeartAndSoul,
                TricksOfTheTrade,
                PreciseTouch,
                QuickInnovation,
                IntensiveSynthesis,
            ][..],
        ),
        // Only Heart and Soul allows any quality here.
        (40, false, &[BasicSynthesis, HeartAndSoul, PreciseTouch][..]),
        (
            40,
            true,
            &[
                BasicTouch,
                StandardTouch,
                AdvancedTouch,
                DelicateSynthesis,
                Groundwork,
                BasicSynthesis,
                MuscleMemory,
                Innovation,
            ][..],
        ),
    ] {
        let mut s = settings(actions);
        if actions.contains(&StellarSteadyHand) {
            s.simulator_settings.stellar_steady_hand_charges = 1;
        }
        s.simulator_settings.max_durability = d;
        s.simulator_settings.max_progress = if d == 5 { 181 } else { 350 };
        s.simulator_settings.backload_progress = backload;
        for ((axis, heart), adversarial) in [
            (Axis::Progress, Heart::Priced),
            (Axis::Progress, Heart::Exact),
            (Axis::Quality, Heart::Priced),
            (Axis::Quality, Heart::Exact),
        ]
        .into_iter()
        .flat_map(|case| [false, true].map(|a| (case, a)))
        {
            s.simulator_settings.adversarial = adversarial;
            let g = graph(s, axis, heart);
            let domain = PriceDomain::new(&s.simulator_settings, heart).unwrap();
            let prices = [
                [0, 0, 0, 0],
                [0, 70, 0, 0],
                [9, 110, 5, 0],
                [30, 160, 0, 300],
                [1, 5, 500, 5000],
                [0, 0, 0, 5000],
            ];
            let tables = prices.map(|x| {
                PriceTable::build(
                    &TableRows::new(&g),
                    5,
                    domain.prices(solution(x, 1)).unwrap(),
                    &AtomicFlag::new(),
                )
                .unwrap()
            });
            let mut check = Check {
                settings: s,
                g: &g,
                tables: &tables,
                verified: 0,
            };
            for k in 1..=5 {
                check.best(SimulationState::new(&s.simulator_settings), k);
            }
            assert!(check.verified > 10);
        }
    }
}

#[test]
fn projection_matches_integer_division() {
    for axis in [Axis::Progress, Axis::Quality] {
        for base in [1, 7, 100, 333, 1999, 2000] {
            let mut sim = settings(&[Action::BasicSynthesis]).simulator_settings;
            (sim.base_progress, sim.base_quality) = (base, base);
            let grid = Grid::new(&sim, axis);
            for amount in 0..=2 * u32::from(u16::MAX) {
                let expected = (amount * 20).div_ceil(3 * u32::from(base)) as i32;
                let (demand, reward) = match axis {
                    Axis::Progress => grid.project(amount as i32, 5),
                    Axis::Quality => grid.project(5, amount as i32),
                };
                assert_eq!((demand, reward), (expected, 5));
            }
        }
    }
}

// `Bound::build` only gives Heart and Soul a price for large crafts.
#[test]
fn upper_agrees_with_every_table_when_heart_and_soul_has_a_price() {
    let mut rng = StdRng::seed_from_u64(0);
    let mut s = settings(&[]);
    s.simulator_settings.allowed_actions = ActionMask::all();
    s.simulator_settings.max_progress = 2000;
    s.simulator_settings.max_quality = 2000;
    for (axis, adversarial) in [
        (Axis::Progress, false),
        (Axis::Quality, false),
        (Axis::Progress, true),
        (Axis::Quality, true),
    ] {
        s.simulator_settings.adversarial = adversarial;
        let sim = s.simulator_settings;
        let checked = CheckedSettings::new(s).unwrap();
        let g = graph(s, axis, Heart::Priced);
        let domain = PriceDomain::new(&sim, Heart::Priced).unwrap();
        let tables = [[0, 60, 20, 90], [5, 0, 10, 0], [1, 5, 10, 50]].map(|x| {
            let price = domain.prices(solution(x, 1)).unwrap();
            PriceTable::build(&TableRows::new(&g), 8, price, &AtomicFlag::new()).unwrap()
        });
        let mut prices = PriceTables::new(&g, PricePlan::new(203).unwrap()).unwrap();
        prices.tables = tables.into();
        let mut bound = Bound {
            nodes: g.nodes,
            prices,
            chosen_work: 0,
            stopped_early: false,
            candidate_lengths: 1..=9,
        };
        let stop = AtomicFlag::new();
        let mut stats = Statistics::default();
        let mut layers = bound
            .prepare(12.try_into().unwrap(), &stop, &mut stats)
            .unwrap();
        let (mut live, mut total) = (0, 0);
        // The last three layers have no room for every action.
        for _ in 0..12 - 3 {
            let layer = layers.next_layer(0).unwrap();
            for _ in 0..25 {
                let mut state = SimulationState::new(&sim);
                for _ in 0..rng.random_range(0..12) {
                    let &action = FULL_SEARCH_ACTIONS.choose(&mut rng).unwrap();
                    if let Ok(child) = use_action_combo(&s, state, action)
                        && !child.is_final(&sim)
                    {
                        state = child;
                    }
                }
                let run = [(); StateBlock::LEN].map(|()| Label {
                    state: SimulationState {
                        cp: rng.random_range(0..=sim.max_cp),
                        durability: rng.random_range(1..=sim.max_durability),
                        progress: rng.random_range(0..sim.max_progress),
                        quality: rng.random_range(0..sim.max_quality),
                        unreliable_quality: if adversarial && rng.random() {
                            rng.random_range(0..500)
                        } else {
                            0
                        },
                        ..state
                    },
                    slow_steps: 0,
                    parent: 0,
                    action: None,
                });
                let actions: Vec<_> =
                    SharedAction::all(&checked, state.effects, run.len(), layer).collect();
                for shared in &actions {
                    if shared.frozen().is_none() {
                        continue;
                    }
                    let Some(Child::Unfinished(after)) = layer.after(shared.steps()) else {
                        unreachable!()
                    };
                    let mut blocks = Vec::new();
                    StateBlock::fill(&mut blocks, &run, |v| v.state, &actions);
                    let change = shared.change().unwrap();
                    let states = blocks[0].after(change, sim.max_cp.into());
                    let upper = shared.frozen().unwrap().upper(states);
                    for (label, upper) in run.iter().zip(upper.to_array()) {
                        if let Ok(child) = use_action_combo(&s, label.state, shared.action())
                            && !child.is_final(&sim)
                        {
                            let allowed = after.allows(child);
                            assert_eq!(
                                upper >= 0,
                                allowed,
                                "{axis:?} {adversarial} {:?}",
                                shared.action()
                            );
                            live += usize::from(allowed);
                            total += 1;
                        }
                    }
                }
            }
        }
        assert!(
            live > total / 20 && live < total * 19 / 20,
            "{live} of {total}"
        );
    }
}

#[test]
fn the_bound_allows_every_prefix_of_a_real_macro() {
    let stop = AtomicFlag::new();
    let mut rng = StdRng::seed_from_u64(0);
    for axis in [Axis::Progress, Axis::Quality].repeat(3) {
        let (s, actions) = crate::tropical::horizon::tests::random_craft(&mut rng, 8);
        let sim = &s.simulator_settings;
        let steps = actions.iter().map(|a| a.steps()).sum::<u8>();
        let steps = NonZeroU8::new(steps).unwrap();
        let settings = HorizonSettings::new(CraftSettings::new(s).unwrap());
        let mut stats = Statistics::default();
        let mut bound = Bound::build(settings, axis, |_| false, &stop, &mut stats)
            .unwrap()
            .unwrap();
        assert!(bound.candidate_lengths.contains(&steps.get()));
        // Also check the tables that this adds.
        let check = bound.choose_prices(steps, u64::MAX, &stop, &mut stats);
        assert!(check == Ok(Verdict::Unknown));
        let mut layers = bound.prepare(steps, &stop, &mut stats).ok().unwrap();
        let mut layer = layers.next_layer(0).unwrap();
        let mut state = SimulationState::new(sim);
        for action in &actions[..actions.len() - 1] {
            state = use_action_combo(&s, state, *action).unwrap();
            let Some(Child::Unfinished(child)) = layer.after(action.steps().try_into().unwrap())
            else {
                unreachable!()
            };
            assert!(child.allows(state), "{actions:?} {action:?}");
            for _ in 0..action.steps() {
                layer = layers.next_layer(0).unwrap();
            }
        }
    }
}

#[test]
fn chosen_prices_lower_the_bound_of_the_root_and_do_not_exclude_a_real_macro() {
    let stop = AtomicFlag::new();
    let mut rng = StdRng::seed_from_u64(0);
    let (mut lowered, mut excluded) = (0, 0);
    for axis in [Axis::Progress, Axis::Quality].repeat(3) {
        let (s, actions) = crate::tropical::horizon::tests::random_craft(&mut rng, 12);
        let total = actions.iter().map(|a| a.steps()).sum::<u8>();
        let settings = HorizonSettings::new(CraftSettings::new(s).unwrap());
        let mut stats = Statistics::default();
        let mut bound = Bound::build(settings, axis, |_| false, &stop, &mut stats)
            .unwrap()
            .unwrap();
        for steps in *bound.candidate_lengths.start()..=total {
            let k = usize::from(steps);
            bound.prices.extend_all_to(k, &stop, &mut stats).unwrap();
            let upper = |bound: &Bound| {
                let prices = &bound.prices;
                let tables = prices.tables.iter();
                tables.map(|table| prices.root.upper(table, k)).min()
            };
            let (before, count) = (upper(&bound), bound.prices.tables.len());
            let work = bound.prices.table_work(k);
            let length = NonZeroU8::new(steps).unwrap();
            for tables in [0, 20] {
                let limit = bound.chosen_work + tables * work + work - 1;
                let check = bound
                    .choose_prices(length, limit, &stop, &mut stats)
                    .unwrap();
                assert!(bound.chosen_work <= limit);
                assert!(bound.prices.tables.len() <= count.max(LARGE_SEARCH_PRICES));
                assert!(steps < total || check == Verdict::Unknown, "{actions:?}");
                if tables == 0 {
                    assert_eq!((upper(&bound), bound.prices.tables.len()), (before, count));
                } else {
                    assert_eq!(check == Verdict::Excluded, bound.prices.excludes(k));
                }
            }
            assert!(upper(&bound) <= before);
            lowered += usize::from(upper(&bound) < before);
        }
        // `build` excluded this length. Keep only a table that does not exclude it.
        let shorter = NonZeroU8::new(bound.candidate_lengths.start() - 1).unwrap();
        let price = Prices::default();
        let table = PriceTable::build(&bound.prices.rows, shorter.get().into(), price, &stop);
        bound.prices.tables = vec![table.unwrap()];
        if !bound.prices.excludes(shorter.get().into()) {
            let check = bound.choose_prices(shorter, u64::MAX, &stop, &mut stats);
            assert!(check == Ok(Verdict::Excluded));
            excluded += 1;
        }
    }
    assert!(lowered > 5 && excluded > 2, "{lowered} {excluded}");
}
