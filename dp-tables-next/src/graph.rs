//! Nodes, and the moves between them, in the solver's own types.
use crate::{BuildError, Refusal};
use dp_tables::{
    AtomicFlag,
    memory::{map_bytes, vec_bytes},
};
use rustc_hash::FxHashMap;
use std::{hash::Hash, sync::Arc};

pub(crate) type Map<K, V> = FxHashMap<K, V>;

/// Anything that can be a key.
pub trait Node: Copy + Eq + Hash + Send + Sync {}
impl<T: Copy + Eq + Hash + Send + Sync> Node for T {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NodeId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EdgeId(pub(crate) u32);

#[derive(Clone, Copy, Debug)]
pub enum Outcomes<T> {
    Single(T),
    /// The move has the worse value of the two.
    Worst([T; 2]),
}

impl<T> Outcomes<T> {
    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> Outcomes<U> {
        match self {
            Self::Single(outcome) => Outcomes::Single(f(outcome)),
            Self::Worst(pair) => Outcomes::Worst(pair.map(f)),
        }
    }
}

/// The moves that `Graph::explore` collects for one node.
pub struct Moves<N, E>(Vec<Outcomes<(N, E)>>);

impl<N, E> Moves<N, E> {
    pub fn to(&mut self, node: N, edge: E) {
        self.0.push(Outcomes::Single((node, edge)));
    }

    pub fn worst_of(&mut self, outcomes: [(N, E); 2]) {
        self.0.push(Outcomes::Worst(outcomes));
    }
}

/// What a table has a bound for: a node, the budget that is left and the demand that is left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position<N> {
    pub node: N,
    pub budget: i32,
    pub demand: i32,
}

/// The moves of a walk, from the first one to the last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Walk(pub(crate) Vec<EdgeId>);

impl Walk {
    /// `graph` must be the one that the walk is from.
    pub fn edges<'a, N: Node, E>(&self, graph: &'a Graph<N, E>) -> impl Iterator<Item = &'a E> {
        self.0.iter().map(|&id| graph.edge(id))
    }
}

/// Every node that the root can reach. `E` is whatever the solver wants to know about a move. The
/// stages after this one read it with closures, so one graph can serve several tables.
pub struct Graph<N, E> {
    /// The root is the first one.
    pub(crate) nodes: Vec<N>,
    pub(crate) ids: Map<N, NodeId>,
    pub(crate) edges: Vec<E>,
    /// The moves of each node.
    pub(crate) moves: Vec<Vec<Outcomes<(NodeId, EdgeId)>>>,
}

impl<N: Node, E> Graph<N, E> {
    /// This returns an `Arc` so that a solver can keep its graph and its tables in one struct and add
    /// tables later. With a reference, that struct would have to borrow from itself.
    pub fn explore(
        root: N,
        limit: usize,
        stop: &AtomicFlag,
        mut expand: impl FnMut(N, &mut Moves<N, E>),
    ) -> Result<Arc<Self>, BuildError> {
        let mut graph = Self {
            nodes: vec![root],
            ids: Map::from_iter([(root, NodeId(0))]),
            edges: Vec::new(),
            moves: Vec::new(),
        };
        let mut found = Moves(Vec::new());
        while let Some(&node) = graph.nodes.get(graph.moves.len()) {
            if stop.is_set() {
                return Err(BuildError::Interrupted);
            }
            if graph.nodes.len() > limit {
                return Err(Refusal::TooManyNodes.into());
            }
            expand(node, &mut found);
            let moves: Vec<_> = (found.0.drain(..))
                .map(|outcomes| outcomes.map(|(to, edge)| graph.add(to, edge)))
                .collect();
            graph.moves.push(moves);
        }
        Ok(Arc::new(graph))
    }

    fn add(&mut self, to: N, edge: E) -> (NodeId, EdgeId) {
        let next = NodeId(self.nodes.len() as u32);
        let id = *self.ids.entry(to).or_insert(next);
        if id == next {
            self.nodes.push(to);
        }
        self.edges.push(edge);
        (id, EdgeId(self.edges.len() as u32 - 1))
    }

    pub(crate) fn edge(&self, EdgeId(id): EdgeId) -> &E {
        &self.edges[id as usize]
    }

    /// Every node with its moves, for a solver that computes something of its own from the graph.
    pub fn nodes(&self) -> impl Iterator<Item = (&N, impl Iterator<Item = Outcomes<(&N, &E)>>)> {
        self.nodes.iter().zip(&self.moves).map(|(node, moves)| {
            let moves = moves.iter().map(|outcomes| {
                outcomes.map(|(NodeId(to), edge)| (&self.nodes[to as usize], self.edge(edge)))
            });
            (node, moves)
        })
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The memory of the graph, without what the nodes and the edges allocate.
    pub fn bytes(&self) -> usize {
        let Self {
            nodes,
            ids,
            edges,
            moves,
        } = self;
        let each = moves.iter().map(vec_bytes).sum::<usize>();
        vec_bytes(nodes) + map_bytes(ids) + vec_bytes(edges) + vec_bytes(moves) + each
    }
}
