//! Kelley's cutting-plane method for Lagrangian relaxation over a retained pool of subproblems.
//!
//! Each subproblem evaluates the relaxed problem at one feasible multiplier vector. Taking the
//! pointwise minimum across the retained subproblems gives a valid dual upper bound at both the
//! root and intermediate search states.
use crate::{
    Monomial,
    master_problem::{MasterProblem, MasterSolution, Unsolved},
};

/// One evaluated subproblem of a Lagrangian relaxation.
pub trait LagrangianSubproblem<const N: usize> {
    /// Context for querying the subproblem (for example, a target length and shared model).
    type Query<'a>: Copy;
    /// The multiplier vector at which this subproblem was evaluated.
    type Multipliers: Eq;

    fn multipliers(&self) -> Self::Multipliers;

    /// Value of the dual function `L(λ)` at `query`, scaled by the caller's `unit`.
    fn dual_value(&self, query: Self::Query<'_>) -> i32;

    /// Optimality cuts (subgradients) of attaining solutions at `query`.
    fn cuts(&mut self, query: Self::Query<'_>) -> &[Monomial<N>];
}

/// The dual gap `upper - lower` in units of `1 / (unit * master.denominator)`.
pub fn dual_gap<const N: usize>(
    upper_bound: i32,
    master: &MasterSolution<N>,
    unit: i32,
) -> i128 {
    let den = i128::from(master.denominator);
    let upper = i128::from(upper_bound.max(0)) * den;
    upper - i128::from(master.objective) * i128::from(unit)
}

/// Whether `upper_bound` is within `tolerance` (in unscaled objective units) of `master.objective`.
pub fn gap_is_closed<const N: usize>(
    upper_bound: i32,
    master: &MasterSolution<N>,
    unit: i32,
    tolerance: i32,
) -> bool {
    let den = i128::from(master.denominator);
    dual_gap(upper_bound, master, unit) <= i128::from(tolerance) * i128::from(unit) * den
}

/// A pool of Lagrangian subproblems driven by Kelley's cutting-plane method.
///
/// Subproblems are stored oldest-to-newest. Tighter multipliers are added later, so lookups
/// usually iterate [`newest_first`](Self::newest_first) to exit early.
#[derive(Clone, Debug)]
pub struct LagrangianRelaxation<const N: usize, S> {
    base_master: MasterProblem<N>,
    subproblems: Vec<S>,
}

impl<const N: usize, S> LagrangianRelaxation<N, S> {
    /// Start an empty relaxation whose dual domain satisfies `feasibility_cuts`.
    pub fn new(
        feasibility_cuts: impl IntoIterator<Item = Monomial<N>>,
    ) -> Result<Self, Unsolved> {
        let mut base_master = MasterProblem::new();
        for cut in feasibility_cuts {
            base_master = base_master.with_feasibility_cut(cut)?;
        }
        Ok(Self {
            base_master,
            subproblems: Vec::new(),
        })
    }

    pub fn reserve(&mut self, additional: usize) {
        self.subproblems.reserve(additional);
    }

    /// Build the Kelley master LP over the base feasibility cuts and `cuts`.
    pub fn master_problem(&self, cuts: &[Monomial<N>]) -> Result<MasterProblem<N>, Unsolved> {
        let mut master = self.base_master.clone();
        for &cut in cuts {
            master = master.with_optimality_cut(cut)?;
        }
        Ok(master)
    }

    pub fn len(&self) -> usize {
        self.subproblems.len()
    }

    pub fn is_empty(&self) -> bool {
        self.subproblems.is_empty()
    }

    pub fn push(&mut self, subproblem: S) {
        self.subproblems.push(subproblem);
    }

    pub fn remove(&mut self, index: usize) -> S {
        self.subproblems.remove(index)
    }

    pub fn drop_oldest(&mut self) -> Option<S> {
        (!self.subproblems.is_empty()).then(|| self.subproblems.remove(0))
    }

    pub fn keep_newest(&mut self, count: usize) {
        let excess = self.subproblems.len().saturating_sub(count);
        self.subproblems.drain(..excess);
    }

    pub fn subproblems(&self) -> &[S] {
        &self.subproblems
    }

    pub fn subproblems_mut(&mut self) -> &mut [S] {
        &mut self.subproblems
    }

    pub fn newest_first(&self) -> impl DoubleEndedIterator<Item = &S> {
        self.subproblems.iter().rev()
    }

    pub fn newest_first_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut S> {
        self.subproblems.iter_mut().rev()
    }
}

impl<const N: usize, S: LagrangianSubproblem<N>> LagrangianRelaxation<N, S> {
    /// Pointwise minimum of `L(λ)` across the retained subproblems at `query`.
    pub fn dual_bound(&self, query: S::Query<'_>) -> i32 {
        self.subproblems
            .iter()
            .map(|subproblem| subproblem.dual_value(query))
            .min()
            .unwrap_or(i32::MAX)
    }

    /// Solve the master LP over all subproblem cuts at `query` and propose the next multipliers.
    ///
    /// Returns `None` if the master LP fails, the dual gap is within `tolerance`, `project`
    /// rejects the solution, or the projected multipliers are already in the pool.
    pub fn next_multipliers(
        &mut self,
        query: S::Query<'_>,
        cuts: &mut Vec<Monomial<N>>,
        unit: i32,
        tolerance: i32,
        project: impl FnOnce(&MasterSolution<N>) -> Option<S::Multipliers>,
    ) -> Option<(S::Multipliers, MasterSolution<N>)> {
        for subproblem in &mut self.subproblems {
            for &cut in subproblem.cuts(query) {
                if !cuts.contains(&cut) {
                    cuts.push(cut);
                }
            }
        }
        let master = self.master_problem(cuts).ok()?.solution();
        let upper = self.dual_bound(query);
        if gap_is_closed(upper, &master, unit, tolerance) {
            return None;
        }
        let multipliers = project(&master)?;
        self.subproblems
            .iter()
            .all(|subproblem| subproblem.multipliers() != multipliers)
            .then_some((multipliers, master))
    }

    /// Pick a subproblem to evict before adding a new one. Never picks the subproblem attaining
    /// `dual_bound(query)`; prefers the oldest other subproblem whose cuts are all slack in
    /// `master`.
    pub fn pick_replacement(
        &mut self,
        query: S::Query<'_>,
        master: &MasterSolution<N>,
    ) -> Option<usize> {
        let indices = 0..self.subproblems.len();
        let best = indices
            .clone()
            .min_by_key(|&i| self.subproblems[i].dual_value(query));
        let mut others = indices.filter(|&i| Some(i) != best);
        let slack = others.clone().find(|&i| {
            self.subproblems[i]
                .cuts(query)
                .iter()
                .all(|&cut| master.is_slack(cut))
        });
        slack.or_else(|| others.next())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIT: i32 = 64;

    struct ToySubproblem {
        lambda: i32,
        cut: [Monomial<1>; 1],
    }

    impl ToySubproblem {
        fn solve(options: &[Monomial<1>], lambda: i32) -> Self {
            let best = options
                .iter()
                .copied()
                .max_by_key(|m| m.eval([lambda], UNIT).0)
                .unwrap();
            Self {
                lambda,
                cut: [best],
            }
        }
    }

    impl LagrangianSubproblem<1> for ToySubproblem {
        type Query<'a> = ();
        type Multipliers = i32;

        fn multipliers(&self) -> i32 {
            self.lambda
        }

        fn dual_value(&self, (): ()) -> i32 {
            self.cut[0].eval([self.lambda], UNIT).0
        }

        fn cuts(&mut self, (): ()) -> &[Monomial<1>] {
            &self.cut
        }
    }

    fn round(solution: &MasterSolution<1>) -> Option<i32> {
        let den = i128::from(solution.denominator);
        let v = (i128::from(solution.multipliers[0]) * i128::from(UNIT) + den / 2) / den;
        i32::try_from(v).ok()
    }

    #[test]
    fn kelley_converges_to_the_kink_and_stops() {
        // Two options: reward 100 spending 2 units over budget, or reward 80 leaving 1 unit.
        // Optimal λ = 20/3, dual objective = 260/3 ≈ 86.67.
        let options = [Monomial::new(100, [-2]), Monomial::new(80, [1])];
        let mut relaxation = LagrangianRelaxation::new([]).unwrap();
        relaxation.push(ToySubproblem::solve(&options, 0));
        // Start with a second point on the opposite side of the kink.
        relaxation.push(ToySubproblem::solve(&options, 20 * UNIT));
        let mut cuts = Vec::new();
        let (lambda, _) = relaxation
            .next_multipliers((), &mut cuts, UNIT, 0, round)
            .expect("gap is still open");
        assert_eq!(lambda, (20 * UNIT + 1) / 3);
        relaxation.push(ToySubproblem::solve(&options, lambda));
        assert!(
            relaxation
                .next_multipliers((), &mut cuts, UNIT, 1, round)
                .is_none()
        );
        assert_eq!(relaxation.dual_bound(()) / UNIT, 86);
    }

    #[test]
    fn pick_replacement_prefers_slack_and_never_drops_best() {
        let options = [Monomial::new(100, [-2]), Monomial::new(80, [1])];
        let mut relaxation = LagrangianRelaxation::new([]).unwrap();
        // Kink is at λ = 20/3 with master objective 260/3 ≈ 86.67.
        // Index 0: active cut (100, -2), dual = 100 * UNIT
        // Index 1: slack cut (95, -2) (value 245/3 < 260/3 at kink), dual ≈ 95 * UNIT (not best)
        // Index 2: active cut (80, 1), dual = 100 * UNIT
        // Index 3: tightest dual at λ = 7 (87 * UNIT) -> best
        relaxation.push(ToySubproblem::solve(&options, 0));
        relaxation.push(ToySubproblem {
            lambda: 1,
            cut: [Monomial::new(95, [-2])],
        });
        relaxation.push(ToySubproblem::solve(&options, 20 * UNIT));
        relaxation.push(ToySubproblem::solve(&options, 7 * UNIT));

        let master = relaxation
            .master_problem(&[
                Monomial::new(100, [-2]),
                Monomial::new(95, [-2]),
                Monomial::new(80, [1]),
            ])
            .unwrap()
            .solution();
        assert_eq!(relaxation.pick_replacement((), &master), Some(1));
        relaxation.remove(1);
        // Without a slack cut, evicts the oldest non-best (index 0, not index 2 which is best).
        assert_eq!(relaxation.pick_replacement((), &master), Some(0));
    }

    #[test]
    fn keep_newest_and_drop_oldest_preserve_order() {
        let mut relaxation = LagrangianRelaxation::<1, i32>::new([]).unwrap();
        for i in 0..5 {
            relaxation.push(i);
        }
        assert_eq!(relaxation.drop_oldest(), Some(0));
        relaxation.keep_newest(2);
        assert_eq!(relaxation.subproblems(), &[3, 4]);
        assert!(relaxation.newest_first().copied().eq([4, 3]));
    }
}
