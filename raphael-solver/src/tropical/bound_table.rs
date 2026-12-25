//! Expand labels and check eight children at a time against a table of upper bounds.
use super::{
    CheckedSettings,
    layer::PendingLabel,
    shared_action::{SharedAction, StateChange},
    state_block::{StateBlock, StatesAfter},
};
use raphael_sim::Effects;
use std::{collections::TryReserveError, num::NonZeroU8};
use wide::{CmpLt, i32x8};

pub(super) trait BoundTable: Copy {
    /// Everything that is the same for all states after one action.
    type Frozen;

    /// What `expand` does with a child that finishes the craft. `Drop` is correct only if `freeze`
    /// returns `None` when no steps are left. This is a constant of the table, not an argument, so
    /// formal verification proves that once for each table.
    const FINISHED: Finished;

    /// `effects` are the effects after an action of `steps` steps. Return `None` if the table has
    /// no bound for them.
    fn freeze(self, effects: Effects, steps: NonZeroU8) -> Option<Self::Frozen>;

    /// An upper bound for each state that is neither unpaid nor finished. The other states must be
    /// accepted, but their values are not used. The unit depends on the table.
    fn upper(self, frozen: &Self::Frozen, states: StatesAfter) -> i32x8;
}

/// What to do with a child that finishes the craft.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Finished {
    Keep,
    Drop,
}

/// Call `child` for each label and each action that the table does not exclude. The table excludes
/// an unfinished child if its upper bound is below `min_upper`, which has the unit of the table.
/// `T::FINISHED` decides what happens to a finished child. The arguments of `child` are
/// the label, the index of the label in the trace, the action, and the upper bound if the table
/// has one. `first` is the index of the first label.
pub(super) fn expand<L: PendingLabel + Sync, T: BoundTable>(
    settings: &CheckedSettings,
    first: u32,
    labels: &[L],
    table: T,
    min_upper: i32,
    child: impl Fn(&L, u32, &SharedAction<T::Frozen>, Option<i32>) -> Option<L>,
) -> Result<Vec<L>, TryReserveError> {
    let mut out = Vec::new();
    let mut parent = first;
    let mut actions = Vec::new();
    let mut blocks = Vec::new();
    // The upper bounds of all blocks for the first action, then for the second, ...
    let mut uppers = Vec::new();
    for run in labels.chunk_by(|a, b| a.effects() == b.effects()) {
        let effects = run[0].effects();
        SharedAction::fill(&mut actions, settings, effects, run.len(), table);
        StateBlock::fill(&mut blocks, run, |label| label.state(), &actions);
        uppers.resize(actions.len() * blocks.len(), i32x8::ZERO);
        let width = blocks.len();
        for index in 0..actions.len() {
            if let Some(change) = actions[index].change() {
                let uppers = &mut uppers[index * width..(index + 1) * width];
                check(
                    settings,
                    &mut blocks,
                    index,
                    change,
                    table,
                    uppers,
                    min_upper,
                );
            }
        }
        parent = children(&mut out, parent, run, &actions, &blocks, &uppers, &child)?;
    }
    Ok(out)
}

/// Append the children of the labels of `run` to `out`. `parent` is the index of the first label
/// of `run`, and the result is the index after its last label. Aeneas does not translate a `?`
/// inside a nested loop, so this loop is not part of `expand`.
#[inline(always)]
fn children<L, F>(
    out: &mut Vec<L>,
    mut parent: u32,
    run: &[L],
    actions: &[SharedAction<F>],
    blocks: &[StateBlock],
    uppers: &[i32x8],
    child: &impl Fn(&L, u32, &SharedAction<F>, Option<i32>) -> Option<L>,
) -> Result<u32, TryReserveError> {
    for (n, label) in run.iter().enumerate() {
        let mut kept = StateBlock::kept(blocks, n);
        // An action has at most one child.
        out.try_reserve(actions.len())?;
        // This loop makes formal verification easier than `extend` with a closure does.
        while kept != 0 {
            let i = kept.trailing_zeros() as usize;
            kept &= kept - 1;
            let shared = &actions[i];
            let upper = shared.frozen().map(|_| {
                uppers[i * blocks.len() + n / StateBlock::LEN].as_array()[n % StateBlock::LEN]
            });
            if let Some(child) = child(label, parent, shared, upper) {
                out.push(child);
            }
        }
        parent += 1;
    }
    Ok(parent)
}

/// Clear the bit of the action in `kept` for each state that cannot pay for the action or that
/// the table excludes. This does nothing if the table has no bound for the effects after the
/// action.
#[inline(always)]
fn check<T: BoundTable>(
    settings: &CheckedSettings,
    blocks: &mut [StateBlock],
    index: usize,
    change: &StateChange<T::Frozen>,
    table: T,
    uppers: &mut [i32x8],
    min_upper: i32,
) {
    let max_cp = i32::from(settings.max_cp());
    let max_progress = i32x8::splat(settings.max_progress().into());
    let keep_finished = i32x8::splat(match T::FINISHED {
        Finished::Keep => -1,
        Finished::Drop => 0,
    });
    let Some(frozen) = &change.frozen else {
        return;
    };
    for (block, uppers) in blocks.iter_mut().zip(uppers) {
        let states = block.after(change, max_cp);
        *uppers = table.upper(frozen, states);
        let unpaid = states.cp.simd_lt(i32x8::ZERO);
        let unfinished = states.progress.simd_lt(max_progress);
        let below = uppers.simd_lt(i32x8::splat(min_upper));
        let dropped = unpaid | unfinished.blend(below, !keep_finished);
        for (i, dropped) in dropped.to_array().into_iter().enumerate() {
            block.kept[i] &= !(u64::from(dropped != 0) << index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SolverSettings, actions::ActionCombo};
    use raphael_sim::{Action, ActionMask, Settings, SimulationState};

    macro_rules! constant_table {
        ($name:ident, $finished:expr) => {
            #[derive(Clone, Copy)]
            struct $name(i32);

            impl BoundTable for $name {
                type Frozen = Self;

                const FINISHED: Finished = $finished;

                fn freeze(self, _: Effects, _: NonZeroU8) -> Option<Self> {
                    Some(self)
                }

                fn upper(self, _: &Self, _: StatesAfter) -> i32x8 {
                    i32x8::splat(self.0)
                }
            }
        };
    }

    constant_table!(KeepFinished, Finished::Keep);
    constant_table!(DropFinished, Finished::Drop);

    #[test]
    fn check_drops_at_the_exact_limits() {
        check_limits(KeepFinished);
        check_limits(DropFinished);
    }

    fn check_limits<T: BoundTable>(table: impl Fn(i32) -> T) {
        let settings = CheckedSettings::new(SolverSettings {
            simulator_settings: Settings {
                max_cp: 100,
                max_durability: 70,
                max_progress: 1000,
                max_quality: 1000,
                base_progress: 100,
                base_quality: 100,
                job_level: 100,
                allowed_actions: ActionMask::all(),
                adversarial: false,
                backload_progress: false,
                stellar_steady_hand_charges: 0,
            },
            allow_non_max_quality_solutions: true,
        })
        .unwrap();
        let initial = SimulationState::new(&settings.simulator_settings);
        let action = ActionCombo::Single(Action::CarefulSynthesis);
        let (cost, gain) = (7, 180);
        const MIN_UPPER: i32 = 50;
        for upper in [MIN_UPPER - 1, MIN_UPPER] {
            let actions: Vec<_> =
                SharedAction::all(&settings, initial.effects, StateBlock::LEN, table(upper))
                    .collect();
            let index = actions.iter().position(|a| a.action() == action).unwrap();
            let change = actions[index].change().unwrap();
            assert_eq!((change.cp, change.progress), (-cost, gain));
            let cases = [
                (cost - 1, 0),
                (cost, 0),
                (cost, 999 - gain),
                (cost, 1000 - gain),
            ];
            let run = cases.map(|(cp, progress)| SimulationState {
                cp: cp as u16,
                progress,
                ..initial
            });
            let mut blocks = Vec::new();
            StateBlock::fill(&mut blocks, &run, |state| *state, &actions);
            let before = blocks[0].kept;
            let mut uppers = [i32x8::ZERO];
            check(
                &settings,
                &mut blocks,
                index,
                change,
                table(upper),
                &mut uppers,
                MIN_UPPER,
            );
            let high = upper >= MIN_UPPER;
            let expected = [false, high, high, T::FINISHED == Finished::Keep];
            for (i, expected) in expected.into_iter().enumerate() {
                let dropped = u64::from(!expected) << index;
                assert_eq!(blocks[0].kept[i], before[i] & !dropped, "{upper} {i}");
            }
        }
    }
}
