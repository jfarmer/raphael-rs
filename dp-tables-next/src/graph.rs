//! Nodes, and the moves between them, in the solver's own types.
use crate::{BuildError, Refusal};
use dp_tables::{
    AtomicFlag,
    memory::{map_bytes, vec_bytes},
};
use rustc_hash::FxHashMap;
use std::{
    hash::Hash,
    mem::take,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

pub(crate) type Map<K, V> = FxHashMap<K, V>;

/// Anything that can be a key.
pub trait Node: Copy + Eq + Hash + Send + Sync {}
impl<T: Copy + Eq + Hash + Send + Sync> Node for T {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct NodeId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EdgeId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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

/// A different number for each call. Debug builds use it to check that an index is from the right
/// graph or shape.
pub(crate) fn unique_number() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Where the nodes of a graph are. The graph and all of its tables share one map, which stays until
/// the last of them is dropped.
pub struct NodeMap<N> {
    ids: Map<N, NodeId>,
    /// A different number for every graph.
    graph: u32,
}

impl<N: Node> NodeMap<N> {
    /// `None` if the graph does not have the node. This hashes the node.
    pub fn find(&self, node: &N) -> Option<KnownNode> {
        let id = *self.ids.get(node)?;
        let graph = self.graph;
        Some(KnownNode { id, graph })
    }

    /// At least the memory of the map, without what the nodes allocate.
    pub fn bytes(&self) -> usize {
        map_bytes(&self.ids)
    }

    /// The number of `node` in the graph.
    pub(crate) fn id(&self, node: KnownNode) -> NodeId {
        debug_assert_eq!(node.graph, self.graph, "the node is from another graph");
        node.id
    }
}

/// A node that a graph has. `Shape::place` and `Table::place` turn it into a `Place` without hashing. In
/// a debug build, they check that the node is from their graph.
///
/// The order is the one in which `Graph::explore` found the nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct KnownNode {
    id: NodeId,
    /// See `NodeMap::graph`.
    graph: u32,
}

/// The moves that `Graph::explore` collects for one node.
pub struct Moves<N, E>(Vec<Outcomes<(N, E)>>);

impl<N: Node, E: PartialEq> Moves<N, E> {
    pub fn to(&mut self, node: N, edge: E) {
        self.push(Outcomes::Single((node, edge)));
    }

    pub fn worst_of(&mut self, outcomes: [(N, E); 2]) {
        self.push(Outcomes::Worst(outcomes));
    }

    fn push(&mut self, m: Outcomes<(N, E)>) {
        if !self.0.contains(&m) {
            self.0.push(m);
        }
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
    pub(crate) node_map: Arc<NodeMap<N>>,
    pub(crate) edges: Vec<E>,
    /// The moves of each node.
    pub(crate) moves: Vec<Vec<Outcomes<(NodeId, EdgeId)>>>,
}

impl<N: Node, E> Graph<N, E> {
    /// If two moves of a node are equal, the graph has only the first one. `E` must have everything that
    /// the closures of the later stages read, because moves with equal edges get equal costs, covers
    /// and scores.
    pub fn explore(
        root: N,
        limit: usize,
        stop: &AtomicFlag,
        mut expand: impl FnMut(N, &mut Moves<N, E>),
    ) -> Result<Self, BuildError>
    where
        E: PartialEq,
    {
        let mut nodes = vec![root];
        let mut ids = Map::from_iter([(root, NodeId(0))]);
        let mut edges = Vec::new();
        let mut moves = Vec::new();
        let mut found = Moves(Vec::new());
        while let Some(&node) = nodes.get(moves.len()) {
            if stop.is_set() {
                return Err(BuildError::Interrupted);
            }
            if nodes.len() > limit {
                return Err(Refusal::TooManyNodes.into());
            }
            expand(node, &mut found);
            let mut add = |(to, edge)| {
                let next = NodeId(nodes.len() as u32);
                let id = *ids.entry(to).or_insert(next);
                if id == next {
                    nodes.push(to);
                }
                edges.push(edge);
                (id, EdgeId(edges.len() as u32 - 1))
            };
            let found = found.0.drain(..);
            moves.push(found.map(|outcomes| outcomes.map(&mut add)).collect());
        }
        let graph = unique_number();
        Ok(Self {
            nodes,
            node_map: Arc::new(NodeMap { ids, graph }),
            edges,
            moves,
        })
    }

    /// Sort the moves of each node: first those with one outcome by their key, then those with two by
    /// both keys. `Growing::best_walk` takes the first best move, so this order decides ties. Without
    /// this call, the moves have the order in which `explore` got them.
    ///
    /// `key` gets the node after the move and the edge.
    pub fn sort_moves<K: Ord>(&mut self, key: impl Fn(KnownNode, &E) -> K) {
        let graph = self.node_map.graph;
        for moves in &mut self.moves {
            moves.sort_by_cached_key(|outcomes| {
                outcomes.map(|(id, EdgeId(edge))| {
                    key(KnownNode { id, graph }, &self.edges[edge as usize])
                })
            });
        }
        // `read_edges` needs the edges in the order of the moves.
        let mut edges: Vec<_> = take(&mut self.edges).into_iter().map(Some).collect();
        for outcomes in self.moves.iter_mut().flatten() {
            *outcomes = outcomes.map(|(to, EdgeId(edge))| {
                let edge = edges[edge as usize].take();
                self.edges
                    .push(edge.expect("every outcome has its own edge"));
                (to, EdgeId(self.edges.len() as u32 - 1))
            });
        }
    }

    /// See `NodeMap::find`.
    pub fn find(&self, node: &N) -> Option<KnownNode> {
        self.node_map.find(node)
    }

    pub fn node_map(&self) -> &NodeMap<N> {
        &self.node_map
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

    /// The memory of the graph, without the `NodeMap` and without what the nodes and the edges
    /// allocate.
    pub fn bytes(&self) -> usize {
        let Self {
            nodes,
            node_map: _,
            edges,
            moves,
        } = self;
        let each = moves.iter().map(vec_bytes).sum::<usize>();
        vec_bytes(nodes) + vec_bytes(edges) + vec_bytes(moves) + each
    }
}
