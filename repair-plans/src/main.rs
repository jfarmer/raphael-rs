//! repair-plans <craft>, where the craft is cp,durability,progress,quality,base_progress,base_quality,level,stellar,flags,adversarial
use raphael_sim::*;
use raphael_solver::*;

fn main() {
    let craft = std::env::args().nth(1).unwrap();
    let v: Vec<u16> = craft.split(',').map(|x| x.parse().unwrap()).collect();
    let mut allowed_actions = ActionMask::regular();
    if v[8] & 1 != 0 {
        allowed_actions = allowed_actions.add(Action::HeartAndSoul);
    }
    if v[8] & 2 != 0 {
        allowed_actions = allowed_actions.add(Action::QuickInnovation);
    }
    println!("craft {craft}");
    report_repair_plans(SolverSettings {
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
            backload_progress: false,
            stellar_steady_hand_charges: v[7] as u8,
        },
        allow_non_max_quality_solutions: true,
    });
}
