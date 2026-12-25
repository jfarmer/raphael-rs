//! gap <seed> <seconds> [crafts]: finds crafts where the lower estimate of the bound exceeds the
//! upper one, and solves only those with and without the change. Prints one line per such craft.
use rand::{Rng, SeedableRng, rngs::StdRng, seq::IndexedRandom};
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver, probe};
use std::{
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(20);

/// cp, durability, progress, quality, base progress, base quality, level, charges, mask, adversarial, strict
type Craft = [u16; 11];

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
        // One craft in ten is in normal mode, where the gap should never be negative.
        u16::from(rng.random_range(0..10) > 0),
        u16::from(rng.random_range(0..4) == 0),
    ]
}

struct Run {
    answer: String,
    seconds: f64,
    labels: usize,
    values: usize,
    counts: [usize; 6],
}

fn solve(c: Craft, stop_on_negative: bool) -> Run {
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
        backload_progress: false,
        stellar_steady_hand_charges: c[7] as u8,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: c[10] == 0,
    };
    probe::STOP.store(stop_on_negative, Relaxed);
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
    let timer = Instant::now();
    let mut solver = TropicalSolver::new(solver_settings, Box::new(|_| {}), Box::new(|_| {}), flag);
    let result = solver.solve();
    let seconds = timer.elapsed().as_secs_f64();
    drop(done);
    watchdog.join().unwrap();
    let stats = solver.runtime_stats();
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
    Run {
        answer,
        seconds,
        labels: stats.expanded_labels,
        values: stats.bound_values,
        counts: probe::take(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut rng = StdRng::seed_from_u64(args[1].parse().unwrap());
    let end = Instant::now() + Duration::from_secs(args[2].parse().unwrap());
    let mut listed: Vec<Craft> = args.get(3).map_or_else(Vec::new, |path| {
        let text = std::fs::read_to_string(path).unwrap();
        let parse = |line: &str| {
            let mut craft = [0; 11];
            for (to, x) in craft.iter_mut().zip(line.split(',')) {
                *to = x.parse().unwrap();
            }
            craft
        };
        text.lines().map(parse).collect()
    });
    listed.reverse();
    // Crafts by mode: tried, unfinished, with a negative gap.
    let mut totals = [[0; 3]; 2];
    let (mut from_list, mut from_list_negative) = (0, 0);
    while Instant::now() < end {
        let craft = listed.pop();
        let in_list = craft.is_some();
        let craft = craft.unwrap_or_else(|| random_craft(&mut rng));
        let first = solve(craft, true);
        let total = &mut totals[usize::from(craft[9])];
        total[0] += 1;
        total[1] += usize::from(first.answer == "Interrupted");
        let negative = first.counts[0] > 0;
        total[2] += usize::from(negative);
        from_list += usize::from(in_list);
        from_list_negative += usize::from(in_list && negative);
        if !negative {
            continue;
        }
        let name = craft.map(|x| x.to_string()).join(",");
        let mut runs = [vec![first], vec![solve(craft, false)]];
        if runs.iter().all(|r| r[0].answer != "Interrupted") {
            for i in 0..4 {
                // The order is new, old, old, new.
                let old = i == 1 || i == 2;
                runs[usize::from(!old)].push(solve(craft, old));
            }
        }
        let show = |runs: &mut Vec<Run>| {
            let r = &runs[0];
            let head = format!(
                r#""answer":"{}","labels":{},"values":{},"counts":{:?}"#,
                r.answer, r.labels, r.values, r.counts
            );
            let mut seconds: Vec<f64> = runs.iter().map(|r| r.seconds).collect();
            seconds.sort_by(f64::total_cmp);
            format!(r#"{{{head},"seconds":{:.4}}}"#, seconds[seconds.len() / 2])
        };
        let [old, new] = &mut runs;
        println!(
            r#"{{"craft":"{name}","listed":{in_list},"old":{},"new":{}}}"#,
            show(old),
            show(new)
        );
    }
    println!(r#"{{"totals":{totals:?},"listed":[{from_list},{from_list_negative}]}}"#);
}
