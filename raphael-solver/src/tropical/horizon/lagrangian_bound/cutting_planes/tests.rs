use super::*;
use crate::tropical::tests::settings;
use raphael_sim::Action;

impl Multipliers {
    pub(in crate::tropical::horizon::lagrangian_bound) fn unchecked(
        [per_cp, per_5_durability, per_wait, per_heart_and_soul]: [i32; 4],
    ) -> Self {
        Self {
            per_cp,
            per_5_durability,
            per_wait,
            per_heart_and_soul,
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
    let domain = DualDomain::new(&s.simulator_settings);
    let largest = i64::from(MOST_VALUE_OF_RESOURCES) / 15_000;
    let multipliers = |cp| domain.nearest_multipliers(&solution([cp, 0, 0, 0], UNIT));
    assert!(multipliers(largest).is_some());
    assert!(multipliers(largest + 1).is_none());
}

#[test]
fn kink_between_opposite_marginal_costs() {
    let s = settings(&[]);
    let domain = DualDomain::new(&s.simulator_settings);
    let relaxation =
        LagrangianRelaxation::<4, ()>::new(DualDomain::feasibility_cuts(&s.simulator_settings))
            .unwrap();
    let solution = relaxation
        .master_problem(&[Cut::new(100, [-2, 0, 0, 0]), Cut::new(80, [1, 0, 0, 0])])
        .unwrap()
        .solution();
    assert_eq!(3 * solution.objective, 260 * solution.denominator);
    let multipliers = domain.nearest_multipliers(&solution).unwrap();
    assert_eq!(multipliers.per_cp, (20 * UNIT + 1) / 3);
}

#[test]
fn kink_between_reuse_and_the_unused_credit() {
    let s = settings(&[Action::HeartAndSoul]);
    let domain = DualDomain::new(&s.simulator_settings);
    let relaxation =
        LagrangianRelaxation::<4, ()>::new(DualDomain::feasibility_cuts(&s.simulator_settings))
            .unwrap();
    // One walk uses Heart and Soul three times, and one never does.
    let solution = relaxation
        .master_problem(&[Cut::new(100, [0, 0, 0, -2]), Cut::new(40, [0, 0, 0, 1])])
        .unwrap()
        .solution();
    assert_eq!(solution.objective, 60 * solution.denominator);
    let multipliers = domain.nearest_multipliers(&solution).unwrap();
    assert_eq!(multipliers.per_heart_and_soul, 20 * UNIT);
}
