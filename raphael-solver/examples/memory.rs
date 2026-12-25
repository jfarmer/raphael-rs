//! memory <seed> <seconds> <crafts>: the most live memory of each solve with both variants.
use rand::{Rng, SeedableRng, rngs::StdRng, seq::IndexedRandom};
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver, probe};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};

/// Counts the live bytes.
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
fn grow(bytes: usize) {
    PEAK.fetch_max(LIVE.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const LIMIT: Duration = Duration::from_secs(40);

/// cp, durability, progress, quality, base progress, base quality, level, charges, mask, adversarial, strict, backload
type Craft = [u16; 12];

fn random_craft(rng: &mut StdRng) -> Craft {
    let (bp, bq) = (rng.random_range(130..330), rng.random_range(130..330));
    let scale = |base: u16, x: f64| (f64::from(base) * x) as u16;
    [
        rng.random_range(200..750),
        *[20, 30, 35, 40, 60, 70, 80].choose(rng).unwrap(),
        scale(bp, rng.random_range(8.0..45.0)),
        scale(bq, rng.random_range(10.0..90.0)),
        bp,
        bq,
        *[90, 100, 100].choose(rng).unwrap(),
        *[0, 0, 1, 3].choose(rng).unwrap(),
        *[0, 0, 1, 3].choose(rng).unwrap(),
        rng.random_range(0..2),
        u16::from(rng.random_range(0..4) == 0),
        rng.random_range(0..2),
    ]
}

fn solve(c: Craft, variant: usize) -> (String, f64, [usize; 2], [usize; 3]) {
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
    probe::VARIANT.store(variant, Relaxed);
    probe::take();
    let flag = AtomicFlag::new();
    let (done, wait) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn({
        let flag = flag.clone();
        move || {
            if wait.recv_timeout(LIMIT) == Err(mpsc::RecvTimeoutError::Timeout) {
                flag.set();
            }
        }
    });
    PEAK.store(LIVE.load(Relaxed), Relaxed);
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
        probe::take(),
        [
            stats.expanded_labels,
            stats.bound_values,
            PEAK.load(Relaxed),
        ],
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut rng = StdRng::seed_from_u64(args[1].parse().unwrap());
    let end = Instant::now() + Duration::from_secs(args[2].parse().unwrap());
    let text = std::fs::read_to_string(&args[3]).unwrap();
    let parse = |line: &str| -> Craft {
        let values: Vec<u16> = line.split(',').map(|x| x.parse().unwrap()).collect();
        values.try_into().unwrap()
    };
    let mut listed: Vec<Craft> = text.lines().map(parse).collect();
    listed.reverse();
    for turn in 0.. {
        if Instant::now() >= end {
            break;
        }
        let craft = listed.pop();
        let in_list = craft.is_some();
        let craft = craft.unwrap_or_else(|| random_craft(&mut rng));
        let name = craft.map(|x| x.to_string()).join(",");
        // Repeat short solves, and change the order so that no variant always runs first.
        let mut repeats = 1;
        let mut done = 0;
        while done < repeats {
            for i in 0..2 {
                let variant = (turn + done + i) % 2;
                let (answer, seconds, tables, work) = solve(craft, variant);
                if seconds < 0.5 {
                    repeats = 1;
                }
                println!(
                    r#"{{"craft":"{name}","listed":{in_list},"variant":{variant},"answer":"{answer}","seconds":{seconds:.4},"tables":{tables:?},"work":{work:?}}}"#
                );
            }
            done += 1;
        }
    }
}
