use std::sync::{Mutex, OnceLock};

use raphael_sim::{Action, ActionMask, Settings, SimulationState};
#[cfg(feature = "stock")]
use raphael_solver::MacroSolver as Solver;
#[cfg(not(feature = "stock"))]
use raphael_solver::TropicalSolver as Solver;
use raphael_solver::{AtomicFlag, SolverSettings};
use wasm_bindgen::prelude::*;
use web_time::Instant;

pub use wasm_bindgen_rayon::init_thread_pool;

static RESULT: Mutex<String> = Mutex::new(String::new());
static INTERRUPT: OnceLock<AtomicFlag> = OnceLock::new();

struct Log(Mutex<Vec<String>>);
static LOG: Log = Log(Mutex::new(Vec::new()));

impl log::Log for Log {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }
    fn flush(&self) {}
}

/// Starts a solve on the thread pool. `craft` is a value from `items.json`.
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
        adversarial: values[9] != 0,
        backload_progress: values[11] != 0,
        stellar_steady_hand_charges: values[7] as u8,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: values[10] == 0,
    };
    let interrupt = INTERRUPT.get_or_init(AtomicFlag::new).clone();
    RESULT.lock().unwrap().clear();
    LOG.0.lock().unwrap().clear();
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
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
        let answer = match result {
            Ok(actions) => {
                let state = SimulationState::from_macro(&settings, &actions).unwrap();
                assert!(state.progress >= settings.max_progress);
                let quality = state.quality.min(settings.max_quality);
                let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
                format!("{quality},{},{duration},{actions:?}", actions.len())
            }
            Err(error) => format!("{error:?}").replace(';', ","),
        };
        *RESULT.lock().unwrap() = format!(
            "{answer};{seconds};{:?};{:?}",
            solver.runtime_stats(),
            LOG.0.lock().unwrap()
        );
    });
}

/// The answer, solve time in seconds, runtime stats, and info logs (phase timers & handoff reason).
#[wasm_bindgen]
pub fn result() -> String {
    RESULT.try_lock().map(|x| x.clone()).unwrap_or_default()
}

#[wasm_bindgen]
pub fn interrupt() {
    INTERRUPT.get_or_init(AtomicFlag::new).set();
}
