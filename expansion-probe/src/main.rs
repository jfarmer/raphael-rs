//! `<craft> <limit in seconds> [<mode> [<quality,steps of the answer>]]`: solves one craft and prints a line of JSON.
//! A craft is "cp,durability,progress,quality,base progress,base quality,level,charges,actions,adversarial,full quality required,backload progress".
//! The bits of actions are 1 Heart and Soul, 2 Quick Innovation, 4 Trained Eye.
//! Without the feature `probe` the program solves the craft with a solver that has no probe.
use raphael_sim::{Action, ActionMask, Settings, SimulationState};
use raphael_solver::{AtomicFlag, SolverSettings, TropicalSolver};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let v: Vec<u16> = args[0].split(',').map(|x| x.parse().unwrap()).collect();
    assert_eq!(v.len(), 12);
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
    #[cfg(feature = "probe")]
    {
        let answer = args.get(3).map(|x| {
            let x: Vec<u16> = x.split(',').map(|x| x.parse().unwrap()).collect();
            (x[0], x[1])
        });
        raphael_solver::probe::start(args.get(2).map_or("off", String::as_str), answer);
    }
    let interrupt = AtomicFlag::new();
    let signal = interrupt.clone();
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        signal.set();
    });
    let timer = Instant::now();
    let mut solver = TropicalSolver::new(
        solver_settings,
        Box::new(|_| {}),
        Box::new(|_| {}),
        interrupt,
    );
    let result = solver.solve();
    let seconds = timer.elapsed().as_secs_f64();
    let (answer, actions) = match result {
        Ok(actions) => {
            let state = SimulationState::from_macro(&settings, &actions).unwrap();
            assert!(state.progress >= settings.max_progress);
            let duration: u32 = actions.iter().map(|x| u32::from(x.time_cost())).sum();
            let quality = state.quality.min(settings.max_quality);
            (
                format!("{quality},{},{duration}", actions.len()),
                format!("{actions:?}").replace(' ', ""),
            )
        }
        Err(error) => (format!("{error:?}"), String::new()),
    };
    let stats = solver.runtime_stats();
    println!(
        r#"{{"answer":{answer:?},"actions":{actions:?},"seconds":{seconds},"generated":{},"expanded":{},"cells":{}{}}}"#,
        stats.generated_labels,
        stats.expanded_labels,
        stats.bound_values,
        log()
    );
}

#[cfg(not(feature = "probe"))]
fn log() -> String {
    String::new()
}

#[cfg(feature = "probe")]
fn log() -> String {
    use raphael_solver::probe::{CONTOUR_NANOS, COUNTS, PASSES, PHASES};
    let passes: Vec<_> = PASSES
        .lock()
        .unwrap()
        .iter()
        .map(|p| {
            let (quality, steps) = p.best.unwrap_or((0, 0));
            format!(
                r#"[{},{quality},{steps},{},{:?},{:?},{},{},{}]"#,
                p.width as u32, p.nanos, p.phases, p.counts, p.expanded, p.extra.0, p.extra.1
            )
        })
        .collect();
    format!(
        r#","contour_ns":{},"phases":{PHASES:?},"counts":{COUNTS:?},"passes":[{}]"#,
        CONTOUR_NANOS.load(std::sync::atomic::Ordering::Relaxed),
        passes.join(",")
    )
}
