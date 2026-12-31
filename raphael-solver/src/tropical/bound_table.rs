//! Expand labels and check eight children at a time against a table of upper bounds.
use super::{
    CheckedSettings,
    layer::PendingLabel,
    shared_action::{SharedAction, StateChange},
    state_block::{StateBlock, States},
    trace::Recorded,
};
use raphael_sim::Effects;
use std::{collections::TryReserveError, num::NonZeroU8};
use crate::probe::{self, Count, Local, Phase};
use std::time::Instant;
use wide::{CmpLt, i32x8};

pub(super) trait BoundTable: Copy {
    type Frozen: FrozenBound;

    /// `effects` are the effects after an action of `steps` steps. Return `None` if the table has
    /// no bound for them.
    fn freeze(self, effects: Effects, steps: NonZeroU8) -> Option<Self::Frozen>;
}

/// A `BoundTable` with everything that is the same for all states after one action.
pub(super) trait FrozenBound {
    /// What `expand` does with a child that finishes the craft. `Drop` is correct only if `freeze`
    /// returns `None` when no steps are left. This is a constant of the table, not an argument, so
    /// formal verification proves that once for each table.
    const FINISHED: Finished;

    /// An upper bound for each state that is neither unpaid nor finished. The other states must be
    /// accepted, but their values are not used. The unit depends on the table.
    fn upper(&self, states: States) -> i32x8;
}

/// What to do with a child that finishes the craft.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Finished {
    Keep,
    Drop,
}

/// Call `child` for each label and each action that the table does not exclude. The table excludes
/// an unfinished child if its upper bound is below `min_upper`, which has the unit of the table.
/// `T::Frozen::FINISHED` decides what happens to a finished child. The arguments of `child` are
/// the label, the index of the label in the trace, the action, and the upper bound if the table
/// has one.
pub(super) fn expand<L: PendingLabel + Sync, T: BoundTable>(
    settings: &CheckedSettings,
    labels: &Recorded<'_, L>,
    table: T,
    min_upper: i32,
    child: impl Fn(&L, u32, &SharedAction<T::Frozen>, Option<i32>) -> Option<L>,
) -> Result<Vec<L>, TryReserveError> {
    let mut out = Vec::new();
    let mut parent = labels.first();
    let mut actions = Vec::new();
    let mut blocks = Vec::new();
    // The upper bounds of all blocks for the first action, then for the second, ...
    let mut uppers = Vec::new();
    let counting = probe::counting();
    let timing = probe::timing();
    let mut local = Local::new();
    let mut nanos = [0; 3];
    let now = || timing.then(Instant::now);
    let since = |a: Option<Instant>, b: Option<Instant>| {
        a.zip(b).map_or(0, |(a, b)| (b - a).as_nanos() as u64)
    };
    if counting {
        local.add(Count::batches, 1);
    }
    for run in labels.labels().chunk_by(|a, b| a.effects() == b.effects()) {
        let effects = run[0].effects();
        let begin = now();
        actions.clear();
        actions.extend(SharedAction::all(settings, effects, run.len(), table));
        StateBlock::fill(&mut blocks, run, L::state, &actions);
        uppers.resize(actions.len() * blocks.len(), i32x8::ZERO);
        let ready = now();
        if counting {
            count_run(settings, run, &actions, min_upper, &mut local);
        }
        for (index, (shared, uppers)) in (actions.iter())
            .zip(uppers.chunks_mut(blocks.len()))
            .enumerate()
        {
            if let Some(change) = shared.change()
                && let Some(frozen) = &change.frozen
            {
                check(
                    settings,
                    &mut blocks,
                    index,
                    change,
                    frozen,
                    uppers,
                    min_upper,
                );
            }
        }
        let checked = now();
        for (n, (label, kept)) in (run.iter())
            .zip(StateBlock::kept_actions(&blocks))
            .enumerate()
        {
            // An action has at most one child.
            out.try_reserve(actions.len())?;
            // This loop makes formal verification easier than `extend` with a closure does.
            for i in kept {
                let shared = &actions[i];
                let upper = shared.frozen().map(|_| {
                    uppers[i * blocks.len() + n / StateBlock::LEN].as_array()[n % StateBlock::LEN]
                });
                let made = child(label, parent, shared, upper);
                if counting {
                    let live = count_child(settings, label.state(), shared, min_upper, &mut local);
                    local.add(Count::cut, usize::from(live && made.is_none()));
                }
                if let Some(child) = made {
                    out.push(child);
                }
            }
            parent += 1;
        }
        let end = now();
        nanos[0] += since(begin, ready);
        nanos[1] += since(ready, checked);
        nanos[2] += since(checked, end);
    }
    if timing {
        for (phase, nanos) in [Phase::setup, Phase::check, Phase::children].into_iter().zip(nanos) {
            probe::add_nanos(phase, nanos);
        }
    }
    Ok(out)
}

/// Return whether the child is live or finishes with enough quality.
fn count_child<P>(
    settings: &CheckedSettings,
    state: raphael_sim::SimulationState,
    shared: &SharedAction<P>,
    min_upper: i32,
    local: &mut Local,
) -> bool {
    use crate::actions::use_action_combo;
    let sim = &settings.simulator_settings;
    let is_short = shared.change().is_none();
    local.add(if is_short { Count::short } else { Count::kept }, 1);
    if shared.is_fast(settings, state) {
        local.add(Count::fast, 1);
        return true;
    }
    let [error, dead, low, finish, live] = if is_short {
        [
            Count::short_error,
            Count::short_dead,
            Count::short_finish_low,
            Count::short_finish,
            Count::short_live,
        ]
    } else {
        [
            Count::slow_error,
            Count::slow_dead,
            Count::slow_finish_low,
            Count::slow_finish,
            Count::slow_live,
        ]
    };
    let (kind, live) = match use_action_combo(settings, state, shared.action()) {
        Err(_) => (error, false),
        Ok(x) if !x.is_final(sim) => (live, true),
        Ok(x) if x.progress < sim.max_progress => (dead, false),
        Ok(x) if i32::from(x.quality.min(sim.max_quality)) < min_upper => (low, false),
        Ok(_) => (finish, true),
    };
    local.add(kind, 1);
    live
}

/// Count the blocks where the check drops all states, and those where one lookup for the best value
/// of each field shows it. The orders are the one of the search, by progress and then CP, and by CP
/// and then progress.
fn count_run<L: PendingLabel, P: FrozenBound>(
    settings: &CheckedSettings,
    run: &[L],
    actions: &[SharedAction<P>],
    min_upper: i32,
    local: &mut Local,
) {
    local.add(Count::runs, 1);
    if !actions.iter().any(|a| a.change().is_some()) {
        local.add(Count::short_runs, 1);
        local.add(Count::short_labels, run.len());
        return;
    }
    local.add(Count::actions, actions.len());
    let max_cp = i32::from(settings.max_cp());
    let max_progress = i32::from(settings.max_progress());
    let max_quality = i32::from(settings.max_quality());
    let mut states: Vec<_> = run.iter().map(L::state).collect();
    let orders = [
        [Count::blocks0, Count::dropped0, Count::dropped_low0, Count::corner0],
        [Count::blocks1, Count::dropped1, Count::dropped_low1, Count::corner1],
        [Count::blocks2, Count::dropped2, Count::dropped_low2, Count::corner2],
    ];
    let mut blocks = Vec::new();
    for (order, [all, dropped, dropped_low, corner]) in orders.into_iter().enumerate() {
        match order {
            1 => states.sort_by_key(|s| (s.progress, s.cp)),
            2 => states.sort_by_key(|s| (s.cp, s.progress)),
            _ => {}
        }
        StateBlock::fill(&mut blocks, &states, |state| *state, actions);
        for change in actions.iter().filter_map(SharedAction::change) {
            let Some(frozen) = &change.frozen else {
                continue;
            };
            let mut whole = Best::new();
            for (block, lanes) in blocks.iter().zip(states.chunks(StateBlock::LEN)) {
                let after = block.after(change, max_cp);
                let uppers = frozen.upper(after).to_array();
                let mut best = Best::new();
                let (mut none, mut none_low) = (true, true);
                for (i, &upper) in uppers.iter().enumerate().take(lanes.len()) {
                    let lane = [
                        after.cp,
                        after.durability,
                        after.progress,
                        after.quality,
                        after.unreliable_quality,
                    ]
                    .map(|x| x.to_array()[i]);
                    let [cp, _, progress, quality, _] = lane;
                    let unpaid = cp < 0;
                    let finished = !unpaid && progress >= max_progress;
                    if order == 0 {
                        local.add(Count::lanes, 1);
                        local.add(Count::unpaid, usize::from(unpaid));
                        local.add(Count::finished, usize::from(finished));
                    }
                    if unpaid {
                        continue;
                    }
                    if finished {
                        none = false;
                        let low = quality.min(max_quality) < min_upper;
                        none_low &= low;
                        best.blocked |= !low;
                    } else {
                        none &= upper < min_upper;
                        none_low &= upper < min_upper;
                        best.add(lane);
                    }
                }
                let shown = best.is_low(frozen, min_upper);
                local.add(all, 1);
                local.add(dropped, usize::from(none));
                local.add(dropped_low, usize::from(none_low));
                local.add(corner, usize::from(shown));
                local.add(Count::corner_wrong, usize::from(shown && !none_low));
                whole.join(&best);
            }
            if order == 0 {
                local.add(Count::run_blocks, blocks.len());
                let shown = whole.is_low(frozen, min_upper);
                local.add(Count::run_corner, if shown { blocks.len() } else { 0 });
            }
        }
    }
}

/// The best value of each field of some states.
struct Best {
    fields: Option<[i32; 5]>,
    /// One of the states finishes with enough quality.
    blocked: bool,
}

impl Best {
    fn new() -> Self {
        Self {
            fields: None,
            blocked: false,
        }
    }

    fn add(&mut self, state: [i32; 5]) {
        self.fields = Some(self.fields.map_or(state, |best| {
            std::array::from_fn(|i| best[i].max(state[i]))
        }));
    }

    fn join(&mut self, other: &Self) {
        if let Some(fields) = other.fields {
            self.add(fields);
        }
        self.blocked |= other.blocked;
    }

    fn is_low<P: FrozenBound>(&self, frozen: &P, min_upper: i32) -> bool {
        let Some(fields) = self.fields else {
            return !self.blocked;
        };
        let [cp, durability, progress, quality, unreliable_quality] = fields.map(i32x8::splat);
        let states = States {
            cp,
            durability,
            progress,
            quality,
            unreliable_quality,
        };
        !self.blocked && frozen.upper(states).to_array()[0] < min_upper
    }
}

/// Clear the bit of the action in `kept` for each state that cannot pay for the action or that
/// the table excludes.
#[inline]
fn check<F: FrozenBound>(
    settings: &CheckedSettings,
    blocks: &mut [StateBlock],
    index: usize,
    change: &StateChange<F>,
    frozen: &F,
    uppers: &mut [i32x8],
    min_upper: i32,
) {
    let max_cp = i32::from(settings.max_cp());
    let max_progress = i32x8::splat(settings.max_progress().into());
    let keep_finished = i32x8::splat(match F::FINISHED {
        Finished::Keep => -1,
        Finished::Drop => 0,
    });
    for (block, uppers) in blocks.iter_mut().zip(uppers) {
        let states = block.after(change, max_cp);
        *uppers = frozen.upper(states);
        let unpaid = states.cp.simd_lt(i32x8::ZERO);
        let unfinished = states.progress.simd_lt(max_progress);
        let below = uppers.simd_lt(i32x8::splat(min_upper));
        let dropped = unpaid | unfinished.blend(below, !keep_finished);
        for (kept, dropped) in block.kept.iter_mut().zip(dropped.to_array()) {
            *kept &= !(u64::from(dropped != 0) << index);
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

                fn freeze(self, _: Effects, _: NonZeroU8) -> Option<Self> {
                    Some(self)
                }
            }

            impl FrozenBound for $name {
                const FINISHED: Finished = $finished;

                fn upper(&self, _: States) -> i32x8 {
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
            let frozen = change.frozen.as_ref().unwrap();
            let mut uppers = [i32x8::ZERO];
            check(
                &settings,
                &mut blocks,
                index,
                change,
                frozen,
                &mut uppers,
                MIN_UPPER,
            );
            let high = upper >= MIN_UPPER;
            let expected = [false, high, high, T::Frozen::FINISHED == Finished::Keep];
            for (i, expected) in expected.into_iter().enumerate() {
                let dropped = u64::from(!expected) << index;
                assert_eq!(blocks[0].kept[i], before[i] & !dropped, "{upper} {i}");
            }
        }
    }
}
