//! A graph for tables that count steps. What a step is worth can differ from table to table, so each
//! edge keeps all ways to take it.
use super::{
    Craft, State, View,
    explore::{self, Explorer, MergedStep, Setup},
    round_up,
};
use crate::AtomicFlag;
use dp_tables_next::{BuildError, Cost, Cover, End, Graph};
use raphael_sim::Effects;

/// Steps that spend and cover the same and lead to the same nodes are one edge, which is worth as much
/// as the best of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    /// An index into `Counted::ways`.
    ways: u32,
    way_count: u32,
    steps: u8,
    cover: u16,
    can_end: bool,
    /// How much less value the step gives than with the first outcome.
    less_value: i32,
}

impl Edge {
    pub fn cost(&self) -> Cost {
        // A step that cannot be the last one needs another one after it.
        let steps = i32::from(self.steps);
        Cost::new(steps).needs(steps + i32::from(!self.can_end))
    }

    pub fn cover(&self) -> Cover {
        let end = if self.can_end {
            End::Allowed
        } else {
            End::Forbidden
        };
        Cover::new(self.cover.into(), end)
    }

    pub fn needs_covered(&self) -> u16 {
        self.cover
    }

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
    pub ways: Vec<W>,
}

struct NodeSteps<W> {
    /// The ways are sorted by the index of their edge.
    edges: Vec<([State; 2], [Edge; 2])>,
    ways: Vec<(u32, W)>,
}

impl<W: Way> NodeSteps<W> {
    fn new<V: Fn(&Craft) -> View + Sync>(
        explorer: &Explorer<'_, V>,
        needs_step: i32,
        node: State,
        sources: &[Effects],
        way: &impl Fn(Change) -> W,
    ) -> Self {
        let waited = explorer.wait(node, sources[0]);
        let wait_edge = Edge {
            ways: 0,
            way_count: 0,
            steps: 1,
            cover: 0,
            can_end: false,
            less_value: 0,
        };
        // `best_walk` takes the first of several best moves, so it prefers to wait.
        let combos = explorer.setup.actions.len();
        let mut edges = Vec::with_capacity(combos);
        edges.push(([waited; 2], [wait_edge; 2]));
        let mut ways = Vec::with_capacity(combos);
        ways.push((0, W::WAIT));
        explorer.each_step(node, sources, |step: MergedStep| {
            let seen = explorer.edges(&step);
            let to = step.losses.map(|loss| State {
                buffs: step.to.buffs,
                loss,
            });
            let [cp, durability, progress_left, quality, _, steps] = step.changes[0];
            if to == [waited; 2] && steps == -1 && cp <= 0 && progress_left == 0 && quality == 0 {
                return;
            }
            let edge = |seen: explore::Edge, less_value| Edge {
                ways: 0,
                way_count: 0,
                steps: seen.cost as u8,
                // `PriceGraph::new` limits the needs of a craft, so `u16::MAX` covers all of them.
                cover: round_up(seen.cover.max(0), needs_step)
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
        Self { edges, ways }
    }
}

impl<W: Way> Counted<W> {
    /// The budget of the function must be the steps. `way` gets every step of the crafts with buffs for
    /// which `needed` is true. The others must have no better steps than those with the same view.
    pub fn explore<V: Fn(&Craft) -> View + Sync>(
        setup: &Setup,
        needs_step: i32,
        node_limit: usize,
        stop: &AtomicFlag,
        view: V,
        needed: impl Fn(Effects) -> bool + Sync,
        way: impl Fn(Change) -> W + Sync,
    ) -> Result<Self, BuildError> {
        let mut explorer = Explorer::new(setup, view);
        let root = explorer.root();
        let nodes = explorer.explore(root, |explorer, node, sources| {
            let sources: Vec<_> = (sources.iter().copied())
                .filter(|&buffs| needed(buffs))
                .collect();
            let steps = NodeSteps::new(explorer, needs_step, node, &sources, &way);
            let next = steps.edges.iter().flat_map(|(to, _)| *to).collect();
            (steps, next)
        });
        let mut ways = Vec::with_capacity(nodes.items.iter().map(|steps| steps.ways.len()).sum());
        let graph = Graph::explore(root, node_limit, stop, |node, out| {
            let steps = nodes.get(&node);
            let mut found = steps.ways.chunk_by(|(a, _), (b, _)| a == b);
            for &(to, both) in &steps.edges {
                let of_edge = found.next().expect("every edge has a way");
                let first = ways.len() as u32;
                ways.extend(of_edge.iter().map(|&(_, way)| way));
                let [a, b] = both.map(|edge| Edge {
                    ways: first,
                    way_count: of_edge.len() as u32,
                    ..edge
                });
                if to[0] == to[1] {
                    out.to(to[0], a);
                } else {
                    out.worst_of([(to[0], a), (to[1], b)]);
                }
            }
        })?;
        Ok(Self { graph, ways })
    }
}
