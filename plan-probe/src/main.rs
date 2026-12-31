//! `<craft> <limit in seconds> [sketch|base|replay|early]`: solves one craft with the solver of this build and prints the answer, the time and the statistics.
//! A craft is "cp,durability,progress,quality,base progress,base quality,level,charges,actions,adversarial,full quality required,backload progress".
//! The bits of actions are 1 Heart and Soul, 2 Quick Innovation, 4 Trained Eye.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver as Solver, probe};
use std::time::{Duration, Instant};

/// 0 on other systems.
#[cfg(target_os = "macos")]
fn instructions() -> u64 {
    use libproc::pid_rusage::{RUsageInfoV4, pidrusage};
    pidrusage::<RUsageInfoV4>(std::process::id() as i32).map_or(0, |usage| usage.ri_instructions)
}
#[cfg(not(target_os = "macos"))]
fn instructions() -> u64 {
    0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let v: Vec<u16> = args[0].split(',').map(|x| x.parse().unwrap()).collect();
    assert_eq!(v.len(), 12);
    probe::start(instructions, args.get(2).is_some_and(|x| x == "sketch"));
    let limit = Duration::from_secs(args[1].parse().unwrap());
    let mut allowed_actions = ActionMask::regular();
    for (bit, action) in [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ] {
        if v[8] & bit != 0 {
            allowed_actions = allowed_actions.add(action);
        }
    }
    let settings = Settings {
        max_cp: v[0],
        max_durability: v[1],
        max_progress: v[2],
        max_quality: v[3],
        base_progress: v[4],
        base_quality: v[5],
        job_level: v[6] as u8,
        stellar_steady_hand_charges: v[7] as u8,
        allowed_actions,
        adversarial: v[9] == 1,
        backload_progress: v[11] == 1,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: v[10] == 0,
    };
    // A mode always solves twice. Without one, only a craft under 100 ms is solved again in the same
    // process, when the thread pool is already running.
    let mode = args.get(2).and_then(|x| match x.as_str() {
        "base" => Some(probe::Mode::Base),
        "replay" => Some(probe::Mode::Replay),
        "early" => Some(probe::Mode::Early),
        _ => None,
    });
    probe::set_mode(mode.unwrap_or(probe::Mode::Base));
    for _ in 0..2 {
        let interrupt = AtomicFlag::new();
        let signal = interrupt.clone();
        std::thread::spawn(move || {
            std::thread::sleep(limit);
            signal.set();
        });
        probe::take();
        let timer = Instant::now();
        probe::note("start", &[]);
        let mut solver = Solver::new(solver_settings, Box::new(|_| {}), Box::new(|_| {}), interrupt);
        let result = solver.solve();
        let elapsed = timer.elapsed();
        probe::note("end", &[]);
        let answer = match result {
            Ok(actions) => {
                let state = SimulationState::from_macro(&settings, &actions).unwrap();
                assert!(state.progress >= settings.max_progress);
                let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
                println!("ACTIONS {actions:?}");
                format!("{},{},{duration}", state.quality.min(settings.max_quality), actions.len())
            }
            Err(error) => format!("{error:?}").replace(' ', ""),
        };
        println!(
            "RESULT {answer} {:.6} threads {} {:?}",
            elapsed.as_secs_f64(),
            rayon::current_num_threads(),
            solver.runtime_stats()
        );
        let entries = probe::take();
        let (plans, seconds) = probe::plans(&entries);
        println!("DECISIONS {plans} {seconds:.6} {}", probe::decisions(&entries));
        for entry in &entries {
            let time = entry.time.duration_since(entries[0].time).as_nanos();
            let instructions = entry.instructions - entries[0].instructions;
            println!("P {} {time} {instructions} {:?}", entry.name, entry.values);
        }
        if mode.is_none() && elapsed > Duration::from_millis(100) {
            break;
        }
    }
}
