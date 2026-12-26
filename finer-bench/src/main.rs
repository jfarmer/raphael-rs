//! finer-bench <craft>: solve once and print the answer, the counts and the timers.
//! A craft is cp,durability,progress,quality,base_progress,base_quality,level,stellar,flags,adversarial.
use raphael_sim::*;
use raphael_solver::*;

struct Print;
impl log::Log for Print {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        println!("log {}", record.args());
    }
    fn flush(&self) {}
}

fn main() {
    let craft = std::env::args().nth(1).unwrap();
    let v: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
    let mut allowed_actions = ActionMask::regular();
    for (flag, action) in [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ] {
        if v[8] & flag != 0 {
            allowed_actions = allowed_actions.add(action);
        }
    }
    let settings = SolverSettings {
        simulator_settings: Settings {
            max_cp: v[0],
            max_durability: v[1],
            max_progress: v[2],
            max_quality: v[3],
            base_progress: v[4],
            base_quality: v[5],
            job_level: v[6] as u8,
            allowed_actions,
            adversarial: v[9] == 1,
            backload_progress: v.get(10) == Some(&1),
            stellar_steady_hand_charges: v[7] as u8,
        },
        allow_non_max_quality_solutions: v.get(11) != Some(&1),
    };
    log::set_logger(&Print).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let clock = std::time::Instant::now();
    let mut solver =
        TropicalSolver::new(settings, Box::new(|_| {}), Box::new(|_| {}), AtomicFlag::new());
    let answer = match solver.solve() {
        Ok(actions) => {
            let end = SimulationState::from_macro(&settings.simulator_settings, &actions).unwrap();
            let duration: u32 = actions.iter().map(|a| u32::from(a.time_cost())).sum();
            let quality = end.quality.min(settings.simulator_settings.max_quality);
            format!("{quality},{},{duration}", actions.len())
        }
        Err(error) => format!("{error:?}"),
    };
    let seconds = clock.elapsed().as_secs_f64();
    let stats = solver.runtime_stats();
    println!("solved answer={answer} seconds={seconds:.3} {stats:?}");
}
