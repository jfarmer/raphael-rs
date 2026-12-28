//! The relaxation keeps exact macro length and the last progress action.
//! CP, spent durability and the opportunity cost of a repair get separate prices.
//! So does each use of Heart and Soul, which the relaxation allows repeatedly.
//!
//! Any legal suffix maps to a walk covering both credited deficits.
//! Taking the minimum across all tested prices tightens the bound.
//! Only an evaluated price can rule out a suffix. The model and tolerance
//! below determine whether another table is worth constructing.
mod classes;
mod simplex;

use super::{
    CapExcluded, CheckedSettings, DEFAULT_HORIZON, HorizonSettings, MAX_HORIZON,
    MAXIMUM_TABLE_BYTES, Statistics,
    length_table::{LengthTable, Shape},
};
use crate::tropical::{
    algebra::{self, Binomial, MaxPlus, Monomial},
    bound_table::{BoundTable, Finished, FrozenBound},
    graph::{
        self, BoundError, GraphError, LossLevel, LossSamples, Moves, Node, NodeId, Nodes, Outcome,
        Relaxation, Step, WorstCase,
    },
    memory::SearchMemory,
    number::{Number, durability_units},
    repair::{MANIPULATION_UNITS, Repair},
    state_block::States,
};
use crate::{AtomicFlag, SolverException};
pub(super) use classes::Excluded;
use classes::{CapCheck, Classes};
use raphael_sim::*;
use simplex::{Simplex, Solution, Unsolved};
use std::{
    num::NonZeroU8,
    ops::{Range, RangeInclusive},
};
use wide::{CmpGt, CmpLt, i32x8};

const NEG: i32 = -1_000_000_000;
const UNIT: i32 = 64;
/// A credit of this size keeps the value of an impossible cell negative.
const LARGEST_CREDIT: i32 = -NEG / 4;
const W: usize = 4;
/// The final action can overdraw this many units of durability.
const OVERDRAWN_UNITS: i32 = 1;
/// The most units that Trained Perfection saves.
const PERFECTION_UNITS: i32 = 4;
const MAXIMUM_PRICES: usize = 12;
/// A large search can keep this many tables, even if they take more than `MAXIMUM_TABLE_BYTES`. One
/// table is not enough, because the first one has only zero prices and excludes few states.
const LARGE_SEARCH_PRICES: usize = 3;
const TOLERANCE: i64 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Axis {
    Progress,
    Quality,
}

impl Axis {
    // Policy only. A horizon of fully traited Basic Synthesis under
    // Veneration supplies 1.8 base units per step before rounding.
    // For larger demands, take the smaller normalized axis as columns.
    pub(super) fn select(sim: &Settings) -> Self {
        if 5 * u32::from(sim.max_progress)
            > 9 * u32::from(DEFAULT_HORIZON) * u32::from(sim.base_progress)
            && u32::from(sim.max_quality) * u32::from(sim.base_progress)
                < u32::from(sim.max_progress) * u32::from(sim.base_quality)
        {
            Self::Quality
        } else {
            Self::Progress
        }
    }
}

/// How the graph limits the uses of Heart and Soul.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Heart {
    /// States record that it was used.
    Exact,
    /// A price charges each use.
    Priced,
}

#[derive(Clone, Copy)]
struct Grid {
    axis: Axis,
    base: i32,
    /// The number of columns that cover the demand. This is a multiple of `W`, which
    /// `relax_either` needs.
    rows: usize,
    specialist: bool,
    heart: Heart,
    stellar: bool,
}

impl Grid {
    fn new(sim: &Settings, axis: Axis) -> Self {
        let base = match axis {
            Axis::Progress => sim.base_progress,
            Axis::Quality => sim.base_quality,
        };
        let mut grid = Self {
            axis,
            base: 3 * i32::from(base),
            heart: if sim.is_action_allowed::<HeartAndSoul>() {
                Heart::Priced
            } else {
                Heart::Exact
            },
            rows: 0,
            stellar: sim.stellar_steady_hand_charges != 0,
            specialist: sim.is_action_allowed::<HeartAndSoul>()
                || sim.is_action_allowed::<QuickInnovation>(),
        };
        let (demand, _) = grid.root(sim);
        grid.rows = (demand as usize + 1).next_multiple_of(W);
        grid
    }

    /// The demand and the reward of the whole craft.
    fn root(self, sim: &Settings) -> (i32, i32) {
        self.project(sim.max_progress.into(), sim.max_quality.into())
    }

    // Any completion must cover both deficits. On either axis the sum
    // of rounded gains covers the rounded sum. The other coordinate is
    // an integer reward, with prices applied only after this projection.
    #[inline(always)]
    fn project<N: Number>(self, progress: N, quality: N) -> (N, N) {
        let (amount, reward) = match self.axis {
            Axis::Progress => (progress, quality),
            Axis::Quality => (quality, progress),
        };
        ((amount * 20 + (self.base - 1)).quotient(self.base), reward)
    }
}

impl Relaxation for Grid {
    type Edge = Edge;

    fn key(self, mut e: Effects) -> Effects {
        if self.specialist {
            if self.heart == Heart::Priced {
                e.set_heart_and_soul_available(true);
            }
            e.set_quick_innovation_available(true);
        }
        // The remaining count gates only activation. Renewing a charge
        // keeps every legal transition. The timer and Expedience are exact.
        if self.stellar {
            e.set_stellar_steady_hand_charges(1);
        }
        e
    }

    fn edge(self, step: Step, outcome: Outcome<NodeId>) -> Edge {
        let (gain, reward) = self.project(step.progress, outcome.quality.into());
        Edge {
            child: outcome.child,
            steps: usize::from(step.action.steps()),
            gain: gain as usize,
            synthesis: step.synthesis,
            cp: step.cp,
            dur: step.dur,
            limited: step.limited_use(),
            reward,
        }
    }

    fn loss_samples(self, _: &Settings) -> LossSamples {
        LossSamples::NONE_AND_ANY
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Edge {
    child: NodeId,
    steps: usize,
    gain: usize,
    synthesis: bool,
    cp: i32,
    dur: i32,
    limited: Option<LimitedUse>,
    reward: i32,
}

// Powers are signed balances of CP, five-point durability units, ticks
// and uses of Heart and Soul.
type Term<N = i32> = Monomial<4, N>;
const C: Term = Term::variable(0);
const D: Term = Term::variable(1);
const T: Term = Term::variable(2);
const H: Term = Term::variable(3);

impl Edge {
    fn term(&self) -> Term {
        let heart = i32::from(self.limited == Some(LimitedUse::HeartAndSoul));
        Term::new(self.reward, [-self.cp, -self.dur, 0, -heart])
    }
}

fn optional_perfection() -> Binomial<4> {
    Term::ONE + D.powi(PERFECTION_UNITS) / T
}

fn perfection_index(effects: Effects) -> usize {
    usize::from(effects.trained_perfection_available())
        | usize::from(effects.trained_perfection_active()) << 1
}

/// The part of `budget` that differs between states with the same effects.
#[derive(Clone, Copy)]
struct Resources<N> {
    cp: N,
    units: N,
}

impl From<SimulationState> for Resources<i32> {
    fn from(state: SimulationState) -> Self {
        Self {
            cp: state.cp.into(),
            units: durability_units(state.durability.into()),
        }
    }
}

impl From<States> for Resources<i32x8> {
    #[inline]
    fn from(states: States) -> Self {
        Self {
            cp: states.cp,
            units: durability_units(states.durability),
        }
    }
}

impl<N: Number> Resources<N> {
    #[inline]
    fn term(self) -> Term<N> {
        let zero = N::splat(0);
        Monomial {
            coefficient: zero,
            powers: [self.cp, self.units, zero, zero],
        }
    }
}

/// The part of `budget` that states with the same effects have in common.
fn held(effects: Effects, k: usize) -> Term {
    // Manipulation cannot restore durability on the last action.
    let ticks = usize::from(effects.manipulation()).min(k.saturating_sub(1));
    D.powi(OVERDRAWN_UNITS + ticks as i32) * H.powi(effects.heart_and_soul_available().into())
}

/// What a state can spend in `k` steps.
fn budget(state: SimulationState, k: usize) -> Term {
    Resources::from(state).term() * held(state.effects, k)
}

type Graph = graph::Graph<Grid>;

impl Graph {
    fn compile(
        settings: CheckedSettings,
        axis: Axis,
        stop: &AtomicFlag,
    ) -> Result<Self, GraphError> {
        let grid = Grid::new(&settings.simulator_settings, axis);
        let mut graph = Self::build(grid, settings, super::NODE_LIMIT, stop)?;
        let key = |e: &Edge| {
            (
                e.child,
                e.steps,
                e.gain,
                e.cp,
                e.dur,
                e.limited,
                e.reward,
                e.synthesis,
            )
        };
        for row in &mut graph.edges {
            row.single.sort_unstable_by_key(key);
            row.single.dedup();
            row.either
                .sort_unstable_by_key(|pair| pair.each_ref().map(key));
            row.either.dedup();
        }
        Ok(graph)
    }

    /// The shape of the graph after `split_heart`, or `None` if its nodes already record the use.
    fn split_shape(&self) -> Option<Shape> {
        let Shape { nodes, width } = self.shape();
        (self.nodes.relaxation.heart == Heart::Priced).then_some(Shape {
            nodes: 2 * nodes,
            width,
        })
    }

    /// Record in the nodes whether Heart and Soul was used. It is still available in the first copy
    /// of each node. The second copy has no steps that use it. In the first copy, these steps lead
    /// to a second copy.
    fn split_heart(&mut self) {
        let count = self.edges.len();
        let uses_heart = |e: &Edge| e.limited == Some(LimitedUse::HeartAndSoul);
        let spent = |NodeId(id)| NodeId(count + id);
        self.nodes.relaxation.heart = Heart::Exact;
        self.nodes
            .add_copies(|e| e.with_heart_and_soul_available(false));
        for id in 0..count {
            self.tick.push(spent(self.tick[id]));
            let row = &mut self.edges[id];
            let mut copy = row.map(|e| Edge {
                child: spent(e.child),
                ..*e
            });
            copy.single.retain(|e| !uses_heart(e));
            copy.either.retain(|[e, _]| !uses_heart(e));
            for e in row.single.iter_mut().chain(row.either.iter_mut().flatten()) {
                if uses_heart(e) {
                    e.child = spent(e.child);
                }
            }
            self.edges.push(copy);
        }
    }

    fn shape(&self) -> Shape {
        Shape {
            nodes: self.edges.len(),
            width: self.nodes.relaxation.rows,
        }
    }

    /// The same node without Waste Not, or `node` itself if the graph does not contain that one.
    fn without_waste_not(&self, node: NodeId) -> NodeId {
        let mut other = self.nodes.by_id()[node.0];
        other.effects.set_waste_not(0);
        self.nodes.find(other).unwrap_or(node)
    }
}

// Prices in units of 1/UNIT reward points. All pruning uses integers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Prices {
    cp: i32,
    dur: i32,
    tick: i32,
    heart: i32,
}
impl Prices {
    fn coordinates(self) -> [i32; 4] {
        [self.cp, self.dur, self.tick, self.heart]
    }

    #[inline]
    fn value<N: Number>(self, term: Term<N>) -> MaxPlus<N> {
        term.eval(self.coordinates(), UNIT)
    }

    fn perfection(self, effects: Effects) -> MaxPlus<i32> {
        if effects.trained_perfection_active() {
            self.value(D.powi(PERFECTION_UNITS))
        } else if effects.trained_perfection_available() {
            // Spending the unused ability consumes one credited tick.
            optional_perfection().eval(self.coordinates(), UNIT)
        } else {
            MaxPlus(0)
        }
    }
}
struct PriceDomain {
    /// The constraints that hold for the prices of every table.
    constraints: Simplex<4>,
    repairs: [Option<Repair>; 3],
    /// The most CP and durability units that `PriceTable::credit` counts.
    largest_budget: [i64; 2],
}
impl PriceDomain {
    fn new(sim: &Settings, heart: Heart) -> Result<Self, Unsolved> {
        let repairs = Repair::options(sim);
        let mut constraints = Simplex::new();
        // A repair that restores at most m units for c CP requires
        // tick >= m * dur - c * cp. All prices are nonnegative.
        for r in repairs.into_iter().flatten() {
            constraints.forbid(D.powi(r.units) / (C.powi(r.cp) * T))?;
        }
        if heart == Heart::Exact {
            constraints.forbid(H)?;
        }
        let full = Resources {
            cp: sim.max_cp.into(),
            units: durability_units(sim.max_durability.into()),
        };
        let effects = Effects::new().with_manipulation(MANIPULATION_UNITS as u8);
        let largest = full.term() * held(effects, MAX_HORIZON.into()) * D.powi(PERFECTION_UNITS);
        let [cp, units, ..] = largest.powers;
        Ok(Self {
            constraints,
            repairs,
            largest_budget: [cp.into(), units.into()],
        })
    }

    /// The prices of `solution`, rounded to `1 / UNIT`, or `None` if they are too large.
    fn prices(&self, solution: Solution<4>) -> Option<Prices> {
        let x = solution.prices;
        // `v * UNIT` always fits in `i128`, which makes formal verification easier.
        let den = i128::from(solution.denominator);
        let round = |v: i64| i32::try_from((i128::from(v) * i128::from(UNIT) + den / 2) / den).ok();
        let cp = round(x[0])?;
        let dur = round(x[1])?;
        let mut tick = round(x[2])?;
        let heart = round(x[3])?;
        if cp > 100_000 || dur > 1_000_000 || heart > 9_000_000 {
            return None;
        }
        let [max_cp, max_units] = self.largest_budget;
        let credit = i64::from(cp) * max_cp + i64::from(dur) * max_units;
        if credit > i64::from(LARGEST_CREDIT) {
            return None;
        }
        for r in self.repairs.into_iter().flatten() {
            let gain = i64::from(r.units) * i64::from(dur) - i64::from(r.cp) * i64::from(cp);
            tick = tick.max(i32::try_from(gain).ok()?);
        }
        if tick > 9_000_000 {
            return None;
        }
        Some(Prices {
            cp,
            dur,
            tick,
            heart,
        })
    }

    /// The least level that satisfies `constraints` and all `cuts`, and the prices that attain it.
    /// Outside adversarial mode, each cut is a lower bound on the reward.
    fn lower(&self, cuts: &[Term]) -> Result<Solution<4>, Unsolved> {
        let mut simplex = self.constraints.clone();
        for &cut in cuts {
            simplex.bound(cut)?;
        }
        Ok(simplex.solution())
    }
}
#[derive(Clone, Copy)]
struct PricePlan {
    layers: usize,
}

impl PricePlan {
    fn new(layers: usize) -> Option<Self> {
        // Every price includes the zero-length layer.
        (layers > usize::from(DEFAULT_HORIZON)).then_some(Self { layers })
    }

    fn for_shape(shape: Shape) -> Option<Self> {
        let bytes = shape.size()?.checked_mul(size_of::<MaxPlus<i32>>())?;
        Self::new(MAXIMUM_TABLE_BYTES / bytes)
    }

    // The best three prices are where up to four cuts meet, and each table
    // supplies one cut. Without room for four, keep the states that differ
    // only in Heart and Soul merged and charge a price for its use instead.
    fn for_split(shape: Shape) -> Option<Self> {
        if shape.nodes > super::NODE_LIMIT {
            return None;
        }
        Self::for_shape(shape).filter(|plan| plan.price_limit(usize::from(DEFAULT_HORIZON)) >= 4)
    }

    // The number of prices whose tables all fit when they reach length `end`.
    fn price_limit(self, end: usize) -> usize {
        MAXIMUM_PRICES.min(self.layers / (end.max(usize::from(DEFAULT_HORIZON)) + 1))
    }

    // Keep every original price through the default horizon. Beyond it,
    // trade at most one price for additional length layers.
    fn extended_horizon(self, prices: usize) -> u8 {
        let keep = prices.saturating_sub(1).max(1);
        (self.layers / keep - 1).min(usize::from(MAX_HORIZON)) as u8
    }
}

#[derive(Clone, Copy)]
struct Root {
    state: SimulationState,
    /// The column of a table for the whole progress or quality of the craft.
    column: usize,
    /// A table excludes a length if the value of the root is below this. In units of `1 / UNIT`.
    target: i32,
}

impl Root {
    fn upper(self, table: &PriceTable, k: usize) -> i32 {
        table.upper(self.state, k, NodeId(0), self.column)
    }
}

/// The cuts of the root at one length, also those of tables that were dropped since.
struct RootCuts {
    length: usize,
    terms: Vec<Term>,
}

impl RootCuts {
    fn new(length: usize) -> Self {
        Self {
            length,
            terms: Vec::new(),
        }
    }
}

/// The prices that attain `lower`, the least level that the cuts at `length` allow.
struct Proposal {
    length: usize,
    price: Prices,
    lower: Solution<4>,
}

// The tables share the layers in `plan`. Tables are added, extended and
// dropped only here, so that they fit in the plan if there are more than `least_tables`.
struct PriceTables {
    g: Graph,
    root: Root,
    domain: PriceDomain,
    plan: PricePlan,
    /// The plan never drops tables if there are at most this many.
    least_tables: usize,
    tables: Vec<PriceTable>,
}

impl PriceTables {
    /// Call `Graph::split_heart` before this, because the constraints on the prices depend on
    /// whether Heart and Soul has a price.
    fn new(g: Graph, plan: PricePlan) -> Result<Self, BoundError> {
        let sim = &g.nodes.settings.simulator_settings;
        let relaxation = g.nodes.relaxation;
        let (demand, reward) = relaxation.root(sim);
        Ok(Self {
            root: Root {
                state: SimulationState::new(sim),
                column: demand as usize,
                target: reward * UNIT,
            },
            domain: PriceDomain::new(sim, relaxation.heart)
                .map_err(|Unsolved| BoundError::Unavailable)?,
            plan,
            least_tables: 0,
            tables: Vec::with_capacity(plan.price_limit(usize::from(DEFAULT_HORIZON))),
            g,
        })
    }

    fn limit(&self, end: usize) -> usize {
        self.plan.price_limit(end).max(self.least_tables)
    }

    fn full(&self, end: usize) -> bool {
        self.tables.len() >= self.limit(end)
    }

    /// Whether a table excludes the macros of length `k`.
    fn excludes(&self, k: usize) -> bool {
        (self.tables.iter()).any(|table| self.root.upper(table, k) < self.root.target)
    }

    /// Add the cuts of the tables to `cuts`, and return the prices that attain the least level that
    /// all of them allow. Return `None` if a table with these prices would lower the bound of the
    /// root by at most `TOLERANCE`, or if there cannot be a new table with these prices.
    fn propose(&self, cuts: &mut RootCuts) -> Option<Proposal> {
        let length = cuts.length;
        // Preserve price order, including ties between supporting cuts.
        for table in &self.tables {
            for cut in table.cuts(&self.g, self.root, length) {
                if !cuts.terms.contains(&cut) {
                    cuts.terms.push(cut);
                }
            }
        }
        let lower = self.domain.lower(&cuts.terms).ok()?;
        let tables = self.tables.iter();
        let upper = tables.map(|table| self.root.upper(table, length)).min()?;
        let den = i128::from(lower.denominator);
        let hi = i128::from(upper.max(0)) * den;
        let gap = hi - i128::from(lower.level) * i128::from(UNIT);
        // In adversarial mode the value is not convex in the prices. The cuts still
        // propose prices, but `lower` can exceed the bound.
        debug_assert!(gap >= 0 || self.g.nodes.settings.simulator_settings.adversarial);
        if gap <= i128::from(TOLERANCE) * den * i128::from(UNIT) {
            return None;
        }
        let price = self.domain.prices(lower)?;
        (self.tables.iter().all(|table| table.price != price)).then_some(Proposal {
            length,
            price,
            lower,
        })
    }

    /// Add a table with the proposed prices for all lengths up to that of the proposal. If there are
    /// already `least_tables`, it replaces another one, but never the one that bounds the root
    /// best. Prefer a table whose cuts are all below the level of the proposal, because the level
    /// does not depend on them.
    fn replace(
        &mut self,
        proposal: &Proposal,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), BoundError> {
        let &Proposal {
            length,
            price,
            lower,
        } = proposal;
        let mut added = PriceTable::new(&self.g, price, stats).ok_or(BoundError::Unavailable)?;
        // Drop the old table before filling the new one, which can then use its memory.
        if self.tables.len() >= self.least_tables {
            let indices = 0..self.tables.len();
            let best = (indices.clone()).min_by_key(|&i| self.root.upper(&self.tables[i], length));
            let mut others = indices.filter(|&i| Some(i) != best);
            let slack = others.clone().find(|&i| {
                let cuts = self.tables[i].cuts(&self.g, self.root, length);
                cuts.into_iter().all(|cut| lower.is_slack(cut))
            });
            if let Some(dropped) = slack.or_else(|| others.next()) {
                self.tables.remove(dropped);
            }
        }
        added.extend(&self.g, length, stop, stats)?;
        self.tables.push(added);
        Ok(())
    }

    /// The number of cell updates that fill a table for all lengths up to `k`. A table whose rows
    /// are shared needs fewer.
    fn table_work(&self, k: usize) -> u64 {
        // Every node also has a tick.
        let updates = self.g.edges.iter().map(|row| row.iter().count() + 1);
        updates.sum::<usize>() as u64 * self.g.shape().width as u64 * k as u64
    }

    fn newest_first(&self) -> impl Iterator<Item = &PriceTable> {
        self.tables.iter().rev()
    }

    fn add(&mut self, price: Prices, stats: &mut Statistics) -> Option<()> {
        self.tables.push(PriceTable::new(&self.g, price, stats)?);
        Some(())
    }

    fn bytes(&self) -> usize {
        self.tables.iter().map(|table| table.values.bytes()).sum()
    }

    /// Free the lengths above `end`. `extend_to` fills them again.
    fn shorten_to(&mut self, end: usize) {
        for table in &mut self.tables {
            table.values.shorten_to(end);
        }
    }

    /// Extend all tables to length `end`. Drop the oldest ones if there is no memory for all.
    fn extend_all_to(
        &mut self,
        end: usize,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), BoundError> {
        loop {
            match self.extend_to(end, stop, stats, |_| true) {
                Err(BoundError::Unavailable) if self.tables.len() > 1 => {
                    self.tables.remove(0);
                }
                result => return result,
            }
        }
    }

    // Extend the newest price first, for as long as `more` returns true.
    // Drop a price only when tables of this length do not all fit, starting
    // with the oldest. Until `replace` drops it, that is the table whose prices
    // are zero, which ignores CP and durability and excludes the fewest states.
    fn extend_to(
        &mut self,
        end: usize,
        stop: &AtomicFlag,
        stats: &mut Statistics,
        mut more: impl FnMut(&PriceTable) -> bool,
    ) -> Result<(), BoundError> {
        let excess = self.tables.len().saturating_sub(self.limit(end));
        self.tables.drain(..excess);
        for table in self.tables.iter_mut().rev() {
            table.extend(&self.g, end, stop, stats)?;
            if !more(table) {
                break;
            }
        }
        Ok(())
    }
}

#[inline(always)]
fn relax_row(dst: &mut [MaxPlus<i32>], src: &[MaxPlus<i32>], gain: usize, weight: MaxPlus<i32>) {
    let n = gain.min(dst.len());
    let head = src[0] * weight;
    for v in &mut dst[..n] {
        *v += head;
    }
    let (blocks, tail) = dst[n..].as_chunks_mut::<W>();
    let (input, _) = src.as_chunks::<W>();
    let gain = weight.splat();
    for (v, u) in blocks.iter_mut().zip(input) {
        let best = algebra::relax(MaxPlus::pack(*v), MaxPlus::pack(*u), gain);
        *v = best.unpack();
    }
    for (v, u) in tail.iter_mut().zip(&src[blocks.len() * W..]) {
        *v = algebra::relax(*v, *u, weight);
    }
}

/// One outcome of a touch, for the row that `relax_either` raises.
struct OutcomeRow<'a> {
    src: &'a [MaxPlus<i32>],
    gain: usize,
    weight: MaxPlus<wide::i32x4>,
}

impl OutcomeRow<'_> {
    /// The values of the columns of block `i`.
    #[inline(always)]
    fn block(&self, i: usize) -> MaxPlus<wide::i32x4> {
        let at = i * W;
        let mut values = [MaxPlus(NEG); W];
        if let Some(start) = at.checked_sub(self.gain) {
            values.copy_from_slice(&self.src[start..start + W]);
        } else {
            for (i, v) in values.iter_mut().enumerate() {
                *v = self.src[(at + i).saturating_sub(self.gain)];
            }
        }
        MaxPlus::pack(values) * self.weight
    }

    /// The same as `block` for the blocks in `range`. None of their columns may be below `gain`.
    #[inline(always)]
    fn blocks(&self, range: Range<usize>) -> impl Iterator<Item = MaxPlus<wide::i32x4>> {
        let src = &self.src[range.start * W - self.gain..range.end * W - self.gain];
        let weight = self.weight;
        let (blocks, _) = src.as_chunks::<W>();
        blocks.iter().map(move |v| MaxPlus::pack(*v) * weight)
    }
}

// Raise each cell to the smaller of the two outcomes of each touch that Poor can hit.
// This allocates nothing, so formal verification does not have to handle a failed allocation.
#[cold]
#[inline(never)]
fn relax_either(
    dst: &mut [MaxPlus<i32>],
    past: &LengthTable<MaxPlus<i32>>,
    k: usize,
    touches: &[[Edge; 2]],
    weights: &[[MaxPlus<i32>; 2]],
) {
    let (blocks, tail) = dst.as_chunks_mut::<W>();
    debug_assert!(tail.is_empty());
    for (touch, weights) in touches.iter().zip(weights) {
        let [normal, _] = touch;
        // Both outcomes have the same length and progress.
        if k < normal.steps || (k == normal.steps && !normal.synthesis) {
            continue;
        }
        let [normal, poor] = std::array::from_fn(|i| {
            let e = &touch[i];
            OutcomeRow {
                src: past.row(k - e.steps, e.child),
                gain: e.gain,
                weight: weights[i].splat(),
            }
        });
        let raise = |v: &mut [_; W], MaxPlus(a): MaxPlus<_>, MaxPlus(b): MaxPlus<_>| {
            *v = (MaxPlus::pack(*v) + MaxPlus(wide::i32x4::min(a, b))).unpack();
        };
        let count = blocks.len();
        let edge = normal.gain.max(poor.gain).div_ceil(W).min(count);
        let (first, rest) = blocks.split_at_mut(edge);
        for (i, v) in first.iter_mut().enumerate() {
            raise(v, normal.block(i), poor.block(i));
        }
        // If `rest` is empty, `edge * W` can be less than `gain`, and `blocks` would underflow.
        if rest.is_empty() {
            continue;
        }
        let earlier = normal.blocks(edge..count).zip(poor.blocks(edge..count));
        for (v, (a, b)) in rest.iter_mut().zip(earlier) {
            raise(v, a, b);
        }
    }
}

struct PriceTable {
    price: Prices,
    /// `Prices::perfection` for each `perfection_index`.
    perfection: [MaxPlus<i32>; 4],
    /// The weights of `Graph::edges`.
    weights: Vec<Moves<MaxPlus<i32>>>,
    values: LengthTable<MaxPlus<i32>>,
}
impl PriceTable {
    // Every walk has at most MAX_HORIZON edges. Even after adding
    // positive rewards, an impossible cell stays below NEG / 2.
    fn is_safe(radius: i32) -> bool {
        i64::from(radius) * i64::from(MAX_HORIZON) < i64::from(-NEG) / 3
    }

    /// Return `None` if the prices are too large or there is no memory.
    fn new(g: &Graph, price: Prices, stats: &mut Statistics) -> Option<Self> {
        let weights: Vec<_> = g
            .edges
            .iter()
            .map(|row| row.map(|e| price.value(e.term())))
            .collect();
        let radius = weights
            .iter()
            .flat_map(Moves::iter)
            .map(|v| v.0.abs())
            .max()?
            .max(price.tick);
        if !Self::is_safe(radius) {
            return None;
        }
        // Waste Not only saves durability and prevents some actions. If durability is free, a state
        // without it has every move of the state with it at the same price, so its row is an upper
        // bound for both. `witness` never uses Waste Not here, because it prefers a tick.
        let mut values = LengthTable::new(g.shape(), |node| {
            if price.dur == 0 {
                g.without_waste_not(node)
            } else {
                node
            }
        })?;
        values
            .add(MaxPlus(NEG), |_, _, row| row[0] = MaxPlus(0))
            .ok()?;
        stats.bound_values = stats.bound_values.saturating_add(values.size());
        let mut perfection = [MaxPlus(0); 4];
        for (available, active) in [(false, false), (true, false), (false, true), (true, true)] {
            let effects = Effects::new()
                .with_trained_perfection_available(available)
                .with_trained_perfection_active(active);
            perfection[perfection_index(effects)] = price.perfection(effects);
        }
        Some(Self {
            price,
            perfection,
            weights,
            values,
        })
    }

    #[cfg(test)]
    fn build(
        g: &Graph,
        horizon: usize,
        price: Prices,
        stop: &AtomicFlag,
    ) -> Result<Self, BoundError> {
        let mut stats = Statistics::default();
        let mut result = Self::new(g, price, &mut stats).ok_or(BoundError::Unavailable)?;
        result.extend(g, horizon, stop, &mut stats)?;
        Ok(result)
    }

    fn extend(
        &mut self,
        g: &Graph,
        end: usize,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), BoundError> {
        for k in self.values.count()..=end {
            if stop.is_set() {
                return Err(BoundError::Interrupted);
            }
            let fill = |past: &LengthTable<_>, NodeId(id), dst: &mut [_]| {
                if k > 1 {
                    let src = past.row(k - 1, g.tick[id]);
                    for (v, u) in dst.iter_mut().zip(src) {
                        *v = *u * MaxPlus(self.price.tick);
                    }
                }
                let (edges, weights) = (&g.edges[id], &self.weights[id]);
                for (e, &weight) in edges.single.iter().zip(&weights.single) {
                    // Even a zero demand requires an actual finishing synthesis.
                    if k < e.steps || (k == e.steps && !e.synthesis) {
                        continue;
                    }
                    relax_row(dst, past.row(k - e.steps, e.child), e.gain, weight);
                }
                // This is empty in normal mode.
                if !edges.either.is_empty() {
                    relax_either(dst, past, k, &edges.either, &weights.either);
                }
            };
            self.values
                .add(MaxPlus(NEG), fill)
                .map_err(|_| BoundError::Unavailable)?;
            stats.bound_values = stats.bound_values.saturating_add(self.values.size());
        }
        Ok(())
    }

    /// The value of the budget and of Trained Perfection. The value of a product is the sum of the
    /// values of its factors, so the part that eight states have in common is evaluated once for
    /// all eight.
    #[inline]
    fn credit<N: Number>(&self, resources: Resources<N>, effects: Effects, k: usize) -> MaxPlus<N> {
        // `PriceDomain::prices` limits the part for CP and durability to `LARGEST_CREDIT`.
        let MaxPlus(common) =
            self.price.value(held(effects, k)) * self.perfection[perfection_index(effects)];
        self.price.value(resources.term()) * MaxPlus(N::splat(common))
    }

    fn upper(&self, s: SimulationState, k: usize, node: NodeId, p: usize) -> i32 {
        let v = self.values.row(k, node)[p];
        if v.0 < NEG / 2 {
            return NEG;
        }
        (v * self.credit(s.into(), s.effects, k)).0
    }

    /// The terms of `witness`, without and with Trained Perfection if it is available.
    fn cuts(&self, g: &Graph, root: Root, k: usize) -> Vec<Term> {
        match self.witness(g, root.state, k, root.column) {
            Some(term) if root.state.effects.trained_perfection_available() => {
                (term * optional_perfection()).into_iter().collect()
            }
            term => term.into_iter().collect(),
        }
    }

    // Differentiate only along a maximizing walk. A tie supplies a valid
    // supporting plane regardless of which maximizing successor we take.
    fn witness(&self, g: &Graph, root: SimulationState, k: usize, mut p: usize) -> Option<Term> {
        let v = self.upper(root, k, NodeId(0), p);
        if v == NEG {
            return None;
        }
        let mut term = budget(root, k);
        let mut id = 0;
        let mut left = k;
        while left > 0 {
            let val = self.values.row(left, NodeId(id))[p];
            if left > 1
                && val == self.values.row(left - 1, g.tick[id])[p] * MaxPlus(self.price.tick)
            {
                NodeId(id) = g.tick[id];
                left -= 1;
                term *= T;
                continue;
            }
            let value = |e: &Edge, weight| {
                if e.steps > left || (e.steps == left && !e.synthesis) {
                    return None;
                }
                let row = self.values.row(left - e.steps, e.child);
                Some(row[p.saturating_sub(e.gain)] * weight)
            };
            let (edges, weights) = (&g.edges[id], &self.weights[id]);
            let single = edges.single.iter().zip(&weights.single);
            // The smaller outcome of a touch attains its value.
            let either = edges.either.iter().zip(&weights.either);
            let either = either.filter_map(|(touch, weights)| {
                touch
                    .iter()
                    .zip(weights)
                    .min_by_key(|&(e, &weight)| value(e, weight).map(|v| v.0))
            });
            let (e, _) = single
                .chain(either)
                .find(|&(e, &weight)| value(e, weight) == Some(val))
                .expect("attaining predecessor");
            NodeId(id) = e.child;
            p = p.saturating_sub(e.gain);
            left -= e.steps;
            term *= e.term();
        }
        assert_eq!(p, 0);
        assert_eq!(
            term.widen()
                .eval(self.price.coordinates().map(i64::from), i64::from(UNIT))
                * MaxPlus(i64::from(self.price.perfection(root.effects).0)),
            MaxPlus(i64::from(v))
        );
        Some(term)
    }
}
/// What `Bound::choose_prices` found out about a length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LengthCheck {
    /// No macro of this length reaches the cap.
    Excluded,
    /// No prices exclude this length, or finding them costs too much.
    Unknown,
}

pub(super) struct Bound {
    prices: PriceTables,
    /// The cell updates that `choose_prices` has allowed for so far.
    chosen_work: u64,
    pub(super) candidate_lengths: RangeInclusive<u8>,
}

impl SearchMemory for Bound {
    fn bytes(&self) -> usize {
        self.prices.bytes()
    }

    /// Drop the oldest table, as `extend_all_to` does if there is no memory. Keep the last one.
    fn free_least_useful(&mut self) -> Option<()> {
        let tables = &mut self.prices.tables;
        (tables.len() > 1).then(|| {
            tables.remove(0);
        })
    }
}

impl Bound {
    /// The number of values for one length in a table where no nodes share a row.
    pub(super) fn layer_size(&self) -> usize {
        let Shape { nodes, width } = self.prices.g.shape();
        nodes * width
    }

    pub(super) fn axis(&self) -> Axis {
        self.prices.g.nodes.relaxation.axis
    }

    pub(super) fn build(
        settings: HorizonSettings,
        axis: Axis,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Result<Self, CapExcluded>, BoundError> {
        let mut g = Graph::compile(*settings, axis, stop)?;
        let plan = if let Some(plan) = g.split_shape().and_then(PricePlan::for_split) {
            g.split_heart();
            plan
        } else {
            PricePlan::for_shape(g.shape()).ok_or(BoundError::Unavailable)?
        };
        let mut horizon = usize::from(DEFAULT_HORIZON);
        let mut prices = PriceTables::new(g, plan)?;
        let root = prices.root;
        let mut price = Prices::default();
        let mut current = 1;
        while !prices.full(current) {
            let first_price = prices.tables.is_empty();
            if prices.add(price, stats).is_none() {
                break;
            }
            // A length excluded at any price never becomes feasible again.
            // Only the first surviving length supplies the next price cuts.
            loop {
                let mut ceiling = i32::MAX;
                // Later prices are usually tighter. Tables skipped here are
                // extended once a length survives.
                prices.extend_to(current, stop, stats, |table| {
                    ceiling = ceiling.min(root.upper(table, current));
                    ceiling >= root.target
                })?;
                if ceiling >= root.target {
                    break;
                }
                current += 1;
                if current > horizon {
                    // The search cannot use a bound that excludes every length up to the
                    // horizon. Keep the exclusions and continue at the next length.
                    if horizon != usize::from(DEFAULT_HORIZON) {
                        return Err(BoundError::Unavailable);
                    }
                    let limit = plan.price_limit(horizon);
                    horizon = usize::from(plan.extended_horizon(limit));
                    if current > horizon {
                        return Err(BoundError::Unavailable);
                    }
                }
            }
            let Some(proposal) = prices.propose(&mut RootCuts::new(current)) else {
                break;
            };
            price = proposal.price;
            // The first price is enough for easy crafts. For the others, check whether a macro of
            // any length can reach the cap before building more tables.
            if first_price {
                match Classes::new(&prices.g).check_cap(stop) {
                    CapCheck::Excluded(proof) => {
                        return settings
                            .exclude_cap(proof)
                            .map(Err)
                            .ok_or(BoundError::Unavailable);
                    }
                    CapCheck::Interrupted => return Err(BoundError::Interrupted),
                    CapCheck::Unknown => {}
                }
            }
        }
        if prices.tables.is_empty() {
            return Err(BoundError::Unavailable);
        }
        // Give up at most one of these prices for longer tables.
        let last_candidate_length = if horizon == usize::from(DEFAULT_HORIZON) {
            plan.extended_horizon(prices.tables.len())
        } else {
            horizon as u8
        };
        Ok(Ok(Self {
            prices,
            chosen_work: 0,
            candidate_lengths: current as u8..=last_candidate_length,
        }))
    }

    /// Add tables with the best prices for length `steps`, because the best prices depend on the
    /// length. Once there are `LARGE_SEARCH_PRICES` tables, each new table replaces an old one.
    /// Filling the new tables up to the lengths at which they are added takes at most
    /// `search_work` cell updates in the whole search.
    pub(super) fn choose_prices(
        &mut self,
        steps: NonZeroU8,
        search_work: u64,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<LengthCheck, SolverException> {
        let k = usize::from(steps.get());
        let prices = &mut self.prices;
        let work = prices.table_work(k);
        let affordable = |chosen_work| work <= search_work.saturating_sub(chosen_work);
        if !affordable(self.chosen_work) {
            return Ok(LengthCheck::Unknown);
        }
        prices.least_tables = LARGE_SEARCH_PRICES;
        // If a bound is unavailable then the search can continue with the tables that are left.
        if BoundError::optional(prices.extend_all_to(k, stop, stats))?.is_none() {
            return Ok(LengthCheck::Unknown);
        }
        let mut cuts = RootCuts::new(k);
        while !prices.excludes(k) {
            if !affordable(self.chosen_work) {
                return Ok(LengthCheck::Unknown);
            }
            let Some(proposal) = prices.propose(&mut cuts) else {
                return Ok(LengthCheck::Unknown);
            };
            self.chosen_work += work;
            if BoundError::optional(prices.replace(&proposal, stop, stats))?.is_none() {
                return Ok(LengthCheck::Unknown);
            }
        }
        Ok(LengthCheck::Excluded)
    }

    pub(super) fn prepare(
        &mut self,
        horizon: NonZeroU8,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<RemainingLayers<'_>, BoundError> {
        // The first transition spends at least one step. No live successor
        // can ask for the whole horizon.
        self.prices
            .extend_all_to(usize::from(horizon.get() - 1), stop, stats)?;
        Ok(RemainingLayers {
            bound: self,
            remaining: horizon.get(),
        })
    }
}

/// The bounds for the layers of one length, from the first layer to the last. The tables cover
/// every length below `remaining`, the number of steps left for the labels of the next layer.
pub(super) struct RemainingLayers<'a> {
    bound: &'a mut Bound,
    remaining: u8,
}

impl RemainingLayers<'_> {
    pub(super) fn tables(&mut self) -> &mut Bound {
        self.bound
    }

    /// `written_bytes` is the size of the labels of the earlier layers. If the tables take
    /// fewer bytes, free the part that this layer and the later ones do not read. If this search
    /// fails, the search for the next length fills that part again, which writes fewer than
    /// `written_bytes`.
    pub(super) fn next_layer(&mut self, written_bytes: usize) -> Option<LayerBound<'_>> {
        self.remaining = self.remaining.checked_sub(1)?;
        if written_bytes > self.bound.prices.bytes() {
            // A child of these labels has fewer than `remaining` steps left.
            self.bound.prices.shorten_to(self.remaining.into());
        }
        Some(self.current())
    }

    /// The bound that `next_layer` returned last, with the tables that are left.
    pub(super) fn current(&self) -> LayerBound<'_> {
        LayerBound {
            bound: self.bound,
            remaining: NonZeroU8::MIN.saturating_add(self.remaining),
        }
    }
}

/// The bound for labels that have `remaining` steps left. `Bound::prepare` has extended the
/// tables to every shorter length.
#[derive(Clone, Copy)]
pub(super) struct LayerBound<'a> {
    bound: &'a Bound,
    remaining: NonZeroU8,
}

/// A child of a label that a `LayerBound` is for.
pub(super) enum Child<'a> {
    /// No steps are left after this child.
    Last,
    Unfinished(ChildBound<'a>),
}

/// The bound for a child with steps left.
#[derive(Clone, Copy)]
pub(super) struct ChildBound<'a> {
    bound: &'a Bound,
    steps_left: NonZeroU8,
}

impl<'a> LayerBound<'a> {
    pub(super) fn layer_size(self) -> usize {
        self.bound.layer_size()
    }

    pub(super) fn axis(self) -> Axis {
        self.bound.axis()
    }

    pub(super) fn chosen_work(self) -> u64 {
        self.bound.chosen_work
    }

    /// Return `None` if fewer than `steps` steps are left.
    #[inline]
    pub(super) fn after(self, steps: NonZeroU8) -> Option<Child<'a>> {
        let left = self.remaining.get().checked_sub(steps.get())?;
        Some(NonZeroU8::new(left).map_or(Child::Last, |steps_left| {
            Child::Unfinished(ChildBound {
                bound: self.bound,
                steps_left,
            })
        }))
    }
}

/// The nodes for the two cases of the states with the same effects.
struct Cases {
    normal: NodeId,
    /// `None` if the graph has no node for the Poor case. Without adversarial mode that is always
    /// so.
    poor: Option<NodeId>,
}

impl Cases {
    /// Return `None` if the graph has no node for the Normal case.
    fn find(nodes: &Nodes<Grid>, effects: Effects) -> Option<Self> {
        let find = |loss| nodes.find(Node { effects, loss });
        Some(Self {
            normal: find(LossLevel::NONE)?,
            poor: find(nodes.loss_samples.any_loss()),
        })
    }

    /// The smaller value of the cases of each state. `value` gets the quality that the case has
    /// earned, and is negative if the case excludes the state. The cases are those of
    /// `WorstCase::split`, because `Grid` uses `LossSamples::NONE_AND_ANY`.
    #[inline]
    fn least(&self, states: &States, value: impl Fn(NodeId, i32x8) -> i32x8) -> i32x8 {
        let normal = value(self.normal, states.quality + states.unreliable_quality);
        let Some(poor) = self.poor else {
            return normal;
        };
        let has_poor = states.unreliable_quality.simd_gt(i32x8::ZERO);
        let excluded = normal.simd_lt(i32x8::ZERO);
        if !(has_poor & !excluded).any() {
            return normal;
        }
        has_poor.blend(normal.min(value(poor, states.quality)), normal)
    }
}

pub(super) struct Frozen<'a> {
    child: ChildBound<'a>,
    nodes: Cases,
    effects: Effects,
    /// The progress that a state without progress needs besides the bonus of Muscle Memory.
    progress_needed: i32,
}

impl<'a> BoundTable for LayerBound<'a> {
    type Frozen = Frozen<'a>;

    fn freeze(self, effects: Effects, steps: NonZeroU8) -> Option<Frozen<'a>> {
        let Child::Unfinished(child) = self.after(steps)? else {
            return None;
        };
        let nodes = &self.bound.prices.g.nodes;
        Some(Frozen {
            child,
            nodes: Cases::find(nodes, effects)?,
            effects,
            progress_needed: i32::from(nodes.settings.max_progress())
                - i32::from(nodes.muscle_memory(effects)),
        })
    }
}

impl FrozenBound for Frozen<'_> {
    /// `freeze` returns `None` if no steps are left, so a finished child is too short.
    const FINISHED: Finished = Finished::Drop;

    /// Negative if a table excludes the state. Otherwise the smallest difference between the value
    /// of a table and the reward that is still needed, in units of `1 / UNIT`.
    #[inline(always)]
    fn upper(&self, states: States) -> i32x8 {
        let ChildBound { bound, steps_left } = self.child;
        let nodes = &bound.prices.g.nodes;
        let k = usize::from(steps_left.get());
        let quality = i32x8::splat(nodes.settings.max_quality().into());
        let progress = (i32x8::splat(self.progress_needed) - states.progress).at_least(0);
        let resources = Resources::from(states);
        self.nodes.least(&states, |node, earned| {
            let (demand, reward) =
                (nodes.relaxation).project(progress, (quality - earned).at_least(0));
            let demand = demand.to_array();
            let target = reward * UNIT;
            let mut excess = i32x8::MAX;
            for table in bound.prices.newest_first() {
                let row = table.values.row(k, node);
                let value = i32x8::new(demand.map(|demand| row[demand as usize].0));
                let MaxPlus(upper) = MaxPlus(value) * table.credit(resources, self.effects, k);
                excess = excess.min(upper - target);
                if excess.simd_lt(i32x8::ZERO).all() {
                    break;
                }
            }
            excess
        })
    }
}

impl ChildBound<'_> {
    #[inline]
    pub(super) fn steps_left(self) -> NonZeroU8 {
        self.steps_left
    }

    /// Whether every table allows a macro through `state` that reaches the cap.
    #[inline]
    pub(super) fn allows(self, state: SimulationState) -> bool {
        let nodes = &self.bound.prices.g.nodes;
        let cases = WorstCase::split(state.unreliable_quality, nodes.loss_samples);
        cases.as_slice().iter().all(|case| {
            (nodes.find(case.node(state.effects)))
                .is_none_or(|node| self.node_allows(node, state, case.earned(state.quality)))
        })
    }

    #[inline(always)]
    fn node_allows(self, node: NodeId, state: SimulationState, earned: u32) -> bool {
        let k = usize::from(self.steps_left.get());
        let nodes = &self.bound.prices.g.nodes;
        let p = (nodes.settings.max_progress() - state.progress)
            .saturating_sub(nodes.muscle_memory(state.effects));
        let (demand, reward) = nodes.relaxation.project(
            p.into(),
            u32::from(nodes.settings.max_quality()).saturating_sub(earned) as i32,
        );
        (self.bound.prices.newest_first())
            .all(|table| table.upper(state, k, node, demand as usize) >= reward * UNIT)
    }
}

#[cfg(test)]
mod tests;
