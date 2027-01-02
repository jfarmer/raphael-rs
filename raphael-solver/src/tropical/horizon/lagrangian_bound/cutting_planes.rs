//! Kelley's cutting-plane method for both relaxations: find the multipliers with the least upper
//! bound. This is the only code that uses the simplex method.
use super::{
    Verdict,
    any_length::{self, GAIN, Holdings, LongestWalk, StateSpaceRelaxation, add, mul},
    steps::{
        Balance, CP, DURABILITY, HEART_AND_SOUL, Missing, ResourceChange, Resources, TemplateGraph,
        WAIT, durability_units, held_in_effects, optional_perfection,
    },
    subproblem::{Query, Root, Subproblem},
};
use crate::{
    AtomicFlag,
    tropical::{
        CellUpdates, TABLE_BYTES,
        horizon::{DEFAULT_HORIZON, MAX_HORIZON},
        polyfill::{PERFECTION_UNITS, Repair},
        report_invalid,
    },
};
use dp_tables::{BuildError, Interrupted, Refusal, memory::OutOfMemory};
use raphael_sim::{ActionImpl, Effects, HeartAndSoul, Manipulation, Settings};
use tropical_algebra::{
    lagrangian::LagrangianRelaxation,
    master_problem::{MasterProblem, MasterSolution, Unsolved},
    number::Number,
};

const MOST_SUBPROBLEMS: usize = 12;
/// The first subproblem has multipliers of zero and excludes few states, so one is not enough.
const LEAST_SUBPROBLEMS_IN_SEARCH: usize = 3;
/// In reward points.
const TOLERANCE: i32 = 2;

pub(super) struct CuttingPlanes {
    pub(super) graph: TemplateGraph,
    pub(super) root: Root,
    domain: DualDomain,
    pub(super) limits: SubproblemLimits,
    pub(super) relaxation: LagrangianRelaxation<4, Subproblem>,
    /// For the subproblems that `check_length` added.
    pub(super) spent_work: CellUpdates,
    pub(super) bound_values: usize,
}

impl CuttingPlanes {
    pub(super) fn new(graph: TemplateGraph, limits: SubproblemLimits) -> Result<Self, Unsolved> {
        let sim = &graph.settings.simulator_settings;
        let domain = DualDomain::new(sim);
        let mut relaxation = LagrangianRelaxation::new(DualDomain::feasibility_cuts(sim))?;
        relaxation.reserve(limits.subproblems_at(DEFAULT_HORIZON));
        Ok(Self {
            root: Root::new(&graph),
            domain,
            limits,
            relaxation,
            spent_work: CellUpdates::default(),
            bound_values: 0,
            graph,
        })
    }

    /// The new subproblems take at most `work_limit` in the whole search.
    pub(super) fn check_length(
        &mut self,
        length: u8,
        stop: &AtomicFlag,
        work_limit: CellUpdates,
    ) -> Result<Verdict, Interrupted> {
        let work = self.subproblem_work(length);
        let affordable = |CellUpdates(spent)| work.0 <= work_limit.0.saturating_sub(spent);
        if !affordable(self.spent_work)
            || optional_build(self.solve_all_freeing_oldest(length, stop))?.is_none()
        {
            return Ok(Verdict::Unknown);
        }
        let mut cuts = Vec::new();
        while self.upper_bound(length) >= self.root.target {
            if !affordable(self.spent_work) {
                return Ok(Verdict::Unknown);
            }
            let Some((multipliers, master)) = self.next_multipliers(length, &mut cuts) else {
                return Ok(Verdict::Unknown);
            };
            self.spent_work.0 += work.0;
            let added = self.add_or_replace_subproblem(length, stop, multipliers, &master);
            if optional_build(added)?.is_none() {
                return Ok(Verdict::Unknown);
            }
        }
        Ok(Verdict::Impossible)
    }

    /// One iteration, after every subproblem is solved up to `length`. `None` if the gap is closed
    /// or the master problem gives no new multipliers.
    pub(super) fn next_multipliers(
        &mut self,
        length: u8,
        cuts: &mut Vec<Cut>,
    ) -> Option<(Multipliers, MasterSolution<4>)> {
        let query = Query {
            graph: &self.graph,
            root: self.root,
            length,
        };
        self.relaxation.next_multipliers(
            query,
            cuts,
            UNIT,
            TOLERANCE,
            |master| self.domain.nearest_multipliers(master),
        )
    }

    pub(super) fn upper_bound(&self, length: u8) -> i32 {
        let query = Query {
            graph: &self.graph,
            root: self.root,
            length,
        };
        self.relaxation.dual_bound(query)
    }

    pub(super) fn solve_until_one_rules_out(
        &mut self,
        length: u8,
        stop: &AtomicFlag,
    ) -> Result<Verdict, BuildError> {
        self.relaxation
            .keep_newest(self.limits.subproblems_at(length));
        for subproblem in self.relaxation.newest_first_mut() {
            subproblem.solve_to(length, stop, &mut self.bound_values)?;
            if subproblem.dual_function(self.root, length) < self.root.target {
                return Ok(Verdict::Impossible);
            }
        }
        Ok(Verdict::Unknown)
    }

    pub(super) fn solve_all_freeing_oldest(
        &mut self,
        length: u8,
        stop: &AtomicFlag,
    ) -> Result<(), BuildError> {
        let most = self.limits.subproblems_at(length);
        self.relaxation
            .keep_newest(most.max(LEAST_SUBPROBLEMS_IN_SEARCH));
        loop {
            let bound_values = &mut self.bound_values;
            let result = self
                .relaxation
                .newest_first_mut()
                .try_for_each(|subproblem| subproblem.solve_to(length, stop, bound_values));
            match result {
                Err(BuildError::Refused(Refusal::OutOfMemory)) => self.free_oldest_subproblem()?,
                result => return result,
            }
        }
    }

    pub(super) fn add_subproblem(&mut self, multipliers: Multipliers) -> Result<(), BuildError> {
        let subproblem = Subproblem::new(&self.graph, multipliers)?;
        self.relaxation.push(subproblem);
        Ok(())
    }

    fn add_or_replace_subproblem(
        &mut self,
        length: u8,
        stop: &AtomicFlag,
        multipliers: Multipliers,
        master: &MasterSolution<4>,
    ) -> Result<(), BuildError> {
        let mut added = Subproblem::new(&self.graph, multipliers)?;
        let query = Query {
            graph: &self.graph,
            root: self.root,
            length,
        };
        // Drop the old table before filling the new one, which can then use its memory.
        if self.relaxation.len() >= LEAST_SUBPROBLEMS_IN_SEARCH
            && let Some(index) = self.relaxation.pick_replacement(query, master)
        {
            self.relaxation.remove(index);
        }
        added.solve_to(length, stop, &mut self.bound_values)?;
        self.relaxation.push(added);
        Ok(())
    }

    /// The oldest subproblem has multipliers of zero and excludes the fewest states.
    pub(super) fn free_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        if self.relaxation.len() <= 1 {
            return Err(OutOfMemory);
        }
        self.relaxation.drop_oldest();
        Ok(())
    }

    pub(super) fn free_lengths_above(&mut self, length: u8) {
        for subproblem in self.relaxation.subproblems_mut() {
            subproblem.table.free_above(length.into());
        }
    }

    pub(super) fn solved_work(&self) -> CellUpdates {
        let subproblems = self.relaxation.subproblems().iter();
        CellUpdates(subproblems.map(|s| s.table.update_count()).sum())
    }

    pub(super) fn newest_first(&self) -> impl Iterator<Item = &Subproblem> {
        self.relaxation.newest_first()
    }

    pub(super) fn subproblem_work(&self, length: u8) -> CellUpdates {
        CellUpdates(self.graph.exact.update_count(length.into()))
    }

    pub(super) fn bytes(&self) -> usize {
        let tables = self
            .relaxation
            .subproblems()
            .iter()
            .map(|s| s.table.own_bytes());
        self.graph.bytes + tables.sum::<usize>()
    }
}

fn optional_build<T>(built: Result<T, BuildError>) -> Result<Option<T>, Interrupted> {
    match built {
        Ok(value) => Ok(Some(value)),
        Err(BuildError::NoWalk(_) | BuildError::Refused(_)) => Ok(None),
        Err(BuildError::Invalid(error)) => {
            report_invalid(error);
            Ok(None)
        }
        Err(BuildError::Interrupted) => Err(Interrupted),
    }
}

/// A proof that no macro of any length reaches max quality with the settings of the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreachable(());

pub(super) fn prove_max_quality_unreachable(
    graph: &TemplateGraph,
    stop: &AtomicFlag,
) -> Result<Option<Unreachable>, Interrupted> {
    // An error means that no multipliers satisfy the cuts or that a number does not fit. Neither
    // excludes max quality.
    let proof = find_proof(graph, stop).unwrap_or(None);
    if proof.is_none() && stop.is_set() {
        return Err(Interrupted);
    }
    Ok(proof)
}

fn find_proof(graph: &TemplateGraph, stop: &AtomicFlag) -> Result<Option<Unreachable>, Unsolved> {
    let relaxation = StateSpaceRelaxation::new(graph);
    let sim = &graph.settings.simulator_settings;
    let Missing { demand, reward } = graph.roles.missing_at_start(sim);
    let mut master = MasterProblem::new();
    // The graph has no moves for repairs, so the dual function is an upper bound only if no
    // repair gains anything at the multipliers.
    for repair in Repair::options(sim).into_iter().flatten() {
        let repair = any_length::DURABILITY.powi(repair.units) / any_length::CP.powi(repair.cp);
        master = master.with_feasibility_cut(repair)?;
    }
    let start = any_length::start(sim) / GAIN.powi(demand);
    while !stop.is_set() {
        let solution = master.solution();
        let target = i128::from(reward) * i128::from(solution.denominator);
        if i128::from(solution.objective) >= target {
            return Ok(None);
        }
        let multipliers = ExactMultipliers::in_lowest_terms(&solution)?;
        match relaxation.solve_subproblem(&multipliers)? {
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

/// Less than the value of every walk. It stays negative with the value of all resources.
pub(super) const NO_WALK: i32 = -1_000_000_000;
pub(super) const UNIT: i32 = 64;
/// Resources of this value keep `NO_WALK` negative.
const MOST_VALUE_OF_RESOURCES: i32 = -NO_WALK / 4;

/// What a macro earns and what it leaves of each relaxed resource.
pub(super) type Cut = Balance;

/// What the resources of a craft are worth, in units of `1 / UNIT` reward points. Only `DualDomain`
/// chooses multipliers other than zero, because others may not give an upper bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Multipliers {
    per_cp: i32,
    per_5_durability: i32,
    /// For each step without an action. Repairs and Trained Perfection use them.
    per_wait: i32,
    per_heart_and_soul: i32,
}

impl Multipliers {
    pub(super) const ZERO: Self = Self {
        per_cp: 0,
        per_5_durability: 0,
        per_wait: 0,
        per_heart_and_soul: 0,
    };

    pub(super) fn coordinates(self) -> [i32; 4] {
        [
            self.per_cp,
            self.per_5_durability,
            self.per_wait,
            self.per_heart_and_soul,
        ]
    }

    #[inline]
    pub(super) fn durability_is_free(self) -> bool {
        self.per_5_durability == 0
    }

    #[inline]
    pub(super) fn value<N: Number>(self, balance: Balance<N>) -> N {
        balance.eval(self.coordinates(), UNIT).0
    }

    /// The reward of a step minus the value of what it uses.
    pub(super) fn reduced_reward(self, change: ResourceChange) -> i32 {
        self.value(change.balance())
    }

    pub(super) fn value_of_perfection(self, effects: Effects) -> i32 {
        if effects.trained_perfection_active() {
            self.value(DURABILITY.powi(PERFECTION_UNITS))
        } else if effects.trained_perfection_available() {
            // Spending the unused ability consumes one credited wait.
            optional_perfection().eval(self.coordinates(), UNIT).0
        } else {
            0
        }
    }
}

/// The multipliers at which every subproblem gives an upper bound: no repair gains value.
pub(super) struct DualDomain {
    repairs: [Option<Repair>; 3],
    largest_budget: [i64; 2],
}

impl DualDomain {
    pub(super) fn new(sim: &Settings) -> Self {
        let repairs = Repair::options(sim);
        let full = Resources {
            cp: sim.max_cp.into(),
            durability_units: durability_units(sim.max_durability.into()),
        };
        let most_held = held_in_effects(Manipulation::EFFECT_SET_MASK, MAX_HORIZON);
        let largest = full.balance() * most_held * DURABILITY.powi(PERFECTION_UNITS);
        let [cp, units, ..] = largest.powers;
        Self {
            repairs,
            largest_budget: [cp.into(), units.into()],
        }
    }

    /// Feasibility cuts for the Kelley master LP: no repair gains value, and Heart & Soul is
    /// priced at zero if disallowed.
    pub(super) fn feasibility_cuts(sim: &Settings) -> Vec<Cut> {
        let mut cuts = Vec::new();
        // A repair that restores at most m units for c CP requires
        // per_wait >= m * per_5_durability - c * per_cp. All multipliers are nonnegative.
        for r in Repair::options(sim).into_iter().flatten() {
            cuts.push(DURABILITY.powi(r.units) / (CP.powi(r.cp) * WAIT));
        }
        if !sim.is_action_allowed::<HeartAndSoul>() {
            cuts.push(HEART_AND_SOUL);
        }
        cuts
    }

    /// `None` if a multiplier is too large for the subproblem.
    pub(super) fn nearest_multipliers(&self, solution: &MasterSolution<4>) -> Option<Multipliers> {
        let x = solution.multipliers;
        let den = i128::from(solution.denominator);
        let round = |v: i64| i32::try_from((i128::from(v) * i128::from(UNIT) + den / 2) / den).ok();
        let per_cp = round(x[0])?;
        let per_5_durability = round(x[1])?;
        let mut per_wait = round(x[2])?;
        let per_heart_and_soul = round(x[3])?;
        if per_cp > 100_000 || per_5_durability > 1_000_000 || per_heart_and_soul > 9_000_000 {
            return None;
        }
        let [max_cp, max_units] = self.largest_budget;
        let value = i64::from(per_cp) * max_cp + i64::from(per_5_durability) * max_units;
        if value > i64::from(MOST_VALUE_OF_RESOURCES) {
            return None;
        }
        for r in self.repairs.into_iter().flatten() {
            let gain = i64::from(r.units) * i64::from(per_5_durability)
                - i64::from(r.cp) * i64::from(per_cp);
            per_wait = per_wait.max(i32::try_from(gain).ok()?);
        }
        if per_wait > 9_000_000 {
            return None;
        }
        Some(Multipliers {
            per_cp,
            per_5_durability,
            per_wait,
            per_heart_and_soul,
        })
    }
}

/// With a `u32` denominator, the product with an `i32` always fits in an `i64`.
#[derive(Clone, Copy)]
pub(super) struct ExactMultipliers {
    pub(super) values: [u32; 9],
    pub(super) denominator: u32,
}

impl ExactMultipliers {
    pub(super) fn in_lowest_terms(solution: &MasterSolution<9>) -> Result<Self, Unsolved> {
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
    pub(super) fn value(&self, holdings: Holdings) -> Result<i64, Unsolved> {
        let mut value = i64::from(holdings.coefficient) * i64::from(self.denominator);
        for (power, multiplier) in holdings.powers.into_iter().zip(self.values) {
            value = add(value, i64::from(power) * i64::from(multiplier))?;
        }
        Ok(value)
    }
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// How many subproblems fit in memory. Together they can have this many lengths.
#[derive(Clone, Copy)]
pub struct SubproblemLimits {
    lengths: usize,
}

impl SubproblemLimits {
    pub(super) fn new(graph: &TemplateGraph) -> Option<Self> {
        let bytes = (graph.exact.cells_per_budget()).saturating_mul(size_of::<i32>());
        Self::for_lengths(TABLE_BYTES / bytes)
    }

    pub(super) fn for_lengths(lengths: usize) -> Option<Self> {
        (lengths > usize::from(DEFAULT_HORIZON)).then_some(Self { lengths })
    }

    pub fn subproblems_at(self, length: u8) -> usize {
        MOST_SUBPROBLEMS.min(self.lengths / (usize::from(length.max(DEFAULT_HORIZON)) + 1))
    }

    // Trade at most one subproblem for more lengths.
    pub fn horizon_with(self, subproblems: usize) -> u8 {
        let keep = subproblems.saturating_sub(1).max(1);
        (self.lengths / keep - 1).min(usize::from(MAX_HORIZON)) as u8
    }

    /// `None` if memory has no room for more lengths than `DEFAULT_HORIZON`.
    pub fn longer_horizon(self) -> Option<u8> {
        let horizon = self.horizon_with(self.subproblems_at(DEFAULT_HORIZON));
        (horizon > DEFAULT_HORIZON).then_some(horizon)
    }
}

#[cfg(test)]
pub(super) mod tests;
