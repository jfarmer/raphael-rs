//! Print the tables that Contour tries with and without `Node::merge_certain`. Not for merging.
#![cfg_attr(not(test), allow(dead_code))]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
pub(super) static MERGE: AtomicBool = AtomicBool::new(true);
pub(super) fn merge() -> bool {
    MERGE.load(Relaxed)
}
#[cfg(test)]
mod tests {
    use super::MERGE;
    use crate::tropical::CheckedSettings;
    use crate::{AtomicFlag, SolverSettings};
    use raphael_sim::{Action, ActionMask, Settings};
    use std::sync::atomic::Ordering::Relaxed;
    #[test]
    #[ignore]
    fn merge_count() {
        let stop = AtomicFlag::new();
        for line in include_str!("../../../merge-crafts.txt").lines() {
            let c: Vec<u16> = line.split(',').map(|x| x.parse().unwrap()).collect();
            let mut allowed_actions = ActionMask::regular();
            for (bit, action) in [
                (1, Action::HeartAndSoul),
                (2, Action::QuickInnovation),
                (4, Action::TrainedEye),
            ] {
                if c[8] & bit != 0 {
                    allowed_actions = allowed_actions.add(action);
                }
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
                    adversarial: c[9] == 1,
                    backload_progress: c[11] == 1,
                    stellar_steady_hand_charges: c[7] as u8,
                },
                allow_non_max_quality_solutions: c[10] == 0,
            };
            let settings = CheckedSettings::new(settings).unwrap();
            for merge in [false, true] {
                MERGE.store(merge, Relaxed);
                crate::tropical::contour::show_plans(
                    settings,
                    &stop,
                    &format!("COUNT {line} merge {merge}"),
                );
            }
        }
    }
}
