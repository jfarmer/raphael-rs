use super::*;
use crate::SolverSettings;
use crate::tropical::{
    horizon::reward_in_exact_steps, template_graph::check_buffs_to_play, tests::settings,
};
use raphael_sim::{ActionMask, Condition, SimulationState, SpecialQualityState};

pub(in crate::tropical::horizon::lagrangian_bound) fn graph(
    s: SolverSettings,
    requirement: Requirement,
) -> TemplateGraph {
    let s = CheckedSettings::new(s).unwrap();
    let memory = MemoryBudget::unlimited();
    TemplateGraph::new(
        s,
        requirement,
        reward_in_exact_steps,
        &memory,
        &AtomicFlag::new(),
    )
    .unwrap()
}

/// The number of moves with two outcomes.
pub(in crate::tropical::horizon::lagrangian_bound) fn pairs(g: &TemplateGraph) -> usize {
    let moves = g.graph.nodes().flat_map(|(_, moves)| moves);
    moves
        .filter(|outcomes| matches!(outcomes, Outcomes::Worst(_)))
        .count()
}

#[test]
fn a_wait_covers_repairs_and_active_great_strides() {
    let mut s = settings(&[Action::GreatStrides, Action::MasterMend]);
    // Enough for Master's Mend to restore durability to more than a node starts with.
    s.simulator_settings.max_durability = 1000;
    let g = graph(s, Requirement::Progress);
    // The start, a node without effects and a node with Great Strides. Each has a wait.
    let mut moves: Vec<_> = g.graph.nodes().map(|(_, moves)| moves.count()).collect();
    moves.sort_unstable();
    assert_eq!(moves, [1, 2, 2]);
}

#[test]
fn each_row_reads_its_own_changes() {
    use Action::{BasicSynthesis, CarefulSynthesis, MuscleMemory};

    // If quality is the requirement, the three syntheses share an edge. Only the first row
    // can use Muscle Memory. Its CP cost distinguishes it from Careful Synthesis.
    let s = settings(&[BasicSynthesis, MuscleMemory, CarefulSynthesis]);
    let g = graph(s, Requirement::Quality);
    let rows = g.graph.nodes().map(|(_, moves)| {
        let mut edges = moves.map(|outcomes| {
            let Outcomes::Single((_, edge)) = outcomes else {
                panic!("each synthesis has one outcome");
            };
            edge.changes(&g.changes)
        });
        assert_eq!(edges.next().unwrap(), [ResourceChange::WAIT]);
        let synthesis = edges.next().unwrap();
        assert!(edges.next().is_none());
        synthesis.iter().map(|change| change.cp).collect::<Vec<_>>()
    });
    assert_eq!(rows.collect::<Vec<_>>(), [vec![0, -6, -7], vec![0, -7]]);
}

#[test]
fn find_ignores_effects_that_the_graph_leaves_out() {
    let g = graph(settings(&[Action::GreatStrides]), Requirement::Progress);
    let find = |effects| {
        let places = g.find(effects, AFTER_NORMAL);
        places.map(
            |Places {
                 exact,
                 free_durability,
             }| format!("{exact:?} {free_durability:?}"),
        )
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
fn a_graph_with_too_many_columns_is_declined() {
    let mut s = settings(&[Action::BasicSynthesis, Action::TrainedEye]);
    s.simulator_settings.max_quality = u16::MAX;
    for (base_quality, declined) in [(6, true), (7, false)] {
        s.simulator_settings.base_quality = base_quality;
        let s = CheckedSettings::new(s).unwrap();
        let memory = MemoryBudget::unlimited();
        let stop = AtomicFlag::new();
        let g = TemplateGraph::new(
            s,
            Requirement::Quality,
            reward_in_exact_steps,
            &memory,
            &stop,
        );
        assert_eq!(g.is_err(), declined, "{base_quality}");
    }
}

#[test]
fn a_touch_has_the_outcomes_of_both_conditions() {
    let mut s = settings(&[Action::BasicTouch, Action::Innovation, Action::GreatStrides]);
    s.simulator_settings.adversarial = true;
    let g = graph(s, Requirement::Progress);
    s.simulator_settings.adversarial = false;
    let mut checked = 0;
    for (node, moves) in g.graph.nodes() {
        if node.unreliable_level != AFTER_NORMAL {
            continue;
        }
        let touches = moves.filter_map(|outcomes| match outcomes {
            Outcomes::Single(_) => None,
            Outcomes::Worst(pair) => Some(pair.map(|(_, edge)| {
                let [change] = edge.changes(&g.changes) else {
                    panic!("only Basic Touch can be Poor");
                };
                change.reward - edge.value_below_first_outcome()
            })),
        });
        let touches: Vec<_> = touches.collect();
        if node.buffs.adversarial_guard_active() {
            assert!(touches.is_empty());
            continue;
        }
        let state = SimulationState {
            effects: node.buffs,
            ..SimulationState::new(&s.simulator_settings)
        };
        let outcomes = [Condition::Normal, Condition::Poor].map(|condition| {
            let after = state.use_action(Action::BasicTouch, condition, &s.simulator_settings);
            i32::from(after.unwrap().quality)
        });
        assert_eq!(touches, [outcomes]);
        checked += 1;
    }
    assert!(checked > 10);
}

#[test]
fn buffs_to_play_have_the_best_steps() {
    for requirement in [Requirement::Progress, Requirement::Quality] {
        for backload_progress in [false, true] {
            let mut sim = settings(&[]).simulator_settings;
            sim.allowed_actions = ActionMask::all().remove(Action::TrainedPerfection);
            sim.stellar_steady_hand_charges = 1;
            sim.backload_progress = backload_progress;
            let roles = Roles::new(&sim, requirement);
            let initial = Effects::initial(&sim);
            check_buffs_to_play(
                sim,
                |craft| roles.reduce(craft),
                |buffs| [Roles::buffs_to_play(buffs, initial)],
            );
        }
    }
}

#[test]
fn projection_matches_integer_division() {
    for requirement in [Requirement::Progress, Requirement::Quality] {
        for base in [1, 7, 100, 333, 1999, 2000] {
            let mut sim = settings(&[Action::BasicSynthesis]).simulator_settings;
            (sim.base_progress, sim.base_quality) = (base, base);
            let roles = Roles::new(&sim, requirement);
            for amount in 0..=2 * u32::from(u16::MAX) {
                let expected = (amount * 20).div_ceil(3 * u32::from(base)) as i32;
                let Missing { demand, reward } = match requirement {
                    Requirement::Progress => roles.missing(amount as i32, 5),
                    Requirement::Quality => roles.missing(5, amount as i32),
                };
                assert_eq!((demand, reward), (expected, 5));
            }
        }
    }
}

#[test]
fn durability_units_round_up() {
    for durability in 0..=i32::from(u16::MAX) {
        let expected = (durability as u32).div_ceil(5) as i32;
        let units = durability_units(durability);
        assert!(units == expected || (durability >= 43_688 && units == expected + 1));
    }
}
