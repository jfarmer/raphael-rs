//! native-bench <craft>: solves one craft and prints a JSON object. `craft` has the format of
//! `web-bench/src/lib.rs`. A solve is interrupted after 60 seconds, or the
//! number in the environment variable `LIMIT`.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverException, SolverSettings, TropicalSolver};
use std::time::{Duration, Instant};

/// The CPU seconds of all threads and the peak resident bytes of this process.
fn usage() -> (f64, u64) {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage initializes the output when it returns 0.
    let usage: libc::rusage = unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init()
    };
    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    // Linux counts `ru_maxrss` in KiB.
    (
        seconds(usage.ru_utime) + seconds(usage.ru_stime),
        usage.ru_maxrss as u64 * 1024,
    )
}

fn main() {
    let craft = std::env::args().nth(1).unwrap();
    let values: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
    let mut allowed_actions = ActionMask::regular();
    for (bit, action) in [
        (1, Action::HeartAndSoul),
        (2, Action::QuickInnovation),
        (4, Action::TrainedEye),
    ] {
        if values[8] & bit != 0 {
            allowed_actions = allowed_actions.add(action);
        }
    }
    let settings = Settings {
        max_cp: values[0],
        max_durability: values[1],
        max_progress: values[2],
        max_quality: values[3],
        base_progress: values[4],
        base_quality: values[5],
        job_level: values[6] as u8,
        allowed_actions,
        adversarial: values.get(9) == Some(&1),
        backload_progress: values.get(10) == Some(&1),
        stellar_steady_hand_charges: values[7] as u8,
    };
    let solver_settings = SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: values.get(11) != Some(&1),
    };
    let interrupt = AtomicFlag::new();
    let signal = interrupt.clone();
    let limit = std::env::var("LIMIT").map_or(60, |limit| limit.parse().unwrap());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(limit));
        signal.set();
    });
    let threads = rayon::current_num_threads();
    let mut solver = TropicalSolver::new(
        solver_settings,
        Box::new(|_| {}),
        Box::new(|_| {}),
        interrupt,
    );
    let (cpu_before, _) = usage();
    let timer = Instant::now();
    let result = solver.solve();
    let seconds = timer.elapsed().as_secs_f64();
    let (cpu_after, bytes) = usage();
    let end = match result {
        Err(SolverException::Interrupted) => "stopped",
        _ => "finished",
    };
    let answer = match result {
        Ok(actions) => {
            let state = SimulationState::from_macro(&settings, &actions).unwrap();
            assert!(state.progress >= settings.max_progress);
            let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
            format!("{},{},{duration}", state.quality, actions.len())
        }
        Err(error) => format!("{error:?}").replace(['"', '\\'], ""),
    };
    let work = solver.runtime_stats();
    println!(
        r#"{{"answer":"{answer}","end":"{end}","seconds":{seconds},"cpu_seconds":{},"bytes":{bytes},"threads":{threads},"work":[{},{},{},{}]}}"#,
        cpu_after - cpu_before,
        work.expanded_labels,
        work.generated_labels,
        work.bound_states,
        work.bound_values,
    );
}
