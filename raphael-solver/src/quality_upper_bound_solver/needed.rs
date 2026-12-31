//! Fills only the states that an earlier solve of the same craft needed.

use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use super::{
    reads::Closure,
    solver::{QualityUbSolver, SolvedTemplate},
};
use crate::{
    SolverException,
    utils::{QualityCurve, QualityCurveBuilder},
};

/// The template and the CP indices to solve.
type Task = (usize, Vec<u16>);

/// The process or the page must solve only one craft.
static PLAN: Mutex<Option<Arc<Plan>>> = Mutex::new(None);

pub fn plan() -> Option<Arc<Plan>> {
    PLAN.lock().unwrap().clone()
}

pub struct Plan {
    /// Index of the first word of each template.
    starts: Vec<usize>,
    /// A bit for each of 64 CP values, and the number of needed states of the template before them.
    words: Vec<(u64, u32)>,
    steps: Vec<Vec<Task>>,
    /// Whether every answer of the earlier solve was max quality.
    pub all_max_quality: bool,
}

impl Plan {
    /// Where the curve is stored in its template.
    #[inline]
    pub fn position(&self, id: usize, index: usize) -> Option<usize> {
        let (bits, before) = self.words[self.starts[id] + index / 64];
        let bit = 1 << (index % 64);
        (bits & bit != 0).then(|| (before + (bits & (bit - 1)).count_ones()) as usize)
    }
}

impl<'alloc> QualityUbSolver<'alloc> {
    /// Call this after the search. Only the first solve records anything.
    pub fn record_plan(&self) {
        if self.plan.is_some() {
            return;
        }
        let offsets = &self.reads.offsets;
        let (needed, _) = self.closure(&self.reads.looked_up(), Closure::Recursive);
        let is_needed = |id: usize, index: usize| {
            let bit = offsets[id] + index;
            bit < offsets[id + 1] && needed[bit / 64] >> (bit % 64) & 1 != 0
        };
        let mut starts = Vec::new();
        let mut words = Vec::new();
        for (id, len) in self.curve_counts().enumerate() {
            starts.push(words.len());
            let mut before = 0;
            for start in (0..len).step_by(64) {
                let bits = (0..64)
                    .filter(|i| is_needed(id, start + i))
                    .fold(0u64, |bits, i| bits | 1 << i);
                words.push((bits, before));
                before += bits.count_ones();
            }
        }
        let mut steps = Vec::new();
        self.for_each_step_reversed(|group, indices| {
            let tasks: Vec<Task> = (group.iter())
                .map(|&id| {
                    let needed = indices.clone().filter(|&index| is_needed(id, index));
                    (id, needed.map(|index| index as u16).collect())
                })
                .filter(|(_, indices): &Task| !indices.is_empty())
                .collect();
            if !tasks.is_empty() {
                steps.push(tasks);
            }
        });
        steps.reverse();
        *PLAN.lock().unwrap() = Some(Arc::new(Plan {
            starts,
            words,
            steps,
            all_max_quality: self.reads.all_max_quality(),
        }));
    }

    #[cfg(not(feature = "skip"))]
    pub(super) fn fill_needed(&mut self, plan: &Plan) -> Result<(), SolverException> {
        assert_eq!(plan.starts.len(), self.graph.nodes().len());
        self.solved_templates = (0..plan.starts.len())
            .map(|_| SolvedTemplate {
                curves: Vec::new(),
                is_maximal: false,
            })
            .collect();
        let pool = self.context.allocator;
        let scale = self.context.scale;
        let create_worker_data = || (QualityCurveBuilder::new(&scale), pool.get());
        let mut own_data = create_worker_data();
        for tasks in &plan.steps {
            if self.context.interrupt_signal.is_set() {
                return Err(SolverException::Interrupted);
            }
            let solve = |(curve_builder, allocator): &mut (QualityCurveBuilder<u16>, _),
                         (id, indices): &Task|
             -> Result<Vec<QualityCurve<'alloc, u16>>, SolverException> {
                (indices.iter())
                    .map(|index| {
                        let cp = self.context.min_cp() + 2 * index;
                        Ok(self.solve_state(*id, cp, curve_builder)?.copy_to(allocator))
                    })
                    .collect()
            };
            // Rayon does not split fewer tasks because of `with_min_len`.
            let solved: Vec<_> = if tasks.len() < 32 {
                (tasks.iter())
                    .map(|task| solve(&mut own_data, task))
                    .collect::<Result<_, _>>()?
            } else {
                (tasks.par_iter().with_min_len(16))
                    .map_init(create_worker_data, solve)
                    .collect::<Result<_, _>>()?
            };
            for ((id, _), curves) in tasks.iter().zip(solved) {
                self.stats.states += curves.len();
                self.stats.values += (curves.iter())
                    .map(|curve| curve.num_values(&scale))
                    .sum::<usize>();
                self.solved_templates[*id].curves.extend(curves);
            }
        }
        Ok(())
    }
}
