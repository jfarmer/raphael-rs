use super::*;
use crate::tropical::{
    CheckedSettings, ProgressReporter,
    bound_table::FrozenBound,
    horizon::{
        lagrangian_bound::{
            multipliers::{Cut, DualDomain, NO_WALK, UNIT, tests::solution},
            subproblem::{Root, Subproblem},
            template_graph::{
                AFTER_NORMAL, Edge, UNRELIABLE_LEVELS,
                tests::{graph, pairs},
            },
            translation::{Missing, optional_perfection},
        },
        pareto_front::Label,
    },
    shared_action::SharedAction,
    state_block::StateBlock,
    template_graph::Template,
    tests::settings,
};
use crate::{
    AtomicFlag, SolverSettings,
    actions::{FULL_SEARCH_ACTIONS, use_action_combo},
};
use dp_tables::Outcomes;
use rand::{Rng, SeedableRng, rngs::StdRng, seq::IndexedRandom};
use raphael_sim::{Action, ActionMask, Effects, SimulationState};
use rustc_hash::FxHashMap;

impl LagrangianBound {
    pub(in crate::tropical::horizon) fn without_contour(
        context: &SolveContext<'_>,
        requirement: Requirement,
    ) -> Result<Self, NoAnswer> {
        let settings = HorizonSettings::new(context.settings());
        Self::build(context, settings, requirement, |_| Ok(false))
    }
}

fn solve(g: &TemplateGraph, multipliers: Multipliers, length: u8) -> Subproblem {
    let stop = AtomicFlag::new();
    let context =
        SolveContext::new(*g.model.settings, &stop, ProgressReporter::new(&|_| {})).unwrap();
    let mut subproblem = Subproblem::new(g, multipliers).unwrap();
    subproblem.solve_to(&context, length).unwrap();
    subproblem
}

fn craft_root(g: &TemplateGraph) -> Root {
    let sim = &g.model.settings.simulator_settings;
    let Missing { demand, reward } = g.model.roles.missing_at_start(sim);
    Root {
        state: SimulationState::new(sim),
        places: g.find(Effects::initial(sim), AFTER_NORMAL).unwrap(),
        demand,
        target: reward * UNIT,
    }
}

/// The values of length `k` for every node and every demand.
fn values(g: &TemplateGraph, subproblem: &Subproblem, k: u8) -> Vec<i32> {
    let demands = 0..=craft_root(g).demand;
    let nodes = g.graph.nodes().map(|(node, _)| {
        let node = g.graph.find(node).unwrap();
        let place = g.shape_for(subproblem.multipliers).place(node).unwrap();
        let bounds = subproblem.table.table().row(place, k.into());
        demands
            .clone()
            .map(move |demand| bounds.bound(demand, NO_WALK))
    });
    nodes.flatten().collect()
}

fn length_count(g: &TemplateGraph, subproblem: &Subproblem) -> usize {
    subproblem.table.filled_cells() / g.shape_for(subproblem.multipliers).cells_per_budget()
}

#[test]
fn limits_account_for_length_zero_and_keep_the_last_subproblem() {
    assert!(SubproblemLimits::for_lengths(30).is_none());
    for (lengths, subproblems, last) in [
        (31, 1, 30),
        (50, 1, 49),
        (62, 2, 60),
        (93, 3, 45),
        (203, 6, 39),
    ] {
        let limits = SubproblemLimits::for_lengths(lengths).unwrap();
        assert_eq!(limits.subproblems_at(30), subproblems);
        assert_eq!(limits.horizon_with(subproblems), last);
        assert!(limits.subproblems_at(last) >= (subproblems - 1).max(1));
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
        let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
        let bound = LagrangianBound::without_contour(&context, Requirement::Progress).unwrap();
        if progress == 120 {
            assert_eq!(bound.first_length(), 2);
        } else {
            // Thirty Basic Syntheses leave no step for quality.
            assert!(bound.first_length() > DEFAULT_HORIZON);
            assert!(!bound.candidate_lengths.is_empty());
        }
    }
}

#[test]
fn drop_the_oldest_subproblem_only_when_a_length_needs_its_memory() {
    let s = settings(&[Action::BasicSynthesis]);
    let g = graph(s, Requirement::Progress);
    let stop = AtomicFlag::new();
    let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
    let multipliers = |cp| Multipliers::unchecked([cp, 0, 0, 0]);
    let mut dual = LagrangianDual::new(g, SubproblemLimits::for_lengths(203).unwrap()).unwrap();
    for cp in 0..6 {
        dual.add_subproblem(multipliers(cp)).unwrap();
    }
    // Six subproblems of 33 lengths fit in 203 lengths. Six of 34 do not.
    for (end, oldest) in [(30, 0), (32, 0), (33, 1), (39, 1), (40, 2)] {
        dual.solve_subproblems_freeing_oldest(&context, end)
            .unwrap();
        assert!(
            dual.subproblems
                .iter()
                .map(|t| t.multipliers)
                .eq((oldest..6).map(multipliers))
        );
        for subproblem in &dual.subproblems {
            assert_eq!(length_count(&dual.graph, subproblem), usize::from(end) + 1);
        }
    }
}

// `free_unused_lengths` must keep every length that the layer reads, and `prepare` must fill the
// others again.
#[test]
fn freed_lengths_do_not_change_the_bound() {
    let mut rng = StdRng::seed_from_u64(0);
    let stop = AtomicFlag::new();
    for (requirement, adversarial) in [
        (Requirement::Progress, false),
        (Requirement::Quality, false),
        (Requirement::Quality, true),
    ] {
        let mut s = settings(&[]);
        s.simulator_settings.allowed_actions = ActionMask::all();
        s.simulator_settings.max_progress = 1000;
        s.simulator_settings.max_quality = 1000;
        s.simulator_settings.adversarial = adversarial;
        let sim = s.simulator_settings;
        let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
        let mut freed = LagrangianBound::without_contour(&context, requirement).unwrap();
        let mut full = LagrangianBound::without_contour(&context, requirement).unwrap();
        let (mut live, mut total) = (0, 0);
        for horizon in (14..=16).filter_map(NonZeroU8::new) {
            let mut expected = full.prepare(&context, horizon).unwrap();
            let mut layers = freed.prepare(&context, horizon).unwrap();
            let [dual, all] = [&layers.bound.dual, &expected.bound.dual];
            for (subproblem, expected) in dual.subproblems.iter().zip(&all.subproblems) {
                for k in 0..horizon.get() {
                    let expected = values(&all.graph, expected, k);
                    assert_eq!(values(&dual.graph, subproblem, k), expected);
                }
            }
            for steps_left in (1..=horizon.get()).rev().filter_map(NonZeroU8::new) {
                expected.shorten_to(steps_left);
                let expected = expected.layer_bound();
                layers.shorten_to(steps_left);
                layers.free_unused_lengths();
                let layer = layers.layer_bound();
                let dual = &layer.bound.dual;
                for subproblem in &dual.subproblems {
                    assert_eq!(
                        length_count(&dual.graph, subproblem),
                        steps_left.get().into()
                    );
                }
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
        }
        assert!(live > total / 20 && live < total, "{live} of {total}");
    }
}

#[test]
fn unused_lengths_are_freed_before_a_subproblem() {
    let mut s = settings(&[]);
    s.simulator_settings.allowed_actions = ActionMask::all();
    let stop = AtomicFlag::new();
    let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
    let mut bound = LagrangianBound::without_contour(&context, Requirement::Quality).unwrap();
    let subproblems = [0, 100].map(|cp| {
        let multipliers = Multipliers::unchecked([cp, 0, 0, 0]);
        solve(&bound.dual.graph, multipliers, 8)
    });
    bound.dual.subproblems = subproblems.into();
    let mut layers = bound.prepare(&context, 9.try_into().unwrap()).unwrap();
    layers.shorten_to(7.try_into().unwrap());
    for sizes in [&[7, 7][..], &[7]] {
        assert_eq!(layers.free_unused_lengths_or_oldest_subproblem(), Ok(()));
        let dual = &layers.bound.dual;
        let counts = dual.subproblems.iter();
        let counts = counts.map(|subproblem| length_count(&dual.graph, subproblem));
        assert!(counts.eq(sizes.iter().copied()));
    }
    assert_eq!(
        layers.free_unused_lengths_or_oldest_subproblem(),
        Err(OutOfMemory)
    );
}

#[test]
fn subproblems_of_every_length_fit_in_the_limits() {
    for lengths in 31..=800 {
        let limits = SubproblemLimits::for_lengths(lengths).unwrap();
        for end in 0..=limits.horizon_with(limits.subproblems_at(30)) {
            assert!(
                limits.subproblems_at(end) * (usize::from(end) + 1) <= lengths,
                "{lengths} {end}"
            );
        }
    }
}

#[test]
fn rows_without_waste_not_bound_the_others_when_durability_is_free() {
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
    for (s, requirement, exact) in [
        (all, Requirement::Progress, true),
        (all, Requirement::Quality, true),
        (adversarial, Requirement::Quality, true),
        (adversarial, Requirement::Progress, true),
        (prudent, Requirement::Progress, false),
    ] {
        for multipliers in [Multipliers::ZERO, Multipliers::unchecked([100, 0, 50, 70])] {
            let g = graph(s, requirement);
            let root = craft_root(&g);
            let shared = solve(&g, multipliers, 6);
            let mut without = graph(s, requirement);
            without.free_durability = without.exact.stand_in(|node| *node).unwrap();
            let full = solve(&without, multipliers, 6);
            let mut equal = true;
            for k in 0..=6 {
                let [shared, full] = [(&g, &shared), (&without, &full)]
                    .map(|(g, subproblem)| values(g, subproblem, k));
                for (a, b) in shared.iter().zip(&full) {
                    assert!(a >= b, "{k}");
                    equal &= a == b;
                }
            }
            assert_eq!(equal, exact);
            for (k, demand) in (1..=6).flat_map(|k| (0..=root.demand).map(move |d| (k, d))) {
                let a = shared.cut_of_longest_walk(&g, Root { demand, ..root }, k);
                let full_root = Root {
                    demand,
                    ..craft_root(&without)
                };
                assert_eq!(
                    a,
                    full.cut_of_longest_walk(&without, full_root, k),
                    "{k} {demand}"
                );
            }
        }
    }
}

#[test]
fn perfection_gives_both_cuts_in_order_even_at_a_tie() {
    // Basic Touch, a credited wait and Groundwork.
    let path = Cut::new(100, [-36, -6, 1, 0]);
    let alternatives = path * optional_perfection();
    assert!(
        alternatives
            .into_iter()
            .eq([path, Cut::new(100, [-36, -2, 0, 0])])
    );
    let settings = settings(&[Action::BasicSynthesis, Action::TrainedPerfection]);
    let g = graph(settings, Requirement::Progress);
    let mut state = SimulationState::new(&settings.simulator_settings);
    state.effects.set_manipulation(3);
    for wait in [5, 12, 20] {
        let multipliers = Multipliers::unchecked([1, 3, wait, 0]);
        let best = alternatives.eval(multipliers.coordinates(), UNIT).0;
        assert_eq!(best, UNIT * 100 - 36 - 18 + wait.max(12));
        assert_eq!(
            best,
            multipliers.value(path) + multipliers.value_of_perfection(state.effects)
        );

        let subproblem = Subproblem::new(&g, multipliers).unwrap();
        // Two remaining steps allow only one more Manipulation tick.
        let expected = i32::from(state.cp) + 3 * (i32::from(state.durability / 5) + 2);
        for (available, active, bonus) in [
            (true, false, (12 - wait).max(0)),
            (false, true, 12),
            (false, false, 0),
        ] {
            let mut state = state;
            state.effects.set_trained_perfection_available(available);
            state.effects.set_trained_perfection_active(active);
            let value = subproblem.value_of_resources(state.into(), state.effects, 2);
            assert_eq!(value, expected + bonus);
        }
    }
}

#[test]
fn resources_include_only_effects_that_the_state_has() {
    let settings = settings(&[Action::BasicSynthesis]);
    let g = graph(settings, Requirement::Progress);
    let multipliers = Multipliers::unchecked([0, 3, 0, 7]);
    let subproblem = Subproblem::new(&g, multipliers).unwrap();
    let mut state = SimulationState::new(&settings.simulator_settings);
    state.durability = 0;
    // A state may overdraw its durability by one unit.
    for (manipulation, heart_and_soul, k, expected) in [
        (0, false, 6, 3),
        (3, false, 6, 3 * (1 + 3)),
        (3, false, 3, 3 * (1 + 2)),
        (0, true, 6, 3 + 7),
    ] {
        state.effects.set_manipulation(manipulation);
        state.effects.set_heart_and_soul_available(heart_and_soul);
        let value = subproblem.value_of_resources(state.into(), state.effects, k);
        assert_eq!(value, expected);
    }
}

/// Compute every value again from the changes of each move.
fn scalar_check(subproblem: &Subproblem, g: &TemplateGraph) {
    let width = craft_root(g).demand as usize + 1;
    let ids: FxHashMap<Template, usize> =
        (g.graph.nodes().map(|(&node, _)| node)).zip(0..).collect();
    let lengths: Vec<_> = (0..=6).map(|k| values(g, subproblem, k)).collect();
    let [cp, durability, wait, heart_and_soul] = subproblem.multipliers.coordinates();
    for (k, demand) in (0..=6_usize).flat_map(|k| (0..width).map(move |demand| (k, demand))) {
        let after = |(child, edge): (&Template, &Edge)| {
            let steps = usize::from(edge.steps);
            let rest = k.checked_sub(steps)?;
            let demand = demand.saturating_sub(edge.toward_demand.into());
            let value = if rest == 0 {
                (demand == 0 && edge.can_end).then_some(0)?
            } else {
                match lengths[rest][ids[child] * width + demand] {
                    NO_WALK => return None,
                    value => value,
                }
            };
            let changes = edge.changes(&g.changes).iter().map(|change| {
                UNIT * change.reward
                    + cp * i32::from(change.cp)
                    + durability * i32::from(change.durability)
                    + wait * i32::from(change.waits)
                    + heart_and_soul * i32::from(change.heart_and_soul)
            });
            Some(value + changes.max().unwrap() - UNIT * edge.value_below_first_outcome())
        };
        for (node, moves) in g.graph.nodes() {
            let best = moves.filter_map(|outcomes| match outcomes {
                Outcomes::Single(outcome) => after(outcome),
                Outcomes::Worst([a, b]) => Some(after(a)?.min(after(b)?)),
            });
            let value = lengths[k][ids[node] * width + demand];
            assert_eq!(
                best.max().unwrap_or(NO_WALK),
                value,
                "{k} {node:?} {demand}"
            );
        }
    }
}

#[test]
fn subproblems_match_the_changes_one_at_a_time_and_attaining_walks() {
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
        let g = graph(s, Requirement::Progress);
        assert_eq!(pairs(&g) > 0, adversarial);
        let x = DualDomain::new(&s.simulator_settings)
            .unwrap()
            .nearest_multipliers(&solution([cp, 4000, 0, 0], UNIT))
            .unwrap();
        let subproblem = solve(&g, x, 6);
        scalar_check(&subproblem, &g);
        let stop = AtomicFlag::new();
        let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
        let mut delayed = Subproblem::new(&g, x).unwrap();
        let mut used = 0;
        for k in [1, 1, 4, 2, 6] {
            used = used.max(k + 1);
            delayed.solve_to(&context, k).unwrap();
            assert_eq!(length_count(&g, &delayed), used.into());
            for k in 0..used {
                assert_eq!(values(&g, &delayed, k), values(&g, &subproblem, k));
            }
            assert_eq!(
                context.statistics().bound_values,
                delayed.table.filled_cells()
            );
        }
        let root = craft_root(&g);
        for (k, demand) in (1..=6).flat_map(|k| (0..=root.demand).map(move |d| (k, d))) {
            let root = Root { demand, ..root };
            let cut = subproblem.cut_of_longest_walk(&g, root, k);
            assert_eq!(cut.is_some(), subproblem.dual_function(root, k) != NO_WALK);
        }
    }
}

// For each reachable prefix and exact suffix length, maximize raw quality by
// enumeration. All tested multipliers must cover this value by themselves.
struct Check<'a> {
    settings: SolverSettings,
    g: &'a TemplateGraph,
    subproblems: &'a [Subproblem],
    verified: usize,
}

impl Check<'_> {
    fn best(&mut self, state: SimulationState, k: u8) -> Option<u16> {
        if state.is_final(&self.settings.simulator_settings) {
            return (k == 0 && state.progress >= self.settings.max_progress())
                .then_some(state.quality);
        }
        let mut best = None;
        for a in FULL_SEARCH_ACTIONS {
            let steps = a.steps();
            if steps <= k
                && let Ok(child) = use_action_combo(&self.settings, state, a)
            {
                best = best.max(self.best(child, k - steps));
            }
        }
        let [first, second] = UNRELIABLE_LEVELS.cases(state.unreliable_quality);
        if let Some(quality) = best
            && self.g.find(state.effects, first.0).is_some()
        {
            let model = &self.g.model;
            let demand = model.progress_needed(state.effects) - i32::from(state.progress);
            // In the transposed table this exact suffix certifies that
            // the progress demand can be met at any smaller quality target.
            let q = if model.roles.requirement == Requirement::Quality {
                self.settings.max_quality().min(quality)
            } else {
                quality
            };
            for (unreliable_level, more) in [first, second] {
                let places = self.g.find(state.effects, unreliable_level).unwrap();
                let missing = (i32::from(q) - i32::from(state.quality) - more).max(0);
                let Missing { demand, reward } = model.roles.missing(demand.max(0), missing);
                for subproblem in self.subproblems {
                    assert!(
                        subproblem.completion_bound(state, k, places, demand) >= reward * UNIT,
                        "{k} {state:?} {quality} {unreliable_level} {:?}",
                        subproblem.multipliers
                    );
                }
            }
            self.verified += 1;
        }
        best
    }
}

#[test]
fn no_multipliers_exclude_a_real_suffix() {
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
        for (requirement, adversarial) in [Requirement::Progress, Requirement::Quality]
            .into_iter()
            .flat_map(|requirement| [false, true].map(|a| (requirement, a)))
        {
            s.simulator_settings.adversarial = adversarial;
            let g = graph(s, requirement);
            let domain = DualDomain::new(&s.simulator_settings).unwrap();
            let multipliers = [
                [0, 0, 0, 0],
                [0, 70, 0, 0],
                [9, 110, 5, 0],
                [30, 160, 0, 300],
                [1, 5, 500, 5000],
                [0, 0, 0, 5000],
            ];
            let subproblems = multipliers
                .map(|x| solve(&g, domain.nearest_multipliers(&solution(x, 1)).unwrap(), 5));
            let mut check = Check {
                settings: s,
                g: &g,
                subproblems: &subproblems,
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
fn upper_agrees_with_every_subproblem_when_heart_and_soul_has_a_multiplier() {
    let mut rng = StdRng::seed_from_u64(0);
    let mut s = settings(&[]);
    s.simulator_settings.allowed_actions = ActionMask::all();
    s.simulator_settings.max_progress = 2000;
    s.simulator_settings.max_quality = 2000;
    for (requirement, adversarial) in [
        (Requirement::Progress, false),
        (Requirement::Quality, false),
        (Requirement::Progress, true),
        (Requirement::Quality, true),
    ] {
        s.simulator_settings.adversarial = adversarial;
        let sim = s.simulator_settings;
        let checked = CheckedSettings::new(s).unwrap();
        let g = graph(s, requirement);
        let domain = DualDomain::new(&sim).unwrap();
        let subproblems = [[0, 60, 20, 90], [5, 0, 10, 0], [1, 5, 10, 50]].map(|x| {
            let multipliers = domain.nearest_multipliers(&solution(x, 1)).unwrap();
            solve(&g, multipliers, 8)
        });
        let mut dual = LagrangianDual::new(g, SubproblemLimits::for_lengths(203).unwrap()).unwrap();
        dual.subproblems = subproblems.into();
        let mut bound = LagrangianBound {
            dual,
            spent_work: CellUpdates::default(),
            candidate_lengths: 1..=9,
            stopped: Stopped::GapClosed,
        };
        let stop = AtomicFlag::new();
        let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
        let mut layers = bound.prepare(&context, 12.try_into().unwrap()).unwrap();
        let (mut live, mut total) = (0, 0);
        // The last three layers have no room for every action.
        for steps_left in (4..=12).rev().filter_map(NonZeroU8::new) {
            layers.shorten_to(steps_left);
            let layer = layers.layer_bound();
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
                                "{requirement:?} {adversarial} {:?}",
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
    for requirement in [Requirement::Progress, Requirement::Quality].repeat(3) {
        let (s, actions) = crate::tropical::horizon::tests::random_craft(&mut rng, 8);
        let sim = &s.simulator_settings;
        let steps = actions.iter().map(|a| a.steps()).sum::<u8>();
        let steps = NonZeroU8::new(steps).unwrap();
        let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
        let mut bound = LagrangianBound::without_contour(&context, requirement).unwrap();
        assert!(bound.candidate_lengths.contains(&steps.get()));
        // Also check the subproblems that this adds.
        let check = bound.run_cutting_planes(&context, steps, CellUpdates(u64::MAX));
        assert!(check == Ok(Verdict::Unknown));
        let mut layers = bound.prepare(&context, steps).ok().unwrap();
        let mut state = SimulationState::new(sim);
        for action in &actions[..actions.len() - 1] {
            state = use_action_combo(&s, state, *action).unwrap();
            let Some(Child::Unfinished(child)) = layers
                .layer_bound()
                .after(action.steps().try_into().unwrap())
            else {
                unreachable!()
            };
            assert!(child.allows(state), "{actions:?} {action:?}");
            let steps_left = child.steps_left();
            layers.shorten_to(steps_left);
        }
    }
}

#[test]
fn chosen_multipliers_lower_the_bound_of_the_root_and_do_not_exclude_a_real_macro() {
    let stop = AtomicFlag::new();
    let mut rng = StdRng::seed_from_u64(0);
    let (mut lowered, mut excluded) = (0, 0);
    for requirement in [Requirement::Progress, Requirement::Quality].repeat(3) {
        let (s, actions) = crate::tropical::horizon::tests::random_craft(&mut rng, 12);
        let total = actions.iter().map(|a| a.steps()).sum::<u8>();
        let context = SolveContext::new(s, &stop, ProgressReporter::new(&|_| {})).unwrap();
        let mut bound = LagrangianBound::without_contour(&context, requirement).unwrap();
        for steps in bound.first_length()..=total {
            bound
                .dual
                .solve_subproblems_freeing_oldest(&context, steps)
                .unwrap();
            let upper = |bound: &LagrangianBound| {
                let dual = &bound.dual;
                let subproblems = dual.subproblems.iter();
                subproblems
                    .map(|subproblem| subproblem.dual_function(dual.root, steps))
                    .min()
            };
            let (before, count) = (upper(&bound), bound.dual.subproblems.len());
            let work = bound.dual.subproblem_work(steps);
            let length = NonZeroU8::new(steps).unwrap();
            for affordable in [0, 20] {
                let limit = CellUpdates(bound.spent_work.0 + affordable * work.0 + work.0 - 1);
                let check = bound.run_cutting_planes(&context, length, limit).unwrap();
                assert!(bound.spent_work <= limit);
                assert!(bound.dual.subproblems.len() <= count.max(LEAST_SUBPROBLEMS_IN_SEARCH));
                assert!(steps < total || check == Verdict::Unknown, "{actions:?}");
                if affordable == 0 {
                    assert_eq!(
                        (upper(&bound), bound.dual.subproblems.len()),
                        (before, count)
                    );
                } else {
                    assert_eq!(
                        check == Verdict::Impossible,
                        bound.dual.at_length(steps).rules_out()
                    );
                }
            }
            assert!(upper(&bound) <= before);
            lowered += usize::from(upper(&bound) < before);
        }
        // `build` excluded this length. Keep only a subproblem that does not exclude it.
        let shorter = NonZeroU8::new(bound.first_length() - 1).unwrap();
        let subproblem = solve(&bound.dual.graph, Multipliers::ZERO, shorter.get());
        bound.dual.subproblems = vec![subproblem];
        if !bound.dual.at_length(shorter.get()).rules_out() {
            let check = bound.run_cutting_planes(&context, shorter, CellUpdates(u64::MAX));
            assert!(check == Ok(Verdict::Impossible));
            excluded += 1;
        }
    }
    assert!(lowered > 5 && excluded > 2, "{lowered} {excluded}");
}
