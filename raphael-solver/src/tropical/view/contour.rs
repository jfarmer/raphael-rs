//! The function of Contour's table.
use super::{
    Craft, View,
    explore::Planned,
    explore::{BoxedView, Explored, Merged, Setup, Table},
};
use crate::{AtomicFlag, actions::FULL_SEARCH_ACTIONS, utils::maximum_muscle_memory_utilization};
use dp_tables::strip;
use dp_tables_next::BuildError;
use raphael_sim::{ImmaculateMend, Manipulation, MasterMend, Settings};
use std::num::NonZeroUsize;

/// The widths of a column in thousandths of the base progress, the best one first.
const WIDTHS: [i32; 3] = [300, 625, 1250];
/// The most amounts of budget that can share cells.
const MOST_SHARED: NonZeroUsize = NonZeroUsize::new(3).unwrap();
/// Half CP for one step of the budget.
const BUDGET_STEP: i32 = 4;
/// CP for each use, because the table does not count the uses.
const HEART_AND_SOUL: i32 = 34;
const QUICK_INNOVATION: i32 = 8;
const TRICKS_CP: i32 = 20;

/// What 5 points of durability cost if the cheapest repair restores them.
#[derive(Clone, Copy, Debug)]
pub struct Durability {
    /// In half CP, rounded.
    pub price: i32,
    /// At the rounded price, a repair can restore more than it costs. `extra / per` half CP for each CP
    /// make up for that.
    pub extra: i32,
    pub per: i32,
}

impl Durability {
    pub fn new(settings: &Settings) -> Self {
        let most = i32::from(settings.max_durability.div_ceil(5)) - 1;
        let repairs = [
            (settings.is_action_allowed::<MasterMend>(), 88, most.min(6)),
            (settings.is_action_allowed::<Manipulation>(), 96, 8),
            (settings.is_action_allowed::<ImmaculateMend>(), 112, most),
        ];
        let repairs = repairs.into_iter().filter(|r| r.0 && r.2 > 0);
        let repairs: Vec<_> = repairs.map(|(_, cp, units)| (cp, units)).collect();
        let mut cheapest = (100, 1);
        for &(cp, units) in &repairs {
            if cp * cheapest.1 < cheapest.0 * units {
                cheapest = (cp, units);
            }
        }
        let price = (2 * cheapest.0 + cheapest.1 / 2) / cheapest.1;
        let (mut extra, mut per) = (0, 1);
        for (cp, units) in repairs {
            let gain = units * price - 2 * cp;
            if gain * per > cp * extra {
                (extra, per) = (gain, cp);
            }
        }
        Self { price, extra, per }
    }
}

pub fn contour(craft: &Craft, repair: Durability, muscle_memory: i32) -> View {
    let mut buffs = craft.buffs;
    let mut durability = craft.durability;
    let mut progress_left = craft.progress_left;
    // Half CP.
    let mut credit = 0;
    let mut tricks = 0;

    // These buffs are worth a fixed amount, so crafts with and without them can share cells.
    if buffs.trained_perfection_available() || buffs.trained_perfection_active() {
        durability += 4;
    }
    if buffs.muscle_memory() > 0 {
        progress_left -= muscle_memory;
    }
    if buffs.heart_and_soul_available() {
        credit += 2 * HEART_AND_SOUL;
    }
    if buffs.quick_innovation_available() {
        credit += 2 * QUICK_INNOVATION;
    }
    if buffs.heart_and_soul_available() || buffs.heart_and_soul_active() {
        tricks = TRICKS_CP;
    }
    // Most touches spend 10 durability and add a stack, so this keeps their costs on whole steps.
    credit += (2 * repair.price * i32::from(buffs.inner_quiet())) % BUDGET_STEP;

    buffs = buffs
        .with_trained_perfection_available(false)
        .with_trained_perfection_active(false)
        .with_muscle_memory(0)
        .with_heart_and_soul_available(false)
        .with_quick_innovation_available(false);
    // More turns of Great Strides are never worse.
    if buffs.great_strides() > 0 {
        buffs.set_great_strides(3);
    }

    let half_cp = 2 * craft.cp + repair.price * durability + credit;
    View {
        buffs,
        budget: repair.per * half_cp + repair.extra * (craft.cp + tricks),
        needs: 1000 * progress_left,
        value: craft.quality,
    }
}

pub type ContourTable = Table<BoxedView>;

pub struct PlannedContour {
    /// See `WIDTHS`.
    pub width: i32,
    pub table: Planned<BoxedView>,
}

/// The first table that fits in `bytes`.
pub fn first_table(
    settings: &Settings,
    bytes: usize,
    stop: &AtomicFlag,
) -> Result<Option<PlannedContour>, BuildError> {
    let step = settings.base_quality.saturating_mul(2);
    let mut losses = vec![0, u16::MAX];
    if settings.adversarial {
        losses.extend([1, 2, 3].map(|i| step.saturating_mul(i)));
        losses.sort_unstable();
        losses.dedup();
    }
    let setup = Setup {
        settings: *settings,
        actions: FULL_SEARCH_ACTIONS
            .map(|combo| combo.actions().to_vec())
            .to_vec(),
        losses,
    };
    let repair = Durability::new(settings);
    let muscle_memory = i32::from(maximum_muscle_memory_utilization(settings)) + 1;
    let view = move |craft: &Craft| contour(craft, repair, muscle_memory);
    let explored = Explored::new(&setup, view, stop)?;
    let [.., widest] = WIDTHS;
    let wider = std::iter::successors(Some(widest), |width| {
        let covered = (strip::W as i32 - 1) * i32::from(settings.base_progress) * width;
        (covered < 1000 * i32::from(settings.max_progress)).then_some(2 * width)
    });
    let merged = Merged::new(&explored, BUDGET_STEP * repair.per, stop)?;
    for width in WIDTHS.into_iter().chain(wider.skip(1)) {
        let needs_step = width * i32::from(settings.base_progress);
        if let Some(table) = merged.whole_table(needs_step, MOST_SHARED, bytes, stop)? {
            let table = table.boxed();
            return Ok(Some(PlannedContour { width, table }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tropical::{TropicalSolver, state_block::States};
    use raphael_sim::*;

    #[test]
    fn bound_is_not_below_a_solution() {
        let settings = |adversarial, backload_progress| Settings {
            max_cp: 390,
            max_durability: 40,
            max_progress: 9770,
            max_quality: 11_212,
            base_progress: 220,
            base_quality: 138,
            job_level: 100,
            allowed_actions: ActionMask::all().remove(Action::TrainedEye),
            adversarial,
            backload_progress,
            stellar_steady_hand_charges: 1,
        };
        for settings in [
            settings(false, false),
            settings(true, false),
            settings(false, true),
            settings(true, true),
        ] {
            let stop = AtomicFlag::new();
            let planned = first_table(&settings, usize::MAX, &stop).unwrap().unwrap();
            let table = planned.table.fill(&stop).unwrap();
            let solver = crate::SolverSettings {
                simulator_settings: settings,
                allow_non_max_quality_solutions: true,
            };
            let nothing = |_: &_| {};
            let mut solver = TropicalSolver::new(
                solver,
                Box::new(nothing),
                Box::new(|_| {}),
                AtomicFlag::new(),
            );
            let actions = solver.solve().unwrap();
            let mut state = SimulationState::new(&settings);
            let last = SimulationState::from_macro(&settings, &actions).unwrap();
            let reached = i32::from(last.quality.min(settings.max_quality));
            for action in actions {
                let upper = table.upper(state);
                assert!(upper >= reached, "{state:?}");
                // The table has no crafts in the middle of a combo.
                if let Some(frozen) = table.freeze(state.effects) {
                    let uppers = frozen.upper(States::new([state; 8].into_iter()));
                    assert_eq!(uppers.to_array(), [upper; 8], "{state:?}");
                }
                state = state
                    .use_action(action, Condition::Normal, &settings)
                    .unwrap();
            }
        }
    }
}
