use super::*;
use rand::{Rng, SeedableRng, rngs::StdRng};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, PartialOrd, Ord)]
struct EnumeratedCut {
    q: i64,
    g: [i64; 4],
}
impl From<Monomial<4>> for EnumeratedCut {
    fn from(term: Monomial<4>) -> Self {
        Self {
            q: i64::from(term.coefficient),
            g: term.powers.map(i64::from),
        }
    }
}
impl EnumeratedCut {
    fn minus(self, b: Self) -> Self {
        Self {
            q: self.q - b.q,
            g: std::array::from_fn(|i| self.g[i] - b.g[i]),
        }
    }
    fn eval(self, x: [i64; 4], den: i64) -> i64 {
        self.q * den + dot(self.g, x)
    }
}
fn dot(a: [i64; 4], b: [i64; 4]) -> i64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}
// The vector orthogonal to three others: dot(cross(a, b, c), d) = det(a, b, c, d).
fn cross(a: [i64; 4], b: [i64; 4], c: [i64; 4]) -> [i64; 4] {
    let minor = |i: usize, j: usize, k: usize| {
        a[i] * (b[j] * c[k] - b[k] * c[j]) - a[j] * (b[i] * c[k] - b[k] * c[i])
            + a[k] * (b[i] * c[j] - b[j] * c[i])
    };
    [
        -minor(1, 2, 3),
        minor(0, 2, 3),
        -minor(0, 1, 3),
        minor(0, 1, 2),
    ]
}

/// Solves the same problem as `MasterProblem` by trying all vertices.
struct Enumeration {
    // Require each inequality g·p <= 0.
    inequalities: Vec<EnumeratedCut>,
}
impl Enumeration {
    // Minimize max(0, max(cuts)). Inside the cell of one active cut this
    // objective is affine. Four independent planes define a vertex.
    fn lower(&self, cuts: &[EnumeratedCut]) -> (i64, i64) {
        let mut best = (i64::MAX, 1);
        let mut faces = self.inequalities.clone();
        for &c in cuts {
            faces.truncate(self.inequalities.len());
            faces.extend(cuts.iter().filter(|&&b| c != b).map(|&b| b.minus(c)));
            for i in 3..faces.len() {
                let u = faces[i];
                for j in 2..i {
                    let v = faces[j];
                    for k in 1..j {
                        let w = faces[k];
                        let uvw = cross(u.g, v.g, w.g);
                        if uvw == [0; 4] {
                            continue;
                        }
                        for &z in &faces[..k] {
                            // Solve g·x = -q on the four planes by Cramer's rule.
                            let d = dot(uvw, z.g);
                            if d == 0 {
                                continue;
                            }
                            let vwz = cross(v.g, w.g, z.g);
                            let uwz = cross(u.g, w.g, z.g);
                            let uvz = cross(u.g, v.g, z.g);
                            let x = std::array::from_fn(|t| {
                                (vwz[t] * u.q - uwz[t] * v.q + uvz[t] * w.q - uvw[t] * z.q)
                                    * d.signum()
                            });
                            let den = d.abs();
                            if x.iter().any(|&p| p < 0) {
                                continue;
                            }
                            debug_assert!([u, v, w, z].iter().all(|f| f.eval(x, den) == 0));
                            let y = c.eval(x, den);
                            if y < 0
                                || i128::from(y) * i128::from(best.1)
                                    >= i128::from(best.0) * i128::from(den)
                            {
                                continue;
                            }
                            if faces.iter().any(|l| l.eval(x, den) > 0) {
                                continue;
                            }
                            best = (y, den);
                            if y == 0 {
                                return best;
                            }
                        }
                    }
                }
            }
        }
        best
    }
}

#[test]
fn the_objective_matches_an_enumeration_of_all_vertices() {
    let mut rng = StdRng::seed_from_u64(0);
    let mut positive = 0;
    for _ in 0..2000 {
        let mut domain = Enumeration {
            inequalities: (0..4)
                .map(|i| EnumeratedCut::from(Monomial::variable(i).powi(-1)))
                .collect(),
        };
        let mut master = MasterProblem::<4>::new();
        let mut cuts = vec![EnumeratedCut::default()];
        for _ in 0..rng.random_range(1..=8) {
            let powers = std::array::from_fn(|_| rng.random_range(-9..=9));
            if rng.random_bool(0.5) {
                // Multipliers of zero satisfy a cut without a reward.
                let walk = Monomial::new(0, powers);
                master = master.with_feasibility_cut(walk).unwrap();
                domain.inequalities.push(walk.into());
            } else {
                let cut = Monomial::new(rng.random_range(-20..=50), powers);
                master = master.with_optimality_cut(cut).unwrap();
                cuts.push(cut.into());
            }
            let MasterSolution {
                objective,
                multipliers,
                denominator,
            } = master.solution();
            assert!(multipliers.iter().all(|&multiplier| multiplier >= 0));
            assert!(
                domain
                    .inequalities
                    .iter()
                    .all(|l| l.eval(multipliers, denominator) <= 0)
            );
            assert!(
                cuts.iter()
                    .all(|cut| cut.eval(multipliers, denominator) <= objective)
            );
            let (expected, scale) = domain.lower(&cuts);
            assert_eq!(objective * scale, expected * denominator);
            positive += usize::from(objective > 0);
        }
    }
    assert!(positive > 1000, "{positive}");
}

#[test]
fn a_cycle_that_gains_for_nothing_has_no_multipliers() {
    let gain = Monomial::new(1, [0, 1]);
    let master = MasterProblem::<2>::new().with_feasibility_cut(gain);
    assert_eq!(master.err(), Some(Unsolved));
}
