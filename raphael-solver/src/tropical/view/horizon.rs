//! The function of Horizon's tables.
use super::{Craft, View};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// The needs are progress, and the value is quality.
    Progress,
    /// The needs are quality, and the value is progress.
    Quality,
}

/// CP, durability and unused actions have prices, which differ from table to table. `Holdings` has
/// what they are paid for, so the value here is only the quality or the progress.
pub fn horizon(craft: &Craft, goal: Goal, muscle_memory: i32) -> View {
    let mut buffs = craft.buffs;
    let mut progress_left = craft.progress_left;
    if buffs.muscle_memory() > 0 {
        progress_left -= muscle_memory;
    }
    buffs = buffs
        .with_heart_and_soul_available(false)
        .with_quick_innovation_available(false)
        .with_trained_perfection_active(false)
        .with_trained_perfection_available(false)
        .with_muscle_memory(0)
        .with_stellar_steady_hand_charges(0);
    // More turns of Great Strides are never worse.
    if buffs.great_strides() > 0 {
        buffs.set_great_strides(3);
    }
    let (needs, value) = match goal {
        Goal::Progress => (progress_left, craft.quality),
        Goal::Quality => (craft.quality_left, -progress_left),
    };
    View {
        buffs,
        budget: craft.steps_left,
        needs: 20 * needs,
        value,
    }
}
