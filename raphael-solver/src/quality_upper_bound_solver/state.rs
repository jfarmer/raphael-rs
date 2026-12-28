use crate::{
    SolverSettings,
    actions::{ActionCombo, use_action_combo},
};

use raphael_sim::*;

/// A high enough value to make sure that no action combo fails due to missing durability.
const MAX_DURABILITY: u16 = 100;

/// The limited actions that can be used in a `ReducedState`, with the CP cost of a use if
/// `uses_as_cp` is set. HeartAndSoul enables the use of TricksOfTheTrade, which restores 20 CP. These
/// are the lowest even costs for which each action leads to a state with less CP.
pub const LIMITED_USES: [(LimitedUse, u16); 3] = [
    (LimitedUse::HeartAndSoul, 22),
    (LimitedUse::QuickInnovation, 2),
    (LimitedUse::StellarSteadyHand, 2),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReducedState {
    pub cp: u16,
    pub compressed_unreliable_quality: u8,
    pub effects: Effects,
}

impl ReducedState {
    pub fn from_state(
        mut state: SimulationState,
        settings: &SolverSettings,
        durability_cost: u16,
        uses_as_cp: bool,
    ) -> Self {
        // Turn all current durability +5 extra durability into CP.
        // The +5 extra durability is to account for the possibility of a 10-durability action being used at the end while at 5 durability, resulting in -5 durability.
        // A final value of -10 durability isn't considered because the last action has to be a Progress-increasing action, and the only Progress action with more than 10 durability cost is Groundwork.
        // However, Groundwork has its efficiency halved when there is not enough durability to cover the full cost, which makes CarefulSynthesis a better option.
        let mut refunded_durability = state.durability.div_ceil(5) + 1;

        // Assume Manipulation effect can be used to its full potential (each tick restores 5 durability).
        refunded_durability += u16::from(state.effects.manipulation());
        state.effects.set_manipulation(0);

        // Assume TrainedPerfection can be used to its full potential (saving 20 durability)
        if state.effects.trained_perfection_active() || state.effects.trained_perfection_available()
        {
            refunded_durability += 4;
            state.effects.set_trained_perfection_active(false);
            state.effects.set_trained_perfection_available(false);
        }

        state.cp += refunded_durability * durability_cost;
        if uses_as_cp {
            // Turn all remaining uses into CP, and allow any number of uses.
            let initial_effects = Effects::initial(&settings.simulator_settings);
            for (limited_use, cp_cost) in LIMITED_USES {
                state.cp += u16::from(state.effects.remaining_uses(limited_use)) * cp_cost;
                let uses = initial_effects.remaining_uses(limited_use).min(1);
                state.effects = state.effects.with_remaining_uses(limited_use, uses);
            }
            if !state.effects.quality_actions_allowed() {
                state.effects = state.effects.strip_quality_effects();
            }
        }
        state.durability = MAX_DURABILITY;
        Self::from_state_inner(&state, settings, durability_cost).unwrap()
    }

    fn from_state_inner(
        state: &SimulationState,
        settings: &SolverSettings,
        durability_cost: u16,
    ) -> Option<Self> {
        let used_durability_cost = (MAX_DURABILITY - state.durability) / 5 * durability_cost;
        let cp = state
            .cp
            .checked_sub(used_durability_cost)?
            .next_multiple_of(2);
        let compressed_unreliable_quality = state
            .unreliable_quality
            .div_ceil(2 * settings.base_quality())
            as u8;
        let effects = {
            let great_strides_active = state.effects.great_strides() != 0;
            state
                .effects
                .with_great_strides(if great_strides_active { 3 } else { 0 })
        };
        Some(Self {
            cp,
            compressed_unreliable_quality,
            effects,
        })
    }

    fn to_simulation_state(self, settings: &SolverSettings) -> SimulationState {
        SimulationState {
            durability: MAX_DURABILITY,
            cp: self.cp,
            progress: 0,
            quality: 0,
            unreliable_quality: u16::from(self.compressed_unreliable_quality)
                * (2 * settings.base_quality()),
            effects: self.effects,
        }
    }

    pub fn is_final(&self, durability_cost: u16) -> bool {
        // CP = 0 means this state has at most -5 durability.
        // CP = durability_cost means this state has at most 0 durability.
        // CP = 2 * durability_cost means this state has at most 5 durability.
        // Because the smallest unit of durability is 5 (when excluding expert conditions),
        // we consider a state as "final" if its CP is less than that required for 5 durability.
        self.cp < 2 * durability_cost
    }

    /// Virtual action that does nothing but tick effects.
    pub fn use_virtual_ticker(&self, settings: &SolverSettings, durability_cost: u16) -> Self {
        let mut state = self.to_simulation_state(settings);
        if settings.simulator_settings.adversarial && !state.effects.adversarial_guard_active() {
            state.unreliable_quality = 0;
        }
        state.effects.set_combo(Combo::None);
        state.effects = state.effects.tick_down();
        if state.effects.stellar_steady_hand() == 0 {
            state.effects.set_expedience(false);
        }
        Self::from_state_inner(&state, settings, durability_cost).unwrap()
    }

    pub fn use_action(
        &self,
        action: ActionCombo,
        settings: &SolverSettings,
        durability_cost: u16,
        max_muscle_memory_progress: u16,
        uses_as_cp: bool,
    ) -> Option<(Self, u16, u16)> {
        match action {
            ActionCombo::Single(
                Action::MasterMend | Action::ImmaculateMend | Action::Manipulation,
            ) => None,
            _ => {
                let state = self.to_simulation_state(settings);
                match use_action_combo(settings, state, action) {
                    Ok(mut state) => {
                        if uses_as_cp {
                            let limited_use = action.actions().iter().find_map(|x| x.limited_use());
                            for (limited_use, cp_cost) in LIMITED_USES
                                .into_iter()
                                .filter(|x| Some(x.0) == limited_use)
                            {
                                state.cp = state.cp.checked_sub(cp_cost)?;
                                state.effects = state.effects.with_remaining_uses(limited_use, 1);
                            }
                        }
                        if state.effects.muscle_memory() != 0 {
                            state.effects.set_muscle_memory(0);
                            state.progress =
                                state.progress.saturating_add(max_muscle_memory_progress);
                        }
                        let solver_state =
                            Self::from_state_inner(&state, settings, durability_cost)?;
                        Some((solver_state, state.progress, state.quality))
                    }
                    Err(_) => None,
                }
            }
        }
    }
}
