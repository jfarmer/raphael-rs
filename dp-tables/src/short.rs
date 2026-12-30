//! A short way from a graph to a plan, for a solver that needs one table with one score.
use crate::{
    AtomicFlag, BuildError, Complete, Cost, Cover, End, Graph, Node, Plan, Points, Scope, Scratch,
    Time,
};

/// An edge that has its own cost, cover and score, so that `Graph::plan` needs no closures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Move {
    cost: Cost,
    cover: Cover,
    score: i32,
}

impl Move {
    /// A move that covers and earns nothing. A walk can end with it. See `Cost::new`.
    pub fn costs(spends: i32) -> Self {
        Self {
            cost: Cost::new(spends),
            cover: Cover::new(0, End::Allowed),
            score: 0,
        }
    }

    /// See `Cost::needs`.
    #[must_use]
    pub fn needs(self, budget: i32) -> Self {
        let cost = self.cost.needs(budget);
        Self { cost, ..self }
    }

    #[must_use]
    pub fn covers(self, demand: i32) -> Self {
        let cover = Cover::new(demand, self.cover.end);
        Self { cover, ..self }
    }

    #[must_use]
    pub fn earns(self, score: i32) -> Self {
        Self { score, ..self }
    }

    /// No walk can end with this move. If a solver forgets this call, a bound can be higher, but never
    /// too low.
    #[must_use]
    pub fn cannot_end(self) -> Self {
        let cover = Cover::new(self.cover.demand, End::Forbidden);
        Self { cover, ..self }
    }
}

impl<N: Node> Graph<N, Move> {
    /// The plan of a table that has every node with every amount of budget up to `budget`, and every
    /// demand up to `demand`. Every move must spend budget. For example, `graph.plan(5, Complete::WithLeftovers, 8)` has a budget of 5
    /// and a demand of 8.
    ///
    /// The stages from `Graph::costs` to `Shape::earns` can do more: several tables from one graph,
    /// moves that cost nothing, `Scope::FromRoot`, and other encodings than `Points`.
    pub fn plan(
        &self,
        budget: u16,
        complete: Complete,
        demand: u16,
    ) -> Result<Plan<N, Points>, BuildError> {
        // `covers` uses this only with `Scope::FromRoot`.
        let scratch = Scratch {
            bytes: 0,
            stop: &AtomicFlag::new(),
        };
        self.costs(
            Scope::Everything(budget),
            complete,
            Time::budget(),
            |_, m, _| m.cost,
        )?
        .covers(demand, &scratch, |m| m.cover)?
        .earns(Points, |m| m.score)
    }
}
