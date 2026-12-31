//! `<craft> <limit in seconds> <whole|top|range> [ranges]`: solves one craft and prints a line of JSON. `ranges` also logs
//! the demands that each number of steps needs.
//! A craft is "cp,durability,progress,quality,base progress,base quality,level,charges,actions,adversarial,full quality required,backload progress".
//! The bits of actions are 1 Heart and Soul, 2 Quick Innovation, 4 Trained Eye.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver, probe};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The system's allocator, and the most bytes that were allocated at the same time.
struct Counting;

fn grow(bytes: usize) {
    PEAK.fetch_max(LIVE.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        LIVE.fetch_sub(layout.size(), Relaxed);
        grow(size);
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let v: Vec<u16> = args[0].split(',').map(|x| x.parse().unwrap()).collect();
    assert_eq!(v.len(), 12);
    let limit = Duration::from_secs(args[1].parse().unwrap());
    let size = match args[2].as_str() {
        "whole" => probe::Size::Whole,
        "top" => probe::Size::Top,
        "range" => probe::Size::Range,
        other => panic!("{other}"),
    };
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
    let interrupt = AtomicFlag::new();
    let signal = interrupt.clone();
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        signal.set();
    });
    probe::start(size, args.get(3).is_some_and(|x| x == "ranges"));
    // The solve runs on the only worker, so that Callgrind counts the work of a table inside of `PriceTable::extend`.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    println!("{}", pool.install(|| solve(settings, solver_settings, interrupt)));
}

fn solve(settings: Settings, solver_settings: SolverSettings, interrupt: AtomicFlag) -> String {
    let timer = Instant::now();
    let mut solver = TropicalSolver::new(
        solver_settings,
        Box::new(|_| {}),
        Box::new(|_| {}),
        interrupt,
    );
    let result = solver.solve();
    let seconds = timer.elapsed().as_secs_f64();
    let peak = PEAK.load(Relaxed);
    let (answer, actions) = match result {
        Ok(actions) => {
            let state = SimulationState::from_macro(&settings, &actions).unwrap();
            assert!(state.progress >= settings.max_progress);
            let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
            let quality = state.quality.min(settings.max_quality);
            (
                format!("{quality},{},{duration}", actions.len()),
                format!("{actions:?}").replace(' ', ""),
            )
        }
        Err(error) => (format!("{error:?}"), String::new()),
    };
    let stats = solver.runtime_stats();
    format!(
        r#"{{"answer":{answer:?},"actions":{actions:?},"seconds":{seconds},"peak":{peak},"generated":{},"expanded":{},"cells":{},"log":{:?}}}"#,
        stats.generated_labels,
        stats.expanded_labels,
        stats.bound_values,
        probe::take_log(),
    )
}
