//! A second projection with exact durability, buff timers and step count.
//! Dropping quality removes constraints. For any nonnegative price p a
//! legal suffix earns at most p*CP + max(sum(progress - p*CP_spent)).
//! A clipped refund only decreases the CP available on a real path.
use super::*;
use crate::tropical::{TABLE_BYTES, graph::NodeId};
use dp_tables::{
    memory::{map_bytes, vec_bytes},
    reach::{self, Merged},
    strip::Strip,
    table::{self, End, Layout, Move, MoveOf, Row, Rules, Values},
};
use raphael_sim::{Effects, SpecialQualityState, TricksOfTheTrade};
use rustc_hash::FxHashMap;
use std::num::{NonZeroU16, TryFromIntError};
use tropical_algebra::MaxPlus;
use wide::i32x4;

type Key = (u16, Effects);
/// The state after the craft. No other state has a durability of 0.
const END: Key = (0, Effects::new());

fn key(s: SimulationState) -> Key {
    // `Graph::compile` allows quality in every state, so `Forbidden` would only duplicate rows.
    let effects = s
        .effects
        .strip_quality_effects()
        .with_special_quality_state(SpecialQualityState::Normal);
    (s.durability, effects)
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
struct Edge {
    steps: NonZeroU16,
    /// The node of `END` if the action ends the craft.
    child: NodeId,
    gain: u16,
    cp: i32,
}

pub(super) struct Table {
    target: u16,
    index: FxHashMap<Key, Row>,
    values: Values<MaxPlus<i32x4>>,
    price: i32x4,
}

struct Graph {
    index: FxHashMap<Key, NodeId>,
    rows: Vec<Vec<Edge>>,
}
impl Graph {
    fn compile(settings: CheckedSettings, stop: &AtomicFlag) -> Result<Self, BoundError> {
        const CP: u16 = 2000;
        let sim = &settings.simulator_settings;
        let mut todo = vec![key(SimulationState::new(sim))];
        let mut index = FxHashMap::default();
        index.insert(todo[0], NodeId(0));
        let mut rows = vec![];
        let mut settings = *settings;
        settings.simulator_settings.max_progress = u16::MAX;
        // The simulator limits CP to `max_cp`, so leave room for the CP that Tricks restores.
        settings.simulator_settings.max_cp = CP + TricksOfTheTrade::CP_RESTORE;
        while rows.len() < todo.len() {
            if stop.is_set() {
                return Err(BoundError::Interrupted);
            }
            if todo.len() > NODE_LIMIT {
                return Err(BoundError::Unavailable);
            }
            let node = todo[rows.len()];
            if node == END {
                rows.push(vec![]);
                continue;
            }
            let (durability, effects) = node;
            // Remove only guards on dropped fields. Both free touches
            // have the same timing but complementary Expedience guards.
            let mut s = SimulationState {
                cp: CP,
                durability,
                progress: 0,
                quality: 0,
                unreliable_quality: 0,
                effects: effects
                    .with_inner_quiet(10)
                    .with_quick_innovation_available(true),
            };
            let mut edges = vec![];
            for via in FULL_SEARCH_ACTIONS {
                s.effects
                    .set_expedience(via == ActionCombo::Single(Action::DaringTouch));
                let Ok(after) = use_action_combo(&settings, s, via) else {
                    continue;
                };
                let after_key = if after.durability == 0 || after.progress == u16::MAX {
                    END
                } else {
                    key(after)
                };
                let child = *index.entry(after_key).or_insert_with(|| {
                    todo.push(after_key);
                    NodeId(todo.len() - 1)
                });
                edges.push(Edge {
                    steps: NonZeroU16::new(via.steps().into()).expect("an action is a step"),
                    child,
                    gain: after.progress,
                    cp: i32::from(CP) - i32::from(after.cp),
                });
            }
            edges.sort_unstable();
            edges.dedup();
            rows.push(edges);
        }
        Ok(Self { index, rows })
    }
}

// If Horizon has no bound, or its bound allows no length up to the default horizon,
// evaluate the same graph without a step limit. A progress shortfall excludes a completion at
// *every* quality, so `Excluded` means that no macro of any length completes the craft.
pub(super) fn check_progress(
    settings: CraftSettings,
    stop: &AtomicFlag,
    stats: &mut Statistics,
) -> Result<Verdict, BoundError> {
    let sim = &settings.simulator_settings;
    let Graph { rows, index } = Graph::compile(*settings, stop)?;
    let mut credit = vec![0; rows.len()];
    for ((_, effects), &NodeId(id)) in &index {
        credit[id] =
            i32::from(TricksOfTheTrade::CP_RESTORE) * i32::from(effects.heart_and_soul_available());
    }
    let limit = i32::from(sim.max_cp) + credit[0];
    let mut moves = Vec::with_capacity(rows.len());
    for (row, &credit_before) in rows.into_iter().zip(&credit) {
        let row = row.iter().map(|e| {
            // A refund of at most twenty CP consumes the corresponding
            // credit. Ignoring clipping can only increase available CP.
            let start = credit_before + e.cp.max(0);
            let delay = e.cp + credit_before - credit[e.child.0];
            Ok(reach::Move {
                child: e.child,
                gain: e.gain,
                delay: delay.try_into()?,
                start: start.try_into()?,
            })
        });
        let row: Result<Vec<_>, TryFromIntError> = row.collect();
        moves.push(row.map_err(|_| BoundError::Unavailable)?);
    }
    // Every row is its own group.
    let rows = moves.iter().enumerate();
    let merged = Merged::new(rows.map(|(id, row)| (NodeId(id), id, row.iter().copied())));
    let target = sim.max_progress.into();
    let reaches = merged.reaches(target, limit as usize, TABLE_BYTES, stop)?;
    // `reaches` can stop before it has filled all of these.
    let cells = moves.len() * (limit as usize + 1);
    stats.bound_values = stats.bound_values.saturating_add(cells);
    Ok(if reaches {
        Verdict::Unknown
    } else {
        Verdict::Excluded
    })
}

/// The moves of the graph at four prices of CP.
struct StepMoves {
    rows: Vec<Vec<Edge>>,
    price: i32x4,
}

impl Rules for StepMoves {
    type Value = MaxPlus<i32x4>;

    // Permit stopping early. Real paths can finish on a
    // durability-breaking synthesis but cannot continue.
    const LEAST: Self::Value = MaxPlus(i32x4::ZERO);
    const MOST: Self::Value = MaxPlus(i32x4::new([i32::MAX / 2; 4]));

    // Every cell already allows a walk to stop.
    fn end(&self, _: usize) -> Option<Self::Value> {
        None
    }

    fn bytes(&self) -> usize {
        vec_bytes(&self.rows) + self.rows.iter().map(vec_bytes).sum::<usize>()
    }

    fn moves(&self, NodeId(id): NodeId) -> impl Iterator<Item = MoveOf<Self>> {
        self.rows[id].iter().map(|e| {
            let value = i32x4::splat(i32::from(e.gain)) - self.price * i32x4::splat(e.cp);
            Move {
                child: e.child,
                gain: 0,
                delay: e.steps,
                start: e.steps.get(),
                end: End::Forbidden,
                weight: MaxPlus(value),
            }
        })
    }
}

impl Table {
    pub(super) fn build(
        settings: HorizonSettings,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Self, BoundError> {
        let Graph { rows, index } = Graph::compile(*settings, stop)?;
        let sim = &settings.simulator_settings;
        // Policy only. Include free CP and prices up to one base
        // progress per eight CP. Any nonnegative vector is safe.
        let base = i32::from(sim.base_progress);
        let price = i32x4::new([0, base / 32, base / 16, base / 8]);
        let layers = usize::from(DEFAULT_HORIZON) + 1;
        let layout = Layout::everything(rows.len(), Strip::first(1), layers);
        let table = table::Table::new(StepMoves { rows, price }, layout);
        let values = table.fill(stop).map_err(|(error, _)| error)?;
        let layout = values.layout();
        stats.bound_values += 4 * layout.cells();
        let rows = (index.into_iter()).map(|(key, node)| (key, layout.row(node)));
        Ok(Self {
            target: sim.max_progress,
            index: rows.collect(),
            values,
            price,
        })
    }

    pub(super) fn bytes(&self) -> usize {
        map_bytes(&self.index) + self.values.bytes()
    }

    /// One upper bound for each price, or `None` if the table does not cover the state.
    pub(super) fn upper(&self, s: SimulationState, k: u8) -> Option<[i32; 4]> {
        let k = usize::from(k);
        if k >= self.values.count() {
            return None;
        }
        let &row = self.index.get(&key(s))?;
        let cp = i32x4::splat(i32::from(s.cp));
        let MaxPlus(value) = self.values.read(k, row, 0);
        Some((value + self.price * cp).to_array())
    }

    pub(super) fn allows(&self, s: SimulationState, k: u8) -> bool {
        let missing = i32::from(self.target.saturating_sub(s.progress));
        self.upper(s, k)
            .is_none_or(|upper| upper.into_iter().all(|v| v >= missing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SolverSettings;
    use crate::tropical::tests::settings;
    use Action::*;

    fn exact(settings: SolverSettings, state: SimulationState, k: u8, table: &Table) -> u16 {
        if state.is_final(&settings.simulator_settings) || k == 0 {
            return state.progress;
        }
        let mut best = state.progress;
        for via in FULL_SEARCH_ACTIONS {
            if via.steps() <= k
                && let Ok(child) = use_action_combo(&settings, state, via)
            {
                best = best.max(exact(settings, child, k - via.steps(), table));
            }
        }
        for upper in table.upper(state, k).unwrap() {
            assert!(
                upper >= i32::from(best - state.progress),
                "{state:?} {k} {best} {upper}"
            );
        }
        best
    }

    #[test]
    fn every_price_covers_exact_progress_after_any_prefix() {
        let stop = AtomicFlag::new();
        for actions in [
            &[
                BasicSynthesis,
                CarefulSynthesis,
                Veneration,
                Groundwork,
                WasteNot,
                Manipulation,
                MasterMend,
            ][..],
            &[
                BasicTouch,
                CarefulSynthesis,
                PrudentSynthesis,
                TrainedPerfection,
                TricksOfTheTrade,
                HeartAndSoul,
                IntensiveSynthesis,
                MuscleMemory,
                QuickInnovation,
            ][..],
            &[
                RapidSynthesis,
                HastyTouch,
                DaringTouch,
                StellarSteadyHand,
                Groundwork,
                DelicateSynthesis,
            ][..],
            &[
                TrainedEye,
                BasicTouch,
                BasicSynthesis,
                MuscleMemory,
                Veneration,
                Manipulation,
            ][..],
        ] {
            let mut s = settings(actions);
            if actions.contains(&StellarSteadyHand) {
                s.simulator_settings.stellar_steady_hand_charges = 1;
            }
            s.simulator_settings.max_durability = 25;
            s.simulator_settings.max_progress = 900;
            let t = Table::build(
                HorizonSettings::new(CraftSettings::new(s).unwrap()),
                &stop,
                &mut Statistics::default(),
            )
            .unwrap();
            for cp in [0, 7, 18, 86, 164, 165, 275] {
                let mut state = SimulationState::new(&s.simulator_settings);
                state.cp = cp;
                let achieved = exact(s, state, 6, &t);
                if achieved > 0 {
                    let mut probe = s;
                    probe.simulator_settings.max_cp = cp;
                    probe.simulator_settings.max_progress = achieved;
                    // The exact walk may have used a clipped refund. Lifting
                    // the clip never justifies declaring it impossible.
                    let verdict = check_progress(
                        CraftSettings::new(probe).unwrap(),
                        &stop,
                        &mut Statistics::default(),
                    );
                    assert_eq!(verdict.unwrap(), Verdict::Unknown);
                }
            }
        }
    }

    // Without a price on CP, the bound is exact when no action depends on what the table drops.
    #[test]
    fn a_free_price_gives_the_exact_progress_with_enough_cp() {
        let mut s = settings(&[
            BasicSynthesis,
            Veneration,
            Groundwork,
            WasteNot,
            Manipulation,
            HeartAndSoul,
            IntensiveSynthesis,
        ]);
        s.simulator_settings.max_cp = 1000;
        s.simulator_settings.max_durability = 25;
        s.simulator_settings.max_progress = u16::MAX;
        let checked = CraftSettings::new(s).unwrap();
        let stop = AtomicFlag::new();
        let table = Table::build(
            HorizonSettings::new(checked),
            &stop,
            &mut Statistics::default(),
        )
        .unwrap();
        let state = SimulationState::new(&s.simulator_settings);
        for k in 0..=7 {
            let achieved = exact(s, state, k, &table);
            assert_eq!(
                table.upper(state, k).unwrap()[0],
                i32::from(achieved),
                "{k}"
            );
        }
    }

    #[test]
    fn progress_shortfall_requires_a_global_upper_bound() {
        let mut s = settings(&[BasicSynthesis, CarefulSynthesis, BasicTouch]);
        s.simulator_settings.max_cp = 14;
        s.simulator_settings.max_durability = 20;
        s.simulator_settings.base_progress = 100;
        let stop = AtomicFlag::new();
        for (target, verdict) in [
            (240, Verdict::Unknown),
            (360, Verdict::Unknown),
            (361, Verdict::Excluded),
        ] {
            s.simulator_settings.max_progress = target;
            assert_eq!(
                check_progress(
                    CraftSettings::new(s).unwrap(),
                    &stop,
                    &mut Statistics::default()
                )
                .unwrap(),
                verdict
            );
        }
    }
}
