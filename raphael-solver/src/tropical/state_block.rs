//! Check an action for several states at once.
use super::{
    number::Number,
    shared_action::{SharedAction, StateChange},
};
use crate::actions::FULL_SEARCH_ACTIONS;
use raphael_sim::SimulationState;
use wide::i32x8;

// `StateBlock::kept` has one bit for each action.
const _: () = assert!(FULL_SEARCH_ACTIONS.len() < 64);

/// Up to `LEN` states with the same effects, one array per field, and the actions kept
/// for each state.
pub(super) struct StateBlock {
    pub cp: i32x8,
    pub durability: i32x8,
    pub progress: i32x8,
    pub quality: i32x8,
    pub kept: [u64; Self::LEN],
}

/// The states of a `StateBlock` after an action.
#[derive(Clone, Copy)]
pub(super) struct StatesAfter {
    /// This is negative for a state that cannot pay for the action.
    pub cp: i32x8,
    pub durability: i32x8,
    pub progress: i32x8,
    pub quality: i32x8,
}

impl StateBlock {
    pub const LEN: usize = 8;

    /// Replace `blocks` with the states of `run`. All of `actions` are kept at first.
    pub fn fill<L, P>(
        blocks: &mut Vec<Self>,
        run: &[L],
        state: impl Fn(&L) -> SimulationState,
        actions: &[SharedAction<P>],
    ) {
        blocks.clear();
        for labels in run.chunks(Self::LEN) {
            let mut block = Self {
                cp: i32x8::ZERO,
                durability: i32x8::ZERO,
                progress: i32x8::ZERO,
                quality: i32x8::ZERO,
                kept: [(1 << actions.len()) - 1; Self::LEN],
            };
            for (i, label) in labels.iter().enumerate() {
                let state = state(label);
                block.cp.as_mut_array()[i] = i32::from(state.cp);
                block.durability.as_mut_array()[i] = i32::from(state.durability);
                block.progress.as_mut_array()[i] = i32::from(state.progress);
                block.quality.as_mut_array()[i] = i32::from(state.quality);
            }
            blocks.push(block);
        }
    }

    #[inline(always)]
    pub fn after<P>(&self, change: &StateChange<P>, max_cp: i32) -> StatesAfter {
        let durability = self.durability + i32::from(change.durability);
        let max_durability = i32x8::splat(change.max_durability_after.into());
        StatesAfter {
            cp: (self.cp + i32::from(change.cp)).min(i32x8::splat(max_cp)),
            durability: durability.min(max_durability).at_least(0),
            progress: self.progress + i32::from(change.progress),
            quality: self.quality + i32::from(change.quality),
        }
    }

    /// The kept actions of state `n`, one bit for each action.
    pub fn kept(blocks: &[Self], n: usize) -> u64 {
        blocks[n / Self::LEN].kept[n % Self::LEN]
    }
}
