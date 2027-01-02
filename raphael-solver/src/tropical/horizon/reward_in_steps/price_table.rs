//! One table of the bound, with fixed prices.
use super::{
    prices::{NO_WALK, Prices, UNIT},
    state::{Resources, Term, budget, held, optional_perfection, perfection_index},
    template_graph::{Places, TemplateGraph},
};
use crate::AtomicFlag;
use crate::tropical::{Statistics, template_graph::Template};
use dp_tables::{Bounds, BuildError, Growing, Points, Position};
use raphael_sim::{Effects, SimulationState};
use tropical_algebra::{MaxPlus, number::Number};

pub(super) struct PriceTable {
    pub(super) price: Prices,
    perfection: [MaxPlus<i32>; 4],
    pub(super) table: Growing<Template, Points>,
    last_cuts: Option<(u8, Vec<Term>)>,
}

impl PriceTable {
    pub(super) fn new(graph: &TemplateGraph, price: Prices) -> Result<Self, BuildError> {
        let shape = graph.for_prices(price);
        let plan = shape.earns(Points, |edge| {
            let worths = edge
                .changes(&graph.changes)
                .iter()
                .map(|&change| price.worth(change));
            worths.max().expect("every edge has a change") - UNIT * edge.value_below_first_outcome()
        })?;
        let mut perfection = [MaxPlus(0); 4];
        for (available, active) in [(false, false), (true, false), (false, true), (true, true)] {
            let effects = Effects::new()
                .with_trained_perfection_available(available)
                .with_trained_perfection_active(active);
            perfection[perfection_index(effects)] = price.perfection(effects);
        }
        Ok(Self {
            price,
            perfection,
            table: plan.into_growing()?,
            last_cuts: None,
        })
    }

    pub(super) fn extend(
        &mut self,
        end: u8,
        stop: &AtomicFlag,
        stats: &mut Statistics,
    ) -> Result<(), BuildError> {
        let filled = self.table.filled_cells();
        let result = self.table.extend_to(end.into(), stop);
        let added = self.table.filled_cells() - filled;
        stats.bound_values = stats.bound_values.saturating_add(added);
        result
    }

    #[inline]
    pub(super) fn credit<N: Number>(
        &self,
        resources: Resources<N>,
        effects: Effects,
        k: u8,
    ) -> MaxPlus<N> {
        // `PriceDomain::prices` limits the part for CP and durability to `LARGEST_CREDIT`.
        let MaxPlus(common) =
            self.price.value(held(effects, k)) * self.perfection[perfection_index(effects)];
        self.price.value(resources.term()) * MaxPlus(N::splat(common))
    }

    #[inline]
    pub(super) fn bounds(&self, k: u8, places: Places) -> Bounds<'_, Points> {
        let place = places.for_prices(self.price);
        self.table.row(place, k.into())
    }

    pub(super) fn upper(&self, s: SimulationState, k: u8, places: Places, demand: i32) -> i32 {
        let value = self.bounds(k, places).bound(demand, NO_WALK);
        if value == NO_WALK {
            return NO_WALK;
        }
        (MaxPlus(value) * self.credit(s.into(), s.effects, k)).0
    }

    /// The table must be filled up to `k`.
    pub(super) fn cuts(&mut self, graph: &TemplateGraph, root: Root, k: u8) -> &[Term] {
        let cuts = match self.last_cuts.take() {
            Some((length, cuts)) if length == k => cuts,
            _ => match self.witness(graph, root, k) {
                Some(term) if root.state.effects.trained_perfection_available() => {
                    (term * optional_perfection()).into_iter().collect()
                }
                term => term.into_iter().collect(),
            },
        };
        &self.last_cuts.insert((k, cuts)).1
    }

    pub(super) fn witness(&self, graph: &TemplateGraph, root: Root, k: u8) -> Option<Term> {
        let start = Position {
            node: graph.root(),
            budget: k.into(),
            demand: root.demand,
        };
        let walk = self.table.best_walk(start).ok()?;
        let edges = walk.edges(&graph.graph);
        let term = edges.fold(budget(root.state, k), |term, edge| {
            let changes = edge.changes(&graph.changes).iter();
            let best = changes.max_by_key(|&&change| self.price.worth(change));
            let change = best.expect("every edge has a change");
            term * change.term() * Term::new(-edge.value_below_first_outcome(), [0; 4])
        });
        assert_eq!(
            term.widen()
                .eval(self.price.coordinates().map(i64::from), i64::from(UNIT))
                * MaxPlus(i64::from(self.price.perfection(root.state.effects).0)),
            MaxPlus(i64::from(root.upper(self, k)))
        );
        Some(term)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Root {
    pub(super) state: SimulationState,
    pub(super) places: Places,
    pub(super) demand: i32,
    /// In units of `1 / UNIT`.
    pub(super) target: i32,
}

impl Root {
    pub(super) fn upper(self, table: &PriceTable, k: u8) -> i32 {
        table.upper(self.state, k, self.places, self.demand)
    }
}
