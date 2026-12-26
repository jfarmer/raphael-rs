//! repair-plans <craft> [<best quality> <exact|priced> <CP step> <prices in percent> <million cells>], where the craft is cp,durability,progress,quality,base_progress,base_quality,level,stellar,flags,adversarial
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
            backload_progress: false,
            stellar_steady_hand_charges: v[7] as u8,
        },
        allow_non_max_quality_solutions: true,
    };
    let args: Vec<String> = std::env::args().skip(2).collect();
    let [best, kind, cp_step, percents, cells] = &args[..] else {
        return report_repair_plans(settings);
    };
    let percents: Vec<i32> = percents.split(',').map(|x| x.parse().unwrap()).collect();
    let cells = cells.parse::<usize>().unwrap() * 1_000_000;
    let priced = kind == "priced";
    count_repair_plans(settings, best.parse().unwrap(), priced, cp_step.parse().unwrap(), &percents, cells);
}
