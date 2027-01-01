//! A graph for tables that count steps. What a step is worth can differ from table to table, so each
//! edge keeps all ways to take it.
use super::{
    Amounts, Craft, Source, State, View,
    explore::{self, Explorer, MergedStep, Setup, SourceBuffs},
    round_up,
};
use crate::{AtomicFlag, actions::FULL_SEARCH_ACTIONS};
use dp_tables::{
    BuildError, Graph, GraphBuilder, Outcomes,
    memory::{Buffer, MemoryBudget, OutOfMemory},
};
use raphael_sim::Effects;
use smallvec::SmallVec;

/// Steps that spend and cover the same and lead to the same nodes are one edge, which is worth as much
/// as the best of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    /// An index into `Counted::ways`.
    ways: u32,
    way_count: u32,
    pub steps: u8,
    /// Progress or quality in the units of the selected target.
    pub toward_target: u16,
    pub can_end: bool,
    /// How much less value the step gives than with the first outcome.
    less_value: i32,
}

impl Edge {
    pub fn less_value(&self) -> i32 {
        self.less_value
    }

    pub fn ways<'a, W>(&self, ways: &'a [W]) -> &'a [W] {
        &ways[self.ways as usize..][..self.way_count as usize]
    }
}

/// What a step changes. It has all buffs, also those that the view leaves out.
pub struct Change {
    pub before: Effects,
    pub after: Effects,
    pub cp: i32,
    /// See `Craft::durability`.
    pub durability: i32,
    pub progress: i32,
    /// The quality of the first outcome.
    pub quality: i32,
}

/// What a table keeps of a step.
pub trait Way: Copy + PartialEq + Send + Sync {
    /// One step in which only turns go down. This also stands for every action that does no more, such
    /// as a repair.
    const WAIT: Self;
}

pub struct Counted<W> {
    pub graph: Graph<State, Edge>,
    pub ways: Buffer<W>,
}

/// Waiting, each combo, and Groundwork without enough durability. Lists of this size are on the stack,
/// because all threads of a WebAssembly program wait for the same lock when they allocate.
const MOST_STEPS: usize = FULL_SEARCH_ACTIONS.len() + 2;

/// The moves of `node`. This adds their ways to `all_ways`.
fn moves<W: Way, V: Fn(&Craft) -> View + Sync, F: Fn(Change) -> W>(
    explorer: &Explorer<'_, V>,
    needs_step: i32,
    node: State,
    sources: &[SourceBuffs],
    way: &F,
    all_ways: &mut Buffer<W>,
) -> Result<impl Iterator<Item = Outcomes<(State, Edge)>> + use<W, V, F>, OutOfMemory> {
    let waited = explorer.wait(node, sources[0].buffs);
    let wait_edge = Edge {
        ways: 0,
        way_count: 0,
        steps: 1,
        toward_target: 0,
        can_end: false,
        less_value: 0,
    };
    // `best_walk` takes the first of several best moves, so it prefers to wait.
    let mut edges = SmallVec::<[_; MOST_STEPS]>::new();
    edges.push(([waited; 2], [wait_edge; 2]));
    let mut ways = SmallVec::<[_; MOST_STEPS]>::new();
    ways.push((0, W::WAIT));
    explorer.each_step(node, sources, |step: &MergedStep| {
        let seen = explorer.edges(step);
        let to = step.losses.map(|loss| State {
            buffs: step.to.buffs,
            loss,
        });
        let Amounts {
            cp,
            durability,
            progress_left,
            quality,
            steps_left,
            quality_left: _,
        } = step.changes[0];
        if to == [waited; 2] && steps_left == -1 && cp <= 0 && progress_left == 0 && quality == 0 {
            return;
        }
        let edge = |seen: explore::Edge, less_value| Edge {
            ways: 0,
            way_count: 0,
            steps: seen.cost as u8,
            // `PriceGraph::new` limits the needs of a craft, so `u16::MAX` covers all of them.
            toward_target: round_up(seen.cover.max(0), needs_step)
                .try_into()
                .unwrap_or(u16::MAX),
            can_end: step.can_end,
            less_value,
        };
        let both = [
            edge(seen[0], 0),
            edge(seen[1], seen[0].earns - seen[1].earns),
        ];
        // A node has few edges, so a search is faster than a map.
        let found = edges.iter().position(|other| *other == (to, both));
        let index = found.unwrap_or_else(|| {
            edges.push((to, both));
            edges.len() - 1
        });
        let change = Change {
            before: step.before,
            after: step.after,
            cp,
            durability,
            progress: -progress_left,
            quality,
        };
        ways.push((index as u32, way(change)));
    });
    // `Classes` looks at the ways in the order of the actions.
    ways.sort_by_key(|&(edge, _)| edge);
    ways.dedup();
    let of_edges = ways.chunk_by(|(a, _), (b, _)| a == b);
    for ((_, both), of_edge) in edges.iter_mut().zip(of_edges) {
        let first = all_ways.len() as u32;
        for &(_, way) in of_edge {
            all_ways.push_or_grow(way)?;
        }
        for edge in both {
            edge.ways = first;
            edge.way_count = of_edge.len() as u32;
        }
    }
    Ok(edges.into_iter().map(|(to, [a, b])| {
        if to[0] == to[1] {
            Outcomes::Single((to[0], a))
        } else {
            Outcomes::Worst([(to[0], a), (to[1], b)])
        }
    }))
}

impl<W: Way> Counted<W> {
    /// The budget of the function must be the steps. `way` gets every step.
    #[expect(clippy::too_many_arguments)]
    pub fn explore<V: Fn(&Craft) -> View + Sync>(
        setup: &Setup,
        needs_step: i32,
        node_limit: usize,
        memory: &MemoryBudget,
        stop: &AtomicFlag,
        view: V,
        source: Source<'_>,
        way: impl Fn(Change) -> W + Sync,
    ) -> Result<Self, BuildError> {
        let explorer = Explorer::new(setup, view);
        let expand = |node: State, ways: &mut Buffer<W>| {
            let sources = [explorer.source(source(node.buffs))];
            moves(&explorer, needs_step, node, &sources, &way, ways)
        };
        let mut graph = GraphBuilder::new(explorer.root(), node_limit, memory, stop)?;
        while let Some(batch) = graph.next_batch() {
            batch.expand_with_items(expand)?;
        }
        let (graph, ways) = graph.finish_with_items(|edge: Edge, ways_before| Edge {
            ways: ways_before as u32 + edge.ways,
            ..edge
        })?;
        Ok(Self { graph, ways })
    }
}
