use std::sync::{Mutex, OnceLock};

use raphael_sim::{Action, ActionMask, Settings, SimulationState};
#[cfg(feature = "stock")]
use raphael_solver::MacroSolver as Solver;
#[cfg(feature = "tropical")]
use raphael_solver::TropicalSolver as Solver;
use raphael_solver::{AtomicFlag, SolverSettings};
use wasm_bindgen::prelude::*;
use web_time::Instant;

pub use wasm_bindgen_rayon::init_thread_pool;

static RESULT: Mutex<String> = Mutex::new(String::new());
static INTERRUPT: OnceLock<AtomicFlag> = OnceLock::new();

/// Starts a solve on the thread pool. `craft` is a value from the `craft` column of `crafts.csv`.
/// An optional tenth number is 1 for adversarial mode, an optional eleventh is 1 to backload progress,
/// and an optional twelfth is 1 to refuse solutions below the target quality.
#[wasm_bindgen]
pub fn start(craft: &str) {
    let values: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
    let mut allowed_actions = ActionMask::regular();
    for (bit, action) in [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ] {
        if values[8] & bit != 0 {
            allowed_actions = allowed_actions.add(action);
        }
    }
    let settings = Settings {
        max_cp: values[0],
        max_durability: values[1],
        max_progress: values[2],
        max_quality: values[3],
        base_progress: values[4],
        base_quality: values[5],
        job_level: values[6] as u8,
        allowed_actions,
        adversarial: values.get(9) == Some(&1),
        backload_progress: values.get(10) == Some(&1),
        stellar_steady_hand_charges: values[7] as u8,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: values.get(11) != Some(&1),
    };
    let interrupt = INTERRUPT.get_or_init(AtomicFlag::new).clone();
    RESULT.lock().unwrap().clear();
    rayon::spawn(move || {
        let timer = Instant::now();
        let mut solver = Solver::new(
            solver_settings,
            Box::new(|_| {}),
            Box::new(|_| {}),
            interrupt,
        );
        let result = solver.solve();
        let seconds = timer.elapsed().as_secs_f64();
        #[cfg(feature = "tropical")]
        let labels = solver.runtime_stats().expanded_labels;
        #[cfg(feature = "stock")]
        let labels = 0;
        let answer = match result {
            Ok(actions) => {
                let state = SimulationState::from_macro(&settings, &actions).unwrap();
                assert!(state.progress >= settings.max_progress);
                let quality = state.quality.min(settings.max_quality);
                let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
                format!("{quality},{},{duration}", actions.len())
            }
            Err(error) => format!("{error:?}").replace(' ', ""),
        };
        *RESULT.lock().unwrap() = format!("{answer} {seconds} {labels}");
    });
}

/// The answer (quality, steps and macro duration), the solve time in seconds and the number of labels
/// that Tropical expanded, or an empty string.
#[wasm_bindgen]
pub fn result() -> String {
    RESULT.try_lock().map(|x| x.clone()).unwrap_or_default()
}

/// Writes to every page of a new allocation and frees it, so that later solves reuse the memory.
#[wasm_bindgen]
pub fn touch(bytes: usize) {
    let mut memory = Vec::<u8>::with_capacity(bytes);
    for page in memory.spare_capacity_mut().chunks_mut(4096) {
        page[0].write(1);
    }
    std::hint::black_box(&mut memory);
}

#[wasm_bindgen]
pub fn interrupt() {
    INTERRUPT.get_or_init(AtomicFlag::new).set();
}
