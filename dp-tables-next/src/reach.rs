//! Whether a position may have a complete walk, without a table.
use crate::{
    BuildError, Cost, Cover, End, Graph, Node, Outcomes, Position, Refusal, Scratch,
    graph::{EdgeId, NodeId},
    stages::read_edges,
};

impl<N: Node, E> Graph<N, E> {
    /// Whether `from` may have a complete walk. `false` is a proof that it has none. `true` proves
    /// nothing.
    ///
    /// This does not need a table. Unlike `costs`, it allows cycles that cost nothing, but not cycles
    /// that give budget back.
    ///
    /// # Panics
    ///
    /// Panics if the graph does not have the node.
    pub fn may_have_walk(
        &self,
        from: Position<N>,
        scratch: &Scratch<'_>,
        read: impl Fn(&N, &E, &N) -> (Cost, Cover),
    ) -> Result<bool, BuildError> {
        let NodeId(start) = self.ids[&from.node];
        let start = start as usize;
        let demand = from.demand.max(0);
        let edges = read_edges(self, read);
        let spent = least_spent(self, &edges, start).ok_or(Refusal::CheapCycle)?;
        // A walk never arrives in a node with more budget than this.
        let budgets =
            (spent.iter()).map(|spent| spent.map_or(-1, |spent| i64::from(from.budget) - spent));
        let lengths: Vec<_> = budgets
            .map(|most| usize::try_from(most + 1).unwrap_or(0))
            .collect();
        let cells = lengths.iter().sum::<usize>();
        if cells.saturating_mul(size_of::<Option<i32>>()) > scratch.bytes {
            return Err(Refusal::TooLarge.into());
        }
        // The most demand that a walk from each node with each budget covers, up to `demand`. `None` if
        // no walk can end.
        let mut most: Vec<Vec<Option<i32>>> =
            lengths.iter().map(|&length| vec![None; length]).collect();
        let mut changed = true;
        // Moves that cost nothing or give budget back read cells that can still change.
        while changed {
            if scratch.stop.is_set() {
                return Err(BuildError::Interrupted);
            }
            changed = false;
            for budget in 0..lengths.iter().copied().max().unwrap_or(0) {
                for (node, moves) in self.moves.iter().enumerate() {
                    if budget >= lengths[node] {
                        continue;
                    }
                    let outcome = |(NodeId(to), EdgeId(edge)): (NodeId, EdgeId)| {
                        let (cost, cover) = edges[edge as usize];
                        if i64::from(cost.needs) > budget as i64 {
                            return None;
                        }
                        let left = budget as i64 - i64::from(cost.spends);
                        let next = most[to as usize][left as usize];
                        let next = next.max((cover.end == End::Allowed).then_some(0));
                        next.map(|next| next.saturating_add(cover.demand.max(0)).min(demand))
                    };
                    // `None` is less than every number.
                    let values = moves.iter().map(|&outcomes| match outcomes.map(outcome) {
                        Outcomes::Single(value) => value,
                        Outcomes::Worst([a, b]) => a.min(b),
                    });
                    let best = values.max().flatten();
                    if best > most[node][budget] {
                        most[node][budget] = best;
                        changed = true;
                    }
                }
            }
        }
        Ok(most[start].last().is_some_and(|&most| most == Some(demand)))
    }
}

/// The least that a walk from `start` to each node spends, or `None` if a cycle gives budget back. A
/// node that no walk reaches has no number. This also counts walks that the budget does not allow.
fn least_spent<N, E>(
    graph: &Graph<N, E>,
    edges: &[(Cost, Cover)],
    start: usize,
) -> Option<Vec<Option<i64>>> {
    let mut spent = vec![None; graph.moves.len()];
    spent[start] = Some(0);
    // Without such a cycle, the cheapest walk to a node visits no node twice.
    for _ in 0..spent.len() {
        let mut changed = false;
        for (from, moves) in graph.moves.iter().enumerate() {
            let Some(before) = spent[from] else {
                continue;
            };
            for &outcomes in moves {
                outcomes.map(|(NodeId(to), EdgeId(edge))| {
                    let after = before + i64::from(edges[edge as usize].0.spends);
                    let least = &mut spent[to as usize];
                    if least.is_none_or(|least| after < least) {
                        *least = Some(after);
                        changed = true;
                    }
                });
            }
        }
        if !changed {
            return Some(spent);
        }
    }
    None
}
