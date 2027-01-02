//! The tables at different prices, and how the next prices are chosen.
use super::{
    price_table::{PriceTable, Root},
    prices::{PriceDomain, Prices, Proposal, RootCuts, UNIT},
    state::Missing,
    template_graph::{AFTER_NORMAL, Edge, TemplateGraph},
};
use crate::AtomicFlag;
use crate::tropical::{
    CellUpdates, Statistics, TABLE_BYTES,
    horizon::{DEFAULT_HORIZON, MAX_HORIZON, NoAnswer, Reason, Verdict},
    template_graph::Template,
};
use dp_tables::memory::OutOfMemory;
use dp_tables::{BuildError, Refusal, Shape};
use raphael_sim::{Effects, SimulationState};
use tropical_algebra::simplex::Unsolved;

const MAXIMUM_TABLES: usize = 12;
const TOLERANCE: i64 = 2;

pub(super) struct PriceTables {
    pub(super) graph: TemplateGraph,
    pub(super) root: Root,
    domain: PriceDomain,
    plan: PricePlan,
    /// The plan never drops tables if there are at most this many.
    pub(super) least_tables: usize,
    pub(super) tables: Vec<PriceTable>,
}

impl PriceTables {
    pub(super) fn new(graph: TemplateGraph, plan: PricePlan) -> Result<Self, NoAnswer> {
        let model = &graph.model;
        let sim = &model.settings.simulator_settings;
        let Missing { demand, reward } = model.terms.missing_at_start(sim);
        Ok(Self {
            root: Root {
                state: SimulationState::new(sim),
                places: graph
                    .find(Effects::initial(sim), AFTER_NORMAL)
                    .expect("the graph has its root"),
                demand,
                target: reward * UNIT,
            },
            domain: PriceDomain::new(sim).map_err(|Unsolved| Reason::NoBound)?,
            plan,
            least_tables: 0,
            tables: Vec::with_capacity(plan.table_limit(DEFAULT_HORIZON)),
            graph,
        })
    }

    pub(super) fn check_length(
        &mut self,
        k: u8,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<Verdict, BuildError> {
        self.drop_excess(k);
        for table in self.tables.iter_mut().rev() {
            table.extend(k, stop, stats)?;
            if self.root.upper(table, k) < self.root.target {
                return Ok(Verdict::Impossible);
            }
        }
        Ok(Verdict::Unknown)
    }

    pub(super) fn rules_out(&self, k: u8) -> bool {
        (self.tables.iter()).any(|table| self.root.upper(table, k) < self.root.target)
    }

    /// Return `None` if there are no new prices or if they would lower the bound of the root by at
    /// most `TOLERANCE`.
    pub(super) fn propose(&mut self, cuts: &mut RootCuts) -> Option<Proposal> {
        let length = cuts.length;
        for table in &mut self.tables {
            for &cut in table.cuts(&self.graph, self.root, length) {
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
        debug_assert!(gap >= 0 || self.graph.model.settings.simulator_settings.adversarial);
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

    /// Never replace the table that bounds the root best.
    pub(super) fn replace(
        &mut self,
        proposal: &Proposal,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), BuildError> {
        let &Proposal {
            length,
            price,
            lower,
        } = proposal;
        let mut added = PriceTable::new(&self.graph, price)?;
        // Drop the old table before filling the new one, which can then use its memory.
        if self.tables.len() >= self.least_tables {
            let indices = 0..self.tables.len();
            let best = (indices.clone()).min_by_key(|&i| self.root.upper(&self.tables[i], length));
            let mut others = indices.filter(|&i| Some(i) != best);
            let slack = others.clone().find(|&i| {
                let cuts = self.tables[i].cuts(&self.graph, self.root, length);
                cuts.iter().all(|&cut| lower.is_slack(cut))
            });
            if let Some(dropped) = slack.or_else(|| others.next()) {
                self.tables.remove(dropped);
            }
        }
        added.extend(length, stop, stats)?;
        self.tables.push(added);
        Ok(())
    }

    pub(super) fn add(&mut self, price: Prices) -> Result<(), BuildError> {
        self.tables.push(PriceTable::new(&self.graph, price)?);
        Ok(())
    }

    pub(super) fn extend_to(
        &mut self,
        end: u8,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), BuildError> {
        self.drop_excess(end);
        loop {
            let mut tables = self.tables.iter_mut().rev();
            match tables.try_for_each(|table| table.extend(end, stop, stats)) {
                Err(BuildError::Refused(Refusal::OutOfMemory)) => self.free_oldest()?,
                result => return result,
            }
        }
    }

    fn limit(&self, end: u8) -> usize {
        self.plan.table_limit(end).max(self.least_tables)
    }

    pub(super) fn is_full(&self, end: u8) -> bool {
        self.tables.len() >= self.limit(end)
    }

    fn drop_excess(&mut self, end: u8) {
        let excess = self.tables.len().saturating_sub(self.limit(end));
        self.tables.drain(..excess);
    }

    /// The oldest table has zero prices and excludes the fewest states.
    pub(super) fn free_oldest(&mut self) -> Result<(), OutOfMemory> {
        if self.tables.len() <= 1 {
            return Err(OutOfMemory);
        }
        self.tables.remove(0);
        Ok(())
    }

    pub(super) fn free_above(&mut self, end: u8) {
        for table in &mut self.tables {
            table.table.free_above(end.into());
        }
    }

    pub(super) fn newest_first(&self) -> impl Iterator<Item = &PriceTable> {
        self.tables.iter().rev()
    }

    pub(super) fn table_work(&self, k: u8) -> CellUpdates {
        CellUpdates(self.graph.exact.update_count(k.into()))
    }

    pub(super) fn filled_work(&self) -> CellUpdates {
        let tables = self.tables.iter();
        CellUpdates(tables.map(|table| table.table.update_count()).sum())
    }

    pub(super) fn bytes(&self) -> usize {
        let tables = self.tables.iter().map(|table| table.table.own_bytes());
        self.graph.bytes + tables.sum::<usize>()
    }
}

#[derive(Clone, Copy)]
pub(super) struct PricePlan {
    lengths: usize,
}

impl PricePlan {
    pub(super) fn new(lengths: usize) -> Option<Self> {
        (lengths > usize::from(DEFAULT_HORIZON)).then_some(Self { lengths })
    }

    pub(super) fn for_shape(shape: &Shape<Template, Edge>) -> Option<Self> {
        let bytes = shape.cells_per_budget().saturating_mul(size_of::<i32>());
        Self::new(TABLE_BYTES / bytes)
    }

    pub(super) fn table_limit(self, end: u8) -> usize {
        MAXIMUM_TABLES.min(self.lengths / (usize::from(end.max(DEFAULT_HORIZON)) + 1))
    }

    // Trade at most one table for more lengths.
    pub(super) fn extended_horizon(self, tables: usize) -> u8 {
        let keep = tables.saturating_sub(1).max(1);
        (self.lengths / keep - 1).min(usize::from(MAX_HORIZON)) as u8
    }

    pub(super) fn horizon_after(self, horizon: u8) -> Option<u8> {
        // The search cannot use a bound that excludes every length, so continue at the next one.
        if horizon != DEFAULT_HORIZON {
            return None;
        }
        let limit = self.table_limit(horizon);
        let extended = self.extended_horizon(limit);
        (extended > horizon).then_some(extended)
    }
}
