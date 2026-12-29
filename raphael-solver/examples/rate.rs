//! rate <shard> <shards> <file>: cp, durability, progress, quality, base progress, base quality,
//! level, charges, specialist actions.
use raphael_sim::{Action, ActionMask, Settings};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver, probe};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [shard, shards] = [&args[1], &args[2]].map(|v| v.parse::<usize>().unwrap());
    let text = std::fs::read_to_string(&args[3]).unwrap();
    for (_, line) in text.lines().enumerate().filter(|(i, _)| i % shards == shard) {
        let c: Vec<u16> = line.split(',').map(|v| v.parse().unwrap()).collect();
        let mut allowed_actions = ActionMask::regular();
        for (bit, action) in [(1, Action::HeartAndSoul), (2, Action::QuickInnovation)] {
            if c[8] & bit != 0 {
                allowed_actions = allowed_actions.add(action);
            }
        }
        let settings = SolverSettings {
            simulator_settings: Settings {
                max_cp: c[0],
                max_durability: c[1],
                max_progress: c[2],
                max_quality: c[3],
                base_progress: c[4],
                base_quality: c[5],
                job_level: c[6] as u8,
                stellar_steady_hand_charges: c[7] as u8,
                allowed_actions,
                adversarial: false,
                backload_progress: false,
            },
            allow_non_max_quality_solutions: true,
        };
        probe::LOG.lock().unwrap().clear();
        let mut solver =
            TropicalSolver::new(settings, Box::new(|_| {}), Box::new(|_| {}), AtomicFlag::new());
        let answer = solver.solve().map(|a| a.len());
        let log = probe::LOG.lock().unwrap().join(",");
        println!(r#"{{"craft":"{line}","answer":"{answer:?}","log":[{log}]}}"#);
    }
}
