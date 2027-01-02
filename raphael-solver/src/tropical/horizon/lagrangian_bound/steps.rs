//! What each step of a craft adds and spends, and the graph of all steps without the limits on CP,
//! durability, waits and Heart and Soul.
use super::cutting_planes::Multipliers;
use crate::tropical::{
    CheckedSettings, TABLE_BYTES,
    horizon::{DEFAULT_HORIZON, MAX_HORIZON, NODE_LIMIT},
    polyfill::PERFECTION_UNITS,
    state_block::States,
    template_graph::{
        Amounts, Craft, Explorer, MergedStep, ReducedState, Setup, Template, UnreliableLevels,
        UnroundedEdge, round_up,
    },
};
use crate::{AtomicFlag, actions::FULL_SEARCH_ACTIONS, utils::maximum_muscle_memory_utilization};
use dp_tables::{
    BuildError, Graph, GraphBuilder, MoveStorage, Outcomes, Place, Recurrence, Refusal, Scratch,
    Shape, Transition, done_if,
    memory::{Buffer, MemoryBudget},
};
use raphael_sim::{Action, ActionImpl, Effects, GreatStrides, Settings, SimulationState};
use tropical_algebra::{Binomial, Monomial, number::Number};
use wide::i32x8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Requirement {
    Progress,
    Quality,
}

impl Requirement {
    // A horizon of fully traited Basic Synthesis under Veneration supplies 1.8 base units per step.
    // For larger demands, take the smaller normalized requirement as the demand.
    pub fn select(sim: &Settings) -> Self {
        if 5 * u32::from(sim.max_progress)
            > 9 * u32::from(DEFAULT_HORIZON) * u32::from(sim.base_progress)
            && u32::from(sim.max_quality) * u32::from(sim.base_progress)
                < u32::from(sim.max_progress) * u32::from(sim.base_quality)
        {
            Self::Quality
        } else {
            Self::Progress
        }
    }
}

#[derive(Clone, Copy)]
pub struct Missing<N> {
    pub demand: N,
    pub reward: N,
}

/// Which of progress and quality is the demand, and which is the reward.
#[derive(Clone, Copy)]
pub struct Roles {
    pub requirement: Requirement,
    /// The needs of a reduced state that are one unit of demand.
    pub base: i32,
    muscle_memory: i32,
}

impl Roles {
    pub fn new(sim: &Settings, requirement: Requirement) -> Self {
        let base = match requirement {
            Requirement::Progress => sim.base_progress,
            Requirement::Quality => sim.base_quality,
        };
        Self {
            requirement,
            base: 3 * i32::from(base),
            muscle_memory: i32::from(maximum_muscle_memory_utilization(sim)) + 1,
        }
    }

    /// CP, durability and unused actions have multipliers, so a lookup adds what they are worth.
    pub fn reduce(self, craft: &Craft) -> ReducedState {
        let mut buffs = craft.buffs;
        let progress_left = craft.progress_left - self.muscle_memory(buffs);
        buffs = buffs
            .with_heart_and_soul_available(false)
            .with_quick_innovation_available(false)
            .with_trained_perfection_active(false)
            .with_trained_perfection_available(false)
            .with_muscle_memory(0)
            .with_stellar_steady_hand_charges(0);
        // More turns of Great Strides are never worse.
        if buffs.great_strides() > 0 {
            buffs.set_great_strides(GreatStrides::EFFECT_SET_MASK.great_strides());
        }
        let (needs, reward) = self.needs_and_reward(progress_left, craft.quality_left);
        ReducedState {
            buffs,
            budget: craft.steps_left,
            needs,
            value: -reward,
        }
    }

    pub fn buffs_to_play(buffs: Effects, initial: Effects) -> Effects {
        debug_assert!(!initial.trained_perfection_available());
        buffs
            .with_heart_and_soul_available(initial.heart_and_soul_available())
            .with_quick_innovation_available(initial.quick_innovation_available())
            .with_stellar_steady_hand_charges(initial.stellar_steady_hand_charges())
    }

    #[inline]
    fn needs_and_reward<N: Number>(self, progress: N, quality: N) -> (N, N) {
        let (required, reward) = match self.requirement {
            Requirement::Progress => (progress, quality),
            Requirement::Quality => (quality, progress),
        };
        (required * 20, reward)
    }

    /// Rounding each gain up covers the rounded sum, so no demand is too high.
    #[inline]
    pub fn missing<N: Number>(self, progress: N, quality: N) -> Missing<N> {
        let (needs, reward) = self.needs_and_reward(progress, quality);
        Missing {
            demand: (needs + (self.base - 1)).quotient(self.base),
            reward,
        }
    }

    pub fn missing_at_start(self, sim: &Settings) -> Missing<i32> {
        self.missing(sim.max_progress.into(), sim.max_quality.into())
    }

    #[inline]
    pub fn muscle_memory(self, effects: Effects) -> i32 {
        if effects.muscle_memory() > 0 {
            self.muscle_memory
        } else {
            0
        }
    }
}

/// Spent amounts are negative, unlike in the `ResourceUsage` of the stock solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ResourceChange {
    pub(super) reward: i32,
    pub(super) cp: i16,
    /// In units of 5 points.
    pub(super) durability: i16,
    /// 1 for a step without an action. It pays for repairs and Trained Perfection.
    pub(super) waits: i8,
    pub(super) heart_and_soul: i8,
    pub(super) quick_innovation: i8,
    pub(super) charges: i16,
}

impl ResourceChange {
    /// Also stands for every action that does no more, such as a repair.
    pub(super) const WAIT: Self = Self {
        reward: 0,
        cp: 0,
        durability: 0,
        waits: 1,
        heart_and_soul: 0,
        quick_innovation: 0,
        charges: 0,
    };

    pub(super) fn new(step: &MergedStep, roles: Roles) -> Self {
        // The quality of the first outcome.
        let change = &step.changes[0];
        let more = |amount: fn(Effects) -> i16| amount(step.after) - amount(step.before);
        let progress = roles.muscle_memory(step.after) - change.progress_left;
        let (_, reward) = roles.needs_and_reward(progress, change.quality);
        // With `backload_progress`, progress also takes Quick Innovation away. That is not a use.
        let quick_innovation = if change.progress_left < 0 {
            0
        } else {
            more(|e| e.quick_innovation_available().into())
        };
        Self {
            reward,
            cp: change.cp as i16,
            durability: change.durability as i16,
            waits: 0,
            heart_and_soul: more(|e| e.heart_and_soul_available().into()) as i8,
            quick_innovation: quick_innovation as i8,
            charges: more(|e| e.stellar_steady_hand_charges().into()),
        }
    }

    pub(super) fn balance(self) -> Balance {
        let powers = [
            self.cp.into(),
            self.durability.into(),
            self.waits.into(),
            self.heart_and_soul.into(),
        ];
        Balance::new(self.reward, powers)
    }
}

const OVERDRAWN_UNITS: i32 = 1;

/// What a step or a macro earns, and what it adds to CP, units of 5 durability, waits and uses of
/// Heart and Soul. Spent amounts are negative.
pub(super) type Balance<N = i32> = Monomial<4, N>;
pub(super) const CP: Balance = Balance::variable(0);
pub(super) const DURABILITY: Balance = Balance::variable(1);
pub(super) const WAIT: Balance = Balance::variable(2);
pub(super) const HEART_AND_SOUL: Balance = Balance::variable(3);

pub(super) fn optional_perfection() -> Binomial<4> {
    Balance::ONE + DURABILITY.powi(PERFECTION_UNITS) / WAIT
}

pub(super) fn perfection_index(effects: Effects) -> usize {
    usize::from(effects.trained_perfection_available())
        | usize::from(effects.trained_perfection_active()) << 1
}

#[derive(Clone, Copy)]
pub(super) struct Resources<N> {
    pub(super) cp: N,
    pub(super) durability_units: N,
}

/// `durability.div_ceil(5)`. This can be 1 too high from 43688, which only loosens a bound.
#[inline]
pub(super) fn durability_units<N: Number>(durability: N) -> N {
    ((durability + 4) * 26215) >> 17
}

impl From<SimulationState> for Resources<i32> {
    fn from(state: SimulationState) -> Self {
        Self {
            cp: state.cp.into(),
            durability_units: durability_units(state.durability.into()),
        }
    }
}

impl From<States> for Resources<i32x8> {
    #[inline]
    fn from(states: States) -> Self {
        Self {
            cp: states.cp,
            durability_units: durability_units(states.durability),
        }
    }
}

impl<N: Number> Resources<N> {
    #[inline]
    pub(super) fn balance(self) -> Balance<N> {
        let zero = N::splat(0);
        Monomial {
            coefficient: zero,
            powers: [self.cp, self.durability_units, zero, zero],
        }
    }
}

pub(super) fn held_in_effects(effects: Effects, steps_left: u8) -> Balance {
    // Manipulation cannot restore durability on the last action.
    let ticks = effects.manipulation().min(steps_left.saturating_sub(1));
    DURABILITY.powi(OVERDRAWN_UNITS + i32::from(ticks))
        * HEART_AND_SOUL.powi(effects.heart_and_soul_available().into())
}

pub(super) fn held_by_state(state: SimulationState, steps_left: u8) -> Balance {
    Resources::from(state).balance() * held_in_effects(state.effects, steps_left)
}

pub(super) const UNRELIABLE_LEVELS: UnreliableLevels = UnreliableLevels::NONE_AND_ANY;
pub(super) const AFTER_NORMAL: u8 = 0;
pub(super) const AFTER_POOR: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    /// An index into `TemplateGraph::changes`.
    changes: u32,
    change_count: u32,
    pub steps: u8,
    /// Progress or quality in units of the demand.
    pub toward_demand: u16,
    pub can_end: bool,
    /// How much less value the step gives than with the first outcome.
    value_below_first_outcome: i32,
}

impl Edge {
    pub(super) fn value_below_first_outcome(&self) -> i32 {
        self.value_below_first_outcome
    }

    pub(super) fn changes<'a>(&self, changes: &'a [ResourceChange]) -> &'a [ResourceChange] {
        &changes[self.changes as usize..][..self.change_count as usize]
    }
}

type ChangesOfMoves = Vec<(u32, ResourceChange)>;

/// `Edge::changes` counts from the first change of the node.
fn moves<V: Fn(&Craft) -> ReducedState + Sync>(
    explorer: &Explorer<'_, V>,
    roles: Roles,
    node: Template,
) -> (Vec<Outcomes<(Template, Edge)>>, ChangesOfMoves) {
    let buffs = Roles::buffs_to_play(node.buffs, explorer.initial);
    let waited = explorer.wait(node, buffs);
    let wait_edge = Edge {
        changes: 0,
        change_count: 0,
        steps: 1,
        toward_demand: 0,
        can_end: false,
        value_below_first_outcome: 0,
    };
    // `best_walk` takes the first of several best moves, so it prefers to wait.
    let combos = explorer.setup.actions.len();
    let mut edges = Vec::with_capacity(combos);
    edges.push(([waited; 2], [wait_edge; 2]));
    let mut changes = Vec::with_capacity(combos);
    changes.push((0, ResourceChange::WAIT));
    explorer.each_step(node, buffs, |step: &MergedStep| {
        let seen = explorer.edges(step);
        let to = step.unreliable_levels.map(|unreliable_level| Template {
            buffs: step.to.buffs,
            unreliable_level,
        });
        let Amounts {
            cp,
            progress_left,
            quality,
            steps_left,
            ..
        } = step.changes[0];
        if to == [waited; 2] && steps_left == -1 && cp <= 0 && progress_left == 0 && quality == 0 {
            return;
        }
        let edge = |seen: UnroundedEdge, value_below_first_outcome| Edge {
            changes: 0,
            change_count: 0,
            steps: seen.cost as u8,
            // `TemplateGraph::new` limits the needs of a craft, so `u16::MAX` covers all of them.
            toward_demand: round_up(seen.cover.max(0), roles.base)
                .try_into()
                .unwrap_or(u16::MAX),
            can_end: step.can_end,
            value_below_first_outcome,
        };
        let both = [
            edge(seen[0], 0),
            edge(seen[1], seen[0].earns - seen[1].earns),
        ];
        // A node has few edges, so a search is faster than a map.
        let found = edges.iter().position(|other| *other == (to, both));
        let index = found.unwrap_or_else(|| {
            edges.push((to, both));
            edges.len() - 1
        });
        changes.push((index as u32, ResourceChange::new(step, roles)));
    });
    // `StateSpaceRelaxation` looks at the changes in the order of the actions.
    changes.sort_by_key(|&(edge, _)| edge);
    changes.dedup();
    let mut found = changes.chunk_by(|(a, _), (b, _)| a == b);
    let mut first = 0;
    let moves = edges.into_iter().map(|(to, both)| {
        let of_edge = found.next().expect("every edge has a change");
        let changes = first;
        first += of_edge.len() as u32;
        let [a, b] = both.map(|edge| Edge {
            changes,
            change_count: of_edge.len() as u32,
            ..edge
        });
        if to[0] == to[1] {
            Outcomes::Single((to[0], a))
        } else {
            Outcomes::Worst([(to[0], a), (to[1], b)])
        }
    });
    (moves.collect(), changes)
}

fn explore(
    setup: &Setup,
    roles: Roles,
    memory: &MemoryBudget,
    stop: &AtomicFlag,
) -> Result<(Graph<Template, Edge>, Buffer<ResourceChange>), BuildError> {
    let explorer = Explorer::new(setup, |craft| roles.reduce(craft));
    let expand = |node| moves(&explorer, roles, node);
    let mut changes = memory.buffer(0)?;
    let mut graph = GraphBuilder::new(explorer.root(), NODE_LIMIT, memory, stop)?;
    while let Some(batch) = graph.next_batch() {
        batch.expand_with(expand, |(row, of_node)| {
            let first = changes.len() as u32;
            for (_, change) in of_node {
                changes.push_or_grow(change)?;
            }
            let numbered = move |(to, edge): (Template, Edge)| {
                let changes = first + edge.changes;
                (to, Edge { changes, ..edge })
            };
            Ok(row.into_iter().map(move |both| both.map(numbered)))
        })?;
    }
    changes.shrink_to_fit();
    Ok((graph.finish()?, changes))
}

pub(super) struct TemplateGraph {
    pub(super) settings: CheckedSettings,
    pub(super) roles: Roles,
    pub(super) graph: Graph<Template, Edge>,
    pub(super) changes: Buffer<ResourceChange>,
    pub(super) exact: Shape<Template, Edge>,
    /// If durability is free, a state without Waste Not has every move, so its value bounds both.
    pub(super) free_durability: Shape<Template, Edge>,
    /// The memory of these fields without the `NodeMap`.
    pub(super) bytes: usize,
}

impl TemplateGraph {
    pub(super) fn new(
        settings: CheckedSettings,
        requirement: Requirement,
        memory: &MemoryBudget,
        stop: &AtomicFlag,
    ) -> Result<Self, BuildError> {
        let sim = &settings.simulator_settings;
        let roles = Roles::new(sim, requirement);
        let demand =
            u16::try_from(roles.missing_at_start(sim).demand).map_err(|_| Refusal::TooLarge)?;
        // A wait pays for these. `Multipliers::value_of_perfection` counts what Trained Perfection
        // saves.
        let paid = [
            Action::Observe,
            Action::MasterMend,
            Action::ImmaculateMend,
            Action::Manipulation,
            Action::TrainedPerfection,
        ];
        let combos = FULL_SEARCH_ACTIONS.iter().map(|combo| combo.actions());
        let setup = Setup {
            settings: Settings {
                allowed_actions: sim.allowed_actions.remove(Action::TrainedPerfection),
                ..*sim
            },
            actions: combos
                .filter(|combo| !paid.iter().any(|&action| **combo == [action]))
                .collect(),
            unreliable_levels: UNRELIABLE_LEVELS,
        };
        let (graph, changes) = explore(&setup, roles, memory, stop)?;
        let scratch = Scratch {
            bytes: TABLE_BYTES,
            stop,
        };
        let exact = reward_in_exact_steps(&graph, demand)?
            .layout(&scratch)?
            .move_storage(MoveStorage::SharedShape)?;
        let free_durability = exact.stand_in(|node| Template {
            buffs: node.buffs.with_waste_not(0),
            ..*node
        })?;
        Ok(Self {
            bytes: graph.bytes()
                + exact.cost_and_cover_bytes()
                + exact.bytes()
                + free_durability.bytes()
                + changes.bytes(),
            settings,
            roles,
            graph,
            changes,
            exact,
            free_durability,
        })
    }

    pub(super) fn shape_for(&self, multipliers: Multipliers) -> &Shape<Template, Edge> {
        if multipliers.durability_is_free() {
            &self.free_durability
        } else {
            &self.exact
        }
    }

    #[inline]
    pub(super) fn progress_needed(&self, effects: Effects) -> i32 {
        i32::from(self.settings.max_progress()) - self.roles.muscle_memory(effects)
    }

    pub(super) fn root(&self) -> Template {
        let (&root, _) = self.graph.nodes().next().expect("a graph has a root");
        root
    }

    /// A move with two outcomes counts twice.
    pub(super) fn change_count(&self) -> usize {
        let moves = self.graph.nodes().flat_map(|(_, moves)| moves);
        let counts = moves.map(|outcomes| match outcomes {
            Outcomes::Single((_, edge)) => edge.changes(&self.changes).len(),
            Outcomes::Worst(pair) => pair
                .map(|(_, edge)| edge.changes(&self.changes).len())
                .iter()
                .sum(),
        });
        counts.sum()
    }

    /// `None` if the graph does not have the node. This hashes the node.
    #[inline]
    pub(super) fn find(&self, effects: Effects, unreliable_level: u8) -> Option<Places> {
        // `budget` counts the turns of Manipulation.
        let craft = Craft::empty(effects.with_manipulation(0));
        let node = self.graph.find(&Template {
            buffs: self.roles.reduce(&craft).buffs,
            unreliable_level,
        })?;
        Some(Places {
            exact: self.exact.place(node)?,
            free_durability: self.free_durability.place(node)?,
        })
    }
}

fn reward_in_exact_steps(
    graph: &Graph<Template, Edge>,
    demand: u16,
) -> Result<Recurrence<Template, Edge>, BuildError> {
    dp_tables::all(graph)
        .budget(MAX_HORIZON.into())
        .demand(demand)
        .max_plus(|actions, steps, demand_left, reward| {
            actions.best(|Transition { to, edge, gain }| {
                let steps = steps - edge.steps;
                let demand_left = demand_left.saturating_sub(edge.toward_demand);
                let can_stop = steps.is_zero() & demand_left.is_zero() & edge.can_end;
                gain * (reward(to, steps, demand_left) + done_if(can_stop))
            })
        })
}

#[derive(Clone, Copy)]
pub(super) struct Places {
    pub(super) exact: Place,
    pub(super) free_durability: Place,
}

impl Places {
    #[inline]
    pub(super) fn place_for(self, multipliers: Multipliers) -> Place {
        if multipliers.durability_is_free() {
            self.free_durability
        } else {
            self.exact
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
