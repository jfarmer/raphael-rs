//! A bound that counts whole repairs.
//!
//! The other bound pays for durability at the price of the cheapest repair, so it can buy a part of
//! a repair. Here R counts the units that repairs restore. A state that buys a set of repairs with
//! `c` CP and `u` units has the budget `C^(cp - c) D^units R^u`. For a fixed set this is a monomial
//! in CP and durability only, so its bound is the least one over the tables of all prices. The bound
//! of the state is the largest one over the sets that it can pay for.
use super::{
    Bound, BuiltBound, PlannedBound,
    model::{Account, Budget, Potential, Price},
    schedule::{Place, Schedule},
    table::{Lookup, Table},
};
use crate::tropical::contour::{Label, policy};
use crate::tropical::graph::{LossLevel, NodeId, WorstCase};
use crate::tropical::layer::PendingLabel;
use crate::tropical::repair::{Repair, whole_repairs};
use crate::tropical::state_block::States;
use crate::tropical::{CraftSettings, Statistics};
use crate::{AtomicFlag, SolverException};
use raphael_sim::*;
use rayon::prelude::*;
use wide::{CmpLt, i32x8};

/// For the experiment: a setting from the environment of the process or of the build.
pub(in crate::tropical) fn setting(name: &str, built: Option<&str>, default: i32) -> i32 {
    (std::env::var(name).ok().as_deref().or(built)).map_or(default, |value| value.parse().unwrap())
}

/// Whether the pair is read when a label is taken and not when it is generated.
pub(in crate::tropical) fn lazy() -> bool {
    static LAZY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LAZY.get_or_init(|| setting("LAZY", option_env!("LAZY"), 1) == 1)
}

const COUNT: bool = option_env!("COUNT").is_some();
/// The setups and the states that were compared with the pair.
pub(in crate::tropical) static READS: [std::sync::atomic::AtomicUsize; 2] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

fn count(index: usize, n: usize) {
    if COUNT {
        READS[index].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The list of sets for each CP would be long above this. No real crafter has more than 800 CP.
const MAX_CP: u16 = 1500;

/// The most CP that repairs can cost. Tricks of the Trade can pay for a later repair.
pub(super) fn most_repair_cp(sim: &Settings) -> i32 {
    i32::from(sim.max_cp) + i32::from(TricksOfTheTrade::CP_RESTORE)
}

pub(in crate::tropical) struct PlannedRepairs([PlannedBound; 2]);

impl PlannedRepairs {
    /// Return `None` if a table does not fit or if there are no repairs.
    pub(in crate::tropical) fn new(
        settings: CraftSettings,
        stop: &AtomicFlag,
    ) -> Result<Option<Self>, SolverException> {
        let sim = &settings.simulator_settings;
        let repairs = Repair::options(sim).into_iter().flatten();
        if sim.max_cp > MAX_CP || !repairs.into_iter().any(|repair| repair.units > 0) {
            return Ok(None);
        }
        let [low, high] = policy::REPAIR_PRICES.map(Price::WholeRepairs);
        let graphs = &mut Vec::new();
        let planned = Self([
            PlannedBound::with_price(settings, low, graphs, stop)?,
            PlannedBound::with_price(settings, high, graphs, stop)?,
        ]);
        Ok(planned.work().map(|_| planned))
    }

    pub(in crate::tropical) fn work(&self) -> Option<u64> {
        let Self([low, high]) = self;
        Some(low.work()?.saturating_add(high.work()?))
    }

    pub(in crate::tropical) fn bytes(&self) -> usize {
        self.0.iter().map(PlannedBound::bytes).sum()
    }

    pub(in crate::tropical::contour) fn build(
        self,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Option<RepairBound>, SolverException> {
        log::info!(
            "beam pair: {:.0} M updates",
            self.work().unwrap_or(0) as f64 / 1e6
        );
        let Self([low, high]) = self;
        let settings = low.settings();
        let (BuiltBound::Table(low), _) = low.build(stop, stats)? else {
            return Ok(None);
        };
        let (BuiltBound::Table(high), _) = high.build(stop, stats)? else {
            return Ok(None);
        };
        Ok(Some(RepairBound::new(settings, low, high)))
    }
}

/// What a set of repairs adds to the budget of the low and of the high price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gains {
    low: i32,
    high: i32,
}

pub(in crate::tropical::contour) struct RepairBound {
    low: Bound,
    high: Bound,
    /// For each CP, the sets that it can pay for and that no other one beats at both prices. The low
    /// gains fall and the high ones rise.
    sets: Vec<Box<[Gains]>>,
    swapped: Option<super::swapped::Swapped>,
}

fn useful_sets(sets: &[Repair], low: Budget, high: Budget) -> Box<[Gains]> {
    let mut gains: Vec<_> = (sets.iter())
        .map(|&set| Gains {
            low: low.gain(set),
            high: high.gain(set),
        })
        .collect();
    gains.sort_unstable_by_key(|gains| std::cmp::Reverse((gains.low, gains.high)));
    let mut most = i32::MIN;
    gains.retain(|gains| {
        let useful = gains.high > most;
        most = most.max(gains.high);
        useful
    });
    gains.into()
}

/// One table with everything that is the same for all sets of repairs of a state.
struct Reader<'a> {
    table: &'a Table,
    budget: Budget,
    place: Place,
    scaled: i32,
    demand: i32,
    earned: u32,
}

impl Reader<'_> {
    /// The bound if the repairs add `gain`, or -1 if the state cannot finish.
    #[inline]
    fn read(&self, gain: i32) -> i32 {
        let Potential { phase, offset } = self.place.potential;
        let layer = self.budget.layer_of(self.scaled + gain);
        // Tricks of the Trade can pay for a repair later, and then up to 20 CP are missing here.
        // Every repair restores more than that is worth, so a budget below this is never enough.
        if layer < self.budget.min_live_cost(phase) {
            return -1;
        }
        let cell = Lookup {
            row: self.place.row,
            demand: self.demand as usize,
            earned: self.earned,
        };
        (self.table.read((layer + offset) as usize, cell)).map_or(-1, |value| value as i32)
    }
}

/// The largest value over `sets` of the lesser of both tables, or -1 if it is below `min_upper`. The
/// low table falls along `sets` and the high one rises, so this is where they cross.
#[inline]
fn largest(sets: &[Gains], low: &Reader<'_>, high: &Reader<'_>, min_upper: i32) -> i32 {
    let (mut first, mut last) = (0, sets.len());
    let mut best = -1;
    while first < last {
        let middle = usize::midpoint(first, last);
        let (a, b) = (low.read(sets[middle].low), high.read(sets[middle].high));
        // The low table is at most `a` after this set, and the high one at most `b` before it.
        if a.max(b) < min_upper {
            return -1;
        }
        best = best.max(a.min(b));
        if a > b {
            first = middle + 1;
        } else {
            last = middle;
        }
    }
    best
}

/// The parts of a table that depend only on the effects.
struct FrozenTable<'a> {
    bound: &'a Bound,
    account: Account,
    by_loss: [Option<Place>; LossLevel::COUNT],
    progress_needed: i32,
}

impl<'a> FrozenTable<'a> {
    fn new(
        bound: &'a Bound,
        effects: Effects,
        levels: [Option<NodeId>; LossLevel::COUNT],
    ) -> Option<Self> {
        let frozen = bound.freeze_nodes(effects, levels)?;
        Some(Self {
            bound,
            account: frozen.account,
            by_loss: frozen.by_loss,
            progress_needed: frozen.progress_needed,
        })
    }

    fn schedule(&self) -> &'a Schedule {
        self.bound.table.schedule()
    }

    #[inline]
    fn reader(&self, place: Place, scaled: i32, demand: i32, earned: u32) -> Reader<'a> {
        Reader {
            table: &self.bound.table,
            budget: self.schedule().budget,
            place,
            scaled,
            demand,
            earned,
        }
    }
}

pub(in crate::tropical) struct FrozenRepairs<'a> {
    low: FrozenTable<'a>,
    high: FrozenTable<'a>,
    sets: &'a [Box<[Gains]>],
    /// The CP that Tricks of the Trade can still add.
    heart_cp: i32,
    max_progress: i32,
}

impl RepairBound {
    fn new(settings: CraftSettings, low: Bound, high: Bound) -> Self {
        let sim = &settings.simulator_settings;
        let most = most_repair_cp(sim);
        let all = whole_repairs(sim, most);
        let budgets = [&low, &high].map(|bound| bound.table.schedule().budget);
        let mut sets = Vec::with_capacity(most as usize + 1);
        for cp in 0..=most {
            let affordable = &all[..all.partition_point(|set| set.cp <= cp)];
            sets.push(useful_sets(affordable, budgets[0], budgets[1]));
        }
        let mut this = Self {
            low,
            high,
            sets,
            swapped: None,
        };
        let columns = setting("SWAPPED", option_env!("SWAPPED"), 0);
        if columns > 0 {
            let nodes = &this.low.nodes;
            let graph = super::schedule::Graph::compile(
                *settings,
                &AtomicFlag::new(),
                nodes.relaxation,
                policy::GRAPH_LIMIT,
            )
            .unwrap();
            let live: Vec<_> = (this.low.table.schedule().places.iter())
                .map(Option::is_some)
                .collect();
            let demand = budgets[0].demand(i32::from(sim.max_progress)) as usize;
            let rows = live.iter().filter(|&&live| live).count();
            let cells = (demand + 1) * rows * 3 * (columns as usize + 1);
            if cells > 5 << 30 {
                log::info!(
                    "beam swapped table: too large, {rows} rows, {} MiB",
                    cells >> 19
                );
                return this;
            }
            let root = this.upper(SimulationState::new(sim), 0).unwrap_or(0);
            let most = root.min(sim.max_quality.into()) + 1;
            this.swapped = Some(super::swapped::Swapped::build(
                graph,
                &live,
                budgets[0],
                most,
                columns as usize,
            ));
        }
        this
    }

    pub(in crate::tropical::contour) fn bytes(&self) -> usize {
        self.low.bytes() + self.high.bytes()
    }

    /// Return `None` if a table has no row for `effects`.
    pub(in crate::tropical::contour) fn freeze(
        &self,
        effects: Effects,
    ) -> Option<FrozenRepairs<'_>> {
        count(0, 1);
        // The graph depends only on the settings and the relaxation, so equal relaxations give equal
        // nodes.
        let low = self.low.nodes.find_levels(effects);
        let high = if self.low.nodes.relaxation == self.high.nodes.relaxation {
            low
        } else {
            self.high.nodes.find_levels(effects)
        };
        let heart = effects.heart_and_soul_available() || effects.heart_and_soul_active();
        Some(FrozenRepairs {
            low: FrozenTable::new(&self.low, effects, low)?,
            high: FrozenTable::new(&self.high, effects, high)?,
            sets: &self.sets,
            heart_cp: i32::from(TricksOfTheTrade::CP_RESTORE) * i32::from(heart),
            max_progress: self.low.nodes.settings.max_progress().into(),
        })
    }

    pub(in crate::tropical::contour) fn spread(&self) {
        if let Some(swapped) = &self.swapped {
            swapped.spread();
        }
    }

    /// Lower the bounds of `labels`, which are sorted by their effects, and drop those below
    /// `min_upper`.
    pub(in crate::tropical::contour) fn lower_all(&self, labels: &mut Vec<Label>, min_upper: i32) {
        if let Some(swapped) = &self.swapped {
            let kept: Vec<_> = (labels.par_iter())
                .map(|label| swapped.may_reach(label, min_upper))
                .collect();
            let mut kept = kept.into_iter();
            labels.retain(|_| kept.next().unwrap());
            return;
        }
        labels.par_chunks_mut(1024).for_each(|labels| {
            for run in labels.chunk_by_mut(|a, b| a.effects() == b.effects()) {
                let Some(frozen) = self.freeze(run[0].effects()) else {
                    continue;
                };
                for block in run.chunks_mut(8) {
                    let mut uppers = [-1; 8];
                    for (upper, label) in uppers.iter_mut().zip(&*block) {
                        *upper = label.upper.into();
                    }
                    let states = States::new(block.iter().map(PendingLabel::state));
                    let lowered = frozen
                        .lower(states, i32x8::new(uppers), min_upper)
                        .to_array();
                    for (label, upper) in block.iter_mut().zip(lowered) {
                        label.upper = upper.max(0) as u16;
                    }
                }
            }
        });
        labels.retain(|label| i32::from(label.upper) >= min_upper);
    }

    /// Return `None` if the state cannot finish or if its bound is below `min_upper`.
    pub(in crate::tropical::contour) fn upper(
        &self,
        s: SimulationState,
        min_upper: i32,
    ) -> Option<u32> {
        let Some(frozen) = self.freeze(s.effects) else {
            return Some(self.low.table.schedule().scale.target.into());
        };
        let states = States::new(std::iter::once(s));
        let value = frozen
            .lower(
                states,
                i32x8::new([i32::MAX, -1, -1, -1, -1, -1, -1, -1]),
                min_upper,
            )
            .to_array()[0];
        u32::try_from(value).ok()
    }
}

impl FrozenRepairs<'_> {
    /// The lesser of `uppers` and this bound, which is -1 if a state cannot finish. Values below
    /// `min_upper` can be any others below it.
    #[inline]
    pub(in crate::tropical::contour) fn lower(
        &self,
        states: States,
        uppers: i32x8,
        min_upper: i32,
    ) -> i32x8 {
        let Self { low, high, .. } = self;
        let target = i32::from(low.schedule().scale.target);
        if uppers.simd_lt(i32x8::splat(min_upper)).all() {
            return uppers;
        }
        let prepare = |table: &FrozenTable<'_>| {
            let budget = table.schedule().budget;
            let need = i32x8::splat(table.progress_needed) - states.progress;
            (
                budget
                    .scaled(states.cp, states.durability, table.account)
                    .to_array(),
                budget.demand(need).to_array(),
            )
        };
        let (scaled_low, demand_low) = prepare(low);
        let (scaled_high, demand_high) = prepare(high);
        let [cp, progress, quality, unreliable] = [
            states.cp,
            states.progress,
            states.quality,
            states.unreliable_quality,
        ]
        .map(i32x8::to_array);
        let samples = low.bound.nodes.loss_samples;
        let uppers = uppers.to_array();
        count(
            1,
            uppers.iter().filter(|&&upper| upper >= min_upper).count(),
        );
        i32x8::new(std::array::from_fn(|i| {
            // The caller does not use the values of the states that cannot pay or are finished.
            if uppers[i] < min_upper || cp[i] < 0 || progress[i] >= self.max_progress {
                return uppers[i];
            }
            let sets = &self.sets[(cp[i] + self.heart_cp) as usize];
            let value = |case: WorstCase| {
                let loss = case.loss().index();
                let (Some(low_place), Some(high_place)) = (low.by_loss[loss], high.by_loss[loss])
                else {
                    return target;
                };
                let earned = case.earned(quality[i] as u32);
                largest(
                    sets,
                    &low.reader(low_place, scaled_low[i], demand_low[i], earned),
                    &high.reader(high_place, scaled_high[i], demand_high[i], earned),
                    min_upper,
                )
            };
            uppers[i].min(WorstCase::split(unreliable[i] as u32, samples).least(value))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tropical::tests::settings;
    use rand::{Rng, SeedableRng, rngs::StdRng};

    #[test]
    fn the_search_finds_the_best_set_of_repairs() {
        let mut rng = StdRng::seed_from_u64(1);
        let mut checked = 0;
        for (charges, adversarial) in [(0, false), (1, false), (0, true)] {
            let mut settings = settings(&[]);
            let sim = &mut settings.simulator_settings;
            sim.max_cp = 330;
            sim.max_durability = 45;
            sim.max_progress = 2200;
            sim.max_quality = 20_000;
            sim.base_progress = 200;
            sim.base_quality = 200;
            sim.job_level = 100;
            sim.allowed_actions = ActionMask::regular();
            sim.stellar_steady_hand_charges = charges;
            sim.adversarial = adversarial;
            let sim = *sim;
            let stop = AtomicFlag::new();
            let settings = CraftSettings::new(settings).unwrap();
            let planned = PlannedRepairs::new(settings, &stop).unwrap().unwrap();
            let bound = planned.build(&stop, &mut Statistics::default());
            let bound = bound.unwrap().unwrap();
            let all = whole_repairs(&sim, most_repair_cp(&sim));
            for _ in 0..3000 {
                let mut state = SimulationState::new(&sim);
                for _ in 0..rng.random_range(0..20) {
                    let action = crate::actions::FULL_SEARCH_ACTIONS
                        [rng.random_range(0..crate::actions::FULL_SEARCH_ACTIONS.len())];
                    if let Ok(after) = crate::actions::use_action_combo(&settings, state, action)
                        && !after.is_final(&sim)
                    {
                        state = after;
                    }
                }
                let Some(frozen) = bound.freeze(state.effects) else {
                    continue;
                };
                let value = |case: WorstCase| {
                    let loss = case.loss().index();
                    let readers = [&frozen.low, &frozen.high].map(|table| {
                        let budget = table.schedule().budget;
                        let need = table.progress_needed - i32::from(state.progress);
                        let (cp, durability) = (state.cp.into(), state.durability.into());
                        table.by_loss[loss].map(|place| {
                            table.reader(
                                place,
                                budget.scaled::<i32>(cp, durability, table.account),
                                budget.demand(need),
                                case.earned(state.quality),
                            )
                        })
                    });
                    let [Some(low), Some(high)] = readers else {
                        return sim.max_quality.into();
                    };
                    let cp = i32::from(state.cp) + frozen.heart_cp;
                    (all.iter().take_while(|set| set.cp <= cp))
                        .map(|&set| {
                            let low = low.read(low.budget.gain(set));
                            low.min(high.read(high.budget.gain(set)))
                        })
                        .max()
                        .unwrap()
                };
                let samples = bound.low.nodes.loss_samples;
                let expected = WorstCase::split(state.unreliable_quality, samples).least(value);
                assert_eq!(bound.upper(state, 0), u32::try_from(expected).ok());
                checked += usize::from(expected >= 0);
            }
        }
        assert!(checked > 1000, "{checked}");
    }
}
