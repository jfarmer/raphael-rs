//! The subproblem of the relaxation: the best macro of each length if the multipliers are the
//! prices of the resources. A macro is a walk in the `TemplateGraph`.
use super::{
    cutting_planes::{Cut, Multipliers, NO_WALK, UNIT},
    steps::{
        AFTER_NORMAL, Missing, Places, Resources, TemplateGraph, held_by_state, held_in_effects,
        optional_perfection, perfection_index,
    },
};
use crate::{AtomicFlag, tropical::template_graph::Template};
use dp_tables::{Bounds, BuildError, Growing, Points, Position};
use raphael_sim::{Effects, SimulationState};
use tropical_algebra::{MaxPlus, lagrangian::LagrangianSubproblem, number::Number};

pub(super) struct Subproblem {
    pub(super) multipliers: Multipliers,
    value_of_perfection: [i32; 4],
    pub(super) table: Growing<Template, Points>,
    last_cuts: Option<(u8, Vec<Cut>)>,
}

impl Subproblem {
    pub(super) fn new(graph: &TemplateGraph, multipliers: Multipliers) -> Result<Self, BuildError> {
        let shape = graph.shape_for(multipliers);
        let plan = shape.earns(Points, |edge| {
            let rewards = edge
                .changes(&graph.changes)
                .iter()
                .map(|&change| multipliers.reduced_reward(change));
            rewards.max().expect("every edge has a change")
                - UNIT * edge.value_below_first_outcome()
        })?;
        let mut value_of_perfection = [0; 4];
        for (available, active) in [(false, false), (true, false), (false, true), (true, true)] {
            let effects = Effects::new()
                .with_trained_perfection_available(available)
                .with_trained_perfection_active(active);
            value_of_perfection[perfection_index(effects)] =
                multipliers.value_of_perfection(effects);
        }
        Ok(Self {
            multipliers,
            value_of_perfection,
            table: plan.into_growing()?,
            last_cuts: None,
        })
    }

    pub(super) fn solve_to(
        &mut self,
        length: u8,
        stop: &AtomicFlag,
        bound_values: &mut usize,
    ) -> Result<(), BuildError> {
        let filled = self.table.filled_cells();
        let result = self.table.extend_to(length.into(), stop);
        let added = self.table.filled_cells() - filled;
        *bound_values = bound_values.saturating_add(added);
        result
    }

    #[inline]
    pub(super) fn longest_walks(&self, length: u8, places: Places) -> Bounds<'_, Points> {
        let place = places.place_for(self.multipliers);
        self.table.row(place, length.into())
    }

    #[inline]
    pub(super) fn value_of_resources<N: Number>(
        &self,
        resources: Resources<N>,
        effects: Effects,
        length: u8,
    ) -> N {
        // `MOST_VALUE_OF_RESOURCES` limits the part for CP and durability.
        let common = self.multipliers.value(held_in_effects(effects, length))
            + self.value_of_perfection[perfection_index(effects)];
        self.multipliers.value(resources.balance()) + N::splat(common)
    }

    /// The most reward that a walk from `state` can earn, or `NO_WALK`.
    pub(super) fn completion_bound(
        &self,
        state: SimulationState,
        length: u8,
        places: Places,
        demand: i32,
    ) -> i32 {
        let walk = self.longest_walks(length, places).bound(demand, NO_WALK);
        if walk == NO_WALK {
            return NO_WALK;
        }
        walk + self.value_of_resources(state.into(), state.effects, length)
    }

    pub(super) fn dual_function(&self, root: Root, length: u8) -> i32 {
        self.completion_bound(root.state, length, root.places, root.demand)
    }

    /// The subproblem must be solved up to `length`.
    pub(super) fn cuts(&mut self, graph: &TemplateGraph, root: Root, length: u8) -> &[Cut] {
        let cuts = match self.last_cuts.take() {
            Some((last_length, cuts)) if last_length == length => cuts,
            _ => match self.cut_of_longest_walk(graph, root, length) {
                Some(cut) if root.state.effects.trained_perfection_available() => {
                    (cut * optional_perfection()).into_iter().collect()
                }
                cut => cut.into_iter().collect(),
            },
        };
        &self.last_cuts.insert((length, cuts)).1
    }

    pub(super) fn cut_of_longest_walk(
        &self,
        graph: &TemplateGraph,
        root: Root,
        length: u8,
    ) -> Option<Cut> {
        let start = Position {
            node: graph.root(),
            budget: length.into(),
            demand: root.demand,
        };
        let walk = self.table.best_walk(start).ok()?;
        let edges = walk.edges(&graph.graph);
        let cut = edges.fold(held_by_state(root.state, length), |cut, edge| {
            let changes = edge.changes(&graph.changes).iter();
            let best = changes.max_by_key(|&&change| self.multipliers.reduced_reward(change));
            let change = best.expect("every edge has a change");
            cut * change.balance() * Cut::new(-edge.value_below_first_outcome(), [0; 4])
        });
        let coordinates = self.multipliers.coordinates().map(i64::from);
        let MaxPlus(value) = cut.widen::<i64>().eval(coordinates, UNIT.into());
        let perfection = self.multipliers.value_of_perfection(root.state.effects);
        assert_eq!(
            value + i64::from(perfection),
            self.dual_function(root, length).into()
        );
        Some(cut)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Query<'a> {
    pub(super) graph: &'a TemplateGraph,
    pub(super) root: Root,
    pub(super) length: u8,
}

impl LagrangianSubproblem<4> for Subproblem {
    type Query<'a> = Query<'a>;
    type Multipliers = Multipliers;

    fn multipliers(&self) -> Multipliers {
        self.multipliers
    }

    fn dual_value(&self, query: Query<'_>) -> i32 {
        self.dual_function(query.root, query.length)
    }

    fn cuts(&mut self, query: Query<'_>) -> &[Cut] {
        self.cuts(query.graph, query.root, query.length)
    }
}

/// The start of the craft, where the dual function is the bound of the whole craft.
#[derive(Clone, Copy)]
pub(super) struct Root {
    pub(super) state: SimulationState,
    pub(super) places: Places,
    pub(super) demand: i32,
    /// In units of `1 / UNIT`.
    pub(super) target: i32,
}

impl Root {
    pub(super) fn new(graph: &TemplateGraph) -> Self {
        let sim = &graph.settings.simulator_settings;
        let Missing { demand, reward } = graph.roles.missing_at_start(sim);
        Self {
            state: SimulationState::new(sim),
            places: graph
                .find(Effects::initial(sim), AFTER_NORMAL)
                .expect("the graph has its root"),
            demand,
            target: reward * UNIT,
        }
    }
}
