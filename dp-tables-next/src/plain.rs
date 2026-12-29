//! The fill in its simplest form: every node and every demand with every budget, one thread and no
//! buffers.
#[cfg(test)]
use crate::{Bound, Position};
use crate::{
    Complete, Encoding, Node, Outcomes, Plan,
    stages::{Move, Packed},
};

/// The rows of a layer, each with its columns.
pub(crate) type Layer<V> = Vec<Vec<V>>;

impl<N: Node, C: Encoding> Plan<N, C> {
    /// The layer after `earlier`.
    pub(crate) fn next_layer(&self, earlier: &[Layer<C::Cell>]) -> Layer<C::Cell> {
        let budget = earlier.len();
        let nothing = match self.complete {
            Complete::Whenever => self.cells.complete(),
            Complete::WithLeftovers | Complete::Exactly => self.cells.no_walk(),
        };
        let cell = |moves: &[Move<C::Weight>], demand| {
            let values = moves.iter().map(|m| self.value(earlier, m, budget, demand));
            values.fold(nothing, |best, value| self.cells.better(best, value))
        };
        let row = |moves: &Vec<_>| {
            (0..self.columns)
                .map(|demand| cell(moves, demand))
                .collect()
        };
        self.moves.iter().map(row).collect()
    }

    /// The best value of a walk that begins with `m`.
    pub(crate) fn value(
        &self,
        layers: &[Layer<C::Cell>],
        m: &Move<C::Weight>,
        budget: usize,
        demand: usize,
    ) -> C::Cell {
        match m.map(|(packed, _)| self.outcome_value(layers, packed, budget, demand)) {
            Outcomes::Single(value) => value,
            Outcomes::Worst([a, b]) => self.cells.worse(a, b),
        }
    }

    pub(crate) fn outcome_value(
        &self,
        layers: &[Layer<C::Cell>],
        packed: Packed<C::Weight>,
        budget: usize,
        demand: usize,
    ) -> C::Cell {
        if usize::from(packed.needs) > budget {
            return self.cells.no_walk();
        }
        let left = budget - usize::from(packed.cost);
        let missing = demand.saturating_sub(packed.cover.into());
        let mut after = layers[left][packed.child.row() as usize][missing];
        if self.can_end(packed, left, missing) {
            after = self.cells.better(after, self.cells.complete());
        }
        self.cells.earn(after, packed.weight)
    }

    /// Whether a walk can end with a move after which this budget and this demand are left.
    pub(crate) fn can_end(&self, packed: Packed<C::Weight>, left: usize, missing: usize) -> bool {
        match self.complete {
            Complete::WithLeftovers => packed.child.ends() && missing == 0,
            Complete::Exactly => packed.child.ends() && missing == 0 && left == 0,
            Complete::Whenever => true,
        }
    }

    /// A table with every bound of the plan, for tests of `Reserved::fill`.
    #[cfg(test)]
    pub(crate) fn fill_plain(&self) -> PlainTable<'_, N, C> {
        let mut layers = Vec::new();
        for _ in 0..self.layers {
            layers.push(self.next_layer(&layers));
        }
        PlainTable { plan: self, layers }
    }
}

#[cfg(test)]
pub(crate) struct PlainTable<'a, N, C: Encoding> {
    plan: &'a Plan<N, C>,
    layers: Vec<Layer<C::Cell>>,
}

#[cfg(test)]
impl<N: Node, C: Encoding> PlainTable<'_, N, C> {
    /// The rules are those of `Table`, but no demand is left out.
    pub(crate) fn bound(&self, position: Position<N>) -> Bound<C::Score> {
        let Position {
            node,
            budget,
            demand,
        } = position;
        if budget < 0 {
            return Bound::NoWalk;
        }
        let place = self.plan.rows.of.get(&node);
        let (Some(place), Some(layer)) = (place, self.layers.get(budget as usize)) else {
            return Bound::Unknown;
        };
        let demand = demand.clamp(0, self.plan.columns as i32 - 1) as usize;
        let score = self.plan.cells.score(layer[place.index][demand]);
        score.map_or(Bound::NoWalk, Bound::AtMost)
    }
}
