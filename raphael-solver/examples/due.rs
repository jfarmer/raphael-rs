//! due <name> <file>: solves each craft of a file and prints the answer, time, work and peak memory.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(900);
const MEMORY: usize = 12 << 30;

struct Watch;
/// The log lines of the beam: width, labels, quality and whether the pass is a proof.
static PASSES: Mutex<Vec<String>> = Mutex::new(Vec::new());
impl log::Log for Watch {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        let text = record.args().to_string();
        if let Some(pass) = text.strip_prefix("beam ") {
            PASSES.lock().unwrap().push(pass.to_owned());
        }
    }
    fn flush(&self) {}
}

struct Count;
use raphael_solver::{LIVE, STEP_PEAK};
static PEAK: AtomicUsize = AtomicUsize::new(0);
fn grow(n: usize) {
    let live = LIVE.fetch_add(n, Relaxed) + n;
    if live > PEAK.load(Relaxed) {
        PEAK.fetch_max(live, Relaxed);
    }
    if live > STEP_PEAK.load(Relaxed) {
        STEP_PEAK.fetch_max(live, Relaxed);
    }
}
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        grow(n);
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
}
#[global_allocator]
static COUNT: Count = Count;

/// cp, durability, progress, quality, base progress, base quality, level, charges, mask, adversarial, strict, backload
type Craft = [u16; 12];

fn solve(c: Craft) -> (String, f64, [usize; 3]) {
    let mut allowed_actions = ActionMask::regular();
    let extra = [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ];
    for (bit, action) in extra {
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
        allowed_actions,
        adversarial: c[9] == 1,
        backload_progress: c[11] == 1,
        stellar_steady_hand_charges: c[7] as u8,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: c[10] == 0,
    };
    let flag = AtomicFlag::new();
    let (done, wait) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn({
        let flag = flag.clone();
        move || {
            let start = Instant::now();
            while wait.recv_timeout(Duration::from_millis(200))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                if start.elapsed() > LIMIT || LIVE.load(Relaxed) > MEMORY {
                    flag.set();
                    break;
                }
            }
        }
    });
    let timer = Instant::now();
    let mut solver = TropicalSolver::new(solver_settings, Box::new(|_| {}), Box::new(|_| {}), flag);
    let result = solver.solve();
    let seconds = timer.elapsed().as_secs_f64();
    drop(done);
    watchdog.join().unwrap();
    let answer = match result {
        Ok(actions) => {
            let state = SimulationState::from_macro(&settings, &actions).unwrap();
            let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
            format!(
                "{} {} {duration}",
                state.quality.min(settings.max_quality),
                actions.len()
            )
        }
        Err(error) => format!("{error:?}")
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    let stats = solver.runtime_stats();
    (
        answer,
        seconds,
        [
            stats.expanded_labels,
            0,
            stats.bound_values,
        ],
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    log::set_logger(&Watch).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    for name in std::fs::read_to_string(&args[2]).unwrap().lines() {
        let craft: Vec<u16> = name.split(',').map(|x| x.parse().unwrap()).collect();
        PASSES.lock().unwrap().clear();
        PEAK.store(LIVE.load(Relaxed), Relaxed);
        let (answer, seconds, work) = solve(craft.try_into().unwrap());
        let kib = PEAK.load(Relaxed) >> 10;
        println!(
            r#"{{"craft":"{name}","version":"{}","answer":"{answer}","seconds":{seconds:.4},"work":{work:?},"kib":{kib},"passes":"{}"}}"#,
            args[1],
            PASSES.lock().unwrap().join(";")
        );
        std::io::stdout().flush().unwrap();
    }
}
