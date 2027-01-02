//! The multipliers of a subproblem, and how they follow from the cuts.
use super::state::{
    CP, DURABILITY, HEART_AND_SOUL, ResourceChange, Resources, Term, WAIT, durability_units, held,
    optional_perfection,
};
use crate::tropical::{
    horizon::MAX_HORIZON,
    polyfill::{PERFECTION_UNITS, Repair},
};
use raphael_sim::{ActionImpl, Effects, HeartAndSoul, Manipulation, Settings};
use tropical_algebra::{
    master_problem::{MasterProblem, MasterSolution, Unsolved},
    number::Number,
};

/// Less than the value of every walk. It stays negative with the value of all resources.
pub(super) const NO_WALK: i32 = -1_000_000_000;
pub(super) const UNIT: i32 = 64;
/// Resources of this value keep `NO_WALK` negative.
const MOST_VALUE_OF_RESOURCES: i32 = -NO_WALK / 4;

/// What a walk earns and what it leaves of each relaxed resource.
pub(super) type Cut = Term;

/// In units of `1 / UNIT` reward points. Only `DualDomain` chooses multipliers other than zero,
/// because others may not give an upper bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Multipliers {
    cp: i32,
    durability: i32,
    wait: i32,
    heart_and_soul: i32,
}

impl Multipliers {
    pub(super) const ZERO: Self = Self {
        cp: 0,
        durability: 0,
        wait: 0,
        heart_and_soul: 0,
    };

    pub(super) fn coordinates(self) -> [i32; 4] {
        [self.cp, self.durability, self.wait, self.heart_and_soul]
    }

    #[inline]
    pub(super) fn durability_is_free(self) -> bool {
        self.durability == 0
    }

    #[inline]
    pub(super) fn value<N: Number>(self, term: Term<N>) -> N {
        term.eval(self.coordinates(), UNIT).0
    }

    /// The reward of a step minus the value of what it uses.
    pub(super) fn reduced_reward(self, change: ResourceChange) -> i32 {
        self.value(change.term())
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
    repairs_gain_nothing: MasterProblem<4>,
    repairs: [Option<Repair>; 3],
    largest_budget: [i64; 2],
}

impl DualDomain {
    pub(super) fn new(sim: &Settings) -> Result<Self, Unsolved> {
        let repairs = Repair::options(sim);
        let mut master = MasterProblem::new();
        // A repair that restores at most m units for c CP requires
        // wait >= m * durability - c * cp. All multipliers are nonnegative.
        for r in repairs.into_iter().flatten() {
            let repair = DURABILITY.powi(r.units) / (CP.powi(r.cp) * WAIT);
            master = master.with_feasibility_cut(repair)?;
        }
        if !sim.is_action_allowed::<HeartAndSoul>() {
            master = master.with_feasibility_cut(HEART_AND_SOUL)?;
        }
        let full = Resources {
            cp: sim.max_cp.into(),
            units: durability_units(sim.max_durability.into()),
        };
        let most_held = held(Manipulation::EFFECT_SET_MASK, MAX_HORIZON);
        let largest = full.term() * most_held * DURABILITY.powi(PERFECTION_UNITS);
        let [cp, units, ..] = largest.powers;
        Ok(Self {
            repairs_gain_nothing: master,
            repairs,
            largest_budget: [cp.into(), units.into()],
        })
    }

    /// Outside adversarial mode, each cut is a lower bound on the dual function.
    pub(super) fn master_problem(&self, cuts: &[Cut]) -> Result<MasterProblem<4>, Unsolved> {
        let mut master = self.repairs_gain_nothing.clone();
        for &cut in cuts {
            master = master.with_optimality_cut(cut)?;
        }
        Ok(master)
    }

    /// `None` if a multiplier is too large for the subproblem.
    pub(super) fn nearest_multipliers(&self, solution: &MasterSolution<4>) -> Option<Multipliers> {
        let x = solution.multipliers;
        // `v * UNIT` always fits in `i128`, which makes formal verification easier.
        let den = i128::from(solution.denominator);
        let round = |v: i64| i32::try_from((i128::from(v) * i128::from(UNIT) + den / 2) / den).ok();
        let cp = round(x[0])?;
        let durability = round(x[1])?;
        let mut wait = round(x[2])?;
        let heart_and_soul = round(x[3])?;
        if cp > 100_000 || durability > 1_000_000 || heart_and_soul > 9_000_000 {
            return None;
        }
        let [max_cp, max_units] = self.largest_budget;
        let value = i64::from(cp) * max_cp + i64::from(durability) * max_units;
        if value > i64::from(MOST_VALUE_OF_RESOURCES) {
            return None;
        }
        for r in self.repairs.into_iter().flatten() {
            let gain = i64::from(r.units) * i64::from(durability) - i64::from(r.cp) * i64::from(cp);
            wait = wait.max(i32::try_from(gain).ok()?);
        }
        if wait > 9_000_000 {
            return None;
        }
        Some(Multipliers {
            cp,
            durability,
            wait,
            heart_and_soul,
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::tropical::tests::settings;
    use raphael_sim::Action;

    impl Multipliers {
        pub(in crate::tropical::horizon::lagrangian_bound) fn unchecked(
            [cp, durability, wait, heart_and_soul]: [i32; 4],
        ) -> Self {
            Self {
                cp,
                durability,
                wait,
                heart_and_soul,
            }
        }
    }

    pub(in crate::tropical::horizon::lagrangian_bound) fn solution(
        multipliers: [i64; 4],
        denominator: i32,
    ) -> MasterSolution<4> {
        MasterSolution {
            objective: 0,
            multipliers,
            denominator: denominator.into(),
        }
    }

    #[test]
    fn the_value_of_all_resources_is_limited() {
        let mut s = settings(&[]);
        s.simulator_settings.max_cp = 15_000;
        let domain = DualDomain::new(&s.simulator_settings).unwrap();
        let largest = i64::from(MOST_VALUE_OF_RESOURCES) / 15_000;
        let multipliers = |cp| domain.nearest_multipliers(&solution([cp, 0, 0, 0], UNIT));
        assert!(multipliers(largest).is_some());
        assert!(multipliers(largest + 1).is_none());
    }

    #[test]
    fn kink_between_opposite_marginal_costs() {
        let s = settings(&[]);
        let domain = DualDomain::new(&s.simulator_settings).unwrap();
        let solution = domain
            .master_problem(&[Cut::new(100, [-2, 0, 0, 0]), Cut::new(80, [1, 0, 0, 0])])
            .unwrap()
            .solution();
        assert_eq!(3 * solution.objective, 260 * solution.denominator);
        let multipliers = domain.nearest_multipliers(&solution).unwrap();
        assert_eq!(multipliers.cp, (20 * UNIT + 1) / 3);
    }

    #[test]
    fn kink_between_reuse_and_the_unused_credit() {
        let s = settings(&[Action::HeartAndSoul]);
        let domain = DualDomain::new(&s.simulator_settings).unwrap();
        // One walk uses Heart and Soul three times, and one never does.
        let solution = domain
            .master_problem(&[Cut::new(100, [0, 0, 0, -2]), Cut::new(40, [0, 0, 0, 1])])
            .unwrap()
            .solution();
        assert_eq!(solution.objective, 60 * solution.denominator);
        let multipliers = domain.nearest_multipliers(&solution).unwrap();
        assert_eq!(multipliers.heart_and_soul, 20 * UNIT);
    }
}
