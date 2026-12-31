//! compare crafts <job> <jobs> <file>: solves its share of the crafts in the file with stock and with this branch.
//! compare stress <job> <count>: the same with random settings, whose max Quality is close to the best that is possible.
//! Prints one line of JSON for each craft.
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use rand::{Rng, SeedableRng, rngs::SmallRng};

/// cp, durability, progress, quality, base progress, base quality, level, charges, actions, adversarial, full
/// Quality required, backload progress.
type Craft = [u16; 12];

struct Outcome {
    /// Quality, steps, duration, or the error.
    score: String,
    quality: u16,
    actions: String,
    seconds: f64,
    stats: String,
}

macro_rules! solver {
    ($name:ident, $sim:ident, $solver:ident) => {
        fn $name(craft: Craft) -> Outcome {
            use $sim::{Action, ActionMask, Settings, SimulationState};
            let mut allowed_actions = ActionMask::regular();
            for (bit, action) in [
                (1, Action::HeartAndSoul),
                (2, Action::QuickInnovation),
                (4, Action::TrainedEye),
            ] {
                if craft[8] & bit != 0 {
                    allowed_actions = allowed_actions.add(action);
                }
            }
            let settings = Settings {
                max_cp: craft[0],
                max_durability: craft[1],
                max_progress: craft[2],
                max_quality: craft[3],
                base_progress: craft[4],
                base_quality: craft[5],
                job_level: craft[6] as u8,
                allowed_actions,
                adversarial: craft[9] != 0,
                backload_progress: craft[11] != 0,
                stellar_steady_hand_charges: craft[7] as u8,
            };
            let mut solver = $solver::MacroSolver::new(
                $solver::SolverSettings {
                    simulator_settings: settings,
                    allow_non_max_quality_solutions: craft[10] == 0,
                },
                Box::new(|_| {}),
                Box::new(|_| {}),
                $solver::AtomicFlag::new(),
            );
            let timer = std::time::Instant::now();
            let result = solver.solve();
            let seconds = timer.elapsed().as_secs_f64();
            let stats = format!("{:?}", solver.runtime_stats());
            let (score, quality, actions) = match result {
                Ok(actions) => {
                    let state = SimulationState::from_macro(&settings, &actions).unwrap();
                    assert!(state.progress >= settings.max_progress);
                    let quality = state.quality.min(settings.max_quality);
                    let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
                    (
                        format!("{quality},{},{duration},{}", actions.len(), state.quality),
                        quality,
                        format!("{actions:?}"),
                    )
                }
                Err(error) => (format!("{error:?}").replace(['\n', '"'], " "), 0, String::new()),
            };
            Outcome {
                score,
                quality,
                actions,
                seconds,
                stats,
            }
        }
    };
}
solver!(solve_stock, stock_sim, stock_solver);
solver!(solve_new, new_sim, new_solver);

/// Counts how often the search starts over with the table.
struct Restarts(AtomicUsize);
static RESTARTS: Restarts = Restarts(AtomicUsize::new(0));
impl log::Log for Restarts {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        if record
            .args()
            .to_string()
            .starts_with("Restarting the search")
        {
            self.0.fetch_add(1, Relaxed);
        }
    }
    fn flush(&self) {}
}

fn compare(craft: Craft) -> Outcome {
    let stock = solve_stock(craft);
    RESTARTS.0.store(0, Relaxed);
    let new = solve_new(craft);
    let text = craft.map(|x| x.to_string()).join(",");
    let numbers = |x: &Outcome| {
        let numbers: Vec<_> = (x.stats.split(|c: char| !c.is_ascii_digit()))
            .filter(|x| !x.is_empty())
            .collect();
        format!("[{}]", numbers.join(","))
    };
    let same_actions = stock.actions == new.actions;
    let actions = match same_actions {
        true => String::new(),
        false => format!(r#","actions":["{}","{}"]"#, stock.actions, new.actions),
    };
    println!(
        r#"{{"craft":"{text}","scores":["{}","{}"],"same_actions":{same_actions},"restarts":{},"seconds":[{},{}],"stats":[{},{}]{actions}}}"#,
        stock.score,
        new.score,
        RESTARTS.0.load(Relaxed),
        stock.seconds,
        new.seconds,
        numbers(&stock),
        numbers(&new)
    );
    stock
}

fn main() {
    log::set_logger(&RESTARTS).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
    let args: Vec<String> = std::env::args().collect();
    let job: usize = args[2].parse().unwrap();
    let count: usize = args[3].parse().unwrap();
    if args[1] == "crafts" {
        let file = std::fs::read_to_string(&args[4]).unwrap();
        for line in file.lines().skip(job).step_by(count) {
            let craft = line.split_whitespace().last().unwrap();
            let craft: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
            compare(craft.try_into().unwrap());
        }
        return;
    }
    let mut rng = SmallRng::seed_from_u64(job as u64);
    for _ in 0..count {
        let mut craft: Craft = [
            rng.random_range(30..=450),
            5 * rng.random_range(1..=16),
            rng.random_range(100..=4000),
            u16::MAX,
            rng.random_range(80..=400),
            rng.random_range(80..=400),
            [15, 40, 60, 71, 80, 90, 100, 100, 100][rng.random_range(0..9)],
            rng.random_range(0..=6u16).saturating_sub(3),
            rng.random_range(0..4),
            rng.random_range(0..2),
            0,
            rng.random_range(0..2),
        ];
        let best = compare(craft).quality;
        // At, slightly above and well below the best possible Quality.
        for per_mille in [1000, 1002, 1010, 1040, 990, 800, 400] {
            craft[3] = (u32::from(best) * per_mille / 1000).clamp(1, 65535) as u16;
            craft[10] = rng.random_range(0..2);
            compare(craft);
        }
    }
}
