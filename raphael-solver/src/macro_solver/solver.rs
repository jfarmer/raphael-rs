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
    /// Assume that every state can reach max Quality, and stop after this many processed nodes.
    #[cfg(any(feature = "reads", feature = "skip"))]
    ignore_quality_table: Option<usize>,
    #[cfg(feature = "reads")]
    num_batches: usize,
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
            #[cfg(any(feature = "reads", feature = "skip"))]
            ignore_quality_table: None,
            #[cfg(feature = "reads")]
            num_batches: 0,
        }
    }

    /// Prints which part of the quality table was needed. If the macro reaches max Quality,
    /// searches again without the quality table.
    #[cfg(feature = "reads")]
    fn count_reads(
        &mut self,
        quality_ub_solver: &QualityUbSolver,
        initial_state: SimulationState,
        initial_state_quality_ub: u16,
        solution: &Result<Solution, SolverException>,
    ) {
        let max_quality = self.settings.max_quality();
        let score = |solution: &Result<Solution, SolverException>| {
            solution.as_ref().map_or([0; 3], |solution| {
                let score = solution.score.0;
                [
                    solution.score.1.min(max_quality),
                    score.current_steps.into(),
                    score.current_duration.into(),
                ]
            })
        };
        let stats = self.last_solve_runtime_stats;
        let mut json = format!(
            "\"initial\":{initial_state_quality_ub},\"max\":{max_quality},\"answer\":{:?},\"batches\":{},{}",
            score(solution),
            self.num_batches,
            quality_ub_solver.count_reads()
        );
        if solution.is_ok() && score(solution)[0] == max_quality {
            let processed_nodes = stats.search_queue_stats.processed_nodes;
            self.ignore_quality_table = Some((processed_nodes * 20).clamp(200_000, 5_000_000));
            let mut step_lb_solver =
                StepLbSolver::new(self.settings, self.interrupt_signal.clone());
            let second = step_lb_solver.precompute().and_then(|()| {
                self.do_solve(quality_ub_solver, &mut step_lb_solver, initial_state)
            });
            self.ignore_quality_table = None;
            let second_stats = self.last_solve_runtime_stats;
            json += &format!(
                ",\"without_table\":{{\"finished\":{},\"answer\":{:?},\"nodes\":[{},{}],\"step_values\":[{},{}]}}",
                second.is_ok(),
                score(&second),
                second_stats.search_queue_stats.inserted_nodes,
                second_stats.search_queue_stats.processed_nodes,
                stats.step_lb_stats.values,
                second_stats.step_lb_stats.values,
            );
            self.last_solve_runtime_stats = stats;
        }
        // This can take ten times as long as the solve.
        if initial_state_quality_ub < max_quality && std::env::var("STEP_TABLE").is_ok() {
            let mut step_lb_solver =
                StepLbSolver::new(self.settings, self.interrupt_signal.clone());
            let timer = std::time::Instant::now();
            let steps = step_lb_solver
                .precompute()
                .map(|()| step_lb_solver.solve_step_lower_bound(initial_state, 1));
            let step_stats = step_lb_solver.runtime_stats();
            json += &format!(
                ",\"step_table\":[{},{},{},{}]",
                steps.and_then(|steps| steps).unwrap_or(0),
                step_stats.states,
                step_stats.values,
                timer.elapsed().as_millis()
            );
        }
        println!("READS {{{json}}}");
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
        #[cfg(feature = "phases")]
        crate::utils::end_of_phase("start");
        #[cfg(feature = "times")]
        crate::utils::note_time(true);
        #[cfg(feature = "skip")]
        if crate::quality_upper_bound_solver::needed::plan()
            .is_some_and(|plan| plan.all_max_quality)
        {
            let initial_state = SimulationState::new(&self.settings.simulator_settings);
            // No graph and no table.
            crate::utils::note_time(false);
            crate::utils::note_time(false);
            step_lb_solver.precompute()?;
            crate::utils::note_time(false);
            self.ignore_quality_table = Some(usize::MAX);
            let solution = self.do_solve(&quality_ub_solver, &mut step_lb_solver, initial_state);
            self.ignore_quality_table = None;
            crate::utils::note_time(false);
            return Ok(solution?.actions());
        }

        let initial_state = SimulationState::new(&self.settings.simulator_settings);

        let timer = ScopedTimer::new("Quality UB Solver");
        quality_ub_solver.precompute()?;
        drop(timer);
        #[cfg(feature = "phases")]
        crate::utils::end_of_phase("quality");
        #[cfg(feature = "times")]
        crate::utils::note_time(false);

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
        #[cfg(feature = "phases")]
        crate::utils::end_of_phase("steps");
        #[cfg(feature = "times")]
        crate::utils::note_time(false);

        let timer = ScopedTimer::new("Search");
        let solution = self.do_solve(&quality_ub_solver, &mut step_lb_solver, initial_state);
        #[cfg(feature = "reads")]
        self.count_reads(
            &quality_ub_solver,
            initial_state,
            initial_state_quality_ub,
            &solution,
        );
        #[cfg(feature = "times")]
        crate::utils::note_time(false);
        #[cfg(feature = "needed")]
        quality_ub_solver.record_plan();
        let actions = solution?.actions();
        drop(timer);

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
                step_lb_solver.extend_precompute(budget)?;
            }

            #[cfg(feature = "reads")]
            {
                self.num_batches += 1;
            }
            #[cfg(feature = "reads")]
            if (self.ignore_quality_table)
                .is_some_and(|limit| search_queue.runtime_stats().processed_nodes > limit)
            {
                self.last_solve_runtime_stats = MacroSolverStats {
                    search_queue_stats: search_queue.runtime_stats(),
                    quality_ub_stats: quality_ub_solver.runtime_stats(),
                    step_lb_stats: step_lb_solver.runtime_stats(),
                };
                return Err(SolverException::Interrupted);
            }

            let create_worker_data = || WorkerData {
                settings: &self.settings,
                quality_ub_solver,
                step_lb_solver,
                search_queue: &search_queue,
                min_accepted_score,
                candidate_states: Vec::new(),
                best_intermediate_solution: None,
                #[cfg(any(feature = "reads", feature = "skip"))]
                ignore_quality_table: self.ignore_quality_table.is_some(),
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
    #[cfg(any(feature = "reads", feature = "skip"))]
    ignore_quality_table: bool,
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
                    #[cfg(any(feature = "reads", feature = "skip"))]
                    let answer = if self.ignore_quality_table {
                        Some(self.settings.max_quality())
                    } else {
                        self.quality_ub_solver.quality_upper_bound(state)?
                    };
                    #[cfg(not(any(feature = "reads", feature = "skip")))]
                    let answer = self.quality_ub_solver.quality_upper_bound(state)?;
                    let Some(quality_upper_bound) = answer else {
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
                        false => score.current_steps + action.steps(),
                    };

                    let child_score = SearchScore {
                        quality_upper_bound,
                        steps_lower_bound,
                        duration_lower_bound: score.current_duration + action.duration() + 3,
                        current_steps: score.current_steps + action.steps(),
                        current_duration: score.current_duration + action.duration(),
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
