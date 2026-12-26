//! Try full quality at successive fixed lengths, then resolve any remaining
//! query with Contour's all-length search.
mod algebra;
mod bound_table;
mod contour;
mod graph;
mod horizon;
mod label_list;
mod layer;
mod number;
mod query;
mod repair;
mod shared_action;
mod skyline;
mod state_block;
mod trace;

use crate::{AtomicFlag, SolverException, SolverSettings, utils::ScopedTimer};
use contour::ContourSolver;
use horizon::HorizonSolver;
use query::{Candidate, CheckedSettings, CraftSettings, ProgressReporter, Query, Score};
use raphael_sim::{Action, SimulationState};

#[derive(Debug, Default, Clone, Copy)]
pub struct Statistics {
    pub generated_labels: usize,
    pub expanded_labels: usize,
    pub bound_states: usize,
    pub bound_values: usize,
}

// Quality if the last touch that Poor could hit was Normal. In adversarial mode
// `state.quality` assumes the worst case. In normal mode both are equal.
fn best_quality(state: SimulationState) -> u32 {
    u32::from(state.quality) + u32::from(state.unreliable_quality)
}

type SolutionCallback<'a> = dyn Fn(&[Action]) + 'a;
type ProgressCallback<'a> = dyn Fn(usize) + 'a;

pub struct TropicalSolver<'a> {
    settings: SolverSettings,
    solution_callback: Box<SolutionCallback<'a>>,
    progress_callback: Box<ProgressCallback<'a>>,
    interrupt_signal: AtomicFlag,
    last_solve_runtime_stats: Statistics,
}

impl<'a> TropicalSolver<'a> {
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
            last_solve_runtime_stats: Statistics::default(),
        }
    }

    /// Search for a full-quality macro at successive fixed lengths. A completed
    /// length can settle the optimum, and the progress and quality bounds can
    /// exclude every finish. Resolve all other requests over all lengths.
    ///
    /// Requires job level 1..=100, positive base progress, base quality 1..=14316,
    /// positive progress and positive durability.
    ///
    /// The solution callback receives only the final macro after replay.
    ///
    /// # Errors
    ///
    /// - [SolverException::UnsupportedSettings] for unsupported settings.
    /// - [SolverException::NoSolution] if no macro meets the settings.
    /// - [SolverException::Interrupted] for cancellation.
    /// - [SolverException::SearchQueueCapacityExceeded] if the search expands more labels
    ///   than a `u32` can index, or goes past 21,842 steps.
    /// - [SolverException::OutOfMemory] if there is no memory left for the search.
    /// - [SolverException::InternalError] if the simulator rejects the macro that was found.
    pub fn solve(&mut self) -> Result<Vec<Action>, SolverException> {
        self.last_solve_runtime_stats = Statistics::default();
        let _total_time = ScopedTimer::new("Tropical / Total Time");
        let mut query = Query::new(
            self.settings,
            &self.interrupt_signal,
            ProgressReporter::new(&*self.progress_callback),
        )?;
        let stats = &mut self.last_solve_runtime_stats;
        let winner = match HorizonSolver::solve(&query, stats)? {
            horizon::HorizonResult::Solved(candidate) => candidate,
            horizon::HorizonResult::Handoff => {
                query.drop_bound_if_out_of_memory();
                ContourSolver::solve(&query, stats)?
            }
        };
        let actions = query.replay(winner)?;
        (self.solution_callback)(&actions);
        Ok(actions)
    }

    pub fn runtime_stats(&self) -> Statistics {
        self.last_solve_runtime_stats
    }
}

/// Print the bound of the initial state for each price of durability and each set of repairs. For
/// one experiment.
pub fn report_repair_plans(settings: SolverSettings) {
    let checked = CraftSettings::new(settings).unwrap();
    let stop = AtomicFlag::new();
    let planned = contour::PlannedBound::new(checked, &stop).unwrap();
    println!("today_table {}", planned.describe());
    let clock = std::time::Instant::now();
    let bound =
        contour::PooledQualityBound::build(planned, &stop, &mut Statistics::default()).unwrap();
    let root = SimulationState::new(&settings.simulator_settings);
    println!(
        "today {:?} {:.2}",
        bound.upper(root),
        clock.elapsed().as_secs_f64()
    );
    drop(bound);
    contour::report_root(checked, &stop);
}

/// Print how repetitive the tables of a craft are. For one experiment.
pub fn report_table_compression(settings: SolverSettings) {
    contour::report_compression(CraftSettings::new(settings).unwrap());
}

/// Compare the exact table with its compressed form. For one experiment.
pub fn check_table_compression(settings: SolverSettings) {
    contour::check_compression(CraftSettings::new(settings).unwrap());
}

/// Choose the tables of every later solve. For one experiment.
pub fn set_repair_plan_mode(
    main_cells: Option<usize>,
    compress: bool,
    when_due: bool,
    plan_cells: Option<usize>,
) {
    let mode = contour::Mode {
        main_cells,
        compress,
        when_due,
        plan_cells,
    };
    assert!(contour::MODE.set(mode).is_ok());
}

/// Solve and count the labels that the bound with repairs chosen first would remove. For one
/// experiment.
pub fn count_repair_plans(
    settings: SolverSettings,
    best: u16,
    priced: bool,
    cp_step: i32,
    percents: &[i32],
    cells: usize,
) {
    let checked = CraftSettings::new(settings).unwrap();
    contour::start_count(checked, best, priced, cp_step, percents, cells);
    let clock = std::time::Instant::now();
    let mut solver = TropicalSolver::new(
        settings,
        Box::new(|_| {}),
        Box::new(|_| {}),
        AtomicFlag::new(),
    );
    let actions = solver.solve().unwrap();
    println!(
        "count_solved {:.1} {:?}",
        clock.elapsed().as_secs_f64(),
        solver.runtime_stats()
    );
    contour::report_count(settings, &actions);
}

#[cfg(test)]
mod tests;
