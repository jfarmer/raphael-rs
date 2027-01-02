//! The master problem of Kelley's cutting-plane method, solved exactly by the dual simplex method.
use super::{MaxPlus, Monomial};
use std::{error::Error, fmt, num::TryFromIntError};

/// The least `objective` such that some nonnegative multipliers satisfy all cuts so far.
///
/// The variables are `objective`, the multipliers and the slack of each cut. All are nonnegative.
/// The free variables are zero at the current solution, and the others are affine functions of them.
#[derive(Clone, Debug)]
pub struct MasterProblem<const N: usize> {
    denominator: i64,
    free: Vec<usize>,
    /// For each variable, the coefficients of the free variables and then the constant.
    rows: Vec<Vec<i64>>,
}

/// The least objective and the multipliers that attain it. All are over `denominator`, which is
/// positive.
#[derive(Clone, Copy, Debug)]
pub struct MasterSolution<const N: usize> {
    pub objective: i64,
    pub multipliers: [i64; N],
    pub denominator: i64,
}

impl<const N: usize> MasterSolution<N> {
    fn value(&self, cut: Monomial<N>) -> i128 {
        let multipliers = self.multipliers.map(i128::from);
        cut.widen::<i128>()
            .eval(multipliers, self.denominator.into())
            .0
    }

    /// Whether the value of an optimality cut is below the objective.
    pub fn is_slack(&self, cut: Monomial<N>) -> bool {
        self.value(cut) < self.objective.into()
    }

    /// Whether the value of a feasibility cut is positive, so adding it would change this solution.
    pub fn violates(&self, cut: Monomial<N>) -> bool {
        self.value(cut) > 0
    }
}

/// The variable `objective`. The multipliers follow it.
const OBJECTIVE: usize = 0;

/// No multipliers satisfy the cuts, or the numbers became too large.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsolved;

impl fmt::Display for Unsolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no multipliers satisfy the cuts, or a number is too large"
        )
    }
}

impl Error for Unsolved {}

impl From<TryFromIntError> for Unsolved {
    fn from(_: TryFromIntError) -> Self {
        Self
    }
}

impl<const N: usize> Default for MasterProblem<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> MasterProblem<N> {
    /// The column of the constants. The columns before it are in the order of `free`.
    const CONSTANT: usize = N + 1;

    pub fn new() -> Self {
        let unit = |i| (0..N + 2).map(|j| i64::from(j == i)).collect();
        Self {
            denominator: 1,
            free: (0..=N).collect(),
            rows: (0..=N).map(unit).collect(),
        }
    }

    pub fn solution(&self) -> MasterSolution<N> {
        MasterSolution {
            objective: self.rows[OBJECTIVE][Self::CONSTANT],
            multipliers: std::array::from_fn(|i| self.rows[OBJECTIVE + 1 + i][Self::CONSTANT]),
            denominator: self.denominator,
        }
    }

    /// Require that the value of `walk` is at most the objective.
    pub fn with_optimality_cut(self, walk: Monomial<N>) -> Result<Self, Unsolved> {
        self.with_cut(1, walk)
    }

    /// Require that the value of `cycle` is not positive.
    pub fn with_feasibility_cut(self, cycle: Monomial<N>) -> Result<Self, Unsolved> {
        self.with_cut(0, cycle)
    }

    /// Require that the value of `cut` is at most `coefficient` times the objective.
    fn with_cut(mut self, coefficient: i128, cut: Monomial<N>) -> Result<Self, Unsolved> {
        let slack = |j| {
            let constant = if j == Self::CONSTANT {
                self.denominator
            } else {
                0
            };
            let multipliers = std::array::from_fn(|i| i128::from(self.rows[OBJECTIVE + 1 + i][j]));
            let MaxPlus(value) = cut.widen::<i128>().eval(multipliers, constant.into());
            i64::try_from(coefficient * i128::from(self.rows[OBJECTIVE][j]) - value)
        };
        let slack = (0..N + 2).map(slack).collect::<Result<_, _>>()?;
        self.rows.push(slack);
        // Bland's rule prevents cycles: always take the first candidate.
        while let Some(leaving) = self.rows.iter().position(|row| row[Self::CONSTANT] < 0) {
            let (row, objective) = (&self.rows[leaving], &self.rows[OBJECTIVE]);
            // Choose the free variable that raises the objective least.
            let product = |a: i64, b: i64| i128::from(a) * i128::from(b);
            let entering = (0..Self::CONSTANT)
                .filter(|&j| row[j] > 0)
                .min_by(|&a, &b| {
                    product(objective[a], row[b])
                        .cmp(&product(objective[b], row[a]))
                        .then(self.free[a].cmp(&self.free[b]))
                })
                .ok_or(Unsolved)?;
            self.pivot(leaving, entering)?;
        }
        Ok(self)
    }

    /// Make the variable `leaving` free in place of the one in `column`.
    fn pivot(&mut self, leaving: usize, column: usize) -> Result<(), Unsolved> {
        let source = self.rows[leaving].clone();
        let pivot = source[column];
        for row in &mut self.rows {
            let factor = row[column];
            for (j, (x, &y)) in row.iter_mut().zip(&source).enumerate() {
                if j != column {
                    let next =
                        i128::from(*x) * i128::from(pivot) - i128::from(factor) * i128::from(y);
                    // The remainder is always zero.
                    *x = i64::try_from(next / i128::from(self.denominator))?;
                }
            }
        }
        self.denominator = pivot;
        self.free[column] = leaving;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
