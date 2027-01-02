//! An upper bound on the reward over all lengths, by the cutting-plane method on merged states.
//!
//! States that differ only in the turns left of Waste Not, Innovation or Veneration, or only in
//! whether Poor can hit, form a class. A class has the moves of all its states, so every legal
//! macro is a walk through the classes, apart from repairs. The change of a move is what a state
//! holds after it divided by what it held before. Unused resources have nonnegative value, so the
//! longest walk at any multipliers at which no repair gains anything is an upper bound.
use super::{
    template_graph::{AFTER_NORMAL, TemplateGraph},
    translation::{Missing, ResourceChange, held_by_state},
};
use crate::{
    AtomicFlag, SolverException,
    tropical::{
        polyfill::{PERFECTION_UNITS, Repair},
        template_graph::Template,
    },
};
use dp_tables::Outcomes;
use raphael_sim::*;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use tropical_algebra::{
    Monomial,
    master_problem::{MasterProblem, MasterSolution, Unsolved},
};

/// The coefficient is the reward. The variables are in the order of the constants below.
type Holdings = Monomial<9>;
const CP: Holdings = Holdings::variable(0);
const DURABILITY: Holdings = Holdings::variable(1);
/// The demand that is covered beyond that of the craft.
const GAIN: Holdings = Holdings::variable(2);
const STEADY_HAND: Holdings = Holdings::variable(3);
const HEART_AND_SOUL: Holdings = Holdings::variable(4);
const QUICK_INNOVATION: Holdings = Holdings::variable(5);
const WASTE_NOT: Holdings = Holdings::variable(6);
const INNOVATION: Holdings = Holdings::variable(7);
const VENERATION: Holdings = Holdings::variable(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Move {
    child: usize,
    change: Holdings,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    rest: Effects,
    /// One bit each for Waste Not, Innovation and Veneration.
    active: u8,
}

impl Key {
    fn new(node: &Template) -> Self {
        let mut e = node.buffs;
        let bit = |turns, i| u8::from(turns > 0) << i;
        // The guard only decides whether Poor can hit.
        if e.quality_actions_allowed() {
            e.set_special_quality_state(SpecialQualityState::Normal);
        }
        Self {
            rest: e.with_waste_not(0).with_innovation(0).with_veneration(0),
            active: bit(e.waste_not(), 0) | bit(e.innovation(), 1) | bit(e.veneration(), 2),
        }
    }

    fn weaker(self) -> impl Iterator<Item = Self> {
        (0..self.active)
            .filter(move |active| active & !self.active == 0)
            .map(move |active| Self { active, ..self })
    }

    fn includes(self, other: Self) -> bool {
        self.rest == other.rest && other.active & !self.active == 0
    }
}

struct Member {
    class: usize,
    turns: Holdings,
    unreliable_level: u8,
}

struct Partition<'a> {
    graph: &'a TemplateGraph,
    ids: FxHashMap<Key, usize>,
    keys: Vec<Key>,
    /// In the order of `Graph::nodes`.
    members: Vec<Member>,
}

impl<'a> Partition<'a> {
    fn new(graph: &'a TemplateGraph) -> Self {
        let mut ids = FxHashMap::default();
        let mut keys = Vec::new();
        let members = graph.graph.nodes().map(|(node, _)| {
            let key = Key::new(node);
            let class = *ids.entry(key).or_insert_with(|| {
                keys.push(key);
                keys.len() - 1
            });
            let e = node.buffs;
            let turns = WASTE_NOT.powi(e.waste_not().into())
                * INNOVATION.powi(e.innovation().into())
                * VENERATION.powi(e.veneration().into());
            Member {
                class,
                turns,
                unreliable_level: node.unreliable_level,
            }
        });
        let members = members.collect();
        Self {
            graph,
            ids,
            keys,
            members,
        }
    }

    /// The move for Normal alone gives an upper bound. Only Poor leads to the nodes at
    /// `AFTER_POOR`, so their moves are left out. This needs exactly two `UNRELIABLE_LEVELS`.
    fn moves(&self) -> Vec<impl Iterator<Item = Move> + Send> {
        let mut nodes: Vec<_> = self.keys.iter().map(|_| Vec::new()).collect();
        for (node, moves) in self.graph.graph.nodes_as(&self.members) {
            if node.unreliable_level == AFTER_NORMAL {
                nodes[node.class].push((node, moves));
            }
        }
        let changes = &self.graph.changes;
        let moves = nodes.into_iter().map(move |nodes| {
            nodes.into_iter().flat_map(move |(node, moves)| {
                let before = node.turns.powi(-1);
                moves.flat_map(move |outcomes| {
                    let (Outcomes::Single((child, edge)) | Outcomes::Worst([(child, edge), _])) =
                        outcomes;
                    debug_assert_eq!(child.unreliable_level, AFTER_NORMAL);
                    let turns = before * child.turns;
                    edge.changes(changes).iter().map(move |change| Move {
                        child: child.class,
                        change: holdings(change, edge.toward_demand) * turns,
                    })
                })
            })
        });
        moves.collect()
    }
}

fn holdings(change: &ResourceChange, gain: u16) -> Holdings {
    let powers = [
        change.cp.into(),
        change.durability.into(),
        gain.into(),
        change.charges.into(),
        change.heart_and_soul.into(),
        change.quick_innovation.into(),
        0,
        0,
        0,
    ];
    Holdings::new(change.reward, powers)
}

/// With a `u32` denominator, the product with an `i32` always fits in an `i64`.
#[derive(Clone, Copy)]
struct ExactMultipliers {
    values: [u32; 9],
    denominator: u32,
}

impl ExactMultipliers {
    fn in_lowest_terms(solution: &MasterSolution<9>) -> Result<Self, Unsolved> {
        let common = (solution.multipliers.into_iter()).fold(solution.denominator, gcd);
        let mut multipliers = Self {
            values: [0; 9],
            denominator: u32::try_from(solution.denominator / common)?,
        };
        for (value, numerator) in multipliers.values.iter_mut().zip(solution.multipliers) {
            *value = u32::try_from(numerator / common)?;
        }
        Ok(multipliers)
    }

    /// The value of `holdings` times the denominator.
    fn value(&self, holdings: Holdings) -> Result<i64, Unsolved> {
        let mut value = i64::from(holdings.coefficient) * i64::from(self.denominator);
        for (power, multiplier) in holdings.powers.into_iter().zip(self.values) {
            value = add(value, i64::from(power) * i64::from(multiplier))?;
        }
        Ok(value)
    }
}

fn add(a: i64, b: i64) -> Result<i64, Unsolved> {
    a.checked_add(b).ok_or(Unsolved)
}

fn mul(a: Holdings, b: Holdings) -> Result<Holdings, Unsolved> {
    a.checked_mul(b).ok_or(Unsolved)
}

/// A proof that no macro of any length reaches max quality with the settings of the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreachable(());

/// On a small graph, starting threads takes longer than the work.
const CLASSES_PER_TASK: usize = 256;

/// The memory budget does not count the classes. `NODE_LIMIT` keeps them small.
pub(super) struct StateSpaceRelaxation<'a> {
    graph: &'a TemplateGraph,
    moves: Vec<Vec<Move>>,
}

impl<'a> StateSpaceRelaxation<'a> {
    pub(super) fn new(graph: &'a TemplateGraph) -> Self {
        let partition = Partition::new(graph);
        let keys = &partition.keys;
        let free = |child| Move {
            child,
            change: Holdings::ONE,
        };
        let dominates = |a: &Move, b: &Move| {
            keys[a.child].includes(keys[b.child]) && a.change.dominates(b.change)
        };
        let keep = |(class, moves)| {
            let mut kept = Vec::new();
            // The nodes of a class have similar moves in the same order, so continue each search
            // after the move that the previous one found.
            let mut next = 0;
            // `for_each` runs the nested iterators as nested loops. A `for` loop is slower here.
            Iterator::for_each(moves, |m| {
                // Staying in the class or a step that only drops buffs dominates this move.
                if dominates(&free(class), &m) {
                    return;
                }
                let (before, after) = kept.split_at(next);
                let mut candidates = after.iter().zip(next..).chain(before.iter().zip(0..));
                if let Some((_, i)) = candidates.find(|(a, _)| dominates(a, &m)) {
                    next = i + 1;
                } else {
                    kept.retain(|b| !dominates(&m, b));
                    kept.push(m);
                    next = kept.len();
                }
            });
            kept
        };
        let moves = partition.moves().into_par_iter().enumerate();
        let mut moves: Vec<Vec<Move>> = moves.map(keep).collect();
        // Add a free move to each class with fewer active buffs. A move that uses the last turn
        // of a buff is then covered by the same move with a turn left and a free move after it.
        // The free moves can raise the value of a class but not lower it, and they make a class
        // worth at least as much as each weaker one.
        for (moves, key) in moves.iter_mut().zip(keys) {
            let weaker = key.weaker().filter_map(|key| partition.ids.get(&key));
            moves.extend(weaker.map(|&child| free(child)));
        }
        Self { graph, moves }
    }

    pub(super) fn prove_max_quality_unreachable(
        &self,
        stop: &AtomicFlag,
    ) -> Result<Option<Unreachable>, SolverException> {
        // An error means that no multipliers satisfy the cuts or that a number does not fit.
        // Neither excludes max quality.
        let proof = self.search(stop).unwrap_or(None);
        if proof.is_none() && stop.is_set() {
            return Err(SolverException::Interrupted);
        }
        Ok(proof)
    }

    fn search(&self, stop: &AtomicFlag) -> Result<Option<Unreachable>, Unsolved> {
        let model = &self.graph.model;
        let sim = &model.settings.simulator_settings;
        let Missing { demand, reward } = model.roles.missing_at_start(sim);
        let mut master = MasterProblem::new();
        // The graph has no moves for repairs, so the dual function is an upper bound only if no
        // repair gains anything at the multipliers.
        for repair in Repair::options(sim).into_iter().flatten() {
            let repair = DURABILITY.powi(repair.units) / CP.powi(repair.cp);
            master = master.with_feasibility_cut(repair)?;
        }
        let start = start(sim) / GAIN.powi(demand);
        while !stop.is_set() {
            let solution = master.solution();
            let target = i128::from(reward) * i128::from(solution.denominator);
            if i128::from(solution.objective) >= target {
                return Ok(None);
            }
            let multipliers = ExactMultipliers::in_lowest_terms(&solution)?;
            match self.solve_subproblem(&multipliers)? {
                LongestWalk::Finite { value, walk } => {
                    let dual_function = add(value, multipliers.value(start)?)?;
                    if dual_function < i64::from(reward) * i64::from(multipliers.denominator) {
                        return Ok(Some(Unreachable(())));
                    }
                    master = master.with_optimality_cut(mul(start, walk)?)?;
                }
                LongestWalk::Unbounded { cycles } => {
                    for cycle in cycles {
                        if stop.is_set() {
                            return Ok(None);
                        }
                        // An earlier cut can already rule out this cycle, and every cut makes the
                        // later ones slower.
                        if master.solution().violates(cycle) {
                            master = master.with_feasibility_cut(cycle)?;
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    /// The longest walk from the first class, by value iteration.
    fn solve_subproblem(&self, multipliers: &ExactMultipliers) -> Result<LongestWalk, Unsolved> {
        let weights = self
            .moves
            .par_iter()
            .with_min_len(CLASSES_PER_TASK)
            .map(|moves| {
                let weigh = |m: &Move| Ok((m.child, multipliers.value(m.change)?));
                moves.iter().map(weigh).collect()
            })
            .collect::<Result<Vec<Vec<(usize, i64)>>, Unsolved>>()?;
        let classes = self.moves.len();
        let mut values = vec![0; classes];
        let mut best = vec![None; classes];
        loop {
            let mut changed = false;
            for (class, weights) in weights.iter().enumerate().rev() {
                for (&m, &(child, weight)) in self.moves[class].iter().zip(weights) {
                    let next = add(values[child], weight)?;
                    if next > values[class] {
                        values[class] = next;
                        best[class] = Some(m);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
            let cycles = find_cycles(&best)?;
            if !cycles.is_empty() {
                return Ok(LongestWalk::Unbounded { cycles });
            }
        }
        let (mut class, mut walk) = (0, Holdings::ONE);
        while let Some(m) = best[class] {
            walk = mul(walk, m.change)?;
            class = m.child;
        }
        Ok(LongestWalk::Finite {
            value: values[0],
            walk,
        })
    }
}

/// Without a limit on the steps, a cycle that gains value makes the walk unbounded.
enum LongestWalk {
    /// The value is times the denominator of the multipliers.
    Finite {
        value: i64,
        walk: Holdings,
    },
    Unbounded {
        cycles: Vec<Holdings>,
    },
}

fn find_cycles(best: &[Option<Move>]) -> Result<Vec<Holdings>, Unsolved> {
    let mut cycles = Vec::new();
    // For each class, the start of the walk that reached it first.
    let mut reached_from = vec![None; best.len()];
    for start in 0..best.len() {
        let mut end = start;
        while reached_from[end].is_none() {
            reached_from[end] = Some(start);
            end = best[end].map_or(end, |m| m.child);
        }
        // An earlier walk has found the cycle if it reached this class.
        if reached_from[end] != Some(start) {
            continue;
        }
        let mut walk = Holdings::ONE;
        let mut class = end;
        while let Some(m) = best[class] {
            walk = mul(walk, m.change)?;
            class = m.child;
            if class == end {
                cycles.push(walk);
                break;
            }
        }
    }
    Ok(cycles)
}

fn start(sim: &Settings) -> Holdings {
    let state = SimulationState::new(sim);
    let [cp, mut units, 0, heart_and_soul] = held_by_state(state, 1).powers else {
        unreachable!("a state holds no waits");
    };
    if state.effects.trained_perfection_available() {
        units += PERFECTION_UNITS;
    }
    CP.powi(cp)
        * DURABILITY.powi(units)
        * HEART_AND_SOUL.powi(heart_and_soul)
        * STEADY_HAND.powi(sim.stellar_steady_hand_charges.into())
        * QUICK_INNOVATION.powi(state.effects.quick_innovation_available().into())
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests;
