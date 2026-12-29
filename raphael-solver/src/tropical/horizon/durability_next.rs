//! Bounds on the progress of a craft with exact durability and effects.
//!
//! The graph leaves out quality, which only removes constraints. `check_progress` asks whether any
//! macro finishes the craft with its CP. `ProgressInSteps` limits the steps instead and has prices for
//! CP.
use super::*;
use crate::tropical::TABLE_BYTES;
use dp_tables_next::{
    Bound, BuildError, Complete, Cost, Cover, End, FourPoints, Graph, MayHaveWalk, Position, Scope,
    Scratch, Table,
};
use raphael_sim::{Effects, Settings, SpecialQualityState, TricksOfTheTrade};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Node {
    durability: u16,
    effects: Effects,
}

impl Node {
    /// The craft is over. No other node has a durability of 0.
    const END: Self = Self {
        durability: 0,
        effects: Effects::new(),
    };

    fn new(state: SimulationState) -> Self {
        // `explore` allows quality in every state, so `Forbidden` would only duplicate nodes.
        let effects = state
            .effects
            .strip_quality_effects()
            .with_special_quality_state(SpecialQualityState::Normal);
        Self {
            durability: state.durability,
            effects,
        }
    }
}

/// What an action does to the parts of a craft that are not in a `Node`.
#[derive(PartialEq)]
struct Edge {
    steps: u8,
    progress: u16,
    /// Negative if the action restores CP.
    cp: i32,
}

/// How actions and crafts look to `check_progress`: CP is the budget and progress is the demand.
///
/// The simulator can restore less CP than an action gives, so a craft never has more than its budget.
struct CpTerms;

impl CpTerms {
    fn action(edge: &Edge) -> (Cost, Cover) {
        // Only an action that adds progress can finish a craft.
        let end = if edge.progress > 0 {
            End::Allowed
        } else {
            End::Forbidden
        };
        (Cost::new(edge.cp), Cover::new(edge.progress.into(), end))
    }

    fn craft(settings: &Settings) -> Position<Node> {
        Position {
            node: Node::new(SimulationState::new(settings)),
            budget: settings.max_cp.into(),
            demand: settings.max_progress.into(),
        }
    }
}

/// How actions and crafts look to `ProgressInSteps`: steps are the budget, and progress is the score.
/// The table does not limit CP. Actions pay for it with progress instead.
#[derive(Clone, Copy)]
struct StepTerms {
    /// The progress for one CP. Each price gives an upper bound, because a craft gets the same price
    /// for its CP as its actions pay.
    cp_prices: [i32; 4],
}

impl StepTerms {
    fn cost(edge: &Edge) -> Cost {
        Cost::new(edge.steps.into())
    }

    fn score(self, edge: &Edge) -> [i32; 4] {
        (self.cp_prices).map(|price| i32::from(edge.progress) - price * edge.cp)
    }

    fn craft(state: SimulationState, steps: u8) -> Position<Node> {
        Position {
            node: Node::new(state),
            budget: steps.into(),
            demand: 0,
        }
    }

    fn credit(self, state: SimulationState) -> [i32; 4] {
        (self.cp_prices).map(|price| price * i32::from(state.cp))
    }
}

/// The actions of a craft with its full durability. Both questions read this graph.
pub(super) struct DurabilityGraph {
    settings: CraftSettings,
    graph: Arc<Graph<Node, Edge>>,
}

impl DurabilityGraph {
    pub(super) fn explore(craft: CraftSettings, stop: &AtomicFlag) -> Result<Self, BuildError> {
        const CP: u16 = 2000;
        let root = Node::new(SimulationState::new(&craft.simulator_settings));
        let mut settings = **craft;
        settings.simulator_settings.max_progress = u16::MAX;
        // The simulator limits CP to `max_cp`, so leave room for the CP that Tricks restores.
        settings.simulator_settings.max_cp = CP + TricksOfTheTrade::CP_RESTORE;
        let graph = Graph::explore(root, NODE_LIMIT, stop, |node, out| {
            if node == Node::END {
                return;
            }
            let mut state = SimulationState {
                cp: CP,
                durability: node.durability,
                progress: 0,
                quality: 0,
                unreliable_quality: 0,
                effects: (node.effects)
                    .with_inner_quiet(10)
                    .with_quick_innovation_available(true),
            };
            for via in FULL_SEARCH_ACTIONS {
                // Both free touches have the same timing, but only one of them needs Expedience.
                (state.effects).set_expedience(via == ActionCombo::Single(Action::DaringTouch));
                let Ok(after) = use_action_combo(&settings, state, via) else {
                    continue;
                };
                let is_over = after.durability == 0 || after.progress == u16::MAX;
                let edge = Edge {
                    steps: via.steps(),
                    progress: after.progress,
                    cp: i32::from(CP) - i32::from(after.cp),
                };
                out.to(if is_over { Node::END } else { Node::new(after) }, edge);
            }
        });
        Ok(Self {
            settings: craft,
            graph: Arc::new(graph?),
        })
    }

    pub(super) fn bytes(&self) -> usize {
        self.graph.bytes() + self.graph.node_map().bytes()
    }

    /// `Excluded` if no macro of any length finishes the craft, at any quality.
    pub(super) fn check_progress(
        &self,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Verdict, BuildError> {
        let Self { settings, graph } = self;
        let craft = CpTerms::craft(&settings.simulator_settings);
        let scratch = Scratch {
            bytes: TABLE_BYTES.0,
            stop,
        };
        let answer = graph.may_have_walk(craft, &scratch, |_, edge, _| CpTerms::action(edge))?;
        // `may_have_walk` can stop before it has computed all of these.
        let values = graph.node_count() * (usize::from(settings.max_cp()) + 1);
        stats.bound_values = stats.bound_values.saturating_add(values);
        Ok(match answer {
            MayHaveWalk::Yes => Verdict::Unknown,
            MayHaveWalk::No(_) => Verdict::Excluded,
        })
    }
}

/// Upper bounds on the progress that a craft can still make in a number of steps.
pub(super) struct ProgressInSteps {
    target: u16,
    terms: StepTerms,
    table: Table<Node, FourPoints>,
}

impl ProgressInSteps {
    pub(super) fn build(
        DurabilityGraph { settings, graph }: &DurabilityGraph,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Self, BuildError> {
        let sim = &settings.simulator_settings;
        // The bounds hold for all prices that are not negative. These go up to the base progress for
        // eight CP.
        let base = i32::from(sim.base_progress);
        let terms = StepTerms {
            cp_prices: [0, base / 32, base / 16, base / 8],
        };
        let steps = Scope::Everything(DEFAULT_HORIZON.into());
        // The actions of a craft can stop at any time.
        let table = graph
            .costs(steps, Complete::Whenever, |_, edge, _| {
                StepTerms::cost(edge)
            })?
            .without_demand()
            .earns(FourPoints, |edge| terms.score(edge))?
            .reserve()?
            .fill(stop)?;
        stats.bound_values += 4 * graph.node_count() * (usize::from(DEFAULT_HORIZON) + 1);
        Ok(Self {
            target: sim.max_progress,
            terms,
            table,
        })
    }

    pub(super) fn bytes(&self) -> usize {
        let table = &self.table;
        table.own_bytes() + table.shared_bytes() + table.node_map().bytes()
    }

    /// One upper bound for each price, or `None` if the table does not cover the state.
    fn upper(&self, state: SimulationState, steps: u8) -> Option<[i32; 4]> {
        let Bound::AtMost(scores) = self.table.bound(StepTerms::craft(state, steps)) else {
            return None;
        };
        let credit = self.terms.credit(state);
        Some(std::array::from_fn(|i| scores[i] + credit[i]))
    }

    pub(super) fn allows(&self, state: SimulationState, steps: u8) -> bool {
        let missing = i32::from(self.target.saturating_sub(state.progress));
        self.upper(state, steps)
            .is_none_or(|upper| upper.into_iter().all(|progress| progress >= missing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SolverSettings;
    use crate::tropical::{horizon::durability, tests::settings};
    use Action::*;
    use dp_tables_next::Outcomes;
    use rand::{Rng, SeedableRng, rngs::StdRng};

    fn random_settings(rng: &mut StdRng) -> SolverSettings {
        // These are only in combos.
        let in_combos = [
            Action::HeartAndSoul,
            Action::TricksOfTheTrade,
            Action::IntensiveSynthesis,
            Action::PreciseTouch,
            Action::StandardTouch,
            Action::AdvancedTouch,
            Action::RefinedTouch,
        ];
        let singles = FULL_SEARCH_ACTIONS
            .into_iter()
            .filter_map(|combo| match combo {
                ActionCombo::Single(action) => Some(action),
                _ => None,
            });
        let mut actions: Vec<_> = singles
            .chain(in_combos)
            .filter(|_| rng.random_bool(0.7))
            .collect();
        actions.push(Action::BasicSynthesis);
        let mut settings = settings(&actions);
        settings.allow_non_max_quality_solutions = rng.random();
        let sim = &mut settings.simulator_settings;
        sim.max_cp = rng.random_range(0..=791);
        sim.max_durability = 5 * rng.random_range(2..=16);
        sim.base_progress = rng.random_range(1..=400);
        sim.adversarial = rng.random();
        sim.stellar_steady_hand_charges = rng.random_range(0..=2);
        settings
    }

    /// Every bound and every verdict is the one of the base's table.
    #[test]
    fn equals_the_table_of_the_base() {
        let stop = AtomicFlag::new();
        let mut rng = StdRng::seed_from_u64(1);
        let [mut nodes, mut edges, mut compared, mut unknown] = [0; 4];
        let [mut excluded, mut allowed, mut with_refund] = [0; 3];
        let [mut old_bytes, mut new_bytes, mut graph_bytes] = [0; 3];
        let [mut crafts, mut refused] = [0; 2];
        while crafts < 100 {
            let mut settings = random_settings(&mut rng);
            settings.simulator_settings.max_progress = rng.random_range(1..=20_000);
            let craft = CraftSettings::new(settings).unwrap();
            let [mut old_stats, mut new_stats] = [Statistics::default(); 2];
            let old = durability::Table::build(HorizonSettings::new(craft), &stop, &mut old_stats);
            let (graph, old) = match (DurabilityGraph::explore(craft, &stop), old) {
                (Ok(graph), Ok(old)) => (graph, old),
                (Err(new), Err(old)) => {
                    assert_eq!(BoundError::from(new), old);
                    refused += 1;
                    continue;
                }
                (new, old) => panic!("{:?} {:?} {settings:?}", new.err(), old.err()),
            };
            crafts += 1;
            with_refund += usize::from(graph.graph.nodes().any(|(_, moves)| {
                let mut edges = moves.map(|outcomes| match outcomes {
                    Outcomes::Single((_, edge)) => edge,
                    Outcomes::Worst(_) => panic!("every action has one outcome"),
                });
                edges.any(|edge| edge.cp < 0)
            }));
            let new = ProgressInSteps::build(&graph, &stop, &mut new_stats).unwrap();
            assert_eq!(new_stats.bound_values, old_stats.bound_values);
            for (
                &Node {
                    durability,
                    effects,
                },
                moves,
            ) in graph.graph.nodes()
            {
                nodes += 1;
                edges += moves.count();
                for steps in 0..=DEFAULT_HORIZON + 1 {
                    let state = SimulationState {
                        cp: rng.random_range(0..=craft.simulator_settings.max_cp),
                        durability,
                        progress: rng.random_range(0..=craft.simulator_settings.max_progress),
                        quality: 0,
                        unreliable_quality: 0,
                        effects,
                    };
                    let bound = new.upper(state, steps);
                    assert_eq!(bound, old.upper(state, steps), "{state:?} {steps}");
                    assert_eq!(new.allows(state, steps), old.allows(state, steps));
                    compared += 1;
                    unknown += usize::from(bound.is_none());
                }
            }
            old_bytes += old.bytes();
            new_bytes += new.bytes();
            graph_bytes += graph.bytes();

            // The most progress that the new code allows, and one more.
            let verdict = |max_progress: u16| {
                let mut settings = settings;
                settings.simulator_settings.max_progress = max_progress;
                let craft = CraftSettings::new(settings).unwrap();
                let mut stats = Statistics::default();
                let graph = DurabilityGraph {
                    settings: craft,
                    graph: Arc::clone(&graph.graph),
                };
                let new = graph.check_progress(&stop, &mut stats).unwrap();
                (craft, new)
            };
            let [mut low, mut high] = [0, u16::MAX];
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                match verdict(middle).1 {
                    Verdict::Unknown => low = middle,
                    Verdict::Excluded => high = middle,
                }
            }
            for max_progress in [low.max(1), high, rng.random_range(1..=u16::MAX)] {
                let (craft, new) = verdict(max_progress);
                let old = durability::check_progress(craft, &stop, &mut Statistics::default());
                assert_eq!(new, old.unwrap(), "{max_progress} {settings:?}");
                match new {
                    Verdict::Excluded => excluded += 1,
                    Verdict::Unknown => allowed += 1,
                }
            }
        }
        println!("{crafts} crafts, {refused} refused by both");
        println!("{nodes} nodes, {edges} edges, {compared} bounds, {unknown} unknown");
        println!("{excluded} excluded, {allowed} not excluded, {with_refund} crafts with refunds");
        println!("bytes: {old_bytes} old, {new_bytes} new, {graph_bytes} of the graph");
        assert!(excluded > 50 && allowed > 50 && with_refund > 20);
    }

    /// The upper bounds for a state and a number of steps, as in `ProgressInSteps::upper`.
    type Upper = Box<dyn Fn(SimulationState, u8) -> Option<[i32; 4]>>;

    /// The upper bounds of both tables, those of the base first.
    fn both_tables(settings: SolverSettings) -> [Upper; 2] {
        let craft = CraftSettings::new(settings).unwrap();
        let stop = AtomicFlag::new();
        let mut stats = Statistics::default();
        let old = durability::Table::build(HorizonSettings::new(craft), &stop, &mut stats);
        let old = old.unwrap();
        let graph = DurabilityGraph::explore(craft, &stop).unwrap();
        let new = ProgressInSteps::build(&graph, &stop, &mut stats).unwrap();
        [
            Box::new(move |state, steps| old.upper(state, steps)),
            Box::new(move |state, steps| new.upper(state, steps)),
        ]
    }

    /// The verdicts of both checks, the one of the base first.
    fn both_verdicts(settings: SolverSettings) -> [Verdict; 2] {
        let craft = CraftSettings::new(settings).unwrap();
        let stop = AtomicFlag::new();
        let mut stats = Statistics::default();
        let old = durability::check_progress(craft, &stop, &mut stats).unwrap();
        let graph = DurabilityGraph::explore(craft, &stop).unwrap();
        let new = graph.check_progress(&stop, &mut stats).unwrap();
        [old, new]
    }

    /// The most progress of any macro with `k` steps. Every state on the way must have a bound that is
    /// not too low.
    fn exact(settings: SolverSettings, state: SimulationState, k: u8, upper: &Upper) -> u16 {
        if state.is_final(&settings.simulator_settings) || k == 0 {
            return state.progress;
        }
        let mut best = state.progress;
        for via in FULL_SEARCH_ACTIONS {
            if via.steps() <= k
                && let Ok(child) = use_action_combo(&settings, state, via)
            {
                best = best.max(exact(settings, child, k - via.steps(), upper));
            }
        }
        for upper in upper(state, k).unwrap() {
            assert!(
                upper >= i32::from(best - state.progress),
                "{state:?} {k} {best} {upper}"
            );
        }
        best
    }

    #[test]
    fn every_price_covers_exact_progress_after_any_prefix() {
        for actions in [
            &[
                BasicSynthesis,
                CarefulSynthesis,
                Veneration,
                Groundwork,
                WasteNot,
                Manipulation,
                MasterMend,
            ][..],
            &[
                BasicTouch,
                CarefulSynthesis,
                PrudentSynthesis,
                TrainedPerfection,
                TricksOfTheTrade,
                HeartAndSoul,
                IntensiveSynthesis,
                MuscleMemory,
                QuickInnovation,
            ][..],
            &[
                RapidSynthesis,
                HastyTouch,
                DaringTouch,
                StellarSteadyHand,
                Groundwork,
                DelicateSynthesis,
            ][..],
            &[
                TrainedEye,
                BasicTouch,
                BasicSynthesis,
                MuscleMemory,
                Veneration,
                Manipulation,
            ][..],
        ] {
            let mut s = settings(actions);
            if actions.contains(&StellarSteadyHand) {
                s.simulator_settings.stellar_steady_hand_charges = 1;
            }
            s.simulator_settings.max_durability = 25;
            s.simulator_settings.max_progress = 900;
            let tables = both_tables(s);
            for cp in [0, 7, 18, 86, 164, 165, 275] {
                let mut state = SimulationState::new(&s.simulator_settings);
                state.cp = cp;
                let [achieved, same] = tables.each_ref().map(|upper| exact(s, state, 6, upper));
                assert_eq!(achieved, same);
                if achieved > 0 {
                    let mut probe = s;
                    probe.simulator_settings.max_cp = cp;
                    probe.simulator_settings.max_progress = achieved;
                    // The exact walk may have used a clipped refund. Lifting
                    // the clip never justifies declaring it impossible.
                    assert_eq!(both_verdicts(probe), [Verdict::Unknown; 2]);
                }
            }
        }
    }

    // Without a price on CP, the bound is exact when no action depends on what the table drops.
    #[test]
    fn a_free_price_gives_the_exact_progress_with_enough_cp() {
        let mut s = settings(&[
            BasicSynthesis,
            Veneration,
            Groundwork,
            WasteNot,
            Manipulation,
            HeartAndSoul,
            IntensiveSynthesis,
        ]);
        s.simulator_settings.max_cp = 1000;
        s.simulator_settings.max_durability = 25;
        s.simulator_settings.max_progress = u16::MAX;
        let state = SimulationState::new(&s.simulator_settings);
        for upper in both_tables(s) {
            for k in 0..=7 {
                let achieved = exact(s, state, k, &upper);
                assert_eq!(upper(state, k).unwrap()[0], i32::from(achieved), "{k}");
            }
        }
    }

    #[test]
    fn progress_shortfall_requires_a_global_upper_bound() {
        let mut s = settings(&[BasicSynthesis, CarefulSynthesis, BasicTouch]);
        s.simulator_settings.max_cp = 14;
        s.simulator_settings.max_durability = 20;
        s.simulator_settings.base_progress = 100;
        for (target, verdict) in [
            (240, Verdict::Unknown),
            (360, Verdict::Unknown),
            (361, Verdict::Excluded),
        ] {
            s.simulator_settings.max_progress = target;
            assert_eq!(both_verdicts(s), [verdict; 2]);
        }
    }
}
