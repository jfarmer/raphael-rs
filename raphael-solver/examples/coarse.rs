use raphael_sim::{Action, ActionMask, Settings};
use raphael_solver::{SolverSettings, probe};

fn settings(c: [u16; 12]) -> SolverSettings {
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
    SolverSettings {
        simulator_settings: settings,
        allow_non_max_quality_solutions: c[10] == 0,
    }
}

fn main() {
    let mut grids = Vec::new();
    for cp in [16, 8, 4, 2, 1] {
        for width in [5000, 2500, 1250, 300] {
            grids.push((cp, width));
        }
    }
    let file = std::env::args().nth(1).unwrap();
    for name in std::fs::read_to_string(file).unwrap().lines() {
        let craft: Vec<u16> = name.split(',').map(|x| x.parse().unwrap()).collect();
        match probe(settings(craft.try_into().unwrap()), &grids) {
            Ok(lines) => println!(r#"{{"craft":"{name}","tables":[{}]}}"#, lines.join(",")),
            Err(error) => println!(
                r#"{{"craft":"{name}","error":"{}"}}"#,
                format!("{error:?}").replace('"', "'")
            ),
        }
    }
}
