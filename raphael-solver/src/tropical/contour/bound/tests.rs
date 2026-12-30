use super::{
    plan::Plan,
    schedule::{Graph, tests::compile},
    *,
};
use crate::tropical::{CheckedSettings, Query, state_block::StateBlock, tests::settings};
use rustc_hash::FxHashSet;

impl PlannedBound {
    /// A plan for the first table with wide columns.
    pub(in crate::tropical) fn with_wide_columns(self, stop: &AtomicFlag) -> Self {
        let first = select(self.settings, stop, |plan| match plan.column_width() {
            ColumnWidth::Narrow => Err((
                refusal::Refusal::TableTooLarge.into(),
                Box::new(plan.into_plan()),
            )),
            ColumnWidth::Wide => Ok(EstimatedPlan::new(plan)),
        })
        .unwrap();
        assert!(first.accepted.is_some());
        Self {
            settings: self.settings,
            first,
            view: None,
        }
    }

    pub(in crate::tropical) fn without_memory(mut self) -> Self {
        self.first.refusals.0.push(refusal::Refusal::OutOfMemory);
        self
    }
}

impl BuiltBound {
    pub(super) fn table(self) -> Option<Bound> {
        match self {
            Self::Table(bound) => Some(bound),
            Self::View(_) | Self::SearchWithoutTable => None,
        }
    }
}

impl Bound {
    pub(in crate::tropical::contour) fn build(
        query: &Query<'_>,
        stats: &mut Statistics,
    ) -> Option<Self> {
        let planned = PlannedBound::new(query.settings(), query.stop()).ok()?;
        planned.build(query.stop(), stats).ok()?.0.table()
    }

    pub(in crate::tropical::contour) fn coarse(
        query: &Query<'_>,
        progress_scale: i32,
        stats: &mut Statistics,
    ) -> Option<Self> {
        let graph = schedule::Graph::compile(*query.settings(), query.stop()).ok()?;
        let table = Table::try_columns(&graph, progress_scale, 1, query.stop())?;
        Some(Self::new(graph.nodes, table, stats))
    }
}

mod suffixes {
    use super::*;
    use crate::actions::{FULL_SEARCH_ACTIONS, use_action_combo};
    use rustc_hash::FxHashMap;

    fn best_quality(
        sim: &crate::SolverSettings,
        state: SimulationState,
        best: &mut FxHashMap<SimulationState, Option<u16>>,
    ) -> Option<u16> {
        if let Some(&known) = best.get(&state) {
            return known;
        }
        let settings = &sim.simulator_settings;
        if state.is_final(settings) {
            return (state.progress >= settings.max_progress)
                .then_some(state.quality.min(settings.max_quality));
        }
        let answer = FULL_SEARCH_ACTIONS
            .iter()
            .filter_map(|&a| use_action_combo(sim, state, a).ok())
            .filter_map(|child| best_quality(sim, child, best))
            .max();
        best.insert(state, answer);
        answer
    }

    fn check_suffixes(settings: crate::SolverSettings) {
        let sim = &settings.simulator_settings;
        let mut best = FxHashMap::default();
        assert!(best_quality(&settings, SimulationState::new(sim), &mut best).is_some());
        let stop = AtomicFlag::new();
        let [.., widest] = policy::WIDTHS;
        for progress_scale in policy::WIDTHS.into_iter().chain([2 * widest]) {
            for layers in [1, 3, 6] {
                let graph = Graph::compile(CheckedSettings::new(settings).unwrap(), &stop).unwrap();
                let table = Table::try_columns(&graph, progress_scale, layers, &stop);
                let table = table.unwrap();
                let table = Bound::new(graph.nodes, table, &mut Statistics::default());
                for (&s, &score) in &best {
                    if let Some(q) = score {
                        assert!(
                            table.upper(s) >= Some(u32::from(q)),
                            "{s:?} {sim:?} {progress_scale} {layers} {q}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn specialist_credit_preserves_legal_suffixes() {
        use Action::*;
        let mut settings = crate::tropical::tests::settings(&[
            BasicSynthesis,
            BasicTouch,
            RapidSynthesis,
            StellarSteadyHand,
            HastyTouch,
            DaringTouch,
            Veneration,
            Innovation,
            Manipulation,
            PrudentTouch,
            ByregotsBlessing,
        ]);
        let sim = &mut settings.simulator_settings;
        sim.base_quality = 101;
        sim.max_quality = 2000;
        let basic = sim.allowed_actions;
        let with_heart = basic
            .add(HeartAndSoul)
            .add(IntensiveSynthesis)
            .add(PreciseTouch)
            .add(TricksOfTheTrade);

        for backload_progress in [false, true] {
            for allowed_actions in [
                with_heart,
                basic.add(QuickInnovation),
                with_heart.add(QuickInnovation),
            ] {
                for (max_cp, max_durability, max_progress, base_progress) in
                    [(18, 25, 505, 101), (32, 30, 611, 113)]
                {
                    for stellar_steady_hand_charges in [1, 2, 3, 4] {
                        check_suffixes(crate::SolverSettings {
                            simulator_settings: Settings {
                                max_cp,
                                max_durability,
                                max_progress,
                                base_progress,
                                allowed_actions,
                                stellar_steady_hand_charges,
                                backload_progress,
                                ..settings.simulator_settings
                            },
                            ..settings
                        });
                    }
                }
            }
        }
    }

    #[test]
    fn the_credit_for_repairs_includes_the_cp_of_tricks() {
        use Action::*;
        let mut settings = crate::tropical::tests::settings(&[
            BasicSynthesis,
            BasicTouch,
            HeartAndSoul,
            IntensiveSynthesis,
            TricksOfTheTrade,
            MasterMend,
        ]);
        let sim = &mut settings.simulator_settings;
        // Here Master Mend restores 3 units for 88 CP. A unit costs 29.5 CP after rounding, so
        // `Budget` needs a credit. This is not the case at most other durabilities.
        (sim.max_durability, sim.max_cp) = (20, 106);
        (sim.max_progress, sim.base_progress) = (505, 101);
        (sim.max_quality, sim.base_quality) = (2000, 101);
        check_suffixes(settings);
    }

    #[test]
    fn adversarial_bounds_cover_every_reachable_state() {
        use Action::*;
        for (max_cp, max_durability, max_progress, actions) in [
            (
                64,
                40,
                205,
                &[
                    BasicSynthesis,
                    BasicTouch,
                    StandardTouch,
                    AdvancedTouch,
                    Observe,
                    QuickInnovation,
                ][..],
            ),
            (
                90,
                30,
                505,
                &[
                    BasicSynthesis,
                    Groundwork,
                    PreparatoryTouch,
                    PreciseTouch,
                    TricksOfTheTrade,
                    HeartAndSoul,
                    GreatStrides,
                    ByregotsBlessing,
                    WasteNot,
                ],
            ),
        ] {
            let mut settings = crate::tropical::tests::settings(actions);
            let sim = &mut settings.simulator_settings;
            sim.adversarial = true;
            sim.max_cp = max_cp;
            sim.max_durability = max_durability;
            sim.max_progress = max_progress;
            sim.base_progress = 101;
            sim.base_quality = 101;
            sim.max_quality = 4000;
            check_suffixes(settings);
        }
    }
}

pub(super) fn small_plan() -> Plan {
    let mut settings = settings(&[Action::BasicSynthesis, Action::BasicTouch]);
    settings.simulator_settings.max_progress = 100;
    let stop = AtomicFlag::new();
    let graph = compile(CheckedSettings::new(settings).unwrap());
    Plan::with_columns(&graph.index_rows().unwrap(), policy::WIDTHS[0], &stop).unwrap()
}

#[test]
fn cancellation_stops_planning() {
    let stop = AtomicFlag::new();
    stop.set();
    let settings = CraftSettings::new(settings(&[Action::BasicSynthesis])).unwrap();
    let error = PlannedBound::new(settings, &stop).err();
    assert_eq!(error, Some(SolverException::Interrupted));
}

#[test]
fn a_state_that_cannot_finish_has_no_bound_at_any_target() {
    use Action::*;
    let stop = AtomicFlag::new();
    for target in [1000, u16::MAX - 1, u16::MAX] {
        for adversarial in [false, true] {
            let mut s = settings(&[BasicTouch, PreparatoryTouch, Innovation, BasicSynthesis]);
            let sim = &mut s.simulator_settings;
            // The craft needs five actions, and each takes 10 durability. The table lets CP pay
            // for durability, so the CP must be too low for that.
            (sim.max_progress, sim.max_cp, sim.max_durability) = (600, 90, 50);
            (sim.max_quality, sim.base_quality) = (target, 1446);
            sim.adversarial = adversarial;
            let state = SimulationState {
                durability: 40,
                ..SimulationState::new(sim)
            };
            let settings = CraftSettings::new(s).unwrap();
            let planned = PlannedBound::new(settings, &stop).unwrap();
            let (bound, _) = planned.build(&stop, &mut Statistics::default()).unwrap();
            let bound = bound.table().unwrap();
            for quality in [0, target / 2, target] {
                assert_eq!(bound.upper(SimulationState { quality, ..state }), None);
            }
        }
    }
}

#[test]
fn every_charge_but_one_adds_work() {
    let mut sim = settings(&[]).simulator_settings;
    let mut work = |charges| {
        sim.stellar_steady_hand_charges = charges;
        PlannedBound::small_work(&sim, 100)
    };
    let one = work(1);
    assert!(one > 0);
    assert_eq!([work(0), work(3)], [one, 3 * one]);
}

#[test]
fn scalar_and_frozen_lookups_agree_on_both_sides_of_the_limit() {
    use Action::*;
    let mut settings = settings(&[
        BasicSynthesis,
        BasicTouch,
        PreparatoryTouch,
        ByregotsBlessing,
        Innovation,
        GreatStrides,
        WasteNot,
        MasterMend,
    ]);
    // No macro reaches this quality, so a lookup returns it only if it reads no cell.
    let target = 10_000;
    settings.simulator_settings.max_quality = target;
    let sim = settings.simulator_settings;
    let stop = AtomicFlag::new();
    let progress: [u16; StateBlock::LEN] = std::array::from_fn(|i| 45 * i as u16);
    let quality: [u16; StateBlock::LEN] = std::array::from_fn(|i| 7 * i as u16);
    // Adversarial mode without and with possible losses. The losses are at all levels and between
    // them.
    let modes = [(false, 0), (true, 0), (true, sim.base_quality)];
    let mut lowered_by_poor = 0;
    for (adversarial, loss_step) in modes {
        settings.simulator_settings.adversarial = adversarial;
        let unreliable_quality: [u16; StateBlock::LEN] =
            std::array::from_fn(|i| loss_step * i as u16);
        let graph = compile(CheckedSettings::new(settings).unwrap());
        let table = Table::try_columns(&graph, policy::WIDTHS[0], 1, &stop).unwrap();
        let bound = Bound::new(graph.nodes, table, &mut Statistics::default());
        let schedule = bound.table.schedule();
        // `Table::check` can notice a wrong phase only in a table with a phase that is not 0.
        let has_phase = |place: &Place| place.potential.phase != 0;
        assert!(schedule.places.iter().flatten().any(has_phase));
        let (mut without_row, mut within, mut above) = (0, 0, 0);
        let mut has_row = [false; LossLevel::COUNT];
        for &node in bound.nodes.by_id() {
            has_row[node.loss.index()] |= bound.locate(node).is_some();
        }
        assert_eq!(
            has_row,
            [true, adversarial, adversarial, adversarial, adversarial]
        );
        // The nodes do not tell whether a specialist action is available. This craft has none.
        let all_effects: FxHashSet<_> = (bound.nodes.by_id().iter())
            .map(|node| {
                (node.effects)
                    .with_heart_and_soul_available(false)
                    .with_quick_innovation_available(false)
            })
            .collect();
        for effects in all_effects {
            let state = |cp, i: usize| SimulationState {
                effects,
                cp,
                progress: progress[i],
                quality: quality[i],
                unreliable_quality: unreliable_quality[i],
                ..SimulationState::new(&sim)
            };
            let without_loss = bound.locate(Node {
                effects,
                loss: LossLevel::NONE,
            });
            let Some(frozen) = bound.freeze(effects) else {
                assert!(without_loss.is_none());
                assert_eq!(bound.upper(state(sim.max_cp, 0)), Some(target.into()));
                without_row += 1;
                continue;
            };
            for cp in 0..=sim.max_cp {
                let upper = frozen.upper(States {
                    cp: i32x8::splat(cp.into()),
                    durability: i32x8::splat(sim.max_durability.into()),
                    progress: i32x8::new(progress.map(i32::from)),
                    quality: i32x8::new(quality.map(i32::from)),
                    unreliable_quality: i32x8::new(unreliable_quality.map(i32::from)),
                });
                let expected: [i32; StateBlock::LEN] =
                    std::array::from_fn(|i| bound.upper(state(cp, i)).map_or(-1, |v| v as i32));
                assert_eq!(upper.to_array(), expected, "{effects:?} {cp}");
                for (i, &upper) in expected.iter().enumerate() {
                    let state = state(cp, i);
                    let normal = bound.upper_in(
                        state,
                        WorstCase::split(state.unreliable_quality, bound.nodes.loss_samples)
                            .as_slice()[0],
                    );
                    lowered_by_poor +=
                        usize::from(normal.is_some_and(|normal| upper < normal as i32));
                }
                let Some(place) = without_loss else {
                    continue;
                };
                let layer = schedule.budget.state(state(cp, 0), place.potential) as usize;
                if bound.table.values().cells(layer, place.row).is_none() {
                    let normal = expected.iter().zip(unreliable_quality);
                    assert!(
                        normal
                            .filter(|(_, unreliable)| *unreliable == 0)
                            .all(|(upper, _)| *upper >= i32::from(target))
                    );
                    above += 1;
                } else {
                    // The other states may need less progress than the first column of the layer.
                    assert!(expected[0] < i32::from(target), "{effects:?} {cp}");
                    within += 1;
                }
            }
        }
        assert!(
            without_row > 0 && within > 0 && above > 0,
            "{without_row} {within} {above}"
        );
    }
    assert!(lowered_by_poor > 100, "{lowered_by_poor}");
}
