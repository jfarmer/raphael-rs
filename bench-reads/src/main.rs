//! Copy of sessions/2026-12-30-stock-419/bench/src/main.rs, for the features `reads` and `phases`.
//! `<craft> <limit in seconds>`: solves one craft with the solver of this build and prints the answer, the time and the statistics.
//! A craft is "cp,durability,progress,quality,base progress,base quality,level,charges,actions,adversarial,full quality required,backload progress".
//! The bits of actions are 1 Heart and Soul, 2 Quick Innovation, 4 Trained Eye.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
#[cfg(feature = "stock")]
use raphael_solver::MacroSolver as Solver;
#[cfg(feature = "tropical")]
use raphael_solver::TropicalSolver as Solver;
use raphael_solver::{AtomicFlag, SolverSettings};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let v: Vec<u16> = args[0].split(',').map(|x| x.parse().unwrap()).collect();
    assert_eq!(v.len(), 12);
    let limit = Duration::from_secs(args[1].parse().unwrap());
    let mut allowed_actions = ActionMask::regular();
    for (bit, action) in [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ] {
        if v[8] & bit != 0 {
            allowed_actions = allowed_actions.add(action);
        }
    }
    let settings = Settings {
        max_cp: v[0],
        max_durability: v[1],
        max_progress: v[2],
        max_quality: v[3],
        base_progress: v[4],
        base_quality: v[5],
        job_level: v[6] as u8,
        stellar_steady_hand_charges: v[7] as u8,
        allowed_actions,
        adversarial: v[9] == 1,
        backload_progress: v[11] == 1,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: v[10] == 0,
    };
    // A craft under 100 ms is solved again in the same process, when the thread pool is already running.
    for _ in 0..2 {
        let interrupt = AtomicFlag::new();
        let signal = interrupt.clone();
        std::thread::spawn(move || {
            std::thread::sleep(limit);
            signal.set();
        });
        let timer = Instant::now();
        let mut solver = Solver::new(solver_settings, Box::new(|_| {}), Box::new(|_| {}), interrupt);
        let result = solver.solve();
        let elapsed = timer.elapsed();
        let answer = match result {
            Ok(actions) => {
                let state = SimulationState::from_macro(&settings, &actions).unwrap();
                assert!(state.progress >= settings.max_progress);
                let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
                format!("{},{},{duration}", state.quality.min(settings.max_quality), actions.len())
            }
            Err(error) => format!("{error:?}").replace(' ', ""),
        };
        println!(
            "RESULT {answer} {:.6} threads {} {:?}",
            elapsed.as_secs_f64(),
            rayon::current_num_threads(),
            solver.runtime_stats()
        );
        if cfg!(any(feature = "reads", feature = "phases")) || elapsed > Duration::from_millis(100) {
            break;
        }
    }
}
