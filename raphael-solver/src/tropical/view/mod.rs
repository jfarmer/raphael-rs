//! A table of bounds from one function, which says what the table sees when it looks at a craft.
//! `dp_tables_next` knows no game. This layer plays the actions, merges the crafts with equal views
//! and builds the graph.
pub(super) mod contour;
mod counted;
mod explore;
pub(super) mod horizon;

pub(super) use contour::{ColumnWidth, ContourTable, PlannedContour, Selection, select};
pub(super) use counted::{Change, Counted, Edge, Way};
pub(super) use explore::{BoxedView, Frozen, Setup};
use raphael_sim::{Action, Combo, Condition, Effects, Settings, SimulationState};

/// What a table sees when it looks at a craft.
///
/// The function can use `if` on the buffs. The other quantities of a craft can only be added with
/// weights that are the same for all crafts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// Crafts with equal `buffs` share their cells.
    pub buffs: Effects,
    /// What the craft can still spend.
    pub budget: i32,
    /// What the craft must still reach. At most 0 at the end.
    pub needs: i32,
    /// What the craft has. At the end it is at least the weight of the quality times the quality.
    pub value: i32,
}

/// Larger steps make the table smaller and the bounds looser.
#[derive(Clone, Copy, Debug)]
pub struct Steps {
    pub budget: i32,
    pub needs: i32,
}

/// The weights of each quantity in the budget, the needs and the value.
type Weights = [[i32; 3]; 6];

fn numbers(view: View) -> [i32; 3] {
    [view.budget, view.needs, view.value]
}

fn weigh(weights: &Weights, amounts: &Amounts) -> [i32; 3] {
    std::array::from_fn(|k| (0..6).map(|i| weights[i][k] * amounts[i]).sum())
}

fn weights_at(view: &impl Fn(&Craft) -> View, buffs: Effects) -> Weights {
    let constant = numbers(view(&Craft::empty(buffs)));
    std::array::from_fn(|i| {
        let mut craft = Craft::empty(buffs);
        *craft.quantities_mut()[i] = 1;
        let one = numbers(view(&craft));
        std::array::from_fn(|k| one[k] - constant[k])
    })
}

fn round_up(amount: i32, step: i32) -> i32 {
    (amount.max(0) + step - 1).div_euclid(step)
}

/// The quantities of a craft, in the order of `Craft::quantities_mut`.
type Amounts = [i32; 6];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Craft {
    /// Without Manipulation, which is part of `durability`.
    pub buffs: Effects,
    pub cp: i32,
    /// What the craft can still spend without another repair, in units of 5 points. This counts the
    /// turns of Manipulation that are left, and what the last action can overdraw.
    pub durability: i32,
    pub progress_left: i32,
    pub quality: i32,
    /// The part of the full quality that is missing.
    pub quality_left: i32,
    pub steps_left: i32,
}

impl Craft {
    pub fn empty(buffs: Effects) -> Self {
        Self {
            buffs,
            cp: 0,
            durability: 0,
            progress_left: 0,
            quality: 0,
            quality_left: 0,
            steps_left: 0,
        }
    }

    fn quantities_mut(&mut self) -> [&mut i32; 6] {
        [
            &mut self.cp,
            &mut self.durability,
            &mut self.progress_left,
            &mut self.quality,
            &mut self.quality_left,
            &mut self.steps_left,
        ]
    }
}

/// The buffs, and how much quality the craft lacks if its last touch was Poor. This is an index into
/// `Setup::losses`. A table takes the worse one of the two losses next to that of a craft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub buffs: Effects,
    pub loss: u8,
}

const CP: i32 = 2000;
const DURABILITY: i32 = 100;

/// The one or two losses next to `loss`, and the quality of each case above that of the craft.
pub(super) fn cases(losses: &[u16], loss: u16) -> [(u8, i32); 2] {
    let level = losses.partition_point(|&p| p < loss);
    if losses[level] == loss {
        return [(level as u8, 0); 2];
    }
    let more = i32::from(loss - losses[level - 1]);
    [(level as u8 - 1, more), (level as u8, 0)]
}

fn play(
    settings: &Settings,
    mut state: SimulationState,
    combo: &[Action],
) -> Option<SimulationState> {
    for &action in combo {
        state = state.use_action(action, Condition::Normal, settings).ok()?;
    }
    // The same as `finish_combo` of the solver.
    if state.effects.combo() != Combo::SynthesisBegin {
        state.effects.set_combo(Combo::None);
    }
    if state.effects.stellar_steady_hand() == 0 {
        state.effects.set_expedience(false);
    }
    Some(state)
}
