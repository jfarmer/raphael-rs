//! work-count <craft> <best quality> <stock|sound|tropical> <count|plain>
use raphael_sim::*;
use raphael_solver::*;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let v: Vec<u16> = args[0].split(',').map(|x| x.parse().unwrap()).collect();
    let mut allowed_actions = ActionMask::regular();
    if v[8] & 1 != 0 { allowed_actions = allowed_actions.add(Action::HeartAndSoul); }
    if v[8] & 2 != 0 { allowed_actions = allowed_actions.add(Action::QuickInnovation); }
    let sim = Settings { max_cp: v[0], max_durability: v[1], max_progress: v[2], max_quality: v[3], base_progress: v[4], base_quality: v[5],
        job_level: v[6] as u8, allowed_actions, adversarial: v[9] == 1, backload_progress: false, stellar_steady_hand_charges: 0 };
    let settings = SolverSettings { simulator_settings: sim, allow_non_max_quality_solutions: true };
    println!("== {} {} {}", args[0], args[2], args[3]);
    work_count::start(settings, args[1].parse().unwrap(), args[2] == "sound", args[3] == "count");
    let clock = std::time::Instant::now();
    let (actions, stats) = if args[2] == "tropical" {
        let mut solver = TropicalSolver::new(settings, Box::new(|_| {}), Box::new(|_| {}), AtomicFlag::new());
        (solver.solve().unwrap(), format!("{:?}", solver.runtime_stats()))
    } else {
        let mut solver = MacroSolver::new(settings, Box::new(|_| {}), Box::new(|_| {}), AtomicFlag::new());
        (solver.solve().unwrap(), format!("{:?}", solver.runtime_stats()))
    };
    let seconds = clock.elapsed().as_secs_f64();
    let end = SimulationState::from_macro(&sim, &actions).unwrap();
    println!("answer {} {} {}, {seconds:.1} s\n{stats}", end.quality, actions.len(), actions.iter().map(|a| u32::from(a.time_cost())).sum::<u32>());
    work_count::report();
}
