use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU32, Ordering},
};

use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver as Solver};
use wasm_bindgen::prelude::*;
use web_time::Instant;

pub use wasm_bindgen_rayon::init_thread_pool;

#[wasm_bindgen]
extern "C" {
    type Error;
    #[wasm_bindgen(constructor)]
    fn new() -> Error;
    #[wasm_bindgen(method, getter)]
    fn stack(this: &Error) -> JsValue;
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn log(name: &str, size: f64, pages: f64, grows: bool, grows_by_one: bool, stack: &JsValue);
}

/// The allocator of the standard library. It logs the allocations that fail.
struct Logged;

#[global_allocator]
static ALLOCATOR: Logged = Logged;

static FAILED: AtomicU32 = AtomicU32::new(0);

fn check(pointer: *mut u8, size: usize) -> *mut u8 {
    // The log allocates a little too, so stop after some failures.
    if pointer.is_null() && FAILED.fetch_add(1, Ordering::Relaxed) < 20 {
        let pages = core::arch::wasm32::memory_size(0);
        let grows = |pages| core::arch::wasm32::memory_grow(0, pages) != usize::MAX;
        let by_one = grows(1);
        let by_size = grows(size.div_ceil(1 << 16) + 1);
        log(
            "ALLOCATION FAILED (bytes, pages, grows by it, grows by a page)",
            size as f64,
            pages as f64,
            by_size,
            by_one,
            &Error::new().stack(),
        );
    }
    pointer
}

unsafe impl GlobalAlloc for Logged {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        check(unsafe { System.alloc(layout) }, layout.size())
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        check(unsafe { System.alloc_zeroed(layout) }, layout.size())
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        check(unsafe { System.realloc(pointer, layout, size) }, size)
    }
}

static RESULT: Mutex<String> = Mutex::new(String::new());
static INTERRUPT: OnceLock<AtomicFlag> = OnceLock::new();

/// Starts a solve on the thread pool. `craft` is a value from the `craft` column of `crafts.csv`.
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
        adversarial: values[9] == 1,
        backload_progress: values[11] == 1,
        stellar_steady_hand_charges: values[7] as u8,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: values[10] == 0,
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
        let stats = format!("{:?}", solver.runtime_stats()).replace(' ', "");
        let answer = match result {
            Ok(actions) => {
                let state = SimulationState::from_macro(&settings, &actions).unwrap();
                assert!(state.progress >= settings.max_progress);
                let quality = state.quality.min(settings.max_quality);
                let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
                let names = format!("{actions:?}").replace(' ', "");
                format!("{quality},{},{duration},{names}", actions.len())
            }
            Err(error) => format!("{error:?}").replace(' ', ""),
        };
        *RESULT.lock().unwrap() = format!("{answer} {seconds} {stats}");
    });
}

/// The answer (quality, steps and macro duration) and the solve time in seconds, or an empty string.
#[wasm_bindgen]
pub fn result() -> String {
    RESULT.try_lock().map(|x| x.clone()).unwrap_or_default()
}

#[wasm_bindgen]
pub fn interrupt() {
    INTERRUPT.get_or_init(AtomicFlag::new).set();
}
