use crate::SolverSettings;

/// In thousandths of the base progress. Most action efficiencies are multiples of 30%.
const PROGRESS_UNIT: u32 = 300;

const MAX_UNITS: u32 = 1024;

/// Converts Progress to progress units. Rounding up can only loosen the bounds.
#[derive(Debug, Clone, Copy)]
pub struct ProgressScale {
    /// The amount of Progress that one progress unit stands for, in thousandths of a point.
    unit_size: u32,
    pub max_units: u16,
}

impl ProgressScale {
    pub fn new(settings: &SolverSettings) -> Self {
        let max_progress = u32::from(settings.max_progress()) * 1000;
        let unit_size = (u32::from(settings.base_progress()) * PROGRESS_UNIT)
            .max(max_progress.div_ceil(MAX_UNITS))
            // Progress is a whole number, so smaller units are pointless.
            .max(1000);
        let max_units = max_progress.div_ceil(unit_size) as u16;
        Self {
            unit_size,
            max_units,
        }
    }

    pub fn round_up(&self, progress: u16) -> i32 {
        let units = (u32::from(progress) * 1000).div_ceil(self.unit_size);
        units.min(self.max_units.into()) as i32
    }
}

#[cfg(test)]
mod tests {
    use raphael_sim::{ActionMask, Settings};

    use super::*;

    fn solver_settings(max_progress: u16, base_progress: u16) -> SolverSettings {
        SolverSettings {
            simulator_settings: Settings {
                max_cp: 0,
                max_durability: 0,
                max_progress,
                max_quality: 0,
                base_progress,
                base_quality: 0,
                job_level: 100,
                allowed_actions: ActionMask::all(),
                adversarial: false,
                backload_progress: false,
                stellar_steady_hand_charges: 0,
            },
            allow_non_max_quality_solutions: true,
        }
    }

    #[test]
    fn rounding_is_exact() {
        for (max_progress, base_progress) in [
            (0, 100),
            (1, 1),
            (21, 9),
            (1000, 0),
            (6600, 261),
            (19800, 286),
            (65535, 0),
            (65535, 1),
            (65535, 213),
            (65535, 214),
            (65535, 65535),
        ] {
            let scale = ProgressScale::new(&solver_settings(max_progress, base_progress));
            let unit_size = (u64::from(base_progress) * 300)
                .max((u64::from(max_progress) * 1000).div_ceil(1024))
                .max(1000);
            for progress in 0..=u16::MAX {
                let expected = (u64::from(progress.min(max_progress)) * 1000).div_ceil(unit_size);
                assert_eq!(scale.round_up(progress) as u64, expected);
            }
        }
    }
}
