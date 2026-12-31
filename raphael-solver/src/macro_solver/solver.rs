use bump_scope::BumpPool;
use raphael_sim::*;
use rayon::prelude::*;

use super::search_queue::{SearchQueueStats, SearchScore};
use crate::actions::{ActionCombo, FULL_SEARCH_ACTIONS, use_action_combo};
use crate::macro_solver::search_queue::{Batch, Candidate, SearchQueue};
use crate::quality_upper_bound_solver::QualityUbSolverStats;
use crate::step_lower_bound_solver::StepLbSolverStats;
use crate::utils::AtomicFlag;
use crate::utils::ScopedTimer;
use crate::{QualityUbSolver, SolverException, SolverSettings, StepLbSolver};

use std::vec::Vec;

/// The parts of the experiment that are switched on, from the environment variable `BOUND`.
struct Bound {
    duration: bool,
    steps: bool,
    drop_ties: bool,
}

static BOUND: std::sync::LazyLock<Bound> = std::sync::LazyLock::new(|| {
    let parts = std::env::var("BOUND").unwrap_or_default();
    Bound {
        duration: parts.contains("duration"),
        steps: parts.contains("steps"),
        drop_ties: parts.contains("ties"),
    }
});

#[derive(Clone)]
struct Solution {
    score: (SearchScore, u16),
    solver_actions: Vec<ActionCombo>,
}

impl Solution {
    fn actions(&self) -> Vec<Action> {
        let mut actions = Vec::new();
        for solver_action in &self.solver_actions {
            actions.extend_from_slice(solver_action.actions());
        }
        actions
    }
}

/// Chunks per thread for the main search loop node expansion and filtering.
/// A lower number reduces the number of workers but deteriorates load balancing.
const CHUNKS_PER_THREAD: usize = 16;

type SolutionCallback<'a> = dyn Fn(&[Action]) + 'a;
type ProgressCallback<'a> = dyn Fn(usize) + 'a;

#[derive(Debug, Default, Clone, Copy)]
pub struct MacroSolverStats {
    pub search_queue_stats: SearchQueueStats,
    pub quality_ub_stats: QualityUbSolverStats,
    pub step_lb_stats: StepLbSolverStats,
}

pub struct MacroSolver<'a> {
    settings: SolverSettings,
    solution_callback: Box<SolutionCallback<'a>>,
    progress_callback: Box<ProgressCallback<'a>>,
    interrupt_signal: AtomicFlag,
    last_solve_runtime_stats: MacroSolverStats,
}

impl<'a> MacroSolver<'a> {
    pub fn new(
        settings: SolverSettings,
        solution_callback: Box<SolutionCallback<'a>>,
        progress_callback: Box<ProgressCallback<'a>>,
        interrupt_signal: AtomicFlag,
    ) -> Self {
        Self {
            settings,
            solution_callback,
            progress_callback,
            interrupt_signal,
            last_solve_runtime_stats: MacroSolverStats::default(),
        }
    }

    pub fn solve(&mut self) -> Result<Vec<Action>, SolverException> {
        log::debug!(
            "rayon::current_num_threads() = {}",
            rayon::current_num_threads()
        );

        self.last_solve_runtime_stats = MacroSolverStats::default();
        let allocator = BumpPool::default();
        let mut quality_ub_solver =
            QualityUbSolver::new(self.settings, self.interrupt_signal.clone(), &allocator);
        let mut step_lb_solver = StepLbSolver::new(self.settings, self.interrupt_signal.clone());

        let _total_time = ScopedTimer::new("Total Time");

        let initial_state = SimulationState::new(&self.settings.simulator_settings);

        let clock = std::time::Instant::now();
        let timer = ScopedTimer::new("Quality UB Solver");
        quality_ub_solver.precompute()?;
        drop(timer);

        // The StepLbSolver is only queried when a state has the potential to reach max_quality.
        // If the quality upper-bound of the initial state is less than max_quality, then no
        // subsequent state can reach max_quality, which in turn means the StepLbSolver is not needed.
        let initial_state_quality_ub = quality_ub_solver.quality_upper_bound(initial_state)?;
        let Some(initial_state_quality_ub) = initial_state_quality_ub else {
            self.last_solve_runtime_stats.quality_ub_stats = quality_ub_solver.runtime_stats();
            return Err(SolverException::NoSolution);
        };
        if initial_state_quality_ub >= self.settings.max_quality() {
            let _timer = ScopedTimer::new("Step LB Solver");
            step_lb_solver.precompute()?;
        }

        let tables = clock.elapsed().as_secs_f64();
        let timer = ScopedTimer::new("Search");
        let actions = self
            .do_solve(&quality_ub_solver, &mut step_lb_solver, initial_state)?
            .actions();
        drop(timer);
        println!("PHASES {tables:.6} {:.6}", clock.elapsed().as_secs_f64());

        log::debug!("{:?}", self.runtime_stats());

        Ok(actions)
    }

    fn do_solve(
        &mut self,
        quality_ub_solver: &QualityUbSolver,
        step_lb_solver: &mut StepLbSolver,
        state: SimulationState,
    ) -> Result<Solution, SolverException> {
        let mut search_queue = SearchQueue::new(self.settings, state);
        let mut solution: Option<Solution> = None;
        let mut min_accepted_score = SearchScore::MIN;
        let mut extend_seconds = 0.0;

        while let Some(Batch {
            max_score: score,
            nodes: batch,
        }) = search_queue.pop_batch()?
            && score >= min_accepted_score
        {
            if self.interrupt_signal.is_set() {
                return Err(SolverException::Interrupted);
            }

            if score.quality_upper_bound >= self.settings.max_quality()
                && score.steps_lower_bound != u8::MAX
            {
                let budget = score.steps_lower_bound.saturating_add(1);
                let clock = std::time::Instant::now();
                step_lb_solver.extend_precompute(budget)?;
                extend_seconds += clock.elapsed().as_secs_f64();
            }

            let create_worker_data = || WorkerData {
                settings: &self.settings,
                quality_ub_solver,
                step_lb_solver,
                search_queue: &search_queue,
                min_accepted_score,
                candidate_states: Vec::new(),
                best_intermediate_solution: None,
            };

            let num_chunks = CHUNKS_PER_THREAD * rayon::current_num_threads();
            let chunk_len = std::cmp::max(1, batch.len().div_ceil(num_chunks));
            let worker_results = batch
                .par_chunks(chunk_len)
                .map(|chunk| {
                    let mut worker_data = create_worker_data();
                    for &(state, score, backtrack_id) in chunk {
                        worker_data.process_state(state, score, backtrack_id)?;
                    }
                    Ok(worker_data.finalize())
                })
                .collect::<Result<Vec<_>, SolverException>>()?;

            // Update the current best intermediate solution.
            for worker_data in &worker_results {
                if let Some(worker_solution) = worker_data.best_intermediate_solution.as_ref()
                    && Some(worker_solution.score) > solution.as_ref().map(|s| s.score)
                {
                    solution = Some(worker_solution.clone());
                    (self.solution_callback)(&solution.as_ref().unwrap().actions());
                }
            }

            min_accepted_score = worker_results
                .iter()
                .map(|result| result.min_accepted_score)
                .max()
                .unwrap_or(min_accepted_score);
            search_queue.drop_nodes_below_score(min_accepted_score);

            // Add all eligible candidate states to the search queue.
            let candidate_lists: Vec<&[Candidate]> = worker_results
                .iter()
                .map(|worker_data| {
                    let candidates = &worker_data.candidate_states;
                    let first_eligible = candidates
                        .partition_point(|candidate| candidate.score < min_accepted_score);
                    &candidates[first_eligible..]
                })
                .collect();
            search_queue.push_sorted(&candidate_lists);

            (self.progress_callback)(search_queue.runtime_stats().processed_nodes);
        }

        if let Some(solution) = &solution {
            println!("COUNTS {}", search_queue.report(solution.score.0));
            println!("EXTEND {extend_seconds:.6}");
        }

        self.last_solve_runtime_stats = MacroSolverStats {
            search_queue_stats: search_queue.runtime_stats(),
            quality_ub_stats: quality_ub_solver.runtime_stats(),
            step_lb_stats: step_lb_solver.runtime_stats(),
        };

        if let Some(solution) = &solution
            && solution.score.0.quality_upper_bound < self.settings.max_quality()
            && !self.settings.allow_non_max_quality_solutions
        {
            return Err(SolverException::NoSolution);
        }

        solution.ok_or(SolverException::NoSolution)
    }

    pub fn runtime_stats(&self) -> MacroSolverStats {
        self.last_solve_runtime_stats
    }
}

struct WorkerResult {
    min_accepted_score: SearchScore,
    candidate_states: Vec<Candidate>,
    best_intermediate_solution: Option<Solution>,
}

struct WorkerData<'main, 'alloc> {
    settings: &'main SolverSettings,
    quality_ub_solver: &'main QualityUbSolver<'alloc>,
    step_lb_solver: &'main StepLbSolver,
    search_queue: &'main SearchQueue,
    min_accepted_score: SearchScore,
    candidate_states: Vec<Candidate>,
    best_intermediate_solution: Option<Solution>,
}

impl<'main, 'alloc> WorkerData<'main, 'alloc> {
    fn finalize(mut self) -> WorkerResult {
        self.candidate_states
            .sort_by_key(|candidate| candidate.score);
        WorkerResult {
            min_accepted_score: self.min_accepted_score,
            candidate_states: self.candidate_states,
            best_intermediate_solution: self.best_intermediate_solution,
        }
    }

    fn update_min_score(&mut self, score: SearchScore) {
        let score = if BOUND.drop_ties {
            SearchScore {
                current_steps: 0,
                current_duration: 0,
                ..score
            }
        } else {
            score
        };
        self.min_accepted_score = std::cmp::max(self.min_accepted_score, score);
    }

    fn add_candidate_state(
        &mut self,
        state: SimulationState,
        score: SearchScore,
        action: ActionCombo,
        parent_id: usize,
    ) -> Result<(), SolverException> {
        if state.progress >= self.settings.max_progress() {
            if self
                .best_intermediate_solution
                .as_ref()
                .is_none_or(|solution| solution.score < (score, state.quality))
            {
                let mut actions = self.search_queue.get_actions_from_node_idx(parent_id);
                actions.push(action);
                self.best_intermediate_solution = Some(Solution {
                    score: (score, state.quality),
                    solver_actions: actions.into_vec(),
                });
            }
        } else if score >= self.min_accepted_score {
            self.candidate_states
                .push(Candidate::try_new(score, action, parent_id)?);
        }
        Ok(())
    }

    fn process_state(
        &mut self,
        state: SimulationState,
        score: SearchScore,
        backtrack_id: usize,
    ) -> Result<(), SolverException> {
        for action in FULL_SEARCH_ACTIONS {
            if let Ok(state) = use_action_combo(self.settings, state, action) {
                if !state.is_final(&self.settings.simulator_settings) {
                    let Some(quality_upper_bound) =
                        self.quality_ub_solver.quality_upper_bound(state)?
                    else {
                        continue;
                    };
                    let quality_upper_bound =
                        std::cmp::min(score.quality_upper_bound, quality_upper_bound);

                    if !self.settings.allow_non_max_quality_solutions
                        && quality_upper_bound < self.settings.max_quality()
                    {
                        continue;
                    }

                    let step_lb_hint = score
                        .steps_lower_bound
                        .saturating_sub(score.current_steps + action.steps());
                    let steps_lower_bound = match quality_upper_bound >= self.settings.max_quality()
                    {
                        true => self
                            .step_lb_solver
                            .step_lower_bound(state, step_lb_hint)?
                            .saturating_add(score.current_steps + action.steps()),
                        false => score.current_steps + action.steps() + u8::from(BOUND.steps),
                    };
                    let current_duration = score.current_duration + action.duration();
                    let duration_lower_bound = if BOUND.duration {
                        // Each step takes at least 2 seconds, and the last one takes 3.
                        let steps = steps_lower_bound - (score.current_steps + action.steps());
                        current_duration
                            .saturating_add(steps.max(1).saturating_mul(2).saturating_add(1))
                    } else {
                        current_duration + 3
                    };

                    let child_score = SearchScore {
                        quality_upper_bound,
                        steps_lower_bound,
                        duration_lower_bound,
                        current_steps: score.current_steps + action.steps(),
                        current_duration,
                    };
                    self.add_candidate_state(state, child_score, action, backtrack_id)?;
                } else if state.progress >= self.settings.max_progress() {
                    let solution_score = SearchScore {
                        quality_upper_bound: std::cmp::min(
                            state.quality,
                            self.settings.max_quality(),
                        ),
                        steps_lower_bound: score.current_steps + action.steps(),
                        duration_lower_bound: score.current_duration + action.duration(),
                        current_steps: score.current_steps + action.steps(),
                        current_duration: score.current_duration + action.duration(),
                    };
                    self.update_min_score(solution_score);
                    self.add_candidate_state(state, solution_score, action, backtrack_id)?;
                }
            }
        }
        Ok(())
    }
}
