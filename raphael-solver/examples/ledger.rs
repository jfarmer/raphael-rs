//! ledger <file>: the tables that Contour could choose for each craft of a file.
use raphael_sim::{Action, ActionMask, Settings};
use raphael_solver::{AtomicFlag, SolverSettings, table_ledger};

type Craft = [u16; 12];

fn ledger(c: Craft) -> Vec<String> {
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
    table_ledger(solver_settings, &AtomicFlag::new())
}

fn main() {
    let file = std::env::args().nth(1).unwrap();
    for name in std::fs::read_to_string(file).unwrap().lines() {
        let craft: Vec<u16> = name.split(',').map(|x| x.parse().unwrap()).collect();
        for line in ledger(craft.try_into().unwrap()) {
            println!("{name} {line}");
        }
    }
}
