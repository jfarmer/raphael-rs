use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, MacroSolver, SolverSettings};
use web_time::Instant;

#[allow(dead_code)]
#[path = "../../raphael-gui/src/thread_pool.rs"]
mod thread_pool;

pub async fn initialize() {
    thread_pool::ensure_initialized(None).await;
    assert!(thread_pool::is_initialized());
}

pub fn solve(craft: &str, stop: AtomicFlag) -> String {
    let c: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
    assert_eq!(c.len(), 12);
    let mut allowed_actions = ActionMask::regular();
    for (bit, action) in [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ] {
        if c[8] & bit != 0 {
            allowed_actions = allowed_actions.add(action);
        }
    }
    let settings = Settings {
        max_cp: c[0],
        max_durability: c[1],
        max_progress: c[2],
        max_quality: c[3],
        base_progress: c[4],
        base_quality: c[5],
        job_level: c[6] as u8,
        stellar_steady_hand_charges: c[7] as u8,
        allowed_actions,
        adversarial: c[9] != 0,
        backload_progress: c[11] != 0,
    };
    let spec = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: c[10] == 0,
    };
    let workers = rayon::current_num_threads();
    let start = Instant::now();
    let mut solver = MacroSolver::new(spec, Box::new(|_| {}), Box::new(|_| {}), stop);
    let result = std::hint::black_box(solver.solve());
    let ns = start.elapsed().as_nanos();
    let stats = solver.runtime_stats();
    let answer = match result {
        Ok(actions) => {
            let state = SimulationState::from_macro(&settings, &actions).unwrap();
            assert!(state.progress >= settings.max_progress);
            let quality = state.quality.min(settings.max_quality);
            let duration: u32 = actions.iter().map(|a| u32::from(a.time_cost())).sum();
            format!(
                "{quality},{},{duration},{},{},{actions:?}",
                actions.len(),
                state.quality,
                state.progress
            )
        }
        Err(error) => format!("{error:?}"),
    };
    format!(
        "{ns} {workers} {} {} {} {}",
        stats.search_queue_stats.inserted_nodes,
        stats.search_queue_stats.processed_nodes,
        stats.quality_ub_stats.values + stats.step_lb_stats.values,
        answer.replace(' ', "")
    )
}

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use wasm_bindgen::prelude::*;

    static RESULT: Mutex<Option<String>> = Mutex::new(None);
    static STOP: OnceLock<AtomicFlag> = OnceLock::new();

    #[wasm_bindgen]
    pub async fn ready() {
        initialize().await;
    }

    #[wasm_bindgen]
    pub fn start(craft: String) {
        let stop = STOP.get_or_init(AtomicFlag::new).clone();
        rayon::spawn(move || {
            let value = solve(&craft, stop);
            *RESULT.lock().unwrap() = Some(value);
        });
    }

    #[wasm_bindgen]
    pub fn result() -> Option<String> {
        RESULT.try_lock().ok()?.take()
    }

    #[wasm_bindgen]
    pub fn interrupt() {
        STOP.get_or_init(AtomicFlag::new).set();
    }
}
