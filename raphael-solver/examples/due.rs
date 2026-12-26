//! due <name> <file>: solves each craft of a file and prints the answer, time, work and peak memory.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(120);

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
            stats.bound_states,
            stats.bound_values,
        ],
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    for name in std::fs::read_to_string(&args[2]).unwrap().lines() {
        let craft: Vec<u16> = name.split(',').map(|x| x.parse().unwrap()).collect();
        // Reset the peak memory of the process.
        let _ = std::fs::write("/proc/self/clear_refs", "5");
        let (answer, seconds, work) = solve(craft.try_into().unwrap());
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
        let kib = peak.map_or("0", |x| x.trim().trim_end_matches(" kB"));
        println!(
            r#"{{"craft":"{name}","version":"{}","answer":"{answer}","seconds":{seconds:.4},"work":{work:?},"kib":{kib}}}"#,
            args[1]
        );
    }
}
