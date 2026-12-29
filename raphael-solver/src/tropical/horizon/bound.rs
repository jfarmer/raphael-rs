//! The relaxation keeps exact macro length and the last progress action.
//! CP, spent durability and the opportunity cost of a repair get separate prices.
//! So does each use of Heart and Soul, which the relaxation allows repeatedly.
//!
//! Any legal suffix maps to a walk covering both credited deficits.
//! Taking the minimum across all tested prices tightens the bound.
//! Only an evaluated price can rule out a suffix. The model and tolerance
//! below determine whether another table is worth constructing.
mod classes;

use super::{
    CapExcluded, CheckedSettings, DEFAULT_HORIZON, HorizonSettings, MAX_HORIZON, Statistics,
};
use crate::tropical::{
    TABLE_BYTES,
    bound_table::{BoundTable, Finished, FrozenBound},
    graph::{
        self, BoundError, LossLevel, LossSamples, Moves, Node, NodeId, Nodes, Outcome, Relaxation,
        Step, WorstCase,
    },
    repair::{MANIPULATION_UNITS, Repair, durability_units},
    state_block::States,
};
use crate::{AtomicFlag, SolverException};
pub(super) use classes::Excluded;
use classes::{CapCheck, Classes};
use dp_tables::{
    memory::{SearchMemory, vec_bytes},
    strip::{self, Strip},
    table::{Cell, Cells, Choice, End, FillError, Layout, Move, MoveOf, Row, Rules, Table},
};
use raphael_sim::*;
use std::{
    iter,
    num::{NonZeroU8, NonZeroU16},
    ops::RangeInclusive,
    sync::Arc,
};
use tropical_algebra::{
    Binomial, MaxPlus, Monomial,
    number::Number,
    simplex::{Simplex, Solution, Unsolved},
};
use wide::{CmpGt, CmpLt, i32x8};

const NEG: i32 = -1_000_000_000;
const UNIT: i32 = 64;
/// A credit of this size keeps the value of an impossible cell negative.
const LARGEST_CREDIT: i32 = -NEG / 4;
/// The final action can overdraw this many units of durability.
const OVERDRAWN_UNITS: i32 = 1;
/// The most units that Trained Perfection saves.
const PERFECTION_UNITS: i32 = 4;
const MAXIMUM_PRICES: usize = 12;
/// A large search can keep this many tables, even if they take more than `TABLE_BYTES`. One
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
    /// The columns that cover the demand.
    columns: Strip,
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
            columns: Strip::first(1),
            stellar: sim.stellar_steady_hand_charges != 0,
            specialist: sim.is_action_allowed::<HeartAndSoul>()
                || sim.is_action_allowed::<QuickInnovation>(),
        };
        let (demand, _) = grid.root(sim);
        grid.columns = Strip::first(demand as usize + 1);
        grid
    }

    /// The demand and the reward of the whole craft.
    fn root(self, sim: &Settings) -> (i32, i32) {
        self.project(sim.max_progress.into(), sim.max_quality.into())
    }

    // Any completion must cover both deficits. On either axis the sum
    // of rounded gains covers the rounded sum. The other coordinate is
    // an integer reward, with prices applied only after this projection.
    #[inline]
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
        let steps = step.action.steps().into();
        Edge {
            to: Move {
                child: outcome.child,
                // `Graph::compile` limits the number of columns, so `u16::MAX` covers all of them.
                gain: gain.try_into().unwrap_or(u16::MAX),
                delay: NonZeroU16::new(steps).expect("an action is a step"),
                // Even a zero demand requires an actual finishing synthesis, so another action needs
                // a step after it. A walk only ends without a step left, so `end` does not need to
                // forbid it.
                start: steps + u16::from(!step.synthesis),
                end: End::Allowed,
                weight: (),
            },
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
    /// The move without its weight, which depends on the prices.
    to: Move<()>,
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
    ) -> Result<Self, BoundError> {
        let grid = Grid::new(&settings.simulator_settings, axis);
        if grid.columns.width() > usize::from(u16::MAX) + 1 {
            return Err(BoundError::Unavailable);
        }
        let mut graph = Self::build(grid, settings, super::NODE_LIMIT, stop)?;
        let key = |e: &Edge| {
            (
                e.to.child, e.to.delay, e.to.gain, e.cp, e.dur, e.limited, e.reward, e.to.start,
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

    /// The number of nodes after `split_heart`, or `None` if the nodes already record the use.
    fn split_nodes(&self) -> Option<usize> {
        (self.nodes.relaxation.heart == Heart::Priced).then_some(2 * self.edges.len())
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
                to: Move {
                    child: spent(e.to.child),
                    ..e.to
                },
                ..*e
            });
            copy.single.retain(|e| !uses_heart(e));
            copy.either.retain(|[e, _]| !uses_heart(e));
            for e in row.single.iter_mut().chain(row.either.iter_mut().flatten()) {
                if uses_heart(e) {
                    e.to.child = spent(e.to.child);
                }
            }
            self.edges.push(copy);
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

    /// The plan for tables in which no nodes share a row.
    fn for_nodes(nodes: usize, columns: Strip) -> Option<Self> {
        let length = Layout::everything(nodes, columns, 1);
        Self::new(TABLE_BYTES / length.cell_bytes::<MaxPlus<i32>>())
    }

    // The best three prices are where up to four cuts meet, and each table
    // supplies one cut. Without room for four, keep the states that differ
    // only in Heart and Soul merged and charge a price for its use instead.
    fn for_split(nodes: usize, columns: Strip) -> Option<Self> {
        if nodes > super::NODE_LIMIT {
            return None;
        }
        Self::for_nodes(nodes, columns)
            .filter(|plan| plan.price_limit(usize::from(DEFAULT_HORIZON)) >= 4)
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
    rows: TableRows,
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
    fn new(g: &Graph, plan: PricePlan) -> Result<Self, BoundError> {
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
            rows: TableRows::new(g),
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
            for cut in table.cuts(self.root, length) {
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
        // The value is not convex in the prices if a move has two outcomes. The cuts still
        // propose prices, but `lower` can exceed the bound.
        debug_assert!(gap >= 0 || self.rows.exact.moves.iter().any(|m| !m.either.is_empty()));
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
        let mut added = PriceTable::new(&self.rows, price).ok_or(BoundError::Unavailable)?;
        // Drop the old table before filling the new one, which can then use its memory.
        if self.tables.len() >= self.least_tables {
            let indices = 0..self.tables.len();
            let best = (indices.clone()).min_by_key(|&i| self.root.upper(&self.tables[i], length));
            let mut others = indices.filter(|&i| Some(i) != best);
            let slack = others.clone().find(|&i| {
                let cuts = self.tables[i].cuts(self.root, length);
                cuts.into_iter().all(|cut| lower.is_slack(cut))
            });
            if let Some(dropped) = slack.or_else(|| others.next()) {
                self.tables.remove(dropped);
            }
        }
        added.extend(length, stop, stats)?;
        self.tables.push(added);
        Ok(())
    }

    /// The number of cell updates that fill a table for all lengths up to `k`. A table whose rows
    /// are shared needs fewer.
    fn table_work(&self, k: usize) -> u64 {
        self.rows.exact.work(k + 1)
    }

    /// The number of cell updates that fill the tables as they are now.
    fn filled_work(&self) -> u64 {
        let tables = self.tables.iter().map(|table| &table.table);
        tables
            .map(|table| table.rules().rows.work(table.values().count()))
            .sum()
    }

    /// Filling Contour's table seldom takes fewer cell updates than this. It has a similar graph and
    /// at least `strip::W` columns, usually for each CP.
    fn small_work(&self) -> u64 {
        let moves = self
            .rows
            .exact
            .moves
            .iter()
            .map(|moves| moves.iter().count());
        moves.sum::<usize>() as u64 * strip::W as u64 * u64::from(self.root.state.cp)
    }

    fn newest_first(&self) -> impl Iterator<Item = &PriceTable> {
        self.tables.iter().rev()
    }

    fn add(&mut self, price: Prices) -> Option<()> {
        self.tables.push(PriceTable::new(&self.rows, price)?);
        Some(())
    }

    fn bytes(&self) -> usize {
        let tables = self.tables.iter().map(|table| table.table.bytes());
        self.rows.exact.bytes() + self.rows.free_durability.bytes() + tables.sum::<usize>()
    }

    /// Free the lengths above `end`. `extend_to` fills them again.
    fn shorten_to(&mut self, end: usize) {
        for table in &mut self.tables {
            table.table.shorten_to(end + 1);
        }
    }

    /// Drop the oldest table, but keep the last one.
    fn drop_oldest(&mut self) -> Option<()> {
        (self.tables.len() > 1).then(|| {
            self.tables.remove(0);
        })
    }

    /// Extend all tables to length `end`. Drop the oldest ones if there is no memory for all.
    fn extend_all_to(
        &mut self,
        end: usize,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), FillError> {
        loop {
            match self.extend_to(end, stop, stats, |_| true) {
                Err(FillError::OutOfMemory) => self.drop_oldest().ok_or(FillError::OutOfMemory)?,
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
    ) -> Result<(), FillError> {
        let excess = self.tables.len().saturating_sub(self.limit(end));
        self.tables.drain(..excess);
        for table in self.tables.iter_mut().rev() {
            table.extend(end, stop, stats)?;
            if !more(table) {
                break;
            }
        }
        Ok(())
    }
}

/// The rows of a price table and the moves that fill them.
struct Rows {
    layout: Layout,
    /// The row that each node of the graph reads.
    of: Vec<Row>,
    /// The moves of each node of the table. The weight of a move is what it spends and earns.
    moves: Vec<Moves<Move<Term>>>,
}

impl Rows {
    /// Every node reads the row of `owner(node)`, whose values must be upper bounds for the node.
    /// `owner` must return itself for the nodes that it returns.
    fn new(g: &Graph, owner: impl Fn(NodeId) -> NodeId) -> Self {
        let owner_of: Vec<_> = (0..g.edges.len()).map(|id| owner(NodeId(id))).collect();
        let is_owner = |&id: &usize| owner_of[id] == NodeId(id);
        let owners: Vec<_> = (0..g.edges.len()).filter(is_owner).collect();
        // The table numbers only the owners.
        let mut numbers = vec![NodeId(usize::MAX); owner_of.len()];
        for (i, &id) in owners.iter().enumerate() {
            numbers[id] = NodeId(i);
        }
        let number = |NodeId(id): NodeId| numbers[owner_of[id].0];
        let moves = owners.iter().map(|&id| {
            // One step without an action. It cannot be the last step. `Table::best_walk` prefers the
            // first move at a tie, so `witness` never uses Waste Not if durability is free.
            let tick = Move {
                child: number(g.tick[id]),
                gain: 0,
                delay: NonZeroU16::MIN,
                start: 2,
                end: End::Allowed,
                weight: T,
            };
            let to_move = |e: &Edge| Move {
                child: number(e.to.child),
                ..e.to.with_weight(e.term())
            };
            let Moves { single, either } = &g.edges[id];
            Moves {
                single: iter::once(tick).chain(single.iter().map(to_move)).collect(),
                either: (either.iter())
                    .map(|pair| pair.each_ref().map(to_move))
                    .collect(),
            }
        });
        let moves = moves.collect();
        let lengths = usize::from(MAX_HORIZON) + 1;
        let layout = Layout::everything(owners.len(), g.nodes.relaxation.columns, lengths);
        let of = (0..owner_of.len()).map(|id| layout.row(number(NodeId(id))));
        Self {
            of: of.collect(),
            moves,
            layout,
        }
    }

    /// See `Layout::work`.
    fn work(&self, count: usize) -> u64 {
        let moves = |NodeId(row)| self.moves[row].iter().count();
        self.layout.work(count, moves)
    }

    fn bytes(&self) -> usize {
        let moves = self.moves.iter().map(Moves::bytes).sum::<usize>();
        self.layout.bytes() + vec_bytes(&self.of) + vec_bytes(&self.moves) + moves
    }
}

/// The rows of all price tables.
struct TableRows {
    /// One row for each node.
    exact: Arc<Rows>,
    /// The rows if durability is free. Waste Not only saves durability and prevents some actions, so
    /// a state without it has every move of the state with it at the same price. Its row is an upper
    /// bound for both.
    free_durability: Arc<Rows>,
}

impl TableRows {
    fn new(g: &Graph) -> Self {
        Self {
            exact: Arc::new(Rows::new(g, |node| node)),
            free_durability: Arc::new(Rows::new(g, |node| g.without_waste_not(node))),
        }
    }

    fn for_prices(&self, price: Prices) -> &Arc<Rows> {
        if price.dur == 0 {
            &self.free_durability
        } else {
            &self.exact
        }
    }
}

/// The moves of the graph at the prices of a table.
struct PricedMoves {
    rows: Arc<Rows>,
    /// The weight of each move of `rows`.
    weights: Vec<Moves<MaxPlus<i32>>>,
}

impl PricedMoves {
    fn new(rows: &Arc<Rows>, price: Prices) -> Self {
        let weights = rows
            .moves
            .iter()
            .map(|moves| moves.map(|m| price.value(m.weight)));
        Self {
            weights: weights.collect(),
            rows: Arc::clone(rows),
        }
    }

    fn term(&self, step: dp_tables::table::Step) -> Term {
        let moves = &self.rows.moves[step.node.0];
        match step.choice {
            Choice::Move(i) => moves.single[i].weight,
            Choice::Pair { pair, outcome } => moves.either[pair][outcome].weight,
        }
    }
}

impl Rules for PricedMoves {
    type Value = MaxPlus<i32>;

    const LEAST: Self::Value = MaxPlus(NEG);
    const MOST: Self::Value = MaxPlus(-NEG);

    /// A macro has exactly as many steps as its length.
    fn end(&self, left: usize) -> Option<Self::Value> {
        (left == 0).then_some(MaxPlus(0))
    }

    #[inline]
    fn moves(&self, NodeId(row): NodeId) -> impl Iterator<Item = MoveOf<Self>> {
        let weights = self.weights[row].single.iter();
        let moves = self.rows.moves[row].single.iter().zip(weights);
        moves.map(|(m, &weight)| m.with_weight(weight))
    }

    #[inline]
    fn pairs(&self, NodeId(row): NodeId) -> impl Iterator<Item = [MoveOf<Self>; 2]> {
        let weights = self.weights[row].either.iter();
        let pairs = self.rows.moves[row].either.iter().zip(weights);
        pairs.map(|([a, b], &[x, y])| [a.with_weight(x), b.with_weight(y)])
    }

    /// All tables share `rows`, so `PriceTables::bytes` counts it.
    fn bytes(&self) -> usize {
        vec_bytes(&self.weights) + self.weights.iter().map(Moves::bytes).sum::<usize>()
    }
}

/// The value in a column of a row of `PriceTable`.
#[inline]
fn value(row: Cells<'_, MaxPlus<i32>>, column: usize) -> MaxPlus<i32> {
    match row.at(column) {
        Cell::Value(value) => value,
        Cell::Unneeded => unreachable!("the table has every column"),
    }
}

struct PriceTable {
    price: Prices,
    /// `Prices::perfection` for each `perfection_index`.
    perfection: [MaxPlus<i32>; 4],
    table: Table<PricedMoves>,
}
impl PriceTable {
    // Every walk has at most MAX_HORIZON edges. Even after adding
    // positive rewards, an impossible cell stays below NEG / 2.
    fn is_safe(radius: i32) -> bool {
        i64::from(radius) * i64::from(MAX_HORIZON) < i64::from(-NEG) / 3
    }

    /// Return `None` if the prices are too large.
    fn new(rows: &TableRows, price: Prices) -> Option<Self> {
        let rows = rows.for_prices(price);
        let rules = PricedMoves::new(rows, price);
        let weights = rules.weights.iter().flat_map(Moves::iter);
        let radius = weights.map(|v| v.0.abs()).max()?;
        if !Self::is_safe(radius) {
            return None;
        }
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
            table: Table::new(rules, rows.layout.clone()),
        })
    }

    #[cfg(test)]
    fn build(
        rows: &TableRows,
        horizon: usize,
        price: Prices,
        stop: &AtomicFlag,
    ) -> Result<Self, BoundError> {
        let mut stats = Statistics::default();
        let mut result = Self::new(rows, price).ok_or(BoundError::Unavailable)?;
        result.extend(horizon, stop, &mut stats)?;
        Ok(result)
    }

    fn extend(
        &mut self,
        end: usize,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), FillError> {
        let count = self.table.values().count();
        let result = self.table.extend(end + 1, stop);
        let values = self.table.values();
        let added = (count..values.count()).map(|k| values.layout().filled_cells(k));
        stats.bound_values = stats.bound_values.saturating_add(added.sum());
        result
    }

    /// The values of `node` in a walk of `k` steps.
    #[inline]
    fn row(&self, k: usize, node: NodeId) -> Cells<'_, MaxPlus<i32>> {
        let values = self.table.values();
        let row = self.table.rules().rows.of[node.0];
        let cells = values.cells(k, row);
        cells.expect("the table has every row")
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
        debug_assert!(self.table.values().layout().needed(k).contains(p));
        let v = value(self.row(k, node), p);
        if v.0 < NEG / 2 {
            return NEG;
        }
        (v * self.credit(s.into(), s.effects, k)).0
    }

    /// The terms of `witness`, without and with Trained Perfection if it is available.
    fn cuts(&self, root: Root, k: usize) -> Vec<Term> {
        match self.witness(root.state, k, root.column) {
            Some(term) if root.state.effects.trained_perfection_available() => {
                (term * optional_perfection()).into_iter().collect()
            }
            term => term.into_iter().collect(),
        }
    }

    // Differentiate only along a maximizing walk. A tie supplies a valid
    // supporting plane regardless of which maximizing successor we take.
    fn witness(&self, root: SimulationState, k: usize, p: usize) -> Option<Term> {
        let v = self.upper(root, k, NodeId(0), p);
        if v == NEG {
            return None;
        }
        let rules = self.table.rules();
        let walk = self.table.best_walk(k, rules.rows.of[0], p);
        let term = (walk.into_iter()).fold(budget(root, k), |term, step| term * rules.term(step));
        assert_eq!(
            term.widen()
                .eval(self.price.coordinates().map(i64::from), i64::from(UNIT))
                * MaxPlus(i64::from(self.price.perfection(root.effects).0)),
            MaxPlus(i64::from(v))
        );
        Some(term)
    }
}
/// Whether a bound proves that no macro meets a requirement. The function that returns it says which
/// one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// No macro meets the requirement.
    Excluded,
    /// No proof was found, or finding one costs too much.
    Unknown,
}

pub(super) struct Bound {
    nodes: Nodes<Grid>,
    prices: PriceTables,
    /// The cell updates that `choose_prices` has allowed for so far.
    chosen_work: u64,
    /// Whether `build` stopped adding tables because of `enough`.
    pub(super) stopped_early: bool,
    pub(super) candidate_lengths: RangeInclusive<u8>,
}

impl SearchMemory for Bound {
    fn bytes(&self) -> usize {
        self.nodes.bytes() + self.prices.bytes()
    }

    fn free_least_useful(&mut self) -> Option<()> {
        self.prices.drop_oldest()
    }
}

impl Bound {
    /// The number of values for one length in a table where no nodes share a row.
    pub(super) fn layer_size(&self) -> usize {
        self.prices.rows.exact.layout.filled_cells(0)
    }

    pub(super) fn axis(&self) -> Axis {
        self.nodes.relaxation.axis
    }

    /// Stop adding tables once `enough` returns true for the number of cell updates that filled the
    /// tables so far.
    pub(super) fn build(
        settings: HorizonSettings,
        axis: Axis,
        enough: impl Fn(u64) -> bool,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Result<Self, CapExcluded>, BoundError> {
        let mut g = Graph::compile(*settings, axis, stop)?;
        let columns = g.nodes.relaxation.columns;
        let split = |nodes| PricePlan::for_split(nodes, columns);
        let plan = if let Some(plan) = g.split_nodes().and_then(split) {
            g.split_heart();
            plan
        } else {
            PricePlan::for_nodes(g.edges.len(), columns).ok_or(BoundError::Unavailable)?
        };
        let mut horizon = usize::from(DEFAULT_HORIZON);
        let mut prices = PriceTables::new(&g, plan)?;
        let root = prices.root;
        let mut price = Prices::default();
        let mut current = 1;
        let mut stopped_early = false;
        while !prices.full(current) {
            let first_price = prices.tables.is_empty();
            if prices.add(price).is_none() {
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
            let work = prices.filled_work();
            // `enough` can plan Contour's bound, which takes time too.
            if work > prices.small_work() && enough(work) {
                stopped_early = true;
                break;
            }
            let Some(proposal) = prices.propose(&mut RootCuts::new(current)) else {
                break;
            };
            price = proposal.price;
            // The first price is enough for easy crafts. For the others, check whether a macro of
            // any length can reach the cap before building more tables.
            if first_price {
                match Classes::new(&g).check_cap(stop) {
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
            nodes: g.nodes,
            prices,
            chosen_work: 0,
            stopped_early,
            candidate_lengths: current as u8..=last_candidate_length,
        }))
    }

    /// Check whether a macro of `steps` steps can reach the cap.
    ///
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
    ) -> Result<Verdict, SolverException> {
        let k = usize::from(steps.get());
        let prices = &mut self.prices;
        let work = prices.table_work(k);
        let affordable = |chosen_work| work <= search_work.saturating_sub(chosen_work);
        if !affordable(self.chosen_work) {
            return Ok(Verdict::Unknown);
        }
        prices.least_tables = LARGE_SEARCH_PRICES;
        // If a bound is unavailable then the search can continue with the tables that are left.
        if BoundError::optional(prices.extend_all_to(k, stop, stats))?.is_none() {
            return Ok(Verdict::Unknown);
        }
        let mut cuts = RootCuts::new(k);
        while !prices.excludes(k) {
            if !affordable(self.chosen_work) {
                return Ok(Verdict::Unknown);
            }
            let Some(proposal) = prices.propose(&mut cuts) else {
                return Ok(Verdict::Unknown);
            };
            self.chosen_work += work;
            if BoundError::optional(prices.replace(&proposal, stop, stats))?.is_none() {
                return Ok(Verdict::Unknown);
            }
        }
        Ok(Verdict::Excluded)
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

impl SearchMemory for RemainingLayers<'_> {
    fn bytes(&self) -> usize {
        self.bound.bytes()
    }

    /// Free the part that this layer and the later ones do not read, then the oldest table.
    fn free_least_useful(&mut self) -> Option<()> {
        let bytes = self.bytes();
        self.bound.prices.shorten_to(self.remaining.into());
        if self.bytes() < bytes {
            return Some(());
        }
        self.bound.free_least_useful()
    }
}

impl RemainingLayers<'_> {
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
        let nodes = &self.bound.nodes;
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
    #[inline]
    fn upper(&self, states: States) -> i32x8 {
        let ChildBound { bound, steps_left } = self.child;
        let nodes = &bound.nodes;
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
                let row = table.row(k, node);
                let values = i32x8::new(demand.map(|demand| value(row, demand as usize).0));
                let MaxPlus(upper) = MaxPlus(values) * table.credit(resources, self.effects, k);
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
        let nodes = &self.bound.nodes;
        let cases = WorstCase::split(state.unreliable_quality, nodes.loss_samples);
        cases.as_slice().iter().all(|case| {
            (nodes.find(case.node(state.effects)))
                .is_none_or(|node| self.node_allows(node, state, case.earned(state.quality)))
        })
    }

    #[inline]
    fn node_allows(self, node: NodeId, state: SimulationState, earned: u32) -> bool {
        let k = usize::from(self.steps_left.get());
        let nodes = &self.bound.nodes;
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
