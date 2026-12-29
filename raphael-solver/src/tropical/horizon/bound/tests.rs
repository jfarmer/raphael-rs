use super::*;
use crate::SolverSettings;
use crate::actions::{FULL_SEARCH_ACTIONS, use_action_combo};
use crate::tropical::horizon::bound_next::{self, Axis as NextAxis};
use crate::tropical::{
    CraftSettings,
    graph::{LossLevel, Node},
    horizon::Label,
    tests::settings,
};
use crate::tropical::{shared_action::SharedAction, state_block::StateBlock};
use dp_tables_next::Outcomes;
use rand::{Rng, SeedableRng, rngs::StdRng, seq::IndexedRandom};

pub(super) fn graph(s: SolverSettings, axis: Axis) -> Graph {
    let s = CheckedSettings::new(s).unwrap();
    Graph::compile(s, axis, &AtomicFlag::new()).unwrap()
}

fn row(table: &PriceTable, k: usize, node: NodeId) -> Vec<MaxPlus<i32>> {
    let row = table.row(k, node);
    let columns = 0..table.table.values().layout().needed(k).width();
    columns.map(|column| row.at(column)).collect()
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
    let g = graph(s, Axis::Progress);
    // The start, a node without effects and a node with Great Strides.
    let moves: Vec<_> = g.edges.iter().map(|row| row.single.len()).collect();
    assert_eq!(moves, [1, 1, 0]);
}

#[test]
fn find_ignores_effects_that_neither_bound_distinguishes() {
    let g = graph(settings(&[Action::GreatStrides]), Axis::Progress);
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
    let g = graph(settings(&[Action::BasicSynthesis]), Axis::Progress);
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
    let g = graph(s, Axis::Quality);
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
    let g = graph(settings(&[Action::BasicSynthesis]), Axis::Progress);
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
    for (s, axis, exact) in [
        (all, Axis::Progress, true),
        (all, Axis::Quality, true),
        (adversarial, Axis::Quality, true),
        (adversarial, Axis::Progress, true),
        (prudent, Axis::Progress, false),
    ] {
        let g = graph(s, axis);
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
                let [a, b] = [&shared, &full].map(|table| table.witness(at(root, p), k));
                assert_eq!(a, b, "{k} {p}");
            }
        }
    }
}

/// A walk from `state` that covers `column`.
fn at(state: SimulationState, column: usize) -> Root {
    Root {
        state,
        column,
        target: 0,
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
            let MaxPlus(v) = table.row(k - 1, g.tick[id]).at(p);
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
                    table.row(rest, e.to.child).at(column).0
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
        let MaxPlus(v) = table.row(k, NodeId(id)).at(p);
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
    let g = graph(settings, Axis::Progress);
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
    let g = graph(settings, Axis::Progress);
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
        let g = graph(s, Axis::Progress);
        assert_eq!(
            g.edges.iter().any(|row| !row.either.is_empty()),
            adversarial
        );
        let x = PriceDomain::new(&s.simulator_settings)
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
                let cut = table.witness(at(root, p), k);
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
    let domain = PriceDomain::new(&s.simulator_settings).unwrap();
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
    let domain = PriceDomain::new(&s.simulator_settings).unwrap();
    let lower = domain
        .lower(&[Term::new(100, [-2, 0, 0, 0]), Term::new(80, [1, 0, 0, 0])])
        .unwrap();
    assert_eq!(3 * lower.level, 260 * lower.denominator);
    assert_eq!(domain.prices(lower).unwrap().cp, (20 * UNIT + 1) / 3);
}

#[test]
fn kink_between_reuse_and_the_unused_credit() {
    let s = settings(&[Action::HeartAndSoul]);
    let domain = PriceDomain::new(&s.simulator_settings).unwrap();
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
    let g = graph(s, Axis::Progress);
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
        for (axis, adversarial) in [Axis::Progress, Axis::Quality]
            .into_iter()
            .flat_map(|axis| [false, true].map(|a| (axis, a)))
        {
            s.simulator_settings.adversarial = adversarial;
            let g = graph(s, axis);
            let domain = PriceDomain::new(&s.simulator_settings).unwrap();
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
        let g = graph(s, axis);
        let domain = PriceDomain::new(&sim).unwrap();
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

/// Crafts with most of the actions, on both axes, with and without adversarial mode.
fn random_crafts(
    seed: u64,
    count: usize,
) -> impl Iterator<Item = (SolverSettings, Axis, NextAxis)> {
    let mut rng = StdRng::seed_from_u64(seed);
    let crafts = (0..count).map(move |_| {
        let removed = rng.random_range(0..=8);
        let removed: Vec<_> = (0..removed)
            .map(|_| *FULL_SEARCH_ACTIONS.choose(&mut rng).unwrap())
            .collect();
        let actions: Vec<_> = (FULL_SEARCH_ACTIONS.iter())
            .filter(|action| !removed.contains(action))
            .flat_map(|action| action.actions())
            .copied()
            .collect();
        let mut s = settings(&actions);
        let sim = &mut s.simulator_settings;
        sim.max_cp = rng.random_range(0..=791);
        sim.max_durability = 5 * rng.random_range(2..=16);
        sim.max_progress = rng.random_range(1..=20_000);
        sim.max_quality = rng.random_range(1..=40_000);
        sim.base_progress = rng.random_range(100..=400);
        sim.base_quality = rng.random_range(100..=400);
        sim.stellar_steady_hand_charges = rng.random_range(0..=2);
        s
    });
    crafts.flat_map(|s| {
        let axes = [
            (Axis::Progress, NextAxis::Progress),
            (Axis::Quality, NextAxis::Quality),
        ];
        axes.into_iter().flat_map(move |(axis, next_axis)| {
            [false, true].map(|adversarial| {
                let mut s = s;
                s.simulator_settings.adversarial = adversarial;
                (s, axis, next_axis)
            })
        })
    })
}

/// The graph for the new tables has the nodes and the moves of `Graph::compile`, in any order. The step
/// without an action is its first move.
#[test]
fn bound_next_has_the_same_graph() {
    let stop = AtomicFlag::new();
    let [mut nodes, mut singles, mut pairs] = [0; 3];
    for (s, axis, next_axis) in random_crafts(2, 100) {
        let checked = CheckedSettings::new(s).unwrap();
        let g = Graph::compile(checked, axis, &stop).unwrap();
        let next = bound_next::PriceGraph::new(checked, next_axis, &stop).unwrap();
        let node = |NodeId(id): NodeId| g.nodes.by_id()[id];
        let edge = |e: &Edge| {
            let steps = e.to.delay.get();
            let end = if e.to.start == steps {
                dp_tables_next::End::Allowed
            } else {
                dp_tables_next::End::Forbidden
            };
            let edge = bound_next::ActionEdge {
                steps: steps.try_into().unwrap(),
                gain: e.to.gain,
                end,
                cp: e.cp,
                dur: e.dur,
                limited: e.limited,
                reward: e.reward,
            };
            (node(e.to.child), bound_next::Edge::Action(edge))
        };
        assert_eq!(next.graph.node_count(), g.nodes.by_id().len());
        for (&found, moves) in next.graph.nodes() {
            let NodeId(id) = g.nodes.find(found).expect("the base has the node");
            let Moves { single: s, either } = &g.edges[id];
            let tick = (node(g.tick[id]), bound_next::Edge::Tick);
            let mut moves = moves.map(|outcomes| outcomes.map(|(&node, &edge)| (node, edge)));
            assert_eq!(moves.next(), Some(Outcomes::Single(tick)));
            let moves: Vec<_> = moves.collect();
            let single = s.iter().map(|e| Outcomes::Single(edge(e)));
            let either = either
                .iter()
                .map(|e| Outcomes::Worst(e.each_ref().map(edge)));
            let expected: Vec<_> = single.chain(either).collect();
            // Neither list has equal moves.
            assert_eq!(moves.len(), expected.len());
            assert!(expected.iter().all(|m| moves.contains(m)), "{axis:?} {id}");
            nodes += 1;
            singles += s.len();
            pairs += g.edges[id].either.len();
        }
    }
    println!("{nodes} nodes, {singles} single moves, {pairs} pairs");
    assert!(pairs > 0);
}

/// Tables of the base with the prices and the lengths of the tables of `new`.
fn tables_of_base(rows: &TableRows, new: &bound_next::Bound, stop: &AtomicFlag) -> Vec<PriceTable> {
    let tables = new.prices.tables.iter().map(|new_table| {
        let bound_next::Prices {
            cp,
            dur,
            tick,
            heart,
        } = new_table.price;
        let price = Prices {
            cp,
            dur,
            tick,
            heart,
        };
        let shape = new.prices.graph.for_prices(new_table.price);
        let lengths = new_table.table.filled_cells() / shape.cells_per_budget();
        PriceTable::build(rows, lengths - 1, price, stop)
    });
    tables.collect::<Result<_, _>>().ok().unwrap()
}

/// The new tables have the same prices, and every bound is equal.
fn assert_same_tables(
    g: &Graph,
    old: &[PriceTable],
    new: &[bound_next::PriceTable],
    compared: &mut u64,
) {
    assert_eq!(old.len(), new.len());
    for (old, new) in old.iter().zip(new) {
        let bound_next::Prices {
            cp,
            dur,
            tick,
            heart,
        } = new.price;
        assert_eq!(old.price.coordinates(), [cp, dur, tick, heart]);
        assert_eq!(
            old.table.work(old.table.values().count()),
            new.table.update_count()
        );
        let lengths = old.table.values().count();
        let filled: usize = (0..lengths)
            .map(|k| old.table.values().layout().filled_cells(k))
            .sum();
        assert_eq!(filled, new.table.filled_cells());
        let table = new.table.table();
        for (id, node) in g.nodes.by_id().iter().enumerate() {
            let place = table.place(table.find(node).unwrap()).unwrap();
            for k in 0..lengths {
                let row = old.row(k, NodeId(id));
                let bounds = table.bounds(place, k as i32);
                for column in 0..g.nodes.relaxation.columns.width() {
                    let MaxPlus(value) = row.at(column);
                    let expected = if value < NEG / 2 { NEG } else { value };
                    assert_eq!(bounds.bound(column as i32, NEG), expected);
                    *compared += 1;
                }
            }
        }
    }
}

/// Each new table is compared with a table of the base that has its prices. Both versions choose the next
/// prices from a best walk. There can be several, and the versions take different ones.
#[test]
fn bound_next_has_the_same_bounds() {
    let stop = AtomicFlag::new();
    let mut compared = 0;
    let [mut unavailable, mut excluded, mut chosen, mut tables] = [0; 4];
    for (s, axis, next_axis) in random_crafts(3, 25) {
        let checked = HorizonSettings::new(CraftSettings::new(s).unwrap());
        let [mut old_stats, mut stats] = [Statistics::default(); 2];
        let old = Bound::build(checked, axis, |_| false, &stop, &mut old_stats);
        let new = bound_next::Bound::build(checked, next_axis, |_| false, &stop, &mut stats);
        let (old, new) = match (old, new) {
            (Ok(old), Ok(new)) => (old, new),
            (Err(BoundError::Unavailable), Err(BoundError::Unavailable)) => {
                unavailable += 1;
                continue;
            }
            (old, new) => panic!("{:?} {:?}", old.is_ok(), new.is_ok()),
        };
        // `check_cap` also depends on the order of the moves, so one version can miss an exclusion.
        let Ok(mut new) = new else {
            excluded += 1;
            continue;
        };
        if let Ok(old) = old {
            assert_eq!(old.layer_size(), new.layer_size());
        }
        let g = Graph::compile(*checked, axis, &stop).unwrap();
        let rows = TableRows::new(&g);
        let mut compare = |new: &bound_next::Bound| {
            let old = tables_of_base(&rows, new, &stop);
            assert_same_tables(&g, &old, &new.prices.tables, &mut compared);
            tables += old.len();
        };
        compare(&new);
        for steps in [*new.candidate_lengths.start(), 35] {
            let steps = steps.try_into().unwrap();
            let before = stats.bound_values;
            new.choose_prices(steps, 1 << 32, &stop, &mut stats)
                .unwrap();
            if stats.bound_values > before {
                chosen += 1;
                compare(&new);
            }
        }
    }
    println!(
        "{compared} bounds of {tables} tables, {excluded} excluded, {unavailable} unavailable"
    );
    println!("{chosen} calls of `choose_prices` filled tables");
    assert!(chosen > 0 && excluded > 0);
}

/// The search gets the same answers as from tables of the base with the same prices, with no more hash
/// lookups.
#[test]
fn bound_next_has_the_same_answers() {
    use crate::tropical::graph::NODE_LOOKUPS;

    let stop = AtomicFlag::new();
    let mut rng = StdRng::seed_from_u64(4);
    let [mut allowed, mut total, mut blocks, mut positive] = [0; 4];
    for (s, axis, next_axis) in random_crafts(5, 25) {
        let checked = HorizonSettings::new(CraftSettings::new(s).unwrap());
        let mut stats = Statistics::default();
        let old = Bound::build(checked, axis, |_| false, &stop, &mut stats);
        let new = bound_next::Bound::build(checked, next_axis, |_| false, &stop, &mut stats);
        let (Ok(Ok(mut old)), Ok(Ok(mut new))) = (old, new) else {
            continue;
        };
        old.prices.tables = tables_of_base(&old.prices.rows, &new, &stop);
        let sim = s.simulator_settings;
        let horizon = 30.try_into().unwrap();
        let mut old = old.prepare(horizon, &stop, &mut stats).ok().unwrap();
        let mut new = new.prepare(horizon, &stop, &mut stats).ok().unwrap();
        while let (Some(old), Some(new)) = (old.next_layer(usize::MAX), new.next_layer(usize::MAX))
        {
            for _ in 0..20 {
                let mut state = SimulationState::new(&sim);
                for _ in 0..rng.random_range(0..12) {
                    let &action = FULL_SEARCH_ACTIONS.choose(&mut rng).unwrap();
                    if let Ok(child) = use_action_combo(&s, state, action)
                        && !child.is_final(&sim)
                    {
                        state = child;
                    }
                }
                let states = [(); StateBlock::LEN].map(|()| SimulationState {
                    cp: rng.random_range(0..=sim.max_cp),
                    durability: rng.random_range(1..=sim.max_durability),
                    progress: rng.random_range(0..sim.max_progress),
                    quality: rng.random_range(0..sim.max_quality),
                    unreliable_quality: if sim.adversarial && rng.random() {
                        rng.random_range(0..500)
                    } else {
                        0
                    },
                    ..state
                });
                let steps = rng.random_range(1..=3).try_into().unwrap();
                let (Some(Child::Unfinished(old_child)), Some(new_child)) =
                    (old.after(steps), new.after(steps))
                else {
                    continue;
                };
                let bound_next::Child::Unfinished(new_child) = new_child else {
                    panic!("only the base has steps left");
                };
                let old_frozen = old.freeze(state.effects, steps);
                NODE_LOOKUPS.set(0);
                let new_frozen = new.freeze(state.effects, steps);
                assert!(NODE_LOOKUPS.replace(0) <= 2);
                assert_eq!(old_frozen.is_some(), new_frozen.is_some());
                if let (Some(old), Some(new)) = (old_frozen, new_frozen) {
                    let block = || States::new(states.into_iter());
                    let expected = old.upper(block()).to_array();
                    NODE_LOOKUPS.set(0);
                    let upper = new.upper(block()).to_array();
                    assert_eq!(NODE_LOOKUPS.get(), 0);
                    for (upper, expected) in upper.into_iter().zip(expected) {
                        assert!(upper == expected || upper < 0 && expected < 0);
                        positive += usize::from(upper >= 0);
                    }
                    blocks += 1;
                }
                for state in states {
                    NODE_LOOKUPS.set(0);
                    let expected = old_child.allows(state);
                    let old_lookups = NODE_LOOKUPS.replace(0);
                    assert_eq!(new_child.allows(state), expected);
                    assert!(NODE_LOOKUPS.get() <= old_lookups);
                    allowed += usize::from(expected);
                    total += 1;
                }
            }
        }
    }
    println!("{allowed} of {total} states allowed, {positive} of them in {blocks} blocks");
    assert!(allowed > total / 100 && allowed < total);
}
