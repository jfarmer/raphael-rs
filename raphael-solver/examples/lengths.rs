//! lengths <crafts>: the labels that Horizon expands at each length, and the total.
use raphael_sim::{Action, ActionMask, Settings};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver, probe};
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).unwrap();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let c: Vec<u16> = line.split(',').map(|x| x.parse().unwrap()).collect();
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
        let settings = SolverSettings {
            simulator_settings: Settings {
                max_cp: c[0],
                max_durability: c[1],
                max_progress: c[2],
                max_quality: c[3],
                base_progress: c[4],
                base_quality: c[5],
                job_level: c[6] as u8,
                allowed_actions,
                adversarial: false,
                backload_progress: false,
                stellar_steady_hand_charges: c[7] as u8,
            },
            allow_non_max_quality_solutions: true,
        };
        let timer = Instant::now();
        let mut solver = TropicalSolver::new(
            settings,
            Box::new(|_| {}),
            Box::new(|_| {}),
            AtomicFlag::new(),
        );
        let actions = solver.solve().unwrap_or_default();
        let seconds = timer.elapsed().as_secs_f64();
        let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
        let lengths: Vec<_> = (probe::LENGTHS.lock().unwrap().drain(..))
            .map(|l| {
                let end = l.threes.iter().rposition(|&n| n != 0).map_or(0, |i| i + 1);
                format!("[{},{:?}]", l.steps, &l.threes[..end])
            })
            .collect();
        println!(
            r#"{{"craft":"{line}","steps":{},"duration":{duration},"seconds":{seconds:.3},"expanded":{},"lengths":[{}]}}"#,
            actions.len(),
            solver.runtime_stats().expanded_labels,
            lengths.join(",")
        );
    }
}
