use raphael_sim::{Action, ActionMask, Settings};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver};

fn main() {
    env_logger::builder().format_timestamp(None).init();
    let craft = std::env::args().nth(1).unwrap();
    let c: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
    let mut allowed_actions = ActionMask::regular();
    if c[8] & 1 != 0 {
        allowed_actions = allowed_actions.add(Action::HeartAndSoul);
    }
    if c[8] & 2 != 0 {
        allowed_actions = allowed_actions.add(Action::QuickInnovation);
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
            adversarial: c[9] & 1 != 0,
            backload_progress: c[9] & 2 != 0,
            stellar_steady_hand_charges: c[7] as u8,
        },
        allow_non_max_quality_solutions: true,
    };
    // Alternate the variants, so that both meet the same load.
    let mut spent = 0.0;
    for round in 0..15 {
        for merge in ["no", "yes"] {
            unsafe { std::env::set_var("MERGE", merge) };
            let timer = std::time::Instant::now();
            let mut solver = TropicalSolver::new(
                settings,
                Box::new(|_| {}),
                Box::new(|_| {}),
                AtomicFlag::new(),
            );
            let actions = solver.solve().unwrap_or_default();
            let seconds = timer.elapsed().as_secs_f64();
            spent += seconds;
            let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
            println!(
                "ONE {merge} {craft} {} {duration} {} {seconds:.6}",
                actions.len(),
                solver.runtime_stats().expanded_labels,
            );
        }
        if round >= 2 && spent > 3.0 {
            break;
        }
    }
}
